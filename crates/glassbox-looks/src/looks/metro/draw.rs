//! What the map and the signs are made of: colours, station marks, trains, enamel plates and big
//! words. Sizes are in design units; [`Pen`] puts them on screen.

use std::collections::HashMap;
use std::f32::consts::FRAC_PI_4;
use std::sync::Arc;

use egui::epaint::{Mesh, RectShape};
use egui::{Align2, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Vec2, pos2, vec2};

use crate::host::Cx;
use crate::kit::text::{Font, Letters};
use crate::kit::{Affine, Face, Ink, Paint, Path, blend, fade, rgb, rgba, text};
use crate::story::Kind;

pub const BLACK: Face = Face::new(Font::Overpass, 900);
pub const HEAVY: Face = Face::new(Font::Overpass, 800);
pub const SEMI: Face = Face::new(Font::Overpass, 600);
pub const MONO: Face = Face::new(Font::OverpassMono, 500);
pub const MONO_BOLD: Face = Face::new(Font::OverpassMono, 700);

/// Needs you, and nothing else.
pub const SIGNAL: Color32 = rgb(0xe6_0d1e);
pub const SIGNAL_DARK: Color32 = rgb(0x8f_0713);
/// The dark of the signs' panels, whatever the map's paper.
pub const COAL: Color32 = rgb(0x10_1416);
pub const AMBER: Color32 = rgb(0xff_c53a);
/// Printed ink on white plates, whatever the map's paper.
pub const PRINT: Color32 = rgb(0x12_181d);

/// The colours of a map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub night: bool,
    pub ground: Color32,
    pub grid: Color32,
    pub water: Color32,
    pub shallow: Color32,
    pub bank: Color32,
    pub park: Color32,
    pub ink: Color32,
    /// Inside of stations and trains.
    pub hole: Color32,
    pub shade: Color32,
    pub quiet: Color32,
    pub band: Color32,
    pub band_edge: Color32,
    pub rail: Color32,
    /// The main line.
    pub main: Color32,
    /// The station sign, and words on it.
    pub sign: Color32,
    pub on_sign: Color32,
}

/// Dark or white, whichever reads better on `c`.
pub fn on(c: Color32) -> Color32 {
    // Where black and white have the same contrast.
    if luma(c) > 0.2 { PRINT } else { Color32::WHITE }
}

fn luma(c: Color32) -> f32 {
    let f = |v: u8| (f32::from(v) / 255.0).powf(2.2);
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}

/// Red is the signal's alone: a red line comes out plum.
pub fn off_red(c: Color32) -> Color32 {
    let red = c.r() > 90 && f32::from(c.g().max(c.b())) < 0.4 * f32::from(c.r());
    if red {
        blend(c, rgb(0x6e_2a7a), 0.62)
    } else {
        c
    }
}

/// The main line's colour on a map paper when the user picks none.
pub fn own_line(map: &str) -> Color32 {
    match map {
        "night" => rgb(0x3f_7bff),
        "cream" => rgb(0x1c_4c94),
        _ => rgb(0x0b_47c9),
    }
}

impl Palette {
    pub fn new(cx: &Cx) -> Palette {
        let sign = match cx.choice("sign") {
            "black" => rgb(0x1a_2126),
            "green" => rgb(0x0a_6b45),
            _ => rgb(0x0b_47c9),
        };
        let mut p = match cx.choice("map") {
            "night" => Palette {
                night: true,
                ground: rgb(0x12_1a20),
                grid: rgb(0x1a_242b),
                water: rgb(0x17_303f),
                shallow: rgb(0x1a_3748),
                bank: rgb(0x86_b7cf),
                park: rgb(0x17_2f29),
                ink: rgb(0xee_f3f4),
                hole: rgb(0x12_1a20),
                shade: rgba(0x00_0000, 0.45),
                quiet: rgb(0x93_a5ae),
                band: rgb(0x0a_0f13),
                band_edge: rgb(0x26_323a),
                rail: rgb(0x36_454e),
                main: own_line("night"),
                sign,
                on_sign: Color32::WHITE,
            },
            "cream" => Palette {
                night: false,
                ground: rgb(0xf4_ead3),
                grid: rgb(0xe9_ddc1),
                water: rgb(0xbf_d8d3),
                shallow: rgb(0xcb_e0da),
                bank: rgb(0x3c_6f70),
                park: rgb(0xd9_ddb0),
                ink: rgb(0x2a_211a),
                hole: rgb(0xff_fbef),
                shade: rgba(0x5a_4020, 0.18),
                quiet: rgb(0x7a_6c57),
                band: rgb(0xe6_d9b9),
                band_edge: rgb(0xcf_bf99),
                rail: rgb(0xb9_a883),
                main: own_line("cream"),
                sign,
                on_sign: Color32::WHITE,
            },
            _ => Palette {
                night: false,
                ground: rgb(0xf5_f8f7),
                grid: rgb(0xe6_edec),
                water: rgb(0xcb_e4ef),
                shallow: rgb(0xd7_ebf3),
                bank: rgb(0x2b_6787),
                park: rgb(0xdd_eed9),
                ink: PRINT,
                hole: Color32::WHITE,
                shade: rgba(0x1c_4252, 0.16),
                quiet: rgb(0x5a_6b75),
                band: rgb(0xe3_eaea),
                band_edge: rgb(0xc2_cfd2),
                rail: rgb(0xa9_b9be),
                main: own_line(""),
                sign,
                on_sign: Color32::WHITE,
            },
        };
        p.main = off_red(cx.colour("line", p.main));
        p
    }

    /// The colour of an agent's line. Never red, and never close to the main line's.
    pub fn line(&self, agent: usize) -> Color32 {
        const HELPERS: [Color32; 10] = [
            rgb(0xff_c21a),
            rgb(0xff_93bb),
            rgb(0x2f_b56e),
            rgb(0x58_c2f2),
            rgb(0x9a_6ae2),
            rgb(0xf6_8c1f),
            rgb(0x14_a89d),
            rgb(0xb8_cf2e),
            rgb(0xa8_754a),
            rgb(0x3b_6fe0),
        ];
        if agent == 0 {
            return self.main;
        }
        let far = |c: Color32| {
            let d = |a: u8, b: u8| (f32::from(a) - f32::from(b)).powi(2);
            d(c.r(), self.main.r()) + d(c.g(), self.main.g()) + d(c.b(), self.main.b()) > 7_000.0
        };
        let free = HELPERS.iter().filter(|c| far(**c)).count().max(1);
        HELPERS
            .iter()
            .filter(|c| far(**c))
            .nth((agent - 1) % free)
            .copied()
            .unwrap_or(HELPERS[0])
    }
}

/// Draws shapes given in units around a point.
pub struct Pen<'a> {
    pub ink: &'a mut Ink,
    pub at: Pos2,
    /// Points per unit.
    pub k: f32,
    pub turn: f32,
}

impl Pen<'_> {
    fn m(&self) -> Affine {
        Affine::scale(self.k, self.k)
            .then(Affine::turn(self.turn))
            .then(Affine::shift(self.at.to_vec2()))
    }
    pub fn fill(&mut self, p: &Path, c: Color32) -> &mut Self {
        self.ink.fill(&p.transform(&self.m()), c);
        self
    }
    pub fn line(&mut self, p: &Path, w: f32, c: Color32) -> &mut Self {
        self.ink.stroke(&p.transform(&self.m()), w * self.k, c);
        self
    }
    /// Filled with an outline.
    pub fn both(&mut self, p: &Path, fill: Color32, w: f32, c: Color32) -> &mut Self {
        self.fill(p, fill).line(p, w, c)
    }
}

/// A station: the shape says what kind of stop it was.
pub fn mark(pen: &mut Pen, kind: Kind, ink: Color32, hole: Color32) {
    let o = Pos2::ZERO;
    let ring = |r| Path::circle(o, r);
    match kind {
        Kind::Read => {
            pen.both(&ring(12.5), hole, 5.0, ink);
        }
        Kind::Edit => {
            pen.both(
                &Path::rounded(Rect::from_center_size(o, Vec2::splat(25.0)), 3.0),
                hole,
                5.0,
                ink,
            );
        }
        Kind::Run => {
            let d = [
                pos2(0.0, -18.0),
                pos2(18.0, 0.0),
                pos2(0.0, 18.0),
                pos2(-18.0, 0.0),
            ];
            pen.both(&Path::poly(&d, true), hole, 5.0, ink);
        }
        Kind::Search => {
            pen.line(
                &Path::poly(&[pos2(8.0, 8.0), pos2(18.0, 18.0)], false),
                8.0,
                ink,
            );
            pen.both(&ring(11.5), hole, 5.0, ink);
        }
        Kind::Web => {
            pen.fill(&ring(13.5), hole);
            pen.line(&Path::ellipse(o, 5.5, 13.0), 3.0, ink);
            pen.line(
                &Path::poly(&[pos2(-13.0, 0.0), pos2(13.0, 0.0)], false),
                3.0,
                ink,
            );
            pen.line(&ring(13.5), 5.0, ink);
        }
        Kind::Think => {
            pen.both(&ring(8.0), hole, 5.0, ink);
        }
        Kind::Prompt => {
            pen.fill(&ring(14.0), ink).fill(&ring(5.5), hole);
        }
        Kind::Spawn => {
            let r = Rect::from_center_size(o, vec2(28.0, 48.0));
            pen.both(&Path::rounded(r, 14.0), hole, 5.0, ink);
        }
        Kind::Tool => {
            let p: Vec<Pos2> = (0..6u8)
                .map(|i| o + Vec2::angled(f32::from(i) * 2.0 * FRAC_PI_4 * 2.0 / 3.0) * 15.5)
                .collect();
            pen.both(&Path::poly(&p, true), hole, 5.0, ink)
                .fill(&ring(4.0), ink);
        }
        Kind::Reply => {
            pen.both(&ring(19.0), hole, 6.0, ink).fill(&ring(8.0), ink);
        }
    }
}

/// The cross on a closed station; `lift` 0..=1 lets its arms fall into place.
pub fn cross(pen: &mut Pen, ink: Color32, edge: Color32, lift: f32) {
    let own = pen.turn;
    let arm =
        |w: f32, h: f32, r: f32| Path::rounded(Rect::from_center_size(Pos2::ZERO, vec2(w, h)), r);
    for (w, h, r, c) in [(68.0, 19.0, 4.0, edge), (62.0, 12.0, 2.0, ink)] {
        for s in [1.0, -1.0] {
            pen.turn = own + s * (FRAC_PI_4 + (1.0 - lift) * 1.4 * s);
            let p = arm(w * (0.3 + 0.7 * lift), h, r);
            pen.fill(&p, c);
        }
    }
    pen.turn = own;
}

/// Outlines of a train's cars, read once.
pub struct Cars {
    front: Path,
    glass: Path,
    rear: Path,
}

/// From one car's middle to the next.
pub const PITCH: f32 = 43.0;
const CAR: f32 = 39.0;

impl Default for Cars {
    fn default() -> Cars {
        let (h, w) = (CAR / 2.0, 14.0);
        let front = format!(
            "M{} {}q0-2 2-2H{}Q{} {} {} 0 {} {} {} {w}H{}q-2 0-2-2Z",
            -h,
            -w + 2.0,
            h - 12.0,
            h + 3.0,
            -w + 3.0,
            h + 3.0,
            h + 3.0,
            w - 3.0,
            h - 12.0,
            -h + 2.0
        );
        let glass = format!(
            "M{} {}Q{} {} {} 0 {} {} {} {}Q{} 0 {} {}Z",
            h - 10.0,
            -w + 3.6,
            h - 1.0,
            -w + 6.0,
            h - 1.0,
            h - 1.0,
            w - 6.0,
            h - 10.0,
            w - 3.6,
            h - 6.0,
            h - 10.0,
            -w + 3.6
        );
        Cars {
            front: Path::svg(&front),
            glass: Path::svg(&glass),
            rear: Path::rounded(Rect::from_center_size(Pos2::ZERO, vec2(CAR, 28.0)), 2.0),
        }
    }
}

impl Cars {
    /// One car, `first` with a nose, in its line's colour.
    pub fn car(&self, pen: &mut Pen, first: bool, line: Color32, ink: Color32, body: Color32) {
        let h = CAR / 2.0;
        let shell = if first { &self.front } else { &self.rear };
        pen.fill(shell, body);
        let nose = if first { 11.0 } else { 1.5 };
        let side = Rect::from_min_max(pos2(-h + 1.5, 8.7), pos2(h - nose, 12.1));
        pen.fill(&Path::rect(side), blend(body, rgb(0x7f_949d), 0.55));
        pen.line(shell, 3.0, ink);
        let stripe = Rect::from_min_size(
            pos2(-h + 4.0, -4.5),
            vec2(CAR - if first { 19.0 } else { 8.0 }, 9.0),
        );
        pen.fill(&Path::rounded(stripe, 2.0), line);
        if first {
            pen.fill(&self.glass, ink);
        } else {
            for y in [-7.6, 7.6] {
                pen.line(&Path::poly(&[pos2(-6.0, y), pos2(6.0, y)], false), 1.6, ink);
            }
        }
    }
}

/// Half the length of a train of `n` cars.
pub fn half(n: usize) -> f32 {
    n as f32 * PITCH / 2.0 - 1.0
}

/// Text of two weights on one line, as one piece that can be turned.
pub struct Duo<'a> {
    pub name: &'a str,
    pub note: &'a str,
    pub size: f32,
    pub note_size: f32,
    pub ink: Color32,
}

impl Duo<'_> {
    pub fn galley(&self, p: &Painter) -> Arc<egui::Galley> {
        let half = |s: f32| (s * 2.0).round() / 2.0;
        let mut job = egui::text::LayoutJob {
            wrap: egui::text::TextWrapping::no_max_width(),
            break_on_newline: false,
            ..Default::default()
        };
        let mut add = |t: &str, face: Face, size: f32, lead: f32| {
            job.append(
                t,
                lead,
                egui::text::TextFormat {
                    font_id: face.id(half(size)),
                    color: self.ink,
                    valign: egui::Align::Center,
                    ..Default::default()
                },
            );
        };
        let gap = if self.name.is_empty() {
            0.0
        } else {
            add(self.name, HEAVY, self.size, 0.0);
            self.size * 0.28
        };
        if !self.note.is_empty() {
            add(self.note, SEMI, self.note_size, gap);
        }
        p.layout_job(job)
    }
}

/// A soft shadow under a plate.
pub fn soft_shadow(p: &Painter, r: Rect, corner: f32, blur: f32, c: Color32) {
    let c8 = corner.clamp(0.0, 250.0) as u8;
    p.add(RectShape::filled(r, CornerRadius::same(c8), c).with_blur_width(blur));
}

/// An enamel plate: a lit upper edge, a dark lower one, and a sheen across the corner.
pub fn enamel(ink: &mut Ink, r: Rect, corner: f32, k: f32, c: Color32, sheen: bool) {
    let a = f32::from(c.a()) / 255.0;
    let solid = c.to_opaque();
    let put = |c: Color32| fade(c, a);
    ink.fill(
        &Path::rounded(r.translate(vec2(0.0, 2.0 * k)), corner),
        rgba(0x0a_1928, 0.5 * a),
    );
    ink.fill(
        &Path::rounded(r, corner),
        put(blend(solid, Color32::WHITE, 0.45)),
    );
    let low = Rect::from_min_max(r.min + vec2(1.6, 2.0) * k, r.max - vec2(1.0 * k, 0.0));
    ink.fill(
        &Path::rounded(low, corner - 1.0 * k),
        put(blend(solid, Color32::BLACK, 0.3)),
    );
    let face = Rect::from_min_max(low.min, low.max - vec2(0.0, 3.0 * k));
    ink.fill(&Path::rounded(face, corner - 1.0 * k), put(solid));
    if sheen {
        let (w, h) = (
            face.width().min(face.height() * 1.5) * 0.33,
            face.height() * 0.93,
        );
        let (l, t) = (face.left(), face.top());
        let w = w.max(corner * 1.5);
        let mut p = Path::new();
        p.to(pos2(l, t + h))
            .line(pos2(l, t + corner))
            .quad(pos2(l, t), pos2(l + corner, t))
            .line(pos2(l + w, t))
            .close();
        ink.fill(&p, fade(Color32::WHITE, 0.075 * a));
    }
}

/// What a tile shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sign {
    Kind(Kind),
    Failed,
    /// The user stopped it.
    Stopped,
}

/// A flat white tile with a mark on it.
pub fn tile(ink: &mut Ink, r: Rect, sign: Sign, k: f32) {
    let corner = r.width() * 0.17;
    ink.fill(
        &Path::rounded(r.translate(vec2(0.0, 2.0 * k)), corner),
        rgba(0x00_0000, 0.25),
    );
    ink.fill(&Path::rounded(r, corner), Color32::WHITE);
    let fit = match sign {
        Sign::Failed => 74.0,
        Sign::Kind(Kind::Spawn) => 66.0,
        _ => 47.0,
    };
    let mut pen = Pen {
        ink,
        at: r.center(),
        k: r.width() / fit,
        turn: 0.0,
    };
    let dark = rgb(0x23_2a2e);
    match sign {
        Sign::Failed => cross(&mut pen, dark, Color32::WHITE, 1.0),
        Sign::Kind(kind) => mark(&mut pen, kind, dark, Color32::WHITE),
        Sign::Stopped => {
            let r = Rect::from_center_size(Pos2::ZERO, Vec2::splat(25.0));
            pen.fill(&Path::rounded(r, 2.5), dark);
        }
    }
}

/// A mesh moved by `d`, with its opacity multiplied by `a`.
pub fn moved(m: &Arc<Mesh>, d: Vec2, a: f32) -> Shape {
    if d == Vec2::ZERO && a >= 1.0 {
        return Shape::Mesh(m.clone());
    }
    let mut n = (**m).clone();
    for v in &mut n.vertices {
        v.pos += d;
        if a < 1.0 {
            v.color = v.color.gamma_multiply(a.max(0.0));
        }
    }
    Shape::mesh(n)
}

/// Letters kept at most: all of a font's usual ones, in every weight in use.
const LETTERS: usize = 400;

/// Measures and draws big words as outlines, remembering each letter. Letters stand side by side
/// at their own widths, so a line is as wide as its letters together.
#[derive(Default)]
pub struct Words {
    letters: HashMap<(char, u16), Arc<Letters>>,
}

/// Words set in a box.
pub struct Set {
    pub lines: Vec<String>,
    /// Something did not fit.
    pub cut: bool,
    pub size: f32,
    /// Line height as a multiple of the size.
    pub lead: f32,
}

impl Set {
    pub fn height(&self) -> f32 {
        self.size * self.lead * self.lines.len() as f32
    }
}

/// How big words may be set.
#[derive(Clone, Copy)]
pub struct Fit {
    pub face: Face,
    pub max: f32,
    pub min: f32,
    pub lead: f32,
    /// Extra room between letters, as a part of the size.
    pub gap: f32,
    pub rows: usize,
}

/// Where a line can end: `(piece, a space before it)`.
fn pieces(text: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for word in text.split_whitespace() {
        let mut first = true;
        let mut part = String::new();
        let long = word.chars().count() > 14;
        let mut before = ' ';
        for c in word.chars() {
            if long && c.is_uppercase() && before.is_lowercase() && part.chars().count() > 3 {
                out.push((std::mem::take(&mut part), first));
                first = false;
            }
            part.push(c);
            if long && matches!(c, '/' | '\\' | '.' | '_' | '-' | ':') && part.chars().count() > 3 {
                out.push((std::mem::take(&mut part), first));
                first = false;
            }
            before = c;
        }
        if !part.is_empty() {
            out.push((part, first));
        }
    }
    out
}

impl Words {
    /// The outline of `c` at 100 units.
    fn letter(&mut self, c: char, face: Face) -> Arc<Letters> {
        if self.letters.len() >= LETTERS && !self.letters.contains_key(&(c, face.wght)) {
            self.letters.clear();
        }
        self.letters
            .entry((c, face.wght))
            .or_insert_with(|| {
                Arc::new(text::outline(face, c.encode_utf8(&mut [0; 4]), 100.0, 0.0))
            })
            .clone()
    }

    /// The width of `c` and the gap after it, as a part of the size.
    fn width(&mut self, c: char, f: &Fit) -> f32 {
        self.letter(c, f.face).width / 100.0 + f.gap
    }

    /// The start of `t`: more than `rows` lines of `room` points hold at the smallest size, so
    /// what comes after it never shows.
    fn start<'a>(&mut self, t: &'a str, room: f32, f: &Fit) -> &'a str {
        let most = 2.0 * (f.rows + 1) as f32 * room / f.min.min(f.max);
        let mut wide = 0.0;
        for (i, c) in t.char_indices().filter(|(_, c)| !c.is_whitespace()) {
            if wide > most {
                return &t[..i];
            }
            wide += self.width(c, f);
        }
        t
    }

    /// Sets `t` as big as fits `room` (points).
    pub fn set(&mut self, t: &str, room: Vec2, f: &Fit) -> Set {
        let start = self.start(t, room.x, f);
        let parts = pieces(start);
        let widths: Vec<f32> = parts
            .iter()
            .map(|(p, _)| p.chars().map(|c| self.width(c, f)).sum())
            .collect();
        let space = self.width(' ', f);
        let wrap = |size: f32, max: f32| -> (Vec<(usize, usize)>, f32) {
            let (mut lines, mut start, mut w, mut wide) = (Vec::new(), 0, 0.0, 0.0_f32);
            for (i, own) in widths.iter().enumerate() {
                let gap = if parts[i].1 && i > start { space } else { 0.0 };
                if i > start && (w + gap + own) * size > max {
                    lines.push((start, i));
                    start = i;
                    w = *own;
                } else {
                    w += gap + own;
                }
                wide = wide.max(w * size);
            }
            lines.push((start, widths.len()));
            (lines, wide)
        };
        let mut size = f.max;
        let mut lines = loop {
            let (l, w) = wrap(size, room.x);
            let fits = w <= room.x && l.len() <= f.rows && l.len() as f32 * size * f.lead <= room.y;
            if fits || size <= f.min {
                break l;
            }
            size = (size * 0.95).max(f.min);
        };
        // Lines of about the same length look better than a lone last word.
        if lines.len() > 1 && lines.len() <= f.rows {
            let (mut lo, mut hi) = (room.x * 0.4, room.x);
            for _ in 0..8 {
                let mid = (lo + hi) / 2.0;
                let (l, w) = wrap(size, mid);
                if l.len() == lines.len() && w <= mid + 0.5 {
                    hi = mid;
                    lines = l;
                } else {
                    lo = mid;
                }
            }
            // A little slack lets the first line be the long one.
            let (l, _) = wrap(size, (hi * 1.09).min(room.x));
            if l.len() == lines.len() {
                lines = l;
            }
        }
        let rows = f
            .rows
            .min(((room.y / (size * f.lead)) + 0.02) as usize)
            .max(1);
        let more = lines.len() > rows || start.len() < t.len();
        let last = lines.len().min(rows) - 1;
        let mut short = more;
        let mut text: Vec<String> = lines
            .iter()
            .take(rows)
            .map(|(a, b)| {
                let mut s = String::new();
                for (i, (p, gap)) in parts[*a..*b].iter().enumerate() {
                    if *gap && i > 0 {
                        s.push(' ');
                    }
                    s.push_str(p);
                }
                s
            })
            .collect();
        for (i, l) in text.iter_mut().enumerate() {
            if more && i == last {
                l.push('\u{2026}');
            }
            // Letters go from the end until the rest and an ellipsis fit.
            let mut wide: f32 = l.chars().map(|c| self.width(c, f)).sum();
            let mut left = l.chars().count();
            while wide * size > room.x && left > 2 {
                short = true;
                let mut gone = 0;
                while let Some(c) = l.pop() {
                    wide -= self.width(c, f);
                    left -= 1;
                    gone += 1;
                    if gone >= 2 && !l.ends_with(char::is_whitespace) {
                        break;
                    }
                }
                l.push('\u{2026}');
                wide += self.width('\u{2026}', f);
                left += 1;
            }
        }
        Set {
            lines: text,
            cut: short,
            size,
            lead: f.lead,
        }
    }

    /// Adds set words to `ink`, their box's corner at `at`.
    pub fn ink(&mut self, ink: &mut Ink, set: &Set, f: &Fit, at: Pos2, c: Color32) {
        for (i, l) in set.lines.iter().enumerate() {
            let y = at.y + set.size * (set.lead * (i as f32 + 0.5) + 0.36);
            let mut x = at.x;
            let m = |x: f32| {
                Affine::scale(set.size / 100.0, set.size / 100.0).then(Affine::shift(vec2(x, y)))
            };
            for ch in l.chars() {
                let one = self.letter(ch, f.face);
                if !one.path.segs.is_empty() {
                    ink.fill(&one.path.transform(&m(x)), c);
                }
                x += (one.width / 100.0 + f.gap) * set.size;
            }
        }
    }
}

/// Big words in a box: outlines when the font has the letters, else text in the app's own font.
pub enum Big {
    Ink(Arc<Mesh>, f32),
    Text(Arc<egui::Galley>, Pos2, f32),
}

impl Big {
    /// `low`: the words stand on the bottom of `r` instead of hanging from its top.
    pub fn new(
        p: &Painter,
        words: &mut Words,
        t: &str,
        r: Rect,
        f: &Fit,
        c: Color32,
        low: bool,
    ) -> Big {
        if text::has_all(f.face, t) {
            let set = words.set(t, r.size(), f);
            let mut ink = Ink::new(p.ctx().pixels_per_point());
            let h = set.height();
            let at = if low {
                pos2(r.left(), r.bottom() - h)
            } else {
                r.min
            };
            words.ink(&mut ink, &set, f, at, c);
            return Big::Ink(ink.into_mesh(), h);
        }
        let mut size = f.max.min(58.0);
        loop {
            let g = text::wrapped(p, t, f.face, size, f.lead.max(1.1), r.width(), f.rows, c);
            if (g.size().y <= r.height() && !g.elided) || size <= f.min.clamp(11.0, 16.0) {
                let h = g.size().y;
                let at = if low {
                    pos2(r.left(), r.bottom() - h)
                } else {
                    r.min
                };
                return Big::Text(g, at, h);
            }
            size = (size * 0.92).max(11.0);
        }
    }
    pub fn height(&self) -> f32 {
        match self {
            Big::Ink(_, h) | Big::Text(_, _, h) => *h,
        }
    }
    pub fn paint(&self, p: &Painter, d: Vec2, a: f32) {
        match self {
            Big::Ink(m, _) => {
                p.add(moved(m, d, a));
            }
            Big::Text(g, at, _) => {
                let mut t = egui::epaint::TextShape::new(*at + d, g.clone(), PRINT);
                t.opacity_factor = a;
                p.add(t);
            }
        }
    }
}

/// Dots of light-emitting diodes that are off.
pub fn led(ctx: &egui::Context, keep: &mut Option<egui::TextureHandle>) -> egui::TextureId {
    keep.get_or_insert_with(|| {
        let dot = blend(COAL, Color32::WHITE, 0.055);
        let px = (0..16)
            .map(|i| {
                if matches!(i, 5 | 6 | 9 | 10) {
                    dot
                } else {
                    COAL
                }
            })
            .collect();
        let img = egui::ColorImage::new([4, 4], px);
        ctx.load_texture("metro-led", img, egui::TextureOptions::LINEAR_REPEAT)
    })
    .id()
}

/// A dark panel of diodes.
pub fn panel(p: &Painter, r: Rect, corner: f32, id: egui::TextureId, k: f32) {
    let n = r.size() / (4.0 * k.max(0.5));
    let mut s = RectShape::filled(
        r,
        CornerRadius::same(corner.clamp(0.0, 250.0) as u8),
        Color32::WHITE,
    );
    s.brush = Some(Arc::new(egui::epaint::Brush {
        fill_texture_id: id,
        uv: Rect::from_min_size(Pos2::ZERO, n),
    }));
    p.add(s);
    let mut ink = Ink::new(p.ctx().pixels_per_point());
    let top = Rect::from_min_size(
        r.min + vec2(corner * 0.5, 0.0),
        vec2(r.width() - corner, 6.0 * k),
    );
    ink.fill(
        &Path::rect(top),
        Paint::down(top, rgba(0x00_0000, 0.6), rgba(0x00_0000, 0.0)),
    );
    ink.stroke(
        &Path::rounded(r.shrink(0.5 * k), corner),
        1.0 * k,
        rgba(0xff_ffff, 0.14),
    );
    ink.paint(p);
}

/// Text on one line, cut at `w`.
#[allow(clippy::too_many_arguments)]
pub fn line(
    p: &Painter,
    at: Pos2,
    a: Align2,
    t: &str,
    face: Face,
    size: f32,
    w: f32,
    c: Color32,
) -> Rect {
    text::put_fit(p, at, a, t, face, size, size, w, c)
}

/// `t` cut in its middle until it is at most `w` wide, so a file keeps its ending.
pub fn middle(p: &Painter, t: &str, face: Face, size: f32, w: f32) -> String {
    if text::width(p, t, face, size) <= w {
        return t.to_owned();
    }
    let (mut lo, mut hi) = (4, t.chars().count().max(4));
    while lo < hi {
        let mid = usize::midpoint(lo, hi + 1);
        if text::width(p, &super::plan::shorten(t, mid), face, size) <= w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    super::plan::shorten(t, lo)
}

/// Meshes kept until what they show changes.
#[derive(Default)]
pub struct Keep {
    all: HashMap<&'static str, (u64, Arc<Mesh>)>,
}

/// A number for what a kept mesh depends on.
pub fn key(of: &impl std::hash::Hash) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    of.hash(&mut h);
    h.finish()
}

/// A rectangle as something to hash.
pub fn bits(r: Rect) -> [i32; 4] {
    [r.left(), r.top(), r.width(), r.height()].map(|v| (v * 16.0) as i32)
}

impl Keep {
    pub fn get(
        &mut self,
        name: &'static str,
        key: u64,
        p: &Painter,
        draw: impl FnOnce(&mut Ink),
    ) -> Arc<Mesh> {
        if let Some((k, m)) = self.all.get(name)
            && *k == key
        {
            return m.clone();
        }
        let mut ink = Ink::new(p.ctx().pixels_per_point());
        draw(&mut ink);
        let m = ink.into_mesh();
        self.all.insert(name, (key, m.clone()));
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIT: Fit = Fit {
        face: BLACK,
        max: 46.0,
        min: 22.0,
        lead: 1.0,
        gap: -0.02,
        rows: 2,
    };

    #[test]
    fn a_word_of_any_length_is_set_without_keeping_much() {
        let mut words = Words::default();
        for (n, before) in [(1_000, ""), (1_000_000, ""), (1_000_000, "Edit ")] {
            let long = before.to_owned() + &"W".repeat(n);
            let set = words.set(&long, vec2(400.0, 90.0), &FIT);
            let kept: usize = words.letters.values().map(|l| l.path.segs.len()).sum();
            assert!(kept < 10_000, "{n} letters: {kept} pieces of outline kept");
            assert!(set.cut && set.lines.len() <= 2, "{:?}", set.lines);
            let last = set.lines.last().unwrap();
            assert!(last.ends_with('\u{2026}'), "{last}");
            for l in &set.lines {
                let wide: f32 = l.chars().map(|c| words.width(c, &FIT)).sum();
                assert!(wide * set.size <= 400.0, "{l} is too wide");
            }
        }
        // Many different letters are let go again.
        let many: String = ('!'..'\u{3000}').collect();
        words.set(&many, vec2(1.0e6, 90.0), &FIT);
        assert!(words.letters.len() <= LETTERS);
    }

    #[test]
    fn what_fits_stays_whole_and_the_rest_ends_with_an_ellipsis() {
        let mut words = Words::default();
        let mut set = |t: &str, w: f32| {
            let s = words.set(t, vec2(w, 60.0), &FIT);
            (s.lines.join("|"), s.cut)
        };
        assert_eq!(set("Edit the menu", 900.0), ("Edit the menu".into(), false));
        assert_eq!(
            set("Edit the menu and then all of the pages", 160.0),
            ("Edit the menu|and then all\u{2026}".into(), true)
        );
    }
}
