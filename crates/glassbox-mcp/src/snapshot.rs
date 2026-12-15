//! Rebuilding the app's scene from the MCP server's shadow [`SceneState`].
//!
//! When `scene_apply` calls happened while the app was unreachable (or a forwarded batch was
//! lost), the app's viewport no longer matches what Claude believes it built. The fix is a
//! snapshot: `clear`, then `grid`, `light`, `add` for every object, `camera` and `select`, all
//! reconstructed from resolved state. Applying a snapshot to an empty [`SceneState`] reproduces
//! the shadow scene exactly (apart from animation timestamps and revisions).

use std::iter::Peekable;

use glassbox_core::mcp_tools::MAX_SCENE_OPS;
use glassbox_core::scene::{
    AddSpec, ColorSpec, GridSpec, LightSpec, SceneObject, SceneOp, SceneState, Shape, Style,
};

/// Soft size limit of one snapshot chunk's JSON, far below the app's frame limit.
const CHUNK_BYTES: usize = 8 * 1024 * 1024;

/// Every op of a snapshot, in order, produced lazily (a scene may hold 100 000 objects).
pub fn snapshot_ops(scene: &SceneState) -> impl Iterator<Item = SceneOp> + '_ {
    let grid = scene.grid();
    let head = [
        SceneOp::Clear,
        SceneOp::Grid(GridSpec {
            size: Some(grid.size),
            spacing: Some(grid.spacing),
            visible: Some(grid.visible),
        }),
    ];
    let lights = scene.lights().iter().map(|l| {
        SceneOp::Light(LightSpec {
            id: l.id.clone(),
            kind: l.kind,
            position: Some(l.position),
            direction: Some(l.direction),
            color: Some(ColorSpec::Rgb(l.color)),
            intensity: Some(l.intensity),
            volumetric: Some(l.volumetric),
        })
    });
    let objects = scene.objects().iter().map(add_op);
    let camera = scene.camera_hint().0.cloned().map(SceneOp::Camera);
    let selection = (!scene.selection().is_empty()).then(|| SceneOp::Select {
        ids: scene.selection().to_vec(),
    });
    head.into_iter()
        .chain(lights)
        .chain(objects)
        .chain(camera)
        .chain(selection)
}

/// The snapshot split into batches of at most [`MAX_SCENE_OPS`] ops and roughly
/// [`CHUNK_BYTES`] of JSON each. The first batch starts with `clear`.
pub fn snapshot_chunks(scene: &SceneState) -> impl Iterator<Item = Vec<SceneOp>> + '_ {
    Chunks {
        inner: snapshot_ops(scene).peekable(),
    }
}

struct Chunks<I: Iterator<Item = SceneOp>> {
    inner: Peekable<I>,
}

impl<I: Iterator<Item = SceneOp>> Iterator for Chunks<I> {
    type Item = Vec<SceneOp>;

    fn next(&mut self) -> Option<Vec<SceneOp>> {
        let mut chunk = Vec::new();
        let mut bytes = 0usize;
        while let Some(op) = self.inner.peek() {
            let size = estimate_bytes(op);
            if !chunk.is_empty() && (chunk.len() >= MAX_SCENE_OPS || bytes + size > CHUNK_BYTES) {
                break;
            }
            bytes += size;
            if let Some(op) = self.inner.next() {
                chunk.push(op);
            }
        }
        (!chunk.is_empty()).then_some(chunk)
    }
}

fn add_op(o: &SceneObject) -> SceneOp {
    SceneOp::Add(AddSpec {
        id: o.id.clone(),
        shape: o.shape.clone(),
        position: Some(o.transform.position),
        rotation: Some(o.transform.rotation_deg),
        scale: Some(o.transform.scale),
        tag: o.tag.clone(),
        style: Style {
            // RGBA carries the resolved opacity exactly; `opacity` would re-clamp it.
            color: Some(ColorSpec::Rgba(o.material.color)),
            opacity: None,
            emissive: Some(o.material.emissive),
            wireframe: Some(o.material.wireframe),
        },
    })
}

/// Generous upper estimate of an op's serialised size.
fn estimate_bytes(op: &SceneOp) -> usize {
    match op {
        SceneOp::Add(a) => {
            let shape = match &a.shape {
                Shape::Extrude { points, .. } => 64 + points.len() * 48,
                _ => 96,
            };
            320 + a.id.len() + a.tag.as_ref().map_or(0, String::len) + shape
        }
        SceneOp::Select { ids } => 32 + ids.iter().map(|id| id.len() + 3).sum::<usize>(),
        _ => 320,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ops(v: serde_json::Value) -> Vec<SceneOp> {
        serde_json::from_value(v).unwrap()
    }

    fn rebuilt(scene: &SceneState) -> SceneState {
        let mut copy = SceneState::new();
        for chunk in snapshot_chunks(scene) {
            // Round-trip through JSON exactly as the app would receive it.
            let wire = serde_json::to_value(&chunk).unwrap();
            let back: Vec<SceneOp> = serde_json::from_value(wire).unwrap();
            let s = copy.apply_all(&back, 0);
            assert!(s.errors.is_empty(), "{:?}", s.errors);
        }
        copy
    }

    fn strip(o: &SceneObject) -> SceneObject {
        let mut o = o.clone();
        o.spawn_ms = 0;
        o.revision = 0;
        o
    }

    #[test]
    fn snapshot_round_trips() {
        let mut scene = SceneState::new();
        scene.apply_all(
            &ops(json!([
                {"op":"grid","size":80,"spacing":2,"visible":false},
                {"op":"add","id":"tower","shape":{"kind":"box","size":[2,10,2]},"position":[1,0,-3],
                 "rotation":[0,45,0],"scale":[1,2,1],"color":"glass","opacity":0.4,"emissive":1.5,
                 "wireframe":true,"tag":"core"},
                {"op":"add","id":"park","shape":{"kind":"extrude","points":[[0,0],[4,0],[4,3]],"height":0.2},
                 "color":[0.1,0.8,0.2]},
                {"op":"add","id":"silo","shape":{"kind":"cylinder","radius":1,"height":3}},
                {"op":"array","id":"city","shape":{"kind":"box","size":[1,1,1]},"count":[3,1,2],
                 "spacing":[2,0,2],"heights":[1,3,2],"colors":["red","#00ff0080"],"tag":"blocks"},
                {"op":"light","id":"sun","kind":"sun","direction":[1,-2,0],"color":"yellow","intensity":2,"volumetric":true},
                {"op":"camera","target":[0,0,0],"distance":30,"yaw_deg":20,"pitch_deg":35},
                {"op":"select","ids":["tower","city"]}
            ])),
            1,
        );
        let copy = rebuilt(&scene);
        assert_eq!(copy.len(), scene.len());
        for (a, b) in scene.objects().iter().zip(copy.objects()) {
            assert_eq!(strip(a), strip(b));
        }
        assert_eq!(copy.selection(), scene.selection());
        assert_eq!(copy.grid(), scene.grid());
        assert_eq!(copy.camera_hint().0, scene.camera_hint().0);
        assert_eq!(copy.lights().len(), 1);
        let (a, b) = (&scene.lights()[0], &copy.lights()[0]);
        assert_eq!(
            (a.kind, a.color, a.intensity, a.volumetric),
            (b.kind, b.color, b.intensity, b.volumetric)
        );
        for i in 0..3 {
            assert!((a.direction[i] - b.direction[i]).abs() < 1e-5);
        }
    }

    #[test]
    fn empty_scene_is_clear_and_grid() {
        let scene = SceneState::new();
        let all: Vec<SceneOp> = snapshot_ops(&scene).collect();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], SceneOp::Clear);
    }

    #[test]
    fn large_scenes_are_chunked() {
        let mut scene = SceneState::new();
        scene.apply_all(
            &ops(
                json!([{"op":"array","id":"a","shape":{"kind":"box","size":[1,1,1]},
                          "count":[100,1,50],"spacing":[1,0,1]}]),
            ),
            0,
        );
        let chunks: Vec<Vec<SceneOp>> = snapshot_chunks(&scene).collect();
        assert!(chunks.len() >= 3);
        assert!(chunks.iter().all(|c| c.len() <= MAX_SCENE_OPS));
        assert_eq!(chunks[0][0], SceneOp::Clear);
        assert_eq!(chunks.iter().map(Vec::len).sum::<usize>(), 5_000 + 2);
        assert_eq!(rebuilt(&scene).len(), 5_000);
    }
}
