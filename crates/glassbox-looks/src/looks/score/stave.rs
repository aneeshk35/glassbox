//! The stave: a curve the five lines follow, how it sways when plucked, and the notes on it.

use egui::{Color32, Pos2, Vec2, pos2, vec2};

use super::pen::{self, Pen, Rib};
use super::plan::{Fig, Item};
use crate::kit::{Affine, mix};

/// Points that shape a stave.
pub const KNOTS: usize = 10;

/// Where the middle line runs and how far apart the lines are, both changing along x.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    pub x: [f32; KNOTS],
    pub y: [f32; KNOTS],
    pub s: [f32; KNOTS],
}

impl Curve {
    fn ease(&self, v: &[f32; KNOTS], x: f32) -> f32 {
        let xs = &self.x;
        let last = KNOTS - 1;
        let d = |i: usize, j: usize| (v[j] - v[i]) / (xs[j] - xs[i]).max(1.0e-3);
        if x <= xs[0] {
            return v[0] + (x - xs[0]) * d(0, 1);
        }
        if x >= xs[last] {
            return v[last] + (x - xs[last]) * d(last - 1, last);
        }
        let i = (1..last).find(|i| x < xs[*i]).unwrap_or(last) - 1;
        let m = |j: usize| {
            if j == 0 {
                d(0, 1)
            } else if j >= last {
                d(last - 1, last)
            } else {
                d(j - 1, j + 1)
            }
        };
        let h = xs[i + 1] - xs[i];
        let k = (x - xs[i]) / h;
        let (k2, k3) = (k * k, k * k * k);
        (2.0 * k3 - 3.0 * k2 + 1.0) * v[i]
            + (k3 - 2.0 * k2 + k) * m(i) * h
            + (3.0 * k2 - 2.0 * k3) * v[i + 1]
            + (k3 - k2) * m(i + 1) * h
    }
    pub fn y(&self, x: f32) -> f32 {
        self.ease(&self.y, x)
    }
    pub fn s(&self, x: f32) -> f32 {
        self.ease(&self.s, x).max(0.5)
    }
    pub fn mix(&self, to: &Curve, t: f32) -> Curve {
        let f = |a: &[f32; KNOTS], b: &[f32; KNOTS]| std::array::from_fn(|i| mix(a[i], b[i], t));
        Curve {
            x: f(&self.x, &to.x),
            y: f(&self.y, &to.y),
            s: f(&self.s, &to.s),
        }
    }
}

/// Turns staff spaces along a stave into places and back.
#[derive(Clone, Debug, Default)]
pub struct Ruler {
    x0: f32,
    step: f32,
    cum: Vec<f32>,
}

impl Ruler {
    pub fn new(c: &Curve, x0: f32, x1: f32) -> Ruler {
        const N: usize = 96;
        #[allow(clippy::cast_precision_loss)]
        let step = ((x1 - x0) / N as f32).max(0.1);
        let mut cum = Vec::with_capacity(N + 1);
        let mut q = 0.0;
        for i in 0..=N {
            cum.push(q);
            #[allow(clippy::cast_precision_loss)]
            let x = x0 + (i as f32 + 0.5) * step;
            q += step / c.s(x);
        }
        Ruler { x0, step, cum }
    }
    pub fn len(&self) -> f32 {
        self.cum.last().copied().unwrap_or(0.0)
    }
    pub fn x(&self, q: f32) -> f32 {
        let n = self.cum.len();
        if n < 2 {
            return self.x0;
        }
        let i = self.cum.partition_point(|c| *c <= q).clamp(1, n - 1);
        let (a, b) = (self.cum[i - 1], self.cum[i]);
        #[allow(clippy::cast_precision_loss)]
        let at = i as f32 - 1.0 + (q - a) / (b - a).max(1.0e-6);
        self.x0 + at * self.step
    }
    pub fn q(&self, x: f32) -> f32 {
        let n = self.cum.len();
        if n < 2 {
            return 0.0;
        }
        let at = (x - self.x0) / self.step;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let i = (at.max(0.0) as usize).min(n - 2);
        #[allow(clippy::cast_precision_loss)]
        mix(self.cum[i], self.cum[i + 1], at - i as f32)
    }
}

/// Something that made the strings move: where, how long ago, how hard.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pluck {
    x: f32,
    /// The wave it sends out: how high now, how wide, and its turn.
    high: f32,
    wide: f32,
    turn: f32,
}

impl Pluck {
    pub fn new(x: f32, age: f32, hard: f32) -> Pluck {
        let fall = (-age * 2.5).exp() - (-PLUCK_S * 2.5).exp();
        Pluck {
            x,
            high: hard * (age * 9.0).min(1.0) * fall.max(0.0),
            wide: 70.0 + 300.0 * age,
            turn: age * 25.0,
        }
    }
    fn at(&self, line: f32, x: f32) -> f32 {
        let d = (x - self.x).abs();
        if d >= self.wide * 2.2 {
            return 0.0;
        }
        let u = d / self.wide;
        self.high * (self.turn - d * 0.045 + line * 0.55).sin() * (-u * u).exp()
    }
}

/// How long a pluck can be seen.
pub const PLUCK_S: f32 = 2.2;

/// A stave as it is this moment.
pub struct Warp<'a> {
    pub curve: &'a Curve,
    /// How far below the main stave (spaces of it), and how big next to it.
    pub off: f32,
    pub size: f32,
    pub plucks: &'a [Pluck],
    /// The music being written stands out: where, how much, how wide around.
    pub swell: (f32, f32, f32),
}

impl Warp<'_> {
    fn bulge(&self, x: f32) -> f32 {
        let d = (x - self.swell.0) / self.swell.2.max(1.0);
        if self.swell.1 <= 0.0 || d.abs() > 3.0 {
            0.0
        } else {
            self.swell.1 * (-d * d).exp()
        }
    }
    pub fn s(&self, x: f32) -> f32 {
        self.curve.s(x) * self.size * (1.0 + self.bulge(x))
    }
    pub fn base(&self, x: f32) -> f32 {
        self.curve.y(x) + self.off * self.curve.s(x)
    }
    fn sway(&self, line: f32, x: f32) -> f32 {
        self.plucks.iter().map(|p| p.at(line, x)).sum()
    }
    /// The height of place `v` (spaces below the middle line) at `x`.
    pub fn y(&self, x: f32, v: f32) -> f32 {
        let s = self.s(x);
        let w = if self.plucks.is_empty() {
            0.0
        } else {
            self.sway(v + 2.0, x)
        };
        self.base(x) + (v + w) * s
    }
    pub fn slope(&self, x: f32) -> f32 {
        (self.base(x + 4.0) - self.base(x - 4.0)) / 8.0
    }
    /// Where a sign stands: upright, but sheared along the stave.
    pub fn at(&self, x: f32, v: f32, z: f32) -> Affine {
        let k = self.s(x) * z;
        Affine {
            a: k,
            b: self.slope(x) * k,
            c: 0.0,
            d: k,
            e: x,
            f: self.y(x, v),
        }
    }
    /// A stroke that follows the stave, `w` spaces thick, from height `v0` to `v1`.
    pub fn along(&self, pen: &mut Pen, x: [f32; 2], v: [f32; 2], w: f32, c: Color32) {
        if x[1] <= x[0] {
            return;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = (((x[1] - x[0]) / 14.0).ceil() as usize).clamp(1, 60);
        pen.ribs((0..=n).map(|i| {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / n as f32;
            let at = mix(x[0], x[1], t);
            let rib = Rib {
                at: pos2(at, self.y(at, mix(v[0], v[1], t))),
                across: vec2(0.0, 1.0),
                half: w * self.s(at) * 0.5,
            };
            (rib, c)
        }));
    }
    /// An upright line across the stave.
    pub fn bar(&self, pen: &mut Pen, x: f32, v: [f32; 2], w: f32, c: Color32) {
        pen.line(
            pos2(x, self.y(x, v[0]) - 0.4),
            pos2(x, self.y(x, v[1]) + 0.4),
            w * self.s(x),
            c,
        );
    }

    /// The five lines from `x0` to `x1`: `ink` up to `head`, `rest` after it. `fade` lets the ends
    /// run out into the paper (how far at each).
    #[allow(clippy::too_many_arguments)]
    pub fn strings(
        &self,
        pen: &mut Pen,
        x: [f32; 2],
        head: f32,
        ink: Color32,
        rest: Color32,
        shift: Vec2,
        fat: f32,
        fade: [f32; 2],
    ) {
        if x[1] <= x[0] {
            return;
        }
        let head = head.clamp(x[0], x[1]);
        let step = if self.plucks.is_empty() || fat > 1.2 {
            16.0
        } else {
            11.0
        };
        // The curve is the same for all five lines.
        let mut xs: Vec<(f32, f32, f32, Color32)> = Vec::with_capacity(220);
        let mut lay = |a: f32, b: f32, c: Color32| {
            if b - a < 0.01 {
                return;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let n = (((b - a) / step).ceil() as usize).clamp(1, 400);
            for i in 0..=n {
                #[allow(clippy::cast_precision_loss)]
                let at = mix(a, b, i as f32 / n as f32);
                let edge = |d: f32, f: f32| {
                    if f > 0.0 {
                        (d / f).clamp(0.0, 1.0)
                    } else {
                        1.0
                    }
                };
                xs.push((
                    at,
                    self.base(at),
                    self.s(at),
                    c.gamma_multiply(edge(at - x[0], fade[0]) * edge(x[1] - at, fade[1])),
                ));
            }
        };
        lay(x[0], head, ink);
        lay(head, x[1], rest);
        for line in -2i8..=2 {
            let v = f32::from(line);
            pen.ribs(xs.iter().map(|&(x, y, s, c)| {
                let half = (0.052 * s).max(0.42) * fat;
                (
                    Rib {
                        at: pos2(x, y + (v + self.sway(v + 2.0, x)) * s) + shift,
                        across: vec2(0.0, 1.0),
                        half,
                    },
                    c,
                )
            }));
        }
    }
}

/// How much of a step is written, and how fresh the ink is.
#[derive(Clone, Copy)]
pub struct Wet {
    /// Only what stands left of here.
    pub upto: f32,
    /// Seconds since it began (large: long ago).
    pub age: f32,
    /// It still runs: notes swell as they appear.
    pub open: bool,
    /// Fine details may be left out (small print).
    pub small: bool,
}

/// A sign appears a little too big and settles.
fn pop(age: f32) -> f32 {
    if age > 1.0 {
        1.0
    } else {
        1.0 + 0.7 * (-age.max(0.0) * 8.0).exp()
    }
}

/// Writes one step between `x[0]` and `x[1]`.
#[allow(clippy::too_many_lines)]
pub fn figure(pen: &mut Pen, w: &Warp, it: &Item, x: [f32; 2], wet: Wet, c: Color32) {
    let k = (x[1] - x[0]) / it.w.max(0.1);
    let s0 = w.s(x[0]);
    let seen = |x: f32| x <= wet.upto + 0.5;
    let fresh = |at: f32| {
        if wet.open {
            1.0 + 0.32 * (-(wet.upto - at).max(0.0) / 5.0).exp()
        } else {
            1.0
        }
    };
    let big = pop(wet.age);
    // The last note's place, for a blot when it failed.
    let mut end = (x[0] + s0, 0.0);
    match &it.fig {
        Fig::Ask => {
            let at = x[0] + s0 * 1.1;
            let m = w.at(at, 1.0, big);
            pen::half(pen, &m, c);
            stem(pen, &m, 0.62, -0.1, -3.5, c);
        }
        Fig::Rest => pen::rest(pen, &w.at(x[0] + s0 * 1.2, 0.0, 0.5 + 0.5 * big), c),
        Fig::Held { high } => {
            let at = x[0] + s0 * 1.1;
            for v in [*high, high - 1.0] {
                pen::whole(pen, &w.at(at, v, big), c);
                let to = wet.upto.min(x[1] - s0 * 0.7);
                w.along(pen, [at + s0 * 1.3, to], [v, v], 0.3, c);
            }
            end = (at + s0 * 2.4, *high);
        }
        Fig::Climb { n } => {
            #[allow(clippy::cast_precision_loss)]
            let last = (*n).max(2) as f32 - 1.0;
            let (a, b) = (x[0] + 0.9 * s0, x[0] + (0.9 + last * 1.15) * k);
            #[allow(clippy::cast_precision_loss)]
            let notes: Vec<(f32, f32)> = (0..*n)
                .map(|i| i as f32 / last)
                .map(|t| (mix(a, b, t), 3.0 - t * 5.5))
                .filter(|p| seen(p.0))
                .collect();
            for (x, v) in &notes {
                pen::head(pen, &w.at(*x, *v, 0.74 * fresh(*x)), c);
                let d = w.s(*x) * 0.44;
                pen.line(
                    pos2(x + d, w.y(*x, *v)),
                    pos2(x + d, w.y(*x, v - 2.7)),
                    0.11 * w.s(*x),
                    c,
                );
            }
            if let (Some(f), Some(z)) = (notes.first(), notes.last())
                && notes.len() > 1
            {
                let d = s0 * 0.44;
                for o in [0.0, 0.62] {
                    w.along(
                        pen,
                        [f.0 + d - 0.4, z.0 + d + 0.4],
                        [f.1 - 2.7 + o, z.1 - 2.7 + o],
                        0.38,
                        c,
                    );
                }
                end = (z.0, z.1);
            }
        }
        Fig::Rolled => {
            let t = if wet.age > 0.5 {
                1.0
            } else {
                1.0 - (1.0 - wet.age.max(0.0) / 0.5).powi(3)
            };
            let at = x[0] + s0 * 0.7;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let n = (40.0 * t) as usize;
            let mut ribs: Vec<(Rib, Color32)> = Vec::with_capacity(n + 1);
            let wave = |i: usize| {
                #[allow(clippy::cast_precision_loss)]
                let i = i as f32;
                pos2(
                    at + (i * 1.25).sin() * s0 * 0.24,
                    w.y(at, 3.0 - i / 40.0 * 6.4),
                )
            };
            for i in 0..=n {
                let d = wave(i + 1) - wave(i.saturating_sub(1));
                ribs.push((
                    Rib {
                        at: wave(i),
                        across: d.normalized().rot90(),
                        half: 0.13 * s0,
                    },
                    c,
                ));
            }
            pen.ribs(ribs);
            if t > 0.95 {
                let m = w.at(at, -3.7, 1.0);
                pen.blob(
                    &[
                        m.apply(pos2(0.0, -0.75)),
                        m.apply(pos2(0.42, 0.35)),
                        m.apply(pos2(-0.42, 0.35)),
                    ],
                    c,
                );
            }
            let to = wet.upto.min(x[1] - s0);
            for (i, v) in [2.5, 1.0, -0.5, -2.0].into_iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let age = wet.age - 0.1 - i as f32 * 0.09;
                if age > 0.0 {
                    let hx = at + s0 * 1.7;
                    pen::whole(pen, &w.at(hx, v, pop(age)), c);
                    w.along(pen, [hx + s0 * 1.25, to], [v, v], 0.2, c);
                }
            }
            end = (at + s0 * 3.4, -1.0);
        }
        Fig::Call { .. } => {
            let at = x[0] + s0 * 0.7;
            let v = 0.5 - f32::from(u8::try_from(it.seq % 3).unwrap_or(0)) * 0.5;
            let m = w.at(at, v, big);
            pen::head(pen, &m, c);
            stem(pen, &m, 0.58, -0.1, -3.4, c);
            pen::flags(pen, &m, 0.58, -3.4, 1, c);
            end = (at, v);
        }
        Fig::Run { notes, beams } => {
            let place = |n: &(f32, f32, u8)| x[0] + (0.9 + n.0) * k;
            let mut i = 0;
            while i < notes.len() {
                let g = notes[i].2;
                let to = notes[i..]
                    .iter()
                    .position(|n| n.2 != g)
                    .map_or(notes.len(), |p| i + p);
                let group = &notes[i..to];
                i = to;
                run(pen, w, group, *beams, &place, &wet, &seen, &fresh, c);
            }
            if let Some(n) = notes.last() {
                end = (place(n), n.1);
            }
        }
        Fig::Drum { n } => {
            let mut hits: Vec<f32> = Vec::with_capacity(*n);
            for i in 0..*n {
                #[allow(clippy::cast_precision_loss)]
                let at = x[0] + (1.3 + i as f32 * 2.1) * k.min(s0 * 1.6);
                if !seen(at) {
                    break;
                }
                let m = w.at(at, 0.0, fresh(at));
                pen::cross(pen, &m, c);
                stem(pen, &m, 0.5, -0.45, -3.9, c);
                pen::slashes(pen, &m, 0.5, 3, c);
                hits.push(at);
            }
            if let (Some(a), Some(b)) = (hits.first(), hits.last())
                && hits.len() > 1
            {
                let d = w.s(*a) * 0.5;
                w.along(pen, [a + d - 0.6, b + d + 0.6], [-3.9, -3.9], 0.5, c);
            }
            if it.failed {
                let z = x[1];
                let at = z - s0 * 3.9;
                let m = w.at(at, -0.35, if wet.small { 0.9 } else { 1.0 });
                // Every note of the scale at once.
                for j in 0..9 {
                    #[allow(clippy::cast_precision_loss)]
                    let y = -2.4 + j as f32 * 0.6;
                    pen.oval(
                        &m,
                        (if j % 2 == 0 { -0.6 } else { 0.6 }, y),
                        (0.8, 0.44),
                        -0.38,
                        c,
                    );
                }
                let q = |x: f32, y: f32| m.apply(pos2(x, y));
                pen.line(q(0.0, -6.6), q(0.0, 2.4), 0.17 * m.a, c);
                pen::blot(pen, &m, 1.0, c);
                // Play it again.
                let s = w.s(z);
                for v in [-0.5, 0.5] {
                    pen.disc(&w.at(z - s * 1.35, v, 1.0), 0.0, 0.0, 0.25, c);
                }
                w.bar(pen, z - s * 0.8, [-2.0, 2.0], 0.14, c);
                w.bar(pen, z - s * 0.25, [-2.0, 2.0], 0.5, c);
                return;
            }
        }
        Fig::Odd => {
            for (i, v) in [0.5, -0.5].into_iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let at = x[0] + (1.2 + i as f32 * 2.2) * k.min(s0 * 1.6);
                if seen(at) {
                    let m = w.at(at, v, fresh(at));
                    pen::diamond(pen, &m, c);
                    stem(pen, &m, 0.68, 0.0, -3.4, c);
                    end = (at, v);
                }
            }
        }
        Fig::Silent => pen::long_rest(pen, &w.at(mix(x[0], x[1], 0.5), 0.0, 1.0), c),
        Fig::Close => {
            for (i, v) in [2.0, 1.0, 0.0, -1.0, -2.0].into_iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let age = wet.age - i as f32 * 0.05;
                if age > 0.0 {
                    pen::whole(pen, &w.at(x[0] + s0 * 1.2, v, pop(age) * 0.98), c);
                }
            }
        }
    }
    if it.failed && !matches!(it.fig, Fig::Drum { .. }) {
        pen::blot(pen, &w.at(end.0 + s0 * 0.4, end.1, 0.62), 1.0, c);
    }
}

fn stem(pen: &mut Pen, m: &Affine, x: f32, y0: f32, y1: f32, c: Color32) {
    pen.line(m.apply(pos2(x, y0)), m.apply(pos2(x, y1)), 0.13 * m.a, c);
}

/// One group of quick notes under its beams.
#[allow(clippy::too_many_arguments)]
fn run(
    pen: &mut Pen,
    w: &Warp,
    group: &[(f32, f32, u8)],
    beams: usize,
    place: &dyn Fn(&(f32, f32, u8)) -> f32,
    wet: &Wet,
    seen: &dyn Fn(f32) -> bool,
    fresh: &dyn Fn(f32) -> f32,
    c: Color32,
) {
    let (Some(a), Some(z)) = (group.first(), group.last()) else {
        return;
    };
    let shown: Vec<(f32, f32)> = group
        .iter()
        .map(|n| (place(n), n.1))
        .filter(|n| seen(n.0))
        .collect();
    let Some(last) = shown.last() else { return };
    #[allow(clippy::cast_precision_loss)]
    let more = beams as f32 - 1.0;
    let (xa, xz) = (place(a), place(z));
    let top = group.iter().map(|n| n.1).fold(f32::INFINITY, f32::min) - 3.1 - more * 0.35;
    let tilt = ((z.1 - a.1) * 0.3).clamp(-0.7, 0.7);
    let len = (xz - xa).max(1.0);
    let beam = |x: f32| top + tilt * ((x - xa) / len - 0.5);
    for (x, v) in &shown {
        let d = w.s(*x) * 0.6;
        pen::head(pen, &w.at(*x, *v, fresh(*x)), c);
        pen.line(
            pos2(x + d, w.y(*x, v - 0.12)),
            pos2(x + d, w.y(x + d, beam(*x))),
            0.13 * w.s(*x),
            c,
        );
        if *v >= 3.0 {
            let m = w.at(*x, 3.0, 1.0);
            pen.line(
                m.apply(pos2(-1.0, 0.0)),
                m.apply(pos2(1.0, 0.0)),
                0.14 * m.a,
                c,
            );
        }
    }
    let d = w.s(xa) * 0.6;
    if group.len() == 1 {
        pen::flags(pen, &w.at(xa, top, 1.0), 0.6, 0.0, beams.min(2), c);
        return;
    }
    let to = if wet.open {
        last.0.max(wet.upto - d).min(xz)
    } else {
        xz
    };
    for b in 0..beams {
        #[allow(clippy::cast_precision_loss)]
        let o = b as f32 * 0.76;
        w.along(
            pen,
            [xa + d - 0.6, to + d + 0.6],
            [beam(xa) + o, beam(to) + o],
            0.48,
            c,
        );
    }
}

/// A long curve over the music between two heights.
#[allow(clippy::too_many_arguments)]
pub fn slur(
    pen: &mut Pen,
    w: &Warp,
    x: [f32; 2],
    v: [f32; 2],
    high: f32,
    thick: f32,
    upto: f32,
    c: Color32,
) {
    const N: usize = 60;
    let side = |i: usize, s: f32| -> Pos2 {
        #[allow(clippy::cast_precision_loss)]
        let u = (1.0 - (i as f32 / N as f32 * std::f32::consts::PI).cos()) * 0.5;
        let at = mix(x[0], x[1], u);
        let arc = 4.0 * u * (1.0 - u);
        let y = w.base(at) + (mix(v[0], v[1], u) - high * arc.powf(0.62)) * w.s(at);
        pos2(at, y + s * (0.05 + thick * arc.powf(0.9)) * w.s(at) * 0.5)
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let n = (N as f32 * upto.clamp(0.0, 1.0)).ceil() as usize;
    if n == 0 {
        return;
    }
    let a: Vec<Pos2> = (0..=n).map(|i| side(i, -1.0)).collect();
    let b: Vec<Pos2> = (0..=n).map(|i| side(i, 1.0)).collect();
    pen.band(&a, &b, c);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve() -> Curve {
        Curve {
            x: [
                -40.0, 150.0, 330.0, 480.0, 660.0, 834.0, 1000.0, 1180.0, 1340.0, 1480.0,
            ],
            y: [
                664.0, 650.0, 618.0, 565.0, 480.0, 382.0, 302.0, 246.0, 222.0, 214.0,
            ],
            s: [7.6, 8.3, 9.1, 9.9, 11.0, 12.4, 14.0, 16.1, 18.8, 22.5],
        }
    }

    #[test]
    fn spaces_and_places_agree() {
        let c = curve();
        let r = Ruler::new(&c, 82.0, 1400.0);
        assert!(r.len() > 80.0 && r.len() < 140.0, "{}", r.len());
        for x in [82.0, 200.0, 777.0, 1399.0] {
            assert!((r.x(r.q(x)) - x).abs() < 0.5);
        }
    }

    #[test]
    fn the_curve_passes_its_points() {
        let c = curve();
        for i in 0..KNOTS {
            assert!((c.y(c.x[i]) - c.y[i]).abs() < 0.1);
        }
        let mid = c.mix(&c, 0.5);
        assert!((mid.y(700.0) - c.y(700.0)).abs() < 1.0e-3);
    }
}
