//! Platform glue: termination requests, the child's process tree and exit statuses.
//!
//! * **Termination.** MCP clients often stop a stdio server by signalling it rather than only
//!   closing stdin (Node's `child.kill()` sends SIGTERM on Unix). [`install_termination_handlers`]
//!   records SIGTERM, SIGINT and SIGHUP (Unix) or Ctrl+C, Ctrl+Break, console close and shutdown
//!   (Windows), so the supervisor can stop the child and still send the synthetic exit event. The
//!   handlers only store a number; all the work happens on the main thread.
//! * **Process tree.** On Unix the child runs in its own process group ([`prepare_command`]), so
//!   [`forward_termination`] and [`kill_tree`] also reach the real server that `npx` / `uvx` run as
//!   a grandchild. On Windows the proxy puts itself in a job object that kills every remaining
//!   descendant when the proxy ends, however it ends, `TerminateProcess` included
//!   ([`contain_descendants`]); [`kill_tree`] uses `taskkill /T` for an orderly stop before that.
//!
//! This is the only module of the proxy with `unsafe` code: a few FFI calls, each with its safety
//! argument.
#![allow(unsafe_code)]

use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicI32, Ordering};

/// Value of [`REQUESTED`] while no termination was requested.
const NONE: i32 = -1;
/// The signal number (Unix) or console control event (Windows) that asked the proxy to stop.
static REQUESTED: AtomicI32 = AtomicI32::new(NONE);

/// A request from outside (a signal or a console event) to stop the proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Termination(i32);

impl Termination {
    /// The proxy's own exit code after stopping because of this request: `128 + signal` on Unix
    /// (the shell convention), `STATUS_CONTROL_C_EXIT` on Windows.
    pub fn exit_code(self) -> i32 {
        imp::termination_exit_code(self.0)
    }

    /// A short name for the request, for the note on stderr.
    pub fn describe(self) -> &'static str {
        imp::describe(self.0)
    }
}

/// The termination request received so far, if any.
pub fn termination_requested() -> Option<Termination> {
    let raw = REQUESTED.load(Ordering::SeqCst);
    (raw != NONE).then_some(Termination(raw))
}

/// Installs the signal (Unix) or console control (Windows) handlers. Signals the proxy was
/// started with ignored (`nohup`, background jobs) stay ignored.
pub fn install_termination_handlers() {
    imp::install();
}

/// Prepares the child's command: on Unix the child gets its own process group.
pub fn prepare_command(cmd: &mut Command) {
    imp::prepare_command(cmd);
}

/// On Windows, puts the proxy in a kill-on-close job object, so every descendant started from now
/// on dies with the proxy. Best effort: failures leave the proxy as it was. No-op on Unix.
pub fn contain_descendants() {
    imp::contain_descendants();
}

/// Passes a termination request on to the child's process tree (Unix: the same signal for SIGINT,
/// SIGTERM otherwise, to the whole process group). On Windows console events already reach every
/// process attached to the console, so there is nothing to forward.
pub fn forward_termination(child: &Child, t: Termination) {
    imp::forward(child, t.0);
}

/// Stops the child and its descendants. Unix: SIGTERM to the process group, SIGKILL to whatever is
/// left after half a second. Windows: `taskkill /T /F` (`npx.cmd` runs `node` under `cmd.exe`, and
/// killing `cmd.exe` alone would orphan `node`). `Child::kill` is the fallback everywhere. Works
/// after the child itself exited too (its descendants are still stopped).
pub fn kill_tree(child: &mut Child) {
    imp::kill_tree(child);
    // A no-op if the child was already reaped.
    let _ = child.kill();
}

/// The exit code to report for a finished child and, on Unix, the signal that ended it. A child
/// ended by signal N reports `128 + N`, like a shell does.
pub fn exit_code_of(status: ExitStatus) -> (Option<i32>, Option<i32>) {
    imp::exit_code_of(status)
}

#[cfg(unix)]
mod imp {
    use super::REQUESTED;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command, ExitStatus};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    const SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];
    /// How long the process group gets to exit after SIGTERM before it is sent SIGKILL.
    const GROUP_TERM_GRACE: Duration = Duration::from_millis(500);

    extern "C" fn on_signal(sig: libc::c_int) {
        // Only an atomic store: async-signal-safe.
        REQUESTED.store(sig, Ordering::SeqCst);
    }

    pub fn install() {
        for sig in SIGNALS {
            // SAFETY: `sigaction` gets valid pointers to `sigaction` structs that outlive the call;
            // all-zero bytes are a valid value of this plain C struct (empty mask, no flags). The
            // installed handler only performs an atomic store, which is async-signal-safe.
            unsafe {
                let mut old: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(sig, std::ptr::null(), &mut old) != 0
                    || old.sa_sigaction == libc::SIG_IGN
                {
                    continue;
                }
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
                action.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(sig, &action, std::ptr::null_mut());
            }
        }
    }

    pub fn prepare_command(cmd: &mut Command) {
        // pgid = the child's pid. Signals then reach its descendants, and a terminal Ctrl+C reaches
        // only the proxy (the foreground group), which forwards it.
        cmd.process_group(0);
    }

    pub fn contain_descendants() {}

    /// The child's process group id (its pid), if it is a usable one.
    fn group_of(child: &Child) -> Option<libc::pid_t> {
        libc::pid_t::try_from(child.id()).ok().filter(|p| *p > 1)
    }

    /// Sends `sig` to every process of group `pgid`; `false` if the group no longer exists.
    fn signal_group(pgid: libc::pid_t, sig: libc::c_int) -> bool {
        // SAFETY: `kill` has no memory-safety preconditions. `pgid > 1`, so `-pgid` addresses
        // exactly that process group, never "our own group" (0) or "every process" (-1).
        unsafe { libc::kill(-pgid, sig) == 0 }
    }

    pub fn forward(child: &Child, sig: i32) {
        let forwarded = if sig == libc::SIGINT {
            libc::SIGINT
        } else {
            libc::SIGTERM
        };
        if let Some(pgid) = group_of(child) {
            signal_group(pgid, forwarded);
        }
    }

    pub fn kill_tree(child: &mut Child) {
        let Some(pgid) = group_of(child) else {
            return;
        };
        if !signal_group(pgid, libc::SIGTERM) {
            return;
        }
        let deadline = Instant::now() + GROUP_TERM_GRACE;
        while Instant::now() < deadline {
            // Reap the child once it exits, so a zombie does not keep the group alive.
            let _ = child.try_wait();
            if !signal_group(pgid, 0) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        signal_group(pgid, libc::SIGKILL);
    }

    pub fn exit_code_of(status: ExitStatus) -> (Option<i32>, Option<i32>) {
        let signal = status.signal();
        (status.code().or_else(|| signal.map(|s| 128 + s)), signal)
    }

    pub fn termination_exit_code(sig: i32) -> i32 {
        128 + sig
    }

    pub fn describe(sig: i32) -> &'static str {
        match sig {
            libc::SIGTERM => "SIGTERM",
            libc::SIGINT => "SIGINT",
            libc::SIGHUP => "SIGHUP",
            _ => "a signal",
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::REQUESTED;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_SHUTDOWN_EVENT,
        SetConsoleCtrlHandler,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    use windows_sys::core::BOOL;

    /// `STATUS_CONTROL_C_EXIT`: what Windows reports for a console process ended by Ctrl+C.
    const STATUS_CONTROL_C_EXIT: u32 = 0xC000_013A;
    /// How long a control handler holds the process open for the main thread's cleanup. Windows
    /// ends the process as soon as the handler returns for console close and shutdown, and about
    /// 5 s after the event regardless.
    const HANDLER_HOLD: Duration = Duration::from_millis(4500);
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    extern "system" fn on_console_event(event: u32) -> BOOL {
        match event {
            CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_SHUTDOWN_EVENT => {
                REQUESTED.store(i32::try_from(event).unwrap_or(0), Ordering::SeqCst);
                // This runs on a thread of its own. Hold it so the process is not ended before the
                // main thread has stopped the child and sent the exit event; the main thread then
                // ends the process with `exit`, which also ends this wait.
                let start = Instant::now();
                while start.elapsed() < HANDLER_HOLD {
                    std::thread::sleep(Duration::from_millis(50));
                }
                1
            }
            // Not ours (for example logoff): let the default handler decide.
            _ => 0,
        }
    }

    pub fn install() {
        // SAFETY: registers a handler with the signature Windows expects; it only stores to an
        // atomic and sleeps, both fine on the thread Windows creates for it.
        unsafe {
            SetConsoleCtrlHandler(Some(on_console_event), 1);
        }
    }

    pub fn prepare_command(_cmd: &mut Command) {}

    pub fn contain_descendants() {
        // SAFETY: plain Win32 calls with valid arguments: null security attributes and name, a
        // pointer to an initialised `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` (all-zero bytes are a
        // valid value of this plain C struct) with its exact size, and the current-process
        // pseudo handle. The job handle is closed only on failure; on success it is deliberately
        // kept open for the life of the process.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                .unwrap_or(u32::MAX);
            let contained = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size,
            ) != 0
                && AssignProcessToJobObject(job, GetCurrentProcess()) != 0;
            if !contained {
                CloseHandle(job);
            }
            // On success the only handle to the job is ours and is not inheritable. It closes
            // when the proxy ends, however it ends, and Windows then kills every process left in
            // the job: the wrapped server and everything it started.
        }
    }

    pub fn forward(_child: &Child, _event: i32) {}

    pub fn kill_tree(child: &mut Child) {
        // `child` holds a handle to the process, so its pid cannot have been reused even if it
        // already exited.
        let taskkill = std::env::var_os("SystemRoot")
            .map(|root| std::path::PathBuf::from(root).join(r"System32\taskkill.exe"))
            .unwrap_or_else(|| std::path::PathBuf::from("taskkill.exe"));
        let _ = Command::new(taskkill)
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    pub fn exit_code_of(status: ExitStatus) -> (Option<i32>, Option<i32>) {
        (status.code(), None)
    }

    pub fn termination_exit_code(_event: i32) -> i32 {
        STATUS_CONTROL_C_EXIT.cast_signed()
    }

    pub fn describe(event: i32) -> &'static str {
        match u32::try_from(event) {
            Ok(CTRL_C_EVENT) => "Ctrl+C",
            Ok(CTRL_BREAK_EVENT) => "Ctrl+Break",
            Ok(CTRL_CLOSE_EVENT) => "console close",
            Ok(CTRL_SHUTDOWN_EVENT) => "system shutdown",
            _ => "a console event",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_requested_by_default() {
        assert_eq!(termination_requested(), None);
    }

    #[cfg(unix)]
    #[test]
    fn signal_exit_codes() {
        assert_eq!(Termination(libc::SIGTERM).exit_code(), 143);
        assert_eq!(Termination(libc::SIGINT).exit_code(), 130);
        assert_eq!(Termination(libc::SIGHUP).describe(), "SIGHUP");
    }

    #[cfg(windows)]
    #[test]
    fn console_exit_code() {
        assert_eq!(Termination(0).exit_code(), 0xC000_013Au32.cast_signed());
        assert_eq!(Termination(2).describe(), "console close");
    }
}
