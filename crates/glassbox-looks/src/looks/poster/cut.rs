//! Scissors and paper: everything a poster is made of ends up as triangles in one texture (a page
//! of dots of every size, with a white corner for plain colour), so posters can be kept, moved,
//! wiped in and ripped apart as they are.

use std::collections::HashMap;
use std::sync::Arc;

use egui::epaint::Vertex;
use egui::{
    Color32, ColorImage, Mesh, Pos2, Rect, TextureHandle, TextureId, TextureOptions, Ui, Vec2,
    pos2, vec2,
};

use super::letters::{self, Hand, count};
use crate::kit::{Affine, Face, Ink, Path, Rule, ease, fade, mix, text};

/// A point in poster units.
pub type P = (f32, f32);

/// The inks of a set of posters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Inks {
    /// The dark one.
    pub k: Color32,
    /// The bright one.
    pub y: Color32,
    /// Paper.
    pub w: Color32,
    /// Only for "Needs you".
    pub r: Color32,
}

/// The same scattered numbers every time for the same seed.
pub struct Rng(u32);

impl Rng {
    pub fn new(seed: u32) -> Rng {
        Rng(seed)
    }
    pub fn next(&mut self) -> f32 {
        let s = self.0;
        self.0 = (s ^ (s >> 15))
            .wrapping_mul(1 | s)
            .wrapping_add(0x6D2B_79F5);
        let v = self.0 ^ (self.0 >> 14);
        #[allow(clippy::cast_precision_loss)]
        let v = (v >> 8) as f32 / 16_777_216.0;
        v
    }
    /// -0.5..0.5.
    pub fn off(&mut self) -> f32 {
        self.next() - 0.5
    }
}

/// A torn line from `a` to `b`: it wanders up to about `amp` to either side, in pieces of `step`.
pub fn rag(a: P, b: P, amp: f32, seed: u32, step: f32) -> Vec<P> {
    let mut r = Rng::new(seed.wrapping_mul(7919).wrapping_add(13));
    let d = vec2(b.0 - a.0, b.1 - a.1);
    let len = d.length().max(0.01);
    let n = -d.rot90() / len;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let pieces = ((len / step.max(0.5)) as usize).clamp(2, 400);
    let mut wander = 0.0;
    (0..=pieces)
        .map(|i| {
            wander = wander * 0.82 + r.off() * 0.9;
            let e = (count(i) / 2.0).min(count(pieces - i) / 2.0).min(1.0);
            let o = (wander * amp + r.off() * amp * 0.55) * e;
            let p = ((count(i) + r.off() * 0.6 * e) / count(pieces)).clamp(0.0, 1.0);
            (a.0 + d.x * p + n.x * o, a.1 + d.y * p + n.y * o)
        })
        .collect()
}

/// A sheet of paper with torn edges.
pub fn torn(r: Rect, amp: f32, seed: u32, step: f32) -> Vec<P> {
    let c = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
    ]
    .map(|p| (p.x, p.y));
    let mut out = Vec::new();
    for i in 0..4u32 {
        let (a, b) = (c[i as usize], c[(i as usize + 1) % 4]);
        out.extend(rag(a, b, amp, seed + i, step));
    }
    out
}

/// A star cut by hand.
pub fn star(c: P, outer: f32, inner: f32, n: usize, turn: f32, seed: u32) -> Vec<P> {
    let mut r = Rng::new(seed * 31 + 5);
    (0..n * 2)
        .map(|i| {
            let a = turn + count(i) * std::f32::consts::PI / count(n);
            let q = if i % 2 == 1 { inner } else { outer } * (1.0 + r.off() * 0.16);
            (c.0 + a.cos() * q, c.1 + a.sin() * q)
        })
        .collect()
}

/// A round cut by hand.
pub fn disc(c: P, radius: f32, n: usize) -> Vec<P> {
    let mut r = Rng::new(202);
    (0..n)
        .map(|i| {
            let a = count(i) / count(n) * std::f32::consts::TAU;
            let k = radius * (1.0 + r.off() * 0.012);
            (c.0 + a.cos() * k, c.1 + a.sin() * k)
        })
        .collect()
}

/// A four-sided shape: left edge (x, top, bottom), right edge (x, top, bottom).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    pub l: (f32, f32, f32),
    pub r: (f32, f32, f32),
}

impl Quad {
    pub fn new(l: (f32, f32, f32), r: (f32, f32, f32)) -> Quad {
        Quad { l, r }
    }
    pub fn w(&self) -> f32 {
        self.r.0 - self.l.0
    }
    pub fn h(&self) -> f32 {
        (self.l.2 - self.l.1 + self.r.2 - self.r.1) / 2.0
    }
    /// The part between `a` and `b` of its height.
    pub fn part(&self, a: f32, b: f32) -> Quad {
        let f = |(x, t, u): (f32, f32, f32)| (x, mix(t, u, a), mix(t, u, b));
        Quad {
            l: f(self.l),
            r: f(self.r),
        }
    }
    /// Its right edge moved to `x`.
    pub fn until(&self, x: f32) -> Quad {
        let t = (x - self.l.0) / self.w().max(0.01);
        Quad {
            l: self.l,
            r: (x, mix(self.l.1, self.r.1, t), mix(self.l.2, self.r.2, t)),
        }
    }
    /// Leans to the right at the top and to the left at the bottom.
    pub fn corners(&self, lean: f32) -> [P; 4] {
        let (l, r) = (self.l, self.r);
        [
            (l.0 + lean, l.1),
            (r.0 + lean, r.1),
            (r.0 - lean, r.2),
            (l.0 - lean, l.2),
        ]
    }
}

/// True perspective: where a point of the unit square lands in the shape `c` (top left, top
/// right, bottom right, bottom left).
fn warp(c: [P; 4]) -> impl Fn(f32, f32) -> Pos2 {
    let [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] = c;
    let (a1, a2, b1, b2) = (x1 - x2, x3 - x2, y1 - y2, y3 - y2);
    let (sx, sy) = (x0 - x1 + x2 - x3, y0 - y1 + y2 - y3);
    let d = a1 * b2 - b1 * a2;
    let d = if d.abs() < 1.0e-4 { 1.0e-4 } else { d };
    let (g, h) = ((sx * b2 - sy * a2) / d, (a1 * sy - b1 * sx) / d);
    let (a, b) = (x1 - x0 + g * x1, x3 - x0 + h * x3);
    let (dd, e) = (y1 - y0 + g * y1, y3 - y0 + h * y3);
    move |u, v| {
        let w = (g * u + h * v + 1.0).max(0.05);
        pos2((a * u + b * v + x0) / w, (dd * u + e * v + y0) / w)
    }
}

/// Dots of every size on one small texture; its first corner is plain white.
pub struct Dots {
    texture: TextureHandle,
    /// Radius in pixels, and where its disc lies (centre, in texture coordinates).
    sizes: Vec<(f32, Pos2)>,
}

const DOTS_W: usize = 256;
const DOTS_H: usize = 104;
/// Empty pixels around a disc.
const PAD: f32 = 1.5;

impl Dots {
    pub fn new(ui: &Ui) -> Dots {
        let radii = [
            30.0, 25.0, 20.5, 17.0, 14.0, 11.5, 9.5, 8.0, 6.7, 5.6, 4.7, 3.9, 3.2, 2.6, 2.1, 1.7,
            1.3, 1.0,
        ];
        let mut image = ColorImage::filled([DOTS_W, DOTS_H], Color32::TRANSPARENT);
        let mut sizes = Vec::new();
        let (mut x, mut y, mut row) = (4.0_f32, 0.0_f32, 0.0_f32);
        #[allow(clippy::cast_precision_loss)]
        for r in radii {
            let side = (2.0 * (r + PAD)).ceil();
            if x + side > DOTS_W as f32 {
                (x, y, row) = (0.0, y + row, 0.0);
            }
            sizes.push((r, pos2(x + side / 2.0, y + side / 2.0)));
            x += side;
            row = row.max(side);
        }
        for (i, p) in image.pixels_mut().iter_mut().enumerate() {
            let (px, py) = (count(i % DOTS_W) + 0.5, count(i / DOTS_W) + 0.5);
            let a = sizes
                .iter()
                .map(|(r, c)| r + 0.5 - (pos2(px, py) - *c).length())
                .fold(0.0, f32::max);
            let a = if px < 3.0 && py < 3.0 {
                1.0
            } else {
                a.min(1.0)
            };
            *p = Color32::WHITE.gamma_multiply(a);
        }
        for s in &mut sizes {
            #[allow(clippy::cast_precision_loss)]
            let to = vec2(DOTS_W as f32, DOTS_H as f32);
            s.1 = (s.1.to_vec2() / to).to_pos2();
        }
        Dots {
            texture: ui
                .ctx()
                .load_texture("poster-dots", image, TextureOptions::LINEAR),
            sizes,
        }
    }
    pub fn id(&self) -> TextureId {
        self.texture.id()
    }
    /// Adds a dot of `r` points at `at`.
    fn put(&self, m: &mut Mesh, at: Pos2, r: f32, ppp: f32, c: Color32) {
        let want = r * ppp;
        let (own, uv) = self
            .sizes
            .iter()
            .rev()
            .find(|(s, _)| *s >= want * 0.98)
            .or(self.sizes.first())
            .copied()
            .unwrap_or((1.0, Pos2::ZERO));
        let half = (own + PAD) * r / own;
        #[allow(clippy::cast_precision_loss)]
        let half_uv = vec2((own + PAD) / DOTS_W as f32, (own + PAD) / DOTS_H as f32);
        #[allow(clippy::cast_possible_truncation)]
        let base = m.vertices.len() as u32;
        for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            m.vertices.push(Vertex {
                pos: at + vec2(sx, sy) * half,
                uv: uv + vec2(sx * half_uv.x, sy * half_uv.y),
                color: c,
            });
        }
        m.indices.extend([0, 1, 2, 0, 2, 3].map(|i| i + base));
    }
}

/// Adds `b` to `a` (they share the texture, whatever `b` says).
pub fn append(a: &mut Mesh, b: &Mesh) {
    #[allow(clippy::cast_possible_truncation)]
    let base = a.vertices.len() as u32;
    a.vertices.extend_from_slice(&b.vertices);
    a.indices.extend(b.indices.iter().map(|i| i + base));
}

/// Draws with scissors: shapes in poster units, in order, into one mesh.
pub struct Pen<'a> {
    dots: &'a Dots,
    print_dots: bool,
    ink: Ink,
    mesh: Mesh,
    /// Poster units to points.
    pub m: Affine,
    pub ppp: f32,
}

impl<'a> Pen<'a> {
    pub fn new(dots: &'a Dots, print_dots: bool, m: Affine, ppp: f32) -> Pen<'a> {
        Pen {
            dots,
            print_dots,
            ink: Ink::new(ppp),
            mesh: Mesh::with_texture(dots.id()),
            m,
            ppp,
        }
    }
    fn flush(&mut self) {
        if !self.ink.is_empty() {
            let ink = std::mem::replace(&mut self.ink, Ink::new(self.ppp));
            append(&mut self.mesh, &ink.into_mesh());
        }
    }
    /// An empty one with the same setting.
    pub fn new_like(other: &Pen<'a>) -> Pen<'a> {
        Pen::new(other.dots, other.print_dots, other.m, other.ppp)
    }
    /// Adds a finished mesh (in points).
    pub fn paste(&mut self, m: &Mesh) {
        self.flush();
        append(&mut self.mesh, m);
    }
    pub fn done(mut self) -> Arc<Mesh> {
        self.flush();
        Arc::new(self.mesh)
    }
    /// Points per unit.
    pub fn k(&self) -> f32 {
        vec2(self.m.a, self.m.b).length()
    }
    /// Draws `f` moved by `m` (in units) first.
    pub fn with(&mut self, m: Affine, f: impl FnOnce(&mut Pen)) {
        let old = self.m;
        self.m = m.then(old);
        f(self);
        self.m = old;
    }
    fn at(&self, p: P) -> Pos2 {
        self.m.apply(pos2(p.0, p.1))
    }
    pub fn poly(&mut self, pts: &[P], c: Color32) {
        let pts: Vec<Pos2> = pts.iter().map(|p| self.at(*p)).collect();
        self.ink.fill(&Path::poly(&pts, true), c);
    }
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Color32) {
        self.poly(&[(x, y), (x + w, y), (x + w, y + h), (x, y + h)], c);
    }
    pub fn path(&mut self, p: &Path, c: Color32, rule: Rule) {
        self.ink.fill_rule(&p.transform(&self.m), c, rule);
    }
    /// A line of `width` units with sharp corners.
    pub fn line(&mut self, pts: &[P], closed: bool, width: f32, c: Color32) {
        let pts: Vec<Pos2> = pts.iter().map(|p| self.at(*p)).collect();
        let w = (width * self.k()).max(1.0 / self.ppp);
        self.ink.stroke_flat(&Path::poly(&pts, closed), w, c);
    }
    /// A smooth line.
    pub fn curve(&mut self, p: &Path, width: f32, c: Color32) {
        let w = width * self.k();
        self.ink.stroke_flat(&p.transform(&self.m), w, c);
    }
    pub fn dashes(&mut self, a: P, b: P, width: f32, on: f32, gap: f32, c: Color32) {
        let k = self.k();
        let p = Path::poly(&[self.at(a), self.at(b)], false);
        self.ink
            .dash(&p, width * k, (on * k, gap * k), 0.0, c, false);
    }
    /// A paper shape with a solid shadow `by` away.
    pub fn slab(&mut self, pts: &[P], by: P, c: Color32, shadow: Color32) {
        let moved: Vec<P> = pts.iter().map(|p| (p.0 + by.0, p.1 + by.1)).collect();
        self.poly(&moved, shadow);
        self.poly(pts, c);
    }
    /// Printed dots over `area`: a grid of `cell` turned by `deg`, each as big as `size` says
    /// (0..=1) for its place.
    pub fn dots(
        &mut self,
        area: Rect,
        cell: f32,
        deg: f32,
        c: Color32,
        size: impl Fn(f32, f32) -> f32,
    ) {
        if !self.print_dots {
            return;
        }
        self.flush();
        let (s, co) = deg.to_radians().sin_cos();
        let k = self.k();
        let reach = (area.width() + area.height()) * 0.5 / cell + 2.0;
        #[allow(clippy::cast_possible_truncation)]
        let n = reach.clamp(1.0, 260.0) as i32;
        let mid = area.center();
        // Whole steps from a fixed origin, so nothing shifts when the area changes.
        let (ox, oy) = (
            (mid.x * co + mid.y * s) / cell,
            (mid.y * co - mid.x * s) / cell,
        );
        let (ox, oy) = (ox.round(), oy.round());
        for i in -n..=n {
            for j in -n..=n {
                #[allow(clippy::cast_precision_loss)]
                let (u, v) = ((i as f32 + ox) * cell, (j as f32 + oy) * cell);
                let (x, y) = (u * co - v * s, u * s + v * co);
                if x < area.left() - cell
                    || x > area.right() + cell
                    || y < area.top() - cell
                    || y > area.bottom() + cell
                {
                    continue;
                }
                let r = size(x, y).clamp(0.0, 1.0) * cell * 0.74;
                if r < 0.7 {
                    continue;
                }
                let at = self.at((x, y));
                self.dots.put(&mut self.mesh, at, r * k, self.ppp, c);
            }
        }
    }
    /// A word filling `q`, all at once (small signs; posters use [`Board::word`]).
    pub fn word(&mut self, text: &str, hand: Hand, q: &Quad, c: Color32) {
        let w = letters::word(&letters::loud(text), hand);
        let f = warp(q.corners(0.0));
        // Soft edges make small letters fat: take that off again, or their holes close.
        let small = if q.h() * self.k() * self.ppp < 90.0 {
            0.42 / (self.k() * self.ppp)
        } else {
            0.0
        };
        for l in &w.letters {
            let mut p = Path::new();
            let shapes: Vec<Vec<Pos2>> = l
                .shapes
                .iter()
                .map(|s| s.iter().map(|v| f(l.x + v.x * l.w, v.y)).collect())
                .collect();
            for (i, s) in shapes.iter().enumerate() {
                let hole = shapes
                    .iter()
                    .enumerate()
                    .any(|(j, o)| j != i && inside(o, s[0]) && area(o).abs() > area(s).abs());
                p.add(&Path::poly(
                    &grown(s, if hole { small } else { -small }),
                    true,
                ));
            }
            self.path(&p, c, w.rule);
        }
    }
    /// Words in the printed face with their baseline starting at `at`. Returns their width.
    pub fn print(&mut self, words: &text::Letters, at: P, c: Color32) {
        let m = Affine::shift(vec2(at.0, at.1)).then(self.m);
        self.ink.fill(&words.path.transform(&m), c);
    }
    /// The outline a poster letter gets, grown by `by` units, and pushed back by `deep` as a
    /// solid block: only what lies outside the letter, except the first call with `whole`.
    fn rim(&mut self, pts: &[Pos2], by: f32, deep: Vec2, whole: bool, c: Color32) {
        let n = pts.len();
        if n < 3 {
            return;
        }
        let area = area(pts);
        let grown = grown(pts, by);
        let mut path = Path::new();
        // Every piece the same way round, so overlaps never cancel out.
        let mut quad = |q: [Pos2; 4]| {
            let a: f32 = (0..4)
                .map(|i| q[i].x * q[(i + 1) % 4].y - q[(i + 1) % 4].x * q[i].y)
                .sum();
            let mut q = q;
            if a < 0.0 {
                q.reverse();
            }
            path.add(&Path::poly(&q, true));
        };
        for i in 0..n {
            let j = (i + 1) % n;
            quad([pts[i], pts[j], grown[j], grown[i]]);
            if deep != Vec2::ZERO {
                quad([grown[i], grown[j], grown[j] + deep, grown[i] + deep]);
            }
        }
        if whole {
            let mut p = pts.to_vec();
            if area < 0.0 {
                p.reverse();
            }
            path.add(&Path::poly(&p, true));
            if deep != Vec2::ZERO {
                let moved: Vec<Pos2> = p.iter().map(|q| *q + deep).collect();
                path.add(&Path::poly(&moved, true));
            }
        }
        self.ink.fill(&path, c);
    }
}

/// How a word is printed.
#[derive(Clone, Copy)]
pub struct Print {
    pub fill: Color32,
    /// A rim of this many units in this colour.
    pub edge: Option<(f32, Color32)>,
    /// How far back the letters stand out from the paper.
    pub deep: Option<(P, Color32)>,
    /// Dots printed on the letters.
    pub tone: Option<Tone>,
    /// Leans letters forward (units at the top).
    pub lean: f32,
    /// How unevenly the letters were pasted (radians).
    pub loose: f32,
}

impl Print {
    pub fn flat(fill: Color32) -> Print {
        Print {
            fill,
            edge: None,
            deep: None,
            tone: None,
            lean: 0.0,
            loose: 0.02,
        }
    }
}

/// Dots inside letters: they grow from `from` to `to` (units of y, at the left edge; `slope` is
/// how y changes with x).
#[derive(Clone, Copy)]
pub struct Tone {
    pub ink: Color32,
    pub cell: f32,
    pub from: f32,
    pub to: f32,
    pub slope: f32,
    pub most: f32,
}

/// Where letters come from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Enter {
    /// Slapped on from above the paper.
    Air,
    Left,
    Right,
    Top,
}

/// How hard posters land.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slam {
    Hard,
    Soft,
    Off,
}

/// The way a poster is pulled over the last one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pull {
    Right,
    Left,
    Up,
    Down,
}

/// A letter pasted on, with the point it turns about.
struct Pasted {
    mesh: Mesh,
    mid: Pos2,
    spin: f32,
}

enum Kept {
    Still(Arc<Mesh>),
    Letters(Vec<Pasted>, Option<Arc<Mesh>>),
}

/// Meshes of a poster that did not change since the last frame.
#[derive(Default)]
pub struct Keep {
    parts: HashMap<u32, Kept>,
    /// How words were broken into lines, and how wide a strip came out.
    pub lines: HashMap<u32, Vec<String>>,
    pub wide: HashMap<u32, f32>,
}

impl Keep {
    pub fn clear(&mut self) {
        self.parts.clear();
        self.lines.clear();
        self.wide.clear();
    }
}

/// A poster being put up: collects its parts in order, moving those that still move.
pub struct Board<'a> {
    pub ink: Inks,
    pub print_dots: bool,
    pub hand: Hand,
    pub tilt: f32,
    pub slam: Slam,
    /// Its size in units.
    pub w: f32,
    pub h: f32,
    /// Seconds since it went up.
    pub age: f32,
    /// How large torn edges are (smaller on small posters).
    pub fine: f32,
    m: Affine,
    ppp: f32,
    dots: &'a Dots,
    pub keep: &'a mut Keep,
    wipe: Option<(Pos2, Vec2, Arc<Mesh>)>,
    pub out: Vec<Arc<Mesh>>,
    /// Words that cannot be cut out (another script): printed on strips over the poster.
    pub notes: Vec<Note>,
}

/// A strip of paper with ordinary text on it.
#[derive(Clone, Debug)]
pub struct Note {
    /// Where it may lie, in units.
    pub area: Rect,
    pub text: String,
    /// Letter height in units, at most.
    pub size: f32,
    pub rows: usize,
    pub paper: Color32,
    pub ink: Color32,
    /// Seconds after the poster went up.
    pub delay: f32,
}

/// What a [`Board`] is set up with.
#[derive(Clone, Copy)]
pub struct Setup {
    pub ink: Inks,
    pub print_dots: bool,
    pub hand: Hand,
    pub tilt: f32,
    pub slam: Slam,
    pub ppp: f32,
}

impl<'a> Board<'a> {
    /// `at`: its corner in points; `u`: points per unit.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        s: &Setup,
        dots: &'a Dots,
        keep: &'a mut Keep,
        rect: Rect,
        u: f32,
        age: f32,
    ) -> Board<'a> {
        Board {
            ink: s.ink,
            print_dots: s.print_dots,
            hand: s.hand,
            tilt: s.tilt,
            slam: s.slam,
            w: rect.width() / u,
            h: rect.height() / u,
            age: if s.slam == Slam::Off { 99.0 } else { age },
            fine: 1.0,
            m: Affine::scale(u, u).then(Affine::shift(rect.min.to_vec2())),
            ppp: s.ppp,
            dots,
            keep,
            wipe: None,
            out: Vec::new(),
            notes: Vec::new(),
        }
    }
    pub fn pen(&self) -> Pen<'a> {
        Pen::new(self.dots, self.print_dots, self.m, self.ppp)
    }
    pub fn k(&self) -> f32 {
        self.m.a
    }
    /// The heights of a slanted edge at the poster's left and right, flattened as the user likes.
    pub fn slant(&self, l: f32, r: f32) -> (f32, f32) {
        let mid = (l + r) / 2.0;
        (mix(mid, l, self.tilt), mix(mid, r, self.tilt))
    }
    /// A slanted band across the whole poster and a bit beyond: tops and bottoms at the left and
    /// the right.
    pub fn band(&self, l: (f32, f32), r: (f32, f32)) -> [P; 4] {
        let ((lt, rt), (lb, rb)) = (self.slant(l.0, r.0), self.slant(l.1, r.1));
        [
            (-20.0, lt),
            (self.w + 30.0, rt),
            (self.w + 30.0, rb),
            (-20.0, lb),
        ]
    }
    /// A shape for letters with the poster's slant: `x0..x1`, with its top and bottom given where
    /// the poster begins and ends.
    pub fn quad(&self, x0: f32, x1: f32, l: (f32, f32), r: (f32, f32)) -> Quad {
        let ((lt, rt), (lb, rb)) = (self.slant(l.0, r.0), self.slant(l.1, r.1));
        let at = |x: f32| {
            let t = x / self.w.max(1.0);
            (x, mix(lt, rt, t), mix(lb, rb, t))
        };
        Quad::new(at(x0), at(x1))
    }
    /// A place of the poster in points.
    pub fn point(&self, p: P) -> Pos2 {
        self.m.apply(pos2(p.0, p.1))
    }
    pub fn all(&self) -> Rect {
        Rect::from_min_size(Pos2::ZERO, vec2(self.w, self.h))
    }

    fn emit(&mut self, m: Arc<Mesh>) {
        if m.indices.is_empty() {
            return;
        }
        match &self.wipe {
            Some((at, n, _)) => {
                let cut = cut_half(&m, *at, *n);
                self.out.push(Arc::new(cut));
            }
            None => self.out.push(m),
        }
    }
    fn kept(&mut self, id: u32, draw: impl FnOnce(&mut Pen)) -> Arc<Mesh> {
        if let Some(Kept::Still(m)) = self.keep.parts.get(&id) {
            return m.clone();
        }
        let mut p = self.pen();
        draw(&mut p);
        let m = p.done();
        self.keep.parts.insert(id, Kept::Still(m.clone()));
        m
    }
    /// A part that never changes while this poster is up.
    pub fn still(&mut self, id: u32, draw: impl FnOnce(&mut Pen)) {
        let m = self.kept(id, draw);
        self.emit(m);
    }
    /// A still part that is moved by `by` units.
    pub fn moved(&mut self, id: u32, by: P, draw: impl FnOnce(&mut Pen)) {
        let m = self.kept(id, draw);
        if by == (0.0, 0.0) {
            self.emit(m);
        } else {
            let mut m = (*m).clone();
            m.translate(vec2(by.0, by.1) * self.k());
            self.emit(Arc::new(m));
        }
    }
    /// A still part turned by `angle` about `at`.
    pub fn turned(&mut self, id: u32, angle: f32, at: P, draw: impl FnOnce(&mut Pen)) {
        let mut m = (*self.kept(id, draw)).clone();
        m.rotate(
            egui::emath::Rot2::from_angle(angle),
            self.m.apply(pos2(at.0, at.1)),
        );
        self.emit(Arc::new(m));
    }
    /// A still part, for [`Board::half`] or a stamp of one's own.
    pub fn piece(&mut self, id: u32, draw: impl FnOnce(&mut Pen)) -> Arc<Mesh> {
        self.kept(id, draw)
    }
    /// A mesh of its own making, in points.
    pub fn mesh(&mut self, m: Mesh) {
        self.emit(Arc::new(m));
    }
    /// Another poster of the same size, finished, ripped in two along `a` to `b` (once: it is
    /// kept). The upper half comes first. The torn edges show white paper.
    pub fn ripped(&mut self, id: u32, a: P, b: P, draw: impl FnOnce(&mut Board)) -> [Arc<Mesh>; 2] {
        if let (Some(Kept::Still(u)), Some(Kept::Still(d))) =
            (self.keep.parts.get(&id), self.keep.parts.get(&(id + 1)))
        {
            return [u.clone(), d.clone()];
        }
        let mut keep = Keep::default();
        let mut other = Board {
            age: 99.0,
            wipe: None,
            out: Vec::new(),
            notes: Vec::new(),
            keep: &mut keep,
            ..*self
        };
        draw(&mut other);
        let mut whole = Mesh::with_texture(self.dots.id());
        for m in &other.out {
            append(&mut whole, m);
        }
        let d = vec2(b.0 - a.0, b.1 - a.1).normalized();
        let down = -d.rot90();
        let line = rag(a, b, 21.0, 12, 13.0);
        let halves = [-1.0_f32, 1.0].map(|side| {
            let n = down * side;
            let at = self.m.apply(pos2(a.0 + n.x * 7.0, a.1 + n.y * 7.0));
            let mut m = Mesh::with_texture(self.dots.id());
            let mut pen = self.pen();
            let inner = rag(
                (a.0 + n.x * 13.0, a.1 + n.y * 13.0),
                (b.0 + n.x * 13.0, b.1 + n.y * 13.0),
                15.0,
                if side < 0.0 { 31 } else { 47 },
                11.0,
            );
            let mut strip = line.clone();
            strip.extend(inner.iter().rev());
            let shade: Vec<P> = strip.iter().map(|p| (p.0 + 5.0, p.1 + 9.0)).collect();
            pen.poly(&shade, self.ink.k);
            append(&mut m, &pen.done());
            append(&mut m, &cut_half(&whole, at, n));
            let mut pen = self.pen();
            pen.poly(&strip, self.ink.w);
            append(&mut m, &pen.done());
            Arc::new(m)
        });
        for (i, h) in halves.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            self.keep
                .parts
                .insert(id + i as u32, Kept::Still(h.clone()));
        }
        halves
    }
    /// One of those halves, moved by `by` units and turned about `about`.
    pub fn half(&mut self, m: &Arc<Mesh>, by: P, angle: f32, about: P) {
        let mut m = (**m).clone();
        m.rotate(
            egui::emath::Rot2::from_angle(angle),
            self.m.apply(pos2(about.0, about.1)),
        );
        m.translate(vec2(by.0, by.1) * self.k());
        self.emit(Arc::new(m));
    }
    /// A part drawn anew every time.
    pub fn live(&mut self, draw: impl FnOnce(&mut Pen)) {
        let mut p = self.pen();
        draw(&mut p);
        self.emit(p.done());
    }
    /// How far a move is that starts after `delay` and takes `dur`: 0..=1, a little over at the
    /// end when posters land hard.
    pub fn land(&self, delay: f32, dur: f32, over: f32) -> f32 {
        land(self.slam, self.age, delay, dur, over)
    }
    /// The same without going over.
    pub fn go(&self, delay: f32, dur: f32) -> f32 {
        go(self.slam, self.age, delay, dur)
    }

    /// A word in big letters filling `q`; they land one after another from `delay` on.
    #[allow(clippy::too_many_arguments)]
    pub fn word(
        &mut self,
        id: u32,
        text: &str,
        q: &Quad,
        print: &Print,
        from: Enter,
        delay: f32,
        gap: f32,
    ) {
        // Letters are cut when the first of them starts to fall, not all in the frame in which a new
        // poster is put up.
        let wait = delay + if self.slam == Slam::Soft { 0.2 } else { 0.0 };
        if self.slam != Slam::Off && self.age <= wait {
            return;
        }
        if !matches!(self.keep.parts.get(&id), Some(Kept::Letters(..))) {
            let l = self.paste(id, text, q, print);
            self.keep.parts.insert(id, Kept::Letters(l, None));
        }
        let (slam, age, k) = (self.slam, self.age, self.k());
        let Some(Kept::Letters(l, whole)) = self.keep.parts.get_mut(&id) else {
            return;
        };
        let dur = 0.26;
        // Letters that fade in wait until the last poster is gone.
        let delay = if slam == Slam::Soft {
            delay + 0.2
        } else {
            delay
        };
        // However long the word, it is up in about half a second.
        let gap = gap.min(0.34 / count(l.len()).max(1.0));
        if slam == Slam::Off || age >= delay + gap * count(l.len()) + dur {
            let m = whole.get_or_insert_with(|| {
                let mut m = Mesh::with_texture(self.dots.id());
                for x in l.iter() {
                    append(&mut m, &x.mesh);
                }
                Arc::new(m)
            });
            let m = m.clone();
            self.emit(m);
            return;
        }
        let mut m = Mesh::with_texture(self.dots.id());
        for (i, x) in l.iter().enumerate() {
            let start = delay + gap * count(i);
            if age <= start {
                continue;
            }
            let off = 1.0 - land(slam, age, start, dur, 1.4);
            #[allow(clippy::cast_possible_truncation)]
            let base = m.vertices.len() as u32;
            append(&mut m, &x.mesh);
            if off == 0.0 {
                continue;
            }
            let soft = if slam == Slam::Soft { 0.35 } else { 1.0 };
            let (mut scale, mut turn, mut by) = (1.0, 0.0, Vec2::ZERO);
            match from {
                Enter::Air => {
                    scale = 1.0 + off * 1.7 * soft;
                    turn = off * x.spin * 0.9 * soft;
                }
                Enter::Left => by.x = -off * 900.0 * soft,
                Enter::Right => by.x = off * 900.0 * soft,
                Enter::Top => {
                    by.y = -off * 520.0 * soft;
                    turn = off * x.spin * 1.4 * soft;
                }
            }
            // Fades in with a soft landing instead of being thrown at the wall.
            let seen = if slam == Slam::Soft { 1.0 - off } else { 1.0 };
            let (s, c) = turn.sin_cos();
            for v in &mut m.vertices[base as usize..] {
                let d = (v.pos - x.mid) * scale;
                v.pos = x.mid + vec2(d.x * c - d.y * s, d.x * s + d.y * c) + by * k;
                if seen < 1.0 {
                    v.color = fade(v.color, seen);
                }
            }
        }
        self.emit(Arc::new(m));
    }

    fn paste(&self, id: u32, text: &str, q: &Quad, o: &Print) -> Vec<Pasted> {
        let word = letters::word(text, self.hand);
        let f = warp(q.corners(o.lean));
        let mut r = Rng::new(
            id.wrapping_mul(977)
                .wrapping_add(7 + word.letters.len() as u32),
        );
        let mut out = Vec::new();
        for l in &word.letters {
            let (tilt, spin) = (r.off() * o.loose, r.off());
            if l.shapes.is_empty() {
                continue;
            }
            let mid = f(l.x + l.w / 2.0, 0.5);
            let (s, c) = tilt.sin_cos();
            let mut pen = self.pen();
            let shapes: Vec<Vec<Pos2>> = l
                .shapes
                .iter()
                .map(|p| {
                    p.iter()
                        .map(|v| {
                            let d = f(l.x + v.x * l.w, v.y) - mid;
                            pen.m
                                .apply(mid + vec2(d.x * c - d.y * s, d.x * s + d.y * c))
                        })
                        .collect()
                })
                .collect();
            let k = self.k();
            // Holes keep the rim's colour, so only outlines that hold no other get one.
            let outer = |i: usize| {
                !shapes.iter().enumerate().any(|(j, p)| {
                    j != i && inside(p, shapes[i][0]) && area(p).abs() > area(&shapes[i]).abs()
                })
            };
            let mut letter = Path::new();
            for p in &shapes {
                letter.add(&Path::poly(p, true));
            }
            let (rim, rim_ink) = o.edge.map_or((0.0, o.fill), |(w, c)| (w * k / 2.0, c));
            if let Some((by, c)) = o.deep {
                for (i, p) in shapes.iter().enumerate() {
                    if outer(i) {
                        pen.rim(p, rim.max(0.5), vec2(by.0, by.1) * k, true, c);
                    }
                }
            }
            if o.edge.is_some() && o.tone.is_none() {
                for (i, p) in shapes.iter().enumerate() {
                    if outer(i) {
                        pen.rim(p, rim, Vec2::ZERO, true, rim_ink);
                    }
                }
            }
            pen.ink.fill_rule(&letter, o.fill, word.rule);
            if let Some(t) = o.tone {
                let b = Rect::from_points(&shapes.concat());
                let area = Rect::from_min_max(
                    (b.min - vec2(self.m.e, self.m.f)) / k,
                    (b.max - vec2(self.m.e, self.m.f)) / k,
                );
                let m = self.m;
                pen.dots(area, t.cell, 30.0, t.ink, |x, y| {
                    let size = (y - t.from - x * t.slope) / (t.to - t.from) * t.most;
                    if size <= 0.0 || !holds(&shapes, word.rule, m.apply(pos2(x, y))) {
                        0.0
                    } else {
                        size
                    }
                });
            }
            if o.edge.is_some() && o.tone.is_some() {
                // Over the dots that stick out.
                for (i, p) in shapes.iter().enumerate() {
                    if outer(i) {
                        pen.rim(p, rim, Vec2::ZERO, false, rim_ink);
                    } else {
                        pen.ink.fill(&Path::poly(p, true), rim_ink);
                    }
                }
            }
            let mesh = Arc::unwrap_or_clone(pen.done());
            out.push(Pasted {
                mesh,
                mid: self.m.apply(mid),
                spin,
            });
        }
        out
    }

    /// Starts pulling this poster over the last one. Returns whether anything shows yet.
    pub fn pull(&mut self, dir: Pull, seed: u32) -> bool {
        let p = self.go(0.0, 0.42);
        if p >= 1.0 {
            return true;
        }
        if self.age <= 0.0 {
            return false;
        }
        let (w, h) = (self.w, self.h);
        // The leading edge, and which way the new poster lies from it.
        let (a, b) = match dir {
            Pull::Right => {
                let g = mix(-h * 0.5, w + h * 0.4, p);
                ((g + h * 0.28, -20.0), (g - h * 0.18, h + 20.0))
            }
            Pull::Left => {
                let g = mix(w + h * 0.5, -h * 0.4, p);
                ((g - h * 0.22, h + 20.0), (g + h * 0.22, -20.0))
            }
            Pull::Up => {
                let y = mix(h * 1.3, -h * 0.33, p);
                ((-20.0, y + h * 0.13), (w + 20.0, y - h * 0.13))
            }
            Pull::Down => {
                let y = mix(-h * 0.3, h * 1.36, p);
                ((w + 20.0, y - h * 0.13), (-20.0, y + h * 0.13))
            }
        };
        let d = vec2(b.0 - a.0, b.1 - a.1).normalized();
        let inward = -d.rot90();
        let f = self.fine;
        let edge = rag(a, b, 13.0 * f, seed, 9.0 * f);
        let mut strip = edge.clone();
        strip.extend(
            edge.iter()
                .rev()
                .map(|q| (q.0 + inward.x * 28.0 * f, q.1 + inward.y * 28.0 * f)),
        );
        let mut pen = self.pen();
        pen.poly(&strip, self.ink.w);
        let at = self
            .m
            .apply(pos2(a.0 + inward.x * 14.0 * f, a.1 + inward.y * 14.0 * f));
        self.wipe = Some((at, inward, pen.done()));
        true
    }
    /// The rest is not part of the pull.
    pub fn pulled(&mut self) {
        if let Some((_, _, edge)) = self.wipe.take() {
            self.out.push(edge);
        }
    }
}

/// See [`Board::land`].
pub fn land(slam: Slam, age: f32, delay: f32, dur: f32, over: f32) -> f32 {
    let t = ((age - delay) / dur).clamp(0.0, 1.0);
    match slam {
        Slam::Off => 1.0,
        Slam::Soft => ease::out(((age - delay) / (dur * 1.4)).clamp(0.0, 1.0)),
        Slam::Hard if t >= 1.0 => 1.0,
        Slam::Hard => {
            let q = t - 1.0;
            1.0 + q * q * ((over + 1.0) * q + over)
        }
    }
}

/// See [`Board::go`].
pub fn go(slam: Slam, age: f32, delay: f32, dur: f32) -> f32 {
    let t = ((age - delay) / dur).clamp(0.0, 1.0);
    match slam {
        Slam::Off => 1.0,
        Slam::Soft => ease::both(t),
        Slam::Hard => ease::expo(t),
    }
}

/// The outline `pts`, `by` larger all round.
fn grown(pts: &[Pos2], by: f32) -> Vec<Pos2> {
    let n = pts.len();
    if by == 0.0 || n < 3 {
        return pts.to_vec();
    }
    // Outwards depends on which way round the points go.
    let side = if area(pts) > 0.0 { 1.0 } else { -1.0 };
    let normal = |a: Pos2, b: Pos2| (b - a).normalized().rot90() * side;
    (0..n)
        .map(|i| {
            let (u, v) = (
                normal(pts[(i + n - 1) % n], pts[i]),
                normal(pts[i], pts[(i + 1) % n]),
            );
            let m = (u + v).normalized();
            pts[i] + m * (by / m.dot(u).max(0.42))
        })
        .collect()
}

fn area(p: &[Pos2]) -> f32 {
    let n = p.len();
    (0..n)
        .map(|i| p[i].x * p[(i + 1) % n].y - p[(i + 1) % n].x * p[i].y)
        .sum()
}

fn inside(p: &[Pos2], q: Pos2) -> bool {
    let n = p.len();
    let mut on = false;
    for i in 0..n {
        let (a, b) = (p[i], p[(i + 1) % n]);
        if (a.y > q.y) != (b.y > q.y) && q.x < (b.x - a.x) * (q.y - a.y) / (b.y - a.y) + a.x {
            on = !on;
        }
    }
    on
}

/// Whether the filled letter covers `q`.
fn holds(shapes: &[Vec<Pos2>], rule: Rule, q: Pos2) -> bool {
    match rule {
        Rule::EvenOdd => shapes.iter().filter(|p| inside(p, q)).count() % 2 == 1,
        Rule::NonZero => {
            let turns: f32 = shapes
                .iter()
                .filter(|p| inside(p, q))
                .map(|p| area(p).signum())
                .sum();
            turns != 0.0
        }
    }
}

fn between(a: Vertex, b: Vertex, t: f32) -> Vertex {
    Vertex {
        pos: a.pos + (b.pos - a.pos) * t,
        uv: a.uv + (b.uv - a.uv) * t,
        color: a.color.lerp_to_gamma(b.color, t),
    }
}

/// The part of `m` on the side of the line through `at` that `n` points to.
pub fn cut_half(m: &Mesh, at: Pos2, n: Vec2) -> Mesh {
    let side: Vec<f32> = m.vertices.iter().map(|v| (v.pos - at).dot(n)).collect();
    let mut out = Mesh {
        indices: Vec::with_capacity(m.indices.len()),
        vertices: m.vertices.clone(),
        texture_id: m.texture_id,
    };
    for t in m.indices.as_chunks::<3>().0 {
        let d = [
            side[t[0] as usize],
            side[t[1] as usize],
            side[t[2] as usize],
        ];
        let ins = d.iter().filter(|v| **v >= 0.0).count();
        if ins == 3 {
            out.indices.extend_from_slice(t);
        } else if ins > 0 {
            let v = [
                m.vertices[t[0] as usize],
                m.vertices[t[1] as usize],
                m.vertices[t[2] as usize],
            ];
            let mut poly = Vec::with_capacity(4);
            for i in 0..3 {
                let j = (i + 1) % 3;
                if d[i] >= 0.0 {
                    poly.push(v[i]);
                }
                if (d[i] >= 0.0) != (d[j] >= 0.0) {
                    poly.push(between(v[i], v[j], d[i] / (d[i] - d[j])));
                }
            }
            fan(&mut out, &poly);
        }
    }
    out
}

fn fan(out: &mut Mesh, poly: &[Vertex]) {
    if poly.len() < 3 {
        return;
    }
    #[allow(clippy::cast_possible_truncation)]
    let base = out.vertices.len() as u32;
    out.vertices.extend_from_slice(poly);
    #[allow(clippy::cast_possible_truncation)]
    for i in 1..poly.len() as u32 - 1 {
        out.indices.extend([base, base + i, base + i + 1]);
    }
}

/// The part of `m` inside the convex outline `c`.
pub fn cut_convex(m: &Mesh, c: &[Pos2]) -> Mesh {
    let n = c.len();
    let turn = if area(c) > 0.0 { -1.0 } else { 1.0 };
    let edges: Vec<(Pos2, Vec2)> = (0..n)
        .map(|i| (c[i], (c[(i + 1) % n] - c[i]).rot90() * turn))
        .collect();
    let within = |p: Pos2| edges.iter().all(|(a, e)| (p - *a).dot(*e) >= 0.0);
    let ok: Vec<bool> = m.vertices.iter().map(|v| within(v.pos)).collect();
    let mut out = Mesh {
        indices: Vec::new(),
        vertices: m.vertices.clone(),
        texture_id: m.texture_id,
    };
    for t in m.indices.as_chunks::<3>().0 {
        if t.iter().all(|i| ok[*i as usize]) {
            out.indices.extend_from_slice(t);
            continue;
        }
        let mut poly: Vec<Vertex> = t.iter().map(|i| m.vertices[*i as usize]).collect();
        for (a, e) in &edges {
            let d: Vec<f32> = poly.iter().map(|v| (v.pos - *a).dot(*e)).collect();
            if d.iter().all(|v| *v >= 0.0) {
                continue;
            }
            let k = poly.len();
            let mut next = Vec::with_capacity(k + 1);
            for i in 0..k {
                let j = (i + 1) % k;
                if d[i] >= 0.0 {
                    next.push(poly[i]);
                }
                if (d[i] >= 0.0) != (d[j] >= 0.0) {
                    next.push(between(poly[i], poly[j], d[i] / (d[i] - d[j])));
                }
            }
            poly = next;
            if poly.len() < 3 {
                break;
            }
        }
        fan(&mut out, &poly);
    }
    out
}

/// Words in the printed face, `size` units high.
pub fn printed(words: &str, face: Face, size: f32) -> text::Letters {
    text::outline(face, words, size, 0.0)
}
