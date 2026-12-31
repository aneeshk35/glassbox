//! Pictures from Blender inside the app: in the Scene panel, beside a 3D scene, and as a card
//! over a look. The renders are drawn here; nothing runs Blender. PNGs for review when
//! `GLASSBOX_UI_SNAPSHOT_DIR` is set.

use super::*;
use crate::pictures_ui::tests::png_of;
use crate::settings::LookSetting;
use glassbox_core::protocol::{Envelope, Source};
use glassbox_looks::LookId;
use serde_json::json;

fn shows(h: &Harness<'static, GlassBoxApp>, label: &str) -> bool {
    h.query_by_label(label).is_some()
}

/// Saves a render of a night skyline, `lit` windows brighter, and reports it as a Blender call
/// in `session` would.
fn render(
    h: &mut Harness<'static, GlassBoxApp>,
    dir: &std::path::Path,
    session: &str,
    name: &str,
    lit: u8,
) {
    let (w, height) = (960_u32, 540_u32);
    let png = png_of(w, height, |x, y| {
        let tower = x / 60;
        let top = 120 + (tower * 7919 % 260);
        let window = x % 60 > 6 && x % 12 < 7 && y % 16 < 9;
        match (y > top && x % 60 > 4, window) {
            (true, true) if (x / 12 * 31 + y / 16 * 17) % 5 < 2 => [255, 200 - lit, 90 + lit],
            (true, _) => [28, 34, 52],
            #[allow(clippy::cast_possible_truncation)]
            _ => [70 + (y / 6) as u8, 60, 110],
        }
    });
    let path = dir.join(name);
    std::fs::write(&path, png).expect("write the render");
    let id = format!("render-{name}");
    let code = format!(
        "import bpy\nbpy.context.scene.render.filepath = r'{}'\nbpy.ops.render.render(write_still=True)",
        path.display()
    );
    for (event, response) in [("PreToolUse", json!(null)), ("PostToolUse", json!("done"))] {
        h.state().test_send(Envelope::new(
            Source::Demo,
            json!({"hook_event_name": event, "session_id": session, "tool_use_id": id,
                "tool_name": "mcp__blender__execute_blender_code",
                "tool_input": {"code": code}, "tool_response": response}),
        ));
    }
    wait_ingest(h);
}

/// Steps until the picture's thread has handed it over.
fn drawn(h: &mut Harness<'static, GlassBoxApp>) {
    for _ in 0..200 {
        h.step();
        if h.state_mut().test_pictures().is_settled() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    for _ in 0..4 {
        h.step();
    }
}

#[test]
fn a_blender_render_shows_in_the_scene_panel() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let out = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    play_demo(&mut h, Scenario::Code, 1);
    render(&mut h, out.path(), "demo-snapshot", "sky one.png", 0);
    render(&mut h, out.path(), "demo-snapshot", "sky two.png", 60);
    focus_scene(&mut h);
    drawn(&mut h);
    save(&mut h, "pictures_panel_1440x900");
    assert!(shows(&h, "picture from Blender: sky two.png"));

    h.get_by_label("Previous picture").click();
    drawn(&mut h);
    assert!(shows(&h, "picture from Blender: sky one.png"));
    // A new render does not take over while an older one is looked at.
    render(&mut h, out.path(), "demo-snapshot", "sky three.png", 90);
    drawn(&mut h);
    assert!(shows(&h, "picture from Blender: sky one.png"));
    for _ in 0..2 {
        h.get_by_label("Next picture").click();
        drawn(&mut h);
    }
    assert!(shows(&h, "picture from Blender: sky three.png"));

    for s in SHAPES.iter().filter(|s| !s.name.starts_with("hud_")) {
        resize(&mut h, s);
        focus_scene(&mut h);
        drawn(&mut h);
        save(&mut h, &format!("pictures_panel_{}", s.name));
    }
    h.state().test_send(Envelope::new(
        Source::Demo,
        json!({"hook_event_name": "Stop", "session_id": "demo-snapshot"}),
    ));
    wait_ingest(&mut h);
    settle_idle(&mut h, "a picture on show costs no frames");
}

#[test]
fn a_scene_and_pictures_share_the_panel() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let out = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    play_demo(&mut h, Scenario::Code, 1);
    send_scene(
        &h,
        json!([{"op": "add", "id": "first", "shape": {"kind": "box", "size": [2, 6, 2]}}]),
    );
    wait_ingest(&mut h);
    render(&mut h, out.path(), "demo-snapshot", "sky.png", 0);
    focus_scene(&mut h);
    drawn(&mut h);
    let picture = "picture from Blender: sky.png";
    assert!(shows(&h, picture), "what came last");
    save(&mut h, "pictures_beside_scene");
    h.get_by_label("Show the 3D scene").click();
    drawn(&mut h);
    assert!(!shows(&h, picture));
    h.get_by_label("Show the pictures from Blender").click();
    drawn(&mut h);
    assert!(shows(&h, picture));
    send_scene(
        &h,
        json!([{"op": "add", "id": "new", "shape": {"kind": "box", "size": [1, 1, 1]}}]),
    );
    wait_ingest(&mut h);
    drawn(&mut h);
    assert!(!shows(&h, picture), "the scene changed last");
}

#[test]
fn a_picture_lies_over_every_look() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let out = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    play_demo(&mut h, Scenario::Code, 1);
    render(&mut h, out.path(), "demo-snapshot", "sky.png", 0);
    let (open, shrink) = (
        "Open picture from Blender: sky.png",
        "Shrink picture from Blender: sky.png",
    );
    for look in LookId::ALL {
        h.state_mut().test_settings_mut().look = LookSetting(Some(look));
        for _ in 0..4 {
            h.step();
        }
        drawn(&mut h);
        save(&mut h, &format!("pictures_look_{}", look.id()));
        h.get_by_label(open).click();
        drawn(&mut h);
        assert!(shows(&h, shrink), "{}", look.id());
        if look == LookId::ALL[0] {
            save(&mut h, "pictures_look_open");
        }
        h.get_by_label(shrink).click();
        drawn(&mut h);
        assert!(shows(&h, open), "{}", look.id());
    }
    h.get_by_label("Close the picture").click();
    drawn(&mut h);
    assert!(!shows(&h, open), "closed");
    render(&mut h, out.path(), "demo-snapshot", "next.png", 40);
    drawn(&mut h);
    assert!(
        shows(&h, "Open picture from Blender: next.png"),
        "a new picture brings the card back"
    );
    // Nothing lies over a question for the user.
    for (event, extra) in [
        ("PreToolUse", json!({"tool_use_id": "ask"})),
        ("PermissionRequest", json!({})),
    ] {
        let mut p = json!({"hook_event_name": event, "session_id": "demo-snapshot",
            "tool_name": "Bash", "tool_input": {"command": "rm build"}});
        p.as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("object").clone());
        h.state().test_send(Envelope::new(Source::Demo, p));
    }
    wait_ingest(&mut h);
    drawn(&mut h);
    assert!(h.query_by_label("Open chat").is_some());
    assert!(!shows(&h, "Open picture from Blender: next.png"));
}

/// The card over a look takes what the pointer does on it, follows the newest picture when small,
/// stays closed across a look back, and closing it in one chat is not closing it in another. What
/// is not on show is not kept.
#[test]
fn the_card_keeps_to_itself() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let out = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    play_demo(&mut h, Scenario::Code, 1);
    h.state_mut().test_settings_mut().look = LookSetting(Some(LookId::ALL[0]));
    render(&mut h, out.path(), "demo-snapshot", "one.png", 0);
    render(&mut h, out.path(), "demo-snapshot", "two.png", 40);
    drawn(&mut h);
    h.get_by_label("Open picture from Blender: two.png").click();
    drawn(&mut h);
    // The arrow at the end of the row does nothing, and does not reach the card.
    h.get_by_label("Next picture").click();
    drawn(&mut h);
    let next = h.get_by_label("Next picture").rect().center();
    h.hover_at(next);
    h.drag_at(next);
    h.drop_at(next);
    drawn(&mut h);
    assert!(shows(&h, "Shrink picture from Blender: two.png"));
    h.get_by_label("Previous picture").click();
    drawn(&mut h);
    h.get_by_label("Shrink picture from Blender: one.png")
        .click();
    drawn(&mut h);
    assert!(
        shows(&h, "Open picture from Blender: two.png"),
        "small, it follows the newest"
    );
    assert!(h.state_mut().test_pictures().holds());
    h.get_by_label("Close the picture").click();
    drawn(&mut h);
    assert!(!shows(&h, "Open picture from Blender: two.png"));
    assert!(!h.state_mut().test_pictures().holds(), "let go of");
    // Another chat and back: still closed.
    h.state_mut().test_pictures().leave();
    drawn(&mut h);
    assert!(!shows(&h, "Open picture from Blender: two.png"));
    render(&mut h, out.path(), "demo-snapshot", "three.png", 80);
    drawn(&mut h);
    assert!(shows(&h, "Open picture from Blender: three.png"));
}

/// The small card in a long chat, whose steps fill the looks: it stays off the headlines.
#[test]
fn a_picture_over_a_long_chat() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let out = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1511.0, 812.0, 1.0, data.path());
    play_demo(&mut h, Scenario::Code, 1);
    render(&mut h, out.path(), "demo-snapshot", "sky.png", 0);
    let t0 = glassbox_core::now_ms().saturating_sub(300_000);
    for i in 0..60_u64 {
        send_call(
            &h,
            "demo-snapshot",
            &format!("s{i}"),
            (
                "Bash",
                json!({"command": format!("bash C:/work/skyline/scripts/check-{i}.sh --all --then report")}),
            ),
            t0 + i * 4_000,
            Some((2_000, None)),
        );
    }
    wait_ingest(&mut h);
    for look in LookId::ALL {
        h.state_mut().test_settings_mut().look = LookSetting(Some(look));
        for size in [[1511.0, 812.0], [1920.0, 1040.0], [1000.0, 700.0]] {
            h.set_size(size.into());
            for _ in 0..4 {
                h.step();
            }
            drawn(&mut h);
            assert!(
                shows(&h, "Open picture from Blender: sky.png"),
                "{}",
                look.id()
            );
            let at = h
                .get_by_label("Open picture from Blender: sky.png")
                .rect()
                .center();
            assert!(at.y > size[1] * 0.3, "{} at {size:?}: {at:?}", look.id());
            save(&mut h, &format!("pictures_long_{}_{}", look.id(), size[0]));
        }
    }
}
