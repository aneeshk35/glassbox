// GlassBox viewport: final composite. Reads the resolved (linear, premultiplied) scene colour and
// the single-sample selection mask, draws the orange selection outline around the mask's
// silhouette and writes the output texture (gamma-encoded when the output format is not sRGB,
// which is what egui expects for native textures).

struct Composite {
    // linear outline colour, a = opacity
    outline: vec4<f32>,
    // x outline radius (px), y encode gamma (0/1), z has selection (0/1), w unused
    params: vec4<f32>,
};

@group(0) @binding(0) var scene_tex: texture_2d<f32>;
@group(0) @binding(1) var mask_tex: texture_2d<f32>;
@group(0) @binding(2) var<uniform> comp: Composite;

struct FullOut {
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs_full(@builtin(vertex_index) vi: u32) -> FullOut {
    // One triangle covering the screen.
    let x = f32((vi << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vi & 2u) * 2.0 - 1.0;
    var out: FullOut;
    out.clip = vec4<f32>(x, y, 0.0, 1.0);
    return out;
}

fn mask_at(p: vec2<i32>, size: vec2<i32>) -> f32 {
    let q = clamp(p, vec2<i32>(0), size - vec2<i32>(1));
    return textureLoad(mask_tex, q, 0).r;
}

fn gamma_from_linear(rgb: vec3<f32>) -> vec3<f32> {
    let lo = rgb * 12.92;
    let hi = 1.055 * pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, rgb < vec3<f32>(0.0031308));
}

@fragment
fn fs_composite(in: FullOut) -> @location(0) vec4<f32> {
    let px = vec2<i32>(in.clip.xy);
    var c = textureLoad(scene_tex, px, 0);
    if comp.params.z > 0.5 {
        let size = vec2<i32>(textureDimensions(mask_tex));
        let centre = mask_at(px, size);
        if centre < 0.5 {
            let r = max(comp.params.x, 1.0);
            var cover = 0.0;
            // Two rings of 16 taps: radius r and r / 2, weighted for a soft anti-aliased edge.
            for (var i = 0; i < 16; i = i + 1) {
                let a = f32(i) * 0.39269908; // 2π / 16
                let dir = vec2<f32>(cos(a), sin(a));
                let outer = mask_at(px + vec2<i32>(round(dir * r)), size);
                let inner = mask_at(px + vec2<i32>(round(dir * r * 0.5)), size);
                cover = max(cover, max(outer * 0.75, inner));
            }
            let a = clamp(cover, 0.0, 1.0) * comp.outline.a;
            c = vec4<f32>(comp.outline.rgb * a, a) + c * (1.0 - a);
        }
    }
    if comp.params.y > 0.5 {
        // Premultiplied linear → premultiplied gamma. Additive light on top of translucent
        // pixels (HUD mode) can exceed alpha; that excess is encoded separately so egui still
        // adds it. A small threshold absorbs 8-bit quantisation differences between the sRGB
        // colour channels and the linear alpha channel, which the steep gamma curve near zero
        // would otherwise amplify into visible speckles.
        let a = clamp(c.a, 0.0, 1.0);
        let straight = clamp(c.rgb / max(a, 1e-5), vec3<f32>(0.0), vec3<f32>(1.0));
        let excess = max(c.rgb - straight * a - vec3<f32>(0.008), vec3<f32>(0.0));
        let rgb = gamma_from_linear(straight) * a + gamma_from_linear(min(excess, vec3<f32>(1.0)));
        c = vec4<f32>(min(rgb, vec3<f32>(1.0)), a);
    }
    return c;
}
