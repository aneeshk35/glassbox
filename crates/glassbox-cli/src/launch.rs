//! Starting the GlassBox app as a detached background process.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::bins::{self, BinDir};

/// How long `demo` waits for a freshly launched app to accept connections.
pub const APP_START_TIMEOUT: Duration = Duration::from_secs(3);

/// Spawns `exe args...` fully detached: null stdio, its own process group (Unix) or no console
/// window (Windows), and not waited for.
pub fn spawn_detached(exe: &Path, args: &[&str]) -> Result<u32> {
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
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // New process group: closing the terminal / Ctrl+C does not take the app down.
        cmd.process_group(0);
    }
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    let child = cmd
        .spawn()
        .with_context(|| format!("cannot start {}", exe.display()))?;
    // Dropping the Child neither waits for nor kills it.
    Ok(child.id())
}

/// Polls [`glassbox_core::ipc::is_app_running`] until it is true or `timeout` passes.
pub fn wait_for_app(timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        if glassbox_core::ipc::is_app_running() {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Starts the sibling `glassbox-app` (optionally in HUD mode) unless one is already running.
/// Returns `Ok(true)` if a new process was started.
pub fn launch_app(bin_dir: &BinDir, hud: bool) -> Result<bool> {
    if glassbox_core::ipc::is_app_running() {
        return Ok(false);
    }
    let exe = bin_dir.require(bins::APP)?;
    let args: &[&str] = if hud { &["--hud"] } else { &[] };
    spawn_detached(&exe, args)?;
    Ok(true)
}
