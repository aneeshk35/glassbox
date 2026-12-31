//! What the town must say, checked on the words it draws: no window and no graphics device.

use std::sync::Arc;

use egui::{Galley, Shape, Vec2, vec2};
use egui_kittest::Harness;

use glassbox_core::event::Event;

use super::{BOARD_PIXELS, PIXELS, QUAY_PIXELS};
use crate::demo::{self, Scene};
use crate::{Host, HostInput, LookId, OptVal, Opts};

/// Every text the look draws at second `t` of `scene`.
fn words(scene: Scene, t: f64, hud: bool, size: Vec2, opts: &[(&str, &str)]) -> Vec<Arc<Galley>> {
    drawn(&scene.events(), scene, t, hud, size, opts)
}

fn drawn(
    events: &[Event],
    scene: Scene,
    t: f64,
    hud: bool,
    size: Vec2,
    opts: &[(&str, &str)],
) -> Vec<Arc<Galley>> {
    let mut host = Host::new(LookId::Town);
    // The last two seconds are played, so what just ended is still on show.
    let (mut at, mut fed) = (t - 2.0, t - 2.0);
    let mut model = demo::model_at(events, at);
    let events = events.to_vec();
    let session = scene.session();
    let mut own = Opts::default();
    for (k, v) in opts {
        own.0.insert((*k).to_owned(), OptVal::Text((*v).to_owned()));
    }
    let mut h = Harness::builder()
        .with_size(size)
        .with_step_dt(0.1)
        .with_max_steps(1_000_000)
        .allow_missing_glyphs()
        .with_context_setup(|ctx| {
            let mut defs = egui::FontDefinitions::default();
            crate::kit::text::add_fonts(&mut defs, LookId::Town.faces());
            ctx.set_fonts(defs);
        })
        .build_ui(move |ui| {
            at = (at + 0.1).min(t);
            demo::feed(&mut model, &events, fed, at);
            fed = at;
            let input = HostInput {
                live: &model,
                shown: &model,
                session: &session,
                opts: &own,
                now_ms: demo::ms(at),
                time: ui.input(|i| i.time),
                replay: None,
                reduce_motion: false,
                gpu: None,
                opacity: 1.0,
                hud,
            };
            let _ = host.ui(ui, ui.max_rect(), &input);
        });
    h.run_steps(25);
    let mut all = Vec::new();
    for s in &h.output().shapes {
        gather(&s.shape, &mut all);
    }
    all
}

fn gather(s: &Shape, all: &mut Vec<Arc<Galley>>) {
    match s {
        Shape::Text(t) => all.push(t.galley.clone()),
        Shape::Vec(v) => v.iter().for_each(|s| gather(s, all)),
        _ => {}
    }
}

/// Whether some text says all of `what`, uncut.
fn says(all: &[Arc<Galley>], what: &str) -> bool {
    all.iter().any(|g| g.text().contains(what) && !g.elided)
}

const FULL: Vec2 = vec2(1440.0, 818.0);
const HUD: Vec2 = vec2(460.0, 150.0);

#[test]
fn the_whole_command_is_there_to_read() {
    for size in [FULL, vec2(1280.0, 640.0), vec2(900.0, 1100.0)] {
        let all = words(Scene::Asks, 8.0, false, size, &[]);
        assert!(says(&all, "systemctl reload nginx"), "cut at {size}");
        assert!(says(&all, "keeping the release before it"), "{size}");
    }
}

#[test]
fn the_longest_command_fits_the_board() {
    // About 600 letters, the most a story carries.
    let text = serde_json::to_string(&Scene::Asks.events()).unwrap();
    let much = format!("npm run build --{}", " --define APP_REGION=eu-1".repeat(10));
    let text = text.replace("npm run build --", &much);
    let events: Vec<Event> = serde_json::from_str(&text).unwrap();
    let all = drawn(&events, Scene::Asks, 8.0, false, FULL, &[]);
    assert!(all.iter().any(|g| g.text().matches("eu-1").count() == 10));
    assert!(says(&all, "systemctl reload nginx"));
}

#[test]
fn a_failed_task_says_what_went_wrong() {
    let all = words(Scene::Failed, 25.0, false, FULL, &[]);
    assert!(says(&all, "The database is not running"));
    assert!(says(&all, "ECONNREFUSED"));
    // With room for one line of output it is the one that says why.
    let all = words(Scene::Failed, 25.0, false, vec2(640.0, 420.0), &[]);
    assert!(all.iter().any(|g| g.text().contains("Error: connect")));
    let all = words(Scene::Failed, 25.0, true, HUD, &[]);
    assert!(says(&all, "could not move the invoices."));
}

#[test]
fn a_quiet_session_says_so() {
    for (hud, size) in [(false, FULL), (true, HUD)] {
        let all = words(Scene::Quiet, 100.0, hud, size, &[]);
        assert!(says(&all, "Nothing new for over a minute"), "hud {hud}");
        assert!(all.iter().any(|g| g.text().contains("worker.ts")));
        assert!(!all.iter().any(|g| g.text() == "Thinking"));
    }
}

#[test]
fn helpers_of_a_stopped_task_are_not_called_done() {
    let all = words(Scene::Messy, 40.5, false, FULL, &[]);
    assert!(all.iter().any(|g| g.text().contains("has stopped")));
    assert!(!all.iter().any(|g| g.text().contains("is done")));
}

#[test]
fn no_text_is_too_small() {
    let scenes = [
        (Scene::Harbor, 20.0),
        (Scene::Harbor, 45.0),
        (Scene::Harbor, 62.0),
        (Scene::Long, 900.0),
        (Scene::Messy, 30.0),
        (Scene::Failed, 25.0),
        (Scene::Asks, 8.0),
    ];
    for (scene, t) in scenes {
        for (hud, size) in [
            (false, FULL),
            (false, vec2(640.0, 420.0)),
            (false, vec2(700.0, 900.0)),
            (true, HUD),
            (true, vec2(460.0, 60.0)),
        ] {
            for g in words(scene, t, hud, size, &[("text", "small")]) {
                for s in &g.job.sections {
                    let at = s.format.font_id.size;
                    assert!(
                        at > 10.98,
                        "{at} points: {:?} in {scene:?} at {size}",
                        g.text()
                    );
                }
            }
        }
    }
}

#[test]
fn the_textures_stay_small_at_any_size() {
    for ppp in [1.0, 1.5, 2.0, 3.0] {
        for size in [vec2(1440.0, 800.0), vec2(3840.0, 2000.0)] {
            let (w, h) = crate::kit::gpu::pixels(size, ppp, PIXELS.0);
            let px = (w * h) as f32;
            // Colour, four samples of it, four of a two-byte depth; the half-size mirror.
            let town = px * (4.0 + 16.0 + 8.0) + px / 4.0 * 6.0;
            let wood = (BOARD_PIXELS + QUAY_PIXELS) * 1.0e6 * 4.0;
            let shadow = 1024.0 * 1024.0 * 2.0;
            assert!(
                town + wood + shadow < 45.0e6,
                "{} bytes",
                town + wood + shadow
            );
        }
    }
}
