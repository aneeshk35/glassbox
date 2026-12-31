//! The whole window: lid, water, sand clock and cabinet.

use std::sync::Arc;

use egui::{Align2, Color32, CornerRadius, Mesh, Painter, Pos2, Rect, Shape, Ui, Vec2, pos2, vec2};

use super::Tank;
use super::card;
use super::draw::{
    self, BOLD, Mark, PINK, Run, TEXT, Theme, WHITE, diff, lay, plate, put_plate, runs, words,
    words_fit,
};
use super::mesh::Build;
use super::sandclock::{self, Clock};
use super::sign::{Sign, open_chat};
use super::world::{Call, FRONT, Life, Room, Spot, build_of, spots};
use crate::host::{Cx, LookAction};
use crate::kit::{self, Ink, Path, blend, ease, fade, rgb, text};
use crate::story::{self, Kind, Mood, Step, Story};

/// Where everything goes, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub all: Rect,
    /// Points per design pixel.
    pub u: f32,
    /// Multiplies small text.
    pub small: f32,
    pub lid: Rect,
    pub glass: Rect,
    sand: Rect,
    pub base: Rect,
    board: Option<Rect>,
    pub card: Rect,
    key: Option<Rect>,
}

impl Plan {
    /// A size for small words.
    pub fn f(&self, v: f32) -> f32 {
        ((v * self.u).max(11.0) * self.small * 2.0).round() / 2.0
    }
}

fn plan(all: Rect, cx: &Cx) -> Plan {
    let (w, h) = (all.width(), all.height());
    let u = (w / 1440.0).min(h / 900.0).clamp(0.60, 3.0);
    // A tall narrow window has more height to give.
    let u = if h > w {
        (w / 1000.0).min(h / 900.0).clamp(0.60, 3.0)
    } else {
        u
    };
    let small = cx.small;
    let f = |v: f32| (v * u).max(11.0) * small;
    let side = 12.0 * u;
    let lid = Rect::from_min_max(
        all.min + vec2(side, 5.0 * u),
        pos2(all.right() - side, all.top() + 101.0 * u),
    );
    let row = f(15.0) * 1.63;
    let key_h = if cx.legend && h > 560.0 && w > 700.0 {
        f(13.0) * 1.9
    } else {
        0.0
    };
    let stacked = w < 860.0 && h > 720.0;
    let tight = h < 540.0;
    let base_h = if stacked {
        (h * 0.40).clamp(row * 13.0, row * 20.0)
    } else if tight {
        (h * 0.27).max(row * 5.4)
    } else {
        // Seven steps under the prompt, as long as the water keeps most of the window.
        (row * 8.75 + 24.0 * u + key_h).clamp(h * 0.25, h * 0.42)
    };
    let base = Rect::from_min_max(
        pos2(all.left() + side, all.bottom() - base_h - 18.0 * u),
        pos2(all.right() - side, all.bottom() - 18.0 * u),
    );
    let sand_h = (62.0 * u).max(38.0);
    let glass_x = 28.0 * u;
    let sand = Rect::from_min_max(
        pos2(all.left() + glass_x, base.top() + 6.0 * u - sand_h),
        pos2(all.right() - glass_x, base.top() + 6.0 * u),
    );
    let glass = Rect::from_min_max(
        pos2(sand.left(), lid.bottom() - 9.0 * u),
        pos2(sand.right(), sand.top() + 10.0 * u),
    );
    let pad = 16.0 * u;
    let inner = Rect::from_min_max(
        base.min + vec2(pad, 19.0 * u),
        base.max - vec2(pad, 15.0 * u + key_h),
    );
    let key = (key_h > 0.0).then(|| {
        Rect::from_min_max(
            pos2(inner.left() + 6.0 * u, inner.bottom() + 3.0 * u),
            pos2(inner.right() - 6.0 * u, base.bottom() - 6.0 * u),
        )
    });
    let gap = 16.0 * u;
    let (board, card) = if stacked {
        let y = inner.top() + inner.height() * 0.50;
        (
            Some(Rect::from_min_max(
                pos2(inner.left(), y + gap * 0.5),
                inner.max,
            )),
            Rect::from_min_max(inner.min, pos2(inner.right(), y - gap * 0.5)),
        )
    } else if tight && w < 900.0 {
        (None, inner)
    } else {
        let x = inner.left() + (inner.width() - gap) * 0.594;
        (
            Some(Rect::from_min_max(inner.min, pos2(x, inner.bottom()))),
            Rect::from_min_max(pos2(x + gap, inner.top()), inner.max),
        )
    };
    Plan {
        all,
        u,
        small,
        lid,
        glass,
        sand,
        base,
        board,
        card,
        key,
    }
}

/// The tank behind the glass `r`: it is as wide as the window lets it be.
fn room(r: Rect) -> Room {
    let mut k = r.height() / 4.88;
    let mut w = r.width() / k;
    if w < 9.2 {
        w = 9.2;
        k = r.width() / w;
    }
    let high = r.height() / k;
    Room {
        w,
        surf: FRONT + high - 0.38,
        view: [0.0, w, FRONT, FRONT + high],
        rect: r,
        far: false,
    }
}

/// A file's name in the sand, a helper's name under it...
struct Tag {
    at: Pos2,
    size: Vec2,
}

/// A tank smaller than this cannot be read.
const LEAST: Vec2 = vec2(420.0, 300.0);

/// What is left of it in a tiny window: the words, and the button when it is needed.
fn scrap(ui: &mut Ui, p: &Painter, r: Rect, t: &Theme, cx: &mut Cx) {
    let calls = cx.story.mood == Mood::Needs;
    p.rect_filled(r, 0.0, if calls { PINK } else { t.wall[0] });
    if !r.is_finite() || r.width() < 60.0 || r.height() < 24.0 {
        return;
    }
    let (verb, target) = headline(cx.story);
    let ink = if calls { WHITE } else { t.ink };
    let (x, w) = (r.left() + 10.0, r.width() - 20.0);
    let button = calls && r.height() > 90.0;
    if button && let Some(n) = &cx.story.needs {
        // Room for a small sign: the question, as much of the command as fits, the button.
        words_fit(
            p,
            r.min + vec2(10.0, 22.0),
            Align2::LEFT_CENTER,
            &n.ask,
            BOLD,
            22.0,
            13.0,
            w,
            ink,
        );
        let top = r.top() + 38.0;
        let room = r.bottom() - 52.0 - top;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rows = (room / (13.0 * 1.25)) as usize;
        if rows > 0 {
            let what = story::one_line(&n.what);
            let g = text::wrapped(p, &what, BOLD, 13.0, 1.25, w, rows, ink);
            p.galley(pos2(x, top), g, ink);
        }
        let b = Rect::from_min_max(pos2(x, r.bottom() - 44.0), r.max - vec2(10.0, 10.0));
        open_chat(ui, p, b, false, 16.0, cx);
        return;
    }
    let y = r.center().y;
    let one = r.height() < 60.0;
    let up = vec2(0.0, if one { 0.0 } else { 12.0 });
    let side = Align2::LEFT_CENTER;
    words_fit(p, pos2(x, y) - up, side, &verb, BOLD, 22.0, 12.0, w, ink);
    if !one {
        words_fit(p, pos2(x, y) + up, side, &target, TEXT, 15.0, 11.0, w, ink);
    }
}

/// `v` between `lo` and `hi`; `lo` when there is no room between them.
pub fn within(v: f32, lo: f32, hi: f32) -> f32 {
    v.min(hi).max(lo)
}

pub fn draw(tank: &mut Tank, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
    let story = cx.story;
    let t = draw::theme(cx.choice("lid"));
    let pl = plan(rect, cx);
    let u = pl.u;
    let p = ui.painter().clone();
    if rect.width() < LEAST.x || rect.height() < LEAST.y || !rect.is_finite() {
        scrap(ui, &p, rect, &t, cx);
        return;
    }
    behind(tank, &p, &pl, &t);

    // The water.
    let taste = tank.taste(cx);
    let r = room(pl.glass);
    let gap = (pl.f(15.0) * 7.2 / r.scale()).max(1.56);
    let (places, meadow) = spots(&r, gap);
    let asks = story
        .needs
        .as_ref()
        .filter(|_| story.mood == Mood::Needs)
        .map(|n| Sign::new(&p, &pl, story, n));
    let sign = asks.as_ref().map(|s| s.rect);
    let needs = sign.map(|s| {
        let free = (s.left() - pl.glass.left()) / r.scale();
        let size = 3.3f32.min(r.surf * 0.65).min((free / 1.75).max(1.7));
        let k = 14.25 / 12.0;
        // Off to the left when there is no room beside the sign.
        let x = (free * 0.50).max(size * 0.42);
        Call {
            x: (x - r.w / 2.0) * k + r.w / 2.0,
            y: r.surf * 0.50,
            size,
            edge: free,
        }
    });
    let (scene, life) = tank.world.update(cx, &r, &places, meadow, &taste, needs);
    if !tank.paint_water(ui, cx, &scene, pl.glass, CornerRadius::ZERO, false) {
        super::flat::water(&p, &pl.glass, 0.0, &r, story, &places, &life);
    }
    let on_glass = p.with_clip_rect(pl.glass.intersect(p.clip_rect()));
    {
        let mut ink = Ink::for_ui(ui);
        let dim = if taste.water == "night" { 0.45 } else { 1.0 };
        draw::shine(&mut ink, pl.glass, u, dim);
        ink.paint(&on_glass);
        let mut m = Mesh::default();
        let top = Rect::from_min_size(pl.glass.min, vec2(pl.glass.width(), 18.0 * u));
        plate(
            &mut m,
            top,
            [0.0; 4],
            &[
                (0.0, fade(rgb(0x0006_3a57), 0.40)),
                (1.0, fade(rgb(0x0006_3a57), 0.0)),
            ],
            pixel(ui),
        );
        let e = 12.0 * u;
        draw::glass_edge(
            &mut m,
            Rect::from_min_size(pl.glass.min, vec2(e, pl.glass.height())),
            false,
        );
        draw::glass_edge(
            &mut m,
            Rect::from_min_max(pos2(pl.glass.right() - e, pl.glass.top()), pl.glass.max),
            true,
        );
        p.add(Shape::mesh(m));
    }
    star(&on_glass, &r, &life, u);
    labels(ui, &p, &pl, cx, &r, &life, sign);
    tags(ui, &p, &pl, cx, &r, &places, meadow, sign);
    if let Some(tap) = life.tap {
        rings(&on_glass, r.project(tap), u, cx);
    }

    // The sand clock, then the cabinet over its lower edge.
    let clock = Clock::new(pl.sand, u, pl.small, story, None);
    sandclock::draw(tank, ui, cx, &clock);
    cabinet(tank, &p, &pl, &t);
    if let Some(b) = pl.board {
        board(tank, ui, &p, &pl, &t, b, cx);
    }
    card::draw(tank, ui, &p, &pl, &t, cx);
    if let Some(k) = pl.key {
        key(&p, &pl, &t, k, story);
    }
    lid(tank, ui, &p, &pl, &t, cx);
    if let Some(s) = asks {
        s.draw(tank, ui, &p, &pl, cx);
    }
}

fn pixel(ui: &Ui) -> f32 {
    1.0 / ui.pixels_per_point()
}

/// The wall and the shelf the tank stands on.
fn behind(tank: &mut Tank, p: &Painter, pl: &Plan, t: &Theme) {
    let (all, u) = (pl.all, pl.u);
    let key = tank.key(
        &(t.metal[0], pl.all.min.x.to_bits(), pl.all.min.y.to_bits()),
        all.size(),
        p,
    );
    let mesh = tank.keep.get("behind", key, || {
        let px = 1.0 / p.pixels_per_point();
        let mut ink = Ink::new(p.pixels_per_point());
        let mut m = Mesh::default();
        plate(
            &mut m,
            all,
            [0.0; 4],
            &[
                (0.0, t.wall[0]),
                (0.9, blend(t.wall[0], t.wall[1], 0.6)),
                (1.0, t.wall[1]),
            ],
            px,
        );
        let light = fade(WHITE, if t.dark { 0.05 } else { 0.55 });
        for (x, w) in [(0.0, 0.10), (0.13, 0.08)] {
            let x = all.left() + x * all.width();
            let lean = all.height() * 0.18;
            ink.fill(
                &Path::poly(
                    &[
                        pos2(x + lean, all.top()),
                        pos2(x + lean + w * all.width(), all.top()),
                        pos2(x + w * all.width(), all.bottom()),
                        pos2(x, all.bottom()),
                    ],
                    true,
                ),
                light,
            );
        }
        let shelf = Rect::from_min_max(pos2(all.left(), all.bottom() - 24.0 * u), all.max);
        let (a, b) = (
            blend(t.wall[0], WHITE, if t.dark { 0.12 } else { 0.8 }),
            blend(t.wall[1], t.metal[3], 0.4),
        );
        let mut s = Mesh::default();
        plate(
            &mut s,
            shelf,
            [0.0; 4],
            &[(0.0, a), (0.3, blend(a, b, 0.25)), (1.0, b)],
            px,
        );
        m.append_ref(&Arc::unwrap_or_clone(ink.into_mesh()));
        m.append_ref(&s);
        m
    });
    p.add(mesh);
    let under = Rect::from_min_max(
        pos2(pl.base.left() + 8.0 * u, pl.base.bottom() - 14.0 * u),
        pos2(pl.base.right() - 8.0 * u, pl.base.bottom() + 1.0 * u),
    );
    draw::shadow(
        p,
        under,
        12.0 * u,
        3.0 * u,
        12.0 * u,
        Color32::from_black_alpha(110),
    );
}

fn metal(t: &Theme) -> [(f32, Color32); 4] {
    [
        (0.0, t.metal[0]),
        (0.45, t.metal[1]),
        (0.8, t.metal[2]),
        (1.0, t.metal[3]),
    ]
}

/// The cabinet's body.
fn cabinet(tank: &mut Tank, p: &Painter, pl: &Plan, t: &Theme) {
    let (b, u) = (pl.base, pl.u);
    let key = tank.key(
        &(
            t.metal[0],
            b.min.x.to_bits(),
            b.min.y.to_bits(),
            u.to_bits(),
            pl.key.is_some(),
        ),
        b.size(),
        p,
    );
    draw::shadow(
        p,
        Rect::from_min_size(b.min, vec2(b.width(), 30.0 * u)),
        14.0 * u,
        -3.0 * u,
        9.0 * u,
        Color32::from_black_alpha(100),
    );
    let mesh = tank.keep.get("cabinet", key, || {
        let px = 1.0 / p.pixels_per_point();
        let mut m = Mesh::default();
        let rad = [14.0 * u, 14.0 * u, 28.0 * u, 28.0 * u];
        let stops = if t.wood || t.dark {
            [
                (0.0, t.metal[0]),
                (0.10, t.metal[1]),
                (0.75, t.metal[2]),
                (1.0, t.metal[3]),
            ]
        } else {
            [
                (0.0, WHITE),
                (0.12, rgb(0x00f3_fafd)),
                (0.60, rgb(0x00dc_ebf3)),
                (1.0, rgb(0x00a8_c6d6)),
            ]
        };
        plate(&mut m, b, rad, &stops, px);
        let mut ink = Ink::new(p.pixels_per_point());
        if t.wood {
            draw::grain(
                &mut ink,
                Rect::from_min_max(
                    b.min + vec2(14.0 * u, 6.0 * u),
                    pos2(
                        b.right() - 14.0 * u,
                        pl.key.map_or(b.bottom() - 6.0 * u, |k| k.top()),
                    ),
                ),
                5,
                u,
            );
        }
        ink.stroke(
            &Path::corners(b.shrink(0.5 * px), rad),
            (1.0 * u).max(px),
            fade(t.edge, 0.7),
        );
        m.append_ref(&Arc::unwrap_or_clone(ink.into_mesh()));
        let strip = Rect::from_min_size(
            b.min + vec2(14.0 * u, 3.0 * u),
            vec2(b.width() - 28.0 * u, 7.0 * u),
        );
        draw::trim(&mut m, strip, t, px);
        m
    });
    p.add(mesh);
}

/// The lid, with the giant words.
#[allow(clippy::too_many_lines)]
fn lid(tank: &mut Tank, ui: &mut Ui, p: &Painter, pl: &Plan, t: &Theme, cx: &mut Cx) {
    let story = cx.story;
    let (l, u) = (pl.lid, pl.u);
    draw::shadow(
        p,
        l,
        34.0 * u,
        3.0 * u,
        7.0 * u,
        Color32::from_black_alpha(110),
    );
    let key = tank.key(
        &(
            t.metal[0],
            l.min.x.to_bits(),
            l.min.y.to_bits(),
            u.to_bits(),
        ),
        l.size(),
        p,
    );
    let mesh = tank.keep.get("lid", key, || {
        let px = 1.0 / p.pixels_per_point();
        let mut m = Mesh::default();
        let rad = [40.0 * u, 40.0 * u, 3.0 * u, 3.0 * u];
        plate(&mut m, l, rad, &metal(t), px);
        let mut ink = Ink::new(p.pixels_per_point());
        if t.wood {
            draw::grain(&mut ink, l.shrink2(vec2(20.0 * u, 5.0 * u)), 1, u);
        }
        ink.stroke(
            &Path::corners(l.shrink(0.5 * px), rad),
            (1.0 * u).max(px),
            fade(t.edge, 0.9),
        );
        m.append_ref(&Arc::unwrap_or_clone(ink.into_mesh()));
        // The light on its upper edge.
        let top = Rect::from_min_max(
            l.min + vec2(5.0 * u, 4.0 * u),
            pos2(l.right() - 5.0 * u, l.top() + 25.0 * u),
        );
        plate(
            &mut m,
            top,
            [35.0 * u, 35.0 * u, 0.0, 0.0],
            &[
                (0.0, fade(WHITE, t.gloss)),
                (1.0, fade(WHITE, t.gloss * 0.08)),
            ],
            px,
        );
        let strip = Rect::from_min_max(pos2(l.left(), l.bottom() - 13.0 * u), l.max);
        draw::trim(&mut m, strip, t, px);
        m
    });
    p.add(mesh);

    let mid = l.top() + 43.0 * u;
    let wide = l.width() / u;
    // The project, with the tank's own sign.
    let mut x = l.left() + 34.0 * u;
    let mut end = l.right() - 34.0 * u;
    if wide > 880.0 {
        let s = 36.0 * u;
        let sign = Rect::from_center_size(pos2(x + s / 2.0, mid), Vec2::splat(s));
        put_plate(
            p,
            sign,
            9.0 * u,
            &[
                (0.0, rgb(0x008f_e9f6)),
                (0.4, rgb(0x0025_b3d6)),
                (1.0, rgb(0x000a_7fae)),
            ],
        );
        let mut ink = Ink::for_ui(ui);
        let m = kit::Affine::scale(u, u).then(kit::Affine::shift(sign.min.to_vec2()));
        ink.fill(
            &Path::svg("M2 11 Q10 6 18 11 T34 11 V5 Q34 2 29 2 H7 Q2 2 2 6z").transform(&m),
            fade(WHITE, 0.85),
        );
        let fish = Path::svg("M8 23 q7 -9 14 -1 l5 -4 v9 l-5 -4 q-7 8 -14 0z").transform(&m);
        let body = match cx.choice("fish") {
            "koi" => rgb(0x00ff_f4ea),
            "tang" => rgb(0x0014_4be6),
            _ => rgb(0x00ff_6a3d),
        };
        ink.fill(&fish, body);
        ink.stroke(&fish, 1.2 * u, WHITE);
        ink.paint(p);
        let name = if story.project.is_empty() {
            "GlassBox"
        } else {
            &story.project
        };
        let n = words_fit(
            p,
            pos2(x + s + 9.0 * u, mid),
            Align2::LEFT_CENTER,
            name,
            BOLD,
            (23.0 * u).max(12.0),
            pl.f(15.0),
            // A long name may have more room in a wide window.
            (wide * 0.17).clamp(108.0, 260.0) * u,
            t.on_lid,
        );
        x = (n.right() + 16.0 * u).max(x + 150.0 * u);
    }

    // Play or stop, while looking back.
    if story.replay {
        let c = pos2(end - 24.0 * u, mid);
        let r = Rect::from_center_size(c, Vec2::splat(52.0 * u));
        let hit = kit::hit(ui, r, "play", if cx.playing { "Pause" } else { "Play" });
        let lift = if hit.hovered() { 0.14 } else { 0.0 };
        draw::shadow(
            p,
            r,
            26.0 * u,
            2.0 * u,
            5.0 * u,
            Color32::from_black_alpha(90),
        );
        put_plate(
            p,
            r,
            26.0 * u,
            &[
                (0.0, blend(rgb(0x008f_e9f6), WHITE, lift)),
                (0.4, blend(rgb(0x0025_b3d6), WHITE, lift)),
                (1.0, blend(rgb(0x000a_7fae), WHITE, lift)),
            ],
        );
        let mut ink = Ink::for_ui(ui);
        let at = |x: f32, y: f32| c + vec2(x, y) * u;
        if cx.playing {
            for x in [-7.5, 2.0] {
                ink.fill(
                    &Path::rounded(Rect::from_min_size(at(x, -9.5), vec2(5.5, 19.0) * u), u),
                    WHITE,
                );
            }
        } else {
            ink.fill(
                &Path::poly(&[at(-6.0, -10.0), at(11.0, 0.0), at(-6.0, 10.0)], true),
                WHITE,
            );
        }
        ink.paint(p);
        if hit.clicked() {
            cx.act(LookAction::Play(!cx.playing));
        }
        end -= 66.0 * u;
    }

    // How long, how much.
    let totals = story.totals.clone();
    let big = words(
        p,
        pos2(end, mid - 13.0 * u),
        Align2::RIGHT_CENTER,
        &if story.mood == Mood::Empty {
            String::new()
        } else {
            story::clock(story.elapsed_ms())
        },
        BOLD,
        (25.0 * u).max(14.0),
        t.on_lid,
    );
    let size = pl.f(15.0);
    let y = mid + 14.0 * u;
    let left = if totals.files > 0 {
        let d = lay(
            p,
            pos2(end, y),
            Align2::RIGHT_CENTER,
            diff(p, size, totals.add, totals.del, t.on_lid_good, t.on_lid_bad),
            t.on_lid,
        );
        let n = format!(
            "{} {}{}",
            totals.files,
            if totals.files == 1 { "file" } else { "files" },
            if totals.add + totals.del > 0 {
                "  "
            } else {
                " changed"
            }
        );
        words(
            p,
            pos2(d.left(), y),
            Align2::RIGHT_CENTER,
            &n,
            TEXT,
            size,
            t.on_lid_soft,
        )
        .left()
    } else if story.mood == Mood::Empty {
        big.left()
    } else {
        words(
            p,
            pos2(end, y),
            Align2::RIGHT_CENTER,
            "No changes yet",
            TEXT,
            size,
            t.on_lid_soft,
        )
        .left()
    };
    let end = left.min(big.left()).min(end - 128.0 * u) - 16.0 * u;

    // The words.
    let plaque = Rect::from_min_max(pos2(x, l.top() + 12.0 * u), pos2(end, l.top() + 74.0 * u));
    let calls = story.mood == Mood::Needs;
    let bad = story.mood == Mood::Failed || story.now.failed;
    let done = story.mood == Mood::Done;
    let ground = if calls {
        PINK
    } else if t.dark {
        rgb(0x0005_0a0e)
    } else {
        WHITE
    };
    let shade = blend(ground, Color32::BLACK, if calls { 0.24 } else { 0.12 });
    put_plate(
        p,
        plaque,
        16.0 * u,
        &[
            (0.0, shade),
            (0.08, blend(ground, shade, 0.25)),
            (0.16, ground),
            (1.0, ground),
        ],
    );
    {
        let mut ink = Ink::for_ui(ui);
        let line = if calls {
            fade(WHITE, 0.9)
        } else {
            fade(t.edge, 0.55)
        };
        ink.stroke(
            &Path::rounded(plaque, 16.0 * u),
            (1.0 * u).max(pixel(ui)),
            line,
        );
        ink.paint(p);
    }
    let strong = if calls {
        WHITE
    } else if bad {
        t.bad
    } else if done {
        t.good
    } else {
        t.ink
    };
    let quiet = if calls { WHITE } else { t.name };
    // New words rise into place.
    let k = ease::out(cx.t01(story.now.on, 0.0, 0.32));
    let inside = p.with_clip_rect(plaque.intersect(p.clip_rect()));
    let y = plaque.center().y + (1.0 - k) * 16.0 * u;
    let (verb, target) = headline(story);
    let x = plaque.left() + 21.0 * u;
    let room = plaque.right() - 16.0 * u - x;
    let v = big_words(
        tank,
        &inside,
        pos2(x, y),
        &verb,
        BOLD,
        42.0 * u,
        20.0 * u,
        room,
        fade(strong, k),
    );
    if !target.is_empty() {
        let gap = 13.0 * u;
        let left = room - v - gap;
        if left > 40.0 * u {
            big_words(
                tank,
                &inside,
                pos2(x + v + gap, y),
                &target,
                TEXT,
                35.0 * u,
                20.0 * u,
                left,
                fade(quiet, k),
            );
        }
    }
}

/// "Tests helper", but not "Helper 3 helper", and nothing behind a name that is long already.
pub fn helper_name(name: &str) -> String {
    if name.to_lowercase().contains("helper") || name.chars().count() > 16 {
        name.to_owned()
    } else {
        format!("{name} helper")
    }
}

/// The giant words: what happens, and to what.
pub fn headline(story: &Story) -> (String, String) {
    let n = &story.now;
    let step = story.now_step();
    let mut verb = n.verb.clone();
    let mut target = n.target.clone();
    match story.mood {
        Mood::Working if n.failed => {
            verb = match step.and_then(|s| s.tests) {
                Some(t) if t.failed == 1 => "1 test failed".to_owned(),
                Some(t) if t.failed > 1 => format!("{} tests failed", t.failed),
                _ => "Failed".to_owned(),
            };
        }
        Mood::Working if story.quiet => {
            "Quiet".clone_into(&mut verb);
            target = format!("nothing new for {}", story::clock(card::silent_ms(story)));
        }
        Mood::Empty => "Ask for something and the reef begins to grow".clone_into(&mut target),
        Mood::Working | Mood::Needs | Mood::Failed | Mood::Done | Mood::Stopped => {}
    }
    if n.kind == Kind::Spawn
        && let Some(a) = step
            .and_then(|s| s.spawned)
            .and_then(|i| story.agents.get(i))
    {
        target = helper_name(&a.name);
    }
    (verb, story::one_line(&target))
}

/// Words up to 60 points come from egui, bigger ones as outlines. Returns their width.
#[allow(clippy::too_many_arguments)]
fn big_words(
    tank: &mut Tank,
    p: &Painter,
    at: Pos2,
    s: &str,
    face: kit::Face,
    size: f32,
    min: f32,
    max: f32,
    color: Color32,
) -> f32 {
    if size <= 58.0 || !text::has_all(face, s) {
        let r = words_fit(
            p,
            at,
            Align2::LEFT_CENTER,
            s,
            face,
            size.min(58.0),
            min.min(58.0),
            max,
            color,
        );
        return r.width();
    }
    let l = tank.letters(face, s);
    let k = within(max / l.width.max(0.01), min.min(size), size);
    if l.width * k > max {
        return words_fit(
            p,
            at,
            Align2::LEFT_CENTER,
            s,
            face,
            58.0,
            min.min(58.0),
            max,
            color,
        )
        .width();
    }
    let m = kit::Affine::scale(k, k).then(kit::Affine::shift(
        at.to_vec2() + vec2(0.0, l.cap * k * 0.46),
    ));
    kit::path::fill(p, &l.path.transform(&m), color);
    l.width * k
}

/// What the fish found on the surface, and the names under the helpers.
#[allow(clippy::too_many_arguments)]
fn labels(
    ui: &mut Ui,
    p: &Painter,
    pl: &Plan,
    cx: &mut Cx,
    r: &Room,
    life: &Life,
    sign: Option<Rect>,
) {
    let story = cx.story;
    let u = pl.u;
    let g = pl.glass;
    let size = pl.f(15.0);
    let high = size * 1.72;
    let y = g.top() + 15.0 * u + high / 2.0 - 2.0 * u;
    // Search and page.
    let search = story.steps.iter().rev().find(|s| s.kind == Kind::Search);
    let web = story.steps.iter().rev().find(|s| s.kind == Kind::Web);
    let mut x = g.left() + g.width() * 0.405;
    let end = g.right() - 20.0 * u;
    let found = search.map(|s| match (s.open(), s.results) {
        (true, _) => format!("Searching for {}", s.target),
        (_, Some(1)) => format!("1 result for {}", s.target),
        (_, Some(n)) => format!("{n} results for {}", s.target),
        (_, None) => format!("Searched for {}", s.target),
    });
    let page = web.map(|s| format!("{} {}", if s.open() { "Reading" } else { "Read" }, s.target));
    let both = found.is_some() && page.is_some();
    for (i, (words_, step)) in [(found, search), (page, web)].into_iter().enumerate() {
        let (Some(w), Some(step)) = (words_, step) else {
            continue;
        };
        let left = if i == 0 && both {
            (end - x) * 0.58
        } else {
            end - x
        };
        if left < 90.0 {
            break;
        }
        let (w, size) = text::fit(p, &w, BOLD, size, 11.0, left - size * 1.8);
        let gal = text::galley(p, &w, BOLD, size, rgb(0x0006_324f));
        let a = cx.t01(step.on, 0.0, 0.3);
        let box_ = Rect::from_min_size(
            pos2(x, y - high / 2.0),
            vec2(gal.size().x + size * 1.7, high),
        );
        if sign.is_some_and(|s| s.expand(12.0 * u).intersects(box_)) {
            break;
        }
        pill(p, box_, a, u);
        draw::lay_seen(p, box_.center(), Align2::CENTER_CENTER, gal, WHITE, a);
        if i == 0
            && let Some(f) = &story.finds
            && !f.items.is_empty()
        {
            let hit = ui.interact(box_, ui.scope_id().with("finds"), egui::Sense::hover());
            hit.on_hover_ui(|ui| {
                for (title, url) in f.items.iter().take(8) {
                    ui.label(if title.is_empty() { url } else { title });
                }
            });
        }
        x = box_.right() + 22.0 * u;
    }

    if story.mood == Mood::Needs || !cx.on("tags") {
        return;
    }
    // Helpers. A name keeps clear of faces and of other names.
    let edge = g.shrink2(vec2(16.0 * u, 0.0));
    let heads: Vec<(usize, Rect)> = life
        .fish
        .iter()
        .map(|f| {
            (
                f.agent,
                Rect::from_center_size(
                    r.project(f.head),
                    Vec2::splat(r.scale() * 0.85 * f.s.min(1.5)),
                ),
            )
        })
        .collect();
    let mut placed: Vec<Rect> = Vec::new();
    for f in life.fish.iter().filter(|f| f.build != Build::Gold) {
        let Some(a) = story.agents.get(f.agent) else {
            continue;
        };
        let step = a.step.and_then(|i| story.steps.get(i)).filter(|s| s.active);
        let does = if a.done() {
            "done".to_owned()
        } else if story.busy() {
            step.map_or("thinking".to_owned(), |s| s.verb.to_lowercase())
        } else {
            "stopped".to_owned()
        };
        let ink = rgb(0x0006_324f);
        let name = story::clip(&a.name, 18);
        let gal = runs(
            p,
            size,
            &[
                Run {
                    s: &format!("{name} "),
                    face: BOLD,
                    color: ink,
                },
                Run {
                    s: &does,
                    face: TEXT,
                    color: ink,
                },
            ],
        );
        let w = gal.size().x + size * 1.6;
        let reach = f.build.below() * f.s;
        let below = r.project(f.at - vec3(0.0, reach, 0.0)) + vec2(0.0, high * 0.6);
        let above = r.project(f.at + vec3(0.0, reach, 0.0)) - vec2(0.0, high * 0.6);
        let place = |c: Pos2| {
            let c = pos2(
                within(c.x, edge.left() + w / 2.0, edge.right() - w / 2.0),
                within(
                    c.y,
                    g.top() + high * 2.2,
                    g.bottom() - 60.0 * u - high * 2.4,
                ),
            );
            Rect::from_center_size(c, vec2(w, high))
        };
        let side = vec2(w * 0.7, 0.0);
        let b = [
            below,
            above,
            below + side,
            below - side,
            above + side,
            above - side,
        ]
        .into_iter()
        .map(place)
        .find(|b| {
            !heads.iter().any(|(i, h)| *i != f.agent && h.intersects(*b))
                && !placed.iter().any(|q| q.expand(2.0).intersects(*b))
        })
        .unwrap_or_else(|| place(below));
        if sign.is_some_and(|s| s.expand(6.0).intersects(b)) {
            continue;
        }
        placed.push(b);
        let k = cx.t01(a.on, 0.7, 0.3);
        pill(p, b, k, u);
        draw::lay_seen(p, b.center(), Align2::CENTER_CENTER, gal, ink, k);
    }
    // The shoal.
    if !life.rest.is_empty() {
        let works = life
            .rest
            .iter()
            .filter(|i| story.agents.get(**i).is_some_and(|a| !a.done()))
            .count();
        let n = life.rest.len();
        let s = if works == n {
            format!("+{n} helpers working")
        } else if works > 0 {
            format!("+{n} helpers, {works} working")
        } else {
            format!("+{n} helpers done")
        };
        let gal = text::galley(p, &s, BOLD, size, rgb(0x0006_324f));
        let c = r.project(life.shoal - vec3(0.0, 0.55, 0.0)) + vec2(0.0, high * 0.6);
        let w = gal.size().x + size * 1.6;
        let c = pos2(c.x.min(g.right() - 16.0 * u - w / 2.0), c.y);
        // Clear of the other names: lower, or above the shoal.
        let up = r.project(life.shoal + vec3(0.0, 0.55, 0.0)) - vec2(0.0, high * 0.6);
        let c = [c, c + vec2(0.0, high * 1.1), pos2(c.x, up.y)]
            .into_iter()
            .find(|c| {
                let b = Rect::from_center_size(*c, vec2(w, high));
                !placed.iter().any(|q| q.expand(2.0).intersects(b))
            })
            .unwrap_or(c);
        let b = Rect::from_center_size(c, vec2(w, high));
        if sign.is_none_or(|s| !s.intersects(b)) {
            pill(p, b, 1.0, u);
            lay(p, c, Align2::CENTER_CENTER, gal, rgb(0x0006_324f));
        }
    }
}

use glam::vec3;

/// A white label with round ends.
fn pill(p: &Painter, r: Rect, a: f32, u: f32) {
    draw::shadow(
        p,
        r,
        r.height() / 2.0,
        2.0 * u,
        5.0 * u,
        fade(rgb(0x0000_2846), 0.42 * a),
    );
    put_plate(
        p,
        r,
        r.height() / 2.0,
        &[
            (0.0, fade(WHITE, a)),
            (0.6, fade(WHITE, a)),
            (1.0, fade(rgb(0x00e2_eff6), a)),
        ],
    );
}

/// The names in the sand.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn tags(
    ui: &mut Ui,
    p: &Painter,
    pl: &Plan,
    cx: &mut Cx,
    r: &Room,
    places: &[Spot],
    meadow: glam::Vec3,
    sign: Option<Rect>,
) {
    let story = cx.story;
    let all = cx.on("tags");
    let u = pl.u;
    let g = pl.glass;
    let size = pl.f(15.0);
    let own = places.len().min(story.files.len());
    let two = own > places.iter().filter(|s| !s.back).count() || story.files.len() > own;
    let foot = r.project(vec3(0.0, r.sand(1.0, -1.95), -1.95)).y;
    let front_h = size * 2.4;
    let back_h = size * 1.55;
    // Front names stand in the sand; names of the second row stand a step behind them.
    let (front_y, back_y) = if two {
        let y = pl.sand.top() - front_h - 3.0 * u;
        (y, (y - back_h - 4.0 * u).min(foot - 2.0 * u))
    } else {
        let y = foot.min(pl.sand.top() - front_h - 4.0 * u);
        (y, y)
    };
    let xs: Vec<f32> = places
        .iter()
        .filter(|s| !s.back)
        .map(|s| r.project(vec3(s.at.x, 0.9, -1.0)).x)
        .collect();
    let gap = xs
        .iter()
        .flat_map(|a| xs.iter().map(move |b| (a - b).abs()))
        .filter(|d| *d > 1.0)
        .fold(f32::MAX, f32::min);
    let most = if gap > 5000.0 { 200.0 * u } else { gap - 8.0 };
    let mut order: Vec<usize> = (0..own).collect();
    // What is worked on comes last, on top.
    order.sort_by_key(|i| (story.files[*i].active.is_some(), !places[*i].back));
    let put = |ui: &mut Ui,
               cx: &mut Cx,
               at: Tag,
               live: bool,
               a: f32,
               name: &str,
               below: Below,
               place: &str,
               full: &str,
               step: Option<usize>| {
        let b = Rect::from_min_size(at.at, at.size);
        if sign.is_some_and(|s| s.expand(4.0).intersects(b)) {
            return;
        }
        stake(p, b, live, a, u);
        let ink = if live { WHITE } else { rgb(0x0006_324f) };
        let quiet = if live { WHITE } else { rgb(0x0035_607a) };
        let (good, bad) = if live {
            (WHITE, WHITE)
        } else {
            (rgb(0x000c_7030), rgb(0x00b8_121f))
        };
        let small = size * 0.93;
        let line = |below: &Below| {
            let [good, bad, quiet] = [good, bad, quiet].map(|c| fade(c, a));
            under(p, small, below, place, [good, bad, quiet])
        };
        if at.size.y > size * 2.0 {
            let c = b.center();
            words_fit(
                p,
                pos2(c.x, b.top() + size * 0.80),
                Align2::CENTER_CENTER,
                name,
                BOLD,
                size,
                11.0,
                b.width() - size,
                fade(ink, a),
            );
            lay(
                p,
                pos2(c.x, b.top() + size * 1.83),
                Align2::CENTER_CENTER,
                line(&below),
                ink,
            );
        } else {
            let tail = line(&below);
            let w = tail.size().x;
            let r = words_fit(
                p,
                pos2(b.left() + size * 0.5, b.center().y),
                Align2::LEFT_CENTER,
                name,
                BOLD,
                small,
                11.0,
                b.width() - w - size * 1.5,
                fade(ink, a),
            );
            lay(
                p,
                pos2(r.right() + size * 0.5, b.center().y),
                Align2::LEFT_CENTER,
                tail,
                ink,
            );
        }
        if let Some(i) = step
            && kit::hit(ui, b, ("tag", full), full).clicked()
        {
            cx.seek_step(i);
        }
    };
    for i in order {
        let f = &story.files[i];
        let live = f.active.is_some();
        if !all && !live {
            continue;
        }
        let spot = places[i];
        let step = f.active.and_then(|s| story.steps.get(s));
        let below = came_to(f, step);
        let first = story
            .steps
            .iter()
            .find(|s| s.file == Some(i))
            .map_or(99.0, |s| s.on);
        let k = ease::back(cx.t01(first, 0.0, 0.45));
        let x = r.project(vec3(spot.at.x, 0.9, -1.0)).x;
        let one_line = spot.back;
        let name_w = text::width(p, &f.name, BOLD, size);
        let wide = |place: &str| under(p, size * 0.93, &below, place, [WHITE; 3]).size().x;
        // Two files of one name: the folder tells them apart, where it fits.
        let twin = story
            .files
            .iter()
            .enumerate()
            .any(|(k, o)| k != i && o.name == f.name);
        let place = f.dir.rsplit('/').next().unwrap_or("");
        let taken = if one_line { name_w * 0.95 } else { 0.0 };
        let place = if twin && taken + wide(place) + size * 1.6 <= most {
            place
        } else {
            ""
        };
        let tail = wide(place);
        let w = if one_line {
            name_w * 0.95 + tail + size * 1.6
        } else {
            name_w.max(tail) + size * 1.4
        };
        let w = within(w, size * 4.0, most);
        let h = if one_line { back_h } else { front_h };
        let y = if one_line { back_y } else { front_y };
        let x = within(x - w / 2.0, g.left() + 14.0 * u, g.right() - w - 14.0 * u);
        let tag = Tag {
            at: pos2(x, y + (1.0 - k) * h * 0.7),
            size: vec2(w, h),
        };
        put(
            ui,
            cx,
            tag,
            live,
            k.clamp(0.0, 1.0),
            &f.name,
            below,
            place,
            &f.path,
            Some(f.step),
        );
    }
    // The meadow.
    let more = story.files.len() - own;
    if more > 0 {
        let live = story.files.iter().skip(own).find(|f| f.active.is_some());
        let x = r.project(vec3(meadow.x, 0.9, -1.2)).x;
        let last = places
            .iter()
            .filter(|s| s.back)
            .map(|s| r.project(vec3(s.at.x, 0.9, -1.0)).x)
            .fold(0.0, f32::max);
        let (name, below, live) = match live {
            Some(f) => (
                f.name.clone(),
                came_to(f, f.active.and_then(|s| story.steps.get(s))),
                true,
            ),
            None => (
                format!("+{more} more"),
                Below::Word(folders(&story.files[own..])),
                false,
            ),
        };
        if all || live {
            let w = (text::width(p, &name, BOLD, size) + size * 1.4).max(match &below {
                Below::Word(s) => text::width(p, s, BOLD, size * 0.93) + size * 1.2,
                _ => size * 5.0,
            });
            let w = within(w, size * 5.0, most);
            let below = match below {
                Below::Word(s) => {
                    Below::Word(text::fit(p, &s, BOLD, size * 0.93, size * 0.93, w - size).0)
                }
                b => b,
            };
            let h = front_h;
            let tag = Tag {
                at: pos2(
                    (x - w / 2.0).max(last + most / 2.0 + 5.0),
                    back_y - (h - back_h),
                ),
                size: vec2(w, h),
            };
            let full = story.files[own..]
                .iter()
                .take(24)
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let step = story.files.iter().skip(own).map(|f| f.step).max();
            put(ui, cx, tag, live, 1.0, &name, below, "", &full, step);
        }
    }
    // The chest.
    if let Some((i, s)) = story
        .steps
        .iter()
        .enumerate()
        .rev()
        .find(|(_, s)| matches!(s.kind, Kind::Run | Kind::Tool))
        && (all || s.active)
    {
        let open = s.open() && story.mood == Mood::Working;
        let below = if open {
            Below::Word("running".to_owned())
        } else if story.needs.as_ref().and_then(|n| n.step) == Some(i) {
            Below::Word("waiting".to_owned())
        } else if s.failed() {
            Below::Bad(if s.result.is_empty() {
                "failed".into()
            } else {
                s.result.clone()
            })
        } else {
            Below::Good(if s.result.is_empty() {
                "done".into()
            } else {
                s.result.clone()
            })
        };
        let word = match &below {
            Below::Word(s) | Below::Good(s) | Below::Bad(s) => text::width(p, s, BOLD, size * 0.93),
            Below::Diff(..) => 0.0,
        };
        let w = within(
            text::width(p, &s.target, BOLD, size).max(word) + size * 1.5,
            size * 4.0,
            (r.scale() * 1.75).max(86.0),
        );
        let below = match below {
            Below::Bad(s) => {
                Below::Bad(text::fit(p, &s, BOLD, size * 0.93, size * 0.93, w - size).0)
            }
            Below::Good(s) => {
                Below::Good(text::fit(p, &s, BOLD, size * 0.93, size * 0.93, w - size).0)
            }
            b => b,
        };
        let right = g.right() - 16.0 * u;
        let k = cx.t01(s.on, 0.0, 0.3);
        let tag = Tag {
            at: pos2(
                (r.project(vec3(r.w - 0.95, 0.9, -1.0)).x - w / 2.0).min(right - w),
                front_y,
            ),
            size: vec2(w, front_h),
        };
        put(ui, cx, tag, open, k, &s.target, below, "", &s.full, Some(i));
    }
}

/// What happened to a file so far.
fn came_to(f: &story::File, step: Option<&Step>) -> Below {
    let open = step.is_some_and(Step::open);
    if f.add + f.del > 0 {
        Below::Diff(f.add, f.del)
    } else if f.edits > 0 {
        Below::Word(if open { "editing" } else { "edited" }.to_owned())
    } else {
        Below::Word(if open { "reading" } else { "read" }.to_owned())
    }
}

enum Below {
    Diff(u32, u32),
    Word(String),
    Good(String),
    Bad(String),
}

/// The second line of a tag: what came of it, and where it is. Colours: good, bad, quiet.
fn under(
    p: &Painter,
    size: f32,
    below: &Below,
    place: &str,
    [good, bad, quiet]: [Color32; 3],
) -> Arc<egui::Galley> {
    let mut parts: Vec<(String, Color32)> = Vec::new();
    match below {
        Below::Diff(add, del) => {
            if *add > 0 {
                parts.push((format!("+{add}"), good));
            }
            if *del > 0 {
                let gap = if *add > 0 { " " } else { "" };
                parts.push((format!("{gap}\u{2212}{del}"), bad));
            }
        }
        Below::Word(s) => parts.push((s.clone(), quiet)),
        Below::Good(s) => parts.push((s.clone(), good)),
        Below::Bad(s) => parts.push((s.clone(), bad)),
    }
    let place = format!("  {place}");
    let mut parts: Vec<Run> = parts
        .iter()
        .map(|(s, color)| Run {
            s,
            face: BOLD,
            color: *color,
        })
        .collect();
    if place.len() > 2 {
        parts.push(Run {
            s: &place,
            face: TEXT,
            color: quiet,
        });
    }
    runs(p, size, &parts)
}

/// The folders of `files`, the fullest first: "src/ui, tests".
fn folders(files: &[story::File]) -> String {
    let mut n: Vec<(&str, usize)> = Vec::new();
    for f in files {
        let d = if f.dir.is_empty() {
            "top folder"
        } else {
            f.dir.as_str()
        };
        match n.iter_mut().find(|(k, _)| *k == d) {
            Some((_, c)) => *c += 1,
            None => n.push((d, 1)),
        }
    }
    n.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    n.iter()
        .take(4)
        .map(|(d, _)| *d)
        .collect::<Vec<_>>()
        .join(", ")
}

/// A sign on a stick in the sand.
fn stake(p: &Painter, b: Rect, live: bool, a: f32, u: f32) {
    let c = b.center_bottom();
    let stick = Rect::from_min_max(
        pos2(c.x - 3.0 * u, c.y - 1.0),
        pos2(c.x + 3.0 * u, c.y + 11.0 * u),
    );
    put_plate(
        p,
        stick,
        u,
        &[
            (0.0, fade(rgb(0x00f4_fafd), a)),
            (1.0, fade(rgb(0x00a9_c6d4), a)),
        ],
    );
    draw::shadow(
        p,
        b,
        9.0 * u,
        3.0 * u,
        5.0 * u,
        fade(rgb(0x003c_2800), 0.42 * a),
    );
    let stops = if live {
        [
            (0.0, fade(rgb(0x0014_6f9f), a)),
            (0.5, fade(rgb(0x000e_6090), a)),
            (1.0, fade(rgb(0x000a_5488), a)),
        ]
    } else {
        [
            (0.0, fade(WHITE, a)),
            (0.45, fade(WHITE, a)),
            (1.0, fade(rgb(0x00e6_f3f9), a)),
        ]
    };
    put_plate(p, b, 9.0 * u, &stops);
    let mut ink = Ink::new(p.pixels_per_point());
    let line = if live {
        fade(WHITE, 0.55 * a)
    } else {
        fade(rgb(0x0014_506e), 0.28 * a)
    };
    ink.stroke(&Path::rounded(b.shrink(0.5), 9.0 * u), 1.0, line);
    ink.paint(p);
}

/// A tick or a cross on the starfish: its colour alone would not tell everyone.
fn star(p: &Painter, r: &Room, life: &Life, u: f32) {
    let Some((at, good)) = life.star else { return };
    let c = r.project(at);
    let s = (r.scale() * 0.085).clamp(5.0, 26.0);
    let mut ink = Ink::new(p.pixels_per_point());
    let marks: &[&[(f32, f32)]] = if good {
        &[&[(-0.9, 0.0), (-0.25, 0.7), (1.0, -0.7)]]
    } else {
        &[&[(-0.7, -0.7), (0.7, 0.7)], &[(0.7, -0.7), (-0.7, 0.7)]]
    };
    for (w, color) in [(5.2, rgb(0x0006_2a3a)), (2.8, WHITE)] {
        for m in marks {
            let pts: Vec<Pos2> = m.iter().map(|(x, y)| c + vec2(*x, *y) * s).collect();
            ink.stroke(&Path::poly(&pts, false), (w * u).max(w * 0.6), color);
        }
    }
    ink.paint(p);
}

/// Rings where the fin taps the glass. They run for three seconds, then one stays.
fn rings(p: &Painter, at: Pos2, u: f32, cx: &mut Cx) {
    let on = cx.story.needs.as_ref().map_or(99.0, |n| n.on);
    let mut ink = Ink::new(p.pixels_per_point());
    let mut ring = |k: f32| {
        if k > 0.0 && k < 1.0 {
            ink.stroke(
                &Path::circle(at, (12.0 + 74.0 * k) * u),
                (9.0 * (1.0 - k) + 0.8) * u,
                fade(PINK, 1.0 - k),
            );
        }
    };
    if on < 3.0 && !cx.still {
        let k = (on - 0.5).max(0.0) % 1.25;
        for i in 0..3 {
            #[allow(clippy::cast_precision_loss)]
            ring((k - 0.30 - i as f32 * 0.22) / 0.8);
        }
    } else {
        ring(0.12);
        ring(0.42);
        ring(0.70);
    }
    ink.paint(p);
}

/// A sunken panel in the cabinet.
fn panel(p: &Painter, r: Rect, rad: f32, color: Color32, t: &Theme) {
    let shade = blend(color, Color32::BLACK, if t.dark { 0.45 } else { 0.13 });
    let k = (6.0 / r.height()).min(0.2);
    put_plate(
        p,
        r,
        rad,
        &[
            (0.0, shade),
            (k * 0.5, blend(color, shade, 0.35)),
            (k, color),
            (1.0, color),
        ],
    );
    let mut ink = Ink::new(p.pixels_per_point());
    ink.stroke(&Path::rounded(r.shrink(0.5), rad), 1.0, fade(t.edge, 0.45));
    ink.paint(p);
}

/// What a step came to, in a few letters.
fn outcome(
    p: &Painter,
    s: &Step,
    asks: bool,
    size: f32,
    t: &Theme,
    now_ms: u64,
    live: bool,
) -> Arc<egui::Galley> {
    let word = |s: &str, f, c| text::galley(p, s, f, size, c);
    if asks {
        return word(
            "waiting",
            BOLD,
            if t.dark {
                rgb(0x00ff_7fbd)
            } else {
                rgb(0x00c1_0061)
            },
        );
    }
    if s.failed() {
        let r = if s.result.is_empty() {
            "failed"
        } else {
            &s.result
        };
        return word(&story::clip(r, 18), BOLD, t.bad);
    }
    if s.kind == Kind::Edit && s.add + s.del > 0 {
        return diff(p, size, s.add, s.del, t.good, t.bad);
    }
    if s.open() && live {
        return word("now", TEXT, t.soft);
    }
    match s.kind {
        Kind::Prompt | Kind::Think | Kind::Reply => word("", TEXT, t.soft),
        Kind::Spawn => word("started", TEXT, t.soft),
        Kind::Run if !s.result.is_empty() => word(&story::clip(&s.result, 18), BOLD, t.good),
        _ if !s.result.is_empty() => word(&story::clip(&s.result, 18), TEXT, t.soft),
        _ => {
            #[allow(clippy::cast_precision_loss)]
            let secs = s.took_ms(now_ms) as f32 / 1000.0;
            let w = if secs < 60.0 {
                format!("{secs:.1} s")
            } else {
                story::clock(s.took_ms(now_ms))
            };
            word(&w, TEXT, t.soft)
        }
    }
}

pub fn step_words(s: &Step, story: &Story) -> String {
    match s.kind {
        Kind::Prompt => "You asked".to_owned(),
        Kind::Spawn => s
            .spawned
            .and_then(|i| story.agents.get(i))
            .map_or_else(|| s.target.clone(), |a| helper_name(&a.name)),
        _ if s.target.is_empty() => s.verb.clone(),
        _ => story::one_line(&s.target),
    }
}

/// More about a step, for a row with room: the folder of a file, the job of a helper.
fn beside(s: &Step, story: &Story) -> String {
    match s.kind {
        Kind::Read | Kind::Edit => s
            .file
            .and_then(|f| story.files.get(f))
            .map_or(String::new(), |f| f.dir.clone()),
        Kind::Spawn => s
            .spawned
            .and_then(|i| story.agents.get(i))
            .map_or(String::new(), |a| a.task.clone()),
        Kind::Web if s.full.len() > s.target.len() => s.full.clone(),
        _ => String::new(),
    }
}

/// Every step in a list: the newest page of them.
#[allow(clippy::too_many_lines)]
fn board(tank: &mut Tank, ui: &mut Ui, p: &Painter, pl: &Plan, t: &Theme, r: Rect, cx: &mut Cx) {
    let story = cx.story;
    let u = pl.u;
    panel(p, r, 14.0 * u, t.panel, t);
    let size = pl.f(15.0);
    let row = size * 1.60;
    let pad = 14.0 * u;
    let head = size * 1.18;
    let y = r.top() + 7.0 * u + head * 0.75;
    let mut top = r.top() + 7.0 * u + head * 1.65;
    let all = &story.steps;
    if !story.prompt.is_empty() {
        let a = words(
            p,
            pos2(r.left() + pad + 3.0 * u, y),
            Align2::LEFT_CENTER,
            "You asked:",
            TEXT,
            head,
            t.soft,
        );
        words_fit(
            p,
            pos2(a.right() + head * 0.5, y),
            Align2::LEFT_CENTER,
            &story::one_line(&story.prompt),
            BOLD,
            head,
            head * 0.94,
            r.right() - pad - a.right() - head * 0.5 - if all.len() > 8 { size * 6.0 } else { 0.0 },
            t.ink,
        );
    } else {
        top = r.top() + 10.0 * u;
    }
    if all.is_empty() {
        let c = pos2(r.center().x, f32::midpoint(top, r.bottom()));
        words_fit(
            p,
            c - vec2(0.0, size * 0.9),
            Align2::CENTER_CENTER,
            "Nothing has happened yet",
            BOLD,
            size * 1.35,
            12.0,
            r.width() - pad * 2.0,
            t.ink,
        );
        words_fit(
            p,
            c + vec2(0.0, size * 0.8),
            Align2::CENTER_CENTER,
            "Every step will be listed here as it is taken",
            TEXT,
            size,
            11.0,
            r.width() - pad * 2.0,
            t.soft,
        );
        return;
    }
    let inner = Rect::from_min_max(
        pos2(r.left() + pad - 4.0 * u, top),
        r.max - vec2(pad - 4.0 * u, 6.0 * u),
    );
    let gap = 8.0 * u;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = ((inner.height() / row).floor() as usize).max(1);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let most = (((inner.width() + gap) / (size * 15.6 + gap)).floor() as usize).clamp(1, 8);
    // No empty columns while the list is short: its rows are wide and say more.
    let cols = all.len().div_ceil(rows).clamp(1, most);
    // The columns make room for a new one instead of jumping.
    #[allow(clippy::cast_precision_loss)]
    let n = tank.cols.to(cx, cols as f32, 0.09, 0.01).max(1.0);
    #[allow(clippy::cast_precision_loss)]
    let (row, col_w) = (
        (inner.height() / rows as f32).min(row * 1.12),
        (inner.width() - gap * (n - 1.0)) / n,
    );
    // Whole columns move on at a time, so a step keeps its place while the list grows. When
    // no more will come every place is used.
    let mut first = all.len().saturating_sub(rows * cols);
    if story.busy() {
        first = first.div_ceil(rows) * rows;
    }
    let asks = story.needs.as_ref().and_then(|n| n.step);
    let p = &p.with_clip_rect(r.intersect(p.clip_rect()));
    let mut ink = Ink::for_ui(ui);
    let mut hits = Vec::new();
    let mut texts: Vec<(Pos2, Align2, Arc<egui::Galley>, Color32)> = Vec::new();
    let tang = cx.choice("fish") == "tang";
    for (i, s) in all.iter().enumerate().skip(first) {
        let (c, rr) = ((i - first) / rows, (i - first) % rows);
        #[allow(clippy::cast_precision_loss)]
        let b = Rect::from_min_size(
            pos2(
                inner.left() + c as f32 * (col_w + gap),
                inner.top() + rr as f32 * row,
            ),
            vec2(col_w, row),
        );
        let k = cx.t01(s.on, 0.0, 0.4);
        let a = ease::out(k * 1.6);
        let b = b.translate(vec2(0.0, (1.0 - ease::back(k)) * -14.0 * u));
        let live = s.open() && story.busy();
        let wait = asks == Some(i);
        let label = format!(
            "{} {}",
            s.verb,
            if s.full.is_empty() {
                &s.target
            } else {
                &s.full
            }
        );
        let hit = kit::hit(
            ui,
            b,
            ("step", s.seq),
            story::clip(label.trim(), 160).as_str(),
        );
        if live || hit.hovered() {
            let r = b.shrink2(vec2(0.0, row * 0.03));
            let edge = if wait { PINK } else { t.live[1] };
            ink.fill(&Path::rounded(r, r.height() / 2.0), fade(t.live[0], a));
            if live {
                let w = (1.6 * u).max(1.2);
                ink.stroke(
                    &Path::rounded(r.shrink(w / 2.0), r.height() / 2.0),
                    w,
                    fade(edge, a),
                );
            }
        }
        if hit.clicked() {
            hits.push(i);
        }
        let y = b.center().y;
        let rad = size * 0.67;
        let mark = if wait {
            Mark::Asks
        } else if s.failed() {
            Mark::Failed
        } else {
            Mark::Plain
        };
        draw::orb(
            &mut ink,
            pos2(b.left() + rad + 2.5 * u, y),
            rad,
            s.kind,
            mark,
        );
        let mut x = b.left() + rad * 2.0 + 9.0 * u;
        if s.agent > 0 {
            let (body, edge) = draw::small_fish_colours(s.agent, tang);
            let edge = if t.dark { t.soft } else { edge };
            let w = size * 1.3;
            let tall = matches!(build_of(s.agent), Build::Angel | Build::Round);
            draw::small_fish(&mut ink, pos2(x + w / 2.0, y), w, body, edge, tall);
            x += w + 5.0 * u;
        }
        let g = outcome(p, s, wait, size * 0.94, t, story.now_ms, live);
        let w = g.size().x;
        texts.push((
            pos2(b.right() - 8.0 * u, y),
            Align2::RIGHT_CENTER,
            g,
            t.soft,
        ));
        let face = if live { BOLD } else { TEXT };
        let left = b.right() - 8.0 * u - w - if w > 0.0 { size * 0.6 } else { 0.0 } - x;
        if left > size {
            // The short words, or the long ones when they fit.
            let short = step_words(s, story);
            let long = matches!(s.kind, Kind::Run | Kind::Think | Kind::Reply | Kind::Tool)
                .then(|| story::one_line(&s.full))
                .filter(|l| text::width(p, l, face, size) <= left);
            let (w_, sz) = text::fit(p, &long.unwrap_or(short), face, size, size, left);
            let g = text::galley(p, &w_, face, sz, fade(t.ink, a));
            let after = g.size().x + size * 0.6;
            texts.push((pos2(x, y), Align2::LEFT_CENTER, g, t.ink));
            // Where it is, or what it is for, while there is room for all of it.
            let more = beside(s, story);
            if !more.is_empty() {
                let g = text::galley(p, &more, TEXT, size * 0.94, fade(t.soft, a));
                if after + g.size().x <= left {
                    texts.push((pos2(x + after, y), Align2::LEFT_CENTER, g, t.soft));
                }
            }
        }
    }
    ink.paint(p);
    for (at, side, g, c) in texts {
        lay(p, at, side, g, c);
    }
    if first > 0 {
        let s = format!("{first} earlier");
        let g = text::galley(p, &s, TEXT, size * 0.94, t.soft);
        lay(p, pos2(r.right() - pad, y), Align2::RIGHT_CENTER, g, t.soft);
    }
    for i in hits {
        cx.seek_step(i);
    }
}

/// What the picture means, in one quiet line.
fn key(p: &Painter, pl: &Plan, t: &Theme, r: Rect, story: &Story) {
    let size = pl.f(13.0);
    let y = r.center().y;
    let c = if t.wood { t.on_lid } else { t.on_lid_soft };
    let mut x = r.left();
    let mut ink = Ink::new(p.pixels_per_point());
    let mut put: Vec<(f32, Arc<egui::Galley>)> = Vec::new();
    let mut add = |x: &mut f32, dot: Option<Color32>, s: &str, gap: f32| -> bool {
        let g = text::galley(p, s, TEXT, size, c);
        let w = g.size().x + if dot.is_some() { size * 1.05 } else { 0.0 };
        if *x + w > r.right() {
            return false;
        }
        if let Some(d) = dot {
            let b = Rect::from_center_size(pos2(*x + size * 0.38, y), Vec2::splat(size * 0.72));
            ink.fill(&Path::rounded(b, size * 0.2), d);
            if t.wood || t.dark {
                ink.stroke(&Path::rounded(b, size * 0.2), 0.8, fade(WHITE, 0.6));
            }
            *x += size * 1.05;
        }
        put.push((*x, g));
        *x += w - if dot.is_some() { size * 1.05 } else { 0.0 } + gap;
        true
    };
    let g = size * 0.9;
    let main = story::clip(story.main_name(), 14);
    let shapes = [
        format!("Big fish: {main}"),
        "Small fish: helpers".to_owned(),
        "Coral: a file, grows with added lines".to_owned(),
        "Chest: commands".to_owned(),
        "Lily pads: search results".to_owned(),
        "Starfish: last test run".to_owned(),
    ];
    // The colours need less room, so they come first.
    let colours = [
        (Kind::Prompt, "you"),
        (Kind::Read, "read"),
        (Kind::Search, "search, web"),
        (Kind::Spawn, "helper"),
        (Kind::Edit, "edit"),
        (Kind::Run, "run"),
        (Kind::Tool, "other tool"),
        (Kind::Think, "think"),
        (Kind::Reply, "finished"),
    ];
    // Rare colours are explained once they are there.
    let seen = |k: Kind| {
        !matches!(k, Kind::Tool | Kind::Reply)
            || story.steps.iter().chain(&story.ahead).any(|s| s.kind == k)
    };
    for (k, s) in colours.into_iter().filter(|c| seen(c.0)) {
        if !add(&mut x, Some(draw::sand(k)), s, g) {
            break;
        }
    }
    add(&mut x, Some(rgb(0x00e0_232f)), "failed", size * 1.8);
    for s in &shapes {
        if !add(&mut x, None, s, size * 1.35) {
            break;
        }
    }
    ink.paint(p);
    for (x, g) in put {
        lay(p, pos2(x, y), Align2::LEFT_CENTER, g, c);
    }
}
