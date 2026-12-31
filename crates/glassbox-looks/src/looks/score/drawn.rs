//! Checks on the look as it is really drawn, without a window: what covers what, and presses.

use egui::{Pos2, Rect, Vec2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use glassbox_core::event::Event;
use glassbox_core::model::Model;

use super::full::seen;
use crate::demo::{self, Scene};
use crate::{Host, HostInput, HostOutput, LookAction, LookId, OptVal, Opts};

struct App {
    host: Host,
    model: Model,
    scene: Scene,
    opts: Opts,
    hud: bool,
    t: f64,
    dt: f64,
    /// Everything it asked for so far.
    asked: Vec<LookAction>,
}

fn harness(
    scene: Scene,
    events: &[Event],
    t: f64,
    hud: bool,
    size: Vec2,
    opts: Opts,
) -> Harness<'static, App> {
    let look = LookId::Score;
    Harness::builder()
        // The harness keeps a margin of 8 around.
        .with_size(size + vec2(16.0, 16.0))
        .with_step_dt(1.0 / 30.0)
        .allow_missing_glyphs()
        .with_context_setup(move |ctx| {
            let mut defs = egui::FontDefinitions::default();
            crate::kit::text::add_fonts(&mut defs, look.faces());
            ctx.set_fonts(defs);
        })
        .build_ui_state(
            |ui, a: &mut App| {
                a.t += a.dt;
                let out: HostOutput = a
                    .host
                    .ui(
                        ui,
                        ui.max_rect(),
                        &HostInput {
                            live: &a.model,
                            shown: &a.model,
                            session: &a.scene.session(),
                            opts: &a.opts,
                            now_ms: demo::ms(a.t),
                            time: ui.input(|i| i.time),
                            replay: None,
                            reduce_motion: false,
                            gpu: None,
                            opacity: 1.0,
                            hud: a.hud,
                        },
                    )
                    .unwrap_or_default();
                a.asked.extend(out.actions);
            },
            App {
                host: Host::new(look),
                model: demo::model_at(events, t),
                scene,
                opts,
                hud,
                t,
                dt: 1.0 / 30.0,
                asked: Vec::new(),
            },
        )
}

fn press(h: &mut Harness<'static, App>, at: Pos2) -> bool {
    h.state_mut().asked.clear();
    h.hover_at(at);
    h.step();
    h.drag_at(at);
    h.step();
    h.drop_at(at);
    h.step();
    h.state().asked == [LookAction::OpenChat]
}

fn opts(v: &[(&str, &str)]) -> Opts {
    let mut o = Opts::default();
    for (k, v) in v {
        o.0.insert((*k).into(), OptVal::Text((*v).into()));
    }
    o
}

#[test]
fn the_sign_never_covers_the_question_or_the_button() {
    let full = [
        (1440.0, 818.0),
        (1280.0, 640.0),
        (640.0, 420.0),
        (900.0, 1100.0),
        (2200.0, 900.0),
        (720.0, 480.0),
    ];
    let hud = [
        (460.0, 150.0),
        (460.0, 60.0),
        (520.0, 300.0),
        (380.0, 260.0),
        (300.0, 100.0),
    ];
    let mut signs = 0;
    for (scene, t) in [(Scene::Asks, 8.0), (Scene::Harbor, 44.0)] {
        let events = scene.events();
        for (small, sizes) in [(false, &full[..]), (true, &hud[..])] {
            for (w, h) in sizes {
                for o in [
                    opts(&[]),
                    opts(&[("stave", "straight"), ("text", "large")]),
                    opts(&[("words", "italic"), ("text", "small")]),
                ] {
                    let about = format!("{scene:?} at {w} x {h}, {o:?}");
                    let mut hs = harness(scene, &events, t - 1.0, small, vec2(*w, *h), o);
                    seen::take();
                    // While it arrives and calls, and once it stands still.
                    let mut last = None;
                    for _ in 0..40 {
                        hs.step();
                        let now = seen::take();
                        let of = |what: &str| -> Vec<Rect> {
                            now.iter().filter(|s| s.0 == what).map(|s| s.1).collect()
                        };
                        let button = of("button");
                        for s in of("sign") {
                            signs += 1;
                            for q in of("question").iter().chain(&button) {
                                assert!(!s.intersects(*q), "{about}: the sign {s:?} is on {q:?}");
                            }
                        }
                        last = button.first().copied().or(last);
                    }
                    assert!(last.is_some(), "{about}: no button");
                    // It can be pressed anywhere: nothing else lies over it.
                    let r = hs.get_by_label("Open chat").rect();
                    assert!(r.width() > 60.0 && r.height() > 20.0, "{about}: {r:?}");
                    assert!(
                        r.right() <= *w + 8.0 && r.bottom() <= *h + 8.0,
                        "{about}: {r:?}"
                    );
                    for at in [r.center(), r.min + vec2(9.0, 9.0), r.max - vec2(9.0, 9.0)] {
                        assert!(
                            press(&mut hs, at),
                            "{about}: a press at {at:?} of {r:?} is lost"
                        );
                    }
                }
            }
        }
    }
    assert!(signs > 500, "the sign was seen only {signs} times");
}

#[test]
fn odd_sizes_draw() {
    for scene in [Scene::Asks, Scene::Messy, Scene::Fresh] {
        let events = scene.events();
        for (w, h) in [
            (1.0, 1.0),
            (40.0, 20.0),
            (150.0, 40.0),
            (300.0, 200.0),
            (200.0, 900.0),
            (3000.0, 300.0),
        ] {
            for hud in [false, true] {
                let mut hs = harness(scene, &events, 7.8, hud, vec2(w, h), Opts::default());
                for _ in 0..12 {
                    hs.step();
                }
            }
        }
    }
}

/// What all pictures held for drawing take, fonts included.
fn textures(h: &Harness<'static, App>) -> usize {
    let m = h.ctx.tex_manager();
    let m = m.read();
    m.allocated().map(|(_, t)| t.bytes_used()).sum()
}

#[test]
fn it_keeps_little_however_long_it_runs() {
    let events = Scene::Long.events();
    let mut o = Opts::default();
    o.0.insert("text".into(), OptVal::Text("large".into()));
    for (hud, size) in [(false, vec2(1440.0, 900.0)), (true, vec2(460.0, 150.0))] {
        for scale in [1.0, 1.5, 2.0] {
            let mut hs = harness(Scene::Long, &events, 60.0, hud, size, o.clone());
            hs.set_pixels_per_point(scale);
            for t in [60.0, 300.0, 900.0] {
                hs.state_mut().model = demo::model_at(&events, t);
                hs.state_mut().t = t;
                for _ in 0..8 {
                    hs.step();
                }
            }
            let bytes = textures(&hs);
            println!("hud={hud} scale={scale}: {} KB", bytes / 1024);
            assert!(bytes < 36 << 20, "hud={hud} scale={scale}: {bytes} bytes");
            // Dragging the edge of the window keeps nothing for every size it had.
            for i in 0..50u8 {
                let k = 0.7 + 0.006 * f32::from(i);
                hs.set_size(size * k + vec2(16.0, 16.0));
                hs.step();
            }
            hs.set_size(size);
            hs.step();
            let after = textures(&hs);
            assert!(after < 36 << 20, "{bytes} grew to {after}");
            println!("  after 50 sizes: {} KB", after / 1024);
        }
    }
}

#[test]
fn what_waits_for_a_yes_is_not_said_to_run() {
    use super::full::past;
    let s = super::plan::tests::story(Scene::Asks, 8.0, crate::story::Scope::Task);
    let i = s
        .needs
        .as_ref()
        .and_then(|n| n.step)
        .expect("a step that waits");
    assert_eq!(past(&s, i, &s.steps[i]), "Wants to run");
    let s = super::plan::tests::story(Scene::Harbor, 32.0, crate::story::Scope::Task);
    let run = |s: &crate::story::Step| s.open() && s.kind == crate::story::Kind::Run;
    let i = s.steps.iter().position(run).expect("a command");
    assert_eq!(past(&s, i, &s.steps[i]), "Running");
}

/// Every try is laid out and kept for the frame: a try for each letter fills the memory when an
/// agent gives a text where a path belongs.
#[test]
fn a_very_long_name_is_shortened_in_a_few_tries() {
    use super::full::name_in;
    use super::words::{ITALIC_BOLD, Type};
    let name = format!("{}.ts", "letters".repeat(300));
    let ctx = egui::Context::default();
    let mut defs = egui::FontDefinitions::default();
    crate::kit::text::add_fonts(&mut defs, LookId::Score.faces());
    ctx.set_fonts(defs);
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        let area = Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0));
        let ty = Type {
            p: ui.painter(),
            st: crate::kit::Stage::fit(ui, area, 1440.0, 900.0),
            small: 1.0,
        };
        for (max, least) in [(400.0, 20), (90.0, 6)] {
            let short = name_in(&ty, &name, ITALIC_BOLD, 21.0, max);
            assert!(ty.width(&short, ITALIC_BOLD, 21.0) <= max, "{short}");
            assert!(short.ends_with(".ts") && short.chars().count() >= least);
        }
        assert_eq!(name_in(&ty, "a.ts", ITALIC_BOLD, 21.0, 400.0), "a.ts");
        let tries = ui.fonts(|f| f.num_galleys_in_cache());
        assert!(tries < 60, "{tries} tries");
    });
    out.textures_delta.clear();
}
