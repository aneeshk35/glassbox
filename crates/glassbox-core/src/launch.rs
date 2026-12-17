//! Starting the GlassBox app as a detached background process, shared by the CLI (`glassbox
//! launch`, `demo`, `replay`, `chat`) and `glassbox-hook` (which starts the app on `/glassbox on`).

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// File stem of the desktop app binary.
pub const APP_BINARY: &str = "glassbox-app";

/// How long a producer waits for a freshly launched app to accept connections.
pub const APP_START_TIMEOUT: Duration = Duration::from_secs(3);

/// How often [`wait_for_app`] probes the endpoint.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Spawns `exe args...` fully detached: null stdio, its own process group (Unix) or no console
/// window and its own process group (Windows), and not waited for. Returns the child's pid.
///
/// On Windows the child is also taken out of the caller's job object when the job allows it, so
/// a hook runner that kills its job when the hook exits does not take the app down with it.
pub fn spawn_detached(exe: &Path, args: &[&str]) -> io::Result<u32> {
    #[cfg(windows)]
    {
        /// CREATE_BREAKAWAY_FROM_JOB: leave the caller's job object (refused when the job does
        /// not allow it, hence the retry without it).
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        match spawn_with(exe, args, CREATE_BREAKAWAY_FROM_JOB) {
            Ok(pid) => Ok(pid),
            Err(_) => spawn_with(exe, args, 0),
        }
    }
    #[cfg(not(windows))]
    {
        spawn_with(exe, args, 0)
    }
}

fn spawn_with(exe: &Path, args: &[&str], extra_flags: u32) -> io::Result<u32> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// DETACHED_PROCESS: no console is inherited or created.
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        /// CREATE_NEW_PROCESS_GROUP: Ctrl+C in this console does not reach the app.
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | extra_flags);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let _ = extra_flags;
        // New process group: closing the terminal / Ctrl+C does not take the app down.
        cmd.process_group(0);
    }
    #[cfg(not(any(windows, unix)))]
    let _ = extra_flags;
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    let child = cmd
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("cannot start {}: {e}", exe.display())))?;
    // Dropping the Child neither waits for nor kills it.
    Ok(child.id())
}

/// Polls [`crate::ipc::is_app_running`] until it is true or `timeout` passes.
pub fn wait_for_app(timeout: Duration) -> bool {
    wait_until(timeout, crate::ipc::is_app_running)
}

/// Calls `ready` every 100 ms until it returns true or `timeout` passes (it is always called at
/// least once).
pub fn wait_until(timeout: Duration, mut ready: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if ready() {
            return true;
        }
        let elapsed = start.elapsed();
        if elapsed >= timeout {
            return false;
        }
        std::thread::sleep(POLL_INTERVAL.min(timeout - elapsed));
    }
}

/// The `glassbox-app` installed next to the running executable, if it exists.
pub fn sibling_app() -> Option<PathBuf> {
    crate::paths::sibling_binary(APP_BINARY).filter(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_until_polls_and_gives_up() {
        let mut calls = 0;
        assert!(wait_until(Duration::from_secs(5), || {
            calls += 1;
            calls >= 2
        }));
        assert_eq!(calls, 2);
        let start = Instant::now();
        assert!(!wait_until(Duration::from_millis(150), || false));
        assert!(start.elapsed() >= Duration::from_millis(150));
        assert!(start.elapsed() < Duration::from_secs(3));
        // A zero timeout still asks once.
        let mut asked = false;
        assert!(!wait_until(Duration::ZERO, || {
            asked = true;
            false
        }));
        assert!(asked);
    }

    #[test]
    fn spawning_a_missing_binary_fails_with_its_name() {
        let err = spawn_detached(Path::new("definitely-not-a-glassbox-binary-xyz"), &[])
            .expect_err("missing binary");
        assert!(
            err.to_string()
                .contains("definitely-not-a-glassbox-binary-xyz")
        );
    }
}
