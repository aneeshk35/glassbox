//! macOS: a pinned window or HUD on every Space, and beside full-screen apps.
//!
//! winit's `AlwaysOnTop` only raises the window level (`NSFloatingWindowLevel`); the window still
//! belongs to the Space it opened on, so switching desktops or watching an agent in a full-screen
//! app leaves it behind. While the app keeps the window on top, [`Spaces::apply`] adds
//! `CanJoinAllSpaces` and `FullScreenAuxiliary` to its collection behaviour, and takes them off
//! again when it does not (putting back `FullScreenPrimary`, so the green button and F11 make it
//! full-screen again). All in safe Rust: the window is found among the app's windows by its
//! content view, the one winit's handle names.
//!
//! An auxiliary window cannot itself go full-screen, so the flags are also left off while the
//! window is (or is about to be) full-screen: see [`joins_all_spaces`]. The app holds a
//! `Fullscreen(true)` back while they are on ([`Spaces::holds_fullscreen_back`]) and sends it
//! once [`Spaces::apply`] took them off.
//!
//! Elsewhere a no-op: Windows has no Spaces, and on Linux "on all desktops" is the window
//! manager's choice.

/// Whether the window should be on every Space and beside full-screen apps: while it is kept
/// on top (pinned, or the HUD), except while it is full-screen itself or about to be, which an
/// auxiliary window cannot be.
pub fn joins_all_spaces(on_top: bool, fullscreen: bool) -> bool {
    on_top && !fullscreen
}

/// Whether a window kept on top (pinned, or the HUD: `on_top`) must be raised to the top level
/// again: it read as full-screen last time (`was_fullscreen`) and no longer does. winit puts a
/// macOS window at the normal level on its way into and out of native full-screen and does not
/// put the level back, so the app sends it again (macOS only, where the app calls this).
pub fn relevel_after_fullscreen(was_fullscreen: bool, fullscreen: bool, on_top: bool) -> bool {
    on_top && was_fullscreen && !fullscreen
}

/// Tracks what was last applied, so AppKit is asked only on changes.
#[derive(Debug, Default)]
pub struct Spaces {
    applied: Option<bool>,
}

impl Spaces {
    /// Puts the window on every Space or back on its own, as [`joins_all_spaces`] decides for a
    /// window kept `on_top` that is (or is about to be) `fullscreen`.
    pub fn apply(&mut self, frame: &eframe::Frame, on_top: bool, fullscreen: bool) {
        let on = joins_all_spaces(on_top, fullscreen);
        if self.applied != Some(on) && imp::set(frame, on) {
            self.applied = Some(on);
        }
    }

    /// True while the window carries the flags that keep it out of native full-screen (macOS
    /// only): a `Fullscreen(true)` must wait for [`Self::apply`] to take them off.
    pub fn holds_fullscreen_back(&self) -> bool {
        cfg!(target_os = "macos") && self.applied == Some(true)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use objc2::MainThreadMarker;
    use objc2_app_kit_03::{NSApplication, NSWindowCollectionBehavior};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// Sets the collection behaviour of the frame's window; false if it was not found.
    pub fn set(frame: &eframe::Frame, on: bool) -> bool {
        // AppKit may only be used on the main thread, where eframe runs `logic`.
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Ok(handle) = frame.window_handle() else {
            return false;
        };
        let RawWindowHandle::AppKit(h) = handle.as_raw() else {
            return false;
        };
        // Compared as addresses only: nothing is read through winit's pointer.
        let view = h.ns_view.as_ptr().cast_const();
        let windows = NSApplication::sharedApplication(mtm).windows().to_vec();
        let Some(window) = windows.iter().find(|w| {
            w.contentView()
                .is_some_and(|v| std::ptr::eq(std::ptr::from_ref(&*v).cast(), view))
        }) else {
            return false;
        };
        window.setCollectionBehavior(behaviour(window.collectionBehavior(), on));
        true
    }

    /// `current` with the window on every Space and allowed beside full-screen windows (`on`), or
    /// without those and able to go full-screen itself again (`FullScreenPrimary`, which pinning
    /// took away, unless it says `FullScreenNone`). AppKit allows at most one of each group:
    /// `CanJoinAllSpaces` or `MoveToActiveSpace`, and one of `FullScreenPrimary`,
    /// `FullScreenAuxiliary` or `FullScreenNone`.
    pub(super) fn behaviour(
        current: NSWindowCollectionBehavior,
        on: bool,
    ) -> NSWindowCollectionBehavior {
        type B = NSWindowCollectionBehavior;
        let ours = B::CanJoinAllSpaces | B::FullScreenAuxiliary;
        if on {
            (current - (B::MoveToActiveSpace | B::FullScreenPrimary | B::FullScreenNone)) | ours
        } else {
            let off = current - ours;
            if off.intersects(B::FullScreenNone) {
                off
            } else {
                off | B::FullScreenPrimary
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        type B = NSWindowCollectionBehavior;

        #[test]
        fn on_top_joins_every_space_and_full_screen_apps() {
            let on = behaviour(B::Default, true);
            assert_eq!(on, B::CanJoinAllSpaces | B::FullScreenAuxiliary);
            // Conflicting flags give way; unrelated ones stay.
            let mixed = B::MoveToActiveSpace | B::FullScreenPrimary | B::IgnoresCycle;
            assert_eq!(
                behaviour(mixed, true),
                B::CanJoinAllSpaces | B::FullScreenAuxiliary | B::IgnoresCycle
            );
            // Unpinning takes back what pinning added and makes the window able to go
            // full-screen again; a window that must never be full-screen stays so.
            assert_eq!(
                behaviour(on | B::IgnoresCycle, false),
                B::IgnoresCycle | B::FullScreenPrimary
            );
            assert_eq!(behaviour(B::Default, false), B::FullScreenPrimary);
            assert_eq!(behaviour(B::FullScreenNone, false), B::FullScreenNone);
            // A pinned window that goes full-screen sheds the auxiliary flag first.
            assert!(!behaviour(on, false).contains(B::FullScreenAuxiliary));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_screen_wins_over_every_space() {
        assert!(joins_all_spaces(true, false));
        // Pinned or the HUD, but full-screen (or about to be): an auxiliary window could not go
        // full-screen, so the flags stay off.
        assert!(!joins_all_spaces(true, true));
        assert!(!joins_all_spaces(false, false));
        assert!(!joins_all_spaces(false, true));
        // Nothing applied yet: nothing to hold back.
        assert!(!Spaces::default().holds_fullscreen_back());
        let joined = Spaces {
            applied: Some(true),
        };
        assert_eq!(joined.holds_fullscreen_back(), cfg!(target_os = "macos"));
        let apart = Spaces {
            applied: Some(false),
        };
        assert!(!apart.holds_fullscreen_back());
    }

    #[test]
    fn leaving_full_screen_on_top_raises_the_window_again() {
        // Pinned or the HUD, out of full-screen: raised again.
        assert!(relevel_after_fullscreen(true, false, true));
        // Not kept on top: the normal level is right.
        assert!(!relevel_after_fullscreen(true, false, false));
        // Entering or staying in full-screen, or never in it: nothing to do (and nothing at
        // idle).
        assert!(!relevel_after_fullscreen(false, true, true));
        assert!(!relevel_after_fullscreen(true, true, true));
        assert!(!relevel_after_fullscreen(false, false, true));
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn set(_frame: &eframe::Frame, _on: bool) -> bool {
        true
    }
}
