//! The small form: a piece of the tank in an enamel frame, following the big fish.

use egui::{Align2, Color32, CornerRadius, Mesh, Painter, Rect, Shape, Ui, pos2, vec2};

use super::Tank;
use super::draw::{
    self, BOLD, MONO_BOLD, Mark, PINK, Run, TEXT, WHITE, lay, plate, put_plate, runs, words,
    words_fit,
};
use super::full::{headline, step_words};
use super::sandclock::{self, Clock};
use super::sign::open_chat;
use super::world::{Call, spots};
use crate::host::Cx;
use crate::kit::{Ink, Path, blend, ease, fade, rgb, text};
use crate::story::{self, Kind, Mood, Story};

/// Below this many points there is one line of words.
const LOW: f32 = 92.0;

#[allow(clippy::too_many_lines)]
pub fn draw(tank: &mut Tank, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
    let story = cx.story;
    let t = draw::theme(cx.choice("lid"));
    let p = ui.painter().clone();
    let px = 1.0 / p.pixels_per_point();
    let k = (rect.height() / 150.0).clamp(0.45, 1.25);
    let low = rect.height() < LOW;
    let seen = cx.opacity.clamp(0.0, 1.0);

    // The frame. Its shadow stays inside `rect`.
    let body = Rect::from_min_max(rect.min + vec2(3.0, 2.0), rect.max - vec2(3.0, 5.0));
    let rad = (24.0 * k).min(body.height() / 2.0);
    draw::shadow(
        &p,
        body.shrink(1.0),
        rad,
        2.0,
        5.0,
        fade(rgb(0x0000_1c30), 0.42 * seen),
    );
    let calls = story.mood == Mood::Needs;
    let edge = (8.0 * k).max(4.0);
    let glass = body.shrink(edge + 1.5);
    let round = (15.0 * k).min(glass.height() / 2.0);
    {
        let mut m = Mesh::default();
        let c = |c: Color32| fade(c, seen);
        plate(
            &mut m,
            body,
            [rad; 4],
            &[
                (0.0, c(t.metal[0])),
                (0.30, c(t.metal[1])),
                (0.70, c(t.metal[2])),
                (1.0, c(t.metal[3])),
            ],
            px,
        );
        p.add(Shape::mesh(m));
        let mut ink = Ink::for_ui(ui);
        if t.wood {
            draw::grain(&mut ink, body.shrink2(vec2(rad * 0.5, 2.0)), 9, k.max(0.7));
        }
        ink.stroke(
            &Path::rounded(body.shrink(0.5), rad),
            1.0,
            fade(t.edge, 0.9 * seen),
        );
        // The rim around the glass: bright, or pink when it calls.
        let rim = if calls { PINK } else { t.trim[1] };
        ink.fill(
            &Path::rounded(glass.expand(3.0 * k.min(1.0)), round + 3.0),
            fade(WHITE, 0.85 * seen),
        );
        ink.fill(
            &Path::rounded(glass.expand(2.0 * k.min(1.0)), round + 2.0),
            fade(rim, seen),
        );
        ink.paint(&p);
    }

    // The words' plate.
    let pad = (9.0 * k).max(4.0);
    // A question in a short window needs the room of the sand.
    let short = low || (calls && rect.height() < 176.0);
    let strip = if short { 0.0 } else { (18.0 * k).max(14.0) };
    let w = glass.width();
    let share = if low {
        if w < 340.0 { 0.74 } else { 0.72 }
    } else if calls {
        0.63
    } else {
        0.52
    };
    let card_w = (w * share).min(430.0);
    let card = Rect::from_min_max(
        pos2(glass.right() - pad - card_w, glass.top() + pad),
        pos2(
            glass.right() - pad,
            glass.bottom() - pad - if short { 0.0 } else { strip - pad * 0.2 },
        ),
    );

    // The water behind it.
    let free = card.left() - glass.left();
    let taste = tank.taste(cx);
    let (room_w, surf) = (13.84, 5.02);
    let room = tank.world.follow(cx, glass, free, room_w, surf);
    let (places, meadow) = spots(&room, 1.56);
    let needs = calls.then_some(Call {
        x: room_w * 0.45,
        y: 2.6,
        size: 3.0,
        edge: room_w,
    });
    let (scene, life) = tank.world.update(cx, &room, &places, meadow, &taste, needs);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let corners = CornerRadius::same(round.round() as u8);
    if !tank.paint_water(ui, cx, &scene, glass, corners, true) {
        super::flat::water(&p, &glass, round, &room, story, &places, &life);
    }
    {
        let on = p.with_clip_rect(glass.intersect(p.clip_rect()));
        let mut ink = Ink::for_ui(ui);
        // Shine along the top.
        let top = Rect::from_min_max(
            glass.min + vec2(round * 0.7, 1.5),
            pos2(
                glass.right() - round * 0.7,
                glass.top() + (7.0 * k).max(3.0),
            ),
        );
        ink.fill(
            &Path::rounded(top, top.height() / 2.0),
            crate::kit::Paint::down(top, fade(WHITE, 0.55 * seen), fade(WHITE, 0.05 * seen)),
        );
        ink.paint(&on);
    }
    if !short {
        let r = Rect::from_min_max(pos2(glass.left(), glass.bottom() - strip), glass.max);
        let clock = Clock::new(r, k, cx.small, story, Some(round));
        sandclock::draw(tank, ui, cx, &clock);
    }
    if calls {
        question(ui, &p, card, k, low, cx);
    } else {
        plaque(ui, &p, &t, card, k, low, cx);
    }
}

/// What happens now.
#[allow(clippy::too_many_lines)]
fn plaque(ui: &mut Ui, p: &Painter, t: &draw::Theme, r: Rect, k: f32, low: bool, cx: &mut Cx) {
    let story = cx.story;
    let rad = (13.0 * k).max(7.0);
    draw::shadow(p, r, rad, 2.0, 5.0, fade(rgb(0x0000_2846), 0.45));
    let ground = t.card;
    let foot = if t.dark {
        blend(ground, Color32::BLACK, 0.25)
    } else {
        blend(ground, rgb(0x00d5_e6ef), 0.6)
    };
    put_plate(p, r, rad, &[(0.0, ground), (0.6, ground), (1.0, foot)]);
    let mut ink = Ink::for_ui(ui);
    ink.stroke(&Path::rounded(r.shrink(0.5), rad), 1.0, fade(t.edge, 0.6));
    ink.paint(p);
    let bad = story.mood == Mood::Failed || story.now.failed;
    let strong = if bad {
        t.bad
    } else if story.mood == Mood::Done {
        t.good
    } else {
        t.ink
    };
    let (verb, target) = headline(story);
    let target = if story.mood == Mood::Empty {
        "Waiting for your first message".to_owned()
    } else {
        target
    };
    let a = ease::out(cx.t01(story.now.on, 0.0, 0.28));
    let x = r.left() + (13.0 * k).max(9.0);
    let end = r.right() - (13.0 * k).max(9.0);
    let clock = story::clock(story.elapsed_ms());
    let back = |ui: &mut Ui, cx: &mut Cx, y: f32, size: f32| {
        let b = Rect::from_center_size(pos2(end - size * 3.4, y), vec2(size * 7.2, size * 1.8));
        sandclock::back_to_now(ui, cx, b, size);
        b.left() - 8.0
    };
    if low {
        let y = r.center().y;
        let big = (r.height() * 0.50).clamp(14.0, 24.0);
        let mut end = end;
        if story.replay {
            end = back(ui, cx, y, 11.5);
        } else if r.width() > 250.0 && story.mood != Mood::Empty {
            let c = words(
                p,
                pos2(end, y),
                Align2::RIGHT_CENTER,
                &clock,
                BOLD,
                big * 0.66,
                t.soft,
            );
            end = c.left() - 8.0;
        }
        let v = words_fit(
            p,
            pos2(x, y),
            Align2::LEFT_CENTER,
            &verb,
            BOLD,
            big,
            12.0,
            end - x,
            fade(strong, a),
        );
        let from = v.right() + big * 0.34;
        if end - from > 34.0 {
            words_fit(
                p,
                pos2(from, y),
                Align2::LEFT_CENTER,
                &target,
                TEXT,
                big * 0.84,
                12.0,
                end - from,
                fade(t.name, a),
            );
        }
        return;
    }
    // Three lines, and the last steps under them when there is room.
    let u = k.clamp(0.75, 1.3);
    let (big, mid, small) = (27.0 * u, 17.5 * u, (14.5 * u).max(11.0) * cx.small);
    let line = small * 1.65;
    // What it is about goes on in a second line rather than shrink away.
    let what = |rows: usize, size: f32| {
        text::wrapped(p, &target, BOLD, size, 1.14, end - x, rows, fade(t.name, a))
    };
    let mut about = what(1, mid);
    if about.elided {
        about = what(2, (mid * 0.80).max(12.0));
    }
    let about_h = (about.size().y + 2.0 * u).max(mid * 1.35);
    let need = big * 1.25 + about_h + line;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let more = ((r.height() - need - 14.0 * u) / line).floor().max(0.0) as usize;
    let more = if more < 2 { 0 } else { more.min(6) };
    #[allow(clippy::cast_precision_loss)]
    let block = need
        + if more > 0 {
            more as f32 * line + 8.0 * u
        } else {
            0.0
        };
    let mut y = r.top() + (r.height() - block) / 2.0;
    let mut stop = end;
    if story.replay {
        stop = back(ui, cx, y + big * 0.62, (12.0 * u).max(11.0));
    } else if story.mood != Mood::Empty {
        stop = words(
            p,
            pos2(end, y + big * 0.62),
            Align2::RIGHT_CENTER,
            &clock,
            BOLD,
            small * 1.05,
            t.soft,
        )
        .left()
            - 9.0;
    }
    words_fit(
        p,
        pos2(x, y + big * 0.65),
        Align2::LEFT_CENTER,
        &verb,
        BOLD,
        big,
        13.0,
        stop - x,
        fade(strong, a),
    );
    y += big * 1.25;
    p.galley(pos2(x, y), about, t.name);
    y += about_h;
    third(p, t, story, pos2(x, y + line * 0.5), end - x, small);
    y += line + 8.0 * u;
    if more == 0 {
        return;
    }
    let mut ink = Ink::for_ui(ui);
    ink.stroke_flat(
        &Path::poly(&[pos2(x, y - 4.0 * u), pos2(end, y - 4.0 * u)], false),
        1.0,
        fade(t.line, 0.8),
    );
    let skip = story.steps.len().saturating_sub(more);
    let mut put = Vec::new();
    for (i, s) in story.steps.iter().skip(skip).enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let y = y + (i as f32 + 0.5) * line;
        let mark = if s.failed() {
            Mark::Failed
        } else {
            Mark::Plain
        };
        let rad = small * 0.60;
        draw::orb(&mut ink, pos2(x + rad, y), rad, s.kind, mark);
        put.push((y, x + rad * 2.0 + 6.0, step_words(s, story), s.active));
    }
    ink.paint(p);
    for (y, x, s, on) in put {
        words_fit(
            p,
            pos2(x, y),
            Align2::LEFT_CENTER,
            s.trim(),
            if on { BOLD } else { TEXT },
            small,
            small,
            end - x,
            t.ink,
        );
    }
}

/// The quiet line under the big words: what it came to, and who helps.
fn third(p: &Painter, t: &draw::Theme, story: &Story, at: egui::Pos2, max: f32, size: f32) {
    let names: Vec<&str> = story
        .helpers()
        .filter(|(_, a)| !a.done())
        .map(|(_, a)| a.name.as_str())
        .collect();
    let with = match names.as_slice() {
        [] => String::new(),
        [a] => format!("with {a}"),
        [a, b] => format!("with {a} and {b}"),
        n => format!("with {} helpers", n.len()),
    };
    let tot = &story.totals;
    let step = story.now_step();
    let mut parts: Vec<(String, egui::Color32, bool)> = Vec::new();
    // A count of zero is left out.
    let counts = |parts: &mut Vec<(String, egui::Color32, bool)>, add: u32, del: u32| {
        if add > 0 {
            parts.push((format!("+{add} "), t.good, true));
        }
        if del > 0 {
            parts.push((format!("\u{2212}{del}"), t.bad, true));
        }
    };
    match (story.mood, step) {
        (Mood::Working, Some(s)) if s.kind == Kind::Edit && s.add + s.del > 0 => {
            counts(&mut parts, s.add, s.del);
        }
        (Mood::Working, Some(s)) if !s.result.is_empty() && !s.open() => {
            let c = if s.failed() {
                t.bad
            } else if s.kind == Kind::Run {
                t.good
            } else {
                t.soft
            };
            parts.push((story::clip(&s.result, 24), c, true));
        }
        _ if tot.files > 0 => {
            parts.push((
                format!(
                    "{} {} ",
                    tot.files,
                    if tot.files == 1 { "file" } else { "files" }
                ),
                t.soft,
                false,
            ));
            counts(&mut parts, tot.add, tot.del);
        }
        (Mood::Empty, _) => parts.push(("The tank is calm".to_owned(), t.soft, false)),
        _ if with.is_empty() => {
            let n = story.steps.len();
            parts.push((
                format!("{n} {} so far", if n == 1 { "step" } else { "steps" }),
                t.soft,
                false,
            ));
        }
        _ => {}
    }
    if !with.is_empty() && story.mood == Mood::Working {
        parts.push((
            format!("{}{with}", if parts.is_empty() { "" } else { "  " }),
            t.soft,
            false,
        ));
    }
    loop {
        let r: Vec<Run> = parts
            .iter()
            .map(|(s, c, b)| Run {
                s,
                face: if *b { BOLD } else { TEXT },
                color: *c,
            })
            .collect();
        let g = runs(p, size, &r);
        if g.size().x <= max || parts.len() < 2 {
            if g.size().x <= max {
                lay(p, at, Align2::LEFT_CENTER, g, t.soft);
            } else if let Some((s, c, _)) = parts.first() {
                words_fit(p, at, Align2::LEFT_CENTER, s, BOLD, size, 11.0, max, *c);
            }
            return;
        }
        parts.pop();
    }
}

/// What it asks, on pink.
fn question(ui: &mut Ui, p: &Painter, r: Rect, k: f32, low: bool, cx: &mut Cx) {
    let story = cx.story;
    let Some(n) = &story.needs else { return };
    let rad = (13.0 * k).max(7.0);
    draw::shadow(p, r, rad, 2.0, 6.0, Color32::from_black_alpha(130));
    put_plate(p, r.expand(2.0), rad + 2.0, &[(0.0, WHITE), (1.0, WHITE)]);
    put_plate(
        p,
        r,
        rad,
        &[
            (0.0, blend(PINK, WHITE, 0.10)),
            (0.3, PINK),
            (1.0, blend(PINK, Color32::BLACK, 0.12)),
        ],
    );
    let what = story::one_line(&n.what);
    let x = r.left() + (13.0 * k).max(9.0);
    let end = r.right() - (13.0 * k).max(7.0);
    let gone = cx.t01(n.on, 0.0, 0.3);
    if low {
        let y = r.center().y;
        let big = (r.height() * 0.48).clamp(13.0, 22.0);
        let bh = (r.height() - 9.0).clamp(20.0, 34.0);
        let bs = (bh * 0.56).clamp(12.0, 17.0);
        let bw = text::width(p, "Open chat", BOLD, bs) + bh * 0.95;
        let b = Rect::from_min_max(
            pos2(r.right() - 5.0 - bw, y - bh / 2.0),
            pos2(r.right() - 5.0, y + bh / 2.0),
        );
        open_chat(ui, p, b, false, bs, cx);
        let stop = b.left() - 9.0;
        let v = words_fit(
            p,
            pos2(x, y),
            Align2::LEFT_CENTER,
            "Needs you",
            BOLD,
            big,
            12.0,
            stop - x,
            fade(WHITE, gone),
        );
        let from = v.right() + 9.0;
        if stop - from > 44.0 {
            words_fit(
                p,
                pos2(from, y),
                Align2::LEFT_CENTER,
                &what,
                MONO_BOLD,
                big * 0.72,
                12.0,
                stop - from,
                WHITE,
            );
        }
        return;
    }
    let u = k.clamp(0.75, 1.3);
    let (wide, face) = (end - x, if n.permission { MONO_BOLD } else { BOLD });
    // A long one needs the room more than the question and the button do.
    let long = text::width(p, &what, face, 14.0 * u) > wide;
    let bh = (if long { 27.0 } else { 30.0 } * u)
        .max(24.0)
        .min(r.height() * 0.32);
    let b = Rect::from_min_max(
        pos2(x - 3.0, r.bottom() - bh - 9.0 * u),
        pos2(end + 3.0, r.bottom() - 9.0 * u),
    );
    let top = r.top() + 6.0 * u;
    let room = b.top() - top - 4.0;
    // The question on one line, then all of what it is about if that fits, then why.
    let big = if long { 20.0 } else { 24.0 } * u;
    let (ask, big) = text::fit(p, &n.ask, BOLD, big.min(room * 0.5), 13.0, wide);
    let ask = text::galley(p, &ask, BOLD, big, WHITE);
    let ask_h = big * 1.20;
    let small = (13.5 * u).max(11.0) * cx.small;
    let why = story::one_line(&n.why);
    let keep = if why.is_empty() || room < 60.0 {
        0.0
    } else {
        small * 1.3 + 5.0
    };
    let (mut size, least) = ((17.0 * u).max(room * 0.11).min(room * 0.4), 12.0);
    let fits = |size: f32| {
        let left = room - ask_h - if room > 110.0 { keep } else { 0.0 };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rows = ((left / (size * 1.18) + 0.06) as usize).max(1);
        text::wrapped(p, &what, face, size, 1.18, wide, rows, WHITE)
    };
    let mut g = loop {
        let g = fits(size);
        if g.elided && size <= least {
            // It is cut in any case: then what is there should be easy to read.
            break fits(13.5f32.min(room * 0.25).max(least));
        }
        if !g.elided || size <= least {
            break g;
        }
        size = (size - 1.0).max(least);
    };
    if what.is_empty() {
        g = text::galley(p, "", face, size, WHITE);
    }
    let what_h = if what.is_empty() { 0.0 } else { g.size().y };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = ((room - ask_h - what_h - 5.0) / (small * 1.3))
        .floor()
        .clamp(0.0, 5.0) as usize;
    let why = (rows > 0 && !why.is_empty())
        .then(|| text::wrapped(p, &why, TEXT, small, 1.3, wide, rows, WHITE));
    let why_h = why.as_ref().map_or(0.0, |w| w.size().y + 5.0);
    let y = top + ((room - ask_h - what_h - why_h) * 0.42).max(0.0);
    lay(p, pos2(x, y + ask_h * 0.5), Align2::LEFT_CENTER, ask, WHITE);
    p.galley(pos2(x, y + ask_h), g, WHITE);
    if let Some(w) = why {
        p.galley(pos2(x, y + ask_h + what_h + 5.0), w, WHITE);
    }
    open_chat(ui, p, b, false, (17.5 * u).max(13.0), cx);
}
