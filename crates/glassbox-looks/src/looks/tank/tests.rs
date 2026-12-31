//! What the tank says and does, without a graphics device: the texts it draws are read back.

use egui::{Rect, Vec2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use glassbox_core::event::{Event, SessionKey};
use glassbox_core::model::Model;

use super::{card, full, settle};
use crate::demo::{self, Scene};
use crate::host::{Host, HostInput, HostOutput};
use crate::kit::text::add_fonts;
use crate::looks::LookId;
use crate::options::Opts;

struct App {
    host: Host,
    events: Vec<Event>,
    model: Model,
    session: SessionKey,
    hud: bool,
    /// Where to draw; the whole window when none.
    rect: Option<Rect>,
    fed: f64,
    t: f64,
    out: HostOutput,
}

type H = Harness<'static, App>;

fn open(scene: Scene, t: f64, size: Vec2, hud: bool) -> H {
    let events = scene.events();
    let app = App {
        host: Host::new(LookId::Tank),
        model: demo::model_at(&events, t),
        events,
        session: scene.session(),
        hud,
        rect: None,
        fed: t,
        t,
        out: HostOutput::default(),
    };
    let mut h = Harness::builder()
        .with_size(size)
        .with_max_steps(1_000_000)
        .with_step_dt(1.0 / 30.0)
        .allow_missing_glyphs()
        .with_context_setup(|ctx| {
            let mut defs = egui::FontDefinitions::default();
            add_fonts(&mut defs, LookId::Tank.faces());
            ctx.set_fonts(defs);
        })
        .build_ui_state(
            |ui, a: &mut App| {
                demo::feed(&mut a.model, &a.events, a.fed, a.t);
                a.fed = a.fed.max(a.t);
                let input = HostInput {
                    live: &a.model,
                    shown: &a.model,
                    session: &a.session,
                    opts: &Opts::default(),
                    now_ms: demo::ms(a.t),
                    time: ui.input(|i| i.time),
                    replay: None,
                    reduce_motion: false,
                    gpu: None,
                    opacity: 1.0,
                    hud: a.hud,
                };
                let r = a.rect.unwrap_or_else(|| ui.max_rect());
                a.out = a.host.ui(ui, r, &input).unwrap_or_default();
            },
            app,
        );
    for _ in 0..45 {
        h.step();
    }
    h
}

/// Every text on screen, and whether some of it is cut.
fn texts(h: &H) -> Vec<(String, bool)> {
    fn read(s: &egui::Shape, v: &mut Vec<(String, bool)>) {
        match s {
            egui::Shape::Text(t) => v.push((t.galley.text().to_owned(), t.galley.elided)),
            egui::Shape::Vec(l) => l.iter().for_each(|s| read(s, v)),
            _ => {}
        }
    }
    let mut v = Vec::new();
    for s in &h.output().shapes {
        read(&s.shape, &mut v);
    }
    v
}

fn says(h: &H, s: &str) -> bool {
    texts(h).iter().any(|(t, _)| t.contains(s))
}

const FULL: Vec2 = vec2(1440.0, 818.0);

#[test]
fn a_long_command_is_there_to_read_in_full() {
    for size in [FULL, vec2(1280.0, 640.0), vec2(900.0, 1100.0)] {
        let h = open(Scene::Asks, 8.0, size, false);
        let end = "sudo systemctl reload nginx'";
        let whole = texts(&h)
            .iter()
            .any(|(t, cut)| t.starts_with("npm run build") && t.ends_with(end) && !cut);
        assert!(whole, "{size:?}: {:?}", texts(&h));
        assert!(says(&h, "Allow this command?"));
        assert!(says(&h, "keeping the release before it"), "{size:?}");
        h.get_by_label("Open chat");
    }
}

#[test]
fn the_card_beside_the_question_does_not_repeat_it() {
    let h = open(Scene::Asks, 8.0, FULL, false);
    assert!(says(&h, "Waiting for you"));
    assert!(says(&h, "Read staging.sh"), "{:?}", texts(&h));
    assert!(!says(&h, "Running"));
}

#[test]
fn no_change_is_not_written_as_a_zero() {
    for (scene, t) in [(Scene::Messy, 12.0), (Scene::Failed, 22.0)] {
        for (size, hud) in [(FULL, false), (vec2(460.0, 150.0), true)] {
            let h = open(scene, t, size, hud);
            assert!(!says(&h, "\u{2212}0") && !says(&h, "+0"), "{:?}", texts(&h));
        }
    }
}

#[test]
fn a_quiet_session_is_not_said_to_read() {
    let h = open(Scene::Quiet, 100.0, FULL, false);
    assert!(says(&h, "Quiet"));
    assert!(says(&h, "Last step"));
    assert!(
        !texts(&h).iter().any(|(t, _)| t == "Reading"),
        "{:?}",
        texts(&h)
    );
}

#[test]
fn a_question_just_asked_has_not_ended() {
    let h = open(Scene::Tiny, 1.0, FULL, false);
    assert!(says(&h, "Thinking"));
    assert!(!says(&h, "Ended"), "{:?}", texts(&h));
    let h = open(Scene::Tiny, 5.0, FULL, false);
    assert!(!says(&h, "0 steps"), "{:?}", texts(&h));
}

#[test]
fn a_finished_list_leaves_no_place_empty() {
    let h = open(Scene::Harbor, 62.0, FULL, false);
    // Twenty rows, eighteen places.
    assert!(says(&h, "2 earlier"), "{:?}", texts(&h));
}

#[test]
fn two_files_of_one_name_are_told_apart() {
    let h = open(Scene::Long, 300.0, FULL, false);
    let places = ["api", "server", "tests", "store", "forms", "ui"];
    let told = texts(&h)
        .iter()
        .filter(|(t, _)| places.iter().any(|p| t.ends_with(&format!("  {p}"))))
        .count();
    assert!(told > 2, "{:?}", texts(&h));
}

#[test]
fn a_chosen_tab_does_not_outlive_the_helpers() {
    let mut h = open(Scene::Harbor, 21.0, FULL, false);
    h.get_by_label("Show what Tests works on").click();
    h.step();
    h.step();
    assert!(says(&h, "tests/toggle.test.tsx"), "{:?}", texts(&h));
    h.state_mut().t = 62.0;
    for _ in 0..45 {
        h.step();
    }
    assert!(says(&h, "Finished"));
    assert!(says(&h, "Last test"), "{:?}", texts(&h));
}

#[test]
fn the_agent_on_show_always_has_a_tab() {
    let few = |l: &[usize]| l.len() <= 3;
    assert_eq!(card::tabs(&[1, 2, 3, 4, 5], 5, few), [0, 1, 5]);
    assert_eq!(card::tabs(&[1, 2], 2, few), [0, 1, 2]);
    assert!(card::tabs(&[1, 2, 3], 3, |_| false).contains(&3));
}

#[test]
fn strange_sizes_do_not_panic() {
    let at = |w: f32, h: f32| Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h));
    let odd = [
        at(0.0, 0.0),
        at(1.0, 900.0),
        at(420.0, 300.0),
        at(421.0, 2000.0),
        at(4000.0, 301.0),
        at(-20.0, 50.0),
    ];
    for hud in [false, true] {
        for (scene, t) in [(Scene::Asks, 8.0), (Scene::Long, 60.0)] {
            let mut h = open(scene, t, vec2(500.0, 300.0), hud);
            for r in odd {
                h.state_mut().rect = Some(r);
                h.step();
                h.step();
            }
        }
    }
}

#[test]
fn limits_that_cross_do_not_panic() {
    assert!((full::within(5.0, 1.0, 9.0) - 5.0).abs() < 1e-6);
    assert!((full::within(5.0, 8.0, 2.0) - 8.0).abs() < 1e-6);
    assert!((full::within(f32::NAN, 1.0, 2.0) - 1.0).abs() < 2.0);
}

#[test]
fn a_window_being_resized_takes_no_new_memory() {
    let has = Some((800, 400));
    assert_eq!(settle(None, (800, 400), 0.0), Ok((800, 400)));
    assert_eq!(settle(has, (800, 400), 0.0), Ok((800, 400)));
    let (size, wait) = settle(has, (810, 400), 0.05).unwrap_err();
    assert_eq!(size, (800, 400));
    assert!(wait > 0.0 && wait < 0.3);
    assert_eq!(settle(has, (810, 400), 0.25), Ok((810, 400)));
    // Too far off to stretch.
    assert_eq!(settle(has, (300, 400), 0.0), Ok((300, 400)));
}

#[test]
fn it_stands_still_when_the_work_is_done() {
    let mut h = open(Scene::Harbor, 62.0, FULL, false);
    for _ in 0..200 {
        h.step();
    }
    assert!(h.state().out.next.is_none(), "{:?}", h.state().out.next);
}
