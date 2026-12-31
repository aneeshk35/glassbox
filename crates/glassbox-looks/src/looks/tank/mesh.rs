//! Every shape in the tank, built in code. World units: 1 is a hundredth of a design pixel times a
//! hundred, so the tank is about 14 wide and 5.4 high; the front glass is z = 0 and depth runs to
//! z = -6.

use std::f32::consts::{PI, TAU};

use glam::{Mat3, Vec3, vec3};

/// Position, normal, colour (or fin coordinates), pivot, (birth, sway).
pub type Vert = [f32; 14];

/// Triangles.
#[derive(Default)]
pub struct Mesh {
    pub v: Vec<Vert>,
    pub i: Vec<u32>,
}

pub fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}
pub fn mix(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}
pub fn smooth(a: f32, b: f32, v: f32) -> f32 {
    let v = clamp01((v - a) / (b - a));
    v * v * (3.0 - 2.0 * v)
}
/// A colour from `0xrrggbb`.
pub fn hex(h: u32) -> Vec3 {
    let [_, r, g, b] = h.to_be_bytes();
    vec3(f32::from(r), f32::from(g), f32::from(b)) / 255.0
}

/// The same row of numbers every time, so the reef always looks the same.
pub struct Rnd(u64);

impl Rnd {
    pub fn new(seed: u64) -> Rnd {
        Rnd(seed.max(1))
    }
    #[allow(clippy::cast_precision_loss)]
    pub fn next(&mut self) -> f32 {
        self.0 = self.0 * 16807 % 2_147_483_647;
        (self.0 as f64 / 2_147_483_647.0) as f32
    }
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.next()
    }
}

fn hash3(x: f32, y: f32, z: f32) -> f32 {
    let s = f64::from(x * 127.1 + y * 311.7 + z * 74.7).sin() * 43758.5453;
    (s - s.floor()) as f32
}

/// Smooth noise, 0..1.
pub fn noise3(x: f32, y: f32, z: f32) -> f32 {
    let (cx, cy, cz) = (x.floor(), y.floor(), z.floor());
    let f = |v: f32| v * v * (3.0 - 2.0 * v);
    let (a, b, c) = (f(x - cx), f(y - cy), f(z - cz));
    let l = |i: f32, j: f32| {
        mix(
            hash3(cx, cy + i, cz + j),
            hash3(cx + 1.0, cy + i, cz + j),
            a,
        )
    };
    mix(
        mix(l(0.0, 0.0), l(1.0, 0.0), b),
        mix(l(0.0, 1.0), l(1.0, 1.0), b),
        c,
    )
}

/// The width the scenery is made for; a wider tank spreads it.
pub const BASE_W: f32 = 13.84;

/// Height of the sand at `x` (before spreading) and `z`.
pub fn floor_y(x: f32, z: f32) -> f32 {
    0.6 - 0.13 * z
        + 0.16 * (noise3(x * 0.5, 0.0, z * 0.6) - 0.5) * clamp01(-z / 1.2)
        + 0.35 * smooth(-3.2, -6.0, z) * noise3(x * 0.35 + 9.0, 1.0, 0.0)
}

fn unit(v: Vec3) -> Vec3 {
    v.normalize_or(Vec3::Y)
}

/// A radius along a tube that ends round.
fn round(r0: f32, r1: f32, cap: f32) -> impl Fn(f32) -> f32 {
    move |u| {
        if u > cap {
            mix(r0, r1, u) * (1.0 - ((u - cap) / (1.0 - cap)).powi(2)).max(0.0).sqrt()
        } else {
            mix(r0, r1, u)
        }
    }
}

/// A line that starts at `p` towards `dir`, turns up by `up` each step and wobbles.
fn bend(r: &mut Rnd, p: Vec3, dir: Vec3, len: f32, up: f32, n: usize, wob: f32) -> Vec<Vec3> {
    let mut o = vec![p];
    let (mut d, mut q) = (unit(dir), p);
    for _ in 0..n {
        let w = vec3(r.range(-1.0, 1.0), 0.0, r.range(-1.0, 1.0));
        d = unit(d + Vec3::Y * up + w * wob);
        q += d * (len / n as f32);
        o.push(q);
    }
    o
}

impl Mesh {
    #[allow(clippy::cast_possible_truncation)]
    fn vert(&mut self, p: Vec3, n: Vec3, c: Vec3, piv: Vec3, birth: f32, sway: f32) -> u32 {
        self.v.push([
            p.x, p.y, p.z, n.x, n.y, n.z, c.x, c.y, c.z, piv.x, piv.y, piv.z, birth, sway,
        ]);
        self.v.len() as u32 - 1
    }

    #[allow(clippy::too_many_arguments)]
    fn tube(
        &mut self,
        pts: &[Vec3],
        rad: impl Fn(f32) -> f32,
        col: impl Fn(f32) -> Vec3,
        birth: f32,
        sway: f32,
        seg: usize,
    ) {
        let n = pts.len();
        if n < 2 {
            return;
        }
        let piv = pts[0];
        let long = (pts[n - 1] - pts[0]).length();
        let mut b = Vec3::Z;
        let mut prev: Vec<u32> = Vec::new();
        for k in 0..n {
            let t = unit(pts[(k + 1).min(n - 1)] - pts[k.saturating_sub(1)]);
            let u = unit(t.cross(b));
            b = unit(u.cross(t));
            let at = k as f32 / (n - 1) as f32;
            let (r, r2) = (rad(at), rad((at + 0.04).min(1.0)));
            let slope = ((r - r2) / (0.04 * long + 1.0e-5)).clamp(-3.0, 3.0);
            let ring: Vec<u32> = (0..seg)
                .map(|j| {
                    let (s, c) = (j as f32 / seg as f32 * TAU).sin_cos();
                    let d = u * c + b * s;
                    self.vert(
                        pts[k] + d * r,
                        unit(d + t * slope),
                        col(at),
                        piv,
                        birth,
                        sway,
                    )
                })
                .collect();
            if !prev.is_empty() {
                for j in 0..seg {
                    let j2 = (j + 1) % seg;
                    self.i
                        .extend([prev[j], ring[j], prev[j2], prev[j2], ring[j], ring[j2]]);
                }
            }
            prev = ring;
        }
    }

    /// A flat blade with a shallow fold along its middle.
    fn leaf(
        &mut self,
        pts: &[Vec3],
        wid: impl Fn(f32) -> f32,
        col: impl Fn(f32, bool) -> Vec3,
        birth: f32,
        sway: f32,
        side: Vec3,
    ) {
        let n = pts.len();
        let mut prev: Option<[u32; 3]> = None;
        for k in 0..n {
            let u = k as f32 / (n - 1) as f32;
            let t = unit(pts[(k + 1).min(n - 1)] - pts[k.saturating_sub(1)]);
            let s = unit(t.cross(side.cross(t)));
            let f = unit(s.cross(t));
            let w = wid(u);
            let row = [-1.0f32, 0.0, 1.0].map(|j| {
                self.vert(
                    pts[k] + s * (w * j) + f * (w * 0.28 * j.abs()),
                    unit(f - s * (j * 0.5)),
                    col(u, j == 0.0),
                    pts[0],
                    birth,
                    sway,
                )
            });
            if let Some(p) = prev {
                for j in 0..2 {
                    self.i
                        .extend([p[j], p[j + 1], row[j], p[j + 1], row[j + 1], row[j]]);
                }
            }
            prev = Some(row);
        }
    }

    /// A sheet of `nu` by `nv` points; `wrap` joins its last column to its first. Normals face
    /// away from its middle, or along `face`.
    #[allow(clippy::too_many_arguments, clippy::cast_possible_truncation)]
    fn sheet(
        &mut self,
        nu: usize,
        nv: usize,
        wrap: (bool, bool),
        face: Option<Vec3>,
        pos: impl Fn(f32, f32) -> Vec3,
        col: impl Fn(f32, f32, Vec3, Vec3) -> Vec3,
        piv: Option<Vec3>,
        birth: f32,
        sway: f32,
    ) {
        let du = if wrap.0 { nu } else { nu - 1 } as f32;
        let dv = if wrap.1 { nv } else { nv - 1 } as f32;
        let p: Vec<Vec3> = (0..nu * nv)
            .map(|k| pos((k / nv) as f32 / du, (k % nv) as f32 / dv))
            .collect();
        let mut idx: Vec<[usize; 3]> = Vec::new();
        for a in 0..if wrap.0 { nu } else { nu - 1 } {
            for b in 0..if wrap.1 { nv } else { nv - 1 } {
                let (a2, b2) = ((a + 1) % nu, (b + 1) % nv);
                let q = [a * nv + b, a2 * nv + b, a * nv + b2, a2 * nv + b2];
                idx.push([q[0], q[1], q[2]]);
                idx.push([q[2], q[1], q[3]]);
            }
        }
        let mut n = vec![Vec3::ZERO; p.len()];
        for t in &idx {
            let c = (p[t[1]] - p[t[0]]).cross(p[t[2]] - p[t[0]]);
            for k in t {
                n[*k] += c;
            }
        }
        // Points on top of each other (a pole, a seam) share their normal.
        let mid = p.iter().copied().sum::<Vec3>() / p.len() as f32;
        let sum: f32 = p
            .iter()
            .zip(&n)
            .map(|(p, n)| n.dot(face.unwrap_or(*p - mid)))
            .sum();
        let sign = if sum < 0.0 { -1.0 } else { 1.0 };
        let base = self.v.len() as u32;
        for k in 0..p.len() {
            let m = if n[k].length_squared() > 1.0e-14 {
                unit(n[k]) * sign
            } else {
                unit(face.unwrap_or(p[k] - mid))
            };
            let c = col((k / nv) as f32 / du, (k % nv) as f32 / dv, p[k], m);
            self.vert(p[k], m, c, piv.unwrap_or(Vec3::ZERO), birth, sway);
        }
        for t in idx {
            let t = t.map(|k| base + k as u32);
            self.i
                .extend(if sign > 0.0 { t } else { [t[0], t[2], t[1]] });
        }
    }

    /// A ball, squashed by `s`.
    fn ball(&mut self, at: Vec3, s: Vec3, seg: (usize, usize), c: Vec3) {
        self.sheet(
            seg.0,
            seg.1,
            (true, false),
            None,
            |u, v| {
                let ((sp, cp), (st, ct)) = ((u * TAU).sin_cos(), (v * PI).sin_cos());
                at + vec3(cp * st, ct, sp * st) * s
            },
            |_, _, _, _| c,
            None,
            -1.0,
            0.0,
        );
    }

    /// A box of size `s` about the origin, put in place by `m` then `at`.
    fn block(&mut self, s: Vec3, m: Mat3, at: Vec3, c: Vec3) {
        for (n, a, b) in [
            (Vec3::X, Vec3::Y, Vec3::Z),
            (Vec3::Y, Vec3::Z, Vec3::X),
            (Vec3::Z, Vec3::X, Vec3::Y),
        ] {
            for sign in [1.0, -1.0] {
                let (n, a) = (n * sign, a * sign);
                let q = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(i, j)| {
                    let p = (n + a * i + b * j) * s * 0.5;
                    self.vert(m * p + at, unit(m * n), c, Vec3::ZERO, -1.0, 0.0)
                });
                self.i.extend([q[0], q[1], q[2], q[0], q[2], q[3]]);
            }
        }
    }
}

/// How many kinds of coral there are.
pub const CORALS: usize = 6;

/// The six corals, always the same.
pub fn corals() -> Vec<Mesh> {
    let mut r = Rnd::new(7);
    vec![
        staghorn(&mut r),
        anemone(&mut r),
        fan(&mut r),
        sword(),
        cups(&mut r),
        tubes(&mut r),
    ]
}

fn staghorn(r: &mut Rnd) -> Mesh {
    #[allow(clippy::too_many_arguments)]
    fn go(b: &mut Mesh, r: &mut Rnd, p: Vec3, d: Vec3, len: f32, rad: f32, lv: usize, t0: f32) {
        let (c0, c1, c2) = (hex(0x00e0_8a00), hex(0x00ff_c91f), hex(0x00ff_f6c4));
        let pts = bend(r, p, d, len, 0.10, 9, 0.08);
        b.tube(
            &pts,
            round(rad, rad * 0.72, 0.82),
            |u| {
                if u > 0.8 && lv > 0 {
                    c1.lerp(c2, (u - 0.8) / 0.2)
                } else {
                    c0.lerp(c1, clamp01((lv as f32 + u) / 3.2))
                }
            },
            t0,
            0.5,
            8,
        );
        if lv < 3 {
            for k in 0..if lv == 0 { 3 } else { 2 } {
                let a = r.range(0.0, std::f32::consts::TAU);
                let at = pts[if k == 0 { 8 } else { 4 + k }];
                let d = unit(pts[8] - pts[6]) + vec3(a.cos() * 0.85, 0.1, a.sin() * 0.5);
                let l = len * r.range(0.62, 0.8);
                go(
                    b,
                    r,
                    at,
                    d,
                    l,
                    rad * 0.74,
                    lv + 1,
                    t0 + 0.2 + k as f32 * 0.035,
                );
            }
        }
    }
    let mut b = Mesh::default();
    for k in 0..6 {
        let a = k as f32 / 6.0 * std::f32::consts::TAU + 0.3;
        go(
            &mut b,
            r,
            vec3(a.cos() * 0.12, -0.1, a.sin() * 0.1),
            vec3(a.cos() * 0.75, 0.9, a.sin() * 0.5),
            0.82,
            0.105,
            0,
            k as f32 * 0.035,
        );
    }
    b
}

fn anemone(r: &mut Rnd) -> Mesh {
    let mut b = Mesh::default();
    let (c0, c1, c2) = (hex(0x0006_7a55), hex(0x003f_dc86), hex(0x00f6_ffc9));
    let foot = bend(r, vec3(0.0, -0.2, 0.0), Vec3::Y, 0.5, 0.0, 8, 0.0);
    b.tube(
        &foot,
        |u| 0.56 * (1.0 - u * u * 0.9).max(0.0).sqrt(),
        |u| hex(0x000a_6b4c).lerp(hex(0x001f_9a62), u),
        0.0,
        0.0,
        22,
    );
    for k in 0..170 {
        let f = ((k as f32 + 0.5) / 170.0).sqrt();
        let (s, c) = (k as f32 * 2.399_96).sin_cos();
        let rad = f * 0.5;
        let d = vec3(c * f * 1.25, 1.05 - f, s * f * 1.1);
        let len = r.range(0.8, 1.2) * (1.12 - 0.25 * f);
        let pts = bend(
            r,
            vec3(c * rad, 0.26 - f * f * 0.22, s * rad),
            d,
            len,
            0.06 + 0.05 * f,
            9,
            0.2,
        );
        b.tube(
            &pts,
            |u| {
                if u > 0.86 {
                    0.074 * (1.0 - ((u - 0.92) / 0.085).powi(2)).max(0.0).sqrt() + 0.001
                } else {
                    mix(0.060, 0.040, u)
                }
            },
            |u| if u > 0.84 { c2 } else { c0.lerp(c1, u * 1.1) },
            (1.0 - f) * 0.12 + (k % 13) as f32 / 13.0 * 0.52,
            2.6,
            6,
        );
    }
    b
}

fn fan(r: &mut Rnd) -> Mesh {
    #[allow(clippy::too_many_arguments)]
    fn go(b: &mut Mesh, r: &mut Rnd, p: Vec3, a: f32, len: f32, rad: f32, lv: usize, t0: f32) {
        let (c0, c1, c2) = (hex(0x00b5_350a), hex(0x00ff_7a1f), hex(0x00ff_e2a0));
        let mut pts = vec![p];
        let (mut q, mut w) = (p, a);
        for _ in 0..6 {
            w += r.range(-0.09, 0.09) - w * 0.015;
            q += vec3(
                w.sin() * len / 6.0,
                w.cos() * len / 6.0,
                r.range(-0.015, 0.015),
            );
            pts.push(q);
        }
        let tip = round(rad, rad * 0.8, 0.8);
        let (ca, cb) = if lv > 4 { (c1, c2) } else { (c0, c1) };
        b.tube(
            &pts,
            |u| {
                if lv < 6 {
                    mix(rad, rad * 0.82, u)
                } else {
                    tip(u)
                }
            },
            |u| ca.lerp(cb, clamp01((lv as f32 + u) / 7.0)),
            t0,
            0.7,
            6,
        );
        if lv < 6 {
            let sp = if lv < 2 { 0.42 } else { 0.27 };
            let l = w - sp * r.range(0.7, 1.2);
            go(b, r, q, l, len * 0.86, rad * 0.78, lv + 1, t0 + 0.105);
            let l = w + sp * r.range(0.7, 1.2);
            go(b, r, q, l, len * 0.86, rad * 0.78, lv + 1, t0 + 0.105);
            if lv > 1 && r.next() > 0.55 {
                let l = w + r.range(-0.6, 0.6);
                go(b, r, pts[3], l, len * 0.6, rad * 0.6, lv + 2, t0 + 0.16);
            }
        }
    }
    let mut b = Mesh::default();
    go(&mut b, r, vec3(0.0, -0.1, 0.0), 0.0, 0.5, 0.095, 0, 0.0);
    go(&mut b, r, vec3(0.06, -0.1, 0.05), 0.5, 0.44, 0.08, 1, 0.05);
    go(
        &mut b,
        r,
        vec3(-0.06, -0.1, -0.04),
        -0.52,
        0.44,
        0.08,
        1,
        0.05,
    );
    b
}

fn sword() -> Mesh {
    let mut b = Mesh::default();
    let (c0, c1, c2) = (hex(0x000f_6b2e), hex(0x0046_b52b), hex(0x00c3_f05a));
    for k in 0..24 {
        let (s, c) = (k as f32 * 2.399_96).sin_cos();
        let t = k as f32 / 24.0;
        let (len, out) = (mix(1.9, 0.8, t), mix(0.28, 1.05, t));
        let mut q = vec3(0.0, -0.08, 0.0);
        let mut w = unit(vec3(c * out, 1.0, s * out * 0.7));
        let mut pts = vec![q];
        for _ in 0..12 {
            w = unit(w + vec3(c * 0.10, -0.055, s * 0.07));
            q += w * (len / 12.0);
            pts.push(q);
        }
        let shade = (k % 3) as f32 * 0.12;
        b.leaf(
            &pts,
            |u| {
                if u < 0.22 {
                    0.022
                } else {
                    0.19 * (PI * clamp01((u - 0.16) / 0.84).powf(0.8))
                        .sin()
                        .max(0.0)
                        .powf(0.8)
                        + 0.004
                }
            },
            |u, mid| {
                c0.lerp(c1, u * 0.8 + shade)
                    .lerp(c2, if mid { 0.55 } else { u * 0.25 })
            },
            t * 0.62,
            1.5,
            vec3(-s, 0.0, c),
        );
    }
    b
}

/// A tube sponge: outer wall, rolled lip, dark inside.
#[allow(clippy::too_many_arguments)]
fn cup(
    b: &mut Mesh,
    r: &mut Rnd,
    p: Vec3,
    d: Vec3,
    len: f32,
    r0: f32,
    r1: f32,
    c: [Vec3; 3],
    birth: f32,
) {
    let mut pts = bend(r, p, d, len, 0.06, 12, 0.04);
    let top = pts[12];
    let t = unit(pts[12] - pts[11]);
    pts.extend([0.03, 0.02, -0.05, -0.2].map(|k| top + t * k));
    let mut rad: Vec<f32> = (0..13)
        .map(|k| mix(r0, r1, (k as f32 / 12.0).powf(0.8)) * (1.0 + 0.018 * (k as f32 * 2.1).sin()))
        .collect();
    rad.extend([r1 * 0.97, r1 * 0.8, r1 * 0.68, r1 * 0.5]);
    b.tube(
        &pts,
        |u| {
            let f = u * 16.0;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let i = (f as usize).min(15);
            mix(rad[i], rad[i + 1], f - i as f32)
        },
        |u| {
            if u > 0.93 {
                c[0].lerp(vec3(0.05, 0.05, 0.1), 0.6)
            } else if u > 0.78 {
                c[2]
            } else {
                c[0].lerp(c[1], u * 1.35)
            }
        },
        birth,
        0.35,
        14,
    );
}

fn cups(r: &mut Rnd) -> Mesh {
    let mut b = Mesh::default();
    let c = [hex(0x000d_4fa8), hex(0x002f_8df0), hex(0x00d6_f1ff)];
    for k in 0..11 {
        let (s, co) = (k as f32 * 2.4).sin_cos();
        let rad = 0.13 * (k as f32).sqrt() * 1.5;
        let len = r.range(0.42, 0.7) * if k > 3 { 1.5 } else { 1.0 };
        let birth = if k < 4 {
            k as f32 * 0.02
        } else {
            0.3 + k as f32 * 0.035
        };
        cup(
            &mut b,
            r,
            vec3(co * rad, -0.08, s * rad * 0.8),
            vec3(co * 0.3, 1.0, s * 0.3),
            len,
            0.075,
            0.17,
            c,
            birth,
        );
    }
    b
}

fn tubes(r: &mut Rnd) -> Mesh {
    let mut b = Mesh::default();
    let c = [hex(0x004b_2ba8), hex(0x009b_74f2), hex(0x00ef_e6ff)];
    for (k, len) in [2.3, 1.75, 2.0, 1.3, 1.55, 1.05, 1.2, 0.8, 0.7, 0.9, 0.55]
        .into_iter()
        .enumerate()
    {
        let (s, co) = (k as f32 * 2.2 + 0.4).sin_cos();
        let rad = 0.17 * (k as f32).sqrt() * 1.25;
        cup(
            &mut b,
            r,
            vec3(co * rad * 1.35, -0.1, s * rad),
            vec3(co * 0.22, 1.0, s * 0.15),
            len,
            0.13,
            0.2,
            c,
            k as f32 * 0.062,
        );
    }
    b
}

/// The sand, from `x0` to `x1` (before spreading).
pub fn sand(x0: f32, x1: f32) -> Mesh {
    let mut b = Mesh::default();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = ((x1 - x0) * 9.0) as usize;
    b.sheet(
        n,
        60,
        (false, false),
        Some(Vec3::Y),
        |u, v| {
            let (x, z) = (along(x0, x1, u), mix(0.1, -6.1, v).min(0.02));
            vec3(x, floor_y(x, z.min(0.0)), z)
        },
        |_, _, _, _| Vec3::ONE,
        None,
        -1.0,
        0.0,
    );
    b
}

/// Along a long tank; the last stretch of one without a right wall goes on out of sight.
fn along(x0: f32, x1: f32, u: f32) -> f32 {
    if u > 0.999 && x1 > 20.0 {
        90.0
    } else {
        mix(x0, x1, u)
    }
}

/// The water's surface, flat; the shader makes waves.
pub fn surface(x0: f32, x1: f32) -> Mesh {
    let mut b = Mesh::default();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = ((x1 - x0) * 5.5) as usize;
    b.sheet(
        n,
        44,
        (false, false),
        Some(Vec3::NEG_Y),
        |u, v| vec3(along(x0, x1, u), 0.0, mix(0.0, -6.1, v)),
        |_, _, _, _| Vec3::ONE,
        None,
        -1.0,
        0.0,
    );
    b
}

/// A flat wall of 1 by 1 (x and y 0..1), stretched by its matrix.
pub fn wall() -> Mesh {
    let mut b = Mesh::default();
    b.sheet(
        2,
        2,
        (false, false),
        Some(Vec3::Z),
        |u, v| vec3(u, v, 0.0),
        |_, _, _, _| Vec3::ONE,
        None,
        -1.0,
        0.0,
    );
    b
}

/// Rocks and pebbles. Each keeps its middle as pivot, so a wider tank can move them apart.
pub fn rocks() -> Mesh {
    let mut b = Mesh::default();
    #[rustfmt::skip]
    let all: [[f32; 7]; 12] = [
        [2.4, 1.2, -4.3, 1.5, 0.95, 0.7, 1.0], [3.9, 1.2, -4.7, 0.95, 1.5, 0.6, 5.0],
        [1.0, 1.1, -4.8, 1.0, 1.35, 0.6, 9.0], [10.0, 1.2, -4.5, 1.35, 0.9, 0.7, 14.0],
        [11.5, 1.25, -4.8, 1.25, 1.75, 0.7, 21.0], [12.9, 1.2, -4.4, 1.0, 1.05, 0.7, 33.0],
        [7.3, 1.0, -5.0, 1.1, 0.55, 0.5, 41.0], [4.1, 0.72, -0.9, 0.20, 0.13, 0.16, 50.0],
        [4.36, 0.70, -0.75, 0.12, 0.08, 0.1, 51.0], [9.72, 0.72, -0.95, 0.22, 0.14, 0.16, 53.0],
        [7.95, 0.72, -1.0, 0.15, 0.1, 0.12, 55.0], [2.15, 0.7, -0.8, 0.14, 0.09, 0.1, 57.0],
    ];
    for [x, y, z, sx, sy, sz, s] in all {
        let small = sx < 0.5;
        b.sheet(
            if small { 16 } else { 44 },
            if small { 12 } else { 30 },
            (true, false),
            None,
            |u, v| {
                let ((sp, cp), (st, ct)) = ((u * TAU).sin_cos(), (v * PI).sin_cos());
                let (a, c, d) = (cp * st, ct, sp * st);
                let f = 0.72
                    + 0.5 * noise3(a * 1.6 + s, c * 1.6, d * 1.6)
                    + 0.16 * noise3(a * 5.0 + s, c * 5.0, d * 5.0);
                vec3(x + a * f * sx, y + c * f * sy, z + d * f * sz)
            },
            |_, _, p, n| {
                let m = smooth(
                    0.35,
                    0.8,
                    n.y + 0.5 * (noise3(p.x * 3.0, p.y * 3.0, p.z * 3.0) - 0.5),
                );
                hex(0x007a_7f8c)
                    .lerp(hex(0x00b7_a48c), noise3(p.x * 2.0, p.y * 2.0, 4.0))
                    .lerp(hex(0x005d_a63a), m * 0.85)
            },
            Some(vec3(x, y, z)),
            -1.0,
            0.0,
        );
    }
    b
}

const GREENS: [[u32; 2]; 3] = [
    [0x000d_6e38, 0x007f_d13b],
    [0x000a_7a55, 0x005f_e08a],
    [0x002f_7d12, 0x00c2_ea4a],
];

#[allow(clippy::too_many_arguments)]
fn blade(
    b: &mut Mesh,
    r: &mut Rnd,
    x: f32,
    z: f32,
    y: f32,
    high: f32,
    w: f32,
    g: [u32; 2],
    birth: f32,
    rows: usize,
) {
    let a = r.range(0.0, std::f32::consts::TAU);
    let pts: Vec<Vec3> = (0..=rows)
        .map(|k| {
            let u = k as f32 / rows as f32;
            vec3(
                x + a.cos() * 0.22 * high * u * u * 0.6 + 0.06 * (u * 7.0 + a).sin(),
                y - 0.1 + high * u,
                z + a.sin() * 0.15 * u * u,
            )
        })
        .collect();
    let (ca, cb) = (hex(g[0]), hex(g[1]));
    b.leaf(
        &pts,
        |u| {
            w * (0.35 + 0.65 * (PI * clamp01(u * 0.85 + 0.12)).sin())
                * if u > 0.97 { 0.15 } else { 1.0 }
        },
        |u, _| ca.lerp(cb, u),
        birth,
        0.28,
        vec3((a * 0.3).cos(), 0.0, (a * 0.3).sin() * 0.6),
    );
}

/// The green behind the reef; it grows with everything the session adds.
pub fn greens() -> Mesh {
    let mut b = Mesh::default();
    let mut r = Rnd::new(77);
    #[rustfmt::skip]
    let tufts: [(f32, f32, usize, f32, f32, usize); 7] = [
        (0.5, -4.0, 16, 3.3, 0.5, 0), (4.9, -5.2, 13, 2.7, 0.55, 1), (6.1, -4.9, 12, 2.0, 0.6, 2),
        (8.7, -5.1, 15, 3.0, 0.55, 0), (13.3, -4.2, 14, 3.4, 0.5, 1), (2.9, -5.4, 9, 3.4, 0.5, 1),
        (10.6, -5.5, 9, 3.6, 0.5, 2),
    ];
    for (cx, cz, n, high, sp, g) in tufts {
        for _ in 0..n {
            let (x, z) = (cx + r.range(-sp, sp), cz + r.range(-0.35, 0.35));
            let (h, w, t) = (
                high * r.range(0.55, 1.0),
                r.range(0.05, 0.085),
                r.range(-0.2, 0.68),
            );
            blade(&mut b, &mut r, x, z, floor_y(x, z), h, w, GREENS[g], t, 12);
        }
    }
    for k in 0..210 {
        let (x, z) = (r.range(0.2, BASE_W - 0.2), r.range(-3.7, -2.7));
        let (h, w, t) = (
            r.range(0.22, 0.55),
            r.range(0.022, 0.04),
            r.range(0.05, 0.7),
        );
        blade(
            &mut b,
            &mut r,
            x,
            z,
            floor_y(x, z),
            h,
            w,
            GREENS[k % 3],
            t,
            7,
        );
    }
    b
}

/// A thick meadow about the origin: the files that have no coral of their own.
pub fn meadow() -> Mesh {
    let mut b = Mesh::default();
    let mut r = Rnd::new(501);
    for k in 0..90 {
        let f = (k as f32 / 90.0).sqrt();
        let (s, c) = (k as f32 * 2.399_96).sin_cos();
        let (x, z) = (c * f * 0.95 + r.range(-0.06, 0.06), s * f * 0.5);
        let h = r.range(0.75, 1.5) * (1.15 - 0.45 * f);
        let w = r.range(0.045, 0.075);
        blade(
            &mut b,
            &mut r,
            x,
            z,
            0.0,
            h,
            w,
            GREENS[k % 3],
            k as f32 / 90.0 * 0.68,
            9,
        );
    }
    b
}

/// The treasure chest: its box, its coins and its lid (which turns about its back edge).
pub fn chest() -> [Mesh; 3] {
    let wood = |k: f32| hex(0x009a_5a24).lerp(hex(0x00c9_8440), k);
    let gold = hex(0x00ff_c83a);
    let mut b = Mesh::default();
    let mut bx = |w: f32, h: f32, d: f32, x: f32, y: f32, z: f32, c: Vec3| {
        b.block(vec3(w, h, d), Mat3::IDENTITY, vec3(x, y, z), c);
    };
    for k in 0..4 {
        let y = 0.075 + k as f32 * 0.145;
        let odd = (k % 2) as f32 * 0.5;
        bx(1.16, 0.135, 0.06, 0.0, y, 0.33, wood(odd + 0.2));
        bx(1.16, 0.135, 0.06, 0.0, y, -0.33, wood(0.1));
        for s in [-1.0, 1.0] {
            bx(0.06, 0.135, 0.68, s * 0.57, y, 0.0, wood(odd + 0.1));
        }
    }
    bx(1.1, 0.05, 0.62, 0.0, 0.03, 0.0, wood(0.0));
    for x in [-0.52, 0.52] {
        bx(0.13, 0.6, 0.06, x, 0.3, 0.355, gold);
        bx(0.06, 0.6, 0.1, x * 1.17, 0.3, 0.32, gold);
    }
    bx(1.22, 0.06, 0.07, 0.0, 0.57, 0.35, gold);
    bx(1.22, 0.06, 0.07, 0.0, 0.03, 0.35, gold);
    bx(0.2, 0.2, 0.05, 0.0, 0.46, 0.40, gold);
    bx(0.05, 0.08, 0.03, 0.0, 0.45, 0.43, hex(0x005a_3208));

    let mut coins = Mesh::default();
    let mut r = Rnd::new(91);
    for k in 0..46 {
        let s = r.range(0.06, 0.1);
        let at = vec3(
            r.range(-0.48, 0.48),
            0.44 + r.range(0.0, 0.13),
            r.range(-0.24, 0.24),
        );
        let c = if k % 6 == 0 {
            hex(0x0035_d6b4)
        } else if k % 9 == 0 {
            Vec3::ONE
        } else {
            gold
        };
        coins.ball(at, vec3(s, s * 0.55, s), (10, 8), c);
    }

    let mut lid = Mesh::default();
    let squash = Mat3::from_diagonal(vec3(1.0, 0.82, 1.0));
    for k in 0..9 {
        let a = (k as f32 + 0.5) / 9.0 * PI;
        let turn = squash * Mat3::from_rotation_x(PI / 2.0 - a);
        let back = vec3(0.0, 0.0, 0.35);
        lid.block(
            vec3(1.16, 0.055, 0.128),
            turn,
            turn * vec3(0.0, 0.345, 0.0) + back,
            wood((k % 2) as f32 * 0.55 + 0.25),
        );
        for x in [-0.52, 0.0, 0.52] {
            lid.block(
                vec3(0.12, 0.06, 0.132),
                turn,
                turn * vec3(x, 0.357, 0.0) + back,
                gold,
            );
        }
    }
    for s in [-1.0, 1.0] {
        for side in [-0.025, 0.025] {
            let n = Vec3::X * f32::signum(side);
            let c = lid.vert(
                vec3(s * 0.55 + side, 0.0, 0.35),
                n,
                wood(0.15),
                Vec3::ZERO,
                -1.0,
                0.0,
            );
            let rim: Vec<u32> = (0..=20)
                .map(|k| {
                    let (sn, cs) = (k as f32 / 20.0 * PI).sin_cos();
                    let p = vec3(s * 0.55 + side, sn * 0.33 * 0.82, 0.35 + cs * 0.33);
                    lid.vert(p, n, wood(0.15), Vec3::ZERO, -1.0, 0.0)
                })
                .collect();
            for w in rim.windows(2) {
                lid.i.extend(if side > 0.0 {
                    [c, w[1], w[0]]
                } else {
                    [c, w[0], w[1]]
                });
            }
        }
    }
    [b, coins, lid]
}

/// The starfish, standing, facing the front.
pub fn star() -> Mesh {
    let mut b = Mesh::default();
    b.sheet(
        27,
        90,
        (false, true),
        Some(Vec3::Z),
        |f, v| {
            let t = v * TAU;
            let k = (0.5 + 0.5 * (5.0 * t).cos()).powf(1.5);
            let q = f * (0.19 + 0.33 * k);
            let ridge = (1.0 - f * f).max(0.0).sqrt()
                * (0.085 + 0.03 * (1.0 - f))
                * (0.8 + 0.5 * k * (1.0 - f));
            vec3(
                t.sin() * q,
                t.cos() * q,
                ridge + 0.012 * (f * 24.0).sin() * (t * 20.0).sin() * (1.0 - f),
            )
        },
        |_, _, _, _| Vec3::ONE,
        None,
        -1.0,
        0.0,
    );
    b
}

/// How many lily pads there are to hand out.
pub const PADS: usize = 6;

/// The lily pads, each with its roots.
pub fn pads() -> Vec<Mesh> {
    let mut r = Rnd::new(303);
    [0.42, 0.34, 0.46, 0.3, 0.4, 0.36f32]
        .into_iter()
        .map(|rad| {
            let mut b = Mesh::default();
            let rim = hex(0x006c_c83a);
            for (y, r1, n, inner, outer) in [
                (0.0175, rad, Vec3::Y, rim, rim),
                (
                    -0.0175,
                    rad * 0.94,
                    Vec3::NEG_Y,
                    hex(0x003f_9a2c),
                    hex(0x00a4_dc52),
                ),
            ] {
                let c = b.vert(vec3(0.0, y, 0.0), n, inner, Vec3::ZERO, -1.0, 0.0);
                let ring: Vec<u32> = (0..=34)
                    .map(|k| {
                        let (s, c) = (0.22 + k as f32 / 34.0 * 5.85).sin_cos();
                        b.vert(vec3(s * r1, y, c * r1), n, outer, Vec3::ZERO, -1.0, 0.0)
                    })
                    .collect();
                for w in ring.windows(2) {
                    b.i.extend(if y > 0.0 {
                        [c, w[0], w[1]]
                    } else {
                        [c, w[1], w[0]]
                    });
                }
            }
            b.sheet(
                35,
                2,
                (false, false),
                None,
                |u, v| {
                    let (s, c) = (0.22 + u * 5.85).sin_cos();
                    let q = mix(rad, rad * 0.94, v);
                    vec3(s * q, mix(0.0175, -0.0175, v), c * q)
                },
                |_, _, _, _| rim,
                None,
                -1.0,
                0.0,
            );
            for _ in 0..4 {
                let p = vec3(r.range(-0.06, 0.06), 0.0, r.range(-0.05, 0.05));
                let d = vec3(r.range(-0.3, 0.3), -1.0, r.range(-0.2, 0.2));
                let len = r.range(0.3, 0.75);
                let pts = bend(&mut r, p, d, len, 0.0, 7, 0.2);
                b.tube(
                    &pts,
                    |u| 0.012 * (1.0 - u * 0.7),
                    |_| hex(0x008f_c36a),
                    -1.0,
                    0.0,
                    5,
                );
            }
            b
        })
        .collect()
}

/// A kind of fish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Build {
    /// The big one, with veils for fins: the main agent.
    Gold,
    /// Tall and flat.
    Angel,
    /// Long and quick.
    Dart,
    /// Small and round.
    Round,
}

impl Build {
    /// How long it is without its tail.
    pub fn len(self) -> f32 {
        match self {
            Build::Gold => 1.9,
            Build::Angel => 1.25,
            Build::Dart => 1.7,
            Build::Round => 1.3,
        }
    }
    /// Height above and below its middle that a name must clear.
    pub fn below(self) -> f32 {
        match self {
            Build::Gold => 1.0,
            Build::Angel => 0.72,
            Build::Dart => 0.42,
            Build::Round => 0.56,
        }
    }
    /// Eye: x, y, z, radius.
    pub fn eye(self) -> [f32; 4] {
        match self {
            Build::Gold => [0.60, 0.13, 0.258, 0.175],
            Build::Angel => [0.40, 0.09, 0.082, 0.085],
            Build::Dart => [0.62, 0.05, 0.098, 0.082],
            Build::Round => [0.42, 0.09, 0.128, 0.098],
        }
    }
    /// Mouth: x, y, radius.
    pub fn mouth(self) -> [f32; 3] {
        match self {
            Build::Gold => [0.935, -0.05, 0.066],
            Build::Angel => [0.62, -0.01, 0.038],
            Build::Dart => [0.84, -0.01, 0.036],
            Build::Round => [0.635, -0.02, 0.042],
        }
    }
    /// Outline from nose to tail: (place, top, bottom, half width).
    fn profile(self) -> &'static [[f32; 4]] {
        match self {
            Build::Gold => &[
                [0.0, 0.0, 0.0, 0.0],
                [0.006, 0.07, 0.06, 0.07],
                [0.03, 0.155, 0.13, 0.15],
                [0.08, 0.27, 0.21, 0.25],
                [0.16, 0.41, 0.32, 0.335],
                [0.28, 0.54, 0.44, 0.39],
                [0.42, 0.58, 0.50, 0.385],
                [0.56, 0.51, 0.46, 0.32],
                [0.7, 0.37, 0.33, 0.22],
                [0.85, 0.22, 0.19, 0.115],
                [1.0, 0.16, 0.14, 0.05],
            ],
            Build::Angel => &[
                [0.0, 0.0, 0.0, 0.0],
                [0.01, 0.05, 0.05, 0.05],
                [0.05, 0.11, 0.10, 0.08],
                [0.14, 0.25, 0.22, 0.115],
                [0.28, 0.43, 0.40, 0.135],
                [0.45, 0.53, 0.52, 0.13],
                [0.62, 0.45, 0.45, 0.10],
                [0.8, 0.24, 0.24, 0.06],
                [0.92, 0.12, 0.12, 0.04],
                [1.0, 0.11, 0.11, 0.025],
            ],
            Build::Dart => &[
                [0.0, 0.0, 0.0, 0.0],
                [0.008, 0.045, 0.04, 0.045],
                [0.04, 0.09, 0.085, 0.085],
                [0.12, 0.16, 0.15, 0.125],
                [0.28, 0.235, 0.215, 0.155],
                [0.48, 0.25, 0.235, 0.155],
                [0.7, 0.19, 0.175, 0.11],
                [0.88, 0.10, 0.095, 0.05],
                [1.0, 0.085, 0.08, 0.025],
            ],
            Build::Round => &[
                [0.0, 0.0, 0.0, 0.0],
                [0.01, 0.05, 0.05, 0.05],
                [0.05, 0.12, 0.11, 0.10],
                [0.14, 0.24, 0.21, 0.165],
                [0.28, 0.345, 0.32, 0.205],
                [0.45, 0.385, 0.37, 0.20],
                [0.62, 0.325, 0.32, 0.155],
                [0.8, 0.195, 0.19, 0.09],
                [0.92, 0.115, 0.11, 0.045],
                [1.0, 0.105, 0.10, 0.025],
            ],
        }
    }
    /// Top, bottom and half width at `u` along the body.
    fn at(self, u: f32) -> [f32; 3] {
        let p = self.profile();
        let n = p.len();
        let mut i = 0;
        while i < n - 2 && u > p[i + 1][0] {
            i += 1;
        }
        let (a, b, c, d) = (
            p[i.saturating_sub(1)],
            p[i],
            p[i + 1],
            p[(i + 2).min(n - 1)],
        );
        let h = c[0] - b[0];
        let t = clamp01((u - b[0]) / h);
        [1, 2, 3].map(|k| {
            let sec = (c[k] - b[k]) / h;
            let m0 = if i > 0 {
                f32::midpoint((b[k] - a[k]) / (b[0] - a[0]), sec)
            } else {
                sec
            };
            let m1 = if i < n - 2 {
                f32::midpoint((d[k] - c[k]) / (d[0] - c[0]), sec)
            } else {
                sec
            };
            let (t2, t3) = (t * t, t * t * t);
            ((2.0 * t3 - 3.0 * t2 + 1.0) * b[k]
                + (t3 - 2.0 * t2 + t) * h * m0
                + (3.0 * t2 - 2.0 * t3) * c[k]
                + (t3 - t2) * h * m1)
                .max(0.0)
        })
    }
}

/// A fish in parts that move on their own.
pub struct FishMesh {
    pub body: Mesh,
    pub fins: Mesh,
    /// The two side fins: about their own root.
    pub side: [Mesh; 2],
    pub mouth: Mesh,
}

impl Mesh {
    /// A fin: from `root` over `ctrl` to `tip`, `a` running along it.
    fn fin(
        &mut self,
        root: impl Fn(f32) -> Vec3,
        ctrl: impl Fn(f32) -> Vec3,
        tip: impl Fn(f32) -> Vec3,
        rays: f32,
        flex: f32,
        (na, nb): (usize, usize),
    ) {
        // The first fin drawn is the tail.
        let tail = if self.v.is_empty() && root(0.0).x < -0.3 {
            1.0
        } else {
            0.0
        };
        self.sheet(
            na + 1,
            nb + 1,
            (false, false),
            Some(Vec3::Z),
            |a, b| {
                let k = 1.0 - b;
                root(a) * (k * k) + ctrl(a) * (2.0 * k * b) + tip(a) * (b * b)
            },
            |a, b, _, _| vec3(a, b, flex),
            Some(vec3(rays, tail, 0.0)),
            -1.0,
            0.0,
        );
    }
}

#[allow(clippy::too_many_lines)]
pub fn fish(kind: Build) -> FishMesh {
    let len = kind.len();
    let nose = len / 2.0;
    let mut body = Mesh::default();
    body.sheet(
        if kind == Build::Gold { 85 } else { 56 },
        if kind == Build::Gold { 44 } else { 32 },
        (false, true),
        None,
        |r, v| {
            let u = r.powf(1.55);
            let [t, bt, w] = kind.at(u);
            let (s, c) = (v * TAU).sin_cos();
            vec3(
                nose - u * len,
                if s > 0.0 { t } else { bt } * s,
                w * c.signum() * c.abs().powf(0.88),
            )
        },
        |_, _, _, _| Vec3::ONE,
        None,
        -1.0,
        0.0,
    );
    let top = |x: f32| kind.at(clamp01((nose - x) / len))[0];
    let low = |x: f32| kind.at(clamp01((nose - x) / len))[1];
    let mut f = Mesh::default();
    let v = vec3;
    let (side_len, side_spread, side_flex);
    match kind {
        Build::Gold => {
            let lobe = |a: f32| {
                let t = mix(62.0, -66.0, a).to_radians();
                (t, 1.12 + 0.74 * ((a - 0.47).abs() * 2.0).powf(1.2))
            };
            f.fin(
                |a| v(-0.90, mix(0.155, -0.135, a), 0.0),
                |a| {
                    let (t, l) = lobe(a);
                    v(
                        -0.95 - (t * 0.55).cos() * l * 0.55,
                        (t * 0.9).sin() * l * 0.52,
                        0.0,
                    )
                },
                |a| {
                    let (t, l) = lobe(a);
                    v(-0.95 - t.cos() * l * 1.12, t.sin() * l * 0.92 - 0.12, 0.0)
                },
                26.0,
                1.25,
                (60, 26),
            );
            f.fin(
                |a| {
                    let x = mix(0.36, -0.74, a);
                    v(x, top(x) - 0.03, 0.0)
                },
                |a| {
                    v(
                        mix(0.30, -0.86, a),
                        top(mix(0.36, -0.74, a)) + mix(0.42, 0.20, a),
                        0.0,
                    )
                },
                |a| {
                    let h = 0.74 * (PI * mix(0.30, 0.86, a)).sin();
                    v(mix(-0.02, -1.42, a), top(mix(0.36, -0.74, a)) + h, 0.0)
                },
                20.0,
                0.62,
                (44, 20),
            );
            f.fin(
                |a| {
                    let x = mix(-0.28, -0.80, a);
                    v(x, -low(x) + 0.03, 0.0)
                },
                |a| v(mix(-0.40, -0.98, a), -mix(0.62, 0.36, a), 0.0),
                |a| v(mix(-0.82, -1.5, a), -mix(0.98, 0.62, a), 0.0),
                12.0,
                0.85,
                (30, 18),
            );
            for s in [-1.0, 1.0] {
                f.fin(
                    |a| v(mix(0.24, 0.02, a), -0.43, s * 0.13),
                    |a| v(mix(0.14, -0.12, a), -0.74, s * 0.20),
                    |a| v(mix(-0.12, -0.58, a), -mix(1.12, 0.86, a), s * 0.26),
                    8.0,
                    0.75,
                    (24, 16),
                );
            }
            (side_len, side_spread, side_flex) = (0.62, 0.85, 0.45);
        }
        Build::Angel => {
            f.fin(
                |a| v(-0.58, mix(0.10, -0.10, a), 0.0),
                |a| v(-0.72, mix(0.22, -0.22, a), 0.0),
                |a| v(-1.0 - 0.05 * (a - 0.5).abs(), mix(0.36, -0.36, a), 0.0),
                12.0,
                0.5,
                (24, 14),
            );
            f.fin(
                |a| {
                    let x = mix(0.22, -0.50, a);
                    v(x, top(x) - 0.02, 0.0)
                },
                |a| v(mix(0.02, -0.62, a), mix(0.86, 0.32, a), 0.0),
                |a| v(mix(-0.62, -0.72, a), mix(1.30, 0.30, a), 0.0),
                14.0,
                0.35,
                (30, 16),
            );
            f.fin(
                |a| {
                    let x = mix(0.12, -0.50, a);
                    v(x, -low(x) + 0.02, 0.0)
                },
                |a| v(mix(-0.04, -0.62, a), -mix(0.84, 0.32, a), 0.0),
                |a| v(mix(-0.66, -0.72, a), -mix(1.22, 0.30, a), 0.0),
                14.0,
                0.35,
                (30, 16),
            );
            for s in [-1.0, 1.0] {
                f.fin(
                    |a| v(mix(0.26, 0.20, a), -0.32, s * 0.05),
                    |a| v(mix(0.16, 0.10, a), -0.62, s * 0.08),
                    |a| v(mix(-0.10, -0.14, a), -1.0, s * 0.10),
                    3.0,
                    0.4,
                    (6, 12),
                );
            }
            (side_len, side_spread, side_flex) = (0.30, 0.8, 0.3);
        }
        Build::Dart => {
            f.fin(
                |a| v(-0.80, mix(0.085, -0.08, a), 0.0),
                |a| v(-0.98, mix(0.20, -0.20, a), 0.0),
                |a| {
                    let x = -1.30 + 0.26 * (1.0 - ((a - 0.5).abs() * 2.0).powf(1.5));
                    v(x, mix(0.40, -0.40, a), 0.0)
                },
                14.0,
                0.4,
                (28, 14),
            );
            f.fin(
                |a| {
                    let x = mix(0.36, -0.62, a);
                    v(x, top(x) - 0.02, 0.0)
                },
                |a| {
                    let x = mix(0.28, -0.70, a);
                    v(x, top(x) + 0.12, 0.0)
                },
                |a| {
                    v(
                        mix(0.14, -0.86, a),
                        top(mix(0.36, -0.62, a)) + mix(0.24, 0.14, a),
                        0.0,
                    )
                },
                20.0,
                0.3,
                (36, 10),
            );
            f.fin(
                |a| {
                    let x = mix(-0.1, -0.62, a);
                    v(x, -low(x) + 0.02, 0.0)
                },
                |a| v(mix(-0.18, -0.7, a), -0.33, 0.0),
                |a| v(mix(-0.34, -0.86, a), -mix(0.40, 0.22, a), 0.0),
                12.0,
                0.3,
                (24, 10),
            );
            (side_len, side_spread, side_flex) = (0.34, 0.7, 0.3);
        }
        Build::Round => {
            f.fin(
                |a| v(-0.60, mix(0.10, -0.10, a), 0.0),
                |a| v(-0.78, mix(0.24, -0.24, a), 0.0),
                |a| {
                    let x = -1.06 + 0.06 * (1.0 - ((a - 0.5).abs() * 2.0).powi(2));
                    v(x, mix(0.36, -0.36, a), 0.0)
                },
                12.0,
                0.5,
                (24, 14),
            );
            f.fin(
                |a| {
                    let x = mix(0.24, -0.50, a);
                    v(x, top(x) - 0.02, 0.0)
                },
                |a| {
                    let x = mix(0.14, -0.60, a);
                    v(x, top(x) + 0.20, 0.0)
                },
                |a| {
                    let h = 0.12 + 0.20 * (PI * mix(0.2, 0.9, a)).sin();
                    v(mix(-0.02, -0.76, a), top(mix(0.24, -0.50, a)) + h, 0.0)
                },
                16.0,
                0.35,
                (32, 12),
            );
            f.fin(
                |a| {
                    let x = mix(-0.02, -0.50, a);
                    v(x, -low(x) + 0.02, 0.0)
                },
                |a| v(mix(-0.12, -0.6, a), -mix(0.52, 0.34, a), 0.0),
                |a| v(mix(-0.32, -0.76, a), -mix(0.60, 0.34, a), 0.0),
                12.0,
                0.35,
                (24, 12),
            );
            for s in [-1.0, 1.0] {
                f.fin(
                    |a| v(mix(0.20, 0.10, a), -0.30, s * 0.07),
                    |a| v(mix(0.12, 0.0, a), -0.46, s * 0.10),
                    |a| v(mix(0.0, -0.18, a), -mix(0.66, 0.54, a), s * 0.13),
                    6.0,
                    0.4,
                    (12, 10),
                );
            }
            (side_len, side_spread, side_flex) = (0.30, 0.8, 0.3);
        }
    }
    let side = [-1.0, 1.0].map(|s| {
        let mut m = Mesh::default();
        m.fin(
            |a| v(-0.02, mix(0.07, -0.07, a), 0.0),
            |a| v(-0.12, mix(0.12, -0.14, a), s * side_len * 0.55),
            |a| {
                let t = mix(0.75, -0.85, a);
                let l = side_len * (0.82 + 0.2 * (a * PI).sin());
                v(
                    -0.12 - 0.35 * side_len * a,
                    t.sin() * l * side_spread,
                    s * t.cos() * l,
                )
            },
            13.0,
            side_flex,
            (22, 12),
        );
        m
    });

    let mr = kind.mouth()[2];
    let smile = |p: Vec3| {
        let z = p.z * 1.45;
        v(
            p.x - z * z * 1.1,
            p.y * 0.72 + z * z * 3.4 * (0.075 / mr) - mr * 0.3,
            z,
        )
    };
    let mut mouth = Mesh::default();
    let lip = Vec3::ONE;
    mouth.sheet(
        30,
        14,
        (true, true),
        None,
        |u, w| {
            let ((su, cu), (sv, cv)) = ((u * TAU).sin_cos(), (w * TAU).sin_cos());
            let q = mr + mr * 0.40 * cv;
            smile(v(mr * 0.40 * sv, q * su, q * cu))
        },
        |_, _, _, _| lip,
        None,
        -1.0,
        0.0,
    );
    mouth.sheet(
        16,
        12,
        (true, false),
        None,
        |u, w| {
            let ((sp, cp), (st, ct)) = ((u * TAU).sin_cos(), (w * PI).sin_cos());
            smile(v(cp * st * 0.2, ct, sp * st) * mr)
        },
        |_, _, _, _| v(0.32, 0.06, 0.06),
        None,
        -1.0,
        0.0,
    );
    FishMesh {
        body,
        fins: f,
        side,
        mouth,
    }
}

/// A ball of radius 1: an eye.
pub fn eye() -> Mesh {
    let mut b = Mesh::default();
    b.ball(Vec3::ZERO, Vec3::ONE, (32, 22), Vec3::ONE);
    b
}
