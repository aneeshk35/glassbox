//! Panels in windows of their own: one of the main view's panels (Activity, Code, Scene,
//! Research, Terminal, Files) popped out beside the main window.
//!
//! - **Like a chat's pop-out.** Each window is an immediate egui viewport
//!   ([`egui::Context::show_viewport_immediate`], as [`crate::popout`]) with a stable
//!   [`ViewportId`] per panel ([`viewport_id`]) and a [`ViewportBuilder`] that never changes
//!   while the window is open, so it is never re-created or resized behind the user's back. Where
//!   the platform has no native windows (and in tests) egui shows it as a window inside the main
//!   one.
//! - **The main view's panel.** The window draws the panel from the main view's own state
//!   ([`crate::view::ViewCx::only`]): it follows the main window's chat, its selection and its
//!   replay. The main window lays the panel out no more ([`glassbox_core::layout::dock`]), so it
//!   is drawn in one place per frame. The selection's inspector goes with the feed.
//! - **Docking back.** Closing the window, its title row's "Dock back in" or its menu docks the
//!   panel back where it was before it popped out (or onto an edge).
//! - **Kept.** Which panels are popped out is the main view's [`Prefs::popped`], from
//!   `state.json` (`panels.<name>.dock = "popped_out"`, with where it docks back to); where each
//!   window was is `panels.<name>.window`. Both come back with `[layout] restore_last`.
//! - **The Scene.** There is one 3D scene and one renderer. It draws into an offscreen texture
//!   registered with eframe's one wgpu renderer, which paints every window; the Scene popped out
//!   is the same [`glassbox_viewport::Viewport`] drawn into another window, never a second
//!   scene or a second set of GPU buffers. In Zen mode (no scene) its window says so.
//! - **Frames.** A window is drawn inside the main window's frame (eframe repaints its parent
//!   for it) on the app's one clock: it only states what it wants, like the panels in the main
//!   window, so an idle app with panels popped out draws nothing.

use egui::{
    CornerRadius, Pos2, Rect, Sense, Vec2, ViewportBuilder, ViewportClass, ViewportId, vec2,
};
use glassbox_core::layout::PanelId;
use glassbox_core::layout::dock::{PanelSet, Prefs};

use crate::dock_ui::panel_key;
use crate::motion::FrameCtx;
use crate::theme;
use crate::view::{ViewCx, ViewOut, ViewState, view_ui};

/// A panel window's size the first time it pops out.
pub const DEFAULT_SIZE: Vec2 = vec2(640.0, 560.0);
/// The smallest a panel window can be made.
pub const MIN_SIZE: Vec2 = vec2(240.0, 160.0);

/// The viewport of `panel`'s window (stable across frames and runs).
pub fn viewport_id(panel: PanelId) -> ViewportId {
    ViewportId::from_hash_of(("gb_panel_popout", panel_key(panel)))
}

/// The OS title of `panel`'s window.
pub fn window_title(panel: PanelId) -> String {
    format!("{} \u{2014} GlassBox", panel.title())
}

/// One panel's window.
pub struct PanelWindow {
    pub panel: PanelId,
    pub id: ViewportId,
    /// The window as built (the same every frame).
    builder: ViewportBuilder,
}

impl PanelWindow {
    /// The window's builder.
    pub fn builder(&self) -> ViewportBuilder {
        self.builder.clone()
    }
}

/// The panels' windows open.
#[derive(Default)]
pub struct PanelWindows {
    /// In [`PanelId::ALL`] order.
    pub list: Vec<PanelWindow>,
}

impl PanelWindows {
    /// The panels in `prefs.popped` that have no window yet.
    pub fn to_open(&self, prefs: &Prefs) -> PanelSet {
        let mut s = PanelSet::EMPTY;
        for p in PanelId::ALL {
            if prefs.is_popped(p) && !self.contains(p) {
                s.insert(p);
            }
        }
        s
    }

    /// Gives exactly the panels in `prefs.popped` a window: one opens at `place(p)` (its outer
    /// position, `None`: where the platform puts it, and its inner size; `None`: the default),
    /// those of panels docked again close. Returns whether a window opened or closed.
    pub fn sync(
        &mut self,
        prefs: &Prefs,
        mut place: impl FnMut(PanelId) -> Option<(Option<Pos2>, Vec2)>,
    ) -> bool {
        let before = self.list.len();
        self.list.retain(|w| prefs.is_popped(w.panel));
        let mut changed = before != self.list.len();
        for p in PanelId::ALL {
            if !prefs.is_popped(p) || self.contains(p) {
                continue;
            }
            let (pos, size) = place(p).unwrap_or((None, DEFAULT_SIZE));
            let mut builder = ViewportBuilder::default()
                .with_title(window_title(p))
                .with_app_id("glassbox")
                .with_inner_size(size.max(MIN_SIZE))
                .with_min_inner_size(MIN_SIZE);
            if let Some(pos) = pos {
                builder = builder.with_position(pos);
            }
            self.list.push(PanelWindow {
                panel: p,
                id: viewport_id(p),
                builder,
            });
            changed = true;
        }
        let order = |w: &PanelWindow| PanelId::ALL.iter().position(|p| *p == w.panel);
        self.list.sort_by_key(order);
        changed
    }

    pub fn contains(&self, p: PanelId) -> bool {
        self.list.iter().any(|w| w.panel == p)
    }
}

/// What a panel's window did this frame.
pub struct PanelWindowOut {
    /// Its view's requests and the like.
    pub view: ViewOut,
    /// The user closed the window (it docks back).
    pub close: bool,
    /// Where the panel was drawn, and on which layer (for the main window's key routing when
    /// it is embedded there).
    pub spot: (Rect, egui::LayerId),
}

/// Draws `panel` from the main `view` into its window's `ui` (the viewport's, or the embedded
/// window's): the window's background, then the panel filling it.
pub fn panel_window_ui(
    ui: &mut egui::Ui,
    class: ViewportClass,
    panel: PanelId,
    view: &mut ViewState,
    cx: ViewCx<'_>,
    fx: &mut FrameCtx,
) -> PanelWindowOut {
    let embedded = class == ViewportClass::EmbeddedWindow;
    let close = !embedded && ui.ctx().input(|i| i.viewport().close_requested());
    let rect = if embedded {
        // The embedded window takes its full size (its content does not shrink it).
        let r = Rect::from_min_size(ui.max_rect().min, ui.max_rect().size().max(vec2(1.0, 1.0)));
        ui.allocate_rect(r, Sense::hover());
        r
    } else {
        ui.max_rect()
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, theme::BG);
    let body = rect.shrink(cx.margin);
    let cx = ViewCx {
        only: Some(panel),
        ..cx
    };
    let view = view_ui(ui, body, view, cx, fx);
    PanelWindowOut {
        view,
        close,
        spot: (body, ui.layer_id()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn popped(panels: &[PanelId]) -> Prefs {
        Prefs {
            popped: PanelSet::of(panels),
            ..Prefs::default()
        }
    }

    /// The windows follow the popped-out panels: each opens once, where it was (else at the
    /// default size), and closes when its panel docks again; a builder never changes while open.
    #[test]
    fn windows_follow_the_popped_panels() {
        let mut w = PanelWindows::default();
        assert!(!w.sync(&Prefs::default(), |_| None), "nothing popped out");
        let prefs = popped(&[PanelId::Research, PanelId::Code]);
        assert_eq!(
            w.to_open(&prefs),
            PanelSet::of(&[PanelId::Research, PanelId::Code])
        );
        let at = Pos2::new(40.0, 50.0);
        assert!(w.sync(&prefs, |p| {
            (p == PanelId::Code).then_some((Some(at), vec2(500.0, 400.0)))
        }));
        let panels: Vec<PanelId> = w.list.iter().map(|w| w.panel).collect();
        assert_eq!(panels, [PanelId::Code, PanelId::Research], "in panel order");
        let code = w.list[0].builder();
        assert_eq!(code.position, Some(at));
        assert_eq!(code.inner_size, Some(vec2(500.0, 400.0)));
        assert_eq!(code.title.as_deref(), Some("Code \u{2014} GlassBox"));
        assert_eq!(w.list[1].builder().inner_size, Some(DEFAULT_SIZE));
        assert_eq!(w.list[1].builder().position, None);
        assert_eq!(w.list[0].id, viewport_id(PanelId::Code));
        assert_ne!(w.list[0].id, w.list[1].id);
        assert_eq!(w.to_open(&prefs), PanelSet::EMPTY);
        // The same panels: nothing changes (the builder neither).
        assert!(!w.sync(&prefs, |_| panic!("placed only when it opens")));
        assert_eq!(w.list[0].builder(), code);
        // Research docks back: its window closes, the code panel's stays as it was.
        assert!(w.sync(&popped(&[PanelId::Code]), |_| None));
        assert!(!w.contains(PanelId::Research) && w.contains(PanelId::Code));
        assert_eq!(w.list[0].builder(), code);
        // A tiny remembered size opens at the smallest size.
        assert!(w.sync(&popped(&[PanelId::Code, PanelId::Viewport]), |_| {
            Some((None, vec2(10.0, 10.0)))
        }));
        let scene = w
            .list
            .iter()
            .find(|w| w.panel == PanelId::Viewport)
            .expect("scene");
        assert_eq!(scene.builder().inner_size, Some(MIN_SIZE));
        // All docked back (a reset layout): every window closes.
        assert!(w.sync(&Prefs::default(), |_| None));
        assert!(w.list.is_empty());
    }
}
