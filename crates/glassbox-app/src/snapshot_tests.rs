//! Headless UI rendering of the real app (no window is ever created).
//!
//! The app is driven by `egui_kittest` with an offscreen wgpu renderer, fed the scripted demo
//! through the real ingest thread, and rendered at many window shapes and DPI scales. Every
//! render must succeed without panicking and must not come out blank; PNGs are written to
//! `GLASSBOX_UI_SNAPSHOT_DIR` when it is set, for visual review. No render is compared with a
//! stored image (rasterizers differ between machines); `pixels` instead compares renders made on
//! the same machine and checks the accessibility tree of the main window.
//!
//! Without a wgpu adapter (no GPU, no WARP or lavapipe) the rendering tests skip themselves and
//! each prints `skipped: no adapter` past cargo's output capture. With `GLASSBOX_REQUIRE_GPU=1`
//! they fail instead: CI sets it on the runners known to have a software rasterizer, so losing it
//! cannot turn every rendering test silently green.

use crate::app::{GlassBoxApp, StartOptions};
use crate::settings::{QualitySetting, Settings};
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use glassbox_cli::demo::{DemoOptions, Scenario, Step, build_timeline};
use std::path::PathBuf;
use std::time::{Duration, Instant};

mod chips;
mod layout;
mod light;
mod looks;
mod pictures;
mod pixels;
mod research_cards;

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
    Shape {
        name: "micro_180x120",
        w: 180.0,
        h: 120.0,
        ppp: 1.0,
    },
    Shape {
        name: "ticker_900x90",
        w: 900.0,
        h: 90.0,
        ppp: 1.0,
    },
    Shape {
        name: "hud_capsule_380x64",
        w: 380.0,
        h: 64.0,
        ppp: 1.0,
    },
    Shape {
        name: "hud_expanded_380x260",
        w: 380.0,
        h: 260.0,
        ppp: 1.0,
    },
];

fn out_dir() -> Option<PathBuf> {
    std::env::var_os("GLASSBOX_UI_SNAPSHOT_DIR").map(PathBuf::from)
}

/// GPU device creation is not reliably thread-safe across parallel harnesses on every driver.
///
/// WARP (the software rasterizer the harnesses prefer on Windows) crashes the whole test binary
/// with an access violation on one of its pool threads when two tests make and use devices at
/// once. Every harness that renders, and so makes a device, does it holding this lock.
static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

thread_local! {
    /// True on a test's thread while it holds a [`GpuGuard`]: [`assert_holds_gpu`] checks it.
    static HOLDS_GPU: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// [`GPU`] held by this thread; dropping it releases the lock and clears [`HOLDS_GPU`].
pub(crate) struct GpuGuard {
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl Drop for GpuGuard {
    fn drop(&mut self) {
        // Runs before the field drops, so the flag is never true while the lock is free.
        HOLDS_GPU.set(false);
    }
}

#[must_use = "the GPU lock is released as soon as this guard drops"]
pub(crate) fn gpu_lock() -> GpuGuard {
    let guard = GPU
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    HOLDS_GPU.set(true);
    GpuGuard { _guard: guard }
}

/// True when wgpu finds an adapter (a GPU or a software rasterizer such as WARP or lavapipe).
///
/// Without one the rendering tests skip themselves instead of failing on GPU-less machines, and
/// each call prints a `skipped: no adapter` line naming the test (see [`report_no_adapter`]).
/// With `GLASSBOX_REQUIRE_GPU=1` a missing adapter fails the calling test instead.
pub(crate) fn gpu_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let ok = *AVAILABLE.get_or_init(|| {
        std::panic::catch_unwind(|| {
            egui_kittest::wgpu::create_render_state(
                egui_kittest::wgpu::default_wgpu_setup(),
                eframe::egui_wgpu::RendererOptions::default(),
            )
        })
        .is_ok()
    });
    if !ok {
        report_no_adapter("offscreen UI rendering");
    }
    ok
}

/// True when `GLASSBOX_REQUIRE_GPU` is `1`: a rendering test without an adapter fails.
pub(crate) fn gpu_required() -> bool {
    std::env::var_os("GLASSBOX_REQUIRE_GPU").is_some_and(|v| v == "1")
}

/// A rendering test found no adapter: fails it under `GLASSBOX_REQUIRE_GPU=1`, otherwise prints
/// a `skipped` line for it.
///
/// The line goes straight to the process's stderr: cargo test captures `eprintln!` and shows it
/// only for failing tests, which is how a skip used to look exactly like a pass.
pub(crate) fn report_no_adapter(what: &str) {
    // libtest names each test's thread after the test.
    let thread = std::thread::current();
    let test = thread.name().unwrap_or("?");
    assert!(
        !gpu_required(),
        "{test}: no wgpu adapter for {what}, and GLASSBOX_REQUIRE_GPU=1 requires one"
    );
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr().lock(),
        "{test}: skipped: no adapter ({what} not tested; GLASSBOX_REQUIRE_GPU=1 makes this fail)"
    );
}

/// Skips the calling test (returns early) when there is no wgpu adapter; see [`gpu_available`].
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
    // "Follow system" would read the host's animation setting (off on CI's Windows Server
    // runners), so renders and timing would depend on the machine. Tests about reduced motion
    // ask for it explicitly.
    let mut settings = settings;
    if settings.reduce_motion == crate::settings::ReduceMotionSetting::Auto {
        settings.reduce_motion = crate::settings::ReduceMotionSetting::Off;
    }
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
                watch_path: None,
            },
        )
    })
}

/// Waits until every envelope sent so far is in the model.
///
/// Frames advance the harness's simulated clock, so they are stepped only to drain what the
/// ingest thread produced, never while waiting on it: a slow machine must not age the scene
/// (glows, fades, folds) more than a fast one.
fn wait_ingest(h: &mut Harness<'static, GlassBoxApp>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        while !h.state().test_envelopes_taken() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        // The ingest thread may still hold the last envelope it took off the queue.
        std::thread::sleep(Duration::from_millis(30));
        h.step();
        if h.state().test_ingest_idle() || Instant::now() >= deadline {
            break;
        }
    }
}

/// Plays the scripted demo into the app, stepping simulated frames between batches so typing and
/// build-out animations progress.
fn play_demo(h: &mut Harness<'static, GlassBoxApp>, scenario: Scenario, frames_per_step: usize) {
    play_steps(h, demo_steps(scenario), frames_per_step);
}

/// The scripted demo's steps for `scenario`.
fn demo_steps(scenario: Scenario) -> Vec<Step> {
    let mut opts = DemoOptions::new(scenario);
    opts.session_id = "demo-snapshot".into();
    build_timeline(&opts)
}

/// Plays demo steps into the app (see [`play_demo`]).
fn play_steps(h: &mut Harness<'static, GlassBoxApp>, steps: Vec<Step>, frames_per_step: usize) {
    for step in steps {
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

/// Call before `Harness::render`: rendering needs this thread to hold [`gpu_lock`]. A harness
/// built without a GPU still renders, and kittest then makes a device of its own, which must
/// not happen beside the tests that hold the lock (see `GPU`).
fn assert_holds_gpu() {
    assert!(
        HOLDS_GPU.get(),
        "rendering needs a graphics device: hold gpu_lock while rendering"
    );
}

/// The flag [`assert_holds_gpu`] reads is true only while the guard lives, so a guard dropped
/// early (`let _ = gpu_lock();`) does not pass for a held lock.
#[test]
fn gpu_flag_follows_the_guard() {
    assert!(!HOLDS_GPU.get());
    let gpu = gpu_lock();
    assert!(HOLDS_GPU.get());
    drop(gpu);
    assert!(!HOLDS_GPU.get());
    let _ = gpu_lock();
    assert!(!HOLDS_GPU.get());
}

/// Renders the frame (failing the test on a render error or a blank picture), writes it to
/// `GLASSBOX_UI_SNAPSHOT_DIR` when that is set, and returns its RGBA bytes.
fn save<S>(h: &mut Harness<'_, S>, name: &str) -> Vec<u8> {
    assert_holds_gpu();
    let img = match h.render() {
        Ok(img) => img,
        // kittest waits 10 s for a frame. A software rasterizer (WARP on a GPU-less CI runner)
        // under load can take longer for the biggest frames (4K at twice the scale, full of
        // content); the retry's wait also covers the first frame still in flight. Any other
        // error, or a second timeout, fails.
        Err(e) if e.contains("timed out") => {
            eprintln!("{name}: render timed out ({e}); retrying once");
            h.render().expect("render (retried after a timeout)")
        }
        Err(e) => panic!("render: {e}"),
    };
    assert!(img.width() > 0 && img.height() > 0);
    assert_not_blank(img.as_raw(), name);
    if let Some(dir) = out_dir() {
        std::fs::create_dir_all(&dir).expect("snapshot dir");
        img.save(dir.join(format!("{name}.png"))).expect("save png");
    }
    img.into_raw()
}

/// The RGBA pixels hold at least a few colours: every frame of the app has text or edges, so a
/// picture of one flat colour (or nearly) is a renderer that drew nothing. Stops at the first few
/// colours, so it costs little on a big frame.
fn assert_not_blank(rgba: &[u8], name: &str) {
    const ENOUGH: usize = 8;
    let mut seen: Vec<&[u8; 4]> = Vec::with_capacity(ENOUGH);
    for px in rgba.as_chunks::<4>().0 {
        if !seen.contains(&px) {
            seen.push(px);
            if seen.len() == ENOUGH {
                return;
            }
        }
    }
    panic!("{name}: the render is blank ({} colours)", seen.len());
}

/// [`save`] where the harness has a GPU: for tests whose checks also run without one.
fn save_if<S>(gpu: bool, h: &mut Harness<'_, S>, name: &str) {
    if gpu {
        save(h, name);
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
    for s in SHAPES.iter().filter(|s| !s.name.starts_with("hud_")) {
        resize(&mut h, s);
        save(&mut h, s.name);
    }
    // The HUD shapes: through HUD mode as the hotkey enters it, the card through a hover; and
    // the capsule at two scales.
    render_hud_shapes(&mut h);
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

/// Each demo scenario alone renders (exercises empty panels next to populated ones). The agents
/// scenario is also captured mid-permission: the state pill turns amber, says what needs
/// permission and stays visible (compact on tiny windows) at every window shape.
#[test]
fn renders_each_scenario() {
    let _gpu = gpu_lock();
    require_gpu!();
    for (sc, name) in [
        (Scenario::Code, "scenario_code"),
        (Scenario::City, "scenario_city"),
    ] {
        let data = tempfile::tempdir().expect("tempdir");
        let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
        play_demo(&mut h, sc, 2);
        save(&mut h, name);
    }

    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    let mut steps = demo_steps(Scenario::Agents);
    let ask = steps
        .iter()
        .position(|s| s.envelope.payload["hook_event_name"] == "PermissionRequest")
        .expect("the agents scenario asks for permission");
    let rest = steps.split_off(ask + 1);
    play_steps(&mut h, steps, 2);
    // Let the pill's three "needs you" rings finish (they run on the wall clock).
    std::thread::sleep(crate::motion::PULSE_TOTAL + Duration::from_millis(100));
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(
        h.state().test_glance().view.kind,
        glassbox_core::model::RunKind::NeedsYou
    );
    save(&mut h, "scenario_agents_permission");
    let pill = h.get_by_label_contains("Claude state");
    let label = pill.accesskit_node().label().unwrap_or_default();
    assert!(
        label.contains("needs you") && label.contains("Needs permission: Bash"),
        "pill label: {label}"
    );
    let desktop_pill = h.get_by_label_contains("Claude state").rect().width();
    for s in SHAPES.iter().filter(|s| {
        [
            "desktop_1440x900",
            "side_strip_360x900",
            "tiny_320x240",
            "min_window_360x260",
        ]
        .contains(&s.name)
    }) {
        resize(&mut h, s);
        save(&mut h, &format!("pill_{}", s.name));
        let r = h.get_by_label_contains("Claude state").rect();
        let screen = h.ctx.content_rect();
        assert!(
            screen.contains_rect(r) && r.width() >= 14.0,
            "{}: pill at {r:?}",
            s.name
        );
        if s.w < crate::glance::COMPACT_BELOW_W {
            // Compact: the short headline ("Allow Bash?") and the timer's digits only.
            assert!(
                r.width() < desktop_pill * 0.6,
                "{}: compact pill {r:?}, desktop {desktop_pill}",
                s.name
            );
        } else {
            assert!(
                r.width() >= crate::glance::MIN_PILL_W,
                "{}: full pill",
                s.name
            );
        }
    }
    resize(&mut h, &SHAPES[4]);
    play_steps(&mut h, rest, 2);
    assert_eq!(
        h.state().test_glance().view.kind,
        glassbox_core::model::RunKind::Done
    );
    save(&mut h, "scenario_agents");
}

/// While the window is minimised eframe runs only `logic` (no `ui` pass): a permission prompt
/// must still retitle the window, badge its icon and flash the taskbar. Runs without a graphics
/// device.
#[test]
fn needs_you_alerts_while_minimised() {
    use egui::{UserAttentionType, ViewportCommand, ViewportId, ViewportInfo};
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let mut steps = demo_steps(Scenario::Agents);
    let ask = steps
        .iter()
        .position(|s| s.envelope.payload["hook_event_name"] == "PermissionRequest")
        .expect("the agents scenario asks for permission");
    steps.truncate(ask + 1);
    for step in steps {
        h.state().test_send(step.envelope);
    }
    let mut raw = egui::RawInput::default();
    raw.viewports.insert(
        ViewportId::ROOT,
        ViewportInfo {
            focused: Some(false),
            minimized: Some(true),
            ..ViewportInfo::default()
        },
    );
    let ctx = h.ctx.clone();
    let mut commands = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let out = ctx.run_logic(&raw, |ctx| h.state_mut().test_logic_only(ctx));
        commands.extend(out.viewport_commands.into_values().flatten());
        let kind = h.state().test_glance().view.kind;
        if h.state().test_ingest_idle() && kind == glassbox_core::model::RunKind::NeedsYou {
            break;
        }
        assert!(Instant::now() < deadline, "the prompt never arrived");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        commands.contains(&ViewportCommand::RequestUserAttention(
            UserAttentionType::Informational
        )),
        "taskbar flash: {commands:?}"
    );
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::Title(t) if t.contains("Needs you"))),
        "title: {commands:?}"
    );
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::Icon(Some(_)))),
        "badge"
    );
}

/// Clearing a small model is undoable for a few seconds; a model too big to keep a copy of asks
/// first in a dialog. Runs without a graphics device.
#[test]
fn clear_offers_undo_or_asks_first() {
    use crate::actions::UiAction;
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    let before = h.state().test_event_count();
    assert!(before > 10);
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    assert_eq!(h.state().test_event_count(), 0, "cleared at once");
    assert!(!h.state().test_clear_dialog_open());
    // The toast slides in on the wall clock.
    std::thread::sleep(crate::motion::BASE + Duration::from_millis(60));
    for _ in 0..4 {
        h.step();
    }
    assert!(h.query_by_label("Undo").is_some(), "an undo toast");
    h.get_by_label("Undo").click();
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().test_event_count(), before, "undo restores it all");

    // Too big to keep: the dialog asks first, and nothing is cleared until confirmed.
    h.state_mut().test_set_undo_limit(0);
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().test_clear_dialog_open());
    assert!(h.query_by_label_contains("can't be undone").is_some());
    assert_eq!(h.state().test_event_count(), before);
    h.get_by_label("Cancel").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(!h.state().test_clear_dialog_open());
    assert_eq!(h.state().test_event_count(), before);
    // Enter on a focused Cancel cancels: it never clears.
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label("Cancel").focus();
    h.step();
    h.key_press(egui::Key::Enter);
    for _ in 0..3 {
        h.step();
    }
    assert!(!h.state().test_clear_dialog_open(), "Enter pressed Cancel");
    assert_eq!(h.state().test_event_count(), before, "and cleared nothing");
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    h.step();
    h.get_by_label("Clear").click();
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().test_event_count(), 0);
    assert!(!h.state().test_clear_dialog_open());
    // The undo of the first clear is gone: a confirmed clear is final.
    h.state_mut().test_apply(&ctx, UiAction::UndoClear);
    assert_eq!(h.state().test_event_count(), 0);
}

/// Leaving HUD mode puts a maximized window back maximized and a fullscreen one back fullscreen,
/// at the normal geometry noted for the next start (where un-maximizing finds it). A window that
/// opened as the HUD goes where it was at the last run. The capsule is never noted as the main
/// window. Runs without a graphics device.
#[test]
fn leaving_hud_restores_maximized_fullscreen_and_the_noted_window() {
    use crate::ui_state::MainWindow;
    use egui::ViewportCommand;
    let noted = MainWindow {
        pos_px: [200, 150],
        size_pt: [1000.0, 700.0],
        scale: 1.0,
        maximized: false,
    };
    let set_view = |h: &mut Harness<'static, GlassBoxApp>, maximized: bool, fullscreen: bool| {
        if let Some(v) = h.input_mut().viewports.get_mut(&egui::ViewportId::ROOT) {
            v.maximized = Some(maximized);
            v.fullscreen = Some(fullscreen);
        }
    };
    let round_trip = |h: &mut Harness<'static, GlassBoxApp>| {
        h.state_mut().test_set_hud(true);
        for _ in 0..2 {
            h.step();
        }
        h.state_mut().test_clear_commands();
        h.state_mut().test_set_hud(false);
        h.step();
        h.state().test_viewport_commands().to_vec()
    };
    let size = ViewportCommand::InnerSize(vec2(1000.0, 700.0));
    for (maximized, fullscreen) in [(true, false), (false, true), (true, true)] {
        let data = tempfile::tempdir().expect("tempdir");
        let mut h = make_harness_no_gpu(data.path());
        h.state_mut().test_note_main_window(noted.clone());
        set_view(&mut h, maximized, fullscreen);
        h.step();
        let commands = round_trip(&mut h);
        let case = format!("maximized {maximized}, fullscreen {fullscreen}: {commands:?}");
        assert!(commands.contains(&size), "the normal size: {case}");
        assert_eq!(
            commands.contains(&ViewportCommand::Maximized(true)),
            maximized,
            "{case}"
        );
        assert_eq!(
            commands.contains(&ViewportCommand::Fullscreen(true)),
            fullscreen,
            "{case}"
        );
        assert_eq!(
            h.state().test_noted_main_window().map(|w| w.size_pt),
            Some(noted.size_pt),
            "the capsule was not noted: {case}"
        );
    }

    // Opened as the HUD: leaving goes where the window was at the last run, not the default.
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    h.state_mut().test_note_main_window(noted.clone());
    h.state_mut().test_start_as_hud();
    h.step();
    h.state_mut().test_clear_commands();
    h.state_mut().test_set_hud(false);
    h.step();
    let commands = h.state().test_viewport_commands().to_vec();
    assert!(commands.contains(&size), "{commands:?}");
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::OuterPosition(_))),
        "{commands:?}"
    );
    assert!(!commands.contains(&ViewportCommand::Maximized(true)));
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().test_noted_main_window(), Some(&noted));
}

/// In fullscreen, Esc closes the topmost thing (the overview, the clear dialog) and only an Esc
/// with nothing else to close leaves fullscreen. Runs without a graphics device.
#[test]
fn esc_in_fullscreen_closes_the_topmost_thing_first() {
    use crate::actions::UiAction;
    use egui::ViewportCommand;
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    if let Some(v) = h.input_mut().viewports.get_mut(&egui::ViewportId::ROOT) {
        v.fullscreen = Some(true);
    }
    let ctx = h.ctx.clone();
    let left = |h: &Harness<'static, GlassBoxApp>| {
        h.state()
            .test_viewport_commands()
            .contains(&ViewportCommand::Fullscreen(false))
    };
    let esc = |h: &mut Harness<'static, GlassBoxApp>| {
        h.key_press(egui::Key::Escape);
        for _ in 0..3 {
            h.step();
        }
    };

    h.state_mut().test_apply(&ctx, UiAction::SetOverview(true));
    for _ in 0..3 {
        h.step();
    }
    h.state_mut().test_clear_commands();
    esc(&mut h);
    assert!(!h.state().test_overview(), "Esc closed the overview");
    assert!(!left(&h), "and stayed in fullscreen");

    let events = h.state().test_event_count();
    h.state_mut().test_set_undo_limit(0);
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().test_clear_dialog_open());
    esc(&mut h);
    assert!(!h.state().test_clear_dialog_open(), "Esc closed the dialog");
    assert_eq!(h.state().test_event_count(), events, "and cleared nothing");
    assert!(!left(&h), "and stayed in fullscreen");

    esc(&mut h);
    assert!(left(&h), "an Esc with nothing open leaves fullscreen");
}

/// macOS: a pinned window that leaves full-screen is raised to the top level again (winit drops
/// it to the normal level on the way); elsewhere nothing is sent. Runs without a graphics device.
#[test]
fn leaving_full_screen_while_pinned_raises_the_window_again() {
    use egui::{ViewportCommand, WindowLevel};
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let ctx = h.ctx.clone();
    h.state_mut().test_set_pinned(&ctx, true);
    let set_full = |h: &mut Harness<'static, GlassBoxApp>, on: bool| {
        if let Some(v) = h.input_mut().viewports.get_mut(&egui::ViewportId::ROOT) {
            v.fullscreen = Some(on);
        }
        for _ in 0..3 {
            h.step();
        }
    };
    let raised = |h: &Harness<'static, GlassBoxApp>| {
        h.state()
            .test_viewport_commands()
            .iter()
            .filter(|c| **c == ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop))
            .count()
    };
    set_full(&mut h, true);
    h.state_mut().test_clear_commands();
    // Staying full-screen sends nothing.
    set_full(&mut h, true);
    assert_eq!(raised(&h), 0);
    set_full(&mut h, false);
    let want = usize::from(cfg!(target_os = "macos"));
    assert_eq!(raised(&h), want, "raised once on leaving, on macOS only");
    // Unpinned, leaving full-screen keeps the normal level.
    h.state_mut().test_set_pinned(&ctx, false);
    set_full(&mut h, true);
    h.state_mut().test_clear_commands();
    set_full(&mut h, false);
    assert_eq!(raised(&h), 0);
}

/// Keyboard paths: with several panels and the pointer off the feed, J still moves the feed's
/// selection while no widget has the focus; a panel's title row takes the focus, Enter opens its
/// menu, and its Pop out pops the panel out. Runs without a graphics device.
#[test]
fn feed_keys_and_panel_menus_work_from_the_keyboard() {
    use glassbox_core::layout::PanelId;
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    h.event(egui::Event::PointerGone);
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().test_selected(), None);
    h.key_press(egui::Key::J);
    for _ in 0..3 {
        h.step();
    }
    assert!(
        h.state().test_selected().is_some(),
        "j selected a call with the pointer away from the feed"
    );
    h.key_press(egui::Key::Escape);
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().test_selected(), None);

    let popped = |h: &Harness<'static, GlassBoxApp>| {
        crate::dock_ui::prefs_of(h.state().test_ui_state().state()).is_popped(PanelId::Code)
    };
    assert!(!popped(&h));
    h.get_by_label(&crate::dock_ui::panel_menu_label(PanelId::Code))
        .focus();
    h.step();
    h.key_press(egui::Key::Enter);
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().test_selected(), None, "Enter went to the menu");
    let pop = format!(
        "{}  {}",
        crate::theme::icon::ARROW_SQUARE_OUT,
        crate::dock_ui::POP_OUT
    );
    h.get_by_label(&pop).focus();
    h.step();
    h.key_press(egui::Key::Enter);
    for _ in 0..3 {
        h.step();
    }
    assert!(popped(&h), "Pop out from the keyboard");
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
    // Toasts sit top-right, clear of the timeline at the bottom, with their action buttons.
    let button = h.get_by_label("Change shortcut").rect();
    assert!(
        button.center().x > 720.0 && button.max.y < 450.0,
        "toast action at {button:?}"
    );
    assert_eq!(
        h.query_all_by_label("Dismiss").count(),
        2,
        "both toasts can be dismissed"
    );
    h.state_mut().test_open_settings();
    for _ in 0..6 {
        h.step();
    }
    save(&mut h, "settings_desktop");
    assert_eq!(
        h.query_all_by_label("Dismiss").count(),
        0,
        "toasts wait behind the settings instead of covering them"
    );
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
    // The window opened without a section has the expert settings folded away.
    let shortcuts = format!("{}  Shortcuts", crate::theme::icon::LIGHTNING);
    assert!(
        h.query_by_label("Advanced").is_some() && h.query_by_label(&shortcuts).is_none(),
        "the shortcuts are under Advanced"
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
    let window = h
        .ctx
        .memory(|m| m.area_rect(egui::Id::unique("glassbox_settings")))
        .expect("the settings window is open");
    assert!(
        window.min.x >= 0.0 && window.max.x <= 360.0,
        "the settings fit a narrow window, Advanced open: {window:?}"
    );
    // Diagnostics lists the recent notices (where the "+N more" chip leads).
    h.state_mut().test_apply(
        &ctx,
        crate::actions::UiAction::OpenSettingsAt(crate::settings_ui::SettingsSection::Diagnostics),
    );
    for _ in 0..10 {
        h.step();
    }
    save(&mut h, "settings_diagnostics_360x260");
    assert!(
        h.query_by_label_contains("preview server failed to start")
            .is_some(),
        "the error is listed under Diagnostics"
    );
    // The Notifications section, scrolled into view. Its test button goes to the disabled
    // desktop of headless renders: no notification, no sound on this machine.
    h.get_by_label("Test notification").scroll_to_me();
    for _ in 0..10 {
        h.step();
    }
    save(&mut h, "settings_notifications_360x260");
    let window = h
        .ctx
        .memory(|m| m.area_rect(egui::Id::unique("glassbox_settings")))
        .expect("the settings window is open");
    let test = h.get_by_label("Test notification").rect();
    assert!(
        window.contains_rect(test),
        "the test button is in view: {test:?} in {window:?}"
    );
    assert!(
        h.query_by_label("Stay quiet while the system's Do Not Disturb is on")
            .is_some()
    );
    h.get_by_label("Test notification").click();
    for _ in 0..2 {
        h.step();
    }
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
    // The failing command's full body, drilled in at the smallest shape.
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::SelectTool("b1".into()));
    for _ in 0..4 {
        h.step();
    }
    save(&mut h, "stress_detail");
    assert!(h.query_by_label("Copy command").is_some(), "the Bash body");
}

/// Terminal blocks: successes collapse behind the newest three, a failed `cargo test` keeps a
/// rail and an error test chip, a background command gets its chip, a long command is
/// middle-ellipsised and a running one spins. Rendered with a block selected, at several shapes.
#[test]
fn terminal_blocks_render() {
    use glassbox_core::protocol::{Envelope, Source};
    use serde_json::json;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    let base = |event: &str| {
        json!({
            "session_id": "terminal-blocks",
            "transcript_path": "",
            "cwd": "C:\\work\\shop",
            "hook_event_name": event,
        })
    };
    let send = |h: &Harness<'static, GlassBoxApp>, event: &str, extra: serde_json::Value| {
        let mut p = base(event);
        if let (Some(o), serde_json::Value::Object(e)) = (p.as_object_mut(), extra) {
            o.extend(e);
        }
        h.state().test_send(Envelope::new(Source::Demo, p));
    };
    let long = format!(
        "node --test --test-reporter=tap {} test/cart.test.js",
        "test/fixtures/very/deep/folder/".repeat(4)
    );
    let ok_runs = [
        (
            "b1",
            "git status --short",
            " M src/cart.js\n?? test/cart.test.js\n",
            false,
        ),
        ("b2", "npm ci", "added 212 packages in 3s\n", false),
        (
            "b3",
            "npm run dev",
            "Command running in background with ID: dev1\n",
            true,
        ),
        (
            "b4",
            long.as_str(),
            "TAP version 13\nok 1 - adds\nok 2 - removes\nok 3 - totals\n1..3\n# tests 3\n# pass 3\n# fail 0\n",
            false,
        ),
        (
            "b5",
            "ls src &&\n  wc -l src/*.js",
            "cart.js\nindex.js\n",
            false,
        ),
    ];
    for (id, command, stdout, bg) in ok_runs {
        let input =
            json!({"command": command, "description": "Check the shop", "run_in_background": bg});
        send(
            &h,
            "PreToolUse",
            json!({"tool_name": "Bash", "tool_input": input, "tool_use_id": id}),
        );
        send(
            &h,
            "PostToolUse",
            json!({"tool_name": "Bash", "tool_input": input, "tool_use_id": id,
                   "tool_response": {"stdout": stdout, "stderr": "", "interrupted": false, "isImage": false}}),
        );
        if id == "b2" {
            let input = json!({"command": "cargo test --workspace"});
            send(
                &h,
                "PreToolUse",
                json!({"tool_name": "Bash", "tool_input": input, "tool_use_id": "fail"}),
            );
            send(
                &h,
                "PostToolUseFailure",
                json!({"tool_name": "Bash", "tool_input": input, "tool_use_id": "fail",
                       "error": "Exit code 101\nrunning 3 tests\ntest cart::adds ... ok\ntest cart::totals ... FAILED\ntest result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"}),
            );
        }
    }
    send(
        &h,
        "PreToolUse",
        json!({"tool_name": "Bash", "tool_input": {"command": "sleep 30"}, "tool_use_id": "run"}),
    );
    wait_ingest(&mut h);
    let ctx = h.ctx.clone();
    let focus_terminal =
        crate::actions::UiAction::FocusPanel(glassbox_core::layout::PanelId::Terminal);
    h.state_mut().test_apply(&ctx, focus_terminal.clone());
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::SelectTool("fail".into()));
    for _ in 0..20 {
        h.step();
    }
    // Headers carry what their chips paint, for screen readers and for these checks.
    let header = |h: &Harness<'static, GlassBoxApp>, label: &str| {
        use egui_kittest::kittest::NodeT;
        h.query_all_by_label_contains(label)
            .find(|n| n.accesskit_node().role() == egui::accesskit::Role::Button)
            .map(|n| n.accesskit_node().toggled())
    };
    assert_eq!(
        header(
            &h,
            "cargo test --workspace, exit 101, 1 failed \u{b7} 2 passed"
        ),
        Some(Some(egui::accesskit::Toggled::True)),
        "the failed command stays open with its exit code and test chip"
    );
    assert_eq!(
        header(&h, "test/cart.test.js, exit 0, 3 passed"),
        Some(Some(egui::accesskit::Toggled::True)),
        "the TAP run reads 3 passed"
    );
    assert_eq!(
        header(&h, "npm run dev, in background"),
        Some(Some(egui::accesskit::Toggled::False)),
        "an older successful command is collapsed; a background one shows no exit code"
    );
    assert!(
        header(&h, "sleep 30, running").is_some(),
        "the running command says so"
    );
    save(&mut h, "terminal_blocks_desktop_1440x900");
    for s in SHAPES.iter().filter(|s| {
        [
            "side_strip_360x900",
            "tiny_320x240",
            "4k_hidpi_3840x2160_x2",
            "minimal_120x80",
        ]
        .contains(&s.name)
    }) {
        resize(&mut h, s);
        // Small shapes share one slot between panels: bring the terminal forward again.
        h.state_mut().test_apply(&ctx, focus_terminal.clone());
        for _ in 0..4 {
            h.step();
        }
        save(&mut h, &format!("terminal_blocks_{}", s.name));
    }
    // The HUD's card lists the shell calls (a panel focus does not apply there).
    resize(&mut h, &SHAPES[4]);
    enter_hud(&mut h);
    h.state_mut().test_apply(&ctx, focus_terminal);
    hover_expand(&mut h);
    save(&mut h, "terminal_blocks_hud_expanded");
}

/// Whether the app is idle: it wants no frame, or only the one wake for when the glance changes
/// on its own (a finished turn fading to idle wakes the UI once then), give or take the real
/// time since the frame.
fn is_idle(h: &Harness<'static, GlassBoxApp>) -> bool {
    let app = h.state();
    match app.test_next_frame_in() {
        None => true,
        Some((after, crate::motion::Class::Afterglow)) => app
            .test_glance_changes_at()
            .and_then(|at| at.checked_sub(app.test_now_ms()))
            .is_some_and(|due| after.abs_diff(Duration::from_millis(due)) < Duration::from_secs(1)),
        Some(_) => false,
    }
}

/// Runs the app's clock a minute ahead (past the short animations and the one-off changes events
/// schedule, such as a card folding or a notice expiring), then steps until the app is idle
/// ([`is_idle`]), failing with `what` if it still wants frames once the live window has passed in
/// real time too.
fn settle_idle(h: &mut Harness<'static, GlassBoxApp>, what: &str) {
    h.state_mut().test_skip_time(Duration::from_secs(61));
    let deadline = Instant::now() + crate::app::LIVE_WINDOW + Duration::from_secs(2);
    loop {
        h.step();
        if is_idle(h) {
            break;
        }
        let pending = h.state().test_next_frame_in();
        assert!(Instant::now() < deadline, "{what}: {pending:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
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

/// After the demo finishes, every animation (typing, build-out, pulses, the live dot, the status
/// bar's sparkline) winds down, so the app stops asking for frames. Checked without a graphics
/// device and, when there is one, with the 3D build-out.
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
    h.step();
    assert!(
        h.state().test_pending_frame().is_some(),
        "the live dot and the sparkline move right after events"
    );
    settle_idle(&mut h, "still wants frames after the live window");
}

/// Follows the app's own wake-ups through `span` of simulated time: each frame it asks for is
/// jumped to on its clock and drawn. Returns how long each wait was (`None` past `limit` frames:
/// something animates without end).
fn wakes_over(
    h: &mut Harness<'static, GlassBoxApp>,
    span: Duration,
    limit: usize,
) -> Option<Vec<Duration>> {
    let mut skipped = Duration::ZERO;
    let mut waits = Vec::new();
    while waits.len() <= limit {
        h.step();
        let Some((after, _)) = h.state().test_next_frame_in() else {
            return Some(waits);
        };
        if skipped + after > span {
            return Some(waits);
        }
        h.state_mut().test_skip_time(after);
        skipped += after;
        waits.push(after);
    }
    None
}

/// Quiet means no frames: a few seconds after the last event (the live dot's window, the
/// sparkline's accent) nothing keeps drawing. The status bar's sparkline once ticked every second
/// for the minute its ring held events, a frame a second in every pause. Plays what
/// `scripts/measure-ram.ps1 -Demos chats,research -PopOuts 2` does, without a graphics device.
/// One-off changes the events scheduled (a finished card folding 10 s after the next turn began,
/// a turn fading to idle) may still draw once each, briefly; nothing recurs.
#[test]
fn quiet_after_chats_and_research_wants_no_frames() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Chats, 1);
    let ctx = h.ctx.clone();
    let st = h.state();
    let keys: Vec<_> = st
        .test_chats()
        .list(st.test_model(), st.test_now_ms())
        .into_iter()
        .map(|r| r.key)
        .take(2)
        .collect();
    assert_eq!(keys.len(), 2, "the chats demo shows its chats");
    for key in keys {
        h.state_mut()
            .test_apply(&ctx, crate::actions::UiAction::PopOut(key));
    }
    play_demo(&mut h, Scenario::Research, 1);
    assert_eq!(h.state().test_popouts().list.len(), 2);
    // Events just arrived: the live dot and the sparkline move.
    h.step();
    assert!(!is_idle(&h), "nothing moves right after events");
    // The short animations end within a few seconds...
    let settle = Duration::from_secs(10);
    assert!(
        wakes_over(&mut h, settle, 2_000).is_some(),
        "still animating {settle:?} after the last event: {:?}",
        h.state().test_next_frame_in()
    );
    // ...and then nothing wakes the app again and again for the rest of the minute (the
    // measurement's "after" phases), while the sparkline's ring still holds the events: an
    // episode is a wake after a pause of half a second or more.
    let waits = wakes_over(&mut h, Duration::from_secs(50), 200).expect("animates without end");
    let episodes = waits
        .iter()
        .filter(|w| **w >= Duration::from_millis(500))
        .count();
    assert!(episodes <= 3, "quiet but woken {episodes} times: {waits:?}");
}

/// Settings has a Providers (agents) section: a switch per agent with a one-line hint. Turning
/// one on applies at once (the gate takes its events, as an edit of `[providers]` in
/// `config.toml` would) and marks the settings to be written to `config.toml`.
#[test]
fn settings_providers_switch_agents_live() {
    use glassbox_core::provider::Provider;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(480.0, 1000.0, 1.0, data.path());
    h.step();
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(
        &ctx,
        crate::actions::UiAction::OpenSettingsAt(crate::settings_ui::SettingsSection::Providers),
    );
    for _ in 0..10 {
        h.step();
    }
    assert!(
        h.query_by_label("DeepSeek Harness (experimental)")
            .is_none(),
        "the experimental agents are under Advanced"
    );
    h.get_by_label("Advanced").click();
    for _ in 0..4 {
        h.step();
    }
    for p in Provider::ALL {
        assert!(
            h.query_by_label(crate::settings_ui::provider_label(p))
                .is_some(),
            "a switch for {}",
            p.name()
        );
        assert!(
            h.query_by_label(crate::settings_ui::provider_hint(p))
                .is_some(),
            "a hint for {}",
            p.name()
        );
    }
    save(&mut h, "settings_providers_480x1000");
    let gate = std::sync::Arc::clone(h.state().test_chats().gate());
    assert!(
        !gate.provider_enabled(Provider::DeepSeekHarness),
        "off by default"
    );
    assert!(!h.state().test_settings_dirty());

    for agent in ["DeepSeek Harness (experimental)", "Codex"] {
        h.get_by_label(agent).scroll_to_me();
        for _ in 0..12 {
            h.step();
        }
        h.get_by_label(agent).click();
        h.step();
    }
    for _ in 0..4 {
        h.step();
    }
    let st = h.state().test_settings();
    assert!(st.provider_deepseek_harness && !st.provider_codex);
    assert!(
        gate.provider_enabled(Provider::DeepSeekHarness) && !gate.provider_enabled(Provider::Codex),
        "applied at once"
    );
    assert!(h.state().test_settings_dirty(), "written to config.toml");
    save(&mut h, "settings_providers_switched_480x1000");
}

/// Quiet after usage telemetry means no frames either: the header's cost meter ticks while its
/// newest report is fresh (the live dot) and draws once more when the dot goes out, then holds
/// still while its 20-minute sparkline still shows the spend. It once asked for a frame at every
/// minute boundary for up to 20 minutes after the last report. Runs without a graphics device.
#[test]
fn quiet_after_usage_wants_no_frames() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let now = glassbox_core::now_ms();
    for (ago, cost) in [(40_000u64, 0.12), (20_000, 0.05), (0, 0.3)] {
        h.state().test_send(usage_report(
            "quiet-usage",
            now.saturating_sub(ago),
            cost,
            "claude-opus-4-5",
        ));
    }
    wait_ingest(&mut h);
    h.step();
    let labels: Vec<String> = h
        .query_all_by_label_contains("Cost")
        .filter_map(|n| n.accesskit_node().label())
        .collect();
    assert!(
        h.query_by_label_contains("20-minute trend").is_some(),
        "the meter shows its sparkline: {labels:?}"
    );
    // The live dot goes out within a minute of the newest report...
    assert!(
        wakes_over(&mut h, Duration::from_secs(70), 2_000).is_some(),
        "still animating a minute after the last report: {:?}",
        h.state().test_next_frame_in()
    );
    // ...and then nothing wakes the app again and again while the sparkline still holds the
    // spend (an episode is a wake after a pause of half a second or more).
    let waits =
        wakes_over(&mut h, Duration::from_secs(18 * 60), 200).expect("animates without end");
    let episodes = waits
        .iter()
        .filter(|w| **w >= Duration::from_millis(500))
        .count();
    assert!(episodes <= 2, "quiet but woken {episodes} times: {waits:?}");
    assert!(
        h.query_by_label_contains("20-minute trend").is_some(),
        "the meter still shows its sparkline"
    );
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
    settle_idle(&mut h, "a stale plan keeps asking for frames");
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

/// A turn whose tool call never ended (the terminal closed mid-command) stops spinning and
/// ticking once the spin limit has passed: the pill, the HUD and the turn card go still, and the
/// app asks for no frames, in the window and in HUD mode. Runs without a graphics device.
#[test]
fn lost_tool_end_stops_asking_for_frames() {
    use serde_json::json;

    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let t0 = glassbox_core::now_ms().saturating_sub(3_600_000);
    send_hook(
        &h,
        "lost-end",
        "UserPromptSubmit",
        json!({"prompt": "Build it"}),
        t0,
    );
    send_call(
        &h,
        "lost-end",
        "build",
        ("Bash", json!({"command": "cargo build"})),
        t0 + 10,
        None,
    );
    wait_ingest(&mut h);
    settle_idle(&mut h, "a lost tool end keeps asking for frames");
    assert_eq!(
        h.state().test_glance().shown_kind(),
        glassbox_core::model::RunKind::Idle
    );
    enter_hud(&mut h);
    for _ in 0..3 {
        h.step();
        assert!(is_idle(&h), "the HUD: {:?}", h.state().test_next_frame_in());
    }
}

/// A turn that ends while its call is still open (the call's result was lost, or a replayed
/// transcript ended mid-call) settles: the pill says done, nothing reads as running, and the app
/// asks for no frame within the settle window, in the window and in HUD mode. Runs without a
/// graphics device.
#[test]
fn stop_with_an_open_call_settles() {
    use glassbox_core::model::RunKind;
    use serde_json::json;

    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let t0 = h.state().test_now_ms();
    send_hook(
        &h,
        "open-at-stop",
        "UserPromptSubmit",
        json!({"prompt": "Run it"}),
        t0,
    );
    send_call(
        &h,
        "open-at-stop",
        "run",
        ("PowerShell", json!({"command": "./serve.ps1"})),
        t0 + 10,
        None,
    );
    send_hook(&h, "open-at-stop", "Stop", json!({}), t0 + 20);
    wait_ingest(&mut h);
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().test_glance().shown_kind(), RunKind::Done);
    assert!(
        !h.state()
            .test_model()
            .tool_calls()
            .iter()
            .any(|t| t.is_running(h.state().test_now_ms())),
        "the call stopped running with its turn"
    );
    settle_idle(
        &mut h,
        "a call left open by its turn's end keeps asking for frames",
    );
    // Inspected, it reads "No result", not a running timer, and asks for no frames either.
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::SelectTool("run".into()));
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.state().test_selected(), Some("run"));
    settle_idle(
        &mut h,
        "the inspector of a call its turn ended keeps asking for frames",
    );
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::ClearSelection);
    enter_hud(&mut h);
    for _ in 0..3 {
        h.step();
        assert!(is_idle(&h), "the HUD: {:?}", h.state().test_next_frame_in());
    }
}

/// A finished turn fades to idle ten minutes after it ended, with nothing ticking until then:
/// the app asks for that one frame, so the title, badge and pill do not keep saying "Done".
/// Runs without a graphics device.
#[test]
fn done_turn_wakes_the_ui_when_it_fades() {
    use glassbox_core::model::{DONE_FADES_AFTER_MS, RunKind};
    use serde_json::json;

    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    // Ended five minutes ago: five minutes until it fades.
    let end = glassbox_core::now_ms().saturating_sub(DONE_FADES_AFTER_MS / 2);
    send_hook(
        &h,
        "fading",
        "UserPromptSubmit",
        json!({"prompt": "Read it"}),
        end - 5_000,
    );
    send_call(
        &h,
        "fading",
        "read",
        ("Read", json!({"file_path": "src/lib.rs"})),
        end - 4_000,
        Some((100, None)),
    );
    send_hook(&h, "fading", "Stop", json!({}), end);
    wait_ingest(&mut h);
    settle_idle(&mut h, "a finished turn keeps asking for frames");
    assert_eq!(h.state().test_glance().shown_kind(), RunKind::Done);
    // The one wake left is when the turn fades (`is_idle` checked it against the app's clock).
    assert_eq!(
        h.state().test_glance_changes_at(),
        Some(end + DONE_FADES_AFTER_MS)
    );
    let (after, class) = h
        .state()
        .test_next_frame_in()
        .expect("a wake when the turn fades");
    assert_eq!(class, crate::motion::Class::Afterglow);
    h.state_mut()
        .test_skip_time(after + Duration::from_millis(500));
    h.step();
    assert_eq!(h.state().test_glance().shown_kind(), RunKind::Idle);
    // The pill crossfades to "Listening" (simulated time), then nothing moves.
    for _ in 0..30 {
        h.step();
    }
    assert_eq!(h.state().test_pending_frame(), None);
}

/// A session that never sends a turn end (here, events without a prompt) with a call left open
/// past the spin limit (a request never answered) and a later finished call settles as done:
/// the glance does not wait on a settle time already past, which asked for a frame every few
/// dozen milliseconds until the spin limit. Runs without a graphics device.
#[test]
fn hung_call_does_not_keep_an_implicit_turn_finishing() {
    use glassbox_core::model::{RunKind, SPIN_LIMIT_MS};
    use serde_json::json;

    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let hung = glassbox_core::now_ms().saturating_sub(SPIN_LIMIT_MS + 60_000);
    let query = || ("Read", json!({"file_path": "db/schema.sql"}));
    send_call(&h, "hung-call", "hung", query(), hung, None);
    send_call(
        &h,
        "hung-call",
        "late",
        query(),
        hung + 9 * 60_000,
        Some((100, None)),
    );
    wait_ingest(&mut h);
    settle_idle(&mut h, "a hung call keeps asking for frames");
    let g = h.state().test_glance();
    assert_eq!((g.view.kind, g.settling), (RunKind::Done, false), "{g:?}");
}

/// Enter on the "Clear session…" menu item opens the "Clear the session?" dialog without also
/// confirming it (egui leaves the Enter that activated the item unconsumed); the next Enter
/// clears. Runs without a graphics device.
#[test]
fn enter_on_the_clear_item_only_opens_the_dialog() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    let before = h.state().test_event_count();
    // Too big to keep a copy of: the clear asks first.
    h.state_mut().test_set_undo_limit(0);
    h.get_by_label("More").click();
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label_contains("Clear session").focus();
    h.step();
    h.key_press(egui::Key::Enter);
    for _ in 0..3 {
        h.step();
    }
    assert!(
        h.state().test_clear_dialog_open(),
        "Enter opened the dialog"
    );
    assert_eq!(h.state().test_event_count(), before, "and cleared nothing");
    h.key_press(egui::Key::Enter);
    for _ in 0..3 {
        h.step();
    }
    assert!(!h.state().test_clear_dialog_open());
    assert_eq!(h.state().test_event_count(), 0, "the next Enter clears");
}

/// A second clear while the first can be undone adds to it, and the one Undo left brings back
/// both. The undo of a clear lives as long as its toast offers Undo: resting the pointer on the
/// toast pauses both. Runs without a graphics device.
#[test]
fn undo_lasts_as_long_as_its_toast() {
    use crate::actions::UiAction;
    use serde_json::json;

    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    let before = h.state().test_event_count();
    let ctx = h.ctx.clone();

    // Clear, an event arrives, clear again: one toast, and its Undo brings back everything.
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    send_hook(
        &h,
        "late",
        "UserPromptSubmit",
        json!({"prompt": "One more thing"}),
        glassbox_core::now_ms(),
    );
    wait_ingest(&mut h);
    let late = h.state().test_event_count();
    assert!(late > 0);
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    // Toasts slide in on the wall clock.
    std::thread::sleep(crate::motion::BASE + Duration::from_millis(60));
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(
        h.query_all_by_label("Undo").count(),
        1,
        "the older toast went"
    );
    h.get_by_label("Undo").click();
    for _ in 0..3 {
        h.step();
    }
    let all = before + late;
    assert_eq!(h.state().test_event_count(), all, "both clears undone");

    // Resting on the toast holds its Undo past the toast's own timer.
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    std::thread::sleep(crate::motion::BASE + Duration::from_millis(60));
    for _ in 0..4 {
        h.step();
    }
    h.get_by_label("Undo").hover();
    for _ in 0..3 {
        h.step();
    }
    h.state_mut()
        .test_skip_time(crate::motion::NOTICE_TTL + Duration::from_secs(5));
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label("Undo").click();
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().test_event_count(), all, "undo restores it all");

    // A clear confirmed in the dialog (too big to keep beside the copy) is final: the older
    // toast's Undo goes with that copy rather than answering "nothing to undo".
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    h.state_mut().test_set_undo_limit(1);
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    assert!(h.state().test_clear_dialog_open());
    h.state_mut().test_apply(&ctx, UiAction::ConfirmClear);
    std::thread::sleep(crate::motion::FAST + Duration::from_millis(60));
    for _ in 0..4 {
        h.step();
    }
    assert!(h.query_by_label("Undo").is_none(), "no Undo left to offer");

    // A toast paused while the window shows no toasts (resting on it, then HUD mode) keeps the
    // copy for at most a minute: then both go.
    h.state_mut().test_set_undo_limit(usize::MAX);
    send_hook(
        &h,
        "late",
        "UserPromptSubmit",
        json!({"prompt": "And another"}),
        glassbox_core::now_ms(),
    );
    wait_ingest(&mut h);
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    std::thread::sleep(crate::motion::BASE + Duration::from_millis(60));
    for _ in 0..4 {
        h.step();
    }
    h.get_by_label("Undo").hover();
    for _ in 0..3 {
        h.step();
    }
    enter_hud(&mut h);
    // Past the toast's own timer but inside the minute: the paused toast still holds the copy,
    // so it is the minute's cap (not the toast timing out) that drops it below.
    h.state_mut()
        .test_skip_time(crate::motion::NOTICE_TTL + Duration::from_secs(20));
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().test_has_undo(), "held while the toast is paused");
    h.state_mut().test_skip_time(Duration::from_secs(61));
    for _ in 0..3 {
        h.step();
    }
    assert!(!h.state().test_has_undo(), "dropped at the cap");
    h.state_mut().test_apply(&ctx, UiAction::UndoClear);
    assert_eq!(h.state().test_event_count(), 0, "the copy went");
}

/// A HUD entered before the work area of the window's monitor was known (at start-up) was left in
/// place for want of it; it docks again once the work area is known. One dropped later stays.
/// Runs without a graphics device.
#[test]
fn hud_docks_once_the_work_area_is_known() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    h.state_mut().test_set_hud(true);
    for _ in 0..4 {
        h.step();
    }
    h.state_mut().test_set_hud_free(true);
    let area = egui::Rect::from_min_size(egui::pos2(1920.0, 0.0), vec2(1920.0, 1040.0));
    h.state_mut().test_note_work_area(Some(area));
    assert!(!h.state().test_hud_free(), "docks on the known monitor");
    h.state_mut().test_set_hud_free(true);
    h.state_mut().test_note_work_area(Some(area));
    assert!(h.state().test_hud_free(), "a HUD dropped later stays");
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

/// What [`status_bar_and_toasts_render`] draws: a status bar fed with a busy session, and a full
/// toast stack over stand-in panels and a timeline.
struct StatusScene {
    bar: crate::status::StatusBar,
    toasts: crate::toasts::Toasts,
    /// The scene's simulated clock: toasts were posted at `t0`, and frame `n` draws at
    /// `t0 + 1 s + n × 50 ms`, independent of how fast the machine renders.
    t0: Instant,
    /// Frames drawn so far.
    frames: u32,
    now_ms: u64,
    ipc_error: Option<&'static str>,
    opacity: f32,
}

/// Draws [`StatusScene`] the way the app lays out its frame: header room, central area with a
/// timeline strip at the bottom, and the status bar.
fn draw_status_scene(ui: &mut egui::Ui, scene: &mut StatusScene) {
    use crate::theme;
    use egui::{Rect, pos2};
    let full = ui.max_rect();
    ui.painter()
        .rect_filled(full, 0.0, theme::with_opacity(theme::BG, scene.opacity));
    let status = Rect::from_min_max(pos2(full.min.x, full.max.y - theme::STATUS_H), full.max);
    let central = Rect::from_min_max(
        pos2(
            full.min.x + theme::GAP,
            full.min.y + theme::HEADER_H + theme::GAP,
        ),
        pos2(full.max.x - theme::GAP, status.min.y - theme::GAP),
    );
    // Stand-in panels full of text (a toast must cover them cleanly) and the timeline.
    let timeline = Rect::from_min_max(pos2(central.min.x, central.max.y - 48.0), central.max);
    let panels = Rect::from_min_max(
        central.min,
        pos2(central.max.x, timeline.min.y - theme::GAP),
    );
    for half in [
        Rect::from_min_max(panels.min, pos2(panels.center().x - 4.0, panels.max.y)),
        Rect::from_min_max(pos2(panels.center().x + 4.0, panels.min.y), panels.max),
    ] {
        theme::card(ui.painter(), half, scene.opacity);
        let mut y = half.min.y + 12.0;
        while y + 18.0 < half.max.y {
            ui.painter().with_clip_rect(half).text(
                pos2(half.min.x + 12.0, y),
                egui::Align2::LEFT_TOP,
                "$ cargo test --workspace  running 89 tests  test result: ok",
                theme::mono(),
                *theme::DIM,
            );
            y += 18.0;
        }
    }
    theme::card(ui.painter(), timeline, scene.opacity);
    ui.painter().text(
        timeline.center(),
        egui::Align2::CENTER_CENTER,
        "timeline",
        theme::caption(),
        *theme::FAINT,
    );
    let at = scene.t0 + Duration::from_secs(1) + Duration::from_millis(50) * scene.frames;
    scene.frames += 1;
    let mut clock = crate::motion::AnimClock::new(at, scene.now_ms);
    let cx = crate::status::StatusCx {
        ipc_error: scene.ipc_error,
        received: Some(1234),
        ev_per_s: 3,
        ram: Some(84 << 20),
        usage: None,
        preview_port: Some(7744),
        notice: None,
        opacity: scene.opacity,
        extra: true,
    };
    let _ = scene.bar.ui(ui, status, &cx);
    let mut actions = Vec::new();
    let mut fx = crate::motion::FrameCtx {
        now_ms: scene.now_ms,
        time_s: 0.0,
        clock: &mut clock,
        reduce_motion: false,
        last_event_at: None,
        density: crate::settings::Density::default(),
        opacity: scene.opacity,
        selected: None,
        actions: &mut actions,
    };
    let _ = scene.toasts.ui(ui, central, &mut fx);
}

/// The status bar's vitals (session time and prompts, files, failures, the activity sparkline)
/// fit every bar width, dropping the lowest-priority items first; toasts stack top-right with
/// their buttons, a ×N badge and a "+N more" chip, clear of the timeline and the status bar.
#[test]
fn status_bar_and_toasts_render() {
    use glassbox_core::event::{Event, EventKind, Level, Origin, SessionKey};
    let _gpu = gpu_lock();
    require_gpu!();
    // A session 42 minutes old with a minute of varied activity behind it.
    let now_ms = glassbox_core::now_ms();
    let start = now_ms - 42 * 60_000;
    let mut model = crate::status::tests::busy_model(start);
    let mut bar = crate::status::StatusBar::default();
    let t0 = Instant::now();
    let mut clock = crate::motion::AnimClock::new(t0, now_ms);
    for s in 0..60u64 {
        let at = now_ms - (59 - s) * 1000;
        for _ in 0..(s * 7 % 13) * (s % 3) {
            model.push(Event::new(
                at,
                Origin::ClaudeCode,
                SessionKey::new("s"),
                EventKind::AssistantText {
                    message_id: None,
                    text: "working".into(),
                    final_: true,
                },
            ));
        }
        bar.observe(&model, None, 60, at, &mut clock);
    }
    assert!(
        clock.pending().is_some(),
        "the sparkline ticks while it has events"
    );
    let mut toasts = crate::toasts::Toasts::default();
    let posted = t0;
    for i in 0..2 {
        toasts.push_at(
            posted,
            format!("cannot save settings ({i}): access denied"),
            Level::Warning,
            None,
        );
    }
    toasts.push_at(
        posted,
        "preview server failed to start: address in use".into(),
        Level::Error,
        Some(crate::toasts::NoticeAction::RetryPreview),
    );
    for _ in 0..3 {
        toasts.push_at(
            posted,
            "hotkey Ctrl+Alt+H is taken by another app".into(),
            Level::Warning,
            Some(crate::toasts::NoticeAction::ChangeShortcut),
        );
    }
    toasts.push_at(
        posted,
        "This is a very wide screen: zoom in to make text easier to read?".into(),
        Level::Info,
        Some(crate::toasts::NoticeAction::SetZoom(1.25)),
    );
    toasts.push_at(posted, "settings saved".into(), Level::Info, None);
    let scene = StatusScene {
        bar,
        toasts,
        t0,
        frames: 0,
        now_ms,
        ipc_error: None,
        opacity: 1.0,
    };
    let mut h = Harness::builder()
        .with_size(vec2(1600.0, 360.0))
        .with_step_dt(1.0 / 30.0)
        .with_context_setup(crate::theme::apply)
        .wgpu()
        .build_ui_state(draw_status_scene, scene);
    for _ in 0..4 {
        h.step();
    }
    let shapes = [
        ("status_toasts_wide_short_1600x360", 1600.0, 360.0, 1.0),
        ("status_toasts_desktop_1440x900", 1440.0, 900.0, 1.0),
        ("status_toasts_small_800x500", 800.0, 500.0, 1.0),
        ("status_toasts_narrow_560x700", 560.0, 700.0, 1.0),
        ("status_toasts_side_strip_360x900", 360.0, 900.0, 1.0),
        ("status_toasts_tiny_320x240", 320.0, 240.0, 1.0),
        ("status_toasts_4k_3840x2160_x2", 3840.0, 2160.0, 2.0),
    ];
    for (name, w, ht, ppp) in shapes {
        h.set_pixels_per_point(ppp);
        h.step();
        h.set_size(vec2(w, ht) / ppp);
        for _ in 0..3 {
            h.step();
        }
        save(&mut h, name);
        // Toasts keep the panels' title row and the timeline (the bottom 56 px of the central
        // area) clear.
        let central_top = crate::theme::HEADER_H + crate::theme::GAP;
        let central_bottom = ht / ppp - crate::theme::STATUS_H - crate::theme::GAP;
        for r in crate::toasts::drawn_rects(&h.ctx) {
            assert!(
                r.min.y >= central_top + crate::theme::TITLE_H && r.max.y <= central_bottom - 56.0,
                "{name}: toast at {r:?}"
            );
        }
        if w >= 800.0 {
            assert!(
                h.query_by_label_contains(" more").is_some(),
                "{name}: overflow chip"
            );
        }
        if w >= 800.0 && ht >= 500.0 {
            assert!(
                h.query_by_label("Make larger").is_some() && h.query_by_label("Retry").is_some(),
                "{name}: three toasts and their actions"
            );
        }
    }
    // Not connected, in see-through HUD style.
    h.state_mut().ipc_error = Some("pipe busy");
    h.state_mut().opacity = 0.75;
    h.set_pixels_per_point(1.0);
    h.step();
    h.set_size(vec2(900.0, 600.0));
    for _ in 0..3 {
        h.step();
    }
    save(&mut h, "status_toasts_hud_not_connected_900x600");
    assert!(h.query_by_label("Not connected: Diagnostics").is_some());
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
    enter_hud(&mut h);
    hover_expand(&mut h);
    save(&mut h, "feed_hud_expanded");
    h.event(egui::Event::PointerGone);
    h.state_mut().test_set_hud(false);
    h.step();
    resize(&mut h, &SHAPES[4]);

    // Dismissing the banner hides it for good (the loop's warning toast has its own Dismiss).
    h.get_by_label("Dismiss loop alert").click();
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

/// The shape named `name` from [`SHAPES`].
fn shape(name: &str) -> &'static Shape {
    SHAPES
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no shape {name}"))
}

/// The "Claude state" label is on screen once, and says `words`.
fn assert_state_label(h: &Harness<'static, GlassBoxApp>, name: &str, words: &str) {
    let node = h.get_by_label_contains("Claude state");
    let label = node.accesskit_node().label().unwrap_or_default();
    assert!(label.contains(words), "{name}: state label {label}");
    let r = node.rect();
    assert!(
        h.ctx.content_rect().expand(0.5).contains_rect(r) && r.width() >= 14.0,
        "{name}: state at {r:?}"
    );
}

/// The window's size in points.
fn window_size(h: &Harness<'static, GlassBoxApp>) -> egui::Vec2 {
    h.ctx.content_rect().size()
}

/// Glance tiers: the agents demo, mid-permission, shows its state at every window shape (micro,
/// ticker, strip, full; the label is checked everywhere but the 120×80 micro). Then the HUD: it
/// docks as a 460×64 capsule while Claude asks, shrinks to 380×64 when done, expands to 380×260
/// after the pointer rests on it and collapses after it leaves; its grip starts an OS drag;
/// leaving HUD mode gives the window back. Window commands are checked through the test hook
/// (there is no real window); the harness follows the requested inner size like a window would.
#[test]
fn glance_tiers_and_hud_render() {
    use crate::hud::{self, Tier};
    use egui::{ViewportCommand, WindowLevel, pos2};
    use glassbox_core::model::RunKind;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    let mut steps = demo_steps(Scenario::Agents);
    let ask = steps
        .iter()
        .position(|s| s.envelope.payload["hook_event_name"] == "PermissionRequest")
        .expect("the agents scenario asks for permission");
    let rest = steps.split_off(ask + 1);
    play_steps(&mut h, steps, 2);
    std::thread::sleep(crate::motion::PULSE_TOTAL + Duration::from_millis(100));
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.state().test_glance().view.kind, RunKind::NeedsYou);
    for (name, tier) in [
        ("micro_180x120", Tier::Micro),
        ("ticker_900x90", Tier::Ticker),
        ("side_strip_360x900", Tier::Strip),
        ("tiny_320x240", Tier::Full),
        ("desktop_1440x900", Tier::Full),
        ("4k_hidpi_3840x2160_x2", Tier::Full),
        ("minimal_120x80", Tier::Micro),
    ] {
        resize(&mut h, shape(name));
        save(&mut h, &format!("tiers_needs_you_{name}"));
        assert_eq!(h.state().test_tier(), Some(tier), "{name}");
        if name != "minimal_120x80" {
            assert_state_label(&h, name, "needs you");
        }
    }

    // HUD mode while Claude asks: the wide capsule, docked top-right, clickable.
    resize(&mut h, shape("desktop_1440x900"));
    h.state_mut().test_set_monitor(vec2(1920.0, 1080.0));
    h.state_mut().test_set_hud(true);
    for _ in 0..8 {
        h.step();
    }
    let cmds = h.state().test_viewport_commands().to_vec();
    let needs = vec2(hud::CAPSULE_NEEDS_W, hud::CAPSULE_SIZE.y);
    for want in [
        ViewportCommand::Decorations(false),
        ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop),
        ViewportCommand::InnerSize(needs),
        ViewportCommand::OuterPosition(pos2(1920.0 - 16.0 - needs.x, 16.0)),
    ] {
        assert!(cmds.contains(&want), "{want:?} in {cmds:?}");
    }
    assert!(
        !cmds.contains(&ViewportCommand::MousePassthrough(true)),
        "click-through is off by default"
    );
    assert_eq!(window_size(&h), needs);
    assert_eq!(h.state().test_tier(), Some(Tier::HudCapsule));
    assert_eq!(h.state().test_hud_alpha(), 255, "needs you: fully opaque");
    save(&mut h, "hud_mode_capsule_needs_you_460x64");
    assert_state_label(&h, "hud capsule (needs you)", "needs you");

    // Done: back to the 380-wide capsule.
    h.state_mut().test_clear_commands();
    play_steps(&mut h, rest, 2);
    assert_eq!(h.state().test_glance().view.kind, RunKind::Done);
    let cmds = h.state().test_viewport_commands().to_vec();
    assert!(
        cmds.contains(&ViewportCommand::InnerSize(hud::CAPSULE_SIZE))
            && cmds.contains(&ViewportCommand::OuterPosition(pos2(
                1920.0 - 16.0 - 380.0,
                16.0
            ))),
        "{cmds:?}"
    );
    assert_eq!(window_size(&h), hud::CAPSULE_SIZE);
    save(&mut h, "hud_mode_capsule_380x64");
    assert_state_label(&h, "hud_capsule_380x64", "done");
    assert!(h.query_by_label("Move HUD").is_some(), "the drag grip");

    // Hover: after 400 ms the capsule expands into the card.
    h.state_mut().test_clear_commands();
    h.hover_at(pos2(200.0, 32.0));
    h.step();
    assert!(!h.state().test_hud_expanded(), "not at once");
    h.state_mut().test_skip_time(Duration::from_millis(450));
    for _ in 0..8 {
        h.step();
    }
    assert!(h.state().test_hud_expanded());
    assert!(
        h.state()
            .test_viewport_commands()
            .contains(&ViewportCommand::InnerSize(hud::EXPANDED_SIZE))
    );
    assert_eq!(window_size(&h), hud::EXPANDED_SIZE);
    assert_eq!(h.state().test_tier(), Some(Tier::HudExpanded));
    assert_eq!(h.state().test_hud_alpha(), 255, "hovered: fully opaque");
    save(&mut h, "hud_mode_expanded_380x260");
    assert_state_label(&h, "hud_expanded_380x260", "done");

    // The pointer leaves: the card collapses 1.2 s later, not before.
    h.event(egui::Event::PointerGone);
    h.step();
    assert!(h.state().test_hud_expanded(), "the card waits");
    h.state_mut().test_skip_time(Duration::from_millis(1300));
    for _ in 0..8 {
        h.step();
    }
    assert!(!h.state().test_hud_expanded());
    assert_eq!(window_size(&h), hud::CAPSULE_SIZE);
    // A finished turn fades to the resting opacity after 10 s.
    h.state_mut().test_skip_time(Duration::from_secs(13));
    h.step();
    assert_eq!(
        h.state().test_hud_alpha(),
        crate::window_alpha::quantize(Settings::default().hud_opacity)
    );
    save(&mut h, "hud_mode_capsule_resting_380x64");

    // The grip starts an OS drag.
    h.state_mut().test_clear_commands();
    let grip = h.get_by_label("Move HUD").rect().center();
    h.hover_at(grip);
    h.step();
    h.event(egui::Event::PointerButton {
        pos: grip,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.step();
    h.hover_at(grip + vec2(0.0, 12.0));
    h.step();
    h.event(egui::Event::PointerButton {
        pos: grip + vec2(0.0, 12.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.event(egui::Event::PointerGone);
    for _ in 0..3 {
        h.step();
    }
    assert!(
        h.state()
            .test_viewport_commands()
            .contains(&ViewportCommand::StartDrag),
        "{:?}",
        h.state().test_viewport_commands()
    );

    // Leaving HUD mode gives the window its decorations and size back.
    h.state_mut().test_clear_commands();
    h.state_mut().test_set_hud(false);
    for _ in 0..8 {
        h.step();
    }
    let cmds = h.state().test_viewport_commands().to_vec();
    assert!(
        cmds.contains(&ViewportCommand::Decorations(true)),
        "{cmds:?}"
    );
    assert!(
        cmds.contains(&ViewportCommand::InnerSize(crate::app::DEFAULT_INNER_SIZE)),
        "{cmds:?}"
    );
    assert_eq!(h.state().test_tier(), Some(Tier::Full));
    save(&mut h, "hud_left_1280x760");
}

/// Enters HUD mode as the hotkey would, docked on a 1920×1080 monitor, and lets the window take
/// the capsule's size.
fn enter_hud(h: &mut Harness<'static, GlassBoxApp>) {
    h.state_mut().test_set_monitor(vec2(1920.0, 1080.0));
    h.state_mut().test_set_hud(true);
    for _ in 0..8 {
        h.step();
    }
    assert!(h.state().test_tier().is_some_and(crate::hud::Tier::is_hud));
}

/// Rests the pointer on the HUD capsule until it expands into the card.
fn hover_expand(h: &mut Harness<'static, GlassBoxApp>) {
    h.hover_at(egui::pos2(200.0, 32.0));
    h.step();
    h.state_mut()
        .test_skip_time(crate::hud::EXPAND_AFTER + Duration::from_millis(50));
    for _ in 0..8 {
        h.step();
    }
    assert!(h.state().test_hud_expanded(), "the card expanded");
}

/// The HUD entries of [`SHAPES`], rendered through HUD mode (the capsule) and a hover (the
/// card), then the capsule at two display scales. Leaves HUD mode at the end.
fn render_hud_shapes(h: &mut Harness<'static, GlassBoxApp>) {
    use crate::hud::{self, Tier};
    resize(h, shape("desktop_1440x900"));
    enter_hud(h);
    let kind = h.state().test_glance().shown_kind();
    assert_eq!(window_size(h), hud::hud_size(kind, false));
    assert_eq!(h.state().test_tier(), Some(Tier::HudCapsule));
    save(h, "hud_capsule_380x64");
    assert_state_label(h, "hud_capsule_380x64", "");
    hover_expand(h);
    assert_eq!(window_size(h), hud::hud_size(kind, true));
    assert_eq!(h.state().test_tier(), Some(Tier::HudExpanded));
    save(h, "hud_expanded_380x260");
    assert_state_label(h, "hud_expanded_380x260", "");
    h.event(egui::Event::PointerGone);
    h.state_mut().test_set_hud(false);
    h.step();
    // A HiDPI capsule: the window takes the capsule's size in points at the new scale.
    for (ppp, name) in [(1.25, "hud_capsule_x1_25"), (2.0, "hud_capsule_x2")] {
        h.set_pixels_per_point(ppp);
        h.step();
        enter_hud(h);
        assert_eq!(window_size(h), hud::hud_size(kind, false), "{name}");
        save(h, name);
        h.state_mut().test_set_hud(false);
        h.step();
    }
    h.set_pixels_per_point(1.0);
    h.step();
}

/// The last `InnerSize` and `OuterPosition` the app sent: the window's rect as the OS would
/// place it.
fn sent_window_rect(h: &Harness<'static, GlassBoxApp>) -> Option<egui::Rect> {
    use egui::ViewportCommand;
    let cmds = h.state().test_viewport_commands();
    let size = cmds.iter().rev().find_map(|c| match c {
        ViewportCommand::InnerSize(s) => Some(*s),
        _ => None,
    })?;
    let pos = cmds.iter().rev().find_map(|c| match c {
        ViewportCommand::OuterPosition(p) => Some(*p),
        _ => None,
    })?;
    Some(egui::Rect::from_min_size(pos, size))
}

/// While Claude needs the user the capsule is 460 wide; the card it expands into keeps that
/// width, so a pointer resting on the capsule's left (the grip) is still inside the card at the
/// top-right corner, and the card does not collapse from under it.
#[test]
fn hud_expand_keeps_the_pointer_inside() {
    use crate::hud;
    use glassbox_core::model::RunKind;

    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let mut steps = demo_steps(Scenario::Agents);
    let ask = steps
        .iter()
        .position(|s| s.envelope.payload["hook_event_name"] == "PermissionRequest")
        .expect("the agents scenario asks for permission");
    steps.truncate(ask + 1);
    play_steps(&mut h, steps, 1);
    assert_eq!(h.state().test_glance().view.kind, RunKind::NeedsYou);
    enter_hud(&mut h);
    let capsule = sent_window_rect(&h).expect("the capsule was placed");
    assert_eq!(capsule.size(), hud::hud_size(RunKind::NeedsYou, false));
    let local = egui::pos2(20.0, 32.0);
    let pointer = capsule.min + local.to_vec2();
    h.hover_at(local);
    h.step();
    h.state_mut()
        .test_skip_time(hud::EXPAND_AFTER + Duration::from_millis(50));
    for _ in 0..8 {
        h.step();
    }
    assert!(h.state().test_hud_expanded());
    let card = sent_window_rect(&h).expect("the card was placed");
    assert_eq!(
        card.size(),
        vec2(hud::CAPSULE_NEEDS_W, hud::EXPANDED_SIZE.y)
    );
    assert!(card.contains(pointer), "{pointer:?} in {card:?}");
    assert_eq!(window_size(&h), card.size());
    // The pointer stays: the card stays.
    h.state_mut().test_skip_time(hud::COLLAPSE_AFTER * 2);
    for _ in 0..4 {
        h.step();
    }
    assert!(
        h.state().test_hud_expanded(),
        "no collapse under the pointer"
    );
}

/// The grip drag on a second monitor (to the right of the first): the HUD docks on that
/// monitor, a release snaps it to the nearest of its corners (saved), and a drag whose release
/// never reaches the app (the OS move loop swallowed it) ends once the window stops moving.
#[test]
fn hud_drag_snaps_to_the_nearest_corner_of_its_monitor() {
    use crate::hud::{self, CAPSULE_SIZE};
    use crate::settings::Corner;
    use egui::{Rect, ViewportCommand, pos2};

    let data = tempfile::tempdir().expect("tempdir");
    let settings = Settings {
        hud_expanded_on_hover: false,
        ..Settings::default()
    };
    let mut h = build_harness(1440.0, 900.0, 1.0, data.path(), settings, false);
    let second = Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 1040.0));
    h.state_mut().test_set_monitor_area(second);
    h.state_mut().test_set_hud(true);
    for _ in 0..4 {
        h.step();
    }
    let cmds = h.state().test_viewport_commands().to_vec();
    assert!(
        cmds.contains(&ViewportCommand::OuterPosition(pos2(
            1920.0 + 1920.0 - 16.0 - CAPSULE_SIZE.x,
            16.0
        ))),
        "docked top-right on the second monitor: {cmds:?}"
    );

    // Drag by the grip and let go near the second monitor's bottom-left.
    let grip = h.get_by_label("Move HUD").rect().center();
    let drag = |h: &mut Harness<'static, GlassBoxApp>| {
        h.hover_at(grip);
        h.step();
        h.event(egui::Event::PointerButton {
            pos: grip,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.hover_at(grip + vec2(0.0, 12.0));
        h.step();
        assert!(h.state().test_hud_dragging(), "the grip started a drag");
        assert!(
            h.state()
                .test_viewport_commands()
                .contains(&ViewportCommand::StartDrag)
        );
    };
    h.state_mut().test_clear_commands();
    drag(&mut h);
    let dropped = Rect::from_min_size(pos2(2000.0, 900.0), CAPSULE_SIZE);
    h.state_mut().test_set_outer(Some(dropped));
    h.step();
    assert!(h.state().test_hud_dragging(), "still held");
    h.event(egui::Event::PointerButton {
        pos: grip + vec2(0.0, 12.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    for _ in 0..3 {
        h.step();
    }
    assert!(!h.state().test_hud_dragging(), "let go");
    assert_eq!(h.state().test_hud_corner(), Corner::BottomLeft);
    let want = hud::hud_position(Corner::BottomLeft, second, CAPSULE_SIZE);
    assert_eq!(want, pos2(1920.0 + 16.0, 1040.0 - 16.0 - CAPSULE_SIZE.y));
    assert!(
        h.state()
            .test_viewport_commands()
            .contains(&ViewportCommand::OuterPosition(want)),
        "snapped: {:?}",
        h.state().test_viewport_commands()
    );

    // A drag whose release is swallowed: it ends once the window holds still.
    h.state_mut().test_set_outer(Some(Rect::from_min_size(
        hud::hud_position(Corner::BottomLeft, second, CAPSULE_SIZE),
        CAPSULE_SIZE,
    )));
    h.step();
    h.state_mut().test_clear_commands();
    drag(&mut h);
    h.state_mut()
        .test_set_outer(Some(Rect::from_min_size(pos2(3400.0, 40.0), CAPSULE_SIZE)));
    h.step();
    assert!(h.state().test_hud_dragging(), "moving");
    h.state_mut().test_skip_time(Duration::from_millis(400));
    for _ in 0..3 {
        h.step();
    }
    assert!(!h.state().test_hud_dragging(), "settled without a release");
    assert_eq!(h.state().test_hud_corner(), Corner::TopRight);
    assert!(
        h.state()
            .test_viewport_commands()
            .contains(&ViewportCommand::OuterPosition(hud::hud_position(
                Corner::TopRight,
                second,
                CAPSULE_SIZE
            )))
    );
}

/// Docked at a bottom corner the card grows upwards with its capsule row at the bottom, where
/// the pointer is; a dialog opened in HUD mode (Ctrl+Alt+R) gets room; a warning raised in HUD
/// mode marks the capsule until the card has shown it; an opaque window fills edge to edge.
#[test]
fn hud_bottom_corner_dialogs_and_alerts() {
    use crate::hud::{self, CAPSULE_SIZE, EXPANDED_SIZE};
    use crate::settings::Corner;
    use egui::{Rect, ViewportCommand, pos2};
    use glassbox_core::event::Level;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let settings = Settings {
        hud_corner: Corner::BottomRight,
        ..Settings::default()
    };
    let mut h = make_harness_with(1440.0, 900.0, 1.0, data.path(), settings);
    play_demo(&mut h, Scenario::Code, 2);
    enter_hud(&mut h);
    let monitor = Rect::from_min_size(pos2(0.0, 0.0), vec2(1920.0, 1080.0));
    let capsule = sent_window_rect(&h).expect("placed");
    assert_eq!(
        capsule.min,
        hud::hud_position(Corner::BottomRight, monitor, CAPSULE_SIZE)
    );
    save(&mut h, "hud_bottom_right_capsule");

    // A warning raised in HUD mode: a dot on the glyph, the text in the card, read once seen.
    h.state_mut()
        .test_notice_with("cannot save settings: disk full", Level::Warning, None);
    h.step();
    assert!(
        h.state()
            .test_tier_alert()
            .is_some_and(|t| t.contains("disk full"))
    );
    save(&mut h, "hud_capsule_with_alert");
    hover_expand(&mut h);
    let card = sent_window_rect(&h).expect("placed");
    assert_eq!(
        card.min,
        hud::hud_position(Corner::BottomRight, monitor, EXPANDED_SIZE)
    );
    assert!(
        card.min.y < capsule.min.y && (card.max.y - capsule.max.y).abs() < 0.5,
        "grows upwards: {capsule:?} → {card:?}"
    );
    let grip = h.get_by_label("Move HUD").rect();
    assert!(
        grip.min.y >= window_size(&h).y - CAPSULE_SIZE.y - 0.5,
        "the capsule row stays at the bottom: {grip:?}"
    );
    assert!(h.query_by_label("Open full window").is_some());
    save(&mut h, "hud_bottom_right_expanded_with_alert");
    h.event(egui::Event::PointerGone);
    h.step();
    h.state_mut()
        .test_skip_time(hud::COLLAPSE_AFTER + Duration::from_millis(100));
    for _ in 0..4 {
        h.step();
    }
    assert!(!h.state().test_hud_expanded());
    assert_eq!(h.state().test_tier_alert(), None, "read");

    // The clear shortcut in HUD mode: the window grows for the dialog, whose buttons are on screen.
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(
        &ctx,
        crate::actions::UiAction::Hotkey(crate::hotkeys::HotkeyAction::Reset),
    );
    for _ in 0..6 {
        h.step();
    }
    assert_eq!(window_size(&h), hud::DIALOG_SIZE);
    let screen = h.ctx.content_rect();
    for button in ["Clear", "Cancel"] {
        let r = h.get_by_label(button).rect();
        assert!(screen.contains_rect(r), "{button} at {r:?} in {screen:?}");
    }
    save(&mut h, "hud_clear_dialog");
    h.get_by_label("Cancel").click();
    for _ in 0..6 {
        h.step();
    }
    assert_eq!(window_size(&h), CAPSULE_SIZE, "back to the capsule");

    // "Open full window" leaves HUD mode.
    hover_expand(&mut h);
    h.state_mut().test_clear_commands();
    h.get_by_label("Open full window").click();
    for _ in 0..4 {
        h.step();
    }
    assert!(
        h.state()
            .test_viewport_commands()
            .contains(&ViewportCommand::Decorations(true))
    );
    assert_eq!(h.state().test_tier(), Some(hud::Tier::Full));
}

/// On an opaque surface (the OpenGL fallback) the HUD window is the card's colour edge to edge
/// with square corners, not a rounded capsule inside a dark box.
#[test]
fn hud_on_an_opaque_surface() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let settings_path = data.path().join("settings.json");
    let mut h = Harness::builder()
        .with_size(vec2(1440.0, 900.0))
        .with_pixels_per_point(1.0)
        .with_step_dt(1.0 / 30.0)
        .with_max_steps(2000)
        .wgpu()
        .build_eframe(move |cc| {
            GlassBoxApp::new(
                cc,
                StartOptions {
                    settings: Settings::default(),
                    settings_path,
                    hud: false,
                    pinned: false,
                    quality: QualitySetting::Medium,
                    ipc: Err("headless".into()),
                    transparent_surface: false,
                    headless: true,
                    watch_path: None,
                },
            )
        });
    play_demo(&mut h, Scenario::Code, 2);
    enter_hud(&mut h);
    assert_holds_gpu();
    let img = h.render().expect("render");
    // The corner pixel is the card's colour, opaque.
    let px = img.get_pixel(3, 3).0;
    assert_eq!(px[3], 255, "opaque corner: {px:?}");
    let panel = crate::theme::PANEL;
    assert!(
        px[..3]
            .iter()
            .zip([panel.r(), panel.g(), panel.b()])
            .all(|(a, b)| a.abs_diff(b) <= 3),
        "corner {px:?} is the card's colour"
    );
    save(&mut h, "hud_opaque_capsule");
    hover_expand(&mut h);
    save(&mut h, "hud_opaque_expanded");
}

/// A wide, short micro window (a short but not ticker-wide one) lays its glyph, timer and word
/// out in a row instead of dropping all but the glyph.
#[test]
fn micro_lays_out_in_a_row_when_wide() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    play_demo(&mut h, Scenario::Code, 2);
    h.set_size(vec2(380.0, 64.0));
    for _ in 0..6 {
        h.step();
    }
    assert_eq!(h.state().test_tier(), Some(crate::hud::Tier::Micro));
    assert_state_label(&h, "micro_row_380x64", "");
    save(&mut h, "micro_row_380x64");
}

/// One Claude Code `api_request` usage report (OTLP/HTTP JSON), as the usage receiver forwards it.
fn usage_report(
    session: &str,
    ts_ms: u64,
    cost_usd: f64,
    model: &str,
) -> glassbox_core::protocol::Envelope {
    use glassbox_core::protocol::{Envelope, Source};
    let attr = |k: &str, v: serde_json::Value| serde_json::json!({"key": k, "value": v});
    let body = serde_json::json!({"resourceLogs": [{"scopeLogs": [{"logRecords": [{
        "timeUnixNano": (u128::from(ts_ms) * 1_000_000).to_string(),
        "body": {"stringValue": "claude_code.api_request"},
        "attributes": [
            attr("event.name", serde_json::json!({"stringValue": "api_request"})),
            attr("session.id", serde_json::json!({"stringValue": session})),
            attr("model", serde_json::json!({"stringValue": model})),
            attr("input_tokens", serde_json::json!({"intValue": "1200"})),
            attr("output_tokens", serde_json::json!({"intValue": "340"})),
            attr("cache_read_tokens", serde_json::json!({"intValue": "5400"})),
            attr("cost_usd", serde_json::json!({"doubleValue": cost_usd})),
        ],
    }]}]}]});
    Envelope::new(Source::Otel, body)
}

/// With usage telemetry the header shows the cost meter (`~$`, a sparkline, the burn rate from
/// 900pt) at every window shape and in HUD mode; a click opens the breakdown, and the settings'
/// usage section shows the setup tabs with their copy buttons.
#[test]
fn cost_meter_renders() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1920.0, 1080.0, 1.0, data.path());
    play_demo(&mut h, Scenario::Code, 1);
    // Spend over the last 19 minutes, the newest a few seconds ago (the live dot).
    let now = glassbox_core::now_ms();
    for (i, minutes_ago) in [19u64, 17, 16, 12, 9, 8, 6, 5, 3, 2, 1, 0]
        .iter()
        .enumerate()
    {
        #[allow(clippy::cast_precision_loss)]
        let cost = 0.04 + 0.03 * (i % 4) as f64;
        let model = if i % 3 == 0 {
            "claude-haiku-4-5"
        } else {
            "claude-opus-4-5"
        };
        let ts = now.saturating_sub(minutes_ago * 60_000 + 5_000);
        h.state()
            .test_send(usage_report("demo-snapshot", ts, cost, model));
    }
    // Reports for the demo's turn (after its prompt).
    for cost in [0.12, 0.05] {
        h.state().test_send(usage_report(
            "demo-snapshot",
            glassbox_core::now_ms(),
            cost,
            "claude-opus-4-5",
        ));
    }
    wait_ingest(&mut h);
    for _ in 0..12 {
        h.step();
    }
    let fullhd = SHAPES
        .iter()
        .find(|s| s.name == "fullhd_1920x1080")
        .expect("full HD shape");
    resize(&mut h, fullhd);
    save(&mut h, "cost_meter_fullhd_1920x1080");
    assert!(
        h.query_by_label_contains("Cost ~$").is_some(),
        "the meter shows the cost"
    );
    assert!(
        h.query_by_label_contains("-minute trend \u{b7} $")
            .is_some(),
        "from 900pt the meter shows the sparkline and the hourly rate"
    );
    assert!(
        h.query_by_label_contains("Cost tracking is off").is_none(),
        "no `$ –` chip with data"
    );
    for name in [
        "desktop_1440x900",
        "4k_hidpi_3840x2160_x2",
        "small_800x500",
        "tall_narrow_480x1000",
        "side_strip_360x900",
        "tiny_320x240",
        "minimal_120x80",
    ] {
        let s = SHAPES.iter().find(|s| s.name == name).expect("known shape");
        resize(&mut h, s);
        save(&mut h, &format!("cost_meter_{name}"));
        let trend = h.query_by_label_contains("-minute trend").is_some();
        let rate = h
            .query_by_label_contains("-minute trend \u{b7} $")
            .is_some();
        match name {
            "small_800x500" => assert!(trend && !rate, "{name}: sparkline, no rate"),
            "tall_narrow_480x1000" | "side_strip_360x900" | "tiny_320x240" => {
                assert!(!trend, "{name}: the value alone");
                assert!(
                    h.query_all_by_role(egui::Role::ComboBox).count() > 0
                        || h.query_by_label("Add a chat").is_some(),
                    "{name}: a way to pick the chat stays (the strip, else the picker)"
                );
            }
            _ => {}
        }
    }
    h.state_mut().test_set_hud(true);
    for name in ["desktop_1440x900", "4k_hidpi_3840x2160_x2"] {
        let s = SHAPES.iter().find(|s| s.name == name).expect("known shape");
        resize(&mut h, s);
        save(&mut h, &format!("cost_meter_hud_{name}"));
    }
    h.state_mut().test_set_hud(false);

    // The breakdown.
    resize(&mut h, fullhd);
    h.get_by_label_contains("Cost ~$").click();
    for _ in 0..6 {
        h.step();
    }
    save(&mut h, "cost_breakdown_fullhd_1920x1080");
    assert!(
        egui::Popup::is_any_open(&h.ctx),
        "a click opens the breakdown"
    );
    h.key_press(egui::Key::Escape);
    for _ in 0..4 {
        h.step();
    }

    // The settings' usage section: a tab per shell, each with a copy button.
    let tall = SHAPES
        .iter()
        .find(|s| s.name == "tall_narrow_480x1000")
        .expect("tall shape");
    resize(&mut h, tall);
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(
        &ctx,
        crate::actions::UiAction::OpenSettingsAt(crate::settings_ui::SettingsSection::Usage),
    );
    for _ in 0..10 {
        h.step();
    }
    save(&mut h, "cost_settings_usage_480x1000");
    for tab in ["PowerShell", "cmd", "bash", "settings.json"] {
        assert!(
            h.query_by_role_and_label(egui::Role::Tab, tab).is_some(),
            "the {tab} tab"
        );
    }
    h.get_by_role_and_label(egui::Role::Tab, "settings.json")
        .click();
    for _ in 0..4 {
        h.step();
    }
    h.get_by_label(&format!("{}  Copy", crate::theme::icon::COPY))
        .click();
    for _ in 0..4 {
        h.step();
    }
    save(&mut h, "cost_settings_usage_copied_480x1000");
    assert!(
        h.query_by_label_contains("Copied").is_some(),
        "the copy button confirms"
    );
}

/// Without the usage receiver the header says nothing about cost. With it on and nothing received
/// yet, the meter is a faint `$ –` chip that opens the usage setup; a compact header leaves it
/// out.
#[test]
fn cost_meter_off_without_telemetry() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    play_demo(&mut h, Scenario::Code, 1);
    save(&mut h, "cost_off_desktop_1440x900");
    assert!(
        h.query_by_label_contains("Cost ~$").is_none(),
        "no cost without telemetry"
    );
    assert!(
        h.query_by_label_contains("Waiting for usage").is_none(),
        "and no chip while the receiver is off"
    );
    h.state_mut().test_usage_listening(true);
    let compact = Shape {
        name: "cost_off_compact_340x600",
        w: 340.0,
        h: 600.0,
        ppp: 1.0,
    };
    resize(&mut h, &compact);
    save(&mut h, compact.name);
    assert!(
        h.query_by_label_contains("Waiting for usage").is_none(),
        "a compact header has no `$ –` chip"
    );
    let desktop = SHAPES
        .iter()
        .find(|s| s.name == "desktop_1440x900")
        .expect("desktop shape");
    resize(&mut h, desktop);
    h.get_by_label_contains("Waiting for usage").click();
    for _ in 0..10 {
        h.step();
    }
    save(&mut h, "cost_off_opens_usage_settings_1440x900");
    assert!(
        h.query_by_role_and_label(egui::Role::Tab, "PowerShell")
            .is_some(),
        "the chip opens the usage setup"
    );
}

/// Usage reported more than 20 minutes ago still shows its total, but the meter's sparkline is
/// empty, so it asks for no frames: once the live window has passed, the app is idle.
/// Runs without a graphics device.
#[test]
fn cost_meter_without_recent_spend_requests_no_frames() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let long_ago = glassbox_core::now_ms().saturating_sub(25 * 60_000);
    for (i, cost) in [0.3, 0.2].into_iter().enumerate() {
        h.state().test_send(usage_report(
            "old-spend",
            long_ago + i as u64 * 1_000,
            cost,
            "claude-opus-4-5",
        ));
    }
    wait_ingest(&mut h);
    h.step();
    assert!(
        h.query_by_label_contains("Cost ~$0.50").is_some(),
        "the meter shows the total"
    );
    settle_idle(&mut h, "old spend keeps asking for frames");
    for _ in 0..3 {
        h.step();
        assert_eq!(h.state().test_pending_frame(), None);
    }
}

/// Turn cards: a four-minute demo turn gets its receipt ("Done in 4:10 · 3 files … · tests 3/3
/// pass") with Claude's Markdown reply right under it, then an older turn folds once a newer one
/// is under way. Rendered at several shapes and in HUD mode; the receipt's copy button and the
/// header's fold toggle work.
#[test]
fn turn_cards_receipt_and_markdown_render() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    // The demo, stretched to a turn of about four minutes that ended a minute ago.
    let mut steps = demo_steps(Scenario::Code);
    // The demo's reply has a bold "Landing page" list item.
    let reply = steps
        .iter()
        .find_map(|s| {
            s.envelope
                .payload
                .get("delta")
                .and_then(serde_json::Value::as_str)
                .filter(|d| d.contains("**Landing page**"))
        })
        .expect("the demo's final reply");
    let bold = crate::md::parse(reply).iter().any(|b| {
        matches!(b, crate::md::Block::ListItem { text, .. }
            if crate::md::spans(text).iter().any(|s| s.text == "Landing page" && s.style.bold))
    });
    assert!(bold, "bold Landing page in {reply:?}");
    let total: u64 = steps.iter().map(|s| s.delay_ms).sum::<u64>().max(1);
    let span = 250_000u64;
    let t0 = glassbox_core::now_ms().saturating_sub(span + 60_000);
    let mut at = 0u64;
    for s in &mut steps {
        at += s.delay_ms;
        s.envelope.ts_ms = t0 + at * span / total;
        s.delay_ms = 0;
    }
    play_steps(&mut h, steps, 1);
    save(&mut h, "turn_cards_desktop_1440x900");
    assert!(
        h.query_by_label_contains("You: Build a landing page")
            .is_some(),
        "the prompt heads its card"
    );
    assert!(
        h.query_by_label("Copy turn summary").is_some(),
        "a long turn has a receipt"
    );
    assert!(
        h.query_by_label_contains("tests 3/3 pass").is_some(),
        "the receipt reads the test run"
    );
    // The reply renders as Markdown: the label is the text, without its `**` markers.
    let labels: Vec<String> = h
        .query_all_by_label_contains("Landing page")
        .filter_map(|n| {
            let node = n.accesskit_node();
            node.label().or_else(|| node.value())
        })
        .collect();
    assert!(
        labels
            .iter()
            .any(|l| l.contains("Landing page: index.html") && !l.contains("**")),
        "{labels:?}"
    );
    h.get_by_label("Copy turn summary").click();
    h.step();
    let copied: Vec<&str> = h
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        copied
            .iter()
            .any(|t| t.starts_with("**Prompt:** Build a landing page") && t.contains("**Files**")),
        "{copied:?}"
    );
    h.step();
    for s in SHAPES.iter().filter(|s| {
        [
            "side_strip_360x900",
            "tiny_320x240",
            "4k_hidpi_3840x2160_x2",
            "minimal_120x80",
        ]
        .contains(&s.name)
    }) {
        resize(&mut h, s);
        if let Some(tab) = h.query_by_role_and_label(egui::Role::Tab, "Activity") {
            tab.click();
            for _ in 0..4 {
                h.step();
            }
        }
        save(&mut h, &format!("turn_cards_{}", s.name));
    }
    resize(&mut h, &SHAPES[4]);
    // A new prompt: the finished card folds to its header and footer once the new turn is
    // under way (its prompt was 15 s ago).
    send_hook(
        &h,
        "demo-snapshot",
        "UserPromptSubmit",
        serde_json::json!({"prompt": "Now add a **pricing** section"}),
        glassbox_core::now_ms().saturating_sub(15_000),
    );
    wait_ingest(&mut h);
    for _ in 0..20 {
        h.step();
    }
    save(&mut h, "turn_cards_folded_desktop_1440x900");
    assert!(
        h.query_by_label("Copy turn summary").is_none(),
        "the folded card hides its receipt"
    );
    // Clicking the folded header unfolds it.
    h.get_by_label_contains("You: Build a landing page").click();
    for _ in 0..20 {
        h.step();
    }
    assert!(h.query_by_label("Copy turn summary").is_some(), "unfolded");
    h.state_mut().test_set_hud(true);
    resize(&mut h, &SHAPES[4]);
    save(&mut h, "turn_cards_hud_desktop_1440x900");
}

/// A long live turn: the feed follows its newest rows, so the running call and the failure just
/// before it are in view (at the desktop and side-strip shapes), until the user scrolls away.
#[test]
fn live_turn_keeps_its_newest_rows_in_view() {
    use serde_json::json;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    let session = "live-edge";
    let t0 = glassbox_core::now_ms().saturating_sub(120_000);
    send_hook(
        &h,
        session,
        "UserPromptSubmit",
        json!({"prompt": "Refactor the parser"}),
        t0,
    );
    for i in 0..400u64 {
        let call = match i % 3 {
            0 => (
                "Read",
                json!({"file_path": format!("C:\\work\\parser\\src\\m{i}.rs")}),
            ),
            1 => ("Grep", json!({"pattern": format!("fn parse_{i}")})),
            _ => ("Bash", json!({"command": format!("cargo check -p m{i}")})),
        };
        send_call(
            &h,
            session,
            &format!("c{i}"),
            call,
            t0 + 10 + i * 100,
            Some((50, None)),
        );
    }
    send_call(
        &h,
        session,
        "bad",
        ("Bash", json!({"command": "cargo build"})),
        t0 + 50_000,
        Some((900, Some("error[E0425]: cannot find value `y`"))),
    );
    send_call(
        &h,
        session,
        "never",
        ("Bash", json!({"command": "sleep 99999"})),
        t0 + 52_000,
        None,
    );
    wait_ingest(&mut h);
    for _ in 0..30 {
        h.step();
    }
    let in_view = |h: &Harness<'static, GlassBoxApp>, label: &str| {
        h.query_by_label_contains(label)
            .is_some_and(|n| h.ctx.content_rect().contains_rect(n.rect()))
    };
    save(&mut h, "live_edge_desktop_1440x900");
    assert!(
        in_view(&h, "Bash sleep 99999"),
        "the running call is in view"
    );
    assert!(
        in_view(&h, "Bash cargo build"),
        "so is the failure before it"
    );
    for s in SHAPES.iter().filter(|s| s.name == "side_strip_360x900") {
        resize(&mut h, s);
        if let Some(tab) = h.query_by_role_and_label(egui::Role::Tab, "Activity") {
            tab.click();
        }
        for _ in 0..10 {
            h.step();
        }
        save(&mut h, &format!("live_edge_{}", s.name));
        assert!(in_view(&h, "Bash sleep 99999"), "{}", s.name);
    }
    resize(&mut h, &SHAPES[4]);
    for _ in 0..10 {
        h.step();
    }
    // Scrolled up to older rows, the view stays put while new calls arrive.
    let row = h.get_by_label_contains("Bash sleep 99999").rect();
    h.hover_at(row.center());
    for _ in 0..6 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 400.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    for _ in 0..20 {
        h.step();
    }
    assert!(!in_view(&h, "Bash sleep 99999"), "scrolled away");
    send_call(
        &h,
        session,
        "later",
        ("Bash", json!({"command": "cargo fmt"})),
        t0 + 53_000,
        Some((100, None)),
    );
    wait_ingest(&mut h);
    for _ in 0..20 {
        h.step();
    }
    assert!(!in_view(&h, "Bash cargo fmt"), "the view did not jump back");
    save(&mut h, "live_edge_scrolled_desktop_1440x900");
}

/// Sends demo steps without the settling frames of [`play_steps`], so animations are caught
/// mid-flight.
fn feed_steps(h: &mut Harness<'static, GlassBoxApp>, steps: Vec<Step>) {
    for step in steps {
        h.state().test_send(step.envelope);
        if step.delay_ms > 200 {
            wait_ingest(h);
        }
    }
    wait_ingest(h);
}

/// True for the end of a `tool` call on a file whose path ends with `file`.
fn is_post_tool(step: &Step, tool: &str, file: &str) -> bool {
    let p = &step.envelope.payload;
    p["hook_event_name"] == "PostToolUse"
        && p["tool_name"] == tool
        && p["tool_input"]["file_path"]
            .as_str()
            .is_some_and(|f| f.ends_with(file))
}

/// Live code: a write caught mid-typing (fading tail, cursor, afterglow band) and just after,
/// an edit's ghost rows and changed words during its afterglow, then the Diff toggle pinning the
/// ghosts at several window shapes and in HUD mode. Afterwards the panel stops asking for
/// frames.
#[test]
fn live_code_renders() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    let mut steps = demo_steps(Scenario::Code);
    let write = steps
        .iter()
        .position(|s| is_post_tool(s, "Write", "app.js"))
        .expect("the code demo writes app.js");
    let mut rest = steps.split_off(write + 1);
    let edit = rest
        .iter()
        .position(|s| is_post_tool(s, "Edit", "index.html"))
        .expect("the code demo edits index.html");
    let after_edit = rest.split_off(edit + 1);

    feed_steps(&mut h, steps);
    h.step();
    assert!(
        h.state().test_pending_frame().is_some(),
        "app.js is still typing out"
    );
    save(&mut h, "code_typing_mid");
    for _ in 0..24 {
        h.step();
    }
    save(&mut h, "code_typed_afterglow");

    feed_steps(&mut h, rest);
    for _ in 0..6 {
        h.step();
    }
    save(&mut h, "code_edit_ghosts_live");
    assert!(
        h.query_by_label_contains("Removed line").is_some(),
        "the edit's removed line shows as a ghost row"
    );
    // The glow fades and the live ghosts go.
    for _ in 0..150 {
        h.step();
    }
    save(&mut h, "code_edit_settled");
    assert!(
        h.query_by_label_contains("Removed line").is_none(),
        "live ghost rows went with the glow"
    );

    h.get_by_label("Keep the removed lines in view").click();
    for _ in 0..3 {
        h.step();
    }
    save(&mut h, "code_diff_desktop_1440x900");
    assert!(
        h.query_by_label_contains("Removed line").is_some(),
        "Diff pins the ghost rows"
    );
    for name in [
        "side_strip_360x900",
        "tiny_320x240",
        "4k_hidpi_3840x2160_x2",
    ] {
        let s = SHAPES.iter().find(|s| s.name == name).expect("shape");
        resize(&mut h, s);
        if let Some(tab) = h.query_by_role_and_label(egui::Role::Tab, "Code") {
            tab.click();
            for _ in 0..3 {
                h.step();
            }
        }
        save(&mut h, &format!("code_diff_{name}"));
    }
    h.state_mut().test_set_hud(true);
    resize(&mut h, &SHAPES[4]);
    save(&mut h, "code_diff_hud_desktop_1440x900");

    // The rest of the demo still renders in Diff mode.
    play_steps(&mut h, after_edit, 1);
    h.state_mut().test_set_hud(false);
    resize(&mut h, &SHAPES[4]);
    save(&mut h, "code_diff_after_demo");

    // Then nothing asks for frames: once the live window has passed, the app, the code panel's
    // pinned ghost rows included, is idle.
    settle_idle(&mut h, "still wants frames after the demo");
}

/// The timeline tells a scripted session's story: tool starts coloured by family, a diamond per
/// prompt, a notch for the failed build (none for a grep's exit 1), a lane for the running call
/// and a zig-zag for the idle pause. Renders at the desktop, wide-short, side-strip, tiny and 4K
/// shapes and in HUD mode; hovering reads out the track, and clicking a prompt's diamond replays
/// from it, paused.
#[test]
fn timeline_tells_the_story() {
    use serde_json::json;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    let now = glassbox_core::now_ms();
    let t0 = now.saturating_sub(400_000);
    let s = "story";
    send_hook(
        &h,
        s,
        "UserPromptSubmit",
        json!({"prompt": "Add a parser for the config format and make the tests pass"}),
        t0,
    );
    let tool = |i: u64, k: u64| -> (&'static str, serde_json::Value) {
        let file = format!("C:\\work\\parser\\src\\mod_{}.rs", i % 7);
        match k % 7 {
            0 | 1 => ("Read", json!({"file_path": file})),
            2 => ("Grep", json!({"pattern": "fn parse", "path": "src"})),
            3 | 4 => (
                "Edit",
                json!({"file_path": file, "old_string": "a", "new_string": "b"}),
            ),
            5 => (
                "Bash",
                json!({"command": format!("cargo check -p parser{i}")}),
            ),
            _ => (
                "Write",
                json!({"file_path": file, "content": "fn a() {}\n"}),
            ),
        }
    };
    for i in 0..40u64 {
        send_call(
            &h,
            s,
            &format!("toolu_story_a{i}"),
            tool(i, i),
            t0 + 1_000 + i * 1_200,
            Some((300, None)),
        );
    }
    send_call(
        &h,
        s,
        "toolu_story_build",
        ("Bash", json!({"command": "cargo build"})),
        t0 + 52_000,
        Some((
            3_000,
            Some("Exit code 101\nerror[E0425]: cannot find value `cfg` in this scope"),
        )),
    );
    send_call(
        &h,
        s,
        "toolu_story_grep",
        ("Bash", json!({"command": "grep -rn TODO src"})),
        t0 + 56_000,
        Some((200, Some("Exit code 1"))),
    );
    send_hook(
        &h,
        s,
        "Stop",
        json!({"stop_hook_active": false, "last_assistant_message": "The build fails; see above."}),
        t0 + 60_000,
    );
    // A four-minute pause, then a second prompt with subagents, MCP calls and edits.
    let t1 = now.saturating_sub(100_000);
    send_hook(
        &h,
        s,
        "UserPromptSubmit",
        json!({"prompt": "Fix the build, then wire the parser into the CLI"}),
        t1,
    );
    for i in 0..30u64 {
        let call = match i % 6 {
            0 => (
                "Task",
                json!({"description": "Survey the CLI", "prompt": "Look around", "subagent_type": "Explore"}),
            ),
            1 => ("mcp__blender__execute_code", json!({"code": "print(1)"})),
            _ => tool(i, i + 3),
        };
        send_call(
            &h,
            s,
            &format!("toolu_story_b{i}"),
            call,
            t1 + 1_000 + i * 2_500,
            Some((400, None)),
        );
    }
    // Still running.
    send_call(
        &h,
        s,
        "toolu_story_run",
        ("Bash", json!({"command": "cargo test --workspace"})),
        now.saturating_sub(12_000),
        None,
    );
    wait_ingest(&mut h);
    for _ in 0..10 {
        h.step();
    }
    save(&mut h, "timeline_desktop_1440x900");
    for prompt in ["Add a parser", "Fix the build"] {
        assert!(
            h.query_by_label_contains(&format!("Replay from prompt: {prompt}"))
                .is_some(),
            "a chapter diamond for {prompt:?}"
        );
    }

    // Hovering the track shows the ghost cursor and its readout.
    let track = h.get_by_label("Timeline").rect();
    h.hover_at(egui::pos2(track.min.x + 420.0, track.center().y));
    // Tooltips wait for the pointer to rest.
    for _ in 0..30 {
        h.step();
    }
    save(&mut h, "timeline_hover_desktop_1440x900");

    for name in [
        "wide_short_1600x360",
        "side_strip_360x900",
        "tiny_320x240",
        "4k_hidpi_3840x2160_x2",
    ] {
        let shape = SHAPES.iter().find(|sh| sh.name == name).expect("shape");
        resize(&mut h, shape);
        save(&mut h, &format!("timeline_{name}"));
        // Narrow timelines drop the chapters; wide ones keep them.
        let chapters = h.query_all_by_label_contains("Replay from prompt:").count();
        if name.starts_with("side_strip") {
            assert_eq!(chapters, 0, "{name}: no chapters under 420 px");
        } else if name.starts_with("wide_short") {
            assert_eq!(chapters, 2, "{name}");
        }
    }
    h.state_mut().test_set_hud(true);
    resize(&mut h, &SHAPES[4]);
    save(&mut h, "timeline_hud_desktop_1440x900");
    h.state_mut().test_set_hud(false);
    resize(&mut h, &SHAPES[4]);

    // Clicking the second prompt's diamond replays from it, paused.
    let live = |h: &Harness<'static, GlassBoxApp>| {
        h.get_by_label("Live").accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    };
    assert!(live(&h));
    h.get_by_label_contains("Replay from prompt: Fix the build")
        .click();
    for _ in 0..6 {
        h.step();
    }
    assert!(!live(&h), "replaying");
    assert!(
        h.query_by_label("Replay from the playhead").is_some(),
        "paused"
    );
    save(&mut h, "timeline_replay_desktop_1440x900");

    // The HUD has no timeline to show the replay or leave it: it shows (and stays) live.
    enter_hud(&mut h);
    h.state_mut().test_set_hud(false);
    resize(&mut h, &SHAPES[4]);
    assert!(live(&h), "the HUD left the replay");
}

/// A three-minute build and a test run still going after two and a half quiet minutes keep their
/// time on the track (no idle break inside them), the running lane reaches the live edge, and the
/// track holds still when a chapter click switches the right label to the replay offset.
#[test]
fn timeline_long_running_call() {
    use serde_json::json;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    let now = glassbox_core::now_ms();
    let t0 = now.saturating_sub(420_000);
    let s = "long-run";
    send_hook(
        &h,
        s,
        "UserPromptSubmit",
        json!({"prompt": "Build the workspace and run the tests"}),
        t0,
    );
    for i in 0..12u64 {
        let call = if i % 3 == 0 {
            (
                "Edit",
                json!({"file_path": "C:\\work\\parser\\src\\lib.rs", "old_string": "a", "new_string": "b"}),
            )
        } else {
            (
                "Read",
                json!({"file_path": format!("C:\\work\\parser\\src\\m{i}.rs")}),
            )
        };
        send_call(
            &h,
            s,
            &format!("toolu_long_a{i}"),
            call,
            t0 + 1_000 + i * 1_500,
            Some((300, None)),
        );
    }
    // A three-minute build with nothing else happening, then a 40 s pause.
    send_call(
        &h,
        s,
        "toolu_long_build",
        ("Bash", json!({"command": "cargo build --release"})),
        t0 + 20_000,
        Some((180_000, None)),
    );
    let t1 = t0 + 240_000;
    send_hook(
        &h,
        s,
        "UserPromptSubmit",
        json!({"prompt": "Now run the whole test suite"}),
        t1,
    );
    // Still running, two and a half minutes in.
    send_call(
        &h,
        s,
        "toolu_long_test",
        ("Bash", json!({"command": "cargo test --workspace"})),
        now.saturating_sub(150_000),
        None,
    );
    wait_ingest(&mut h);
    for _ in 0..10 {
        h.step();
    }
    save(&mut h, "timeline_long_running_desktop_1440x900");
    let track = h.get_by_label("Timeline").rect();
    assert!(track.width() > 600.0, "{track:?}");

    // Hover over the running lane: the readout names the running call.
    h.hover_at(egui::pos2(track.max.x - 80.0, track.center().y));
    for _ in 0..30 {
        h.step();
    }
    save(&mut h, "timeline_long_running_hover_desktop_1440x900");

    // Clicking a chapter replays without rescaling the track under the pointer.
    h.get_by_label_contains("Replay from prompt: Now run")
        .click();
    for _ in 0..6 {
        h.step();
    }
    assert_eq!(
        h.get_by_label("Timeline").rect(),
        track,
        "the track holds still"
    );
    save(&mut h, "timeline_long_running_replay_desktop_1440x900");

    for name in ["side_strip_360x900", "4k_hidpi_3840x2160_x2"] {
        let shape = SHAPES.iter().find(|sh| sh.name == name).expect("shape");
        resize(&mut h, shape);
        save(&mut h, &format!("timeline_long_running_{name}"));
    }
}

/// The Alerts and HUD settings are editable: Do not disturb greys out the alert choices,
/// click-through explains how to leave the HUD, and picking a dock corner docks a HUD that was
/// dragged off its corner. The checks run without a GPU (the settings window is plain egui); it
/// renders where there is one.
#[test]
fn alert_and_hud_settings_are_editable() {
    let _gpu = gpu_lock();
    let gpu = gpu_available();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = build_harness(1000.0, 2000.0, 1.0, data.path(), Settings::default(), false);
    h.state_mut().test_open_settings();
    for _ in 0..6 {
        h.step();
    }
    save_if(gpu, &mut h, "settings_alerts_hud_1000x2000");
    let finishes = "When a long turn finishes";
    assert!(!h.get_by_label(finishes).accesskit_node().is_disabled());
    // Below the fold (the Appearance and Chats sections are above it).
    h.get_by_label("Do not disturb (no alerts at all)")
        .scroll_to_me();
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label("Do not disturb (no alerts at all)").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().test_settings().dnd, "the checkbox turns DND on");
    assert!(
        h.get_by_label(finishes).accesskit_node().is_disabled(),
        "alert choices are greyed out while DND is on"
    );

    h.get_by_label("Advanced").scroll_to_me();
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label("Advanced").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.query_by_label_contains("Leave the HUD with").is_none());
    // Below the fold of the settings window (the Chats section is above it).
    let click_through = "Click-through (clicks reach the windows below)";
    h.get_by_label(click_through).scroll_to_me();
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label(click_through).click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().test_settings().hud_click_through);
    // Headless renders register no system-wide shortcut, so click-through cannot be left and
    // the setting says it stays off.
    assert!(
        h.query_by_label_contains("stays clickable").is_some(),
        "click-through says it needs the HUD shortcut"
    );

    h.state_mut().test_set_hud_free(true);
    h.get_by_label("Dock corner").scroll_to_me();
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label("Dock corner").click();
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label("Bottom left").click();
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(
        h.state().test_settings().hud_corner,
        crate::settings::Corner::BottomLeft
    );
    assert!(!h.state().test_hud_free(), "picking a corner docks the HUD");
}

/// The inspector docks by window shape: a right-hand column on the desktop (the code panel stays
/// on screen), a bottom pane on a tall window and in place of the feed (with a way back) when
/// small. It shows an edit as a diff and a command as a terminal well; `Esc` closes it.
#[test]
fn inspector_docks_by_window_shape() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    play_demo(&mut h, Scenario::Code, 1);
    let edit = h
        .state()
        .test_tool_index("Edit")
        .expect("the demo edits a file");
    h.state_mut().test_open_tool_detail(edit);
    for _ in 0..8 {
        h.step();
    }
    save(&mut h, "inspector_desktop_1440x900");
    let show = h
        .get_by_label("Show this file in the code panel (O)")
        .rect();
    assert!(show.min.x > 1440.0 - 480.0, "docked on the right: {show:?}");
    let follow = h
        .query_by_role_and_label(
            egui::Role::CheckBox,
            "Follow the most recently changed file",
        )
        .map(|n| n.rect());
    assert!(
        follow.is_some_and(|r| r.max.x < 1440.0 - 360.0 && r.max.x < show.min.x),
        "the code panel is still on screen, left of the inspector: {follow:?}"
    );
    assert!(
        h.query_by_label("Back to activity").is_none(),
        "docked, not drilled in"
    );

    let bash = h
        .state()
        .test_tool_index("Bash")
        .expect("the demo runs a command");
    h.state_mut().test_open_tool_detail(bash);
    for _ in 0..6 {
        h.step();
    }
    save(&mut h, "inspector_bash_desktop_1440x900");
    let cmd = h.get_by_label("Copy command").rect();
    if let Some(out) = h.query_by_label("Copy output") {
        assert!(
            out.rect().min.y > cmd.max.y + 8.0,
            "output's copy sits on the exit row, below the command's"
        );
    }

    resize(&mut h, shape("vertical_1080x1920"));
    for _ in 0..6 {
        h.step();
    }
    save(&mut h, "inspector_tall_1080x1920");
    let copy = h.get_by_label("Copy command").rect();
    assert!(
        copy.min.y > 1920.0 * 0.45,
        "docked along the bottom: {copy:?}"
    );

    for name in [
        "side_strip_360x900",
        "tiny_320x240",
        "4k_hidpi_3840x2160_x2",
    ] {
        resize(&mut h, shape(name));
        for _ in 0..8 {
            h.step();
        }
        save(&mut h, &format!("inspector_{name}"));
        if name != "4k_hidpi_3840x2160_x2" {
            assert!(
                h.query_by_label("Back to activity").is_some(),
                "{name}: drilled in, with a way back"
            );
        }
    }
    // HUD mode has no inspector; nothing breaks while a call is selected.
    resize(&mut h, shape("desktop_1440x900"));
    enter_hud(&mut h);
    save(&mut h, "inspector_hud_capsule");
    hover_expand(&mut h);
    save(&mut h, "inspector_hud_expanded");
    h.event(egui::Event::PointerGone);
    h.state_mut().test_set_hud(false);
    resize(&mut h, shape("desktop_1440x900"));
    for _ in 0..6 {
        h.step();
    }
    // Esc closes the inspector.
    h.key_press(egui::Key::Escape);
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.state().test_selected(), None, "Esc cleared the selection");
}

/// Paused (a row is selected), the feed holds its view while a new turn lands above it: the row
/// at the top keeps its place on screen and a pill counts what arrived. The pill resumes.
#[test]
fn live_tail_holds_the_view_while_paused() {
    use serde_json::json;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    let session = "live-tail";
    let t0 = glassbox_core::now_ms().saturating_sub(300_000);
    send_hook(
        &h,
        session,
        "UserPromptSubmit",
        json!({"prompt": "Check every module"}),
        t0,
    );
    for i in 0..30u64 {
        send_call(
            &h,
            session,
            &format!("m{i}"),
            ("Bash", json!({"command": format!("cargo check -p m{i}")})),
            t0 + 10 + i * 100,
            Some((50, None)),
        );
    }
    send_hook(&h, session, "Stop", json!({}), t0 + 5_000);
    wait_ingest(&mut h);
    for _ in 0..30 {
        h.step();
    }
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::SelectTool("m4".into()));
    for _ in 0..12 {
        h.step();
    }
    let row =
        |h: &Harness<'static, GlassBoxApp>, label: &str| h.query_by_label(label).map(|n| n.rect());
    let before = row(&h, "Bash cargo check -p m2").expect("the row is drawn");
    assert!(h.ctx.content_rect().contains_rect(before), "in view");
    save(&mut h, "live_tail_before_desktop_1440x900");
    // A new turn lands above it: a prompt and 39 calls (its previous card would fold 10 s after
    // the new turn starts, but not while the feed is paused).
    let t1 = glassbox_core::now_ms().saturating_sub(5_000);
    send_hook(
        &h,
        session,
        "UserPromptSubmit",
        json!({"prompt": "Now the tests"}),
        t1,
    );
    for i in 0..39u64 {
        send_call(
            &h,
            session,
            &format!("n{i}"),
            ("Bash", json!({"command": format!("cargo test -p n{i}")})),
            t1 + 10 + i * 100,
            Some((50, None)),
        );
    }
    wait_ingest(&mut h);
    for _ in 0..12 {
        h.step();
    }
    save(&mut h, "live_tail_paused_desktop_1440x900");
    let after = row(&h, "Bash cargo check -p m2").expect("still drawn");
    assert!(
        (after.min.y - before.min.y).abs() < 0.5,
        "the row stayed put: {before:?} → {after:?}"
    );
    let pill = h.get_by_label_contains("40 new");
    assert!(
        pill.rect().center().x > 0.0,
        "the pill counts a prompt and 39 calls"
    );
    pill.click();
    for _ in 0..30 {
        h.step();
    }
    save(&mut h, "live_tail_resumed_desktop_1440x900");
    assert!(
        h.query_by_label_contains("new \u{b7} Resume").is_none(),
        "the pill is gone"
    );
    let newest = row(&h, "Bash cargo test -p n38").expect("the newest call is drawn");
    assert!(
        h.ctx.content_rect().contains_rect(newest),
        "back at the live edge: {newest:?}"
    );
    for name in ["side_strip_360x900", "tiny_320x240"] {
        resize(&mut h, shape(name));
        for _ in 0..6 {
            h.step();
        }
        save(&mut h, &format!("live_tail_{name}"));
    }
}

/// While the "Clear the session?" dialog is open, the feed's selection keys leave it alone: `j`
/// does not move the selection behind it and `Esc` closes the dialog (the selection stays).
/// Runs without a graphics device.
#[test]
fn selection_keys_leave_dialogs_alone() {
    use crate::actions::UiAction;
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    play_demo(&mut h, Scenario::Code, 1);
    let bash = h
        .state()
        .test_tool_index("Bash")
        .expect("the demo runs a command");
    h.state_mut().test_open_tool_detail(bash);
    for _ in 0..3 {
        h.step();
    }
    let selected = h.state().test_selected().map(str::to_owned);
    assert!(selected.is_some());
    let ctx = h.ctx.clone();
    h.state_mut().test_set_undo_limit(0);
    h.state_mut().test_apply(&ctx, UiAction::RequestClear);
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().test_clear_dialog_open());
    h.key_press(egui::Key::J);
    for _ in 0..2 {
        h.step();
    }
    assert_eq!(
        h.state().test_selected(),
        selected.as_deref(),
        "j does not move the selection behind the dialog"
    );
    h.key_press(egui::Key::Escape);
    for _ in 0..3 {
        h.step();
    }
    assert!(!h.state().test_clear_dialog_open(), "Esc closed the dialog");
    assert_eq!(
        h.state().test_selected(),
        selected.as_deref(),
        "and left the selection alone"
    );
    // With the dialog gone, Esc clears the selection again.
    h.key_press(egui::Key::Escape);
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().test_selected(), None);
}

/// Scrolled up inside a running turn, its newest calls land below the view: the Resume pill
/// points down and sits at the bottom of the feed, clear of the rows at the top.
#[test]
fn resume_pill_points_down_in_a_running_card() {
    use serde_json::json;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    let session = "pill-down";
    let t0 = glassbox_core::now_ms().saturating_sub(120_000);
    send_hook(
        &h,
        session,
        "UserPromptSubmit",
        json!({"prompt": "Check every crate"}),
        t0,
    );
    for i in 0..120u64 {
        send_call(
            &h,
            session,
            &format!("c{i}"),
            ("Bash", json!({"command": format!("cargo check -p c{i}")})),
            t0 + 10 + i * 100,
            Some((50, None)),
        );
    }
    wait_ingest(&mut h);
    for _ in 0..30 {
        h.step();
    }
    // Scroll up, away from the running card's newest rows.
    let row = h.get_by_label("Bash cargo check -p c119").rect();
    h.hover_at(row.center());
    for _ in 0..6 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 400.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.event(egui::Event::PointerGone);
    for _ in 0..20 {
        h.step();
    }
    send_call(
        &h,
        session,
        "later",
        ("Bash", json!({"command": "cargo fmt"})),
        t0 + 13_000,
        Some((100, None)),
    );
    wait_ingest(&mut h);
    for _ in 0..20 {
        h.step();
    }
    save(&mut h, "resume_pill_down_desktop_1440x900");
    let pill = h
        .get_by_label_contains("\u{2193} 1 new \u{b7} Resume")
        .rect();
    assert!(
        pill.min.y > 900.0 / 2.0,
        "at the bottom of the feed: {pill:?}"
    );
    h.get_by_label_contains("Resume").click();
    for _ in 0..30 {
        h.step();
    }
    let newest = h.get_by_label_contains("Bash cargo fmt").rect();
    assert!(
        h.ctx.content_rect().contains_rect(newest),
        "back at the live edge: {newest:?}"
    );
}

/// The selected command's Terminal block stays put while newer commands arrive (it is the one
/// the inspector shows); when the selection ends, the Terminal follows the newest again. Runs
/// without a graphics device.
#[test]
fn terminal_holds_the_selected_block() {
    use serde_json::json;

    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let session = "term-hold";
    let t0 = glassbox_core::now_ms().saturating_sub(60_000);
    send_hook(
        &h,
        session,
        "UserPromptSubmit",
        json!({"prompt": "Check"}),
        t0,
    );
    let batch = |h: &Harness<'static, GlassBoxApp>, prefix: &str, at: u64| {
        for i in 0..12u64 {
            send_call(
                h,
                session,
                &format!("{prefix}{i}"),
                (
                    "Bash",
                    json!({"command": format!("cargo check -p {prefix}{i}")}),
                ),
                at + i * 100,
                Some((50, None)),
            );
        }
    };
    batch(&h, "c", t0 + 10);
    wait_ingest(&mut h);
    for _ in 0..20 {
        h.step();
    }
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::SelectTool("c9".into()));
    for _ in 0..20 {
        h.step();
    }
    let top = h
        .get_by_role_and_label(egui::Role::Tab, "Terminal")
        .rect()
        .max
        .y;
    let block = |h: &Harness<'static, GlassBoxApp>, cmd: &str| {
        h.get_by_label(&format!("cargo check -p {cmd}, exit 0"))
            .rect()
    };
    let before = block(&h, "c9");
    assert!(
        before.min.y >= top,
        "the selected block is in view: {before:?}"
    );
    batch(&h, "d", t0 + 5_000);
    wait_ingest(&mut h);
    for _ in 0..20 {
        h.step();
    }
    let after = block(&h, "c9");
    assert!(
        (after.min.y - before.min.y).abs() < 1.0,
        "held while newer commands arrive: {before:?} → {after:?}"
    );
    h.key_press(egui::Key::Escape);
    for _ in 0..40 {
        h.step();
    }
    assert_eq!(h.state().test_selected(), None);
    let newest = block(&h, "d11");
    assert!(
        newest.min.y >= top && h.ctx.content_rect().contains_rect(newest),
        "following the newest again: {newest:?}"
    );
}

/// The button over a long output is only as large as the part in view: screen readers and
/// automation find what is at a point by these rectangles. Runs without a graphics device.
#[test]
fn a_long_outputs_button_stays_in_the_terminal() {
    use serde_json::json;

    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let t0 = glassbox_core::now_ms().saturating_sub(60_000);
    let out: String = (0..400).map(|i| format!("line {i}\n")).collect();
    let call = json!({"tool_use_id": "long", "tool_name": "Bash",
        "tool_input": {"command": "seq 400"}, "tool_response": {"stdout": out, "stderr": ""}});
    send_hook(&h, "long", "UserPromptSubmit", json!({"prompt": "Go"}), t0);
    send_hook(&h, "long", "PreToolUse", call.clone(), t0 + 10);
    send_hook(&h, "long", "PostToolUse", call, t0 + 60);
    wait_ingest(&mut h);
    for _ in 0..20 {
        h.step();
    }
    let top = h
        .get_by_role_and_label(egui::Role::Tab, "Terminal")
        .rect()
        .max
        .y;
    let button = h.get_by_label("Select command").rect();
    assert!(
        button.min.y >= top && h.ctx.content_rect().contains_rect(button),
        "{button:?} under {top}"
    );
}

/// Sends one `scene_apply` batch as the GlassBox MCP server would, stamped now.
fn send_scene(h: &Harness<'static, GlassBoxApp>, ops: serde_json::Value) {
    use glassbox_core::protocol::{Envelope, Source};
    let env = Envelope::new(
        Source::Demo,
        serde_json::json!({"tool": "scene_apply", "arguments": {"ops": ops}}),
    );
    h.state().test_send(env);
}

/// Shows the 3D scene panel (picks its tab where it shares a slot).
fn focus_scene(h: &mut Harness<'static, GlassBoxApp>) {
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(
        &ctx,
        crate::actions::UiAction::FocusPanel(glassbox_core::layout::PanelId::Viewport),
    );
    for _ in 0..3 {
        h.step();
    }
}

/// The scene stage mid-way through the demo city: a caption names the batch that just landed,
/// after the narration that introduced it, and fits every window shape. Five seconds after the
/// batch the caption is gone and the stage asks for no frames (neither the caption's fade nor the
/// viewport's build-out); a minute later the whole app is idle.
#[test]
fn scene_stage_captions_the_city_build() {
    use crate::motion::Class;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    let mut steps = demo_steps(Scenario::City);
    let third = steps
        .iter()
        .enumerate()
        .filter(|(_, s)| s.envelope.payload["tool"] == "scene_apply")
        .nth(2)
        .map(|(i, _)| i)
        .expect("the city has three batches");
    steps.truncate(third + 1);
    for step in steps {
        h.state().test_send(step.envelope);
        if step.delay_ms > 200 {
            wait_ingest(&mut h);
            h.step();
        }
    }
    wait_ingest(&mut h);
    focus_scene(&mut h);
    // Let the build-out settle; the caption holds for four seconds.
    h.state_mut().test_skip_time(Duration::from_millis(1500));
    for _ in 0..30 {
        h.step();
    }
    save(&mut h, "scene_caption_desktop_1440x900");
    let caption = "Adding the financial district \u{b7} Built +14 \u{b7} 35 objects";
    assert!(
        h.query_by_label(caption).is_some(),
        "the caption names the batch after its narration"
    );
    // Checked at once: the caption holds for four seconds of real time, which the resizes
    // below can use up on a slow machine.
    assert!(
        crate::scene_panel::test_stage_wakes(&h.ctx)
            .iter()
            .any(|(_, class)| *class == Class::Afterglow),
        "the caption on show wakes the stage when its fade is due"
    );
    // The caption's fit at each size is checked with the app's clock stopped: rendering these
    // sizes (4K among them) can take longer than the caption's four seconds on a slow machine.
    h.state_mut().test_freeze_time(true);
    for name in [
        "side_strip_360x900",
        "tiny_320x240",
        "small_800x500",
        "4k_hidpi_3840x2160_x2",
    ] {
        resize(&mut h, shape(name));
        focus_scene(&mut h);
        save(&mut h, &format!("scene_caption_{name}"));
        let r = h.get_by_label(caption).rect();
        assert!(
            h.ctx.content_rect().contains_rect(r),
            "{name}: caption at {r:?}"
        );
    }
    resize(&mut h, shape("minimal_120x80"));
    focus_scene(&mut h);
    assert!(
        h.query_by_label(caption).is_none(),
        "the smallest window shows no stage"
    );
    resize(&mut h, shape("desktop_1440x900"));
    focus_scene(&mut h);
    h.state_mut().test_freeze_time(false);

    // Five seconds after the batch: no caption, and the stage asks for no frames at all
    // (neither the caption's fade nor the viewport's build-out).
    h.state_mut().test_skip_time(Duration::from_secs(5));
    for _ in 0..4 {
        h.step();
    }
    assert!(h.query_by_label(caption).is_none(), "the caption expired");
    let wakes = crate::scene_panel::test_stage_wakes(&h.ctx);
    assert!(wakes.is_empty(), "the stage still wants frames: {wakes:?}");
    save(&mut h, "scene_caption_expired_desktop_1440x900");
    settle_idle(&mut h, "still wants frames after the build");

    // HUD tiers draw no 3D view and no stage.
    enter_hud(&mut h);
    save(&mut h, "scene_stage_hud_capsule");
    hover_expand(&mut h);
    save(&mut h, "scene_stage_hud_expanded");
}

/// Hostile scene content: a 900-instance array with a long non-Latin id, ops that are skipped (an
/// over-long id, unknown ids) and ops applied with a fallback (unknown colours). The stage shows a
/// persistent warning chip that tells the two apart and lists them in its tooltip until the next
/// batch, at every window shape. Hovering an object names it. Moving the camera offers Fit in the
/// panel bar; a double-click (which fits the view itself) or Fit hides it again.
#[test]
fn scene_stage_flags_skipped_ops() {
    use serde_json::json;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    h.ctx
        .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    let long_id = "建筑_🚀_".repeat(10);
    send_scene(
        &h,
        json!([
            {"op": "array", "id": long_id, "shape": {"kind": "box", "size": [1, 1, 1]},
             "count": [30, 1, 30], "spacing": [1.6, 0, 1.6], "origin": [-24, 0, -24],
             "heights": [1, 3, 2, 6, 4, 9, 2], "colors": ["#ff8f40", "not-a-colour", "#5caaff"]},
            {"op": "add", "id": "x".repeat(300), "shape": {"kind": "box", "size": [1, 1, 1]}},
            {"op": "update", "id": "ghost", "color": "red"},
            {"op": "remove", "ids": ["phantom"]},
            {"op": "select", "ids": ["nobody"]},
            {"op": "add", "id": "tower", "shape": {"kind": "box", "size": [3, 30, 3]},
             "position": [0, 0, 30], "color": "definitely-not-a-colour"}
        ]),
    );
    wait_ingest(&mut h);
    focus_scene(&mut h);
    // Let the build-out finish; the caption holds for four seconds.
    h.state_mut().test_skip_time(Duration::from_secs(3));
    for _ in 0..30 {
        h.step();
    }
    save(&mut h, "scene_skipped_desktop_1440x900");
    // Four ops were skipped; the array and the tower were built with a fallback colour.
    let chip = "4 skipped \u{b7} 2 adjusted";
    h.get_by_label(chip).hover();
    // Tooltips wait for the pointer to rest.
    for _ in 0..30 {
        h.step();
    }
    save(&mut h, "scene_skipped_tooltip_desktop_1440x900");
    assert!(
        h.query_by_label_contains("update: unknown id 'ghost'")
            .is_some(),
        "the tooltip lists the skipped ops"
    );
    assert!(
        h.query_by_label_contains("unknown colour 'definitely-not-a-colour'; kept previous colour")
            .is_some(),
        "colours are quoted as written"
    );
    h.event(egui::Event::PointerGone);
    h.step();

    // Hovering an object names it.
    let stage = h.get_by_label(chip).rect();
    let member = format!("{long_id}/");
    let named = (0..12u8).any(|i| {
        let p = stage.min + vec2(120.0 + 30.0 * f32::from(i), 140.0 + 22.0 * f32::from(i));
        h.event(egui::Event::PointerMoved(p));
        for _ in 0..20 {
            h.step();
        }
        h.query_all_by_label_contains(&member).next().is_some()
    });
    assert!(named, "hovering an array member shows its id");
    save(&mut h, "scene_hover_desktop_1440x900");
    h.event(egui::Event::PointerGone);
    h.step();

    // Orbit: Fit appears in the bar; Fit puts the camera back and goes away.
    let fit = "Fit the scene in view";
    assert!(
        h.query_by_label(fit).is_none(),
        "no Fit before the camera moved"
    );
    let from = stage.min + vec2(260.0, 200.0);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::default(),
    };
    let orbit = |h: &mut Harness<'static, GlassBoxApp>| {
        h.event(egui::Event::PointerMoved(from));
        h.step();
        h.event(button(from, true));
        h.step();
        for i in 1..=6u8 {
            h.event(egui::Event::PointerMoved(
                from + vec2(20.0, 6.0) * f32::from(i),
            ));
            h.step();
        }
        h.event(button(from + vec2(120.0, 36.0), false));
        h.step();
        h.event(egui::Event::PointerGone);
        h.step();
    };
    orbit(&mut h);
    assert!(
        h.query_by_label(fit).is_some(),
        "moving the camera offers Fit"
    );
    save(&mut h, "scene_fit_offered_desktop_1440x900");
    // A double-click fits the view itself: Fit has nothing left to do.
    h.event(egui::Event::PointerMoved(from));
    h.step();
    for _ in 0..2 {
        h.event(button(from, true));
        h.event(button(from, false));
    }
    for _ in 0..4 {
        h.step();
    }
    h.event(egui::Event::PointerGone);
    h.step();
    assert!(
        h.query_by_label(fit).is_none(),
        "a double-click fits the view and hides Fit"
    );
    orbit(&mut h);
    assert!(h.query_by_label(fit).is_some(), "Fit is offered again");
    h.get_by_label(fit).click();
    for _ in 0..40 {
        h.step();
    }
    assert!(
        h.query_by_label(fit).is_none(),
        "Fit hides itself once used"
    );

    for name in [
        "side_strip_360x900",
        "tiny_320x240",
        "small_800x500",
        "4k_hidpi_3840x2160_x2",
    ] {
        resize(&mut h, shape(name));
        focus_scene(&mut h);
        save(&mut h, &format!("scene_skipped_{name}"));
        let r = h.get_by_label(chip).rect();
        assert!(
            h.ctx.content_rect().contains_rect(r),
            "{name}: chip at {r:?}"
        );
    }
    resize(&mut h, shape("minimal_120x80"));
    focus_scene(&mut h);
    save(&mut h, "scene_skipped_minimal_120x80");
    assert!(
        h.query_by_label(chip).is_none(),
        "the smallest window shows no stage"
    );
    resize(&mut h, shape("desktop_1440x900"));
    focus_scene(&mut h);
    enter_hud(&mut h);
    save(&mut h, "scene_skipped_hud_capsule");
    h.state_mut().test_set_hud(false);
    for _ in 0..8 {
        h.step();
    }

    // The next clean batch clears the warning.
    send_scene(
        &h,
        json!([{"op": "update", "id": "tower", "color": "#3fcf8e"}]),
    );
    wait_ingest(&mut h);
    for _ in 0..4 {
        h.step();
    }
    assert!(
        h.query_by_label_contains("skipped").is_none(),
        "a clean batch clears the warning"
    );
    save(&mut h, "scene_skipped_cleared_desktop_1440x900");
}

/// A batch whose every op was skipped builds nothing: the empty stage keeps its illustration and
/// the warning chip says what went wrong, above the card rather than over it, at every shape.
#[test]
fn scene_stage_flags_a_batch_that_built_nothing() {
    use serde_json::json;

    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    send_scene(
        &h,
        json!([
            {"op": "update", "id": "ghost", "color": "red"},
            {"op": "remove", "ids": ["phantom"]},
            {"op": "add", "id": "  ", "shape": {"kind": "box", "size": [1, 1, 1]}}
        ]),
    );
    wait_ingest(&mut h);
    focus_scene(&mut h);
    let chip = "3 ops skipped";
    for name in [
        "desktop_1440x900",
        "side_strip_360x900",
        "small_800x500",
        "tiny_320x240",
    ] {
        resize(&mut h, shape(name));
        focus_scene(&mut h);
        save(&mut h, &format!("scene_all_skipped_{name}"));
        let r = h.get_by_label(chip).rect();
        assert!(
            h.ctx.content_rect().contains_rect(r),
            "{name}: chip at {r:?}"
        );
    }
    assert!(
        crate::scene_panel::test_stage_wakes(&h.ctx).is_empty(),
        "an empty stage asks for no frames"
    );
}

/// First run: the welcome card and its checklist take the empty window (IPC ticked) at every
/// shape that fits it, smaller windows show only the checklist text, "Play the demo" copies its
/// command and says so, and "I'll do it later" puts the panels back.
#[test]
fn onboarding_card_renders() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    for _ in 0..4 {
        h.step();
    }
    assert!(
        h.query_by_label_contains("GlassBox is listening: done")
            .is_some(),
        "IPC ticked"
    );
    assert!(h.query_by_label("Watch Claude work").is_some(), "the card");
    assert!(h.query_by_label("Play the demo").is_some());
    assert!(
        h.query_by_label_contains("Claude Code hooks installed")
            .is_some()
    );
    save(&mut h, "onboarding_desktop_1440x900");
    for name in [
        "side_strip_360x900",
        "4k_hidpi_3840x2160_x2",
        "small_800x500",
        "wide_short_1600x360",
        "tall_narrow_480x1000",
        "min_window_360x260",
        "minimal_120x80",
        "micro_180x120",
        "ticker_900x90",
        "tiny_320x240",
    ] {
        resize(&mut h, shape(name));
        save(&mut h, &format!("onboarding_{name}"));
        assert_onboarding_on_screen(&h, name);
    }
    // Tiny: only the checklist text.
    assert!(
        h.query_by_label("Play the demo").is_none(),
        "tiny shows only the checklist text"
    );
    assert!(h.query_by_label_contains("GlassBox is listening").is_some());

    resize(&mut h, shape("desktop_1440x900"));
    enter_hud(&mut h);
    save(&mut h, "onboarding_hud_capsule");
    hover_expand(&mut h);
    save(&mut h, "onboarding_hud_expanded");
    h.event(egui::Event::PointerGone);
    h.state_mut().test_set_hud(false);
    resize(&mut h, shape("desktop_1440x900"));

    h.get_by_label("Play the demo").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(
        h.query_by_label("Copied \u{b7} run it in a terminal")
            .is_some(),
        "the demo button says what it did"
    );
    save(&mut h, "onboarding_demo_copied");
    h.get_by_label("I'll do it later").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.query_by_label("Watch Claude work").is_none(), "dismissed");
    assert!(
        h.state().test_settings().seen_first_event,
        "the dismissal is saved, so the card stays away after a restart"
    );
    save(&mut h, "onboarding_dismissed");
}

/// The welcome card leaves as soon as the demo starts streaming.
#[test]
fn onboarding_card_leaves_when_the_demo_starts() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    h.step();
    assert!(h.query_by_label("Watch Claude work").is_some());
    // The first session's arrival starts the fade: the panels are laid out under the card.
    let mut steps = demo_steps(Scenario::Code).into_iter();
    let first = steps.next().expect("the demo has steps");
    h.state().test_send(first.envelope);
    wait_ingest(&mut h);
    assert!(
        h.query_by_label("Watch Claude work").is_some(),
        "the card fades out rather than vanishing"
    );
    save(&mut h, "onboarding_fading_over_panels");
    assert!(
        h.query_by_label_contains("Follow").is_some(),
        "the panels are already there under the fading card"
    );
    play_steps(&mut h, steps.collect(), 2);
    assert!(
        h.query_by_label("Watch Claude work").is_none(),
        "the card is gone once the demo starts"
    );
    save(&mut h, "onboarding_after_demo");
}

/// Every checklist row, the headline and the buttons onboarding drew lie inside the window.
fn assert_onboarding_on_screen<S>(h: &Harness<'_, S>, name: &str) {
    let screen = h.ctx.content_rect();
    for label in [
        "GlassBox is listening",
        "Claude Code hooks installed",
        "Watch Claude work",
        "Play the demo",
        "I'll do it later",
        "Copy glassbox install",
    ] {
        for node in h.query_all_by_label_contains(label) {
            assert!(
                screen.contains_rect(node.rect()),
                "{name}: {label} at {:?}",
                node.rect()
            );
        }
    }
}

/// Onboarding drawn on its own with chosen inputs, in the central area the way the app draws it.
struct OnboardingScene {
    inputs: crate::onboarding::OnboardingInputs,
    t0: Instant,
    clock: crate::motion::AnimClock,
    actions: Vec<crate::actions::UiAction>,
    shown: bool,
}

fn draw_onboarding_scene(ui: &mut egui::Ui, scene: &mut OnboardingScene) {
    use crate::theme;
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, theme::BG);
    let central = egui::Rect::from_min_max(
        full.min + vec2(theme::GAP, theme::HEADER_H + theme::GAP),
        full.max - vec2(theme::GAP, theme::STATUS_H + theme::GAP),
    );
    let time_s = ui.input(|i| i.time);
    scene
        .clock
        .begin_frame(scene.t0 + Duration::from_secs_f64(time_s), 0);
    let mut fx = crate::motion::FrameCtx {
        now_ms: 0,
        time_s,
        clock: &mut scene.clock,
        reduce_motion: false,
        last_event_at: None,
        density: crate::settings::Density::default(),
        opacity: 1.0,
        selected: None,
        actions: &mut scene.actions,
    };
    scene.shown = crate::onboarding::run(ui, central, &scene.inputs, &mut fx).shown;
}

fn onboarding_harness(
    inputs: crate::onboarding::OnboardingInputs,
    size: egui::Vec2,
    gpu: bool,
) -> Harness<'static, OnboardingScene> {
    let t0 = Instant::now();
    let scene = OnboardingScene {
        inputs,
        t0,
        clock: crate::motion::AnimClock::new(t0, 0),
        actions: Vec::new(),
        shown: false,
    };
    let builder = Harness::builder()
        .with_size(size)
        .with_step_dt(1.0 / 30.0)
        .with_context_setup(crate::theme::apply);
    let builder = if gpu { builder.wgpu() } else { builder };
    builder.build_ui_state(draw_onboarding_scene, scene)
}

/// The checklist's other states: a failed listening row shows the bind error and opens
/// Diagnostics, "Set up" opens the usage settings, the copy button copies the install command,
/// a static card asks for no frames, and the card stops taking clicks and keeps asking for frames
/// from the very pass the first event arrives until it has faded away.
#[test]
fn onboarding_checklist_states() {
    use crate::actions::UiAction;
    use crate::onboarding::OnboardingInputs;
    use crate::settings_ui::SettingsSection;

    let failed = OnboardingInputs {
        ipc_ok: false,
        ipc_error: Some("IPC bind failed: the pipe \\\\.\\pipe\\glassbox is in use".into()),
        ..OnboardingInputs::default()
    };
    let mut h = onboarding_harness(failed.clone(), vec2(1440.0, 900.0), false);
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().shown);
    assert_eq!(
        h.state().clock.pending(),
        None,
        "a static card asks for no frames"
    );
    assert!(
        h.query_by_label_contains("GlassBox is listening: failed \u{b7} IPC bind failed")
            .is_some(),
        "the failed row names the bind error"
    );
    assert_onboarding_on_screen(&h, "failed_1440x900");
    for (label, action) in [
        (
            "Open Diagnostics",
            UiAction::OpenSettingsAt(SettingsSection::Diagnostics),
        ),
        (
            "Copy glassbox install",
            UiAction::CopyText("glassbox install".into()),
        ),
        ("Play the demo", UiAction::CopyText("glassbox demo".into())),
    ] {
        h.get_by_label(label).click();
        h.step();
        assert_eq!(h.state().actions.last(), Some(&action), "{label}");
    }
    h.step();
    assert_eq!(
        h.state().clock.pending(),
        None,
        "clicks leave nothing animating"
    );

    // The first event: the fade starts on that very pass (still opaque, no longer clickable).
    h.state_mut().inputs.events_seen = true;
    h.step();
    assert!(h.state().shown);
    assert!(
        h.state().clock.pending().is_some(),
        "the fade asks for frames"
    );
    assert!(
        h.get_by_label("Copied \u{b7} run it in a terminal")
            .accesskit_node()
            .is_disabled(),
        "no clicks while fading"
    );
    for _ in 0..30 {
        h.step();
    }
    assert!(!h.state().shown, "faded away");
    assert_eq!(h.state().clock.pending(), None);

    let _gpu = gpu_lock();
    require_gpu!();
    for (name, w, ht) in [
        ("desktop_1440x900", 1440.0, 900.0),
        ("side_strip_360x900", 360.0, 900.0),
        ("wide_short_1600x360", 1600.0, 360.0),
        ("tiny_320x240", 320.0, 240.0),
    ] {
        let mut h = onboarding_harness(failed.clone(), vec2(w, ht), true);
        for _ in 0..3 {
            h.step();
        }
        save(&mut h, &format!("onboarding_failed_{name}"));
        assert_onboarding_on_screen(&h, name);
    }

    // A row that comes good ticks: its check strokes in, then settles.
    let mut h = onboarding_harness(
        OnboardingInputs {
            ipc_ok: false,
            ..OnboardingInputs::default()
        },
        vec2(1440.0, 900.0),
        true,
    );
    for _ in 0..3 {
        h.step();
    }
    h.state_mut().inputs.ipc_ok = true;
    h.step();
    h.step();
    assert!(h.state().clock.pending().is_some(), "the checks stroke in");
    save(&mut h, "onboarding_ticking_1440x900");
    for _ in 0..12 {
        h.step();
    }
    assert_eq!(h.state().clock.pending(), None, "and settle");
    assert!(
        h.query_by_label_contains("GlassBox is listening: done")
            .is_some()
    );
    save(&mut h, "onboarding_ticked_1440x900");
    h.state_mut().inputs.events_seen = true;
    h.step();
    h.step();
    save(&mut h, "onboarding_fading_1440x900");
}

/// The empty app's first frames ask for no polling frames (the hooks check wakes the UI itself).
#[test]
fn empty_app_first_frames_poll_nothing() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    for _ in 0..4 {
        h.step();
        assert!(
            !matches!(
                h.state().test_pending_frame(),
                Some((_, crate::motion::Class::Indicator))
            ),
            "no indicator frames on an empty app"
        );
    }
    assert!(
        h.query_by_label("Watch Claude work").is_some(),
        "onboarding is up"
    );
}

/// Envelopes fed between two drains of the ingest queue in [`real_transcripts_replay`], so the
/// UI folds a replay in chunks the way it would live.
const REPLAY_CHUNK: usize = 50;

/// Window shapes a replayed transcript is rendered at once it has been fed.
const REPLAY_SHAPES: &[&str] = &["side_strip_360x900", "small_800x500", "tiny_320x240"];

/// Steps one frame, keeping the slowest frame's wall time.
fn timed_step(h: &mut Harness<'static, GlassBoxApp>, slowest: &mut Duration, frames: &mut usize) {
    let start = Instant::now();
    h.step();
    *slowest = (*slowest).max(start.elapsed());
    *frames += 1;
}

/// [`wait_ingest`] with every frame timed.
fn wait_ingest_timed(
    h: &mut Harness<'static, GlassBoxApp>,
    slowest: &mut Duration,
    frames: &mut usize,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        while !h.state().test_envelopes_taken() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(30));
        timed_step(h, slowest, frames);
        if h.state().test_ingest_idle() || Instant::now() >= deadline {
            break;
        }
    }
}

/// Replays real Claude Code transcripts (`GLASSBOX_REPLAY_TRANSCRIPTS`, paths separated by `;`)
/// through `glassbox replay`'s converter into the real app, with no pauses, in chunks of
/// [`REPLAY_CHUNK`] envelopes. Renders a quarter, half, three quarters and all of each, then the
/// side strip, small and tiny shapes and the HUD (capsule and card), and checks that the app
/// asks for no frame once 61 s have passed. Prints one line per transcript: events, the
/// slowest frame and the events the model kept. `GLASSBOX_REPLAY_LIMIT` caps the envelopes per
/// transcript. Ignored by default: transcripts are private and machine-specific.
#[test]
#[ignore = "replays the real transcripts named in GLASSBOX_REPLAY_TRANSCRIPTS"]
fn real_transcripts_replay() {
    let Some(list) = std::env::var_os("GLASSBOX_REPLAY_TRANSCRIPTS") else {
        eprintln!("GLASSBOX_REPLAY_TRANSCRIPTS is not set: nothing to replay");
        return;
    };
    let limit = std::env::var("GLASSBOX_REPLAY_LIMIT")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok());
    let _gpu = gpu_lock();
    require_gpu!();
    let list = list.to_string_lossy().into_owned();
    for path in list.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        replay_transcript(std::path::Path::new(path), limit);
    }
}

fn replay_transcript(path: &std::path::Path, limit: Option<usize>) {
    use glassbox_cli::transcript::{ReplayOptions, convert_file};

    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "transcript".into());
    let mut opts = ReplayOptions::new(path.to_string_lossy());
    opts.max_gap = Duration::ZERO;
    opts.limit = limit;
    let started = Instant::now();
    let conv = match convert_file(path, &opts) {
        Ok(c) => c,
        Err(e) => {
            println!("{stem}: cannot read {}: {e}", path.display());
            return;
        }
    };
    let convert_ms = started.elapsed().as_secs_f64() * 1000.0;

    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    resize(&mut h, shape("desktop_1440x900"));
    let total = conv.steps.len();
    let marks = [
        ((total / 4).max(1), "25"),
        ((total / 2).max(1), "50"),
        ((total * 3 / 4).max(1), "75"),
    ];
    let mut slowest = Duration::ZERO;
    let mut frames = 0usize;
    for (i, step) in conv.steps.into_iter().enumerate() {
        let mut env = step.envelope;
        // As `glassbox replay` does: the app sees the events as happening now, a millisecond
        // apart so that they keep their order in time.
        h.state_mut().test_skip_time(Duration::from_millis(1));
        env.ts_ms = h.state().test_now_ms();
        h.state().test_send(env);
        let sent = i + 1;
        if sent % REPLAY_CHUNK == 0 {
            wait_ingest_timed(&mut h, &mut slowest, &mut frames);
        }
        for (at, pct) in marks {
            if sent == at {
                wait_ingest_timed(&mut h, &mut slowest, &mut frames);
                for _ in 0..30 {
                    timed_step(&mut h, &mut slowest, &mut frames);
                }
                save(&mut h, &format!("{stem}_{pct}"));
            }
        }
    }
    wait_ingest_timed(&mut h, &mut slowest, &mut frames);
    for _ in 0..60 {
        timed_step(&mut h, &mut slowest, &mut frames);
    }
    save(&mut h, &format!("{stem}_100"));
    let retained = h.state().test_event_count();

    for name in REPLAY_SHAPES {
        resize(&mut h, shape(name));
        save(&mut h, &format!("{stem}_{name}"));
    }
    resize(&mut h, shape("desktop_1440x900"));
    enter_hud(&mut h);
    save(&mut h, &format!("{stem}_hud_capsule"));
    hover_expand(&mut h);
    save(&mut h, &format!("{stem}_hud_expanded"));
    h.event(egui::Event::PointerGone);
    h.state_mut().test_set_hud(false);
    for _ in 0..4 {
        h.step();
    }
    resize(&mut h, shape("desktop_1440x900"));

    // A transcript that ends mid-call leaves that call running, as the session was: it spins
    // until the spin limit.
    if conv.stats.pending_at_end > 0 {
        h.state_mut()
            .test_skip_time(Duration::from_millis(glassbox_core::model::SPIN_LIMIT_MS));
    }
    settle_idle(
        &mut h,
        &format!("{stem}: still wants frames 61 s after the replay"),
    );
    let s = &conv.stats;
    println!(
        "{stem}: {total} events ({} lines, {} malformed, {} oversized, {} unmatched results, \
         {} calls open at the end{}), converted in {convert_ms:.0} ms; {frames} frames, slowest \
         {:.1} ms; {retained} model events retained",
        s.lines,
        s.malformed,
        s.oversized,
        s.unmatched_results,
        s.pending_at_end,
        if s.limited { ", limited" } else { "" },
        slowest.as_secs_f64() * 1000.0,
    );
}

/// Sends one live Claude Code hook payload (`Source::Hook`: it needs `/glassbox on`) for
/// `session`, in the folder `/work/<folder>`. Invented data.
fn send_claude_hook(
    h: &Harness<'static, GlassBoxApp>,
    session: &str,
    folder: &str,
    event: &str,
    extra: serde_json::Value,
) {
    use glassbox_core::protocol::{Envelope, Source};
    let mut p = serde_json::json!({
        "session_id": session,
        "cwd": format!("/work/{folder}"),
        "hook_event_name": event,
    });
    if let (Some(o), serde_json::Value::Object(e)) = (p.as_object_mut(), extra) {
        o.extend(e);
    }
    h.state().test_send(Envelope::new(Source::Hook, p));
}

/// With no chat turned on, the main view says how to turn one on and lists the chats seen so
/// far; "Show" turns one on, and the view shows that chat alone. The checks run without a GPU;
/// it renders where there is one.
#[test]
fn empty_state_lists_seen_chats_and_shows_one() {
    let _gpu = gpu_lock();
    let gpu = gpu_available();
    let data = tempfile::tempdir().expect("tempdir");
    let settings = Settings {
        seen_first_event: true,
        ..Settings::default()
    };
    let mut h = build_harness(1440.0, 900.0, 1.0, data.path(), settings, false);
    for _ in 0..4 {
        h.step();
    }
    assert!(
        h.query_by_label_contains("in any Claude Code chat to watch it here")
            .is_some(),
        "the empty state shows before any chat is seen"
    );
    save_if(gpu, &mut h, "chats_empty_state_nothing_seen_1440x900");

    send_claude_hook(
        &h,
        "chat-parser",
        "parser",
        "UserPromptSubmit",
        serde_json::json!({"prompt": "Make the parser accept trailing commas"}),
    );
    send_claude_hook(
        &h,
        "chat-docs",
        "handbook",
        "UserPromptSubmit",
        serde_json::json!({"prompt": "Tidy up the install guide"}),
    );
    wait_ingest(&mut h);
    for _ in 0..6 {
        h.step();
    }
    assert!(
        h.state().test_model().events().is_empty(),
        "nothing shown yet"
    );
    assert!(
        h.state()
            .test_chats()
            .list(h.state().test_model(), 0)
            .is_empty()
    );
    assert_eq!(h.state().test_chats().seen().len(), 2);
    save_if(gpu, &mut h, "chats_empty_state_seen_1440x900");
    assert!(
        h.query_by_label_contains(crate::chats_ui::SKILL_MISSING)
            .is_none(),
        "no word on the command while it is installed (or unknown)"
    );
    // The command is not installed: the empty state says so (it would not work).
    h.state_mut()
        .test_set_skill(Some(crate::onboarding::SkillCheck::Missing));
    h.step();
    h.step();
    assert!(
        h.query_by_label_contains(crate::chats_ui::SKILL_MISSING)
            .is_some()
    );
    save_if(gpu, &mut h, "chats_empty_state_skill_missing_1440x900");
    for name in [
        "min_window_360x260",
        "side_strip_360x900",
        "wide_short_1600x360",
    ] {
        let shape = SHAPES.iter().find(|sh| sh.name == name).expect("shape");
        resize(&mut h, shape);
        save_if(gpu, &mut h, &format!("chats_empty_state_seen_{name}"));
        // What shows fits above the status bar: the link to the setting always, and every
        // seen chat listed whole.
        let bottom = shape.h - crate::theme::STATUS_H;
        let link = h
            .get_by_label_contains("Show every Claude Code chat instead")
            .rect();
        assert!(link.max.y <= bottom, "{name}: link at {link:?}");
        for row in h.query_all_by_label_contains("Show ") {
            let r = row.rect();
            assert!(r.max.y <= bottom, "{name}: a row at {r:?}");
        }
        assert!(
            h.query_by_label_contains("Show Tidy up the install guide")
                .is_some(),
            "{name}: the latest chat is listed"
        );
    }
    h.state_mut().test_set_skill(None);
    let desktop = SHAPES
        .iter()
        .find(|sh| sh.name == "desktop_1440x900")
        .expect("shape");
    resize(&mut h, desktop);
    let show = h
        .query_by_label_contains("Show Make the parser accept trailing commas")
        .expect("a Show button per seen chat");
    show.click();
    for _ in 0..3 {
        h.step();
    }
    wait_ingest(&mut h);
    for _ in 0..6 {
        h.step();
    }
    let st = h.state();
    assert_eq!(
        st.test_main_session().map(|k| k.as_str()),
        Some("chat-parser")
    );
    assert!(
        st.test_chats()
            .gate()
            .lock()
            .watched()
            .contains("chat-parser")
    );
    assert!(
        h.query_by_label_contains("in any Claude Code chat to watch it here")
            .is_none(),
        "a chat is shown"
    );
    assert!(
        h.query_all_by_label_contains("Make the parser")
            .next()
            .is_some(),
        "its chip names the chat by its title"
    );
    // The other chat's events stay out until it is turned on too.
    send_claude_hook(
        &h,
        "chat-docs",
        "handbook",
        "PreToolUse",
        serde_json::json!({"tool_name": "Read", "tool_use_id": "toolu_docs_1",
                           "tool_input": {"file_path": "/work/handbook/install.md"}}),
    );
    send_claude_hook(
        &h,
        "chat-parser",
        "parser",
        "PreToolUse",
        serde_json::json!({"tool_name": "Read", "tool_use_id": "toolu_parser_1",
                           "tool_input": {"file_path": "/work/parser/src/lib.rs"}}),
    );
    wait_ingest(&mut h);
    for _ in 0..6 {
        h.step();
    }
    let st = h.state();
    assert!(
        st.test_model()
            .events()
            .iter()
            .all(|e| e.session.as_str() == "chat-parser")
    );
    assert!(
        st.test_main_model()
            .tool_calls()
            .iter()
            .any(|c| c.id == "toolu_parser_1")
    );
    save_if(gpu, &mut h, "chats_parser_shown_1440x900");
}

/// The demo's "chats" scenario shows its three chats under the default setting, and the main
/// view shows one of them at a time; `/glassbox on` in a chat brings the view to it.
#[test]
fn demo_chats_scenario_shows_three_chats() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let steps = demo_steps(Scenario::Chats);
    // The chat that turned on last is shown.
    let last_on = steps
        .iter()
        .filter(|s| s.envelope.payload["prompt"] == "/glassbox on")
        .filter_map(|s| s.envelope.payload["session_id"].as_str())
        .next_back()
        .expect("a chat turned on")
        .to_string();
    play_steps(&mut h, steps, 2);
    let st = h.state();
    let rows = st.test_chats().list(st.test_model(), st.test_now_ms());
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(
        rows.iter()
            .all(|r| r.key.as_str().starts_with("demo-snapshot-chat-"))
    );
    assert_eq!(
        st.test_main_session().map(|k| k.as_str()),
        Some(last_on.as_str())
    );
    let main = st.test_main_model();
    assert!(!main.events().is_empty());
    assert!(main.events().iter().all(|e| e.session.as_str() == last_on));
    assert!(rows.iter().all(|r| r.live_shard));
    // The window title and attention follow every chat.
    assert_eq!(st.test_model().sessions().len(), 3);
}

/// `/glassbox on` brings the window forward and shows that chat; in the HUD it only switches
/// the chat the HUD shows. `/glassbox off` takes the chat away.
#[test]
fn glassbox_on_brings_the_window_forward_but_keeps_the_hud() {
    let data = tempfile::tempdir().expect("tempdir");
    let settings = Settings {
        seen_first_event: true,
        ..Settings::default()
    };
    let mut h = build_harness(1440.0, 900.0, 1.0, data.path(), settings, false);
    h.step();
    let prompt = |text: &str| serde_json::json!({ "prompt": text });
    send_claude_hook(
        &h,
        "chat-one",
        "one",
        "UserPromptSubmit",
        prompt("/glassbox on"),
    );
    wait_ingest(&mut h);
    h.step();
    assert_eq!(h.state().test_chat_focus(), 1);
    assert_eq!(
        h.state().test_main_session().map(|k| k.as_str()),
        Some("chat-one")
    );

    h.state_mut().test_set_hud(true);
    h.step();
    send_claude_hook(
        &h,
        "chat-two",
        "two",
        "UserPromptSubmit",
        prompt("/glassbox on"),
    );
    wait_ingest(&mut h);
    h.step();
    assert_eq!(h.state().test_chat_focus(), 1, "the HUD is not raised");
    assert_eq!(
        h.state().test_main_session().map(|k| k.as_str()),
        Some("chat-two"),
        "the HUD shows the chat turned on"
    );

    send_claude_hook(
        &h,
        "chat-two",
        "two",
        "UserPromptSubmit",
        prompt("/glassbox off"),
    );
    wait_ingest(&mut h);
    h.step();
    assert_eq!(
        h.state().test_main_session().map(|k| k.as_str()),
        Some("chat-one"),
        "back to the chat left"
    );
    assert_eq!(h.state().test_chat_focus(), 1);
}

// -------------------------------------------------------------------------------------------------
// The chat strip, switching, the overview and pop-outs (invented chats)

/// Prompts and folders of invented chats.
const CHATS: [(&str, &str); 12] = [
    ("Make the parser accept trailing commas", "parser"),
    ("Tidy up the install guide", "handbook"),
    ("Speed up the image resizer", "imaging"),
    ("Add paging to the orders endpoint", "shop-api"),
    ("Fix the flaky login test", "auth"),
    ("Port the CLI to the new arg parser", "cli"),
    ("Write the release notes for 2.3", "release"),
    ("Cache the font atlas between runs", "render"),
    ("Rename the old config keys", "config"),
    ("Check every sitemap link", "site"),
    ("Profile the startup path", "startup"),
    ("Move the docs to the new site", "docs"),
];

/// The session id of invented chat `i`.
fn chat_id(i: usize) -> String {
    format!("chat-{i:02}-{}", CHATS[i].1)
}

/// Turns invented chats `range` on (`/glassbox on`, then a prompt and a finished Read); those in
/// `needs` then wait on a permission, those in `working` run a command.
fn turn_on_chats(
    h: &mut Harness<'static, GlassBoxApp>,
    range: std::ops::Range<usize>,
    needs: &[usize],
    working: &[usize],
) {
    use serde_json::json;
    for i in range {
        let (prompt, folder) = CHATS[i];
        let id = chat_id(i);
        let hook = |event: &str, extra: serde_json::Value| {
            send_claude_hook(h, &id, folder, event, extra);
        };
        hook("UserPromptSubmit", json!({"prompt": "/glassbox on"}));
        hook("UserPromptSubmit", json!({"prompt": prompt}));
        let file = format!("/work/{folder}/README.md");
        let read = json!({"tool_name": "Read", "tool_use_id": format!("toolu_{i}_read"),
                          "tool_input": {"file_path": file}});
        hook("PreToolUse", read.clone());
        let mut done = read;
        done["tool_response"] = json!({"type": "text", "file": {"filePath": file,
            "content": "# Notes\n", "numLines": 1, "startLine": 1, "totalLines": 1}});
        hook("PostToolUse", done);
        if needs.contains(&i) {
            let input = json!({"command": "git push --force", "description": "Push the branch"});
            hook(
                "PreToolUse",
                json!({"tool_name": "Bash", "tool_use_id": format!("toolu_{i}_push"),
                       "tool_input": input}),
            );
            hook(
                "PermissionRequest",
                json!({"tool_name": "Bash", "tool_input": input, "permission_suggestions": []}),
            );
        }
        if !needs.contains(&i) && !working.contains(&i) {
            hook(
                "Stop",
                json!({"stop_hook_active": false, "last_assistant_message": "Done."}),
            );
        }
        if working.contains(&i) {
            hook(
                "PreToolUse",
                json!({"tool_name": "Bash", "tool_use_id": format!("toolu_{i}_test"),
                       "tool_input": {"command": "cargo test", "description": "Run the tests"}}),
            );
        }
        // Each chat a moment after the last, so the strip's order is known.
        std::thread::sleep(Duration::from_millis(3));
    }
    wait_ingest(h);
    for _ in 0..6 {
        h.step();
    }
}

/// A harness past onboarding, without a 3D view.
fn chats_harness(data: &std::path::Path) -> Harness<'static, GlassBoxApp> {
    let settings = Settings {
        seen_first_event: true,
        ..Settings::default()
    };
    let mut h = build_harness(1440.0, 900.0, 1.0, data, settings, false);
    h.step();
    h
}

/// The chips in the strip, by their accessible names ("Chat: <title> (<state>)").
fn chips(h: &Harness<'static, GlassBoxApp>) -> Vec<String> {
    h.query_all_by_label_contains("Chat: ")
        .filter_map(|n| n.accesskit_node().label())
        .collect()
}

fn main_chat(h: &Harness<'static, GlassBoxApp>) -> Option<String> {
    h.state().test_main_session().map(|k| k.as_str().to_owned())
}

/// The strip under the header with 1, 3 and 12 chats: a chip each (state, title, project), the
/// active one raised, a "+N" count once they overflow, a chat that needs the user marked; it
/// switches the main view, turns chats off from its hover button and adds seen ones from "+".
#[test]
fn chat_strip_with_one_three_and_twelve_chats() {
    // It renders (snapshots): one graphics device at a time.
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    assert!(chips(&h).is_empty(), "no strip without a chat");
    turn_on_chats(&mut h, 0..1, &[], &[]);
    assert_eq!(chips(&h).len(), 1, "{:?}", chips(&h));
    assert!(h.query_by_label(crate::strip::OVERVIEW).is_some());
    save(&mut h, "strip_1_chat_1440x900");

    turn_on_chats(&mut h, 1..3, &[1], &[2]);
    let names = chips(&h);
    assert_eq!(names.len(), 3, "{names:?}");
    // In the order they were turned on; the chat turned on last is shown.
    assert!(names[0].contains(CHATS[0].0), "{names:?}");
    assert!(names[2].contains(CHATS[2].0), "{names:?}");
    assert!(names[2].contains("working"), "{names:?}");
    assert!(
        names
            .iter()
            .any(|n| n.contains(CHATS[1].0) && n.contains("needs you")),
        "{names:?}"
    );
    assert_eq!(main_chat(&h), Some(chat_id(2)));
    assert!(
        h.query_by_label_contains("more chat").is_none(),
        "three fit"
    );
    save(&mut h, "strip_3_chats_needs_you_1440x900");

    // A click on a chip shows its chat.
    h.get_by_label_contains(&format!("Chat: {}", CHATS[0].0))
        .click();
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(main_chat(&h), Some(chat_id(0)));

    turn_on_chats(&mut h, 3..12, &[5], &[7]);
    let order = h.state().test_strip_order().to_vec();
    assert_eq!(order.len(), 12);
    let more = h
        .query_by_label_contains("more chat")
        .expect("a count of the chips out of view");
    let n: usize = more
        .accesskit_node()
        .label()
        .and_then(|l| l.split_whitespace().next().and_then(|n| n.parse().ok()))
        .expect("a number");
    assert!((1..12).contains(&n), "{n}");
    save(&mut h, "strip_12_chats_overflow_1440x900");

    // Turned off from the chip's hover button: its chip goes.
    let last = CHATS[11].0;
    let chip = h.get_by_label_contains(&format!("Chat: {last}")).rect();
    h.hover_at(chip.center());
    h.step();
    h.step();
    h.get_by_label("Turn off").click();
    wait_ingest(&mut h);
    for _ in 0..4 {
        h.step();
    }
    assert!(
        !chips(&h).iter().any(|c| c.contains(last)),
        "{:?}",
        chips(&h)
    );
    assert_eq!(h.state().test_strip_order().len(), 11);

    // "+" lists a chat seen but not shown, and how to add one.
    send_claude_hook(
        &h,
        "chat-unwatched",
        "notes",
        "UserPromptSubmit",
        serde_json::json!({"prompt": "Sort the meeting notes"}),
    );
    wait_ingest(&mut h);
    h.step();
    h.get_by_label("Add a chat").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.query_by_label_contains(crate::strip::ADD_HINT).is_some());
    save(&mut h, "strip_plus_menu_1440x900");
    h.get_by_label("Show Sort the meeting notes").click();
    wait_ingest(&mut h);
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(main_chat(&h).as_deref(), Some("chat-unwatched"));
    assert!(
        chips(&h)
            .iter()
            .any(|c| c.contains("Sort the meeting notes"))
    );

    // The compact strip of a tall, narrow window, under its state card.
    for name in ["side_strip_360x900", "tall_narrow_480x1000"] {
        let shape = SHAPES.iter().find(|s| s.name == name).expect("shape");
        resize(&mut h, shape);
        assert!(!chips(&h).is_empty(), "{name}");
        save(&mut h, &format!("strip_compact_{name}"));
    }
}

/// A Codex home in `dir` with two chats of the last minutes (one named in Codex's index, one on
/// DeepSeek) and a subagent's rollout of the first, synthetic. Returns the first chat's id.
fn codex_fixture(dir: &std::path::Path) -> &'static str {
    use serde_json::json;
    const A: &str = "0199a213-81c0-7800-8aa1-0000000000a1";
    const B: &str = "0199a213-81c0-7800-8aa1-0000000000b2";
    const SUB: &str = "0199a213-81c0-7800-8aa1-0000000000c3";
    let day = dir.join("sessions/2026/12/17");
    std::fs::create_dir_all(&day).expect("day folder");
    let meta = |id: &str, cwd: &str, provider: &str, source: serde_json::Value| {
        json!({"timestamp": "2026-12-17T10:00:00.000Z", "type": "session_meta",
            "payload": {"id": id, "session_id": id, "cwd": cwd, "originator": "codex_cli_rs",
                "cli_version": "1", "source": source, "model_provider": provider}})
    };
    let line = |sec: u32, kind: &str, payload: serde_json::Value| {
        json!({"timestamp": format!("2026-12-17T10:00:{sec:02}.000Z"), "type": kind,
            "payload": payload})
    };
    let write = |time: &str, id: &str, lines: &[serde_json::Value]| {
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(
            day.join(format!("rollout-2026-12-17T{time}-{id}.jsonl")),
            text,
        )
        .expect("rollout");
    };
    write(
        "10-00-00",
        A,
        &[
            meta(A, "/work/shop-api", "openai", json!("cli")),
            line(
                1,
                "event_msg",
                json!({"type": "user_message",
                "message": "Add paging to the orders endpoint"}),
            ),
            line(
                2,
                "response_item",
                json!({"type": "function_call", "name": "exec_command",
                "call_id": "c1", "arguments": "{\"cmd\":\"cargo test\"}"}),
            ),
            line(
                3,
                "response_item",
                json!({"type": "function_call_output", "call_id": "c1",
                "output": "Process exited with code 0\nOutput:\nok\n"}),
            ),
            line(
                4,
                "event_msg",
                json!({"type": "agent_message", "message": "Paging is in."}),
            ),
            line(5, "event_msg", json!({"type": "turn_complete"})),
        ],
    );
    write(
        "11-00-00",
        B,
        &[meta(B, "/work/notes", "deepseek", json!("cli"))],
    );
    let mut sub = meta(
        SUB,
        "/work/shop-api",
        "openai",
        json!({"subagent": {"thread_spawn": {"parent_thread_id": A, "depth": 1}}}),
    );
    sub["payload"]["session_id"] = json!(A);
    sub["payload"]["parent_thread_id"] = json!(A);
    write("10-00-02", SUB, &[sub]);
    std::fs::write(
        dir.join("session_index.jsonl"),
        format!(
            "{}\n",
            json!({"id": A, "thread_name": "Orders paging", "updated_at": "t"})
        ),
    )
    .expect("index");
    A
}

/// The "+" menu also lists the recent Codex chats found on disk (looked for once it opens, off
/// the UI thread; never a subagent's), with their agent; one picked turns on as `$glassbox on`
/// does: its history is read and it gets a chip. Then the app is idle again.
#[test]
fn plus_menu_lists_codex_chats_found_on_disk() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let codex = tempfile::tempdir().expect("codex home");
    let id = codex_fixture(codex.path());
    let mut h = chats_harness(data.path());
    h.state_mut()
        .test_set_codex_home(Some(codex.path().to_path_buf()));
    turn_on_chats(&mut h, 0..1, &[], &[]);
    h.get_by_label("Add a chat").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.query_by_label("Show Orders paging (Codex)").is_none() {
        assert!(Instant::now() < deadline, "the Codex chats are listed");
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        h.query_by_label("Show notes (Codex \u{b7} DeepSeek)")
            .is_some()
    );
    let codex_rows = h.query_all_by_label_contains("(Codex").count();
    assert_eq!(codex_rows, 2, "a subagent's rollout is no chat of its own");
    assert!(
        h.query_by_label_contains(&crate::strip::CODEX_HEADING.to_uppercase())
            .is_some()
    );
    save(&mut h, "strip_plus_menu_codex_1440x900");

    h.get_by_label("Show Orders paging (Codex)").click();
    wait_ingest(&mut h);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !chips(&h).iter().any(|c| c.contains("Orders paging")) {
        assert!(
            Instant::now() < deadline,
            "its chip, named from its history: {:?}",
            chips(&h)
        );
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(main_chat(&h).as_deref(), Some(id));
    for _ in 0..4 {
        h.step();
    }
    save(&mut h, "strip_codex_chat_on_1440x900");
    settle_idle(&mut h, "the menu closed, the Codex chat on");
}

/// The chip of a chat that starts to need the user pulses once, then holds still: the strip asks
/// for no frames when nothing moves.
#[test]
fn strip_needs_you_pulses_once_then_rests() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..3, &[], &[]);
    settle_idle(&mut h, "three idle chats");
    turn_on_chats(&mut h, 3..4, &[3], &[]);
    // The wave runs on arrival frames for a moment...
    h.step();
    let pending = h.state().test_pending_frame();
    assert!(pending.is_some(), "the pulse asks for frames");
    // ...and the strip is still once it is over. (The main view shows a chat at rest: the
    // waiting command of the one that needs the user would keep its own spinner going.)
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(
        &ctx,
        crate::actions::UiAction::ShowChat(Some(glassbox_core::event::SessionKey::new(chat_id(0)))),
    );
    settle_idle(&mut h, "a chat that needs the user");
    assert!(
        chips(&h)
            .iter()
            .any(|c| c.contains(CHATS[3].0) && c.contains("needs you"))
    );
}

/// A chip's context menu stays with its chat: the strip holds its order while the menu is open
/// (the pointer below the strip, on the menu), even when another chat becomes the most recent;
/// "Copy session id" copies that chat's id.
#[test]
fn a_chip_menu_stays_with_its_chat() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    // The most recently active first: activity would reorder the chips.
    h.state_mut().test_settings_mut().chat_order = crate::settings::ChatOrder::Recent;
    turn_on_chats(&mut h, 0..3, &[], &[]);
    let before = h.state().test_strip_order().to_vec();
    assert_eq!(before.len(), 3);
    let index = |id: &str| (0..3).find(|&i| chat_id(i) == id).expect("one of ours");
    let second = before[1].as_str().to_owned();
    h.get_by_label_contains(&format!("Chat: {}", CHATS[index(&second)].0))
        .click_secondary();
    for _ in 0..2 {
        h.step();
    }
    // The pointer goes down to the menu, out of the strip...
    let copy = h.get_by_label("Copy session id").rect();
    h.hover_at(copy.center());
    h.step();
    // ...while the chat last in the strip becomes the most recent.
    let last = before[2].as_str().to_owned();
    send_claude_hook(
        &h,
        &last,
        CHATS[index(&last)].1,
        "UserPromptSubmit",
        serde_json::json!({"prompt": "One more thing"}),
    );
    wait_ingest(&mut h);
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(
        h.state().test_strip_order(),
        before.as_slice(),
        "held while the menu is open"
    );
    h.get_by_label("Copy session id").click();
    h.step();
    let copied: Vec<String> = h
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        copied,
        std::slice::from_ref(&second),
        "the chat the menu was opened on"
    );
    // The menu closed and the pointer away: the live order.
    h.hover_at(egui::pos2(700.0, 600.0));
    for _ in 0..3 {
        h.step();
    }
    assert!(h.query_by_label("Copy session id").is_none());
    assert_eq!(h.state().test_strip_order()[0].as_str(), last);
}

/// The overview chip shows every chat even while the main view replays: the replay ends.
#[test]
fn the_overview_ends_a_replay() {
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..2, &[], &[]);
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::ReplayFrom(1));
    h.step();
    assert!(
        h.state_mut()
            .test_main_view_mut()
            .timeline
            .replay_seq
            .is_some()
    );
    h.get_by_label(crate::strip::OVERVIEW).click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().test_overview());
    assert!(
        h.state_mut()
            .test_main_view_mut()
            .timeline
            .replay_seq
            .is_none(),
        "live, as the overview shows"
    );
    assert!(
        h.state().test_main_rect().0.is_none(),
        "the overview, not the replayed chat"
    );
}

/// Two chats for [`turned_off_chats_clear_at_once`]: `chat-b` finished a Read and spent $0.50;
/// `chat-a`, the latest, failed `npm test` three times (a loop), spent $1.25 and waits on a
/// permission.
fn send_retire_chats(h: &mut Harness<'static, GlassBoxApp>, opt_in: bool) {
    use serde_json::json;
    let now = glassbox_core::now_ms();
    for (id, folder, prompt) in [
        ("chat-b", "handbook", "Tidy up the install guide"),
        ("chat-a", "parser", "Make the parser accept trailing commas"),
    ] {
        let hook = |event: &str, extra: serde_json::Value| {
            send_claude_hook(h, id, folder, event, extra);
        };
        if opt_in {
            hook("UserPromptSubmit", json!({"prompt": "/glassbox on"}));
        }
        hook("UserPromptSubmit", json!({"prompt": prompt}));
        if id == "chat-b" {
            let read = json!({"tool_name": "Read", "tool_use_id": "toolu_b_read",
                              "tool_input": {"file_path": "/work/handbook/README.md"}});
            hook("PreToolUse", read.clone());
            let mut done = read;
            done["tool_response"] = json!("ok");
            hook("PostToolUse", done);
            h.state()
                .test_send(usage_report(id, now, 0.5, "claude-opus-4-5"));
            hook(
                "Stop",
                json!({"stop_hook_active": false, "last_assistant_message": "Done."}),
            );
        } else {
            for i in 0..3 {
                let call = json!({"tool_name": "Bash", "tool_use_id": format!("toolu_a_{i}"),
                                  "tool_input": {"command": "npm test"}});
                hook("PreToolUse", call.clone());
                let mut failed = call;
                failed["error"] = json!("Exit code 1\nnpm ERR! Test failed.");
                hook("PostToolUseFailure", failed);
            }
            h.state()
                .test_send(usage_report(id, now, 1.25, "claude-opus-4-5"));
            let input = json!({"command": "git push --force"});
            hook(
                "PermissionRequest",
                json!({"tool_name": "Bash", "tool_input": input, "permission_suggestions": []}),
            );
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    wait_ingest(h);
    for _ in 0..6 {
        h.step();
    }
}

/// Waits until the ingest thread answered a request of the app (a chat turned on or off from
/// inside it) without drawing a frame, then draws exactly one.
fn step_once_answered(h: &mut Harness<'static, GlassBoxApp>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.state().test_ingest_idle() {
        assert!(
            Instant::now() < deadline,
            "the ingest thread never answered"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(Duration::from_millis(20));
    h.step();
    assert!(h.state().test_ingest_idle(), "drained in that one frame");
}

/// The loop alert toasts up for `npm test`.
fn loop_toasts(h: &Harness<'static, GlassBoxApp>) -> usize {
    h.state()
        .test_toast_texts()
        .iter()
        .filter(|t| t.contains("npm test"))
        .count()
}

/// A "Needs you" chat turned off clears in the same frame: the window title, the taskbar badge,
/// the attention count, the status bar, the header's cost in the overview and its loop alert.
/// Turned on again, it all comes back. Under "every chat", chats count without being turned on.
/// Runs without a graphics device.
#[test]
fn turned_off_chats_clear_at_once() {
    use crate::actions::UiAction;
    use egui::{ViewportCommand, ViewportId};
    use glassbox_core::event::SessionKey;
    use glassbox_core::model::RunKind;
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    send_retire_chats(&mut h, true);
    let ctx = h.ctx.clone();
    // Every chat at once, in the overview: the header's cost and the status bar are of them all.
    h.state_mut().test_apply(&ctx, UiAction::ShowChat(None));
    h.state_mut().test_apply(&ctx, UiAction::SetOverview(true));
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().test_overview());
    assert_eq!(h.state().test_main_session(), None);
    let g = h.state().test_glance_all();
    assert_eq!((g.view.kind, g.urgent), (RunKind::NeedsYou, 1));
    assert!(
        h.query_by_label_contains("Cost ~$1.75").is_some(),
        "both chats' cost"
    );
    assert!(
        h.query_by_label("Failed tool calls").is_some(),
        "the status bar describes chat-a"
    );
    assert_eq!(loop_toasts(&h), 1, "the loop alert");

    // Turned off: everything lets it go in the very next frame.
    let a = SessionKey::new("chat-a");
    h.state_mut()
        .test_apply(&ctx, UiAction::UnwatchChat(a.clone()));
    step_once_answered(&mut h);
    let commands = &h.output().viewport_output[&ViewportId::ROOT].commands;
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::Title(t) if !t.contains("Needs you"))),
        "title: {commands:?}"
    );
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::Icon(Some(_)))),
        "badge: {commands:?}"
    );
    let g = h.state().test_glance_all();
    assert_ne!(g.view.kind, RunKind::NeedsYou);
    assert_eq!(g.urgent, 0, "the attention count");
    assert!(h.state().test_model().is_retired(&a));
    assert!(
        h.query_by_label_contains("Cost ~$0.50").is_some(),
        "the header's cost is chat-b's alone"
    );
    assert!(h.query_by_label_contains("Cost ~$1.75").is_none());
    assert!(
        h.query_by_label("Failed tool calls").is_none(),
        "the status bar describes chat-b"
    );
    assert_eq!(loop_toasts(&h), 0, "its loop alert went with it");
    assert!(
        h.state_mut()
            .test_main_view_mut()
            .problems
            .active_loop()
            .is_none(),
        "nor does the header's problems chip count it"
    );

    // Turned on again: it all comes back.
    h.state_mut()
        .test_apply(&ctx, UiAction::WatchChat(a.clone()));
    step_once_answered(&mut h);
    let commands = &h.output().viewport_output[&ViewportId::ROOT].commands;
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::Title(t) if t.contains("Needs you"))),
        "title: {commands:?}"
    );
    assert!(!h.state().test_model().is_retired(&a));
    let g = h.state().test_glance_all();
    assert_eq!((g.view.kind, g.urgent), (RunKind::NeedsYou, 1));
    assert!(h.query_by_label_contains("Cost ~$1.75").is_some());
    assert!(h.query_by_label("Failed tool calls").is_some());
    assert_eq!(loop_toasts(&h), 1, "its loop alert is back");
    drop(h);

    // Every chat: none needs turning on, and all of them count.
    let data = tempfile::tempdir().expect("tempdir");
    let settings = Settings {
        seen_first_event: true,
        chats: crate::settings::ChatsSetting::Every,
        ..Settings::default()
    };
    let mut h = build_harness(1440.0, 900.0, 1.0, data.path(), settings, false);
    h.step();
    send_retire_chats(&mut h, false);
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(&ctx, UiAction::SetOverview(true));
    for _ in 0..4 {
        h.step();
    }
    assert!(!h.state().test_model().has_retired());
    let g = h.state().test_glance_all();
    assert_eq!((g.view.kind, g.urgent), (RunKind::NeedsYou, 1));
    assert!(h.query_by_label_contains("Cost ~$1.75").is_some());
    assert!(h.query_by_label("Failed tool calls").is_some());
}

/// A chat turned on from the app has its history in its shard alone (a backfill), so the global
/// model never retires it: its loop alert still goes the frame it is turned off. Runs without a
/// graphics device.
#[test]
fn a_chat_unknown_to_the_global_model_takes_its_loop_alert_back() {
    use crate::actions::UiAction;
    use glassbox_core::event::SessionKey;
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    let ctx = h.ctx.clone();
    let x = SessionKey::new("chat-x");
    h.state_mut()
        .test_apply(&ctx, UiAction::WatchChat(x.clone()));
    step_once_answered(&mut h);
    assert!(!h.state().test_model().sessions().contains_key(&x));
    let text = "npm test failed 3 times in a row";
    h.state_mut().test_loop_alert(x.clone(), text);
    h.state_mut()
        .test_loop_alert(SessionKey::new("chat-y"), "cargo build failed 3 times");
    h.step();
    assert!(h.state().test_toast_texts().contains(&text));

    h.state_mut().test_apply(&ctx, UiAction::UnwatchChat(x));
    step_once_answered(&mut h);
    let up = h.state().test_toast_texts();
    assert!(!up.contains(&text), "{up:?}");
    assert!(
        up.contains(&"cargo build failed 3 times"),
        "another chat's alert stays: {up:?}"
    );
}

/// Ctrl+Tab, Ctrl+Shift+Tab, Ctrl+1..9 and Alt+arrows switch the main view through the strip's
/// chats; a dialog keeps them.
#[test]
fn keys_switch_chats() {
    use egui::{Key, Modifiers};
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..4, &[], &[]);
    let order: Vec<String> = h
        .state()
        .test_strip_order()
        .iter()
        .map(|k| k.as_str().to_owned())
        .collect();
    assert_eq!(order.len(), 4);
    show_first_chip(&mut h, &order);
    let press = |h: &mut Harness<'static, GlassBoxApp>, m: Modifiers, k: Key| {
        h.key_press_modifiers(m, k);
        h.step();
        h.step();
        main_chat(h).expect("a chat")
    };
    h.key_press_modifiers(Modifiers::CTRL, Key::Tab);
    h.step();
    assert_eq!(main_chat(&h).as_ref(), Some(&order[1]));
    assert!(h.state().test_sliding(), "the view slides in");
    for _ in 0..12 {
        h.step();
    }
    assert!(!h.state().test_sliding(), "and lands");
    assert_eq!(press(&mut h, Modifiers::CTRL, Key::Tab), order[2]);
    assert_eq!(
        press(&mut h, Modifiers::CTRL | Modifiers::SHIFT, Key::Tab),
        order[1]
    );
    assert_eq!(press(&mut h, Modifiers::ALT, Key::ArrowRight), order[2]);
    assert_eq!(press(&mut h, Modifiers::ALT, Key::ArrowLeft), order[1]);
    assert_eq!(press(&mut h, Modifiers::CTRL, Key::Num1), order[0]);
    assert_eq!(press(&mut h, Modifiers::CTRL, Key::Num9), order[3]);
    assert_eq!(
        press(&mut h, Modifiers::CTRL, Key::Tab),
        order[0],
        "wraps around"
    );
    // The settings window owns the keys.
    h.state_mut().test_open_settings();
    h.step();
    assert_eq!(press(&mut h, Modifiers::CTRL, Key::Tab), order[0]);
}

/// Shows the chat of the first chip (the chat turned on last is shown; the chips keep the order
/// the chats were turned on).
fn show_first_chip(h: &mut Harness<'static, GlassBoxApp>, order: &[String]) {
    let ctx = h.ctx.clone();
    h.state_mut().test_apply(
        &ctx,
        crate::actions::UiAction::ShowChat(Some(glassbox_core::event::SessionKey::new(
            order[0].clone(),
        ))),
    );
    for _ in 0..2 {
        h.step();
    }
    assert_eq!(main_chat(h).as_deref(), Some(order[0].as_str()));
}

/// Sends a frame of wheel travel at `pos`.
fn wheel_at(
    h: &mut Harness<'static, GlassBoxApp>,
    pos: egui::Pos2,
    delta: egui::Vec2,
    mods: egui::Modifiers,
) {
    h.hover_at(pos);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Trackpad,
        modifiers: mods,
    });
    h.step();
}

/// A deliberate sideways swipe over the main view switches chat once per gesture (with a slide);
/// one over the code panel or the strip does not, nor does scrolling down.
#[test]
fn swipes_switch_chats() {
    use egui::{Modifiers, vec2};
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..3, &[], &[]);
    let order: Vec<String> = h
        .state()
        .test_strip_order()
        .iter()
        .map(|k| k.as_str().to_owned())
        .collect();
    show_first_chip(&mut h, &order);
    let (rect, blocked) = h.state().test_main_rect();
    let rect = rect.expect("the main view is drawn");
    let blocked = blocked.to_vec();
    // A point of the main view where nothing scrolls sideways.
    let spot = (0..40)
        .flat_map(|i| (0..20).map(move |j| (i, j)))
        .map(|(i, j)| {
            rect.min
                + vec2(
                    rect.width() * (i as f32 + 0.5) / 40.0,
                    rect.height() * (j as f32 + 0.5) / 20.0,
                )
        })
        .find(|p| !blocked.iter().any(|b| b.contains(*p)))
        .expect("a spot to swipe on");
    // Scrolling down is no swipe.
    for _ in 0..10 {
        wheel_at(&mut h, spot, vec2(-4.0, -60.0), Modifiers::NONE);
    }
    assert_eq!(main_chat(&h).as_ref(), Some(&order[0]));
    for _ in 0..10 {
        h.step();
    }
    // A swipe to the left: the next chat, once.
    for _ in 0..14 {
        wheel_at(&mut h, spot, vec2(-25.0, 1.0), Modifiers::NONE);
    }
    assert_eq!(
        main_chat(&h).as_ref(),
        Some(&order[1]),
        "one switch per gesture"
    );
    // The gesture ends; Shift+wheel down swipes on to the next one.
    for _ in 0..10 {
        h.step();
    }
    for _ in 0..8 {
        wheel_at(&mut h, spot, vec2(0.0, -30.0), Modifiers::SHIFT);
    }
    assert_eq!(main_chat(&h).as_ref(), Some(&order[2]));
    for _ in 0..10 {
        h.step();
    }
    // To the right: back.
    for _ in 0..8 {
        wheel_at(&mut h, spot, vec2(30.0, 0.0), Modifiers::NONE);
    }
    assert_eq!(main_chat(&h).as_ref(), Some(&order[1]));
    for _ in 0..10 {
        h.step();
    }
    // Over a panel that scrolls sideways, and over the strip: no switch.
    let (_, blocked) = h.state().test_main_rect();
    if let Some(code) = blocked.first().copied() {
        for _ in 0..8 {
            wheel_at(&mut h, code.center(), vec2(-30.0, 0.0), Modifiers::NONE);
        }
        assert_eq!(
            main_chat(&h).as_ref(),
            Some(&order[1]),
            "the code panel scrolls"
        );
        for _ in 0..10 {
            h.step();
        }
    }
    let chip = h
        .query_all_by_label_contains("Chat: ")
        .next()
        .expect("a chip")
        .rect();
    for _ in 0..8 {
        wheel_at(&mut h, chip.center(), vec2(-30.0, 0.0), Modifiers::NONE);
    }
    assert_eq!(main_chat(&h).as_ref(), Some(&order[1]), "the strip scrolls");
}

/// The overview's tiles (buttons named "Open <title>"; not the preview's "Open the live
/// preview").
fn tile_count(h: &Harness<'static, GlassBoxApp>) -> usize {
    h.query_all_by_label_contains("Open ")
        .filter_map(|n| n.accesskit_node().label())
        .filter(|l| l.starts_with("Open ") && !l.starts_with("Open the live preview"))
        .count()
}

/// The overview shows every chat as a live tile (state, title, project, what it does, its last
/// calls, its research when recent); a click opens a chat; it fits narrow windows in fewer
/// columns and scrolls beyond three rows.
#[test]
fn overview_grid_at_desktop_and_narrow_sizes() {
    // It renders (snapshots): one graphics device at a time.
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    play_steps(&mut h, demo_steps(Scenario::Chats), 2);
    turn_on_chats(&mut h, 0..2, &[1], &[0]);
    h.get_by_label(crate::strip::OVERVIEW).click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().test_overview());
    let tiles = tile_count(&h);
    let st = h.state();
    let rows = st
        .test_chats()
        .list(st.test_model(), st.test_now_ms())
        .len();
    assert!(rows >= 5, "{rows}");
    assert_eq!(tiles, rows, "a tile per chat");
    // The chat that researched shows its latest step on its tile.
    let st = h.state();
    let now = st.test_now_ms();
    let researched = st
        .test_chats()
        .list(st.test_model(), now)
        .into_iter()
        .filter(|r| r.key.as_str().starts_with("demo-snapshot-chat-"))
        .filter_map(|r| {
            let m = st.test_chats().model_for(&r.key).unwrap_or(st.test_model());
            let mut cache = crate::overview::OverviewState::default();
            crate::overview::research_line(&mut cache, m, &r.key, now)
        })
        .count();
    assert_eq!(researched, 1, "one demo chat researches");
    save(&mut h, "overview_desktop_1440x900");
    for name in [
        "small_800x500",
        "tall_narrow_480x1000",
        "side_strip_360x900",
    ] {
        let shape = SHAPES.iter().find(|s| s.name == name).expect("shape");
        resize(&mut h, shape);
        assert!(tile_count(&h) >= 1, "{name}");
        save(&mut h, &format!("overview_{name}"));
    }
    resize(
        &mut h,
        SHAPES
            .iter()
            .find(|s| s.name == "desktop_1440x900")
            .expect("shape"),
    );
    // Twelve more chats: three rows show, the rest scroll.
    turn_on_chats(&mut h, 2..12, &[], &[]);
    h.get_by_label(crate::strip::OVERVIEW).click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().test_overview());
    let shown = tile_count(&h);
    assert!((9..15).contains(&shown), "{shown}");
    save(&mut h, "overview_15_chats_1440x900");
    // A click on a tile shows its chat and leaves the overview.
    h.get_by_label(&format!("Open {}", CHATS[4].0)).click();
    for _ in 0..3 {
        h.step();
    }
    assert!(!h.state().test_overview());
    assert_eq!(main_chat(&h), Some(chat_id(4)));
}

/// Each chat's chip and tile carry a small provider badge: "Claude", and "Claude · DeepSeek" for
/// a chat whose model runs on DeepSeek's API, whose Anthropic-priced cost is not shown.
#[test]
fn provider_badges_on_chips_and_tiles() {
    // It renders (snapshots): one graphics device at a time.
    let _gpu = gpu_lock();
    require_gpu!();
    use serde_json::json;
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..1, &[], &[0]);
    let ds = "chat-on-deepseek";
    for prompt in ["/glassbox on", "Total the March invoices"] {
        send_claude_hook(
            &h,
            ds,
            "billing",
            "UserPromptSubmit",
            json!({"prompt": prompt, "glassbox_backend": "DeepSeek"}),
        );
    }
    wait_ingest(&mut h);
    // Both report usage priced at Anthropic's rates.
    let now = h.state().test_now_ms();
    h.state()
        .test_send(usage_report(&chat_id(0), now, 0.42, "claude-opus-4-5"));
    h.state()
        .test_send(usage_report(ds, now, 0.42, "deepseek-chat"));
    wait_ingest(&mut h);
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(chips(&h).len(), 2, "{:?}", chips(&h));
    let st = h.state();
    let now = st.test_now_ms();
    let rows = st.test_chats().list(st.test_model(), now);
    let badge = |key: &str| {
        rows.iter()
            .find(|r| r.key.as_str() == key)
            .and_then(crate::chats::ChatRow::badge)
            .map(std::borrow::Cow::into_owned)
    };
    assert_eq!(badge(&chat_id(0)).as_deref(), Some("Claude"));
    assert_eq!(badge(ds).as_deref(), Some("Claude \u{b7} DeepSeek"));
    // The watch list remembers the backend.
    let entry = st.test_chats().gate().lock().watched().get(ds).cloned();
    assert_eq!(entry.and_then(|e| e.backend).as_deref(), Some("DeepSeek"));
    // The cost shows for the chat on Anthropic's API only.
    let cost = |key: &str| {
        let k = glassbox_core::event::SessionKey::new(key);
        crate::glance::build(st.test_model(), Some(&k), now).cost
    };
    assert!(cost(&chat_id(0)).is_some());
    assert_eq!(cost(ds), None);
    save(&mut h, "strip_provider_badges_1440x900");
    // Shown (it was turned on last): its header meter, timeline and tile give no cost either,
    // and the overview's total leaves it out.
    assert_eq!(main_chat(&h).as_deref(), Some(ds));
    h.get_by_label(crate::strip::OVERVIEW).click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().test_overview());
    save(&mut h, "overview_provider_badges_1440x900");
    // A pop-out's header carries it too.
    let key = glassbox_core::event::SessionKey::new(ds);
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::PopOut(key.clone()));
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().test_popouts().contains(&key));
    save(&mut h, "popout_provider_badge_1440x900");
}

/// A chat pops out into a window of its own (embedded as a window in tests): its own header and
/// view, its size remembered, pinned on top, popped back in, closed when the chat is turned off.
/// With a pop-out open the app still goes idle, and keys go to the view under the pointer.
#[test]
fn popout_window_embedded() {
    // It renders (snapshots): one graphics device at a time.
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..3, &[], &[1]);
    let key = glassbox_core::event::SessionKey::new(chat_id(1));
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::PopOut(key.clone()));
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().test_popouts().contains(&key));
    assert!(h.query_by_label(crate::popout::POP_IN_TIP).is_some());
    assert!(h.query_by_label(crate::popout::PIN_TIP).is_some());
    save(&mut h, "popout_default_1440x900");
    // The pop-out shows its own chat, whatever the main view shows.
    assert_eq!(
        h.state().test_popouts().list[0].view.session.as_ref(),
        Some(&key)
    );
    assert_ne!(main_chat(&h), Some(chat_id(1)));

    // Pinned: its builder asks to stay on top.
    h.get_by_label(crate::popout::PIN_TIP).click();
    for _ in 0..2 {
        h.step();
    }
    let p = &h.state().test_popouts().list[0];
    assert!(p.pinned);
    assert_eq!(
        p.builder().window_level,
        Some(egui::WindowLevel::AlwaysOnTop)
    );

    // Keys go to the view under the pointer: over the pop-out, its view's selection moves; the
    // main view's stays.
    let main_sel = format!(
        "toolu_{}_read",
        main_chat(&h).expect("a chat")[5..7]
            .parse::<usize>()
            .expect("n")
    );
    h.state_mut().test_main_view_mut().selected = Some(main_sel.clone());
    h.state_mut().test_popouts_mut().list[0].view.selected = Some("toolu_1_read".into());
    let pin = h.get_by_label(crate::popout::PIN_TIP).rect();
    h.hover_at(pin.center() + egui::vec2(-120.0, 200.0));
    h.step();
    h.key_press(egui::Key::J);
    for _ in 0..2 {
        h.step();
    }
    assert_eq!(
        h.state().test_popouts().list[0].view.selected.as_deref(),
        Some("toolu_1_test"),
        "j moved the pop-out's selection"
    );
    assert_eq!(
        h.state().test_selected(),
        Some(main_sel.as_str()),
        "not the main view's"
    );
    // Off the pop-out, over the main view: the main view's (Esc clears its selection; its chat
    // has one row, so j and k would not show a move).
    let (main_rect, _) = h.state().test_main_rect();
    let main_rect = main_rect.expect("the main view is drawn");
    h.hover_at(egui::pos2(main_rect.max.x - 40.0, main_rect.max.y - 40.0));
    h.step();
    h.key_press(egui::Key::K);
    h.key_press(egui::Key::Escape);
    for _ in 0..2 {
        h.step();
    }
    assert_eq!(
        h.state().test_popouts().list[0].view.selected.as_deref(),
        Some("toolu_1_test"),
        "not the pop-out's"
    );
    assert_eq!(
        h.state().test_selected(),
        None,
        "the main view's selection took the keys"
    );

    // Idle with a pop-out open, once its chat is done.
    send_claude_hook(
        &h,
        &chat_id(1),
        CHATS[1].1,
        "PostToolUse",
        serde_json::json!({"tool_name": "Bash", "tool_use_id": "toolu_1_test",
            "tool_input": {"command": "cargo test", "description": "Run the tests"},
            "tool_response": {"stdout": "ok", "stderr": "", "interrupted": false, "isImage": false}}),
    );
    send_claude_hook(
        &h,
        &chat_id(1),
        CHATS[1].1,
        "Stop",
        serde_json::json!({"stop_hook_active": false, "last_assistant_message": "Done."}),
    );
    wait_ingest(&mut h);
    settle_idle(&mut h, "a pop-out open");
    save(&mut h, "popout_idle_1440x900");

    // A replay played in the pop-out moves on, through its own chat's events.
    let (first, last) = {
        let m = h.state().test_chats().model_for(&key).expect("its model");
        (m.first_seq(), m.last_seq())
    };
    assert!(last > first + 1, "a few events to play");
    {
        let m = h
            .state()
            .test_chats()
            .model_for(&key)
            .expect("its model")
            .clone();
        let p = &mut h.state_mut().test_popouts_mut().list[0];
        p.view.timeline.start_replay(&m, first);
        p.view.timeline.playing = true;
        p.view.sync_replay(&m);
    }
    for _ in 0..6 {
        h.state_mut().test_skip_time(Duration::from_millis(250));
        h.step();
    }
    let t = &h.state().test_popouts().list[0].view.timeline;
    assert!(
        t.replay_seq.is_none_or(|s| s > first),
        "the replay played: {:?}",
        t.replay_seq
    );
    h.state_mut().test_popouts_mut().list[0].view.go_live();
    for _ in 0..2 {
        h.step();
    }

    // Pop back in: the window goes, the main view shows the chat.
    let had = h.state().test_popouts().size_for(&key);
    h.get_by_label(crate::popout::POP_IN_TIP).click();
    for _ in 0..3 {
        h.step();
    }
    assert!(!h.state().test_popouts().contains(&key));
    assert_eq!(main_chat(&h), Some(chat_id(1)));

    // Popped out again, it opens at the size it had; a chat turned off takes its window along.
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::PopOut(key.clone()));
    assert_eq!(
        h.state().test_popouts().list[0].builder().inner_size,
        Some(had),
        "opens at the size it had"
    );
    h.step();
    h.step();
    assert!(h.state().test_popouts().contains(&key));
    let embedded = h.state().test_popouts().size_for(&key);
    assert!((embedded - had).length() < 1.0, "{embedded:?}, had {had:?}");
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::UnwatchChat(key.clone()));
    wait_ingest(&mut h);
    for _ in 0..3 {
        h.step();
    }
    assert!(!h.state().test_popouts().contains(&key));
}

/// A tiny pop-out shows the micro tier, a short wide one the ticker; at most six open at once.
#[test]
fn popout_tiny_and_the_limit() {
    // It renders (snapshots): one graphics device at a time.
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    turn_on_chats(&mut h, 0..8, &[2], &[0]);
    let ctx = h.ctx.clone();
    let key = |i: usize| glassbox_core::event::SessionKey::new(chat_id(i));
    h.state_mut()
        .test_popouts_mut()
        .remember(&key(2), egui::vec2(190.0, 130.0));
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::PopOut(key(2)));
    for _ in 0..4 {
        h.step();
    }
    let p = &h.state().test_popouts().list[0];
    assert_eq!(
        p.view.tier,
        Some(crate::hud::Tier::Micro),
        "{:?}",
        p.view.tier
    );
    assert!(
        h.query_by_label_contains("Claude state: needs you")
            .is_some()
    );
    save(&mut h, "popout_tiny_micro_1440x900");
    // Too small for the header's buttons: its context menu has them.
    h.get_by_label_contains("Claude state: needs you")
        .click_secondary();
    for _ in 0..2 {
        h.step();
    }
    assert!(h.query_by_label(crate::popout::PIN_TIP).is_some());
    save(&mut h, "popout_tiny_menu_1440x900");
    h.get_by_label(crate::popout::POP_IN_TIP).click();
    for _ in 0..3 {
        h.step();
    }
    assert!(!h.state().test_popouts().contains(&key(2)));
    assert_eq!(main_chat(&h), Some(chat_id(2)));
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::PopOut(key(2)));
    for _ in 0..3 {
        h.step();
    }
    // A short, wide one: the ticker.
    h.state_mut()
        .test_popouts_mut()
        .remember(&key(0), egui::vec2(620.0, 96.0));
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::PopOut(key(0)));
    for _ in 0..4 {
        h.step();
    }
    let p = h
        .state()
        .test_popouts()
        .list
        .iter()
        .find(|p| p.key == key(0))
        .expect("popped out");
    assert_eq!(
        p.view.tier,
        Some(crate::hud::Tier::Ticker),
        "{:?}",
        p.view.tier
    );
    save(&mut h, "popout_short_ticker_1440x900");
    for i in [1, 3, 4, 5, 6] {
        h.state_mut()
            .test_apply(&ctx, crate::actions::UiAction::PopOut(key(i)));
    }
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(
        h.state().test_popouts().list.len(),
        crate::popout::MAX_POPOUTS
    );
    assert!(
        !h.state().test_popouts().contains(&key(6)),
        "the seventh waits"
    );
}

/// The research demo's steps, split before the `n`-th (0-based) `PreToolUse` of `tool`.
fn research_split(tool: &str, n: usize) -> (Vec<Step>, Vec<Step>) {
    let mut steps = demo_steps(Scenario::Research);
    let at = steps
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            s.envelope.payload["hook_event_name"] == "PreToolUse"
                && s.envelope.payload["tool_name"] == tool
        })
        .nth(n)
        .map(|(i, _)| i)
        .unwrap_or_else(|| panic!("the research demo has a {n}th {tool}"));
    let rest = steps.split_off(at + 1);
    (steps, rest)
}

/// The id of the research demo's failed page fetch.
fn failed_fetch_id(h: &Harness<'static, GlassBoxApp>) -> String {
    h.state()
        .test_model()
        .tool_calls()
        .iter()
        .find(|t| t.tool == "WebFetch" && t.ok == Some(false))
        .map(|t| t.id.clone())
        .expect("the research demo has a failed fetch")
}

/// Clicks the feed chip of the failed fetch ("Not found: show in Research", "404: …" with
/// plain-English errors off).
fn click_failed_chip(h: &mut Harness<'static, GlassBoxApp>) {
    let chip = h
        .query_all_by_label_contains("show in Research")
        .find(|n| {
            n.accesskit_node().label().is_some_and(|l| {
                l.starts_with("404")
                    || l.starts_with("failed")
                    || glassbox_core::friendly::Failure::ALL
                        .iter()
                        .any(|f| l.starts_with(&format!("{}:", f.label())))
            })
        })
        .expect("a failed fetch's chip in the feed");
    chip.click();
    for _ in 0..4 {
        h.step();
    }
}

/// The Research panel shows the failed fetch's card, whole, under its live line (so its tab
/// is the one showing and the list scrolled to it), and the card flashes.
fn assert_research_at_failed(h: &Harness<'static, GlassBoxApp>, what: &str) {
    let live = h
        .query_all_by_label_contains(" searches \u{b7} ")
        .next()
        .unwrap_or_else(|| panic!("{what}: the Research panel shows"))
        .rect();
    let card = h
        .query_all_by_label_contains("Couldn't read blog.example.net: ")
        .next()
        .unwrap_or_else(|| panic!("{what}: the failed fetch's card is on screen"))
        .rect();
    let bottom = h.ctx.content_rect().max.y;
    assert!(
        card.min.x >= live.min.x - 1.0
            && card.max.x <= live.max.x + 1.0
            && card.min.y >= live.max.y - 1.0
            && card.max.y <= bottom,
        "{what}: the card {card:?} is in the panel under {live:?}"
    );
    assert!(
        h.state()
            .test_research()
            .test_flashing()
            .is_some_and(|l| l.contains("blog.example.net")),
        "{what}: the card flashes"
    );
}

/// The Research panel: live (a search running, the spinner on the live line, its tab picked on
/// its own), then done at many window shapes; the sources view, an answer opened in full, and a
/// feed chip jumping to the failed fetch, also once another chat researched since. The HUD card
/// shows the research line while it runs.
#[test]
fn research_panel_renders() {
    let _gpu = gpu_lock();
    require_gpu!();
    let data = tempfile::tempdir().expect("tempdir");
    // Every chat is shown and the main view shows them all, so a second chat's research (a
    // Claude Code chat, not turned on) reaches the same view.
    let settings = Settings {
        chats: crate::settings::ChatsSetting::Every,
        ..Settings::default()
    };
    let mut h = make_harness_with(1440.0, 900.0, 1.0, data.path(), settings);
    let (head, rest) = research_split("WebSearch", 1);
    play_steps(&mut h, head, 2);
    // Past the tab's dwell: the Research tab follows the newer research on its own.
    h.state_mut()
        .test_skip_time(Duration::from_millis(crate::chrome::MIN_DWELL_MS + 100));
    for _ in 0..3 {
        h.step();
    }
    save(&mut h, "research_running_1440x900");
    // The live line: the running search, and the counts so far.
    assert!(
        h.query_all_by_label_contains("Searching \"requestAnimationFrame")
            .any(|n| {
                let node = n.accesskit_node();
                let text = format!("{:?} {:?}", node.label(), node.value());
                text.contains("2 searches")
            }),
        "the live line names the running search"
    );
    // The HUD card: the research line over the tool rows.
    enter_hud(&mut h);
    hover_expand(&mut h);
    save(&mut h, "research_hud_expanded");
    h.event(egui::Event::PointerGone);
    h.state_mut().test_set_hud(false);
    for _ in 0..4 {
        h.step();
    }
    resize(&mut h, shape("desktop_1440x900"));

    play_steps(&mut h, rest, 2);
    save(&mut h, "research_desktop_1440x900");
    // The side strip keeps the panel behind a tab with the feed: a chip's action brings it
    // forward on its own, at the step.
    resize(&mut h, shape("side_strip_360x900"));
    let failed = failed_fetch_id(&h);
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, crate::actions::UiAction::ShowResearch(failed));
    for _ in 0..4 {
        h.step();
    }
    assert_research_at_failed(&h, "side strip");
    save(&mut h, "research_side_strip_360x900");
    for name in [
        "tiny_320x240",
        "4k_hidpi_3840x2160_x2",
        "tall_narrow_480x1000",
    ] {
        let s = shape(name);
        resize(&mut h, s);
        // Narrow windows keep the panel behind a tab: show it.
        let ctx = h.ctx.clone();
        h.state_mut().test_apply(
            &ctx,
            crate::actions::UiAction::FocusPanel(glassbox_core::layout::PanelId::Research),
        );
        for _ in 0..4 {
            h.step();
        }
        save(&mut h, &format!("research_{name}"));
    }
    resize(&mut h, shape("desktop_1440x900"));

    // The sources, then back to the trail.
    h.get_by_label("Sources").click();
    for _ in 0..4 {
        h.step();
    }
    save(&mut h, "research_sources");
    h.query_all_by_label("docs.example.org")
        .next()
        .expect("the source row")
        .click();
    for _ in 0..4 {
        h.step();
    }
    save(&mut h, "research_sources_open");
    h.get_by_label("Trail").click();
    for _ in 0..4 {
        h.step();
    }

    // A feed chip jumps to its step: the failed fetch.
    click_failed_chip(&mut h);
    assert_research_at_failed(&h, "desktop");
    save(&mut h, "research_failed_fetch");
    for _ in 0..6 {
        h.step();
    }

    // An answer opened in full (a card's, in the right column; not the feed's reply).
    let research_x = h.ctx.content_rect().center().x + 200.0;
    h.query_all_by_label("Show more")
        .find(|n| n.rect().min.x > research_x)
        .expect("a folded answer in the Research panel")
        .click();
    for _ in 0..4 {
        h.step();
    }
    assert!(
        h.query_all_by_label("Show less")
            .any(|n| n.rect().min.x > research_x),
        "the answer opened"
    );
    save(&mut h, "research_expanded_answer");

    // Another chat searches after: the view of every chat follows it, naming it on the live
    // line. A chip of the first chat brings that chat's trail back, at the step.
    let t0 = h
        .state()
        .test_model()
        .ts_span()
        .map_or_else(glassbox_core::now_ms, |(_, last)| last)
        + 1_000;
    let call = serde_json::json!({"tool_name": "WebSearch", "tool_use_id": "other-s1",
        "tool_input": {"query": "parser error recovery"}});
    send_hook(&h, "other-chat", "PreToolUse", call.clone(), t0);
    let mut end = call;
    end["tool_response"] = serde_json::json!({"query": "parser error recovery",
        "durationSeconds": 1.2,
        "results": [{"tool_use_id": "x", "content": [
            {"title": "Error recovery in parsers", "url": "https://notes.example.com/recovery"}]},
            "Skip to a known token and carry on."]});
    send_hook(&h, "other-chat", "PostToolUse", end, t0 + 1_200);
    wait_ingest(&mut h);
    for _ in 0..6 {
        h.step();
    }
    assert!(
        h.query_all_by_label_contains("Searched \"parser error recovery\" \u{b7} in parser")
            .next()
            .is_some(),
        "the Research panel follows the chat that researched last, and names it"
    );
    click_failed_chip(&mut h);
    assert_research_at_failed(&h, "another chat's chip");
    save(&mut h, "research_chip_other_chat");
    // Done, the panel asks for no frames.
    settle_idle(&mut h, "research panel");
}

/// Sets whether the main window has focus (kittest leaves it unknown, which reads as "away").
fn set_focused(h: &mut Harness<'static, GlassBoxApp>, on: bool) {
    if let Some(v) = h.input_mut().viewports.get_mut(&egui::ViewportId::ROOT) {
        v.focused = Some(on);
    }
}

/// The tray costs nothing while quiet: no frames are asked for. Its menu then flips
/// auto-watch (which the gate follows at once, and which is saved) and zen mode, and mirrors
/// the settings back, whoever changed them.
#[test]
fn a_quiet_tray_costs_no_frames_and_its_menu_mirrors_the_settings() {
    use crate::tray::{Tray, TrayAction, TrayState};
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness_no_gpu(data.path());
    let (tray, tx) = Tray::fake(TrayState::default());
    h.state_mut().test_set_tray(tray);
    assert!(h.run_ok().is_some(), "the app settles");
    for _ in 0..3 {
        h.step();
        assert_eq!(
            h.state().test_pending_frame(),
            None,
            "a quiet tray wants no frame"
        );
    }

    tx.send(TrayAction::ToggleAutoWatch).unwrap();
    h.step();
    assert!(h.state().test_settings().auto_watch_new);
    assert!(
        h.state().test_auto_watch(),
        "new chats are turned on from now"
    );
    assert!(h.state().test_settings_dirty(), "saved to config.toml");
    assert!(h.state().test_tray_shown().auto_watch);

    tx.send(TrayAction::ToggleZen).unwrap();
    h.step();
    assert!(h.state().test_settings().zen);
    assert!(h.state().test_tray_shown().zen);

    // Changed elsewhere (the settings window, config.toml): the menu follows.
    h.state_mut().test_settings_mut().auto_watch_new = false;
    h.step();
    assert!(!h.state().test_tray_shown().auto_watch);
    assert!(!h.state().test_auto_watch());
}

/// A shown chat that starts to wait on the user while GlassBox is in the background raises one
/// notification (its name and "Needs you") and the chime; the chat GlassBox shows in its
/// focused window raises none.
#[test]
fn a_chat_that_needs_you_notifies_unless_it_is_in_front() {
    use crate::desktop::fake::Call;
    use serde_json::json;
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    let (desk, log) = crate::desktop::fake::desktop();
    h.state_mut().test_set_desktop(desk);
    set_focused(&mut h, false);
    turn_on_chats(&mut h, 0..2, &[], &[0, 1]);
    assert!(
        log.borrow().calls.is_empty(),
        "turning chats on is not news"
    );

    let ask = |h: &mut Harness<'static, GlassBoxApp>, i: usize| {
        let input = json!({"command": "git push --force", "description": "Push"});
        send_claude_hook(
            h,
            &chat_id(i),
            CHATS[i].1,
            "PermissionRequest",
            json!({"tool_name": "Bash", "tool_input": input, "permission_suggestions": []}),
        );
        wait_ingest(h);
        for _ in 0..3 {
            h.step();
        }
    };
    ask(&mut h, 0);
    let calls = log.borrow().calls.clone();
    assert_eq!(calls.len(), 2, "{calls:?}");
    let Call::Toast(text, _) = &calls[0] else {
        panic!("a notification first: {calls:?}");
    };
    assert_eq!(text.body, "Needs you");
    // Its agent and folder, never its prompt (Notification Center keeps a history).
    assert_eq!(
        text.title, "Claude Code in parser",
        "the chat's name, nothing else"
    );
    assert!(!text.title.contains(CHATS[0].0));
    assert!(matches!(calls[1], Call::Chime(_)));

    // In front: the focused main window shows chat 1 (the last turned on).
    log.borrow_mut().calls.clear();
    set_focused(&mut h, true);
    h.step();
    ask(&mut h, 1);
    assert!(log.borrow().calls.is_empty(), "{:?}", log.borrow().calls);
}
