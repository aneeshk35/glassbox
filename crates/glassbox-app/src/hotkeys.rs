//! Keyboard shortcuts for the window toggles, system-wide where the platform allows (they then
//! work even when the window is click-through or unfocused).
//!
//! Defaults (`[hotkeys]` in `config.toml` changes or turns off each one, `enabled = false` all
//! the system-wide ones):
//!
//! * Ctrl+Alt+Shift+H: toggle the HUD capsule (the way out of click-through!)
//! * Ctrl+Alt+Shift+G: toggle pin (always on top)
//! * Ctrl+Alt+Shift+P: open the preview in the browser
//! * Ctrl+Alt+Shift+R: clear the session (always asks first)
//!
//! Not Ctrl+Alt+letter: Windows delivers AltGr as Ctrl+Alt, so a system-wide Ctrl+Alt+G would
//! swallow AltGr+G, which types `]` on Czech, Slovak, Croatian and Hungarian layouts.
//!
//! A shortcut that is not registered system-wide because system-wide shortcuts are turned off
//! (or on Wayland) still works while GlassBox has focus, except one with Win/Super: egui reports
//! the logo key only on macOS (as Cmd), so elsewhere such a shortcut works system-wide or not at
//! all ([`Status::SystemWideOnly`]). A shortcut another app already owns never reaches GlassBox,
//! focused or not ([`Status::Taken`]), and a second action on the same keys does nothing
//! ([`Status::Duplicate`]). Registration failures are non-fatal; they are reported in the status
//! bar. Events are forwarded through a handler that wakes the UI thread, so no polling is needed
//! while idle.
//!
//! Wayland has no global hotkeys: the X11 backend of `global-hotkey` reports success there but
//! never fires while a Wayland window has focus, so on a Wayland session nothing is registered
//! and the shortcuts are reported as unavailable (and HUD click-through, which needs the HUD
//! shortcut to be left, stays off).

use std::fmt;

use crossbeam_channel::{Receiver, bounded};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use serde::{Deserialize, Serialize};

use crate::ingest::Waker;
use crate::settings::Settings;
use crate::settings_ui::Os;

/// What a hotkey does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyAction {
    /// Toggle always-on-top.
    TogglePin,
    /// Toggle the HUD capsule.
    ToggleHud,
    /// Open the preview in the browser.
    OpenPreview,
    /// Clear the session (after confirming).
    Reset,
}

impl HotkeyAction {
    /// Short description, for help texts.
    pub fn description(self) -> &'static str {
        match self {
            Self::TogglePin => "pin window on top",
            Self::ToggleHud => "Toggle HUD capsule",
            Self::OpenPreview => "open preview in browser",
            Self::Reset => "Clear session (asks first)",
        }
    }

    /// Its key in `[hotkeys]` of `config.toml`.
    pub fn config_key(self) -> &'static str {
        match self {
            Self::TogglePin => "toggle_pin",
            Self::ToggleHud => "toggle_hud",
            Self::OpenPreview => "open_preview",
            Self::Reset => "clear_session",
        }
    }

    /// All actions, in help order.
    pub const ALL: [HotkeyAction; 4] = [
        Self::ToggleHud,
        Self::TogglePin,
        Self::OpenPreview,
        Self::Reset,
    ];

    /// The default shortcut: Ctrl+Alt+Shift and a letter.
    pub const fn default_chord(self) -> Chord {
        let letter = match self {
            Self::TogglePin => b'G',
            Self::ToggleHud => b'H',
            Self::OpenPreview => b'P',
            Self::Reset => b'R',
        };
        Chord {
            ctrl: true,
            alt: true,
            shift: true,
            logo: false,
            key: ChordKey::Letter(letter),
        }
    }

    /// Its shortcut in `s` (`None`: turned off).
    pub fn chord_in(self, s: &Settings) -> Option<Chord> {
        match self {
            Self::TogglePin => s.hotkey_toggle_pin.0,
            Self::ToggleHud => s.hotkey_toggle_hud.0,
            Self::OpenPreview => s.hotkey_open_preview.0,
            Self::Reset => s.hotkey_clear_session.0,
        }
    }

    /// Its shortcut setting in `s`.
    pub fn binding_mut(self, s: &mut Settings) -> &mut Binding {
        match self {
            Self::TogglePin => &mut s.hotkey_toggle_pin,
            Self::ToggleHud => &mut s.hotkey_toggle_hud,
            Self::OpenPreview => &mut s.hotkey_open_preview,
            Self::Reset => &mut s.hotkey_clear_session,
        }
    }
}

/// The key of a [`Chord`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChordKey {
    /// `b'A'..=b'Z'`.
    Letter(u8),
    /// `0..=9`.
    Digit(u8),
    /// F1 to F12 (`1..=12`).
    F(u8),
}

const LETTERS: [&str; 26] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S",
    "T", "U", "V", "W", "X", "Y", "Z",
];
const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
const FKEYS: [&str; 12] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
];

impl ChordKey {
    fn name(self) -> &'static str {
        match self {
            Self::Letter(c) => LETTERS[usize::from(c.saturating_sub(b'A')).min(25)],
            Self::Digit(d) => DIGITS[usize::from(d).min(9)],
            Self::F(n) => FKEYS[usize::from(n.clamp(1, 12) - 1)],
        }
    }

    fn parse(word: &str) -> Option<ChordKey> {
        let w = word.to_ascii_uppercase();
        let w = w
            .strip_prefix("KEY")
            .filter(|r| r.len() == 1)
            .or_else(|| w.strip_prefix("DIGIT").filter(|r| r.len() == 1))
            .unwrap_or(&w);
        match w.as_bytes() {
            [c @ b'A'..=b'Z'] => Some(Self::Letter(*c)),
            [d @ b'0'..=b'9'] => Some(Self::Digit(d - b'0')),
            [b'F', rest @ ..] if !rest.is_empty() => std::str::from_utf8(rest)
                .ok()?
                .parse::<u8>()
                .ok()
                .filter(|n| (1..=12).contains(n))
                .map(Self::F),
            _ => None,
        }
    }

    fn code(self) -> Code {
        const LETTER_CODES: [Code; 26] = [
            Code::KeyA,
            Code::KeyB,
            Code::KeyC,
            Code::KeyD,
            Code::KeyE,
            Code::KeyF,
            Code::KeyG,
            Code::KeyH,
            Code::KeyI,
            Code::KeyJ,
            Code::KeyK,
            Code::KeyL,
            Code::KeyM,
            Code::KeyN,
            Code::KeyO,
            Code::KeyP,
            Code::KeyQ,
            Code::KeyR,
            Code::KeyS,
            Code::KeyT,
            Code::KeyU,
            Code::KeyV,
            Code::KeyW,
            Code::KeyX,
            Code::KeyY,
            Code::KeyZ,
        ];
        const DIGIT_CODES: [Code; 10] = [
            Code::Digit0,
            Code::Digit1,
            Code::Digit2,
            Code::Digit3,
            Code::Digit4,
            Code::Digit5,
            Code::Digit6,
            Code::Digit7,
            Code::Digit8,
            Code::Digit9,
        ];
        const F_CODES: [Code; 12] = [
            Code::F1,
            Code::F2,
            Code::F3,
            Code::F4,
            Code::F5,
            Code::F6,
            Code::F7,
            Code::F8,
            Code::F9,
            Code::F10,
            Code::F11,
            Code::F12,
        ];
        match self {
            Self::Letter(c) => LETTER_CODES[usize::from(c.saturating_sub(b'A')).min(25)],
            Self::Digit(d) => DIGIT_CODES[usize::from(d).min(9)],
            Self::F(n) => F_CODES[usize::from(n.clamp(1, 12) - 1)],
        }
    }

    fn egui_key(self) -> egui::Key {
        // egui names its keys as this does ("A", "0", "F1").
        egui::Key::from_name(self.name()).unwrap_or(egui::Key::F35)
    }
}

/// A shortcut: modifiers and one key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    /// Control (Ctrl on every OS, also on macOS).
    pub ctrl: bool,
    /// Alt (Option on macOS).
    pub alt: bool,
    pub shift: bool,
    /// Cmd on macOS, the Windows key on Windows, Super on Linux.
    pub logo: bool,
    pub key: ChordKey,
}

impl Chord {
    /// Reads a shortcut as written in `config.toml`: modifiers and a key joined by `+`, in any
    /// order and case ("Ctrl+Alt+Shift+H", "cmd+shift+g", "Ctrl+Alt+F9"). Modifiers: Ctrl
    /// (Control), Alt (Option), Shift, Cmd (Command, Super, Win, Meta). Keys: A to Z, 0 to 9, F1
    /// to F12. `""`, `"off"` and `"none"` turn the shortcut off (`Ok(None)`).
    pub fn parse(text: &str) -> Result<Option<Chord>, String> {
        let t = text.trim();
        if t.is_empty()
            || ["off", "none", "disabled", "false"].contains(&t.to_ascii_lowercase().as_str())
        {
            return Ok(None);
        }
        let (mut ctrl, mut alt, mut shift, mut logo) = (false, false, false, false);
        let mut key = None;
        for word in t.split('+').map(str::trim) {
            match word.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" | "option" | "opt" => alt = true,
                "shift" => shift = true,
                "cmd" | "command" | "super" | "win" | "meta" | "logo" => logo = true,
                _ => match (ChordKey::parse(word), key) {
                    (Some(k), None) => key = Some(k),
                    (Some(_), Some(_)) => return Err(format!("{t:?}: more than one key")),
                    (None, _) => return Err(format!("{t:?}: unknown key {word:?}")),
                },
            }
        }
        let Some(key) = key else {
            return Err(format!("{t:?}: no key (A-Z, 0-9 or F1-F12)"));
        };
        if !(ctrl || alt || logo) {
            return Err(format!("{t:?}: needs Ctrl, Alt or Cmd"));
        }
        Ok(Some(Chord {
            ctrl,
            alt,
            shift,
            logo,
            key,
        }))
    }

    /// The keys to press on `os`, in that OS's order (macOS: Ctrl, Option, Shift, Cmd;
    /// elsewhere Ctrl, Alt, Shift, Win or Super), the key last.
    pub fn keys(self, os: Os) -> Vec<&'static str> {
        let mut out = Vec::with_capacity(5);
        if self.ctrl {
            out.push("Ctrl");
        }
        if self.alt {
            out.push(if os == Os::Mac { "Option" } else { "Alt" });
        }
        if self.shift {
            out.push("Shift");
        }
        if self.logo {
            out.push(match os {
                Os::Mac => "Cmd",
                Os::Windows => "Win",
                _ => "Super",
            });
        }
        out.push(self.key.name());
        out
    }

    /// As shown on `os` ("Ctrl+Alt+Shift+H"; "Ctrl+Option+Shift+H" on macOS).
    pub fn label(self, os: Os) -> String {
        self.keys(os).join("+")
    }

    /// The `global-hotkey` registration.
    fn global(self) -> HotKey {
        let mut m = Modifiers::empty();
        m.set(Modifiers::CONTROL, self.ctrl);
        m.set(Modifiers::ALT, self.alt);
        m.set(Modifiers::SHIFT, self.shift);
        m.set(Modifiers::META, self.logo);
        HotKey::new(Some(m), self.key.code())
    }

    /// True if the chord was pressed in this frame's input (`os` decides what egui calls the
    /// logo key: only macOS reports it, as Cmd).
    pub fn pressed(self, i: &egui::InputState, os: Os) -> bool {
        let m = i.modifiers;
        let logo = if os == Os::Mac { m.mac_cmd } else { false };
        m.ctrl == self.ctrl
            && m.alt == self.alt
            && m.shift == self.shift
            && logo == self.logo
            && i.key_pressed(self.key.egui_key())
    }
}

/// Written as in `config.toml`, with the names of Windows and Linux ("Ctrl+Alt+Shift+H"; the
/// reader takes the macOS names too).
impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut keys = self.keys(Os::Linux);
        if self.logo
            && let Some(k) = keys.iter_mut().find(|k| **k == "Super")
        {
            *k = "Cmd";
        }
        f.write_str(&keys.join("+"))
    }
}

/// One action's shortcut setting: a [`Chord`], or turned off (written `"off"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding(pub Option<Chord>);

impl Binding {
    /// `action`'s default.
    pub const fn default_for(action: HotkeyAction) -> Binding {
        Binding(Some(action.default_chord()))
    }
}

impl Serialize for Binding {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Some(c) => s.collect_str(&c),
            None => s.serialize_str("off"),
        }
    }
}

impl<'de> Deserialize<'de> for Binding {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Binding, D::Error> {
        let s = String::deserialize(d)?;
        Chord::parse(&s)
            .map(Binding)
            .map_err(serde::de::Error::custom)
    }
}

/// True if the app's window is a Wayland surface: no global hotkeys, no always-on-top, no window
/// positioning and no focus stealing there (winit ignores those requests on Wayland).
pub fn is_wayland(window: &impl HasDisplayHandle) -> bool {
    window
        .display_handle()
        .is_ok_and(|h| matches!(h.as_raw(), RawDisplayHandle::Wayland(_)))
}

/// How one action's shortcut stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Registered system-wide.
    Global,
    /// The action has no shortcut (`"off"` in `config.toml`).
    Off,
    /// Works only while GlassBox has focus; why (system-wide shortcuts turned off, Wayland, the
    /// registration failed for a reason other than another app owning the keys).
    InWindow(String),
    /// Uses Win/Super, which egui does not report outside macOS, and is not registered
    /// system-wide (why): it does nothing.
    SystemWideOnly(String),
    /// Another app owns these keys (the registration error): they never reach GlassBox, focused
    /// or not, so the shortcut does nothing.
    Taken(String),
    /// The same keys as this earlier action's, which gets them: this one does nothing.
    Duplicate(HotkeyAction),
}

impl Status {
    /// True if pressing the keys does something somewhere (system-wide or in the window).
    pub fn works(&self) -> bool {
        matches!(self, Self::Global | Self::InWindow(_))
    }
}

/// How a shortcut stands that the OS refused to register system-wide with `err`.
fn refused(chord: Chord, os: Os, err: &global_hotkey::Error) -> Status {
    let label = chord.label(os);
    match err {
        // Another app holds these keys: on every platform `global-hotkey` maps the OS's "already
        // registered" to this (the app never registers a chord twice), and the OS then hands
        // the keys to that app even while GlassBox has focus.
        global_hotkey::Error::AlreadyRegistered(_) => {
            Status::Taken(format!("{label}: taken by another app, so it does nothing"))
        }
        e => not_global(chord, os, format!("{label}: {e}")),
    }
}

/// How a shortcut that is not registered system-wide (for `why`) stands on `os`: it works in the
/// window, unless it needs the logo key, which egui reports only on macOS.
fn not_global(chord: Chord, os: Os, why: impl Into<String>) -> Status {
    if chord.logo && os != Os::Mac {
        Status::SystemWideOnly(why.into())
    } else {
        Status::InWindow(why.into())
    }
}

/// The shortcuts and their system-wide registrations.
pub struct Hotkeys {
    /// May register system-wide at all (not in headless renders and tests).
    system: bool,
    /// The session is Wayland: no system-wide shortcuts.
    wayland: bool,
    /// Created on the first registration (main thread only).
    manager: Option<GlobalHotKeyManager>,
    /// The manager could not be created: why.
    manager_error: Option<String>,
    /// What was applied: system-wide on, and each action's chord (in [`HotkeyAction::ALL`]
    /// order).
    applied: Option<(bool, [Option<Chord>; 4])>,
    /// The registered shortcuts (the `global-hotkey` id).
    registered: Vec<(u32, HotkeyAction, HotKey)>,
    status: [Status; 4],
    rx: Receiver<GlobalHotKeyEvent>,
    /// Problems registering, for the status bar.
    pub errors: Vec<String>,
}

const fn slot(action: HotkeyAction) -> usize {
    match action {
        HotkeyAction::ToggleHud => 0,
        HotkeyAction::TogglePin => 1,
        HotkeyAction::OpenPreview => 2,
        HotkeyAction::Reset => 3,
    }
}

impl Hotkeys {
    /// Registers the shortcuts of `settings` system-wide (call on the main thread) unless
    /// `wayland`, where they work in the window only.
    pub fn register(wake: Waker, settings: &Settings, wayland: bool) -> Hotkeys {
        let (tx, rx) = bounded::<GlobalHotKeyEvent>(64);
        GlobalHotKeyEvent::set_event_handler(Some(move |ev: GlobalHotKeyEvent| {
            let _ = tx.try_send(ev);
            wake();
        }));
        let mut h = Hotkeys {
            system: true,
            wayland,
            rx,
            // `disabled` took the defaults in the window only: apply them for real.
            applied: None,
            ..Hotkeys::disabled()
        };
        h.apply(settings);
        h
    }

    /// No global hotkeys at all (headless rendering / tests): nothing is registered system-wide;
    /// the default shortcuts work in the window.
    pub fn disabled() -> Hotkeys {
        let (_tx, rx) = bounded::<GlobalHotKeyEvent>(1);
        let mut h = Hotkeys {
            system: false,
            wayland: false,
            manager: None,
            manager_error: None,
            applied: None,
            registered: Vec::new(),
            status: std::array::from_fn(|_| Status::Off),
            rx,
            errors: Vec::new(),
        };
        h.apply(&Settings::default());
        h
    }

    /// Takes the shortcuts of `settings` (after an edit): registers again what changed. Returns
    /// the new problems (also in [`Self::errors`]); nothing when nothing changed.
    pub fn apply(&mut self, settings: &Settings) -> Vec<String> {
        let chords = HotkeyAction::ALL.map(|a| a.chord_in(settings));
        let want = (settings.hotkeys_enabled, chords);
        if self.applied == Some(want) {
            return Vec::new();
        }
        let was_enabled = self.applied.is_some_and(|(on, _)| on);
        self.applied = Some(want);
        if let Some(m) = &self.manager {
            for (_, _, hk) in self.registered.drain(..) {
                let _ = m.unregister(hk);
            }
        }
        self.registered.clear();
        let mut errors = Vec::new();
        let global = self.system && settings.hotkeys_enabled && !self.wayland;
        if global && self.manager.is_none() && self.manager_error.is_none() {
            match GlobalHotKeyManager::new() {
                Ok(m) => self.manager = Some(m),
                Err(e) => {
                    let e = format!("global hotkeys unavailable: {e}");
                    errors.push(e.clone());
                    self.manager_error = Some(e);
                }
            }
        }
        // Said when they are turned on, not again for every edit of a key.
        if self.system && settings.hotkeys_enabled && self.wayland && !was_enabled {
            errors.push(
                "global hotkeys are unavailable on Wayland: the shortcuts work only while \
                 GlassBox has focus"
                    .into(),
            );
        }
        for (i, action) in HotkeyAction::ALL.into_iter().enumerate() {
            let Some(chord) = chords[i] else {
                self.status[i] = Status::Off;
                continue;
            };
            let label = chord.label(Os::CURRENT);
            if let Some(other) = HotkeyAction::ALL[..i]
                .iter()
                .find(|o| o.chord_in(settings) == Some(chord))
            {
                errors.push(format!(
                    "{label}: duplicate of {}, so {} does nothing",
                    other.config_key(),
                    action.config_key()
                ));
                self.status[i] = Status::Duplicate(*other);
                continue;
            }
            self.status[i] = if !self.system || !settings.hotkeys_enabled {
                not_global(chord, Os::CURRENT, "system-wide shortcuts are off")
            } else if self.wayland {
                not_global(chord, Os::CURRENT, "unavailable on Wayland")
            } else if let Some(m) = &self.manager {
                let hk = chord.global();
                match m.register(hk) {
                    Ok(()) => {
                        self.registered.push((hk.id(), action, hk));
                        Status::Global
                    }
                    Err(e) => {
                        let status = refused(chord, Os::CURRENT, &e);
                        if let Status::Taken(why)
                        | Status::InWindow(why)
                        | Status::SystemWideOnly(why) = &status
                        {
                            errors.push(why.clone());
                        }
                        status
                    }
                }
            } else {
                not_global(
                    chord,
                    Os::CURRENT,
                    self.manager_error.clone().unwrap_or_default(),
                )
            };
        }
        self.errors = errors.clone();
        errors
    }

    /// True if the session is Wayland.
    pub fn wayland(&self) -> bool {
        self.wayland
    }

    /// True if the click-through escape hotkey is active (otherwise HUD mode must not enable
    /// mouse pass-through, or the user could not get the window back).
    pub fn hud_escape_available(&self) -> bool {
        self.is_registered(HotkeyAction::ToggleHud)
    }

    /// True if `action`'s global hotkey was registered.
    pub fn is_registered(&self, action: HotkeyAction) -> bool {
        self.registered.iter().any(|(_, a, _)| *a == action)
    }

    /// `action`'s shortcut (`None`: turned off).
    pub fn chord(&self, action: HotkeyAction) -> Option<Chord> {
        self.applied.and_then(|(_, c)| c[slot(action)])
    }

    /// `action`'s shortcut as shown on this OS, if it has one.
    pub fn label(&self, action: HotkeyAction) -> Option<String> {
        self.chord(action).map(|c| c.label(Os::CURRENT))
    }

    /// `action`'s keys as shown on this OS (empty: no shortcut).
    pub fn keys(&self, action: HotkeyAction) -> Vec<&'static str> {
        self.chord(action)
            .map(|c| c.keys(Os::CURRENT))
            .unwrap_or_default()
    }

    /// How `action`'s shortcut stands.
    pub fn status(&self, action: HotkeyAction) -> &Status {
        &self.status[slot(action)]
    }

    /// The actions whose shortcut was pressed in the window this frame and is not registered
    /// system-wide (a registered one arrives through [`Self::poll`]; this avoids double toggles).
    /// A duplicate's keys belong to the earlier action only.
    pub fn pressed_in_window(&self, i: &egui::InputState) -> Vec<HotkeyAction> {
        HotkeyAction::ALL
            .into_iter()
            .filter(|a| !self.is_registered(*a))
            .filter(|a| !matches!(self.status(*a), Status::Duplicate(_)))
            .filter(|a| self.chord(*a).is_some_and(|c| c.pressed(i, Os::CURRENT)))
            .collect()
    }

    /// Test hook: `action` counts as registered system-wide.
    #[cfg(test)]
    pub fn fake_global(&mut self, action: HotkeyAction) {
        if let Some(c) = self.chord(action) {
            let hk = c.global();
            self.registered.push((hk.id(), action, hk));
            self.status[slot(action)] = Status::Global;
        }
    }

    /// Pressed actions since the last call.
    pub fn poll(&self) -> Vec<HotkeyAction> {
        if self.manager.is_none() {
            return Vec::new();
        }
        let fallback = GlobalHotKeyEvent::receiver();
        let mut out = Vec::new();
        for ev in self.rx.try_iter().chain(fallback.try_iter()).take(64) {
            if ev.state != HotKeyState::Pressed {
                continue;
            }
            if let Some((_, a, _)) = self.registered.iter().find(|(id, _, _)| *id == ev.id) {
                out.push(*a);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(s: &str) -> Chord {
        Chord::parse(s).unwrap().unwrap()
    }

    #[test]
    fn defaults_stay_clear_of_altgr() {
        // AltGr is Ctrl+Alt on Windows: a default without Shift would swallow AltGr characters.
        for a in HotkeyAction::ALL {
            let c = a.default_chord();
            assert!(c.ctrl && c.alt && c.shift && !c.logo, "{a:?}");
        }
        assert_eq!(
            HotkeyAction::ToggleHud.default_chord().to_string(),
            "Ctrl+Alt+Shift+H"
        );
    }

    #[test]
    fn chords_parse_in_any_order_and_case() {
        let c = chord(" shift + CTRL+alt+h ");
        assert_eq!(c, HotkeyAction::ToggleHud.default_chord());
        assert_eq!(chord("Ctrl+Option+KeyG").to_string(), "Ctrl+Alt+G");
        assert_eq!(chord("cmd+shift+9").to_string(), "Shift+Cmd+9");
        assert_eq!(chord("Win+F12").key, ChordKey::F(12));
        assert_eq!(chord("Alt+Digit3").key, ChordKey::Digit(3));
        // Round trip.
        for s in ["Ctrl+Alt+Shift+R", "Ctrl+F5", "Alt+Shift+Cmd+Z"] {
            assert_eq!(chord(s).to_string(), s);
            assert_eq!(chord(&chord(s).to_string()), chord(s));
        }
    }

    #[test]
    fn off_and_bad_chords() {
        for off in ["", "off", "None", " OFF "] {
            assert_eq!(Chord::parse(off), Ok(None));
        }
        assert!(
            Chord::parse("Shift+H").is_err(),
            "Shift alone types capitals"
        );
        assert!(Chord::parse("H").is_err());
        assert!(Chord::parse("Ctrl+Alt").is_err(), "no key");
        assert!(Chord::parse("Ctrl+H+J").is_err(), "two keys");
        assert!(Chord::parse("Ctrl+F13").is_err());
        assert!(Chord::parse("Ctrl+Enter").is_err());
    }

    #[test]
    fn labels_follow_the_os() {
        // #32: macOS calls Alt Option and the logo key Cmd.
        let c = chord("Ctrl+Alt+Shift+H");
        assert_eq!(c.label(Os::Windows), "Ctrl+Alt+Shift+H");
        assert_eq!(c.label(Os::Mac), "Ctrl+Option+Shift+H");
        assert_eq!(c.keys(Os::Mac), ["Ctrl", "Option", "Shift", "H"]);
        let c = chord("Cmd+Shift+G");
        assert_eq!(c.label(Os::Mac), "Shift+Cmd+G");
        assert_eq!(c.label(Os::Windows), "Shift+Win+G");
        assert_eq!(c.label(Os::Linux), "Shift+Super+G");
    }

    #[test]
    fn bindings_read_and_write_as_words() {
        let b: Binding = serde_json::from_value(serde_json::json!("ctrl+alt+shift+p")).unwrap();
        assert_eq!(b, Binding::default_for(HotkeyAction::OpenPreview));
        assert_eq!(
            serde_json::to_value(b).unwrap(),
            serde_json::json!("Ctrl+Alt+Shift+P")
        );
        let off: Binding = serde_json::from_value(serde_json::json!("off")).unwrap();
        assert_eq!(off, Binding(None));
        assert_eq!(serde_json::to_value(off).unwrap(), serde_json::json!("off"));
        assert!(serde_json::from_value::<Binding>(serde_json::json!("Shift+P")).is_err());
        assert!(serde_json::from_value::<Binding>(serde_json::json!(true)).is_err());
    }

    #[test]
    fn keys_map_to_egui_and_global_codes() {
        assert_eq!(ChordKey::Letter(b'H').egui_key(), egui::Key::H);
        assert_eq!(ChordKey::Digit(0).egui_key(), egui::Key::Num0);
        assert_eq!(ChordKey::F(12).egui_key(), egui::Key::F12);
        assert_eq!(ChordKey::Letter(b'Z').code(), Code::KeyZ);
        assert_eq!(ChordKey::Digit(7).code(), Code::Digit7);
        assert_eq!(ChordKey::F(1).code(), Code::F1);
    }

    #[test]
    fn headless_shortcuts_work_in_the_window_only() {
        let mut h = Hotkeys::disabled();
        assert!(!h.hud_escape_available());
        assert_eq!(
            h.label(HotkeyAction::ToggleHud).as_deref(),
            Some(
                HotkeyAction::ToggleHud
                    .default_chord()
                    .label(Os::CURRENT)
                    .as_str()
            )
        );
        assert!(matches!(h.status(HotkeyAction::Reset), Status::InWindow(_)));
        // A shortcut turned off has no keys; a duplicate is reported.
        let mut s = Settings::default();
        s.hotkey_clear_session = Binding(None);
        s.hotkey_toggle_pin = s.hotkey_toggle_hud;
        let errors = h.apply(&s);
        assert_eq!(h.status(HotkeyAction::Reset), &Status::Off);
        assert!(h.keys(HotkeyAction::Reset).is_empty());
        assert!(
            errors
                .iter()
                .any(|e| e.contains("duplicate of toggle_hud, so toggle_pin does nothing")),
            "{errors:?}"
        );
        assert_eq!(
            h.status(HotkeyAction::TogglePin),
            &Status::Duplicate(HotkeyAction::ToggleHud)
        );
        assert!(!h.status(HotkeyAction::TogglePin).works());
        assert!(h.status(HotkeyAction::ToggleHud).works());
        // The same settings again change nothing.
        assert!(h.apply(&s).is_empty());
    }

    #[test]
    fn logo_shortcuts_work_system_wide_only_off_macos() {
        let win = chord("Win+Shift+G");
        let why = "system-wide shortcuts are off";
        // egui reports the logo key only on macOS (as Cmd).
        assert_eq!(not_global(win, Os::Mac, why), Status::InWindow(why.into()));
        for os in [Os::Windows, Os::Linux] {
            assert_eq!(
                not_global(win, os, why),
                Status::SystemWideOnly(why.into()),
                "{os:?}"
            );
            assert_eq!(
                not_global(chord("Ctrl+Alt+Shift+G"), os, why),
                Status::InWindow(why.into())
            );
        }
        // The headless set (nothing system-wide) on this OS.
        let mut h = Hotkeys::disabled();
        let s = Settings {
            hotkey_toggle_pin: Binding(Some(win)),
            ..Settings::default()
        };
        h.apply(&s);
        let status = h.status(HotkeyAction::TogglePin);
        assert_eq!(status.works(), Os::CURRENT == Os::Mac, "{status:?}");
    }

    #[test]
    fn keys_another_app_owns_are_taken() {
        let c = HotkeyAction::ToggleHud.default_chord();
        let taken = refused(
            c,
            Os::Windows,
            &global_hotkey::Error::AlreadyRegistered(c.global()),
        );
        assert!(
            matches!(&taken, Status::Taken(e) if e.contains("taken by another app")),
            "{taken:?}"
        );
        assert!(!taken.works());
        // Another failure: the keys may still reach the window.
        let other = refused(
            c,
            Os::Windows,
            &global_hotkey::Error::FailedToRegister("no key code".into()),
        );
        assert!(matches!(other, Status::InWindow(_)), "{other:?}");
    }

    #[test]
    fn a_duplicate_does_not_fire_in_the_window() {
        let mut h = Hotkeys::disabled();
        let s = Settings {
            hotkey_toggle_pin: Binding(Some(HotkeyAction::ToggleHud.default_chord())),
            ..Settings::default()
        };
        h.apply(&s);
        let modifiers = egui::Modifiers::CTRL | egui::Modifiers::ALT | egui::Modifiers::SHIFT;
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            events: vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::Key {
                    key: egui::Key::H,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
            ],
            ..Default::default()
        };
        let mut hit = Vec::new();
        let mut out = ctx.run_ui(raw, |ui| hit = ui.input(|i| h.pressed_in_window(i)));
        out.textures_delta.clear();
        assert_eq!(hit, [HotkeyAction::ToggleHud]);
    }

    #[test]
    fn wayland_never_registers_and_says_so() {
        let mut h = Hotkeys {
            system: true,
            wayland: true,
            applied: None,
            ..Hotkeys::disabled()
        };
        let errors = h.apply(&Settings::default());
        assert!(errors.iter().any(|e| e.contains("Wayland")), "{errors:?}");
        assert!(h.manager.is_none(), "nothing registered system-wide");
        assert!(!h.hud_escape_available(), "so click-through stays off");
        assert_eq!(
            h.status(HotkeyAction::ToggleHud),
            &Status::InWindow("unavailable on Wayland".into())
        );
        // Another key: not said again.
        let mut s = Settings {
            hotkey_toggle_pin: Binding(None),
            ..Settings::default()
        };
        assert!(h.apply(&s).is_empty());
        // Turned off: no warning.
        s.hotkeys_enabled = false;
        assert!(h.apply(&s).is_empty());
    }

    #[test]
    fn in_window_presses_match_the_chord_exactly() {
        let c = HotkeyAction::ToggleHud.default_chord();
        let pressed = |modifiers: egui::Modifiers, os: Os| {
            let ctx = egui::Context::default();
            let raw = egui::RawInput {
                events: vec![
                    egui::Event::ModifiersChanged(modifiers),
                    egui::Event::Key {
                        key: egui::Key::H,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    },
                ],
                ..Default::default()
            };
            let mut hit = false;
            let mut out = ctx.run_ui(raw, |ui| hit = ui.input(|i| c.pressed(i, os)));
            out.textures_delta.clear();
            hit
        };
        let cas = egui::Modifiers::CTRL | egui::Modifiers::ALT | egui::Modifiers::SHIFT;
        assert!(pressed(cas, Os::Windows));
        // AltGr+H (Ctrl+Alt on Windows) is not the HUD shortcut.
        assert!(!pressed(
            egui::Modifiers::CTRL | egui::Modifiers::ALT,
            Os::Windows
        ));
        assert!(!pressed(
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
            Os::Windows
        ));
        // On macOS Cmd must match too.
        assert!(!pressed(cas | egui::Modifiers::MAC_CMD, Os::Mac));
    }
}
