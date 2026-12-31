// The toy town: clay, sea, and soft lights. Colours are written as finished sRGB.

struct Scene {
    view: mat4x4<f32>,
    light: mat4x4<f32>,
    sun: vec4<f32>,        // towards the sun; its power
    sun_col: vec4<f32>,
    up: vec4<f32>,         // light from the sky; its power
    down: vec4<f32>,       // light from the ground
    outage: vec4<f32>,     // where the power is out: x, z, reach, how much
    lamp_at: array<vec4<f32>, 6>,   // place, power
    lamp_col: array<vec4<f32>, 6>,  // colour, reach
    isles: array<vec4<f32>, 8>,
    deep: vec4<f32>,
    near: vec4<f32>,
    low: vec4<f32>,
    sea: vec4<f32>,        // time, night, needs you, where the sun is
    size: vec4<f32>,       // width, height, mirror picture there, waves
    misc: vec4<f32>,       // flag time, drawing the mirror picture, small light size, ice
};

@group(0) @binding(0) var<uniform> g: Scene;
@group(1) @binding(0) var shadow_map: texture_depth_2d;
@group(1) @binding(1) var shadow_cmp: sampler_comparison;
@group(1) @binding(2) var mirror_map: texture_2d<f32>;
@group(1) @binding(3) var smooth_map: sampler;

fn to_lin(c: vec3<f32>) -> vec3<f32> {
    return mix(c / 12.92, pow((c + vec3(0.055)) / 1.055, vec3(2.4)), step(vec3(0.04045), c));
}
fn to_srgb(c0: vec3<f32>) -> vec3<f32> {
    let c = clamp(c0, vec3(0.0), vec3(1.0));
    return mix(c * 12.92, 1.055 * pow(max(c, vec3(1.0e-5)), vec3(1.0 / 2.4)) - vec3(0.055), step(vec3(0.0031308), c));
}
// Whole numbers in, so that a corner two cells share is the same from both sides.
fn scatter(x: i32, y: i32, z: i32) -> f32 {
    var h = u32(x) * 374761393u + u32(y) * 668265263u + u32(z) * 2147483647u;
    h = (h ^ (h >> 13u)) * 1274126177u;
    h = h ^ (h >> 16u);
    return f32(h & 65535u) / 65535.0;
}
fn hash3(p: vec3<f32>) -> f32 {
    return scatter(i32(p.x), i32(p.y), i32(p.z));
}
fn noise3(x: vec3<f32>) -> f32 {
    let i = floor(x);
    var f = fract(x);
    f = f * f * (3.0 - 2.0 * f);
    let e = vec2(0.0, 1.0);
    return mix(mix(mix(hash3(i), hash3(i + e.yxx), f.x), mix(hash3(i + e.xyx), hash3(i + e.yyx), f.x), f.y),
               mix(mix(hash3(i + e.xxy), hash3(i + e.yxy), f.x), mix(hash3(i + e.xyy), hash3(i + e.yyy), f.x), f.y), f.z);
}

struct VIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) r0: vec4<f32>,
    @location(4) r1: vec4<f32>,
    @location(5) r2: vec4<f32>,
    @location(6) tint: vec4<f32>,
};
struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) tint: vec4<f32>,
    @location(4) extra: vec3<f32>,   // material, and the place on the flag
};

fn wave(p: vec3<f32>) -> vec4<f32> {
    let k = p.x / 5.4;
    let a = p.x * 2.1 - g.misc.x * 5.5;
    return vec4(p.x, p.y + sin(a * 0.6 + 0.6) * 0.14 * k, p.z + sin(a) * 0.42 * k, cos(a) * k);
}

@vertex
fn clay_v(v: VIn) -> VOut {
    var o: VOut;
    let m = floor(v.color.w * 255.0 + 0.5);
    var p = v.pos;
    var tint = v.tint;
    if (m > 3.5) {
        let w = wave(p);
        p = w.xyz;
        tint = vec4(tint.xyz, w.w);
    }
    let q = vec4(p, 1.0);
    o.world = vec3(dot(v.r0, q), dot(v.r1, q), dot(v.r2, q));
    o.normal = vec3(dot(v.r0.xyz, v.normal.xyz), dot(v.r1.xyz, v.normal.xyz), dot(v.r2.xyz, v.normal.xyz));
    o.color = to_lin(v.color.xyz);
    o.tint = tint;
    o.extra = vec3(m, v.pos.x, v.pos.y);
    o.clip = g.view * vec4(o.world, 1.0);
    return o;
}

@vertex
fn shadow_v(v: VIn) -> @builtin(position) vec4<f32> {
    var p = v.pos;
    if (v.color.w * 255.0 > 3.5) { p = wave(p).xyz; }
    let q = vec4(p, 1.0);
    return g.light * vec4(dot(v.r0, q), dot(v.r1, q), dot(v.r2, q), 1.0);
}

fn sunlight(world: vec3<f32>, n: vec3<f32>) -> f32 {
    let q = g.light * vec4(world + n * 0.055, 1.0);
    let uv = vec2(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5);
    if (uv.x < 0.0 || uv.y < 0.0 || uv.x > 1.0 || uv.y > 1.0 || q.z > 1.0) { return 1.0; }
    let px = 1.0 / vec2<f32>(textureDimensions(shadow_map));
    let d = q.z - 0.0012;
    var s = 0.0;
    for (var x = -1; x <= 1; x = x + 1) {
        for (var y = -1; y <= 1; y = y + 1) {
            s = s + textureSampleCompareLevel(shadow_map, shadow_cmp, uv + vec2(f32(x), f32(y)) * px * 1.15, d);
        }
    }
    return s / 9.0;
}

@fragment
fn clay_f(i: VOut) -> @location(0) vec4<f32> {
    let m = i.extra.x;
    if (g.misc.y > 0.5 && i.world.y < -0.02) { discard; }
    if (m > 2.5 && m < 3.5) {
        return vec4(to_srgb(i.color * i.tint.xyz), 1.0);
    }
    if (m > 3.5) {
        // The flag: one colour, and a mark you cannot miss.
        let d = vec2(i.extra.y - 2.7, i.extra.z);
        var c = i.color * (1.0 + 0.2 * i.tint.w);
        let soft = 1.0 / max(g.view[0][0] * g.size.x * 0.5, 1.0);
        let bar_d = max(abs(d.x) - 0.17 - 0.05 * smoothstep(-0.3, 1.1, d.y), abs(d.y - 0.435) - 0.685);
        let bar = smoothstep(soft, -soft, bar_d);
        let dot_ = smoothstep(soft, -soft, length(d - vec2(0.0, -0.8)) - 0.29);
        c = mix(c, vec3(1.0, 0.97, 0.93) * (0.95 + 0.06 * i.tint.w), max(bar, dot_));
        return vec4(to_srgb(c), 1.0);
    }
    var albedo = i.color;
    if (m > 1.5) { albedo = albedo * i.tint.xyz; }
    let na = noise3(i.world * 2.3);
    let nb = noise3(i.world * 9.0);
    var glow = vec3(0.0);
    let glass = m > 0.5 && m < 1.5;
    var n = normalize(i.normal);
    if (glass) {
        let lit = i.tint.w;
        albedo = mix(vec3(0.065, 0.115, 0.15), vec3(0.9, 0.55, 0.18), lit * 0.8);
        glow = vec3(1.0, 0.445, 0.05) * lit * 1.15;
    } else {
        albedo = albedo * (0.93 + 0.1 * na + 0.05 * nb);
        n = normalize(n + (vec3(nb, noise3(i.world * 9.0 + 40.0), noise3(i.world * 9.0 + 80.0)) - 0.5) * 0.12);
    }
    let out_ = g.outage.w * smoothstep(1.12, 0.8, length(i.world.xz - g.outage.xy) / max(g.outage.z, 0.1));
    albedo = albedo * mix(vec3(1.0), vec3(0.36, 0.27, 0.3), out_);
    let facing = max(dot(n, g.sun.xyz), 0.0);
    var s = 0.0;
    if (facing > 0.0) { s = sunlight(i.world, normalize(i.normal)); }
    var light = g.sun_col.xyz * g.sun.w * facing * s;
    light = light + mix(g.down.xyz, g.up.xyz, n.y * 0.5 + 0.5) * g.up.w;
    for (var k = 0; k < 6; k = k + 1) {
        let at = g.lamp_at[k];
        if (at.w <= 0.0) { continue; }
        let to = at.xyz - i.world;
        let l = length(to);
        let near = clamp(1.0 - l / g.lamp_col[k].w, 0.0, 1.0);
        light = light + g.lamp_col[k].xyz * at.w * pow(near, 1.6) * max(dot(n, to / max(l, 0.01)), 0.0);
    }
    // A soft shine on the edges that face the sun and the viewer.
    let view = vec3(0.0, 0.5299, 0.848);
    let h = normalize(g.sun.xyz + view);
    let shine = pow(max(dot(n, h), 0.0), select(14.0, 60.0, glass)) * select(0.07, 0.6, glass);
    var c = albedo * light + glow + g.sun_col.xyz * g.sun.w * s * shine;
    // Darker where a thing meets the ground.
    c = c * (0.86 + 0.14 * smoothstep(0.0, 0.5, i.world.y - 0.1));
    // Far things pale a little into the horizon.
    let far = smoothstep(-4.0, -15.0, i.world.z) * 0.14;
    c = mix(c, to_lin(g.low.xyz), far);
    return vec4(to_srgb(c), 1.0);
}

struct SeaOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) q: vec2<f32>,
};

@vertex
fn sea_v(@builtin(vertex_index) i: u32) -> SeaOut {
    var o: SeaOut;
    let x = select(-75.0, 75.0, i == 1u || i == 2u || i == 4u);
    let z = select(-11.4, 60.0, i == 2u || i == 4u || i == 5u);
    o.q = vec2(x, z);
    o.clip = g.view * vec4(x, 0.0, z, 1.0);
    return o;
}

fn hash2(p: vec2<f32>) -> f32 {
    return scatter(i32(p.x), i32(p.y), 7);
}
fn noise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    var f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash2(i), hash2(i + vec2(1.0, 0.0)), f.x), mix(hash2(i + vec2(0.0, 1.0)), hash2(i + vec2(1.0, 1.0)), f.x), f.y);
}

@fragment
fn sea_f(i: SeaOut) -> @location(0) vec4<f32> {
    let q = i.q;
    let time = g.sea.x;
    let night = g.sea.y;
    let waves = g.size.w;
    var d = 1000.0;
    for (var k = 0; k < 8; k = k + 1) {
        let isle = g.isles[k];
        if (isle.z <= 0.05) { continue; }
        let e = q - isle.xy;
        d = min(d, (length(e / isle.zw) - 1.0) * min(isle.z, isle.w));
    }
    let w = noise2(q * 0.7 + vec2(time * 0.12, -time * 0.08));
    let w2 = noise2(q * vec2(1.2, 2.6) + vec2(-time * 0.2, time * 0.15));
    var c = mix(g.near.xyz, g.deep.xyz, smoothstep(-0.1, 3.4, d + w * 1.1 - 0.4));
    c = c * (0.96 + 0.07 * w2);
    let hz = smoothstep(-5.0, -11.4, q.y);
    c = mix(c, g.low.xyz, hz * 0.62);
    // Small strokes of white on the open water.
    let gp = vec2(q.x * 0.42 + noise2(q * 0.3) * 0.9, q.y * 0.95 + noise2(q * 0.5 + 7.0) * 0.5);
    let row = floor(gp.y);
    let x = gp.x + hash2(vec2(row, 3.0)) * 7.0 + time * 0.035 * (hash2(vec2(row, 9.0)) - 0.3);
    let f = fract(x) - 0.5;
    let y = fract(gp.y) - 0.5 + 0.16 * cos(f * 9.0);
    let st = smoothstep(0.085, 0.035, abs(y)) * smoothstep(0.3, 0.18, abs(f)) * step(0.5, hash2(vec2(row, floor(x)))) * smoothstep(0.7, 1.6, d);
    c = c + st * waves * mix(vec3(0.13), g.low.xyz * 0.14, night);
    // Foam along the shores.
    let r1 = 0.16 + 0.07 * sin(time * 0.9 + w * 7.0);
    let r2 = 0.62 + 0.16 * sin(time * 0.55 + w * 5.0);
    var foam = smoothstep(0.13, 0.07, abs(d - r1)) * 0.85 + waves * smoothstep(0.06, 0.03, abs(d - r2)) * step(0.42, noise2(q * 1.7 + 3.0)) * 0.55;
    foam = clamp(foam, 0.0, 1.0);
    c = mix(c, mix(vec3(1.0, 0.985, 0.94), vec3(0.5, 0.68, 0.74), night), foam * mix(0.9, 0.5, night));
    // The town upside down.
    if (g.size.z > 0.5) {
        let s = i.clip.xy / g.size.xy;
        let far = 0.25 + 0.75 * waves;
        let o = vec2((w2 - 0.5) * 0.012 + (noise2(q * vec2(2.0, 7.0) + time * 0.4) - 0.5) * 0.010, 0.0) * far;
        var r = vec4(0.0);
        for (var k = 0; k < 5; k = k + 1) {
            r = r + textureSampleLevel(mirror_map, smooth_map, s + o * (1.0 + f32(k) * 0.5) + vec2(0.0, (f32(k) - 2.0) * 0.0055 * far), 0.0);
        }
        r = r / 5.0;
        let much = mix(mix(0.42, 0.27, waves), 0.5, night);
        c = mix(c * (1.0 - r.w * 0.12), r.xyz / max(r.w, 0.001), r.w * much * (1.0 - foam * 0.5));
        c = c + r.xyz * night * 0.35;
    } else {
        // Without a mirror picture: a shade under the shores.
        c = c * (1.0 - 0.16 * smoothstep(1.5, 0.1, d) * smoothstep(-0.2, 0.4, w2));
    }
    // The sun's glitter.
    let col = exp(-pow((q.x - g.sea.w) * 0.55, 2.0));
    let gl = smoothstep(0.66, 0.8, noise2(q * vec2(1.1, 5.0) + vec2(time * 0.3, time * 0.5)));
    c = c + g.low.xyz * gl * col * mix(0.22, 0.5, night) * smoothstep(-2.0, -11.0, q.y);
    let dn = length((q - vec2(0.6, 11.5)) * vec2(1.0, 1.35));
    c = mix(c, vec3(0.89, 0.07, 0.37), g.sea.z * 0.78 * smoothstep(4.8, 0.5, dn + w * 1.4));
    return vec4(clamp(c, vec3(0.0), vec3(1.0)), 1.0);
}

// Soft lights and the lighthouse's beam: flat shapes turned to the viewer.
struct GlowIn {
    @location(0) at: vec4<f32>,     // place; size in pixels at the usual scale, or the beam's length
    @location(1) color: vec4<f32>,
    @location(2) dir: vec4<f32>,    // the beam's direction on the ground; 1 for a beam
};
struct GlowOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) q: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) beam: f32,
};

@vertex
fn glow_v(@builtin(vertex_index) i: u32, v: GlowIn) -> GlowOut {
    var o: GlowOut;
    let right = i == 1u || i == 2u || i == 4u;
    let low = i == 2u || i == 4u || i == 5u;
    let q = vec2(select(-1.0, 1.0, right), select(-1.0, 1.0, low));
    o.q = q;
    o.color = v.color;
    o.beam = v.dir.w;
    if (v.dir.w > 0.5) {
        let f = q.x * 0.5 + 0.5;
        let p = v.at.xyz + v.dir.xyz * (0.3 + f * v.at.w);
        let a = g.view * vec4(v.at.xyz, 1.0);
        let b = g.view * vec4(v.at.xyz + v.dir.xyz, 1.0);
        let px = g.size.xy * 0.5;
        let along = (b.xy - a.xy) * px;
        let side = vec2(-along.y, along.x) / max(length(along), 1.0e-3);
        o.clip = g.view * vec4(p, 1.0);
        let wide = (0.2 + f * 1.5) * g.misc.z * 38.0;
        o.clip = vec4(o.clip.xy + side * q.y * wide / px, o.clip.z, 1.0);
        o.q = vec2(f, q.y);
    } else {
        o.clip = g.view * vec4(v.at.xyz, 1.0);
        let r = v.at.w * 0.5 * g.misc.z / (g.size.xy * 0.5);
        o.clip = vec4(o.clip.xy + q * r, max(o.clip.z - 0.035, 0.0), 1.0);
    }
    return o;
}

@fragment
fn glow_f(i: GlowOut) -> @location(0) vec4<f32> {
    if (i.beam > 0.5) {
        let e = 1.0 - abs(i.q.y);
        let a = i.color.w * pow(1.0 - i.q.x, 1.25) * smoothstep(0.0, 0.55, e);
        return vec4(i.color.xyz * a, a);
    }
    let a = pow(max(0.0, 1.0 - length(i.q)), 2.2) * i.color.w;
    return vec4(i.color.xyz * a, a * 0.35);
}
