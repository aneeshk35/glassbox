//! macOS: a pinned window or HUD on every Space, and beside full-screen apps.
//!
//! winit's `AlwaysOnTop` only raises the window level (`NSFloatingWindowLevel`); the window still
//! belongs to the Space it opened on, so switching desktops or watching an agent in a full-screen
//! app leaves it behind. While the app keeps the window on top, [`Spaces::apply`] adds
//! `CanJoinAllSpaces` and `FullScreenAuxiliary` to its collection behaviour, and takes them off
//! again when it does not. All in safe Rust: the window is found among the app's windows by its
//! content view, the one winit's handle names.
//!
//! Elsewhere a no-op: Windows has no Spaces, and on Linux "on all desktops" is the window
//! manager's choice.

/// Tracks what was last applied, so AppKit is asked only on changes.
#[derive(Debug, Default)]
pub struct Spaces {
    applied: Option<bool>,
}

impl Spaces {
    /// Puts the window on every Space (`on_top`) or back on its own.
    pub fn apply(&mut self, frame: &eframe::Frame, on_top: bool) {
        if self.applied != Some(on_top) && imp::set(frame, on_top) {
            self.applied = Some(on_top);
        }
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
    /// without those. AppKit allows at most one of each group: `CanJoinAllSpaces` or
    /// `MoveToActiveSpace`, and one of `FullScreenPrimary`, `FullScreenAuxiliary` or
    /// `FullScreenNone`.
    pub(super) fn behaviour(
        current: NSWindowCollectionBehavior,
        on: bool,
    ) -> NSWindowCollectionBehavior {
        type B = NSWindowCollectionBehavior;
        let ours = B::CanJoinAllSpaces | B::FullScreenAuxiliary;
        if on {
            (current - (B::MoveToActiveSpace | B::FullScreenPrimary | B::FullScreenNone)) | ours
        } else {
            current - ours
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
            // Unpinning takes back only what pinning added.
            assert_eq!(behaviour(on | B::IgnoresCycle, false), B::IgnoresCycle);
            assert_eq!(behaviour(B::Default, false), B::Default);
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn set(_frame: &eframe::Frame, _on: bool) -> bool {
        true
    }
}
