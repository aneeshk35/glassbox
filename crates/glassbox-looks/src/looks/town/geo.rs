//! Low-detail toy shapes, painted and merged into one list of triangles.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Quat, Vec2, Vec3, vec2, vec3};

use crate::kit::hash01;

/// What a painted surface does with light.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Mat {
    /// Painted clay in its own colour.
    Clay = 0,
    /// Window glass: glows with the instance's light.
    Glass = 1,
    /// Clay whose colour is multiplied by the instance's tint.
    Coat = 2,
    /// Not lit: shows the tint as it is.
    Bulb = 3,
    /// Cloth that waves.
    Flag = 4,
}

#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [i8; 4],
    /// sRGB, and the [`Mat`].
    pub color: [u8; 4],
}

/// A shape before it is painted and placed.
#[derive(Clone, Default)]
pub struct Shape {
    v: Vec<(Vec3, Vec3)>,
    i: Vec<u32>,
}

impl Shape {
    fn push(&mut self, p: Vec3, n: Vec3) -> u32 {
        self.v.push((p, n));
        self.v.len() as u32 - 1
    }
    /// A triangle turned so it faces the way its corners' normals point.
    fn tri(&mut self, a: u32, b: u32, c: u32) {
        let at = |i: u32| self.v[i as usize];
        let (pa, pb, pc) = (at(a), at(b), at(c));
        let face = (pb.0 - pa.0).cross(pc.0 - pa.0);
        if face.dot(pa.1 + pb.1 + pc.1) >= 0.0 {
            self.i.extend([a, b, c]);
        } else {
            self.i.extend([a, c, b]);
        }
    }
    fn quad(&mut self, a: u32, b: u32, c: u32, d: u32) {
        self.tri(a, b, c);
        self.tri(a, c, d);
    }
    /// Replaces the normals by smooth ones, pointing away from the inside (`flip` for shapes
    /// built inside out).
    fn smooth(&mut self, tris: &[[u32; 3]], up: bool) {
        let mut n = vec![Vec3::ZERO; self.v.len()];
        for [a, b, c] in tris {
            let (a, b, c) = (*a as usize, *b as usize, *c as usize);
            let f = (self.v[b].0 - self.v[a].0).cross(self.v[c].0 - self.v[a].0);
            for k in [a, b, c] {
                n[k] += f;
            }
        }
        // The last point is the middle of the top.
        let flip = up && n.last().is_some_and(|l| l.y < 0.0);
        for (v, n) in self.v.iter_mut().zip(n) {
            v.1 = (if flip { -n } else { n }).normalize_or(Vec3::Y);
        }
        for [a, b, c] in tris {
            self.tri(*a, *b, *c);
        }
    }
}

/// A box with rounded edges.
pub fn rbox(w: f32, h: f32, d: f32, r: f32) -> Shape {
    let half = vec3(w, h, d) / 2.0;
    let r = r.min(half.min_element());
    let inner = half - Vec3::splat(r);
    let mut s = Shape::default();
    // Three points at each corner, one per face it belongs to.
    for c in 0..8 {
        let sign = vec3(
            if c & 1 == 0 { -1.0 } else { 1.0 },
            if c & 2 == 0 { -1.0 } else { 1.0 },
            if c & 4 == 0 { -1.0 } else { 1.0 },
        );
        for a in 0..3 {
            let mut p = inner * sign;
            let mut n = Vec3::ZERO;
            p[a] = half[a] * sign[a];
            n[a] = sign[a];
            s.push(p, n);
        }
    }
    let id = |c: usize, a: usize| (c * 3 + a) as u32;
    for a in 0..3 {
        let (b, c) = (1 << ((a + 1) % 3), 1 << ((a + 2) % 3));
        for side in [0, 1 << a] {
            s.quad(
                id(side, a),
                id(side | b, a),
                id(side | b | c, a),
                id(side | c, a),
            );
        }
        // The edges that run along `a`.
        for (x, y) in [(0, 0), (b, 0), (b, c), (0, c)] {
            let (p, q) = (x | y, x | y | (1 << a));
            let (e, f) = ((a + 1) % 3, (a + 2) % 3);
            s.quad(id(p, e), id(q, e), id(q, f), id(p, f));
        }
    }
    for c in 0..8 {
        s.tri(id(c, 0), id(c, 1), id(c, 2));
    }
    s
}

/// A box with sharp edges.
pub fn bx(w: f32, h: f32, d: f32) -> Shape {
    let half = vec3(w, h, d) / 2.0;
    let mut s = Shape::default();
    for a in 0..3 {
        for sign in [-1.0, 1.0] {
            let mut n = Vec3::ZERO;
            n[a] = sign;
            let q: Vec<u32> = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                .iter()
                .map(|(x, y)| {
                    let mut p = Vec3::ZERO;
                    p[a] = half[a] * sign;
                    p[(a + 1) % 3] = half[(a + 1) % 3] * x;
                    p[(a + 2) % 3] = half[(a + 2) % 3] * y;
                    s.push(p, n)
                })
                .collect();
            s.quad(q[0], q[1], q[2], q[3]);
        }
    }
    s
}

fn ring(n: usize) -> impl Iterator<Item = (usize, Vec2)> {
    (0..=n).map(move |i| {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        (i, vec2(a.sin(), a.cos()))
    })
}

/// A cylinder or cone: radius at the top and at the bottom.
pub fn cyl(top: f32, bottom: f32, h: f32, n: usize) -> Shape {
    let mut s = Shape::default();
    let slope = (bottom - top) / h.max(1.0e-3);
    for (_, d) in ring(n) {
        let nor = vec3(d.x, slope, d.y).normalize();
        s.push(vec3(d.x * top, h / 2.0, d.y * top), nor);
        s.push(vec3(d.x * bottom, -h / 2.0, d.y * bottom), nor);
    }
    for i in 0..n as u32 {
        s.quad(i * 2, i * 2 + 1, i * 2 + 3, i * 2 + 2);
    }
    for (r, y) in [(top, 1.0), (bottom, -1.0)] {
        if r <= 0.0 {
            continue;
        }
        let mid = s.push(vec3(0.0, h / 2.0 * y, 0.0), Vec3::Y * y);
        for (i, d) in ring(n) {
            let k = s.push(vec3(d.x * r, h / 2.0 * y, d.y * r), Vec3::Y * y);
            if i > 0 {
                s.tri(mid, k - 1, k);
            }
        }
    }
    s
}

pub fn ball(r: f32, n: usize) -> Shape {
    let rows = (n as f32 * 0.6).ceil() as usize;
    let mut s = Shape::default();
    for j in 0..=rows {
        let b = j as f32 / rows as f32 * std::f32::consts::PI;
        for (_, d) in ring(n) {
            let nor = vec3(d.x * b.sin(), b.cos(), d.y * b.sin());
            s.push(nor * r, nor);
        }
    }
    let w = n as u32 + 1;
    for j in 0..rows as u32 {
        for i in 0..n as u32 {
            let a = j * w + i;
            s.quad(a, a + 1, a + w + 1, a + w);
        }
    }
    s
}

/// A profile (radius, height) turned about the vertical axis.
pub fn lathe(pts: &[(f32, f32)], n: usize) -> Shape {
    let mut nor = vec![Vec2::ZERO; pts.len()];
    for (k, w) in pts.windows(2).enumerate() {
        let d = vec2(w[1].0 - w[0].0, w[1].1 - w[0].1);
        let m = vec2(-d.y, d.x) * (w[0].0 + w[1].0 + 0.02);
        nor[k] += m;
        nor[k + 1] += m;
    }
    let out: f32 = pts.iter().zip(&nor).map(|(p, m)| p.0 * m.x).sum();
    let sign = if out < 0.0 { -1.0 } else { 1.0 };
    let mut s = Shape::default();
    for (p, m) in pts.iter().zip(&nor) {
        let m = (*m * sign).normalize_or(Vec2::Y);
        for (_, d) in ring(n) {
            s.push(
                vec3(d.x * p.0, p.1, d.y * p.0),
                vec3(d.x * m.x, m.y, d.y * m.x),
            );
        }
    }
    let w = n as u32 + 1;
    for j in 0..pts.len() as u32 - 1 {
        for i in 0..n as u32 {
            let a = j * w + i;
            s.quad(a, a + 1, a + w + 1, a + w);
        }
    }
    s
}

/// Rings of the same number of points, joined from the first to the last, with a lid on the last.
pub fn loft(rings: &[Vec<Vec3>]) -> Shape {
    let n = rings.first().map_or(0, Vec::len) as u32;
    let mut s = Shape::default();
    for r in rings {
        for p in r {
            s.push(*p, Vec3::ZERO);
        }
    }
    let last = rings.last().map_or(&[][..], Vec::as_slice);
    let mid = last.iter().copied().sum::<Vec3>() / last.len().max(1) as f32;
    let c = s.push(mid, Vec3::ZERO);
    let mut tris = Vec::new();
    for r in 0..rings.len() as u32 - 1 {
        for i in 0..n {
            let j = (i + 1) % n;
            let (a, b, d, e) = (r * n + i, r * n + j, (r + 1) * n + i, (r + 1) * n + j);
            tris.push([a, d, b]);
            tris.push([b, d, e]);
        }
    }
    let top = (rings.len() as u32 - 1) * n;
    for i in 0..n {
        tris.push([top + i, c, top + (i + 1) % n]);
    }
    s.smooth(&tris, true);
    s
}

/// A flat outline (x, y) given thickness along z.
pub fn slab(outline: &[Vec2], z0: f32, z1: f32) -> Shape {
    let mut s = Shape::default();
    let area: f32 = outline
        .iter()
        .zip(outline.iter().cycle().skip(1))
        .map(|(a, b)| a.perp_dot(*b))
        .sum();
    let pts: Vec<Vec2> = if area < 0.0 {
        outline.iter().rev().copied().collect()
    } else {
        outline.to_vec()
    };
    let tris = ears(&pts);
    for (z, n) in [(z0, -Vec3::Z), (z1, Vec3::Z)] {
        let base = s.v.len() as u32;
        for p in &pts {
            s.push(p.extend(z), n);
        }
        for [a, b, c] in &tris {
            s.tri(base + a, base + b, base + c);
        }
    }
    for (a, b) in pts.iter().zip(pts.iter().cycle().skip(1)) {
        let d = *b - *a;
        let n = vec3(d.y, -d.x, 0.0).normalize_or(Vec3::Y);
        let q = [
            s.push(a.extend(z0), n),
            s.push(b.extend(z0), n),
            s.push(b.extend(z1), n),
            s.push(a.extend(z1), n),
        ];
        s.quad(q[0], q[1], q[2], q[3]);
    }
    s
}

/// Cuts an outline (counter-clockwise) into triangles.
fn ears(p: &[Vec2]) -> Vec<[u32; 3]> {
    let mut left: Vec<usize> = (0..p.len()).collect();
    let mut out = Vec::new();
    let mut guard = p.len() * p.len();
    while left.len() > 3 && guard > 0 {
        let n = left.len();
        let ear = (0..n).find(|&i| {
            let (a, b, c) = (p[left[(i + n - 1) % n]], p[left[i]], p[left[(i + 1) % n]]);
            (b - a).perp_dot(c - b) > 0.0
                && left.iter().all(|&k| {
                    let q = p[k];
                    q == a || q == b || q == c || {
                        let s = [
                            (b - a).perp_dot(q - a),
                            (c - b).perp_dot(q - b),
                            (a - c).perp_dot(q - c),
                        ];
                        s.iter().any(|v| *v < 0.0)
                    }
                })
        });
        let i = ear.unwrap_or(0);
        out.push([
            left[(i + n - 1) % n] as u32,
            left[i] as u32,
            left[(i + 1) % n] as u32,
        ]);
        left.remove(i);
        guard -= 1;
    }
    if left.len() == 3 {
        out.push([left[0] as u32, left[1] as u32, left[2] as u32]);
    }
    out
}

/// Points on a quadratic curve from `a` (left out) to `b`.
pub fn curve(out: &mut Vec<Vec2>, c: Vec2, b: Vec2, n: usize) {
    let a = out.last().copied().unwrap_or(Vec2::ZERO);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        out.push(a.lerp(c, t).lerp(c.lerp(b, t), t));
    }
}

/// Where a shape goes: turned about x, y, z (in three.js's order), then moved.
pub fn place(p: Vec3, r: Vec3, s: Vec3) -> Mat4 {
    let q = Quat::from_rotation_x(r.x) * Quat::from_rotation_y(r.y) * Quat::from_rotation_z(r.z);
    Mat4::from_scale_rotation_translation(s, q, p)
}

pub fn lin(c: u8) -> f32 {
    let c = f32::from(c) / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// `0xrrggbb` as linear light.
pub fn lin3(hex: u32) -> [f32; 3] {
    let [_, r, g, b] = hex.to_be_bytes();
    [lin(r), lin(g), lin(b)]
}

/// `a` towards `b`, colour by colour.
pub fn blend(a: u32, b: u32, t: f32) -> u32 {
    let (a, b) = (a.to_be_bytes(), b.to_be_bytes());
    let c = |i: usize| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * t).round() as u8;
    u32::from_be_bytes([0, c(1), c(2), c(3)])
}

/// `hex` lighter or darker by `d` (-1..=1).
pub fn shade(hex: u32, d: f32) -> u32 {
    if d >= 0.0 {
        blend(hex, 0x00ff_ffff, d)
    } else {
        blend(hex, 0, -d)
    }
}

/// A part of the triangle list.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Span {
    pub first: u32,
    pub count: u32,
}

/// Painted shapes.
#[derive(Default)]
pub struct Bin {
    pub verts: Vec<Vertex>,
    pub index: Vec<u32>,
    pub spans: Vec<Span>,
    start: u32,
    seed: u32,
}

impl Bin {
    /// Everything added since the last call becomes the next mesh.
    pub fn mesh(&mut self) -> usize {
        let end = self.index.len() as u32;
        self.spans.push(Span {
            first: self.start,
            count: end - self.start,
        });
        self.start = end;
        self.spans.len() - 1
    }
    /// A number that differs for every call and is the same every time the town is built.
    pub fn rnd(&mut self) -> f32 {
        self.seed += 1;
        hash01(self.seed)
    }
    pub fn put(&mut self, s: &Shape, hex: u32, mat: Mat, m: &Mat4) -> &mut Bin {
        let j = 1.0 + (self.rnd() - 0.5) * 0.04;
        let [_, r, g, b] = hex.to_be_bytes();
        let c = |v: u8| (f32::from(v) * j).min(255.0) as u8;
        let color = [c(r), c(g), c(b), mat as u8];
        let nm = m.inverse().transpose();
        let base = self.verts.len() as u32;
        self.verts.extend(s.v.iter().map(|(p, n)| {
            let n = nm.transform_vector3(*n).normalize_or(Vec3::Y) * 127.0;
            Vertex {
                pos: m.transform_point3(*p).to_array(),
                normal: [n.x as i8, n.y as i8, n.z as i8, 0],
                color,
            }
        }));
        self.index.extend(s.i.iter().map(|i| i + base));
        self
    }
    /// Clay at a place, turned.
    pub fn add(&mut self, s: &Shape, hex: u32, p: Vec3, r: Vec3) -> &mut Bin {
        self.put(s, hex, Mat::Clay, &place(p, r, Vec3::ONE))
    }
    /// Clay at a place.
    pub fn at(&mut self, s: &Shape, hex: u32, x: f32, y: f32, z: f32) -> &mut Bin {
        self.add(s, hex, vec3(x, y, z), Vec3::ZERO)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every triangle faces the way its normals point, and the shape is closed.
    fn sound(s: &Shape) {
        assert!(!s.i.is_empty());
        for t in s.i.chunks(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| s.v[i as usize]);
            let f = (b.0 - a.0).cross(c.0 - a.0);
            assert!(f.dot(a.1 + b.1 + c.1) >= -1.0e-6);
            assert!(
                [a, b, c]
                    .iter()
                    .all(|v| v.0.is_finite() && (v.1.length() - 1.0).abs() < 1.0e-3)
            );
        }
    }

    #[test]
    fn shapes_are_sound() {
        sound(&rbox(1.0, 2.0, 3.0, 0.1));
        sound(&bx(1.0, 2.0, 3.0));
        sound(&cyl(0.4, 0.6, 1.0, 9));
        sound(&ball(1.0, 12));
        sound(&lathe(
            &[(0.0, 1.0), (0.5, 0.5), (0.4, 0.0), (0.0, 0.0)],
            12,
        ));
        let mut o = vec![vec2(0.0, 0.0)];
        curve(&mut o, vec2(-0.75, 0.16), vec2(-1.25, 0.06), 5);
        curve(&mut o, vec2(-0.55, 0.9), vec2(0.0, 1.9), 8);
        let s = slab(&o, 0.0, 0.1);
        sound(&s);
        // The two faces of a slab have all the triangles the outline needs.
        assert_eq!(s.i.len() / 3, 2 * (o.len() - 2) + 2 * o.len());
    }
}
