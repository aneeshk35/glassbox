//! CPU mesh generation for the scene's shape kinds.
//!
//! Every mesh is a *unit* mesh in local space that sits on `y = 0` and extends upward; the
//! per-instance scale turns it into the requested size:
//!
//! | shape      | unit mesh                                   | instance scale                  |
//! |------------|---------------------------------------------|---------------------------------|
//! | `Box`      | cube `x,z ∈ [-0.5, 0.5]`, `y ∈ [0, 1]`        | `size × scale`                  |
//! | `Cylinder` | N-gon prism, radius 0.5, `y ∈ [0, 1]`         | `(2r, h, 2r) × scale`           |
//! | `Plane`    | quad `x,z ∈ [-0.5, 0.5]` at `y = 0`           | `(w, 1, d) × scale`             |
//! | `Extrude`  | outline points as given, `y ∈ [0, 1]`         | `(1, h, 1) × scale`             |
//!
//! Each mesh carries triangle indices for solid drawing and a separate line-list index buffer of
//! "feature edges" used for wireframe objects.

use bytemuck::{Pod, Zeroable};

use crate::triangulate::{clean_polygon, triangulate};

/// One mesh vertex: position and normal, 24 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Vertex {
    /// Local-space position.
    pub position: [f32; 3],
    /// Local-space unit normal.
    pub normal: [f32; 3],
}

/// A CPU mesh: triangle list plus feature-edge line list over the same vertices.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshData {
    /// Vertices.
    pub vertices: Vec<Vertex>,
    /// Triangle list indices.
    pub indices: Vec<u32>,
    /// Line list indices (pairs) for wireframe drawing.
    pub edges: Vec<u32>,
    /// Local-space bounds (min, max).
    pub bounds: ([f32; 3], [f32; 3]),
}

impl MeshData {
    fn push(&mut self, position: [f32; 3], normal: [f32; 3]) -> u32 {
        let i = self.vertices.len() as u32;
        self.vertices.push(Vertex { position, normal });
        i
    }

    fn compute_bounds(&mut self) {
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        for v in &self.vertices {
            for k in 0..3 {
                lo[k] = lo[k].min(v.position[k]);
                hi[k] = hi[k].max(v.position[k]);
            }
        }
        if self.vertices.is_empty() {
            lo = [0.0; 3];
            hi = [0.0; 3];
        }
        self.bounds = (lo, hi);
    }
}

/// Unit cube: `x,z ∈ [-0.5, 0.5]`, `y ∈ [0, 1]`, 24 vertices (flat normals), 12 triangles, 12 edges.
pub fn unit_cube() -> MeshData {
    let mut m = MeshData::default();
    // (normal, four corners counter-clockwise when seen from outside)
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        (
            [1.0, 0.0, 0.0],
            [
                [0.5, 0.0, 0.5],
                [0.5, 0.0, -0.5],
                [0.5, 1.0, -0.5],
                [0.5, 1.0, 0.5],
            ],
        ),
        (
            [-1.0, 0.0, 0.0],
            [
                [-0.5, 0.0, -0.5],
                [-0.5, 0.0, 0.5],
                [-0.5, 1.0, 0.5],
                [-0.5, 1.0, -0.5],
            ],
        ),
        (
            [0.0, 1.0, 0.0],
            [
                [-0.5, 1.0, 0.5],
                [0.5, 1.0, 0.5],
                [0.5, 1.0, -0.5],
                [-0.5, 1.0, -0.5],
            ],
        ),
        (
            [0.0, -1.0, 0.0],
            [
                [-0.5, 0.0, -0.5],
                [0.5, 0.0, -0.5],
                [0.5, 0.0, 0.5],
                [-0.5, 0.0, 0.5],
            ],
        ),
        (
            [0.0, 0.0, 1.0],
            [
                [-0.5, 0.0, 0.5],
                [0.5, 0.0, 0.5],
                [0.5, 1.0, 0.5],
                [-0.5, 1.0, 0.5],
            ],
        ),
        (
            [0.0, 0.0, -1.0],
            [
                [0.5, 0.0, -0.5],
                [-0.5, 0.0, -0.5],
                [-0.5, 1.0, -0.5],
                [0.5, 1.0, -0.5],
            ],
        ),
    ];
    for (n, corners) in faces {
        let base = m.vertices.len() as u32;
        for c in corners {
            m.push(c, n);
        }
        m.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    // Edges: the +y face ring, the -y face ring, and four verticals (use the ±x faces' corners).
    let top = 8; // +y face vertices 8..12
    let bottom = 12; // -y face vertices 12..16
    for k in 0..4u32 {
        m.edges.extend_from_slice(&[top + k, top + (k + 1) % 4]);
        m.edges
            .extend_from_slice(&[bottom + k, bottom + (k + 1) % 4]);
    }
    // Verticals: +x face (0..4): 0-3 and 1-2; -x face (4..8): 4-7 and 5-6.
    m.edges.extend_from_slice(&[0, 3, 1, 2, 4, 7, 5, 6]);
    m.compute_bounds();
    m
}

/// Unit plane: quad `x,z ∈ [-0.5, 0.5]` at `y = 0`, normal +y.
pub fn unit_plane() -> MeshData {
    let mut m = MeshData::default();
    let n = [0.0, 1.0, 0.0];
    let a = m.push([-0.5, 0.0, 0.5], n);
    let b = m.push([0.5, 0.0, 0.5], n);
    let c = m.push([0.5, 0.0, -0.5], n);
    let d = m.push([-0.5, 0.0, -0.5], n);
    m.indices.extend_from_slice(&[a, b, c, a, c, d]);
    m.edges.extend_from_slice(&[a, b, b, c, c, d, d, a]);
    m.compute_bounds();
    m
}

/// Unit cylinder: radius 0.5, `y ∈ [0, 1]`, `segments` sides (clamped to 3..=64), smooth sides.
pub fn unit_cylinder(segments: u32) -> MeshData {
    let n = segments.clamp(3, 64) as usize;
    let mut m = MeshData::default();
    let ring: Vec<[f32; 2]> = (0..n)
        .map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            // Counter-clockwise in (x, z) as defined by `signed_area`.
            [0.5 * a.cos(), 0.5 * a.sin()]
        })
        .collect();
    // Sides (smooth normals): two vertices per ring point.
    let side_base = m.vertices.len() as u32;
    for p in &ring {
        let nrm = [p[0] * 2.0, 0.0, p[1] * 2.0];
        m.push([p[0], 0.0, p[1]], nrm);
        m.push([p[0], 1.0, p[1]], nrm);
    }
    for i in 0..n as u32 {
        let j = (i + 1) % n as u32;
        let (b0, t0, b1, t1) = (
            side_base + 2 * i,
            side_base + 2 * i + 1,
            side_base + 2 * j,
            side_base + 2 * j + 1,
        );
        m.indices.extend_from_slice(&[b0, t1, b1, b0, t0, t1]);
        m.edges.extend_from_slice(&[b0, b1, t0, t1, b0, t0]);
    }
    // Caps (triangle fans around a centre vertex).
    let top_c = m.push([0.0, 1.0, 0.0], [0.0, 1.0, 0.0]);
    let top_base = m.vertices.len() as u32;
    for p in &ring {
        m.push([p[0], 1.0, p[1]], [0.0, 1.0, 0.0]);
    }
    let bot_c = m.push([0.0, 0.0, 0.0], [0.0, -1.0, 0.0]);
    let bot_base = m.vertices.len() as u32;
    for p in &ring {
        m.push([p[0], 0.0, p[1]], [0.0, -1.0, 0.0]);
    }
    for i in 0..n as u32 {
        let j = (i + 1) % n as u32;
        m.indices
            .extend_from_slice(&[top_c, top_base + j, top_base + i]);
        m.indices
            .extend_from_slice(&[bot_c, bot_base + i, bot_base + j]);
    }
    m.compute_bounds();
    m
}

/// Corners sharper than this turn (radians) get split normals and a vertical wireframe edge.
const SMOOTH_ANGLE: f32 = 0.45;

/// Extruded polygon: the outline (any orientation, concave allowed) from `y = 0` to `y = 1`.
///
/// Returns `None` when the outline has fewer than three usable points or zero area.
pub fn extrude(points: &[[f32; 2]]) -> Option<MeshData> {
    let poly = clean_polygon(points)?;
    let pts = &poly.points;
    let n = pts.len();
    let tris = triangulate(pts);
    let mut m = MeshData::default();

    // Caps.
    let top_base = m.vertices.len() as u32;
    for p in pts {
        m.push([p[0], 1.0, p[1]], [0.0, 1.0, 0.0]);
    }
    let bot_base = m.vertices.len() as u32;
    for p in pts {
        m.push([p[0], 0.0, p[1]], [0.0, -1.0, 0.0]);
    }
    for t in &tris {
        // Polygon is CCW in (x, z), which seen from +y (looking down) is clockwise; flip for the
        // top so that it is CCW from outside, keep for the bottom.
        m.indices
            .extend_from_slice(&[top_base + t[0], top_base + t[2], top_base + t[1]]);
        m.indices
            .extend_from_slice(&[bot_base + t[0], bot_base + t[1], bot_base + t[2]]);
    }
    // Ring edges.
    for i in 0..n as u32 {
        let j = (i + 1) % n as u32;
        m.edges.extend_from_slice(&[top_base + i, top_base + j]);
        m.edges.extend_from_slice(&[bot_base + i, bot_base + j]);
    }

    // Side normals per edge: outward for a CCW (x, z) outline is (dz, 0, -dx).
    let edge_normal = |i: usize| -> [f32; 2] {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
        let len = (dx * dx + dz * dz).sqrt().max(f32::MIN_POSITIVE);
        [dz / len, -dx / len]
    };
    let normals: Vec<[f32; 2]> = (0..n).map(edge_normal).collect();
    // A corner is smooth when the adjacent edge normals differ by less than SMOOTH_ANGLE.
    let smooth: Vec<bool> = (0..n)
        .map(|i| {
            let a = normals[(i + n - 1) % n];
            let b = normals[i];
            (a[0] * b[0] + a[1] * b[1]).clamp(-1.0, 1.0).acos() < SMOOTH_ANGLE
        })
        .collect();
    let corner_normal = |corner: usize, edge: usize| -> [f32; 3] {
        if smooth[corner] {
            let a = normals[(corner + n - 1) % n];
            let b = normals[corner];
            let s = [a[0] + b[0], a[1] + b[1]];
            let len = (s[0] * s[0] + s[1] * s[1]).sqrt();
            if len > 1.0e-6 {
                return [s[0] / len, 0.0, s[1] / len];
            }
        }
        [normals[edge][0], 0.0, normals[edge][1]]
    };
    for i in 0..n {
        let j = (i + 1) % n;
        let (a, b) = (pts[i], pts[j]);
        let na = corner_normal(i, i);
        let nb = corner_normal(j, i);
        let a0 = m.push([a[0], 0.0, a[1]], na);
        let a1 = m.push([a[0], 1.0, a[1]], na);
        let b0 = m.push([b[0], 0.0, b[1]], nb);
        let b1 = m.push([b[0], 1.0, b[1]], nb);
        m.indices.extend_from_slice(&[a0, b1, b0, a0, a1, b1]);
        if !smooth[i] {
            m.edges.extend_from_slice(&[a0, a1]);
        }
    }
    m.compute_bounds();
    Some(m)
}

/// Stable 64-bit FNV-1a hash of an extrude outline, used as a mesh cache key (objects with the
/// same outline share one GPU mesh).
pub fn outline_hash(points: &[[f32; 2]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in points {
        for c in p {
            for byte in c.to_bits().to_le_bytes() {
                h ^= u64::from(byte);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        }
    }
    h ^ (points.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_valid(m: &MeshData) {
        assert_eq!(m.indices.len() % 3, 0);
        assert_eq!(m.edges.len() % 2, 0);
        let n = m.vertices.len() as u32;
        assert!(m.indices.iter().all(|&i| i < n));
        assert!(m.edges.iter().all(|&i| i < n));
        for v in &m.vertices {
            let l = (v.normal[0].powi(2) + v.normal[1].powi(2) + v.normal[2].powi(2)).sqrt();
            assert!((l - 1.0).abs() < 1e-4, "normal not unit: {v:?}");
        }
    }

    /// Triangle winding must agree with the stored normals (CCW seen from outside).
    fn check_winding(m: &MeshData) {
        for t in m.indices.chunks(3) {
            let p = |i: u32| glam::Vec3::from(m.vertices[i as usize].position);
            let face = (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0]));
            if face.length() < 1e-9 {
                continue;
            }
            let n = glam::Vec3::from(m.vertices[t[0] as usize].normal);
            assert!(face.dot(n) > 0.0, "triangle {t:?} wound against its normal");
        }
    }

    #[test]
    fn cube() {
        let m = unit_cube();
        check_valid(&m);
        check_winding(&m);
        assert_eq!(m.vertices.len(), 24);
        assert_eq!(m.indices.len(), 36);
        assert_eq!(m.edges.len(), 24);
        assert_eq!(m.bounds, ([-0.5, 0.0, -0.5], [0.5, 1.0, 0.5]));
    }

    #[test]
    fn plane_and_cylinder() {
        let p = unit_plane();
        check_valid(&p);
        check_winding(&p);
        for seg in [1, 3, 24, 64, 1000] {
            let c = unit_cylinder(seg);
            check_valid(&c);
            check_winding(&c);
            let s = seg.clamp(3, 64) as usize;
            assert_eq!(c.indices.len(), s * 6 + s * 6);
            assert!((c.bounds.1[1] - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn extrude_l_shape_both_orientations() {
        let ccw = [
            [0.0, 0.0],
            [2.0, 0.0],
            [2.0, 1.0],
            [1.0, 1.0],
            [1.0, 2.0],
            [0.0, 2.0],
        ];
        let mut cw = ccw;
        cw.reverse();
        for pts in [&ccw[..], &cw[..]] {
            let m = extrude(pts).unwrap();
            check_valid(&m);
            check_winding(&m);
            // 2 caps × 4 triangles + 6 sides × 2 triangles.
            assert_eq!(m.indices.len() / 3, 8 + 12);
            assert_eq!(m.bounds, ([0.0, 0.0, 0.0], [2.0, 1.0, 2.0]));
            // Side normals must point away from the polygon interior: the edge at z = 0 faces -z.
            let side = m
                .vertices
                .iter()
                .find(|v| v.position[2] == 0.0 && v.position[0] == 1.0 && v.normal[1] == 0.0);
            if let Some(v) = side {
                assert!(v.normal[2] < 0.0);
            }
        }
    }

    #[test]
    fn extrude_smooth_circle_has_few_vertical_edges() {
        let pts: Vec<[f32; 2]> = (0..48)
            .map(|i| {
                let a = i as f32 / 48.0 * std::f32::consts::TAU;
                [a.cos(), a.sin()]
            })
            .collect();
        let m = extrude(&pts).unwrap();
        check_valid(&m);
        // Only ring edges (2 × 48 lines) since every corner is smooth.
        assert_eq!(m.edges.len(), 2 * 2 * 48);
    }

    #[test]
    fn extrude_degenerate() {
        assert!(extrude(&[[0.0, 0.0], [1.0, 0.0]]).is_none());
        assert!(extrude(&[[0.0, 0.0], [1.0, 0.0], [2.0, 0.0]]).is_none());
    }

    #[test]
    fn hash_differs() {
        let a = outline_hash(&[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]);
        let b = outline_hash(&[[0.0, 0.0], [1.0, 0.0], [0.0, 2.0]]);
        assert_ne!(a, b);
        assert_eq!(a, outline_hash(&[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]));
    }
}
