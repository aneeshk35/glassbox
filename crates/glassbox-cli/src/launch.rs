//! Starting the GlassBox app as a detached background process (shared with `glassbox-hook`
//! through [`glassbox_core::launch`]).

use std::path::Path;

use anyhow::Result;

use crate::bins::{self, BinDir};

use glassbox_core::launch::ChildEnv;
pub use glassbox_core::launch::{APP_START_TIMEOUT, wait_for_app};

/// Spawns `exe args...` fully detached (see [`glassbox_core::launch::spawn_detached`]).
///
/// Run from the user's own terminal, the child keeps the user's environment; run from an
/// agent's shell tool (`glassbox chat on` typed by Claude Code, say), it gets none of the
/// agent's variables or credentials ([`ChildEnv::for_this_process`]).
pub fn spawn_detached(exe: &Path, args: &[&str]) -> Result<u32> {
    Ok(glassbox_core::launch::spawn_detached(
        exe,
        args,
        ChildEnv::for_this_process(),
    )?)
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
