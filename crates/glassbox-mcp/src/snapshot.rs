//! Rebuilding the app's scene from the MCP server's shadow [`SceneState`].
//!
//! When `scene_apply` calls happened while the app was unreachable, a forwarded batch was lost,
//! or the app restarted (with an empty scene), the app's viewport no longer matches what Claude
//! believes it built. The fix is a snapshot rebuilt from resolved state: `remove` for this
//! server's objects that are gone (with `missing_ok`, as the app may never have had them), then `grid`, `light`, `add` for every object (an `add` of an
//! existing id replaces it), `camera` and `select`.
//!
//! The app keeps one scene for every producer, and each chat runs its own `glassbox-mcp`, so a
//! snapshot must not wipe what other chats built: it starts with `clear` only when this server's
//! own undelivered batches contained a `clear` (which would have cleared the shared scene had it
//! arrived). Applying a snapshot to an empty [`SceneState`] reproduces the shadow scene exactly
//! (apart from animation timestamps and revisions).

use std::collections::{BTreeSet, HashSet};
use std::iter::Peekable;

use glassbox_core::mcp_tools::MAX_SCENE_OPS;
use glassbox_core::scene::{
    AddSpec, ColorSpec, Grid, GridSpec, LightSpec, SceneObject, SceneOp, SceneState, Shape, Style,
};

/// Soft size limit of one snapshot chunk's JSON, far below the app's frame limit.
const CHUNK_BYTES: usize = 8 * 1024 * 1024;
/// Most ids in one snapshot `remove` op.
const REMOVE_IDS_PER_OP: usize = 512;

/// What the app may still hold from this server that the shadow scene no longer has: changes
/// made by batches the app may not have applied. Reset once the app is known to match the shadow.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resync {
    /// A batch with `clear` may not have reached the app.
    pub clear: bool,
    /// Ids this server removed (by `remove`, or an `array` that shrank) in batches that may not
    /// have reached the app.
    pub removed: BTreeSet<String>,
}

impl Resync {
    /// The app now matches the shadow scene: nothing to undo.
    pub fn reset(&mut self) {
        self.clear = false;
        self.removed.clear();
    }

    /// Records what `ops` will remove from `scene`. Call right before applying `ops` to `scene`,
    /// then [`RemovalProbe::finish`] right after.
    pub fn probe(scene: &SceneState, ops: &[SceneOp]) -> RemovalProbe {
        if ops.iter().any(|op| matches!(op, SceneOp::Clear)) {
            return RemovalProbe::Clear;
        }
        let mut exact: HashSet<&str> = HashSet::new();
        let mut parents: HashSet<&str> = HashSet::new();
        let mut tags: HashSet<&str> = HashSet::new();
        for op in ops {
            match op {
                SceneOp::Remove { ids, tag, .. } => {
                    for id in ids {
                        exact.insert(id.trim());
                        parents.insert(id.trim());
                    }
                    if let Some(tag) = tag {
                        tags.insert(tag.as_str());
                    }
                }
                // Re-running an array replaces its instances; a smaller count removes some.
                SceneOp::Array(spec) => {
                    parents.insert(spec.id.trim());
                }
                _ => {}
            }
        }
        if exact.is_empty() && parents.is_empty() && tags.is_empty() {
            return RemovalProbe::Ids(Vec::new());
        }
        let candidates = scene
            .objects()
            .iter()
            .filter(|o| {
                exact.contains(o.id.as_str())
                    || o.tag.as_deref().is_some_and(|t| tags.contains(t))
                    || group_parent(&o.id).is_some_and(|p| parents.contains(p))
            })
            .map(|o| o.id.clone())
            .collect();
        RemovalProbe::Ids(candidates)
    }
}

/// Objects a batch may remove, captured before it is applied (see [`Resync::probe`]).
pub enum RemovalProbe {
    /// The batch clears the whole scene.
    Clear,
    /// Ids of existing objects the batch may remove.
    Ids(Vec<String>),
}

impl RemovalProbe {
    /// Adds what the batch actually removed (now that `scene` has it applied) to `resync`.
    pub fn finish(self, scene: &SceneState, resync: &mut Resync) {
        match self {
            // Everything this server had before is covered by the clear.
            Self::Clear => {
                resync.clear = true;
                resync.removed.clear();
            }
            Self::Ids(ids) => resync
                .removed
                .extend(ids.into_iter().filter(|id| scene.get(id).is_none())),
        }
    }
}

/// Mirrors `glassbox_core::scene`'s array instance ids: `"<parent>/<digits>"`.
fn group_parent(id: &str) -> Option<&str> {
    let (parent, n) = id.rsplit_once('/')?;
    (!parent.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then_some(parent)
}

/// Every op of a snapshot, in order, produced lazily (a scene may hold 100 000 objects).
pub fn snapshot_ops<'a>(
    scene: &'a SceneState,
    resync: &'a Resync,
) -> impl Iterator<Item = SceneOp> + 'a {
    let clear = resync.clear.then_some(SceneOp::Clear);
    // Ids re-added since they were removed are replaced by their `add` below instead.
    let gone: Vec<&String> = resync
        .removed
        .iter()
        .filter(|id| scene.get(id).is_none())
        .collect();
    let removes: Vec<SceneOp> = gone
        .chunks(REMOVE_IDS_PER_OP)
        .map(|ids| SceneOp::Remove {
            ids: ids.iter().map(|id| (*id).clone()).collect(),
            tag: None,
            // The app may never have had them (the batch removing them was lost before it
            // added them, or the app restarted empty): no error for those.
            missing_ok: true,
        })
        .collect();
    // The grid is shared by every chat: only restate it if this server changed it.
    let grid = scene.grid();
    let grid = (grid != Grid::default()).then_some(SceneOp::Grid(GridSpec {
        size: Some(grid.size),
        spacing: Some(grid.spacing),
        visible: Some(grid.visible),
    }));
    let head = clear.into_iter().chain(removes).chain(grid);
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
/// [`CHUNK_BYTES`] of JSON each.
pub fn snapshot_chunks<'a>(
    scene: &'a SceneState,
    resync: &'a Resync,
) -> impl Iterator<Item = Vec<SceneOp>> + 'a {
    Chunks {
        inner: snapshot_ops(scene, resync).peekable(),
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
        SceneOp::Select { ids } | SceneOp::Remove { ids, .. } => {
            32 + ids.iter().map(|id| id.len() + 3).sum::<usize>()
        }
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
        for chunk in snapshot_chunks(scene, &Resync::default()) {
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
    fn empty_scene_sends_nothing_shared() {
        // No clear and no default grid: those would reset what other chats built.
        let scene = SceneState::new();
        assert_eq!(snapshot_ops(&scene, &Resync::default()).count(), 0);
        let clear = Resync {
            clear: true,
            ..Resync::default()
        };
        let all: Vec<SceneOp> = snapshot_ops(&scene, &clear).collect();
        assert_eq!(all, [SceneOp::Clear]);
    }

    /// Applies `batch` to `shadow` with removal tracking, as `scene_apply` does.
    fn apply_tracked(shadow: &mut SceneState, resync: &mut Resync, batch: serde_json::Value) {
        let ops = ops(batch);
        let probe = Resync::probe(shadow, &ops);
        shadow.apply_all(&ops, 0);
        probe.finish(shadow, resync);
    }

    fn ids(scene: &SceneState) -> Vec<&str> {
        let mut v: Vec<&str> = scene.objects().iter().map(|o| o.id.as_str()).collect();
        v.sort_unstable();
        v
    }

    #[test]
    fn snapshot_keeps_other_chats_objects_and_undoes_own_removals() {
        // The app's one scene holds chat A's objects and an old copy of chat B's.
        let mut app = SceneState::new();
        app.apply_all(
            &ops(json!([
                {"op":"add","id":"a-tower","shape":{"kind":"box","size":[1,1,1]}},
                {"op":"add","id":"b-old","shape":{"kind":"box","size":[1,1,1]}},
                {"op":"add","id":"b-moved","shape":{"kind":"box","size":[1,1,1]}},
                {"op":"array","id":"b-row","shape":{"kind":"box","size":[1,1,1]},
                 "count":[4,1,1],"spacing":[1,0,0]}
            ])),
            0,
        );
        // Chat B's shadow had the same, then these batches never reached the app.
        let mut shadow = SceneState::new();
        let mut resync = Resync::default();
        apply_tracked(
            &mut shadow,
            &mut resync,
            json!([
                {"op":"add","id":"b-old","shape":{"kind":"box","size":[1,1,1]}},
                {"op":"add","id":"b-moved","shape":{"kind":"box","size":[1,1,1]}},
                {"op":"array","id":"b-row","shape":{"kind":"box","size":[1,1,1]},
                 "count":[4,1,1],"spacing":[1,0,0]}
            ]),
        );
        resync.reset(); // that first batch did arrive
        apply_tracked(
            &mut shadow,
            &mut resync,
            json!([
                {"op":"remove","ids":[" b-old "]},
                {"op":"update","id":"b-moved","position":[5,0,5]},
                {"op":"array","id":"b-row","shape":{"kind":"box","size":[1,1,1]},
                 "count":[2,1,1],"spacing":[1,0,0]},
                {"op":"add","id":"b-new","shape":{"kind":"box","size":[1,1,1]}}
            ]),
        );
        assert!(!resync.clear);
        assert_eq!(
            resync
                .removed
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["b-old", "b-row/2", "b-row/3"]
        );

        for chunk in snapshot_chunks(&shadow, &resync) {
            let s = app.apply_all(&chunk, 0);
            assert!(s.errors.is_empty(), "{:?}", s.errors);
        }
        assert_eq!(
            ids(&app),
            ["a-tower", "b-moved", "b-new", "b-row/0", "b-row/1"],
            "chat A's object survives; B's view matches B's shadow"
        );
        assert_eq!(
            app.get("b-moved").unwrap().transform.position,
            [5.0, 0.0, 5.0]
        );
    }

    #[test]
    fn own_undelivered_clear_is_replayed() {
        let mut shadow = SceneState::new();
        let mut resync = Resync::default();
        apply_tracked(
            &mut shadow,
            &mut resync,
            json!([{"op":"add","id":"x","shape":{"kind":"box","size":[1,1,1]}}]),
        );
        apply_tracked(
            &mut shadow,
            &mut resync,
            json!([{"op":"remove","ids":["x"]}]),
        );
        assert_eq!(resync.removed.len(), 1);
        apply_tracked(
            &mut shadow,
            &mut resync,
            json!([{"op":"clear"},{"op":"add","id":"y","shape":{"kind":"box","size":[1,1,1]}}]),
        );
        assert!(resync.clear);
        assert!(resync.removed.is_empty(), "covered by the clear");
        let all: Vec<SceneOp> = snapshot_ops(&shadow, &resync).collect();
        assert_eq!(all[0], SceneOp::Clear);
        assert_eq!(all.len(), 2);
        resync.reset();
        assert_eq!(resync, Resync::default());
    }

    /// A snapshot into an app that never had the removed objects (it restarted empty, or the
    /// batch adding them was lost too) removes nothing and shows no error.
    #[test]
    fn snapshot_removals_of_unknown_ids_are_silent() {
        let mut shadow = SceneState::new();
        let mut resync = Resync::default();
        apply_tracked(
            &mut shadow,
            &mut resync,
            json!([
                {"op":"add","id":"x","shape":{"kind":"box","size":[1,1,1]}},
                {"op":"add","id":"y","shape":{"kind":"box","size":[1,1,1]}}
            ]),
        );
        apply_tracked(
            &mut shadow,
            &mut resync,
            json!([{"op":"remove","ids":["x"]}]),
        );
        let all: Vec<SceneOp> = snapshot_ops(&shadow, &resync).collect();
        assert!(matches!(
            &all[0],
            SceneOp::Remove { ids, missing_ok: true, .. } if ids == &["x"]
        ));
        let mut app = SceneState::new();
        for chunk in snapshot_chunks(&shadow, &resync) {
            // Over the wire, as `glassbox-mcp` forwards it.
            let wire = serde_json::to_value(&chunk).unwrap();
            let s = app.apply_all(&ops(wire), 0);
            assert!(s.errors.is_empty(), "{:?}", s.errors);
            assert_eq!(s.removed, 0);
        }
        assert_eq!(ids(&app), ["y"]);
    }

    #[test]
    fn re_added_ids_are_not_removed() {
        let mut shadow = SceneState::new();
        let mut resync = Resync::default();
        let add = json!([{"op":"add","id":"x","shape":{"kind":"box","size":[1,1,1]}}]);
        apply_tracked(&mut shadow, &mut resync, add.clone());
        apply_tracked(
            &mut shadow,
            &mut resync,
            json!([{"op":"remove","ids":["x"]}]),
        );
        apply_tracked(&mut shadow, &mut resync, add);
        let all: Vec<SceneOp> = snapshot_ops(&shadow, &resync).collect();
        assert_eq!(all.len(), 1);
        assert!(matches!(&all[0], SceneOp::Add(a) if a.id == "x"));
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
        let chunks: Vec<Vec<SceneOp>> = snapshot_chunks(&scene, &Resync::default()).collect();
        assert!(chunks.len() >= 3);
        assert!(chunks.iter().all(|c| c.len() <= MAX_SCENE_OPS));
        assert!(!chunks.iter().flatten().any(|op| *op == SceneOp::Clear));
        assert_eq!(chunks.iter().map(Vec::len).sum::<usize>(), 5_000);
        assert_eq!(rebuilt(&scene).len(), 5_000);

        // Many removals are split into several bounded `remove` ops.
        let resync = Resync {
            clear: false,
            removed: (0..2_000).map(|i| format!("gone{i}")).collect(),
        };
        let removes: Vec<SceneOp> = snapshot_ops(&SceneState::new(), &resync).collect();
        assert_eq!(removes.len(), 2_000usize.div_ceil(REMOVE_IDS_PER_OP));
    }
}
