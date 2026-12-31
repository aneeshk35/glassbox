//! What is happening in a session, in a shape that is easy to draw.
//!
//! [`Story::build`] reads the app's own [`Model`] (and, while replaying, the model as it was at
//! the replayed moment) and lists the steps, agents and files of the task, the code and the
//! command output on show, and whether the agent needs the user. [`crate::Host`] rebuilds it when
//! events arrive and fills in the parts that change with time (how long ago a step began on
//! screen, what is typed so far) every frame.
//!
//! Nothing here is guessed: a step has a result only when the session reported one, and counts
//! are sums of what the session's own events say.

use std::collections::HashMap;
use std::fmt::Display;

use glassbox_core::event::{AttentionKind, BrowseAction, SessionKey, ToolDetail};
use glassbox_core::model::{
    AgentNode, FileState, Model, RunKind, RunState, SPIN_LIMIT_MS, Speaker, ToolCall, Turn,
    file_key,
};
use glassbox_core::provider::{Provider, ToolKind};
use glassbox_core::testparse::{self, TestSummary};
use serde_json::Value;

/// A step that finished stays "what is happening now" this long, unless another starts.
pub const LINGER_S: f32 = 5.0;
/// The same for an edit (its code is still being typed out) and for a failure.
pub const LINGER_LONG_S: f32 = 8.0;
/// Seconds that count as "long ago".
pub const SETTLED: f32 = 1.0e3;
/// Lines of code kept around the change.
const CODE_WINDOW: usize = 160;
/// Lines of command output kept.
const TERM_LINES: usize = 120;
/// Files with their code kept ready (the latest of each agent, at most this many).
const MAX_CODES: usize = 6;
/// Longest line kept, in characters (longer ones are cut with an ellipsis).
const MAX_LINE: usize = 240;

/// What a step does. Every look gives each kind one colour, shape or place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    /// The user asked something.
    Prompt,
    /// The agent said something between steps, planned, or is thinking.
    Think,
    /// Read a file or a folder.
    Read,
    /// Searched the code or the web.
    Search,
    /// Read a web page or used a browser.
    Web,
    /// Started a helper (a subagent).
    Spawn,
    /// Changed or wrote a file.
    Edit,
    /// Ran a command.
    Run,
    /// Used another tool (an MCP server's, say).
    Tool,
    /// The agent's closing words.
    Reply,
}

impl Kind {
    pub const ALL: [Kind; 10] = [
        Kind::Prompt,
        Kind::Think,
        Kind::Read,
        Kind::Search,
        Kind::Web,
        Kind::Spawn,
        Kind::Edit,
        Kind::Run,
        Kind::Tool,
        Kind::Reply,
    ];

    /// What the agent is doing during such a step ("Editing").
    pub fn doing(self) -> &'static str {
        match self {
            Kind::Prompt => "Asked",
            Kind::Think => "Thinking",
            Kind::Read | Kind::Web => "Reading",
            Kind::Search => "Searching",
            Kind::Spawn => "Starting",
            Kind::Edit => "Editing",
            Kind::Run => "Running",
            Kind::Tool => "Using",
            Kind::Reply => "Finished",
        }
    }

    /// The step in a word, for a legend ("edit").
    pub fn word(self) -> &'static str {
        match self {
            Kind::Prompt => "you",
            Kind::Think => "think",
            Kind::Read => "read",
            Kind::Search => "search",
            Kind::Web => "web",
            Kind::Spawn => "helper",
            Kind::Edit => "edit",
            Kind::Run => "run",
            Kind::Tool => "tool",
            Kind::Reply => "done",
        }
    }

    /// Whether it is work (counted), not talk.
    pub fn is_work(self) -> bool {
        !matches!(self, Kind::Prompt | Kind::Think | Kind::Reply)
    }
}

/// How the task is going.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Mood {
    /// Nothing happened yet.
    #[default]
    Empty,
    /// The agent works.
    Working,
    /// The agent waits for the user's permission or answer. The loudest state.
    Needs,
    /// The task ended with an error.
    Failed,
    /// The task ended well.
    Done,
    /// The user stopped it.
    Stopped,
}

/// Which part of the session a story covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Scope {
    /// The latest prompt and what followed.
    #[default]
    Task,
    /// Everything the app still knows of the chat.
    Chat,
}

/// One step.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// The tool call's id (or `say:<seq>` / `ask:<seq>`).
    pub id: String,
    /// Orders steps and names them across rebuilds.
    pub seq: u64,
    pub kind: Kind,
    /// Index in [`Story::agents`].
    pub agent: usize,
    /// "Editing", "Running", ...
    pub verb: String,
    /// The short target: a file name, a command's first line, a host, a query. As it is written
    /// (never change its case when it is shown as code or a file name).
    pub target: String,
    /// The long target: the path in the project, the whole command, the URL.
    pub full: String,
    pub start_ms: u64,
    /// `None` while it runs.
    pub end_ms: Option<u64>,
    /// `Some(false)`: it failed. `None`: it runs, or it ended without a result.
    pub ok: Option<bool>,
    /// Lines added and removed (edits).
    pub add: u32,
    pub del: u32,
    /// Results found (searches), when the tool said.
    pub results: Option<usize>,
    pub tests: Option<TestSummary>,
    /// The result in a few words ("+18 -4", "42 passed", "6 results"), or empty.
    pub result: String,
    /// Index in [`Story::files`].
    pub file: Option<usize>,
    /// The helper it started, an index in [`Story::agents`].
    pub spawned: Option<usize>,

    // --- filled every frame
    /// Seconds since it began on screen ([`SETTLED`] or more: long ago, do not animate).
    pub on: f32,
    /// Seconds since it ended on screen; `None` while it runs.
    pub off: Option<f32>,
    /// It is what its agent does now: it runs, or it ended a moment ago and nothing followed.
    pub active: bool,
}

impl Step {
    pub fn open(&self) -> bool {
        self.end_ms.is_none()
    }
    pub fn failed(&self) -> bool {
        self.ok == Some(false)
    }
    /// How far along it looks, 0..=1: it rises while the step runs (never quite there, as nobody
    /// knows how long it takes) and reaches 1 soon after it ends.
    pub fn progress(&self) -> f32 {
        let run = |s: f32| 0.9 * (1.0 - (-s / 5.0).exp());
        match self.off {
            None => run(self.on),
            Some(off) => {
                let at_end = run((self.on - off).max(0.0));
                at_end + (1.0 - at_end) * (off / 0.5).clamp(0.0, 1.0)
            }
        }
    }
    /// How long it took, in ms (so far, when it runs).
    pub fn took_ms(&self, now_ms: u64) -> u64 {
        self.end_ms.unwrap_or(now_ms).saturating_sub(self.start_ms)
    }
}

/// An agent: index 0 is always the main one, the rest are helpers in the order they came.
#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    /// Empty for the main agent.
    pub id: String,
    /// "Claude", "Tests", "Explore".
    pub name: String,
    /// What it was asked to do.
    pub task: String,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    /// The step it is on, or its last one (an index in [`Story::steps`]).
    pub step: Option<usize>,
    /// Steps of work so far.
    pub steps: usize,
    /// Its latest edited file, an index in [`Story::codes`].
    pub code: Option<usize>,
    /// Seconds since it came on screen, and since it finished.
    pub on: f32,
    pub off: Option<f32>,
}

impl Agent {
    pub fn is_main(&self) -> bool {
        self.id.is_empty()
    }
    pub fn done(&self) -> bool {
        self.end_ms.is_some()
    }
}

/// A file the session read or changed. The order never changes, so a file keeps its place.
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    /// Names it across rebuilds.
    pub key: String,
    /// `theme.ts`
    pub name: String,
    /// `src/theme.ts`
    pub path: String,
    /// `src` (empty at the top of the project).
    pub dir: String,
    /// Lines added and removed so far.
    pub add: u32,
    pub del: u32,
    pub reads: u32,
    pub edits: u32,
    /// The last agent on it.
    pub agent: usize,
    /// The last step on it.
    pub step: usize,
    /// The step working on it now.
    pub active: Option<usize>,
}

/// Code on show: the lines around a file's latest change.
#[derive(Clone, Debug, PartialEq)]
pub struct Code {
    pub path: String,
    pub name: String,
    /// Highlighting language ([`glassbox_core::highlight`]).
    pub language: String,
    pub file: Option<usize>,
    /// The step that made the change.
    pub step: Option<usize>,
    /// Line number (from 1) of `lines[0]`.
    pub first_line: usize,
    pub lines: Vec<String>,
    /// The changed lines: indices into `lines`, end exclusive.
    pub changed: (usize, usize),
    /// Lines the last change added and removed.
    pub added: u32,
    pub removed: u32,
    /// Names this version of the file.
    pub rev: u64,
    /// Characters in the changed lines.
    pub chars: usize,
    /// Characters of the changed lines typed so far.
    pub typed: usize,
}

impl Code {
    /// Whether it is still being typed out.
    pub fn typing(&self) -> bool {
        self.typed < self.chars
    }
    /// The line being typed (an index into `lines`) and how many of its characters show; when
    /// typing is over, the last changed line.
    pub fn head(&self) -> (usize, usize) {
        let mut left = self.typed;
        for i in self.changed.0..self.changed.1 {
            let n = self.lines.get(i).map_or(0, |l| l.chars().count()) + 1;
            if left < n {
                return (i, left);
            }
            left -= n;
        }
        let last = self
            .changed
            .1
            .saturating_sub(1)
            .min(self.lines.len().saturating_sub(1));
        (last, self.lines.get(last).map_or(0, |l| l.chars().count()))
    }
    /// What shows of line `i`: all of it, the part typed so far, or nothing yet.
    pub fn shown(&self, i: usize) -> Option<&str> {
        let line = self.lines.get(i)?;
        if !self.typing() || i < self.changed.0 || i >= self.changed.1 {
            return Some(line);
        }
        let (head, col) = self.head();
        match i.cmp(&head) {
            std::cmp::Ordering::Less => Some(line),
            std::cmp::Ordering::Equal => {
                let end = line.char_indices().nth(col).map_or(line.len(), |(b, _)| b);
                Some(&line[..end])
            }
            std::cmp::Ordering::Greater => None,
        }
    }
}

/// The latest command and what it printed.
#[derive(Clone, Debug, PartialEq)]
pub struct Term {
    pub step: usize,
    pub cmd: String,
    /// What the agent said it is for.
    pub why: String,
    /// The last lines it printed.
    pub lines: Vec<String>,
    /// Lines before those.
    pub hidden: usize,
    pub ok: Option<bool>,
    pub open: bool,
    pub tests: Option<TestSummary>,
    /// Lines shown so far (they come out quickly, not all at once).
    pub shown: usize,
}

/// The latest search or page: what it asked and what came back.
#[derive(Clone, Debug, PartialEq)]
pub struct Finds {
    pub step: usize,
    pub query: String,
    /// (title, address)
    pub items: Vec<(String, String)>,
}

/// The agent waits for the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Needs {
    /// "Allow this command?", "Your turn"
    pub ask: String,
    /// The command, file or question, as written.
    pub what: String,
    /// What the agent said it is for, or empty.
    pub why: String,
    /// It asks for permission (not for words).
    pub permission: bool,
    pub kind: Kind,
    pub step: Option<usize>,
    pub agent: usize,
    pub since_ms: u64,
    /// Seconds since it appeared on screen.
    pub on: f32,
}

/// The one thing to say in the biggest letters.
#[derive(Clone, Debug, PartialEq)]
pub struct Now {
    /// The step it is about.
    pub step: Option<usize>,
    pub agent: usize,
    pub kind: Kind,
    /// "Editing"
    pub verb: String,
    /// "theme.ts"; may be empty ("Thinking").
    pub target: String,
    /// The step it is about failed.
    pub failed: bool,
    /// Seconds since this became the thing to say.
    pub on: f32,
}

impl Default for Now {
    fn default() -> Now {
        Now {
            step: None,
            agent: 0,
            kind: Kind::Think,
            verb: "Ready".to_owned(),
            target: String::new(),
            failed: false,
            on: SETTLED,
        }
    }
}

/// Totals.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    /// Steps of work.
    pub steps: usize,
    pub failed: usize,
    /// Files changed.
    pub files: usize,
    pub add: u32,
    pub del: u32,
    /// Helpers at work now.
    pub helpers: usize,
    /// The latest test run.
    pub tests: Option<TestSummary>,
}

/// Maps time to a place on a timeline (0..=1). Long pauses are squeezed, so every step gets some
/// room however long the session took.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Axis {
    ms: Vec<u64>,
    cum: Vec<f32>,
}

impl Axis {
    fn weight(ms: u64) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        let s = ms as f32 / 1000.0;
        s.min(3.0) + (1.0 + (s - 3.0).max(0.0) / 6.0).ln() * 2.5
    }

    fn new(mut at: Vec<u64>) -> Axis {
        at.sort_unstable();
        at.dedup();
        let mut cum = Vec::with_capacity(at.len());
        let mut sum = 0.0;
        for i in 0..at.len() {
            if i > 0 {
                sum += Axis::weight(at[i] - at[i - 1]);
            }
            cum.push(sum);
        }
        Axis { ms: at, cum }
    }

    /// The first and last moment.
    pub fn span(&self) -> (u64, u64) {
        (
            self.ms.first().copied().unwrap_or(0),
            self.ms.last().copied().unwrap_or(0),
        )
    }

    /// The place of a moment.
    pub fn pos(&self, ms: u64) -> f32 {
        let total = self.cum.last().copied().unwrap_or(0.0);
        if total <= 0.0 {
            return 1.0;
        }
        let i = self.ms.partition_point(|m| *m <= ms);
        if i == 0 {
            return 0.0;
        }
        if i == self.ms.len() {
            return 1.0;
        }
        #[allow(clippy::cast_precision_loss)]
        let f = (ms - self.ms[i - 1]) as f32 / (self.ms[i] - self.ms[i - 1]).max(1) as f32;
        (self.cum[i - 1] + (self.cum[i] - self.cum[i - 1]) * f) / total
    }

    /// The moment at a place.
    pub fn at(&self, pos: f32) -> u64 {
        let total = self.cum.last().copied().unwrap_or(0.0);
        let (first, last) = self.span();
        if total <= 0.0 || pos >= 1.0 {
            return last;
        }
        if pos <= 0.0 {
            return first;
        }
        let want = pos * total;
        let i = self
            .cum
            .partition_point(|c| *c <= want)
            .clamp(1, self.ms.len() - 1);
        let (a, b) = (self.cum[i - 1], self.cum[i]);
        let f = if b > a { (want - a) / (b - a) } else { 0.0 };
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let d = ((self.ms[i] - self.ms[i - 1]) as f32 * f) as u64;
        self.ms[i - 1].saturating_add(d)
    }
}

/// See the module docs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Story {
    /// Changes whenever the story is rebuilt (cache drawings by it).
    pub rev: u64,
    /// Names the task: it changes when a new prompt starts a new picture (in [`Scope::Task`]) or
    /// another chat is shown.
    pub task_id: u64,
    pub scope: Scope,
    /// The project folder's name.
    pub project: String,
    /// The chat's title, when it has one.
    pub title: String,
    /// The latest prompt.
    pub prompt: String,
    pub mood: Mood,
    /// Working, but nothing was heard for a while.
    pub quiet: bool,
    /// Nothing was heard for so long (10 minutes) that the app stopped waiting: the task is as it
    /// was left, still open, and the picture stands still.
    pub asleep: bool,
    pub now: Now,
    pub needs: Option<Needs>,
    /// The agent's closing words (when [`Mood::Done`]), or the error (when [`Mood::Failed`]).
    pub reply: String,
    /// In order of start. Everything up to the moment on show.
    pub steps: Vec<Step>,
    /// While looking back: the steps that come after the moment on show.
    pub ahead: Vec<Step>,
    pub agents: Vec<Agent>,
    pub files: Vec<File>,
    pub codes: Vec<Code>,
    pub term: Option<Term>,
    pub finds: Option<Finds>,
    pub totals: Totals,
    pub axis: Axis,
    /// The moment on show.
    pub now_ms: u64,
    /// Start of the task; its end once it ended.
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    /// The user looks back in time; the session itself may be further.
    pub replay: bool,
    /// Seconds since [`Story::mood`] changed on screen.
    pub mood_on: f32,
}

/// What [`Story::build`] reads.
pub struct Source<'a> {
    /// The session as it is.
    pub live: &'a Model,
    /// The session at the moment on show (the same model when not looking back).
    pub shown: &'a Model,
    pub session: &'a SessionKey,
    pub scope: Scope,
    /// The moment on show (Unix ms).
    pub now_ms: u64,
    pub replay: bool,
}

/// Test results read from command output, kept by call id so output is parsed once.
#[derive(Default)]
pub struct TestCache(HashMap<String, Option<TestSummary>>);

impl Story {
    /// The main agent's name.
    pub fn main_name(&self) -> &str {
        self.agents.first().map_or("Agent", |a| &a.name)
    }
    /// The step on show.
    pub fn now_step(&self) -> Option<&Step> {
        self.now.step.and_then(|i| self.steps.get(i))
    }
    /// The code to show: the agent's on show if it edits, else the latest edit.
    pub fn code(&self) -> Option<&Code> {
        let own = self.agents.get(self.now.agent).and_then(|a| a.code);
        let any = || self.agents.iter().find_map(|a| a.code);
        self.codes.get(own.or_else(any)?)
    }
    /// The code of agent `i`.
    pub fn code_of(&self, i: usize) -> Option<&Code> {
        self.codes.get(self.agents.get(i)?.code?)
    }
    /// The helpers (every agent but the main one), with their index.
    pub fn helpers(&self) -> impl Iterator<Item = (usize, &Agent)> {
        self.agents.iter().enumerate().skip(1)
    }
    /// The steps of agent `i`.
    pub fn steps_of(&self, i: usize) -> impl DoubleEndedIterator<Item = &Step> {
        self.steps.iter().filter(move |s| s.agent == i)
    }
    /// Where the moment on show is on the timeline (0..=1).
    pub fn cursor(&self) -> f32 {
        if self.replay {
            self.axis.pos(self.now_ms)
        } else {
            1.0
        }
    }
    /// How long the task took (so far), in ms.
    pub fn elapsed_ms(&self) -> u64 {
        self.end_ms
            .unwrap_or(self.now_ms)
            .min(self.now_ms.max(self.start_ms))
            .saturating_sub(self.start_ms)
    }
    /// The agent works, or waits for the user.
    pub fn busy(&self) -> bool {
        matches!(self.mood, Mood::Working | Mood::Needs)
    }

    /// Reads the session. `None` when the app knows nothing of it.
    #[allow(clippy::too_many_lines)]
    pub fn build(src: &Source, tests: &mut TestCache) -> Option<Story> {
        let session = src.shown.sessions().get(src.session)?;
        let turn = src.shown.current_turn(src.session);
        let retained_from = src.shown.events().front().map_or(0, |e| e.ts_ms);
        let (from_seq, start_ms) = match (src.scope, turn) {
            (Scope::Task, Some(t)) => (t.prompt_seq, t.prompt_ts),
            (Scope::Task, None) => (0, session.started_ms),
            (Scope::Chat, _) => (
                0,
                src.shown
                    .turns()
                    .iter()
                    .find(|t| t.session == *src.session)
                    .map_or(session.started_ms, |t| t.prompt_ts),
            ),
        };
        // The end of the task on show, as the live session knows it: steps after it belong to
        // the next one.
        let until_seq = match (src.scope, turn) {
            (Scope::Task, Some(t)) => src
                .live
                .turns()
                .iter()
                .filter(|n| n.session == *src.session && n.prompt_seq > t.prompt_seq)
                .map(|n| n.prompt_seq)
                .min()
                .unwrap_or(u64::MAX),
            _ => u64::MAX,
        };
        let cwd = session.cwd.as_deref().unwrap_or("");
        let mut b = Builder {
            src,
            cwd: file_key(cwd),
            agents: Vec::new(),
            by_id: HashMap::new(),
            nodes: &session.agents,
            files: Vec::new(),
            file_at: HashMap::new(),
            tests,
        };
        let main = session
            .provider
            .map_or_else(|| short_label(&session.label), |p| main_name(p).to_owned());
        b.agents
            .push(new_agent(String::new(), main, start_ms, None));
        b.by_id.insert(String::new(), 0);

        let mut story = Story {
            scope: src.scope,
            project: file_name(cwd).to_owned(),
            title: session.title.clone().unwrap_or_default(),
            prompt: turn.map(|t| one_line(&t.prompt)).unwrap_or_default(),
            start_ms,
            end_ms: turn.and_then(|t| t.end_ms),
            now_ms: src.now_ms,
            replay: src.replay,
            task_id: task_id(
                src.session,
                if src.scope == Scope::Task {
                    from_seq
                } else {
                    0
                },
            ),
            ..Story::default()
        };
        story.steps = b.steps(src.shown, from_seq, until_seq, turn);
        b.finish_agents(&mut story.steps, turn);
        if src.replay {
            let seen = src.shown.last_seq();
            let mut ahead = Builder {
                src,
                cwd: b.cwd.clone(),
                agents: b.agents.clone(),
                by_id: b.by_id.clone(),
                nodes: src
                    .live
                    .sessions()
                    .get(src.session)
                    .map_or(&[], |s| &s.agents),
                files: Vec::new(),
                file_at: HashMap::new(),
                tests: b.tests,
            }
            .steps(
                src.live,
                seen.saturating_add(1).max(from_seq),
                until_seq,
                None,
            );
            // A step ahead may belong to a helper that has not come yet: draw it as the main
            // agent's, and never point at a file or helper not on show.
            for s in &mut ahead {
                s.file = None;
                s.spawned = None;
                if s.agent >= b.agents.len() {
                    s.agent = 0;
                }
            }
            story.ahead = ahead;
        }
        story.agents = b.agents;
        story.files = b.files;

        // What it is doing, and whether it needs the user.
        let view = src.shown.run_state(src.session, src.now_ms);
        let ended = turn.is_some_and(|t| t.end_ms.is_some());
        // A turn whose end the agent reports and has not: it never "finished", however long ago
        // the last word was.
        let reports = session.hook_agent().is_some_and(Provider::ends_turns);
        let open = turn.is_some_and(|t| {
            t.end_ms.is_none() && !t.interrupted && (!t.implicit || t.resumed || reports)
        });
        let silent = view.kind == RunKind::Idle && open;
        let works = matches!(session.state, RunState::Working { .. });
        story.quiet = view.kind == RunKind::Quiet || (silent && works);
        story.asleep = silent;
        story.mood = match (&session.state, view.kind) {
            _ if turn.is_none() && story.steps.is_empty() => Mood::Empty,
            (
                RunState::NeedsYou {
                    kind: AttentionKind::Idle,
                    ..
                },
                _,
            ) => Mood::Done,
            (_, RunKind::NeedsYou) => Mood::Needs,
            (RunState::NeedsYou { .. }, _) if silent => Mood::Needs,
            _ if silent && works => Mood::Working,
            (_, RunKind::Working | RunKind::Quiet) => Mood::Working,
            (RunState::Error { .. }, _) => Mood::Failed,
            _ if turn.is_some_and(|t| t.interrupted) => Mood::Stopped,
            // A turn the app has not heard of for long: it is over, however it ended.
            _ if ended || !story.steps.is_empty() => Mood::Done,
            _ => Mood::Empty,
        };
        if story.mood == Mood::Needs
            && let RunState::NeedsYou {
                kind,
                text,
                since_ms,
            } = &session.state
        {
            story.needs = Some(needs_of(&story, *kind, text, *since_ms, src));
        }
        // Over without an end of its own (a program that never reports one): it ended with the
        // last thing it did, so the time it took stands still.
        if matches!(story.mood, Mood::Done | Mood::Failed | Mood::Stopped) && story.end_ms.is_none()
        {
            let last = story
                .steps
                .iter()
                .map(|s| s.end_ms.unwrap_or(s.start_ms))
                .max()
                .unwrap_or(session.last_ms)
                .clamp(start_ms, src.now_ms.max(start_ms));
            story.end_ms = Some(last);
            story.agents[0].end_ms = Some(last);
        }
        story.close(session, turn, src);
        story.codes(src);
        story.term = term_of(&story, src);
        story.finds = finds_of(&story, src);
        story.sum();
        story.timeline(src, retained_from);
        Some(story)
    }

    /// The closing words or the error.
    fn close(
        &mut self,
        session: &glassbox_core::model::Session,
        turn: Option<&Turn>,
        src: &Source,
    ) {
        match self.mood {
            Mood::Failed => {
                // What the agent said of it, else what failed; the bare error only without both.
                let failed = self.steps.iter().rposition(|s| s.failed());
                let since = failed.map_or(u64::MAX, |i| self.steps[i].start_ms);
                let said = src.shown.transcript().iter().rev().find(|t| {
                    t.session == *src.session
                        && t.speaker == Speaker::Assistant
                        && t.ts_ms >= since
                        && !t.text.trim().is_empty()
                });
                let bare = match &session.state {
                    RunState::Error { text, .. } => Some(text.as_str()),
                    _ => turn.and_then(|t| t.last_error.as_deref()),
                };
                self.reply = match (said, failed.map(|i| &self.steps[i]), bare) {
                    (Some(t), _, _) => clip_words(&plain(&t.text), 280),
                    (None, Some(s), _) if s.kind == Kind::Run => {
                        let exit = bare
                            .and_then(|b| b.rsplit_once(" (exit "))
                            .map_or(String::new(), |(_, n)| format!(" (exit {n}"));
                        format!("{} failed{exit}", s.target)
                    }
                    (_, _, bare) => one_line(bare.unwrap_or_default()),
                };
            }
            Mood::Done | Mood::Stopped => {
                let from = turn.map_or(0, |t| t.prompt_seq);
                if let Some(t) = src.shown.transcript().iter().rev().find(|t| {
                    t.session == *src.session && t.speaker == Speaker::Assistant && t.seq >= from
                }) {
                    self.reply = clip_words(&plain(&t.text), 280);
                    // The last thing said closes the task: it is no "think" step.
                    let id = format!("say:{}", t.seq);
                    if let Some(s) = self.steps.iter_mut().rev().find(|s| s.id == id) {
                        s.kind = Kind::Reply;
                        s.verb = Kind::Reply.doing().to_owned();
                    }
                }
            }
            _ => {}
        }
    }

    /// The code each agent edited last (the ones at work first).
    fn codes(&mut self, src: &Source) {
        let mut order: Vec<usize> = (0..self.agents.len()).collect();
        order.sort_by_key(|&i| {
            (
                i != 0,
                self.agents[i].done(),
                std::cmp::Reverse(self.agents[i].start_ms),
            )
        });
        for i in order {
            if self.codes.len() >= MAX_CODES {
                break;
            }
            let last = self
                .steps
                .iter()
                .enumerate()
                .rev()
                .find(|(_, s)| s.agent == i && s.kind == Kind::Edit && s.file.is_some());
            let Some((at, step)) = last else { continue };
            let Some(file) = step.file else { continue };
            let Some(state) = src.shown.files().get(&self.files[file].key) else {
                continue;
            };
            let code = code_of(state, &self.files[file], file, at);
            self.agents[i].code = Some(self.codes.len());
            self.codes.push(code);
        }
    }

    fn sum(&mut self) {
        let mut t = Totals::default();
        for s in &self.steps {
            if s.kind.is_work() {
                t.steps += 1;
                t.failed += usize::from(s.failed());
            }
            if s.tests.is_some() {
                t.tests = s.tests;
            }
        }
        for f in &self.files {
            t.files += usize::from(f.edits > 0);
            t.add += f.add;
            t.del += f.del;
        }
        t.helpers = self.helpers().filter(|(_, a)| !a.done()).count();
        self.totals = t;
    }

    fn timeline(&mut self, src: &Source, retained_from: u64) {
        let mut at: Vec<u64> = self
            .steps
            .iter()
            .chain(&self.ahead)
            .flat_map(|s| [Some(s.start_ms), s.end_ms])
            .flatten()
            .collect();
        at.push(self.start_ms);
        at.extend(self.end_ms);
        if !src.replay && self.busy() {
            at.push(src.now_ms);
        }
        if src.replay {
            at.push(src.now_ms);
        }
        // Only what can be gone back to.
        let from = self.start_ms.max(retained_from.min(src.now_ms));
        at.retain(|m| *m >= from);
        self.axis = Axis::new(at);
    }

    /// The thing to say in big letters, from the steps' current ages.
    pub(crate) fn pick_now(&self) -> Now {
        let of = |i: usize| {
            let s = &self.steps[i];
            Now {
                step: Some(i),
                agent: s.agent,
                kind: s.kind,
                verb: s.verb.clone(),
                target: s.target.clone(),
                failed: s.failed(),
                on: 0.0,
            }
        };
        let say = |kind: Kind, verb: &str, target: &str| Now {
            step: None,
            agent: 0,
            kind,
            verb: verb.to_owned(),
            target: target.to_owned(),
            failed: false,
            on: 0.0,
        };
        match self.mood {
            Mood::Empty => say(Kind::Think, "Ready", ""),
            Mood::Needs => match &self.needs {
                Some(n) => Now {
                    step: n.step,
                    agent: n.agent,
                    kind: n.kind,
                    verb: "Needs you".to_owned(),
                    target: n.what.clone(),
                    failed: false,
                    on: 0.0,
                },
                None => say(Kind::Think, "Needs you", ""),
            },
            Mood::Done => say(Kind::Reply, "Finished", &self.prompt),
            Mood::Stopped => say(Kind::Reply, "Stopped", &self.prompt),
            Mood::Failed => Now {
                failed: true,
                step: self.steps.iter().rposition(Step::failed),
                ..say(Kind::Run, "Failed", &self.reply)
            },
            Mood::Working => {
                let own = self
                    .agents
                    .first()
                    .and_then(|a| a.step)
                    .filter(|i| self.steps[*i].active);
                // The main agent only waits for helpers: show what a helper does.
                let waits = own.is_some_and(|i| self.steps[i].kind == Kind::Spawn);
                let helper = || {
                    self.helpers()
                        .filter_map(|(_, a)| a.step)
                        .filter(|i| self.steps[*i].active)
                        .max_by_key(|i| self.steps[*i].seq)
                };
                match own {
                    Some(i) if !waits => of(i),
                    _ => match helper().or(own) {
                        Some(i) => of(i),
                        None if self.totals.helpers > 0 => {
                            let n = self.totals.helpers;
                            say(
                                Kind::Spawn,
                                "Waiting",
                                &format!("for {n} helper{}", if n == 1 { "" } else { "s" }),
                            )
                        }
                        None => say(Kind::Think, "Thinking", ""),
                    },
                }
            }
        }
    }
}

struct Builder<'a> {
    src: &'a Source<'a>,
    /// The project folder, as a file key.
    cwd: String,
    agents: Vec<Agent>,
    by_id: HashMap<String, usize>,
    nodes: &'a [AgentNode],
    files: Vec<File>,
    file_at: HashMap<String, usize>,
    tests: &'a mut TestCache,
}

fn new_agent(id: String, name: String, start_ms: u64, end_ms: Option<u64>) -> Agent {
    Agent {
        id,
        name,
        task: String::new(),
        start_ms,
        end_ms,
        step: None,
        steps: 0,
        code: None,
        on: SETTLED,
        off: None,
    }
}

impl Builder<'_> {
    /// The index of an agent, adding it when it is new.
    fn agent(&mut self, id: Option<&str>) -> usize {
        let id = id.unwrap_or("");
        if let Some(i) = self.by_id.get(id) {
            return *i;
        }
        let node = self.nodes.iter().find(|n| n.id == id);
        let i = self.agents.len();
        let kind = node.and_then(|n| n.agent_type.as_deref()).unwrap_or("");
        let name = if kind.is_empty() || kind == "general-purpose" {
            format!("Helper {i}")
        } else {
            pretty_name(kind)
        };
        self.agents.push(new_agent(
            id.to_owned(),
            name,
            node.map_or(self.src.now_ms, |n| n.started_ms),
            node.and_then(|n| n.ended_ms),
        ));
        self.by_id.insert(id.to_owned(), i);
        i
    }

    /// The steps of `model` whose events are in `from..until`.
    fn steps(&mut self, model: &Model, from: u64, until: u64, turn: Option<&Turn>) -> Vec<Step> {
        let key = self.src.session;
        let mut steps = Vec::new();
        for t in model.turns().iter().filter(|t| {
            t.session == *key
                && t.prompt_seq >= from
                && t.prompt_seq < until
                && !t.prompt.is_empty()
        }) {
            steps.push(self.said(
                format!("ask:{}", t.prompt_seq),
                t.prompt_seq,
                Kind::Prompt,
                &t.prompt,
                t.prompt_ts,
            ));
        }
        for t in model.transcript().iter().filter(|t| {
            t.session == *key && t.speaker == Speaker::Assistant && t.seq >= from && t.seq < until
        }) {
            if !t.text.trim().is_empty() {
                steps.push(self.said(
                    format!("say:{}", t.seq),
                    t.seq,
                    Kind::Think,
                    &t.text,
                    t.ts_ms,
                ));
            }
        }
        // Helpers in the order they came, so each keeps its place.
        let lost = self.lost_helpers(model, turn);
        let started: Vec<String> = self
            .nodes
            .iter()
            .filter(|n| {
                let end = n.ended_ms.or_else(|| lost.get(n.id.as_str()).copied());
                n.started_seq < until
                    && (n.started_seq >= from
                        || turn.is_some_and(|t| end.is_none_or(|e| e >= t.prompt_ts)))
            })
            .map(|n| n.id.clone())
            .collect();
        for id in started {
            self.agent(Some(&id));
        }
        for t in model
            .tool_calls()
            .iter()
            .filter(|t| t.session == *key && t.start_seq >= from && t.start_seq < until)
        {
            let s = self.call(t, model);
            steps.push(s);
        }
        steps.sort_by_key(|s| s.seq);
        for (i, s) in steps.iter().enumerate() {
            if let Some(f) = s.file.and_then(|f| self.files.get_mut(f)) {
                f.step = i;
                f.agent = s.agent;
            }
        }
        steps
    }

    /// Helpers of an earlier task that never said they finished and are not at work any more,
    /// with the time they were last heard of: the task was stopped, the call that started them
    /// was cut off, or they have been silent for long. One sent off to work in the background
    /// is none of these and stays.
    fn lost_helpers(&self, model: &Model, turn: Option<&Turn>) -> HashMap<String, u64> {
        let mut lost = HashMap::new();
        let Some(turn) = turn else { return lost };
        let open = |n: &AgentNode| n.ended_ms.is_none() && n.started_seq < turn.prompt_seq;
        if !self.nodes.iter().any(open) {
            return lost;
        }
        let key = self.src.session;
        let parents = model.agent_parents(key);
        for (k, n) in self.nodes.iter().enumerate().filter(|(_, n)| open(n)) {
            let last = model
                .tool_calls()
                .iter()
                .filter(|t| t.session == *key && t.agent.as_deref() == Some(n.id.as_str()))
                .map(|t| t.ended_ms.unwrap_or(t.started_ms))
                .max()
                .unwrap_or(0)
                .max(n.started_ms);
            let own = model
                .turns()
                .iter()
                .rev()
                .find(|t| t.session == *key && t.prompt_seq <= n.started_seq);
            let stopped = own.filter(|t| t.interrupted).and_then(|t| t.end_ms);
            let cut = parents
                .get(k)
                .copied()
                .flatten()
                .and_then(|c| model.tool_calls().get(c))
                .filter(|c| c.ok.is_none())
                .and_then(|c| c.ended_ms);
            // Heard of after that, it was not over.
            let over = stopped.or(cut).is_some_and(|end| last <= end);
            if over || self.src.now_ms.saturating_sub(last) >= SPIN_LIMIT_MS {
                lost.insert(n.id.clone(), last);
            }
        }
        lost
    }

    /// Something the user or the agent said.
    #[allow(clippy::unused_self)]
    fn said(&self, id: String, seq: u64, kind: Kind, text: &str, ts_ms: u64) -> Step {
        let line = one_line(&plain(text));
        Step {
            id,
            seq,
            kind,
            agent: 0,
            verb: kind.doing().to_owned(),
            target: clip(&line, 90),
            full: clip(&line, 280),
            start_ms: ts_ms,
            end_ms: Some(ts_ms),
            ok: Some(true),
            add: 0,
            del: 0,
            results: None,
            tests: None,
            result: String::new(),
            file: None,
            spawned: None,
            on: SETTLED,
            off: Some(SETTLED),
            active: false,
        }
    }

    /// A tool call.
    fn call(&mut self, t: &ToolCall, model: &Model) -> Step {
        let agent = self.agent(t.agent.as_deref());
        let field = |k: &str| {
            t.input
                .get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        };
        let path = || {
            field("file_path")
                .or_else(|| field("notebook_path"))
                .or_else(|| field("path"))
        };
        let summary = one_line(&t.summary);
        let mut kind = kind_of(t, field("pattern").is_some());
        let mut verb = kind.doing().to_owned();
        let mut file = None;
        let (target, full) = match kind {
            Kind::Read | Kind::Edit => {
                let p = path().map_or_else(|| summary.clone(), str::to_owned);
                let rel = self.relative(&p);
                if !rel.is_empty() && (kind == Kind::Edit || !p.ends_with(['/', '\\'])) {
                    file = Some(self.file(
                        t.target_key.clone().unwrap_or_else(|| file_key(&p)),
                        &rel,
                        agent,
                        kind == Kind::Edit,
                        t.diffstat.filter(|_| t.ok != Some(false)),
                    ));
                }
                if t.kind == ToolKind::Write && t.new_file {
                    "Writing".clone_into(&mut verb);
                }
                (clip_middle(file_name(&rel), 90), clip_middle(&rel, 280))
            }
            Kind::Run => {
                let c = field("command").unwrap_or(&t.summary);
                (clip(&one_line(c), 90), clip(c.trim(), 600))
            }
            Kind::Search => {
                let q = field("pattern")
                    .or_else(|| field("query"))
                    .unwrap_or(&t.summary);
                (clip(&one_line(q), 90), clip(q.trim(), 280))
            }
            Kind::Web => {
                let url = field("url")
                    .map(str::to_owned)
                    .or_else(|| match t.detail.as_deref() {
                        Some(ToolDetail::Browse(d)) => d
                            .steps
                            .iter()
                            .rev()
                            .find(|s| !s.target.is_empty())
                            .map(|s| {
                                if s.action == BrowseAction::Search {
                                    kind = Kind::Search;
                                    Kind::Search.doing().clone_into(&mut verb);
                                }
                                s.target.clone()
                            }),
                        _ => None,
                    });
                let url = url.unwrap_or_else(|| summary.clone());
                let short = if url.contains("://") {
                    host(&url).to_owned()
                } else {
                    one_line(&url)
                };
                (clip(&short, 90), clip(&url, 280))
            }
            Kind::Spawn => {
                let what = field("description").unwrap_or(&t.summary);
                (clip(&one_line(what), 90), clip(&one_line(what), 280))
            }
            Kind::Think => {
                "Planning".clone_into(&mut verb);
                (clip(&summary, 90), clip(&summary, 280))
            }
            _ => {
                let name = t
                    .tool
                    .strip_prefix("mcp__")
                    .and_then(|r| r.split_once("__"))
                    .map_or_else(
                        || t.tool.clone(),
                        |(server, tool)| format!("{server} {}", tool.replace('_', " ")),
                    );
                let full = if summary.is_empty() {
                    name.clone()
                } else {
                    format!("{name}: {summary}")
                };
                (clip(&name, 90), clip(&full, 280))
            }
        };
        let tests = (kind == Kind::Run && t.ended_ms.is_some())
            .then(|| self.test_result(t, model))
            .flatten();
        let results = match t.detail.as_deref() {
            Some(ToolDetail::Search(d)) if t.ended_ms.is_some() => Some(d.links.len()),
            Some(ToolDetail::Browse(d)) if kind == Kind::Search && t.ended_ms.is_some() => {
                Some(d.steps.iter().map(|s| s.links.len()).sum())
            }
            _ => None,
        }
        .filter(|n| *n > 0);
        let (add, del) = t.diffstat.unwrap_or((0, 0));
        Step {
            id: t.id.clone(),
            seq: t.start_seq,
            kind,
            agent,
            verb,
            target,
            full,
            start_ms: t.started_ms,
            end_ms: t.ended_ms,
            ok: t.ok,
            add,
            del,
            results,
            tests,
            result: result_words(kind, t.ok, t.ended_ms.is_some(), (add, del), results, tests),
            file,
            spawned: None,
            on: SETTLED,
            off: t.ended_ms.map(|_| SETTLED),
            active: false,
        }
    }

    fn test_result(&mut self, t: &ToolCall, model: &Model) -> Option<TestSummary> {
        if let Some(r) = self.tests.0.get(&t.id) {
            return *r;
        }
        let e = model
            .terminal()
            .iter()
            .rev()
            .find(|e| e.id == t.id && e.session == t.session)?;
        e.ended_ms?;
        let r = testparse::parse(&e.stdout, &e.stderr);
        if self.tests.0.len() > 4_000 {
            self.tests.0.clear();
        }
        self.tests.0.insert(t.id.clone(), r);
        r
    }

    fn file(
        &mut self,
        key: String,
        rel: &str,
        agent: usize,
        edit: bool,
        stat: Option<(u32, u32)>,
    ) -> usize {
        let i = *self.file_at.entry(key.clone()).or_insert_with(|| {
            self.files.push(File {
                key,
                name: clip_middle(file_name(rel), 90),
                path: clip_middle(rel, 280),
                dir: clip_middle(rel.rsplit_once('/').map_or("", |(d, _)| d), 280),
                add: 0,
                del: 0,
                reads: 0,
                edits: 0,
                agent,
                step: 0,
                active: None,
            });
            self.files.len() - 1
        });
        let f = &mut self.files[i];
        if edit {
            f.edits += 1;
            let (a, d) = stat.unwrap_or((0, 0));
            f.add = f.add.saturating_add(a);
            f.del = f.del.saturating_add(d);
        } else {
            f.reads += 1;
        }
        i
    }

    /// `path` inside the project folder.
    fn relative(&self, path: &str) -> String {
        let p = file_key(path.trim());
        if self.cwd.is_empty() {
            return p;
        }
        let n = self.cwd.trim_end_matches('/').len();
        let inside = p.is_char_boundary(n)
            && p.len() > n
            && p[..n].eq_ignore_ascii_case(self.cwd.trim_end_matches('/'))
            && p[n..].starts_with('/');
        if inside { p[n + 1..].to_owned() } else { p }
    }

    /// Links each helper to the step that started it, and names it by its task.
    fn finish_agents(&mut self, steps: &mut [Step], turn: Option<&Turn>) {
        let model = self.src.shown;
        let parents = model.agent_parents(self.src.session);
        for (k, node) in self.nodes.iter().enumerate() {
            let Some(&i) = self.by_id.get(&node.id) else {
                continue;
            };
            let Some(call) = parents
                .get(k)
                .copied()
                .flatten()
                .and_then(|c| model.tool_calls().get(c))
            else {
                continue;
            };
            let field = |k: &str| call.input.get(k).and_then(Value::as_str).unwrap_or("");
            self.agents[i].task = clip(&one_line(field("description")), 120);
            if let Some(s) = steps.iter_mut().find(|s| s.seq == call.start_seq) {
                s.spawned = Some(i);
            }
        }
        for (id, last) in self.lost_helpers(model, turn) {
            if let Some(&i) = self.by_id.get(&id) {
                self.agents[i].end_ms = Some(last);
            }
        }
        // The turn is over: so is every helper that never said it finished.
        if let Some(end) = turn.and_then(|t| t.end_ms) {
            for a in self.agents.iter_mut().skip(1) {
                a.end_ms = a.end_ms.or(Some(end));
            }
        }
        for (i, s) in steps.iter().enumerate() {
            let a = &mut self.agents[s.agent];
            a.steps += usize::from(s.kind.is_work());
            if s.kind != Kind::Prompt {
                a.step = Some(i);
            }
        }
        self.agents[0].end_ms = turn.and_then(|t| t.end_ms);
    }
}

fn kind_of(t: &ToolCall, has_pattern: bool) -> Kind {
    match t.kind {
        ToolKind::Shell => Kind::Run,
        ToolKind::Read if has_pattern => Kind::Search,
        ToolKind::Read => Kind::Read,
        ToolKind::Write | ToolKind::Edit => Kind::Edit,
        ToolKind::Search => Kind::Search,
        ToolKind::Fetch | ToolKind::Browse => Kind::Web,
        ToolKind::Agent => Kind::Spawn,
        ToolKind::Plan => Kind::Think,
        ToolKind::Mcp | ToolKind::Other => {
            if t.tool == "TodoWrite" {
                Kind::Think
            } else {
                Kind::Tool
            }
        }
    }
}

fn result_words(
    kind: Kind,
    ok: Option<bool>,
    ended: bool,
    (add, del): (u32, u32),
    results: Option<usize>,
    tests: Option<TestSummary>,
) -> String {
    if !ended {
        return String::new();
    }
    if let Some(t) = tests {
        return if t.failed > 0 {
            format!("{} failed", t.failed)
        } else {
            format!("{} passed", t.passed)
        };
    }
    if ok == Some(false) {
        return "failed".to_owned();
    }
    if ok.is_none() {
        return "stopped".to_owned();
    }
    match kind {
        Kind::Edit if add == 0 && del == 0 => "no change".to_owned(),
        Kind::Edit => plus_minus(add, del),
        Kind::Search => match results {
            Some(1) => "1 result".to_owned(),
            Some(n) => format!("{n} results"),
            None => String::new(),
        },
        Kind::Run => "ok".to_owned(),
        _ => String::new(),
    }
}

fn needs_of(story: &Story, kind: AttentionKind, text: &str, since_ms: u64, src: &Source) -> Needs {
    // "Allow Bash: npm run build"
    let named = text.strip_prefix("Allow ").map(|r| {
        r.split_once(':')
            .map_or((r.trim(), ""), |(t, s)| (t.trim(), s.trim()))
    });
    let permission = kind == AttentionKind::Permission;
    let open = |i: &usize| story.steps[*i].open() && story.steps[*i].kind.is_work();
    let newest = |f: &dyn Fn(&Step) -> bool| {
        (0..story.steps.len())
            .rev()
            .filter(open)
            .find(|i| f(&story.steps[*i]))
    };
    let tool = |s: &Step| src.shown.tool(&s.id).map(|t| t.tool.clone());
    let step = named
        .and_then(|(name, _)| newest(&|s| tool(s).as_deref() == Some(name)))
        .or_else(|| newest(&|s| s.kind != Kind::Spawn))
        .filter(|_| permission);
    let s = step.map(|i| &story.steps[i]);
    let call = s.and_then(|s| src.shown.tool(&s.id));
    let why = call
        .and_then(|c| c.input.get("description"))
        .and_then(Value::as_str)
        .map(one_line)
        .unwrap_or_default();
    let ask = if permission {
        match s.map(|s| s.kind) {
            Some(Kind::Run) => "Allow this command?",
            Some(Kind::Edit) => "Allow this edit?",
            Some(Kind::Web | Kind::Search) => "Allow this look-up?",
            Some(Kind::Read) => "Allow this read?",
            _ => "Allow this?",
        }
        .to_owned()
    } else {
        "Your turn".to_owned()
    };
    let what = match (s, named) {
        (Some(s), _) if matches!(s.kind, Kind::Run) => clip(&one_line(&s.full), 600),
        (Some(s), _) => clip(&s.full, 600),
        (None, Some((name, ""))) => clip(&one_line(name), 600),
        (None, Some((_, sum))) => clip(&one_line(sum), 600),
        (None, None) => clip(&one_line(text), 600),
    };
    Needs {
        ask,
        what,
        why,
        permission,
        kind: s.map_or(Kind::Think, |s| s.kind),
        step,
        agent: s.map_or(0, |s| s.agent),
        since_ms,
        on: SETTLED,
    }
}

fn code_of(state: &FileState, file: &File, index: usize, step: usize) -> Code {
    let total = state.content.lines().count();
    let (lo, hi) = state.changed_lines.unwrap_or((1, 0));
    let lo = lo.clamp(1, total.max(1));
    let hi = hi.min(total).max(lo.saturating_sub(1));
    // Keep the change with some lines above it; a huge change keeps its first part.
    let from = lo.saturating_sub(1 + CODE_WINDOW / 4);
    let lines: Vec<String> = state
        .content
        .lines()
        .skip(from)
        .take(CODE_WINDOW)
        .map(|l| clip(&l.replace('\t', "    "), MAX_LINE))
        .collect();
    let changed = (
        (lo - 1 - from).min(lines.len()),
        hi.saturating_sub(from).min(lines.len()),
    );
    let changed = (changed.0, changed.1.max(changed.0));
    let chars = lines[changed.0..changed.1]
        .iter()
        .map(|l| l.chars().count() + 1)
        .sum();
    Code {
        path: file.path.clone(),
        name: file.name.clone(),
        language: state.language.clone(),
        file: Some(index),
        step: Some(step),
        first_line: from + 1,
        lines,
        changed,
        added: state.added,
        removed: state.removed,
        rev: state.last_change_seq,
        chars,
        typed: chars,
    }
}

fn term_of(story: &Story, src: &Source) -> Option<Term> {
    let (at, step) = story
        .steps
        .iter()
        .enumerate()
        .rev()
        .find(|(_, s)| s.kind == Kind::Run)?;
    let e = src
        .shown
        .terminal()
        .iter()
        .rev()
        .find(|e| e.id == step.id && e.session == *src.session);
    let mut all: Vec<String> = Vec::new();
    let mut hidden = 0;
    if let Some(e) = e {
        for part in [&e.stdout, &e.stderr] {
            let n = part.lines().count();
            hidden += n.saturating_sub(TERM_LINES);
            all.extend(
                part.lines()
                    .skip(n.saturating_sub(TERM_LINES))
                    .map(|l| clip(strip_ansi(l).trim_end(), MAX_LINE)),
            );
        }
    }
    while all.last().is_some_and(String::is_empty) {
        all.pop();
    }
    let cut = all.len().saturating_sub(TERM_LINES);
    all.drain(..cut);
    Some(Term {
        step: at,
        cmd: step.full.clone(),
        why: e
            .and_then(|e| e.description.as_deref())
            .map(one_line)
            .unwrap_or_default(),
        shown: all.len(),
        lines: all,
        hidden: hidden + cut,
        ok: step.ok,
        open: step.open(),
        tests: step.tests,
    })
}

fn finds_of(story: &Story, src: &Source) -> Option<Finds> {
    let (at, step) = story
        .steps
        .iter()
        .enumerate()
        .rev()
        .find(|(_, s)| matches!(s.kind, Kind::Search | Kind::Web))?;
    let call = src.shown.tool(&step.id)?;
    let links = match call.detail.as_deref() {
        Some(ToolDetail::Search(d)) => d.links.clone(),
        Some(ToolDetail::Browse(d)) => d.steps.iter().flat_map(|s| s.links.clone()).collect(),
        _ => Vec::new(),
    };
    Some(Finds {
        step: at,
        query: step.full.clone(),
        items: links
            .into_iter()
            .take(12)
            .map(|l| {
                let title = if l.title.trim().is_empty() {
                    host(&l.url).to_owned()
                } else {
                    one_line(&l.title)
                };
                (clip(&title, 120), host(&l.url).to_owned())
            })
            .collect(),
    })
}

fn task_id(session: &SessionKey, from: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    session.as_str().hash(&mut h);
    from.hash(&mut h);
    h.finish()
}

fn main_name(p: Provider) -> &'static str {
    match p {
        Provider::DeepSeekHarness => "DeepSeek",
        other => other.badge(),
    }
}

fn short_label(label: &str) -> String {
    match label {
        "" => "Agent".to_owned(),
        l if l.starts_with("Claude") => "Claude".to_owned(),
        l => clip(l, 24),
    }
}

/// `test-writer` as "Test writer".
fn pretty_name(kind: &str) -> String {
    let s = kind
        .rsplit(':')
        .next()
        .unwrap_or(kind)
        .replace(['-', '_'], " ");
    let mut c = s.trim().chars();
    let s = c
        .next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect());
    let cut = clip(&s, 24);
    // Cut between words rather than inside one.
    match cut.rsplit_once(' ') {
        Some((words, _)) if cut != s && words.chars().count() >= 12 => {
            format!("{words}\u{2026}")
        }
        _ => cut,
    }
}

/// Lines added and removed, without what is zero: "+18 \u{2212}4", "+18", "\u{2212}4", or nothing.
pub fn plus_minus(add: impl Display, del: impl Display) -> String {
    let (add, del) = (add.to_string(), del.to_string());
    match (add.as_str(), del.as_str()) {
        ("0", "0") => String::new(),
        (_, "0") => format!("+{add}"),
        ("0", _) => format!("\u{2212}{del}"),
        _ => format!("+{add} \u{2212}{del}"),
    }
}

/// The last part of a path (either separator).
pub fn file_name(path: &str) -> &str {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The host of a URL.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    host.strip_prefix("www.").unwrap_or(host)
}

/// `s` with every run of white space as one space.
pub fn one_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(1024));
    for w in s.split_whitespace() {
        if out.len() > 4096 {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// `s` cut to `max` characters, with an ellipsis when something is missing.
pub fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        None => s.to_owned(),
        Some(_) => {
            let keep: String = s.chars().take(max.saturating_sub(1)).collect();
            format!("{}\u{2026}", keep.trim_end())
        }
    }
}

/// [`clip`], but the middle goes: a file keeps its ending.
fn clip_middle(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_owned();
    }
    let tail = max / 3;
    let head: String = s.chars().take(max.saturating_sub(tail + 1)).collect();
    let tail: String = s.chars().skip(n - tail).collect();
    format!("{head}\u{2026}{tail}")
}

/// [`clip`], but between words.
fn clip_words(s: &str, max: usize) -> String {
    let cut = clip(s, max);
    match cut.rfind(char::is_whitespace) {
        Some(at) if cut != s && at > cut.len() / 2 => {
            format!("{}\u{2026}", cut[..at].trim_end_matches([',', ' ', '\n']))
        }
        _ => cut,
    }
}

/// Markdown marks removed from prose (`**`, backticks, heading and list marks), and its blank
/// lines: a look has room for a few lines only.
fn plain(s: &str) -> String {
    s.lines()
        .map(|l| {
            let l = l.trim_start();
            let l = l.trim_start_matches('#').trim_start();
            let l = l
                .strip_prefix("- ")
                .or_else(|| l.strip_prefix("* "))
                .unwrap_or(l);
            l.replace("**", "").replace('`', "").trim_end().to_owned()
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A line without terminal colour codes; a line redrawn with `\r` keeps its last version.
fn strip_ansi(line: &str) -> String {
    let line = line.trim_end_matches('\r');
    let line = line.rsplit('\r').next().unwrap_or(line);
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            if !c.is_control() || c == '\t' {
                out.push(c);
            }
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                // An OSC (a window title, a link) ends with BEL or ESC \.
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out.replace('\t', "    ")
}

/// A clock: `m:ss`, or `h:mm:ss` from an hour.
pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timeline_gives_every_step_room_and_reads_back() {
        let hour = 3_600_000;
        let a = Axis::new(vec![0, 1_000, 2_000, 2_000 + hour, 2_000 + hour + 1_000]);
        assert!(a.pos(0).abs() < 1e-6);
        assert!((a.pos(u64::MAX) - 1.0).abs() < 1e-6);
        assert!(a.pos(1_000) > 0.03, "{}", a.pos(1_000));
        for ms in [0, 500, 1_500, 2_000, 2_000 + hour] {
            let back = a.at(a.pos(ms));
            assert!(back.abs_diff(ms) < 2_000, "{ms} came back as {back}");
        }
        assert!((Axis::default().pos(5) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn terminal_codes_are_removed() {
        assert_eq!(strip_ansi("\u{1b}[32m\u{2713} ok\u{1b}[0m"), "\u{2713} ok");
        assert_eq!(strip_ansi("10%\r50%\r100%"), "100%");
        assert_eq!(
            strip_ansi("\u{1b}]8;;http://x\u{7}link\u{1b}]8;;\u{7}"),
            "link"
        );
    }

    #[test]
    fn text_is_cut_on_characters() {
        assert_eq!(clip("h\u{e9}llo", 5), "h\u{e9}llo");
        assert_eq!(clip("h\u{e9}llo w", 5), "h\u{e9}ll\u{2026}");
        assert_eq!(host("https://user@www.docs.rs/egui?q"), "docs.rs");
        assert_eq!(file_name("C:\\a\\b.rs"), "b.rs");
        assert_eq!(pretty_name("plugin:test-writer"), "Test writer");
    }

    #[test]
    fn code_types_out_line_by_line() {
        let mut c = Code {
            path: String::new(),
            name: String::new(),
            language: String::new(),
            file: None,
            step: None,
            first_line: 1,
            lines: vec!["a".into(), "bc".into(), "de".into(), "f".into()],
            changed: (1, 3),
            added: 2,
            removed: 0,
            rev: 1,
            chars: 6,
            typed: 1,
        };
        assert_eq!(c.head(), (1, 1));
        assert_eq!(c.shown(0), Some("a"));
        assert_eq!(c.shown(1), Some("b"));
        assert_eq!(c.shown(2), None);
        assert_eq!(c.shown(3), Some("f"));
        c.typed = 6;
        assert_eq!(c.shown(2), Some("de"));
        assert_eq!(c.head(), (2, 2));
    }
}
