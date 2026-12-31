//! An offscreen picture drawn with a look's own shaders, shown through egui like an image.
//!
//! Shaders are WGSL and must also run on OpenGL (GlassBox's default on Windows): uniform buffers,
//! vertex buffers and sampled textures only; no storage buffers, no compute, at most 16 KB per
//! uniform block, `textureSampleLevel` inside branches and loops.
//!
//! The picture's bytes are shown as they are written, so shaders write finished sRGB values
//! (apply the curve yourself at the end). Alpha is premultiplied.

use eframe::egui_wgpu::{RenderState, wgpu};
use egui::{Rect, TextureId, Vec2};

/// The colour format of every [`Target`].
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Its depth format.
pub const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// A picture to draw into. Dropping it frees its memory.
pub struct Target {
    state: RenderState,
    pub width: u32,
    pub height: u32,
    pub samples: u32,
    /// Drawn into when `samples` > 1.
    many: Option<wgpu::TextureView>,
    /// The finished picture.
    pub view: wgpu::TextureView,
    pub depth: Option<wgpu::TextureView>,
    id: TextureId,
}

impl Target {
    /// Makes `slot` hold a target of this size, keeping the one it has when it fits. Returns
    /// whether it is new (its picture must be drawn).
    pub fn ensure(
        slot: &mut Option<Target>,
        state: &RenderState,
        (width, height): (u32, u32),
        samples: u32,
        depth: bool,
    ) -> bool {
        let max = state.device.limits().max_texture_dimension_2d;
        let (width, height) = (width.clamp(1, max), height.clamp(1, max));
        if slot.as_ref().is_some_and(|t| {
            t.width == width
                && t.height == height
                && t.samples == samples
                && t.depth.is_some() == depth
        }) {
            return false;
        }
        *slot = None;
        let make = |label: &str, format, samples, usage| {
            state
                .device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let attach = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let view = make(
            "look picture",
            FORMAT,
            1,
            attach | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let id = state.renderer.write().register_native_texture(
            &state.device,
            &view,
            wgpu::FilterMode::Linear,
        );
        *slot = Some(Target {
            many: (samples > 1).then(|| make("look samples", FORMAT, samples, attach)),
            depth: depth.then(|| make("look depth", DEPTH, samples, attach)),
            state: state.clone(),
            width,
            height,
            samples,
            view,
            id,
        });
        true
    }

    /// For `painter.image`.
    pub fn id(&self) -> TextureId {
        self.id
    }

    /// Starts drawing into it.
    pub fn pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        clear: [f64; 4],
    ) -> wgpu::RenderPass<'e> {
        let [r, g, b, a] = clear;
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("look"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: self.many.as_ref().unwrap_or(&self.view),
                depth_slice: None,
                resolve_target: self.many.as_ref().map(|_| &self.view),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                    store: if self.many.is_some() {
                        wgpu::StoreOp::Discard
                    } else {
                        wgpu::StoreOp::Store
                    },
                },
            })],
            depth_stencil_attachment: self.depth.as_ref().map(|view| {
                wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }
            }),
            ..Default::default()
        })
    }

    /// Shows it in `rect`.
    pub fn paint(&self, p: &egui::Painter, rect: Rect) {
        p.image(
            self.id,
            rect,
            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        self.state.renderer.write().free_texture(&self.id);
    }
}

/// The pixel size for a box of `size` points, scaled down so it has at most `max_mpx` million
/// pixels (memory and speed on small graphics chips).
pub fn pixels(size: Vec2, ppp: f32, max_mpx: f32) -> (u32, u32) {
    let (w, h) = ((size.x * ppp).max(1.0), (size.y * ppp).max(1.0));
    let k = (max_mpx * 1.0e6 / (w * h)).sqrt().min(1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let r = |v: f32| (v * k).round().max(1.0) as u32;
    (r(w), r(h))
}
