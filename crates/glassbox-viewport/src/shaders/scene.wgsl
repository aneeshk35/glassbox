// GlassBox viewport: scene pass shaders (grid, instanced meshes, wire lines, selection mask,
// additive effects). Rendered into an sRGB offscreen target, so all colour math here is linear
// and outputs are premultiplied alpha.

struct Light {
    // xyz position, w kind (0 sun, 1 point, 2 spot)
    pos_kind: vec4<f32>,
    // xyz direction from the light toward the scene (unit), w falloff range
    dir_range: vec4<f32>,
    // linear rgb * intensity, w unused
    color: vec4<f32>,
};

struct Frame {
    view_proj: mat4x4<f32>,
    // xyz eye position, w = animation clock (seconds since upload base)
    eye: vec4<f32>,
    // xyz camera right, w = spawn duration (seconds)
    cam_right: vec4<f32>,
    // xyz camera up, w = spawn fade fraction
    cam_up: vec4<f32>,
    // linear background colour, a = 0 in HUD mode
    background: vec4<f32>,
    // fog start, fog end, max fog, enabled (0/1)
    fog: vec4<f32>,
    // grid half extent, minor spacing, fade distance, line width (px)
    grid: vec4<f32>,
    // hemisphere sky colour, w = ambient strength
    sky: vec4<f32>,
    // hemisphere ground colour, w = contact-shadow height
    ground: vec4<f32>,
    // selection tint colour (linear), w = tint amount
    select_color: vec4<f32>,
    // quality (0 low, 1 medium, 2 high), light count, animate (0/1), transparent background (0/1)
    params: vec4<u32>,
    lights: array<Light, 8>,
};

@group(0) @binding(0) var<uniform> frame: Frame;

const FLAG_SELECTED: u32 = 1u;
const FLAG_SPAWN_XZ: u32 = 2u;

// ---------------------------------------------------------------- helpers

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn quat_rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

fn ease_out_back(t: f32) -> f32 {
    let c1 = 1.70158;
    let c3 = c1 + 1.0;
    let u = t - 1.0;
    return 1.0 + c3 * u * u * u + c1 * u * u;
}

// Linear 0..1 progress of a spawn that started at `spawn` seconds.
fn spawn_t(spawn: f32) -> f32 {
    if frame.params.z == 0u {
        return 1.0;
    }
    return clamp((frame.eye.w - spawn) / max(frame.cam_right.w, 1e-3), 0.0, 1.0);
}

// Fog factor 0..1 for a world position.
fn fog_amount(world: vec3<f32>) -> f32 {
    if frame.fog.w < 0.5 {
        return 0.0;
    }
    let d = distance(world, frame.eye.xyz);
    let f = clamp((d - frame.fog.x) / max(frame.fog.y - frame.fog.x, 1e-3), 0.0, 1.0);
    return f * f * frame.fog.z;
}

// Applies fog to a premultiplied colour.
fn apply_fog(c: vec4<f32>, world: vec3<f32>) -> vec4<f32> {
    let f = fog_amount(world);
    if frame.params.w == 1u {
        // HUD mode: fade toward transparent.
        return c * (1.0 - f);
    }
    return vec4<f32>(mix(c.rgb, frame.background.rgb * c.a, f), c.a);
}

// 4x4 ordered-dither threshold in (0, 1).
fn bayer4(p: vec2<f32>) -> f32 {
    let x = u32(p.x) & 3u;
    let y = u32(p.y) & 3u;
    var m = array<f32, 16>(0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0);
    return (m[y * 4u + x] + 0.5) / 16.0;
}

// ---------------------------------------------------------------- grid

struct GridOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
};

@vertex
fn vs_grid(@builtin(vertex_index) vi: u32) -> GridOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let c = corners[vi] * frame.grid.x;
    let world = vec3<f32>(c.x, 0.0, c.y);
    var out: GridOut;
    out.world = world;
    out.clip = frame.view_proj * vec4<f32>(world, 1.0);
    return out;
}

// Anti-aliased line coverage for lines at integer values of `coord`.
fn grid_lines(coord: vec2<f32>, width: f32) -> f32 {
    let d = max(fwidth(coord), vec2<f32>(1e-6));
    let g = abs(fract(coord - 0.5) - 0.5) / d;
    let l = min(g.x, g.y);
    return 1.0 - clamp(l - (width - 1.0) * 0.5, 0.0, 1.0);
}

fn axis_line(v: f32, width: f32) -> f32 {
    let d = max(fwidth(v), 1e-6);
    return 1.0 - clamp(abs(v) / d - (width - 1.0) * 0.5, 0.0, 1.0);
}

@fragment
fn fs_grid(in: GridOut) -> @location(0) vec4<f32> {
    let spacing = max(frame.grid.y, 1e-4);
    let p = in.world.xz;
    let minor_coord = p / spacing;
    let major_coord = p / (spacing * 10.0);
    let w = frame.grid.w;
    // Derivatives first (uniform control flow).
    let minor_density = max(fwidth(minor_coord).x, fwidth(minor_coord).y);
    let major_density = max(fwidth(major_coord).x, fwidth(major_coord).y);
    var minor = grid_lines(minor_coord, w);
    var major = grid_lines(major_coord, w * 1.25);
    let ax_x = axis_line(p.y, w * 1.6); // the X axis is the line z = 0
    let ax_z = axis_line(p.x, w * 1.6); // the Z axis is the line x = 0
    // Fade out lines once they get denser than a few pixels apart (avoids moire).
    minor *= 1.0 - smoothstep(0.15, 0.45, minor_density);
    major *= 1.0 - smoothstep(0.2, 0.5, major_density);

    let dist = distance(in.world, frame.eye.xyz);
    let fade_d = 1.0 - smoothstep(frame.grid.z * 0.35, frame.grid.z, dist);
    let edge = max(abs(p.x), abs(p.y));
    let fade_e = 1.0 - smoothstep(frame.grid.x * 0.75, frame.grid.x, edge);
    // Lines seen at grazing angles get faint rather than aliasing.
    let view_dir = normalize(frame.eye.xyz - in.world);
    let fade_a = smoothstep(0.02, 0.2, abs(view_dir.y));
    let fade = fade_d * fade_e * mix(0.35, 1.0, fade_a);

    // Lines lighten a dark background and darken a light one (linear luminance above ~0.18 is
    // light; the HUD's transparent background counts as dark).
    let light_bg = dot(frame.background.rgb, vec3<f32>(0.2126, 0.7152, 0.0722)) > 0.18;
    let minor_c = select(vec3<f32>(0.030, 0.032, 0.037), vec3<f32>(0.55, 0.58, 0.63), light_bg);
    let major_c = select(vec3<f32>(0.052, 0.056, 0.064), vec3<f32>(0.42, 0.45, 0.50), light_bg);
    let x_axis_c = vec3<f32>(0.62, 0.07, 0.09);
    let z_axis_c = vec3<f32>(0.10, 0.25, 0.68);

    var col = vec4<f32>(0.0);
    col = mix(col, vec4<f32>(minor_c, 1.0) * 0.7, minor);
    col = mix(col, vec4<f32>(major_c, 1.0) * 0.9, major);
    col = mix(col, vec4<f32>(x_axis_c, 1.0), ax_x);
    col = mix(col, vec4<f32>(z_axis_c, 1.0), ax_z);
    // In HUD mode keep the grid fainter so it does not fight what is behind the window.
    let hud = select(1.0, 0.6, frame.params.w == 1u);
    return col * fade * hud;
}

// ---------------------------------------------------------------- meshes

struct MeshIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) i_pos_spawn: vec4<f32>,
    @location(3) i_scale_emissive: vec4<f32>,
    @location(4) i_rotation: vec4<f32>,
    @location(5) i_color: vec4<f32>,
    @location(6) i_flags: u32,
};

struct MeshOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    // linear rgb, alpha = opacity * spawn fade
    @location(2) color: vec4<f32>,
    // x emissive, y spawn flash, z local height fraction, w spawn fade
    @location(3) extra: vec4<f32>,
    @location(4) @interpolate(flat) flags: u32,
};

@vertex
fn vs_mesh(in: MeshIn) -> MeshOut {
    let t = spawn_t(in.i_pos_spawn.w);
    let e = ease_out_back(t);
    let base_scale = in.i_scale_emissive.xyz;
    var s = base_scale;
    if (in.i_flags & FLAG_SPAWN_XZ) != 0u {
        s = vec3<f32>(s.x * e, s.y, s.z * e);
    } else {
        s = vec3<f32>(s.x, s.y * e, s.z);
    }
    let local = in.position * s;
    let world = in.i_pos_spawn.xyz + quat_rotate(in.i_rotation, local);
    // Normal matrix of R*S is R*S^-1 (S diagonal); use the settled scale so normals stay sane
    // while the object is squashed during spawn.
    let n = quat_rotate(in.i_rotation, in.normal / base_scale);

    var out: MeshOut;
    out.clip = frame.view_proj * vec4<f32>(world, 1.0);
    out.world = world;
    out.normal = n;
    let fade_frac = max(frame.cam_up.w, 1e-3);
    let x = clamp(t / fade_frac, 0.0, 1.0);
    let fade = x * x * (3.0 - 2.0 * x);
    out.color = vec4<f32>(srgb_to_linear(in.i_color.rgb), in.i_color.a * fade);
    out.extra = vec4<f32>(in.i_scale_emissive.w, (1.0 - t) * 0.55, in.position.y, fade);
    out.flags = in.i_flags;
    return out;
}

fn shade(in: MeshOut) -> vec3<f32> {
    let albedo = in.color.rgb;
    var n = normalize(in.normal);
    let v = normalize(frame.eye.xyz - in.world);
    if dot(n, v) < 0.0 {
        n = -n;
    }
    var c = vec3<f32>(0.0);
    let quality = frame.params.x;
    if quality == 0u {
        // Low: flat colour with a fixed key light.
        let l = normalize(vec3<f32>(0.45, 0.85, 0.30));
        c = albedo * (0.38 + 0.62 * max(dot(n, l), 0.0));
    } else {
        let hemi = mix(frame.ground.rgb, frame.sky.rgb, n.y * 0.5 + 0.5) * frame.sky.w;
        c = albedo * hemi;
        let count = min(frame.params.y, 8u);
        for (var i = 0u; i < count; i = i + 1u) {
            let light = frame.lights[i];
            let kind = light.pos_kind.w;
            var l = -light.dir_range.xyz;
            var atten = 1.0;
            if kind > 0.5 {
                let to_light = light.pos_kind.xyz - in.world;
                let d = max(length(to_light), 1e-4);
                l = to_light / d;
                let r = max(light.dir_range.w, 1e-3);
                atten = r * r / (r * r + d * d);
                if kind > 1.5 {
                    let cos_a = dot(-l, light.dir_range.xyz);
                    atten = atten * smoothstep(0.82, 0.93, cos_a);
                }
            }
            let ndl = max(dot(n, l), 0.0);
            let h = normalize(l + v);
            let spec = pow(max(dot(n, h), 0.0), 48.0) * 0.16 * ndl;
            c = c + (albedo * ndl + vec3<f32>(spec)) * light.color.rgb * atten;
        }
        // Cheap contact darkening near the ground plane (not real AO).
        let ao_h = max(frame.ground.w, 1e-3);
        let ao = mix(0.62, 1.0, smoothstep(0.0, ao_h, in.world.y));
        c = c * ao;
    }
    // Emissive self-illumination and the brief spawn flash.
    c = c + albedo * in.extra.x * 0.9 + vec3<f32>(in.extra.y * 0.35);
    if (in.flags & FLAG_SELECTED) != 0u {
        c = mix(c, frame.select_color.rgb, frame.select_color.w);
    }
    return c;
}

@fragment
fn fs_opaque(in: MeshOut) -> @location(0) vec4<f32> {
    // Fade-in via ordered dithering so opaque geometry keeps depth writes.
    if in.color.a < 0.999 && in.color.a < bayer4(in.clip.xy) {
        discard;
    }
    // Clamp before fog/premultiplication so HUD output stays valid premultiplied alpha.
    let rgb = min(shade(in), vec3<f32>(1.0));
    return apply_fog(vec4<f32>(rgb, 1.0), in.world);
}

@fragment
fn fs_transparent(in: MeshOut) -> @location(0) vec4<f32> {
    // Clamp before fog/premultiplication so HUD output stays valid premultiplied alpha.
    let rgb = min(shade(in), vec3<f32>(1.0));
    let a = clamp(in.color.a, 0.0, 1.0);
    return apply_fog(vec4<f32>(rgb * a, a), in.world);
}

@fragment
fn fs_line(in: MeshOut) -> @location(0) vec4<f32> {
    var rgb = in.color.rgb * 1.15 + in.color.rgb * in.extra.x * 0.9;
    if (in.flags & FLAG_SELECTED) != 0u {
        rgb = frame.select_color.rgb;
    }
    rgb = min(rgb, vec3<f32>(1.0));
    let a = clamp(max(in.color.a, 0.05), 0.0, 1.0);
    return apply_fog(vec4<f32>(rgb * a, a), in.world);
}

@fragment
fn fs_mask(in: MeshOut) -> @location(0) vec4<f32> {
    if in.extra.w < 0.5 {
        discard;
    }
    return vec4<f32>(1.0);
}

// ---------------------------------------------------------------- additive effects

struct FxIn {
    // xyz start / centre, w start width / radius
    @location(0) a: vec4<f32>,
    // xyz end, w end width
    @location(1) b: vec4<f32>,
    // linear rgb, a = strength
    @location(2) color: vec4<f32>,
    // x kind (0 sprite, 1 shaft), y fade-in length, z fade-out start, w unused
    @location(3) mode: vec4<f32>,
};

struct FxOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) mode: vec4<f32>,
};

@vertex
fn vs_fx(@builtin(vertex_index) vi: u32, in: FxIn) -> FxOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let c = corners[vi];
    var world: vec3<f32>;
    var color = in.color;
    if in.mode.x < 0.5 {
        let v = c.y * 2.0 - 1.0;
        world = in.a.xyz + (frame.cam_right.xyz * c.x + frame.cam_up.xyz * v) * in.a.w;
    } else {
        let p = mix(in.a.xyz, in.b.xyz, c.y);
        let w = mix(in.a.w, in.b.w, c.y);
        let axis_v = in.b.xyz - in.a.xyz;
        let axis = axis_v / max(length(axis_v), 1e-5);
        let to_eye = normalize(frame.eye.xyz - p);
        var side = cross(axis, to_eye);
        let sl = length(side);
        if sl < 1e-4 {
            side = frame.cam_right.xyz;
        } else {
            side = side / sl;
        }
        world = p + side * c.x * w;
        // Fade when looking straight down the shaft, where the billboard degenerates.
        color = vec4<f32>(color.rgb, color.a * smoothstep(0.05, 0.4, sl));
    }
    var out: FxOut;
    out.clip = frame.view_proj * vec4<f32>(world, 1.0);
    out.uv = c;
    out.color = color;
    out.mode = in.mode;
    return out;
}

@fragment
fn fs_fx(in: FxOut) -> @location(0) vec4<f32> {
    var k = 0.0;
    if in.mode.x < 0.5 {
        let v = vec2<f32>(in.uv.x, in.uv.y * 2.0 - 1.0);
        let r2 = dot(v, v);
        k = pow(max(1.0 - r2, 0.0), 2.2);
    } else {
        let across = exp(-in.uv.x * in.uv.x * 3.0) * (1.0 - in.uv.x * in.uv.x);
        let along = smoothstep(0.0, max(in.mode.y, 1e-3), in.uv.y)
            * (1.0 - smoothstep(in.mode.z, 1.0, in.uv.y));
        k = across * along;
    }
    let hud = select(1.0, 0.7, frame.params.w == 1u);
    // Additive: rgb only, alpha untouched (blend state keeps destination alpha).
    return vec4<f32>(in.color.rgb * in.color.a * k * hud, 0.0);
}
