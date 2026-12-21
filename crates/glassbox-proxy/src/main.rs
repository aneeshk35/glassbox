//! `glassbox-proxy`: a transparent MCP stdio proxy.
//!
//! ```text
//! glassbox-proxy --name <server-name> [--no-mirror] -- <command> [args...]
//! ```
//!
//! The MCP client (Claude Desktop) starts the proxy instead of the real server. The proxy starts
//! the real server with the same environment and working directory, forwards stdin and stdout
//! byte for byte in both directions (stderr is inherited, so the client keeps logging it), and
//! mirrors every JSON-RPC line to the GlassBox app as a [`Source::Proxy`] envelope.
//!
//! Guarantees:
//! * the pass-through never waits on mirroring (mirroring is lossy under pressure, never slow),
//! * the proxy writes nothing to stdout except the child's bytes,
//! * the proxy exits with the child's exit code (`128 + N` if signal N ended it, 1 if waiting for
//!   it failed, 127 if it could not start),
//! * when the proxy itself is told to stop (SIGTERM, SIGINT, SIGHUP; Ctrl+C, Ctrl+Break, console
//!   close), it passes the request on to the child's process tree, kills whatever is left after
//!   a grace period, still sends the exit event, and exits with `128 + N` (Unix) or
//!   `STATUS_CONTROL_C_EXIT` (Windows),
//! * the child's descendants do not outlive it when it is killed: on Unix it runs in its own
//!   process group, on Windows the proxy's kill-on-close job object takes the whole tree down
//!   even if the proxy is terminated outright.
//!
//! Mirroring is disabled by `--no-mirror` or `GLASSBOX_PROXY_MIRROR=0`.
//!
//! [`Source::Proxy`]: glassbox_core::protocol::Source::Proxy

mod args;
mod head;
mod json_repair;
mod mirror;
mod os;
mod pump;
mod resolve;
mod splitter;

use std::io::Write;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, bounded};
use glassbox_core::protocol::Direction;

use crate::args::{Parsed, RunArgs};
use crate::mirror::Mirror;
use crate::os::Termination;

/// Environment variable that disables mirroring when set to `0`.
const ENV_MIRROR: &str = "GLASSBOX_PROXY_MIRROR";
/// How long the child may run after our stdin closed before it is killed.
const STDIN_EOF_GRACE: Duration = Duration::from_secs(5);
/// How long to wait for the child's remaining stdout after it exited. A grandchild that inherited
/// the pipe can keep it open forever; we do not wait for it.
const STDOUT_DRAIN_WAIT: Duration = Duration::from_secs(2);
/// After a termination request: how long the child may take to exit after the request was passed
/// on, before its tree is killed.
const TERMINATION_GRACE: Duration = Duration::from_secs(1);
/// After a termination request: how long to wait for the child's remaining stdout (Windows ends
/// the process about 5 s after a console close, so the whole cleanup must stay well below that).
const TERMINATION_DRAIN_WAIT: Duration = Duration::from_millis(500);
/// Exit code when the child could not be started (shell convention for "command not found").
const EXIT_SPAWN_FAILED: i32 = 127;
/// Exit code for a bad command line.
const EXIT_USAGE: i32 = 2;

fn main() {
    // No panic is recoverable here: a forwarding thread that died would leave the client
    // connected to a proxy that never answers, so any panic ends the process.
    glassbox_core::panic_guard::abort_outside_guards();
    let code = match args::parse(std::env::args_os().skip(1)) {
        Ok(Parsed::Run(run_args)) => run(run_args),
        Ok(Parsed::Version) => {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "glassbox-proxy {}", env!("CARGO_PKG_VERSION"));
            let _ = out.flush();
            0
        }
        Ok(Parsed::Help) => {
            eprintln!("{}", args::USAGE);
            0
        }
        Err(msg) => {
            eprintln!("glassbox-proxy: {msg}\n{}", args::USAGE);
            EXIT_USAGE
        }
    };
    std::process::exit(code);
}

fn mirroring_enabled(run_args: &RunArgs) -> bool {
    !run_args.no_mirror && std::env::var_os(ENV_MIRROR).is_none_or(|v| v != "0")
}

fn run(run_args: RunArgs) -> i32 {
    let display = args::display_command(&run_args.command, &run_args.args);
    let mirror_on = mirroring_enabled(&run_args);
    let program = resolve::resolve_program(&run_args.command);

    // Before spawning: a request arriving during start-up is acted on by the supervisor, and every
    // descendant is created inside the job object.
    os::install_termination_handlers();
    os::contain_descendants();
    let mut command = Command::new(&program);
    command
        .args(&run_args.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    os::prepare_command(&mut command);
    let spawned = command.spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("failed to start `{display}`: {e}");
            eprintln!("glassbox-proxy: {msg}");
            if mirror_on {
                report_spawn_failure(&run_args.name, &display, &msg);
            }
            return EXIT_SPAWN_FAILED;
        }
    };

    let mirror = mirror_on.then(|| Mirror::spawn(run_args.name.clone()));
    if let Some(m) = &mirror {
        m.start(&display);
    }

    let (Some(child_stdin), Some(child_stdout)) = (child.stdin.take(), child.stdout.take()) else {
        // Unreachable with `Stdio::piped()`, but never panic: stop the child and fail.
        eprintln!("glassbox-proxy: could not open pipes to `{display}`");
        os::kill_tree(&mut child);
        let _ = child.wait();
        return 1;
    };

    let (stdin_eof_tx, stdin_eof_rx) = bounded::<()>(1);
    let stdin_mirror = mirror.clone();
    let stdin_thread = std::thread::Builder::new()
        .name("glassbox-proxy-stdin".into())
        .spawn(move || {
            let stdin = std::io::stdin().lock();
            pump::pump(
                stdin,
                child_stdin,
                stdin_mirror
                    .as_ref()
                    .map(|m| (m, Direction::ClientToServer)),
            );
            let _ = stdin_eof_tx.send(());
        });

    let (stdout_done_tx, stdout_done_rx) = bounded::<()>(1);
    let stdout_mirror = mirror.clone();
    let stdout_thread = std::thread::Builder::new()
        .name("glassbox-proxy-stdout".into())
        .spawn(move || {
            let stdout = std::io::stdout().lock();
            pump::pump(
                child_stdout,
                stdout,
                stdout_mirror
                    .as_ref()
                    .map(|m| (m, Direction::ServerToClient)),
            );
            let _ = stdout_done_tx.send(());
        });

    if stdin_thread.is_err() || stdout_thread.is_err() {
        eprintln!("glassbox-proxy: could not start forwarding threads");
        os::kill_tree(&mut child);
        let _ = child.wait();
        return 1;
    }

    let (status, termination) = supervise(&mut child, &stdin_eof_rx);
    // Forward whatever the child wrote before exiting. The stdout pump flushes after every chunk;
    // stdout is deliberately not locked here, because a pump stuck on a pipe held open by a
    // grandchild still owns the lock.
    let drain_wait = if termination.is_some() {
        TERMINATION_DRAIN_WAIT
    } else {
        STDOUT_DRAIN_WAIT
    };
    let _ = stdout_done_rx.recv_timeout(drain_wait);

    let (code, signal) = status.map_or((None, None), os::exit_code_of);
    if let Some(m) = &mirror {
        m.finish(code, signal);
        // stderr goes to the MCP client's server log, never to the protocol stream.
        let dropped = m.dropped();
        if dropped > 0 {
            eprintln!(
                "glassbox-proxy: {dropped} line(s) not mirrored (GlassBox could not keep up)"
            );
        }
        let discarded = m.discarded();
        if discarded > 0 {
            eprintln!("glassbox-proxy: {discarded} line(s) still queued at exit were not mirrored");
        }
    }
    if let Some(t) = termination {
        eprintln!(
            "glassbox-proxy: received {}; stopped `{display}`",
            t.describe()
        );
        return t.exit_code();
    }
    code.unwrap_or(1)
}

/// Waits for the child to exit. After our stdin reaches EOF the child gets
/// [`STDIN_EOF_GRACE`] to exit on its own, then it is killed. A termination request stops the
/// child at once (see [`stop_on_termination`]) and is returned alongside its status. The status
/// is `None` if waiting failed.
fn supervise(
    child: &mut Child,
    stdin_eof: &Receiver<()>,
) -> (Option<ExitStatus>, Option<Termination>) {
    let mut eof_at: Option<Instant> = None;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return (Some(status), None),
            Ok(None) => {}
            Err(_) => return (child.wait().ok(), None),
        }
        if let Some(t) = os::termination_requested() {
            return (stop_on_termination(child, t), Some(t));
        }
        if let Some(t) = eof_at {
            if t.elapsed() >= STDIN_EOF_GRACE {
                os::kill_tree(child);
                return (child.wait().ok(), None);
            }
            std::thread::sleep(Duration::from_millis(20));
        } else {
            match stdin_eof.recv_timeout(Duration::from_millis(20)) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => eof_at = Some(Instant::now()),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

/// Passes a termination request on to the child's tree, gives it [`TERMINATION_GRACE`] to
/// exit, then kills whatever is left (descendants that outlived the child included).
fn stop_on_termination(child: &mut Child, t: Termination) -> Option<ExitStatus> {
    os::forward_termination(child, t);
    let deadline = Instant::now() + TERMINATION_GRACE;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Ok(Some(_)) | Err(_) => break,
        }
    }
    os::kill_tree(child);
    child.wait().ok()
}

/// When the child cannot start, still tell the app (start + exit 127 with the error), bounded to
/// a few hundred milliseconds.
fn report_spawn_failure(server: &str, display: &str, error: &str) {
    let envs = vec![
        mirror::proxy_envelope(
            server,
            Direction::ServerToClient,
            mirror::start_payload(display),
        ),
        mirror::proxy_envelope(
            server,
            Direction::ServerToClient,
            mirror::exit_payload(Some(EXIT_SPAWN_FAILED), None, Some(error)),
        ),
    ];
    let _ = glassbox_core::ipc::send_with_deadline(envs, Duration::from_millis(300));
}
