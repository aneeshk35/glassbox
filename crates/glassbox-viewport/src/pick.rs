//! Mouse picking: ray vs. world AABB (broad phase) then ray vs. oriented bounds, with an exact
//! prism test for extruded outlines (so the notch of an L-shaped building is not "solid").

use glam::Vec3;
use glassbox_core::scene::{SceneState, Shape};

use crate::instances::{ObjectGeom, object_geom};

/// Ray/AABB slab test. Returns the entry distance (0 if the origin is inside), or `None`.
pub fn ray_aabb(origin: Vec3, dir: Vec3, lo: Vec3, hi: Vec3) -> Option<f32> {
    if !(origin.is_finite() && dir.is_finite()) {
        return None;
    }
    let mut t0 = 0.0f32;
    let mut t1 = f32::INFINITY;
    for k in 0..3 {
        let o = origin[k];
        let d = dir[k];
        if d.abs() < 1.0e-12 {
            if o < lo[k] || o > hi[k] {
                return None;
            }
            continue;
        }
        let inv = 1.0 / d;
        let mut a = (lo[k] - o) * inv;
        let mut b = (hi[k] - o) * inv;
        if a > b {
            std::mem::swap(&mut a, &mut b);
        }
        t0 = t0.max(a);
        t1 = t1.min(b);
        if t0 > t1 {
            return None;
        }
    }
    if t0.is_finite() { Some(t0) } else { None }
}

/// Even-odd point-in-polygon test in the x/z plane (orientation independent).
pub fn point_in_polygon(p: [f32; 2], poly: &[[f32; 2]]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (poly[i], poly[j]);
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0];
            if p[0] < x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// Exact ray test against a unit-height prism over `poly` (local space). Returns the nearest
/// `t >= 0`.
fn ray_prism(o: Vec3, d: Vec3, poly: &[[f32; 2]]) -> Option<f32> {
    let mut best: Option<f32> = None;
    let mut consider = |t: f32| {
        if t.is_finite() && t >= 0.0 && best.is_none_or(|b| t < b) {
            best = Some(t);
        }
    };
    // Origin inside the prism.
    if (0.0..=1.0).contains(&o.y) && point_in_polygon([o.x, o.z], poly) {
        return Some(0.0);
    }
    // Caps.
    if d.y.abs() > 1.0e-12 {
        for y in [0.0f32, 1.0] {
            let t = (y - o.y) / d.y;
            let p = o + d * t;
            if point_in_polygon([p.x, p.z], poly) {
                consider(t);
            }
        }
    }
    // Walls: 2D ray vs. segment in x/z, then check the height.
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let e = [b[0] - a[0], b[1] - a[1]];
        let denom = d.x * e[1] - d.z * e[0];
        if denom.abs() < 1.0e-12 {
            continue;
        }
        let ax = a[0] - o.x;
        let az = a[1] - o.z;
        let t = (ax * e[1] - az * e[0]) / denom;
        let s = (ax * d.z - az * d.x) / denom;
        if (0.0..=1.0).contains(&s) {
            let y = o.y + d.y * t;
            if (0.0..=1.0).contains(&y) {
                consider(t);
            }
        }
    }
    best
}

/// Narrow-phase test of a ray against one object. Returns distance along the (unit) ray.
pub fn ray_object(origin: Vec3, dir: Vec3, geom: &ObjectGeom, shape: &Shape) -> Option<f32> {
    let inv_rot = geom.rotation.conjugate();
    let inv_scale = Vec3::ONE / geom.scale;
    if !inv_scale.is_finite() {
        return None;
    }
    let lo_ = inv_rot * (origin - geom.position) * inv_scale;
    let ld = inv_rot * dir * inv_scale;
    // Flat planes get a little thickness so they can be hit edge-on.
    let pad = if geom.local_hi.y - geom.local_lo.y < 1.0e-6 {
        Vec3::new(0.0, 1.0e-3 / geom.scale.y.abs().max(1.0e-6), 0.0)
    } else {
        Vec3::ZERO
    };
    let t = ray_aabb(lo_, ld, geom.local_lo - pad, geom.local_hi + pad)?;
    match shape {
        Shape::Extrude { points, .. }
            if matches!(geom.mesh, crate::instances::MeshKey::Extrude(_)) =>
        {
            ray_prism(lo_, ld, points)
        }
        _ => Some(t),
    }
}

/// Broad-phase entry.
#[derive(Clone, Copy, Debug)]
struct Entry {
    lo: [f32; 3],
    hi: [f32; 3],
    object: u32,
}

/// Picking acceleration data for one scene revision: 28 bytes per object.
#[derive(Clone, Debug, Default)]
pub struct PickIndex {
    entries: Vec<Entry>,
}

impl PickIndex {
    /// Builds world AABBs for every object.
    pub fn build(scene: &SceneState) -> Self {
        let entries = scene
            .objects()
            .iter()
            .enumerate()
            .map(|(i, o)| {
                let (lo, hi) = object_geom(o).world_aabb();
                Entry {
                    lo: lo.to_array(),
                    hi: hi.to_array(),
                    object: i as u32,
                }
            })
            .collect();
        Self { entries }
    }

    /// Number of indexed objects.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when no objects are indexed.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Nearest object hit by the ray: (index into `scene.objects()`, distance). `visible` filters
    /// objects (e.g. ones that have not spawned yet).
    pub fn pick(
        &self,
        scene: &SceneState,
        origin: Vec3,
        dir: Vec3,
        mut visible: impl FnMut(usize) -> bool,
    ) -> Option<(usize, f32)> {
        let objects = scene.objects();
        let dir = dir.try_normalize()?;
        let mut best: Option<(usize, f32)> = None;
        for e in &self.entries {
            let Some(t) = ray_aabb(origin, dir, Vec3::from(e.lo), Vec3::from(e.hi)) else {
                continue;
            };
            if best.is_some_and(|(_, b)| t >= b) {
                continue;
            }
            let idx = e.object as usize;
            let Some(obj) = objects.get(idx) else {
                continue;
            };
            if !visible(idx) {
                continue;
            }
            let geom = object_geom(obj);
            if let Some(t) = ray_object(origin, dir, &geom, &obj.shape)
                && best.is_none_or(|(_, b)| t < b)
            {
                best = Some((idx, t));
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::scene::SceneOp;
    use serde_json::json;

    fn scene(v: serde_json::Value) -> SceneState {
        let ops: Vec<SceneOp> = serde_json::from_value(v).unwrap();
        let mut s = SceneState::new();
        s.apply_all(&ops, 0);
        s
    }

    #[test]
    fn slab() {
        let lo = Vec3::ZERO;
        let hi = Vec3::ONE;
        assert_eq!(
            ray_aabb(Vec3::new(0.5, 0.5, -2.0), Vec3::Z, lo, hi),
            Some(2.0)
        );
        assert_eq!(
            ray_aabb(Vec3::new(0.5, 0.5, 0.5), Vec3::Z, lo, hi),
            Some(0.0)
        );
        assert_eq!(ray_aabb(Vec3::new(2.0, 0.5, -2.0), Vec3::Z, lo, hi), None);
        assert_eq!(ray_aabb(Vec3::new(0.5, 0.5, 2.0), Vec3::Z, lo, hi), None);
    }

    #[test]
    fn polygon_inside() {
        let l = [
            [0.0, 0.0],
            [2.0, 0.0],
            [2.0, 1.0],
            [1.0, 1.0],
            [1.0, 2.0],
            [0.0, 2.0],
        ];
        assert!(point_in_polygon([0.5, 0.5], &l));
        assert!(point_in_polygon([0.5, 1.5], &l));
        assert!(!point_in_polygon([1.5, 1.5], &l));
        assert!(!point_in_polygon([3.0, 0.5], &l));
    }

    #[test]
    fn picks_nearest_and_respects_rotation() {
        let s = scene(json!([
            {"op":"add","id":"far","shape":{"kind":"box","size":[1,1,1]},"position":[0,0,-10]},
            {"op":"add","id":"near","shape":{"kind":"box","size":[1,1,1]},"position":[0,0,-5]},
            {"op":"add","id":"rot","shape":{"kind":"box","size":[4,1,0.2]},"position":[10,0,0],"rotation":[0,90,0]}
        ]));
        let idx = PickIndex::build(&s);
        assert_eq!(idx.len(), 3);
        let hit = idx.pick(&s, Vec3::new(0.0, 0.5, 0.0), -Vec3::Z, |_| true);
        assert_eq!(hit.map(|h| s.objects()[h.0].id.as_str()), Some("near"));
        assert!((hit.unwrap().1 - 4.5).abs() < 1e-4);
        // Filtering out "near" yields "far".
        let hit = idx.pick(&s, Vec3::new(0.0, 0.5, 0.0), -Vec3::Z, |i| i != 1);
        assert_eq!(hit.map(|h| h.0), Some(0));
        // The rotated slab is long along z after a 90° yaw: a ray down at (10, z=1.5) hits it,
        // one at (11.5, z=0) does not.
        let down = -Vec3::Y;
        assert_eq!(
            idx.pick(&s, Vec3::new(10.0, 5.0, 1.5), down, |_| true)
                .map(|h| h.0),
            Some(2)
        );
        assert_eq!(
            idx.pick(&s, Vec3::new(11.5, 5.0, 0.0), down, |_| true),
            None
        );
    }

    #[test]
    fn extrude_notch_is_empty() {
        let s = scene(json!([
            {"op":"add","id":"L","shape":{"kind":"extrude","points":[[0,0],[2,0],[2,1],[1,1],[1,2],[0,2]],"height":3}}
        ]));
        let idx = PickIndex::build(&s);
        let down = -Vec3::Y;
        assert!(
            idx.pick(&s, Vec3::new(0.5, 10.0, 0.5), down, |_| true)
                .is_some()
        );
        assert!(
            idx.pick(&s, Vec3::new(1.5, 10.0, 1.5), down, |_| true)
                .is_none()
        );
        // Side hit through a wall.
        let hit = idx.pick(&s, Vec3::new(-5.0, 1.0, 0.5), Vec3::X, |_| true);
        assert!((hit.unwrap().1 - 5.0).abs() < 1e-4);
        // Ray through the notch horizontally at z = 1.5 hits the wall at x = 1.
        let hit = idx.pick(&s, Vec3::new(5.0, 1.0, 1.5), -Vec3::X, |_| true);
        assert!((hit.unwrap().1 - 4.0).abs() < 1e-4);
    }

    #[test]
    fn plane_is_pickable_and_degenerate_rays_are_safe() {
        let s = scene(json!([
            {"op":"add","id":"ground","shape":{"kind":"plane","size":[10,10]}}
        ]));
        let idx = PickIndex::build(&s);
        let hit = idx.pick(&s, Vec3::new(1.0, 5.0, 1.0), -Vec3::Y, |_| true);
        assert!(hit.is_some());
        assert!(idx.pick(&s, Vec3::ZERO, Vec3::ZERO, |_| true).is_none());
        assert!(idx.pick(&s, Vec3::NAN, Vec3::Y, |_| true).is_none());
    }
}
