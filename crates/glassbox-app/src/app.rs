//! The eframe application: state, per-frame logic and panel placement.
//!
//! Panels, bars, toasts and the settings window live in their own modules; this one owns the
//! state, drains events, applies deferred [`UiAction`]s and drives the single animation clock
//! ([`AnimClock`]) that decides when the next frame happens.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use egui::{
    Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Vec2, ViewportCommand, WindowLevel,
    pos2, vec2,
};
use glassbox_core::event::{Level, Origin, SessionKey};
use glassbox_core::ipc::{IpcServer, ServerStats};
use glassbox_core::layout::{self, LayoutInput, Orientation, PanelId};
use glassbox_core::loopwatch::{LoopKind, ProblemIndex, Thresholds};
use glassbox_core::model::{
    DEFAULT_CAPACITY, DONE_FADES_AFTER_MS, IMPLICIT_SETTLE_MS, Model, RunKind,
};
use glassbox_core::normalize::truncate_chars;
use glassbox_viewport::Viewport;

use crate::actions::UiAction;
use crate::activity::ActivityView;
use crate::attention::{self, Ladder};
use crate::code_panel::CodeView;
use crate::glance::{self, Glance, TitleTracker};
use crate::header::{HeaderInfo, header_ui};
use crate::hotkeys::{HotkeyAction, Hotkeys};
use crate::hud::{self, HudOut, Tier};
use crate::ingest::{Ingest, MAX_DRAIN_PER_FRAME, UiMsg, Waker};
use crate::inspector::{DockMode, Inspector};
use crate::motion::{self, AnimClock, Class, FrameCtx, OsMotionPref};
use crate::onboarding::{self, OnboardingInputs};
use crate::otel::OtelReceiver;
use crate::panels::{self, Timeline};
use crate::preview::{PreviewServer, guess_entry};
use crate::settings::{QualitySetting, ReduceMotionSetting, Settings};
use crate::settings_ui::{
    SettingsAction, SettingsCx, SettingsSection, SettingsUiState, UsageReceiver,
};
use crate::status::{StatusBar, StatusCx};
use crate::toasts::{NoticeAction, Toasts};
use crate::{scene_panel, theme};

/// The live dot turns idle after this long without events.
pub const LIVE_WINDOW: Duration = Duration::from_secs(5);
/// Settings are written this long after the last change (slider drags).
const SAVE_DEBOUNCE: Duration = Duration::from_millis(600);
/// Logical width (points) above which a one-time hint suggests zooming the UI.
const ZOOM_HINT_WIDTH: f32 = 2800.0;
/// The zoom the hint suggests.
const ZOOM_HINT_SCALE: f32 = 1.25;
/// One keyboard zoom step.
const ZOOM_STEP: f32 = 0.1;
/// How long a clear can be undone at least: as long as its toast's own timer, plus a moment so
/// the button never outlives the copy. A toast held on screen (hovered, or waiting behind "+N
/// more" or a dialog) keeps the copy until it goes, for up to [`UNDO_CLEAR_MAX_FOR`].
const UNDO_CLEAR_FOR: Duration = motion::NOTICE_TTL.saturating_add(Duration::from_millis(250));
/// How long a clear can be undone at most: a toast whose timer stays paused (waiting while the
/// window shows no toasts, as in HUD mode) then goes with the copy, which can be large.
const UNDO_CLEAR_MAX_FOR: Duration = Duration::from_secs(60);
/// Largest model (event log plus file contents) a clear keeps a copy of for undo; clearing a
/// bigger one asks first instead.
const UNDO_CLEAR_MAX_BYTES: usize = 24 * 1024 * 1024;
/// Width of the attention glow's edge stroke around the window.
const GLOW_STROKE: f32 = 2.5;
/// The attention glow's soft inner falloff, in 2px rings.
const GLOW_RINGS: u8 = 6;
/// The window's size when it first opens (and when it leaves a HUD it started in).
pub const DEFAULT_INNER_SIZE: Vec2 = vec2(1280.0, 760.0);
/// The smallest window the user can make (outside HUD mode): small enough to reach the micro and
/// ticker glance tiers (see [`hud::choose_tier`]).
pub const MIN_INNER_SIZE: Vec2 = vec2(120.0, 64.0);
/// The smallest size the window gets back when it leaves HUD mode.
const RESTORE_MIN_SIZE: Vec2 = vec2(360.0, 260.0);
/// Width of the draggable seam left of the docked inspector.
const SEAM_W: f32 = 6.0;
/// Height of the grip line painted on the hovered inspector seam.
const SEAM_GRIP_H: f32 = 48.0;
/// A HUD drag ends when the window has not moved for this long (where the button's release
/// cannot be read: the OS move loop may swallow it).
const DRAG_SETTLE: Duration = Duration::from_millis(150);
/// The smallest window in HUD mode (below the capsule, so the capsule's size always applies).
const HUD_MIN_INNER_SIZE: Vec2 = vec2(120.0, 40.0);

/// Where the window was before it became the HUD, to go back there when it leaves.
#[derive(Clone, Copy, Debug)]
struct RestoreGeom {
    /// Outer position (unknown on some platforms).
    pos: Option<Pos2>,
    /// Inner size.
    size: Vec2,
}

/// A HUD drag in progress (the OS moves the window).
#[derive(Clone, Copy, Debug)]
struct HudDrag {
    /// When the drag started.
    started: Instant,
    /// The window's outer rect when last seen, and since when it has not moved.
    last_outer: Option<Rect>,
    still_since: Instant,
}

/// The monitor the HUD docks on: its work area in global points, and whether that is really
/// where it is (else only its size is known, and the area is assumed at the origin).
#[derive(Clone, Copy, Debug, PartialEq)]
struct HudArea {
    rect: Rect,
    origin_known: bool,
}

/// Startup options resolved by `main`.
pub struct StartOptions {
    /// Loaded settings (with command-line overrides applied where they persist).
    pub settings: Settings,
    /// Where settings are saved.
    pub settings_path: PathBuf,
    /// Start in HUD mode.
    pub hud: bool,
    /// Start pinned.
    pub pinned: bool,
    /// Viewport quality for this run.
    pub quality: QualitySetting,
    /// The bound IPC server (or the bind error).
    pub ipc: Result<IpcServer, String>,
    /// The swapchain supports per-pixel transparency (false on OpenGL: HUD uses window alpha).
    pub transparent_surface: bool,
    /// Headless rendering (snapshot tests): no global hotkeys, never opens a browser, never
    /// writes settings, no IPC status errors.
    pub headless: bool,
}

/// IPC status for the header/status bar.
struct IpcStatus {
    endpoint: String,
    stats: Option<Arc<ServerStats>>,
    error: Option<String>,
}

/// Rolling FPS / events-per-second / memory counters.
struct FrameStats {
    frames: VecDeque<Instant>,
    events: VecDeque<(Instant, usize)>,
    ram: Option<usize>,
    ram_at: Option<Instant>,
}

impl FrameStats {
    fn new() -> Self {
        Self {
            frames: VecDeque::with_capacity(128),
            events: VecDeque::with_capacity(64),
            ram: None,
            ram_at: None,
        }
    }

    fn frame(&mut self, now: Instant) {
        self.frames.push_back(now);
        while self.frames.len() > 240
            || self
                .frames
                .front()
                .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(1))
        {
            self.frames.pop_front();
        }
        if self
            .ram_at
            .is_none_or(|t| now.duration_since(t) > Duration::from_secs(2))
        {
            self.ram = memory_stats::memory_stats().map(|m| m.physical_mem);
            self.ram_at = Some(now);
        }
    }

    fn events(&mut self, now: Instant, n: usize) {
        if n > 0 {
            self.events.push_back((now, n));
        }
        while self.events.len() > 256
            || self
                .events
                .front()
                .is_some_and(|(t, _)| now.duration_since(*t) > Duration::from_secs(1))
        {
            self.events.pop_front();
        }
    }

    fn fps(&self) -> usize {
        self.frames.len()
    }

    fn events_per_sec(&self, now: Instant) -> usize {
        self.events
            .iter()
            .filter(|(t, _)| now.duration_since(*t) <= Duration::from_secs(1))
            .map(|(_, n)| n)
            .sum()
    }
}

/// What a clear removed, kept for [`UNDO_CLEAR_FOR`] and while its toast offers Undo (up to
/// [`UNDO_CLEAR_MAX_FOR`]): the events and the view onto them.
struct ClearUndo {
    model: Box<Model>,
    session_filter: Option<SessionKey>,
    selected: Option<String>,
    files_selected: Option<String>,
    at: Instant,
}

/// The GlassBox app.
pub struct GlassBoxApp {
    model: Model,
    ingest: Ingest,
    ipc: IpcStatus,
    settings: Settings,
    settings_path: PathBuf,
    settings_dirty: Option<Instant>,
    read_files: Arc<AtomicBool>,
    hud: bool,
    pinned: bool,
    quality: QualitySetting,
    transparent_surface: bool,
    headless: bool,
    window_alpha: crate::window_alpha::WindowAlpha,
    viewport: Option<Viewport>,
    gpu_name: String,
    hotkeys: Hotkeys,
    wake: Waker,
    wake_pending: Arc<AtomicBool>,
    preview: Option<PreviewServer>,
    last_preview_gen: u64,
    otel: Option<OtelReceiver>,
    /// Why the usage receiver could not start.
    otel_error: Option<String>,
    session_filter: Option<SessionKey>,
    code: CodeView,
    activity: ActivityView,
    tabs: crate::chrome::Tabs,
    files_selected: Option<String>,
    timeline: Timeline,
    replay_cache: Option<(u64, Model)>,
    stats: FrameStats,
    toasts: Toasts,
    status: StatusBar,
    settings_ui: SettingsUiState,
    /// The selected tool call id.
    selected: Option<String>,
    /// The inspector of the selected call.
    inspector: Inspector,
    /// The selection the inspector last showed in place of the feed (a new one brings the feed's
    /// slot forward).
    drilled: Option<String>,
    /// A panel to bring forward in its slot on the next layout.
    focus_panel: Option<PanelId>,
    clock: AnimClock,
    os_motion: OsMotionPref,
    /// Reduce Motion as last applied to egui's style.
    reduce_applied: Option<bool>,
    /// UI zoom as last handed to egui.
    zoom_applied: f32,
    prev_orientation: Option<Orientation>,
    last_event_at: Option<Instant>,
    last_frame_at: Option<Instant>,
    /// What Claude is doing now (live, not the replay), as of the last frame.
    glance: Glance,
    /// Problems and loops of the live model (recomputed only when it changes).
    problems: ProblemIndex,
    /// The loop last alerted about, and loops the user dismissed.
    loop_alerted: Option<u64>,
    dismissed_loops: HashSet<u64>,
    /// The window title as last sent.
    title: TitleTracker,
    /// The window and taskbar icon (the state badge).
    icon: attention::WindowIcon,
    ladder: Ladder,
    /// The attention glow to paint, from the ladder's last step.
    glow: Option<(Color32, f32)>,
    /// Mouse passthrough (HUD click-through) as last sent to the window.
    passthrough: bool,
    /// The tier shown last frame, and the crossfade's direction (flipped on every tier change).
    tier: Option<Tier>,
    tier_flip: bool,
    /// HUD mode as last applied to the window (decorations, level, size).
    hud_applied: bool,
    /// Where the window was before HUD mode.
    restore_geom: Option<RestoreGeom>,
    /// The HUD window's size and position as last sent.
    hud_geom_sent: Option<(Vec2, Option<Pos2>)>,
    /// The HUD card is expanded (the pointer rested on the capsule).
    hud_expanded: bool,
    /// Since when the pointer is over the HUD, and when it left the expanded card.
    hud_hover_since: Option<Instant>,
    hud_left_at: Option<Instant>,
    /// The HUD is being dragged by its grip (the OS moves the window).
    hud_drag: Option<HudDrag>,
    /// The HUD stays where the user dropped it: the monitor's position is unknown, so it cannot
    /// snap to a corner.
    hud_free: bool,
    /// The work area of the window's monitor in physical pixels, where the platform says.
    work_area_px: Option<Rect>,
    /// The state the replay shows (it sizes the HUD while replaying).
    replay_kind: Option<RunKind>,
    /// The newest warning raised while in HUD mode (the HUD has no toasts), until the expanded
    /// card has shown it.
    hud_notice: Option<(String, Level)>,
    /// The expanded card is showing `hud_notice` (it is read once the card collapses).
    hud_notice_seen: bool,
    /// The HUD's opacity as a window alpha (255 outside HUD mode), from its state.
    hud_alpha: u8,
    /// The window alpha as last applied, and whether it must be applied again (the window's
    /// layered style may have changed).
    alpha_applied: Option<Option<u8>>,
    alpha_stale: bool,
    /// The last clear, undoable for a few seconds.
    undo: Option<ClearUndo>,
    /// Largest model whose clear can be undone (see [`UNDO_CLEAR_MAX_BYTES`]).
    undo_limit: usize,
    /// The "clear everything?" dialog is open.
    clear_confirm: bool,
    /// egui pass in which the dialog opened: an Enter of that pass (one that activated the
    /// menu item or button that opened it) does not confirm it.
    clear_opened_pass: u64,
    /// Onboarding drew last frame (it keeps drawing while it fades out).
    onboarding_live: bool,
    /// Test hook: how far the app's clock runs ahead of the real one.
    #[cfg(test)]
    test_skew: Duration,
    /// Test hook: the window commands sent for the HUD (there is no real window in tests).
    #[cfg(test)]
    test_commands: Vec<ViewportCommand>,
    /// Test hook: the monitor work area to report, in points (tests have no monitor).
    #[cfg(test)]
    test_monitor: Option<Rect>,
    /// Test hook: the window's outer rect to report (tests have no window).
    #[cfg(test)]
    test_outer: Option<Rect>,
}

impl GlassBoxApp {
    /// Builds the app inside the eframe creator (on the main thread).
    pub fn new(cc: &eframe::CreationContext<'_>, opts: StartOptions) -> GlassBoxApp {
        let ctx = cc.egui_ctx.clone();
        theme::apply(&ctx);
        // Zoom shortcuts are handled (and persisted) by the app.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let ui_scale = Settings::clamp_ui_scale(opts.settings.ui_scale);
        if (ctx.zoom_factor() - ui_scale).abs() > f32::EPSILON {
            ctx.set_zoom_factor(ui_scale);
        }
        // Coalesce wake-ups: producers may deliver thousands of envelopes per second, but one
        // pending repaint request is enough (the flag is cleared at the start of each frame,
        // before draining, so no wake-up is lost).
        let wake_pending = Arc::new(AtomicBool::new(false));
        let wake_ctx = ctx.clone();
        let pending = Arc::clone(&wake_pending);
        let wake: Waker = Arc::new(move || {
            if !pending.swap(true, Ordering::AcqRel) {
                wake_ctx.request_repaint();
            }
        });

        let read_files = Arc::new(AtomicBool::new(opts.settings.read_files_from_disk));
        let ingest = Ingest::spawn(Arc::clone(&read_files), Arc::clone(&wake));

        let ipc = match opts.ipc {
            Ok(server) => {
                let endpoint = server.endpoint().to_string();
                let stats = server.stats();
                let w = Arc::clone(&wake);
                match server.spawn(ingest.envelopes.clone(), move || w()) {
                    Ok(_) => IpcStatus {
                        endpoint,
                        stats: Some(stats),
                        error: None,
                    },
                    Err(e) => IpcStatus {
                        endpoint,
                        stats: None,
                        error: Some(format!("IPC thread failed: {e}")),
                    },
                }
            }
            Err(e) => IpcStatus {
                endpoint: glassbox_core::paths::ipc_endpoint().to_string(),
                stats: None,
                error: (!opts.headless).then_some(e),
            },
        };

        let (viewport, gpu_name) = match cc.wgpu_render_state.as_ref() {
            Some(rs) => {
                let vp = Viewport::new(rs);
                let name = vp.gpu_name().to_string();
                (Some(vp), name)
            }
            None => (None, "no GPU render state".to_string()),
        };

        let hotkeys = if opts.headless {
            Hotkeys::disabled()
        } else {
            Hotkeys::register(Arc::clone(&wake))
        };
        let mut toasts = Toasts::default();
        for e in &hotkeys.errors {
            let text = format!("hotkey: {e}");
            log::warn!("{text}");
            toasts.push(text, Level::Warning, Some(NoticeAction::ChangeShortcut));
        }

        let mut app = GlassBoxApp {
            model: Model::new(DEFAULT_CAPACITY),
            ingest,
            ipc,
            code: CodeView::new(opts.settings.follow_newest_file),
            settings: opts.settings,
            settings_path: opts.settings_path,
            settings_dirty: None,
            read_files,
            hud: false,
            pinned: opts.pinned,
            quality: opts.quality,
            transparent_surface: opts.transparent_surface,
            headless: opts.headless,
            window_alpha: crate::window_alpha::WindowAlpha::default(),
            viewport,
            gpu_name,
            hotkeys,
            wake,
            wake_pending,
            preview: None,
            last_preview_gen: 0,
            otel: None,
            otel_error: None,
            session_filter: None,
            activity: ActivityView::default(),
            tabs: crate::chrome::Tabs::default(),
            files_selected: None,
            timeline: Timeline::default(),
            replay_cache: None,
            stats: FrameStats::new(),
            toasts,
            status: StatusBar::default(),
            settings_ui: SettingsUiState::default(),
            selected: None,
            inspector: Inspector::default(),
            drilled: None,
            focus_panel: None,
            clock: AnimClock::new(Instant::now(), glassbox_core::now_ms()),
            os_motion: OsMotionPref::default(),
            reduce_applied: None,
            zoom_applied: ui_scale,
            prev_orientation: None,
            last_event_at: None,
            last_frame_at: None,
            glance: glance::build(&Model::new(1), None, 0),
            problems: ProblemIndex::new(),
            loop_alerted: None,
            dismissed_loops: HashSet::new(),
            title: TitleTracker::default(),
            icon: attention::WindowIcon::default(),
            ladder: Ladder::default(),
            glow: None,
            passthrough: false,
            tier: None,
            tier_flip: false,
            hud_applied: false,
            restore_geom: None,
            hud_geom_sent: None,
            hud_expanded: false,
            hud_hover_since: None,
            hud_left_at: None,
            hud_drag: None,
            hud_free: false,
            work_area_px: None,
            replay_kind: None,
            hud_notice: None,
            hud_notice_seen: false,
            hud_alpha: u8::MAX,
            alpha_applied: None,
            alpha_stale: false,
            undo: None,
            undo_limit: UNDO_CLEAR_MAX_BYTES,
            clear_confirm: false,
            clear_opened_pass: 0,
            onboarding_live: false,
            #[cfg(test)]
            test_skew: Duration::ZERO,
            #[cfg(test)]
            test_commands: Vec::new(),
            #[cfg(test)]
            test_monitor: None,
            #[cfg(test)]
            test_outer: None,
        };
        if app.settings.usage_receiver_enabled {
            app.set_usage_receiver(true);
        }
        if opts.hud {
            app.set_hud(&ctx, true);
        } else if app.pinned {
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop));
        }
        app
    }

    /// The time now: monotonic, and the wall clock in Unix ms (tests can run it ahead).
    fn now(&self) -> (Instant, u64) {
        let (now, now_ms) = (Instant::now(), glassbox_core::now_ms());
        #[cfg(test)]
        let (now, now_ms) = (
            now + self.test_skew,
            now_ms.saturating_add(u64::try_from(self.test_skew.as_millis()).unwrap_or(u64::MAX)),
        );
        (now, now_ms)
    }

    /// Answers a click with a short info toast (and logs it).
    fn reply(&mut self, text: impl Into<String>) {
        let text = text.into();
        log::info!("{text}");
        let now = self.now().0;
        self.toasts.reply_at(now, text);
    }

    /// Logs a notice and shows it (as a toast, or in the status bar for plain info).
    fn notice(&mut self, text: impl Into<String>, level: Level, action: Option<NoticeAction>) {
        let text = text.into();
        match level {
            Level::Error => log::error!("{text}"),
            Level::Warning => log::warn!("{text}"),
            _ => log::info!("{text}"),
        }
        // The HUD and the tiny tiers have no toasts: they mark the newest warning instead.
        let no_toasts = self.hud
            || self
                .tier
                .is_some_and(|t| matches!(t, Tier::Micro | Tier::Ticker));
        if no_toasts && matches!(level, Level::Warning | Level::Error) {
            self.hud_notice = Some((text.clone(), level));
            self.hud_notice_seen = false;
        }
        // On the app's clock, which the toasts' timers and the undo of a clear are checked on.
        let (now, _) = self.now();
        self.toasts.push_at(now, text, level, action);
    }

    fn mark_settings_dirty(&mut self) {
        self.settings_dirty = Some(Instant::now());
    }

    fn save_settings_now(&mut self) {
        self.settings_dirty = None;
        if self.headless {
            return;
        }
        if let Err(e) = self.settings.save(&self.settings_path) {
            self.notice(format!("cannot save settings: {e}"), Level::Warning, None);
        }
    }

    /// Sends a window command (recorded in tests, which have no window).
    fn send(&mut self, ctx: &egui::Context, cmd: ViewportCommand) {
        #[cfg(test)]
        self.test_commands.push(cmd.clone());
        ctx.send_viewport_cmd(cmd);
    }

    /// Enters or leaves the HUD capsule; the window follows at once (see [`Self::sync_hud`]).
    fn set_hud(&mut self, ctx: &egui::Context, on: bool) {
        self.hud = on;
        self.sync_hud(ctx);
        if on && self.settings.hud_click_through && !self.hotkeys.hud_escape_available() {
            self.notice(
                "HUD without click-through: the Ctrl+Alt+H hotkey is unavailable, so the window stays clickable",
                Level::Warning,
                Some(NoticeAction::ChangeShortcut),
            );
        }
        self.sync_passthrough(ctx);
    }

    /// The monitor the HUD docks on: the work area of the window's monitor where the platform
    /// reports it (Windows: that monitor, less the taskbar), else the monitor's size, assumed at
    /// the origin (see [`HudArea`]). Wayland reports neither a position nor honours one, so
    /// there the HUD stays where the compositor puts it.
    fn hud_area(&self, ctx: &egui::Context) -> Option<HudArea> {
        #[cfg(test)]
        if let Some(rect) = self.test_monitor {
            return Some(HudArea {
                rect,
                origin_known: true,
            });
        }
        let ppp = ctx.pixels_per_point();
        if let Some(px) = self.work_area_px
            && ppp > 0.0
        {
            return Some(HudArea {
                rect: px / ppp,
                origin_known: true,
            });
        }
        ctx.input(|i| i.viewport().monitor_size)
            .filter(|m| m.x >= 1.0 && m.y >= 1.0)
            .map(|m| HudArea {
                rect: Rect::from_min_size(Pos2::ZERO, m),
                origin_known: false,
            })
    }

    /// The window's outer rect in global points, when the platform reports it.
    fn outer_rect(&self, ctx: &egui::Context) -> Option<Rect> {
        #[cfg(test)]
        if self.test_outer.is_some() {
            return self.test_outer;
        }
        ctx.input(|i| i.viewport().outer_rect)
    }

    /// What the glance tiers mark on their state glyph: no connection, or the newest warning
    /// raised while they showed (they have no toasts or status bar).
    fn tier_alert(&self) -> Option<(String, Color32)> {
        if let Some(e) = &self.ipc.error {
            return Some((format!("Not connected: {e}"), theme::WARN));
        }
        self.hud_notice.as_ref().map(|(text, level)| {
            let color = if matches!(level, Level::Error) {
                theme::ERR
            } else {
                theme::WARN
            };
            (text.clone(), color)
        })
    }

    /// A dialog is open that a capsule-sized window would clip.
    fn dialog_open(&self) -> bool {
        self.clear_confirm || self.settings_ui.open
    }

    /// The state the HUD shows: the replay's while replaying, else the live one.
    fn hud_kind(&self) -> RunKind {
        self.replay_kind.unwrap_or_else(|| self.glance.shown_kind())
    }

    /// The HUD window's size now: the capsule or the card, or room for an open dialog.
    fn hud_window_size(&self) -> Vec2 {
        let size = hud::hud_size(self.hud_kind(), self.hud_expanded);
        if self.dialog_open() {
            size.max(hud::DIALOG_SIZE)
        } else {
            size
        }
    }

    /// Makes the window match HUD mode. Entering saves where the window was, drops its
    /// decorations and keeps it on top; while in HUD mode the window is the capsule (or the
    /// expanded card, or room for a dialog), docked at the settings' corner of its monitor,
    /// resized only when its size or place changes. Leaving restores the window as it was.
    fn sync_hud(&mut self, ctx: &egui::Context) {
        if self.hud != self.hud_applied {
            self.hud_applied = self.hud;
            self.hud_geom_sent = None;
            self.hud_expanded = false;
            self.hud_hover_since = None;
            self.hud_left_at = None;
            self.hud_drag = None;
            self.hud_free = false;
            self.hud_notice = None;
            self.hud_notice_seen = false;
            self.alpha_stale = true;
            if self.hud {
                let (inner, fullscreen, maximized) = ctx.input(|i| {
                    let v = i.viewport();
                    (
                        v.inner_rect,
                        v.fullscreen.unwrap_or(false),
                        v.maximized.unwrap_or(false),
                    )
                });
                let outer = self.outer_rect(ctx);
                self.restore_geom = inner.or(outer).map(|r| RestoreGeom {
                    pos: outer.map(|o| o.min),
                    size: r.size(),
                });
                // Where the monitor is is unknown and the window is not on the one assumed: keep
                // it where it is rather than send it to another monitor.
                self.hud_free = self.hud_area(ctx).is_some_and(|a| {
                    !a.origin_known && outer.is_some_and(|o| !a.rect.contains(o.center()))
                });
                if fullscreen {
                    self.send(ctx, ViewportCommand::Fullscreen(false));
                }
                if maximized {
                    self.send(ctx, ViewportCommand::Maximized(false));
                }
                self.send(ctx, ViewportCommand::Decorations(false));
                self.send(ctx, ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop));
                self.send(ctx, ViewportCommand::MinInnerSize(HUD_MIN_INNER_SIZE));
            } else {
                self.send(ctx, ViewportCommand::Decorations(true));
                let level = if self.pinned {
                    WindowLevel::AlwaysOnTop
                } else {
                    WindowLevel::Normal
                };
                self.send(ctx, ViewportCommand::WindowLevel(level));
                self.send(ctx, ViewportCommand::MinInnerSize(MIN_INNER_SIZE));
                let geom = self.restore_geom.take();
                let size = geom.map_or(DEFAULT_INNER_SIZE, |g| g.size.max(RESTORE_MIN_SIZE));
                self.send(ctx, ViewportCommand::InnerSize(size));
                if let Some(p) = geom.and_then(|g| g.pos) {
                    self.send(ctx, ViewportCommand::OuterPosition(p));
                }
            }
        }
        if !self.hud || self.hud_drag.is_some() {
            return;
        }
        let size = self.hud_window_size();
        let pos = if self.hud_free {
            None
        } else {
            self.hud_area(ctx)
                .map(|a| hud::hud_position(self.settings.hud_corner, a.rect, size))
        };
        let sent = self.hud_geom_sent;
        if sent == Some((size, pos)) {
            return;
        }
        if sent.is_none_or(|(s, _)| s != size) {
            self.send(ctx, ViewportCommand::InnerSize(size));
        }
        if let Some(p) = pos
            && sent.is_none_or(|(_, q)| q != Some(p))
        {
            self.send(ctx, ViewportCommand::OuterPosition(p));
        }
        self.hud_geom_sent = Some((size, pos));
    }

    /// HUD hover and drag: the pointer resting on the capsule for [`hud::EXPAND_AFTER`] expands
    /// it (when the settings allow), leaving the card collapses it [`hud::COLLAPSE_AFTER`]
    /// later; a finished grip drag snaps the HUD to the nearest corner. Reads egui's input (and,
    /// only while dragging, the button's state where the platform reports it).
    fn update_hud_pointer(&mut self, ctx: &egui::Context, now: Instant) -> bool {
        if !self.hud {
            return false;
        }
        let (inside, down, released) = ctx.input(|i| {
            (
                i.pointer.hover_pos().is_some(),
                i.pointer.any_down(),
                i.pointer.any_released(),
            )
        });
        if let Some(mut drag) = self.hud_drag {
            let outer = self.outer_rect(ctx);
            if outer != drag.last_outer {
                drag.last_outer = outer;
                drag.still_since = now;
            }
            // The OS move loop may swallow the button's release, so egui can think it is still
            // down: ask the platform, else take a window that stopped moving as let go.
            let button = platform_button_down();
            let settled = now.duration_since(drag.started) >= DRAG_SETTLE
                && now.duration_since(drag.still_since) >= DRAG_SETTLE;
            if released || !down || button == Some(false) || (button.is_none() && settled) {
                self.hud_drag = None;
                self.end_hud_drag(ctx, outer);
            } else {
                self.hud_drag = Some(drag);
                self.clock.want_in(DRAG_SETTLE / 2, Class::Indicator);
            }
        }
        let hovered = inside || self.hud_drag.is_some();
        if hovered {
            self.hud_left_at = None;
            let since = *self.hud_hover_since.get_or_insert(now);
            if !self.hud_expanded && self.settings.hud_expanded_on_hover && !self.dialog_open() {
                let at = since + hud::EXPAND_AFTER;
                if now >= at {
                    self.hud_expanded = true;
                } else {
                    self.clock.want(at, Class::Indicator);
                }
            }
        } else {
            self.hud_hover_since = None;
            if self.hud_expanded {
                let left = *self.hud_left_at.get_or_insert(now);
                let at = left + hud::COLLAPSE_AFTER;
                if now >= at {
                    self.hud_expanded = false;
                    self.hud_left_at = None;
                    // The card showed the notice: it has been read.
                    if self.hud_notice_seen {
                        self.hud_notice = None;
                        self.hud_notice_seen = false;
                    }
                } else {
                    self.clock.want(at, Class::Indicator);
                }
            }
        }
        hovered
    }

    /// A grip drag ended with the window at `outer`: it snaps to the nearest corner of its
    /// monitor (saved), or, where the monitor's position is unknown, stays where it was dropped.
    fn end_hud_drag(&mut self, ctx: &egui::Context, outer: Option<Rect>) {
        // Placed again by the next `sync_hud`.
        self.hud_geom_sent = None;
        match (outer, self.hud_area(ctx)) {
            (Some(r), Some(area)) if area.origin_known => {
                self.hud_free = false;
                let corner = hud::nearest_corner(r, area.rect);
                if corner != self.settings.hud_corner {
                    self.settings.hud_corner = corner;
                    self.mark_settings_dirty();
                }
            }
            _ => self.hud_free = true,
        }
    }

    /// The HUD's opacity from the live state (see [`hud::hud_opacity`]), as a window alpha in 5%
    /// steps; asks for the frames a finished turn's fade needs.
    fn update_hud_alpha(&mut self, hovered: bool, now_ms: u64) {
        if !self.hud {
            self.hud_alpha = u8::MAX;
            return;
        }
        let kind = self.glance.shown_kind();
        let since_done = now_ms.saturating_sub(self.glance.view.since_ms);
        // A dialog asks something: it must be readable.
        let hovered = hovered || self.dialog_open();
        let o = hud::hud_opacity(kind, since_done, hovered, self.settings.hud_opacity);
        self.hud_alpha = crate::window_alpha::quantize(o);
        if !hovered && let Some(d) = hud::opacity_wake(kind, since_done) {
            self.clock.want_in(d, Class::Afterglow);
        }
    }

    /// Sends HUD click-through (see [`wants_passthrough`]) when it changes.
    fn sync_passthrough(&mut self, ctx: &egui::Context) {
        let want = wants_passthrough(
            self.hud,
            self.settings.hud_click_through,
            self.hotkeys.hud_escape_available(),
            self.dialog_open(),
        );
        if want != self.passthrough {
            self.passthrough = want;
            // winit toggles the window's layered style with passthrough: re-apply the alpha.
            self.alpha_stale = true;
            self.send(ctx, ViewportCommand::MousePassthrough(want));
        }
    }

    fn set_pinned(&mut self, ctx: &egui::Context, on: bool) {
        self.pinned = on;
        self.settings.pinned = on;
        self.mark_settings_dirty();
        let level = if on || self.hud {
            WindowLevel::AlwaysOnTop
        } else {
            WindowLevel::Normal
        };
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(level));
    }

    fn set_usage_receiver(&mut self, on: bool) {
        if on && self.otel.is_none() {
            let w = Arc::clone(&self.wake);
            match OtelReceiver::start(
                crate::otel::DEFAULT_ADDR,
                self.ingest.envelopes.clone(),
                Arc::new(move || w()),
            ) {
                Ok(r) => {
                    self.otel = Some(r);
                    self.otel_error = None;
                    self.reply("usage receiver listening on 127.0.0.1:4318");
                }
                Err(e) => {
                    self.otel_error = Some(e.to_string());
                    self.notice(
                        format!("usage receiver: cannot bind 127.0.0.1:4318: {e}"),
                        Level::Error,
                        Some(NoticeAction::OpenSettings(SettingsSection::Usage)),
                    );
                }
            }
        } else if !on {
            self.otel = None;
            self.otel_error = None;
        }
    }

    fn reset(&mut self) {
        self.model.clear();
        self.replay_cache = None;
        self.timeline.go_live();
        self.code.reset();
        self.activity.reset();
        self.tabs.reset();
        self.files_selected = None;
        self.selected = None;
        self.inspector.reset();
        self.focus_panel = None;
        self.last_preview_gen = 0;
        self.session_filter = None;
        if let Some(vp) = &mut self.viewport {
            vp.reset_camera();
        }
    }

    /// Opens the "clear everything?" dialog.
    fn ask_clear(&mut self, ctx: &egui::Context) {
        self.clear_confirm = true;
        self.clear_opened_pass = ctx.cumulative_pass_nr();
    }

    /// Clear button: clears at once with a few seconds to undo, or (for a model too big to
    /// keep a copy of) asks first. A clear while the previous one can still be undone adds to it:
    /// the new toast's Undo brings back both, and the older toast goes.
    fn request_clear(&mut self, ctx: &egui::Context) {
        let kept = self.undo.as_ref().map_or(0, |u| clear_bytes(&u.model));
        if clear_bytes(&self.model).saturating_add(kept) > self.undo_limit {
            self.ask_clear(ctx);
            return;
        }
        let (now, _) = self.now();
        let undo = match self.undo.take() {
            Some(mut u) => {
                replay_onto(&mut u.model, self.model.events());
                u.session_filter = self.session_filter.take().or(u.session_filter);
                u.selected = self.selected.take().or(u.selected);
                u.files_selected = self.files_selected.take().or(u.files_selected);
                u.at = now;
                u
            }
            None => ClearUndo {
                model: Box::new(self.model.clone()),
                session_filter: self.session_filter.clone(),
                selected: self.selected.clone(),
                files_selected: self.files_selected.clone(),
                at: now,
            },
        };
        let n = undo.model.events().len();
        self.undo = Some(undo);
        self.reset();
        self.toasts.dismiss_offering(&NoticeAction::UndoClear, now);
        let text = match n {
            1 => "Cleared 1 event".to_string(),
            n => format!("Cleared {n} events"),
        };
        self.notice(text, Level::Info, Some(NoticeAction::UndoClear));
    }

    /// A confirmed clear (of a model too big to keep a copy of): it cannot be undone, and neither
    /// can an earlier clear any more, so a toast still offering that Undo goes too.
    fn confirm_clear(&mut self) {
        self.clear_confirm = false;
        self.undo = None;
        self.reset();
        let (now, _) = self.now();
        self.toasts.dismiss_offering(&NoticeAction::UndoClear, now);
    }

    /// Brings back what the last clear removed, with the session filter and selections; events
    /// that arrived since are kept, and so is anything picked since. Loops dismissed before stay
    /// dismissed, and files already shown do not type out again.
    fn undo_clear(&mut self) {
        let Some(undo) = self.undo.take() else {
            self.notice("nothing to undo", Level::Info, None);
            return;
        };
        let mut model = undo.model;
        replay_onto(&mut model, self.model.events());
        self.model = *model;
        self.replay_cache = None;
        self.session_filter = self.session_filter.take().or(undo.session_filter);
        self.selected = self.selected.take().or(undo.selected);
        self.files_selected = self.files_selected.take().or(undo.files_selected);
        if let Some(p) = &self.files_selected {
            self.code.focus(p);
        }
        self.code.mark_seen(self.model.last_seq());
        for key in &self.dismissed_loops {
            self.activity.dismiss_loop(*key);
        }
    }

    /// The "clear everything?" dialog, while open.
    fn clear_dialog(&mut self, ctx: &egui::Context) {
        if !self.clear_confirm {
            return;
        }
        let events = self.model.events().len();
        let sessions = self.model.sessions().len();
        let mut confirm = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::unique("clear_confirm")).show(ctx, |ui| {
            ui.set_max_width(360.0);
            ui.label(
                egui::RichText::new("Clear the session?")
                    .font(theme::heading())
                    .color(theme::TEXT),
            );
            ui.add_space(6.0);
            let s = if sessions == 1 { "" } else { "s" };
            ui.label(
                egui::RichText::new(format!(
                    "Clear {events} events from {sessions} session{s}? This can't be undone."
                ))
                .color(theme::DIM),
            );
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Enter to clear \u{b7} Esc to cancel")
                    .font(theme::caption())
                    .color(theme::FAINT),
            );
            // Not the Enter that activated what opened the dialog (egui leaves it unconsumed).
            if ui.input(|i| i.key_pressed(egui::Key::Enter))
                && ui.ctx().cumulative_pass_nr() > self.clear_opened_pass
            {
                confirm = true;
            }
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let clear =
                    egui::Button::new(egui::RichText::new("Clear").color(theme::BG).strong())
                        .fill(theme::ERR)
                        .min_size(vec2(72.0, theme::CONTROL_H));
                if ui.add(clear).clicked() {
                    confirm = true;
                }
                if ui
                    .add(egui::Button::new("Cancel").min_size(vec2(72.0, theme::CONTROL_H)))
                    .clicked()
                {
                    cancel = true;
                }
            });
        });
        if confirm {
            self.confirm_clear();
        } else if cancel || modal.should_close() {
            self.clear_confirm = false;
        }
    }

    /// Warns once per detected doom loop (unless the user dismissed it).
    fn alert_loops(&mut self) {
        let Some(alert) = self.problems.active_loop() else {
            self.loop_alerted = None;
            return;
        };
        if self.loop_alerted == Some(alert.key) {
            return;
        }
        self.loop_alerted = Some(alert.key);
        if self.dismissed_loops.contains(&alert.key) {
            return;
        }
        let label = truncate_chars(&alert.label, 80);
        let text = match alert.kind {
            LoopKind::Repeat => format!("{label} has failed {} times in a row", alert.count),
            LoopKind::Alternate => {
                format!("{label} keep failing in turn ({} cycles)", alert.count)
            }
            LoopKind::Revert => format!(
                "{label}: edits keep undoing each other ({} times)",
                alert.count
            ),
        };
        self.notice(text, Level::Warning, None);
    }

    /// The live state and all that mirrors it: problems and loop alerts, the glance, the window
    /// title and icon, and the attention ladder. Runs in `logic`, so it keeps running while the
    /// window is minimised or hidden (eframe then skips `ui`), which is when the taskbar flash
    /// matters most. `frame` is `None` in tests.
    fn update_live_state(&mut self, ctx: &egui::Context, frame: Option<&eframe::Frame>) {
        let now = self.clock.now();
        let (_, now_ms) = self.now();
        self.problems.update(
            &self.model,
            self.session_filter.as_ref(),
            &Thresholds::default(),
        );
        self.alert_loops();
        self.glance = glance::build(&self.model, self.session_filter.as_ref(), now_ms);
        // A time already past changes nothing (asking for it would wake every frame).
        if let Some(at) = self.glance_changes_at().filter(|&at| at > now_ms) {
            // Nothing ticks until then: wake once, so the title, badge and pill follow.
            let left = at.saturating_sub(now_ms).saturating_add(1);
            self.clock
                .want(now + Duration::from_millis(left), Class::Afterglow);
        }
        if let Some(title) = self.title.update(&self.glance) {
            ctx.send_viewport_cmd(ViewportCommand::Title(title));
        }
        self.icon.update(ctx, frame, self.glance.shown_kind());
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        self.ladder.reduce_motion = self.reduce_motion(now);
        let out = self
            .ladder
            .step(&self.glance, now_ms, focused, &self.settings);
        self.apply_ladder(ctx, &out, now, now_ms);
        self.glow = out.glow;
    }

    /// When (Unix ms) the glance changes on its own with no event and no timer: a done or error
    /// state fades to idle, and a settling implicit turn reads as done.
    fn glance_changes_at(&self) -> Option<u64> {
        let v = &self.glance.view;
        match v.kind {
            RunKind::Done | RunKind::Error => Some(v.since_ms.saturating_add(DONE_FADES_AFTER_MS)),
            RunKind::Working if self.glance.settling => self
                .model
                .sessions()
                .get(&v.session)
                .map(|s| s.last_ms.saturating_add(IMPLICIT_SETTLE_MS)),
            _ => None,
        }
    }

    /// Requests what the attention ladder asks for: a taskbar flash, the sound, its next step.
    fn apply_ladder(
        &mut self,
        ctx: &egui::Context,
        out: &attention::LadderOut,
        now: Instant,
        now_ms: u64,
    ) {
        if let Some(kind) = out.attention {
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(kind));
        }
        // Headless renders (tests) never make a sound.
        if out.beep && !self.headless {
            attention::beep();
        }
        if let Some(at) = out.next_wake_ms {
            let wait = Duration::from_millis(at.saturating_sub(now_ms));
            self.clock.want(now + wait, Class::Afterglow);
        }
    }

    /// Scrolls the feed to a tool call and selects it.
    fn jump_to_tool(&mut self, id: String) {
        // The row flashes once the feed draws it, so bring the feed on screen.
        self.activity.jump_to(&id);
        self.selected = Some(id);
        self.focus_panel = Some(PanelId::Activity);
    }

    /// The pill was clicked: acknowledges a wait, or jumps to the running tool.
    fn pill_clicked(&mut self) {
        match self.glance.view.kind {
            RunKind::NeedsYou => self.ladder.ack(),
            RunKind::Working => {
                if let Some(id) = self.glance.running_tool.clone() {
                    self.jump_to_tool(id);
                }
                // Only a tier with panels has one to show.
                if self
                    .tier
                    .is_none_or(|t| matches!(t, Tier::Full | Tier::Strip))
                {
                    self.focus_panel = Some(PanelId::Activity);
                }
            }
            _ => {}
        }
    }

    fn ensure_preview(&mut self) -> Option<&PreviewServer> {
        if self.preview.is_none() {
            match PreviewServer::start() {
                Ok(s) => self.preview = Some(s),
                Err(e) => {
                    self.notice(
                        format!("preview server failed to start: {e}"),
                        Level::Error,
                        Some(NoticeAction::RetryPreview),
                    );
                    return None;
                }
            }
        }
        self.preview.as_ref()
    }

    /// Registers (and reloads) an MCP preview root; only directories inside the GlassBox preview
    /// sandbox are accepted.
    ///
    /// `reload` bumps the root's generation so connected browsers reload.
    fn register_preview_root(&mut self, root: &str, reload: bool) -> Option<String> {
        if !inside_sandbox(Path::new(root)) {
            self.notice(
                format!(
                    "preview root outside the GlassBox sandbox ignored: {}",
                    truncate_chars(root, 120)
                ),
                Level::Warning,
                None,
            );
            return None;
        }
        let server = self.ensure_preview()?;
        match server.shared().add_root(Path::new(root)) {
            Ok(id) => {
                if reload {
                    server.shared().notify(&id);
                }
                Some(id)
            }
            Err(e) => {
                self.notice(
                    format!("preview root {}: {e}", truncate_chars(root, 120)),
                    Level::Warning,
                    None,
                );
                None
            }
        }
    }

    fn open_url(&mut self, url: String) {
        if self.headless {
            log::info!("headless: not opening {url}");
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("glassbox-open-browser".into())
            .spawn(move || {
                if let Err(e) = webbrowser::open(&url) {
                    log::warn!("cannot open browser: {e}");
                }
            });
        if spawned.is_err() {
            self.notice("cannot open the browser", Level::Warning, None);
        }
    }

    /// Preview button / hotkey: the latest MCP preview, else the active Claude Code session's cwd.
    fn open_preview(&mut self) {
        if let Some(p) = self.model.preview().cloned() {
            if let Some(id) = self.register_preview_root(&p.root, false) {
                let entry = p.entry.unwrap_or_else(|| "index.html".into());
                if let Some(url) = self.preview.as_ref().map(|s| s.shared().url(&id, &entry)) {
                    self.open_url(url);
                }
            }
            return;
        }
        let cwd = self.selected_or_active_cwd();
        let Some(cwd) = cwd else {
            self.reply("nothing to preview yet");
            return;
        };
        let dir = PathBuf::from(&cwd);
        let Some(entry) = guess_entry(&dir) else {
            self.reply(format!("no index.html in {}", truncate_chars(&cwd, 120)));
            return;
        };
        let Some(server) = self.ensure_preview() else {
            return;
        };
        match server.shared().add_root(&dir) {
            Ok(id) => {
                let url = server.shared().url(&id, &entry);
                self.open_url(url);
            }
            Err(e) => self.notice(
                format!("cannot serve {}: {e}", truncate_chars(&cwd, 120)),
                Level::Warning,
                None,
            ),
        }
    }

    fn selected_or_active_cwd(&self) -> Option<String> {
        session_cwd(&self.model, self.session_filter.as_ref())
    }

    fn focus_window(ctx: &egui::Context) {
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    fn apply_action(&mut self, ctx: &egui::Context, action: HotkeyAction) {
        match action {
            HotkeyAction::TogglePin => self.set_pinned(ctx, !self.pinned),
            HotkeyAction::ToggleHud => self.set_hud(ctx, !self.hud),
            HotkeyAction::OpenPreview => self.open_preview(),
            HotkeyAction::Reset => {
                // Clearing from anywhere always asks first, in front.
                Self::focus_window(ctx);
                self.ask_clear(ctx);
            }
        }
    }

    fn apply_ui_action(&mut self, ctx: &egui::Context, action: UiAction) {
        match action {
            UiAction::ToggleFullscreen => {
                let on = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!on));
            }
            UiAction::Hotkey(a) => self.apply_action(ctx, a),
            UiAction::CycleQuality => self.set_quality(self.quality.next()),
            UiAction::SetQuality(q) => self.set_quality(q),
            UiAction::ToggleAbout => self.settings_ui.toggle(),
            UiAction::OpenSettingsAt(s) => self.settings_ui.open_at(s),
            UiAction::GoLive => {
                self.timeline.go_live();
                self.replay_cache = None;
            }
            UiAction::ReplayFrom(seq) => self.timeline.start_replay(&self.model, seq),
            UiAction::FollowChanged(f) => {
                self.settings.follow_newest_file = f;
                self.mark_settings_dirty();
            }
            UiAction::FocusFile(p) => {
                self.code.focus(&p);
                self.files_selected = Some(p);
            }
            UiAction::RequestClear => self.request_clear(ctx),
            UiAction::ConfirmClear => self.confirm_clear(),
            UiAction::UndoClear => self.undo_clear(),
            UiAction::ToggleDnd => {
                self.settings.dnd = !self.settings.dnd;
                self.mark_settings_dirty();
                let text = if self.settings.dnd {
                    "Do not disturb: alerts are off"
                } else {
                    "Do not disturb is off"
                };
                self.notice(text, Level::Info, None);
            }
            UiAction::JumpToTool(id) => self.jump_to_tool(id),
            UiAction::PillClicked => self.pill_clicked(),
            UiAction::DismissLoop(key) => {
                self.dismissed_loops.insert(key);
                self.activity.dismiss_loop(key);
            }
            UiAction::CopyText(text) => ctx.copy_text(text),
            UiAction::SetDensity(d) => {
                self.settings.density = d;
                self.mark_settings_dirty();
            }
            UiAction::FocusPanel(p) => self.focus_panel = Some(p),
            UiAction::SelectTool(id) => self.selected = Some(id),
            UiAction::ClearSelection => self.selected = None,
            UiAction::RetryPreview => self.open_preview(),
            UiAction::SetZoom(z) => self.set_ui_scale(z),
        }
    }

    fn set_quality(&mut self, q: QualitySetting) {
        self.quality = q;
        self.settings.quality = q;
        self.mark_settings_dirty();
    }

    /// Sets (and persists) the UI zoom; egui gets it at the start of the next frame.
    fn set_ui_scale(&mut self, scale: f32) {
        let scale = Settings::clamp_ui_scale((scale * 100.0).round() / 100.0);
        if (scale - self.settings.ui_scale).abs() > f32::EPSILON {
            self.settings.ui_scale = scale;
            self.mark_settings_dirty();
        }
    }

    /// Non-drawing per-frame work: drain events, hotkeys, preview server, settings. Starts the
    /// frame's animation clock.
    fn pump(&mut self, ctx: &egui::Context) {
        self.wake_pending.store(false, Ordering::Release);
        let (now, now_ms) = self.now();
        self.clock.begin_frame(now, now_ms);
        let mut n = 0usize;
        let mut focus = false;
        while n < MAX_DRAIN_PER_FRAME {
            let Ok(msg) = self.ingest.messages.try_recv() else {
                break;
            };
            n += 1;
            match msg {
                UiMsg::Event(e) => {
                    if !self.settings.seen_first_event && e.origin != Origin::Demo {
                        self.settings.seen_first_event = true;
                        self.mark_settings_dirty();
                    }
                    self.model.push(*e);
                }
                UiMsg::Focus => focus = true,
                UiMsg::Reset => self.reset(),
            }
        }
        if n > 0 {
            self.last_event_at = Some(now);
        }
        self.stats.events(now, n);
        if !self.ingest.messages.is_empty() {
            // Backlog: keep draining at up to 60 fps.
            self.clock.want_in(Duration::ZERO, Class::Typing);
        }
        if focus {
            Self::focus_window(ctx);
        }

        for action in self.hotkeys.poll() {
            self.apply_action(ctx, action);
        }

        // Preview updates from the model.
        if let Some(p) = self.model.preview()
            && p.generation != self.last_preview_gen
        {
            self.last_preview_gen = p.generation;
            let root = p.root.clone();
            let _ = self.register_preview_root(&root, true);
        }
        if let Some(req) = self.model.take_open_request()
            && let Some(id) = self.register_preview_root(&req.root, false)
        {
            let entry = req.entry.unwrap_or_else(|| "index.html".into());
            if let Some(url) = self.preview.as_ref().map(|s| s.shared().url(&id, &entry)) {
                self.open_url(url);
            }
        }

        // Replay cache.
        match self.timeline.replay_seq {
            Some(seq) => {
                if self.replay_cache.as_ref().is_none_or(|(s, _)| *s != seq) {
                    self.replay_cache = Some((seq, self.model.replay_until(seq)));
                }
            }
            None => self.replay_cache = None,
        }

        if let Some(t) = self.settings_dirty {
            if now.duration_since(t) >= SAVE_DEBOUNCE {
                self.save_settings_now();
            } else {
                self.clock.want(t + SAVE_DEBOUNCE, Class::Indicator);
            }
        }
        self.toasts.expire(now);
        if let Some(u) = &self.undo {
            let (until, last) = (u.at + UNDO_CLEAR_FOR, u.at + UNDO_CLEAR_MAX_FOR);
            if now < until {
                self.clock.want(until, Class::Indicator);
            } else if now >= last {
                // A toast paused for long (no toasts drawn meanwhile) goes with the copy.
                self.undo = None;
                self.toasts.dismiss_offering(&NoticeAction::UndoClear, now);
            } else if self.toasts.offers(&NoticeAction::UndoClear) {
                self.clock.want(last, Class::Indicator);
            } else {
                // The copy is dropped once the undo window closed and no toast offers Undo any
                // more (hovering the toast, or its wait behind "+N more", pauses its timer).
                self.undo = None;
            }
        }
    }

    /// Takes the work area of the window's monitor, in physical pixels (see
    /// [`crate::window_alpha::work_area`]). The first one known re-docks a HUD entered before it
    /// (at start-up), which was left in place for want of it.
    fn note_work_area(&mut self, area: Option<Rect>) {
        let first = self.work_area_px.is_none() && area.is_some();
        self.work_area_px = area;
        if first && self.hud && self.hud_drag.is_none() {
            self.hud_free = false;
            self.hud_geom_sent = None;
        }
    }

    /// Everything that runs whether or not the window is drawn (see [`eframe::App::logic`]).
    fn logic_pass(&mut self, ctx: &egui::Context, frame: Option<&eframe::Frame>) {
        // First: the hotkeys handled in `pump`, and the shortcuts and toolbar of this frame's
        // `ui`, may enter HUD mode, which docks on this monitor.
        if let Some(frame) = frame {
            self.note_work_area(crate::window_alpha::work_area(frame));
        }
        self.pump(ctx);
        self.update_live_state(ctx, frame);
        let (now, now_ms) = self.now();
        let hovered = self.update_hud_pointer(ctx, now);
        self.sync_hud(ctx);
        self.update_hud_alpha(hovered, now_ms);
        self.sync_passthrough(ctx);
        // A window that is hidden gets no `ui` pass: hand the wants to egui now.
        self.clock.flush(ctx);
    }

    fn local_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::gui_zoom::kb_shortcuts;
        let (f11, esc, fullscreen) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::F11),
                i.key_pressed(egui::Key::Escape),
                i.viewport().fullscreen.unwrap_or(false),
            )
        });
        // Esc clears a selection first (the feed's keys); only then does it leave fullscreen.
        if f11 || (esc && fullscreen && self.selected.is_none()) {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!fullscreen));
        }
        // Zoom: Ctrl+= / Ctrl+- step, Ctrl+0 resets.
        let zoom = ctx.input_mut(|i| {
            if i.consume_shortcut(&kb_shortcuts::ZOOM_RESET) {
                Some(None)
            } else if i.consume_shortcut(&kb_shortcuts::ZOOM_IN)
                || i.consume_shortcut(&kb_shortcuts::ZOOM_IN_SECONDARY)
            {
                Some(Some(ZOOM_STEP))
            } else if i.consume_shortcut(&kb_shortcuts::ZOOM_OUT) {
                Some(Some(-ZOOM_STEP))
            } else {
                None
            }
        });
        match zoom {
            Some(Some(step)) => self.set_ui_scale(self.settings.ui_scale + step),
            Some(None) => self.set_ui_scale(1.0),
            None => {}
        }
        let debug = ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::D,
            )
        });
        if debug {
            self.status.toggle_debug();
        }
        let pressed: Vec<HotkeyAction> = ctx.input(|i| {
            if !(i.modifiers.ctrl || i.modifiers.command) || !i.modifiers.alt {
                return Vec::new();
            }
            HotkeyAction::ALL
                .into_iter()
                .filter(|a| {
                    let key = match a {
                        HotkeyAction::TogglePin => egui::Key::G,
                        HotkeyAction::ToggleHud => egui::Key::H,
                        HotkeyAction::OpenPreview => egui::Key::P,
                        HotkeyAction::Reset => egui::Key::R,
                    };
                    i.key_pressed(key)
                })
                .collect()
        });
        for a in pressed {
            // When the global hotkey is registered the OS delivers it there; avoid double toggles.
            if !self.hotkeys.is_registered(a) {
                self.apply_action(ctx, a);
            }
        }
    }

    /// Reduce Motion as the settings (and, on Auto, the OS) ask for it.
    fn reduce_motion(&mut self, now: Instant) -> bool {
        match self.settings.reduce_motion {
            ReduceMotionSetting::Auto => self.os_motion.reduced(now),
            ReduceMotionSetting::On => true,
            ReduceMotionSetting::Off => false,
        }
    }

    /// Applies Reduce Motion and the UI zoom to egui when they changed.
    fn apply_motion_and_zoom(&mut self, ctx: &egui::Context, now: Instant) -> bool {
        let reduce = self.reduce_motion(now);
        if self.reduce_applied != Some(reduce) {
            let t = if reduce {
                0.0
            } else {
                motion::FAST.as_secs_f32()
            };
            ctx.all_styles_mut(|s| s.animation_time = t);
            self.reduce_applied = Some(reduce);
        }
        // Not while a slider is dragged: the UI would rescale under the pointer.
        let scale = self.settings.ui_scale;
        if (scale - self.zoom_applied).abs() > f32::EPSILON && !ctx.egui_is_using_pointer() {
            ctx.set_zoom_factor(scale);
            self.zoom_applied = scale;
        }
        reduce
    }

    /// The one-time hint to zoom on very wide screens (never in headless renders, whose screen
    /// is not real). That it was offered is saved, so it never comes back.
    fn maybe_hint_zoom(&mut self, logical_width: f32) {
        if self.settings.zoom_hint_shown
            || self.headless
            || !wants_zoom_hint(logical_width, self.settings.ui_scale)
        {
            return;
        }
        self.settings.zoom_hint_shown = true;
        self.mark_settings_dirty();
        self.notice(
            "This is a very wide screen: zoom in to make text easier to read?",
            Level::Info,
            Some(NoticeAction::SetZoom(ZOOM_HINT_SCALE)),
        );
    }

    fn status_cx(&self, now: Instant) -> StatusCx<'_> {
        StatusCx {
            ipc_error: self.ipc.error.as_deref(),
            received: self
                .ipc
                .stats
                .as_ref()
                .map(|s| s.received.load(Ordering::Relaxed)),
            ev_per_s: self.stats.events_per_sec(now),
            ram: self.stats.ram,
            usage: self
                .otel
                .as_ref()
                .map(|o| (o.port(), o.stats().accepted.load(Ordering::Relaxed))),
            preview_port: self.preview.as_ref().map(PreviewServer::port),
            notice: self.toasts.status_line(),
            opacity: self.panel_opacity(),
        }
    }

    /// HUD see-through is per-pixel (panel alpha) only when the surface supports it; otherwise
    /// panels stay opaque and the whole window gets a constant alpha (see `window_alpha`).
    fn see_through_panels(&self) -> bool {
        self.hud && self.transparent_surface
    }

    /// Opacity of the panels: the HUD's state-driven opacity when see-through (the same value
    /// whole-window alpha uses), else opaque.
    fn panel_opacity(&self) -> f32 {
        if self.see_through_panels() {
            f32::from(self.hud_alpha) / 255.0
        } else {
            1.0
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let cx = SettingsCx {
            follow: self.code.follow,
            hotkeys: &self.hotkeys,
            endpoint: &self.ipc.endpoint,
            gpu_name: &self.gpu_name,
            fps: self.stats.fps(),
            settings_path: &self.settings_path,
            notices: &self.toasts,
            usage: match &self.otel {
                Some(o) => UsageReceiver::Listening {
                    batches: o.stats().accepted.load(Ordering::Relaxed),
                },
                None if self.settings.usage_receiver_enabled => UsageReceiver::Failed {
                    error: self.otel_error.as_deref(),
                },
                None => UsageReceiver::Off,
            },
            ev_per_s: self.stats.events_per_sec(Instant::now()),
            ram: self.stats.ram,
        };
        let actions = crate::settings_ui::settings_window(
            ctx,
            &mut self.settings_ui,
            &mut self.settings,
            &cx,
            &mut self.clock,
        );
        for a in actions {
            match a {
                SettingsAction::Changed => {
                    self.read_files
                        .store(self.settings.read_files_from_disk, Ordering::Relaxed);
                    self.settings = self.settings.clone().sanitized();
                    self.mark_settings_dirty();
                }
                SettingsAction::Follow(f) => self.code.follow = f,
                SettingsAction::Redock => self.hud_free = false,
                SettingsAction::UsageReceiver(on) => {
                    self.settings.usage_receiver_enabled = on;
                    self.set_usage_receiver(on);
                    self.mark_settings_dirty();
                }
            }
        }
    }
}

/// The attention glow: a stroke just inside the window edge with a soft falloff inwards, on top
/// of everything.
fn paint_glow(ctx: &egui::Context, rect: Rect, color: Color32, alpha: f32) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("attention_glow"),
    ));
    let radius = CornerRadius::same(8);
    for i in 1..=GLOW_RINGS {
        let fall = 1.0 - f32::from(i) / f32::from(GLOW_RINGS + 1);
        painter.rect_stroke(
            rect.shrink(1.0 + GLOW_STROKE + 2.0 * f32::from(i - 1)),
            radius,
            Stroke::new(2.0, theme::tint(color, alpha * 0.22 * fall)),
            StrokeKind::Inside,
        );
    }
    painter.rect_stroke(
        rect.shrink(1.0),
        radius,
        Stroke::new(GLOW_STROKE, theme::tint(color, alpha)),
        StrokeKind::Inside,
    );
}

/// Whether the primary mouse button is down, where the platform says (tests never read the
/// real mouse).
#[cfg(not(test))]
fn platform_button_down() -> Option<bool> {
    crate::window_alpha::primary_button_down()
}

#[cfg(test)]
fn platform_button_down() -> Option<bool> {
    None
}

/// HUD click-through is on in HUD mode when the settings ask for it (`click_through`) and its
/// hotkey (`escape`) can turn it off again, except while a dialog asks something: its buttons
/// must take clicks.
fn wants_passthrough(hud: bool, click_through: bool, escape: bool, dialog: bool) -> bool {
    hud && click_through && escape && !dialog
}

/// True when a screen `logical_width` points wide at `ui_scale` deserves the zoom hint.
fn wants_zoom_hint(logical_width: f32, ui_scale: f32) -> bool {
    logical_width > ZOOM_HINT_WIDTH && ui_scale < ZOOM_HINT_SCALE
}

/// What keeping a copy of `model` for an undo costs: its events and its files' content.
fn clear_bytes(model: &Model) -> usize {
    let files: usize = model.files().values().map(|f| f.content.len()).sum();
    model.retained_bytes().saturating_add(files)
}

/// Pushes `events` (already shown live) onto `model`. A preview they asked to open was opened
/// then, so it is not opened again.
fn replay_onto(model: &mut Model, events: &VecDeque<glassbox_core::event::Event>) {
    for e in events {
        model.push(e.clone());
    }
    let _ = model.take_open_request();
}

/// Working directory of the selected session (or the most recently active one).
fn session_cwd(model: &Model, filter: Option<&SessionKey>) -> Option<String> {
    let session = match filter {
        Some(k) => model.sessions().get(k),
        None => model.active_session(),
    };
    session.and_then(|s| s.cwd.clone())
}

/// True if `root` canonicalises to a directory inside the GlassBox preview sandbox.
fn inside_sandbox(root: &Path) -> bool {
    let Ok(sandbox) = glassbox_core::paths::preview_sandbox_dir().canonicalize() else {
        return false;
    };
    root.canonicalize()
        .is_ok_and(|r| r.starts_with(&sandbox) && r != sandbox)
}

/// 1234 → "1.2k", 1_500_000 → "1.5M".
pub fn human_count(n: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let f = n as f64;
    if n >= 1_000_000 {
        format!("{:.1}M", f / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", f / 1_000.0)
    } else {
        n.to_string()
    }
}

impl eframe::App for GlassBoxApp {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.logic_pass(ctx, Some(frame));
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.wake_pending.store(false, Ordering::Release);
        let ctx = ui.ctx().clone();
        let (now, now_ms) = self.now();
        let dt = self
            .last_frame_at
            .map_or(0.0, |t| now.duration_since(t).as_secs_f64())
            .min(0.25);
        self.last_frame_at = Some(now);
        self.stats.frame(now);
        self.local_shortcuts(&ctx);
        let reduce_motion = self.apply_motion_and_zoom(&ctx, now);

        // Replay playback.
        if self.timeline.playing {
            self.timeline.advance(&self.model, dt);
            if let Some(seq) = self.timeline.replay_seq {
                if self.replay_cache.as_ref().is_none_or(|(s, _)| *s != seq) {
                    self.replay_cache = Some((seq, self.model.replay_until(seq)));
                }
            } else {
                self.replay_cache = None;
            }
        }

        let full = ui.max_rect();
        self.maybe_hint_zoom(full.width());
        // The tier for this window shape; a change crossfades in over BASE (no relayout motion).
        let screen = ctx.content_rect().size();
        let tier = hud::choose_tier(
            screen.x,
            screen.y,
            self.tier,
            self.hud,
            self.hud_expanded,
            self.settings.lock_layout,
        );
        // The capsule and its card share their top row: hovering is not a tier change to fade.
        if self
            .tier
            .is_some_and(|t| t != tier && !(t.is_hud() && tier.is_hud()))
        {
            self.tier_flip = !self.tier_flip;
        }
        self.tier = Some(tier);

        let window_alpha = (self.hud && !self.transparent_surface).then_some(self.hud_alpha);
        if self.alpha_stale || self.alpha_applied != Some(window_alpha) {
            self.window_alpha.apply(frame, window_alpha);
            self.alpha_applied = Some(window_alpha);
            self.alpha_stale = false;
        }
        // The background goes down before the crossfade, which fades the content only. An opaque
        // HUD window is the card's colour edge to edge (its card is square there).
        if !self.see_through_panels() {
            let bg = if tier.is_hud() {
                theme::PANEL
            } else {
                theme::BG
            };
            ui.painter().rect_filled(full, CornerRadius::ZERO, bg);
        }
        let fade_s = if reduce_motion {
            0.0
        } else {
            motion::BASE.as_secs_f32()
        };
        let v =
            ctx.animate_bool_with_time(egui::Id::unique("glassbox_tier"), self.tier_flip, fade_s);
        let fade = if self.tier_flip { v } else { 1.0 - v };
        if fade < 1.0 {
            ui.multiply_opacity(fade);
        }
        // Bars collapse on very small windows so the panels keep the space; the strip shows a
        // state card in place of the header, and the smaller tiers no chrome at all.
        let chrome = matches!(tier, Tier::Full | Tier::Strip);
        let header_h = if tier == Tier::Full && full.height() >= 90.0 {
            theme::HEADER_H
        } else {
            0.0
        };
        let status_h = if chrome && full.height() >= 240.0 && full.width() >= 240.0 {
            theme::STATUS_H
        } else {
            0.0
        };
        let header_rect = Rect::from_min_size(full.min, vec2(full.width(), header_h));
        let status_rect = Rect::from_min_max(pos2(full.min.x, full.max.y - status_h), full.max);
        let margin = if full.width() >= 320.0 && full.height() >= 200.0 {
            theme::GAP
        } else {
            2.0
        };
        let mut central = Rect::from_min_max(
            pos2(full.min.x + margin, header_rect.max.y + margin),
            pos2(full.max.x - margin, status_rect.min.y - margin),
        );

        // The glanceable tiers have no timeline to show a replay or to leave it: they go live.
        if !chrome {
            self.timeline.go_live();
            self.replay_cache = None;
        }
        // Take the replay model out so panels can borrow it alongside `&mut self` views.
        let replay = self.replay_cache.take();
        let replay_seq = replay.as_ref().map(|(s, _)| *s);
        let mut actions: Vec<UiAction> = Vec::new();
        let mut hud_out = HudOut::default();
        // The live dot on the logo turns idle LIVE_WINDOW after the last event.
        if let Some(t) = self.last_event_at
            && now.duration_since(t) < LIVE_WINDOW
        {
            self.clock.want(t + LIVE_WINDOW, Class::Indicator);
        }
        self.status.observe(
            &self.model,
            self.session_filter.as_ref(),
            self.stats.fps(),
            now_ms,
            &mut self.clock,
        );
        if status_h > 0.0
            && let Some(a) = self.status.ui(ui, status_rect, &self.status_cx(now))
        {
            actions.push(a);
        }
        // The live state (glance, title, icon, attention ladder) was updated in `logic`; the
        // replay never alerts.
        {
            let view: &Model = replay.as_ref().map_or(&self.model, |(_, m)| m);
            let replay_glance = replay.as_ref().map(|(_, m)| {
                // The replay's clock stands at its cursor: timers read as they did then.
                let at = m.ts_span().map_or(now_ms, |(_, last)| last);
                let mut g = glance::build(m, self.session_filter.as_ref(), at);
                g.ticking = false;
                g
            });
            let shown = replay_glance.as_ref().unwrap_or(&self.glance);
            // The HUD sizes itself by what it shows.
            self.replay_kind = replay_glance.as_ref().map(Glance::shown_kind);
            if matches!(tier, Tier::Full | Tier::Strip) {
                // Toasts show again.
                self.hud_notice = None;
            }
            let look = hud::Look {
                square: tier.is_hud() && !self.see_through_panels(),
                grow_up: hud::grows_up(self.settings.hud_corner) && !self.hud_free,
                alert: self.tier_alert(),
                glow: self.glow.is_some() && !tier.is_hud(),
            };
            let dialog = self.dialog_open();
            if tier == Tier::HudExpanded && look.alert.is_some() {
                self.hud_notice_seen = self.hud_notice.is_some();
            }
            let opacity = self.panel_opacity();
            let see_through = self.see_through_panels();
            let info = HeaderInfo {
                ipc_error: self.ipc.error.is_some(),
                last_event_at: self.last_event_at,
                hud: self.hud,
                pinned: self.pinned,
                quality: self.quality,
                replaying: replay_seq.is_some(),
                preview_available: self.model.preview().is_some()
                    || session_cwd(&self.model, self.session_filter.as_ref()).is_some(),
                preview_port: self.preview.as_ref().map(PreviewServer::port),
                now_ms,
                opacity,
                fullscreen: ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)),
                dnd: self.settings.dnd,
                glance: shown,
                problems: &self.problems,
                usage_listening: self.otel.is_some(),
            };
            let mut fx = FrameCtx {
                now_ms,
                time_s: ui.input(|i| i.time),
                clock: &mut self.clock,
                reduce_motion,
                last_event_at: self.last_event_at,
                density: self.settings.density,
                opacity,
                selected: self.selected.as_deref(),
                actions: &mut actions,
            };
            match tier {
                Tier::Micro | Tier::Ticker | Tier::HudCapsule | Tier::HudExpanded => {
                    // No panels to focus at this size.
                    self.focus_panel = None;
                }
                Tier::Strip | Tier::Full => {}
            }
            match tier {
                Tier::Micro => hud::micro_ui(ui, full, shown, &look, &mut fx),
                Tier::Ticker => hud::ticker_ui(ui, full, shown, &look, &mut fx),
                Tier::HudCapsule | Tier::HudExpanded => {
                    // The window is the capsule: a larger one (just resized, or room for a
                    // dialog) shows it in the docked corner, where it was. An opaque window is
                    // filled edge to edge.
                    let expanded = tier == Tier::HudExpanded;
                    let size = if look.square && !dialog {
                        full.size()
                    } else {
                        hud::hud_size(shown.shown_kind(), expanded).min(full.size())
                    };
                    let left = hud::grows_left(self.settings.hud_corner) && !self.hud_free;
                    let x = if left {
                        full.max.x - size.x
                    } else {
                        full.min.x
                    };
                    let y = if look.grow_up {
                        full.max.y - size.y
                    } else {
                        full.min.y
                    };
                    let rect = Rect::from_min_size(pos2(x, y), size);
                    hud_out = if expanded {
                        hud::expanded_ui(ui, rect, view, shown, &look, &mut fx)
                    } else {
                        hud::capsule_ui(ui, rect, shown, &look, &mut fx)
                    };
                }
                Tier::Strip | Tier::Full => {
                    if header_h > 0.0 {
                        header_ui(
                            ui,
                            header_rect,
                            view,
                            &info,
                            &mut self.session_filter,
                            &mut fx,
                        );
                    }
                    if tier == Tier::Strip {
                        let used = hud::state_card(
                            ui,
                            central,
                            shown,
                            &mut fx,
                            Some((view, &mut self.session_filter)),
                        );
                        central.min.y = (central.min.y + used + margin).min(central.max.y);
                    }

                    // Onboarding shows until the first session (or a dismissal), then fades out
                    // over the panels rather than vanishing.
                    let empty = self.model.sessions().is_empty();
                    let onboarding_on = replay_seq.is_none()
                        && (self.onboarding_live || (!self.settings.seen_first_event && empty));
                    // (Only built while onboarding shows: it scans the events.)
                    let onboarding_inputs = onboarding_on.then(|| OnboardingInputs {
                        ipc_ok: self.ipc.error.is_none(),
                        ipc_error: self.ipc.error.clone(),
                        events_seen: self.last_event_at.is_some(),
                        hooks_hint: (),
                        mcp_seen: self
                            .model
                            .events()
                            .iter()
                            .any(|e| e.origin == Origin::McpClient),
                        usage_seen: self.model.usage().requests > 0,
                        otel_enabled: self.otel.is_some(),
                    });
                    let mut onboarding = false;
                    if let Some(inputs) = onboarding_inputs.as_ref().filter(|_| empty) {
                        let out = onboarding::run(ui, central, inputs, &mut fx);
                        onboarding = out.shown;
                        self.onboarding_live = out.shown;
                        // "I'll do it later": onboarding stays away from now on, not just
                        // for this run (fields only: `fx` holds the clock).
                        if out.dismissed && !self.settings.seen_first_event {
                            self.settings.seen_first_event = true;
                            self.settings_dirty = Some(Instant::now());
                        }
                    }
                    if !onboarding && central.width() > 40.0 && central.height() > 40.0 {
                        // The selected call's inspector: a column on the right of wide windows,
                        // a pane along the bottom of tall ones, else in place of the feed.
                        let dock = match &self.selected {
                            Some(_) => {
                                crate::inspector::dock_mode(central.width(), central.height())
                            }
                            None => DockMode::None,
                        };
                        let mut docked = None;
                        match dock {
                            DockMode::Right => {
                                let w = Settings::clamp_inspector_w(self.settings.inspector_w);
                                let r = Rect::from_min_max(
                                    pos2(central.max.x - w, central.min.y),
                                    central.max,
                                );
                                central.max.x = r.min.x - margin;
                                let seam = Rect::from_center_size(
                                    pos2(r.min.x - margin / 2.0, r.center().y),
                                    vec2(SEAM_W, r.height()),
                                );
                                let resp = ui
                                    .interact(
                                        seam,
                                        egui::Id::unique("glassbox_inspector_seam"),
                                        egui::Sense::drag(),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                                if resp.dragged() && resp.drag_delta().x != 0.0 {
                                    self.settings.inspector_w =
                                        Settings::clamp_inspector_w(w - resp.drag_delta().x);
                                    self.settings_dirty = Some(Instant::now());
                                }
                                // Hovered or dragged, the seam shows where it is: a short grip.
                                if resp.hovered() || resp.dragged() {
                                    let grip = Rect::from_center_size(
                                        seam.center(),
                                        vec2(2.0, (seam.height() - 16.0).clamp(0.0, SEAM_GRIP_H)),
                                    );
                                    ui.painter().rect_filled(
                                        grip,
                                        CornerRadius::ZERO,
                                        theme::BORDER_STRONG,
                                    );
                                }
                                docked = Some((r, true));
                            }
                            DockMode::Bottom => {
                                let h = (central.height() * crate::inspector::BOTTOM_SHARE).round();
                                let r = Rect::from_min_max(
                                    pos2(central.min.x, central.max.y - h),
                                    central.max,
                                );
                                central.max.y = r.min.y - margin;
                                docked = Some((r, false));
                            }
                            DockMode::DrillIn => {
                                // A new selection brings the feed's slot (where it shows) forward.
                                if self.drilled != self.selected {
                                    self.drilled.clone_from(&self.selected);
                                    self.focus_panel = Some(PanelId::Activity);
                                }
                            }
                            DockMode::None => {}
                        }
                        if dock != DockMode::DrillIn {
                            self.drilled = None;
                        }
                        let input = LayoutInput {
                            width: central.width(),
                            height: central.height(),
                            scene_active: !view.scene().is_empty(),
                            code_active: !view.files().is_empty(),
                            terminal_active: !view.terminal().is_empty(),
                            hud_mode: self.hud,
                        };
                        let lay = layout::compute(&input, self.prev_orientation);
                        self.prev_orientation = Some(lay.orientation);
                        let filter = self.session_filter.clone();
                        self.tabs.observe(view, now_ms);
                        let to_rect = |r: layout::Rect| {
                            Rect::from_min_size(central.min + vec2(r.x, r.y), vec2(r.w, r.h))
                                .intersect(central)
                        };
                        for slot in &lay.slots {
                            if let Some(p) = self.focus_panel
                                && slot.panels.contains(&p)
                            {
                                self.tabs.pick(slot, p);
                                self.focus_panel = None;
                            }
                            let rect = to_rect(slot.rect);
                            if !rect.is_positive() || rect.width() < 8.0 || rect.height() < 8.0 {
                                continue;
                            }
                            let active = self.tabs.active(slot, now_ms);
                            let chrome = crate::chrome::slot_frame(
                                ui, rect, slot, active, &self.tabs, opacity,
                            );
                            if let Some(p) = chrome.clicked {
                                self.tabs.pick(slot, p);
                            }
                            self.tabs.mark_seen(active);
                            let content = chrome.content;
                            let bar = chrome.bar;
                            if content.height() < 4.0 {
                                continue;
                            }
                            match active {
                                PanelId::Code => {
                                    self.code.ui(
                                        ui,
                                        content,
                                        bar,
                                        view,
                                        replay_seq.is_some(),
                                        &mut fx,
                                    );
                                }
                                PanelId::Activity => {
                                    if dock == DockMode::DrillIn
                                        && let Some(id) = fx.selected
                                    {
                                        self.inspector.ui(
                                            ui,
                                            content,
                                            view,
                                            id,
                                            true,
                                            replay_seq.map(|_| &self.model),
                                            &mut fx,
                                        );
                                    } else {
                                        self.activity.ui(
                                            ui,
                                            content,
                                            bar,
                                            view,
                                            filter.as_ref(),
                                            replay_seq,
                                            &mut fx,
                                        );
                                    }
                                }
                                PanelId::Terminal => {
                                    panels::terminal_ui(
                                        ui,
                                        content,
                                        bar,
                                        view,
                                        filter.as_ref(),
                                        replay_seq.is_some(),
                                        &mut fx,
                                    );
                                }
                                PanelId::Files => {
                                    panels::files_ui(
                                        ui,
                                        content,
                                        bar,
                                        view,
                                        self.files_selected.as_deref(),
                                        &mut fx,
                                    );
                                }
                                PanelId::Viewport => {
                                    scene_panel::ui(
                                        &mut self.viewport,
                                        self.quality,
                                        see_through,
                                        ui,
                                        content,
                                        bar,
                                        view,
                                        replay_seq.is_none(),
                                        &mut fx,
                                    );
                                }
                                PanelId::Timeline => {}
                            }
                        }
                        if let Some(r) = lay.timeline {
                            let rect = to_rect(r);
                            if rect.is_positive() {
                                self.timeline.ui(ui, rect, &self.model, &mut fx);
                            }
                        }
                        if let Some((r, left)) = docked
                            && let Some(id) = fx.selected
                        {
                            crate::inspector::dock_card(ui.painter(), r, left, opacity);
                            self.inspector.ui(
                                ui,
                                r,
                                view,
                                id,
                                false,
                                replay_seq.map(|_| &self.model),
                                &mut fx,
                            );
                        }
                        // An open dialog, Settings or popup owns the keys (Enter, Esc, arrows).
                        let blocked = self.clear_confirm
                            || self.settings_ui.open
                            || egui::Popup::is_any_open(&ctx)
                            || ctx.memory(|m| m.top_modal_layer().is_some());
                        self.activity
                            .selection_keys(&ctx, view, fx.selected, blocked, fx.actions);
                        // A panel to focus that is not on screen at this size: forget it.
                        self.focus_panel = None;
                    }
                    if let Some(inputs) = onboarding_inputs.as_ref().filter(|_| !empty) {
                        // The first session arrived: the card fades out over the panels.
                        let out = onboarding::run(ui, central, inputs, &mut fx);
                        self.onboarding_live = out.shown;
                    }
                    if dialog {
                        // Toasts would cover the dialog and take its clicks: they wait behind
                        // it, timers paused, and slide in again once it closes.
                        self.toasts.hold(fx.clock.now());
                    } else {
                        let clicked = self.toasts.ui(ui, central, &mut fx);
                        fx.actions.extend(clicked);
                    }
                }
            }
            self.status.overlay(ui, full, self.stats.fps(), &fx);
        }
        self.replay_cache = replay;
        if hud_out.drag_started {
            self.hud_drag = Some(HudDrag {
                started: now,
                last_outer: self.outer_rect(&ctx),
                still_since: now,
            });
            self.send(&ctx, ViewportCommand::StartDrag);
            self.clock.want_in(DRAG_SETTLE / 2, Class::Indicator);
        }
        if hud_out.leave_hud {
            self.set_hud(&ctx, false);
        }
        // The HUD's own ring and opacity carry its state; elsewhere the glow frames the window.
        if let Some((color, alpha)) = self.glow
            && !tier.is_hud()
        {
            paint_glow(&ctx, full, color, alpha);
        }
        if !actions.is_empty() {
            // Applied after drawing: show their effect in a follow-up frame.
            self.clock.want_in(Duration::ZERO, Class::Arrival);
        }
        for a in actions {
            self.apply_ui_action(&ctx, a);
        }
        self.settings_window(&ctx);
        self.clear_dialog(&ctx);
        // A dialog opened (or closed) this frame, or the replay changed what the HUD shows:
        // the HUD window takes its new size now (nothing is sent when it has it).
        self.sync_hud(&ctx);
        self.sync_passthrough(&ctx);
        self.clock.flush(&ctx);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // Always clear to transparent; the opaque background is painted in `ui` unless in HUD mode.
        [0.0, 0.0, 0.0, 0.0]
    }

    fn on_exit(&mut self) {
        if self.settings_dirty.is_some() {
            self.save_settings_now();
        }
    }
}

#[cfg(test)]
impl GlassBoxApp {
    /// Test hook: feeds an envelope through the real ingest thread.
    pub(crate) fn test_send(&self, env: glassbox_core::protocol::Envelope) {
        let _ = self.ingest.envelopes.send(env);
    }

    /// Test hook: true once ingest has nothing queued for the UI thread.
    pub(crate) fn test_ingest_idle(&self) -> bool {
        self.ingest.envelopes.is_empty() && self.ingest.messages.is_empty()
    }

    /// Test hook: the ingest thread has taken every envelope sent so far (its messages may still
    /// wait for a frame to drain them).
    pub(crate) fn test_envelopes_taken(&self) -> bool {
        self.ingest.envelopes.is_empty()
    }

    /// Test hook: switches HUD mode as the hotkey would; the next frame sends the window
    /// commands (recorded, see [`Self::test_viewport_commands`]).
    pub(crate) fn test_set_hud(&mut self, on: bool) {
        self.hud = on;
    }

    /// Test hook: the HUD window commands sent so far.
    pub(crate) fn test_viewport_commands(&self) -> &[ViewportCommand] {
        &self.test_commands
    }

    /// Test hook: forgets the recorded window commands.
    pub(crate) fn test_clear_commands(&mut self) {
        self.test_commands.clear();
    }

    /// Test hook: the monitor size the HUD docks on (a monitor at the origin).
    pub(crate) fn test_set_monitor(&mut self, size: Vec2) {
        self.test_monitor = Some(Rect::from_min_size(Pos2::ZERO, size));
    }

    /// Test hook: the work area (global points) of the monitor the HUD docks on.
    pub(crate) fn test_set_monitor_area(&mut self, area: Rect) {
        self.test_monitor = Some(area);
    }

    /// Test hook: the window's outer rect, as the platform would report it.
    pub(crate) fn test_set_outer(&mut self, outer: Option<Rect>) {
        self.test_outer = outer;
    }

    /// Test hook: where the HUD docks.
    pub(crate) fn test_hud_corner(&self) -> crate::settings::Corner {
        self.settings.hud_corner
    }

    /// Test hook: what the glance tiers mark on their glyph.
    pub(crate) fn test_tier_alert(&self) -> Option<String> {
        self.tier_alert().map(|(text, _)| text)
    }

    /// Test hook: the HUD is being dragged.
    pub(crate) fn test_hud_dragging(&self) -> bool {
        self.hud_drag.is_some()
    }

    /// Test hook: the tier shown last frame.
    pub(crate) fn test_tier(&self) -> Option<Tier> {
        self.tier
    }

    /// Test hook: the HUD is expanded.
    pub(crate) fn test_hud_expanded(&self) -> bool {
        self.hud_expanded
    }

    /// Test hook: the HUD's opacity as a window alpha.
    pub(crate) fn test_hud_alpha(&self) -> u8 {
        self.hud_alpha
    }

    /// Test hook: selects the tool call at `index` (its inspector opens).
    pub(crate) fn test_open_tool_detail(&mut self, index: usize) {
        self.selected = self.model.tool_calls().get(index).map(|t| t.id.clone());
    }

    /// Test hook: index of the first tool call named `tool`.
    pub(crate) fn test_tool_index(&self, tool: &str) -> Option<usize> {
        self.model.tool_calls().iter().position(|t| t.tool == tool)
    }

    /// Test hook: the selected tool call id.
    pub(crate) fn test_selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Test hook: opens the settings window.
    pub(crate) fn test_open_settings(&mut self) {
        self.settings_ui.open = true;
    }

    /// Test hook: the settings as edited so far.
    pub(crate) fn test_settings(&self) -> &Settings {
        &self.settings
    }

    /// Test hook: the work area of the window's monitor, as the platform would report it at the
    /// start of a frame.
    pub(crate) fn test_note_work_area(&mut self, area: Option<Rect>) {
        self.note_work_area(area);
    }

    /// Test hook: the HUD was dragged off its corner (it no longer docks).
    pub(crate) fn test_set_hud_free(&mut self, free: bool) {
        self.hud_free = free;
    }

    /// Test hook: whether the HUD floats where it was dropped.
    pub(crate) fn test_hud_free(&self) -> bool {
        self.hud_free
    }

    /// Test hook: posts a notice (as if something failed).
    pub(crate) fn test_notice(&mut self, text: &str, level: Level) {
        self.notice(text.to_owned(), level, None);
    }

    /// Test hook: posts a notice with a toast button.
    pub(crate) fn test_notice_with(
        &mut self,
        text: &str,
        level: Level,
        action: Option<NoticeAction>,
    ) {
        self.notice(text.to_owned(), level, action);
    }

    /// Test hook: applies a UI action as if a panel had asked for it.
    pub(crate) fn test_apply(&mut self, ctx: &egui::Context, action: UiAction) {
        self.apply_ui_action(ctx, action);
    }

    /// Test hook: runs the app's clock `d` further ahead of the real one.
    pub(crate) fn test_skip_time(&mut self, d: Duration) {
        self.test_skew += d;
    }

    /// Test hook: the animation frame wanted so far (`None`: the app is idle).
    pub(crate) fn test_pending_frame(&self) -> Option<(Instant, Class)> {
        self.clock.pending()
    }

    /// Test hook: how long after the start of the last frame the next wanted frame is, and what
    /// wants it.
    pub(crate) fn test_next_frame_in(&self) -> Option<(Duration, Class)> {
        self.clock
            .pending()
            .map(|(at, class)| (at.saturating_duration_since(self.clock.now()), class))
    }

    /// Test hook: the app's wall clock now (Unix ms, skipped ahead as tests ask).
    pub(crate) fn test_now_ms(&self) -> u64 {
        self.now().1
    }

    /// Test hook: when (Unix ms) the glance changes on its own, the one wake an otherwise idle
    /// app keeps (see [`Self::glance_changes_at`]).
    pub(crate) fn test_glance_changes_at(&self) -> Option<u64> {
        self.glance_changes_at()
    }

    /// Test hook: the UI zoom as handed to egui.
    pub(crate) fn test_zoom_applied(&self) -> f32 {
        self.zoom_applied
    }

    /// Test hook: number of events folded into the model.
    pub(crate) fn test_event_count(&self) -> usize {
        self.model.events().len()
    }

    /// Test hook: sets the largest model whose clear can be undone.
    pub(crate) fn test_set_undo_limit(&mut self, bytes: usize) {
        self.undo_limit = bytes;
    }

    /// Test hook: a cleared session's copy is still kept for Undo.
    pub(crate) fn test_has_undo(&self) -> bool {
        self.undo.is_some()
    }

    /// Test hook: the "clear everything?" dialog is open.
    pub(crate) fn test_clear_dialog_open(&self) -> bool {
        self.clear_confirm
    }

    /// Test hook: the live glance as of the last frame.
    pub(crate) fn test_glance(&self) -> &Glance {
        &self.glance
    }

    /// Test hook: what `logic` does, as for a minimised window (no `ui` pass, no native window).
    pub(crate) fn test_logic_only(&mut self, ctx: &egui::Context) {
        self.logic_pass(ctx, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts() {
        assert_eq!(human_count(999), "999");
        assert_eq!(human_count(1234), "1.2k");
        assert_eq!(human_count(1_500_000), "1.5M");
    }

    #[test]
    fn the_smallest_window_reaches_the_glance_tiers() {
        let tier = |w: f32, h: f32| hud::choose_tier(w, h, None, false, false, false);
        assert_eq!(tier(MIN_INNER_SIZE.x, MIN_INNER_SIZE.y), Tier::Micro);
        assert_eq!(tier(900.0, MIN_INNER_SIZE.y), Tier::Ticker);
        // Leaving HUD mode never restores a window too small for the full app.
        assert_eq!(tier(RESTORE_MIN_SIZE.x, RESTORE_MIN_SIZE.y), Tier::Full);
    }

    #[test]
    fn hud_click_through_pauses_while_the_clear_dialog_asks() {
        assert!(wants_passthrough(true, true, true, false));
        assert!(
            !wants_passthrough(true, true, true, true),
            "the dialog takes clicks"
        );
        assert!(
            !wants_passthrough(true, true, false, false),
            "no hotkey to leave HUD"
        );
        assert!(
            !wants_passthrough(true, false, true, false),
            "click-through is off in the settings"
        );
        assert!(!wants_passthrough(false, true, true, false));
    }

    #[test]
    fn zoom_hint_only_on_very_wide_unzoomed_screens() {
        assert!(wants_zoom_hint(3840.0, 1.0));
        assert!(!wants_zoom_hint(2560.0, 1.0), "a QHD screen is fine");
        assert!(!wants_zoom_hint(3840.0, 1.3), "already zoomed");
    }
}
