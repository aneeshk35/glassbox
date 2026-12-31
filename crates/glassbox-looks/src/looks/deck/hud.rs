//! The small forms: a pocket version of the same machine. Low, it is one line; taller, it has
//! reels and keys; tall enough, a tape to wind as well.

use std::f32::consts::TAU;

use egui::{Align2, Color32, Painter, Pos2, Rect, Ui, Vec2, pos2, vec2};

use super::art::{self, Pocket};
use super::lay::{Lay, at, on};
use super::parts::{Kit, Parts};
use super::screen::{self, FAIL, INK, NEEDS, Scr, View, short};
use super::words::{
    BOLD, BRAND, HEAD, HEAD_SOFT, MONO, ROW_BOLD, TEXT, Words, fit_all, fit_lines, small, style,
};
use super::worker::{Act, Beat, Pal, Pen, small_scene};
use super::{Wipe, bare, keys_words, tag};
use crate::host::{Cx, LookAction, Pace};
use crate::kit::{self, Affine, Art, Ink, Path, Stage, ease, fade, mix, rgb, rgba};
use crate::story::{Mood, Needs, clock};

const WHITE: Color32 = Color32::WHITE;

pub struct Hud<'a> {
    pub art: &'a mut Art,
    pub words: &'a mut Words,
    pub parts: &'a mut Parts,
    pub wipe: &'a mut Wipe,
}

pub fn draw(ui: &mut Ui, p: &Painter, rect: Rect, cx: &mut Cx, h: &mut Hud) {
    if rect.height() >= 215.0 && rect.width() >= 380.0 {
        tall(ui, p, rect, cx, h);
    } else {
        small_form(ui, p, rect, cx, h);
    }
}

/// The screen with everything the large one shows, a tape and one key.
fn tall(ui: &mut Ui, p: &Painter, rect: Rect, cx: &mut Cx, h: &mut Hud) {
    let body = cx.choice("body");
    let mono = cx.choice("screen");
    let worker = cx.on("worker");
    let sh = art::shell(body);
    let l = Lay::pocket(ui, rect);
    let see = fade(WHITE, cx.opacity.clamp(0.0, 1.0));
    match h.art.get(ui, "pocket-tall", rect.size(), tag(body), || {
        art::body(&l, &sh, vec2(l.st.w, l.st.h))
    }) {
        Some(b) => b.paint(p, rect, see),
        None => bare(p, &l, &sh),
    }
    let view = View::new(cx.story);
    let colours = screen::pal(view.act, view.kind, mono);
    let (was, wipe) = h.wipe.to(cx, colours.back);
    let glass = l.r(l.glass);
    let scr = Scr {
        st: super::stage(ui, glass),
        view: &view,
        pal: colours,
        was,
        wipe,
        worker,
        label: true,
        helpers: true,
        mono: mono != "job",
    };
    scr.draw(p, h.words, cx);
    glazing(ui, p, h.art, glass, l.st.k);
    let mut kit = Kit {
        ui,
        p,
        l: &l,
        art: h.art,
        words: h.words,
        cx,
        sh: &sh,
        tag: tag(body),
        mono,
        worker,
    };
    kit.header();
    kit.tape(h.parts);
    kit.calls();
}

fn glazing(ui: &Ui, p: &Painter, art: &mut Art, glass: Rect, k: f32) {
    let (w, h) = (glass.width() / k, glass.height() / k);
    if let Some(b) = art.get(ui, "glass", glass.size(), 0, || art::glass(w, h, 6.0, 2.4)) {
        b.paint(p, glass, WHITE);
    }
}

fn small_form(ui: &mut Ui, p: &Painter, rect: Rect, cx: &mut Cx, hud: &mut Hud) {
    let line = rect.height() < 100.0;
    let slim = rect.width() < 400.0;
    let k = if line {
        (rect.height() / 60.0).clamp(0.8, 1.3)
    } else {
        (rect.width() / if slim { 330.0 } else { 460.0 })
            .min(rect.height() / 150.0)
            .max(0.7)
    };
    let st = Stage {
        rect,
        k,
        w: rect.width() / k,
        h: rect.height() / k,
        px: 1.0 / ui.pixels_per_point(),
    };
    let story = cx.story;
    let needs = story.needs.is_some();

    // Where everything is.
    let body = Rect::from_min_max(pos2(4.0, 3.0), pos2(st.w - 9.0, st.h - 10.0));
    let (reels, screen, deep, holes);
    if line {
        let key = if slim { 88.0 } else { 104.0 };
        deep = body.right() - key;
        let left = if slim {
            body.left() + 5.0
        } else {
            body.left() + 72.0
        };
        reels = (!slim).then(|| at(body.left() + 9.0, body.center().y - 14.5, 54.0, 29.0));
        screen = Rect::from_min_max(
            pos2(left, body.top() + 5.0),
            pos2(deep - 6.0, body.bottom() - 5.0),
        );
        holes = vec![Rect::from_min_max(
            pos2(deep + 7.0, body.top() + 6.0),
            body.max - vec2(8.0, 6.0),
        )];
    } else {
        deep = body.right() - 99.0;
        let left = if slim {
            body.left() + 7.0
        } else {
            body.left() + 113.0
        };
        reels = (!slim).then(|| at(body.left() + 12.0, body.center().y - 27.0, 94.0, 54.0));
        screen = Rect::from_min_max(
            pos2(left, body.top() + 7.0),
            pos2(deep - 6.0, body.bottom() - 7.0),
        );
        let (a, b) = (body.top() + 9.0, body.bottom() - 9.0);
        let cut = mix(a, b, 0.62);
        holes = vec![
            Rect::from_min_max(pos2(deep + 7.0, a), pos2(body.right() - 7.0, cut)),
            Rect::from_min_max(pos2(deep + 7.0, cut + 3.0), pos2(body.right() - 7.0, b)),
        ];
    }
    let l = Pocket {
        w: st.w,
        h: st.h,
        body,
        deep,
        reels,
        screen,
        holes,
    };
    let shell = cx.choice("body");
    let sh = art::shell(shell);
    let see = fade(WHITE, cx.opacity.clamp(0.0, 1.0));
    match hud.art.get(ui, "pocket", rect.size(), tag(shell), || {
        art::pocket(&l, &sh)
    }) {
        Some(b) => b.paint(p, rect, see),
        None => {
            // Plain shapes until its picture is there.
            let round = 17.0_f32.min(body.height() * 0.3);
            p.rect_filled(on(&st, body), st.s(round), art::hex(sh.deep[1]));
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let r8 = st.s(round).min(255.0) as u8;
            p.rect_filled(
                on(&st, Rect::from_min_max(body.min, pos2(deep, body.bottom()))),
                egui::CornerRadius {
                    nw: r8,
                    sw: r8,
                    ne: 0,
                    se: 0,
                },
                art::hex(sh.case[1]),
            );
            p.rect_filled(on(&st, screen), st.s(8.0), rgb(0x19_1B_1E));
            for r in reels.iter().chain(&l.holes) {
                p.rect_filled(on(&st, *r), st.s(r.height() * 0.28), rgb(0x0A_13_22));
            }
        }
    }

    // The screen.
    let mono = cx.choice("screen");
    let view = View::new(story);
    let c = screen::pal(view.act, view.kind, mono);
    let (was, wipe) = hud.wipe.to(cx, c.back);
    let glass = screen.shrink(if line { 3.0 } else { 5.0 });
    let g = on(&st, glass);
    p.rect_filled(g, st.s(5.0), was);
    let cut = Rect::from_min_max(g.min, pos2(mix(g.left(), g.right(), wipe), g.bottom()));
    p.rect_filled(cut, st.s(5.0), c.back);
    let q = p.with_clip_rect(g.intersect(p.clip_rect()));
    let slide = (1.0 - ease::out(cx.t01(view.on, 0.0, 0.3))) * 14.0;
    let since = story.needs.as_ref().map_or(0.0, |n| n.on);
    let call = if needs && since < 3.0 && !cx.still {
        cx.frame(Pace::Calm);
        1.0 - ease::both(since - 2.0)
    } else {
        0.0
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let beat = Beat {
        t: cx.flow as f32,
        enter: 1.0,
        over: 1.0,
        open: view.off.is_none(),
        found: 0,
        typed: story
            .code_of(story.now.agent)
            .filter(|c| c.step == view.step)
            .map_or(0.0, |c| c.typed as f32),
        call,
        since,
    };
    // Room for the worker at the right of the words.
    let mut who = cx.on("worker") && glass.width() > 170.0;
    if line {
        // The words come first.
        let (verb, what) = one_line(cx, &view);
        let size = st.font(19.0, 13.0);
        let w = hud.words.size(p, verb, style(HEAD, size, INK)).x
            + hud
                .words
                .size(p, what, style(HEAD_SOFT, size * 0.86, INK))
                .x
            + size * 0.4;
        who &= w < st.s(glass.width() - 60.0);
    }
    let long = !line
        && story
            .needs
            .as_ref()
            .is_some_and(|n| who && !asked(p, cx, &st, glass, n, glass.width() - 118.0, false).2);
    who &= !long;
    let s = if line {
        0.4
    } else {
        (glass.height() / 108.0 * 0.66)
            .min(glass.width() / 214.0 * 0.72)
            .min(1.0)
    };
    let side = if who {
        if line { 40.0 } else { 100.0 * s }
    } else {
        0.0
    };
    if who {
        let mut ink = Ink::new(p.pixels_per_point());
        let x = glass.right() - side * if line { 0.6 } else { 0.62 };
        let m = Affine::scale(s * k, s * k).then(Affine::shift(
            st.p(
                x,
                if line {
                    glass.top() + if view.act == Act::Fail { 42.0 } else { 58.0 }
                } else {
                    glass.bottom() - 6.0
                },
            )
            .to_vec2(),
        ));
        small_scene(
            &mut Pen {
                ink: &mut ink,
                m,
                pal: c,
            },
            view.act,
            &beat,
        );
        ink.paint(&q);
    }
    if line {
        say_line(&q, hud.words, cx, &st, glass, &view, c, side);
    } else {
        say(&q, hud.words, cx, &st, glass, &view, c, side, slide, long);
    }
    glazing(ui, p, hud.art, g, k);

    // The left end: the maker, the reels, the lines changed.
    if let Some(r) = reels {
        turn_reels(ui, p, hud.art, cx, &st, r);
        if !line {
            hud.words.put(
                p,
                st.p(r.left() + 1.0, body.top() + 21.0),
                Align2::LEFT_CENTER,
                "GlassBox",
                style(BRAND, st.font(17.0, 11.0), sh.ink).gap(-0.03),
            );
            let t = &story.totals;
            if t.add + t.del > 0 {
                let s = style(BOLD, st.font(15.0, 11.0), sh.ink);
                let y = body.bottom() - 20.0;
                hud.words.put(
                    p,
                    st.p(r.left() + 1.0, y),
                    Align2::LEFT_CENTER,
                    &format!("+{}", short(t.add)),
                    s,
                );
                if t.del > 0 {
                    hud.words.put(
                        p,
                        st.p(r.right() - 1.0, y),
                        Align2::RIGHT_CENTER,
                        &format!("\u{2212}{}", short(t.del)),
                        s,
                    );
                }
            }
        }
    }

    // The keys.
    let time = clock(if story.mood == Mood::Empty {
        0
    } else {
        story.elapsed_ms()
    });
    let Some(first) = l.holes.first().copied() else {
        return;
    };
    let second = l.holes.get(1).copied();
    if let Some(b) = second {
        if story.replay {
            key(ui, p, hud, cx, &st, b, "Back to now", "white", None);
        } else {
            let c = on(&st, b).center();
            hud.words.put_in(
                p,
                c,
                Align2::CENTER_CENTER,
                &time,
                style(BOLD, st.font(21.0, 13.0), rgb(0xDF_E6_EE)).gap(0.0),
                10.0,
                st.s(b.width() - 12.0),
            );
        }
        key(
            ui,
            p,
            hud,
            cx,
            &st,
            first,
            "Open chat",
            if needs { "needs" } else { "off" },
            story.needs.as_ref().map(|n| n.on),
        );
    } else if needs {
        key(
            ui,
            p,
            hud,
            cx,
            &st,
            first,
            "Open chat",
            "needs",
            story.needs.as_ref().map(|n| n.on),
        );
    } else if story.replay {
        key(ui, p, hud, cx, &st, first, "Back to now", "white", None);
    } else {
        hud.words.put_in(
            p,
            on(&st, first).center(),
            Align2::CENTER_CENTER,
            &time,
            style(BOLD, st.font(19.0, 13.0), rgb(0xDF_E6_EE)).gap(0.0),
            10.0,
            st.s(first.width() - 10.0),
        );
    }
}

fn one_line<'a>(cx: &Cx<'a>, v: &'a View) -> (&'a str, &'a str) {
    let story = cx.story;
    match (&story.needs, v.act) {
        (Some(n), _) => ("Needs you", n.what.as_str()),
        (_, Act::Done) if !story.reply.is_empty() => (v.verb.as_str(), story.reply.as_str()),
        (_, Act::Ready) => (v.verb.as_str(), "Ask for something in the chat"),
        _ => (
            v.verb.as_str(),
            [&v.target, &v.sub, &v.note]
                .into_iter()
                .find(|t| !t.is_empty())
                .map_or("", |t| t.as_str()),
        ),
    }
}

/// One line: what it does, and with what.
#[allow(clippy::too_many_arguments)]
fn say_line(
    p: &Painter,
    words: &mut Words,
    cx: &mut Cx,
    st: &Stage,
    g: Rect,
    v: &View,
    c: Pal,
    side: f32,
) {
    let y = st.p(0.0, g.center().y).y;
    let x = st.p(g.left() + 9.0, 0.0).x;
    let room = st.s(g.width() - 15.0 - side);
    let size = st.font(19.0, 13.0);
    let bold = style(HEAD, size, c.words).gap(-0.02);
    let (verb, what) = one_line(cx, v);
    let w = words
        .put_in(p, pos2(x, y), Align2::LEFT_CENTER, verb, bold, 11.0, room)
        .x;
    let gap = size * 0.32;
    if room - w - gap > size * 2.0 {
        small(
            p,
            pos2(x + w + gap, y + size * 0.04),
            Align2::LEFT_CENTER,
            what,
            style(HEAD_SOFT, (size * 0.86).max(12.0), c.words),
            room - w - gap,
        );
    }
}

/// What it waits for, in lines of at most `room` units, and whether all of it is there. `full`: the
/// words have the whole screen.
fn asked(
    p: &Painter,
    cx: &Cx,
    st: &Stage,
    g: Rect,
    n: &Needs,
    room: f32,
    full: bool,
) -> (Vec<String>, f32, bool) {
    let least = 11.0 * cx.small.max(1.0);
    let top = if full { 45.0 } else { 58.0 };
    fit_all(
        p,
        &n.what,
        if n.permission { MONO } else { BOLD },
        st.font(14.5 * cx.small, least),
        st.font(11.0, least),
        1.16,
        st.s(room),
        st.s(g.height() - top - 4.0),
        12,
    )
}

/// Several lines.
#[allow(clippy::too_many_arguments)]
fn say(
    p: &Painter,
    words: &mut Words,
    cx: &mut Cx,
    st: &Stage,
    g: Rect,
    v: &View,
    c: Pal,
    side: f32,
    slide: f32,
    long: bool,
) {
    let story = cx.story;
    let x = g.left() + 11.0 + slide;
    let room = g.width() - 18.0 - side;
    let head = st.font(if long { 22.0 } else { 27.0 }, 15.0);
    let bold = style(HEAD, head, c.words).gap(-0.022);
    words.put_in(
        p,
        st.p(x, g.top() + if long { 17.0 } else { 21.0 }),
        Align2::LEFT_CENTER,
        &v.verb,
        bold,
        14.0,
        st.s(room + side * 0.12),
    );
    let mut y = g.top() + if long { 28.5 } else { 40.0 };
    let text = |p: &Painter,
                words: &mut Words,
                y: &mut f32,
                t: &str,
                face,
                size: f32,
                rows: usize,
                foot: f32| {
        let size = st.font(size * cx.small, 11.0 * cx.small.max(1.0));
        let lead = 1.16;
        let (lines, size) = fit_lines(
            p,
            t,
            face,
            size,
            (size * 0.8).max(11.0 * cx.small.max(1.0)),
            lead,
            st.s(room),
            st.s(foot - *y).max(size * lead),
            rows,
        );
        for l in &lines {
            words.put(
                p,
                pos2(st.p(x, 0.0).x, st.p(0.0, *y).y + size * lead / 2.0),
                Align2::LEFT_CENTER,
                l,
                style(face, size, c.words),
            );
            *y += size * lead / st.k;
        }
    };
    let foot = g.bottom() - 7.0;
    if let Some(n) = &story.needs {
        text(p, words, &mut y, &n.ask, TEXT, 13.5, 1, foot);
        y = g.top() + if long { 45.0 } else { 58.0 };
        let (lines, size, _) = asked(p, cx, st, g, n, g.width() - 18.0 - side, long);
        for l in &lines {
            words.put(
                p,
                pos2(st.p(x, 0.0).x, st.p(0.0, y).y + size * 0.58),
                Align2::LEFT_CENTER,
                l,
                style(if n.permission { MONO } else { BOLD }, size, c.words).gap(0.0),
            );
            y += size * 1.16 / st.k;
        }
        return;
    }
    // What it says at the foot: what is wrong before helpers that are done.
    let busy = story.helpers().any(|(_, a)| !a.done());
    let note = !v.note.is_empty() && !busy;
    let chips = story.agents.len() > 1 && v.act != Act::Done && !note;
    let floor = if chips || note { foot - 22.0 } else { foot };
    match v.act {
        Act::Done => {
            let t = if story.reply.is_empty() {
                &v.sub
            } else {
                &story.reply
            };
            text(p, words, &mut y, t, TEXT, 15.0, 3, foot - 19.0);
            if let Some(t) = story.totals.tests {
                let s = if t.failed > 0 {
                    format!("{} failed", short(t.failed))
                } else {
                    format!("{} passed", short(t.passed))
                };
                small(
                    p,
                    st.p(x, foot - 8.0),
                    Align2::LEFT_CENTER,
                    &s,
                    style(
                        ROW_BOLD,
                        st.font(14.0, 11.0),
                        if t.failed > 0 { FAIL } else { c.words },
                    ),
                    st.s(room),
                );
            }
        }
        _ => {
            let t = if v.target.is_empty() {
                &v.sub
            } else {
                &v.target
            };
            // Alone it may have all the lines there are.
            let rows = if v.target.is_empty() { 5 } else { 2 };
            text(p, words, &mut y, t, TEXT, 16.0, rows, floor);
            if !v.target.is_empty() && !v.sub.is_empty() && floor - y > 15.0 {
                text(p, words, &mut y, &v.sub, TEXT, 13.0, 2, floor);
            }
        }
    }
    if note {
        small(
            p,
            st.p(x, foot - 8.0),
            Align2::LEFT_CENTER,
            &v.note,
            style(ROW_BOLD, st.font(14.0, 11.0), c.words),
            st.s(room),
        );
    }
    if !chips {
        return;
    }
    // The helpers, each a label: filled while it works.
    let size = st.font(13.0 * cx.small, 11.0 * cx.small.max(1.0));
    let h = size * 1.42;
    let mut at_x = st.p(x, 0.0).x;
    let end = at_x + st.s(room);
    let mid = st.p(0.0, foot - 9.0).y;
    let n = story.agents.len() - 1;
    let mut order: Vec<_> = story
        .helpers()
        .map(|(_, a)| (a.name.clone(), a.done()))
        .collect();
    // The one the words above are about comes first.
    order.sort_by_key(|(name, done)| (*done, *name != v.by));
    if n > 1 && order.iter().all(|(_, done)| *done) {
        order = vec![(format!("{n} helpers"), true)];
    }
    let n = order.len();
    for (i, (mut name, done)) in order.into_iter().enumerate() {
        let left = n - i;
        let more = format!("+{left}");
        let s = style(ROW_BOLD, size, c.words);
        let keep = if left > 1 {
            words.size(p, &more, s).x + size * 1.5
        } else {
            0.0
        };
        if done {
            name.push_str(" done");
        }
        let w = words.size(p, &name, s).x.min(st.s(room) * 0.62) + size * 0.95;
        if at_x + w + keep > end && i > 0 {
            small(
                p,
                pos2(at_x, mid),
                Align2::LEFT_CENTER,
                &more,
                s,
                end - at_x,
            );
            break;
        }
        let b = Rect::from_min_size(pos2(at_x, mid - h / 2.0), vec2(w.min(end - at_x), h));
        let col = if done {
            p.rect_stroke(
                b,
                st.s(3.0),
                egui::Stroke::new(st.line(1.5), c.words),
                egui::StrokeKind::Inside,
            );
            c.words
        } else {
            p.rect_filled(b, st.s(3.0), c.ink);
            if c.ink == INK { WHITE } else { c.back }
        };
        small(
            p,
            b.left_center() + vec2(size * 0.45, 0.0),
            Align2::LEFT_CENTER,
            &name,
            style(ROW_BOLD, size, col),
            b.width() - size * 0.8,
        );
        at_x += w + st.s(5.0);
    }
}

/// Two reels of tape behind a window.
fn turn_reels(ui: &Ui, p: &Painter, art: &mut Art, cx: &mut Cx, st: &Stage, r: Rect) {
    let b = r.shrink(1.5);
    let story = cx.story;
    #[allow(clippy::cast_precision_loss)]
    let run = 0.04
        + 0.92
            * (1.0
                - (-(story.steps.len() as f32 + story.elapsed_ms() as f32 / 20_000.0) / 34.0)
                    .exp());
    let (big, least) = (b.height() * 0.53, b.height() * 0.25);
    let size = |t: f32| mix(big * big, least * least, t).sqrt();
    let (xs, y) = (
        [b.left() + b.height() * 0.47, b.right() - b.height() * 0.47],
        b.center().y,
    );
    let rs = [size(run), size(1.0 - run)];
    let mut ink = Ink::new(p.pixels_per_point());
    for (x, rr) in xs.into_iter().zip(rs) {
        // Only what shows between the rounded ends.
        let pts: Vec<Pos2> = (0..=40_u8)
            .map(|i| {
                let a = f32::from(i) / 40.0 * TAU;
                let q = pos2(
                    x + a.cos() * rr,
                    (y + a.sin() * rr).clamp(b.top(), b.bottom()),
                );
                let half = b.height() / 2.0;
                let dx = (half * half - (q.y - y).powi(2)).max(0.0).sqrt();
                let q = pos2(q.x.clamp(b.left() + half - dx, b.right() - half + dx), q.y);
                st.p(q.x, q.y)
            })
            .collect();
        ink.fill(&Path::poly(&pts, true), rgb(0x5A_4032));
    }
    ink.paint(p);
    let hub = b.height() * 0.44;
    let pic = art.get(ui, "hub", st.v(hub, hub), 0, art::hub);
    if pic.is_none() {
        for x in xs {
            p.circle_filled(st.p(x, y), st.s(hub * 0.48), rgb(0xF4_F3_EC));
            p.circle_filled(st.p(x, y), st.s(hub * 0.27), rgb(0x0C_16_26));
        }
    }
    if let Some(h) = pic {
        #[allow(clippy::cast_possible_truncation)]
        let t = if cx.on("reels") {
            cx.flow as f32 * 2.2
        } else {
            0.0
        };
        for (x, rr) in xs.into_iter().zip(rs) {
            h.paint_turned(
                p,
                st.p(x, y),
                st.v(hub, hub),
                -(t * hub * 0.6 / rr.max(1.0)) % TAU + x,
                WHITE,
            );
        }
    }
    let mut ink = Ink::new(p.pixels_per_point());
    let (h, q) = (b.height(), |x: f32, y: f32| st.p(b.left() + x, b.top() + y));
    ink.fill(
        &Path::poly(
            &[
                q(h * 0.36, 0.0),
                q(h * 0.68, 0.0),
                q(h * 0.44, h),
                q(h * 0.2, h * 0.9),
            ],
            true,
        ),
        rgba(0xFF_FF_FF, 0.1),
    );
    ink.paint(p);
}

/// One key in the hole `r`.
#[allow(clippy::too_many_arguments)]
fn key(
    ui: &mut Ui,
    p: &Painter,
    hud: &mut Hud,
    cx: &mut Cx,
    st: &Stage,
    r: Rect,
    text: &str,
    kind: &'static str,
    since: Option<f32>,
) {
    let c = on(st, r);
    let (w, h) = (r.width() - 6.0, r.height() - 6.0);
    // A little larger than it looks: the small form is small.
    let hit = kit::hit(ui, c.expand(4.0), text, text);
    let up = kind != "off";
    let press = if up && hit.is_pointer_button_down_on() {
        1.0
    } else {
        0.0
    };
    let mut lift = 0.0;
    let mut bob = 0.0;
    if let Some(age) = since {
        lift = ease::back(cx.t01(age, 0.0, 0.4));
        if age < 3.0 && !cx.still {
            cx.frame(Pace::Full);
            bob = ((age * 4.2).sin() * 0.5 + 0.5) * (1.0 - ease::both((age - 2.2) / 0.8));
        }
    }
    let at = c.center()
        + st.v(
            -1.2 * lift + press * 1.2,
            -1.4 * lift - bob * 1.6 + press * 2.0,
        );
    let k = (1.0 + bob * 0.02) * (1.0 - press * 0.03);
    // The pictures of keys are made for the large machine: half their units here.
    let sh = art::shell(cx.choice("body"));
    let size = st.v(w + 26.0, h + 26.0);
    let name = format!("key-{kind}-{text}");
    match hud.art.get(ui, &name, size, tag(cx.choice("body")), || {
        art::big(w * 2.0, h * 2.0, kind, &sh)
    }) {
        Some(b) => b.paint(p, Rect::from_center_size(at, size * k), WHITE),
        None => {
            p.rect_filled(
                Rect::from_center_size(at, st.v(w, h)),
                st.s(7.0),
                match kind {
                    "needs" => NEEDS,
                    "white" => rgb(0xF0_F0_EC),
                    _ => rgb(0x20_38_5A),
                },
            );
        }
    }
    let colour = match kind {
        "off" if !hit.hovered() => rgb(0x93_A9_C5),
        "off" => WHITE,
        _ => INK,
    };
    keys_words(
        p,
        hud.words,
        at,
        text,
        Vec2::new(st.s(w), st.s(h)) * k,
        colour,
    );
    if hit.clicked() {
        cx.act(if text == "Open chat" {
            LookAction::OpenChat
        } else {
            LookAction::GoLive
        });
    }
}
