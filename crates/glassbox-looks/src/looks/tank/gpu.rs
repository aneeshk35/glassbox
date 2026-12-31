//! Draws the water and everything in it into a picture, and only when something in it changed.

use eframe::egui_wgpu::{RenderState, wgpu};
use glam::{Mat4, Vec3, Vec4};

use super::mesh::{self, Build, Mesh, Rnd, Vert};
use crate::kit::gpu::{DEPTH, FORMAT, Target};

/// How many soft shadows the sand can hold.
pub const BLOBS: usize = 24;
/// How many rings the surface can hold.
pub const RINGS: usize = 4;
/// Room for this many things in one picture.
const THINGS: usize = 160;
/// Bytes from one thing's numbers to the next.
const STEP: usize = 256;
/// Pixels across the net of light.
const NET: u32 = 256;
const NET_LEVELS: u32 = 5;
/// Bubbles, food, sparks and dust.
const DOTS: u32 = 420;

/// What is the same for all things. Mirrors `Frame` in water.wgsl.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub vp: Mat4,
    pub eye: Vec4,
    pub t: Vec4,
    pub room: Vec4,
    pub deep: Vec4,
    pub mid: Vec4,
    pub top: Vec4,
    pub light: Vec4,
    pub mouth: Vec4,
    pub tend: Vec4,
    pub fx: Vec4,
    pub spot: Vec4,
    pub blobs: [Vec4; BLOBS],
    pub rings: [Vec4; RINGS],
}

impl Frame {
    pub fn new() -> Frame {
        Frame {
            vp: Mat4::IDENTITY,
            eye: Vec4::ZERO,
            t: Vec4::ZERO,
            room: Vec4::ZERO,
            deep: Vec4::ZERO,
            mid: Vec4::ZERO,
            top: Vec4::ZERO,
            light: Vec4::ZERO,
            mouth: Vec4::ZERO,
            tend: Vec4::ZERO,
            fx: Vec4::ZERO,
            spot: Vec4::ZERO,
            blobs: [Vec4::ZERO; BLOBS],
            rings: [Vec4::ZERO; RINGS],
        }
    }
    fn write(&self, to: &mut Vec<u8>) {
        to.extend(bytemuck::bytes_of(&self.vp.to_cols_array()));
        let one = [
            self.eye, self.t, self.room, self.deep, self.mid, self.top, self.light, self.mouth,
            self.tend, self.fx, self.spot,
        ];
        for v in one.iter().chain(&self.blobs).chain(&self.rings) {
            to.extend(bytemuck::bytes_of(&v.to_array()));
        }
    }
}

/// The numbers of one thing. Mirrors `Thing` in water.wgsl.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thing {
    pub m: Mat4,
    pub s0: Vec4,
    pub s1: Vec4,
    pub g0: Vec4,
    pub g1: Vec4,
    pub look: Vec4,
    pub lid: Vec4,
    pub c: [Vec4; 6],
}

impl Default for Thing {
    fn default() -> Thing {
        Thing {
            m: Mat4::IDENTITY,
            s0: Vec4::ZERO,
            s1: Vec4::ZERO,
            g0: Vec4::new(1.0, 0.0, 0.0, 0.0),
            g1: Vec4::new(0.35, 0.35, 1.0, 0.0),
            look: Vec4::ZERO,
            lid: Vec4::ZERO,
            c: [Vec4::ONE; 6],
        }
    }
}

impl Thing {
    pub fn at(m: Mat4) -> Thing {
        Thing {
            m,
            ..Thing::default()
        }
    }
    fn write(&self, to: &mut Vec<u8>) {
        to.extend(bytemuck::bytes_of(&self.m.to_cols_array()));
        for v in [self.s0, self.s1, self.g0, self.g1, self.look, self.lid]
            .iter()
            .chain(&self.c)
        {
            to.extend(bytemuck::bytes_of(&v.to_array()));
        }
    }
}

/// How a thing is painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skin {
    Back,
    Side,
    Sand,
    Surface,
    Grow,
    Scenery,
    Star,
    Body,
    Eye,
    Fin,
    Ray,
    Dots,
    Shoal,
}

const SKINS: [(Skin, &str, &str); 13] = [
    (Skin::Back, "vs_plain", "fs_back"),
    (Skin::Side, "vs_plain", "fs_side"),
    (Skin::Sand, "vs_sand", "fs_sand"),
    (Skin::Surface, "vs_surface", "fs_surface"),
    (Skin::Grow, "vs_grow", "fs_grow"),
    (Skin::Scenery, "vs_scenery", "fs_grow"),
    (Skin::Star, "vs_plain", "fs_star"),
    (Skin::Body, "vs_body", "fs_body"),
    (Skin::Eye, "vs_eye", "fs_eye"),
    (Skin::Fin, "vs_fin", "fs_fin"),
    (Skin::Ray, "vs_plain", "fs_ray"),
    (Skin::Dots, "vs_dot", "fs_dot"),
    (Skin::Shoal, "vs_shoal", "fs_shoal"),
];

/// A shape in the tank.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Wall,
    Sand,
    Surface,
    Rocks,
    Greens,
    Meadow,
    Coral(usize),
    Chest(usize),
    Star,
    Pad(usize),
    Eye,
    Body(Build),
    Fins(Build),
    Side(Build, usize),
    Mouth(Build),
    /// Squares, this many.
    Dots(u32),
}

/// A picture to draw.
pub struct Scene {
    pub frame: Frame,
    pub things: Vec<(Skin, Shape, Thing)>,
}

struct Part {
    first: u32,
    count: u32,
    base: i32,
}

pub struct Gpu {
    state: RenderState,
    pipes: Vec<wgpu::RenderPipeline>,
    net: Net,
    frame_buf: wgpu::Buffer,
    thing_buf: wgpu::Buffer,
    frame_set: wgpu::BindGroup,
    thing_set: wgpu::BindGroup,
    verts: wgpu::Buffer,
    index: wgpu::Buffer,
    dots: wgpu::Buffer,
    parts: Vec<(Shape, Part)>,
    pub target: Option<Target>,
    samples: u32,
    last: Vec<u8>,
    /// Pictures drawn so far.
    pub drawn: u64,
}

/// The net of light: a small picture with smaller copies of itself.
struct Net {
    draw: wgpu::RenderPipeline,
    half: wgpu::RenderPipeline,
    levels: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
    buf: wgpu::Buffer,
}

fn uniform(binding: u32, dynamic: bool, size: usize) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: wgpu::BufferSize::new(size as u64),
        },
        count: None,
    }
}

fn sampled(binding: u32) -> [wgpu::BindGroupLayoutEntry; 2] {
    let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty,
        count: None,
    };
    [
        entry(
            binding,
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
        ),
        entry(
            binding + 1,
            wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        ),
    ]
}

fn buffer(
    device: &wgpu::Device,
    label: &str,
    size: usize,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (size.max(16) as u64).next_multiple_of(16),
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

struct Pipe<'a> {
    layout: &'a wgpu::PipelineLayout,
    module: &'a wgpu::ShaderModule,
    entries: (&'a str, &'a str),
    buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
    strip: bool,
    depth: Option<bool>,
    samples: u32,
    blend: Option<wgpu::BlendState>,
}

fn pipeline(device: &wgpu::Device, p: &Pipe) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(p.entries.1),
        layout: Some(p.layout),
        vertex: wgpu::VertexState {
            module: p.module,
            entry_point: Some(p.entries.0),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: p.buffers,
        },
        primitive: wgpu::PrimitiveState {
            topology: if p.strip {
                wgpu::PrimitiveTopology::TriangleStrip
            } else {
                wgpu::PrimitiveTopology::TriangleList
            },
            ..wgpu::PrimitiveState::default()
        },
        depth_stencil: p.depth.map(|write| wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(write),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: p.samples,
            ..wgpu::MultisampleState::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: p.module,
            entry_point: Some(p.entries.1),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: FORMAT,
                blend: p.blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl Net {
    fn new(device: &wgpu::Device) -> (Net, wgpu::TextureView, wgpu::Sampler) {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tank net"),
            source: wgpu::ShaderSource::Wgsl(include_str!("net.wgsl").into()),
        });
        let [t, s] = sampled(1);
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tank net"),
            entries: &[uniform(0, false, 16), t, s],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tank net"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipe = |fs| {
            pipeline(
                device,
                &Pipe {
                    layout: &layout,
                    module: &module,
                    entries: ("vs_full", fs),
                    buffers: &[],
                    strip: false,
                    depth: None,
                    samples: 1,
                    blend: None,
                },
            )
        };
        let make = |size: u32, levels: u32| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("tank net"),
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
                mip_level_count: levels,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let texture = make(NET, NET_LEVELS);
        let spare = make(1, 1).create_view(&wgpu::TextureViewDescriptor::default());
        let smp = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("tank net"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..wgpu::SamplerDescriptor::default()
        });
        let buf = buffer(device, "tank net", 16, wgpu::BufferUsages::UNIFORM);
        let view = |level: u32| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: level,
                mip_level_count: Some(1),
                ..wgpu::TextureViewDescriptor::default()
            })
        };
        let levels = (0..NET_LEVELS)
            .map(|l| {
                // Each level is drawn from the one before it.
                let from = if l == 0 { spare.clone() } else { view(l - 1) };
                let set = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("tank net"),
                    layout: &bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&from),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&smp),
                        },
                    ],
                });
                (view(l), set)
            })
            .collect();
        let all = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let net = Net {
            draw: pipe("fs_net"),
            half: pipe("fs_half"),
            levels,
            buf,
        };
        (net, all, smp)
    }

    fn draw(&self, enc: &mut wgpu::CommandEncoder) {
        for (l, (view, set)) in self.levels.iter().enumerate() {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("tank net"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(if l == 0 { &self.draw } else { &self.half });
            pass.set_bind_group(0, set, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

/// All shapes, with one name each. `far`: the sand goes on past the right wall (for the small
/// window, which can look there).
fn shapes(far: bool) -> Vec<(Shape, Mesh)> {
    let end = if far { 27.0 } else { 14.6 };
    let mut v = vec![
        (Shape::Wall, mesh::wall()),
        (Shape::Sand, mesh::sand(-0.8, end)),
        (Shape::Surface, mesh::surface(-0.8, end)),
        (Shape::Rocks, mesh::rocks()),
        (Shape::Greens, mesh::greens()),
        (Shape::Meadow, mesh::meadow()),
        (Shape::Star, mesh::star()),
        (Shape::Eye, mesh::eye()),
    ];
    v.extend(
        mesh::corals()
            .into_iter()
            .enumerate()
            .map(|(i, m)| (Shape::Coral(i), m)),
    );
    v.extend(
        mesh::chest()
            .into_iter()
            .enumerate()
            .map(|(i, m)| (Shape::Chest(i), m)),
    );
    v.extend(
        mesh::pads()
            .into_iter()
            .enumerate()
            .map(|(i, m)| (Shape::Pad(i), m)),
    );
    for k in [Build::Gold, Build::Angel, Build::Dart, Build::Round] {
        let f = mesh::fish(k);
        v.push((Shape::Body(k), f.body));
        v.push((Shape::Fins(k), f.fins));
        for (i, m) in f.side.into_iter().enumerate() {
            v.push((Shape::Side(k, i), m));
        }
        v.push((Shape::Mouth(k), f.mouth));
    }
    v
}

impl Gpu {
    #[allow(
        clippy::too_many_lines,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap
    )]
    pub fn new(state: &RenderState, far: bool, samples: u32) -> Gpu {
        let device = &state.device;
        let (net, net_view, net_smp) = Net::new(device);
        let mut size = Vec::new();
        Frame::new().write(&mut size);
        let [t, s] = sampled(1);
        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tank frame"),
            entries: &[uniform(0, false, size.len()), t, s],
        });
        let thing_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tank thing"),
            entries: &[uniform(0, true, STEP)],
        });
        let frame_buf = buffer(
            device,
            "tank frame",
            size.len(),
            wgpu::BufferUsages::UNIFORM,
        );
        let thing_buf = buffer(
            device,
            "tank things",
            STEP * THINGS,
            wgpu::BufferUsages::UNIFORM,
        );
        let frame_set = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tank frame"),
            layout: &frame_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&net_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&net_smp),
                },
            ],
        });
        let thing_set = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tank thing"),
            layout: &thing_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &thing_buf,
                    offset: 0,
                    size: wgpu::BufferSize::new(STEP as u64),
                }),
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tank"),
            bind_group_layouts: &[Some(&frame_bgl), Some(&thing_bgl)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tank"),
            source: wgpu::ShaderSource::Wgsl(include_str!("water.wgsl").into()),
        });
        let solid = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3, 3 => Float32x3, 4 => Float32x2];
        let small = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2];
        let solid = [Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<Vert>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &solid,
        })];
        let small = [Some(wgpu::VertexBufferLayout {
            array_stride: 20,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &small,
        })];
        // The picture stays solid whatever is drawn over it.
        let keep = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let over = |src_factor, dst_factor| wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor,
                dst_factor,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: keep,
        };
        let glassy = over(
            wgpu::BlendFactor::SrcAlpha,
            wgpu::BlendFactor::OneMinusSrcAlpha,
        );
        let added = over(wgpu::BlendFactor::One, wgpu::BlendFactor::One);
        let pipes = SKINS
            .iter()
            .map(|(skin, vs, fs)| {
                let dots = matches!(skin, Skin::Dots | Skin::Shoal);
                pipeline(
                    device,
                    &Pipe {
                        layout: &layout,
                        module: &module,
                        entries: (vs, fs),
                        buffers: if dots { &small } else { &solid },
                        strip: dots,
                        depth: Some(!matches!(skin, Skin::Fin | Skin::Ray | Skin::Dots)),
                        samples,
                        blend: match skin {
                            Skin::Fin | Skin::Dots => Some(glassy),
                            Skin::Ray => Some(added),
                            _ => None,
                        },
                    },
                )
            })
            .collect();
        let (mut v, mut i, mut parts) = (Vec::<Vert>::new(), Vec::<u32>::new(), Vec::new());
        for (shape, m) in shapes(far) {
            parts.push((
                shape,
                Part {
                    first: i.len() as u32,
                    count: m.i.len() as u32,
                    base: v.len() as i32,
                },
            ));
            v.extend(m.v);
            i.extend(m.i);
        }
        let mut r = Rnd::new(61);
        let dots: Vec<[f32; 5]> = (0..DOTS)
            .map(|k| {
                let kind = match k {
                    0..70 => 0.0,
                    70..200 => 1.0,
                    200..222 => 2.0,
                    222..262 => 3.0,
                    262..300 => 4.0,
                    _ => 5.0,
                };
                [r.next(), r.next(), r.next(), kind, r.next()]
            })
            .collect();
        let full = |label, bytes: &[u8], usage| {
            let b = buffer(device, label, bytes.len(), usage);
            state.queue.write_buffer(&b, 0, bytes);
            b
        };
        log::debug!("tank: {} points, {} triangles", v.len(), i.len() / 3);
        Gpu {
            verts: full(
                "tank points",
                bytemuck::cast_slice(&v),
                wgpu::BufferUsages::VERTEX,
            ),
            index: full(
                "tank triangles",
                bytemuck::cast_slice(&i),
                wgpu::BufferUsages::INDEX,
            ),
            dots: full(
                "tank dots",
                bytemuck::cast_slice(&dots),
                wgpu::BufferUsages::VERTEX,
            ),
            state: state.clone(),
            pipes,
            net,
            frame_buf,
            thing_buf,
            frame_set,
            thing_set,
            parts,
            target: None,
            samples,
            last: Vec::new(),
            drawn: 0,
        }
    }

    /// Draws `scene` at `size` pixels, unless that is what the picture shows already.
    pub fn draw(&mut self, scene: &Scene, size: (u32, u32)) {
        let fresh = Target::ensure(&mut self.target, &self.state, size, self.samples, true);
        let Some(target) = &self.target else { return };
        let mut bytes = Vec::with_capacity(1024 + scene.things.len().min(THINGS) * STEP);
        scene.frame.write(&mut bytes);
        let head = bytes.len();
        for (skin, shape, t) in scene.things.iter().take(THINGS) {
            t.write(&mut bytes);
            debug_assert_eq!((bytes.len() - head) % STEP, 0, "{skin:?} {shape:?}");
        }
        // Which shape each thing has counts too, not just its numbers.
        let mut key = bytes.clone();
        for (skin, shape, _) in &scene.things {
            key.extend(format!("{skin:?}{shape:?}").bytes());
        }
        if !fresh && key == self.last {
            return;
        }
        self.last = key;
        self.drawn += 1;
        let queue = &self.state.queue;
        queue.write_buffer(&self.frame_buf, 0, &bytes[..head]);
        queue.write_buffer(&self.thing_buf, 0, &bytes[head..]);
        queue.write_buffer(
            &self.net.buf,
            0,
            bytemuck::bytes_of(&scene.frame.t.to_array()),
        );
        let mut enc = self
            .state
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("tank"),
            });
        self.net.draw(&mut enc);
        {
            let mut pass = target.pass(&mut enc, [0.1, 0.65, 0.86, 1.0]);
            pass.set_bind_group(0, &self.frame_set, &[]);
            pass.set_index_buffer(self.index.slice(..), wgpu::IndexFormat::Uint32);
            for (k, (skin, shape, _)) in scene.things.iter().take(THINGS).enumerate() {
                let Some(at) = SKINS.iter().position(|(s, _, _)| s == skin) else {
                    continue;
                };
                pass.set_pipeline(&self.pipes[at]);
                #[allow(clippy::cast_possible_truncation)]
                pass.set_bind_group(1, &self.thing_set, &[(k * STEP) as u32]);
                if let Shape::Dots(n) = shape {
                    pass.set_vertex_buffer(0, self.dots.slice(..));
                    pass.draw(0..4, 0..(*n).min(DOTS));
                } else if let Some((_, p)) = self.parts.iter().find(|(s, _)| s == shape) {
                    pass.set_vertex_buffer(0, self.verts.slice(..));
                    pass.draw_indexed(p.first..p.first + p.count, p.base, 0..1);
                }
            }
        }
        queue.submit([enc.finish()]);
    }
}

/// All bubbles, food, sparks and dust.
pub const ALL_DOTS: Shape = Shape::Dots(DOTS);

/// A camera at `eye` that looks through the window from (x0, y0) to (x1, y1) in the front glass.
pub fn window(eye: Vec3, x0: f32, x1: f32, y0: f32, y1: f32) -> Mat4 {
    let (near, far) = (0.5, 30.0);
    let k = near / eye.z;
    let (l, r) = ((x0 - eye.x) * k, (x1 - eye.x) * k);
    let (b, t) = ((y0 - eye.y) * k, (y1 - eye.y) * k);
    let (w, h, d) = (r - l, t - b, far - near);
    Mat4::from_cols(
        Vec4::new(2.0 * near / w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 * near / h, 0.0, 0.0),
        Vec4::new((r + l) / w, (t + b) / h, -far / d, -1.0),
        Vec4::new(0.0, 0.0, -far * near / d, 0.0),
    ) * Mat4::from_translation(-eye)
}
