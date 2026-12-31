//! Deferred UI requests.
//!
//! Drawing never mutates app state directly (the model being drawn may be borrowed); panels push
//! [`UiAction`]s that the app applies after the frame's panels are drawn.

use glassbox_core::event::SessionKey;
use glassbox_core::layout::PanelId;

use crate::hotkeys::HotkeyAction;
use crate::settings::{Density, QualitySetting};
use crate::settings_ui::SettingsSection;

/// Deferred UI requests.
#[derive(Clone, Debug, PartialEq)]
#[allow(
    dead_code,
    reason = "some variants are declared now for features that land later; until then the app \
              applies them as no-ops"
)]
pub enum UiAction {
    /// Same as the hotkey.
    Hotkey(HotkeyAction),
    /// Cycle the quality tier.
    CycleQuality,
    /// Toggle the about/settings window.
    ToggleAbout,
    /// Leave replay mode.
    GoLive,
    /// The code panel's follow toggle changed.
    FollowChanged(bool),
    /// Focus a file in the code panel (from the files panel).
    FocusFile(String),
    /// Enter or leave fullscreen.
    ToggleFullscreen,
    /// The user asked to clear everything.
    RequestClear,
    /// The user confirmed clearing everything.
    ConfirmClear,
    /// Bring back what the last clear removed.
    UndoClear,
    /// Toggle do-not-disturb.
    ToggleDnd,
    /// Set the 3D quality tier.
    SetQuality(QualitySetting),
    /// Select a tool call (by id).
    SelectTool(String),
    /// Clear the selection.
    ClearSelection,
    /// Scroll the feed to a tool call (by id).
    JumpToTool(String),
    /// Replay history from a sequence number.
    ReplayFrom(u64),
    /// Play or pause the replay (from the start when live).
    TogglePlay,
    /// Show chats in this look (or as panels).
    SetLook(crate::settings::LookSetting),
    /// Put text on the clipboard.
    CopyText(String),
    /// Open the settings window at a section.
    OpenSettingsAt(SettingsSection),
    /// Set the row density.
    SetDensity(Density),
    /// Show a panel (picks its tab where it shares a slot).
    FocusPanel(PanelId),
    /// Show a tool call's step in the Research panel (by call id).
    ShowResearch(String),
    /// The state pill was clicked.
    PillClicked,
    /// Dismiss a detected loop (by the sequence number it was detected at).
    DismissLoop(u64),
    /// Try starting the preview server again.
    RetryPreview,
    /// Set the UI zoom.
    SetZoom(f32),
    /// Turn a chat on (it goes on the watch list and becomes the main view's chat).
    WatchChat(SessionKey),
    /// The strip's "+" menu is open: look for the Codex chats on disk, unless the list is fresh
    /// ([`crate::codex_disk`]).
    ListCodexChats,
    /// Turn on a Codex chat found on disk, as `$glassbox on` does (its history is read, it gets
    /// a chip).
    WatchCodexChat(Box<glassbox_core::codex::DiskChat>),
    /// Turn a chat off (it leaves the list; its pop-out closes).
    UnwatchChat(SessionKey),
    /// Show a chat in the main view (`None`: every chat at once); it leaves the overview.
    ShowChat(Option<SessionKey>),
    /// Open a chat in its own window (or bring its window forward).
    PopOut(SessionKey),
    /// Close a chat's window and show the chat in the main view.
    PopIn(SessionKey),
    /// Close a chat's window.
    ClosePopOut(SessionKey),
    /// Keep a chat's window on top of others (or not).
    PinPopOut(SessionKey, bool),
    /// Show (or leave) the overview of every chat in the main window.
    SetOverview(bool),
    /// Pin a chat (its chip comes first) or unpin it.
    PinChat(SessionKey, bool),
    /// Give a chat a nickname (empty: its own title again).
    RenameChat(SessionKey, String),
    /// Turn zen mode (no 3D scene) on or off.
    ToggleZen,
    /// Bring a chat's own window (terminal, editor, app) forward: only from a click in GlassBox.
    JumpToChat(SessionKey),
}

impl UiAction {
    /// True when the action concerns what one view shows (its selection, replay, feed, focus),
    /// so it goes to the view whose panels asked for it; the others concern the whole app.
    pub fn is_view_scoped(&self) -> bool {
        matches!(
            self,
            UiAction::GoLive
                | UiAction::ReplayFrom(_)
                | UiAction::TogglePlay
                | UiAction::FocusFile(_)
                | UiAction::JumpToTool(_)
                | UiAction::PillClicked
                | UiAction::DismissLoop(_)
                | UiAction::FocusPanel(_)
                | UiAction::ShowResearch(_)
                | UiAction::SelectTool(_)
                | UiAction::ClearSelection
        )
    }
}
