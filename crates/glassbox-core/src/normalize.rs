//! Raw envelopes → normalised [`Event`]s.
//!
//! INTERFACE CONTRACT (other crates depend on these exact signatures):
//! * `Normalizer::new() -> Normalizer`
//! * `Normalizer::with_file_reader(self, reader: FileReader) -> Normalizer`
//! * `Normalizer::normalize(&mut self, env: &Envelope) -> Vec<Event>`
//! * `pub type FileReader = Box<dyn Fn(&str) -> Option<String> + Send>`
//! * `pub const MAX_INLINE_INPUT_BYTES: usize`
//! * `pub fn summarize_tool_input(tool: &str, input: &Value) -> String`
//! * `pub fn truncate_chars(s: &str, max_chars: usize) -> String`
//!
//! Additional public items: [`MAX_OUTPUT_PREVIEW_CHARS`], [`MAX_COMMAND_OUTPUT_BYTES`],
//! [`MAX_PENDING_RPC`], [`is_glassbox_tool`], [`GLASSBOX_TOOL_PREFIX`].
//!
//! # Mapping rules
//!
//! * [`Source::Hook`] (coding-agent hook payloads, Claude Code's dialect): session key =
//!   `session_id`, origin [`Origin::ClaudeCode`]. The first sight of a session emits
//!   `SessionStart` with the agent and backend the payload names ([`provider::of_payload`]:
//!   Claude Code unless it says otherwise; label = the agent's name, e.g. "Claude Code"). A later
//!   payload that names another agent, or a backend other than the one known, announces the
//!   session again (a `SessionStart` with only the agent): a chat's history, read from a log that
//!   does not name its backend, is followed by live payloads that do. A payload without a backend
//!   keeps the known one, as the watch list does. The first sight of an `agent_id` emits
//!   `SubagentStart`; every event carries
//!   `agent = agent_id`. Tool hooks become `ToolStart`/`ToolEnd` plus domain events (`FileWrite`,
//!   `FileEdit`, `Command`, `CommandOutput`). Calls to GlassBox's own MCP tools
//!   ([`is_glassbox_tool`]) only produce `ToolStart`/`ToolEnd`: their scene/file/preview effects
//!   arrive through [`Source::Mcp`].
//! * [`Source::Mcp`] ([`McpToolPayload`] from `glassbox-mcp`): session `mcp:<pid>`, label =
//!   envelope `server` or "MCP client", origin [`Origin::McpClient`]. Each call yields
//!   `ToolStart`, its domain events and a `ToolEnd`. Tool names are reported as
//!   `mcp__glassbox__<tool>` so they match the names Claude Code uses.
//! * [`Source::Proxy`] (one JSON-RPC message or batch): session `proxy:<server>`, origin
//!   [`Origin::Proxy`]. `tools/call` requests/responses become `ToolStart`/`ToolEnd` (id
//!   `<server>:<jsonrpc id>`, or `<server>@<pid>:<jsonrpc id>` while several proxy processes for
//!   the same server are live; tool `mcp__<server>__<name>`); everything else is `McpMessage`.
//!   In-flight requests are tracked per proxy process (envelope `pid`), so overlapping instances
//!   with the same JSON-RPC ids never complete each other's calls. A `notifications/cancelled`
//!   for a pending `tools/call` ends it (`ok: false`, "cancelled"). The proxy's synthetic
//!   `{"glassbox_proxy_event": "start"|"exit"}` lines (the proxy renames that key in the lines
//!   it mirrors, so only its own carry it) become `SessionStart`/`SessionEnd`; an
//!   `exit` only fails that process's pending calls, and `SessionEnd` is emitted once no other
//!   process for the server is live. An `exit` with `"lost": true` is made by the app's IPC
//!   server when a proxy's connection closed without one (the proxy was killed outright). A
//!   `{"glassbox_proxy_event": "dropped", "id": ...}` marker stands in for a response the proxy
//!   did not mirror whole (too large, or GlassBox was behind) and ends its call. A response that
//!   arrives before its request (or without one) is kept for a few seconds, so a request
//!   mirrored after it is still paired with it.
//! * Claude Code `Stop` always emits `TurnEnd` (after the final `AssistantText` when no
//!   `MessageDisplay` streamed it). `Notification`s of type `permission_prompt` / `idle_prompt`
//!   and `PermissionRequest` become `Attention` (the latter `Allow <tool>: <summary>`); other
//!   notifications stay `Status` lines.
//! * Failed `Write`/`Edit`/`MultiEdit` calls (`PostToolUseFailure`) re-read the file like
//!   successful ones, so an edit shown at `PreToolUse` that never happened is undone.
//! * DeepSeek Harness's lowercase tools (`write`, `edit`, `str_replace_editor`, `bash`, ...) make
//!   the same file and shell events: their kinds come from [`crate::provider::TOOL_KINDS`], and
//!   their inputs' other field names (`path`, `file_text`, `old_str`/`new_str`) are read too.
//!   `str_replace_editor`'s `command` says whether a call writes (`create`), edits
//!   (`str_replace`, `insert`, `undo_edit`) or changes nothing. Its `apply_patch` names the
//!   files it changes in the patch text: each is re-read from disk after the call.
//! * [`Source::Demo`]: hook-shaped payloads (with `hook_event_name`) or MCP-shaped payloads
//!   (with `tool`), normalised like the real thing with [`Origin::Demo`].
//! * [`Source::Otel`]: OTLP/HTTP JSON `ExportLogsServiceRequest`; Claude Code `api_request`
//!   log records become `Usage` (session = the `session.id` attribute, or `telemetry`).
//! * [`Source::Control`]: `reset` becomes `Reset` (and clears the normaliser's own state);
//!   `focus`/`ping`/`watch` and unknown kinds produce nothing.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::io;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::apply_patch;
use crate::event::{
    AttentionKind, Event, EventKind, Level, Origin, SessionKey, TextEdit, ToolDetail,
    language_for_path,
};
use crate::highlight::canonical_language;
use crate::mcp_tools::{
    CodeShowArgs, PreviewWriteArgs, SceneApplyArgs, StatusNoteArgs, TOOL_CODE_SHOW,
    TOOL_PREVIEW_WRITE, TOOL_SCENE_APPLY, TOOL_STATUS_NOTE,
};
use crate::pictures::{self, Image};
use crate::protocol::{ControlPayload, Direction, Envelope, McpToolPayload, Source};
use crate::provider::{self, Provider, ToolKind};
use crate::redact;
use crate::tool_detail;
use crate::transcript::is_own_prompt;

/// Reads a file from disk for the "show the whole file after an edit" feature. Returns `None` if
/// the file is missing, unreadable, binary or larger than the reader's limit.
pub type FileReader = Box<dyn Fn(&str) -> Option<String> + Send>;

/// Reads an image file from disk, when it was written at or after the given time (ms since the
/// Unix epoch); `None` for an older one, and whenever a [`FileReader`] would give none.
pub type ImageReader = Box<dyn Fn(&str, u64) -> Option<Vec<u8>> + Send>;

/// How far before a call's reported start an image it names may have been written (clocks and
/// file systems round).
const IMAGE_SLACK_MS: u64 = 3_000;
/// Most image files remembered per session as named by its Blender calls.
const MAX_BLENDER_PATHS: usize = 32;
/// Most running calls whose start is remembered, for the files they save.
const MAX_BLENDER_CALLS: usize = 256;

/// Tool inputs larger than this are replaced by a truncated preview in `ToolStart.input`
/// (file content is still delivered in full through `FileWrite`).
pub const MAX_INLINE_INPUT_BYTES: usize = 64 * 1024;

/// Longest `ToolEnd.output_preview`, in characters (including the trailing `…` when cut).
pub const MAX_OUTPUT_PREVIEW_CHARS: usize = 400;

/// Largest `CommandOutput.stdout` / `stderr`, in bytes. Longer output keeps its tail.
pub const MAX_COMMAND_OUTPUT_BYTES: usize = 64 * 1024;

/// Most in-flight JSON-RPC requests remembered per normaliser (oldest evicted first).
pub const MAX_PENDING_RPC: usize = 4096;

/// A hook-shaped event GlassBox's log readers make for token usage an agent's log records
/// (fields `model`, `input_tokens`, `output_tokens`, `cache_read_tokens`, `cost_usd`; a missing
/// cost is 0, as for Codex, which reports none). It becomes a `Usage` event.
pub const USAGE_EVENT: &str = "GlassboxUsage";

/// Tool-name prefix GlassBox uses for its own MCP tools on [`Source::Mcp`] events.
pub const GLASSBOX_TOOL_PREFIX: &str = "mcp__glassbox__";

/// Set (`true`) on a `Stop` payload GlassBox makes for a turn the user interrupted (an aborted
/// Codex turn): its `TurnEnd` says `interrupted`.
pub const INTERRUPTED_KEY: &str = "glassbox_interrupted";

/// Sessions remembered for "first sight" detection.
const MAX_TRACKED_SESSIONS: usize = 1024;
/// (session, agent) pairs remembered for "first sight" detection.
const MAX_TRACKED_AGENTS: usize = 4096;
/// (session, agent, tool) queues of open tool calls without a call id.
const MAX_TRACKED_IDLESS: usize = 1024;
/// Most open id-less calls remembered per (session, agent, tool).
const MAX_IDLESS_PER_TOOL: usize = 64;
/// Most messages processed from one JSON-RPC batch.
const MAX_BATCH_ITEMS: usize = 1024;
/// Most `Usage` events produced from one OTLP request.
const MAX_OTEL_RECORDS: usize = 10_000;
/// Longest one-line summary (`ToolStart.summary`, `McpMessage.summary`), in characters.
const MAX_SUMMARY_CHARS: usize = 160;
/// Longest prompt / assistant text / status text carried in one event, in bytes.
const MAX_TEXT_BYTES: usize = 256 * 1024;
/// Longest shell command carried in a `Command` event, in bytes.
const MAX_COMMAND_BYTES: usize = 16 * 1024;
/// Longest `transcript_path` carried on a `SessionStart`, in bytes (longer ones are dropped).
const MAX_PATH_BYTES: usize = 4096;
/// Code-like argument names whose value is streamed into the code panel for proxied tools.
const CODE_ARG_KEYS: [&str; 4] = ["code", "script", "python", "source"];

/// Stateful normaliser (tracks sessions, subagents and in-flight JSON-RPC ids).
pub struct Normalizer {
    file_reader: Option<FileReader>,
    image_reader: Option<ImageReader>,
    /// The image files each session's Blender calls named: when its agent looks at one of them,
    /// that is shown too.
    blender: BoundedMap<String, Vec<String>>,
    /// When a Blender or shell call started, by session and call: only what it wrote since is
    /// its picture.
    blender_calls: BoundedMap<(String, String), u64>,
    /// Sessions already announced with `SessionStart`, with the agent announced for a hook
    /// session.
    sessions: BoundedMap<String, Option<SessionAgent>>,
    /// (session, agent id) pairs already announced with `SubagentStart`, kept after their
    /// `SubagentStop` so a late hook does not start them again.
    agents: BoundedMap<(String, String), AgentSeen>,
    /// Synthesised ids of started tool calls whose hooks carry no `tool_use_id`, oldest first,
    /// per (session, agent id or "", tool name): the call's end takes the oldest, so its start
    /// and end pair up (Codewhale without `DEEPSEEK_TOOL_CALL_ID`).
    idless_calls: BoundedMap<(String, String, String), VecDeque<String>>,
    /// Sessions in which a `MessageDisplay` hook was seen (so `Stop` must not repeat the text).
    message_display: BoundedMap<String, ()>,
    /// In-flight proxied JSON-RPC requests, keyed by (server, proxy pid, request direction,
    /// id JSON).
    pending: BoundedMap<PendingKey, PendingRpc>,
    /// Live proxy process ids per server name (most recent last).
    proxy_pids: HashMap<String, Vec<u32>>,
    /// Proxied responses that matched no pending request, keyed like `pending` (by the direction
    /// of the request they answer), so a request that arrives after its response is paired.
    early_replies: BoundedMap<PendingKey, EarlyReply>,
    /// Counter for synthesised ids.
    next_id: u64,
}

/// A hook session's agent and backend, as announced.
type SessionAgent = (Provider, Option<String>);

/// What the hooks have said about one subagent. Hooks run async, so one can arrive after
/// the agent's `SubagentStop`: that one must not announce the agent again.
#[derive(Clone, Copy, Debug, Default)]
struct AgentSeen {
    /// Its `SubagentStop` was seen.
    stopped: bool,
    /// Its own `SubagentStart` hook was seen (not just a hook carrying its id).
    start_hook: bool,
}

/// (server, proxy pid, request direction, JSON-RPC id as compact JSON).
type PendingKey = (String, u32, Direction, String);

/// Most servers whose proxy processes are tracked.
const MAX_TRACKED_SERVERS: usize = 256;
/// Most live proxy processes remembered per server.
const MAX_PIDS_PER_SERVER: usize = 16;

/// Most unmatched proxied responses remembered for pairing (see [`EarlyReply`]).
const MAX_EARLY_REPLIES: usize = 64;
/// How long (by producer timestamps) an unmatched response waits for its request.
const EARLY_REPLY_PAIR_MS: u64 = 10_000;
/// Largest result kept with an unmatched response (for a research tool's detail).
const MAX_EARLY_RESULT_BYTES: usize = 16 * 1024;

/// A proxied response that matched no pending request. The proxy queues a request for mirroring
/// before forwarding it, so this is rare, but a request can still arrive late (or never, if it
/// was not mirrored).
#[derive(Clone, Debug)]
struct EarlyReply {
    ts_ms: u64,
    ok: bool,
    output_preview: String,
    /// The result, when small enough to keep.
    result: Option<Value>,
}

/// A proxied response: in full, or only what a drop marker says about it.
enum Reply<'a> {
    Full {
        result: &'a Value,
        error: Option<&'a Value>,
    },
    /// A response the proxy did not mirror (`glassbox_proxy_event: "dropped"`).
    Unmirrored {
        error: bool,
        bytes: u64,
        reason: &'a str,
    },
}

/// A proxied request awaiting its response.
#[derive(Clone, Debug)]
struct PendingRpc {
    method: String,
    /// For `tools/call`: (event id, full tool name).
    tool: Option<(String, String)>,
    ts_ms: u64,
    /// For a research tool's `tools/call`: the detail its arguments give, completed by the
    /// response (see [`crate::tool_detail`]).
    research: Option<Box<ToolDetail>>,
    /// For a Blender tool's: the image files its arguments name.
    images: Vec<pictures::Named>,
}

impl Default for Normalizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Normalizer {
    /// Creates a normaliser without a file reader.
    pub fn new() -> Self {
        Self {
            file_reader: None,
            image_reader: None,
            blender: BoundedMap::new(MAX_TRACKED_SESSIONS),
            blender_calls: BoundedMap::new(MAX_BLENDER_CALLS),
            sessions: BoundedMap::new(MAX_TRACKED_SESSIONS),
            agents: BoundedMap::new(MAX_TRACKED_AGENTS),
            idless_calls: BoundedMap::new(MAX_TRACKED_IDLESS),
            message_display: BoundedMap::new(MAX_TRACKED_SESSIONS),
            pending: BoundedMap::new(MAX_PENDING_RPC),
            proxy_pids: HashMap::new(),
            early_replies: BoundedMap::new(MAX_EARLY_REPLIES),
            next_id: 0,
        }
    }

    /// Enables reading edited files from disk after `Edit`/`MultiEdit`/`Write` so the code panel
    /// can show the whole file.
    ///
    /// The paths come from what an agent attempted, not from what it was allowed to do, so the
    /// reader is never called for a path that could leave this machine or open a device (a UNC
    /// share, a `\\?\` or `\\.\` device path, a DOS device name; see
    /// [`crate::paths::is_plain_local_path`]): opening `\\host\share\x` would make Windows
    /// connect to `host` over SMB or WebDAV and offer the user's NTLM credentials.
    pub fn with_file_reader(mut self, reader: FileReader) -> Self {
        self.file_reader = Some(Box::new(move |path: &str| {
            crate::paths::is_plain_local_path(path)
                .then(|| reader(path))
                .flatten()
        }));
        self
    }

    /// Enables reading the images a Blender call saves (see [`crate::pictures`]), under the same
    /// rule for paths as [`Normalizer::with_file_reader`].
    pub fn with_image_reader(mut self, reader: ImageReader) -> Self {
        self.image_reader = Some(Box::new(move |path: &str, since_ms: u64| {
            crate::paths::is_plain_local_path(path)
                .then(|| reader(path, since_ms))
                .flatten()
        }));
        self
    }

    /// The pictures of the Blender call `id`: those in its `result` and the files it saved
    /// (`paths`), written after `since_ms` (`None`: files are not read).
    fn push_pictures(
        &self,
        id: &str,
        result: &Value,
        paths: &[pictures::Named],
        since_ms: Option<u64>,
        out: &mut Out,
    ) {
        let mut found: Vec<(Option<String>, Image)> = Vec::new();
        if let (Some(reader), Some(since)) = (&self.image_reader, since_ms) {
            for named in paths {
                let read = |p: &str| Image::new(reader(p, since)?);
                if let Some((p, image)) = named.iter().find_map(|p| Some((p, read(p)?))) {
                    let name = p.rsplit(['/', '\\']).next().unwrap_or(p);
                    found.push((Some(clip(name, MAX_SUMMARY_CHARS)), image));
                }
            }
        }
        for image in pictures::from_result(result) {
            // A screenshot tool may answer with the very file it saved.
            if !found.iter().any(|(_, i)| *i == image) {
                found.push((None, image));
            }
        }
        for (file, image) in found.into_iter().take(pictures::MAX_PER_CALL) {
            out.push(EventKind::Picture {
                id: id.to_string(),
                file,
                image: image.into(),
            });
        }
    }

    /// The pictures of a hook's finished call, when it is Blender's: a Blender MCP tool, a shell
    /// command that runs Blender, or one its agent opens that such a call named.
    fn hook_pictures(
        &mut self,
        id: &str,
        tool: &str,
        obj: &Map<String, Value>,
        duration_ms: Option<u64>,
        out: &mut Out,
    ) {
        let input = obj.get("tool_input").unwrap_or(&Value::Null);
        let response = obj.get("tool_response").unwrap_or(&Value::Null);
        let session = out.session.as_str().to_string();
        let shell = is_shell_tool(tool)
            && input
                .get("command")
                .is_some_and(|c| c.as_str().is_some_and(pictures::is_blender_command));
        if pictures::is_blender_tool(tool) || shell {
            let paths = pictures::paths_of_call(pictures::paths_in(input), response);
            let mut named = self.blender.remove(&session).unwrap_or_default();
            named.extend(paths.iter().flatten().cloned());
            let skip = named.len().saturating_sub(MAX_BLENDER_PATHS);
            self.blender.insert(session.clone(), named.split_off(skip));
            let started = self
                .blender_calls
                .remove(&(session, id.to_string()))
                .or_else(|| duration_ms.map(|d| out.ts_ms.saturating_sub(d)));
            // A replayed transcript's files are as they are today, not as the call left them.
            let live = obj.get("glassbox_replay").and_then(Value::as_bool) != Some(true);
            // One that does not say when it started has no files that are surely its own.
            let since = started
                .filter(|_| live)
                .map(|t| t.saturating_sub(IMAGE_SLACK_MS));
            self.push_pictures(id, response, &paths, since, out);
        } else if ToolKind::of(tool) == ToolKind::Read
            && let Some(named) = self.blender.get(&session)
            && let Some(path) = ["file_path", "path"]
                .iter()
                .find_map(|k| input.get(k).and_then(Value::as_str))
            && named.iter().any(|n| pictures::same_path(n, path))
        {
            self.push_pictures(id, response, &[], None, out);
        }
    }

    /// Notes when a call that may save pictures starts (see [`Normalizer::hook_pictures`]).
    fn note_blender_start(&mut self, id: &str, tool: &str, input: &Value, out: &Out) {
        if pictures::is_blender_tool(tool)
            || (is_shell_tool(tool)
                && input
                    .get("command")
                    .is_some_and(|c| c.as_str().is_some_and(pictures::is_blender_command)))
        {
            let key = (out.session.as_str().to_string(), id.to_string());
            self.blender_calls.insert(key, out.ts_ms);
        }
    }

    /// Converts one envelope into zero or more events. Never panics on malformed input.
    ///
    /// Unless turned off ([`redact::set_enabled`]), the events' text has its secrets masked
    /// ([`redact::redact_event`]): this is where agent text enters GlassBox, so every panel, the
    /// HUD and the model only ever hold the masked text.
    pub fn normalize(&mut self, env: &Envelope) -> Vec<Event> {
        if !redact::enabled() {
            return self.normalize_raw(env);
        }
        let env_file = redact::payload_touches_env_file(&env.payload);
        let mut events = if env_file && env.payload.get("tool_response").is_some() {
            // A `.env` file read or printed: its lines are masked in the response itself, before
            // a preview flattens them (a file read's result object becomes one line of JSON).
            let mut masked = env.clone();
            if let Some(r) = masked.payload.get_mut("tool_response") {
                redact::redact_value(r, true);
            }
            self.normalize_raw(&masked)
        } else {
            self.normalize_raw(env)
        };
        for e in &mut events {
            redact::redact_event(&mut e.kind, env_file);
        }
        events
    }

    fn normalize_raw(&mut self, env: &Envelope) -> Vec<Event> {
        match env.src {
            Source::Hook => self.hook(env, Origin::ClaudeCode),
            Source::Mcp => self.mcp(env, Origin::McpClient),
            Source::Proxy => self.proxy(env),
            Source::Otel => otel(env),
            Source::Demo => {
                if env.payload.get("hook_event_name").is_some() {
                    self.hook(env, Origin::Demo)
                } else if env.payload.get("tool").is_some() {
                    self.mcp(env, Origin::Demo)
                } else {
                    Vec::new()
                }
            }
            Source::Control => match ControlPayload::deserialize(&env.payload) {
                Ok(ControlPayload::Reset) => {
                    self.reset_state();
                    vec![Event::new(
                        env.ts_ms,
                        Origin::Demo,
                        SessionKey::new("glassbox"),
                        EventKind::Reset,
                    )]
                }
                // `watch` is handled by the app itself (it changes which chats are shown).
                Ok(ControlPayload::Focus | ControlPayload::Ping | ControlPayload::Watch { .. })
                | Err(_) => Vec::new(),
            },
        }
    }

    /// Forgets all sessions, agents and pending requests (after a `Reset`).
    fn reset_state(&mut self) {
        self.sessions.clear();
        self.blender.clear();
        self.blender_calls.clear();
        self.agents.clear();
        self.idless_calls.clear();
        self.message_display.clear();
        self.pending.clear();
        self.proxy_pids.clear();
        self.early_replies.clear();
    }

    fn synth_id(&mut self, prefix: &str) -> String {
        self.next_id = self.next_id.wrapping_add(1);
        format!("{prefix}-{}", self.next_id)
    }

    // ------------------------------------------------------------------------------------------
    // Claude Code hooks
    // ------------------------------------------------------------------------------------------

    fn hook(&mut self, env: &Envelope, origin: Origin) -> Vec<Event> {
        let Some(obj) = env.payload.as_object() else {
            return Vec::new();
        };
        let event_name = str_field(obj, "hook_event_name").unwrap_or("");
        let session_id = str_field(obj, "session_id")
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown")
            .to_string();
        let mut out = Out::new(env.ts_ms, origin, SessionKey::new(session_id.clone()));

        let (provider, backend) = provider::of_payload(&env.payload);
        let announced = self.sessions.get(&session_id).cloned().flatten();
        let backend = backend
            .map(str::to_string)
            .or_else(|| announced.as_ref().and_then(|(_, b)| b.clone()));
        let agent = (provider, backend.clone());
        let changed = announced.as_ref() != Some(&agent);
        if self.sessions.insert(session_id.clone(), Some(agent)) {
            out.push(EventKind::SessionStart {
                cwd: str_field(obj, "cwd").map(str::to_string),
                label: provider.name().to_string(),
                transcript_path: str_field(obj, "transcript_path")
                    .filter(|p| !p.is_empty() && p.len() <= MAX_PATH_BYTES)
                    .map(str::to_string),
                provider: Some(provider),
                backend,
            });
        } else if changed {
            // The agent or backend changed (see the module docs): only those are announced.
            out.push(EventKind::SessionStart {
                cwd: None,
                label: provider.name().to_string(),
                transcript_path: None,
                provider: Some(provider),
                backend,
            });
        }

        if let Some(agent_id) = str_field(obj, "agent_id").filter(|s| !s.is_empty()) {
            out.agent = Some(agent_id.to_string());
            let key = (session_id.clone(), agent_id.to_string());
            let start_hook = event_name == "SubagentStart";
            let announce = match self.agents.get(&key).copied() {
                None => true,
                // A stopped agent starts again only on a second `SubagentStart` of its own (a
                // resumed agent). A late tool hook, or a first `SubagentStart` delivered after
                // the stop, belongs to the run that already ended.
                Some(seen) => seen.stopped && seen.start_hook && start_hook,
            };
            if announce {
                self.agents.insert(
                    key,
                    AgentSeen {
                        stopped: false,
                        start_hook,
                    },
                );
                out.push(EventKind::SubagentStart {
                    agent_id: agent_id.to_string(),
                    agent_type: str_field(obj, "agent_type").map(str::to_string),
                });
            } else if start_hook
                && let Some(seen) = self.agents.get(&key).copied()
                && !seen.start_hook
            {
                self.agents.insert(
                    key,
                    AgentSeen {
                        start_hook: true,
                        ..seen
                    },
                );
            }
        }

        if matches!(event_name, "Stop" | "UserPromptSubmit") {
            // A turn's id-less calls end with it: one whose end hook never came must not take
            // the end of a later call.
            self.idless_calls
                .remove_where(|(s, _, _), _| *s == session_id);
        }

        match event_name {
            "PreToolUse" => self.hook_pre_tool(obj, &mut out),
            "PostToolUse" => self.hook_post_tool(obj, &mut out),
            "PostToolUseFailure" => self.hook_post_tool_failure(obj, &mut out),
            "MessageDisplay" => {
                self.message_display.insert(session_id, ());
                let delta = str_field(obj, "delta").unwrap_or("");
                let final_ = obj.get("final").and_then(Value::as_bool).unwrap_or(false);
                if !delta.is_empty() || final_ {
                    out.push(EventKind::AssistantText {
                        message_id: str_field(obj, "message_id").map(str::to_string),
                        text: clip_bytes(delta, MAX_TEXT_BYTES),
                        final_,
                    });
                }
            }
            "Stop" => {
                if !self.message_display.contains(&session_id) {
                    let text = str_field(obj, "last_assistant_message").unwrap_or("");
                    if !text.trim().is_empty() {
                        out.push(EventKind::AssistantText {
                            message_id: None,
                            text: clip_bytes(text, MAX_TEXT_BYTES),
                            final_: true,
                        });
                    }
                }
                out.push(EventKind::TurnEnd {
                    stop_hook_active: obj
                        .get("stop_hook_active")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    // An aborted Codex turn (see `crate::codex`).
                    interrupted: obj.get(INTERRUPTED_KEY).and_then(Value::as_bool) == Some(true),
                });
            }
            "UserPromptSubmit" => {
                if let Some(prompt) = str_field(obj, "prompt") {
                    out.push(if is_own_prompt(prompt) {
                        EventKind::Resumed
                    } else {
                        EventKind::UserPrompt {
                            text: clip_bytes(prompt, MAX_TEXT_BYTES),
                        }
                    });
                }
            }
            "Notification" => {
                let message = str_field(obj, "message").unwrap_or("").trim();
                let text = match str_field(obj, "title").map(str::trim) {
                    Some(title) if !title.is_empty() && title != message && !message.is_empty() => {
                        format!("{title}: {message}")
                    }
                    _ => message.to_string(),
                };
                let attention = match str_field(obj, "notification_type") {
                    Some("permission_prompt") => {
                        Some((AttentionKind::Permission, "Claude needs your permission"))
                    }
                    Some("idle_prompt") => Some((AttentionKind::Idle, "Waiting for your input")),
                    _ => None,
                };
                if let Some((kind, fallback)) = attention {
                    let text = if text.is_empty() { fallback } else { &text };
                    out.push(EventKind::Attention {
                        kind,
                        text: clip_bytes(text, MAX_TEXT_BYTES),
                    });
                } else if !text.is_empty() {
                    out.push(EventKind::Status {
                        text: clip_bytes(&text, MAX_TEXT_BYTES),
                        level: Level::Info,
                    });
                }
            }
            "PermissionRequest" => {
                let tool = str_field(obj, "tool_name")
                    .filter(|t| !t.is_empty())
                    .unwrap_or("a tool");
                let input = obj.get("tool_input").unwrap_or(&Value::Null);
                let summary = summarize_tool_input(tool, input);
                let text = if summary.is_empty() {
                    format!("Allow {tool}")
                } else {
                    format!("Allow {tool}: {summary}")
                };
                out.push(EventKind::Attention {
                    kind: AttentionKind::Permission,
                    text: clip(&text, MAX_SUMMARY_CHARS),
                });
            }
            "SessionEnd" => {
                out.push(EventKind::SessionEnd {
                    reason: str_field(obj, "reason").map(str::to_string),
                });
                self.forget_session(&session_id);
            }
            "SubagentStop" => {
                if let Some(agent_id) = str_field(obj, "agent_id").filter(|s| !s.is_empty()) {
                    out.push(EventKind::SubagentStop {
                        agent_id: agent_id.to_string(),
                    });
                    let key = (session_id.clone(), agent_id.to_string());
                    let seen = self.agents.get(&key).copied().unwrap_or_default();
                    self.agents.insert(
                        key,
                        AgentSeen {
                            stopped: true,
                            ..seen
                        },
                    );
                }
            }
            USAGE_EVENT => out.push(EventKind::Usage {
                model: str_field(obj, "model").map(str::to_string),
                input_tokens: u64_field(obj, "input_tokens").unwrap_or(0),
                output_tokens: u64_field(obj, "output_tokens").unwrap_or(0),
                cache_read_tokens: u64_field(obj, "cache_read_tokens").unwrap_or(0),
                cost_usd: obj
                    .get("cost_usd")
                    .and_then(Value::as_f64)
                    .filter(|c| c.is_finite() && *c >= 0.0)
                    .unwrap_or(0.0),
            }),
            // SessionStart and SubagentStart were handled by the first-sight logic above; every
            // other hook event (PreCompact, ...) produces nothing.
            _ => {}
        }
        out.events
    }

    fn forget_session(&mut self, session_id: &str) {
        self.sessions.remove(&session_id.to_string());
        self.message_display.remove(&session_id.to_string());
        self.agents.remove_where(|(s, _), _| s == session_id);
        self.idless_calls
            .remove_where(|(s, _, _), _| s == session_id);
    }

    /// The hook's `tool_use_id`. Without one, a start gets a new id and an end takes the id of
    /// the oldest open id-less call of the same tool (in the same session and agent), so the
    /// two pair up; an end with no such call gets a new id.
    fn tool_use_id(&mut self, obj: &Map<String, Value>, start: bool) -> String {
        if let Some(id) = str_field(obj, "tool_use_id").filter(|s| !s.is_empty()) {
            return id.to_string();
        }
        let key = (
            str_field(obj, "session_id")
                .filter(|s| !s.is_empty())
                .unwrap_or("unknown")
                .to_string(),
            str_field(obj, "agent_id").unwrap_or("").to_string(),
            str_field(obj, "tool_name").unwrap_or("unknown").to_string(),
        );
        let mut open = self.idless_calls.remove(&key).unwrap_or_default();
        let id = if start {
            let id = self.synth_id("tool");
            if open.len() >= MAX_IDLESS_PER_TOOL {
                open.pop_front();
            }
            open.push_back(id.clone());
            id
        } else {
            match open.pop_front() {
                Some(id) => id,
                None => self.synth_id("tool"),
            }
        };
        if !open.is_empty() {
            self.idless_calls.insert(key, open);
        }
        id
    }

    fn hook_pre_tool(&mut self, obj: &Map<String, Value>, out: &mut Out) {
        let tool = str_field(obj, "tool_name").unwrap_or("unknown").to_string();
        let input = obj.get("tool_input").unwrap_or(&Value::Null);
        let id = self.tool_use_id(obj, true);
        out.push(EventKind::ToolStart {
            id: id.clone(),
            tool: tool.clone(),
            summary: summarize_tool_input(&tool, input),
            input: truncate_value(input, MAX_INLINE_INPUT_BYTES),
        });
        if is_glassbox_tool(&tool) {
            return;
        }
        self.note_blender_start(&id, &tool, input, out);
        if tool == apply_patch::TOOL {
            patch_events(input, str_field(obj, "cwd"), out);
            return;
        }
        let Some(input) = input.as_object() else {
            return;
        };
        // By kind, then by the input's shape: a list of `edits` (`MultiEdit`) or one
        // `old_string`/`new_string` pair (`Edit`); `NotebookEdit` has neither.
        match input_kind(&tool, input) {
            ToolKind::Write => {
                if let (Some(path), Some(content)) = (
                    first_str(input, &PATH_KEYS),
                    first_str(input, &CONTENT_KEYS),
                ) {
                    out.push(EventKind::FileWrite {
                        path: path.to_string(),
                        content: content.into(),
                        language: language_for_path(path).to_string(),
                        preview_root: None,
                    });
                }
            }
            ToolKind::Edit if !input.contains_key("edits") => {
                if let (Some(path), Some(edit)) = (first_str(input, &PATH_KEYS), text_edit(input)) {
                    out.push(EventKind::FileEdit {
                        path: path.to_string(),
                        edits: vec![edit],
                        language: language_for_path(path).to_string(),
                    });
                }
            }
            ToolKind::Edit => {
                let path = str_field(input, "file_path");
                let edits: Vec<TextEdit> = input
                    .get("edits")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_object)
                            .filter_map(text_edit)
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(path) = path
                    && !edits.is_empty()
                {
                    out.push(EventKind::FileEdit {
                        path: path.to_string(),
                        edits,
                        language: language_for_path(path).to_string(),
                    });
                }
            }
            ToolKind::Shell => {
                if let Some(command) = str_field(input, "command") {
                    out.push(EventKind::Command {
                        id,
                        command: clip_bytes(command, MAX_COMMAND_BYTES),
                        description: str_field(input, "description")
                            .filter(|d| !d.is_empty())
                            .map(str::to_string),
                    });
                }
            }
            _ => {}
        }
    }

    fn hook_post_tool(&mut self, obj: &Map<String, Value>, out: &mut Out) {
        let tool = str_field(obj, "tool_name").unwrap_or("unknown").to_string();
        let id = self.tool_use_id(obj, false);
        let response = obj.get("tool_response").unwrap_or(&Value::Null);
        let duration_ms = u64_field(obj, "duration_ms");
        let own = is_glassbox_tool(&tool);

        if !own
            && is_shell_tool(&tool)
            && let Some(kind) = command_output(&id, response)
        {
            out.push(kind);
        }

        if !own {
            self.reread_edited_file(&tool, obj, response, out);
            self.hook_pictures(&id, &tool, obj, duration_ms, out);
        }

        let input = obj.get("tool_input").unwrap_or(&Value::Null);
        let detail = if own {
            None
        } else {
            tool_detail::extract(&tool, input, response).map(Arc::new)
        };
        let mut ok = true;
        let mut preview = output_preview(response);
        if let Some(d) = &detail {
            // A fetch whose result reports a failure (an HTTP error, an error string) failed.
            if let Some(error) = d.error() {
                ok = false;
                preview = clip(error, MAX_OUTPUT_PREVIEW_CHARS);
            } else if let ToolDetail::Search(s) = d.as_ref()
                && response.is_object()
            {
                preview = search_preview(s);
            }
        }
        let duration_ms = duration_ms.or_else(|| detail.as_deref().and_then(detail_duration));
        out.push(EventKind::ToolEnd {
            id,
            tool,
            ok,
            output_preview: preview,
            duration_ms,
            detail,
        });
    }

    /// After `Write`/`Edit`/`MultiEdit` (successful or not), emits the file's real content from
    /// disk when a file reader is set. File changes are shown at `PreToolUse`, before the tool
    /// runs, so this both completes snippet-only edits and undoes edits that never happened.
    ///
    /// A replayed transcript (`glassbox_replay` in the payload) is never completed from disk:
    /// the file there is as it is today, not as the session left it. A successful `Edit` /
    /// `MultiEdit` is completed from what the transcript recorded instead (the file before the
    /// edit, `originalFile`, with the edit applied). A replayed call that failed or was denied
    /// emits nothing here: with no re-read after it, the model takes back the change it showed
    /// at `PreToolUse` (see `crate::model`).
    fn reread_edited_file(
        &self,
        tool: &str,
        obj: &Map<String, Value>,
        response: &Value,
        out: &mut Out,
    ) {
        if tool == apply_patch::TOOL {
            // Codex's and DeepSeek Harness's `apply_patch` alike.
            self.reread_patched_files(obj, out);
            return;
        }
        let input = obj.get("tool_input").and_then(Value::as_object);
        let harness_change = input.is_some_and(|i| {
            matches!(
                input_kind(tool, i),
                ToolKind::Write | ToolKind::Edit if HARNESS_FILE_TOOLS.contains(&tool)
            )
        });
        if !matches!(tool, "Write" | "Edit" | "MultiEdit") && !harness_change {
            return;
        }
        if obj.get("glassbox_replay").and_then(Value::as_bool) == Some(true) {
            if let Some((path, content)) = recorded_edit_result(tool, obj, response) {
                out.push(EventKind::FileWrite {
                    language: language_for_path(&path).to_string(),
                    path,
                    content: content.into(),
                    preview_root: None,
                });
            }
            return;
        }
        let Some(reader) = &self.file_reader else {
            return;
        };
        let path = input
            .and_then(|i| first_str(i, &PATH_KEYS))
            .or_else(|| response.as_object().and_then(|r| str_field(r, "filePath")));
        if let Some(path) = path
            && let Some(content) = reader(path)
        {
            out.push(EventKind::FileWrite {
                path: path.to_string(),
                content: content.into(),
                language: language_for_path(path).to_string(),
                preview_root: None,
            });
        }
    }

    /// After an `apply_patch` call (Codex's or DeepSeek Harness's), live, emits each file it
    /// added or changed as it is on disk now (see [`Self::reread_edited_file`] and
    /// [`apply_patch::changed_paths`]; relative paths are the call's folder's, and are skipped
    /// when the call has none); a replayed one is left as its `PreToolUse` showed it.
    fn reread_patched_files(&self, obj: &Map<String, Value>, out: &mut Out) {
        if obj.get("glassbox_replay").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let (Some(reader), Some(text)) = (
            &self.file_reader,
            obj.get("tool_input").and_then(apply_patch::patch_text),
        ) else {
            return;
        };
        let cwd = str_field(obj, "cwd");
        for changed in apply_patch::changed_paths(text) {
            let path = apply_patch::resolve(cwd, &changed);
            // A relative path with no folder to resolve it in would be read from GlassBox's
            // own working directory: some other project's file, never this call's.
            if !apply_patch::is_absolute(&path) {
                continue;
            }
            if let Some(content) = reader(&path) {
                out.push(EventKind::FileWrite {
                    language: language_for_path(&path).to_string(),
                    path,
                    content: content.into(),
                    preview_root: None,
                });
            }
        }
    }

    fn hook_post_tool_failure(&mut self, obj: &Map<String, Value>, out: &mut Out) {
        let tool = str_field(obj, "tool_name").unwrap_or("unknown").to_string();
        let id = self.tool_use_id(obj, false);
        if !is_glassbox_tool(&tool) {
            self.reread_edited_file(&tool, obj, &Value::Null, out);
        }
        let error = match obj.get("error") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => "tool failed".to_string(),
            Some(other) => compact_json(other, MAX_OUTPUT_PREVIEW_CHARS * 4),
        };
        let interrupted = obj
            .get("is_interrupt")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_glassbox_tool(&tool) && is_shell_tool(&tool) {
            out.push(EventKind::CommandOutput {
                id: id.clone(),
                stdout: String::new(),
                stderr: tail_bytes(&error, MAX_COMMAND_OUTPUT_BYTES),
                exit_code: parse_exit_code(&error),
                interrupted,
            });
        }
        let detail = if is_glassbox_tool(&tool) {
            None
        } else {
            let input = obj.get("tool_input").unwrap_or(&Value::Null);
            tool_detail::extract_failure(&tool, input, &error).map(Arc::new)
        };
        out.push(EventKind::ToolEnd {
            id,
            tool,
            ok: false,
            output_preview: clip(error.trim(), MAX_OUTPUT_PREVIEW_CHARS),
            duration_ms: u64_field(obj, "duration_ms"),
            detail,
        });
        // Claude Code runs no `Stop` when the user interrupts (Esc): the main agent's
        // interrupted call is the only sign that its turn is over. A subagent's interrupted
        // call is followed by the main agent's (its `Task` call).
        if interrupted && str_field(obj, "agent_id").is_none_or(str::is_empty) {
            out.push(EventKind::TurnEnd {
                stop_hook_active: false,
                interrupted: true,
            });
        }
    }

    // ------------------------------------------------------------------------------------------
    // GlassBox MCP tool calls
    // ------------------------------------------------------------------------------------------

    fn mcp(&mut self, env: &Envelope, origin: Origin) -> Vec<Event> {
        let session = format!("mcp:{}", env.pid);
        let label = env
            .server
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("MCP client")
            .to_string();
        let mut out = Out::new(env.ts_ms, origin, SessionKey::new(session.clone()));
        if self.sessions.insert(session, None) {
            out.push(EventKind::SessionStart {
                cwd: None,
                label,
                transcript_path: None,
                provider: None,
                backend: None,
            });
        }
        let Ok(payload) = McpToolPayload::deserialize(&env.payload) else {
            return out.events;
        };
        let id = self.synth_id(&format!("mcp:{}", env.pid));
        let tool = format!("{GLASSBOX_TOOL_PREFIX}{}", payload.tool);
        let mut shown_input = payload.arguments.clone();
        if let Some(o) = shown_input.as_object_mut() {
            o.remove("_root");
            o.remove("_open");
        }
        out.push(EventKind::ToolStart {
            id: id.clone(),
            tool: tool.clone(),
            summary: summarize_tool_input(&tool, &shown_input),
            input: truncate_value(&shown_input, MAX_INLINE_INPUT_BYTES),
        });
        let result = glassbox_tool_events(&payload.tool, &payload.arguments, &mut out);
        let (ok, output_preview) = match result {
            Ok(p) => (true, p),
            Err(e) => (false, clip(&e, MAX_OUTPUT_PREVIEW_CHARS)),
        };
        out.push(EventKind::ToolEnd {
            id,
            tool,
            ok,
            output_preview,
            duration_ms: None,
            detail: None,
        });
        out.events
    }

    // ------------------------------------------------------------------------------------------
    // Proxied JSON-RPC
    // ------------------------------------------------------------------------------------------

    fn proxy(&mut self, env: &Envelope) -> Vec<Event> {
        let server = env
            .server
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown")
            .to_string();
        let session = format!("proxy:{server}");
        let label = format!("proxy: {server}");
        let pid = env.pid;
        let mut out = Out::new(env.ts_ms, Origin::Proxy, SessionKey::new(session.clone()));

        if let Some(kind) = env
            .payload
            .get("glassbox_proxy_event")
            .and_then(Value::as_str)
        {
            match kind {
                "start" => {
                    self.note_proxy_pid(&server, pid);
                    self.sessions.insert(session, None);
                    out.push(EventKind::SessionStart {
                        cwd: None,
                        label,
                        transcript_path: None,
                        provider: None,
                        backend: None,
                    });
                }
                "exit" => {
                    // Made by the app when the proxy's connection closed without an exit event.
                    let lost = env.payload.get("lost").and_then(Value::as_bool) == Some(true);
                    let why = if lost {
                        "proxy stopped before the server responded"
                    } else {
                        "server exited before responding"
                    };
                    let flushed = self
                        .pending
                        .remove_where(|(s, p, _, _), _| *s == server && *p == pid);
                    self.early_replies
                        .remove_where(|(s, p, _, _), _| *s == server && *p == pid);
                    for (_, p) in flushed {
                        if let Some((id, tool)) = p.tool {
                            out.push(EventKind::ToolEnd {
                                id,
                                tool,
                                ok: false,
                                output_preview: why.to_string(),
                                duration_ms: Some(env.ts_ms.saturating_sub(p.ts_ms)),
                                detail: failed_detail(p.research, why),
                            });
                        }
                    }
                    // Another process for the same server (e.g. a restart that overlapped the
                    // old one) keeps the session alive.
                    if self.forget_proxy_pid(&server, pid) {
                        let reason = match env.payload.get("code").and_then(Value::as_i64) {
                            Some(code) => format!("exit code {code}"),
                            None if lost => "proxy stopped".to_string(),
                            None => "exited".to_string(),
                        };
                        out.push(EventKind::SessionEnd {
                            reason: Some(reason),
                        });
                        self.sessions.remove(&session);
                    }
                }
                "dropped" => {
                    self.note_proxy_pid(&server, pid);
                    if self.sessions.insert(session, None) {
                        out.push(EventKind::SessionStart {
                            cwd: None,
                            label,
                            transcript_path: None,
                            provider: None,
                            backend: None,
                        });
                    }
                    let p = &env.payload;
                    if let Some(id) = p.get("id").filter(|v| v.is_number() || v.is_string()) {
                        let rpc = Rpc {
                            server: &server,
                            pid,
                            dir: env.dir,
                            ts_ms: env.ts_ms,
                        };
                        let reply = Reply::Unmirrored {
                            error: p.get("error").and_then(Value::as_bool) == Some(true),
                            bytes: p.get("bytes").and_then(Value::as_u64).unwrap_or(0),
                            reason: p.get("reason").and_then(Value::as_str).unwrap_or(""),
                        };
                        let dir = env.dir.unwrap_or(Direction::ServerToClient);
                        self.proxy_reply(&rpc, dir, id, &reply, &mut out);
                    }
                }
                _ => {}
            }
            return out.events;
        }

        self.note_proxy_pid(&server, pid);
        if self.sessions.insert(session, None) {
            out.push(EventKind::SessionStart {
                cwd: None,
                label,
                transcript_path: None,
                provider: None,
                backend: None,
            });
        }

        let rpc = Rpc {
            server: &server,
            pid,
            dir: env.dir,
            ts_ms: env.ts_ms,
        };
        match &env.payload {
            Value::Array(items) => {
                for item in items.iter().take(MAX_BATCH_ITEMS) {
                    self.proxy_message(&rpc, item, &mut out);
                }
            }
            Value::String(_) => out.push(EventKind::McpMessage {
                server: server.clone(),
                direction: env.dir.unwrap_or(Direction::ServerToClient),
                method: None,
                summary: "non-JSON line".to_string(),
            }),
            other => self.proxy_message(&rpc, other, &mut out),
        }
        out.events
    }

    /// Records `pid` as a live proxy process for `server`.
    fn note_proxy_pid(&mut self, server: &str, pid: u32) {
        if !self.proxy_pids.contains_key(server) && self.proxy_pids.len() >= MAX_TRACKED_SERVERS {
            // Forget servers without a live session first, else an arbitrary one.
            let victim = self
                .proxy_pids
                .keys()
                .find(|s| !self.sessions.contains(&format!("proxy:{s}")))
                .or_else(|| self.proxy_pids.keys().next())
                .cloned();
            if let Some(v) = victim {
                self.proxy_pids.remove(&v);
            }
        }
        let pids = self.proxy_pids.entry(server.to_string()).or_default();
        if !pids.contains(&pid) {
            pids.push(pid);
            if pids.len() > MAX_PIDS_PER_SERVER {
                pids.remove(0);
            }
        }
    }

    /// Forgets `pid` for `server`; returns true if no live process for the server remains.
    fn forget_proxy_pid(&mut self, server: &str, pid: u32) -> bool {
        let Some(pids) = self.proxy_pids.get_mut(server) else {
            return true;
        };
        pids.retain(|p| *p != pid);
        if pids.is_empty() {
            self.proxy_pids.remove(server);
            true
        } else {
            false
        }
    }

    /// Event id for a proxied tool call: `<server>:<id>`, qualified with the proxy pid while more
    /// than one process for the server is live (their JSON-RPC ids overlap).
    fn proxy_event_id(&self, rpc: &Rpc<'_>, id: &Value) -> String {
        let shared = self
            .proxy_pids
            .get(rpc.server)
            .is_some_and(|pids| pids.len() > 1);
        if shared {
            format!("{}@{}:{}", rpc.server, rpc.pid, id_display(id))
        } else {
            format!("{}:{}", rpc.server, id_display(id))
        }
    }

    fn proxy_message(&mut self, rpc: &Rpc<'_>, msg: &Value, out: &mut Out) {
        let (server, ts_ms) = (rpc.server, rpc.ts_ms);
        let dir = rpc.dir;
        let Some(obj) = msg.as_object() else {
            out.push(EventKind::McpMessage {
                server: server.to_string(),
                direction: dir.unwrap_or(Direction::ServerToClient),
                method: None,
                summary: "invalid JSON-RPC message".to_string(),
            });
            return;
        };
        let method = str_field(obj, "method");
        let id = obj.get("id").filter(|v| !v.is_null());
        // Without an explicit direction, requests/notifications are assumed to come from the
        // client and responses from the server (the common case).
        let dir = dir.unwrap_or(if method.is_some() {
            Direction::ClientToServer
        } else {
            Direction::ServerToClient
        });
        let params = obj.get("params").unwrap_or(&Value::Null);

        match (method, id) {
            (Some(method), Some(id)) => {
                let id_key = compact_json(id, 256);
                if method == "tools/call" && dir == Direction::ClientToServer {
                    let name = params
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("unknown");
                    let empty = Value::Object(Map::new());
                    let args = params.get("arguments").unwrap_or(&empty);
                    let event_id = self.proxy_event_id(rpc, id);
                    let tool = format!("mcp__{server}__{name}");
                    out.push(EventKind::ToolStart {
                        id: event_id.clone(),
                        tool: tool.clone(),
                        summary: summarize_tool_input(&tool, args),
                        input: truncate_value(args, MAX_INLINE_INPUT_BYTES),
                    });
                    if let Some((key, code)) = find_code_arg(args) {
                        let language = guess_code_language(server, name, key, args);
                        out.push(EventKind::FileWrite {
                            path: format!("{server}/{name}.{}", extension_for(language)),
                            content: code.into(),
                            language: language.to_string(),
                            preview_root: None,
                        });
                    }
                    let research = tool_detail::from_input(&tool, args).map(Box::new);
                    let images = if pictures::is_blender_tool(&tool) {
                        pictures::paths_in(args)
                    } else {
                        Vec::new()
                    };
                    let key = (server.to_string(), rpc.pid, dir, id_key);
                    if let Some(reply) = self.take_early_reply(&key, ts_ms) {
                        // Its response was mirrored first: the call is already over.
                        if pictures::is_blender_tool(&tool) {
                            let result = reply.result.as_ref().unwrap_or(&Value::Null);
                            let images = pictures::paths_of_call(images, result);
                            let since = ts_ms.min(reply.ts_ms).saturating_sub(IMAGE_SLACK_MS);
                            self.push_pictures(&event_id, result, &images, Some(since), out);
                        }
                        let detail = match (reply.ok, research) {
                            (true, r) => r.map(|r| {
                                let result = reply.result.as_ref().unwrap_or(&Value::Null);
                                Arc::new(tool_detail::complete(*r, &tool, result))
                            }),
                            (false, r) => failed_detail(r, &reply.output_preview),
                        };
                        out.push(EventKind::ToolEnd {
                            id: event_id,
                            tool,
                            ok: reply.ok,
                            output_preview: reply.output_preview,
                            duration_ms: Some(reply.ts_ms.saturating_sub(ts_ms)),
                            detail,
                        });
                        return;
                    }
                    self.pending.insert(
                        key,
                        PendingRpc {
                            method: method.to_string(),
                            tool: Some((event_id, tool)),
                            ts_ms,
                            research,
                            images,
                        },
                    );
                } else {
                    out.push(EventKind::McpMessage {
                        server: server.to_string(),
                        direction: dir,
                        method: Some(method.to_string()),
                        summary: clip(&request_summary(method, params), MAX_SUMMARY_CHARS),
                    });
                    let key = (server.to_string(), rpc.pid, dir, id_key);
                    if self.take_early_reply(&key, ts_ms).is_some() {
                        return;
                    }
                    self.pending.insert(
                        key,
                        PendingRpc {
                            method: method.to_string(),
                            tool: None,
                            ts_ms,
                            research: None,
                            images: Vec::new(),
                        },
                    );
                }
            }
            (Some(method), None) => {
                out.push(EventKind::McpMessage {
                    server: server.to_string(),
                    direction: dir,
                    method: Some(method.to_string()),
                    summary: clip(&notification_summary(method, params), MAX_SUMMARY_CHARS),
                });
                if method == "notifications/cancelled" {
                    self.cancel_pending(rpc, dir, params, out);
                }
            }
            (None, Some(id)) => {
                let reply = Reply::Full {
                    result: obj.get("result").unwrap_or(&Value::Null),
                    error: obj.get("error").filter(|e| !e.is_null()),
                };
                self.proxy_reply(rpc, dir, id, &reply, out);
            }
            (None, None) => {
                let summary = match obj.get("error").filter(|e| !e.is_null()) {
                    Some(e) => rpc_error_text(e),
                    None => "invalid JSON-RPC message".to_string(),
                };
                out.push(EventKind::McpMessage {
                    server: server.to_string(),
                    direction: dir,
                    method: None,
                    summary: clip(&summary, MAX_SUMMARY_CHARS),
                });
            }
        }
    }
}

/// Where a proxied message came from.
struct Rpc<'a> {
    server: &'a str,
    /// The proxy process (envelope `pid`).
    pid: u32,
    dir: Option<Direction>,
    ts_ms: u64,
}

impl Normalizer {
    /// Handles a proxied response travelling in `dir`: ends the pending request it answers, or
    /// shows it as a message (and keeps it briefly in case its request is mirrored after it).
    fn proxy_reply(
        &mut self,
        rpc: &Rpc<'_>,
        dir: Direction,
        id: &Value,
        reply: &Reply<'_>,
        out: &mut Out,
    ) {
        let server = rpc.server;
        let request_dir = match dir {
            Direction::ClientToServer => Direction::ServerToClient,
            Direction::ServerToClient => Direction::ClientToServer,
        };
        let key = (
            server.to_string(),
            rpc.pid,
            request_dir,
            compact_json(id, 256),
        );
        let pending = self.pending.remove(&key);
        // Whether it succeeded, and its output preview (only worked out when a call needs it).
        let outcome = || match *reply {
            Reply::Full { result, error } => {
                let is_error = result
                    .get("isError")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let preview = match error {
                    Some(e) => clip(&rpc_error_text(e), MAX_OUTPUT_PREVIEW_CHARS),
                    None => clip(&mcp_result_text(result), MAX_OUTPUT_PREVIEW_CHARS),
                };
                (error.is_none() && !is_error, preview)
            }
            Reply::Unmirrored {
                error,
                bytes,
                reason,
            } => (!error, unmirrored_text(error, bytes, reason)),
        };
        let result = match *reply {
            Reply::Full { result, .. } => result,
            Reply::Unmirrored { .. } => &Value::Null,
        };
        match pending {
            Some(PendingRpc {
                tool: Some((event_id, tool)),
                ts_ms: started,
                research,
                images,
                ..
            }) => {
                if pictures::is_blender_tool(&tool) {
                    let images = pictures::paths_of_call(images, result);
                    let since = started.saturating_sub(IMAGE_SLACK_MS);
                    self.push_pictures(&event_id, result, &images, Some(since), out);
                }
                let (ok, output_preview) = outcome();
                let detail = if ok {
                    research.map(|r| Arc::new(tool_detail::complete(*r, &tool, result)))
                } else {
                    failed_detail(research, &output_preview)
                };
                out.push(EventKind::ToolEnd {
                    id: event_id,
                    tool,
                    ok,
                    output_preview,
                    duration_ms: Some(rpc.ts_ms.saturating_sub(started)),
                    detail,
                });
            }
            other => {
                let matched = other.is_some();
                let method = other.map(|p| p.method);
                let summary = match *reply {
                    Reply::Full { error: Some(e), .. } => rpc_error_text(e),
                    Reply::Full { result, .. } => response_summary(method.as_deref(), result),
                    Reply::Unmirrored {
                        error,
                        bytes,
                        reason,
                    } => unmirrored_text(error, bytes, reason),
                };
                out.push(EventKind::McpMessage {
                    server: server.to_string(),
                    direction: dir,
                    method,
                    summary: clip(&summary, MAX_SUMMARY_CHARS),
                });
                if !matched {
                    let (ok, output_preview) = outcome();
                    let result = (json_len(result) <= MAX_EARLY_RESULT_BYTES && !result.is_null())
                        .then(|| result.clone());
                    self.early_replies.insert(
                        key,
                        EarlyReply {
                            ts_ms: rpc.ts_ms,
                            ok,
                            output_preview,
                            result,
                        },
                    );
                }
            }
        }
    }

    /// Takes the response kept for the request `key` sent at `ts_ms`, if it arrived recently.
    fn take_early_reply(&mut self, key: &PendingKey, ts_ms: u64) -> Option<EarlyReply> {
        let reply = self.early_replies.remove(key)?;
        (reply.ts_ms.abs_diff(ts_ms) <= EARLY_REPLY_PAIR_MS).then_some(reply)
    }

    /// Handles `notifications/cancelled`: the request it names gets no response (MCP says the
    /// receiver should not answer), so a pending `tools/call` is ended here as failed. The
    /// cancellation travels in the same direction as the request it cancels. If a response
    /// still arrives later it is shown as an ordinary message.
    fn cancel_pending(&mut self, rpc: &Rpc<'_>, dir: Direction, params: &Value, out: &mut Out) {
        let Some(request_id) = params.get("requestId").filter(|v| !v.is_null()) else {
            return;
        };
        let key = (
            rpc.server.to_string(),
            rpc.pid,
            dir,
            compact_json(request_id, 256),
        );
        let Some(pending) = self.pending.remove(&key) else {
            return;
        };
        if let Some((id, tool)) = pending.tool {
            let output_preview = match params
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|r| !r.is_empty())
            {
                Some(reason) => clip(&format!("cancelled: {reason}"), MAX_OUTPUT_PREVIEW_CHARS),
                None => "cancelled".to_string(),
            };
            out.push(EventKind::ToolEnd {
                id,
                tool,
                ok: false,
                detail: failed_detail(pending.research, &output_preview),
                output_preview,
                duration_ms: Some(rpc.ts_ms.saturating_sub(pending.ts_ms)),
            });
        }
    }
}

// ----------------------------------------------------------------------------------------------
// Event building helpers
// ----------------------------------------------------------------------------------------------

/// Collects events that share a timestamp, origin, session and agent.
struct Out {
    ts_ms: u64,
    origin: Origin,
    session: SessionKey,
    agent: Option<String>,
    events: Vec<Event>,
}

impl Out {
    fn new(ts_ms: u64, origin: Origin, session: SessionKey) -> Self {
        Self {
            ts_ms,
            origin,
            session,
            agent: None,
            events: Vec::new(),
        }
    }

    fn push(&mut self, kind: EventKind) {
        self.events.push(Event {
            seq: 0,
            ts_ms: self.ts_ms,
            origin: self.origin,
            session: self.session.clone(),
            agent: self.agent.clone(),
            kind,
        });
    }
}

/// Domain events for one GlassBox MCP tool call. Returns the `ToolEnd` preview on success or an
/// error message.
fn glassbox_tool_events(tool: &str, args: &Value, out: &mut Out) -> Result<String, String> {
    match tool {
        TOOL_SCENE_APPLY => {
            let a = SceneApplyArgs::deserialize(args)
                .map_err(|e| format!("invalid scene_apply arguments: {e}"))?;
            let n = a.ops.len();
            out.push(EventKind::Scene { ops: a.ops });
            Ok(format!("applied {n} op{}", plural(n)))
        }
        TOOL_CODE_SHOW => {
            let a = CodeShowArgs::deserialize(args)
                .map_err(|e| format!("invalid code_show arguments: {e}"))?;
            let language = a
                .language
                .as_deref()
                .and_then(canonical_language)
                .unwrap_or_else(|| language_for_path(&a.path))
                .to_string();
            let preview = format!("showing {}", a.path);
            out.push(EventKind::FileWrite {
                path: a.path,
                content: a.content.into(),
                language,
                preview_root: None,
            });
            Ok(preview)
        }
        TOOL_PREVIEW_WRITE => {
            let mut stripped = args.clone();
            let (root, open) = match stripped.as_object_mut() {
                Some(o) => (
                    o.remove("_root")
                        .and_then(|v| v.as_str().map(str::to_string))
                        .filter(|s| !s.is_empty()),
                    o.remove("_open").and_then(|v| v.as_bool()),
                ),
                None => (None, None),
            };
            let a = PreviewWriteArgs::deserialize(&stripped)
                .map_err(|e| format!("invalid preview_write arguments: {e}"))?;
            let n = a.files.len();
            for f in a.files {
                let language = language_for_path(&f.path).to_string();
                out.push(EventKind::FileWrite {
                    path: f.path,
                    content: f.content.into(),
                    language,
                    preview_root: root.clone(),
                });
            }
            if let Some(root) = root {
                out.push(EventKind::PreviewUpdate {
                    root,
                    entry: Some(
                        a.entry
                            .filter(|e| !e.is_empty())
                            .unwrap_or_else(|| "index.html".to_string()),
                    ),
                    open: open.or(a.open).unwrap_or(false),
                });
            }
            Ok(format!("wrote {n} file{}", plural(n)))
        }
        TOOL_STATUS_NOTE => {
            let a = StatusNoteArgs::deserialize(args)
                .map_err(|e| format!("invalid status_note arguments: {e}"))?;
            out.push(EventKind::Status {
                text: clip_bytes(&a.text, MAX_TEXT_BYTES),
                level: a.level.unwrap_or_default(),
            });
            Ok("noted".to_string())
        }
        other => Err(format!("unknown GlassBox tool '{other}'")),
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn text_edit(o: &Map<String, Value>) -> Option<TextEdit> {
    Some(TextEdit {
        old: first_str(o, &OLD_KEYS)?.to_string(),
        new: first_str(o, &NEW_KEYS)?.to_string(),
        replace_all: o
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// The file an `Edit` / `MultiEdit` left, from its recorded result: the file before the edit
/// (`originalFile`) with the call's edits applied. `None` when the result does not hold the file
/// or the edits do not apply to it.
fn recorded_edit_result(
    tool: &str,
    obj: &Map<String, Value>,
    response: &Value,
) -> Option<(String, String)> {
    let input = obj.get("tool_input")?.as_object()?;
    let original = response.get("originalFile")?.as_str()?;
    let path = str_field(input, "file_path")
        .or_else(|| response.get("filePath").and_then(Value::as_str))?;
    let edits: Vec<TextEdit> = match tool {
        "Edit" => vec![text_edit(input)?],
        "MultiEdit" => input
            .get("edits")?
            .as_array()?
            .iter()
            .filter_map(Value::as_object)
            .filter_map(text_edit)
            .collect(),
        _ => return None,
    };
    let edits: Vec<TextEdit> = edits
        .into_iter()
        .map(|e| TextEdit {
            old: crate::model::normalize_newlines(&e.old),
            new: crate::model::normalize_newlines(&e.new),
            replace_all: e.replace_all,
        })
        .collect();
    let content = crate::model::apply_edits(&crate::model::normalize_newlines(original), &edits)?;
    Some((path.to_string(), content))
}

/// The file events of an `apply_patch` call whose input is `input` (see [`apply_patch`]): an
/// added file's content as `FileWrite`, an updated file's hunks as one `FileEdit` (on its new
/// name when moved). Relative paths are resolved against `cwd`. Deleted files and hunks that
/// insert without context (nothing to anchor them to) show nothing.
fn patch_events(input: &Value, cwd: Option<&str>, out: &mut Out) {
    let Some(text) = apply_patch::patch_text(input) else {
        return;
    };
    for change in apply_patch::parse(text) {
        let path = apply_patch::resolve(cwd, change.path());
        match change {
            apply_patch::FileChange::Add { content, .. } => out.push(EventKind::FileWrite {
                language: language_for_path(&path).to_string(),
                path,
                content: content.into(),
                preview_root: None,
            }),
            apply_patch::FileChange::Update { hunks, .. } => {
                let edits: Vec<TextEdit> = hunks
                    .into_iter()
                    .filter(|h| !h.old.is_empty())
                    .map(|h| TextEdit {
                        old: h.old,
                        new: h.new,
                        replace_all: false,
                    })
                    .collect();
                if !edits.is_empty() {
                    out.push(EventKind::FileEdit {
                        language: language_for_path(&path).to_string(),
                        path,
                        edits,
                    });
                }
            }
            apply_patch::FileChange::Delete { .. } => {}
        }
    }
}

/// Whether `tool` runs a shell command (its result is the command's output).
fn is_shell_tool(tool: &str) -> bool {
    ToolKind::of(tool) == ToolKind::Shell
}

/// Input fields naming the file a tool reads or changes: Claude Code's `file_path`, then the
/// `path` of DeepSeek Harness's file tools and of `str_replace_editor`.
pub(crate) const PATH_KEYS: [&str; 3] = ["file_path", "path", "filePath"];
/// Input fields holding a whole file's new content (`file_text`: `str_replace_editor create`).
const CONTENT_KEYS: [&str; 2] = ["content", "file_text"];
/// Input fields holding the text an edit replaces.
const OLD_KEYS: [&str; 4] = ["old_string", "old_str", "oldText", "old_text"];
/// Input fields holding the text an edit puts in its place.
const NEW_KEYS: [&str; 4] = ["new_string", "new_str", "newText", "new_text"];
/// DeepSeek Harness's tools that write or edit a file (their changes are re-read from disk like
/// Claude Code's `Write` / `Edit`).
const HARNESS_FILE_TOOLS: [&str; 3] = ["write", "edit", "str_replace_editor"];

/// The first of `keys` that `o` holds as a string.
fn first_str<'a>(o: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| str_field(o, k))
}

/// The kind of one call of `tool` with `input`: the tool's [`ToolKind`], except for
/// `str_replace_editor`, whose `command` says what it does (`create` writes a file,
/// `str_replace` edits one; viewing, inserting and undoing are not file changes GlassBox shows).
pub(crate) fn input_kind(tool: &str, input: &Map<String, Value>) -> ToolKind {
    if tool != "str_replace_editor" {
        return ToolKind::of(tool);
    }
    match str_field(input, "command") {
        Some("create") => ToolKind::Write,
        // `insert` and `undo_edit` carry no old/new pair: the file is only re-read afterwards.
        Some("str_replace" | "insert" | "undo_edit") => ToolKind::Edit,
        _ => ToolKind::Other,
    }
}

/// The one-line summary of a DeepSeek Harness tool call (lowercase names, see
/// [`crate::provider::TOOL_KINDS`]).
fn harness_summary(tool: &str, input: &Value) -> String {
    let Some(o) = input.as_object() else {
        return String::new();
    };
    match tool {
        "bash" => summarize_tool_input("Bash", input),
        "grep" | "glob" => str_field(o, "pattern").unwrap_or("").to_string(),
        _ => short_path(first_str(o, &PATH_KEYS).unwrap_or("")),
    }
}

/// Builds `CommandOutput` from a shell tool's `tool_response`.
fn command_output(id: &str, response: &Value) -> Option<EventKind> {
    match response {
        Value::Object(o) => {
            let stdout = str_field(o, "stdout").unwrap_or("");
            let stderr = str_field(o, "stderr").unwrap_or("");
            let exit_code = ["exit_code", "exitCode", "returnCode", "return_code", "code"]
                .iter()
                .find_map(|k| o.get(*k).and_then(Value::as_i64))
                .and_then(|c| i32::try_from(c).ok());
            Some(EventKind::CommandOutput {
                id: id.to_string(),
                stdout: tail_bytes(stdout, MAX_COMMAND_OUTPUT_BYTES),
                stderr: tail_bytes(stderr, MAX_COMMAND_OUTPUT_BYTES),
                exit_code,
                interrupted: o
                    .get("interrupted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        }
        Value::String(s) => Some(EventKind::CommandOutput {
            id: id.to_string(),
            stdout: tail_bytes(s, MAX_COMMAND_OUTPUT_BYTES),
            stderr: String::new(),
            exit_code: None,
            interrupted: false,
        }),
        _ => None,
    }
}

/// Parses "Exit code N" at the start of a Claude Code shell error.
fn parse_exit_code(error: &str) -> Option<i32> {
    let rest = error.trim_start().strip_prefix("Exit code")?.trim_start();
    let end = rest
        .char_indices()
        .find(|(i, c)| !(c.is_ascii_digit() || (*i == 0 && *c == '-')))
        .map_or(rest.len(), |(i, _)| i);
    rest[..end].parse().ok()
}

/// Short text preview of a tool response.
fn output_preview(response: &Value) -> String {
    let text = match response {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(items) => content_text(items).unwrap_or_else(|| compact_json(response, 2048)),
        Value::Object(o) => {
            if let Some(text) = o
                .get("content")
                .and_then(Value::as_array)
                .and_then(|c| content_text(c))
            {
                text
            } else if let Some(s) = ["stdout", "output", "result", "text", "message", "content"]
                .iter()
                .find_map(|k| str_field(o, k).filter(|s| !s.trim().is_empty()))
            {
                s.to_string()
            } else if let Some(s) = str_field(o, "stderr").filter(|s| !s.trim().is_empty()) {
                s.to_string()
            } else {
                compact_json(response, 2048)
            }
        }
        other => compact_json(other, 2048),
    };
    clip(text.trim(), MAX_OUTPUT_PREVIEW_CHARS)
}

/// The preview of a `WebSearch` result object: its result count and summary.
fn search_preview(s: &crate::event::SearchDetail) -> String {
    let n = s.links.len();
    let head = format!("{n} result{}", plural(n));
    if s.summary.is_empty() {
        head
    } else {
        clip(&format!("{head}: {}", s.summary), MAX_OUTPUT_PREVIEW_CHARS)
    }
}

/// The duration a research tool reported in its result.
fn detail_duration(d: &ToolDetail) -> Option<u64> {
    match d {
        ToolDetail::Search(s) => s.duration_ms,
        ToolDetail::Fetch(f) => f.duration_ms,
        _ => None,
    }
}

/// What is shown for a response the proxy did not mirror.
fn unmirrored_text(error: bool, bytes: u64, reason: &str) -> String {
    let kind = if error { "error response" } else { "response" };
    let size = if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    };
    let why = match reason {
        "too large" => "too large to show",
        _ => "not shown: GlassBox was busy",
    };
    format!("{kind} {why} ({size})")
}

/// A planned research detail marked failed with `error`.
fn failed_detail(planned: Option<Box<ToolDetail>>, error: &str) -> Option<Arc<ToolDetail>> {
    let mut d = *planned?;
    let error = Some(clip(error.trim(), tool_detail::MAX_ERROR_CHARS));
    match &mut d {
        ToolDetail::Search(s) => s.error = error,
        ToolDetail::Fetch(f) => f.error = error,
        ToolDetail::Browse(b) => b.error = error,
        ToolDetail::Agent(_) => {}
    }
    Some(Arc::new(d))
}

/// Joins the text of MCP-style content items (`[{type:"text",text}, {type:"image"}, ...]`).
fn content_text(items: &[Value]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut total = 0usize;
    for item in items {
        let part = match item {
            Value::String(s) => s.clone(),
            Value::Object(o) => match str_field(o, "type") {
                Some("text") => str_field(o, "text").unwrap_or("").to_string(),
                Some("image") => "[image]".to_string(),
                Some("audio") => "[audio]".to_string(),
                Some("resource") => {
                    let uri = o
                        .get("resource")
                        .and_then(|r| r.get("uri"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    format!("[resource {uri}]")
                }
                Some("resource_link") => {
                    format!("[link {}]", str_field(o, "uri").unwrap_or(""))
                }
                Some(t) => format!("[{t}]"),
                None => continue,
            },
            _ => continue,
        };
        total += part.len();
        parts.push(part);
        if total > 4 * MAX_OUTPUT_PREVIEW_CHARS {
            break;
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

/// Text of an MCP `tools/call` result.
fn mcp_result_text(result: &Value) -> String {
    if let Some(text) = result
        .get("content")
        .and_then(Value::as_array)
        .and_then(|c| content_text(c))
    {
        return text;
    }
    match result.get("structuredContent") {
        Some(s) if !s.is_null() => compact_json(s, 2048),
        _ => String::new(),
    }
}

fn rpc_error_text(e: &Value) -> String {
    match e {
        Value::Object(o) => {
            let msg = str_field(o, "message").unwrap_or("error");
            match o.get("code").and_then(Value::as_i64) {
                Some(code) => format!("error {code}: {msg}"),
                None => format!("error: {msg}"),
            }
        }
        Value::String(s) => format!("error: {s}"),
        other => format!("error: {}", compact_json(other, 200)),
    }
}

fn request_summary(method: &str, params: &Value) -> String {
    match method {
        "initialize" => {
            let info = params.get("clientInfo");
            let name = info
                .and_then(|i| i.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("client");
            let version = info
                .and_then(|i| i.get("version"))
                .and_then(Value::as_str)
                .unwrap_or("");
            format!("initialize from {name} {version}")
                .trim_end()
                .to_string()
        }
        "tools/list" => "list tools".to_string(),
        "resources/list" => "list resources".to_string(),
        "prompts/list" => "list prompts".to_string(),
        "resources/read" => format!(
            "read {}",
            params.get("uri").and_then(Value::as_str).unwrap_or("")
        ),
        "prompts/get" => format!(
            "get prompt {}",
            params.get("name").and_then(Value::as_str).unwrap_or("")
        ),
        "ping" => "ping".to_string(),
        other => other.to_string(),
    }
}

fn notification_summary(method: &str, params: &Value) -> String {
    match method {
        "notifications/progress" => {
            let progress = params.get("progress").and_then(Value::as_f64);
            let total = params.get("total").and_then(Value::as_f64);
            let message = params.get("message").and_then(Value::as_str).unwrap_or("");
            let numbers = match (progress, total) {
                (Some(p), Some(t)) => format!("{p}/{t}"),
                (Some(p), None) => format!("{p}"),
                _ => String::new(),
            };
            format!("progress {numbers} {message}")
                .trim_end()
                .to_string()
        }
        "notifications/message" => {
            let level = params.get("level").and_then(Value::as_str).unwrap_or("log");
            let data = match params.get("data") {
                Some(Value::String(s)) => s.clone(),
                Some(v) => compact_json(v, 400),
                None => String::new(),
            };
            format!("{level}: {data}")
        }
        "notifications/cancelled" => {
            let reason = params.get("reason").and_then(Value::as_str).unwrap_or("");
            format!("cancelled {reason}").trim_end().to_string()
        }
        other => other.to_string(),
    }
}

fn response_summary(method: Option<&str>, result: &Value) -> String {
    let count = |key: &str| result.get(key).and_then(Value::as_array).map(Vec::len);
    match method {
        Some("initialize") => {
            let info = result.get("serverInfo");
            let name = info
                .and_then(|i| i.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("server");
            let version = info
                .and_then(|i| i.get("version"))
                .and_then(Value::as_str)
                .unwrap_or("");
            format!("{name} {version} ready").replace("  ", " ")
        }
        Some("tools/list") => match count("tools") {
            Some(n) => format!("{n} tool{}", plural(n)),
            None => "tools".to_string(),
        },
        Some("resources/list") => match count("resources") {
            Some(n) => format!("{n} resource{}", plural(n)),
            None => "resources".to_string(),
        },
        Some("prompts/list") => match count("prompts") {
            Some(n) => format!("{n} prompt{}", plural(n)),
            None => "prompts".to_string(),
        },
        _ => "ok".to_string(),
    }
}

/// JSON-RPC id as shown to humans (`1`, `abc`).
fn id_display(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => compact_json(other, 256),
    }
}

/// Finds a multi-line code-like string argument (`code`, `script`, `python`, `source`).
fn find_code_arg(args: &Value) -> Option<(&'static str, &str)> {
    let obj = args.as_object()?;
    CODE_ARG_KEYS.iter().find_map(|key| {
        let s = obj.get(*key)?.as_str()?;
        (s.lines().take(2).count() >= 2).then_some((*key, s))
    })
}

/// Language of a proxied code argument.
fn guess_code_language(server: &str, tool: &str, key: &str, args: &Value) -> &'static str {
    if let Some(lang) = args
        .get("language")
        .or_else(|| args.get("lang"))
        .and_then(Value::as_str)
        .and_then(canonical_language)
    {
        return lang;
    }
    let server = server.to_ascii_lowercase();
    let tool = tool.to_ascii_lowercase();
    let pythonish = ["blender", "python", "bpy", "jupyter", "notebook"];
    if key == "python"
        || key == "script"
        || pythonish
            .iter()
            .any(|p| server.contains(p) || tool.contains(p))
    {
        "python"
    } else {
        "text"
    }
}

/// File extension for a language id.
fn extension_for(language: &str) -> &'static str {
    match language {
        "rust" => "rs",
        "typescript" => "ts",
        "javascript" => "js",
        "python" => "py",
        "html" => "html",
        "css" => "css",
        "json" => "json",
        "markdown" => "md",
        "toml" => "toml",
        "yaml" => "yaml",
        "shell" => "sh",
        "go" => "go",
        "java" => "java",
        "c" => "c",
        "csharp" => "cs",
        "swift" => "swift",
        "ruby" => "rb",
        "sql" => "sql",
        "shader" => "glsl",
        _ => "txt",
    }
}

// ----------------------------------------------------------------------------------------------
// OpenTelemetry
// ----------------------------------------------------------------------------------------------

/// Converts an OTLP/HTTP JSON `ExportLogsServiceRequest` into `Usage` events.
fn otel(env: &Envelope) -> Vec<Event> {
    let mut out = Vec::new();
    for rl in array_field(&env.payload, "resourceLogs") {
        let resource_attrs = rl
            .get("resource")
            .map_or(&[][..], |r| array_field(r, "attributes"));
        for sl in array_field(rl, "scopeLogs") {
            for lr in array_field(sl, "logRecords") {
                if out.len() >= MAX_OTEL_RECORDS {
                    return out;
                }
                let attrs = array_field(lr, "attributes");
                let get =
                    |key: &str| otel_attr(attrs, key).or_else(|| otel_attr(resource_attrs, key));
                let name = get("event.name")
                    .and_then(any_value_str)
                    .or_else(|| lr.get("body").and_then(any_value_str));
                let Some(name) = name else { continue };
                let name = name.strip_prefix("claude_code.").unwrap_or(name);
                if name != "api_request" {
                    continue;
                }
                let u = |key: &str| get(key).and_then(any_value_u64).unwrap_or(0);
                let cost_usd = get("cost_usd")
                    .and_then(any_value_f64)
                    .or_else(|| {
                        get("cost_usd_micros")
                            .and_then(any_value_f64)
                            .map(|m| m / 1e6)
                    })
                    .filter(|c| c.is_finite() && *c >= 0.0)
                    .unwrap_or(0.0);
                let session = get("session.id")
                    .and_then(any_value_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("telemetry");
                let ts_ms = ["timeUnixNano", "observedTimeUnixNano"]
                    .iter()
                    .find_map(|k| {
                        let v = lr.get(*k)?;
                        let nanos = match v {
                            Value::String(s) => s.parse::<u64>().ok()?,
                            other => other.as_u64()?,
                        };
                        (nanos > 0).then_some(nanos / 1_000_000)
                    })
                    .unwrap_or(env.ts_ms);
                out.push(Event::new(
                    ts_ms,
                    Origin::Telemetry,
                    SessionKey::new(session),
                    EventKind::Usage {
                        model: get("model")
                            .and_then(any_value_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string),
                        input_tokens: u("input_tokens"),
                        output_tokens: u("output_tokens"),
                        cache_read_tokens: u("cache_read_tokens"),
                        cost_usd,
                    },
                ));
            }
        }
    }
    out
}

fn array_field<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// Looks up an OTLP `KeyValue` list entry and returns its `AnyValue`.
fn otel_attr<'a>(attrs: &'a [Value], key: &str) -> Option<&'a Value> {
    attrs
        .iter()
        .find(|kv| kv.get("key").and_then(Value::as_str) == Some(key))
        .and_then(|kv| kv.get("value"))
}

fn any_value_str(v: &Value) -> Option<&str> {
    match v {
        Value::String(s) => Some(s),
        other => other.get("stringValue").and_then(Value::as_str),
    }
}

fn any_value_f64(v: &Value) -> Option<f64> {
    let num = |x: &Value| match x {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    if let Value::Number(_) = v {
        return num(v);
    }
    ["doubleValue", "intValue", "stringValue"]
        .iter()
        .find_map(|k| v.get(*k).and_then(num))
        .filter(|f| f.is_finite())
}

fn any_value_u64(v: &Value) -> Option<u64> {
    let int = |x: &Value| match x {
        Value::Number(n) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f.round() as u64)
        }),
        Value::String(s) => s.trim().parse::<u64>().ok().or_else(|| {
            s.trim()
                .parse::<f64>()
                .ok()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f.round() as u64)
        }),
        _ => None,
    };
    if let Value::Number(_) = v {
        return int(v);
    }
    ["intValue", "doubleValue", "stringValue"]
        .iter()
        .find_map(|k| v.get(*k).and_then(int))
}

// ----------------------------------------------------------------------------------------------
// Public helpers
// ----------------------------------------------------------------------------------------------

/// True for Claude Code tool names of GlassBox's own MCP tools: `^mcp__(plugin_[^_]+_)?glassbox__`.
pub fn is_glassbox_tool(tool: &str) -> bool {
    let Some(rest) = tool.strip_prefix("mcp__") else {
        return false;
    };
    if rest.starts_with("glassbox__") {
        return true;
    }
    let Some(after) = rest.strip_prefix("plugin_") else {
        return false;
    };
    match after.find('_') {
        Some(i) if i > 0 => after[i + 1..].starts_with("glassbox__"),
        _ => false,
    }
}

/// One-line human summary of a tool input (e.g. the file path for `Write`, the command for `Bash`).
pub fn summarize_tool_input(tool: &str, input: &Value) -> String {
    let s = |key: &str| input.get(key).and_then(Value::as_str).unwrap_or("");
    let summary = match tool {
        "Write" | "Edit" | "MultiEdit" | "Read" | "NotebookRead" => short_path(s("file_path")),
        "NotebookEdit" => short_path(if s("notebook_path").is_empty() {
            s("file_path")
        } else {
            s("notebook_path")
        }),
        "LS" => short_path(s("path")),
        "Bash" | "PowerShell" => {
            let cmd = s("command");
            let first = cmd
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("");
            // `cd "<project>" && cargo test` reads as `cargo test`: the folder is the same for a
            // whole run of calls, the command is what tells them apart.
            return clip(strip_cd_prefix(first), 80);
        }
        // Codex (hooks name its shell commands `Bash`; its logs `exec_command` and the rest).
        "exec_command" | "shell" | "shell_command" | "local_shell_call" => {
            let cmd = if s("command").is_empty() {
                s("cmd")
            } else {
                s("command")
            };
            let first = cmd
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("");
            return clip(strip_cd_prefix(first), 80);
        }
        "apply_patch" => apply_patch::summary(input),
        "web_search" => s("query").to_string(),
        "open_page" => s("url").to_string(),
        "find_in_page" => s("prompt").to_string(),
        "view_image" => short_path(s("path")),
        "update_plan" => match input.get("plan").and_then(Value::as_array) {
            Some(p) => format!("{} step{}", p.len(), plural(p.len())),
            None => String::new(),
        },
        "spawn_agent" => first_short_string(input),
        "Grep" | "Glob" => s("pattern").to_string(),
        "WebFetch" => s("url").to_string(),
        "WebSearch" => s("query").to_string(),
        "Task" | "Agent" => s("description").to_string(),
        "Skill" => s("skill").to_string(),
        "ToolSearch" => s("query").to_string(),
        "TaskStop" | "KillShell" | "KillBash" => {
            if s("task_id").is_empty() {
                s("shell_id").to_string()
            } else {
                s("task_id").to_string()
            }
        }
        "SendUserFile" => input
            .get("files")
            .and_then(Value::as_array)
            .and_then(|f| f.first())
            .and_then(Value::as_str)
            .map(|f| f.rsplit(['/', '\\']).next().unwrap_or(f).to_string())
            .unwrap_or_default(),
        "AskUserQuestion" => input
            .get("questions")
            .and_then(Value::as_array)
            .and_then(|q| q.first())
            .and_then(|q| q.get("question"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "Artifact" => {
            if s("intent").is_empty() {
                s("action").to_string()
            } else {
                s("intent").to_string()
            }
        }
        "SendMessage" => {
            if s("summary").is_empty() {
                s("to").to_string()
            } else {
                s("summary").to_string()
            }
        }
        "Workflow" => {
            let script = s("script");
            if script.contains('\n') || script.is_empty() {
                s("name").to_string()
            } else {
                short_path(script)
            }
        }
        "TodoWrite" => match input.get("todos").and_then(Value::as_array) {
            Some(t) => format!("{} todo{}", t.len(), plural(t.len())),
            None => String::new(),
        },
        "bash" | "read" | "read_image" | "glob" | "grep" | "write" | "edit"
        | "str_replace_editor" => harness_summary(tool, input),
        t if is_glassbox_tool(t) || t.starts_with(GLASSBOX_TOOL_PREFIX) => {
            glassbox_summary(t.rsplit("__").next().unwrap_or(""), input)
        }
        t if t.starts_with("mcp__") => first_short_string(input),
        _ => String::new(),
    };
    clip(
        summary.lines().next().unwrap_or("").trim(),
        MAX_SUMMARY_CHARS,
    )
}

fn glassbox_summary(tool: &str, input: &Value) -> String {
    let count = |key: &str| input.get(key).and_then(Value::as_array).map_or(0, Vec::len);
    match tool {
        TOOL_SCENE_APPLY => {
            let n = count("ops");
            format!("{n} op{}", plural(n))
        }
        TOOL_CODE_SHOW => short_path(input.get("path").and_then(Value::as_str).unwrap_or("")),
        TOOL_PREVIEW_WRITE => {
            let n = count("files");
            format!("{n} file{}", plural(n))
        }
        TOOL_STATUS_NOTE => input
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => first_short_string(input),
    }
}

/// First short single-line string argument of an object (depth one).
fn first_short_string(input: &Value) -> String {
    input
        .as_object()
        .and_then(|o| {
            o.values().find_map(|v| {
                let s = v.as_str()?.trim();
                (!s.is_empty() && !s.contains('\n') && s.chars().count() <= 200)
                    .then(|| clip(s, 80))
            })
        })
        .unwrap_or_default()
}

/// A shell command without the `cd <dir> &&` (or `;`) it starts with, when a command follows.
fn strip_cd_prefix(line: &str) -> &str {
    let mut rest = line.trim_start();
    loop {
        let Some(after) = ["cd ", "Set-Location ", "pushd ", "Push-Location "]
            .iter()
            .find_map(|p| rest.strip_prefix(p))
        else {
            return rest;
        };
        let after = after.trim_start();
        let after = after.strip_prefix("/d ").map_or(after, str::trim_start);
        let tail = match after.chars().next() {
            Some(q @ ('"' | '\'')) => match after[1..].find(q) {
                Some(end) => &after[end + 2..],
                None => return rest,
            },
            _ => {
                let end = after
                    .find(|c: char| c.is_whitespace() || c == ';' || c == '&')
                    .unwrap_or(after.len());
                &after[end..]
            }
        };
        let tail = tail.trim_start();
        match tail.strip_prefix("&&").or_else(|| tail.strip_prefix(';')) {
            Some(next) if !next.trim().is_empty() => rest = next.trim_start(),
            _ => return rest,
        }
    }
}

/// Last three components of a path, `/`-separated.
fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    let start = parts.len().saturating_sub(3);
    parts[start..].join("/")
}

/// Truncates to at most `max_chars` characters, appending `…` when cut.
pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut it = s.char_indices();
    match it.nth(max_chars) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// Like [`truncate_chars`] but the result (ellipsis included) has at most `max_chars` chars.
fn clip(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    match s.char_indices().nth(max_chars) {
        Some(_) => truncate_chars(s, max_chars - 1),
        None => s.to_string(),
    }
}

/// Largest char boundary `<= i`.
fn floor_boundary(s: &str, mut i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Keeps the head of `s` within `max` bytes (plus an ellipsis when cut).
fn clip_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let end = floor_boundary(s, max.saturating_sub(3));
    format!("{}…", &s[..end])
}

/// Keeps the tail of `s` within `max` bytes, prefixed with a marker when cut.
fn tail_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    const MARK: &str = "… (earlier output truncated)\n";
    let keep = max.saturating_sub(MARK.len());
    let mut start = s.len() - keep;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    format!("{MARK}{}", &s[start..])
}

fn str_field<'a>(o: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    o.get(key).and_then(Value::as_str)
}

fn u64_field(o: &Map<String, Value>, key: &str) -> Option<u64> {
    let v = o.get(key)?;
    v.as_u64().or_else(|| {
        v.as_f64()
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map(|f| f.round() as u64)
    })
}

/// Counts serialised bytes without allocating the output.
struct ByteCounter(usize);

impl io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn json_len(v: &Value) -> usize {
    let mut c = ByteCounter(0);
    match serde_json::to_writer(&mut c, v) {
        Ok(()) => c.0,
        Err(_) => usize::MAX,
    }
}

/// Compact JSON, cut to at most `max_chars` characters.
fn compact_json(v: &Value, max_chars: usize) -> String {
    let s = serde_json::to_string(v).unwrap_or_default();
    clip(&s, max_chars)
}

/// Returns `v` unchanged if its JSON is at most `max_bytes`; otherwise shortens long strings
/// (and, as a last resort, replaces the value with a truncated JSON preview).
pub(crate) fn truncate_value(v: &Value, max_bytes: usize) -> Value {
    if json_len(v) <= max_bytes {
        return v.clone();
    }
    let mut limit = (max_bytes / 4).max(64);
    let mut current = shrink_strings(v, limit);
    for _ in 0..8 {
        if json_len(&current) <= max_bytes {
            return current;
        }
        if limit <= 64 {
            break;
        }
        limit = (limit / 4).max(64);
        current = shrink_strings(v, limit);
    }
    let preview = serde_json::to_string(&current).unwrap_or_default();
    let mut o = Map::new();
    o.insert("_truncated".to_string(), Value::Bool(true));
    o.insert(
        "preview".to_string(),
        Value::String(clip_bytes(&preview, max_bytes / 2)),
    );
    Value::Object(o)
}

fn shrink_strings(v: &Value, limit: usize) -> Value {
    match v {
        Value::String(s) if s.len() > limit => {
            let end = floor_boundary(s, limit);
            Value::String(format!(
                "{}… [{} bytes truncated]",
                &s[..end],
                s.len() - end
            ))
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| shrink_strings(x, limit)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), shrink_strings(x, limit)))
                .collect(),
        ),
        other => other.clone(),
    }
}

// ----------------------------------------------------------------------------------------------
// Bounded insertion-ordered map
// ----------------------------------------------------------------------------------------------

/// A hash map with a capacity; inserting beyond it evicts the oldest-inserted entry.
struct BoundedMap<K, V> {
    cap: usize,
    map: HashMap<K, (u64, V)>,
    order: VecDeque<(u64, K)>,
    stamp: u64,
}

impl<K: Eq + Hash + Clone, V> BoundedMap<K, V> {
    fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            map: HashMap::new(),
            order: VecDeque::new(),
            stamp: 0,
        }
    }

    /// Inserts or replaces; returns true if the key was not present.
    fn insert(&mut self, key: K, value: V) -> bool {
        self.stamp = self.stamp.wrapping_add(1);
        let fresh = self.map.insert(key.clone(), (self.stamp, value)).is_none();
        self.order.push_back((self.stamp, key));
        while self.map.len() > self.cap {
            let Some((stamp, k)) = self.order.pop_front() else {
                break;
            };
            if self.map.get(&k).is_some_and(|(s, _)| *s == stamp) {
                self.map.remove(&k);
            }
        }
        if self.order.len() > self.cap * 2 + 16 {
            let map = &self.map;
            self.order
                .retain(|(stamp, k)| map.get(k).is_some_and(|(s, _)| s == stamp));
        }
        fresh
    }

    fn contains(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    fn get(&self, key: &K) -> Option<&V> {
        self.map.get(key).map(|(_, v)| v)
    }

    fn remove(&mut self, key: &K) -> Option<V> {
        self.map.remove(key).map(|(_, v)| v)
    }

    /// Removes and returns every entry matching `pred`.
    fn remove_where(&mut self, mut pred: impl FnMut(&K, &V) -> bool) -> Vec<(K, V)> {
        let keys: Vec<K> = self
            .map
            .iter()
            .filter(|(k, (_, v))| pred(k, v))
            .map(|(k, _)| k.clone())
            .collect();
        keys.into_iter()
            .filter_map(|k| self.map.remove(&k).map(|(_, v)| (k, v)))
            .collect()
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env(src: Source, payload: Value) -> Envelope {
        Envelope {
            v: crate::protocol::WIRE_VERSION,
            src,
            ts_ms: 1_000,
            server: None,
            dir: None,
            pid: 42,
            payload,
        }
    }

    fn proxy_env(dir: Direction, payload: Value) -> Envelope {
        let mut e = env(Source::Proxy, payload);
        e.server = Some("blender".into());
        e.dir = Some(dir);
        e
    }

    fn kinds(events: &[Event]) -> Vec<&EventKind> {
        events.iter().map(|e| &e.kind).collect()
    }

    #[test]
    fn hook_sessions_carry_their_provider() {
        let mut n = Normalizer::new();
        let ev = n.normalize(&env(
            Source::Hook,
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "c", "prompt": "hi"}),
        ));
        assert!(matches!(
            &ev[0].kind,
            EventKind::SessionStart { label, provider: Some(crate::provider::Provider::ClaudeCode), backend: None, .. }
                if label == "Claude Code"
        ));
        let ev = n.normalize(&env(
            Source::Hook,
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "x", "prompt": "hi",
                   "glassbox_provider": "codex", "glassbox_backend": "DeepSeek"}),
        ));
        assert!(matches!(
            &ev[0].kind,
            EventKind::SessionStart { label, provider: Some(crate::provider::Provider::Codex), backend: Some(b), .. }
                if label == "Codex" && b == "DeepSeek"
        ));
        // MCP sessions have no agent.
        let ev = n.normalize(&env(
            Source::Mcp,
            json!({"tool": "status_note", "args": {"text": "x"}}),
        ));
        assert!(matches!(
            &ev[0].kind,
            EventKind::SessionStart { provider: None, .. }
        ));
    }

    #[test]
    fn a_background_tasks_notice_is_not_a_prompt() {
        let mut n = Normalizer::new();
        let mut said = |text: &str| -> Vec<String> {
            let p =
                json!({"hook_event_name": "UserPromptSubmit", "session_id": "s", "prompt": text});
            n.normalize(&env(Source::Hook, p))
                .into_iter()
                .filter_map(|e| match e.kind {
                    EventKind::UserPrompt { text } => Some(text),
                    _ => None,
                })
                .collect()
        };
        let notice = "<task-notification>\n<task-id>t1</task-id>\n</task-notification>";
        assert!(said(notice).is_empty());
        assert!(said(&format!("\n{notice}\nRead the output file.")).is_empty());
        assert!(said("<system-reminder>\nbe brief\n</system-reminder>").is_empty());
        // What a person types stays, tags and all.
        for typed in [
            "fix it",
            "/review src/lib.rs",
            "Why did I get <task-notification>x</task-notification>?",
            "<task-notification>x</task-notification> why did I get this?",
            "<my-card>not closed over</my-card>",
            "<system-reminder>x</system-reminder> and fix the docs",
            "<div>centre this</div>",
        ] {
            assert_eq!(said(typed), [typed]);
        }
    }

    #[test]
    fn a_session_is_announced_again_when_its_agent_changes() {
        use crate::provider::Provider;
        let agent = |ev: &[Event]| match ev.first().map(|e| &e.kind) {
            Some(EventKind::SessionStart {
                provider, backend, ..
            }) => Some((*provider, backend.clone())),
            _ => None,
        };
        let mut n = Normalizer::new();
        let prompt = |extra: Value| {
            let mut p = json!({"hook_event_name": "UserPromptSubmit", "session_id": "s",
                               "prompt": "hi", "cwd": "/w"});
            p.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            env(Source::Hook, p)
        };
        // History read from a log that does not name the backend...
        let ev = n.normalize(&prompt(json!({})));
        assert_eq!(agent(&ev), Some((Some(Provider::ClaudeCode), None)));
        assert!(
            n.normalize(&prompt(json!({})))
                .iter()
                .all(|e| !matches!(e.kind, EventKind::SessionStart { .. }))
        );
        // ...then live payloads that do: announced once, with only the agent.
        let ev = n.normalize(&prompt(json!({"glassbox_backend": "DeepSeek"})));
        assert_eq!(
            agent(&ev),
            Some((Some(Provider::ClaudeCode), Some("DeepSeek".into())))
        );
        assert!(matches!(
            &ev[0].kind,
            EventKind::SessionStart {
                cwd: None,
                transcript_path: None,
                ..
            }
        ));
        assert!(matches!(ev[1].kind, EventKind::UserPrompt { .. }));
        let ev = n.normalize(&prompt(json!({"glassbox_backend": "DeepSeek"})));
        assert_eq!(agent(&ev), None);
        // A payload without a backend keeps the known one.
        assert_eq!(agent(&n.normalize(&prompt(json!({})))), None);
        // Another agent is announced.
        let ev = n.normalize(&prompt(json!({"glassbox_provider": "codex"})));
        assert_eq!(
            agent(&ev),
            Some((Some(Provider::Codex), Some("DeepSeek".into())))
        );
    }

    #[test]
    fn a_backend_named_later_reaches_the_model_without_a_new_session_start() {
        use crate::model::Model;
        use crate::provider::Provider;
        let mut n = Normalizer::new();
        let mut m = Model::new(100);
        let feed = |n: &mut Normalizer, m: &mut Model, payload: Value| {
            for e in n.normalize(&env(Source::Hook, payload)) {
                m.push(e);
            }
        };
        // The chat started before its hook knew the backend (or its history said nothing)...
        feed(
            &mut n,
            &mut m,
            json!({"hook_event_name": "SessionStart", "session_id": "d", "cwd": "/w"}),
        );
        feed(
            &mut n,
            &mut m,
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "d", "prompt": "hi"}),
        );
        let key = SessionKey::new("d");
        assert!(m.anthropic_priced(&key));
        // ...then a tool hook names it: the session is on DeepSeek from now on, cost hidden.
        feed(
            &mut n,
            &mut m,
            json!({"hook_event_name": "PreToolUse", "session_id": "d", "tool_name": "Read",
                    "tool_input": {"file_path": "/w/a"}, "tool_use_id": "t1",
                    "glassbox_backend": "DeepSeek"}),
        );
        let s = &m.sessions()[&key];
        assert_eq!(
            (s.provider, s.backend.as_deref()),
            (Some(Provider::ClaudeCode), Some("DeepSeek"))
        );
        assert_eq!(s.cwd.as_deref(), Some("/w"), "what was known is kept");
        assert!(!m.anthropic_priced(&key));
        // Later payloads without it keep it.
        feed(
            &mut n,
            &mut m,
            json!({"hook_event_name": "Stop", "session_id": "d"}),
        );
        assert!(!m.anthropic_priced(&key));
    }

    #[test]
    fn deepseek_harness_tools_make_file_and_shell_events() {
        let pre = |tool: &str, input: Value| {
            let mut n = Normalizer::new();
            let ev = n.normalize(&env(
                Source::Hook,
                json!({"hook_event_name": "PreToolUse", "session_id": "h", "tool_name": tool,
                       "tool_input": input, "tool_use_id": "c1",
                       "glassbox_provider": "deepseek_harness"}),
            ));
            ev.into_iter()
                .map(|e| e.kind)
                .filter(|k| !matches!(k, EventKind::SessionStart { .. }))
                .collect::<Vec<_>>()
        };
        let ev = pre("write", json!({"path": "/w/a.rs", "content": "fn a() {}"}));
        assert!(matches!(&ev[0], EventKind::ToolStart { summary, .. } if summary == "w/a.rs"));
        assert!(matches!(&ev[1], EventKind::FileWrite { path, content, .. }
            if path == "/w/a.rs" && content == "fn a() {}"));
        let ev = pre(
            "edit",
            json!({"path": "/w/a.rs", "old_string": "a", "new_string": "b"}),
        );
        assert!(matches!(&ev[1], EventKind::FileEdit { path, edits, .. }
            if path == "/w/a.rs" && edits[0].old == "a" && edits[0].new == "b"));
        let ev = pre(
            "str_replace_editor",
            json!({"command": "str_replace", "path": "/w/b.py", "old_str": "x", "new_str": "y"}),
        );
        assert!(matches!(&ev[1], EventKind::FileEdit { path, edits, .. }
            if path == "/w/b.py" && edits[0].old == "x" && edits[0].new == "y"));
        let ev = pre(
            "str_replace_editor",
            json!({"command": "create", "path": "/w/c.py", "file_text": "print()"}),
        );
        assert!(matches!(&ev[1], EventKind::FileWrite { path, content, .. }
            if path == "/w/c.py" && content == "print()"));
        // Viewing a file is not a change.
        let ev = pre(
            "str_replace_editor",
            json!({"command": "view", "path": "/w/c.py"}),
        );
        assert_eq!(ev.len(), 1);
        let ev = pre("bash", json!({"command": "cd /w && cargo test"}));
        assert!(matches!(&ev[0], EventKind::ToolStart { summary, .. } if summary == "cargo test"));
        assert!(
            matches!(&ev[1], EventKind::Command { command, .. } if command == "cd /w && cargo test")
        );
        let ev = pre("grep", json!({"pattern": "fn main", "path": "/w"}));
        assert!(matches!(&ev[0], EventKind::ToolStart { summary, .. } if summary == "fn main"));

        // A harness edit is re-read from disk afterwards, as Claude Code's are; a view is not.
        let mut n = Normalizer::new().with_file_reader(Box::new(|p: &str| {
            (p == "/w/a.rs").then(|| "disk".to_string())
        }));
        let post = |n: &mut Normalizer, tool: &str, input: Value| {
            n.normalize(&env(
                Source::Hook,
                json!({"hook_event_name": "PostToolUse", "session_id": "h", "tool_name": tool,
                       "tool_input": input, "tool_use_id": "c2", "tool_response": "ok",
                       "glassbox_provider": "deepseek_harness"}),
            ))
        };
        let ev = post(
            &mut n,
            "edit",
            json!({"path": "/w/a.rs", "old_string": "a", "new_string": "b"}),
        );
        assert!(
            ev.iter().any(
                |e| matches!(&e.kind, EventKind::FileWrite { content, .. } if content == "disk")
            )
        );
        let ev = post(
            &mut n,
            "str_replace_editor",
            json!({"command": "view", "path": "/w/a.rs"}),
        );
        assert!(
            !ev.iter()
                .any(|e| matches!(e.kind, EventKind::FileWrite { .. }))
        );
        // Flattened shell output is the command's output.
        let ev = post(&mut n, "bash", json!({"command": "ls"}));
        assert!(
            ev.iter().any(
                |e| matches!(&e.kind, EventKind::CommandOutput { stdout, .. } if stdout == "ok")
            )
        );
    }

    #[test]
    fn deepseek_harness_patches_and_inserts_are_read_back() {
        let disk = |p: &str| {
            matches!(p, "/w/a.rs" | "/w/src/b.rs" | "/w/new.md" | "C:/x/c.rs")
                .then(|| format!("now {p}"))
        };
        let mut n = Normalizer::new().with_file_reader(Box::new(disk));
        let call = |n: &mut Normalizer, event: &str, tool: &str, input: Value| {
            n.normalize(&env(
                Source::Hook,
                json!({"hook_event_name": event, "session_id": "h", "cwd": "/w/",
                       "tool_name": tool, "tool_input": input, "tool_use_id": "c1",
                       "tool_response": "done", "error": "failed",
                       "glassbox_provider": "deepseek_harness"}),
            ))
            .into_iter()
            .map(|e| e.kind)
            .collect::<Vec<_>>()
        };
        let written = |ev: &[EventKind]| {
            ev.iter()
                .filter_map(|k| match k {
                    EventKind::FileWrite { path, content, .. } => {
                        Some((path.clone(), content.to_string()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // `str_replace_editor insert` / `undo_edit` change the file: it is read back.
        for command in ["insert", "undo_edit"] {
            let input =
                json!({"command": command, "path": "/w/a.rs", "insert_line": 1, "new_str": "x"});
            let pre = call(&mut n, "PreToolUse", "str_replace_editor", input.clone());
            assert!(written(&pre).is_empty(), "nothing to show before it runs");
            let post = call(&mut n, "PostToolUse", "str_replace_editor", input);
            assert_eq!(
                written(&post),
                [("/w/a.rs".to_string(), "now /w/a.rs".to_string())],
                "{command}"
            );
        }
        // `apply_patch` (the same parser as Codex's): every file it adds, changes or moves to,
        // relative to the session folder, each once. A moved file is read back by its new name
        // only: the old one is gone after the patch.
        let patch = "*** Begin Patch\n*** Update File: src/b.rs\n@@\n-a\n+b\n\
                     *** Add File: new.md\n+hi\n*** Delete File: old.rs\n\
                     *** Update File: C:/x/c.rs\n*** Move to: src/b.rs\n*** End Patch\n";
        let pre = call(&mut n, "PreToolUse", "apply_patch", json!({"patch": patch}));
        assert!(pre.iter().any(
            |k| matches!(k, EventKind::ToolStart { summary, .. } if summary == "b.rs +3 more")
        ));
        // Before it runs, the patch shows its added file as Codex's does.
        assert_eq!(
            written(&pre),
            [("/w/new.md".to_string(), "hi\n".to_string())]
        );
        let want = [
            ("/w/src/b.rs".to_string(), "now /w/src/b.rs".to_string()),
            ("/w/new.md".to_string(), "now /w/new.md".to_string()),
        ];
        let post = call(
            &mut n,
            "PostToolUse",
            "apply_patch",
            json!({"patch": patch}),
        );
        assert_eq!(written(&post), want);
        // A failed patch may have applied in part: read back too.
        let failed = call(
            &mut n,
            "PostToolUseFailure",
            "apply_patch",
            json!({"input": patch}),
        );
        assert_eq!(written(&failed), want);
        // A unified diff names its files on `+++` lines.
        let diff = "--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\n--- a/gone\n+++ /dev/null\n";
        let post = call(&mut n, "PostToolUse", "apply_patch", json!(diff));
        assert_eq!(
            written(&post),
            [("/w/a.rs".to_string(), "now /w/a.rs".to_string())]
        );
        // In an object field too, and an absolute path is kept as it is.
        let diff = "--- a/C:/x/c.rs\n+++ C:/x/c.rs\n@@ -1 +1 @@\n-x\n+y\n";
        let post = call(&mut n, "PostToolUse", "apply_patch", json!({"diff": diff}));
        assert_eq!(
            written(&post),
            [("C:/x/c.rs".to_string(), "now C:/x/c.rs".to_string())]
        );
    }

    #[test]
    fn a_patch_without_a_folder_reads_back_only_its_absolute_paths() {
        // Codewhale sends no `cwd` unless a workspace is set: a relative path then has no folder
        // to resolve in, and reading it from GlassBox's own working directory would show some
        // other project's file.
        let mut n = Normalizer::new().with_file_reader(Box::new(|p| Some(format!("now {p}"))));
        let patch = "*** Begin Patch\n*** Update File: src/main.rs\n@@\n-a\n+b\n\
                     *** Update File: /w/abs.rs\n@@\n-a\n+b\n*** End Patch\n";
        for provider in ["codewhale", "deepseek_harness", "codex"] {
            let written = n
                .normalize(&env(
                    Source::Hook,
                    json!({"hook_event_name": "PostToolUse", "session_id": provider,
                           "tool_name": "apply_patch", "tool_input": {"patch": patch},
                           "tool_use_id": "c1", "tool_response": "done",
                           "glassbox_provider": provider}),
                ))
                .into_iter()
                .filter_map(|e| match e.kind {
                    EventKind::FileWrite { path, .. } => Some(path),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(written, ["/w/abs.rs"], "{provider}");
        }
    }

    #[test]
    fn glassbox_tool_detection() {
        assert!(is_glassbox_tool("mcp__glassbox__scene_apply"));
        assert!(is_glassbox_tool("mcp__plugin_gb_glassbox__code_show"));
        assert!(!is_glassbox_tool("mcp__plugin__glassbox__x"));
        assert!(!is_glassbox_tool("mcp__plugin_a_b_glassbox__x"));
        assert!(!is_glassbox_tool("mcp__blender__execute"));
        assert!(!is_glassbox_tool("Write"));
    }

    #[test]
    fn summaries() {
        assert_eq!(
            summarize_tool_input("Write", &json!({"file_path":"/a/b/c/d/e.rs"})),
            "c/d/e.rs"
        );
        assert_eq!(
            summarize_tool_input("Edit", &json!({"file_path":"C:\\x\\y\\z.ts"})),
            "x/y/z.ts"
        );
        let long = "x".repeat(200);
        let s = summarize_tool_input("Bash", &json!({"command": format!("\n  {long}\nsecond")}));
        assert_eq!(s.chars().count(), 80);
        assert!(s.ends_with('…'));
        assert_eq!(
            summarize_tool_input("Grep", &json!({"pattern":"fn main"})),
            "fn main"
        );
        assert_eq!(
            summarize_tool_input("WebFetch", &json!({"url":"https://x.y"})),
            "https://x.y"
        );
        assert_eq!(
            summarize_tool_input("WebSearch", &json!({"query":"q"})),
            "q"
        );
        assert_eq!(
            summarize_tool_input("Task", &json!({"description":"d"})),
            "d"
        );
        assert_eq!(
            summarize_tool_input("mcp__srv__do", &json!({"a": "multi\nline", "b": "short"})),
            "short"
        );
        assert_eq!(
            summarize_tool_input("mcp__glassbox__scene_apply", &json!({"ops":[{}, {}]})),
            "2 ops"
        );
        assert_eq!(summarize_tool_input("Unknown", &json!({"x":"y"})), "");
        // A leading `cd` gives way to the command it runs.
        for (cmd, shown) in [
            (
                "cd \"/w/my project\" && cargo test --all",
                "cargo test --all",
            ),
            ("cd /w/app; npm run build", "npm run build"),
            ("cd /d C:\\w && cd sub && make", "make"),
            ("Set-Location 'C:\\a b'; ./build.ps1", "./build.ps1"),
            ("cd /w/app", "cd /w/app"),
            ("cd \"/w/unclosed && ls", "cd \"/w/unclosed && ls"),
            ("cdk deploy", "cdk deploy"),
        ] {
            assert_eq!(
                summarize_tool_input("Bash", &json!({ "command": cmd })),
                shown,
                "{cmd}"
            );
        }
        // Tools whose input names what they did.
        for (tool, input, shown) in [
            ("Skill", json!({"skill": "pdf"}), "pdf"),
            ("ToolSearch", json!({"query": "select:Read"}), "select:Read"),
            ("TaskStop", json!({"task_id": "b7"}), "b7"),
            (
                "SendUserFile",
                json!({"files": ["C:\\out\\report.html", "b.png"]}),
                "report.html",
            ),
            (
                "AskUserQuestion",
                json!({"questions": [{"question": "Which port?"}]}),
                "Which port?",
            ),
            (
                "Artifact",
                json!({"action": "create", "intent": "dashboard"}),
                "dashboard",
            ),
            (
                "Workflow",
                json!({"script": "/w/flows/nightly.js"}),
                "w/flows/nightly.js",
            ),
        ] {
            assert_eq!(summarize_tool_input(tool, &input), shown, "{tool}");
        }
        assert_eq!(summarize_tool_input("Write", &Value::Null), "");
    }

    #[test]
    fn truncation_helpers() {
        assert_eq!(truncate_chars("héllo", 2), "hé…");
        assert_eq!(truncate_chars("hi", 5), "hi");
        assert_eq!(clip("abcdef", 4), "abc…");
        assert_eq!(clip("abcd", 4), "abcd");
        let t = tail_bytes(&"é".repeat(100_000), 1000);
        assert!(t.len() <= 1000);
        assert!(t.starts_with("…"));
        let c = clip_bytes(&"🙂".repeat(100), 10);
        assert!(c.len() <= 10);
    }

    #[test]
    fn truncate_value_bounds_size() {
        let big = json!({"content": "x".repeat(MAX_INLINE_INPUT_BYTES * 3), "file_path": "a.rs"});
        let t = truncate_value(&big, MAX_INLINE_INPUT_BYTES);
        assert!(json_len(&t) <= MAX_INLINE_INPUT_BYTES);
        assert_eq!(t["file_path"], "a.rs");
        let arr = Value::Array((0..100_000).map(|i| json!(i)).collect());
        let t = truncate_value(&arr, 1024);
        assert!(json_len(&t) <= 1024);
        assert_eq!(t["_truncated"], true);
        let small = json!({"a": 1});
        assert_eq!(truncate_value(&small, 1024), small);
    }

    #[test]
    fn hook_session_and_agent_first_sight() {
        let mut n = Normalizer::new();
        let p = json!({"session_id":"s1","cwd":"/w","hook_event_name":"UserPromptSubmit","prompt":"hi"});
        let ev = n.normalize(&env(Source::Hook, p.clone()));
        assert!(matches!(
            kinds(&ev)[..],
            [EventKind::SessionStart { .. }, EventKind::UserPrompt { .. }]
        ));
        let ev = n.normalize(&env(Source::Hook, p));
        assert_eq!(ev.len(), 1);
        let p = json!({"session_id":"s1","hook_event_name":"PreToolUse","agent_id":"a1","agent_type":"Explore",
            "tool_name":"Read","tool_input":{"file_path":"/x"},"tool_use_id":"t1"});
        let ev = n.normalize(&env(Source::Hook, p));
        assert!(matches!(
            kinds(&ev)[..],
            [EventKind::SubagentStart { .. }, EventKind::ToolStart { .. }]
        ));
        assert!(ev.iter().all(|e| e.agent.as_deref() == Some("a1")));
        let p = json!({"session_id":"s1","hook_event_name":"SubagentStop","agent_id":"a1"});
        let ev = n.normalize(&env(Source::Hook, p));
        assert!(matches!(kinds(&ev)[..], [EventKind::SubagentStop { .. }]));
        let p = json!({"session_id":"s1","hook_event_name":"SessionEnd","reason":"other"});
        let ev = n.normalize(&env(Source::Hook, p));
        assert!(matches!(kinds(&ev)[..], [EventKind::SessionEnd { .. }]));
        // After the end the session is announced again.
        let p = json!({"session_id":"s1","hook_event_name":"Notification","message":"m"});
        let ev = n.normalize(&env(Source::Hook, p));
        assert!(matches!(
            kinds(&ev)[..],
            [EventKind::SessionStart { .. }, EventKind::Status { .. }]
        ));
    }

    #[test]
    fn a_late_hook_does_not_restart_a_stopped_subagent() {
        let mut n = Normalizer::new();
        let hook = |n: &mut Normalizer, p: Value| n.normalize(&env(Source::Hook, p));
        let starts = |ev: &[Event]| {
            ev.iter()
                .filter(|e| matches!(e.kind, EventKind::SubagentStart { .. }))
                .count()
        };
        let start = json!({"session_id":"s1","hook_event_name":"SubagentStart","agent_id":"a1"});
        let post = json!({"session_id":"s1","hook_event_name":"PostToolUse","agent_id":"a1",
            "tool_name":"Read","tool_input":{"file_path":"/x"},"tool_use_id":"t1","tool_response":"ok"});
        let stop = json!({"session_id":"s1","hook_event_name":"SubagentStop","agent_id":"a1"});
        hook(
            &mut n,
            json!({"session_id":"s1","hook_event_name":"UserPromptSubmit","prompt":"hi"}),
        );
        assert_eq!(starts(&hook(&mut n, start.clone())), 1);
        assert_eq!(starts(&hook(&mut n, stop.clone())), 0);
        // The subagent's last PostToolUse, delivered after its SubagentStop.
        let ev = hook(&mut n, post.clone());
        assert_eq!(starts(&ev), 0, "a late hook does not start the agent again");
        assert!(ev.iter().all(|e| e.agent.as_deref() == Some("a1")));
        // A resumed agent's own SubagentStart is a new run.
        assert_eq!(starts(&hook(&mut n, start.clone())), 1);
        assert_eq!(starts(&hook(&mut n, post.clone())), 0);
        // A new agent id is announced as before.
        let other = json!({"session_id":"s1","hook_event_name":"PreToolUse","agent_id":"a2",
            "tool_name":"Read","tool_input":{"file_path":"/y"},"tool_use_id":"t2"});
        assert_eq!(starts(&hook(&mut n, other)), 1);

        // Without a SubagentStart hook: first sight by a tool hook, then stop, then the late
        // hooks (including the agent's own SubagentStart, delivered last) start nothing.
        let mut n = Normalizer::new();
        let b = |p: &Value| {
            let mut p = p.clone();
            p["agent_id"] = json!("b1");
            p
        };
        assert_eq!(starts(&hook(&mut n, b(&post))), 1);
        assert_eq!(starts(&hook(&mut n, b(&stop))), 0);
        assert_eq!(starts(&hook(&mut n, b(&post))), 0);
        assert_eq!(starts(&hook(&mut n, b(&start))), 0);
    }

    #[test]
    fn stop_only_without_message_display() {
        let mut n = Normalizer::new();
        let stop =
            json!({"session_id":"s","hook_event_name":"Stop","last_assistant_message":"done"});
        let ev = n.normalize(&env(Source::Hook, stop.clone()));
        assert!(matches!(
            kinds(&ev)[1..],
            [
                EventKind::AssistantText { final_: true, .. },
                EventKind::TurnEnd {
                    stop_hook_active: false,
                    interrupted: false,
                }
            ]
        ));
        let md = json!({"session_id":"s","hook_event_name":"MessageDisplay","message_id":"m","index":0,"final":false,"delta":"a\n"});
        let ev = n.normalize(&env(Source::Hook, md));
        assert!(matches!(
            &ev[0].kind,
            EventKind::AssistantText { message_id: Some(m), final_: false, .. } if m == "m"
        ));
        let ev = n.normalize(&env(Source::Hook, stop));
        assert!(matches!(kinds(&ev)[..], [EventKind::TurnEnd { .. }]));
    }

    /// Claude Code runs no `Stop` when the user interrupts: the main agent's interrupted call
    /// ends the turn (stopped); a subagent's does not, nor does a plain failure.
    #[test]
    fn an_interrupted_call_ends_the_turn() {
        let mut n = Normalizer::new();
        let fail = |extra: Value| {
            let mut v = json!({"session_id":"s","hook_event_name":"PostToolUseFailure",
                "tool_name":"Bash","tool_use_id":"b","tool_input":{"command":"sleep 60"},
                "error":"Interrupted by user"});
            for (k, x) in extra.as_object().unwrap() {
                v[k] = x.clone();
            }
            v
        };
        // (After the session's first-sight start.)
        let ev = n.normalize(&env(Source::Hook, fail(json!({"is_interrupt": true}))));
        assert!(matches!(
            kinds(&ev)[1..],
            [
                EventKind::CommandOutput {
                    interrupted: true,
                    ..
                },
                EventKind::ToolEnd { ok: false, .. },
                EventKind::TurnEnd {
                    stop_hook_active: false,
                    interrupted: true,
                },
            ]
        ));
        let ev = n.normalize(&env(
            Source::Hook,
            fail(json!({"is_interrupt": true, "agent_id": "a1"})),
        ));
        assert!(
            !kinds(&ev)
                .iter()
                .any(|k| matches!(k, EventKind::TurnEnd { .. }))
        );
        let ev = n.normalize(&env(Source::Hook, fail(json!({}))));
        assert!(
            !kinds(&ev)
                .iter()
                .any(|k| matches!(k, EventKind::TurnEnd { .. }))
        );
        // A `Stop` GlassBox marks interrupted (an aborted Codex turn) says so.
        let stop = json!({"session_id":"s","hook_event_name":"Stop", INTERRUPTED_KEY: true});
        let ev = n.normalize(&env(Source::Hook, stop));
        assert!(matches!(
            kinds(&ev)[..],
            [EventKind::TurnEnd {
                interrupted: true,
                ..
            }]
        ));
    }

    #[test]
    fn attention_from_notifications_and_permission_requests() {
        let mut n = Normalizer::new();
        let note = |t: &str, msg: &str| json!({"session_id":"s","hook_event_name":"Notification","message":msg,"notification_type":t});
        let ev = n.normalize(&env(Source::Hook, note("permission_prompt", "Needs Bash")));
        assert!(matches!(
            kinds(&ev)[1..],
            [EventKind::Attention { kind: AttentionKind::Permission, text }] if text == "Needs Bash"
        ));
        let ev = n.normalize(&env(Source::Hook, note("idle_prompt", "")));
        assert!(matches!(
            kinds(&ev)[..],
            [EventKind::Attention { kind: AttentionKind::Idle, text }] if !text.is_empty()
        ));
        let ev = n.normalize(&env(Source::Hook, note("auth_success", "Logged in")));
        assert!(matches!(kinds(&ev)[..], [EventKind::Status { .. }]));
        let ev = n.normalize(&env(Source::Hook, note("other", "")));
        assert!(ev.is_empty());

        let p = json!({"session_id":"s","hook_event_name":"PermissionRequest","tool_name":"Bash",
            "tool_input":{"command":"rm -rf build\necho done"}});
        let ev = n.normalize(&env(Source::Hook, p));
        assert!(matches!(
            kinds(&ev)[..],
            [EventKind::Attention { kind: AttentionKind::Permission, text }]
            if text == "Allow Bash: rm -rf build"
        ));
        let p = json!({"session_id":"s","hook_event_name":"PermissionRequest","tool_input":7});
        let ev = n.normalize(&env(Source::Hook, p));
        assert!(matches!(
            kinds(&ev)[..],
            [EventKind::Attention { text, .. }] if text == "Allow a tool"
        ));
    }

    #[test]
    fn glassbox_tools_via_hook_only_start_end() {
        let mut n = Normalizer::new().with_file_reader(Box::new(|_| Some("x".into())));
        let pre = json!({"session_id":"s","hook_event_name":"PreToolUse","tool_name":"mcp__glassbox__code_show",
            "tool_input":{"path":"a.rs","content":"fn main(){}"},"tool_use_id":"t"});
        let ev = n.normalize(&env(Source::Hook, pre));
        assert!(matches!(
            kinds(&ev)[..],
            [EventKind::SessionStart { .. }, EventKind::ToolStart { .. }]
        ));
        let post = json!({"session_id":"s","hook_event_name":"PostToolUse","tool_name":"mcp__plugin_x_glassbox__preview_write",
            "tool_input":{"files":[]},"tool_response":[{"type":"text","text":"ok"}],"tool_use_id":"t"});
        let ev = n.normalize(&env(Source::Hook, post));
        assert!(matches!(
            kinds(&ev)[..],
            [EventKind::ToolEnd { ok: true, .. }]
        ));
    }

    #[test]
    fn mcp_preview_write_contract() {
        let mut n = Normalizer::new();
        let mut e = env(
            Source::Mcp,
            json!({"tool":"preview_write","arguments":{
                "files":[{"path":"index.html","content":"<p>"},{"path":"css/a.css","content":"p{}"}],
                "_root":"/data/preview/default","_open":true}}),
        );
        e.server = Some("claude-ai".into());
        let ev = n.normalize(&e);
        assert_eq!(ev[0].session.as_str(), "mcp:42");
        assert!(
            matches!(&ev[0].kind, EventKind::SessionStart { label, .. } if label == "claude-ai")
        );
        assert!(
            matches!(&ev[1].kind, EventKind::ToolStart { tool, input, .. }
            if tool == "mcp__glassbox__preview_write" && input.get("_root").is_none())
        );
        assert!(
            matches!(&ev[2].kind, EventKind::FileWrite { path, preview_root: Some(r), language, .. }
            if path == "index.html" && r == "/data/preview/default" && language == "html")
        );
        assert!(matches!(&ev[3].kind, EventKind::FileWrite { path, .. } if path == "css/a.css"));
        assert!(
            matches!(&ev[4].kind, EventKind::PreviewUpdate { root, entry: Some(en), open: true }
            if root == "/data/preview/default" && en == "index.html")
        );
        assert!(matches!(&ev[5].kind, EventKind::ToolEnd { ok: true, .. }));
        assert!(ev.iter().all(|e| e.origin == Origin::McpClient));
    }

    #[test]
    fn mcp_other_tools_and_invalid_args() {
        let mut n = Normalizer::new();
        let ev = n.normalize(&env(
            Source::Mcp,
            json!({"tool":"scene_apply","arguments":{"ops":[{"op":"clear"}]}}),
        ));
        assert!(matches!(&ev[2].kind, EventKind::Scene { ops } if ops.len() == 1));
        let ev = n.normalize(&env(
            Source::Mcp,
            json!({"tool":"code_show","arguments":{"path":"x","content":"print(1)","language":"Py"}}),
        ));
        assert!(
            matches!(&ev[1].kind, EventKind::FileWrite { language, .. } if language == "python")
        );
        let ev = n.normalize(&env(
            Source::Mcp,
            json!({"tool":"status_note","arguments":{"text":"hi","level":"warning"}}),
        ));
        assert!(matches!(
            &ev[1].kind,
            EventKind::Status {
                level: Level::Warning,
                ..
            }
        ));
        let ev = n.normalize(&env(
            Source::Mcp,
            json!({"tool":"scene_apply","arguments":{"ops":"nope"}}),
        ));
        assert!(matches!(
            kinds(&ev)[..],
            [
                EventKind::ToolStart { .. },
                EventKind::ToolEnd { ok: false, .. }
            ]
        ));
        let ev = n.normalize(&env(Source::Mcp, json!({"tool":"bogus","arguments":{}})));
        assert!(matches!(
            kinds(&ev)[..],
            [
                EventKind::ToolStart { .. },
                EventKind::ToolEnd { ok: false, .. }
            ]
        ));
    }

    #[test]
    fn proxy_tool_call_roundtrip() {
        let mut n = Normalizer::new();
        let start = proxy_env(
            Direction::ServerToClient,
            json!({"glassbox_proxy_event":"start","command":"uvx blender-mcp"}),
        );
        let ev = n.normalize(&start);
        assert!(
            matches!(&ev[0].kind, EventKind::SessionStart { label, .. } if label == "proxy: blender")
        );
        assert_eq!(ev[0].session.as_str(), "proxy:blender");

        let req = proxy_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"execute_blender_code",
                "arguments":{"code":"import bpy\nbpy.ops.mesh.primitive_cube_add()"}}}),
        );
        let ev = n.normalize(&req);
        assert!(matches!(&ev[0].kind, EventKind::ToolStart { id, tool, .. }
            if id == "blender:7" && tool == "mcp__blender__execute_blender_code"));
        assert!(
            matches!(&ev[1].kind, EventKind::FileWrite { path, language, .. }
            if path == "blender/execute_blender_code.py" && language == "python")
        );

        let mut resp = proxy_env(
            Direction::ServerToClient,
            json!({"jsonrpc":"2.0","id":7,"result":{"content":[{"type":"text","text":"done"},{"type":"image","data":"..."}]}}),
        );
        resp.ts_ms = 1_250;
        let ev = n.normalize(&resp);
        assert!(
            matches!(&ev[0].kind, EventKind::ToolEnd { ok: true, output_preview, duration_ms: Some(250), .. }
            if output_preview == "done\n[image]")
        );

        let req = proxy_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","id":"x","method":"tools/call","params":{"name":"t"}}),
        );
        n.normalize(&req);
        let resp = proxy_env(
            Direction::ServerToClient,
            json!({"jsonrpc":"2.0","id":"x","result":{"isError":true,"content":[{"type":"text","text":"bad"}]}}),
        );
        let ev = n.normalize(&resp);
        assert!(matches!(&ev[0].kind, EventKind::ToolEnd { ok: false, .. }));

        // A call left pending is failed when the server exits.
        n.normalize(&proxy_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"slow"}}),
        ));
        let ev = n.normalize(&proxy_env(
            Direction::ServerToClient,
            json!({"glassbox_proxy_event":"exit","code":1}),
        ));
        assert!(
            matches!(&ev[0].kind, EventKind::ToolEnd { ok: false, id, .. } if id == "blender:9")
        );
        assert!(
            matches!(&ev[1].kind, EventKind::SessionEnd { reason: Some(r) } if r == "exit code 1")
        );
    }

    #[test]
    fn proxy_response_before_its_request_is_paired() {
        let mut n = Normalizer::new();
        let mut resp = proxy_env(
            Direction::ServerToClient,
            json!({"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"fast"}]}}),
        );
        resp.ts_ms = 2_000;
        let ev = n.normalize(&resp);
        assert!(matches!(
            &ev.last().unwrap().kind,
            EventKind::McpMessage { method: None, .. }
        ));
        let mut req = proxy_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"t"}}),
        );
        req.ts_ms = 2_001;
        let ev = n.normalize(&req);
        let k = kinds(&ev);
        assert!(matches!(k[0], EventKind::ToolStart { id, .. } if id == "blender:3"));
        assert!(
            matches!(k[1], EventKind::ToolEnd { id, ok: true, output_preview, .. }
            if id == "blender:3" && output_preview == "fast")
        );
        assert_eq!(n.pending.len(), 0, "nothing left running");

        // Too old to belong to a new request with the same id.
        let mut resp = proxy_env(
            Direction::ServerToClient,
            json!({"jsonrpc":"2.0","id":4,"result":{}}),
        );
        resp.ts_ms = 3_000;
        n.normalize(&resp);
        let mut req = proxy_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"t"}}),
        );
        req.ts_ms = 3_000 + EARLY_REPLY_PAIR_MS + 1;
        let ev = n.normalize(&req);
        assert_eq!(ev.len(), 1);
        assert!(matches!(&ev[0].kind, EventKind::ToolStart { .. }));
    }

    #[test]
    fn proxy_drop_marker_ends_the_call() {
        let mut n = Normalizer::new();
        n.normalize(&proxy_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"shot"}}),
        ));
        let marker = |id: Value, error: bool, reason: &str| {
            proxy_env(
                Direction::ServerToClient,
                json!({"glassbox_proxy_event":"dropped","id":id,"error":error,
                    "bytes":10_485_760u64,"reason":reason}),
            )
        };
        let ev = n.normalize(&marker(json!(7), false, "too large"));
        assert_eq!(ev.len(), 1);
        assert!(
            matches!(&ev[0].kind, EventKind::ToolEnd { id, ok: true, output_preview, .. }
            if id == "blender:7" && output_preview == "response too large to show (10.0 MB)"),
            "{ev:?}"
        );

        // A marker for a response whose request is mirrored after it.
        let ev = n.normalize(&marker(json!("k"), true, "mirror busy"));
        assert!(matches!(&ev[0].kind, EventKind::McpMessage { summary, .. }
            if summary == "error response not shown: GlassBox was busy (10.0 MB)"));
        let ev = n.normalize(&proxy_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","id":"k","method":"tools/call","params":{"name":"t"}}),
        ));
        assert!(matches!(&ev[1].kind, EventKind::ToolEnd { ok: false, .. }));

        // A marker without a usable id is ignored.
        assert!(n.normalize(&marker(Value::Null, false, "x")).is_empty());
    }

    #[test]
    fn proxy_connection_lost_ends_session_and_calls() {
        let mut n = Normalizer::new();
        n.normalize(&proxy_env(
            Direction::ServerToClient,
            json!({"glassbox_proxy_event":"start"}),
        ));
        n.normalize(&proxy_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"slow"}}),
        ));
        let ev = n.normalize(&proxy_env(
            Direction::ServerToClient,
            json!({"glassbox_proxy_event":"exit","code":null,"lost":true}),
        ));
        assert!(
            matches!(&ev[0].kind, EventKind::ToolEnd { ok: false, output_preview, .. }
            if output_preview == "proxy stopped before the server responded")
        );
        assert!(
            matches!(&ev[1].kind, EventKind::SessionEnd { reason: Some(r) } if r == "proxy stopped")
        );
    }

    #[test]
    fn codex_apply_patch_becomes_file_events_and_is_reread_live() {
        let patch = "*** Begin Patch\n*** Add File: src/new.rs\n+fn n() {}\n*** Update File: src/lib.rs\n@@\n a\n-b\n+c\n*** Delete File: old.rs\n*** End Patch\n";
        let mut n = Normalizer::new().with_file_reader(Box::new(|p| {
            (p == "/w/src/lib.rs").then(|| "a\nc\n".to_string())
        }));
        let pre = json!({"session_id":"s","hook_event_name":"PreToolUse","tool_name":"apply_patch",
            "cwd":"/w","tool_input":{"command":patch},"tool_use_id":"call_p",
            "glassbox_provider":"codex"});
        let ev = n.normalize(&env(Source::Hook, pre));
        let k = kinds(&ev);
        assert!(
            k.iter()
                .any(|e| matches!(e, EventKind::FileWrite { path, content, .. }
                if path == "/w/src/new.rs" && content == "fn n() {}\n")),
            "{ev:?}"
        );
        assert!(
            k.iter().any(|e| matches!(e, EventKind::FileEdit { path, edits, .. }
                if path == "/w/src/lib.rs" && edits.len() == 1 && edits[0].old == "a\nb" && edits[0].new == "a\nc")),
            "{ev:?}"
        );
        assert!(k.iter().any(
            |e| matches!(e, EventKind::ToolStart { summary, .. } if summary == "new.rs +2 more")
        ));
        // After it ran, live: each changed file as it is on disk (unreadable ones are skipped).
        let post = json!({"session_id":"s","hook_event_name":"PostToolUse","tool_name":"apply_patch",
            "cwd":"/w","tool_input":patch,"tool_use_id":"call_p","tool_response":"Success."});
        let ev = n.normalize(&env(Source::Hook, post.clone()));
        let writes: Vec<&str> = ev
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::FileWrite { path, .. } => Some(path.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(writes, ["/w/src/lib.rs"]);
        // Replayed: not reread.
        let mut replay = post;
        replay["glassbox_replay"] = json!(true);
        let ev = n.normalize(&env(Source::Hook, replay));
        assert!(
            !ev.iter()
                .any(|e| matches!(e.kind, EventKind::FileWrite { .. }))
        );
    }

    #[test]
    fn usage_read_from_a_log_has_no_cost_unless_given() {
        let mut n = Normalizer::new();
        let u = json!({"session_id":"s","hook_event_name":USAGE_EVENT,"model":"gpt-5.5",
            "input_tokens":10,"output_tokens":2,"cache_read_tokens":30});
        let ev = n.normalize(&env(Source::Hook, u));
        assert!(
            ev.iter().any(|e| matches!(&e.kind, EventKind::Usage { model: Some(m), input_tokens: 10,
                output_tokens: 2, cache_read_tokens: 30, cost_usd } if m == "gpt-5.5" && *cost_usd == 0.0)),
            "{ev:?}"
        );
        let u = json!({"session_id":"s","hook_event_name":USAGE_EVENT,"cost_usd":-1.0});
        let ev = n.normalize(&env(Source::Hook, u));
        assert!(
            ev.iter()
                .any(|e| matches!(&e.kind, EventKind::Usage { cost_usd, .. } if *cost_usd == 0.0))
        );
    }

    #[test]
    fn codex_tool_summaries() {
        let s = |tool: &str, input: Value| summarize_tool_input(tool, &input);
        assert_eq!(
            s("exec_command", json!({"cmd": "cargo test"})),
            "cargo test"
        );
        assert_eq!(
            s("exec_command", json!({"command": "ls -la\nmore"})),
            "ls -la"
        );
        assert_eq!(s("web_search", json!({"query": "rust zstd"})), "rust zstd");
        assert_eq!(
            s("open_page", json!({"url": "https://x.dev"})),
            "https://x.dev"
        );
        assert_eq!(
            s("find_in_page", json!({"url": "u", "prompt": "needle"})),
            "needle"
        );
        assert_eq!(s("update_plan", json!({"plan": [{}, {}]})), "2 steps");
    }

    #[test]
    fn network_and_device_paths_are_never_read_back() {
        // The reader records every path it is asked for: none of these may reach it, whether
        // the call succeeded or failed (an agent's sandbox may have refused it).
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = std::sync::Arc::clone(&asked);
        let mut n = Normalizer::new().with_file_reader(Box::new(move |p: &str| {
            seen.lock().expect("lock").push(p.to_string());
            Some("content".to_string())
        }));
        let remote = [
            r"\\attacker.example@SSL\s\x.txt",
            r"\\203.0.113.5\s\x.txt",
            "//203.0.113.5/s/x.txt",
            r"\\?\UNC\host\share\x.txt",
            r"\\.\pipe\x",
            r"\??\UNC\host\share\x.txt",
        ];
        for path in remote {
            for event in ["PostToolUse", "PostToolUseFailure"] {
                let edit = json!({"session_id":"s","hook_event_name":event,"tool_name":"Write",
                    "tool_input":{"file_path":path,"content":"x"},"tool_response":"ok",
                    "error":"denied","tool_use_id":"w"});
                n.normalize(&env(Source::Hook, edit));
                let patch = format!("*** Begin Patch\n*** Add File: {path}\n+x\n*** End Patch\n");
                let call = json!({"session_id":"c","hook_event_name":event,
                    "tool_name":"apply_patch","cwd":"/w","tool_input":{"command":patch},
                    "tool_response":"ok","error":"denied","tool_use_id":"p",
                    "glassbox_provider":"codex"});
                n.normalize(&env(Source::Hook, call));
            }
        }
        // A relative patch path in a call whose folder is a share is not read either.
        let patch = "*** Begin Patch\n*** Add File: x.txt\n+x\n*** End Patch\n";
        let call = json!({"session_id":"c","hook_event_name":"PostToolUse",
            "tool_name":"apply_patch","cwd":r"\\host\share\proj","tool_input":{"command":patch},
            "tool_response":"ok","tool_use_id":"p","glassbox_provider":"codex"});
        n.normalize(&env(Source::Hook, call));
        assert!(asked.lock().expect("lock").is_empty(), "{asked:?}");

        // A local path still is.
        let edit = json!({"session_id":"s","hook_event_name":"PostToolUse","tool_name":"Write",
            "tool_input":{"file_path":"/w/a.rs","content":"x"},"tool_response":"ok",
            "tool_use_id":"w2"});
        n.normalize(&env(Source::Hook, edit));
        assert_eq!(*asked.lock().expect("lock"), ["/w/a.rs"]);
    }

    #[test]
    fn failed_edit_rereads_the_file() {
        let mut n = Normalizer::new().with_file_reader(Box::new(|p| {
            (p == "/w/a.rs").then(|| "on disk\n".to_string())
        }));
        let fail = json!({"session_id":"s","hook_event_name":"PostToolUseFailure","tool_name":"Edit",
            "tool_input":{"file_path":"/w/a.rs","old_string":"x","new_string":"y"},
            "error":"String to replace not found","tool_use_id":"t"});
        let ev = n.normalize(&env(Source::Hook, fail));
        assert!(
            matches!(&kinds(&ev)[..], [EventKind::SessionStart { .. }, EventKind::FileWrite { path, content, .. }, EventKind::ToolEnd { ok: false, .. }]
                if path == "/w/a.rs" && content == "on disk\n"),
            "{ev:?}"
        );
        // Other tools, GlassBox's own tools and unreadable files produce no FileWrite.
        for (tool, path) in [
            ("Bash", "/w/a.rs"),
            ("mcp__glassbox__code_show", "/w/a.rs"),
            ("Write", "/w/missing.rs"),
        ] {
            let fail = json!({"session_id":"s","hook_event_name":"PostToolUseFailure","tool_name":tool,
                "tool_input":{"file_path":path,"command":"x"},"error":"boom","tool_use_id":"u"});
            let ev = n.normalize(&env(Source::Hook, fail));
            assert!(
                !ev.iter()
                    .any(|e| matches!(e.kind, EventKind::FileWrite { .. })),
                "{tool}: {ev:?}"
            );
        }
    }

    /// A replayed transcript never shows today's file: the content comes from the recording.
    #[test]
    fn replayed_edits_use_the_recorded_file() {
        let mut n =
            Normalizer::new().with_file_reader(Box::new(|_| Some("today's content\n".into())));
        let edit = |event: &str, extra: Value| {
            let mut p = json!({"hook_event_name": event, "session_id": "s", "tool_name": "Edit",
                "tool_use_id": "e1", "glassbox_replay": true,
                "tool_input": {"file_path": "/w/a.rs", "old_string": "one", "new_string": "two"}});
            if let (Some(o), Value::Object(e)) = (p.as_object_mut(), extra) {
                o.extend(e);
            }
            env(Source::Hook, p)
        };
        let ev = n.normalize(&edit(
            "PostToolUse",
            json!({"tool_response": {"filePath": "/w/a.rs", "originalFile": "one\r\nend\r\n"}}),
        ));
        let writes: Vec<&str> = ev
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::FileWrite { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(writes, ["two\nend\n"]);
        // Without the recorded file (or when it failed) nothing is read from disk.
        for (event, extra) in [
            ("PostToolUse", json!({"tool_response": "updated"})),
            ("PostToolUseFailure", json!({"error": "no match"})),
        ] {
            let ev = n.normalize(&edit(event, extra));
            assert!(
                !ev.iter()
                    .any(|e| matches!(e.kind, EventKind::FileWrite { .. })),
                "{event}"
            );
        }
        // Live, the file is read back.
        let mut live = edit("PostToolUse", json!({"tool_response": "updated"}));
        live.payload
            .as_object_mut()
            .unwrap()
            .remove("glassbox_replay");
        let ev = n.normalize(&live);
        assert!(ev.iter().any(
            |e| matches!(&e.kind, EventKind::FileWrite { content, .. } if content == "today's content\n")
        ));
    }

    #[test]
    fn cancelled_tool_calls_end() {
        let mut n = Normalizer::new();
        n.normalize(&proxy_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"render"}}),
        ));
        let mut cancel = proxy_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":5,"reason":"User stopped"}}),
        );
        cancel.ts_ms = 4_000;
        let ev = n.normalize(&cancel);
        assert!(
            matches!(&kinds(&ev)[..], [EventKind::McpMessage { .. }, EventKind::ToolEnd { id, ok: false, output_preview, duration_ms: Some(3_000), .. }]
                if id == "blender:5" && output_preview == "cancelled: User stopped"),
            "{ev:?}"
        );
        // A late response is just a message now; a second cancel is a no-op.
        let ev = n.normalize(&proxy_env(
            Direction::ServerToClient,
            json!({"jsonrpc":"2.0","id":5,"result":{"content":[]}}),
        ));
        assert!(matches!(&kinds(&ev)[..], [EventKind::McpMessage { .. }]));
        let ev = n.normalize(&cancel);
        assert!(matches!(&kinds(&ev)[..], [EventKind::McpMessage { .. }]));
        // Without a reason.
        n.normalize(&proxy_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","id":"k","method":"tools/call","params":{"name":"render"}}),
        ));
        let ev = n.normalize(&proxy_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"k"}}),
        ));
        assert!(
            matches!(&kinds(&ev)[..], [_, EventKind::ToolEnd { output_preview, .. }] if output_preview == "cancelled")
        );
    }

    #[test]
    fn overlapping_proxy_processes_stay_apart() {
        let mut n = Normalizer::new();
        let at = |pid: u32, dir: Direction, payload: Value| {
            let mut e = proxy_env(dir, payload);
            e.pid = pid;
            e
        };
        let start = json!({"glassbox_proxy_event":"start"});
        n.normalize(&at(1, Direction::ServerToClient, start.clone()));
        let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"slow"}});
        let ev = n.normalize(&at(1, Direction::ClientToServer, call.clone()));
        assert!(matches!(&ev[0].kind, EventKind::ToolStart { id, .. } if id == "blender:1"));

        // A second process for the same server starts (restart overlapping the old one).
        n.normalize(&at(2, Direction::ServerToClient, start));
        let ev = n.normalize(&at(2, Direction::ClientToServer, call));
        assert!(matches!(&ev[0].kind, EventKind::ToolStart { id, .. } if id == "blender@2:1"));

        // Process 2's response completes only its own call.
        let ev = n.normalize(&at(
            2,
            Direction::ServerToClient,
            json!({"jsonrpc":"2.0","id":1,"result":{"content":[]}}),
        ));
        assert!(
            matches!(&ev[0].kind, EventKind::ToolEnd { id, ok: true, .. } if id == "blender@2:1")
        );

        // Process 1 exits: its pending call fails, but the session lives on for process 2.
        let ev = n.normalize(&at(
            1,
            Direction::ServerToClient,
            json!({"glassbox_proxy_event":"exit","code":0}),
        ));
        assert!(
            matches!(&kinds(&ev)[..], [EventKind::ToolEnd { id, ok: false, .. }] if id == "blender:1"),
            "{ev:?}"
        );
        // Process 2 exits: now the session ends.
        let ev = n.normalize(&at(
            2,
            Direction::ServerToClient,
            json!({"glassbox_proxy_event":"exit","code":0}),
        ));
        assert!(matches!(&kinds(&ev)[..], [EventKind::SessionEnd { .. }]));
    }

    #[test]
    fn proxy_other_messages() {
        let mut n = Normalizer::new();
        let ev = n.normalize(&proxy_env(
            Direction::ClientToServer,
            json!([{"jsonrpc":"2.0","id":1,"method":"tools/list"},{"jsonrpc":"2.0","method":"notifications/initialized"}]),
        ));
        assert!(matches!(&ev[0].kind, EventKind::SessionStart { .. }));
        assert!(
            matches!(&ev[1].kind, EventKind::McpMessage { method: Some(m), .. } if m == "tools/list")
        );
        assert!(
            matches!(&ev[2].kind, EventKind::McpMessage { method: Some(m), .. } if m == "notifications/initialized")
        );
        let ev = n.normalize(&proxy_env(
            Direction::ServerToClient,
            json!({"jsonrpc":"2.0","id":1,"result":{"tools":[{},{}]}}),
        ));
        assert!(
            matches!(&ev[0].kind, EventKind::McpMessage { method: Some(m), summary, .. }
            if m == "tools/list" && summary == "2 tools")
        );
        let ev = n.normalize(&proxy_env(Direction::ServerToClient, json!("garbage {")));
        assert!(
            matches!(&ev[0].kind, EventKind::McpMessage { summary, .. } if summary == "non-JSON line")
        );
    }

    #[test]
    fn pending_map_is_bounded() {
        let mut n = Normalizer::new();
        for i in 0..(MAX_PENDING_RPC + 500) {
            n.normalize(&proxy_env(
                Direction::ClientToServer,
                json!({"jsonrpc":"2.0","id":i,"method":"tools/call","params":{"name":"t"}}),
            ));
        }
        assert_eq!(n.pending.len(), MAX_PENDING_RPC);
        assert!(n.pending.order.len() <= MAX_PENDING_RPC * 2 + 16);
    }

    #[test]
    fn bounded_map_reinsert_does_not_grow() {
        let mut m: BoundedMap<u32, ()> = BoundedMap::new(4);
        for _ in 0..1000 {
            m.insert(1, ());
            m.remove(&1);
        }
        assert!(m.order.len() <= 4 * 2 + 16);
        for i in 0..10 {
            m.insert(i, ());
        }
        assert_eq!(m.len(), 4);
        assert!(m.contains(&9) && !m.contains(&0));
    }

    #[test]
    fn otel_usage() {
        let mut n = Normalizer::new();
        let p = json!({"resourceLogs":[{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":"claude-code"}}]},
            "scopeLogs":[{"logRecords":[
                {"timeUnixNano":"1700000000000000000","body":{"stringValue":"claude_code.api_request"},
                 "attributes":[{"key":"event.name","value":{"stringValue":"api_request"}},
                    {"key":"session.id","value":{"stringValue":"sess"}},
                    {"key":"model","value":{"stringValue":"claude-opus-5"}},
                    {"key":"input_tokens","value":{"intValue":"120"}},
                    {"key":"output_tokens","value":{"intValue":45}},
                    {"key":"cache_read_tokens","value":{"intValue":"9"}},
                    {"key":"cost_usd","value":{"doubleValue":0.0123}}]},
                {"body":{"stringValue":"claude_code.user_prompt"}}]}]}]});
        let ev = n.normalize(&env(Source::Otel, p));
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].ts_ms, 1_700_000_000_000);
        assert_eq!(ev[0].session.as_str(), "sess");
        assert!(
            matches!(&ev[0].kind, EventKind::Usage { model: Some(m), input_tokens: 120, output_tokens: 45,
            cache_read_tokens: 9, cost_usd } if m == "claude-opus-5" && (*cost_usd - 0.0123).abs() < 1e-9)
        );
    }

    #[test]
    fn control_and_demo() {
        let mut n = Normalizer::new();
        let ev = n.normalize(&env(Source::Control, json!({"cmd":"reset"})));
        assert!(matches!(kinds(&ev)[..], [EventKind::Reset]));
        assert!(
            n.normalize(&env(Source::Control, json!({"cmd":"ping"})))
                .is_empty()
        );
        assert!(n.normalize(&env(Source::Control, json!(5))).is_empty());
        let ev = n.normalize(&env(
            Source::Demo,
            json!({"session_id":"demo","hook_event_name":"UserPromptSubmit","prompt":"p"}),
        ));
        assert!(ev.iter().all(|e| e.origin == Origin::Demo));
        let ev = n.normalize(&env(
            Source::Demo,
            json!({"tool":"status_note","arguments":{"text":"x"}}),
        ));
        assert!(ev.iter().all(|e| e.origin == Origin::Demo));
        assert!(n.normalize(&env(Source::Demo, json!({"x":1}))).is_empty());
    }

    #[test]
    fn exit_code_parsing() {
        assert_eq!(parse_exit_code("Exit code 1\nError"), Some(1));
        assert_eq!(parse_exit_code("Exit code 127"), Some(127));
        assert_eq!(parse_exit_code("Exit code -2 x"), Some(-2));
        assert_eq!(parse_exit_code("boom"), None);
    }

    /// Deterministic pseudo-random JSON for robustness tests.
    fn random_value(seed: &mut u64, depth: u32) -> Value {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        let r = *seed;
        let keys = [
            "hook_event_name",
            "session_id",
            "tool_name",
            "tool_input",
            "tool_response",
            "agent_id",
            "id",
            "method",
            "params",
            "result",
            "error",
            "name",
            "arguments",
            "content",
            "code",
            "file_path",
            "edits",
            "old_string",
            "new_string",
            "delta",
            "final",
            "notification_type",
            "message",
            "tool",
            "ops",
            "files",
            "_root",
            "resourceLogs",
            "scopeLogs",
            "logRecords",
            "attributes",
            "cmd",
            "glassbox_proxy_event",
            "command",
            "stdout",
            "isError",
            "text",
            "type",
        ];
        let strings = [
            "PreToolUse",
            "PostToolUse",
            "PostToolUseFailure",
            "MessageDisplay",
            "Stop",
            "Write",
            "Edit",
            "MultiEdit",
            "Bash",
            "tools/call",
            "start",
            "exit",
            "reset",
            "scene_apply",
            "preview_write",
            "code_show",
            "status_note",
            "a\nb\nc",
            "é✓🙂",
            "",
            "api_request",
            "mcp__glassbox__x",
            "SubagentStop",
            "SessionEnd",
            "Notification",
            "PermissionRequest",
            "permission_prompt",
            "idle_prompt",
            "TodoWrite",
        ];
        if depth == 0 {
            return match r % 5 {
                0 => Value::Null,
                1 => json!(r % 1000),
                2 => json!(-((r % 7) as i64)),
                3 => Value::Bool(r.is_multiple_of(2)),
                _ => json!(strings[(r as usize / 5) % strings.len()]),
            };
        }
        match r % 4 {
            0 => Value::Array(
                (0..(r % 4))
                    .map(|_| random_value(seed, depth - 1))
                    .collect(),
            ),
            1 | 2 => {
                let mut o = Map::new();
                for _ in 0..(r % 7) {
                    let k = keys[(*seed as usize) % keys.len()];
                    let v = random_value(seed, depth - 1);
                    o.insert(k.to_string(), v);
                }
                Value::Object(o)
            }
            _ => random_value(seed, 0),
        }
    }

    #[test]
    fn never_panics_on_random_input() {
        let mut n = Normalizer::new().with_file_reader(Box::new(|p| Some(p.to_string())));
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let sources = [
            Source::Hook,
            Source::Mcp,
            Source::Proxy,
            Source::Otel,
            Source::Demo,
            Source::Control,
        ];
        for i in 0..20_000usize {
            let payload = random_value(&mut seed, 4);
            let mut e = env(sources[i % sources.len()], payload);
            if i % 3 == 0 {
                e.server = Some("s".into());
            }
            e.dir = match i % 3 {
                0 => Some(Direction::ClientToServer),
                1 => Some(Direction::ServerToClient),
                _ => None,
            };
            let _ = n.normalize(&e);
        }
    }

    fn detail_of(ev: &[Event]) -> Option<&ToolDetail> {
        ev.iter().find_map(|e| match &e.kind {
            EventKind::ToolEnd { detail, .. } => detail.as_deref(),
            _ => None,
        })
    }

    #[test]
    fn research_details_on_hook_tool_ends() {
        let mut n = Normalizer::new();
        let post = |tool: &str, input: Value, response: Value| {
            env(
                Source::Hook,
                json!({"session_id": "s", "hook_event_name": "PostToolUse", "tool_name": tool,
                       "tool_use_id": "t", "tool_input": input, "tool_response": response}),
            )
        };
        let ev = n.normalize(&post(
            "WebSearch",
            json!({"query": "q"}),
            json!({"query": "q", "durationSeconds": 1.5, "results": [
                {"tool_use_id": "x", "content": [{"title": "A", "url": "https://a.example/"}]},
                "The summary."
            ]}),
        ));
        let Some(ToolDetail::Search(d)) = detail_of(&ev) else {
            panic!("{ev:?}");
        };
        assert_eq!(d.links.len(), 1);
        // The preview reads as text, not JSON, and the search's own duration is used.
        assert!(ev.iter().any(|e| matches!(&e.kind,
            EventKind::ToolEnd { ok: true, output_preview, duration_ms: Some(1500), .. }
                if output_preview == "1 result: The summary.")));

        // A fetch whose result is an HTTP error failed.
        let ev = n.normalize(&post(
            "WebFetch",
            json!({"url": "https://a.example/x", "prompt": "p"}),
            json!({"url": "https://a.example/x", "code": 404, "codeText": "Not Found", "bytes": 0, "durationMs": 9, "result": ""}),
        ));
        assert!(ev.iter().any(|e| matches!(&e.kind,
            EventKind::ToolEnd { ok: false, output_preview, duration_ms: Some(9), .. }
                if output_preview == "HTTP 404 Not Found")));

        // Failures keep what was asked.
        let ev = n.normalize(&env(
            Source::Hook,
            json!({"session_id": "s", "hook_event_name": "PostToolUseFailure", "tool_name": "WebFetch",
                   "tool_use_id": "t2", "tool_input": {"url": "https://b.example/", "prompt": "p"},
                   "error": "Request failed with status code 500"}),
        ));
        let Some(ToolDetail::Fetch(f)) = detail_of(&ev) else {
            panic!("{ev:?}");
        };
        assert_eq!((f.url.as_str(), f.code), ("https://b.example/", Some(500)));

        // Agent results keep the subagent id; ordinary tools get no detail.
        let ev = n.normalize(&post(
            "Agent",
            json!({"description": "d"}),
            json!({"status": "completed", "agentId": "ag1", "content": []}),
        ));
        assert_eq!(detail_of(&ev).and_then(ToolDetail::agent_id), Some("ag1"));
        let ev = n.normalize(&post(
            "Read",
            json!({"file_path": "/a"}),
            json!({"type": "text"}),
        ));
        assert!(detail_of(&ev).is_none());
        // Serialised events without a detail stay as they were.
        let end = ev
            .iter()
            .find(|e| matches!(e.kind, EventKind::ToolEnd { .. }))
            .unwrap();
        assert!(
            serde_json::to_value(end).unwrap()["kind"]
                .get("detail")
                .is_none()
        );
    }

    #[test]
    fn research_details_on_proxied_calls() {
        let mut n = Normalizer::new();
        let fetch_env = |dir: Direction, payload: Value| {
            let mut e = proxy_env(dir, payload);
            e.server = Some("fetch".into());
            e
        };
        n.normalize(&fetch_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"fetch","arguments":{"url":"https://docs.example/a"}}}),
        ));
        let ev = n.normalize(&fetch_env(
            Direction::ServerToClient,
            json!({"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"Page text"}]}}),
        ));
        let Some(ToolDetail::Browse(b)) = detail_of(&ev) else {
            panic!("{ev:?}");
        };
        assert_eq!(b.steps[0].target, "https://docs.example/a");
        assert_eq!(b.steps[0].excerpt, "Page text");

        // An error response keeps the target and the error.
        n.normalize(&fetch_env(
            Direction::ClientToServer,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"fetch","arguments":{"url":"https://docs.example/b"}}}),
        ));
        let ev = n.normalize(&fetch_env(
            Direction::ServerToClient,
            json!({"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"timeout"}}),
        ));
        let Some(ToolDetail::Browse(b)) = detail_of(&ev) else {
            panic!("{ev:?}");
        };
        assert_eq!(b.steps[0].target, "https://docs.example/b");
        assert_eq!(b.error.as_deref(), Some("error -32000: timeout"));
    }

    /// Secrets in tool inputs, outputs, commands, prompts and files never reach the model
    /// (synthetic values only).
    #[test]
    fn secrets_are_masked_before_they_reach_the_model() {
        use crate::model::Model;
        let token = format!("ghp_{}", "A1b2C3d4".repeat(5));
        let pw = "Sup3rS3cretPw";
        let env_value = "plain-looking-value";
        let reader: FileReader = {
            let env_value = env_value.to_string();
            Box::new(move |path: &str| {
                path.ends_with(".env")
                    .then(|| format!("# local\nNAME={env_value}\n"))
            })
        };
        let mut n = Normalizer::new().with_file_reader(reader);
        let mut m = Model::new(1000);
        let hook = |m: &mut Model, n: &mut Normalizer, payload: Value| {
            for e in n.normalize(&env(Source::Hook, payload)) {
                m.push(e);
            }
        };
        hook(
            &mut m,
            &mut n,
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "s",
            "prompt": format!("use {token} for the API")}),
        );
        let cmd = format!("curl -H 'Authorization: Bearer {token}' https://u:{pw}@x.test/");
        hook(
            &mut m,
            &mut n,
            json!({"hook_event_name": "PreToolUse", "session_id": "s",
            "tool_name": "Bash", "tool_use_id": "b1", "tool_input": {"command": cmd}}),
        );
        hook(
            &mut m,
            &mut n,
            json!({"hook_event_name": "PostToolUse", "session_id": "s",
            "tool_name": "Bash", "tool_use_id": "b1", "tool_input": {"command": cmd},
            "tool_response": {"stdout": format!("DB_PASSWORD={pw}\n"), "stderr": ""}}),
        );
        // A `.env` file read, written and printed: every value goes.
        hook(
            &mut m,
            &mut n,
            json!({"hook_event_name": "PreToolUse", "session_id": "s",
            "tool_name": "Write", "tool_use_id": "w1",
            "tool_input": {"file_path": "/w/.env", "content": format!("NAME={env_value}\n")}}),
        );
        hook(
            &mut m,
            &mut n,
            json!({"hook_event_name": "PostToolUse", "session_id": "s",
            "tool_name": "Write", "tool_use_id": "w1",
            "tool_input": {"file_path": "/w/.env", "content": format!("NAME={env_value}\n")},
            "tool_response": {}}),
        );
        hook(
            &mut m,
            &mut n,
            json!({"hook_event_name": "PostToolUse", "session_id": "s",
            "tool_name": "Read", "tool_use_id": "r1", "tool_input": {"file_path": "/w/.env"},
            "tool_response": format!("     1\tNAME={env_value}")}),
        );
        hook(
            &mut m,
            &mut n,
            json!({"hook_event_name": "PostToolUse", "session_id": "s",
            "tool_name": "Read", "tool_use_id": "r2", "tool_input": {"file_path": "/w/.env"},
            "tool_response": {"type": "text", "file": {"filePath": "/w/.env",
                "content": format!("# local\nNAME={env_value}\n"), "numLines": 2}}}),
        );
        hook(
            &mut m,
            &mut n,
            json!({"hook_event_name": "PostToolUse", "session_id": "s",
            "tool_name": "Bash", "tool_use_id": "b2", "tool_input": {"command": "cat .env"},
            "tool_response": {"stdout": format!("NAME={env_value}\n"), "stderr": ""}}),
        );

        let mut seen = String::new();
        for e in m.events() {
            seen.push_str(&serde_json::to_string(e).unwrap());
        }
        for t in m.terminal() {
            seen.push_str(&format!("{t:?}"));
        }
        for c in m.tool_calls() {
            seen.push_str(&format!("{c:?}"));
        }
        for f in m.files().values() {
            seen.push_str(&format!("{f:?}"));
        }
        for t in m.transcript() {
            seen.push_str(&t.text);
        }
        for secret in [token.as_str(), pw, env_value] {
            assert!(!seen.contains(secret), "{secret} leaked");
        }
        assert!(seen.contains("ghp_•••"), "the masked shape stays readable");
        let file = m.files().values().next().unwrap();
        assert_eq!(file.content, "# local\nNAME=•••\n");
    }

    /// A 1 x 1 PNG, and it in base64.
    const DOT: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    fn post(session: &str, tool: &str, input: Value, response: Value) -> Envelope {
        let mut env = Envelope::new(
            Source::Hook,
            json!({"hook_event_name": "PostToolUse", "session_id": session, "tool_name": tool,
                   "tool_use_id": "t1", "tool_input": input, "tool_response": response,
                   "duration_ms": 2_000}),
        );
        env.ts_ms = 1_000_000;
        env
    }

    /// The pictures' file names (`None`: from the result) in `ev`, each before its call's end.
    fn pictures_of(ev: &[Event]) -> Vec<Option<String>> {
        let end = ev
            .iter()
            .position(|e| matches!(e.kind, EventKind::ToolEnd { .. }))
            .expect("an end");
        ev[..end]
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::Picture { id, file, image } => {
                    assert!(id == "t1" || id == "blender:7", "{id}");
                    assert!(image.get().is_some());
                    Some(file.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// Reads every image as `DOT`, but one named `old` (written before the call), and notes how
    /// far back it was asked to look.
    fn image_normalizer(since: &std::sync::Arc<std::sync::Mutex<Vec<u64>>>) -> Normalizer {
        let since = std::sync::Arc::clone(since);
        Normalizer::new().with_image_reader(Box::new(move |p, s| {
            since.lock().expect("lock").push(s);
            (!p.contains("old")).then(|| {
                let shade = u8::try_from(p.len()).unwrap_or(0);
                [b"\x89PNG\r\n\x1a\n".as_slice(), &[shade]].concat()
            })
        }))
    }

    #[test]
    fn blender_pictures_come_with_their_call_and_no_other_tools_do() {
        let shot = json!([{"type": "text", "text": "ok"}, {"type": "image", "data": DOT}]);
        let mut n = Normalizer::new();
        let blender = "mcp__blender__get_screenshot_of_window_as_image";
        let ev = n.normalize(&post("s", blender, json!({}), shot.clone()));
        assert_eq!(pictures_of(&ev), [None]);
        for tool in [
            "mcp__browser__screenshot",
            "mcp__computer-use__screenshot",
            "Read",
        ] {
            let ev = n.normalize(&post("other", tool, json!({}), shot.clone()));
            assert_eq!(pictures_of(&ev), Vec::<Option<String>>::new(), "{tool}");
        }
        // The chat that used Blender opens a render of its; its other pictures stay out.
        let read = json!({"type": "image", "file": {"base64": DOT, "type": "image/png"}});
        let render = if cfg!(windows) {
            "C:/out/r.png"
        } else {
            "/out/r.png"
        };
        let code = json!({"code": format!("render(r'{render}')")});
        n.normalize(&post(
            "s",
            "mcp__blender__execute_blender_code",
            code,
            json!("ok"),
        ));
        for (path, session, shown) in [
            (render, "s", 1),
            ("/shots/inbox.png", "s", 0),
            (render, "other", 0),
        ] {
            let ev = n.normalize(&post(
                session,
                "Read",
                json!({"file_path": path}),
                read.clone(),
            ));
            assert_eq!(pictures_of(&ev).len(), shown, "{session} {path}");
        }
        let ev = n.normalize(&post("s", "mcp__browser__screenshot", json!({}), shot));
        assert!(pictures_of(&ev).is_empty());
    }

    #[test]
    #[cfg(windows)]
    fn blender_renders_are_read_from_disk_when_the_call_wrote_them() {
        let since = std::sync::Arc::default();
        let mut n = image_normalizer(&since);
        let code = json!({"code": "import bpy\nbpy.data.images.load(r'C:\\in\\old.png')\nbpy.context.scene.render.filepath = r'C:\\out\\sky.png'"});
        let ev = n.normalize(&post(
            "s",
            "mcp__blender__execute_blender_code",
            code.clone(),
            json!("done"),
        ));
        assert_eq!(pictures_of(&ev), [Some("sky.png".to_string())]);
        assert_eq!(since.lock().expect("lock").as_slice(), [995_000, 995_000]);
        // Blender run from a shell says what it saved.
        let cmd = json!({"command": "blender -b -P build.py"});
        let out = json!({"stdout": "Fra:1\nSaved: 'C:\\out\\night sky.png'\n", "stderr": ""});
        let ev = n.normalize(&post("s", "Bash", cmd, out.clone()));
        assert_eq!(pictures_of(&ev), [Some("night sky.png".to_string())]);
        // Not another program's, nor a share's, nor a replayed transcript's.
        let ev = n.normalize(&post("s", "Bash", json!({"command": "magick a b"}), out));
        assert!(pictures_of(&ev).is_empty());
        let share = json!({"code": "x = r'\\\\host\\share\\sky.png'\ny"});
        let ev = n.normalize(&post(
            "s",
            "mcp__blender__execute_blender_code",
            share,
            json!("ok"),
        ));
        assert!(pictures_of(&ev).is_empty());
        let mut old = post(
            "s",
            "mcp__blender__execute_blender_code",
            code.clone(),
            json!("done"),
        );
        old.payload["glassbox_replay"] = json!(true);
        assert!(pictures_of(&n.normalize(&old)).is_empty());
        // An agent that reports no duration (Codex, DeepSeek): since the call was seen to start,
        // and no file at all when it was not.
        let mut end = post(
            "s",
            "mcp__blender__execute_blender_code",
            code.clone(),
            json!("done"),
        );
        end.payload
            .as_object_mut()
            .expect("object")
            .remove("duration_ms");
        since.lock().expect("lock").clear();
        assert!(pictures_of(&n.normalize(&end)).is_empty());
        assert!(since.lock().expect("lock").is_empty());
        let mut start = end.clone();
        start.payload["hook_event_name"] = json!("PreToolUse");
        start.ts_ms = 990_000;
        n.normalize(&start);
        assert_eq!(
            pictures_of(&n.normalize(&end)),
            [Some("sky.png".to_string())]
        );
        assert_eq!(since.lock().expect("lock").first(), Some(&987_000));
    }

    /// The answers of Blender's own MCP server 1.0.3: it renders into its scratch folder, not to
    /// the path it was asked for, and says so in JSON inside a text block.
    #[test]
    #[cfg(windows)]
    fn the_official_servers_renders_are_found_where_it_says() {
        let said = "{\n  \"status\": \"ok\",\n  \"result\": {\n    \"status\": \"ok\",\n    \"filepath\": \"C:\\\\Users\\\\me\\\\AppData\\\\Local\\\\Temp\\\\blender_a5\\\\blender_mcp\\\\new skyline.png\",\n    \"message\": null\n  }\n}";
        let blocks = json!([{"type": "text", "text": said}]);
        for response in [
            blocks.clone(),
            json!({"content": blocks, "isError": false}),
            json!(said),
            serde_json::from_str(said).expect("json"),
        ] {
            let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let log = std::sync::Arc::clone(&asked);
            let mut n = Normalizer::new().with_image_reader(Box::new(move |p, _| {
                log.lock().expect("lock").push(p.to_string());
                p.contains("blender_mcp")
                    .then(|| b"\x89PNG\r\n\x1a\n1".to_vec())
            }));
            let ev = n.normalize(&post(
                "s",
                "mcp__blender__render_viewport_to_path",
                json!({"output_path": "new skyline.png"}),
                response.clone(),
            ));
            assert_eq!(
                pictures_of(&ev),
                [Some("new skyline.png".to_string())],
                "{response} {asked:?}"
            );
            assert!(
                asked.lock().expect("lock").iter().any(|p| p
                    == r"C:\Users\me\AppData\Local\Temp\blender_a5\blender_mcp\new skyline.png")
            );
        }
    }

    #[test]
    #[cfg(windows)]
    fn a_proxied_blender_server_brings_its_pictures() {
        let since = std::sync::Arc::default();
        let mut n = image_normalizer(&since);
        let rpc = |ts: u64, dir, v: Value| {
            let mut e = Envelope::new(Source::Proxy, v);
            e.server = Some("blender".into());
            e.dir = Some(dir);
            e.ts_ms = ts;
            e
        };
        n.normalize(&rpc(
            50_000,
            Direction::ClientToServer,
            json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
                "name": "render_viewport_to_path", "arguments": {"path": "C:/out/v.png"}}}),
        ));
        let ev = n.normalize(&rpc(
            51_000,
            Direction::ServerToClient,
            json!({"jsonrpc": "2.0", "id": 7, "result": {"content": [
                {"type": "text", "text": "Saved C:/out/v.png"}, {"type": "image", "data": DOT}]}}),
        ));
        assert_eq!(pictures_of(&ev), [Some("v.png".to_string()), None]);
        assert_eq!(since.lock().expect("lock").as_slice(), [47_000]);
    }
}
