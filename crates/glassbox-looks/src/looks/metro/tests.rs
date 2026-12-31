//! What went wrong once and must not again.

use std::cell::RefCell;
use std::rc::Rc;

use egui::{Color32, Rect, Shape, Vec2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::draw;
use super::sign;
use crate::demo::{self, Scene};
use crate::story::{Kind, Needs};
use crate::{Host, HostInput, LookAction, LookId, OptVal, Opts};

fn harness(size: Vec2, ui: impl FnMut(&mut egui::Ui) + 'static) -> Harness<'static> {
    harness_at(size, 1.0, ui)
}

fn harness_at(size: Vec2, scale: f32, ui: impl FnMut(&mut egui::Ui) + 'static) -> Harness<'static> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(scale)
        .with_step_dt(1.0 / 60.0)
        .allow_missing_glyphs()
        .with_context_setup(|ctx| {
            let mut defs = egui::FontDefinitions::default();
            crate::kit::text::add_fonts(&mut defs, super::FACES);
            ctx.set_fonts(defs);
        })
        .build_ui(ui);
    // As on a real graphics device.
    h.input_mut().max_texture_side = Some(16_384);
    h.run_steps(4);
    h
}

/// The look at second `t`, or looking back to `back` from there.
fn show(
    scene: Scene,
    t: f64,
    back: Option<f64>,
    size: (f32, f32),
    hud: bool,
    opts: &[(&str, &str)],
) -> Harness<'static> {
    show_and_ask(scene, t, back, size, hud, opts).0
}

/// Like [`show`]; what the look asks for lands in the list.
fn show_and_ask(
    scene: Scene,
    t: f64,
    back: Option<f64>,
    size: (f32, f32),
    hud: bool,
    opts: &[(&str, &str)],
) -> (Harness<'static>, Rc<RefCell<Vec<LookAction>>>) {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let asks = asked.clone();
    let live = Rc::new(demo::model_at(&scene.events(), t));
    let shown = Rc::new(demo::model_at(&scene.events(), back.unwrap_or(t)));
    let session = scene.session();
    let mut host = Host::new(LookId::Metro);
    let opts = Opts(
        opts.iter()
            .map(|(k, v)| ((*k).to_owned(), OptVal::Text((*v).to_owned())))
            .collect(),
    );
    let mut frames = 0;
    let mut h = harness(vec2(size.0, size.1), move |ui| {
        // The fonts are there from the second frame on, and names are measured once.
        frames += 1;
        if frames < 3 {
            return;
        }
        let input = HostInput {
            live: &live,
            shown: &shown,
            session: &session,
            opts: &opts,
            now_ms: demo::ms(back.unwrap_or(t)),
            time: ui.input(|i| i.time),
            replay: back.map(|_| false),
            reduce_motion: false,
            gpu: None,
            opacity: 1.0,
            hud,
        };
        if let Some(out) = host.ui(ui, ui.max_rect(), &input) {
            asks.borrow_mut().extend(out.actions);
        }
    });
    h.run_steps(3);
    (h, asked)
}

/// Every piece of text on screen: its words, its place and its smallest letters.
fn words(h: &Harness) -> Vec<(String, Rect, f32)> {
    fn walk(s: &Shape, out: &mut Vec<(String, Rect, f32)>) {
        match s {
            Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            Shape::Text(t) if !t.galley.text().trim().is_empty() => out.push((
                t.galley.text().to_owned(),
                t.galley.rect.translate(t.pos.to_vec2()),
                t.galley
                    .job
                    .sections
                    .iter()
                    .filter(|s| {
                        !t.galley.job.text[s.byte_range.start.0..s.byte_range.end.0]
                            .trim()
                            .is_empty()
                    })
                    .map(|s| s.format.font_id.size)
                    .fold(f32::MAX, f32::min),
            )),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for s in &h.output().shapes {
        walk(&s.shape, &mut out);
    }
    out
}

const TIMES: [(Scene, f64); 9] = [
    (Scene::Harbor, 20.0),
    (Scene::Harbor, 32.0),
    (Scene::Harbor, 45.0),
    (Scene::Harbor, 62.0),
    (Scene::Long, 300.0),
    (Scene::Messy, 30.0),
    (Scene::Messy, 41.0),
    (Scene::Failed, 22.0),
    (Scene::Asks, 8.0),
];

#[test]
fn no_text_is_too_small_to_read() {
    for (scene, t) in TIMES {
        for (size, hud) in [
            ((640.0, 420.0), false),
            ((1440.0, 818.0), false),
            ((460.0, 60.0), true),
            ((460.0, 150.0), true),
        ] {
            for small in ["normal", "small"] {
                let h = show(scene, t, None, size, hud, &[("text", small)]);
                for (text, _, least) in words(&h) {
                    assert!(
                        least > 10.95,
                        "{} at {t}, {size:?}: {text:?} has letters of {least}",
                        scene.id()
                    );
                }
            }
        }
    }
}

#[test]
fn no_removed_lines_is_not_written_as_a_zero() {
    for (scene, t) in TIMES {
        for (size, hud) in [((1440.0, 818.0), false), ((460.0, 150.0), true)] {
            let h = show(scene, t, None, size, hud, &[]);
            for (text, _, _) in words(&h) {
                let zero = text
                    .split(|c: char| c.is_whitespace())
                    .any(|w| w == "\u{2212}0" || w == "+0");
                assert!(!zero, "{} at {t}: {text:?}", scene.id());
            }
        }
    }
}

#[test]
fn back_to_now_covers_nothing() {
    for (scene, t, back) in [
        (Scene::Harbor, 62.0, 45.0),
        (Scene::Harbor, 62.0, 55.0),
        (Scene::Harbor, 62.0, 34.5),
        (Scene::Harbor, 62.0, 20.0),
        (Scene::Long, 300.0, 60.0),
        (Scene::Asks, 30.0, 8.0),
    ] {
        for size in [
            (1440.0, 818.0),
            (1280.0, 640.0),
            (640.0, 420.0),
            (900.0, 1100.0),
        ] {
            let h = show(scene, t, Some(back), size, false, &[]);
            let pill = h.get_by_label("Back to now").rect();
            for (text, r, _) in words(&h) {
                assert!(
                    text == "Back to now" || !r.shrink(1.0).intersects(pill),
                    "{} at {back}, {size:?}: {text:?} is under the button",
                    scene.id()
                );
            }
            if scene == Scene::Harbor && back > 40.0 {
                // The train reaches past its station on both sides.
                let train = vec2(38.0 * (size.0 / 1440.0_f32).min(1.0), 0.0);
                for node in h.query_all_by_label_contains("npm run build") {
                    assert!(
                        !node.rect().expand2(train).intersects(pill),
                        "{back}, {size:?}: the button is on the train"
                    );
                }
            }
        }
    }
}

#[test]
fn the_small_form_says_that_it_shows_the_past_and_leads_back() {
    for (scene, t, back) in [
        // It works on, it ended, it ended and that moment is on show, it waits, it waited.
        (Scene::Harbor, 45.0, 20.0),
        (Scene::Harbor, 62.0, 32.0),
        (Scene::Harbor, 62.0, 61.0),
        (Scene::Failed, 40.0, 22.0),
        (Scene::Asks, 8.0, 3.0),
        (Scene::Asks, 30.0, 8.0),
    ] {
        for size in [(460.0, 60.0), (460.0, 150.0), (520.0, 300.0)] {
            let what = format!("{} at {back} of {t}, {size:?}", scene.id());
            let live = show(scene, back, None, size, true, &[]);
            assert!(
                live.query_by_label("Back to now").is_none(),
                "{what}: a way back from now"
            );
            let (mut h, asked) = show_and_ask(scene, t, Some(back), size, true, &[]);
            let button = h.get_by_label("Back to now").rect();
            let all = Rect::from_min_size(egui::Pos2::ZERO, vec2(size.0, size.1));
            assert!(all.contains_rect(button), "{what}: {button:?} sticks out");
            // The app puts "Open full window" there.
            let corner = Rect::from_min_size(egui::pos2(size.0 - 32.0, 4.0), vec2(28.0, 26.0));
            assert!(!button.intersects(corner), "{what}: in the app's corner");
            let all = words(&h);
            for (text, r, _) in &all {
                assert!(
                    text == "Back to now" || !r.shrink(1.0).intersects(button),
                    "{what}: {text:?} is under the button"
                );
            }
            // In big letters on the red board, which are no text.
            let red = scene == Scene::Asks && back > 7.0;
            assert!(
                red || all.iter().any(|(t, ..)| t.starts_with("Earlier: ")),
                "{what}: nothing says that this is the past in {all:?}"
            );
            h.get_by_label("Back to now").click();
            h.run_steps(3);
            assert_eq!(*asked.borrow(), [LookAction::GoLive], "{what}");
        }
    }
}

#[test]
fn no_station_name_is_on_the_list_of_files() {
    for (scene, t) in TIMES {
        for size in [(1280.0, 800.0), (1440.0, 818.0), (900.0, 1100.0)] {
            for letters in ["normal", "large"] {
                let h = show(scene, t, None, size, false, &[("text", letters)]);
                let all = words(&h);
                let Some(head) = all.iter().find(|w| w.0 == "Files").map(|w| w.1) else {
                    continue;
                };
                // A row begins with a file's name a little to the right of the heading.
                let rows: Vec<f32> = all
                    .iter()
                    .filter(|w| w.0.contains('.'))
                    .map(|w| w.1)
                    .filter(|r| {
                        r.top() > head.top() && (15.0..32.0).contains(&(r.left() - head.left()))
                    })
                    .map(|r| r.center().y)
                    .collect();
                assert!(!rows.is_empty(), "{} at {t}, {size:?}", scene.id());
                let listed = |r: &Rect| {
                    (15.0..285.0).contains(&(r.left() - head.left()))
                        && rows.iter().any(|y| (r.center().y - y).abs() < 0.5)
                };
                for (i, (a, r, _)) in all.iter().enumerate().filter(|(_, w)| listed(&w.1)) {
                    for (j, (b, o, _)) in all.iter().enumerate() {
                        assert!(
                            i == j || !r.shrink(1.5).intersects(o.shrink(1.5)),
                            "{} at {t}, {size:?}, {letters}: {b:?} is on {a:?}",
                            scene.id()
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn with_large_letters_the_file_being_edited_keeps_its_name() {
    let h = show(
        Scene::Harbor,
        20.0,
        None,
        (1440.0, 818.0),
        false,
        &[("text", "large")],
    );
    let named = words(&h)
        .iter()
        .any(|(t, ..)| t.starts_with("theme.ts") && t.contains("+11"));
    assert!(named, "no name at the train");
}

#[test]
fn a_running_command_without_output_shows_what_runs_and_for_how_long() {
    let h = show(Scene::Harbor, 32.0, None, (1440.0, 818.0), false, &[]);
    let all: Vec<String> = words(&h).into_iter().map(|w| w.0).collect();
    for want in ["npm test", "Run the tests", "so far"] {
        assert!(
            all.iter().any(|t| t.contains(want)),
            "no {want:?} in {all:?}"
        );
    }
}

#[test]
fn the_board_shows_all_of_a_long_command() {
    let n = Needs {
        ask: "Allow this command?".to_owned(),
        what: "rsync -az --delete ./dist/ deploy@staging.example.com:/var/www/next && "
            .repeat(9)
            .chars()
            .take(600)
            .collect(),
        why: "Copies the site to the staging server".to_owned(),
        permission: true,
        kind: Kind::Run,
        step: None,
        agent: 0,
        since_ms: 0,
        on: 9.0,
    };
    let mut kit = sign::Kit::default();
    let mut frames = 0;
    let _h = harness(vec2(1440.0, 818.0), move |ui| {
        // The fonts are there from the second frame on.
        frames += 1;
        if frames > 2 {
            // As wide and high as it may grow at 1440x818 and at 640x420.
            for (w, h, u) in [(930.0, 690.0, 0.92), (620.0, 345.0, 0.45)] {
                let r = Rect::from_min_size(egui::Pos2::ZERO, vec2(w, h));
                assert!(
                    sign::Board::new(ui.painter(), r, u, &n, 1.0, &mut kit).whole,
                    "{w}x{h}: something is left out"
                );
            }
        }
    });
}

#[test]
fn red_is_kept_for_the_signal_and_words_stand_out_on_every_line() {
    for red in [0xd0_1010_u32, 0x6a_0c0c, 0xff_0000, 0xe6_0f1e] {
        let [_, r, g, b] = red.to_be_bytes();
        let c = draw::off_red(Color32::from_rgb(r, g, b));
        assert!(
            f32::from(c.b()) > 0.4 * f32::from(c.r()),
            "{red:06x} is still red: {c:?}"
        );
    }
    let light = |c: Color32| {
        let f = |v: u8| (f32::from(v) / 255.0).powf(2.2);
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    };
    for r in (0..=255).step_by(51) {
        for g in (0..=255).step_by(51) {
            for b in (0..=255).step_by(51) {
                let c = Color32::from_rgb(r, g, b);
                let (a, b) = (light(c), light(draw::on(c)));
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(contrast > 3.9, "{c:?}: {contrast}");
            }
        }
    }
}

/// One window that goes through every session, so that all it ever keeps is counted.
#[test]
fn textures_stay_small() {
    for (size, hud) in [((1440.0, 900.0), false), ((460.0, 150.0), true)] {
        for scale in [1.0, 1.5, 2.0] {
            let mut host = Host::new(LookId::Metro);
            let all: Vec<_> = TIMES
                .iter()
                .map(|(s, t)| (demo::model_at(&s.events(), *t), s.session(), *t))
                .collect();
            let mut n = 0;
            let mut h = harness_at(vec2(size.0, size.1), scale, move |ui| {
                let (m, session, t) = &all[(n / 4) % all.len()];
                n += 1;
                let input = HostInput {
                    live: m,
                    shown: m,
                    session,
                    opts: &Opts::default(),
                    now_ms: demo::ms(*t),
                    time: ui.input(|i| i.time),
                    replay: None,
                    reduce_motion: false,
                    gpu: None,
                    opacity: 1.0,
                    hud,
                };
                let _ = host.ui(ui, ui.max_rect(), &input);
            });
            h.run_steps(80);
            let m = h.ctx.tex_manager();
            let m = m.read();
            let bytes: usize = m.allocated().map(|(_, t)| t.bytes_used()).sum();
            println!(
                "{size:?} at {scale}: {bytes} bytes in {}",
                m.num_allocated()
            );
            assert!(bytes < 40_000_000 && m.num_allocated() < 4, "{bytes}");
        }
    }
}
