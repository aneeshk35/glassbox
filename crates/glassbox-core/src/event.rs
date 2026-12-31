//! The normalised event model the app renders.
//!
//! [`crate::normalize`] produces these from raw envelopes; [`crate::model`] folds them into
//! derived state. Events are deliberately plain data (no references into other events) so they can
//! be stored in a ring buffer, replayed and scrubbed.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::provider::Provider;
use crate::scene::SceneOp;

/// Which host or channel an event came from.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Claude Code, through `glassbox-hook`.
    ClaudeCode,
    /// Claude Desktop (or any MCP client), through `glassbox-mcp`.
    McpClient,
    /// Claude Desktop traffic with a wrapped MCP server, through `glassbox-proxy`.
    Proxy,
    /// Claude Code OpenTelemetry export.
    Telemetry,
    /// `glassbox demo`.
    Demo,
}

/// Identifies a session: a Claude Code `session_id`, an MCP client connection (producer pid), or a
/// proxied server name.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionKey(pub String);

impl SessionKey {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One normalised event.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Event {
    /// Monotonic sequence number assigned by [`crate::model::Model::push`] (0 until then).
    pub seq: u64,
    /// Producer timestamp, ms since the Unix epoch.
    pub ts_ms: u64,
    pub origin: Origin,
    pub session: SessionKey,
    /// Subagent id when the event happened inside a Claude Code subagent.
    pub agent: Option<String>,
    pub kind: EventKind,
}

/// Severity for [`EventKind::Status`].
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

/// Why a session is waiting on the user ([`EventKind::Attention`]).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    /// A tool call waits for the user's permission (Claude Code `PermissionRequest`, or a
    /// `Notification` of type `permission_prompt`).
    Permission,
    /// Claude finished and has been waiting for the next prompt for a while (`idle_prompt`).
    Idle,
    /// Any other request for the user's attention.
    Other,
}

/// What happened.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    /// A session started (Claude Code `SessionStart`, first MCP call from a client, proxy start).
    SessionStart {
        /// Working directory, when known (Claude Code).
        cwd: Option<String>,
        /// Human label, e.g. "Claude Code", "Claude Desktop", "proxy: blender".
        label: String,
        /// The session's transcript file, when known (every Claude Code hook payload names it).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transcript_path: Option<String>,
        /// The coding agent of a hook-shaped session (see [`crate::provider`]); `None` for MCP
        /// clients, proxied servers and telemetry.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<Provider>,
        /// The model backend the agent runs on, when it is not the agent's own (e.g.
        /// "DeepSeek").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backend: Option<String>,
    },
    /// The session ended (Claude Code `SessionEnd`, proxy child exit).
    SessionEnd { reason: Option<String> },
    /// The user submitted a prompt (Claude Code `UserPromptSubmit`).
    UserPrompt { text: String },
    /// The agent was set to work again without a prompt from the user: Claude Code told it that a
    /// background task ended (a `UserPromptSubmit` of its own, see
    /// [`crate::transcript::is_own_prompt`]).
    Resumed,
    /// Assistant prose (Claude Code `MessageDisplay` line batches or `Stop.last_assistant_message`).
    /// `message_id` groups the batches of one message; `final_` marks the last batch.
    AssistantText {
        message_id: Option<String>,
        text: String,
        #[serde(rename = "final")]
        final_: bool,
    },
    /// A tool call began (`PreToolUse`, a proxied `tools/call` request, a GlassBox MCP call).
    ToolStart {
        /// Correlation id (`tool_use_id`, JSON-RPC id, or synthesised).
        id: String,
        /// Tool name as the host reports it (e.g. `Write`, `Bash`, `mcp__blender__execute_code`).
        tool: String,
        /// One-line human summary (e.g. "src/app.tsx", "npm test").
        summary: String,
        /// Full input, possibly truncated by the normaliser for very large payloads.
        input: Value,
    },
    /// A tool call finished (`PostToolUse`, `PostToolUseFailure`, proxied response).
    ToolEnd {
        id: String,
        tool: String,
        ok: bool,
        /// Short, truncated preview of the result or error text.
        output_preview: String,
        /// Host-reported duration if available.
        duration_ms: Option<u64>,
        /// Structured, bounded result of a research tool (web search, page fetch, browser or
        /// docs MCP tool) or the subagent an `Agent`/`Task` call ran (see [`ToolDetail`]).
        /// Shared with the model's [`crate::model::ToolCall::detail`], so it is held once.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            with = "shared_detail"
        )]
        detail: Option<Arc<ToolDetail>>,
    },
    /// A file's full new content is known (Claude Code `Write`, GlassBox `code_show`,
    /// `preview_write`).
    FileWrite {
        path: String,
        /// Shared, not copied, when the event is cloned: the app's global model, a chat's shard,
        /// a timeline replay and a clear's undo copy all hold the same bytes (see
        /// [`SharedText`]).
        content: SharedText,
        /// Language id for highlighting (from the extension or the tool's `language` field).
        language: String,
        /// Preview root this file belongs to, if it should be served by the preview server.
        preview_root: Option<String>,
    },
    /// A targeted edit (Claude Code `Edit` / `MultiEdit`): each pair replaces `old` with `new`.
    FileEdit {
        path: String,
        edits: Vec<TextEdit>,
        language: String,
    },
    /// A shell command started (Claude Code `Bash` PreToolUse).
    Command {
        id: String,
        command: String,
        description: Option<String>,
    },
    /// Output of a shell command (Claude Code `Bash` PostToolUse).
    CommandOutput {
        id: String,
        stdout: String,
        stderr: String,
        exit_code: Option<i32>,
        interrupted: bool,
    },
    /// 3D scene operations (GlassBox `scene_apply`).
    Scene { ops: Vec<SceneOp> },
    /// A picture of what a Blender call made (see [`crate::pictures`]), just before that call's
    /// `ToolEnd`.
    Picture {
        /// The call it came with.
        id: String,
        /// The file it was saved as, when it was read from one (its name, without the folder).
        file: Option<String>,
        /// Never written out: an event read back from JSON has none.
        #[serde(skip)]
        image: crate::pictures::ImageRef,
    },
    /// A subagent started (`SubagentStart`, or first event carrying a new `agent_id`).
    SubagentStart {
        agent_id: String,
        agent_type: Option<String>,
    },
    /// A subagent finished (`SubagentStop`).
    SubagentStop { agent_id: String },
    /// A proxied JSON-RPC message that is not a tool call/response (e.g. `tools/list`,
    /// `notifications/progress`).
    McpMessage {
        server: String,
        direction: crate::protocol::Direction,
        method: Option<String>,
        summary: String,
    },
    /// A status line (GlassBox `status_note`, Claude Code `Notification`, internal notices).
    Status { text: String, level: Level },
    /// Token / cost usage (OpenTelemetry `claude_code.api_request`).
    Usage {
        model: Option<String>,
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cost_usd: f64,
    },
    /// Preview files changed under `root`; the preview server should reload connected browsers and,
    /// if `open` is set, open `entry` in the default browser.
    PreviewUpdate {
        root: String,
        entry: Option<String>,
        open: bool,
    },
    /// The main agent finished responding (Claude Code `Stop`): the end of a turn.
    TurnEnd {
        /// Claude Code's `stop_hook_active`: this turn continued because a stop hook blocked an
        /// earlier stop.
        #[serde(default)]
        stop_hook_active: bool,
        /// The user interrupted the turn (Esc in Claude Code, an aborted Codex turn): it ended
        /// stopped, not done or failed.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        interrupted: bool,
    },
    /// The session waits on the user (a permission prompt, an idle prompt).
    Attention { kind: AttentionKind, text: String },
    /// All derived state for this session should be cleared (GlassBox `scene_apply` with a
    /// `clear` op does not use this; `glassbox demo --reset` and the Control `reset` do).
    Reset,
}

/// Serde for an `Option<Arc<ToolDetail>>` (serde's own `Arc` support needs its `rc` feature).
mod shared_detail {
    use std::sync::Arc;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::ToolDetail;

    pub fn serialize<S: Serializer>(d: &Option<Arc<ToolDetail>>, s: S) -> Result<S::Ok, S::Error> {
        d.as_deref().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Arc<ToolDetail>>, D::Error> {
        Ok(Option::<ToolDetail>::deserialize(d)?.map(Arc::new))
    }
}

/// Structured result of a tool call, kept beyond [`EventKind::ToolEnd::output_preview`] for the
/// tools whose results tell how Claude gets its information. Built by
/// [`crate::tool_detail::extract`]; every string and list is bounded there (see the `MAX_*`
/// constants in [`crate::tool_detail`]). Images are not part of it; a
/// Blender call's travel as [`EventKind::Picture`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolDetail {
    /// `WebSearch`: the query, the result links and the summary text.
    Search(SearchDetail),
    /// `WebFetch`: one page read with a question.
    Fetch(FetchDetail),
    /// A browser, fetch, docs or search MCP tool: the pages visited or read and the searches
    /// made (several for `browser_batch`).
    Browse(BrowseDetail),
    /// `Agent` / `Task`: the subagent that ran the call (from the result's `agentId`).
    Agent(AgentDetail),
}

/// One search result.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct WebLink {
    pub title: String,
    pub url: String,
}

/// A web search.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct SearchDetail {
    pub query: String,
    /// The result links, in order.
    #[serde(default)]
    pub links: Vec<WebLink>,
    /// The summary text the search returned (markdown).
    #[serde(default)]
    pub summary: String,
    /// How long the search took, when the tool reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Why the search failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A page fetched and read with a question.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct FetchDetail {
    pub url: String,
    /// The question asked about the page.
    #[serde(default)]
    pub prompt: String,
    /// HTTP status code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<u16>,
    /// Size of the fetched page, in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// The answer (markdown).
    #[serde(default)]
    pub answer: String,
    /// The answer is a part of a longer one (cut here, or saved to a file by Claude Code).
    #[serde(default)]
    pub truncated: bool,
    /// Where the page redirected to, when the fetch stopped at a cross-host redirect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_to: Option<String>,
    /// Why the fetch failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What a browser or docs tool did with a page.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum BrowseAction {
    /// Opened a page.
    Visit,
    /// Read a page (its text, its structure, a search in it).
    Read,
    /// Searched (a search or docs lookup).
    Search,
}

/// One step of a browser or docs tool call.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct BrowseStep {
    pub action: BrowseAction,
    /// The URL for `Visit` / `Read` (empty when a browser read the page it is on), or the query
    /// for `Search`.
    #[serde(default)]
    pub target: String,
    /// A text excerpt of what came back (no images).
    #[serde(default)]
    pub excerpt: String,
    /// Links found in what came back (search tools).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<WebLink>,
}

/// A browser, fetch, docs or search MCP tool call.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct BrowseDetail {
    pub steps: Vec<BrowseStep>,
    /// Why the call failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The subagent an `Agent` / `Task` call ran.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct AgentDetail {
    pub agent_id: String,
    /// The result's `status` (e.g. "completed", or "async_launched" for a background agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

impl ToolDetail {
    /// Why the call failed, when the result says so.
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Search(d) => d.error.as_deref(),
            Self::Fetch(d) => d.error.as_deref(),
            Self::Browse(d) => d.error.as_deref(),
            Self::Agent(_) => None,
        }
    }

    /// The subagent id, for an `Agent` / `Task` detail.
    pub fn agent_id(&self) -> Option<&str> {
        match self {
            Self::Agent(a) => Some(&a.agent_id),
            _ => None,
        }
    }

    /// Approximate heap bytes held.
    pub fn weight(&self) -> usize {
        let opt = |s: &Option<String>| s.as_ref().map_or(0, String::len);
        let links = |l: &[WebLink]| {
            l.iter()
                .map(|l| 48 + l.title.len() + l.url.len())
                .sum::<usize>()
        };
        64 + match self {
            Self::Search(d) => d.query.len() + d.summary.len() + links(&d.links) + opt(&d.error),
            Self::Fetch(d) => {
                d.url.len() + d.prompt.len() + d.answer.len() + opt(&d.redirect_to) + opt(&d.error)
            }
            Self::Browse(d) => {
                opt(&d.error)
                    + d.steps
                        .iter()
                        .map(|s| 64 + s.target.len() + s.excerpt.len() + links(&s.links))
                        .sum::<usize>()
            }
            Self::Agent(a) => a.agent_id.len() + opt(&a.status),
        }
    }
}

/// Immutable text behind a reference count: cloning it (and so cloning the event that holds it)
/// shares the bytes instead of copying them. Used for [`EventKind::FileWrite::content`], the
/// largest payload an event carries (up to [`crate::model::MAX_FILE_BYTES`]), which the app keeps
/// in several models at once. Reads as a `str`; (de)serialises as a plain JSON string.
#[derive(Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SharedText(Arc<str>);

impl SharedText {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether `self` and `other` hold the same allocation (not only equal text).
    pub fn shares_with(&self, other: &SharedText) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::ops::Deref for SharedText {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for SharedText {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::borrow::Borrow<str> for SharedText {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SharedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&*self.0, f)
    }
}

impl std::fmt::Display for SharedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&*self.0, f)
    }
}

impl From<String> for SharedText {
    fn from(s: String) -> Self {
        Self(Arc::from(s))
    }
}

impl From<&String> for SharedText {
    fn from(s: &String) -> Self {
        Self(Arc::from(s.as_str()))
    }
}

impl From<&str> for SharedText {
    fn from(s: &str) -> Self {
        Self(Arc::from(s))
    }
}

impl From<SharedText> for String {
    fn from(s: SharedText) -> Self {
        String::from(&*s.0)
    }
}

impl PartialEq<str> for SharedText {
    fn eq(&self, other: &str) -> bool {
        &*self.0 == other
    }
}

impl PartialEq<&str> for SharedText {
    fn eq(&self, other: &&str) -> bool {
        &*self.0 == *other
    }
}

impl PartialEq<String> for SharedText {
    fn eq(&self, other: &String) -> bool {
        *self.0 == **other
    }
}

impl PartialEq<SharedText> for str {
    fn eq(&self, other: &SharedText) -> bool {
        self == &*other.0
    }
}

impl PartialEq<SharedText> for &str {
    fn eq(&self, other: &SharedText) -> bool {
        *self == &*other.0
    }
}

impl PartialEq<SharedText> for String {
    fn eq(&self, other: &SharedText) -> bool {
        **self == *other.0
    }
}

impl Serialize for SharedText {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SharedText {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Self::from)
    }
}

/// One replacement inside a [`EventKind::FileEdit`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub old: String,
    pub new: String,
    pub replace_all: bool,
}

impl Event {
    /// Convenience constructor with `seq = 0` and no agent.
    pub fn new(ts_ms: u64, origin: Origin, session: SessionKey, kind: EventKind) -> Self {
        Self {
            seq: 0,
            ts_ms,
            origin,
            session,
            agent: None,
            kind,
        }
    }

    /// Short label for the activity feed ("Write", "Bash", "prompt", ...).
    pub fn label(&self) -> &str {
        match &self.kind {
            EventKind::SessionStart { .. } => "session",
            EventKind::SessionEnd { .. } => "session end",
            EventKind::UserPrompt { .. } => "prompt",
            EventKind::Resumed => "resumed",
            EventKind::AssistantText { .. } => "assistant",
            EventKind::ToolStart { tool, .. } | EventKind::ToolEnd { tool, .. } => tool,
            EventKind::FileWrite { .. } => "write",
            EventKind::FileEdit { .. } => "edit",
            EventKind::Command { .. } => "shell",
            EventKind::CommandOutput { .. } => "output",
            EventKind::Scene { .. } => "scene",
            EventKind::Picture { .. } => "picture",
            EventKind::SubagentStart { .. } => "agent start",
            EventKind::SubagentStop { .. } => "agent stop",
            EventKind::McpMessage { .. } => "mcp",
            EventKind::Status { .. } => "status",
            EventKind::Usage { .. } => "usage",
            EventKind::PreviewUpdate { .. } => "preview",
            EventKind::TurnEnd { .. } => "turn_end",
            EventKind::Attention { .. } => "attention",
            EventKind::Reset => "reset",
        }
    }
}

/// Maps a file path's extension to a highlighter language id (see [`crate::highlight`]).
pub fn language_for_path(path: &str) -> &'static str {
    let ext = path
        .rsplit(['/', '\\'])
        .next()
        .and_then(|name| name.rsplit_once('.').map(|(_, e)| e))
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "rust",
        "ts" | "tsx" | "mts" | "cts" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "py" | "pyi" => "python",
        "html" | "htm" => "html",
        "css" | "scss" | "less" => "css",
        "json" | "jsonc" => "json",
        "md" | "markdown" => "markdown",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "sh" | "bash" | "zsh" | "ps1" => "shell",
        "go" => "go",
        "java" | "kt" | "kts" => "java",
        "c" | "h" | "cpp" | "cc" | "hpp" | "cxx" => "c",
        "cs" => "csharp",
        "swift" => "swift",
        "rb" => "ruby",
        "sql" => "sql",
        "glsl" | "wgsl" | "hlsl" | "metal" => "shader",
        _ => "text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages() {
        assert_eq!(language_for_path("src/App.TSX"), "typescript");
        assert_eq!(language_for_path(r"C:\x\main.rs"), "rust");
        assert_eq!(language_for_path("Makefile"), "text");
        assert_eq!(language_for_path("dir.v2/file"), "text");
    }

    #[test]
    fn session_start_without_provider_fields_still_parses() {
        let v = serde_json::json!({"type": "session_start", "cwd": null, "label": "Claude Code"});
        let k: EventKind = serde_json::from_value(v).unwrap();
        assert!(matches!(
            k,
            EventKind::SessionStart {
                provider: None,
                backend: None,
                ..
            }
        ));
        let k = EventKind::SessionStart {
            cwd: None,
            label: "Codex".into(),
            transcript_path: None,
            provider: Some(Provider::Codex),
            backend: Some("DeepSeek".into()),
        };
        let v = serde_json::to_value(&k).unwrap();
        assert_eq!(v["provider"], "codex");
        assert_eq!(v["backend"], "DeepSeek");
        assert_eq!(serde_json::from_value::<EventKind>(v).unwrap(), k);
    }

    #[test]
    fn serde_tagging() {
        let e = Event::new(
            1,
            Origin::ClaudeCode,
            SessionKey::new("s"),
            EventKind::AssistantText {
                message_id: None,
                text: "hi".into(),
                final_: true,
            },
        );
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["kind"]["type"], "assistant_text");
        assert_eq!(v["kind"]["final"], true);
        let back: Event = serde_json::from_value(v).unwrap();
        assert_eq!(back, e);

        let a = Event::new(
            2,
            Origin::ClaudeCode,
            SessionKey::new("s"),
            EventKind::Attention {
                kind: AttentionKind::Permission,
                text: "Allow Bash: ls".into(),
            },
        );
        let v = serde_json::to_value(&a).unwrap();
        assert_eq!(v["kind"]["type"], "attention");
        assert_eq!(v["kind"]["kind"], "permission");
        assert_eq!(a.label(), "attention");
        // `stop_hook_active` defaults to false when absent.
        let t: EventKind = serde_json::from_value(serde_json::json!({"type": "turn_end"})).unwrap();
        assert_eq!(
            t,
            EventKind::TurnEnd {
                stop_hook_active: false,
                interrupted: false,
            }
        );
    }
}
