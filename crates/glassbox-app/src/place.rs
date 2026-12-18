//! Window geometry in `state.json`: where the main window and the pop-outs were, and putting
//! them back on start (only with `layout.restore_last`).
//!
//! - **Remembering.** Each frame the main window's geometry is read from egui's viewport info and
//!   compared with the last one noted (no allocation; the state is written debounced by
//!   [`crate::ui_state::StateStore`], never per frame). A maximized window keeps the geometry it
//!   had before, to come back to; a minimized or fullscreen one is not noted. Pop-outs note
//!   where they are (and whether pinned) the same way, kept per chat for when it pops out again
//!   (`windows.remembered`); the ones open (`windows.popouts`) are reopened on the next start.
//!   A panel's window notes where it is in its panel's entry (`panels.<name>.window`), and it
//!   reopens there with the layout ([`crate::panel_popout`]).
//! - **Restoring.** `main.rs` creates the window at the saved size and position; on the first
//!   frame, once the monitors are known, [`restore_commands`] moves it onto a monitor that is
//!   still there ([`glassbox_core::winplace::clamp`], egui-winit's rules) and maximizes it after
//!   positioning, as egui-winit does. The pop-outs open at exit reopen as their chats are
//!   listed, during [`REOPEN_WITHIN`] after start (a chat that never shows up again is
//!   dropped), where they were and pinned as they were.
//!
//! Positions are in physical pixels; the main window's size in points without the UI zoom (so a
//! zoomed UI does not change the window), a pop-out's in the UI's points.

use std::time::{Duration, Instant};

use egui::{Pos2, ViewportCommand, ViewportInfo, pos2, vec2};
use glassbox_core::winplace::{self, PxRect};

use crate::ui_state::{MainWindow, PopoutWindow};

/// The main window as `info` reports it at `ppp` pixels per point (the UI zoom included), given
/// the last geometry noted (`prev`): `None` when the platform does not say, or the window is
/// minimized or fullscreen. A maximized window keeps `prev`'s position and size.
pub fn capture(info: &ViewportInfo, ppp: f32, prev: Option<&MainWindow>) -> Option<MainWindow> {
    if info.minimized == Some(true) || info.fullscreen == Some(true) {
        return None;
    }
    let native = info
        .native_pixels_per_point
        .filter(|n| n.is_finite() && *n > 0.0)?;
    let (outer, inner) = (info.outer_rect?, info.inner_rect?);
    if info.maximized == Some(true)
        && let Some(prev) = prev
    {
        return Some(MainWindow {
            maximized: true,
            ..prev.clone()
        });
    }
    let pos = outer.min * ppp;
    if !(pos.x.is_finite() && pos.y.is_finite()) {
        return None;
    }
    let size = inner.size() * (ppp / native);
    // Whole pixels; a position beyond i32 is no position.
    #[allow(clippy::cast_possible_truncation)]
    let pos_px = [pos.x.round() as i32, pos.y.round() as i32];
    Some(MainWindow {
        pos_px,
        size_pt: [size.x.round(), size.y.round()],
        scale: native,
        maximized: info.maximized == Some(true),
    })
}

/// The monitors' work areas as [`PxRect`]s.
#[cfg_attr(test, allow(dead_code, reason = "tests never ask the platform"))]
pub fn px_rects(monitors: &[egui::Rect]) -> Vec<PxRect> {
    monitors
        .iter()
        .map(|m| PxRect {
            x: m.min.x,
            y: m.min.y,
            w: m.width(),
            h: m.height(),
        })
        .collect()
}

/// The commands that put the main window back where `saved` says, on one of `monitors` (`None`:
/// unknown), in a UI at `ppp` pixels per point (the zoom included) whose zoom is `zoom`: its
/// position (moved onto a monitor), its size, then maximized.
pub fn restore_commands(
    saved: &MainWindow,
    ppp: f32,
    zoom: f32,
    monitors: Option<&[PxRect]>,
) -> Vec<ViewportCommand> {
    #[allow(clippy::cast_precision_loss)]
    let pos = [saved.pos_px[0] as f32, saved.pos_px[1] as f32];
    let place = winplace::clamp(pos, saved.size_pt, saved.scale, monitors);
    let mut out = Vec::new();
    if let Some([x, y]) = place.pos_px
        && ppp > 0.0
    {
        out.push(ViewportCommand::OuterPosition(pos2(x, y) / ppp));
    }
    let zoom = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    out.push(ViewportCommand::InnerSize(
        vec2(place.size_pt[0], place.size_pt[1]) / zoom,
    ));
    if saved.maximized {
        out.push(ViewportCommand::Maximized(true));
    }
    out
}

/// Where a pop-out remembered as `saved` opens (its outer position in the UI's points at `ppp`
/// pixels per point, and its size), kept on one of `monitors`.
pub fn popout_place(
    saved: &PopoutWindow,
    ppp: f32,
    monitors: Option<&[PxRect]>,
) -> (Option<Pos2>, egui::Vec2) {
    window_place(saved.pos_px, saved.size_pt, ppp, monitors)
}

/// Where a window last at `pos_px` (outer, physical pixels) with an inner size of `size_pt`
/// opens: its outer position in the UI's points at `ppp` pixels per point, and its size, kept on
/// one of `monitors` (a chat's pop-out, or a panel's window).
pub fn window_place(
    pos_px: [i32; 2],
    size_pt: [f32; 2],
    ppp: f32,
    monitors: Option<&[PxRect]>,
) -> (Option<Pos2>, egui::Vec2) {
    let ppp = if ppp.is_finite() && ppp > 0.0 {
        ppp
    } else {
        1.0
    };
    #[allow(clippy::cast_precision_loss)]
    let pos = [pos_px[0] as f32, pos_px[1] as f32];
    let place = winplace::clamp(pos, size_pt, ppp, monitors);
    (
        place.pos_px.map(|[x, y]| pos2(x, y) / ppp),
        vec2(place.size_pt[0], place.size_pt[1]),
    )
}

/// A pop-out's outer position (physical pixels) and inner size (points) from its viewport info
/// at `ppp` pixels per point; `None` when the platform does not say, or it is minimized or
/// fullscreen.
pub fn popout_geometry(info: &ViewportInfo, ppp: f32) -> Option<([i32; 2], [f32; 2])> {
    if info.minimized == Some(true) || info.fullscreen == Some(true) {
        return None;
    }
    let (outer, inner) = (info.outer_rect?, info.inner_rect?);
    let pos = outer.min * ppp;
    if !(pos.x.is_finite() && pos.y.is_finite()) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let pos_px = [pos.x.round() as i32, pos.y.round() as i32];
    Some((pos_px, [inner.width().round(), inner.height().round()]))
}

/// How long after start a pop-out open at the last exit waits for its chat to be listed.
pub const REOPEN_WITHIN: Duration = Duration::from_secs(15);

/// What the app keeps about window placement between frames.
#[derive(Default)]
pub struct Placer {
    /// The main window's saved geometry, put back on the first frame.
    pub pending: Option<MainWindow>,
    /// The pop-outs open at the last exit, still to reopen.
    pub reopen: Vec<PopoutWindow>,
    /// Until when they wait for their chats (set on the first frame).
    pub reopen_until: Option<Instant>,
    /// Test hook: the monitors (tests never ask the platform).
    #[cfg(test)]
    pub test_monitors: Option<Vec<PxRect>>,
}

impl Placer {
    /// Puts the main window back as `pending` says on the first frame, and reopens the pop-outs
    /// in `reopen`.
    pub fn new(pending: Option<MainWindow>, reopen: Vec<PopoutWindow>) -> Placer {
        Placer {
            pending,
            reopen,
            reopen_until: None,
            #[cfg(test)]
            test_monitors: None,
        }
    }

    /// The pop-outs to reopen now at `now`: those whose chat `listed` says is listed (taken out
    /// of [`Placer::reopen`]); after [`REOPEN_WITHIN`] the rest are dropped.
    pub fn take_reopen(
        &mut self,
        now: Instant,
        listed: impl Fn(&str) -> bool,
    ) -> Vec<PopoutWindow> {
        let until = *self.reopen_until.get_or_insert(now + REOPEN_WITHIN);
        if now >= until {
            self.reopen.clear();
            return Vec::new();
        }
        let (ready, rest) = std::mem::take(&mut self.reopen)
            .into_iter()
            .partition(|w| listed(&w.chat));
        self.reopen = rest;
        ready
    }

    /// The monitors' work areas now (asked of the platform each time: only on start and when a
    /// pop-out opens, never per frame).
    pub fn monitors(&self) -> Option<Vec<PxRect>> {
        #[cfg(test)]
        return self.test_monitors.clone();
        #[cfg(not(test))]
        crate::window_alpha::monitors().map(|m| px_rects(&m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Rect;

    fn info(outer: Rect, inner: Rect, native: f32) -> ViewportInfo {
        ViewportInfo {
            outer_rect: Some(outer),
            inner_rect: Some(inner),
            native_pixels_per_point: Some(native),
            maximized: Some(false),
            minimized: Some(false),
            fullscreen: Some(false),
            ..ViewportInfo::default()
        }
    }

    #[test]
    fn the_main_window_is_noted_in_pixels_and_unzoomed_points() {
        // At 1.25 native scale and a 1.2 UI zoom (1.5 pixels per point in all).
        let outer = Rect::from_min_size(pos2(80.0, 40.0), vec2(1000.0, 600.0));
        let inner = Rect::from_min_size(pos2(80.0, 60.0), vec2(1000.0, 580.0));
        let w = capture(&info(outer, inner, 1.25), 1.5, None).expect("geometry");
        assert_eq!(w.pos_px, [120, 60]);
        assert_eq!(w.size_pt, [1200.0, 696.0]);
        assert_eq!(w.scale, 1.25);
        assert!(!w.maximized);
        // Maximized: the geometry before, to come back to.
        let mut max = info(outer, inner, 1.25);
        max.maximized = Some(true);
        let m = capture(&max, 1.5, Some(&w)).expect("maximized");
        assert!(m.maximized);
        assert_eq!((m.pos_px, m.size_pt), (w.pos_px, w.size_pt));
        // Minimized, or unknown: nothing noted.
        let mut min = info(outer, inner, 1.25);
        min.minimized = Some(true);
        assert_eq!(capture(&min, 1.5, Some(&w)), None);
        assert_eq!(capture(&ViewportInfo::default(), 1.0, None), None);
    }

    #[test]
    fn restoring_moves_onto_a_monitor_then_maximizes() {
        let saved = MainWindow {
            pos_px: [3000, 100],
            size_pt: [1280.0, 760.0],
            scale: 1.0,
            maximized: true,
        };
        let primary = [PxRect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1040.0,
        }];
        let cmds = restore_commands(&saved, 2.0, 2.0, Some(&primary));
        assert_eq!(cmds.len(), 3);
        let ViewportCommand::OuterPosition(p) = cmds[0] else {
            panic!("{cmds:?}")
        };
        // Moved back onto the primary monitor (its right edge), in points at 2 px/pt.
        assert_eq!(p, pos2((1920.0 - 1280.0) / 2.0, 50.0));
        assert_eq!(cmds[1], ViewportCommand::InnerSize(vec2(640.0, 380.0)));
        assert_eq!(
            cmds[2],
            ViewportCommand::Maximized(true),
            "after positioning"
        );
        // Monitors unknown: as saved.
        let cmds = restore_commands(
            &MainWindow {
                maximized: false,
                ..saved.clone()
            },
            1.0,
            1.0,
            None,
        );
        assert_eq!(cmds[0], ViewportCommand::OuterPosition(pos2(3000.0, 100.0)));
        assert_eq!(cmds.len(), 2);
    }

    /// Pop-outs reopen as their chats show up, and stop waiting after a while.
    #[test]
    fn popouts_reopen_as_their_chats_show_up() {
        let win = |chat: &str| PopoutWindow {
            chat: chat.into(),
            pos_px: [10, 10],
            size_pt: [500.0, 600.0],
            pinned: chat == "b",
        };
        let mut p = Placer::new(None, vec![win("a"), win("b"), win("c")]);
        let t0 = Instant::now();
        assert!(p.take_reopen(t0, |_| false).is_empty());
        let ready = p.take_reopen(t0 + Duration::from_secs(1), |c| c != "c");
        assert_eq!(ready, [win("a"), win("b")]);
        assert_eq!(p.reopen, [win("c")]);
        assert!(p.take_reopen(t0 + REOPEN_WITHIN, |_| true).is_empty());
        assert!(p.reopen.is_empty(), "dropped");
    }

    #[test]
    fn popouts_round_trip() {
        let outer = Rect::from_min_size(pos2(750.0, 45.0), vec2(560.0, 740.0));
        let inner = Rect::from_min_size(pos2(750.0, 65.0), vec2(560.0, 720.0));
        let (pos_px, size_pt) = popout_geometry(&info(outer, inner, 2.0), 2.0).expect("pop-out");
        assert_eq!((pos_px, size_pt), ([1500, 90], [560.0, 720.0]));
        let p = PopoutWindow {
            chat: "c1".into(),
            pos_px,
            size_pt,
            pinned: true,
        };
        let (pos, size) = popout_place(&p, 2.0, None);
        assert_eq!(pos, Some(pos2(750.0, 45.0)));
        assert_eq!(size, vec2(560.0, 720.0));
        let off = [PxRect {
            x: 0.0,
            y: 0.0,
            w: 1200.0,
            h: 900.0,
        }];
        let (pos, _) = popout_place(&p, 2.0, Some(&off));
        assert!(
            pos.is_some_and(|p| p.x * 2.0 + 1120.0 <= 1200.0 + 0.5),
            "{pos:?}"
        );
    }
}
