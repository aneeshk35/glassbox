// The aquarium. Everything is lit by a sun above the water, through a moving net of light.
// Colours are written as they are shown (no curve at the end), and distance fades into the water.

struct Frame {
  vp: mat4x4<f32>,
  // The camera; w: its distance to the front glass.
  eye: vec4<f32>,
  // Seconds of life, murk, gold, height of the water's surface.
  t: vec4<f32>,
  // Tank width, how far the scenery is spread, daylight, light shafts.
  room: vec4<f32>,
  deep: vec4<f32>,
  mid: vec4<f32>,
  top: vec4<f32>,
  // Colour of the light on things.
  light: vec4<f32>,
  // The big fish's mouth; w: bubbles from it.
  mouth: vec4<f32>,
  // Where it works; w: sparks.
  tend: vec4<f32>,
  // A command runs, seconds since food fell, bubbles on, gold flecks.
  fx: vec4<f32>,
  // Where the chest is, where the food falls (x), where the air stone is (x), free.
  spot: vec4<f32>,
  // Soft shadows on the sand: x, z, size, strength.
  blobs: array<vec4<f32>, 24>,
  // Rings on the surface: x, z, phase, strength.
  rip: array<vec4<f32>, 4>,
};

struct Thing {
  m: mat4x4<f32>,
  // Fish: swim phase, swing, bend, nose.
  s0: vec4<f32>,
  // Fish: length, pattern, glow, free.
  s1: vec4<f32>,
  // Growing things: how grown, sway, phase, glow.
  g0: vec4<f32>,
  // Gloss, light let through, hue turn (cos, sin).
  g1: vec4<f32>,
  // Eye: where it looks (xyz), side.
  look: vec4<f32>,
  // Eye: lid height, lid slant.
  lid: vec4<f32>,
  c0: vec4<f32>,
  c1: vec4<f32>,
  c2: vec4<f32>,
  c3: vec4<f32>,
  c4: vec4<f32>,
  c5: vec4<f32>,
};

@group(0) @binding(0) var<uniform> F: Frame;
@group(0) @binding(1) var net: texture_2d<f32>;
@group(0) @binding(2) var net_s: sampler;
@group(1) @binding(0) var<uniform> O: Thing;

struct In {
  @location(0) p: vec3<f32>,
  @location(1) n: vec3<f32>,
  @location(2) c: vec3<f32>,
  @location(3) piv: vec3<f32>,
  @location(4) g: vec2<f32>,
};

struct Out {
  @builtin(position) pos: vec4<f32>,
  @location(0) w: vec3<f32>,
  @location(1) n: vec3<f32>,
  // Colour, place on the body, or place on the fin.
  @location(2) c: vec3<f32>,
  @location(3) o: vec3<f32>,
};

fn turn(n: vec3<f32>) -> vec3<f32> {
  let a = O.m[0].xyz;
  let b = O.m[1].xyz;
  let c = O.m[2].xyz;
  let q = n / vec3<f32>(dot(a, a), dot(b, b), dot(c, c));
  return normalize(a * q.x + b * q.y + c * q.z);
}

fn h1(p: vec2<f32>) -> f32 { return fract(sin(dot(p, vec2<f32>(12.9898, 78.233))) * 43758.5453); }
fn n2(p: vec2<f32>) -> f32 {
  let i = floor(p);
  var f = fract(p);
  f = f * f * (3.0 - 2.0 * f);
  return mix(mix(h1(i), h1(i + vec2<f32>(1.0, 0.0)), f.x), mix(h1(i + vec2<f32>(0.0, 1.0)), h1(i + vec2<f32>(1.0, 1.0)), f.x), f.y);
}
// Falls from 1 at `a` to 0 at `b`.
fn fall(a: f32, b: f32, v: f32) -> f32 { return 1.0 - smoothstep(a, b, v); }

fn scr(w: vec3<f32>) -> vec2<f32> {
  return F.eye.xy + (w.xy - F.eye.xy) * F.eye.w / (F.eye.w - w.z);
}

fn water(w: vec3<f32>) -> vec3<f32> {
  let murk = F.t.y;
  let gold = F.t.z;
  let day = F.room.z;
  let p = scr(w);
  let h = clamp(p.y / (F.t.w + 0.04), 0.0, 1.0);
  var deep = mix(F.deep.rgb, vec3<f32>(0.05, 0.44, 0.56) * day, gold);
  var mid = mix(F.mid.rgb, vec3<f32>(0.40, 0.74, 0.62) * day, gold);
  var top = mix(F.top.rgb, vec3<f32>(1.0, 0.84, 0.42) * day, gold);
  deep = mix(deep, vec3<f32>(0.17, 0.27, 0.17) * day, murk);
  mid = mix(mid, vec3<f32>(0.36, 0.45, 0.25) * day, murk);
  top = mix(top, vec3<f32>(0.62, 0.67, 0.40) * day, murk);
  var c = mix(deep, mid, smoothstep(0.0, 0.55, h));
  c = mix(c, top, smoothstep(0.45, 1.05, h));
  let sun = exp(-length((p - vec2<f32>(4.6 * F.room.y, F.t.w + 0.84)) * vec2<f32>(0.30, 0.42)));
  return c + sun * mix(vec3<f32>(0.42, 0.36, 0.26), vec3<f32>(0.50, 0.30, 0.02), gold) * (1.0 - murk * 0.7) * day;
}

// The light in the gap between the water and the lid.
fn air() -> vec3<f32> { return F.light.rgb * mix(0.30, 1.0, smoothstep(0.4, 0.85, F.room.z)); }

fn haze(c: vec3<f32>, w: vec3<f32>) -> vec3<f32> {
  let d = clamp(-w.z / 6.0, 0.0, 1.0);
  let f = 1.0 - exp(-d * d * 1.55 - d * 0.22 - F.t.y * (0.25 + d * 1.5));
  return mix(c, water(w), f);
}

fn caus(w: vec3<f32>) -> f32 {
  return textureSample(net, net_s, (w.xz + vec2<f32>(0.35, -0.4) * w.y) * vec2<f32>(0.19, 0.26)).r;
}

fn lit(base: vec3<f32>, n: vec3<f32>, w: vec3<f32>, gloss: f32, trans: f32) -> vec3<f32> {
  let murk = F.t.y;
  let gold = F.t.z;
  let v = normalize(F.eye.xyz - w);
  let l = normalize(vec3<f32>(-0.42, 1.0, 0.55));
  let d = dot(n, l);
  let wr = clamp((d + 0.4) / 1.4, 0.0, 1.0);
  let up = n.y * 0.5 + 0.5;
  let nv = clamp(dot(n, v), 0.0, 1.0);
  let sun = mix(vec3<f32>(1.02, 1.0, 0.93), vec3<f32>(1.18, 0.96, 0.62), gold) * (1.0 - murk * 0.5);
  var amb = mix(mix(vec3<f32>(0.44, 0.45, 0.50), vec3<f32>(0.46, 0.40, 0.32), gold), mix(vec3<f32>(0.93, 0.98, 1.0), vec3<f32>(1.02, 0.94, 0.74), gold), up) * (1.0 - murk * 0.35);
  amb += clamp(n.z, 0.0, 1.0) * mix(vec3<f32>(0.30, 0.30, 0.29), vec3<f32>(0.32, 0.26, 0.16), gold) * (1.0 - murk * 0.5);
  amb += clamp(-n.y, 0.0, 1.0) * vec3<f32>(0.46, 0.37, 0.24) * (1.0 - murk * 0.6);
  let k = caus(w) * smoothstep(-0.1, 0.7, n.y);
  var c = base * (amb * 0.70 + sun * wr * wr * (0.60 + k * 0.85));
  c += base * trans * sun * (0.20 + 0.28 * clamp(-d, 0.0, 1.0));
  let s = pow(max(dot(n, normalize(l + v)), 0.0), 70.0) + 0.22 * pow(max(dot(n, normalize(vec3<f32>(-0.2, 0.75, 0.9) + v)), 0.0), 14.0);
  c += gloss * s * mix(vec3<f32>(1.0), vec3<f32>(1.0, 0.93, 0.75), gold) * (1.0 - murk * 0.5);
  c += pow(1.0 - nv, 3.0) * mix(vec3<f32>(0.38, 0.75, 0.92), vec3<f32>(1.0, 0.80, 0.42), gold) * 0.30 * gloss * (1.0 - murk * 0.6);
  return c * F.light.rgb;
}

fn facing(n: vec3<f32>, front: bool) -> vec3<f32> {
  let m = normalize(n);
  return select(-m, m, front);
}

// ---- still things

@vertex fn vs_plain(i: In) -> Out {
  var o: Out;
  let q = O.m * vec4<f32>(i.p, 1.0);
  o.w = q.xyz;
  o.n = turn(i.n);
  o.c = i.p;
  o.o = i.n;
  o.pos = F.vp * q;
  return o;
}

@fragment fn fs_back(i: Out) -> @location(0) vec4<f32> {
  let p = i.w.xy * vec2<f32>(1.0 / F.room.y, 1.0);
  var c = water(i.w);
  var far = 0.0;
  for (var k = 0; k < 2; k++) {
    let f = f32(k);
    let ridge = 1.1 - f * 0.15 + 1.5 * n2(vec2<f32>(p.x * (0.45 + f * 0.3) + f * 7.0, 3.0)) + 0.35 * n2(vec2<f32>(p.x * 2.3 + f * 4.0, 8.0));
    far += fall(-0.12, 0.12, p.y - ridge) * 0.5;
  }
  c = mix(c, c * mix(vec3<f32>(0.72, 0.86, 0.92), vec3<f32>(0.80, 0.86, 0.74), F.t.z), far);
  if (scr(i.w).y > F.t.w) { c = vec3<f32>(0.94, 0.98, 1.0) * air(); }
  return vec4<f32>(c, 1.0);
}

@fragment fn fs_side(i: Out) -> @location(0) vec4<f32> {
  var c = water(i.w);
  let d = -i.w.z / 6.0;
  c = mix(c * 1.12 + 0.10 * F.room.z, c, smoothstep(0.0, 0.9, d));
  c += 0.10 * F.room.z * fall(0.0, 0.5, abs(fract(d * 1.3 + i.w.y * 0.16) - 0.5)) * (1.0 - d);
  if (scr(i.w).y > F.t.w) { c = vec3<f32>(0.88, 0.95, 0.98) * air(); }
  return vec4<f32>(c, 1.0);
}

@vertex fn vs_sand(i: In) -> Out {
  var o: Out;
  let q = vec4<f32>(i.p.x * F.room.y, i.p.y, i.p.z, 1.0);
  o.w = q.xyz;
  o.n = normalize(i.n * vec3<f32>(1.0 / F.room.y, 1.0, 1.0));
  o.c = i.p;
  o.o = i.n;
  o.pos = F.vp * q;
  return o;
}

@fragment fn fs_sand(i: Out) -> @location(0) vec4<f32> {
  let q = i.w.xz;
  let g = h1(floor(q * vec2<f32>(95.0, 60.0)));
  let g2 = n2(q * vec2<f32>(26.0, 18.0));
  let rip = sin(q.y * 9.0 + 6.6 * n2(q * 1.3) + q.x * 0.8);
  let n = normalize(normalize(i.n) + vec3<f32>(0.0, 0.0, rip * 0.10));
  var b = mix(vec3<f32>(0.96, 0.82, 0.56), vec3<f32>(1.0, 0.93, 0.74), g2 * 0.6 + g * 0.4);
  b *= 0.93 + 0.12 * g;
  if (g > 0.985) { b *= 0.72; }
  var c = lit(b, n, i.w, 0.0, 0.0) * 0.80;
  c += b * caus(i.w) * 0.50 * (1.0 - F.t.y * 0.7) * F.light.rgb;
  var sh = 1.0;
  for (var k = 0; k < 24; k++) {
    let s = F.blobs[k];
    if (s.w > 0.0) {
      let d = (q - s.xy) / vec2<f32>(s.z, s.z * 0.62);
      sh *= 1.0 - s.w * exp(-dot(d, d) * 1.6);
    }
  }
  c *= mix(vec3<f32>(0.22, 0.42, 0.55), vec3<f32>(1.0), sh);
  return vec4<f32>(haze(c, i.w), 1.0);
}

@vertex fn vs_surface(i: In) -> Out {
  var o: Out;
  let t = F.t.x;
  var p = vec3<f32>(i.p.x * F.room.y, F.t.w, i.p.z);
  p.y += 0.022 * sin(p.x * 2.3 + t * 1.1) + 0.018 * sin(p.x * 1.1 - p.z * 3.0 + t * 0.8);
  for (var k = 0; k < 4; k++) {
    let r = F.rip[k];
    let d = length((p.xz - r.xy) * vec2<f32>(1.0, 1.5));
    p.y += r.w * 0.10 * sin(d * 9.0 - r.z) * exp(-d * 1.1);
  }
  o.w = p;
  o.n = vec3<f32>(0.0, -1.0, 0.0);
  o.c = i.p;
  o.o = i.n;
  o.pos = F.vp * vec4<f32>(p, 1.0);
  return o;
}

@fragment fn fs_surface(i: Out) -> @location(0) vec4<f32> {
  let t = F.t.x;
  let q = i.w.xz * vec2<f32>(0.16, 0.34);
  let a = textureSample(net, net_s, q + t * 0.008).r;
  let b = textureSample(net, net_s, q * 1.9 - t * 0.011).r;
  let d = clamp(-i.w.z / 6.0, 0.0, 1.0);
  let w = water(i.w);
  let day = F.room.z;
  var c = mix(mix(vec3<f32>(0.80, 0.97, 1.0) * F.light.rgb, vec3<f32>(1.0, 0.95, 0.72) * day, F.t.z), w, 0.30 + 0.45 * d);
  c = mix(c, c * vec3<f32>(0.72, 0.78, 0.5), F.t.y);
  c += (a * 0.8 + b * 0.5) * (1.0 - d * 0.5) * (1.0 - F.t.y * 0.7) * F.light.rgb * day;
  c -= 0.10 * fall(0.0, 0.4, a) * vec3<f32>(1.0, 0.5, 0.3) * day;
  return vec4<f32>(c, 1.0);
}

// ---- growing things (and wood, gold, rock)

fn grow(i: In, spread: bool) -> Out {
  var o: Out;
  let t = F.t.x;
  var k = smoothstep(i.g.x, i.g.x + 0.30, O.g0.x);
  k = k + 0.12 * sin(k * 3.14159) * k;
  if (i.g.x < 0.0) { k = 1.0; }
  var p = mix(i.piv, i.p, k);
  if (spread) { p.x += i.piv.x * (F.room.y - 1.0); }
  let h = max(p.y, 0.0);
  let w = O.g0.y * i.g.y * h * h * 0.045;
  p.x += w * (sin(t * 0.9 + O.g0.z + p.y * 1.4 + i.piv.x * 2.0) + 0.5 * sin(t * 1.7 + i.piv.z * 6.0 + i.piv.x * 5.0));
  p.z += w * 0.6 * cos(t * 0.75 + O.g0.z + p.y * 1.2 + i.piv.x * 3.0);
  let q = O.m * vec4<f32>(p, 1.0);
  o.w = q.xyz;
  o.n = turn(i.n);
  o.c = i.c;
  o.o = i.p;
  o.pos = F.vp * q;
  return o;
}
@vertex fn vs_grow(i: In) -> Out { return grow(i, false); }
@vertex fn vs_scenery(i: In) -> Out { return grow(i, true); }

@fragment fn fs_grow(i: Out, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
  let n = facing(i.n, front);
  // Turn the hue about grey, so one shape gives several corals.
  let k = vec3<f32>(0.57735);
  let b = clamp(i.c * O.g1.z + cross(k, i.c) * O.g1.w + k * dot(k, i.c) * (1.0 - O.g1.z), vec3<f32>(0.0), vec3<f32>(1.0)) * O.c0.rgb;
  var c = lit(b, n, i.w, O.g1.x, O.g1.y);
  c += b * O.g0.w;
  return vec4<f32>(haze(c, i.w), 1.0);
}

@fragment fn fs_star(i: Out, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
  let n = facing(i.n, front);
  let r = length(i.c.xy);
  let t = atan2(i.c.x, i.c.y);
  let dots = fall(0.1, 0.35, length(vec2<f32>(fract(r * 17.0) - 0.5, sin(t * 5.0) * r * 6.0)));
  let b = mix(O.c0.rgb, vec3<f32>(1.0), dots * 0.7);
  return vec4<f32>(haze(lit(b, n, i.w, 0.5, 0.2) + O.c0.rgb * 0.12, i.w), 1.0);
}

// ---- fish

fn lat(x: f32) -> f32 {
  let s = clamp((O.s0.w - x) / O.s1.x, 0.0, 2.3);
  return O.s0.y * (0.025 + 0.15 * s * s) * sin(O.s0.x - s * 3.1) + O.s0.z * s * s * 0.30;
}

@vertex fn vs_body(i: In) -> Out {
  var o: Out;
  var p = i.p;
  let s = (lat(p.x + 0.01) - lat(p.x - 0.01)) / 0.02;
  p.z += lat(p.x);
  let q = O.m * vec4<f32>(p, 1.0);
  o.w = q.xyz;
  o.n = turn(normalize(vec3<f32>(i.n.x - s * i.n.z, i.n.y, i.n.z)));
  o.c = i.p;
  o.o = i.n;
  o.pos = F.vp * q;
  return o;
}

@fragment fn fs_body(i: Out) -> @location(0) vec4<f32> {
  let u = (O.s0.w - i.c.x) / O.s1.x;
  let y = i.c.y;
  let up = normalize(i.o);
  let n = normalize(i.n);
  var q = vec2<f32>(i.c.x * 10.5, y * 12.0);
  q.x += 0.5 * (floor(q.y) - 2.0 * floor(floor(q.y) * 0.5));
  let f = fract(q) - vec2<f32>(0.5);
  let sc = fall(0.30, 0.62, length((f + vec2<f32>(0.28, 0.0)) * vec2<f32>(0.9, 1.1)));
  let sm = smoothstep(0.27, 0.36, u) * fall(0.75, 1.02, u);
  let kind = O.s1.y;
  // c0 back, c1 side, c2 belly, c3 marks.
  var b = O.c1.rgb;
  if (kind < 2.5) {
    // The big fish: 0 plain, 1 patches (koi), 2 a dark sweep and a bright tail (blue tang).
    b = mix(O.c1.rgb, O.c0.rgb, smoothstep(0.15, 0.95, up.y));
    b = mix(b, O.c2.rgb, fall(-0.85, 0.0, up.y + 0.25 * (u - 0.4)));
    if (kind > 1.5) {
      let sweep = fall(0.0, 0.05, abs(y - 0.10 - 0.16 * sin(clamp(u * 3.6 - 0.5, 0.0, 3.14))) - 0.085 * smoothstep(0.10, 0.34, u)) * smoothstep(0.12, 0.2, u);
      let hole = fall(0.075, 0.12, length(vec2<f32>((u - 0.52) * 1.5, y - 0.12)));
      b = mix(b, O.c3.rgb, sweep * (1.0 - hole * 0.85) * fall(0.84, 0.92, u));
      b = mix(b, vec3<f32>(1.0, 0.84, 0.10), smoothstep(0.83, 0.90, u - abs(y) * 0.25));
    } else if (kind > 0.5) {
      let m = n2(vec2<f32>(i.c.x * 1.7 + 9.0, y * 1.9 + 4.0)) + 0.22 * n2(vec2<f32>(i.c.x * 6.0, y * 6.0 + i.c.z * 5.0)) + 0.22 * up.y;
      b = mix(b, O.c3.rgb, smoothstep(0.62, 0.68, m));
      b = mix(b, O.c3.rgb, fall(0.16, 0.20, length(vec2<f32>((u - 0.13) * 1.6, y - 0.30))));
    } else {
      b = mix(b, vec3<f32>(1.0, 0.66, 0.42), fall(0.0, 0.17, u) * 0.75);
    }
    b = mix(b, mix(b * 0.80, min(b * 1.25 + 0.05, vec3<f32>(1.0)), sc), sm * 0.75);
    let gx = 0.275 + 0.055 * cos(y * 5.2);
    b *= 1.0 - 0.34 * fall(0.0, 0.022, abs(u - gx)) * fall(0.28, 0.40, abs(y - 0.02));
    if (kind < 0.5) { b = mix(b, vec3<f32>(1.0, 0.55, 0.38), 0.30 * fall(0.0, 0.13, length(vec2<f32>(u - 0.20, (y + 0.13) * 0.7)))); }
  } else if (kind < 3.5) {
    // Tall: three bands.
    b = mix(O.c1.rgb, O.c2.rgb, fall(-0.8, 0.1, up.y));
    b = mix(b, O.c0.rgb, smoothstep(0.3, 1.0, up.y));
    let s1 = fall(0.035, 0.055, abs(u - 0.20 - y * 0.05));
    let s2 = fall(0.045, 0.07, abs(u - 0.50 + y * 0.04));
    let s3 = fall(0.03, 0.05, abs(u - 0.84));
    b = mix(b, O.c3.rgb, max(max(s1, s2), s3) * 0.95);
    b *= 1.0 - 0.10 * (1.0 - sc) * sm;
  } else if (kind < 4.5) {
    // Long: a bright line and a tail of another colour.
    b = mix(O.c1.rgb, O.c0.rgb, smoothstep(0.1, 0.9, up.y));
    b = mix(b, O.c2.rgb, fall(-0.75, -0.25, up.y));
    let line = fall(0.012, 0.030, abs(y - 0.055 + 0.05 * sin(u * 4.0))) * smoothstep(0.12, 0.3, u);
    b = mix(b, O.c3.rgb, line);
    b = mix(b, O.c4.rgb, smoothstep(0.86, 0.93, u));
    b *= 1.0 - 0.16 * (1.0 - sc) * sm;
  } else {
    // Round: two pale collars.
    b = mix(O.c1.rgb, O.c0.rgb, smoothstep(0.1, 0.9, up.y));
    b = mix(b, O.c2.rgb, fall(-0.8, -0.2, up.y));
    let s1 = fall(0.040, 0.058, abs(u - 0.27 - 0.03 * cos(y * 5.0)));
    let s2 = fall(0.038, 0.056, abs(u - 0.66 + 0.03 * cos(y * 5.0)));
    b = mix(b, O.c3.rgb, max(s1, s2) * 0.95);
    b *= 1.0 - 0.12 * (1.0 - sc) * sm;
  }
  var c = lit(b, n, i.w, O.s1.z, 0.22);
  c += (sm * sc * 0.10 * pow(clamp(n.y * 0.6 + 0.5, 0.0, 1.0), 3.0) * vec3<f32>(1.0, 0.9, 0.75) + b * (0.85 - O.s1.z) * 0.42) * F.light.rgb;
  c += b * F.light.w;
  return vec4<f32>(haze(c, i.w), 1.0);
}

@vertex fn vs_fin(i: In) -> Out {
  var o: Out;
  // c: along the fin, out from its root, how soft it is.
  var p = i.p;
  let fl = i.c.z * pow(i.c.y, 1.4);
  let t = O.s0.x * 0.8;
  let s = (lat(p.x + 0.01) - lat(p.x - 0.01)) / 0.02;
  p.z += lat(p.x) + fl * (0.16 * sin(t - i.c.y * 3.2 + i.c.x * 4.0) + 0.07 * sin(t * 1.7 - i.c.y * 5.0 - i.c.x * 7.0));
  p.y += fl * 0.07 * sin(t * 0.8 - i.c.y * 2.6 + i.c.x * 3.0);
  p.x += fl * 0.04 * sin(t * 0.6 + i.c.x * 5.0);
  let w2 = fl * 0.5 * cos(t - i.c.y * 3.2 + i.c.x * 4.0);
  let q = O.m * vec4<f32>(p, 1.0);
  o.w = q.xyz;
  o.n = turn(normalize(vec3<f32>(i.n.x - s * i.n.z + w2 * 0.6, i.n.y + w2 * 0.5, i.n.z)));
  o.c = i.c;
  o.o = i.piv;
  o.pos = F.vp * q;
  return o;
}

@fragment fn fs_fin(i: Out) -> @location(0) vec4<f32> {
  var n = normalize(i.n);
  if (dot(n, F.eye.xyz - i.w) < 0.0) { n = -n; }
  let ray = abs(fract(i.c.x * i.o.x) - 0.5) * 2.0;
  let line = smoothstep(0.45, 1.0, ray);
  let b = i.c.y;
  // c3 root, c4 middle, c5 edge (w: how solid it is); c0 and c1 for a tail of another colour.
  let tail = i.o.y * O.s1.w;
  let root = mix(O.c3.rgb, O.c0.rgb, tail);
  let mid = mix(O.c4.rgb, O.c1.rgb, tail);
  var c = mix(mix(root, mid, smoothstep(0.0, 0.6, b)), mix(O.c5.rgb, O.c1.rgb, tail), smoothstep(0.62, 1.0, b) * 0.9);
  c = mix(c, c * 0.78, line * 0.55 * (1.0 - b * 0.5));
  c = lit(c, n, i.w, 0.35, 0.75) + c * F.light.w;
  let al = mix(O.c5.w, O.c4.w, smoothstep(0.1, 1.0, b));
  let end = 1.0 - 0.038 * (1.0 - ray);
  if (b > end || i.w.y > F.t.w - 0.04) { discard; }
  return vec4<f32>(haze(c, i.w), al);
}

@vertex fn vs_eye(i: In) -> Out {
  var o: Out;
  let q = O.m * vec4<f32>(i.p, 1.0);
  o.w = q.xyz;
  o.n = turn(i.n);
  o.c = i.n;
  // Round again where the fish is stretched, so its shine stays round.
  o.o = normalize(O.m[0].xyz) * i.n.x + normalize(O.m[1].xyz) * i.n.y + normalize(O.m[2].xyz) * i.n.z;
  o.pos = F.vp * q;
  return o;
}

@fragment fn fs_eye(i: Out) -> @location(0) vec4<f32> {
  let m = normalize(i.c);
  let d = normalize(vec3<f32>(0.32, 0.04, O.look.w) + O.look.xyz);
  let c = dot(m, d);
  var b = vec3<f32>(0.98, 0.97, 0.93);
  let ir = mix(O.c0.rgb, O.c1.rgb, smoothstep(0.68, 0.93, c));
  b = mix(b, vec3<f32>(0.20, 0.09, 0.03), smoothstep(0.60, 0.64, c));
  b = mix(b, ir, smoothstep(0.655, 0.70, c));
  b = mix(b, vec3<f32>(0.015, 0.02, 0.05), smoothstep(0.85, 0.875, c));
  let lid = m.y + O.lid.y * m.x;
  let l = smoothstep(O.lid.x - 0.02, O.lid.x + 0.02, lid);
  b = mix(b, O.c2.rgb, l);
  b *= 1.0 - 0.35 * smoothstep(O.lid.x - 0.28, O.lid.x, lid) * (1.0 - l);
  let n = normalize(mix(normalize(i.n), normalize(i.o), 0.85));
  var k = b * (0.74 + 0.34 * clamp(n.y * 0.6 + 0.6, 0.0, 1.0));
  let v = normalize(F.eye.xyz - i.w);
  if (l < 0.5) {
    k += vec3<f32>(1.2 * smoothstep(0.972, 0.982, dot(n, normalize(normalize(vec3<f32>(-0.5, 0.85, 0.75)) + v))));
    k += vec3<f32>(0.22 * smoothstep(0.975, 0.992, dot(n, normalize(normalize(vec3<f32>(0.6, -0.4, 0.8)) + v))));
  }
  return vec4<f32>(haze(k * mix(vec3<f32>(1.0), F.light.rgb, 0.7), i.w), 1.0);
}

// ---- bubbles, food, sparks and dust: one square each

struct Dot {
  @builtin(position) pos: vec4<f32>,
  @location(0) q: vec2<f32>,
  @location(1) @interpolate(flat) k: vec2<f32>,
  @location(2) w: vec3<f32>,
};

fn corner(v: u32) -> vec2<f32> {
  return vec2<f32>(f32((v & 1u) * 2u) - 1.0, f32((v & 2u)) - 1.0);
}

@vertex fn vs_dot(@builtin(vertex_index) vi: u32, @location(0) r: vec3<f32>, @location(1) kz: vec2<f32>) -> Dot {
  var o: Dot;
  let time = F.t.x;
  let k = kz.x;
  let z = kz.y;
  let up = F.t.w - 1.46;
  var p = vec3<f32>(0.0);
  var size = 0.0;
  var a = 1.0;
  if (k < 0.5) {
    let t = fract(r.x + time * (0.13 + 0.06 * z));
    p = vec3<f32>(F.spot.z + (r.y - 0.5) * 0.30 + 0.10 * sin(t * 14.0 + z * 6.0) * t, 1.35 + t * (up + 0.1), -3.6 + r.z * 0.3);
    size = 3.0 + 8.0 * z * z + 4.0 * t;
    a = F.fx.z;
  } else if (k < 1.5) {
    let t = fract(r.x + time * (0.22 + 0.10 * z));
    p = vec3<f32>(F.spot.x - 0.05 + (r.y - 0.5) * (0.55 + t * 0.9) + 0.12 * sin(t * 11.0 + z * 6.0), 1.5 + t * up, -1.9 + (r.z - 0.5) * 0.4);
    size = 5.0 + 17.0 * z * z;
    a = smoothstep(r.y * 0.7, r.y * 0.7 + 0.2, F.fx.x) * F.fx.z;
  } else if (k < 2.5) {
    let t = fract(r.x + time * 0.17);
    p = F.mouth.xyz + vec3<f32>(0.05 * sin(t * 13.0 + z * 6.0) + 0.1 * (r.y - 0.5), t * (F.t.w - F.mouth.y), 0.05);
    size = 4.0 + 9.0 * z * t;
    a = F.mouth.w * step(0.0, F.mouth.w - r.y * 0.8) * F.fx.z;
  } else if (k < 3.5) {
    let f = F.fx.y;
    p = vec3<f32>(F.spot.y + (r.y - 0.5) * 3.4 + 0.15 * sin(f * 2.0 + z * 9.0), F.t.w - max(0.0, f * (0.45 + 0.4 * z) - r.x * 0.7) * 1.1, -0.9 - r.z * 1.6);
    size = select(0.0, 7.0 + 5.0 * z, f > 0.0 && f < 5.0);
    a = fall(3.6, 5.0, f);
  } else if (k < 4.5) {
    let t = fract(r.x + time * 0.8);
    let an = r.y * 6.28;
    p = F.tend.xyz + vec3<f32>(cos(an) * 0.42 * t, sin(an) * 0.36 * t + 0.25 * t, 0.15);
    size = 9.0 * (1.0 - t) + 2.0;
    a = F.tend.w;
  } else {
    let g = F.fx.w;
    p = vec3<f32>(r.x * F.room.x + 0.25 * sin(time * 0.13 + z * 20.0), 0.9 + r.y * (F.t.w - 0.96) + 0.2 * sin(time * 0.11 + r.x * 30.0), -0.2 - r.z * 5.0);
    size = 2.2 + 1.6 * z + g * 6.0 * z * z;
    a = 0.35 + 0.45 * g;
  }
  if (a < 0.02 || p.y > F.t.w - 0.01) { size = 0.0; }
  let c = corner(vi);
  o.q = c;
  o.k = vec2<f32>(k, a);
  o.w = p;
  o.pos = F.vp * vec4<f32>(p + vec3<f32>(c * size * 0.00625, 0.0), 1.0);
  return o;
}

@fragment fn fs_dot(i: Dot) -> @location(0) vec4<f32> {
  let q = vec2<f32>(i.q.x, -i.q.y);
  let r = length(q);
  let k = i.k.x;
  var c = vec4<f32>(0.0);
  if (k < 2.5) {
    let rim = smoothstep(0.62, 0.92, r) * fall(0.93, 1.0, r);
    let hi = fall(0.12, 0.30, length(q - vec2<f32>(-0.38, -0.42)));
    let lo = fall(0.1, 0.5, length(q - vec2<f32>(0.30, 0.42))) * 0.35;
    c = vec4<f32>(mix(vec3<f32>(0.86, 0.97, 1.0), vec3<f32>(1.0, 0.95, 0.76), F.t.z) * mix(vec3<f32>(1.0), F.light.rgb, 0.6), clamp(0.10 + rim * 0.75 + hi + lo, 0.0, 1.0));
  } else if (k < 3.5) {
    c = vec4<f32>(0.96, 0.62, 0.22, select(1.0, 0.0, abs(q.x * 0.8 + q.y * 0.3) > 0.62));
  } else if (k < 4.5) {
    c = vec4<f32>(1.0, 0.98, 0.78, fall(0.0, 1.0, r) * 0.95);
  } else {
    c = vec4<f32>(1.0, 1.0, mix(0.95, 0.70, F.fx.w), fall(0.2, 1.0, r) * 0.6);
  }
  if (r > 1.0) { discard; }
  return vec4<f32>(haze(c.rgb, vec3<f32>(i.w.xy, i.w.z * 0.5)), c.a * i.k.y);
}

// ---- a shoal: the helpers that have no fish of their own. m[3]: middle; s0.x: how far it swam in.

@vertex fn vs_shoal(@builtin(vertex_index) vi: u32, @location(0) r: vec3<f32>, @location(1) kz: vec2<f32>) -> Dot {
  var o: Dot;
  let t = F.t.x;
  let mid = O.m[3].xyz;
  let a = r.x * 6.283;
  let far = sqrt(r.y);
  var p = mid + vec3<f32>(cos(a) * far * O.s0.z + 0.12 * sin(t * 0.7 + r.z * 9.0), sin(a) * far * O.s0.w + 0.07 * sin(t * 0.9 + r.x * 12.0), (r.z - 0.5) * 0.9);
  p.x += (1.0 - O.s0.x) * 6.0;
  let c = corner(vi);
  o.q = c;
  o.k = vec2<f32>(t * 8.0 + kz.y * 9.0, 1.0);
  o.w = p;
  let s = O.s0.y * (0.85 + 0.3 * kz.y);
  o.pos = F.vp * vec4<f32>(p + vec3<f32>(c.x * s, c.y * s * 0.62, 0.0), 1.0);
  return o;
}

@fragment fn fs_shoal(i: Dot) -> @location(0) vec4<f32> {
  var q = vec2<f32>(i.q.x, -i.q.y * 0.62);
  q.y += 0.07 * sin(i.k.x + q.x * 3.0) * smoothstep(-0.2, 1.0, q.x);
  let body = length(vec2<f32>((q.x + 0.18) / 0.68, q.y / 0.27));
  let tail = max(abs(q.y) - (q.x - 0.30) * 0.60, abs(q.x - 0.62) - 0.30);
  let fin = max(abs(q.x + 0.12 + q.y * 0.4) - 0.24, -q.y - 0.40);
  var c = mix(O.c2.rgb, O.c1.rgb, smoothstep(-0.10, 0.02, -q.y));
  c = mix(c, O.c0.rgb, smoothstep(0.08, 0.20, -q.y));
  c = mix(c, O.c4.rgb, smoothstep(0.38, 0.46, q.x));
  c = mix(c, O.c3.rgb, fall(0.02, 0.04, abs(q.y + 0.03)) * smoothstep(-0.35, -0.2, q.x) * fall(0.36, 0.42, q.x));
  if (length(q - vec2<f32>(-0.60, -0.05)) < 0.095) { c = vec3<f32>(1.0); }
  if (length(q - vec2<f32>(-0.61, -0.05)) < 0.060) { c = vec3<f32>(0.03, 0.05, 0.10); }
  c = c * (0.86 + 0.5 * clamp(-q.y * 2.0 + 0.3, 0.0, 1.0)) * F.light.rgb + c * F.light.w;
  if (body > 1.0 && tail > 0.0 && (fin > 0.0 || q.y > 0.0)) { discard; }
  return vec4<f32>(haze(c, i.w), 1.0);
}

// ---- light shafts, added on top. O.s0.x: how strong.

@fragment fn fs_ray(i: Out) -> @location(0) vec4<f32> {
  let p = scr(i.w);
  let t = F.t.x;
  let top = F.t.w;
  let gold = F.t.z;
  let a = (p.x - 4.2 * F.room.y) / (top + 4.14 - p.y);
  var r = n2(vec2<f32>(a * 9.0 + t * 0.05 + 40.0, t * 0.06)) * n2(vec2<f32>(a * 23.0 - t * 0.07 + 90.0, 4.0));
  r = smoothstep(0.16, 0.72, r);
  let dn = fall(top - 0.36, top + 0.02, p.y) * exp(-(top + 0.04 - p.y) * mix(0.42, 0.25, gold));
  let k = r * dn * O.s0.x * mix(0.50, 0.78, gold) * (1.0 - F.t.y * 0.75) * fall(0.2, 1.7, abs(a)) * F.room.w;
  return vec4<f32>(mix(vec3<f32>(0.85, 1.0, 0.98), vec3<f32>(1.0, 0.86, 0.50), gold) * F.light.rgb * k, 1.0);
}
