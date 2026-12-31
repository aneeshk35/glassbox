//! Outlines of any shape, filled and stroked with smooth edges.
//!
//! egui's own painter fills only convex shapes and joins thick lines roughly. An [`Ink`] collects
//! any number of fills and strokes into one mesh (one draw call) and adds a soft edge one pixel
//! wide around everything, so curves look clean at any size. Keep an [`Ink::into_mesh`] result
//! and re-add it when nothing changed: that costs nearly nothing.

use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Vec2, pos2, vec2};
use lyon_tessellation::math::point;
use lyon_tessellation::path::Path as LyonPath;
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, VertexBuffers,
};

/// A 2D affine map: `x' = a x + c y + e`, `y' = b x + d y + f` (as in SVG's `matrix`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Affine {
    pub const ID: Affine = Affine {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };
    pub fn shift(v: Vec2) -> Affine {
        Affine {
            e: v.x,
            f: v.y,
            ..Affine::ID
        }
    }
    pub fn scale(x: f32, y: f32) -> Affine {
        Affine {
            a: x,
            d: y,
            ..Affine::ID
        }
    }
    /// Clockwise on screen, in radians.
    pub fn turn(r: f32) -> Affine {
        let (s, c) = r.sin_cos();
        Affine {
            a: c,
            b: s,
            c: -s,
            d: c,
            ..Affine::ID
        }
    }
    pub fn skew_x(r: f32) -> Affine {
        Affine {
            c: r.tan(),
            ..Affine::ID
        }
    }
    /// Does `self` first, then `next`.
    pub fn then(self, n: Affine) -> Affine {
        Affine {
            a: n.a * self.a + n.c * self.b,
            b: n.b * self.a + n.d * self.b,
            c: n.a * self.c + n.c * self.d,
            d: n.b * self.c + n.d * self.d,
            e: n.a * self.e + n.c * self.f + n.e,
            f: n.b * self.e + n.d * self.f + n.f,
        }
    }
    /// `self` about `at` instead of the origin.
    pub fn about(self, at: Pos2) -> Affine {
        Affine::shift(-at.to_vec2())
            .then(self)
            .then(Affine::shift(at.to_vec2()))
    }
    pub fn apply(&self, p: Pos2) -> Pos2 {
        pos2(
            self.a * p.x + self.c * p.y + self.e,
            self.b * p.x + self.d * p.y + self.f,
        )
    }
}

/// One piece of an outline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move(Pos2),
    Line(Pos2),
    Quad(Pos2, Pos2),
    Cubic(Pos2, Pos2, Pos2),
    Close,
}

/// An outline: any number of open or closed lines and curves.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    pub segs: Vec<Seg>,
}

/// How overlapping outlines fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    NonZero,
    EvenOdd,
}

/// Points along an outline.
#[derive(Clone, Debug, PartialEq)]
pub struct Poly {
    pub pts: Vec<Pos2>,
    pub closed: bool,
}

impl Path {
    pub fn new() -> Path {
        Path::default()
    }
    pub fn to(&mut self, p: Pos2) -> &mut Path {
        self.segs.push(Seg::Move(p));
        self
    }
    pub fn line(&mut self, p: Pos2) -> &mut Path {
        self.segs.push(Seg::Line(p));
        self
    }
    pub fn quad(&mut self, c: Pos2, p: Pos2) -> &mut Path {
        self.segs.push(Seg::Quad(c, p));
        self
    }
    pub fn cubic(&mut self, a: Pos2, b: Pos2, p: Pos2) -> &mut Path {
        self.segs.push(Seg::Cubic(a, b, p));
        self
    }
    pub fn close(&mut self) -> &mut Path {
        self.segs.push(Seg::Close);
        self
    }
    /// Straight lines through `pts`.
    pub fn poly(pts: &[Pos2], closed: bool) -> Path {
        let mut p = Path::new();
        for (i, q) in pts.iter().enumerate() {
            p.segs
                .push(if i == 0 { Seg::Move(*q) } else { Seg::Line(*q) });
        }
        if closed && !pts.is_empty() {
            p.close();
        }
        p
    }
    /// A smooth curve through `pts` (Catmull-Rom).
    pub fn smooth(pts: &[Pos2], closed: bool) -> Path {
        let n = pts.len();
        let mut p = Path::new();
        if n < 2 {
            return p;
        }
        let at = |i: isize| -> Pos2 {
            #[allow(clippy::cast_possible_wrap, clippy::cast_sign_loss)]
            if closed {
                pts[i.rem_euclid(n as isize) as usize]
            } else {
                pts[i.clamp(0, n as isize - 1) as usize]
            }
        };
        p.to(pts[0]);
        #[allow(clippy::cast_possible_wrap)]
        for i in 0..(if closed { n } else { n - 1 }) as isize {
            let (a, b, c, d) = (at(i - 1), at(i), at(i + 1), at(i + 2));
            p.cubic(b + (c - a) / 6.0, c - (d - b) / 6.0, c);
        }
        if closed {
            p.close();
        }
        p
    }
    pub fn rect(r: Rect) -> Path {
        Path::poly(
            &[
                r.left_top(),
                r.right_top(),
                r.right_bottom(),
                r.left_bottom(),
            ],
            true,
        )
    }
    /// A rectangle with round corners.
    pub fn rounded(r: Rect, radius: f32) -> Path {
        Path::corners(r, [radius; 4])
    }
    /// A rectangle with its own radius at each corner (top left, top right, bottom right, bottom
    /// left).
    pub fn corners(r: Rect, radius: [f32; 4]) -> Path {
        let most = r.width().min(r.height()) * 0.5;
        let [a, b, c, d] = radius.map(|v| v.clamp(0.0, most.max(0.0)));
        let k = 0.447_715;
        let mut p = Path::new();
        p.to(pos2(r.left() + a, r.top()));
        p.line(pos2(r.right() - b, r.top()));
        p.cubic(
            pos2(r.right() - b * k, r.top()),
            pos2(r.right(), r.top() + b * k),
            pos2(r.right(), r.top() + b),
        );
        p.line(pos2(r.right(), r.bottom() - c));
        p.cubic(
            pos2(r.right(), r.bottom() - c * k),
            pos2(r.right() - c * k, r.bottom()),
            pos2(r.right() - c, r.bottom()),
        );
        p.line(pos2(r.left() + d, r.bottom()));
        p.cubic(
            pos2(r.left() + d * k, r.bottom()),
            pos2(r.left(), r.bottom() - d * k),
            pos2(r.left(), r.bottom() - d),
        );
        p.line(pos2(r.left(), r.top() + a));
        p.cubic(
            pos2(r.left(), r.top() + a * k),
            pos2(r.left() + a * k, r.top()),
            pos2(r.left() + a, r.top()),
        );
        p.close();
        p
    }
    pub fn circle(c: Pos2, r: f32) -> Path {
        Path::ellipse(c, r, r)
    }
    pub fn ellipse(c: Pos2, rx: f32, ry: f32) -> Path {
        let k = 0.552_285;
        let mut p = Path::new();
        p.to(c + vec2(rx, 0.0));
        p.cubic(
            c + vec2(rx, ry * k),
            c + vec2(rx * k, ry),
            c + vec2(0.0, ry),
        );
        p.cubic(
            c + vec2(-rx * k, ry),
            c + vec2(-rx, ry * k),
            c + vec2(-rx, 0.0),
        );
        p.cubic(
            c + vec2(-rx, -ry * k),
            c + vec2(-rx * k, -ry),
            c + vec2(0.0, -ry),
        );
        p.cubic(
            c + vec2(rx * k, -ry),
            c + vec2(rx, -ry * k),
            c + vec2(rx, 0.0),
        );
        p.close();
        p
    }
    /// Part of a circle from angle `from` to `to` (radians, clockwise from the right).
    pub fn arc(c: Pos2, r: f32, from: f32, to: f32) -> Path {
        let mut p = Path::new();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = ((to - from).abs() / 0.5).ceil().max(1.0) as usize;
        #[allow(clippy::cast_precision_loss)]
        let step = (to - from) / n as f32;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let at = |a: f32| c + vec2(a.cos(), a.sin()) * r;
        let tan = |a: f32| vec2(-a.sin(), a.cos()) * r * k;
        p.to(at(from));
        for i in 0..n {
            #[allow(clippy::cast_precision_loss)]
            let a = from + step * i as f32;
            let b = a + step;
            p.cubic(at(a) + tan(a), at(b) - tan(b), at(b));
        }
        p
    }
    /// Reads SVG path data (`M`, `L`, `H`, `V`, `C`, `S`, `Q`, `T`, `A`, `Z`, either case).
    pub fn svg(d: &str) -> Path {
        svg::parse(d)
    }
    pub fn add(&mut self, other: &Path) -> &mut Path {
        self.segs.extend_from_slice(&other.segs);
        self
    }
    pub fn map(&self, f: impl Fn(Pos2) -> Pos2) -> Path {
        Path {
            segs: self
                .segs
                .iter()
                .map(|s| match *s {
                    Seg::Move(p) => Seg::Move(f(p)),
                    Seg::Line(p) => Seg::Line(f(p)),
                    Seg::Quad(a, p) => Seg::Quad(f(a), f(p)),
                    Seg::Cubic(a, b, p) => Seg::Cubic(f(a), f(b), f(p)),
                    Seg::Close => Seg::Close,
                })
                .collect(),
        }
    }
    pub fn transform(&self, m: &Affine) -> Path {
        self.map(|p| m.apply(p))
    }
    /// Straight pieces that stay within `tol` of the curves.
    pub fn flatten(&self, tol: f32) -> Vec<Poly> {
        let tol = tol.max(1.0e-3);
        let mut out: Vec<Poly> = Vec::new();
        let mut cur: Vec<Pos2> = Vec::new();
        let mut start = Pos2::ZERO;
        let flush = |cur: &mut Vec<Pos2>, closed: bool, out: &mut Vec<Poly>| {
            let mut pts = std::mem::take(cur);
            pts.dedup_by(|a, b| (*a - *b).length_sq() < 1.0e-8);
            if closed && pts.len() > 1 && (pts[0] - pts[pts.len() - 1]).length_sq() < 1.0e-8 {
                pts.pop();
            }
            if pts.len() > 1 {
                out.push(Poly { pts, closed });
            }
        };
        for s in &self.segs {
            let from = cur.last().copied().unwrap_or(start);
            match *s {
                Seg::Move(p) => {
                    flush(&mut cur, false, &mut out);
                    start = p;
                    cur.push(p);
                }
                Seg::Line(p) => {
                    if cur.is_empty() {
                        cur.push(start);
                    }
                    cur.push(p);
                }
                Seg::Quad(a, p) => {
                    if cur.is_empty() {
                        cur.push(start);
                    }
                    let bend = ((from - a) + (p - a)).length();
                    let n = steps((bend * 0.25 / tol).sqrt());
                    for i in 1..=n {
                        #[allow(clippy::cast_precision_loss)]
                        let t = i as f32 / n as f32;
                        let u = 1.0 - t;
                        let v = from.to_vec2() * (u * u)
                            + a.to_vec2() * (2.0 * u * t)
                            + p.to_vec2() * (t * t);
                        cur.push(v.to_pos2());
                    }
                }
                Seg::Cubic(a, b, p) => {
                    if cur.is_empty() {
                        cur.push(start);
                    }
                    let d1 = (from.to_vec2() - 2.0 * a.to_vec2() + b.to_vec2()).length();
                    let d2 = (a.to_vec2() - 2.0 * b.to_vec2() + p.to_vec2()).length();
                    let n = steps((d1.max(d2) * 0.75 / tol).sqrt());
                    for i in 1..=n {
                        #[allow(clippy::cast_precision_loss)]
                        let t = i as f32 / n as f32;
                        let u = 1.0 - t;
                        let v = from.to_vec2() * (u * u * u)
                            + a.to_vec2() * (3.0 * u * u * t)
                            + b.to_vec2() * (3.0 * u * t * t)
                            + p.to_vec2() * (t * t * t);
                        cur.push(v.to_pos2());
                    }
                }
                Seg::Close => {
                    flush(&mut cur, true, &mut out);
                }
            }
        }
        flush(&mut cur, false, &mut out);
        out
    }
    /// The box around it.
    pub fn bounds(&self) -> Rect {
        let mut r = Rect::NOTHING;
        for poly in self.flatten(0.5) {
            for p in poly.pts {
                r.extend_with(p);
            }
        }
        r
    }
    /// Its length.
    pub fn length(&self, tol: f32) -> f32 {
        self.flatten(tol).iter().map(Poly::length).sum()
    }
}

fn steps(n: f32) -> usize {
    if !n.is_finite() {
        return 1;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = n.ceil().clamp(1.0, 64.0) as usize;
    n
}

impl Poly {
    pub fn length(&self) -> f32 {
        let mut l: f32 = self.pts.windows(2).map(|w| (w[1] - w[0]).length()).sum();
        if self.closed && self.pts.len() > 1 {
            l += (self.pts[0] - self.pts[self.pts.len() - 1]).length();
        }
        l
    }
    /// The point `dist` along it and the direction there.
    pub fn at(&self, dist: f32) -> (Pos2, Vec2) {
        let n = self.pts.len();
        let mut left = dist.max(0.0);
        let count = if self.closed { n } else { n.saturating_sub(1) };
        for i in 0..count {
            let (a, b) = (self.pts[i], self.pts[(i + 1) % n]);
            let l = (b - a).length();
            if left <= l && l > 0.0 {
                return (a + (b - a) * (left / l), (b - a) / l);
            }
            left -= l;
        }
        let (a, b) = if self.closed {
            (self.pts[n - 1], self.pts[0])
        } else {
            (self.pts[n - 2], self.pts[n - 1])
        };
        (b, (b - a).normalized())
    }
    /// The part from `from` to `to` along it, open.
    pub fn cut(&self, from: f32, to: f32) -> Poly {
        let mut pts = vec![self.at(from).0];
        let n = self.pts.len();
        let mut d = 0.0;
        let count = if self.closed { n } else { n - 1 };
        for i in 0..count {
            let (a, b) = (self.pts[i], self.pts[(i + 1) % n]);
            d += (b - a).length();
            if d > from && d < to {
                pts.push(b);
            }
        }
        pts.push(self.at(to).0);
        pts.dedup_by(|a, b| (*a - *b).length_sq() < 1.0e-6);
        Poly { pts, closed: false }
    }
}

/// What to fill with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Paint {
    Flat(Color32),
    /// From one colour at a point to another at another point (in the path's own coordinates
    /// after its transform, so in screen points).
    Linear {
        from: Pos2,
        to: Pos2,
        a: Color32,
        b: Color32,
    },
}

impl From<Color32> for Paint {
    fn from(c: Color32) -> Paint {
        Paint::Flat(c)
    }
}

impl Paint {
    /// Top to bottom of `r`.
    pub fn down(r: Rect, top: Color32, bottom: Color32) -> Paint {
        Paint::Linear {
            from: r.center_top(),
            to: r.center_bottom(),
            a: top,
            b: bottom,
        }
    }
    fn at(&self, p: Pos2) -> Color32 {
        match *self {
            Paint::Flat(c) => c,
            Paint::Linear { from, to, a, b } => {
                let d = to - from;
                let t = (p - from).dot(d) / d.length_sq().max(1.0e-6);
                super::blend(a, b, t)
            }
        }
    }
}

/// Collects shapes into one mesh.
pub struct Ink {
    mesh: Mesh,
    /// Width of the soft edge: one pixel, in points.
    soft: f32,
    tol: f32,
}

impl Ink {
    /// For a painter with `ppp` pixels per point.
    pub fn new(ppp: f32) -> Ink {
        let px = 1.0 / ppp.max(0.1);
        Ink {
            mesh: Mesh::default(),
            soft: px,
            tol: px * 0.2,
        }
    }
    pub fn for_ui(ui: &egui::Ui) -> Ink {
        Ink::new(ui.pixels_per_point())
    }

    /// Fills `path`.
    pub fn fill(&mut self, path: &Path, paint: impl Into<Paint>) -> &mut Ink {
        self.fill_rule(path, paint, Rule::NonZero)
    }

    pub fn fill_rule(&mut self, path: &Path, paint: impl Into<Paint>, rule: Rule) -> &mut Ink {
        let paint = paint.into();
        let polys = path.flatten(self.tol);
        let mut b = LyonPath::builder();
        let mut any = false;
        for p in polys.iter().filter(|p| p.pts.len() > 2) {
            if p.pts.iter().any(|p| !p.is_finite()) {
                continue;
            }
            any = true;
            b.begin(point(p.pts[0].x, p.pts[0].y));
            for q in &p.pts[1..] {
                b.line_to(point(q.x, q.y));
            }
            b.end(true);
        }
        if !any {
            return self;
        }
        let mut out: VertexBuffers<Pos2, u32> = VertexBuffers::new();
        let opts = FillOptions::tolerance(self.tol).with_fill_rule(match rule {
            Rule::NonZero => FillRule::NonZero,
            Rule::EvenOdd => FillRule::EvenOdd,
        });
        let done = FillTessellator::new().tessellate_path(
            &b.build(),
            &opts,
            &mut BuffersBuilder::new(&mut out, |v: FillVertex| {
                let p = v.position();
                pos2(p.x, p.y)
            }),
        );
        if done.is_err() {
            return self;
        }
        #[allow(clippy::cast_possible_truncation)]
        let base = self.mesh.vertices.len() as u32;
        for p in &out.vertices {
            self.mesh.colored_vertex(*p, paint.at(*p));
        }
        self.mesh
            .indices
            .extend(out.indices.iter().map(|i| i + base));
        // The soft edge: full on the outline, nothing a pixel to either side. Inside it falls on
        // the fill's own colour and cannot be seen.
        for p in polys.iter().filter(|p| p.pts.len() > 2) {
            self.fringe(&p.pts, &paint);
        }
        self
    }

    fn fringe(&mut self, pts: &[Pos2], paint: &Paint) {
        let n = pts.len();
        #[allow(clippy::cast_possible_truncation)]
        let base = self.mesh.vertices.len() as u32;
        for i in 0..n {
            let normal = corner(pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n]);
            let c = paint.at(pts[i]);
            let d = normal * self.soft;
            self.mesh.colored_vertex(pts[i] - d, Color32::TRANSPARENT);
            self.mesh.colored_vertex(pts[i], c);
            self.mesh.colored_vertex(pts[i] + d, Color32::TRANSPARENT);
        }
        #[allow(clippy::cast_possible_truncation)]
        let n = n as u32;
        for i in 0..n {
            let (a, b) = (base + i * 3, base + ((i + 1) % n) * 3);
            for k in 0..2 {
                self.mesh.add_triangle(a + k, a + k + 1, b + k);
                self.mesh.add_triangle(a + k + 1, b + k + 1, b + k);
            }
        }
    }

    /// Strokes `path` with round ends and corners.
    pub fn stroke(&mut self, path: &Path, width: f32, paint: impl Into<Paint>) -> &mut Ink {
        let paint = paint.into();
        for p in path.flatten(self.tol) {
            self.stroke_poly(&p, width, paint, true);
        }
        self
    }

    /// Strokes `path` with flat ends.
    pub fn stroke_flat(&mut self, path: &Path, width: f32, paint: impl Into<Paint>) -> &mut Ink {
        let paint = paint.into();
        for p in path.flatten(self.tol) {
            self.stroke_poly(&p, width, paint, false);
        }
        self
    }

    /// Strokes with dashes: `on` drawn, `gap` left out, starting `shift` into the pattern.
    pub fn dash(
        &mut self,
        path: &Path,
        width: f32,
        (on, gap): (f32, f32),
        shift: f32,
        paint: impl Into<Paint>,
        round: bool,
    ) -> &mut Ink {
        let paint = paint.into();
        let period = (on + gap).max(0.5);
        for p in path.flatten(self.tol) {
            let len = p.length();
            let mut d = -(shift.rem_euclid(period));
            // A pattern far finer than the line is long would never end.
            let mut left = 4096;
            while d < len && left > 0 {
                left -= 1;
                let (a, b) = (d.max(0.0), (d + on).min(len));
                if b > a {
                    self.stroke_poly(&p.cut(a, b), width, paint, round);
                }
                d += period;
            }
        }
        self
    }

    /// Strokes only the part of `path` up to `t` (0..=1) of its length: a line drawing itself.
    pub fn stroke_to(
        &mut self,
        path: &Path,
        width: f32,
        t: f32,
        paint: impl Into<Paint>,
    ) -> &mut Ink {
        let paint = paint.into();
        let polys = path.flatten(self.tol);
        let mut left = polys.iter().map(Poly::length).sum::<f32>() * t.clamp(0.0, 1.0);
        for p in polys {
            let l = p.length();
            if left >= l {
                self.stroke_poly(&p, width, paint, true);
            } else if left > 0.0 {
                self.stroke_poly(&p.cut(0.0, left), width, paint, true);
            }
            left -= l;
        }
        self
    }

    fn stroke_poly(&mut self, p: &Poly, width: f32, paint: Paint, round: bool) {
        let n = p.pts.len();
        if n < 2 || width <= 0.0 || p.pts.iter().any(|p| !p.is_finite()) {
            return;
        }
        // A line thinner than a pixel is a pixel wide and fainter.
        let (half, faint) = if width < self.soft {
            (self.soft * 0.5, width / self.soft)
        } else {
            (width * 0.5, 1.0)
        };
        let inner = (half - self.soft * 0.5).max(0.0);
        let outer = half + self.soft * 0.5;
        let ink = |q: Pos2| super::fade(paint.at(q), faint);
        let segs = if p.closed { n } else { n - 1 };
        let mut before: Option<[u32; 4]> = None;
        let mut first: Option<[u32; 4]> = None;
        for i in 0..n {
            let prev = if i > 0 {
                Some(p.pts[i - 1])
            } else {
                p.closed.then(|| p.pts[n - 1])
            };
            let next = if i + 1 < n {
                Some(p.pts[i + 1])
            } else {
                p.closed.then(|| p.pts[0])
            };
            let at = p.pts[i];
            let d_in = prev.map(|q| (at - q).normalized());
            let d_out = next.map(|q| (q - at).normalized());
            let sharp = match (d_in, d_out) {
                (Some(a), Some(b)) => a.dot(b) < 0.85,
                _ => false,
            };
            if sharp && let (Some(a), Some(b)) = (d_in, d_out) {
                // A corner: end one piece, round the outside, start the next.
                let e = self.rib(at, a.rot90(), inner, outer, ink(at));
                if let Some(q) = before {
                    self.ribs(q, e);
                }
                self.fan(at, a, b, inner, outer, ink(at));
                let s = self.rib(at, b.rot90(), inner, outer, ink(at));
                first = first.or(Some(e));
                before = Some(s);
            } else {
                let normal = match (d_in, d_out) {
                    (Some(a), Some(b)) => {
                        let m = (a + b).normalized().rot90();
                        m / m.dot(a.rot90()).max(0.5)
                    }
                    (Some(a), None) | (None, Some(a)) => a.rot90(),
                    (None, None) => continue,
                };
                let r = self.rib(at, normal, inner, outer, ink(at));
                if let Some(q) = before {
                    self.ribs(q, r);
                }
                first = first.or(Some(r));
                before = Some(r);
            }
        }
        if p.closed {
            if let (Some(a), Some(b)) = (before, first)
                && segs == n
            {
                self.ribs(a, b);
            }
        } else if round {
            let d = (p.pts[1] - p.pts[0]).normalized();
            self.cap(p.pts[0], -d, inner, outer, ink(p.pts[0]));
            let d = (p.pts[n - 1] - p.pts[n - 2]).normalized();
            self.cap(p.pts[n - 1], d, inner, outer, ink(p.pts[n - 1]));
        } else {
            // A soft pixel at each flat end.
            let d = (p.pts[1] - p.pts[0]).normalized();
            self.flat_end(p.pts[0], -d, inner, ink(p.pts[0]));
            let d = (p.pts[n - 1] - p.pts[n - 2]).normalized();
            self.flat_end(p.pts[n - 1], d, inner, ink(p.pts[n - 1]));
        }
    }

    #[allow(clippy::cast_possible_truncation)]
    fn vert(&mut self, p: Pos2, c: Color32) -> u32 {
        self.mesh.colored_vertex(p, c);
        self.mesh.vertices.len() as u32 - 1
    }
    fn rib(&mut self, at: Pos2, n: Vec2, inner: f32, outer: f32, c: Color32) -> [u32; 4] {
        [
            self.vert(at - n * outer, Color32::TRANSPARENT),
            self.vert(at - n * inner, c),
            self.vert(at + n * inner, c),
            self.vert(at + n * outer, Color32::TRANSPARENT),
        ]
    }
    fn ribs(&mut self, a: [u32; 4], b: [u32; 4]) {
        for k in 0..3 {
            self.mesh.add_triangle(a[k], a[k + 1], b[k]);
            self.mesh.add_triangle(a[k + 1], b[k + 1], b[k]);
        }
    }
    fn arc(&mut self, at: Pos2, from: f32, sweep: f32, inner: f32, outer: f32, c: Color32) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = ((sweep.abs() * (outer / self.soft).sqrt()) * 0.6)
            .ceil()
            .clamp(2.0, 24.0) as usize;
        let mid = self.vert(at, c);
        let mut before: Option<(u32, u32)> = None;
        for i in 0..=n {
            #[allow(clippy::cast_precision_loss)]
            let a = from + sweep * i as f32 / n as f32;
            let d = vec2(a.cos(), a.sin());
            let p = self.vert(at + d * inner, c);
            let q = self.vert(at + d * outer, Color32::TRANSPARENT);
            if let Some((p0, q0)) = before {
                self.mesh.add_triangle(mid, p0, p);
                self.mesh.add_triangle(p0, q0, p);
                self.mesh.add_triangle(q0, q, p);
            }
            before = Some((p, q));
        }
    }
    fn cap(&mut self, at: Pos2, d: Vec2, inner: f32, outer: f32, c: Color32) {
        self.arc(
            at,
            d.angle() - std::f32::consts::FRAC_PI_2,
            std::f32::consts::PI,
            inner,
            outer,
            c,
        );
    }
    fn fan(&mut self, at: Pos2, a: Vec2, b: Vec2, inner: f32, outer: f32, c: Color32) {
        let turn = (a.x * b.y - a.y * b.x).atan2(a.dot(b));
        // The outside of the bend.
        let from = a.angle() - turn.signum() * std::f32::consts::FRAC_PI_2;
        self.arc(at, from, turn, inner, outer, c);
    }
    fn flat_end(&mut self, at: Pos2, d: Vec2, inner: f32, c: Color32) {
        let n = d.rot90();
        let a = self.vert(at - n * inner, c);
        let b = self.vert(at + n * inner, c);
        let e = self.vert(at - n * inner + d * self.soft, Color32::TRANSPARENT);
        let f = self.vert(at + n * inner + d * self.soft, Color32::TRANSPARENT);
        self.mesh.add_triangle(a, b, e);
        self.mesh.add_triangle(b, f, e);
    }

    pub fn is_empty(&self) -> bool {
        self.mesh.indices.is_empty()
    }
    /// Triangles so far.
    pub fn triangles(&self) -> usize {
        self.mesh.indices.len() / 3
    }
    /// Draws everything collected.
    pub fn paint(self, painter: &Painter) {
        if !self.mesh.indices.is_empty() {
            painter.add(Shape::mesh(self.mesh));
        }
    }
    /// The mesh, to keep and draw again (`painter.add(mesh.clone())` with an `Arc`).
    pub fn into_mesh(self) -> std::sync::Arc<Mesh> {
        std::sync::Arc::new(self.mesh)
    }
}

/// The outward direction at a corner, long enough that the edge stays parallel (at most 3x).
fn corner(a: Pos2, p: Pos2, b: Pos2) -> Vec2 {
    let (u, v) = ((p - a).normalized().rot90(), (b - p).normalized().rot90());
    let m = u + v;
    if m.length_sq() < 1.0e-4 {
        return u;
    }
    let m = m.normalized();
    m / m.dot(u).max(0.33)
}

/// Fills one shape right away.
pub fn fill(painter: &Painter, path: &Path, paint: impl Into<Paint>) {
    let mut i = Ink::new(painter.pixels_per_point());
    i.fill(path, paint);
    i.paint(painter);
}

/// Strokes one shape right away.
pub fn stroke(painter: &Painter, path: &Path, width: f32, paint: impl Into<Paint>) {
    let mut i = Ink::new(painter.pixels_per_point());
    i.stroke(path, width, paint);
    i.paint(painter);
}

mod svg {
    use super::{Path, Seg};
    use egui::{Pos2, Vec2, pos2, vec2};

    struct Nums<'a> {
        s: &'a [u8],
        i: usize,
    }
    impl Nums<'_> {
        fn skip(&mut self) {
            while self.i < self.s.len()
                && matches!(self.s[self.i], b' ' | b',' | b'\n' | b'\t' | b'\r')
            {
                self.i += 1;
            }
        }
        fn command(&mut self) -> Option<u8> {
            self.skip();
            let c = *self.s.get(self.i)?;
            if c.is_ascii_alphabetic() {
                self.i += 1;
                Some(c)
            } else {
                None
            }
        }
        fn num(&mut self) -> Option<f32> {
            self.skip();
            let start = self.i;
            let mut dot = false;
            while let Some(c) = self.s.get(self.i) {
                match c {
                    b'+' | b'-' if self.i == start || matches!(self.s[self.i - 1], b'e' | b'E') => {
                    }
                    b'0'..=b'9' => {}
                    b'.' if !dot => dot = true,
                    b'e' | b'E' => dot = true,
                    _ => break,
                }
                self.i += 1;
            }
            std::str::from_utf8(&self.s[start..self.i])
                .ok()?
                .parse()
                .ok()
        }
        fn flag(&mut self) -> Option<bool> {
            self.skip();
            let c = *self.s.get(self.i)?;
            self.i += 1;
            match c {
                b'0' => Some(false),
                b'1' => Some(true),
                _ => None,
            }
        }
        fn pair(&mut self, at: Vec2) -> Option<Pos2> {
            Some(pos2(self.num()?, self.num()?) + at)
        }
    }

    pub fn parse(d: &str) -> Path {
        let mut n = Nums {
            s: d.as_bytes(),
            i: 0,
        };
        let mut p = Path::new();
        let _ = run(&mut n, &mut p);
        p
    }

    /// Stops at the first thing it cannot read, keeping what came before.
    fn run(n: &mut Nums, out: &mut Path) -> Option<()> {
        let (mut at, mut start) = (Pos2::ZERO, Pos2::ZERO);
        // The last control point, for S and T.
        let (mut last_c, mut last_q) = (None::<Pos2>, None::<Pos2>);
        let mut cmd = n.command()?;
        loop {
            let rel = if cmd.is_ascii_lowercase() {
                at.to_vec2()
            } else {
                Vec2::ZERO
            };
            let (mut c, mut q) = (None, None);
            match cmd.to_ascii_uppercase() {
                b'M' => {
                    at = n.pair(rel)?;
                    start = at;
                    out.segs.push(Seg::Move(at));
                    // More pairs are lines.
                    cmd = if cmd == b'm' { b'l' } else { b'L' };
                }
                b'L' => {
                    at = n.pair(rel)?;
                    out.segs.push(Seg::Line(at));
                }
                b'H' => {
                    at.x = n.num()? + rel.x;
                    out.segs.push(Seg::Line(at));
                }
                b'V' => {
                    at.y = n.num()? + rel.y;
                    out.segs.push(Seg::Line(at));
                }
                b'C' => {
                    let (a, b, e) = (n.pair(rel)?, n.pair(rel)?, n.pair(rel)?);
                    out.segs.push(Seg::Cubic(a, b, e));
                    c = Some(b);
                    at = e;
                }
                b'S' => {
                    let a = last_c.map_or(at, |c| at + (at - c));
                    let (b, e) = (n.pair(rel)?, n.pair(rel)?);
                    out.segs.push(Seg::Cubic(a, b, e));
                    c = Some(b);
                    at = e;
                }
                b'Q' => {
                    let (a, e) = (n.pair(rel)?, n.pair(rel)?);
                    out.segs.push(Seg::Quad(a, e));
                    q = Some(a);
                    at = e;
                }
                b'T' => {
                    let a = last_q.map_or(at, |c| at + (at - c));
                    let e = n.pair(rel)?;
                    out.segs.push(Seg::Quad(a, e));
                    q = Some(a);
                    at = e;
                }
                b'A' => {
                    let (rx, ry, turn) = (n.num()?, n.num()?, n.num()?);
                    let (large, sweep) = (n.flag()?, n.flag()?);
                    let e = n.pair(rel)?;
                    arc(out, at, e, rx, ry, turn.to_radians(), large, sweep);
                    at = e;
                }
                b'Z' => {
                    out.segs.push(Seg::Close);
                    at = start;
                }
                _ => return None,
            }
            last_c = c;
            last_q = q;
            n.skip();
            match n.s.get(n.i) {
                None => return Some(()),
                Some(c) if c.is_ascii_alphabetic() => cmd = n.command()?,
                Some(_) if cmd.eq_ignore_ascii_case(&b'Z') => return None,
                Some(_) => {}
            }
        }
    }

    /// SVG's elliptical arc as cubics (SVG 1.1, F.6.5).
    #[allow(clippy::too_many_arguments, clippy::many_single_char_names)]
    fn arc(out: &mut Path, a: Pos2, b: Pos2, rx: f32, ry: f32, phi: f32, large: bool, sweep: bool) {
        let (mut rx, mut ry) = (rx.abs(), ry.abs());
        if rx < 1.0e-6 || ry < 1.0e-6 || a == b {
            out.segs.push(Seg::Line(b));
            return;
        }
        let (s, c) = phi.sin_cos();
        let m = (a - b) / 2.0;
        let p = vec2(c * m.x + s * m.y, -s * m.x + c * m.y);
        let l = (p.x / rx).powi(2) + (p.y / ry).powi(2);
        if l > 1.0 {
            rx *= l.sqrt();
            ry *= l.sqrt();
        }
        let num = (rx * ry).powi(2) - (rx * p.y).powi(2) - (ry * p.x).powi(2);
        let den = (rx * p.y).powi(2) + (ry * p.x).powi(2);
        let k = (num.max(0.0) / den.max(1.0e-12)).sqrt() * if large == sweep { -1.0 } else { 1.0 };
        let cp = vec2(k * rx * p.y / ry, -k * ry * p.x / rx);
        let mid = (a.to_vec2() + b.to_vec2()) / 2.0;
        let centre = vec2(c * cp.x - s * cp.y, s * cp.x + c * cp.y) + mid;
        let ang = |v: Vec2| v.y.atan2(v.x);
        let t0 = ang(vec2((p.x - cp.x) / rx, (p.y - cp.y) / ry));
        let t1 = ang(vec2((-p.x - cp.x) / rx, (-p.y - cp.y) / ry));
        let mut d = t1 - t0;
        if sweep && d < 0.0 {
            d += std::f32::consts::TAU;
        }
        if !sweep && d > 0.0 {
            d -= std::f32::consts::TAU;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = (d.abs() / 0.8).ceil().max(1.0) as usize;
        #[allow(clippy::cast_precision_loss)]
        let step = d / n as f32;
        let h = 4.0 / 3.0 * (step / 4.0).tan();
        let pt = |x: f32, y: f32| {
            (vec2(c * rx * x - s * ry * y, s * rx * x + c * ry * y) + centre).to_pos2()
        };
        for i in 0..n {
            #[allow(clippy::cast_precision_loss)]
            let u = t0 + step * i as f32;
            let v = u + step;
            let ((su, cu), (sv, cv)) = (u.sin_cos(), v.sin_cos());
            out.segs.push(Seg::Cubic(
                pt(cu - h * su, su + h * cu),
                pt(cv + h * sv, sv - h * cv),
                if i + 1 == n { b } else { pt(cv, sv) },
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_paths_read_as_drawn() {
        let p = Path::svg("M10 10h20v20H10z m5 5 l2-3");
        let polys = p.flatten(0.1);
        assert_eq!(polys.len(), 2);
        assert_eq!(
            polys[0].pts,
            [
                pos2(10.0, 10.0),
                pos2(30.0, 10.0),
                pos2(30.0, 30.0),
                pos2(10.0, 30.0)
            ]
        );
        assert!(polys[0].closed);
        assert_eq!(polys[1].pts, [pos2(15.0, 15.0), pos2(17.0, 12.0)]);
        // Half a circle of radius 10.
        let len = Path::svg("M0 0A10 10 0 0 1 20 0").length(0.01);
        assert!((len - 31.416).abs() < 0.1, "{len}");
        let b = Path::svg("M0 0A10 10 0 0 1 20 0").bounds();
        assert!(b.top() < -9.9 && b.bottom() < 0.1, "{b:?}");
        let c = Path::svg("M0,0C.5.5-1-1,3e1,0S50 10 60,0").flatten(0.1);
        assert_eq!(c[0].pts.last(), Some(&pos2(60.0, 0.0)));
    }

    #[test]
    fn a_ring_fills_to_its_area() {
        let mut ring = Path::circle(pos2(50.0, 50.0), 40.0);
        ring.add(&Path::circle(pos2(50.0, 50.0), 20.0));
        let mut ink = Ink::new(2.0);
        ink.fill_rule(&ring, Color32::RED, Rule::EvenOdd);
        let m = ink.into_mesh();
        let area: f32 = m
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| t.map(|i| &m.vertices[i as usize]))
            .filter(|t| t.iter().all(|v| v.color == Color32::RED))
            .map(|[a, b, c]| {
                let (u, v) = (b.pos - a.pos, c.pos - a.pos);
                (u.x * v.y - u.y * v.x).abs() / 2.0
            })
            .sum();
        let want = std::f32::consts::PI * (1600.0 - 400.0);
        assert!((area - want).abs() < want * 0.01, "{area} vs {want}");
    }

    #[test]
    fn strokes_and_dashes_stay_near_their_line() {
        let p = Path::poly(&[pos2(0.0, 0.0), pos2(50.0, 0.0), pos2(50.0, 50.0)], false);
        let mut ink = Ink::new(1.0);
        ink.stroke(&p, 10.0, Color32::BLUE);
        let b = ink.into_mesh().calc_bounds();
        assert!(b.contains_rect(Rect::from_min_max(pos2(-5.0, -5.0), pos2(55.0, 55.0))));
        assert!(
            Rect::from_min_max(pos2(-6.1, -6.1), pos2(56.1, 56.1)).contains_rect(b),
            "{b:?}"
        );
        let mut ink = Ink::new(1.0);
        ink.dash(&p, 2.0, (5.0, 5.0), 0.0, Color32::BLUE, false);
        assert!(ink.triangles() > 10);
        assert!((p.length(0.1) - 100.0).abs() < 1e-3);
        let part = p.flatten(0.1)[0].cut(25.0, 75.0);
        assert_eq!(
            part.pts,
            [pos2(25.0, 0.0), pos2(50.0, 0.0), pos2(50.0, 25.0)]
        );
    }
}
