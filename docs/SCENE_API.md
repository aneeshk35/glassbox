# Scene API (`scene_apply`)

Claude builds 3D scenes in the GlassBox viewport by calling the `scene_apply` MCP tool with a
batch of operations:

```json
{"ops": [ {"op": "add", ...}, {"op": "array", ...}, {"op": "camera", "fit_all": true} ]}
```

The schema lives in `glassbox_core::scene` (types and limits) and `glassbox_core::mcp_tools`
(the JSON Schema Claude sees). Ops are applied in order.

Two kinds of problems are handled differently:

- **The batch does not parse** (an unknown `op`, a missing required field such as an `add`
  without `shape` or a `select` without `ids`, or a wrong type): **nothing in the call is
  applied**. The result has `isError: true`, names the first bad op and ends with a short example
  of a valid call, e.g.
  ``Invalid scene_apply arguments: ops[3] (op "add"): missing field `shape`. Example: ...``.
  A call with more than 2,000 ops is rejected the same way, with
  `Invalid scene_apply arguments: 2500 ops exceeds the limit of 2000 per call; split the batch`.
- **An op parses but cannot be applied as given** (unknown id, unknown colour, too many lights,
  object limit, out-of-range number): that op is skipped or clamped and the rest of the batch
  still applies. The result is a line of text with the counts and up to 12 errors:

```text
Scene updated: 26 added, 1 updated, 0 removed (42 objects). Errors: update: unknown id 'tower-9'.
Shown live in the user's GlassBox viewport.
```

Unknown extra fields inside an op are ignored.

`glassbox-mcp` keeps its own copy of the scene. If the app is not running (or restarts), the
scene is still built and is sent to the app as a snapshot on the next GlassBox tool call after
the app is reachable again. The snapshot replaces only this chat's objects; objects another chat
built stay.

## Conventions

- Units are metres; **y is up**. The ground is y = 0.
- Every shape **sits on y = 0 at its `position`** and extends upward: `position` is the centre of
  its footprint, not its centre of mass. To stack, set `position[1]` to the height below.
- `rotation` is in degrees `[x, y, z]`; `scale` multiplies the shape.
- Ids are 1..=128 characters. Adding an existing id replaces that object.
- New objects animate in: objects of one batch spawn 18 ms apart (at most 2 s per batch), so a
  city visibly rises block by block.

## Colours

`color` accepts:

- `"#rgb"`, `"#rgba"`, `"#rrggbb"`, `"#rrggbbaa"`
- a name: `white black gray grey lightgray darkgray red green blue yellow orange purple pink
  cyan teal brown sand glass concrete grass water`
- `[r, g, b]` or `[r, g, b, a]` in 0..1 sRGB

Style fields shared by `add`, `update` and `array`:

| Field | Range | Default |
|---|---|---|
| `color` | see above | light grey |
| `opacity` | 0.05..1 | 1 |
| `emissive` | glow 0..4 | 0 |
| `wireframe` | bool | false |

## Shapes

| Shape | JSON | Notes |
|---|---|---|
| Box | `{"kind": "box", "size": [w, h, d]}` | |
| Extrusion | `{"kind": "extrude", "points": [[x, z], ...], "height": h}` | Polygon in the x/z plane, counter-clockwise, no self-intersections, 3..256 points (local coordinates, offset by `position`) |
| Cylinder | `{"kind": "cylinder", "radius": r, "height": h, "segments": n}` | `segments` 3..64, default 24 |
| Plane | `{"kind": "plane", "size": [w, d]}` | Flat ground |

Non-finite sizes (NaN, infinity) fall back to defaults (box and extrusion 1, cylinder radius
0.5, plane 10). Negative sizes are used as their absolute value and are clamped to at least
0.001, so a size of 0 gives an invisible sliver, not a default.

## Operations

### `add`

```json
{"op": "add", "id": "hq", "shape": {"kind": "box", "size": [8, 30, 8]},
 "position": [0, 0, 0], "rotation": [0, 15, 0], "scale": [1, 1, 1],
 "color": "#9ad1ff", "opacity": 0.9, "emissive": 0.2, "tag": "downtown"}
```

Only `id` and `shape` are required.

### `update`

Changes only the fields given. Unknown ids are reported as errors. `update` takes exactly one
object id: an array id (`downtown`) is not expanded, so update instances one by one
(`downtown/5`) or re-send the `array`.

```json
{"op": "update", "id": "hq", "scale": [1, 1.2, 1], "color": "orange", "emissive": 0.5}
```

### `array`

Places `count = [nx, ny, nz]` instances of one shape on a grid, starting at `origin` and stepping
by `spacing`. Instance ids are `<id>/0`, `<id>/1`, ... (x fastest, then z, then y). This is the
token-efficient way to build cities, forests, crowds or bar charts. Re-sending an array with the
same id replaces all of its instances.

| Field | Meaning |
|---|---|
| `heights` | Per-instance **y-scale** (cycled). With a box of height 1, these are the building heights. |
| `colors` | Per-instance colours (cycled). |
| style fields | Applied to every instance (`colors` overrides `color`). |

```json
{"op": "array", "id": "downtown", "shape": {"kind": "box", "size": [5, 1, 5]},
 "count": [4, 1, 4], "spacing": [8, 0, 8], "origin": [-38, 0, -38],
 "heights": [6, 14, 9, 22, 4, 30, 12, 8, 16, 5, 11, 26, 7, 13, 19, 10],
 "colors": ["#e9c46a", "#f4a261", "#e76f51"], "tag": "towers"}
```

At most 20,000 instances per array.

### `remove`

Removes by id and/or by tag. An array id removes all of its instances.

```json
{"op": "remove", "ids": ["hq", "downtown"]}
{"op": "remove", "tag": "towers"}
```

### `select`

Highlights objects with the orange selection outline. An array id selects all its instances;
an empty list clears the selection.

```json
{"op": "select", "ids": ["downtown/5"]}
```

### `clear`

Removes all objects and lights and resets the camera hint.

```json
{"op": "clear"}
```

### `light`

Adds or replaces a light (at most 8).

| Field | Meaning | Default |
|---|---|---|
| `kind` | `sun` (directional), `point`, `spot` | `sun` |
| `position` | for point/spot lights | `[10, 20, 10]` |
| `direction` | for sun/spot, from the light toward the scene | `[-0.4, -1, -0.3]` |
| `color` | colour | warm white |
| `intensity` | 0..10 | 1 |
| `volumetric` | light shafts / glow (High quality tier only) | false |

```json
{"op": "light", "id": "sun", "kind": "sun", "direction": [0.55, -0.7, 0.45],
 "color": "#ffd7a0", "intensity": 2.5, "volumetric": true}
```

### `camera`

A framing hint; the viewport eases toward it unless the user is orbiting.

```json
{"op": "camera", "target": [0, 0, 0], "distance": 150, "yaw_deg": 30, "pitch_deg": 38}
{"op": "camera", "fit_all": true}
```

`pitch_deg` is clamped to -89..89; `distance` to 0.5..200,000. `fit_all` frames everything and
ignores the other fields.

### `grid`

```json
{"op": "grid", "size": 60, "spacing": 4, "visible": true}
```

`size` is the half-extent (1..10,000), `spacing` the distance between minor lines (0.01..1,000).

## Limits

From `glassbox_core::scene` and `glassbox_core::mcp_tools`:

| Limit | Value |
|---|---|
| Objects in a scene | 100,000 (`MAX_OBJECTS`) |
| Instances per `array` | 20,000 (`MAX_ARRAY_INSTANCES`) |
| Extrusion points | 256 (`MAX_EXTRUDE_POINTS`) |
| Lights | 8 (`MAX_LIGHTS`) |
| Coordinates | clamped to +/-100,000 (`MAX_COORD`) |
| Ops per `scene_apply` call | 2,000 (`MAX_SCENE_OPS`) |
| Spawn stagger | 18 ms per object, at most 2,000 ms per batch |

## Tips for token-efficient scenes

Every op is output tokens Claude has to generate, so:

1. **Use `array` for anything repetitive.** One `array` of 400 towers with a `heights` list is a
   few hundred tokens; 400 `add` ops would be tens of thousands.
2. **Build in a few batches**, not one huge call and not one call per object: 3-8 calls of
   related ops (ground, district A, district B, landmarks, lights, camera) look great because each
   batch animates in, and keep each call small.
3. **Use tags** (`"tag": "towers"`) so removing a group later is one `{"op": "remove", "tag":
   "towers"}`. (Tags work with `remove` only; to restyle a group, re-send its `array`.)
4. **Prefer named colours and short ids.** `"glass"` beats `[0.588, 0.784, 0.902]`.
5. **Let the viewport frame the result**: end with `{"op": "camera", "fit_all": true}` instead of
   computing a camera position.
6. **Round numbers.** One decimal is plenty at city scale.
7. `status_note` is optional and also costs tokens; use it for the occasional milestone.

## A complete example

The `glassbox demo --scenario city` command sends this kind of sequence (abridged):

```json
{"ops": [
  {"op": "clear"},
  {"op": "grid", "size": 60, "spacing": 4},
  {"op": "add", "id": "ground", "shape": {"kind": "plane", "size": [96, 96]}, "color": "#1b2230"},
  {"op": "add", "id": "road-x", "shape": {"kind": "box", "size": [96, 0.06, 5]}, "color": "#2c3442"},
  {"op": "add", "id": "park", "shape": {"kind": "box", "size": [26, 0.15, 18]}, "position": [-24, 0, 33], "color": "grass"}
]}
{"ops": [
  {"op": "array", "id": "downtown", "shape": {"kind": "box", "size": [5, 1, 5]},
   "count": [4, 1, 4], "spacing": [8, 0, 8], "origin": [-38, 0, -38],
   "heights": [6, 14, 9, 22, 4, 30, 12, 8], "colors": ["#e9c46a", "#f4a261", "#e76f51"]}
]}
{"ops": [
  {"op": "add", "id": "l-block", "shape": {"kind": "extrude",
   "points": [[0, 0], [16, 0], [16, 6], [6, 6], [6, 16], [0, 16]], "height": 14},
   "position": [10, 0, 10], "color": "concrete"},
  {"op": "add", "id": "landmark", "shape": {"kind": "cylinder", "radius": 4, "height": 46, "segments": 40},
   "position": [32, 0, 30], "color": "#9ad1ff", "emissive": 0.25, "opacity": 0.9}
]}
{"ops": [
  {"op": "light", "id": "sun", "kind": "sun", "direction": [0.55, -0.7, 0.45], "intensity": 2.5, "volumetric": true},
  {"op": "select", "ids": ["downtown/5"]},
  {"op": "camera", "fit_all": true}
]}
```
