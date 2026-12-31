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
mod badge;
mod chats;
mod chats_ui;
mod chrome;
mod code_panel;
mod codex_disk;
mod config;
mod desktop;
mod dock_ui;
mod favicons;
mod glance;
mod header;
mod hlcache;
mod hotkeys;
mod hud;
mod ingest;
mod inspector;
mod look_view;
mod md;
mod motion;
mod notify;
mod onboarding;
mod otel;
mod overview;
mod panel_popout;
mod panels;
mod pictures_ui;
mod place;
mod plan;
mod popout;
mod preview;
mod research_panel;
mod scene_panel;
mod settings;
mod settings_ui;
mod spaces;
mod status;
mod strip;
mod switcher;
mod theme;
mod toasts;
mod tray;
mod typing;
mod ui_state;
mod view;
mod window_alpha;

#[cfg(test)]
mod snapshot_tests;

use std::io;
use std::process::ExitCode;
use std::time::Duration;

use eframe::egui_wgpu::{SurfaceConfig, WgpuConfiguration, WgpuSetup};
use eframe::wgpu;
use glassbox_core::ipc::{IpcServer, is_app_running, send_blocking};
use glassbox_core::protocol::{ControlPayload, Envelope};

use crate::app::{EarlyIpc, GlassBoxApp, StartOptions};
use crate::args::{Args, USAGE};
use crate::settings::QualitySetting;

fn main() -> ExitCode {
    // Normaliser and backfill panics are caught (ingest.rs); any other panic, on any thread,
    // closes the app rather than leaving it running with a dead pipeline.
    glassbox_core::panic_guard::abort_outside_guards();
    forget_agent_secrets();
    let args = Args::parse(std::env::args().skip(1));
    if args.version {
        // Before any window, log or IPC code: `glassbox doctor` runs `glassbox-app --version`.
        println!("glassbox-app {VERSION}");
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
        hand_over();
        return ExitCode::SUCCESS;
    }

    // The data folder (config, layout, watched chats, preview sandbox) is private on macOS and
    // Linux; this also tightens one an older GlassBox created readable by others.
    if let Err(e) = glassbox_core::paths::ensure_data_dir() {
        log::warn!("data folder: {e}");
    }

    // config.toml (on the first 0.3 run, migrated from settings.json).
    let settings_path = glassbox_core::paths::app_config_file();
    let settings =
        crate::config::load_or_migrate(&settings_path, &glassbox_core::paths::app_settings_file());
    let quality = args.quality.unwrap_or(settings.quality);
    let hud = args.hud || settings.start_in_hud;
    let pinned = args.pinned || settings.pinned;
    let graphics = args.graphics.unwrap_or(settings.graphics);
    // An explicit WGPU_BACKEND wins over the setting.
    let use_gl = match wgpu::Backends::from_env() {
        Some(b) => b == wgpu::Backends::GL,
        None => graphics.uses_gl(),
    };
    // Listening starts before the window: a producer that sees the endpoint (the hook that
    // started this app, say) is taken at once, and its envelopes wait for the UI.
    let mut version_file = None;
    let ipc = match listen_or_hand_over(IpcServer::bind, is_app_running, hand_over) {
        Listen::Bound(server) => {
            version_file = write_version_file(&glassbox_core::paths::app_version_file());
            EarlyIpc::start(server)
        }
        // Another GlassBox started at the same moment won the endpoint: it is the one.
        Listen::HandedOver => return ExitCode::SUCCESS,
        Listen::Failed(e) => Err(format!(
            "cannot listen on {}: {e}",
            glassbox_core::paths::ipc_endpoint()
        )),
    };
    if let Err(e) = &ipc {
        log::error!("{e}");
    }

    let mut options = native_options(quality, pinned, hud, use_gl);
    // The window opens at the size it had (placed on a monitor on its first frame, see
    // `place`), with `layout.restore_last`.
    if settings.restore_layout
        && !hud
        && let Some(w) = crate::ui_state::load(&glassbox_core::paths::app_state_file())
            .windows
            .main
    {
        options.viewport = options
            .viewport
            .with_inner_size(egui::vec2(w.size_pt[0], w.size_pt[1]).max(app::MIN_INNER_SIZE));
    }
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
    if let Some(path) = version_file {
        let _ = std::fs::remove_file(path);
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::error!("GlassBox window failed: {e}");
            eprintln!("glassbox-app: {e}");
            ExitCode::FAILURE
        }
    }
}

/// When this app was started from inside an agent
/// ([`glassbox_core::launch::inside_agent`]), removes the agent's variables and credentials
/// from its environment ([`glassbox_core::launch::is_agent_secret`]), before anything else runs.
///
/// Every program the app starts (Jump to chat's VS Code or Codex through `ShellExecuteW`,
/// `open` or `xdg-open`, a browser for a link) inherits the app's environment; `ShellExecuteW`
/// and the browser opener take none of their own. The hook, the MCP server and the CLI run
/// from an agent's shell already start the app without the agent's variables, so this only
/// matters for an app started by hand from an agent's shell (or by an older hook), which may
/// carry `ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDECODE` or API keys. An app the user
/// starts (Explorer, a desktop entry, autostart, `glassbox launch` in their own terminal) keeps
/// its environment as it is: there `GITHUB_TOKEN`, `OPENAI_API_KEY` and the like are the
/// user's own, and the VS Code it starts needs them.
#[allow(unsafe_code)]
fn forget_agent_secrets() {
    if !glassbox_core::launch::inside_agent() {
        return;
    }
    for name in glassbox_core::launch::own_agent_secret_vars() {
        // SAFETY: called first thing in `main`, before this process starts any thread of its
        // own or calls into code that could read the environment concurrently.
        unsafe { std::env::remove_var(name) };
    }
}

/// The version this app reports in [`glassbox_core::paths::app_version_file`].
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Records this app's version for `glassbox doctor` (best effort: a doctor that finds no file
/// only says it cannot tell). Returns the path to remove when the app quits.
fn write_version_file(path: &std::path::Path) -> Option<std::path::PathBuf> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match std::fs::write(path, format!("{VERSION}\n")) {
        Ok(()) => Some(path.to_path_buf()),
        Err(e) => {
            log::warn!("cannot write {}: {e}", path.display());
            None
        }
    }
}

/// How long a second app keeps trying to bring the running one forward (it may not accept
/// connections yet when both started at the same moment).
const HAND_OVER_FOR: Duration = Duration::from_secs(2);

/// Brings the running app forward; true once it took the request.
fn hand_over() -> bool {
    let focus = || {
        send_blocking(
            &[Envelope::control(&ControlPayload::Focus)],
            Duration::from_millis(500),
        )
        .is_ok()
    };
    let ok = glassbox_core::launch::wait_until(HAND_OVER_FOR, focus);
    if ok {
        log::info!("GlassBox is already running; focused it");
    } else {
        log::warn!("GlassBox is already running but could not be focused");
    }
    ok
}

/// What [`listen_or_hand_over`] came to.
enum Listen<S> {
    /// This app holds the endpoint.
    Bound(S),
    /// Another GlassBox of this user holds it, and was asked to come forward: this one exits.
    HandedOver,
    /// Nothing listens, but the endpoint cannot be bound (held by another user, …): this app
    /// opens and says so.
    Failed(io::Error),
}

/// Binds the IPC endpoint; when another GlassBox of this user holds it (it was already running,
/// or it bound first when both started at the same moment, which on Windows fails as access
/// denied, not "in use"), hands over to it instead of opening a second window that would never
/// receive anything.
fn listen_or_hand_over<S>(
    bind: impl FnOnce() -> io::Result<S>,
    running: impl FnOnce() -> bool,
    hand_over: impl FnOnce() -> bool,
) -> Listen<S> {
    match bind() {
        Ok(s) => Listen::Bound(s),
        Err(e) if e.kind() == io::ErrorKind::AddrInUse || running() => {
            hand_over();
            Listen::HandedOver
        }
        Err(e) => Listen::Failed(e),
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
    // Wayland ignores window levels (and positions, and focus requests): the app finds out from
    // its window and says so instead (see `hotkeys::is_wayland`).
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_file_holds_the_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not yet").join("app-version");
        assert_eq!(write_version_file(&path).as_deref(), Some(path.as_path()));
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), VERSION);
        // A stale file from a crashed app is replaced.
        std::fs::write(&path, "0.0.1\n").unwrap();
        write_version_file(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), VERSION);
    }

    #[test]
    fn version_flag_is_parsed_before_anything_else() {
        // `main` returns on `version` before logging, IPC or eframe; doctor relies on it.
        assert!(Args::parse(["--version"]).version);
        assert!(Args::parse(["--hud", "-V"]).version);
        assert!(!Args::parse(["--hud"]).version);
    }

    #[test]
    fn a_second_app_hands_over_instead_of_opening() {
        let mut focused = 0;
        // Bound: nothing else is asked.
        let out = listen_or_hand_over(|| Ok(7), || unreachable!(), || unreachable!());
        assert!(matches!(out, Listen::Bound(7)));
        // In use: the other app is brought forward.
        let out = listen_or_hand_over::<()>(
            || Err(io::Error::from(io::ErrorKind::AddrInUse)),
            || unreachable!(),
            || {
                focused += 1;
                true
            },
        );
        assert!(matches!(out, Listen::HandedOver));
        // Lost the race to bind (access denied), and the winner answers: the same.
        let out = listen_or_hand_over::<()>(
            || Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            || true,
            || {
                focused += 1;
                false
            },
        );
        assert!(matches!(out, Listen::HandedOver));
        assert_eq!(focused, 2);
        // Held by someone else (nothing of ours answers): the app opens and shows the error.
        let out = listen_or_hand_over::<()>(
            || Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            || false,
            || unreachable!(),
        );
        assert!(matches!(out, Listen::Failed(e) if e.kind() == io::ErrorKind::PermissionDenied));
    }
}
