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
//! Model::active_session(&self) -> Option<&Session>               // most recent activity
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
//! [`Model::replay_advance`], [`Model::retained_bytes`], [`file_key`], [`MAX_SESSIONS`],
//! [`MAX_AGENTS_PER_SESSION`], [`MAX_DIFF_LINES`], [`MAX_TERMINAL_OUTPUT_BYTES`],
//! [`MAX_TRANSCRIPT_TEXT_BYTES`], [`MAX_RETAINED_EVENT_BYTES`], [`MAX_RETAINED_FILE_BYTES`],
//! [`MAX_TOOL_INPUT_BYTES`].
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
//!   [`MAX_TOOL_INPUT_BYTES`] each, and transcript / terminal text by a total budget.
//! * A `ToolEnd` (or `CommandOutput`) that arrives before its start creates a placeholder; the late
//!   start completes that entry instead of adding a second one.
//! * An edit that does not apply to a file whose full content is known (the old text is missing)
//!   changes nothing: the tool fails, or the file changed outside Claude and the next re-read
//!   brings the truth.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value;
use similar::{DiffTag, TextDiff};

use crate::event::{Event, EventKind, Level, Origin, SessionKey, TextEdit};
use crate::normalize::truncate_value;
use crate::scene::{ApplySummary, SceneOp, SceneState, Shape};

pub const DEFAULT_CAPACITY: usize = 5_000;
/// Bound on retained tool calls.
pub const MAX_TOOL_CALLS: usize = 2_000;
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
/// Bound on subagents remembered per session.
pub const MAX_AGENTS_PER_SESSION: usize = 256;
/// Bound on `FileState::last_diff` lines.
pub const MAX_DIFF_LINES: usize = 400;
/// Bound on each of a terminal entry's stdout / stderr (the tail is kept).
pub const MAX_TERMINAL_OUTPUT_BYTES: usize = 64 * 1024;
/// Bound on one transcript entry's text (later batches are dropped once reached).
pub const MAX_TRANSCRIPT_TEXT_BYTES: usize = 128 * 1024;
/// Bound on the approximate bytes held by the event log; the oldest events are evicted beyond it
/// (the newest event is always kept).
pub const MAX_RETAINED_EVENT_BYTES: usize = 64 * 1024 * 1024;
/// Bound on file contents plus edit snippets kept in derived state; the least recently changed
/// files are evicted beyond it.
pub const MAX_RETAINED_FILE_BYTES: usize = 64 * 1024 * 1024;
/// Bound on the JSON size of one [`ToolCall::input`] (the full input stays in the event).
pub const MAX_TOOL_INPUT_BYTES: usize = 4 * 1024;
/// Bound on the total text of all transcript entries (oldest entries evicted).
const MAX_TRANSCRIPT_TOTAL_BYTES: usize = 8 * 1024 * 1024;
/// Bound on the total command text and output of all terminal entries (oldest evicted).
const MAX_TERMINAL_TOTAL_BYTES: usize = 8 * 1024 * 1024;
/// Approximate fixed cost of one stored event, for the byte budget.
const EVENT_OVERHEAD_BYTES: usize = 160;
/// Bound on a terminal entry's command text.
const MAX_COMMAND_BYTES: usize = 16 * 1024;
/// Context lines around each change in `last_diff`.
const DIFF_CONTEXT: usize = 3;
/// Upper bound on time spent diffing one change (the diff degrades gracefully after it).
const DIFF_TIMEOUT: Duration = Duration::from_millis(250);

/// A subagent in a session's agent tree.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentNode {
    pub id: String,
    pub agent_type: Option<String>,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub tool_count: u32,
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
    pub ended: bool,
    pub agents: Vec<AgentNode>,
    pub tool_count: u32,
    pub error_count: u32,
}

/// A tool call, correlated from start to end.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub tool: String,
    pub summary: String,
    pub input: Value,
    pub session: SessionKey,
    pub agent: Option<String>,
    pub origin: Origin,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    /// `None` while running.
    pub ok: Option<bool>,
    pub output_preview: String,
    pub duration_ms: Option<u64>,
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

/// Event store + derived state.
#[derive(Clone)]
pub struct Model {
    capacity: usize,
    events: VecDeque<Event>,
    /// Approximate bytes held by `events` (see [`event_weight`]).
    retained_bytes: usize,
    next_seq: u64,
    /// Identifies this event log; changes on `clear()`, so replays built before can be told apart.
    log_id: u64,
    /// Set on models built by [`Model::replay_until`].
    replay: Option<ReplayState>,
    /// (session, id) of tool calls created by an early `ToolEnd`, awaiting their `ToolStart`.
    orphan_tool_ends: HashSet<(SessionKey, String)>,
    /// (session, id) of terminal entries created by an early `CommandOutput`.
    orphan_outputs: HashSet<(SessionKey, String)>,
    sessions: BTreeMap<SessionKey, Session>,
    tool_calls: VecDeque<ToolCall>,
    files: HashMap<String, FileState>,
    terminal: VecDeque<TerminalEntry>,
    transcript: VecDeque<TranscriptEntry>,
    scene: SceneState,
    last_scene_summary: Option<ApplySummary>,
    usage: UsageTotals,
    status: Option<StatusLine>,
    preview: Option<PreviewState>,
    /// For files whose content is only known as edit snippets: the `new` snippets of the last
    /// edit, used to locate the change once the full content arrives.
    edit_snippets: HashMap<String, Vec<String>>,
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
        Self {
            capacity: capacity.max(1),
            events: VecDeque::new(),
            retained_bytes: 0,
            next_seq: 1,
            log_id: next_log_id(),
            replay: None,
            orphan_tool_ends: HashSet::new(),
            orphan_outputs: HashSet::new(),
            sessions: BTreeMap::new(),
            tool_calls: VecDeque::new(),
            files: HashMap::new(),
            terminal: VecDeque::new(),
            transcript: VecDeque::new(),
            scene: SceneState::new(),
            last_scene_summary: None,
            usage: UsageTotals::default(),
            status: None,
            preview: None,
            edit_snippets: HashMap::new(),
        }
    }

    /// Maximum number of retained events.
    pub fn capacity(&self) -> usize {
        self.capacity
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
        self.retained_bytes = self.retained_bytes.saturating_add(event_weight(&ev));
        self.events.push_back(ev);
        while self.events.len() > 1
            && (self.events.len() > self.capacity || self.retained_bytes > MAX_RETAINED_EVENT_BYTES)
        {
            if let Some(old) = self.events.pop_front() {
                self.retained_bytes = self.retained_bytes.saturating_sub(event_weight(&old));
            }
        }
    }

    /// Approximate bytes held by the event log (bounded by [`MAX_RETAINED_EVENT_BYTES`]).
    pub fn retained_bytes(&self) -> usize {
        self.retained_bytes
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
    pub fn sessions(&self) -> &BTreeMap<SessionKey, Session> {
        &self.sessions
    }
    pub fn active_session(&self) -> Option<&Session> {
        self.sessions.values().max_by_key(|s| s.last_ms)
    }
    pub fn tool_calls(&self) -> &VecDeque<ToolCall> {
        &self.tool_calls
    }
    pub fn tool(&self, id: &str) -> Option<&ToolCall> {
        self.tool_calls.iter().rev().find(|t| t.id == id)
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
        let mut m = Model::new(self.capacity);
        m.replay = Some(ReplayState {
            source: self.log_id,
            pending_diffs: HashMap::new(),
        });
        let end = self.events.partition_point(|e| e.seq <= seq);
        for e in self.events.range(..end) {
            m.push_with_seq(e.clone());
        }
        m.finish_deferred_diffs();
        m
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
        for e in self.events.range(start..end.max(start)) {
            base.push_with_seq(e.clone());
        }
        base.finish_deferred_diffs();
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

    /// Drops all events and derived state. Sequence numbers keep increasing.
    pub fn clear(&mut self) {
        let next_seq = self.next_seq;
        *self = Model::new(self.capacity);
        self.next_seq = next_seq;
    }

    /// Clears derived state but keeps the event log (the `Reset` event).
    fn reset_derived(&mut self, ts_ms: u64) {
        self.sessions.clear();
        self.tool_calls.clear();
        self.files.clear();
        self.terminal.clear();
        self.transcript.clear();
        // Clearing through an op keeps the scene revision monotonic for GPU caches.
        self.scene.apply_all(&[SceneOp::Clear], ts_ms);
        self.last_scene_summary = None;
        self.usage = UsageTotals::default();
        self.status = None;
        self.preview = None;
        self.edit_snippets.clear();
        self.orphan_tool_ends.clear();
        self.orphan_outputs.clear();
        if let Some(r) = self.replay.as_mut() {
            r.pending_diffs.clear();
        }
    }

    // ------------------------------------------------------------------------------------------
    // Derived state
    // ------------------------------------------------------------------------------------------

    fn apply(&mut self, ev: &Event) {
        if matches!(ev.kind, EventKind::Reset) {
            self.reset_derived(ev.ts_ms);
            return;
        }
        self.touch_session(ev);
        match &ev.kind {
            EventKind::SessionStart { cwd, label } => {
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    s.label.clone_from(label);
                    if cwd.is_some() {
                        s.cwd.clone_from(cwd);
                    }
                    s.origin = ev.origin;
                    s.ended = false;
                }
            }
            EventKind::SessionEnd { .. } => {
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    s.ended = true;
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
                });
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
                let key = (ev.session.clone(), id.clone());
                if self.orphan_tool_ends.remove(&key)
                    && let Some(t) = self
                        .tool_calls
                        .iter_mut()
                        .rev()
                        .find(|t| t.id == *id && t.session == ev.session)
                {
                    // The end arrived first (pre and post hooks run in separate processes):
                    // complete that entry rather than adding a second, forever-running one.
                    t.tool.clone_from(tool);
                    t.summary.clone_from(summary);
                    t.input = truncate_value(input, MAX_TOOL_INPUT_BYTES);
                    t.started_ms = t.started_ms.min(ev.ts_ms);
                    if t.agent.is_none() {
                        t.agent.clone_from(&ev.agent);
                    }
                    if let Some(end) = t.ended_ms {
                        let span = end.saturating_sub(t.started_ms);
                        t.duration_ms = Some(t.duration_ms.map_or(span, |d| d.max(span)));
                    }
                    return;
                }
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    s.tool_count = s.tool_count.saturating_add(1);
                    if let Some(agent) = &ev.agent {
                        let node = agent_node(s, agent, ev.ts_ms);
                        node.tool_count = node.tool_count.saturating_add(1);
                    }
                }
                self.tool_calls.push_back(ToolCall {
                    id: id.clone(),
                    tool: tool.clone(),
                    summary: summary.clone(),
                    input: truncate_value(input, MAX_TOOL_INPUT_BYTES),
                    session: ev.session.clone(),
                    agent: ev.agent.clone(),
                    origin: ev.origin,
                    started_ms: ev.ts_ms,
                    ended_ms: None,
                    ok: None,
                    output_preview: String::new(),
                    duration_ms: None,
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
            } => self.apply_tool_end(ev, id, tool, *ok, output_preview, *duration_ms),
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
            EventKind::SubagentStart {
                agent_id,
                agent_type,
            } => {
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    let node = agent_node(s, agent_id, ev.ts_ms);
                    if agent_type.is_some() {
                        node.agent_type.clone_from(agent_type);
                    }
                    node.ended_ms = None;
                }
            }
            EventKind::SubagentStop { agent_id } => {
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    let node = agent_node(s, agent_id, ev.ts_ms);
                    node.ended_ms = Some(ev.ts_ms);
                }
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
            EventKind::Reset => {}
        }
    }

    /// Creates the event's session if needed and updates its activity time.
    fn touch_session(&mut self, ev: &Event) {
        if let Some(s) = self.sessions.get_mut(&ev.session) {
            s.last_ms = s.last_ms.max(ev.ts_ms);
            return;
        }
        let label = match ev.origin {
            Origin::ClaudeCode => "Claude Code",
            Origin::McpClient => "MCP client",
            Origin::Proxy => "proxy",
            Origin::Telemetry => "telemetry",
            Origin::Demo => "demo",
        };
        self.sessions.insert(
            ev.session.clone(),
            Session {
                key: ev.session.clone(),
                origin: ev.origin,
                label: label.to_string(),
                cwd: None,
                started_ms: ev.ts_ms,
                last_ms: ev.ts_ms,
                ended: false,
                agents: Vec::new(),
                tool_count: 0,
                error_count: 0,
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
                    self.sessions.remove(&k);
                }
                None => break,
            }
        }
    }

    fn apply_tool_end(
        &mut self,
        ev: &Event,
        id: &str,
        tool: &str,
        ok: bool,
        output_preview: &str,
        duration_ms: Option<u64>,
    ) {
        if !ok && let Some(s) = self.sessions.get_mut(&ev.session) {
            s.error_count = s.error_count.saturating_add(1);
        }
        let found = self
            .tool_calls
            .iter()
            .rposition(|t| t.id == id && t.ok.is_none())
            .or_else(|| self.tool_calls.iter().rposition(|t| t.id == id));
        let idx = match found {
            Some(i) => i,
            None => {
                if let Some(s) = self.sessions.get_mut(&ev.session) {
                    s.tool_count = s.tool_count.saturating_add(1);
                    if let Some(agent) = &ev.agent {
                        let node = agent_node(s, agent, ev.ts_ms);
                        node.tool_count = node.tool_count.saturating_add(1);
                    }
                }
                let started = duration_ms.map_or(ev.ts_ms, |d| ev.ts_ms.saturating_sub(d));
                self.tool_calls.push_back(ToolCall {
                    id: id.to_string(),
                    tool: tool.to_string(),
                    summary: String::new(),
                    input: Value::Null,
                    session: ev.session.clone(),
                    agent: ev.agent.clone(),
                    origin: ev.origin,
                    started_ms: started,
                    ended_ms: None,
                    ok: None,
                    output_preview: String::new(),
                    duration_ms: None,
                });
                while self.tool_calls.len() > MAX_TOOL_CALLS {
                    self.tool_calls.pop_front();
                }
                self.note_orphan_tool_end(&ev.session, id);
                self.tool_calls.len() - 1
            }
        };
        if let Some(t) = self.tool_calls.get_mut(idx) {
            t.ended_ms = Some(ev.ts_ms);
            t.ok = Some(ok);
            t.output_preview = output_preview.to_string();
            t.duration_ms = duration_ms.or(Some(ev.ts_ms.saturating_sub(t.started_ms)));
        }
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
        });
    }

    fn push_transcript(&mut self, entry: TranscriptEntry) {
        self.transcript.push_back(entry);
        while self.transcript.len() > MAX_TRANSCRIPT_ENTRIES {
            self.transcript.pop_front();
        }
        self.trim_transcript();
    }

    /// Evicts the oldest transcript entries beyond [`MAX_TRANSCRIPT_TOTAL_BYTES`].
    fn trim_transcript(&mut self) {
        let mut total: usize = self.transcript.iter().map(|t| t.text.len()).sum();
        while total > MAX_TRANSCRIPT_TOTAL_BYTES && self.transcript.len() > 1 {
            if let Some(t) = self.transcript.pop_front() {
                total -= t.text.len();
            }
        }
    }

    /// Evicts the oldest terminal entries beyond [`MAX_TERMINAL_TOTAL_BYTES`].
    fn trim_terminal(&mut self) {
        let size = |t: &TerminalEntry| t.command.len() + t.stdout.len() + t.stderr.len();
        let mut total: usize = self.terminal.iter().map(size).sum();
        while total > MAX_TERMINAL_TOTAL_BYTES && self.terminal.len() > 1 {
            if let Some(t) = self.terminal.pop_front() {
                total -= size(&t);
            }
        }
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
        let old = std::mem::replace(&mut f.content, content);
        f.content_complete = complete;
        f.writes = f.writes.saturating_add(1);
        if let Some(root) = preview_root {
            f.preview_root = Some(root.to_string());
        }
        let (change, pending) = describe_change(plan, old, &f.content, defer);
        finish_change(f, change, ev);
        self.set_pending_diff(&key, pending);
        self.evict_files(&key);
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
        let known = self.files.get(&key).filter(|f| f.content_complete);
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
        self.evict_files(&key);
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
        while self.files.len() > MAX_FILES || bytes > MAX_RETAINED_FILE_BYTES {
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

/// Finds or creates an agent node, bounding the per-session list.
fn agent_node<'a>(s: &'a mut Session, id: &str, ts_ms: u64) -> &'a mut AgentNode {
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
fn clip_event_payload(ev: &mut Event) {
    if let EventKind::FileWrite { content, .. } = &mut ev.kind {
        if content.contains('\r') {
            *content = content.replace("\r\n", "\n");
        }
        let mut end = MAX_FILE_BYTES + 1;
        while end < content.len() && !content.is_char_boundary(end) {
            end += 1;
        }
        if end < content.len() {
            content.truncate(end);
        }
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
        SceneOp::Remove { ids, tag } => {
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
        EventKind::SessionStart { cwd, label } => opt_len(cwd.as_ref()) + label.len(),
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
            ..
        } => id.len() + tool.len() + output_preview.len(),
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
        EventKind::Reset => 0,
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

fn normalize_newlines(s: &str) -> String {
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
fn apply_edits(content: &str, edits: &[TextEdit]) -> Option<String> {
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
    fn sessions_and_agents() {
        let mut m = Model::default();
        m.push(ev(
            10,
            "s",
            EventKind::SessionStart {
                cwd: Some("/w".into()),
                label: "Claude Code".into(),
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
}
