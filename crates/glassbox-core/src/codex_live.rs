//! Following a turned-on Codex chat live: its hooks, merged with what only its rollout records.
//!
//! Codex's hooks report prompts, tool calls (`Bash` for shell commands, `apply_patch`, MCP
//! tools) and the end of each turn, but not its hosted web searches, its messages as they come,
//! nor its token usage. Those are in its rollout file. For a chat the user turned on (and only
//! such a chat), [`LiveTail`] reads the rollout's new lines from where it last stopped and turns
//! them into payloads with [`CodexLogs`] (marked [`crate::watch::LOG_KEY`]):
//!
//! * it is woken by the chat's own hook events ([`LiveTail::on_hook`]): the rollout is read
//!   before each is handled, so a turn's last message comes before its `Stop`;
//! * while a turn is under way (from a prompt or tool event until its `Stop`, or
//!   [`QUIET_MS`] without news) the app polls it every [`POLL_MS`] ([`LiveTail::poll`],
//!   [`LiveTail::poll_interval`]), so a long web search shows as it happens;
//! * at idle nothing is polled, and no file watcher runs.
//!
//! Of the rollout's payloads only tool calls, messages and usage go on: prompts, turn ends and
//! session starts come from the hooks (but for an aborted turn's end, which no hook reports). A tool call both report is shown once ([`Merger`]): by
//! its call id (Codex's hooks pass the call id as `tool_use_id`), and for a shell command named
//! differently by each (`Bash` / `exec_command`) by its command within [`PAIR_MS`].
//!
//! The rollouts of the subagents the chat spawns ([`codex::child_rollouts`]) are followed with
//! it, at most [`codex::MAX_CHILD_ROLLOUTS`] per chat and [`codex::MAX_LIVE_CHILDREN`] in all (the
//! least recently active one of the least recently active chat is let go for a new one; every
//! rollout followed keeps its converter): those there when it is turned on from their
//! end (their history is the backfill's), those that appear later from their start. They are
//! looked for when the chat is followed, then while a turn is under way at most every
//! [`CHILD_SCAN_MS`], and at once on a hook event of a subagent not followed yet, each time in
//! the newest day folders only: [`LiveTail`] runs on the thread every shown chat's events wait
//! on, so it never walks the whole Codex home (a subagent at work now started in the last days;
//! the history of older ones is the backfill's). Nor does it look for a chat's rollout by id
//! ([`LiveTail::wants_rollout`]). Their tool calls, usage and turn ends (`SubagentStop`) go on as the chat's
//! subagent activity; a hook's `SubagentStop` for a subagent whose rollout is followed is then a
//! repeat.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::codex::{self, CodexLogs};
use crate::logs::{LogAdapter, MAX_TAILED_LOGS};
use crate::normalize::{INTERRUPTED_KEY, USAGE_EVENT};
use crate::protocol::Envelope;
use crate::provider::{self, Provider, ToolKind};
use crate::watch::LOG_KEY;

/// How often a chat mid-turn is read, in milliseconds.
pub const POLL_MS: u64 = 1000;

/// A turn with no hook event and no new rollout line for this long stops being polled (its next
/// hook event wakes it again).
pub const QUIET_MS: u64 = 60_000;

/// Most bytes read from a rollout per wake (the rest on the next).
pub const MAX_READ_BYTES: u64 = 4 * 1024 * 1024;

/// A shell command both report is the same call when started (or ended) this close in time.
pub const PAIR_MS: u64 = 2000;

/// Tool events remembered for merging.
const MAX_MERGE_ENTRIES: usize = 512;

/// A turn under way looks for new subagent rollouts at most this often, in milliseconds.
pub const CHILD_SCAN_MS: u64 = 5000;

/// Most chats whose rollout [`LiveTail`] remembers once named (to follow it again without
/// looking for it).
const MAX_KNOWN_ROLLOUTS: usize = 256;

/// Where a rollout is being read from.
struct Cursor {
    path: PathBuf,
    offset: u64,
    /// A line not yet ended by `\n`.
    partial: Vec<u8>,
    /// The partial line went over the line cap: drop it up to its end.
    skipping: bool,
}

impl Cursor {
    fn new(path: PathBuf, offset: u64) -> Self {
        Self {
            path,
            offset,
            partial: Vec::new(),
            skipping: false,
        }
    }

    /// The whole lines added since the last read, and where this read began; `None` when
    /// nothing was added (or the rollout is compressed: an old chat's, not written to).
    fn take_lines(&mut self) -> Option<(u64, Vec<Vec<u8>>)> {
        if self.path.extension().is_some_and(|e| e == "zst") {
            return None;
        }
        let from = self.offset;
        let bytes = read_from(&self.path, &mut self.offset)?;
        if bytes.is_empty() {
            return None;
        }
        let mut lines: Vec<Vec<u8>> = Vec::new();
        let mut rest = bytes.as_slice();
        while let Some(i) = rest.iter().position(|b| *b == b'\n') {
            let (line, tail) = rest.split_at(i);
            rest = &tail[1..];
            if self.skipping {
                self.skipping = false;
                self.partial.clear();
                continue;
            }
            let mut full = std::mem::take(&mut self.partial);
            full.extend_from_slice(line);
            lines.push(full);
        }
        if !rest.is_empty() && !self.skipping {
            self.partial.extend_from_slice(rest);
            if self.partial.len() > codex::MAX_LINE_BYTES {
                self.partial = Vec::new();
                self.skipping = true;
            }
        }
        Some((from, lines))
    }
}

/// One turned-on chat's rollout being followed.
struct Tail {
    cursor: Option<Cursor>,
    /// Its subagents' rollouts being followed, least recently active first.
    children: Vec<Cursor>,
    /// Rollouts already looked at for being a subagent's.
    checked: HashSet<PathBuf>,
    /// When subagent rollouts were last looked for.
    last_scan_ms: u64,
    /// Look for subagent rollouts at the next read.
    scan_due: bool,
    /// Mid-turn: polled.
    busy: bool,
    /// When the last hook event or new line came.
    last_news_ms: u64,
    /// This chat's tool events, for showing each once (one per chat: another chat's calls are
    /// never merged into its own).
    merge: Merger,
    /// Followed without a rollout, and [`LiveTail::wants_rollout`] said so already.
    asked: bool,
}

impl Tail {
    /// Whether the subagent `agent` has its rollout followed.
    fn follows_child(&self, agent: &str) -> bool {
        self.children.iter().any(|c| {
            c.path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(codex::session_id_of)
                == Some(agent)
        })
    }
}

/// What [`LiveTail::on_hook`] says of a hook event.
#[derive(Debug, Default)]
pub struct HookMerge {
    /// Rollout payloads to handle before the hook event.
    pub before: Vec<Envelope>,
    /// The hook event repeats a tool event already shown: skip it.
    pub drop_hook: bool,
}

/// The turned-on Codex chats being followed (see the module docs).
pub struct LiveTail {
    logs: CodexLogs,
    tails: HashMap<String, Tail>,
    /// The rollout each chat was last followed in (at most [`MAX_KNOWN_ROLLOUTS`]).
    known: HashMap<String, PathBuf>,
}

impl Default for LiveTail {
    fn default() -> Self {
        Self::new(CodexLogs::from_env())
    }
}

impl LiveTail {
    /// Follows rollouts converted (and found by id) with `logs`.
    pub fn new(logs: CodexLogs) -> Self {
        Self {
            logs,
            tails: HashMap::new(),
            known: HashMap::new(),
        }
    }

    /// The Codex home whose rollouts are followed: where to look for a chat's rollout by its id
    /// ([`CodexLogs::find`], a walk of its folders that is left to another thread).
    pub fn home(&self) -> Option<PathBuf> {
        self.logs.home().map(Path::to_path_buf)
    }

    /// Whether `session` is followed without a rollout (none was named, nor known from before),
    /// said once per follow: the caller looks for it ([`CodexLogs::find`], off the thread that
    /// handles events) and names it with [`Self::follow`].
    pub fn wants_rollout(&mut self, session: &str) -> bool {
        self.tails
            .get_mut(session)
            .is_some_and(|t| t.cursor.is_none() && !std::mem::replace(&mut t.asked, true))
    }

    /// Remembers `path` as the rollout of `session`.
    fn know(&mut self, session: &str, path: &Path) {
        if self.known.get(session).is_some_and(|p| p == path) {
            return;
        }
        if self.known.len() >= MAX_KNOWN_ROLLOUTS {
            self.known.clear();
        }
        self.known.insert(session.to_string(), path.to_path_buf());
    }

    /// Whether `session` is being followed.
    pub fn follows(&self, session: &str) -> bool {
        self.tails.contains_key(session)
    }

    /// Stops following `session` (its chat was turned off).
    pub fn forget(&mut self, session: &str) {
        if let Some(t) = self.tails.remove(session) {
            let mut sink = Vec::new();
            for c in t.cursor.into_iter().chain(t.children) {
                self.logs.finish(&c.path, &mut sink);
            }
        }
    }

    /// How long to wait before [`Self::poll`]: `None` when no followed chat is mid-turn (nothing
    /// to poll).
    pub fn poll_interval(&self) -> Option<std::time::Duration> {
        self.tails
            .values()
            .any(|t| t.busy)
            .then(|| std::time::Duration::from_millis(POLL_MS))
    }

    /// A hook event of the turned-on Codex chat `session` (`payload` its payload, `now_ms` the
    /// time): starts following its rollout (from its current end) if not yet, reads what the
    /// rollout added, and merges the two (see the module docs).
    pub fn on_hook(&mut self, session: &str, payload: &Value, now_ms: u64) -> HookMerge {
        let str_of = |k: &str| payload.get(k).and_then(Value::as_str);
        let event = str_of("hook_event_name").unwrap_or("");
        let hinted = str_of("transcript_path")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from);
        self.follow(session, hinted.as_deref(), now_ms);
        let agent = str_of("agent_id").filter(|a| !a.is_empty() && *a != session);
        if let Some(t) = self.tails.get_mut(session) {
            match event {
                "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure"
                | "SubagentStart" | "SubagentStop" | "PreCompact" => t.busy = true,
                "Stop" | "SessionEnd" => t.busy = false,
                _ => {}
            }
            // A subagent not followed yet: its rollout is looked for now.
            if agent.is_some_and(|a| !t.follows_child(a)) {
                t.scan_due = true;
            }
        }
        let mut before = Vec::new();
        self.read(session, now_ms, &mut before);
        let drop_hook = self.tails.get_mut(session).is_some_and(|t| {
            // The followed rollout's own turn end stands for it.
            (event == "SubagentStop" && agent.is_some_and(|a| t.follows_child(a)))
                || !t.merge.admit(payload, now_ms, Side::Hook)
        });
        HookMerge { before, drop_hook }
    }

    /// Follows the turned-on Codex chat `session` from its rollout's current end (the rollout at
    /// `path`, else the one it was followed in before), if not yet; a rollout named now replaces
    /// the one followed. Without either it is followed without a rollout until one is named
    /// ([`Self::wants_rollout`]): no folder is walked here. Nothing is read yet, and nothing
    /// polled until a turn starts.
    pub fn follow(&mut self, session: &str, path: Option<&Path>, now_ms: u64) {
        if !self.tails.contains_key(session) {
            while self.tails.len() >= MAX_TAILED_LOGS {
                let Some(oldest) = self
                    .tails
                    .iter()
                    .min_by_key(|(_, t)| t.last_news_ms)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                self.forget(&oldest);
            }
            let path = path
                .map(Path::to_path_buf)
                .or_else(|| self.known.get(session).cloned());
            if let Some(p) = &path {
                self.know(session, p);
            }
            let cursor = path.map(|p| {
                let offset = file_len(&p);
                self.logs.start_at(&p, offset);
                Cursor::new(p, offset)
            });
            let mut tail = Tail {
                cursor,
                children: Vec::new(),
                checked: HashSet::new(),
                last_scan_ms: now_ms,
                scan_due: false,
                busy: false,
                last_news_ms: now_ms,
                merge: Merger::default(),
                asked: false,
            };
            // The subagents it has: from their end (their history is the backfill's).
            self.scan_children(&mut tail, now_ms, false);
            self.tails.insert(session.to_string(), tail);
            return;
        }
        let Some(mut t) = self.tails.remove(session) else {
            return;
        };
        t.last_news_ms = now_ms;
        if let Some(h) = path
            && t.cursor.as_ref().map(|c| c.path.as_path()) != Some(h)
        {
            // A rollout named now (or a new one): follow it from its current end.
            let first = match t.cursor.take() {
                Some(old) => {
                    let mut sink = Vec::new();
                    self.logs.finish(&old.path, &mut sink);
                    false
                }
                None => true,
            };
            self.know(session, h);
            let offset = file_len(h);
            self.logs.start_at(h, offset);
            t.cursor = Some(Cursor::new(h.to_path_buf(), offset));
            if first {
                // Followed without a rollout until now: its subagents, from their end.
                self.scan_children(&mut t, now_ms, false);
            }
        }
        self.tails.insert(session.to_string(), t);
    }

    /// Looks for subagent rollouts of `tail`'s chat not followed yet (in the newest day folders),
    /// and follows them: from their start when `new` (they appeared since the chat was
    /// followed), else from their end.
    fn scan_children(&mut self, tail: &mut Tail, now_ms: u64, new: bool) {
        tail.last_scan_ms = now_ms;
        tail.scan_due = false;
        let Some(parent) = tail.cursor.as_ref().map(|c| c.path.clone()) else {
            return;
        };
        for p in codex::child_rollouts(&parent, &mut tail.checked, true) {
            if tail.children.iter().any(|c| c.path == p) {
                continue;
            }
            if tail.children.len() >= codex::MAX_CHILD_ROLLOUTS {
                let old = tail.children.remove(0);
                self.let_go(&old);
            }
            // Room in all: the least recently active subagent of the chat heard from least
            // recently goes (this chat's own when no other has one).
            while self.child_count() + tail.children.len() >= codex::MAX_LIVE_CHILDREN {
                let other = self
                    .tails
                    .values_mut()
                    .filter(|t| !t.children.is_empty())
                    .min_by_key(|t| t.last_news_ms)
                    .map(|t| t.children.remove(0));
                let old = match other {
                    Some(c) => c,
                    None if !tail.children.is_empty() => tail.children.remove(0),
                    None => break,
                };
                self.let_go(&old);
            }
            let offset = if new { 0 } else { file_len(&p) };
            self.logs.start_at(&p, offset);
            tail.children.push(Cursor::new(p, offset));
        }
    }

    /// How many subagent rollouts the chats in `self.tails` follow.
    fn child_count(&self) -> usize {
        self.tails.values().map(|t| t.children.len()).sum()
    }

    /// Stops converting the rollout `c` was reading.
    fn let_go(&mut self, c: &Cursor) {
        let mut sink = Vec::new();
        self.logs.finish(&c.path, &mut sink);
    }

    /// Reads the followed chats that are mid-turn: their rollouts' new payloads.
    pub fn poll(&mut self, now_ms: u64) -> Vec<Envelope> {
        let busy: Vec<String> = self
            .tails
            .iter()
            .filter(|(_, t)| t.busy)
            .map(|(k, _)| k.clone())
            .collect();
        let mut out = Vec::new();
        for s in busy {
            self.read(&s, now_ms, &mut out);
            if let Some(t) = self.tails.get_mut(&s)
                && now_ms.saturating_sub(t.last_news_ms) >= QUIET_MS
            {
                t.busy = false;
            }
        }
        out
    }

    /// Reads `session`'s rollout (and its subagents') from where it stopped, appending the
    /// payloads that go on.
    fn read(&mut self, session: &str, now_ms: u64, out: &mut Vec<Envelope>) {
        let Some(mut t) = self.tails.remove(session) else {
            return;
        };
        if t.scan_due || (t.busy && now_ms.saturating_sub(t.last_scan_ms) >= CHILD_SCAN_MS) {
            self.scan_children(&mut t, now_ms, true);
        }
        let mut converted = Vec::new();
        let mut active: Option<usize> = None;
        let count = t.children.len();
        for i in 0..=count {
            let cursor = if i == 0 {
                t.cursor.as_mut()
            } else {
                t.children.get_mut(i - 1)
            };
            let Some(cursor) = cursor else { continue };
            let Some((from, lines)) = cursor.take_lines() else {
                continue;
            };
            t.last_news_ms = now_ms;
            if i > 0 {
                active = Some(i - 1);
            }
            let path = cursor.path.clone();
            if !self.logs.is_tailing(&path) {
                // Its converter was forgotten: start again where this read began.
                self.logs.start_at(&path, from);
            }
            for line in lines {
                self.logs.convert_line(&path, &line, &mut converted);
            }
        }
        // The subagent heard from last is forgotten last.
        if let Some(i) = active
            && i + 1 < t.children.len()
        {
            let c = t.children.remove(i);
            t.children.push(c);
        }
        for env in converted {
            if !forwarded(&env.payload) {
                continue;
            }
            let mut env = env;
            // The chat as the hooks name it (a resumed chat's rollout may name another).
            if let Some(o) = env.payload.as_object_mut() {
                o.insert("session_id".into(), Value::String(session.to_string()));
            }
            if t.merge.admit_log(&mut env.payload, now_ms) {
                out.push(env);
            }
        }
        self.tails.insert(session.to_string(), t);
    }
}

/// The length of the file at `path` (0 when it cannot be read).
fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

/// What the file at `path` has from `offset` on (at most [`MAX_READ_BYTES`]), moving `offset`
/// past it. A file now shorter than `offset` was replaced: it is read from its current end.
fn read_from(path: &Path, offset: &mut u64) -> Option<Vec<u8>> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len < *offset {
        *offset = len;
        return Some(Vec::new());
    }
    if len == *offset {
        return Some(Vec::new());
    }
    f.seek(SeekFrom::Start(*offset)).ok()?;
    let want = (len - *offset).min(MAX_READ_BYTES);
    let mut buf = Vec::with_capacity(usize::try_from(want).unwrap_or(0));
    f.take(want).read_to_end(&mut buf).ok()?;
    *offset = offset.saturating_add(buf.len() as u64);
    Some(buf)
}

/// Whether a rollout payload goes on live (tool calls, messages, usage, a subagent's turn end,
/// an aborted turn's end; see the module docs).
fn forwarded(payload: &Value) -> bool {
    match payload.get("hook_event_name").and_then(Value::as_str) {
        Some("PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "MessageDisplay") => true,
        Some("SubagentStop") => payload.get("agent_id").is_some_and(Value::is_string),
        // A turn the user interrupted gets no `Stop` hook: the rollout's is its only end (were a
        // hook's to come too, the turn would just end twice, still stopped).
        Some("Stop") => payload.get(INTERRUPTED_KEY).and_then(Value::as_bool) == Some(true),
        Some(e) => e == USAGE_EVENT,
        None => false,
    }
}

/// Which side reported a tool event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Hook,
    Log,
}

/// A tool event shown.
struct Shown {
    /// Started (`false`: ended).
    start: bool,
    id: String,
    side: Side,
    ts_ms: u64,
    /// A shell command's command line.
    command: Option<String>,
    /// Another side's event was merged into it.
    paired: bool,
}

/// Shows each tool event both sides report once (see the module docs); one per chat.
#[derive(Default)]
pub struct Merger {
    shown: VecDeque<Shown>,
    /// Another side's id of a call, to the id it is shown under.
    alias: HashMap<String, String>,
}

impl Merger {
    /// Whether a hook payload's tool event is new (else it is skipped). Other events always are.
    fn admit(&mut self, payload: &Value, now_ms: u64, side: Side) -> bool {
        let Some((start, id, command)) = tool_event(payload) else {
            return true;
        };
        self.decide(start, &id, command, now_ms, side).is_some()
    }

    /// Whether a rollout payload is new; a tool event of a call the hooks named differently is
    /// renamed to their id.
    fn admit_log(&mut self, payload: &mut Value, now_ms: u64) -> bool {
        let Some((start, id, command)) = tool_event(payload) else {
            return true;
        };
        match self.decide(start, &id, command, now_ms, Side::Log) {
            None => false,
            Some(canon) => {
                if canon != id
                    && let Some(o) = payload.as_object_mut()
                {
                    o.insert("tool_use_id".into(), Value::String(canon));
                }
                true
            }
        }
    }

    /// The id a new tool event is shown under, or `None` when it was shown already.
    fn decide(
        &mut self,
        start: bool,
        id: &str,
        command: Option<String>,
        now_ms: u64,
        side: Side,
    ) -> Option<String> {
        let canon = self
            .alias
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string());
        if self.shown.iter().any(|s| s.start == start && s.id == canon) {
            return None;
        }
        if canon == id
            && let Some(cmd) = command.as_deref().filter(|c| !c.trim().is_empty())
            && let Some(other) = self.shown.iter_mut().find(|s| {
                s.start == start
                    && s.side != side
                    && !s.paired
                    && s.ts_ms.abs_diff(now_ms) <= PAIR_MS
                    && s.command.as_deref() == Some(cmd)
            })
        {
            other.paired = true;
            let to = other.id.clone();
            if self.alias.len() >= MAX_MERGE_ENTRIES * 2 {
                self.alias.clear();
            }
            self.alias.insert(id.to_string(), to);
            return None;
        }
        while self.shown.len() >= MAX_MERGE_ENTRIES {
            self.shown.pop_front();
        }
        self.shown.push_back(Shown {
            start,
            id: canon.clone(),
            side,
            ts_ms: now_ms,
            command,
            paired: false,
        });
        Some(canon)
    }
}

/// A payload's tool event: started or ended, its id, and a shell command's command line.
fn tool_event(payload: &Value) -> Option<(bool, String, Option<String>)> {
    let start = match payload.get("hook_event_name").and_then(Value::as_str)? {
        "PreToolUse" => true,
        "PostToolUse" | "PostToolUseFailure" => false,
        _ => return None,
    };
    let id = payload.get("tool_use_id").and_then(Value::as_str)?;
    let tool = payload
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let command = (ToolKind::of(tool) == ToolKind::Shell)
        .then(|| {
            payload
                .get("tool_input")
                .and_then(|i| i.get("command"))
                .and_then(Value::as_str)
                .map(|c| c.trim().to_string())
        })
        .flatten();
    Some((start, id.to_string(), command))
}

/// Whether `payload` is a Codex hook event (not one read from a log or history).
pub fn is_codex_hook(payload: &Value) -> bool {
    provider::of_payload(payload).0 == Provider::Codex
        && payload.get(LOG_KEY).and_then(Value::as_bool) != Some(true)
        && payload.get("glassbox_replay").and_then(Value::as_bool) != Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn home() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    const ID: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";

    fn rollout(dir: &Path) -> PathBuf {
        let day = dir.join("sessions/2026/12/17");
        std::fs::create_dir_all(&day).unwrap();
        let p = day.join(format!("rollout-2026-12-17T10-00-00-{ID}.jsonl"));
        let meta = json!({"timestamp":"2026-12-17T10:00:00.000Z","type":"session_meta",
            "payload":{"id":ID,"session_id":ID,"timestamp":"2026-12-17T10:00:00Z","cwd":"/w",
            "originator":"codex_cli_rs","cli_version":"1","source":"cli","model_provider":"openai"}});
        std::fs::write(&p, format!("{meta}\n")).unwrap();
        p
    }

    fn append(p: &Path, line: &Value) {
        let mut f = std::fs::OpenOptions::new().append(true).open(p).unwrap();
        writeln!(f, "{line}").unwrap();
    }

    fn hook(event: &str, path: Option<&Path>, extra: Value) -> Value {
        let mut v = json!({"session_id": ID, "hook_event_name": event, "cwd": "/w",
            "glassbox_provider": "codex"});
        if let Some(p) = path {
            v["transcript_path"] = json!(p.to_string_lossy());
        }
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    fn search_line(id: &str, query: &str) -> Value {
        json!({"timestamp":"2026-12-17T10:00:05.000Z","type":"response_item",
            "payload":{"type":"web_search_call","id":id,"status":"completed",
                "action":{"type":"search","query":query}}})
    }

    fn events(envs: &[Envelope]) -> Vec<String> {
        envs.iter()
            .map(|e| {
                format!(
                    "{}:{}",
                    e.payload["hook_event_name"].as_str().unwrap_or(""),
                    e.payload["tool_name"].as_str().unwrap_or("")
                )
            })
            .collect()
    }

    #[test]
    fn a_tail_starts_at_the_end_and_reads_only_what_follows() {
        let dir = home();
        let p = rollout(dir.path());
        append(&p, &search_line("ws_old", "before turn-on"));
        let mut live = LiveTail::new(CodexLogs::new(Some(dir.path().to_path_buf())));
        let m = live.on_hook(
            ID,
            &hook("UserPromptSubmit", Some(&p), json!({"prompt":"hi"})),
            1,
        );
        assert!(m.before.is_empty(), "history is the backfill's");
        assert!(!m.drop_hook);
        assert!(live.poll_interval().is_some(), "mid-turn: polled");

        append(&p, &search_line("ws_1", "rust zstd"));
        // Half a line: held until its end comes.
        let half = search_line("ws_2", "second").to_string();
        let (a, b) = half.split_at(40);
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        write!(f, "{a}").unwrap();
        drop(f);
        let out = live.poll(2);
        assert_eq!(
            events(&out),
            ["PreToolUse:web_search", "PostToolUse:web_search"]
        );
        assert_eq!(out[0].payload["tool_input"]["query"], "rust zstd");
        assert_eq!(out[0].payload[LOG_KEY], true);
        assert_eq!(out[0].payload["session_id"], ID);
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        writeln!(f, "{b}").unwrap();
        drop(f);
        let out = live.poll(3);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].payload["tool_input"]["query"], "second");
        assert!(live.poll(4).is_empty(), "nothing new");

        // The turn ends: no more polling.
        let m = live.on_hook(ID, &hook("Stop", Some(&p), json!({})), 5);
        assert!(m.before.is_empty());
        assert!(live.poll_interval().is_none(), "idle: no polling");
    }

    #[test]
    fn a_chat_followed_when_turned_on_misses_nothing_before_its_next_hook() {
        let dir = home();
        let p = rollout(dir.path());
        let mut live = LiveTail::new(CodexLogs::new(Some(dir.path().to_path_buf())));
        live.follow(ID, Some(&p), 1);
        assert!(live.follows(ID));
        assert!(live.poll_interval().is_none(), "following is not polling");
        append(&p, &search_line("ws_1", "written before the next hook"));
        let m = live.on_hook(ID, &hook("PostToolUse", Some(&p), json!({})), 2);
        assert_eq!(
            events(&m.before),
            ["PreToolUse:web_search", "PostToolUse:web_search"]
        );
    }

    #[test]
    fn nothing_is_polled_without_a_turned_on_chat_mid_turn() {
        let dir = home();
        let mut live = LiveTail::new(CodexLogs::new(Some(dir.path().to_path_buf())));
        assert!(live.poll_interval().is_none());
        assert!(live.poll(1).is_empty());
        let p = rollout(dir.path());
        live.on_hook(ID, &hook("SessionStart", Some(&p), json!({})), 1);
        assert!(live.poll_interval().is_none(), "a session start is no turn");
        live.on_hook(ID, &hook("PreToolUse", Some(&p), json!({})), 2);
        assert!(live.poll_interval().is_some());
        // Quiet for long: polling stops until the next hook event.
        live.poll(2 + QUIET_MS);
        assert!(live.poll_interval().is_none());
        live.on_hook(ID, &hook("PostToolUse", Some(&p), json!({})), 3 + QUIET_MS);
        assert!(live.poll_interval().is_some());
        live.forget(ID);
        assert!(live.poll_interval().is_none());
        assert!(!live.follows(ID));
    }

    /// A chat whose hooks name no rollout is followed without one, asked for once (nothing is
    /// looked for here), and read once it is named; followed again later, the rollout named
    /// before is used.
    #[test]
    fn a_rollout_not_named_is_asked_for_once_and_remembered() {
        let dir = home();
        let p = rollout(dir.path());
        let mut live = LiveTail::new(CodexLogs::new(Some(dir.path().to_path_buf())));
        assert_eq!(live.home().as_deref(), Some(dir.path()));
        live.on_hook(
            ID,
            &hook("UserPromptSubmit", None, json!({"prompt":"x"})),
            1,
        );
        assert!(live.follows(ID));
        append(&p, &search_line("ws_0", "not followed yet"));
        assert!(live.poll(2).is_empty(), "no rollout looked for here");
        assert!(live.wants_rollout(ID));
        assert!(!live.wants_rollout(ID), "asked once");
        assert!(!live.wants_rollout("other"), "not followed");

        // Named (found elsewhere): read from its end on.
        live.follow(ID, Some(&p), 3);
        append(&p, &search_line("ws_1", "found"));
        assert_eq!(live.poll(4).len(), 2);

        // Let go and followed again by a hook without a path: the same rollout.
        live.forget(ID);
        live.on_hook(
            ID,
            &hook("UserPromptSubmit", None, json!({"prompt":"y"})),
            5,
        );
        assert!(!live.wants_rollout(ID));
        append(&p, &search_line("ws_2", "again"));
        assert_eq!(live.poll(6).len(), 2);
    }

    #[test]
    fn hook_and_log_tool_events_are_shown_once() {
        let dir = home();
        let p = rollout(dir.path());
        let mut live = LiveTail::new(CodexLogs::new(Some(dir.path().to_path_buf())));
        live.on_hook(
            ID,
            &hook("UserPromptSubmit", Some(&p), json!({"prompt":"x"})),
            1000,
        );

        // Same call id on both sides: the hook's PreToolUse first, the log's is dropped.
        let pre = hook(
            "PreToolUse",
            Some(&p),
            json!({"tool_name":"Bash","tool_use_id":"call_1","tool_input":{"command":"ls"}}),
        );
        assert!(!live.on_hook(ID, &pre, 1100).drop_hook);
        append(
            &p,
            &json!({"timestamp":"2026-12-17T10:00:06.000Z","type":"response_item",
            "payload":{"type":"function_call","name":"exec_command","call_id":"call_1",
                "arguments":"{\"cmd\":\"ls\"}"}}),
        );
        append(
            &p,
            &json!({"timestamp":"2026-12-17T10:00:06.000Z","type":"response_item",
            "payload":{"type":"function_call_output","call_id":"call_1",
                "output":"Process exited with code 0\nOutput:\na\n"}}),
        );
        let out = live.poll(1200);
        assert_eq!(
            events(&out),
            ["PostToolUse:exec_command"],
            "the log's end came first"
        );
        // The hook's own PostToolUse is then a repeat.
        let post = hook(
            "PostToolUse",
            Some(&p),
            json!({"tool_name":"Bash","tool_use_id":"call_1","tool_input":{"command":"ls"},
                "tool_response":"a"}),
        );
        assert!(live.on_hook(ID, &post, 1300).drop_hook);

        // Different ids for one shell command: paired by command and time, the log's renamed.
        let pre = hook(
            "PreToolUse",
            Some(&p),
            json!({"tool_name":"Bash","tool_use_id":"hook_9","tool_input":{"command":"cargo test"}}),
        );
        assert!(!live.on_hook(ID, &pre, 5000).drop_hook);
        append(
            &p,
            &json!({"timestamp":"2026-12-17T10:00:07.000Z","type":"response_item",
            "payload":{"type":"function_call","name":"exec_command","call_id":"call_9",
                "arguments":"{\"cmd\":\"cargo test\"}"}}),
        );
        append(
            &p,
            &json!({"timestamp":"2026-12-17T10:00:08.000Z","type":"response_item",
            "payload":{"type":"function_call_output","call_id":"call_9",
                "output":"Process exited with code 0\nOutput:\nok\n"}}),
        );
        let out = live.poll(5500);
        assert_eq!(events(&out), ["PostToolUse:exec_command"]);
        assert_eq!(out[0].payload["tool_use_id"], "hook_9");
        let post = hook(
            "PostToolUse",
            Some(&p),
            json!({"tool_name":"Bash","tool_use_id":"hook_9","tool_input":{"command":"cargo test"}}),
        );
        assert!(live.on_hook(ID, &post, 5600).drop_hook);

        // The same command again much later is a new call.
        append(
            &p,
            &json!({"timestamp":"2026-12-17T10:01:00.000Z","type":"response_item",
            "payload":{"type":"function_call","name":"exec_command","call_id":"call_10",
                "arguments":"{\"cmd\":\"cargo test\"}"}}),
        );
        assert_eq!(events(&live.poll(60_000)), ["PreToolUse:exec_command"]);
    }

    #[test]
    fn prompts_and_turn_ends_come_from_the_hooks_only() {
        let dir = home();
        let p = rollout(dir.path());
        let mut live = LiveTail::new(CodexLogs::new(Some(dir.path().to_path_buf())));
        live.on_hook(
            ID,
            &hook("UserPromptSubmit", Some(&p), json!({"prompt":"x"})),
            1,
        );
        for line in [
            json!({"timestamp":"2026-12-17T10:00:01.000Z","type":"event_msg",
                "payload":{"type":"user_message","message":"x"}}),
            json!({"timestamp":"2026-12-17T10:00:02.000Z","type":"event_msg",
                "payload":{"type":"agent_message","message":"All done."}}),
            json!({"timestamp":"2026-12-17T10:00:02.000Z","type":"event_msg",
                "payload":{"type":"token_count","info":{"total_token_usage":
                    {"input_tokens":100,"cached_input_tokens":40,"output_tokens":7}}}}),
            json!({"timestamp":"2026-12-17T10:00:03.000Z","type":"event_msg",
                "payload":{"type":"turn_complete","last_agent_message":"All done."}}),
        ] {
            append(&p, &line);
        }
        let m = live.on_hook(ID, &hook("Stop", Some(&p), json!({})), 2);
        assert_eq!(events(&m.before), ["MessageDisplay:", "GlassboxUsage:"]);
        assert_eq!(m.before[1].payload["input_tokens"], 60);
        assert_eq!(m.before[1].payload["cache_read_tokens"], 40);
        assert!(!m.drop_hook);
    }

    /// An aborted turn gets no `Stop` hook: the rollout's end goes on, marked interrupted, and
    /// ends the turn stopped.
    #[test]
    fn an_aborted_turns_end_comes_from_the_rollout() {
        let dir = home();
        let p = rollout(dir.path());
        let mut live = LiveTail::new(CodexLogs::new(Some(dir.path().to_path_buf())));
        live.on_hook(
            ID,
            &hook("UserPromptSubmit", Some(&p), json!({"prompt":"x"})),
            1,
        );
        append(
            &p,
            &json!({"timestamp":"2026-12-17T10:00:02.000Z","type":"event_msg",
                "payload":{"type":"turn_aborted","reason":"interrupted"}}),
        );
        let out = live.poll(2);
        assert_eq!(events(&out), ["Stop:"]);
        assert_eq!(out[0].payload[INTERRUPTED_KEY], true);
        assert_eq!(out[0].payload["session_id"], ID);
        let mut n = crate::normalize::Normalizer::new();
        let evs = n.normalize(&out[0]);
        assert!(evs.iter().any(|e| matches!(
            e.kind,
            crate::event::EventKind::TurnEnd {
                interrupted: true,
                ..
            }
        )));
    }

    fn usage_line(input: u64, output: u64) -> Value {
        json!({"timestamp":"2026-12-17T10:00:02.000Z","type":"event_msg",
            "payload":{"type":"token_count","info":{"total_token_usage":
                {"input_tokens":input,"cached_input_tokens":0,"output_tokens":output}}}})
    }

    fn usage_of(envs: &[Envelope]) -> Vec<(u64, u64)> {
        envs.iter()
            .filter(|e| e.payload["hook_event_name"] == USAGE_EVENT)
            .map(|e| {
                (
                    e.payload["input_tokens"].as_u64().unwrap_or(0),
                    e.payload["output_tokens"].as_u64().unwrap_or(0),
                )
            })
            .collect()
    }

    #[test]
    fn usage_after_turn_on_counts_only_what_was_used_since() {
        let dir = home();
        let p = rollout(dir.path());
        // History (the backfill's): 1000 tokens in, 10 out.
        append(&p, &usage_line(400, 4));
        append(
            &p,
            &json!({"timestamp":"2026-12-17T10:00:02.000Z","type":"token_usage_record",
                "payload":{"thread_token_usage":
                    {"input_tokens":1000,"cached_input_tokens":0,"output_tokens":10}}}),
        );
        let mut live = LiveTail::new(CodexLogs::new(Some(dir.path().to_path_buf())));
        live.follow(ID, Some(&p), 1);
        append(&p, &usage_line(1050, 12));
        let m = live.on_hook(ID, &hook("Stop", Some(&p), json!({})), 2);
        assert_eq!(usage_of(&m.before), [(50, 2)]);

        // A rollout named anew is counted from its own last total.
        let q = p.with_file_name(format!("rollout-2026-12-17T11-00-00-{ID}.jsonl"));
        std::fs::copy(&p, &q).unwrap();
        live.on_hook(ID, &hook("UserPromptSubmit", Some(&q), json!({})), 3);
        append(&q, &usage_line(1100, 20));
        assert_eq!(usage_of(&live.poll(4)), [(50, 8)]);
    }

    #[test]
    fn the_usage_baseline_is_found_beyond_the_scan_window() {
        let dir = home();
        let p = rollout(dir.path());
        append(&p, &usage_line(700, 7));
        // More than the window of lines without a total after it.
        let filler = json!({"timestamp":"2026-12-17T10:00:02.000Z","type":"event_msg",
            "payload":{"type":"agent_message","message":"x".repeat(64 * 1024)}});
        for _ in 0..20 {
            append(&p, &filler);
        }
        let mut live = LiveTail::new(CodexLogs::new(Some(dir.path().to_path_buf())));
        live.follow(ID, Some(&p), 1);
        append(&p, &usage_line(750, 9));
        let m = live.on_hook(ID, &hook("Stop", Some(&p), json!({})), 2);
        assert_eq!(usage_of(&m.before), [(50, 2)]);
    }

    #[test]
    fn a_tool_event_of_one_chat_is_never_merged_into_another_chats() {
        const OTHER: &str = "0199a213-81c0-7800-8aa1-bbab2a035a54";
        let dir = home();
        let pa = rollout(dir.path());
        let pb = pa.with_file_name(format!("rollout-2026-12-17T10-00-00-{OTHER}.jsonl"));
        let meta = std::fs::read_to_string(&pa).unwrap().replace(ID, OTHER);
        std::fs::write(&pb, meta).unwrap();
        let mut live = LiveTail::new(CodexLogs::new(Some(dir.path().to_path_buf())));
        let in_b = |event: &str, extra: Value| {
            let mut v = hook(event, Some(&pb), extra);
            v["session_id"] = json!(OTHER);
            v
        };
        live.on_hook(OTHER, &in_b("UserPromptSubmit", json!({})), 1000);
        live.on_hook(ID, &hook("UserPromptSubmit", Some(&pa), json!({})), 1000);
        // Chat B's rollout records "cargo test" first.
        append(
            &pb,
            &json!({"timestamp":"2026-12-17T10:00:06.000Z","type":"response_item",
            "payload":{"type":"function_call","name":"exec_command","call_id":"call_b",
                "arguments":"{\"cmd\":\"cargo test\"}"}}),
        );
        assert_eq!(events(&live.poll(1100)), ["PreToolUse:exec_command"]);
        // Chat A's own "cargo test" is its own call.
        let pre_a = hook(
            "PreToolUse",
            Some(&pa),
            json!({"tool_name":"Bash","tool_use_id":"call_a","tool_input":{"command":"cargo test"}}),
        );
        assert!(!live.on_hook(ID, &pre_a, 1200).drop_hook);
        // Chat B's hook repeats its logged call.
        let pre_b = in_b(
            "PreToolUse",
            json!({"tool_name":"Bash","tool_use_id":"call_b","tool_input":{"command":"cargo test"}}),
        );
        assert!(live.on_hook(OTHER, &pre_b, 1300).drop_hook);
    }

    /// A subagent rollout of the chat [`ID`] (thread `id`), in [`rollout`]'s day folder.
    fn child(dir: &Path, id: &str) -> PathBuf {
        child_of(dir, ID, id)
    }

    /// A subagent rollout of the chat `parent` (thread `id`), in [`rollout`]'s day folder.
    fn child_of(dir: &Path, parent: &str, id: &str) -> PathBuf {
        let day = dir.join("sessions/2026/12/17");
        std::fs::create_dir_all(&day).unwrap();
        let p = day.join(format!("rollout-2026-12-17T10-00-05-{id}.jsonl"));
        let meta = json!({"timestamp":"2026-12-17T10:00:05.000Z","type":"session_meta",
            "payload":{"id":id,"session_id":parent,"parent_thread_id":parent,"timestamp":"t",
            "cwd":"/w","originator":"o","cli_version":"1","model_provider":"openai",
            "agent_role":"worker",
            "source":{"subagent":{"thread_spawn":{"parent_thread_id":parent,"depth":1}}}}});
        std::fs::write(&p, format!("{meta}\n")).unwrap();
        p
    }

    /// The rollout of a top-level chat `id`, in [`rollout`]'s day folder.
    fn chat_rollout(dir: &Path, id: &str) -> PathBuf {
        let day = dir.join("sessions/2026/12/17");
        std::fs::create_dir_all(&day).unwrap();
        let p = day.join(format!("rollout-2026-12-17T10-00-00-{id}.jsonl"));
        let meta = json!({"timestamp":"2026-12-17T10:00:00.000Z","type":"session_meta",
            "payload":{"id":id,"session_id":id,"timestamp":"t","cwd":"/w",
            "originator":"codex_cli_rs","cli_version":"1","source":"cli","model_provider":"openai"}});
        std::fs::write(&p, format!("{meta}\n")).unwrap();
        p
    }

    /// Chats with more subagents than are followed: each chat follows at most
    /// [`codex::MAX_CHILD_ROLLOUTS`], all of them [`codex::MAX_LIVE_CHILDREN`] (the newest chat's
    /// kept), and every rollout followed keeps its converter while all are read, poll after poll.
    #[test]
    fn followed_rollouts_keep_their_converters() {
        let dir = home();
        let mut live = LiveTail::new(CodexLogs::new(None));
        let chats: Vec<String> = (0..3)
            .map(|n| format!("0199a213-81c0-7800-8aa1-{n:012x}"))
            .collect();
        for (n, chat) in chats.iter().enumerate() {
            let p = chat_rollout(dir.path(), chat);
            for k in 0..codex::MAX_CHILD_ROLLOUTS + 2 {
                child_of(
                    dir.path(),
                    chat,
                    &format!("0199a213-81c0-7800-9{n:03x}-{k:012x}"),
                );
            }
            live.follow(chat, Some(&p), n as u64 + 1);
        }
        let kids = |live: &LiveTail, chat: &str| live.tails[chat].children.len();
        assert_eq!(kids(&live, &chats[2]), codex::MAX_CHILD_ROLLOUTS);
        assert_eq!(live.child_count(), codex::MAX_LIVE_CHILDREN);
        assert!(
            chats
                .iter()
                .all(|c| kids(&live, c) <= codex::MAX_CHILD_ROLLOUTS)
        );
        let followed: Vec<PathBuf> = live
            .tails
            .values()
            .flat_map(|t| t.cursor.iter().chain(&t.children))
            .map(|c| c.path.clone())
            .collect();
        assert_eq!(followed.len(), chats.len() + codex::MAX_LIVE_CHILDREN);
        assert!(followed.len() <= codex::MAX_TAILED_ROLLOUTS);
        for t in live.tails.values_mut() {
            t.busy = true;
        }
        for round in 0..3u64 {
            for (i, p) in followed.iter().enumerate() {
                append(
                    p,
                    &call_line(&format!("c{round}-{i}"), &format!("ls {round} {i}")),
                );
            }
            let out = live.poll(10 + round);
            assert_eq!(out.len(), followed.len(), "round {round}");
            for p in &followed {
                assert!(live.logs.is_tailing(p), "{} started again", p.display());
            }
        }
    }

    fn call_line(id: &str, cmd: &str) -> Value {
        json!({"timestamp":"2026-12-17T10:00:06.000Z","type":"response_item",
            "payload":{"type":"function_call","name":"exec_command","call_id":id,
                "arguments":json!({"cmd": cmd}).to_string()}})
    }

    #[test]
    fn a_chats_subagents_are_followed_with_it() {
        const KID: &str = "0199a213-81c0-7800-8aa1-bbab2a035a99";
        const LATER: &str = "0199a213-81c0-7800-8aa1-bbab2a035aa0";
        let dir = home();
        let p = rollout(dir.path());
        // A subagent there before the chat is turned on: its history is the backfill's.
        let kid = child(dir.path(), KID);
        append(&kid, &call_line("old", "ls"));
        let mut live = LiveTail::new(CodexLogs::new(None));
        live.follow(ID, Some(&p), 1);
        live.on_hook(
            ID,
            &hook("UserPromptSubmit", Some(&p), json!({"prompt":"go"})),
            2,
        );
        append(&kid, &call_line("k1", "cargo check"));
        for line in [
            json!({"timestamp":"2026-12-17T10:00:07.000Z","type":"event_msg",
                "payload":{"type":"user_message","message":"the task"}}),
            json!({"timestamp":"2026-12-17T10:00:07.000Z","type":"event_msg",
                "payload":{"type":"agent_message","message":"checked"}}),
            json!({"timestamp":"2026-12-17T10:00:08.000Z","type":"event_msg",
                "payload":{"type":"turn_complete"}}),
        ] {
            append(&kid, &line);
        }
        let out = live.poll(3);
        assert_eq!(
            events(&out),
            ["PreToolUse:exec_command", "SubagentStop:"],
            "its calls and its turn end, never its task or text"
        );
        for e in &out {
            assert_eq!(e.payload["session_id"], ID);
            assert_eq!(e.payload["agent_id"], KID);
            assert_eq!(e.payload["agent_type"], "worker");
        }
        // The hook's own SubagentStop for it is a repeat.
        let stop = hook("SubagentStop", Some(&p), json!({"agent_id": KID}));
        assert!(live.on_hook(ID, &stop, 4).drop_hook);

        // A subagent that starts later is found when a hook names it, and read from its start.
        let later = child(dir.path(), LATER);
        append(&later, &call_line("l1", "cargo test"));
        let start = hook("SubagentStart", Some(&p), json!({"agent_id": LATER}));
        let m = live.on_hook(ID, &start, 5);
        assert!(!m.drop_hook);
        assert_eq!(events(&m.before), ["PreToolUse:exec_command"]);
        assert_eq!(m.before[0].payload["agent_id"], LATER);
        assert_eq!(m.before[0].payload["tool_use_id"], "l1");
        // And by the look a turn makes now and then.
        const THIRD: &str = "0199a213-81c0-7800-8aa1-bbab2a035aa1";
        let third = child(dir.path(), THIRD);
        append(&third, &call_line("t1", "ls -la"));
        assert!(live.poll(6).is_empty(), "not looked for yet");
        let out = live.poll(6 + CHILD_SCAN_MS);
        assert_eq!(events(&out), ["PreToolUse:exec_command"]);
        assert_eq!(out[0].payload["agent_id"], THIRD);
        live.forget(ID);
        assert!(!live.follows(ID));
    }

    #[test]
    fn only_codex_hook_payloads_are_hooks() {
        assert!(is_codex_hook(&json!({"glassbox_provider":"codex"})));
        assert!(!is_codex_hook(&json!({})));
        assert!(!is_codex_hook(
            &json!({"glassbox_provider":"codex","glassbox_log":true})
        ));
        assert!(!is_codex_hook(
            &json!({"glassbox_provider":"codex","glassbox_replay":true})
        ));
    }
}
