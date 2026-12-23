//! Turns a recorded Claude Code session transcript
//! (`~/.claude/projects/<project>/<session>.jsonl`) into the hook payloads Claude Code's hooks
//! would have sent live, as [`Step`]s. `glassbox replay` sends them to the app; the app's
//! [`backfill`] uses them to show the history of a chat turned on with `/glassbox on`.
//!
//! The conversion is pure (no clock, no app, no file other than the transcript and its
//! subagents' transcripts), streams the files line by line ([`Replay`] yields each line's steps as
//! soon as it is read) and never fails on their content: lines it does not understand are counted
//! in [`ReplayStats`] and skipped.
//!
//! # Subagents
//!
//! Claude Code keeps each subagent's transcript in `<session>/subagents/agent-<id>.jsonl` next to
//! `<session>.jsonl` (with `agent-<id>.meta.json` naming its type). [`open_file`] reads those
//! files along with the session's own (at most [`MAX_SUBAGENT_FILES`], the most recently changed)
//! and merges their lines by `timestamp`, so subagent calls appear where they happened; see
//! [`ReplayOptions::include_subagents`]. A line of a subagent file is attributed to the subagent
//! the file is named after when it does not say (`agentId`) itself.
//!
//! # Mapping
//!
//! * A `user` line whose content is text a person typed becomes `UserPromptSubmit` (`prompt`).
//!   Each text block is read on its own: the elements Claude Code wraps its own context in
//!   (`<system-reminder>…</system-reminder>` before the desktop app's first prompt, …) are
//!   dropped and the rest is the prompt; pasted content (`<pasted_content …>…`) shows as its
//!   text, and images as `[image]` (alone) or ` [+N images]`. Meta lines (`isMeta`, compaction
//!   summaries), lines from another origin (task notifications), interruption markers and lines
//!   with nothing typed left are not prompts. A slash command
//!   (`<command-name>/x</command-name><command-args>y</command-args>`) becomes the prompt `/x y`
//!   once something follows it; one that ran locally (a `local_command` system line or
//!   `<local-command-stdout>` follows) started no turn and is dropped.
//! * An `assistant` `tool_use` block becomes `PreToolUse` (`tool_name`, `tool_input`,
//!   `tool_use_id`); the matching `tool_result` becomes `PostToolUse` whose `tool_response` is
//!   the line's structured `toolUseResult` when there is one (else the result's `content`), or
//!   `PostToolUseFailure` (`error` without Claude Code's `<tool_use_error>` markup,
//!   `is_interrupt`) when `is_error` is set. Both carry `duration_ms` as recorded (the result's
//!   `durationMs`, else the time between the call and its result). A result whose call was never
//!   seen is skipped.
//! * Assistant `text` blocks become `MessageDisplay` (one final batch per block, as with
//!   `glassbox install --stream-text`). `thinking` blocks are not shown live and are skipped, and
//!   so are the messages Claude Code writes itself (`model: "<synthetic>"`, such as "No response
//!   requested."); an API error (`isApiErrorMessage`) becomes a `Notification`.
//! * The end of each assistant turn becomes `Stop` (`last_assistant_message`): after a message
//!   whose `stop_reason` is `end_turn` (or `stop_sequence`), before the next prompt when the
//!   turn never said it ended (an interruption), and at the end of the file, unless a call of
//!   the main thread still waits for its result there (the session was still running): that
//!   turn stays open, and [`ReplayStats::pending_at_end`] counts the calls. A subagent with a
//!   call still waiting stays open too; it does not hold the main turn open.
//! * The first event of each session is preceded by `SessionStart` (`source: "startup"`).
//! * Sidechain lines (`isSidechain`, written by subagents) carry `agentId`; their tool calls get
//!   the subagent shape the normaliser understands (`agent_id` on the payload, preceded by
//!   `SubagentStart` the first time), and their final message becomes `SubagentStop`. Their text
//!   and their prompt (the task the parent gave) are not prompts or messages of the session, as
//!   live. Sidechain lines without `agentId` cannot be attributed to a subagent and are skipped.
//!   Subagent transcripts that Claude Code keeps in separate files
//!   (`<session>/subagents/agent-*.jsonl`) can be replayed on their own: the subagent's task
//!   opens the turn, and the end of the file stops the subagent (its last message need not say
//!   `end_turn`) and the turn.
//! * Every payload carries `glassbox_replay: true`, so the app never completes a replayed file
//!   change from the file as it is today (see `Normalizer`).
//! * Every other line type (`system`, `attachment`, `summary`, snapshots, …) is ignored.
//!
//! # Bounds
//!
//! Memory does not grow with the length of the transcript or the number of events. What is held
//! at once:
//!
//! * One line, at most [`ReplayOptions::max_line_bytes`] (default: the wire's
//!   [`MAX_FRAME_BYTES`]; [`MAX_BACKFILL_LINE_BYTES`] for [`backfill`]), plus one line read ahead
//!   per merged subagent file, at most [`MAX_SUBAGENT_AHEAD_BYTES`] together
//!   ([`subagent_line_cap`]). A longer line is never held whole: its first bytes are kept to recover
//!   the tool call ids it opens or closes, and the rest is read and discarded. Its salvage opens
//!   at most [`MAX_SALVAGED_CALLS`] calls, and only calls whose id and name it can pair and whose
//!   id was not seen before.
//! * That line parsed, and only if it holds at most [`ReplayOptions::max_line_values`] JSON
//!   values (default [`MAX_LINE_VALUES`]): a parsed value takes 30 to 250 bytes where its text
//!   can take 2, so a line of more values is salvaged like a longer one. Its text is freed once
//!   it is parsed, and the parsed line is taken apart into its steps rather than copied: a
//!   line's strings are held about twice at most (parsed, and as a pending input's text below),
//!   and its values take at most some 64 MB besides.
//! * The steps made from that one line (as many as its blocks; a salvaged line makes at most
//!   [`MAX_SALVAGED_CALLS`]), which [`Replay`] hands out before it reads the next line. Steps
//!   already handed out are not kept.
//! * The open-call bookkeeping: at most [`MAX_PENDING_TOOLS`] calls waiting for their result,
//!   whose inputs are kept as JSON text (parsed again for their `PostToolUse`) totalling at most
//!   [`ReplayOptions::max_pending_input_bytes`] (default [`MAX_PENDING_INPUT_BYTES`]; an input
//!   past that is kept as its size summary); at most
//!   [`MAX_OPEN_AGENTS`] open subagents (ids of at most [`MAX_ID_BYTES`], last message cut to
//!   [`MAX_AGENT_TEXT_BYTES`]); the main turn's last message, cut to [`MAX_TEXT_BYTES`]; and
//!   fixed-size hashes of the first [`MAX_SESSIONS`] sessions and the last [`MAX_SEEN_TOOLS`]
//!   call ids.
//!
//! Measured on synthetic transcripts (`--dry-run`, debug build): a 31 MB line of 15.5 million
//! numbers peaks at 42 MB (salvaged), a 31 MB `Write` at 69 MB, a 3 MB line of 256k object
//! entries at 65 MB, and 200 MB of unanswered 1 MB inputs at 75 to 95 MB (the 64 MiB budget
//! full).
//!
//! A payload that would not fit in one frame is replaced by the summary `glassbox-hook` sends
//! for an oversized input (`glassbox_truncated`, `original_bytes`, the identifying string fields
//! and the first 256 KiB as `head`). [`convert_reader`] collects every step and so grows with
//! the transcript; it is for tests and small inputs.
//!
//! # Timing
//!
//! Each step waits for the real gap between its line's `timestamp` and the previous event's,
//! capped by [`ReplayOptions::max_gap`]; the player (`glassbox replay`) scales the result by
//! `--speed`.
//!
//! # Titles
//!
//! The desktop app writes a chat's title into its transcript (`{"type":"custom-title",
//! "customTitle":…}`, `{"type":"agent-name","agentName":…}`); the latest one is
//! [`ReplayStats::title`] and [`Backfill::title`].

use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::protocol::{Envelope, MAX_FRAME_BYTES, Source};

/// One converted event: wait `delay_ms` (before speed scaling), then send `envelope`.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// Pause before this step, in ms at speed 1 (the recorded gap, capped by
    /// [`ReplayOptions::max_gap`]).
    pub delay_ms: u64,
    /// What to send: a [`Source::Hook`]-shaped payload stamped with the line's time.
    pub envelope: Envelope,
}

/// Default cap on the pause between two replayed events.
pub const DEFAULT_MAX_GAP: Duration = Duration::from_secs(2);

/// Bytes of an oversized payload kept (lossily, as text) in its summary, like `glassbox-hook`.
pub const TRUNCATED_HEAD_BYTES: usize = 256 * 1024;

/// Most tool calls waiting for their result at once; the oldest are forgotten beyond it.
pub const MAX_PENDING_TOOLS: usize = 4096;

/// Most bytes of tool inputs kept (as JSON text) for the calls waiting for their result (each
/// `PostToolUse` repeats its call's input); an input past it is kept as its size summary.
pub const MAX_PENDING_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// Most JSON values (numbers, strings, arrays, objects, ...) in a line that is parsed whole. A
/// parsed value takes 30 to 250 bytes where its text can take 2 (`0,`), so a line of more values
/// is salvaged like an oversized one: parsed, it could take gigabytes. Real lines hold large
/// strings rather than this many values.
pub const MAX_LINE_VALUES: usize = 256 * 1024;

/// Most subagents tracked at once.
pub const MAX_OPEN_AGENTS: usize = 1024;

/// Longest subagent id tracked; a sidechain line with a longer one cannot be attributed.
pub const MAX_ID_BYTES: usize = 256;

/// Longest last message kept per open subagent (for its `SubagentStop`).
pub const MAX_AGENT_TEXT_BYTES: usize = 4 * 1024;

/// Longest last message kept for the main turn's `Stop` (the normaliser keeps no more).
pub const MAX_TEXT_BYTES: usize = 256 * 1024;

/// Most distinct sessions remembered (for `SessionStart`).
pub const MAX_SESSIONS: usize = 1024;

/// Most call ids remembered as seen, so that an oversized line never reopens one.
pub const MAX_SEEN_TOOLS: usize = 8192;

/// Most calls one oversized line may open.
pub const MAX_SALVAGED_CALLS: usize = 1024;

/// Most subagent transcripts merged into a session's (the most recently changed are kept).
pub const MAX_SUBAGENT_FILES: usize = 32;

/// Longest line of a subagent transcript held while it waits to be merged; longer lines are
/// salvaged like oversized ones.
pub const MAX_SUBAGENT_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Most bytes the merged subagent files hold ahead together: each file holds one line ahead, so
/// with many files each line is capped at this share of it (see [`subagent_line_cap`]).
pub const MAX_SUBAGENT_AHEAD_BYTES: usize = 16 * 1024 * 1024;

/// Largest `agent-<id>.meta.json` read for the subagent's type.
const MAX_META_BYTES: u64 = 64 * 1024;

/// Longest title kept from a `custom-title` / `agent-name` line, in characters.
pub const MAX_TITLE_CHARS: usize = 200;

/// Events [`backfill`] keeps by default (the newest).
pub const DEFAULT_BACKFILL_EVENTS: usize = 1500;

/// Most payload bytes [`backfill`] keeps in all (about one chat's share of the app's memory); the
/// oldest events go first beyond it.
pub const MAX_BACKFILL_BYTES: usize = 16 * 1024 * 1024;

/// Largest single payload [`backfill`] keeps as is; larger ones are summarised.
pub const MAX_BACKFILL_PAYLOAD_BYTES: usize = 1024 * 1024;

/// Longest line of the session's own transcript [`backfill`] reads whole; longer ones are
/// salvaged (their calls still open and close, their contents are summarised).
pub const MAX_BACKFILL_LINE_BYTES: usize = 8 * 1024 * 1024;

/// Most bytes of tool inputs [`backfill`] keeps for calls waiting for their result.
pub const MAX_BACKFILL_PENDING_INPUT_BYTES: usize = 8 * 1024 * 1024;

/// A live prompt within this many ms of the same prompt in a backfill is the same prompt.
pub const BACKFILL_PROMPT_WINDOW_MS: u64 = 60_000;

/// [`backfill`] converts only the end of a transcript longer than twice this: its last this many
/// bytes, four times more each time those hold too few events (see [`backfill`]).
pub const BACKFILL_TAIL_BYTES: u64 = 32 * 1024 * 1024;

/// A tail [`backfill`] read is enough once it left out this many older events (so a call or
/// turn cut by the start of the tail is not among those kept).
pub(crate) const BACKFILL_TAIL_MARGIN: usize = 200;

/// The first prompt of a transcript [`backfill`] read from its end is looked for in its first
/// this many bytes.
pub const BACKFILL_HEAD_BYTES: u64 = 8 * 1024 * 1024;

/// Longest line a tail [`backfill`] looks at for the chat's title before the tail.
const TITLE_LINE_BYTES: usize = 64 * 1024;

/// Most logs whose head a tail backfill remembers ([`cached_head`]): a few hundred bytes each.
const MAX_HEAD_CACHE: usize = 32;

/// Bytes at the start of a log hashed to tell it is the same file as when its head was
/// remembered.
const HEAD_GUARD_BYTES: u64 = 4096;

/// Room left in a frame for the envelope around a payload.
const ENVELOPE_OVERHEAD: usize = 1024;

/// How far past `"type":"tool_use"` an oversized line is searched for the call's id and name.
const SALVAGE_WINDOW: usize = 1024;

/// String fields kept in the summary of an oversized payload.
const SALVAGE_KEYS: &[&str] = &[
    "hook_event_name",
    "session_id",
    "transcript_path",
    "cwd",
    "permission_mode",
    "tool_name",
    "tool_use_id",
    "agent_id",
    "agent_type",
];

/// Inputs of [`convert_reader`] / [`convert_file`].
#[derive(Clone, Debug)]
pub struct ReplayOptions {
    /// Longest pause between two events (before speed scaling).
    pub max_gap: Duration,
    /// `transcript_path` of every payload (the file being replayed).
    pub transcript_path: String,
    /// Session id used when a line has no `sessionId`.
    pub fallback_session_id: String,
    /// Envelope source. [`Source::Hook`] by default, so the app handles the events exactly as
    /// live ones.
    pub source: Source,
    /// Stop after this many steps.
    pub limit: Option<usize>,
    /// Longest line read whole; longer lines are salvaged (see the module docs).
    pub max_line_bytes: usize,
    /// Most JSON values in a line parsed whole; lines with more are salvaged (default
    /// [`MAX_LINE_VALUES`]).
    pub max_line_values: usize,
    /// Largest payload sent as is; larger ones are summarised.
    pub max_payload_bytes: usize,
    /// Most bytes of tool inputs kept for calls waiting for their result (default
    /// [`MAX_PENDING_INPUT_BYTES`]).
    pub max_pending_input_bytes: usize,
    /// [`open_file`] also reads the subagent transcripts in `<session>/subagents/` and merges
    /// them by time (default true).
    pub include_subagents: bool,
    /// At the end of the transcript, end the turn and the subagents that are still open (as a
    /// finished recording; default true). [`backfill`] turns this off: the chat is live, and
    /// what is still open is still running.
    pub close_at_end: bool,
}

impl ReplayOptions {
    /// Defaults for replaying the transcript at `transcript_path`.
    pub fn new(transcript_path: impl Into<String>) -> Self {
        let transcript_path = transcript_path.into();
        let stem = Path::new(&transcript_path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "transcript".to_string());
        Self {
            max_gap: DEFAULT_MAX_GAP,
            transcript_path,
            fallback_session_id: format!("replay-{stem}"),
            source: Source::Hook,
            limit: None,
            max_line_bytes: MAX_FRAME_BYTES,
            max_line_values: MAX_LINE_VALUES,
            max_payload_bytes: MAX_FRAME_BYTES,
            max_pending_input_bytes: MAX_PENDING_INPUT_BYTES,
            include_subagents: true,
            close_at_end: true,
        }
    }
}

/// What the conversion read and skipped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplayStats {
    /// Lines read (blank lines excluded).
    pub lines: u64,
    /// Lines that are not a JSON object.
    pub malformed: u64,
    /// Lines longer than the line cap, or with more values than [`MAX_LINE_VALUES`] (salvaged,
    /// see the module docs).
    pub oversized: u64,
    /// Lines that produce no event (other line types, meta and wrapper lines, thinking).
    pub ignored: u64,
    /// Sidechain lines without an `agentId`.
    pub sidechain_skipped: u64,
    /// Tool results whose call was never seen.
    pub unmatched_results: u64,
    /// Payloads replaced by a size summary.
    pub truncated_payloads: u64,
    /// The read error that ended the input early, if any.
    pub read_error: Option<String>,
    /// True if [`ReplayOptions::limit`] stopped the conversion.
    pub limited: bool,
    /// Tool calls still waiting for their result at the end of the transcript (a session that
    /// was still running, or was killed, when the file was read). Their turn (or subagent) is
    /// left open.
    pub pending_at_end: u64,
    /// How many of [`Self::pending_at_end`] are subagents' calls (they do not hold the main turn
    /// open).
    pub pending_in_subagents: u64,
    /// Tool calls found in oversized lines that were not opened: their id and name could not be
    /// paired, the id was seen before, or the line opened [`MAX_SALVAGED_CALLS`] already.
    pub salvage_skipped: u64,
    /// Subagent transcripts merged in (see [`ReplayOptions::include_subagents`]).
    pub subagent_files: u64,
    /// The chat's latest title (`custom-title` / `agent-name` lines), at most
    /// [`MAX_TITLE_CHARS`] characters.
    pub title: Option<String>,
    /// The first prompt typed in the main thread that is not a `/glassbox` command, at most
    /// [`MAX_TITLE_CHARS`] characters.
    pub first_prompt: Option<String>,
}

/// Counts of steps by kind and their total delay, kept without the steps themselves.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StepCounts {
    /// Steps counted.
    pub steps: usize,
    /// Sum of their delays in milliseconds (before speed scaling).
    pub delay_ms: u64,
    /// Steps per `hook_event_name` (the converter makes a handful of kinds).
    by_kind: HashMap<String, usize>,
}

impl StepCounts {
    /// Counts `step`.
    pub fn add(&mut self, step: &Step) {
        self.steps += 1;
        self.delay_ms = self.delay_ms.saturating_add(step.delay_ms);
        let kind = step
            .envelope
            .payload
            .get("hook_event_name")
            .and_then(Value::as_str)
            .unwrap_or("(other)");
        match self.by_kind.get_mut(kind) {
            Some(n) => *n += 1,
            None => {
                self.by_kind.insert(kind.to_string(), 1);
            }
        }
    }

    /// Number of steps per `hook_event_name`, most frequent first (ties by name).
    pub fn kinds(&self) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> =
            self.by_kind.iter().map(|(k, n)| (k.clone(), *n)).collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out
    }

    /// Sum of the steps' delays (before speed scaling).
    pub fn total_delay(&self) -> Duration {
        Duration::from_millis(self.delay_ms)
    }
}

/// The result of a whole conversion, collected (see [`convert_reader`]).
#[derive(Clone, Debug, Default)]
pub struct Conversion {
    /// Steps to play, in order.
    pub steps: Vec<Step>,
    /// What was read and skipped.
    pub stats: ReplayStats,
}

impl Conversion {
    /// Number of steps per `hook_event_name`, most frequent first (ties by name).
    pub fn kinds(&self) -> Vec<(String, usize)> {
        self.counts().kinds()
    }

    /// Sum of the steps' delays (before speed scaling).
    pub fn total_delay(&self) -> Duration {
        self.counts().total_delay()
    }

    fn counts(&self) -> StepCounts {
        let mut c = StepCounts::default();
        for s in &self.steps {
            c.add(s);
        }
        c
    }
}

/// Opens the transcript at `path` for a streaming replay, with its subagents' transcripts merged
/// in when [`ReplayOptions::include_subagents`] is set (see the module docs). Fails only if the
/// session's own file cannot be opened; read errors later end the replay early (see
/// [`ReplayStats::read_error`]); a subagent file that cannot be read is left out.
pub fn open_file<'a>(path: &Path, opts: &'a ReplayOptions) -> io::Result<Replay<'a, SessionFiles>> {
    open_file_at(path, opts, 0)
}

/// [`open_file`], reading the session's own transcript from the first line that starts at or
/// after byte `offset` (and its subagents' from the time of that line on).
fn open_file_at<'a>(
    path: &Path,
    opts: &'a ReplayOptions,
    offset: u64,
) -> io::Result<Replay<'a, SessionFiles>> {
    let files = SessionFiles::open_at(path, opts.include_subagents, offset)?;
    let merged = u64::try_from(files.subagent_count()).unwrap_or(u64::MAX);
    let mut replay = Replay::new(files, opts);
    replay.conv.stats.subagent_files = merged;
    Ok(replay)
}

/// Converts the whole transcript at `path` and collects its steps (memory grows with the
/// transcript: replays stream with [`open_file`]).
pub fn convert_file(path: &Path, opts: &ReplayOptions) -> io::Result<Conversion> {
    Ok(open_file(path, opts)?.collect_all())
}

/// Converts a transcript read from `reader` and collects its steps (memory grows with the
/// transcript: replays stream with [`Replay`]). Never panics and never fails on content.
pub fn convert_reader<R: BufRead>(reader: R, opts: &ReplayOptions) -> Conversion {
    Replay::new(reader, opts).collect_all()
}

// ---------------------------------------------------------------------------------------------
// Backfill
// ---------------------------------------------------------------------------------------------

/// The options of reading a live chat's transcript inside the app ([`backfill`],
/// [`LineConverter`]): what is still open at the end stays open (the chat is live), payloads,
/// lines and pending inputs get the smaller backfill caps, and pauses do not matter.
pub fn live_options(transcript_path: &Path) -> ReplayOptions {
    let mut opts = ReplayOptions::new(transcript_path.to_string_lossy());
    opts.close_at_end = false;
    opts.max_payload_bytes = MAX_BACKFILL_PAYLOAD_BYTES;
    // It runs in the app, next to the live chats: keep its transient buffers small too.
    opts.max_line_bytes = MAX_BACKFILL_LINE_BYTES;
    opts.max_pending_input_bytes = MAX_BACKFILL_PENDING_INPUT_BYTES;
    // Pauses do not matter here.
    opts.max_gap = Duration::ZERO;
    opts
}

/// The history of a chat, read from its transcript when it is turned on (see [`backfill`]).
#[derive(Clone, Debug, Default)]
pub struct Backfill {
    /// The newest events, oldest first, as live hook envelopes ([`Source::Hook`], stamped with
    /// their recorded time, `glassbox_replay` set so the app never reads today's files for them
    /// nor takes a replayed `/glassbox` prompt for a command).
    pub envelopes: Vec<Envelope>,
    /// Events read before the kept ones (beyond the count or byte cap).
    pub dropped: usize,
    /// The chat's own title (`custom-title` / `agent-name` lines), the latest one.
    pub title: Option<String>,
    /// The first prompt typed in the chat that is not a `/glassbox` command.
    pub first_prompt: Option<String>,
    /// The chat's working directory (latest `cwd`).
    pub cwd: Option<String>,
    /// The chat's session id (latest `sessionId`).
    pub session_id: Option<String>,
    /// What the conversion read and skipped.
    pub stats: ReplayStats,
    /// Hashes of `(event, tool_use_id)` of the kept tool events.
    tool_keys: HashSet<u64>,
    /// Hash and time of each kept prompt.
    prompts: Vec<(u64, u64)>,
}

impl Backfill {
    /// What the chat is called: [`Self::title`], else the first prompt (see
    /// [`crate::watch::chat_title`]). `None` for a chat with neither yet, shown under its folder's
    /// name until its first prompt.
    pub fn own_title(&self) -> Option<String> {
        crate::watch::chat_title(self.title.as_deref(), self.first_prompt.as_deref(), None)
    }

    /// Whether the live envelope `live` (buffered while the backfill ran) is already part of it:
    /// a tool event (`PreToolUse`, `PostToolUse`, `PostToolUseFailure`) whose call id and event
    /// were backfilled, or a prompt backfilled within [`BACKFILL_PROMPT_WINDOW_MS`] of it.
    /// Everything else is new (a call still running in the backfill still gets its live
    /// result).
    pub fn is_duplicate(&self, live: &Envelope) -> bool {
        let Some(obj) = live.payload.as_object() else {
            return false;
        };
        let Some(event) = str_field(obj, "hook_event_name") else {
            return false;
        };
        match event {
            "PreToolUse" | "PostToolUse" | "PostToolUseFailure" => str_field(obj, "tool_use_id")
                .filter(|id| !id.is_empty())
                .is_some_and(|id| self.tool_keys.contains(&tool_key(event, id))),
            "UserPromptSubmit" => str_field(obj, "prompt").is_some_and(|p| {
                let h = hash_str(p.trim());
                self.prompts.iter().any(|(ph, ts)| {
                    *ph == h && ts.abs_diff(live.ts_ms) <= BACKFILL_PROMPT_WINDOW_MS
                })
            }),
            _ => false,
        }
    }

    /// `live` without the envelopes [`Self::is_duplicate`] finds, in order.
    pub fn dedupe(&self, live: impl IntoIterator<Item = Envelope>) -> Vec<Envelope> {
        live.into_iter().filter(|e| !self.is_duplicate(e)).collect()
    }

    /// A history of `envelopes` (hook-shaped, oldest first) that another agent's log reader made
    /// (see [`crate::logs::LogAdapter::backfill`]), `dropped` older events left out; indexed for
    /// [`Self::is_duplicate`]. The other fields start empty for the reader to fill in.
    pub fn from_envelopes(envelopes: Vec<Envelope>, dropped: usize) -> Self {
        let mut out = Self {
            envelopes,
            dropped,
            ..Self::default()
        };
        out.index();
        out
    }

    fn index(&mut self) {
        self.tool_keys.clear();
        self.prompts.clear();
        for env in &self.envelopes {
            let Some(obj) = env.payload.as_object() else {
                continue;
            };
            match str_field(obj, "hook_event_name") {
                Some(event @ ("PreToolUse" | "PostToolUse" | "PostToolUseFailure")) => {
                    if let Some(id) = str_field(obj, "tool_use_id") {
                        self.tool_keys.insert(tool_key(event, id));
                    }
                }
                Some("UserPromptSubmit") => {
                    if let Some(p) = str_field(obj, "prompt") {
                        self.prompts.push((hash_str(p.trim()), env.ts_ms));
                    }
                }
                _ => {}
            }
        }
    }
}

fn tool_key(event: &str, id: &str) -> u64 {
    let mut h = DefaultHasher::new();
    event.hash(&mut h);
    id.hash(&mut h);
    h.finish()
}

/// Reads the history of the chat whose transcript is `transcript_path` (with its subagents'
/// transcripts merged in) and keeps its newest `max_events` events (at most
/// [`MAX_BACKFILL_BYTES`] of payloads; [`DEFAULT_BACKFILL_EVENTS`] is a good count). What is still
/// open at the end of the file (the running turn, subagents) stays open. Fails only if the
/// transcript cannot be opened; memory stays bounded by the caps whatever the transcript's size.
///
/// Of a transcript longer than twice [`BACKFILL_TAIL_BYTES`] only the end is converted: the last
/// [`BACKFILL_TAIL_BYTES`], four times more each time those leave fewer than
/// `BACKFILL_TAIL_MARGIN` older events out (the whole file at worst). Its first prompt is then
/// read from its first [`BACKFILL_HEAD_BYTES`], and its title, when the tail sets none, from
/// the lines before the tail without converting them. [`Backfill::dropped`] and
/// [`Backfill::stats`] then count only what the tail held. What was learnt of the head (the
/// first prompt, folder, session id, the title before the tail and how far that was looked
/// for, and the tail that was enough) is remembered for the last 32 such transcripts, so
/// reading one again (a chat whose shard was evicted and is shown again) reads only its tail:
/// not its head, not the shorter tails, and for a title only the lines added before the tail
/// since. The tail's events are not kept between reads: they cost what the evicted shard did
/// (up to [`MAX_BACKFILL_BYTES`] a chat), and a shorter transcript, read whole, is not
/// remembered at all.
pub fn backfill(transcript_path: &Path, max_events: usize) -> io::Result<Backfill> {
    backfill_tail(transcript_path, max_events, BACKFILL_TAIL_BYTES)
}

/// [`backfill`] with the first tail `window` bytes long.
fn backfill_tail(transcript_path: &Path, max_events: usize, window: u64) -> io::Result<Backfill> {
    let opts = live_options(transcript_path);
    let len = std::fs::metadata(transcript_path)?.len();
    // Read from its end before (a shard rebuilt): the tail that was enough then, and the head.
    let cached = if len > window.saturating_mul(2) {
        cached_head(transcript_path, len)
    } else {
        None
    };
    let mut window = window.max(cached.as_ref().map_or(1, |c| c.window)).max(1);
    loop {
        // Skipping less than a window is not worth the second read of the head.
        let start = if len > window.saturating_mul(2) {
            len - window
        } else {
            0
        };
        let (mut out, capped) = backfill_from(transcript_path, &opts, max_events, start)?;
        if start == 0 {
            return Ok(out);
        }
        if out.dropped >= BACKFILL_TAIL_MARGIN.min(max_events) || (capped && out.dropped > 0) {
            let mut head = out.read_head(transcript_path, &opts, start, cached);
            head.window = window;
            remember_head(transcript_path, len, head);
            return Ok(out);
        }
        window = window.saturating_mul(4);
    }
}

/// [`backfill`] of the transcript from byte `offset` on; also whether the byte cap left events
/// out.
fn backfill_from(
    transcript_path: &Path,
    opts: &ReplayOptions,
    max_events: usize,
    offset: u64,
) -> io::Result<(Backfill, bool)> {
    let mut replay = open_file_at(transcript_path, opts, offset)?;
    let mut kept: VecDeque<(Envelope, usize)> = VecDeque::new();
    let mut bytes = 0usize;
    let mut dropped = 0usize;
    let mut capped = false;
    for step in replay.by_ref() {
        let size = json_len(&step.envelope.payload);
        kept.push_back((step.envelope, size));
        bytes = bytes.saturating_add(size);
        while kept.len() > max_events || (bytes > MAX_BACKFILL_BYTES && kept.len() > 1) {
            capped |= kept.len() <= max_events;
            if let Some((_, n)) = kept.pop_front() {
                bytes = bytes.saturating_sub(n);
                dropped += 1;
            }
        }
    }
    let mut out = Backfill {
        envelopes: kept.into_iter().map(|(e, _)| e).collect(),
        dropped,
        title: replay.stats().title.clone(),
        first_prompt: replay.stats().first_prompt.clone(),
        cwd: replay.cwd().map(str::to_string),
        session_id: replay.session_id().map(str::to_string),
        stats: replay.stats().clone(),
        tool_keys: HashSet::new(),
        prompts: Vec::new(),
    };
    out.index();
    Ok((out, capped))
}

impl Backfill {
    /// Of a backfill read from byte `tail` of `path` on: the first prompt from the head of the
    /// transcript (the tail's first is not the chat's), the title from the lines before the
    /// tail when the tail set none, and the folder and session id when the tail named none.
    /// What `cached` (the head as read before) holds is not read again, and the lines before the
    /// tail are looked through for a title only past where they were before. Returns the head
    /// to remember.
    fn read_head(
        &mut self,
        path: &Path,
        opts: &ReplayOptions,
        tail: u64,
        cached: Option<HeadInfo>,
    ) -> HeadInfo {
        let mut head = cached.unwrap_or_else(|| read_head_info(path, opts, tail));
        self.first_prompt.clone_from(&head.first_prompt);
        self.stats.first_prompt.clone_from(&head.first_prompt);
        if self.cwd.is_none() {
            self.cwd.clone_from(&head.cwd);
        }
        if self.session_id.is_none() {
            self.session_id.clone_from(&head.session_id);
        }
        if self.title.is_none() {
            if head.title_upto > tail {
                head.title = None;
                head.title_upto = 0;
            }
            let (title, upto) = last_title(path, head.title_upto, tail);
            if title.is_some() {
                head.title = title;
            }
            head.title_upto = upto;
            if let Some(t) = &head.title {
                self.title = Some(t.clone());
                self.stats.title = Some(t.clone());
            }
        }
        head
    }
}

/// The first prompt, folder and session id of the transcript `path`, from its first
/// [`BACKFILL_HEAD_BYTES`] (at most `upto`).
fn read_head_info(path: &Path, opts: &ReplayOptions, upto: u64) -> HeadInfo {
    let Ok(file) = std::fs::File::open(path) else {
        return HeadInfo::default();
    };
    let head = io::Read::take(file, upto.min(BACKFILL_HEAD_BYTES));
    let mut replay = Replay::new(BufReader::with_capacity(64 * 1024, head), opts);
    while replay.stats().first_prompt.is_none() && replay.next().is_some() {}
    HeadInfo {
        first_prompt: replay.stats().first_prompt.clone(),
        cwd: replay.cwd().map(str::to_string),
        session_id: replay.session_id().map(str::to_string),
        ..HeadInfo::default()
    }
}

/// The latest title (`custom-title` / `agent-name` line) of the transcript `path` in its lines
/// from byte `from` (a line start) to byte `upto`, found without converting them: only short
/// lines that name one are parsed. Also where the last whole line read ends (where to go on
/// from).
fn last_title(path: &Path, from: u64, upto: u64) -> (Option<String>, u64) {
    let Ok(mut file) = std::fs::File::open(path) else {
        return (None, from);
    };
    if from >= upto || io::Seek::seek(&mut file, io::SeekFrom::Start(from)).is_err() {
        return (None, from);
    }
    let mut reader = BufReader::with_capacity(64 * 1024, io::Read::take(file, upto - from));
    let mut buf = Vec::new();
    let mut title = None;
    let mut pos = from;
    loop {
        buf.clear();
        match read_line_capped(&mut reader, TITLE_LINE_BYTES, &mut buf) {
            Ok(Some(total)) => {
                // A line cut by `upto` (no `\n` read) is read again next time.
                let end = pos.saturating_add(total).saturating_add(1);
                if end > upto {
                    return (title, pos);
                }
                pos = end;
                if total > buf.len() as u64
                    || !(contains(&buf, b"custom-title") || contains(&buf, b"agent-name"))
                {
                    continue;
                }
                if let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&buf)
                    && let Some(t) = line_title(&obj)
                {
                    title = Some(t);
                }
            }
            Ok(None) | Err(_) => return (title, pos),
        }
    }
}

/// What reading a long log from its end learnt of what lies before its tail, remembered per log
/// ([`cached_head`], [`remember_head`]) so a chat whose shard is rebuilt reads only its tail
/// again: not its head, not the lines before the tail it already looked through for a title,
/// and not the shorter tails that were too short. The tail's events are not kept: they cost
/// what the shard did, which is what evicting it freed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HeadInfo {
    /// The chat's first prompt.
    pub(crate) first_prompt: Option<String>,
    /// The folder and session id the head names.
    pub(crate) cwd: Option<String>,
    pub(crate) session_id: Option<String>,
    /// The latest title of the lines before `title_upto` (a line start).
    pub(crate) title: Option<String>,
    pub(crate) title_upto: u64,
    /// The tail that held enough events.
    pub(crate) window: u64,
}

struct HeadEntry {
    path: PathBuf,
    /// The log's length then: a log now shorter is another.
    len: u64,
    /// Hash of its first [`HEAD_GUARD_BYTES`].
    guard: u64,
    info: HeadInfo,
}

/// The heads remembered, least recently remembered first (at most [`MAX_HEAD_CACHE`]).
static HEAD_CACHE: Mutex<VecDeque<HeadEntry>> = Mutex::new(VecDeque::new());

fn head_cache() -> std::sync::MutexGuard<'static, VecDeque<HeadEntry>> {
    HEAD_CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Hash of the first [`HEAD_GUARD_BYTES`] of the file at `path`.
fn head_guard(path: &Path) -> Option<u64> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    io::Read::read_to_end(&mut io::Read::take(file, HEAD_GUARD_BYTES), &mut bytes).ok()?;
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    Some(h.finish())
}

/// The head remembered of the log `path`, now `len` bytes long, if it is still the same log
/// (grown since, its start unchanged).
pub(crate) fn cached_head(path: &Path, len: u64) -> Option<HeadInfo> {
    let guard = head_guard(path)?;
    head_cache()
        .iter()
        .find(|e| e.path == path && e.len <= len && e.guard == guard)
        .map(|e| e.info.clone())
}

/// Remembers the head of the log `path`, `len` bytes long (the oldest entry goes past
/// [`MAX_HEAD_CACHE`]).
pub(crate) fn remember_head(path: &Path, len: u64, info: HeadInfo) {
    let Some(guard) = head_guard(path) else {
        return;
    };
    let mut cache = head_cache();
    cache.retain(|e| e.path != path);
    while cache.len() >= MAX_HEAD_CACHE {
        cache.pop_front();
    }
    cache.push_back(HeadEntry {
        path: path.to_path_buf(),
        len,
        guard,
        info,
    });
}

/// The title a `custom-title` or `agent-name` line sets, at most [`MAX_TITLE_CHARS`] characters.
fn line_title(obj: &Map<String, Value>) -> Option<String> {
    let key = match str_field(obj, "type")? {
        "custom-title" => "customTitle",
        "agent-name" => "agentName",
        _ => return None,
    };
    str_field(obj, key)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| {
            crate::redact::redact_title(t)
                .chars()
                .take(MAX_TITLE_CHARS)
                .collect()
        })
}

/// A streaming conversion: an iterator of the transcript's steps that reads a line only once the
/// steps of the previous one were taken. See the module docs for what it holds.
pub struct Replay<'a, R> {
    reader: R,
    conv: Converter<'a>,
    buf: Vec<u8>,
    first: bool,
    finished: bool,
}

impl<'a, R: LineSource> Replay<'a, R> {
    /// Starts converting the transcript read from `reader`.
    pub fn new(reader: R, opts: &'a ReplayOptions) -> Self {
        Self {
            reader,
            conv: Converter::new(Cow::Borrowed(opts)),
            buf: Vec::new(),
            first: true,
            finished: false,
        }
    }

    /// What was read and skipped so far (complete once the iterator returned `None`).
    pub fn stats(&self) -> &ReplayStats {
        &self.conv.stats
    }

    /// The session id read so far (the latest `sessionId`), if any.
    pub fn session_id(&self) -> Option<&str> {
        self.conv.session_id.as_deref()
    }

    /// The working directory read so far (the latest `cwd`), if any.
    pub fn cwd(&self) -> Option<&str> {
        self.conv.cwd.as_deref()
    }

    /// Reads the rest and collects every step.
    pub fn collect_all(mut self) -> Conversion {
        let steps: Vec<Step> = self.by_ref().collect();
        Conversion {
            steps,
            stats: self.conv.stats,
        }
    }

    /// Reads the next line into the converter's output; at the end, finishes the conversion.
    fn advance(&mut self) {
        if self.conv.full {
            self.conv.finish();
            self.finished = true;
            return;
        }
        self.buf.clear();
        let read = self
            .reader
            .read_line(self.conv.opts.max_line_bytes, &mut self.buf);
        if read.as_ref().is_ok_and(Option::is_some) {
            self.conv.set_hint(self.reader.line_agent());
        }
        match read {
            Ok(None) => {
                self.conv.finish();
                self.finished = true;
            }
            Ok(Some(total)) => {
                let mut line = self.buf.as_slice();
                if self.first {
                    line = line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line);
                    self.first = false;
                }
                let truncated = total > u64::try_from(self.buf.len()).unwrap_or(u64::MAX);
                let bytes = line.len();
                let parsed = self.conv.parse(line, total, truncated);
                // The text of a long line is not needed once parsed: free it before converting.
                if self.buf.capacity() > 1024 * 1024 {
                    self.buf = Vec::new();
                }
                if let Some(obj) = parsed {
                    self.conv.convert(obj, bytes);
                }
            }
            Err(e) => {
                self.conv.stats.read_error = Some(e.to_string());
                self.conv.finish();
                self.finished = true;
            }
        }
        if self.buf.capacity() > 1024 * 1024 {
            self.buf = Vec::new();
        }
    }
}

impl<R: LineSource> Iterator for Replay<'_, R> {
    type Item = Step;

    fn next(&mut self) -> Option<Step> {
        loop {
            if let Some(step) = self.conv.out.pop_front() {
                return Some(step);
            }
            if self.finished {
                return None;
            }
            self.advance();
        }
    }
}

/// Converts a transcript line by line as lines are handed to it (a log being appended to),
/// keeping [`Replay`]'s state between lines: the steps of one line come out as soon as it is
/// given. A line longer than [`ReplayOptions::max_line_bytes`] is salvaged, as [`Replay`] does.
/// Subagent files are not merged: each file is converted on its own.
pub struct LineConverter {
    conv: Converter<'static>,
    first: bool,
}

impl LineConverter {
    /// Starts converting a transcript with `opts`.
    pub fn new(opts: ReplayOptions) -> Self {
        Self {
            conv: Converter::new(Cow::Owned(opts)),
            first: true,
        }
    }

    /// Converts one line (without or with its `\n` / `\r\n`) and appends its steps to `out`.
    pub fn push_line(&mut self, line: &[u8], out: &mut Vec<Step>) {
        if self.conv.full {
            return;
        }
        let mut line = line.strip_suffix(b"\n").unwrap_or(line);
        line = line.strip_suffix(b"\r").unwrap_or(line);
        if self.first {
            line = line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line);
            self.first = false;
        }
        let total = u64::try_from(line.len()).unwrap_or(u64::MAX);
        let cap = self.conv.opts.max_line_bytes;
        let truncated = line.len() > cap;
        let kept = if truncated { &line[..cap] } else { line };
        if let Some(obj) = self.conv.parse(kept, total, truncated) {
            self.conv.convert(obj, kept.len());
        }
        out.extend(self.conv.out.drain(..));
    }

    /// The end of the transcript as far as it goes (see [`ReplayOptions::close_at_end`]):
    /// appends the steps still held back (a turn's end waiting for its next line) to `out`.
    pub fn finish(&mut self, out: &mut Vec<Step>) {
        self.conv.finish();
        out.extend(self.conv.out.drain(..));
    }

    /// What was read and skipped so far.
    pub fn stats(&self) -> &ReplayStats {
        &self.conv.stats
    }
}

/// Where [`Replay`] reads transcript lines from: any [`BufRead`] (one transcript), or
/// [`SessionFiles`] (a session's transcript with its subagents' merged in).
pub trait LineSource {
    /// Reads the next line (without its `\n` or `\r\n`) into `buf`, keeping at most `cap`
    /// bytes and discarding the rest. Returns the line's full length, or `None` at the end.
    fn read_line(&mut self, cap: usize, buf: &mut Vec<u8>) -> io::Result<Option<u64>>;

    /// The subagent (id, and type when known) whose transcript file the last line came from;
    /// `None` for the session's own transcript.
    fn line_agent(&self) -> Option<(&str, Option<&str>)> {
        None
    }
}

impl<R: BufRead> LineSource for R {
    fn read_line(&mut self, cap: usize, buf: &mut Vec<u8>) -> io::Result<Option<u64>> {
        read_line_capped(self, cap, buf)
    }
}

/// A session's transcript plus its subagents' transcripts, read as one stream of lines merged by
/// their `timestamp` (see the module docs). Each file holds at most one line ahead.
pub struct SessionFiles {
    sources: Vec<MergeSource>,
    /// Index of the source of the last line returned.
    current: usize,
    /// Read from the middle of the session's transcript: subagent lines older than its first
    /// line read with a time are skipped (`floor`: `Some(time)` once that line is read ahead).
    from_middle: bool,
    floor: Option<u64>,
}

struct MergeSource {
    reader: BufReader<std::fs::File>,
    /// `None` for the session's own transcript.
    agent: Option<(String, Option<String>)>,
    /// The next line, read ahead: (bytes kept, full length, time).
    ahead: Option<(Vec<u8>, u64, u64)>,
    done: bool,
    first: bool,
    /// Time of the last line read (for lines without one).
    last_ts: u64,
}

impl SessionFiles {
    /// Opens `path` and, when `subagents` is set, the transcripts in `<path without
    /// .jsonl>/subagents/` (at most [`MAX_SUBAGENT_FILES`], the most recently changed).
    pub fn open(path: &Path, subagents: bool) -> io::Result<Self> {
        let main = std::fs::File::open(path)?;
        let mut sources = vec![MergeSource::new(main, None)];
        if subagents {
            for (file, agent) in subagent_files(path) {
                if let Ok(f) = std::fs::File::open(&file) {
                    let kind = agent_type_from_meta(&file);
                    sources.push(MergeSource::new(f, Some((agent, kind))));
                }
            }
        }
        Ok(Self {
            sources,
            current: 0,
            from_middle: false,
            floor: None,
        })
    }

    /// [`Self::open`], reading the session's own transcript from the first line that starts at
    /// or after byte `offset`, and the subagents' lines from that line's time on.
    pub fn open_at(path: &Path, subagents: bool, offset: u64) -> io::Result<Self> {
        let mut files = Self::open(path, subagents)?;
        if offset > 0 {
            let main = &mut files.sources[0];
            // From the byte before: a line that starts exactly at `offset` is kept.
            io::Seek::seek(&mut main.reader, io::SeekFrom::Start(offset - 1))?;
            read_line_capped(&mut main.reader, 0, &mut Vec::new())?;
            main.first = false;
            files.from_middle = true;
        }
        Ok(files)
    }

    /// Number of subagent transcripts merged in.
    pub fn subagent_count(&self) -> usize {
        self.sources.len() - 1
    }
}

impl MergeSource {
    fn new(file: std::fs::File, agent: Option<(String, Option<String>)>) -> Self {
        let capacity = if agent.is_some() {
            16 * 1024
        } else {
            64 * 1024
        };
        Self {
            reader: BufReader::with_capacity(capacity, file),
            agent,
            ahead: None,
            done: false,
            first: true,
            last_ts: 0,
        }
    }

    /// Reads the next line ahead (at most `cap` bytes of it) if there is none yet. A subagent
    /// file's read error ends that file; the session's own is returned.
    fn fill(&mut self, cap: usize) -> io::Result<()> {
        if self.ahead.is_some() || self.done {
            return Ok(());
        }
        let mut buf = Vec::new();
        match read_line_capped(&mut self.reader, cap, &mut buf) {
            Ok(None) => self.done = true,
            Ok(Some(mut total)) => {
                if self.first {
                    self.first = false;
                    if buf.starts_with(b"\xEF\xBB\xBF") {
                        buf.drain(..3);
                        total = total.saturating_sub(3);
                    }
                }
                let truncated = total > u64::try_from(buf.len()).unwrap_or(u64::MAX);
                let ts = if truncated {
                    None
                } else {
                    line_timestamp(&buf)
                };
                let ts = ts.unwrap_or(self.last_ts).max(self.last_ts);
                self.last_ts = ts;
                self.ahead = Some((buf, total, ts));
            }
            Err(e) if self.agent.is_none() => return Err(e),
            Err(_) => self.done = true,
        }
        Ok(())
    }
}

impl LineSource for SessionFiles {
    fn read_line(&mut self, cap: usize, buf: &mut Vec<u8>) -> io::Result<Option<u64>> {
        if self.sources.len() == 1 {
            // No subagents: read straight through, without looking at timestamps.
            let main = &mut self.sources[0];
            return read_line_capped(&mut main.reader, cap, buf);
        }
        let sub_cap = subagent_line_cap(cap, self.sources.len() - 1);
        for s in &mut self.sources {
            s.fill(if s.agent.is_some() { sub_cap } else { cap })?;
        }
        if self.from_middle && self.floor.is_none() {
            // The first line of the session's own with a time sets it: one without (a
            // `file-history-snapshot`) reads as time 0 and would let every subagent line in.
            self.floor = self.sources[0]
                .ahead
                .as_ref()
                .map(|a| a.2)
                .filter(|ts| *ts > 0);
        }
        if let Some(floor) = self.floor.filter(|f| *f > 0) {
            // What the subagents did before the part of the session read is not read either.
            for s in self.sources.iter_mut().skip(1) {
                while s.ahead.as_ref().is_some_and(|a| a.2 < floor) {
                    s.ahead = None;
                    s.fill(sub_cap)?;
                }
            }
        }
        // The earliest line next; the session's own first on a tie (a call precedes its
        // subagent's work).
        let next = self
            .sources
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.ahead.as_ref().map(|(_, _, ts)| (*ts, i)))
            .min();
        let Some((_, i)) = next else {
            return Ok(None);
        };
        self.current = i;
        let Some((line, total, _)) = self.sources[i].ahead.take() else {
            return Ok(None);
        };
        *buf = line;
        Ok(Some(total))
    }

    fn line_agent(&self) -> Option<(&str, Option<&str>)> {
        self.sources
            .get(self.current)
            .and_then(|s| s.agent.as_ref())
            .map(|(id, kind)| (id.as_str(), kind.as_deref()))
    }
}

/// The longest line each of `files` merged subagent transcripts holds ahead, given the line cap
/// `cap` of the session's own: at most [`MAX_SUBAGENT_LINE_BYTES`], and together at most
/// [`MAX_SUBAGENT_AHEAD_BYTES`] (but never under 64 KiB, so ordinary lines stay whole).
pub fn subagent_line_cap(cap: usize, files: usize) -> usize {
    let share = (MAX_SUBAGENT_AHEAD_BYTES / files.max(1)).max(64 * 1024);
    cap.min(MAX_SUBAGENT_LINE_BYTES).min(share)
}

/// The subagent transcripts of the session transcript `path`: `(file, agent id)` for each
/// `agent-<id>.jsonl` in `<path without .jsonl>/subagents/`, at most [`MAX_SUBAGENT_FILES`] (the
/// most recently changed), in name order.
pub fn subagent_files(path: &Path) -> Vec<(PathBuf, String)> {
    let Some(stem) = path.file_stem() else {
        return Vec::new();
    };
    let dir = path.with_file_name(stem).join("subagents");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut found: Vec<(std::time::SystemTime, PathBuf, String)> = rd
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".jsonl")?.strip_prefix("agent-")?;
            if id.is_empty() || id.len() > MAX_ID_BYTES {
                return None;
            }
            let meta = e.metadata().ok().filter(std::fs::Metadata::is_file)?;
            let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            Some((modified, e.path(), id.to_string()))
        })
        .collect();
    // Keep the most recently changed, then read them in a stable order.
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.truncate(MAX_SUBAGENT_FILES);
    found.sort_by(|a, b| a.1.cmp(&b.1));
    found.into_iter().map(|(_, p, id)| (p, id)).collect()
}

/// The `agentType` of the `agent-<id>.meta.json` next to a subagent transcript.
fn agent_type_from_meta(transcript: &Path) -> Option<String> {
    let meta = transcript.with_extension("meta.json");
    let size = std::fs::metadata(&meta).ok()?.len();
    if size > MAX_META_BYTES {
        return None;
    }
    let v: Value = serde_json::from_slice(&std::fs::read(&meta).ok()?).ok()?;
    v.get("agentType")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty() && t.len() <= MAX_ID_BYTES)
        .map(str::to_string)
}

/// The top-level `timestamp` of a transcript line, in Unix ms (parsed without building the line).
fn line_timestamp(line: &[u8]) -> Option<u64> {
    #[derive(serde::Deserialize)]
    struct Ts<'a> {
        #[serde(borrow, default)]
        timestamp: Option<std::borrow::Cow<'a, str>>,
    }
    let ts: Ts<'_> = serde_json::from_slice(line).ok()?;
    parse_rfc3339_ms(ts.timestamp.as_deref()?)
}

/// Reads one line (without its `\n` or `\r\n`) into `buf`, keeping at most `cap` bytes and
/// discarding the rest. Returns the line's full length, or `None` at the end of the input.
fn read_line_capped<R: BufRead>(
    reader: &mut R,
    cap: usize,
    buf: &mut Vec<u8>,
) -> io::Result<Option<u64>> {
    let mut total: u64 = 0;
    let mut any = false;
    loop {
        let (consumed, newline) = {
            let available = match reader.fill_buf() {
                Ok(b) => b,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if available.is_empty() {
                break;
            }
            any = true;
            let (chunk, consumed, newline) = match available.iter().position(|b| *b == b'\n') {
                Some(i) => (&available[..i], i + 1, true),
                None => (available, available.len(), false),
            };
            let room = cap.saturating_sub(buf.len());
            buf.extend_from_slice(&chunk[..chunk.len().min(room)]);
            total = total.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
            (consumed, newline)
        };
        reader.consume(consumed);
        if newline {
            break;
        }
    }
    if !any {
        return Ok(None);
    }
    if buf.last() == Some(&b'\r') && u64::try_from(buf.len()).ok() == Some(total) {
        buf.pop();
        total = total.saturating_sub(1);
    }
    Ok(Some(total))
}

/// The input of a tool call waiting for its result, as its `PostToolUse` will repeat it.
enum PendingInput {
    /// The input as JSON text: it takes what it counts against the budget, where the parsed
    /// tree could take tens of times more.
    Json(Box<str>),
    /// An input past the budget: only its size.
    Summary(usize),
}

impl PendingInput {
    /// Bytes it holds.
    fn held_bytes(&self) -> usize {
        match self {
            PendingInput::Json(text) => text.len(),
            PendingInput::Summary(_) => 0,
        }
    }

    /// The input for `PostToolUse` (parsed again from its text), or its size summary.
    fn to_value(&self) -> Value {
        let summary = |n: usize| json!({"glassbox_truncated": true, "original_bytes": n});
        match self {
            PendingInput::Json(text) => {
                serde_json::from_str(text).unwrap_or_else(|_| summary(text.len()))
            }
            PendingInput::Summary(n) => summary(*n),
        }
    }
}

/// A tool call waiting for its result.
struct PendingTool {
    name: String,
    input: PendingInput,
    /// What `input` (and the id and name) count against [`MAX_PENDING_INPUT_BYTES`].
    held_bytes: usize,
    agent: Option<String>,
    /// When the call was made (its line's timestamp), for the result's `duration_ms`.
    ts: Option<u64>,
    /// Size of the line that opened it (to decide when a payload needs a size check).
    bytes: usize,
}

/// A message that ended its turn; the turn ends once its last line has been read.
struct PendingStop {
    message_id: Option<String>,
    agent: Option<String>,
    ts: Option<u64>,
}

/// A slash command typed as a prompt, held until it is known to start a turn: a local command
/// (`/model`, `/autocompact`, ...) runs without one and is dropped.
struct DeferredPrompt {
    ts: Option<u64>,
    text: String,
    bytes: usize,
}

/// A prompt a person typed (see [`human_prompt`]).
struct Prompt {
    text: String,
    /// It is a slash command.
    command: bool,
}

/// A subagent seen in sidechain lines and not stopped yet.
#[derive(Default)]
struct AgentState {
    kind: Option<String>,
    last_text: Option<String>,
}

struct Converter<'a> {
    /// Borrowed by [`Replay`]; owned by [`LineConverter`].
    opts: Cow<'a, ReplayOptions>,
    /// Steps made and not yet handed out (those of the line being converted).
    out: VecDeque<Step>,
    /// Steps made so far (for [`ReplayOptions::limit`]).
    emitted: usize,
    stats: ReplayStats,
    full: bool,
    last_ts: Option<u64>,
    session_id: Option<String>,
    cwd: Option<String>,
    permission_mode: Option<String>,
    /// Hashes of the sessions that got their `SessionStart`.
    sessions: HashSet<u64>,
    pending: HashMap<String, PendingTool>,
    pending_order: VecDeque<String>,
    /// Sum of the pending calls' `held_bytes`.
    pending_bytes: usize,
    /// Hashes of the call ids opened lately (at most [`MAX_SEEN_TOOLS`]), oldest first.
    seen_tools: HashSet<u64>,
    seen_order: VecDeque<u64>,
    agents: HashMap<String, AgentState>,
    turn_open: bool,
    turn: u64,
    last_text: Option<String>,
    next_text: u64,
    next_tool: u64,
    pending_stop: Option<PendingStop>,
    deferred: Option<DeferredPrompt>,
    /// The subagent whose transcript file the current line came from (merged files).
    hint: Option<String>,
    /// The type of [`Self::hint`], when its meta file names one.
    hint_kind: Option<String>,
}

/// Per-line context of the events it produces.
struct LineCtx {
    ts: Option<u64>,
    agent: Option<String>,
    bytes: usize,
}

impl<'a> Converter<'a> {
    fn new(opts: Cow<'a, ReplayOptions>) -> Self {
        Self {
            full: opts.limit == Some(0),
            opts,
            out: VecDeque::new(),
            emitted: 0,
            stats: ReplayStats::default(),
            last_ts: None,
            session_id: None,
            cwd: None,
            permission_mode: None,
            sessions: HashSet::new(),
            pending: HashMap::new(),
            pending_order: VecDeque::new(),
            pending_bytes: 0,
            seen_tools: HashSet::new(),
            seen_order: VecDeque::new(),
            agents: HashMap::new(),
            turn_open: false,
            turn: 0,
            last_text: None,
            next_text: 0,
            next_tool: 0,
            pending_stop: None,
            deferred: None,
            hint: None,
            hint_kind: None,
        }
    }

    /// Notes which file the next line comes from (see [`LineSource::line_agent`]).
    fn set_hint(&mut self, agent: Option<(&str, Option<&str>)>) {
        match agent {
            None => {
                self.hint = None;
                self.hint_kind = None;
            }
            Some((id, kind)) => {
                if self.hint.as_deref() != Some(id) {
                    self.hint = Some(id.to_string());
                    self.hint_kind = kind.map(str::to_string);
                }
            }
        }
    }

    /// The subagent a sidechain line belongs to: its own `agentId`, else the file's.
    fn sidechain_id(&self, obj: &Map<String, Value>) -> Option<String> {
        str_field(obj, "agentId")
            .filter(|a| !a.is_empty() && a.len() <= MAX_ID_BYTES)
            .map(str::to_string)
            .or_else(|| self.hint.clone())
    }

    /// The end of the transcript: ends what is still open, unless a tool call still waits for its
    /// result (the session was still running, or was killed, when the file was read): that call
    /// and its turn (or its subagent) are left open, as they were.
    fn finish(&mut self) {
        self.flush_stop();
        self.flush_deferred();
        let ts = self.last_ts;
        let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        let main_pending = self.pending.values().filter(|p| p.agent.is_none()).count();
        self.stats.pending_at_end = count(self.pending.len());
        self.stats.pending_in_subagents = count(self.pending.len() - main_pending);
        // Subagents whose calls all ended are done (a subagent's last message may never say
        // `end_turn`: workflow subagents end on a tool call).
        let busy: HashSet<&str> = self
            .pending
            .values()
            .filter_map(|p| p.agent.as_deref())
            .collect();
        let mut done: Vec<String> = self
            .agents
            .keys()
            .filter(|a| !busy.contains(a.as_str()))
            .cloned()
            .collect();
        done.sort();
        // A live chat (backfill) leaves open what is still open: it is still running.
        if !self.opts.close_at_end {
            done.clear();
        }
        for agent in done {
            self.subagent_stop(ts, &agent);
        }
        // Only the main thread's calls keep its turn open. A transcript of sidechain lines alone
        // never opens a turn of its own.
        if self.opts.close_at_end
            && main_pending == 0
            && (self.turn_open || (self.turn == 0 && self.emitted > 0))
        {
            self.stop(ts);
        }
        if self.full && self.opts.limit.is_some() {
            self.stats.limited = true;
        }
        // The calls left open are not needed any more.
        self.pending.clear();
        self.pending_order.clear();
        self.pending_bytes = 0;
    }

    // ------------------------------------------------------------------------------------------
    // Lines
    // ------------------------------------------------------------------------------------------

    /// Reads one line: salvages it if it cannot be parsed within bounds, else returns it
    /// parsed (with its size) for [`Self::convert`], so that its text can be freed first.
    fn parse(&mut self, raw: &[u8], total: u64, truncated: bool) -> Option<Map<String, Value>> {
        if raw.iter().all(u8::is_ascii_whitespace) && !truncated {
            return None;
        }
        self.stats.lines += 1;
        // A line too long, or with too many values to parse into a tree of bounded size (a value
        // takes 30 to 250 bytes parsed, against 2 as text), is salvaged instead.
        if truncated || json_values_over(raw, self.opts.max_line_values) {
            self.oversized(raw, total);
            return None;
        }
        if let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(raw) {
            Some(obj)
        } else {
            self.stats.malformed += 1;
            None
        }
    }

    /// Converts a parsed line of `bytes` bytes.
    fn convert(&mut self, obj: Map<String, Value>, bytes: usize) {
        match str_field(&obj, "type") {
            Some("user") => self.user(obj, bytes),
            Some("assistant") => self.assistant(obj, bytes),
            Some("system") => {
                // A slash command that ran locally: it started no turn.
                if str_field(&obj, "subtype") == Some("local_command") {
                    self.drop_deferred();
                }
                self.stats.ignored += 1;
            }
            Some("custom-title" | "agent-name") => {
                if let Some(t) = line_title(&obj) {
                    self.stats.title = Some(t);
                }
                self.stats.ignored += 1;
            }
            _ => self.stats.ignored += 1,
        }
    }

    /// The subagent a line belongs to: `Ok(None)` for the main thread, `Err(())` for a sidechain
    /// line that cannot be attributed.
    fn line_agent(&mut self, obj: &Map<String, Value>) -> Result<Option<String>, ()> {
        if !bool_field(obj, "isSidechain") && self.hint.is_none() {
            return Ok(None);
        }
        match self.sidechain_id(obj) {
            Some(a) => Ok(Some(a)),
            None => {
                self.stats.sidechain_skipped += 1;
                Err(())
            }
        }
    }

    fn note_context(&mut self, obj: &Map<String, Value>) {
        if let Some(s) = str_field(obj, "sessionId").filter(|s| !s.is_empty())
            && self.session_id.as_deref() != Some(s)
        {
            self.session_id = Some(s.to_string());
        }
        if let Some(c) = str_field(obj, "cwd").filter(|s| !s.is_empty())
            && self.cwd.as_deref() != Some(c)
        {
            self.cwd = Some(c.to_string());
        }
        if let Some(m) = str_field(obj, "permissionMode").filter(|s| !s.is_empty()) {
            self.permission_mode = Some(m.to_string());
        }
    }

    fn user(&mut self, mut obj: Map<String, Value>, bytes: usize) {
        self.flush_stop();
        let Ok(agent) = self.line_agent(&obj) else {
            return;
        };
        self.note_context(&obj);
        let ctx = LineCtx {
            ts: str_field(&obj, "timestamp").and_then(parse_rfc3339_ms),
            agent,
            bytes,
        };
        let content = obj.get("message").and_then(|m| m.get("content"));
        if content.is_some_and(is_local_command_output) {
            self.drop_deferred();
        }
        match content {
            Some(Value::Array(blocks)) if blocks.iter().any(is_tool_result) => {
                self.flush_deferred();
                // Taken out of the line rather than copied: results and inputs can be large.
                let blocks = match obj
                    .get_mut("message")
                    .and_then(|m| m.get_mut("content"))
                    .map(Value::take)
                {
                    Some(Value::Array(blocks)) => blocks,
                    _ => Vec::new(),
                };
                let structured = obj.remove("toolUseResult").filter(|v| !v.is_null());
                self.tool_results(structured, blocks, &ctx);
            }
            Some(content) if ctx.agent.is_none() => match human_prompt(&obj, content) {
                Some(Prompt {
                    text,
                    command: true,
                }) => {
                    self.flush_deferred();
                    self.deferred = Some(DeferredPrompt {
                        ts: ctx.ts,
                        text,
                        bytes: ctx.bytes,
                    });
                }
                Some(Prompt { text, .. }) => self.prompt(ctx.ts, text, ctx.bytes),
                None => self.stats.ignored += 1,
            },
            // A subagent's transcript replayed on its own: its task (the first sidechain text)
            // opens the turn its calls belong to.
            Some(content) if self.turn == 0 && !self.turn_open && self.deferred.is_none() => {
                match typed_text(content) {
                    Some(task) => self.prompt(ctx.ts, task, ctx.bytes),
                    None => self.stats.ignored += 1,
                }
            }
            _ => self.stats.ignored += 1,
        }
    }

    /// Emits the slash command held back, now that something follows it.
    fn flush_deferred(&mut self) {
        if let Some(d) = self.deferred.take() {
            self.prompt(d.ts, d.text, d.bytes);
        }
    }

    /// Forgets the slash command held back: it ran locally.
    fn drop_deferred(&mut self) {
        if self.deferred.take().is_some() {
            self.stats.ignored += 1;
        }
    }

    fn prompt(&mut self, ts: Option<u64>, prompt: String, bytes: usize) {
        self.flush_deferred();
        if self.stats.first_prompt.is_none() && crate::chat_cmd::parse(&prompt).is_none() {
            let first = prompt.trim();
            if !first.is_empty() {
                self.stats.first_prompt = Some(
                    crate::redact::redact_title(first)
                        .chars()
                        .take(MAX_TITLE_CHARS)
                        .collect(),
                );
            }
        }
        if self.turn_open {
            self.stop(ts);
        }
        self.turn = self.turn.wrapping_add(1);
        self.turn_open = true;
        self.last_text = None;
        let mut extra = Map::new();
        extra.insert("prompt".into(), Value::String(prompt));
        self.emit(ts, "UserPromptSubmit", None, extra, bytes);
    }

    fn tool_results(&mut self, mut structured: Option<Value>, blocks: Vec<Value>, ctx: &LineCtx) {
        let results: Vec<Map<String, Value>> = blocks
            .into_iter()
            .filter(is_tool_result)
            .filter_map(|b| match b {
                Value::Object(o) => Some(o),
                _ => None,
            })
            .collect();
        let single = results.len() == 1;
        for mut block in results {
            let Some(id) = str_field(&block, "tool_use_id").filter(|s| !s.is_empty()) else {
                self.stats.unmatched_results += 1;
                continue;
            };
            let Some(call) = self.take_pending(id) else {
                self.stats.unmatched_results += 1;
                continue;
            };
            let agent = call.agent.clone().or_else(|| ctx.agent.clone());
            let bytes = call.bytes.saturating_add(ctx.bytes);
            let mut extra = Map::new();
            extra.insert("tool_name".into(), Value::String(call.name.clone()));
            extra.insert("tool_input".into(), call.input.to_value());
            extra.insert("tool_use_id".into(), Value::String(id.to_string()));
            // How long the call took as recorded, not as replayed: the tool's own figure, else
            // the time between the call and its result.
            let recorded = structured
                .as_ref()
                .filter(|_| single)
                .and_then(|s| s.get("durationMs"))
                .and_then(Value::as_u64);
            let elapsed = match (call.ts, ctx.ts) {
                (Some(start), Some(end)) => Some(end.saturating_sub(start)),
                _ => None,
            };
            if let Some(ms) = recorded.or(elapsed) {
                extra.insert("duration_ms".into(), json!(ms));
            }
            if bool_field(&block, "is_error") {
                let error = block
                    .get("content")
                    .and_then(result_text)
                    .or_else(|| {
                        structured
                            .as_ref()
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .map(|e| strip_tool_use_error(&e))
                    .filter(|e| !e.trim().is_empty())
                    .unwrap_or_else(|| "tool failed".to_string());
                let interrupted = is_interrupt_marker(&error);
                extra.insert("error".into(), Value::String(error));
                extra.insert("is_interrupt".into(), Value::Bool(interrupted));
                self.emit(ctx.ts, "PostToolUseFailure", agent.as_deref(), extra, bytes);
            } else {
                let response = match structured.take() {
                    Some(s) if single => s,
                    _ => block.remove("content").unwrap_or(Value::Null),
                };
                if matches!(call.name.as_str(), "Agent" | "Task") {
                    self.agent_finished(ctx.ts, &response);
                }
                extra.insert("tool_response".into(), response);
                self.emit(ctx.ts, "PostToolUse", agent.as_deref(), extra, bytes);
            }
        }
    }

    /// A completed `Agent`/`Task` result names the subagent that ran it: stop it if its
    /// sidechain was replayed and it has not stopped yet.
    fn agent_finished(&mut self, ts: Option<u64>, response: &Value) {
        let Some(agent_id) = response.get("agentId").and_then(Value::as_str) else {
            return;
        };
        let launched_only = response
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("launched"));
        if launched_only || !self.agents.contains_key(agent_id) {
            return;
        }
        let agent_id = agent_id.to_string();
        self.subagent_stop(ts, &agent_id);
    }

    fn assistant(&mut self, mut obj: Map<String, Value>, bytes: usize) {
        let message_id = obj
            .get("message")
            .and_then(Value::as_object)
            .and_then(|m| str_field(m, "id"))
            .map(str::to_string);
        let agent = if bool_field(&obj, "isSidechain") || self.hint.is_some() {
            self.sidechain_id(&obj)
        } else {
            None
        };
        let same_message = self.pending_stop.as_ref().is_some_and(|p| {
            p.message_id.is_some() && p.message_id == message_id && p.agent == agent
        });
        if !same_message {
            self.flush_stop();
        }
        let Ok(agent) = self.line_agent(&obj) else {
            return;
        };
        self.note_context(&obj);
        // Claude answers: the slash command held back started a turn.
        self.flush_deferred();
        let ctx = LineCtx {
            ts: str_field(&obj, "timestamp").and_then(parse_rfc3339_ms),
            agent,
            bytes,
        };
        let Some(Value::Object(mut message)) = obj.remove("message") else {
            self.stats.ignored += 1;
            return;
        };
        // Lines Claude Code writes itself ("No response requested." after an interruption, API
        // errors) are not Claude's reply. An API error shows as a notice.
        if bool_field(&obj, "isApiErrorMessage")
            || str_field(&message, "model") == Some("<synthetic>")
        {
            let text = message.get("content").and_then(result_text);
            match text.filter(|t| !t.trim().is_empty()) {
                Some(text) if bool_field(&obj, "isApiErrorMessage") && ctx.agent.is_none() => {
                    let mut extra = Map::new();
                    extra.insert("title".into(), Value::String("API error".into()));
                    extra.insert("message".into(), Value::String(text));
                    self.emit(ctx.ts, "Notification", None, extra, ctx.bytes);
                }
                _ => self.stats.ignored += 1,
            }
            return;
        }
        let mut produced = false;
        // The blocks are taken out of the line rather than copied: tool inputs can be large.
        match message.remove("content") {
            Some(Value::String(text)) => produced |= self.assistant_text(&ctx, text),
            Some(Value::Array(blocks)) => {
                for block in blocks {
                    let Value::Object(mut block) = block else {
                        continue;
                    };
                    match str_field(&block, "type") {
                        Some("text") => {
                            let text = match block.remove("text") {
                                Some(Value::String(t)) => t,
                                _ => String::new(),
                            };
                            produced |= self.assistant_text(&ctx, text);
                        }
                        Some("tool_use") => {
                            self.tool_use(&ctx, block);
                            produced = true;
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if !produced {
            self.stats.ignored += 1;
        }
        if matches!(
            str_field(&message, "stop_reason"),
            Some("end_turn" | "stop_sequence")
        ) {
            self.pending_stop = Some(PendingStop {
                message_id,
                agent: ctx.agent,
                ts: ctx.ts,
            });
        }
    }

    fn assistant_text(&mut self, ctx: &LineCtx, text: String) -> bool {
        if text.trim().is_empty() {
            return false;
        }
        if let Some(agent) = &ctx.agent {
            self.ensure_agent(ctx.ts, agent);
            if let Some(state) = self.agents.get_mut(agent) {
                state.last_text = Some(clip_text(&text, MAX_AGENT_TEXT_BYTES));
            }
            return false;
        }
        self.turn_open = true;
        self.last_text = Some(clip_text(&text, MAX_TEXT_BYTES));
        self.next_text = self.next_text.wrapping_add(1);
        let session = self.current_session();
        let mut extra = Map::new();
        extra.insert(
            "turn_id".into(),
            Value::String(format!("{session}-replay-turn-{}", self.turn)),
        );
        extra.insert(
            "message_id".into(),
            Value::String(format!("{session}-replay-text-{}", self.next_text)),
        );
        extra.insert("index".into(), json!(0));
        extra.insert("final".into(), Value::Bool(true));
        extra.insert("delta".into(), Value::String(text));
        self.emit(ctx.ts, "MessageDisplay", None, extra, ctx.bytes);
        true
    }

    fn tool_use(&mut self, ctx: &LineCtx, mut block: Map<String, Value>) {
        let id = match str_field(&block, "id").filter(|s| !s.is_empty()) {
            Some(id) => id.to_string(),
            None => {
                self.next_tool = self.next_tool.wrapping_add(1);
                format!("replay-tool-{}", self.next_tool)
            }
        };
        let name = str_field(&block, "name")
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown")
            .to_string();
        let input = block
            .remove("input")
            .unwrap_or_else(|| Value::Object(Map::new()));
        self.open_tool(ctx, id, name, input);
    }

    fn open_tool(&mut self, ctx: &LineCtx, id: String, name: String, input: Value) {
        if ctx.agent.is_none() {
            self.turn_open = true;
        }
        self.note_seen(&id);
        // The input is kept as JSON text until the result repeats it, within a budget that
        // counts that text (what it takes in memory); past it, its size summary. It is measured
        // before anything is kept.
        let room = self
            .opts
            .max_pending_input_bytes
            .saturating_sub(self.pending_bytes)
            .saturating_sub(id.len().saturating_add(name.len()));
        let input_bytes = json_len(&input);
        let kept = if input_bytes <= room {
            // Written into a buffer of the exact size: no doubling on the way.
            let mut text = Vec::with_capacity(input_bytes);
            serde_json::to_writer(&mut text, &input)
                .ok()
                .and_then(|()| String::from_utf8(text).ok())
                .map(|t| PendingInput::Json(t.into_boxed_str()))
        } else {
            None
        };
        let kept = kept.unwrap_or(PendingInput::Summary(input_bytes));
        let held = kept
            .held_bytes()
            .saturating_add(id.len())
            .saturating_add(name.len());
        let mut extra = Map::new();
        extra.insert("tool_name".into(), Value::String(name.clone()));
        extra.insert("tool_input".into(), input);
        extra.insert("tool_use_id".into(), Value::String(id.clone()));
        self.emit(ctx.ts, "PreToolUse", ctx.agent.as_deref(), extra, ctx.bytes);
        self.put_pending(
            id,
            PendingTool {
                name,
                input: kept,
                held_bytes: held,
                agent: ctx.agent.clone(),
                ts: ctx.ts,
                bytes: ctx.bytes,
            },
        );
    }

    /// Remembers that the call `id` was opened (a bounded set of hashes).
    fn note_seen(&mut self, id: &str) {
        let h = hash_str(id);
        if self.seen_tools.insert(h) {
            self.seen_order.push_back(h);
        }
        while self.seen_order.len() > MAX_SEEN_TOOLS {
            if let Some(old) = self.seen_order.pop_front() {
                self.seen_tools.remove(&old);
            }
        }
    }

    /// A line too long to keep: closes the calls whose results it holds and opens the calls it
    /// makes, as far as their ids can be found in the bytes kept. A call is opened only when the
    /// id and the name found belong to the same `tool_use` block (both before its `input` and
    /// before the next block) and the id was not opened before; at most [`MAX_SALVAGED_CALLS`].
    fn oversized(&mut self, head: &[u8], total: u64) {
        self.stats.oversized += 1;
        self.flush_stop();
        self.flush_deferred();
        let sidechain = self.hint.is_some() || contains(head, br#""isSidechain":true"#);
        let agent = if sidechain {
            match salvage_string(head, "agentId")
                .filter(|a| !a.is_empty() && a.len() <= MAX_ID_BYTES)
                .or_else(|| self.hint.clone())
            {
                Some(a) => Some(a),
                None => {
                    self.stats.sidechain_skipped += 1;
                    return;
                }
            }
        } else {
            None
        };
        let summary = json!({"glassbox_truncated": true, "original_bytes": total});
        let ctx = LineCtx {
            ts: None,
            agent,
            bytes: 0,
        };
        let mut closed = false;
        salvage_each(head, "tool_use_id", |id| {
            if let Some(call) = self.take_pending(&id) {
                let mut extra = Map::new();
                extra.insert("tool_name".into(), Value::String(call.name));
                extra.insert("tool_input".into(), call.input.to_value());
                extra.insert("tool_use_id".into(), Value::String(id));
                extra.insert("tool_response".into(), summary.clone());
                let agent = call.agent.or_else(|| ctx.agent.clone());
                self.emit(None, "PostToolUse", agent.as_deref(), extra, call.bytes);
                closed = true;
            }
            !self.pending.is_empty()
        });
        if closed {
            return;
        }
        const OPENER: &[u8] = br#""type":"tool_use""#;
        let mut opened = 0;
        let mut next = find(head, OPENER);
        while let Some(start) = next {
            next = find(&head[start + 1..], OPENER).map(|n| start + 1 + n);
            let mut end = (start + SALVAGE_WINDOW).min(head.len());
            if let Some(n) = next {
                end = end.min(n);
            }
            let mut block = &head[start..end];
            // The input may hold any keys: only what comes before it names the call.
            if let Some(i) = find(block, br#""input""#) {
                block = &block[..i];
            }
            let pair = (salvage_string(block, "id"), salvage_string(block, "name"));
            let (Some(id), Some(name)) = pair else {
                self.stats.salvage_skipped += 1;
                continue;
            };
            if id.is_empty()
                || name.is_empty()
                || opened >= MAX_SALVAGED_CALLS
                || self.pending.contains_key(&id)
                || self.seen_tools.contains(&hash_str(&id))
            {
                self.stats.salvage_skipped += 1;
                continue;
            }
            self.open_tool(&ctx, id, name, summary.clone());
            opened += 1;
        }
    }

    // ------------------------------------------------------------------------------------------
    // Turns and subagents
    // ------------------------------------------------------------------------------------------

    fn flush_stop(&mut self) {
        let Some(p) = self.pending_stop.take() else {
            return;
        };
        match p.agent {
            Some(agent) => {
                if self.agents.contains_key(&agent) {
                    self.subagent_stop(p.ts, &agent);
                }
            }
            None => {
                if self.turn_open {
                    self.stop(p.ts);
                }
            }
        }
    }

    fn stop(&mut self, ts: Option<u64>) {
        self.turn_open = false;
        let text = self.last_text.take().unwrap_or_default();
        let bytes = text.len();
        let mut extra = Map::new();
        extra.insert("stop_hook_active".into(), Value::Bool(false));
        extra.insert("last_assistant_message".into(), Value::String(text));
        self.emit(ts, "Stop", None, extra, bytes);
    }

    fn subagent_stop(&mut self, ts: Option<u64>, agent_id: &str) {
        let Some(state) = self.agents.remove(agent_id) else {
            return;
        };
        let mut extra = Map::new();
        extra.insert("stop_hook_active".into(), Value::Bool(false));
        extra.insert("agent_id".into(), Value::String(agent_id.to_string()));
        if let Some(kind) = state.kind {
            extra.insert("agent_type".into(), Value::String(kind));
        }
        let text = state.last_text.unwrap_or_default();
        let bytes = text.len();
        extra.insert("last_assistant_message".into(), Value::String(text));
        self.emit(ts, "SubagentStop", None, extra, bytes);
    }

    /// Emits `SubagentStart` the first time a subagent is seen.
    fn ensure_agent(&mut self, ts: Option<u64>, agent_id: &str) {
        if self.agents.contains_key(agent_id) || self.agents.len() >= MAX_OPEN_AGENTS {
            return;
        }
        let kind = if self.hint.as_deref() == Some(agent_id) {
            self.hint_kind.clone()
        } else {
            None
        };
        self.agents.insert(
            agent_id.to_string(),
            AgentState {
                kind,
                last_text: None,
            },
        );
        self.push(ts, "SubagentStart", Some(agent_id), Map::new(), 0);
    }

    // ------------------------------------------------------------------------------------------
    // Pending tool calls
    // ------------------------------------------------------------------------------------------

    fn put_pending(&mut self, id: String, call: PendingTool) {
        self.pending_bytes = self.pending_bytes.saturating_add(call.held_bytes);
        match self.pending.insert(id.clone(), call) {
            Some(old) => self.pending_bytes = self.pending_bytes.saturating_sub(old.held_bytes),
            None => self.pending_order.push_back(id),
        }
        while self.pending.len() > MAX_PENDING_TOOLS {
            let Some(old) = self.pending_order.pop_front() else {
                break;
            };
            if let Some(old) = self.pending.remove(&old) {
                self.pending_bytes = self.pending_bytes.saturating_sub(old.held_bytes);
            }
        }
        if self.pending_order.len() > MAX_PENDING_TOOLS * 2 {
            let pending = &self.pending;
            self.pending_order.retain(|id| pending.contains_key(id));
        }
    }

    fn take_pending(&mut self, id: &str) -> Option<PendingTool> {
        let call = self.pending.remove(id)?;
        self.pending_bytes = self.pending_bytes.saturating_sub(call.held_bytes);
        Some(call)
    }

    // ------------------------------------------------------------------------------------------
    // Output
    // ------------------------------------------------------------------------------------------

    fn current_session(&self) -> String {
        self.session_id
            .clone()
            .unwrap_or_else(|| self.opts.fallback_session_id.clone())
    }

    /// Emits an event, preceded by `SessionStart` for a new session and `SubagentStart` for a
    /// new subagent.
    fn emit(
        &mut self,
        ts: Option<u64>,
        event: &str,
        agent: Option<&str>,
        extra: Map<String, Value>,
        bytes: usize,
    ) {
        self.flush_deferred();
        let session = hash_str(&self.current_session());
        if !self.sessions.contains(&session) && self.sessions.len() < MAX_SESSIONS {
            self.sessions.insert(session);
            let mut start = Map::new();
            start.insert("source".into(), Value::String("startup".into()));
            self.push(ts, "SessionStart", None, start, 0);
        }
        if let Some(agent) = agent {
            self.ensure_agent(ts, agent);
        }
        self.push(ts, event, agent, extra, bytes);
    }

    fn push(
        &mut self,
        ts: Option<u64>,
        event: &str,
        agent: Option<&str>,
        extra: Map<String, Value>,
        bytes: usize,
    ) {
        if self.full {
            return;
        }
        let mut payload = Map::new();
        payload.insert("session_id".into(), Value::String(self.current_session()));
        payload.insert(
            "transcript_path".into(),
            Value::String(self.opts.transcript_path.clone()),
        );
        if let Some(cwd) = &self.cwd {
            payload.insert("cwd".into(), Value::String(cwd.clone()));
        }
        payload.insert(
            "permission_mode".into(),
            Value::String(
                self.permission_mode
                    .clone()
                    .unwrap_or_else(|| "default".to_string()),
            ),
        );
        payload.insert("hook_event_name".into(), Value::String(event.to_string()));
        // Replayed: the files it names are as they are today, not as the session left them.
        payload.insert("glassbox_replay".into(), Value::Bool(true));
        if let Some(agent) = agent {
            payload.insert("agent_id".into(), Value::String(agent.to_string()));
            if let Some(kind) = self.agents.get(agent).and_then(|a| a.kind.clone()) {
                payload.insert("agent_type".into(), Value::String(kind));
            }
        }
        for (k, v) in extra {
            payload.insert(k, v);
        }
        let payload = self.fit(Value::Object(payload), bytes);

        let delay_ms = match (ts, self.last_ts) {
            (Some(t), Some(last)) => t
                .saturating_sub(last)
                .min(u64::try_from(self.opts.max_gap.as_millis()).unwrap_or(u64::MAX)),
            _ => 0,
        };
        if let Some(t) = ts {
            self.last_ts = Some(self.last_ts.map_or(t, |last| last.max(t)));
        }
        let mut envelope = Envelope::new(self.opts.source, payload);
        if let Some(t) = ts.or(self.last_ts) {
            envelope.ts_ms = t;
        }
        self.out.push_back(Step { delay_ms, envelope });
        self.emitted += 1;
        if self.opts.limit.is_some_and(|l| self.emitted >= l) {
            self.full = true;
        }
    }

    /// Replaces a payload that would not fit in a frame by a summary, like `glassbox-hook`.
    /// `bytes` is the size of the lines it came from: payloads from small lines always fit.
    fn fit(&mut self, payload: Value, bytes: usize) -> Value {
        let limit = self
            .opts
            .max_payload_bytes
            .saturating_sub(ENVELOPE_OVERHEAD)
            .max(1);
        if bytes <= limit / 4 {
            return payload;
        }
        let head_cap = TRUNCATED_HEAD_BYTES.min(limit / 4);
        let mut sink = HeadWriter {
            head: Vec::new(),
            cap: head_cap,
            total: 0,
        };
        if serde_json::to_writer(&mut sink, &payload).is_ok() && sink.total <= limit {
            return payload;
        }
        self.stats.truncated_payloads += 1;
        let mut obj = Map::new();
        obj.insert("glassbox_truncated".into(), Value::Bool(true));
        obj.insert("original_bytes".into(), json!(sink.total));
        for key in SALVAGE_KEYS {
            if let Some(v) = payload.get(*key).filter(|v| v.is_string()) {
                obj.insert((*key).to_string(), v.clone());
            }
        }
        obj.insert(
            "head".into(),
            Value::String(String::from_utf8_lossy(&sink.head).into_owned()),
        );
        Value::Object(obj)
    }
}

/// Counts every byte written and keeps the first `cap`.
struct HeadWriter {
    head: Vec<u8>,
    cap: usize,
    total: usize,
}

impl Write for HeadWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = self.cap.saturating_sub(self.head.len());
        self.head.extend_from_slice(&buf[..buf.len().min(room)]);
        self.total = self.total.saturating_add(buf.len());
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Line classification
// ---------------------------------------------------------------------------------------------

fn str_field<'v>(o: &'v Map<String, Value>, key: &str) -> Option<&'v str> {
    o.get(key).and_then(Value::as_str)
}

fn bool_field(o: &Map<String, Value>, key: &str) -> bool {
    o.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn is_tool_result(block: &Value) -> bool {
    block.get("type").and_then(Value::as_str) == Some("tool_result")
}

/// The text of a tool result's `content` (a string, or text blocks joined by newlines).
fn result_text(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => {
            let parts: Vec<&str> = items
                .iter()
                .filter_map(|i| i.get("text").and_then(Value::as_str))
                .collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

/// The prompt a person typed, if this user line holds one (see the module docs).
fn human_prompt(obj: &Map<String, Value>, content: &Value) -> Option<Prompt> {
    if bool_field(obj, "isMeta")
        || bool_field(obj, "isCompactSummary")
        || bool_field(obj, "isVisibleInTranscriptOnly")
    {
        return None;
    }
    if let Some(kind) = obj
        .get("origin")
        .and_then(|o| o.get("kind"))
        .and_then(Value::as_str)
        && kind != "human"
    {
        return None;
    }
    let texts: Vec<&str> = match content {
        Value::String(s) => vec![s.as_str()],
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect(),
        _ => return None,
    };
    for t in &texts {
        let t = t.trim();
        if t.starts_with("[Request interrupted by user") {
            return None;
        }
        if let Some(command) = slash_command(t) {
            return Some(Prompt {
                text: command,
                command: true,
            });
        }
    }
    typed_text(content).map(|text| Prompt {
        text,
        command: false,
    })
}

/// What a person typed in a user line's `content`: each text block without the elements Claude
/// Code wraps its own context in (a `<system-reminder>` block before the prompt, ...), pasted
/// content unwrapped, and a note of attached images (`[image]` alone). `None` when nothing typed
/// is left.
fn typed_text(content: &Value) -> Option<String> {
    let (texts, images): (Vec<&str>, usize) = match content {
        Value::String(s) => (vec![s.as_str()], 0),
        Value::Array(blocks) => (
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect(),
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("image"))
                .count(),
        ),
        _ => return None,
    };
    let kept: Vec<String> = texts
        .iter()
        .map(|t| t.trim())
        .map(|t| strip_leading_wrappers(t.trim()))
        .filter(|t| !t.is_empty() && !is_wrapper(t))
        .map(unwrap_pasted)
        .filter(|t| !t.trim().is_empty())
        .collect();
    let mut text = kept.join("\n");
    let s = if images == 1 { "" } else { "s" };
    match (text.trim().is_empty(), images) {
        (true, 0) => return None,
        (true, 1) => text = "[image]".to_string(),
        (true, n) => text = format!("[{n} images]"),
        (false, 0) => {}
        (false, n) => text.push_str(&format!(" [+{n} image{s}]")),
    }
    Some(text)
}

/// Whether a user line's content is the output of a slash command that ran locally.
fn is_local_command_output(content: &Value) -> bool {
    let starts = |t: &str| {
        let t = t.trim_start();
        t.starts_with("<local-command-stdout>") || t.starts_with("<local-command-stderr>")
    };
    match content {
        Value::String(s) => starts(s),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .any(starts),
        _ => false,
    }
}

/// `text` without the Claude Code elements it starts with (`<system-reminder>…</system-reminder>`
/// and the like: tags with a `-` or `_`, so typed HTML such as `<b>…</b>` stays).
pub(crate) fn strip_leading_wrappers(mut text: &str) -> &str {
    loop {
        let Some(tag) = wrapper_tag(text).filter(|t| t.contains(['-', '_'])) else {
            return text;
        };
        let close = format!("</{tag}>");
        let Some(at) = text.find(&close) else {
            return text;
        };
        text = text[at + close.len()..].trim_start();
    }
}

/// `<pasted_content id="…">text</pasted_content …>` (closed or not) replaced by its text.
fn unwrap_pasted(text: &str) -> String {
    const OPEN: &str = "<pasted_content";
    const CLOSE: &str = "</pasted_content";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(OPEN) {
        let Some(open_end) = rest[at..].find('>').map(|e| at + e + 1) else {
            break;
        };
        out.push_str(&rest[..at]);
        let body = &rest[open_end..];
        match body.find(CLOSE) {
            Some(close) => {
                out.push_str(body[..close].trim());
                let after = &body[close..];
                rest = after.find('>').map_or("", |e| &after[e + 1..]);
            }
            None => {
                out.push_str(body.trim());
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// A tool error without the `<tool_use_error>…</tool_use_error>` Claude Code wraps it in.
/// Whether a failed call's error is Claude Code's own mark of a call the user interrupted (Esc):
/// the text is, or starts with, `[Request interrupted by user]` or `[Request interrupted by user
/// for tool use]`. A command's output that only mentions the words (a `grep` hit) is not.
fn is_interrupt_marker(error: &str) -> bool {
    let t = error.trim_start();
    t.starts_with("[Request interrupted by user]")
        || t.starts_with("[Request interrupted by user for tool use]")
}

fn strip_tool_use_error(error: &str) -> String {
    let t = error.trim();
    match t.strip_prefix("<tool_use_error>") {
        Some(inner) => inner
            .trim_end()
            .strip_suffix("</tool_use_error>")
            .unwrap_or(inner)
            .trim()
            .to_string(),
        None => error.to_string(),
    }
}

/// `/name args` from Claude Code's slash command markup.
fn slash_command(text: &str) -> Option<String> {
    let name = between(text, "<command-name>", "</command-name>")?.trim();
    if name.is_empty() {
        return None;
    }
    let mut prompt = if name.starts_with('/') {
        name.to_string()
    } else {
        format!("/{name}")
    };
    if let Some(args) = between(text, "<command-args>", "</command-args>").map(str::trim)
        && !args.is_empty()
    {
        prompt.push(' ');
        prompt.push_str(args);
    }
    Some(prompt)
}

fn between<'t>(text: &'t str, open: &str, close: &str) -> Option<&'t str> {
    let start = text.find(open)? + open.len();
    let len = text[start..].find(close)?;
    Some(&text[start..start + len])
}

/// True for text that starts with an element Claude Code wraps its own messages in
/// (`<system-reminder>`, `<local-command-stdout>`, `<task-notification>`, …) and closes it.
fn is_wrapper(text: &str) -> bool {
    wrapper_tag(text).is_some_and(|tag| text.contains(&format!("</{tag}>")))
}

/// Elements Claude Code sends the agent as a prompt of its own, which no person types.
const OWN_PROMPT_TAGS: [&str; 5] = [
    "task-notification",
    "system-reminder",
    "local-command-caveat",
    "local-command-stdout",
    "local-command-stderr",
];

/// What Claude Code writes after a background task's notice.
const NOTICE_TRAILERS: [&str; 2] = ["Read the output file", "Full transcript available at"];

/// Whether `prompt` (of a live `UserPromptSubmit`) is Claude Code's own message to the agent, not
/// something a person typed: nothing but such elements (`OWN_PROMPT_TAGS`), or a background
/// task's notice (`<task-notification>…`) and where to read its output. Stricter than what a
/// transcript line is read with, which also says where its prompt came from: any other tag may
/// be a person's.
pub fn is_own_prompt(prompt: &str) -> bool {
    let mut rest = prompt.trim();
    loop {
        let Some(tag) = wrapper_tag(rest).filter(|t| OWN_PROMPT_TAGS.contains(t)) else {
            return false;
        };
        let close = format!("</{tag}>");
        let Some(at) = rest.find(&close) else {
            return false;
        };
        let after = rest[at + close.len()..].trim_start();
        let trailer =
            tag == "task-notification" && NOTICE_TRAILERS.iter().any(|t| after.starts_with(t));
        if trailer || after.is_empty() {
            return true;
        }
        rest = after;
    }
}

/// The tag of the element `text` starts with, if it is a plain lowercase tag (`<name>`, two
/// characters or more).
fn wrapper_tag(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('<')?;
    let tag = &rest[..rest.find('>')?];
    let valid = tag.len() > 1
        && tag.starts_with(|c: char| c.is_ascii_lowercase())
        && tag
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    valid.then_some(tag)
}

// ---------------------------------------------------------------------------------------------
// Salvaging oversized lines
// ---------------------------------------------------------------------------------------------

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    let mut from = 0;
    while let Some(at) = haystack.get(from..)?.iter().position(|b| *b == first) {
        let start = from + at;
        if haystack.get(start + 1..start + needle.len()) == Some(rest) {
            return Some(start);
        }
        from = start + 1;
    }
    None
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    find(haystack, needle).is_some()
}

/// Calls `f` with every `"key": "<string>"` value in `data`, in order, while it returns true.
fn salvage_each(data: &[u8], key: &str, mut f: impl FnMut(String) -> bool) {
    let pattern = format!("\"{key}\"");
    let mut from = 0;
    while let Some(at) = find(&data[from..], pattern.as_bytes()) {
        let after = from + at + pattern.len();
        if let Some(v) = string_after_colon(&data[after..])
            && !f(v)
        {
            return;
        }
        from = after;
    }
}

/// A fixed-size stand-in for a string in the bounded "seen" sets.
fn hash_str(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Whether the JSON text `raw` holds more than `max` values, counted without parsing it: every
/// value but the first follows a `[`, `{` or `,` outside strings (an empty array or object
/// counts one more, which errs on the safe side).
fn json_values_over(raw: &[u8], max: usize) -> bool {
    // Each counted byte needs a value or a closing bracket after it, so a line of n bytes counts
    // at most n / 2 + 1: a short line cannot qualify.
    if raw.len() / 2 < max {
        return false;
    }
    let mut values: usize = 1;
    let mut in_string = false;
    let mut escaped = false;
    for &b in raw {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' | b',' => {
                values += 1;
                if values > max {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Bytes `v` takes as JSON.
fn json_len(v: &Value) -> usize {
    let mut sink = HeadWriter {
        head: Vec::new(),
        cap: 0,
        total: 0,
    };
    let _ = serde_json::to_writer(&mut sink, v);
    sink.total
}

/// `text` cut to at most `max` bytes, at a character boundary.
fn clip_text(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// The first `"key": "<string>"` value in `data`.
fn salvage_string(data: &[u8], key: &str) -> Option<String> {
    let pattern = format!("\"{key}\"");
    let mut from = 0;
    while let Some(at) = find(&data[from..], pattern.as_bytes()) {
        let after = from + at + pattern.len();
        if let Some(v) = string_after_colon(&data[after..]) {
            return Some(v);
        }
        from = after;
    }
    None
}

/// Parses `<ws> : <ws> "<json string>"` at the start of `s`.
fn string_after_colon(s: &[u8]) -> Option<String> {
    let s = skip_ws(s);
    let s = skip_ws(s.strip_prefix(b":")?);
    if s.first() != Some(&b'"') {
        return None;
    }
    let mut stream = serde_json::Deserializer::from_slice(s).into_iter::<String>();
    stream.next()?.ok()
}

fn skip_ws(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t' | b'\r' | b'\n', rest @ ..] = s {
        s = rest;
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Timestamps
// ---------------------------------------------------------------------------------------------

/// Parses an RFC 3339 timestamp (`2025-01-02T03:04:05.678Z`, `…+02:00`) to Unix milliseconds.
/// Returns `None` for anything else, or a time before 1970.
pub fn parse_rfc3339_ms(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> {
        let digits = b.get(from..from + len)?;
        digits.iter().try_fold(0i64, |acc, c| {
            c.is_ascii_digit().then(|| acc * 10 + i64::from(c - b'0'))
        })
    };
    let sep = |at: usize, ok: &[u8]| b.get(at).is_some_and(|c| ok.contains(c));
    let year = num(0, 4)?;
    let month = num(5, 2)?;
    let day = num(8, 2)?;
    let hour = num(11, 2)?;
    let minute = num(14, 2)?;
    let second = num(17, 2)?;
    if !(sep(4, b"-") && sep(7, b"-") && sep(10, b"Tt ") && sep(13, b":") && sep(16, b":")) {
        return None;
    }
    let mut i = 19;
    let mut millis = 0i64;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == start {
            return None;
        }
        for k in 0..3 {
            let d = if start + k < i {
                b[start + k] - b'0'
            } else {
                0
            };
            millis = millis * 10 + i64::from(d);
        }
    }
    let offset_min = match b.get(i) {
        Some(b'Z' | b'z') => {
            i += 1;
            0
        }
        Some(sign @ (b'+' | b'-')) => {
            let sign = if *sign == b'-' { -1 } else { 1 };
            let oh = num(i + 1, 2)?;
            if !sep(i + 3, b":") {
                return None;
            }
            let om = num(i + 4, 2)?;
            if oh > 23 || om > 59 {
                return None;
            }
            i += 6;
            sign * (oh * 60 + om)
        }
        _ => return None,
    };
    if i != b.len()
        || !(1..=12).contains(&month)
        || !(1..=days_in_month(year, month)).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second.min(59) - offset_min * 60;
    let ms = secs.checked_mul(1000)?.checked_add(millis)?;
    u64::try_from(ms).ok()
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventKind;
    use crate::normalize::Normalizer;
    use std::io::Cursor;

    const SESSION: &str = "11111111-2222-3333-4444-555555555555";
    const CWD: &str = "/home/dev/widgets";

    fn ts(sec: u32) -> String {
        format!("2025-03-04T05:06:{sec:02}.250Z")
    }

    fn base(kind: &str, sec: u32) -> Value {
        json!({
            "type": kind,
            "timestamp": ts(sec),
            "sessionId": SESSION,
            "cwd": CWD,
            "isSidechain": false,
            "uuid": format!("u-{kind}-{sec}"),
        })
    }

    fn with(mut v: Value, extra: Value) -> Value {
        if let (Some(o), Value::Object(e)) = (v.as_object_mut(), extra) {
            o.extend(e);
        }
        v
    }

    fn prompt(sec: u32, text: &str) -> Value {
        with(
            base("user", sec),
            json!({"message": {"role": "user", "content": text}}),
        )
    }

    fn assistant(sec: u32, id: &str, stop: Option<&str>, blocks: Value) -> Value {
        with(
            base("assistant", sec),
            json!({"message": {"id": id, "role": "assistant", "model": "claude-test",
                               "content": blocks, "stop_reason": stop}}),
        )
    }

    fn tool_use(sec: u32, msg: &str, id: &str, name: &str, input: Value) -> Value {
        assistant(
            sec,
            msg,
            Some("tool_use"),
            json!([{"type": "tool_use", "id": id, "name": name, "input": input}]),
        )
    }

    fn tool_result(
        sec: u32,
        id: &str,
        content: Value,
        is_error: bool,
        tur: Option<Value>,
    ) -> Value {
        let mut v = with(
            base("user", sec),
            json!({"message": {"role": "user", "content": [
                {"tool_use_id": id, "type": "tool_result", "content": content, "is_error": is_error}
            ]}}),
        );
        if let (Some(t), Some(o)) = (tur, v.as_object_mut()) {
            o.insert("toolUseResult".into(), t);
        }
        v
    }

    fn text(sec: u32, msg: &str, stop: Option<&str>, t: &str) -> Value {
        assistant(sec, msg, stop, json!([{"type": "text", "text": t}]))
    }

    fn jsonl(lines: &[Value]) -> String {
        lines.iter().map(|l| format!("{l}\n")).collect::<String>()
    }

    fn opts() -> ReplayOptions {
        ReplayOptions::new("/home/dev/.claude/projects/widgets/s.jsonl")
    }

    fn convert(input: &str) -> Conversion {
        convert_with(input, &opts())
    }

    fn convert_with(input: &str, o: &ReplayOptions) -> Conversion {
        convert_reader(Cursor::new(input.as_bytes().to_vec()), o)
    }

    fn events(c: &Conversion) -> Vec<&str> {
        c.steps
            .iter()
            .map(|s| {
                s.envelope
                    .payload
                    .get("hook_event_name")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
            })
            .collect()
    }

    fn payload<'c>(c: &'c Conversion, event: &str) -> &'c Value {
        &c.steps
            .iter()
            .find(|s| s.envelope.payload["hook_event_name"] == event)
            .unwrap_or_else(|| panic!("no {event} in {:?}", events(c)))
            .envelope
            .payload
    }

    /// Feeds every envelope through the real normaliser.
    fn normalise(c: &Conversion) -> Vec<EventKind> {
        let mut n = Normalizer::new();
        c.steps
            .iter()
            .flat_map(|s| {
                let env = Envelope::decode_line(&s.envelope.encode_line()).expect("round trip");
                n.normalize(&env)
            })
            .map(|e| e.kind)
            .collect()
    }

    /// A session transcript and its subagent files written into a temp dir; returns the dir and
    /// the session file.
    fn session_dir(
        main: &[Value],
        agents: &[(&str, Option<&str>, Vec<Value>)],
    ) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{SESSION}.jsonl"));
        std::fs::write(&path, jsonl(main)).unwrap();
        if !agents.is_empty() {
            let sub = dir.path().join(SESSION).join("subagents");
            std::fs::create_dir_all(&sub).unwrap();
            for (id, kind, lines) in agents {
                std::fs::write(sub.join(format!("agent-{id}.jsonl")), jsonl(lines)).unwrap();
                if let Some(kind) = kind {
                    std::fs::write(
                        sub.join(format!("agent-{id}.meta.json")),
                        json!({"agentType": kind, "description": "d"}).to_string(),
                    )
                    .unwrap();
                }
            }
        }
        (dir, path)
    }

    /// A line of the subagent `agent`'s own transcript file.
    fn side(v: Value, agent: Option<&str>) -> Value {
        let mut extra = json!({"isSidechain": true});
        if let Some(a) = agent {
            extra["agentId"] = json!(a);
        }
        with(v, extra)
    }

    /// Read from the middle, a first line without a time (a `file-history-snapshot`) does not
    /// set the floor: the subagent lines before the first dated line read are still left out.
    #[test]
    fn tail_floor_waits_for_a_dated_line() {
        let ts = |s: u32| format!("2026-01-01T00:00:{s:02}.000Z");
        let main = [
            json!({"type": "user", "timestamp": ts(1), "message": {"role": "user", "content": "a"}}),
            json!({"type": "file-history-snapshot", "messageId": "m"}),
            json!({"type": "user", "timestamp": ts(5), "message": {"role": "user", "content": "b"}}),
        ];
        let agent = vec![
            json!({"type": "user", "timestamp": ts(2), "isSidechain": true, "tag": "old"}),
            json!({"type": "user", "timestamp": ts(6), "isSidechain": true, "tag": "new"}),
        ];
        let (_dir, path) = session_dir(&main, &[("x", None, agent)]);
        let text = std::fs::read_to_string(&path).unwrap();
        let second = u64::try_from(text.find('\n').unwrap() + 1).unwrap();
        let mut files = SessionFiles::open_at(&path, true, second).unwrap();
        let mut lines = Vec::new();
        let mut buf = Vec::new();
        while files.read_line(usize::MAX, &mut buf).unwrap().is_some() {
            lines.push(String::from_utf8_lossy(&buf).into_owned());
        }
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].contains("file-history-snapshot"));
        assert!(lines[1].contains("\"b\""));
        assert!(lines[2].contains("\"new\""));
    }

    #[test]
    fn subagent_files_are_merged_by_time() {
        let main = [
            prompt(1, "Look into the flaky test"),
            tool_use(
                2,
                "m1",
                "toolu_agent",
                "Agent",
                json!({"description": "Find the flake", "prompt": "find it", "subagent_type": "Explore"}),
            ),
            tool_result(
                9,
                "toolu_agent",
                json!("found it"),
                false,
                Some(
                    json!({"status": "completed", "agentId": "a1", "content": [{"type": "text", "text": "found it"}]}),
                ),
            ),
            text(10, "m2", Some("end_turn"), "It was the clock."),
        ];
        let agent = vec![
            side(prompt(3, "find it"), Some("a1")),
            side(
                tool_use(4, "s1", "toolu_grep", "Grep", json!({"pattern": "sleep"})),
                Some("a1"),
            ),
            // A line that does not name its subagent belongs to the file's.
            side(
                tool_result(5, "toolu_grep", json!("tests/clock.rs"), false, None),
                None,
            ),
            side(
                text(6, "s2", Some("end_turn"), "The clock test sleeps."),
                Some("a1"),
            ),
        ];
        let (_dir, path) = session_dir(&main, &[("a1", Some("Explore"), agent)]);
        let o = opts();
        let mut replay = open_file(&path, &o).unwrap();
        let steps: Vec<Step> = replay.by_ref().collect();
        let stats = replay.stats().clone();
        let c = Conversion { steps, stats };
        assert_eq!(c.stats.subagent_files, 1);
        assert_eq!(c.stats.sidechain_skipped, 0);
        assert_eq!(c.stats.unmatched_results, 0);
        assert_eq!(
            events(&c),
            [
                "SessionStart",
                "UserPromptSubmit",
                "PreToolUse",
                "SubagentStart",
                "PreToolUse",
                "PostToolUse",
                "SubagentStop",
                "PostToolUse",
                "MessageDisplay",
                "Stop"
            ]
        );
        let grep = &c.steps[4].envelope.payload;
        assert_eq!(grep["tool_name"], "Grep");
        assert_eq!(grep["agent_id"], "a1");
        assert_eq!(
            grep["agent_type"], "Explore",
            "the type comes from the meta file"
        );
        assert_eq!(c.steps[5].envelope.payload["agent_id"], "a1");
        // Timestamps never go back.
        let mut last = 0;
        for s in &c.steps {
            assert!(s.envelope.ts_ms >= last);
            last = s.envelope.ts_ms;
        }
        // The normaliser links the subagent's calls to it.
        let kinds = normalise(&c);
        assert!(kinds.iter().any(|k| matches!(k, EventKind::SubagentStart { agent_id, agent_type } if agent_id == "a1" && agent_type.as_deref() == Some("Explore"))));

        // Without merging, the session's own file alone.
        let mut o = opts();
        o.include_subagents = false;
        let alone = open_file(&path, &o).unwrap().collect_all();
        assert_eq!(alone.stats.subagent_files, 0);
        assert!(!events(&alone).contains(&"SubagentStart"));
    }

    #[test]
    fn subagent_files_are_bounded_and_named() {
        let (dir, path) = session_dir(&[prompt(1, "hi")], &[]);
        let sub = dir.path().join(SESSION).join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        for i in 0..MAX_SUBAGENT_FILES + 3 {
            std::fs::write(sub.join(format!("agent-a{i:03}.jsonl")), "").unwrap();
        }
        // Not subagent transcripts.
        std::fs::write(sub.join("agent-x.meta.json"), "{}").unwrap();
        std::fs::write(sub.join("notes.jsonl"), "").unwrap();
        std::fs::write(sub.join("agent-.jsonl"), "").unwrap();
        std::fs::create_dir_all(sub.join("agent-dir.jsonl")).unwrap();
        let files = subagent_files(&path);
        assert_eq!(files.len(), MAX_SUBAGENT_FILES);
        assert!(files.iter().all(|(p, id)| id.starts_with('a')
            && p.file_name().unwrap().to_string_lossy() == format!("agent-{id}.jsonl")));
        assert!(subagent_files(&dir.path().join("missing.jsonl")).is_empty());
        // Empty subagent files merge to nothing.
        let c = open_file(&path, &opts()).unwrap().collect_all();
        assert_eq!(events(&c), ["SessionStart", "UserPromptSubmit", "Stop"]);
    }

    #[test]
    fn titles_and_first_prompt_are_read() {
        let input = jsonl(&[
            json!({"type": "agent-name", "agentName": "Widget fixer", "sessionId": SESSION}),
            prompt(1, "/glassbox on"),
            text(
                2,
                "m0",
                Some("end_turn"),
                "GlassBox is now showing this chat.",
            ),
            prompt(3, "  Fix the widget parser  "),
            json!({"type": "custom-title", "customTitle": "  Parser bug  ", "sessionId": SESSION}),
            json!({"type": "custom-title", "customTitle": "   ", "sessionId": SESSION}),
            prompt(4, "and the tests"),
        ]);
        let c = convert(&input);
        assert_eq!(c.stats.title.as_deref(), Some("Parser bug"));
        assert_eq!(
            c.stats.first_prompt.as_deref(),
            Some("Fix the widget parser")
        );
        let untitled = convert(&jsonl(&[prompt(1, "hello")]));
        assert_eq!(untitled.stats.title, None);

        // Secrets in a title or the first prompt are masked: they name the chat in the list and
        // are saved with the watch list.
        let ghp = format!("ghp_{}", "A1b2".repeat(9));
        let secret = convert(&jsonl(&[
            prompt(1, &format!("push with {ghp} please")),
            json!({"type": "custom-title", "customTitle": "deploy API_KEY=abc123", "sessionId": SESSION}),
        ]));
        assert_eq!(secret.stats.title.as_deref(), Some("deploy API_KEY=•••"));
        assert_eq!(
            secret.stats.first_prompt.as_deref(),
            Some("push with ghp_••• please")
        );
    }

    #[test]
    fn backfill_keeps_the_newest_and_leaves_open_what_runs() {
        let mut main = vec![
            json!({"type": "custom-title", "customTitle": "Release prep", "sessionId": SESSION}),
            prompt(1, "/glassbox on"),
        ];
        for i in 0..20u32 {
            main.push(tool_use(
                2 + i,
                &format!("m{i}"),
                &format!("toolu_{i}"),
                "Bash",
                json!({"command": format!("echo {i}")}),
            ));
            main.push(tool_result(
                2 + i,
                &format!("toolu_{i}"),
                json!(format!("{i}")),
                false,
                None,
            ));
        }
        // A call still running when the chat is turned on.
        main.push(tool_use(
            30,
            "m_last",
            "toolu_open",
            "Bash",
            json!({"command": "cargo test"}),
        ));
        let (dir, path) = session_dir(&main, &[]);
        let b = backfill(&path, 10).unwrap();
        assert_eq!(b.envelopes.len(), 10);
        assert!(b.dropped > 0);
        assert_eq!(b.title.as_deref(), Some("Release prep"));
        assert_eq!(b.own_title().as_deref(), Some("Release prep"));
        assert_eq!(
            b.first_prompt, None,
            "a /glassbox command is not a first prompt"
        );
        assert_eq!(b.cwd.as_deref(), Some(CWD));
        assert_eq!(b.session_id.as_deref(), Some(SESSION));
        let last = &b.envelopes[9].payload;
        assert_eq!(last["hook_event_name"], "PreToolUse");
        assert_eq!(last["tool_use_id"], "toolu_open");
        assert!(b.envelopes.iter().all(|e| e.src == Source::Hook
            && e.payload["glassbox_replay"] == true
            && e.payload["hook_event_name"] != "Stop"));
        // Oldest first.
        assert!(b.envelopes.windows(2).all(|w| w[0].ts_ms <= w[1].ts_ms));
        // A replayed `/glassbox on` is never a command.
        assert!(
            b.envelopes
                .iter()
                .all(|e| crate::watch::chat_command(e).is_none())
        );

        // Without a custom title, and its only prompt a command, it has no name of its own yet.
        let (_d2, path2) = session_dir(&[prompt(1, "/glassbox on")], &[]);
        let b2 = backfill(&path2, 100).unwrap();
        assert_eq!(b2.own_title(), None);
        assert_eq!(b2.cwd.as_deref(), Some(CWD));
        // A missing transcript is an error the app ignores.
        assert!(backfill(&dir.path().join("missing.jsonl"), 10).is_err());
    }

    /// A line `v` at `i` seconds after the base time (any number of them).
    fn at_time(v: Value, i: u32) -> Value {
        let (m, sec) = (i / 60, i % 60);
        with(
            v,
            json!({"timestamp": format!("2025-03-04T{:02}:{:02}:{sec:02}.250Z", 5 + m / 60, m % 60)}),
        )
    }

    /// A long transcript read from its end gives the same newest events, title, first prompt,
    /// folder and session as read whole; its subagents' older lines are not read either.
    #[test]
    fn a_long_transcript_is_backfilled_from_its_end() {
        let mut main = vec![
            at_time(prompt(0, "Start the migration"), 0),
            at_time(
                json!({"type": "custom-title", "customTitle": "Migration", "sessionId": SESSION}),
                1,
            ),
        ];
        let call = |i: u32| {
            let id = format!("toolu_{i}");
            [
                at_time(
                    tool_use(
                        0,
                        &format!("m{i}"),
                        &id,
                        "Bash",
                        json!({"command": format!("echo {i}")}),
                    ),
                    10 + 2 * i,
                ),
                at_time(
                    tool_result(
                        0,
                        &id,
                        json!(format!("{i} {}", "x".repeat(200))),
                        false,
                        None,
                    ),
                    11 + 2 * i,
                ),
            ]
        };
        for i in 0..400 {
            main.extend(call(i));
        }
        let task = |i: u32| {
            at_time(
                side(
                    tool_use(
                        0,
                        &format!("a{i}"),
                        &format!("toolu_a{i}"),
                        "Read",
                        json!({"file_path": "/w/a.rs"}),
                    ),
                    Some("sub"),
                ),
                10 + 2 * i,
            )
        };
        let agent = vec![task(5), task(395)];
        let (_dir, path) = session_dir(&main, &[("sub", Some("explorer"), agent)]);
        let len = std::fs::metadata(&path).unwrap().len();
        let window = 16 * 1024;
        assert!(len > 4 * window, "long enough to read from its end");

        let whole = backfill_tail(&path, 30, u64::MAX / 8).unwrap();
        let tail = backfill_tail(&path, 30, window).unwrap();
        assert_eq!(tail.envelopes.len(), 30);
        // The same events, but for the subagent's start: read whole, it started long before.
        let shown = |b: &Backfill| {
            b.envelopes
                .iter()
                .filter(|e| e.payload["hook_event_name"] != "SubagentStart")
                .map(|e| (e.ts_ms, e.payload.clone()))
                .collect::<Vec<_>>()
        };
        let (got, want) = (shown(&tail), shown(&whole));
        assert_eq!(got.len(), 29);
        assert_eq!(got[..], want[want.len() - got.len()..]);
        assert_eq!(
            tail.title.as_deref(),
            Some("Migration"),
            "from before the tail"
        );
        assert_eq!(tail.first_prompt.as_deref(), Some("Start the migration"));
        assert_eq!(tail.first_prompt, whole.first_prompt);
        assert_eq!(tail.cwd, whole.cwd);
        assert_eq!(tail.session_id, whole.session_id);
        assert!(tail.dropped >= 30 && tail.dropped < whole.dropped);
        assert!(
            tail.stats.lines < whole.stats.lines,
            "only the end was read"
        );

        // Read from the middle, the subagent's lines before it are left out.
        let opts = live_options(&path);
        let start = len - window;
        let steps: Vec<Step> = open_file_at(&path, &opts, start).unwrap().collect();
        let first = steps.first().map(|s| s.envelope.ts_ms).unwrap();
        assert!(steps.iter().all(|s| s.envelope.ts_ms >= first));
        assert!(
            steps
                .iter()
                .any(|s| s.envelope.payload["tool_use_id"] == "toolu_a395")
        );
        assert!(
            !steps
                .iter()
                .any(|s| s.envelope.payload["tool_use_id"] == "toolu_a5")
        );
        // A line that starts exactly at the offset is kept.
        let text = std::fs::read_to_string(&path).unwrap();
        let second = u64::try_from(text.find('\n').unwrap() + 1).unwrap();
        let mut files = SessionFiles::open_at(&path, false, second).unwrap();
        let mut buf = Vec::new();
        files.read_line(usize::MAX, &mut buf).unwrap();
        assert!(String::from_utf8_lossy(&buf).contains("custom-title"));
    }

    /// A long transcript read from its end again (its shard rebuilt) takes its head, and the
    /// title of the lines before its tail, from what was remembered, and looks only past it; a
    /// replaced transcript is read afresh.
    #[test]
    fn a_long_transcript_read_again_reuses_its_head() {
        let call = |i: u32| {
            at_time(
                tool_use(
                    0,
                    &format!("m{i}"),
                    &format!("toolu_{i}"),
                    "Bash",
                    json!({"command": format!("echo {i} {}", "y".repeat(300))}),
                ),
                10 + i,
            )
        };
        let mut main = vec![
            at_time(prompt(0, "First ask"), 0),
            at_time(
                json!({"type": "custom-title", "customTitle": "Early", "sessionId": SESSION}),
                1,
            ),
        ];
        main.extend((0..300).map(call));
        let (_dir, path) = session_dir(&main, &[]);
        let len = std::fs::metadata(&path).unwrap().len();
        let window = 16 * 1024;
        assert!(len > 4 * window, "long enough to read from its end");
        let payloads = |b: &Backfill| {
            b.envelopes
                .iter()
                .map(|e| e.payload.clone())
                .collect::<Vec<_>>()
        };

        let first = backfill_tail(&path, 30, window).unwrap();
        assert_eq!(first.first_prompt.as_deref(), Some("First ask"));
        assert_eq!(first.title.as_deref(), Some("Early"));
        let head = cached_head(&path, len).expect("remembered");
        assert_eq!(head.first_prompt.as_deref(), Some("First ask"));
        assert_eq!(head.title.as_deref(), Some("Early"));
        assert!(head.window >= window);
        assert!(head.title_upto > 0 && head.title_upto <= len - head.window);

        // What is remembered is not read again: a head remembered otherwise shows.
        remember_head(
            &path,
            len,
            HeadInfo {
                first_prompt: Some("Remembered".into()),
                title: Some("Kept".into()),
                ..head.clone()
            },
        );
        let again = backfill_tail(&path, 30, window).unwrap();
        assert_eq!(again.first_prompt.as_deref(), Some("Remembered"));
        assert_eq!(again.title.as_deref(), Some("Kept"));
        assert_eq!(payloads(&again), payloads(&first), "the same tail");

        // Grown since: the lines between the old and the new tail are looked through.
        let mut more = vec![at_time(
            json!({"type": "custom-title", "customTitle": "Later", "sessionId": SESSION}),
            400,
        )];
        more.extend((400..600).map(call));
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        io::Write::write_all(&mut f, jsonl(&more).as_bytes()).unwrap();
        drop(f);
        let grown = backfill_tail(&path, 30, window).unwrap();
        assert_eq!(grown.first_prompt.as_deref(), Some("Remembered"));
        assert_eq!(grown.title.as_deref(), Some("Later"));
        assert_eq!(
            grown.envelopes.last().unwrap().payload["tool_use_id"],
            "toolu_599"
        );

        // Replaced by another transcript: nothing remembered of the old one is used.
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replacen("First ask", "Other ask", 1)).unwrap();
        let len = std::fs::metadata(&path).unwrap().len();
        assert_eq!(cached_head(&path, len), None);
        let fresh = backfill_tail(&path, 30, window).unwrap();
        assert_eq!(fresh.first_prompt.as_deref(), Some("Other ask"));
        assert_eq!(fresh.title.as_deref(), Some("Later"));
    }

    #[test]
    fn backfill_dedupes_buffered_live_events() {
        let main = [
            prompt(1, "Ship it"),
            tool_use(2, "m1", "toolu_done", "Bash", json!({"command": "make"})),
            tool_result(3, "toolu_done", json!("ok"), false, None),
            tool_use(
                4,
                "m2",
                "toolu_running",
                "Bash",
                json!({"command": "make test"}),
            ),
        ];
        let (_dir, path) = session_dir(&main, &[]);
        let b = backfill(&path, DEFAULT_BACKFILL_EVENTS).unwrap();
        let at = |sec: u32| parse_rfc3339_ms(&ts(sec)).unwrap();
        let live = |sec: u32, payload: Value| {
            let mut e = Envelope::new(Source::Hook, payload);
            e.ts_ms = at(sec);
            e
        };
        let hook = |event: &str, extra: Value| {
            with(
                json!({"session_id": SESSION, "hook_event_name": event}),
                extra,
            )
        };
        let buffered = vec![
            // Already backfilled: the prompt (recorded a second earlier) and the finished call.
            live(2, hook("UserPromptSubmit", json!({"prompt": "Ship it"}))),
            live(
                3,
                hook(
                    "PreToolUse",
                    json!({"tool_use_id": "toolu_done", "tool_name": "Bash"}),
                ),
            ),
            live(
                3,
                hook(
                    "PostToolUse",
                    json!({"tool_use_id": "toolu_done", "tool_name": "Bash"}),
                ),
            ),
            live(
                4,
                hook(
                    "PreToolUse",
                    json!({"tool_use_id": "toolu_running", "tool_name": "Bash"}),
                ),
            ),
            // New: the running call's result, a new call, the same prompt much later, a stop.
            live(
                9,
                hook(
                    "PostToolUse",
                    json!({"tool_use_id": "toolu_running", "tool_name": "Bash"}),
                ),
            ),
            live(
                9,
                hook(
                    "PreToolUse",
                    json!({"tool_use_id": "toolu_new", "tool_name": "Read"}),
                ),
            ),
            {
                let mut e = live(9, hook("UserPromptSubmit", json!({"prompt": "Ship it"})));
                e.ts_ms += 10 * BACKFILL_PROMPT_WINDOW_MS;
                e
            },
            live(9, hook("Stop", json!({}))),
            live(9, json!("not an object")),
        ];
        let kept = b.dedupe(buffered);
        let names: Vec<String> = kept
            .iter()
            .map(|e| {
                format!(
                    "{} {}",
                    e.payload["hook_event_name"].as_str().unwrap_or("-"),
                    e.payload["tool_use_id"].as_str().unwrap_or("")
                )
            })
            .collect();
        assert_eq!(
            names,
            [
                "PostToolUse toolu_running",
                "PreToolUse toolu_new",
                "UserPromptSubmit ",
                "Stop ",
                "- "
            ]
        );
    }

    #[test]
    fn backfill_is_bounded_by_bytes() {
        // Each payload just under the per-payload cap, so they are kept as they are.
        let big = "z".repeat(MAX_BACKFILL_PAYLOAD_BYTES - 4096);
        let mut main = vec![prompt(1, "write files")];
        for i in 0..24u32 {
            main.push(tool_use(
                2 + i / 10,
                &format!("m{i}"),
                &format!("t{i}"),
                "Write",
                json!({"file_path": format!("/w/f{i}.txt"), "content": big}),
            ));
        }
        let (_dir, path) = session_dir(&main, &[]);
        let b = backfill(&path, DEFAULT_BACKFILL_EVENTS).unwrap();
        let total: usize = b.envelopes.iter().map(|e| json_len(&e.payload)).sum();
        assert!(total <= MAX_BACKFILL_BYTES, "{total}");
        // 24 payloads of almost 1 MiB do not fit: the oldest went.
        assert!(b.dropped > 0);
        assert_eq!(
            b.envelopes.last().unwrap().payload["tool_use_id"],
            "t23",
            "the newest are kept"
        );
    }

    #[test]
    fn subagent_read_ahead_is_bounded_in_all() {
        let main_cap = MAX_FRAME_BYTES;
        // Few files: each may hold a 4 MiB line.
        assert_eq!(subagent_line_cap(main_cap, 1), MAX_SUBAGENT_LINE_BYTES);
        assert_eq!(subagent_line_cap(main_cap, 4), MAX_SUBAGENT_LINE_BYTES);
        // Many: they share the budget.
        let cap = subagent_line_cap(main_cap, MAX_SUBAGENT_FILES);
        assert_eq!(cap, MAX_SUBAGENT_AHEAD_BYTES / MAX_SUBAGENT_FILES);
        assert!(cap * MAX_SUBAGENT_FILES <= MAX_SUBAGENT_AHEAD_BYTES);
        // Never more than the session's own cap, never absurdly small.
        assert_eq!(subagent_line_cap(1024, 2), 1024);
        assert_eq!(subagent_line_cap(main_cap, 100_000), 64 * 1024);
        assert_eq!(subagent_line_cap(main_cap, 0), MAX_SUBAGENT_LINE_BYTES);
    }

    #[test]
    fn prompt_tool_call_text_and_stop() {
        let input = jsonl(&[
            json!({"type": "summary", "summary": "x"}),
            prompt(1, "Fix the widget parser"),
            assistant(
                2,
                "m1",
                Some("tool_use"),
                json!([{"type": "thinking", "thinking": "hmm"}]),
            ),
            tool_use(
                3,
                "m1",
                "toolu_1",
                "Bash",
                json!({"command": "cargo test", "description": "Run tests"}),
            ),
            tool_result(
                5,
                "toolu_1",
                json!("ok"),
                false,
                Some(
                    json!({"stdout": "test result: ok", "stderr": "", "interrupted": false, "isImage": false}),
                ),
            ),
            assistant(
                6,
                "m2",
                Some("end_turn"),
                json!([{"type": "thinking", "thinking": "done"}]),
            ),
            text(7, "m2", Some("end_turn"), "All tests pass."),
        ]);
        let c = convert(&input);
        assert_eq!(
            events(&c),
            [
                "SessionStart",
                "UserPromptSubmit",
                "PreToolUse",
                "PostToolUse",
                "MessageDisplay",
                "Stop"
            ]
        );
        let p = payload(&c, "UserPromptSubmit");
        assert_eq!(p["prompt"], "Fix the widget parser");
        assert_eq!(p["session_id"], SESSION);
        assert_eq!(p["cwd"], CWD);
        assert_eq!(
            p["transcript_path"],
            "/home/dev/.claude/projects/widgets/s.jsonl"
        );
        let pre = payload(&c, "PreToolUse");
        assert_eq!(pre["tool_name"], "Bash");
        assert_eq!(pre["tool_use_id"], "toolu_1");
        assert_eq!(pre["tool_input"]["command"], "cargo test");
        let post = payload(&c, "PostToolUse");
        assert_eq!(post["tool_input"]["command"], "cargo test");
        assert_eq!(post["tool_response"]["stdout"], "test result: ok");
        let md = payload(&c, "MessageDisplay");
        assert_eq!(md["delta"], "All tests pass.");
        assert_eq!(md["final"], true);
        assert_eq!(
            payload(&c, "Stop")["last_assistant_message"],
            "All tests pass."
        );
        assert_eq!(
            c.stats.ignored, 3,
            "the summary line and the thinking lines"
        );
        assert!(c.steps.iter().all(|s| s.envelope.src == Source::Hook));

        let kinds = normalise(&c);
        assert!(kinds.iter().any(
            |k| matches!(k, EventKind::UserPrompt { text } if text == "Fix the widget parser")
        ));
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::ToolEnd { ok: true, .. }))
        );
        assert!(kinds.iter().any(
            |k| matches!(k, EventKind::CommandOutput { stdout, .. } if stdout == "test result: ok")
        ));
        assert!(kinds.iter().any(|k| matches!(k, EventKind::AssistantText { text, final_: true, .. } if text == "All tests pass.")));
        assert_eq!(
            kinds
                .iter()
                .filter(|k| matches!(k, EventKind::TurnEnd { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn result_content_is_used_without_structured_result() {
        let input = jsonl(&[
            prompt(1, "look"),
            tool_use(
                2,
                "m1",
                "toolu_r",
                "mcp__db__query",
                json!({"sql": "select 1"}),
            ),
            tool_result(
                3,
                "toolu_r",
                json!([{"type": "text", "text": "1 row"}]),
                false,
                None,
            ),
        ]);
        let c = convert(&input);
        assert_eq!(
            payload(&c, "PostToolUse")["tool_response"],
            json!([{"type": "text", "text": "1 row"}])
        );
        // No end_turn: the turn ends at the end of the file.
        assert_eq!(events(&c).last(), Some(&"Stop"));
    }

    #[test]
    fn edit_result_carries_the_structured_patch() {
        let tur = json!({"filePath": "/home/dev/widgets/src/lib.rs", "oldString": "a", "newString": "b",
                         "originalFile": "a\n", "structuredPatch": [], "userModified": false, "replaceAll": false});
        let input = jsonl(&[
            prompt(1, "edit"),
            tool_use(
                2,
                "m1",
                "toolu_e",
                "Edit",
                json!({"file_path": "/home/dev/widgets/src/lib.rs", "old_string": "a", "new_string": "b"}),
            ),
            tool_result(
                3,
                "toolu_e",
                json!("The file has been updated."),
                false,
                Some(tur.clone()),
            ),
        ]);
        let c = convert(&input);
        assert_eq!(payload(&c, "PostToolUse")["tool_response"], tur);
        let kinds = normalise(&c);
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::FileEdit { .. }))
        );
    }

    /// A Write or Edit the transcript records as failed or denied does not stay shown as applied
    /// once replayed through the normaliser and the model.
    #[test]
    fn failed_file_changes_are_taken_back() {
        use crate::model::Model;
        let input = jsonl(&[
            prompt(1, "change the notes"),
            tool_use(
                2,
                "m1",
                "toolu_w",
                "Write",
                json!({"file_path": "/w/notes.txt", "content": "v1\n"}),
            ),
            tool_result(
                3,
                "toolu_w",
                json!("File created"),
                false,
                Some(json!({"type": "create", "filePath": "/w/notes.txt", "content": "v1\n"})),
            ),
            tool_use(
                4,
                "m2",
                "toolu_e",
                "Edit",
                json!({"file_path": "/w/notes.txt", "old_string": "v1", "new_string": "v2"}),
            ),
            tool_result(
                5,
                "toolu_e",
                json!("<tool_use_error>File has been modified since read</tool_use_error>"),
                true,
                None,
            ),
            tool_use(
                6,
                "m3",
                "toolu_d",
                "Write",
                json!({"file_path": "/w/other.txt", "content": "never\n"}),
            ),
            tool_result(
                7,
                "toolu_d",
                json!("The user doesn't want to proceed with this tool use."),
                true,
                None,
            ),
            text(8, "m4", Some("end_turn"), "Could not edit."),
        ]);
        let c = convert(&input);
        let mut n = Normalizer::new();
        let mut m = Model::default();
        for s in &c.steps {
            for ev in n.normalize(&s.envelope) {
                m.push(ev);
            }
        }
        assert_eq!(m.files()["/w/notes.txt"].content, "v1\n");
        assert!(!m.files().contains_key("/w/other.txt"));
        assert_eq!(m.tool("toolu_e").and_then(|t| t.ok), Some(false));
    }

    #[test]
    fn error_result_becomes_a_failure() {
        let input = jsonl(&[
            prompt(1, "build"),
            tool_use(2, "m1", "toolu_f", "Bash", json!({"command": "make"})),
            tool_result(
                4,
                "toolu_f",
                json!("Exit code 2\nmake: *** no rule"),
                true,
                Some(json!("Error: Exit code 2\nmake: *** no rule")),
            ),
            tool_use(5, "m2", "toolu_i", "Bash", json!({"command": "sleep 100"})),
            tool_result(
                6,
                "toolu_i",
                json!([{"type": "text", "text": "[Request interrupted by user for tool use]"}]),
                true,
                None,
            ),
            // A failed search whose output only mentions the words is no interrupt.
            prompt(7, "find it"),
            tool_use(
                8,
                "m3",
                "toolu_g",
                "Bash",
                json!({"command": "grep -r x log"}),
            ),
            tool_result(
                9,
                "toolu_g",
                json!(
                    "Exit code 2\nlog/a.txt: [Request interrupted by user] at 12:00\ngrep: b: No such file"
                ),
                true,
                None,
            ),
        ]);
        let c = convert(&input);
        let failures: Vec<&Value> = c
            .steps
            .iter()
            .map(|s| &s.envelope.payload)
            .filter(|p| p["hook_event_name"] == "PostToolUseFailure")
            .collect();
        assert_eq!(failures.len(), 3);
        assert_eq!(failures[0]["error"], "Exit code 2\nmake: *** no rule");
        assert_eq!(failures[0]["is_interrupt"], false);
        assert_eq!(failures[0]["tool_input"]["command"], "make");
        assert_eq!(failures[1]["is_interrupt"], true);
        assert_eq!(failures[2]["is_interrupt"], false);
        let kinds = normalise(&c);
        // Only the real interrupt ends a turn as stopped.
        assert_eq!(
            kinds
                .iter()
                .filter(|k| matches!(
                    k,
                    EventKind::TurnEnd {
                        interrupted: true,
                        ..
                    }
                ))
                .count(),
            1
        );
        assert!(kinds.iter().any(|k| matches!(
            k,
            EventKind::CommandOutput {
                exit_code: Some(2),
                ..
            }
        )));
        assert_eq!(
            kinds
                .iter()
                .filter(|k| matches!(k, EventKind::ToolEnd { ok: false, .. }))
                .count(),
            3
        );
    }

    #[test]
    fn non_prompts_are_skipped_and_slash_commands_kept() {
        let mut meta = prompt(2, "Base directory for this skill: /x");
        meta["isMeta"] = json!(true);
        let mut compact = prompt(
            3,
            "This session is being continued from a previous conversation.",
        );
        compact["isCompactSummary"] = json!(true);
        let mut notification = prompt(
            4,
            "<task-notification>\n<task-id>t1</task-id>\n</task-notification>",
        );
        notification["origin"] = json!({"kind": "task-notification"});
        let mut human = prompt(9, "and the docs");
        human["origin"] = json!({"kind": "human"});
        let input = jsonl(&[
            meta,
            compact,
            notification,
            prompt(5, "<system-reminder>\nbe brief\n</system-reminder>"),
            prompt(6, "<local-command-stdout>done</local-command-stdout>"),
            prompt(7, "[Request interrupted by user]"),
            prompt(
                8,
                "<command-message>review</command-message>\n<command-name>/review</command-name>\n<command-args>src/lib.rs</command-args>",
            ),
            human,
            prompt(10, "<b>bold</b> is not a wrapper when text follows</i>"),
            with(
                base("user", 11),
                json!({"message": {"role": "user", "content": [
                {"type": "text", "text": "what is in"}, {"type": "image", "source": {"type": "base64", "data": "AAAA"}},
                {"type": "text", "text": "this picture?"}]}}),
            ),
        ]);
        let c = convert(&input);
        let prompts: Vec<&str> = c
            .steps
            .iter()
            .filter(|s| s.envelope.payload["hook_event_name"] == "UserPromptSubmit")
            .filter_map(|s| s.envelope.payload["prompt"].as_str())
            .collect();
        assert_eq!(
            prompts,
            [
                "/review src/lib.rs",
                "and the docs",
                "<b>bold</b> is not a wrapper when text follows</i>",
                "what is in\nthis picture? [+1 image]"
            ]
        );
        assert_eq!(c.stats.ignored, 6);
    }

    fn prompts(c: &Conversion) -> Vec<&str> {
        c.steps
            .iter()
            .filter(|s| s.envelope.payload["hook_event_name"] == "UserPromptSubmit")
            .filter_map(|s| s.envelope.payload["prompt"].as_str())
            .collect()
    }

    fn human(v: Value) -> Value {
        with(v, json!({"origin": {"kind": "human"}}))
    }

    fn blocks_prompt(sec: u32, blocks: Value) -> Value {
        human(with(
            base("user", sec),
            json!({"message": {"role": "user", "content": blocks}}),
        ))
    }

    /// The desktop app's first prompt of a session: a `<system-reminder>` block, then what the
    /// person typed. The typed block is the prompt.
    #[test]
    fn a_reminder_block_before_the_prompt_is_dropped_not_the_prompt() {
        let input = jsonl(&[
            blocks_prompt(
                1,
                json!([
                    {"type": "text", "text": "<system-reminder>\nToday is a weekday.\n</system-reminder>"},
                    {"type": "text", "text": "build the widget"}
                ]),
            ),
            text(2, "m1", Some("end_turn"), "Built."),
            human(prompt(
                3,
                "<system-reminder>\nctx\n</system-reminder>\n\nand test it",
            )),
            text(4, "m2", Some("end_turn"), "Tested."),
            // A reminder alone is still no prompt.
            human(prompt(5, "<system-reminder>\nctx\n</system-reminder>")),
        ]);
        let c = convert(&input);
        assert_eq!(prompts(&c), ["build the widget", "and test it"]);
        assert_eq!(
            events(&c)
                .iter()
                .filter(|e| **e == "UserPromptSubmit")
                .count(),
            2
        );
    }

    /// A prompt made of an image alone is a turn; images next to text are counted.
    #[test]
    fn image_prompts_are_turns() {
        let image = json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}});
        let input = jsonl(&[
            prompt(1, "first"),
            text(2, "m1", Some("end_turn"), "One."),
            blocks_prompt(3, json!([image.clone()])),
            text(4, "m2", Some("end_turn"), "A chart."),
            blocks_prompt(
                5,
                json!([image.clone(), image.clone(), {"type": "text", "text": "compare"}]),
            ),
        ]);
        let c = convert(&input);
        assert_eq!(prompts(&c), ["first", "[image]", "compare [+2 images]"]);
        // The reply to the image belongs to the image's turn.
        let stops: Vec<&Value> = c
            .steps
            .iter()
            .map(|s| &s.envelope.payload)
            .filter(|p| p["hook_event_name"] == "Stop")
            .collect();
        assert_eq!(stops[1]["last_assistant_message"], "A chart.");
    }

    /// Pasted content shows as its text, not as the markup around it.
    #[test]
    fn pasted_content_is_unwrapped() {
        let input = jsonl(&[
            human(prompt(
                1,
                "<pasted_content id=\"p1\">\nfn main() {}\n</pasted_content id=\"p1\">",
            )),
            human(prompt(2, "see this: <pasted_content id=\"p2\">line one")),
            blocks_prompt(
                3,
                json!([
                    {"type": "text", "text": "<system-reminder>r</system-reminder>"},
                    {"type": "text", "text": "<pasted_content id=\"p3\">abc</pasted_content> and fix it"}
                ]),
            ),
        ]);
        let c = convert(&input);
        assert_eq!(
            prompts(&c),
            ["fn main() {}", "see this: line one", "abc and fix it"]
        );
    }

    /// Messages Claude Code writes itself are not replies; an API error is a notice.
    #[test]
    fn synthetic_messages_are_not_replies() {
        let mut synthetic = text(3, "m2", Some("stop_sequence"), "No response requested.");
        synthetic["message"]["model"] = json!("<synthetic>");
        let mut api_error = text(5, "m4", Some("stop_sequence"), "API Error: overloaded");
        api_error["message"]["model"] = json!("<synthetic>");
        api_error["isApiErrorMessage"] = json!(true);
        let input = jsonl(&[
            prompt(1, "first"),
            text(2, "m1", None, "Working"),
            synthetic,
            prompt(4, "second"),
            api_error,
        ]);
        let c = convert(&input);
        let texts: Vec<&str> = c
            .steps
            .iter()
            .filter(|s| s.envelope.payload["hook_event_name"] == "MessageDisplay")
            .filter_map(|s| s.envelope.payload["delta"].as_str())
            .collect();
        assert_eq!(texts, ["Working"]);
        let note = payload(&c, "Notification");
        assert_eq!(note["message"], "API Error: overloaded");
        assert_eq!(note["title"], "API error");
        let stops: Vec<&Value> = c
            .steps
            .iter()
            .map(|s| &s.envelope.payload)
            .filter(|p| p["hook_event_name"] == "Stop")
            .collect();
        assert_eq!(stops.len(), 2);
        assert_eq!(stops[0]["last_assistant_message"], "Working");
        assert_eq!(stops[1]["last_assistant_message"], "");
        assert!(normalise(&c).iter().any(
            |k| matches!(k, EventKind::Status { text, .. } if text == "API error: API Error: overloaded")
        ));
    }

    /// A transcript that ends mid-call (the session was still running) leaves the call and its
    /// turn open, and says so.
    #[test]
    fn a_call_open_at_the_end_keeps_its_turn_open() {
        let input = jsonl(&[
            prompt(1, "first"),
            text(2, "m1", Some("end_turn"), "Done."),
            prompt(3, "run it"),
            tool_use(
                4,
                "m2",
                "toolu_open",
                "Bash",
                json!({"command": "sleep 100"}),
            ),
        ]);
        let c = convert(&input);
        assert_eq!(
            events(&c),
            [
                "SessionStart",
                "UserPromptSubmit",
                "MessageDisplay",
                "Stop",
                "UserPromptSubmit",
                "PreToolUse"
            ]
        );
        assert_eq!(c.stats.pending_at_end, 1);
        // Once the result is there, the turn ends at the end of the file.
        let input = format!(
            "{input}{}",
            jsonl(&[tool_result(5, "toolu_open", json!("ok"), false, None)])
        );
        let c = convert(&input);
        assert_eq!(events(&c).last(), Some(&"Stop"));
        assert_eq!(c.stats.pending_at_end, 0);
    }

    /// A subagent's own transcript replayed alone: its task opens the turn, and the end of the
    /// file stops the subagent and the turn (workflow subagents end on a tool call, never with
    /// `end_turn`).
    #[test]
    fn a_subagent_transcript_alone_ends() {
        let side = |v: Value| with(v, json!({"isSidechain": true, "agentId": "ag1"}));
        let input = jsonl(&[
            side(prompt(1, "Survey the parser module")),
            side(tool_use(
                2,
                "s1",
                "toolu_a",
                "Read",
                json!({"file_path": "/w/p.rs"}),
            )),
            side(tool_result(3, "toolu_a", json!("fn p() {}"), false, None)),
            side(tool_use(
                4,
                "s2",
                "toolu_b",
                "StructuredOutput",
                json!({"result": "ok"}),
            )),
            side(tool_result(5, "toolu_b", json!("accepted"), false, None)),
        ]);
        let c = convert(&input);
        assert_eq!(
            events(&c),
            [
                "SessionStart",
                "UserPromptSubmit",
                "SubagentStart",
                "PreToolUse",
                "PostToolUse",
                "PreToolUse",
                "PostToolUse",
                "SubagentStop",
                "Stop"
            ]
        );
        assert_eq!(
            payload(&c, "UserPromptSubmit")["prompt"],
            "Survey the parser module"
        );
        assert_eq!(payload(&c, "SubagentStop")["agent_id"], "ag1");
        let kinds = normalise(&c);
        assert!(kinds.iter().any(|k| matches!(k, EventKind::TurnEnd { .. })));
    }

    /// A slash command that ran locally (no model turn) is not a turn; one that Claude answers is.
    #[test]
    fn local_slash_commands_open_no_turn() {
        let command = |sec: u32, name: &str| {
            prompt(
                sec,
                &format!(
                    "<command-name>/{name}</command-name>\n<command-message>{name}</command-message>\n<command-args></command-args>"
                ),
            )
        };
        let local = |sec: u32| {
            with(
                base("system", sec),
                json!({"subtype": "local_command", "content": "<local-command-stdout>ok</local-command-stdout>"}),
            )
        };
        let input = jsonl(&[
            prompt(1, "first"),
            text(2, "m1", Some("end_turn"), "Done."),
            command(3, "model"),
            local(4),
            command(5, "review"),
            text(6, "m2", Some("end_turn"), "Reviewed."),
            command(7, "autocompact"),
            local(8),
        ]);
        let c = convert(&input);
        assert_eq!(prompts(&c), ["first", "/review"]);
        assert_eq!(
            events(&c),
            [
                "SessionStart",
                "UserPromptSubmit",
                "MessageDisplay",
                "Stop",
                "UserPromptSubmit",
                "MessageDisplay",
                "Stop"
            ]
        );
        // The same with the output as a user line, and a command left at the end of the file
        // with nothing after it still counts as a prompt.
        let stdout = prompt(4, "<local-command-stdout>Set model</local-command-stdout>");
        let input = jsonl(&[command(3, "model"), stdout, command(9, "help")]);
        assert_eq!(prompts(&convert(&input)), ["/help"]);
    }

    /// Results carry how long the call took as recorded.
    #[test]
    fn results_carry_recorded_durations() {
        let input = jsonl(&[
            prompt(1, "go"),
            tool_use(2, "m1", "toolu_a", "Bash", json!({"command": "make"})),
            tool_result(9, "toolu_a", json!("ok"), false, None),
            tool_use(10, "m2", "toolu_b", "Bash", json!({"command": "make"})),
            tool_result(
                11,
                "toolu_b",
                json!("ok"),
                false,
                Some(json!({"stdout": "ok", "durationMs": 4321})),
            ),
            tool_use(12, "m3", "toolu_c", "Bash", json!({"command": "false"})),
            tool_result(15, "toolu_c", json!("Exit code 1"), true, None),
        ]);
        let c = convert(&input);
        let durations: Vec<&Value> = c
            .steps
            .iter()
            .map(|s| &s.envelope.payload)
            .filter(|p| {
                matches!(
                    p["hook_event_name"].as_str(),
                    Some("PostToolUse" | "PostToolUseFailure")
                )
            })
            .map(|p| &p["duration_ms"])
            .collect();
        assert_eq!(durations, [&json!(7_000), &json!(4321), &json!(3_000)]);
        assert!(normalise(&c).iter().any(|k| matches!(
            k,
            EventKind::ToolEnd {
                duration_ms: Some(7_000),
                ..
            }
        )));
    }

    /// Claude Code's `<tool_use_error>` wrapper is not part of the error.
    #[test]
    fn tool_use_error_markup_is_stripped() {
        let input = jsonl(&[
            prompt(1, "go"),
            tool_use(2, "m1", "toolu_a", "PowerShell", json!({"command": "x"})),
            tool_result(
                3,
                "toolu_a",
                json!("<tool_use_error>Error calling tool (PowerShell): denied</tool_use_error>"),
                true,
                Some(json!("Error calling tool (PowerShell): denied")),
            ),
        ]);
        let c = convert(&input);
        assert_eq!(
            payload(&c, "PostToolUseFailure")["error"],
            "Error calling tool (PowerShell): denied"
        );
    }

    /// Every replayed payload says it is a replay (so the app never reads today's files for it).
    #[test]
    fn payloads_are_marked_as_replayed() {
        let input = jsonl(&[prompt(1, "go"), text(2, "m1", Some("end_turn"), "ok")]);
        let c = convert(&input);
        assert!(
            c.steps
                .iter()
                .all(|s| s.envelope.payload["glassbox_replay"] == true)
        );
    }

    #[test]
    fn prompt_helpers() {
        assert_eq!(
            strip_leading_wrappers("<system-reminder>a</system-reminder>\n b"),
            "b"
        );
        assert_eq!(
            strip_leading_wrappers(
                "<ide_selection>x</ide_selection><system-reminder>y</system-reminder>z"
            ),
            "z"
        );
        assert_eq!(strip_leading_wrappers("<div>a</div> b"), "<div>a</div> b");
        assert_eq!(
            strip_leading_wrappers("<system-reminder>open"),
            "<system-reminder>open"
        );
        assert_eq!(
            unwrap_pasted("a <pasted_content id=\"1\">b</pasted_content> c"),
            "a b c"
        );
        assert_eq!(unwrap_pasted("<pasted_content"), "<pasted_content");
        assert_eq!(unwrap_pasted("plain"), "plain");
        assert_eq!(
            strip_tool_use_error("<tool_use_error>x</tool_use_error>"),
            "x"
        );
        assert_eq!(strip_tool_use_error("plain"), "plain");
    }

    #[test]
    fn a_new_prompt_ends_an_open_turn() {
        let input = jsonl(&[
            prompt(1, "first"),
            text(2, "m1", None, "Working on it"),
            prompt(3, "second"),
            text(4, "m2", Some("end_turn"), "Done"),
            prompt(5, "third"),
        ]);
        let c = convert(&input);
        assert_eq!(
            events(&c),
            [
                "SessionStart",
                "UserPromptSubmit",
                "MessageDisplay",
                "Stop",
                "UserPromptSubmit",
                "MessageDisplay",
                "Stop",
                "UserPromptSubmit",
                "Stop"
            ]
        );
        let ids: HashSet<&str> = c
            .steps
            .iter()
            .filter_map(|s| s.envelope.payload.get("message_id").and_then(Value::as_str))
            .collect();
        assert_eq!(ids.len(), 2, "every text block is its own message");
    }

    #[test]
    fn sidechains_map_to_subagents() {
        let side = |v: Value| with(v, json!({"isSidechain": true, "agentId": "a1b2"}));
        let input = jsonl(&[
            prompt(1, "explore"),
            tool_use(
                2,
                "m1",
                "toolu_task",
                "Agent",
                json!({"description": "Survey", "prompt": "look", "subagent_type": "Explore"}),
            ),
            side(prompt(3, "look")),
            side(tool_use(
                4,
                "s1",
                "toolu_g",
                "Grep",
                json!({"pattern": "TODO"}),
            )),
            side(tool_result(
                5,
                "toolu_g",
                json!("none"),
                false,
                Some(json!({"mode": "files_with_matches", "filenames": [], "numFiles": 0})),
            )),
            side(text(6, "s2", Some("end_turn"), "No TODOs.")),
            // Old transcripts: a sidechain line without an agent id cannot be attributed.
            with(
                tool_use(7, "s3", "toolu_x", "Read", json!({"file_path": "/x"})),
                json!({"isSidechain": true}),
            ),
            tool_result(
                8,
                "toolu_task",
                json!("No TODOs."),
                false,
                Some(
                    json!({"agentId": "a1b2", "status": "completed", "content": [{"type": "text", "text": "No TODOs."}]}),
                ),
            ),
            text(9, "m2", Some("end_turn"), "Nothing to do."),
        ]);
        let c = convert(&input);
        assert_eq!(
            events(&c),
            [
                "SessionStart",
                "UserPromptSubmit",
                "PreToolUse",
                "SubagentStart",
                "PreToolUse",
                "PostToolUse",
                "SubagentStop",
                "PostToolUse",
                "MessageDisplay",
                "Stop"
            ]
        );
        let grep = &c.steps[4].envelope.payload;
        assert_eq!(grep["tool_name"], "Grep");
        assert_eq!(grep["agent_id"], "a1b2");
        assert_eq!(c.steps[5].envelope.payload["agent_id"], "a1b2");
        let stop = payload(&c, "SubagentStop");
        assert_eq!(stop["agent_id"], "a1b2");
        assert_eq!(stop["last_assistant_message"], "No TODOs.");
        assert_eq!(c.stats.sidechain_skipped, 1);
        // The subagent's text is not the session's.
        assert_eq!(
            c.steps
                .iter()
                .filter(|s| s.envelope.payload["hook_event_name"] == "MessageDisplay")
                .count(),
            1
        );
        let kinds = normalise(&c);
        assert!(
            kinds.iter().any(
                |k| matches!(k, EventKind::SubagentStart { agent_id, .. } if agent_id == "a1b2")
            )
        );
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::SubagentStop { agent_id } if agent_id == "a1b2"))
        );
    }

    #[test]
    fn subagent_result_stops_an_agent_without_end_turn() {
        let side = |v: Value| with(v, json!({"isSidechain": true, "agentId": "zz"}));
        let input = jsonl(&[
            prompt(1, "go"),
            tool_use(
                2,
                "m1",
                "toolu_t",
                "Task",
                json!({"description": "d", "prompt": "p"}),
            ),
            side(tool_use(
                3,
                "s1",
                "toolu_r",
                "Read",
                json!({"file_path": "/a"}),
            )),
            side(tool_result(4, "toolu_r", json!("x"), false, None)),
            tool_result(
                5,
                "toolu_t",
                json!("done"),
                false,
                Some(json!({"agentId": "zz", "status": "completed"})),
            ),
        ]);
        let c = convert(&input);
        let ev = events(&c);
        let stop = ev
            .iter()
            .position(|e| *e == "SubagentStop")
            .expect("stopped");
        assert_eq!(ev[stop + 1], "PostToolUse");
        // An async launch does not stop the agent.
        let input = jsonl(&[
            prompt(1, "go"),
            tool_use(
                2,
                "m1",
                "toolu_t",
                "Agent",
                json!({"description": "d", "prompt": "p"}),
            ),
            side(tool_use(
                3,
                "s1",
                "toolu_r",
                "Read",
                json!({"file_path": "/a"}),
            )),
            tool_result(
                4,
                "toolu_t",
                json!("launched"),
                false,
                Some(json!({"agentId": "zz", "status": "async_launched", "isAsync": true})),
            ),
        ]);
        assert!(!events(&convert(&input)).contains(&"SubagentStop"));
    }

    #[test]
    fn malformed_lines_are_skipped() {
        let input = [
            "not json".to_string(),
            "[1, 2, 3]".to_string(),
            "\"just a string\"".to_string(),
            "{\"type\": \"user\"".to_string(),
            "{}".to_string(),
            "   ".to_string(),
            json!({"type": "user"}).to_string(),
            json!({"type": "user", "message": {"content": 42}}).to_string(),
            json!({"type": "user", "message": "hi"}).to_string(),
            json!({"type": "assistant", "message": {"content": [{"type": "tool_use"}]}, "timestamp": 7}).to_string(),
            json!({"type": "assistant", "message": {"content": [{"type": "text"}, 5, null]}}).to_string(),
            json!({"type": "assistant", "message": {"content": "plain text reply", "stop_reason": "end_turn"}}).to_string(),
            json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "nope"}]}}).to_string(),
            json!({"type": "user", "message": {"content": [{"type": "tool_result"}]}}).to_string(),
            json!({"type": "user", "timestamp": "yesterday", "sessionId": 5, "message": {"content": "hello"}}).to_string(),
            "\u{0}\u{1}garbage".to_string(),
        ]
        .join("\n");
        let mut bytes = input.into_bytes();
        bytes.extend_from_slice(b"\n\xFF\xFE{\"type\":\"user\"}\n");
        let c = convert_reader(Cursor::new(bytes), &opts());
        assert_eq!(c.stats.malformed, 6);
        assert_eq!(c.stats.unmatched_results, 2);
        // The tool call without an id gets one; the plain-text reply is a message.
        let ev = events(&c);
        assert!(ev.contains(&"PreToolUse"));
        assert!(ev.contains(&"MessageDisplay"));
        assert!(ev.contains(&"UserPromptSubmit"));
        assert_eq!(payload(&c, "UserPromptSubmit")["session_id"], "replay-s");
        normalise(&c);
    }

    #[test]
    fn every_prefix_of_a_transcript_converts() {
        let input = jsonl(&[
            prompt(1, "Fix the widget parser ✓"),
            tool_use(
                2,
                "m1",
                "toolu_1",
                "Write",
                json!({"file_path": "/w/a.rs", "content": "fn a() {}\n"}),
            ),
            tool_result(
                3,
                "toolu_1",
                json!("ok"),
                false,
                Some(json!({"type": "create", "filePath": "/w/a.rs"})),
            ),
            with(
                tool_use(4, "s", "toolu_2", "Grep", json!({"pattern": "x"})),
                json!({"isSidechain": true, "agentId": "q"}),
            ),
            text(5, "m2", Some("end_turn"), "Done — all good"),
        ]);
        for cut in 0..=input.len() {
            let c = convert_reader(Cursor::new(input.as_bytes()[..cut].to_vec()), &opts());
            normalise(&c);
        }
    }

    #[test]
    fn oversized_lines_are_salvaged() {
        let mut o = opts();
        o.max_line_bytes = 4096;
        o.max_payload_bytes = 64 * 1024;
        let huge = "x".repeat(20_000);
        let input = jsonl(&[
            prompt(1, "read it"),
            tool_use(
                2,
                "m1",
                "toolu_big",
                "Read",
                json!({"file_path": "/w/big.log"}),
            ),
            tool_result(3, "toolu_big", json!(huge), false, None),
            tool_use(
                4,
                "m2",
                "toolu_w",
                "Write",
                json!({"file_path": "/w/out.txt", "content": huge}),
            ),
            tool_result(5, "toolu_w", json!("ok"), false, None),
            text(6, "m3", Some("end_turn"), "Read and wrote."),
        ]);
        let c = convert_with(&input, &o);
        assert_eq!(c.stats.oversized, 2);
        assert_eq!(c.stats.unmatched_results, 0);
        assert_eq!(
            events(&c),
            [
                "SessionStart",
                "UserPromptSubmit",
                "PreToolUse",
                "PostToolUse",
                "PreToolUse",
                "PostToolUse",
                "MessageDisplay",
                "Stop"
            ]
        );
        let read = &c.steps[3].envelope.payload;
        assert_eq!(read["tool_use_id"], "toolu_big");
        assert_eq!(read["tool_response"]["glassbox_truncated"], true);
        let write = &c.steps[4].envelope.payload;
        assert_eq!(write["tool_name"], "Write");
        assert_eq!(write["tool_use_id"], "toolu_w");
        assert_eq!(write["tool_input"]["glassbox_truncated"], true);
        let kinds = normalise(&c);
        assert_eq!(
            kinds
                .iter()
                .filter(|k| matches!(k, EventKind::ToolEnd { ok: true, .. }))
                .count(),
            2
        );
    }

    #[test]
    fn oversized_payloads_are_summarised() {
        let mut o = opts();
        o.max_payload_bytes = 16 * 1024;
        let big = "y".repeat(40_000);
        let input = jsonl(&[
            prompt(1, "write"),
            tool_use(
                2,
                "m1",
                "toolu_w",
                "Write",
                json!({"file_path": "/w/a.txt", "content": big}),
            ),
            tool_result(3, "toolu_w", json!("ok"), false, None),
        ]);
        let c = convert_with(&input, &o);
        assert_eq!(c.stats.truncated_payloads, 2);
        let pre = payload(&c, "PreToolUse");
        assert_eq!(pre["glassbox_truncated"], true);
        assert_eq!(pre["tool_use_id"], "toolu_w");
        assert_eq!(pre["session_id"], SESSION);
        assert!(pre["head"].as_str().is_some_and(|h| h.len() <= 4096));
        assert!(pre["original_bytes"].as_u64().is_some_and(|n| n > 40_000));
        for s in &c.steps {
            assert!(s.envelope.encode_line().len() < o.max_payload_bytes);
        }
        let kinds = normalise(&c);
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::ToolEnd { ok: true, .. }))
        );
    }

    #[test]
    fn huge_line_at_the_real_cap() {
        // One line just over the default cap: read in bounded memory and salvaged.
        let mut input = jsonl(&[
            prompt(1, "big"),
            tool_use(2, "m1", "toolu_h", "Bash", json!({"command": "cat big"})),
        ]);
        let head = r#"{"parentUuid":"p","isSidechain":false,"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_h","type":"tool_result","content":""#;
        input.push_str(head);
        input.push_str(&"z".repeat(MAX_FRAME_BYTES + 10));
        input.push_str("\"}]}}\n");
        let c = convert(&input);
        assert_eq!(c.stats.oversized, 1);
        let post = payload(&c, "PostToolUse");
        assert_eq!(post["tool_use_id"], "toolu_h");
        assert_eq!(post["tool_response"]["glassbox_truncated"], true);
    }

    #[test]
    fn delays_follow_timestamps_capped() {
        let input = jsonl(&[
            prompt(1, "a"),
            text(2, "m1", None, "b"),
            text(30, "m2", None, "c"),
            text(20, "m3", Some("end_turn"), "out of order"),
        ]);
        let c = convert(&input);
        let delays: Vec<u64> = c.steps.iter().map(|s| s.delay_ms).collect();
        // SessionStart, prompt, text +1 s, text +28 s (capped at 2 s), earlier text 0, Stop.
        assert_eq!(delays, [0, 0, 1000, 2000, 0, 0]);
        assert_eq!(c.total_delay(), Duration::from_millis(3000));
        let first = parse_rfc3339_ms(&ts(1)).unwrap();
        assert_eq!(c.steps[0].envelope.ts_ms, first);
        let mut o = opts();
        o.max_gap = Duration::ZERO;
        assert!(
            convert_with(&input, &o)
                .steps
                .iter()
                .all(|s| s.delay_ms == 0)
        );
    }

    #[test]
    fn limit_stops_early() {
        let input = jsonl(&[
            prompt(1, "a"),
            text(2, "m1", Some("end_turn"), "b"),
            prompt(3, "c"),
        ]);
        let mut o = opts();
        o.limit = Some(3);
        let c = convert_with(&input, &o);
        assert_eq!(c.steps.len(), 3);
        assert!(c.stats.limited);
        assert!(!convert(&input).stats.limited);
    }

    #[test]
    fn kinds_are_counted() {
        let input = jsonl(&[
            prompt(1, "a"),
            text(2, "m1", None, "b"),
            text(3, "m1", Some("end_turn"), "c"),
        ]);
        let c = convert(&input);
        assert_eq!(
            c.kinds(),
            [
                ("MessageDisplay".to_string(), 2),
                ("SessionStart".to_string(), 1),
                ("Stop".to_string(), 1),
                ("UserPromptSubmit".to_string(), 1)
            ]
        );
    }

    #[test]
    fn lines_are_read_bounded() {
        let mut r = Cursor::new(b"\xEF\xBB\xBF{\"type\":\"x\"}\r\nabcdefghij\nlast".to_vec());
        let mut buf = Vec::new();
        assert_eq!(read_line_capped(&mut r, 100, &mut buf).unwrap(), Some(15));
        assert_eq!(buf, b"\xEF\xBB\xBF{\"type\":\"x\"}");
        buf.clear();
        assert_eq!(read_line_capped(&mut r, 4, &mut buf).unwrap(), Some(10));
        assert_eq!(buf, b"abcd");
        buf.clear();
        assert_eq!(read_line_capped(&mut r, 100, &mut buf).unwrap(), Some(4));
        assert_eq!(buf, b"last");
        buf.clear();
        assert_eq!(read_line_capped(&mut r, 100, &mut buf).unwrap(), None);
        // A BOM before the first line does not make it malformed.
        let c = convert("\u{feff}{\"type\":\"user\",\"message\":{\"content\":\"hi\"}}\n");
        assert_eq!(c.stats.malformed, 0);
        assert_eq!(events(&c), ["SessionStart", "UserPromptSubmit", "Stop"]);
    }

    /// The replay hands out each line's steps before it reads the next line, and keeps none of
    /// the steps it handed out.
    #[test]
    fn replays_stream_line_by_line() {
        let mut lines = Vec::new();
        for i in 0..500u32 {
            lines.push(prompt(i % 60, &format!("prompt {i}")));
            lines.push(text(i % 60, &format!("m{i}"), Some("end_turn"), "ok"));
        }
        let input = jsonl(&lines);
        let o = opts();
        let mut r = Replay::new(Cursor::new(input.as_bytes().to_vec()), &o);
        let mut n = 0;
        let mut most_queued = 0;
        while let Some(step) = r.next() {
            n += 1;
            most_queued = most_queued.max(r.conv.out.len());
            if n == 1 {
                assert_eq!(step.envelope.payload["hook_event_name"], "SessionStart");
                assert_eq!(r.stats().lines, 1, "only the first line was read");
            }
        }
        // SessionStart, then per pair a prompt, a message and its Stop.
        assert_eq!(n, 1 + 500 * 3);
        assert!(most_queued <= 2, "{most_queued}");
        assert_eq!(r.stats().lines, 1000);
        assert!(r.conv.out.is_empty());
        assert!(r.conv.pending.is_empty());
    }

    /// An oversized line opens a bounded number of calls, only ones whose id and name belong to
    /// the same block, and never one whose id was seen before.
    #[test]
    fn salvaged_calls_are_paired_bounded_and_new() {
        let mut o = opts();
        o.max_line_bytes = 1024 * 1024;
        let opener = |id: &str| -> String {
            format!(
                r#"{{"type":"tool_use","id":"{id}","name":"Bash","input":{{"command":"ls"}}}},"#
            )
        };
        let line = |blocks: String| -> String {
            format!(
                r#"{{"type":"assistant","sessionId":"{SESSION}","message":{{"id":"big","content":[{blocks}{{"type":"text","text":"{}"}}]}}}}"#,
                "p".repeat(1024 * 1024)
            )
        };
        // The same id over and over opens one call.
        let same: String = (0..5000).map(|_| opener("toolu_same")).collect();
        // Distinct ids: at most MAX_SALVAGED_CALLS.
        let many: String = (0..3000).map(|i| opener(&format!("toolu_{i}"))).collect();
        // An id and name only inside the input (after it) cannot be paired.
        let unpaired = r#"{"type":"tool_use","input":{"id":"toolu_in","name":"Read"}},"#;
        // An id opened on a normal line before is not reopened.
        let input = format!(
            "{}{}\n{}\n{}\n",
            jsonl(&[
                prompt(1, "go"),
                tool_use(2, "m1", "toolu_seen", "Read", json!({"file_path": "/a"})),
                tool_result(3, "toolu_seen", json!("x"), false, None),
            ]),
            line(format!("{}{}", opener("toolu_seen"), same)),
            line(many),
            line(unpaired.to_string()),
        );
        let c = convert_with(&input, &o);
        assert_eq!(c.stats.oversized, 3);
        let opened: Vec<&str> = c
            .steps
            .iter()
            .filter(|s| s.envelope.payload["hook_event_name"] == "PreToolUse")
            .filter_map(|s| s.envelope.payload["tool_use_id"].as_str())
            .collect();
        assert_eq!(opened.len(), 1 + 1 + MAX_SALVAGED_CALLS, "{}", opened.len());
        assert_eq!(opened.iter().filter(|id| **id == "toolu_seen").count(), 1);
        assert_eq!(opened.iter().filter(|id| **id == "toolu_same").count(), 1);
        assert!(!opened.contains(&"toolu_in"));
        assert_eq!(
            c.stats.salvage_skipped,
            1 + 4999 + (3000 - MAX_SALVAGED_CALLS) as u64 + 1
        );
        // The calls left open are counted, within the pending table's bound.
        assert_eq!(c.stats.pending_at_end, 1 + MAX_SALVAGED_CALLS as u64);
    }

    /// The inputs kept for calls waiting for their result stay within their budget: past it, a
    /// call's result carries the input's size summary instead.
    #[test]
    fn pending_inputs_are_kept_within_a_budget() {
        let mut o = opts();
        o.max_pending_input_bytes = 5000;
        let body = "b".repeat(3000);
        let input = jsonl(&[
            prompt(1, "write two"),
            assistant(
                2,
                "m1",
                Some("tool_use"),
                json!([
                    {"type": "tool_use", "id": "toolu_1", "name": "Write",
                     "input": {"file_path": "/w/1.txt", "content": body}},
                    {"type": "tool_use", "id": "toolu_2", "name": "Write",
                     "input": {"file_path": "/w/2.txt", "content": body}},
                ]),
            ),
            tool_result(3, "toolu_1", json!("ok"), false, None),
            tool_result(4, "toolu_2", json!("ok"), false, None),
        ]);
        let c = convert_with(&input, &o);
        let posts: Vec<&Value> = c
            .steps
            .iter()
            .map(|s| &s.envelope.payload)
            .filter(|p| p["hook_event_name"] == "PostToolUse")
            .collect();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0]["tool_input"]["content"], body.as_str());
        assert_eq!(posts[1]["tool_input"]["glassbox_truncated"], true);
        // The PreToolUse events still carry the whole input.
        assert!(
            c.steps
                .iter()
                .filter(|s| s.envelope.payload["hook_event_name"] == "PreToolUse")
                .all(|s| s.envelope.payload["tool_input"]["content"] == body.as_str())
        );
    }

    /// The budget counts the inputs' JSON text, which is what is kept, so inputs of many small
    /// values (each tens of bytes once parsed) cost no more than their text.
    #[test]
    fn pending_inputs_are_held_as_text() {
        let mut o = opts();
        o.max_pending_input_bytes = 5000;
        let zeros = || json!({"a": vec![0; 1000]});
        let text_len = zeros().to_string().len();
        let input = jsonl(&[
            prompt(1, "go"),
            tool_use(2, "m1", "toolu_1", "Bash", zeros()),
            tool_use(3, "m2", "toolu_2", "Bash", zeros()),
            tool_use(4, "m3", "toolu_3", "Bash", zeros()),
            tool_result(5, "toolu_1", json!("ok"), false, None),
        ]);
        let mut r = Replay::new(Cursor::new(input.as_bytes().to_vec()), &o);
        // Read up to the third call: two inputs fit the budget, the third does not.
        while r.stats().lines < 4 {
            r.next().expect("steps");
        }
        let per_call = text_len + "toolu_1".len() + "Bash".len();
        assert_eq!(r.conv.pending.len(), 3);
        assert_eq!(
            r.conv.pending_bytes,
            2 * per_call + "toolu_3".len() + "Bash".len()
        );
        assert!(matches!(
            r.conv.pending["toolu_3"].input,
            PendingInput::Summary(n) if n == text_len
        ));
        // The result repeats the input, parsed back from its text.
        let rest: Vec<Step> = r.by_ref().collect();
        let post = rest
            .iter()
            .find(|s| s.envelope.payload["hook_event_name"] == "PostToolUse")
            .expect("PostToolUse");
        assert_eq!(post.envelope.payload["tool_input"], zeros());
    }

    /// A line of more values than the parse limit is salvaged like an oversized one rather than
    /// parsed into a tree many times its size; strings of any length do not count.
    #[test]
    fn lines_of_too_many_values_are_salvaged() {
        let mut o = opts();
        o.max_line_values = 500;
        let input = jsonl(&[
            prompt(1, "go"),
            tool_use(2, "m1", "toolu_many", "Bash", json!({"a": vec![0; 1000]})),
            tool_result(3, "toolu_many", json!("ok"), false, None),
            // Commas and brackets inside a string are not values.
            tool_use(
                4,
                "m2",
                "toolu_text",
                "Write",
                json!({"file_path": "/w/a", "content": "[0,{\"x\":1},".repeat(400)}),
            ),
        ]);
        let c = convert_with(&input, &o);
        assert_eq!(c.stats.oversized, 1);
        let pre = |id: &str| {
            c.steps
                .iter()
                .find(|s| {
                    s.envelope.payload["hook_event_name"] == "PreToolUse"
                        && s.envelope.payload["tool_use_id"] == id
                })
                .map(|s| &s.envelope.payload)
                .expect("PreToolUse")
        };
        assert_eq!(pre("toolu_many")["tool_name"], "Bash");
        assert_eq!(pre("toolu_many")["tool_input"]["glassbox_truncated"], true);
        assert_eq!(
            pre("toolu_text")["tool_input"]["content"],
            "[0,{\"x\":1},".repeat(400).as_str()
        );
        // The salvaged call is still closed by its result.
        assert!(c.steps.iter().any(|s| {
            s.envelope.payload["hook_event_name"] == "PostToolUse"
                && s.envelope.payload["tool_use_id"] == "toolu_many"
        }));
        // The array and its three numbers.
        assert!(!json_values_over(b"[0,0,0]", 4));
        assert!(json_values_over(b"[0,0,0]", 3));
        // An escaped quote does not end the string.
        assert!(!json_values_over(br#"["\",[,,,,,,,,,,,"]"#, 3));
    }

    /// A subagent call still open at the end keeps its subagent open, not the main turn.
    #[test]
    fn an_open_subagent_call_does_not_hold_the_main_turn() {
        let side = |v: Value| with(v, json!({"isSidechain": true, "agentId": "ag9"}));
        let input = jsonl(&[
            prompt(1, "go"),
            side(tool_use(
                2,
                "s1",
                "toolu_s",
                "Bash",
                json!({"command": "sleep 9"}),
            )),
            text(3, "m1", Some("end_turn"), "Started it."),
        ]);
        let c = convert(&input);
        let ev = events(&c);
        assert_eq!(ev.last(), Some(&"Stop"), "{ev:?}");
        assert!(!ev.contains(&"SubagentStop"), "{ev:?}");
        assert_eq!(c.stats.pending_at_end, 1);
        assert_eq!(c.stats.pending_in_subagents, 1);
    }

    #[test]
    fn timestamps() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:01.5Z"), Some(1500));
        assert_eq!(
            parse_rfc3339_ms("2000-03-01T00:00:00.000Z"),
            Some(951_868_800_000)
        );
        assert_eq!(
            parse_rfc3339_ms("2024-02-29T12:00:00.123456Z"),
            Some(1_709_208_000_123)
        );
        assert_eq!(
            parse_rfc3339_ms("2024-02-29T14:00:00.123+02:00"),
            parse_rfc3339_ms("2024-02-29T12:00:00.123Z")
        );
        assert_eq!(
            parse_rfc3339_ms("2024-02-29T07:30:00-04:30"),
            parse_rfc3339_ms("2024-02-29T12:00:00Z")
        );
        for bad in [
            "",
            "2024",
            "2023-02-29T00:00:00Z",
            "2024-13-01T00:00:00Z",
            "2024-01-01T24:00:00Z",
            "2024-01-01T00:00:00",
            "2024-01-01T00:00:00.Z",
            "2024-01-01T00:00:00Zjunk",
            "1969-12-31T23:59:59Z",
            "2024-01-01T00:00:00+2:00",
            "２０２４-01-01T00:00:00Z",
        ] {
            assert_eq!(parse_rfc3339_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn wrappers() {
        assert!(is_wrapper("<system-reminder>x</system-reminder>"));
        assert!(is_wrapper("<bash-input>ls</bash-input>"));
        assert!(!is_wrapper("<system-reminder> never closed"));
        assert!(!is_wrapper("< spaced>x</ spaced>"));
        assert!(!is_wrapper("plain"));
        assert!(!is_wrapper("<>"));
        assert_eq!(
            slash_command("<command-name>clear</command-name>").as_deref(),
            Some("/clear")
        );
        assert_eq!(slash_command("<command-name> </command-name>"), None);
    }
}
