//! Scene objects → GPU instance records, draw batches and pick geometry (all CPU, testable).

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use glam::{Quat, Vec3};
use glassbox_core::scene::{SceneObject, SceneState, Shape};

use crate::anim::SPAWN_DURATION_MS;
use crate::mesh::outline_hash;

/// Instance flag: object is selected (orange tint).
pub const FLAG_SELECTED: u32 = 1;
/// Instance flag: spawn animation grows x/z instead of y (flat planes).
pub const FLAG_SPAWN_XZ: u32 = 2;
/// Instance flag: drawn as wireframe.
pub const FLAG_WIRE: u32 = 4;

/// Spawn offsets are clamped to ± this many seconds around the upload base time.
const SPAWN_OFFSET_LIMIT_S: f32 = 1.0e5;
/// Spawn times further than this in the future mean the caller's clock and the scene's clock
/// disagree (the scene only staggers spawns by up to 2 s); such objects are shown settled rather
/// than staying invisible and keeping the animation (and repaints) running.
pub const FUTURE_SPAWN_LIMIT_MS: u64 = 10_000;

/// Which unit mesh an object uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MeshKey {
    /// [`crate::mesh::unit_cube`].
    Cube,
    /// [`crate::mesh::unit_plane`].
    Plane,
    /// [`crate::mesh::unit_cylinder`] with this many segments.
    Cylinder(u32),
    /// [`crate::mesh::extrude`] of an outline with this [`outline_hash`].
    Extrude(u64),
}

/// Per-instance GPU record, 56 bytes. Layout must match `InstanceIn` in `scene.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct InstanceRaw {
    /// World position (xyz) and spawn start in seconds relative to the upload base (w).
    pub pos_spawn: [f32; 4],
    /// Total local scale (xyz) and emissive strength (w).
    pub scale_emissive: [f32; 4],
    /// Rotation quaternion (x, y, z, w).
    pub rotation: [f32; 4],
    /// sRGB colour with opacity, 8 bits per channel.
    pub color: [u8; 4],
    /// `FLAG_*` bits.
    pub flags: u32,
}

/// Resolved placement of one object's unit mesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectGeom {
    /// Unit mesh.
    pub mesh: MeshKey,
    /// World position of the mesh origin.
    pub position: Vec3,
    /// Rotation.
    pub rotation: Quat,
    /// Total local scale (shape size × object scale).
    pub scale: Vec3,
    /// Bounds of the unit mesh in its own space.
    pub local_lo: Vec3,
    /// Bounds of the unit mesh in its own space.
    pub local_hi: Vec3,
}

impl ObjectGeom {
    /// Transforms a point from unit-mesh space to world space.
    pub fn to_world(&self, p: Vec3) -> Vec3 {
        self.position + self.rotation * (p * self.scale)
    }

    /// World-space axis-aligned bounds of the transformed unit-mesh bounds.
    pub fn world_aabb(&self) -> (Vec3, Vec3) {
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for i in 0..8 {
            let c = Vec3::new(
                if i & 1 == 0 {
                    self.local_lo.x
                } else {
                    self.local_hi.x
                },
                if i & 2 == 0 {
                    self.local_lo.y
                } else {
                    self.local_hi.y
                },
                if i & 4 == 0 {
                    self.local_lo.z
                } else {
                    self.local_hi.z
                },
            );
            let w = self.to_world(c);
            lo = lo.min(w);
            hi = hi.max(w);
        }
        (lo, hi)
    }

    /// World-space centre of the bounds.
    pub fn world_center(&self) -> Vec3 {
        self.to_world((self.local_lo + self.local_hi) * 0.5)
    }
}

/// Euler degrees applied Y, then X, then Z (as documented by the scene schema).
pub fn rotation_from_euler_deg(deg: [f32; 3]) -> Quat {
    let r = deg.map(|d| if d.is_finite() { d.to_radians() } else { 0.0 });
    let q = Quat::from_rotation_z(r[2]) * Quat::from_rotation_x(r[0]) * Quat::from_rotation_y(r[1]);
    q.normalize()
}

fn finite3(v: [f32; 3], d: f32) -> Vec3 {
    Vec3::from(v.map(|c| if c.is_finite() { c } else { d }))
}

/// Geometry for an object using its natural mesh.
pub fn object_geom(obj: &SceneObject) -> ObjectGeom {
    let position = finite3(obj.transform.position, 0.0);
    let rotation = rotation_from_euler_deg(obj.transform.rotation_deg);
    let s = finite3(obj.transform.scale, 1.0);
    let cube_lo = Vec3::new(-0.5, 0.0, -0.5);
    let cube_hi = Vec3::new(0.5, 1.0, 0.5);
    let (mesh, size, lo, hi) = match &obj.shape {
        Shape::Box { size } => (MeshKey::Cube, finite3(*size, 1.0), cube_lo, cube_hi),
        Shape::Cylinder {
            radius,
            height,
            segments,
        } => (
            MeshKey::Cylinder(segments.unwrap_or(24).clamp(3, 64)),
            Vec3::new(2.0 * radius, *height, 2.0 * radius),
            cube_lo,
            cube_hi,
        ),
        Shape::Plane { size } => (
            MeshKey::Plane,
            Vec3::new(size[0], 1.0, size[1]),
            Vec3::new(-0.5, 0.0, -0.5),
            Vec3::new(0.5, 0.0, 0.5),
        ),
        Shape::Extrude { points, height } => {
            let (flo, fhi) = footprint(points);
            (
                MeshKey::Extrude(outline_hash(points)),
                Vec3::new(1.0, *height, 1.0),
                Vec3::new(flo[0], 0.0, flo[1]),
                Vec3::new(fhi[0], 1.0, fhi[1]),
            )
        }
    };
    let size = Vec3::from(size.to_array().map(|c| if c.is_finite() { c } else { 1.0 }));
    ObjectGeom {
        mesh,
        position,
        rotation,
        scale: size * s,
        local_lo: lo,
        local_hi: hi,
    }
}

/// Replacement geometry when an object's own mesh is unavailable (degenerate extrude outline or
/// mesh budget exhausted): a box filling its local bounds.
pub fn fallback_box_geom(geom: &ObjectGeom) -> ObjectGeom {
    let lo = geom.local_lo;
    let hi = geom.local_hi;
    let center = Vec3::new((lo.x + hi.x) * 0.5, lo.y, (lo.z + hi.z) * 0.5);
    let ext = (hi - lo).max(Vec3::splat(1.0e-3));
    ObjectGeom {
        mesh: MeshKey::Cube,
        position: geom.position + geom.rotation * (center * geom.scale),
        rotation: geom.rotation,
        scale: ext * geom.scale,
        local_lo: Vec3::new(-0.5, 0.0, -0.5),
        local_hi: Vec3::new(0.5, 1.0, 0.5),
    }
}

fn footprint(points: &[[f32; 2]]) -> ([f32; 2], [f32; 2]) {
    let mut lo = [f32::MAX; 2];
    let mut hi = [f32::MIN; 2];
    for p in points {
        if p[0].is_finite() && p[1].is_finite() {
            lo = [lo[0].min(p[0]), lo[1].min(p[1])];
            hi = [hi[0].max(p[0]), hi[1].max(p[1])];
        }
    }
    if lo[0] > hi[0] {
        return ([-0.5, -0.5], [0.5, 0.5]);
    }
    (lo, hi)
}

fn to_u8(c: f32) -> u8 {
    if c.is_finite() {
        (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
    } else {
        0
    }
}

/// A contiguous run of instances drawn with one mesh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Batch {
    /// Mesh to draw.
    pub mesh: MeshKey,
    /// First instance in [`InstanceSet::instances`].
    pub start: u32,
    /// Number of instances.
    pub count: u32,
}

/// Everything the renderer uploads when the scene changes.
#[derive(Clone, Debug, Default)]
pub struct InstanceSet {
    /// All instance records: opaque, transparent, wire, then selected copies (for the mask).
    pub instances: Vec<InstanceRaw>,
    /// Opaque solid batches.
    pub opaque: Vec<Batch>,
    /// Translucent solid batches (sorted back-to-front within each batch at build time).
    pub transparent: Vec<Batch>,
    /// Wireframe batches.
    pub wire: Vec<Batch>,
    /// Selected objects (duplicates) for the outline mask.
    pub selected: Vec<Batch>,
    /// Wall-clock ms that spawn offsets are relative to.
    pub base_ms: u64,
    /// Latest `spawn_ms + duration` of any object; animation runs until then.
    pub animation_end_ms: u64,
    /// Indices into `scene.objects()` of emissive objects (capped), for glow sprites.
    pub emissive: Vec<u32>,
}

/// Most emissive objects that get a glow sprite.
pub const MAX_GLOW_SPRITES: usize = 2048;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Pass {
    Opaque,
    Transparent,
    Wire,
}

/// Builds the instance set for `scene`.
///
/// * `now_ms` becomes the base time for spawn offsets.
/// * `eye` (if given) orders translucent instances back-to-front within each mesh batch.
/// * `mesh_ok` is asked once per distinct non-builtin mesh key whether that mesh is available
///   (the renderer builds and caches it there); objects whose mesh is not available are drawn
///   with [`fallback_box_geom`].
pub fn build_instances(
    scene: &SceneState,
    now_ms: u64,
    eye: Option<Vec3>,
    mut mesh_ok: impl FnMut(MeshKey, &SceneObject) -> bool,
) -> InstanceSet {
    let objects = scene.objects();
    let mut set = InstanceSet {
        base_ms: now_ms,
        ..InstanceSet::default()
    };
    let mut availability: HashMap<MeshKey, bool> = HashMap::new();
    let mut groups: HashMap<(Pass, MeshKey), Vec<(f32, InstanceRaw)>> = HashMap::new();
    let mut selected: HashMap<MeshKey, Vec<InstanceRaw>> = HashMap::new();
    for (idx, obj) in objects.iter().enumerate() {
        let mut geom = object_geom(obj);
        if matches!(geom.mesh, MeshKey::Extrude(_)) {
            let ok = *availability
                .entry(geom.mesh)
                .or_insert_with(|| mesh_ok(geom.mesh, obj));
            if !ok {
                geom = fallback_box_geom(&geom);
            }
        }
        let m = &obj.material;
        let is_selected = scene.is_selected(&obj.id);
        let mut flags = 0;
        if is_selected {
            flags |= FLAG_SELECTED;
        }
        if matches!(geom.mesh, MeshKey::Plane) {
            flags |= FLAG_SPAWN_XZ;
        }
        if m.wireframe {
            flags |= FLAG_WIRE;
        }
        let spawn_s = if obj.spawn_ms > now_ms.saturating_add(FUTURE_SPAWN_LIMIT_MS) {
            -SPAWN_OFFSET_LIMIT_S
        } else {
            set.animation_end_ms = set
                .animation_end_ms
                .max(obj.spawn_ms.saturating_add(SPAWN_DURATION_MS));
            let s = (obj.spawn_ms as f64 - now_ms as f64) / 1000.0;
            (s as f32).clamp(-SPAWN_OFFSET_LIMIT_S, SPAWN_OFFSET_LIMIT_S)
        };
        let emissive = if m.emissive.is_finite() {
            m.emissive.clamp(0.0, 4.0)
        } else {
            0.0
        };
        let q = geom.rotation;
        let raw = InstanceRaw {
            pos_spawn: [geom.position.x, geom.position.y, geom.position.z, spawn_s],
            scale_emissive: [geom.scale.x, geom.scale.y, geom.scale.z, emissive],
            rotation: [q.x, q.y, q.z, q.w],
            color: m.color.map(to_u8),
            flags,
        };
        let pass = if m.wireframe {
            Pass::Wire
        } else if m.color[3] < 0.999 {
            Pass::Transparent
        } else {
            Pass::Opaque
        };
        let depth = match (pass, eye) {
            (Pass::Transparent, Some(e)) => -geom.world_center().distance_squared(e),
            _ => 0.0,
        };
        groups
            .entry((pass, geom.mesh))
            .or_default()
            .push((depth, raw));
        if is_selected {
            selected.entry(geom.mesh).or_default().push(raw);
        }
        if emissive > 0.0 && set.emissive.len() < MAX_GLOW_SPRITES {
            set.emissive.push(idx as u32);
        }
    }
    let mut keys: Vec<(Pass, MeshKey)> = groups.keys().copied().collect();
    keys.sort();
    let total: usize = groups.values().map(Vec::len).sum::<usize>()
        + selected.values().map(Vec::len).sum::<usize>();
    set.instances.reserve_exact(total);
    for key in keys {
        let Some(mut list) = groups.remove(&key) else {
            continue;
        };
        if key.0 == Pass::Transparent {
            // Farthest first (depth is negative squared distance).
            list.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        let batch = Batch {
            mesh: key.1,
            start: set.instances.len() as u32,
            count: list.len() as u32,
        };
        set.instances.extend(list.into_iter().map(|(_, r)| r));
        match key.0 {
            Pass::Opaque => set.opaque.push(batch),
            Pass::Transparent => set.transparent.push(batch),
            Pass::Wire => set.wire.push(batch),
        }
    }
    let mut sel_keys: Vec<MeshKey> = selected.keys().copied().collect();
    sel_keys.sort();
    for key in sel_keys {
        let Some(list) = selected.remove(&key) else {
            continue;
        };
        set.selected.push(Batch {
            mesh: key,
            start: set.instances.len() as u32,
            count: list.len() as u32,
        });
        set.instances.extend(list);
    }
    set
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::scene::SceneOp;
    use serde_json::json;

    fn scene(v: serde_json::Value) -> SceneState {
        let ops: Vec<SceneOp> = serde_json::from_value(v).unwrap();
        let mut s = SceneState::new();
        let sum = s.apply_all(&ops, 10_000);
        assert!(sum.errors.is_empty(), "{:?}", sum.errors);
        s
    }

    #[test]
    fn instance_record_is_56_bytes() {
        assert_eq!(std::mem::size_of::<InstanceRaw>(), 56);
    }

    #[test]
    fn euler_order_y_then_x_then_z() {
        // 90° about Y then 90° about X: +Z → (Y) +X → (X) +X.
        let q = rotation_from_euler_deg([90.0, 90.0, 0.0]);
        let v = q * Vec3::Z;
        assert!((v - Vec3::X).length() < 1e-5, "{v:?}");
        // 90° about X then 90° about Z: +Y → (X) +Z → (Z) +Z.
        let q = rotation_from_euler_deg([90.0, 0.0, 90.0]);
        let v = q * Vec3::Y;
        assert!((v - Vec3::Z).length() < 1e-5, "{v:?}");
    }

    #[test]
    fn geometry_per_shape() {
        let s = scene(json!([
            {"op":"add","id":"b","shape":{"kind":"box","size":[2,3,4]},"position":[1,0,1],"scale":[1,2,1]},
            {"op":"add","id":"c","shape":{"kind":"cylinder","radius":1.5,"height":2}},
            {"op":"add","id":"p","shape":{"kind":"plane","size":[10,6]}},
            {"op":"add","id":"e","shape":{"kind":"extrude","points":[[0,0],[4,0],[4,2],[0,2]],"height":5}}
        ]));
        let b = object_geom(s.get("b").unwrap());
        assert_eq!(b.mesh, MeshKey::Cube);
        assert_eq!(b.scale, Vec3::new(2.0, 6.0, 4.0));
        let (lo, hi) = b.world_aabb();
        assert!((lo - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-5);
        assert!((hi - Vec3::new(2.0, 6.0, 3.0)).length() < 1e-5);
        let c = object_geom(s.get("c").unwrap());
        assert_eq!(c.mesh, MeshKey::Cylinder(24));
        assert_eq!(c.scale, Vec3::new(3.0, 2.0, 3.0));
        let p = object_geom(s.get("p").unwrap());
        assert_eq!(p.mesh, MeshKey::Plane);
        let e = object_geom(s.get("e").unwrap());
        assert!(matches!(e.mesh, MeshKey::Extrude(_)));
        let (lo, hi) = e.world_aabb();
        assert_eq!(lo, Vec3::new(0.0, 0.0, 0.0));
        assert_eq!(hi, Vec3::new(4.0, 5.0, 2.0));
        let f = fallback_box_geom(&e);
        let (flo, fhi) = f.world_aabb();
        assert!((flo - lo).length() < 1e-5 && (fhi - hi).length() < 1e-5);
    }

    #[test]
    fn batches_cover_everything_once() {
        let s = scene(json!([
            {"op":"array","id":"city","shape":{"kind":"box","size":[1,1,1]},"count":[10,1,10],"spacing":[2,0,2],"heights":[1,2,3]},
            {"op":"add","id":"glass","shape":{"kind":"box","size":[1,1,1]},"opacity":0.4},
            {"op":"add","id":"glass2","shape":{"kind":"box","size":[1,1,1]},"position":[5,0,5],"opacity":0.4},
            {"op":"add","id":"w","shape":{"kind":"cylinder","radius":1,"height":1},"wireframe":true},
            {"op":"add","id":"e","shape":{"kind":"extrude","points":[[0,0],[1,0],[0,1]],"height":1},"emissive":2},
            {"op":"select","ids":["city/3","e"]}
        ]));
        let set = build_instances(&s, 10_000, Some(Vec3::new(0.0, 10.0, 0.0)), |_, _| true);
        let count = |b: &[Batch]| b.iter().map(|b| b.count).sum::<u32>();
        assert_eq!(count(&set.opaque), 101);
        assert_eq!(count(&set.transparent), 2);
        assert_eq!(count(&set.wire), 1);
        assert_eq!(count(&set.selected), 2);
        assert_eq!(set.instances.len(), 106);
        assert_eq!(set.emissive.len(), 1);
        // Batches are contiguous and in range.
        let mut next = 0;
        for b in set
            .opaque
            .iter()
            .chain(&set.transparent)
            .chain(&set.wire)
            .chain(&set.selected)
        {
            assert_eq!(b.start, next);
            next += b.count;
        }
        assert_eq!(next as usize, set.instances.len());
        // Transparent: the far one (glass2 at 5,0,5 is farther from eye at origin) first.
        let t = set.transparent[0];
        let first = set.instances[t.start as usize];
        assert_eq!(first.pos_spawn[0], 5.0);
        // Selected flag set on exactly the selected copies plus their originals.
        let flagged = set
            .instances
            .iter()
            .filter(|i| i.flags & FLAG_SELECTED != 0)
            .count();
        assert_eq!(flagged, 4);
        assert!(set.animation_end_ms >= 10_000 + SPAWN_DURATION_MS);
    }

    #[test]
    fn unavailable_extrude_falls_back_to_box() {
        let s = scene(json!([
            {"op":"add","id":"e","shape":{"kind":"extrude","points":[[0,0],[2,0],[2,2]],"height":1}}
        ]));
        let mut asked = 0;
        let set = build_instances(&s, 0, None, |_, _| {
            asked += 1;
            false
        });
        assert_eq!(asked, 1);
        assert_eq!(set.opaque.len(), 1);
        assert_eq!(set.opaque[0].mesh, MeshKey::Cube);
    }

    #[test]
    fn spawn_offsets_are_relative() {
        let s = scene(json!([
            {"op":"array","id":"a","shape":{"kind":"box","size":[1,1,1]},"count":[3,1,1],"spacing":[1,0,0]}
        ]));
        let set = build_instances(&s, 10_000, None, |_, _| true);
        let offs: Vec<f32> = set.instances.iter().map(|i| i.pos_spawn[3]).collect();
        assert_eq!(offs[0], 0.0);
        assert!((offs[1] - 0.018).abs() < 1e-6);
        // A clock far behind the scene's spawn times shows objects settled, not animating.
        let mut late = SceneState::new();
        let ops: Vec<SceneOp> = serde_json::from_value(json!([
            {"op":"array","id":"a","shape":{"kind":"box","size":[1,1,1]},"count":[3,1,1],"spacing":[1,0,0]}
        ]))
        .unwrap();
        late.apply_all(&ops, 3_600_000);
        let skewed = build_instances(&late, 0, None, |_, _| true);
        assert_eq!(skewed.animation_end_ms, 0);
        assert!(skewed.instances.iter().all(|i| i.pos_spawn[3] < -1.0e4));
        let empty = build_instances(&SceneState::new(), 0, None, |_, _| true);
        assert!(empty.instances.is_empty() && empty.opaque.is_empty());
    }
}
