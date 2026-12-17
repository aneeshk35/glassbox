//! Interactive viewer: an eframe window with the GlassBox viewport and a demo scene that keeps
//! adding blocks, like Claude building a city.
//!
//! ```text
//! cargo run -p glassbox-viewport --example viewer
//! ```
//!
//! Left-drag orbits, right/middle-drag or Shift+left-drag pans, scroll or pinch zooms,
//! double-click (or Home / F) frames everything.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use glassbox_core::scene::{SceneOp, SceneState};
use glassbox_viewport::{Quality, Viewport, ViewportOptions};

/// Stop growing after this many build steps so the demo does not reach the object limit.
const MAX_STEPS: u32 = 400;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

struct DemoApp {
    viewport: Option<Viewport>,
    scene: SceneState,
    quality: Quality,
    animate: bool,
    show_grid: bool,
    hud: bool,
    paused: bool,
    step: u32,
    next_step: Instant,
    hovered: Option<String>,
    frames: u64,
    started: Instant,
}

impl DemoApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let viewport = cc.wgpu_render_state.as_ref().map(Viewport::new);
        let mut scene = SceneState::new();
        apply(
            &mut scene,
            serde_json::json!([
                {"op": "grid", "size": 60, "spacing": 1},
                {"op": "light", "id": "sun", "kind": "sun", "direction": [-0.45, -1.0, -0.3],
                 "intensity": 1.1, "volumetric": true},
                {"op": "add", "id": "plaza", "shape": {"kind": "plane", "size": [4, 4]},
                 "position": [0, 0.01, 0], "color": "#3a3f47"},
                {"op": "camera", "fit_all": true}
            ]),
        );
        Self {
            viewport,
            scene,
            quality: Quality::High,
            animate: true,
            show_grid: true,
            hud: false,
            paused: false,
            step: 0,
            next_step: Instant::now(),
            hovered: None,
            frames: 0,
            started: Instant::now(),
        }
    }

    /// One build step: a block, sometimes a tower, an L-shaped building or a selection change.
    fn grow(&mut self) {
        let i = self.step;
        self.step += 1;
        // Skip the centre cell (the plaza); every step gets its own 4.5-unit cell.
        let (cx, cz) = spiral_cell(i + 1);
        let (x, z) = (cx as f32 * 4.5, cz as f32 * 4.5);
        let h = 1.0 + ((i * 7919) % 9) as f32 * 0.6;
        let colors = ["#8fa3b8", "#c9ccd1", "#6d7f91", "#b0b8c4", "#d8c9a8"];
        let color = colors[(i as usize) % colors.len()];
        let op = match i % 10 {
            3 => serde_json::json!({"op": "add", "id": format!("silo{i}"),
                "shape": {"kind": "cylinder", "radius": 0.9, "height": h},
                "position": [x, 0, z], "color": "teal"}),
            7 => serde_json::json!({"op": "add", "id": format!("L{i}"),
                "shape": {"kind": "extrude", "points": [[-1.25,-1.25],[1.25,-1.25],[1.25,-0.25],[-0.25,-0.25],[-0.25,1.25],[-1.25,1.25]],
                          "height": h * 1.5},
                "position": [x, 0, z], "rotation": [0, (i * 37 % 360) as f32, 0], "color": "sand"}),
            9 => serde_json::json!({"op": "array", "id": format!("block{i}"),
                "shape": {"kind": "box", "size": [0.8, 0.6, 0.8]},
                "count": [3, 1, 3], "spacing": [1.1, 0, 1.1], "origin": [x - 1.1, 0, z - 1.1],
                "heights": [1, 2, 1.5, 3, 1, 2.5], "colors": colors}),
            _ => serde_json::json!({"op": "add", "id": format!("b{i}"),
                "shape": {"kind": "box", "size": [1.6, h, 1.6]},
                "position": [x, 0, z], "color": color,
                "emissive": if i.is_multiple_of(13) { 2.0 } else { 0.0 }}),
        };
        let mut ops = vec![op];
        if i % 15 == 14 {
            let previous = format!("b{}", i - 1);
            if self.scene.get(&previous).is_some() {
                ops.push(serde_json::json!({"op": "select", "ids": [previous]}));
            }
        }
        apply(&mut self.scene, serde_json::Value::Array(ops));
    }
}

/// Cell `n` of a square spiral around the origin (0 is the centre); every cell is distinct.
fn spiral_cell(n: u32) -> (i32, i32) {
    let (mut x, mut z) = (0i32, 0i32);
    let (mut dx, mut dz) = (1i32, 0i32);
    let mut leg = 1;
    let mut walked = 0;
    let mut turns = 0;
    for _ in 0..n {
        x += dx;
        z += dz;
        walked += 1;
        if walked == leg {
            walked = 0;
            (dx, dz) = (-dz, dx);
            turns += 1;
            if turns % 2 == 0 {
                leg += 1;
            }
        }
    }
    (x, z)
}

fn apply(scene: &mut SceneState, value: serde_json::Value) {
    match serde_json::from_value::<Vec<SceneOp>>(value) {
        Ok(ops) => {
            let summary = scene.apply_all(&ops, now_ms());
            for e in summary.errors {
                eprintln!("scene: {e}");
            }
        }
        Err(e) => eprintln!("bad ops: {e}"),
    }
}

impl eframe::App for DemoApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frames += 1;
        if !self.paused && self.step < MAX_STEPS && Instant::now() >= self.next_step {
            self.grow();
            self.next_step = Instant::now() + Duration::from_millis(350);
        }
        egui::Panel::top("controls").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Quality:");
                for q in [Quality::Low, Quality::Medium, Quality::High] {
                    ui.selectable_value(&mut self.quality, q, q.label());
                }
                ui.separator();
                ui.checkbox(&mut self.animate, "animate");
                ui.checkbox(&mut self.show_grid, "grid");
                ui.checkbox(&mut self.hud, "HUD");
                ui.checkbox(&mut self.paused, "pause");
                if ui.button("clear").clicked() {
                    apply(&mut self.scene, serde_json::json!([{"op": "clear"}]));
                    self.step = 0;
                }
                if let Some(v) = &mut self.viewport
                    && ui.button("reset camera").clicked()
                {
                    v.reset_camera();
                }
                ui.separator();
                let fps = self.frames as f64 / self.started.elapsed().as_secs_f64().max(1e-3);
                ui.label(format!("{} objects, {fps:.0} fps avg", self.scene.len()));
                if let Some(h) = &self.hovered {
                    ui.label(format!("hover: {h}"));
                }
            });
        });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let Some(viewport) = &mut self.viewport else {
                ui.label("This example needs the wgpu renderer.");
                return;
            };
            ui.label(format!("GPU: {}", viewport.gpu_name()));
            let opts = ViewportOptions {
                quality: self.quality,
                now_ms: now_ms(),
                animate: self.animate,
                show_grid: self.show_grid,
                transparent_background: self.hud,
                ..ViewportOptions::default()
            };
            let resp = viewport.ui(ui, &self.scene, &opts);
            self.hovered = resp.hovered;
            if resp.needs_repaint {
                ui.ctx().request_repaint();
            }
        });
        if !self.paused && self.step < MAX_STEPS {
            ui.ctx()
                .request_repaint_after(self.next_step.saturating_duration_since(Instant::now()));
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("GlassBox viewport demo")
            .with_inner_size([1200.0, 800.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native(
        "glassbox-viewport-demo",
        options,
        Box::new(|cc| Ok(Box::new(DemoApp::new(cc)))),
    )
}
