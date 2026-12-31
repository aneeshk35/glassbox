//! The baked glass and the passes that light it.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use eframe::egui_wgpu::{RenderState, wgpu};
use egui::Rect;

use super::pic::{GLASS, Picture, Rnd};
use crate::kit::art;
use crate::kit::gpu::{FORMAT, Target};
use crate::kit::{fade, mix};

/// Colours of blurred light: brighter than white, so half floats.
const LIGHT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Pieces of glass the light table has room for.
pub const CELLS: usize = 1024;
/// Moments the day is cut into.
pub const DAY: usize = 1024;

/// What the glass looks like up close and where every piece is.
pub struct Baked {
    pub w: usize,
    pub h: usize,
    /// Two bytes a pixel: the piece's index plus one.
    pub ids: Vec<u8>,
    /// Lead, lead a little blurred (its relief), cracks, lead much blurred (dirt).
    pub lead: Vec<u8>,
    /// Every other piece index of `ids`, to find what is under the pointer.
    pub pick: Arc<Pick>,
    /// The surface, with its smaller versions.
    glass: Vec<(usize, Vec<u8>)>,
}

/// A small map of which piece is where.
pub struct Pick {
    w: usize,
    h: usize,
    map: Vec<u16>,
}

impl Pick {
    /// The piece of glass at a point (in units).
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub fn at(&self, p: egui::Pos2) -> Option<usize> {
        if !GLASS.contains(p) {
            return None;
        }
        let q = (p - GLASS.min) / GLASS.size();
        let (x, y) = (
            (q.x * self.w as f32) as usize,
            (q.y * self.h as f32) as usize,
        );
        let i = *self
            .map
            .get(y.min(self.h.checked_sub(1)?) * self.w + x.min(self.w.checked_sub(1)?))?;
        usize::from(i).checked_sub(1)
    }
}

/// How to bake.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recipe {
    /// Pixels per unit.
    pub scale: f32,
    /// How much the lead is widened.
    pub heavy: f32,
    /// Lead round every piece.
    pub fine: bool,
    /// Side of the surface texture.
    pub tile: usize,
}

impl Pick {
    /// From a full map, `w` by `h`: every other piece of every other row.
    fn of(map: &[u16], w: usize, h: usize) -> Arc<Pick> {
        let (pw, ph) = (w / 2, h / 2);
        Arc::new(Pick {
            w: pw,
            h: ph,
            map: (0..ph)
                .flat_map(|y| (0..pw).map(move |x| y * 2 * w + x * 2))
                .map(|i| map.get(i).copied().unwrap_or(0))
                .collect(),
        })
    }
}

/// Pixels of the baked glass at `scale` pixels per unit.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(super) fn pixels_at(scale: f32) -> (usize, usize) {
    let px = |v: f32| (v * scale).round().max(8.0) as usize;
    (px(GLASS.width()), px(GLASS.height()))
}

fn id_bytes(map: &[u16]) -> Vec<u8> {
    map.iter().flat_map(|i| i.to_be_bytes()).collect()
}

/// The first light: the same pieces of glass with the lead only traced between them. It takes a
/// few milliseconds, so the window is never missing while [`bake`] works.
pub fn rough(pic: &Picture, want: Recipe) -> (Recipe, Baked) {
    let r = Recipe {
        scale: want.scale.min(0.7),
        tile: want.tile.min(128),
        ..want
    };
    let (w, h) = pixels_at(r.scale);
    let map = pic.cell_map(w, h);
    let line = pic.rough_lead(&map, w, h, r.heavy, r.fine);
    let relief = soften(&line, w, h, 1.5 * r.scale);
    let dirt = soften(&line, w, h, 8.0 * r.scale);
    let lead = (0..w * h)
        .flat_map(|i| [byte(line[i]), byte(relief[i]), 0, byte(dirt[i])])
        .collect();
    let baked = Baked {
        w,
        h,
        ids: id_bytes(&map),
        lead,
        pick: Pick::of(&map, w, h),
        glass: surface(r.tile),
    };
    (r, baked)
}

/// The finished glass. `None` when its lead could not be drawn.
pub fn bake(pic: &Picture, r: Recipe) -> Option<Baked> {
    let (w, h) = pixels_at(r.scale);
    // Four independent jobs; the lead takes longest.
    let (map, crack, glass, sharp) = std::thread::scope(|s| {
        let map = s.spawn(|| pic.cell_map(w, h));
        let crack = s.spawn(|| art::draw(&pic.crack_svg(r.heavy), [w, h]));
        let glass = s.spawn(|| surface(r.tile));
        let sharp = art::draw(&pic.lead_svg(r.heavy, r.fine), [w, h]);
        (map.join(), crack.join(), glass.join(), sharp)
    });
    let (map, crack, glass, sharp) = (map.ok()?, crack.ok()??, glass.ok()?, sharp?);
    let (sharp, crack) = (sharp.pixels(), crack.pixels());
    let line: Vec<f32> = sharp.iter().map(|c| f32::from(c.r()) / 255.0).collect();
    // The widest blur has no detail to lose: a quarter of the pixels is plenty.
    let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
    let mut small = vec![0.0f32; hw * hh];
    for (y, row) in line.chunks_exact(w).enumerate() {
        for (x, v) in row.iter().enumerate() {
            small[y / 2 * hw + x / 2] += v * 0.25;
        }
    }
    let (relief, dirt) = std::thread::scope(|s| {
        let relief = s.spawn(|| soften(&line, w, h, 1.5 * r.scale));
        let dirt = soften(&small, hw, hh, 4.0 * r.scale);
        (relief.join(), dirt)
    });
    let relief = relief.ok()?;
    let mut lead = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            lead.extend([
                sharp[i].r(),
                byte(relief[i]),
                crack[i].r(),
                byte(dirt[y / 2 * hw + x / 2]),
            ]);
        }
    }
    Some(Baked {
        w,
        h,
        ids: id_bytes(&map),
        lead,
        pick: Pick::of(&map, w, h),
        glass,
    })
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0) as u8
}

/// A Gaussian blur of `sigma` pixels, near enough: three running means each way.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn soften(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    // The width of a mean, odd, so that three of them spread as far as the Gaussian.
    let r = (((4.0 * sigma * sigma + 1.0).sqrt() - 1.0) / 2.0).round() as usize;
    let mut a = src.to_vec();
    if r == 0 || w == 0 || h == 0 || src.len() != w * h {
        return a;
    }
    let k = 1.0 / (2 * r + 1) as f32;
    let mut b = vec![0.0f32; a.len()];
    for _ in 0..3 {
        for (from, to) in a.chunks_exact(w).zip(b.chunks_exact_mut(w)) {
            let at = |i: usize| from[i.min(w - 1)];
            let mut sum = from[0] * r as f32 + (0..=r).map(at).sum::<f32>();
            for (x, v) in to.iter_mut().enumerate() {
                *v = sum * k;
                sum += at(x + r + 1) - from[x.saturating_sub(r)];
            }
        }
        // Down, a whole row at a time.
        let row = |i: usize| i.min(h - 1) * w..(i.min(h - 1) + 1) * w;
        let mut sum: Vec<f32> = b[..w].iter().map(|v| v * r as f32).collect();
        for y in 0..=r {
            for (s, v) in sum.iter_mut().zip(&b[row(y)]) {
                *s += v;
            }
        }
        for y in 0..h {
            for (v, s) in a[row(y)].iter_mut().zip(&sum) {
                *v = s * k;
            }
            let (new, old) = (&b[row(y + r + 1)], &b[row(y.saturating_sub(r))]);
            for ((s, n), o) in sum.iter_mut().zip(new).zip(old) {
                *s += n - o;
            }
        }
    }
    a
}

/// Hammered glass: dimples, streaks and ripples that repeat without a seam.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::many_single_char_names
)]
fn surface(side: usize) -> Vec<(usize, Vec<u8>)> {
    const G: usize = 26;
    if side == 0 {
        return Vec::new();
    }
    let mut rnd = Rnd::new(40_503);
    let nf = side as f32;
    let step = nf / G as f32;
    let pts: Vec<[f32; 3]> = (0..G * G)
        .map(|_| [rnd.next(), rnd.next(), 0.6 + rnd.next() * 0.8])
        .collect();
    let mut dimple = vec![0.0f32; side * side];
    for y in 0..side {
        for x in 0..side {
            let (gx, gy) = ((x as f32 / step) as usize, (y as f32 / step) as usize);
            let mut m = 9.0f32;
            for j in 0..3 {
                for i in 0..3 {
                    let p = pts[(gy + j + G - 1) % G * G + (gx + i + G - 1) % G];
                    let dx = (gx as f32 + i as f32 - 1.0 + p[0]) * step - x as f32;
                    let dy = (gy as f32 + j as f32 - 1.0 + p[1]) * step - y as f32;
                    m = m.min((dx * dx + dy * dy).sqrt() / step / p[2]);
                }
            }
            dimple[y * side + x] = m.min(1.0);
        }
    }
    let mut lattice = |n: usize| {
        let a: Vec<f32> = (0..n * n).map(|_| rnd.next()).collect();
        move |u: f32, v: f32| {
            let (u, v) = (u.rem_euclid(1.0) * n as f32, v.rem_euclid(1.0) * n as f32);
            let (x, y) = (u as usize, v as usize);
            let s = |t: f32| t * t * (3.0 - 2.0 * t);
            let (f, g) = (s(u.fract()), s(v.fract()));
            let q = |i: usize, j: usize| a[(y + j) % n * n + (x + i) % n];
            mix(mix(q(0, 0), q(1, 0), f), mix(q(0, 1), q(1, 1), f), g)
        }
    };
    let (n1, n2, n3, n4) = (lattice(4), lattice(9), lattice(22), lattice(48));
    let mut top = Vec::with_capacity(side * side * 4);
    // Dimples are as deep on a small tile as on a large one.
    let deep = 2.6 * nf / 512.0;
    for y in 0..side {
        for x in 0..side {
            let (u, v) = (x as f32 / nf, y as f32 / nf);
            let hx = dimple[y * side + (x + 1) % side] - dimple[y * side + (x + side - 1) % side];
            let hy = dimple[(y + 1) % side * side + x] - dimple[(y + side - 1) % side * side + x];
            let w = n1(u, v);
            let streak = n2(u + 0.18 * w, v * 0.33 + 0.09 * w) * 0.5
                + n3(u + 0.1 * w, v * 0.2) * 0.3
                + n4(u, v * 0.12) * 0.2;
            top.extend([
                byte(0.5 + hx * deep),
                byte(0.5 + hy * deep),
                byte((streak - 0.5) * 1.5 + 0.5),
                byte(w * 0.5 + n2(u, v) * 0.3 + n3(u, v) * 0.2),
            ]);
        }
    }
    let mut out = vec![(side, top)];
    while let Some((s, big)) = out.last().filter(|(s, _)| *s > 1) {
        let half = s / 2;
        let mut small = Vec::with_capacity(half * half * 4);
        for y in 0..half {
            for x in 0..half {
                for c in 0..4 {
                    let at =
                        |i: usize, j: usize| u32::from(big[((y * 2 + j) * s + x * 2 + i) * 4 + c]);
                    small.push(((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8);
                }
            }
        }
        out.push((half, small));
    }
    out
}

/// A bake that may still be running.
pub struct Baking {
    pub recipe: Recipe,
    done: Receiver<Option<Baked>>,
}

impl Baking {
    pub fn start(ctx: &egui::Context, pic: &Arc<Picture>, recipe: Recipe) -> Option<Baking> {
        let (send, done) = channel();
        let (pic, ctx) = (pic.clone(), ctx.clone());
        std::thread::Builder::new()
            .name("glassbox-window".to_owned())
            .spawn(move || {
                let _ = send.send(bake(&pic, recipe));
                ctx.request_repaint();
            })
            .ok()?;
        Some(Baking { recipe, done })
    }
    /// The outer `None`: not ready yet.
    pub fn poll(&self) -> Option<Option<Baked>> {
        match self.done.try_recv() {
            Ok(b) => Some(b),
            Err(TryRecvError::Disconnected) => Some(None),
            Err(TryRecvError::Empty) => None,
        }
    }
}

/// What the shaders are told every frame (`U` in `glass.wgsl`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Uniforms {
    pub view: [f32; 4],
    pub size: [f32; 4],
    pub sheet: [f32; 4],
    pub sheet2: [f32; 4],
    pub sun: [f32; 4],
    pub light: [f32; 4],
    pub time: [f32; 4],
    pub env: [f32; 4],
    pub moon: [f32; 4],
    pub stone: [f32; 4],
    pub hud: [f32; 4],
    pub misc: [f32; 4],
}

impl Uniforms {
    fn flat(&self) -> [[f32; 4]; 12] {
        [
            self.view,
            self.size,
            self.sheet,
            self.sheet2,
            self.sun,
            self.light,
            self.time,
            self.env,
            self.moon,
            self.stone,
            self.hud,
            self.misc,
        ]
    }
    /// What the still stone depends on.
    fn wall(&self) -> [[f32; 4]; 6] {
        [
            self.view,
            self.size,
            self.sheet,
            self.sheet2,
            self.stone,
            self.hud,
        ]
    }
}

/// The compiled shaders: made once, shared by both forms.
pub struct Pipes {
    group: wgpu::BindGroupLayout,
    emit: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    shaft: wgpu::RenderPipeline,
    wall: wgpu::RenderPipeline,
    full: wgpu::RenderPipeline,
    hud: wgpu::RenderPipeline,
    clampy: wgpu::Sampler,
    tiled: wgpu::Sampler,
}

/// Whether this graphics card can hold light brighter than white.
pub fn able(rs: &RenderState) -> bool {
    let f = rs.adapter.get_texture_format_features(LIGHT);
    f.allowed_usages
        .contains(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING)
        && f.flags
            .contains(wgpu::TextureFormatFeatureFlags::FILTERABLE)
}

impl Pipes {
    pub fn new(rs: &RenderState) -> Pipes {
        let dev = &rs.device;
        let module = dev.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("window glass.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("glass.wgsl").into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let buffer = wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let mut entries = vec![
            entry(0, buffer),
            entry(1, buffer),
            entry(2, sampler),
            entry(3, sampler),
        ];
        for b in 4..14 {
            entries.push(entry(
                b,
                wgpu::BindingType::Texture {
                    // The light table holds whole floats, which cannot be blended.
                    sample_type: wgpu::TextureSampleType::Float { filterable: b != 8 },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
            ));
        }
        let group = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("window"),
            entries: &entries,
        });
        let layout = dev.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("window"),
            bind_group_layouts: &[Some(&group)],
            immediate_size: 0,
        });
        let make = |entry: &str, format| {
            dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let sampler = |mode| {
            dev.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: mode,
                address_mode_v: mode,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            })
        };
        Pipes {
            emit: make("fs_emit", LIGHT),
            blur: make("fs_blur", LIGHT),
            shaft: make("fs_shaft", LIGHT),
            wall: make("fs_wall", FORMAT),
            full: make("fs_main", FORMAT),
            hud: make("fs_hud", FORMAT),
            clampy: sampler(wgpu::AddressMode::ClampToEdge),
            tiled: sampler(wgpu::AddressMode::Repeat),
            group,
        }
    }
}

type View = wgpu::TextureView;

/// The textures and passes of one form.
pub struct Scene {
    pub recipe: Recipe,
    hud: bool,
    uniforms: wgpu::Buffer,
    /// Step sizes: emit, blur across, down, wide blur across, down, shafts.
    steps: Vec<wgpu::Buffer>,
    ids: View,
    lead: View,
    glass: View,
    blank: View,
    day: (wgpu::Texture, View),
    cells: (wgpu::Texture, View),
    /// Light as it leaves the glass, half blurred, blurred; half blurred again, blurred wide;
    /// shafts.
    light: [View; 6],

    wall: Option<(View, [[f32; 4]; 6])>,
    groups: Vec<wgpu::BindGroup>,
    target: Option<Target>,
    last: (Uniforms, Vec<[f32; 4]>, Vec<u8>),
}

fn texture(
    rs: &RenderState,
    label: &str,
    (width, height): (u32, u32),
    format: wgpu::TextureFormat,
    target: bool,
    mips: u32,
) -> wgpu::Texture {
    let usage = if target {
        wgpu::TextureUsages::RENDER_ATTACHMENT
    } else {
        wgpu::TextureUsages::COPY_DST
    };
    rs.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: usage | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

fn write(
    rs: &RenderState,
    t: &wgpu::Texture,
    mip: u32,
    (width, height): (u32, u32),
    pixel: u32,
    data: &[u8],
) {
    rs.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: t,
            mip_level: mip,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * pixel),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

fn view(t: &wgpu::Texture) -> View {
    t.create_view(&wgpu::TextureViewDescriptor::default())
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
impl Scene {
    pub fn new(rs: &RenderState, recipe: Recipe, b: &Baked, hud: bool) -> Scene {
        use wgpu::TextureFormat as F;
        let size = (b.w as u32, b.h as u32);
        let ids = texture(rs, "window pieces", size, F::Rg8Unorm, false, 1);
        write(rs, &ids, 0, size, 2, &b.ids);
        let lead = texture(rs, "window lead", size, F::Rgba8Unorm, false, 1);
        write(rs, &lead, 0, size, 4, &b.lead);
        let side = b.glass.first().map_or(1, |(s, _)| *s as u32);
        let glass = texture(
            rs,
            "window surface",
            (side, side),
            F::Rgba8Unorm,
            false,
            b.glass.len().max(1) as u32,
        );
        for (i, (s, data)) in b.glass.iter().enumerate() {
            write(rs, &glass, i as u32, (*s as u32, *s as u32), 4, data);
        }
        let blank = texture(rs, "window blank", (1, 1), F::Rgba8Unorm, false, 1);
        write(rs, &blank, 0, (1, 1), 4, &[0; 4]);
        let day = texture(rs, "window day", (DAY as u32, 1), F::Rgba8Unorm, false, 1);
        let cells = texture(
            rs,
            "window panes",
            (CELLS as u32, 4),
            F::Rgba32Float,
            false,
            1,
        );
        let d = if hud { 2 } else { 1 };
        let sizes = [
            (312 / d, 280 / d),
            (312 / d, 280 / d),
            (312 / d, 280 / d),
            (78, 70),
            (78, 70),
            (208 / d, 186 / d),
        ];
        let light = sizes.map(|s| view(&texture(rs, "window light", s, LIGHT, true, 1)));
        let buffer = |label, size| {
            rs.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let inv = |s: (u32, u32)| [1.0 / s.0 as f32, 1.0 / s.1 as f32];
        let (a, q, s) = (inv(sizes[0]), inv(sizes[3]), inv(sizes[5]));
        let steps = [
            [a[0], a[1], 0.0, 0.0],
            [a[0], a[1], a[0], 0.0],
            [a[0], a[1], 0.0, a[1]],
            [q[0], q[1], q[0] * 0.9, 0.0],
            [q[0], q[1], 0.0, q[1] * 0.9],
            [s[0], s[1], 0.0, 0.0],
        ]
        .iter()
        .map(|v| {
            let b = buffer("window step", 16);
            rs.queue.write_buffer(&b, 0, bytemuck::cast_slice(v));
            b
        })
        .collect();
        Scene {
            recipe,
            hud,
            uniforms: buffer("window", 12 * 16),
            steps,
            ids: view(&ids),
            lead: view(&lead),
            glass: view(&glass),
            blank: view(&blank),
            day: (day.clone(), view(&day)),
            cells: (cells.clone(), view(&cells)),
            light,

            wall: None,
            groups: Vec::new(),
            target: None,
            last: (Uniforms::default(), Vec::new(), Vec::new()),
        }
    }

    fn group(
        &self,
        rs: &RenderState,
        p: &Pipes,
        step: usize,
        wall: &View,
        light: [&View; 4],
    ) -> wgpu::BindGroup {
        let t = |binding, v| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(v),
        };
        rs.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("window"),
            layout: &p.group,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.steps[step].as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&p.clampy),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&p.tiled),
                },
                t(4, &self.ids),
                t(5, &self.lead),
                t(6, &self.glass),
                t(7, &self.day.1),
                t(8, &self.cells.1),
                t(9, wall),
                t(10, light[0]),
                t(11, light[1]),
                t(12, light[2]),
                t(13, light[3]),
            ],
        })
    }

    /// Lights the glass and draws the picture, unless nothing changed since the last time.
    /// `cells` has four rows of [`CELLS`].
    pub fn draw(
        &mut self,
        rs: &RenderState,
        p: &Pipes,
        px: (u32, u32),
        u: Uniforms,
        cells: &[[f32; 4]],
        day: &[u8],
    ) {
        let fresh = Target::ensure(&mut self.target, rs, px, 1, false);
        let Some(target) = &self.target else { return };
        if !fresh && self.last.0 == u && self.last.1 == cells && self.last.2 == day {
            return;
        }
        rs.queue
            .write_buffer(&self.uniforms, 0, bytemuck::cast_slice(&u.flat()));
        if self.last.1 != cells && cells.len() == CELLS * 4 {
            write(
                rs,
                &self.cells.0,
                0,
                (CELLS as u32, 4),
                16,
                bytemuck::cast_slice(cells),
            );
        }
        if self.last.2 != day && day.len() == DAY * 4 {
            write(rs, &self.day.0, 0, (DAY as u32, 1), 4, day);
        }
        let new_wall =
            !self.hud && (fresh || self.wall.as_ref().is_none_or(|(_, k)| *k != u.wall()));
        let size = (target.width, target.height);
        if new_wall && (fresh || self.wall.is_none()) {
            self.wall = Some((
                view(&texture(rs, "window wall", size, FORMAT, true, 1)),
                u.wall(),
            ));
            self.groups.clear();
        }
        if self.groups.is_empty() {
            let no = &self.blank;
            let l = &self.light;
            let wall = self.wall.as_ref().map_or(no, |(v, _)| v);
            let from = |step, v| self.group(rs, p, step, no, [v, no, no, no]);
            self.groups = vec![
                from(0, no),
                from(1, &l[0]),
                from(2, &l[1]),
                from(3, &l[2]),
                from(4, &l[3]),
                from(5, &l[2]),
                self.group(rs, p, 0, wall, [&l[0], &l[2], &l[4], &l[5]]),
            ];
        }
        let mut e = rs
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("window"),
            });
        let mut pass = |v: &View, pipe: &wgpu::RenderPipeline, group: &wgpu::BindGroup| {
            let mut r = e.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("window"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: v,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            r.set_pipeline(pipe);
            r.set_bind_group(0, group, &[]);
            r.draw(0..3, 0..1);
        };
        if new_wall && let Some((v, k)) = &mut self.wall {
            pass(v, &p.wall, &self.groups[0]);
            *k = u.wall();
        }
        for (i, pipe) in [&p.emit, &p.blur, &p.blur, &p.blur, &p.blur, &p.shaft]
            .into_iter()
            .enumerate()
        {
            pass(&self.light[i], pipe, &self.groups[i]);
        }
        pass(
            &target.view,
            if self.hud { &p.hud } else { &p.full },
            &self.groups[6],
        );
        rs.queue.submit([e.finish()]);
        self.last = (u, cells.to_vec(), day.to_vec());
    }

    /// Shows the picture, `alpha` of it.
    pub fn paint(&self, p: &egui::Painter, rect: Rect, alpha: f32) {
        if let Some(t) = &self.target {
            p.image(
                t.id(),
                rect,
                Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                fade(egui::Color32::WHITE, alpha),
            );
        }
    }

    /// Mip level at which the surface is as fine as the pixels, for `per_px` units per pixel.
    pub fn surface_level(&self, per_px: f32, zoom: f32) -> f32 {
        (self.recipe.tile as f32 / 300.0 * zoom * per_px)
            .log2()
            .clamp(0.0, 6.0)
    }
}
