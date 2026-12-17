//! Starting the GlassBox app as a detached background process (shared with `glassbox-hook`
//! through [`glassbox_core::launch`]).

use std::path::Path;

use anyhow::Result;

use crate::bins::{self, BinDir};

pub use glassbox_core::launch::{APP_START_TIMEOUT, wait_for_app};

/// Spawns `exe args...` fully detached (see [`glassbox_core::launch::spawn_detached`]).
pub fn spawn_detached(exe: &Path, args: &[&str]) -> Result<u32> {
    Ok(glassbox_core::launch::spawn_detached(exe, args)?)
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
