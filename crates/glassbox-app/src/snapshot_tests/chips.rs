//! The chip bar's order, drag, pins and nicknames; zen mode; the appearance settings (v0.3
//! phase 4). PNGs for review when `GLASSBOX_UI_SNAPSHOT_DIR` is set.

use super::*;
use crate::actions::UiAction;
use crate::settings::{ChatOrder, HexColor};
use crate::theme;
use glassbox_core::event::SessionKey;

/// The chips' titles, in the order drawn (from their accessible names "Chat: <title> (<state>)").
fn chip_titles(h: &Harness<'static, GlassBoxApp>) -> Vec<String> {
    h.state()
        .test_strip_order()
        .iter()
        .map(|k| {
            let i = (0..CHATS.len())
                .find(|&i| chat_id(i) == k.as_str())
                .expect("one of ours");
            CHATS[i].0.to_owned()
        })
        .collect()
}

fn key(i: usize) -> SessionKey {
    SessionKey::new(chat_id(i))
}

fn chip_rect(h: &Harness<'static, GlassBoxApp>, title: &str) -> egui::Rect {
    h.get_by_label_contains(&format!("Chat: {title}")).rect()
}

fn steps(h: &mut Harness<'static, GlassBoxApp>, n: usize) {
    for _ in 0..n {
        h.step();
    }
}

/// Drags the chip titled `title` to `to` (pointer down, moves, release), stepping between.
fn drag_chip(h: &mut Harness<'static, GlassBoxApp>, title: &str, to: egui::Pos2, esc: bool) {
    let from = chip_rect(h, title).center();
    h.hover_at(from);
    h.step();
    h.drag_at(from);
    h.step();
    // Past egui's click distance: a drag starts.
    h.hover_at(from + egui::vec2(12.0, 0.0));
    h.step();
    assert!(h.state().test_strip_dragging(), "a drag started");
    h.hover_at(to);
    h.step();
    if esc {
        h.key_press(egui::Key::Escape);
        h.step();
        assert!(!h.state().test_strip_dragging(), "Esc cancels");
    }
    h.drop_at(to);
    steps(h, 2);
    assert!(!h.state().test_strip_dragging());
}

/// The app wants no frame but the one that writes `state.json` (on the `Indicator` class, a
/// second or more away): a drag that ended animates nothing.
fn only_the_save_is_pending(h: &Harness<'static, GlassBoxApp>) -> bool {
    match h.state().test_next_frame_in() {
        None => true,
        Some((after, crate::motion::Class::Indicator)) => after > Duration::from_secs(1),
        Some(_) => false,
    }
}

/// Manual order (the default): chips stay in the order their chats were turned on; a drag moves
/// one (saved in `state.json`), Esc cancels a drag, the keys follow the order, and nothing asks
/// for frames once the drag ended. Recent order puts the most recently active first.
#[test]
fn chips_keep_their_order_and_move_by_drag() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..3, &[], &[]);
    let first = [CHATS[0].0, CHATS[1].0, CHATS[2].0];
    assert_eq!(chip_titles(&h), first);
    // The first chat works on: nothing moves.
    send_claude_hook(
        &h,
        &chat_id(0),
        CHATS[0].1,
        "UserPromptSubmit",
        serde_json::json!({"prompt": "One more thing"}),
    );
    send_claude_hook(
        &h,
        &chat_id(0),
        CHATS[0].1,
        "Stop",
        serde_json::json!({"stop_hook_active": false, "last_assistant_message": "Done."}),
    );
    wait_ingest(&mut h);
    h.hover_at(egui::pos2(700.0, 600.0));
    steps(&mut h, 3);
    assert_eq!(chip_titles(&h), first);
    settle_idle(&mut h, "three chats at rest");

    // The first chip dragged past the last one's middle goes last.
    let last = chip_rect(&h, CHATS[2].0);
    drag_chip(
        &mut h,
        CHATS[0].0,
        last.right_center() + egui::vec2(-4.0, 0.0),
        false,
    );
    let moved = [CHATS[1].0, CHATS[2].0, CHATS[0].0];
    assert_eq!(chip_titles(&h), moved);
    let saved: Vec<&str> = h
        .state()
        .test_ui_state()
        .state()
        .strip
        .order
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(
        saved,
        [chat_id(1), chat_id(2), chat_id(0)],
        "saved in state.json"
    );
    assert!(
        only_the_save_is_pending(&h),
        "{:?}",
        h.state().test_next_frame_in()
    );
    settle_idle(&mut h, "after a drag");

    // Esc cancels a drag: nothing moves, and the Esc does nothing else (a feed row selected
    // stays selected; fullscreen would stay on).
    h.state_mut().test_select("a-row");
    let to = chip_rect(&h, CHATS[1].0).left_center();
    drag_chip(&mut h, CHATS[0].0, to, true);
    assert_eq!(chip_titles(&h), moved);
    assert_eq!(
        h.state().test_selected(),
        Some("a-row"),
        "only the drag ends"
    );
    h.key_press(egui::Key::Escape);
    steps(&mut h, 2);
    assert_eq!(h.state().test_selected(), None, "a second Esc clears it");

    // The keys step through the new order.
    h.hover_at(egui::pos2(700.0, 600.0));
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::Num1);
    steps(&mut h, 2);
    assert_eq!(main_chat(&h), Some(chat_id(1)));
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::Tab);
    steps(&mut h, 2);
    assert_eq!(main_chat(&h), Some(chat_id(2)));

    // Recent order: the most recently active first (the first chat had the last prompt).
    h.state_mut().test_settings_mut().chat_order = ChatOrder::Recent;
    // (Once the hold after the switches is over.)
    steps(&mut h, 60);
    assert_eq!(chip_titles(&h)[0], CHATS[0].0);
    // And back: the manual order is still there.
    h.state_mut().test_settings_mut().chat_order = ChatOrder::Manual;
    steps(&mut h, 2);
    assert_eq!(chip_titles(&h), moved);
}

/// Right-click → Pin puts a chat first (and Unpin back); Rename sets a nickname that shows on
/// the chip, in the session picker's list, on the overview tile and on its pop-out (header and
/// window title); an empty name brings the chat's own title back.
#[test]
fn pins_and_nicknames_from_the_chip_menu() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..3, &[], &[]);
    h.get_by_label_contains(&format!("Chat: {}", CHATS[2].0))
        .click_secondary();
    steps(&mut h, 2);
    h.get_by_label("Pin").click();
    h.hover_at(egui::pos2(700.0, 600.0));
    steps(&mut h, 3);
    assert_eq!(chip_titles(&h), [CHATS[2].0, CHATS[0].0, CHATS[1].0]);
    // The overview's tiles follow the chips' order: the pinned chat first.
    h.get_by_label(crate::strip::OVERVIEW).click();
    steps(&mut h, 3);
    let tile = |h: &Harness<'static, GlassBoxApp>, i: usize| {
        let r = h.get_by_label(&format!("Open {}", CHATS[i].0)).rect();
        (r.min.y, r.min.x)
    };
    assert!(tile(&h, 2) < tile(&h, 0) && tile(&h, 0) < tile(&h, 1));
    h.get_by_label(crate::strip::OVERVIEW).click();
    steps(&mut h, 2);
    assert!(
        h.state()
            .test_chats()
            .gate()
            .lock()
            .watched()
            .get(&chat_id(2))
            .is_some_and(|e| e.pinned),
        "saved with the watch list"
    );
    h.get_by_label_contains(&format!("Chat: {}", CHATS[2].0))
        .click_secondary();
    steps(&mut h, 2);
    h.get_by_label("Unpin").click();
    h.hover_at(egui::pos2(700.0, 600.0));
    steps(&mut h, 3);
    assert_eq!(chip_titles(&h), [CHATS[0].0, CHATS[1].0, CHATS[2].0]);

    // Rename.
    let nick = "Release train";
    h.get_by_label_contains(&format!("Chat: {}", CHATS[1].0))
        .click_secondary();
    steps(&mut h, 2);
    h.get_by_label(crate::strip::RENAME).click();
    steps(&mut h, 2);
    // The title is selected: typing replaces it.
    let field = || {
        h.query_all_by_label(crate::strip::NICKNAME)
            .find(|n| n.accesskit_node().role() == egui::accesskit::Role::TextInput)
            .expect("the nickname field")
    };
    field().type_text(nick);
    steps(&mut h, 1);
    h.key_press(egui::Key::Enter);
    steps(&mut h, 3);
    assert!(
        h.query_all_by_label(crate::strip::NICKNAME)
            .next()
            .is_none(),
        "closed"
    );
    assert!(
        h.query_by_label_contains(&format!("Chat: {nick}"))
            .is_some(),
        "{:?}",
        chips(&h)
    );
    let now = h.state().test_now_ms();
    let rows = h.state().test_chats().list(h.state().test_model(), now);
    let pick: Vec<crate::header::PickChat> =
        rows.iter().map(crate::header::PickChat::from).collect();
    assert!(pick.iter().any(|p| p.title == nick), "the session picker");
    // The overview tile.
    h.get_by_label(crate::strip::OVERVIEW).click();
    steps(&mut h, 3);
    assert!(h.query_by_label(&format!("Open {nick}")).is_some());
    h.get_by_label(crate::strip::OVERVIEW).click();
    steps(&mut h, 2);
    // Its pop-out: the window title.
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(&ctx, UiAction::PopOut(key(1)));
    steps(&mut h, 4);
    let title = h.state().test_popouts().list[0].builder().title;
    assert_eq!(
        title.as_deref(),
        Some(format!("{nick} \u{2014} GlassBox").as_str())
    );

    // An empty name: its own title again.
    h.state_mut()
        .test_apply(&ctx, UiAction::RenameChat(key(1), "  ".into()));
    steps(&mut h, 3);
    assert!(
        h.query_by_label_contains(&format!("Chat: {nick}"))
            .is_none()
    );
    assert!(
        h.query_by_label_contains(&format!("Chat: {}", CHATS[1].0))
            .is_some()
    );
}

/// The strip with a pinned chat and a nicknamed one, in the dark and the light palette, and a
/// chip mid-drag (its ghost under the pointer, a bar where it lands).
#[test]
fn strip_with_pins_and_nicknames_renders() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let settings = Settings {
        seen_first_event: true,
        ..Settings::default()
    };
    let mut h = build_harness(1920.0, 1080.0, 1.0, data.path(), settings, true);
    h.step();
    turn_on_chats(&mut h, 0..4, &[1], &[3]);
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, UiAction::PinChat(key(3), true));
    h.state_mut()
        .test_apply(&ctx, UiAction::RenameChat(key(1), "Docs sweep".into()));
    h.hover_at(egui::pos2(700.0, 600.0));
    steps(&mut h, 4);
    assert_eq!(chip_titles(&h)[0], CHATS[3].0, "pinned first");
    assert!(h.query_by_label_contains("Chat: Docs sweep").is_some());
    assert!(
        h.query_by_label_contains("more chat").is_none(),
        "all in view"
    );
    save(&mut h, "strip_pinned_nicknamed_dark_1920x1080");

    // Mid-drag.
    let from = chip_rect(&h, CHATS[0].0).center();
    let to = chip_rect(&h, CHATS[2].0).center() + egui::vec2(20.0, 0.0);
    h.drag_at(from);
    h.step();
    h.hover_at(from + egui::vec2(12.0, 0.0));
    h.step();
    h.hover_at(to);
    h.step();
    save(&mut h, "strip_drag_ghost_dark_1920x1080");
    h.drop_at(to);
    steps(&mut h, 2);

    h.input_mut().system_theme = Some(egui::Theme::Light);
    h.hover_at(egui::pos2(700.0, 600.0));
    steps(&mut h, 3);
    assert!(!theme::palette().dark);
    save(&mut h, "strip_pinned_nicknamed_light_1920x1080");
}

/// Zen mode (the header button, the key, `appearance.zen`): no scene panel and no 3D viewport
/// (its GPU resources go); off again, both come back.
#[test]
fn zen_mode_creates_no_scene() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    h.step();
    play_demo(&mut h, Scenario::All, 2);
    let scene_tab = || glassbox_core::layout::PanelId::Viewport.title();
    assert!(h.state().test_has_viewport());
    assert!(h.query_by_label(scene_tab()).is_some(), "a scene panel");

    h.key_press_modifiers(crate::app::ZEN_KEY.0, crate::app::ZEN_KEY.1);
    steps(&mut h, 3);
    assert!(h.state().test_settings().zen);
    assert!(!h.state().test_has_viewport(), "no viewport");
    assert!(h.query_by_label(scene_tab()).is_none(), "no scene panel");
    save(&mut h, "zen_main_desktop_1440x900");
    resize(&mut h, shape("small_800x500"));
    assert!(h.query_by_label(scene_tab()).is_none());
    save(&mut h, "zen_main_small_800x500");
    resize(&mut h, shape("desktop_1440x900"));

    // The header's menu turns it off: the scene is back.
    h.get_by_label("More").click();
    steps(&mut h, 2);
    h.get_by_label_contains("Zen mode").click();
    steps(&mut h, 3);
    assert!(!h.state().test_settings().zen);
    assert!(h.state().test_has_viewport());
    assert!(h.query_by_label(scene_tab()).is_some());

    // Started in zen mode: no viewport at all.
    drop(h);
    let data = tempfile::tempdir().expect("tempdir");
    let settings = Settings {
        zen: true,
        ..Settings::default()
    };
    let mut h = make_harness_with(1440.0, 900.0, 1.0, data.path(), settings);
    steps(&mut h, 2);
    assert!(!h.state().test_has_viewport());
}

/// The settings' appearance and colour choices reach the palette (the tokens read the new
/// colours, the light theme on request) and egui's styles one frame later; a colour at its
/// default is no override. Then nothing asks for frames.
#[test]
fn appearance_settings_change_the_palette() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..1, &[], &[]);
    assert!(
        std::ptr::eq(theme::palette(), &theme::DARK),
        "the built-in palette"
    );
    let accent = HexColor([0x22, 0x88, 0xee]);
    let s = h.state_mut().test_settings_mut();
    s.accent = accent;
    s.state_failed = HexColor([0xff, 0x00, 0xaa]);
    h.step();
    assert!(
        h.state().test_pending_frame().is_some(),
        "one frame for egui's styles"
    );
    h.step();
    // The accent is blue now (lightened as needed to stay readable on every surface).
    let a = *theme::ACCENT;
    assert_ne!(a, theme::DARK.accent);
    assert!(a.b() > a.r(), "{a:?}");
    assert_ne!(*theme::STATE_ERROR, theme::DARK.state_error);
    assert_eq!(*theme::TEXT, theme::DARK.text, "the rest stays");
    let v = h.ctx.global_style().visuals.clone();
    assert_eq!(v.hyperlink_color, a, "egui's styles follow");

    h.state_mut().test_settings_mut().theme = crate::settings::ThemeSetting::Light;
    steps(&mut h, 2);
    assert!(!theme::palette().dark);
    assert_eq!(h.ctx.theme(), egui::Theme::Light);
    // Back to the defaults: the built-in palettes again.
    *h.state_mut().test_settings_mut() = Settings {
        seen_first_event: true,
        reduce_motion: crate::settings::ReduceMotionSetting::Off,
        ..Settings::default()
    };
    steps(&mut h, 2);
    assert!(std::ptr::eq(theme::palette(), &theme::DARK));
    settle_idle(&mut h, "after an appearance change");
}

/// The settings window's first section: the looks, the theme, the accent and the zoom; the state
/// colours and zen mode are under Advanced.
#[test]
fn settings_appearance_section_renders() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    h.step();
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(
        &ctx,
        UiAction::OpenSettingsAt(crate::settings_ui::SettingsSection::Appearance),
    );
    steps(&mut h, 6);
    for label in ["Theme", "Accent", "Panels", "Aquarium", "Reduce motion"] {
        assert!(h.query_all_by_label(label).next().is_some(), "{label}");
    }
    save(&mut h, "settings_appearance_desktop");
    h.get_by_label("Advanced").scroll_to_me();
    steps(&mut h, 3);
    h.get_by_label("Advanced").click();
    steps(&mut h, 3);
    for label in [
        "Needs you",
        crate::settings_ui::zen_label(crate::settings_ui::Os::CURRENT),
    ] {
        assert!(h.query_all_by_label(label).next().is_some(), "{label}");
    }
    // Picking the light theme there applies it.
    h.state_mut().test_settings_mut().theme = crate::settings::ThemeSetting::Light;
    steps(&mut h, 3);
    save(&mut h, "settings_appearance_light_desktop");
}
