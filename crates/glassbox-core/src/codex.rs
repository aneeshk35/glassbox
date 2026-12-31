//! Codex's session logs ("rollouts") as the hook-shaped payloads GlassBox already reads:
//! [`CodexLogs`], the [`LogAdapter`] for Codex (CLI and desktop app, both under `$CODEX_HOME`).
//!
//! # Where the logs are
//!
//! `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<local time>-<thread id>.jsonl`, rewritten as
//! `.jsonl.zst` once older than a week (read here with a pure-Rust streaming zstd decoder), and
//! `$CODEX_HOME/archived_sessions/`. A reverted thread's file is named
//! `rollout-<time>-<thread id>_<rollout id>.jsonl`; its session id is the thread id. A chat's
//! name, when the user gave it one, is the last `thread_name` for its id in
//! `$CODEX_HOME/session_index.jsonl` ([`session_title`]); else its first prompt is its title.
//! [`CodexLogs::discover`] and [`CodexLogs::find`] read file names and metadata only.
//!
//! # Lines
//!
//! Each line is `{"timestamp", "type", "payload"}`. A line converts into payloads stamped with its
//! own time, all with `glassbox_provider: "codex"` (and `glassbox_backend` when the chat's
//! `model_provider` is not OpenAI: `deepseek` is "DeepSeek", another name title-cased):
//!
//! * `session_meta`: the chat's id, folder and backend, and a `SessionStart`. A subagent's
//!   rollout (its `session_id` names another, root thread) is attributed to that root session,
//!   with `agent_id` set to its own thread id; its prompt (the task its parent gave) and its
//!   messages are not the chat's, as for Claude Code's subagents, and the end of each of its
//!   turns is a `SubagentStop`. Lines a subagent's rollout inherited from its parent (an
//!   `ordinal` below its `subagent_history_start_ordinal`) are skipped.
//! * `turn_context`: the model and folder of the turn (nothing shown).
//! * prompts (`event_msg` `user_message`, `item_completed` `UserMessage`): `UserPromptSubmit`;
//!   `$glassbox on|off` commands are left out.
//! * assistant text (`response_item` `message` of role `assistant`, `event_msg`
//!   `agent_message`, `item_completed` `AgentMessage`): one final `MessageDisplay` batch per
//!   message, the same text once per turn. Reasoning (encrypted) is never shown.
//! * tool calls (`function_call`, `custom_tool_call` such as `apply_patch`, `local_shell_call`)
//!   and their outputs (`function_call_output`, `custom_tool_call_output`): `PreToolUse` and
//!   `PostToolUse` (`PostToolUseFailure` for a shell command that exited non-zero, or a patch or
//!   MCP call that failed), keyed by `call_id`. The completed-item forms (`item_completed`
//!   `CommandExecution`, `FileChange`, `McpToolCall`, and the legacy `patch_apply_end` and
//!   `mcp_tool_call_end`) fill in a call the raw items did not show, never repeat one. A shell
//!   call's input gets `command` (Codex's `cmd`, or its argument list joined), as the normaliser
//!   reads it.
//! * hosted web search (`response_item` `web_search_call`, `event_msg` `web_search_end`,
//!   `item_completed` `WebSearch` and `Extension` `web.search`): a finished `web_search` call per
//!   query, `open_page` and `find_in_page` calls for page reads (the research trail's search and
//!   fetch steps), each once per call id (and per action within a turn when there is no id).
//! * `turn_complete`, `turn_aborted`: `Stop` with the turn's last message (an aborted turn's
//!   marked [`crate::normalize::INTERRUPTED_KEY`]).
//! * token counts (`token_count`, `token_usage_record`): [`crate::normalize::USAGE_EVENT`]
//!   payloads of the tokens used since the last one, without a cost (Codex reports none).
//! * every other line or type: nothing.
//!
//! [`CodexLogs::convert_line`] makes live payloads (marked [`crate::watch::LOG_KEY`], for a tail
//! of a turned-on chat's log); [`CodexLogs::backfill`] makes history (marked `glassbox_replay`).
//!
//! A plain rollout longer than twice [`transcript::BACKFILL_TAIL_BYTES`] is backfilled from its
//! end, as [`transcript::backfill`] reads a long transcript: its first line (who the chat is),
//! then its last [`transcript::BACKFILL_TAIL_BYTES`] (four times more while those leave too few
//! older events out), the token total before the tail taken as already counted; its first prompt
//! comes from its first [`transcript::BACKFILL_HEAD_BYTES`], and its subagents' payloads older
//! than the tail are left out. The tail and first prompt are remembered for the next backfill of
//! the same rollout (a chat whose shard is rebuilt). A compressed rollout is read whole.
//!
//! # Subagents
//!
//! A thread a chat spawns (`spawn_agent`) writes a rollout of its own, in the day folder of when
//! it started: its `session_meta` names the chat's thread as `session_id` (the root) and
//! `parent_thread_id`, and its `source` says `subagent`. [`child_rollouts`] finds a chat's: the
//! rollouts started (their UUIDv7 id's time) and changed since the chat started, whose first line
//! says so, at most [`MAX_CHILD_HEADERS`] first lines read and [`MAX_CHILD_ROLLOUTS`] found (the
//! most recently changed). [`CodexLogs::backfill`] merges them into the chat's history by time,
//! each read one line ahead (lines capped by [`transcript::subagent_line_cap`]), so a subagent's
//! calls show where they happened, as subagent activity; [`crate::codex_live::LiveTail`] follows
//! them live.
//!
//! # Recent chats
//!
//! [`recent_chats`] lists the chats of the last days found under `sessions` (archived chats are
//! left out), newest first, from file metadata, each rollout's first line (its folder and
//! backend; subagents' are left out, and name their chat, looked at next) and the names in
//! `session_index.jsonl`: never a prompt or a message.
//!
//! # Bounds
//!
//! One line at most [`MAX_LINE_BYTES`] (longer ones are skipped whole), at most
//! [`MAX_OPEN_CALLS`] calls waiting for their output (inputs over [`MAX_KEPT_INPUT_BYTES`] kept as
//! nothing), fixed-size sets of the ids already shown, and at most [`MAX_TAILED_ROLLOUTS`]
//! rollouts converted line by line at once.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::{Map, Value, json};

use crate::apply_patch;
use crate::logs::{LogAdapter, MAX_DISCOVER_ENTRIES, MAX_TAILED_LOGS, SessionLog};
use crate::normalize::{INTERRUPTED_KEY, USAGE_EVENT};
use crate::pictures;
use crate::protocol::{Envelope, Source, WIRE_VERSION};
use crate::provider::{BACKEND_KEY, PROVIDER_KEY, Provider, ToolKind};
use crate::transcript::{self, Backfill};
use crate::watch::LOG_KEY;

/// Longest rollout line read; a longer one is skipped.
pub const MAX_LINE_BYTES: usize = transcript::MAX_BACKFILL_LINE_BYTES;

/// Most calls kept waiting for their output per log (the oldest are forgotten).
pub const MAX_OPEN_CALLS: usize = 512;

/// Largest call input kept for its `PostToolUse`; a larger one is sent as nothing.
pub const MAX_KEPT_INPUT_BYTES: usize = 1024 * 1024;

/// Largest tool output carried in one payload.
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Largest tool input carried in one payload.
pub const MAX_INPUT_BYTES: usize = transcript::MAX_BACKFILL_PAYLOAD_BYTES;

/// Ids remembered per log to show each call, search and message once.
const MAX_SEEN_IDS: usize = 4096;

/// Most queries of one search action shown.
const MAX_QUERIES: usize = 8;

/// Largest `session_index.jsonl` tail read for titles.
pub const MAX_INDEX_BYTES: u64 = 4 * 1024 * 1024;

/// Longest title kept, in characters.
const MAX_TITLE_CHARS: usize = 200;

/// Longest text (prompt, message) carried, in bytes.
const MAX_TEXT_BYTES: usize = 256 * 1024;

/// How deep [`CodexLogs::discover`] looks under `sessions/` and `archived_sessions/`.
const MAX_DEPTH: usize = 4;

/// Most subagent rollouts merged into a chat's history (and followed live per chat).
pub const MAX_CHILD_ROLLOUTS: usize = 16;

/// Most subagent rollouts followed live, all followed chats together.
pub const MAX_LIVE_CHILDREN: usize = 2 * MAX_CHILD_ROLLOUTS;

/// Most rollouts [`CodexLogs`] converts line by line at once: room for every rollout
/// [`crate::codex_live::LiveTail`] follows (its chats' and their subagents'), so none of those is
/// forgotten and started again while it is read.
pub const MAX_TAILED_ROLLOUTS: usize = MAX_TAILED_LOGS + MAX_LIVE_CHILDREN;

/// Most rollout first lines [`child_rollouts`] reads per look.
pub const MAX_CHILD_HEADERS: usize = 64;

/// Most rollout first lines [`recent_chats`] reads (subagents' included).
pub const MAX_RECENT_HEADERS: usize = 256;

/// The session (thread) id a rollout file's name gives: `rollout-<time>-<id>.jsonl[.zst]`, or
/// `rollout-<time>-<id>_<rollout id>.jsonl[.zst]` for a reverted thread. `None` for any other
/// name.
pub fn session_id_of(file_name: &str) -> Option<&str> {
    let name = file_name.strip_suffix(".zst").unwrap_or(file_name);
    let core = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    // `YYYY-MM-DDThh-mm-ss-`
    let ids = core.get(20..)?;
    if core.as_bytes().get(19) != Some(&b'-') || core.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    let id = ids.split_once('_').map_or(ids, |(t, _)| t);
    is_uuid(id).then_some(id)
}

/// `8-4-4-4-12` hex digits.
fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// The backend name a rollout's `model_provider` stands for: none for OpenAI's own (or none
/// given), "DeepSeek" for `deepseek`, any other name title-cased.
pub fn backend_of(model_provider: Option<&str>) -> Option<String> {
    let p = model_provider.map(str::trim).filter(|p| !p.is_empty())?;
    if p.eq_ignore_ascii_case("openai") {
        return None;
    }
    if p.eq_ignore_ascii_case("deepseek") {
        return Some("DeepSeek".to_string());
    }
    let mut out = String::with_capacity(p.len());
    let mut start = true;
    for c in p.chars() {
        if start && c.is_alphanumeric() {
            out.extend(c.to_uppercase());
            start = false;
        } else {
            out.push(c);
            start = !c.is_alphanumeric();
        }
    }
    Some(out).filter(|b| b.len() <= crate::provider::MAX_BACKEND_BYTES)
}

/// The backend of the chat whose rollout is at `path`, from its first line (`session_meta`):
/// `Some(None)` for OpenAI's own, `None` when that line cannot be read (no rollout yet).
pub fn rollout_backend(path: &Path) -> Option<Option<String>> {
    let r = open_rollout(path).ok()?;
    let mut buf = Vec::new();
    let total = read_line_capped(&mut BufReader::new(r), MAX_LINE_BYTES, &mut buf).ok()??;
    if total > buf.len() as u64 {
        return None;
    }
    let line = buf.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&buf);
    let v: Value = serde_json::from_slice(line).ok()?;
    if v.get("type").and_then(Value::as_str) != Some("session_meta") {
        return None;
    }
    let provider = v
        .get("payload")
        .and_then(|p| p.get("model_provider"))
        .and_then(Value::as_str);
    Some(backend_of(provider))
}

/// The name the user gave the chat `session_id`: the last `thread_name` for it in
/// `<home>/session_index.jsonl` (its last [`MAX_INDEX_BYTES`] only).
pub fn session_title(home: &Path, session_id: &str) -> Option<String> {
    session_titles(home, &[session_id]).remove(session_id)
}

/// The names the user gave the chats `ids`, as [`session_title`] reads them, in one pass.
pub fn session_titles(home: &Path, ids: &[&str]) -> HashMap<String, String> {
    let mut titles = HashMap::new();
    if ids.is_empty() {
        return titles;
    }
    let Ok(mut f) = File::open(home.join("session_index.jsonl")) else {
        return titles;
    };
    let Ok(len) = f.metadata().map(|m| m.len()) else {
        return titles;
    };
    if len > MAX_INDEX_BYTES
        && io::Seek::seek(&mut f, io::SeekFrom::Start(len - MAX_INDEX_BYTES)).is_err()
    {
        return titles;
    }
    for line in BufReader::new(f.take(MAX_INDEX_BYTES)).split(b'\n') {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let Some(id) = v
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| ids.contains(id))
            && let Some(name) = v
                .get("thread_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty())
        {
            let name = crate::redact::redact_title(name);
            titles.insert(id.to_string(), name.chars().take(MAX_TITLE_CHARS).collect());
        }
    }
    titles
}

/// What a rollout's first line (`session_meta`) says of its chat.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RolloutHeader {
    /// The thread's id.
    pub id: String,
    /// The root thread it belongs to, when another (`session_id`).
    pub root: Option<String>,
    /// The thread that spawned it (`parent_thread_id`).
    pub parent: Option<String>,
    /// A subagent's rollout.
    pub subagent: bool,
    /// Its working directory.
    pub cwd: Option<String>,
    /// Its model backend ([`backend_of`]).
    pub backend: Option<String>,
}

/// The header of the rollout at `path` (its first line only); `None` when that line is not a
/// whole `session_meta` (no rollout, or one still being written).
pub fn read_header(path: &Path) -> Option<RolloutHeader> {
    let r = open_rollout(path).ok()?;
    let mut buf = Vec::new();
    let total = read_line_capped(&mut BufReader::new(r), MAX_LINE_BYTES, &mut buf).ok()??;
    if total > buf.len() as u64 {
        return None;
    }
    let line = buf.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&buf);
    let v: Value = serde_json::from_slice(line).ok()?;
    if v.get("type").and_then(Value::as_str) != Some("session_meta") {
        return None;
    }
    let p = v.get("payload")?.as_object()?;
    let id = str_of(p, "id")?.to_string();
    Some(RolloutHeader {
        root: str_of(p, "session_id")
            .filter(|r| *r != id)
            .map(str::to_string),
        parent: str_of(p, "parent_thread_id").map(str::to_string),
        subagent: is_subagent(p),
        cwd: str_of(p, "cwd").map(str::to_string),
        backend: backend_of(str_of(p, "model_provider")),
        id,
    })
}

/// The time (Unix ms) a UUIDv7 was made at: its first 48 bits. `None` for another kind of id.
pub fn uuid_v7_ms(id: &str) -> Option<u64> {
    if !is_uuid(id) || id.as_bytes().get(14) != Some(&b'7') {
        return None;
    }
    let hex: String = id[..13].chars().filter(|c| *c != '-').collect();
    u64::from_str_radix(&hex, 16).ok()
}

/// The subagent rollouts of the chat whose rollout is `parent` (see the module docs): those not
/// in `checked`, which gets every rollout whose first line was read. At most
/// [`MAX_CHILD_ROLLOUTS`], the most recently changed first. `recent_only` looks in the newest
/// day folders alone (a look while the chat runs).
pub fn child_rollouts(
    parent: &Path,
    checked: &mut HashSet<PathBuf>,
    recent_only: bool,
) -> Vec<PathBuf> {
    let Some(home) = home_of(parent) else {
        return Vec::new();
    };
    let Some(id) = parent
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(session_id_of)
        .map(str::to_string)
    else {
        return Vec::new();
    };
    let since = uuid_v7_ms(&id).unwrap_or(0);
    let mut candidates: Vec<SessionLog> = Vec::new();
    let mut take = |log: SessionLog| {
        if log.session_id != id
            && log.path != parent
            && log.modified_ms >= since
            && uuid_v7_ms(&log.session_id).is_none_or(|t| t >= since)
            && !checked.contains(&log.path)
        {
            candidates.push(log);
        }
    };
    if recent_only {
        walk_recent(&home.join("sessions"), 0, &mut take);
    } else {
        walk_home(&home, &mut take);
    }
    candidates.sort_by(|a, b| {
        b.modified_ms
            .cmp(&a.modified_ms)
            .then_with(|| a.path.cmp(&b.path))
    });
    if checked.len() > 16 * MAX_CHILD_HEADERS {
        checked.clear();
    }
    let mut found: Vec<(PathBuf, RolloutHeader)> = Vec::new();
    let mut others: Vec<(PathBuf, RolloutHeader)> = Vec::new();
    for c in candidates.into_iter().take(MAX_CHILD_HEADERS) {
        // A first line not yet whole is looked at again next time.
        let Some(h) = read_header(&c.path) else {
            continue;
        };
        checked.insert(c.path.clone());
        if h.subagent && (h.root.as_deref() == Some(&id) || h.parent.as_deref() == Some(&id)) {
            found.push((c.path, h));
        } else if h.subagent {
            others.push((c.path, h));
        }
    }
    // Grandchildren whose rollout names only their parent.
    loop {
        let before = found.len();
        others.retain(|(p, h)| {
            let child = h
                .parent
                .as_deref()
                .is_some_and(|pa| found.iter().any(|(_, f)| f.id == pa));
            if child {
                found.push((p.clone(), h.clone()));
            }
            !child
        });
        if found.len() == before {
            break;
        }
    }
    found.truncate(MAX_CHILD_ROLLOUTS);
    found.into_iter().map(|(p, _)| p).collect()
}

/// A Codex chat found on disk ([`recent_chats`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskChat {
    /// Its id (the thread's).
    pub session_id: String,
    /// Its rollout.
    pub path: PathBuf,
    /// When its rollout last changed (Unix ms).
    pub modified_ms: u64,
    /// Its working directory.
    pub cwd: Option<String>,
    /// The name the user gave it (`session_index.jsonl`).
    pub title: Option<String>,
    /// Its model backend ([`backend_of`]).
    pub backend: Option<String>,
}

/// The Codex chats under `home` whose rollout changed in the `max_age_ms` before `now_ms`, most
/// recent first, at most `max` (see the module docs): archived chats and subagents' rollouts are
/// left out (a subagent's chat is looked at next), and at most [`MAX_RECENT_HEADERS`] first lines
/// are read.
pub fn recent_chats(home: &Path, now_ms: u64, max: usize, max_age_ms: u64) -> Vec<DiskChat> {
    let since = now_ms.saturating_sub(max_age_ms);
    let mut logs: Vec<SessionLog> = Vec::new();
    // `sessions` alone: a chat archived in Codex is no recent chat.
    walk_dir(&home.join("sessions"), 0, &mut 0, &mut |log| {
        if log.modified_ms >= since {
            logs.push(log);
        }
    });
    logs.sort_by(|a, b| {
        b.modified_ms
            .cmp(&a.modified_ms)
            .then_with(|| a.path.cmp(&b.path))
    });
    // The most recent rollout of a thread stands for it.
    let mut ids: HashSet<String> = HashSet::new();
    logs.retain(|l| ids.insert(l.session_id.clone()));
    let index: HashMap<&str, usize> = logs
        .iter()
        .enumerate()
        .map(|(i, l)| (l.session_id.as_str(), i))
        .collect();
    let mut done = vec![false; logs.len()];
    let mut out: Vec<DiskChat> = Vec::new();
    let (mut next, mut cursor, mut read) = (None::<usize>, 0usize, 0usize);
    while out.len() < max && read < MAX_RECENT_HEADERS {
        let i = match next.take() {
            Some(i) => i,
            None => {
                while done.get(cursor).copied() == Some(true) {
                    cursor += 1;
                }
                if cursor >= logs.len() {
                    break;
                }
                cursor
            }
        };
        done[i] = true;
        read += 1;
        let log = &logs[i];
        let Some(h) = read_header(&log.path) else {
            continue;
        };
        if h.subagent {
            // Its chat, if it changed in the window too, is read next: the subagents of a busy
            // chat are as recent as it, and would otherwise use up the reads.
            next = h
                .root
                .as_deref()
                .or(h.parent.as_deref())
                .and_then(|r| index.get(r).copied())
                .filter(|j| !done[*j]);
            continue;
        }
        out.push(DiskChat {
            session_id: log.session_id.clone(),
            path: log.path.clone(),
            modified_ms: log.modified_ms,
            cwd: h.cwd,
            title: None,
            backend: h.backend,
        });
    }
    out.sort_by(|a, b| {
        b.modified_ms
            .cmp(&a.modified_ms)
            .then_with(|| a.path.cmp(&b.path))
    });
    let wanted: Vec<&str> = out.iter().map(|c| c.session_id.as_str()).collect();
    let mut titles = session_titles(home, &wanted);
    for c in &mut out {
        c.title = titles.remove(&c.session_id);
    }
    out
}

/// The Codex home a rollout at `log` belongs to: the folder holding its `sessions` (or
/// `archived_sessions`) folder.
pub fn home_of(log: &Path) -> Option<PathBuf> {
    log.ancestors()
        .find(|a| {
            a.file_name()
                .is_some_and(|n| n == "sessions" || n == "archived_sessions")
        })
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}

/// Opens a rollout for reading, decompressing a `.zst` one as it is read.
pub fn open_rollout(path: &Path) -> io::Result<Box<dyn Read + Send>> {
    let f = File::open(path)?;
    if path.extension().is_some_and(|e| e == "zst") {
        let dec =
            ruzstd::decoding::StreamingDecoder::new(BufReader::new(f)).map_err(io::Error::other)?;
        Ok(Box::new(ZstReader { dec: Some(dec) }))
    } else {
        Ok(Box::new(f))
    }
}

/// A zstd stream of one or more frames.
struct ZstReader<R: Read> {
    dec: Option<ruzstd::decoding::StreamingDecoder<R, ruzstd::decoding::FrameDecoder>>,
}

impl<R: Read> Read for ZstReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let Some(dec) = self.dec.as_mut() else {
                return Ok(0);
            };
            let n = dec.read(buf)?;
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
            // The frame ended: another may follow.
            let Some(dec) = self.dec.take() else {
                return Ok(0);
            };
            match ruzstd::decoding::StreamingDecoder::new(dec.into_inner()) {
                Ok(next) => self.dec = Some(next),
                Err(_) => return Ok(0),
            }
        }
    }
}

/// Reads one line (without its `\n`) into `buf`, keeping at most `cap` bytes and discarding the
/// rest. Returns the line's full length, or `None` at the end.
pub fn read_line_capped<R: BufRead>(
    r: &mut R,
    cap: usize,
    buf: &mut Vec<u8>,
) -> io::Result<Option<u64>> {
    buf.clear();
    let mut total = 0u64;
    let mut any = false;
    loop {
        let chunk = match r.fill_buf() {
            Ok(c) => c,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok(any.then_some(total));
        }
        any = true;
        let (part, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (&chunk[..i], Some(i + 1)),
            None => (chunk, None),
        };
        let room = cap.saturating_sub(buf.len());
        buf.extend_from_slice(&part[..part.len().min(room)]);
        total = total.saturating_add(part.len() as u64);
        let used = done.unwrap_or(chunk.len());
        r.consume(used);
        if done.is_some() {
            return Ok(Some(total));
        }
    }
}

/// Codex's rollouts under `home` (normally `$CODEX_HOME`). See the module docs.
pub struct CodexLogs {
    home: Option<PathBuf>,
    /// Logs being converted line by line, most recently used last.
    tails: VecDeque<(PathBuf, Converter)>,
}

impl CodexLogs {
    /// Reads the rollouts under `home` (`None`: none are found).
    pub fn new(home: Option<PathBuf>) -> Self {
        Self {
            home,
            tails: VecDeque::new(),
        }
    }

    /// The rollouts of the Codex home GlassBox finds (`$CODEX_HOME` or `~/.codex`).
    pub fn from_env() -> Self {
        Self::new(crate::paths::codex_home())
    }

    /// The Codex home read.
    pub fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    /// The rollout of the chat `session_id`: the most recently changed file named for it
    /// (metadata only).
    pub fn find(&self, session_id: &str) -> Option<PathBuf> {
        let mut best: Option<SessionLog> = None;
        self.walk(&mut |log| {
            if log.session_id == session_id
                && best
                    .as_ref()
                    .is_none_or(|b| log.modified_ms > b.modified_ms)
            {
                best = Some(log);
            }
        });
        best.map(|b| b.path)
    }

    /// Calls `f` for every rollout found (at most [`MAX_DISCOVER_ENTRIES`] entries looked at).
    fn walk(&self, f: &mut dyn FnMut(SessionLog)) {
        if let Some(home) = &self.home {
            walk_home(home, f);
        }
    }

    /// Starts converting `log` from its end rather than its start (see [`Self::start_at`]).
    pub fn start_at_end(&mut self, log: &Path) {
        let end = std::fs::metadata(log).map_or(0, |m| m.len());
        self.start_at(log, end);
    }

    /// Starts converting `log` from byte `offset` (a line start) rather than its start: reads
    /// its first line (the chat's `session_meta`: who it is, its folder and backend), and takes
    /// the token total its lines before `offset` last reported as already counted (they are the
    /// backfill's), so the next total is reported as what was used since.
    pub fn start_at(&mut self, log: &Path, offset: u64) {
        let mut out = Vec::new();
        self.finish(log, &mut out);
        let Ok(r) = open_rollout(log) else { return };
        let mut buf = Vec::new();
        if let Ok(Some(total)) = read_line_capped(&mut BufReader::new(r), MAX_LINE_BYTES, &mut buf)
            && total <= buf.len() as u64
        {
            self.convert_line(log, &buf, &mut out);
        }
        if !is_zst(log) {
            let counted = last_usage_total(log, offset).unwrap_or(UNKNOWN_USAGE);
            self.tail(log).usage = counted;
        }
    }

    /// Whether `log` is being converted line by line (it was started and not forgotten since).
    pub fn is_tailing(&self, log: &Path) -> bool {
        self.tails.iter().any(|(p, _)| p == log)
    }

    /// The converter of `log`, created (and the least recently used forgotten) if needed.
    fn tail(&mut self, log: &Path) -> &mut Converter {
        if let Some(i) = self.tails.iter().position(|(p, _)| p == log) {
            if let Some(t) = self.tails.remove(i) {
                self.tails.push_back(t);
            }
        } else {
            while self.tails.len() >= MAX_TAILED_ROLLOUTS {
                self.tails.pop_front();
            }
            self.tails
                .push_back((log.to_path_buf(), Converter::new(log, Mode::Live)));
        }
        let last = self.tails.len() - 1;
        &mut self.tails[last].1
    }
}

/// [`last_usage_total`] reads the rollout backwards in pieces of this many bytes.
const USAGE_SCAN_BYTES: u64 = 1024 * 1024;
/// Most bytes [`last_usage_total`] reads back from where a tail starts. It runs on the ingest
/// thread, which every shown chat waits on: past this it gives up rather than read a huge
/// rollout whole.
const MAX_USAGE_SCAN_BYTES: u64 = 64 * USAGE_SCAN_BYTES;
/// The token total taken as already counted when [`last_usage_total`] gave up: every total is
/// below it, so the next one the chat reports is only taken as where counting starts (see
/// `Converter::usage`), never reported as used since the start of the chat.
const UNKNOWN_USAGE: (u64, u64, u64) = (u64::MAX, u64::MAX, u64::MAX);

/// The cumulative token total (input, cached input, output) the complete lines of the plain
/// rollout `path` before byte `upto` last reported; zeros when none did (or the file cannot be
/// read). Reads backwards from `upto` and stops at the newest such line, so it costs what lies
/// after it; `None` when none was found in the last [`MAX_USAGE_SCAN_BYTES`] (the rest is not
/// read).
fn last_usage_total(path: &Path, upto: u64) -> Option<(u64, u64, u64)> {
    newest_line(path, upto, usage_total_of).map(|t| t.unwrap_or((0, 0, 0)))
}

/// The model the complete lines of the plain rollout `path` before byte `upto` last named (a
/// `turn_context` or `token_usage_record`), read as [`last_usage_total`] reads.
fn last_model(path: &Path, upto: u64) -> Option<String> {
    newest_line(path, upto, model_of).flatten()
}

/// The model a `turn_context` or `token_usage_record` line names.
fn model_of(line: &[u8]) -> Option<String> {
    let has = |needle: &[u8]| line.windows(needle.len()).any(|w| w == needle);
    if !has(b"turn_context") && !has(b"token_usage_record") {
        return None;
    }
    let v: Value = serde_json::from_slice(line).ok()?;
    match v.get("type").and_then(Value::as_str)? {
        "turn_context" | "token_usage_record" => {}
        _ => return None,
    }
    let m = v.get("payload")?.get("model")?.as_str()?;
    Some(m.to_string())
}

/// What `find` makes of the newest complete line of the plain rollout `path` before byte `upto`
/// it makes something of (lines over [`MAX_LINE_BYTES`] are passed over); `Some(None)` when no
/// line did (or the file cannot be read). Reads backwards from `upto` in pieces of
/// [`USAGE_SCAN_BYTES`] and stops at that line; `None` when none was found in the last
/// [`MAX_USAGE_SCAN_BYTES`] (the rest is not read).
fn newest_line<T>(
    path: &Path,
    upto: u64,
    mut find: impl FnMut(&[u8]) -> Option<T>,
) -> Option<Option<T>> {
    let Ok(mut f) = File::open(path) else {
        return Some(None);
    };
    let max_line = MAX_LINE_BYTES as u64;
    // The start of the line that begins at `pos` and runs to a `\n` already read (`ended`); its
    // bytes are dropped (`long`) once it is longer than a line read.
    let mut carry: Vec<u8> = Vec::new();
    let (mut ended, mut long) = (false, false);
    let mut pos = upto;
    let mut chunk = Vec::new();
    while pos > 0 {
        if upto - pos >= MAX_USAGE_SCAN_BYTES {
            return None;
        }
        let start = pos.saturating_sub(USAGE_SCAN_BYTES);
        chunk.clear();
        if io::Seek::seek(&mut f, io::SeekFrom::Start(start)).is_err()
            || (&mut f).take(pos - start).read_to_end(&mut chunk).is_err()
            || chunk.len() as u64 != pos - start
        {
            return Some(None);
        }
        pos = start;
        let Some(first_nl) = chunk.iter().position(|b| *b == b'\n') else {
            // The whole piece is inside one line.
            if !long && (chunk.len() + carry.len()) as u64 <= max_line {
                chunk.extend_from_slice(&carry);
                std::mem::swap(&mut carry, &mut chunk);
            } else {
                carry.clear();
                long = true;
            }
            continue;
        };
        let last_nl = chunk.iter().rposition(|b| *b == b'\n').unwrap_or(first_nl);
        // The line after the piece's last `\n`: complete only if it ends at a `\n` read before.
        let after = &chunk[last_nl + 1..];
        if ended && !long && (after.len() + carry.len()) as u64 <= max_line {
            let mut line = after.to_vec();
            line.extend_from_slice(&carry);
            if let Some(t) = find(&line) {
                return Some(Some(t));
            }
        }
        // The lines whole inside the piece, newest first.
        if let Some(t) = chunk
            .get(first_nl + 1..last_nl)
            .unwrap_or_default()
            .rsplit(|b| *b == b'\n')
            .filter(|l| l.len() as u64 <= max_line)
            .find_map(&mut find)
        {
            return Some(Some(t));
        }
        carry.clear();
        long = first_nl as u64 > max_line;
        if !long {
            carry.extend_from_slice(&chunk[..first_nl]);
        }
        ended = true;
    }
    // The first line of the file.
    if ended
        && !long
        && let Some(t) = find(&carry)
    {
        return Some(Some(t));
    }
    Some(None)
}

/// The cumulative token total a rollout line reports (a `token_count` event or a
/// `token_usage_record`), if it is one.
fn usage_total_of(line: &[u8]) -> Option<(u64, u64, u64)> {
    let has = |needle: &[u8]| line.windows(needle.len()).any(|w| w == needle);
    if !has(b"token_count") && !has(b"token_usage_record") {
        return None;
    }
    let v: Value = serde_json::from_slice(line).ok()?;
    let p = v.get("payload")?;
    let total = match v.get("type").and_then(Value::as_str)? {
        "event_msg" if p.get("type").and_then(Value::as_str) == Some("token_count") => {
            p.get("info")?.get("total_token_usage")?
        }
        "token_usage_record" => p.get("thread_token_usage")?,
        _ => return None,
    };
    token_totals(total.as_object()?)
}

/// Input, cached input and output tokens of a cumulative `TokenUsage`.
fn token_totals(t: &Map<String, Value>) -> Option<(u64, u64, u64)> {
    let n = |k: &str| t.get(k).and_then(Value::as_u64).unwrap_or(0);
    Some((
        n("input_tokens"),
        n("cached_input_tokens"),
        n("output_tokens"),
    ))
}

/// Calls `f` for every rollout under `home`'s `sessions` and `archived_sessions` (at most
/// [`MAX_DISCOVER_ENTRIES`] entries looked at).
fn walk_home(home: &Path, f: &mut dyn FnMut(SessionLog)) {
    let mut seen = 0usize;
    for sub in ["sessions", "archived_sessions"] {
        walk_dir(&home.join(sub), 0, &mut seen, f);
    }
}

/// Folders [`walk_recent`] goes into at each level (year, month, day): the newest names.
const RECENT_FOLDERS: usize = 2;

/// Calls `f` for the rollouts of the newest day folders under `sessions` (`YYYY/MM/DD`): at each
/// level only the [`RECENT_FOLDERS`] newest names are gone into.
fn walk_recent(dir: &Path, depth: usize, f: &mut dyn FnMut(SessionLog)) {
    if depth > 3 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dirs: Vec<std::fs::DirEntry> = Vec::new();
    for e in rd.flatten().take(MAX_DISCOVER_ENTRIES) {
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            if depth < 3 {
                dirs.push(e);
            }
        } else if let Some(log) = rollout_entry(&e) {
            f(log);
        }
    }
    dirs.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
    for d in dirs.into_iter().take(RECENT_FOLDERS) {
        walk_recent(&d.path(), depth + 1, f);
    }
}

/// The rollout a directory entry is, from its name and metadata.
fn rollout_entry(e: &std::fs::DirEntry) -> Option<SessionLog> {
    let name = e.file_name();
    let id = name.to_str().and_then(session_id_of)?;
    let meta = e.metadata().ok().filter(std::fs::Metadata::is_file)?;
    let modified_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    Some(SessionLog {
        provider: Provider::Codex,
        session_id: id.to_string(),
        path: e.path(),
        len: meta.len(),
        modified_ms,
    })
}

/// Walks `dir` (newest names first) to [`MAX_DEPTH`], calling `f` for each rollout.
fn walk_dir(dir: &Path, depth: usize, seen: &mut usize, f: &mut dyn FnMut(SessionLog)) {
    if depth > MAX_DEPTH || *seen > MAX_DISCOVER_ENTRIES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<std::fs::DirEntry> = Vec::new();
    for e in rd.flatten() {
        *seen += 1;
        if *seen > MAX_DISCOVER_ENTRIES {
            break;
        }
        entries.push(e);
    }
    entries.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
    for e in entries {
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            walk_dir(&e.path(), depth + 1, seen, f);
            continue;
        }
        if let Some(log) = rollout_entry(&e) {
            f(log);
        }
    }
}

impl LogAdapter for CodexLogs {
    fn provider(&self) -> Provider {
        Provider::Codex
    }

    fn discover(&self, max: usize) -> Vec<SessionLog> {
        let mut found = Vec::new();
        self.walk(&mut |log| found.push(log));
        found.sort_by(|a, b| {
            b.modified_ms
                .cmp(&a.modified_ms)
                .then_with(|| a.path.cmp(&b.path))
        });
        found.truncate(max);
        found
    }

    fn convert_line(&mut self, log: &Path, line: &[u8], out: &mut Vec<Envelope>) {
        let mut line = line.strip_suffix(b"\n").unwrap_or(line);
        line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.len() > MAX_LINE_BYTES {
            return;
        }
        self.tail(log).line(line, out);
    }

    fn finish(&mut self, log: &Path, _out: &mut Vec<Envelope>) {
        self.tails.retain(|(p, _)| p != log);
    }

    fn backfill(&self, log: &Path, max_events: usize) -> io::Result<Backfill> {
        backfill_rollout(log, max_events, transcript::BACKFILL_TAIL_BYTES)
    }
}

/// [`CodexLogs::backfill`] with the first tail `window` bytes long: a plain rollout longer than
/// twice it is converted from its end, as [`transcript::backfill`] reads a long transcript (see
/// the module docs).
fn backfill_rollout(log: &Path, max_events: usize, window: u64) -> io::Result<Backfill> {
    // A compressed rollout cannot be read from its end: it is read whole.
    let len = if is_zst(log) {
        0
    } else {
        std::fs::metadata(log)?.len()
    };
    // Its subagents' rollouts, merged in by time (see the module docs).
    let children = child_rollouts(log, &mut HashSet::new(), false);
    // Read from its end before (a shard rebuilt): the tail that was enough then, and the head.
    let cached = if len > window.saturating_mul(2) {
        transcript::cached_head(log, len)
    } else {
        None
    };
    let mut window = window.max(cached.as_ref().map_or(1, |c| c.window)).max(1);
    let mut bf = loop {
        // Skipping less than a window is not worth the second read of the head.
        let start = if len > window.saturating_mul(2) {
            len - window
        } else {
            0
        };
        let (mut bf, capped) = backfill_rollout_from(log, &children, max_events, start)?;
        if start == 0 {
            break bf;
        }
        if bf.dropped >= transcript::BACKFILL_TAIL_MARGIN.min(max_events)
            || (capped && bf.dropped > 0)
        {
            // The tail's first prompt is not the chat's.
            let head = cached.unwrap_or_else(|| transcript::HeadInfo {
                first_prompt: rollout_first_prompt(log, start),
                ..Default::default()
            });
            bf.first_prompt.clone_from(&head.first_prompt);
            bf.stats.first_prompt.clone_from(&head.first_prompt);
            transcript::remember_head(log, len, transcript::HeadInfo { window, ..head });
            break bf;
        }
        window = window.saturating_mul(4);
    };
    bf.title = bf
        .session_id
        .as_deref()
        .and_then(|s| home_of(log).and_then(|h| session_title(&h, s)));
    bf.stats.title.clone_from(&bf.title);
    Ok(bf)
}

/// Whether `path` is a compressed (`.zst`) rollout.
fn is_zst(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "zst")
}

/// [`CodexLogs::backfill`] of the rollout `log` (and its subagents' `children`) from byte
/// `offset` on; also whether the byte cap left events out. Read from the middle, the subagents'
/// payloads older than the first the rollout's tail makes are left out.
fn backfill_rollout_from(
    log: &Path,
    children: &[PathBuf],
    max_events: usize,
    offset: u64,
) -> io::Result<(Backfill, bool)> {
    let mut main = if offset > 0 {
        Stream::open_tail(log, MAX_LINE_BYTES, offset)?
    } else {
        Stream::open(log, MAX_LINE_BYTES)?
    };
    let cap = transcript::subagent_line_cap(MAX_LINE_BYTES, children.len());
    let mut kids: Vec<Stream> = children
        .iter()
        .filter_map(|p| Stream::open(p, cap).ok())
        .collect();
    let mut kept: VecDeque<(Envelope, usize)> = VecDeque::new();
    let mut bytes = 0usize;
    let mut dropped = 0usize;
    let mut capped = false;
    let mut stats = transcript::ReplayStats {
        subagent_files: kids.len() as u64,
        ..Default::default()
    };
    let mut floor: Option<u64> = (offset == 0).then_some(0);
    loop {
        main.fill(&mut stats);
        let floor = *floor
            .get_or_insert_with(|| main.pending.front().map_or(main.conv.last_ts, |e| e.ts_ms));
        for k in &mut kids {
            k.fill(&mut transcript::ReplayStats::default());
            // What the subagent did before the part of the chat read is not read either.
            while k.pending.front().is_some_and(|e| e.ts_ms < floor) {
                k.pending.pop_front();
                k.fill(&mut transcript::ReplayStats::default());
            }
        }
        // The earliest next payload; the chat's own first at the same time.
        let mut next: Option<(u64, usize)> = main.pending.front().map(|e| (e.ts_ms, 0));
        for (i, k) in kids.iter().enumerate() {
            if let Some(e) = k.pending.front()
                && next.is_none_or(|(ts, _)| e.ts_ms < ts)
            {
                next = Some((e.ts_ms, i + 1));
            }
        }
        let Some((_, from)) = next else { break };
        let stream = if from == 0 {
            &mut main
        } else {
            &mut kids[from - 1]
        };
        let Some(env) = stream.pending.pop_front() else {
            break;
        };
        let size = env.payload.to_string().len();
        kept.push_back((env, size));
        bytes = bytes.saturating_add(size);
        while kept.len() > max_events || (bytes > transcript::MAX_BACKFILL_BYTES && kept.len() > 1)
        {
            capped |= kept.len() <= max_events;
            if let Some((_, n)) = kept.pop_front() {
                bytes = bytes.saturating_sub(n);
                dropped += 1;
            }
        }
    }
    let mut conv = main.conv;
    stats.malformed = conv.malformed;
    stats.first_prompt.clone_from(&conv.first_prompt);
    let mut bf = Backfill::from_envelopes(kept.into_iter().map(|(e, _)| e).collect(), dropped);
    bf.first_prompt = conv.first_prompt.take();
    bf.cwd = conv.cwd.take();
    bf.session_id = conv.session.take();
    bf.stats = stats;
    Ok((bf, capped))
}

/// The first prompt of the rollout `log`, from its first [`transcript::BACKFILL_HEAD_BYTES`]
/// (at most `upto`).
fn rollout_first_prompt(log: &Path, upto: u64) -> Option<String> {
    let file = File::open(log).ok()?;
    let mut reader = BufReader::with_capacity(
        64 * 1024,
        file.take(upto.min(transcript::BACKFILL_HEAD_BYTES)),
    );
    let mut conv = Converter::new(log, Mode::History);
    let (mut buf, mut sink) = (Vec::new(), Vec::new());
    while conv.first_prompt.is_none() {
        match read_line_capped(&mut reader, MAX_LINE_BYTES, &mut buf) {
            Ok(Some(total)) if total <= buf.len() as u64 => {
                conv.line(&buf, &mut sink);
                sink.clear();
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }
    conv.first_prompt
}

/// One rollout read line by line for [`CodexLogs::backfill`], its payloads of the last line read
/// waiting to be merged.
struct Stream {
    reader: BufReader<Box<dyn Read + Send>>,
    conv: Converter,
    /// Longest line read whole.
    cap: usize,
    buf: Vec<u8>,
    pending: VecDeque<Envelope>,
    done: bool,
}

impl Stream {
    fn open(path: &Path, cap: usize) -> io::Result<Stream> {
        Ok(Stream {
            reader: BufReader::with_capacity(64 * 1024, open_rollout(path)?),
            conv: Converter::new(path, Mode::History),
            cap,
            buf: Vec::new(),
            pending: VecDeque::new(),
            done: false,
        })
    }

    /// [`Self::open`] of the plain rollout `path` from the first line that starts at or after
    /// byte `offset` (above 0). Its first line (`session_meta`: who the chat is, its folder and
    /// backend) is converted first, its payloads dropped (they are older than the tail), and the
    /// token total the lines before `offset` last reported is taken as counted, as a live tail
    /// does ([`CodexLogs::start_at`]), and so is the model the lines before it last named.
    fn open_tail(path: &Path, cap: usize, offset: u64) -> io::Result<Stream> {
        let mut f = File::open(path)?;
        let mut conv = Converter::new(path, Mode::History);
        let mut buf = Vec::new();
        if let Some(total) =
            read_line_capped(&mut BufReader::new(&mut f), MAX_LINE_BYTES, &mut buf)?
            && total <= buf.len() as u64
        {
            conv.line(&buf, &mut Vec::new());
        }
        // From the byte before: a line that starts exactly at `offset` is kept.
        io::Seek::seek(&mut f, io::SeekFrom::Start(offset.saturating_sub(1)))?;
        let mut reader: BufReader<Box<dyn Read + Send>> =
            BufReader::with_capacity(64 * 1024, Box::new(f));
        read_line_capped(&mut reader, 0, &mut buf)?;
        conv.usage = last_usage_total(path, offset).unwrap_or(UNKNOWN_USAGE);
        conv.model = last_model(path, offset);
        Ok(Stream {
            reader,
            conv,
            cap,
            buf: Vec::new(),
            pending: VecDeque::new(),
            done: false,
        })
    }

    /// Reads lines until one makes payloads, or the end.
    fn fill(&mut self, stats: &mut transcript::ReplayStats) {
        let mut out = Vec::new();
        while self.pending.is_empty() && !self.done {
            match read_line_capped(&mut self.reader, self.cap, &mut self.buf) {
                Ok(None) => self.done = true,
                Ok(Some(total)) => {
                    stats.lines += 1;
                    if total > self.buf.len() as u64 {
                        stats.oversized += 1;
                        continue;
                    }
                    self.conv.line(&self.buf, &mut out);
                    self.pending.extend(out.drain(..));
                }
                Err(e) => {
                    stats.read_error = Some(e.to_string());
                    self.done = true;
                }
            }
            if self.buf.capacity() > 1024 * 1024 {
                self.buf = Vec::new();
            }
        }
    }
}

/// What a converter's payloads are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// A live tail ([`LOG_KEY`]).
    Live,
    /// History (`glassbox_replay`).
    History,
}

/// A bounded set of recent keys (the oldest forgotten first).
#[derive(Default)]
struct Recent {
    set: HashSet<u64>,
    order: VecDeque<u64>,
}

impl Recent {
    fn contains(&self, key: &str) -> bool {
        self.set.contains(&hash_str(key))
    }

    /// Adds `key`; false when it was there.
    fn insert(&mut self, key: &str) -> bool {
        let h = hash_str(key);
        if !self.set.insert(h) {
            return false;
        }
        self.order.push_back(h);
        while self.order.len() > MAX_SEEN_IDS {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }

    fn clear(&mut self) {
        self.set.clear();
        self.order.clear();
    }
}

fn hash_str(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// A call shown started and waiting for its output.
struct OpenCall {
    id: String,
    tool: String,
    input: Value,
    /// For a shell call: its command (to pair a completed item named differently).
    command: Option<String>,
}

/// One rollout's conversion state (see the module docs).
struct Converter {
    mode: Mode,
    path: String,
    /// The session the payloads name (the root thread for a subagent's rollout).
    session: Option<String>,
    /// This rollout's own thread id, when it is a subagent's.
    agent: Option<String>,
    agent_type: Option<String>,
    /// A subagent's lines before this ordinal are its parent's (inherited context).
    skip_before: Option<u64>,
    cwd: Option<String>,
    model: Option<String>,
    backend: Option<String>,
    meta_seen: bool,
    turn_open: bool,
    last_text: Option<String>,
    last_ts: u64,
    open: VecDeque<OpenCall>,
    /// `pre:<id>` / `post:<id>` / `ws:<id>` of calls and searches shown.
    shown: Recent,
    /// Texts and actions shown in the current turn.
    turn_seen: Recent,
    /// Token totals already reported: input, cached input, output.
    usage: (u64, u64, u64),
    first_prompt: Option<String>,
    malformed: u64,
    next_id: u64,
}

impl Converter {
    fn new(path: &Path, mode: Mode) -> Self {
        Self {
            mode,
            path: path.to_string_lossy().into_owned(),
            session: None,
            agent: None,
            agent_type: None,
            skip_before: None,
            cwd: None,
            model: None,
            backend: None,
            meta_seen: false,
            turn_open: false,
            last_text: None,
            last_ts: 0,
            open: VecDeque::new(),
            shown: Recent::default(),
            turn_seen: Recent::default(),
            usage: (0, 0, 0),
            first_prompt: None,
            malformed: 0,
            next_id: 0,
        }
    }

    fn line(&mut self, line: &[u8], out: &mut Vec<Envelope>) {
        let line = line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line);
        if line.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        let Ok(Value::Object(mut v)) = serde_json::from_slice::<Value>(line) else {
            self.malformed += 1;
            return;
        };
        if let Some(ts) = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(transcript::parse_rfc3339_ms)
        {
            self.last_ts = ts;
        }
        let Some(Value::Object(p)) = v.remove("payload") else {
            return;
        };
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
        if kind != "session_meta"
            && let (Some(start), Some(ordinal)) =
                (self.skip_before, v.get("ordinal").and_then(Value::as_u64))
            && ordinal < start
        {
            return;
        }
        match kind {
            "session_meta" => self.meta(&p, out),
            "turn_context" => {
                if let Some(m) = str_of(&p, "model") {
                    self.model = Some(m.to_string());
                }
                if let Some(c) = str_of(&p, "cwd") {
                    self.cwd = Some(c.to_string());
                }
            }
            "response_item" => self.response_item(p, out),
            "event_msg" => self.event_msg(p, out),
            "token_usage_record" => {
                if let Some(m) = str_of(&p, "model") {
                    self.model = Some(m.to_string());
                }
                self.usage(p.get("thread_token_usage"), out);
            }
            _ => {}
        }
    }

    // --------------------------------------------------------------------------------------
    // Lines
    // --------------------------------------------------------------------------------------

    fn meta(&mut self, p: &Map<String, Value>, out: &mut Vec<Envelope>) {
        let id = str_of(p, "id");
        if self.meta_seen {
            // A later meta line (a fork copies its parent's): only the folder may move.
            if id.is_some()
                && id == self.agent.as_deref().or(self.session.as_deref())
                && let Some(c) = str_of(p, "cwd")
            {
                self.cwd = Some(c.to_string());
            }
            return;
        }
        let Some(id) = id else { return };
        self.meta_seen = true;
        let root = str_of(p, "session_id")
            .filter(|r| *r != id)
            .or_else(|| str_of(p, "parent_thread_id"));
        let subagent = root.is_some() && is_subagent(p);
        if let (true, Some(root)) = (subagent, root) {
            self.session = Some(root.to_string());
            self.agent = Some(id.to_string());
            self.agent_type = str_of(p, "agent_role")
                .or_else(|| str_of(p, "agent_nickname"))
                .map(str::to_string);
            self.skip_before = p
                .get("subagent_history_start_ordinal")
                .and_then(Value::as_u64);
        } else {
            self.session = Some(id.to_string());
        }
        self.cwd = str_of(p, "cwd").map(str::to_string);
        self.backend = backend_of(str_of(p, "model_provider"));
        if self.agent.is_none() {
            let mut extra = Map::new();
            extra.insert("source".into(), json!("startup"));
            self.emit("SessionStart", extra, out);
        } else {
            let mut extra = Map::new();
            if let Some(t) = &self.agent_type {
                extra.insert("agent_type".into(), json!(t));
            }
            self.emit("SubagentStart", extra, out);
        }
    }

    fn response_item(&mut self, mut p: Map<String, Value>, out: &mut Vec<Envelope>) {
        let kind = str_of(&p, "type").unwrap_or("").to_string();
        match kind.as_str() {
            "message" => {
                if str_of(&p, "role") == Some("assistant")
                    && let Some(text) = p.get("content").and_then(content_text)
                {
                    self.message(&text, out);
                }
            }
            "function_call" => {
                let Some(id) = str_of(&p, "call_id").map(str::to_string) else {
                    return;
                };
                let name = str_of(&p, "name").unwrap_or("unknown");
                let tool = tool_name(name, str_of(&p, "namespace"));
                let args = str_of(&p, "arguments").unwrap_or("");
                let input = match serde_json::from_str::<Value>(args) {
                    Ok(v @ Value::Object(_)) => v,
                    Ok(other) if tool == apply_patch::TOOL => other,
                    _ if tool == apply_patch::TOOL => Value::String(args.to_string()),
                    _ => json!({ "arguments": args }),
                };
                self.open_call(&id, &tool, shell_input(&tool, input), out);
            }
            "custom_tool_call" => {
                let Some(id) = str_of(&p, "call_id").map(str::to_string) else {
                    return;
                };
                let name = str_of(&p, "name").unwrap_or("unknown");
                let tool = tool_name(name, str_of(&p, "namespace"));
                let input = match p.remove("input") {
                    Some(Value::String(s)) if tool == apply_patch::TOOL => Value::String(s),
                    Some(Value::String(s)) => json!({ "input": s }),
                    Some(other) => other,
                    None => Value::Null,
                };
                self.open_call(&id, &tool, input, out);
            }
            "local_shell_call" => {
                let Some(id) = str_of(&p, "call_id")
                    .or_else(|| str_of(&p, "id"))
                    .map(str::to_string)
                else {
                    return;
                };
                let exec = p.get("action").and_then(Value::as_object);
                let command = exec
                    .and_then(|a| a.get("command"))
                    .map(command_string)
                    .unwrap_or_default();
                let mut input = json!({ "command": command });
                if let Some(wd) = exec.and_then(|a| str_of(a, "working_directory")) {
                    input["workdir"] = json!(wd);
                }
                self.open_call(&id, "local_shell_call", input, out);
            }
            "function_call_output" | "custom_tool_call_output" => {
                let Some(id) = str_of(&p, "call_id").map(str::to_string) else {
                    return;
                };
                let output = p.remove("output").unwrap_or(Value::Null);
                self.output(&id, &output, out);
            }
            "web_search_call" => {
                let id = str_of(&p, "id").map(str::to_string);
                let action = p.remove("action").unwrap_or(Value::Null);
                self.search(id.as_deref(), &action, None, None, out);
            }
            _ => {}
        }
    }

    fn event_msg(&mut self, mut p: Map<String, Value>, out: &mut Vec<Envelope>) {
        let kind = str_of(&p, "type").unwrap_or("").to_string();
        match kind.as_str() {
            "turn_started" | "task_started" => self.start_turn(),
            "user_message" => {
                if let Some(m) = str_of(&p, "message").map(str::to_string) {
                    self.prompt(&m, out);
                }
            }
            "agent_message" => {
                if let Some(m) = str_of(&p, "message").map(str::to_string) {
                    self.message(&m, out);
                }
            }
            "turn_complete" | "task_complete" => {
                let last = str_of(&p, "last_agent_message").map(str::to_string);
                self.stop(last, false, out);
            }
            "turn_aborted" => self.stop(None, true, out),
            "token_count" => {
                let total = p.get("info").and_then(|i| i.get("total_token_usage"));
                self.usage(total, out);
            }
            "web_search_end" => {
                let id = str_of(&p, "call_id").map(str::to_string);
                let query = str_of(&p, "query").map(str::to_string);
                let action = p.remove("action").unwrap_or(Value::Null);
                let results = p.remove("results");
                self.search(
                    id.as_deref(),
                    &action,
                    query.as_deref(),
                    results.as_ref(),
                    out,
                );
            }
            "patch_apply_end" => {
                let Some(id) = str_of(&p, "call_id").map(str::to_string) else {
                    return;
                };
                let ok = p.get("success").and_then(Value::as_bool).unwrap_or(true);
                let changes = p.get("changes").and_then(Value::as_object);
                let input = changes.map_or(Value::Null, |c| json!(apply_patch::from_changes(c)));
                let stdout = str_of(&p, "stdout").unwrap_or("").to_string();
                let stderr = str_of(&p, "stderr").unwrap_or("").to_string();
                self.completed(&id, apply_patch::TOOL, input, None, out);
                if ok {
                    self.end(&id, Ok(Value::String(stdout)), out);
                } else {
                    self.end(
                        &id,
                        Err(if stderr.is_empty() { stdout } else { stderr }),
                        out,
                    );
                }
            }
            "mcp_tool_call_end" => {
                let Some(id) = str_of(&p, "call_id").map(str::to_string) else {
                    return;
                };
                let inv = p.remove("invocation").unwrap_or(Value::Null);
                let server = inv.get("server").and_then(Value::as_str).unwrap_or("mcp");
                let tool = inv.get("tool").and_then(Value::as_str).unwrap_or("tool");
                let name = format!("mcp__{server}__{tool}");
                let args = inv.get("arguments").cloned().unwrap_or(Value::Null);
                self.completed(&id, &name, args, None, out);
                let result = match p.remove("result") {
                    Some(Value::Object(mut r)) if r.contains_key("Err") => {
                        Err(r.remove("Err").map(|e| value_text(&e)).unwrap_or_default())
                    }
                    Some(Value::Object(mut r)) if r.contains_key("Ok") => {
                        Ok(r.remove("Ok").unwrap_or(Value::Null))
                    }
                    Some(other) => Ok(other),
                    None => Ok(Value::Null),
                };
                self.end(&id, result, out);
            }
            "item_completed" => {
                if let Some(Value::Object(item)) = p.remove("item") {
                    self.item(item, out);
                }
            }
            _ => {}
        }
    }

    /// An `item_completed` item (paginated history, and a few kinds in legacy history).
    fn item(&mut self, mut it: Map<String, Value>, out: &mut Vec<Envelope>) {
        let kind = str_of(&it, "type").unwrap_or("").to_string();
        let id = str_of(&it, "id").map(str::to_string);
        match kind.as_str() {
            "UserMessage" => {
                if let Some(text) = it.get("content").and_then(content_text) {
                    self.prompt(&text, out);
                }
            }
            "AgentMessage" => {
                if let Some(text) = it.get("content").and_then(content_text) {
                    self.message(&text, out);
                }
            }
            "CommandExecution" => {
                let Some(id) = id else { return };
                let command = it.get("command").map(command_string).unwrap_or_default();
                let mut input = json!({ "command": command });
                if let Some(c) = str_of(&it, "cwd") {
                    input["workdir"] = json!(c);
                }
                let id = self.completed(&id, "exec_command", input, Some(&command), out);
                let output = str_of(&it, "aggregated_output").unwrap_or("").to_string();
                let code = it.get("exit_code").and_then(Value::as_i64);
                let failed = matches!(str_of(&it, "status"), Some("failed" | "declined"));
                self.end(&id, shell_result(output, code, failed), out);
            }
            "FileChange" => {
                let Some(id) = id else { return };
                let changes = it.get("changes").and_then(Value::as_object);
                let input = changes.map_or(Value::Null, |c| json!(apply_patch::from_changes(c)));
                self.completed(&id, apply_patch::TOOL, input, None, out);
                let stdout = str_of(&it, "stdout").unwrap_or("").to_string();
                match str_of(&it, "status") {
                    Some("failed" | "declined") => {
                        let stderr = str_of(&it, "stderr").unwrap_or("");
                        let e = if stderr.is_empty() {
                            "patch not applied".to_string()
                        } else {
                            stderr.to_string()
                        };
                        self.end(&id, Err(e), out);
                    }
                    _ => self.end(&id, Ok(Value::String(stdout)), out),
                }
            }
            "McpToolCall" => {
                let Some(id) = id else { return };
                let server = str_of(&it, "server").unwrap_or("mcp");
                let tool = str_of(&it, "tool").unwrap_or("tool");
                let name = format!("mcp__{server}__{tool}");
                let args = it.remove("arguments").unwrap_or(Value::Null);
                self.completed(&id, &name, args, None, out);
                let failed = str_of(&it, "status") == Some("failed") || it.contains_key("error");
                if failed {
                    let e = it.get("error").map(value_text).unwrap_or_default();
                    self.end(
                        &id,
                        Err(if e.is_empty() { "failed".into() } else { e }),
                        out,
                    );
                } else {
                    let r = it.remove("result").unwrap_or(Value::Null);
                    self.end(&id, Ok(r), out);
                }
            }
            "WebSearch" => {
                let query = str_of(&it, "query").map(str::to_string);
                let action = it.remove("action").unwrap_or(Value::Null);
                let results = it.remove("results");
                self.search(
                    id.as_deref(),
                    &action,
                    query.as_deref(),
                    results.as_ref(),
                    out,
                );
            }
            "Extension" => {
                if str_of(&it, "kind") != Some("web.search") {
                    return;
                }
                let query = str_of(&it, "query").map(str::to_string);
                let action = it.remove("action").unwrap_or(Value::Null);
                let results = it.remove("results");
                self.search(
                    id.as_deref(),
                    &action,
                    query.as_deref(),
                    results.as_ref(),
                    out,
                );
            }
            _ => {}
        }
    }

    // --------------------------------------------------------------------------------------
    // Building blocks
    // --------------------------------------------------------------------------------------

    fn start_turn(&mut self) {
        self.turn_open = true;
        self.last_text = None;
        self.turn_seen.clear();
    }

    fn prompt(&mut self, text: &str, out: &mut Vec<Envelope>) {
        let t = text.trim();
        if t.is_empty() || crate::chat_cmd::parse_codex(t).is_some() {
            return;
        }
        if !self.turn_seen.insert(&format!("u:{t}")) {
            return;
        }
        if !self.turn_open {
            self.start_turn();
            self.turn_seen.insert(&format!("u:{t}"));
        }
        if self.agent.is_some() {
            // The task its parent gave: not a prompt of the chat.
            return;
        }
        if self.first_prompt.is_none() {
            self.first_prompt = Some(
                crate::redact::redact_title(t)
                    .chars()
                    .take(MAX_TITLE_CHARS)
                    .collect(),
            );
        }
        let mut extra = Map::new();
        extra.insert("prompt".into(), json!(clip(t, MAX_TEXT_BYTES)));
        self.emit("UserPromptSubmit", extra, out);
    }

    fn message(&mut self, text: &str, out: &mut Vec<Envelope>) {
        let t = text.trim();
        if t.is_empty() || !self.turn_seen.insert(&format!("a:{t}")) {
            return;
        }
        let text = clip(t, MAX_TEXT_BYTES);
        self.last_text = Some(text.clone());
        if self.agent.is_some() {
            // A subagent's text is not the chat's (its last message ends its turn).
            return;
        }
        self.next_id += 1;
        let mut extra = Map::new();
        extra.insert("delta".into(), json!(text));
        extra.insert("final".into(), json!(true));
        extra.insert(
            "message_id".into(),
            json!(format!("codex-msg-{}", self.next_id)),
        );
        self.emit("MessageDisplay", extra, out);
    }

    fn stop(&mut self, last: Option<String>, aborted: bool, out: &mut Vec<Envelope>) {
        let text = last
            .map(|l| clip(l.trim(), MAX_TEXT_BYTES))
            .filter(|l| !l.is_empty())
            .or_else(|| self.last_text.take());
        let mut extra = Map::new();
        extra.insert("stop_hook_active".into(), json!(false));
        if aborted {
            extra.insert(INTERRUPTED_KEY.into(), json!(true));
        }
        if let Some(t) = text {
            extra.insert("last_assistant_message".into(), json!(t));
        }
        if self.agent.is_some() {
            self.emit("SubagentStop", extra, out);
        } else {
            self.emit("Stop", extra, out);
        }
        self.turn_open = false;
        self.last_text = None;
        self.turn_seen.clear();
    }

    /// Shows a call started, once per id.
    fn open_call(&mut self, id: &str, tool: &str, input: Value, out: &mut Vec<Envelope>) {
        if !self.shown.insert(&format!("pre:{id}")) {
            return;
        }
        let command = (ToolKind::of(tool) == ToolKind::Shell)
            .then(|| {
                input
                    .get("command")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .flatten();
        let mut extra = Map::new();
        extra.insert("tool_name".into(), json!(tool));
        extra.insert("tool_input".into(), fit(&input, MAX_INPUT_BYTES));
        extra.insert("tool_use_id".into(), json!(id));
        self.emit("PreToolUse", extra, out);
        let kept = if json_len(&input) <= MAX_KEPT_INPUT_BYTES {
            input
        } else {
            Value::Null
        };
        while self.open.len() >= MAX_OPEN_CALLS {
            self.open.pop_front();
        }
        self.open.push_back(OpenCall {
            id: id.to_string(),
            tool: tool.to_string(),
            input: kept,
            command,
        });
    }

    /// A completed item for call `id` (`tool` with `input`): shows the call started if no raw
    /// item did. A shell command whose id the raw items did not use is paired by its command with
    /// a call still open. Returns the id the call is shown under.
    fn completed(
        &mut self,
        id: &str,
        tool: &str,
        input: Value,
        command: Option<&str>,
        out: &mut Vec<Envelope>,
    ) -> String {
        if self.shown.contains(&format!("pre:{id}")) {
            return id.to_string();
        }
        if let Some(cmd) = command.filter(|c| !c.is_empty())
            && let Some(c) = self.open.iter().find(|c| c.command.as_deref() == Some(cmd))
        {
            return c.id.clone();
        }
        self.open_call(id, tool, input, out);
        id.to_string()
    }

    /// A raw output item for call `id`.
    fn output(&mut self, id: &str, output: &Value, out: &mut Vec<Envelope>) {
        let tool = self.open.iter().find(|c| c.id == id).map(|c| &c.tool);
        if tool.is_some_and(|t| pictures::is_blender_tool(t))
            && !pictures::from_result(output).is_empty()
        {
            // Its pictures would not survive as text.
            self.end(id, Ok(output.clone()), out);
            return;
        }
        let shell = tool.is_some_and(|t| ToolKind::of(t) == ToolKind::Shell);
        let text = output_text(output);
        let result = if shell {
            shell_output(&text)
        } else if output.get("success").and_then(Value::as_bool) == Some(false) {
            Err(text)
        } else {
            Ok(Value::String(text))
        };
        self.end(id, result, out);
    }

    /// Shows call `id` ended, once: `Ok(response)` or `Err(error)`. A call never shown started is
    /// skipped.
    fn end(&mut self, id: &str, result: Result<Value, String>, out: &mut Vec<Envelope>) {
        let Some(i) = self.open.iter().position(|c| c.id == id) else {
            return;
        };
        if !self.shown.insert(&format!("post:{id}")) {
            return;
        }
        let Some(call) = self.open.remove(i) else {
            return;
        };
        let mut extra = Map::new();
        extra.insert("tool_name".into(), json!(call.tool));
        extra.insert("tool_input".into(), fit(&call.input, MAX_INPUT_BYTES));
        extra.insert("tool_use_id".into(), json!(id));
        let event = match result {
            Ok(mut r) => {
                // Blender's pictures are whole or nothing: only the rest is cut to size.
                let shots = if pictures::is_blender_tool(&call.tool) {
                    pictures::take_items(&mut r)
                } else {
                    Vec::new()
                };
                let mut r = fit(&r, MAX_OUTPUT_BYTES);
                pictures::put_back(&mut r, shots);
                extra.insert("tool_response".into(), r);
                "PostToolUse"
            }
            Err(e) => {
                extra.insert("error".into(), json!(clip(&e, MAX_OUTPUT_BYTES)));
                "PostToolUseFailure"
            }
        };
        self.emit(event, extra, out);
    }

    /// A hosted web search action (see the module docs), shown once per id (or per action in a
    /// turn when it has none).
    fn search(
        &mut self,
        id: Option<&str>,
        action: &Value,
        query: Option<&str>,
        results: Option<&Value>,
        out: &mut Vec<Envelope>,
    ) {
        let s = |k: &str| action.get(k).and_then(Value::as_str).map(str::trim);
        let kind = s("type").unwrap_or("");
        let (key, steps): (String, Vec<(&str, Value, Value)>) = match kind {
            "open_page" => {
                let Some(url) = s("url").filter(|u| !u.is_empty()) else {
                    return;
                };
                (
                    format!("open:{url}"),
                    vec![("open_page", json!({ "url": url }), Value::Null)],
                )
            }
            "find_in_page" => {
                let url = s("url").unwrap_or("");
                let pattern = s("pattern").unwrap_or("");
                if url.is_empty() && pattern.is_empty() {
                    return;
                }
                (
                    format!("find:{url}\n{pattern}"),
                    vec![(
                        "find_in_page",
                        json!({ "url": url, "prompt": pattern }),
                        Value::Null,
                    )],
                )
            }
            _ => {
                let mut queries: Vec<&str> = Vec::new();
                if let Some(q) = s("query") {
                    queries.push(q);
                }
                for q in action
                    .get("queries")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if !queries.contains(&q.trim()) {
                        queries.push(q.trim());
                    }
                }
                if queries.is_empty()
                    && let Some(q) = query.map(str::trim)
                {
                    queries.push(q);
                }
                queries.retain(|q| !q.is_empty());
                queries.truncate(MAX_QUERIES);
                if queries.is_empty() {
                    return;
                }
                let links = search_links(results);
                let key = format!("search:{}", queries.join("\n"));
                let steps = queries
                    .into_iter()
                    .map(|q| {
                        let mut response = json!({ "query": q });
                        if let Some(l) = &links {
                            response["results"] = l.clone();
                        }
                        ("web_search", json!({ "query": q }), response)
                    })
                    .collect();
                (key, steps)
            }
        };
        if let Some(id) = id
            && self.shown.contains(&format!("ws:{id}"))
        {
            return;
        }
        if self.turn_seen.contains(&key) {
            if let Some(id) = id {
                self.shown.insert(&format!("ws:{id}"));
            }
            return;
        }
        self.turn_seen.insert(&key);
        let base = match id {
            Some(id) => {
                self.shown.insert(&format!("ws:{id}"));
                id.to_string()
            }
            None => {
                // From the search itself: the history and the live tail are read by converters of
                // their own, which must name one search alike and two apart.
                let mut h = DefaultHasher::new();
                (self.last_ts, &self.agent, &key).hash(&mut h);
                format!("codex-ws-{:016x}", h.finish())
            }
        };
        let n = steps.len();
        for (i, (tool, input, response)) in steps.into_iter().enumerate() {
            let call = if n > 1 {
                format!("{base}#{i}")
            } else {
                base.clone()
            };
            self.open_call(&call, tool, input, out);
            self.end(&call, Ok(response), out);
        }
    }

    /// Reports the tokens used since the last report, from a cumulative total (`TokenUsage`).
    fn usage(&mut self, total: Option<&Value>, out: &mut Vec<Envelope>) {
        let Some(now) = total.and_then(Value::as_object).and_then(token_totals) else {
            return;
        };
        let (pi, pc, po) = self.usage;
        if now.0 < pi || now.1 < pc || now.2 < po {
            // A total that went down started over (a resumed chat): count from it.
            self.usage = now;
            return;
        }
        let (di, dc, d_out) = (now.0 - pi, now.1 - pc, now.2 - po);
        self.usage = now;
        if di == 0 && d_out == 0 {
            return;
        }
        let mut extra = Map::new();
        if let Some(m) = &self.model {
            extra.insert("model".into(), json!(m));
        }
        // OpenAI counts cached input inside the input; GlassBox keeps them apart.
        extra.insert("input_tokens".into(), json!(di.saturating_sub(dc)));
        extra.insert("cache_read_tokens".into(), json!(dc.min(di)));
        extra.insert("output_tokens".into(), json!(d_out));
        self.emit(USAGE_EVENT, extra, out);
    }

    /// Appends a payload of `event` with the chat's fields and `extra`.
    fn emit(&mut self, event: &str, extra: Map<String, Value>, out: &mut Vec<Envelope>) {
        let Some(session) = &self.session else {
            // Nothing before the chat says who it is.
            return;
        };
        let mut p = Map::new();
        p.insert("session_id".into(), json!(session));
        p.insert("transcript_path".into(), json!(self.path));
        if let Some(c) = &self.cwd {
            p.insert("cwd".into(), json!(c));
        }
        p.insert("hook_event_name".into(), json!(event));
        p.insert(PROVIDER_KEY.into(), json!(Provider::Codex.wire()));
        if let Some(b) = &self.backend {
            p.insert(BACKEND_KEY.into(), json!(b));
        }
        if let Some(m) = &self.model {
            p.insert("model".into(), json!(m));
        }
        if let Some(a) = &self.agent {
            p.insert("agent_id".into(), json!(a));
            if let Some(t) = &self.agent_type {
                p.insert("agent_type".into(), json!(t));
            }
        }
        match self.mode {
            Mode::Live => p.insert(LOG_KEY.into(), Value::Bool(true)),
            Mode::History => p.insert("glassbox_replay".into(), Value::Bool(true)),
        };
        for (k, v) in extra {
            p.insert(k, v);
        }
        out.push(Envelope {
            v: WIRE_VERSION,
            src: Source::Hook,
            ts_ms: self.last_ts,
            server: None,
            dir: None,
            pid: 0,
            payload: Value::Object(p),
        });
    }
}

// ------------------------------------------------------------------------------------------------
// Helpers
// ------------------------------------------------------------------------------------------------

fn str_of<'a>(o: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    o.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Whether a `session_meta` is a subagent's (its `source` or `thread_source` says so).
fn is_subagent(p: &Map<String, Value>) -> bool {
    let sub = |s: &str| s.to_ascii_lowercase().replace('_', "").contains("subagent");
    match p.get("source") {
        Some(Value::String(s)) if sub(s) => return true,
        Some(Value::Object(o)) if o.keys().any(|k| sub(k)) => return true,
        _ => {}
    }
    str_of(p, "thread_source").is_some_and(sub) || str_of(p, "agent_path").is_some()
}

/// The name GlassBox shows a function call under: an MCP tool's `mcp__<server>__<tool>`
/// (Codex gives the server as the call's `namespace`), else the name.
fn tool_name(name: &str, namespace: Option<&str>) -> String {
    match namespace.map(str::trim).filter(|n| !n.is_empty()) {
        Some(_) if name.starts_with("mcp__") => name.to_string(),
        Some(ns) if ns.starts_with("mcp__") => format!("{}__{name}", ns.trim_end_matches('_')),
        Some(ns) => format!("mcp__{ns}__{name}"),
        None => name.to_string(),
    }
}

/// A shell call's input with `command` set as the normaliser reads it (from Codex's `cmd`, or
/// a `command` argument list).
fn shell_input(tool: &str, mut input: Value) -> Value {
    if ToolKind::of(tool) != ToolKind::Shell {
        return input;
    }
    let command = match input.get("command") {
        Some(Value::String(_)) => return input,
        Some(list @ Value::Array(_)) => command_string(list),
        _ => input
            .get("cmd")
            .map(command_string)
            .or_else(|| {
                input
                    .get("chars")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default(),
    };
    if let Some(o) = input.as_object_mut() {
        o.insert("command".into(), Value::String(command));
    }
    input
}

/// A command given as a string or an argument list, as one line: a shell wrapper
/// (`bash -lc <script>`, `powershell -Command <script>`, `cmd /c <script>`) is its script.
fn command_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let args: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
            if args.len() >= 3 {
                let flag = args[args.len() - 2].to_ascii_lowercase();
                if matches!(flag.as_str(), "-lc" | "-c" | "/c" | "-command") {
                    return args[args.len() - 1].to_string();
                }
            }
            args.join(" ")
        }
        _ => String::new(),
    }
}

/// The text of a message's or input's content: a string, or the `text` of its parts.
fn content_text(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                let t = match part {
                    Value::String(s) => Some(s.as_str()),
                    Value::Object(o) => o.get("text").and_then(Value::as_str),
                    _ => None,
                };
                if let Some(t) = t.filter(|t| !t.trim().is_empty()) {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(t);
                }
            }
            out
        }
        _ => return None,
    };
    Some(text).filter(|t| !t.trim().is_empty())
}

/// The text of a tool output: a string, content items' text, or the JSON.
fn output_text(output: &Value) -> String {
    match output {
        Value::String(s) => s.clone(),
        Value::Array(_) => content_text(output).unwrap_or_default(),
        Value::Object(o) => o
            .get("content")
            .and_then(|c| match c {
                Value::String(s) => Some(s.clone()),
                other => content_text(other),
            })
            .unwrap_or_else(|| output.to_string()),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Text of an error value.
fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(o) if o.get("message").is_some_and(Value::is_string) => o
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        other => output_text(other),
    }
}

/// A shell command's result from its output text: Codex's `exec_command` reports `Process
/// exited with code N`; the legacy `shell` tool a JSON `{output, metadata: {exit_code}}`.
fn shell_output(text: &str) -> Result<Value, String> {
    if let Ok(Value::Object(o)) = serde_json::from_str::<Value>(text)
        && let Some(output) = o.get("output").and_then(Value::as_str)
    {
        let code = o
            .get("metadata")
            .and_then(|m| m.get("exit_code"))
            .and_then(Value::as_i64);
        return shell_result(output.to_string(), code, false);
    }
    shell_result(text.to_string(), header_exit_code(text), false)
}

/// The exit code in the header Codex puts before a shell call's `Output:` line
/// (`Chunk ID: …`, `Wall time: …`, `Process exited with code N` or `Exit code: N`, …).
/// Only that header is read: the command's own output may print an `Exit code: 2` line
/// of its own, and a still-running call (`Process running with session ID N`) has no
/// exit line at all. Without an `Output:` line, only the leading lines Codex is known to
/// write count as header.
fn header_exit_code(text: &str) -> Option<i64> {
    const HEADER: [&str; 5] = [
        "Chunk ID:",
        "Wall time:",
        "Process running with session ID",
        "Original token count:",
        "Total output lines:",
    ];
    let has_output = text.lines().any(|l| l.trim() == "Output:");
    for l in text.lines() {
        let l = l.trim();
        if l == "Output:" {
            return None;
        }
        if let Some(n) = l
            .strip_prefix("Process exited with code")
            .or_else(|| l.strip_prefix("Exit code:"))
        {
            return n.trim().parse::<i64>().ok();
        }
        if !(has_output || l.is_empty() || HEADER.iter().any(|h| l.starts_with(h))) {
            return None;
        }
    }
    None
}

/// A shell result: a failure when it exited non-zero (or `failed`), else its output.
fn shell_result(output: String, code: Option<i64>, failed: bool) -> Result<Value, String> {
    match code {
        Some(c) if c != 0 => Err(format!("Exit code {c}\n{output}")),
        _ if failed => Err(output),
        Some(c) => Ok(json!({ "stdout": output, "exit_code": c })),
        None => Ok(Value::String(output)),
    }
}

/// Search results with a URL, as `[{title, url}]` (Codex keeps them opaque).
fn search_links(results: Option<&Value>) -> Option<Value> {
    let items = results?.as_array()?;
    let links: Vec<Value> = items
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|o| {
            let url = o.get("url").or_else(|| o.get("link"))?.as_str()?;
            let title = o
                .get("title")
                .or_else(|| o.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            Some(json!({ "title": title, "url": url }))
        })
        .take(crate::tool_detail::MAX_SEARCH_LINKS)
        .collect();
    (!links.is_empty()).then_some(Value::Array(links))
}

fn json_len(v: &Value) -> usize {
    serde_json::to_vec(v).map_or(usize::MAX, |b| b.len())
}

/// `v`, shrunk to about `max` bytes when larger.
fn fit(v: &Value, max: usize) -> Value {
    crate::normalize::truncate_value(v, max)
}

/// `s` cut to at most `max` bytes on a character boundary.
fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

#[cfg(test)]
mod tests;
