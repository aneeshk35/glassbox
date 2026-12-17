//! GlassBox desktop app: a native, low-RAM, real-time window into what Claude is doing.
//!
//! Producers (the Claude Code hook, the GlassBox MCP server, the MCP proxy, the CLI demo) send
//! newline-delimited JSON envelopes over a local socket; this app normalises them into events,
//! folds them into a bounded model and renders it with egui on wgpu. Rendering is reactive: the
//! app only repaints when events arrive or an animation runs, so idle CPU is ~0.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod actions;
mod activity;
mod app;
mod args;
mod attention;
mod chats;
mod chats_ui;
mod chrome;
mod code_panel;
mod glance;
mod header;
mod hlcache;
mod hotkeys;
mod hud;
mod ingest;
mod inspector;
mod md;
mod motion;
mod onboarding;
mod otel;
mod overview;
mod panels;
mod plan;
mod popout;
mod preview;
mod research_panel;
mod scene_panel;
mod settings;
mod settings_ui;
mod status;
mod strip;
mod switcher;
mod theme;
mod toasts;
mod typing;
mod view;
mod window_alpha;

#[cfg(test)]
mod snapshot_tests;

use std::process::ExitCode;
use std::time::Duration;

use eframe::egui_wgpu::{SurfaceConfig, WgpuConfiguration, WgpuSetup};
use eframe::wgpu;
use glassbox_core::ipc::{IpcServer, is_app_running, send_blocking};
use glassbox_core::protocol::{ControlPayload, Envelope};

use crate::app::{GlassBoxApp, StartOptions};
use crate::args::{Args, USAGE};
use crate::settings::{QualitySetting, Settings};

fn main() -> ExitCode {
    let args = Args::parse(std::env::args().skip(1));
    if args.version {
        println!("glassbox-app {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if args.help {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
        .target(env_logger::Target::Stderr)
        .init();
    for a in &args.unknown {
        log::warn!("ignoring unknown argument: {a}");
    }

    // Single instance: hand over to the running app.
    if is_app_running() {
        match send_blocking(
            &[Envelope::control(&ControlPayload::Focus)],
            Duration::from_millis(500),
        ) {
            Ok(()) => log::info!("GlassBox is already running; focused it"),
            Err(e) => log::warn!("GlassBox is already running but could not be focused: {e}"),
        }
        return ExitCode::SUCCESS;
    }

    let settings_path = glassbox_core::paths::app_settings_file();
    let settings = Settings::load(&settings_path);
    let quality = args.quality.unwrap_or(settings.quality);
    let hud = args.hud || settings.start_in_hud;
    let pinned = args.pinned || settings.pinned;
    let graphics = args.graphics.unwrap_or(settings.graphics);
    // An explicit WGPU_BACKEND wins over the setting.
    let use_gl = match wgpu::Backends::from_env() {
        Some(b) => b == wgpu::Backends::GL,
        None => graphics.uses_gl(),
    };
    let ipc = IpcServer::bind().map_err(|e| {
        format!(
            "cannot listen on {}: {e}",
            glassbox_core::paths::ipc_endpoint()
        )
    });
    if let Err(e) = &ipc {
        log::error!("{e}");
    }

    let options = native_options(quality, pinned, hud, use_gl);
    let start = StartOptions {
        settings,
        settings_path,
        hud,
        pinned,
        quality,
        ipc,
        transparent_surface: !use_gl,
        headless: false,
        watch_path: Some(glassbox_core::paths::watch_list_file()),
    };
    let result = eframe::run_native(
        "glassbox",
        options,
        Box::new(move |cc| Ok(Box::new(GlassBoxApp::new(cc, start)))),
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::error!("GlassBox window failed: {e}");
            eprintln!("glassbox-app: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Window and renderer options.
///
/// `use_gl` selects OpenGL (see [`settings::GraphicsSetting`]): an opaque swapchain, so the window is not
/// created transparent and HUD mode falls back to whole-window opacity.
fn native_options(
    quality: QualitySetting,
    pinned: bool,
    hud: bool,
    use_gl: bool,
) -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("GlassBox")
        .with_app_id("glassbox")
        .with_inner_size(app::DEFAULT_INNER_SIZE)
        .with_min_inner_size(app::MIN_INNER_SIZE)
        .with_transparent(!use_gl)
        .with_decorations(!hud);
    if pinned || hud {
        viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnTop);
    }

    let mut wgpu_options = WgpuConfiguration {
        // AutoVsync with one frame of latency: smooth and the least GPU memory.
        surface: SurfaceConfig::LOW_LATENCY,
        ..WgpuConfiguration::default()
    };
    if let WgpuSetup::CreateNew(create) = &mut wgpu_options.wgpu_setup {
        // Respect an explicit WGPU_POWER_PREF; otherwise prefer the integrated GPU unless the
        // user asked for high quality.
        if wgpu::PowerPreference::from_env().is_none() {
            create.power_preference = if quality == QualitySetting::High {
                wgpu::PowerPreference::HighPerformance
            } else {
                wgpu::PowerPreference::LowPower
            };
        }
        if wgpu::Backends::from_env().is_none() {
            if use_gl {
                // OpenGL loads only the driver of the GPU that drives the window (D3D12 and Vulkan
                // adapter enumeration load every GPU's driver stack: 250+ MB on hybrid machines).
                create.instance_descriptor.backends = wgpu::Backends::GL;
            } else if cfg!(windows) {
                // DX12 only: always present on Windows 10+ (WARP as a last resort), and not
                // enumerating Vulkan/GL avoids loading extra driver stacks.
                create.instance_descriptor.backends = wgpu::Backends::DX12;
            }
        }
        #[cfg(windows)]
        if !use_gl && wgpu::Dx12SwapchainKind::from_env().is_none() {
            // A DirectComposition-backed swapchain is the only DX12 presentation mode that supports
            // a transparent window, which per-pixel HUD transparency needs.
            create
                .instance_descriptor
                .backend_options
                .dx12
                .presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
        }
    }

    eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        wgpu_options,
        // egui itself needs no depth/stencil/MSAA; the 3D viewport renders to its own targets.
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        // Borrow a system font when text needs glyphs the bundled fonts lack (CJK, Arabic,
        // Devanagari...). The font index is built at startup on a background thread (~2 MB,
        // a few ms); a font file is loaded only when such text first appears.
        system_font_fallback: true,
        persist_window: false,
        ..eframe::NativeOptions::default()
    }
}
