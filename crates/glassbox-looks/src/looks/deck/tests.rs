//! What went wrong once and must not again.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use egui::{Rect, Shape, Vec2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use glassbox_core::model::Model;

use super::lay::{Dock, Lay};
use super::parts::time_marks;
use super::screen::View;
use super::worker::Act;
use super::{art, parts};
use crate::demo::{self, Scene};
use crate::story::Story;
use crate::{Host, HostInput, LookId, OptVal, Opts};

thread_local! {
    /// Bytes of texture the look held after its last frame.
    pub static BYTES: Cell<usize> = const { Cell::new(0) };
    /// What the story of the last frame says is going on.
    pub static SEEN: RefCell<Option<Story>> = const { RefCell::new(None) };
}

struct Show {
    h: Harness<'static>,
    t: Rc<Cell<f64>>,
    model: Rc<RefCell<Model>>,
}

impl Show {
    fn new(scene: Scene, t: f64, size: Vec2, hud: bool, opts: Opts) -> Show {
        Show::at_scale(scene, t, size, hud, opts, 1.0)
    }

    fn at_scale(scene: Scene, t: f64, size: Vec2, hud: bool, opts: Opts, scale: f32) -> Show {
        let model = Rc::new(RefCell::new(demo::model_at(&scene.events(), t)));
        let at = Rc::new(Cell::new(t));
        let session = scene.session();
        let mut host = Host::new(LookId::Deck);
        let (seen, clock) = (model.clone(), at.clone());
        let h = Harness::builder()
            .with_size(size)
            .with_pixels_per_point(scale)
            .with_step_dt(1.0 / 60.0)
            .allow_missing_glyphs()
            .with_context_setup(|ctx| {
                let mut defs = egui::FontDefinitions::default();
                crate::kit::text::add_fonts(&mut defs, super::FACES);
                ctx.set_fonts(defs);
            })
            .build_ui(move |ui| {
                let m = seen.borrow();
                let input = HostInput {
                    live: &m,
                    shown: &m,
                    session: &session,
                    opts: &opts,
                    now_ms: demo::ms(clock.get()),
                    time: ui.input(|i| i.time),
                    replay: None,
                    reduce_motion: false,
                    gpu: None,
                    opacity: 1.0,
                    hud,
                };
                let _ = host.ui(ui, ui.max_rect(), &input);
            });
        let mut s = Show { h, t: at, model };
        // As on a real graphics device.
        s.h.input_mut().max_texture_side = Some(16_384);
        s.h.run_steps(4);
        s
    }

    fn go(&mut self, scene: Scene, t: f64) {
        self.t.set(t);
        *self.model.borrow_mut() = demo::model_at(&scene.events(), t);
    }

    /// Every line of text on screen and where it is (outlined letters are not among them).
    fn words(&self) -> Vec<(String, Rect)> {
        fn walk(s: &Shape, out: &mut Vec<(String, Rect)>) {
            match s {
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                Shape::Text(t) => out.push((
                    t.galley.text().to_owned(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for s in &self.h.output().shapes {
            walk(&s.shape, &mut out);
        }
        out
    }

    /// All text in one line, single spaces.
    fn text(&self) -> String {
        let all: Vec<String> = self.words().into_iter().map(|w| w.0).collect();
        all.join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

const WHOLE: [(f32, f32); 6] = [
    (1440.0, 818.0),
    (1280.0, 640.0),
    (640.0, 420.0),
    (900.0, 1100.0),
    (2200.0, 900.0),
    (2560.0, 1300.0),
];

fn lay(size: (f32, f32)) -> Lay {
    let mut got = None;
    let mut h = Harness::builder()
        .with_size(vec2(size.0, size.1))
        .build_ui(|ui| got = Some(Lay::new(ui, ui.max_rect(), 5, true, true)));
    h.step();
    drop(h);
    got.expect("a frame was drawn")
}

/// Everything on the desk with `used` columns of modules, in points.
fn taken(l: &Lay, used: usize) -> Rect {
    let m = l.clone().moved(l.centred(used));
    let mut all = m.r(m.body);
    for i in 0..(used * l.rows).min(l.cols * l.rows) {
        if l.dock == Dock::Side {
            all = all.union(m.r(m.module(i, l.rows)));
        }
    }
    all
}

#[test]
fn the_machine_lies_in_the_middle_with_and_without_helpers() {
    for size in WHOLE {
        let l = lay(size);
        for used in 0..=if l.dock == Dock::Side { l.cols } else { 0 } {
            let r = taken(&l, used);
            let (left, right) = (r.left(), size.0 - r.right());
            assert!(left > 0.0 && right > 0.0, "{size:?} {used}: {r:?}");
            assert!(
                (left - right).abs() < 14.0,
                "{size:?} {used}: {left} left, {right} right"
            );
        }
        if let (Some(slip), Dock::Side) = (l.slip, l.dock) {
            let m = l.clone().moved(l.centred(0));
            let s = m.r(slip);
            assert!(
                s.left() >= m.r(m.body).right(),
                "{size:?}: over the machine"
            );
            assert!(
                s.right() <= size.0 && s.bottom() <= size.1,
                "{size:?}: {s:?}"
            );
        }
    }
}

#[test]
fn the_needle_never_crosses_the_words_of_its_dial() {
    // From the dial's drawing: where the needle turns, how long it is, how far it swings.
    let hub = pos2(69.0, 112.0);
    let show = Show::new(
        Scene::Harbor,
        20.0,
        vec2(1440.0, 818.0),
        false,
        Opts::default(),
    );
    let l = lay((1440.0, 818.0));
    let l = l.clone().moved(l.centred(1));
    let words = show.words();
    let mut met = 0;
    for m in &l.meters {
        let window = Rect::from_min_size(m.min, vec2(138.0, 112.0));
        let (box_, hub) = (
            l.r(window),
            l.r(Rect::from_min_size(m.min + hub.to_vec2(), Vec2::ZERO)),
        );
        for (text, r) in &words {
            if !box_.contains(r.center()) {
                continue;
            }
            met += 1;
            for step in 0..=60 {
                #[allow(clippy::cast_precision_loss)]
                let a = (step as f32 / 60.0 * 104.0 - 52.0).to_radians();
                for far in 0..=40 {
                    #[allow(clippy::cast_precision_loss)]
                    let d = l.st.s(parts::NEEDLE * far as f32 / 40.0);
                    let at = hub.min + vec2(a.sin(), -a.cos()) * d;
                    assert!(!r.shrink(1.0).contains(at), "the needle crosses {text:?}");
                }
            }
        }
    }
    assert!(met >= 9, "only {met} words on the dials");
}

#[test]
fn a_long_command_is_there_to_the_last_letter() {
    let whole = |s: &str| s.contains("&& sudo systemctl reload nginx'") && !s.contains('…');
    for (w, h) in WHOLE {
        let mut show = Show::new(Scene::Asks, 8.0, vec2(w, h), false, Opts::default());
        show.h.run_steps(60);
        // The strip of paper shortens it; the screen does not.
        let words: Vec<_> = show
            .words()
            .into_iter()
            .filter(|(t, _)| !t.starts_with("npm run build") || !t.ends_with('…'))
            .map(|w| w.0)
            .collect();
        assert!(whole(&words.join(" ")), "{w}x{h}: {words:?}");
    }
    let show = Show::new(Scene::Asks, 8.0, vec2(520.0, 300.0), true, Opts::default());
    assert!(whole(&show.text()), "{}", show.text());
}

#[test]
fn the_small_form_says_that_it_is_quiet() {
    for size in [vec2(460.0, 150.0), vec2(460.0, 60.0), vec2(520.0, 300.0)] {
        let show = Show::new(Scene::Quiet, 100.0, size, true, Opts::default());
        assert!(show.text().contains("Quiet for a while"), "{}", show.text());
    }
}

#[test]
fn no_text_is_under_eleven_points() {
    for (scene, t) in [
        (Scene::Harbor, 20.0),
        (Scene::Harbor, 62.0),
        (Scene::Messy, 30.0),
    ] {
        let mut o = Opts::default();
        o.0.insert("text".into(), OptVal::Text("small".into()));
        for (size, hud) in WHOLE
            .iter()
            .map(|s| (*s, false))
            .chain([((460.0, 150.0), true), ((460.0, 60.0), true)])
        {
            let mut s = Show::new(scene, t, vec2(size.0, size.1), hud, o.clone());
            s.h.run_steps(3);
            for c in &s.h.output().shapes {
                let Shape::Text(t) = &c.shape else { continue };
                for sec in &t.galley.job.sections {
                    assert!(
                        sec.format.font_id.size >= 10.99,
                        "{scene:?} {size:?}: {:?} at {}",
                        t.galley.text(),
                        sec.format.font_id.size
                    );
                }
            }
        }
    }
}

#[test]
fn resizing_does_not_draw_the_pictures_again_and_again() {
    let mut s = Show::new(
        Scene::Harbor,
        20.0,
        vec2(1300.0, 760.0),
        false,
        Opts::default(),
    );
    while crate::kit::art::drawing() {
        std::thread::sleep(std::time::Duration::from_millis(5));
        s.h.step();
    }
    s.h.run_steps(30);
    let before = art::made();
    for i in 0..12_u8 {
        s.h.set_size(vec2(
            1300.0 + f32::from(i) * 9.0,
            760.0 - f32::from(i) * 5.0,
        ));
        s.h.step();
    }
    assert_eq!(
        art::made(),
        before,
        "a picture was drawn for a passing size"
    );
}

#[test]
fn pictures_stay_few_through_a_long_session() {
    let mut s = Show::new(
        Scene::Messy,
        1.0,
        vec2(1440.0, 900.0),
        false,
        Opts::default(),
    );
    let mut most = 0;
    for t in 0..45 {
        s.go(Scene::Messy, f64::from(t));
        s.h.run_steps(20);
        while crate::kit::art::drawing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
            s.h.step();
        }
        most = most.max(BYTES.get());
    }
    assert!(most > 1 << 20, "nothing was measured");
    assert!(most < 40 << 20, "{most} bytes of texture");
}

#[test]
fn a_command_without_a_result_is_not_cheered() {
    let _ = Show::new(
        Scene::Harbor,
        20.0,
        vec2(460.0, 150.0),
        true,
        Opts::default(),
    );
    let mut story = SEEN.take().expect("a story was shown");
    let i = story
        .steps
        .iter()
        .position(|s| s.kind == crate::story::Kind::Edit)
        .expect("an edit");
    let step = &mut story.steps[i];
    step.kind = crate::story::Kind::Run;
    step.end_ms = Some(step.start_ms + 10);
    step.active = false;
    story.now.step = Some(i);
    story.now.kind = crate::story::Kind::Run;
    story.mood = crate::story::Mood::Working;
    for (ok, act) in [(Some(true), Act::Cheer), (None, Act::Think)] {
        story.steps[i].ok = ok;
        assert_eq!(View::new(&story).act, act, "{ok:?}");
    }
}

#[test]
fn names_and_numbers_read_well() {
    assert_eq!(parts::helper_name("Tests"), "Tests helper");
    assert_eq!(parts::helper_name("Helper 3"), "Helper 3");
    for (n, want) in [
        (0, "0"),
        (50, "50"),
        (1_000, "1k"),
        (2_500, "2.5k"),
        (5_000_000, "5m"),
    ] {
        assert_eq!(parts::rounded(n), want);
    }
}

/// Frames a second it asks for with one long command running, from `from` to `to` seconds after
/// the prompt.
fn pace(motion: &str, from: f64, to: f64) -> f64 {
    use glassbox_core::event::{Event, EventKind, Origin, SessionKey};
    let key = SessionKey::new("s");
    let mut m = Model::new(100);
    for (t, kind) in [
        (
            0.0,
            EventKind::UserPrompt {
                text: "Build it".into(),
            },
        ),
        (
            1.0,
            EventKind::ToolStart {
                id: "a".into(),
                tool: "Bash".into(),
                summary: "cargo build".into(),
                input: serde_json::json!({ "command": "cargo build" }),
            },
        ),
    ] {
        m.push(Event::new(
            demo::ms(t),
            Origin::ClaudeCode,
            key.clone(),
            kind,
        ));
    }
    let mut opts = Opts::default();
    opts.0.insert("motion".into(), OptVal::Text(motion.into()));
    let ctx = egui::Context::default();
    let mut defs = egui::FontDefinitions::default();
    crate::kit::text::add_fonts(&mut defs, super::FACES);
    ctx.set_fonts(defs);
    let mut host = Host::new(LookId::Deck);
    let (mut t, mut frames) = (from - 5.0, 0.0);
    while t < to {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 760.0))),
            time: Some(t),
            ..egui::RawInput::default()
        };
        let mut next = None;
        let mut out = ctx.run_ui(raw, |ui| {
            let input = HostInput {
                live: &m,
                shown: &m,
                session: &key,
                opts: &opts,
                now_ms: demo::ms(t),
                time: t,
                replay: None,
                reduce_motion: false,
                gpu: None,
                opacity: 1.0,
                hud: false,
            };
            next = host
                .ui(ui, ui.max_rect(), &input)
                .expect("the session is known")
                .next;
        });
        out.textures_delta.clear();
        if t >= from {
            frames += 1.0;
        }
        t += next.map_or(60.0, |n| n.0.as_secs_f64()).max(1.0 / 60.0);
    }
    frames / (to - from)
}

/// The drums of the counter turn every second and the tape grows with the time: neither may keep
/// a calm or quiet picture drawing.
#[test]
fn time_going_by_costs_little_where_motion_is_calm() {
    let calm = pace("calm", 40.0, 100.0);
    assert!(calm < 1.5, "calm: {calm} frames a second");
    // Nothing was heard for long.
    let quiet = pace("full", 700.0, 1000.0);
    assert!(quiet < 0.1, "quiet: {quiet} frames a second");
}

#[test]
fn the_scale_ends_however_long_the_session_is() {
    for total in [0, 1, 125_000, 86_400_000, u64::MAX - 7, u64::MAX] {
        let n = time_marks(total).take(1000).count();
        assert!((1..=62).contains(&n), "{total}: {n} marks");
    }
    assert_eq!(time_marks(12_000).collect::<Vec<_>>(), [0, 5_000, 10_000]);
}

/// A sender whose clock is far off gives moments at the end of time.
#[test]
fn a_moment_at_the_end_of_time_is_drawn() {
    let mut events = Scene::Harbor.events();
    for e in events.iter_mut().skip(6) {
        e.ts_ms = u64::MAX;
    }
    let mut m = Model::new(1000);
    for e in events {
        m.push(e);
    }
    let mut s = Show::new(
        Scene::Harbor,
        8.0,
        vec2(1280.0, 760.0),
        false,
        Opts::default(),
    );
    *s.model.borrow_mut() = m;
    s.h.run_steps(3);
}

#[test]
fn the_call_for_help_is_covered_by_nothing() {
    for ((w, h), hud) in WHOLE.iter().map(|s| (*s, false)).chain([
        ((460.0, 150.0), true),
        ((460.0, 60.0), true),
        ((300.0, 56.0), true),
    ]) {
        let s = Show::new(Scene::Asks, 8.0, vec2(w, h), hud, Opts::default());
        let r = s.h.get_by_label("Open chat").rect();
        let all = Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h));
        assert!(all.contains_rect(r), "{w}x{h}: {r:?}");
        assert!(r.width() >= 60.0 && r.height() >= 24.0, "{w}x{h}: {r:?}");
    }
}

#[test]
fn a_sharp_and_large_screen_does_not_fill_the_memory() {
    for (size, scale, t) in [
        (vec2(1440.0, 900.0), 2.0, 45.0),
        (vec2(1440.0, 900.0), 2.0, 62.0),
        (vec2(1920.0, 1080.0), 2.0, 20.0),
        (vec2(2560.0, 1300.0), 2.0, 20.0),
    ] {
        let mut s = Show::at_scale(Scene::Harbor, t, size, false, Opts::default(), scale);
        s.h.run_steps(40);
        while crate::kit::art::drawing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
            s.h.step();
        }
        let bytes = BYTES.get();
        assert!(bytes < 42 << 20, "{size:?} x{scale} at {t}: {bytes}");
    }
}

/// How much memory its pictures take: `cargo test -p glassbox-looks --lib deck -- --ignored
/// --nocapture`.
#[test]
#[ignore = "only prints"]
fn texture_bytes() {
    for (size, hud) in [
        (vec2(1440.0, 900.0), false),
        (vec2(1920.0, 1080.0), false),
        (vec2(2560.0, 1300.0), false),
        (vec2(460.0, 150.0), true),
        (vec2(520.0, 300.0), true),
    ] {
        for scale in [1.0, 1.5, 2.0] {
            let mut s = Show::at_scale(Scene::Harbor, 20.0, size, hud, Opts::default(), scale);
            s.h.run_steps(40);
            while crate::kit::art::drawing() {
                std::thread::sleep(std::time::Duration::from_millis(5));
                s.h.step();
            }
            println!("{size:?} hud={hud} x{scale}: {} bytes", BYTES.get());
        }
    }
}
