//! The tray (notification area / menu bar) icon and its menu: "Auto-watch new chats" (a
//! checkbox mirroring `chats.auto_watch_new`), "Show GlassBox", "Zen mode" (a checkbox mirroring
//! `appearance.zen`) and "Quit". Clicking the icon shows GlassBox. The icon wears the badge of
//! the state shown, like the window's.
//!
//! Events come the way the global hotkeys' do: the tray's handlers put them on a bounded channel
//! and wake the UI thread, so a quiet tray costs no frames and nothing polls. The app reads
//! them with [`Tray::poll`] and applies them to its settings (which save to `config.toml`); it
//! hands the settings back with [`Tray::sync`], which only touches the menu when a value
//! changed.
//!
//! Windows and macOS need no extra thread (the icon lives on the UI thread's event loop);
//! Linux uses a StatusNotifierItem over D-Bus (no GTK) and is best-effort (stock GNOME shows
//! such icons only with its AppIndicator extension). Tests and headless renders use
//! [`Tray::disabled`] (or `Tray::fake` in tests): no icon is ever created there.

use crossbeam_channel::{Receiver, bounded};
use glassbox_core::model::RunKind;

use crate::ingest::Waker;

/// What the tray asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    /// "Auto-watch new chats" was clicked: flip it.
    ToggleAutoWatch,
    /// "Show GlassBox", or a click on the icon.
    Show,
    /// "Zen mode" was clicked: flip it.
    ToggleZen,
    /// "Quit".
    Quit,
}

/// What the menu's checkboxes show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrayState {
    /// "Auto-watch new chats".
    pub auto_watch: bool,
    /// "Zen mode".
    pub zen: bool,
}

/// Most tray events waiting for the UI thread.
const QUEUE: usize = 16;

/// The tray icon (or none).
pub struct Tray {
    live: Option<imp::Live>,
    rx: Receiver<TrayAction>,
    /// What the menu shows now.
    shown: TrayState,
    /// The badge the icon wears.
    kind: Option<RunKind>,
    /// Why there is no icon, when creating it failed.
    pub error: Option<String>,
}

impl Tray {
    /// Creates the icon and its menu (on the main thread) showing `state`; events wake the UI
    /// with `wake`. A failure leaves no icon and says why in [`Tray::error`].
    pub fn create(wake: Waker, state: TrayState) -> Tray {
        let (tx, rx) = bounded::<TrayAction>(QUEUE);
        match imp::Live::new(tx, wake, state) {
            Ok(live) => Tray {
                live: Some(live),
                rx,
                shown: state,
                kind: Some(RunKind::Idle),
                error: None,
            },
            Err(e) => Tray {
                live: None,
                rx,
                shown: state,
                kind: None,
                error: Some(e),
            },
        }
    }

    /// No tray icon at all (headless renders, tests).
    pub fn disabled() -> Tray {
        let (_tx, rx) = bounded::<TrayAction>(1);
        Tray {
            live: None,
            rx,
            shown: TrayState::default(),
            kind: None,
            error: None,
        }
    }

    /// A tray without an icon whose events a test sends.
    #[cfg(test)]
    pub fn fake(state: TrayState) -> (Tray, crossbeam_channel::Sender<TrayAction>) {
        let (tx, rx) = bounded::<TrayAction>(QUEUE);
        let tray = Tray {
            live: None,
            rx,
            shown: state,
            kind: None,
            error: None,
        };
        (tray, tx)
    }

    /// The actions asked for since the last call (no system call: a channel read).
    pub fn poll(&self) -> Vec<TrayAction> {
        self.rx.try_iter().take(QUEUE).collect()
    }

    /// Shows `state` in the menu; the menu is only touched when something changed.
    pub fn sync(&mut self, state: TrayState) {
        if state == self.shown {
            return;
        }
        self.shown = state;
        if let Some(live) = &self.live {
            live.show(state);
        }
    }

    /// What the menu shows.
    #[cfg(test)]
    pub fn shown(&self) -> TrayState {
        self.shown
    }

    /// Puts the badge of `kind` on the icon (only when it changed).
    pub fn set_kind(&mut self, kind: RunKind) {
        if self.live.is_none() || self.kind == Some(kind) {
            return;
        }
        self.kind = Some(kind);
        if let Some(live) = &self.live {
            live.set_kind(kind);
        }
    }
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod imp {
    use std::sync::Arc;

    use crossbeam_channel::Sender;
    use glassbox_core::model::RunKind;
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    use super::{TrayAction, TrayState};
    use crate::ingest::Waker;

    const ID_AUTO_WATCH: &str = "gb_tray_auto_watch";
    const ID_SHOW: &str = "gb_tray_show";
    const ID_ZEN: &str = "gb_tray_zen";
    const ID_QUIT: &str = "gb_tray_quit";

    /// The icon and the menu's checkboxes (not `Send`: they stay on the UI thread).
    pub struct Live {
        icon: TrayIcon,
        auto_watch: CheckMenuItem,
        zen: CheckMenuItem,
    }

    fn icon(kind: RunKind) -> Option<Icon> {
        let badge = crate::attention::badge_icon(kind);
        Icon::from_rgba(badge.rgba.clone(), badge.width, badge.height).ok()
    }

    impl Live {
        pub fn new(tx: Sender<TrayAction>, wake: Waker, state: TrayState) -> Result<Live, String> {
            let auto_watch = CheckMenuItem::with_id(
                ID_AUTO_WATCH,
                "Auto-watch new chats",
                true,
                state.auto_watch,
                None,
            );
            let show = MenuItem::with_id(ID_SHOW, "Show GlassBox", true, None);
            let zen = CheckMenuItem::with_id(ID_ZEN, "Zen mode", true, state.zen, None);
            let quit = MenuItem::with_id(ID_QUIT, "Quit", true, None);
            let menu = Menu::with_items(&[
                &auto_watch,
                &PredefinedMenuItem::separator(),
                &show,
                &zen,
                &PredefinedMenuItem::separator(),
                &quit,
            ])
            .map_err(|e| e.to_string())?;
            let menu_tx = tx.clone();
            let menu_wake = Arc::clone(&wake);
            MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
                let action = match e.id.as_ref() {
                    ID_AUTO_WATCH => TrayAction::ToggleAutoWatch,
                    ID_SHOW => TrayAction::Show,
                    ID_ZEN => TrayAction::ToggleZen,
                    ID_QUIT => TrayAction::Quit,
                    _ => return,
                };
                let _ = menu_tx.try_send(action);
                menu_wake();
            })));
            // Every icon event comes here (moves too): only a left click is kept, so nothing
            // piles up in the crate's own queue.
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = e
                {
                    let _ = tx.try_send(TrayAction::Show);
                    wake();
                }
            }));
            let icon = TrayIconBuilder::new()
                .with_tooltip("GlassBox")
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_icon(icon(RunKind::Idle).ok_or("no icon")?)
                .build()
                .map_err(|e| e.to_string())?;
            Ok(Live {
                icon,
                auto_watch,
                zen,
            })
        }

        pub fn show(&self, state: TrayState) {
            self.auto_watch.set_checked(state.auto_watch);
            self.zen.set_checked(state.zen);
        }

        pub fn set_kind(&self, kind: RunKind) {
            if let Some(i) = icon(kind) {
                let _ = self.icon.set_icon(Some(i));
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod imp {
    use crossbeam_channel::Sender;
    use glassbox_core::model::RunKind;

    use super::{TrayAction, TrayState};
    use crate::ingest::Waker;

    pub struct Live;

    impl Live {
        pub fn new(
            _tx: Sender<TrayAction>,
            _wake: Waker,
            _state: TrayState,
        ) -> Result<Live, String> {
            Err("no tray on this platform".into())
        }
        pub fn show(&self, _state: TrayState) {}
        pub fn set_kind(&self, _kind: RunKind) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disabled_tray_has_no_icon_and_no_events() {
        let mut t = Tray::disabled();
        assert!(t.live.is_none() && t.error.is_none());
        assert!(t.poll().is_empty());
        t.set_kind(RunKind::NeedsYou);
        assert_eq!(t.kind, None, "no icon to badge");
    }

    #[test]
    fn the_menu_mirrors_the_settings() {
        let (mut t, _tx) = Tray::fake(TrayState::default());
        let on = TrayState {
            auto_watch: true,
            zen: false,
        };
        t.sync(on);
        assert_eq!(t.shown(), on);
        t.sync(TrayState { zen: true, ..on });
        assert!(t.shown().zen && t.shown().auto_watch);
    }

    #[test]
    fn events_queue_bounded_until_polled() {
        let (t, tx) = Tray::fake(TrayState::default());
        tx.try_send(TrayAction::ToggleAutoWatch).unwrap();
        tx.try_send(TrayAction::Show).unwrap();
        assert_eq!(
            t.poll(),
            vec![TrayAction::ToggleAutoWatch, TrayAction::Show]
        );
        assert!(t.poll().is_empty());
        // A flood is capped (the handler drops what does not fit, never blocks).
        let sent = (0..100)
            .filter(|_| tx.try_send(TrayAction::ToggleZen).is_ok())
            .count();
        assert_eq!(sent, QUEUE);
        assert_eq!(t.poll().len(), QUEUE);
    }
}
