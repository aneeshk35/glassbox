//! Headless GPU smoke test: renders small scenes offscreen and checks pixels.
//!
//! Without a GPU adapter (no GPU, no software rasterizer such as WARP or lavapipe) the test
//! skips itself and prints `skipped: no adapter` past cargo's output capture. With
//! `GLASSBOX_REQUIRE_GPU=1` it fails instead; CI sets that where an adapter is known to exist.

use eframe::wgpu;
use glassbox_core::scene::{SceneOp, SceneState};
use glassbox_viewport::camera::fit_bounds;
use glassbox_viewport::{CameraPose, Quality, RenderRequest, SceneRenderer, ViewportOptions};

/// A device, or `None` (after [`no_adapter`]) when there is no adapter.
fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let found = try_device();
    if found.is_none() {
        no_adapter();
    }
    found
}

/// Fails the test under `GLASSBOX_REQUIRE_GPU=1`; otherwise prints a `skipped` line for it.
///
/// The line goes straight to stderr: cargo test shows `eprintln!` output only for failing tests,
/// so a skip would look exactly like a pass.
fn no_adapter() {
    let thread = std::thread::current();
    let test = thread.name().unwrap_or("headless");
    let required = std::env::var_os("GLASSBOX_REQUIRE_GPU").is_some_and(|v| v == "1");
    assert!(
        !required,
        "{test}: no wgpu adapter, and GLASSBOX_REQUIRE_GPU=1 requires one"
    );
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr().lock(),
        "{test}: skipped: no adapter (GPU rendering not tested; GLASSBOX_REQUIRE_GPU=1 makes this fail)"
    );
}

fn try_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))
    .ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("glassbox headless test"),
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .ok()
}

fn scene(json: &str, now: u64) -> SceneState {
    let ops: Vec<SceneOp> = serde_json::from_str(json).expect("valid ops");
    let mut s = SceneState::new();
    let sum = s.apply_all(&ops, now);
    assert!(sum.errors.is_empty(), "{:?}", sum.errors);
    s
}

fn px(data: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [data[i], data[i + 1], data[i + 2], data[i + 3]]
}

#[test]
fn renders_scene_tiers_selection_and_hud() {
    let Some((device, queue)) = device() else {
        return;
    };
    let s = scene(
        r##"[
        {"op":"add","id":"a","shape":{"kind":"box","size":[2,2,2]},"color":"#3478f6"},
        {"op":"add","id":"b","shape":{"kind":"box","size":[1,1,1]},"position":[3,0,0],"color":"white"},
        {"op":"add","id":"L","shape":{"kind":"extrude","points":[[0,0],[2,0],[2,1],[1,1],[1,2],[0,2]],"height":1},"position":[-4,0,0]},
        {"op":"light","id":"sun","kind":"sun","volumetric":true},
        {"op":"select","ids":["b"]}
    ]"##,
        0,
    );
    let (lo, hi) = s.bounds().unwrap();
    let d = CameraPose::default();
    let (w, h) = (160u32, 120u32);
    let cam = fit_bounds(lo.into(), hi.into(), d.yaw, d.pitch, w as f32 / h as f32);
    let mut r = SceneRenderer::new(&device, &queue, wgpu::TextureFormat::Rgba8Unorm);
    for quality in [Quality::Low, Quality::Medium, Quality::High] {
        let opts = ViewportOptions {
            quality,
            now_ms: 100_000,
            animate: true,
            show_grid: false,
            transparent_background: false,
            ..ViewportOptions::default()
        };
        let req = RenderRequest {
            scene: &s,
            camera: &cam,
            opts: &opts,
            width: w,
            height: h,
            pixels_per_point: 1.0,
        };
        let out = r.render(&req);
        assert!(out.rendered);
        assert!(!out.animating, "spawn animations ended long ago");
        // Nothing changed: no new GPU work.
        assert!(!r.render(&req).rendered);
        let (rw, rh, data) = r.read_output_rgba8().expect("readback");
        assert_eq!((rw, rh), (w, h));
        // Corner shows the #1d1f23 background (gamma-encoded, opaque).
        let c = px(&data, w, 1, 1);
        assert!(
            (i32::from(c[0]) - 0x1d).abs() <= 3
                && (i32::from(c[1]) - 0x1f).abs() <= 3
                && (i32::from(c[2]) - 0x23).abs() <= 3
                && c[3] == 255,
            "{quality:?}: corner {c:?}"
        );
        // Something blue-ish (box "a") is drawn, and the orange outline of "b" exists.
        let blue = data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[2] > 120 && i32::from(p[2]) > i32::from(p[0]) + 40)
            .count();
        assert!(blue > 50, "{quality:?}: blue pixels {blue}");
        let orange = data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 200 && (100..190).contains(&p[1]) && p[2] < 90)
            .count();
        assert!(orange > 10, "{quality:?}: orange pixels {orange}");
    }

    // HUD mode: transparent background.
    let opts = ViewportOptions {
        quality: Quality::Medium,
        now_ms: 100_000,
        animate: false,
        show_grid: true,
        transparent_background: true,
        ..ViewportOptions::default()
    };
    r.render(&RenderRequest {
        scene: &s,
        camera: &cam,
        opts: &opts,
        width: w,
        height: h,
        pixels_per_point: 1.0,
    });
    let (_, _, data) = r.read_output_rgba8().expect("readback");
    assert_eq!(px(&data, w, 1, 1)[3], 0, "HUD corner must be transparent");
    // Premultiplied: no channel may exceed alpha by much (except additive glow, absent here).
    let bad: Vec<(usize, &[u8; 4])> = data
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .filter(|(_, p)| p[..3].iter().any(|c| *c > p[3].saturating_add(2)))
        .take(8)
        .collect();
    assert!(bad.is_empty(), "not premultiplied: {bad:?}");

    // Mid-animation frame reports animating; empty scene renders background only.
    let anim = scene(
        r#"[{"op":"array","id":"c","shape":{"kind":"box","size":[1,1,1]},"count":[5,1,5],"spacing":[2,0,2]}]"#,
        50_000,
    );
    let opts = ViewportOptions {
        quality: Quality::High,
        now_ms: 50_100,
        animate: true,
        show_grid: true,
        transparent_background: false,
        ..ViewportOptions::default()
    };
    let out = r.render(&RenderRequest {
        scene: &anim,
        camera: &cam,
        opts: &opts,
        width: w,
        height: h,
        pixels_per_point: 2.0,
    });
    assert!(out.rendered && out.animating);
    let empty = SceneState::new();
    let out = r.render(&RenderRequest {
        scene: &empty,
        camera: &CameraPose::default(),
        opts: &opts,
        width: 1,
        height: 100_000,
        pixels_per_point: f32::NAN,
    });
    assert!(out.rendered && !out.animating);
    assert!(r.output_size().unwrap().1 <= glassbox_viewport::renderer::MAX_TARGET_SIZE);
}
