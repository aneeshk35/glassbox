//! Headless snapshot: renders a sample scene at every quality tier and writes PNGs.
//!
//! ```text
//! cargo run -p glassbox-viewport --example render_png -- <out-dir>
//! ```
//!
//! Writes `low.png`, `medium.png`, `high.png`, `high_hud.png` (transparent background),
//! `spawning.png` (mid build-out animation) and `closeup.png` into `<out-dir>` (default `out`).

use std::path::{Path, PathBuf};

use eframe::wgpu;
use glassbox_core::scene::{SceneOp, SceneState};
use glassbox_viewport::camera::fit_bounds;
use glassbox_viewport::{CameraPose, Quality, RenderRequest, SceneRenderer, ViewportOptions};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const T0: u64 = 1_700_000_000_000;

fn sample_scene() -> anyhow_free::Result<SceneState> {
    let ops: Vec<SceneOp> = serde_json::from_str(
        r##"[
        {"op":"grid","size":40,"spacing":1},
        {"op":"array","id":"city","shape":{"kind":"box","size":[1.6,1,1.6]},"count":[8,1,8],
         "spacing":[2.4,0,2.4],"origin":[-8.4,0,-8.4],
         "heights":[1,3,2,5,1.5,4,2.5,6,1,3.5,2,7,1.2,2.8,4.5],
         "colors":["#8fa3b8","#c9ccd1","#6d7f91","#b0b8c4","#d8c9a8"]},
        {"op":"add","id":"tower-L","shape":{"kind":"extrude",
         "points":[[0,0],[0,4],[1.5,4],[1.5,1.5],[4,1.5],[4,0]],"height":9},
         "position":[11,0,-5],"color":"sand"},
        {"op":"add","id":"silo","shape":{"kind":"cylinder","radius":1.4,"height":5},
         "position":[13,0,6],"color":"teal"},
        {"op":"add","id":"beacon","shape":{"kind":"cylinder","radius":0.35,"height":1.2,"segments":12},
         "position":[13,5,6],"color":"orange","emissive":3},
        {"op":"add","id":"glass","shape":{"kind":"box","size":[3,4,3]},
         "position":[-14,0,5],"color":"glass","opacity":0.45},
        {"op":"add","id":"frame","shape":{"kind":"box","size":[3,3,3]},
         "position":[-14,0,-5],"rotation":[0,30,0],"color":"cyan","wireframe":true},
        {"op":"add","id":"park","shape":{"kind":"plane","size":[6,5]},
         "position":[0,0.01,14],"color":"grass"},
        {"op":"light","id":"sun","kind":"sun","direction":[-0.45,-1,-0.3],
         "intensity":1.1,"volumetric":true},
        {"op":"light","id":"lamp","kind":"spot","position":[-14,7,-5],"direction":[0,-1,0],
         "color":"#ffd49a","intensity":2.5,"volumetric":true},
        {"op":"select","ids":["tower-L","city/27"]}
    ]"##,
    )
    .map_err(|e| e.to_string())?;
    let mut scene = SceneState::new();
    let summary = scene.apply_all(&ops, T0);
    if !summary.errors.is_empty() {
        return Err(format!("scene errors: {:?}", summary.errors));
    }
    Ok(scene)
}

/// Tiny local result alias so the example needs no extra dependency.
mod anyhow_free {
    pub type Result<T> = std::result::Result<T, String>;
}

fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> anyhow_free::Result<()> {
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("render_png: {e}");
        std::process::exit(1);
    }
}

fn run() -> anyhow_free::Result<()> {
    let out_dir = std::env::args()
        .nth(1)
        .map_or_else(|| PathBuf::from("out"), PathBuf::from);
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))
    .map_err(|e| format!("no GPU adapter: {e}"))?;
    let info = adapter.get_info();
    println!("adapter: {} ({:?})", info.name, info.backend);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("render_png"),
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .map_err(|e| format!("request_device: {e}"))?;

    let scene = sample_scene()?;
    let (lo, hi) = scene.bounds().ok_or("empty scene")?;
    let d = CameraPose::default();
    let camera = fit_bounds(
        lo.into(),
        hi.into(),
        d.yaw,
        d.pitch,
        WIDTH as f32 / HEIGHT as f32,
    );
    let mut renderer = SceneRenderer::new(&device, &queue, wgpu::TextureFormat::Rgba8Unorm);

    let settled = T0 + 60_000;
    let shots: [(&str, Quality, bool, u64, bool, CameraPose); 6] = [
        ("low", Quality::Low, false, settled, false, camera),
        ("medium", Quality::Medium, false, settled, false, camera),
        ("high", Quality::High, false, settled, false, camera),
        ("high_hud", Quality::High, false, settled, true, camera),
        // 0.65 s after the batch: early blocks have landed, later ones are mid-animation.
        ("spawning", Quality::High, true, T0 + 650, false, camera),
        (
            "closeup",
            Quality::High,
            false,
            settled,
            false,
            CameraPose {
                target: glam::Vec3::new(10.0, 2.5, -2.0),
                distance: 16.0,
                yaw: 0.9,
                pitch: 0.32,
            },
        ),
    ];
    for (name, quality, animate, now_ms, hud, cam) in shots {
        let opts = ViewportOptions {
            quality,
            now_ms,
            animate,
            show_grid: true,
            transparent_background: hud,
            ..ViewportOptions::default()
        };
        let started = std::time::Instant::now();
        let outcome = renderer.render(&RenderRequest {
            scene: &scene,
            camera: &cam,
            opts: &opts,
            width: WIDTH,
            height: HEIGHT,
            pixels_per_point: 1.0,
        });
        let (w, h, mut rgba) = renderer
            .read_output_rgba8()
            .ok_or("could not read back the output texture")?;
        if hud {
            // The output is premultiplied (what egui wants); PNG is straight alpha, so preview
            // the HUD frame composited over a mid-grey "desktop" instead.
            for px in rgba.as_chunks_mut::<4>().0 {
                let a = f32::from(px[3]) / 255.0;
                for c in &mut px[..3] {
                    *c = (f32::from(*c) + 96.0 * (1.0 - a)).min(255.0) as u8;
                }
                px[3] = 255;
            }
        }
        let path = out_dir.join(format!("{name}.png"));
        write_png(&path, w, h, &rgba)?;
        println!(
            "{name}: rendered={} animating={} in {:?} -> {}",
            outcome.rendered,
            outcome.animating,
            started.elapsed(),
            path.display()
        );
    }
    stress(&device, &queue, &out_dir)
}

/// 100 000 instanced boxes (the scene limit): times the upload frame and a camera-only frame.
fn stress(device: &wgpu::Device, queue: &wgpu::Queue, out_dir: &Path) -> anyhow_free::Result<()> {
    let mut ops = Vec::new();
    for k in 0..5 {
        ops.push(serde_json::json!({
            "op": "array", "id": format!("blocks{k}"),
            "shape": {"kind": "box", "size": [0.8, 1.0, 0.8]},
            "count": [200, 1, 100], "spacing": [1.0, 0.0, 1.0],
            "origin": [-100.0, 0.0, -250.0 + 100.0 * k as f32],
            "heights": [1.0, 2.5, 1.5, 4.0, 0.7, 3.0, 2.0],
            "colors": ["#8fa3b8", "#c9ccd1", "#6d7f91", "#b0b8c4"]
        }));
    }
    ops.push(serde_json::json!({"op": "grid", "size": 300, "spacing": 1}));
    let ops: Vec<SceneOp> =
        serde_json::from_value(serde_json::Value::Array(ops)).map_err(|e| e.to_string())?;
    let mut scene = SceneState::new();
    scene.apply_all(&ops, T0);
    println!("stress scene: {} objects", scene.len());
    let (lo, hi) = scene.bounds().ok_or("empty scene")?;
    let d = CameraPose::default();
    let mut cam = fit_bounds(
        lo.into(),
        hi.into(),
        d.yaw,
        d.pitch,
        WIDTH as f32 / HEIGHT as f32,
    );
    let mut renderer = SceneRenderer::new(device, queue, wgpu::TextureFormat::Rgba8Unorm);
    let opts = ViewportOptions {
        quality: Quality::High,
        now_ms: T0 + 60_000,
        animate: false,
        show_grid: true,
        transparent_background: false,
        ..ViewportOptions::default()
    };
    for frame in 0..4 {
        let started = std::time::Instant::now();
        renderer.render(&RenderRequest {
            scene: &scene,
            camera: &cam,
            opts: &opts,
            width: WIDTH,
            height: HEIGHT,
            pixels_per_point: 1.0,
        });
        let cpu = started.elapsed();
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        println!(
            "stress frame {frame}: cpu {cpu:?}, cpu+gpu {:?}{}",
            started.elapsed(),
            if frame == 0 {
                " (includes instance upload)"
            } else {
                ""
            }
        );
        cam.yaw += 0.05;
    }
    let (w, h, rgba) = renderer.read_output_rgba8().ok_or("readback failed")?;
    write_png(&out_dir.join("stress_100k.png"), w, h, &rgba)
}
