//! Which coding agent a chat runs in ([`Provider`]), on which model backend, and what kind of
//! thing each of its tools does ([`ToolKind`]).
//!
//! # Provider on the wire
//!
//! Every agent's events reach the app as hook-shaped payloads ([`crate::protocol::Source::Hook`],
//! or `Source::Demo`). The agent travels inside the payload, as [`PROVIDER_KEY`] (a
//! [`Provider`] in snake case) and [`BACKEND_KEY`] (the model backend's name, e.g. `"DeepSeek"`),
//! so the envelope format and [`crate::protocol::WIRE_VERSION`] stay as they are: an older app
//! ignores the fields, and a payload without them is Claude Code on Anthropic's API
//! ([`of_payload`]).
//!
//! # Tool kinds
//!
//! Agents name their tools differently (Claude Code's `Bash`, Codex's `exec_command`, DeepSeek
//! Harness's `bash`). [`ToolKind::of`] maps a name to what the tool does, from one table
//! ([`TOOL_KINDS`]) plus the `mcp__<server>__<tool>` convention. Code that decides by category
//! (is it a shell command, a file change, a subagent) asks the kind; code that depends on one
//! tool's exact input or result shape (Claude Code's `MultiEdit` edits, `TodoWrite` todos) or
//! that shows a tool's own name keeps matching the name.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tool_detail::{self, ToolClass};

/// Payload field naming the [`Provider`] of a hook-shaped payload (absent: Claude Code).
pub const PROVIDER_KEY: &str = "glassbox_provider";

/// Payload field naming the model backend a chat runs on, when it is not the provider's own
/// (e.g. `"DeepSeek"` for Claude Code on DeepSeek's Anthropic-compatible API).
pub const BACKEND_KEY: &str = "glassbox_backend";

/// Longest backend name kept, in bytes (a longer one is ignored).
pub const MAX_BACKEND_BYTES: usize = 64;

/// The coding agent a chat runs in.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    /// Claude Code (CLI, IDE extensions, desktop app), through its hooks.
    #[default]
    ClaudeCode,
    /// OpenAI's Codex (CLI and desktop app).
    Codex,
    /// DeepSeek Harness (`dsh`), DeepSeek's own agent, through its Claude Code hook bridge.
    #[serde(rename = "deepseek_harness")]
    DeepSeekHarness,
    /// Codewhale (formerly "DeepSeek-TUI"), through its environment-variable hooks.
    Codewhale,
}

impl Provider {
    /// Every provider, in a stable order.
    pub const ALL: [Provider; 4] = [
        Provider::ClaudeCode,
        Provider::Codex,
        Provider::DeepSeekHarness,
        Provider::Codewhale,
    ];

    /// The agent's full name, the label of its sessions ("Claude Code").
    pub fn name(self) -> &'static str {
        match self {
            Provider::ClaudeCode => "Claude Code",
            Provider::Codex => "Codex",
            Provider::DeepSeekHarness => "DeepSeek Harness",
            Provider::Codewhale => "Codewhale",
        }
    }

    /// The short name on a chat's badge ("Claude").
    pub fn badge(self) -> &'static str {
        match self {
            Provider::ClaudeCode => "Claude",
            other => other.name(),
        }
    }

    /// Whether the agent says when a turn ends (a `Stop` hook). A chat of an agent that does not
    /// would have its turns settled after a quiet spell, as MCP clients' are.
    pub fn ends_turns(self) -> bool {
        // Claude Code, Codex and DeepSeek Harness send `Stop`; `glassbox-hook --client
        // codewhale` turns Codewhale's `turn_end` hook into one.
        true
    }

    /// Whether the agent keeps a session log GlassBox can read a chat's history from (see
    /// [`crate::logs::LogAdapter`]).
    pub fn has_history_log(self) -> bool {
        matches!(self, Provider::ClaudeCode | Provider::Codex)
    }

    /// The provider a [`PROVIDER_KEY`] value names; `None` for an unknown one.
    pub fn from_wire(s: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.wire() == s)
    }

    /// The [`PROVIDER_KEY`] value of this provider.
    pub fn wire(self) -> &'static str {
        match self {
            Provider::ClaudeCode => "claude_code",
            Provider::Codex => "codex",
            Provider::DeepSeekHarness => "deepseek_harness",
            Provider::Codewhale => "codewhale",
        }
    }
}

/// For `skip_serializing_if`: the default provider is left out of files.
#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
pub fn is_claude_code(p: &Provider) -> bool {
    *p == Provider::ClaudeCode
}

/// For `deserialize_with`: reads a provider leniently, so a file written by a newer GlassBox
/// that knows more agents still loads (an unknown or malformed value is Claude Code).
pub fn deserialize_lenient<'de, D>(d: D) -> Result<Provider, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Value::deserialize(d)?;
    Ok(v.as_str().and_then(Provider::from_wire).unwrap_or_default())
}

/// For `deserialize_with`: reads a backend name leniently, so one malformed value (not a string,
/// blank, or longer than [`MAX_BACKEND_BYTES`]) is no backend rather than a file that fails to
/// load.
pub fn deserialize_backend_lenient<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Value::deserialize(d)?;
    Ok(v.as_str()
        .map(str::trim)
        .filter(|b| !b.is_empty() && b.len() <= MAX_BACKEND_BYTES)
        .map(str::to_string))
}

/// The provider and backend a hook-shaped payload names: [`PROVIDER_KEY`] (absent, not a string
/// or unknown: Claude Code) and [`BACKEND_KEY`] (absent, blank or longer than
/// [`MAX_BACKEND_BYTES`]: none).
pub fn of_payload(payload: &Value) -> (Provider, Option<&str>) {
    let text = |k: &str| payload.get(k).and_then(Value::as_str);
    let provider = text(PROVIDER_KEY)
        .and_then(Provider::from_wire)
        .unwrap_or_default();
    let backend = text(BACKEND_KEY)
        .map(str::trim)
        .filter(|b| !b.is_empty() && b.len() <= MAX_BACKEND_BYTES);
    (provider, backend)
}

/// The text of a chat's provider badge: "Claude", or "Claude · DeepSeek" when the chat's model
/// runs on another backend than the provider's own.
pub fn badge_text(provider: Provider, backend: Option<&str>) -> Cow<'static, str> {
    match backend.filter(|b| !is_own_backend(provider, b)) {
        Some(b) => Cow::Owned(format!("{} \u{b7} {b}", provider.badge())),
        None => Cow::Borrowed(provider.badge()),
    }
}

/// Whether `backend` is the provider's own API (Anthropic's for Claude Code, OpenAI's for Codex).
fn is_own_backend(provider: Provider, backend: &str) -> bool {
    let own = match provider {
        Provider::ClaudeCode => "anthropic",
        Provider::Codex => "openai",
        Provider::DeepSeekHarness | Provider::Codewhale => "deepseek",
    };
    backend.trim().eq_ignore_ascii_case(own)
}

/// Whether the cost figures Claude Code reports (priced at Anthropic's rates) are right for a
/// chat of `provider` on `backend`: only for Claude Code on Anthropic's own API.
pub fn anthropic_priced(provider: Provider, backend: Option<&str>) -> bool {
    provider == Provider::ClaudeCode && backend.is_none_or(|b| is_own_backend(provider, b))
}

/// Environment variable naming the Anthropic-compatible API Claude Code talks to (set to use
/// another backend, e.g. `https://api.deepseek.com/anthropic`).
pub const ENV_ANTHROPIC_BASE_URL: &str = "ANTHROPIC_BASE_URL";

/// Anthropic-compatible API hosts and the backend each stands for. Only hosts the v0.3 research
/// confirmed are listed; any other host (a proxy, a gateway, a local relay) names no backend
/// ([`backend_from_host`]).
const KNOWN_HOSTS: &[(&str, &str)] = &[("api.deepseek.com", "DeepSeek")];

/// The host of an API base URL (`https://user:key@api.deepseek.com:443/anthropic` gives
/// `api.deepseek.com`), lowercased: never the scheme, credentials, port, path or query. `None`
/// for a blank value or a host with characters no host has.
pub fn host_of_url(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(v6) = host_port.strip_prefix('[') {
        let inner = v6.split(']').next().unwrap_or("");
        if inner.is_empty()
            || !inner
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return None;
        }
        format!("[{}]", inner.to_ascii_lowercase())
    } else {
        let h = host_port
            .split(':')
            .next()
            .unwrap_or("")
            .trim_end_matches('.');
        if h.is_empty()
            || h.len() > 253
            || !h
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_')
        {
            return None;
        }
        h.to_ascii_lowercase()
    };
    Some(host)
}

/// The backend Claude Code runs on when its API host is `host` (see [`host_of_url`]): the
/// backend's name for a host in [`KNOWN_HOSTS`] (`api.deepseek.com`: "DeepSeek"), else `None`.
///
/// `None` covers Anthropic's own API, no host, and every unknown host: a proxy or gateway in
/// front of Anthropic's API is common (`ANTHROPIC_BASE_URL` set for logging, caching or a company
/// gateway), and naming it as a backend would badge every Claude chat as foreign and hide its
/// cost. A chat on an unknown host can still be named by its model
/// ([`backend_from_model`]).
pub fn backend_from_host(host: &str) -> Option<String> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    KNOWN_HOSTS
        .iter()
        .find(|(h, _)| *h == host)
        .map(|(_, name)| (*name).to_string())
}

/// The backend a model name says it runs on: "DeepSeek" for `deepseek-*` (DeepSeek's own model
/// names, e.g. `deepseek-flash[1m]`); `None` otherwise (a `claude-*` name may still be served by
/// another backend, which only the API host tells).
pub fn backend_from_model(model: &str) -> Option<String> {
    model
        .trim()
        .to_ascii_lowercase()
        .starts_with("deepseek-")
        .then(|| "DeepSeek".to_string())
}

/// What a tool does, whatever the agent calls it (see [`ToolKind::of`]).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    /// Runs a shell command (`Bash`, `PowerShell`).
    Shell,
    /// Reads or lists local files, or searches them (`Read`, `Grep`, `Glob`, `LS`).
    Read,
    /// Writes a whole file (`Write`).
    Write,
    /// Changes part of a file (`Edit`, `MultiEdit`, `NotebookEdit`).
    Edit,
    /// Searches the web (`WebSearch`).
    Search,
    /// Fetches a web page (`WebFetch`).
    Fetch,
    /// Drives a browser (browser MCP tools, see [`crate::tool_detail::classify`]).
    Browse,
    /// Runs a subagent (`Task`, `Agent`).
    Agent,
    /// Updates the plan or leaves plan mode (`TodoWrite`, `ExitPlanMode`).
    Plan,
    /// Any other MCP tool (`mcp__<server>__<tool>`).
    Mcp,
    /// Anything else.
    #[default]
    Other,
}

/// Tool names and their kinds, for every agent: the one table [`ToolKind::of`] reads. Names are
/// matched exactly (agents differ in case: Claude Code's `Bash`, DeepSeek Harness's `bash`).
/// MCP tools are not listed: they follow the `mcp__` convention.
pub const TOOL_KINDS: &[(&str, ToolKind)] = &[
    // Claude Code.
    ("Bash", ToolKind::Shell),
    ("PowerShell", ToolKind::Shell),
    ("Read", ToolKind::Read),
    ("NotebookRead", ToolKind::Read),
    ("Glob", ToolKind::Read),
    ("Grep", ToolKind::Read),
    ("LS", ToolKind::Read),
    ("Write", ToolKind::Write),
    ("Edit", ToolKind::Edit),
    ("MultiEdit", ToolKind::Edit),
    ("NotebookEdit", ToolKind::Edit),
    ("WebSearch", ToolKind::Search),
    ("WebFetch", ToolKind::Fetch),
    ("Task", ToolKind::Agent),
    ("Agent", ToolKind::Agent),
    ("TodoWrite", ToolKind::Plan),
    ("ExitPlanMode", ToolKind::Plan),
    // Codex (its hooks name shell commands `Bash`, see above).
    ("exec_command", ToolKind::Shell),
    ("shell", ToolKind::Shell),
    ("shell_command", ToolKind::Shell),
    ("local_shell_call", ToolKind::Shell),
    ("write_stdin", ToolKind::Shell),
    ("apply_patch", ToolKind::Edit),
    ("web_search", ToolKind::Search),
    // The page reads of Codex's hosted web search (`web_search_call` actions).
    ("open_page", ToolKind::Fetch),
    ("find_in_page", ToolKind::Fetch),
    ("view_image", ToolKind::Read),
    ("update_plan", ToolKind::Plan),
    ("spawn_agent", ToolKind::Agent),
    ("send_input", ToolKind::Agent),
    ("resume_agent", ToolKind::Agent),
    ("wait", ToolKind::Agent),
    ("close_agent", ToolKind::Agent),
    ("send_message", ToolKind::Agent),
    ("followup_task", ToolKind::Agent),
    ("interrupt_agent", ToolKind::Agent),
    ("list_agents", ToolKind::Agent),
    ("tool_search", ToolKind::Other),
    // DeepSeek Harness (lowercase; its file tools name the file `path`, see the normaliser).
    // Its `apply_patch` is Codex's row above.
    ("bash", ToolKind::Shell),
    ("read", ToolKind::Read),
    ("read_image", ToolKind::Read),
    ("glob", ToolKind::Read),
    ("grep", ToolKind::Read),
    ("write", ToolKind::Write),
    ("edit", ToolKind::Edit),
    ("str_replace_editor", ToolKind::Edit),
];

impl ToolKind {
    /// The kind of the tool named `tool`: its [`TOOL_KINDS`] entry; for an MCP tool
    /// (`mcp__<server>__<tool>`), [`ToolKind::Browse`] when it drives a browser, else
    /// [`ToolKind::Mcp`]; else [`ToolKind::Other`].
    pub fn of(tool: &str) -> ToolKind {
        if let Some((_, kind)) = TOOL_KINDS.iter().find(|(name, _)| *name == tool) {
            return *kind;
        }
        if tool.starts_with("mcp__") {
            return match tool_detail::classify(tool) {
                Some(ToolClass::Browser { .. }) => ToolKind::Browse,
                _ => ToolKind::Mcp,
            };
        }
        ToolKind::Other
    }

    /// Whether the tool changes files (a [`ToolKind::Write`] or [`ToolKind::Edit`]).
    pub fn changes_files(self) -> bool {
        matches!(self, ToolKind::Write | ToolKind::Edit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_tool_names_map_to_their_kinds() {
        let cases = [
            ("Bash", ToolKind::Shell),
            ("PowerShell", ToolKind::Shell),
            ("Read", ToolKind::Read),
            ("Glob", ToolKind::Read),
            ("Grep", ToolKind::Read),
            ("LS", ToolKind::Read),
            ("Write", ToolKind::Write),
            ("Edit", ToolKind::Edit),
            ("MultiEdit", ToolKind::Edit),
            ("NotebookEdit", ToolKind::Edit),
            ("WebSearch", ToolKind::Search),
            ("WebFetch", ToolKind::Fetch),
            ("Task", ToolKind::Agent),
            ("Agent", ToolKind::Agent),
            ("TodoWrite", ToolKind::Plan),
            ("ExitPlanMode", ToolKind::Plan),
            ("mcp__github__create_issue", ToolKind::Mcp),
            ("mcp__glassbox__scene_apply", ToolKind::Mcp),
            ("mcp__plugin_x_glassbox__code_show", ToolKind::Mcp),
            ("mcp__playwright__browser_navigate", ToolKind::Browse),
            ("mcp__claude-in-chrome__navigate", ToolKind::Browse),
            ("mcp__Claude_Browser__read_page", ToolKind::Browse),
            // Shell helpers that run no command of their own are not shell commands.
            ("BashOutput", ToolKind::Other),
            ("KillShell", ToolKind::Other),
            ("ToolSearch", ToolKind::Other),
            ("", ToolKind::Other),
            // Names are exact: other agents' spellings get their own rows.
            ("BASH", ToolKind::Other),
            ("mcp_", ToolKind::Other),
        ];
        for (name, kind) in cases {
            assert_eq!(ToolKind::of(name), kind, "{name}");
        }
    }

    #[test]
    fn codex_tool_names_map_to_their_kinds() {
        let cases = [
            ("exec_command", ToolKind::Shell),
            ("shell", ToolKind::Shell),
            ("shell_command", ToolKind::Shell),
            ("local_shell_call", ToolKind::Shell),
            ("write_stdin", ToolKind::Shell),
            ("apply_patch", ToolKind::Edit),
            ("web_search", ToolKind::Search),
            ("open_page", ToolKind::Fetch),
            ("find_in_page", ToolKind::Fetch),
            ("view_image", ToolKind::Read),
            ("update_plan", ToolKind::Plan),
            ("spawn_agent", ToolKind::Agent),
            ("wait", ToolKind::Agent),
            ("close_agent", ToolKind::Agent),
            ("tool_search", ToolKind::Other),
            ("mcp__github__create_issue", ToolKind::Mcp),
        ];
        for (name, kind) in cases {
            assert_eq!(ToolKind::of(name), kind, "{name}");
        }
    }

    #[test]
    fn deepseek_harness_tool_names_map_to_their_kinds() {
        let cases = [
            ("bash", ToolKind::Shell),
            ("read", ToolKind::Read),
            ("read_image", ToolKind::Read),
            ("glob", ToolKind::Read),
            ("grep", ToolKind::Read),
            ("write", ToolKind::Write),
            ("edit", ToolKind::Edit),
            ("str_replace_editor", ToolKind::Edit),
            ("apply_patch", ToolKind::Edit),
            ("Read_Image", ToolKind::Other),
        ];
        for (name, kind) in cases {
            assert_eq!(ToolKind::of(name), kind, "{name}");
        }
    }

    #[test]
    fn hosts_come_from_base_urls_without_credentials() {
        let cases = [
            (
                "https://api.deepseek.com/anthropic",
                Some("api.deepseek.com"),
            ),
            (
                "https://API.DeepSeek.com.:443/anthropic?x=1",
                Some("api.deepseek.com"),
            ),
            (
                "https://user:sk-secret@api.deepseek.com/v1",
                Some("api.deepseek.com"),
            ),
            ("api.deepseek.com", Some("api.deepseek.com")),
            ("http://localhost:8080", Some("localhost")),
            ("http://127.0.0.1:4000/", Some("127.0.0.1")),
            ("http://[::1]:4000/x", Some("[::1]")),
            ("  ", None),
            ("https:///path", None),
            ("https://bad host/", None),
            ("https://[zz]/", None),
        ];
        for (url, host) in cases {
            assert_eq!(host_of_url(url).as_deref(), host, "{url}");
        }
    }

    #[test]
    fn backends_from_hosts() {
        let cases = [
            ("api.deepseek.com", Some("DeepSeek")),
            ("API.DEEPSEEK.COM.", Some("DeepSeek")),
            ("api.anthropic.com", None),
            ("", None),
            ("  ", None),
            // Unknown hosts (proxies, gateways, local relays) name no backend, so a Claude chat
            // behind one keeps its plain badge and its cost.
            ("llm-gateway.example.org", None),
            ("127.0.0.1", None),
            ("localhost", None),
            ("[::1]", None),
            ("deepseek.com", None),
            ("api.deepseek.com.evil.example", None),
        ];
        for (host, backend) in cases {
            assert_eq!(backend_from_host(host).as_deref(), backend, "{host}");
        }
        let long = format!("{}.example.com", "a".repeat(80));
        assert_eq!(backend_from_host(&long), None);
        assert!(anthropic_priced(
            Provider::ClaudeCode,
            backend_from_host("llm-gateway.example.org").as_deref()
        ));
        assert!(!anthropic_priced(
            Provider::ClaudeCode,
            backend_from_host("api.deepseek.com").as_deref()
        ));
        assert!(anthropic_priced(
            Provider::ClaudeCode,
            backend_from_host("api.anthropic.com").as_deref()
        ));
    }

    #[test]
    fn backends_from_models() {
        let cases = [
            ("deepseek-flash[1m]", Some("DeepSeek")),
            ("deepseek-v4-pro", Some("DeepSeek")),
            (" DeepSeek-Chat ", Some("DeepSeek")),
            ("claude-opus-5", None),
            ("deepseek", None),
            ("", None),
        ];
        for (model, backend) in cases {
            assert_eq!(backend_from_model(model).as_deref(), backend, "{model}");
        }
    }

    #[test]
    fn the_table_has_each_name_once() {
        for (i, (name, _)) in TOOL_KINDS.iter().enumerate() {
            assert!(!name.is_empty());
            assert!(
                !name.starts_with("mcp__"),
                "{name}: MCP tools follow the convention"
            );
            assert!(
                TOOL_KINDS[i + 1..].iter().all(|(n, _)| n != name),
                "{name} is listed twice"
            );
        }
    }

    #[test]
    fn web_kinds_agree_with_the_research_classifier() {
        for (name, kind) in TOOL_KINDS {
            let class = tool_detail::classify(name);
            let expected = match kind {
                ToolKind::Search => Some(ToolClass::WebSearch),
                ToolKind::Fetch => Some(ToolClass::WebFetch),
                ToolKind::Agent => Some(ToolClass::Agent),
                _ => None,
            };
            assert_eq!(class, expected, "{name}");
        }
    }

    #[test]
    fn file_kinds_change_files() {
        assert!(ToolKind::Write.changes_files());
        assert!(ToolKind::Edit.changes_files());
        assert!(!ToolKind::Read.changes_files());
        assert!(!ToolKind::Shell.changes_files());
    }

    #[test]
    fn providers_round_trip_through_serde_and_the_wire() {
        for p in Provider::ALL {
            let s = serde_json::to_value(p).unwrap();
            assert_eq!(s, json!(p.wire()));
            assert_eq!(serde_json::from_value::<Provider>(s).unwrap(), p);
            assert_eq!(Provider::from_wire(p.wire()), Some(p));
        }
        assert_eq!(Provider::default(), Provider::ClaudeCode);
        assert_eq!(Provider::from_wire("ClaudeCode"), None);
    }

    #[test]
    fn a_payload_without_provider_fields_is_claude_code() {
        assert_eq!(
            of_payload(&json!({"session_id": "s"})),
            (Provider::ClaudeCode, None)
        );
        assert_eq!(
            of_payload(&json!({"glassbox_provider": "codex", "glassbox_backend": " DeepSeek "})),
            (Provider::Codex, Some("DeepSeek"))
        );
        // Unknown or malformed values fall back.
        assert_eq!(
            of_payload(&json!({"glassbox_provider": "aider", "glassbox_backend": ""})),
            (Provider::ClaudeCode, None)
        );
        assert_eq!(
            of_payload(&json!({"glassbox_provider": 3, "glassbox_backend": "x".repeat(65)})),
            (Provider::ClaudeCode, None)
        );
        assert_eq!(of_payload(&json!("text")), (Provider::ClaudeCode, None));
    }

    #[test]
    fn badges_name_a_foreign_backend_only() {
        assert_eq!(badge_text(Provider::ClaudeCode, None), "Claude");
        assert_eq!(
            badge_text(Provider::ClaudeCode, Some("DeepSeek")),
            "Claude \u{b7} DeepSeek"
        );
        assert_eq!(
            badge_text(Provider::ClaudeCode, Some("Anthropic")),
            "Claude"
        );
        assert_eq!(badge_text(Provider::Codex, Some("OpenAI")), "Codex");
        assert_eq!(
            badge_text(Provider::Codex, Some("DeepSeek")),
            "Codex \u{b7} DeepSeek"
        );
        assert_eq!(
            badge_text(Provider::DeepSeekHarness, None),
            "DeepSeek Harness"
        );
    }

    #[test]
    fn only_claude_code_on_anthropic_is_anthropic_priced() {
        assert!(anthropic_priced(Provider::ClaudeCode, None));
        assert!(anthropic_priced(Provider::ClaudeCode, Some("anthropic")));
        assert!(!anthropic_priced(Provider::ClaudeCode, Some("DeepSeek")));
        assert!(!anthropic_priced(Provider::Codex, None));
        assert!(!anthropic_priced(Provider::DeepSeekHarness, None));
    }
}
