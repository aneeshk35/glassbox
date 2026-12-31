//! The still parts, written as SVG in design units: desk, body, keys, meters, cassette, paper.

use std::fmt::Write as _;

use egui::{Color32, Rect, pos2};

use super::lay::{Lay, at};
use crate::kit::{hash01, rgb};

/// The colours of a body.
#[derive(Clone, Copy)]
pub struct Shell {
    /// Light corner, middle, dark corner of the case.
    pub case: [&'static str; 3],
    /// How bright the lit edge is.
    pub edge: f32,
    /// How much the finish sparkles.
    pub grain: f32,
    /// Printed words on the case.
    pub ink: Color32,
    /// The dark block below.
    pub deep: [&'static str; 3],
    pub deep_edge: &'static str,
    /// Speaker holes: rim light and hole.
    pub rim: &'static str,
    pub holes: [&'static str; 2],
}

pub fn shell(id: &str) -> Shell {
    match id {
        "black" => Shell {
            case: ["#3d3f42", "#2b2d30", "#1b1d1f"],
            edge: 0.34,
            grain: 0.7,
            ink: rgb(0xE9_E9_E4),
            deep: ["#a92f33", "#8a2026", "#66151b"],
            deep_edge: "#ff9d94",
            rim: "rgba(255,255,255,.16)",
            holes: ["#0b0c0d", "#17181a"],
        },
        "cream" => Shell {
            case: ["#f8f0dc", "#efe3c8", "#dccdab"],
            edge: 0.9,
            grain: 0.45,
            ink: rgb(0x3A_2C_20),
            deep: ["#6d4a35", "#543624", "#3a2417"],
            deep_edge: "#e7bd96",
            rim: "rgba(255,252,240,.95)",
            holes: ["#3b2e22", "#57483a"],
        },
        "red" => Shell {
            case: ["#dc3a40", "#c0252d", "#961820"],
            edge: 0.6,
            grain: 0.5,
            ink: rgb(0xFF_F4_EA),
            deep: ["#35393f", "#25282d", "#17191c"],
            deep_edge: "#aab2bc",
            rim: "rgba(255,190,190,.5)",
            holes: ["#3f070b", "#5f1116"],
        },
        _ => Shell {
            case: ["#f0f1ee", "#dfe1de", "#cdd0cf"],
            edge: 0.95,
            grain: 1.0,
            ink: rgb(0x15_18_1C),
            deep: ["#27466f", "#1d3659", "#142744"],
            deep_edge: "#a0c3eb",
            rim: "rgba(255,255,255,.95)",
            holes: ["#2b2f33", "#474c51"],
        },
    }
}

/// A colour of a [`Shell`] for egui.
pub fn hex(s: &str) -> Color32 {
    crate::options::parse_colour(s).unwrap_or(Color32::GRAY)
}

/// SVG text being put together.
struct Svg {
    w: f32,
    h: f32,
    defs: String,
    body: String,
    n: usize,
}

#[cfg(test)]
thread_local! {
    static MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many pictures were put together so far.
#[cfg(test)]
pub fn made() -> usize {
    MADE.get()
}

impl Svg {
    fn new(w: f32, h: f32) -> Svg {
        #[cfg(test)]
        MADE.set(MADE.get() + 1);
        Svg {
            w,
            h,
            defs: String::new(),
            body: String::new(),
            n: 0,
        }
    }
    fn add(&mut self, s: &str) {
        self.body.push_str(s);
        self.body.push('\n');
    }
    fn def(&mut self, s: &str) {
        self.defs.push_str(s);
        self.defs.push('\n');
    }
    fn done(self) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {} {}" width="{}" height="{}"><defs>{}</defs>{}</svg>"#,
            self.w, self.h, self.w, self.h, self.defs, self.body
        )
    }
    fn id(&mut self) -> usize {
        self.n += 1;
        self.n
    }
    /// A blur, for a shape whose box with room around it is `r`.
    fn blur(&mut self, r: Rect, by: f32) -> usize {
        let i = self.id();
        let r =
            r.expand(by * 3.2 + 2.0)
                .intersect(at(-60.0, -60.0, self.w + 120.0, self.h + 120.0));
        let _ = write!(
            self.defs,
            r#"<filter id="f{i}" filterUnits="userSpaceOnUse" x="{}" y="{}" width="{}" height="{}"><feGaussianBlur stdDeviation="{by}"/></filter>"#,
            r.left(),
            r.top(),
            r.width().max(1.0),
            r.height().max(1.0)
        );
        i
    }
    /// A soft shadow of a rounded box.
    fn shadow(&mut self, r: Rect, radius: f32, off: (f32, f32), by: f32, alpha: f32, col: &str) {
        let s = r.translate(egui::vec2(off.0, off.1));
        let f = self.blur(s, by);
        self.add(&format!(
            r#"<rect {} rx="{radius}" fill="{col}" opacity="{alpha}" filter="url(#f{f})"/>"#,
            xywh(s)
        ));
    }
    /// A diagonal gradient over the box it fills, from top left.
    fn slope(&mut self, stops: &[(f32, &str)], to: (f32, f32)) -> usize {
        let i = self.id();
        let mut s = format!(
            r#"<linearGradient id="g{i}" x1="0" y1="0" x2="{}" y2="{}">"#,
            to.0, to.1
        );
        for (o, c) in stops {
            let _ = write!(s, r#"<stop offset="{o}" stop-color="{c}"/>"#);
        }
        s.push_str("</linearGradient>");
        self.def(&s);
        i
    }
    /// The fine grain of a blasted or cast surface.
    fn grain(&mut self, name: &str, strength: f32, seed: u32) {
        const T: f32 = 144.0;
        let mut s = format!(
            r#"<pattern id="{name}" patternUnits="userSpaceOnUse" width="{T}" height="{T}">"#
        );
        for (k, (col, a)) in [
            ("#fff", 0.10),
            ("#000", 0.055),
            ("#fff", 0.2),
            ("#000", 0.09),
        ]
        .into_iter()
        .enumerate()
        {
            let mut d = String::new();
            #[allow(clippy::cast_possible_truncation)]
            let base = seed.wrapping_mul(7919).wrapping_add(k as u32 * 100_003);
            for i in 0..2600 {
                let x = (hash01(base + i * 2) * T * 2.0).floor() / 2.0;
                let y = (hash01(base + i * 2 + 1) * T * 2.0).floor() / 2.0;
                let _ = write!(d, "M{x} {y}h.7v.7h-.7z");
            }
            let _ = write!(
                s,
                r#"<path d="{d}" fill="{col}" fill-opacity="{:.3}"/>"#,
                a * strength
            );
        }
        s.push_str("</pattern>");
        self.def(&s);
    }
    /// A hole milled into the case.
    fn recess(&mut self, r: Rect, radius: f32, fill: &str, deep: f32) {
        let e = self.slope(
            &[
                (0.0, "rgba(30,34,40,.55)"),
                (0.5, "rgba(120,124,130,.25)"),
                (1.0, "rgba(255,255,255,.9)"),
            ],
            (0.35, 1.0),
        );
        self.add(&format!(
            r#"<rect {} rx="{}" fill="url(#g{e})"/>"#,
            xywh(r.expand(1.5)),
            radius + 1.5
        ));
        self.add(&format!(
            r#"<rect {} rx="{radius}" fill="{fill}"/>"#,
            xywh(r)
        ));
        self.inner(r, radius, (deep, deep * 1.4), deep * 1.3, "#000", 0.75);
    }
    /// The shadow (or light) the rim of a hole throws into it.
    fn inner(&mut self, r: Rect, radius: f32, off: (f32, f32), by: f32, col: &str, alpha: f32) {
        let c = self.id();
        self.def(&format!(
            r#"<clipPath id="c{c}"><rect {} rx="{radius}"/></clipPath>"#,
            xywh(r)
        ));
        let f = self.blur(r.expand(20.0), by);
        self.add(&format!(
            r#"<g clip-path="url(#c{c})"><rect {} rx="{}" fill="none" stroke="{col}" stroke-width="20" opacity="{alpha}" transform="translate({} {})" filter="url(#f{f})"/></g>"#,
            xywh(r.expand(10.0)),
            radius + 10.0,
            off.0,
            off.1
        ));
    }
    fn screw(&mut self, x: f32, y: f32, turn: f32) {
        if !self.defs.contains("id=\"scO\"") {
            self.def(r##"<linearGradient id="scO" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="rgba(20,24,30,.7)"/><stop offset="1" stop-color="rgba(255,255,255,.85)"/></linearGradient><linearGradient id="scI" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#fafbfb"/><stop offset="1" stop-color="#8f9598"/></linearGradient>"##);
        }
        let mut hex = String::new();
        for i in 0..6_u8 {
            let a = turn + f32::from(i) * std::f32::consts::FRAC_PI_3;
            let _ = write!(
                hex,
                "{}{:.2} {:.2}",
                if i == 0 { 'M' } else { 'L' },
                x + 3.4 * a.cos(),
                y + 3.4 * a.sin()
            );
        }
        self.add(&format!(
            r##"<circle cx="{x}" cy="{y}" r="8" fill="url(#scO)"/><circle cx="{x}" cy="{y}" r="6.7" fill="url(#scI)"/><path d="{hex}z" fill="#2a2e33"/>"##
        ));
    }
    /// The case itself: metal, a lit edge, a dark hairline.
    fn case(&mut self, r: Rect, radius: f32, s: &Shell) {
        let m = self.slope(
            &[(0.0, s.case[0]), (0.5, s.case[1]), (1.0, s.case[2])],
            (0.75, 1.0),
        );
        self.add(&format!(
            r#"<rect {} rx="{radius}" fill="url(#g{m})"/>"#,
            xywh(r)
        ));
        self.add(&format!(
            r#"<rect {} rx="{radius}" fill="url(#grain)"/>"#,
            xywh(r)
        ));
        self.lit_edge(r, radius, s.edge);
    }
    fn lit_edge(&mut self, r: Rect, radius: f32, bright: f32) {
        let (a, b) = (
            format!("rgba(255,255,255,{bright})"),
            format!("rgba(255,255,255,{})", bright * 0.35),
        );
        let e = self.slope(
            &[
                (0.0, &a),
                (0.45, &b),
                (0.55, "rgba(50,56,64,.2)"),
                (1.0, "rgba(20,24,30,.6)"),
            ],
            (1.0, 1.0),
        );
        let c = self.id();
        self.def(&format!(
            r#"<clipPath id="c{c}"><rect {} rx="{radius}"/></clipPath>"#,
            xywh(r)
        ));
        self.add(&format!(r#"<g clip-path="url(#c{c})"><rect {} rx="{radius}" fill="none" stroke="url(#g{e})" stroke-width="7"/></g>"#, xywh(r)));
        self.add(&format!(
            r##"<rect {} rx="{radius}" fill="none" stroke="#1e242a" stroke-opacity=".45"/>"##,
            xywh(r)
        ));
    }
}

fn xywh(r: Rect) -> String {
    format!(
        r#"x="{:.2}" y="{:.2}" width="{:.2}" height="{:.2}""#,
        r.left(),
        r.top(),
        r.width().max(0.1),
        r.height().max(0.1)
    )
}

/// A number from 0 to 1, a new one each time.
struct Dice(u32);
impl Dice {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(1);
        hash01(self.0)
    }
}

/// The contacts a helper's module plugs into, 20 x 204.
pub fn contact() -> String {
    let mut s = Svg::new(20.0, 204.0);
    s.add(r##"<rect width="20" height="204" rx="4" fill="#20262a"/>"##);
    let g = s.slope(
        &[(0.0, "#c79b3a"), (0.6, "#f4dc95"), (1.0, "#a87b22")],
        (1.0, 0.0),
    );
    let mut y = 10.0;
    while y < 192.0 {
        s.add(&format!(
            r#"<rect x="4" y="{y}" width="14" height="9" fill="url(#g{g})"/>"#
        ));
        y += 15.6;
    }
    s.done()
}

/// The desk, all over the window, with sun falling on it.
pub fn desk(w: f32, h: f32, id: &str) -> String {
    let mut s = Svg::new(w, h);
    let mut d = Dice(77);
    let (a, b, c) = match id {
        "walnut" => ("#8a5a3a", "#6b4128", "#472817"),
        "slate" => ("#6d747c", "#4f565e", "#343a41"),
        "plain" => ("#efece4", "#dedad0", "#c4bfb3"),
        _ => ("#2f9a77", "#1f7c5e", "#125440"),
    };
    s.def(&format!(
        r#"<radialGradient id="base" gradientUnits="userSpaceOnUse" cx="{}" cy="{}" r="{}"><stop offset="0" stop-color="{a}"/><stop offset=".5" stop-color="{b}"/><stop offset="1" stop-color="{c}"/></radialGradient>"#,
        w * 0.34,
        h * 0.22,
        w.max(h) * 0.86
    ));
    s.add(&format!(
        r#"<rect width="{w}" height="{h}" fill="url(#base)"/>"#
    ));
    let area = (w * h / 1_296_000.0).clamp(0.5, 4.0);
    match id {
        "walnut" => wood(&mut s, &mut d, area),
        "plain" => {}
        "slate" => stone(&mut s, &mut d, area),
        _ => lino(&mut s, &mut d, area),
    }
    s.grain("grain", if id == "plain" { 0.5 } else { 0.9 }, 1);
    s.add(&format!(
        r#"<rect width="{w}" height="{h}" fill="url(#grain)"/>"#
    ));
    // Sun through a window.
    let f = s.blur(at(0.0, 0.0, w, h), 11.0);
    let (light, glow) = if id == "plain" {
        ("#fff", 0.5)
    } else {
        ("#eaffea", 0.17)
    };
    let mut p = String::new();
    let x0 = w - 350.0;
    for x in [x0, x0 + 210.0] {
        for j in 0..4_u8 {
            let j = f32::from(j);
            let (y, o) = (-40.0 + j * 330.0, j * 150.0 - 60.0);
            let _ = write!(p, "M{} {y}h180l136 300h-180z", x + o);
        }
    }
    s.add(&format!(
        r#"<path d="{p}" fill="{light}" fill-opacity="{glow}" filter="url(#f{f})"/>"#
    ));
    s.done()
}

/// Many short strokes of a few strengths, drawn as a few paths.
#[allow(clippy::too_many_arguments)]
fn flecks(
    s: &mut Svg,
    d: &mut Dice,
    n: f32,
    len: (f32, f32),
    wide: (f32, f32),
    sag: f32,
    inks: &[(&str, f32)],
) {
    for (col, alpha) in inks {
        for k in 0..3_u8 {
            let k = (f32::from(k) + 0.5) / 3.0;
            let mut p = String::new();
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let m = (n / 3.0) as usize;
            for _ in 0..m {
                let (x, y) = (d.next() * (s.w + 80.0) - 60.0, d.next() * s.h);
                let l = len.0 + d.next() * (len.1 - len.0);
                let _ = write!(
                    p,
                    "M{x:.1} {y:.1}q{:.1} {:.1} {l:.1} {:.1}",
                    l * 0.5,
                    (d.next() - 0.5) * sag,
                    (d.next() - 0.5) * sag
                );
            }
            let w = wide.0 + (wide.1 - wide.0) * k;
            s.add(&format!(r#"<path d="{p}" fill="none" stroke="{col}" stroke-opacity="{:.3}" stroke-width="{w:.2}"/>"#, alpha * (1.15 - k)));
        }
    }
}

fn lino(s: &mut Svg, d: &mut Dice, area: f32) {
    flecks(
        s,
        d,
        2600.0 * area,
        (6.0, 40.0),
        (0.5, 2.3),
        5.0,
        &[("#bef0d7", 0.055), ("#04281c", 0.1)],
    );
}

fn stone(s: &mut Svg, d: &mut Dice, area: f32) {
    flecks(
        s,
        d,
        420.0 * area,
        (60.0, 420.0),
        (0.6, 7.0),
        46.0,
        &[("#cfd8e0", 0.03), ("#0d1116", 0.06)],
    );
    flecks(
        s,
        d,
        1600.0 * area,
        (1.0, 9.0),
        (0.6, 1.6),
        5.0,
        &[("#e4ebf0", 0.09), ("#05080b", 0.16)],
    );
    let mut p = String::new();
    for i in 0..4_u8 {
        let y = (f32::from(i) + d.next()) * s.h / 4.0;
        let _ = write!(p, "M-10 {y:.0}");
        let mut x = -10.0;
        while x < s.w {
            let l = 60.0 + d.next() * 120.0;
            let _ = write!(
                p,
                "q{:.0} {:.0} {l:.0} {:.0}",
                l / 2.0,
                (d.next() - 0.5) * 50.0,
                (d.next() - 0.45) * 60.0
            );
            x += l;
        }
    }
    s.add(&format!(
        r##"<path d="{p}" fill="none" stroke="#e8eef2" stroke-opacity=".12" stroke-width="1.6"/>"##
    ));
}

fn wood(s: &mut Svg, d: &mut Dice, area: f32) {
    // Boards, each a little lighter or darker than the next.
    let (mut y, mut i) = (-40.0, 0);
    let mut seams = String::new();
    while y < s.h {
        let b = 170.0 + d.next() * 40.0;
        let (col, a) = if i % 2 == 0 {
            ("#2a1408", 0.05 + d.next() * 0.1)
        } else {
            ("#ffcf9a", 0.03 + d.next() * 0.05)
        };
        s.add(&format!(r#"<rect x="0" y="{y:.1}" width="{}" height="{b:.1}" fill="{col}" fill-opacity="{a:.3}"/>"#, s.w));
        y += b;
        i += 1;
        let _ = write!(seams, "M0 {y:.1}h{}", s.w);
    }
    flecks(
        s,
        d,
        1500.0 * area,
        (120.0, 620.0),
        (0.5, 3.4),
        9.0,
        &[("#f7c08a", 0.05), ("#241005", 0.12)],
    );
    flecks(
        s,
        d,
        2600.0 * area,
        (5.0, 26.0),
        (0.5, 1.2),
        1.0,
        &[("#1a0a03", 0.22)],
    );
    // Long arches where the board was cut through the rings.
    let mut p = String::new();
    for k in 0..5_u8 {
        let (cx, cy) = (
            d.next() * s.w,
            (f32::from(k) + 0.3 + d.next() * 0.4) * s.h / 5.0,
        );
        for r in 0..6_u8 {
            let (rx, ry) = (90.0 + f32::from(r) * 54.0, 5.0 + f32::from(r) * 9.0);
            let _ = write!(
                p,
                "M{:.1} {:.1}q{:.1} {:.1} {:.1} 0",
                cx - rx,
                cy + ry * 0.4,
                rx,
                -ry * 1.6,
                rx * 2.0
            );
        }
    }
    s.add(&format!(
        r##"<path d="{p}" fill="none" stroke="#2b1306" stroke-opacity=".17" stroke-width="1.6"/>"##
    ));
    s.add(&format!(r##"<path d="{seams}" fill="none" stroke="#1c0c04" stroke-opacity=".55" stroke-width="1.8"/><path d="{seams}" transform="translate(0 1.6)" fill="none" stroke="#ffd9ae" stroke-opacity=".16" stroke-width="1"/>"##));
}

/// The shadow of a plant outside the picture. 760 x 760; it hangs from its top right corner.
pub fn leaf() -> String {
    let mut s = Svg::new(760.0, 760.0);
    let f = s.blur(at(0.0, 0.0, 760.0, 760.0), 6.0);
    let mut leaves = String::new();
    let mut stems = String::new();
    let mut one = |x: f32, y: f32, a: f32, l: f32, w: f32| {
        let p = |px: f32, py: f32| {
            format!(
                "{:.1} {:.1}",
                x + px * a.cos() - py * a.sin(),
                y + px * a.sin() + py * a.cos()
            )
        };
        let _ = write!(
            leaves,
            "M{}C{} {} {}C{} {} {}z",
            p(0.0, 0.0),
            p(l * 0.3, -w),
            p(l * 0.75, -w * 0.8),
            p(l, 0.0),
            p(l * 0.75, w * 0.7),
            p(l * 0.3, w),
            p(0.0, 0.0)
        );
    };
    for (sx, sy, a, n) in [
        (760.0_f32, 60.0_f32, 2.75_f32, 7_u8),
        (760.0, -10.0, 2.25, 6),
    ] {
        let (mut x, mut y, mut h) = (sx, sy, a);
        let _ = write!(stems, "M{x} {y}");
        for i in 0..n {
            x += h.cos() * 62.0;
            y += h.sin() * 62.0;
            h -= 0.045;
            let _ = write!(stems, "L{x:.1} {y:.1}");
            let q = 118.0 - f32::from(i) * 9.0;
            one(x, y, h - 0.75, q, 21.0);
            one(x, y, h + 0.8, q, 20.0);
        }
        one(x, y, h, 80.0, 17.0);
    }
    s.add(&format!(
        r##"<g filter="url(#f{f})" opacity=".34"><path d="{stems}" fill="none" stroke="#04221a" stroke-width="5" stroke-linecap="round"/><path d="{leaves}" fill="#04221a"/></g>"##
    ));
    s.done()
}

/// The machine without anything that moves, on nothing.
/// `part`: how much of the stage the picture shows, from its top left corner.
pub fn body(l: &Lay, sh: &Shell, part: egui::Vec2) -> String {
    let mut s = Svg::new(part.x, part.y);
    let b = l.body;
    let radius = 30.0;
    s.grain("grain", sh.grain, 3);
    if l.pocket {
        s.shadow(b, radius, (4.0, 6.0), 4.5, 0.42, "#000");
        s.shadow(b, radius, (1.5, 2.5), 1.5, 0.45, "#000");
    } else {
        s.shadow(b, radius, (34.0, 46.0), 30.0, 0.5, "#061612");
        s.shadow(b, radius, (10.0, 14.0), 8.0, 0.5, "#061612");
        s.shadow(b, radius, (3.0, 4.0), 1.6, 0.6, "#061612");
    }
    s.case(b, radius, sh);

    // The dark block, cut off by the case's own corners.
    let c = s.id();
    s.def(&format!(
        r#"<clipPath id="c{c}"><rect {} rx="{radius}"/></clipPath>"#,
        xywh(b)
    ));
    let d = Rect::from_min_max(pos2(b.left(), l.deep), b.max);
    let g = s.slope(
        &[(0.0, sh.deep[0]), (0.5, sh.deep[1]), (1.0, sh.deep[2])],
        (1.0, 1.0),
    );
    let e = s.slope(
        &[(0.0, sh.deep_edge), (0.5, sh.deep_edge), (1.0, "#000")],
        (1.0, 1.0),
    );
    s.add(&format!(
        r##"<g clip-path="url(#c{c})"><rect {0} fill="url(#g{g})"/><rect {0} fill="url(#grain)" opacity=".6"/><path d="M{1} {2}h{3}" stroke="#0f141c" stroke-opacity=".75" stroke-width="2.5"/><path d="M{1} {4}h{3}" stroke="{5}" stroke-opacity=".6" stroke-width="1.4"/><path d="M{6} {4}V{7}Q{6} {8} {9} {8}H{10}Q{11} {8} {11} {7}" fill="none" stroke="url(#g{e})" stroke-opacity=".55" stroke-width="3"/></g>"##,
        xywh(d),
        b.left(),
        l.deep - 1.0,
        b.width(),
        l.deep + 1.4,
        sh.deep_edge,
        b.left() + 1.5,
        b.bottom() - radius,
        b.bottom() - 1.5,
        b.left() + radius,
        b.right() - radius,
        b.right() - 1.5,
    ));
    let screws = if l.pocket { 0 } else { 6 };
    for (x, y, a) in [
        (b.left() + 12.0, b.top() + 14.0, 0.2),
        (b.right() - 12.0, b.top() + 14.0, 0.9),
        (b.left() + 12.0, l.deep - 15.0, 0.5),
        (b.right() - 12.0, l.deep - 15.0, 1.3),
        (b.left() + 12.0, b.bottom() - 14.0, 0.1),
        (b.right() - 12.0, b.bottom() - 14.0, 0.7),
    ]
    .into_iter()
    .take(screws)
    {
        s.screw(x, y, a);
    }

    s.recess(l.screen, 17.0, "#191b1e", 5.0);
    if let Some(h) = l.holes {
        grille(&mut s, h, sh);
    }
    if let Some(r) = l.bar {
        s.shadow(r, 4.0, (3.0, 5.0), 3.0, 0.4, "#000");
    }
    for k in &l.keys {
        s.recess(*k, 14.0, "#33373b", 3.0);
    }
    if let Some(c) = l.counter {
        s.recess(c, 7.0, "#0e1012", 3.0);
    }
    if let Some(k) = l.knob {
        let r = Rect::from_center_size(k, egui::vec2(82.0, 82.0));
        s.shadow(r, 41.0, (12.0, 16.0), 8.0, 0.5, "#14181e");
        s.shadow(r, 41.0, (3.0, 4.0), 2.0, 0.5, "#14181e");
    }
    s.recess(l.tape, 9.0, "#0b0e14", 4.0);
    if let Some(c) = l.cassette {
        s.recess(c, 13.0, "#0b1018", 5.0);
        for x in [81.0, 173.0] {
            let (x, y) = (c.left() + x, c.top() + 94.0);
            s.add(&format!(
                r##"<g transform="translate({x} {y})" fill="#9aa1a6"><circle r="11" fill="url(#scI)"/><path d="M-2-16h4v8h-4zM-2-16h4v8h-4z" /><path transform="rotate(120)" d="M-2-16h4v8h-4z"/><path transform="rotate(240)" d="M-2-16h4v8h-4z"/></g>"##
            ));
        }
    }
    for m in &l.meters {
        s.recess(*m, 10.0, "#0f1620", 3.0);
    }
    s.recess(l.open, 18.0, "#0a0f18", 4.0);
    if let Some(r) = l.back {
        s.recess(r, 16.0, "#0a0f18", 3.0);
    }
    s.done()
}

/// The middle of every speaker hole in `h`.
pub fn each_hole(h: Rect, mut f: impl FnMut(f32, f32)) {
    let (mut y, mut odd) = (h.top() + 4.0, false);
    while y < h.bottom() {
        let mut x = h.left() + 4.0 + if odd { 5.95 } else { 0.0 };
        while x < h.right() {
            f(x, y);
            x += 11.9;
        }
        y += 11.7;
        odd = !odd;
    }
}

fn grille(s: &mut Svg, h: Rect, sh: &Shell) {
    let (mut rim, mut hole, mut glint) = (String::new(), String::new(), String::new());
    let dot = |to: &mut String, x: f32, y: f32, r: f32| {
        let _ = write!(
            to,
            "M{:.2} {y:.2}a{r} {r} 0 1 0 {} 0a{r} {r} 0 1 0 -{} 0z",
            x - r,
            r * 2.0,
            r * 2.0
        );
    };
    each_hole(h, |x, y| {
        dot(&mut rim, x + 0.8, y + 1.0, 3.7);
        dot(&mut hole, x, y, 3.5);
        dot(&mut glint, x + 0.7, y + 1.0, 2.4);
    });
    s.add(&format!(
        r#"<path d="{rim}" fill="{}"/><path d="{hole}" fill="{}"/><path d="{glint}" fill="{}"/>"#,
        sh.rim, sh.holes[0], sh.holes[1]
    ));
}

/// What lies over the picture of a screen `w` by `h`: its dark corners, the shadow of its rim and
/// a slanted shine.
pub fn glass(w: f32, h: f32, radius: f32, depth: f32) -> String {
    let mut s = Svg::new(w, h);
    let r = at(0.0, 0.0, w, h);
    let c = s.id();
    s.def(&format!(
        r#"<clipPath id="c{c}"><rect {} rx="{radius}"/></clipPath>"#,
        xywh(r)
    ));
    let t = |f: f32| w * f;
    let lean = h * 0.53;
    let band = |a: f32, b: f32| {
        format!(
            "M{:.1} 0H{:.1}L{:.1} {h}H{:.1}z",
            t(a) + lean * 0.5,
            t(b) + lean * 0.5,
            t(b) - lean * 0.5,
            t(a) - lean * 0.5
        )
    };
    s.add(&format!(
        r##"<g clip-path="url(#c{c})"><path d="{}" fill="#fff" fill-opacity=".06"/><path d="{}" fill="#fff" fill-opacity=".045"/></g>"##,
        band(0.66, 0.79),
        band(0.82, 0.86)
    ));
    s.inner(r, radius, (depth, depth * 1.5), depth * 1.1, "#000", 0.42);
    s.inner(r, radius, (-1.0, -1.0), 0.8, "#fff", 0.3);
    s.add(&format!(
        r##"<path fill-rule="evenodd" fill="#191b1e" d="M-2-2H{0}V{1}H-2zM{radius} 0H{2}A{radius} {radius} 0 0 1 {w} {radius}V{3}A{radius} {radius} 0 0 1 {2} {h}H{radius}A{radius} {radius} 0 0 1 0 {3}V{radius}A{radius} {radius} 0 0 1 {radius} 0z"/>"##,
        w + 2.0,
        h + 2.0,
        w - radius,
        h - radius
    ));
    s.done()
}

/// The cap of a key and room for its shadow (22 on every side).
pub fn cap(w: f32, h: f32) -> String {
    let mut s = Svg::new(w + 44.0, h + 44.0);
    let r = at(26.0, 26.0, w - 8.0, h - 8.0);
    s.shadow(r, 12.0, (8.0, 11.0), 6.5, 0.38, "#14161a");
    s.shadow(r, 12.0, (3.0, 4.0), 2.0, 0.42, "#14161a");
    let g = s.slope(
        &[(0.0, "#fbfbf8"), (0.55, "#e3e4e0"), (1.0, "#d0d2cf")],
        (0.6, 1.0),
    );
    s.add(&format!(r#"<rect {} rx="11" fill="url(#g{g})"/>"#, xywh(r)));
    s.inner(r, 11.0, (1.5, 1.5), 0.6, "#fff", 0.95);
    s.inner(r, 11.0, (-2.0, -3.0), 1.6, "#3c4046", 0.3);
    s.done()
}

/// What lies over a pressed, lit key: the shadow of its hole and a light ring.
pub fn lit(w: f32, h: f32) -> String {
    let mut s = Svg::new(w, h);
    let r = at(0.0, 0.0, w, h);
    s.inner(r, 11.0, (3.0, 4.0), 3.4, "#000", 0.26);
    s.add(&format!(
        r##"<rect {} rx="10" fill="none" stroke="#fff" stroke-opacity=".5" stroke-width="2"/>"##,
        xywh(r.shrink(1.2))
    ));
    s.done()
}

/// The big key. `kind`: "off" (part of the dark block), "needs" (orange), "white".
/// 26 of room on every side for the shadow of a raised one.
pub fn big(w: f32, h: f32, kind: &str, sh: &Shell) -> String {
    let mut s = Svg::new(w + 52.0, h + 52.0);
    let r = at(26.0, 26.0, w, h);
    let round = (h * 0.12).clamp(8.0, 14.0);
    if kind == "off" {
        let g = s.slope(&[(0.0, sh.deep[0]), (1.0, sh.deep[1])], (0.7, 1.0));
        s.add(&format!(
            r#"<rect {} rx="{round}" fill="url(#g{g})"/>"#,
            xywh(r)
        ));
        s.inner(r, round, (1.0, 1.0), 0.4, "#fff", 0.22);
        s.inner(r, round, (-2.0, -2.0), 2.0, "#000", 0.35);
        return s.done();
    }
    s.shadow(r, round, (9.0, 12.0), 7.0, 0.55, "#04080f");
    s.shadow(r, round, (4.0, 5.0), 2.4, 0.55, "#04080f");
    if kind == "needs" {
        s.def(r##"<radialGradient id="hot" cx=".42" cy=".38" r=".75"><stop offset="0" stop-color="#ff9a4a"/><stop offset=".58" stop-color="#ff6b12"/><stop offset="1" stop-color="#f25a04"/></radialGradient>"##);
        s.add(&format!(
            r##"<rect {} rx="{round}" fill="url(#hot)"/>"##,
            xywh(r)
        ));
        s.inner(r, round, (2.0, 2.0), 0.7, "#ffebd2", 0.9);
        s.inner(r, round, (-4.0, -6.0), 4.0, "#8c2800", 0.45);
    } else {
        let g = s.slope(&[(0.0, "#fdfdfa"), (1.0, "#dcdeda")], (0.6, 1.0));
        s.add(&format!(
            r#"<rect {} rx="{round}" fill="url(#g{g})"/>"#,
            xywh(r)
        ));
        s.inner(r, round, (1.5, 1.5), 0.6, "#fff", 0.95);
        s.inner(r, round, (-2.0, -4.0), 2.6, "#3c4046", 0.35);
    }
    s.done()
}

/// Where things sit on the pocket form, in its own units.
#[derive(Clone, Debug)]
pub struct Pocket {
    pub w: f32,
    pub h: f32,
    pub body: Rect,
    /// Where the dark block at the right begins.
    pub deep: f32,
    pub reels: Option<Rect>,
    pub screen: Rect,
    pub holes: Vec<Rect>,
}

/// The pocket form's case.
pub fn pocket(l: &Pocket, sh: &Shell) -> String {
    let mut s = Svg::new(l.w, l.h);
    let b = l.body;
    let radius = 17.0_f32.min(b.height() * 0.3);
    s.grain("grain", sh.grain * 0.9, 5);
    s.shadow(b, radius, (3.0, 5.0), 3.6, 0.45, "#000");
    s.shadow(b, radius, (1.0, 2.0), 1.0, 0.45, "#000");
    s.case(b, radius, sh);
    let c = s.id();
    s.def(&format!(
        r#"<clipPath id="c{c}"><rect {} rx="{radius}"/></clipPath>"#,
        xywh(b)
    ));
    let d = Rect::from_min_max(pos2(l.deep, b.top()), b.max);
    let g = s.slope(
        &[(0.0, sh.deep[0]), (0.5, sh.deep[1]), (1.0, sh.deep[2])],
        (1.0, 1.0),
    );
    s.add(&format!(
        r##"<g clip-path="url(#c{c})"><rect {0} fill="url(#g{g})"/><rect {0} fill="url(#grain)" opacity=".6"/><path d="M{1} {2}v{3}" stroke="#0f141c" stroke-opacity=".75" stroke-width="1.5"/><path d="M{4} {2}v{3}" stroke="{5}" stroke-opacity=".55"/><rect {6} rx="{radius}" fill="none" stroke="#fff" stroke-opacity=".28" stroke-width="2.4"/></g>"##,
        xywh(d),
        l.deep - 0.7,
        b.top(),
        b.height(),
        l.deep + 0.5,
        sh.deep_edge,
        xywh(b),
    ));
    s.recess(
        l.screen,
        10.0_f32.min(l.screen.height() * 0.24),
        "#191b1e",
        2.0,
    );
    if let Some(r) = l.reels {
        s.recess(r, r.height() / 2.0, "#0c1626", 2.0);
    }
    for r in &l.holes {
        s.recess(*r, 12.0_f32.min(r.height() * 0.28), "#0a1322", 2.0);
    }
    s.done()
}

/// Orange light thrown on the case around the lit key.
pub fn spill() -> String {
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><defs><radialGradient id="g"><stop offset="0" stop-color="#ff781e" stop-opacity=".6"/><stop offset=".45" stop-color="#ff781e" stop-opacity=".24"/><stop offset="1" stop-color="#ff781e" stop-opacity="0"/></radialGradient></defs><rect width="100" height="100" fill="url(#g)"/></svg>"##.to_owned()
}

/// The knurled ring of the knob (it turns), 100 x 100.
pub fn ring() -> String {
    let mut s = Svg::new(100.0, 100.0);
    let mut parts = [String::new(), String::new(), String::new()];
    let wedge = |a: f32, b: f32| {
        let (a, b) = (a.to_radians(), b.to_radians());
        format!(
            "M50 50L{:.2} {:.2}L{:.2} {:.2}z",
            50.0 + 49.0 * a.cos(),
            50.0 + 49.0 * a.sin(),
            50.0 + 49.0 * b.cos(),
            50.0 + 49.0 * b.sin()
        )
    };
    for i in 0..60_u8 {
        let a = f32::from(i) * 6.0;
        parts[0] += &wedge(a, a + 2.4);
        parts[1] += &wedge(a + 2.4, a + 4.8);
        parts[2] += &wedge(a + 4.8, a + 6.0);
    }
    s.add(r##"<circle cx="50" cy="50" r="49" fill="#a9afb1"/>"##);
    for (p, c) in parts.iter().zip(["#8d9395", "#e8eaea", "#6d7376"]) {
        s.add(&format!(r#"<path d="{p}" fill="{c}"/>"#));
    }
    s.done()
}

/// The turned face of the knob, 100 x 100 (it stays, so the light stays), with the light on the
/// ring around it.
pub fn face() -> String {
    let mut s = Svg::new(100.0, 100.0);
    let stops = [
        236.0, 195.0, 244.0, 191.0, 236.0, 198.0, 242.0, 188.0, 236.0,
    ];
    s.add(r##"<circle cx="50" cy="50" r="40.5" fill="#282c32" fill-opacity=".4"/><g>"##);
    for i in 0..90_u8 {
        let a = f32::from(i) * 4.0;
        let f = f32::from(i) / 90.0 * 8.0;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let k = f as usize;
        let v = stops[k] + (stops[(k + 1).min(8)] - stops[k]) * f.fract();
        let (p, q) = ((a + 20.0).to_radians(), (a + 24.8).to_radians());
        s.add(&format!(
            r#"<path d="M50 50L{:.2} {:.2}L{:.2} {:.2}z" fill="rgb({v:.0},{:.0},{:.0})"/>"#,
            50.0 + 39.5 * p.cos(),
            50.0 + 39.5 * p.sin(),
            50.0 + 39.5 * q.cos(),
            50.0 + 39.5 * q.sin(),
            v + 2.0,
            v + 3.0
        ));
    }
    s.add("</g>");
    let g = s.slope(
        &[
            (0.0, "rgba(255,255,255,.5)"),
            (0.45, "rgba(255,255,255,0)"),
            (1.0, "rgba(20,24,30,.38)"),
        ],
        (1.0, 1.0),
    );
    s.add(&format!(
        r#"<circle cx="50" cy="50" r="49" fill="url(#g{g})"/>"#
    ));
    s.done()
}

/// The sliding head on the tape, 72 x 80.
pub fn head() -> String {
    let mut s = Svg::new(72.0, 80.0);
    let g = s.slope(&[(0.0, "#fff"), (1.0, "#b4babd")], (1.0, 1.0));
    let f = s.blur(at(18.0, 12.0, 48.0, 54.0), 1.6);
    s.add(&format!(
        r##"<g filter="url(#f{f})"><rect x="22" y="17" width="44" height="49" rx="7" fill="#000" opacity=".4"/><rect x="18" y="12" width="43" height="49" rx="7" fill="#000" opacity=".35"/></g><path fill-rule="evenodd" d="M21 8h30a7 7 0 0 1 7 7v36a7 7 0 0 1-7 7H21a7 7 0 0 1-7-7V15a7 7 0 0 1 7-7zM31 24a3 3 0 0 0-3 3v18a3 3 0 0 0 3 3h10a3 3 0 0 0 3-3V27a3 3 0 0 0-3-3z" fill="url(#g{g})" stroke="#5d646a" stroke-width=".8"/><path d="M36 22v28" stroke="#15181c" stroke-width="2.2"/><path d="M24 13v8M30 13v8M36 13v7M42 13v8M48 13v8M24 45v6M30 51v2M36 51v2M42 51v2M48 45v6" stroke="#7d8589" stroke-width="2"/><path d="M25.2 13v8M31.2 13v8M37.2 13v7M43.2 13v8M49.2 13v8M25.2 45v6M49.2 45v6" stroke="#fff" stroke-width=".9"/>"##
    ));
    s.done()
}

/// The paper strip, 338 wide with 30 of room at its sides and above; `h` high.
pub fn paper(h: f32) -> String {
    let mut s = Svg::new(338.0, h);
    let mut z = String::from("M30 20");
    for i in 0..=46_u8 {
        let _ = write!(
            z,
            "L{:.2} {}",
            30.0 + f32::from(i) * 278.0 / 46.0,
            if i % 2 == 1 { 20 } else { 15 }
        );
    }
    let _ = write!(z, "V{}H30z", h + 30.0);
    let f = s.blur(at(30.0, 15.0, 290.0, h), 5.5);
    let g = s.slope(
        &[(0.0, "#fff"), (0.86, "#fbfbf7"), (1.0, "#e4e5e0")],
        (1.0, 0.0),
    );
    s.def(r##"<linearGradient id="top" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#8d9290" stop-opacity=".34"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></linearGradient>"##);
    s.add(&format!(
        r##"<path d="{z}" transform="translate(9 11)" fill="#10181a" opacity=".42" filter="url(#f{f})"/><path d="{z}" fill="url(#g{g})"/><path d="M30 20h278v24H30z" fill="url(#top)"/>"##
    ));
    s.done()
}

/// The dial of a meter, 138 x 158: its paper and marks.
pub fn dial() -> String {
    let mut s = Svg::new(138.0, 158.0);
    let g = s.slope(
        &[(0.0, "#e3dfcd"), (0.25, "#faf8ec"), (1.0, "#efebd9")],
        (1.0, 1.0),
    );
    s.add(&format!(
        r##"<rect x="9" y="8" width="120" height="104" rx="6" fill="url(#g{g})"/>"##
    ));
    for j in 0..=20_u8 {
        let a = (-48.0 + f32::from(j) * 4.8).to_radians();
        let b = if j % 10 == 0 {
            66.0
        } else if j % 5 == 0 {
            70.0
        } else {
            74.0
        };
        s.add(&format!(
            r##"<path d="M{:.2} {:.2}L{:.2} {:.2}" stroke="#15181c" stroke-width="{}"/>"##,
            69.0 + a.sin() * 79.0,
            112.0 - a.cos() * 79.0,
            69.0 + a.sin() * b,
            112.0 - a.cos() * b,
            if j % 5 == 0 { 2.0 } else { 1.0 }
        ));
    }
    s.done()
}

/// What lies over the needle: its hub, the shadow of the frame, the shine.
pub fn dial_top(sh: &Shell) -> String {
    let mut s = Svg::new(138.0, 158.0);
    let r = at(9.0, 8.0, 120.0, 104.0);
    s.def(&format!(
        r#"<clipPath id="w"><rect {} rx="6"/></clipPath>"#,
        xywh(r)
    ));
    s.add(&format!(
        r##"<g clip-path="url(#w)"><circle cx="69" cy="116" r="15" fill="{}"/><circle cx="67" cy="113" r="12" fill="{}"/></g>"##,
        sh.deep[1], sh.deep[0]
    ));
    s.inner(r, 6.0, (4.0, 5.0), 2.4, "#000", 0.3);
    s.add(r##"<path clip-path="url(#w)" d="M20 8h52L38 112H9V20a12 12 0 0 1 11-12z" fill="#fff" opacity=".17"/>"##);
    s.done()
}

/// The middle of the reels on the cassette's own scale (540 x 343).
pub const REELS: [f32; 2] = [178.0, 362.0];
pub const REEL_Y: f32 = 199.0;

/// The cassette, 540 x 343, with a hole where the reels turn.
pub fn cassette() -> String {
    let mut s = Svg::new(540.0, 343.0);
    let y = REEL_Y;
    s.def(&format!(
        r##"<mask id="m"><rect width="540" height="343" fill="#fff"/><rect x="112" y="{}" width="316" height="82" rx="41" fill="#000"/></mask>"##,
        y - 41.0
    ));
    let g = s.slope(
        &[(0.0, "#ffffff"), (0.5, "#e9e8e1"), (1.0, "#cfcfc8")],
        (1.0, 1.0),
    );
    s.add(&format!(
        r##"<g mask="url(#m)"><rect x="1" y="1" width="538" height="341" rx="22" fill="url(#g{g})" stroke="#8f918b" stroke-width="1.5"/><rect x="5" y="5" width="530" height="333" rx="18" fill="none" stroke="#fff" stroke-width="3" opacity=".8"/>
<path d="M110 341l14-58h292l14 58z" fill="#dddcd4" stroke="#a9aaa3" stroke-width="1.5"/><path d="M125 284.500h290" stroke="#fff" stroke-width="2"/><circle cx="166" cy="315" r="9" fill="#5c6064"/><circle cx="374" cy="315" r="9" fill="#5c6064"/><rect x="228" y="308" width="14" height="14" rx="3" fill="#5c6064"/><rect x="298" y="308" width="14" height="14" rx="3" fill="#5c6064"/>"##
    ));
    for (x, y) in [(20, 20), (520, 20), (20, 323), (520, 323)] {
        s.add(&format!(
            r##"<circle cx="{x}" cy="{y}" r="7" fill="#b9bbb5" stroke="#7d807b"/><path d="M{} {}l8 6" stroke="#4e5256" stroke-width="2"/>"##,
            x - 4,
            y - 3
        ));
    }
    s.add(r##"<path d="M34 30h472v243H34z" fill="#fdfcf6" stroke="#c9c8bf"/>"##);
    for (i, c) in ["#8ec5ec", "#f5cf3f", "#f4a9b8", "#a4dc8c"]
        .into_iter()
        .enumerate()
    {
        #[allow(clippy::cast_precision_loss)]
        let top = y - 36.0 + i as f32 * 18.0;
        s.add(&format!(
            r#"<rect x="34" y="{top}" width="472" height="18" fill="{c}"/>"#
        ));
    }
    s.add("</g>");
    s.add(&format!(
        r##"<rect x="112" y="{}" width="316" height="82" rx="41" fill="none" stroke="#fdfcf6" stroke-width="5"/><rect x="114.500" y="{}" width="311" height="77" rx="38.500" fill="none" stroke="#000" stroke-opacity=".35" stroke-width="1.500"/>"##,
        y - 41.0,
        y - 38.5
    ));
    s.done()
}

/// The shadow of the cassette, with 70 of room around it: lying in its tray, or lifted out.
pub fn cassette_shadow(up: bool) -> String {
    let mut s = Svg::new(680.0, 483.0);
    let r = at(74.0, 74.0, 532.0, 335.0);
    if up {
        s.shadow(r, 22.0, (22.0, 32.0), 16.0, 0.5, "#081410");
        s.shadow(r, 22.0, (7.0, 10.0), 6.0, 0.45, "#081410");
    } else {
        s.shadow(r, 22.0, (6.0, 9.0), 5.0, 0.55, "#000");
    }
    s.done()
}

/// The hub of a reel, 64 x 64.
pub fn hub() -> String {
    let mut s = Svg::new(64.0, 64.0);
    s.add(r##"<g transform="translate(32 32)"><circle r="30.500" fill="#f4f3ec" stroke="#9b9c96" stroke-width="1.500"/><circle r="19" fill="#0c1626"/>"##);
    for a in [0, 60, 120, 180, 240, 300] {
        s.add(&format!(r##"<rect x="-3.500" y="-21" width="7" height="10" rx="1.500" fill="#f4f3ec" transform="rotate({a})"/>"##));
    }
    s.add(r##"<circle cy="-25" r="2.600" fill="#1d3557"/></g>"##);
    s.done()
}

/// A helper's module, `w` by `h` with room for its shadow (40 left and above, 70 right and below).
/// `below`: it plugs in with its top edge instead of its left.
pub fn module(w: f32, h: f32, sh: &Shell, below: bool, seed: u32, parts: &ModParts) -> String {
    let mut s = Svg::new(w + 110.0, h + 110.0);
    let r = at(40.0, 40.0, w, h);
    s.grain("grain", sh.grain, 9 + seed);
    s.shadow(r, 24.0, (24.0, 33.0), 20.0, 0.48, "#061612");
    s.shadow(r, 24.0, (8.0, 11.0), 6.0, 0.48, "#061612");
    s.shadow(r, 24.0, (2.0, 3.0), 1.5, 0.6, "#061612");
    s.case(r, 24.0, sh);
    let c = s.id();
    s.def(&format!(
        r#"<clipPath id="c{c}"><rect {} rx="24"/></clipPath>"#,
        xywh(r)
    ));
    let edge = if below {
        at(40.0, 40.0, w, 9.0)
    } else {
        at(40.0, 40.0, 9.0, h)
    };
    s.add(&format!(
        r#"<rect {} fill="{}" clip-path="url(#c{c})"/>"#,
        xywh(edge),
        sh.deep[1]
    ));
    s.recess(
        parts.screen.translate(egui::vec2(40.0, 40.0)).expand(6.0),
        10.0,
        "#191b1e",
        4.0,
    );
    if let Some(l) = parts.ladder {
        s.recess(
            l.translate(egui::vec2(40.0, 40.0)).expand(4.0),
            5.0,
            "#14171a",
            2.0,
        );
    }
    s.screw(40.0 + w - 18.0, 58.0, 0.3);
    s.screw(40.0 + w - 18.0, 22.0 + h, 0.9);
    if !below {
        s.screw(66.0, 22.0 + h, 0.2);
    }
    s.done()
}

/// Where things sit on a module, from its corner.
#[derive(Clone, Copy, Debug)]
pub struct ModParts {
    pub name_y: f32,
    pub label_y: f32,
    pub screen: Rect,
    /// Lamps that count lines (on a tall one).
    pub ladder: Option<Rect>,
}

impl ModParts {
    /// `below`: it hangs under the machine, whose edge covers the top.
    pub fn new(h: f32, below: bool) -> ModParts {
        let drop = if below { 14.0 } else { 0.0 };
        let x = 32.0;
        if h >= 296.0 {
            let foot = h - 80.0;
            ModParts {
                name_y: 33.0,
                label_y: 70.0,
                screen: Rect::from_min_max(pos2(x, 100.0), pos2(x + 240.0, foot - 12.0)),
                ladder: Some(at(x, foot + 1.0, 178.0, 20.0)),
            }
        } else {
            ModParts {
                name_y: 28.0 + drop,
                label_y: 58.0 + drop,
                screen: Rect::from_min_max(pos2(x, 82.0 + drop), pos2(x + 240.0, h - 38.0)),
                ladder: None,
            }
        }
    }

    /// The one that lists the helpers without a place of their own.
    pub fn list(h: f32, below: bool) -> ModParts {
        let p = ModParts::new(h, below);
        ModParts {
            screen: Rect::from_min_max(p.screen.min, pos2(p.screen.right(), h - 38.0)),
            ladder: None,
            ..p
        }
    }
}

/// The small card with the key to the colours, with 16 of room around it.
pub fn card(w: f32, h: f32) -> String {
    let mut s = Svg::new(w + 32.0, h + 32.0);
    let r = at(16.0, 16.0, w, h);
    s.shadow(r, 3.0, (5.0, 7.0), 4.0, 0.36, "#061612");
    s.shadow(r, 3.0, (1.0, 2.0), 1.0, 0.4, "#061612");
    let g = s.slope(&[(0.0, "#fdfbf2"), (1.0, "#efecdf")], (1.0, 1.0));
    s.add(&format!(r##"<rect {} rx="3" fill="url(#g{g})"/><path d="M16 42h{w}" stroke="#d8877f" stroke-opacity=".6" stroke-width="1.200"/>"##, xywh(r)));
    s.done()
}
