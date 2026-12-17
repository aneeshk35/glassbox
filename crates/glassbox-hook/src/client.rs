//! Which agent runs the hook (`--client <name>`), and what the hook adds to or makes of its
//! payload for that agent.
//!
//! * **Claude Code** (no `--client`, or `--client claude`): the payload as Claude Code wrote it,
//!   plus the backend when Claude Code talks to another API than Anthropic's
//!   ([`tag_claude`]): only the host of `ANTHROPIC_BASE_URL` is looked at, and only the backend
//!   name a known host stands for is forwarded, never the URL, the host or a token. An unknown
//!   host (a proxy or gateway in front of Anthropic's API) adds nothing.
//! * **Codex** (`--client codex`): the payload as Codex wrote it, tagged with the provider. A
//!   `$glassbox on|off` prompt (Codex's chat command) is answered on stdout with
//!   `{"decision":"block","reason":...}` and exit code 0, Codex's way to block a prompt.
//! * **DeepSeek Harness** (`--client dsh`): the payload of its Claude Code hook bridge, tagged
//!   with the provider. The bridge runs hooks one at a time and waits for each, so this path does
//!   nothing more than the Claude one. A `/glassbox on|off` prompt exits with code 2 and a short
//!   reason on stderr, so dsh drops the prompt without a model call ([`Client::blocks_commands`]).
//! * **Codewhale** (`--client codewhale --event <name>`): no payload on stdin for most events;
//!   the hook-shaped payload is built from its `DEEPSEEK_*` variables (see
//!   [`glassbox_core::deepseek::codewhale_payload`]). A `/glassbox on|off` `message_submit` exits
//!   with code 2 and a `{"reason": ...}` line on stdout, Codewhale's way to block a prompt.

use std::ffi::OsString;

use glassbox_core::chat_cmd::ChatCmd;
use glassbox_core::provider::{self, BACKEND_KEY, PROVIDER_KEY, Provider};
use serde_json::Value;

/// The agent that ran the hook.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Client {
    /// Claude Code (the default).
    Claude,
    /// Codex.
    Codex,
    /// DeepSeek Harness, through its Claude Code hook bridge.
    Dsh,
    /// Codewhale, with the event name it was registered for.
    Codewhale { event: String },
}

impl Client {
    /// The client named by the command line (`--client <name>` or `--client=<name>`, the same
    /// for `--event`). Anything not understood is Claude Code: a hook must never fail because of
    /// its command line.
    pub fn from_args(args: &[OsString]) -> Client {
        let value = |flag: &str| {
            let inline = format!("{flag}=");
            args.iter()
                .enumerate()
                .find_map(|(i, a)| {
                    let a = a.to_str()?;
                    if a == flag {
                        args.get(i + 1).and_then(|v| v.to_str())
                    } else {
                        a.strip_prefix(inline.as_str())
                    }
                })
                .map(|v| v.trim().to_ascii_lowercase())
        };
        match value("--client").as_deref() {
            Some("codex") => Client::Codex,
            Some("dsh" | "deepseek-harness" | "deepseek_harness") => Client::Dsh,
            Some("codewhale") => Client::Codewhale {
                event: value("--event").unwrap_or_default(),
            },
            _ => Client::Claude,
        }
    }

    /// Whether a `/glassbox on|off` prompt is answered (see [`Client::command_reply`]) so the
    /// agent drops it.
    pub fn blocks_commands(&self) -> bool {
        !matches!(self, Client::Claude)
    }

    /// Whether the answer to a chat command is exit code 2 (dsh, Codewhale). Codex blocks by
    /// its stdout document and wants exit code 0.
    pub fn blocks_with_exit_code(&self) -> bool {
        matches!(self, Client::Dsh | Client::Codewhale { .. })
    }

    /// Whether the answer to a chat command goes to stdout (Codex, Codewhale) rather than to
    /// stderr (dsh).
    pub fn replies_on_stdout(&self) -> bool {
        matches!(self, Client::Codex | Client::Codewhale { .. })
    }

    /// What to tell the user when a `/glassbox on|off` prompt was taken (`sent`: the app got it).
    /// Codex and Codewhale read a structured reason from stdout; dsh shows stderr.
    pub fn command_reply(&self, cmd: ChatCmd, sent: bool) -> String {
        if *self == Client::Codex {
            let reason = match (cmd, sent) {
                // The app drops a Codex chat's hooks while `[providers] codex = false`.
                (ChatCmd::On, true) => {
                    "GlassBox: watching this chat (turn Codex on under [providers] in GlassBox's config.toml if it does not appear)"
                }
                (ChatCmd::On, false) => {
                    "GlassBox: the app is not running (open GlassBox, then try again)"
                }
                (ChatCmd::Off, _) => "GlassBox: stopped watching this chat",
            };
            return serde_json::json!({ "decision": "block", "reason": reason }).to_string();
        }
        let text = match (cmd, sent) {
            (ChatCmd::On, true) => {
                "GlassBox: showing this chat (turn this agent on under [providers] in GlassBox's config.toml if it does not appear)"
            }
            (ChatCmd::On, false) => {
                "GlassBox: the app is not running; start it with `glassbox launch`, then try again"
            }
            (ChatCmd::Off, _) => "GlassBox: no longer showing this chat",
        };
        match self {
            Client::Codewhale { .. } => serde_json::json!({ "reason": text }).to_string(),
            _ => text.to_string(),
        }
    }
}

/// Adds the backend Claude Code runs on to its payload (see the module docs): the backend of the
/// host of `base_url` (the raw `ANTHROPIC_BASE_URL`), else, for a `SessionStart`, the backend
/// its `model` names. A payload that already names a backend, or is not an object, is left as
/// it is.
pub fn tag_claude(payload: &mut Value, base_url: Option<&str>) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    if obj.contains_key(BACKEND_KEY) {
        return;
    }
    let backend = base_url
        .and_then(provider::host_of_url)
        .and_then(|h| provider::backend_from_host(&h))
        .or_else(|| {
            let start = obj.get("hook_event_name").and_then(Value::as_str) == Some("SessionStart");
            start
                .then(|| obj.get("model").and_then(Value::as_str))
                .flatten()
                .and_then(provider::backend_from_model)
        });
    if let Some(b) = backend {
        obj.insert(BACKEND_KEY.into(), Value::String(b));
    }
}

/// Tags a payload with its agent (when the payload is an object and does not name one).
pub fn tag_provider(payload: &mut Value, provider: Provider) {
    if let Some(obj) = payload.as_object_mut() {
        obj.entry(PROVIDER_KEY)
            .or_insert_with(|| Value::String(provider.wire().into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(a: &[&str]) -> Vec<OsString> {
        a.iter().map(OsString::from).collect()
    }

    #[test]
    fn clients_from_the_command_line() {
        assert_eq!(Client::from_args(&args(&[])), Client::Claude);
        assert_eq!(
            Client::from_args(&args(&["--client", "claude"])),
            Client::Claude
        );
        assert_eq!(Client::from_args(&args(&["--client", "DSH"])), Client::Dsh);
        assert_eq!(
            Client::from_args(&args(&["--client", "codex"])),
            Client::Codex
        );
        assert_eq!(Client::from_args(&args(&["--client=codex"])), Client::Codex);
        assert_eq!(
            Client::from_args(&args(&["--client=codewhale", "--event=turn_end"])),
            Client::Codewhale {
                event: "turn_end".into()
            }
        );
        assert_eq!(
            Client::from_args(&args(&["--client", "codewhale", "--event", "turn_end"])),
            Client::Codewhale {
                event: "turn_end".into()
            }
        );
        assert_eq!(
            Client::from_args(&args(&["--event", "x", "--client", "codewhale"])),
            Client::Codewhale { event: "x".into() }
        );
        // Unknown or incomplete: Claude Code.
        assert_eq!(
            Client::from_args(&args(&["--client", "aider"])),
            Client::Claude
        );
        assert_eq!(Client::from_args(&args(&["--client"])), Client::Claude);
        assert!(!Client::Claude.blocks_commands());
        assert!(Client::Dsh.blocks_commands());
        assert!(Client::Codex.blocks_commands());
        // Codex blocks with a stdout document and exit code 0; dsh with exit code 2 and stderr.
        assert!(!Client::Codex.blocks_with_exit_code() && Client::Codex.replies_on_stdout());
        assert!(Client::Dsh.blocks_with_exit_code() && !Client::Dsh.replies_on_stdout());
        let cw = Client::Codewhale { event: "x".into() };
        assert!(cw.blocks_with_exit_code() && cw.replies_on_stdout());
    }

    #[test]
    fn claude_payloads_name_a_foreign_backend_by_host_only() {
        let tagged = |payload: Value, url: Option<&str>| {
            let mut p = payload;
            tag_claude(&mut p, url);
            p
        };
        let pre = json!({"hook_event_name": "PreToolUse", "session_id": "s"});
        let p = tagged(
            pre.clone(),
            Some("https://user:sk-secret@api.deepseek.com/anthropic"),
        );
        assert_eq!(p[BACKEND_KEY], "DeepSeek");
        let text = p.to_string();
        assert!(
            !text.contains("sk-secret") && !text.contains("/anthropic"),
            "{text}"
        );
        // Anthropic's own API, no URL, or a malformed one: nothing added.
        assert_eq!(tagged(pre.clone(), Some("https://api.anthropic.com")), pre);
        assert_eq!(tagged(pre.clone(), None), pre);
        assert_eq!(tagged(pre.clone(), Some("   ")), pre);
        // An unknown host (a proxy or gateway) is no backend: the chat stays plain Claude.
        assert_eq!(tagged(pre.clone(), Some("http://127.0.0.1:4000/v1")), pre);
        assert_eq!(
            tagged(
                pre.clone(),
                Some("https://llm-gateway.example.org/anthropic")
            ),
            pre
        );
        // Behind an unknown host, a SessionStart's DeepSeek model still names the backend.
        let start_proxy = json!({"hook_event_name": "SessionStart", "model": "deepseek-flash"});
        assert_eq!(
            tagged(start_proxy, Some("http://127.0.0.1:4000"))[BACKEND_KEY],
            "DeepSeek"
        );
        // A SessionStart's model says it when the host does not.
        let start = json!({"hook_event_name": "SessionStart", "session_id": "s",
                           "model": "deepseek-flash[1m]"});
        assert_eq!(tagged(start.clone(), None)[BACKEND_KEY], "DeepSeek");
        let other = json!({"hook_event_name": "PreToolUse", "model": "deepseek-flash"});
        assert_eq!(
            tagged(other.clone(), None),
            other,
            "only SessionStart has a model"
        );
        let claude = json!({"hook_event_name": "SessionStart", "model": "claude-opus-5"});
        assert_eq!(tagged(claude.clone(), None), claude);
        // A payload that names one keeps it; a non-object is left alone.
        let named = json!({"hook_event_name": "Stop", "glassbox_backend": "X"});
        assert_eq!(
            tagged(named.clone(), Some("https://api.deepseek.com")),
            named
        );
        assert_eq!(
            tagged(json!("text"), Some("https://api.deepseek.com")),
            json!("text")
        );
    }

    #[test]
    fn providers_are_tagged_once() {
        let mut p = json!({"session_id": "s"});
        tag_provider(&mut p, Provider::DeepSeekHarness);
        assert_eq!(p[PROVIDER_KEY], "deepseek_harness");
        tag_provider(&mut p, Provider::Codex);
        assert_eq!(p[PROVIDER_KEY], "deepseek_harness");
        let mut s = json!("raw");
        tag_provider(&mut s, Provider::DeepSeekHarness);
        assert_eq!(s, json!("raw"));
    }

    #[test]
    fn replies_to_chat_commands() {
        let r = Client::Dsh.command_reply(ChatCmd::On, true);
        assert!(r.starts_with("GlassBox: showing this chat"), "{r}");
        assert!(
            Client::Dsh
                .command_reply(ChatCmd::On, false)
                .contains("not running")
        );
        let cw = Client::Codewhale {
            event: "message_submit".into(),
        }
        .command_reply(ChatCmd::Off, true);
        let v: Value = serde_json::from_str(&cw).expect("json");
        assert_eq!(v["reason"], "GlassBox: no longer showing this chat");
    }
}
