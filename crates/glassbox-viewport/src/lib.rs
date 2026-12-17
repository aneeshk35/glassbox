//! GlassBox 3D viewport.
//!
//! INTERFACE CONTRACT (the app depends on these exact names/signatures):
//! ```text
//! pub enum Quality { Low, Medium, High }                 // Clone, Copy, PartialEq, Eq, Debug, Default(=Medium)
//! pub struct ViewportOptions { pub quality: Quality, pub now_ms: u64, pub animate: bool,
//!                              pub show_grid: bool, pub transparent_background: bool,
//!                              pub background_srgb: [u8; 3] }
//! pub struct ViewportResponse { pub needs_repaint: bool, pub hovered: Option<String>,
//!                               pub user_moved_camera: bool, pub fit_requested: bool }
//! pub struct Viewport;
//! Viewport::new(render_state: &eframe::egui_wgpu::RenderState) -> Viewport
//! Viewport::ui(&mut self, ui: &mut egui::Ui, scene: &glassbox_core::scene::SceneState,
//!              opts: &ViewportOptions) -> ViewportResponse    // fills ui.available_rect_before_wrap()
//! Viewport::reset_camera(&mut self)
//! Viewport::gpu_name(&self) -> &str
//! ```
//!
//! # How it works
//!
//! [`Viewport`] owns a [`SceneRenderer`] that draws the scene into an offscreen texture with
//! its own command encoder (so it does not depend on egui's render pass having a depth buffer),
//! registers that texture with egui as a native texture, and shows it as an image filling the
//! widget rect. It re-renders only when something visible changed (scene revision, camera, size,
//! quality, running spawn animations), so an idle viewport costs no GPU time.
//!
//! The pure-CPU parts — [`camera`] math, [`mesh`] generation, [`triangulate`] (ear clipping),
//! [`instances`] (scene → GPU records), [`pick`] (ray casting) and [`anim`] (spawn easing) —
//! are separate modules with unit tests.
//!
//! Lighting tiers: **Low** is flat colour with a fixed key light (no MSAA). **Medium** adds
//! hemisphere ambient, up to eight scene lights (Lambert + subtle Blinn specular), contact
//! darkening near the ground and distance fog, with 4× MSAA. **High** adds glow sprites for
//! emissive objects and light shafts for `volumetric` lights. The shafts are a cheap
//! approximation — additive, depth-tested soft billboards — not real volumetric scattering:
//! they are not shadowed by geometry.

pub mod anim;
pub mod camera;
pub mod instances;
pub mod mesh;
pub mod pick;
pub mod renderer;
pub mod triangulate;

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui_wgpu;
use eframe::wgpu;
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2, pos2, vec2};
use glam::Vec3;
use glassbox_core::scene::SceneState;

pub use camera::CameraPose;
pub use renderer::{RenderOutcome, RenderRequest, SceneRenderer};

use camera::{FrameContext, auto_frame_target, ease_toward, fit_bounds};
use pick::PickIndex;
use renderer::SceneKey;

/// Rendering quality tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Quality {
    /// Flat shading, no MSAA-dependent effects, no fog or light shafts. For integrated GPUs.
    Low,
    /// Lambert + hemisphere lighting, distance fog, selection outline.
    #[default]
    Medium,
    /// Medium + light shafts for `volumetric` lights + emissive glow.
    High,
}

impl Quality {
    /// Short lowercase label ("low", "medium", "high").
    pub fn label(self) -> &'static str {
        match self {
            Quality::Low => "low",
            Quality::Medium => "medium",
            Quality::High => "high",
        }
    }
}

/// Per-frame options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportOptions {
    /// Rendering quality tier.
    pub quality: Quality,
    /// Current wall-clock time (ms since epoch) for spawn animations.
    pub now_ms: u64,
    /// Play build-out animations (off when scrubbing the timeline).
    pub animate: bool,
    /// Draw the ground grid (the scene's own grid settings can also hide it).
    pub show_grid: bool,
    /// HUD mode: clear to transparent instead of the background.
    pub transparent_background: bool,
    /// Background (clear and fog) colour, sRGB, from the app's palette. The grid lines darken a
    /// light background instead of lightening it.
    pub background_srgb: [u8; 3],
}

impl Default for ViewportOptions {
    fn default() -> Self {
        Self {
            quality: Quality::default(),
            now_ms: 0,
            animate: true,
            show_grid: true,
            transparent_background: false,
            background_srgb: renderer::BACKGROUND_SRGB,
        }
    }
}

/// What happened this frame.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ViewportResponse {
    /// An animation is running; request another frame.
    pub needs_repaint: bool,
    /// Object id under the mouse pointer, if any.
    pub hovered: Option<String>,
    /// The user orbited/panned/zoomed this frame (the app stops auto-framing).
    pub user_moved_camera: bool,
    /// The user asked the view to fit the scene this frame (double-click, or F / Home).
    pub fit_requested: bool,
}

/// After the user moves the camera, automatic framing stays off for this long.
pub const AUTO_FRAME_IDLE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq)]
struct HoverCache {
    pos: Pos2,
    rect: Rect,
    pose: CameraPose,
    key: SceneKey,
    animating: bool,
    result: Option<usize>,
}

/// The viewport widget: an orbitable, pickable 3D view of a [`SceneState`].
pub struct Viewport {
    gpu_name: String,
    device: wgpu::Device,
    renderer: SceneRenderer,
    egui_renderer: Arc<egui::mutex::RwLock<egui_wgpu::Renderer>>,
    texture_id: Option<egui::TextureId>,
    camera: CameraPose,
    goal: Option<CameraPose>,
    initialized: bool,
    last_user_move: Option<Instant>,
    seen_scene: Option<SceneKey>,
    seen_hint_rev: Option<u64>,
    pick_index: PickIndex,
    pick_key: Option<SceneKey>,
    hover: Option<HoverCache>,
    animating: bool,
    /// Width / height of the widget rect as of the last frame (for framing).
    aspect: f32,
}

impl Viewport {
    /// Creates the viewport and its GPU resources on eframe's wgpu device.
    pub fn new(render_state: &egui_wgpu::RenderState) -> Self {
        let renderer = SceneRenderer::new(
            &render_state.device,
            &render_state.queue,
            wgpu::TextureFormat::Rgba8Unorm,
        );
        Self {
            gpu_name: render_state.adapter.get_info().name,
            device: render_state.device.clone(),
            renderer,
            egui_renderer: render_state.renderer.clone(),
            texture_id: None,
            camera: CameraPose::default(),
            goal: None,
            initialized: false,
            last_user_move: None,
            seen_scene: None,
            seen_hint_rev: None,
            pick_index: PickIndex::default(),
            pick_key: None,
            hover: None,
            animating: false,
            aspect: 16.0 / 9.0,
        }
    }

    /// Current camera pose.
    pub fn camera(&self) -> CameraPose {
        self.camera
    }

    /// Draws the viewport into `ui.available_rect_before_wrap()` and handles its input.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        scene: &SceneState,
        opts: &ViewportOptions,
    ) -> ViewportResponse {
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        let mut out = ViewportResponse::default();
        let now = Instant::now();
        if rect.width() >= 1.0 && rect.height() >= 1.0 {
            self.aspect = rect.width() / rect.height();
        }
        // Keyboard shortcuts only when no text field (or other widget) has keyboard focus.
        let keys_free = !ui.ctx().egui_wants_keyboard_input();
        let (dt, ppp, scroll, zoom, shift, frame_key) = ui.input(|i| {
            (
                i.stable_dt,
                i.pixels_per_point,
                i.smooth_scroll_delta,
                i.zoom_delta(),
                i.modifiers.shift,
                keys_free && (i.key_pressed(egui::Key::Home) || i.key_pressed(egui::Key::F)),
            )
        });

        // --- input
        let mut moved = false;
        if response.dragged() {
            let d = response.drag_delta();
            let pan = response.dragged_by(egui::PointerButton::Secondary)
                || response.dragged_by(egui::PointerButton::Middle)
                || (response.dragged_by(egui::PointerButton::Primary) && shift);
            if d != Vec2::ZERO {
                if pan {
                    self.camera.pan(glam::Vec2::new(d.x, d.y), rect.height());
                    ui.ctx().set_cursor_icon(egui::CursorIcon::AllScroll);
                } else if response.dragged_by(egui::PointerButton::Primary) {
                    self.camera.orbit(glam::Vec2::new(d.x, d.y));
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                moved = true;
            }
        }
        if response.contains_pointer() {
            if scroll.y.abs() > f32::EPSILON {
                self.camera.zoom((-scroll.y * 0.0018).exp());
                moved = true;
            }
            if (zoom - 1.0).abs() > 1.0e-4 && zoom.is_finite() && zoom > 0.0 {
                self.camera.zoom(1.0 / zoom);
                moved = true;
            }
        }
        if moved {
            self.goal = None;
            self.last_user_move = Some(now);
            out.user_moved_camera = true;
        }
        if response.double_clicked() || (response.contains_pointer() && frame_key) {
            self.goal = Some(self.fit_pose(scene));
            out.fit_requested = true;
        }

        // --- automatic framing
        self.auto_frame(scene, now);
        if let Some(goal) = self.goal
            && ease_toward(&mut self.camera, &goal, dt)
        {
            self.goal = None;
        }

        // --- render
        let w = (rect.width() * ppp).round();
        let h = (rect.height() * ppp).round();
        if w >= 1.0 && h >= 1.0 && w.is_finite() && h.is_finite() {
            let outcome = self.renderer.render(&RenderRequest {
                scene,
                camera: &self.camera,
                opts,
                width: w as u32,
                height: h as u32,
                pixels_per_point: ppp,
            });
            self.animating = outcome.animating;
            if outcome.output_recreated || self.texture_id.is_none() {
                self.register_texture();
            }
            if let Some(id) = self.texture_id {
                ui.painter_at(rect).image(
                    id,
                    rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        }
        out.needs_repaint = self.animating || self.goal.is_some();

        // --- hover picking
        if !response.dragged()
            && let Some(pos) = response.hover_pos()
        {
            out.hovered = self
                .pick_at(scene, rect, pos, opts)
                .and_then(|i| scene.objects().get(i))
                .map(|o| o.id.clone());
        } else {
            self.hover = None;
        }

        self.paint_overlay(ui, rect, scene, opts);
        if let Some(id) = &out.hovered {
            response.on_hover_text_at_pointer(id.as_str());
        }
        out
    }

    /// Eases the camera back to framing everything and re-enables automatic framing.
    pub fn reset_camera(&mut self) {
        let d = CameraPose::default();
        self.goal = Some(match self.renderer.scene_bounds() {
            Some((lo, hi)) => fit_bounds(lo, hi, d.yaw, d.pitch, self.aspect),
            None => d,
        });
        self.last_user_move = None;
    }

    /// Name of the GPU adapter.
    pub fn gpu_name(&self) -> &str {
        &self.gpu_name
    }

    fn fit_pose(&self, scene: &SceneState) -> CameraPose {
        let base = self.goal.unwrap_or(self.camera);
        match scene.bounds() {
            Some((lo, hi)) => fit_bounds(
                Vec3::from(lo),
                Vec3::from(hi),
                base.yaw,
                base.pitch,
                self.aspect,
            ),
            None => CameraPose::default(),
        }
    }

    fn auto_frame(&mut self, scene: &SceneState, now: Instant) {
        let key = SceneKey::of(scene);
        let (hint, hint_rev) = scene.camera_hint();
        let hint_changed = self.seen_hint_rev != Some(hint_rev);
        let scene_changed = self.seen_scene != Some(key);
        self.seen_hint_rev = Some(hint_rev);
        self.seen_scene = Some(key);
        if !(hint_changed || scene_changed) {
            return;
        }
        let idle = self
            .last_user_move
            .is_none_or(|t| now.saturating_duration_since(t) >= AUTO_FRAME_IDLE);
        if !idle && self.initialized {
            return;
        }
        let target = auto_frame_target(&FrameContext {
            hint,
            hint_changed,
            bounds: scene
                .bounds()
                .map(|(lo, hi)| (Vec3::from(lo), Vec3::from(hi))),
            base: self.goal.unwrap_or(self.camera),
            aspect: self.aspect,
        });
        if let Some(t) = target {
            if self.initialized {
                self.goal = Some(t);
            } else {
                self.camera = t;
                self.goal = None;
            }
        }
        self.initialized = true;
    }

    fn register_texture(&mut self) {
        let Some(view) = self.renderer.output_view() else {
            return;
        };
        let mut r = self.egui_renderer.write();
        match self.texture_id {
            Some(id) => {
                r.update_egui_texture_from_wgpu_texture(
                    &self.device,
                    view,
                    wgpu::FilterMode::Linear,
                    id,
                );
            }
            None => {
                self.texture_id =
                    Some(r.register_native_texture(&self.device, view, wgpu::FilterMode::Linear));
            }
        }
    }

    fn pick_at(
        &mut self,
        scene: &SceneState,
        rect: Rect,
        pos: Pos2,
        opts: &ViewportOptions,
    ) -> Option<usize> {
        let key = SceneKey::of(scene);
        if let Some(h) = &self.hover
            && h.pos == pos
            && h.rect == rect
            && h.pose == self.camera
            && h.key == key
            && h.animating == self.animating
        {
            return h.result;
        }
        if self.pick_key != Some(key) {
            self.pick_index = PickIndex::build(scene);
            self.pick_key = Some(key);
        }
        let ndc = glam::Vec2::new(
            (pos.x - rect.left()) / rect.width().max(1.0) * 2.0 - 1.0,
            1.0 - (pos.y - rect.top()) / rect.height().max(1.0) * 2.0,
        );
        let aspect = rect.width().max(1.0) / rect.height().max(1.0);
        let (origin, dir) = self.camera.ray(ndc, aspect);
        let objects = scene.objects();
        let animating = self.animating && opts.animate;
        let now_ms = opts.now_ms;
        let result = self
            .pick_index
            .pick(scene, origin, dir, |i| {
                !animating || objects.get(i).is_some_and(|o| o.spawn_ms <= now_ms)
            })
            .map(|(i, _)| i);
        self.hover = Some(HoverCache {
            pos,
            rect,
            pose: self.camera,
            key,
            animating: self.animating,
            result,
        });
        result
    }

    fn paint_overlay(&self, ui: &egui::Ui, rect: Rect, scene: &SceneState, opts: &ViewportOptions) {
        let painter = ui.painter_at(rect);
        // Object count and quality are shown by the host app (panel title bar).
        let _ = (scene, opts);
        // Axis gizmo (bottom-left): world axes projected with the camera rotation.
        if rect.width() < 80.0 || rect.height() < 80.0 {
            return;
        }
        let (right, up, forward) = self.camera.basis();
        let center = rect.left_bottom() + vec2(34.0, -34.0);
        let len = 22.0;
        let mut axes = [
            (Vec3::X, Color32::from_rgb(230, 70, 80), "X"),
            (Vec3::Y, Color32::from_rgb(120, 200, 80), "Y"),
            (Vec3::Z, Color32::from_rgb(70, 130, 240), "Z"),
        ];
        // Draw the axis pointing away from the viewer first.
        axes.sort_by(|a, b| b.0.dot(forward).total_cmp(&a.0.dot(forward)));
        painter.circle_filled(
            center,
            len + 8.0,
            Color32::from_rgba_unmultiplied(0, 0, 0, 40),
        );
        for (axis, color, name) in axes {
            let v = vec2(axis.dot(right), -axis.dot(up)) * len;
            let tip = center + v;
            painter.line_segment([center, tip], Stroke::new(2.0, color));
            painter.circle_filled(tip, 6.5, color);
            painter.text(
                tip,
                Align2::CENTER_CENTER,
                name,
                FontId::proportional(9.0),
                Color32::from_rgb(20, 20, 24),
            );
        }
    }
}

impl Drop for Viewport {
    fn drop(&mut self) {
        if let Some(id) = self.texture_id.take() {
            self.egui_renderer.write().free_texture(&id);
        }
    }
}
