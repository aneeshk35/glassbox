// The net of light that waves throw: drawn small and used everywhere. It repeats at its edges.

@group(0) @binding(0) var<uniform> t: vec4<f32>;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var smp: sampler;

struct Out {
  @builtin(position) pos: vec4<f32>,
  @location(0) u: vec2<f32>,
};

@vertex fn vs_full(@builtin(vertex_index) i: u32) -> Out {
  var o: Out;
  let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
  o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
  o.u = vec2<f32>(p.x, 1.0 - p.y);
  return o;
}

@fragment fn fs_net(o: Out) -> @location(0) vec4<f32> {
  let p = fract(o.u) * 6.28318 - 250.0;
  var i = p;
  var c = 1.0;
  let t0 = t.x * 0.42 + 23.0;
  for (var n = 0; n < 5; n++) {
    let s = t0 * (1.0 - 3.5 / f32(n + 1));
    i = p + vec2<f32>(cos(s - i.x) + sin(s + i.y), sin(s - i.y) + cos(s + i.x));
    c += 1.0 / length(vec2<f32>(p.x / (sin(i.x + s) / 0.005), p.y / (cos(i.y + s) / 0.005)));
  }
  c = 1.17 - pow(c / 5.0, 1.4);
  c = pow(abs(c), 7.0);
  return vec4<f32>(vec3<f32>(clamp(c, 0.0, 1.0)), 1.0);
}

@fragment fn fs_half(o: Out) -> @location(0) vec4<f32> {
  return textureSample(src, smp, o.u);
}
