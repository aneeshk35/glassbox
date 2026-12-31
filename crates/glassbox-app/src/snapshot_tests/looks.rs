//! The looks inside the app: picked from the header and the settings, drawn at any size and as
//! the HUD, looking back, asking for attention, and at rest. PNGs for review when
//! `GLASSBOX_UI_SNAPSHOT_DIR` is set.

use super::*;
use crate::actions::UiAction;
use crate::settings::{LookHudSize, LookSetting};
use glassbox_core::event::SessionKey;
use glassbox_looks::LookId;

fn steps(h: &mut Harness<'static, GlassBoxApp>, n: usize) {
    for _ in 0..n {
        h.step();
    }
}

fn wear(h: &mut Harness<'static, GlassBoxApp>, look: Option<LookId>) {
    h.state_mut().test_settings_mut().look = LookSetting(look);
    steps(h, 4);
}

/// The demo up to its permission prompt, which stays open.
fn until_permission() -> Vec<Step> {
    let steps = demo_steps(Scenario::Agents);
    let at = steps
        .iter()
        .position(|s| s.envelope.payload["hook_event_name"] == "PermissionRequest")
        .expect("the agents scenario asks for permission");
    steps.into_iter().take(at + 1).collect()
}

/// The header's menu puts a look on and takes it off; the panels give way to it and come back.
#[test]
fn the_header_menu_changes_the_look() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    assert!(h.query_by_label("Activity panel menu").is_some());
    for (pick, on) in [("Metro", true), ("Sheet Music", true), ("Panels", false)] {
        h.get_by_label(crate::header::LOOK_TIP).click();
        steps(&mut h, 3);
        h.get_by_label(pick).click();
        steps(&mut h, 5);
        assert_eq!(h.state().test_settings().look.label(), pick);
        assert_eq!(
            h.query_by_label("Activity panel menu").is_none(),
            on,
            "{pick}: the look replaces the panels"
        );
        assert!(
            h.query_by_label("Timeline").is_some() || !on,
            "{pick}: the look's own timeline"
        );
        assert!(h.state().test_settings_dirty(), "written to config.toml");
    }
    // The way to the options.
    h.get_by_label(crate::header::LOOK_TIP).click();
    steps(&mut h, 3);
    h.get_by_label("Look options\u{2026}").click();
    steps(&mut h, 6);
    assert!(h.query_by_label("Reduce motion").is_some(), "the settings");
}

/// Every look draws the finished demo and an open permission prompt at every window shape
/// (a window too small for one keeps the panels), without a graphics device.
#[test]
fn every_look_draws_at_every_window_shape() {
    for look in LookId::ALL {
        let data = tempfile::tempdir().expect("tempdir");
        let mut h = make_harness_no_gpu(data.path());
        play_steps(&mut h, until_permission(), 0);
        wear(&mut h, Some(look));
        assert!(
            h.query_by_label("Open chat").is_some(),
            "{}: the way to answer the prompt",
            look.id()
        );
        for s in SHAPES.iter().filter(|s| !s.name.starts_with("hud_")) {
            resize(&mut h, s);
            assert_state_label(&h, s.name, "needs you");
        }
    }
}

/// Dragging a look's timeline looks back; "Back to now" returns.
#[test]
fn every_look_can_look_back() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    let ctx = h.ctx.clone();
    let seq = h.state().test_model().first_seq() + 6;
    for look in LookId::ALL {
        wear(&mut h, Some(look));
        h.state_mut().test_apply(&ctx, UiAction::ReplayFrom(seq));
        steps(&mut h, 4);
        h.query_all_by_label("Back to now")
            .next()
            .unwrap_or_else(|| panic!("{}: a way back", look.id()))
            .click();
        steps(&mut h, 4);
        assert!(
            h.query_by_label("Back to now").is_none(),
            "{}: live again",
            look.id()
        );
    }
}

/// The HUD wears the look at each of its sizes, keeps the button that opens the chat, and goes
/// back to the capsule when the setting is off.
#[test]
fn the_hud_wears_the_look() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_steps(&mut h, until_permission(), 0);
    h.state_mut().test_set_monitor(vec2(1920.0, 1080.0));
    for look in LookId::ALL {
        for size in LookHudSize::ALL {
            {
                let s = h.state_mut().test_settings_mut();
                s.look = LookSetting(Some(look));
                s.look_hud_size = size;
            }
            h.state_mut().test_set_hud(true);
            steps(&mut h, 10);
            assert_eq!(
                window_size(&h),
                crate::look_view::hud_size(size),
                "{} {size:?}",
                look.id()
            );
            assert!(
                h.query_by_label("Move HUD").is_some() && h.query_by_label("Open chat").is_some(),
                "{} {size:?}: the look, with its button",
                look.id()
            );
            h.state_mut().test_set_hud(false);
            steps(&mut h, 4);
        }
    }
    h.state_mut().test_settings_mut().look_hud = false;
    h.state_mut().test_set_hud(true);
    steps(&mut h, 10);
    assert_ne!(
        window_size(&h),
        crate::look_view::hud_size(LookHudSize::Normal),
        "the capsule"
    );
}

/// At rest a look asks for no frames, like the panels, live and after changing looks.
#[test]
fn looks_at_rest_ask_for_no_frames() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    for look in LookId::ALL {
        wear(&mut h, Some(look));
        settle_idle(&mut h, look.id());
    }
}

/// A look over several chats stays with one while others work, and goes only to one that needs
/// the user.
#[test]
fn a_look_does_not_jump_between_chats() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..3, &[], &[]);
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(&ctx, UiAction::ShowChat(None));
    wear(&mut h, Some(LookId::Score));
    let first = h.state().test_look_chat().cloned().expect("a chat");
    let send = |h: &mut Harness<'static, GlassBoxApp>, i: usize, name: &str, v| {
        send_claude_hook(h, &chat_id(i), CHATS[i].1, name, v);
        wait_ingest(h);
        steps(h, 3);
    };
    for n in 0..6 {
        let v = serde_json::json!({ "prompt": format!("Task {n}") });
        send(&mut h, n % 3, "UserPromptSubmit", v);
        assert_eq!(h.state().test_look_chat(), Some(&first), "event {n}");
    }
    let other = (0..3).find(|i| chat_id(*i) != first.as_str()).unwrap();
    let v = serde_json::json!({
        "tool_name": "Bash", "tool_input": { "command": "npm publish" }
    });
    send(&mut h, other, "PermissionRequest", v);
    assert_eq!(
        h.state().test_look_chat().map(|k| k.as_str()),
        Some(chat_id(other).as_str()),
        "the one that needs the user"
    );
}

/// A full-screen look: Esc leaves it whatever was selected in the feed before, and moving the
/// pointer shows the way out and to the settings.
#[test]
fn a_full_screen_look_has_a_way_out() {
    use egui::ViewportCommand;
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    h.state_mut().test_main_view_mut().selected = Some("gone".into());
    if let Some(v) = h.input_mut().viewports.get_mut(&egui::ViewportId::ROOT) {
        v.fullscreen = Some(true);
    }
    wear(&mut h, Some(LookId::Metro));
    assert!(h.query_by_label(crate::header::LOOK_TIP).is_none(), "bare");
    h.hover_at(egui::pos2(300.0, 300.0));
    steps(&mut h, 2);
    h.hover_at(egui::pos2(340.0, 320.0));
    steps(&mut h, 2);
    assert!(h.query_by_label("Leave full screen").is_some());
    assert!(h.query_by_label("Settings").is_some());
    h.state_mut().test_clear_commands();
    h.key_press(egui::Key::Escape);
    steps(&mut h, 3);
    assert!(
        h.state()
            .test_viewport_commands()
            .contains(&ViewportCommand::Fullscreen(false)),
        "Esc leaves full screen"
    );
}

/// The HUD's look can look back too, and a step picked elsewhere (the list of problems) is shown
/// by looking back to it.
#[test]
fn a_look_shows_a_step_by_looking_back() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    h.state_mut().test_set_monitor(vec2(1920.0, 1080.0));
    let ctx = h.ctx.clone();
    let tool = h
        .state()
        .test_model()
        .tool_calls()
        .front()
        .expect("a tool call")
        .id
        .clone();
    wear(&mut h, Some(LookId::Deck));
    h.state_mut().test_apply(&ctx, UiAction::JumpToTool(tool));
    steps(&mut h, 4);
    assert!(h.query_by_label("Back to now").is_some(), "in the window");
    h.state_mut().test_apply(&ctx, UiAction::GoLive);
    h.state_mut().test_set_hud(true);
    steps(&mut h, 10);
    let seq = h.state().test_model().first_seq() + 6;
    h.state_mut().test_apply(&ctx, UiAction::ReplayFrom(seq));
    steps(&mut h, 6);
    h.get_by_label("Back to now").click();
    steps(&mut h, 4);
    assert!(h.query_by_label("Back to now").is_none(), "live again");
}

/// With no chat to draw, the panels keep their status bar and the HUD its own small shape; a look
/// picked in the settings closes the overview.
#[test]
fn a_look_without_a_chat_leaves_the_app_as_it_is() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    let ctx = h.ctx.clone();
    h.state_mut().test_set_monitor(vec2(1920.0, 1080.0));
    h.state_mut().test_apply(&ctx, UiAction::SetOverview(true));
    steps(&mut h, 3);
    wear(&mut h, Some(LookId::Poster));
    assert!(!h.state().test_overview(), "a look shows one chat");
    assert!(h.query_by_label("Timeline").is_some());
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    steps(&mut h, 4);
    assert!(h.state().test_look_chat().is_none());
    h.state_mut().test_set_hud(true);
    steps(&mut h, 10);
    assert_ne!(
        window_size(&h),
        crate::look_view::hud_size(LookHudSize::Normal),
        "the plain capsule"
    );
}

/// The first of three chats under `look`, picked and then let go: every chat is in the feed.
fn first_of_three(data: &std::path::Path, look: LookId) -> (Harness<'static, GlassBoxApp>, u64) {
    let mut h = chats_harness(data);
    turn_on_chats(&mut h, 0..3, &[], &[]);
    h.state_mut().test_set_monitor(vec2(1920.0, 1080.0));
    wear(&mut h, Some(look));
    let ctx = h.ctx.clone();
    let first = SessionKey::new(chat_id(0));
    for chat in [Some(first.clone()), None] {
        h.state_mut().test_apply(&ctx, UiAction::ShowChat(chat));
        steps(&mut h, 3);
    }
    assert_eq!(h.state().test_look_chat(), Some(&first));
    let middle = {
        let events = h.state().test_model().events();
        let own: Vec<u64> = events
            .iter()
            .filter(|e| e.session == first)
            .map(|e| e.seq)
            .collect();
        own[own.len() / 2]
    };
    (h, middle)
}

fn looks_back(h: &mut Harness<'static, GlassBoxApp>) -> bool {
    h.state_mut()
        .test_main_view_mut()
        .timeline
        .replay_seq
        .is_some()
}

fn ask_permission(h: &mut Harness<'static, GlassBoxApp>, i: usize) {
    let v = serde_json::json!({
        "tool_name": "Bash", "tool_input": { "command": "npm publish" }
    });
    send_claude_hook(h, &chat_id(i), CHATS[i].1, "PermissionRequest", v);
    wait_ingest(h);
    steps(h, 4);
}

/// Looking back at one chat while another asks for the user: a window stays where it is (its
/// header tells of the other), the HUD and a full-screen look go to the one that asks.
#[test]
fn a_request_is_never_missed_while_looking_back() {
    let data = tempfile::tempdir().expect("tempdir");
    let (mut h, middle) = first_of_three(data.path(), LookId::Metro);
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(&ctx, UiAction::ReplayFrom(middle));
    steps(&mut h, 3);
    ask_permission(&mut h, 2);
    assert!(looks_back(&mut h));
    assert_eq!(h.state().test_look_chat().unwrap().as_str(), chat_id(0));
    assert!(h.query_by_label("Activity panel menu").is_none());

    for hud in [true, false] {
        for look in LookId::ALL {
            let data = tempfile::tempdir().expect("tempdir");
            let (mut h, middle) = first_of_three(data.path(), look);
            let ctx = h.ctx.clone();
            if hud {
                h.state_mut().test_set_hud(true);
            } else if let Some(v) = h.input_mut().viewports.get_mut(&egui::ViewportId::ROOT) {
                v.fullscreen = Some(true);
            }
            steps(&mut h, 6);
            h.state_mut().test_apply(&ctx, UiAction::ReplayFrom(middle));
            steps(&mut h, 3);
            assert!(looks_back(&mut h));
            ask_permission(&mut h, 2);
            assert!(!looks_back(&mut h), "{} hud {hud}", look.id());
            assert_eq!(h.state().test_look_chat().unwrap().as_str(), chat_id(2));
            assert!(
                h.query_by_label("Open chat").is_some(),
                "{} hud {hud}: the request",
                look.id()
            );
        }
    }
}

/// Every HUD size of every look says that it shows the past and has the way back to now.
#[test]
fn every_hud_look_has_a_way_back() {
    for look in LookId::ALL {
        let data = tempfile::tempdir().expect("tempdir");
        let (mut h, middle) = first_of_three(data.path(), look);
        let ctx = h.ctx.clone();
        // What was looked back to in the window is not what the HUD opens with.
        h.state_mut().test_apply(&ctx, UiAction::ReplayFrom(middle));
        steps(&mut h, 3);
        h.state_mut().test_set_hud(true);
        steps(&mut h, 3);
        assert!(!looks_back(&mut h));
        for size in LookHudSize::ALL {
            h.state_mut().test_settings_mut().look_hud_size = size;
            steps(&mut h, 4);
            h.set_size(crate::look_view::hud_size(size));
            h.state_mut().test_apply(&ctx, UiAction::ReplayFrom(middle));
            steps(&mut h, 40);
            let back = h
                .query_all_by_label("Back to now")
                .next()
                .unwrap_or_else(|| panic!("{} {size:?}: a way back", look.id()));
            back.click();
            steps(&mut h, 4);
            assert!(!looks_back(&mut h), "{} {size:?}", look.id());
        }
    }
}

/// A problem of another chat is shown in that chat; one that is the newest event is now.
#[test]
fn a_problem_is_shown_in_its_own_chat() {
    let data = tempfile::tempdir().expect("tempdir");
    let (mut h, _) = first_of_three(data.path(), LookId::Metro);
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, UiAction::JumpToTool("toolu_1_read".into()));
    steps(&mut h, 4);
    assert_eq!(h.state().test_look_chat().unwrap().as_str(), chat_id(1));
    assert!(looks_back(&mut h));
    assert!(h.query_by_label("Activity panel menu").is_none());

    let call = |id: &str| serde_json::json!({"tool_name": "Bash", "tool_use_id": id, "tool_input": {"command": "false"}, "error": "exit 1"});
    for (event, v) in [
        ("UserPromptSubmit", serde_json::json!({"prompt": "again"})),
        ("PreToolUse", call("bad")),
        ("PostToolUseFailure", call("bad")),
    ] {
        send_claude_hook(&h, &chat_id(0), CHATS[0].1, event, v);
    }
    wait_ingest(&mut h);
    steps(&mut h, 4);
    h.state_mut()
        .test_apply(&ctx, UiAction::JumpToTool("bad".into()));
    steps(&mut h, 4);
    assert!(!looks_back(&mut h), "the newest event is now");
}

/// A feed in a window of its own selects its rows whatever the main window wears.
#[test]
fn a_popped_out_feed_still_selects() {
    use crate::dock_ui::{PanelChange, apply};
    use glassbox_core::layout::PanelId;
    for look in [None, Some(LookId::Metro)] {
        let data = tempfile::tempdir().expect("tempdir");
        let mut h = chats_harness(data.path());
        turn_on_chats(&mut h, 0..1, &[], &[0]);
        h.state_mut().test_update_ui_state(|s| {
            apply(s, PanelChange::PopOut(PanelId::Activity));
        });
        steps(&mut h, 4);
        wear(&mut h, look);
        steps(&mut h, 26);
        let row = h
            .query_all_by(|_| true)
            .find(|n| {
                let label = n.accesskit_node().label();
                label.is_some_and(|l| l.starts_with("Read work/"))
            })
            .expect("the feed's row")
            .rect()
            .center();
        h.hover_at(row);
        h.step();
        h.drag_at(row);
        h.step();
        h.drop_at(row);
        steps(&mut h, 4);
        assert_eq!(h.state().test_selected(), Some("toolu_0_read"), "{look:?}");
        assert!(!looks_back(&mut h), "{look:?}");
    }
}

/// The app's own buttons over a look cover none of its controls.
#[test]
fn the_buttons_over_a_look_cover_no_control() {
    const OURS: [&str; 4] = [
        "Leave full screen",
        "Settings",
        "Open full window",
        "Move HUD",
    ];
    for hud in [false, true] {
        for look in LookId::ALL {
            let data = tempfile::tempdir().expect("tempdir");
            let (mut h, middle) = first_of_three(data.path(), look);
            let ctx = h.ctx.clone();
            if hud {
                h.state_mut().test_set_hud(true);
            } else if let Some(v) = h.input_mut().viewports.get_mut(&egui::ViewportId::ROOT) {
                v.fullscreen = Some(true);
            }
            let sizes = if hud {
                &LookHudSize::ALL[..]
            } else {
                &LookHudSize::ALL[..1]
            };
            for size in sizes {
                h.state_mut().test_settings_mut().look_hud_size = *size;
                steps(&mut h, 6);
                if hud {
                    h.set_size(crate::look_view::hud_size(*size));
                }
                for back in [false, true] {
                    let to = if back {
                        UiAction::ReplayFrom(middle)
                    } else {
                        UiAction::GoLive
                    };
                    h.state_mut().test_apply(&ctx, to);
                    steps(&mut h, 40);
                    let c = h.ctx.content_rect().center();
                    for d in [0.0, 10.0] {
                        h.hover_at(c + vec2(d, 0.0));
                        steps(&mut h, 2);
                    }
                    let ours: Vec<egui::Rect> = OURS[..3]
                        .iter()
                        .filter_map(|l| h.query_by_label(l).map(|n| n.rect()))
                        .collect();
                    assert!(!ours.is_empty(), "{} hud {hud}", look.id());
                    for n in h.query_all_by(|_| true) {
                        let node = n.accesskit_node();
                        let Some(l) = node.label().filter(|l| !OURS.contains(&l.as_str())) else {
                            continue;
                        };
                        for o in &ours {
                            assert!(
                                !n.rect().intersect(*o).is_positive(),
                                "{} hud {hud} {size:?} back {back}: {l:?} {:?} under {o:?}",
                                look.id(),
                                n.rect()
                            );
                        }
                    }
                }
            }
        }
    }
}

/// The preview button comes once the folder's page is found, off the UI thread.
#[test]
fn the_preview_button_follows_the_folder() {
    let data = tempfile::tempdir().expect("tempdir");
    let project = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let cwd = project.path().to_string_lossy().into_owned();
    let v = serde_json::json!({ "prompt": "Make a page", "cwd": cwd });
    send_hook(&h, "s", "UserPromptSubmit", v, glassbox_core::now_ms());
    wait_ingest(&mut h);
    let shows = |h: &mut Harness<'static, GlassBoxApp>, want: bool| {
        let start = std::time::Instant::now();
        loop {
            h.state_mut()
                .test_skip_time(std::time::Duration::from_secs(11));
            steps(h, 2);
            if h.query_by_label("Open the live preview in your browser")
                .is_some()
                == want
            {
                return true;
            }
            if start.elapsed().as_secs() > 5 {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    assert!(shows(&mut h, false));
    std::fs::write(project.path().join("index.html"), "<p>hi").expect("write");
    assert!(shows(&mut h, true), "a page is there");
}

/// The picker with the keyboard: arrows go from card to card and never leave them.
#[test]
fn arrows_stay_in_the_look_picker() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(
        &ctx,
        UiAction::OpenSettingsAt(crate::settings_ui::SettingsSection::Appearance),
    );
    steps(&mut h, 6);
    let names: Vec<&str> = LookSetting::all().map(LookSetting::label).collect();
    let focused = |h: &Harness<'static, GlassBoxApp>| {
        names.iter().position(|n| {
            h.query_all_by_label(n)
                .any(|n| n.accesskit_node().is_focused())
        })
    };
    h.query_all_by_label(names[0]).next().expect("card").focus();
    steps(&mut h, 2);
    use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Enter};
    for (key, to) in [
        (ArrowLeft, 0),
        (ArrowUp, 0),
        (ArrowRight, 1),
        (ArrowDown, 4),
        (ArrowDown, 7),
        (ArrowDown, 7),
        (ArrowRight, 8),
        (ArrowRight, 8),
        (ArrowUp, 5),
    ] {
        h.key_press(key);
        steps(&mut h, 3);
        assert_eq!(focused(&h), Some(to), "{key:?}");
    }
    h.key_press(Enter);
    steps(&mut h, 3);
    assert_eq!(h.state().test_settings().look.label(), names[5]);
}

/// Every look in the app with a graphics device: the full window and the HUD, for review.
#[test]
fn looks_render_in_the_app() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    play_demo(&mut h, Scenario::Code, 1);
    for look in LookId::ALL {
        wear(&mut h, Some(look));
        steps(&mut h, 10);
        save(&mut h, &format!("look_{}_first", look.id()));
        // The baked pictures come from background threads, in real time.
        let start = std::time::Instant::now();
        let mut quiet = 0;
        while quiet < 30 && start.elapsed().as_secs() < 30 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            steps(&mut h, 1);
            quiet = if glassbox_looks::kit::art::drawing() {
                0
            } else {
                quiet + 1
            };
        }
        save(&mut h, &format!("look_{}_1440x900", look.id()));
        assert!(
            h.query_by_label("Timeline").is_some(),
            "{}: drawn",
            look.id()
        );
    }
}
