//! 3D scene schema and CPU-side scene state.
//!
//! Claude builds scenes by calling the `scene_apply` MCP tool with a list of [`SceneOp`]s. The
//! schema is deliberately compact so that a city of thousands of blocks costs a few hundred output
//! tokens (see [`SceneOp::Array`]), not one call per block.
//!
//! [`SceneState`] applies ops, validates and clamps every number, enforces object limits and
//! assigns each new object a `spawn_ms` so the viewport can animate block-by-block build-out.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// Most objects a scene may hold.
pub const MAX_OBJECTS: usize = 100_000;
/// Most instances a single [`SceneOp::Array`] may create.
pub const MAX_ARRAY_INSTANCES: usize = 20_000;
/// Most outline points of an [`Shape::Extrude`].
pub const MAX_EXTRUDE_POINTS: usize = 256;
/// Most lights.
pub const MAX_LIGHTS: usize = 8;
/// Coordinates are clamped to ±this.
pub const MAX_COORD: f32 = 1.0e5;
/// Delay between consecutive spawns inside one batch, for the build-out animation.
pub const SPAWN_STAGGER_MS: u64 = 18;
/// The stagger of one batch never spans more than this.
pub const MAX_BATCH_STAGGER_MS: u64 = 2_000;

pub type Vec3 = [f32; 3];

/// A colour: `"#rgb"`, `"#rrggbb"`, `"#rrggbbaa"`, a CSS-like name from [`named_color`], or an
/// `[r, g, b]` / `[r, g, b, a]` array in 0..1 sRGB.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum ColorSpec {
    Text(String),
    Rgb([f32; 3]),
    Rgba([f32; 4]),
}

impl ColorSpec {
    /// Resolves to sRGB `[r, g, b, a]` in 0..1, or `None` if the text is not a known colour.
    pub fn to_rgba(&self) -> Option<[f32; 4]> {
        let c = match self {
            ColorSpec::Rgb([r, g, b]) => [*r, *g, *b, 1.0],
            ColorSpec::Rgba(c) => *c,
            ColorSpec::Text(s) => parse_color_text(s)?,
        };
        Some(c.map(|v| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            }
        }))
    }
}

fn parse_color_text(s: &str) -> Option<[f32; 4]> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#') {
        let digits: Vec<u8> = hex
            .chars()
            .map(|c| c.to_digit(16).map(|d| d as u8))
            .collect::<Option<_>>()?;
        let expand =
            |d: &[u8]| -> Vec<f32> { d.iter().map(|v| f32::from(v * 17) / 255.0).collect() };
        let pairs = |d: &[u8]| -> Vec<f32> {
            d.chunks(2)
                .map(|p| f32::from(p[0] * 16 + p[1]) / 255.0)
                .collect()
        };
        let v = match digits.len() {
            3 | 4 => expand(&digits),
            6 | 8 => pairs(&digits),
            _ => return None,
        };
        return Some([v[0], v[1], v[2], v.get(3).copied().unwrap_or(1.0)]);
    }
    named_color(&s.to_ascii_lowercase())
}

/// A small palette of names Claude tends to use.
pub fn named_color(name: &str) -> Option<[f32; 4]> {
    let rgb: [u8; 3] = match name {
        "white" => [255, 255, 255],
        "black" => [0, 0, 0],
        "gray" | "grey" => [128, 128, 128],
        "lightgray" | "lightgrey" => [200, 200, 200],
        "darkgray" | "darkgrey" => [64, 64, 64],
        "red" => [230, 57, 70],
        "green" => [46, 204, 113],
        "blue" => [52, 120, 246],
        "yellow" => [250, 204, 21],
        "orange" => [255, 140, 26],
        "purple" => [155, 89, 182],
        "pink" => [255, 105, 180],
        "cyan" => [34, 211, 238],
        "teal" => [20, 184, 166],
        "brown" => [139, 94, 60],
        "sand" => [214, 196, 160],
        "glass" => [150, 200, 230],
        "concrete" => [170, 170, 165],
        "grass" => [86, 160, 70],
        "water" => [40, 110, 200],
        _ => return None,
    };
    Some([
        f32::from(rgb[0]) / 255.0,
        f32::from(rgb[1]) / 255.0,
        f32::from(rgb[2]) / 255.0,
        1.0,
    ])
}

/// Geometry of an object, in local space. All shapes sit on y = 0 and extend upward, so
/// `position` is the centre of the footprint.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Shape {
    /// Axis-aligned box of `size` = [width (x), height (y), depth (z)].
    Box { size: Vec3 },
    /// A 2D polygon in the x/z plane (counter-clockwise, no self-intersections) extruded upward by
    /// `height`.
    Extrude { points: Vec<[f32; 2]>, height: f32 },
    /// Upright cylinder (an N-gon prism) with `segments` sides (3..=64, default 24).
    Cylinder {
        radius: f32,
        height: f32,
        #[serde(default)]
        segments: Option<u32>,
    },
    /// Flat ground plane of [width, depth].
    Plane { size: [f32; 2] },
}

/// Fields shared by `add` and `array` describing the look of an object.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Style {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorSpec>,
    /// 0..1, 1 = opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    /// Glow strength 0..4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive: Option<f32>,
    /// Draw edges only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wireframe: Option<bool>,
}

/// Payload of [`SceneOp::Add`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AddSpec {
    /// Unique id; adding an existing id replaces that object.
    pub id: String,
    pub shape: Shape,
    #[serde(default)]
    pub position: Option<Vec3>,
    /// Euler rotation in degrees, applied Y then X then Z.
    #[serde(default)]
    pub rotation: Option<Vec3>,
    #[serde(default)]
    pub scale: Option<Vec3>,
    /// Free-form group name; `remove` can delete by tag.
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(flatten)]
    pub style: Style,
}

/// Payload of [`SceneOp::Update`]: only the given fields change.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct UpdateSpec {
    pub id: String,
    #[serde(default)]
    pub shape: Option<Shape>,
    #[serde(default)]
    pub position: Option<Vec3>,
    #[serde(default)]
    pub rotation: Option<Vec3>,
    #[serde(default)]
    pub scale: Option<Vec3>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(flatten)]
    pub style: Style,
}

/// Payload of [`SceneOp::Array`]: a grid of copies of one shape, e.g. city blocks.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ArraySpec {
    /// Instances get ids `"<id>/<i>"` in x-major, then z, then y order.
    pub id: String,
    pub shape: Shape,
    /// Number of copies along [x, y, z]; the product must be ≤ [`MAX_ARRAY_INSTANCES`].
    pub count: [u32; 3],
    /// Distance between copies along [x, y, z].
    pub spacing: Vec3,
    /// Position of the first copy.
    #[serde(default)]
    pub origin: Option<Vec3>,
    /// Optional per-instance y-scale multipliers (cycled if shorter than the instance count).
    #[serde(default)]
    pub heights: Option<Vec<f32>>,
    /// Optional per-instance colours (cycled).
    #[serde(default)]
    pub colors: Option<Vec<ColorSpec>>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(flatten)]
    pub style: Style,
}

/// Kind of light.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LightKind {
    /// Directional light; `direction` points from the light toward the scene.
    #[default]
    Sun,
    Point,
    Spot,
}

/// Payload of [`SceneOp::Light`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LightSpec {
    pub id: String,
    #[serde(default)]
    pub kind: LightKind,
    #[serde(default)]
    pub position: Option<Vec3>,
    #[serde(default)]
    pub direction: Option<Vec3>,
    #[serde(default)]
    pub color: Option<ColorSpec>,
    /// 0..10, default 1.
    #[serde(default)]
    pub intensity: Option<f32>,
    /// Draw a light shaft / glow volume for this light (only at the high quality tier).
    #[serde(default)]
    pub volumetric: Option<bool>,
}

/// Payload of [`SceneOp::Camera`]: a framing hint. The viewport eases toward it unless the user is
/// currently orbiting.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct CameraSpec {
    #[serde(default)]
    pub target: Option<Vec3>,
    #[serde(default)]
    pub distance: Option<f32>,
    #[serde(default)]
    pub yaw_deg: Option<f32>,
    #[serde(default)]
    pub pitch_deg: Option<f32>,
    /// Frame everything currently in the scene (ignores the other fields).
    #[serde(default)]
    pub fit_all: Option<bool>,
}

/// Payload of [`SceneOp::Grid`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GridSpec {
    /// Half-extent of the grid in world units.
    #[serde(default)]
    pub size: Option<f32>,
    /// Distance between minor lines.
    #[serde(default)]
    pub spacing: Option<f32>,
    #[serde(default)]
    pub visible: Option<bool>,
}

/// One scene operation. JSON: `{"op": "add", ...fields}`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SceneOp {
    Add(AddSpec),
    Update(UpdateSpec),
    Array(ArraySpec),
    /// Remove objects by id and/or every object whose tag equals `tag`. An array id removes all
    /// of its instances.
    Remove {
        #[serde(default)]
        ids: Vec<String>,
        #[serde(default)]
        tag: Option<String>,
        /// An id not in the scene is skipped without an error. Set by `glassbox-mcp`'s resync
        /// snapshots, which remove what the app may or may not still hold.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        missing_ok: bool,
    },
    /// Highlight these objects with the orange selection outline (empty = clear selection).
    Select {
        ids: Vec<String>,
    },
    /// Remove all objects and lights and reset the camera hint.
    Clear,
    Light(LightSpec),
    Camera(CameraSpec),
    Grid(GridSpec),
}

/// Resolved transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub position: Vec3,
    pub rotation_deg: Vec3,
    pub scale: Vec3,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            rotation_deg: [0.0; 3],
            scale: [1.0; 3],
        }
    }
}

/// Resolved material.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// sRGB 0..1, alpha = opacity.
    pub color: [f32; 4],
    pub emissive: f32,
    pub wireframe: bool,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            color: [0.78, 0.80, 0.84, 1.0],
            emissive: 0.0,
            wireframe: false,
        }
    }
}

/// One object in the scene.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneObject {
    pub id: String,
    pub shape: Shape,
    pub transform: Transform,
    pub material: Material,
    pub tag: Option<String>,
    /// When the build-out animation for this object starts (ms since epoch).
    pub spawn_ms: u64,
    /// Bumped on every change, so GPU caches can tell when to re-upload.
    pub revision: u64,
}

/// A resolved light.
#[derive(Clone, Debug, PartialEq)]
pub struct Light {
    pub id: String,
    pub kind: LightKind,
    pub position: Vec3,
    pub direction: Vec3,
    pub color: [f32; 3],
    pub intensity: f32,
    pub volumetric: bool,
}

/// Resolved grid settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub size: f32,
    pub spacing: f32,
    pub visible: bool,
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            size: 50.0,
            spacing: 1.0,
            visible: true,
        }
    }
}

/// Result of applying a batch, returned to Claude by the MCP tool.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplySummary {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub total_objects: usize,
    /// Human-readable problems (unknown ids, limits hit, invalid colours). Ops with errors are
    /// skipped or clamped; the rest of the batch still applies.
    pub errors: Vec<String>,
    /// How many of [`errors`](Self::errors) are about ops that still applied with a fallback (an
    /// unknown colour, a truncated outline); the others were skipped.
    #[serde(default)]
    pub adjusted: usize,
}

/// The scene: ordered objects, selection, lights, camera hint and grid.
#[derive(Clone, Debug, Default)]
pub struct SceneState {
    objects: Vec<SceneObject>,
    index: HashMap<String, usize>,
    /// Ids of the form `"<parent>/<digits>"` (array instances), by parent, in insertion order.
    /// Lets `remove`/`select`/`array` find an array's instances without scanning every object.
    groups: HashMap<String, Vec<String>>,
    selection: Vec<String>,
    /// Same ids as `selection`, for O(1) [`SceneState::is_selected`].
    selection_set: HashSet<String>,
    lights: Vec<Light>,
    camera: Option<CameraSpec>,
    camera_revision: u64,
    grid: Grid,
    revision: u64,
    /// When the last batch was applied (its event's time).
    changed_ms: u64,
}

/// Per-batch bookkeeping for [`SceneState::apply_all`].
#[derive(Default)]
struct Batch {
    /// Objects spawned so far in this batch (for the stagger).
    spawned: u64,
    /// Ids removed by this batch but still physically in `objects`. Removal is deferred so a run
    /// of `remove` ops costs one compaction instead of one full rebuild per op.
    doomed: HashSet<String>,
    /// Lazily built tag -> ids map for `remove` by tag (may include doomed ids; filter on use).
    tags: Option<HashMap<String, Vec<String>>>,
}

/// The parent of an array-instance id `"<parent>/<digits>"`, if `id` has that form.
fn group_parent(id: &str) -> Option<&str> {
    let (parent, n) = id.rsplit_once('/')?;
    (!parent.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then_some(parent)
}

impl SceneState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Objects in insertion order.
    pub fn objects(&self) -> &[SceneObject] {
        &self.objects
    }

    pub fn get(&self, id: &str) -> Option<&SceneObject> {
        self.index.get(id).map(|i| &self.objects[*i])
    }

    pub fn len(&self) -> usize {
        self.objects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    /// Ids of selected objects (only ids that exist).
    pub fn selection(&self) -> &[String] {
        &self.selection
    }

    /// Whether `id` is selected. O(1).
    pub fn is_selected(&self, id: &str) -> bool {
        self.selection_set.contains(id)
    }

    pub fn lights(&self) -> &[Light] {
        &self.lights
    }

    /// The latest camera hint and a counter that changes whenever a new hint arrives.
    pub fn camera_hint(&self) -> (Option<&CameraSpec>, u64) {
        (self.camera.as_ref(), self.camera_revision)
    }

    pub fn grid(&self) -> Grid {
        self.grid
    }

    /// When the scene last changed (its event's time; 0: never).
    pub fn changed_ms(&self) -> u64 {
        self.changed_ms
    }

    /// Changes on every mutation.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Axis-aligned bounds of all objects (approximate: uses each shape's footprint × scale,
    /// ignoring rotation), or `None` when empty.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        let mut it = self.objects.iter().map(object_bounds);
        let first = it.next()?;
        Some(it.fold(first, |(lo, hi), (a, b)| {
            (
                [lo[0].min(a[0]), lo[1].min(a[1]), lo[2].min(a[2])],
                [hi[0].max(b[0]), hi[1].max(b[1]), hi[2].max(b[2])],
            )
        }))
    }

    /// Applies a batch. `now_ms` seeds the spawn times of new objects, staggered by
    /// [`SPAWN_STAGGER_MS`] within the batch.
    pub fn apply_all(&mut self, ops: &[SceneOp], now_ms: u64) -> ApplySummary {
        let mut summary = ApplySummary::default();
        let mut batch = Batch::default();
        for op in ops {
            self.apply_one(op, now_ms, &mut batch, &mut summary);
        }
        self.compact(&mut batch);
        // Drop selections whose objects are gone.
        let index = &self.index;
        self.selection.retain(|id| index.contains_key(id));
        self.selection_set.retain(|id| index.contains_key(id));
        summary.total_objects = self.objects.len();
        self.revision = self.revision.wrapping_add(1);
        self.changed_ms = now_ms;
        summary
    }

    fn next_spawn(now_ms: u64, spawned: &mut u64) -> u64 {
        let stagger = spawned
            .saturating_mul(SPAWN_STAGGER_MS)
            .min(MAX_BATCH_STAGGER_MS);
        *spawned = spawned.saturating_add(1);
        now_ms.saturating_add(stagger)
    }

    /// True if `id` exists and is not removed by the current batch.
    fn is_live(&self, id: &str, b: &Batch) -> bool {
        self.index.contains_key(id) && !b.doomed.contains(id)
    }

    /// Live instances of the array (group) `parent`, in insertion order.
    fn live_members(&self, parent: &str, b: &Batch) -> Vec<String> {
        self.groups.get(parent).map_or_else(Vec::new, |ids| {
            ids.iter()
                .filter(|id| !b.doomed.contains(id.as_str()))
                .cloned()
                .collect()
        })
    }

    /// Physically removes the batch's doomed objects and rebuilds the lookup tables.
    fn compact(&mut self, b: &mut Batch) {
        if b.doomed.is_empty() {
            return;
        }
        let doomed = std::mem::take(&mut b.doomed);
        self.objects.retain(|o| !doomed.contains(&o.id));
        self.rebuild_indexes();
        b.tags = None;
    }

    fn rebuild_indexes(&mut self) {
        self.index = self
            .objects
            .iter()
            .enumerate()
            .map(|(i, o)| (o.id.clone(), i))
            .collect();
        self.groups.clear();
        for o in &self.objects {
            if let Some(parent) = group_parent(&o.id) {
                self.groups
                    .entry(parent.to_string())
                    .or_default()
                    .push(o.id.clone());
            }
        }
    }

    fn select(&mut self, id: String) {
        if self.selection_set.insert(id.clone()) {
            self.selection.push(id);
        }
    }

    fn apply_one(&mut self, op: &SceneOp, now_ms: u64, b: &mut Batch, s: &mut ApplySummary) {
        match op {
            SceneOp::Add(spec) => {
                let Some(id) = valid_id(&spec.id, s) else {
                    return;
                };
                let shape = sanitize_shape(&spec.shape, s);
                let mut material = Material::default();
                apply_style(&mut material, &spec.style, s);
                let obj = SceneObject {
                    id,
                    shape,
                    transform: Transform {
                        position: clamp_vec(spec.position.unwrap_or([0.0; 3]), MAX_COORD),
                        rotation_deg: clamp_vec(spec.rotation.unwrap_or([0.0; 3]), 36_000.0),
                        scale: clamp_scale(spec.scale.unwrap_or([1.0; 3])),
                    },
                    material,
                    tag: spec.tag.clone(),
                    spawn_ms: Self::next_spawn(now_ms, &mut b.spawned),
                    revision: self.revision,
                };
                self.insert(obj, b, s);
            }
            SceneOp::Update(spec) => {
                let Some(id) = valid_id(&spec.id, s) else {
                    return;
                };
                let i = match self.index.get(&id) {
                    Some(&i) if !b.doomed.contains(&id) => i,
                    _ => {
                        s.errors.push(format!("update: unknown id '{id}'"));
                        return;
                    }
                };
                let shape = spec.shape.as_ref().map(|sh| sanitize_shape(sh, s));
                let obj = &mut self.objects[i];
                if let Some(shape) = shape {
                    obj.shape = shape;
                }
                if let Some(p) = spec.position {
                    obj.transform.position = clamp_vec(p, MAX_COORD);
                }
                if let Some(r) = spec.rotation {
                    obj.transform.rotation_deg = clamp_vec(r, 36_000.0);
                }
                if let Some(sc) = spec.scale {
                    obj.transform.scale = clamp_scale(sc);
                }
                if spec.tag.is_some() {
                    obj.tag.clone_from(&spec.tag);
                    b.tags = None;
                }
                apply_style(&mut obj.material, &spec.style, s);
                obj.revision = obj.revision.wrapping_add(1);
                s.updated += 1;
            }
            SceneOp::Array(spec) => self.apply_array(spec, now_ms, b, s),
            SceneOp::Remove {
                ids,
                tag,
                missing_ok,
            } => {
                let mut removed = 0usize;
                for raw in ids {
                    let Some(id) = valid_id(raw, s) else {
                        continue;
                    };
                    if self.index.contains_key(&id) {
                        // Removing an id this batch already removed is not an error.
                        removed += usize::from(b.doomed.insert(id));
                        continue;
                    }
                    let members = self.live_members(&id, b);
                    if members.is_empty() && !missing_ok {
                        s.errors.push(format!("remove: unknown id '{id}'"));
                    }
                    for m in members {
                        removed += usize::from(b.doomed.insert(m));
                    }
                }
                if let Some(tag) = tag {
                    let objects = &self.objects;
                    let tags = b.tags.get_or_insert_with(|| {
                        let mut map: HashMap<String, Vec<String>> = HashMap::new();
                        for o in objects {
                            if let Some(t) = &o.tag {
                                map.entry(t.clone()).or_default().push(o.id.clone());
                            }
                        }
                        map
                    });
                    if let Some(tagged) = tags.get(tag.as_str()) {
                        for id in tagged {
                            if self.index.contains_key(id) {
                                removed += usize::from(b.doomed.insert(id.clone()));
                            }
                        }
                    }
                }
                s.removed += removed;
            }
            SceneOp::Select { ids } => {
                self.selection.clear();
                self.selection_set.clear();
                for raw in ids {
                    let Some(id) = valid_id(raw, s) else {
                        continue;
                    };
                    if self.is_live(&id, b) {
                        self.select(id);
                        continue;
                    }
                    let members = self.live_members(&id, b);
                    if members.is_empty() {
                        s.errors.push(format!("select: unknown id '{id}'"));
                    }
                    for m in members {
                        self.select(m);
                    }
                }
            }
            SceneOp::Clear => {
                s.removed += self.objects.len() - b.doomed.len();
                b.doomed.clear();
                b.tags = None;
                self.objects.clear();
                self.index.clear();
                self.groups.clear();
                self.selection.clear();
                self.selection_set.clear();
                self.lights.clear();
                self.camera = None;
                self.camera_revision = self.camera_revision.wrapping_add(1);
            }
            SceneOp::Light(spec) => {
                let Some(id) = valid_id(&spec.id, s) else {
                    return;
                };
                let color = spec
                    .color
                    .as_ref()
                    .and_then(|c| {
                        let rgba = c.to_rgba();
                        if rgba.is_none() {
                            s.errors.push(format!(
                                "light '{id}': unknown colour {}; using warm white",
                                color_label(c)
                            ));
                            s.adjusted += 1;
                        }
                        rgba
                    })
                    .map_or([1.0, 0.96, 0.9], |c| [c[0], c[1], c[2]]);
                let light = Light {
                    id: id.clone(),
                    kind: spec.kind,
                    position: clamp_vec(spec.position.unwrap_or([10.0, 20.0, 10.0]), MAX_COORD),
                    direction: normalize_or(
                        spec.direction.unwrap_or([-0.4, -1.0, -0.3]),
                        [0.0, -1.0, 0.0],
                    ),
                    color,
                    intensity: finite_or(spec.intensity.unwrap_or(1.0), 1.0).clamp(0.0, 10.0),
                    volumetric: spec.volumetric.unwrap_or(false),
                };
                if let Some(existing) = self.lights.iter_mut().find(|l| l.id == id) {
                    *existing = light;
                } else if self.lights.len() >= MAX_LIGHTS {
                    s.errors.push(format!(
                        "light '{id}': limit of {MAX_LIGHTS} lights reached"
                    ));
                } else {
                    self.lights.push(light);
                }
            }
            SceneOp::Camera(spec) => {
                let mut spec = spec.clone();
                spec.target = spec.target.map(|t| clamp_vec(t, MAX_COORD));
                spec.distance = spec
                    .distance
                    .map(|d| finite_or(d, 10.0).clamp(0.5, 2.0 * MAX_COORD));
                spec.yaw_deg = spec.yaw_deg.map(|v| finite_or(v, 0.0));
                spec.pitch_deg = spec
                    .pitch_deg
                    .map(|v| finite_or(v, 30.0).clamp(-89.0, 89.0));
                self.camera = Some(spec);
                self.camera_revision = self.camera_revision.wrapping_add(1);
            }
            SceneOp::Grid(spec) => {
                if let Some(v) = spec.size {
                    self.grid.size = finite_or(v, 50.0).clamp(1.0, 10_000.0);
                }
                if let Some(v) = spec.spacing {
                    self.grid.spacing = finite_or(v, 1.0).clamp(0.01, 1_000.0);
                }
                if let Some(v) = spec.visible {
                    self.grid.visible = v;
                }
            }
        }
    }

    fn apply_array(&mut self, spec: &ArraySpec, now_ms: u64, b: &mut Batch, s: &mut ApplySummary) {
        let Some(id) = valid_id(&spec.id, s) else {
            return;
        };
        let [nx, ny, nz] = spec.count.map(|c| c.max(1) as usize);
        let total = nx.saturating_mul(ny).saturating_mul(nz);
        if total > MAX_ARRAY_INSTANCES {
            s.errors.push(format!(
                "array '{id}': {total} instances exceeds the limit of {MAX_ARRAY_INSTANCES}"
            ));
            return;
        }
        let shape = sanitize_shape(&spec.shape, s);
        let mut base = Material::default();
        apply_style(&mut base, &spec.style, s);
        let palette: Vec<[f32; 4]> = spec
            .colors
            .iter()
            .flatten()
            .filter_map(|c| {
                let rgba = c.to_rgba();
                if rgba.is_none() {
                    s.errors.push(format!(
                        "array '{id}': unknown colour {}; left out of the palette",
                        color_label(c)
                    ));
                    s.adjusted += 1;
                }
                rgba
            })
            .collect();
        let heights: Vec<f32> = spec
            .heights
            .iter()
            .flatten()
            .map(|h| finite_or(*h, 1.0).clamp(0.001, 1_000.0))
            .collect();
        let origin = clamp_vec(spec.origin.unwrap_or([0.0; 3]), MAX_COORD);
        let spacing = clamp_vec(spec.spacing, MAX_COORD);
        // Replace any previous instances of the same array: ids "<id>/<digits>" only, so another
        // array "<id>/x" or an object "<id>/x" is left alone.
        for old in self.live_members(&id, b) {
            b.doomed.insert(old);
        }
        let mut i = 0usize;
        for y in 0..ny {
            for z in 0..nz {
                for x in 0..nx {
                    let mut material = base;
                    if !palette.is_empty() {
                        let c = palette[i % palette.len()];
                        material.color = [c[0], c[1], c[2], material.color[3].min(c[3])];
                    }
                    let h = if heights.is_empty() {
                        1.0
                    } else {
                        heights[i % heights.len()]
                    };
                    let obj = SceneObject {
                        id: format!("{id}/{i}"),
                        shape: shape.clone(),
                        transform: Transform {
                            position: clamp_vec(
                                [
                                    origin[0] + spacing[0] * x as f32,
                                    origin[1] + spacing[1] * y as f32,
                                    origin[2] + spacing[2] * z as f32,
                                ],
                                MAX_COORD,
                            ),
                            rotation_deg: [0.0; 3],
                            scale: [1.0, h, 1.0],
                        },
                        material,
                        tag: spec.tag.clone(),
                        spawn_ms: Self::next_spawn(now_ms, &mut b.spawned),
                        revision: self.revision,
                    };
                    if !self.insert(obj, b, s) {
                        return;
                    }
                    i += 1;
                }
            }
        }
    }

    /// Inserts or replaces; returns false if the object limit stopped it.
    fn insert(&mut self, obj: SceneObject, b: &mut Batch, s: &mut ApplySummary) -> bool {
        if b.doomed.contains(&obj.id) {
            // Re-adding an id removed earlier in this batch: it becomes a new object.
            self.compact(b);
        }
        if let Some(&i) = self.index.get(&obj.id) {
            let mut obj = obj;
            obj.revision = self.objects[i].revision.wrapping_add(1);
            self.objects[i] = obj;
            s.updated += 1;
            b.tags = None;
            return true;
        }
        if self.objects.len() >= MAX_OBJECTS && !b.doomed.is_empty() {
            self.compact(b);
        }
        if self.objects.len() >= MAX_OBJECTS {
            if !s.errors.iter().any(|e| e.starts_with("object limit")) {
                s.errors.push(format!(
                    "object limit of {MAX_OBJECTS} reached; further adds skipped"
                ));
            }
            return false;
        }
        if let (Some(tags), Some(tag)) = (b.tags.as_mut(), obj.tag.as_ref()) {
            tags.entry(tag.clone()).or_default().push(obj.id.clone());
        }
        if let Some(parent) = group_parent(&obj.id) {
            self.groups
                .entry(parent.to_string())
                .or_default()
                .push(obj.id.clone());
        }
        self.index.insert(obj.id.clone(), self.objects.len());
        self.objects.push(obj);
        s.added += 1;
        true
    }
}

/// Normalises an object id (trimmed, 1..=128 bytes), recording an error and returning `None` if
/// it is invalid. Every op uses it, so `" a "` and `"a"` always name the same object.
fn valid_id(id: &str, s: &mut ApplySummary) -> Option<String> {
    let id = id.trim();
    if id.is_empty() || id.len() > 128 {
        s.errors.push("object id must be 1..=128 characters".into());
        return None;
    }
    Some(id.to_string())
}

/// Longest colour text quoted in an error message (characters).
const MAX_COLOR_LABEL_CHARS: usize = 40;

/// A colour as written, for error messages: `'not-a-colour'` or `[1, 0, 0]`.
fn color_label(c: &ColorSpec) -> String {
    match c {
        ColorSpec::Text(t) => format!(
            "'{}'",
            crate::normalize::truncate_chars(t, MAX_COLOR_LABEL_CHARS)
        ),
        ColorSpec::Rgb(v) => format!("{v:?}"),
        ColorSpec::Rgba(v) => format!("{v:?}"),
    }
}

fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

fn clamp_vec(v: Vec3, limit: f32) -> Vec3 {
    v.map(|c| finite_or(c, 0.0).clamp(-limit, limit))
}

fn clamp_scale(v: Vec3) -> Vec3 {
    v.map(|c| {
        let c = finite_or(c, 1.0);
        let mag = c.abs().clamp(1.0e-3, 1.0e4);
        if c < 0.0 { -mag } else { mag }
    })
}

fn normalize_or(v: Vec3, fallback: Vec3) -> Vec3 {
    let v = clamp_vec(v, MAX_COORD);
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 1.0e-6 {
        v.map(|c| c / len)
    } else {
        fallback
    }
}

fn positive(v: f32, fallback: f32) -> f32 {
    finite_or(v, fallback).abs().clamp(1.0e-3, 2.0 * MAX_COORD)
}

fn sanitize_shape(shape: &Shape, s: &mut ApplySummary) -> Shape {
    match shape {
        Shape::Box { size } => Shape::Box {
            size: size.map(|c| positive(c, 1.0)),
        },
        Shape::Extrude { points, height } => {
            let mut pts: Vec<[f32; 2]> = points
                .iter()
                .map(|p| p.map(|c| finite_or(c, 0.0).clamp(-MAX_COORD, MAX_COORD)))
                .collect();
            if pts.len() > MAX_EXTRUDE_POINTS {
                s.errors.push(format!(
                    "extrude: {} points truncated to {MAX_EXTRUDE_POINTS}",
                    pts.len()
                ));
                s.adjusted += 1;
                pts.truncate(MAX_EXTRUDE_POINTS);
            }
            if pts.len() < 3 {
                s.errors
                    .push("extrude: needs at least 3 points; using a unit square".into());
                s.adjusted += 1;
                pts = vec![[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
            }
            Shape::Extrude {
                points: pts,
                height: positive(*height, 1.0),
            }
        }
        Shape::Cylinder {
            radius,
            height,
            segments,
        } => Shape::Cylinder {
            radius: positive(*radius, 0.5),
            height: positive(*height, 1.0),
            segments: Some(segments.unwrap_or(24).clamp(3, 64)),
        },
        Shape::Plane { size } => Shape::Plane {
            size: size.map(|c| positive(c, 10.0)),
        },
    }
}

fn apply_style(m: &mut Material, style: &Style, s: &mut ApplySummary) {
    if let Some(c) = &style.color {
        match c.to_rgba() {
            Some(rgba) => m.color = [rgba[0], rgba[1], rgba[2], m.color[3].min(rgba[3])],
            None => {
                s.errors.push(format!(
                    "unknown colour {}; kept previous colour",
                    color_label(c)
                ));
                s.adjusted += 1;
            }
        }
    }
    if let Some(o) = style.opacity {
        m.color[3] = finite_or(o, 1.0).clamp(0.05, 1.0);
    }
    if let Some(e) = style.emissive {
        m.emissive = finite_or(e, 0.0).clamp(0.0, 4.0);
    }
    if let Some(w) = style.wireframe {
        m.wireframe = w;
    }
}

/// Local-space half-extents and height of a shape (before scale): ([min_x, min_z], [max_x, max_z], height).
pub fn shape_footprint(shape: &Shape) -> ([f32; 2], [f32; 2], f32) {
    match shape {
        Shape::Box { size } => (
            [-size[0] / 2.0, -size[2] / 2.0],
            [size[0] / 2.0, size[2] / 2.0],
            size[1],
        ),
        Shape::Extrude { points, height } => {
            let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
            for p in points {
                lo = [lo[0].min(p[0]), lo[1].min(p[1])];
                hi = [hi[0].max(p[0]), hi[1].max(p[1])];
            }
            (lo, hi, *height)
        }
        Shape::Cylinder { radius, height, .. } => ([-radius, -radius], [*radius, *radius], *height),
        Shape::Plane { size } => (
            [-size[0] / 2.0, -size[1] / 2.0],
            [size[0] / 2.0, size[1] / 2.0],
            0.0,
        ),
    }
}

fn object_bounds(o: &SceneObject) -> (Vec3, Vec3) {
    let (lo, hi, h) = shape_footprint(&o.shape);
    let [sx, sy, sz] = o.transform.scale.map(f32::abs);
    let p = o.transform.position;
    (
        [p[0] + lo[0] * sx, p[1], p[2] + lo[1] * sz],
        [p[0] + hi[0] * sx, p[1] + h * sy, p[2] + hi[1] * sz],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ops(v: serde_json::Value) -> Vec<SceneOp> {
        serde_json::from_value(v).expect("valid ops")
    }

    #[test]
    fn parses_compact_json() {
        let o = ops(json!([
            {"op":"add","id":"a","shape":{"kind":"box","size":[1,2,3]},"position":[1,0,1],"color":"#f80"},
            {"op":"array","id":"city","shape":{"kind":"box","size":[1,1,1]},"count":[3,1,2],"spacing":[2,0,2],"heights":[1,3,2]},
            {"op":"light","id":"sun","kind":"sun","volumetric":true},
            {"op":"select","ids":["a"]},
            {"op":"camera","fit_all":true},
            {"op":"grid","size":20},
            {"op":"remove","tag":"x"},
            {"op":"clear"}
        ]));
        assert_eq!(o.len(), 8);
    }

    #[test]
    fn add_array_select_remove() {
        let mut s = SceneState::new();
        let sum = s.apply_all(
            &ops(json!([
                {"op":"add","id":"a","shape":{"kind":"box","size":[1,1,1]},"color":"orange"},
                {"op":"array","id":"city","shape":{"kind":"box","size":[1,1,1]},"count":[3,1,2],"spacing":[2,0,2],"heights":[1,3]},
            ])),
            1_000,
        );
        assert_eq!(sum.added, 7);
        assert!(sum.errors.is_empty(), "{:?}", sum.errors);
        assert_eq!(s.get("city/4").unwrap().transform.position, [2.0, 0.0, 2.0]);
        assert_eq!(s.get("city/1").unwrap().transform.scale[1], 3.0);
        // Staggered spawn times.
        assert!(s.get("city/5").unwrap().spawn_ms > s.get("a").unwrap().spawn_ms);

        let sum = s.apply_all(&ops(json!([{"op":"select","ids":["city"]}])), 2_000);
        assert!(sum.errors.is_empty());
        assert_eq!(s.selection().len(), 6);

        let sum = s.apply_all(&ops(json!([{"op":"remove","ids":["city"]}])), 3_000);
        assert_eq!(sum.removed, 6);
        assert_eq!(s.len(), 1);
        assert!(s.selection().is_empty());
        assert_eq!(s.get("a").map(|o| o.id.as_str()), Some("a"));
    }

    #[test]
    fn errors_do_not_abort_batch() {
        let mut s = SceneState::new();
        let sum = s.apply_all(
            &ops(json!([
                {"op":"update","id":"nope","color":"red"},
                {"op":"add","id":"b","shape":{"kind":"extrude","points":[[0,0],[1,0]],"height":2},"color":"not-a-colour"},
                {"op":"add","id":"c","shape":{"kind":"cylinder","radius":1,"height":2,"segments":1000}}
            ])),
            0,
        );
        assert_eq!(sum.added, 2);
        assert_eq!(sum.errors.len(), 3, "{:?}", sum.errors);
        // The extrude and the colour fell back to defaults; the unknown id was skipped.
        assert_eq!(sum.adjusted, 2, "{:?}", sum.errors);
        assert!(
            sum.errors
                .contains(&"unknown colour 'not-a-colour'; kept previous colour".to_owned()),
            "{:?}",
            sum.errors
        );
        match &s.get("c").unwrap().shape {
            Shape::Cylinder { segments, .. } => assert_eq!(*segments, Some(64)),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn clamps_non_finite_and_limits() {
        let mut s = SceneState::new();
        let op = SceneOp::Add(AddSpec {
            id: "n".into(),
            shape: Shape::Box {
                size: [f32::NAN, -2.0, f32::INFINITY],
            },
            position: Some([f32::INFINITY, 1.0e9, -1.0]),
            rotation: None,
            scale: Some([0.0, 1.0, f32::NAN]),
            tag: None,
            style: Style::default(),
        });
        s.apply_all(&[op], 0);
        let o = s.get("n").unwrap();
        assert!(
            o.transform
                .position
                .iter()
                .all(|c| c.is_finite() && c.abs() <= MAX_COORD)
        );
        assert!(o.transform.scale.iter().all(|c| c.is_finite() && *c != 0.0));
        let sum = s.apply_all(
            &ops(json!([{"op":"array","id":"big","shape":{"kind":"box","size":[1,1,1]},"count":[1000,1000,1],"spacing":[1,1,1]}])),
            0,
        );
        assert_eq!(sum.added, 0);
        assert_eq!(sum.errors.len(), 1);
    }

    #[test]
    fn colours() {
        assert_eq!(
            ColorSpec::Text("#fff".into()).to_rgba(),
            Some([1.0, 1.0, 1.0, 1.0])
        );
        assert_eq!(
            ColorSpec::Text("#00000080".into()).to_rgba().unwrap()[3],
            128.0 / 255.0
        );
        assert_eq!(
            ColorSpec::Rgb([2.0, -1.0, 0.5]).to_rgba(),
            Some([1.0, 0.0, 0.5, 1.0])
        );
        assert!(ColorSpec::Text("#12345".into()).to_rgba().is_none());
        assert!(ColorSpec::Text("Orange".into()).to_rgba().is_some());
    }

    #[test]
    fn bounds_and_clear() {
        let mut s = SceneState::new();
        assert!(s.bounds().is_none());
        s.apply_all(
            &ops(json!([
                {"op":"add","id":"a","shape":{"kind":"box","size":[2,4,2]},"position":[10,0,0]},
                {"op":"light","id":"l"},
                {"op":"camera","target":[0,0,0],"distance":5}
            ])),
            0,
        );
        let (lo, hi) = s.bounds().unwrap();
        assert_eq!(lo, [9.0, 0.0, -1.0]);
        assert_eq!(hi, [11.0, 4.0, 1.0]);
        let r = s.camera_hint().1;
        s.apply_all(&ops(json!([{"op":"clear"}])), 0);
        assert!(s.is_empty() && s.lights().is_empty() && s.camera_hint().0.is_none());
        assert_ne!(s.camera_hint().1, r);
    }

    #[test]
    fn ids_are_normalised_for_every_op() {
        let mut s = SceneState::new();
        let sum = s.apply_all(
            &ops(json!([
                {"op":"add","id":" a ","shape":{"kind":"box","size":[1,1,1]}},
                {"op":"update","id":"a  ","color":"red"},
                {"op":"select","ids":["  a"]},
            ])),
            0,
        );
        assert!(sum.errors.is_empty(), "{:?}", sum.errors);
        assert_eq!(sum.updated, 1);
        assert!(s.is_selected("a"));
        assert_eq!(s.selection(), ["a"]);
        let sum = s.apply_all(&ops(json!([{"op":"remove","ids":[" a"]}])), 0);
        assert!(sum.errors.is_empty(), "{:?}", sum.errors);
        assert_eq!(sum.removed, 1);
        assert!(s.is_empty() && !s.is_selected("a"));
        let sum = s.apply_all(&ops(json!([{"op":"remove","ids":["   "]}])), 0);
        assert_eq!(sum.errors.len(), 1);
    }

    #[test]
    fn array_membership_is_exact() {
        let mut s = SceneState::new();
        s.apply_all(
            &ops(json!([
                {"op":"add","id":"a/b","shape":{"kind":"box","size":[1,1,1]}},
                {"op":"array","id":"a/b","shape":{"kind":"box","size":[1,1,1]},"count":[2,1,1],"spacing":[1,0,0]},
                {"op":"array","id":"a","shape":{"kind":"box","size":[1,1,1]},"count":[3,1,1],"spacing":[1,0,0]},
            ])),
            0,
        );
        assert_eq!(s.len(), 6);
        // Replacing array "a" with a smaller one keeps "a/b" and the "a/b/<n>" instances.
        let sum = s.apply_all(
            &ops(json!([{"op":"array","id":"a","shape":{"kind":"box","size":[1,1,1]},"count":[1,1,1],"spacing":[1,0,0]}])),
            0,
        );
        assert!(sum.errors.is_empty(), "{:?}", sum.errors);
        let mut ids: Vec<&str> = s.objects().iter().map(|o| o.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["a/0", "a/b", "a/b/0", "a/b/1"]);
        // Selecting / removing the array "a" touches only its own instances.
        s.apply_all(&ops(json!([{"op":"select","ids":["a"]}])), 0);
        assert_eq!(s.selection(), ["a/0"]);
        let sum = s.apply_all(&ops(json!([{"op":"remove","ids":["a"]}])), 0);
        assert_eq!(sum.removed, 1);
        assert_eq!(s.len(), 3);
        assert!(s.get("a/b").is_some() && s.get("a/b/1").is_some());
    }

    /// A `remove` with `missing_ok` skips unknown ids without an error and still removes the
    /// ones there; the flag is left off the wire when unset.
    #[test]
    fn remove_missing_ok_is_silent() {
        let mut s = SceneState::new();
        s.apply_all(
            &ops(json!([{"op":"add","id":"x","shape":{"kind":"box","size":[1,1,1]}}])),
            0,
        );
        let sum = s.apply_all(
            &ops(json!([{"op":"remove","ids":["ghost","x"],"missing_ok":true}])),
            0,
        );
        assert!(sum.errors.is_empty(), "{:?}", sum.errors);
        assert_eq!((sum.removed, s.len()), (1, 0));
        let sum = s.apply_all(&ops(json!([{"op":"remove","ids":["ghost"]}])), 0);
        assert_eq!(sum.errors, ["remove: unknown id 'ghost'"]);
        let plain = SceneOp::Remove {
            ids: vec!["a".into()],
            tag: None,
            missing_ok: false,
        };
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            json!({"op":"remove","ids":["a"],"tag":null})
        );
    }

    #[test]
    fn remove_then_add_in_one_batch() {
        let mut s = SceneState::new();
        s.apply_all(
            &ops(json!([
                {"op":"add","id":"x","shape":{"kind":"box","size":[1,1,1]},"tag":"t"},
                {"op":"add","id":"y","shape":{"kind":"box","size":[1,1,1]},"tag":"t"},
                {"op":"add","id":"z","shape":{"kind":"box","size":[1,1,1]}},
            ])),
            0,
        );
        let sum = s.apply_all(
            &ops(json!([
                {"op":"remove","ids":["x"]},
                {"op":"update","id":"x","color":"red"},
                {"op":"add","id":"x","shape":{"kind":"box","size":[2,2,2]}},
                {"op":"remove","tag":"t"},
                {"op":"remove","ids":["x","x"]},
                {"op":"add","id":"w","shape":{"kind":"box","size":[1,1,1]},"tag":"t"},
                {"op":"remove","tag":"t"},
            ])),
            0,
        );
        // remove x, remove y (tag), remove the re-added x, remove w (tag).
        assert_eq!(sum.removed, 4, "{sum:?}");
        assert_eq!(sum.added, 2);
        assert_eq!(sum.errors, ["update: unknown id 'x'"]);
        assert_eq!(
            s.objects()
                .iter()
                .map(|o| o.id.as_str())
                .collect::<Vec<_>>(),
            ["z"]
        );
        assert_eq!(s.get("z").map(|o| o.id.as_str()), Some("z"));
    }

    #[test]
    fn large_batches_stay_linear() {
        let mut s = SceneState::new();
        let mut batch = Vec::new();
        for k in 0..2 {
            batch.push(
                json!({"op":"array","id":format!("city{k}"),"shape":{"kind":"box","size":[1,1,1]},
                "count":[100,1,200],"spacing":[1,0,1]}),
            );
        }
        let sum = s.apply_all(&ops(json!(batch)), 0);
        assert_eq!(sum.added, 40_000);

        // Selecting a whole array, then checking every object, is a set lookup per object.
        s.apply_all(&ops(json!([{"op":"select","ids":["city0"]}])), 0);
        let selected = s.objects().iter().filter(|o| s.is_selected(&o.id)).count();
        assert_eq!(selected, 20_000);

        // 2000 single-id removes in one batch: one compaction, not one rebuild per op.
        let removes: Vec<serde_json::Value> = (0..2000)
            .map(|i| json!({"op":"remove","ids":[format!("city1/{i}")]}))
            .collect();
        let start = std::time::Instant::now();
        let sum = s.apply_all(&ops(json!(removes)), 0);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(sum.removed, 2000);
        assert!(sum.errors.is_empty());
        assert_eq!(s.len(), 38_000);
        assert!(s.get("city1/1999").is_none() && s.get("city1/2000").is_some());
        // Index positions stay consistent after compaction.
        assert!(
            s.objects()
                .iter()
                .all(|o| s.get(&o.id).is_some_and(|g| g.id == o.id))
        );
        assert_eq!(s.selection().len(), 20_000);
    }

    #[test]
    fn spawn_time_saturates() {
        let mut s = SceneState::new();
        let sum = s.apply_all(
            &ops(json!([
                {"op":"array","id":"a","shape":{"kind":"box","size":[1,1,1]},"count":[3,1,1],"spacing":[1,0,0]},
            ])),
            u64::MAX - 1,
        );
        assert_eq!(sum.added, 3);
        assert_eq!(s.get("a/2").map(|o| o.spawn_ms), Some(u64::MAX));
    }
}
