//! `glassbox-hook`: the Claude Code command hook.
//!
//! Claude Code runs this binary for every configured hook event and writes the event's JSON to
//! its stdin. The hook forwards those bytes, untouched, to the GlassBox app as one
//! [`Source::Hook`] envelope and exits. It is built to never get in Claude's way:
//!
//! * it always exits with status 0 (any other code could be read as a hook failure, and 2 would
//!   block the action),
//! * it never writes to stdout (Claude Code parses hook stdout and some events feed it to Claude;
//!   the one exception is the reply to Codex's chat command, see below),
//! * it gives up on the app after `GLASSBOX_HOOK_TIMEOUT_MS` (default 150 ms),
//! * it starts fast: no argument parser, no logging framework, one read of stdin.
//!
//! One event starts the app: a `UserPromptSubmit` whose prompt is `/glassbox on` (see
//! [`glassbox_core::chat_cmd`]). When the app is not running, the hook starts the
//! `glassbox-app` installed next to it, detached, waits up to 3 s for it to listen and then
//! sends the event (waiting up to as long again for the new app to take it), so typing
//! `/glassbox on` opens GlassBox on that chat. Every other event (and `/glassbox off`) costs one
//! string comparison more than before and never starts anything. `GLASSBOX_HOOK_NO_LAUNCH=1`
//! turns launching off. A `/glassbox off` the app cannot be reached for takes the chat off the
//! watch list the app saved, so it does not come back when the app next starts.
//!
//! Manual use: `glassbox-hook --version` and `glassbox-hook --check` (the latter prints whether
//! the app is reachable to stdout and exits 0 if it is, 1 otherwise; it is meant for `glassbox
//! doctor`, never for a hook configuration).
//!
//! # Codex
//!
//! Codex runs the same binary as `glassbox-hook --client codex`, with the same hook payloads on
//! stdin. The hook stamps them `glassbox_provider: "codex"` (so the app knows the chat's agent)
//! and reads Codex's chat command, `$glassbox on` / `$glassbox off` (also `/glassbox …` and a bare
//! `glassbox on|off`, see [`glassbox_core::chat_cmd::parse_codex`]). For that one prompt it does
//! write to stdout: `{"decision":"block","reason":"GlassBox: watching this chat"}` (or `stopped
//! watching`), which Codex shows instead of sending the prompt to the model. Launching follows
//! the rules above.

mod json_repair;
mod payload;

use std::io::{IsTerminal, Write};
use std::time::Duration;

use glassbox_core::chat_cmd::ChatCmd;
use glassbox_core::ipc;
use glassbox_core::protocol::Envelope;

/// Environment variable with the send deadline in milliseconds.
const ENV_TIMEOUT: &str = "GLASSBOX_HOOK_TIMEOUT_MS";
/// Environment variable that enables a single diagnostic line on stderr when set to `1`.
const ENV_DEBUG: &str = "GLASSBOX_HOOK_DEBUG";
/// Environment variable that stops `/glassbox on` from starting the app when set to `1`.
const ENV_NO_LAUNCH: &str = "GLASSBOX_HOOK_NO_LAUNCH";

/// The `--client` value of Codex's hook configuration.
const CLIENT_CODEX: &str = "codex";

fn main() {
    let mut client = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(first) = args.next() {
        match first.to_str() {
            Some("--client") => {
                client = args.next().and_then(|v| v.into_string().ok());
                continue;
            }
            Some(a) if a.starts_with("--client=") => {
                client = Some(a["--client=".len()..].to_string());
                continue;
            }
            _ => {}
        }
        match first.to_str() {
            Some("--version" | "-V") => {
                print_stdout(&format!("glassbox-hook {}\n", env!("CARGO_PKG_VERSION")));
                return;
            }
            Some("--check") => {
                let reachable = ipc::is_app_running();
                print_stdout(if reachable {
                    "GlassBox app reachable: yes\n"
                } else {
                    "GlassBox app reachable: no\n"
                });
                std::process::exit(if reachable { 0 } else { 1 });
            }
            Some("--help" | "-h") => {
                usage();
                return;
            }
            // Anything else is ignored: a hook must never fail because of its command line.
            _ => {}
        }
    }

    let mut stdin = std::io::stdin().lock();
    if stdin.is_terminal() {
        usage();
        return;
    }

    let input = payload::read_capped(&mut stdin, payload::MAX_STDIN_BYTES);
    if input.data.iter().all(u8::is_ascii_whitespace) {
        // Nothing to forward (closed or empty stdin).
        return;
    }
    let mut env = payload::build_envelope(&input);
    let codex = client
        .as_deref()
        .is_some_and(|c| c.trim().eq_ignore_ascii_case(CLIENT_CODEX));
    if codex {
        stamp_provider(&mut env, glassbox_core::provider::Provider::Codex);
    }
    let bytes = input.data.len();
    let truncated = input.truncated;
    // Free the input buffer before the send: it can be tens of MiB for a large `Write`.
    drop(input);

    let deadline = payload::deadline_from(std::env::var(ENV_TIMEOUT).ok().as_deref());
    let want = launch_wanted(&env, std::env::var(ENV_NO_LAUNCH).ok().as_deref());
    // Codex's chat command is answered on stdout (see the module docs).
    let block = codex.then(|| glassbox_core::watch::chat_command(&env).map(|(c, _)| c));
    let (sent, launch) = deliver(env, deadline, want, &mut RealSystem);
    if let Some(Some(cmd)) = block {
        print_stdout(&block_reply(cmd, sent || launch == LaunchOutcome::OffSaved));
    }

    if std::env::var_os(ENV_DEBUG).is_some_and(|v| v == "1") {
        let _ = writeln!(
            std::io::stderr(),
            "glassbox-hook: {bytes} bytes{} -> {}{}",
            if truncated { " (truncated)" } else { "" },
            if sent { "sent" } else { "app not reachable" },
            launch.note()
        );
    }
    // Returning from `main` ends the process even if the sender thread is still trying to connect.
}

/// Names `provider` as the agent of `env`'s payload (when it is a JSON object).
fn stamp_provider(env: &mut Envelope, provider: glassbox_core::provider::Provider) {
    if let Some(o) = env.payload.as_object_mut() {
        o.insert(
            glassbox_core::provider::PROVIDER_KEY.to_string(),
            serde_json::Value::String(provider.wire().to_string()),
        );
    }
}

/// Codex's hook output for a `$glassbox on|off` prompt: block it (no model call) with a reason
/// the user sees. `done`: the app took the command (or, for `off`, the saved list did).
fn block_reply(cmd: ChatCmd, done: bool) -> String {
    let reason = match (cmd, done) {
        (ChatCmd::On, true) => "GlassBox: watching this chat",
        (ChatCmd::On, false) => "GlassBox: the app is not running (open GlassBox, then try again)",
        (ChatCmd::Off, _) => "GlassBox: stopped watching this chat",
    };
    let mut out = serde_json::json!({ "decision": "block", "reason": reason }).to_string();
    out.push('\n');
    out
}

/// Whether an envelope asks for the app to be started when it is not running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaunchWant {
    /// Not a `/glassbox on` prompt (every other event).
    No,
    /// `/glassbox on`, but `GLASSBOX_HOOK_NO_LAUNCH=1`.
    Disabled,
    /// `/glassbox on`.
    Yes,
    /// `/glassbox off`: never starts the app, but when the app cannot be reached the chat is
    /// taken off its saved watch list.
    Off,
}

/// What [`deliver`] did about starting the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaunchOutcome {
    /// Nothing to do: not wanted, disabled, or the app was already running.
    None,
    /// Started the app and it began listening in time.
    Started,
    /// Started the app, but it was not listening within [`glassbox_core::launch::APP_START_TIMEOUT`].
    StartedNotReady,
    /// The app could not be started (no `glassbox-app` next to the hook, or spawning failed).
    StartFailed,
    /// Launching is turned off (`GLASSBOX_HOOK_NO_LAUNCH=1`) and the app was not running.
    Disabled,
    /// `/glassbox off` with the app not reachable: the chat was taken off the saved watch list.
    OffSaved,
}

impl LaunchOutcome {
    /// Suffix for the debug line.
    fn note(self) -> &'static str {
        match self {
            LaunchOutcome::None => "",
            LaunchOutcome::Started => " (started the app)",
            LaunchOutcome::StartedNotReady => " (started the app; it was not ready in time)",
            LaunchOutcome::StartFailed => " (could not start the app)",
            LaunchOutcome::Disabled => " (not starting the app: GLASSBOX_HOOK_NO_LAUNCH=1)",
            LaunchOutcome::OffSaved => " (took the chat off the saved watch list)",
        }
    }
}

/// The launch decision for `env`, given the raw `GLASSBOX_HOOK_NO_LAUNCH` value. Every event but
/// a `UserPromptSubmit` is decided by one string comparison.
fn launch_wanted(env: &Envelope, no_launch: Option<&str>) -> LaunchWant {
    if env.payload.get("hook_event_name").and_then(|v| v.as_str()) != Some("UserPromptSubmit") {
        return LaunchWant::No;
    }
    match glassbox_core::watch::chat_command(env) {
        Some((ChatCmd::On, _)) if no_launch.is_some_and(|v| v.trim() == "1") => {
            LaunchWant::Disabled
        }
        Some((ChatCmd::On, _)) => LaunchWant::Yes,
        // `/glassbox off` never starts the app: there is nothing to stop showing.
        Some((ChatCmd::Off, _)) => LaunchWant::Off,
        None => LaunchWant::No,
    }
}

/// The side effects [`deliver`] needs, so the launch logic can be tested without starting
/// anything.
trait System {
    /// Whether the app accepts connections.
    fn app_running(&mut self) -> bool;
    /// Starts the app detached; false if it could not be started.
    fn start_app(&mut self) -> bool;
    /// Waits until the app accepts connections, at most `timeout`.
    fn wait_for_app(&mut self, timeout: Duration) -> bool;
    /// Sends `env`, giving up after `deadline`.
    fn send(&mut self, env: Envelope, deadline: Duration) -> bool;
    /// Takes `session` off the watch list the app saved; true when it was on it.
    fn forget_watch(&mut self, session: &str) -> bool;
}

/// The real thing: the IPC endpoint and the sibling `glassbox-app`.
struct RealSystem;

impl System for RealSystem {
    fn app_running(&mut self) -> bool {
        ipc::is_app_running()
    }

    fn start_app(&mut self) -> bool {
        glassbox_core::launch::sibling_app()
            .is_some_and(|exe| glassbox_core::launch::spawn_detached(&exe, &[]).is_ok())
    }

    fn wait_for_app(&mut self, timeout: Duration) -> bool {
        glassbox_core::launch::wait_until(timeout, ipc::is_app_running)
    }

    fn send(&mut self, env: Envelope, deadline: Duration) -> bool {
        ipc::send_with_deadline(vec![env], deadline)
    }

    fn forget_watch(&mut self, session: &str) -> bool {
        glassbox_core::watch::WatchList::unwatch_in_file(
            &glassbox_core::paths::watch_list_file(),
            session,
            glassbox_core::now_ms(),
        )
        .unwrap_or(false)
    }
}

/// Sends `env`, first starting the app when `want` asks for it and it is not running. Returns
/// whether the envelope was sent and what was done about the app.
///
/// An app just started is given [`glassbox_core::launch::APP_START_TIMEOUT`] to take the event,
/// not the usual `deadline`: it listens before its window is up, but the probe that saw it
/// listening may have taken the one connection it offers until its accept loop runs. A
/// `/glassbox off` that cannot be sent takes the chat off the saved watch list instead.
fn deliver(
    env: Envelope,
    deadline: Duration,
    want: LaunchWant,
    sys: &mut impl System,
) -> (bool, LaunchOutcome) {
    let launch = match want {
        LaunchWant::No | LaunchWant::Off => LaunchOutcome::None,
        _ if sys.app_running() => LaunchOutcome::None,
        LaunchWant::Disabled => LaunchOutcome::Disabled,
        LaunchWant::Yes if !sys.start_app() => LaunchOutcome::StartFailed,
        LaunchWant::Yes if sys.wait_for_app(glassbox_core::launch::APP_START_TIMEOUT) => {
            LaunchOutcome::Started
        }
        LaunchWant::Yes => LaunchOutcome::StartedNotReady,
    };
    let deadline = match launch {
        LaunchOutcome::Started | LaunchOutcome::StartedNotReady => {
            deadline.max(glassbox_core::launch::APP_START_TIMEOUT)
        }
        _ => deadline,
    };
    let off = (want == LaunchWant::Off)
        .then(|| glassbox_core::watch::chat_command(&env).map(|(_, s)| s.to_string()))
        .flatten();
    let sent = sys.send(env, deadline);
    if !sent
        && let Some(session) = off
        && sys.forget_watch(&session)
    {
        return (false, LaunchOutcome::OffSaved);
    }
    (sent, launch)
}

fn usage() {
    let _ = writeln!(
        std::io::stderr(),
        "glassbox-hook {}: Claude Code hook for GlassBox. Claude Code pipes hook JSON to stdin; \
         flags: --version, --check, --client codex",
        env!("CARGO_PKG_VERSION")
    );
}

fn print_stdout(s: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::protocol::Source;
    use serde_json::{Value, json};

    fn hook(payload: Value) -> Envelope {
        Envelope::new(Source::Hook, payload)
    }

    fn prompt(text: &str) -> Envelope {
        hook(json!({"hook_event_name": "UserPromptSubmit", "session_id": "s", "prompt": text}))
    }

    #[test]
    fn only_glassbox_on_wants_the_app() {
        assert_eq!(
            launch_wanted(&prompt("/glassbox on"), None),
            LaunchWant::Yes
        );
        assert_eq!(launch_wanted(&prompt(" /glassbox "), None), LaunchWant::Yes);
        assert_eq!(
            launch_wanted(&prompt("/glassbox:glassbox on"), Some("0")),
            LaunchWant::Yes
        );
        assert_eq!(
            launch_wanted(&prompt("/glassbox on"), Some("1")),
            LaunchWant::Disabled
        );
        assert_eq!(
            launch_wanted(&prompt("/glassbox off"), None),
            LaunchWant::Off
        );
        for p in ["/glassbox foo", "fix the glassbox tests", ""] {
            assert_eq!(launch_wanted(&prompt(p), None), LaunchWant::No, "{p}");
        }
        // Other events, even carrying the text, and replays never start the app.
        let pre = hook(
            json!({"hook_event_name": "PreToolUse", "session_id": "s", "prompt": "/glassbox on"}),
        );
        assert_eq!(launch_wanted(&pre, None), LaunchWant::No);
        let replay = hook(
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "s",
            "prompt": "/glassbox on", "glassbox_replay": true}),
        );
        assert_eq!(launch_wanted(&replay, None), LaunchWant::No);
        assert_eq!(
            launch_wanted(&hook(json!("not json")), None),
            LaunchWant::No
        );
    }

    fn codex_prompt(text: &str) -> Envelope {
        let mut env = prompt(text);
        stamp_provider(&mut env, glassbox_core::provider::Provider::Codex);
        env
    }

    #[test]
    fn codex_prompts_are_stamped_and_read_with_codex_commands() {
        let env = codex_prompt("$glassbox on");
        assert_eq!(env.payload["glassbox_provider"], "codex");
        assert_eq!(launch_wanted(&env, None), LaunchWant::Yes);
        assert_eq!(launch_wanted(&env, Some("1")), LaunchWant::Disabled);
        for p in ["  $GlassBox   OFF ", "/glassbox off", "glassbox off"] {
            assert_eq!(
                launch_wanted(&codex_prompt(p), None),
                LaunchWant::Off,
                "{p}"
            );
        }
        assert_eq!(
            launch_wanted(&codex_prompt("glassbox on"), None),
            LaunchWant::Yes
        );
        // Claude Code reads a bare `glassbox on` as an ordinary prompt.
        assert_eq!(launch_wanted(&prompt("glassbox on"), None), LaunchWant::No);
        assert_eq!(launch_wanted(&prompt("$glassbox on"), None), LaunchWant::No);
        // `$glassbox` alone turns the chat on, as `/glassbox` does in Claude Code.
        assert_eq!(
            launch_wanted(&codex_prompt("$glassbox"), None),
            LaunchWant::Yes
        );
        for p in [
            "glassbox",
            "what does glassbox on do?",
            "$glassbox on\nmore",
        ] {
            assert_eq!(launch_wanted(&codex_prompt(p), None), LaunchWant::No, "{p}");
        }
        // A payload that is no object is left alone.
        let mut raw = hook(json!("not json"));
        stamp_provider(&mut raw, glassbox_core::provider::Provider::Codex);
        assert_eq!(raw.payload, json!("not json"));
    }

    #[test]
    fn codex_commands_are_blocked_with_a_reason() {
        let v: Value = serde_json::from_str(&block_reply(ChatCmd::On, true)).unwrap();
        assert_eq!(
            v,
            json!({"decision": "block", "reason": "GlassBox: watching this chat"})
        );
        let v: Value = serde_json::from_str(&block_reply(ChatCmd::Off, false)).unwrap();
        assert_eq!(v["reason"], "GlassBox: stopped watching this chat");
        let v: Value = serde_json::from_str(&block_reply(ChatCmd::On, false)).unwrap();
        assert_eq!(v["decision"], "block");
        assert!(v["reason"].as_str().unwrap().contains("not running"));
        assert!(block_reply(ChatCmd::On, true).ends_with('\n'));
    }

    /// A scripted stand-in for the IPC endpoint and the app binary.
    #[derive(Default)]
    struct Fake {
        running: bool,
        can_start: bool,
        comes_up: bool,
        started: u32,
        waited: Option<Duration>,
        sent: Vec<Envelope>,
        deadlines: Vec<Duration>,
        on_list: Vec<String>,
    }

    impl System for Fake {
        fn app_running(&mut self) -> bool {
            self.running
        }
        fn start_app(&mut self) -> bool {
            self.started += 1;
            self.can_start
        }
        fn wait_for_app(&mut self, timeout: Duration) -> bool {
            self.waited = Some(timeout);
            self.running = self.comes_up;
            self.comes_up
        }
        fn send(&mut self, env: Envelope, deadline: Duration) -> bool {
            self.deadlines.push(deadline);
            let ok = self.running;
            if ok {
                self.sent.push(env);
            }
            ok
        }
        fn forget_watch(&mut self, session: &str) -> bool {
            let before = self.on_list.len();
            self.on_list.retain(|s| s != session);
            self.on_list.len() != before
        }
    }

    const DEADLINE: Duration = Duration::from_millis(150);

    #[test]
    fn starts_a_missing_app_waits_then_sends() {
        let mut sys = Fake {
            can_start: true,
            comes_up: true,
            ..Fake::default()
        };
        let (sent, launch) = deliver(prompt("/glassbox on"), DEADLINE, LaunchWant::Yes, &mut sys);
        assert!(sent);
        assert_eq!(launch, LaunchOutcome::Started);
        assert_eq!(sys.started, 1);
        assert_eq!(sys.waited, Some(Duration::from_secs(3)));
        assert_eq!(sys.sent.len(), 1);
        assert_eq!(sys.sent[0].payload["prompt"], "/glassbox on");
        // The app just started gets as long to take the event as it got to start listening.
        assert_eq!(sys.deadlines, [Duration::from_secs(3)]);
    }

    #[test]
    fn glassbox_off_with_the_app_closed_updates_the_saved_list() {
        let mut sys = Fake {
            can_start: true,
            comes_up: true,
            on_list: vec!["s".into(), "other".into()],
            ..Fake::default()
        };
        let (sent, launch) = deliver(prompt("/glassbox off"), DEADLINE, LaunchWant::Off, &mut sys);
        assert!(!sent);
        assert_eq!(launch, LaunchOutcome::OffSaved);
        assert_eq!(sys.started, 0, "off never starts the app");
        assert_eq!(sys.on_list, ["other"]);
        assert_eq!(sys.deadlines, [DEADLINE]);
        // The app takes it itself when it runs: the list is left alone.
        let mut sys = Fake {
            running: true,
            on_list: vec!["s".into()],
            ..Fake::default()
        };
        let (sent, launch) = deliver(prompt("/glassbox off"), DEADLINE, LaunchWant::Off, &mut sys);
        assert!(sent);
        assert_eq!(launch, LaunchOutcome::None);
        assert_eq!(sys.on_list, ["s"]);
        // A chat that was not on the list: nothing to say.
        let mut sys = Fake::default();
        let (_, launch) = deliver(prompt("/glassbox off"), DEADLINE, LaunchWant::Off, &mut sys);
        assert_eq!(launch, LaunchOutcome::None);
    }

    #[test]
    fn a_running_app_is_not_started_again() {
        let mut sys = Fake {
            running: true,
            can_start: true,
            ..Fake::default()
        };
        let (sent, launch) = deliver(prompt("/glassbox on"), DEADLINE, LaunchWant::Yes, &mut sys);
        assert!(sent);
        assert_eq!(launch, LaunchOutcome::None);
        assert_eq!(sys.started, 0);
        assert_eq!(sys.waited, None);
    }

    #[test]
    fn other_events_never_start_or_wait() {
        let mut sys = Fake {
            can_start: true,
            comes_up: true,
            ..Fake::default()
        };
        let (sent, launch) = deliver(prompt("hello"), DEADLINE, LaunchWant::No, &mut sys);
        assert!(!sent, "no app, nothing sent");
        assert_eq!(launch, LaunchOutcome::None);
        assert_eq!((sys.started, sys.waited), (0, None));
    }

    #[test]
    fn disabled_or_failed_launches_still_try_to_send() {
        let mut sys = Fake {
            can_start: true,
            comes_up: true,
            ..Fake::default()
        };
        let (sent, launch) = deliver(
            prompt("/glassbox on"),
            DEADLINE,
            LaunchWant::Disabled,
            &mut sys,
        );
        assert!(!sent);
        assert_eq!(launch, LaunchOutcome::Disabled);
        assert_eq!(sys.started, 0);

        let mut sys = Fake::default();
        let (sent, launch) = deliver(prompt("/glassbox on"), DEADLINE, LaunchWant::Yes, &mut sys);
        assert!(!sent);
        assert_eq!(launch, LaunchOutcome::StartFailed);
        assert_eq!(sys.waited, None, "nothing to wait for");

        let mut sys = Fake {
            can_start: true,
            ..Fake::default()
        };
        let (sent, launch) = deliver(prompt("/glassbox on"), DEADLINE, LaunchWant::Yes, &mut sys);
        assert!(!sent);
        assert_eq!(launch, LaunchOutcome::StartedNotReady);
        assert!(!launch.note().is_empty());
        assert_eq!(sys.deadlines, [Duration::from_secs(3)]);
    }
}
