//! Offscreen wgpu renderer for a [`SceneState`].
//!
//! Frame structure (all in one command encoder, submitted on the caller's queue):
//!
//! 1. **Mask pass** (only with a selection): selected objects → single-sample `R8Unorm` mask.
//! 2. **Scene pass**: clear → ground grid → opaque instanced meshes → wireframe lines →
//!    translucent meshes → additive effects (High tier). Colour is `Rgba8UnormSrgb` (linear
//!    blending), depth is `Depth32Float` with reversed Z, MSAA 4× at Medium/High and 1× at Low,
//!    resolved into a sampleable single-sample texture.
//! 3. **Composite pass**: resolved colour + mask → selection outline → output texture in the
//!    requested format (gamma-encoded for non-sRGB formats, as egui expects).
//!
//! These formats are core in WebGPU and available on DX12, Metal, Vulkan and GLES3.
//!
//! GPU memory is bounded: render targets are at most [`MAX_TARGET_SIZE`] on a side and
//! [`TARGET_BUDGET_BYTES`] in total (larger viewports render at a lower resolution and are
//! scaled up), and are recreated only
//! when the size or sample count changes; instance data is uploaded only when the scene changes
//! and the buffer is released when the scene becomes empty; extruded meshes are cached under a
//! vertex budget ([`MAX_EXTRUDE_VERTICES`]) and evicted when no object uses them.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use bytemuck::{Pod, Zeroable};
use eframe::wgpu;
use glam::Vec3;
use glassbox_core::scene::{LightKind, SceneState, Shape};

use crate::anim::{FADE_FRACTION, SPAWN_DURATION_MS, ease_out_back, spawn_progress};
use crate::camera::CameraPose;
use crate::instances::{Batch, InstanceRaw, InstanceSet, MeshKey, build_instances, object_geom};
use crate::mesh::{self, MeshData};
use crate::{Quality, ViewportOptions};

/// Largest render target edge in pixels.
pub const MAX_TARGET_SIZE: u32 = 4096;
/// Memory budget for one set of render targets. A bigger viewport (a 4K fullscreen window, say)
/// is rendered at a lower resolution and scaled up when shown, so it cannot exceed this.
pub const TARGET_BUDGET_BYTES: u64 = 64 * 1024 * 1024;

/// Bytes per pixel of all render targets at `samples` MSAA samples: multisampled colour (only
/// when samples > 1) and depth, plus the single-sample resolved colour, mask and output.
fn bytes_per_pixel(samples: u32) -> u64 {
    let s = u64::from(samples.max(1));
    let msaa_colour = if s > 1 { 4 * s } else { 0 };
    msaa_colour + 4 * s + 4 + 1 + 4
}

/// Render target size for a `width`×`height` viewport: scaled down uniformly (keeping the
/// aspect ratio) so it fits `max_edge` and [`TARGET_BUDGET_BYTES`]. Returns (w, h, scale).
pub fn fit_target(width: u32, height: u32, samples: u32, max_edge: u32) -> (u32, u32, f32) {
    let (w, h) = (width.max(1) as f64, height.max(1) as f64);
    let max_px = (TARGET_BUDGET_BYTES / bytes_per_pixel(samples)) as f64;
    let max_edge = f64::from(max_edge.max(1));
    let scale = 1f64
        .min(max_edge / w)
        .min(max_edge / h)
        .min((max_px / (w * h)).sqrt());
    let fw = ((w * scale).floor() as u32).clamp(1, max_edge as u32);
    let fh = ((h * scale).floor() as u32).clamp(1, max_edge as u32);
    (fw, fh, scale as f32)
}
/// Total vertex budget for cached extruded meshes (about 24 MB of vertex data).
pub const MAX_EXTRUDE_VERTICES: usize = 1_000_000;
/// Most distinct extruded meshes kept at once.
pub const MAX_EXTRUDE_MESHES: usize = 4096;
/// Most additive effect quads per frame (glow sprites + light shafts).
pub const MAX_FX: usize = crate::instances::MAX_GLOW_SPRITES + 256;
/// Rebase spawn times after this long so f32 seconds keep millisecond precision.
const REBASE_AFTER_MS: u64 = 3_600_000;

const SCENE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// Default background colour `#1d1f23` (sRGB); the app passes its palette's.
pub const BACKGROUND_SRGB: [u8; 3] = [0x1d, 0x1f, 0x23];
/// Selection colour `#ff8c1a` (sRGB).
pub const SELECTION_SRGB: [u8; 3] = [0xff, 0x8c, 0x1a];

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb8_to_linear(c: [u8; 3]) -> [f32; 3] {
    c.map(|v| srgb_to_linear(f32::from(v) / 255.0))
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct LightRaw {
    pos_kind: [f32; 4],
    dir_range: [f32; 4],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct FrameRaw {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    cam_right: [f32; 4],
    cam_up: [f32; 4],
    background: [f32; 4],
    fog: [f32; 4],
    grid: [f32; 4],
    sky: [f32; 4],
    ground: [f32; 4],
    select_color: [f32; 4],
    params: [u32; 4],
    lights: [LightRaw; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct CompositeRaw {
    outline: [f32; 4],
    params: [f32; 4],
}

/// One additive effect quad (glow sprite or light shaft). Layout matches `FxIn` in `scene.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct FxRaw {
    /// Start / centre (xyz) and start width / radius (w).
    pub a: [f32; 4],
    /// End (xyz) and end width (w); unused for sprites.
    pub b: [f32; 4],
    /// Linear colour (rgb) and strength (a).
    pub color: [f32; 4],
    /// Kind (0 sprite, 1 shaft), fade-in length, fade-out start, unused.
    pub mode: [f32; 4],
}

struct GpuMesh {
    vertex: wgpu::Buffer,
    index: wgpu::Buffer,
    edges: wgpu::Buffer,
    index_count: u32,
    edge_count: u32,
    vertex_count: usize,
}

struct Targets {
    width: u32,
    height: u32,
    samples: u32,
    msaa: Option<wgpu::TextureView>,
    resolved: wgpu::TextureView,
    depth: wgpu::TextureView,
    mask: wgpu::TextureView,
    output_tex: wgpu::Texture,
    output: wgpu::TextureView,
    composite_bg: wgpu::BindGroup,
}

struct Pipelines {
    samples: u32,
    grid: wgpu::RenderPipeline,
    opaque: wgpu::RenderPipeline,
    transparent: wgpu::RenderPipeline,
    wire: wgpu::RenderPipeline,
    fx: wgpu::RenderPipeline,
}

/// Identifies one scene state well enough to know when instance data must be rebuilt.
///
/// The revision alone is not enough when the caller switches between different `SceneState`s
/// (another session, a timeline replay), so an O(1) fingerprint of the first and last objects and
/// the selection is mixed in. Cloning a scene keeps its key, so callers may pass clones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SceneKey {
    revision: u64,
    len: usize,
    fingerprint: u64,
}

impl SceneKey {
    pub(crate) fn of(scene: &SceneState) -> Self {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let objects = scene.objects();
        for o in objects.first().into_iter().chain(objects.last()) {
            (&o.id, o.spawn_ms, o.revision).hash(&mut h);
        }
        scene.selection().len().hash(&mut h);
        scene.selection().first().hash(&mut h);
        scene.camera_hint().1.hash(&mut h);
        Self {
            revision: scene.revision(),
            len: scene.len(),
            fingerprint: h.finish(),
        }
    }
}

/// What a [`SceneRenderer::render`] call should draw.
#[derive(Clone, Copy, Debug)]
pub struct RenderRequest<'a> {
    /// The scene.
    pub scene: &'a SceneState,
    /// Camera pose.
    pub camera: &'a CameraPose,
    /// Quality tier, clock, animation and background options.
    pub opts: &'a ViewportOptions,
    /// Target width in physical pixels (clamped to 1..=[`MAX_TARGET_SIZE`]).
    pub width: u32,
    /// Target height in physical pixels (clamped to 1..=[`MAX_TARGET_SIZE`]).
    pub height: u32,
    /// Physical pixels per logical point (scales line and outline widths).
    pub pixels_per_point: f32,
}

/// Result of a [`SceneRenderer::render`] call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderOutcome {
    /// GPU work was submitted (false when nothing changed since the last frame).
    pub rendered: bool,
    /// Spawn animations are still running; call again next frame.
    pub animating: bool,
    /// The output texture was (re)created; views handed out earlier are stale.
    pub output_recreated: bool,
}

/// Offscreen scene renderer. Owns all GPU resources of one viewport.
pub struct SceneRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    output_format: wgpu::TextureFormat,
    max_size: u32,

    frame_buf: wgpu::Buffer,
    frame_bg: wgpu::BindGroup,
    composite_buf: wgpu::Buffer,
    composite_bgl: wgpu::BindGroupLayout,
    scene_shader: wgpu::ShaderModule,
    scene_layout: wgpu::PipelineLayout,
    mask_pipeline: wgpu::RenderPipeline,
    composite_pipeline: wgpu::RenderPipeline,
    /// Pipelines per MSAA sample count (at most two entries: 1× and 4×).
    pipelines: Vec<Pipelines>,
    targets: Option<Targets>,

    meshes: HashMap<MeshKey, GpuMesh>,
    extrude_vertices: usize,

    instance_buf: Option<wgpu::Buffer>,
    set: InstanceSet,
    scene_key: Option<SceneKey>,
    bounds: Option<(Vec3, Vec3)>,
    generation: u64,

    fx_buf: Option<wgpu::Buffer>,
    fx: Vec<FxRaw>,

    last_hash: Option<u64>,
}

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

const MESH_VERTEX_ATTRS: [wgpu::VertexAttribute; 2] =
    wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
const INSTANCE_ATTRS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
    2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Unorm8x4, 6 => Uint32
];
const FX_ATTRS: [wgpu::VertexAttribute; 4] =
    wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4];

fn mesh_buffers() -> [Option<wgpu::VertexBufferLayout<'static>>; 2] {
    [
        Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<mesh::Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &MESH_VERTEX_ATTRS,
        }),
        Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<InstanceRaw>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &INSTANCE_ATTRS,
        }),
    ]
}

const ADDITIVE: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

impl SceneRenderer {
    /// Creates the renderer. `output_format` is the format of the texture handed to the caller:
    /// use `Rgba8Unorm` for egui (gamma-encoded output); sRGB formats receive linear output and
    /// let the hardware encode. Any 8-bit RGBA/BGRA format works.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        output_format: wgpu::TextureFormat,
    ) -> Self {
        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glassbox frame"),
            entries: &[uniform_entry(
                0,
                wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
            )],
        });
        let frame_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("glassbox frame uniform"),
            size: std::mem::size_of::<FrameRaw>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glassbox frame"),
            layout: &frame_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_buf.as_entire_binding(),
            }],
        });
        let composite_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glassbox composite"),
            entries: &[
                texture_entry(0),
                texture_entry(1),
                uniform_entry(2, wgpu::ShaderStages::FRAGMENT),
            ],
        });
        let composite_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("glassbox composite uniform"),
            size: std::mem::size_of::<CompositeRaw>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scene_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("glassbox scene.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/scene.wgsl").into()),
        });
        let composite_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("glassbox composite.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/composite.wgsl").into()),
        });
        let scene_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("glassbox scene"),
            bind_group_layouts: &[Some(&frame_bgl)],
            immediate_size: 0,
        });
        let composite_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("glassbox composite"),
            bind_group_layouts: &[Some(&composite_bgl)],
            immediate_size: 0,
        });
        let buffers = mesh_buffers();
        let mask_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glassbox mask"),
            layout: Some(&scene_layout),
            vertex: wgpu::VertexState {
                module: &scene_shader,
                entry_point: Some("vs_mesh"),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &scene_shader,
                entry_point: Some("fs_mask"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: MASK_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let composite_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glassbox composite"),
            layout: Some(&composite_layout),
            vertex: wgpu::VertexState {
                module: &composite_shader,
                entry_point: Some("vs_full"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &composite_shader,
                entry_point: Some("fs_composite"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: output_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let max_size = device
            .limits()
            .max_texture_dimension_2d
            .clamp(1, MAX_TARGET_SIZE);
        Self {
            device: device.clone(),
            queue: queue.clone(),
            output_format,
            max_size,
            frame_buf,
            frame_bg,
            composite_buf,
            composite_bgl,
            scene_shader,
            scene_layout,
            mask_pipeline,
            composite_pipeline,
            pipelines: Vec::new(),
            targets: None,
            meshes: HashMap::new(),
            extrude_vertices: 0,
            instance_buf: None,
            set: InstanceSet::default(),
            scene_key: None,
            bounds: None,
            generation: 0,
            fx_buf: None,
            fx: Vec::new(),
            last_hash: None,
        }
    }

    /// The texture holding the last rendered frame (format = `output_format`), if any.
    pub fn output_texture(&self) -> Option<&wgpu::Texture> {
        self.targets.as_ref().map(|t| &t.output_tex)
    }

    /// A view of the output texture, if any.
    pub fn output_view(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().map(|t| &t.output)
    }

    /// Size of the output texture in pixels, if any.
    pub fn output_size(&self) -> Option<(u32, u32)> {
        self.targets.as_ref().map(|t| (t.width, t.height))
    }

    /// Bounds of the scene as of the last instance upload.
    pub fn scene_bounds(&self) -> Option<(Vec3, Vec3)> {
        self.bounds
    }

    /// Forces the next [`render`](Self::render) call to draw even if nothing changed.
    pub fn invalidate(&mut self) {
        self.last_hash = None;
    }

    fn create_pipelines(&self, samples: u32) -> Pipelines {
        let device = &self.device;
        let buffers = mesh_buffers();
        let ms = wgpu::MultisampleState {
            count: samples,
            mask: !0,
            alpha_to_coverage_enabled: false,
        };
        let depth = |write: bool, compare: wgpu::CompareFunction| {
            Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(write),
                depth_compare: Some(compare),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            })
        };
        let target = |blend: Option<wgpu::BlendState>| {
            [Some(wgpu::ColorTargetState {
                format: SCENE_FORMAT,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })]
        };
        let premul = target(Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        let opaque_t = target(None);
        let additive = target(Some(ADDITIVE));
        let mesh_pipeline =
            |label: &str,
             fs: &str,
             topology: wgpu::PrimitiveTopology,
             depth_state: Option<wgpu::DepthStencilState>,
             targets: &[Option<wgpu::ColorTargetState>]| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&self.scene_layout),
                    vertex: wgpu::VertexState {
                        module: &self.scene_shader,
                        entry_point: Some("vs_mesh"),
                        compilation_options: Default::default(),
                        buffers: &buffers,
                    },
                    primitive: wgpu::PrimitiveState {
                        topology,
                        // Two-sided: negative scales mirror the winding, and planes are seen from
                        // both sides. Normals are flipped toward the viewer in the shader.
                        cull_mode: None,
                        ..wgpu::PrimitiveState::default()
                    },
                    depth_stencil: depth_state,
                    multisample: ms,
                    fragment: Some(wgpu::FragmentState {
                        module: &self.scene_shader,
                        entry_point: Some(fs),
                        compilation_options: Default::default(),
                        targets,
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let opaque = mesh_pipeline(
            "glassbox opaque",
            "fs_opaque",
            wgpu::PrimitiveTopology::TriangleList,
            depth(true, wgpu::CompareFunction::Greater),
            &opaque_t,
        );
        let transparent = mesh_pipeline(
            "glassbox transparent",
            "fs_transparent",
            wgpu::PrimitiveTopology::TriangleList,
            depth(false, wgpu::CompareFunction::Greater),
            &premul,
        );
        let wire = mesh_pipeline(
            "glassbox wire",
            "fs_line",
            wgpu::PrimitiveTopology::LineList,
            depth(true, wgpu::CompareFunction::GreaterEqual),
            &premul,
        );
        let grid = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glassbox grid"),
            layout: Some(&self.scene_layout),
            vertex: wgpu::VertexState {
                module: &self.scene_shader,
                entry_point: Some("vs_grid"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            // Drawn first without depth so ground-level objects always cover it.
            depth_stencil: depth(false, wgpu::CompareFunction::Always),
            multisample: ms,
            fragment: Some(wgpu::FragmentState {
                module: &self.scene_shader,
                entry_point: Some("fs_grid"),
                compilation_options: Default::default(),
                targets: &premul,
            }),
            multiview_mask: None,
            cache: None,
        });
        let fx = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glassbox fx"),
            layout: Some(&self.scene_layout),
            vertex: wgpu::VertexState {
                module: &self.scene_shader,
                entry_point: Some("vs_fx"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<FxRaw>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &FX_ATTRS,
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: depth(false, wgpu::CompareFunction::Greater),
            multisample: ms,
            fragment: Some(wgpu::FragmentState {
                module: &self.scene_shader,
                entry_point: Some("fs_fx"),
                compilation_options: Default::default(),
                targets: &additive,
            }),
            multiview_mask: None,
            cache: None,
        });
        Pipelines {
            samples,
            grid,
            opaque,
            transparent,
            wire,
            fx,
        }
    }

    fn ensure_targets(&mut self, width: u32, height: u32, samples: u32) -> bool {
        if let Some(t) = &self.targets
            && t.width == width
            && t.height == height
            && t.samples == samples
        {
            return false;
        }
        let device = &self.device;
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let make =
            |label: &str, format: wgpu::TextureFormat, samples: u32, usage: wgpu::TextureUsages| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size,
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
            };
        let attach = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let sampled = attach | wgpu::TextureUsages::TEXTURE_BINDING;
        // The scene pass clears these and discards them when it ends, so tile-based GPUs (Apple
        // silicon) can keep them in tile memory and never allocate them. Ignored elsewhere.
        let transient = attach | wgpu::TextureUsages::TRANSIENT_ATTACHMENT;
        let msaa = (samples > 1).then(|| {
            make("glassbox msaa colour", SCENE_FORMAT, samples, transient)
                .create_view(&wgpu::TextureViewDescriptor::default())
        });
        let resolved = make("glassbox resolved colour", SCENE_FORMAT, 1, sampled)
            .create_view(&wgpu::TextureViewDescriptor::default());
        let depth = make("glassbox depth", DEPTH_FORMAT, samples, transient)
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mask = make("glassbox selection mask", MASK_FORMAT, 1, sampled)
            .create_view(&wgpu::TextureViewDescriptor::default());
        let output_tex = make(
            "glassbox output",
            self.output_format,
            1,
            sampled | wgpu::TextureUsages::COPY_SRC,
        );
        let output = output_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let composite_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glassbox composite"),
            layout: &self.composite_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&resolved),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&mask),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.composite_buf.as_entire_binding(),
                },
            ],
        });
        self.targets = Some(Targets {
            width,
            height,
            samples,
            msaa,
            resolved,
            depth,
            mask,
            output_tex,
            output,
            composite_bg,
        });
        true
    }

    fn upload_mesh(&self, data: &MeshData, label: &str) -> GpuMesh {
        use wgpu::util::DeviceExt;
        let device = &self.device;
        // Index buffers must not be empty for some backends; pad with a degenerate pair.
        let edges: &[u32] = if data.edges.is_empty() {
            &[0, 0]
        } else {
            &data.edges
        };
        GpuMesh {
            vertex: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(&data.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            index: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(&data.indices),
                usage: wgpu::BufferUsages::INDEX,
            }),
            edges: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(edges),
                usage: wgpu::BufferUsages::INDEX,
            }),
            index_count: data.indices.len() as u32,
            edge_count: data.edges.len() as u32,
            vertex_count: data.vertices.len(),
        }
    }

    /// Makes sure the built-in mesh for `key` exists (extrudes are handled during upload).
    fn ensure_builtin(&mut self, key: MeshKey) {
        if self.meshes.contains_key(&key) {
            return;
        }
        let data = match key {
            MeshKey::Cube => mesh::unit_cube(),
            MeshKey::Plane => mesh::unit_plane(),
            MeshKey::Cylinder(n) => mesh::unit_cylinder(n),
            MeshKey::Extrude(_) => return,
        };
        let gpu = self.upload_mesh(&data, "glassbox builtin mesh");
        self.meshes.insert(key, gpu);
    }

    fn rebuild_instances(&mut self, scene: &SceneState, now_ms: u64, eye: Vec3) {
        self.generation = self.generation.wrapping_add(1);
        // Build extrude meshes on demand while building instances.
        let mut wanted_extrudes: Vec<MeshKey> = Vec::new();
        let mut new_meshes: Vec<(MeshKey, MeshData)> = Vec::new();
        let mut budget_used = self.extrude_vertices;
        let mut count = self
            .meshes
            .keys()
            .filter(|k| matches!(k, MeshKey::Extrude(_)))
            .count();
        let existing: std::collections::HashSet<MeshKey> = self.meshes.keys().copied().collect();
        let set = build_instances(scene, now_ms, Some(eye), |key, obj| {
            wanted_extrudes.push(key);
            if existing.contains(&key) {
                return true;
            }
            let Shape::Extrude { points, .. } = &obj.shape else {
                return false;
            };
            let Some(data) = mesh::extrude(points) else {
                return false;
            };
            if count >= MAX_EXTRUDE_MESHES
                || budget_used + data.vertices.len() > MAX_EXTRUDE_VERTICES
            {
                log::warn!(
                    "glassbox viewport: extrude mesh budget exhausted; drawing a box instead"
                );
                return false;
            }
            budget_used += data.vertices.len();
            count += 1;
            new_meshes.push((key, data));
            true
        });
        // Evict extrude meshes no object uses any more.
        let wanted: std::collections::HashSet<MeshKey> = wanted_extrudes.into_iter().collect();
        self.meshes
            .retain(|k, _| !matches!(k, MeshKey::Extrude(_)) || wanted.contains(k));
        for (key, data) in new_meshes {
            let gpu = self.upload_mesh(&data, "glassbox extrude mesh");
            self.meshes.insert(key, gpu);
        }
        self.extrude_vertices = self
            .meshes
            .iter()
            .filter(|(k, _)| matches!(k, MeshKey::Extrude(_)))
            .map(|(_, m)| m.vertex_count)
            .sum();
        for b in set
            .opaque
            .iter()
            .chain(&set.transparent)
            .chain(&set.wire)
            .chain(&set.selected)
        {
            self.ensure_builtin(b.mesh);
        }
        // Upload instances (grow by powers of two; release when empty).
        let bytes: &[u8] = bytemuck::cast_slice(&set.instances);
        if bytes.is_empty() {
            self.instance_buf = None;
        } else {
            let needed = bytes.len() as u64;
            let cap = self.instance_buf.as_ref().map_or(0, wgpu::Buffer::size);
            // Shrink when the scene got much smaller so memory follows the scene.
            if cap < needed || cap > needed.saturating_mul(4).max(64 * 1024) {
                let size = needed.next_power_of_two().max(4096);
                self.instance_buf = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("glassbox instances"),
                    size,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            if let Some(buf) = &self.instance_buf {
                self.queue.write_buffer(buf, 0, bytes);
            }
        }
        let mut set = set;
        // The CPU copy is no longer needed; keep only batches and metadata.
        set.instances = Vec::new();
        self.set = set;
        self.bounds = scene
            .bounds()
            .map(|(lo, hi)| (Vec3::from(lo), Vec3::from(hi)));
        self.scene_key = Some(SceneKey::of(scene));
    }

    fn build_frame(&self, req: &RenderRequest<'_>, animate: bool) -> FrameRaw {
        let opts = req.opts;
        let cam = req.camera;
        let aspect = req.width.max(1) as f32 / req.height.max(1) as f32;
        let (right, up, _) = cam.basis();
        let eye = cam.eye();
        let quality = match opts.quality {
            Quality::Low => 0u32,
            Quality::Medium => 1,
            Quality::High => 2,
        };
        let bg = srgb8_to_linear(opts.background_srgb);
        let background = if opts.transparent_background {
            [0.0; 4]
        } else {
            [bg[0], bg[1], bg[2], 1.0]
        };
        let radius = self
            .bounds
            .map_or(10.0, |(lo, hi)| ((hi - lo).length() * 0.5).max(1.0));
        let fog_start = cam.distance * 1.1;
        let fog_end = fog_start + (radius * 2.5).max(cam.distance * 4.0);
        let fog = [
            fog_start,
            fog_end,
            0.85,
            if quality > 0 { 1.0 } else { 0.0 },
        ];
        let grid = req.scene.grid();
        let spacing = if grid.spacing.is_finite() {
            grid.spacing.max(1.0e-3)
        } else {
            1.0
        };
        let half = if grid.size.is_finite() {
            grid.size.max(spacing)
        } else {
            50.0
        };
        let ppp = if req.pixels_per_point.is_finite() {
            req.pixels_per_point.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let fade = (cam.distance * 6.0).max(spacing * 40.0);
        let sel = srgb8_to_linear(SELECTION_SRGB);
        let mut lights = [LightRaw::zeroed(); 8];
        let mut count = 0usize;
        let point_range = (radius * 0.6).max(4.0);
        for l in req.scene.lights().iter().take(8) {
            let kind = match l.kind {
                LightKind::Sun => 0.0,
                LightKind::Point => 1.0,
                LightKind::Spot => 2.0,
            };
            let dir = Vec3::from(l.direction).try_normalize().unwrap_or(-Vec3::Y);
            let c = l.color.map(srgb_to_linear);
            let k = if l.intensity.is_finite() {
                l.intensity.clamp(0.0, 10.0)
            } else {
                1.0
            };
            let pos = Vec3::from(l.position);
            let pos = if pos.is_finite() { pos } else { Vec3::Y * 10.0 };
            lights[count] = LightRaw {
                pos_kind: [pos.x, pos.y, pos.z, kind],
                dir_range: [dir.x, dir.y, dir.z, point_range],
                color: [c[0] * k, c[1] * k, c[2] * k, 0.0],
            };
            count += 1;
        }
        if count == 0 {
            let dir = Vec3::new(-0.4, -1.0, -0.3).normalize();
            lights[0] = LightRaw {
                pos_kind: [0.0, 0.0, 0.0, 0.0],
                dir_range: [dir.x, dir.y, dir.z, point_range],
                color: [0.95, 0.9, 0.82, 0.0],
            };
            count = 1;
        }
        let anim_clock = (req.opts.now_ms as f64 - self.set.base_ms as f64) / 1000.0;
        FrameRaw {
            view_proj: cam.view_proj(aspect).to_cols_array_2d(),
            eye: [
                eye.x,
                eye.y,
                eye.z,
                if animate { anim_clock as f32 } else { 0.0 },
            ],
            cam_right: [right.x, right.y, right.z, SPAWN_DURATION_MS as f32 / 1000.0],
            cam_up: [up.x, up.y, up.z, FADE_FRACTION],
            background,
            fog,
            grid: [half, spacing, fade, (ppp * 1.0).clamp(1.0, 3.0)],
            sky: [0.36, 0.40, 0.48, 0.55],
            ground: [0.12, 0.10, 0.085, spacing],
            select_color: [sel[0], sel[1], sel[2], 0.16],
            params: [
                quality,
                count as u32,
                u32::from(animate),
                u32::from(opts.transparent_background),
            ],
            lights,
        }
    }

    /// Builds glow sprites for emissive objects and light shafts for volumetric lights.
    fn build_fx(&mut self, req: &RenderRequest<'_>, animate: bool) {
        self.fx.clear();
        if req.opts.quality != Quality::High {
            return;
        }
        let objects = req.scene.objects();
        for &idx in &self.set.emissive {
            if self.fx.len() >= MAX_FX {
                break;
            }
            let Some(obj) = objects.get(idx as usize) else {
                continue;
            };
            let t = if animate {
                spawn_progress(req.opts.now_ms, obj.spawn_ms)
            } else {
                1.0
            };
            if t <= 0.0 {
                continue;
            }
            let geom = object_geom(obj);
            let (lo, hi) = geom.world_aabb();
            let mut center = geom.world_center();
            let mut ext = (hi - lo) * 0.5;
            if matches!(obj.shape, Shape::Plane { .. }) {
                ext.y = ext.x.min(ext.z) * 0.2;
            }
            center.y = lo.y + (center.y - lo.y) * ease_out_back(t).max(0.0);
            let radius = ext.length() * 1.6 + 0.05;
            let c = obj.material.color;
            let strength = (obj.material.emissive.clamp(0.0, 4.0) * 0.22).min(0.8) * t;
            self.fx.push(FxRaw {
                a: [center.x, center.y, center.z, radius],
                b: [center.x, center.y, center.z, radius],
                color: [
                    srgb_to_linear(c[0]),
                    srgb_to_linear(c[1]),
                    srgb_to_linear(c[2]),
                    strength,
                ],
                mode: [0.0, 0.0, 1.0, 0.0],
            });
        }
        let (lo, hi) = self
            .bounds
            .unwrap_or((Vec3::new(-5.0, 0.0, -5.0), Vec3::new(5.0, 2.0, 5.0)));
        let center = (lo + hi) * 0.5;
        let radius = ((hi - lo).length() * 0.5).max(2.0);
        for (li, l) in req.scene.lights().iter().enumerate() {
            if !l.volumetric || self.fx.len() >= MAX_FX {
                continue;
            }
            let c = l.color.map(srgb_to_linear);
            let k = l.intensity.clamp(0.0, 10.0).sqrt();
            let dir = Vec3::from(l.direction).try_normalize().unwrap_or(-Vec3::Y);
            match l.kind {
                LightKind::Sun => {
                    // A handful of long, soft shafts slanting along the sun direction and ending
                    // at ground level, scattered over the scene footprint.
                    let shafts = 9u32;
                    let len = (hi.y - lo.y).max(radius) * 1.8;
                    for i in 0..shafts {
                        if self.fx.len() >= MAX_FX {
                            break;
                        }
                        let h1 = hash01(li as u32 * 977 + i * 2 + 1);
                        let h2 = hash01(li as u32 * 977 + i * 2 + 2);
                        let h3 = hash01(li as u32 * 1597 + i * 7 + 3);
                        let ground = Vec3::new(
                            center.x + (h1 - 0.5) * radius * 1.4,
                            lo.y.min(0.0),
                            center.z + (h2 - 0.5) * radius * 1.4,
                        );
                        let start = ground - dir * len;
                        let width = radius * (0.10 + 0.16 * h3);
                        self.fx.push(FxRaw {
                            a: [start.x, start.y, start.z, width * 0.8],
                            b: [ground.x, ground.y, ground.z, width],
                            color: [c[0], c[1] * 0.97, c[2] * 0.9, 0.024 * k * (0.6 + 0.8 * h3)],
                            mode: [1.0, 0.6, 0.7, 0.0],
                        });
                    }
                }
                LightKind::Spot | LightKind::Point => {
                    let pos = Vec3::from(l.position);
                    if !pos.is_finite() {
                        continue;
                    }
                    if l.kind == LightKind::Spot {
                        let reach = if dir.y < -0.05 {
                            ((pos.y - lo.y.min(0.0)) / -dir.y).clamp(1.0, radius * 4.0)
                        } else {
                            radius * 1.5
                        };
                        let end = pos + dir * reach;
                        // Outer cone half-angle ≈ 22° (matches the shader's smoothstep).
                        let w1 = reach * 0.40;
                        self.fx.push(FxRaw {
                            a: [pos.x, pos.y, pos.z, w1 * 0.06],
                            b: [end.x, end.y, end.z, w1],
                            color: [c[0], c[1], c[2], 0.16 * k],
                            mode: [1.0, 0.05, 0.7, 0.0],
                        });
                    }
                    let glow = (radius * 0.08).clamp(0.3, 6.0);
                    self.fx.push(FxRaw {
                        a: [pos.x, pos.y, pos.z, glow],
                        b: [pos.x, pos.y, pos.z, glow],
                        color: [c[0], c[1], c[2], 0.5 * k],
                        mode: [0.0, 0.0, 1.0, 0.0],
                    });
                }
            }
        }
        if self.fx.is_empty() {
            return;
        }
        let bytes: &[u8] = bytemuck::cast_slice(&self.fx);
        let cap = self.fx_buf.as_ref().map_or(0, wgpu::Buffer::size);
        if cap < bytes.len() as u64 {
            let size = (bytes.len() as u64).next_power_of_two().max(4096);
            self.fx_buf = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("glassbox fx"),
                size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(buf) = &self.fx_buf {
            self.queue.write_buffer(buf, 0, bytes);
        }
    }

    /// Renders `req` into the output texture if anything changed since the last call.
    pub fn render(&mut self, req: &RenderRequest<'_>) -> RenderOutcome {
        let samples = if req.opts.quality == Quality::Low {
            1
        } else {
            4
        };
        let (width, height, scale) = fit_target(req.width, req.height, samples, self.max_size);
        let mut outcome = RenderOutcome {
            output_recreated: self.ensure_targets(width, height, samples),
            ..RenderOutcome::default()
        };
        if !self.pipelines.iter().any(|p| p.samples == samples) {
            let created = self.create_pipelines(samples);
            self.pipelines.push(created);
        }
        let key = SceneKey::of(req.scene);
        let now = req.opts.now_ms;
        let stale_base = now.saturating_sub(self.set.base_ms) > REBASE_AFTER_MS
            && self.set.animation_end_ms > now;
        if self.scene_key != Some(key) || stale_base {
            self.rebuild_instances(req.scene, now, req.camera.eye());
        }
        let animate = req.opts.animate && now < self.set.animation_end_ms;
        outcome.animating = animate;

        let req = RenderRequest {
            width,
            height,
            pixels_per_point: req.pixels_per_point * scale,
            ..*req
        };
        let frame = self.build_frame(&req, animate);
        self.build_fx(&req, animate);
        let has_selection = !self.set.selected.is_empty();
        let ppp = if req.pixels_per_point.is_finite() {
            req.pixels_per_point.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let sel = srgb8_to_linear(SELECTION_SRGB);
        let encode_gamma = !self.output_format.is_srgb();
        let composite = CompositeRaw {
            outline: [sel[0], sel[1], sel[2], 1.0],
            params: [
                (2.0 * ppp).clamp(1.5, 6.0),
                if encode_gamma { 1.0 } else { 0.0 },
                if has_selection { 1.0 } else { 0.0 },
                0.0,
            ],
        };

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        bytemuck::bytes_of(&frame).hash(&mut hasher);
        bytemuck::bytes_of(&composite).hash(&mut hasher);
        bytemuck::cast_slice::<FxRaw, u8>(&self.fx).hash(&mut hasher);
        (self.generation, width, height, samples, req.opts.show_grid).hash(&mut hasher);
        let hash = hasher.finish();
        if !outcome.output_recreated && self.last_hash == Some(hash) {
            return outcome;
        }
        self.last_hash = Some(hash);

        self.queue
            .write_buffer(&self.frame_buf, 0, bytemuck::bytes_of(&frame));
        self.queue
            .write_buffer(&self.composite_buf, 0, bytemuck::bytes_of(&composite));
        self.encode_and_submit(&req, has_selection, &frame);
        outcome.rendered = true;
        outcome
    }

    fn draw_batches(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        batches: &[Batch],
        lines: bool,
    ) {
        let Some(instances) = &self.instance_buf else {
            return;
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.frame_bg, &[]);
        let stride = std::mem::size_of::<InstanceRaw>() as u64;
        for b in batches {
            let Some(mesh) = self.meshes.get(&b.mesh) else {
                continue;
            };
            let count = if lines {
                mesh.edge_count
            } else {
                mesh.index_count
            };
            if count == 0 || b.count == 0 {
                continue;
            }
            let start = u64::from(b.start) * stride;
            let end = start + u64::from(b.count) * stride;
            if end > instances.size() {
                continue;
            }
            pass.set_vertex_buffer(0, mesh.vertex.slice(..));
            // Slice the instance buffer instead of using first_instance (not on every backend).
            pass.set_vertex_buffer(1, instances.slice(start..end));
            let index = if lines { &mesh.edges } else { &mesh.index };
            pass.set_index_buffer(index.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..count, 0, 0..b.count);
        }
    }

    fn encode_and_submit(&self, req: &RenderRequest<'_>, has_selection: bool, frame: &FrameRaw) {
        let Some(targets) = &self.targets else {
            return;
        };
        let Some(pipes) = self.pipelines.iter().find(|p| p.samples == targets.samples) else {
            return;
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("glassbox viewport"),
            });
        // 1. Selection mask.
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("glassbox mask"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.mask,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if has_selection {
                self.draw_batches(&mut pass, &self.mask_pipeline, &self.set.selected, false);
            }
        }
        // 2. Scene.
        {
            let bg = frame.background;
            let (view, resolve) = match &targets.msaa {
                Some(msaa) => (msaa, Some(&targets.resolved)),
                None => (&targets.resolved, None),
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("glassbox scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: resolve,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: f64::from(bg[0]),
                            g: f64::from(bg[1]),
                            b: f64::from(bg[2]),
                            a: f64::from(bg[3]),
                        }),
                        store: if resolve.is_some() {
                            wgpu::StoreOp::Discard
                        } else {
                            wgpu::StoreOp::Store
                        },
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let grid = req.scene.grid();
            if req.opts.show_grid && grid.visible {
                pass.set_pipeline(&pipes.grid);
                pass.set_bind_group(0, &self.frame_bg, &[]);
                pass.draw(0..6, 0..1);
            }
            self.draw_batches(&mut pass, &pipes.opaque, &self.set.opaque, false);
            self.draw_batches(&mut pass, &pipes.wire, &self.set.wire, true);
            self.draw_batches(&mut pass, &pipes.transparent, &self.set.transparent, false);
            if !self.fx.is_empty()
                && let Some(fx_buf) = &self.fx_buf
            {
                let bytes = (self.fx.len() * std::mem::size_of::<FxRaw>()) as u64;
                pass.set_pipeline(&pipes.fx);
                pass.set_bind_group(0, &self.frame_bg, &[]);
                pass.set_vertex_buffer(0, fx_buf.slice(0..bytes));
                pass.draw(0..6, 0..self.fx.len() as u32);
            }
        }
        // 3. Composite.
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("glassbox composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.output,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.composite_pipeline);
            pass.set_bind_group(0, &targets.composite_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit(std::iter::once(encoder.finish()));
    }

    /// Copies the output texture back to the CPU as tightly packed RGBA8 rows (BGRA formats are
    /// swizzled). Blocks until the GPU is done; meant for tests and headless snapshots.
    pub fn read_output_rgba8(&self) -> Option<(u32, u32, Vec<u8>)> {
        let targets = self.targets.as_ref()?;
        if self.output_format.block_copy_size(None) != Some(4) {
            return None;
        }
        let (w, h) = (targets.width, targets.height);
        let unpadded = w * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded = unpadded.div_ceil(align) * align;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("glassbox readback"),
            size: u64::from(padded) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("glassbox readback"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &targets.output_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(std::iter::once(encoder.finish()));
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        rx.recv().ok()?.ok()?;
        let data = slice.get_mapped_range().ok()?;
        let mut out = Vec::with_capacity((unpadded * h) as usize);
        for row in data.chunks(padded as usize).take(h as usize) {
            out.extend_from_slice(&row[..unpadded as usize]);
        }
        drop(data);
        buffer.unmap();
        if matches!(
            self.output_format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        ) {
            for px in out.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
        }
        Some((w, h, out))
    }
}

/// Deterministic hash → [0, 1).
fn hash01(x: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846C_A68B);
    h ^= h >> 16;
    (h >> 8) as f32 / (1u32 << 24) as f32
}

#[cfg(test)]
mod tests {
    #[test]
    fn targets_fit_the_budget_and_keep_aspect() {
        use super::{TARGET_BUDGET_BYTES, bytes_per_pixel, fit_target};
        // Small targets are untouched.
        assert_eq!(fit_target(800, 600, 4, 4096), (800, 600, 1.0));
        assert_eq!(fit_target(0, 0, 4, 4096), (1, 1, 1.0));
        for (w, h, s) in [
            (3840, 2160, 4),
            (7680, 4320, 1),
            (5000, 300, 4),
            (300, 9000, 4),
            (2560, 1440, 4),
        ] {
            let (fw, fh, scale) = fit_target(w, h, s, 4096);
            assert!(fw <= 4096 && fh <= 4096);
            assert!(u64::from(fw) * u64::from(fh) * bytes_per_pixel(s) <= TARGET_BUDGET_BYTES);
            let aspect = w as f32 / h as f32;
            let got = fw as f32 / fh as f32;
            assert!((got / aspect - 1.0).abs() < 0.02, "{w}x{h} -> {fw}x{fh}");
            assert!(scale > 0.0 && scale <= 1.0);
        }
    }

    use super::*;

    #[test]
    fn uniform_layout_sizes() {
        // Must match the WGSL struct sizes (std140-compatible: everything 16-byte aligned).
        assert_eq!(std::mem::size_of::<FrameRaw>(), 64 + 10 * 16 + 8 * 48);
        assert_eq!(std::mem::size_of::<FrameRaw>() % 16, 0);
        assert_eq!(std::mem::size_of::<CompositeRaw>(), 32);
        assert_eq!(std::mem::size_of::<FxRaw>(), 64);
    }

    #[test]
    fn colours() {
        let bg = srgb8_to_linear(BACKGROUND_SRGB);
        assert!(bg.iter().all(|c| *c > 0.01 && *c < 0.02));
        let sel = srgb8_to_linear(SELECTION_SRGB);
        assert!((sel[0] - 1.0).abs() < 1e-6 && sel[1] > 0.2 && sel[2] < 0.02);
    }

    #[test]
    fn hash_range() {
        for i in 0..1000 {
            let h = hash01(i);
            assert!((0.0..1.0).contains(&h));
        }
        assert_ne!(hash01(1), hash01(2));
    }
}
