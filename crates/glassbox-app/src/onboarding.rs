//! First-run onboarding: shown instead of the panel layout until the first real event arrives
//! (the screen itself is filled in by a later feature).

use egui::Rect;

use crate::motion::FrameCtx;

/// What onboarding knows about the setup so far.
#[allow(dead_code, reason = "read by the onboarding screen of a later feature")]
pub struct OnboardingInputs {
    /// The IPC endpoint is listening.
    pub ipc_ok: bool,
    /// Any event (demo included) has arrived this run.
    pub events_seen: bool,
    /// Hint about installing the Claude Code hooks (not yet detected).
    pub hooks_hint: (),
    /// An MCP client (Claude Desktop) has connected.
    pub mcp_seen: bool,
    /// Usage (token and cost) records have arrived.
    pub usage_seen: bool,
    /// The usage receiver is running.
    pub otel_enabled: bool,
}

/// Draws onboarding into `rect`. Returns true when it took the space (the app then skips the
/// panel layout); for now it never does.
pub fn show(
    _ui: &mut egui::Ui,
    _rect: Rect,
    _inputs: &OnboardingInputs,
    _fx: &mut FrameCtx,
) -> bool {
    false
}
