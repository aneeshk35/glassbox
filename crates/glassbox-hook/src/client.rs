//! Which agent runs the hook (`--client <name>`), and what the hook adds to or makes of its
//! payload for that agent.
//!
//! * **Claude Code** (no `--client`, or `--client claude`): the payload as Claude Code wrote it,
//!   plus the backend when Claude Code talks to another API than Anthropic's
//!   ([`tag_claude`]): only the host of `ANTHROPIC_BASE_URL` is looked at, and only the backend
//!   name a known host stands for is forwarded, never the URL, the host or a token. An unknown
//!   host (a proxy or gateway in front of Anthropic's API) adds nothing. A `/glassbox on|off`
//!   prompt is not blocked (the `glassbox` skill answers it); the hook writes what became of it
//!   as `additionalContext` on stdout, which the skill tells Claude to relay.
//! * **Codex** (`--client codex`): the payload as Codex wrote it, tagged with the provider. A
//!   `$glassbox on|off` prompt (Codex's chat command) is answered on stdout with
//!   `{"decision":"block","reason":...}` and exit code 0, Codex's way to block a prompt.
//! * **DeepSeek Harness** (`--client dsh`): the payload of its Claude Code hook bridge, tagged
//!   with the provider. The bridge runs hooks one at a time and waits for each, so this path does
//!   nothing more than the Claude one. A `/glassbox on|off` prompt exits with code 2 and a short
//!   reason on stderr, so dsh drops the prompt without a model call.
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

    /// Whether the answer to a chat command is exit code 2 (dsh, Codewhale). Codex blocks by
    /// its stdout document and wants exit code 0; Claude Code does not block the prompt at all
    /// (the `glassbox` skill answers it, relaying the hook's note).
    pub fn blocks_with_exit_code(&self) -> bool {
        matches!(self, Client::Dsh | Client::Codewhale { .. })
    }

    /// Whether the answer to a chat command goes to stdout (Claude Code, Codex, Codewhale) rather
    /// than to stderr (dsh).
    pub fn replies_on_stdout(&self) -> bool {
        !matches!(self, Client::Dsh)
    }

    /// The command that turns a chat on, as the user types it in this agent.
    fn on_command(&self) -> &'static str {
        match self {
            Client::Codex => "$glassbox on",
            _ => "/glassbox on",
        }
    }

    /// What to tell the user when a `/glassbox on|off` prompt was taken, `result` being what
    /// became of it. Each agent gets it in its own form:
    ///
    /// * Claude Code: `hookSpecificOutput.additionalContext` on stdout, which Claude Code adds to
    ///   the prompt, so the `glassbox` skill's one-line answer relays it;
    /// * Codex: `{"decision":"block","reason":...}` on stdout;
    /// * Codewhale: `{"reason":...}` on stdout;
    /// * dsh: the plain line (on stderr).
    pub fn command_reply(&self, cmd: ChatCmd, result: CmdResult) -> String {
        let text = self.reply_text(cmd, result);
        match self {
            Client::Claude => serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "UserPromptSubmit",
                    "additionalContext": text,
                }
            })
            .to_string(),
            Client::Codex => serde_json::json!({ "decision": "block", "reason": text }).to_string(),
            Client::Codewhale { .. } => serde_json::json!({ "reason": text }).to_string(),
            Client::Dsh => text,
        }
    }

    /// The one line [`Client::command_reply`] wraps: what happened, and what to do when the
    /// command did not take.
    fn reply_text(&self, cmd: ChatCmd, result: CmdResult) -> String {
        let again = self.on_command();
        let codex = *self == Client::Codex;
        match (cmd, result) {
            (ChatCmd::On, CmdResult::Done) if codex => "GlassBox: watching this chat".into(),
            (ChatCmd::On, CmdResult::Done) => match self {
                // dsh and Codewhale are off by default in GlassBox (`[providers]`): the app
                // drops their events until they are turned on.
                Client::Dsh | Client::Codewhale { .. } => "GlassBox: showing this chat (if it \
                     does not appear, turn this agent on in GlassBox under Settings > Advanced > \
                     More agents)"
                    .into(),
                _ => "GlassBox: showing this chat".into(),
            },
            (ChatCmd::Off, CmdResult::Done) if codex => {
                "GlassBox: stopped watching this chat".into()
            }
            (ChatCmd::Off, CmdResult::Done) => "GlassBox: no longer showing this chat".into(),
            (ChatCmd::Off, CmdResult::OffSaved) => "GlassBox: stopped showing this chat (the app \
                 is not running; the chat stays off when it starts)"
                .into(),
            (ChatCmd::Off, CmdResult::NoAnswer) => "GlassBox: the app did not answer in time, so \
                 it still shows this chat (it may be busy; try again in a moment)"
                .into(),
            (ChatCmd::Off, _) => {
                "GlassBox: the app is not running, so there is nothing to stop showing".into()
            }
            (ChatCmd::On, CmdResult::LaunchDisabled) => format!(
                "GlassBox: the app is not running, and GLASSBOX_HOOK_NO_LAUNCH=1 keeps the hook \
                 from starting it (open GlassBox, then type {again} again)"
            ),
            (ChatCmd::On, CmdResult::StartFailed) => format!(
                "GlassBox: could not start the app (open GlassBox yourself, then type {again} \
                 again; `glassbox doctor` shows what is missing)"
            ),
            (ChatCmd::On, CmdResult::Starting) => format!(
                "GlassBox: the app is starting but did not answer in time (type {again} again \
                 once its window is open)"
            ),
            (ChatCmd::On, CmdResult::NoAnswer) => format!(
                "GlassBox: the app is running but did not answer in time (it may be busy; type \
                 {again} again in a moment)"
            ),
            (ChatCmd::On, CmdResult::NotRunning | CmdResult::OffSaved) => {
                format!("GlassBox: the app is not running (open GlassBox, then type {again} again)")
            }
        }
    }
}

/// What became of a chat command, as far as the hook can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmdResult {
    /// The app took it.
    Done,
    /// `off` with the app not running: the chat was taken off the watch list the app saved.
    OffSaved,
    /// The app is not running (for `off`: and the chat was not on its saved list).
    NotRunning,
    /// `on` with the app not running, and launching turned off (`GLASSBOX_HOOK_NO_LAUNCH=1`).
    LaunchDisabled,
    /// `on`: the app could not be started.
    StartFailed,
    /// `on`: the hook started the app, but it did not take the command in time.
    Starting,
    /// The app is running but did not take the command in time.
    NoAnswer,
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
        // Claude Code is told on stdout and never blocked.
        assert!(!Client::Claude.blocks_with_exit_code() && Client::Claude.replies_on_stdout());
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
        let r = Client::Dsh.command_reply(ChatCmd::On, CmdResult::Done);
        assert!(r.starts_with("GlassBox: showing this chat"), "{r}");
        // Where the settings window has the switch.
        assert!(r.contains("Settings > Advanced > More agents)"), "{r}");
        assert!(
            Client::Dsh
                .command_reply(ChatCmd::On, CmdResult::NotRunning)
                .contains("not running")
        );
        let cw = Client::Codewhale {
            event: "message_submit".into(),
        }
        .command_reply(ChatCmd::Off, CmdResult::Done);
        let v: Value = serde_json::from_str(&cw).expect("json");
        assert_eq!(v["reason"], "GlassBox: no longer showing this chat");
    }

    #[test]
    fn claude_code_gets_the_result_as_context() {
        let reply = |cmd, result| {
            let v: Value =
                serde_json::from_str(&Client::Claude.command_reply(cmd, result)).expect("json");
            assert_eq!(v["hookSpecificOutput"]["hookEventName"], "UserPromptSubmit");
            v["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .expect("text")
                .to_owned()
        };
        assert_eq!(
            reply(ChatCmd::On, CmdResult::Done),
            "GlassBox: showing this chat"
        );
        assert_eq!(
            reply(ChatCmd::Off, CmdResult::Done),
            "GlassBox: no longer showing this chat"
        );
        // Every failure says so, and how to retry, in Claude Code's own words.
        for result in [
            CmdResult::NotRunning,
            CmdResult::LaunchDisabled,
            CmdResult::StartFailed,
            CmdResult::Starting,
            CmdResult::NoAnswer,
        ] {
            let text = reply(ChatCmd::On, result);
            assert!(text.starts_with("GlassBox: "), "{text}");
            assert!(!text.contains("showing this chat"), "{text}");
            assert!(text.contains("type /glassbox on again"), "{text}");
        }
        assert!(reply(ChatCmd::On, CmdResult::LaunchDisabled).contains("GLASSBOX_HOOK_NO_LAUNCH"));
        assert!(reply(ChatCmd::Off, CmdResult::OffSaved).contains("stays off"));
        assert!(reply(ChatCmd::Off, CmdResult::NoAnswer).contains("still shows this chat"));
        assert!(reply(ChatCmd::Off, CmdResult::NotRunning).contains("not running"));
    }

    #[test]
    fn codex_replies_say_what_happened() {
        let reason = |cmd, result| {
            let v: Value =
                serde_json::from_str(&Client::Codex.command_reply(cmd, result)).expect("json");
            assert_eq!(v["decision"], "block");
            v["reason"].as_str().expect("reason").to_owned()
        };
        // Codex is on by default: a turned-on chat is not sent to the config file.
        assert_eq!(
            reason(ChatCmd::On, CmdResult::Done),
            "GlassBox: watching this chat"
        );
        // An app the hook started but that was slow is starting, not "not running".
        let starting = reason(ChatCmd::On, CmdResult::Starting);
        assert!(starting.contains("starting"), "{starting}");
        assert!(!starting.contains("not running"), "{starting}");
        assert!(starting.contains("$glassbox on"), "{starting}");
        assert!(reason(ChatCmd::On, CmdResult::NotRunning).contains("not running"));
        assert!(reason(ChatCmd::On, CmdResult::StartFailed).contains("could not start"));
        assert_eq!(
            reason(ChatCmd::Off, CmdResult::Done),
            "GlassBox: stopped watching this chat"
        );
    }
}
