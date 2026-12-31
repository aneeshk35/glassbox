//! The still parts as SVG: the hall, the metal, the clock, the trains.
//!
//! All sizes are in points from the part's own corner.

use std::fmt::Write as _;

use egui::{Pos2, Rect};

use super::layout::Layout;
use super::palette::{CREW, Metal};
use crate::kit::hash01;

/// The same scatter every time.
struct Rnd(u32);

impl Rnd {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(1);
        hash01(self.0)
    }
}

macro_rules! put {
    ($s:expr, $($a:tt)*) => { let _ = write!($s, $($a)*); };
}

fn open(w: f32, h: f32) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" preserveAspectRatio="none">"#
    )
}

fn rect(s: &mut String, x: f32, y: f32, w: f32, h: f32, fill: &str) {
    put!(
        s,
        r#"<rect x="{x:.2}" y="{y:.2}" width="{w:.2}" height="{h:.2}" fill="{fill}"/>"#
    );
}

fn rrect(s: &mut String, r: Rect, radius: f32, rest: &str) {
    put!(
        s,
        r#"<rect x="{:.2}" y="{:.2}" width="{:.2}" height="{:.2}" rx="{radius:.2}" {rest}/>"#,
        r.left(),
        r.top(),
        r.width(),
        r.height()
    );
}

/// A gradient down from `y` for `h`.
fn down(s: &mut String, id: &str, y: f32, h: f32, stops: &[(f32, &str, f32)]) {
    put!(
        s,
        r#"<linearGradient id="{id}" gradientUnits="userSpaceOnUse" x1="0" y1="{y:.2}" x2="0" y2="{:.2}">"#,
        y + h
    );
    for (o, c, a) in stops {
        put!(
            s,
            r#"<stop offset="{o}" stop-color="{c}" stop-opacity="{a}"/>"#
        );
    }
    s.push_str("</linearGradient>");
}

fn hex(c: u32) -> String {
    format!("#{c:06x}")
}

fn metal(s: &mut String, id: &str, y: f32, h: f32, m: Metal) {
    let c = m.stops().map(hex);
    down(
        s,
        id,
        y,
        h,
        &[
            (0.0, &c[0], 1.0),
            (0.06, &c[1], 1.0),
            (0.45, &c[2], 1.0),
            (0.8, &c[3], 1.0),
            (1.0, &c[4], 1.0),
        ],
    );
}

/// The window behind the clock: its centre line, the height where the arch begins, its radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arch {
    pub x: f32,
    pub y: f32,
    pub r: f32,
}

pub fn arch(l: &Layout) -> Arch {
    Arch {
        x: l.clock.x,
        y: l.clock.y + l.clock_r * 0.76,
        r: l.clock_r * 1.79,
    }
}

/// The box of the sky seen through it.
pub fn sky_rect(l: &Layout) -> Rect {
    let a = arch(l);
    Rect::from_min_max(
        egui::pos2(a.x - a.r, a.y - a.r),
        egui::pos2(a.x + a.r, l.track.max(a.y + 10.0)),
    )
}

pub fn sky(l: &Layout, night: bool) -> String {
    let r = sky_rect(l);
    let u = arch(l).r / 226.0;
    let (w, h) = (r.width() / u, r.height() / u);
    let mut n = Rnd(if night { 900 } else { 100 });
    let mut s = open(w, h);
    s.push_str("<defs>");
    if night {
        down(
            &mut s,
            "s",
            0.0,
            310.0,
            &[
                (0.0, "#0d1a3a", 1.0),
                (0.5, "#28406e", 1.0),
                (0.8, "#8a6678", 1.0),
                (1.0, "#c98468", 1.0),
            ],
        );
    } else {
        down(
            &mut s,
            "s",
            0.0,
            310.0,
            &[
                (0.0, "#33598a", 1.0),
                (0.35, "#b88a92", 1.0),
                (0.62, "#f3a06a", 1.0),
                (0.85, "#ffd08a", 1.0),
            ],
        );
    }
    s.push_str("</defs>");
    rect(&mut s, 0.0, 0.0, w, h, "url(#s)");
    if night {
        for _ in 0..52 {
            let (x, y, a) = (n.next() * w, n.next() * 160.0, 0.25 + n.next() * 0.4);
            put!(
                s,
                r##"<rect x="{x:.1}" y="{y:.1}" width="1.5" height="1.5" fill="#fff" fill-opacity="{a:.2}"/>"##
            );
        }
    } else {
        for (x, y, w, h) in [
            (10.0, 152.0, 120.0, 7.0),
            (50.0, 164.0, 150.0, 5.0),
            (340.0, 130.0, 120.0, 8.0),
            (310.0, 144.0, 90.0, 5.0),
            (380.0, 188.0, 90.0, 6.0),
        ] {
            put!(
                s,
                r##"<ellipse cx="{}" cy="{y}" rx="{}" ry="{}" fill="#ffd9a0" fill-opacity=".33"/>"##,
                x + w / 2.0,
                w / 2.0,
                h / 2.0
            );
        }
    }
    let (far, near) = if night {
        ("#2b2c4c", "#141a33")
    } else {
        ("#a45a55", "#5c3440")
    };
    let floor = h;
    for (layer, (col, y, v, w0, w1)) in [
        (far, 176.0, 60.0, 26.0, 26.0),
        (near, 208.0, 54.0, 34.0, 34.0),
    ]
    .into_iter()
    .enumerate()
    {
        let mut x = -6.0;
        while x < w {
            let (bw, top) = (w0 + n.next() * w1, y + n.next() * v);
            rect(&mut s, x, top, bw, (floor - top).max(1.0), col);
            if n.next() > 0.6 {
                put!(
                    s,
                    r#"<path d="M{x:.1} {top:.1}l{:.1} -12l{:.1} 12zM{:.1} {top:.1}v-16h4v16z" fill="{col}"/>"#,
                    bw / 2.0,
                    bw / 2.0,
                    x + bw / 2.0 - 2.0
                );
            }
            if layer == 1 || night {
                let mut d = String::new();
                let mut a = x + 6.0;
                while a < x + bw - 6.0 {
                    let mut b = top + 7.0;
                    while b < (276.0_f32).min(floor) {
                        if n.next() < if night { 0.42 } else { 0.13 } {
                            put!(d, "M{a:.1} {b:.1}h3.5v5h-3.5z");
                        }
                        b += 10.0;
                    }
                    a += 8.0;
                }
                if !d.is_empty() {
                    put!(
                        s,
                        r#"<path d="{d}" fill="{}"/>"#,
                        if night { "#ffc777" } else { "#ffb86b" }
                    );
                }
            }
            x += bw + 1.0;
        }
    }
    s.push_str("</svg>");
    s
}

/// Centres of the station's name plates on the trackside wall.
pub fn plates(l: &Layout) -> Vec<Rect> {
    let u = track_unit(l);
    let n = ((l.w / u / 720.0).round() as usize).max(1);
    (0..n)
        .map(|i| {
            let x = l.w * (i as f32 + 0.5) / n as f32;
            Rect::from_center_size(
                egui::pos2(x, l.track + 40.0 * u),
                egui::vec2(228.0, 38.0) * u,
            )
        })
        .collect()
}

/// Size of the trackside's own unit (it is 124 of them high).
pub fn track_unit(l: &Layout) -> f32 {
    ((l.h - l.track) / 124.0).max(0.1)
}

/// Everything behind the board: wall, window, poster case, trackside, platform.
pub fn hall(l: &Layout, grand: bool, track: bool, m: Metal) -> String {
    let (w, h, k) = (l.w, l.h, l.k);
    let mut n = Rnd(77);
    let mut s = open(w, h);
    let a = arch(l);
    s.push_str("<defs>");
    if grand {
        put!(
            s,
            r##"<linearGradient id="wall" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="{w}" y2="{}"><stop offset="0" stop-color="#dcbb93"/><stop offset=".5" stop-color="#b9977a"/><stop offset="1" stop-color="#8f735f"/></linearGradient>"##,
            l.track
        );
        let hole = arch_path(&a, a.r - 9.0 * k, l.track + 4.0, 3.0 * k, 4.0 * k);
        put!(
            s,
            r##"<mask id="hole" maskUnits="userSpaceOnUse" x="0" y="0" width="{w}" height="{h}"><rect width="{w}" height="{h}" fill="#fff"/><path d="{hole}" fill="#000"/></mask>"##
        );
        put!(
            s,
            r#"<clipPath id="in"><path d="{}"/></clipPath>"#,
            arch_path(&a, a.r - 6.0 * k, l.track + 4.0, 0.0, 0.0)
        );
    } else {
        put!(
            s,
            r##"<radialGradient id="wall" gradientUnits="userSpaceOnUse" cx="{}" cy="{}" r="{}"><stop offset="0" stop-color="#8a7665"/><stop offset=".6" stop-color="#6a594c"/><stop offset="1" stop-color="#463a32"/></radialGradient>"##,
            w * 0.45,
            h * 0.2,
            w.max(h) * 0.85
        );
    }
    down(
        &mut s,
        "corn",
        0.0,
        20.0 * k,
        &[
            (0.0, "#e6c9a2", 1.0),
            (0.5, "#c5a37e", 1.0),
            (1.0, "#7f6350", 1.0),
        ],
    );
    down(
        &mut s,
        "under",
        l.beam.bottom(),
        54.0 * k,
        &[(0.0, "#120a06", 0.8), (1.0, "#120a06", 0.0)],
    );
    put!(
        s,
        r#"<filter id="blur" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="{:.2}"/></filter>"#,
        9.0 * k
    );
    s.push_str("</defs>");

    if grand {
        s.push_str(r#"<g mask="url(#hole)">"#);
        rect(&mut s, 0.0, 0.0, w, h, "url(#wall)");
        // Blocks of stone.
        let (bw, bh) = (96.0 * k, 43.0 * k);
        let (mut lit, mut dim, mut dark, mut light) =
            (String::new(), String::new(), String::new(), String::new());
        let mut y = 0.0;
        let mut row = 0;
        while y < l.track {
            let mut x = if row % 2 == 1 { -bw / 2.0 } else { 0.0 };
            while x < w {
                let v = n.next();
                let to = if n.next() > 0.5 { &mut lit } else { &mut dim };
                if v > 0.35 {
                    put!(to, "M{x:.1} {y:.1}h{bw:.1}v{bh:.1}h-{bw:.1}z");
                }
                let t = 1.5 * k.max(0.6);
                put!(
                    dark,
                    "M{x:.1} {y:.1}h{bw:.1}v{t:.1}h-{:.1}v{:.1}h-{t:.1}z",
                    bw - t,
                    bh - t
                );
                put!(
                    light,
                    "M{:.1} {:.1}h{:.1}v{:.1}h-{:.1}z",
                    x + t,
                    y + t,
                    bw - t,
                    t * 0.8,
                    bw - t
                );
                x += bw;
            }
            y += bh;
            row += 1;
        }
        put!(
            s,
            r##"<path d="{lit}" fill="#ffebcd" fill-opacity=".07"/><path d="{dim}" fill="#462819" fill-opacity=".07"/><path d="{dark}" fill="#4a3022" fill-opacity=".2"/><path d="{light}" fill="#ffeed2" fill-opacity=".17"/>"##
        );
        specks(&mut s, &mut n, w, l.track, k);
        // The stones of the arch.
        for i in 0..17 {
            let (p, q) = (
                std::f32::consts::PI * (1.0 + i as f32 / 17.0),
                std::f32::consts::PI * (1.0 + (i + 1) as f32 / 17.0),
            );
            let at = |r: f32, t: f32| (a.x + r * t.cos(), a.y + r * t.sin());
            let (ro, ri) = (a.r + 20.0 * k, a.r);
            let ((x0, y0), (x1, y1), (x2, y2), (x3, y3)) =
                (at(ro, p), at(ro, q), at(ri, q), at(ri, p));
            put!(
                s,
                r##"<path d="M{x0:.1} {y0:.1}A{ro:.1} {ro:.1} 0 0 1 {x1:.1} {y1:.1}L{x2:.1} {y2:.1}A{ri:.1} {ri:.1} 0 0 0 {x3:.1} {y3:.1}Z" fill="{}" stroke="#543828" stroke-opacity=".4" stroke-width="{:.2}"/>"##,
                if i % 2 == 1 { "#cfae88" } else { "#c09e7b" },
                1.2 * k
            );
        }
        put!(
            s,
            r##"<path d="{}" fill="#6b4e3c"/></g>"##,
            arch_path(&a, a.r, l.track + 4.0, 0.0, 0.0)
        );
        bars(&mut s, l, &a);
        // A carved ledge along the top.
        rect(&mut s, 0.0, 0.0, w, 20.0 * k, "url(#corn)");
        let mut d = String::new();
        let mut x = 8.0 * k;
        while x < w {
            put!(
                d,
                "M{x:.1} {:.1}h{:.1}v{:.1}h-{:.1}z",
                8.0 * k,
                13.0 * k,
                10.0 * k,
                13.0 * k
            );
            x += 26.0 * k;
        }
        put!(s, r##"<path d="{d}" fill="#5f4636" fill-opacity=".2"/>"##);
    } else {
        rect(&mut s, 0.0, 0.0, w, h, "url(#wall)");
        specks(&mut s, &mut n, w, h, k);
    }
    rect(
        &mut s,
        0.0,
        l.beam.bottom() - 4.0 * k,
        w,
        58.0 * k,
        "url(#under)",
    );
    if let Some(c) = l.case {
        case(&mut s, c, k, m);
    }
    if track {
        trackside(&mut s, l, &mut n, grand);
    }
    s.push_str("</svg>");
    s
}

fn arch_path(a: &Arch, r: f32, bottom: f32, dx: f32, dy: f32) -> String {
    let (x, y) = (a.x + dx, a.y + dy);
    format!(
        "M{:.1} {bottom:.1}V{y:.1}A{r:.1} {r:.1} 0 0 1 {:.1} {y:.1}V{bottom:.1}Z",
        x - r,
        x + r
    )
}

/// Grains of the stone.
fn specks(s: &mut String, n: &mut Rnd, w: f32, h: f32, k: f32) {
    for (c, a) in [("#fff", 0.07), ("#3a2010", 0.08)] {
        let mut d = String::new();
        for _ in 0..((w * h / (k * k) / 500.0) as usize).min(3500) {
            let (x, y, l) = (
                n.next() * w,
                n.next() * h,
                (1.0 + n.next() * 2.0) * k.max(0.7),
            );
            put!(d, "M{x:.0} {y:.0}h{l:.1}v{0:.1}h-{l:.1}z", k.max(0.7));
        }
        put!(s, r#"<path d="{d}" fill="{c}" fill-opacity="{a}"/>"#);
    }
}

/// The iron bars of the window.
fn bars(s: &mut String, l: &Layout, a: &Arch) {
    let u = a.r / 226.0;
    s.push_str(r#"<g clip-path="url(#in)">"#);
    let (cx, cy) = (a.x, a.y - 96.0 * u);
    let mut bar = |x: f32, y: f32, x1: f32, y1: f32, t: f32| {
        put!(
            s,
            r##"<path d="M{x:.1} {y:.1}L{x1:.1} {y1:.1}" stroke="#2a1d18" stroke-width="{:.1}"/>"##,
            t * u
        );
        put!(
            s,
            r##"<path d="M{:.1} {y:.1}L{:.1} {y1:.1}" stroke="#d99a66" stroke-opacity=".33" stroke-width="{:.1}"/>"##,
            x - t * u / 2.0,
            x1 - t * u / 2.0,
            1.2 * u
        );
    };
    for i in 0..=12 {
        let t = std::f32::consts::PI * (1.0 + i as f32 / 12.0);
        bar(
            cx,
            cy,
            cx + t.cos() * 400.0 * u,
            cy + t.sin() * 400.0 * u,
            if i % 3 == 0 { 6.0 } else { 3.0 },
        );
    }
    for x in [-170.0, -100.0, 100.0, 170.0_f32] {
        bar(
            cx + x * u,
            cy,
            cx + x * u,
            l.track,
            if x.abs() > 101.0 { 3.0 } else { 5.0 },
        );
    }
    let mut y = cy + 66.0 * u;
    while y < l.track {
        bar(a.x - a.r, y, a.x + a.r, y, 4.0);
        y += 58.0 * u;
    }
    for r in [166.0, 206.0] {
        put!(
            s,
            r##"<circle cx="{cx:.1}" cy="{cy:.1}" r="{:.1}" fill="none" stroke="#2a1d18" stroke-width="{:.1}"/>"##,
            r * u,
            4.0 * u
        );
    }
    s.push_str("</g>");
}

/// How thick the poster case's frame is.
pub fn case_frame(k: f32) -> f32 {
    (12.0 * k).max(6.0)
}

fn case(s: &mut String, c: Rect, k: f32, m: Metal) {
    rrect(
        s,
        c.translate(egui::vec2(0.0, 8.0 * k)),
        7.0 * k,
        r##"fill="#000" fill-opacity=".62" filter="url(#blur)""##,
    );
    s.push_str("<defs>");
    metal(s, "cm", c.top(), c.height(), m);
    s.push_str("</defs>");
    rrect(s, c, 7.0 * k, r#"fill="url(#cm)""#);
    rrect(
        s,
        c.shrink(1.0 * k),
        6.0 * k,
        &format!(
            r#"fill="none" stroke="{}" stroke-opacity=".6" stroke-width="{:.2}""#,
            m.shine(),
            1.4 * k
        ),
    );
    rrect(
        s,
        c.shrink(case_frame(k) - 3.0 * k),
        2.0 * k,
        r##"fill="#22160a""##,
    );
}

fn trackside(s: &mut String, l: &Layout, n: &mut Rnd, grand: bool) {
    let (w, y0, u) = (l.w, l.track, track_unit(l));
    let at = |v: f32| y0 + v * u;
    rect(
        s,
        0.0,
        y0,
        w,
        l.h - y0,
        if grand { "#2d1f19" } else { "#2a231f" },
    );
    if grand {
        for r in 0..5 {
            let mut x = if r % 2 == 1 { -17.0 * u } else { 0.0 };
            let y = at(2.0 + r as f32 * 16.0);
            let mut under = String::new();
            let mut shine = String::new();
            while x < w {
                let v = n.next();
                let c = if r == 0 || r == 4 {
                    (36.0 + v * 8.0, 72.0 + v * 12.0, 66.0 + v * 10.0)
                } else {
                    (196.0 + v * 16.0, 176.0 + v * 14.0, 146.0 + v * 12.0)
                };
                rect(
                    s,
                    x,
                    y,
                    33.0 * u,
                    15.0 * u,
                    &format!("rgb({:.0},{:.0},{:.0})", c.0, c.1, c.2),
                );
                put!(
                    shine,
                    "M{:.1} {:.1}h{:.1}v{:.1}h-{:.1}z",
                    x + u,
                    y + u,
                    31.0 * u,
                    2.0 * u,
                    31.0 * u
                );
                put!(
                    under,
                    "M{x:.1} {:.1}h{:.1}v{:.1}h-{:.1}z",
                    y + 12.0 * u,
                    33.0 * u,
                    3.0 * u,
                    33.0 * u
                );
                x += 34.0 * u;
            }
            put!(
                s,
                r##"<path d="{shine}" fill="#fff" fill-opacity=".19"/><path d="{under}" fill="#000" fill-opacity=".13"/>"##
            );
        }
    }
    s.push_str("<defs>");
    down(
        s,
        "ts",
        y0,
        86.0 * u,
        &[
            (0.0, "#0a0504", 0.87),
            (0.35, "#0a0504", 0.33),
            (1.0, "#0a0504", 0.6),
        ],
    );
    down(
        s,
        "pf",
        at(96.0),
        28.0 * u,
        &[
            (0.0, "#e2cfae", 1.0),
            (0.12, "#a98f73", 1.0),
            (1.0, "#5f4a3c", 1.0),
        ],
    );
    s.push_str("</defs>");
    rect(s, 0.0, y0, w, 86.0 * u, "url(#ts)");
    if grand {
        for p in plates(l) {
            rrect(
                s,
                p.expand(4.0 * u).translate(egui::vec2(2.0, 4.0) * u),
                4.0 * u,
                r##"fill="#000" fill-opacity=".5""##,
            );
            rrect(s, p.expand(4.0 * u), 4.0 * u, r##"fill="#f4e8cf""##);
            rrect(s, p, 2.0 * u, r##"fill="#17423c""##);
        }
    }
    rect(s, 0.0, at(82.0), w, 16.0 * u, "#17100d");
    rect(s, 0.0, at(85.0), w, 2.5 * u, "#8d8377");
    rect(s, 0.0, at(91.0), w, 3.0 * u, "#5c534a");
    rect(s, 0.0, at(96.0), w, 28.0 * u + 1.0, "url(#pf)");
    rect(s, 0.0, at(102.0), w, 3.5 * u, "#fff3dcd0");
    let mut d = String::new();
    let mut x = -200.0;
    while x < w / u + 260.0 {
        let c = w / u / 2.0;
        put!(
            d,
            "M{:.1} {:.1}L{:.1} {:.1}",
            (c + (x - c) * 0.93) * u,
            at(96.0),
            (c + (x - c) * 1.07) * u,
            at(124.0)
        );
        x += 70.0;
    }
    put!(
        s,
        r##"<path d="{d}" stroke="#3b281d" stroke-opacity=".33" stroke-width="{:.2}"/>"##,
        u.max(0.7)
    );
}

fn screw(s: &mut String, x: f32, y: f32, k: f32, m: Metal) {
    let (shadow, head, slot) = m.screw();
    put!(
        s,
        r#"<circle cx="{x:.1}" cy="{:.1}" r="{:.1}" fill="{shadow}"/>"#,
        y + 0.8 * k,
        4.2 * k
    );
    put!(
        s,
        r#"<circle cx="{x:.1}" cy="{y:.1}" r="{:.1}" fill="{head}"/>"#,
        3.7 * k
    );
    let d = 2.2 * k;
    put!(
        s,
        r#"<path d="M{:.1} {:.1}L{:.1} {:.1}" stroke="{slot}" stroke-width="{:.1}"/>"#,
        x - d,
        y - d,
        x + d,
        y + d,
        1.3 * k
    );
}

/// Room around a hanging part for its shadow.
pub fn halo(k: f32) -> f32 {
    (26.0 * k).max(8.0)
}

/// A metal box with a dark well. Rects are from the picture's corner.
fn frame(s: &mut String, r: Rect, well: Rect, k: f32, m: Metal) {
    put!(
        s,
        r#"<defs><filter id="sh" x="-10%" y="-30%" width="120%" height="180%"><feGaussianBlur stdDeviation="{:.2}"/></filter>"#,
        9.0 * k
    );
    metal(s, "fm", r.top(), r.height(), m);
    s.push_str("</defs>");
    rrect(
        s,
        r.translate(egui::vec2(0.0, 8.0 * k)),
        8.0 * k,
        r##"fill="#000" fill-opacity=".7" filter="url(#sh)""##,
    );
    rrect(s, r, 8.0 * k, r#"fill="url(#fm)""#);
    // Brushed.
    let (mut lit, mut dim) = (String::new(), String::new());
    let mut n = Rnd(4000 + r.height() as u32);
    let mut y = r.top() + 3.0 * k;
    while y < r.bottom() - 3.0 * k {
        let to = if n.next() > 0.5 { &mut lit } else { &mut dim };
        put!(
            to,
            "M{:.1} {y:.1}h{:.1}v{:.1}h-{:.1}z",
            r.left() + 3.0 * k,
            r.width() - 6.0 * k,
            k,
            r.width() - 6.0 * k
        );
        y += 2.0 * k.max(0.5);
    }
    put!(
        s,
        r##"<path d="{lit}" fill="#fff" fill-opacity=".07"/><path d="{dim}" fill="#000" fill-opacity=".07"/>"##
    );
    rrect(
        s,
        r.shrink(1.0 * k),
        7.0 * k,
        &format!(
            r#"fill="none" stroke="{}" stroke-opacity=".69" stroke-width="{:.2}""#,
            m.shine(),
            1.5 * k
        ),
    );
    let edge = hex(m.stops()[4]);
    rrect(
        s,
        well,
        3.0 * k,
        &format!(
            r##"fill="#110f0e" stroke="{edge}" stroke-width="{:.2}""##,
            2.0 * k
        ),
    );
    rect(
        s,
        well.left(),
        well.bottom() + 1.0 * k,
        well.width(),
        1.5 * k,
        m.shine(),
    );
}

fn board_defs(s: &mut String) {
    s.push_str(concat!(
        r##"<defs><linearGradient id="t" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".19"/><stop offset=".1" stop-color="#fff" stop-opacity=".07"/><stop offset=".6" stop-color="#fff" stop-opacity="0"/><stop offset=".61" stop-color="#000" stop-opacity="0"/><stop offset="1" stop-color="#000" stop-opacity=".22"/></linearGradient>"##,
        r##"<linearGradient id="b" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".11"/><stop offset=".25" stop-color="#fff" stop-opacity=".025"/><stop offset=".26" stop-color="#000" stop-opacity="0"/><stop offset="1" stop-color="#000" stop-opacity=".19"/></linearGradient></defs>"##
    ));
}

/// A blank flap: its colour, a light on the top edge, a shadow into the fold.
pub fn blank(s: &mut String, r: Rect, radius: f32, bg: u32) {
    let (x, y, w, h) = (r.left(), r.top(), r.width(), r.height());
    let q = radius.min(w / 2.0).min(h / 2.0);
    let m = y + h / 2.0;
    rrect(s, r, q, &format!(r#"fill="{}""#, hex(bg)));
    put!(
        s,
        r#"<path d="M{x:.2} {m:.2}V{:.2}Q{x:.2} {y:.2} {:.2} {y:.2}H{:.2}Q{:.2} {y:.2} {:.2} {:.2}V{m:.2}Z" fill="url(#t)"/>"#,
        y + q,
        x + q,
        x + w - q,
        x + w,
        x + w,
        y + q
    );
    let e = y + h;
    put!(
        s,
        r#"<path d="M{x:.2} {m:.2}V{:.2}Q{x:.2} {e:.2} {:.2} {e:.2}H{:.2}Q{:.2} {e:.2} {:.2} {:.2}V{m:.2}Z" fill="url(#b)"/>"#,
        e - q,
        x + q,
        x + w - q,
        x + w,
        x + w,
        e - q
    );
}

/// The gradients [`blank`] needs.
pub fn blank_defs() -> String {
    let mut s = String::new();
    board_defs(&mut s);
    s
}

/// The beam of the big row, without its flaps. Drawn into the beam's rect grown by [`halo`].
pub fn beam(l: &Layout, m: Metal, plate: Rect) -> String {
    let g = halo(l.k);
    let k = l.k;
    let o = egui::vec2(g, g) - l.beam.min.to_vec2();
    let r = l.beam.translate(o);
    let mut s = open(r.width() + 2.0 * g, r.height() + 2.0 * g);
    frame(&mut s, r, l.well.translate(o), k, m);
    for (x, y) in [
        (r.left() + 7.0 * k, r.top() + 21.0 * k),
        (r.right() - 7.0 * k, r.top() + 21.0 * k),
        (r.right() - 7.0 * k, r.bottom() - 8.0 * k),
        (r.left() + 7.0 * k, r.bottom() - 8.0 * k),
    ] {
        screw(&mut s, x, y, k, m);
    }
    // The enamel name plate.
    let p = plate.translate(o);
    s.push_str("<defs>");
    down(
        &mut s,
        "en",
        p.top(),
        p.height(),
        &[
            (0.0, "#a03a2c", 1.0),
            (0.2, "#7e2419", 1.0),
            (1.0, "#651a11", 1.0),
        ],
    );
    s.push_str("</defs>");
    rrect(
        &mut s,
        p.translate(egui::vec2(2.0, 2.0) * k),
        5.0 * k,
        r##"fill="#000" fill-opacity=".4""##,
    );
    rrect(&mut s, p, 5.0 * k, r#"fill="url(#en)""#);
    rrect(
        &mut s,
        p.shrink(3.4 * k),
        3.0 * k,
        &format!(
            r##"fill="none" stroke="#f6e6c6" stroke-width="{:.2}""##,
            1.5 * k
        ),
    );
    s.push_str("</svg>");
    s
}

/// The board without its flaps: they turn, and their number changes while a task grows.
/// It is drawn only `h` high; the middle of its sides is stretched where it is shown.
pub fn board(l: &Layout, m: Metal, h: f32) -> String {
    let g = halo(l.k);
    let k = l.k;
    let o = egui::vec2(g, g) - l.board.min.to_vec2();
    let mut r = l.board.translate(o);
    let mut inside = l.inside.translate(o);
    let less = (r.height() - h).max(0.0);
    r.max.y -= less;
    inside.max.y -= less;
    let mut s = open(r.width() + 2.0 * g, r.height() + 2.0 * g);
    // Links up to the beam.
    if l.board.top() - l.beam.bottom() < g {
        let c = m.stops().map(hex);
        put!(
            s,
            r#"<defs><linearGradient id="ln"><stop offset="0" stop-color="{}"/><stop offset=".4" stop-color="{}"/><stop offset="1" stop-color="{}"/></linearGradient></defs>"#,
            c[0],
            c[2],
            c[4]
        );
        for f in [0.12, 0.5, 0.88] {
            rect(
                &mut s,
                r.left() + r.width() * f - 11.0 * k,
                r.top() - (l.board.top() - l.beam.bottom()) - 2.0 * k,
                22.0 * k,
                24.0 * k,
                "url(#ln)",
            );
        }
    }
    frame(&mut s, r, inside, k, m);
    for (x, y) in [
        (r.left() + 6.5 * k, r.top() + 7.0 * k),
        (r.right() - 6.5 * k, r.top() + 7.0 * k),
        (r.right() - 6.5 * k, r.bottom() - 7.0 * k),
        (r.left() + 6.5 * k, r.bottom() - 7.0 * k),
    ] {
        screw(&mut s, x, y, k, m);
    }
    s.push_str("</svg>");
    s
}

/// The clock without its marks and its hand, in a box 300 by 272 whose centre is at (150, 136).
pub fn clock(m: Metal) -> String {
    let c = m.stops().map(hex);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-150 -136 300 272"><defs>
<radialGradient id="cf" cx=".42" cy=".35" r=".75"><stop offset="0" stop-color="#fffdf2"/><stop offset=".7" stop-color="#fdf0d2"/><stop offset="1" stop-color="#dcc190"/></radialGradient>
<linearGradient id="cb" x1=".2" y1="0" x2=".75" y2="1"><stop offset="0" stop-color="{}"/><stop offset=".3" stop-color="{}"/><stop offset=".6" stop-color="{}"/><stop offset="1" stop-color="{}"/></linearGradient>
<filter id="b" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="4"/></filter></defs>
<circle cx="4" cy="9" r="126" fill="#000" fill-opacity=".45" filter="url(#b)"/><rect x="-9" y="-136" width="18" height="20" fill="url(#cb)"/>
<circle r="126" fill="url(#cb)"/><circle r="125" fill="none" stroke="{}" stroke-opacity=".5" stroke-width="1.4"/><circle r="117" fill="#2c2010"/><circle r="115" fill="url(#cf)"/>
<circle r="109" fill="none" stroke="#2b2119" stroke-opacity=".12" stroke-width="13"/></svg>"##,
        c[0],
        c[1],
        c[3],
        c[4],
        m.shine()
    )
}

/// A train `len` long and 92 high, its nose to the right.
pub fn train(len: f32, colour: u8) -> String {
    let c = CREW[usize::from(colour) % CREW.len()];
    let mut s = open(len, 92.0);
    s.push_str("<defs>");
    down(
        &mut s,
        "body",
        4.0,
        80.0,
        &[
            (0.0, "#f8edd6", 1.0),
            (0.06, "#f3e5c8", 1.0),
            (0.1, &hex(c.0), 1.0),
            (0.55, &hex(c.1), 1.0),
            (1.0, &hex(c.2), 1.0),
        ],
    );
    down(
        &mut s,
        "win",
        16.0,
        30.0,
        &[(0.0, "#ffe2ae", 1.0), (1.0, "#e9a95f", 1.0)],
    );
    s.push_str("</defs>");
    let n = len - 4.0;
    put!(
        s,
        r#"<path d="M0 4H{:.0}C{:.0} 6 {:.0} 40 {n:.0} 66V84H0Z" fill="url(#body)"/>"#,
        n - 66.0,
        n - 24.0,
        n - 6.0
    );
    rect(&mut s, 0.0, 51.0, n - 11.0, 3.0, "#f3e5c8");
    put!(
        s,
        r##"<path d="M{:.0} 16h22C{:.0} 20 {:.0} 34 {:.0} 46H{:.0}Z" fill="#17110d"/>"##,
        n - 86.0,
        n - 44.0,
        n - 32.0,
        n - 26.0,
        n - 86.0
    );
    put!(
        s,
        r##"<ellipse cx="{:.0}" cy="66" rx="6" ry="5" fill="#fff3cf"/>"##,
        n - 14.0
    );
    let room = train_sign(len);
    // Windows with people, wherever the sign leaves room.
    let mut windows = Vec::new();
    let mut x = 14.0;
    while x + 56.0 < room.0 - 6.0 {
        let w = if windows.is_empty() {
            56.0
        } else {
            (room.0 - 8.0 - x).min(70.0)
        };
        windows.push((x, w));
        x += w + 12.0;
    }
    if n - 96.0 - room.1 > 48.0 {
        windows.push((room.1 + 11.0, n - 96.0 - room.1 - 11.0));
    }
    for (x, w) in windows {
        rrect(
            &mut s,
            Rect::from_min_size(egui::pos2(x - 2.0, 14.0), egui::vec2(w + 4.0, 34.0)),
            6.0,
            r##"fill="#1d1510""##,
        );
        rrect(
            &mut s,
            Rect::from_min_size(egui::pos2(x, 16.0), egui::vec2(w, 30.0)),
            4.0,
            r#"fill="url(#win)""#,
        );
        let mut i = 12.0;
        while i < w - 6.0 {
            put!(
                s,
                r##"<g fill="#5b3821" fill-opacity=".8"><circle cx="{:.1}" cy="33" r="5.5"/><path d="M{:.1} 46v-1q0-6 6-6h6q6 0 6 6v1z"/></g>"##,
                x + i,
                x + i - 9.0
            );
            i += 24.0;
        }
    }
    let mut x = 40.0;
    while x < len - 50.0 {
        put!(
            s,
            r##"<circle cx="{x:.0}" cy="86" r="6" fill="#17110d"/><circle cx="{:.0}" cy="86" r="6" fill="#17110d"/>"##,
            x + 46.0
        );
        x += 230.0;
    }
    rect(&mut s, 20.0, 82.0, len - 44.0, 4.0, "#17110d");
    let (a, b) = room;
    rrect(
        &mut s,
        Rect::from_min_max(egui::pos2(a, 17.0), egui::pos2(b, 47.0)),
        3.0,
        r##"fill="#141210" stroke="#000" stroke-width="1""##,
    );
    rrect(
        &mut s,
        Rect::from_min_max(egui::pos2(a + 1.5, 18.5), egui::pos2(b - 1.5, 45.5)),
        2.0,
        r##"fill="none" stroke="#35302a" stroke-width="2""##,
    );
    s.push_str("</svg>");
    s
}

/// Where the sign on a train's side starts and ends.
pub fn train_sign(len: f32) -> (f32, f32) {
    if len < 340.0 {
        return (10.0, len - 96.0);
    }
    if len < 470.0 {
        return (82.0, len - 100.0);
    }
    (165.0, len - 163.0)
}

/// People on the platform: a man, a woman with a child, a dog. Feet at y = 92 of a 120 by 104 box.
pub fn folk(which: usize) -> String {
    const MAN: &str = r#"<path d="M-6-92q6-6 13 0l4 2-1 3h-20l0-3z"/><circle cx="0" cy="-82" r="6.6"/><path d="M-4-77h9l1 4q9 2 10 11l3 27-5 1-3-20 1 26H-12l1-26-3 20-5-1 3-27q1-9 10-11z"/><path d="M-11-30H-1L-2 0h-9zM1-30h10L11 0H2z"/><path d="M15-34h2v6h8v20H8v-20h7z"/>"#;
    const LADY: &str = r#"<circle cx="0" cy="-80" r="6.4"/><path d="M-7-82q0-9 8-9 8 1 7 12l3 7-8-1-9 0z"/><path d="M-4-75h8l1 4q7 1 8 9l3 24-4 1-3-16 7 34H-14l5-33-3 15-4-1 4-24q1-8 8-9z"/><path d="M-6-20h5L-2 0h-5zM3-20h5L8 0H4z"/><path d="M-20-40q4-9 8 0l3 0 0 14h-14v-14z"/>"#;
    const KID: &str = r#"<circle cx="0" cy="-52" r="6"/><path d="M-8-55q8-8 16 0z"/><path d="M-5-46h10q5 2 5 9l1 14-3 0-1 6H-8l-1-6-3 0 1-14q1-7 6-9z"/><path d="M-6-18h5L-2 0h-4zM2-18h5L6 0H3z"/>"#;
    const DOG: &str = r#"<path d="M-20-20q-6-5-7-13l3 0q2 8 8 9h22l5-9 3-4 2 4q6 1 8 4l-1 4-7 2-3 8-1 15h-4l-1-12h-16l-2 12h-4l-1-12z"/>"#;
    let one = |p: &str, x: f32, flip: f32| {
        format!(
            r##"<g transform="translate({x} 100)"><ellipse cx="6" cy="0" rx="24" ry="3.5" fill="#000" fill-opacity=".4"/><g transform="translate({} -1) scale({flip} 1)" fill="#e0a26c">{p}</g><g transform="scale({flip} 1)" fill="#1b120f">{p}</g></g>"##,
            -1.1
        )
    };
    let mut s = open(120.0, 104.0);
    match which {
        0 => s.push_str(&one(MAN, 60.0, 1.0)),
        1 => {
            s.push_str(&one(LADY, 46.0, 1.0));
            s.push_str(&one(KID, 74.0, 1.0));
        }
        2 => s.push_str(&one(MAN, 60.0, -1.0)),
        _ => s.push_str(&one(DOG, 60.0, 1.0)),
    }
    s.push_str("</svg>");
    s
}

/// Light from high windows on the left, and darker corners. Drawn small and stretched.
pub fn light(w: f32, h: f32, shafts: bool) -> String {
    let k = h / 900.0;
    let mut s = open(w, h);
    s.push_str("<defs>");
    put!(
        s,
        r#"<filter id="b" x="-10%" y="-10%" width="120%" height="120%"><feGaussianBlur stdDeviation="{:.2}"/></filter>"#,
        5.0 * k
    );
    put!(
        s,
        r##"<radialGradient id="v" gradientUnits="userSpaceOnUse" cx="{:.0}" cy="{:.0}" r="{:.0}"><stop offset=".3" stop-color="#120804" stop-opacity="0"/><stop offset="1" stop-color="#120804" stop-opacity=".5"/></radialGradient>"##,
        w * 0.46,
        h * 0.42,
        w.max(h * 1.2) * 0.67
    );
    if shafts {
        for (i, a) in [0.1, 0.075, 0.05].into_iter().enumerate() {
            down(
                &mut s,
                &format!("s{i}"),
                0.0,
                800.0 * k,
                &[
                    (0.0, "#ffcd8c", a),
                    (0.5, "#ffb473", a * 0.8),
                    (1.0, "#ffaa6e", 0.0),
                ],
            );
        }
    }
    s.push_str("</defs>");
    if shafts {
        s.push_str(r#"<g filter="url(#b)"><g transform="skewX(-31.8)">"#);
        for (i, (x, sw)) in [(330.0, 190.0), (600.0, 190.0), (1340.0, 170.0)]
            .into_iter()
            .enumerate()
        {
            for j in 0..4 {
                rect(
                    &mut s,
                    (x / 1440.0) * w + sw * k * j as f32 / 4.0,
                    0.0,
                    sw * k / 4.0 - 5.0 * k,
                    800.0 * k,
                    &format!("url(#s{i})"),
                );
            }
        }
        s.push_str("</g></g>");
    }
    rect(&mut s, 0.0, 0.0, w, h, "url(#v)");
    s.push_str("</svg>");
    s
}

/// The travel poster of a finished job, 466 by 184.
pub fn poster(which: u32) -> String {
    let (day, sun, hill, near, night, moon) = [
        (
            "#f0a35c", "#fff0cf", "#c9603c", "#8c3a2b", "#16294a", "#f7efdb",
        ),
        (
            "#e98d7c", "#ffe9cf", "#a9485a", "#6d2b45", "#1d2350", "#f6eadc",
        ),
        (
            "#8fc0b4", "#fff6dc", "#3f8478", "#235a55", "#12324a", "#f1efdc",
        ),
    ][which as usize % 3];
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 466 184" preserveAspectRatio="none"><rect width="466" height="184" fill="{night}"/><path d="M0 0H268L196 184H0Z" fill="{day}"/><circle cx="122" cy="76" r="42" fill="{sun}"/><circle cx="350" cy="54" r="30" fill="{moon}"/><circle cx="363" cy="46" r="27" fill="{night}"/>
<g fill="{moon}"><circle cx="292" cy="34" r="1.8"/><circle cx="412" cy="30" r="1.8"/><circle cx="430" cy="82" r="1.8"/><circle cx="268" cy="78" r="1.5"/><circle cx="306" cy="92" r="1.5"/><circle cx="392" cy="98" r="1.5"/></g>
<path d="M0 128L70 92 128 122 190 84 236 112 214 184H0Z" fill="{hill}"/><path d="M236 112L262 96 330 126 392 88 466 122V184H208Z" fill="#23406a"/><path d="M0 146H214L200 184H0Z" fill="{near}"/><path d="M214 146H466V184H200Z" fill="#0e1c35"/>
<path d="M36 124H402Q438 126 452 152V158H36Z" fill="#fbf3df"/><path d="M36 146H450L452 158H36Z" fill="#1f6a47"/><g fill="{night}"><rect x="50" y="130" width="34" height="12" rx="2"/><rect x="92" y="130" width="34" height="12" rx="2"/><rect x="134" y="130" width="34" height="12" rx="2"/><rect x="176" y="130" width="34" height="12" rx="2"/></g><g fill="{day}"><rect x="218" y="130" width="34" height="12" rx="2"/><rect x="260" y="130" width="34" height="12" rx="2"/><rect x="302" y="130" width="34" height="12" rx="2"/><rect x="344" y="130" width="34" height="12" rx="2"/><path d="M392 130H406Q424 132 434 142H392Z"/></g><rect y="160" width="466" height="4" fill="#fbf3df"/></svg>"##
    )
}

/// The metal plate with the big yellow button, `w` by `h` with 10 around for its shadow; the
/// button sits in a dark hole [`console_button`] big.
pub fn console(w: f32, h: f32, k: f32, m: Metal) -> String {
    let g = 10.0 * k;
    let mut s = open(w + 2.0 * g, h + 2.0 * g);
    let r = Rect::from_min_size(egui::pos2(g, g), egui::vec2(w, h));
    put!(
        s,
        r#"<defs><filter id="b" x="-10%" y="-20%" width="120%" height="150%"><feGaussianBlur stdDeviation="{:.2}"/></filter>"#,
        4.0 * k
    );
    metal(&mut s, "m", r.top(), h, m);
    s.push_str("</defs>");
    rrect(
        &mut s,
        r.translate(egui::vec2(0.0, 4.0 * k)),
        14.0 * k,
        r##"fill="#000" fill-opacity=".8" filter="url(#b)""##,
    );
    rrect(&mut s, r, 14.0 * k, r#"fill="url(#m)""#);
    rrect(
        &mut s,
        r.shrink(1.4 * k),
        13.0 * k,
        &format!(
            r#"fill="none" stroke="{}" stroke-width="{:.2}""#,
            m.shine(),
            1.5 * k
        ),
    );
    let hole = console_button(w, h, k)
        .translate(egui::vec2(g, g))
        .expand(7.0 * k);
    let hole = Rect::from_min_max(hole.min, Pos2::new(hole.right(), hole.bottom() + 2.0 * k));
    rrect(
        &mut s,
        hole,
        20.0 * k,
        &format!(
            r##"fill="#241707" stroke="{}" stroke-opacity=".6" stroke-width="{:.2}""##,
            m.shine(),
            1.5 * k
        ),
    );
    for (x, y) in [
        (r.left() + 13.0 * k, r.center().y),
        (r.right() - 13.0 * k, r.center().y),
    ] {
        screw(&mut s, x, y, k, m);
    }
    s.push_str("</svg>");
    s
}

/// The button's place on the plate (its base; the cap stands on it).
pub fn console_button(w: f32, h: f32, k: f32) -> Rect {
    Rect::from_min_max(
        egui::pos2(34.0 * k, 26.0 * k),
        egui::pos2(w - 34.0 * k, h - 26.0 * k),
    )
}

/// The small form: a metal case with a dark well. `well` and the case `r` are from its corner.
pub fn hud(w: f32, h: f32, r: Rect, well: Rect, k: f32, m: Metal) -> String {
    let mut s = open(w, h);
    put!(
        s,
        r#"<defs><filter id="b" x="-5%" y="-20%" width="110%" height="150%"><feGaussianBlur stdDeviation="{:.2}"/></filter>"#,
        2.4 * k
    );
    metal(&mut s, "m", r.top(), r.height(), m);
    s.push_str("</defs>");
    rrect(
        &mut s,
        r.translate(egui::vec2(0.0, 2.0 * k)),
        8.0 * k,
        r##"fill="#000" fill-opacity=".62" filter="url(#b)""##,
    );
    rrect(&mut s, r, 8.0 * k, r#"fill="url(#m)""#);
    rrect(
        &mut s,
        r.shrink(k),
        7.0 * k,
        &format!(
            r#"fill="none" stroke="{}" stroke-opacity=".69" stroke-width="{:.2}""#,
            m.shine(),
            1.3 * k
        ),
    );
    rrect(
        &mut s,
        well,
        3.0 * k,
        &format!(
            r##"fill="#110f0e" stroke="{}" stroke-width="{:.2}""##,
            hex(m.stops()[4]),
            1.5 * k
        ),
    );
    if r.right() - well.right() > 12.0 * k {
        screw(&mut s, r.right() - 7.0 * k, r.top() + 7.0 * k, 0.7 * k, m);
        screw(
            &mut s,
            r.right() - 7.0 * k,
            r.bottom() - 7.0 * k,
            0.7 * k,
            m,
        );
    }
    s.push_str("</svg>");
    s
}

#[cfg(test)]
mod tests {
    use super::super::layout::{Ask, layout};
    use super::*;
    use crate::kit::art::draw;

    #[test]
    fn every_still_part_can_be_drawn() {
        for (w, h) in [(700.0, 900.0), (640.0, 420.0), (1440.0, 900.0)] {
            let l = layout(&Ask {
                w,
                h,
                ppp: 1.0,
                small: 1.0,
                rows: 12,
                hall: true,
                trains: true,
                legend: true,
                time: 4,
            });
            for m in [Metal::Brass, Metal::Steel, Metal::Iron] {
                for s in [
                    hall(&l, true, true, m),
                    hall(&l, false, false, m),
                    beam(&l, m, l.strip.shrink(4.0)),
                    board(&l, m, 200.0 * l.k),
                    clock(m),
                    console(680.0, 160.0, 1.0, m),
                    hud(
                        460.0,
                        150.0,
                        Rect::from_min_size(egui::pos2(7.0, 5.0), egui::vec2(446.0, 136.0)),
                        Rect::from_min_size(egui::pos2(14.0, 14.0), egui::vec2(322.0, 124.0)),
                        1.0,
                        m,
                    ),
                ] {
                    assert!(draw(&s, [64, 48]).is_some());
                }
            }
            for s in [sky(&l, true), sky(&l, false), light(w, h, true)] {
                assert!(draw(&s, [64, 48]).is_some());
            }
        }
        for s in [
            train(600.0, 0),
            train(320.0, 9),
            folk(0),
            folk(1),
            folk(3),
            poster(5),
        ] {
            assert!(draw(&s, [64, 48]).is_some());
        }
    }
}
