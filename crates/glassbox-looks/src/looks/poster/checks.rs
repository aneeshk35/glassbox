//! Checks of what went wrong once: parts cut for an older layout, words left off a sheet, counts
//! of nothing.

use egui::{Color32, Rect, Shape, Vec2, pos2, vec2};

use super::cut::Inks;
use super::letters::Hand;
use super::{FACES, paste, wall};
use crate::demo::{self, Scene};
use crate::story::{Kind, Needs, Story, Totals};
use crate::{Host, HostInput, LookId, Opts};

const INK: Inks = Inks {
    k: Color32::BLACK,
    y: Color32::YELLOW,
    w: Color32::WHITE,
    r: Color32::RED,
};

fn context() -> egui::Context {
    let ctx = egui::Context::default();
    let mut defs = egui::FontDefinitions::default();
    crate::kit::text::add_fonts(&mut defs, FACES);
    ctx.set_fonts(defs);
    ctx
}

/// Runs `f` in one frame of a screen of `size`; returns what was painted.
fn frame(ctx: &egui::Context, size: Vec2, mut f: impl FnMut(&mut egui::Ui)) -> Vec<Shape> {
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| f(ui));
    out.textures_delta.clear();
    out.shapes.into_iter().map(|s| s.shape).collect()
}

/// Where the cut paper lies, as whole points, after watching `scene` from `from` to `to`.
fn paper(scene: Scene, hud: bool, size: Vec2, from: f64, to: f64) -> Vec<(i64, i64, usize)> {
    let events = scene.events();
    let (session, opts) = (scene.session(), Opts::default());
    let mut host = Host::new(LookId::Poster);
    let ctx = context();
    let mut last = Vec::new();
    let mut time = 0.0;
    let mut t = from;
    while time < to - from + 4.0 {
        let model = demo::model_at(&events, t);
        last = frame(&ctx, size, |ui| {
            let input = HostInput {
                live: &model,
                shown: &model,
                session: &session,
                opts: &opts,
                now_ms: demo::ms(t),
                time,
                replay: None,
                reduce_motion: false,
                gpu: None,
                opacity: 1.0,
                hud,
            };
            let _ = host.ui(ui, Rect::from_min_size(pos2(0.0, 0.0), size), &input);
        });
        time += 0.1;
        t = (t + 0.1).min(to);
    }
    last.iter()
        .filter_map(|s| match s {
            Shape::Mesh(m) if m.vertices.len() > 3 => Some(m),
            _ => None,
        })
        .map(|m| {
            let b = m.calc_bounds();
            #[allow(clippy::cast_possible_truncation)]
            let whole = |a: f32| (a / 2.0).round() as i64;
            (whole(b.top()), whole(b.bottom()), m.vertices.len())
        })
        .collect()
}

#[test]
fn a_poster_that_stays_up_fits_its_new_room() {
    // Watched live, the failed command's poster is up before the task ends; opened later, it is
    // cut for the end right away. Both must look the same.
    for (hud, size) in [
        (true, vec2(520.0, 300.0)),
        (true, vec2(460.0, 150.0)),
        (false, vec2(1440.0, 818.0)),
    ] {
        let seen = paper(Scene::Failed, hud, size, 17.0, 24.0);
        let later = paper(Scene::Failed, hud, size, 24.0, 24.0);
        assert!(!seen.is_empty());
        assert_eq!(seen, later, "hud {hud} {size:?}");
    }
}

#[test]
fn nothing_is_counted_that_is_not_there() {
    assert_eq!(paste::change(0, 0), "changed");
    assert_eq!(paste::change(7, 0), "+7");
    assert_eq!(paste::change(0, 3), "\u{2212}3");
    assert_eq!(paste::change(7, 3), "+7 \u{2212}3");
    let story = Story {
        totals: Totals {
            add: 905,
            ..Default::default()
        },
        ..Default::default()
    };
    let shown = paste::numbers(&story);
    assert!(shown.iter().all(|(n, _)| n != "0" && n != "\u{2212}0"));
    assert_eq!(shown[0], ("+905".to_owned(), "lines added"));
}

#[test]
fn a_long_reply_is_on_the_last_sheet_with_every_word() {
    let ctx = context();
    let story = Story::default();
    let say = "The invoices are moved. Every old one keeps the rate it was made with. ".repeat(4);
    assert!(say.len() > 280);
    let _ = frame(&ctx, vec2(1500.0, 1200.0), |ui| {
        // The sheets of 1440x900, 1440x818, 900x1100 and 640x420.
        for (size, k) in [
            (vec2(906.0, 226.0), 1.0),
            (vec2(906.0, 200.0), 0.91),
            (vec2(590.0, 400.0), 0.63),
            (vec2(355.0, 130.0), 0.4),
        ] {
            assert!(
                paste::says_all(ui.painter(), INK, Hand::Cut, k, 1.0, &story, &say, size),
                "{size:?}"
            );
        }
    });
}

#[test]
fn a_question_is_shown_with_all_its_lines_or_says_there_is_more() {
    let ctx = context();
    let mut n = Needs {
        ask: "Your turn".into(),
        what: "Which one shall I keep?\n1. The old file\n2. The new file".into(),
        why: String::new(),
        permission: false,
        kind: Kind::Reply,
        step: None,
        agent: 0,
        since_ms: 0,
        on: 1.0,
    };
    let _ = frame(&ctx, vec2(1500.0, 1200.0), |ui| {
        let p = ui.painter();
        let fit = |n: &Needs, h: f32| wall::Ask::fit(p, n, vec2(900.0, h), 0.9, 1.0, INK.k);
        let a = fit(&n, 260.0);
        assert!(!a.what.elided && a.what.rows.len() >= 3);
        assert!(a.h <= 260.0, "{}", a.h);
        n.what = "word ".repeat(120);
        assert!(!fit(&n, 260.0).what.elided);
        let a = fit(&n, 90.0);
        assert!(a.what.elided && a.ask.text().contains("in the chat"));
        // Nothing to show, no room at all: still no panic.
        n.what.clear();
        let _ = fit(&n, 0.0);
    });
}
