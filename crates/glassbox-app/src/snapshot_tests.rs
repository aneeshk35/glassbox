//! Headless UI rendering of the real app (no window is ever created).
//!
//! The app is driven by `egui_kittest` with an offscreen wgpu renderer, fed the scripted demo
//! through the real ingest thread, and rendered at many window shapes and DPI scales. Every
//! render must succeed without panicking; PNGs are written to `GLASSBOX_UI_SNAPSHOT_DIR` when it
//! is set, for visual review.

use crate::app::{GlassBoxApp, StartOptions};
use crate::settings::{QualitySetting, Settings};
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use glassbox_cli::demo::{DemoOptions, Scenario, build_timeline};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// One window shape to render: `w`×`h` physical pixels at `ppp` pixels per point.
struct Shape {
    name: &'static str,
    w: f32,
    h: f32,
    ppp: f32,
}

const SHAPES: &[Shape] = &[
    Shape {
        name: "qhd_2560x1440_x1_25",
        w: 2560.0,
        h: 1440.0,
        ppp: 1.25,
    },
    Shape {
        name: "portrait_monitor_1440x2560",
        w: 1440.0,
        h: 2560.0,
        ppp: 1.0,
    },
    Shape {
        name: "square_900x900",
        w: 900.0,
        h: 900.0,
        ppp: 1.0,
    },
    Shape {
        name: "min_window_360x260",
        w: 360.0,
        h: 260.0,
        ppp: 1.0,
    },
    Shape {
        name: "desktop_1440x900",
        w: 1440.0,
        h: 900.0,
        ppp: 1.0,
    },
    Shape {
        name: "fullhd_1920x1080",
        w: 1920.0,
        h: 1080.0,
        ppp: 1.0,
    },
    Shape {
        name: "4k_hidpi_3840x2160_x2",
        w: 3840.0,
        h: 2160.0,
        ppp: 2.0,
    },
    Shape {
        name: "ultrawide_3440x1440",
        w: 3440.0,
        h: 1440.0,
        ppp: 1.0,
    },
    Shape {
        name: "laptop_1920x1080_x1_5",
        w: 1920.0,
        h: 1080.0,
        ppp: 1.5,
    },
    Shape {
        name: "vertical_1080x1920",
        w: 1080.0,
        h: 1920.0,
        ppp: 1.0,
    },
    Shape {
        name: "tall_narrow_480x1000",
        w: 480.0,
        h: 1000.0,
        ppp: 1.0,
    },
    Shape {
        name: "side_strip_360x900",
        w: 360.0,
        h: 900.0,
        ppp: 1.0,
    },
    Shape {
        name: "small_800x500",
        w: 800.0,
        h: 500.0,
        ppp: 1.0,
    },
    Shape {
        name: "wide_short_1600x360",
        w: 1600.0,
        h: 360.0,
        ppp: 1.0,
    },
    Shape {
        name: "tiny_320x240",
        w: 320.0,
        h: 240.0,
        ppp: 1.0,
    },
    Shape {
        name: "minimal_120x80",
        w: 120.0,
        h: 80.0,
        ppp: 1.0,
    },
];

fn out_dir() -> Option<PathBuf> {
    std::env::var_os("GLASSBOX_UI_SNAPSHOT_DIR").map(PathBuf::from)
}

/// GPU device creation is not reliably thread-safe across parallel harnesses on every driver.
static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn gpu_lock() -> std::sync::MutexGuard<'static, ()> {
    GPU.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// True when wgpu finds an adapter (a GPU or a software rasterizer such as WARP or lavapipe).
/// Without one the rendering tests skip themselves instead of failing on GPU-less machines.
fn gpu_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let ok = std::panic::catch_unwind(|| {
            egui_kittest::wgpu::create_render_state(
                egui_kittest::wgpu::default_wgpu_setup(),
                eframe::egui_wgpu::RendererOptions::default(),
            )
        })
        .is_ok();
        if !ok {
            eprintln!("no wgpu adapter: skipping offscreen UI rendering tests");
        }
        ok
    })
}

/// Skips the calling test (returns early) when there is no wgpu adapter.
macro_rules! require_gpu {
    () => {
        if !gpu_available() {
            return;
        }
    };
}

fn make_harness(
    w: f32,
    h: f32,
    ppp: f32,
    data_dir: &std::path::Path,
) -> Harness<'static, GlassBoxApp> {
    make_harness_with(w, h, ppp, data_dir, Settings::default())
}

fn make_harness_with(
    w: f32,
    h: f32,
    ppp: f32,
    data_dir: &std::path::Path,
    settings: Settings,
) -> Harness<'static, GlassBoxApp> {
    build_harness(w, h, ppp, data_dir, settings, true)
}

/// A harness without a renderer: the app runs with no graphics device (no 3D view) and cannot
/// be rendered to an image, but every frame's logic runs. Works on machines without a GPU.
fn make_harness_no_gpu(data_dir: &std::path::Path) -> Harness<'static, GlassBoxApp> {
    build_harness(1440.0, 900.0, 1.0, data_dir, Settings::default(), false)
}

fn build_harness(
    w: f32,
    h: f32,
    ppp: f32,
    data_dir: &std::path::Path,
    settings: Settings,
    gpu: bool,
) -> Harness<'static, GlassBoxApp> {
    let settings_path = data_dir.join("settings.json");
    let builder = Harness::builder()
        .with_size(vec2(w, h))
        .with_pixels_per_point(ppp)
        .with_step_dt(1.0 / 30.0)
        .with_max_steps(2000);
    let builder = if gpu { builder.wgpu() } else { builder };
    builder.build_eframe(move |cc| {
        // As eframe does natively: system fonts for scripts the bundled fonts lack.
        cc.egui_ctx.add_font_provider(std::sync::Arc::new(
            egui_system_font_provider::SystemFontProvider::new(),
        ));
        GlassBoxApp::new(
            cc,
            StartOptions {
                settings,
                settings_path,
                hud: false,
                pinned: false,
                quality: QualitySetting::Medium,
                ipc: Err("headless".into()),
                transparent_surface: true,
                headless: true,
            },
        )
    })
}

fn wait_ingest(h: &mut Harness<'static, GlassBoxApp>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !h.state().test_ingest_idle() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
    // The ingest thread may still hold the last envelope it took off the queue.
    std::thread::sleep(Duration::from_millis(30));
    h.step();
}

/// Plays the scripted demo into the app, stepping simulated frames between batches so typing and
/// build-out animations progress.
fn play_demo(h: &mut Harness<'static, GlassBoxApp>, scenario: Scenario, frames_per_step: usize) {
    let mut opts = DemoOptions::new(scenario);
    opts.session_id = "demo-snapshot".into();
    for step in build_timeline(&opts) {
        h.state().test_send(step.envelope);
        if step.delay_ms > 200 {
            wait_ingest(h);
            for _ in 0..frames_per_step {
                h.step();
            }
        }
    }
    wait_ingest(h);
    // Let typing and spawn animations finish (simulated time).
    for _ in 0..240 {
        h.step();
    }
}

/// Applies a shape. The scale goes first: egui re-derives the screen rect when the zoom changes,
/// which would otherwise swallow a size set in the same frame.
fn resize(h: &mut Harness<'static, GlassBoxApp>, s: &Shape) {
    h.set_pixels_per_point(s.ppp);
    h.step();
    h.set_size(vec2(s.w, s.h) / s.ppp);
    for _ in 0..6 {
        h.step();
    }
    let got = h.ctx.content_rect().size() * h.ctx.pixels_per_point();
    assert!(
        (got.x - s.w).abs() < 2.0 && (got.y - s.h).abs() < 2.0,
        "{}: rendered {got:?}",
        s.name
    );
}

fn save(h: &mut Harness<'static, GlassBoxApp>, name: &str) {
    let img = h.render().expect("render");
    assert!(img.width() > 0 && img.height() > 0);
    if let Some(dir) = out_dir() {
        std::fs::create_dir_all(&dir).expect("snapshot dir");
        img.save(dir.join(format!("{name}.png"))).expect("save png");
    }
}

/// Every window shape renders the populated app without panicking.
#[test]
fn renders_every_window_shape() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    h.step();
    save(&mut h, "empty_desktop_1440x900");
    play_demo(&mut h, Scenario::All, 3);
    assert!(
        h.state().test_event_count() > 20,
        "demo events reached the model"
    );
    for s in SHAPES {
        resize(&mut h, s);
        save(&mut h, s.name);
    }
    // HUD mode at two shapes.
    h.state_mut().test_set_hud(true);
    for s in [&SHAPES[0], &SHAPES[6]] {
        resize(&mut h, s);
        save(&mut h, &format!("hud_{}", s.name));
    }
}

/// Rapid resizing through degenerate sizes never panics.
#[test]
fn survives_resize_storm() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(800.0, 600.0, 1.0, data.path());
    play_demo(&mut h, Scenario::City, 1);
    let sizes = [
        (1.0, 1.0),
        (2.0, 900.0),
        (900.0, 2.0),
        (5000.0, 3000.0),
        (40.0, 40.0),
        (41.0, 300.0),
        (300.0, 41.0),
        (1024.0, 768.0),
    ];
    for (w, hgt) in sizes {
        h.set_size(vec2(w, hgt));
        h.step();
        h.step();
    }
    for ppp in [0.5, 1.25, 3.0] {
        h.set_pixels_per_point(ppp);
        h.step();
    }
    save(&mut h, "after_resize_storm");
}

/// Each demo scenario alone renders (exercises empty panels next to populated ones).
#[test]
fn renders_each_scenario() {
    let _gpu = gpu_lock();
    require_gpu!();
    for (sc, name) in [
        (Scenario::Code, "scenario_code"),
        (Scenario::City, "scenario_city"),
        (Scenario::Agents, "scenario_agents"),
    ] {
        let data = tempfile::tempdir().expect("tempdir");
        let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
        play_demo(&mut h, sc, 2);
        save(&mut h, name);
    }
}

/// In a window small enough for a single tabbed slot, every panel is reachable by its tab, and
/// the folded toolbar menu opens.
#[test]
fn tabs_and_menu_are_usable_when_small() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(360.0, 260.0, 1.0, data.path());
    play_demo(&mut h, Scenario::All, 1);
    for (tab, name) in [
        ("Scene", "small_tab_scene"),
        ("Activity", "small_tab_activity"),
        ("Terminal", "small_tab_terminal"),
        ("Files", "small_tab_files"),
        ("Code", "small_tab_code"),
    ] {
        // By role: activity rows for Scene/Bash/... tool calls are buttons with the same label.
        h.get_by_role_and_label(egui::Role::Tab, tab).click();
        for _ in 0..4 {
            h.step();
        }
        save(&mut h, name);
    }
    h.get_by_label("Menu").click();
    for _ in 0..4 {
        h.step();
    }
    save(&mut h, "small_menu_open");
    assert!(
        h.query_by_label_contains("Fullscreen").is_some(),
        "menu lists fullscreen"
    );
}

/// The settings window fits and scrolls at any size; warnings show as toasts.
#[test]
fn settings_and_toasts_render() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    play_demo(&mut h, Scenario::Code, 1);
    h.state_mut().test_notice(
        "preview server failed to start: address in use",
        glassbox_core::event::Level::Error,
    );
    h.state_mut().test_notice_with(
        "hotkey Ctrl+Alt+H is taken by another app",
        glassbox_core::event::Level::Warning,
        Some(crate::toasts::NoticeAction::ChangeShortcut),
    );
    // Toasts arrive on the wall clock: let the slide-in finish.
    std::thread::sleep(crate::motion::BASE + Duration::from_millis(60));
    for _ in 0..12 {
        h.step();
    }
    save(&mut h, "toasts_desktop");
    let bash = h
        .state()
        .test_tool_index("Bash")
        .expect("demo runs a Bash command");
    h.state_mut().test_open_tool_detail(bash);
    for _ in 0..6 {
        h.step();
    }
    save(&mut h, "tool_detail_desktop");
    h.state_mut().test_close_tool_detail();
    h.state_mut().test_open_settings();
    for _ in 0..6 {
        h.step();
    }
    save(&mut h, "settings_desktop");
    for s in [
        Shape {
            name: "settings_small_360x260",
            w: 360.0,
            h: 260.0,
            ppp: 1.0,
        },
        Shape {
            name: "settings_tall_480x1000",
            w: 480.0,
            h: 1000.0,
            ppp: 1.0,
        },
    ] {
        resize(&mut h, &s);
        save(&mut h, s.name);
    }
    // A toast's "Shortcuts" button opens the settings scrolled to the shortcuts.
    resize(
        &mut h,
        &Shape {
            name: "settings_small_360x260",
            w: 360.0,
            h: 260.0,
            ppp: 1.0,
        },
    );
    // Control: the window opened without a section starts at the top, so the shortcuts heading
    // lies below its visible body (the label exists either way; only its place shows the scroll).
    assert!(
        !shortcut_in_view(&h),
        "without a section the shortcuts start out of view"
    );
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(
        &ctx,
        crate::actions::UiAction::OpenSettingsAt(crate::settings_ui::SettingsSection::Hotkeys),
    );
    for _ in 0..10 {
        h.step();
    }
    save(&mut h, "settings_at_hotkeys_360x260");
    assert!(
        shortcut_in_view(&h),
        "the shortcuts section is scrolled into view"
    );
}

/// True when the "Shortcuts" section heading lies inside the settings window's visible body
/// (below its title bar) and on screen.
fn shortcut_in_view(h: &Harness<'static, GlassBoxApp>) -> bool {
    let heading = format!("{}  Shortcuts", crate::theme::icon::LIGHTNING);
    let row = h.get_by_label(&heading).rect();
    let window = h
        .ctx
        .memory(|m| m.area_rect(egui::Id::unique("glassbox_settings")))
        .expect("the settings window is open");
    let title_h = 24.0;
    row.min.y >= window.min.y + title_h
        && row.max.y <= window.max.y
        && h.ctx.content_rect().contains_rect(row)
}

/// Hostile content: thousands of tool calls, very long and non-Latin names, a huge file, a failed
/// command with a large output and a call that never finishes. Nothing may panic or overflow.
#[test]
fn survives_extreme_content() {
    use glassbox_core::protocol::{Envelope, Source};
    use serde_json::json;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    // The real app draws a box for a character no installed font has; machines without CJK or
    // Arabic fonts (e.g. CI runners) must not fail this test on glyph coverage.
    h.ctx
        .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    let long_dir = format!(
        "C:\\Users\\someone\\{}\\プロジェクト\\تطبيق",
        "very_long_directory_name_".repeat(12)
    );
    let base = |event: &str| {
        json!({
            "session_id": format!("stress-{}", "x".repeat(200)),
            "transcript_path": "",
            "cwd": long_dir,
            "hook_event_name": event,
        })
    };
    // Everything happened two minutes ago, a millisecond apart, so the call that never finishes
    // is long-running by the time it is drawn.
    let clock = std::cell::Cell::new(glassbox_core::now_ms().saturating_sub(120_000));
    let send =
        |h: &Harness<'static, GlassBoxApp>, mut p: serde_json::Value, extra: serde_json::Value| {
            if let (Some(o), serde_json::Value::Object(e)) = (p.as_object_mut(), extra) {
                o.extend(e);
            }
            let mut env = Envelope::new(Source::Demo, p);
            env.ts_ms = clock.get();
            clock.set(env.ts_ms + 1);
            h.state().test_send(env);
        };
    send(
        &h,
        base("UserPromptSubmit"),
        json!({"prompt": format!("请重构整个项目 🚀 {}", "and make it fast ".repeat(400))}),
    );
    for i in 0..2500 {
        let id = format!("toolu_stress_{i}");
        let (tool, input) = match i % 5 {
            0 => (
                "Read",
                json!({"file_path": format!("{long_dir}\\src\\module_{i}\\{}.rs", "nested".repeat(8))}),
            ),
            1 => (
                "Grep",
                json!({"pattern": "日本語|한국어|العربية|\u{202e}reversed"}),
            ),
            2 => (
                "Bash",
                json!({"command": format!("cargo test --workspace -- --nocapture {}", "-q ".repeat(60))}),
            ),
            3 => (
                "mcp__some_really_long_server_name_here__and_an_even_longer_tool_name",
                json!({"x": i}),
            ),
            _ => (
                "Edit",
                json!({"file_path": format!("{long_dir}\\file_{}.txt", i % 40), "old_string": "a", "new_string": "b"}),
            ),
        };
        send(
            &h,
            base("PreToolUse"),
            json!({"tool_name": tool, "tool_input": input, "tool_use_id": id}),
        );
        send(
            &h,
            base("PostToolUse"),
            json!({"tool_name": tool, "tool_input": input, "tool_use_id": id, "tool_response": "ok"}),
        );
        if i % 500 == 0 {
            wait_ingest(&mut h);
        }
    }
    let huge: String = (0..20_000)
        .map(|n| format!("line {n}: {}\n", "█".repeat(n % 300)))
        .collect();
    let path = format!("{long_dir}\\huge.txt");
    send(
        &h,
        base("PreToolUse"),
        json!({"tool_name": "Write", "tool_input": {"file_path": path, "content": huge}, "tool_use_id": "w1"}),
    );
    send(
        &h,
        base("PostToolUse"),
        json!({"tool_name": "Write", "tool_input": {"file_path": path, "content": huge}, "tool_use_id": "w1", "tool_response": {"type": "create"}}),
    );
    let out: String = (0..5_000)
        .map(|n| {
            format!(
                "error[E{n:04}]: something went wrong in a very long line {}\n",
                "~".repeat(200)
            )
        })
        .collect();
    send(
        &h,
        base("PreToolUse"),
        json!({"tool_name": "Bash", "tool_input": {"command": "cargo build"}, "tool_use_id": "b1"}),
    );
    send(
        &h,
        base("PostToolUseFailure"),
        json!({"tool_name": "Bash", "tool_input": {"command": "cargo build"}, "tool_use_id": "b1", "error": out}),
    );
    send(
        &h,
        base("PreToolUse"),
        json!({"tool_name": "Bash", "tool_input": {"command": "sleep 99999"}, "tool_use_id": "never"}),
    );
    wait_ingest(&mut h);
    for _ in 0..30 {
        h.step();
    }
    save(&mut h, "stress_desktop");
    for s in SHAPES.iter().filter(|s| {
        [
            "tiny_320x240",
            "side_strip_360x900",
            "wide_short_1600x360",
            "4k_hidpi_3840x2160_x2",
        ]
        .contains(&s.name)
    }) {
        resize(&mut h, s);
        save(&mut h, &format!("stress_{}", s.name));
    }
    let write = h.state().test_tool_index("Write").expect("write");
    h.state_mut().test_open_tool_detail(write);
    h.step();
    h.step();
    save(&mut h, "stress_detail");
}

/// With no events nothing animates: the frame clock wants no frame and egui gets no repaint
/// request, so an idle window costs ~0 CPU. Checked without a graphics device (so GPU-less CI
/// runs it too) and, when there is one, with the 3D view.
#[test]
fn idle_model_requests_no_frames() {
    let data = tempfile::tempdir().expect("tempdir");
    assert_idle_model(make_harness_no_gpu(data.path()));
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    assert_idle_model(make_harness(1440.0, 900.0, 1.0, data.path()));
}

fn assert_idle_model(mut h: Harness<'static, GlassBoxApp>) {
    // egui's own start-up frames (font atlas, sizing passes) settle first.
    assert!(h.run_ok().is_some(), "the empty app settles");
    for _ in 0..3 {
        h.step();
        assert_eq!(h.state().test_pending_frame(), None);
    }
    let delay = h
        .output()
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map(|v| v.repaint_delay);
    assert_eq!(delay, Some(Duration::MAX), "no repaint was requested");
}

/// After the demo finishes, every animation (typing, build-out, pulses, the live dot) winds down
/// within the live window plus a second, and the app stops asking for frames. Checked without a
/// graphics device and, when there is one, with the 3D build-out.
#[test]
fn demo_goes_idle_after_live_window() {
    let data = tempfile::tempdir().expect("tempdir");
    assert_demo_goes_idle(make_harness_no_gpu(data.path()));
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    assert_demo_goes_idle(make_harness(1440.0, 900.0, 1.0, data.path()));
}

fn assert_demo_goes_idle(mut h: Harness<'static, GlassBoxApp>) {
    play_demo(&mut h, Scenario::All, 1);
    let deadline = Instant::now() + crate::app::LIVE_WINDOW + Duration::from_secs(1);
    loop {
        h.step();
        let pending = h.state().test_pending_frame();
        if pending.is_none() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "still wants frames after the live window: {pending:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// An expanded plan whose step started an hour ago (Claude exited mid-step) neither spins nor
/// ticks: once ingestion's own animations end, the app asks for no frames. Runs without a
/// graphics device.
#[test]
fn stale_expanded_plan_requests_no_frames() {
    use serde_json::json;

    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let t0 = glassbox_core::now_ms().saturating_sub(3_600_000);
    send_hook(
        &h,
        "stale-plan",
        "UserPromptSubmit",
        json!({"prompt": "Write the parser"}),
        t0,
    );
    let todos = json!([
        {"content": "Read the grammar", "activeForm": "Reading the grammar", "status": "completed"},
        {"content": "Write the parser", "activeForm": "Writing the parser", "status": "in_progress"},
        {"content": "Test it", "activeForm": "Testing it", "status": "pending"},
    ]);
    send_call(
        &h,
        "stale-plan",
        "plan",
        ("TodoWrite", json!({"todos": todos})),
        t0 + 10,
        Some((5, None)),
    );
    wait_ingest(&mut h);
    h.get_by_role_and_label(egui::Role::Button, "Plan").click();
    let deadline = Instant::now() + crate::app::LIVE_WINDOW + Duration::from_secs(2);
    loop {
        h.step();
        let pending = h.state().test_pending_frame();
        if pending.is_none() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "a stale plan keeps asking for frames: {pending:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        h.query_by_role_and_label(egui::Role::Button, "Write the parser")
            .is_some(),
        "the expanded list shows the started step"
    );
    for _ in 0..3 {
        h.step();
        assert_eq!(h.state().test_pending_frame(), None);
    }
}

/// The UI zoom setting is applied and a zoomed desktop window renders.
#[test]
fn renders_zoomed_ui() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let settings = Settings {
        ui_scale: 1.4,
        ..Settings::default()
    };
    let mut h = make_harness_with(1440.0, 900.0, 1.0, data.path(), settings);
    play_demo(&mut h, Scenario::All, 1);
    assert!((h.state().test_zoom_applied() - 1.4).abs() < 1e-6);
    assert!(
        (h.ctx.zoom_factor() - 1.4).abs() < 1e-3,
        "egui got the zoom"
    );
    // The same 1440×900 physical window, now 1.4× larger.
    h.set_size(vec2(1440.0, 900.0) / 1.4);
    for _ in 0..6 {
        h.step();
    }
    let got = h.ctx.content_rect().size() * h.ctx.pixels_per_point();
    assert!(
        (got.x - 1440.0).abs() < 2.0 && (got.y - 900.0).abs() < 2.0,
        "rendered {got:?}"
    );
    save(&mut h, "zoom_1_4_desktop_1440x900");
}

/// Measures what the on-demand system font fallback costs (run with `--ignored --nocapture`).
#[test]
#[ignore = "measurement, not a check"]
fn measure_system_font_provider() {
    use egui::epaint::text::{FallbackRequest, FontProvider};
    let mb = || memory_stats::memory_stats().map_or(0.0, |m| m.physical_mem as f64 / 1048576.0);
    let before = mb();
    let p = egui_system_font_provider::SystemFontProvider::new();
    let fam = egui::FontFamily::Proportional;
    let t = Instant::now();
    let _ = p.font_for(&FallbackRequest {
        cluster: "a",
        family: &fam,
    });
    let enumerated = mb();
    println!(
        "enumerate: {:?}, {:.1} MB -> {:.1} MB",
        t.elapsed(),
        before,
        enumerated
    );
    let t = Instant::now();
    let cjk = p.font_for(&FallbackRequest {
        cluster: "请",
        family: &fam,
    });
    println!(
        "CJK lookup: {:?}, found {:?}, now {:.1} MB",
        t.elapsed(),
        cjk.map(|f| f.name),
        mb()
    );
}

/// Sends one Claude Code hook payload for `session`, stamped `ts_ms`.
fn send_hook(
    h: &Harness<'static, GlassBoxApp>,
    session: &str,
    event: &str,
    extra: serde_json::Value,
    ts_ms: u64,
) {
    use glassbox_core::protocol::{Envelope, Source};
    let mut p = serde_json::json!({
        "session_id": session,
        "transcript_path": "",
        "cwd": "C:\\work\\parser",
        "hook_event_name": event,
    });
    if let (Some(o), serde_json::Value::Object(e)) = (p.as_object_mut(), extra) {
        o.extend(e);
    }
    let mut env = Envelope::new(Source::Demo, p);
    env.ts_ms = ts_ms;
    h.state().test_send(env);
}

/// A tool call from `PreToolUse` at `start` to its end `dur_ms` later (`PostToolUseFailure` with
/// `error` when given); no end at all when `dur_ms` is `None`.
fn send_call(
    h: &Harness<'static, GlassBoxApp>,
    session: &str,
    id: &str,
    (tool, input): (&str, serde_json::Value),
    start: u64,
    end: Option<(u64, Option<&str>)>,
) {
    use serde_json::json;
    let call = json!({"tool_name": tool, "tool_input": input, "tool_use_id": id});
    send_hook(h, session, "PreToolUse", call.clone(), start);
    if let Some((dur, error)) = end {
        let (event, extra) = match error {
            Some(e) => ("PostToolUseFailure", json!({"error": e})),
            None => ("PostToolUse", json!({"tool_response": "ok"})),
        };
        let mut payload = call;
        if let (Some(o), serde_json::Value::Object(e)) = (payload.as_object_mut(), extra) {
            o.extend(e);
        }
        send_hook(h, session, event, payload, start + dur);
    }
}

/// Feed rows: tool calls are buttons, and only rows on screen are in the accessibility tree.
fn button_count(h: &Harness<'static, GlassBoxApp>) -> usize {
    h.query_all_by_role(egui::Role::Button).count()
}

/// The feed at its extremes: a 64-step plan, a 300-row feed, a doom loop, slow, failed, running
/// and background calls. Renders at many shapes and in HUD mode, expands the plan, walks the
/// failures with `E`, filters to the loop's failures and dismisses the banner, without panicking.
#[test]
fn feed_rows_plan_and_loop_render() {
    use serde_json::json;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    let now = glassbox_core::now_ms();
    let t0 = now.saturating_sub(200_000);
    let s = "feed-extremes";
    send_hook(
        &h,
        s,
        "UserPromptSubmit",
        json!({"prompt": "Write the parser and its tests"}),
        t0,
    );
    let todos: Vec<serde_json::Value> = (0..64)
        .map(|k| {
            let status = match k {
                0..20 => "completed",
                20 => "in_progress",
                _ => "pending",
            };
            json!({
                "content": format!("Step {k}: {}", if k % 9 == 0 { "a very long step description that will not fit on one line of the plan list at any reasonable width" } else { "write the parser tests" }),
                "activeForm": format!("Writing the parser tests ({k})"),
                "status": status,
            })
        })
        .collect();
    send_call(
        &h,
        s,
        "plan1",
        ("TodoWrite", json!({"todos": todos})),
        t0 + 10,
        Some((5, None)),
    );
    for i in 0..320u64 {
        let ts = t0 + 1_000 + i * 400;
        let id = format!("toolu_feed_{i}");
        let (tool, dur) = match i % 4 {
            0 => (
                (
                    "Read",
                    json!({"file_path": format!("C:\\work\\parser\\src\\deeply\\nested\\module_{i}\\grammar_rules.rs")}),
                ),
                12,
            ),
            1 => (
                (
                    "Edit",
                    json!({"file_path": format!("C:\\work\\parser\\src\\lib_{}.rs", i % 6), "old_string": "fn a() {}\n", "new_string": "fn a() {\n    b();\n}\n"}),
                ),
                40,
            ),
            2 => (("Grep", json!({"pattern": "fn parse_"})), 3),
            _ => (
                ("Bash", json!({"command": "cargo check"})),
                if i == 315 {
                    14_200
                } else {
                    1_800 + (i % 5) * 100
                },
            ),
        };
        send_call(&h, s, &id, tool, ts, Some((dur, None)));
        if i % 100 == 0 {
            wait_ingest(&mut h);
        }
    }
    send_call(
        &h,
        s,
        "hung",
        ("Bash", json!({"command": "sleep 99999"})),
        now - 65_000,
        None,
    );
    for k in 0..3u64 {
        send_call(
            &h,
            s,
            &format!("npm{k}"),
            ("Bash", json!({"command": "npm test"})),
            now - 60_000 + k * 5_000,
            Some((
                1_200,
                Some(
                    "Exit code 1\n> parser@1.0.0 test\nFAIL src/parser.test.ts\n  ● parses › empty input",
                ),
            )),
        );
    }
    send_call(
        &h,
        s,
        "new1",
        (
            "Write",
            json!({"file_path": "C:\\work\\parser\\src\\tokens.rs", "content": "pub enum Token {\n    Ident,\n    Number,\n}\n"}),
        ),
        now - 40_000,
        Some((8, None)),
    );
    send_call(
        &h,
        s,
        "dev",
        (
            "Bash",
            json!({"command": "npm run dev", "run_in_background": true}),
        ),
        now - 30_000,
        None,
    );
    wait_ingest(&mut h);
    for _ in 0..20 {
        h.step();
    }
    save(&mut h, "feed_desktop_1440x900");
    assert!(
        h.query_by_label("Show failures").is_some(),
        "the npm test loop shows its banner"
    );

    // The plan expands into a scrolling list.
    h.get_by_role_and_label(egui::Role::Button, "Plan").click();
    for _ in 0..6 {
        h.step();
    }
    save(&mut h, "feed_plan_expanded_desktop_1440x900");

    // E walks to the newest failure and flashes it.
    let over_feed = h
        .get_by_role_and_label(egui::Role::Button, "Plan")
        .rect()
        .center();
    h.hover_at(over_feed);
    h.step();
    h.key_press(egui::Key::E);
    for _ in 0..3 {
        h.step();
    }
    save(&mut h, "feed_e_jump_desktop_1440x900");
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::E);
    h.step();

    // Only the loop's failures, then everything again.
    h.get_by_label("Show failures").click();
    for _ in 0..4 {
        h.step();
    }
    save(&mut h, "feed_failures_only_desktop_1440x900");
    assert!(h.query_by_label("Show all").is_some(), "the toggle flips");
    h.get_by_label("Show all").click();
    for _ in 0..4 {
        h.step();
    }

    for s in SHAPES.iter().filter(|s| {
        [
            "side_strip_360x900",
            "tiny_320x240",
            "4k_hidpi_3840x2160_x2",
            "wide_short_1600x360",
            "minimal_120x80",
            "ultrawide_3440x1440",
        ]
        .contains(&s.name)
    }) {
        resize(&mut h, s);
        save(&mut h, &format!("feed_{}", s.name));
        // In a single tabbed slot, the feed itself.
        if let Some(tab) = h.query_by_role_and_label(egui::Role::Tab, "Activity") {
            tab.click();
            for _ in 0..4 {
                h.step();
            }
            save(&mut h, &format!("feed_{}_activity", s.name));
        }
    }
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(
        &ctx,
        crate::actions::UiAction::SetDensity(crate::settings::Density::Compact),
    );
    for s in SHAPES.iter().filter(|s| {
        [
            "side_strip_360x900",
            "desktop_1440x900",
            "ultrawide_3440x1440",
        ]
        .contains(&s.name)
    }) {
        resize(&mut h, s);
        save(&mut h, &format!("feed_compact_{}", s.name));
    }
    h.state_mut().test_set_hud(true);
    resize(&mut h, &SHAPES[4]);
    save(&mut h, "feed_hud_desktop_1440x900");
    h.state_mut().test_set_hud(false);
    resize(&mut h, &SHAPES[4]);

    // Dismissing the banner hides it for good.
    h.get_by_label("Dismiss").click();
    for _ in 0..4 {
        h.step();
    }
    assert!(
        h.query_by_label("Show failures").is_none(),
        "the banner is dismissed"
    );
}

/// Compact density fits more feed rows into the side strip than Comfortable.
#[test]
fn compact_density_shows_more_rows() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(360.0, 900.0, 1.0, data.path());
    // A scripted feed (the demo's prose can fill the small slot on its own): 80 finished reads.
    let t0 = glassbox_core::now_ms().saturating_sub(60_000);
    for i in 0..80u64 {
        send_call(
            &h,
            "density",
            &format!("toolu_density_{i}"),
            (
                "Read",
                serde_json::json!({"file_path": format!("C:\\work\\src\\mod_{i}.rs")}),
            ),
            t0 + i * 100,
            Some((20, None)),
        );
    }
    wait_ingest(&mut h);
    let strip = SHAPES
        .iter()
        .find(|s| s.name == "side_strip_360x900")
        .expect("side strip shape");
    resize(&mut h, strip);
    if let Some(tab) = h.query_by_role_and_label(egui::Role::Tab, "Activity") {
        tab.click();
        for _ in 0..4 {
            h.step();
        }
    }
    save(&mut h, "side_strip_360x900_comfortable");
    let comfortable = button_count(&h);
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(
        &ctx,
        crate::actions::UiAction::SetDensity(crate::settings::Density::Compact),
    );
    for _ in 0..4 {
        h.step();
    }
    save(&mut h, "side_strip_360x900_compact");
    let compact = button_count(&h);
    assert!(
        compact > comfortable,
        "compact shows more rows: {compact} vs {comfortable}"
    );
}
