//! The still timber: boards, posts, roof tiles, the sun and the moon, written as SVG and drawn
//! once.

use std::fmt::Write as _;

use egui::Rect;

/// A repeatable source of small differences.
struct Grain(u64);
impl Grain {
    fn next(&mut self) -> f32 {
        self.0 = self.0 * 16_807 % 2_147_483_647;
        self.0 as f32 / 2_147_483_647.0
    }
}

pub struct Svg {
    w: f32,
    h: f32,
    defs: String,
    body: String,
    n: usize,
}

/// How a plank is cut.
#[derive(Clone, Copy)]
pub struct Cut {
    pub r: f32,
    pub upright: bool,
    pub knot: bool,
    /// How strong the grain is.
    pub grain: f32,
}
impl Default for Cut {
    fn default() -> Cut {
        Cut {
            r: 5.0,
            upright: false,
            knot: true,
            grain: 1.0,
        }
    }
}

impl Svg {
    pub fn new(w: f32, h: f32) -> Svg {
        Svg {
            w,
            h,
            defs: String::new(),
            body: String::new(),
            n: 0,
        }
    }
    pub fn text(self) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {:.1} {:.1}" preserveAspectRatio="none"><defs>
<radialGradient id="nail" cx=".35" cy=".35"><stop offset="0" stop-color="#d8cfbf"/><stop offset="1" stop-color="#544c42"/></radialGradient>
<linearGradient id="dim" x2="0" y2="1"><stop offset="0" stop-opacity=".42"/><stop offset="1" stop-opacity="0"/></linearGradient>
<linearGradient id="roundish"><stop offset="0" stop-color="#ffe1aa" stop-opacity=".25"/><stop offset=".35" stop-color="#ffe1aa" stop-opacity="0"/><stop offset=".36" stop-opacity="0"/><stop offset="1" stop-opacity=".4"/></linearGradient>
<filter id="blur" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="6"/></filter>{}</defs>{}</svg>"##,
            self.w, self.h, self.defs, self.body
        )
    }
    pub fn add(&mut self, s: &str) -> &mut Svg {
        self.body.push_str(s);
        self
    }
    /// A soft shadow under something `r` big.
    pub fn shadow(&mut self, r: Rect, radius: f32, down: f32, a: f32) -> &mut Svg {
        let _ = write!(
            self.body,
            r##"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="{radius:.1}" fill="#0f0800" fill-opacity="{a}" filter="url(#blur)"/>"##,
            r.left(),
            r.top() + down,
            r.width(),
            r.height()
        );
        self
    }
    /// A plank with long, uneven grain, a knot or two, and light from above.
    pub fn plank(&mut self, r: Rect, colour: &str, seed: u64, c: Cut) -> &mut Svg {
        self.n += 1;
        let id = self.n;
        let (x, y, w, h) = (r.left(), r.top(), r.width(), r.height());
        let _ = write!(
            self.defs,
            r##"<clipPath id="c{id}"><rect x="{x:.1}" y="{y:.1}" width="{w:.1}" height="{h:.1}" rx="{:.1}"/></clipPath>"##,
            c.r
        );
        let _ = write!(
            self.body,
            r##"<g clip-path="url(#c{id})"><rect x="{x:.1}" y="{y:.1}" width="{w:.1}" height="{h:.1}" fill="{colour}"/>"##
        );
        let (l, t) = if c.upright { (h, w) } else { (w, h) };
        let turn = if c.upright {
            format!("translate({:.1} {y:.1}) rotate(90)", x + w)
        } else {
            format!("translate({x:.1} {y:.1})")
        };
        let _ = write!(self.body, r##"<g transform="{turn}" fill="none">"##);
        let mut g = Grain(seed * 7919 + 11);
        let knot = (
            g.next() * l,
            t * (0.3 + g.next() * 0.4),
            6.0 + g.next() * 7.0,
        );
        for i in 0..(t / 2.3) as usize {
            let y0 = g.next() * t;
            let mut d = String::new();
            let step = 18.0;
            for k in 0..=(l / step).ceil() as usize {
                let p = k as f32 * step;
                let e = (p - knot.0) / (knot.2 * 3.2);
                let side = if y0 < knot.1 { -1.0 } else { 1.0 };
                let b = if c.knot {
                    (-e * e).exp()
                        * knot.2
                        * side
                        * (1.0 - (y0 - knot.1).abs() / (t * 0.8)).max(0.0)
                } else {
                    0.0
                };
                let q = y0 + (p * 0.011 + i as f32).sin() * 1.6 + b;
                let _ = write!(d, "{}{p:.0} {q:.1}", if k == 0 { 'M' } else { 'L' });
            }
            let (ink, a) = if g.next() < 0.6 {
                ("#140800", 0.05 + g.next() * 0.13)
            } else {
                ("#ffe1b4", 0.03 + g.next() * 0.07)
            };
            let _ = write!(
                self.body,
                r##"<path d="{d}" stroke="{ink}" stroke-opacity="{:.3}" stroke-width="{:.1}"/>"##,
                a * c.grain,
                0.6 + g.next() * 1.3
            );
        }
        if c.knot {
            let _ = write!(
                self.body,
                r##"<ellipse cx="{:.1}" cy="{:.1}" rx="{:.1}" ry="{:.1}" fill="#1e0c02" fill-opacity=".33"/>"##,
                knot.0,
                knot.1,
                knot.2 * 0.7,
                knot.2 * 0.36
            );
        }
        let _ = write!(
            self.body,
            r##"</g><rect x="{x:.1}" y="{:.1}" width="{w:.1}" height="2.4" fill="#ffe6b9" fill-opacity=".34"/><rect x="{x:.1}" y="{:.1}" width="{w:.1}" height="2.4" fill="#000" fill-opacity=".36"/></g>"##,
            y - 0.2,
            y + h - 2.2
        );
        self
    }
    pub fn nail(&mut self, x: f32, y: f32, r: f32) -> &mut Svg {
        let _ = write!(
            self.body,
            r##"<circle cx="{:.1}" cy="{:.1}" r="{r}" fill-opacity=".35"/><circle cx="{x:.1}" cy="{y:.1}" r="{r}" fill="url(#nail)"/>"##,
            x + 0.6,
            y + 1.4
        );
        self
    }
    /// Rows of tiles inside a trapezium: the eaves from `x0` to `x1` at `y1`, the ridge `inset`
    /// shorter at each end at `y0`.
    pub fn tiles(
        &mut self,
        (x0, x1): (f32, f32),
        (y0, y1): (f32, f32),
        inset: f32,
        tile: (f32, f32),
        snow: bool,
    ) -> &mut Svg {
        const RED: [&str; 4] = ["#c4502f", "#b94728", "#cf5d37", "#ad4022"];
        self.n += 1;
        let id = self.n;
        let shape = format!(
            "M{:.1} {y0:.1}H{:.1}L{x1:.1} {y1:.1}H{x0:.1}Z",
            x0 + inset,
            x1 - inset
        );
        let _ = write!(
            self.defs,
            r##"<clipPath id="c{id}"><path d="{shape}"/></clipPath>"##
        );
        let _ = write!(
            self.body,
            r##"<path d="{shape}" transform="translate(0 6)" fill="#0f0800" fill-opacity=".4" filter="url(#blur)"/><g clip-path="url(#c{id})"><path d="{shape}" fill="#8b3218"/>"##
        );
        let mut g = Grain(5);
        let (tw, th) = tile;
        let rows = ((y1 - y0) / th).ceil() as usize;
        for j in 0..rows {
            let y = y0 - th * 0.28 + j as f32 * th;
            for i in 0..((x1 - x0) / tw) as usize + 3 {
                let x = x0 - tw + i as f32 * tw + if j % 2 == 1 { tw / 2.0 } else { 0.0 };
                let c = RED[(g.next() * 4.0) as usize % 4];
                let _ = write!(
                    self.body,
                    r##"<path d="M{x:.1} {y:.1}h{:.1}v{:.1}q0 {q:.1} -{q:.1} {q:.1}h-{:.1}q-{q:.1} 0 -{q:.1} -{q:.1}z" fill="{c}" stroke="#3c0c00" stroke-opacity=".45" stroke-width="1.2"/><rect x="{:.1}" y="{:.1}" width="2.5" height="{:.1}" fill="#ffdcb4" fill-opacity=".16"/>"##,
                    tw * 0.95,
                    th,
                    tw * 0.95 - th,
                    x + 3.0,
                    y + th * 0.42,
                    th * 0.5,
                    q = th * 0.5
                );
            }
            let _ = write!(
                self.body,
                r##"<rect x="{x0:.1}" y="{y:.1}" width="{:.1}" height="{:.1}" fill="#280800" fill-opacity=".2"/>"##,
                x1 - x0,
                th * 0.32
            );
        }
        if snow {
            let mut d = format!("M{x0:.1} {:.1}V{:.1}", y0 - 4.0, y0 + (y1 - y0) * 0.45);
            let mut x = x0;
            while x < x1 {
                let dip = (y1 - y0) * (0.12 + 0.2 * g.next());
                let _ = write!(d, "q12 {dip:.1} 24 0");
                x += 24.0;
            }
            let _ = write!(
                self.body,
                r##"<path d="{d}V{:.1}Z" fill="#f4f8fa"/>"##,
                y0 - 4.0
            );
        }
        self.add("</g>")
    }
}

/// Where the parts of the notice board are, in the picture's own units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Board {
    pub size: egui::Vec2,
    /// The board itself, the plank with the big words, and where the ground is.
    pub board: Rect,
    pub head: Rect,
    pub ground: f32,
    /// With a roof on top and posts below.
    pub roof: bool,
    pub snow: bool,
}

fn at(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h))
}

pub fn board(b: &Board) -> String {
    let mut s = Svg::new(b.size.x, b.size.y);
    let r = b.board;
    let flat = |r| Cut {
        r,
        knot: false,
        ..Cut::default()
    };
    if b.roof {
        for x in [r.left() + 28.0, r.right() - 56.0] {
            let post = at(x, r.top(), 28.0, b.ground - r.top() + 8.0);
            s.shadow(post, 2.0, 4.0, 0.3).plank(
                post,
                "#7a4f2e",
                x as u64,
                Cut {
                    r: 2.0,
                    upright: true,
                    ..Cut::default()
                },
            );
            let _ = write!(
                s.body,
                r##"<rect x="{:.1}" y="{:.1}" width="28" height="{:.1}" fill="url(#roundish)"/>"##,
                post.left(),
                post.top(),
                post.height()
            );
        }
    }
    s.shadow(r, 9.0, 8.0, 0.42);
    let _ = write!(
        s.body,
        r##"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="9" fill="#4b2e19"/>"##,
        r.left(),
        r.top(),
        r.width(),
        r.height()
    );
    // The planks behind the sheet, then the frame.
    let side = b.head.width() < r.width() - 1.0;
    let inner = if side {
        Rect::from_min_max(egui::pos2(b.head.right(), r.top()), r.max)
    } else {
        Rect::from_min_max(egui::pos2(r.left(), b.head.bottom()), r.max)
    };
    let n = (inner.height() / 90.0).ceil().max(1.0) as usize;
    let each = inner.height() / n as f32;
    for i in 0..n {
        s.plank(
            at(
                inner.left() + 5.0,
                inner.top() + i as f32 * each,
                inner.width() - 10.0,
                each - 2.0,
            ),
            if i % 2 == 1 { "#8a5c37" } else { "#825532" },
            20 + i as u64,
            Cut {
                r: 2.0,
                ..Cut::default()
            },
        );
    }
    s.plank(
        b.head,
        "#54331c",
        9,
        Cut {
            r: 7.0,
            knot: false,
            grain: 0.7,
            ..Cut::default()
        },
    );
    let edge = Cut {
        r: 3.0,
        upright: true,
        knot: false,
        grain: 1.0,
    };
    s.plank(
        at(inner.left(), r.bottom() - 18.0, inner.width(), 20.0),
        "#6b4326",
        12,
        flat(4.0),
    );
    s.plank(
        at(inner.left(), inner.top(), 14.0, inner.height() - 10.0),
        "#6b4326",
        13,
        edge,
    );
    s.plank(
        at(
            inner.right() - 14.0,
            inner.top(),
            14.0,
            inner.height() - 10.0,
        ),
        "#6b4326",
        14,
        edge,
    );
    if side {
        s.plank(
            at(inner.left(), inner.top(), inner.width(), 12.0),
            "#6b4326",
            15,
            flat(4.0),
        );
    }
    for (x, y) in [
        (b.head.left() + 11.0, b.head.top() + 13.0),
        (b.head.right() - 11.0, b.head.top() + 13.0),
        (b.head.left() + 11.0, b.head.bottom() - 12.0),
        (b.head.right() - 11.0, b.head.bottom() - 12.0),
        (inner.left() + 11.0, r.bottom() - 7.0),
        (inner.right() - 11.0, r.bottom() - 7.0),
    ] {
        s.nail(x, y, 3.5);
    }
    if b.roof {
        let _ = write!(
            s.body,
            r##"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="26" fill="url(#dim)"/>"##,
            r.left(),
            r.top(),
            r.width()
        );
        let ridge = 13.0;
        let rows = (((r.top() - ridge) / 15.5).round().max(2.0), 1.0).0;
        s.tiles(
            (r.left() - 14.0, r.right() + 14.0),
            (ridge, r.top()),
            66.0_f32.min(r.width() * 0.12),
            (20.0, (r.top() - ridge) / rows),
            b.snow,
        );
        let ridge_board = at(
            r.left() + 66.0_f32.min(r.width() * 0.12) - 22.0,
            5.0,
            r.width() - 2.0 * (66.0_f32.min(r.width() * 0.12) - 22.0),
            13.0,
        );
        s.plank(
            ridge_board,
            if b.snow { "#eef3f6" } else { "#7a4f2e" },
            31,
            flat(6.0),
        );
        s.plank(
            at(r.left() - 19.0, r.top() - 4.0, r.width() + 38.0, 10.0),
            "#7a4f2e",
            32,
            flat(5.0),
        );
    }
    s.text()
}

/// The quay: a deck of planks as high as the lines written on it.
pub fn quay(w: f32, h: f32, top: f32, row: f32, column: f32, snow: bool) -> String {
    let mut s = Svg::new(w, h);
    let _ = write!(
        s.body,
        r##"<rect y="6" width="{w:.1}" height="{h:.1}" fill="#3b2412"/>"##
    );
    let dark = ["#543520", "#4e301c", "#583823"];
    let n = ((h - top) / row).ceil() as usize + 1;
    for i in 0..n {
        let mut x = -4.0;
        let mut j = 0;
        // Boards end where the columns do, a different one in each row.
        while x < w {
            let cols = [2.0, 1.0, 3.0, 1.0, 2.0, 3.0][(i * 2 + j) % 6];
            let end =
                ((x / column).floor() + cols) * column + 12.0 + if j == 0 { column } else { 0.0 };
            s.plank(
                at(x, top + i as f32 * row, end - x - 2.0, row - 0.8),
                dark[(i + j) % 3],
                (50 + i * 5 + j) as u64,
                Cut {
                    r: 1.5,
                    knot: false,
                    grain: 0.6,
                    ..Cut::default()
                },
            );
            x = end;
            j += 1;
        }
    }
    let _ = write!(
        s.body,
        r##"<rect y="{:.1}" width="{w:.1}" height="20" fill="url(#dim)"/>"##,
        top - 1.0
    );
    s.plank(
        at(-6.0, 0.0, w + 12.0, top),
        if snow { "#e4eaee" } else { "#a87848" },
        40,
        Cut {
            r: 2.0,
            knot: false,
            ..Cut::default()
        },
    );
    s.text()
}

/// A small sign that hangs from two ropes.
pub fn hanging(w: f32, h: f32, rope: f32) -> String {
    let mut s = Svg::new(w, h);
    for x in [48.0, w - 48.0] {
        let _ = write!(
            s.body,
            r##"<path d="M{x:.1} 0V{:.1}" stroke="#5b4a35" stroke-width="2.5"/>"##,
            rope + 6.0
        );
    }
    let r = at(18.0, rope, w - 36.0, h - rope - 26.0);
    s.shadow(r, 9.0, 4.0, 0.35).plank(
        r,
        "#643f25",
        4,
        Cut {
            r: 9.0,
            knot: false,
            ..Cut::default()
        },
    );
    s.nail(48.0, rope + 7.0, 3.0)
        .nail(w - 48.0, rope + 7.0, 3.0);
    s.text()
}

/// The small form: a wide board with a strip of roof.
pub fn small(w: f32, h: f32, window: Option<Rect>, roof: f32, snow: bool) -> String {
    let mut s = Svg::new(w, h);
    let r = Rect::from_min_max(egui::pos2(7.0, roof * 0.6), egui::pos2(w - 7.0, h - 7.0));
    s.shadow(r.shrink(1.0), 8.0, 2.0, 0.4);
    s.plank(
        r,
        "#59361e",
        71,
        Cut {
            r: 9.0,
            knot: false,
            grain: 0.6,
            ..Cut::default()
        },
    );
    if roof > 0.0 {
        s.tiles(
            (3.0, w - 3.0),
            (2.0, roof),
            11.0,
            (13.5, (roof - 2.0) / 2.0),
            snow,
        );
        let _ = write!(
            s.body,
            r##"<rect x="8" y="{roof:.1}" width="{:.1}" height="3" fill-opacity=".28"/>"##,
            w - 16.0
        );
    }
    if let Some(v) = window {
        let v = v.expand(2.5);
        let _ = write!(
            s.body,
            r##"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="7" fill="#2f1a0a"/>"##,
            v.left(),
            v.top(),
            v.width(),
            v.height()
        );
    }
    let (l, t) = (
        window
            .filter(|v| v.right() < w * 0.7)
            .map_or(16.0, |v| v.right() + 6.0),
        roof + 7.0,
    );
    for (x, y) in [(l, t), (w - 14.0, t), (w - 14.0, h - 14.5), (l, h - 14.5)] {
        s.nail(x, y, 2.1);
    }
    s.text()
}

/// The sun and, turned over, the moon: 72 units wide.
pub const SUN: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-36 -36 72 72"><g fill="#d98a17"><path d="M-6-21L0-34L6-21z"/><path transform="rotate(30)" d="M-6-21L0-34L6-21z"/><path transform="rotate(60)" d="M-6-21L0-34L6-21z"/><path transform="rotate(90)" d="M-6-21L0-34L6-21z"/><path transform="rotate(120)" d="M-6-21L0-34L6-21z"/><path transform="rotate(150)" d="M-6-21L0-34L6-21z"/><path transform="rotate(180)" d="M-6-21L0-34L6-21z"/><path transform="rotate(210)" d="M-6-21L0-34L6-21z"/><path transform="rotate(240)" d="M-6-21L0-34L6-21z"/><path transform="rotate(270)" d="M-6-21L0-34L6-21z"/><path transform="rotate(300)" d="M-6-21L0-34L6-21z"/><path transform="rotate(330)" d="M-6-21L0-34L6-21z"/></g><circle r="22.5" cy="1.5" fill="#a86208"/><circle r="22" fill="#f6b62d"/><path d="M-19-6A20 20 0 0 1 12-16" fill="none" stroke="#ffe59a" stroke-width="4" stroke-linecap="round"/><circle r="13.5" fill="none" stroke="#dc9216" stroke-width="2"/></svg>"##;
pub const MOON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-36 -36 72 72"><circle r="24" cy="1.5" fill="#7d7a6a"/><circle r="23.5" fill="#f4eccf"/><circle cx="-7" cy="-5" r="5" fill="#dbd1ae"/><circle cx="8" cy="4" r="6.5" fill="#dbd1ae"/><circle cx="-4" cy="11" r="3.5" fill="#dbd1ae"/><path d="M-19-8A20 20 0 0 1 10-18" fill="none" stroke="#fff" stroke-width="3.5" stroke-linecap="round"/></svg>"##;

/// A person in a coat of this colour: 14 by 18 units.
pub fn peg(coat: u32) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 14 18"><path d="M2 17.5C2 11 4 8 7 8s5 3 5 9.5z" fill="#{coat:06x}"/><circle cx="7" cy="5.5" r="3.7" fill="#f3cfa2"/><path d="M2.6 4.6C3 1.5 5 .5 7 .5s4 1 4.400 4.100z" fill="#{coat:06x}"/></svg>"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::art::draw;

    #[test]
    fn every_picture_reads() {
        let b = Board {
            size: egui::vec2(588.0, 750.0),
            board: at(20.0, 84.0, 548.0, 602.0),
            head: at(20.0, 84.0, 548.0, 142.0),
            ground: 742.0,
            roof: true,
            snow: true,
        };
        assert!(draw(&board(&b), [294, 375]).is_some());
        assert!(draw(&quay(1440.0, 158.0, 13.0, 23.4, 354.0, false), [720, 79]).is_some());
        assert!(draw(&hanging(190.0, 100.0, 28.0), [95, 50]).is_some());
        assert!(
            draw(
                &small(
                    460.0,
                    150.0,
                    Some(at(14.0, 22.0, 192.0, 114.0)),
                    18.0,
                    false
                ),
                [460, 150]
            )
            .is_some()
        );
        for s in [SUN.to_owned(), MOON.to_owned(), peg(0xf0_a91e)] {
            assert!(draw(&s, [32, 32]).is_some());
        }
    }
}
