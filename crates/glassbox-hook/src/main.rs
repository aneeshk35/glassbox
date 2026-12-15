//! `glassbox-hook`: the Claude Code command hook.
//!
//! Claude Code runs this binary for every configured hook event and writes the event's JSON to
//! its stdin. The hook forwards those bytes, untouched, to the GlassBox app as one
//! [`Source::Hook`] envelope and exits. It is built to never get in Claude's way:
//!
//! * it always exits with status 0 (any other code could be read as a hook failure, and 2 would
//!   block the action),
//! * it never writes to stdout (Claude Code parses hook stdout and some events feed it to Claude),
//! * it gives up on the app after `GLASSBOX_HOOK_TIMEOUT_MS` (default 150 ms),
//! * it starts fast: no argument parser, no logging framework, one read of stdin.
//!
//! Manual use: `glassbox-hook --version` and `glassbox-hook --check` (the latter prints whether
//! the app is reachable to stdout and exits 0 if it is, 1 otherwise; it is meant for `glassbox
//! doctor`, never for a hook configuration).

mod json_repair;
mod payload;

use std::io::{IsTerminal, Write};

use glassbox_core::ipc;

/// Environment variable with the send deadline in milliseconds.
const ENV_TIMEOUT: &str = "GLASSBOX_HOOK_TIMEOUT_MS";
/// Environment variable that enables a single diagnostic line on stderr when set to `1`.
const ENV_DEBUG: &str = "GLASSBOX_HOOK_DEBUG";

fn main() {
    let mut args = std::env::args_os().skip(1);
    if let Some(first) = args.next() {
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
    let env = payload::build_envelope(&input);
    let bytes = input.data.len();
    let truncated = input.truncated;
    // Free the input buffer before the send: it can be tens of MiB for a large `Write`.
    drop(input);

    let deadline = payload::deadline_from(std::env::var(ENV_TIMEOUT).ok().as_deref());
    let sent = ipc::send_with_deadline(vec![env], deadline);

    if std::env::var_os(ENV_DEBUG).is_some_and(|v| v == "1") {
        let _ = writeln!(
            std::io::stderr(),
            "glassbox-hook: {bytes} bytes{} -> {}",
            if truncated { " (truncated)" } else { "" },
            if sent { "sent" } else { "app not reachable" }
        );
    }
    // Returning from `main` ends the process even if the sender thread is still trying to connect.
}

fn usage() {
    let _ = writeln!(
        std::io::stderr(),
        "glassbox-hook {}: Claude Code hook for GlassBox. Claude Code pipes hook JSON to stdin; \
         flags: --version, --check",
        env!("CARGO_PKG_VERSION")
    );
}

fn print_stdout(s: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}
