//! The research trail of a session: how Claude gets its information.
//!
//! [`trail`] reads a [`Model`]'s tool calls of one session and returns, in order, every search,
//! page read and page visit ([`Step`]), the sources (domains) they touched, and a [`Rollup`]
//! (counts, and whether research runs now). It is pure and derived from the model only, so a
//! replayed model gives the trail as of that point.
//!
//! * Steps come from [`ToolCall::detail`] ([`crate::tool_detail`]), or, for a call still running
//!   (or one whose detail the model no longer keeps), from its input: the query or URL is known
//!   before the result is. A `browser_batch` call gives one step per navigate or read action.
//! * Each step names its agent: `None` for the main thread, else the subagent with its type and
//!   the description of the `Agent` / `Task` call that ran it ([`Model::agent_parent`]: exact
//!   when the call's result named the subagent, else a guess by time).
//! * A browser read of the page it is on (no URL in its input) gets the URL that agent visited
//!   last.
//! * A search result is marked opened when a later step reads or visits the same URL (scheme,
//!   `www.`, fragment and trailing slash ignored).
//! * Bounds: the newest [`MAX_STEPS`] steps (older ones are counted in
//!   [`ResearchTrail::dropped`]), [`MAX_SOURCES`] sources of at most [`MAX_SOURCE_URLS`] URLs.
//!   Steps share the call's detail ([`Arc`]) rather than copying its text.
//!
//! Rebuilding is linear in the model's tool calls; [`TrailCache`] rebuilds only when the model's
//! tool calls or subagents changed ([`TrailKey`], [`Model::tool_seq`]), not on streamed text or
//! usage. The trail does not depend on the clock: ask "running now?" with
//! [`ResearchTrail::current_at`] / [`ResearchTrail::running_at`].

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use crate::event::{BrowseAction, SessionKey, ToolDetail, WebLink};
use crate::friendly::{self, Failure};
use crate::model::{Model, SPIN_LIMIT_MS, ToolCall};
use crate::sites;
use crate::tool_detail;

/// Most steps kept per trail (the newest).
pub const MAX_STEPS: usize = 400;
/// Most sources (domains) kept per trail.
pub const MAX_SOURCES: usize = 100;
/// Most URLs kept per source.
pub const MAX_SOURCE_URLS: usize = 20;

/// What a step did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StepKind {
    /// A web search, or a search or docs lookup through an MCP tool.
    Search,
    /// A page read: `WebFetch`, a browser's page text, a fetch or docs MCP tool.
    Read,
    /// A browser opened a page.
    Visit,
}

/// Where a step stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StepStatus {
    Running,
    Done,
    Failed,
}

/// The subagent a step ran in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepAgent {
    pub id: String,
    /// The subagent type (e.g. "general-purpose"), from the subagent or its `Agent` call.
    pub agent_type: Option<String>,
    /// The `description` of the `Agent` / `Task` call that ran it.
    pub description: Option<String>,
    /// That call's id.
    pub parent_call: Option<String>,
    /// The call is known exactly (its result named the subagent), not guessed by time.
    pub exact: bool,
}

/// One step of the trail.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// The tool call it came from.
    pub call_id: String,
    /// Its index among the call's steps (a `browser_batch` has several).
    pub part: usize,
    pub tool: String,
    pub kind: StepKind,
    pub status: StepStatus,
    /// The query (search) or URL (read, visit). Empty when unknown.
    pub target: String,
    pub started_ms: u64,
    /// Orders steps that started in the same millisecond.
    pub start_seq: u64,
    pub ended_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    /// Why it failed.
    pub error: Option<String>,
    /// `None` for the main thread.
    pub agent: Option<Arc<StepAgent>>,
    /// For a search: per result link ([`Step::links`]), the index in [`ResearchTrail::steps`] of
    /// the later step that opened it.
    pub opened: Vec<Option<usize>>,
    detail: Arc<ToolDetail>,
}

impl Step {
    /// The tool detail this step was read from (shared with the call).
    pub fn detail(&self) -> &ToolDetail {
        &self.detail
    }

    fn browse(&self) -> Option<&crate::event::BrowseStep> {
        match &*self.detail {
            ToolDetail::Browse(b) => b.steps.get(self.part),
            _ => None,
        }
    }

    /// The domain of the step's URL (reads and visits), or `""`.
    pub fn domain(&self) -> String {
        match self.kind {
            StepKind::Search => String::new(),
            _ => domain(&self.target),
        }
    }

    /// The result links (searches).
    pub fn links(&self) -> &[WebLink] {
        match &*self.detail {
            ToolDetail::Search(s) => &s.links,
            ToolDetail::Browse(_) => self.browse().map_or(&[], |b| &b.links),
            _ => &[],
        }
    }

    /// The question asked about the page (`WebFetch`), or `""`.
    pub fn prompt(&self) -> &str {
        match &*self.detail {
            ToolDetail::Fetch(f) => &f.prompt,
            _ => "",
        }
    }

    /// What came back, as markdown: a search's summary, a fetch's answer, a browser or docs
    /// excerpt. `""` while running.
    pub fn text(&self) -> &str {
        match &*self.detail {
            ToolDetail::Search(s) => &s.summary,
            ToolDetail::Fetch(f) => &f.answer,
            ToolDetail::Browse(_) => self.browse().map_or("", |b| b.excerpt.as_str()),
            ToolDetail::Agent(_) => "",
        }
    }

    /// The text is a part of a longer one.
    pub fn truncated(&self) -> bool {
        matches!(&*self.detail, ToolDetail::Fetch(f) if f.truncated)
    }

    /// HTTP status (`WebFetch`).
    pub fn code(&self) -> Option<u16> {
        match &*self.detail {
            ToolDetail::Fetch(f) => f.code,
            _ => None,
        }
    }

    /// Page size in bytes (`WebFetch`).
    pub fn bytes(&self) -> Option<u64> {
        match &*self.detail {
            ToolDetail::Fetch(f) => f.bytes,
            _ => None,
        }
    }

    /// Where the page redirected to (`WebFetch` stopped at a cross-host redirect).
    pub fn redirect_to(&self) -> Option<&str> {
        match &*self.detail {
            ToolDetail::Fetch(f) => f.redirect_to.as_deref(),
            _ => None,
        }
    }

    /// Whether the step runs at `now_ms` (running, and started under [`SPIN_LIMIT_MS`] ago:
    /// an older one probably lost its end).
    pub fn is_running(&self, now_ms: u64) -> bool {
        self.status == StepStatus::Running && now_ms.saturating_sub(self.started_ms) < SPIN_LIMIT_MS
    }

    /// What went wrong, in plain words ([`friendly::classify`] of its status code and error):
    /// for a failed step, and for a page read that stopped at a redirect to another host
    /// ([`Failure::Redirected`]). `None` otherwise.
    pub fn failure(&self) -> Option<Failure> {
        match self.status {
            StepStatus::Failed => Some(friendly::classify(
                self.code(),
                self.error.as_deref().unwrap_or(""),
            )),
            StepStatus::Done if self.redirect_to().is_some() => Some(Failure::Redirected),
            _ => None,
        }
    }

    /// The verb of [`Step::line`]: "Searching", "Read", "Couldn't open"…
    pub fn verb(&self) -> &'static str {
        let (verb_now, verb_done, verb_failed) = match self.kind {
            StepKind::Search => ("Searching", "Searched", "Couldn't search"),
            StepKind::Read => ("Reading", "Read", "Couldn't read"),
            StepKind::Visit => ("Visiting", "Visited", "Couldn't open"),
        };
        match self.status {
            StepStatus::Running => verb_now,
            StepStatus::Done => verb_done,
            StepStatus::Failed => verb_failed,
        }
    }

    /// One plain line about the step: "Searching \"egui viewports\"", "Read docs.rs",
    /// "Visiting example.com", or for a failed one "Couldn't read docs.rs".
    pub fn line(&self) -> String {
        let running = self.status == StepStatus::Running;
        let verb = self.verb();
        let what = match self.kind {
            StepKind::Search if !self.target.is_empty() => {
                format!("\"{}\"", crate::normalize::truncate_chars(&self.target, 60))
            }
            StepKind::Search => String::new(),
            _ => {
                let d = self.domain();
                if d.is_empty() {
                    if self.target.is_empty() {
                        "the page".to_string()
                    } else {
                        crate::normalize::truncate_chars(&self.target, 60)
                    }
                } else {
                    d
                }
            }
        };
        let line = if what.is_empty() {
            verb.to_string()
        } else {
            format!("{verb} {what}")
        };
        if running { format!("{line}…") } else { line }
    }
}

/// One URL of a source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceUrl {
    pub url: String,
    /// Its title in a search result, if any.
    pub title: String,
    /// A step read or visited it.
    pub read: bool,
}

/// A site the trail touched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceStat {
    /// The site ([`sites::site`]): the registrable domain, lowercase, and on a code host the
    /// owner (`github.com/rust-lang`).
    pub domain: String,
    /// Search results that pointed here.
    pub results: u32,
    /// Reads and visits of its pages.
    pub reads: u32,
    /// Its URLs, read ones first kept (at most [`MAX_SOURCE_URLS`]).
    pub urls: Vec<SourceUrl>,
}

/// Counts over the whole trail (including dropped steps).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rollup {
    pub searches: u32,
    /// Page reads.
    pub reads: u32,
    pub visits: u32,
    pub failed: u32,
    /// Distinct sites (including those beyond [`MAX_SOURCES`]).
    pub sources: u32,
    /// The latest step start or end.
    pub last_ms: Option<u64>,
}

/// Identifies the model state a trail was built from: what its tool calls and subagents are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct TrailKey {
    pub first_seq: u64,
    /// [`Model::tool_seq`].
    pub tool_seq: u64,
    pub tool_calls: usize,
}

/// The cache key of `model`'s current state.
pub fn trail_key(model: &Model) -> TrailKey {
    TrailKey {
        first_seq: model.first_seq(),
        tool_seq: model.tool_seq(),
        tool_calls: model.tool_calls().len(),
    }
}

/// A session's research.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ResearchTrail {
    pub session: Option<SessionKey>,
    /// The model state it was built from.
    pub key: TrailKey,
    /// Oldest first, at most [`MAX_STEPS`].
    pub steps: Vec<Step>,
    /// Most used first, at most [`MAX_SOURCES`].
    pub sources: Vec<SourceStat>,
    pub rollup: Rollup,
    /// Older steps not kept.
    pub dropped: usize,
}

impl ResearchTrail {
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// The latest step running at `now_ms` ([`Step::is_running`]: a step whose end never
    /// arrived stops counting after [`SPIN_LIMIT_MS`]).
    pub fn current_at(&self, now_ms: u64) -> Option<&Step> {
        self.steps.iter().rev().find(|s| s.is_running(now_ms))
    }

    /// Research runs at `now_ms` (some step [`Step::is_running`]).
    pub fn active_at(&self, now_ms: u64) -> bool {
        self.current_at(now_ms).is_some()
    }

    /// The steps running at `now_ms`.
    pub fn running_at(&self, now_ms: u64) -> usize {
        self.steps.iter().filter(|s| s.is_running(now_ms)).count()
    }

    /// The index of the first step of tool call `call_id`.
    pub fn step_of(&self, call_id: &str) -> Option<usize> {
        self.steps.iter().position(|s| s.call_id == call_id)
    }

    /// The latest step.
    pub fn latest(&self) -> Option<&Step> {
        self.steps.last()
    }
}

/// Builds the research trail of `session` from `model`.
pub fn trail(model: &Model, session: &SessionKey) -> ResearchTrail {
    let mut agents: HashMap<&str, Arc<StepAgent>> = HashMap::new();
    let mut parents: Option<Vec<Option<usize>>> = None;
    let mut steps: Vec<Step> = Vec::new();
    for call in model.tool_calls().iter().filter(|t| t.session == *session) {
        let Some(detail) = call_detail(call) else {
            continue;
        };
        let agent = call.agent.as_deref().map(|id| {
            Arc::clone(agents.entry(id).or_insert_with(|| {
                let parents = parents.get_or_insert_with(|| model.agent_parents(session));
                Arc::new(step_agent(model, session, parents, id))
            }))
        });
        push_steps(&mut steps, call, &detail, agent);
    }
    steps.sort_by_key(|s| (s.started_ms, s.start_seq, s.part));
    fill_current_pages(&mut steps);

    let mut rollup = Rollup::default();
    for s in &steps {
        match s.kind {
            StepKind::Search => rollup.searches += 1,
            StepKind::Read => rollup.reads += 1,
            StepKind::Visit => rollup.visits += 1,
        }
        match s.status {
            StepStatus::Failed => rollup.failed += 1,
            StepStatus::Running | StepStatus::Done => {}
        }
        let last = s.ended_ms.unwrap_or(s.started_ms).max(s.started_ms);
        rollup.last_ms = Some(rollup.last_ms.map_or(last, |l| l.max(last)));
    }
    let (mut sources, distinct) = sources_of(&steps);
    rollup.sources = u32::try_from(distinct).unwrap_or(u32::MAX);
    sources.truncate(MAX_SOURCES);

    let dropped = steps.len().saturating_sub(MAX_STEPS);
    if dropped > 0 {
        steps.drain(..dropped);
    }
    mark_opened(&mut steps);
    ResearchTrail {
        session: Some(session.clone()),
        key: trail_key(model),
        steps,
        sources,
        rollup,
        dropped,
    }
}

/// Caches the trail of one session, rebuilding it when the model or the session changes.
#[derive(Default)]
pub struct TrailCache {
    built: Option<(SessionKey, TrailKey)>,
    trail: Arc<ResearchTrail>,
}

impl TrailCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// The trail of `session` in `model`, rebuilt only when [`trail_key`] or the session differs
    /// from the last call.
    pub fn get(&mut self, model: &Model, session: &SessionKey) -> Arc<ResearchTrail> {
        let key = trail_key(model);
        let fresh = self
            .built
            .as_ref()
            .is_some_and(|(s, k)| s == session && *k == key);
        if !fresh {
            self.trail = Arc::new(trail(model, session));
            self.built = Some((session.clone(), key));
        }
        Arc::clone(&self.trail)
    }

    /// Forgets the cached trail (e.g. when switching between a live and a replayed model).
    pub fn invalidate(&mut self) {
        self.built = None;
    }
}

/// The detail of a research call: its own, or what its input gives.
fn call_detail(call: &ToolCall) -> Option<Arc<ToolDetail>> {
    match &call.detail {
        Some(d) if d.agent_id().is_none() => Some(Arc::clone(d)),
        Some(_) => None,
        None => tool_detail::from_input(&call.tool, &call.input).map(Arc::new),
    }
}

/// The subagent `id` of `session`, with the call that ran it (`parents`:
/// [`Model::agent_parents`] of `session`).
fn step_agent(
    model: &Model,
    session: &SessionKey,
    parents: &[Option<usize>],
    id: &str,
) -> StepAgent {
    let k = model
        .sessions()
        .get(session)
        .and_then(|s| s.agents.iter().position(|a| a.id == id));
    let node_type = k
        .and_then(|k| model.sessions().get(session)?.agents.get(k))
        .and_then(|a| a.agent_type.clone());
    let parent = k
        .and_then(|k| *parents.get(k)?)
        .and_then(|i| model.tool_calls().get(i));
    let input_str = |key: &str| {
        parent
            .and_then(|p| p.input.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    StepAgent {
        id: id.to_string(),
        agent_type: node_type.or_else(|| input_str("subagent_type")),
        description: input_str("description"),
        parent_call: parent.map(|p| p.id.clone()),
        exact: parent.is_some_and(|p| p.agent_link() == Some(id)),
    }
}

fn push_steps(
    steps: &mut Vec<Step>,
    call: &ToolCall,
    detail: &Arc<ToolDetail>,
    agent: Option<Arc<StepAgent>>,
) {
    let (status, error) = match (call.ok, call.ended_ms) {
        (None, None) => (StepStatus::Running, None),
        (None, Some(_)) => (StepStatus::Failed, Some("No result".to_string())),
        (Some(ok), _) => match detail.error() {
            Some(e) => (StepStatus::Failed, Some(e.to_string())),
            None if !ok => {
                let e = call.output_preview.trim();
                let e = if e.is_empty() { "Failed" } else { e };
                (StepStatus::Failed, Some(e.to_string()))
            }
            None => (StepStatus::Done, None),
        },
    };
    let base = |part: usize, kind: StepKind, target: String| Step {
        call_id: call.id.clone(),
        part,
        tool: call.tool.clone(),
        kind,
        status,
        target,
        started_ms: call.started_ms,
        start_seq: call.start_seq,
        ended_ms: call.ended_ms,
        duration_ms: call.duration_ms,
        error: error.clone(),
        agent: agent.clone(),
        opened: Vec::new(),
        detail: Arc::clone(detail),
    };
    match &**detail {
        ToolDetail::Search(s) => steps.push(base(0, StepKind::Search, s.query.clone())),
        ToolDetail::Fetch(f) => steps.push(base(0, StepKind::Read, f.url.clone())),
        ToolDetail::Browse(b) => {
            // A failed batch failed at one action: the steps before it ran, those after never
            // did. Where the error does not say which, the last step takes the failure.
            let split = match (&error, b.steps.len()) {
                (Some(e), n) if n > 1 && status == StepStatus::Failed && call.ok.is_some() => {
                    let batch = matches!(
                        tool_detail::classify(&call.tool),
                        Some(tool_detail::ToolClass::Browser { batch: true })
                    );
                    Some(
                        match tool_detail::batch_failed_at(&call.input, e).filter(|_| batch) {
                            Some(f) => (f.ran, f.failed),
                            None => (n - 1, true),
                        },
                    )
                }
                _ => None,
            };
            for (i, s) in b.steps.iter().enumerate() {
                let kind = match s.action {
                    BrowseAction::Visit => StepKind::Visit,
                    BrowseAction::Read => StepKind::Read,
                    BrowseAction::Search => StepKind::Search,
                };
                let mut step = base(i, kind, s.target.clone());
                if let Some((ran, failed)) = split {
                    if i < ran {
                        step.status = StepStatus::Done;
                        step.error = None;
                    } else if i > ran || !failed {
                        // Never ran.
                        break;
                    }
                }
                steps.push(step);
            }
        }
        ToolDetail::Agent(_) => {}
    }
}

/// A browser read of the page it is on gets the URL its agent visited last.
fn fill_current_pages(steps: &mut [Step]) {
    let mut page: HashMap<Option<String>, String> = HashMap::new();
    for s in steps.iter_mut() {
        // A browser's own pages only: a docs or search tool reads what its input names.
        if !matches!(&*s.detail, ToolDetail::Browse(_))
            || !matches!(
                tool_detail::classify(&s.tool),
                Some(tool_detail::ToolClass::Browser { .. })
            )
        {
            continue;
        }
        let who = s.agent.as_ref().map(|a| a.id.clone());
        match s.kind {
            StepKind::Visit if !s.target.is_empty() => {
                page.insert(who, s.target.clone());
            }
            StepKind::Read if s.target.is_empty() => {
                if let Some(url) = page.get(&who) {
                    s.target.clone_from(url);
                }
            }
            StepKind::Read if tool_detail::looks_like_url(&s.target) => {
                page.insert(who, s.target.clone());
            }
            _ => {}
        }
    }
}

/// Marks each search result that a later read or visit opened.
fn mark_opened(steps: &mut [Step]) {
    let mut reads: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, s) in steps.iter().enumerate() {
        if s.kind != StepKind::Search
            && s.status != StepStatus::Failed
            && tool_detail::looks_like_url(&s.target)
        {
            reads.entry(url_key(&s.target)).or_default().push(i);
        }
    }
    if reads.is_empty() {
        return;
    }
    for (i, step) in steps.iter_mut().enumerate() {
        if step.kind != StepKind::Search {
            continue;
        }
        let opened: Vec<Option<usize>> = step
            .links()
            .iter()
            .map(|l| {
                reads
                    .get(&url_key(&l.url))
                    .and_then(|v| v.iter().copied().find(|j| *j > i))
            })
            .collect();
        if opened.iter().any(Option::is_some) {
            step.opened = opened;
        }
    }
}

/// Domains ranked by use, and the number of distinct domains.
fn sources_of(steps: &[Step]) -> (Vec<SourceStat>, usize) {
    let mut by_domain: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<SourceStat> = Vec::new();
    // Per source (same index as `out`): [`url_key`] of each kept URL -> its index in `urls`.
    let mut kept: Vec<HashMap<String, usize>> = Vec::new();
    let mut add = |url: &str, title: &str, read: bool| {
        let d = sites::site(url);
        if d.is_empty() {
            return;
        }
        let idx = *by_domain.entry(d.clone()).or_insert_with(|| {
            out.push(SourceStat {
                domain: d,
                results: 0,
                reads: 0,
                urls: Vec::new(),
            });
            kept.push(HashMap::new());
            out.len() - 1
        });
        let (src, keys) = (&mut out[idx], &mut kept[idx]);
        if read {
            src.reads += 1;
        } else {
            src.results += 1;
        }
        let key = url_key(url);
        if let Some(u) = keys.get(&key).and_then(|i| src.urls.get_mut(*i)) {
            u.read |= read;
            if u.title.is_empty() && !title.is_empty() {
                u.title = title.to_string();
            }
            return;
        }
        let entry = SourceUrl {
            url: url.to_string(),
            title: title.to_string(),
            read,
        };
        if src.urls.len() < MAX_SOURCE_URLS {
            keys.insert(key, src.urls.len());
            src.urls.push(entry);
        } else if read && let Some(i) = src.urls.iter().rposition(|u| !u.read) {
            keys.retain(|_, v| *v != i);
            keys.insert(key, i);
            src.urls[i] = entry;
        }
    };
    for s in steps {
        match s.kind {
            StepKind::Search => {
                for l in s.links() {
                    add(&l.url, &l.title, false);
                }
            }
            StepKind::Read | StepKind::Visit => {
                if s.status != StepStatus::Failed && tool_detail::looks_like_url(&s.target) {
                    add(&s.target, "", true);
                }
            }
        }
    }
    let distinct = out.len();
    for s in &mut out {
        s.urls.sort_by_key(|u| !u.read);
    }
    // Stable: ties keep first-seen order.
    out.sort_by_key(|s| std::cmp::Reverse((s.reads + s.results, s.reads)));
    (out, distinct)
}

/// The host of a URL, lowercase, without `www.`, user info or port. `""` when there is none.
pub fn domain(url: &str) -> String {
    let rest = url.trim();
    let rest = rest.split_once("://").map_or(rest, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = match host.rsplit_once(':') {
        Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    };
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    if host.contains('.') || host == "localhost" {
        host.to_string()
    } else {
        String::new()
    }
}

/// A URL for matching: no scheme, no `www.`, no fragment, no trailing slash, lowercase host.
fn url_key(url: &str) -> String {
    let u = url.trim();
    let u = u.split_once("://").map_or(u, |(_, r)| r);
    let u = u.split('#').next().unwrap_or(u);
    let (host, path) = match u.find(['/', '?']) {
        Some(i) => (&u[..i], &u[i..]),
        None => (u, ""),
    };
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    format!("{host}{}", path.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, EventKind, Origin};
    use crate::normalize::Normalizer;
    use crate::protocol::{Envelope, Source};
    use serde_json::json;

    const S: &str = "sess-research";

    /// Feeds hook payloads through the real normaliser into a model.
    struct Feed {
        n: Normalizer,
        m: Model,
        ts: u64,
    }

    impl Feed {
        fn new() -> Self {
            Self {
                n: Normalizer::new(),
                m: Model::new(5_000),
                ts: 1_000_000,
            }
        }

        fn hook(&mut self, event: &str, agent: Option<(&str, &str)>, extra: Value) {
            self.ts += 1_000;
            let mut p = json!({"session_id": S, "hook_event_name": event, "cwd": "/w"});
            if let Some((id, kind)) = agent {
                p["agent_id"] = json!(id);
                p["agent_type"] = json!(kind);
            }
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            let mut env = Envelope::new(Source::Hook, p);
            env.ts_ms = self.ts;
            for e in self.n.normalize(&env) {
                self.m.push(e);
            }
        }

        fn pre(&mut self, agent: Option<(&str, &str)>, id: &str, tool: &str, input: Value) {
            self.hook(
                "PreToolUse",
                agent,
                json!({"tool_name": tool, "tool_input": input, "tool_use_id": id}),
            );
        }

        fn post(
            &mut self,
            agent: Option<(&str, &str)>,
            id: &str,
            tool: &str,
            input: Value,
            response: Value,
        ) {
            self.hook(
                "PostToolUse",
                agent,
                json!({"tool_name": tool, "tool_input": input, "tool_use_id": id, "tool_response": response}),
            );
        }

        fn fail(
            &mut self,
            agent: Option<(&str, &str)>,
            id: &str,
            tool: &str,
            input: Value,
            error: &str,
        ) {
            self.hook(
                "PostToolUseFailure",
                agent,
                json!({"tool_name": tool, "tool_input": input, "tool_use_id": id, "error": error}),
            );
        }

        fn call(
            &mut self,
            agent: Option<(&str, &str)>,
            id: &str,
            tool: &str,
            input: Value,
            response: Value,
        ) {
            self.pre(agent, id, tool, input.clone());
            self.post(agent, id, tool, input, response);
        }

        fn trail(&self) -> ResearchTrail {
            trail(&self.m, &SessionKey::new(S))
        }
    }

    fn search_response(q: &str, urls: &[&str]) -> Value {
        let links: Vec<Value> = urls
            .iter()
            .enumerate()
            .map(|(i, u)| json!({"title": format!("Result {i}"), "url": u}))
            .collect();
        json!({"query": q, "durationSeconds": 2.5, "results": [
            {"tool_use_id": "srvtoolu_1", "content": links},
            format!("Summary for {q}.")
        ]})
    }

    fn fetch_response(url: &str, answer: &str) -> Value {
        json!({"url": url, "code": 200, "codeText": "OK", "bytes": 20_480, "durationMs": 900, "result": answer})
    }

    #[test]
    fn empty_session_has_no_trail() {
        let mut f = Feed::new();
        f.call(
            None,
            "t1",
            "Read",
            json!({"file_path": "/w/a.rs"}),
            json!({"type": "text"}),
        );
        let t = f.trail();
        assert!(t.is_empty());
        assert_eq!(t.rollup, Rollup::default());
        assert!(t.sources.is_empty());
    }

    #[test]
    fn failures_read_plainly_and_sources_group_by_site() {
        let mut f = Feed::new();
        let fetch = |url: &str| json!({"url": url, "prompt": "?"});
        f.pre(None, "f1", "WebFetch", fetch("https://docs.rs/nope"));
        f.fail(
            None,
            "f1",
            "WebFetch",
            fetch("https://docs.rs/nope"),
            "Request failed with status code 404",
        );
        f.pre(None, "f2", "WebFetch", fetch("https://nosuch.example/"));
        f.fail(
            None,
            "f2",
            "WebFetch",
            fetch("https://nosuch.example/"),
            "getaddrinfo ENOTFOUND nosuch.example",
        );
        // A read that stopped at a redirect to another host.
        f.call(
            None,
            "f3",
            "WebFetch",
            fetch("https://old.example.org/a"),
            json!({"url": "https://old.example.org/a", "code": 301, "bytes": 120,
                "result": "REDIRECT DETECTED: The URL redirects to a different host.\n\nOriginal URL: https://old.example.org/a\nRedirect URL: https://new.example.net/a\nStatus: 301 Moved Permanently"}),
        );
        f.call(
            None,
            "s1",
            "WebSearch",
            json!({"query": "egui"}),
            search_response(
                "egui",
                &[
                    "https://github.com/emilk/egui",
                    "https://github.com/emilk/eframe_template",
                    "https://github.com/rust-lang/rust",
                    "https://developer.mozilla.org/en-US/docs/Web",
                ],
            ),
        );
        let t = f.trail();
        let failures: Vec<Option<Failure>> = t.steps.iter().map(Step::failure).collect();
        assert_eq!(
            failures,
            vec![
                Some(Failure::NotFound),
                Some(Failure::Unreachable),
                Some(Failure::Redirected),
                None
            ]
        );
        assert_eq!(t.steps[0].verb(), "Couldn't read");
        assert_eq!(t.steps[3].verb(), "Searched");
        let sites: Vec<&str> = t.sources.iter().map(|s| s.domain.as_str()).collect();
        // The redirected read counts (it read the page that redirected); the failed ones do not.
        assert_eq!(
            sites,
            [
                "github.com/emilk",
                "old.example.org",
                "github.com/rust-lang",
                "mozilla.org"
            ]
        );
        assert_eq!(t.sources[0].urls.len(), 2);
    }

    #[test]
    fn searches_reads_sources_and_opened_marks() {
        let mut f = Feed::new();
        f.hook("UserPromptSubmit", None, json!({"prompt": "find out"}));
        f.call(
            None,
            "s1",
            "WebSearch",
            json!({"query": "egui viewports"}),
            search_response(
                "egui viewports",
                &[
                    "https://docs.example.org/egui/vp",
                    "https://www.blog.example.com/w/",
                    "https://docs.example.org/egui/other",
                ],
            ),
        );
        // Opened: same URL without `www.` and the trailing slash, over plain http.
        f.call(
            None,
            "f1",
            "WebFetch",
            json!({"url": "http://blog.example.com/w", "prompt": "What does it say?"}),
            fetch_response("http://blog.example.com/w", "It says **hello**."),
        );
        f.call(
            None,
            "f2",
            "WebFetch",
            json!({"url": "https://docs.example.org/egui/vp", "prompt": "IDs?"}),
            fetch_response("https://docs.example.org/egui/vp", "Use ViewportId."),
        );
        let t = f.trail();
        assert_eq!(t.steps.len(), 3);
        let s = &t.steps[0];
        assert_eq!(s.kind, StepKind::Search);
        assert_eq!(s.target, "egui viewports");
        assert_eq!(s.status, StepStatus::Done);
        assert_eq!(s.links().len(), 3);
        assert_eq!(s.text(), "Summary for egui viewports.");
        assert_eq!(s.opened, vec![Some(2), Some(1), None]);
        assert!(s.agent.is_none());
        assert_eq!(s.line(), "Searched \"egui viewports\"");

        let r = &t.steps[1];
        assert_eq!(r.kind, StepKind::Read);
        assert_eq!(r.domain(), "blog.example.com");
        assert_eq!(r.prompt(), "What does it say?");
        assert_eq!(r.text(), "It says **hello**.");
        assert_eq!(r.code(), Some(200));
        assert_eq!(r.bytes(), Some(20_480));
        assert_eq!(r.line(), "Read blog.example.com");

        assert_eq!(t.rollup.searches, 1);
        assert_eq!(t.rollup.reads, 2);
        assert_eq!(t.rollup.sources, 2);
        assert!(!t.active_at(f.ts));
        // docs.example.org: 2 results + 1 read; blog: 1 result + 1 read.
        assert_eq!(t.sources[0].domain, "docs.example.org");
        assert_eq!((t.sources[0].results, t.sources[0].reads), (2, 1));
        assert!(t.sources[0].urls[0].read, "read URLs first");
        assert_eq!(t.sources[1].domain, "blog.example.com");
        assert_eq!(t.step_of("f2"), Some(2));
    }

    #[test]
    fn running_steps_come_from_input() {
        let mut f = Feed::new();
        f.pre(
            None,
            "s1",
            "WebSearch",
            json!({"query": "wgpu surface lost"}),
        );
        let t = f.trail();
        assert_eq!(t.steps.len(), 1);
        assert_eq!(t.steps[0].status, StepStatus::Running);
        assert_eq!(t.steps[0].target, "wgpu surface lost");
        assert_eq!(t.steps[0].line(), "Searching \"wgpu surface lost\"…");
        let now = t.steps[0].started_ms + 1_000;
        assert!(t.active_at(now));
        assert_eq!(t.current_at(now).map(|s| s.call_id.as_str()), Some("s1"));
        // A step whose end never arrives stops counting as running.
        assert!(t.current_at(now + SPIN_LIMIT_MS).is_none());
        assert!(!t.active_at(now + SPIN_LIMIT_MS));

        f.pre(
            None,
            "f1",
            "WebFetch",
            json!({"url": "https://docs.rs/wgpu", "prompt": "p"}),
        );
        let t = f.trail();
        assert_eq!(t.steps[1].line(), "Reading docs.rs…");
        assert_eq!(t.running_at(f.ts), 2);
        assert_eq!(t.running_at(f.ts + SPIN_LIMIT_MS), 0);
    }

    #[test]
    fn failures_and_redirects() {
        let mut f = Feed::new();
        let input = json!({"url": "https://gone.example/x", "prompt": "p"});
        f.pre(None, "f1", "WebFetch", input.clone());
        f.fail(
            None,
            "f1",
            "WebFetch",
            input,
            "Request failed with status code 404",
        );
        // A live hook result object with an HTTP error is a failure too.
        let input = json!({"url": "https://busy.example/", "prompt": "p"});
        f.call(
            None,
            "f2",
            "WebFetch",
            input,
            json!({"url": "https://busy.example/", "code": 503, "codeText": "Service Unavailable", "bytes": 0, "durationMs": 50, "result": ""}),
        );
        let redirect = "REDIRECT DETECTED: The URL redirects to a different host.\n\nOriginal URL: https://old.example/a\nRedirect URL: https://new.example/a\nStatus: 301 Moved Permanently";
        f.call(
            None,
            "f3",
            "WebFetch",
            json!({"url": "https://old.example/a", "prompt": "p"}),
            json!(redirect),
        );
        let t = f.trail();
        assert_eq!(t.steps[0].status, StepStatus::Failed);
        assert_eq!(t.steps[0].code(), Some(404));
        assert_eq!(
            t.steps[0].error.as_deref(),
            Some("Request failed with status code 404")
        );
        assert_eq!(t.steps[0].line(), "Couldn't read gone.example");
        assert_eq!(t.steps[1].status, StepStatus::Failed);
        assert_eq!(
            t.steps[1].error.as_deref(),
            Some("HTTP 503 Service Unavailable")
        );
        assert_eq!(f.m.tool("f2").and_then(|c| c.ok), Some(false));
        assert_eq!(t.steps[2].status, StepStatus::Done);
        assert_eq!(t.steps[2].redirect_to(), Some("https://new.example/a"));
        assert_eq!(t.rollup.failed, 2);
        // Failed reads are no source.
        assert_eq!(t.rollup.sources, 1);
        assert_eq!(t.sources[0].domain, "old.example");
    }

    #[test]
    fn ended_without_result_is_failed() {
        let mut f = Feed::new();
        f.hook("UserPromptSubmit", None, json!({"prompt": "go"}));
        f.pre(None, "s1", "WebSearch", json!({"query": "q"}));
        f.hook("Stop", None, json!({"stop_hook_active": false}));
        let t = f.trail();
        assert_eq!(t.steps[0].status, StepStatus::Failed);
        assert_eq!(t.steps[0].error.as_deref(), Some("No result"));
        assert_eq!(t.steps[0].line(), "Couldn't search \"q\"");
        assert!(!t.active_at(f.ts));
    }

    #[test]
    fn transcript_shapes() {
        // The transcript converter feeds strings (or content blocks) instead of objects.
        let mut f = Feed::new();
        let text = "Web search results for query: \"rust tls\"\n\nLinks: [{\"title\":\"rustls\",\"url\":\"https://rustls.example/\"}]\n\nUse rustls.";
        f.call(
            None,
            "s1",
            "WebSearch",
            json!({"query": "rust tls"}),
            json!([{"type": "text", "text": text}]),
        );
        let persisted = "<persisted-output>\nOutput too large (90KB). Full output saved to: /tmp/r.txt\n\nPreview (first 2KB):\nRustls is a TLS library.\n</persisted-output>";
        f.call(
            None,
            "f1",
            "WebFetch",
            json!({"url": "https://rustls.example", "prompt": "What is it?"}),
            json!(persisted),
        );
        let t = f.trail();
        assert_eq!(t.steps[0].links()[0].url, "https://rustls.example/");
        assert_eq!(t.steps[0].text(), "Use rustls.");
        assert_eq!(t.steps[0].opened, vec![Some(1)]);
        assert_eq!(t.steps[1].text(), "Rustls is a TLS library.");
        assert!(t.steps[1].truncated());
    }

    #[test]
    fn browser_batch_and_current_page() {
        let mut f = Feed::new();
        f.call(
            None,
            "b1",
            "mcp__Claude_Browser__browser_batch",
            json!({"actions": [
                {"name": "navigate", "input": {"url": "https://shop.example/p/1"}},
                {"name": "computer", "input": {"action": "screenshot"}},
                {"name": "get_page_text", "input": {}}
            ]}),
            json!([{"type": "text", "text": "Price: 12"}, {"type": "image", "data": "iVBOR"}]),
        );
        f.call(
            None,
            "b2",
            "mcp__Claude_Browser__find",
            json!({"query": "shipping"}),
            json!("Ships in 2 days"),
        );
        f.call(
            None,
            "b3",
            "mcp__Claude_Browser__left_click",
            json!({"x": 1}),
            json!("ok"),
        );
        let t = f.trail();
        let kinds: Vec<StepKind> = t.steps.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [StepKind::Visit, StepKind::Read, StepKind::Read]);
        assert_eq!(t.steps[0].line(), "Visited shop.example");
        assert_eq!(
            t.steps[1].target, "https://shop.example/p/1",
            "read of the current page"
        );
        assert_eq!(t.steps[1].text(), "Price: 12");
        assert_eq!(t.steps[1].part, 1);
        assert_eq!(t.steps[2].target, "https://shop.example/p/1");
        assert_eq!(t.steps[2].text(), "Ships in 2 days");
        assert_eq!(t.rollup.visits, 1);
        assert_eq!(t.rollup.reads, 2);
        assert_eq!(t.sources[0].reads, 3);
        assert_eq!(t.sources[0].urls.len(), 1);
    }

    #[test]
    fn subagent_attribution_exact_and_guessed() {
        let mut f = Feed::new();
        f.hook("UserPromptSubmit", None, json!({"prompt": "research"}));
        let task_input = json!({"description": "Research viewports", "prompt": "Find docs", "subagent_type": "general-purpose"});
        f.pre(None, "task1", "Agent", task_input.clone());
        f.hook(
            "SubagentStart",
            None,
            json!({"agent_id": "agent-r1", "agent_type": "general-purpose"}),
        );
        let a = Some(("agent-r1", "general-purpose"));
        f.call(
            a,
            "s1",
            "WebSearch",
            json!({"query": "q1"}),
            search_response("q1", &["https://a.example/1"]),
        );
        // Before the Agent call ends, the link is a guess by time.
        let t = f.trail();
        let agent = t.steps[0].agent.as_ref().unwrap();
        assert_eq!(agent.id, "agent-r1");
        assert_eq!(agent.description.as_deref(), Some("Research viewports"));
        assert_eq!(agent.parent_call.as_deref(), Some("task1"));
        assert!(!agent.exact);

        // A second, overlapping Agent call started later: the guess would pick it; the result's
        // agentId fixes the link.
        f.pre(
            None,
            "task2",
            "Agent",
            json!({"description": "Other work", "subagent_type": "Explore"}),
        );
        f.hook("SubagentStop", None, json!({"agent_id": "agent-r1"}));
        f.post(
            None,
            "task1",
            "Agent",
            task_input,
            json!({"status": "completed", "agentId": "agent-r1", "content": [{"type": "text", "text": "done"}], "totalToolUseCount": 1}),
        );
        assert_eq!(
            f.m.agent_call(&SessionKey::new(S), "agent-r1")
                .map(|c| c.id.as_str()),
            Some("task1")
        );
        let t = f.trail();
        let agent = t.steps[0].agent.as_ref().unwrap();
        assert!(agent.exact);
        assert_eq!(agent.parent_call.as_deref(), Some("task1"));
        assert_eq!(agent.agent_type.as_deref(), Some("general-purpose"));
    }

    #[test]
    fn parallel_subagents_get_one_call_each() {
        let mut f = Feed::new();
        f.hook("UserPromptSubmit", None, json!({"prompt": "research both"}));
        let input_a =
            json!({"description": "Research A", "prompt": "a", "subagent_type": "general-purpose"});
        let input_b =
            json!({"description": "Research B", "prompt": "b", "subagent_type": "general-purpose"});
        f.pre(None, "t1", "Agent", input_a.clone());
        f.pre(None, "t2", "Agent", input_b);
        for id in ["first", "second"] {
            f.hook(
                "SubagentStart",
                None,
                json!({"agent_id": id, "agent_type": "general-purpose"}),
            );
        }
        f.call(
            Some(("first", "general-purpose")),
            "qa",
            "WebSearch",
            json!({"query": "a"}),
            search_response("a", &["https://a.example/"]),
        );
        f.call(
            Some(("second", "general-purpose")),
            "qb",
            "WebSearch",
            json!({"query": "b"}),
            search_response("b", &["https://b.example/"]),
        );
        let parent = |t: &ResearchTrail, call: &str| {
            let a = t.steps[t.step_of(call).unwrap()].agent.clone().unwrap();
            (
                a.description.clone().unwrap(),
                a.parent_call.clone().unwrap(),
                a.exact,
            )
        };
        let t = f.trail();
        assert_eq!(parent(&t, "qa"), ("Research A".into(), "t1".into(), false));
        assert_eq!(parent(&t, "qb"), ("Research B".into(), "t2".into(), false));
        let s = SessionKey::new(S);
        assert_eq!(
            f.m.agent_parent(&s, "first").map(|c| c.id.as_str()),
            Some("t1")
        );
        assert_eq!(
            f.m.agent_parent(&s, "second").map(|c| c.id.as_str()),
            Some("t2")
        );

        // t1's result names the second subagent (subagents need not start in call order): the
        // exact link wins, and t2 takes the subagent left.
        f.post(
            None,
            "t1",
            "Agent",
            input_a,
            json!({"status": "completed", "agentId": "second", "content": []}),
        );
        let t = f.trail();
        assert_eq!(parent(&t, "qb"), ("Research A".into(), "t1".into(), true));
        assert_eq!(parent(&t, "qa"), ("Research B".into(), "t2".into(), false));
    }

    #[test]
    fn parallel_subagents_of_other_types_are_not_swapped() {
        let mut f = Feed::new();
        f.hook("UserPromptSubmit", None, json!({"prompt": "look around"}));
        let explore = json!({"description": "Find the config files", "subagent_type": "Explore"});
        let research = json!({"description": "Research egui viewports online",
            "subagent_type": "general-purpose"});
        f.pre(None, "a1", "Agent", explore);
        f.pre(None, "a2", "Agent", research);
        // The hooks of the two subagents arrive the other way round.
        f.hook(
            "SubagentStart",
            None,
            json!({"agent_id": "bbb", "agent_type": "general-purpose"}),
        );
        let b = Some(("bbb", "general-purpose"));
        f.call(
            b,
            "w1",
            "WebSearch",
            json!({"query": "egui viewports"}),
            search_response("egui viewports", &["https://docs.example.org/vp"]),
        );
        // Only the general-purpose one has started: the Explore call does not claim it.
        let t = f.trail();
        let agent = t.steps[0].agent.as_ref().unwrap();
        assert_eq!(agent.parent_call.as_deref(), Some("a2"));
        assert_eq!(
            agent.description.as_deref(),
            Some("Research egui viewports online")
        );
        f.hook(
            "SubagentStart",
            None,
            json!({"agent_id": "aaa", "agent_type": "Explore"}),
        );
        let s = SessionKey::new(S);
        assert_eq!(
            f.m.agent_parent(&s, "aaa").map(|c| c.id.as_str()),
            Some("a1")
        );
        assert_eq!(
            f.m.agent_parent(&s, "bbb").map(|c| c.id.as_str()),
            Some("a2")
        );
    }

    #[test]
    fn failed_searches_and_batches_fail_where_they_did() {
        let mut f = Feed::new();
        // A search result pointing at the page the batch below reads.
        f.call(
            None,
            "s2",
            "WebSearch",
            json!({"query": "ex"}),
            search_response("ex", &["https://ex.org/a"]),
        );
        // A search the server refused.
        f.call(
            None,
            "s1",
            "WebSearch",
            json!({"query": "egui"}),
            json!({"query": "egui", "durationSeconds": 0.4,
                "results": ["Web search error: max_uses_exceeded"]}),
        );
        // A batch that stopped at its third action.
        let batch = json!({"actions": [
            {"name": "navigate", "input": {"url": "https://ex.org/a"}},
            {"name": "get_page_text", "input": {}},
            {"name": "navigate", "input": {"url": "https://ex.org/b"}},
            {"name": "get_page_text", "input": {}}
        ]});
        f.pre(
            None,
            "b1",
            "mcp__Claude_Browser__browser_batch",
            batch.clone(),
        );
        f.fail(
            None,
            "b1",
            "mcp__Claude_Browser__browser_batch",
            batch,
            "Action 3 (navigate) failed: net::ERR_NAME_NOT_RESOLVED",
        );
        let t = f.trail();
        let look: Vec<(StepKind, StepStatus, &str)> = t
            .steps
            .iter()
            .map(|s| (s.kind, s.status, s.target.as_str()))
            .collect();
        assert_eq!(
            look,
            [
                (StepKind::Search, StepStatus::Done, "ex"),
                (StepKind::Search, StepStatus::Failed, "egui"),
                (StepKind::Visit, StepStatus::Done, "https://ex.org/a"),
                (StepKind::Read, StepStatus::Done, "https://ex.org/a"),
                (StepKind::Visit, StepStatus::Failed, "https://ex.org/b"),
            ]
        );
        assert_eq!(t.steps[2].error, None);
        assert!(
            t.steps[4]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("ERR_NAME_NOT_RESOLVED"))
        );
        assert_eq!(t.rollup.failed, 2, "the search, and the batch once");
        assert!(
            t.steps[0].opened.iter().any(Option::is_some),
            "page a was opened"
        );
        // A batch error that names no action: the last step takes it.
        let mut f = Feed::new();
        let batch = json!({"actions": [
            {"name": "navigate", "input": {"url": "https://ex.org/c"}},
            {"name": "get_page_text", "input": {}}
        ]});
        f.pre(
            None,
            "b2",
            "mcp__Claude_Browser__browser_batch",
            batch.clone(),
        );
        f.fail(
            None,
            "b2",
            "mcp__Claude_Browser__browser_batch",
            batch,
            "Timed out",
        );
        let st: Vec<StepStatus> = f.trail().steps.iter().map(|s| s.status).collect();
        assert_eq!(st, [StepStatus::Done, StepStatus::Failed]);
    }

    #[test]
    fn a_docs_read_is_not_given_the_browsers_page() {
        let mut f = Feed::new();
        f.call(
            None,
            "n1",
            "mcp__Claude_Browser__navigate",
            json!({"url": "https://github.com/x"}),
            json!("ok"),
        );
        f.call(
            None,
            "x1",
            "mcp__tavily__tavily-extract",
            json!({"urls": ["https://a.example.org/x"]}),
            json!("Extracted text"),
        );
        f.call(
            None,
            "x2",
            "mcp__docs__read_doc",
            json!({"pages": [3]}),
            json!("Some text"),
        );
        let t = f.trail();
        assert_eq!(t.steps[1].target, "https://a.example.org/x");
        assert_ne!(t.steps[2].target, "https://github.com/x");
    }

    #[test]
    fn caps_steps_and_sources() {
        let mut f = Feed::new();
        for i in 0..(MAX_STEPS + 30) {
            let url = format!("https://site{i}.example/page");
            f.call(
                None,
                &format!("f{i}"),
                "WebFetch",
                json!({"url": url, "prompt": "p"}),
                fetch_response(&url, "a"),
            );
        }
        let t = f.trail();
        assert_eq!(t.steps.len(), MAX_STEPS);
        assert_eq!(t.dropped, 30);
        assert_eq!(t.steps[0].call_id, "f30", "the newest are kept");
        assert_eq!(t.rollup.reads, u32::try_from(MAX_STEPS + 30).unwrap());
        assert_eq!(t.sources.len(), MAX_SOURCES);
        assert_eq!(t.rollup.sources, u32::try_from(MAX_STEPS + 30).unwrap());
        // The model keeps research details on the newest calls only: older calls fall back to
        // their input (the URL is still known, the answer is not).
        let with_detail =
            f.m.tool_calls()
                .iter()
                .filter(|c| c.detail.is_some())
                .count();
        assert_eq!(with_detail, crate::model::MAX_TOOL_DETAILS);
        assert!(f.m.tool("f29").is_some_and(|c| c.detail.is_none()));
        assert!(f.m.tool("f30").is_some_and(|c| c.detail.is_some()));
        assert_eq!(t.steps[0].text(), "a");
        assert_eq!(t.steps[0].domain(), "site30.example");

        // Many URLs on one domain.
        let mut f = Feed::new();
        let urls: Vec<String> = (0..25)
            .map(|i| format!("https://one.example/{i}"))
            .collect();
        let refs: Vec<&str> = urls.iter().map(String::as_str).collect();
        f.call(
            None,
            "s1",
            "WebSearch",
            json!({"query": "q"}),
            search_response("q", &refs),
        );
        f.call(
            None,
            "f1",
            "WebFetch",
            json!({"url": "https://one.example/24", "prompt": "p"}),
            fetch_response("https://one.example/24", "a"),
        );
        let t = f.trail();
        assert_eq!(t.sources[0].urls.len(), MAX_SOURCE_URLS);
        assert!(
            t.sources[0].urls[0].read,
            "a read URL replaces an unread one"
        );
        assert_eq!(t.steps[0].opened[24], Some(1));
    }

    #[test]
    fn other_sessions_are_ignored_and_cache_rebuilds() {
        let mut f = Feed::new();
        f.call(
            None,
            "s1",
            "WebSearch",
            json!({"query": "q"}),
            search_response("q", &[]),
        );
        let mut other = Event::new(
            f.ts + 1,
            Origin::ClaudeCode,
            SessionKey::new("someone-else"),
            EventKind::ToolStart {
                id: "x".into(),
                tool: "WebSearch".into(),
                summary: String::new(),
                input: json!({"query": "elsewhere"}),
            },
        );
        other.agent = None;
        f.m.push(other);
        let mut cache = TrailCache::new();
        let a = cache.get(&f.m, &SessionKey::new(S));
        assert_eq!(a.steps.len(), 1);
        let b = cache.get(&f.m, &SessionKey::new(S));
        assert!(Arc::ptr_eq(&a, &b), "unchanged model: cached");
        let c = cache.get(&f.m, &SessionKey::new("someone-else"));
        assert_eq!(c.steps[0].target, "elsewhere");
        f.pre(
            None,
            "f1",
            "WebFetch",
            json!({"url": "https://x.example", "prompt": "p"}),
        );
        let d = cache.get(&f.m, &SessionKey::new(S));
        assert_eq!(d.steps.len(), 2, "rebuilt after a push");
        // Streamed text and usage reports change no tool call: no rebuild.
        for k in 0..3 {
            let mut text = Event::new(
                f.ts + k,
                Origin::ClaudeCode,
                SessionKey::new(S),
                EventKind::AssistantText {
                    message_id: Some("m1".into()),
                    text: "thinking…".repeat(usize::try_from(k).unwrap() + 1),
                    final_: false,
                },
            );
            text.agent = None;
            f.m.push(text);
        }
        let e = cache.get(&f.m, &SessionKey::new(S));
        assert!(Arc::ptr_eq(&d, &e), "streamed text: cached");
        // A result changes the call without adding one: rebuilt.
        f.post(
            None,
            "f1",
            "WebFetch",
            json!({"url": "https://x.example", "prompt": "p"}),
            fetch_response("https://x.example", "done"),
        );
        let g = cache.get(&f.m, &SessionKey::new(S));
        assert_eq!(
            g.steps[1].status,
            StepStatus::Done,
            "rebuilt after a result"
        );
    }

    #[test]
    fn replayed_model_gives_the_trail_as_of_then() {
        let mut f = Feed::new();
        f.call(
            None,
            "s1",
            "WebSearch",
            json!({"query": "q"}),
            search_response("q", &["https://a.example/"]),
        );
        let mid = f.m.last_seq();
        f.call(
            None,
            "f1",
            "WebFetch",
            json!({"url": "https://a.example/", "prompt": "p"}),
            fetch_response("https://a.example/", "a"),
        );
        let then = f.m.replay_until(mid);
        let t = trail(&then, &SessionKey::new(S));
        assert_eq!(t.steps.len(), 1);
        assert_eq!(t.steps[0].opened, Vec::<Option<usize>>::new());
        assert_eq!(f.trail().steps[0].opened, vec![Some(1)]);
    }

    #[test]
    fn domains_and_url_keys() {
        assert_eq!(domain("https://www.Docs.RS/egui/latest"), "docs.rs");
        assert_eq!(
            domain("http://user:pw@host.example:8080/x?y#z"),
            "host.example"
        );
        assert_eq!(domain("example.com/path"), "example.com");
        assert_eq!(domain("http://localhost:3000/"), "localhost");
        assert_eq!(domain("/example/egui"), "");
        assert_eq!(domain(""), "");
        assert_eq!(
            url_key("https://www.A.example/x/#frag"),
            url_key("http://a.example/x")
        );
        assert_ne!(
            url_key("https://a.example/X"),
            url_key("https://a.example/x")
        );
    }
}
