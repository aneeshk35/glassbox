//! Draws the town into a picture of its own.

use bytemuck::{Pod, Zeroable};
use eframe::egui_wgpu::{RenderState, wgpu};
use glam::{Mat4, Vec3, vec3};

use super::geo::{Span, Vertex};
use super::model::{self, Palette};
use crate::kit::gpu::{FORMAT, Target};

const SHADOW: u32 = 1024;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth16Unorm;

/// One copy of a mesh: the rows of its place in the world, and its colour or light.
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct Inst {
    pub rows: [[f32; 4]; 3],
    pub tint: [f32; 4],
}

impl Inst {
    pub fn new(m: &Mat4, tint: [f32; 4]) -> Inst {
        let t = m.transpose();
        Inst {
            rows: [
                t.x_axis.to_array(),
                t.y_axis.to_array(),
                t.z_axis.to_array(),
            ],
            tint,
        }
    }
}

/// A soft light or a beam (see the shader).
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct Glow {
    pub at: [f32; 4],
    pub color: [f32; 4],
    pub dir: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct Scene {
    pub view: Mat4,
    pub light: Mat4,
    pub sun: [f32; 4],
    pub sun_col: [f32; 4],
    pub up: [f32; 4],
    pub down: [f32; 4],
    pub outage: [f32; 4],
    pub lamp_at: [[f32; 4]; 6],
    pub lamp_col: [[f32; 4]; 6],
    pub isles: [[f32; 4]; 8],
    pub deep: [f32; 4],
    pub near: [f32; 4],
    pub low: [f32; 4],
    pub sea: [f32; 4],
    pub size: [f32; 4],
    pub misc: [f32; 4],
}

/// Everything one picture depends on.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub scene: Scene,
    /// Mesh and copy, sorted by mesh.
    pub things: Vec<(u32, Inst)>,
    pub glows: Vec<Glow>,
    /// Draw the town upside down for the water.
    pub mirror: bool,
}

struct Buf {
    buf: Option<wgpu::Buffer>,
    size: u64,
}

impl Buf {
    fn put(&mut self, s: &RenderState, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if self.buf.is_none() || self.size < data.len() as u64 {
            self.size = (data.len() as u64 * 3 / 2).next_multiple_of(256);
            self.buf = Some(s.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("town copies"),
                size: self.size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(b) = &self.buf {
            s.queue.write_buffer(b, 0, data);
        }
    }
}

struct Meshes {
    palette: Palette,
    verts: wgpu::Buffer,
    index: wgpu::Buffer,
    spans: Vec<Span>,
}

struct Pipes {
    clay: wgpu::RenderPipeline,
    clay_mirror: wgpu::RenderPipeline,
    sea: wgpu::RenderPipeline,
    glow: wgpu::RenderPipeline,
    glow_mirror: wgpu::RenderPipeline,
    shadow: wgpu::RenderPipeline,
    tex_layout: wgpu::BindGroupLayout,
    samples: u32,
}

/// The renderer. Dropping it frees everything.
pub struct Renderer {
    state: RenderState,
    pipes: Pipes,
    meshes: Option<Meshes>,
    main: (wgpu::Buffer, wgpu::BindGroup),
    upside: (wgpu::Buffer, wgpu::BindGroup),
    things: Buf,
    glows: Buf,
    shadow: wgpu::TextureView,
    blank: wgpu::TextureView,
    mirror: Option<Target>,
    out: Option<Target>,
    cmp: wgpu::Sampler,
    smooth: wgpu::Sampler,
    last: Option<Frame>,
    /// The shadows and the mirror picture are one small move old.
    behind: bool,
}

fn depth_view(s: &RenderState, w: u32, h: u32, samples: u32, read: bool) -> wgpu::TextureView {
    let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
    if read {
        usage |= wgpu::TextureUsages::TEXTURE_BINDING;
    }
    s.device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("town depth"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH,
            usage,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

impl Pipes {
    #[allow(clippy::too_many_lines)]
    fn new(s: &RenderState, scene: &wgpu::BindGroupLayout, samples: u32) -> Pipes {
        let d = &s.device;
        let shader = d.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("town"),
            source: wgpu::ShaderSource::Wgsl(include_str!("town.wgsl").into()),
        });
        let frag = wgpu::ShaderStages::FRAGMENT;
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: frag,
            ty,
            count: None,
        };
        let tex_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("town pictures"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                ),
                entry(
                    2,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    3,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
            ],
        });
        let both = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("town"),
            bind_group_layouts: &[Some(scene), Some(&tex_layout)],
            ..Default::default()
        });
        let only = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("town shadow"),
            bind_group_layouts: &[Some(scene)],
            ..Default::default()
        });
        const VERT: [wgpu::VertexAttribute; 3] =
            wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm8x4, 2 => Unorm8x4];
        const INST: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4];
        const GLOW: [wgpu::VertexAttribute; 3] =
            wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4];
        let solid = [
            Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &VERT,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<Inst>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &INST,
            }),
        ];
        let soft = [Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<Glow>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &GLOW,
        })];
        let make = |label: &str,
                    vs: &str,
                    fs: Option<&str>,
                    bufs: &[Option<wgpu::VertexBufferLayout>],
                    front,
                    cull,
                    samples,
                    blend: Option<wgpu::BlendState>| {
            let targets = [Some(wgpu::ColorTargetState {
                format: FORMAT,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })];
            let glow = blend.is_some();
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(if fs.is_some() { &both } else { &only }),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: bufs,
                },
                fragment: fs.map(|f| wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(f),
                    compilation_options: Default::default(),
                    targets: &targets,
                }),
                primitive: wgpu::PrimitiveState {
                    front_face: front,
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(!glow),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: samples,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            })
        };
        let (ccw, cw, back) = (
            wgpu::FrontFace::Ccw,
            wgpu::FrontFace::Cw,
            Some(wgpu::Face::Back),
        );
        let over = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        Pipes {
            clay: make(
                "town clay",
                "clay_v",
                Some("clay_f"),
                &solid,
                ccw,
                back,
                samples,
                None,
            ),
            clay_mirror: make(
                "town mirror",
                "clay_v",
                Some("clay_f"),
                &solid,
                cw,
                back,
                1,
                None,
            ),
            sea: make(
                "town sea",
                "sea_v",
                Some("sea_f"),
                &[],
                ccw,
                None,
                samples,
                None,
            ),
            glow: make(
                "town lights",
                "glow_v",
                Some("glow_f"),
                &soft,
                ccw,
                None,
                samples,
                over,
            ),
            glow_mirror: make(
                "town mirror lights",
                "glow_v",
                Some("glow_f"),
                &soft,
                ccw,
                None,
                1,
                over,
            ),
            shadow: make("town shadow", "shadow_v", None, &solid, ccw, None, 1, None),
            tex_layout,
            samples,
        }
    }
}

impl Renderer {
    pub fn new(s: &RenderState) -> Renderer {
        let d = &s.device;
        let layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("town scene"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let uniform = || {
            let b = d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("town scene"),
                size: size_of::<Scene>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let g = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("town scene"),
                layout: &layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: b.as_entire_binding(),
                }],
            });
            (b, g)
        };
        let blank = d
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("town blank"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        Renderer {
            pipes: Pipes::new(s, &layout, 4),
            meshes: None,
            main: uniform(),
            upside: uniform(),
            things: Buf { buf: None, size: 0 },
            glows: Buf { buf: None, size: 0 },
            shadow: depth_view(s, SHADOW, SHADOW, 1, true),
            blank,
            mirror: None,
            out: None,
            cmp: d.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("town shadow"),
                compare: Some(wgpu::CompareFunction::LessEqual),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            smooth: d.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("town mirror"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            last: None,
            behind: false,
            state: s.clone(),
        }
    }

    fn meshes(&mut self, p: &Palette) {
        use wgpu::util::DeviceExt as _;
        if self.meshes.as_ref().is_some_and(|m| m.palette == *p) {
            return;
        }
        let bin = model::build(p);
        let make = |data: &[u8], usage| {
            self.state
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("town"),
                    contents: data,
                    usage,
                })
        };
        self.meshes = Some(Meshes {
            palette: *p,
            verts: make(bytemuck::cast_slice(&bin.verts), wgpu::BufferUsages::VERTEX),
            index: make(bytemuck::cast_slice(&bin.index), wgpu::BufferUsages::INDEX),
            spans: bin.spans,
        });
        self.last = None;
    }

    /// The size of the picture it holds, in pixels.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.out.as_ref().map(|t| (t.width, t.height))
    }

    /// The picture of `frame` at this size, drawn only when something in it changed.
    pub fn draw(
        &mut self,
        palette: &Palette,
        size: (u32, u32),
        mut frame: Frame,
    ) -> Option<&Target> {
        self.meshes(palette);
        let s = self.state.clone();
        let fresh = Target::ensure(&mut self.out, &s, size, self.pipes.samples, true);
        let out = self.out.as_mut()?;
        let (w, h) = (out.width, out.height);
        if fresh {
            // Half the bytes of the usual depth: a town is shallow.
            out.depth = Some(depth_view(&s, w, h, self.pipes.samples, false));
            self.last = None;
        }
        if frame.mirror {
            let fresh = Target::ensure(
                &mut self.mirror,
                &s,
                ((w / 2).max(1), (h / 2).max(1)),
                1,
                true,
            );
            if let Some(m) = self.mirror.as_mut().filter(|_| fresh) {
                m.depth = Some(depth_view(&s, m.width, m.height, 1, false));
                self.last = None;
            }
        } else {
            self.mirror = None;
        }
        frame.scene.size[0] = w as f32;
        frame.scene.size[1] = h as f32;
        frame.scene.size[2] = f32::from(u8::from(frame.mirror));
        if self.behind || self.last.as_ref() != Some(&frame) {
            // Shadows and the mirror take most of the work; while things move a little they can
            // follow every other frame. A new house or another moment needs them at once.
            let near = self.last.as_ref().is_some_and(|l| {
                l.things.len() == frame.things.len()
                    && l.mirror == frame.mirror
                    && l.scene.view == frame.scene.view
                    && (l.scene.sea[1] - frame.scene.sea[1]).abs() < 0.05
            });
            self.behind = near && !self.behind;
            self.render(&frame);
            self.last = Some(frame);
        }
        self.out.as_ref()
    }

    fn render(&mut self, f: &Frame) {
        let (Some(out), Some(meshes)) = (&self.out, &self.meshes) else {
            return;
        };
        let (s, p) = (&self.state, &self.pipes);
        s.queue
            .write_buffer(&self.main.0, 0, bytemuck::bytes_of(&f.scene));
        if let Some(m) = self.mirror.as_ref().filter(|_| !self.behind) {
            let mut up = f.scene;
            up.view = f.scene.view * Mat4::from_scale(vec3(1.0, -1.0, 1.0));
            up.misc[1] = 1.0;
            up.misc[2] *= m.width as f32 / out.width as f32;
            up.size[0] = m.width as f32;
            up.size[1] = m.height as f32;
            s.queue
                .write_buffer(&self.upside.0, 0, bytemuck::bytes_of(&up));
        }
        let copies: Vec<Inst> = f.things.iter().map(|t| t.1).collect();
        self.things.put(s, bytemuck::cast_slice(&copies));
        self.glows.put(s, bytemuck::cast_slice(&f.glows));
        let Some(things) = &self.things.buf else {
            return;
        };

        let pictures = |mirror: &wgpu::TextureView| {
            s.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("town pictures"),
                layout: &p.tex_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&self.shadow),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.cmp),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(mirror),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.smooth),
                    },
                ],
            })
        };
        let without = pictures(&self.blank);
        let with = self.mirror.as_ref().map(|m| pictures(&m.view));

        // Copies of one mesh lie together: (mesh, first copy, copies).
        let mut runs: Vec<(u32, usize, u32)> = Vec::new();
        for (i, (m, _)) in f.things.iter().enumerate() {
            match runs.last_mut() {
                Some(r) if r.0 == *m => r.2 += 1,
                _ => runs.push((*m, i, 1)),
            }
        }
        let clouds = model::Model::Cloud as u32;
        let solids = |pass: &mut wgpu::RenderPass, sky: bool| {
            pass.set_vertex_buffer(0, meshes.verts.slice(..));
            pass.set_index_buffer(meshes.index.slice(..), wgpu::IndexFormat::Uint32);
            for (m, first, n) in &runs {
                if !sky && *m == clouds {
                    continue;
                }
                let Some(span) = meshes.spans.get(*m as usize) else {
                    continue;
                };
                pass.set_vertex_buffer(1, things.slice((*first * size_of::<Inst>()) as u64..));
                pass.draw_indexed(span.first..span.first + span.count, 0, 0..*n);
            }
        };
        let lights = |pass: &mut wgpu::RenderPass| {
            if let Some(b) = &self.glows.buf
                && !f.glows.is_empty()
            {
                pass.set_vertex_buffer(0, b.slice(..));
                pass.draw(0..6, 0..f.glows.len() as u32);
            }
        };

        let mut e = s
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("town"),
            });
        if !self.behind {
            let mut pass = e.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("town shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&p.shadow);
            pass.set_bind_group(0, &self.main.1, &[]);
            solids(&mut pass, false);
        }
        if let Some(m) = self.mirror.as_ref().filter(|_| !self.behind) {
            let mut pass = m.pass(&mut e, [0.0; 4]);
            pass.set_pipeline(&p.clay_mirror);
            pass.set_bind_group(0, &self.upside.1, &[]);
            pass.set_bind_group(1, &without, &[]);
            solids(&mut pass, false);
            pass.set_pipeline(&p.glow_mirror);
            lights(&mut pass);
        }
        {
            let mut pass = out.pass(&mut e, [0.0; 4]);
            pass.set_pipeline(&p.clay);
            pass.set_bind_group(0, &self.main.1, &[]);
            pass.set_bind_group(1, with.as_ref().unwrap_or(&without), &[]);
            solids(&mut pass, true);
            pass.set_pipeline(&p.sea);
            pass.draw(0..6, 0..1);
            pass.set_pipeline(&p.glow);
            lights(&mut pass);
        }
        s.queue.submit([e.finish()]);
    }
}

/// How high the camera looks down.
const TILT: f32 = 32.0 * std::f32::consts::PI / 180.0;

/// The camera: a flat (not perspective) view from above, `s` points per unit, with the middle of
/// the square at `(cx, cy)` points of a view `w` by `h`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub s: f32,
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
}

impl Camera {
    /// Where a point of the world is in the view, in points.
    pub fn point(&self, p: Vec3) -> egui::Pos2 {
        egui::pos2(
            self.cx + p.x * self.s,
            self.cy + p.z * self.s * TILT.sin() - p.y * self.s * TILT.cos(),
        )
    }
    pub fn matrix(&self) -> Mat4 {
        let (kx, ky) = (2.0 * self.s / self.w, 2.0 * self.s / self.h);
        // Nearer is towards you and up. The town and the sea around it lie within this depth.
        let (near, far) = (34.0, -34.0);
        let k = -1.0 / (near - far);
        Mat4::from_cols(
            [kx, 0.0, 0.0, 0.0].into(),
            [0.0, ky * TILT.cos(), k * TILT.sin(), 0.0].into(),
            [0.0, -ky * TILT.sin(), k * TILT.cos(), 0.0].into(),
            [
                2.0 * self.cx / self.w - 1.0,
                1.0 - 2.0 * self.cy / self.h,
                near / (near - far),
                1.0,
            ]
            .into(),
        )
    }
}

/// The sun's view of the town, for shadows: `reach` units around the square, its shadows drawn
/// from `sun`'s direction.
pub fn sun_view(sun: Vec3, at: Vec3, reach: f32) -> Mat4 {
    let right = Vec3::Y.cross(sun).normalize();
    let up = sun.cross(right);
    let depth = -1.0 / 60.0;
    let rows = [
        (right / reach).extend(-right.dot(at) / reach),
        (up / reach).extend(-up.dot(at) / reach),
        (sun * depth).extend(0.5 - depth * sun.dot(at)),
        [0.0, 0.0, 0.0, 1.0].into(),
    ];
    Mat4::from_cols(rows[0], rows[1], rows[2], rows[3]).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_land_where_the_picture_shows_them() {
        let c = Camera {
            s: 38.0,
            cx: 432.0,
            cy: 452.0,
            w: 900.0,
            h: 745.0,
        };
        for p in [
            vec3(0.0, 0.0, 0.0),
            vec3(3.0, 2.0, -5.0),
            vec3(-8.0, 0.6, 9.0),
        ] {
            let q = c.matrix() * p.extend(1.0);
            assert!(q.z > 0.0 && q.z < 1.0, "{q}");
            let at = c.point(p);
            assert!(((q.x + 1.0) / 2.0 * c.w - at.x).abs() < 0.01);
            assert!(((1.0 - q.y) / 2.0 * c.h - at.y).abs() < 0.01);
        }
        // What is nearer hides what is behind it.
        let z = |p: Vec3| (c.matrix() * p.extend(1.0)).z;
        assert!(z(vec3(0.0, 0.0, 5.0)) < z(vec3(0.0, 0.0, 0.0)));
    }

    #[test]
    fn the_shader_reads() {
        // naga is wgpu's own reader; a mistake in the text would only show on screen.
        let text = include_str!("town.wgsl");
        assert!(text.contains("fn clay_f") && size_of::<Scene>().is_multiple_of(16));
    }
}
