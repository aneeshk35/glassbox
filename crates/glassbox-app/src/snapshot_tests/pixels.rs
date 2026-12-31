//! Checks on what the main window shows that hold on any machine, so they need no stored
//! images (rasterizers differ, and a baseline made on one machine fails on another):
//!
//! - the accessibility tree (what AccessKit hands a screen reader) names the main window's
//!   controls, inside the window and not on top of each other, at several window shapes, and
//!   every panel is reachable by its tab or its panel menu;
//! - a render of the populated app is not blank, its 3D view has drawn something, the light
//!   theme renders brighter than the dark one, and once the app is idle a further frame draws
//!   the very same pixels (an idle app draws nothing new, so a change would be a frame it
//!   should have asked for, or nondeterministic drawing).

use super::*;
use egui::{Rect, Role};

/// Every panel's name: each must be reachable by its tab or by its panel menu.
const PANELS: &[&str] = &["Scene", "Activity", "Code", "Terminal", "Files", "Research"];

/// The window shapes the accessibility checks run at.
const A11Y_SHAPES: &[&str] = &[
    "desktop_1440x900",
    "small_800x500",
    "square_900x900",
    "min_window_360x260",
];

/// The rect of the first node `nodes` finds, or a failure naming `what`.
fn rect_of<'a>(mut nodes: impl Iterator<Item = egui_kittest::Node<'a>>, what: &str) -> Rect {
    nodes
        .next()
        .unwrap_or_else(|| panic!("no accessible node for {what}"))
        .rect()
}

/// `r` lies inside `window` (half a point of rounding allowed).
fn assert_inside(window: Rect, r: Rect, what: &str) {
    assert!(
        window.expand(0.5).contains_rect(r),
        "{what} at {r:?} is outside the window {window:?}"
    );
}

/// No two of `rects` overlap (touching edges are fine).
fn assert_apart(rects: &[(String, Rect)], shape: &str) {
    for (i, (a, ra)) in rects.iter().enumerate() {
        for (b, rb) in &rects[i + 1..] {
            let both = ra.intersect(*rb);
            assert!(
                both.width() <= 0.5 || both.height() <= 0.5,
                "{shape}: {a:?} at {ra:?} overlaps {b:?} at {rb:?}"
            );
        }
    }
}

/// The accessible names of the main window's controls are there at every shape, on screen and
/// apart. Needs no GPU: the tree comes from the frame's logic, not from rendering.
#[test]
fn main_window_controls_are_named_on_screen_and_apart() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::All, 1);
    for name in A11Y_SHAPES {
        let s = shape(name);
        resize(&mut h, s);
        let window = Rect::from_min_size(egui::Pos2::ZERO, vec2(s.w, s.h) / s.ppp);

        // The toolbar: the state pill and everything on its row, apart and inside the window.
        let pill = rect_of(
            h.query_all_by_label_contains("Claude state"),
            "the state pill",
        );
        assert_inside(window, pill, "the state pill");
        let toolbar: Vec<(String, Rect)> = h
            .query_all_by(|n| matches!(n.role(), Role::Button | Role::ComboBox))
            .filter_map(|n| {
                let r = n.rect();
                let label = n.accesskit_node().label()?;
                (r.center().y >= pill.min.y && r.center().y <= pill.max.y).then_some((label, r))
            })
            .collect();
        for (label, r) in &toolbar {
            assert_inside(window, *r, &format!("{name}: toolbar {label:?}"));
        }
        assert_apart(&toolbar, name);
        assert!(
            toolbar.iter().any(|(l, _)| l == "More" || l == "Menu"),
            "{name}: the toolbar has its menu ({toolbar:?})"
        );
        assert!(
            !toolbar.iter().any(|(l, _)| l.starts_with("Session shown")),
            "{name}: the strip picks the chat, not the toolbar too ({toolbar:?})"
        );
        for label in ["Overview", "Add a chat"] {
            let r = rect_of(h.query_all_by_role_and_label(Role::Button, label), label);
            assert_inside(window, r, &format!("{name}: {label:?}"));
        }

        // Every panel is reachable, by a tab or its own panel menu, on screen.
        let mut menus = Vec::new();
        for panel in PANELS {
            let menu = format!("{panel} panel menu");
            let tab = h
                .query_by_role_and_label(Role::Tab, panel)
                .map(|n| n.rect());
            let own = h.query_by_label(&menu).map(|n| n.rect());
            let r = tab
                .or(own)
                .unwrap_or_else(|| panic!("{name}: the {panel} panel has no tab or menu"));
            assert_inside(
                window,
                r,
                &format!("{name}: the {panel} panel's tab or menu"),
            );
            if let Some(r) = own {
                menus.push((menu, r));
            }
        }
        assert!(!menus.is_empty(), "{name}: no panel is shown");
        assert_apart(&menus, name);
    }
}

/// Distinct colours in the RGBA pixels `raw` (`w` pixels wide) inside `r` (physical pixels),
/// the mean luminance (0..1), and the share of pixels unlike the commonest colour.
fn region_stats(raw: &[u8], w: u32, r: Rect) -> (usize, f64, f64) {
    let mut counts = std::collections::HashMap::<[u8; 4], usize>::new();
    let mut lum = 0.0;
    let (x0, y0) = (r.min.x.max(0.0) as u32, r.min.y.max(0.0) as u32);
    let (x1, y1) = (r.max.x as u32, r.max.y as u32);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * w + x) * 4) as usize;
            let p = [raw[i], raw[i + 1], raw[i + 2], raw[i + 3]];
            *counts.entry(p).or_default() += 1;
            lum += (0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]))
                / 255.0;
        }
    }
    let n = counts.values().sum::<usize>().max(1);
    let mode = counts.values().copied().max().unwrap_or(0);
    (counts.len(), lum / n as f64, 1.0 - mode as f64 / n as f64)
}

/// The smallest box `(x0, y0)..=(x1, y1)` holding every pixel that differs between `a` and `b`
/// (RGBA, `w` pixels wide), or `None` when they are the same.
fn changed_box(a: &[u8], b: &[u8], w: u32) -> Option<(u32, u32, u32, u32)> {
    assert_eq!(a.len(), b.len(), "the two renders differ in size");
    let mut found: Option<(u32, u32, u32, u32)> = None;
    for (i, (pa, pb)) in a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .enumerate()
    {
        if pa != pb {
            let (x, y) = (i as u32 % w, i as u32 / w);
            found = Some(found.map_or((x, y, x, y), |(x0, y0, x1, y1)| {
                (x0.min(x), y0.min(y), x1.max(x), y1.max(y))
            }));
        }
    }
    found
}

/// The populated main window renders a picture: not blank, a drawn 3D view, the light theme
/// brighter than the dark, and the same pixels from a further frame once the app is idle.
#[test]
fn main_window_pixels_hold_on_any_machine() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let s = shape("desktop_1440x900");
    let mut h = make_harness(s.w, s.h, s.ppp, data.path());
    play_demo(&mut h, Scenario::City, 2);
    // Past every animation (arrivals, afterglow, fades), then hold the clock there.
    h.state_mut().test_skip_time(Duration::from_secs(600));
    h.state_mut().test_freeze_time(true);
    for _ in 0..10 {
        h.step();
    }
    assert!(
        h.state().test_ingest_idle() && h.state().test_pending_frame().is_none(),
        "the app is idle: {:?}",
        h.state().test_pending_frame()
    );
    let window = Rect::from_min_size(egui::Pos2::ZERO, vec2(s.w, s.h));

    let dark = save(&mut h, "pixels_dark_desktop_1440x900");
    h.step();
    let again = save(&mut h, "pixels_dark_again_desktop_1440x900");
    if let Some(changed) = changed_box(&dark, &again, s.w as u32) {
        panic!(
            "an idle frame drew different pixels in {changed:?} (ingest idle: {}, frame now \
             wanted: {:?})",
            h.state().test_ingest_idle(),
            h.state().test_pending_frame()
        );
    }

    // The 3D view: under the Scene panel's header, above the timeline.
    let menu = h.get_by_label("Scene panel menu").rect();
    let timeline = h.get_by_label("Timeline").rect();
    let view = Rect::from_min_max(
        egui::pos2(menu.min.x + 4.0, menu.max.y + 4.0),
        egui::pos2(menu.max.x - 4.0, timeline.min.y - 24.0),
    );
    assert!(view.height() > 100.0, "the 3D view has room: {view:?}");
    let view = Rect::from_min_max(view.min * s.ppp, view.max * s.ppp);
    let (colors, view_dark, varied) = region_stats(&dark, s.w as u32, view);
    assert!(
        colors >= 64 && varied >= 0.01,
        "the 3D view is not flat: {colors} colours, {:.1}% unlike the commonest",
        varied * 100.0
    );
    let (_, whole_dark, _) = region_stats(&dark, s.w as u32, window);

    h.input_mut().system_theme = Some(egui::Theme::Light);
    for _ in 0..3 {
        h.step();
    }
    let light = save(&mut h, "pixels_light_desktop_1440x900");
    let (_, whole_light, _) = region_stats(&light, s.w as u32, window);
    let (_, view_light, _) = region_stats(&light, s.w as u32, view);
    // Back to dark before the palette (global) can reach another test.
    h.input_mut().system_theme = Some(egui::Theme::Dark);
    h.step();
    assert!(
        whole_light > whole_dark + 0.3 && view_light > view_dark + 0.2,
        "light renders brighter: window {whole_light:.2} vs {whole_dark:.2}, \
         3D view {view_light:.2} vs {view_dark:.2}"
    );
}
