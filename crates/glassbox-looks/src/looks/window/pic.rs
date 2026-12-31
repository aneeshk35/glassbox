//! The pictures in the window: which pieces of glass there are, where the lead runs, and which
//! part of the picture each kind of step lights.
//!
//! Units: the sill is at y = 756 and the great arch is centred on x = 456 (see `glass.wgsl`).

use std::f32::consts::{PI, TAU};
use std::fmt::Write as _;

use egui::{Pos2, Rect, pos2, vec2};

use crate::kit::{Path, mix};

pub const CX: f32 = 456.0;
pub const SP: f32 = 330.0;
pub const R: f32 = 276.0;
pub const RO: f32 = 306.0;
pub const SILL: f32 = 756.0;
/// Middles of the two side windows, their width, and where their arches begin.
pub const LAN: [f32; 2] = [76.0, 836.0];
const LW: f32 = 100.0;
const LSP: f32 = 398.0;
/// What the baked glass covers.
pub const GLASS: Rect = Rect {
    min: Pos2 { x: 10.0, y: 14.0 },
    max: Pos2 { x: 900.0, y: 766.0 },
};

/// What a part of the picture stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    Prompt,
    Think,
    Read,
    Search,
    Edit,
    /// The test run (the ship's hull).
    Test,
    /// Other commands and tools.
    Run,
    Reply,
    /// Blazes when the agent needs the user.
    Moon,
    /// The day: the timeline.
    Day,
    /// Side window: a helper is here, its changes, its reading.
    Head(u8),
    Body(u8),
    Water(u8),
}

/// One piece of glass.
#[derive(Clone, Debug)]
pub struct Cell {
    pts: Vec<Pos2>,
    /// Width of the lead round it.
    lead: f32,
    pub region: usize,
    /// Which of a colour's six tones, how much lighter (or darker), and how pale it is.
    pub tone: usize,
    pub shade: f32,
    pub pale: f32,
    /// A number of its own, 0..=1.
    pub rn: f32,
    pub mid: Pos2,
    /// Enough of it shows, outside its neighbours, to stand for something.
    pub seen: bool,
}

/// The way light runs through a region: direction, start, length; no direction: outward from
/// the moon.
pub type Fill = [f32; 4];

/// A part of the picture with an outline of its own.
#[derive(Clone, Debug)]
pub struct Region {
    pub part: Part,
    outline: Vec<Pos2>,
    clip: Clip,
    pub fill: Fill,
    /// Its turn among the regions of its part. Regions with the same turn light together.
    pub rank: usize,
    /// Its pieces, an index range of [`Picture::cells`].
    pub from: usize,
    pub to: usize,
    /// The line its name follows, and where on it the name is centred (0..=1).
    pub name: Option<(Vec<Pos2>, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clip {
    Outer,
    Inner,
    Side(u8),
}

#[derive(Clone, Debug)]
enum Op {
    /// The lead of a region: its pieces, then its outline of this width.
    Region(usize, f32),
    Line(Vec<Pos2>, bool, f32, Clip),
    /// Solid lead.
    Solid(Vec<Pos2>, Clip),
}

/// Which picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Which {
    Ship,
    Rose,
}

/// A picture, ready to be lit.
#[derive(Clone, Debug)]
pub struct Picture {
    pub which: Which,
    pub cells: Vec<Cell>,
    pub regions: Vec<Region>,
    ops: Vec<Op>,
    /// Broken lines (shown where a step failed): points and width.
    cracks: Vec<(Vec<Pos2>, f32)>,
    pub moon: (Pos2, f32),
}

/// A piece before its colour is chosen.
#[derive(Clone, Debug, Default)]
struct Proto {
    pts: Vec<Pos2>,
    row: usize,
    i: usize,
    u: f32,
    v: f32,
    w: Option<f32>,
}

impl Proto {
    fn of(pts: &[(f32, f32)]) -> Proto {
        Proto {
            pts: pts.iter().map(|(x, y)| pos2(*x, *y)).collect(),
            ..Proto::default()
        }
    }
}

/// How a region's pieces are coloured: tone, shade, pale.
type Tint = (usize, f32, f32);

/// The same scatter every time.
pub struct Rnd(u64);

impl Rnd {
    pub fn new(seed: u64) -> Rnd {
        Rnd(seed)
    }
    #[allow(clippy::cast_precision_loss)]
    pub fn next(&mut self) -> f32 {
        self.0 = self.0 * 16807 % 2_147_483_647;
        (self.0 as f64 / 2_147_483_647.0) as f32
    }
}

struct Builder {
    rnd: Rnd,
    p: Picture,
}

#[allow(clippy::cast_precision_loss)]
fn n(i: usize) -> f32 {
    i as f32
}

fn on_circle(c: Pos2, a: f32, r: f32) -> Pos2 {
    c + vec2(a.cos(), a.sin()) * r
}

fn disc(c: Pos2, r: f32) -> Vec<Pos2> {
    (0..72)
        .map(|i| on_circle(c, n(i) / 72.0 * TAU, r))
        .collect()
}

fn boxed(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<Pos2> {
    vec![pos2(x0, y0), pos2(x1, y0), pos2(x1, y1), pos2(x0, y1)]
}

fn flat(p: &Path) -> Vec<Pos2> {
    p.flatten(0.15)
        .into_iter()
        .next()
        .map(|p| p.pts)
        .unwrap_or_default()
}

fn curve(f: impl Fn(f32) -> Pos2) -> Vec<Pos2> {
    (0..=60).map(|i| f(n(i) / 60.0)).collect()
}

/// The great arch of radius `r`.
pub fn arch(r: f32) -> Vec<Pos2> {
    let mut p = vec![pos2(CX - r, SILL), pos2(CX - r, SP)];
    p.extend((1..64).map(|i| on_circle(pos2(CX, SP), PI + PI * n(i) / 64.0, r)));
    p.extend([pos2(CX + r, SP), pos2(CX + r, SILL)]);
    p
}

/// A pointed arch `w` wide.
fn pointed(cx: f32, w: f32, spring: f32, base: f32) -> Vec<Pos2> {
    let (x0, x1) = (cx - w / 2.0, cx + w / 2.0);
    let mut p = vec![pos2(x0, base), pos2(x0, spring)];
    p.extend((1..=20).map(|i| on_circle(pos2(x1, spring), PI + PI / 3.0 * n(i) / 20.0, w)));
    p.extend((1..20).map(|i| on_circle(pos2(x0, spring), -PI / 3.0 + PI / 3.0 * n(i) / 20.0, w)));
    p.extend([pos2(x1, spring), pos2(x1, base)]);
    p
}

pub fn lancet(side: usize) -> Vec<Pos2> {
    pointed(LAN[side.min(1)], LW, LSP, SILL)
}

fn bez(p: &[(f32, f32)], t: f32) -> Pos2 {
    let u = 1.0 - t;
    let k: &[f32] = &match p.len() {
        4 => vec![u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t],
        3 => vec![u * u, 2.0 * u * t, t * t],
        _ => vec![u, t],
    };
    p.iter().zip(k).fold(pos2(0.0, 0.0), |a, ((x, y), k)| {
        pos2(a.x + x * k, a.y + y * k)
    })
}

/// The outline of the patch `f` maps the unit square to.
fn patch_edge(f: &dyn Fn(f32, f32) -> Pos2) -> Vec<Pos2> {
    let mut a = Vec::with_capacity(124);
    a.extend((0..=30).map(|i| f(0.0, n(i) / 30.0)));
    a.extend((0..=30).map(|i| f(n(i) / 30.0, 1.0)));
    a.extend((0..=30).rev().map(|i| f(1.0, n(i) / 30.0)));
    a.extend((0..=30).rev().map(|i| f(n(i) / 30.0, 0.0)));
    a
}

/// Sharp rolling crests.
fn crest(i: usize, x: f32) -> f32 {
    const WV: [[f32; 4]; 4] = [
        [602.0, 20.0, 214.0, 0.16],
        [640.0, 19.0, 178.0, 0.62],
        [680.0, 20.0, 236.0, 0.30],
        [719.0, 17.0, 196.0, 0.80],
    ];
    let Some([b, a, l, f]) = WV.get(i) else {
        return SILL + 6.0;
    };
    let c = 0.5 + 0.5 * (TAU * (x / l + f)).cos();
    b + 7.0 - a * c.powf(2.1)
}

impl Builder {
    fn new(which: Which, moon: (Pos2, f32)) -> Builder {
        Builder {
            rnd: Rnd::new(7),
            p: Picture {
                which,
                cells: Vec::new(),
                regions: Vec::new(),
                ops: Vec::new(),
                cracks: Vec::new(),
                moon,
            },
        }
    }

    /// Rows and columns of pieces over the unit square, bent by `f`. Every other row is shifted.
    fn patch(
        &mut self,
        f: &dyn Fn(f32, f32) -> Pos2,
        vs: &[f32],
        cols: &[usize],
        slant: f32,
        stagger: bool,
    ) -> Vec<Proto> {
        let mut out = Vec::new();
        for r in 0..vs.len() - 1 {
            let m = cols[r];
            let shift = stagger && r % 2 == 1;
            let mut st = vec![0.0];
            for j in 1..m + usize::from(shift) {
                let off = if shift { 0.5 } else { 0.0 };
                st.push(
                    ((n(j) - off) / n(m) + (self.rnd.next() - 0.5) * 0.1 / n(m) * 3.0)
                        .clamp(0.0, 1.0),
                );
            }
            st.push(1.0);
            for j in 0..st.len() - 1 {
                let s = |q: f32| if q <= 0.0 || q >= 1.0 { 0.0 } else { slant };
                let (u0, u1, v0, v1) = (st[j], st[j + 1], vs[r], vs[r + 1]);
                let k = |i: usize| n(i) / 8.0;
                let mut a = Vec::with_capacity(33);
                a.extend((0..=8).map(|i| f(mix(u0 + s(u0) / 2.0, u1 + s(u1) / 2.0, k(i)), v0)));
                a.extend((1..=8).map(|i| f(u1 + s(u1) * (0.5 - k(i)), mix(v0, v1, k(i)))));
                a.extend((1..=8).map(|i| f(mix(u1 - s(u1) / 2.0, u0 - s(u0) / 2.0, k(i)), v1)));
                a.extend((1..8).map(|i| f(u0 - s(u0) * (0.5 - k(i)), mix(v1, v0, k(i)))));
                out.push(Proto {
                    pts: a,
                    row: r,
                    i: j,
                    u: f32::midpoint(u0, u1),
                    v: f32::midpoint(v0, v1),
                    w: None,
                });
            }
        }
        out
    }

    /// Rings of pieces round `c`.
    fn polar(&mut self, c: Pos2, rs: &[f32], ns: &[usize], off: f32, jitter: f32) -> Vec<Proto> {
        let mut out = Vec::new();
        for r in 0..rs.len() - 1 {
            let m = ns[r];
            let edge: Vec<f32> = (0..m)
                .map(|j| {
                    (n(j) + n(r % 2) * 0.5 + off + (self.rnd.next() - 0.5) * jitter) / n(m) * TAU
                })
                .collect();
            for j in 0..m {
                let a0 = edge[j];
                let a1 = if j + 1 < m {
                    edge[j + 1]
                } else {
                    edge[0] + TAU
                };
                out.push(Proto {
                    pts: wedge(c, a0, a1, rs[r], rs[r + 1]),
                    row: r,
                    i: j,
                    u: (a0 + a1) / 2.0,
                    v: 0.0,
                    w: None,
                });
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn region(
        &mut self,
        part: Part,
        fill: Fill,
        clip: Clip,
        outline: Vec<Pos2>,
        cells: Vec<Proto>,
        edge: f32,
        lead: f32,
        tint: impl Fn(&Proto, usize) -> Tint,
    ) -> usize {
        let region = self.p.regions.len();
        let from = self.p.cells.len();
        for (k, c) in cells.into_iter().enumerate() {
            let (tone, shade, pale) = tint(&c, k);
            let rn = (20.0 + (self.rnd.next() * 215.0).floor()) / 255.0;
            let mid =
                c.pts.iter().fold(vec2(0.0, 0.0), |a, p| a + p.to_vec2()) / n(c.pts.len().max(1));
            self.p.cells.push(Cell {
                lead: c.w.unwrap_or(lead) * (0.8 + self.rnd.next() * 0.45),
                pts: c.pts,
                region,
                tone: tone % 6,
                shade,
                pale,
                rn,
                mid: mid.to_pos2(),
                seen: true,
            });
        }
        let rank = match part {
            Part::Head(_) | Part::Body(_) | Part::Water(_) => 0,
            _ => self.p.regions.iter().filter(|r| r.part == part).count(),
        };
        self.p.regions.push(Region {
            part,
            outline,
            clip,
            fill,
            rank,
            from,
            to: self.p.cells.len(),
            name: None,
        });
        self.p.ops.push(Op::Region(region, edge));
        region
    }

    fn rank(&mut self, region: usize, rank: usize) {
        if let Some(r) = self.p.regions.get_mut(region) {
            r.rank = rank;
        }
    }

    fn line(&mut self, pts: Vec<Pos2>, closed: bool, w: f32, clip: Clip) {
        self.p.ops.push(Op::Line(pts, closed, w, clip));
    }

    fn name(&mut self, region: usize, line: Vec<Pos2>, at: f32) {
        if let Some(r) = self.p.regions.get_mut(region) {
            r.name = Some((line, at));
        }
    }

    /// Lines that burst from `at`.
    fn burst(&mut self, at: Pos2, arms: &[(f32, f32)], size: f32, w: f32) {
        for (a, len) in arms {
            let (mut p, mut d) = (at, 0.0);
            let mut line = vec![p];
            while d < len * size {
                let s = (9.0 + self.rnd.next() * 17.0) * size.max(0.6);
                let q = a + (self.rnd.next() - 0.5) * 0.95;
                p += vec2(q.cos(), q.sin() * 0.8) * s;
                d += s;
                line.push(p);
                if self.rnd.next() < 0.3 {
                    self.p.cracks.push((
                        vec![p, p + vec2((q + 1.0).cos(), (q + 1.0).sin()) * 14.0 * size],
                        w,
                    ));
                }
            }
            self.p.cracks.push((line, w));
        }
    }

    /// The timeline round the great arch.
    fn day(&mut self) {
        self.region(
            Part::Day,
            [0.0, 0.0, 0.0, 1.0],
            Clip::Outer,
            arch(RO),
            vec![Proto {
                pts: boxed(140.0, 10.0, 780.0, 770.0),
                ..Proto::default()
            }],
            0.0,
            0.0,
            |_, _| (0, 0.0, 0.0),
        );
        for i in 1..28 {
            let s = n(i) / 28.0;
            self.line(
                vec![day_pos(s, R), day_pos(s, RO)],
                false,
                if i % 4 == 0 { 2.4 } else { 4.6 },
                Clip::Outer,
            );
        }
    }

    /// The side windows: a lighthouse and an anchor.
    #[allow(clippy::too_many_lines)]
    fn sides(&mut self) {
        for (side, cx) in LAN.into_iter().enumerate() {
            let s = u8::try_from(side).unwrap_or(0);
            let clip = Clip::Side(s);
            let (x0, x1) = (cx - LW / 2.0 - 4.0, cx + LW / 2.0 + 4.0);
            let head: Fill = [0.0, -1.0, -440.0, 136.0];
            let body: Fill = [0.0, -1.0, -652.0, 214.0];
            let water: Fill = [0.0, -1.0, -756.0, 106.0];
            let hub = pos2(cx, if side == 1 { 404.0 } else { 418.0 });
            let cells = self.polar(
                hub,
                &[0.0, 30.0, 62.0, 96.0, 150.0],
                &[8, 12, 12, 12],
                0.5,
                0.34,
            );
            self.region(
                Part::Head(s),
                head,
                clip,
                boxed(x0, 300.0, x1, 444.0),
                cells,
                0.0,
                2.8,
                |c, _| {
                    (
                        c.i * 5 + c.row,
                        [0.25, 0.05, -0.06, -0.12][c.row.min(3)],
                        0.0,
                    )
                },
            );
            let cells = self.polar(
                hub,
                &[10.0, 58.0, 92.0, 128.0, 166.0, 204.0, 250.0],
                &[10, 12, 14, 16, 18, 18],
                0.3,
                0.34,
            );
            let sky = self.region(
                Part::Body(s),
                body,
                clip,
                boxed(x0, 440.0, x1, 660.0),
                cells,
                7.0,
                2.8,
                |c, _| (c.i * 2 + c.row * 3 + 1, -0.1 - 0.05 * n(c.row), 0.0),
            );
            self.name(
                sky,
                vec![pos2(cx - 54.0, 636.0), pos2(cx + 54.0, 636.0)],
                0.5,
            );
            if side == 0 {
                let tower = move |u: f32, v: f32| {
                    let (y, hw) = (mix(442.0, 664.0, v), mix(17.0, 29.0, v));
                    pos2(cx + (u - 0.5) * 2.0 * hw, y + (PI * u).sin() * 5.0)
                };
                let cells = self.patch(
                    &tower,
                    &[0.0, 0.17, 0.34, 0.51, 0.68, 0.85, 1.0],
                    &[1, 2, 1, 2, 1, 2],
                    0.0,
                    false,
                );
                self.region(
                    Part::Body(s),
                    body,
                    clip,
                    patch_edge(&tower),
                    cells,
                    6.0,
                    2.8,
                    |c, _| {
                        if c.row % 2 == 1 {
                            (3, 0.1 - 0.05 * n(c.i), 0.64)
                        } else {
                            (1, 0.02, 0.0)
                        }
                    },
                );
                let lamp = vec![
                    Proto::of(&[
                        (cx - 15.0, 404.0),
                        (cx, 404.0),
                        (cx, 440.0),
                        (cx - 15.0, 440.0),
                    ]),
                    Proto::of(&[
                        (cx, 404.0),
                        (cx + 15.0, 404.0),
                        (cx + 15.0, 440.0),
                        (cx, 440.0),
                    ]),
                ];
                self.region(
                    Part::Head(s),
                    head,
                    clip,
                    boxed(cx - 15.0, 404.0, cx + 15.0, 440.0),
                    lamp,
                    5.0,
                    2.6,
                    |_, _| (4, 0.0, 0.75),
                );
                self.line(
                    vec![pos2(cx - 23.0, 441.0), pos2(cx + 23.0, 441.0)],
                    false,
                    7.0,
                    clip,
                );
                self.p.ops.push(Op::Solid(
                    vec![
                        pos2(cx - 19.0, 404.0),
                        pos2(cx, 384.0),
                        pos2(cx + 19.0, 404.0),
                    ],
                    clip,
                ));
            } else {
                let mut a = Path::new();
                let q = |x: f32, y: f32| pos2(cx + x, y);
                a.to(q(-7.0, 432.0))
                    .line(q(7.0, 432.0))
                    .line(q(8.0, 592.0))
                    .cubic(q(24.0, 588.0), q(34.0, 572.0), q(36.0, 556.0));
                a.line(q(26.0, 560.0))
                    .line(q(42.0, 528.0))
                    .line(q(48.0, 566.0))
                    .cubic(q(44.0, 600.0), q(22.0, 620.0), q(0.0, 626.0));
                a.cubic(q(-22.0, 620.0), q(-44.0, 600.0), q(-48.0, 566.0))
                    .line(q(-42.0, 528.0))
                    .line(q(-26.0, 560.0))
                    .line(q(-36.0, 556.0));
                a.cubic(q(-34.0, 572.0), q(-24.0, 588.0), q(-8.0, 592.0))
                    .close();
                let cells = vec![
                    Proto::of(&[
                        (cx - 60.0, 420.0),
                        (cx + 60.0, 420.0),
                        (cx + 60.0, 480.0),
                        (cx - 60.0, 480.0),
                    ]),
                    Proto::of(&[
                        (cx - 60.0, 480.0),
                        (cx + 60.0, 480.0),
                        (cx + 60.0, 540.0),
                        (cx - 60.0, 540.0),
                    ]),
                    Proto::of(&[
                        (cx - 60.0, 540.0),
                        (cx, 540.0),
                        (cx, 640.0),
                        (cx - 60.0, 640.0),
                    ]),
                    Proto::of(&[
                        (cx, 540.0),
                        (cx + 60.0, 540.0),
                        (cx + 60.0, 640.0),
                        (cx, 640.0),
                    ]),
                ];
                self.region(
                    Part::Body(s),
                    body,
                    clip,
                    flat(&a),
                    cells,
                    5.5,
                    2.8,
                    |_, k| {
                        (
                            3,
                            [0.05, 0.0, 0.02, 0.08][k.min(3)],
                            [0.68, 0.55, 0.60, 0.72][k.min(3)],
                        )
                    },
                );
                let cells = vec![
                    Proto::of(&[
                        (cx - 34.0, 464.0),
                        (cx, 464.0),
                        (cx, 476.0),
                        (cx - 34.0, 476.0),
                    ]),
                    Proto::of(&[
                        (cx, 464.0),
                        (cx + 34.0, 464.0),
                        (cx + 34.0, 476.0),
                        (cx, 476.0),
                    ]),
                ];
                self.region(
                    Part::Body(s),
                    body,
                    clip,
                    boxed(cx - 34.0, 464.0, cx + 34.0, 476.0),
                    cells,
                    4.5,
                    2.4,
                    |_, _| (3, 0.05, 0.68),
                );
                let c = pos2(cx, 408.0);
                let cells = self.polar(c, &[0.0, 23.0], &[8], 0.0, 0.34);
                self.region(
                    Part::Head(s),
                    head,
                    clip,
                    disc(c, 22.0),
                    cells,
                    5.0,
                    2.4,
                    |_, _| (4, 0.0, 0.7),
                );
                self.region(
                    Part::Head(s),
                    head,
                    clip,
                    disc(c, 10.0),
                    vec![Proto {
                        pts: disc(c, 12.0),
                        ..Proto::default()
                    }],
                    4.0,
                    2.0,
                    |_, _| (2, 0.0, 0.1),
                );
            }
            let wave = |(b, a, f): (f32, f32, f32), x: f32| {
                b + 5.0 - a * (0.5 + 0.5 * (TAU * (x / 64.0 + f)).cos()).powi(2)
            };
            let rows = [(652.0, 9.0, 0.2), (690.0, 9.0, 0.7), (726.0, 8.0, 0.35)];
            for i in 0..3 {
                let f = move |u: f32, v: f32| {
                    let x = mix(x0, x1, u);
                    let below = if i < 2 { wave(rows[i + 1], x) } else { 770.0 };
                    pos2(x, mix(wave(rows[i], x), below + 10.0, v))
                };
                let cells = self.patch(&f, &[0.0, 1.0], &[3 + (i + side) % 2], 0.0, true);
                let r = self.region(
                    Part::Water(s),
                    water,
                    clip,
                    patch_edge(&f),
                    cells,
                    if i > 0 { 4.0 } else { 6.5 },
                    2.8,
                    move |c, _| (c.i * 2 + i * 3 + side, 0.08 - 0.08 * n(i), 0.0),
                );
                if i == 0 {
                    self.name(r, vec![pos2(cx - 54.0, 741.0), pos2(cx + 54.0, 741.0)], 0.5);
                }
            }
            self.line(lancet(side), true, 7.0, clip);
            for y in [500.0, 590.0, 700.0] {
                self.burst(
                    pos2(cx, y),
                    &[
                        (-0.4, 60.0),
                        (0.9, 60.0),
                        (2.2, 60.0),
                        (3.6, 60.0),
                        (-1.5, 50.0),
                    ],
                    0.7,
                    1.7,
                );
            }
        }
    }
}

fn wedge(c: Pos2, a0: f32, a1: f32, r0: f32, r1: f32) -> Vec<Pos2> {
    let mut a = Vec::with_capacity(18);
    a.extend((0..=8).map(|i| on_circle(c, mix(a0, a1, n(i) / 8.0), r0)));
    a.extend(
        (0..=8)
            .rev()
            .map(|i| on_circle(c, mix(a0, a1, n(i) / 8.0), r1)),
    );
    a
}

/// The day: up the left side, over the arch, down the right. A place on it (0..=1) at radius `r`.
pub fn day_pos(p: f32, r: f32) -> Pos2 {
    let rm = f32::midpoint(R, RO);
    let (leg, a) = (SILL - SP, PI * rm);
    let mut s = p * (2.0 * leg + a);
    if s < leg {
        return pos2(CX - r, SILL - s);
    }
    s -= leg;
    if s < a {
        return on_circle(pos2(CX, SP), PI + s / rm, r);
    }
    pos2(CX + r, SP + s - a)
}

/// The place on the day nearest to a point.
pub fn day_at(q: Pos2) -> f32 {
    let rm = f32::midpoint(R, RO);
    let (leg, a) = (SILL - SP, PI * rm);
    let t = 2.0 * leg + a;
    let v = if q.y >= SP {
        if q.x < CX {
            (SILL - q.y) / t
        } else {
            (leg + a + q.y - SP) / t
        }
    } else {
        let mut w = (q.y - SP).atan2(q.x - CX);
        if w < 0.0 {
            w += TAU;
        }
        (leg + (w - PI).clamp(0.0, PI) * rm) / t
    };
    v.clamp(0.0, 1.0)
}

/// Where the light of a sail, a sheet of water, ... comes from.
const LEFTWARD: Fill = [-1.0, 0.0, -732.0, 552.0];
const RIGHTWARD: Fill = [1.0, 0.0, 180.0, 552.0];

impl Picture {
    pub fn new(which: Which) -> Picture {
        let mut p = match which {
            Which::Ship => ship(),
            Which::Rose => rose(),
        };
        let mut area = vec![0u32; p.cells.len()];
        for id in p.cell_map(445, 376) {
            if let Some(a) = usize::from(id).checked_sub(1).and_then(|i| area.get_mut(i)) {
                *a += 1;
            }
        }
        // Pieces wholly outside their region, or under another, are not cut at all.
        let all = std::mem::take(&mut p.cells);
        let mut kept = vec![0; all.len() + 1];
        for (i, (mut c, a)) in all.into_iter().zip(area).enumerate() {
            kept[i] = p.cells.len();
            if a > 0 {
                c.seen = a > 14;
                p.cells.push(c);
            }
        }
        if let Some(last) = kept.last_mut() {
            *last = p.cells.len();
        }
        for r in &mut p.regions {
            (r.from, r.to) = (kept[r.from], kept[r.to]);
        }
        p
    }

    /// The regions that stand for `part`, in the order they light; those in one group light
    /// together.
    pub fn of(&self, part: Part) -> Vec<Vec<usize>> {
        let mut out: Vec<Vec<usize>> = Vec::new();
        for (i, r) in self
            .regions
            .iter()
            .enumerate()
            .filter(|(_, r)| r.part == part)
        {
            if out.len() <= r.rank {
                out.resize(r.rank + 1, Vec::new());
            }
            out[r.rank].push(i);
        }
        out.retain(|g| !g.is_empty());
        out
    }

    /// How far along its region's light a piece is (0..=1).
    pub fn along(&self, cell: &Cell) -> f32 {
        let Some(r) = self.regions.get(cell.region) else {
            return 0.0;
        };
        let [x, y, off, len] = r.fill;
        let at = if x == 0.0 && y == 0.0 {
            cell.mid.distance(self.moon.0)
        } else {
            cell.mid.x * x + cell.mid.y * y
        };
        (at - off) / len.max(1.0)
    }

    /// The lead as SVG: white on black. `heavy` widens every line, `fine` draws the lead round
    /// each piece (without it only the outlines show, for very small pictures).
    pub fn lead_svg(&self, heavy: f32, fine: bool) -> String {
        let mut s = String::with_capacity(400_000);
        self.svg_head(&mut s);
        for op in &self.ops {
            match op {
                Op::Region(i, edge) => {
                    let Some(r) = self.regions.get(*i) else {
                        continue;
                    };
                    let _ = write!(
                        s,
                        "<g clip-path=\"url(#{})\"><g clip-path=\"url(#r{i})\"><path fill=\"#000\" stroke=\"none\" d=\"",
                        clip_id(r.clip)
                    );
                    d(&mut s, &r.outline, true);
                    s.push_str("\"/>");
                    if fine {
                        for c in &self.cells[r.from..r.to] {
                            if c.lead > 0.0 {
                                let _ =
                                    write!(s, "<path stroke-width=\"{:.2}\" d=\"", c.lead * heavy);
                                d(&mut s, &c.pts, true);
                                s.push_str("\"/>");
                            }
                        }
                    }
                    s.push_str("</g>");
                    if *edge > 0.0 {
                        let _ = write!(s, "<path stroke-width=\"{:.2}\" d=\"", edge * heavy);
                        d(&mut s, &r.outline, true);
                        s.push_str("\"/>");
                    }
                    s.push_str("</g>");
                }
                Op::Line(pts, closed, w, clip) => {
                    let _ = write!(
                        s,
                        "<g clip-path=\"url(#{})\"><path stroke-width=\"{:.2}\" d=\"",
                        clip_id(*clip),
                        w * heavy
                    );
                    d(&mut s, pts, *closed);
                    s.push_str("\"/></g>");
                }
                Op::Solid(pts, clip) => {
                    let _ = write!(
                        s,
                        "<g clip-path=\"url(#{})\"><path fill=\"#fff\" stroke=\"none\" d=\"",
                        clip_id(*clip)
                    );
                    d(&mut s, pts, true);
                    s.push_str("\"/></g>");
                }
            }
        }
        for (r, w) in [(R, 8.0), (RO, 7.0)] {
            let _ = write!(s, "<path stroke-width=\"{:.2}\" d=\"", w * heavy);
            d(&mut s, &arch(r), true);
            s.push_str("\"/>");
        }
        s.push_str("</g></svg>");
        s
    }

    /// The cracks as SVG: white on black.
    pub fn crack_svg(&self, heavy: f32) -> String {
        let mut s = String::with_capacity(40_000);
        self.svg_head(&mut s);
        for (pts, w) in &self.cracks {
            let _ = write!(
                s,
                "<path stroke-width=\"{:.2}\" d=\"",
                w * (heavy * 0.8).max(1.0)
            );
            d(&mut s, pts, false);
            s.push_str("\"/>");
        }
        s.push_str("</g></svg>");
        s
    }

    fn svg_head(&self, s: &mut String) {
        let g = GLASS;
        let _ = write!(
            s,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{} {} {} {}\" preserveAspectRatio=\"none\"><defs>",
            g.min.x,
            g.min.y,
            g.width(),
            g.height()
        );
        let clip = |s: &mut String, id: &str, pts: &[Pos2]| {
            let _ = write!(s, "<clipPath id=\"{id}\"><path d=\"");
            d(s, pts, true);
            s.push_str("\"/></clipPath>");
        };
        clip(s, "o", &arch(RO));
        clip(s, "i", &arch(R));
        clip(s, "s0", &lancet(0));
        clip(s, "s1", &lancet(1));
        for (i, r) in self.regions.iter().enumerate() {
            clip(s, &format!("r{i}"), &r.outline);
        }
        s.push_str("</defs><rect x=\"-50\" y=\"-50\" width=\"1500\" height=\"1000\"/><g fill=\"none\" stroke=\"#fff\" stroke-linejoin=\"round\" stroke-linecap=\"round\">");
    }

    /// The lead as 0..=1, traced from a [`Picture::cell_map`]: thin where two pieces meet, thick
    /// where two parts of the picture do. Coarser than [`Picture::lead_svg`] and much faster.
    pub fn rough_lead(&self, map: &[u16], w: usize, h: usize, heavy: f32, fine: bool) -> Vec<f32> {
        let mut out = vec![0.0f32; w * h];
        if map.len() != w * h {
            return out;
        }
        let k = n(w) / GLASS.width() * heavy;
        let region = |id: u16| {
            usize::from(id)
                .checked_sub(1)
                .and_then(|i| self.cells.get(i))
                .map(|c| c.region)
        };
        // Half widths in pixels, at least enough to be seen.
        let (thin, thick) = ((1.5 * k).max(0.8), (3.4 * k).max(1.2));
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let id = map[i];
                for j in [(x + 1 < w).then_some(i + 1), (y + 1 < h).then_some(i + w)]
                    .into_iter()
                    .flatten()
                {
                    if map[j] == id {
                        continue;
                    }
                    let bold = region(id) != region(map[j]);
                    if bold || fine {
                        dab(
                            &mut out,
                            w,
                            h,
                            n(x) + 1.0,
                            n(y) + 1.0,
                            if bold { thick } else { thin },
                        );
                    }
                }
            }
        }
        for op in &self.ops {
            let (Op::Line(pts, closed, lead, _), ks) = (op, n(w) / GLASS.width()) else {
                continue;
            };
            let ends = pts.windows(2).map(|p| (p[0], p[1]));
            let last = closed.then(|| pts.last().copied().zip(pts.first().copied()));
            for (a, b) in ends.chain(last.flatten()) {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let steps = (a.distance(b) * ks).ceil().clamp(1.0, 4000.0) as usize;
                for i in 0..=steps {
                    let q = a.lerp(b, n(i) / n(steps));
                    let (x, y) = ((q.x - GLASS.min.x) * ks, (q.y - GLASS.min.y) * ks);
                    dab(&mut out, w, h, x, y, (lead * 0.5 * k).max(0.8));
                }
            }
        }
        out
    }

    /// Which piece of glass is at each pixel: its index plus one, 0 where there is none.
    pub fn cell_map(&self, w: usize, h: usize) -> Vec<u16> {
        let mut clip = vec![0u8; w * h];
        for (bit, pts) in [
            (1u8, arch(RO)),
            (2, arch(R)),
            (4, lancet(0)),
            (8, lancet(1)),
        ] {
            scan(&pts, w, h, |i| clip[i] |= bit);
        }
        let mut out = vec![0u16; w * h];
        let mut stamp = vec![0u16; w * h];
        for (k, r) in self.regions.iter().enumerate() {
            let bit = match r.clip {
                Clip::Outer => 1,
                Clip::Inner => 2,
                Clip::Side(0) => 4,
                Clip::Side(_) => 8,
            };
            let mark = u16::try_from(k + 1).unwrap_or(0);
            // Slivers between bent pieces belong to the first one; the lead covers them.
            let first = u16::try_from(r.from + 1).unwrap_or(0);
            scan(&r.outline, w, h, |i| {
                if clip[i] & bit != 0 {
                    stamp[i] = mark;
                    out[i] = first;
                }
            });
            for (c, cell) in self.cells[r.from..r.to].iter().enumerate() {
                let id = u16::try_from(r.from + c + 1).unwrap_or(0);
                scan(&cell.pts, w, h, |i| {
                    if stamp[i] == mark {
                        out[i] = id;
                    }
                });
            }
        }
        out
    }
}

fn clip_id(c: Clip) -> &'static str {
    match c {
        Clip::Outer => "o",
        Clip::Inner => "i",
        Clip::Side(0) => "s0",
        Clip::Side(_) => "s1",
    }
}

fn d(s: &mut String, pts: &[Pos2], closed: bool) {
    for (i, p) in pts.iter().enumerate() {
        let _ = write!(s, "{}{:.2} {:.2}", if i == 0 { 'M' } else { 'L' }, p.x, p.y);
    }
    if closed {
        s.push('Z');
    }
}

/// A soft-edged dot of radius `r` at a point, all in pixels.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn dab(out: &mut [f32], w: usize, h: usize, x: f32, y: f32, r: f32) {
    let span = |c: f32, most: usize| {
        let from = (c - r - 1.0).floor().max(0.0) as usize;
        let to = (c + r + 1.0).ceil().max(0.0) as usize;
        from..to.min(most)
    };
    for py in span(y, h) {
        for px in span(x, w) {
            let d = (n(px) + 0.5 - x).hypot(n(py) + 0.5 - y);
            let v = (r + 0.5 - d).clamp(0.0, 1.0);
            let o = &mut out[py * w + px];
            *o = o.max(v);
        }
    }
}

/// Calls `f` for every pixel whose middle is inside `pts` (in units), on a `w` by `h` map of
/// [`GLASS`].
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn scan(pts: &[Pos2], w: usize, h: usize, mut f: impl FnMut(usize)) {
    let (kx, ky) = (n(w) / GLASS.width(), n(h) / GLASS.height());
    let q: Vec<Pos2> = pts
        .iter()
        .map(|p| pos2((p.x - GLASS.min.x) * kx, (p.y - GLASS.min.y) * ky))
        .collect();
    let (mut top, mut bottom) = (f32::MAX, f32::MIN);
    for p in &q {
        top = top.min(p.y);
        bottom = bottom.max(p.y);
    }
    if q.len() < 3 || !top.is_finite() || !bottom.is_finite() {
        return;
    }
    let first = (top - 0.5).ceil().max(0.0) as usize;
    let last = ((bottom - 0.5).floor().max(-1.0) + 1.0) as usize;
    let mut xs: Vec<f32> = Vec::with_capacity(8);
    for y in first..last.min(h) {
        let at = n(y) + 0.5;
        xs.clear();
        let mut a = q[q.len() - 1];
        for b in &q {
            if (a.y <= at) != (b.y <= at) {
                xs.push(a.x + (at - a.y) / (b.y - a.y) * (b.x - a.x));
            }
            a = *b;
        }
        xs.sort_by(f32::total_cmp);
        for s in xs.as_chunks::<2>().0 {
            let from = (s[0] - 0.5).ceil().max(0.0) as usize;
            let to = ((s[1] - 0.5).floor().max(-1.0) + 1.0) as usize;
            for x in from..to.min(w) {
                f(y * w + x);
            }
        }
    }
}

// -------------------------------------------------------------------- the ship

const SHEER: [(f32, f32); 3] = [(196.0, 520.0), (420.0, 566.0), (698.0, 506.0)];
const KEEL: [(f32, f32); 3] = [(232.0, 616.0), (420.0, 626.0), (604.0, 616.0)];

/// A sail: its two edges and how much it hangs.
type Sail = ([(f32, f32); 4], [(f32, f32); 4], f32);

fn sail(s: Sail) -> impl Fn(f32, f32) -> Pos2 {
    move |u, v| {
        let (a, b) = (bez(&s.0, v), bez(&s.1, v));
        pos2(
            mix(a.x, b.x, u),
            mix(a.y, b.y, u) + (PI * u).sin() * s.2 * v,
        )
    }
}

fn line_of(a: (f32, f32), b: (f32, f32)) -> [(f32, f32); 4] {
    let at = |t: f32| (mix(a.0, b.0, t), mix(a.1, b.1, t));
    [a, at(1.0 / 3.0), at(2.0 / 3.0), b]
}

/// A red-sailed ship under a moon.
#[allow(clippy::too_many_lines)]
fn ship() -> Picture {
    let moon = pos2(566.0, 206.0);
    let mut b = Builder::new(Which::Ship, (moon, 88.0));
    b.day();
    let inner = Clip::Inner;
    let sky = b.polar(
        moon,
        &[120.0, 176.0, 236.0, 306.0, 384.0, 470.0, 580.0],
        &[14, 18, 20, 22, 24, 26],
        0.2,
        0.34,
    );
    let night = |k: usize| {
        move |c: &Proto, _: usize| {
            (
                c.i * 3 + c.row * 2 + k,
                [0.16, 0.06, 0.0, -0.05, -0.12, -0.2][c.row.min(5)],
                0.0,
            )
        }
    };
    let left = flat(&Path::svg(
        "M352 640 L352 112 Q350 80 338 40 L170 40 L170 640 Z",
    ));
    // The right sky is under the left one but lights second.
    let right = b.region(
        Part::Think,
        [0.0, 0.0, 130.0, 330.0],
        inner,
        boxed(180.0, 50.0, 740.0, 620.0),
        sky.clone(),
        0.0,
        3.0,
        night(1),
    );
    let l = b.region(
        Part::Think,
        [0.0, -1.0, -500.0, 440.0],
        inner,
        left,
        sky,
        7.0,
        3.0,
        night(4),
    );
    let arc = |r: f32, a0: f32, a1: f32| {
        curve(|t| on_circle(pos2(CX, SP), mix(a0, a1, t).to_radians(), r))
    };
    b.rank(l, 0);
    b.rank(right, 1);
    b.name(l, arc(258.0, 172.0, 266.0), 0.5);
    b.name(right, arc(259.0, 267.0, 332.0), 0.46);
    // First light: the prompt.
    let dawn = flat(&Path::svg(
        "M745 300 C 706 306 690 352 640 366 C 584 382 560 400 500 398 C 420 394 330 450 264 448 C 220 446 200 462 170 456 L170 640 L745 640 Z",
    ));
    let cells = b.polar(
        moon,
        &[100.0, 206.0, 262.0, 324.0, 396.0, 470.0, 560.0],
        &[12, 20, 24, 28, 26, 24],
        0.6,
        0.34,
    );
    b.region(
        Part::Prompt,
        LEFTWARD,
        inner,
        dawn,
        cells,
        7.0,
        3.0,
        |c, _| {
            (
                c.i * 5 + c.row * 2,
                [0.1, 0.12, 0.02, -0.04, -0.08, -0.1][c.row.min(5)],
                0.0,
            )
        },
    );
    // A halo of petals.
    let petals: Vec<Pos2> = (0..=360)
        .map(|i| {
            let a = n(i) / 360.0 * TAU;
            on_circle(moon, a, 116.0 + 26.0 * (a * 6.0).cos().abs().powf(0.8))
        })
        .collect();
    let mut halo = Vec::new();
    for i in 0..12 {
        let (a, w) = (n(i) / 12.0 * TAU, TAU / 24.0);
        halo.push(Proto {
            pts: wedge(moon, a - w, a + w, 84.0, 112.0),
            row: 0,
            i: i * 2,
            ..Proto::default()
        });
        halo.push(Proto {
            pts: wedge(moon, a - w, a, 112.0, 146.0),
            row: 1,
            i: i * 2,
            ..Proto::default()
        });
        halo.push(Proto {
            pts: wedge(moon, a, a + w, 112.0, 146.0),
            row: 1,
            i: i * 2 + 1,
            ..Proto::default()
        });
    }
    b.region(
        Part::Reply,
        [0.0, 0.0, 86.0, 72.0],
        inner,
        petals,
        halo,
        6.0,
        3.0,
        |c, _| {
            if c.row > 0 {
                (c.i * 5 + 1, -0.04, 0.0)
            } else {
                (c.i / 2 + 3, 0.2, 0.0)
            }
        },
    );
    let mut cells = b.polar(moon, &[64.0, 92.0], &[16], 0.0, 0.34);
    for (at, r, w) in [
        (moon, 65.0, 4.0),
        (moon + vec2(16.0, -8.0), 46.0, 3.4),
        (moon + vec2(27.0, -13.0), 26.0, 3.0),
    ] {
        cells.push(Proto {
            pts: disc(at, r),
            w: Some(w),
            ..Proto::default()
        });
    }
    b.region(
        Part::Moon,
        [0.0, 0.0, 0.0, 88.0],
        inner,
        disc(moon, 88.0),
        cells,
        8.0,
        3.0,
        |_, k| (k, 0.0, 0.0),
    );
    // Sails.
    let cloth = |k: usize| {
        move |c: &Proto, _: usize| {
            let round =
                (0.5 - (c.u - 0.55).abs()) * 0.10 - 0.04 - if c.v > 0.85 { 0.12 } else { 0.0 };
            (c.row * 2 + c.i * 3 + k, round, 0.0)
        }
    };
    let f = sail((
        [
            (343.0, 118.0),
            (268.0, 196.0),
            (188.0, 360.0),
            (204.0, 484.0),
        ],
        line_of((345.0, 118.0), (345.0, 494.0)),
        16.0,
    ));
    let cells = b.patch(
        &f,
        &[0.0, 0.2, 0.36, 0.52, 0.68, 0.84, 1.0],
        &[1, 2, 2, 3, 3, 4],
        0.05,
        true,
    );
    let r = b.region(
        Part::Edit,
        [0.0, -1.0, -502.0, 390.0],
        inner,
        patch_edge(&f),
        cells,
        7.0,
        3.0,
        cloth(0),
    );
    b.name(
        r,
        curve(|t| pos2(mix(196.0, 350.0, t), 492.0 + 7.0 * (PI * t).sin())),
        0.5,
    );
    let f = sail((
        line_of((361.0, 124.0), (361.0, 496.0)),
        [
            (363.0, 124.0),
            (440.0, 226.0),
            (536.0, 374.0),
            (574.0, 492.0),
        ],
        20.0,
    ));
    let cells = b.patch(
        &f,
        &[0.0, 0.17, 0.31, 0.45, 0.59, 0.73, 0.87, 1.0],
        &[1, 2, 2, 3, 3, 4, 4],
        -0.05,
        true,
    );
    let r = b.region(
        Part::Edit,
        [0.0, -1.0, -510.0, 392.0],
        inner,
        patch_edge(&f),
        cells,
        7.0,
        3.0,
        cloth(3),
    );
    b.name(
        r,
        curve(|t| pos2(mix(364.0, 578.0, t), 500.0 + 15.0 * (PI * t).sin())),
        0.5,
    );
    let f = sail((
        [
            (474.0, 300.0),
            (524.0, 346.0),
            (578.0, 420.0),
            (598.0, 494.0),
        ],
        [
            (476.0, 300.0),
            (560.0, 352.0),
            (662.0, 428.0),
            (708.0, 484.0),
        ],
        12.0,
    ));
    let cells = b.patch(&f, &[0.0, 0.34, 0.58, 0.8, 1.0], &[1, 1, 2, 2], 0.04, true);
    let r = b.region(
        Part::Edit,
        [0.0, -1.0, -502.0, 206.0],
        inner,
        patch_edge(&f),
        cells,
        6.0,
        3.0,
        cloth(1),
    );
    b.name(
        r,
        curve(|t| pos2(mix(580.0, 724.0, t), 495.0 + 6.0 * (PI * t).sin() - t * 6.0)),
        0.5,
    );
    b.line(
        vec![pos2(352.0, 84.0), pos2(352.0, 540.0)],
        false,
        9.0,
        inner,
    );
    b.line(
        flat(&Path::svg("M352 96 Q470 250 716 484")),
        false,
        2.2,
        inner,
    );
    b.line(
        vec![pos2(640.0, 524.0), pos2(724.0, 482.0)],
        false,
        7.0,
        inner,
    );
    // The pennant lights with the first change.
    let cells = vec![
        Proto::of(&[(354.0, 80.0), (392.0, 80.0), (392.0, 106.0), (354.0, 106.0)]),
        Proto::of(&[(392.0, 70.0), (440.0, 70.0), (440.0, 110.0), (392.0, 110.0)]),
    ];
    let pennant = [
        (354.0, 86.0),
        (398.0, 80.0),
        (428.0, 92.0),
        (396.0, 96.0),
        (354.0, 104.0),
    ]
    .map(|(x, y)| pos2(x, y));
    let r = b.region(
        Part::Edit,
        [0.0, -1.0, -502.0, 390.0],
        inner,
        pennant.to_vec(),
        cells,
        4.0,
        2.5,
        |_, k| (if k > 0 { 3 } else { 1 }, 0.0, 0.0),
    );
    b.rank(r, 0);
    // The hull.
    let hull = |u: f32, v: f32| {
        let (a, k) = (bez(&SHEER, u), bez(&KEEL, u));
        pos2(mix(a.x, k.x, v.powf(1.25)), mix(a.y, k.y, v))
    };
    let cells = b.patch(&hull, &[0.0, 0.3, 0.56, 1.0], &[5, 4, 5], 0.03, true);
    let r = b.region(
        Part::Test,
        [1.0, 0.0, 194.0, 508.0],
        inner,
        patch_edge(&hull),
        cells,
        8.0,
        3.0,
        |c, _| {
            (
                c.row * 2 + c.i * 3,
                if c.row > 0 { -0.04 } else { 0.08 },
                0.0,
            )
        },
    );
    b.name(r, curve(|t| bez(&SHEER, t) + vec2(0.0, 4.0)), 0.45);
    b.burst(
        pos2(452.0, 574.0),
        &[
            (-0.35, 150.0),
            (0.12, 170.0),
            (-1.2, 60.0),
            (1.1, 50.0),
            (2.9, 170.0),
            (-2.75, 140.0),
            (2.2, 60.0),
            (-1.9, 55.0),
            (-0.1, 230.0),
            (3.2, 240.0),
        ],
        1.0,
        2.1,
    );
    // The sea.
    let along = |i: usize, x0: f32, x1: f32| {
        curve(|t| {
            let x = mix(x0, x1, t);
            let y: f32 = (0..13).map(|k| crest(i, x + (n(k) - 6.0) * 7.0)).sum();
            pos2(x, y / 13.0 + 3.0)
        })
    };
    for i in 0..4 {
        let f = |u: f32, v: f32| {
            let x = 172.0 + 568.0 * u;
            pos2(x, mix(crest(i, x), crest(i + 1, x) + 16.0, v))
        };
        let cells = b.patch(&f, &[0.0, 0.42, 1.0], &[8, 6], 0.05, true);
        let part = if i < 2 { Part::Read } else { Part::Search };
        let r = b.region(
            part,
            RIGHTWARD,
            inner,
            patch_edge(&f),
            cells,
            6.5,
            3.0,
            |c, _| {
                (
                    c.i * 2 + c.row * 3 + i,
                    if c.row > 0 { -0.14 } else { 0.1 },
                    0.0,
                )
            },
        );
        let (x1, at) = [(500.0, 0.42), (500.0, 0.62), (506.0, 0.5), (506.0, 0.44)][i];
        b.name(r, along(i, 186.0, x1), at);
    }
    // The moon's path on the water.
    let top = crest(0, moon.x) + 2.0;
    let side = |t: f32, s: f32| {
        let y = mix(top, SILL + 4.0, t);
        let q = (y - top) / 38.0;
        let hw = 13.0 + (26.0 + t * 17.6) * (PI * q).sin().abs().powf(0.75);
        pos2(moon.x + (q * PI).sin() * 7.0 + s * hw, y)
    };
    let mut edge: Vec<Pos2> = (0..=80).map(|i| side(n(i) / 80.0, -1.0)).collect();
    edge.extend((0..=80).rev().map(|i| side(n(i) / 80.0, 1.0)));
    let mut cells = Vec::new();
    for k in 0..5 {
        let a = top + n(k) * 38.0;
        let (e, m) = (a + 38.0, a + 19.0);
        cells.push(Proto::of(&[
            (480.0, a),
            (660.0, a),
            (660.0, m - 3.0),
            (480.0, m + 4.0),
        ]));
        cells.push(Proto::of(&[
            (480.0, m + 4.0),
            (660.0, m - 3.0),
            (660.0, e),
            (480.0, e),
        ]));
    }
    let r = b.region(
        Part::Run,
        [0.0, 1.0, 590.0, 166.0],
        inner,
        edge,
        cells,
        6.0,
        2.6,
        |_, k| (k * 3 + 1, if k % 2 == 1 { -0.05 } else { 0.12 }, 0.0),
    );
    b.name(r, vec![pos2(480.0, 743.0), pos2(724.0, 743.0)], 0.5);
    // Cracks for everything else that can break.
    for (x, y) in [
        (290.0, 380.0),
        (290.0, 250.0),
        (430.0, 400.0),
        (420.0, 260.0),
        (590.0, 430.0),
        (250.0, 620.0),
        (440.0, 640.0),
        (660.0, 640.0),
        (280.0, 690.0),
        (450.0, 715.0),
        (680.0, 700.0),
        (566.0, 650.0),
        (566.0, 720.0),
        (250.0, 200.0),
        (640.0, 110.0),
    ] {
        b.burst(
            pos2(x, y),
            &[
                (-0.4, 80.0),
                (0.8, 70.0),
                (2.1, 80.0),
                (3.3, 70.0),
                (-1.4, 70.0),
                (4.0, 60.0),
            ],
            0.9,
            1.9,
        );
    }
    b.sides();
    b.p
}

// -------------------------------------------------------------------- the rose

/// A ring between two radii, from one angle to another.
fn sector(c: Pos2, a0: f32, a1: f32, r0: f32, r1: f32) -> Vec<Pos2> {
    let mut a: Vec<Pos2> = (0..=40)
        .map(|i| on_circle(c, mix(a0, a1, n(i) / 40.0), r1))
        .collect();
    a.extend(
        (0..=40)
            .rev()
            .map(|i| on_circle(c, mix(a0, a1, n(i) / 40.0), r0)),
    );
    a
}

/// Light that runs round a sector: along its middle's tangent.
fn round(c: Pos2, a: f32, r: f32) -> Fill {
    let (x, y) = (-a.sin(), a.cos());
    [x, y, c.x * x + c.y * y - r * 0.74, r * 1.48]
}

/// A rose window over four lights: petals for changes, the ring round them for reading, the
/// corners for searching, the night between the petals for thinking, the two middle lights for
/// tests and the outer ones for other commands.
#[allow(clippy::too_many_lines)]
fn rose() -> Picture {
    let c = pos2(CX, 302.0);
    let mut b = Builder::new(Which::Rose, (c, 58.0));
    b.day();
    let inner = Clip::Inner;
    let arc = |r: f32, a0: f32, a1: f32| curve(|t| on_circle(c, mix(a0, a1, t).to_radians(), r));
    let quarter = TAU / 4.0;
    // The corners, left and right.
    for (i, (x0, x1)) in [(170.0, CX), (CX, 742.0)].into_iter().enumerate() {
        let cells = b.polar(
            c,
            &[236.0, 262.0, 300.0, 346.0, 400.0, 470.0],
            &[24, 28, 32, 36, 40],
            0.5,
            0.2,
        );
        let fill = if i == 0 {
            [0.0, -1.0, -700.0, 640.0]
        } else {
            [0.0, 1.0, 60.0, 640.0]
        };
        let r = b.region(
            Part::Search,
            fill,
            inner,
            boxed(x0, 40.0, x1, 770.0),
            cells,
            0.0,
            3.0,
            move |c, _| {
                (
                    c.i * 2 + c.row * 3 + i,
                    [0.06, 0.0, -0.06, -0.1, -0.12][c.row.min(4)],
                    0.0,
                )
            },
        );
        b.name(
            r,
            if i == 0 {
                arc(264.0, 176.0, 116.0)
            } else {
                arc(264.0, 64.0, 4.0)
            },
            0.5,
        );
    }
    // The ring: reading. The lower half lights first.
    for (rank, k) in [1usize, 0, 2, 3].into_iter().enumerate() {
        let (a0, a1) = (quarter * n(k), quarter * n(k + 1));
        let mid = f32::midpoint(a0, a1);
        let mut fill = round(c, mid, 220.0);
        if k == 1 {
            // From the left, as one reads.
            fill = round(c, mid + PI, 220.0);
            fill[2] = -(c.x * (-mid.sin()) + c.y * mid.cos()) - 220.0 * 0.74;
        }
        let cells = (0..8)
            .map(|i| Proto {
                pts: wedge(
                    c,
                    mix(a0, a1, n(i) / 8.0),
                    mix(a0, a1, n(i + 1) / 8.0),
                    196.0,
                    244.0,
                ),
                i,
                ..Proto::default()
            })
            .collect();
        let ring = b.region(
            Part::Read,
            fill,
            inner,
            sector(c, a0, a1, 198.0, 242.0),
            cells,
            6.0,
            3.0,
            move |c, _| (c.i * 3 + k, -0.14, 0.0),
        );
        b.rank(ring, rank);
        for i in 0..4 {
            let a = mix(a0, a1, (n(i) + 0.5) / 4.0);
            let at = on_circle(c, a, 220.0);
            let cells = vec![
                Proto {
                    pts: wedge(at, a, a + PI, 0.0, 22.0),
                    i: 0,
                    ..Proto::default()
                },
                Proto {
                    pts: wedge(at, a + PI, a + TAU, 0.0, 22.0),
                    i: 1,
                    ..Proto::default()
                },
            ];
            let r = b.region(
                Part::Read,
                fill,
                inner,
                disc(at, 17.0),
                cells,
                5.0,
                2.6,
                move |c, _| (c.i * 3 + i + 1, 0.24, 0.0),
            );
            b.rank(r, rank);
        }
        if k == 1 {
            b.name(ring, arc(220.0, 174.0, 96.0), 0.5);
        } else if k == 0 {
            b.name(ring, arc(220.0, 84.0, 6.0), 0.5);
        }
    }
    // First light: a ring of small panes.
    let cells = b.polar(c, &[178.0, 202.0], &[40], 0.5, 0.0);
    b.region(
        Part::Prompt,
        [0.0, -1.0, -504.0, 404.0],
        inner,
        disc(c, 199.0),
        cells,
        6.0,
        3.0,
        |c, _| (c.i * 3, if c.i % 2 == 0 { 0.1 } else { -0.04 }, 0.0),
    );
    // The night behind the petals.
    for (rank, k) in [2usize, 3, 0, 1].into_iter().enumerate() {
        let (a0, a1) = (quarter * n(k), quarter * n(k + 1));
        let cells = (0..6)
            .flat_map(|i| {
                let (p, q) = (mix(a0, a1, n(i) / 6.0), mix(a0, a1, n(i + 1) / 6.0));
                [
                    Proto {
                        pts: wedge(c, p, q, 84.0, 142.0),
                        row: 0,
                        i,
                        ..Proto::default()
                    },
                    Proto {
                        pts: wedge(c, p, q, 142.0, 184.0),
                        row: 1,
                        i,
                        ..Proto::default()
                    },
                ]
            })
            .collect();
        let fill = round(c, f32::midpoint(a0, a1), 180.0);
        let r = b.region(
            Part::Think,
            fill,
            inner,
            sector(c, a0, a1, 84.0, 180.0),
            cells,
            0.0,
            3.0,
            move |c, _| {
                (
                    c.i * 3 + c.row * 2 + k,
                    if c.row == 0 { -0.1 } else { 0.04 },
                    0.0,
                )
            },
        );
        b.rank(r, rank);
        for i in 0..2 {
            let at = on_circle(c, a0 + quarter * (n(i) + 0.5) / 2.0, 160.0);
            let cells = vec![Proto {
                pts: disc(at, 16.0),
                i,
                ..Proto::default()
            }];
            let r = b.region(
                Part::Think,
                fill,
                inner,
                disc(at, 13.0),
                cells,
                5.0,
                2.4,
                |c, _| (3, 0.2 + 0.1 * n(c.i), 0.1),
            );
            b.rank(r, rank);
        }
        if rank == 0 {
            b.name(r, arc(242.0, 188.0, 266.0), 0.5);
        } else if rank == 1 {
            b.name(r, arc(242.0, 274.0, 352.0), 0.5);
        }
    }
    // Eight petals.
    for k in 0..8 {
        let a = -quarter + TAU * n(k) / 8.0;
        let (o, w) = (vec2(a.cos(), a.sin()), vec2(-a.sin(), a.cos()));
        let f = |u: f32, v: f32| {
            let hw = 9.0 * (1.0 - v) + 47.0 * (PI * v.powf(1.45)).sin().max(0.0).powf(0.62);
            c + o * (84.0 + 95.0 * v) + w * ((u - 0.5) * 2.0 * hw)
        };
        let cells = b.patch(&f, &[0.0, 0.36, 0.7, 1.0], &[1, 2, 2], 0.0, false);
        let r = b.region(
            Part::Edit,
            [0.0, 0.0, 84.0, 96.0],
            inner,
            patch_edge(&f),
            cells,
            7.0,
            3.0,
            move |c, _| (c.row * 2 + c.i * 3 + k, 0.08 - 0.05 * n(c.row), 0.0),
        );
        let deg = a.to_degrees();
        // Names read from left to right, also under the middle.
        let line = if (3..6).contains(&k) {
            arc(189.0, deg + 26.0, deg - 26.0)
        } else {
            arc(189.0, deg - 26.0, deg + 26.0)
        };
        b.name(r, line, 0.5);
    }
    // The closing words: a wreath round the moon.
    let wreath: Vec<Pos2> = (0..=360)
        .map(|i| {
            let a = n(i) / 360.0 * TAU;
            on_circle(c, a, 78.0 + 16.0 * (a * 6.0).cos().abs().powf(0.8))
        })
        .collect();
    let mut cells = Vec::new();
    for i in 0..12 {
        let (a, w) = (n(i) / 12.0 * TAU, TAU / 24.0);
        cells.push(Proto {
            pts: wedge(c, a - w, a, 54.0, 98.0),
            i: i * 2,
            ..Proto::default()
        });
        cells.push(Proto {
            pts: wedge(c, a, a + w, 54.0, 98.0),
            i: i * 2 + 1,
            ..Proto::default()
        });
    }
    b.region(
        Part::Reply,
        [0.0, 0.0, 56.0, 40.0],
        inner,
        wreath,
        cells,
        6.0,
        2.8,
        |c, _| (c.i * 5 + 1, 0.08, 0.0),
    );
    let mut cells = b.polar(c, &[42.0, 60.0], &[16], 0.0, 0.1);
    for (at, r, w) in [
        (c, 43.0, 3.6),
        (c + vec2(10.0, -5.0), 31.0, 3.0),
        (c + vec2(17.0, -8.0), 18.0, 2.8),
    ] {
        cells.push(Proto {
            pts: disc(at, r),
            w: Some(w),
            ..Proto::default()
        });
    }
    b.region(
        Part::Moon,
        [0.0, 0.0, 0.0, 58.0],
        inner,
        disc(c, 58.0),
        cells,
        7.0,
        3.0,
        |_, k| (k, 0.0, 0.0),
    );
    // Four lights.
    for k in 0..4 {
        let x = CX + (n(k) - 1.5) * 135.0;
        let test = k == 1 || k == 2;
        let part = if test { Part::Test } else { Part::Run };
        let fill: Fill = if test {
            [1.0, 0.0, CX - 134.0, 268.0]
        } else {
            [0.0, -1.0, -756.0, 206.0]
        };
        let mut cells = Vec::new();
        for row in 0..12 {
            for i in 0..5 {
                let at = pos2(
                    x + (n(i) - 2.0) * 42.0 + if row % 2 == 1 { 21.0 } else { 0.0 },
                    552.0 + n(row) * 20.0,
                );
                cells.push(Proto {
                    pts: vec![
                        at + vec2(-21.0, 0.0),
                        at + vec2(0.0, -20.0),
                        at + vec2(21.0, 0.0),
                        at + vec2(0.0, 20.0),
                    ],
                    row,
                    i,
                    ..Proto::default()
                });
            }
        }
        let r = b.region(
            part,
            fill,
            inner,
            pointed(x, 126.0, 654.0, 764.0),
            cells,
            9.0,
            2.8,
            move |c, _| (c.row * 2 + c.i * 3 + k, 0.08 - 0.02 * n(c.row), 0.0),
        );
        let at = pos2(x, 664.0);
        let cells = b.polar(at, &[12.0, 38.0], &[8], 0.0, 0.0);
        let m = b.region(
            part,
            fill,
            inner,
            disc(at, 34.0),
            cells,
            6.0,
            2.8,
            move |c, _| (c.i * 3 + k + 1, if c.i % 2 == 0 { 0.22 } else { 0.0 }, 0.0),
        );
        let cells = vec![Proto {
            pts: disc(at, 16.0),
            ..Proto::default()
        }];
        let e = b.region(
            part,
            fill,
            inner,
            disc(at, 12.0),
            cells,
            5.0,
            2.4,
            |_, _| (3, 0.2, 0.35),
        );
        if !test {
            for r in [r, m, e] {
                b.rank(r, usize::from(k == 3));
            }
            b.name(r, vec![pos2(x - 64.0, 741.0), pos2(x + 64.0, 741.0)], 0.5);
        } else if k == 1 {
            b.name(
                r,
                vec![pos2(CX - 130.0, 741.0), pos2(CX + 130.0, 741.0)],
                0.5,
            );
        }
    }
    b.burst(
        pos2(CX, 668.0),
        &[
            (-0.35, 120.0),
            (0.12, 130.0),
            (-1.2, 90.0),
            (1.1, 70.0),
            (2.9, 130.0),
            (-2.75, 110.0),
            (2.2, 80.0),
            (-1.9, 95.0),
            (-0.1, 130.0),
            (3.2, 130.0),
        ],
        1.0,
        2.1,
    );
    for k in 0..8 {
        let a = TAU * n(k) / 8.0;
        for (a, r) in [(a, 135.0), (a + 0.39, 222.0), (a + 0.2, 280.0)] {
            b.burst(
                on_circle(c, a, r),
                &[
                    (-0.4, 60.0),
                    (0.8, 60.0),
                    (2.1, 60.0),
                    (3.3, 60.0),
                    (-1.4, 60.0),
                ],
                0.8,
                1.9,
            );
        }
    }
    for x in [253.0, 658.0] {
        b.burst(
            pos2(x, 664.0),
            &[
                (-0.4, 80.0),
                (0.8, 70.0),
                (2.1, 80.0),
                (3.3, 70.0),
                (-1.4, 90.0),
            ],
            0.9,
            1.9,
        );
    }
    b.sides();
    b.p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_piece_of_glass_can_be_seen_and_lit() {
        for which in [Which::Ship, Which::Rose] {
            let p = Picture::new(which);
            assert!(
                p.cells.len() > 300 && p.cells.len() < 1024,
                "{which:?}: {}",
                p.cells.len()
            );
            let map = p.cell_map(445, 376);
            for part in [
                Part::Prompt,
                Part::Think,
                Part::Read,
                Part::Search,
                Part::Edit,
                Part::Test,
                Part::Run,
                Part::Reply,
                Part::Moon,
                Part::Day,
                Part::Head(0),
                Part::Body(1),
                Part::Water(1),
            ] {
                let seen = map
                    .iter()
                    .filter(|i| {
                        **i > 0
                            && p.cells
                                .get(usize::from(**i) - 1)
                                .is_some_and(|c| p.regions[c.region].part == part)
                    })
                    .count();
                assert!(seen > 200, "{which:?} {part:?}: {seen}");
            }
        }
    }

    #[test]
    fn the_day_reads_back() {
        for i in 0..=20 {
            let p = n(i) / 20.0;
            assert!((day_at(day_pos(p, 291.0)) - p).abs() < 0.01, "{p}");
        }
    }
}
