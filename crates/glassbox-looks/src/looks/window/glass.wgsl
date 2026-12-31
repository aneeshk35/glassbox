// The stained-glass window and the light that comes through it.
//
// Everything is worked out in the window's own units (`p`: x right, y down, the sill at 756).
// Light is linear and may be brighter than 1; `tone` turns it into finished sRGB at the end.

struct U {
    view: vec4<f32>,   // unit at the top left pixel corner, units per pixel
    size: vec4<f32>,   // units across and down, where the floor begins, how tall it is
    sheet: vec4<f32>,  // plaster: corner and size
    sheet2: vec4<f32>, // a second one (no width: none)
    sun: vec4<f32>,    // place, size, how far the day has come
    light: vec4<f32>,  // dimmed, moon ablaze, the last surge (1 -> 0), finished
    time: vec4<f32>,   // seconds of life, the moon's pulse, the sun's side (-1..1) and height
    env: vec4<f32>,    // share of panes lit, texture zoom, light on the floor, mip level of the glass
    moon: vec4<f32>,   // place, radius, where the day ends
    stone: vec4<f32>,  // colour, strength of the glow
    hud: vec4<f32>,    // points across and down, opacity, side windows shown
    misc: vec4<f32>,   // units per point, height of the small form's stone, light of the room, unused
}

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<uniform> pass_: vec4<f32>;
@group(0) @binding(2) var clampy: sampler;
@group(0) @binding(3) var tiled: sampler;
@group(0) @binding(4) var t_id: texture_2d<f32>;
@group(0) @binding(5) var t_lead: texture_2d<f32>;
@group(0) @binding(6) var t_glass: texture_2d<f32>;
@group(0) @binding(7) var t_day: texture_2d<f32>;
@group(0) @binding(8) var t_cells: texture_2d<f32>;
@group(0) @binding(9) var t_wall: texture_2d<f32>;
@group(0) @binding(10) var t_e: texture_2d<f32>;
@group(0) @binding(11) var t_b1: texture_2d<f32>;
@group(0) @binding(12) var t_b2: texture_2d<f32>;
@group(0) @binding(13) var t_shaft: texture_2d<f32>;

const C0 = vec2<f32>(10.0, 14.0);
const CS = vec2<f32>(890.0, 752.0);
// The part of the world the blurred light covers.
const E0 = vec2<f32>(-170.0, -170.0);
const ES = vec2<f32>(1252.0, 1120.0);
const CX = 456.0;
const SP = 330.0;
const R = 276.0;
const RO = 306.0;
const SILL = 756.0;
const PI = 3.14159265;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i32(i & 1u) * 4 - 1);
    let y = f32(i32(i >> 1u) * 4 - 1);
    return vec4<f32>(x, y, 0.0, 1.0);
}

fn lum(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}
fn h2(q: vec2<f32>) -> f32 {
    var p = fract(q * vec2<f32>(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
}
fn vn(p: vec2<f32>) -> f32 {
    let i = floor(p);
    var f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(h2(i), h2(i + vec2<f32>(1.0, 0.0)), f.x),
        mix(h2(i + vec2<f32>(0.0, 1.0)), h2(i + vec2<f32>(1.0, 1.0)), f.x),
        f.y
    );
}
fn fbm(q: vec2<f32>) -> f32 {
    var p = q;
    var s = 0.0;
    var a = 0.5;
    for (var i = 0; i < 5; i++) {
        s += a * vn(p);
        p = p * 2.03 + 7.1;
        a *= 0.5;
    }
    return s;
}
fn sd_main(p: vec2<f32>, r: f32) -> f32 {
    let d = select(abs(p.x - CX) - r, length(p - vec2<f32>(CX, SP)) - r, p.y < SP);
    return max(d, p.y - SILL);
}
fn sd_lancet(p: vec2<f32>, cx: f32) -> f32 {
    let w = 100.0;
    let arch = max(length(p - vec2<f32>(cx - w * 0.5, 398.0)) - w, length(p - vec2<f32>(cx + w * 0.5, 398.0)) - w);
    let d = select(abs(p.x - cx) - w * 0.5, arch, p.y < 398.0);
    return max(d, p.y - SILL);
}
fn sd_sides(p: vec2<f32>) -> f32 {
    return select(1.0e4, min(sd_lancet(p, 76.0), sd_lancet(p, 836.0)), u.hud.w > 0.5);
}
fn sd_all(p: vec2<f32>) -> f32 {
    return min(sd_main(p, RO), sd_sides(p));
}
fn day(p: vec2<f32>) -> f32 {
    let rm = (R + RO) * 0.5;
    let a = PI * rm;
    let leg = SILL - SP;
    let t = 2.0 * leg + a;
    if (p.y >= SP) {
        return select((leg + a + p.y - SP) / t, (SILL - p.y) / t, p.x < CX);
    }
    var q = atan2(p.y - SP, p.x - CX);
    if (q < 0.0) { q += 2.0 * PI; }
    return (leg + (q - PI) * rm) / t;
}
fn cell_at(uv: vec2<f32>) -> i32 {
    let d = vec2<f32>(textureDimensions(t_id));
    let q = vec2<i32>(clamp(uv * d, vec2<f32>(0.0), d - 1.0));
    let t = textureLoad(t_id, q, 0);
    return i32(t.r * 255.0 + 0.5) * 256 + i32(t.g * 255.0 + 0.5) - 1;
}
fn lead_at(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(t_lead, clampy, uv, 0.0);
}
fn soft(t: texture_2d<f32>, p: vec2<f32>) -> vec3<f32> {
    let uv = (p - E0) / ES;
    let e = min(uv, 1.0 - uv);
    return textureSampleLevel(t, clampy, uv, 0.0).rgb * smoothstep(0.0, 0.05, min(e.x, e.y));
}

// Light coming through the glass at `p`; alpha: whether there is glass. `fine` 0 leaves out the
// surface (for the blurred light).
fn glass(p: vec2<f32>, fine: f32) -> vec4<f32> {
    let uv = (p - C0) / CS;
    if (uv.x < 0.0 || uv.y < 0.0 || uv.x > 1.0 || uv.y > 1.0) { return vec4<f32>(0.0); }
    var cell = cell_at(uv);
    if (cell < 0) { return vec4<f32>(0.0); }
    var c3 = textureLoad(t_cells, vec2<i32>(cell, 3), 0);
    let rn = c3.w;
    let c1 = textureLoad(t_cells, vec2<i32>(cell, 1), 0);
    var c0 = textureLoad(t_cells, vec2<i32>(cell, 0), 0);
    let special = i32(c0.w + 0.5);
    // A broken pane has slipped: it shows a little of its neighbour.
    if (c1.z > 0.0 && fine > 0.5) {
        let q = uv + vec2<f32>(rn - 0.5, fract(rn * 7.0) - 0.5) * 0.0045 * min(c1.z, 2.0);
        let near = cell_at(q);
        if (near >= 0) { c0 = vec4<f32>(textureLoad(t_cells, vec2<i32>(near, 0), 0).rgb, c0.w); }
    }
    let ld = lead_at(uv);
    let c = pow(c0.rgb, vec3<f32>(2.2));
    let dim = u.light.x;
    let an = rn * 6.283;
    let sa = sin(an);
    let ca = cos(an);
    let kind = fract(rn * 5.3);
    let sc = select(select(1.0 / 460.0, 1.0 / 210.0, kind < 0.75), 1.0 / 300.0, kind < 0.45);
    let turned = vec2<f32>(ca * p.x - sa * p.y, sa * p.x + ca * p.y);
    let g = textureSampleLevel(t_glass, tiled, turned * sc * u.env.y + rn * 3.7, u.env.w);
    let n = (g.rg - 0.5) * 2.0 * select(select(0.28, 0.55, kind < 0.75), 1.0, kind < 0.45) * fine;
    let th = mix(0.62, 1.75, smoothstep(0.1, 0.9, g.b));
    let to_sun = u.sun.xy - p + 0.01;
    let ds = length(to_sun);
    let sd = to_sun / ds;
    let t = u.time.x;
    let sh = 0.9 + 0.10 * sin(t * 0.35 + p.x * 0.006 + p.y * 0.004 + rn * 2.0) + 0.05 * sin(t * 0.8 + rn * 30.0);
    var sky = textureSampleLevel(t_glass, tiled, p / 1500.0 + vec2<f32>(0.31, 0.13), 2.0).a;
    sky = mix(0.55, 1.4, smoothstep(0.3, 0.68, sky));
    let hot = 0.62 * exp(-ds * ds / (290.0 * 290.0));
    let dp = dot(n, sd);
    let litk = clamp(0.86 * sky + 0.66 * dp + hot, 0.10, 2.6) * sh;
    let spark = pow(clamp(dp, 0.0, 1.0), 4.0) * 1.3;
    let dark = vec3<f32>(0.040, 0.058, 0.088) * (0.62 + 0.75 * g.b + 0.55 * n.y + 0.3 * n.x)
        * (0.72 + 0.5 * fract(rn * 9.7)) * (1.0 - 0.55 * dim) + c * 0.016;
    let un = dark * c3.z;
    let glow = mix(1.0, u.stone.w, 0.4);
    var o: vec3<f32>;
    if (special == 2) {
        // The border: the day so far, one piece of colour for each step.
        let s = day(p);
        let dc = textureLoad(t_day, vec2<i32>(i32(clamp(s, 0.0, 0.9999) * f32(textureDimensions(t_day).x)), 0), 0);
        let coloured = dc.a > 0.75;
        let k = select(vec3<f32>(0.20, 0.26, 0.33), pow(dc.rgb, vec3<f32>(2.2)), coloured);
        let f = 1.0 - smoothstep(u.sun.w - 0.0012, u.sun.w + 0.0012, s);
        let body = pow(k, vec3<f32>(th)) * litk * 1.5 * (1.0 - dim * 0.86) * glow;
        let later = select(vec3<f32>(0.0), pow(dc.rgb, vec3<f32>(2.2)) * 0.16 * (0.6 + 0.8 * g.b), dc.a > 0.25 && dc.a < 0.75);
        // Once the work is done the rest of the day is plain evening light.
        let rest = vec3<f32>(0.60, 0.36, 0.13) * litk * (0.5 + g.b) * glow;
        o = mix(mix(un * 0.85 + later * (1.0 - f), rest, u.light.w), body, f);
        o += vec3<f32>(1.0, 0.34, 0.05) * exp(-ds * ds / 1600.0) * 0.8 * (1.0 - 0.55 * dim);
    } else {
        let c2 = textureLoad(t_cells, vec2<i32>(cell, 2), 0);
        var w = dot(p, c2.xy) - c2.z;
        if (c2.x == 0.0 && c2.y == 0.0) { w = length(p - u.moon.xy) - c2.z; }
        let q = clamp(w / c2.w, 0.0, 1.0) + (g.a - 0.5) * 0.09 * fine;
        let fl = c1.x * 1.14 - 0.05;
        let f = 1.0 - smoothstep(fl - 0.03, fl + 0.012, q);
        let front = c1.w * exp(-pow((q - fl) / 0.05, 2.0)) * step(0.001, c1.x);
        let br = c1.y * (1.0 - dim * select(0.955, 0.0, special == 1)) * glow;
        let wave = u.light.z * exp(-pow((length(p - u.moon.xy) - (1.0 - u.light.z) * 1100.0) / 90.0, 2.0));
        if (special == 1) {
            let ablaze = u.light.y;
            let pearl = vec3<f32>(0.40, 0.66, 1.06) * (0.35 + 0.9 * lum(c)) * mix(1.35, 1.75, u.light.w);
            let white = vec3<f32>(3.5, 3.35, 3.0) * (0.72 + 0.4 * c.b);
            let w2 = mix(pearl * pow(c, vec3<f32>(th * 0.6)), white, ablaze);
            o = mix(un, w2 * mix(litk, 1.0, ablaze * 0.6) * br + spark * w2 * 0.3, f);
            o *= 1.0 + ablaze * 0.16 * u.time.y;
        } else {
            let tc = pow(c, vec3<f32>(th));
            o = mix(un, tc * litk * br * 1.95 + (tc * 0.7 + 0.06) * spark * br, f);
        }
        o += (c * 2.6 + 0.10) * front * (1.0 - dim);
        // It runs through lit glass: a pane that is yet to fill must not flash and go dark again.
        // (The moon stays blue in it: white is for the call.)
        o += select(c, vec3<f32>(0.16, 0.30, 0.52), special == 1) * wave * 2.2 * (0.12 + 0.88 * f);
        // Broken (the step failed): dead glass and cracks that let light in; once mended, the
        // cracks are lines of lead.
        let brk = c1.z;
        if (brk > 0.0) {
            let dead = vec3<f32>(0.030, 0.026, 0.028) * (0.5 + fract(rn * 13.0) * 1.3) * (0.7 + 0.6 * g.b) + c * 0.020;
            let rv = smoothstep(0.0, 1.0, (min(brk, 1.0) * 560.0 - length((p - c3.xy) * vec2<f32>(1.0, 1.4))) / 40.0);
            o = mix(o, mix(dead, o, f * step(1.5, brk)), min(brk, 1.0) * rv);
            let ck = smoothstep(0.25, 0.7, ld.b) * rv;
            let light = vec3<f32>(0.95, 0.62, 0.42) * (1.0 - 0.8 * dim) * (0.8 + 0.2 * sin(t * 1.3));
            o = mix(o, select(vec3<f32>(0.012), light, brk < 1.5), ck);
        }
    }
    // Dirt gathers at the lead.
    o *= 1.0 - 0.80 * smoothstep(0.0, 0.85, ld.a) * fine;
    let m = smoothstep(0.35, 0.65, ld.r);
    if (m > 0.0) {
        let e = vec2<f32>(1.1 / max(u.env.y, 0.2)) / CS;
        let gx = lead_at(uv + vec2<f32>(e.x, 0.0)).g - lead_at(uv - vec2<f32>(e.x, 0.0)).g;
        let gy = lead_at(uv + vec2<f32>(0.0, e.y)).g - lead_at(uv - vec2<f32>(0.0, e.y)).g;
        var le = vec3<f32>(0.0075, 0.0082, 0.010) * (0.8 + 0.6 * g.a)
            + vec3<f32>(0.10, 0.105, 0.115) * max(0.0, gx * 0.6 + gy) * 1.15 * (1.0 - 0.4 * dim);
        if (fine > 0.5) { le += soft(t_b1, p) * 0.045 * (0.15 + abs(gx) + abs(gy)); }
        o = mix(o, le * fine, m);
    }
    return vec4<f32>(o, 1.0);
}

fn tone(x: vec3<f32>) -> vec3<f32> {
    let c = max(x, vec3<f32>(0.0));
    let l = max(c.r, max(c.g, c.b));
    var k = c / (1.0 + c * 0.18);
    k = mix(k, vec3<f32>(l), smoothstep(1.6, 5.0, l) * 0.5);
    k = 1.0 - exp(-k * 1.25);
    return pow(k, vec3<f32>(1.0 / 2.2));
}
fn sunny(p: vec2<f32>, x: vec3<f32>) -> vec3<f32> {
    let ds = length(p - u.sun.xy) / u.sun.z;
    if (ds > 40.0) { return x; }
    let k = 1.0 - 0.5 * u.light.x;
    let nn = normalize(p - u.sun.xy + 0.001);
    let rim = vec3<f32>(0.016) + vec3<f32>(0.30, 0.17, 0.05) * pow(max(0.0, -nn.y * 0.8 - nn.x * 0.4), 2.0) * k;
    var o = mix(x, rim, 1.0 - smoothstep(22.2, 23.4, ds));
    let g = textureSampleLevel(t_glass, tiled, p / 260.0, u.env.w);
    let s = mix(vec3<f32>(3.2, 1.45, 0.16), vec3<f32>(1.9, 0.46, 0.02), smoothstep(1.0, 18.0, ds))
        * (0.85 + (g.g - 0.5) + 0.3 * g.b) * k;
    o = mix(o, s, 1.0 - smoothstep(18.6, 19.8, ds));
    return o;
}
fn rays(p: vec2<f32>) -> vec3<f32> {
    let q = p - u.moon.xy;
    let r = length(q);
    let a = atan2(q.y, q.x);
    let t = u.time.y;
    let y = vn(vec2<f32>(a * 5.0 + t * 0.10, 3.0)) * 0.6 + vn(vec2<f32>(a * 13.0 - t * 0.13, 8.0)) * 0.4;
    let ray = smoothstep(0.38, 0.85, y) * (1.0 - smoothstep(2.7, 3.14, abs(a)));
    let out = smoothstep(u.moon.z - 6.0, u.moon.z + 12.0, r);
    return vec3<f32>(1.0, 0.96, 0.86) * u.light.y * out
        * ((0.10 + 0.42 * ray) * exp(-r / 190.0) + 0.022 * exp(-r / 420.0)) * (1.0 + 0.16 * t);
}
fn place(frag: vec4<f32>) -> vec2<f32> {
    return u.view.xy + frag.xy * u.view.zw;
}

// ---------------------------------------------------------------- the blurred light

@fragment
fn fs_emit(@builtin(position) f: vec4<f32>) -> @location(0) vec4<f32> {
    let p = E0 + f.xy * pass_.xy * ES;
    let step = pass_.xy * ES * 0.27;
    var s = vec3<f32>(0.0);
    for (var j = 0; j < 2; j++) {
        for (var i = 0; i < 2; i++) {
            s += glass(p + (vec2<f32>(f32(i), f32(j)) - 0.5) * 2.0 * step, 0.0).rgb;
        }
    }
    return vec4<f32>(min(s * 0.25 * u.stone.w, vec3<f32>(6.0)), 1.0);
}

// `pass_`: one over the size, and the step.
@fragment
fn fs_blur(@builtin(position) f: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = f.xy * pass_.xy;
    var s = vec3<f32>(0.0);
    var w = 0.0;
    for (var i = -9; i <= 9; i++) {
        let k = f32(i);
        let g = exp(-k * k / 32.0);
        s += textureSampleLevel(t_e, clampy, uv + pass_.zw * k, 0.0).rgb * g;
        w += g;
    }
    return vec4<f32>(s / w, 1.0);
}

@fragment
fn fs_shaft(@builtin(position) f: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = f.xy * pass_.xy;
    let ray = vec2<f32>(u.time.z * 288.0, 180.0 + 198.0 * u.time.w) / ES;
    let j = h2(f.xy);
    var s = vec3<f32>(0.0);
    for (var i = 0; i < 26; i++) {
        let k = (f32(i) + j) / 26.0;
        s += textureSampleLevel(t_e, clampy, uv - ray * k, 0.0).rgb * (1.0 - k * 0.75);
    }
    return vec4<f32>(s / 26.0, 1.0);
}

// ---------------------------------------------------------------- the stone (drawn once)

fn plaster(p: vec2<f32>, box: vec4<f32>, x: vec4<f32>) -> vec4<f32> {
    let stands = box.y < SILL && box.y + box.w > SILL - 4.0;
    if (box.z <= 0.0 || (stands && p.y > SILL)) { return x; }
    var o = x;
    let half = box.zw * 0.5;
    let pc = box.xy + half;
    var dq = abs(p - pc) - half;
    // On the ledge it stands without a ragged edge.
    if (stands && p.y > pc.y) { dq.y -= 9.0; }
    let ds = max(dq.x, dq.y) + (fbm(p * 0.018) - 0.5) * 5.0 + (vn(p * 0.16) - 0.5) * 1.1 + 0.5;
    let sq = abs(p - pc - vec2<f32>(3.0, 5.0)) - half;
    o = vec4<f32>(o.rgb * mix(0.42, 1.0, smoothstep(0.0, 13.0, length(max(sq, vec2<f32>(0.0))))), o.a);
    if (ds < 0.6) {
        let g = fbm(p * 0.02) * 0.6 + fbm(p * vec2<f32>(0.10, 0.22)) * 0.4;
        let gx = fbm((p + 1.5) * 0.05) - fbm((p - 1.5) * 0.05);
        var pl = vec3<f32>(0.70, 0.70, 0.685) * (0.93 + 0.14 * g);
        let side = step(dq.y, dq.x) * sign(p.x - pc.x) + step(dq.x, dq.y) * sign(p.y - pc.y);
        pl *= 1.0 + (1.0 - smoothstep(0.5, 4.0, -ds)) * select(-0.34, 0.20, side < 0.0);
        pl *= 1.0 + gx * 0.22;
        let k = 1.0 - smoothstep(-0.6, 0.6, ds);
        o = vec4<f32>(mix(o.rgb, pl, k), mix(o.a, 0.0, step(0.5, k)));
    }
    return o;
}

// rgb: the stone's colour; alpha: how much light its relief catches (0.5 is flat, 0 is plaster).
@fragment
fn fs_wall(@builtin(position) f: vec4<f32>) -> @location(0) vec4<f32> {
    let p = place(f);
    let st = u.stone.rgb;
    let floor_y = u.size.z;
    var rel = 0.5;
    let gr = fbm(p * 0.045 + 90.0) * 0.5 + fbm(p * 0.33 + 90.0) * 0.35 + vn(p * 1.5 + 90.0) * 0.15;
    var c: vec3<f32>;
    if (p.y < floor_y) {
        let d = sd_all(p);
        if (p.y < SILL || p.y > 806.0) {
            let am = sd_main(p, RO);
            let al = sd_sides(p);
            var id: vec2<f32>;
            var jx: f32;
            var jy: f32;
            if (am < 30.0 && am < al && p.y < SP) {
                let a = atan2(p.y - SP, p.x - CX) * 336.0;
                let w = 62.0;
                let k = floor(a / w);
                id = vec2<f32>(k, 99.0);
                jx = (a / w - k) * w;
                jx = min(jx, w - jx);
                jy = 30.0 - am;
            } else {
                let q = p + vec2<f32>(4000.0, 4200.0);
                let row = floor(q.y / 84.0);
                let w = 170.0 + h2(vec2<f32>(row, 3.0)) * 70.0;
                let ox = h2(vec2<f32>(row, 9.0)) * w;
                let k = floor((q.x + ox) / w);
                id = vec2<f32>(k, row);
                jx = fract((q.x + ox) / w) * w;
                jx = min(jx, w - jx);
                jy = q.y - row * 84.0;
                if (jy < 2.4) { rel -= 0.12; }
                if (jy > 81.0) { rel += 0.08; }
                jy = min(jy, 84.0 - jy);
            }
            let j = min(jx, jy);
            let t = h2(id * 1.7 + 0.3);
            c = st * (0.93 + 0.12 * t) * mix(vec3<f32>(1.0), vec3<f32>(1.05, 0.99, 0.92), h2(id + 4.0));
            c *= 0.62 + 0.76 * gr;
            c *= mix(0.72, 1.0, smoothstep(0.3, 2.2, j + (gr - 0.5) * 2.0));
            rel += (gr - 0.5) * 0.35;
            if (d < 13.0) {
                c = st * (0.9 + 0.25 * gr);
                rel = 0.5;
            }
            // The ledge throws a shadow on the wall below it.
            if (p.y > 806.0) { c *= mix(0.45, 1.0, smoothstep(806.0, 850.0, p.y)); }
        } else {
            c = st * (0.98 + 0.25 * (gr - 0.5));
            let w = 240.0;
            var jx2 = fract((p.x + 4890.0) / w) * w;
            jx2 = min(jx2, w - jx2);
            if (p.y < 765.0) {
                rel = 1.0;
            } else {
                rel = 0.5 + (gr - 0.5) * 0.3;
                c *= mix(1.0, 0.62, smoothstep(792.0, 806.0, p.y));
            }
            c *= mix(0.6, 1.0, smoothstep(0.3, 1.8, jx2));
        }
    } else {
        let q = (p.y - floor_y) / u.size.w;
        let mid = u.view.x + u.size.x * 0.5;
        let dz = (1.25 - 1.0 / (q + 0.8)) / 0.695;
        let x = (p.x - mid) / (q + 0.8);
        var g = vec2<f32>(x / 150.0, dz * 2.6);
        let row = floor(g.y);
        g.x += 0.5 * (row - 2.0 * floor(row * 0.5)) + h2(vec2<f32>(row, 2.0)) * 0.3;
        let id = vec2<f32>(floor(g.x), row);
        var e = fract(g);
        e = min(e, 1.0 - e);
        let aa = 0.012 + 0.012 * (1.0 - q);
        c = st * vec3<f32>(0.70, 0.725, 0.79) * (0.78 + 0.42 * h2(id + 2.0)) * (0.75 + 0.5 * gr);
        c *= mix(0.5, 1.0, smoothstep(0.0, aa, e.x) * smoothstep(0.0, aa * 2.6, e.y));
        rel = 0.5 + (gr - 0.5) * 0.3;
    }
    var o = vec4<f32>(c, clamp(rel, 0.1, 1.0));
    o = plaster(p, u.sheet, o);
    o = plaster(p, u.sheet2, o);
    return o;
}

// ---------------------------------------------------------------- the whole room

@fragment
fn fs_main(@builtin(position) f: vec4<f32>) -> @location(0) vec4<f32> {
    let p = place(f);
    let d = sd_all(p);
    let dim = u.light.x;
    let done = u.light.w;
    let az = u.time.z;
    let el = u.time.w;
    let floor_y = u.size.z;
    var col: vec3<f32>;
    if (d < 0.0) {
        col = glass(p, 1.0).rgb;
        col += soft(t_shaft, p) * 0.03 + (soft(t_b1, p) * 0.075 + soft(t_b2, p) * 0.035) * (1.0 - 0.6 * dim) * (1.0 - 0.45 * done);
    } else {
        var amb = vec3<f32>(0.105, 0.108, 0.125) * (1.0 + 0.25 * u.env.x) * (1.0 - 0.70 * dim) * u.misc.z;
        let rm = (soft(t_b2, vec2<f32>(280.0, 420.0)) + soft(t_b2, vec2<f32>(456.0, 660.0))
            + soft(t_b2, vec2<f32>(480.0, 380.0)) + soft(t_b2, vec2<f32>(620.0, 260.0))) * 0.25;
        amb += mix(lum(rm) * vec3<f32>(1.12, 1.0, 0.86), rm, 0.28) * 0.17 * (1.0 - 0.8 * dim);
        let w = textureLoad(t_wall, vec2<i32>(f.xy), 0);
        let g1 = soft(t_b1, p);
        let g2 = soft(t_b2, p);
        let sh = soft(t_shaft, p);
        var alb = w.rgb;
        var li: vec3<f32>;
        if (w.a < 0.06) {
            // Plaster that carries words: lit evenly, so they can be read.
            li = vec3<f32>(1.42) * (1.0 - 0.42 * dim) + g2 * 0.5 + g1 * 0.8 + sh * 0.16;
        } else if (p.y < SILL || (p.y >= 806.0 && p.y < floor_y)) {
            li = amb * (0.6 + 0.8 * w.a);
            li += (g2 * (1.15 + 0.7 * w.a) + g1 * 0.5) * (1.0 + 0.45 * done);
            if (d < 13.0) {
                // The splayed edge of the opening catches the glass.
                var n = vec2<f32>(
                    sd_all(p + vec2<f32>(1.0, 0.0)) - sd_all(p - vec2<f32>(1.0, 0.0)),
                    sd_all(p + vec2<f32>(0.0, 1.0)) - sd_all(p - vec2<f32>(0.0, 1.0))
                );
                n = normalize(n + 1.0e-4);
                let k = 1.0 - smoothstep(1.0, 13.0, d);
                let near = soft(t_b1, p - n * (16.0 + d));
                li = amb * (0.35 + 0.55 * max(0.0, 0.5 - n.y * 0.5)) + near * (1.15 * k + 0.35) + g2 * 0.4;
                alb *= mix(0.75, 1.12, (1.0 - smoothstep(10.5, 13.0, d)) * step(10.5, d) + 0.4);
                if (d > 11.4) { li += vec3<f32>(0.05) * (1.0 - dim); }
            } else {
                li *= mix(0.70, 1.0, smoothstep(13.0, 34.0, d));
            }
            if (p.x > 884.0 && p.y < SILL) {
                // Coloured light thrown on the wall beside it when the sun is low on the left.
                let z = p.x - 880.0;
                let a = max(az, 0.0);
                let q = vec2<f32>(884.0 - z * mix(1.7, 1.05, a), p.y - z * (0.18 + 0.42 * el));
                li += soft(t_b1, q) * step(20.0, q.x) * smoothstep(0.0, 0.35, a) * exp(-z / 300.0) * 0.85 * u.env.z;
            }
            li += sh * 0.26;
        } else if (p.y < 806.0) {
            let top = step(p.y, 765.0);
            let up = soft(t_b1, vec2<f32>(p.x, 750.0 - (p.y - SILL) * 3.0)) * 1.25 + g2;
            li = mix(amb * (0.55 + 0.5 * w.a) + g2 * 0.9 + g1 * 0.35 + sh * 0.2, amb * 1.5 + up * 0.95, top);
        } else {
            // The floor: the window again, stretched by the low light.
            let q = (p.y - floor_y) / u.size.w;
            let mid = u.view.x + u.size.x * 0.5;
            let dep = (1.25 - 1.0 / (q + 0.8)) / 0.695;
            let wh = dep * 732.0 * mix(0.62, 1.12, el) + 4.0;
            let x = mid + (p.x - mid) * 0.8 / (q + 0.8) * (1.0 + 0.12 * q) - dep * az * 300.0;
            let at = vec2<f32>(x, 752.0 - wh);
            var pr = vec3<f32>(0.0);
            if (at.y > 10.0) { pr = soft(t_b1, at) * 0.75 + soft(t_b1, at + vec2<f32>(5.0, -7.0)) * 0.4; }
            li = amb * 0.8 + pr * 2.7 * exp(-dep * 0.25) * u.env.z + g2 * 0.7 + sh * 0.25;
            let mir = soft(t_b2, vec2<f32>(p.x, 2.0 * floor_y - p.y - 60.0)) * 0.05 * (1.0 - q);
            li *= mix(0.35, 1.0, smoothstep(-2.0, 22.0, p.y - floor_y));
            li += mir;
        }
        col = mix(vec3<f32>(0.012), alb * li, clamp(d / u.view.z, 0.0, 1.0));
        // The sun leaks round the edge of the frame.
        col += vec3<f32>(1.0, 0.42, 0.12) * 0.085 * exp(-length(p - u.sun.xy) / 52.0) * (1.0 - dim * 0.7);
        if (u.light.y > 0.001) { col += rays(p) * select(1.0, 0.25, w.a < 0.06); }
    }
    if (d < 0.0 && u.light.y > 0.001) { col += rays(p); }
    let c0 = u.view.xy + u.size.xy * vec2<f32>(0.43, 0.48);
    let v = (p - c0) / (u.size.xy * vec2<f32>(0.73, 0.78));
    if (d < 0.0 || p.y > SILL || textureLoad(t_wall, vec2<i32>(f.xy), 0).a >= 0.06) {
        col *= 1.0 - 0.30 * smoothstep(0.35, 1.1, dot(v, v));
    }
    col = tone(sunny(p, col));
    col += (h2(f.xy * 0.713) - 0.5) / 200.0;
    return vec4<f32>(col, 1.0);
}

// ---------------------------------------------------------------- the small form: one slab of wall

@fragment
fn fs_hud(@builtin(position) f: vec4<f32>) -> @location(0) vec4<f32> {
    let p = place(f);
    let dim = u.light.x;
    let k = u.misc.x;
    let px = u.view.z / k;
    let m = (p - u.view.xy) / k;
    let size = u.hud.xy;
    let half = vec2<f32>(size.x * 0.5 - 5.0, u.misc.y * 0.5 - 1.0);
    let mid = vec2<f32>(size.x * 0.5, 3.0 + u.misc.y * 0.5);
    let q = abs(m - mid) - half + 3.0;
    let ds = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - 3.0 + (fbm(m * 0.09 + 20.0) - 0.5) * 2.4;
    let al = 1.0 - smoothstep(0.0, px, ds);
    let qs = abs(m - mid - vec2<f32>(0.0, 2.6)) - half + 4.0;
    let shd = 0.55 * (1.0 - smoothstep(-1.0, 6.0, length(max(qs, vec2<f32>(0.0))) - 2.0));
    let d = sd_all(p);
    var col: vec3<f32>;
    if (d < 0.0) {
        var s = vec3<f32>(0.0);
        for (var j = 0; j < 2; j++) {
            for (var i = 0; i < 2; i++) {
                s += glass(p + (vec2<f32>(f32(i), f32(j)) - 0.5) * u.view.z * 0.5, 1.0).rgb;
            }
        }
        col = s * 0.25 + soft(t_b1, p) * 0.05;
    } else {
        let gr = fbm(m * 0.16) * 0.5 + fbm(m * 0.9) * 0.35 + vn(m * 3.0) * 0.15;
        var alb = u.stone.rgb * (0.66 + 0.68 * gr);
        let r = floor(m.y / 50.0);
        var jx = fract((m.x + r * 47.0 + 20.0) / 112.0) * 112.0;
        jx = min(jx, 112.0 - jx);
        var jy = m.y - r * 50.0;
        jy = min(jy, 50.0 - jy);
        if (d > 60.0) { alb *= mix(0.7, 1.0, smoothstep(0.2, 1.2, min(jx, jy))); }
        let g1 = soft(t_b1, p);
        let g2 = soft(t_b2, p);
        var li = vec3<f32>(0.095, 0.098, 0.114) * (1.0 - 0.5 * dim) * u.misc.z
            + vec3<f32>(1.12, 1.0, 0.86) * lum(soft(t_b2, vec2<f32>(280.0, 420.0)) + soft(t_b2, vec2<f32>(456.0, 660.0))
                + soft(t_b2, vec2<f32>(620.0, 260.0))) * 0.045 * (1.0 - 0.6 * dim)
            + g2 * 1.3 + g1 * 0.5;
        let z = max(p.x - 890.0, 0.0);
        if (z > 0.0) {
            let c = vec2<f32>(880.0 - z * 0.62, p.y - z * (0.10 + 0.16 * u.time.w));
            li += soft(t_b1, c) * step(20.0, c.x) * step(20.0, c.y) * exp(-z / 620.0) * 0.28 * (1.0 - dim * 0.7) * u.env.z;
        }
        li *= mix(0.7, 1.0, smoothstep(20.0, 90.0, d));
        if (d < 34.0) { li += g1 * 0.9 * (1.0 - d / 34.0); }
        col = mix(vec3<f32>(0.012), alb * li, clamp(d / u.view.z, 0.0, 1.0));
        // A ledge under the window, where there is wall below it.
        if (p.y > SILL && p.y < SILL + 5.0 * k) { col = alb * (li * 0.8 + soft(t_b1, vec2<f32>(p.x, 745.0)) * 1.4 + 0.12 * (1.0 - dim)); }
        if (p.y >= SILL + 5.0 * k) { col *= mix(0.6, 1.0, smoothstep(0.0, 9.0 * k, p.y - SILL - 5.0 * k)); }
        let e = -ds;
        col += vec3<f32>(0.20, 0.19, 0.17) * u.misc.z * (1.0 - smoothstep(0.6, 2.4, e)) * step(m.y, 14.0) * step(q.x, q.y);
        col *= mix(0.45, 1.0, smoothstep(0.0, 3.5, u.misc.y - m.y));
        if (u.sheet.z > 0.0) {
            // The plaster under the words of the taller form.
            let sb = u.sheet;
            let sh2 = sb.zw * 0.5;
            let dq = abs(m - sb.xy - sh2) - sh2;
            let pd = max(dq.x, dq.y) + (fbm(m * 0.05) - 0.5) * 2.5 + (vn(m * 0.4) - 0.5) * 0.6;
            col *= mix(0.5, 1.0, smoothstep(0.0, 4.0, max(pd, 0.0)));
            let pl = vec3<f32>(0.70, 0.70, 0.685) * (0.93 + 0.14 * fbm(m * 0.06)) * (1.42 * (1.0 - 0.42 * dim));
            col = mix(col, pl, 1.0 - smoothstep(0.0, px, pd));
        }
    }
    if (u.light.y > 0.001) { col += rays(p); }
    col = tone(sunny(p, col)) + (h2(f.xy * 0.713) - 0.5) / 200.0;
    let solid = al * mix(u.hud.z, 1.0, step(d, 0.0));
    let a = max(solid, shd * u.hud.z);
    return vec4<f32>(max(col, vec3<f32>(0.0)) * solid, a);
}
