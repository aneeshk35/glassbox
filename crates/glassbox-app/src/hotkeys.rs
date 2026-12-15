//! System-wide hotkeys (work even when the window is click-through or unfocused).
//!
//! * Ctrl+Alt+G: toggle pin (always on top)
//! * Ctrl+Alt+H: toggle HUD / click-through (the way out of click-through!)
//! * Ctrl+Alt+P: open the preview in the browser
//! * Ctrl+Alt+R: clear the session (always asks first)
//!
//! Registration failures (another app owns the combination, Wayland, ...) are non-fatal; they are
//! reported in the status bar. Events are forwarded through a handler that wakes the UI thread, so
//! no polling is needed while idle.

use crossbeam_channel::{Receiver, bounded};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::ingest::Waker;

/// What a hotkey does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyAction {
    /// Toggle always-on-top.
    TogglePin,
    /// Toggle HUD / click-through.
    ToggleHud,
    /// Open the preview in the browser.
    OpenPreview,
    /// Clear the session (after confirming).
    Reset,
}

impl HotkeyAction {
    /// Human-readable binding, for help texts.
    pub fn binding(self) -> &'static str {
        match self {
            Self::TogglePin => "Ctrl+Alt+G",
            Self::ToggleHud => "Ctrl+Alt+H",
            Self::OpenPreview => "Ctrl+Alt+P",
            Self::Reset => "Ctrl+Alt+R",
        }
    }

    /// Short description, for help texts.
    pub fn description(self) -> &'static str {
        match self {
            Self::TogglePin => "pin window on top",
            Self::ToggleHud => "toggle HUD / click-through",
            Self::OpenPreview => "open preview in browser",
            Self::Reset => "Clear session (asks first)",
        }
    }

    /// All actions, in help order.
    pub const ALL: [HotkeyAction; 4] = [
        Self::ToggleHud,
        Self::TogglePin,
        Self::OpenPreview,
        Self::Reset,
    ];

    fn code(self) -> Code {
        match self {
            Self::TogglePin => Code::KeyG,
            Self::ToggleHud => Code::KeyH,
            Self::OpenPreview => Code::KeyP,
            Self::Reset => Code::KeyR,
        }
    }
}

/// Registered global hotkeys.
pub struct Hotkeys {
    _manager: Option<GlobalHotKeyManager>,
    bindings: Vec<(u32, HotkeyAction)>,
    rx: Receiver<GlobalHotKeyEvent>,
    /// Problems registering, for the status bar.
    pub errors: Vec<String>,
}

impl Hotkeys {
    /// Creates the manager (must run on the main thread) and registers all bindings.
    pub fn register(wake: Waker) -> Hotkeys {
        let (tx, rx) = bounded::<GlobalHotKeyEvent>(64);
        GlobalHotKeyEvent::set_event_handler(Some(move |ev: GlobalHotKeyEvent| {
            let _ = tx.try_send(ev);
            wake();
        }));
        let mut errors = Vec::new();
        let mut bindings = Vec::new();
        let manager = match GlobalHotKeyManager::new() {
            Ok(m) => Some(m),
            Err(e) => {
                errors.push(format!("global hotkeys unavailable: {e}"));
                None
            }
        };
        if let Some(m) = &manager {
            for action in HotkeyAction::ALL {
                let hk = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), action.code());
                match m.register(hk) {
                    Ok(()) => bindings.push((hk.id(), action)),
                    Err(e) => errors.push(format!("{}: {e}", action.binding())),
                }
            }
        }
        Hotkeys {
            _manager: manager,
            bindings,
            rx,
            errors,
        }
    }

    /// No global hotkeys at all (headless rendering / tests): nothing is registered system-wide.
    pub fn disabled() -> Hotkeys {
        let (_tx, rx) = bounded::<GlobalHotKeyEvent>(1);
        Hotkeys {
            _manager: None,
            bindings: Vec::new(),
            rx,
            errors: Vec::new(),
        }
    }

    /// True if the click-through escape hotkey is active (otherwise HUD mode must not enable
    /// mouse pass-through, or the user could not get the window back).
    pub fn hud_escape_available(&self) -> bool {
        self.is_registered(HotkeyAction::ToggleHud)
    }

    /// True if `action`'s global hotkey was registered.
    pub fn is_registered(&self, action: HotkeyAction) -> bool {
        self.bindings.iter().any(|(_, a)| *a == action)
    }

    /// Pressed actions since the last call.
    pub fn poll(&self) -> Vec<HotkeyAction> {
        if self._manager.is_none() {
            return Vec::new();
        }
        let fallback = GlobalHotKeyEvent::receiver();
        let mut out = Vec::new();
        for ev in self.rx.try_iter().chain(fallback.try_iter()).take(64) {
            if ev.state != HotKeyState::Pressed {
                continue;
            }
            if let Some((_, a)) = self.bindings.iter().find(|(id, _)| *id == ev.id) {
                out.push(*a);
            }
        }
        out
    }
}
