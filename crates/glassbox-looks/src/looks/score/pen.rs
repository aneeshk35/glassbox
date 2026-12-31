//! The engraver's pen: a few quick shapes with soft edges, and the signs of written music.
//!
//! Signs are drawn in staff spaces (1 is the gap between two lines of a stave, y down, 0 is the
//! middle line) and placed with an [`Affine`]. The pen itself takes design units and scales them
//! to the screen.

use std::f32::consts::TAU;
use std::sync::Arc;

use egui::{Color32, Mesh, Pos2, Vec2, pos2, vec2};

use crate::kit::{Affine, Ink, Path};

/// Collects shapes into one mesh.
pub struct Pen {
    pub mesh: Mesh,
    /// Points per design unit, and where the design's corner is on screen.
    k: f32,
    origin: Vec2,
    /// One pixel, in design units.
    px: f32,
    ppp: f32,
}

const CLEAR: Color32 = Color32::TRANSPARENT;

/// A point of a line that changes its width: where, which way across, half the width there.
#[derive(Clone, Copy)]
pub struct Rib {
    pub at: Pos2,
    pub across: Vec2,
    pub half: f32,
}

impl Pen {
    pub fn new(ppp: f32, k: f32, origin: Pos2) -> Pen {
        Pen {
            mesh: Mesh::default(),
            k,
            origin: origin.to_vec2(),
            px: 1.0 / (ppp.max(0.1) * k.max(1.0e-3)),
            ppp,
        }
    }

    pub fn done(self) -> Arc<Mesh> {
        Arc::new(self.mesh)
    }

    fn put(&mut self, p: Pos2, c: Color32) {
        self.mesh
            .colored_vertex((p.to_vec2() * self.k + self.origin).to_pos2(), c);
    }
    #[allow(clippy::cast_possible_truncation)]
    fn next(&self) -> u32 {
        self.mesh.vertices.len() as u32
    }
    /// Joins rows of `n` points each, starting at `base`.
    fn weave(&mut self, base: u32, n: u32, rows: u32) {
        for r in 0..rows.saturating_sub(1) {
            let (a, b) = (base + r * n, base + (r + 1) * n);
            for i in 0..n - 1 {
                self.mesh
                    .indices
                    .extend([a + i, a + i + 1, b + i, a + i + 1, b + i + 1, b + i]);
            }
        }
    }

    /// A line whose width and colour may change along it.
    pub fn ribs(&mut self, ribs: impl IntoIterator<Item = (Rib, Color32)>) {
        let base = self.next();
        let mut rows = 0;
        for (r, c) in ribs {
            if !(r.at.is_finite() && r.half.is_finite()) {
                continue;
            }
            // Thinner than a pixel: a pixel wide, and fainter.
            let (half, c) = if r.half * 2.0 < self.px {
                (self.px * 0.5, c.gamma_multiply(r.half * 2.0 / self.px))
            } else {
                (r.half, c)
            };
            let (inner, outer) = ((half - self.px * 0.5).max(0.0), half + self.px * 0.5);
            self.put(r.at - r.across * outer, CLEAR);
            self.put(r.at - r.across * inner, c);
            self.put(r.at + r.across * inner, c);
            self.put(r.at + r.across * outer, CLEAR);
            rows += 1;
        }
        self.weave(base, 4, rows);
    }

    /// A straight line with flat ends.
    pub fn line(&mut self, a: Pos2, b: Pos2, w: f32, c: Color32) {
        let across = (b - a).normalized().rot90();
        self.ribs([
            (
                Rib {
                    at: a,
                    across,
                    half: w * 0.5,
                },
                c,
            ),
            (
                Rib {
                    at: b,
                    across,
                    half: w * 0.5,
                },
                c,
            ),
        ]);
    }

    /// A smooth line through `pts` with a width at each (a stroke of a broad nib).
    pub fn brush(&mut self, m: &Affine, pts: &[(f32, f32, f32)], c: Color32) {
        let n = pts.len();
        if n < 2 {
            return;
        }
        let at = |i: usize| pts[i.min(n - 1)];
        let mut line: Vec<(Pos2, f32)> = Vec::with_capacity(n * 6);
        for i in 0..n - 1 {
            let (p0, p1, p2, p3) = (at(i.saturating_sub(1)), at(i), at(i + 1), at(i + 2));
            for j in 0..6 {
                #[allow(clippy::cast_precision_loss)]
                let t = j as f32 / 6.0;
                let f = |a: f32, b: f32, c: f32, d: f32| {
                    0.5 * (2.0 * b
                        + (c - a) * t
                        + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t
                        + (3.0 * b - a - 3.0 * c + d) * t * t * t)
                };
                line.push((
                    pos2(f(p0.0, p1.0, p2.0, p3.0), f(p0.1, p1.1, p2.1, p3.1)),
                    f(p0.2, p1.2, p2.2, p3.2).max(0.0),
                ));
            }
        }
        let z = at(n - 1);
        line.push((pos2(z.0, z.1), z.2));
        let scale = (m.a.abs() * m.d.abs()).sqrt();
        let on: Vec<(Pos2, f32)> = line.iter().map(|(p, w)| (m.apply(*p), w * scale)).collect();
        let last = on.len() - 1;
        self.ribs((0..=last).map(|i| {
            let d = on[(i + 1).min(last)].0 - on[i.saturating_sub(1)].0;
            (
                Rib {
                    at: on[i].0,
                    across: d.normalized().rot90(),
                    half: on[i].1 * 0.5,
                },
                c,
            )
        }));
    }

    /// The area between two lines of as many points each.
    pub fn band(&mut self, a: &[Pos2], b: &[Pos2], c: Color32) {
        let base = self.next();
        let mut rows = 0;
        let mut way = vec2(0.0, 1.0);
        for (p, q) in a.iter().zip(b) {
            let d = *q - *p;
            if d.length_sq() > 1.0e-6 {
                way = d.normalized();
            }
            let e = way * self.px * 0.5;
            let thin = (d.length() / self.px).min(1.0);
            let c = c.gamma_multiply(thin);
            self.put(*p - e, CLEAR);
            self.put(*p + e * thin, c);
            self.put(*q - e * thin, c);
            self.put(*q + e, CLEAR);
            rows += 1;
        }
        self.weave(base, 4, rows);
    }

    /// A filled outline without dents.
    pub fn blob(&mut self, pts: &[Pos2], c: Color32) {
        let n = pts.len();
        if n < 3 {
            return;
        }
        let mid = pts.iter().fold(Vec2::ZERO, |s, p| s + p.to_vec2()) / {
            #[allow(clippy::cast_precision_loss)]
            let n = n as f32;
            n
        };
        let base = self.next();
        for p in pts {
            let e = (p.to_vec2() - mid).normalized() * self.px * 0.5;
            self.put(*p - e, c);
            self.put(*p + e, CLEAR);
        }
        #[allow(clippy::cast_possible_truncation)]
        let n = n as u32;
        for i in 0..n {
            let (a, b) = (base + i * 2, base + (i + 1) % n * 2);
            if i > 0 && i + 1 < n {
                self.mesh.indices.extend([base, a, b]);
            }
            self.mesh.indices.extend([a, a + 1, b, a + 1, b + 1, b]);
        }
    }

    /// Any outline (slower: only for a few signs).
    pub fn fill(&mut self, path: &Path, m: &Affine, c: Color32) {
        let m = m.then(Affine {
            a: self.k,
            d: self.k,
            e: self.origin.x,
            f: self.origin.y,
            ..Affine::ID
        });
        let mut ink = Ink::new(self.ppp);
        ink.fill(&path.transform(&m), c);
        let mesh = ink.into_mesh();
        if !mesh.is_empty() {
            self.mesh.append_ref(&mesh);
        }
    }

    pub fn disc(&mut self, m: &Affine, x: f32, y: f32, r: f32, c: Color32) {
        self.oval(m, (x, y), (r, r), 0.0, c);
    }

    pub fn oval(&mut self, m: &Affine, at: (f32, f32), r: (f32, f32), turn: f32, c: Color32) {
        self.blob(&ring(m, at, r, turn), c);
    }
}

/// How many points an oval has.
const OVAL: usize = 18;

/// The outline of a turned oval. The first point always looks the same way, so two of these can be
/// the two sides of a ring.
fn ring(m: &Affine, at: (f32, f32), (rx, ry): (f32, f32), turn: f32) -> [Pos2; OVAL] {
    let (s, c) = turn.sin_cos();
    std::array::from_fn(|i| {
        #[allow(clippy::cast_precision_loss)]
        let a = i as f32 / OVAL as f32 * TAU - turn;
        let (y, x) = a.sin_cos();
        let (x, y) = (x * rx, y * ry);
        m.apply(pos2(at.0 + x * c - y * s, at.1 + x * s + y * c))
    })
}

fn hollow(pen: &mut Pen, m: &Affine, out: ((f32, f32), f32), hole: ((f32, f32), f32), c: Color32) {
    let a = ring(m, (0.0, 0.0), out.0, out.1);
    let b = ring(m, (0.0, 0.0), hole.0, hole.1);
    let close = |r: [Pos2; OVAL]| -> Vec<Pos2> { r.iter().copied().chain([r[0]]).collect() };
    pen.band(&close(a), &close(b), c);
}

/// A black note's head.
pub fn head(pen: &mut Pen, m: &Affine, c: Color32) {
    pen.oval(m, (0.0, 0.0), (0.66, 0.44), -0.38, c);
}
/// A note without a stem (held for long).
pub fn whole(pen: &mut Pen, m: &Affine, c: Color32) {
    hollow(pen, m, ((0.92, 0.52), 0.0), ((0.38, 0.40), -0.9), c);
}
/// A hollow head for a stem.
pub fn half(pen: &mut Pen, m: &Affine, c: Color32) {
    hollow(pen, m, ((0.70, 0.48), -0.38), ((0.55, 0.21), -0.55), c);
}
/// A hollow diamond: a note played in another way.
pub fn diamond(pen: &mut Pen, m: &Affine, c: Color32) {
    let q = |x: f32, y: f32| m.apply(pos2(x, y));
    let (a, b) = (0.74, 0.62);
    let out = [q(a, 0.0), q(0.0, b), q(-a, 0.0), q(0.0, -b), q(a, 0.0)];
    let hole = [
        q(0.40, -0.10),
        q(0.14, 0.36),
        q(-0.40, 0.10),
        q(-0.14, -0.36),
        q(0.40, -0.10),
    ];
    pen.band(&out, &hole, c);
}
/// A cross: a stroke on a drum.
pub fn cross(pen: &mut Pen, m: &Affine, c: Color32) {
    let q = |x: f32, y: f32| m.apply(pos2(x, y));
    let w = 0.19 * m.d;
    pen.line(q(-0.52, -0.46), q(0.52, 0.46), w, c);
    pen.line(q(-0.52, 0.46), q(0.52, -0.46), w, c);
}
/// Slashes over a stem: struck fast.
pub fn slashes(pen: &mut Pen, m: &Affine, x: f32, n: usize, c: Color32) {
    for j in 0..n {
        #[allow(clippy::cast_precision_loss)]
        let y = -1.75 - j as f32 * 0.62;
        let q = |x: f32, y: f32| m.apply(pos2(x, y));
        pen.band(
            &[q(x - 0.55, y + 0.32), q(x + 0.55, y - 0.16)],
            &[q(x - 0.55, y + 0.62), q(x + 0.55, y + 0.14)],
            c,
        );
    }
}
/// The tails of a single quick note, hanging from the top of its stem at `(x, y)`.
pub fn flags(pen: &mut Pen, m: &Affine, x: f32, y: f32, n: usize, c: Color32) {
    for j in 0..n {
        #[allow(clippy::cast_precision_loss)]
        let y = y + j as f32 * 0.85;
        let q = |dx: f32, dy: f32| m.apply(pos2(x + dx, y + dy));
        let a = bezier::<9>(q(0.0, 0.0), q(0.1, 0.8), q(1.15, 1.1), q(0.72, 2.5));
        let b = bezier::<9>(q(0.0, 1.0), q(0.3, 1.15), q(0.9, 1.5), q(0.72, 2.5));
        pen.band(&a, &b, c);
    }
}

fn bezier<const N: usize>(a: Pos2, b: Pos2, c: Pos2, d: Pos2) -> [Pos2; N] {
    std::array::from_fn(|i| {
        #[allow(clippy::cast_precision_loss)]
        let t = i as f32 / (N - 1) as f32;
        let u = 1.0 - t;
        (a.to_vec2() * (u * u * u)
            + b.to_vec2() * (3.0 * u * u * t)
            + c.to_vec2() * (3.0 * u * t * t)
            + d.to_vec2() * (t * t * t))
            .to_pos2()
    })
}

/// The curl that begins a stave of high notes.
pub fn treble(pen: &mut Pen, m: &Affine, c: Color32) {
    pen.brush(
        m,
        &[
            (0.10, 1.62, 0.05),
            (-0.42, 1.42, 0.16),
            (-0.60, 0.92, 0.22),
            (-0.34, 0.38, 0.30),
            (0.28, 0.16, 0.36),
            (0.92, 0.50, 0.40),
            (1.10, 1.16, 0.38),
            (0.72, 1.80, 0.26),
            (0.02, 2.02, 0.16),
            (-0.80, 1.78, 0.30),
            (-1.34, 1.08, 0.50),
            (-1.36, 0.18, 0.58),
            (-0.86, -0.70, 0.52),
            (-0.12, -1.48, 0.42),
            (0.46, -2.26, 0.40),
            (0.68, -3.10, 0.42),
            (0.54, -3.86, 0.30),
            (0.26, -4.30, 0.10),
            (-0.04, -4.02, 0.12),
            (-0.26, -3.30, 0.17),
            (-0.24, -2.30, 0.18),
            (0.00, -0.60, 0.19),
            (0.30, 1.30, 0.19),
            (0.50, 2.60, 0.19),
            (0.40, 3.42, 0.19),
            (-0.06, 3.76, 0.20),
            (-0.56, 3.62, 0.16),
            (-0.74, 3.30, 0.10),
        ],
        c,
    );
    pen.disc(m, -0.42, 3.13, 0.40, c);
}
/// The sign that begins a stave of low notes.
pub fn bass(pen: &mut Pen, m: &Affine, c: Color32) {
    pen.brush(
        m,
        &[
            (-1.02, -0.94, 0.14),
            (-0.92, -1.56, 0.18),
            (-0.30, -1.96, 0.20),
            (0.38, -1.74, 0.40),
            (0.66, -1.00, 0.58),
            (0.42, -0.04, 0.54),
            (-0.24, 0.90, 0.36),
            (-1.20, 1.70, 0.08),
        ],
        c,
    );
    pen.disc(m, -0.68, -0.98, 0.40, c);
    pen.disc(m, 1.36, -1.5, 0.22, c);
    pen.disc(m, 1.36, -0.5, 0.22, c);
}
/// The sign that begins a stave of middle notes.
pub fn alto(pen: &mut Pen, m: &Affine, c: Color32) {
    let q = |x: f32, y: f32| m.apply(pos2(x, y));
    pen.line(q(-1.14, -2.0), q(-1.14, 2.0), 0.46 * m.a, c);
    pen.line(q(-0.66, -2.0), q(-0.66, 2.0), 0.14 * m.a, c);
    for s in [-1.0, 1.0] {
        pen.brush(
            m,
            &[
                (-0.62, 0.02 * s, 0.06),
                (-0.20, 0.34 * s, 0.22),
                (0.06, 0.78 * s, 0.10),
                (0.44, 0.54 * s, 0.16),
                (0.90, 0.72 * s, 0.44),
                (1.06, 1.26 * s, 0.54),
                (0.80, 1.80 * s, 0.28),
                (0.30, 1.96 * s, 0.12),
                (-0.10, 1.74 * s, 0.14),
            ],
            c,
        );
        pen.disc(m, 0.10, 1.46 * s, 0.30, c);
    }
}
/// The sign that begins a stave of drums.
pub fn drums(pen: &mut Pen, m: &Affine, c: Color32) {
    let q = |x: f32, y: f32| m.apply(pos2(x, y));
    for x in [-0.5, 0.3] {
        pen.line(q(x, -1.0), q(x, 1.0), 0.48 * m.a, c);
    }
}
/// A silence, one beat long.
pub fn rest(pen: &mut Pen, m: &Affine, c: Color32) {
    pen.fill(
        &Path::svg("M-.34-1.52L.44-.62C.14-.36 .06-.02 .56.62C.12.42-.32.62.14 1.42C-.66 1.0-.62.22.02.36L-.44-.2C-.06-.52 0-.92-.34-1.52Z"),
        m,
        c,
    );
}
/// A silence that lasts the whole bar: it hangs from a line.
pub fn long_rest(pen: &mut Pen, m: &Affine, c: Color32) {
    let q = |x: f32, y: f32| m.apply(pos2(x, y));
    pen.band(
        &[q(-0.9, -1.0), q(0.9, -1.0)],
        &[q(-0.9, -0.48), q(0.9, -0.48)],
        c,
    );
}
/// Hold here until told to go on. `m` maps a half circle of radius 1 standing on y = 0.
pub fn fermata(pen: &mut Pen, m: &Affine, c: Color32) {
    let q = |x: f32, y: f32| m.apply(pos2(x, y));
    let side = |s: f32| -> ([Pos2; 17], [Pos2; 17]) {
        (
            bezier(q(-s, 0.0), q(-s, -0.62), q(-0.56 * s, -1.0), q(0.0, -1.0)),
            bezier(
                q(-0.955 * s, 0.0),
                q(-0.88 * s, -0.46),
                q(-0.5 * s, -0.74),
                q(0.0, -0.74),
            ),
        )
    };
    let ((a, b), (mut a2, mut b2)) = (side(1.0), side(-1.0));
    a2.reverse();
    b2.reverse();
    let join = |x: &[Pos2], y: &[Pos2]| [x, &y[1..]].concat();
    pen.band(&join(&a, &a2), &join(&b, &b2), c);
    pen.disc(m, 0.0, -0.16, 0.155, c);
}
/// The nib splits: spilled ink with drops thrown up.
pub fn blot(pen: &mut Pen, m: &Affine, big: f32, c: Color32) {
    const ARMS: [f32; 19] = [
        1.5, 1.15, 1.9, 1.2, 1.6, 1.1, 1.35, 1.05, 1.7, 1.15, 2.5, 1.2, 1.75, 1.1, 3.1, 1.25, 1.8,
        1.15, 2.2,
    ];
    const DROPS: [(f32, f32, f32); 9] = [
        (1.5, -4.1, 0.34),
        (2.2, -2.9, 0.17),
        (1.1, -5.6, 0.2),
        (-1.3, -4.5, 0.26),
        (2.5, -4.9, 0.12),
        (-1.9, -3.4, 0.13),
        (-0.9, -6.1, 0.11),
        (1.9, -6.6, 0.1),
        (-2.2, -5.3, 0.09),
    ];
    let n = ARMS.len();
    let at = |i: usize| {
        #[allow(clippy::cast_precision_loss)]
        let a = (i % n) as f32 / n as f32 * TAU + 0.4;
        pos2(
            a.cos() * ARMS[i % n] * 0.86 * big,
            (-0.6 + a.sin() * ARMS[i % n] * 1.05) * big,
        )
    };
    let mid = |i: usize| (at(i) + at(i + 1).to_vec2()).to_vec2() * 0.5;
    let mut p = Path::new();
    p.to(mid(0).to_pos2());
    for i in 1..=n {
        p.quad(at(i), mid(i).to_pos2());
    }
    p.close();
    pen.fill(&p, m, c);
    for (x, y, r) in DROPS {
        pen.oval(m, (x * big, y * big), (r * big, r * 1.15 * big), 0.0, c);
    }
}
/// The music breaks off here: two leaning strokes.
pub fn broken_off(pen: &mut Pen, m: &Affine, c: Color32) {
    let q = |x: f32, y: f32| m.apply(pos2(x, y));
    for x in [-0.45, 0.35] {
        pen.line(q(x - 0.35, 1.1), q(x + 0.55, -3.1), 0.26 * m.a, c);
    }
}
