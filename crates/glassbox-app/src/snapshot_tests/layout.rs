//! Arranging the layout: the overview's tiles in three sizes (dragged, resized, picked from a
//! menu), the main view's panels docked, Small or joining a neighbour while empty, and the
//! windows put back where they were (PNGs for review when `GLASSBOX_UI_SNAPSHOT_DIR` is set).

use super::*;
use crate::ui_state::{Dock, MainWindow, Panel, Size, Tile};
use egui::{Pos2, ViewportCommand, pos2};
use glassbox_core::layout::PanelId;
use glassbox_core::winplace::PxRect;

/// A primary button press or release at `pos`.
fn button(pos: Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::default(),
    }
}

/// Presses at `from`, moves to `to` in a few steps and (unless `esc`, which presses Escape
/// first) releases there.
fn drag(h: &mut Harness<'static, GlassBoxApp>, from: Pos2, to: Pos2, esc: bool) {
    let primary = egui::PointerButton::Primary;
    h.event(egui::Event::PointerMoved(from));
    h.step();
    h.event(button(from, primary, true));
    h.step();
    for i in 1..=8u8 {
        h.event(egui::Event::PointerMoved(from.lerp(to, f32::from(i) / 8.0)));
        h.step();
    }
    if esc {
        h.key_press(egui::Key::Escape);
        h.step();
    }
    h.event(button(to, primary, false));
    h.step();
    h.event(egui::Event::PointerGone);
    h.step();
}

/// The rect of the tile of invented chat `i`.
fn tile(h: &Harness<'static, GlassBoxApp>, i: usize) -> egui::Rect {
    h.get_by_label(&format!("Open {}", CHATS[i].0)).rect()
}

/// The tiles kept in `state.json`, as (chat index, size).
fn saved_tiles(h: &Harness<'static, GlassBoxApp>) -> Vec<(usize, Size)> {
    h.state()
        .test_ui_state()
        .state()
        .overview
        .tiles
        .iter()
        .filter_map(|t| {
            let i = (0..CHATS.len()).find(|i| chat_id(*i) == t.chat)?;
            Some((i, t.size))
        })
        .collect()
}

/// The overview's tiles in three sizes: packed without overlaps, moved by dragging (Esc
/// cancels), resized by the corner grip and the right-click menu, kept in `state.json`; dark and
/// light; idle once done.
#[test]
fn overview_tiles_sized_dragged_and_kept() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    // None running or waiting (their glyphs animate): the overview idles.
    turn_on_chats(&mut h, 0..5, &[], &[]);
    // Sizes as kept: a Large, two Small, the rest Medium.
    let sized = [(0, Size::Large), (2, Size::Small), (3, Size::Small)];
    h.state_mut().test_update_ui_state(|s| {
        s.overview.tiles = sized
            .iter()
            .map(|(i, size)| Tile {
                chat: chat_id(*i),
                size: *size,
                unplaced: false,
            })
            .collect();
    });
    h.get_by_label(crate::strip::OVERVIEW).click();
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().test_overview());
    let rects: Vec<egui::Rect> = (0..5).map(|i| tile(&h, i)).collect();
    for (i, a) in rects.iter().enumerate() {
        for b in &rects[i + 1..] {
            assert!(!a.shrink(1.0).intersects(b.shrink(1.0)), "{a:?} {b:?}");
        }
    }
    // Large is two cells each way, Small one, Medium two wide.
    let (large, small, medium) = (rects[0], rects[2], rects[4]);
    assert!((large.height() - 2.0 * small.height()).abs() < 2.0 * tiles_gap() + 1.0);
    assert!((large.width() - medium.width()).abs() < 1.0);
    assert!((medium.width() - 2.0 * small.width()).abs() < tiles_gap() + 1.0);
    assert!((medium.height() - small.height()).abs() < 1.0);
    // The kept order goes first.
    assert!(rects[0].min.y <= rects[4].min.y);
    save(&mut h, "overview_sizes_dark_1440x900");

    // Dragging chat 4's tile onto chat 0's puts it first.
    let (from, to) = (tile(&h, 4).center(), tile(&h, 0).center());
    drag(&mut h, from, to, false);
    assert!(!h.state().test_overview_busy());
    let order = saved_tiles(&h);
    assert_eq!(order.first(), Some(&(4, Size::Medium)), "{order:?}");
    assert!(order.contains(&(0, Size::Large)), "sizes kept: {order:?}");
    settle_idle(&mut h, "after a tile drop");
    assert!(tile(&h, 4).min.y <= tile(&h, 0).min.y + 1.0);
    // Esc cancels a drag, and only that: in fullscreen it does not leave it too, nor the
    // overview.
    h.input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .fullscreen = Some(true);
    h.step();
    h.state_mut().test_clear_commands();
    let (from, to) = (tile(&h, 3).center(), tile(&h, 1).center());
    drag(&mut h, from, to, true);
    assert_eq!(saved_tiles(&h), order, "a cancelled drag changes nothing");
    let cmds = h.state().test_viewport_commands().to_vec();
    assert!(
        !cmds.contains(&ViewportCommand::Fullscreen(false)),
        "Esc was the drag's: {cmds:?}"
    );
    assert!(h.state().test_overview(), "still the overview");
    h.input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .fullscreen = Some(false);
    h.step();

    // The grip snaps a Small tile to Large.
    let small = tile(&h, 2);
    let grip = small.max - vec2(9.0, 9.0);
    let to = small.min + vec2(small.width() * 2.2, small.height() * 2.4);
    drag(&mut h, grip, to, false);
    assert!(
        saved_tiles(&h).contains(&(2, Size::Large)),
        "{:?}",
        saved_tiles(&h)
    );
    // And the menu makes it Small again.
    let c = tile(&h, 2).center();
    h.event(egui::Event::PointerMoved(c));
    h.step();
    h.event(button(c, egui::PointerButton::Secondary, true));
    h.event(button(c, egui::PointerButton::Secondary, false));
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label("Small").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(
        saved_tiles(&h).contains(&(2, Size::Small)),
        "{:?}",
        saved_tiles(&h)
    );
    h.event(egui::Event::PointerGone);
    settle_idle(&mut h, "after resizing tiles");

    // A narrow window: one column, Large two cells tall, the rest one.
    resize(&mut h, shape("side_strip_360x900"));
    assert!(tile_count(&h) >= 1);
    save(&mut h, "overview_sizes_one_column_360x900");
    resize(&mut h, shape("desktop_1440x900"));

    // The light palette.
    h.input_mut().system_theme = Some(egui::Theme::Light);
    for _ in 0..3 {
        h.step();
    }
    assert!(!crate::theme::palette().dark);
    save(&mut h, "overview_sizes_light_1440x900");
    h.input_mut().system_theme = Some(egui::Theme::Dark);
    h.step();
    assert!(crate::theme::palette().dark);
}

/// The gap between tiles.
fn tiles_gap() -> f32 {
    glassbox_core::tiles::GAP
}

/// The main view's panels: one docked to the left by dragging its header there, one Small (a
/// header bar with its live line), one Large; and panels with nothing to show joining a
/// neighbour as tabs, coming back when they get content. Idle once done.
#[test]
fn panels_docked_small_and_collapsed() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    // A chat that read a file: no command, no scene, no research.
    turn_on_chats(&mut h, 0..1, &[], &[]);
    h.state_mut().test_skip_time(Duration::from_secs(5));
    for _ in 0..4 {
        h.step();
    }
    let slot = |h: &mut Harness<'static, GlassBoxApp>, p| {
        h.state_mut().test_main_view_mut().docking.motion.slot_of(p)
    };
    // The activity and the code panel keep their places; the rest join one of them.
    let activity = slot(&mut h, PanelId::Activity).expect("activity shown");
    let code = slot(&mut h, PanelId::Code).expect("code shown");
    for p in [PanelId::Terminal, PanelId::Viewport, PanelId::Research] {
        let s = slot(&mut h, p);
        assert!(
            s == Some(activity) || s == Some(code),
            "{p:?} joins a neighbour"
        );
    }
    assert!(h.query_by_label("Terminal").is_some(), "as a tab");
    save(&mut h, "dock_empty_panels_joined_1440x900");
    settle_idle(&mut h, "with panels joined");

    // Dragging the Code panel's header to the left edge docks it there.
    let area = h
        .state_mut()
        .test_main_view_mut()
        .docking
        .area
        .expect("laid out");
    let header = area.min + vec2(code.x + code.w * 0.5 + 40.0, code.y + 12.0);
    let left = pos2(area.min.x + 16.0, area.center().y);
    drag(&mut h, header, left, false);
    let panels = h.state().test_ui_state().state().panels.clone();
    assert_eq!(
        panels.get("code").and_then(|p| p.dock.clone()),
        Some(Dock::Left(0.25)),
        "{panels:?}"
    );
    settle_idle(&mut h, "after docking a panel");
    let code = slot(&mut h, PanelId::Code).expect("code shown");
    assert!(code.x.abs() < 2.0, "docked at the left edge: {code:?}");

    // Esc cancels a panel's drag, and only that: the feed keeps its selection.
    h.state_mut().test_main_view_mut().selected = Some("toolu_0_read".into());
    for _ in 0..3 {
        h.step();
    }
    let code = slot(&mut h, PanelId::Code).expect("code shown");
    let area = h
        .state_mut()
        .test_main_view_mut()
        .docking
        .area
        .expect("laid out");
    let header = area.min + vec2(code.x + code.w * 0.5 + 40.0, code.y + 12.0);
    let right = pos2(area.max.x - 16.0, area.center().y);
    drag(&mut h, header, right, true);
    assert_eq!(
        h.state()
            .test_ui_state()
            .state()
            .panels
            .get("code")
            .and_then(|p| p.dock.clone()),
        Some(Dock::Left(0.25)),
        "a cancelled drag changes nothing"
    );
    assert_eq!(
        h.state().test_selected(),
        Some("toolu_0_read"),
        "Esc was the drag's"
    );
    h.state_mut().test_main_view_mut().selected = None;
    settle_idle(&mut h, "after a cancelled panel drag");

    // The activity Small: a header bar with its live line; a click opens it again.
    h.state_mut().test_update_ui_state(|s| {
        s.panels.insert(
            "activity".into(),
            Panel {
                size: Size::Small,
                ..Panel::default()
            },
        );
        s.panels.insert(
            "files".into(),
            Panel {
                size: Size::Large,
                ..Panel::default()
            },
        );
    });
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(slot(&mut h, PanelId::Activity), None, "a bar, not a slot");
    save(&mut h, "dock_docked_and_small_1440x900");
    settle_idle(&mut h, "with a header bar");
    h.get_by_label("Activity").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(slot(&mut h, PanelId::Activity).is_some(), "opened again");
    assert!(
        !h.state()
            .test_ui_state()
            .state()
            .panels
            .get("activity")
            .is_some_and(|p| p.size == Size::Small)
    );

    // The chat runs a command: after the latch, the terminal gets its own place again.
    send_claude_hook(
        &h,
        &chat_id(0),
        CHATS[0].1,
        "PreToolUse",
        serde_json::json!({"tool_name": "Bash", "tool_use_id": "toolu_0_cmd",
            "tool_input": {"command": "cargo build", "description": "Build"}}),
    );
    wait_ingest(&mut h);
    h.state_mut().test_skip_time(Duration::from_secs(2));
    for _ in 0..8 {
        h.step();
    }
    let terminal = slot(&mut h, PanelId::Terminal).expect("terminal shown");
    assert_ne!(Some(terminal), slot(&mut h, PanelId::Activity));
    save(&mut h, "dock_terminal_back_1440x900");
}

/// The main window goes back where it was on the first frame, moved onto a monitor that is
/// still there and maximized after; then its geometry is noted when it changes, never per frame.
#[test]
fn window_restored_on_a_monitor_and_noted() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    h.step();
    let saved = MainWindow {
        pos_px: [2900, 300],
        size_pt: [1200.0, 800.0],
        scale: 1.0,
        maximized: true,
    };
    {
        let app = h.state_mut();
        app.test_clear_commands();
        let place = app.test_place_mut();
        place.pending = Some(saved);
        place.test_monitors = Some(vec![PxRect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1040.0,
        }]);
    }
    h.step();
    let cmds: Vec<ViewportCommand> = h.state().test_viewport_commands().to_vec();
    let at = cmds
        .iter()
        .position(|c| matches!(c, ViewportCommand::OuterPosition(_)))
        .expect("moved");
    assert_eq!(
        cmds[at],
        // Onto the monitor, its title bar too (`winplace::TITLE_BAR_PT`).
        ViewportCommand::OuterPosition(pos2(1920.0 - 1200.0, 1040.0 - 800.0 - 32.0))
    );
    let max = cmds
        .iter()
        .position(|c| *c == ViewportCommand::Maximized(true))
        .expect("maximized");
    assert!(max > at, "maximized after positioning: {cmds:?}");
    assert!(h.state_mut().test_place_mut().pending.is_none());

    // The platform reports where the window is: noted once, saved later (debounced).
    let info = |x: f32| egui::ViewportInfo {
        outer_rect: Some(egui::Rect::from_min_size(
            pos2(x, 50.0),
            vec2(1000.0, 700.0),
        )),
        inner_rect: Some(egui::Rect::from_min_size(
            pos2(x, 80.0),
            vec2(1000.0, 670.0),
        )),
        native_pixels_per_point: Some(1.0),
        maximized: Some(false),
        minimized: Some(false),
        fullscreen: Some(false),
        ..egui::ViewportInfo::default()
    };
    h.input_mut()
        .viewports
        .insert(egui::ViewportId::ROOT, info(100.0));
    h.step();
    let noted = h.state().test_ui_state().state().windows.main.clone();
    assert_eq!(
        noted,
        Some(MainWindow {
            pos_px: [100, 50],
            size_pt: [1000.0, 670.0],
            scale: 1.0,
            maximized: false,
        })
    );
    let due = h.state().test_ui_state().due();
    assert!(due.is_some(), "a save is asked for");
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().test_ui_state().due(), due, "not again per frame");
    // Moved: noted again.
    h.input_mut()
        .viewports
        .insert(egui::ViewportId::ROOT, info(400.0));
    h.step();
    assert_eq!(
        h.state()
            .test_ui_state()
            .state()
            .windows
            .main
            .as_ref()
            .map(|w| w.pos_px),
        Some([400, 50])
    );
}

/// The pop-outs open are noted (where each was and whether pinned) for the next start, which
/// reopens them as their chats show up, where they were and pinned as they were; one closed is
/// no longer noted, and one whose chat never shows up stops waiting.
#[test]
fn popouts_open_at_exit_reopen_pinned() {
    use crate::actions::UiAction;
    use crate::ui_state::PopoutWindow;
    use glassbox_core::event::SessionKey;
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..3, &[], &[]);
    let win = |chat: String, pinned| PopoutWindow {
        chat,
        pos_px: [200, 100],
        size_pt: [520.0, 640.0],
        pinned,
    };
    // Where chat 1's pop-out was last (embedded in tests, it notes no geometry of its own).
    h.state_mut()
        .test_update_ui_state(|s| s.remember_popout(win(chat_id(1), true)));
    let key = SessionKey::new(chat_id(1));
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, UiAction::PopOut(key.clone()));
    for _ in 0..3 {
        h.step();
    }
    let pinned = |h: &Harness<'static, GlassBoxApp>, key: &SessionKey| {
        h.state()
            .test_popouts()
            .list
            .iter()
            .find(|p| &p.key == key)
            .map(|p| (p.pinned, p.builder().position.is_some()))
    };
    assert_eq!(pinned(&h, &key), Some((true, true)), "pinned, where it was");
    let noted = || h.state().test_ui_state().state().windows.popouts.clone();
    assert_eq!(noted(), [win(chat_id(1), true)]);
    let due = h.state().test_ui_state().due();
    assert!(due.is_some(), "a save is asked for");
    h.step();
    assert_eq!(h.state().test_ui_state().due(), due, "not again per frame");
    // Closed: no longer noted.
    h.state_mut().test_apply(&ctx, UiAction::ClosePopOut(key));
    h.step();
    assert!(h.state().test_ui_state().state().windows.popouts.is_empty());

    // The next start: chat 2's pop-out reopens pinned; a chat gone waits, then is dropped.
    h.state_mut().test_place_mut().reopen =
        vec![win(chat_id(2), true), win("chat-gone".into(), false)];
    for _ in 0..2 {
        h.step();
    }
    let two = SessionKey::new(chat_id(2));
    assert_eq!(pinned(&h, &two), Some((true, true)));
    assert_eq!(h.state_mut().test_place_mut().reopen.len(), 1, "waits");
    assert!(
        h.state().test_ui_state().state().windows.popouts.is_empty(),
        "not noted while others wait to reopen"
    );
    h.state_mut()
        .test_skip_time(crate::place::REOPEN_WITHIN + Duration::from_secs(1));
    h.step();
    h.step();
    assert!(h.state_mut().test_place_mut().reopen.is_empty(), "dropped");
    assert_eq!(
        h.state().test_ui_state().state().windows.popouts,
        [win(chat_id(2), true)]
    );
}

/// Right-clicks at `pos`.
fn right_click(h: &mut Harness<'static, GlassBoxApp>, pos: Pos2) {
    let secondary = egui::PointerButton::Secondary;
    h.event(egui::Event::PointerMoved(pos));
    h.step();
    h.event(button(pos, secondary, true));
    h.event(button(pos, secondary, false));
    for _ in 0..2 {
        h.step();
    }
}

/// A panel pops out into a window of its own from its title row's menu (embedded as a window in
/// tests): the main window lays it out no more, `state.json` keeps it popped out with where it
/// docks back to, and the app still goes idle. Its window's "Dock back in" puts it back where it
/// was. Popped out again with its window's geometry (as a restart with `restore_last` would), it
/// opens where it was; the window always keeps one panel; Reset layout closes the windows.
#[test]
fn panels_pop_out_and_dock_back() {
    use crate::dock_ui::{DOCK_BACK, POP_OUT, PanelChange, apply};
    use glassbox_core::layout::dock::Spot;
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..1, &[], &[]);
    h.state_mut().test_skip_time(Duration::from_secs(5));
    // The code panel docked on the left first: it docks back there.
    h.state_mut().test_update_ui_state(|s| {
        apply(s, PanelChange::Spot(PanelId::Code, Some(Spot::Left(0.3))));
    });
    for _ in 0..4 {
        h.step();
    }
    let slot = |h: &mut Harness<'static, GlassBoxApp>, p| {
        h.state_mut().test_main_view_mut().docking.motion.slot_of(p)
    };
    let saved = |h: &Harness<'static, GlassBoxApp>, key: &str| {
        h.state()
            .test_ui_state()
            .state()
            .panels
            .get(key)
            .cloned()
            .unwrap_or_default()
    };
    let code = slot(&mut h, PanelId::Code).expect("code shown");
    let area = h
        .state_mut()
        .test_main_view_mut()
        .docking
        .area
        .expect("laid out");
    right_click(
        &mut h,
        area.min + vec2(code.x + code.w * 0.5, code.y + 12.0),
    );
    h.get_by_label_contains(POP_OUT).click();
    for _ in 0..4 {
        h.step();
    }
    let p = saved(&h, "code");
    assert_eq!(p.dock, Some(Dock::PoppedOut));
    assert_eq!(p.from, Some(Dock::Left(0.3)), "where it docks back to");
    assert!(h.state().test_panel_windows().contains(PanelId::Code));
    assert_eq!(slot(&mut h, PanelId::Code), None, "not in the main window");
    assert!(slot(&mut h, PanelId::Activity).is_some());
    assert!(h.query_by_label(DOCK_BACK).is_some(), "its window's button");
    settle_idle(&mut h, "with a panel popped out");
    save(&mut h, "panel_popped_out_code_1440x900");

    // Its window's "Dock back in": back on the left, the window gone.
    h.get_by_label(DOCK_BACK).click();
    for _ in 0..4 {
        h.step();
    }
    let p = saved(&h, "code");
    assert_eq!((p.dock, p.from), (Some(Dock::Left(0.3)), None));
    assert!(h.state().test_panel_windows().list.is_empty());
    let code = slot(&mut h, PanelId::Code).expect("code shown again");
    assert!(code.x.abs() < 2.0, "docked at the left edge: {code:?}");
    settle_idle(&mut h, "after docking a panel back");

    // Popped out with its window's geometry, as `state.json` restores it: it opens there, on a
    // monitor that is still there.
    h.state_mut().test_place_mut().test_monitors = Some(vec![PxRect {
        x: 0.0,
        y: 0.0,
        w: 1920.0,
        h: 1040.0,
    }]);
    h.state_mut().test_update_ui_state(|s| {
        let e = s.panels.entry("research".into()).or_default();
        e.dock = Some(Dock::PoppedOut);
        e.window = Some(crate::ui_state::PanelWindow {
            pos_px: [300, 200],
            size_pt: [500.0, 420.0],
        });
    });
    for _ in 0..3 {
        h.step();
    }
    let w = &h.state().test_panel_windows().list;
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].panel, PanelId::Research);
    assert_eq!(w[0].builder().position, Some(pos2(300.0, 200.0)));
    assert_eq!(w[0].builder().inner_size, Some(vec2(500.0, 420.0)));
    assert_eq!(slot(&mut h, PanelId::Research), None);
    assert!(h.state_mut().test_main_view_mut().docking.can_pop);

    // Asked to show a popped-out panel (as "Show in Research" does), its window comes to the
    // front once; a panel still in the main window only gets its tab picked.
    h.state_mut().test_main_view_mut().focus_panel = Some(PanelId::Research);
    h.step();
    h.state_mut().test_main_view_mut().focus_panel = Some(PanelId::Activity);
    h.step();
    h.step();
    assert_eq!(h.state().test_raised_panels(), &[PanelId::Research]);
    assert_eq!(h.state_mut().test_main_view_mut().focus_panel, None);

    // The main window keeps one panel at least: with the rest popped out, the last cannot go.
    h.state_mut().test_update_ui_state(|s| {
        for p in ["code", "scene", "terminal", "files"] {
            apply(
                s,
                PanelChange::PopOut(crate::dock_ui::panel_of(p).expect("a panel")),
            );
        }
    });
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().test_panel_windows().list.len(), 5);
    assert!(slot(&mut h, PanelId::Activity).is_some());
    assert!(!h.state_mut().test_main_view_mut().docking.can_pop);
    save(&mut h, "panel_popped_out_all_but_one_1440x900");

    // Reset layout: every panel back in the main window, every window closed.
    h.state_mut().test_reset_layout();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().test_panel_windows().list.is_empty());
    assert!(slot(&mut h, PanelId::Code).is_some());
}

/// The Scene popped out shows the one 3D scene in its window (the main window's renderer and
/// texture, no second scene) and the main window lays it out no more; idle once still.
#[test]
fn scene_pops_out_sharing_the_renderer() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    play_demo(&mut h, Scenario::All, 2);
    h.state_mut().test_update_ui_state(|s| {
        s.panels.entry("scene".into()).or_default().dock = Some(Dock::PoppedOut);
    });
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().test_panel_windows().contains(PanelId::Viewport));
    assert_eq!(
        h.state_mut()
            .test_main_view_mut()
            .docking
            .motion
            .slot_of(PanelId::Viewport),
        None
    );
    assert!(
        h.state().test_has_viewport(),
        "one renderer, the main window's"
    );
    save(&mut h, "panel_popped_out_scene_1440x900");
    settle_idle(&mut h, "with the scene popped out");
}

/// Zen mode takes the Scene away from a main window that had only it left (the rest popped
/// out): the window keeps a panel all the same, the Activity docked back (its window closed),
/// and `state.json` has it back in; idle once done.
#[test]
fn zen_mode_leaves_the_main_window_a_panel() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    play_demo(&mut h, Scenario::All, 2);
    h.state_mut().test_update_ui_state(|s| {
        for p in ["activity", "code", "research", "terminal", "files"] {
            s.panels.entry(p.into()).or_default().dock = Some(Dock::PoppedOut);
        }
    });
    for _ in 0..3 {
        h.step();
    }
    let slot = |h: &mut Harness<'static, GlassBoxApp>, p| {
        h.state_mut().test_main_view_mut().docking.motion.slot_of(p)
    };
    assert!(slot(&mut h, PanelId::Viewport).is_some(), "the scene stays");
    assert!(!h.state_mut().test_main_view_mut().docking.can_pop);
    assert_eq!(h.state().test_panel_windows().list.len(), 5);

    h.key_press_modifiers(crate::app::ZEN_KEY.0, crate::app::ZEN_KEY.1);
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().test_settings().zen);
    assert!(slot(&mut h, PanelId::Viewport).is_none(), "no scene in zen");
    assert!(
        slot(&mut h, PanelId::Activity).is_some(),
        "the activity docked back"
    );
    let saved = h
        .state()
        .test_ui_state()
        .state()
        .panels
        .get("activity")
        .cloned();
    assert!(saved.is_none_or(|p| p.dock != Some(Dock::PoppedOut)));
    let windows = &h.state().test_panel_windows().list;
    assert_eq!(windows.len(), 4);
    assert!(!h.state().test_panel_windows().contains(PanelId::Activity));
    save(&mut h, "panel_zen_keeps_one_1440x900");
    settle_idle(&mut h, "zen with the rest popped out");
}
