//! Defects this look once had.

use egui::{Rect, Shape, Vec2, pos2, vec2};
use egui_kittest::Harness;
use glassbox_core::event::{Event, EventKind};

use super::gpu::{Recipe, bake, rough};
use super::pic::{Picture, Which};
use crate::demo::{self, Scene};
use crate::{Host, HostInput, HostOutput, LookId, Opts};

const REPLY: &str = "Done. Here's what I built:\nLanding page: a hero, three plans and a form that \
                     checks the address\nEmails: a welcome note and a reminder after three days\n\
                     Nothing is sent until you add the mail key to the settings.";

/// What is written on screen, piece by piece, with the boxes; and how many pictures are shown.
#[derive(Default)]
struct Seen {
    texts: Vec<(String, Rect)>,
    pictures: usize,
}

fn look(shape: &Shape, out: &mut Seen) {
    match shape {
        Shape::Vec(v) => v.iter().for_each(|s| look(s, out)),
        Shape::Text(t) => {
            let r = t.galley.rect.translate(t.pos.to_vec2());
            // The rows as they are laid out: what is cut off is not among them.
            let shown: String = t.galley.rows.iter().map(|r| r.text() + "\n").collect();
            out.texts.push((shown, r));
        }
        Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => out.pictures += 1,
        Shape::Rect(r) if r.brush.is_some() => out.pictures += 1,
        _ => {}
    }
}

/// Plays `scene` from a second before `t` and tells what is on screen after `frames` frames.
fn seen(events: Vec<Event>, scene: Scene, t: f64, size: Vec2, frames: usize) -> Seen {
    let mut host = Host::new(LookId::Window);
    let session = scene.session();
    let mut model = demo::model_at(&events, t);
    let mut now = t;
    let mut h = Harness::builder()
        .with_size(size)
        .with_step_dt(1.0 / 30.0)
        .with_max_steps(100_000)
        .allow_missing_glyphs()
        .with_context_setup(|ctx| {
            let mut defs = egui::FontDefinitions::default();
            crate::kit::text::add_fonts(&mut defs, super::FACES);
            ctx.set_fonts(defs);
        })
        .build_ui(move |ui| {
            demo::feed(&mut model, &events, now, now + 1.0 / 30.0);
            now += 1.0 / 30.0;
            let _: Option<HostOutput> = host.ui(
                ui,
                ui.max_rect(),
                &HostInput {
                    live: &model,
                    shown: &model,
                    session: &session,
                    opts: &Opts::default(),
                    now_ms: demo::ms(now),
                    time: ui.input(|i| i.time),
                    replay: None,
                    reduce_motion: false,
                    gpu: None,
                    opacity: 1.0,
                    hud: false,
                },
            );
        });
    for _ in 0..frames {
        h.step();
    }
    let mut out = Seen::default();
    for s in &h.output().shapes {
        look(&s.shape, &mut out);
    }
    out
}

#[test]
fn a_long_command_is_shown_whole() {
    for size in [
        vec2(1440.0, 818.0),
        vec2(1280.0, 640.0),
        vec2(900.0, 1100.0),
        vec2(640.0, 420.0),
    ] {
        let s = seen(Scene::Asks.events(), Scene::Asks, 8.0, size, 40);
        assert!(
            s.texts.iter().any(|(t, _)| t.contains("reload nginx'")),
            "{size:?}: the end of the command is missing"
        );
    }
}

#[test]
fn the_closing_words_are_shown_whole() {
    let mut events = Scene::Tiny.events();
    for e in &mut events {
        if let EventKind::AssistantText { text, .. } = &mut e.kind {
            REPLY.clone_into(text);
        }
    }
    for size in [
        vec2(1440.0, 818.0),
        vec2(2200.0, 900.0),
        vec2(1280.0, 640.0),
        vec2(900.0, 1100.0),
        vec2(640.0, 420.0),
    ] {
        let s = seen(events.clone(), Scene::Tiny, 5.0, size, 60);
        let words = s.texts.iter().find(|(t, _)| t.starts_with("Done."));
        let (t, r) = words.expect("the closing words");
        assert!(t.contains("to the settings."), "{size:?}: {t}");
        assert!(r.right() < size.x && r.bottom() < size.y, "{size:?}: {r:?}");
    }
}

#[test]
fn the_glass_is_there_on_the_first_frame() {
    let s = seen(
        Scene::Harbor.events(),
        Scene::Harbor,
        20.0,
        vec2(1440.0, 818.0),
        1,
    );
    assert!(s.pictures > 0, "nothing where the window should be");
}

#[test]
fn nothing_written_leaves_the_window() {
    for (w, h) in [(640.0, 420.0), (1440.0, 818.0), (900.0, 1100.0)] {
        let s = seen(Scene::Harbor.events(), Scene::Harbor, 58.5, vec2(w, h), 60);
        for (t, r) in &s.texts {
            assert!(
                Rect::from_min_max(pos2(0.0, 0.0), pos2(w, h)).contains_rect(*r),
                "{w}x{h}: {t:?} at {r:?}"
            );
        }
    }
}

#[test]
fn quiet_leaves_no_gap_above_the_words() {
    let s = seen(
        Scene::Quiet.events(),
        Scene::Quiet,
        100.0,
        vec2(1440.0, 818.0),
        30,
    );
    let t = s.texts.iter().find(|(t, _)| t.contains("Nothing heard"));
    assert!(t.is_some_and(|(t, _)| !t.starts_with('\n')), "{t:?}");
}

/// The first, rough glass has the lead where the finished one has it, or the picture would jump.
#[test]
fn the_rough_glass_is_the_same_picture() {
    for which in [Which::Ship, Which::Rose] {
        let pic = Picture::new(which);
        let want = Recipe {
            scale: 0.7,
            heavy: 1.0,
            fine: true,
            tile: 64,
        };
        let (_, a) = rough(&pic, want);
        let b = bake(&pic, want).expect("the finished glass");
        assert_eq!((a.w, a.h, &a.ids), (b.w, b.h, &b.ids));
        // Compared through the softened lead: a line may be a pixel off.
        let off = |c: usize| {
            let sum: usize = (0..a.w * a.h)
                .map(|i| usize::from(a.lead[i * 4 + c].abs_diff(b.lead[i * 4 + c])))
                .sum();
            sum / (a.w * a.h)
        };
        assert!(off(3) < 16, "{which:?}: {} of 255 apart", off(3));
    }
}

/// Texture bytes of the full window: panes and lead, surface with its smaller copies, the seven
/// light buffers and lists, the picture and the wall kept behind it.
fn bytes(size: Vec2, ppp: f32) -> usize {
    let lay = super::Lay::full(Rect::from_min_size(pos2(0.0, 0.0), size));
    let r = lay.recipe(ppp);
    let (w, h) = super::gpu::pixels_at(r.scale);
    let (x, y) = super::pixels(size, ppp, super::MPX);
    let light = (3 * 312 * 280 + 2 * 78 * 70 + 208 * 186) * 8;
    let lists = super::gpu::CELLS * 4 * 16 + 4096;
    w * h * 6 + r.tile * r.tile * 4 * 4 / 3 + light + lists + x as usize * y as usize * 8
}

#[test]
fn textures_stay_within_forty_megabytes() {
    for size in [
        vec2(1440.0, 900.0),
        vec2(2560.0, 1440.0),
        vec2(900.0, 1100.0),
        vec2(3840.0, 2160.0),
    ] {
        for ppp in [1.0, 1.5, 2.0, 3.0] {
            let b = bytes(size, ppp);
            assert!(b < 40_000_000, "{size:?} at {ppp}: {b} bytes");
        }
    }
}

/// Finished work lights every pane, however few steps it took; until then the rest is dark.
#[test]
fn finished_work_lights_the_whole_window() {
    use super::light::unclaimed;
    use crate::story::Mood;
    let (bright, fill, _) = unclaimed(Mood::Done, 1.0);
    assert!(bright > 0.8 && fill > 0.99);
    for mood in [Mood::Working, Mood::Needs, Mood::Failed, Mood::Stopped] {
        assert_eq!(unclaimed(mood, 1.0), (0.0, 0.0, 0.0));
    }
}

#[test]
fn no_window_is_too_small_to_lay_out() {
    for w in [1.0, 40.0, 200.0, 640.0, 5000.0] {
        for h in [1.0, 40.0, 200.0, 420.0, 3000.0] {
            let l = super::Lay::full(Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h)));
            assert!(l.s > 0.0 && l.k > 0.0, "{w}x{h}");
            assert!(l.o.x.is_finite() && l.sheet.min.y.is_finite(), "{w}x{h}");
        }
    }
}

/// A command that waits for permission is not said to be running (beside the steps, in a wide
/// window).
#[test]
fn a_command_not_yet_allowed_is_not_running() {
    let s = seen(
        Scene::Asks.events(),
        Scene::Asks,
        8.0,
        vec2(2200.0, 900.0),
        40,
    );
    let has = |w: &str| s.texts.iter().any(|(t, _)| t.trim() == w);
    assert!(has("not started") && has("Starts when you allow it"));
    assert!(!has("running") && !has("Waiting for its output"));
}
