//! The glance: one summary of what Claude is doing right now, and the "Now" state pill that shows
//! it in the header.
//!
//! [`build`] derives a [`Glance`] from the model once per frame (no LLM, no I/O): the most urgent
//! run state, a verb-first headline ("Running npm test", "Editing app.rs +12 −3"), a mono timer,
//! the turn's cost and the plan step. [`paint_pill`] draws it as a capsule whose colour is always
//! paired with a shape; the window title ([`TitleTracker`]) and the taskbar badge mirror it.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

use egui::text::{LayoutJob, TextWrapping};
use egui::{Color32, CornerRadius, Galley, Rect, Response, Sense, Stroke, StrokeKind, pos2, vec2};
use glassbox_core::event::{AttentionKind, SessionKey};
use glassbox_core::model::{Model, PlanStatus, RunKind, RunState, RunStateView, Session, ToolCall};
use glassbox_core::normalize::truncate_chars;
use glassbox_core::provider::{Provider, ToolKind};
use serde_json::Value;

use crate::motion::{self, Class, FrameCtx};
use crate::theme::{self, StateGlyph};

/// Longest shell command, pattern or target shown in a headline (characters).
const MAX_TARGET_CHARS: usize = 40;
/// Longest request or error shown in a headline (characters).
const MAX_HEADLINE_CHARS: usize = 120;
/// Most recent tool calls searched for the running one.
const RUNNING_SEARCH: usize = 200;
/// Sessions listed in the pill's tooltip.
const MAX_TOOLTIP_SESSIONS: usize = 8;
/// Windows narrower than this show the compact pill (glyph, short headline, timer digits).
pub const COMPACT_BELOW_W: f32 = 360.0;
/// Narrowest full pill.
pub const MIN_PILL_W: f32 = 120.0;
/// Widest pill: long requests are ellipsised, the tooltip has them in full.
pub const MAX_PILL_W: f32 = 440.0;
/// A full pill narrower than this shows only the timer's digits ("0:37", not "waiting 0:37").
const NARROW_PILL_W: f32 = 260.0;
/// The headline of an implicit turn (MCP, proxy) that ended but is not settled yet.
const FINISHING: &str = "Finishing\u{2026}";
/// How far past the pill's edge the "needs you" rings reach.
const RING_OVERSHOOT: f32 = 3.0;
/// The headline crossfade when it changes.
const CROSSFADE: Duration = Duration::from_millis(150);
/// Radius of the state glyph in the pill.
const GLYPH_R: f32 = 7.0;
/// Inner padding of the pill, left and right.
const PAD_L: f32 = 9.0;
const PAD_R: f32 = 12.0;
/// Gap between the glyph and the headline, and between the right-hand numbers.
const GAP: f32 = 7.0;

/// What Claude is doing right now, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Glance {
    /// The most urgent run state among the shown sessions.
    pub view: RunStateView,
    /// Sessions that need the user or ended in an error.
    pub urgent: usize,
    /// Why Claude waits on the user (NeedsYou only).
    pub attention: Option<AttentionKind>,
    /// One verb-first line ("Running npm test", "Needs permission: Bash \u{b7} rm -rf build").
    pub headline: String,
    /// The headline cut to its point, for narrow pills ("npm test", "Allow Bash?").
    pub short: String,
    /// The full request or error behind a shortened headline, for tooltips.
    pub detail: Option<String>,
    /// Mono clock: the turn's elapsed time (Working), the wait (NeedsYou, "waiting 0:37") or the
    /// silence (Quiet).
    pub timer: Option<String>,
    /// The current turn's cost ("~$0.41"), only when usage was reported.
    pub cost: Option<String>,
    /// The plan's running step: (1-based step, steps, what it is doing).
    pub plan: Option<(usize, usize, String)>,
    /// Id of the newest running tool call of the shown session.
    pub running_tool: Option<String>,
    /// How long the finished turn took (Done only).
    pub took_ms: Option<u64>,
    /// Working on an implicit turn (MCP clients and proxied servers never say when they are
    /// done) with nothing running, and no other session to show: "Finishing…", without motion
    /// or timer, until the model settles it.
    pub settling: bool,
    /// The timer runs with the wall clock (false for a replay, whose clock stands still).
    pub ticking: bool,
    /// The shown session's project (its working directory's name, else its label).
    pub project: String,
    /// Recently active sessions: (project, state), newest first.
    pub sessions: Vec<(String, RunKind)>,
}

/// Builds the glance for the sessions passing `filter` (all not retired when `None`, see
/// [`Model::counts_session`]) as of `now_ms`.
pub fn build(view: &Model, filter: Option<&SessionKey>, now_ms: u64) -> Glance {
    let (picked, urgent) = view.global_run_state(filter, now_ms);
    let keep = |k: &SessionKey| view.counts_session(filter, k);
    build_from(view, picked, urgent, &keep, &|_| true, now_ms)
}

/// Builds the glance for the sessions in `shown` only (the chats the app lists: a chat turned
/// off, still in the model, neither shows nor alerts) as of `now_ms`.
pub fn build_among(view: &Model, shown: &HashSet<SessionKey>, now_ms: u64) -> Glance {
    let keep = |k: &SessionKey| shown.contains(k);
    let (picked, urgent) = view.run_state_among(&keep, now_ms).unwrap_or_else(|| {
        // Nothing shown counts: idle.
        (view.run_state(&SessionKey::new(""), now_ms), 0)
    });
    build_from(view, picked, urgent, &keep, &keep, now_ms)
}

/// The glance of `picked` (the most urgent session `keep` accepts); the tooltip lists the
/// recent sessions `list` accepts.
fn build_from(
    view: &Model,
    picked: RunStateView,
    urgent: usize,
    keep: &dyn Fn(&SessionKey) -> bool,
    list: &dyn Fn(&SessionKey) -> bool,
    now_ms: u64,
) -> Glance {
    // An implicit turn that only waits to be settled must not hide a session that has news.
    let state = if is_settling(view, &picked, now_ms) {
        pick_unsettled(view, keep, now_ms).unwrap_or(picked)
    } else {
        picked
    };
    let session = view.sessions().get(&state.session);
    let turn = view.current_turn(&state.session);
    let attention = match session.map(|s| &s.state) {
        Some(RunState::NeedsYou { kind, .. }) if state.kind == RunKind::NeedsYou => Some(*kind),
        _ => None,
    };
    let (running, subagents) = running_tool(view, &state.session, now_ms);
    let plan = plan_step(view, &state.session);
    let took_ms = match session.map(|s| &s.state) {
        _ if state.kind != RunKind::Done => None,
        Some(RunState::Done { took_ms, .. }) => Some(*took_ms),
        _ => turn.map(|t| state.since_ms.saturating_sub(t.prompt_ts)),
    };
    let since = now_ms.saturating_sub(state.since_ms);
    let settling = is_settling(view, &state, now_ms);
    let same = |s: String| (s.clone(), s);
    let (headline, short) = match state.kind {
        RunKind::Working if settling => same(FINISHING.to_string()),
        RunKind::Working => match (running, &plan) {
            (Some(t), _) => verb_target(t, subagents),
            (None, Some((_, _, doing))) if !doing.is_empty() => same(doing.clone()),
            _ => same("Working\u{2026}".to_string()),
        },
        RunKind::NeedsYou => needs_headline(attention, &state.text),
        // A turn the user interrupted reads as stopped, as its receipt does.
        RunKind::Done if turn.is_some_and(|t| t.interrupted) => {
            let took = duration_words(took_ms.unwrap_or(0));
            (
                format!("Stopped after {took}"),
                format!("Stopped after {took}"),
            )
        }
        RunKind::Done => {
            let took = took_ms.unwrap_or(0);
            (
                done_headline(took, state.tools),
                format!("Done in {}", duration_words(took)),
            )
        }
        RunKind::Error => {
            let line = first_line(&state.text);
            if line.is_empty() {
                same("Something failed".to_string())
            } else {
                same(truncate_chars(line, MAX_HEADLINE_CHARS))
            }
        }
        RunKind::Quiet => (
            format!("No events for {}", clock(since)),
            "Quiet".to_string(),
        ),
        RunKind::Idle => same("Listening".to_string()),
    };
    let timer = match state.kind {
        RunKind::Working if settling => None,
        RunKind::Working | RunKind::Quiet => Some(clock(since)),
        RunKind::NeedsYou => Some(format!("waiting {}", clock(since))),
        RunKind::Done | RunKind::Error | RunKind::Idle => None,
    };
    let cost = (state.kind != RunKind::Idle)
        .then(|| {
            let from = turn.map_or(state.since_ms, |t| t.prompt_ts);
            view.usage_between(from, now_ms, Some(&state.session))
        })
        .filter(|u| u.requests > 0 && view.anthropic_priced(&state.session))
        .map(|u| format!("~${:.2}", u.cost_usd));
    let detail = (!state.text.trim().is_empty()).then(|| state.text.trim().to_string());
    let mut recent: Vec<&Session> = view
        .sessions()
        .values()
        .filter(|s| list(&s.key) && (s.tool_count > 0 || view.current_turn(&s.key).is_some()))
        .collect();
    recent.sort_by_key(|s| std::cmp::Reverse(s.last_ms));
    let sessions = recent
        .into_iter()
        .take(MAX_TOOLTIP_SESSIONS)
        .map(|s| (project_label(s), view.run_state(&s.key, now_ms).kind))
        .collect();
    Glance {
        urgent,
        attention,
        headline,
        short,
        detail,
        timer,
        cost,
        plan,
        running_tool: running.map(|t| t.id.clone()),
        took_ms,
        settling,
        ticking: true,
        project: session.map(project_label).unwrap_or_default(),
        sessions,
        view: state,
    }
}

impl Glance {
    /// The state the pill, the title and the badge show: a settling turn reads as idle.
    pub fn shown_kind(&self) -> RunKind {
        if self.settling {
            RunKind::Idle
        } else {
            self.view.kind
        }
    }
}

/// True when `v` is an implicit turn (MCP clients and proxied servers never say when they are
/// done) that is still Working with nothing running: it only waits for the model to settle it.
/// Agrees with the model, which settles it [`glassbox_core::model::IMPLICIT_SETTLE_MS`] after
/// its last event: a call open for [`crate::activity::SPIN_LIMIT_MS`] or more (its end was
/// probably lost) does not hold it up.
pub fn is_settling(view: &Model, v: &RunStateView, now_ms: u64) -> bool {
    v.kind == RunKind::Working
        && view
            .current_turn(&v.session)
            .is_some_and(|t| t.implicit && t.end_ms.is_none())
        && running_tool(view, &v.session, now_ms).0.is_none()
        && view.sessions().get(&v.session).is_some_and(|s| {
            !s.hook_agent().is_some_and(Provider::ends_turns)
                // The search above stops after RUNNING_SEARCH calls; the model's does not.
                && (s.open_tools == 0 || !view.has_running_tool(&s.key, now_ms))
        })
}

/// The most urgent shown session that is neither settling nor idle (ties: the most recent), as
/// [`Model::global_run_state`] would pick it.
fn pick_unsettled(
    view: &Model,
    keep: &dyn Fn(&SessionKey) -> bool,
    now_ms: u64,
) -> Option<RunStateView> {
    view.sessions()
        .values()
        .filter(|s| keep(&s.key))
        .map(|s| (view.run_state(&s.key, now_ms), s))
        .filter(|(v, s)| {
            (v.kind == RunKind::NeedsYou || s.tool_count > 0 || view.current_turn(&s.key).is_some())
                && v.kind != RunKind::Idle
                && !is_settling(view, v, now_ms)
        })
        .max_by_key(|(v, s)| (v.kind.urgency(), s.last_ms))
        .map(|(v, _)| v)
}

/// The newest running tool call of `session` ([`ToolCall::is_running`]: calls whose end was
/// probably lost stop counting after [`crate::activity::SPIN_LIMIT_MS`]), and how many subagents
/// run in it.
fn running_tool<'m>(
    view: &'m Model,
    session: &SessionKey,
    now_ms: u64,
) -> (Option<&'m ToolCall>, usize) {
    let mut newest = None;
    let mut agents = 0;
    for t in view.tool_calls().iter().rev().take(RUNNING_SEARCH) {
        if t.session != *session || !t.is_running(now_ms) {
            continue;
        }
        newest.get_or_insert(t);
        if t.kind == ToolKind::Agent {
            agents += 1;
        }
    }
    (newest, agents)
}

/// The plan's step in progress: (1-based step, steps, its present-tense form).
fn plan_step(view: &Model, session: &SessionKey) -> Option<(usize, usize, String)> {
    let plan = view.plan(session)?;
    let (i, item) = plan
        .items
        .iter()
        .enumerate()
        .find(|(_, it)| it.status == PlanStatus::InProgress)?;
    let doing = item.active_form.as_deref().unwrap_or(&item.content);
    Some((i + 1, plan.items.len(), first_line(doing).to_string()))
}

/// A session's project: the last component of its working directory, else its label.
fn project_label(s: &Session) -> String {
    s.cwd
        .as_deref()
        .map(file_name)
        .filter(|n| !n.is_empty())
        .unwrap_or(&s.label)
        .to_string()
}

/// What a running tool call does, verb first: "Running cargo test", "Editing app.rs +12 −3",
/// "Searching TODO", "3 subagents working", "github: create_issue"; and its short form, the
/// target alone ("cargo test", "app.rs +12 −3", "3 subagents", "create_issue"). `subagents` is
/// the number of subagents running (for `Task` / `Agent`).
pub fn verb_target(t: &ToolCall, subagents: usize) -> (String, String) {
    let field = |k: &str| {
        t.input
            .get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let short = |s: &str| truncate_chars(first_line(s), MAX_TARGET_CHARS);
    let file = || {
        field("file_path")
            .or_else(|| field("notebook_path"))
            .or_else(|| field("path"))
            .map_or_else(|| short(&t.summary), |p| short(file_name(p)))
    };
    let verb = |v: &str, target: String| (format!("{v} {target}"), target);
    match t.kind {
        ToolKind::Shell => verb("Running", short(field("command").unwrap_or(&t.summary))),
        ToolKind::Edit => match t.diffstat {
            Some((added, removed)) => {
                verb("Editing", format!("{} +{added} \u{2212}{removed}", file()))
            }
            None => verb("Editing", file()),
        },
        ToolKind::Write => verb("Writing", file()),
        // `Grep` and `Glob` search by pattern; the others read a file or folder.
        ToolKind::Read => match field("pattern") {
            Some(p) => verb("Searching", short(p)),
            None => verb("Reading", file()),
        },
        ToolKind::Agent => {
            let agents = match subagents.max(1) {
                1 => "1 subagent".to_string(),
                n => format!("{n} subagents"),
            };
            (format!("{agents} working"), agents)
        }
        ToolKind::Fetch => verb("Fetching", short(host(field("url").unwrap_or(&t.summary)))),
        ToolKind::Search => verb(
            "Searching the web for",
            short(field("query").unwrap_or(&t.summary)),
        ),
        _ if t.tool == "TodoWrite" => ("Updating the plan".to_string(), "Plan".to_string()),
        _ => match t
            .tool
            .strip_prefix("mcp__")
            .and_then(|rest| rest.split_once("__"))
        {
            Some((server, name)) => (format!("{}: {}", short(server), short(name)), short(name)),
            None if t.summary.trim().is_empty() => verb("Running", short(&t.tool)),
            None => (
                format!("{} {}", short(&t.tool), short(&t.summary)),
                short(&t.tool),
            ),
        },
    }
}

/// The NeedsYou headline and its short form: ("Needs permission: Bash · rm -rf build",
/// "Allow Bash?") or ("Waiting for your input", "Your turn").
fn needs_headline(attention: Option<AttentionKind>, text: &str) -> (String, String) {
    let text = first_line(text);
    match attention {
        Some(AttentionKind::Permission) => match text.strip_prefix("Allow ") {
            // "Allow Bash: rm -rf build" reads "Needs permission: Bash · rm -rf build".
            Some(what) if !what.trim().is_empty() => {
                let tool = what.split_once(": ").map_or(what, |(tool, _)| tool);
                (
                    format!(
                        "Needs permission: {}",
                        truncate_chars(&what.replacen(": ", " \u{b7} ", 1), MAX_HEADLINE_CHARS)
                    ),
                    format!("Allow {}?", truncate_chars(tool.trim(), MAX_TARGET_CHARS)),
                )
            }
            _ => (
                "Needs your permission".to_string(),
                "Needs permission".to_string(),
            ),
        },
        Some(AttentionKind::Idle) | None => (
            "Waiting for your input".to_string(),
            "Your turn".to_string(),
        ),
        Some(AttentionKind::Other) if text.is_empty() => {
            ("Needs you".to_string(), "Needs you".to_string())
        }
        Some(AttentionKind::Other) => {
            let line = truncate_chars(text, MAX_HEADLINE_CHARS);
            (line.clone(), line)
        }
    }
}

/// "Done in 4m 05s · 24 tools".
fn done_headline(took_ms: u64, tools: u32) -> String {
    let took = duration_words(took_ms);
    match tools {
        0 => format!("Done in {took}"),
        1 => format!("Done in {took} \u{b7} 1 tool"),
        n => format!("Done in {took} \u{b7} {n} tools"),
    }
}

/// A ticking clock: `m:ss`, or `h:mm:ss` from an hour.
pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// A finished duration in words: `42s`, `4m 05s`, `1h 02m`.
pub fn duration_words(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{}h {:02}m", s / 3600, (s / 60) % 60)
    }
}

/// The first non-empty line of `s`, trimmed.
fn first_line(s: &str) -> &str {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

/// The last component of a path (either separator).
fn file_name(path: &str) -> &str {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The host of a URL (`https://docs.rs/egui` → `docs.rs`). A backslash ends the host too, as in
/// the WHATWG parser that fetches it: `https://evil.example\@docs.rs/` goes to `evil.example`.
fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    host.rsplit_once('@').map_or(host, |(_, h)| h)
}

/// The colour of a state (always paired with [`state_glyph`]'s shape).
pub fn state_color(kind: RunKind) -> Color32 {
    match kind {
        RunKind::Working => *theme::STATE_WORKING,
        RunKind::NeedsYou => *theme::STATE_NEEDS,
        RunKind::Done => *theme::STATE_DONE,
        RunKind::Error => *theme::STATE_ERROR,
        RunKind::Quiet => *theme::STATE_QUIET,
        RunKind::Idle => *theme::STATE_IDLE,
    }
}

/// The shape of a state; `spin` is the spinner's phase in turns.
pub fn state_glyph(kind: RunKind, spin: f32) -> StateGlyph {
    match kind {
        RunKind::Working => StateGlyph::Spinner { t: spin },
        RunKind::NeedsYou => StateGlyph::RoundSquare,
        RunKind::Done => StateGlyph::Check,
        RunKind::Error => StateGlyph::Triangle,
        RunKind::Quiet => StateGlyph::Clock,
        RunKind::Idle => StateGlyph::Dot,
    }
}

/// A state in words, for screen readers and tooltips.
pub fn kind_words(kind: RunKind) -> &'static str {
    match kind {
        RunKind::Working => "working",
        RunKind::NeedsYou => "needs you",
        RunKind::Done => "done",
        RunKind::Error => "error",
        RunKind::Quiet => "quiet",
        RunKind::Idle => "idle",
    }
}

/// The window title for a state: "GlassBox" when idle, else "Working · app — GlassBox",
/// "● Needs you · app (2) — GlassBox", ... (`urgent` > 1 adds the count).
pub fn window_title(kind: RunKind, project: &str, urgent: usize) -> String {
    let state = match kind {
        RunKind::Idle => return "GlassBox".to_string(),
        RunKind::NeedsYou => "\u{25cf} Needs you",
        RunKind::Working => "Working",
        RunKind::Done => "Done",
        RunKind::Error => "Error",
        RunKind::Quiet => "Quiet",
    };
    let count = if urgent > 1 {
        format!(" ({urgent})")
    } else {
        String::new()
    };
    let project = truncate_chars(project, 60);
    if project.is_empty() {
        format!("{state}{count} \u{2014} GlassBox")
    } else {
        format!("{state} \u{b7} {project}{count} \u{2014} GlassBox")
    }
}

/// Sends the window title only when it changes: on a new state kind, project or urgent count,
/// never because a timer ticked.
#[derive(Debug, Default)]
pub struct TitleTracker {
    last: Option<String>,
}

impl TitleTracker {
    /// The new title for `g`, or `None` if the window already shows it.
    pub fn update(&mut self, g: &Glance) -> Option<String> {
        let title = window_title(g.shown_kind(), &g.project, g.urgent);
        if self.last.as_deref() == Some(title.as_str()) {
            return None;
        }
        self.last = Some(title.clone());
        Some(title)
    }
}

/// The headline crossfade, kept in egui's memory per pill.
#[derive(Clone, Debug, Default)]
struct Fade {
    /// Identity of the current headline (digits ignored, so ticking numbers do not fade).
    key: u64,
    current: String,
    previous: Option<String>,
    /// egui time of the change, seconds.
    at: f64,
}

/// Identity of a headline for the crossfade: its text without ASCII digits.
fn headline_key(kind: RunKind, headline: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    kind.hash(&mut h);
    for c in headline.chars().filter(|c| !c.is_ascii_digit()) {
        c.hash(&mut h);
    }
    h.finish()
}

/// The pill's parts, measured once per frame (egui caches the layouts).
struct PillParts {
    full: f32,
    short: f32,
    /// The timer's word ("waiting"), in caption type.
    word: Option<Arc<Galley>>,
    /// The timer's digits ("0:37"), mono.
    digits: Option<Arc<Galley>>,
    cost: Option<Arc<Galley>>,
}

impl PillParts {
    fn measure(painter: &egui::Painter, g: &Glance) -> PillParts {
        let text_w = |s: &str| {
            painter
                .layout_no_wrap(s.to_owned(), theme::label(), *theme::TEXT)
                .size()
                .x
        };
        let num = |s: &str| painter.layout_no_wrap(s.to_owned(), theme::num(12.0), *theme::DIM);
        let (word, digits) = match g.timer.as_deref() {
            // "waiting 0:37": the word in caption type, the digits mono.
            Some(t) => match t.rsplit_once(' ') {
                Some((w, d)) => (
                    Some(painter.layout_no_wrap(w.to_owned(), theme::caption(), *theme::FAINT)),
                    Some(num(d)),
                ),
                None => (None, Some(num(t))),
            },
            None => (None, None),
        };
        PillParts {
            full: text_w(&g.headline),
            short: text_w(&g.short),
            word,
            digits,
            cost: g.cost.as_deref().map(num),
        }
    }
}

/// What a pill of a given width shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PillFit {
    /// The full headline (else the short one).
    full: bool,
    word: bool,
    digits: bool,
    cost: bool,
}

impl PillFit {
    /// Width of the numbers at the right, with their gaps.
    fn right_w(self, p: &PillParts) -> f32 {
        let w = |g: &Option<Arc<Galley>>, on: bool, gap: f32| {
            g.as_ref().filter(|_| on).map_or(0.0, |g| g.size().x + gap)
        };
        w(&p.digits, self.digits, GAP) + w(&p.word, self.word, 4.0) + w(&p.cost, self.cost, GAP)
    }

    /// The pill's whole width.
    fn width(self, p: &PillParts) -> f32 {
        let text = if self.full { p.full } else { p.short };
        PILL_FRAME_W + text + self.right_w(p)
    }
}

/// The pill's width without its headline and numbers: padding, glyph and gaps.
const PILL_FRAME_W: f32 = PAD_L + 2.0 * GLYPH_R + GAP + 3.0 + PAD_R;

/// Fits the pill's content to `width`: the full headline with every number if it fits, else the
/// short headline, dropping the cost and then the timer's word. Compact pills show the short
/// headline and the timer's digits only. The Quiet headline already says the time, so its
/// timer shows only beside the short form.
fn fit(g: &Glance, p: &PillParts, width: f32, compact: bool) -> PillFit {
    let narrow = compact || width < NARROW_PILL_W;
    if !compact {
        let quiet = g.view.kind == RunKind::Quiet;
        let all = PillFit {
            full: true,
            word: !narrow && !quiet,
            digits: !quiet,
            cost: true,
        };
        if all.width(p) <= width {
            return all;
        }
    }
    let mut f = PillFit {
        full: false,
        word: !narrow,
        digits: true,
        cost: !compact,
    };
    if f.width(p) > width {
        f.cost = false;
    }
    if f.width(p) > width {
        f.word = false;
    }
    // The digits stay unless they would squeeze the headline to nothing.
    let min_head = if compact { 0.0 } else { 40.0 };
    if width - PILL_FRAME_W - f.right_w(p) < min_head {
        f.digits = false;
    }
    f
}

/// The width the pill wants: its full content, or (compact) the glyph, short headline and timer.
pub fn pill_width(painter: &egui::Painter, g: &Glance, compact: bool) -> f32 {
    let p = PillParts::measure(painter, g);
    fit(g, &p, f32::INFINITY, compact).width(&p)
}

/// The width a pill given `width` actually needs: less when only the short headline fits.
pub fn fitted_width(painter: &egui::Painter, g: &Glance, width: f32, compact: bool) -> f32 {
    let p = PillParts::measure(painter, g);
    fit(g, &p, width, compact).width(&p).min(width)
}

/// The state pill's right-click menu while its chat waits on the user: "Jump to chat" (the
/// attention alert's way to the chat's own window).
pub fn jump_menu(resp: &Response, g: &Glance, fx: &mut FrameCtx) {
    if g.shown_kind() != RunKind::NeedsYou || g.view.session.as_str().is_empty() {
        return;
    }
    resp.context_menu(|ui| {
        if ui
            .button(crate::strip::JUMP_TO_CHAT)
            .on_hover_text(crate::strip::JUMP_TIP)
            .clicked()
        {
            fx.actions
                .push(crate::actions::UiAction::JumpToChat(g.view.session.clone()));
        }
    });
}

/// Paints the state pill into `rect` (a [`theme::PILL_H`] capsule centred vertically) and
/// returns its response (click: [`crate::actions::UiAction::PillClicked`], hover: details).
/// `compact` shows the glyph, the short headline and the timer's digits only.
pub fn paint_pill(
    ui: &mut egui::Ui,
    rect: Rect,
    g: &Glance,
    fx: &mut FrameCtx,
    compact: bool,
) -> Response {
    let id = ui.scope_id().with("now_pill");
    let h = theme::PILL_H.min(rect.height());
    let r = Rect::from_center_size(rect.center(), vec2(rect.width(), h));
    let resp = ui.interact(r, id, Sense::click());
    let label = format!("Claude state: {}. {}", kind_words(g.view.kind), g.headline);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    if !ui.is_rect_visible(r) || r.width() < 2.0 * GLYPH_R {
        return resp;
    }
    let kind = g.shown_kind();
    let color = state_color(kind);
    let radius = CornerRadius::same(theme::PILL_ROUNDING);
    if resp.hovered() {
        ui.painter().add(theme::ELEV_RAISED.as_shape(r, radius));
        ui.painter().rect_filled(r, radius, theme::PANEL);
    }
    let painter = ui.painter_at(r);
    painter.rect_filled(r, radius, theme::tint(color, theme::TINT_CHIP));
    painter.rect_stroke(
        r,
        radius,
        Stroke::new(1.0, theme::tint(color, 0.35)),
        StrokeKind::Inside,
    );

    // Glyph, with its motion: the spinner turns at 10 fps; "needs you" sends out three rings.
    let center = pos2(r.min.x + PAD_L + GLYPH_R, r.center().y);
    let spin = if fx.reduce_motion {
        0.0
    } else {
        // Only the fractional part matters; taking it first keeps f32 precision.
        #[allow(clippy::cast_possible_truncation)]
        let t = fx.time_s.fract() as f32;
        t
    };
    match kind {
        RunKind::Working if !fx.reduce_motion => {
            fx.clock.want_in(Duration::ZERO, Class::Indicator);
        }
        RunKind::NeedsYou if !fx.reduce_motion => {
            let age = Duration::from_millis(fx.now_ms.saturating_sub(g.view.since_ms));
            if let Some(phase) = motion::pulse_phase(age) {
                // Unclipped, so the rings fade out past the pill's edge instead of being cut.
                let reach = h / 2.0 + RING_OVERSHOOT - GLYPH_R - 1.0;
                ui.painter().circle_stroke(
                    center,
                    GLYPH_R + 1.0 + phase * reach,
                    Stroke::new(1.5, theme::tint(color, 0.8 * (1.0 - phase))),
                );
                fx.clock.want_in(Duration::ZERO, Class::Arrival);
            }
        }
        _ => {}
    }
    theme::state_glyph(&painter, center, GLYPH_R, state_glyph(kind, spin), color);

    // Numbers at the right: "waiting 0:37  ~$0.41"; what does not fit is dropped (see `fit`).
    let parts = PillParts::measure(&painter, g);
    let shown = fit(g, &parts, r.width(), compact);
    let cy = r.center().y;
    let mut right = r.max.x - PAD_R;
    let mut place = |gal: &Arc<Galley>, gap: f32| {
        right -= gal.size().x;
        painter.galley(
            pos2(right, cy - gal.size().y / 2.0),
            Arc::clone(gal),
            *theme::DIM,
        );
        right -= gap;
    };
    if let Some(c) = parts.cost.as_ref().filter(|_| shown.cost) {
        place(c, GAP);
    }
    if let Some(d) = parts.digits.as_ref().filter(|_| shown.digits) {
        place(d, 4.0);
        if let Some(w) = parts.word.as_ref().filter(|_| shown.word) {
            place(w, 4.0);
        }
        right -= GAP - 4.0;
    }
    if g.timer.is_some() && g.ticking {
        fx.clock.want_in(Duration::ZERO, Class::Ticker);
    }

    // Headline, crossfaded when it changes.
    let text = if shown.full { &g.headline } else { &g.short };
    let text_x = center.x + GLYPH_R + GAP;
    let avail = (right - text_x - 3.0).max(0.0);
    let key = headline_key(kind, text);
    let now = fx.time_s;
    let fade = ui.data_mut(|d| {
        let f = d.get_temp_mut_or_default::<Fade>(id);
        if f.key != key {
            let first = f.current.is_empty();
            f.previous = (!first).then(|| std::mem::take(&mut f.current));
            f.key = key;
            // The first headline appears at once; only a change crossfades.
            f.at = if first {
                now - CROSSFADE.as_secs_f64()
            } else {
                now
            };
        }
        f.current.clone_from(text);
        f.clone()
    });
    let t = if fx.reduce_motion {
        1.0
    } else {
        #[allow(clippy::cast_possible_truncation)]
        let t = ((now - fade.at) / CROSSFADE.as_secs_f64()).clamp(0.0, 1.0) as f32;
        t
    };
    // A settling turn reads quietly.
    let ink = if g.settling {
        theme::FAINT
    } else {
        theme::TEXT
    };
    if t < 1.0 {
        fx.clock.want_in(Duration::ZERO, Class::Arrival);
        if let Some(prev) = &fade.previous {
            headline(
                &painter,
                text_x,
                cy,
                avail,
                prev,
                ink.gamma_multiply(1.0 - t),
            );
        }
    }
    headline(&painter, text_x, cy, avail, text, ink.gamma_multiply(t));

    resp.on_hover_ui(|ui| pill_tooltip(ui, g))
}

/// One ellipsised headline in `color`, left-centred at (`x`, `cy`).
fn headline(painter: &egui::Painter, x: f32, cy: f32, avail: f32, text: &str, color: Color32) {
    if avail < 8.0 || color.a() == 0 {
        return;
    }
    let mut job = LayoutJob::simple_singleline(text.to_owned(), theme::label(), color);
    job.wrap = TextWrapping::truncate_at_width(avail);
    let gal = painter.layout_job(job);
    painter.galley(pos2(x, cy - gal.size().y / 2.0), gal, color);
}

/// The pill's tooltip: the whole headline, the request or error, the plan step and the sessions.
fn pill_tooltip(ui: &mut egui::Ui, g: &Glance) {
    ui.set_max_width(340.0);
    ui.label(
        egui::RichText::new(&g.headline)
            .font(theme::label())
            .color(theme::TEXT),
    );
    if let Some(d) = g.detail.as_deref().filter(|d| *d != g.headline) {
        ui.label(egui::RichText::new(truncate_chars(d, 600)).color(theme::DIM));
    }
    if let Some((step, steps, doing)) = &g.plan {
        ui.label(
            egui::RichText::new(format!("Step {step}/{steps} \u{b7} {doing}")).color(theme::DIM),
        );
    }
    let nums: Vec<&str> = [g.timer.as_deref(), g.cost.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    if !nums.is_empty() {
        ui.label(
            egui::RichText::new(nums.join(" \u{b7} "))
                .font(theme::num(12.0))
                .color(theme::DIM),
        );
    }
    if g.sessions.len() > 1 {
        ui.add_space(4.0);
        let head = match g.urgent {
            0 => format!("{} sessions", g.sessions.len()),
            n => format!("{} sessions \u{b7} {n} need you", g.sessions.len()),
        };
        ui.label(
            egui::RichText::new(head)
                .font(theme::caption())
                .color(theme::FAINT),
        );
        for (project, kind) in &g.sessions {
            ui.label(
                egui::RichText::new(format!(
                    "{} \u{b7} {}",
                    truncate_chars(project, 40),
                    kind_words(*kind)
                ))
                .color(if kind.urgency() >= RunKind::Error.urgency() {
                    state_color(*kind)
                } else {
                    *theme::DIM
                }),
            );
        }
    }
    ui.label(
        egui::RichText::new(match g.view.kind {
            RunKind::NeedsYou => "Click to acknowledge",
            RunKind::Working => "Click to jump to the running tool",
            _ => "",
        })
        .font(theme::caption())
        .color(theme::FAINT),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::event::{Event, EventKind, Origin};
    use glassbox_core::model::IMPLICIT_SETTLE_MS;
    use serde_json::json;

    fn call(tool: &str, input: Value) -> ToolCall {
        ToolCall {
            id: "t1".into(),
            tool: tool.into(),
            kind: ToolKind::of(tool),
            summary: "summary".into(),
            input,
            session: SessionKey::new("s"),
            agent: None,
            origin: Origin::ClaudeCode,
            started_ms: 0,
            start_seq: 0,
            ended_ms: None,
            ok: None,
            output_preview: String::new(),
            duration_ms: None,
            diffstat: None,
            target_key: None,
            new_file: false,
            detail: None,
        }
    }

    #[test]
    fn verb_target_for_each_tool_family() {
        let vt = |t: &ToolCall, n: usize| verb_target(t, n).0;
        let long = "cargo test --workspace --all-targets -- --nocapture --test-threads 1";
        let bash = vt(&call("Bash", json!({"command": long})), 0);
        assert!(bash.starts_with("Running cargo test"), "{bash}");
        assert_eq!(
            bash.chars().count(),
            "Running ".len() + MAX_TARGET_CHARS + 1
        );
        assert!(bash.ends_with('\u{2026}'));
        let mut edit = call("Edit", json!({"file_path": "C:\\src\\app.rs"}));
        assert_eq!(vt(&edit, 0), "Editing app.rs");
        edit.diffstat = Some((12, 3));
        assert_eq!(vt(&edit, 0), "Editing app.rs +12 \u{2212}3");
        let multi = call("MultiEdit", json!({"file_path": "/a/b/lib.rs"}));
        assert_eq!(vt(&multi, 0), "Editing lib.rs");
        assert_eq!(
            vt(&call("Write", json!({"file_path": "/x/new.md"})), 0),
            "Writing new.md"
        );
        assert_eq!(
            vt(&call("Read", json!({"file_path": "/x/main.rs"})), 0),
            "Reading main.rs"
        );
        assert_eq!(
            vt(&call("Grep", json!({"pattern": "TODO"})), 0),
            "Searching TODO"
        );
        assert_eq!(
            vt(&call("Glob", json!({"pattern": "**/*.rs"})), 0),
            "Searching **/*.rs"
        );
        assert_eq!(vt(&call("Task", json!({})), 3), "3 subagents working");
        assert_eq!(vt(&call("Agent", json!({})), 1), "1 subagent working");
        assert_eq!(
            vt(
                &call("WebFetch", json!({"url": "https://user@docs.rs/egui?x=1"})),
                0
            ),
            "Fetching docs.rs"
        );
        assert_eq!(
            vt(&call("mcp__github__create_issue", json!({})), 0),
            "github: create_issue"
        );
        assert_eq!(vt(&call("Frobnicate", json!({})), 0), "Frobnicate summary");
        // A multi-byte command is cut on a character boundary.
        let wide = vt(&call("Bash", json!({"command": "é".repeat(100)})), 0);
        assert!(wide.ends_with('\u{2026}'));
        // The short form keeps the point for narrow pills.
        let short = |t: &ToolCall, n: usize| verb_target(t, n).1;
        assert_eq!(
            short(&call("Bash", json!({"command": "npm test"})), 0),
            "npm test"
        );
        assert_eq!(short(&edit, 0), "app.rs +12 \u{2212}3");
        assert_eq!(short(&call("Task", json!({})), 2), "2 subagents");
        assert_eq!(
            short(&call("mcp__github__create_issue", json!({})), 0),
            "create_issue"
        );
    }

    fn push(m: &mut Model, ts: u64, kind: EventKind) {
        m.push(Event::new(
            ts,
            Origin::ClaudeCode,
            SessionKey::new("s"),
            kind,
        ));
    }

    #[test]
    fn working_without_a_running_tool_says_working() {
        let mut m = Model::new(1000);
        push(
            &mut m,
            1_000,
            EventKind::UserPrompt {
                text: "hello".into(),
            },
        );
        let g = build(&m, None, 6_000);
        assert_eq!(g.view.kind, RunKind::Working);
        assert_eq!(g.headline, "Working\u{2026}");
        assert!(!g.headline.to_lowercase().contains("thinking"));
        assert_eq!(g.timer.as_deref(), Some("0:05"));
        assert_eq!(g.running_tool, None);
    }

    #[test]
    fn an_mcp_turn_with_nothing_running_settles_without_a_timer() {
        let mut m = Model::new(1000);
        let mcp = |id: &str, end: bool| {
            let session = SessionKey::new("mcp:1");
            let kind = if end {
                EventKind::ToolEnd {
                    id: id.into(),
                    tool: "scene_apply".into(),
                    ok: true,
                    output_preview: String::new(),
                    duration_ms: None,
                    detail: None,
                }
            } else {
                EventKind::ToolStart {
                    id: id.into(),
                    tool: "scene_apply".into(),
                    summary: String::new(),
                    input: json!({}),
                }
            };
            Event::new(1_000, Origin::McpClient, session, kind)
        };
        m.push(mcp("a", false));
        let running = build(&m, None, 1_500);
        assert_eq!(running.view.kind, RunKind::Working);
        assert!(!running.settling);
        assert!(running.timer.is_some());
        m.push(mcp("a", true));
        let settling = build(&m, None, 2_000);
        assert_eq!(settling.view.kind, RunKind::Working);
        assert!(settling.settling);
        assert_eq!(settling.timer, None);
        assert_eq!(settling.headline, FINISHING);
        assert_eq!(settling.shown_kind(), RunKind::Idle, "no frozen spinner");
    }

    /// A proxied request never answered stops holding its turn open once it is older than the
    /// spin limit: the glance and the model agree, so "Finishing…" ends in "Done" (it never
    /// waits on a settle time already past, which would ask for frames until the spin limit).
    #[test]
    fn a_hung_request_does_not_keep_a_turn_finishing() {
        let mut m = Model::new(1000);
        let mcp = |id: &str, end: bool, ts: u64| {
            let kind = if end {
                EventKind::ToolEnd {
                    id: id.into(),
                    tool: "query".into(),
                    ok: true,
                    output_preview: String::new(),
                    duration_ms: None,
                    detail: None,
                }
            } else {
                EventKind::ToolStart {
                    id: id.into(),
                    tool: "query".into(),
                    summary: String::new(),
                    input: json!({}),
                }
            };
            Event::new(ts, Origin::Proxy, SessionKey::new("proxy:db"), kind)
        };
        m.push(mcp("hung", false, 1_000));
        let late = 1_000 + 9 * 60_000;
        m.push(mcp("late", false, late));
        m.push(mcp("late", true, late + 100));
        // Within the settle time of the late call, the hung one still runs.
        let g = build(&m, None, late + 1_000);
        assert_eq!(g.view.kind, RunKind::Working);
        assert!(!g.settling, "a request under the spin limit runs");
        assert_eq!(g.running_tool.as_deref(), Some("hung"));
        // Past the spin limit it no longer counts: the turn settles at once.
        let now = 1_000 + crate::activity::SPIN_LIMIT_MS + 1_000;
        let g = build(&m, None, now);
        assert_eq!(g.view.kind, RunKind::Done, "{g:?}");
        assert!(!g.settling);
        // Another call ends: settling until its settle time, which lies ahead.
        let mut fresh = m.clone();
        fresh.push(mcp("next", false, now));
        fresh.push(mcp("next", true, now + 100));
        let g = build(&fresh, None, now + 200);
        assert!(g.settling, "{g:?}");
        assert_eq!(g.headline, FINISHING);
        assert_eq!(
            build(&fresh, None, now + 100 + IMPLICIT_SETTLE_MS)
                .view
                .kind,
            RunKind::Done
        );
    }

    #[test]
    fn a_settling_mcp_turn_does_not_hide_a_finished_session() {
        let mut m = Model::new(1000);
        push(
            &mut m,
            1_000,
            EventKind::UserPrompt {
                text: "build it".into(),
            },
        );
        push(
            &mut m,
            5_000,
            EventKind::TurnEnd {
                stop_hook_active: false,
                interrupted: false,
            },
        );
        let mcp = |id: &str, end: bool, ts: u64| {
            let kind = if end {
                EventKind::ToolEnd {
                    id: id.into(),
                    tool: "scene_apply".into(),
                    ok: true,
                    output_preview: String::new(),
                    duration_ms: None,
                    detail: None,
                }
            } else {
                EventKind::ToolStart {
                    id: id.into(),
                    tool: "scene_apply".into(),
                    summary: String::new(),
                    input: json!({}),
                }
            };
            Event::new(ts, Origin::McpClient, SessionKey::new("mcp:1"), kind)
        };
        m.push(mcp("a", false, 6_000));
        m.push(mcp("a", true, 6_100));
        let g = build(&m, None, 6_500);
        assert_eq!(g.view.kind, RunKind::Done, "{g:?}");
        assert!(!g.settling);
        assert!(g.headline.starts_with("Done in 4s"), "{}", g.headline);
        assert_eq!(g.view.session, SessionKey::new("s"));
    }

    /// An interrupted turn reads as stopped; a wait nothing is heard of for the spin limit stops
    /// asking and ticking.
    #[test]
    fn stopped_turns_and_lapsed_waits() {
        let mut m = Model::new(1000);
        let prompt = |text: &str| EventKind::UserPrompt { text: text.into() };
        push(&mut m, 1_000, prompt("build it"));
        push(
            &mut m,
            13_000,
            EventKind::TurnEnd {
                stop_hook_active: false,
                interrupted: true,
            },
        );
        let g = build(&m, None, 14_000);
        assert_eq!(g.view.kind, RunKind::Done);
        assert_eq!(g.headline, "Stopped after 12s");
        assert_eq!(g.timer, None);

        push(&mut m, 20_000, prompt("again"));
        push(
            &mut m,
            21_000,
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Allow Bash: rm -rf build".into(),
            },
        );
        let g = build(&m, None, 22_000);
        assert_eq!(g.view.kind, RunKind::NeedsYou);
        assert_eq!(g.timer.as_deref(), Some("waiting 0:01"));
        let lapsed = 21_000 + crate::activity::SPIN_LIMIT_MS;
        let g = build(&m, None, lapsed);
        assert_eq!((g.view.kind, g.urgent), (RunKind::Idle, 0));
        assert_eq!(g.timer, None, "nothing ticks");
    }

    #[test]
    fn timer_formatting() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(37_400), "0:37");
        assert_eq!(clock(245_000), "4:05");
        assert_eq!(clock(3_600_000 + 62_000), "1:01:02");
        assert_eq!(duration_words(42_000), "42s");
        assert_eq!(duration_words(245_000), "4m 05s");
        assert_eq!(duration_words(3_720_000), "1h 02m");
        assert_eq!(done_headline(245_000, 24), "Done in 4m 05s \u{b7} 24 tools");
        assert_eq!(done_headline(9_000, 1), "Done in 9s \u{b7} 1 tool");
    }

    #[test]
    fn cost_is_omitted_without_usage() {
        let mut m = Model::new(1000);
        push(
            &mut m,
            1_000,
            EventKind::UserPrompt {
                text: "hello".into(),
            },
        );
        assert!(m.usage_series().is_empty());
        let g = build(&m, None, 2_000);
        assert_eq!(g.cost, None);
    }

    #[test]
    fn needs_you_headlines() {
        let (head, short) =
            needs_headline(Some(AttentionKind::Permission), "Allow Bash: rm -rf build");
        assert_eq!(head, "Needs permission: Bash \u{b7} rm -rf build");
        assert_eq!(short, "Allow Bash?");
        assert_eq!(
            needs_headline(
                Some(AttentionKind::Permission),
                "Claude needs your permission"
            )
            .0,
            "Needs your permission"
        );
        assert_eq!(
            needs_headline(Some(AttentionKind::Idle), "Waiting for your input").0,
            "Waiting for your input"
        );
    }

    #[test]
    fn idle_model_listens() {
        let g = build(&Model::new(10), None, 5_000);
        assert_eq!(g.view.kind, RunKind::Idle);
        assert_eq!(g.headline, "Listening");
        assert_eq!(g.timer, None);
        assert_eq!(g.cost, None);
    }

    fn glance(kind: RunKind, project: &str, urgent: usize, timer: &str) -> Glance {
        Glance {
            view: RunStateView {
                kind,
                since_ms: 0,
                text: String::new(),
                tools: 0,
                failed: 0,
                session: SessionKey::new("s"),
            },
            urgent,
            attention: None,
            headline: format!("headline {timer}"),
            short: String::new(),
            detail: None,
            timer: Some(timer.into()),
            cost: None,
            plan: None,
            running_tool: None,
            took_ms: None,
            settling: false,
            ticking: true,
            project: project.into(),
            sessions: Vec::new(),
        }
    }

    #[test]
    fn title_only_changes_on_kind_or_label_change() {
        let mut t = TitleTracker::default();
        assert_eq!(
            t.update(&glance(RunKind::Working, "app", 0, "0:01"))
                .as_deref(),
            Some("Working \u{b7} app \u{2014} GlassBox")
        );
        assert_eq!(
            t.update(&glance(RunKind::Working, "app", 0, "0:02")),
            None,
            "a ticking timer keeps the title"
        );
        assert_eq!(
            t.update(&glance(RunKind::NeedsYou, "app", 2, "0:03"))
                .as_deref(),
            Some("\u{25cf} Needs you \u{b7} app (2) \u{2014} GlassBox")
        );
        assert_eq!(t.update(&glance(RunKind::NeedsYou, "app", 2, "0:04")), None);
        assert_eq!(
            t.update(&glance(RunKind::NeedsYou, "site", 2, "0:05"))
                .as_deref(),
            Some("\u{25cf} Needs you \u{b7} site (2) \u{2014} GlassBox")
        );
        assert_eq!(
            t.update(&glance(RunKind::Idle, "site", 0, "")).as_deref(),
            Some("GlassBox")
        );
        assert_eq!(t.update(&glance(RunKind::Idle, "other", 0, "")), None);
        assert_eq!(window_title(RunKind::Done, "", 0), "Done \u{2014} GlassBox");
    }

    #[test]
    fn headline_key_ignores_ticking_digits() {
        assert_eq!(
            headline_key(RunKind::Quiet, "No events for 1:30"),
            headline_key(RunKind::Quiet, "No events for 1:31")
        );
        assert_ne!(
            headline_key(RunKind::Working, "Running npm test"),
            headline_key(RunKind::Working, "Reading app.rs")
        );
    }

    #[test]
    fn helpers_are_utf8_safe() {
        assert_eq!(file_name("C:\\dir\\ファイル.rs"), "ファイル.rs");
        assert_eq!(file_name("/a/b/"), "b");
        assert_eq!(host("example.com/path"), "example.com");
        assert_eq!(host("https://evil.example\\@docs.rs/page"), "evil.example");
        assert_eq!(host("https://evil.example\\@github.com"), "evil.example");
        assert_eq!(first_line("\n  second line\nthird"), "second line");
    }
}
