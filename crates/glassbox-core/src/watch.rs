//! Which Claude Code chats GlassBox shows.
//!
//! Claude Code hooks are installed for every session, but a user only wants to see the chats
//! they turned on with `/glassbox on` (or `glassbox chat on`). This module holds the pure,
//! bounded pieces of that:
//!
//! * [`needs_opt_in`]: whether an envelope's session must be turned on before it is shown. Only
//!   live Claude Code hook payloads need it; every other source (GlassBox MCP calls, the proxy,
//!   OpenTelemetry, `glassbox demo`, `glassbox replay`) is shown as before, since using it is
//!   already explicit.
//! * [`chat_info`] / [`chat_command`]: the session, folder, transcript and prompt a hook payload
//!   names, and the `/glassbox on|off` command it carries.
//! * [`WatchList`]: the chats turned on, persisted as JSON (at most [`MAX_WATCHED`] entries,
//!   dropped after [`WATCH_EXPIRY_MS`] without activity), so they survive app restarts. It also
//!   keeps the chats the user turned off (at most [`MAX_OFF`], for as long), so that auto-watch
//!   never turns one back on, after a restart either.
//! * [`SeenChats`]: a small map (at most [`MAX_SEEN`]) of chats seen but not shown, so the app can
//!   offer to show them.
//! * [`watch_target`]: the chat a `watch` control without a session (`glassbox chat on|off`)
//!   means, from both of the above.
//! * [`chat_title`]: the title a chat is shown under.
//!
//! The app decides per envelope, before normalising: an event's [`crate::event::Origin`] cannot
//! tell a replayed transcript from a live session (both are `ClaudeCode`), the envelope can.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat_cmd::{self, ChatCmd};
use crate::protocol::{Envelope, Source};
use crate::provider::{self, Provider};
use crate::redact;
use crate::transcript::{is_own_prompt, strip_leading_wrappers};

/// Most chats on the watch list; the least recently active is dropped beyond it.
pub const MAX_WATCHED: usize = 50;

/// A watched chat with no activity for this long (14 days) is dropped from the list.
pub const WATCH_EXPIRY_MS: u64 = 14 * 24 * 60 * 60 * 1000;

/// Largest watch list file read; a larger one is ignored (treated as empty).
pub const MAX_WATCH_FILE_BYTES: u64 = 256 * 1024;

/// Most chats remembered as turned off by the user (the oldest is forgotten beyond it).
pub const MAX_OFF: usize = 100;

/// Most chats remembered as seen but not shown.
pub const MAX_SEEN: usize = 32;

/// Longest prompt kept for a seen chat, in characters.
pub const MAX_SEEN_PROMPT_CHARS: usize = 120;

/// Longest chat title kept, in characters.
pub const MAX_TITLE_CHARS: usize = 200;

/// Longest nickname (Rename on a chat's chip), in characters.
pub const MAX_NICKNAME_CHARS: usize = 40;

/// Longest folder or transcript path kept, in bytes (longer ones are dropped).
pub const MAX_PATH_BYTES: usize = 4096;

/// Longest session id accepted, in bytes.
pub const MAX_SESSION_BYTES: usize = 256;

/// Version written into the watch list file.
const FILE_VERSION: u32 = 1;

// -------------------------------------------------------------------------------------------------
// Envelopes
// -------------------------------------------------------------------------------------------------

/// True for an envelope from `glassbox replay` (its payloads carry `glassbox_replay: true`).
pub fn is_replay(env: &Envelope) -> bool {
    env.payload.get("glassbox_replay").and_then(Value::as_bool) == Some(true)
}

/// Whether the session of `env` must be turned on (`/glassbox on`) before it is shown: true only
/// for a live Claude Code hook payload. MCP, proxy, OpenTelemetry, demo, replay and control
/// envelopes are shown without it.
pub fn needs_opt_in(env: &Envelope) -> bool {
    env.src == Source::Hook && !is_replay(env)
}

/// What a Claude Code hook payload says about its chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatInfo<'a> {
    /// The session id.
    pub session: &'a str,
    /// `hook_event_name`.
    pub event: &'a str,
    /// The working directory, when given.
    pub cwd: Option<&'a str>,
    /// The transcript file, when given.
    pub transcript_path: Option<&'a str>,
    /// The prompt of a `UserPromptSubmit`.
    pub prompt: Option<&'a str>,
    /// The event happened inside a subagent (`agent_id` is set).
    pub in_subagent: bool,
    /// The coding agent the payload names (see [`provider::of_payload`]).
    pub provider: Provider,
    /// The model backend the payload names, when not the agent's own.
    pub backend: Option<&'a str>,
}

/// The chat a hook-shaped payload (from `glassbox-hook`, `glassbox demo` or `glassbox replay`)
/// belongs to. `None` for any other envelope, or a payload without a usable session id.
pub fn chat_info(env: &Envelope) -> Option<ChatInfo<'_>> {
    if !matches!(env.src, Source::Hook | Source::Demo) {
        return None;
    }
    let obj = env.payload.as_object()?;
    let text = |k: &str| obj.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    let event = text("hook_event_name")?;
    let session = text("session_id").filter(|s| s.len() <= MAX_SESSION_BYTES)?;
    let path = |k: &str| text(k).filter(|s| s.len() <= MAX_PATH_BYTES);
    let (provider, backend) = provider::of_payload(&env.payload);
    Some(ChatInfo {
        session,
        event,
        cwd: path("cwd"),
        transcript_path: path("transcript_path"),
        prompt: (event == "UserPromptSubmit")
            .then(|| text("prompt"))
            .flatten()
            .filter(|p| !is_own_prompt(p)),
        in_subagent: text("agent_id").is_some(),
        provider,
        backend,
    })
}

/// The `/glassbox on|off` command `env` carries: a `UserPromptSubmit` from a live hook or the
/// demo whose prompt [`chat_cmd::parse_in_session`] accepts for its session (a marker line must
/// name this chat). Replayed prompts are history, not commands.
///
/// A Codex chat's prompt (its payload names the agent, see [`provider::of_payload`]) is read with
/// [`chat_cmd::parse_codex`] (`$glassbox on`). A prompt read from an agent's session log
/// ([`LOG_KEY`]) is history too, never a command.
pub fn chat_command(env: &Envelope) -> Option<(ChatCmd, &str)> {
    if is_replay(env) || env.payload.get(LOG_KEY).and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let info = chat_info(env)?;
    let prompt = info.prompt?;
    let cmd = if info.provider == Provider::Codex {
        chat_cmd::parse_codex(prompt)?
    } else {
        chat_cmd::parse_in_session(prompt, info.session)?
    };
    Some((cmd, info.session))
}

/// Payload field marking a hook-shaped payload read live from an agent's session log (a tail of
/// a turned-on chat's log, see [`crate::codex_live`]) rather than sent by its hooks.
pub const LOG_KEY: &str = "glassbox_log";

// -------------------------------------------------------------------------------------------------
// Titles
// -------------------------------------------------------------------------------------------------

/// Longest title made from a prompt, in characters.
const PROMPT_TITLE_CHARS: usize = 80;

/// The title a chat is shown under: its own title (`custom-title` / `agent-name` in the
/// transcript) when it has one, else its first prompt (one line, at most 80 characters, without
/// the context the agent put before it; chat commands are skipped), else the name of its folder.
pub fn chat_title(
    explicit: Option<&str>,
    first_prompt: Option<&str>,
    cwd: Option<&str>,
) -> Option<String> {
    if let Some(t) = explicit.map(str::trim).filter(|t| !t.is_empty()) {
        return Some(clip_chars(t, MAX_TITLE_CHARS));
    }
    if let Some(p) = first_prompt
        .map(|p| strip_leading_wrappers(p.trim_start()))
        .filter(|p| chat_cmd::parse_any(p).is_none())
        .and_then(|p| p.lines().map(str::trim).find(|l| !l.is_empty()))
    {
        let mut t = clip_chars(p, PROMPT_TITLE_CHARS);
        if p.chars().count() > PROMPT_TITLE_CHARS {
            t.pop();
            t.push('…');
        }
        return Some(t);
    }
    cwd.map(|c| c.trim_end_matches(['/', '\\']))
        .and_then(|c| c.rsplit(['/', '\\']).next())
        .filter(|name| !name.is_empty())
        .map(|name| clip_chars(name, MAX_TITLE_CHARS))
}

fn clip_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// `title` as the watch list keeps it: trimmed, secrets masked, clipped. `None` when empty.
fn kept_title(title: &str) -> Option<String> {
    let title = title.trim();
    (!title.is_empty()).then(|| clip_chars(&redact::redact_title(title), MAX_TITLE_CHARS))
}

fn clip_opt(s: Option<&str>, max_bytes: usize) -> Option<String> {
    s.map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= max_bytes)
        .map(str::to_string)
}

// -------------------------------------------------------------------------------------------------
// Watch list
// -------------------------------------------------------------------------------------------------

/// One chat on the watch list.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WatchEntry {
    /// The Claude Code session id.
    pub session: String,
    /// When it was turned on, ms since the Unix epoch.
    pub since_ms: u64,
    /// Its title, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Its working directory, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Its transcript file, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_path: Option<String>,
    /// Its latest activity, ms since the Unix epoch.
    pub last_seen_ms: u64,
    /// Its coding agent. Absent (lists written before there were others) or unknown: Claude
    /// Code.
    #[serde(
        default,
        skip_serializing_if = "provider::is_claude_code",
        deserialize_with = "provider::deserialize_lenient"
    )]
    pub provider: Provider,
    /// The model backend it runs on, when not its agent's own (e.g. "DeepSeek"). A malformed
    /// value is none (the rest of the list still loads).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "provider::deserialize_backend_lenient"
    )]
    pub backend: Option<String>,
    /// The user's name for it (Rename on its chip), shown wherever its title would be; at most
    /// [`MAX_NICKNAME_CHARS`] characters. A malformed value is none.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_text_lenient"
    )]
    pub nickname: Option<String>,
    /// Pinned: its chip comes before the others. A malformed value is false.
    #[serde(
        default,
        skip_serializing_if = "std::ops::Not::not",
        deserialize_with = "deserialize_bool_lenient"
    )]
    pub pinned: bool,
}

/// A string, or `None` for anything else (one odd field never drops the entry).
fn deserialize_text_lenient<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => Some(s),
        _ => None,
    })
}

/// A bool, or false for anything else (one odd field never drops the entry).
fn deserialize_bool_lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(Value::deserialize(d)?.as_bool().unwrap_or(false))
}

/// A nickname as kept: trimmed, at most [`MAX_NICKNAME_CHARS`]; `None` when empty.
pub fn clean_nickname(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty()).then(|| clip_chars(name, MAX_NICKNAME_CHARS).trim_end().to_string())
}

/// A chat the user turned off, and when.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct OffChat {
    session: String,
    #[serde(default)]
    at_ms: u64,
}

/// The watch list file's shape.
#[derive(Serialize, Deserialize)]
struct WatchFile {
    version: u32,
    #[serde(default)]
    chats: Vec<WatchEntry>,
    /// Chats turned off, most recent first (older files have none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    off: Vec<OffChat>,
}

/// The Claude Code chats turned on with `/glassbox on`: at most [`MAX_WATCHED`], each dropped
/// after [`WATCH_EXPIRY_MS`] without activity. Pure data; the app persists it with
/// [`WatchList::save`] (debounced) and [`WatchList::load`].
///
/// It also remembers the chats the user turned off ([`WatchList::turn_off`], at most
/// [`MAX_OFF`], each for [`WATCH_EXPIRY_MS`]): auto-watch leaves those alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WatchList {
    entries: Vec<WatchEntry>,
    /// Chats turned off, most recent first.
    off: Vec<OffChat>,
}

impl WatchList {
    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of chats on the list.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when no chat is watched.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// True when `session` is watched.
    pub fn contains(&self, session: &str) -> bool {
        self.get(session).is_some()
    }

    /// The entry of `session`.
    pub fn get(&self, session: &str) -> Option<&WatchEntry> {
        self.entries.iter().find(|e| e.session == session)
    }

    /// Every entry, in no particular order.
    pub fn entries(&self) -> &[WatchEntry] {
        &self.entries
    }

    /// The entries, most recently active first (ties: most recently turned on first).
    pub fn recent(&self) -> Vec<&WatchEntry> {
        let mut v: Vec<&WatchEntry> = self.entries.iter().collect();
        v.sort_by(|a, b| {
            b.last_seen_ms
                .cmp(&a.last_seen_ms)
                .then(b.since_ms.cmp(&a.since_ms))
                .then_with(|| a.session.cmp(&b.session))
        });
        v
    }

    /// Turns `session` on at `now_ms` (or marks it active if it already is) and returns its entry.
    /// Beyond [`MAX_WATCHED`] the least recently active other chat is dropped. Returns `None` for
    /// an empty or over-long session id.
    pub fn watch(&mut self, session: &str, now_ms: u64) -> Option<&mut WatchEntry> {
        if session.is_empty() || session.len() > MAX_SESSION_BYTES {
            return None;
        }
        // Turned on again: no longer off.
        self.off.retain(|o| o.session != session);
        let at = match self.entries.iter().position(|e| e.session == session) {
            Some(i) => {
                let e = &mut self.entries[i];
                e.last_seen_ms = e.last_seen_ms.max(now_ms);
                i
            }
            None => {
                self.entries.push(WatchEntry {
                    session: session.to_string(),
                    since_ms: now_ms,
                    title: None,
                    cwd: None,
                    transcript_path: None,
                    last_seen_ms: now_ms,
                    provider: Provider::default(),
                    backend: None,
                    nickname: None,
                    pinned: false,
                });
                self.evict_beyond_cap(session);
                self.entries.iter().position(|e| e.session == session)?
            }
        };
        self.entries.get_mut(at)
    }

    /// Takes `session` off the list; returns its entry if it was on. (The user turning a chat
    /// off is [`Self::turn_off`], which also remembers it.)
    pub fn unwatch(&mut self, session: &str) -> Option<WatchEntry> {
        let i = self.entries.iter().position(|e| e.session == session)?;
        Some(self.entries.swap_remove(i))
    }

    /// The user turned `session` off at `now_ms`: it leaves the list and is remembered as off
    /// (see [`Self::is_off`]) until turned on again. Returns its entry if it was on, and whether
    /// the list changed.
    pub fn turn_off(&mut self, session: &str, now_ms: u64) -> (Option<WatchEntry>, bool) {
        let entry = self.unwatch(session);
        let mut changed = entry.is_some();
        if !session.is_empty() && session.len() <= MAX_SESSION_BYTES {
            let fresh = self.off.first().is_none_or(|o| o.session != session);
            self.off.retain(|o| o.session != session);
            self.off.insert(
                0,
                OffChat {
                    session: session.to_string(),
                    at_ms: now_ms,
                },
            );
            self.off.truncate(MAX_OFF);
            changed |= fresh;
        }
        (entry, changed)
    }

    /// The user turned `session` off (and has not turned it on since).
    pub fn is_off(&self, session: &str) -> bool {
        self.off.iter().any(|o| o.session == session)
    }

    /// Notes activity of a watched chat at `ts_ms`. Returns false if it is not watched.
    pub fn touch(&mut self, session: &str, ts_ms: u64) -> bool {
        match self.entries.iter_mut().find(|e| e.session == session) {
            Some(e) => {
                e.last_seen_ms = e.last_seen_ms.max(ts_ms);
                true
            }
            None => false,
        }
    }

    /// Records what is known about a watched chat (each `Some` replaces the stored value; values
    /// that are empty or too long are ignored). Returns true when something changed.
    pub fn set_info(
        &mut self,
        session: &str,
        cwd: Option<&str>,
        transcript_path: Option<&str>,
        title: Option<&str>,
    ) -> bool {
        let Some(e) = self.entries.iter_mut().find(|e| e.session == session) else {
            return false;
        };
        let mut changed = false;
        let mut set = |slot: &mut Option<String>, v: Option<String>| {
            if v.is_some() && *slot != v {
                *slot = v;
                changed = true;
            }
        };
        set(&mut e.cwd, clip_opt(cwd, MAX_PATH_BYTES));
        set(
            &mut e.transcript_path,
            clip_opt(transcript_path, MAX_PATH_BYTES),
        );
        set(&mut e.title, title.and_then(kept_title));
        changed
    }

    /// Whether `session` is watched and has no name of its own yet (it goes by its folder's).
    pub fn is_unnamed(&self, session: &str) -> bool {
        self.get(session).is_some_and(|e| e.title.is_none())
    }

    /// Records the coding agent of a watched chat, and its backend when `backend` names one (a
    /// payload without it keeps the known one). Returns true when something changed.
    pub fn set_provider(
        &mut self,
        session: &str,
        provider: Provider,
        backend: Option<&str>,
    ) -> bool {
        let Some(e) = self.entries.iter_mut().find(|e| e.session == session) else {
            return false;
        };
        let backend = clip_opt(backend, provider::MAX_BACKEND_BYTES);
        let mut changed = e.provider != provider;
        e.provider = provider;
        if backend.is_some() && e.backend != backend {
            e.backend = backend;
            changed = true;
        }
        changed
    }

    /// Pins or unpins a watched chat (pinned chips come first). Returns true when it changed.
    pub fn set_pinned(&mut self, session: &str, pinned: bool) -> bool {
        match self.entries.iter_mut().find(|e| e.session == session) {
            Some(e) if e.pinned != pinned => {
                e.pinned = pinned;
                true
            }
            _ => false,
        }
    }

    /// Names a watched chat (see [`clean_nickname`]; an empty name clears it, and the chat goes
    /// back to its own title). Returns true when it changed.
    pub fn set_nickname(&mut self, session: &str, name: &str) -> bool {
        let name = clean_nickname(name);
        match self.entries.iter_mut().find(|e| e.session == session) {
            Some(e) if e.nickname != name => {
                e.nickname = name;
                true
            }
            _ => false,
        }
    }

    /// Drops chats inactive for longer than [`WATCH_EXPIRY_MS`] at `now_ms`; returns how many.
    /// Chats turned off longer ago than that are forgotten too (not counted).
    pub fn prune(&mut self, now_ms: u64) -> usize {
        let before = self.entries.len();
        self.entries
            .retain(|e| now_ms.saturating_sub(e.last_seen_ms) <= WATCH_EXPIRY_MS);
        self.off
            .retain(|o| now_ms.saturating_sub(o.at_ms) <= WATCH_EXPIRY_MS);
        before - self.entries.len()
    }

    fn evict_beyond_cap(&mut self, keep: &str) {
        while self.entries.len() > MAX_WATCHED {
            let victim = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.session != keep)
                .min_by_key(|(_, e)| (e.last_seen_ms, e.since_ms))
                .map(|(i, _)| i);
            match victim {
                Some(i) => {
                    self.entries.swap_remove(i);
                }
                None => break,
            }
        }
    }

    /// The list as the JSON text [`Self::save`] writes.
    pub fn to_json(&self) -> String {
        let mut entries = self.entries.clone();
        entries.sort_by(|a, b| a.since_ms.cmp(&b.since_ms).then(a.session.cmp(&b.session)));
        let file = WatchFile {
            version: FILE_VERSION,
            chats: entries,
            off: self.off.clone(),
        };
        serde_json::to_string_pretty(&file).unwrap_or_else(|_| "{}".to_string())
    }

    /// Reads a list from JSON text, dropping invalid, duplicate and expired entries (at `now_ms`),
    /// cutting over-long fields and keeping at most [`MAX_WATCHED`]. Text that is not a watch
    /// list gives an empty list.
    pub fn from_json(text: &str, now_ms: u64) -> Self {
        let Ok(file) = serde_json::from_str::<WatchFile>(text) else {
            return Self::new();
        };
        let mut list = Self::new();
        for e in file.chats {
            if e.session.is_empty()
                || e.session.len() > MAX_SESSION_BYTES
                || list.contains(&e.session)
            {
                continue;
            }
            // 0.3.2 and older saved the folder's name as the title of a chat turned on before its
            // first prompt: that is no name, and would be kept over the prompt.
            let folder = chat_title(None, None, e.cwd.as_deref()).and_then(|f| kept_title(&f));
            list.entries.push(WatchEntry {
                // A title saved before redaction knew it is masked now.
                title: e
                    .title
                    .as_deref()
                    .and_then(kept_title)
                    .filter(|t| Some(t) != folder.as_ref()),
                cwd: clip_opt(e.cwd.as_deref(), MAX_PATH_BYTES),
                transcript_path: clip_opt(e.transcript_path.as_deref(), MAX_PATH_BYTES),
                last_seen_ms: e.last_seen_ms.max(e.since_ms),
                backend: clip_opt(e.backend.as_deref(), provider::MAX_BACKEND_BYTES),
                nickname: e.nickname.as_deref().and_then(clean_nickname),
                ..e
            });
        }
        for o in file.off {
            if o.session.is_empty()
                || o.session.len() > MAX_SESSION_BYTES
                || list.contains(&o.session)
                || list.is_off(&o.session)
            {
                continue;
            }
            list.off.push(o);
            if list.off.len() >= MAX_OFF {
                break;
            }
        }
        list.prune(now_ms);
        // Keep the most recently active ones.
        list.evict_beyond_cap("");
        list
    }

    /// Loads the list from `path`. A missing, unreadable, oversized or invalid file gives an
    /// empty list (the list is a convenience; it never stops the app).
    pub fn load(path: &Path, now_ms: u64) -> Self {
        let Ok(meta) = std::fs::metadata(path) else {
            return Self::new();
        };
        if !meta.is_file() || meta.len() > MAX_WATCH_FILE_BYTES {
            return Self::new();
        }
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_json(&text, now_ms),
            Err(_) => Self::new(),
        }
    }

    /// Writes the list to `path` atomically (a temp file in the same directory, flushed, then
    /// renamed over it), creating the directory if needed.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        write_atomic(path, self.to_json().as_bytes())
    }

    /// Turns `session` off in the list saved at `path`, for a `/glassbox off` typed while the
    /// app is not running (the hook does it, so the chat does not come back at the next start,
    /// nor through auto-watch). True when the file was rewritten (the chat was on the list, or
    /// not yet remembered as off). Not locked: the app, which also writes the file, is not
    /// running, and two hooks turning different chats off at the same instant is the only lost
    /// update.
    pub fn unwatch_in_file(path: &Path, session: &str, now_ms: u64) -> io::Result<bool> {
        let mut list = Self::load(path, now_ms);
        if !list.turn_off(session, now_ms).1 {
            return Ok(false);
        }
        list.save(path)?;
        Ok(true)
    }
}

/// Writes `bytes` to `path` through a temp file in the same directory that is flushed to disk
/// and renamed over `path`. The temp file is removed if anything fails. On macOS and Linux the
/// file gets mode 0600 and directories created for it 0700 (see
/// [`crate::paths::create_private_dir_all`]).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    };
    // The list names chats and project folders: private on macOS and Linux.
    crate::paths::create_private_dir_all(&dir)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(".{name}.tmp-{}-{nanos}", std::process::id()));
    let result = (|| {
        let mut f = crate::paths::create_private_file(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

// -------------------------------------------------------------------------------------------------
// Seen chats
// -------------------------------------------------------------------------------------------------

/// A chat seen but not shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeenChat {
    /// The Claude Code session id.
    pub session: String,
    /// Its working directory, when known.
    pub cwd: Option<String>,
    /// Its transcript file, when known.
    pub transcript_path: Option<String>,
    /// Its latest prompt, first line, at most [`MAX_SEEN_PROMPT_CHARS`] characters.
    pub last_prompt: Option<String>,
    /// Its latest activity, ms since the Unix epoch.
    pub last_ms: u64,
    /// Its coding agent, as its latest payload named it.
    pub provider: Provider,
    /// The model backend it runs on, when a payload named one.
    pub backend: Option<String>,
}

/// The chats seen but not shown, most recently active first, at most [`MAX_SEEN`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SeenChats {
    chats: VecDeque<SeenChat>,
}

impl SeenChats {
    /// An empty map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of chats remembered.
    pub fn len(&self) -> usize {
        self.chats.len()
    }

    /// True when no chat is remembered.
    pub fn is_empty(&self) -> bool {
        self.chats.is_empty()
    }

    /// The chat with `session`.
    pub fn get(&self, session: &str) -> Option<&SeenChat> {
        self.chats.iter().find(|c| c.session == session)
    }

    /// The chats, most recently active first.
    pub fn recent(&self) -> impl Iterator<Item = &SeenChat> {
        self.chats.iter()
    }

    /// The most recently active chat.
    pub fn latest(&self) -> Option<&SeenChat> {
        self.chats.front()
    }

    /// Notes activity of the chat `info` describes at `ts_ms`: it moves to the front and keeps
    /// what it knew unless `info` says more. Subagent events refresh the time only (their prompt
    /// is not the user's). The oldest chat is forgotten beyond [`MAX_SEEN`].
    pub fn note(&mut self, info: &ChatInfo<'_>, ts_ms: u64) {
        let mut chat = match self.chats.iter().position(|c| c.session == info.session) {
            Some(i) => self
                .chats
                .remove(i)
                .unwrap_or_else(|| empty_seen(info.session)),
            None => empty_seen(info.session),
        };
        chat.last_ms = chat.last_ms.max(ts_ms);
        if let Some(c) = clip_opt(info.cwd, MAX_PATH_BYTES) {
            chat.cwd = Some(c);
        }
        if let Some(t) = clip_opt(info.transcript_path, MAX_PATH_BYTES) {
            chat.transcript_path = Some(t);
        }
        if !info.in_subagent
            && let Some(p) = info
                .prompt
                .and_then(|p| p.lines().map(str::trim).find(|l| !l.is_empty()))
        {
            chat.last_prompt = Some(clip_chars(&redact::redact_title(p), MAX_SEEN_PROMPT_CHARS));
        }
        // As on the watch list: the agent every payload names, the backend when one does.
        chat.provider = info.provider;
        if let Some(b) = clip_opt(info.backend, provider::MAX_BACKEND_BYTES) {
            chat.backend = Some(b);
        }
        self.chats.push_front(chat);
        self.chats.truncate(MAX_SEEN);
    }

    /// Forgets `session` (it was turned on, or it ended); returns what was known.
    pub fn remove(&mut self, session: &str) -> Option<SeenChat> {
        let i = self.chats.iter().position(|c| c.session == session)?;
        self.chats.remove(i)
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        self.chats.clear();
    }
}

/// The chat a [`crate::protocol::ControlPayload::Watch`] without a session means.
///
/// * `on`: the most recently active Claude Code chat the app has seen, shown or not: the newer of
///   the most recently active watched chat and [`SeenChats::latest`] (a tie goes to the watched
///   one, so nothing changes). Turning on a chat that is already shown just makes it the
///   active one.
/// * off: the most recently active watched chat (a chat not shown cannot be turned off).
///
/// For this to pick the chat the user is in, the app keeps both up to date with every hook event:
/// [`WatchList::touch`] for a watched chat and [`SeenChats::note`] for any other.
pub fn watch_target<'a>(on: bool, watched: &'a WatchList, seen: &'a SeenChats) -> Option<&'a str> {
    let shown = watched
        .entries()
        .iter()
        .max_by_key(|e| (e.last_seen_ms, e.since_ms));
    if !on {
        return shown.map(|e| e.session.as_str());
    }
    match (shown, seen.latest()) {
        (Some(w), Some(s)) if s.last_ms > w.last_seen_ms => Some(s.session.as_str()),
        (Some(w), _) => Some(w.session.as_str()),
        (None, s) => s.map(|s| s.session.as_str()),
    }
}

fn empty_seen(session: &str) -> SeenChat {
    SeenChat {
        session: session.to_string(),
        cwd: None,
        transcript_path: None,
        last_prompt: None,
        last_ms: 0,
        provider: Provider::default(),
        backend: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DAY: u64 = 24 * 60 * 60 * 1000;

    fn hook(payload: Value) -> Envelope {
        Envelope::new(Source::Hook, payload)
    }

    #[test]
    fn opt_in_is_for_live_hook_sessions_only() {
        let live = hook(json!({"hook_event_name":"Stop","session_id":"s"}));
        assert!(needs_opt_in(&live));
        let replayed =
            hook(json!({"hook_event_name":"Stop","session_id":"s","glassbox_replay":true}));
        assert!(!needs_opt_in(&replayed));
        assert!(is_replay(&replayed));
        // A broken hook payload still comes from a hook: hidden until its chat is on.
        assert!(needs_opt_in(&hook(json!("not json"))));
        for src in [
            Source::Mcp,
            Source::Proxy,
            Source::Otel,
            Source::Demo,
            Source::Control,
        ] {
            let env = Envelope::new(src, json!({"hook_event_name":"Stop","session_id":"s"}));
            assert!(!needs_opt_in(&env), "{src:?}");
        }
    }

    #[test]
    fn chat_info_and_commands() {
        let env = hook(json!({
            "hook_event_name":"UserPromptSubmit","session_id":"s1","cwd":"/w/app",
            "transcript_path":"/t/s1.jsonl","prompt":"/glassbox on"
        }));
        let info = chat_info(&env).unwrap();
        assert_eq!(info.session, "s1");
        assert_eq!(info.event, "UserPromptSubmit");
        assert_eq!(info.cwd, Some("/w/app"));
        assert_eq!(info.transcript_path, Some("/t/s1.jsonl"));
        assert_eq!(info.prompt, Some("/glassbox on"));
        assert!(!info.in_subagent);
        assert_eq!(chat_command(&env), Some((ChatCmd::On, "s1")));

        let off = Envelope::new(
            Source::Demo,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"d","prompt":"/glassbox off"}),
        );
        assert_eq!(chat_command(&off), Some((ChatCmd::Off, "d")));

        // Replayed commands are history; other events and prompts are not commands.
        let replay = hook(
            json!({"hook_event_name":"UserPromptSubmit","session_id":"s",
            "prompt":"/glassbox on","glassbox_replay":true}),
        );
        assert_eq!(chat_command(&replay), None);
        let other =
            hook(json!({"hook_event_name":"PreToolUse","session_id":"s","prompt":"/glassbox on"}));
        assert_eq!(chat_command(&other), None);
        assert_eq!(chat_info(&other).unwrap().prompt, None);
        let plain =
            hook(json!({"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"fix it"}));
        assert_eq!(chat_command(&plain), None);
        // Claude Code's own notices are nobody's prompt: they do not name a chat in the lists.
        let notice = hook(
            json!({"hook_event_name":"UserPromptSubmit","session_id":"s",
            "prompt":"<task-notification>\n<task-id>t1</task-id>\n</task-notification>"}),
        );
        assert_eq!(chat_info(&notice).unwrap().prompt, None);
        // The skill's marker line counts only for the chat it names.
        let marker = |session: &str| {
            hook(
                json!({"hook_event_name":"UserPromptSubmit","session_id":session,
                "prompt":"Done.\nglassbox-chat: on session=s7\nReply with one line."}),
            )
        };
        assert_eq!(chat_command(&marker("s7")), Some((ChatCmd::On, "s7")));
        assert_eq!(chat_command(&marker("s8")), None);

        // No session, a non-hook source or an absurd id: no chat.
        assert!(chat_info(&hook(json!({"hook_event_name":"Stop"}))).is_none());
        assert!(chat_info(&hook(json!({"hook_event_name":"Stop","session_id":""}))).is_none());
        let long = "x".repeat(MAX_SESSION_BYTES + 1);
        assert!(chat_info(&hook(json!({"hook_event_name":"Stop","session_id":long}))).is_none());
        assert!(
            chat_info(&Envelope::new(
                Source::Mcp,
                json!({"hook_event_name":"Stop","session_id":"s"})
            ))
            .is_none()
        );
        let sub = hook(json!({"hook_event_name":"PreToolUse","session_id":"s","agent_id":"a"}));
        assert!(chat_info(&sub).unwrap().in_subagent);
    }

    #[test]
    fn titles() {
        assert_eq!(
            chat_title(Some(" Release notes "), Some("hi"), Some("/w")).as_deref(),
            Some("Release notes")
        );
        assert_eq!(
            chat_title(None, Some("\n  Fix the login bug\nmore"), Some("/w")).as_deref(),
            Some("Fix the login bug")
        );
        // A chat command is not a title.
        assert_eq!(
            chat_title(
                Some("  "),
                Some("/glassbox on"),
                Some("/home/u/projects/api/")
            )
            .as_deref(),
            Some("api")
        );
        assert_eq!(
            chat_title(None, None, Some(r"C:\Users\u\code\site")).as_deref(),
            Some("site")
        );
        // What the agent put before the prompt is not what was typed.
        let wrapped = "<system-reminder>\nctx\n</system-reminder>\n\nAdd a test";
        assert_eq!(
            chat_title(None, Some(wrapped), Some("/w")).as_deref(),
            Some("Add a test")
        );
        assert_eq!(chat_title(None, None, Some("/")), None);
        assert_eq!(chat_title(None, None, None), None);
        let long = "word ".repeat(40);
        let t = chat_title(None, Some(&long), None).unwrap();
        assert_eq!(t.chars().count(), 80);
        assert!(t.ends_with('…'));
    }

    #[test]
    fn a_chat_is_unnamed_until_it_has_a_title() {
        let mut w = WatchList::new();
        assert!(!w.is_unnamed("a"), "not watched");
        w.watch("a", 1);
        assert!(w.is_unnamed("a"));
        w.set_info("a", Some("/work/shop/"), None, None);
        assert!(w.is_unnamed("a"));
        // Its own title may be its folder's name.
        w.set_info("a", None, None, Some("shop"));
        assert!(!w.is_unnamed("a"));
        // In a saved list that is what an older version put there for want of a name.
        w.watch("b", 1);
        w.set_info("b", Some("/work/shop"), None, Some("Fix the cart"));
        let w = WatchList::from_json(&w.to_json(), 2);
        assert!(w.is_unnamed("a"));
        assert_eq!(w.get("b").unwrap().title.as_deref(), Some("Fix the cart"));
    }

    #[test]
    fn watch_unwatch_touch_and_info() {
        let mut w = WatchList::new();
        assert!(w.watch("", 1).is_none());
        assert!(w.watch(&"x".repeat(MAX_SESSION_BYTES + 1), 1).is_none());
        let e = w.watch("a", 100).unwrap();
        assert_eq!((e.since_ms, e.last_seen_ms), (100, 100));
        w.watch("b", 200);
        // Turning an already watched chat on again keeps when it was first turned on.
        let e = w.watch("a", 300).unwrap();
        assert_eq!((e.since_ms, e.last_seen_ms), (100, 300));
        assert!(w.touch("b", 400));
        assert!(!w.touch("zzz", 400));
        // Activity never moves back in time.
        assert!(w.touch("b", 50));
        assert_eq!(w.get("b").unwrap().last_seen_ms, 400);
        let order: Vec<&str> = w.recent().iter().map(|e| e.session.as_str()).collect();
        assert_eq!(order, ["b", "a"]);

        assert!(w.set_info("a", Some("/w/a"), Some("/t/a.jsonl"), Some("  Title ")));
        assert!(!w.set_info("a", Some("/w/a"), None, Some("Title")));
        assert!(!w.set_info("a", Some(""), Some(""), Some("   ")));
        assert!(!w.set_info("nope", Some("/x"), None, None));
        let a = w.get("a").unwrap();
        assert_eq!(a.cwd.as_deref(), Some("/w/a"));
        assert_eq!(a.transcript_path.as_deref(), Some("/t/a.jsonl"));
        assert_eq!(a.title.as_deref(), Some("Title"));
        // A secret in a title is masked before it is kept (and saved).
        assert!(w.set_info("b", None, None, Some("token=ab12cd34ef")));
        assert_eq!(w.get("b").unwrap().title.as_deref(), Some("token=•••"));

        assert_eq!(w.unwatch("a").map(|e| e.session), Some("a".to_string()));
        assert!(w.unwatch("a").is_none());
        assert!(!w.contains("a"));
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn watch_list_is_capped_by_recent_activity() {
        let mut w = WatchList::new();
        for i in 0..MAX_WATCHED {
            w.watch(&format!("s{i}"), 1000 + i as u64);
        }
        // s0 becomes the most active; s1 is now the least recently active.
        w.touch("s0", 10_000);
        w.watch("new", 20_000);
        assert_eq!(w.len(), MAX_WATCHED);
        assert!(w.contains("new"));
        assert!(w.contains("s0"));
        assert!(!w.contains("s1"));
    }

    #[test]
    fn expiry_after_fourteen_days_idle() {
        let mut w = WatchList::new();
        w.watch("old", 0);
        w.watch("fresh", 10 * DAY);
        assert_eq!(w.prune(14 * DAY), 0, "exactly 14 days is kept");
        assert_eq!(w.prune(14 * DAY + 1), 1);
        assert!(w.contains("fresh") && !w.contains("old"));
    }

    #[test]
    fn provider_and_backend_round_trip_and_old_files_load() {
        // A file written before providers existed: every chat is Claude Code.
        let old = json!({"version": 1, "chats": [
            {"session": "a", "since_ms": 1, "last_seen_ms": 2, "cwd": "/w"}
        ]})
        .to_string();
        let w = WatchList::from_json(&old, 10);
        let a = w.get("a").unwrap();
        assert_eq!(
            (a.provider, a.backend.as_deref()),
            (Provider::ClaudeCode, None)
        );
        // Claude Code without a backend writes the file as before.
        assert!(!w.to_json().contains("provider") && !w.to_json().contains("backend"));

        let mut w = WatchList::new();
        w.watch("c", 5);
        w.watch("d", 6);
        assert!(w.set_provider("c", Provider::Codex, Some("DeepSeek")));
        assert!(
            !w.set_provider("c", Provider::Codex, None),
            "no backend keeps the known one"
        );
        assert!(!w.set_provider("zz", Provider::Codex, None));
        let text = w.to_json();
        assert!(text.contains("\"provider\": \"codex\""), "{text}");
        let back = WatchList::from_json(&text, 10);
        let c = back.get("c").unwrap();
        assert_eq!(
            (c.provider, c.backend.as_deref()),
            (Provider::Codex, Some("DeepSeek"))
        );
        assert_eq!(back.get("d").unwrap().provider, Provider::ClaudeCode);

        // An agent this version does not know, or a bad value, still loads (as Claude Code).
        let newer = json!({"version": 1, "chats": [
            {"session": "e", "since_ms": 1, "last_seen_ms": 2, "provider": "aider"},
            {"session": "f", "since_ms": 1, "last_seen_ms": 2, "provider": 7,
             "backend": "b".repeat(500)}
        ]})
        .to_string();
        let w = WatchList::from_json(&newer, 10);
        assert_eq!(w.len(), 2);
        assert_eq!(w.get("e").unwrap().provider, Provider::ClaudeCode);
        assert_eq!(w.get("f").unwrap().backend, None);
        // A malformed backend loses only itself, not the list.
        let odd = json!({"version": 1, "chats": [
            {"session": "g", "since_ms": 1, "last_seen_ms": 2, "backend": {"name": "DeepSeek"}},
            {"session": "h", "since_ms": 1, "last_seen_ms": 2, "backend": 3},
            {"session": "i", "since_ms": 1, "last_seen_ms": 2, "backend": " DeepSeek "}
        ]})
        .to_string();
        let w = WatchList::from_json(&odd, 10);
        assert_eq!(w.len(), 3);
        assert_eq!(w.get("g").unwrap().backend, None);
        assert_eq!(w.get("h").unwrap().backend, None);
        assert_eq!(w.get("i").unwrap().backend.as_deref(), Some("DeepSeek"));
    }

    #[test]
    fn json_round_trip_and_sanitising() {
        let mut w = WatchList::new();
        w.watch("a", 5 * DAY);
        w.set_info("a", Some("/w"), Some("/t/a.jsonl"), Some("A chat"));
        w.watch("b", 6 * DAY);
        let text = w.to_json();
        let back = WatchList::from_json(&text, 7 * DAY);
        assert_eq!(back, {
            let mut sorted = w.clone();
            sorted.entries.sort_by_key(|e| e.since_ms);
            sorted
        });
        // Expired entries are dropped on load.
        assert_eq!(WatchList::from_json(&text, 21 * DAY).len(), 0);
        assert_eq!(WatchList::from_json(&text, 19 * DAY + DAY / 2).len(), 1);

        // Garbage, the wrong shape and bad entries give an empty or cleaned list.
        assert!(WatchList::from_json("not json", 0).is_empty());
        assert!(WatchList::from_json("[1,2]", 0).is_empty());
        let long_title = "t".repeat(MAX_TITLE_CHARS * 2);
        let messy = json!({"version": 1, "chats": [
            {"session": "", "since_ms": 1, "last_seen_ms": 1},
            {"session": "dup", "since_ms": 1, "last_seen_ms": 1, "title": long_title, "cwd": ""},
            {"session": "dup", "since_ms": 2, "last_seen_ms": 2},
            {"session": "x", "since_ms": 5, "last_seen_ms": 1},
            {"no": "session"}
        ]})
        .to_string();
        let w = WatchList::from_json(&messy, 10);
        // The entry without a session makes the whole file invalid for serde: nothing is kept.
        assert!(w.is_empty());
        let messy = json!({"version": 1, "chats": [
            {"session": "", "since_ms": 1, "last_seen_ms": 1},
            {"session": "dup", "since_ms": 1, "last_seen_ms": 1, "title": long_title, "cwd": ""},
            {"session": "dup", "since_ms": 2, "last_seen_ms": 2},
            {"session": "x", "since_ms": 5, "last_seen_ms": 1, "future_field": true}
        ]})
        .to_string();
        let w = WatchList::from_json(&messy, 10);
        assert_eq!(w.len(), 2);
        let dup = w.get("dup").unwrap();
        assert_eq!(dup.since_ms, 1);
        assert_eq!(
            dup.title.as_ref().map(|t| t.chars().count()),
            Some(MAX_TITLE_CHARS)
        );
        assert_eq!(dup.cwd, None);
        assert_eq!(w.get("x").unwrap().last_seen_ms, 5);

        // A file with more than the cap keeps the most recently active.
        let many: Vec<Value> = (0..MAX_WATCHED + 10)
            .map(|i| json!({"session": format!("s{i}"), "since_ms": i, "last_seen_ms": i}))
            .collect();
        let text = json!({"version": 1, "chats": many}).to_string();
        let w = WatchList::from_json(&text, 100);
        assert_eq!(w.len(), MAX_WATCHED);
        assert!(!w.contains("s0") && w.contains(&format!("s{}", MAX_WATCHED + 9)));
    }

    #[test]
    fn save_and_load_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("watched-chats.json");
        assert!(WatchList::load(&path, 0).is_empty(), "missing file");
        let mut w = WatchList::new();
        w.watch("a", 1000);
        w.set_info("a", Some("/w"), None, Some("T"));
        w.save(&path).unwrap();
        assert_eq!(WatchList::load(&path, 2000), w);
        // Saving again replaces the file; no temp file is left behind.
        w.watch("b", 1500);
        w.save(&path).unwrap();
        assert_eq!(WatchList::load(&path, 2000).len(), 2);
        let names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["watched-chats.json"]);
        // Corrupt or oversized files load as empty.
        std::fs::write(&path, "{ broken").unwrap();
        assert!(WatchList::load(&path, 0).is_empty());
        let big = " ".repeat(usize::try_from(MAX_WATCH_FILE_BYTES).unwrap() + 1);
        std::fs::write(&path, big).unwrap();
        assert!(WatchList::load(&path, 0).is_empty());
        // A directory where the file should be is not a list either.
        assert!(WatchList::load(dir.path(), 0).is_empty());
    }

    #[test]
    fn a_chat_is_taken_off_the_saved_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("watched-chats.json");
        let mut w = WatchList::new();
        w.watch("a", 1000);
        w.watch("b", 1000);
        w.save(&path).unwrap();
        assert!(WatchList::unwatch_in_file(&path, "a", 2000).unwrap());
        let left = WatchList::load(&path, 2000);
        assert!(!left.contains("a") && left.contains("b"));
        assert!(left.is_off("a"), "remembered as turned off");
        // Off already: the file is not touched again.
        assert!(!WatchList::unwatch_in_file(&path, "a", 2100).unwrap());
        assert_eq!(WatchList::load(&path, 2100), left);
        // Not on the list (or no file yet): still remembered, so auto-watch leaves it alone.
        let fresh = dir.path().join("new").join("watched-chats.json");
        assert!(WatchList::unwatch_in_file(&fresh, "zz", 2000).unwrap());
        assert!(WatchList::load(&fresh, 2000).is_off("zz"));
    }

    #[test]
    fn chats_turned_off_are_remembered_until_turned_on_again() {
        let mut w = WatchList::new();
        w.watch("a", 1_000);
        let (entry, changed) = w.turn_off("a", 2_000);
        assert_eq!(entry.map(|e| e.session).as_deref(), Some("a"));
        assert!(changed && w.is_off("a") && !w.contains("a"));
        // Saved and read back (an app restart).
        let back = WatchList::from_json(&w.to_json(), 3_000);
        assert!(back.is_off("a"));
        assert_eq!(back, w);
        // Turned on again: no longer off.
        let mut back = back;
        back.watch("a", 4_000);
        assert!(!back.is_off("a"));
        // At most MAX_OFF, the oldest forgotten; and each only for WATCH_EXPIRY_MS.
        let mut w = WatchList::new();
        for i in 0..MAX_OFF + 3 {
            w.turn_off(&format!("s{i}"), 1_000 + i as u64);
        }
        assert!(!w.is_off("s0") && !w.is_off("s2") && w.is_off("s3"));
        assert!(w.is_off(&format!("s{}", MAX_OFF + 2)));
        let later = WatchList::from_json(&w.to_json(), 1_000 + MAX_OFF as u64 + WATCH_EXPIRY_MS);
        assert!(!later.is_off("s3") && later.is_off(&format!("s{}", MAX_OFF + 2)));
        // Bad ids are not kept; an old file without the field reads as nothing off.
        assert!(!w.turn_off("", 1).1);
        let old = r#"{"version":1,"chats":[]}"#;
        assert!(!WatchList::from_json(old, 0).is_off("a"));
        // An empty off list is not written.
        assert!(!WatchList::new().to_json().contains("\"off\""));
    }

    fn info<'a>(session: &'a str, prompt: Option<&'a str>) -> ChatInfo<'a> {
        ChatInfo {
            session,
            event: "UserPromptSubmit",
            cwd: Some("/w"),
            transcript_path: Some("/t.jsonl"),
            prompt,
            in_subagent: false,
            provider: Provider::ClaudeCode,
            backend: None,
        }
    }

    #[test]
    fn seen_chats_are_recent_first_and_capped() {
        let mut seen = SeenChats::new();
        seen.note(&info("a", Some("first prompt")), 10);
        seen.note(&info("b", None), 20);
        let long = format!("{}\nsecond line", "p".repeat(500));
        seen.note(&info("a", Some(&long)), 30);
        let order: Vec<&str> = seen.recent().map(|c| c.session.as_str()).collect();
        assert_eq!(order, ["a", "b"]);
        let a = seen.get("a").unwrap();
        assert_eq!(a.last_ms, 30);
        assert_eq!(
            a.last_prompt.as_ref().map(|p| p.chars().count()),
            Some(MAX_SEEN_PROMPT_CHARS)
        );
        assert_eq!(a.cwd.as_deref(), Some("/w"));
        seen.note(&info("c", Some("login --password hunter2")), 31);
        assert_eq!(
            seen.get("c").unwrap().last_prompt.as_deref(),
            Some("login --password •••")
        );
        // A subagent's event refreshes the time but not the prompt; a later event without a
        // path keeps the known one.
        let sub = ChatInfo {
            session: "b",
            event: "UserPromptSubmit",
            cwd: None,
            transcript_path: None,
            prompt: Some("task for the subagent"),
            in_subagent: true,
            provider: Provider::ClaudeCode,
            backend: None,
        };
        seen.note(&sub, 40);
        let b = seen.get("b").unwrap();
        assert_eq!((b.last_ms, b.last_prompt.as_deref()), (40, None));
        assert_eq!(b.transcript_path.as_deref(), Some("/t.jsonl"));
        assert_eq!(
            (b.provider, b.backend.as_deref()),
            (Provider::ClaudeCode, None)
        );
        assert_eq!(seen.latest().map(|c| c.session.as_str()), Some("b"));
        // The agent and backend its payloads name are kept, the backend while none is named.
        let codex = ChatInfo {
            provider: Provider::Codex,
            backend: Some("DeepSeek"),
            ..info("b", None)
        };
        seen.note(&codex, 41);
        seen.note(
            &ChatInfo {
                provider: Provider::Codex,
                ..info("b", None)
            },
            42,
        );
        let b = seen.get("b").unwrap();
        assert_eq!(
            (b.provider, b.backend.as_deref()),
            (Provider::Codex, Some("DeepSeek"))
        );

        for i in 0..MAX_SEEN + 5 {
            seen.note(&info(&format!("s{i}"), None), 100 + i as u64);
        }
        assert_eq!(seen.len(), MAX_SEEN);
        assert!(seen.get("a").is_none(), "the oldest are forgotten");
        assert!(seen.remove(&format!("s{}", MAX_SEEN + 4)).is_some());
        assert_eq!(seen.len(), MAX_SEEN - 1);
        seen.clear();
        assert!(seen.is_empty());
    }

    #[test]
    fn watch_without_a_session_targets_the_latest_chat() {
        let mut watched = WatchList::new();
        let mut seen = SeenChats::new();
        assert_eq!(watch_target(true, &watched, &seen), None);
        assert_eq!(watch_target(false, &watched, &seen), None);

        // Only chats not shown yet: `on` takes the latest, `off` has nothing to stop.
        seen.note(&info("old", None), 10);
        seen.note(&info("new", None), 20);
        assert_eq!(watch_target(true, &watched, &seen), Some("new"));
        assert_eq!(watch_target(false, &watched, &seen), None);

        // The latest chat is already shown: `on` keeps it (it does not turn on an older one) and
        // `off` stops it.
        seen.remove("new");
        watched.watch("new", 20);
        watched.touch("new", 30);
        assert_eq!(watch_target(true, &watched, &seen), Some("new"));
        assert_eq!(watch_target(false, &watched, &seen), Some("new"));

        // A shown chat older than an unshown one: `on` takes the newer, `off` the shown one.
        watched.watch("shown-earlier", 5);
        seen.note(&info("old", None), 40);
        assert_eq!(watch_target(true, &watched, &seen), Some("old"));
        assert_eq!(watch_target(false, &watched, &seen), Some("new"));

        // A tie goes to the shown chat.
        watched.touch("new", 40);
        assert_eq!(watch_target(true, &watched, &seen), Some("new"));
    }

    #[test]
    fn pins_and_nicknames_are_kept_and_cleaned() {
        let mut w = WatchList::new();
        w.watch("a", 10);
        w.watch("b", 10);
        assert!(w.set_pinned("a", true));
        assert!(!w.set_pinned("a", true), "no change");
        assert!(!w.set_pinned("nope", true), "not watched");
        assert!(w.set_nickname("b", "  Release notes  "));
        assert!(!w.set_nickname("b", "Release notes"), "same once trimmed");
        let long = "x".repeat(MAX_NICKNAME_CHARS + 10);
        assert!(w.set_nickname("a", &long));
        assert_eq!(
            w.get("a")
                .and_then(|e| e.nickname.as_deref())
                .map(|n| n.chars().count()),
            Some(MAX_NICKNAME_CHARS)
        );

        // Saved and read back.
        let text = w.to_json();
        assert!(text.contains("\"pinned\": true") && text.contains("Release notes"));
        let back = WatchList::from_json(&text, 10);
        assert!(back.get("a").is_some_and(|e| e.pinned));
        assert_eq!(
            back.get("b").and_then(|e| e.nickname.as_deref()),
            Some("Release notes")
        );
        assert!(!back.get("b").is_some_and(|e| e.pinned));

        // An empty name clears it; unpinned and unnamed entries write neither field.
        assert!(w.set_nickname("b", "   "));
        assert!(w.set_pinned("a", false));
        assert!(w.set_nickname("a", ""));
        let text = w.to_json();
        assert!(
            !text.contains("pinned") && !text.contains("nickname"),
            "{text}"
        );

        // Odd values are dropped one by one; the entries still load.
        let odd = r#"{"version":1,"chats":[
            {"session":"a","since_ms":5,"last_seen_ms":5,"pinned":"yes","nickname":7},
            {"session":"b","since_ms":5,"last_seen_ms":5,"pinned":true,"nickname":"  "}]}"#;
        let w = WatchList::from_json(odd, 10);
        assert_eq!(w.len(), 2);
        let a = w.get("a").expect("a");
        assert!(!a.pinned && a.nickname.is_none());
        let b = w.get("b").expect("b");
        assert!(b.pinned && b.nickname.is_none(), "a blank nickname is none");
    }
}
