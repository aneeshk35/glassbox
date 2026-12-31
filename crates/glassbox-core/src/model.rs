//! Bounded event store and derived state.
//!
//! INTERFACE CONTRACT (the app depends on these exact names, fields and signatures; the
//! implementation may add private fields and new methods, but must not change these):
//!
//! ```text
//! pub const DEFAULT_CAPACITY: usize = 5_000;
//! Model::new(capacity: usize) -> Model
//! Model::push(&mut self, ev: Event) -> u64                       // assigns + returns seq
//! Model::events(&self) -> &VecDeque<Event>                       // oldest first
//! Model::first_seq(&self) -> u64 ; Model::last_seq(&self) -> u64 // 0,0 when empty
//! Model::sessions(&self) -> &BTreeMap<SessionKey, Session>
//! Model::active_session(&self) -> Option<&Session>               // most recent activity, not retired
//! Model::tool_calls(&self) -> &VecDeque<ToolCall>                // oldest first, bounded
//! Model::tool(&self, id: &str) -> Option<&ToolCall>
//! Model::files(&self) -> &HashMap<String, FileState>
//! Model::files_by_recency(&self) -> Vec<&FileState>              // newest change first
//! Model::focus_file(&self) -> Option<&FileState>                 // file to show in the code panel
//! Model::terminal(&self) -> &VecDeque<TerminalEntry>             // bounded
//! Model::transcript(&self) -> &VecDeque<TranscriptEntry>         // prompts + assistant text, bounded
//! Model::scene(&self) -> &SceneState
//! Model::last_scene_summary(&self) -> Option<&ApplySummary>
//! Model::usage(&self) -> &UsageTotals
//! Model::status(&self) -> Option<&StatusLine>
//! Model::preview(&self) -> Option<&PreviewState>
//! Model::activity_histogram(&self, buckets: usize, window_ms: u64, now_ms: u64) -> Vec<u32>
//! Model::replay_until(&self, seq: u64) -> Model                  // derived state as of `seq`
//! Model::clear(&mut self)
//! ```
//!
//! Additional public items: [`Model::take_open_request`], [`Model::capacity`],
//! [`Model::with_limits`], [`Model::byte_limits`],
//! [`Model::replay_advance`], [`Model::retained_bytes`], [`Model::run_state`],
//! [`Model::global_run_state`], [`Model::turns`], [`Model::current_turn`], [`Model::plan`],
//! [`Model::usage_series`], [`Model::usage_between`], [`file_key`], [`MAX_SESSIONS`],
//! [`MAX_AGENTS_PER_SESSION`], [`MAX_DIFF_LINES`], [`MAX_TERMINAL_OUTPUT_BYTES`],
//! [`MAX_TRANSCRIPT_TEXT_BYTES`], [`MAX_RETAINED_EVENT_BYTES`], [`MAX_RETAINED_FILE_BYTES`],
//! [`MAX_TOOL_INPUT_BYTES`], [`MAX_FILE_UNDOS`], [`MAX_TOOL_DETAILS`], [`Model::agent_call`],
//! [`Model::agent_parent`], [`MAX_TRANSCRIPT_TOTAL_BYTES`], [`MAX_TERMINAL_TOTAL_BYTES`],
//! [`text_limits_for`], [`payload_limit`].
//!
//! Semantics:
//! * Sessions are created by `SessionStart` or by the first event of an unknown session (Reset
//!   never creates one). At most [`MAX_SESSIONS`] are kept; ended sessions are evicted first.
//! * Files are keyed by [`file_key`] (backslashes → `/`); `FileState::path` keeps the display
//!   path. Content is stored with `\r\n` normalised to `\n`. A `FileWrite` whose content equals
//!   the known complete content is a confirmation and changes nothing.
//! * `Reset` clears all derived state but keeps the event log; `clear()` drops both (sequence
//!   numbers keep increasing).
//! * `replay_until(seq)` rebuilds derived state from the retained events with `seq <= seq`,
//!   preserving their original sequence numbers. `replay_advance` moves such a replay forward
//!   incrementally (timeline playback). Replays compute each file's diff once, at the end, rather
//!   than once per change.
//! * Memory is bounded in bytes, not only in counts: the event log keeps at most
//!   [`MAX_RETAINED_EVENT_BYTES`] (approximate) and a `FileWrite` event stores at most
//!   [`MAX_FILE_BYTES`] of content (plus one char, so the file is still known to be truncated);
//!   file contents are bounded by [`MAX_RETAINED_FILE_BYTES`], tool inputs by
//!   [`MAX_TOOL_INPUT_BYTES`] each, and transcript / terminal text by a total budget. A
//!   `FileWrite`'s content is a [`crate::event::SharedText`]: every model that keeps the event
//!   (the app's global model, a chat's shard, a replay, a clear's undo copy) shares its bytes.
//! * A `ToolEnd` (or `CommandOutput`) that arrives before its start creates a placeholder; the late
//!   start completes that entry instead of adding a second one.
//! * An edit that does not apply to a file whose full content is known (the old text is missing)
//!   changes nothing: the tool fails, or the file changed outside Claude and the next re-read
//!   brings the truth.
//! * Each session has a [`RunState`] (idle, working, needs you, done, error) and the model keeps
//!   [`Turn`]s (one per prompt, or an implicit one for a burst of tool calls without a prompt),
//!   per-session [`Plan`]s (from `TodoWrite` / `TaskCreate` / `TaskUpdate`) and a
//!   [`UsagePoint`] series. All of it is derived from events only, so replays reproduce it.
//! * A file change made by a file tool call (`Edit`, `MultiEdit`, `Write`) is attached to that
//!   call as its [`ToolCall::diffstat`] and added to the turn's files and the file's totals; a
//!   failed call takes its lines back out of the turn and the totals. The counts do not depend on
//!   deferred replay diffs, so live and replayed models agree. (`NotebookEdit` carries no file
//!   change event, so it gets no diffstat.)
//! * A failed file tool call also takes back the change it showed when it started (the event
//!   right after its `ToolStart`), if that change is still the file's latest: the file returns
//!   to what it was before (or is forgotten, if the call made it). Live, the file re-read from
//!   disk after the call usually came first and is kept. A replayed transcript has no disk to
//!   re-read, so this is what stops a denied or failed `Write` / `Edit` from showing as applied.
//!   The content before the change is kept only for the last [`MAX_FILE_UNDOS`] such calls
//!   still running. Known limits: a change that is no longer the file's latest is not taken
//!   back, so when several edits of one file run at once (parallel `Edit`s in one message) and
//!   an earlier one fails after a later one changed the file, the failed change stays shown as
//!   applied; and a live re-read that finds the file exactly as the failed call predicted makes
//!   no new change, so the change is taken back although the disk has it.
//! * Sessions that never send a turn end (MCP clients, proxied servers) settle to done once no
//!   tool runs for [`IMPLICIT_SETTLE_MS`]; done, error and quiet states fade to idle after
//!   [`DONE_FADES_AFTER_MS`]. A working session silent for [`SPIN_LIMIT_MS`] reads as idle even
//!   with a tool still open (that tool's end was probably lost).
//! * A session can be retired ([`Model::retire_session`], say a chat the user turned off): its
//!   events and derived state stay (until a clear), but [`Model::active_session`],
//!   [`Model::global_run_state`] and [`Model::usage_between`] without a filter,
//!   [`Model::usage_shown`], [`Model::cost_shown`] and [`Model::counts_session`] (which the app's
//!   aggregates and loop alerts use) leave it out until [`Model::restore_session`].

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value;
use similar::{DiffTag, TextDiff};

use std::sync::Arc;

use crate::event::{
    AttentionKind, Event, EventKind, Level, Origin, SessionKey, TextEdit, ToolDetail,
};
use crate::loopwatch;
use crate::normalize::{truncate_chars, truncate_value};
use crate::pictures::Image;
use crate::provider::{self, Provider, ToolKind};
use crate::scene::{ApplySummary, SceneOp, SceneState, Shape};

pub const DEFAULT_CAPACITY: usize = 5_000;
/// Bound on retained tool calls.
pub const MAX_TOOL_CALLS: usize = 2_000;
/// Most pictures kept (see [`Model::pictures`]).
pub const MAX_PICTURES: usize = 24;
/// Most bytes of pictures kept (encoded): room for the largest one taken.
pub const MAX_PICTURE_BYTES: usize = crate::pictures::MAX_IMAGE_BYTES;
/// How far apart (ms) the relay and the agent's hooks tell of the same picture.
const SAME_PICTURE_MS: u64 = 10_000;
/// Bound on tool calls that keep a research [`ToolCall::detail`] (web search, fetch, browser);
/// older calls drop theirs. `Agent` / `Task` links are tiny and always kept.
pub const MAX_TOOL_DETAILS: usize = 400;
/// Bound on retained terminal entries.
pub const MAX_TERMINAL_ENTRIES: usize = 200;
/// Bound on retained transcript entries.
pub const MAX_TRANSCRIPT_ENTRIES: usize = 400;
/// Bound on tracked files (least recently changed evicted first).
pub const MAX_FILES: usize = 500;
/// Largest file content retained in memory, in bytes (larger files keep a truncated head).
pub const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
/// Bound on tracked sessions (ended sessions evicted first, then the least recently active).
pub const MAX_SESSIONS: usize = 64;
/// Longest session title kept ([`Model::set_session_title`]), in characters.
pub const MAX_SESSION_TITLE_CHARS: usize = 200;
/// Bound on subagents remembered per session.
pub const MAX_AGENTS_PER_SESSION: usize = 256;
/// Bound on `FileState::last_diff` lines.
pub const MAX_DIFF_LINES: usize = 400;
/// Bound on each of a terminal entry's stdout / stderr (the tail is kept).
pub const MAX_TERMINAL_OUTPUT_BYTES: usize = 64 * 1024;
/// Bound on one transcript entry's text (later batches are dropped once reached).
pub const MAX_TRANSCRIPT_TEXT_BYTES: usize = 128 * 1024;
/// Bound on the approximate bytes held by the event log; the oldest events are evicted beyond it
/// (the newest event is always kept). With the other byte caps it adds up within the app's memory
/// budget: see "Memory caps" in `docs/PERFORMANCE.md`.
pub const MAX_RETAINED_EVENT_BYTES: usize = 16 * 1024 * 1024;
/// Bound on file contents plus edit snippets kept in derived state; the least recently changed
/// files are evicted beyond it (the file just changed is always kept).
pub const MAX_RETAINED_FILE_BYTES: usize = 10 * 1024 * 1024;
/// Bound on the JSON size of one [`ToolCall::input`] (the full input stays in the event).
pub const MAX_TOOL_INPUT_BYTES: usize = 4 * 1024;
/// Bound on the total text of all transcript entries (oldest entries evicted).
pub const MAX_TRANSCRIPT_TOTAL_BYTES: usize = 2 * 1024 * 1024;
/// Bound on the total command text and output of all terminal entries (oldest evicted).
pub const MAX_TERMINAL_TOTAL_BYTES: usize = 2 * 1024 * 1024;
/// Approximate fixed cost of one stored event, for the byte budget.
const EVENT_OVERHEAD_BYTES: usize = 160;
/// Bound on a terminal entry's command text.
const MAX_COMMAND_BYTES: usize = 16 * 1024;
/// Context lines around each change in `last_diff`.
const DIFF_CONTEXT: usize = 3;
/// Upper bound on time spent diffing one change (the diff degrades gracefully after it).
const DIFF_TIMEOUT: Duration = Duration::from_millis(250);
/// Bound on retained turns (oldest evicted first).
pub const MAX_TURNS: usize = 256;
/// Bound on files listed per turn (later files are not listed).
pub const MAX_TURN_FILES: usize = 64;
/// Longest prompt kept on a [`Turn`], in characters.
pub const MAX_TURN_PROMPT_CHARS: usize = 240;
/// Bound on items per plan.
pub const MAX_PLAN_ITEMS: usize = 64;
/// Longest plan item text (content or active form), in characters.
pub const MAX_PLAN_TEXT_CHARS: usize = 200;
/// Bound on sessions with a plan (the least recently updated plan is evicted first).
pub const MAX_PLANS: usize = 32;
/// Bound on retained [`UsagePoint`]s (oldest evicted first).
pub const MAX_USAGE_POINTS: usize = 2_048;
/// A tool call after this much silence in a finished (or prompt-less) session opens an implicit
/// turn.
pub const IMPLICIT_TURN_GAP_MS: u64 = 60_000;
/// A working session with no running tool and no event for this long reads as [`RunKind::Quiet`].
pub const QUIET_AFTER_MS: u64 = 90_000;
/// A finished (or failed) turn older than this, or a quiet session silent for this long, reads as
/// [`RunKind::Idle`].
pub const DONE_FADES_AFTER_MS: u64 = 10 * 60_000;
/// A running tool older than this has probably lost its end: it stops counting as running, and a
/// working session silent for this long reads as idle even with a tool still open. Equal to
/// [`DONE_FADES_AFTER_MS`], so such a session goes straight to idle. A wait for the user
/// ([`RunKind::NeedsYou`]) silent for this long probably lost its answer (the agent was closed
/// mid-prompt) and reads as idle too.
pub const SPIN_LIMIT_MS: u64 = DONE_FADES_AFTER_MS;
/// An implicit turn of a session that never sends a turn end (MCP client, proxied server) reads
/// as done once no tool runs and nothing happened for this long. A call open for
/// [`SPIN_LIMIT_MS`] or more counts as lost and does not hold the turn open, so a genuine call
/// longer than that reads as done until its end arrives.
pub const IMPLICIT_SETTLE_MS: u64 = 15_000;
/// Above this many bytes (old plus new content), a `Write`'s diffstat comes from trimming the
/// common leading and trailing lines instead of a full line diff, both live and in replays.
const EXACT_STAT_BYTES: usize = 64 * 1024;
/// Most recent tool calls searched for the call a file change belongs to.
const DIFFSTAT_SEARCH: usize = 50;
/// Longest file path kept as a tool call's [`ToolCall::target_key`].
const MAX_TARGET_PATH_BYTES: usize = 1_024;

/// A subagent in a session's agent tree.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentNode {
    pub id: String,
    pub agent_type: Option<String>,
    pub started_ms: u64,
    /// Sequence number of the event that first named it (orders it among events of the same
    /// millisecond).
    pub started_seq: u64,
    pub ended_ms: Option<u64>,
    pub tool_count: u32,
}

/// What a session is doing, as derived from its events (see [`Model::run_state`] for the
/// time-dependent view).
#[derive(Clone, Debug, PartialEq, Default)]
pub enum RunState {
    /// Nothing happened yet, or the session ended.
    #[default]
    Idle,
    /// A turn is in progress since `since_ms` (the prompt, or the first tool call).
    Working { since_ms: u64 },
    /// Claude waits on the user (a permission prompt, an idle prompt) since `since_ms`. Only the
    /// waiting call's own events, the waiting agent's next call or end, a prompt or the turn end
    /// answer it; with nothing heard for [`SPIN_LIMIT_MS`] it reads as idle.
    NeedsYou {
        kind: AttentionKind,
        text: String,
        since_ms: u64,
    },
    /// The turn ended at `at_ms` after `took_ms`, with `tools` tool calls of which `failed`
    /// failed (or the user stopped it: [`Turn::interrupted`]).
    Done {
        at_ms: u64,
        took_ms: u64,
        tools: u32,
        failed: u32,
    },
    /// The turn ended at `at_ms` with its last tool call failed (e.g. "Bash failed (exit 1)").
    Error { text: String, at_ms: u64 },
}

/// Kind of a [`RunStateView`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunKind {
    Idle,
    Working,
    NeedsYou,
    Done,
    Error,
    /// Working, but no tool is running and nothing happened for [`QUIET_AFTER_MS`].
    Quiet,
}

impl RunKind {
    /// Rank for picking the state to show: NeedsYou > Error > Working > Quiet > Done > Idle.
    pub fn urgency(self) -> u8 {
        match self {
            RunKind::Idle => 0,
            RunKind::Done => 1,
            RunKind::Quiet => 2,
            RunKind::Working => 3,
            RunKind::Error => 4,
            RunKind::NeedsYou => 5,
        }
    }
}

/// A session's run state as of a given time.
#[derive(Clone, Debug, PartialEq)]
pub struct RunStateView {
    pub kind: RunKind,
    /// Start of the state: the turn start (Working), the request (NeedsYou), the end of the turn
    /// (Done, Error), the last event (Quiet, Idle).
    pub since_ms: u64,
    /// The request (NeedsYou) or the error (Error); empty otherwise.
    pub text: String,
    /// Tool calls and failed tool calls of the session's current turn.
    pub tools: u32,
    pub failed: u32,
    pub session: SessionKey,
}

/// One turn: a prompt and everything up to the end of Claude's response, or an implicit turn for
/// tool calls that arrive without a prompt (Claude Desktop, MCP clients).
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub session: SessionKey,
    /// Sequence number and time of the prompt (of the first tool call for implicit turns).
    pub prompt_seq: u64,
    pub prompt_ts: u64,
    /// The prompt, at most [`MAX_TURN_PROMPT_CHARS`] characters (empty for implicit turns).
    pub prompt: String,
    /// End of the turn: the `TurnEnd`, or the last activity before the next turn or the session
    /// end (`end_seq` is only set by a `TurnEnd`). `None` while the turn runs.
    pub end_ms: Option<u64>,
    pub end_seq: Option<u64>,
    pub implicit: bool,
    /// An implicit turn that a notice from the agent's own program opened
    /// ([`EventKind::Resumed`]): it lasts until its `TurnEnd`, as one with a prompt does.
    pub resumed: bool,
    /// Tool calls started and failed in the turn (subagents included).
    pub tools: u32,
    pub failed: u32,
    /// Subagents started in the turn.
    pub agents: u32,
    /// (display path, lines added, lines removed) per file changed by the turn's file tool calls,
    /// cumulative, at most [`MAX_TURN_FILES`].
    pub files: Vec<(String, u32, u32)>,
    /// Name of the first tool that failed in the turn.
    pub first_failed_tool: Option<String>,
    /// Summary (first line) of the turn's latest shell command.
    pub last_bash: Option<String>,
    /// Error of the turn's latest tool call when it failed and nothing succeeded after it. A
    /// failure that is no error ([`loopwatch::quiet_failure`]: an interrupted call, a `grep`
    /// finding nothing) counts as a success here.
    pub last_error: Option<String>,
    /// The user interrupted the turn (a `TurnEnd` that says so): it ended stopped.
    pub interrupted: bool,
}

/// Status of a [`PlanItem`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

impl PlanStatus {
    /// Parses Claude Code's `pending` / `in_progress` / `completed`.
    fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            _ => None,
        }
    }
}

/// One step of a [`Plan`].
#[derive(Clone, Debug, PartialEq)]
pub struct PlanItem {
    /// The item's id (`TodoWrite` id or position, task id).
    pub id: String,
    /// At most [`MAX_PLAN_TEXT_CHARS`] characters.
    pub content: String,
    /// Present-tense form shown while the item runs ("Running tests").
    pub active_form: Option<String>,
    pub status: PlanStatus,
    /// When the item first left pending (went in progress or straight to completed), and when it
    /// was completed.
    pub started_ms: Option<u64>,
    pub started_seq: Option<u64>,
    pub done_ms: Option<u64>,
}

/// Claude's plan for a session: the latest `TodoWrite` list, or the tasks of
/// `TaskCreate` / `TaskUpdate`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Plan {
    /// At most [`MAX_PLAN_ITEMS`].
    pub items: Vec<PlanItem>,
    pub updated_ms: u64,
}

/// One telemetry `Usage` event.
#[derive(Clone, Debug, PartialEq)]
pub struct UsagePoint {
    pub ts_ms: u64,
    pub session: SessionKey,
    /// Cost in USD (0 when the reported cost is not a finite positive number).
    pub cost_usd: f64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    /// Shared with the previous point when the model is the same.
    pub model: Option<Arc<str>>,
}

/// One session (Claude Code session, MCP client, proxied server).
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub key: SessionKey,
    pub origin: Origin,
    pub label: String,
    pub cwd: Option<String>,
    pub started_ms: u64,
    pub last_ms: u64,
    /// As `last_ms`, but a `SessionStart` does not count: GlassBox announces a session it first
    /// hears of right before the event it heard, which says nothing about a pause.
    active_ms: u64,
    pub ended: bool,
    pub agents: Vec<AgentNode>,
    pub tool_count: u32,
    pub error_count: u32,
    /// What the session is doing.
    pub state: RunState,
    /// Start of the running turn (`None` after its end).
    pub turn_started_ms: Option<u64>,
    /// Tool calls started and not yet ended in the running turn.
    pub open_tools: u32,
    /// Shell commands seen, including those [`MAX_TERMINAL_ENTRIES`] no longer keeps.
    pub shell_commands: u32,
    /// The Claude Code transcript file (`SessionStart.transcript_path`), when known.
    pub transcript_path: Option<String>,
    /// The chat's title, when known (set with [`Model::set_session_title`], e.g. from the
    /// transcript's `custom-title` line).
    pub title: Option<String>,
    /// The coding agent of a hook-shaped session (`SessionStart.provider`; Claude Code for a
    /// [`Origin::ClaudeCode`] session that did not say); `None` for MCP clients, proxied servers
    /// and telemetry.
    pub provider: Option<Provider>,
    /// The model backend the agent runs on when it is not its own (`SessionStart.backend`).
    pub backend: Option<String>,
    /// What a [`RunState::NeedsYou`] wait waits on (set when it begins).
    waiting: Option<Waiting>,
}

/// The call a wait is about: the call open when it began (the one asking for permission), and
/// the agent that runs it (`None`: the main agent). Only that call's own events, the agent's
/// next call or the agent's end answer the wait: calls and subagents running beside the dialog
/// do not.
#[derive(Clone, Debug, Default, PartialEq)]
struct Waiting {
    call: Option<String>,
    agent: Option<String>,
}

impl Session {
    /// The agent of a live agent chat (one that came through hooks, not the demo): such a chat
    /// is shown once turned on, and its agent says what it has (turn ends, a history log).
    pub fn hook_agent(&self) -> Option<Provider> {
        (self.origin == Origin::ClaudeCode).then(|| self.provider.unwrap_or_default())
    }

    /// Whether the cost Claude Code reports for this session (priced at Anthropic's rates) is
    /// right: true unless it runs in another agent or on another backend (see
    /// [`provider::anthropic_priced`]).
    pub fn anthropic_priced(&self) -> bool {
        self.provider
            .is_none_or(|p| provider::anthropic_priced(p, self.backend.as_deref()))
    }
}

/// A tool call, correlated from start to end.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub tool: String,
    /// What the tool does ([`ToolKind::of`] its name, computed once).
    pub kind: ToolKind,
    pub summary: String,
    pub input: Value,
    pub session: SessionKey,
    pub agent: Option<String>,
    pub origin: Origin,
    pub started_ms: u64,
    /// Sequence number of the event that created it (orders it among events of the same
    /// millisecond).
    pub start_seq: u64,
    /// When the call ended. Set with `ok` still `None` when its turn or session ended without
    /// its result (no result).
    pub ended_ms: Option<u64>,
    /// `None` while running, and for a call that ended without a result.
    pub ok: Option<bool>,
    pub output_preview: String,
    pub duration_ms: Option<u64>,
    /// Lines (added, removed) by this file tool call's change; kept when the call fails.
    pub diffstat: Option<(u32, u32)>,
    /// [`file_key`] of the file this `Edit` / `MultiEdit` / `Write` call targets, taken from its
    /// full input (before [`ToolCall::input`] is truncated).
    pub target_key: Option<String>,
    /// The call wrote a file GlassBox had not seen before.
    pub new_file: bool,
    /// Structured result of a research tool, or the subagent an `Agent` / `Task` call ran (see
    /// [`ToolDetail`]). Research details are kept on the last [`MAX_TOOL_DETAILS`] calls only.
    pub detail: Option<Arc<ToolDetail>>,
}

/// A picture of what a Blender call made.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    /// Sequence number of its event.
    pub seq: u64,
    pub ts_ms: u64,
    pub session: SessionKey,
    /// The call it came with.
    pub call: String,
    /// The file it was saved as, when it was read from one.
    pub file: Option<String>,
    /// Shared by every model that keeps it.
    /// Who told of it.
    pub origin: Origin,
    /// When it was last told of (`ts_ms`: when it came).
    seen_ms: u64,
    pub image: Arc<Image>,
}

impl ToolCall {
    /// Whether the call is running at `now_ms`: started, not ended (no result and no end of its
    /// turn), and under [`SPIN_LIMIT_MS`] ago (an older one probably lost its end, as when the
    /// terminal closed mid-command or a proxied request was never answered).
    pub fn is_running(&self, now_ms: u64) -> bool {
        self.ok.is_none()
            && self.ended_ms.is_none()
            && now_ms.saturating_sub(self.started_ms) < SPIN_LIMIT_MS
    }

    /// The subagent this `Agent` / `Task` call ran, as its result named it.
    pub fn agent_link(&self) -> Option<&str> {
        self.detail.as_deref().and_then(ToolDetail::agent_id)
    }
}

/// Kind of a diff line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    Context,
    Added,
    Removed,
}

/// One line of the last change's diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    /// 1-based line number in the new content (old content for removed lines).
    pub line_no: usize,
    pub text: String,
}

/// What GlassBox knows about one file.
#[derive(Clone, Debug, PartialEq)]
pub struct FileState {
    pub path: String,
    /// Full content when known. After an edit to a file GlassBox never saw in full (and no file
    /// reader), this holds only the replaced snippets and `content_complete` is false.
    pub content: String,
    pub content_complete: bool,
    pub language: String,
    pub last_change_ms: u64,
    /// Sequence number of the event that last changed the file.
    pub last_change_seq: u64,
    /// Bumped on every change.
    pub revision: u64,
    pub writes: u32,
    pub edits: u32,
    /// Lines added / removed by the last change.
    pub added: u32,
    pub removed: u32,
    /// Diff of the last change (context-trimmed, bounded).
    pub last_diff: Vec<DiffLine>,
    /// 1-based line range (inclusive) touched by the last change in the new content, for
    /// auto-scroll and the typing animation start point.
    pub changed_lines: Option<(usize, usize)>,
    pub preview_root: Option<String>,
    /// Lines added / removed by all successful file tool calls on this file (see
    /// [`ToolCall::diffstat`]).
    pub total_added: u32,
    pub total_removed: u32,
}

/// A shell command and its output.
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalEntry {
    pub id: String,
    pub session: SessionKey,
    pub command: String,
    pub description: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub interrupted: bool,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
}

/// Who said a transcript line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaker {
    User,
    Assistant,
}

/// A prompt or a piece of assistant prose.
#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptEntry {
    pub session: SessionKey,
    pub speaker: Speaker,
    pub message_id: Option<String>,
    pub text: String,
    pub complete: bool,
    pub ts_ms: u64,
    /// Sequence number of the event that created it: orders it among events of the same
    /// millisecond, and identifies it.
    pub seq: u64,
}

/// Accumulated usage from telemetry.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct UsageTotals {
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cost_usd: f64,
    pub last_model: Option<String>,
}

/// The latest status line.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusLine {
    pub text: String,
    pub level: Level,
    pub ts_ms: u64,
}

/// Latest preview request.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewState {
    pub root: String,
    pub entry: Option<String>,
    /// Bumped on every update; the preview server uses it to trigger reloads.
    pub generation: u64,
    /// Set when the latest update asked to open the browser; the app clears it via
    /// [`Model::take_open_request`].
    pub open_requested: bool,
}

/// Most running file tool calls whose pre-change content is kept (see the module docs).
pub const MAX_FILE_UNDOS: usize = 8;

/// The change a running file tool call showed when it started, kept so that its failure can
/// take it back.
#[derive(Clone, Debug)]
struct FileUndo {
    session: SessionKey,
    id: String,
    key: String,
    /// The file before the change (content, complete); `None` if GlassBox did not know it.
    before: Option<(String, bool)>,
    /// The file's revision right after the change.
    revision: u64,
}

/// What outlives a hook session's `SessionStart` (see [`Model::remembered`]).
#[derive(Clone, Debug)]
struct Remembered {
    provider: Provider,
    backend: Option<String>,
    /// Its working directory, when known.
    cwd: Option<String>,
}

/// Event store + derived state.
#[derive(Clone)]
pub struct Model {
    capacity: usize,
    /// Most approximate bytes the event log keeps (see [`Model::with_limits`]).
    max_event_bytes: usize,
    /// Most bytes of file contents kept (see [`Model::with_limits`]).
    max_file_bytes: usize,
    /// Most bytes of transcript text and of terminal text kept: [`MAX_TRANSCRIPT_TOTAL_BYTES`]
    /// and [`MAX_TERMINAL_TOTAL_BYTES`], scaled down with `max_event_bytes`.
    max_text_bytes: (usize, usize),
    /// Bytes of transcript text and of terminal text held, as of the last trim.
    text_bytes: (usize, usize),
    events: VecDeque<Event>,
    /// Approximate bytes held by `events` (see [`event_weight`]).
    retained_bytes: usize,
    next_seq: u64,
    /// Sequence number of the last event that could change tool calls or subagents (see
    /// [`Model::tool_seq`]).
    tool_seq: u64,
    /// Identifies this event log; changes on `clear()`, so replays built before can be told apart.
    log_id: u64,
    /// Set on models built by [`Model::replay_until`].
    replay: Option<ReplayState>,
    /// (session, id) of tool calls created by an early `ToolEnd`, awaiting their `ToolStart`.
    orphan_tool_ends: HashSet<(SessionKey, String)>,
    /// (session, id) of terminal entries created by an early `CommandOutput`.
    orphan_outputs: HashSet<(SessionKey, String)>,
    /// The agents and folders of hook sessions whose `SessionStart` this model no longer has
    /// (dropped by [`Model::clear`], or before a replay's first event): a session that comes back
    /// without a new one keeps them. At most [`MAX_SESSIONS`].
    remembered: HashMap<SessionKey, Remembered>,
    sessions: BTreeMap<SessionKey, Session>,
    tool_calls: VecDeque<ToolCall>,
    files: HashMap<String, FileState>,
    terminal: VecDeque<TerminalEntry>,
    transcript: VecDeque<TranscriptEntry>,
    scene: SceneState,
    pictures: VecDeque<Picture>,
    last_scene_summary: Option<ApplySummary>,
    usage: UsageTotals,
    status: Option<StatusLine>,
    preview: Option<PreviewState>,
    /// For files whose content is only known as edit snippets: the `new` snippets of the last
    /// edit, used to locate the change once the full content arrives.
    edit_snippets: HashMap<String, Vec<String>>,
    /// Turns of all sessions, oldest first (bounded by [`MAX_TURNS`]).
    turns: VecDeque<Turn>,
    /// Plans per session (bounded by [`MAX_PLANS`]).
    plans: HashMap<SessionKey, Plan>,
    /// (session, tool call id) of running `TaskCreate` calls -> the task id GlassBox made up for
    /// the new task, replaced by Claude's id when the call ends.
    task_creates: HashMap<(SessionKey, String), String>,
    /// Usage events, oldest first (bounded by [`MAX_USAGE_POINTS`]).
    usage_series: VecDeque<UsagePoint>,
    /// Changes of running file tool calls, oldest first (at most [`MAX_FILE_UNDOS`]).
    file_undos: VecDeque<FileUndo>,
    /// Sessions left out of the aggregates ([`Model::retire_session`]); always sessions the
    /// model knows.
    retired: HashSet<SessionKey>,
    /// Bumped whenever `retired` changes (caches of the aggregates key on it).
    retired_rev: u64,
    /// All-time usage per known session (what [`Model::usage`] adds up), so the usage of the
    /// sessions not retired is exact ([`Model::usage_shown`]).
    session_usage: HashMap<SessionKey, UsageSums>,
    /// All-time usage of retired sessions evicted past [`MAX_SESSIONS`]: still part of
    /// [`Model::usage`], so it stays subtracted from what is shown ([`Model::usage_shown`]).
    evicted_retired: UsageSums,
    /// All-time usage of sessions not retired, evicted past [`MAX_SESSIONS`], whose cost was not
    /// right to show ([`Session::anthropic_priced`]): still part of [`Model::usage`], so it stays
    /// in [`Model::unpriced_usage_shown`].
    evicted_unpriced: UsageSums,
}

/// One session's all-time usage (see `Model::session_usage`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct UsageSums {
    requests: u64,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cost_usd: f64,
}

impl UsageSums {
    /// Adds `other` (saturating).
    fn add(&mut self, other: &UsageSums) {
        self.requests = self.requests.saturating_add(other.requests);
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(other.cache_read_tokens);
        self.cost_usd += other.cost_usd;
    }
}

/// Replay bookkeeping.
#[derive(Clone, Debug)]
struct ReplayState {
    /// `log_id` of the model whose events this replay was built from.
    source: u64,
    /// Files whose last change still needs its diff: key -> content before that change. Diffs are
    /// computed once per file when the replay catches up instead of once per change.
    pending_diffs: HashMap<String, String>,
}

static NEXT_LOG_ID: AtomicU64 = AtomicU64::new(1);

fn next_log_id() -> u64 {
    NEXT_LOG_ID.fetch_add(1, Ordering::Relaxed)
}

impl Default for Model {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

/// Normalised map key for a file path (backslashes become `/`).
pub fn file_key(path: &str) -> String {
    path.replace('\\', "/")
}

/// How to describe a change to a file.
enum ChangePlan {
    /// Line diff of the previous and the new complete content (possibly deferred in replays).
    Diff,
    /// Already known.
    Ready(Change),
}

/// The effect of one change on a file.
struct Change {
    added: u32,
    removed: u32,
    diff: Vec<DiffLine>,
    changed: Option<(usize, usize)>,
}

impl Model {
    /// Creates an empty model retaining at most `capacity` events (at least 1).
    pub fn new(capacity: usize) -> Self {
        Self::with_limits(capacity, MAX_RETAINED_EVENT_BYTES, MAX_RETAINED_FILE_BYTES)
    }

    /// Like [`Model::new`], but the event log keeps at most `max_event_bytes` (approximate) and
    /// file contents at most `max_file_bytes`, each no more than the defaults
    /// ([`MAX_RETAINED_EVENT_BYTES`], [`MAX_RETAINED_FILE_BYTES`]). A smaller model, such as one
    /// chat's share of the app, keeps its memory down. Replays and `clear()` keep the limits.
    ///
    /// The transcript and terminal text derived from the events is bounded in proportion:
    /// a model keeping a quarter of the default event log keeps at most a quarter of the default
    /// `MAX_TRANSCRIPT_TOTAL_BYTES` and `MAX_TERMINAL_TOTAL_BYTES` (never less than one
    /// whole entry's worth).
    pub fn with_limits(capacity: usize, max_event_bytes: usize, max_file_bytes: usize) -> Self {
        let max_event_bytes = max_event_bytes.clamp(1, MAX_RETAINED_EVENT_BYTES);
        Self {
            capacity: capacity.max(1),
            max_event_bytes,
            max_file_bytes: max_file_bytes.clamp(1, MAX_RETAINED_FILE_BYTES),
            max_text_bytes: text_limits_for(max_event_bytes),
            text_bytes: (0, 0),
            events: VecDeque::new(),
            retained_bytes: 0,
            next_seq: 1,
            tool_seq: 0,
            log_id: next_log_id(),
            replay: None,
            orphan_tool_ends: HashSet::new(),
            task_creates: HashMap::new(),
            orphan_outputs: HashSet::new(),
            remembered: HashMap::new(),
            sessions: BTreeMap::new(),
            tool_calls: VecDeque::new(),
            files: HashMap::new(),
            terminal: VecDeque::new(),
            transcript: VecDeque::new(),
            scene: SceneState::new(),
            pictures: VecDeque::new(),
            last_scene_summary: None,
            usage: UsageTotals::default(),
            status: None,
            preview: None,
            edit_snippets: HashMap::new(),
            turns: VecDeque::new(),
            plans: HashMap::new(),
            usage_series: VecDeque::new(),
            file_undos: VecDeque::new(),
            retired: HashSet::new(),
            retired_rev: 0,
            session_usage: HashMap::new(),
            evicted_retired: UsageSums::default(),
            evicted_unpriced: UsageSums::default(),
        }
    }

    /// Maximum number of retained events.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// The byte limits: (event log, file contents); see [`Model::with_limits`].
    pub fn byte_limits(&self) -> (usize, usize) {
        (self.max_event_bytes, self.max_file_bytes)
    }

    /// Stores the event (evicting the oldest beyond capacity), updates derived state, returns the
    /// assigned sequence number.
    pub fn push(&mut self, mut ev: Event) -> u64 {
        let seq = self.next_seq;
        ev.seq = seq;
        self.push_with_seq(ev);
        self.finish_deferred_diffs();
        seq
    }

    /// Like [`Model::push`] but keeps `ev.seq` (used by replay). In a replay, file diffs are left
    /// for [`Model::finish_deferred_diffs`].
    fn push_with_seq(&mut self, mut ev: Event) {
        self.next_seq = self.next_seq.max(ev.seq.saturating_add(1));
        clip_event_payload(&mut ev);
        self.apply(&ev);
        if let EventKind::Picture { image, .. } = &mut ev.kind {
            // The log points at the one that is kept, so that a replay finds it.
            let kept = image
                .get()
                .and_then(|i| self.pictures.iter().rfind(|p| p.image == i));
            match kept {
                Some(p) => *image = crate::pictures::ImageRef::Kept(Arc::downgrade(&p.image)),
                None => image.release(),
            }
        }
        self.retained_bytes = self.retained_bytes.saturating_add(event_weight(&ev));
        self.events.push_back(ev);
        while self.events.len() > 1
            && (self.events.len() > self.capacity || self.retained_bytes > self.max_event_bytes)
        {
            if let Some(old) = self.events.pop_front() {
                self.retained_bytes = self.retained_bytes.saturating_sub(event_weight(&old));
            }
        }
    }

    /// Approximate bytes held by the event log (bounded by [`MAX_RETAINED_EVENT_BYTES`], or the
    /// model's own limit).
    pub fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }

    /// Bytes of transcript and terminal text held besides the event log (bounded in proportion
    /// to it, see [`Model::with_limits`]).
    pub fn derived_text_bytes(&self) -> usize {
        self.text_bytes.0 + self.text_bytes.1
    }

    /// The most transcript text and terminal text kept, in bytes (see [`Model::with_limits`]).
    pub fn text_limits(&self) -> (usize, usize) {
        self.max_text_bytes
    }

    pub fn events(&self) -> &VecDeque<Event> {
        &self.events
    }
    pub fn first_seq(&self) -> u64 {
        self.events.front().map_or(0, |e| e.seq)
    }
    pub fn last_seq(&self) -> u64 {
        self.events.back().map_or(0, |e| e.seq)
    }
    /// Sequence number of the last event that could change [`Model::tool_calls`] or a session's
    /// subagents (a tool start or end, a file change, a subagent start or stop, a turn or session
    /// end, a reset); 0 before any. Streaming text, usage and status events leave it alone, so a
    /// view derived from tool calls can be cached on it.
    pub fn tool_seq(&self) -> u64 {
        self.tool_seq
    }
    /// The earliest and latest event timestamps, `None` without events. Events are kept in
    /// arrival order, not time order (usage reports arrive about a minute late), so this scans
    /// them all.
    pub fn ts_span(&self) -> Option<(u64, u64)> {
        let mut ts = self.events.iter().map(|e| e.ts_ms);
        let first = ts.next()?;
        Some(ts.fold((first, first), |(a, b), t| (a.min(t), b.max(t))))
    }
    pub fn sessions(&self) -> &BTreeMap<SessionKey, Session> {
        &self.sessions
    }
    /// The most recently active session that is not retired ([`Model::retire_session`]).
    pub fn active_session(&self) -> Option<&Session> {
        self.sessions
            .values()
            .filter(|s| !self.retired.contains(&s.key))
            .max_by_key(|s| s.last_ms)
    }

    /// Retires `key` from the aggregates, say a chat the user turned off: its events and derived
    /// state stay (until a clear), but [`Model::active_session`], [`Model::global_run_state`]
    /// and [`Model::usage_between`] without a filter, [`Model::usage_shown`] and
    /// [`Model::counts_session`] leave it out until [`Model::restore_session`]. Returns whether anything changed (an unknown session is not
    /// retired: it has nothing to count).
    pub fn retire_session(&mut self, key: &SessionKey) -> bool {
        if !self.sessions.contains_key(key) || !self.retired.insert(key.clone()) {
            return false;
        }
        self.retired_rev = self.retired_rev.wrapping_add(1);
        true
    }

    /// Counts a retired session again (a chat turned on again). Returns whether it was retired.
    pub fn restore_session(&mut self, key: &SessionKey) -> bool {
        if !self.retired.remove(key) {
            return false;
        }
        self.retired_rev = self.retired_rev.wrapping_add(1);
        true
    }

    /// True when `key` is retired ([`Model::retire_session`]).
    pub fn is_retired(&self, key: &SessionKey) -> bool {
        self.retired.contains(key)
    }

    /// True when any session is retired.
    pub fn has_retired(&self) -> bool {
        !self.retired.is_empty()
    }

    /// Changes whenever a session is retired or restored: caches of the aggregates key on it.
    pub fn retired_rev(&self) -> u64 {
        self.retired_rev
    }

    /// Whether an aggregate over `filter` counts `key`: with a filter, only that session; without,
    /// every session not retired.
    pub fn counts_session(&self, filter: Option<&SessionKey>, key: &SessionKey) -> bool {
        match filter {
            Some(f) => f == key,
            None => !self.retired.contains(key),
        }
    }

    /// Usage of the sessions not retired: [`Model::usage`] less what the retired ones reported
    /// (exact: per-session totals are kept whole), with the newest model a retained report of
    /// theirs names. Borrowed when no retired session reported any usage.
    pub fn usage_shown(&self) -> std::borrow::Cow<'_, UsageTotals> {
        let gone = self.retired_usage();
        if gone.requests == 0 {
            return std::borrow::Cow::Borrowed(&self.usage);
        }
        let u = &self.usage;
        let last_model = self
            .usage_series
            .iter()
            .rev()
            .filter(|p| !self.retired.contains(&p.session))
            .find_map(|p| p.model.as_deref())
            .map(str::to_owned);
        std::borrow::Cow::Owned(UsageTotals {
            requests: u.requests.saturating_sub(gone.requests),
            input_tokens: u.input_tokens.saturating_sub(gone.input_tokens),
            output_tokens: u.output_tokens.saturating_sub(gone.output_tokens),
            cache_read_tokens: u.cache_read_tokens.saturating_sub(gone.cache_read_tokens),
            cost_usd: (u.cost_usd - gone.cost_usd).max(0.0),
            last_model,
        })
    }

    /// The cost (USD) of [`Model::usage_shown`], without building it: cheap enough for every
    /// frame (a lookup per retired session).
    pub fn cost_shown(&self) -> f64 {
        (self.usage.cost_usd - self.retired_usage().cost_usd).max(0.0)
    }

    /// The all-time requests and cost (USD) of the sessions not retired whose cost is not right
    /// to show ([`Model::anthropic_priced`]: a chat on another backend), exact past
    /// [`MAX_USAGE_POINTS`] reports and past [`MAX_SESSIONS`] sessions (evicted ones included):
    /// what [`Model::usage_shown`] holds of theirs.
    pub fn unpriced_usage_shown(&self) -> (u64, f64) {
        let mut requests = self.evicted_unpriced.requests;
        let mut cost = self.evicted_unpriced.cost_usd;
        for (k, u) in &self.session_usage {
            if !self.retired.contains(k) && !self.anthropic_priced(k) {
                requests = requests.saturating_add(u.requests);
                cost += u.cost_usd;
            }
        }
        (requests, cost)
    }

    /// The all-time usage of the retired sessions, evicted ones included.
    fn retired_usage(&self) -> UsageSums {
        let mut gone = self.evicted_retired;
        for k in &self.retired {
            if let Some(u) = self.session_usage.get(k) {
                gone.add(u);
            }
        }
        gone
    }

    /// Sets (or clears) the title of a session the model knows, e.g. the chat title read from
    /// its transcript. Titles are cut to [`MAX_SESSION_TITLE_CHARS`] characters. Returns `false`
    /// when the session is unknown. This changes no event and does not advance
    /// [`Self::last_seq`]: callers that cache by sequence repaint themselves.
    pub fn set_session_title(&mut self, key: &SessionKey, title: Option<&str>) -> bool {
        let Some(s) = self.sessions.get_mut(key) else {
            return false;
        };
        s.title = title
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| t.chars().take(MAX_SESSION_TITLE_CHARS).collect());
        true
    }

    /// The agent and backend of hook session `key`: its own, or the one remembered for it (see
    /// [`Model::clear`]).
    pub fn session_agent(&self, key: &SessionKey) -> Option<(Provider, Option<&str>)> {
        match self.sessions.get(key) {
            Some(s) => s.provider.map(|p| (p, s.backend.as_deref())),
            None => self
                .remembered
                .get(key)
                .map(|r| (r.provider, r.backend.as_deref())),
        }
    }

    /// The working directory of hook session `key`: its own, or the one remembered for it (see
    /// [`Model::clear`]).
    fn session_folder(&self, key: &SessionKey) -> Option<&str> {
        match self.sessions.get(key) {
            Some(s) => s.cwd.as_deref(),
            None => self.remembered.get(key).and_then(|r| r.cwd.as_deref()),
        }
    }

    /// Takes `from`'s agent of hook session `key` ([`Model::session_agent`]), and its folder when
    /// this model has none, for a model built from part of a chat's events (a shard): its history
    /// may not say the backend, or start after a clear without its `SessionStart`. A later
    /// `SessionStart` that names them still wins.
    pub fn adopt_agent(&mut self, from: &Model, key: &SessionKey) {
        let Some((provider, backend)) = from.session_agent(key) else {
            return;
        };
        let backend = backend.map(str::to_string);
        let cwd = from.session_folder(key).map(str::to_string);
        if let Some(s) = self.sessions.get_mut(key) {
            if s.provider.is_some() {
                s.provider = Some(provider);
                s.backend.clone_from(&backend);
            }
            if s.cwd.is_none() {
                s.cwd = cwd;
            }
        } else if self.remembered.len() < MAX_SESSIONS || self.remembered.contains_key(key) {
            self.remembered.insert(
                key.clone(),
                Remembered {
                    provider,
                    backend,
                    cwd,
                },
            );
        }
    }

    pub fn tool_calls(&self) -> &VecDeque<ToolCall> {
        &self.tool_calls
    }
    pub fn tool(&self, id: &str) -> Option<&ToolCall> {
        self.tool_calls.iter().rev().find(|t| t.id == id)
    }
    /// The `Agent` / `Task` call of `session` whose result named subagent `agent_id` (an exact
    /// link; see [`ToolCall::agent_link`]).
    pub fn agent_call(&self, session: &SessionKey, agent_id: &str) -> Option<&ToolCall> {
        self.tool_calls
            .iter()
            .rev()
            .find(|t| t.session == *session && t.agent_link() == Some(agent_id))
    }
    /// The `Agent` / `Task` call that ran subagent `agent_id` of `session` (see
    /// [`Model::agent_parents`]).
    pub fn agent_parent(&self, session: &SessionKey, agent_id: &str) -> Option<&ToolCall> {
        let k = self
            .sessions
            .get(session)?
            .agents
            .iter()
            .position(|a| a.id == agent_id)?;
        let i = (*self.agent_parents(session).get(k)?)?;
        self.tool_calls.get(i)
    }
    /// For each subagent of `session` (in [`Session::agents`] order), the index in
    /// [`Model::tool_calls`] of the main-thread `Agent` / `Task` call that ran it, one call per
    /// subagent:
    /// 1. a call whose result named its subagent ([`ToolCall::agent_link`]) claims that one;
    /// 2. every other call, in start order, claims the earliest unclaimed subagent that started
    ///    while it ran (so parallel calls get parallel subagents in order) and whose type does
    ///    not contradict the call's `subagent_type` (when both are known): a call asking for an
    ///    `Explore` agent never claims a `general-purpose` one that merely started first.
    ///
    /// A call that named a subagent never claims another by time. The activity feed and the
    /// research trail both use this, so they agree on which call ran which subagent.
    pub fn agent_parents(&self, session: &SessionKey) -> Vec<Option<usize>> {
        let Some(s) = self.sessions.get(session) else {
            return Vec::new();
        };
        let mut parent: Vec<Option<usize>> = vec![None; s.agents.len()];
        if s.agents.is_empty() {
            return parent;
        }
        let mut calls: Vec<usize> = self
            .tool_calls
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.session == *session && t.agent.is_none() && t.kind == ToolKind::Agent
            })
            .map(|(i, _)| i)
            .collect();
        calls.sort_by_key(|i| {
            (
                self.tool_calls[*i].started_ms,
                self.tool_calls[*i].start_seq,
                *i,
            )
        });
        calls.retain(|i| {
            let Some(id) = self.tool_calls[*i].agent_link() else {
                return true;
            };
            if let Some(k) = s.agents.iter().position(|a| a.id == id)
                && parent[k].is_none()
            {
                parent[k] = Some(*i);
            }
            false
        });
        for i in calls {
            let t = &self.tool_calls[i];
            let until = t.ended_ms.unwrap_or(u64::MAX);
            let wants = t
                .input
                .get("subagent_type")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|w| !w.is_empty());
            let node = s
                .agents
                .iter()
                .enumerate()
                .filter(|(k, a)| {
                    parent[*k].is_none()
                        && a.started_ms >= t.started_ms
                        && a.started_ms <= until
                        && agent_types_agree(wants, a.agent_type.as_deref())
                })
                .min_by_key(|(k, a)| (a.started_ms, a.started_seq, *k))
                .map(|(k, _)| k);
            if let Some(k) = node {
                parent[k] = Some(i);
            }
        }
        parent
    }
    pub fn files(&self) -> &HashMap<String, FileState> {
        &self.files
    }
    pub fn files_by_recency(&self) -> Vec<&FileState> {
        let mut v: Vec<&FileState> = self.files.values().collect();
        v.sort_by_key(|f| std::cmp::Reverse(f.last_change_seq));
        v
    }
    pub fn focus_file(&self) -> Option<&FileState> {
        self.files.values().max_by_key(|f| f.last_change_seq)
    }
    pub fn terminal(&self) -> &VecDeque<TerminalEntry> {
        &self.terminal
    }
    pub fn transcript(&self) -> &VecDeque<TranscriptEntry> {
        &self.transcript
    }
    pub fn scene(&self) -> &SceneState {
        &self.scene
    }
    /// The pictures Blender's tools made, oldest first: the last [`MAX_PICTURES`], and no more
    /// than [`MAX_PICTURE_BYTES`].
    pub fn pictures(&self) -> &VecDeque<Picture> {
        &self.pictures
    }
    /// Bytes of the pictures kept, as they came (they may be shared with other models).
    pub fn picture_bytes(&self) -> usize {
        self.pictures.iter().map(|p| p.image.bytes().len()).sum()
    }
    /// Lets go of the picture numbered `seq`.
    pub fn drop_picture(&mut self, seq: u64) {
        self.pictures.retain(|p| p.seq != seq);
    }
    /// Takes `image` for the equal picture numbered `seq`, so that two models share one.
    pub fn share_picture(&mut self, seq: u64, image: &Arc<Image>) {
        let Some(p) = self.pictures.iter_mut().find(|p| p.seq == seq) else {
            return;
        };
        let old = std::mem::replace(&mut p.image, Arc::clone(image));
        for e in &mut self.events {
            if let EventKind::Picture { image: r, .. } = &mut e.kind
                && r.get().is_some_and(|i| Arc::ptr_eq(&i, &old))
            {
                *r = crate::pictures::ImageRef::Kept(Arc::downgrade(image));
            }
        }
    }
    fn keep_picture(&mut self, ev: &Event, call: &str, file: Option<&str>, image: Arc<Image>) {
        let mut new = Picture {
            seq: ev.seq,
            ts_ms: ev.ts_ms,
            session: ev.session.clone(),
            call: call.to_string(),
            file: file.map(str::to_string),
            origin: ev.origin,
            seen_ms: ev.ts_ms,
            image,
        };
        // A wrapped server's call is told twice, by the relay and by the agent's hooks: the
        // hook's says whose it is.
        let proxied = |p: &Picture| p.origin == Origin::Proxy;
        let told = self.pictures.iter().rposition(|p| {
            p.session != new.session
                && proxied(p) != proxied(&new)
                && p.seen_ms.abs_diff(new.ts_ms) <= SAME_PICTURE_MS
                && p.image == new.image
        });
        if let Some(i) = told {
            if proxied(&new) {
                return;
            }
            if let Some(relayed) = self.pictures.remove(i) {
                new.file = new.file.or(relayed.file);
                new.image = relayed.image;
            }
        }
        // The same picture again in one chat: its history read again, or a render its agent then
        // opens.
        let again = self
            .pictures
            .iter()
            .position(|p| p.session == new.session && p.image == new.image);
        if let Some(i) = again {
            let newest = self.pictures.iter().rposition(|p| p.session == new.session) == Some(i);
            let old = &mut self.pictures[i];
            if old.file.is_none() {
                old.file.clone_from(&new.file);
            }
            old.seen_ms = old.seen_ms.max(new.ts_ms);
            if newest || old.call == new.call {
                return;
            }
            new.file.clone_from(&old.file);
            new.image = Arc::clone(&old.image);
            self.pictures.remove(i);
        }
        self.pictures.push_back(new);
        let mut bytes = self.picture_bytes();
        while self.pictures.len() > MAX_PICTURES || bytes > MAX_PICTURE_BYTES {
            let Some(old) = self.pictures.pop_front() else {
                break;
            };
            bytes -= old.image.bytes().len();
        }
    }
    pub fn last_scene_summary(&self) -> Option<&ApplySummary> {
        self.last_scene_summary.as_ref()
    }
    pub fn usage(&self) -> &UsageTotals {
        &self.usage
    }
    pub fn status(&self) -> Option<&StatusLine> {
        self.status.as_ref()
    }
    pub fn preview(&self) -> Option<&PreviewState> {
        self.preview.as_ref()
    }
    /// Returns the preview to open, if the latest update requested it, and clears the request.
    pub fn take_open_request(&mut self) -> Option<PreviewState> {
        let p = self.preview.as_mut()?;
        if !p.open_requested {
            return None;
        }
        p.open_requested = false;
        Some(p.clone())
    }

    /// All retained turns, oldest first.
    pub fn turns(&self) -> &VecDeque<Turn> {
        &self.turns
    }

    /// The session's newest turn (running or ended).
    pub fn current_turn(&self, key: &SessionKey) -> Option<&Turn> {
        self.turns.iter().rev().find(|t| t.session == *key)
    }

    /// Whether a tool call of session `key` is still running at `now_ms`: started, not ended, and
    /// under [`SPIN_LIMIT_MS`] ago (an older one probably lost its end, as when the terminal
    /// closed mid-command or a proxied request was never answered).
    pub fn has_running_tool(&self, key: &SessionKey, now_ms: u64) -> bool {
        self.tool_calls
            .iter()
            .rev()
            .any(|t| t.session == *key && t.is_running(now_ms))
    }

    /// The session's plan, if Claude made one.
    pub fn plan(&self, key: &SessionKey) -> Option<&Plan> {
        self.plans.get(key)
    }

    /// Usage events, oldest first.
    pub fn usage_series(&self) -> &VecDeque<UsagePoint> {
        &self.usage_series
    }

    /// Whether the cost reported for session `key` is right to show (see
    /// [`Session::anthropic_priced`]); true for a session the model does not know.
    pub fn anthropic_priced(&self, key: &SessionKey) -> bool {
        self.sessions.get(key).is_none_or(Session::anthropic_priced)
    }

    /// The cost reported with timestamps in `[from_ms, to_ms]`, for one session or all not retired, of the
    /// sessions whose cost is right to show ([`Model::anthropic_priced`]); `None` when none of
    /// them reported in the span.
    pub fn priced_cost_between(
        &self,
        from_ms: u64,
        to_ms: u64,
        filter: Option<&SessionKey>,
    ) -> Option<f64> {
        let mut cost = None;
        // Reports come in runs of one session: look each run's session up once.
        let mut last: Option<(&SessionKey, bool)> = None;
        for p in &self.usage_series {
            if p.ts_ms < from_ms || p.ts_ms > to_ms || !self.counts_session(filter, &p.session) {
                continue;
            }
            let priced = match last {
                Some((k, priced)) if *k == p.session => priced,
                _ => self.anthropic_priced(&p.session),
            };
            last = Some((&p.session, priced));
            if priced {
                *cost.get_or_insert(0.0) += p.cost_usd;
            }
        }
        cost
    }

    /// Usage reported with timestamps in `[from_ms, to_ms]`, for one session or all not retired
    /// (see [`Model::counts_session`]).
    pub fn usage_between(
        &self,
        from_ms: u64,
        to_ms: u64,
        filter: Option<&SessionKey>,
    ) -> UsageTotals {
        self.usage_among(from_ms, to_ms, &|k| self.counts_session(filter, k))
    }

    /// Usage reported with timestamps in `[from_ms, to_ms]` by the sessions `keep` accepts.
    fn usage_among(
        &self,
        from_ms: u64,
        to_ms: u64,
        keep: &dyn Fn(&SessionKey) -> bool,
    ) -> UsageTotals {
        let mut u = UsageTotals::default();
        let mut last_model: Option<&str> = None;
        for p in &self.usage_series {
            if p.ts_ms < from_ms || p.ts_ms > to_ms || !keep(&p.session) {
                continue;
            }
            u.requests = u.requests.saturating_add(1);
            u.input_tokens = u.input_tokens.saturating_add(p.input);
            u.output_tokens = u.output_tokens.saturating_add(p.output);
            u.cache_read_tokens = u.cache_read_tokens.saturating_add(p.cache_read);
            u.cost_usd += p.cost_usd;
            if let Some(m) = &p.model {
                last_model = Some(m);
            }
        }
        u.last_model = last_model.map(str::to_owned);
        u
    }

    /// The session's run state as of `now_ms` (an unknown session is idle). A working session
    /// with no running tool and no event for [`QUIET_AFTER_MS`] is quiet. The implicit turn of a
    /// session that never sends a turn end (not Claude Code) reads as done (or as an error when
    /// its last tool call failed) once no tool runs for [`IMPLICIT_SETTLE_MS`] (a call open for
    /// [`SPIN_LIMIT_MS`] no longer counts as running, see [`Model::has_running_tool`]). Done,
    /// error and quiet states older than [`DONE_FADES_AFTER_MS`] read as idle, and so does a
    /// working session silent for [`SPIN_LIMIT_MS`] with a tool whose end never came.
    pub fn run_state(&self, key: &SessionKey, now_ms: u64) -> RunStateView {
        match self.sessions.get(key) {
            Some(s) => self.view_of(s, now_ms),
            None => RunStateView {
                kind: RunKind::Idle,
                since_ms: 0,
                text: String::new(),
                tools: 0,
                failed: 0,
                session: key.clone(),
            },
        }
    }

    /// The most urgent run state among the sessions passing `filter` (all not retired when
    /// `None`, see [`Model::counts_session`]), and the number of those sessions that need the
    /// user or ended in an error. Ties go to the most recently active session. Sessions without
    /// tool calls or turns (proxy and telemetry pseudo-sessions) only count when they need the
    /// user.
    pub fn global_run_state(
        &self,
        filter: Option<&SessionKey>,
        now_ms: u64,
    ) -> (RunStateView, usize) {
        self.run_state_among(&|k| self.counts_session(filter, k), now_ms)
            .unwrap_or_else(|| {
                let key = filter.cloned().unwrap_or_else(|| SessionKey::new(""));
                (self.run_state(&key, now_ms), 0)
            })
    }

    /// Like [`Model::global_run_state`], among the sessions `keep` accepts (say, the chats an app
    /// shows); `None` when none of them counts.
    pub fn run_state_among(
        &self,
        keep: &dyn Fn(&SessionKey) -> bool,
        now_ms: u64,
    ) -> Option<(RunStateView, usize)> {
        let mut best: Option<((u8, u64), RunStateView)> = None;
        let mut urgent = 0usize;
        for s in self.sessions.values() {
            if !keep(&s.key) {
                continue;
            }
            let v = self.view_of(s, now_ms);
            if v.kind != RunKind::NeedsYou
                && s.tool_count == 0
                && self.current_turn(&s.key).is_none()
            {
                continue;
            }
            if matches!(v.kind, RunKind::NeedsYou | RunKind::Error) {
                urgent += 1;
            }
            let rank = (v.kind.urgency(), s.last_ms);
            if best.as_ref().is_none_or(|(r, _)| rank > *r) {
                best = Some((rank, v));
            }
        }
        best.map(|(_, v)| (v, urgent))
    }

    /// A session's run state kind, its start (see [`RunStateView::since_ms`]) and, when it is
    /// done, how long the turn took: what [`Model::run_state`] says, without copying its text
    /// (for checks made every frame). An unknown session is idle since 0.
    pub fn run_brief(&self, key: &SessionKey, now_ms: u64) -> (RunKind, u64, Option<u64>) {
        let Some(s) = self.sessions.get(key) else {
            return (RunKind::Idle, 0, None);
        };
        let (kind, since_ms, ..) = self.parts_of(s, now_ms);
        let took = match &s.state {
            RunState::Done { took_ms, .. } if kind == RunKind::Done => Some(*took_ms),
            _ => None,
        };
        (kind, since_ms, took)
    }

    fn view_of(&self, s: &Session, now_ms: u64) -> RunStateView {
        let (kind, since_ms, text, tools, failed) = self.parts_of(s, now_ms);
        RunStateView {
            kind,
            since_ms,
            text: text.to_string(),
            tools,
            failed,
            session: s.key.clone(),
        }
    }

    /// [`Model::view_of`]'s parts, borrowed: kind, start, text, tools, failed tools.
    fn parts_of<'a>(&'a self, s: &'a Session, now_ms: u64) -> (RunKind, u64, &'a str, u32, u32) {
        let turn = self.current_turn(&s.key);
        let (tools, failed) = turn.map_or((0, 0), |t| (t.tools, t.failed));
        let idle_for = now_ms.saturating_sub(s.last_ms);
        let faded = |at_ms: u64| now_ms.saturating_sub(at_ms) >= DONE_FADES_AFTER_MS;
        // MCP clients and proxied servers never send a turn end: their implicit turn is over once
        // nothing runs for a while.
        // A request left unanswered for SPIN_LIMIT_MS probably lost its end: it does not hold the
        // turn open (the scan only runs once all else says settled).
        let settled = !s.hook_agent().is_some_and(Provider::ends_turns)
            && idle_for >= IMPLICIT_SETTLE_MS
            && turn.is_some_and(|t| t.implicit && t.end_ms.is_none())
            && (s.open_tools == 0 || !self.has_running_tool(&s.key, now_ms));
        match &s.state {
            RunState::Idle => (RunKind::Idle, s.last_ms, "", tools, failed),
            RunState::Working { .. } if settled => {
                let error = turn.and_then(|t| t.last_error.as_deref());
                let kind = match error {
                    _ if faded(s.last_ms) => RunKind::Idle,
                    Some(_) => RunKind::Error,
                    None => RunKind::Done,
                };
                (kind, s.last_ms, error.unwrap_or(""), tools, failed)
            }
            // A tool open with nothing heard for SPIN_LIMIT_MS probably lost its end (the terminal
            // closed mid-command): stop reading as working, like the tool rows stop spinning.
            RunState::Working { .. }
                if (s.open_tools == 0 && idle_for >= QUIET_AFTER_MS)
                    || idle_for >= SPIN_LIMIT_MS =>
            {
                let kind = if faded(s.last_ms) {
                    RunKind::Idle
                } else {
                    RunKind::Quiet
                };
                (kind, s.last_ms, "", tools, failed)
            }
            RunState::Working { since_ms } => (RunKind::Working, *since_ms, "", tools, failed),
            // A wait with nothing heard for SPIN_LIMIT_MS probably lost its answer (the terminal
            // closed or the agent was killed mid-prompt): it stops asking (and ticking), as a
            // silent working session does.
            RunState::NeedsYou { .. } if idle_for >= SPIN_LIMIT_MS => {
                (RunKind::Idle, s.last_ms, "", tools, failed)
            }
            RunState::NeedsYou { text, since_ms, .. } => {
                (RunKind::NeedsYou, *since_ms, text.as_str(), tools, failed)
            }
            RunState::Done {
                at_ms,
                tools,
                failed,
                ..
            } => {
                let kind = if faded(*at_ms) {
                    RunKind::Idle
                } else {
                    RunKind::Done
                };
                (kind, *at_ms, "", *tools, *failed)
            }
            RunState::Error { at_ms, .. } if faded(*at_ms) => {
                (RunKind::Idle, *at_ms, "", tools, failed)
            }
            RunState::Error { text, at_ms } => {
                (RunKind::Error, *at_ms, text.as_str(), tools, failed)
            }
        }
    }

    /// Event counts per time bucket over the last `window_ms`, oldest bucket first. Events with
    /// timestamps outside `[now_ms - window_ms, now_ms]` are ignored.
    pub fn activity_histogram(&self, buckets: usize, window_ms: u64, now_ms: u64) -> Vec<u32> {
        let mut out = vec![0u32; buckets];
        if buckets == 0 || window_ms == 0 {
            return out;
        }
        let start = now_ms.saturating_sub(window_ms);
        let span = u128::from(now_ms - start).max(1);
        for e in &self.events {
            if e.ts_ms < start || e.ts_ms > now_ms {
                continue;
            }
            let offset = u128::from(e.ts_ms - start);
            let idx = usize::try_from(offset * buckets as u128 / span)
                .unwrap_or(usize::MAX)
                .min(buckets - 1);
            out[idx] = out[idx].saturating_add(1);
        }
        out
    }

    /// Rebuilds derived state from retained events with `seq <= seq`.
    pub fn replay_until(&self, seq: u64) -> Model {
        let mut m = Model::with_limits(self.capacity, self.max_event_bytes, self.max_file_bytes);
        m.replay = Some(ReplayState {
            source: self.log_id,
            pending_diffs: HashMap::new(),
        });
        m.remembered = self.known_sessions();
        let end = self.events.partition_point(|e| e.seq <= seq);
        for e in self.events.range(..end) {
            m.push_with_seq(e.clone());
        }
        m.finish_deferred_diffs();
        self.retire_in_replay(&mut m);
        m
    }

    /// What is retired now stays out of a replay's aggregates too.
    fn retire_in_replay(&self, m: &mut Model) {
        let retired: HashSet<SessionKey> = self
            .retired
            .iter()
            .filter(|k| m.sessions.contains_key(*k))
            .cloned()
            .collect();
        if retired != m.retired {
            m.retired = retired;
            m.retired_rev = m.retired_rev.wrapping_add(1);
        }
    }

    /// Moves `base`, a model built by [`Model::replay_until`] on this model (and possibly advanced
    /// before), forward to `seq` by applying only the events after `base.last_seq()`. The result
    /// matches `replay_until(seq)` but costs only the new events, so timeline playback stays cheap.
    ///
    /// Returns `false` and leaves `base` untouched when it cannot be advanced: it was not built
    /// from this model's current log (another model, or before [`Model::clear`]), it is already
    /// past `seq` (scrubbing backwards), or events it would need have been evicted. Fall back to
    /// [`Model::replay_until`] then.
    pub fn replay_advance(&self, base: &mut Model, seq: u64) -> bool {
        let Some(r) = &base.replay else {
            return false;
        };
        if r.source != self.log_id || base.capacity != self.capacity {
            return false;
        }
        let from = base.last_seq();
        if from > seq {
            return false;
        }
        if from != 0 && from.saturating_add(1) < self.first_seq() {
            return false;
        }
        let start = self.events.partition_point(|e| e.seq <= from);
        let end = self.events.partition_point(|e| e.seq <= seq);
        if start < end {
            base.remembered = self.known_sessions();
        }
        for e in self.events.range(start..end.max(start)) {
            base.push_with_seq(e.clone());
        }
        base.finish_deferred_diffs();
        self.retire_in_replay(base);
        true
    }

    /// Computes the diffs a replay deferred (one per file, for its last change).
    fn finish_deferred_diffs(&mut self) {
        let Some(r) = self.replay.as_mut() else {
            return;
        };
        if r.pending_diffs.is_empty() {
            return;
        }
        for (key, old) in std::mem::take(&mut r.pending_diffs) {
            if let Some(f) = self.files.get_mut(&key) {
                let c = diff_change(&old, &f.content);
                f.added = c.added;
                f.removed = c.removed;
                f.last_diff = c.diff;
                f.changed_lines = c.changed;
            }
        }
    }

    /// Records (or forgets) the pre-change content of a file whose diff a replay defers.
    fn set_pending_diff(&mut self, key: &str, old: Option<String>) {
        if let Some(r) = self.replay.as_mut() {
            match old {
                Some(old) => {
                    r.pending_diffs.insert(key.to_string(), old);
                }
                None => {
                    r.pending_diffs.remove(key);
                }
            }
        }
    }

    /// Makes the sequence numbers given from now on follow `seq`: a model that takes the place of
    /// another (a chat's history read again) keeps them increasing for the views that drew the
    /// old one.
    pub fn continue_after(&mut self, seq: u64) {
        self.next_seq = self.next_seq.max(seq.saturating_add(1));
    }

    /// Drops all events and derived state. Sequence numbers keep increasing.
    pub fn clear(&mut self) {
        let next_seq = self.next_seq;
        let remembered = self.known_sessions();
        let retired_rev = self.retired_rev.wrapping_add(1);
        *self = Model::with_limits(self.capacity, self.max_event_bytes, self.max_file_bytes);
        self.next_seq = next_seq;
        self.retired_rev = retired_rev;
        self.remembered = remembered;
    }

    /// The agents and folders of the hook sessions known (see [`Model::remembered`]): those of
    /// the sessions, then those remembered, at most [`MAX_SESSIONS`].
    fn known_sessions(&self) -> HashMap<SessionKey, Remembered> {
        let mut out: HashMap<SessionKey, Remembered> = self
            .sessions
            .values()
            .filter_map(|s| {
                let known = Remembered {
                    provider: s.provider?,
                    backend: s.backend.clone(),
                    cwd: s.cwd.clone(),
                };
                Some((s.key.clone(), known))
            })
            .collect();
        for (k, v) in &self.remembered {
            if out.len() >= MAX_SESSIONS {
                break;
            }
            out.entry(k.clone()).or_insert_with(|| v.clone());
        }
        out
    }

    /// Clears derived state but keeps the event log (the `Reset` event).
    fn reset_derived(&mut self, ts_ms: u64) {
        self.sessions.clear();
        self.tool_calls.clear();
        self.files.clear();
        self.terminal.clear();
        self.transcript.clear();
        self.text_bytes = (0, 0);
        // Clearing through an op keeps the scene revision monotonic for GPU caches.
        self.scene.apply_all(&[SceneOp::Clear], ts_ms);
        self.last_scene_summary = None;
        self.pictures.clear();
        self.usage = UsageTotals::default();
        self.status = None;
        self.preview = None;
        self.edit_snippets.clear();
        self.turns.clear();
        self.plans.clear();
        self.task_creates.clear();
        self.usage_series.clear();
        self.session_usage.clear();
        self.evicted_retired = UsageSums::default();
        self.evicted_unpriced = UsageSums::default();
        self.orphan_tool_ends.clear();
        self.orphan_outputs.clear();
        self.file_undos.clear();
        if !self.retired.is_empty() {
            self.retired.clear();
            self.retired_rev = self.retired_rev.wrapping_add(1);
        }
        if let Some(r) = self.replay.as_mut() {
            r.pending_diffs.clear();
        }
    }

    // ------------------------------------------------------------------------------------------
    // Derived state
    // ------------------------------------------------------------------------------------------

    fn apply(&mut self, ev: &Event) {
        if matches!(
            ev.kind,
            EventKind::SessionEnd { .. }
                | EventKind::ToolStart { .. }
                | EventKind::ToolEnd { .. }
                | EventKind::FileWrite { .. }
                | EventKind::FileEdit { .. }
                | EventKind::SubagentStart { .. }
                | EventKind::SubagentStop { .. }
                | EventKind::TurnEnd { .. }
                | EventKind::Reset
        ) {
            self.tool_seq = ev.seq;
        }
        if matches!(ev.kind, EventKind::Reset) {
            self.reset_derived(ev.ts_ms);
            return;
        }
        // Activity time before this event, for the implicit-turn gap.
        let prev_last = self.sessions.get(&ev.session).map(|s| s.active_ms);
        self.touch_session(ev);
        match &ev.kind {
            EventKind::SessionStart {
                cwd,
                label,
                transcript_path,
                provider,
                backend,
            } => {
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    s.label.clone_from(label);
                    if provider.is_some() {
                        s.provider = *provider;
                        s.backend.clone_from(backend);
                    }
                    if cwd.is_some() {
                        s.cwd.clone_from(cwd);
                    }
                    if transcript_path.is_some() {
                        s.transcript_path.clone_from(transcript_path);
                    }
                    s.origin = ev.origin;
                    s.ended = false;
                }
            }
            EventKind::SessionEnd { .. } => {
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    s.ended = true;
                    s.state = RunState::Idle;
                    s.turn_started_ms = None;
                    s.open_tools = 0;
                }
                self.end_open_calls(ev, true);
                if let Some(t) = self.turn_mut(&ev.session)
                    && t.end_ms.is_none()
                {
                    t.end_ms = Some(ev.ts_ms.max(t.prompt_ts));
                }
            }
            EventKind::UserPrompt { text } => {
                self.push_transcript(TranscriptEntry {
                    session: ev.session.clone(),
                    speaker: Speaker::User,
                    message_id: None,
                    text: clip_head(text, MAX_TRANSCRIPT_TEXT_BYTES),
                    complete: true,
                    ts_ms: ev.ts_ms,
                    seq: ev.seq,
                });
                self.open_turn(
                    ev,
                    prev_last,
                    clip_chars(text, MAX_TURN_PROMPT_CHARS),
                    false,
                );
            }
            EventKind::Resumed => {
                // A request still open (a background subagent's) stays what the session waits on.
                let waits = self.keeps_wait(ev, None, ev.agent.as_deref(), false);
                // Its own turn, as a prompt has, so the last one keeps its time and outcome. An open
                // turn does not say that the main agent is still in it: a background subagent's
                // call reopens one, `Stop` can come after the notice, and none comes for Esc. Only
                // a call of the main agent's does, unless it waits for permission: the user refused
                // it then, which no hook says.
                let refused = !waits
                    && self
                        .sessions
                        .get(&ev.session)
                        .is_some_and(|s| matches!(s.state, RunState::NeedsYou { .. }));
                let goes_on = !refused
                    && self
                        .current_turn(&ev.session)
                        .is_some_and(|t| t.end_ms.is_none())
                    && self.tool_calls.iter().rev().any(|t| {
                        t.session == ev.session && t.agent.is_none() && t.is_running(ev.ts_ms)
                    });
                if goes_on {
                    self.resume_working(ev, None, ev.agent.as_deref(), false);
                } else {
                    let state = self.sessions.get(&ev.session).map(|s| s.state.clone());
                    self.open_turn(ev, prev_last, String::new(), true);
                    if let Some(t) = self.turn_mut(&ev.session) {
                        t.resumed = true;
                    }
                    if waits
                        && let Some(state) = state
                        && let Some(s) = self.sessions.get_mut(&ev.session)
                    {
                        s.state = state;
                    }
                }
            }
            EventKind::AssistantText {
                message_id,
                text,
                final_,
            } => self.apply_assistant_text(ev, message_id.as_deref(), text, *final_),
            EventKind::ToolStart {
                id,
                tool,
                summary,
                input,
            } => {
                let summary = self
                    .apply_plan_tool(ev, id, tool, input)
                    .unwrap_or_else(|| summary.clone());
                let cwd = self
                    .sessions
                    .get(&ev.session)
                    .and_then(|s| s.cwd.as_deref());
                let target_key = file_tool_target(tool, input, cwd);
                let key = (ev.session.clone(), id.clone());
                // The end arrived first (pre and post hooks run in separate processes): complete
                // that entry rather than adding a second, forever-running one.
                let late = self.orphan_tool_ends.remove(&key)
                    && self
                        .tool_calls
                        .iter()
                        .any(|t| t.id == *id && t.session == ev.session);
                if !late {
                    self.begin_tool(ev, id, prev_last, true);
                    if let Some(s) = self.sessions.get_mut(&ev.session) {
                        s.open_tools = s.open_tools.saturating_add(1);
                    }
                }
                if ToolKind::of(tool) == ToolKind::Shell
                    && let Some(t) = self.turn_mut(&ev.session)
                {
                    t.last_bash = Some(summary.clone());
                }
                if late
                    && let Some(t) = self
                        .tool_calls
                        .iter_mut()
                        .rev()
                        .find(|t| t.id == *id && t.session == ev.session)
                {
                    t.tool.clone_from(tool);
                    t.kind = ToolKind::of(tool);
                    t.summary = summary;
                    t.input = truncate_value(input, MAX_TOOL_INPUT_BYTES);
                    t.target_key = target_key;
                    t.started_ms = t.started_ms.min(ev.ts_ms);
                    if t.agent.is_none() {
                        t.agent.clone_from(&ev.agent);
                    }
                    if let Some(end) = t.ended_ms {
                        let span = end.saturating_sub(t.started_ms);
                        t.duration_ms = Some(t.duration_ms.map_or(span, |d| d.max(span)));
                    }
                    let (ok, output) = (t.ok.unwrap_or(true), t.output_preview.clone());
                    self.finish_task_create(&ev.session, id, ok, &output);
                    return;
                }
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    s.tool_count = s.tool_count.saturating_add(1);
                    if let Some(agent) = &ev.agent {
                        let node = agent_node(s, agent, ev.ts_ms, ev.seq);
                        node.tool_count = node.tool_count.saturating_add(1);
                    }
                }
                self.tool_calls.push_back(ToolCall {
                    id: id.clone(),
                    tool: tool.clone(),
                    kind: ToolKind::of(tool),
                    summary,
                    input: truncate_value(input, MAX_TOOL_INPUT_BYTES),
                    session: ev.session.clone(),
                    agent: ev.agent.clone(),
                    origin: ev.origin,
                    started_ms: ev.ts_ms,
                    start_seq: ev.seq,
                    ended_ms: None,
                    ok: None,
                    output_preview: String::new(),
                    duration_ms: None,
                    diffstat: None,
                    target_key,
                    new_file: false,
                    detail: None,
                });
                while self.tool_calls.len() > MAX_TOOL_CALLS {
                    self.tool_calls.pop_front();
                }
            }
            EventKind::ToolEnd {
                id,
                tool,
                ok,
                output_preview,
                duration_ms,
                detail,
            } => self.apply_tool_end(
                ev,
                prev_last,
                ToolEndArgs {
                    id,
                    tool,
                    ok: *ok,
                    output_preview,
                    duration_ms: *duration_ms,
                    detail: detail.as_ref(),
                },
            ),
            EventKind::FileWrite {
                path,
                content,
                language,
                preview_root,
            } => self.apply_file_write(ev, path, content, language, preview_root.as_deref()),
            EventKind::FileEdit {
                path,
                edits,
                language,
            } => self.apply_file_edit(ev, path, edits, language),
            EventKind::Command {
                id,
                command,
                description,
            } => {
                let key = (ev.session.clone(), id.clone());
                if self.orphan_outputs.remove(&key)
                    && let Some(t) = self
                        .terminal
                        .iter_mut()
                        .rev()
                        .find(|t| t.id == *id && t.session == ev.session)
                {
                    // The output arrived first: fill in the command on that entry.
                    t.command = clip_head(command, MAX_COMMAND_BYTES);
                    t.description.clone_from(description);
                    t.started_ms = t.started_ms.min(ev.ts_ms);
                    self.trim_terminal();
                    return;
                }
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    s.shell_commands = s.shell_commands.saturating_add(1);
                }
                self.terminal.push_back(TerminalEntry {
                    id: id.clone(),
                    session: ev.session.clone(),
                    command: clip_head(command, MAX_COMMAND_BYTES),
                    description: description.clone(),
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: None,
                    interrupted: false,
                    started_ms: ev.ts_ms,
                    ended_ms: None,
                });
                while self.terminal.len() > MAX_TERMINAL_ENTRIES {
                    self.terminal.pop_front();
                }
                self.trim_terminal();
            }
            EventKind::CommandOutput {
                id,
                stdout,
                stderr,
                exit_code,
                interrupted,
            } => {
                let found = self
                    .terminal
                    .iter()
                    .rposition(|t| t.id == *id && t.session == ev.session);
                let idx = match found {
                    Some(i) => i,
                    None => {
                        self.terminal.push_back(TerminalEntry {
                            id: id.clone(),
                            session: ev.session.clone(),
                            command: String::new(),
                            description: None,
                            stdout: String::new(),
                            stderr: String::new(),
                            exit_code: None,
                            interrupted: false,
                            started_ms: ev.ts_ms,
                            ended_ms: None,
                        });
                        while self.terminal.len() > MAX_TERMINAL_ENTRIES {
                            self.terminal.pop_front();
                        }
                        self.note_orphan_output(&ev.session, id);
                        self.terminal.len() - 1
                    }
                };
                if let Some(t) = self.terminal.get_mut(idx) {
                    t.stdout = clip_tail(stdout, MAX_TERMINAL_OUTPUT_BYTES);
                    t.stderr = clip_tail(stderr, MAX_TERMINAL_OUTPUT_BYTES);
                    t.exit_code = *exit_code;
                    t.interrupted = *interrupted;
                    t.ended_ms = Some(ev.ts_ms);
                }
                self.trim_terminal();
            }
            EventKind::Scene { ops } => {
                self.last_scene_summary = Some(self.scene.apply_all(ops, ev.ts_ms));
            }
            EventKind::Picture { id, file, image } => {
                if let Some(image) = image.get() {
                    self.keep_picture(ev, id, file.as_deref(), image);
                }
            }
            EventKind::SubagentStart {
                agent_id,
                agent_type,
            } => {
                // Announced again (by the live events after a backfill): the same subagent.
                let mut running = false;
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    running = s
                        .agents
                        .iter()
                        .any(|a| a.id == *agent_id && a.ended_ms.is_none());
                    let node = agent_node(s, agent_id, ev.ts_ms, ev.seq);
                    if agent_type.is_some() {
                        node.agent_type.clone_from(agent_type);
                    }
                    node.ended_ms = None;
                }
                if !running && let Some(t) = self.turn_mut(&ev.session) {
                    t.agents = t.agents.saturating_add(1);
                }
                self.resume_working(ev, None, Some(agent_id), false);
            }
            EventKind::SubagentStop { agent_id } => {
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    let node = agent_node(s, agent_id, ev.ts_ms, ev.seq);
                    node.ended_ms = Some(ev.ts_ms);
                }
                self.resume_working(ev, None, Some(agent_id), false);
            }
            EventKind::McpMessage { .. } => {}
            EventKind::Status { text, level } => {
                self.status = Some(StatusLine {
                    text: text.clone(),
                    level: *level,
                    ts_ms: ev.ts_ms,
                });
            }
            EventKind::Usage {
                model,
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cost_usd,
            } => {
                let u = &mut self.usage;
                u.requests = u.requests.saturating_add(1);
                u.input_tokens = u.input_tokens.saturating_add(*input_tokens);
                u.output_tokens = u.output_tokens.saturating_add(*output_tokens);
                u.cache_read_tokens = u.cache_read_tokens.saturating_add(*cache_read_tokens);
                if cost_usd.is_finite() && *cost_usd > 0.0 {
                    u.cost_usd += cost_usd;
                }
                if model.is_some() {
                    u.last_model.clone_from(model);
                }
                let cost = if cost_usd.is_finite() && *cost_usd > 0.0 {
                    *cost_usd
                } else {
                    0.0
                };
                self.session_usage
                    .entry(ev.session.clone())
                    .or_default()
                    .add(&UsageSums {
                        requests: 1,
                        input_tokens: *input_tokens,
                        output_tokens: *output_tokens,
                        cache_read_tokens: *cache_read_tokens,
                        cost_usd: cost,
                    });
                // Share the model name with the previous point when it is the same.
                let model = model.as_deref().map(|m| {
                    match self.usage_series.back().and_then(|p| p.model.as_ref()) {
                        Some(prev) if **prev == *m => Arc::clone(prev),
                        _ => Arc::from(m),
                    }
                });
                self.usage_series.push_back(UsagePoint {
                    ts_ms: ev.ts_ms,
                    session: ev.session.clone(),
                    cost_usd: if cost_usd.is_finite() && *cost_usd > 0.0 {
                        *cost_usd
                    } else {
                        0.0
                    },
                    input: *input_tokens,
                    output: *output_tokens,
                    cache_read: *cache_read_tokens,
                    model,
                });
                while self.usage_series.len() > MAX_USAGE_POINTS {
                    self.usage_series.pop_front();
                }
            }
            EventKind::PreviewUpdate { root, entry, open } => {
                let (generation, was_open) = self
                    .preview
                    .as_ref()
                    .map_or((0, false), |p| (p.generation, p.open_requested));
                self.preview = Some(PreviewState {
                    root: root.clone(),
                    entry: entry.clone(),
                    generation: generation.wrapping_add(1),
                    open_requested: was_open || *open,
                });
            }
            EventKind::TurnEnd { interrupted, .. } => self.end_turn(ev, *interrupted),
            EventKind::Attention { kind, text } => {
                let waiting = self.waiting_for(ev, text);
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    match &mut s.state {
                        // One dialog sends both a `PermissionRequest` ("Allow Bash: rm -rf
                        // build") and a generic notification: keep the wait's start and the
                        // specific text.
                        RunState::NeedsYou {
                            kind: k,
                            text: shown,
                            ..
                        } if k == kind => {
                            if text.starts_with("Allow ") && !shown.starts_with("Allow ") {
                                shown.clone_from(text);
                                // The request names the tool: it says better which call waits.
                                s.waiting = Some(waiting);
                            }
                        }
                        // An idle prompt after the turn ended changes nothing: Claude is done.
                        state
                            if *kind == AttentionKind::Permission
                                || matches!(state, RunState::Working { .. }) =>
                        {
                            *state = RunState::NeedsYou {
                                kind: *kind,
                                text: text.clone(),
                                since_ms: ev.ts_ms,
                            };
                            s.waiting = Some(waiting);
                        }
                        _ => {}
                    }
                }
            }
            EventKind::Reset => {}
        }
    }

    /// The session's newest turn, mutably.
    fn turn_mut(&mut self, key: &SessionKey) -> Option<&mut Turn> {
        self.turns.iter_mut().rev().find(|t| t.session == *key)
    }

    /// Opens a turn for the event's session (closing a still-open one at the session's last
    /// activity) and marks the session working.
    fn open_turn(&mut self, ev: &Event, prev_last: Option<u64>, prompt: String, implicit: bool) {
        if let Some(t) = self.turn_mut(&ev.session)
            && t.end_ms.is_none()
        {
            t.end_ms = Some(prev_last.unwrap_or(ev.ts_ms).max(t.prompt_ts));
        }
        self.turns.push_back(Turn {
            session: ev.session.clone(),
            prompt_seq: ev.seq,
            prompt_ts: ev.ts_ms,
            prompt,
            end_ms: None,
            end_seq: None,
            implicit,
            resumed: false,
            tools: 0,
            failed: 0,
            agents: 0,
            files: Vec::new(),
            first_failed_tool: None,
            last_bash: None,
            last_error: None,
            interrupted: false,
        });
        while self.turns.len() > MAX_TURNS {
            self.turns.pop_front();
        }
        if let Some(s) = self.sessions.get_mut(&ev.session) {
            s.state = RunState::Working { since_ms: ev.ts_ms };
            s.turn_started_ms = Some(ev.ts_ms);
            s.open_tools = 0;
        }
    }

    /// A tool call (`id`) started (or its end arrived first): opens an implicit turn when needed,
    /// counts the call and marks the session working (unless it waits on the user and the call
    /// does not answer that: [`Model::keeps_wait`]). A call that starts (`started`) soon after
    /// its turn ended without a new prompt (a background task's follow-up) reopens that turn, so
    /// it reads as running again.
    fn begin_tool(&mut self, ev: &Event, id: &str, prev_last: Option<u64>, started: bool) {
        let keep_wait = self.keeps_wait(ev, Some(id), ev.agent.as_deref(), !started);
        let Some(s) = self.sessions.get(&ev.session) else {
            return;
        };
        let gap = prev_last.map_or(0, |l| ev.ts_ms.saturating_sub(l));
        let implicit = match self.current_turn(&ev.session) {
            None => true,
            Some(t) => {
                gap > IMPLICIT_TURN_GAP_MS
                    && (matches!(
                        s.state,
                        RunState::Done { .. } | RunState::Idle | RunState::Error { .. }
                    ) || (t.implicit
                        && t.end_ms.is_none()
                        // Its agent says when it ends: until then a pause is only a long thought.
                        && !t.resumed
                        // The settle rule's own test: a call hung past the spin limit does not
                        // keep the turn open, or later calls would join a turn that reads done.
                        && (s.open_tools == 0 || !self.has_running_tool(&ev.session, ev.ts_ms))))
            }
        };
        if implicit {
            self.open_turn(ev, prev_last, String::new(), true);
        }
        let mut reopened = None;
        if let Some(t) = self.turn_mut(&ev.session) {
            t.tools = t.tools.saturating_add(1);
            if started && t.end_ms.is_some() {
                t.end_ms = None;
                t.end_seq = None;
                t.interrupted = false;
                reopened = Some(t.prompt_ts);
            }
        }
        if let Some(prompt_ts) = reopened
            && let Some(s) = self.sessions.get_mut(&ev.session)
        {
            s.turn_started_ms = Some(prompt_ts);
            if !keep_wait {
                s.state = RunState::Working {
                    since_ms: prompt_ts,
                };
            }
        }
        if !keep_wait
            && let Some(s) = self.sessions.get_mut(&ev.session)
            && !matches!(s.state, RunState::Working { .. })
        {
            s.state = RunState::Working {
                since_ms: s.turn_started_ms.unwrap_or(ev.ts_ms),
            };
        }
    }

    /// Updates the session's plan from a `TodoWrite`, `TaskCreate` or `TaskUpdate` call of the
    /// main agent (subagents keep their own lists) and returns the call's new summary: what
    /// changed ("✓ Write tests · → Run suite"). Inputs of an unknown shape change nothing.
    fn apply_plan_tool(
        &mut self,
        ev: &Event,
        call_id: &str,
        tool: &str,
        input: &Value,
    ) -> Option<String> {
        if ev.agent.is_some() {
            return None;
        }
        let summary = match tool {
            "TodoWrite" => self.todo_write(ev, input.get("todos")?.as_array()?),
            "TaskCreate" => self.task_create(ev, call_id, input.as_object()?)?,
            "TaskUpdate" => self.task_update(ev, input.as_object()?)?,
            _ => return None,
        };
        if let Some(plan) = self.plans.get_mut(&ev.session) {
            plan.updated_ms = ev.ts_ms;
        }
        while self.plans.len() > MAX_PLANS {
            let victim = self
                .plans
                .iter()
                .filter(|(k, _)| **k != ev.session)
                // Ties go by key, so live and replayed models evict the same plan.
                .min_by(|a, b| (a.1.updated_ms, a.0).cmp(&(b.1.updated_ms, b.0)))
                .map(|(k, _)| k.clone());
            match victim {
                Some(k) => {
                    self.plans.remove(&k);
                }
                None => break,
            }
        }
        Some(clip_chars(&summary, MAX_PLAN_TEXT_CHARS))
    }

    /// `TodoWrite` replaces the list; items keep their timestamps by id (when given) or content.
    fn todo_write(&mut self, ev: &Event, todos: &[Value]) -> String {
        let prev = self.plans.remove(&ev.session).unwrap_or_default();
        let first = prev.items.is_empty();
        let mut items: Vec<PlanItem> = Vec::new();
        let (mut done, mut started, mut added) = (Vec::new(), Vec::new(), Vec::new());
        for (i, todo) in todos.iter().enumerate() {
            if items.len() >= MAX_PLAN_ITEMS {
                break;
            }
            let Some(o) = todo.as_object() else {
                continue;
            };
            let Some(content) = plan_text(o, &["content"]) else {
                continue;
            };
            let given_id = plan_id(o, &["id"]);
            let old = prev.items.iter().find(|x| match &given_id {
                Some(id) => x.id == *id,
                None => x.content == content,
            });
            let status = o
                .get("status")
                .and_then(Value::as_str)
                .and_then(PlanStatus::parse)
                .unwrap_or(PlanStatus::Pending);
            let mut item = PlanItem {
                id: unique_plan_id(&items, given_id.unwrap_or_else(|| (i + 1).to_string())),
                content,
                active_form: plan_text(o, &["activeForm"]),
                status,
                started_ms: old.and_then(|x| x.started_ms),
                started_seq: old.and_then(|x| x.started_seq),
                done_ms: old.and_then(|x| x.done_ms),
            };
            stamp_plan_item(&mut item, ev);
            match old {
                None if !first => added.push(format!("+ {}", item.content)),
                Some(x) if x.status != status => match status {
                    PlanStatus::Completed => done.push(format!("✓ {}", item.content)),
                    PlanStatus::InProgress => started.push(format!("→ {}", item.content)),
                    PlanStatus::Pending => {}
                },
                _ => {}
            }
            items.push(item);
        }
        let n = items.len();
        self.plans.insert(
            ev.session.clone(),
            Plan {
                items,
                updated_ms: ev.ts_ms,
            },
        );
        let parts: Vec<String> = done.into_iter().chain(started).chain(added).collect();
        if first || parts.is_empty() {
            format!("Plan: {n} step{}", if n == 1 { "" } else { "s" })
        } else {
            parts.join(" · ")
        }
    }

    /// `TaskCreate` appends a pending task. Claude Code assigns the id and only reports it in the
    /// call's result, so the task gets a provisional id until [`Model::finish_task_create`].
    fn task_create(
        &mut self,
        ev: &Event,
        call_id: &str,
        input: &serde_json::Map<String, Value>,
    ) -> Option<String> {
        let content = plan_text(input, &["subject", "content", "title", "description"])?;
        let plan = self.plans.entry(ev.session.clone()).or_default();
        if plan.items.len() >= MAX_PLAN_ITEMS {
            return None;
        }
        let id = match plan_id(input, &["taskId", "id"]) {
            Some(id) => id,
            None => {
                let next = plan
                    .items
                    .iter()
                    .filter_map(|x| x.id.parse::<u64>().ok())
                    .max()
                    .unwrap_or(0)
                    .saturating_add(1)
                    .to_string();
                if self.task_creates.len() >= MAX_TOOL_CALLS {
                    // Calls whose end never came.
                    let running: HashSet<(&SessionKey, &str)> = self
                        .tool_calls
                        .iter()
                        .filter(|t| t.ok.is_none())
                        .map(|t| (&t.session, t.id.as_str()))
                        .collect();
                    self.task_creates
                        .retain(|(s, i), _| running.contains(&(s, i.as_str())));
                }
                self.task_creates
                    .insert((ev.session.clone(), call_id.to_string()), next.clone());
                next
            }
        };
        let summary = format!("+ {content}");
        let plan = self.plans.entry(ev.session.clone()).or_default();
        plan.items.push(PlanItem {
            id: unique_plan_id(&plan.items, id),
            content,
            active_form: plan_text(input, &["activeForm"]),
            status: PlanStatus::Pending,
            started_ms: None,
            started_seq: None,
            done_ms: None,
        });
        Some(summary)
    }

    /// A `TaskCreate` call ended: gives its task Claude's id, read from the result ("Task #3
    /// created ..." or a `{"task": {"id": ...}}` object). Ids already taken are left alone.
    fn finish_task_create(&mut self, session: &SessionKey, call_id: &str, ok: bool, output: &str) {
        let Some(provisional) = self
            .task_creates
            .remove(&(session.clone(), call_id.to_string()))
        else {
            return;
        };
        let Some(plan) = self.plans.get_mut(session) else {
            return;
        };
        let Some(pos) = plan.items.iter().position(|x| x.id == provisional) else {
            return;
        };
        if !ok {
            // The task was never created.
            plan.items.remove(pos);
            return;
        }
        if let Some(real) = created_task_id(output)
            && !plan.items.iter().any(|x| x.id == real)
        {
            plan.items[pos].id = real;
        }
    }

    /// `TaskUpdate` patches a task's status (a `deleted` task is removed) and text.
    fn task_update(
        &mut self,
        ev: &Event,
        input: &serde_json::Map<String, Value>,
    ) -> Option<String> {
        let id = plan_id(input, &["taskId", "id"])?;
        let plan = self.plans.get_mut(&ev.session)?;
        let pos = plan.items.iter().position(|x| x.id == id)?;
        let status = input.get("status").and_then(Value::as_str);
        if status == Some("deleted") {
            let item = plan.items.remove(pos);
            return Some(format!("✗ {}", item.content));
        }
        let item = &mut plan.items[pos];
        if let Some(content) = plan_text(input, &["subject", "content", "title"]) {
            item.content = content;
        }
        if let Some(active) = plan_text(input, &["activeForm"]) {
            item.active_form = Some(active);
        }
        if let Some(status) = status.and_then(PlanStatus::parse) {
            item.status = status;
        }
        stamp_plan_item(item, ev);
        Some(match item.status {
            PlanStatus::Completed => format!("✓ {}", item.content),
            PlanStatus::InProgress => format!("→ {}", item.content),
            PlanStatus::Pending => item.content.clone(),
        })
    }

    /// Progress after a permission or idle prompt means Claude is working again: `ev`, an event of
    /// `agent` (`None`: the main agent) about call `call` (`end`: the call's end), when it answers
    /// the wait ([`Model::keeps_wait`]).
    fn resume_working(&mut self, ev: &Event, call: Option<&str>, agent: Option<&str>, end: bool) {
        if self.keeps_wait(ev, call, agent, end) {
            return;
        }
        if let Some(s) = self.sessions.get_mut(&ev.session)
            && matches!(s.state, RunState::NeedsYou { .. })
        {
            s.state = RunState::Working {
                since_ms: s.turn_started_ms.unwrap_or(ev.ts_ms),
            };
        }
    }

    /// Notes the live event `ev`, which the model has already (read from the session's log) and is
    /// not pushed again: a call's end still answers a permission prompt that came before it.
    pub fn note_repeated(&mut self, ev: &Event) {
        if let EventKind::ToolEnd { id, .. } = &ev.kind {
            self.resume_working(ev, Some(id), ev.agent.as_deref(), true);
        }
    }

    /// Whether the session's wait on the user (a permission or idle prompt) outlasts `ev`, an
    /// event of `agent` (`None`: the main agent) about call `call`, if any (`end`: the call's
    /// end). The waiting call's own start or end answers it, and so do the waiting agent's next
    /// call and its end; calls and subagents running beside the dialog (another agent's, or a
    /// call of the same batch that ends) do not. False when nothing waits.
    fn keeps_wait(&self, ev: &Event, call: Option<&str>, agent: Option<&str>, end: bool) -> bool {
        let Some(s) = self.sessions.get(&ev.session) else {
            return false;
        };
        let (RunState::NeedsYou { .. }, Some(w)) = (&s.state, &s.waiting) else {
            return false;
        };
        if call.is_some() && call == w.call.as_deref() {
            return false;
        }
        if agent != w.agent.as_deref() {
            return true;
        }
        // The waiting agent's: a call that ends while the waiting one is known ran beside it.
        end && w.call.is_some()
    }

    /// What a wait `ev` begins (its text `text`) is about, in order: the newest running call of
    /// the tool and input the request names ("Allow Bash: npm install"), the event's agent's
    /// first, then any agent's; else the event's agent's newest running call of that tool; else
    /// another agent's, when it is the only running call of that tool; else the event's agent's
    /// newest running call; else another agent's, when it is the only one running; else nothing
    /// in particular of the event's agent. Any agent's calls are only looked at for a wait that
    /// names no agent (the main agent's): a subagent's call running beside it is only taken when
    /// the main agent has no call of its own running. The main agent's `Agent`/`Task` call that
    /// started a subagent does not count as its own while a subagent's call runs: the prompt is
    /// the subagent's then, unless several subagents' calls could be it. Another agent's call is
    /// never a guess among several: the wrong one's end would end the wait while the dialog is
    /// still up, where the spawning call keeps it until the main agent moves on.
    fn waiting_for(&self, ev: &Event, text: &str) -> Waiting {
        let named = text
            .strip_prefix("Allow ")
            .map(|r| match r.split_once(':') {
                Some((tool, summary)) => (tool.trim(), Some(summary.trim())),
                None => (r.trim(), None),
            });
        let running = |t: &&ToolCall| t.session == ev.session && t.is_running(ev.ts_ms);
        let subagent_busy = self
            .tool_calls
            .iter()
            .any(|t| t.agent.is_some() && running(&t));
        // The event's agent's calls (the main agent's when it names none), then, for a wait
        // naming no agent, any agent's.
        let own = |t: &&ToolCall| running(t) && t.agent == ev.agent;
        let any = |t: &&ToolCall| running(t) && ev.agent.is_none();
        // Unnamed fallbacks leave out a spawning call whose subagent is at work.
        let unnamed = |t: &&ToolCall| !(subagent_busy && t.kind == ToolKind::Agent);
        let newest = |open: &dyn Fn(&&ToolCall) -> bool| self.tool_calls.iter().rev().find(open);
        // The one call `open` takes, if exactly one.
        let only = |open: &dyn Fn(&&ToolCall) -> bool| {
            let mut calls = self.tool_calls.iter().filter(|t| open(t));
            match (calls.next(), calls.next()) {
                (Some(t), None) => Some(t),
                _ => None,
            }
        };
        let call = named
            .and_then(|(n, summary)| {
                let same = |t: &&ToolCall| {
                    t.tool == n && summary.is_some_and(|s| shows_summary(s, &t.summary))
                };
                newest(&|t| own(t) && same(t))
                    .or_else(|| newest(&|t| any(t) && same(t)))
                    .or_else(|| newest(&|t| own(t) && t.tool == n))
                    .or_else(|| only(&|t| any(t) && t.tool == n))
            })
            .or_else(|| newest(&|t| own(t) && unnamed(t)))
            .or_else(|| only(&|t| any(t) && unnamed(t)))
            .or_else(|| newest(&own))
            .or_else(|| only(&any));
        match call {
            Some(t) => Waiting {
                call: Some(t.id.clone()),
                agent: t.agent.clone(),
            },
            None => Waiting {
                call: None,
                agent: ev.agent.clone(),
            },
        }
    }

    /// `TurnEnd`: ends the session's turn as done, or as an error when its last tool call failed;
    /// a turn the user `interrupted` ends as done (stopped: [`Turn::interrupted`]).
    fn end_turn(&mut self, ev: &Event, interrupted: bool) {
        let summary = self.turn_mut(&ev.session).map(|t| {
            t.end_ms = Some(ev.ts_ms.max(t.prompt_ts));
            t.end_seq = Some(ev.seq);
            // A second end of a stopped turn (a hook's after the log's) keeps it stopped.
            t.interrupted |= interrupted;
            (
                ev.ts_ms.saturating_sub(t.prompt_ts),
                t.tools,
                t.failed,
                t.last_error.clone().filter(|_| !t.interrupted),
            )
        });
        let Some(s) = self.sessions.get_mut(&ev.session) else {
            return;
        };
        let (took_ms, tools, failed, error) = summary.unwrap_or((0, 0, 0, None));
        s.state = match error {
            Some(text) => RunState::Error {
                text,
                at_ms: ev.ts_ms,
            },
            None => RunState::Done {
                at_ms: ev.ts_ms,
                took_ms,
                tools,
                failed,
            },
        };
        s.turn_started_ms = None;
        s.open_tools = 0;
        self.end_open_calls(ev, false);
    }

    /// The end of a turn (or, with `subagents`, of the session) ends the session's calls still
    /// open without a result: they stop counting as running. Their result, if it comes later
    /// (hooks run in separate processes), still completes them.
    fn end_open_calls(&mut self, ev: &Event, subagents: bool) {
        for t in self.tool_calls.iter_mut().rev() {
            if t.session == ev.session
                && t.ok.is_none()
                && t.ended_ms.is_none()
                && (subagents || t.agent.is_none())
            {
                t.ended_ms = Some(ev.ts_ms.max(t.started_ms));
            }
        }
    }

    /// Creates the event's session if needed and updates its activity time.
    fn touch_session(&mut self, ev: &Event) {
        if let Some(s) = self.sessions.get_mut(&ev.session) {
            s.last_ms = s.last_ms.max(ev.ts_ms);
            if !matches!(ev.kind, EventKind::SessionStart { .. }) {
                s.active_ms = s.active_ms.max(ev.ts_ms);
            }
            return;
        }
        let label = match ev.origin {
            Origin::ClaudeCode => "Claude Code",
            Origin::McpClient => "MCP client",
            Origin::Proxy => "proxy",
            Origin::Telemetry => "telemetry",
            Origin::Demo => "demo",
        };
        let (provider, backend, cwd) = match self.remembered.get(&ev.session) {
            Some(r) => (Some(r.provider), r.backend.clone(), r.cwd.clone()),
            None => (
                (ev.origin == Origin::ClaudeCode).then_some(Provider::ClaudeCode),
                None,
                None,
            ),
        };
        let label = match provider {
            Some(p) if ev.origin == Origin::ClaudeCode => p.name(),
            _ => label,
        };
        self.sessions.insert(
            ev.session.clone(),
            Session {
                key: ev.session.clone(),
                origin: ev.origin,
                label: label.to_string(),
                cwd,
                started_ms: ev.ts_ms,
                last_ms: ev.ts_ms,
                active_ms: ev.ts_ms,
                ended: false,
                agents: Vec::new(),
                tool_count: 0,
                error_count: 0,
                state: RunState::Idle,
                turn_started_ms: None,
                open_tools: 0,
                shell_commands: 0,
                transcript_path: None,
                title: None,
                provider,
                backend,
                waiting: None,
            },
        );
        while self.sessions.len() > MAX_SESSIONS {
            let victim = self
                .sessions
                .values()
                .filter(|s| s.key != ev.session)
                .min_by_key(|s| (!s.ended, s.last_ms))
                .map(|s| s.key.clone());
            match victim {
                Some(k) => {
                    let priced = self
                        .sessions
                        .remove(&k)
                        .is_none_or(|s| s.anthropic_priced());
                    let usage = self.session_usage.remove(&k);
                    if self.retired.remove(&k) {
                        // Its reports stay in the all-time total: keep them out of what is
                        // shown (the sum, and the reports a window without a filter adds up).
                        if let Some(u) = usage {
                            self.evicted_retired.add(&u);
                        }
                        self.usage_series.retain(|p| p.session != k);
                        self.retired_rev = self.retired_rev.wrapping_add(1);
                    } else if !priced && let Some(u) = usage {
                        // Its reports stay in what is shown: keep counting them as unpriced.
                        self.evicted_unpriced.add(&u);
                    }
                }
                None => break,
            }
        }
    }

    /// Drops the research details of the oldest calls beyond [`MAX_TOOL_DETAILS`].
    fn trim_tool_details(&mut self) {
        let is_research =
            |t: &ToolCall| t.detail.as_deref().is_some_and(|d| d.agent_id().is_none());
        let held = self.tool_calls.iter().filter(|t| is_research(t)).count();
        let mut excess = held.saturating_sub(MAX_TOOL_DETAILS);
        for t in &mut self.tool_calls {
            if excess == 0 {
                break;
            }
            if is_research(t) {
                t.detail = None;
                excess -= 1;
            }
        }
    }

    fn apply_tool_end(&mut self, ev: &Event, prev_last: Option<u64>, end: ToolEndArgs<'_>) {
        let ToolEndArgs {
            id,
            tool,
            ok,
            output_preview,
            duration_ms,
            detail,
        } = end;
        if !ok && let Some(s) = self.sessions.get_mut(&ev.session) {
            s.error_count = s.error_count.saturating_add(1);
        }
        let found = self
            .tool_calls
            .iter()
            .rposition(|t| t.id == id && t.ok.is_none())
            .or_else(|| self.tool_calls.iter().rposition(|t| t.id == id));
        let mut was_running = false;
        let idx = match found {
            Some(i) => {
                was_running = self.tool_calls.get(i).is_some_and(|t| t.ok.is_none());
                if was_running && let Some(s) = self.sessions.get_mut(&ev.session) {
                    s.open_tools = s.open_tools.saturating_sub(1);
                }
                i
            }
            None => {
                self.begin_tool(ev, id, prev_last, false);
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    s.tool_count = s.tool_count.saturating_add(1);
                    if let Some(agent) = &ev.agent {
                        let node = agent_node(s, agent, ev.ts_ms, ev.seq);
                        node.tool_count = node.tool_count.saturating_add(1);
                    }
                }
                let started = duration_ms.map_or(ev.ts_ms, |d| ev.ts_ms.saturating_sub(d));
                self.tool_calls.push_back(ToolCall {
                    id: id.to_string(),
                    tool: tool.to_string(),
                    kind: ToolKind::of(tool),
                    summary: String::new(),
                    input: Value::Null,
                    session: ev.session.clone(),
                    agent: ev.agent.clone(),
                    origin: ev.origin,
                    started_ms: started,
                    start_seq: ev.seq,
                    ended_ms: None,
                    ok: None,
                    output_preview: String::new(),
                    duration_ms: None,
                    diffstat: None,
                    target_key: None,
                    new_file: false,
                    detail: None,
                });
                while self.tool_calls.len() > MAX_TOOL_CALLS {
                    self.tool_calls.pop_front();
                }
                self.note_orphan_tool_end(&ev.session, id);
                self.tool_calls.len() - 1
            }
        };
        let mut undo: Option<(String, (u32, u32))> = None;
        if let Some(t) = self.tool_calls.get_mut(idx) {
            t.ended_ms = Some(ev.ts_ms);
            t.ok = Some(ok);
            t.output_preview = output_preview.to_string();
            t.duration_ms = duration_ms.or(Some(ev.ts_ms.saturating_sub(t.started_ms)));
            if let Some(d) = detail {
                t.detail = Some(Arc::clone(d));
            }
            if !ok
                && was_running
                && let (Some(stat), Some(key)) = (t.diffstat, &t.target_key)
            {
                undo = Some((key.clone(), stat));
            }
        }
        if detail.is_some_and(|d| d.agent_id().is_none()) {
            self.trim_tool_details();
        }
        // A failed file tool call changed nothing: take back the change it showed.
        let file_undo = self.take_file_undo(&ev.session, id);
        if !ok
            && was_running
            && let Some(u) = file_undo
        {
            self.revert_change(ev, u);
        }
        // ... and its lines.
        if let Some((key, (added, removed))) = undo {
            if let Some(f) = self.files.get_mut(&key) {
                f.total_added = f.total_added.saturating_sub(added);
                f.total_removed = f.total_removed.saturating_sub(removed);
            }
            if let Some(t) = self.turn_mut(&ev.session)
                && let Some(pos) = t.files.iter().position(|(p, ..)| file_key(p) == key)
            {
                let entry = &mut t.files[pos];
                entry.1 = entry.1.saturating_sub(added);
                entry.2 = entry.2.saturating_sub(removed);
                if entry.1 == 0 && entry.2 == 0 {
                    t.files.remove(pos);
                }
            }
        }
        // A failure that is no error (interrupted, or `grep` finding nothing) does not make the
        // turn end in one: the Problems view skips it too.
        let term = (!ok)
            .then(|| {
                self.terminal
                    .iter()
                    .rev()
                    .find(|t| t.id == id && t.session == ev.session)
            })
            .flatten();
        let quiet = !ok
            && self
                .tool_calls
                .get(idx)
                .is_some_and(|c| loopwatch::quiet_failure(c, term));
        let error = (!ok && !quiet).then(|| match term.and_then(|t| t.exit_code) {
            Some(code) => format!("{tool} failed (exit {code})"),
            None => format!("{tool} failed"),
        });
        if let Some(t) = self.turn_mut(&ev.session) {
            if !ok {
                t.failed = t.failed.saturating_add(1);
                if t.first_failed_tool.is_none() {
                    t.first_failed_tool = Some(tool.to_string());
                }
            }
            t.last_error = error;
        }
        self.finish_task_create(&ev.session, id, ok, output_preview);
        self.resume_working(ev, Some(id), ev.agent.as_deref(), true);
    }

    fn apply_assistant_text(
        &mut self,
        ev: &Event,
        message_id: Option<&str>,
        text: &str,
        final_: bool,
    ) {
        if let Some(mid) = message_id
            && let Some(entry) = self.transcript.iter_mut().rev().find(|t| {
                t.speaker == Speaker::Assistant
                    && !t.complete
                    && t.session == ev.session
                    && t.message_id.as_deref() == Some(mid)
            })
        {
            append_bounded(&mut entry.text, text, MAX_TRANSCRIPT_TEXT_BYTES);
            entry.complete = final_;
            self.trim_transcript();
            return;
        }
        if text.is_empty() && final_ {
            // A final empty batch for a message we never saw: nothing to show.
            return;
        }
        self.push_transcript(TranscriptEntry {
            session: ev.session.clone(),
            speaker: Speaker::Assistant,
            message_id: message_id.map(str::to_string),
            text: clip_head(text, MAX_TRANSCRIPT_TEXT_BYTES),
            complete: final_,
            ts_ms: ev.ts_ms,
            seq: ev.seq,
        });
    }

    fn push_transcript(&mut self, entry: TranscriptEntry) {
        self.transcript.push_back(entry);
        while self.transcript.len() > MAX_TRANSCRIPT_ENTRIES {
            self.transcript.pop_front();
        }
        self.trim_transcript();
    }

    /// Evicts the oldest transcript entries beyond the model's transcript limit
    /// ([`MAX_TRANSCRIPT_TOTAL_BYTES`] at most).
    fn trim_transcript(&mut self) {
        let mut total: usize = self.transcript.iter().map(|t| t.text.len()).sum();
        while total > self.max_text_bytes.0 && self.transcript.len() > 1 {
            if let Some(t) = self.transcript.pop_front() {
                total -= t.text.len();
            }
        }
        self.text_bytes.0 = total;
    }

    /// Evicts the oldest terminal entries beyond the model's terminal limit
    /// ([`MAX_TERMINAL_TOTAL_BYTES`] at most).
    fn trim_terminal(&mut self) {
        let size = |t: &TerminalEntry| t.command.len() + t.stdout.len() + t.stderr.len();
        let mut total: usize = self.terminal.iter().map(size).sum();
        while total > self.max_text_bytes.1 && self.terminal.len() > 1 {
            if let Some(t) = self.terminal.pop_front() {
                total -= size(&t);
            }
        }
        self.text_bytes.1 = total;
    }

    fn note_orphan_tool_end(&mut self, session: &SessionKey, id: &str) {
        self.orphan_tool_ends
            .insert((session.clone(), id.to_string()));
        if self.orphan_tool_ends.len() > MAX_TOOL_CALLS * 2 {
            let live: HashSet<(&SessionKey, &str)> = self
                .tool_calls
                .iter()
                .map(|t| (&t.session, t.id.as_str()))
                .collect();
            self.orphan_tool_ends
                .retain(|(s, i)| live.contains(&(s, i.as_str())));
        }
    }

    fn note_orphan_output(&mut self, session: &SessionKey, id: &str) {
        self.orphan_outputs
            .insert((session.clone(), id.to_string()));
        if self.orphan_outputs.len() > MAX_TERMINAL_ENTRIES * 2 {
            let live: HashSet<(&SessionKey, &str)> = self
                .terminal
                .iter()
                .map(|t| (&t.session, t.id.as_str()))
                .collect();
            self.orphan_outputs
                .retain(|(s, i)| live.contains(&(s, i.as_str())));
        }
    }

    fn apply_file_write(
        &mut self,
        ev: &Event,
        path: &str,
        content: &str,
        language: &str,
        preview_root: Option<&str>,
    ) {
        let key = file_key(path);
        let (content, complete) = cap_content(normalize_newlines(content));
        let target = self.diffstat_target(&ev.session, &key);
        let starts = target.filter(|i| self.change_starts_call(*i, ev));
        let new_file = !self.files.contains_key(&key);
        let plan = match self.files.get_mut(&key) {
            Some(f) if f.content_complete && complete && f.content == content => {
                // Confirmation of what we already know (e.g. re-read after an edit).
                if let Some(root) = preview_root {
                    f.preview_root = Some(root.to_string());
                }
                return;
            }
            Some(f) if f.content_complete => ChangePlan::Diff,
            Some(_) => ChangePlan::Ready(match self.edit_snippets.get(&key) {
                Some(snippets) => located_change(&content, snippets),
                None => whole_file_change(&content),
            }),
            None => ChangePlan::Ready(whole_file_change(&content)),
        };
        self.edit_snippets.remove(&key);
        let defer = self.replay.is_some();
        let f = self.file_entry(&key, path, language);
        let was_complete = f.content_complete;
        let old = std::mem::replace(&mut f.content, content);
        let before = starts.map(|_| (!new_file).then(|| (old.clone(), was_complete)));
        f.content_complete = complete;
        f.writes = f.writes.saturating_add(1);
        if let Some(root) = preview_root {
            f.preview_root = Some(root.to_string());
        }
        // A replay defers the diff, but the tool call's counts must match the live ones: a small
        // change is counted with the same line diff, a big one (where the diff may time out) by
        // its trimmed middle, both live and in replays.
        let big = old.len() + f.content.len() > EXACT_STAT_BYTES;
        let own_stat = (target.is_some() && matches!(plan, ChangePlan::Diff) && (defer || big))
            .then(|| {
                if big {
                    trimmed_stat(&old, &f.content)
                } else {
                    line_stat(&old, &f.content)
                }
            });
        let (change, pending) = describe_change(plan, old, &f.content, defer);
        let stat = own_stat.unwrap_or((change.added, change.removed));
        finish_change(f, change, ev);
        self.set_pending_diff(&key, pending);
        if let (Some(idx), Some(before)) = (starts, before) {
            self.keep_file_undo(idx, &key, before);
        }
        if let Some(idx) = target {
            self.record_diffstat(ev, idx, path, stat, new_file);
        }
        self.evict_files(&key);
    }

    /// Index of the newest file tool call of `session` (among the last [`DIFFSTAT_SEARCH`])
    /// that targets the file `key` and has no diffstat yet.
    fn diffstat_target(&self, session: &SessionKey, key: &str) -> Option<usize> {
        let n = self.tool_calls.len();
        self.tool_calls
            .iter()
            .rev()
            .take(DIFFSTAT_SEARCH)
            .position(|t| {
                t.session == *session
                    && t.diffstat.is_none()
                    && t.target_key.as_deref() == Some(key)
            })
            .map(|back| n - 1 - back)
    }

    /// Attaches a change's line counts to its tool call, the file's totals and the turn.
    fn record_diffstat(
        &mut self,
        ev: &Event,
        idx: usize,
        path: &str,
        (added, removed): (u32, u32),
        new_file: bool,
    ) {
        if let Some(t) = self.tool_calls.get_mut(idx) {
            t.diffstat = Some((added, removed));
            t.new_file = new_file;
        }
        let key = file_key(path);
        if let Some(f) = self.files.get_mut(&key) {
            f.total_added = f.total_added.saturating_add(added);
            f.total_removed = f.total_removed.saturating_add(removed);
        }
        if let Some(t) = self.turn_mut(&ev.session) {
            let full = t.files.len() >= MAX_TURN_FILES;
            match t.files.iter_mut().find(|(p, ..)| file_key(p) == key) {
                Some(entry) => {
                    entry.1 = entry.1.saturating_add(added);
                    entry.2 = entry.2.saturating_add(removed);
                }
                None if !full => t.files.push((path.to_string(), added, removed)),
                None => {}
            }
        }
    }

    fn apply_file_edit(&mut self, ev: &Event, path: &str, edits: &[TextEdit], language: &str) {
        let key = file_key(path);
        let edits: Vec<TextEdit> = edits
            .iter()
            .map(|e| TextEdit {
                old: normalize_newlines(&e.old),
                new: normalize_newlines(&e.new),
                replace_all: e.replace_all,
            })
            .collect();
        let target = self.diffstat_target(&ev.session, &key);
        let known = self.files.get(&key).filter(|f| f.content_complete);
        let stat = target.map(|_| edit_stat(&edits, known.map(|f| f.content.as_str())));
        let applied = match known {
            Some(f) => match apply_edits(&f.content, &edits) {
                Some(new) => Some(new),
                // The edit does not apply to the content we know: the tool will fail, or the file
                // changed outside Claude (a re-read after the tool brings the real content).
                // Never replace known content with snippets.
                None => return,
            },
            None => None,
        };
        let starts = target.filter(|i| self.change_starts_call(*i, ev));
        let before = starts.map(|_| {
            self.files
                .get(&key)
                .map(|f| (f.content.clone(), f.content_complete))
        });
        match applied {
            Some(new) => {
                let (new, complete) = cap_content(new);
                self.edit_snippets.remove(&key);
                let defer = self.replay.is_some();
                let f = self.file_entry(&key, path, language);
                let old = std::mem::replace(&mut f.content, new);
                f.content_complete = complete;
                f.edits = f.edits.saturating_add(1);
                let (change, pending) = describe_change(ChangePlan::Diff, old, &f.content, defer);
                finish_change(f, change, ev);
                self.set_pending_diff(&key, pending);
            }
            None => {
                let (content, change) = snippet_content(&edits);
                let (content, _) = cap_content(content);
                let mut snippets: Vec<String> = Vec::new();
                let mut budget = MAX_FILE_BYTES;
                for e in &edits {
                    if e.new.len() <= budget {
                        budget -= e.new.len();
                        snippets.push(e.new.clone());
                    }
                }
                self.edit_snippets.insert(key.clone(), snippets);
                let f = self.file_entry(&key, path, language);
                f.content = content;
                f.content_complete = false;
                f.edits = f.edits.saturating_add(1);
                finish_change(f, change, ev);
                self.set_pending_diff(&key, None);
            }
        }
        if let (Some(idx), Some(before)) = (starts, before) {
            self.keep_file_undo(idx, &key, before);
        }
        if let (Some(idx), Some(stat)) = (target, stat) {
            self.record_diffstat(ev, idx, path, stat, false);
        }
        self.evict_files(&key);
    }

    /// Whether `ev` is the change the running call at `idx` showed when it started (the event
    /// right after its `ToolStart`), not a later re-read.
    fn change_starts_call(&self, idx: usize, ev: &Event) -> bool {
        self.tool_calls.get(idx).is_some_and(|t| {
            t.session == ev.session
                && t.ok.is_none()
                && t.ended_ms.is_none()
                && t.start_seq.checked_add(1) == Some(ev.seq)
        })
    }

    /// Keeps the content `key` had before the change of the call at `idx` (see [`FileUndo`]).
    fn keep_file_undo(&mut self, idx: usize, key: &str, before: Option<(String, bool)>) {
        let (Some(t), Some(f)) = (self.tool_calls.get(idx), self.files.get(key)) else {
            return;
        };
        let (session, id, revision) = (t.session.clone(), t.id.clone(), f.revision);
        self.file_undos
            .retain(|u| !(u.session == session && u.id == id));
        self.file_undos.push_back(FileUndo {
            session,
            id,
            key: key.to_string(),
            before,
            revision,
        });
        while self.file_undos.len() > MAX_FILE_UNDOS {
            self.file_undos.pop_front();
        }
    }

    fn take_file_undo(&mut self, session: &SessionKey, id: &str) -> Option<FileUndo> {
        let i = self
            .file_undos
            .iter()
            .position(|u| u.session == *session && u.id == id)?;
        self.file_undos.remove(i)
    }

    /// Takes back the change of a failed call, if it is still the file's latest.
    fn revert_change(&mut self, ev: &Event, u: FileUndo) {
        if self
            .files
            .get(&u.key)
            .is_none_or(|f| f.revision != u.revision)
        {
            return;
        }
        self.edit_snippets.remove(&u.key);
        let Some((content, complete)) = u.before else {
            // The call made the file: it never existed.
            self.files.remove(&u.key);
            self.set_pending_diff(&u.key, None);
            return;
        };
        let defer = self.replay.is_some();
        let Some(f) = self.files.get_mut(&u.key) else {
            return;
        };
        let plan = if complete && f.content_complete {
            ChangePlan::Diff
        } else {
            ChangePlan::Ready(whole_file_change(&content))
        };
        let now = std::mem::replace(&mut f.content, content);
        f.content_complete = complete;
        let (change, pending) = describe_change(plan, now, &f.content, defer);
        finish_change(f, change, ev);
        self.set_pending_diff(&u.key, pending);
    }

    fn file_entry(&mut self, key: &str, path: &str, language: &str) -> &mut FileState {
        let f = self
            .files
            .entry(key.to_string())
            .or_insert_with(|| FileState {
                path: path.to_string(),
                content: String::new(),
                content_complete: false,
                language: language.to_string(),
                last_change_ms: 0,
                last_change_seq: 0,
                revision: 0,
                writes: 0,
                edits: 0,
                added: 0,
                removed: 0,
                last_diff: Vec::new(),
                changed_lines: None,
                preview_root: None,
                total_added: 0,
                total_removed: 0,
            });
        f.path = path.to_string();
        if !language.is_empty() {
            f.language = language.to_string();
        }
        f
    }

    /// Bytes of file content and edit snippets held in derived state.
    fn file_bytes(&self) -> usize {
        let content: usize = self.files.values().map(|f| f.content.len()).sum();
        let snippets: usize = self
            .edit_snippets
            .values()
            .flat_map(|v| v.iter().map(String::len))
            .sum();
        content + snippets
    }

    /// Evicts the least recently changed files (never `keep`) beyond [`MAX_FILES`] or
    /// [`MAX_RETAINED_FILE_BYTES`].
    fn evict_files(&mut self, keep: &str) {
        let mut bytes = self.file_bytes();
        while self.files.len() > MAX_FILES || bytes > self.max_file_bytes {
            let victim = self
                .files
                .iter()
                .filter(|(k, _)| k.as_str() != keep)
                .min_by_key(|(_, f)| f.last_change_seq)
                .map(|(k, _)| k.clone());
            let Some(k) = victim else { break };
            if let Some(f) = self.files.remove(&k) {
                bytes = bytes.saturating_sub(f.content.len());
            }
            if let Some(snips) = self.edit_snippets.remove(&k) {
                bytes = bytes.saturating_sub(snips.iter().map(String::len).sum());
            }
            self.set_pending_diff(&k, None);
        }
    }
}

/// First non-empty string among `keys`, trimmed and clipped to [`MAX_PLAN_TEXT_CHARS`].
fn plan_text(o: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        let s = o.get(*k)?.as_str()?.trim();
        (!s.is_empty()).then(|| clip_chars(s, MAX_PLAN_TEXT_CHARS))
    })
}

/// First id among `keys`, as a string (ids may be numbers).
fn plan_id(o: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| match o.get(*k)? {
        Value::String(s) if !s.trim().is_empty() => Some(clip_chars(s.trim(), MAX_PLAN_TEXT_CHARS)),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

/// `id`, or (when a step of `items` already has it) the first free `id#2`, `id#3`, ...: step ids
/// key updates and per-step state, so a list that repeats an id must not share it.
fn unique_plan_id(items: &[PlanItem], id: String) -> String {
    let taken = |c: &str| items.iter().any(|x| x.id == c);
    if !taken(&id) {
        return id;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{id}#{n}");
        if !taken(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Claude Code's id for a task created by `TaskCreate`, from the call's result: "Task #3 created
/// ...", or a JSON object with `task.id`, `taskId` or `id`.
fn created_task_id(output: &str) -> Option<String> {
    if let Some(at) = output.find("Task #") {
        let rest = &output[at + "Task #".len()..];
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let digits = &rest[..end];
        return (!digits.is_empty() && digits.len() <= 20).then(|| digits.to_string());
    }
    let v: Value = serde_json::from_str(output.trim()).ok()?;
    let o = v.get("task").unwrap_or(&v).as_object()?;
    plan_id(o, &["taskId", "id"])
}

/// Records when a plan item started and finished.
fn stamp_plan_item(item: &mut PlanItem, ev: &Event) {
    if item.status != PlanStatus::Pending && item.started_ms.is_none() {
        item.started_ms = Some(ev.ts_ms);
        item.started_seq = Some(ev.seq);
    }
    match item.status {
        PlanStatus::Completed => {
            item.done_ms.get_or_insert(ev.ts_ms);
        }
        _ => item.done_ms = None,
    }
}

/// The fields of a `ToolEnd` event.
struct ToolEndArgs<'a> {
    id: &'a str,
    tool: &'a str,
    ok: bool,
    output_preview: &'a str,
    duration_ms: Option<u64>,
    detail: Option<&'a Arc<ToolDetail>>,
}

/// [`file_key`] of the file a file tool call (`Edit`, `MultiEdit`, `Write`) targets, from its
/// full `file_path` input (at most [`MAX_TARGET_PATH_BYTES`]).
fn file_tool_target(tool: &str, input: &Value, cwd: Option<&str>) -> Option<String> {
    if !ToolKind::of(tool).changes_files() {
        return None;
    }
    if tool == crate::apply_patch::TOOL {
        // Its first file shown (resolved as the normaliser resolves it).
        let path = crate::apply_patch::first_path(input)?;
        let path = crate::apply_patch::resolve(cwd, &path);
        return (!path.is_empty() && path.len() <= MAX_TARGET_PATH_BYTES).then(|| file_key(&path));
    }
    // Named as the normaliser reads it: `file_path`, or DeepSeek Harness's `path`; and only
    // for a call that changes the file (not `str_replace_editor view`).
    let input = input.as_object()?;
    if !crate::normalize::input_kind(tool, input).changes_files() {
        return None;
    }
    let path = crate::normalize::PATH_KEYS
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str))?;
    (!path.is_empty() && path.len() <= MAX_TARGET_PATH_BYTES).then(|| file_key(path))
}

/// Truncates to at most `max` characters (ellipsis included).
/// Whether an `Agent` call asking for subagent type `wants` may have run a subagent of type
/// `is`: yes when either is unknown, or they name the same type (case aside, and a plugin's
/// `plugin:name` matching a bare `name`).
fn agent_types_agree(wants: Option<&str>, is: Option<&str>) -> bool {
    let (Some(w), Some(i)) = (wants, is.map(str::trim).filter(|i| !i.is_empty())) else {
        return true;
    };
    let bare = |s: &str| s.rsplit(':').next().unwrap_or(s).to_ascii_lowercase();
    w.eq_ignore_ascii_case(i) || bare(w) == bare(i)
}

/// Whether `shown`, the input a permission request shows ("npm install" of "Allow Bash: npm
/// install", clipped with an ellipsis when long), is a call's `summary`. An empty one names
/// nothing.
fn shows_summary(shown: &str, summary: &str) -> bool {
    let summary = summary.trim();
    if shown.is_empty() || summary.is_empty() {
        return false;
    }
    match shown.strip_suffix('…').map(str::trim_end) {
        Some(head) if shown != summary => !head.is_empty() && summary.starts_with(head),
        _ => shown == summary,
    }
}

fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        truncate_chars(s, max.saturating_sub(1))
    }
}

/// Finds or creates an agent node, bounding the per-session list.
fn agent_node<'a>(s: &'a mut Session, id: &str, ts_ms: u64, seq: u64) -> &'a mut AgentNode {
    let idx = match s.agents.iter().position(|a| a.id == id) {
        Some(i) => i,
        None => {
            if s.agents.len() >= MAX_AGENTS_PER_SESSION {
                let victim = s
                    .agents
                    .iter()
                    .position(|a| a.ended_ms.is_some())
                    .unwrap_or(0);
                s.agents.remove(victim);
            }
            s.agents.push(AgentNode {
                id: id.to_string(),
                agent_type: None,
                started_ms: ts_ms,
                started_seq: seq,
                ended_ms: None,
                tool_count: 0,
            });
            s.agents.len() - 1
        }
    };
    &mut s.agents[idx]
}

/// Resolves a [`ChangePlan`] for a file whose content went from `old` to `new`. In a replay
/// (`defer`), a diff is not computed now: the old content is returned for
/// [`Model::finish_deferred_diffs`] and an empty change is used meanwhile.
fn describe_change(
    plan: ChangePlan,
    old: String,
    new: &str,
    defer: bool,
) -> (Change, Option<String>) {
    match plan {
        ChangePlan::Ready(c) => (c, None),
        ChangePlan::Diff if defer => (
            Change {
                added: 0,
                removed: 0,
                diff: Vec::new(),
                changed: None,
            },
            Some(old),
        ),
        ChangePlan::Diff => (diff_change(&old, new), None),
    }
}

/// Bounds what a stored event keeps: `FileWrite` content is normalised to `\n` line endings
/// and cut to [`MAX_FILE_BYTES`] plus one character, which still marks the file as truncated when
/// the event is replayed.
/// The most transcript text and terminal text a model keeping `max_event_bytes` of event log
/// keeps (see [`Model::with_limits`]): [`MAX_TRANSCRIPT_TOTAL_BYTES`] and
/// [`MAX_TERMINAL_TOTAL_BYTES`] scaled down in proportion, never below one whole entry's worth.
pub const fn text_limits_for(max_event_bytes: usize) -> (usize, usize) {
    const fn scaled(total: usize, floor: usize, event_bytes: usize) -> usize {
        let event_bytes = if event_bytes > MAX_RETAINED_EVENT_BYTES {
            MAX_RETAINED_EVENT_BYTES
        } else {
            event_bytes
        };
        let v = (total as u128 * event_bytes as u128 / MAX_RETAINED_EVENT_BYTES as u128) as usize;
        let floor = if floor < total { floor } else { total };
        if v < floor { floor } else { v }
    }
    (
        scaled(
            MAX_TRANSCRIPT_TOTAL_BYTES,
            MAX_TRANSCRIPT_TEXT_BYTES,
            max_event_bytes,
        ),
        scaled(
            MAX_TERMINAL_TOTAL_BYTES,
            2 * MAX_TERMINAL_OUTPUT_BYTES + MAX_COMMAND_BYTES,
            max_event_bytes,
        ),
    )
}

/// The most payload bytes a model made by [`Model::with_limits`] with these byte limits holds
/// under its byte caps: event log, file contents and edit snippets, transcript and terminal text.
/// Smaller derived state (tool calls, diffs, turns, plans) is bounded by counts on top of it.
/// The app adds these up against its memory budget (see "Memory caps" in `docs/PERFORMANCE.md`).
pub const fn payload_limit(max_event_bytes: usize, max_file_bytes: usize) -> usize {
    let event_bytes = if max_event_bytes > MAX_RETAINED_EVENT_BYTES {
        MAX_RETAINED_EVENT_BYTES
    } else {
        max_event_bytes
    };
    let file_bytes = if max_file_bytes > MAX_RETAINED_FILE_BYTES {
        MAX_RETAINED_FILE_BYTES
    } else {
        max_file_bytes
    };
    let (transcript, terminal) = text_limits_for(event_bytes);
    event_bytes + file_bytes + transcript + terminal
}

fn clip_event_payload(ev: &mut Event) {
    if let EventKind::FileWrite { content, .. } = &mut ev.kind {
        let crlf = content.contains("\r\n");
        if !crlf && content.len() <= MAX_FILE_BYTES + 1 {
            // Already in shape: keep sharing it with the other models that hold this event.
            return;
        }
        let mut text = if crlf {
            content.replace("\r\n", "\n")
        } else {
            content.to_string()
        };
        let mut end = MAX_FILE_BYTES + 1;
        while end < text.len() && !text.is_char_boundary(end) {
            end += 1;
        }
        if end < text.len() {
            text.truncate(end);
        }
        *content = text.into();
    }
}

fn opt_len(s: Option<&String>) -> usize {
    s.map_or(0, String::len)
}

/// Approximate heap size of a JSON value.
fn value_weight(v: &Value) -> usize {
    match v {
        Value::String(s) => 24 + s.len(),
        Value::Array(a) => 24 + a.iter().map(value_weight).sum::<usize>(),
        Value::Object(o) => {
            24 + o
                .iter()
                .map(|(k, x)| 24 + k.len() + value_weight(x))
                .sum::<usize>()
        }
        _ => 16,
    }
}

/// Approximate heap size of a scene op.
fn scene_op_weight(op: &SceneOp) -> usize {
    let shape = |s: &Shape| match s {
        Shape::Extrude { points, .. } => points.len() * 8,
        _ => 0,
    };
    128 + match op {
        SceneOp::Add(a) => a.id.len() + opt_len(a.tag.as_ref()) + shape(&a.shape),
        SceneOp::Update(u) => {
            u.id.len() + opt_len(u.tag.as_ref()) + u.shape.as_ref().map_or(0, shape)
        }
        SceneOp::Array(a) => {
            a.id.len()
                + opt_len(a.tag.as_ref())
                + shape(&a.shape)
                + a.heights.as_ref().map_or(0, |h| h.len() * 4)
                + a.colors.as_ref().map_or(0, |c| c.len() * 32)
        }
        SceneOp::Remove { ids, tag, .. } => {
            ids.iter().map(|i| 24 + i.len()).sum::<usize>() + opt_len(tag.as_ref())
        }
        SceneOp::Select { ids } => ids.iter().map(|i| 24 + i.len()).sum::<usize>(),
        SceneOp::Light(l) => l.id.len(),
        SceneOp::Clear | SceneOp::Camera(_) | SceneOp::Grid(_) => 0,
    }
}

/// Approximate bytes an event holds, for [`MAX_RETAINED_EVENT_BYTES`].
fn event_weight(ev: &Event) -> usize {
    let kind = match &ev.kind {
        EventKind::SessionStart {
            cwd,
            label,
            transcript_path,
            backend,
            ..
        } => {
            opt_len(cwd.as_ref())
                + label.len()
                + opt_len(transcript_path.as_ref())
                + opt_len(backend.as_ref())
        }
        EventKind::SessionEnd { reason } => opt_len(reason.as_ref()),
        EventKind::UserPrompt { text } => text.len(),
        EventKind::AssistantText {
            message_id, text, ..
        } => opt_len(message_id.as_ref()) + text.len(),
        EventKind::ToolStart {
            id,
            tool,
            summary,
            input,
        } => id.len() + tool.len() + summary.len() + value_weight(input),
        EventKind::ToolEnd {
            id,
            tool,
            output_preview,
            detail,
            ..
        } => {
            id.len() + tool.len() + output_preview.len() + detail.as_ref().map_or(0, |d| d.weight())
        }
        EventKind::FileWrite {
            path,
            content,
            language,
            preview_root,
        } => path.len() + content.len() + language.len() + opt_len(preview_root.as_ref()),
        EventKind::FileEdit {
            path,
            edits,
            language,
        } => {
            path.len()
                + language.len()
                + edits
                    .iter()
                    .map(|e| 48 + e.old.len() + e.new.len())
                    .sum::<usize>()
        }
        EventKind::Command {
            id,
            command,
            description,
        } => id.len() + command.len() + opt_len(description.as_ref()),
        EventKind::CommandOutput {
            id, stdout, stderr, ..
        } => id.len() + stdout.len() + stderr.len(),
        EventKind::Scene { ops } => ops.iter().map(scene_op_weight).sum(),
        // The log only points at the picture (see `Model::pictures`).
        EventKind::Picture { id, file, .. } => id.len() + opt_len(file.as_ref()),
        EventKind::SubagentStart {
            agent_id,
            agent_type,
        } => agent_id.len() + opt_len(agent_type.as_ref()),
        EventKind::SubagentStop { agent_id } => agent_id.len(),
        EventKind::McpMessage {
            server,
            method,
            summary,
            ..
        } => server.len() + opt_len(method.as_ref()) + summary.len(),
        EventKind::Status { text, .. } => text.len(),
        EventKind::Usage { model, .. } => opt_len(model.as_ref()),
        EventKind::PreviewUpdate { root, entry, .. } => root.len() + opt_len(entry.as_ref()),
        EventKind::Attention { text, .. } => text.len(),
        EventKind::Resumed | EventKind::TurnEnd { .. } | EventKind::Reset => 0,
    };
    EVENT_OVERHEAD_BYTES + ev.session.0.len() + opt_len(ev.agent.as_ref()) + kind
}

fn finish_change(f: &mut FileState, change: Change, ev: &Event) {
    f.added = change.added;
    f.removed = change.removed;
    f.last_diff = change.diff;
    f.changed_lines = change.changed;
    f.revision = f.revision.wrapping_add(1);
    f.last_change_seq = ev.seq;
    f.last_change_ms = ev.ts_ms;
}

pub(crate) fn normalize_newlines(s: &str) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n")
    } else {
        s.to_string()
    }
}

/// Caps content at [`MAX_FILE_BYTES`] (keeping the head); returns whether it is complete.
fn cap_content(mut s: String) -> (String, bool) {
    if s.len() <= MAX_FILE_BYTES {
        return (s, true);
    }
    let mut end = MAX_FILE_BYTES;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    (s, false)
}

fn clip_head(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn clip_tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut start = s.len() - max;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}

fn append_bounded(dst: &mut String, add: &str, max: usize) {
    if dst.len() >= max {
        return;
    }
    let room = max - dst.len();
    dst.push_str(&clip_head(add, room));
}

/// Largest intermediate result [`apply_edits`] will build.
const MAX_EDIT_RESULT_BYTES: usize = MAX_FILE_BYTES * 4;

/// Applies edits in order; `None` if any `old` text is missing (or empty on a non-empty file), or
/// if a result would exceed [`MAX_EDIT_RESULT_BYTES`]. The size is checked before replacing, so a
/// hostile `replace_all` cannot allocate gigabytes.
pub(crate) fn apply_edits(content: &str, edits: &[TextEdit]) -> Option<String> {
    let mut s = content.to_string();
    for e in edits {
        if e.old.is_empty() {
            if s.is_empty() && e.new.len() <= MAX_EDIT_RESULT_BYTES {
                s.clone_from(&e.new);
                continue;
            }
            return None;
        }
        let n = if e.replace_all {
            s.matches(e.old.as_str()).count()
        } else {
            usize::from(s.contains(e.old.as_str()))
        };
        if n == 0 {
            return None;
        }
        let projected = s
            .len()
            .saturating_sub(n.saturating_mul(e.old.len()))
            .checked_add(n.checked_mul(e.new.len())?)?;
        if projected > MAX_EDIT_RESULT_BYTES {
            return None;
        }
        s = if e.replace_all {
            s.replace(e.old.as_str(), &e.new)
        } else {
            s.replacen(e.old.as_str(), &e.new, 1)
        };
    }
    Some(s)
}

/// Content and change for an edit to a file whose full content is unknown.
fn snippet_content(edits: &[TextEdit]) -> (String, Change) {
    let mut content = String::new();
    for e in edits {
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str(&e.new);
    }
    let mut diff = Vec::new();
    let mut added = 0u32;
    let mut removed = 0u32;
    let mut new_line = 1usize;
    for e in edits {
        for (k, line) in e.old.lines().enumerate() {
            removed = removed.saturating_add(1);
            if diff.len() < MAX_DIFF_LINES {
                diff.push(DiffLine {
                    kind: DiffKind::Removed,
                    line_no: k + 1,
                    text: line.to_string(),
                });
            }
        }
        for line in e.new.lines() {
            added = added.saturating_add(1);
            if diff.len() < MAX_DIFF_LINES {
                diff.push(DiffLine {
                    kind: DiffKind::Added,
                    line_no: new_line,
                    text: line.to_string(),
                });
            }
            new_line += 1;
        }
    }
    let n = content.lines().count();
    let changed = (n > 0).then_some((1, n));
    (
        content,
        Change {
            added,
            removed,
            diff,
            changed,
        },
    )
}

/// Change for a file seen for the first time: every line is new.
fn whole_file_change(content: &str) -> Change {
    let mut n = 0usize;
    let mut diff = Vec::new();
    for (k, line) in content.lines().enumerate() {
        n = k + 1;
        if diff.len() < MAX_DIFF_LINES {
            diff.push(DiffLine {
                kind: DiffKind::Added,
                line_no: k + 1,
                text: line.to_string(),
            });
        }
    }
    Change {
        added: u32::try_from(n).unwrap_or(u32::MAX),
        removed: 0,
        diff,
        changed: (n > 0).then_some((1, n)),
    }
}

/// Change for full content arriving after snippet-only edits: the snippets' lines are marked as
/// the changed region.
fn located_change(content: &str, snippets: &[String]) -> Change {
    let mut lo = usize::MAX;
    let mut hi = 0usize;
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for snip in snippets {
        let probe = snip.trim_matches('\n');
        if probe.trim().is_empty() {
            continue;
        }
        if let Some(pos) = content.find(probe) {
            let start = content[..pos].matches('\n').count() + 1;
            let end = start + probe.matches('\n').count();
            lo = lo.min(start);
            hi = hi.max(end);
            ranges.push((start, end));
        }
    }
    if ranges.is_empty() {
        return whole_file_change(content);
    }
    ranges.sort_unstable();
    let lines: Vec<&str> = content.lines().collect();
    let mut diff = Vec::new();
    let mut added = 0u32;
    let mut last_end = 0usize;
    for (start, end) in ranges {
        for no in start.max(last_end + 1)..=end {
            added = added.saturating_add(1);
            if diff.len() < MAX_DIFF_LINES {
                diff.push(DiffLine {
                    kind: DiffKind::Added,
                    line_no: no,
                    text: lines.get(no - 1).copied().unwrap_or("").to_string(),
                });
            }
        }
        last_end = last_end.max(end);
    }
    Change {
        added,
        removed: 0,
        diff,
        changed: Some((lo, hi.max(lo))),
    }
}

/// Lines (added, removed) between two texts: the counts of [`diff_change`], without the diff.
fn line_stat(old: &str, new: &str) -> (u32, u32) {
    let diff = TextDiff::configure()
        .timeout(DIFF_TIMEOUT)
        .diff_lines(old, new);
    let (mut added, mut removed) = (0usize, 0usize);
    for op in diff.ops() {
        let (tag, o, n) = op.as_tag_tuple();
        if tag != DiffTag::Equal {
            removed += o.len();
            added += n.len();
        }
    }
    (
        u32::try_from(added).unwrap_or(u32::MAX),
        u32::try_from(removed).unwrap_or(u32::MAX),
    )
}

/// Lines (added, removed) between two contents, counted as everything between their common
/// leading and trailing lines: linear and deterministic, exact for one contiguous change.
fn trimmed_stat(old: &str, new: &str) -> (u32, u32) {
    let a: Vec<&str> = old.split_inclusive('\n').collect();
    let b: Vec<&str> = new.split_inclusive('\n').collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (
        u32::try_from(b.len() - prefix - suffix).unwrap_or(u32::MAX),
        u32::try_from(a.len() - prefix - suffix).unwrap_or(u32::MAX),
    )
}

/// Lines (added, removed) by an edit, from its snippets: each edit's old/new line diff, times its
/// occurrences in `before` for `replace_all` (once when the content is unknown).
fn edit_stat(edits: &[TextEdit], before: Option<&str>) -> (u32, u32) {
    let (mut added, mut removed) = (0u32, 0u32);
    for e in edits {
        let times = match before {
            Some(c) if e.replace_all && !e.old.is_empty() => c.matches(e.old.as_str()).count(),
            _ => 1,
        };
        let times = u32::try_from(times.max(1)).unwrap_or(u32::MAX);
        let (a, r) = line_stat(&e.old, &e.new);
        added = added.saturating_add(a.saturating_mul(times));
        removed = removed.saturating_add(r.saturating_mul(times));
    }
    (added, removed)
}

fn strip_eol(s: &str) -> &str {
    s.strip_suffix('\n').unwrap_or(s)
}

/// Line diff between two complete contents.
fn diff_change(old: &str, new: &str) -> Change {
    let diff = TextDiff::configure()
        .timeout(DIFF_TIMEOUT)
        .diff_lines(old, new);
    let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
    let new_len = new_lines.len();

    let mut added = 0usize;
    let mut removed = 0usize;
    let mut lo = usize::MAX;
    let mut hi = 0usize;
    for op in diff.ops() {
        let (tag, o, n) = op.as_tag_tuple();
        if tag == DiffTag::Equal {
            continue;
        }
        removed += o.len();
        added += n.len();
        lo = lo.min(n.start);
        hi = hi.max(n.end.max(n.start + 1));
    }
    let changed = if lo == usize::MAX {
        None
    } else {
        let max_line = new_len.max(1);
        let start = (lo + 1).min(max_line);
        let end = hi.min(max_line).max(start);
        Some((start, end))
    };

    let mut lines = Vec::new();
    'groups: for group in diff.grouped_ops(DIFF_CONTEXT) {
        for op in group {
            let (tag, o, n) = op.as_tag_tuple();
            let mut push = |kind: DiffKind, idx: usize, src: &[&str]| -> bool {
                if lines.len() >= MAX_DIFF_LINES {
                    return false;
                }
                lines.push(DiffLine {
                    kind,
                    line_no: idx + 1,
                    text: strip_eol(src.get(idx).copied().unwrap_or("")).to_string(),
                });
                true
            };
            let ok = match tag {
                DiffTag::Equal => n.clone().all(|k| push(DiffKind::Context, k, &new_lines)),
                DiffTag::Delete => o.clone().all(|k| push(DiffKind::Removed, k, &old_lines)),
                DiffTag::Insert => n.clone().all(|k| push(DiffKind::Added, k, &new_lines)),
                DiffTag::Replace => {
                    o.clone().all(|k| push(DiffKind::Removed, k, &old_lines))
                        && n.clone().all(|k| push(DiffKind::Added, k, &new_lines))
                }
            };
            if !ok {
                break 'groups;
            }
        }
    }
    Change {
        added: u32::try_from(added).unwrap_or(u32::MAX),
        removed: u32::try_from(removed).unwrap_or(u32::MAX),
        diff: lines,
        changed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{AddSpec, Shape, Style};
    use serde_json::json;

    fn ev(ts: u64, session: &str, kind: EventKind) -> Event {
        Event::new(ts, Origin::ClaudeCode, SessionKey::new(session), kind)
    }

    #[test]
    fn sessions_know_their_agent_and_backend() {
        let mut m = Model::new(100);
        // A hook session that never said: Claude Code.
        m.push(ev(1, "a", EventKind::UserPrompt { text: "hi".into() }));
        let a = &m.sessions()[&SessionKey::new("a")];
        assert_eq!(
            (a.provider, a.hook_agent()),
            (Some(Provider::ClaudeCode), Some(Provider::ClaudeCode))
        );
        assert!(a.anthropic_priced());
        m.push(ev(
            2,
            "b",
            EventKind::SessionStart {
                cwd: None,
                label: "Codex".into(),
                transcript_path: None,
                provider: Some(Provider::Codex),
                backend: Some("DeepSeek".into()),
            },
        ));
        let b = &m.sessions()[&SessionKey::new("b")];
        assert_eq!(b.provider, Some(Provider::Codex));
        assert_eq!(b.backend.as_deref(), Some("DeepSeek"));
        assert_eq!(b.hook_agent(), Some(Provider::Codex));
        assert!(!b.anthropic_priced());
        // MCP clients and the demo have no agent of their own.
        m.push(Event::new(
            3,
            Origin::McpClient,
            SessionKey::new("mcp:1"),
            EventKind::UserPrompt { text: "x".into() },
        ));
        let c = &m.sessions()[&SessionKey::new("mcp:1")];
        assert_eq!((c.provider, c.hook_agent()), (None, None));
        assert!(c.anthropic_priced());
    }

    #[test]
    fn sessions_keep_their_agent_through_a_clear_and_into_shards() {
        let start = |provider, backend: Option<&str>| EventKind::SessionStart {
            cwd: None,
            label: "Codex".into(),
            transcript_path: None,
            provider: Some(provider),
            backend: backend.map(str::to_string),
        };
        let prompt = || EventKind::UserPrompt { text: "hi".into() };
        let key = SessionKey::new("x");
        let mut m = Model::new(100);
        m.push(ev(1, "x", start(Provider::Codex, Some("DeepSeek"))));
        m.push(ev(2, "plain", prompt()));
        assert!(!m.anthropic_priced(&key));
        // The normaliser announced the session before the clear: its next event comes alone.
        m.clear();
        assert_eq!(
            m.session_agent(&key),
            Some((Provider::Codex, Some("DeepSeek")))
        );
        m.push(ev(3, "x", prompt()));
        let x = &m.sessions()[&key];
        assert_eq!(
            (x.provider, x.backend.as_deref(), x.label.as_str()),
            (Some(Provider::Codex), Some("DeepSeek"), "Codex")
        );
        assert!(!m.anthropic_priced(&key));
        // And through a second clear, before it came back.
        m.clear();
        m.clear();
        m.push(ev(4, "x", prompt()));
        assert!(!m.anthropic_priced(&key));
        assert_eq!(
            m.sessions()[&SessionKey::new("x")].provider,
            Some(Provider::Codex)
        );

        // A shard whose history says Claude Code on Anthropic takes the live model's agent;
        // a later SessionStart that names one still wins.
        let mut shard = Model::new(100);
        shard.push(ev(1, "x", start(Provider::ClaudeCode, None)));
        shard.adopt_agent(&m, &key);
        assert!(!shard.anthropic_priced(&key));
        shard.push(ev(5, "x", start(Provider::ClaudeCode, None)));
        assert!(shard.anthropic_priced(&key));
        // A shard with no event of the chat yet gets it on its first.
        let mut empty = Model::new(100);
        empty.adopt_agent(&m, &key);
        empty.push(ev(6, "x", prompt()));
        assert_eq!(empty.sessions()[&key].provider, Some(Provider::Codex));
        // Unknown sessions and non-agent ones change nothing.
        empty.adopt_agent(&m, &SessionKey::new("nobody"));
        assert_eq!(empty.session_agent(&SessionKey::new("nobody")), None);
    }

    /// Clear drops the `SessionStart` that said a chat's folder: the chat keeps it all the same,
    /// so what is named after the folder (the window's title) stays, and relative paths resolve.
    #[test]
    fn sessions_keep_their_folder_through_a_clear_and_into_shards() {
        let start = |cwd: Option<&str>| EventKind::SessionStart {
            cwd: cwd.map(str::to_string),
            label: "Claude Code".into(),
            transcript_path: None,
            provider: Some(Provider::ClaudeCode),
            backend: None,
        };
        let prompt = || EventKind::UserPrompt { text: "hi".into() };
        let key = SessionKey::new("x");
        let folder = |m: &Model| m.sessions()[&key].cwd.clone();
        let mut m = Model::new(100);
        m.push(ev(1, "x", start(Some("/work/shop"))));
        m.clear();
        assert!(m.sessions().is_empty());
        m.push(ev(2, "x", prompt()));
        assert_eq!(folder(&m).as_deref(), Some("/work/shop"));
        // Through two clears in a row, and in a replay of what came after.
        m.clear();
        m.clear();
        m.push(ev(3, "x", prompt()));
        assert_eq!(folder(&m).as_deref(), Some("/work/shop"));
        let replay = m.replay_until(m.last_seq());
        assert_eq!(folder(&replay).as_deref(), Some("/work/shop"));

        // A shard takes it, whether or not it has an event of the chat yet.
        let mut empty = Model::new(100);
        empty.adopt_agent(&m, &key);
        empty.push(ev(4, "x", prompt()));
        assert_eq!(folder(&empty).as_deref(), Some("/work/shop"));
        let mut shard = Model::new(100);
        shard.push(ev(4, "x", prompt()));
        assert_eq!(folder(&shard), None);
        shard.adopt_agent(&m, &key);
        assert_eq!(folder(&shard).as_deref(), Some("/work/shop"));
        // Its own folder is kept, and a later start that says one wins.
        let mut own = Model::new(100);
        own.push(ev(4, "x", start(Some("/work/own"))));
        own.adopt_agent(&m, &key);
        assert_eq!(folder(&own).as_deref(), Some("/work/own"));
        m.push(ev(5, "x", start(None)));
        assert_eq!(folder(&m).as_deref(), Some("/work/shop"));
        m.push(ev(6, "x", start(Some("/work/moved"))));
        assert_eq!(folder(&m).as_deref(), Some("/work/moved"));
    }

    #[test]
    fn priced_cost_leaves_out_chats_on_another_backend() {
        let usage = |cost_usd| EventKind::Usage {
            model: None,
            input_tokens: 1,
            output_tokens: 1,
            cache_read_tokens: 0,
            cost_usd,
        };
        let mut m = Model::new(100);
        m.push(ev(
            1,
            "ds",
            EventKind::SessionStart {
                cwd: None,
                label: "Claude Code".into(),
                transcript_path: None,
                provider: Some(Provider::ClaudeCode),
                backend: Some("DeepSeek".into()),
            },
        ));
        m.push(ev(2, "a", usage(0.25)));
        m.push(ev(3, "ds", usage(2.0)));
        m.push(ev(4, "ds", usage(1.0)));
        let all = m.priced_cost_between(0, u64::MAX, None).unwrap();
        assert!((all - 0.25).abs() < 1e-9);
        let ds = SessionKey::new("ds");
        assert_eq!(m.priced_cost_between(0, u64::MAX, Some(&ds)), None);
        assert_eq!(m.priced_cost_between(3, 4, None), None);
        let a = m.priced_cost_between(0, 2, Some(&SessionKey::new("a")));
        assert!(a.is_some_and(|c| (c - 0.25).abs() < 1e-9));
    }

    #[test]
    fn tool_calls_get_their_kind_once() {
        let mut m = Model::new(100);
        for (i, tool) in ["Bash", "Edit", "mcp__github__x", "Frobnicate"]
            .iter()
            .enumerate()
        {
            m.push(ev(
                10 + i as u64,
                "s",
                EventKind::ToolStart {
                    id: format!("t{i}"),
                    tool: (*tool).into(),
                    summary: String::new(),
                    input: json!({}),
                },
            ));
        }
        let kinds: Vec<ToolKind> = m.tool_calls().iter().map(|t| t.kind).collect();
        assert_eq!(
            kinds,
            [
                ToolKind::Shell,
                ToolKind::Edit,
                ToolKind::Mcp,
                ToolKind::Other
            ]
        );
    }

    fn write(path: &str, content: &str) -> EventKind {
        EventKind::FileWrite {
            path: path.into(),
            content: content.into(),
            language: "rust".into(),
            preview_root: None,
        }
    }

    fn edit(path: &str, old: &str, new: &str, all: bool) -> EventKind {
        EventKind::FileEdit {
            path: path.into(),
            edits: vec![TextEdit {
                old: old.into(),
                new: new.into(),
                replace_all: all,
            }],
            language: "rust".into(),
        }
    }

    fn tool_start(id: &str) -> EventKind {
        EventKind::ToolStart {
            id: id.into(),
            tool: "Bash".into(),
            summary: "ls".into(),
            input: json!({"command":"ls"}),
        }
    }

    fn tool_end(id: &str, ok: bool) -> EventKind {
        EventKind::ToolEnd {
            id: id.into(),
            tool: "Bash".into(),
            ok,
            output_preview: "out".into(),
            duration_ms: Some(5),
            detail: None,
        }
    }

    fn add_box(id: &str) -> SceneOp {
        SceneOp::Add(AddSpec {
            id: id.into(),
            shape: Shape::Box {
                size: [1.0, 1.0, 1.0],
            },
            position: None,
            rotation: None,
            scale: None,
            tag: None,
            style: Style::default(),
        })
    }

    #[test]
    fn seq_and_capacity() {
        let mut m = Model::new(3);
        assert_eq!((m.first_seq(), m.last_seq()), (0, 0));
        for k in 0..5 {
            let s = m.push(ev(k, "s", EventKind::UserPrompt { text: "p".into() }));
            assert_eq!(s, k + 1);
        }
        assert_eq!(m.events().len(), 3);
        assert_eq!((m.first_seq(), m.last_seq()), (3, 5));
        m.clear();
        assert!(m.events().is_empty());
        assert_eq!(m.push(ev(9, "s", EventKind::Reset)), 6);
    }

    #[test]
    fn session_transcript_path_and_title() {
        let mut m = Model::default();
        m.push(ev(
            1,
            "s",
            EventKind::SessionStart {
                cwd: Some("/w".into()),
                label: "Claude Code".into(),
                transcript_path: Some("/home/u/.claude/projects/w/s.jsonl".into()),
                provider: None,
                backend: None,
            },
        ));
        // A later SessionStart without a path keeps the known one.
        m.push(ev(
            2,
            "s",
            EventKind::SessionStart {
                cwd: None,
                label: "Claude Code".into(),
                transcript_path: None,
                provider: None,
                backend: None,
            },
        ));
        let key = SessionKey::new("s");
        assert_eq!(
            m.sessions()[&key].transcript_path.as_deref(),
            Some("/home/u/.claude/projects/w/s.jsonl")
        );
        assert_eq!(m.sessions()[&key].title, None);
        assert!(m.set_session_title(&key, Some("  Fix the parser  ")));
        assert_eq!(m.sessions()[&key].title.as_deref(), Some("Fix the parser"));
        let long = "x".repeat(MAX_SESSION_TITLE_CHARS + 50);
        assert!(m.set_session_title(&key, Some(&long)));
        assert_eq!(
            m.sessions()[&key].title.as_ref().map(|t| t.chars().count()),
            Some(MAX_SESSION_TITLE_CHARS)
        );
        assert!(m.set_session_title(&key, Some("   ")));
        assert_eq!(m.sessions()[&key].title, None);
        assert!(!m.set_session_title(&SessionKey::new("nope"), Some("x")));
    }

    #[test]
    fn sessions_and_agents() {
        let mut m = Model::default();
        m.push(ev(
            10,
            "s",
            EventKind::SessionStart {
                cwd: Some("/w".into()),
                label: "Claude Code".into(),
                transcript_path: None,
                provider: None,
                backend: None,
            },
        ));
        m.push(ev(
            11,
            "s",
            EventKind::SubagentStart {
                agent_id: "a".into(),
                agent_type: Some("Explore".into()),
            },
        ));
        let mut e = ev(12, "s", tool_start("t1"));
        e.agent = Some("a".into());
        m.push(e);
        m.push(ev(13, "s", tool_end("t1", false)));
        m.push(ev(
            14,
            "s",
            EventKind::SubagentStop {
                agent_id: "a".into(),
            },
        ));
        m.push(ev(15, "s", EventKind::SessionEnd { reason: None }));
        let s = &m.sessions()[&SessionKey::new("s")];
        assert_eq!(s.cwd.as_deref(), Some("/w"));
        assert_eq!((s.started_ms, s.last_ms), (10, 15));
        assert!(s.ended);
        assert_eq!((s.tool_count, s.error_count), (1, 1));
        assert_eq!(s.agents.len(), 1);
        assert_eq!(s.agents[0].tool_count, 1);
        assert_eq!(s.agents[0].ended_ms, Some(14));
        assert_eq!(s.agents[0].agent_type.as_deref(), Some("Explore"));

        // A session is created implicitly by any event.
        m.push(Event::new(
            20,
            Origin::Proxy,
            SessionKey::new("proxy:x"),
            EventKind::Status {
                text: "x".into(),
                level: Level::Info,
            },
        ));
        assert_eq!(m.sessions()[&SessionKey::new("proxy:x")].label, "proxy");
        assert_eq!(m.active_session().map(|s| s.key.as_str()), Some("proxy:x"));
    }

    #[test]
    fn session_eviction_prefers_ended() {
        let mut m = Model::default();
        for k in 0..(MAX_SESSIONS as u64 + 10) {
            let key = format!("s{k}");
            m.push(ev(k, &key, EventKind::UserPrompt { text: "x".into() }));
            if k == 30 {
                m.push(ev(k, &key, EventKind::SessionEnd { reason: None }));
            }
        }
        assert_eq!(m.sessions().len(), MAX_SESSIONS);
        assert!(!m.sessions().contains_key(&SessionKey::new("s30")));
        assert!(m.sessions().contains_key(&SessionKey::new("s73")));
    }

    #[test]
    fn tool_calls_correlate_and_bound() {
        let mut m = Model::default();
        m.push(ev(1, "s", tool_start("a")));
        assert_eq!(m.tool("a").and_then(|t| t.ok), None);
        m.push(ev(9, "s", tool_end("a", true)));
        let t = m.tool("a").unwrap();
        assert_eq!(
            (t.ok, t.ended_ms, t.duration_ms),
            (Some(true), Some(9), Some(5))
        );
        assert_eq!(t.output_preview, "out");
        // Unknown end creates the call.
        m.push(ev(20, "s", tool_end("zz", false)));
        let t = m.tool("zz").unwrap();
        assert_eq!((t.ok, t.started_ms), (Some(false), 15));
        for k in 0..(MAX_TOOL_CALLS + 50) {
            m.push(ev(30, "s", tool_start(&format!("t{k}"))));
        }
        assert_eq!(m.tool_calls().len(), MAX_TOOL_CALLS);
    }

    #[test]
    fn file_write_diff() {
        let mut m = Model::default();
        m.push(ev(1, "s", write("src\\main.rs", "a\nb\nc\n")));
        let f = &m.files()["src/main.rs"];
        assert_eq!(f.path, "src\\main.rs");
        assert_eq!((f.added, f.removed, f.revision, f.writes), (3, 0, 1, 1));
        assert_eq!(f.changed_lines, Some((1, 3)));
        assert!(f.content_complete);

        let seq = m.push(ev(2, "s", write("src/main.rs", "a\nB\nc\nd\n")));
        let f = &m.files()["src/main.rs"];
        assert_eq!((f.added, f.removed, f.revision), (2, 1, 2));
        assert_eq!(f.changed_lines, Some((2, 4)));
        assert_eq!(f.last_change_seq, seq);
        assert!(
            f.last_diff
                .iter()
                .any(|d| d.kind == DiffKind::Removed && d.text == "b")
        );
        assert!(
            f.last_diff
                .iter()
                .any(|d| d.kind == DiffKind::Added && d.text == "B" && d.line_no == 2)
        );
        assert!(
            f.last_diff
                .iter()
                .any(|d| d.kind == DiffKind::Context && d.text == "a")
        );

        // Identical content (with CRLF) is a confirmation: nothing changes.
        m.push(ev(3, "s", write("src/main.rs", "a\r\nB\r\nc\r\nd\r\n")));
        let f = &m.files()["src/main.rs"];
        assert_eq!((f.revision, f.last_change_seq), (2, seq));

        // Pure deletion points at the line where content was removed.
        m.push(ev(4, "s", write("src/main.rs", "a\nB\n")));
        let f = &m.files()["src/main.rs"];
        assert_eq!((f.added, f.removed), (0, 2));
        assert_eq!(f.changed_lines, Some((2, 2)));
        assert_eq!(m.focus_file().map(|f| f.path.as_str()), Some("src/main.rs"));
    }

    #[test]
    fn file_content_is_capped() {
        let mut m = Model::default();
        let big = "é".repeat(MAX_FILE_BYTES);
        m.push(ev(1, "s", write("big.txt", &big)));
        let f = &m.files()["big.txt"];
        assert!(f.content.len() <= MAX_FILE_BYTES);
        assert!(!f.content_complete);
        assert!(f.last_diff.len() <= MAX_DIFF_LINES);
    }

    #[test]
    fn file_edits() {
        let mut m = Model::default();
        m.push(ev(1, "s", write("a.rs", "x\nfoo\ny\nfoo\n")));
        m.push(ev(2, "s", edit("a.rs", "foo", "bar", false)));
        let f = &m.files()["a.rs"];
        assert_eq!(f.content, "x\nbar\ny\nfoo\n");
        assert_eq!((f.edits, f.added, f.removed), (1, 1, 1));
        assert_eq!(f.changed_lines, Some((2, 2)));
        m.push(ev(3, "s", edit("a.rs", "\r\n", "\n", false)));
        // Old text not found in a file known in full: the edit cannot apply (the tool fails, or
        // the file changed outside Claude), so the known content is kept as is.
        let before = m.files()["a.rs"].clone();
        m.push(ev(4, "s", edit("a.rs", "missing", "new1\nnew2", false)));
        assert_eq!(m.files()["a.rs"], before);
        // Snippet mode for a file never seen in full ...
        m.push(ev(4, "s", edit("d.rs", "old", "new1\nnew2", false)));
        let f = &m.files()["d.rs"];
        assert!(!f.content_complete);
        assert_eq!(f.content, "new1\nnew2");
        // ... until the full content arrives and the snippet region is located.
        m.push(ev(5, "s", write("d.rs", "x\nbar\nnew1\nnew2\nfoo\n")));
        let f = &m.files()["d.rs"];
        assert!(f.content_complete);
        assert_eq!(f.changed_lines, Some((3, 4)));
        assert_eq!(f.added, 2);

        let mut m = Model::default();
        m.push(ev(1, "s", write("b.rs", "foo foo\nfoo\n")));
        m.push(ev(2, "s", edit("b.rs", "foo", "bar", true)));
        assert_eq!(m.files()["b.rs"].content, "bar bar\nbar\n");

        // Edit of an unknown file.
        m.push(ev(3, "s", edit("c.rs", "old", "new", false)));
        let f = &m.files()["c.rs"];
        assert_eq!(f.content, "new");
        assert!(!f.content_complete);
        assert_eq!((f.added, f.removed), (1, 1));

        // MultiEdit: all edits applied in order.
        m.push(ev(
            4,
            "s",
            EventKind::FileEdit {
                path: "b.rs".into(),
                edits: vec![
                    TextEdit {
                        old: "bar bar".into(),
                        new: "one".into(),
                        replace_all: false,
                    },
                    TextEdit {
                        old: "one".into(),
                        new: "two".into(),
                        replace_all: false,
                    },
                ],
                language: "rust".into(),
            },
        ));
        assert_eq!(m.files()["b.rs"].content, "two\nbar\n");
    }

    #[test]
    fn file_eviction() {
        let mut m = Model::default();
        for k in 0..(MAX_FILES + 20) {
            m.push(ev(k as u64, "s", write(&format!("f{k}.rs"), "x")));
        }
        assert_eq!(m.files().len(), MAX_FILES);
        assert!(!m.files().contains_key("f0.rs"));
        assert!(m.files().contains_key(&format!("f{}.rs", MAX_FILES + 19)));
        assert_eq!(
            m.files_by_recency()[0].path,
            format!("f{}.rs", MAX_FILES + 19)
        );
    }

    #[test]
    fn terminal() {
        let mut m = Model::default();
        m.push(ev(
            1,
            "s",
            EventKind::Command {
                id: "c".into(),
                command: "ls".into(),
                description: None,
            },
        ));
        m.push(ev(
            2,
            "s",
            EventKind::CommandOutput {
                id: "c".into(),
                stdout: "a".into(),
                stderr: String::new(),
                exit_code: Some(0),
                interrupted: false,
            },
        ));
        let t = &m.terminal()[0];
        assert_eq!(
            (t.stdout.as_str(), t.exit_code, t.ended_ms),
            ("a", Some(0), Some(2))
        );
        m.push(ev(
            3,
            "s",
            EventKind::CommandOutput {
                id: "unknown".into(),
                stdout: "x".repeat(MAX_TERMINAL_OUTPUT_BYTES + 10),
                stderr: String::new(),
                exit_code: None,
                interrupted: true,
            },
        ));
        assert_eq!(m.terminal().len(), 2);
        assert_eq!(m.terminal()[1].stdout.len(), MAX_TERMINAL_OUTPUT_BYTES);
        for k in 0..(MAX_TERMINAL_ENTRIES + 5) {
            m.push(ev(
                4,
                "s",
                EventKind::Command {
                    id: format!("k{k}"),
                    command: "x".into(),
                    description: None,
                },
            ));
        }
        assert_eq!(m.terminal().len(), MAX_TERMINAL_ENTRIES);
    }

    #[test]
    fn transcript() {
        let mut m = Model::default();
        m.push(ev(1, "s", EventKind::UserPrompt { text: "hi".into() }));
        let at = |mid: Option<&str>, text: &str, final_: bool| EventKind::AssistantText {
            message_id: mid.map(str::to_string),
            text: text.into(),
            final_,
        };
        m.push(ev(2, "s", at(Some("m1"), "Hello\n", false)));
        m.push(ev(3, "s", at(Some("m1"), "world", true)));
        m.push(ev(4, "s", at(Some("m1"), "again", false)));
        m.push(ev(5, "s", at(None, "stop text", true)));
        let t = m.transcript();
        assert_eq!(t.len(), 4);
        assert_eq!(t[0].speaker, Speaker::User);
        assert_eq!(t[1].text, "Hello\nworld");
        assert!(t[1].complete);
        assert_eq!(t[2].text, "again");
        assert!(!t[2].complete);
        assert_eq!(t[3].text, "stop text");
        for _ in 0..(MAX_TRANSCRIPT_ENTRIES + 3) {
            m.push(ev(6, "s", EventKind::UserPrompt { text: "x".into() }));
        }
        assert_eq!(m.transcript().len(), MAX_TRANSCRIPT_ENTRIES);
    }

    #[test]
    fn scene_status_usage_preview_reset() {
        let mut m = Model::default();
        m.push(ev(
            1,
            "s",
            EventKind::Scene {
                ops: vec![add_box("a"), add_box("b")],
            },
        ));
        assert_eq!(m.scene().len(), 2);
        assert_eq!(m.last_scene_summary().map(|s| s.added), Some(2));
        m.push(ev(
            2,
            "s",
            EventKind::Status {
                text: "busy".into(),
                level: Level::Warning,
            },
        ));
        assert_eq!(m.status().map(|s| s.level), Some(Level::Warning));
        for _ in 0..2 {
            m.push(ev(
                3,
                "s",
                EventKind::Usage {
                    model: Some("m".into()),
                    input_tokens: 10,
                    output_tokens: 5,
                    cache_read_tokens: 1,
                    cost_usd: 0.5,
                },
            ));
        }
        let u = m.usage();
        assert_eq!(
            (
                u.requests,
                u.input_tokens,
                u.output_tokens,
                u.cache_read_tokens
            ),
            (2, 20, 10, 2)
        );
        assert!((u.cost_usd - 1.0).abs() < 1e-9);
        let pu = |open: bool| EventKind::PreviewUpdate {
            root: "/r".into(),
            entry: Some("index.html".into()),
            open,
        };
        m.push(ev(4, "s", pu(true)));
        m.push(ev(5, "s", pu(false)));
        assert_eq!(
            m.preview().map(|p| (p.generation, p.open_requested)),
            Some((2, true))
        );
        assert!(m.take_open_request().is_some());
        assert!(m.take_open_request().is_none());

        let rev = m.scene().revision();
        let n_events = m.events().len();
        m.push(ev(6, "s", EventKind::Reset));
        assert!(m.sessions().is_empty());
        assert!(m.scene().is_empty());
        assert!(m.scene().revision() > rev);
        assert!(m.status().is_none() && m.preview().is_none());
        assert_eq!(m.usage().requests, 0);
        assert_eq!(m.events().len(), n_events + 1);
    }

    #[test]
    fn histogram() {
        let mut m = Model::default();
        for ts in [100, 150, 199, 200, 900, 1000, 1001, 5] {
            m.push(ev(ts, "s", EventKind::Reset));
        }
        let h = m.activity_histogram(10, 1000, 1000);
        assert_eq!(h.len(), 10);
        assert_eq!(h.iter().sum::<u32>(), 7);
        assert_eq!(h[1], 3);
        assert_eq!(h[9], 2);
        assert!(m.activity_histogram(0, 1000, 1000).is_empty());
        assert_eq!(m.activity_histogram(4, 0, 1000), vec![0; 4]);
        assert_eq!(m.activity_histogram(4, 10_000, 1000).iter().sum::<u32>(), 7);
    }

    /// A rich event stream exercising every derived structure.
    fn script() -> Vec<Event> {
        let mut v = vec![
            ev(
                1,
                "s",
                EventKind::SessionStart {
                    cwd: Some("/w".into()),
                    label: "Claude Code".into(),
                    transcript_path: None,
                    provider: None,
                    backend: None,
                },
            ),
            ev(
                2,
                "s",
                EventKind::UserPrompt {
                    text: "build".into(),
                },
            ),
            ev(3, "s", tool_start("t1")),
            ev(4, "s", write("a.rs", "fn a() {}\n")),
            ev(5, "s", tool_end("t1", true)),
            ev(6, "s", edit("a.rs", "a()", "b()", false)),
            ev(
                7,
                "s",
                EventKind::Command {
                    id: "c".into(),
                    command: "cargo test".into(),
                    description: None,
                },
            ),
            ev(
                8,
                "s",
                EventKind::CommandOutput {
                    id: "c".into(),
                    stdout: "ok".into(),
                    stderr: String::new(),
                    exit_code: Some(0),
                    interrupted: false,
                },
            ),
            ev(
                9,
                "s",
                EventKind::Scene {
                    ops: vec![add_box("x")],
                },
            ),
            ev(
                10,
                "s",
                EventKind::AssistantText {
                    message_id: Some("m".into()),
                    text: "done".into(),
                    final_: true,
                },
            ),
            ev(
                11,
                "s",
                EventKind::PreviewUpdate {
                    root: "/p".into(),
                    entry: None,
                    open: true,
                },
            ),
            ev(
                12,
                "s",
                EventKind::Usage {
                    model: None,
                    input_tokens: 1,
                    output_tokens: 2,
                    cache_read_tokens: 3,
                    cost_usd: 0.1,
                },
            ),
        ];
        v.push(ev(13, "s2", EventKind::SessionEnd { reason: None }));
        v
    }

    fn assert_same_state(a: &Model, b: &Model) {
        assert_eq!(a.sessions(), b.sessions());
        assert_eq!(a.tool_calls(), b.tool_calls());
        assert_eq!(a.files(), b.files());
        assert_eq!(a.terminal(), b.terminal());
        assert_eq!(a.transcript(), b.transcript());
        assert_eq!(a.scene().objects(), b.scene().objects());
        assert_eq!(a.last_scene_summary(), b.last_scene_summary());
        assert_eq!(a.usage(), b.usage());
        assert_eq!(a.status(), b.status());
        assert_eq!(a.preview(), b.preview());
        assert_eq!(a.events(), b.events());
        assert_eq!(a.turns(), b.turns());
        assert_eq!(a.plans, b.plans);
        assert_eq!(a.usage_series(), b.usage_series());
    }

    #[test]
    fn replay_reproduces_state_and_seqs() {
        let mut m = Model::default();
        for e in script() {
            m.push(e);
        }
        let r = m.replay_until(m.last_seq());
        assert_same_state(&m, &r);
        assert_eq!(r.last_seq(), m.last_seq());

        // Partial replay keeps the original sequence numbers.
        let r = m.replay_until(4);
        assert_eq!(
            r.events().iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );
        assert_eq!(r.files()["a.rs"].content, "fn a() {}\n");
        assert_eq!(r.files()["a.rs"].last_change_seq, 4);
        assert!(r.tool("t1").is_some_and(|t| t.ok.is_none()));

        // Replay after eviction keeps the newest seqs and pushes continue from there.
        let mut small = Model::new(5);
        for e in script() {
            small.push(e);
        }
        let mut r = small.replay_until(u64::MAX);
        assert_eq!(r.first_seq(), small.first_seq());
        assert_eq!(r.push(ev(99, "s", EventKind::Reset)), small.last_seq() + 1);
    }

    #[test]
    fn replay_advance_matches_replay_until() {
        let mut m = Model::default();
        for e in script() {
            m.push(e);
        }
        let mut base = m.replay_until(2);
        for seq in [2, 3, 4, 6, 9, 12, m.last_seq(), u64::MAX] {
            assert!(m.replay_advance(&mut base, seq), "advance to {seq}");
            assert_same_state(&base, &m.replay_until(seq));
        }
        // Diffs computed at the end of a replay equal the live ones.
        assert_eq!(base.files(), m.files());

        // Backwards, foreign or stale bases are refused and left untouched.
        let mut back = m.replay_until(6);
        assert!(!m.replay_advance(&mut back, 3));
        assert_eq!(back.last_seq(), 6);
        let other = Model::default();
        assert!(!other.replay_advance(&mut back, 9));
        let mut live = Model::default();
        assert!(
            !m.replay_advance(&mut live, 9),
            "a live model is not a replay"
        );
        let mut stale = m.replay_until(6);
        m.clear();
        assert!(!m.replay_advance(&mut stale, 9));

        // Events the base needs were evicted: refused.
        let mut small = Model::new(4);
        for e in script() {
            small.push(e);
        }
        let mut early = Model::new(4);
        early.replay = Some(ReplayState {
            source: small.log_id,
            pending_diffs: HashMap::new(),
        });
        early.push_with_seq(Event {
            seq: 2,
            ..ev(2, "s", EventKind::UserPrompt { text: "x".into() })
        });
        assert!(!small.replay_advance(&mut early, u64::MAX));
    }

    #[test]
    fn replay_advance_keeps_retired_sessions_out_like_replay_until() {
        let mut m = Model::default();
        m.push(ev(1, "a", EventKind::UserPrompt { text: "hi".into() }));
        let mut base = m.replay_until(m.last_seq());
        m.push(ev(2, "b", EventKind::UserPrompt { text: "yo".into() }));
        assert!(m.retire_session(&SessionKey::new("b")));
        assert!(m.replay_advance(&mut base, m.last_seq()));
        let rebuilt = m.replay_until(m.last_seq());
        assert!(base.is_retired(&SessionKey::new("b")));
        assert_eq!(
            base.is_retired(&SessionKey::new("b")),
            rebuilt.is_retired(&SessionKey::new("b"))
        );
        assert!(!base.is_retired(&SessionKey::new("a")));
    }

    #[test]
    fn replay_defers_diffs_to_the_last_change() {
        let mut m = Model::default();
        m.push(ev(1, "s", write("a.rs", "a\nb\nc\n")));
        m.push(ev(2, "s", write("a.rs", "a\nB\nc\n")));
        m.push(ev(3, "s", edit("a.rs", "c", "C", false)));
        m.push(ev(4, "s", write("b.rs", "x\n")));
        m.push(ev(5, "s", write("b.rs", "y\n")));
        let r = m.replay_until(3);
        let f = &r.files()["a.rs"];
        assert_eq!(f.content, "a\nB\nC\n");
        assert_eq!((f.added, f.removed), (1, 1));
        assert_eq!(f.changed_lines, Some((3, 3)));
        assert!(
            r.replay
                .as_ref()
                .is_some_and(|s| s.pending_diffs.is_empty())
        );
        // Pushing into a replay model keeps its diffs complete too.
        let mut r = m.replay_until(4);
        r.push(ev(9, "s", write("b.rs", "z\n")));
        assert_eq!(r.files()["b.rs"].removed, 1);
        assert_eq!(m.replay_until(u64::MAX).files(), m.files());
    }

    #[test]
    fn event_log_is_byte_bounded() {
        let mut m = Model::default();
        let chunk = "x".repeat(1024 * 1024);
        for k in 0..200 {
            m.push(ev(k, "s", write(&format!("f{k}.txt"), &chunk)));
            assert!(m.retained_bytes() <= MAX_RETAINED_EVENT_BYTES);
        }
        assert!(m.events().len() < 200);
        assert!(m.events().len() >= MAX_RETAINED_EVENT_BYTES / (2 * 1024 * 1024));
        // Derived file state is bounded too, and the newest file is always kept.
        let file_bytes: usize = m.files().values().map(|f| f.content.len()).sum();
        assert!(file_bytes <= MAX_RETAINED_FILE_BYTES);
        assert!(m.files().contains_key("f199.txt"));
        // The counter matches the retained events.
        let recount: usize = m.events().iter().map(event_weight).sum();
        assert_eq!(recount, m.retained_bytes());
        m.clear();
        assert_eq!(m.retained_bytes(), 0);
    }

    #[test]
    fn smaller_limits_bound_a_model_and_its_replays() {
        const MIB: usize = 1024 * 1024;
        const { assert!(8 * MIB < MAX_RETAINED_EVENT_BYTES && 4 * MIB < MAX_RETAINED_FILE_BYTES) };
        let mut m = Model::with_limits(2_000, 8 * MIB, 4 * MIB);
        assert_eq!(m.byte_limits(), (8 * MIB, 4 * MIB));
        let chunk = "y".repeat(MIB);
        for k in 0..64 {
            m.push(ev(k, "s", write(&format!("g{k}.txt"), &chunk)));
            assert!(m.retained_bytes() <= 8 * MIB);
            let file_bytes: usize = m.files().values().map(|f| f.content.len()).sum();
            assert!(file_bytes <= 4 * MIB + 1, "{file_bytes}");
        }
        assert!(m.files().contains_key("g63.txt"));
        // Replays and a clear keep the limits; limits above the defaults are cut to them.
        assert_eq!(m.replay_until(m.last_seq()).byte_limits(), m.byte_limits());
        m.clear();
        assert_eq!(m.byte_limits(), (8 * MIB, 4 * MIB));
        let big = Model::with_limits(10, usize::MAX, 0);
        assert_eq!(big.byte_limits(), (MAX_RETAINED_EVENT_BYTES, 1));
    }

    #[test]
    fn smaller_limits_bound_transcript_and_terminal_text_too() {
        const MIB: usize = 1024 * 1024;
        assert_eq!(
            Model::default().text_limits(),
            (MAX_TRANSCRIPT_TOTAL_BYTES, MAX_TERMINAL_TOTAL_BYTES)
        );
        // A quarter of the event log: a quarter of the text.
        let quarter = (MAX_TRANSCRIPT_TOTAL_BYTES / 4, MAX_TERMINAL_TOTAL_BYTES / 4);
        let mut m = Model::with_limits(2_000, MAX_RETAINED_EVENT_BYTES / 4, 4 * MIB);
        assert_eq!(m.text_limits(), quarter);
        assert_eq!(text_limits_for(MAX_RETAINED_EVENT_BYTES / 4), quarter);
        let text = "p".repeat(MAX_TRANSCRIPT_TEXT_BYTES);
        for k in 0..100u64 {
            m.push(ev(k, "s", EventKind::UserPrompt { text: text.clone() }));
            m.push(ev(
                k,
                "s",
                EventKind::CommandOutput {
                    id: format!("c{k}"),
                    stdout: "o".repeat(MAX_TERMINAL_OUTPUT_BYTES),
                    stderr: String::new(),
                    exit_code: None,
                    interrupted: false,
                },
            ));
            let transcript: usize = m.transcript().iter().map(|t| t.text.len()).sum();
            let terminal: usize = m
                .terminal()
                .iter()
                .map(|t| t.command.len() + t.stdout.len() + t.stderr.len())
                .sum();
            assert!(transcript <= quarter.0 && terminal <= quarter.1);
            assert_eq!(m.derived_text_bytes(), transcript + terminal, "counted");
        }
        assert!(
            m.derived_text_bytes() > (quarter.0 + quarter.1) * 3 / 4,
            "filled up to the limits"
        );
        // Replays and a clear keep them; a tiny model still keeps one whole entry.
        assert_eq!(m.replay_until(m.last_seq()).text_limits(), m.text_limits());
        m.clear();
        assert_eq!(m.derived_text_bytes(), 0);
        assert_eq!(m.text_limits(), quarter);
        let tiny = Model::with_limits(10, 1, 1).text_limits();
        assert!(tiny.0 >= MAX_TRANSCRIPT_TEXT_BYTES && tiny.1 >= 2 * MAX_TERMINAL_OUTPUT_BYTES);
        assert_eq!(text_limits_for(1), tiny);
    }

    #[test]
    fn payload_limit_adds_up_the_byte_caps() {
        assert_eq!(
            payload_limit(MAX_RETAINED_EVENT_BYTES, MAX_RETAINED_FILE_BYTES),
            MAX_RETAINED_EVENT_BYTES
                + MAX_RETAINED_FILE_BYTES
                + MAX_TRANSCRIPT_TOTAL_BYTES
                + MAX_TERMINAL_TOTAL_BYTES
        );
        // Limits above the defaults are cut to them, as `with_limits` does.
        assert_eq!(
            payload_limit(usize::MAX, usize::MAX),
            payload_limit(MAX_RETAINED_EVENT_BYTES, MAX_RETAINED_FILE_BYTES)
        );
        let (t, c) = Model::with_limits(10, 1024 * 1024, 1).text_limits();
        assert_eq!(payload_limit(1024 * 1024, 1), 1024 * 1024 + 1 + t + c);
    }

    #[test]
    fn a_write_is_shared_not_copied_by_every_model_that_keeps_it() {
        let content = "z".repeat(64 * 1024);
        let e = ev(1, "s", write("big.txt", &content));
        let mut global = Model::default();
        let mut shard = Model::with_limits(100, 1024 * 1024, 1024 * 1024);
        global.push(e.clone());
        shard.push(e.clone());
        let held = |m: &Model| match &m.events().back().expect("event").kind {
            EventKind::FileWrite { content, .. } => content.clone(),
            _ => unreachable!(),
        };
        let (g, s) = (held(&global), held(&shard));
        assert!(g.shares_with(&s), "one copy of the content for both logs");
        // Replays and copies (a clear's undo) share it too.
        let r = global.replay_until(global.last_seq());
        assert!(held(&r).shares_with(&g));
        assert!(held(&global.clone()).shares_with(&g));
        // Content the model has to change (CRLF, too long) gets a copy of its own.
        let crlf = ev(2, "s", write("crlf.txt", "a\r\nb\r\n"));
        let mut m = Model::default();
        m.push(crlf.clone());
        let EventKind::FileWrite { content: sent, .. } = &crlf.kind else {
            unreachable!()
        };
        assert!(!held(&m).shares_with(sent));
        assert_eq!(held(&m), "a\nb\n");
    }

    #[test]
    fn run_state_among_some_sessions_and_continued_numbers() {
        let mut m = Model::default();
        m.push(ev(1_000, "a", tool_start("t1")));
        m.push(ev(
            2_000,
            "b",
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Allow Bash?".into(),
            },
        ));
        let now = 3_000;
        // Every session: the one waiting on the user wins.
        let (all, urgent) = m.global_run_state(None, now);
        assert_eq!(
            (all.session.as_str(), all.kind, urgent),
            ("b", RunKind::NeedsYou, 1)
        );
        // Without "b", "a" works and nothing is urgent.
        let (v, urgent) = m
            .run_state_among(&|k| k.as_str() != "b", now)
            .expect("a counts");
        assert_eq!(
            (v.session.as_str(), v.kind, urgent),
            ("a", RunKind::Working, 0)
        );
        assert!(m.run_state_among(&|_| false, now).is_none());
        // A model taking another's place numbers its events after the other's.
        let mut fresh = Model::default();
        fresh.continue_after(m.last_seq());
        assert_eq!(
            fresh.push(ev(4_000, "a", tool_end("t1", true))),
            m.last_seq() + 1
        );
        fresh.continue_after(1);
        assert_eq!(
            fresh.push(ev(5_000, "a", tool_start("t2"))),
            m.last_seq() + 2
        );
    }

    #[test]
    fn oversized_writes_are_clipped_in_the_log() {
        let mut m = Model::default();
        let big = "é".repeat(MAX_FILE_BYTES); // 2 bytes per char: twice the limit.
        m.push(ev(1, "s", write("big.txt", &big)));
        match &m.events()[0].kind {
            EventKind::FileWrite { content, .. } => {
                assert!(content.len() > MAX_FILE_BYTES && content.len() <= MAX_FILE_BYTES + 4);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(!m.files()["big.txt"].content_complete);
        let r = m.replay_until(u64::MAX);
        assert_eq!(r.files()["big.txt"], m.files()["big.txt"]);

        // CRLF content that only fits after normalisation stays complete, live and replayed.
        let mut m = Model::default();
        let crlf = "ab\r\n".repeat(MAX_FILE_BYTES / 3);
        m.push(ev(1, "s", write("w.txt", &crlf)));
        assert!(m.files()["w.txt"].content_complete);
        assert!(m.replay_until(u64::MAX).files()["w.txt"].content_complete);
    }

    #[test]
    fn replace_all_blowup_is_refused_before_allocating() {
        let mut m = Model::default();
        let lines = "\n".repeat(1_000_000);
        m.push(ev(1, "s", write("n.txt", &lines)));
        let before = m.files()["n.txt"].clone();
        m.push(ev(2, "s", edit("n.txt", "\n", &"y".repeat(4096), true)));
        assert_eq!(m.files()["n.txt"], before, "oversized result: edit ignored");
        // A reasonable replace_all still applies.
        m.push(ev(3, "s", write("s.txt", "a a a")));
        m.push(ev(4, "s", edit("s.txt", "a", "bb", true)));
        assert_eq!(m.files()["s.txt"].content, "bb bb bb");
        assert!(
            apply_edits(
                "",
                &[TextEdit {
                    old: String::new(),
                    new: "y".repeat(MAX_EDIT_RESULT_BYTES + 1),
                    replace_all: false,
                }]
            )
            .is_none()
        );
    }

    #[test]
    fn tool_input_is_bounded_in_derived_state() {
        let mut m = Model::default();
        let big = json!({"file_path":"a.rs","content":"z".repeat(60 * 1024)});
        m.push(ev(
            1,
            "s",
            EventKind::ToolStart {
                id: "w".into(),
                tool: "Write".into(),
                summary: "a.rs".into(),
                input: big.clone(),
            },
        ));
        let t = m.tool("w").unwrap();
        assert!(serde_json::to_string(&t.input).unwrap().len() <= MAX_TOOL_INPUT_BYTES);
        assert_eq!(t.input["file_path"], "a.rs");
        // The event keeps the full input.
        assert!(matches!(&m.events()[0].kind, EventKind::ToolStart { input, .. } if *input == big));
    }

    #[test]
    fn late_starts_complete_early_ends() {
        let mut m = Model::default();
        m.push(ev(10, "s", tool_end("t", true)));
        m.push(ev(4, "s", tool_start("t")));
        assert_eq!(m.tool_calls().len(), 1);
        let t = m.tool("t").unwrap();
        assert_eq!(t.ok, Some(true));
        assert_eq!((t.tool.as_str(), t.summary.as_str()), ("Bash", "ls"));
        assert_eq!(t.started_ms, 4);
        assert_eq!(t.duration_ms, Some(6));
        assert_eq!(m.sessions()[&SessionKey::new("s")].tool_count, 1);
        // An id reused later (a new call) still gets its own entry.
        m.push(ev(20, "s", tool_start("t")));
        assert_eq!(m.tool_calls().len(), 2);
        assert_eq!(m.tool("t").and_then(|t| t.ok), None);

        // Same for shell commands.
        m.push(ev(
            30,
            "s",
            EventKind::CommandOutput {
                id: "c".into(),
                stdout: "out".into(),
                stderr: String::new(),
                exit_code: Some(0),
                interrupted: false,
            },
        ));
        m.push(ev(
            29,
            "s",
            EventKind::Command {
                id: "c".into(),
                command: "make".into(),
                description: Some("build".into()),
            },
        ));
        assert_eq!(m.terminal().len(), 1);
        let t = &m.terminal()[0];
        assert_eq!(t.command, "make");
        assert_eq!(t.stdout, "out");
        assert_eq!((t.started_ms, t.ended_ms), (29, Some(30)));
    }

    #[test]
    fn transcript_and_terminal_are_byte_bounded() {
        let mut m = Model::default();
        let text = "p".repeat(MAX_TRANSCRIPT_TEXT_BYTES);
        for k in 0..MAX_TRANSCRIPT_ENTRIES {
            m.push(ev(
                k as u64,
                "s",
                EventKind::UserPrompt { text: text.clone() },
            ));
        }
        let total: usize = m.transcript().iter().map(|t| t.text.len()).sum();
        assert!(total <= MAX_TRANSCRIPT_TOTAL_BYTES);
        for k in 0..MAX_TERMINAL_ENTRIES {
            m.push(ev(
                k as u64,
                "s",
                EventKind::CommandOutput {
                    id: format!("c{k}"),
                    stdout: "o".repeat(MAX_TERMINAL_OUTPUT_BYTES),
                    stderr: "e".repeat(MAX_TERMINAL_OUTPUT_BYTES),
                    exit_code: None,
                    interrupted: false,
                },
            ));
        }
        let total: usize = m
            .terminal()
            .iter()
            .map(|t| t.command.len() + t.stdout.len() + t.stderr.len())
            .sum();
        assert!(total <= MAX_TERMINAL_TOTAL_BYTES);
        assert_eq!(m.terminal().back().map(|t| t.id.as_str()), Some("c199"));
    }

    // ------------------------------------------------------------------------------------------
    // Run state, turns, plans, usage series, diffstat
    // ------------------------------------------------------------------------------------------

    fn key(s: &str) -> SessionKey {
        SessionKey::new(s)
    }

    fn prompt(text: &str) -> EventKind {
        EventKind::UserPrompt { text: text.into() }
    }

    fn attention(kind: AttentionKind) -> EventKind {
        EventKind::Attention {
            kind,
            text: "Allow Bash: ls".into(),
        }
    }

    fn turn_end() -> EventKind {
        EventKind::TurnEnd {
            stop_hook_active: false,
            interrupted: false,
        }
    }

    fn tool_call(id: &str, tool: &str, input: serde_json::Value) -> EventKind {
        EventKind::ToolStart {
            id: id.into(),
            tool: tool.into(),
            summary: String::new(),
            input,
        }
    }

    fn end_of(id: &str, tool: &str, ok: bool) -> EventKind {
        EventKind::ToolEnd {
            id: id.into(),
            tool: tool.into(),
            ok,
            output_preview: String::new(),
            duration_ms: None,
            detail: None,
        }
    }

    fn kind_at(m: &Model, s: &str, now: u64) -> RunKind {
        m.run_state(&key(s), now).kind
    }

    /// A turn that ends while a call is still open (its result lost, or a replay of a session
    /// that ended mid-call) ends the call too: it stops reading as running. A result that comes
    /// later still completes it.
    #[test]
    fn turn_end_ends_open_calls() {
        let mut m = Model::default();
        m.push(ev(1_000, "s", prompt("build")));
        m.push(ev(1_100, "s", tool_start("t1")));
        let mut sub = ev(1_150, "s", tool_start("t2"));
        sub.agent = Some("agent-1".into());
        m.push(sub);
        assert!(m.has_running_tool(&key("s"), 1_200));
        m.push(ev(1_300, "s", turn_end()));
        assert_eq!(kind_at(&m, "s", 1_400), RunKind::Done);
        let t1 = m.tool_calls().iter().find(|t| t.id == "t1").unwrap();
        assert_eq!((t1.ok, t1.ended_ms), (None, Some(1_300)));
        assert!(!t1.is_running(1_400));
        // A subagent's call is not the main turn's: it may still run (in the background).
        let t2 = m.tool_calls().iter().find(|t| t.id == "t2").unwrap();
        assert!(t2.is_running(1_400));
        // The late result completes the call; the session stays done.
        m.push(ev(1_350, "s", tool_end("t1", true)));
        let t1 = m.tool_calls().iter().find(|t| t.id == "t1").unwrap();
        assert_eq!(t1.ok, Some(true));
        assert_eq!(kind_at(&m, "s", 1_400), RunKind::Done);
        // The session's end ends everything.
        m.push(ev(1_500, "s", EventKind::SessionEnd { reason: None }));
        assert!(!m.has_running_tool(&key("s"), 1_600));
    }

    /// Calls that start soon after a turn ended, without a new prompt (a background task's
    /// follow-up), reopen that turn: it runs again until its next end.
    #[test]
    fn calls_after_a_turn_end_reopen_it() {
        let mut m = Model::default();
        m.push(ev(1_000, "s", prompt("start the server")));
        m.push(ev(1_100, "s", tool_start("t1")));
        m.push(ev(1_200, "s", tool_end("t1", true)));
        m.push(ev(1_300, "s", turn_end()));
        assert_eq!(m.current_turn(&key("s")).unwrap().end_ms, Some(1_300));
        m.push(ev(5_000, "s", tool_start("t2")));
        let turn = m.current_turn(&key("s")).unwrap();
        assert_eq!((turn.end_ms, turn.end_seq, turn.tools), (None, None, 2));
        assert_eq!(m.turns().len(), 1, "no new turn");
        assert_eq!(kind_at(&m, "s", 5_100), RunKind::Working);
        m.push(ev(5_200, "s", tool_end("t2", true)));
        m.push(ev(5_300, "s", turn_end()));
        assert_eq!(m.current_turn(&key("s")).unwrap().end_ms, Some(5_300));
        assert_eq!(kind_at(&m, "s", 5_400), RunKind::Done);
        // A result whose start never came (hooks out of order) does not reopen it.
        m.push(ev(5_500, "s", tool_end("t9", true)));
        assert_eq!(m.current_turn(&key("s")).unwrap().end_ms, Some(5_300));
    }

    /// Sessions count every shell command, also those the terminal no longer keeps.
    #[test]
    fn shell_commands_are_counted_past_the_cap() {
        let mut m = Model::default();
        let n = MAX_TERMINAL_ENTRIES + 7;
        for k in 0..n {
            m.push(ev(
                1_000 + k as u64,
                "s",
                EventKind::Command {
                    id: format!("c{k}"),
                    command: "ls".into(),
                    description: None,
                },
            ));
        }
        assert_eq!(m.terminal().len(), MAX_TERMINAL_ENTRIES);
        assert_eq!(m.sessions()[&key("s")].shell_commands as usize, n);
    }

    /// Entries carry the sequence number of the event that made them.
    #[test]
    fn entries_carry_sequence_numbers() {
        let mut m = Model::default();
        let p = m.push(ev(1_000, "s", prompt("go")));
        let t = m.push(ev(1_000, "s", tool_start("t1")));
        let r = m.push(ev(
            1_000,
            "s",
            EventKind::AssistantText {
                message_id: None,
                text: "ok".into(),
                final_: true,
            },
        ));
        assert_eq!(m.turns()[0].prompt_seq, p);
        assert_eq!(m.tool_calls()[0].start_seq, t);
        let seqs: Vec<u64> = m.transcript().iter().map(|e| e.seq).collect();
        assert_eq!(seqs, [p, r]);
    }

    #[test]
    fn run_state_transitions() {
        let mut m = Model::default();
        assert_eq!(kind_at(&m, "s", 0), RunKind::Idle, "unknown session");
        m.push(ev(
            0,
            "s",
            EventKind::SessionStart {
                cwd: None,
                label: "Claude Code".into(),
                transcript_path: None,
                provider: None,
                backend: None,
            },
        ));
        assert_eq!(m.sessions()[&key("s")].state, RunState::Idle);

        // UserPrompt -> Working, opening a turn.
        m.push(ev(1_000, "s", prompt("go")));
        assert_eq!(
            m.sessions()[&key("s")].state,
            RunState::Working { since_ms: 1_000 }
        );
        assert_eq!(m.sessions()[&key("s")].turn_started_ms, Some(1_000));
        // ToolStart -> Working (and counts as open).
        m.push(ev(2_000, "s", tool_start("t1")));
        assert_eq!(m.sessions()[&key("s")].open_tools, 1);
        // Attention{Permission} -> NeedsYou.
        m.push(ev(3_000, "s", attention(AttentionKind::Permission)));
        let v = m.run_state(&key("s"), 3_500);
        assert_eq!((v.kind, v.since_ms), (RunKind::NeedsYou, 3_000));
        assert_eq!(v.text, "Allow Bash: ls");
        // The same dialog's generic notification keeps the request's text and start ...
        let generic = || EventKind::Attention {
            kind: AttentionKind::Permission,
            text: "Claude needs your permission to use Bash".into(),
        };
        m.push(ev(3_200, "s", generic()));
        let v = m.run_state(&key("s"), 3_500);
        assert_eq!(
            (v.kind, v.since_ms, v.text.as_str()),
            (RunKind::NeedsYou, 3_000, "Allow Bash: ls")
        );
        // ... and when it comes first, the request's text replaces it (the start stays).
        let mut g = Model::default();
        g.push(ev(100, "g", prompt("go")));
        g.push(ev(200, "g", generic()));
        g.push(ev(300, "g", attention(AttentionKind::Permission)));
        let v = g.run_state(&key("g"), 400);
        assert_eq!(
            (v.kind, v.since_ms, v.text.as_str()),
            (RunKind::NeedsYou, 200, "Allow Bash: ls")
        );
        // ToolEnd leaves NeedsYou for Working (since the turn start).
        m.push(ev(4_000, "s", tool_end("t1", true)));
        let v = m.run_state(&key("s"), 4_000);
        assert_eq!((v.kind, v.since_ms, v.tools), (RunKind::Working, 1_000, 1));
        assert_eq!(m.sessions()[&key("s")].open_tools, 0);
        // Attention{Idle} while Working -> NeedsYou.
        m.push(ev(5_000, "s", attention(AttentionKind::Idle)));
        assert_eq!(kind_at(&m, "s", 5_000), RunKind::NeedsYou);
        // A subagent starting beside the prompt does not answer it ...
        m.push(ev(
            6_000,
            "s",
            EventKind::SubagentStart {
                agent_id: "a".into(),
                agent_type: None,
            },
        ));
        assert_eq!(kind_at(&m, "s", 6_000), RunKind::NeedsYou);
        // ... the main agent's next call does.
        m.push(ev(6_500, "s", tool_start("m1")));
        assert_eq!(kind_at(&m, "s", 6_500), RunKind::Working);
        m.push(ev(6_600, "s", tool_end("m1", true)));
        // A subagent's permission request: its call's end answers it.
        let mut sub = ev(6_800, "s", tool_start("a1"));
        sub.agent = Some("a".into());
        m.push(sub);
        m.push(ev(7_000, "s", attention(AttentionKind::Permission)));
        assert_eq!(kind_at(&m, "s", 7_000), RunKind::NeedsYou);
        let mut sub = ev(8_000, "s", tool_end("a1", true));
        sub.agent = Some("a".into());
        m.push(sub);
        assert_eq!(kind_at(&m, "s", 8_000), RunKind::Working);

        // Quiet only after 90 s without events and with no tool running.
        assert_eq!(
            kind_at(&m, "s", 8_000 + QUIET_AFTER_MS - 1),
            RunKind::Working
        );
        assert_eq!(kind_at(&m, "s", 8_000 + QUIET_AFTER_MS), RunKind::Quiet);
        // Quiet fades to Idle like a finished turn.
        assert_eq!(kind_at(&m, "s", 8_000 + DONE_FADES_AFTER_MS), RunKind::Idle);
        m.push(ev(9_000, "s", tool_start("long")));
        assert_eq!(
            kind_at(&m, "s", 9_000 + SPIN_LIMIT_MS - 1),
            RunKind::Working,
            "a running tool is never quiet"
        );
        assert_eq!(
            kind_at(&m, "s", 9_000 + SPIN_LIMIT_MS),
            RunKind::Idle,
            "a tool silent past the spin limit lost its end"
        );
        m.push(ev(10_000, "s", tool_end("long", true)));

        // TurnEnd -> Done, with the turn's counts.
        m.push(ev(11_000, "s", turn_end()));
        assert_eq!(
            m.sessions()[&key("s")].state,
            RunState::Done {
                at_ms: 11_000,
                took_ms: 10_000,
                tools: 4,
                failed: 0
            }
        );
        assert_eq!(m.sessions()[&key("s")].turn_started_ms, None);
        let v = m.run_state(&key("s"), 12_000);
        assert_eq!((v.kind, v.since_ms, v.tools), (RunKind::Done, 11_000, 4));
        // Done stays Done on an idle prompt ...
        m.push(ev(12_000, "s", attention(AttentionKind::Idle)));
        assert_eq!(kind_at(&m, "s", 12_000), RunKind::Done);
        // ... and fades to Idle after 10 minutes.
        assert_eq!(
            kind_at(&m, "s", 11_000 + DONE_FADES_AFTER_MS),
            RunKind::Idle
        );

        // TurnEnd -> Error when the last tool call failed and nothing later succeeded.
        m.push(ev(20_000, "s", prompt("test it")));
        m.push(ev(21_000, "s", tool_start("b1")));
        m.push(ev(
            21_500,
            "s",
            EventKind::CommandOutput {
                id: "b1".into(),
                stdout: String::new(),
                stderr: "boom".into(),
                exit_code: Some(1),
                interrupted: false,
            },
        ));
        m.push(ev(22_000, "s", tool_end("b1", false)));
        m.push(ev(23_000, "s", turn_end()));
        assert_eq!(
            m.sessions()[&key("s")].state,
            RunState::Error {
                text: "Bash failed (exit 1)".into(),
                at_ms: 23_000
            }
        );
        let v = m.run_state(&key("s"), 24_000);
        assert_eq!((v.kind, v.failed), (RunKind::Error, 1));
        assert_eq!(m.global_run_state(None, 24_000).1, 1);
        // An error fades to Idle too, and stops counting as urgent.
        let faded = 23_000 + DONE_FADES_AFTER_MS;
        assert_eq!(kind_at(&m, "s", faded - 1), RunKind::Error);
        assert_eq!(
            m.global_run_state(None, faded),
            (m.run_state(&key("s"), faded), 0)
        );
        assert_eq!(kind_at(&m, "s", faded), RunKind::Idle);
        let t = m.current_turn(&key("s")).unwrap();
        assert_eq!(t.first_failed_tool.as_deref(), Some("Bash"));
        assert_eq!(t.last_bash.as_deref(), Some("ls"));
        // A later success clears the error: Done, with the failure still counted.
        m.push(ev(30_000, "s", prompt("fix it")));
        m.push(ev(31_000, "s", tool_start("b2")));
        m.push(ev(31_500, "s", tool_end("b2", false)));
        m.push(ev(32_000, "s", tool_start("b3")));
        m.push(ev(32_500, "s", tool_end("b3", true)));
        m.push(ev(33_000, "s", turn_end()));
        assert!(matches!(
            m.sessions()[&key("s")].state,
            RunState::Done {
                tools: 2,
                failed: 1,
                ..
            }
        ));

        // SessionEnd -> Idle.
        m.push(ev(34_000, "s", prompt("more")));
        m.push(ev(35_000, "s", EventKind::SessionEnd { reason: None }));
        assert_eq!(m.sessions()[&key("s")].state, RunState::Idle);
        assert_eq!(m.current_turn(&key("s")).unwrap().end_ms, Some(35_000));
        assert_eq!(m.current_turn(&key("s")).unwrap().end_seq, None);
    }

    /// A permission wait outlasts the work running beside its dialog (a subagent's calls, a call
    /// of the same batch that ends): only the waiting call's end, the waiting agent's next call
    /// or its end, a prompt or the turn's end answer it.
    #[test]
    fn needs_you_outlasts_parallel_work() {
        let of = |agent: &str, mut e: Event| {
            e.agent = Some(agent.into());
            e
        };
        let mut m = Model::default();
        m.push(ev(1_000, "s", prompt("clean up")));
        m.push(ev(
            1_100,
            "s",
            tool_call("r", "Read", json!({"file_path": "a"})),
        ));
        m.push(of("x", ev(1_150, "s", tool_start("x1"))));
        m.push(ev(1_200, "s", tool_start("b")));
        m.push(ev(1_300, "s", attention(AttentionKind::Permission)));
        assert_eq!(kind_at(&m, "s", 1_300), RunKind::NeedsYou);
        // The subagent works on: its calls, a new subagent, its end.
        m.push(of("x", ev(1_400, "s", tool_end("x1", true))));
        m.push(of("x", ev(1_500, "s", tool_start("x2"))));
        m.push(ev(
            1_600,
            "s",
            EventKind::SubagentStart {
                agent_id: "y".into(),
                agent_type: None,
            },
        ));
        m.push(of("x", ev(1_650, "s", tool_end("x2", false))));
        m.push(ev(
            1_700,
            "s",
            EventKind::SubagentStop {
                agent_id: "x".into(),
            },
        ));
        // The main agent's parallel read ends.
        m.push(ev(1_800, "s", end_of("r", "Read", true)));
        let v = m.run_state(&key("s"), 1_900);
        assert_eq!(
            (v.kind, v.since_ms, v.text.as_str()),
            (RunKind::NeedsYou, 1_300, "Allow Bash: ls")
        );
        // The waiting call's end answers it.
        m.push(ev(2_000, "s", tool_end("b", true)));
        assert_eq!(kind_at(&m, "s", 2_000), RunKind::Working);

        // Denied: the main agent's next call answers it.
        m.push(ev(3_000, "s", tool_start("c")));
        m.push(ev(3_100, "s", attention(AttentionKind::Permission)));
        m.push(of("y", ev(3_200, "s", tool_start("y1"))));
        assert_eq!(kind_at(&m, "s", 3_200), RunKind::NeedsYou);
        m.push(ev(3_300, "s", tool_start("d")));
        assert_eq!(kind_at(&m, "s", 3_300), RunKind::Working);

        // A subagent's request (its hook names it): the main agent's events leave it open, the
        // subagent's end answers it.
        m.push(of(
            "y",
            ev(4_000, "s", attention(AttentionKind::Permission)),
        ));
        m.push(ev(4_100, "s", tool_end("d", true)));
        m.push(ev(4_200, "s", tool_start("e")));
        assert_eq!(kind_at(&m, "s", 4_200), RunKind::NeedsYou);
        m.push(ev(
            4_300,
            "s",
            EventKind::SubagentStop {
                agent_id: "y".into(),
            },
        ));
        assert_eq!(kind_at(&m, "s", 4_300), RunKind::Working);

        // The turn's end answers any wait.
        m.push(ev(5_000, "s", attention(AttentionKind::Permission)));
        m.push(ev(5_100, "s", turn_end()));
        assert_eq!(kind_at(&m, "s", 5_100), RunKind::Done);
    }

    /// A wait that names no agent is the main agent's: a subagent's newer call running beside it
    /// does not take it, so the main agent's answer ends it. A generic notification followed by
    /// the request naming the tool binds the wait to the named call.
    #[test]
    fn main_agent_wait_binds_to_main_agent_call() {
        let of = |agent: &str, mut e: Event| {
            e.agent = Some(agent.into());
            e
        };
        let mut m = Model::default();
        m.push(ev(1_000, "s", prompt("go")));
        m.push(ev(1_100, "s", tool_start("b")));
        // A subagent's Bash call, newer than the main agent's.
        m.push(of("x", ev(1_200, "s", tool_start("x1"))));
        m.push(ev(1_300, "s", attention(AttentionKind::Permission)));
        assert_eq!(kind_at(&m, "s", 1_300), RunKind::NeedsYou);
        // The user answers: the main agent's call ends.
        m.push(ev(1_400, "s", tool_end("b", true)));
        assert_eq!(kind_at(&m, "s", 1_400), RunKind::Working);
        m.push(of("x", ev(1_450, "s", tool_end("x1", true))));

        // With no main-agent call running, a subagent's call is taken.
        m.push(of("x", ev(1_500, "s", tool_start("x2"))));
        m.push(ev(1_600, "s", attention(AttentionKind::Permission)));
        m.push(ev(1_700, "s", tool_start("m1")));
        m.push(ev(1_750, "s", tool_end("m1", true)));
        assert_eq!(kind_at(&m, "s", 1_750), RunKind::NeedsYou);
        m.push(of("x", ev(1_800, "s", tool_end("x2", true))));
        assert_eq!(kind_at(&m, "s", 1_800), RunKind::Working);

        // The generic notification first, then the request naming the tool.
        m.push(ev(
            2_000,
            "s",
            tool_call("c", "Bash", json!({"command": "rm -rf build"})),
        ));
        m.push(ev(
            2_100,
            "s",
            tool_call("r", "Read", json!({"file_path": "a"})),
        ));
        m.push(ev(
            2_200,
            "s",
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Claude needs your permission to use Bash".into(),
            },
        ));
        m.push(ev(
            2_210,
            "s",
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Allow Bash: rm -rf build".into(),
            },
        ));
        // The parallel read ends beside the dialog: the wait stays.
        m.push(ev(2_300, "s", end_of("r", "Read", true)));
        let v = m.run_state(&key("s"), 2_300);
        assert_eq!(
            (v.kind, v.since_ms, v.text.as_str()),
            (RunKind::NeedsYou, 2_200, "Allow Bash: rm -rf build")
        );
        // The named call's end answers it.
        m.push(ev(2_400, "s", end_of("c", "Bash", true)));
        assert_eq!(kind_at(&m, "s", 2_400), RunKind::Working);
    }

    /// A subagent's permission prompt whose hooks name no agent: the main agent's `Agent`/`Task`
    /// call that started the subagent runs the whole time, but the wait is the subagent's call,
    /// so the subagent's answer ends it instead of the subagent's whole run.
    #[test]
    fn subagent_wait_skips_the_spawning_task_call() {
        let of = |agent: &str, mut e: Event| {
            e.agent = Some(agent.into());
            e
        };
        let mut m = Model::default();
        m.push(ev(1_000, "s", prompt("go")));
        m.push(ev(
            1_100,
            "s",
            tool_call("t", "Task", json!({"description": "look around"})),
        ));
        m.push(of("x", ev(1_200, "s", tool_start("x1"))));
        m.push(ev(
            1_300,
            "s",
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Claude needs your permission to use Bash".into(),
            },
        ));
        assert_eq!(kind_at(&m, "s", 1_300), RunKind::NeedsYou);
        // The user answers: the subagent's call ends while the Task call still runs.
        m.push(of("x", ev(1_400, "s", tool_end("x1", true))));
        assert_eq!(kind_at(&m, "s", 1_400), RunKind::Working);
        m.push(of("x", ev(1_500, "s", tool_start("x2"))));
        assert_eq!(kind_at(&m, "s", 1_500), RunKind::Working);
        m.push(of("x", ev(1_550, "s", tool_end("x2", true))));

        // The Task call alone (its subagent between calls) still counts as the main agent's.
        m.push(ev(1_600, "s", attention(AttentionKind::Permission)));
        m.push(of("x", ev(1_700, "s", tool_start("x3"))));
        assert_eq!(kind_at(&m, "s", 1_700), RunKind::NeedsYou);
        m.push(ev(1_800, "s", end_of("t", "Task", true)));
        assert_eq!(kind_at(&m, "s", 1_800), RunKind::Working);
    }

    /// A request naming a tool that only a subagent runs binds to that call, even when the main
    /// agent has calls of other tools running (its Task call and a parallel read) and the
    /// request names no agent.
    #[test]
    fn named_wait_prefers_named_call_of_any_agent() {
        let of = |agent: &str, mut e: Event| {
            e.agent = Some(agent.into());
            e
        };
        let mut m = Model::default();
        m.push(ev(1_000, "s", prompt("go")));
        m.push(ev(
            1_100,
            "s",
            tool_call("t", "Task", json!({"description": "clean"})),
        ));
        m.push(of(
            "x",
            ev(
                1_200,
                "s",
                tool_call("x1", "Bash", json!({"command": "rm -rf build"})),
            ),
        ));
        m.push(ev(
            1_250,
            "s",
            tool_call("r", "Read", json!({"file_path": "a"})),
        ));
        m.push(ev(
            1_300,
            "s",
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Claude needs your permission to use Bash".into(),
            },
        ));
        m.push(ev(
            1_310,
            "s",
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Allow Bash: rm -rf build".into(),
            },
        ));
        // The main agent's read ends beside the dialog: the wait stays.
        m.push(ev(1_400, "s", end_of("r", "Read", true)));
        let v = m.run_state(&key("s"), 1_400);
        assert_eq!(
            (v.kind, v.since_ms, v.text.as_str()),
            (RunKind::NeedsYou, 1_300, "Allow Bash: rm -rf build")
        );
        // The named call's end answers it, while the Task call still runs.
        m.push(of("x", ev(1_500, "s", end_of("x1", "Bash", true))));
        assert_eq!(kind_at(&m, "s", 1_500), RunKind::Working);
    }

    /// Two subagents run Bash beside each other and the request names no agent: the call whose
    /// input the request shows waits, so the other subagent's auto-allowed call ending beside
    /// the dialog leaves it open.
    #[test]
    fn named_wait_matches_the_shown_input_across_subagents() {
        let of = |agent: &str, mut e: Event| {
            e.agent = Some(agent.into());
            e
        };
        let bash = |id: &str, cmd: &str| EventKind::ToolStart {
            id: id.into(),
            tool: "Bash".into(),
            summary: cmd.into(),
            input: json!({ "command": cmd }),
        };
        let mut m = Model::default();
        m.push(ev(1_000, "s", prompt("go")));
        m.push(ev(
            1_050,
            "s",
            tool_call("tx", "Task", json!({"description": "x"})),
        ));
        m.push(ev(
            1_060,
            "s",
            tool_call("ty", "Task", json!({"description": "y"})),
        ));
        m.push(of("y", ev(1_100, "s", bash("y1", "npm install"))));
        // The other subagent's auto-allowed call starts after it.
        m.push(of("x", ev(1_150, "s", bash("x1", "ls"))));
        m.push(ev(
            1_200,
            "s",
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Allow Bash: npm install".into(),
            },
        ));
        m.push(of("x", ev(1_250, "s", end_of("x1", "Bash", true))));
        assert_eq!(kind_at(&m, "s", 1_250), RunKind::NeedsYou);
        // The waiting call's end answers it.
        m.push(of("y", ev(1_300, "s", end_of("y1", "Bash", true))));
        assert_eq!(kind_at(&m, "s", 1_300), RunKind::Working);

        // A long input the request clips still finds its call.
        let long = format!("cargo build {}", "x".repeat(200));
        m.push(of("y", ev(2_000, "s", bash("y2", &long))));
        m.push(of("x", ev(2_050, "s", bash("x2", "ls"))));
        m.push(ev(
            2_100,
            "s",
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: format!("Allow Bash: {}…", &long[..140]),
            },
        ));
        m.push(of("x", ev(2_150, "s", end_of("x2", "Bash", true))));
        assert_eq!(kind_at(&m, "s", 2_150), RunKind::NeedsYou);
        m.push(of("y", ev(2_200, "s", end_of("y2", "Bash", true))));
        assert_eq!(kind_at(&m, "s", 2_200), RunKind::Working);
    }

    /// When several subagents' calls could be the one a request naming no agent is about (the
    /// tool's runs show no matching input, or the notification names no tool), the wait stays
    /// on the main agent's spawning call: no subagent call's end clears it while the dialog may
    /// still be up; the main agent moving on does.
    #[test]
    fn ambiguous_subagent_wait_keeps_the_spawning_call() {
        let of = |agent: &str, mut e: Event| {
            e.agent = Some(agent.into());
            e
        };
        let mut m = Model::default();
        m.push(ev(1_000, "s", prompt("go")));
        m.push(ev(
            1_050,
            "s",
            tool_call("t", "Task", json!({"description": "both"})),
        ));
        // Both Bash calls show no input the request could match.
        m.push(of(
            "y",
            ev(1_100, "s", tool_call("y1", "Bash", json!({"command": "a"}))),
        ));
        m.push(of(
            "x",
            ev(1_150, "s", tool_call("x1", "Bash", json!({"command": "b"}))),
        ));
        m.push(ev(
            1_200,
            "s",
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Allow Bash: a".into(),
            },
        ));
        m.push(of("x", ev(1_250, "s", end_of("x1", "Bash", true))));
        assert_eq!(kind_at(&m, "s", 1_250), RunKind::NeedsYou);
        m.push(of("y", ev(1_300, "s", end_of("y1", "Bash", true))));
        assert_eq!(kind_at(&m, "s", 1_300), RunKind::NeedsYou);
        m.push(ev(1_400, "s", end_of("t", "Task", true)));
        assert_eq!(kind_at(&m, "s", 1_400), RunKind::Working);

        // A generic notification while two subagents' calls run.
        m.push(ev(
            2_000,
            "s",
            tool_call("t2", "Task", json!({"description": "both"})),
        ));
        m.push(of("y", ev(2_100, "s", tool_start("y2"))));
        m.push(of("x", ev(2_150, "s", tool_start("x2"))));
        m.push(ev(
            2_200,
            "s",
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Claude needs your permission to use Bash".into(),
            },
        ));
        m.push(of("x", ev(2_250, "s", tool_end("x2", true))));
        assert_eq!(kind_at(&m, "s", 2_250), RunKind::NeedsYou);
        m.push(of("y", ev(2_300, "s", tool_end("y2", true))));
        assert_eq!(kind_at(&m, "s", 2_300), RunKind::NeedsYou);
        m.push(ev(2_400, "s", end_of("t2", "Task", true)));
        assert_eq!(kind_at(&m, "s", 2_400), RunKind::Working);
    }

    #[test]
    fn shows_summary_matches_whole_or_clipped_input() {
        assert!(shows_summary("npm install", "npm install"));
        assert!(shows_summary("npm install", " npm install "));
        assert!(!shows_summary("npm install", "ls"));
        assert!(!shows_summary("npm", "npm install"));
        assert!(shows_summary("cargo b…", "cargo build"));
        assert!(!shows_summary("cargo t…", "cargo build"));
        // An input that itself ends in an ellipsis.
        assert!(shows_summary("wait…", "wait…"));
        assert!(!shows_summary("", ""));
        assert!(!shows_summary("…", "anything"));
        assert!(!shows_summary("ls", ""));
    }

    /// A wait with nothing heard for the spin limit lost its answer (the agent was closed
    /// mid-prompt): it reads as idle, no longer urgent, and stops ticking.
    #[test]
    fn needs_you_expires_when_nothing_is_heard() {
        let mut m = Model::default();
        m.push(ev(1_000, "s", prompt("go")));
        m.push(ev(1_100, "s", tool_start("b")));
        m.push(ev(1_200, "s", attention(AttentionKind::Permission)));
        m.push(ev(2_000, "live", prompt("other")));
        m.push(ev(2_100, "live", tool_start("l1")));
        let end = 1_200 + SPIN_LIMIT_MS;
        assert_eq!(kind_at(&m, "s", end - 1), RunKind::NeedsYou);
        let (v, urgent) = m.global_run_state(None, end - 1);
        assert_eq!((v.kind, urgent), (RunKind::NeedsYou, 1));
        let v = m.run_state(&key("s"), end);
        assert_eq!(
            (v.kind, v.since_ms, v.text.as_str()),
            (RunKind::Idle, 1_200, "")
        );
        // The live chat outranks it now.
        m.push(ev(end - 10, "live", tool_start("l2")));
        let (v, urgent) = m.global_run_state(None, end);
        assert_eq!(
            (v.kind, v.session.as_str(), urgent),
            (RunKind::Working, "live", 0)
        );
        // An answer that comes after all still counts.
        m.push(ev(end + 5, "s", tool_end("b", true)));
        assert_eq!(kind_at(&m, "s", end + 5), RunKind::Working);
    }

    fn interrupted_end() -> EventKind {
        EventKind::TurnEnd {
            stop_hook_active: false,
            interrupted: true,
        }
    }

    /// An interrupted turn ends stopped: done, not failed, whatever its last call did.
    #[test]
    fn an_interrupted_turn_ends_stopped() {
        let mut m = Model::default();
        m.push(ev(1_000, "s", prompt("build")));
        m.push(ev(1_100, "s", tool_start("b1")));
        m.push(ev(
            2_000,
            "s",
            EventKind::CommandOutput {
                id: "b1".into(),
                stdout: String::new(),
                stderr: "Interrupted".into(),
                exit_code: None,
                interrupted: true,
            },
        ));
        m.push(ev(2_000, "s", tool_end("b1", false)));
        // The interrupted command is no error ...
        let t = m.current_turn(&key("s")).unwrap();
        assert_eq!((t.failed, t.last_error.as_deref()), (1, None));
        m.push(ev(2_000, "s", interrupted_end()));
        // ... and the turn ends at once, done (stopped).
        let v = m.run_state(&key("s"), 2_100);
        assert_eq!((v.kind, v.since_ms), (RunKind::Done, 2_000));
        let t = m.current_turn(&key("s")).unwrap();
        assert!(t.interrupted);
        assert_eq!(t.end_ms, Some(2_000));
        // A non-shell call cut short has no terminal entry: the interrupt still wins.
        m.push(ev(3_000, "s", prompt("fetch")));
        m.push(ev(
            3_100,
            "s",
            tool_call("w", "WebFetch", json!({"url": "x"})),
        ));
        m.push(ev(3_500, "s", end_of("w", "WebFetch", false)));
        m.push(ev(3_500, "s", interrupted_end()));
        assert_eq!(kind_at(&m, "s", 3_600), RunKind::Done);
        // A plain end after it (a hook's after the log's) keeps it stopped.
        m.push(ev(3_550, "s", turn_end()));
        assert_eq!(kind_at(&m, "s", 3_600), RunKind::Done);
        assert!(m.current_turn(&key("s")).unwrap().interrupted);
        // A turn the agent reopens runs again, no longer stopped.
        m.push(ev(4_000, "s", tool_start("again")));
        assert_eq!(kind_at(&m, "s", 4_000), RunKind::Working);
        assert!(!m.current_turn(&key("s")).unwrap().interrupted);
    }

    /// A turn ending on a `grep` that found nothing (exit 1) is done, as the Problems view says;
    /// a real failure still ends it in an error.
    #[test]
    fn an_expected_nonzero_exit_is_no_error() {
        let shell = |m: &mut Model, at: u64, id: &str, command: &str, exit: i32| {
            m.push(ev(
                at,
                "s",
                tool_call(id, "Bash", json!({ "command": command })),
            ));
            m.push(ev(
                at + 10,
                "s",
                EventKind::CommandOutput {
                    id: id.into(),
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: Some(exit),
                    interrupted: false,
                },
            ));
            m.push(ev(at + 10, "s", end_of(id, "Bash", false)));
        };
        let mut m = Model::default();
        m.push(ev(1_000, "s", prompt("is oldApi used?")));
        shell(&mut m, 1_100, "g", "grep -rn oldApi src", 1);
        m.push(ev(1_200, "s", turn_end()));
        let v = m.run_state(&key("s"), 1_300);
        assert_eq!((v.kind, v.text.as_str()), (RunKind::Done, ""));
        assert_eq!(m.global_run_state(None, 1_300).1, 0);
        // Exit 2 of grep is a real error, as is exit 1 of a test run.
        m.push(ev(2_000, "s", prompt("again")));
        shell(&mut m, 2_100, "g2", "grep -rn oldApi missing/", 2);
        m.push(ev(2_200, "s", turn_end()));
        assert_eq!(kind_at(&m, "s", 2_300), RunKind::Error);
        m.push(ev(3_000, "s", prompt("test")));
        shell(&mut m, 3_100, "t", "npm test", 1);
        m.push(ev(3_200, "s", turn_end()));
        let v = m.run_state(&key("s"), 3_300);
        assert_eq!(
            (v.kind, v.text.as_str()),
            (RunKind::Error, "Bash failed (exit 1)")
        );
        // A quiet failure after a real one clears it, as a success would.
        m.push(ev(4_000, "s", prompt("fix")));
        shell(&mut m, 4_100, "t2", "npm test", 1);
        shell(&mut m, 4_200, "g3", "git diff --exit-code", 1);
        m.push(ev(4_300, "s", turn_end()));
        assert_eq!(kind_at(&m, "s", 4_400), RunKind::Done);
    }

    #[test]
    fn global_run_state_picks_the_most_urgent() {
        let mut m = Model::default();
        assert_eq!(m.global_run_state(None, 0).0.kind, RunKind::Idle);
        // done: finished turn.
        m.push(ev(1, "done", prompt("a")));
        m.push(ev(2, "done", tool_start("d1")));
        m.push(ev(3, "done", tool_end("d1", true)));
        m.push(ev(4, "done", turn_end()));
        assert_eq!(m.global_run_state(None, 5).0.kind, RunKind::Done);
        // work: running.
        m.push(ev(5, "work", prompt("b")));
        m.push(ev(6, "work", tool_start("w1")));
        assert_eq!(m.global_run_state(None, 7).0.kind, RunKind::Working);
        // err: ended in an error.
        m.push(ev(7, "err", tool_start("e1")));
        m.push(ev(8, "err", tool_end("e1", false)));
        m.push(ev(9, "err", turn_end()));
        let (v, urgent) = m.global_run_state(None, 10);
        assert_eq!(
            (v.kind, v.session.as_str(), urgent),
            (RunKind::Error, "err", 1)
        );
        // ask: needs the user (even without tool calls).
        m.push(ev(10, "ask", attention(AttentionKind::Permission)));
        let (v, urgent) = m.global_run_state(None, 11);
        assert_eq!(
            (v.kind, v.session.as_str(), urgent),
            (RunKind::NeedsYou, "ask", 2)
        );
        // Pseudo-sessions without tools or turns are ignored.
        m.push(Event::new(
            12,
            Origin::Proxy,
            key("proxy:x"),
            EventKind::Status {
                text: "x".into(),
                level: Level::Info,
            },
        ));
        assert_eq!(m.global_run_state(None, 12).1, 2);
        // A filter restricts to one session.
        let (v, urgent) = m.global_run_state(Some(&key("work")), 12);
        assert_eq!((v.kind, urgent), (RunKind::Working, 0));
        assert_eq!(
            m.global_run_state(Some(&key("proxy:x")), 12).0.kind,
            RunKind::Idle
        );
        // Quiet ranks below Working but above Done.
        let later = 6 + QUIET_AFTER_MS;
        m.push(ev(later, "work", tool_end("w1", true)));
        let (v, _) = m.global_run_state(Some(&key("work")), later + QUIET_AFTER_MS);
        assert_eq!(v.kind, RunKind::Quiet);
        assert!(RunKind::Quiet.urgency() > RunKind::Done.urgency());
        assert!(RunKind::Working.urgency() > RunKind::Quiet.urgency());
        assert!(RunKind::Error.urgency() > RunKind::Working.urgency());
        assert!(RunKind::NeedsYou.urgency() > RunKind::Error.urgency());
    }

    #[test]
    fn a_resumed_agent_works_in_a_turn_of_its_own() {
        let mut m = Model::default();
        m.push(ev(0, "s", prompt("Run the tests in the background")));
        m.push(ev(1_000, "s", tool_start("a")));
        // While the turn runs, nothing changes.
        m.push(ev(1_500, "s", EventKind::Resumed));
        assert_eq!((m.turns().len(), m.turns()[0].tools), (1, 1));
        assert_eq!(m.sessions()[&key("s")].open_tools, 1);
        m.push(ev(2_000, "s", tool_end("a", false)));
        m.push(ev(3_000, "s", turn_end()));
        let first = m.turns()[0].clone();
        assert_eq!(kind_at(&m, "s", 3_100), RunKind::Error);
        // The task ended: it works again before any tool call, for this turn's time only, and
        // the failure before is not this turn's.
        m.push(ev(4_000, "s", EventKind::Resumed));
        let v = m.run_state(&key("s"), 4_100);
        assert_eq!((v.kind, v.since_ms), (RunKind::Working, 4_000));
        m.push(ev(5_000, "s", turn_end()));
        assert_eq!(kind_at(&m, "s", 5_100), RunKind::Done);
        assert_eq!((m.turns().len(), &m.turns()[0]), (2, &first));
        let t = &m.turns()[1];
        assert!(t.implicit && t.prompt.is_empty());
        assert_eq!((t.prompt_ts, t.end_ms), (4_000, Some(5_000)));
        // Nothing the user said was added.
        assert_eq!(m.transcript().len(), 1);
    }

    /// Esc sends no `Stop`, and the first live event of a chat read from its transcript comes
    /// with a `SessionStart` of the same time.
    #[test]
    fn a_notice_long_after_an_interrupted_turn_does_not_join_it() {
        let later = 2_000 + IMPLICIT_TURN_GAP_MS + 1;
        for announced in [false, true] {
            let mut m = Model::default();
            m.push(ev(0, "s", prompt("p")));
            m.push(ev(1_000, "s", tool_start("a")));
            m.push(ev(2_000, "s", tool_end("a", true)));
            if announced {
                m.push(ev(
                    later,
                    "s",
                    EventKind::SessionStart {
                        cwd: None,
                        label: "Claude Code".into(),
                        transcript_path: None,
                        provider: None,
                        backend: None,
                    },
                ));
            }
            m.push(ev(later, "s", EventKind::Resumed));
            assert_eq!(m.turns().len(), 2);
            assert_eq!(m.turns()[0].end_ms, Some(2_000));
            assert_eq!(m.run_state(&key("s"), later + 5).since_ms, later);
        }
    }

    /// Claude says when its turns end: thinking for minutes does not split one.
    #[test]
    fn a_resumed_agent_that_thinks_long_stays_in_one_turn() {
        let mut m = Model::default();
        m.push(ev(0, "s", prompt("p")));
        m.push(ev(1_000, "s", turn_end()));
        m.push(ev(2_000, "s", EventKind::Resumed));
        let mut at = 2_000;
        for id in ["a", "b"] {
            at += IMPLICIT_TURN_GAP_MS + 1;
            m.push(ev(at, "s", tool_start(id)));
            m.push(ev(at + 10, "s", tool_end(id, true)));
        }
        m.push(ev(at + 20, "s", turn_end()));
        assert_eq!(m.turns().len(), 2);
        let t = &m.turns()[1];
        assert_eq!((t.prompt_ts, t.tools, t.end_ms), (2_000, 2, Some(at + 20)));
    }

    #[test]
    fn a_notice_beside_a_subagents_request_opens_a_turn_and_keeps_the_wait() {
        let mut m = Model::default();
        m.push(ev(0, "s", prompt("p")));
        let of_agent = |ts, kind| Event {
            agent: Some("a1".into()),
            ..ev(ts, "s", kind)
        };
        m.push(ev(
            10,
            "s",
            EventKind::SubagentStart {
                agent_id: "a1".into(),
                agent_type: None,
            },
        ));
        m.push(of_agent(500, tool_start("x")));
        m.push(ev(1_000, "s", turn_end()));
        m.push(of_agent(
            2_000,
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Allow Read".into(),
            },
        ));
        assert_eq!(kind_at(&m, "s", 2_100), RunKind::NeedsYou);
        m.push(ev(4_000, "s", EventKind::Resumed));
        assert_eq!(kind_at(&m, "s", 4_100), RunKind::NeedsYou);
        m.push(ev(5_000, "s", turn_end()));
        let spans: Vec<_> = m.turns().iter().map(|t| (t.prompt_ts, t.end_ms)).collect();
        assert_eq!(spans, [(0, Some(1_000)), (4_000, Some(5_000))]);
    }

    /// A background subagent works on after the main agent's turn ended, which reopens it; the
    /// notice of its end follows at once.
    #[test]
    fn a_background_subagents_notice_opens_a_turn_of_its_own() {
        let mut m = Model::default();
        let of_agent = |ts, kind| Event {
            agent: Some("a1".into()),
            ..ev(ts, "s", kind)
        };
        m.push(ev(0, "s", prompt("p")));
        m.push(of_agent(
            10,
            EventKind::SubagentStart {
                agent_id: "a1".into(),
                agent_type: None,
            },
        ));
        m.push(ev(1_000, "s", turn_end()));
        m.push(of_agent(1_200, tool_start("x")));
        m.push(of_agent(9_000, tool_end("x", true)));
        m.push(of_agent(
            9_010,
            EventKind::SubagentStop {
                agent_id: "a1".into(),
            },
        ));
        m.push(ev(9_020, "s", EventKind::Resumed));
        m.push(ev(12_000, "s", tool_start("y")));
        m.push(ev(12_100, "s", tool_end("y", true)));
        m.push(ev(15_000, "s", turn_end()));
        let turns: Vec<_> = m
            .turns()
            .iter()
            .map(|t| (t.prompt_ts, t.tools, t.end_ms))
            .collect();
        assert_eq!(turns, [(0, 1, Some(9_010)), (9_020, 1, Some(15_000))]);
    }

    /// No hook says that the user refused a call: it still counts as running.
    #[test]
    fn a_notice_after_a_refused_request_opens_a_turn_of_its_own() {
        let mut m = Model::default();
        m.push(ev(0, "s", prompt("p")));
        m.push(ev(1_000, "s", tool_start("a")));
        m.push(ev(
            1_100,
            "s",
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Allow Read".into(),
            },
        ));
        assert_eq!(kind_at(&m, "s", 1_200), RunKind::NeedsYou);
        m.push(ev(300_000, "s", EventKind::Resumed));
        assert_eq!(m.turns().len(), 2);
        let v = m.run_state(&key("s"), 300_100);
        assert_eq!((v.kind, v.since_ms), (RunKind::Working, 300_000));
    }

    /// `Stop` is an asynchronous hook: a notice that waited for the turn's end can overtake it.
    #[test]
    fn a_notice_that_overtakes_the_stop_opens_a_turn_of_its_own() {
        let mut m = Model::default();
        m.push(ev(0, "s", prompt("p")));
        m.push(ev(1_000, "s", tool_start("a")));
        m.push(ev(2_000, "s", tool_end("a", true)));
        m.push(ev(3_000, "s", EventKind::Resumed));
        m.push(ev(3_010, "s", turn_end()));
        m.push(ev(5_000, "s", tool_start("b")));
        assert_eq!(kind_at(&m, "s", 5_100), RunKind::Working);
        let turns: Vec<_> = m.turns().iter().map(|t| (t.prompt_ts, t.tools)).collect();
        assert_eq!(turns, [(0, 1), (3_000, 1)]);
    }

    #[test]
    fn a_subagent_announced_again_counts_once() {
        let mut m = Model::default();
        let started = || EventKind::SubagentStart {
            agent_id: "a1".into(),
            agent_type: None,
        };
        m.push(ev(0, "s", prompt("p")));
        m.push(ev(1, "s", started()));
        m.push(ev(2, "s", started()));
        assert_eq!(m.turns()[0].agents, 1);
        m.push(ev(
            3,
            "s",
            EventKind::SubagentStop {
                agent_id: "a1".into(),
            },
        ));
        m.push(ev(4, "s", started()));
        assert_eq!(m.turns()[0].agents, 2);
    }

    #[test]
    fn implicit_turns_without_prompts() {
        let mut m = Model::default();
        let mcp = |ts, kind| Event::new(ts, Origin::McpClient, key("mcp:1"), kind);
        m.push(mcp(1_000, tool_start("a")));
        m.push(mcp(1_500, tool_end("a", true)));
        m.push(mcp(2_000, tool_start("b")));
        m.push(mcp(2_500, tool_end("b", true)));
        assert_eq!(m.turns().len(), 1);
        let t = &m.turns()[0];
        assert!(t.implicit && t.prompt.is_empty());
        assert_eq!((t.prompt_ts, t.tools, t.end_ms), (1_000, 2, None));
        assert_eq!(kind_at(&m, "mcp:1", 3_000), RunKind::Working);
        // A burst after more than a minute of silence is a new turn; the old one ends at the
        // last activity.
        let later = 2_500 + IMPLICIT_TURN_GAP_MS + 1;
        m.push(mcp(later, tool_start("c")));
        assert_eq!(m.turns().len(), 2);
        assert_eq!(m.turns()[0].end_ms, Some(2_500));
        assert_eq!(
            m.current_turn(&key("mcp:1"))
                .map(|t| (t.prompt_ts, t.tools)),
            Some((later, 1))
        );
        // Within the gap, or with a tool still running, the turn continues.
        m.push(mcp(later + IMPLICIT_TURN_GAP_MS * 2, tool_end("c", true)));
        m.push(mcp(later + IMPLICIT_TURN_GAP_MS * 2 + 10, tool_start("d")));
        assert_eq!(m.turns().len(), 2);

        // After a Claude Code turn ended, a late tool call within the gap stays in it; one after a
        // long pause opens an implicit turn.
        let mut m = Model::default();
        m.push(ev(0, "s", prompt("p")));
        m.push(ev(1, "s", turn_end()));
        m.push(ev(2, "s", tool_start("x")));
        assert_eq!(m.turns().len(), 1);
        assert_eq!(kind_at(&m, "s", 3), RunKind::Working);
        m.push(ev(3, "s", tool_end("x", true)));
        m.push(ev(4, "s", turn_end()));
        m.push(ev(5 + IMPLICIT_TURN_GAP_MS, "s", tool_start("y")));
        assert_eq!(m.turns().len(), 2);
        assert!(m.turns()[1].implicit);
        // An end that arrives before its start counts once.
        m.push(ev(10 + IMPLICIT_TURN_GAP_MS, "s", tool_end("z", true)));
        m.push(ev(9 + IMPLICIT_TURN_GAP_MS, "s", tool_start("z")));
        assert_eq!(m.turns()[1].tools, 2);
        assert_eq!(m.sessions()[&key("s")].open_tools, 1);
    }

    #[test]
    fn sessions_without_turn_end_settle() {
        // A Claude Code turn that calls the GlassBox MCP server, which reports under its own
        // session.
        let mut m = Model::default();
        let note = "mcp__glassbox__status_note";
        let mcp = |ts, kind| Event::new(ts, Origin::McpClient, key("mcp:42"), kind);
        m.push(ev(0, "cc", prompt("note it")));
        m.push(mcp(500, tool_call("n1", note, json!({"text": "hi"}))));
        m.push(mcp(600, end_of("n1", note, true)));
        m.push(ev(1_000, "cc", turn_end()));
        // The call just ran.
        assert_eq!(m.global_run_state(None, 1_000).0.kind, RunKind::Working);
        let settle = 600 + IMPLICIT_SETTLE_MS;
        assert_eq!(kind_at(&m, "mcp:42", settle - 1), RunKind::Working);
        let v = m.run_state(&key("mcp:42"), settle);
        assert_eq!((v.kind, v.since_ms, v.tools), (RunKind::Done, 600, 1));
        // Claude Code's Done shows, never a stuck Working or Quiet from the MCP session.
        let (v, urgent) = m.global_run_state(None, settle);
        assert_eq!(
            (v.kind, v.session.as_str(), urgent),
            (RunKind::Done, "cc", 0)
        );
        let (v, _) = m.global_run_state(None, 200_000);
        assert_eq!((v.kind, v.session.as_str()), (RunKind::Done, "cc"));
        for now in [3_600_000, 86_400_000] {
            assert_eq!(m.global_run_state(None, now).0.kind, RunKind::Idle);
            assert_eq!(kind_at(&m, "mcp:42", now), RunKind::Idle);
        }
        // A failed last call settles as an error, which fades.
        let t = 5_000_000;
        m.push(mcp(t, tool_call("n2", note, json!({}))));
        m.push(mcp(t + 100, end_of("n2", note, false)));
        let v = m.run_state(&key("mcp:42"), t + 100 + IMPLICIT_SETTLE_MS);
        assert_eq!(
            (v.kind, v.text.as_str()),
            (RunKind::Error, &*format!("{note} failed"))
        );
        assert_eq!(
            kind_at(&m, "mcp:42", t + 100 + DONE_FADES_AFTER_MS),
            RunKind::Idle
        );
        // A running call never settles.
        m.push(mcp(t + 200, tool_call("n3", note, json!({}))));
        assert_eq!(
            kind_at(&m, "mcp:42", t + 200 + QUIET_AFTER_MS),
            RunKind::Working
        );
        // ...until it has been open for the spin limit (its end was probably lost): a later
        // finished call then settles the turn, as the glance expects.
        let hung = t + 200;
        let late = hung + SPIN_LIMIT_MS - 60_000;
        m.push(mcp(late, tool_call("n4", note, json!({}))));
        m.push(mcp(late + 100, end_of("n4", note, true)));
        assert!(m.has_running_tool(&key("mcp:42"), hung + SPIN_LIMIT_MS - 1));
        assert_eq!(
            kind_at(&m, "mcp:42", hung + SPIN_LIMIT_MS - 1),
            RunKind::Working
        );
        assert!(!m.has_running_tool(&key("mcp:42"), hung + SPIN_LIMIT_MS));
        let v = m.run_state(&key("mcp:42"), hung + SPIN_LIMIT_MS);
        assert_eq!((v.kind, v.since_ms), (RunKind::Done, late + 100));
        // A call long after the turn reads done opens a new turn: the hung call is not part of it.
        let next = late + 100 + IMPLICIT_TURN_GAP_MS + 1;
        m.push(mcp(next, tool_call("n5", note, json!({}))));
        let turn = m.current_turn(&key("mcp:42")).expect("a new turn");
        assert_eq!((turn.prompt_ts, turn.tools), (next, 1));
        let v = m.run_state(&key("mcp:42"), next + 1);
        assert_eq!((v.kind, v.since_ms), (RunKind::Working, next));

        // Claude Code sends its TurnEnd: an implicit turn there goes quiet, not done.
        let mut m = Model::default();
        m.push(ev(0, "cc", tool_start("x")));
        m.push(ev(10, "cc", tool_end("x", true)));
        assert_eq!(kind_at(&m, "cc", 10 + IMPLICIT_SETTLE_MS), RunKind::Working);
        assert_eq!(kind_at(&m, "cc", 10 + QUIET_AFTER_MS), RunKind::Quiet);
    }

    fn todo(content: &str, status: &str) -> serde_json::Value {
        json!({"content": content, "status": status, "activeForm": format!("{content}ing")})
    }

    fn todo_write(id: &str, todos: serde_json::Value) -> EventKind {
        tool_call(id, "TodoWrite", json!({ "todos": todos }))
    }

    #[test]
    fn plans_from_todos_and_tasks() {
        let mut m = Model::default();
        m.push(ev(
            1,
            "s",
            todo_write(
                "t1",
                json!([
                    todo("Read code", "in_progress"),
                    todo("Write tests", "pending"),
                    todo("Run suite", "pending")
                ]),
            ),
        ));
        let plan = m.plan(&key("s")).unwrap();
        assert_eq!(plan.items.len(), 3);
        assert_eq!(plan.items[0].status, PlanStatus::InProgress);
        assert_eq!(plan.items[0].started_ms, Some(1));
        assert_eq!(plan.items[0].active_form.as_deref(), Some("Read codeing"));
        assert_eq!(plan.items[1].id, "2");
        assert_eq!(m.tool("t1").unwrap().summary, "Plan: 3 steps");

        // Replace: timestamps carry over by content; the summary lists what changed.
        m.push(ev(
            5,
            "s",
            todo_write(
                "t2",
                json!([
                    todo("Read code", "completed"),
                    todo("Write tests", "completed"),
                    todo("Run suite", "in_progress"),
                    todo("Ship", "pending")
                ]),
            ),
        ));
        let plan = m.plan(&key("s")).unwrap();
        assert_eq!(plan.items.len(), 4);
        assert_eq!(
            (plan.items[0].started_ms, plan.items[0].done_ms),
            (Some(1), Some(5))
        );
        assert_eq!(plan.items[2].started_ms, Some(5));
        assert_eq!(plan.updated_ms, 5);
        assert_eq!(
            m.tool("t2").unwrap().summary,
            "✓ Read code · ✓ Write tests · → Run suite · + Ship"
        );
        // Unchanged list: a neutral summary.
        m.push(ev(
            6,
            "s",
            todo_write(
                "t3",
                json!([
                    todo("Read code", "completed"),
                    todo("Write tests", "completed"),
                    todo("Run suite", "in_progress"),
                    todo("Ship", "pending")
                ]),
            ),
        ));
        assert_eq!(m.tool("t3").unwrap().summary, "Plan: 4 steps");
        // Explicit ids match across renames.
        m.push(ev(
            7,
            "s",
            todo_write(
                "t4",
                json!([{"id": "a", "content": "Old", "status": "in_progress"}]),
            ),
        ));
        m.push(ev(
            8,
            "s",
            todo_write(
                "t5",
                json!([{"id": "a", "content": "New", "status": "in_progress"}]),
            ),
        ));
        let item = &m.plan(&key("s")).unwrap().items[0];
        assert_eq!((item.content.as_str(), item.started_ms), ("New", Some(7)));

        // Garbage changes nothing and never panics.
        let before = m.plan(&key("s")).cloned();
        for (i, input) in [
            json!(null),
            json!({"todos": "x"}),
            json!({"todos": {"a": 1}}),
            json!([1, 2]),
        ]
        .into_iter()
        .enumerate()
        {
            m.push(ev(9, "s", tool_call(&format!("g{i}"), "TodoWrite", input)));
        }
        assert_eq!(m.plan(&key("s")).cloned(), before);
        // Malformed items are skipped; an over-long list is capped.
        let mut todos = vec![
            json!(7),
            json!({"status": "pending"}),
            json!({"content": ""}),
        ];
        todos.extend((0..MAX_PLAN_ITEMS + 5).map(|k| todo(&format!("s{k}"), "weird")));
        m.push(ev(10, "s", todo_write("big", json!(todos))));
        let plan = m.plan(&key("s")).unwrap();
        assert_eq!(plan.items.len(), MAX_PLAN_ITEMS);
        assert!(plan.items.iter().all(|i| i.status == PlanStatus::Pending));
        // Subagents keep their own lists.
        let mut sub = ev(11, "s", todo_write("sub", json!([todo("x", "pending")])));
        sub.agent = Some("a1".into());
        m.push(sub);
        assert_eq!(m.plan(&key("s")).unwrap().items.len(), MAX_PLAN_ITEMS);

        // TaskCreate appends, TaskUpdate patches by id.
        let mut m = Model::default();
        m.push(ev(
            1,
            "t",
            tool_call(
                "c1",
                "TaskCreate",
                json!({"subject": "Design", "activeForm": "Designing"}),
            ),
        ));
        m.push(ev(
            2,
            "t",
            tool_call("c2", "TaskCreate", json!({"description": "Build"})),
        ));
        m.push(ev(
            3,
            "t",
            tool_call("c3", "TaskCreate", json!({"nothing": 1})),
        ));
        assert_eq!(m.tool("c1").unwrap().summary, "+ Design");
        let plan = m.plan(&key("t")).unwrap();
        assert_eq!(
            plan.items
                .iter()
                .map(|i| (i.id.as_str(), i.content.as_str()))
                .collect::<Vec<_>>(),
            [("1", "Design"), ("2", "Build")]
        );
        m.push(ev(
            4,
            "t",
            tool_call(
                "u1",
                "TaskUpdate",
                json!({"taskId": "1", "status": "in_progress"}),
            ),
        ));
        m.push(ev(
            6,
            "t",
            tool_call("u2", "TaskUpdate", json!({"id": 1, "status": "completed"})),
        ));
        m.push(ev(
            7,
            "t",
            tool_call(
                "u3",
                "TaskUpdate",
                json!({"taskId": "9", "status": "completed"}),
            ),
        ));
        m.push(ev(
            8,
            "t",
            tool_call("u4", "TaskUpdate", json!({"taskId": ["x"], "status": 3})),
        ));
        let plan = m.plan(&key("t")).unwrap();
        let d = &plan.items[0];
        assert_eq!(
            (d.status, d.started_ms, d.started_seq, d.done_ms),
            (PlanStatus::Completed, Some(4), Some(4), Some(6))
        );
        assert_eq!(m.tool("u2").unwrap().summary, "✓ Design");
        assert_eq!(plan.items[1].status, PlanStatus::Pending);
        m.push(ev(
            9,
            "t",
            tool_call(
                "u5",
                "TaskUpdate",
                json!({"taskId": "2", "status": "deleted"}),
            ),
        ));
        assert_eq!(m.plan(&key("t")).unwrap().items.len(), 1);
        m.push(ev(
            10,
            "t",
            tool_call("c4", "TaskCreate", json!({"title": "Next"})),
        ));
        assert_eq!(m.plan(&key("t")).unwrap().items[1].id, "2");
        // Claude Code does not reuse the deleted id: its result gives the real one, and updates
        // use it.
        let created = |id: &str, out: &str| EventKind::ToolEnd {
            id: id.into(),
            tool: "TaskCreate".into(),
            ok: true,
            output_preview: out.into(),
            duration_ms: None,
            detail: None,
        };
        m.push(ev(
            11,
            "t",
            created("c4", "Task #3 created successfully: Next"),
        ));
        assert_eq!(m.plan(&key("t")).unwrap().items[1].id, "3");
        m.push(ev(
            12,
            "t",
            tool_call(
                "u6",
                "TaskUpdate",
                json!({"taskId": "3", "status": "in_progress"}),
            ),
        ));
        assert_eq!(
            m.plan(&key("t")).unwrap().items[1].status,
            PlanStatus::InProgress
        );
        // Started mid-session: the id comes from the result (here a JSON object).
        let mut m = Model::default();
        m.push(ev(
            1,
            "m",
            tool_call("c", "TaskCreate", json!({"subject": "Late"})),
        ));
        m.push(ev(
            2,
            "m",
            created("c", r#"{"task":{"id":"7","subject":"Late"}}"#),
        ));
        assert_eq!(m.plan(&key("m")).unwrap().items[0].id, "7");
        // A result without an id keeps the provisional one; a failed create adds nothing.
        m.push(ev(
            3,
            "m",
            tool_call("d", "TaskCreate", json!({"subject": "Odd"})),
        ));
        m.push(ev(4, "m", created("d", "done")));
        m.push(ev(
            5,
            "m",
            tool_call("f", "TaskCreate", json!({"subject": "Nope"})),
        ));
        m.push(ev(6, "m", end_of("f", "TaskCreate", false)));
        assert_eq!(
            m.plan(&key("m"))
                .unwrap()
                .items
                .iter()
                .map(|i| (i.id.as_str(), i.content.as_str()))
                .collect::<Vec<_>>(),
            [("7", "Late"), ("8", "Odd")]
        );
    }

    #[test]
    fn plan_steps_never_share_an_id() {
        let ids = |m: &Model, s: &str| {
            m.plan(&key(s))
                .unwrap()
                .items
                .iter()
                .map(|i| i.id.clone())
                .collect::<Vec<_>>()
        };
        // An id-less step whose fallback ("2") is already taken, and a repeated id.
        let mut m = Model::default();
        m.push(ev(
            1,
            "s",
            todo_write(
                "t1",
                json!([
                    {"id": "2", "content": "a", "status": "completed"},
                    {"content": "b", "status": "pending"},
                    {"id": "2", "content": "c", "status": "pending"}
                ]),
            ),
        ));
        assert_eq!(ids(&m, "s"), ["2", "2#2", "2#3"]);
        // TaskCreate with an id the list already has.
        m.push(ev(
            2,
            "s",
            tool_call("c1", "TaskCreate", json!({"taskId": "2", "subject": "d"})),
        ));
        assert_eq!(ids(&m, "s")[3], "2#4");
    }

    fn edit_call(id: &str, path: &str) -> EventKind {
        tool_call(
            id,
            "Edit",
            json!({"file_path": path, "old_string": "x", "new_string": "y"}),
        )
    }

    #[test]
    fn diffstat_attaches_to_the_right_call() {
        let mut m = Model::default();
        m.push(ev(0, "s", prompt("p")));
        m.push(ev(1, "s", write("/w/a.rs", "one\ntwo\nthree\n")));
        // An unrelated Edit (other file), then the Edit of a.rs, then a Read of a.rs.
        m.push(ev(2, "s", edit_call("other", "/w/b.rs")));
        m.push(ev(3, "s", edit_call("mine", "C:\\w\\a.rs")));
        m.push(ev(
            4,
            "s",
            tool_call("r", "Read", json!({"file_path": "/w/a.rs"})),
        ));
        m.push(ev(5, "s", edit("C:/w/a.rs", "two\n", "2\n2b\n", false)));
        assert_eq!(m.tool("mine").unwrap().diffstat, Some((2, 1)));
        assert!(!m.tool("mine").unwrap().new_file);
        assert_eq!(m.tool("other").unwrap().diffstat, None);
        assert_eq!(m.tool("r").unwrap().diffstat, None);
        let f = &m.files()["C:/w/a.rs"];
        assert_eq!((f.total_added, f.total_removed), (2, 1));
        // A second change of the same file (a re-read) does not attach again.
        m.push(ev(6, "s", write("C:/w/a.rs", "one\n2\n2b\nthree\nfour\n")));
        assert_eq!(m.tool("mine").unwrap().diffstat, Some((2, 1)));
        // Another session's Edit of the same path is not ours.
        m.push(ev(7, "s2", edit_call("theirs", "/w/c.rs")));
        m.push(ev(8, "s", edit("/w/c.rs", "x", "y", false)));
        assert_eq!(m.tool("theirs").unwrap().diffstat, None);
        // A Write of a new file.
        m.push(ev(
            9,
            "s",
            tool_call("w", "Write", json!({"file_path": "/w/n.rs"})),
        ));
        m.push(ev(10, "s", write("/w/n.rs", "a\nb\n")));
        assert_eq!(m.tool("w").unwrap().diffstat, Some((2, 0)));
        assert!(m.tool("w").unwrap().new_file);
        // replace_all counts every occurrence.
        m.push(ev(11, "s", write("/w/r.rs", "k\nk\nk\n")));
        m.push(ev(12, "s", edit_call("all", "/w/r.rs")));
        m.push(ev(13, "s", edit("/w/r.rs", "k", "q", true)));
        assert_eq!(m.tool("all").unwrap().diffstat, Some((3, 3)));
        let files = &m.current_turn(&key("s")).unwrap().files;
        assert_eq!(
            files,
            &vec![
                ("C:/w/a.rs".to_string(), 2, 1),
                ("/w/n.rs".to_string(), 2, 0),
                ("/w/r.rs".to_string(), 3, 3)
            ]
        );
        // A failed call takes its lines back out of the turn and the totals.
        m.push(ev(14, "s", edit_end("all", false)));
        assert_eq!(m.current_turn(&key("s")).unwrap().files.len(), 2);
        assert_eq!(m.files()["/w/r.rs"].total_added, 0);
        assert_eq!(m.tool("all").unwrap().diffstat, Some((3, 3)));
    }

    /// DeepSeek Harness's file tools name the file `path`: their changes get a diffstat, and a
    /// failed one is taken back, as for `file_path`.
    #[test]
    fn harness_file_tools_name_their_target_path() {
        let mut m = Model::default();
        m.push(ev(0, "s", prompt("p")));
        m.push(ev(1, "s", write("/w/a.rs", "one\ntwo\n")));
        m.push(ev(
            2,
            "s",
            tool_call(
                "e1",
                "edit",
                json!({"path": "/w/a.rs", "old_str": "two", "new_str": "2"}),
            ),
        ));
        m.push(ev(2, "s", edit("/w/a.rs", "two", "2", false)));
        assert_eq!(m.tool("e1").unwrap().diffstat, Some((1, 1)));
        assert_eq!(m.current_turn(&key("s")).unwrap().files.len(), 1);
        m.push(ev(3, "s", end_of("e1", "edit", false)));
        assert_eq!(m.files()["/w/a.rs"].content, "one\ntwo\n");
        assert_eq!(m.files()["/w/a.rs"].total_added, 0);
        m.push(ev(
            4,
            "s",
            tool_call("w1", "write", json!({"path": "/w/n.rs", "content": "a\n"})),
        ));
        m.push(ev(4, "s", write("/w/n.rs", "a\n")));
        assert_eq!(m.tool("w1").unwrap().diffstat, Some((1, 0)));
        let target = |tool, input| file_tool_target(tool, &input, None);
        assert_eq!(
            target(
                "str_replace_editor",
                json!({"command": "str_replace", "path": "/w/a.rs"})
            ),
            Some(file_key("/w/a.rs"))
        );
        assert_eq!(
            target(
                "str_replace_editor",
                json!({"command": "view", "path": "/w/a.rs"})
            ),
            None,
            "viewing a file does not change it"
        );
        assert_eq!(
            target("Edit", json!({"file_path": "/w/b.rs", "path": "/w/x"})),
            Some(file_key("/w/b.rs"))
        );
    }

    /// A failed file tool call takes back the change it showed when it started, unless something
    /// changed the file since (live, the re-read from disk); a successful one keeps it.
    #[test]
    fn failed_file_calls_take_their_change_back() {
        let mut m = Model::default();
        m.push(ev(0, "s", prompt("p")));
        m.push(ev(1, "s", write("/w/a.rs", "one\ntwo\n")));
        // A failed Edit (as replayed: nothing re-read): the file is as before.
        m.push(ev(2, "s", edit_call("e1", "/w/a.rs")));
        m.push(ev(2, "s", edit("/w/a.rs", "two", "2", false)));
        assert_eq!(m.files()["/w/a.rs"].content, "one\n2\n");
        m.push(ev(3, "s", edit_end("e1", false)));
        let f = &m.files()["/w/a.rs"];
        assert_eq!(f.content, "one\ntwo\n");
        assert!(f.content_complete);
        assert_eq!((f.added, f.removed), (1, 1), "the revert shows as a change");
        assert_eq!(f.total_added, 0);
        // A denied Write of a file GlassBox never saw: the file is forgotten.
        m.push(ev(
            4,
            "s",
            tool_call("w1", "Write", json!({"file_path": "/w/new.rs"})),
        ));
        m.push(ev(4, "s", write("/w/new.rs", "fresh\n")));
        assert!(m.files().contains_key("/w/new.rs"));
        m.push(ev(5, "s", end_of("w1", "Write", false)));
        assert!(!m.files().contains_key("/w/new.rs"));
        // A failed Write over a known file: back to the old content.
        m.push(ev(
            6,
            "s",
            tool_call("w2", "Write", json!({"file_path": "/w/a.rs"})),
        ));
        m.push(ev(6, "s", write("/w/a.rs", "replaced\n")));
        m.push(ev(7, "s", end_of("w2", "Write", false)));
        assert_eq!(m.files()["/w/a.rs"].content, "one\ntwo\n");
        // Live: the file re-read from disk after the call comes first and is kept.
        m.push(ev(8, "s", edit_call("e2", "/w/a.rs")));
        m.push(ev(8, "s", edit("/w/a.rs", "one", "1", false)));
        m.push(ev(9, "s", write("/w/a.rs", "one\ntwo\nthree\n")));
        m.push(ev(9, "s", edit_end("e2", false)));
        assert_eq!(m.files()["/w/a.rs"].content, "one\ntwo\nthree\n");
        // A change that did not come with the call's start (a re-read) is not taken back.
        m.push(ev(10, "s", edit_call("e3", "/w/a.rs")));
        m.push(ev(10, "s", edit("/w/a.rs", "missing", "x", false)));
        m.push(ev(11, "s", write("/w/a.rs", "one\ntwo\nthree\nfour\n")));
        m.push(ev(11, "s", edit_end("e3", false)));
        assert_eq!(m.files()["/w/a.rs"].content, "one\ntwo\nthree\nfour\n");
        // A successful call keeps its change.
        m.push(ev(12, "s", edit_call("e4", "/w/a.rs")));
        m.push(ev(12, "s", edit("/w/a.rs", "four", "4", false)));
        m.push(ev(13, "s", edit_end("e4", true)));
        assert_eq!(m.files()["/w/a.rs"].content, "one\ntwo\nthree\n4\n");
        // A replay of the log agrees.
        let last = m.events().back().map(|e| e.seq).unwrap();
        let r = m.replay_until(last);
        assert_eq!(r.files()["/w/a.rs"].content, "one\ntwo\nthree\n4\n");
        assert!(!r.files().contains_key("/w/new.rs"));
        // Only the last MAX_FILE_UNDOS running calls keep what they replaced.
        for i in 0..MAX_FILE_UNDOS + 3 {
            let id = format!("h{i}");
            m.push(ev(20, "s", edit_call(&id, &format!("/w/h{i}.rs"))));
            m.push(ev(20, "s", write(&format!("/w/h{i}.rs"), "x\n")));
        }
        assert_eq!(m.file_undos.len(), MAX_FILE_UNDOS);
    }

    #[test]
    fn diffstat_survives_truncated_inputs() {
        let path = "C:\\Users\\someone\\src\\projects\\glassbox-checkout\\crates\\glassbox-core\\src\\model.rs";
        assert!(path.len() > 64);
        let mut m = Model::default();
        m.push(ev(0, "s", prompt("p")));
        let content: String = (0..16).map(|i| format!("line {i}\n")).collect();
        m.push(ev(1, "s", write(path, &content)));
        let edits: Vec<TextEdit> = (0..16)
            .map(|i| TextEdit {
                old: format!("line {i}\n"),
                new: format!("{}\n", "x".repeat(2_000)),
                replace_all: false,
            })
            .collect();
        let input = json!({
            "file_path": path,
            "edits": edits
                .iter()
                .map(|e| json!({"old_string": e.old, "new_string": e.new}))
                .collect::<Vec<_>>(),
        });
        assert!(input.to_string().len() > MAX_TOOL_INPUT_BYTES);
        m.push(ev(2, "s", tool_call("big", "MultiEdit", input)));
        // The stored input lost the path, the target did not.
        assert_ne!(
            m.tool("big")
                .unwrap()
                .input
                .get("file_path")
                .and_then(Value::as_str),
            Some(path)
        );
        m.push(ev(
            3,
            "s",
            EventKind::FileEdit {
                path: path.into(),
                edits,
                language: "rust".into(),
            },
        ));
        assert_eq!(m.tool("big").unwrap().diffstat, Some((16, 16)));
        assert_eq!(
            m.current_turn(&key("s")).unwrap().files,
            vec![(path.to_string(), 16, 16)]
        );
        // The failure undo finds the file too.
        m.push(ev(4, "s", end_of("big", "MultiEdit", false)));
        assert!(m.current_turn(&key("s")).unwrap().files.is_empty());
        assert_eq!(m.files()[&file_key(path)].total_added, 0);

        // A big Write is counted the same live and in a replay.
        let big: String = (0..8_000).map(|i| format!("row {i:05}\n")).collect();
        assert!(big.len() * 2 > EXACT_STAT_BYTES);
        m.push(ev(5, "s", write("/w/big.txt", &big)));
        m.push(ev(
            6,
            "s",
            tool_call("bw", "Write", json!({"file_path": "/w/big.txt"})),
        ));
        let changed = big.replacen("row 02500\n", "row X\nrow Y\n", 1);
        m.push(ev(7, "s", write("/w/big.txt", &changed)));
        assert_eq!(m.tool("bw").unwrap().diffstat, Some((2, 1)));
        let r = m.replay_until(m.last_seq());
        assert_eq!(r.tool("bw").unwrap().diffstat, Some((2, 1)));
        assert_eq!(trimmed_stat("a\nb\nc\n", "a\nc\n"), (0, 1));
        assert_eq!(trimmed_stat("", "a\n"), (1, 0));
        assert_eq!(trimmed_stat("a\na\n", "a\n"), (0, 1));
    }

    fn edit_end(id: &str, ok: bool) -> EventKind {
        end_of(id, "Edit", ok)
    }

    fn usage(cost: f64, model: &str) -> EventKind {
        EventKind::Usage {
            model: Some(model.into()),
            input_tokens: 10,
            output_tokens: 5,
            cache_read_tokens: 1,
            cost_usd: cost,
        }
    }

    #[test]
    fn usage_series_and_windows() {
        let mut m = Model::default();
        m.push(ev(100, "a", usage(0.5, "opus")));
        m.push(ev(200, "a", usage(0.25, "opus")));
        m.push(ev(300, "b", usage(f64::NAN, "sonnet")));
        m.push(ev(400, "a", usage(1.0, "haiku")));
        let series = m.usage_series();
        assert_eq!(series.len(), 4);
        assert!(Arc::ptr_eq(
            series[0].model.as_ref().unwrap(),
            series[1].model.as_ref().unwrap()
        ));
        assert!(series[2].cost_usd == 0.0);
        let u = m.usage_between(100, 200, None);
        assert_eq!((u.requests, u.input_tokens), (2, 20));
        assert!((u.cost_usd - 0.75).abs() < 1e-9);
        assert_eq!(u.last_model.as_deref(), Some("opus"));
        let u = m.usage_between(150, 1_000, Some(&key("a")));
        assert_eq!(u.requests, 2);
        assert!((u.cost_usd - 1.25).abs() < 1e-9);
        assert_eq!(u.last_model.as_deref(), Some("haiku"));
        assert_eq!(m.usage_between(301, 399, None).requests, 0);
        assert_eq!(m.usage_between(0, u64::MAX, Some(&key("b"))).requests, 1);
    }

    /// The usage of the sessions shown stays exact past [`MAX_USAGE_POINTS`] reports: a retired
    /// session with no usage changes nothing, and one with usage takes away all it reported,
    /// dropped reports included.
    #[test]
    fn usage_shown_is_exact_past_the_retained_reports() {
        let mut m = Model::default();
        m.push(ev(1, "idle", prompt("hi")));
        m.push(ev(2, "early", usage(1.0, "haiku")));
        let n = MAX_USAGE_POINTS as u64 + 10;
        for i in 0..n {
            m.push(ev(10 + i, "busy", usage(0.25, "opus")));
        }
        assert_eq!(
            m.usage_series().len(),
            MAX_USAGE_POINTS,
            "some reports dropped"
        );
        #[allow(clippy::cast_precision_loss)]
        let all = 1.0 + 0.25 * n as f64;
        assert!((m.cost_shown() - all).abs() < 1e-6);

        assert!(m.retire_session(&key("idle")));
        assert!(matches!(m.usage_shown(), std::borrow::Cow::Borrowed(_)));
        assert!((m.cost_shown() - all).abs() < 1e-6, "nothing counted left");

        assert!(m.retire_session(&key("early")));
        let shown = m.usage_shown();
        assert_eq!(shown.requests, n);
        assert!(
            (shown.cost_usd - (all - 1.0)).abs() < 1e-6,
            "its dropped report too"
        );
        assert_eq!(shown.last_model.as_deref(), Some("opus"));
        assert!((m.cost_shown() - (all - 1.0)).abs() < 1e-6);
        assert_eq!(m.usage().requests, n + 1, "the running total stays whole");

        // Without a filter, a window of the usage leaves the retired sessions out too.
        m.push(ev(5_000, "early", usage(3.0, "haiku")));
        m.push(ev(5_001, "busy", usage(0.5, "opus")));
        let window = m.usage_between(5_000, 5_001, None);
        assert_eq!(window.requests, 1);
        assert!((window.cost_usd - 0.5).abs() < 1e-9);
        assert_eq!(
            m.usage_between(5_000, 5_001, Some(&key("early"))).requests,
            1
        );
        assert!((m.cost_shown() - (all + 0.5 - 1.0)).abs() < 1e-6);

        assert!(m.restore_session(&key("early")));
        assert!((m.cost_shown() - (all + 3.5)).abs() < 1e-6);
        assert_eq!(m.usage_between(5_000, 5_001, None).requests, 2);
    }

    /// A retired session evicted past [`MAX_SESSIONS`] stays out of what is shown: its usage
    /// does not come back into the totals or into a window without a filter.
    #[test]
    fn an_evicted_retired_session_is_not_counted_again() {
        let mut m = Model::default();
        m.push(ev(1, "off", prompt("hi")));
        m.push(ev(2, "off", usage(5.0, "opus")));
        m.push(ev(3, "on", usage(1.0, "opus")));
        assert!(m.retire_session(&key("off")));
        assert!((m.cost_shown() - 1.0).abs() < 1e-9);
        // Enough newer sessions to evict "off" (the least recently active).
        for k in 0..MAX_SESSIONS as u64 {
            m.push(ev(10 + k, &format!("n{k}"), prompt("x")));
        }
        assert!(!m.sessions().contains_key(&key("off")), "evicted");
        assert!(!m.is_retired(&key("off")));
        assert!((m.cost_shown() - 1.0).abs() < 1e-9, "not counted again");
        let shown = m.usage_shown();
        assert_eq!(shown.requests, 1);
        assert!((shown.cost_usd - 1.0).abs() < 1e-9);
        let window = m.usage_between(0, u64::MAX, None);
        assert_eq!(window.requests, 1);
        assert!((window.cost_usd - 1.0).abs() < 1e-9);
        assert_eq!(m.usage().requests, 2, "the running total stays whole");

        // The chat coming back counts only what it reports from then on.
        m.push(ev(500, "off", usage(2.0, "opus")));
        assert!((m.cost_shown() - 3.0).abs() < 1e-9);
        m.clear();
        m.push(ev(600, "on", usage(1.0, "opus")));
        assert!((m.cost_shown() - 1.0).abs() < 1e-9, "a clear forgets it");
    }

    /// A chat on another backend evicted past [`MAX_SESSIONS`] still counts as unpriced: its
    /// usage stays in what is shown, so it stays in [`Model::unpriced_usage_shown`].
    #[test]
    fn an_evicted_unpriced_session_stays_unpriced() {
        let start = EventKind::SessionStart {
            cwd: None,
            label: "Claude Code".into(),
            transcript_path: None,
            provider: Some(Provider::ClaudeCode),
            backend: Some("DeepSeek".into()),
        };
        let mut m = Model::default();
        m.push(ev(1, "ds", start));
        m.push(ev(2, "ds", usage(5.0, "deepseek-chat")));
        m.push(ev(3, "ds", EventKind::SessionEnd { reason: None }));
        m.push(ev(4, "on", usage(1.0, "opus")));
        assert!(!m.anthropic_priced(&key("ds")));
        let (requests, cost) = m.unpriced_usage_shown();
        assert_eq!(requests, 1);
        assert!((cost - 5.0).abs() < 1e-9);
        // Enough newer sessions to evict "ds" (ended, so the first to go).
        for k in 0..MAX_SESSIONS as u64 {
            m.push(ev(10 + k, &format!("n{k}"), prompt("x")));
        }
        assert!(!m.sessions().contains_key(&key("ds")), "evicted");
        assert!((m.cost_shown() - 6.0).abs() < 1e-9, "still in the total");
        let (requests, cost) = m.unpriced_usage_shown();
        assert_eq!(requests, 1, "still unpriced");
        assert!((cost - 5.0).abs() < 1e-9);

        // An Anthropic-priced chat evicted adds nothing unpriced.
        for k in 0..MAX_SESSIONS as u64 {
            m.push(ev(1_000 + k, &format!("m{k}"), prompt("x")));
        }
        assert!(!m.sessions().contains_key(&key("on")), "evicted");
        assert_eq!(m.unpriced_usage_shown().0, 1);
        m.clear();
        assert_eq!(m.unpriced_usage_shown(), (0, 0.0), "a clear forgets it");
    }

    #[test]
    fn a_retired_session_leaves_the_aggregates_until_restored() {
        let mut m = Model::default();
        m.push(ev(100, "a", prompt("tidy")));
        m.push(ev(150, "a", usage(0.5, "opus")));
        m.push(ev(200, "b", prompt("ship")));
        m.push(ev(250, "b", usage(2.0, "opus")));
        m.push(ev(300, "b", attention(AttentionKind::Permission)));
        assert!(!m.has_retired());
        assert!(matches!(m.usage_shown(), std::borrow::Cow::Borrowed(_)));
        assert_eq!(m.active_session().map(|s| s.key.as_str()), Some("b"));
        assert_eq!(m.global_run_state(None, 400).0.kind, RunKind::NeedsYou);

        let rev = m.retired_rev();
        assert!(m.retire_session(&key("b")));
        assert!(!m.retire_session(&key("b")), "already retired");
        assert!(
            !m.retire_session(&key("nobody")),
            "an unknown session has nothing to count"
        );
        assert_ne!(m.retired_rev(), rev);
        assert!(m.is_retired(&key("b")) && m.has_retired());
        // Its events and state stay, but nothing counts it.
        assert!(m.sessions().contains_key(&key("b")));
        assert_eq!(kind_at(&m, "b", 400), RunKind::NeedsYou);
        assert_eq!(m.active_session().map(|s| s.key.as_str()), Some("a"));
        let (v, urgent) = m.global_run_state(None, 400);
        assert_eq!((v.session.as_str(), urgent), ("a", 0));
        assert_eq!(
            m.global_run_state(Some(&key("b")), 400).0.kind,
            RunKind::NeedsYou,
            "asked for by name, it still answers"
        );
        let shown = m.usage_shown();
        assert_eq!(shown.requests, 1);
        assert!((shown.cost_usd - 0.5).abs() < 1e-9);
        assert_eq!(m.usage().requests, 2, "the running total stays whole");
        assert!(m.counts_session(None, &key("a")) && !m.counts_session(None, &key("b")));
        assert!(m.counts_session(Some(&key("b")), &key("b")));
        assert!(!m.counts_session(Some(&key("b")), &key("a")));
        // A replay of the model keeps it out too.
        let replay = m.replay_until(m.last_seq());
        assert!(replay.is_retired(&key("b")));
        assert_eq!(replay.active_session().map(|s| s.key.as_str()), Some("a"));

        // Restored, it counts again.
        let rev = m.retired_rev();
        assert!(m.restore_session(&key("b")));
        assert!(!m.restore_session(&key("b")));
        assert_ne!(m.retired_rev(), rev);
        assert_eq!(m.active_session().map(|s| s.key.as_str()), Some("b"));
        assert_eq!(m.global_run_state(None, 400).1, 1);
        assert_eq!(m.usage_shown().requests, 2);

        // A clear forgets what was retired, and its revision still moves on.
        m.retire_session(&key("a"));
        let rev = m.retired_rev();
        m.clear();
        assert!(!m.has_retired());
        assert_ne!(m.retired_rev(), rev);
    }

    #[test]
    fn turns_plans_and_series_are_bounded() {
        let mut m = Model::default();
        for k in 0..(MAX_TURNS as u64 + 10) {
            m.push(ev(k, "s", prompt(&"p".repeat(1_000))));
        }
        assert_eq!(m.turns().len(), MAX_TURNS);
        assert!(
            m.turns()
                .iter()
                .all(|t| t.prompt.chars().count() <= MAX_TURN_PROMPT_CHARS)
        );
        assert_eq!(m.turns()[0].end_ms, Some(10));
        for k in 0..(MAX_PLANS as u64 + 5) {
            m.push(ev(
                1_000 + k,
                &format!("p{k}"),
                todo_write(&format!("t{k}"), json!([todo(&"x".repeat(500), "pending")])),
            ));
        }
        assert_eq!(m.plans.len(), MAX_PLANS);
        assert!(m.plan(&key("p0")).is_none());
        let last = format!("p{}", MAX_PLANS + 4);
        let item = &m.plan(&key(&last)).unwrap().items[0];
        assert_eq!(item.content.chars().count(), MAX_PLAN_TEXT_CHARS);
        for k in 0..(MAX_USAGE_POINTS as u64 + 7) {
            m.push(ev(5_000 + k, "s", usage(0.01, "m")));
        }
        assert_eq!(m.usage_series().len(), MAX_USAGE_POINTS);
        assert_eq!(m.usage_series()[0].ts_ms, 5_007);
        // Turn files are capped too.
        let mut m = Model::default();
        m.push(ev(0, "s", prompt("many files")));
        for k in 0..(MAX_TURN_FILES + 3) {
            let path = format!("/f{k}.rs");
            m.push(ev(
                1,
                "s",
                tool_call(&format!("w{k}"), "Write", json!({"file_path": path})),
            ));
            m.push(ev(1, "s", write(&path, "x\n")));
        }
        assert_eq!(
            m.current_turn(&key("s")).unwrap().files.len(),
            MAX_TURN_FILES
        );
        // Reset clears it all.
        m.push(ev(2, "s", usage(0.1, "m")));
        m.push(ev(3, "s", EventKind::Reset));
        assert!(m.turns().is_empty() && m.usage_series().is_empty() && m.plans.is_empty());
    }

    #[test]
    fn replay_reproduces_run_state_turns_and_plans() {
        let mut m = Model::default();
        let mut events = script();
        events.extend([
            ev(20, "s", prompt("next")),
            ev(
                21,
                "s",
                todo_write(
                    "td",
                    json!([todo("A", "in_progress"), todo("B", "pending")]),
                ),
            ),
            ev(22, "s", edit_call("e1", "a.rs")),
            ev(23, "s", edit("a.rs", "b()", "c()\nd()", false)),
            ev(24, "s", edit_end("e1", true)),
            ev(
                25,
                "s",
                tool_call("w2", "Write", json!({"file_path": "a.rs"})),
            ),
            ev(26, "s", write("a.rs", "fn z() {}\nfn y() {}\n")),
            ev(27, "s", attention(AttentionKind::Permission)),
            ev(28, "s", end_of("w2", "Write", true)),
            ev(29, "s", usage(0.2, "opus")),
            ev(30, "s", tool_start("bad")),
            ev(31, "s", tool_end("bad", false)),
            ev(32, "s", turn_end()),
            ev(
                33,
                "s",
                tool_call("tc", "TaskCreate", json!({"subject": "T"})),
            ),
            ev(
                34,
                "s",
                EventKind::ToolEnd {
                    id: "tc".into(),
                    tool: "TaskCreate".into(),
                    ok: true,
                    output_preview: "Task #4 created".into(),
                    duration_ms: None,
                    detail: None,
                },
            ),
            Event::new(35, Origin::McpClient, key("mcp:1"), tool_start("m0")),
            Event::new(36, Origin::McpClient, key("mcp:1"), tool_end("m0", true)),
            ev(40, "mcp", tool_start("m1")),
        ]);
        for e in events {
            m.push(e);
        }
        assert!(m.tool("w2").unwrap().diffstat.is_some());
        let r = m.replay_until(m.last_seq());
        assert_same_state(&m, &r);
        assert_eq!(m.plan(&key("s")).unwrap().items.last().unwrap().id, "4");
        for now in [
            40,
            36 + IMPLICIT_SETTLE_MS,
            40 + QUIET_AFTER_MS,
            32 + DONE_FADES_AFTER_MS,
        ] {
            assert_eq!(m.global_run_state(None, now), r.global_run_state(None, now));
            for k in m.sessions().keys() {
                assert_eq!(m.run_state(k, now), r.run_state(k, now));
            }
        }
        // Advancing a replay step by step agrees too.
        let mut base = m.replay_until(1);
        for seq in 2..=m.last_seq() {
            assert!(m.replay_advance(&mut base, seq));
        }
        assert_same_state(&m, &base);
    }

    #[test]
    fn tool_details_reach_calls_and_are_bounded() {
        use crate::event::{AgentDetail, FetchDetail};
        let fetch_end = |id: &str, answer: &str| EventKind::ToolEnd {
            id: id.into(),
            tool: "WebFetch".into(),
            ok: true,
            output_preview: String::new(),
            duration_ms: None,
            detail: Some(Arc::new(ToolDetail::Fetch(FetchDetail {
                url: "https://a.example/".into(),
                answer: answer.into(),
                ..FetchDetail::default()
            }))),
        };
        let mut m = Model::new(DEFAULT_CAPACITY);
        // The end before its start (separate hook processes): the late start keeps the detail.
        m.push(ev(10, "s", fetch_end("f1", &"x".repeat(5_000))));
        let before = m.retained_bytes();
        assert!(
            before > 5_000,
            "the detail counts toward the event log's bytes"
        );
        m.push(ev(
            9,
            "s",
            EventKind::ToolStart {
                id: "f1".into(),
                tool: "WebFetch".into(),
                summary: String::new(),
                input: json!({"url": "https://a.example/"}),
            },
        ));
        let call = m.tool("f1").unwrap();
        assert!(
            matches!(call.detail.as_deref(), Some(ToolDetail::Fetch(f)) if f.answer.len() == 5_000)
        );
        assert_eq!(m.tool_calls().len(), 1);

        // Agent links are not research: kept past the research budget.
        let agent_end = EventKind::ToolEnd {
            id: "task".into(),
            tool: "Agent".into(),
            ok: true,
            output_preview: String::new(),
            duration_ms: None,
            detail: Some(Arc::new(ToolDetail::Agent(AgentDetail {
                agent_id: "ag".into(),
                status: None,
            }))),
        };
        m.push(ev(11, "s", agent_end));
        for i in 0..(MAX_TOOL_DETAILS + 5) {
            m.push(ev(20 + i as u64, "s", fetch_end(&format!("g{i}"), "a")));
        }
        let research = m
            .tool_calls()
            .iter()
            .filter(|t| t.detail.as_deref().is_some_and(|d| d.agent_id().is_none()))
            .count();
        assert_eq!(research, MAX_TOOL_DETAILS);
        assert!(
            m.tool("f1").unwrap().detail.is_none(),
            "the oldest dropped theirs"
        );
        assert_eq!(m.tool("task").unwrap().agent_link(), Some("ag"));
        assert_eq!(
            m.agent_call(&key("s"), "ag").map(|t| t.id.as_str()),
            Some("task")
        );
        assert!(m.agent_call(&key("s"), "other").is_none());
        // A replay rebuilds the same details from the log.
        let r = m.replay_until(m.last_seq());
        assert_eq!(r.tool("task").unwrap().agent_link(), Some("ag"));
    }

    fn picture_event(session: &str, call: &str, ts: u64, bytes: usize, tag: u8) -> Event {
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        b.resize(bytes.max(9), tag);
        Event::new(
            ts,
            Origin::ClaudeCode,
            SessionKey::new(session),
            EventKind::Picture {
                id: call.into(),
                file: None,
                image: Image::new(b).expect("a picture").into(),
            },
        )
    }

    #[test]
    fn pictures_are_bounded_and_never_push_events_out() {
        let mut m = Model::new(1_000);
        let big = 3 * 1024 * 1024;
        for i in 0..6_u8 {
            m.push(picture_event(
                "s",
                &format!("t{i}"),
                1_000 + u64::from(i),
                big,
                i,
            ));
        }
        assert_eq!(m.pictures().len(), MAX_PICTURE_BYTES / big);
        assert_eq!(m.events().len(), 6);
        assert!(m.retained_bytes() < 10_000, "the log only points at them");
        // What the model let go of is gone from the log too.
        let alive = |m: &Model| {
            m.events()
                .iter()
                .filter(|e| matches!(&e.kind, EventKind::Picture { image, .. } if image.get().is_some()))
                .count()
        };
        assert_eq!(alive(&m), m.pictures().len());
        for i in 0..40_u8 {
            m.push(picture_event("s", &format!("u{i}"), 2_000, 64, i));
        }
        assert_eq!(m.pictures().len(), MAX_PICTURES);
        m.clear();
        assert!(m.pictures().is_empty());
    }

    #[test]
    fn the_same_picture_from_two_calls_or_two_sources_is_one() {
        let named = |mut e: Event, name: &str| {
            if let EventKind::Picture { file, .. } = &mut e.kind {
                *file = Some(name.into());
            }
            e
        };
        let calls = |m: &Model| {
            m.pictures()
                .iter()
                .map(|p| (p.call.clone(), p.file.clone()))
                .collect::<Vec<_>>()
        };
        // Rendered to a file, then opened by the agent.
        let mut m = Model::new(100);
        m.push(named(picture_event("s", "render", 1_000, 64, 1), "sky.png"));
        m.push(picture_event("s", "read", 2_000, 64, 1));
        assert_eq!(calls(&m), [("render".into(), Some("sky.png".into()))]);
        // Opened again after another one: it is the newest again, under its name.
        m.push(picture_event("s", "shot", 3_000, 64, 2));
        m.push(picture_event("s", "read2", 4_000, 64, 1));
        assert_eq!(
            calls(&m),
            [
                ("shot".into(), None),
                ("read2".into(), Some("sky.png".into()))
            ]
        );
        // Another chat's is its own.
        m.push(picture_event("t", "x", 4_000, 64, 1));
        assert_eq!(m.pictures().len(), 3);
        // The relay's and the hook's, whichever comes first.
        for relay_first in [true, false] {
            let mut m = Model::new(100);
            let mut relay = picture_event("proxy:blender", "blender:7", 1_000, 64, 1);
            relay.origin = Origin::Proxy;
            let hook = picture_event("s", "toolu", 1_020, 64, 1);
            let both = if relay_first {
                [relay, hook]
            } else {
                [hook, relay]
            };
            both.into_iter().for_each(|e| {
                m.push(e);
            });
            assert_eq!(calls(&m), [("toolu".into(), None)], "{relay_first}");
        }
    }

    /// The same picture again, told by the relay and the hook each time: always one, in a replay
    /// as live.
    #[test]
    fn a_repeated_picture_told_by_two_sources_stays_one() {
        for relay_first in [true, false] {
            let mut m = Model::new(100);
            for (round, at) in [(1, 1_000), (2, 20_000), (3, 40_000)] {
                let mut relay =
                    picture_event("proxy:blender", &format!("blender:{round}"), at, 64, 1);
                relay.origin = Origin::Proxy;
                let hook = picture_event("s", &format!("t{round}"), at + 20, 64, 1);
                let both = if relay_first {
                    [relay, hook]
                } else {
                    [hook, relay]
                };
                for e in both {
                    m.push(e);
                }
                if round == 2 {
                    m.push(picture_event("s", "other", at + 50, 64, 2));
                }
                let live: Vec<_> = m.pictures().iter().map(|p| p.call.clone()).collect();
                let want: &[&str] = match round {
                    1 => &["t1"],
                    2 => &["t1", "other"],
                    _ => &["other", "t3"],
                };
                assert_eq!(live, want, "{relay_first}");
                let then = m.replay_until(m.last_seq());
                let then: Vec<_> = then.pictures().iter().map(|p| p.call.clone()).collect();
                assert_eq!(then, live, "{relay_first}");
            }
        }
    }

    #[test]
    fn a_picture_told_twice_is_kept_once_and_replays_show_their_time() {
        let mut m = Model::new(100);
        let first = m.push(picture_event("s", "t1", 1_000, 64, 1));
        m.push(picture_event("s", "t1", 1_001, 64, 1));
        m.push(picture_event("s", "t1", 1_002, 64, 2));
        assert_eq!(m.pictures().len(), 2);
        let then = m.replay_until(first);
        assert_eq!(then.pictures().len(), 1);
        assert!(Arc::ptr_eq(
            &then.pictures()[0].image,
            &m.pictures()[0].image
        ));
        // Written out and read back, an event has no picture.
        let e = m.events().back().expect("an event");
        let text = serde_json::to_string(e).expect("json");
        assert!(text.len() < 400, "{text}");
        let back: Event = serde_json::from_str(&text).expect("read back");
        assert!(matches!(back.kind, EventKind::Picture { image, .. } if image.get().is_none()));
    }
}
