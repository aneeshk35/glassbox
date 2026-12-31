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
use glassbox_core::layout::PanelId;
use glassbox_core::loopwatch::Thresholds;
use glassbox_core::model::{
    DEFAULT_CAPACITY, DONE_FADES_AFTER_MS, IMPLICIT_SETTLE_MS, Model, RunKind, SPIN_LIMIT_MS,
};
use glassbox_core::normalize::truncate_chars;
use glassbox_core::provider::Provider;
use glassbox_viewport::Viewport;

use crate::actions::UiAction;
use crate::attention::{self, Ladder};
use crate::chats::{ChatRow, Chats, ClearMarks, Gate};
use crate::favicons::Favicons;
use crate::glance::{self, Glance, TitleTracker};
use crate::header::{HeaderInfo, PickChat, header_ui};
use crate::hotkeys::{HotkeyAction, Hotkeys};
use crate::hud::{self, HudOut, Tier};
use crate::ingest::{ChatMsg, Ingest, MAX_DRAIN_PER_FRAME, UiMsg, Waker};
use crate::look_view::LookCx;
use crate::motion::{self, AnimClock, Class, FrameCtx, OsMotionPref};
use crate::onboarding::{self, OnboardingInputs};
use crate::otel::OtelReceiver;
use crate::overview::{OverviewCx, OverviewState};
use crate::popout::PopOuts;
use crate::preview::{PreviewServer, guess_entry};
use crate::research_panel::ResearchPrefs;
use crate::settings::{ChatsSetting, QualitySetting, ReduceMotionSetting, Settings};
use crate::settings_ui::{
    SettingsAction, SettingsCx, SettingsSection, SettingsUiState, UsageReceiver,
};
use crate::status::StatusCx;
use crate::strip::{StripCx, StripState};
use crate::switcher::{Slide, Swipe, Switch};
use crate::theme;
use crate::toasts::{NoticeAction, Toasts};
use crate::tray::{Tray, TrayAction, TrayState};
use crate::view::{KeyFocus, SceneCx, ViewCx, ViewId, ViewSpot, ViewState, view_ui};

/// The live dot turns idle after this long without events.
pub const LIVE_WINDOW: Duration = Duration::from_secs(5);
/// Settings are written this long after the last change (slider drags).
const SAVE_DEBOUNCE: Duration = Duration::from_millis(600);
/// Logical width (points) above which a one-time hint suggests zooming the UI.
const ZOOM_HINT_WIDTH: f32 = 2800.0;
/// The zoom the hint suggests.
const ZOOM_HINT_SCALE: f32 = 1.25;
/// The zen mode key: Ctrl+Shift+Z (Cmd+Shift+Z on macOS).
pub const ZEN_KEY: (egui::Modifiers, egui::Key) = (
    egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
    egui::Key::Z,
);
/// One keyboard zoom step.
const ZOOM_STEP: f32 = 0.1;
/// How long a clear can be undone at least: as long as its toast's own timer, plus a moment so
/// the button never outlives the copy. A toast held on screen (hovered, or waiting behind "+N
/// more" or a dialog) keeps the copy until it goes, for up to [`UNDO_CLEAR_MAX_FOR`].
const UNDO_CLEAR_FOR: Duration = motion::NOTICE_TTL.saturating_add(Duration::from_millis(250));
/// How long a clear can be undone at most: a toast whose timer stays paused (waiting while the
/// window shows no toasts, as in HUD mode) then goes with the copy, which can be large.
const UNDO_CLEAR_MAX_FOR: Duration = Duration::from_secs(60);
/// Largest model (event log, file contents, transcript and terminal text) a clear keeps a copy
/// of for undo; clearing a bigger one asks first instead.
const UNDO_CLEAR_MAX_BYTES: usize = 12 * 1024 * 1024;
/// The most payload bytes (event logs, file contents, transcript and terminal text, pictures) the
/// byte caps let the app hold at once, counting every copy as if none were shared: the global model, every
/// live chat shard at its own caps, and a clear's undo copy. Replays while the timeline is
/// scrubbed come on top (see "Memory caps" in `docs/PERFORMANCE.md`).
pub(crate) const PAYLOAD_CEILING_BYTES: usize = glassbox_core::model::payload_limit(
    glassbox_core::model::MAX_RETAINED_EVENT_BYTES,
    glassbox_core::model::MAX_RETAINED_FILE_BYTES,
) + crate::chats::MAX_LIVE_SHARDS
    * crate::chats::SHARD_PAYLOAD_BYTES
    + glassbox_core::model::MAX_PICTURE_BYTES
    + crate::chats::SHARD_PICTURES_BUDGET
    + UNDO_CLEAR_MAX_BYTES;
/// What the active memory budget (160 MB) leaves for [`PAYLOAD_CEILING_BYTES`]: the app uses about
/// 60 MB with every demo played (little payload), and the rest stays spare for allocator slack and
/// the smaller derived state bounded by counts. 92 MiB is 96.5 MB, 12 of them pictures from
/// Blender.
const PAYLOAD_BUDGET_BYTES: usize = 92 * 1024 * 1024;
const _: () = assert!(PAYLOAD_CEILING_BYTES <= PAYLOAD_BUDGET_BYTES);
/// Most loop alerts remembered with their chat, to take back when it is turned off.
const MAX_LOOP_TOASTS: usize = 8;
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
/// A HUD drag ends when the window has not moved for this long (where the button's release
/// cannot be read: the OS move loop may swallow it).
const DRAG_SETTLE: Duration = Duration::from_millis(150);
/// The smallest window in HUD mode (below the capsule, so the capsule's size always applies).
const HUD_MIN_INNER_SIZE: Vec2 = vec2(120.0, 40.0);
/// After leaving HUD mode, how long the window's geometry is not noted for the next start: the
/// platform is still moving it back, and the capsule's (or a size on the way) must not be kept as
/// the main window's.
const GEOM_SETTLE: Duration = Duration::from_millis(600);

/// Where the window was before it became the HUD, to go back there when it leaves.
#[derive(Clone, Copy, Debug)]
struct RestoreGeom {
    /// Outer position (unknown on some platforms).
    pos: Option<Pos2>,
    /// Inner size (unknown on some platforms).
    size: Option<Vec2>,
    /// It was maximized (its normal geometry is the one noted in `state.json`).
    maximized: bool,
    /// It was fullscreen.
    fullscreen: bool,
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
    /// Where settings are saved (`config.toml`; read again when edited outside the app).
    pub settings_path: PathBuf,
    /// Start in HUD mode.
    pub hud: bool,
    /// Start pinned.
    pub pinned: bool,
    /// Viewport quality for this run.
    pub quality: QualitySetting,
    /// The IPC server, accepting since before the window (or the bind error).
    pub ipc: Result<EarlyIpc, String>,
    /// The swapchain supports per-pixel transparency (false on OpenGL: HUD uses window alpha).
    pub transparent_surface: bool,
    /// Headless rendering (snapshot tests): no global hotkeys, never opens a browser, never
    /// writes settings, no IPC status errors.
    pub headless: bool,
    /// Where the chats turned on are kept between runs (`None`: not kept).
    pub watch_path: Option<PathBuf>,
}

/// The IPC server started by `main` before the window exists, so a producer that saw the
/// endpoint (the hook that started the app, a second app handing over) is taken at once: its
/// envelopes wait in the queue until the ingest thread drains it.
///
/// The server never wakes the UI itself: the ingest thread does, once per batch and only when
/// the batch changed something shown (an event of a chat turned on, a chat seen for the first
/// time, a focus request). Hook traffic from chats that are not shown costs the UI no frames.
pub struct EarlyIpc {
    endpoint: String,
    stats: Arc<ServerStats>,
    queue: (
        crossbeam_channel::Sender<glassbox_core::protocol::Envelope>,
        crossbeam_channel::Receiver<glassbox_core::protocol::Envelope>,
    ),
}

impl EarlyIpc {
    /// Starts `server`'s accept loop into a new envelope queue.
    pub fn start(server: IpcServer) -> Result<EarlyIpc, String> {
        let endpoint = server.endpoint().to_string();
        let stats = server.stats();
        let queue = crate::ingest::envelope_queue();
        server
            .spawn(queue.0.clone(), || {})
            .map_err(|e| format!("IPC thread failed: {e}"))?;
        Ok(EarlyIpc {
            endpoint,
            stats,
            queue,
        })
    }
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
    /// The chats' clear marks before the clear (an undo brings their histories back).
    marks: ClearMarks,
    /// The pictures only the chats still held.
    shots: Vec<std::sync::Arc<glassbox_core::pictures::Image>>,
    at: Instant,
}

/// How often the chat's folder is looked at for a page to preview.
const PAGE_PEEK_EVERY: Duration = Duration::from_secs(10);

/// Whether a chat's folder has a page to preview, as last seen.
struct PagePeek {
    dir: String,
    has: bool,
    /// When it was last looked at.
    at: Option<Instant>,
    /// The look under way.
    answer: Option<std::sync::mpsc::Receiver<bool>>,
}

/// The GlassBox app.
pub struct GlassBoxApp {
    /// Every shown chat's events: the window title, the taskbar icon and the attention ladder
    /// read it (see [`crate::chats`]).
    model: Model,
    /// The chats shown, a model per chat, and the main view's chat.
    chats: Chats,
    /// What Claude is doing in every shown chat (the title, icon and attention ladder).
    glance_all: Glance,
    ingest: Ingest,
    ipc: IpcStatus,
    settings: Settings,
    /// `config.toml`, where the settings are kept.
    config: crate::config::ConfigFile,
    settings_dirty: Option<Instant>,
    /// The window had focus last frame (focus gain looks for edits to `config.toml`).
    was_focused: bool,
    /// `state.json`: the remembered layout.
    ui_state: crate::ui_state::StateStore,
    /// Putting the windows back where they were, and noting where they are.
    place: crate::place::Placer,
    read_files: Arc<AtomicBool>,
    hud: bool,
    pinned: bool,
    quality: QualitySetting,
    transparent_surface: bool,
    headless: bool,
    window_alpha: crate::window_alpha::WindowAlpha,
    /// macOS: the window on every Space while pinned or in HUD mode.
    spaces: crate::spaces::Spaces,
    /// A `Fullscreen(true)` held back until the window left every Space (macOS, see
    /// [`Self::send`]).
    fullscreen_pending: bool,
    /// macOS: leaving full-screen drops the window level, raised again here (see
    /// [`crate::spaces::Relevel`]).
    relevel: crate::spaces::Relevel,
    viewport: Option<Viewport>,
    /// The look in use instead of the panels, if any.
    look: crate::look_view::LookView,
    /// The chat a look shows (see [`Self::pick_look_chat`]).
    look_chat: Option<SessionKey>,
    /// A look fills the main view (as of the last frame).
    look_drawn: bool,
    /// When the pointer last moved over a full-screen look, which has no header.
    look_pointer_at: Option<Instant>,
    /// The request of the live chat the user has had before them (its chat and when it began),
    /// while a look may be showing the past.
    look_request: Option<(SessionKey, u64)>,
    /// The folder last checked for a page to preview.
    preview_page: Option<PagePeek>,
    gpu_name: String,
    hotkeys: Hotkeys,
    /// A Wayland limit (keep on top, HUD docking) was explained this run: said once.
    wayland_told: bool,
    /// The tray icon and its menu (none in headless renders and tests).
    tray: Tray,
    /// Native notifications and the chime, and the OS for "Jump to chat" (disabled in headless
    /// renders and tests).
    notifier: crate::notify::Notifier,
    /// The shown chats' states, handed to the notifier (kept to reuse its allocation).
    notify_buf: Vec<crate::notify::ChatNow>,
    /// The chats a focused GlassBox window shows (kept to reuse its allocation).
    notify_front: Vec<SessionKey>,
    wake: Waker,
    wake_pending: Arc<AtomicBool>,
    preview: Option<PreviewServer>,
    last_preview_gen: u64,
    otel: Option<OtelReceiver>,
    /// Why the usage receiver could not start.
    otel_error: Option<String>,
    /// The notice about telemetry sent without this install's key was raised (once a run).
    otel_keyless_noticed: bool,
    /// The usage receiver's per-install secret, loaded on first use (see [`crate::otel`]).
    usage_key: Option<String>,
    /// The main window's view: its panels and all they remember.
    main: ViewState,
    /// Chats in windows of their own.
    popouts: PopOuts,
    /// The main view's panels in windows of their own.
    panel_windows: crate::panel_popout::PanelWindows,
    /// The chat strip under the header.
    strip: StripState,
    /// The revision of the strip's manual order last handed to `state.json`.
    strip_saved: u64,
    /// The theme mode and colours last handed to the palette (see [`Self::apply_appearance`]).
    appearance_applied: (theme::Mode, theme::Overrides),
    /// The main window shows the overview of every chat.
    overview: bool,
    overview_state: OverviewState,
    /// A sideways swipe over the main view (it switches chats).
    swipe: Swipe,
    /// The main view sliding in after a switch.
    slide: Option<Slide>,
    /// Where the main view was drawn last frame, and where its panels scroll sideways (no swipe
    /// there).
    main_rect: Option<Rect>,
    swipe_block: Vec<Rect>,
    /// Which view of the main window takes the selection keys.
    key_focus: KeyFocus,
    stats: FrameStats,
    toasts: Toasts,
    settings_ui: SettingsUiState,
    clock: AnimClock,
    os_motion: OsMotionPref,
    /// Reduce Motion as last applied to egui's style.
    reduce_applied: Option<bool>,
    /// UI zoom as last handed to egui.
    zoom_applied: f32,
    last_event_at: Option<Instant>,
    last_frame_at: Option<Instant>,
    /// The loop last alerted about, and loops the user dismissed.
    loop_alerted: Option<u64>,
    dismissed_loops: HashSet<u64>,
    /// The latest loop alerts posted, with their chat (at most [`MAX_LOOP_TOASTS`]): a chat turned
    /// off takes its alerts back ([`Self::retire_alerts`]).
    loop_toasts: VecDeque<(SessionKey, String)>,
    /// The global model's [`Model::retired_rev`] the alerts were last checked against.
    retired_seen: u64,
    /// The window title as last sent.
    title: TitleTracker,
    /// The window and taskbar icon (the state badge).
    icon: attention::WindowIcon,
    ladder: Ladder,
    /// The attention glow to paint, from the ladder's last step.
    glow: Option<(Color32, f32)>,
    /// Mouse passthrough (HUD click-through) as last sent to the window.
    passthrough: bool,
    /// HUD mode as last applied to the window (decorations, level, size).
    hud_applied: bool,
    /// Where the window was before HUD mode.
    restore_geom: Option<RestoreGeom>,
    /// The window opened as the HUD (`--hud`, `hud.start_in_hud`): it never was the main window,
    /// so leaving goes to the geometry noted at the last run instead.
    hud_at_start: bool,
    /// Until when the main window's geometry is not noted (it is still coming back from HUD).
    geom_settle_until: Option<Instant>,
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
    /// Test hook: the app's clock stopped at this time ([`GlassBoxApp::test_freeze_time`]).
    #[cfg(test)]
    test_frozen: Option<(Instant, u64)>,
    /// Chats still to pop out on their own, for memory measurements only
    /// (`GLASSBOX_MEASURE_POPOUTS=N`, set by `scripts/measure-ram.ps1 -PopOuts N`; 0 otherwise).
    measure_popouts: usize,
    /// Site icons for the research views (fetched only with `research.site_icons` on).
    favicons: Favicons,
    /// Recent Codex chats found on disk, for the strip's "+" menu (none looked for in headless
    /// renders unless a test names a Codex home).
    codex_disk: crate::codex_disk::CodexDisk,
    /// Test hook: the window commands sent for the HUD (there is no real window in tests).
    #[cfg(test)]
    test_commands: Vec<ViewportCommand>,
    /// Test hook: how often a chat turned on brought the window forward.
    #[cfg(test)]
    test_chat_focus: usize,
    /// Test hook: the panel windows brought to the front, in order.
    #[cfg(test)]
    test_raised_panels: Vec<PanelId>,
    /// What the empty state takes the `/glassbox` command's install for (tests never read the
    /// real one).
    #[cfg(test)]
    test_skill: Option<onboarding::SkillCheck>,
    /// Test hook: the monitor work area to report, in points (tests have no monitor).
    #[cfg(test)]
    test_monitor: Option<Rect>,
    /// Test hook: the window's outer rect to report (tests have no window).
    #[cfg(test)]
    test_outer: Option<Rect>,
    /// Test hook: the header takes the usage receiver as listening (tests open no port).
    #[cfg(test)]
    test_usage_on: bool,
}

impl GlassBoxApp {
    /// Builds the app inside the eframe creator (on the main thread).
    pub fn new(cc: &eframe::CreationContext<'_>, opts: StartOptions) -> GlassBoxApp {
        let ctx = cc.egui_ctx.clone();
        // The palette the settings ask for, before the first styling.
        let appearance = opts.settings.appearance();
        theme::set_appearance(appearance.0, &appearance.1);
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

        // Before the ingest thread normalises its first event.
        glassbox_core::redact::set_enabled(opts.settings.redact_secrets);
        let read_files = Arc::new(AtomicBool::new(opts.settings.read_files_from_disk));
        // The chats turned on in earlier runs.
        let watched = opts
            .watch_path
            .as_deref()
            .map(|p| glassbox_core::watch::WatchList::load(p, glassbox_core::now_ms()))
            .unwrap_or_default();
        let gate = Arc::new(Gate::new(opts.settings.chats, watched));
        opts.settings.apply_providers(&gate);
        gate.set_auto_watch(opts.settings.auto_watch_new);
        let (early_queue, ipc) = match opts.ipc {
            Ok(early) => {
                // Envelopes that came before the UI are handled by the ingest thread, which
                // wakes the UI for what they show.
                (
                    Some(early.queue),
                    IpcStatus {
                        endpoint: early.endpoint,
                        stats: Some(early.stats),
                        error: None,
                    },
                )
            }
            Err(e) => (
                None,
                IpcStatus {
                    endpoint: glassbox_core::paths::ipc_endpoint().to_string(),
                    stats: None,
                    error: (!opts.headless).then_some(e),
                },
            ),
        };
        let ingest = Ingest::spawn(
            Arc::clone(&read_files),
            Arc::clone(&wake),
            gate,
            early_queue,
        );
        let chats = Chats::new(
            Arc::clone(&ingest.gate),
            Some(ingest.commands.clone()),
            opts.watch_path.clone(),
        );

        // Zen mode or a look: no scene, so none of its GPU resources either (see `sync_zen`).
        let (viewport, gpu_name) = match cc.wgpu_render_state.as_ref() {
            Some(rs) if !opts.settings.zen && opts.settings.look.0.is_none() => {
                let vp = Viewport::new(rs);
                let name = vp.gpu_name().to_string();
                (Some(vp), name)
            }
            Some(rs) => (None, rs.adapter.get_info().name),
            None => (None, "no GPU render state".to_string()),
        };

        // Wayland ignores global hotkeys, window levels, positions and focus requests.
        let wayland = !opts.headless && crate::hotkeys::is_wayland(cc);
        if wayland {
            log::info!(
                "Wayland session: no global hotkeys, keep-on-top, HUD docking or focus requests"
            );
        }
        let hotkeys = if opts.headless {
            Hotkeys::disabled()
        } else {
            Hotkeys::register(Arc::clone(&wake), &opts.settings, wayland)
        };
        let mut toasts = Toasts::default();
        for e in &hotkeys.errors {
            let text = format!("hotkey: {e}");
            log::warn!("{text}");
            toasts.push(text, Level::Warning, Some(NoticeAction::ChangeShortcut));
        }
        // Headless renders (tests) never create a tray icon, show a notification or play a
        // sound.
        let tray_state = TrayState {
            auto_watch: opts.settings.auto_watch_new,
            zen: opts.settings.zen,
        };
        let (tray, desk) = if opts.headless {
            (Tray::disabled(), crate::desktop::disabled())
        } else {
            (
                Tray::create(Arc::clone(&wake), tray_state),
                crate::desktop::system(),
            )
        };
        if let Some(e) = &tray.error {
            log::warn!("no tray icon: {e}");
        }

        // Site icons live beside the settings, in the data folder (headless renders never fetch).
        let favicons = Favicons::new(
            opts.settings_path
                .parent()
                .unwrap_or(Path::new("."))
                .join("favicons"),
            Favicons::platform_fetcher().filter(|_| !opts.headless),
        );
        let config = crate::config::ConfigFile::new(opts.settings_path, opts.settings.clone());
        // Headless renders never write it.
        let mut ui_state = crate::ui_state::StateStore::load(
            (!opts.headless).then(glassbox_core::paths::app_state_file),
        );
        // The chips' order from last run (with the rest of the layout, when it is restored).
        let mut strip = StripState::default();
        if opts.settings.restore_layout {
            strip.restore(&ui_state.state().strip.order);
        }
        let strip_saved = strip.manual().0;
        // `layout.restore_last` off: the automatic layout, the windows where the platform puts
        // them (what changes from now on is still noted, for a start with it on).
        if !opts.settings.restore_layout {
            ui_state.forget_layout();
        }
        let place = crate::place::Placer::new(
            ui_state.state().windows.main.clone().filter(|_| !opts.hud),
            ui_state.state().windows.popouts.clone(),
        );
        let dock = crate::dock_ui::prefs_of(ui_state.state());
        let mut app = GlassBoxApp {
            model: Model::new(DEFAULT_CAPACITY),
            chats,
            glance_all: glance::build(&Model::new(1), None, 0),
            ingest,
            ipc,
            main: ViewState::new(ViewId::MAIN, opts.settings.follow_newest_file),
            popouts: PopOuts::default(),
            panel_windows: crate::panel_popout::PanelWindows::default(),
            strip,
            strip_saved,
            appearance_applied: appearance,
            overview: false,
            overview_state: OverviewState::default(),
            swipe: Swipe::default(),
            slide: None,
            main_rect: None,
            swipe_block: Vec::new(),
            key_focus: KeyFocus::default(),
            settings: opts.settings,
            config,
            settings_dirty: None,
            was_focused: false,
            ui_state,
            place,
            read_files,
            hud: false,
            pinned: opts.pinned,
            quality: opts.quality,
            transparent_surface: opts.transparent_surface,
            headless: opts.headless,
            window_alpha: crate::window_alpha::WindowAlpha::default(),
            spaces: crate::spaces::Spaces::default(),
            fullscreen_pending: false,
            relevel: crate::spaces::Relevel::default(),
            viewport,
            look: crate::look_view::LookView::default(),
            look_chat: None,
            look_drawn: false,
            look_pointer_at: None,
            look_request: None,
            preview_page: None,
            gpu_name,
            hotkeys,
            wayland_told: false,
            tray,
            notifier: crate::notify::Notifier::new(desk),
            notify_buf: Vec::new(),
            notify_front: Vec::new(),
            wake,
            wake_pending,
            preview: None,
            last_preview_gen: 0,
            otel: None,
            otel_error: None,
            otel_keyless_noticed: false,
            usage_key: None,
            stats: FrameStats::new(),
            toasts,
            settings_ui: SettingsUiState::default(),
            clock: AnimClock::new(Instant::now(), glassbox_core::now_ms()),
            os_motion: OsMotionPref::default(),
            reduce_applied: None,
            zoom_applied: ui_scale,
            last_event_at: None,
            last_frame_at: None,
            loop_alerted: None,
            dismissed_loops: HashSet::new(),
            loop_toasts: VecDeque::new(),
            retired_seen: 0,
            title: TitleTracker::default(),
            icon: attention::WindowIcon::default(),
            ladder: Ladder::default(),
            glow: None,
            passthrough: false,
            hud_applied: false,
            restore_geom: None,
            hud_at_start: opts.hud,
            geom_settle_until: None,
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
            test_frozen: None,
            favicons,
            codex_disk: crate::codex_disk::CodexDisk::new(
                (!opts.headless)
                    .then(glassbox_core::paths::codex_home)
                    .flatten(),
            ),
            measure_popouts: if cfg!(test) {
                0
            } else {
                std::env::var("GLASSBOX_MEASURE_POPOUTS")
                    .ok()
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .map_or(0, |n| n.min(crate::popout::MAX_POPOUTS))
            },
            #[cfg(test)]
            test_commands: Vec::new(),
            #[cfg(test)]
            test_chat_focus: 0,
            #[cfg(test)]
            test_raised_panels: Vec::new(),
            #[cfg(test)]
            test_skill: None,
            #[cfg(test)]
            test_monitor: None,
            #[cfg(test)]
            test_outer: None,
            #[cfg(test)]
            test_usage_on: false,
        };
        app.main.dock = dock;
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
        #[cfg(test)]
        if let Some(frozen) = self.test_frozen {
            return frozen;
        }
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
                .main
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

    /// Writes the settings to `config.toml`. Returns the settings now in the file when edits
    /// made to it outside the app were merged in (the app then adopts them).
    fn save_settings_now(&mut self) -> Option<Settings> {
        self.settings_dirty = None;
        if self.headless {
            return None;
        }
        match self.config.save(&self.settings) {
            Ok(merged) => (merged != self.settings).then_some(merged),
            Err(e) => {
                self.notice(format!("cannot save settings: {e}"), Level::Warning, None);
                None
            }
        }
    }

    /// Takes settings read from `config.toml` (edited outside the app) and applies what changed.
    /// Most settings are read where they are used; these need a hand.
    fn adopt_settings(&mut self, ctx: &egui::Context, new: Settings) {
        let old = std::mem::replace(&mut self.settings, new);
        let new = &self.settings;
        self.read_files
            .store(new.read_files_from_disk, Ordering::Relaxed);
        glassbox_core::redact::set_enabled(new.redact_secrets);
        if new.chats != old.chats {
            self.chats.set_mode(new.chats);
        }
        new.apply_providers(self.chats.gate());
        self.apply_hotkeys();
        let new = &self.settings;
        if new.quality != old.quality {
            self.quality = new.quality;
        }
        if new.hud_corner != old.hud_corner {
            self.hud_free = false;
        }
        if new.follow_newest_file != old.follow_newest_file {
            let follow = new.follow_newest_file;
            for view in self.views_mut() {
                view.code.follow = follow;
            }
        }
        if self.settings.usage_receiver_enabled != old.usage_receiver_enabled {
            self.set_usage_receiver(self.settings.usage_receiver_enabled);
        }
        if self.settings.pinned != old.pinned {
            // As `set_pinned`, without marking a save: the file already says so.
            self.pinned = self.settings.pinned;
            let level = if self.pinned || self.hud {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            };
            self.send(ctx, ViewportCommand::WindowLevel(level));
        }
    }

    /// Picks up edits to `config.toml`: on focus gain, else at most once a second while the app
    /// is awake anyway (never on a timer), and only when the file's modification time changed.
    fn reload_settings(&mut self, ctx: &egui::Context, now: Instant) {
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(false));
        let gained = focused && !self.was_focused;
        self.was_focused = focused;
        if let Some(new) = self.config.poll(now, gained, &self.settings) {
            self.adopt_settings(ctx, new);
        }
        // A save held back while the file was broken is made now that it is usable again.
        if self.config.take_retry() {
            self.mark_settings_dirty();
            self.clock.want(now + SAVE_DEBOUNCE, Class::Indicator);
        }
    }

    /// Sends a window command (recorded in tests, which have no window).
    fn send(&mut self, ctx: &egui::Context, cmd: ViewportCommand) {
        // macOS: a window on every Space (pinned, or the HUD) cannot go full-screen; hold the
        // command until the next logic pass has taken the flags off (see `crate::spaces`).
        if matches!(cmd, ViewportCommand::Fullscreen(true)) && self.spaces.holds_fullscreen_back() {
            self.fullscreen_pending = true;
            ctx.request_repaint();
            return;
        }
        #[cfg(test)]
        self.test_commands.push(cmd.clone());
        ctx.send_viewport_cmd(cmd);
    }

    /// Enters or leaves the HUD capsule; the window follows at once (see [`Self::sync_hud`]).
    fn set_hud(&mut self, ctx: &egui::Context, on: bool) {
        self.hud = on;
        self.sync_hud(ctx);
        if on && self.settings.hud_click_through && !self.hotkeys.hud_escape_available() {
            let why = match self.hotkeys.label(HotkeyAction::ToggleHud) {
                Some(k) if self.hotkeys.wayland() => {
                    format!("{k} cannot work system-wide on Wayland")
                }
                Some(k) => format!("the {k} hotkey is unavailable"),
                None => "the HUD hotkey is off".to_string(),
            };
            self.notice(
                format!("HUD without click-through: {why}, so the window stays clickable"),
                Level::Warning,
                Some(NoticeAction::ChangeShortcut),
            );
        }
        if on {
            self.tell_wayland_once(
                "On Wayland the HUD cannot stay on top or dock in a corner: the compositor places it",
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

    /// Leaving HUD mode: the window goes back to where it was, maximized or fullscreen as it
    /// was. A maximized or fullscreen window (or one that opened as the HUD) has no normal
    /// geometry of its own: it goes back to the one last noted for the next start (`state.json`),
    /// so un-maximizing it later finds its old size.
    fn leave_hud_geometry(&mut self, ctx: &egui::Context) {
        let geom = self.restore_geom.take();
        let maximized = geom.is_some_and(|g| g.maximized);
        let fullscreen = geom.is_some_and(|g| g.fullscreen);
        let noted = match geom {
            Some(g) if !g.maximized && !g.fullscreen && g.size.is_some() => None,
            _ => self.ui_state.state().windows.main.clone(),
        };
        if let Some(noted) = noted {
            let noted = crate::ui_state::MainWindow {
                maximized: geom.map_or(noted.maximized, |_| maximized),
                ..noted
            };
            let monitors = self.place.monitors();
            for cmd in crate::place::restore_commands(
                &noted,
                ctx.pixels_per_point(),
                ctx.zoom_factor(),
                monitors.as_deref(),
            ) {
                self.send(ctx, cmd);
            }
        } else {
            let size = geom
                .and_then(|g| g.size)
                .map_or(DEFAULT_INNER_SIZE, |s| s.max(RESTORE_MIN_SIZE));
            self.send(ctx, ViewportCommand::InnerSize(size));
            if let Some(p) = geom.and_then(|g| g.pos) {
                self.send(ctx, ViewportCommand::OuterPosition(p));
            }
            if maximized {
                self.send(ctx, ViewportCommand::Maximized(true));
            }
        }
        if fullscreen {
            self.send(ctx, ViewportCommand::Fullscreen(true));
        }
        // Noted again once it is back (a frame then, so it is noted even when nothing moves).
        let at = self.now().0 + GEOM_SETTLE;
        self.geom_settle_until = Some(at);
        self.clock.want(at, Class::Indicator);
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
            return Some((format!("Not connected: {e}"), *theme::WARN));
        }
        self.hud_notice.as_ref().map(|(text, level)| {
            let color = if matches!(level, Level::Error) {
                *theme::ERR
            } else {
                *theme::WARN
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
        self.replay_kind
            .unwrap_or_else(|| self.main.glance.shown_kind())
    }

    /// The HUD is drawn in the look rather than as the capsule.
    fn hud_wears_look(&self) -> bool {
        self.settings.look_hud && self.settings.look.0.is_some() && self.look_chat.is_some()
    }

    /// Picks the chat a look shows: the one picked in the strip, else the one it shows already
    /// (a look shows one chat, and must not jump to another with every event), else the latest.
    /// Only a chat that needs the user takes its place. `None` while there is nothing to draw:
    /// the panels, the first-start card or the plain HUD show then.
    fn pick_look_chat(&mut self, ctx: &egui::Context, now_ms: u64) {
        self.answer_first(ctx);
        // Looking back, it stays with the chat looked at.
        let back = self.main.timeline.replay_seq.is_some();
        let set = self.settings.look.0.is_some();
        // A look goes on over one chat, not over all of them.
        if set && !self.look.is_on() {
            self.overview = false;
        }
        self.look_chat = if set {
            let old = self.look_chat.take();
            let rows = self.chats.list(&self.model, now_ms);
            let live = self.chats.main_model(&self.model);
            let there = |k: &SessionKey| {
                live.sessions().contains_key(k) && rows.iter().any(|r| r.key == *k)
            };
            match &self.main.session {
                Some(k) => Some(k.clone()).filter(there),
                None => {
                    let needs =
                        |k: &SessionKey| live.run_state(k, now_ms).kind == RunKind::NeedsYou;
                    let latest = Some(self.main.glance.view.session.clone()).filter(there);
                    match old.filter(there) {
                        Some(k) if back || needs(&k) => Some(k),
                        Some(k) => latest.filter(needs).or(Some(k)),
                        None => latest,
                    }
                }
            }
        } else {
            None
        };
    }

    /// A new request for the user ends looking back where nothing else would tell of it: in the
    /// HUD and in a full-screen look. (A window with its header says so there.)
    fn answer_first(&mut self, ctx: &egui::Context) {
        let view = &self.main.glance.view;
        let request =
            (view.kind == RunKind::NeedsYou).then(|| (view.session.clone(), view.since_ms));
        let back = self.main.timeline.replay_seq.is_some();
        let bare = self.hud || ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        if back && !bare && request.is_some() {
            // Still to be told should the window become one of those.
            return;
        }
        if back && self.look_chat.is_some() && request.is_some() && request != self.look_request {
            self.main.go_live();
        }
        self.look_request = request;
    }

    /// The HUD window's size now: the capsule or the card, or room for an open dialog.
    fn hud_window_size(&self) -> Vec2 {
        let size = if self.hud_wears_look() {
            crate::look_view::hud_size(self.settings.look_hud_size)
        } else {
            hud::hud_size(self.hud_kind(), self.hud_expanded)
        };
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
            if self.hud {
                // The HUD opens on what happens now; a look's can go back from there.
                self.main.go_live();
            }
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
                // A window that opened as the HUD has no geometry of its own to go back to.
                self.restore_geom = if std::mem::take(&mut self.hud_at_start) {
                    None
                } else {
                    Some(RestoreGeom {
                        pos: outer.map(|o| o.min),
                        size: inner.or(outer).map(|r| r.size()),
                        maximized,
                        fullscreen,
                    })
                };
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
                self.leave_hud_geometry(ctx);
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
            if !self.hud_expanded
                && self.settings.hud_expanded_on_hover
                && !self.hud_wears_look()
                && !self.dialog_open()
            {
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
        let kind = self.main.glance.shown_kind();
        let since_done = now_ms.saturating_sub(self.main.glance.view.since_ms);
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

    /// Explains a Wayland limit, once a run (nothing elsewhere).
    fn tell_wayland_once(&mut self, text: &str) {
        if self.hotkeys.wayland() && !self.wayland_told {
            self.wayland_told = true;
            self.notice(text, Level::Warning, None);
        }
    }

    /// Takes the shortcuts of the settings after an edit: registers again what changed and
    /// reports what failed (HUD click-through follows on the next frame).
    fn apply_hotkeys(&mut self) {
        for e in self.hotkeys.apply(&self.settings) {
            self.notice(
                format!("hotkey: {e}"),
                Level::Warning,
                Some(NoticeAction::ChangeShortcut),
            );
        }
    }

    fn set_pinned(&mut self, ctx: &egui::Context, on: bool) {
        if on {
            self.tell_wayland_once(
                "Keep on top is not available on Wayland: the compositor decides which window is on top",
            );
        }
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

    /// The usage receiver's per-install secret: `usage-receiver.key` next to the config file,
    /// created on first use. If it cannot be stored, a key for this run only.
    fn usage_key(&mut self) -> String {
        if let Some(k) = &self.usage_key {
            return k.clone();
        }
        let dir = self
            .config
            .path()
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(glassbox_core::paths::data_dir, Path::to_path_buf);
        let key = crate::otel::load_or_create_key(&dir).unwrap_or_else(|e| {
            log::warn!("usage receiver key not stored ({e}); using one for this run");
            crate::preview::random_token()
        });
        self.usage_key = Some(key.clone());
        key
    }

    /// Raises, once a run, a notice that telemetry reaches the usage receiver without this
    /// install's key (an exporter set up before the key existed), pointing at the settings
    /// where the new setup is. The receiver wakes the UI only for the first such request.
    fn note_keyless_usage(&mut self) {
        let keyless = self
            .otel
            .as_ref()
            .map_or(0, |o| o.stats().unauthorized.load(Ordering::Relaxed));
        if keyless_notice_due(self.otel_keyless_noticed, keyless) {
            self.otel_keyless_noticed = true;
            self.notice(
                "usage receiver: Claude Code's telemetry arrives without this install's key and \
                 is ignored; copy the new setup from Settings > Advanced > Token and cost usage",
                Level::Warning,
                Some(NoticeAction::OpenSettings(SettingsSection::Usage)),
            );
        }
    }

    fn set_usage_receiver(&mut self, on: bool) {
        if on && self.otel.is_none() {
            let w = Arc::clone(&self.wake);
            let key = self.usage_key();
            match OtelReceiver::start(
                crate::otel::DEFAULT_ADDR,
                key,
                self.ingest.envelopes.clone(),
                Arc::new(move || w()),
            ) {
                Ok(r) => {
                    self.otel = Some(r);
                    self.otel_error = None;
                    self.reply("usage receiver listening on 127.0.0.1:4318");
                }
                Err(e) => {
                    let text = crate::otel::bind_error_text(&e);
                    self.notice(
                        format!("usage receiver: cannot listen on 127.0.0.1:4318: {text}"),
                        Level::Error,
                        Some(NoticeAction::OpenSettings(SettingsSection::Usage)),
                    );
                    self.otel_error = Some(text);
                }
            }
        } else if !on {
            self.otel = None;
            self.otel_error = None;
        }
    }

    /// Clears the models (and cuts the shown chats' histories, so no backfill brings them back);
    /// returns the chats' clear marks from before, for an undo.
    fn reset(&mut self) -> ClearMarks {
        let (_, now_ms) = self.now();
        let marks = self.chats.clear_history(&self.model, now_ms);
        self.model.clear();
        self.chats.clear();
        for view in self.views_mut() {
            view.reset();
        }
        // A pop-out stays on its chat.
        for p in &mut self.popouts.list {
            p.view.session = Some(p.key.clone());
        }
        self.last_preview_gen = 0;
        if let Some(vp) = &mut self.viewport {
            vp.reset_camera();
        }
        marks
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
        let shots = self.chats.own_pictures(&self.model);
        let held = self.undo.iter().flat_map(|u| &u.shots).chain(&shots);
        let kept = held.map(|i| i.bytes().len()).sum::<usize>()
            + self.undo.as_ref().map_or(0, |u| clear_bytes(&u.model));
        if clear_bytes(&self.model).saturating_add(kept) > self.undo_limit {
            self.ask_clear(ctx);
            return;
        }
        let (now, _) = self.now();
        let merged = self.undo.is_some();
        let mut undo = match self.undo.take() {
            Some(mut u) => {
                replay_onto(&mut u.model, self.model.events());
                u.session_filter = self.main.session.take().or(u.session_filter);
                u.selected = self.main.selected.take().or(u.selected);
                u.files_selected = self.main.files_selected.take().or(u.files_selected);
                u.at = now;
                u
            }
            None => ClearUndo {
                model: Box::new(self.model.clone()),
                session_filter: self.main.session.clone(),
                selected: self.main.selected.clone(),
                files_selected: self.main.files_selected.clone(),
                marks: ClearMarks::default(),
                shots: Vec::new(),
                at: now,
            },
        };
        undo.shots.extend(shots);
        let n = undo.model.events().len();
        let marks = self.reset();
        if !merged {
            // An earlier clear still undoable keeps the marks from before it.
            undo.marks = marks;
        }
        self.undo = Some(undo);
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
        let _ = self.reset();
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
        // The chats' shards are built again from the global model (and their transcripts, all of
        // them again).
        self.chats.restore_history(undo.marks);
        self.chats.clear();
        // While `undo.shots` holds their pictures.
        let shown = self.chats.active().cloned();
        for k in self.popouts.list.iter().map(|p| p.key.clone()).chain(shown) {
            self.chats.ensure_shard(&k, &self.model);
        }
        drop(undo.shots);
        let seen_seq = self.chats.main_model(&self.model).last_seq();
        let main = &mut self.main;
        main.replay_cache = None;
        main.session = main.session.take().or(undo.session_filter);
        main.selected = main.selected.take().or(undo.selected);
        main.files_selected = main.files_selected.take().or(undo.files_selected);
        if let Some(p) = &main.files_selected {
            main.code.focus(p);
        }
        main.code.mark_seen(seen_seq);
        for key in &self.dismissed_loops {
            main.activity.dismiss_loop(*key);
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
            ui.add_space(10.0);
            let cancel_id = ui
                .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let clear =
                        egui::Button::new(egui::RichText::new("Clear").color(theme::BG).strong())
                            .fill(theme::ERR)
                            .min_size(vec2(72.0, theme::CONTROL_H));
                    if ui.add(clear).clicked() {
                        confirm = true;
                    }
                    let resp =
                        ui.add(egui::Button::new("Cancel").min_size(vec2(72.0, theme::CONTROL_H)));
                    if resp.clicked() {
                        cancel = true;
                    }
                    resp.id
                })
                .inner;
            // Enter clears, unless it is meant for a focused Cancel (egui turns that Enter into
            // a click on it). Not the Enter that activated what opened the dialog either (egui
            // leaves it unconsumed).
            if ui.input(|i| i.key_pressed(egui::Key::Enter))
                && !ui.memory(|m| m.has_focus(cancel_id))
                && ui.ctx().cumulative_pass_nr() > self.clear_opened_pass
            {
                confirm = true;
            }
        });
        // Cancel (or Esc, or a click outside) always wins: it never clears.
        if cancel || modal.should_close() {
            self.clear_confirm = false;
        } else if confirm {
            self.confirm_clear();
        }
    }

    /// Warns once per detected doom loop (unless the user dismissed it).
    fn alert_loops(&mut self) {
        let Some(alert) = self.main.problems.active_loop() else {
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
        let text = crate::activity::loop_message(alert.kind, &label, alert.count);
        let session = self.main.problems.loop_session(alert.key).cloned();
        self.post_loop_alert(session, text);
    }

    /// Shows a loop alert, remembered with its chat (`session`) so that turning the chat off
    /// takes it back.
    fn post_loop_alert(&mut self, session: Option<SessionKey>, text: String) {
        if let Some(session) = session {
            self.loop_toasts.retain(|(_, t)| *t != text);
            self.loop_toasts.push_back((session, text.clone()));
            while self.loop_toasts.len() > MAX_LOOP_TOASTS {
                self.loop_toasts.pop_front();
            }
        }
        self.notice(text, Level::Warning, None);
    }

    /// Takes back the loop alerts of chats retired from the global model (turned off, see
    /// [`Chats::sync_retired`]): their toasts fade out and the glance tiers drop their mark.
    fn retire_alerts(&mut self, now: Instant) {
        let model = &self.model;
        let gone: Vec<SessionKey> = self
            .loop_toasts
            .iter()
            .filter(|(s, _)| model.is_retired(s))
            .map(|(s, _)| s.clone())
            .collect();
        for s in gone {
            self.take_back_loop_alerts(&s, now);
        }
    }

    /// Takes back the loop alerts of `session` (a chat turned off, even one the global model
    /// never saw, whose history came from a backfill into its shard alone): their toasts fade
    /// out and the glance tiers drop their mark.
    fn take_back_loop_alerts(&mut self, session: &SessionKey, now: Instant) {
        let (gone, kept): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut self.loop_toasts)
            .into_iter()
            .partition(|(s, _)| s == session);
        self.loop_toasts = kept;
        for (_, text) in gone {
            self.toasts.dismiss_text(&text, now);
            if self.hud_notice.as_ref().is_some_and(|(t, _)| *t == text) {
                self.hud_notice = None;
            }
        }
    }

    /// The live state and all that mirrors it: problems and loop alerts, the glance, the window
    /// title and icon, and the attention ladder. Runs in `logic`, so it keeps running while the
    /// window is minimised or hidden (eframe then skips `ui`), which is when the taskbar flash
    /// matters most. `frame` is `None` in tests.
    fn update_live_state(&mut self, ctx: &egui::Context, frame: Option<&eframe::Frame>) {
        let now = self.clock.now();
        let (_, now_ms) = self.now();
        let main = &mut self.main;
        // The main view's chat from its own model (exact, with its backfilled history); the
        // title, icon and alerts from every shown chat.
        // Only the chats listed count: one turned off keeps its events in the global model (until
        // a clear) but neither shows nor alerts.
        let shown = self.chats.shown_keys(&self.model);
        let live = self.chats.main_model(&self.model);
        main.problems
            .update(live, main.session.as_ref(), &Thresholds::default());
        main.glance = match main.session.as_ref() {
            Some(k) => glance::build(live, Some(k), now_ms),
            None => glance::build_among(live, &shown, now_ms),
        };
        self.glance_all = glance::build_among(&self.model, &shown, now_ms);
        self.alert_loops();
        // A time already past changes nothing (asking for it would wake every frame).
        if let Some(at) = self.glance_changes_at().filter(|&at| at > now_ms) {
            // Nothing ticks until then: wake once, so the title, badge and pill follow.
            let left = at.saturating_sub(now_ms).saturating_add(1);
            self.clock
                .want(now + Duration::from_millis(left), Class::Afterglow);
        }
        if let Some(title) = self.title.update(&self.glance_all) {
            ctx.send_viewport_cmd(ViewportCommand::Title(title));
        }
        self.icon.update(ctx, frame, self.glance_all.shown_kind());
        self.tray.set_kind(self.glance_all.shown_kind());
        self.notify(ctx, &shown, now, now_ms);
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        self.ladder.reduce_motion = self.reduce_motion(now);
        let out = self
            .ladder
            .step(&self.glance_all, now_ms, focused, &self.settings);
        self.apply_ladder(ctx, &out, now, now_ms);
        self.glow = out.glow;
    }

    /// Notifications for the shown chats (see [`crate::notify`]): never for a chat a focused
    /// GlassBox window shows. Asks for a wake when notices wait for the end of a burst.
    fn notify(
        &mut self,
        ctx: &egui::Context,
        shown: &HashSet<SessionKey>,
        now: Instant,
        now_ms: u64,
    ) {
        // Both buffers are kept from frame to frame and updated in place: a key is only copied
        // when a chat comes into them, so a frame with nothing new allocates nothing here.
        let mut chats = std::mem::take(&mut self.notify_buf);
        chats.retain(|c| shown.contains(&c.key));
        for key in shown {
            let (kind, since_ms, took_ms) = self.model.run_brief(key, now_ms);
            match chats.iter_mut().find(|c| &c.key == key) {
                Some(c) => {
                    c.kind = kind;
                    c.since_ms = since_ms;
                    c.took_ms = took_ms;
                }
                None => chats.push(crate::notify::ChatNow {
                    key: key.clone(),
                    kind,
                    since_ms,
                    took_ms,
                }),
            }
        }
        let main_focused = ctx.input(|i| i.viewport().focused.unwrap_or(false));
        let mut in_front = std::mem::take(&mut self.notify_front);
        let front = self
            .popouts
            .list
            .iter()
            .filter(|p| ctx.input_for(p.id, |i| i.viewport().focused.unwrap_or(false)))
            .map(|p| &p.key)
            .chain(self.main.session.iter().filter(|_| main_focused));
        if !front.clone().eq(in_front.iter()) {
            in_front.clear();
            in_front.extend(front.cloned());
        }
        let all = main_focused && (self.overview || self.main.session.is_none());
        let focus = if all {
            crate::notify::Focus::All
        } else if in_front.is_empty() {
            crate::notify::Focus::Away
        } else {
            crate::notify::Focus::Chats(&in_front)
        };
        // The name a notification gives: never the chat's prompt (Notification Center keeps a
        // history), see `Chats::notice_name`.
        let (chats_ref, model, settings) = (&self.chats, &self.model, &self.settings);
        let wake = self.notifier.step(&chats, focus, now_ms, settings, |key| {
            chats_ref.notice_name(key, model)
        });
        self.notify_buf = chats;
        self.notify_front = in_front;
        if let Some(at) = wake {
            let wait = Duration::from_millis(at.saturating_sub(now_ms));
            self.clock.want(now + wait, Class::Indicator);
        }
    }

    /// Applies what the tray asks for.
    fn apply_tray(&mut self, ctx: &egui::Context, action: TrayAction) {
        match action {
            TrayAction::ToggleAutoWatch => {
                self.settings.auto_watch_new = !self.settings.auto_watch_new;
                self.chats
                    .gate()
                    .set_auto_watch(self.settings.auto_watch_new);
                self.mark_settings_dirty();
            }
            TrayAction::Show => Self::focus_window(ctx),
            TrayAction::ToggleZen => self.set_zen(!self.settings.zen),
            TrayAction::Quit => ctx.send_viewport_cmd(ViewportCommand::Close),
        }
    }

    /// Brings `key`'s chat forward where it runs (a direct click in GlassBox; see
    /// [`glassbox_core::jump`]). When nothing can be raised, GlassBox shows the chat itself.
    fn jump_to_chat(&mut self, key: &SessionKey) {
        let target = self.chats.jump_target(key, &self.model);
        let steps = glassbox_core::jump::plan(&target.chat(key.as_str()));
        match crate::desktop::jump(self.notifier.desk(), &steps) {
            Some((_, glassbox_core::jump::Raised::Flashed)) => self.notice(
                "Windows kept that chat's window back: it is flashing on the taskbar",
                Level::Info,
                None,
            ),
            Some(_) => {}
            None => {
                self.overview = false;
                self.show_chat(Some(key.clone()));
                self.notice(
                    "Couldn't find that chat's window: it is shown here instead",
                    Level::Info,
                    None,
                );
            }
        }
    }

    /// When (Unix ms) the glance changes on its own with no event and no timer: a done or error
    /// state fades to idle, a wait for the user nothing is heard of lapses (its ticker may not
    /// run, say in the tray), and a settling implicit turn reads as done.
    fn glance_changes_at(&self) -> Option<u64> {
        let at = |g: &Glance, model: &Model| {
            let v = &g.view;
            match v.kind {
                RunKind::Done | RunKind::Error => {
                    Some(v.since_ms.saturating_add(DONE_FADES_AFTER_MS))
                }
                RunKind::NeedsYou => model
                    .sessions()
                    .get(&v.session)
                    .map(|s| s.last_ms.saturating_add(SPIN_LIMIT_MS)),
                RunKind::Working if g.settling => model
                    .sessions()
                    .get(&v.session)
                    .map(|s| s.last_ms.saturating_add(IMPLICIT_SETTLE_MS)),
                _ => None,
            }
        };
        let main = at(&self.main.glance, self.chats.main_model(&self.model));
        let all = at(&self.glance_all, &self.model);
        match (main, all) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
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
        // The escalation's sound, unless this wait already chimed (headless renders and tests
        // have a desktop that plays nothing).
        if out.beep {
            let v = &self.glance_all.view;
            self.notifier.remind(&v.session, v.since_ms, &self.settings);
        }
        if let Some(at) = out.next_wake_ms {
            let wait = Duration::from_millis(at.saturating_sub(now_ms));
            self.clock.want(now + wait, Class::Afterglow);
        }
    }

    /// The views of every window: the main window's, then the pop-outs'.
    fn views_mut(&mut self) -> impl Iterator<Item = &mut ViewState> {
        std::iter::once(&mut self.main).chain(self.popouts.views_mut())
    }

    /// A view and the live model it shows (`None`: the view is gone).
    fn view_and_model(&mut self, id: ViewId) -> Option<(&mut ViewState, &Model)> {
        if id == self.main.id {
            return Some((&mut self.main, self.chats.main_model(&self.model)));
        }
        let p = self.popouts.list.iter_mut().find(|p| p.view.id == id)?;
        let model = self.chats.model_for(&p.key).unwrap_or(&self.model);
        Some((&mut p.view, model))
    }

    /// The pill of `view` was clicked: acknowledges a wait, or jumps to the running tool.
    fn pill_clicked(&mut self, view: ViewId) {
        let in_look = self.look_drawn && view == ViewId::MAIN;
        let Some((v, _)) = self.view_and_model(view) else {
            return;
        };
        match v.glance.view.kind {
            RunKind::NeedsYou => self.ladder.ack(),
            // A look shows the running step already.
            RunKind::Working if in_look => {}
            RunKind::Working => {
                if let Some(id) = v.glance.running_tool.clone() {
                    v.jump_to_tool(id);
                }
                // Only a tier with panels has one to show.
                if v.tier.is_none_or(|t| matches!(t, Tier::Full | Tier::Strip)) {
                    v.focus_panel = Some(PanelId::Activity);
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
        match server.add_root(Path::new(root)) {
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
                if let Some(url) = self
                    .preview
                    .as_ref()
                    .and_then(|s| s.browser_url(&id, &entry))
                {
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
        match server.add_root(&dir) {
            Ok(id) => {
                if let Some(url) = server.browser_url(&id, &entry) {
                    self.open_url(url);
                }
            }
            Err(e) => self.notice(
                format!("cannot serve {}: {e}", truncate_chars(&cwd, 120)),
                Level::Warning,
                None,
            ),
        }
    }

    /// Whether the chat's folder has a page to preview. Looked up on a thread of its own (the
    /// folder may be on a drive that takes long to answer) when the folder changes and, while
    /// frames are drawn, every few seconds after that.
    fn folder_has_page(&mut self, ctx: &egui::Context, now: Instant) -> bool {
        let Some(cwd) = self.selected_or_active_cwd() else {
            self.preview_page = None;
            return false;
        };
        if self.preview_page.as_ref().is_none_or(|p| p.dir != cwd) {
            self.preview_page = Some(PagePeek {
                dir: cwd,
                has: false,
                at: None,
                answer: None,
            });
        }
        let Some(p) = self.preview_page.as_mut() else {
            return false;
        };
        match p.answer.as_ref().map(std::sync::mpsc::Receiver::try_recv) {
            Some(Err(std::sync::mpsc::TryRecvError::Empty)) => return p.has,
            Some(answer) => {
                p.has = answer.unwrap_or(false);
                p.at = Some(now);
                p.answer = None;
            }
            None => {}
        }
        if p.at
            .is_none_or(|at| now.saturating_duration_since(at) >= PAGE_PEEK_EVERY)
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let (dir, had, ctx) = (PathBuf::from(&p.dir), p.has, ctx.clone());
            let spawned = std::thread::Builder::new()
                .name("glassbox-preview-peek".into())
                .spawn(move || {
                    let has = guess_entry(&dir).is_some();
                    if tx.send(has).is_ok() && has != had {
                        ctx.request_repaint();
                    }
                });
            p.at = Some(now);
            p.answer = spawned.is_ok().then_some(rx);
        }
        p.has
    }

    fn selected_or_active_cwd(&self) -> Option<String> {
        session_cwd(
            self.chats.main_model(&self.model),
            self.main.session.as_ref(),
        )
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

    /// Applies an action asked for by `view` (or by the chrome of its window): to that view
    /// where it concerns what the view shows (see [`UiAction::is_view_scoped`]), else to the app.
    fn apply_ui_action(&mut self, ctx: &egui::Context, view: ViewId, action: UiAction) {
        if action.is_view_scoped() {
            self.apply_view_action(view, action);
            return;
        }
        match action {
            UiAction::ToggleFullscreen => {
                let on = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                self.send(ctx, ViewportCommand::Fullscreen(!on));
            }
            UiAction::Hotkey(a) => self.apply_action(ctx, a),
            UiAction::CycleQuality => self.set_quality(self.quality.next()),
            UiAction::SetQuality(q) => self.set_quality(q),
            UiAction::ToggleAbout => self.settings_ui.toggle(),
            UiAction::OpenSettingsAt(s) => self.settings_ui.open_at(s),
            UiAction::FollowChanged(f) => {
                self.settings.follow_newest_file = f;
                self.mark_settings_dirty();
            }
            UiAction::RequestClear => self.request_clear(ctx),
            UiAction::ConfirmClear => self.confirm_clear(),
            UiAction::UndoClear => self.undo_clear(),
            UiAction::SetLook(l) => {
                if self.settings.look != l {
                    self.settings.look = l;
                    self.mark_settings_dirty();
                }
            }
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
            UiAction::CopyText(text) => ctx.copy_text(text),
            UiAction::SetDensity(d) => {
                self.settings.density = d;
                self.mark_settings_dirty();
            }
            UiAction::RetryPreview => self.open_preview(),
            UiAction::SetZoom(z) => self.set_ui_scale(z),
            UiAction::WatchChat(key) => {
                if !self.chats.watch(&key) {
                    self.notice("cannot turn the chat on right now", Level::Warning, None);
                }
            }
            UiAction::ListCodexChats => {
                let enabled = self.chats.gate().provider_enabled(Provider::Codex);
                let now = self.now().0;
                self.codex_disk.want(now, enabled);
            }
            UiAction::WatchCodexChat(chat) => {
                if !self.chats.watch_codex(&chat) {
                    self.notice("cannot turn the chat on right now", Level::Warning, None);
                }
            }
            UiAction::UnwatchChat(key) => {
                if !self.chats.unwatch(&key) {
                    self.notice("cannot turn the chat off right now", Level::Warning, None);
                }
            }
            UiAction::ShowChat(key) => {
                self.overview = false;
                self.show_chat(key);
            }
            UiAction::PopOut(key) => self.pop_out(ctx, key),
            UiAction::PopIn(key) => {
                self.popouts.close(&key);
                self.overview = false;
                self.show_chat(Some(key));
                Self::focus_window(ctx);
            }
            UiAction::ClosePopOut(key) => {
                self.popouts.close(&key);
            }
            UiAction::PinPopOut(key, on) => self.popouts.set_pinned(&key, on),
            UiAction::PinChat(key, on) => {
                self.chats.set_pinned(&key, on);
            }
            UiAction::RenameChat(key, name) => {
                self.chats.set_nickname(&key, &name);
            }
            UiAction::ToggleZen => self.set_zen(!self.settings.zen),
            UiAction::JumpToChat(key) => self.jump_to_chat(&key),
            UiAction::SetOverview(on) => {
                if on {
                    // The overview shows every chat live: a replay in the main view ends.
                    self.main.go_live();
                }
                self.overview = on;
            }
            // View-scoped: applied to their view above.
            UiAction::GoLive
            | UiAction::ReplayFrom(_)
            | UiAction::TogglePlay
            | UiAction::FocusFile(_)
            | UiAction::JumpToTool(_)
            | UiAction::PillClicked
            | UiAction::DismissLoop(_)
            | UiAction::FocusPanel(_)
            | UiAction::ShowResearch(_)
            | UiAction::SelectTool(_)
            | UiAction::ClearSelection => {}
        }
    }

    /// Applies a view-scoped action to `view`; one for a view that is gone does nothing.
    fn apply_view_action(&mut self, view: ViewId, action: UiAction) {
        if let UiAction::PillClicked = action {
            self.pill_clicked(view);
            return;
        }
        if view == ViewId::MAIN && self.look_drawn {
            // The panels are out of sight: a look shows a step by looking back to it.
            match action {
                UiAction::JumpToTool(id) | UiAction::SelectTool(id) => {
                    let model = self.chats.main_model(&self.model);
                    if let Some((chat, seq, last)) = crate::look_view::moment_of_tool(model, &id) {
                        // It may be another chat's (of all of them in one feed).
                        self.look_chat = Some(chat);
                        if seq >= last {
                            self.main.go_live();
                        } else {
                            self.main.timeline.start_replay(model, seq);
                        }
                    }
                    return;
                }
                UiAction::FocusPanel(_) => return,
                _ => {}
            }
        }
        if let UiAction::DismissLoop(key) = action {
            // Loop alerts are the app's: a dismissed loop stays dismissed in every view.
            self.dismissed_loops.insert(key);
        }
        let Some((v, model)) = self.view_and_model(view) else {
            return;
        };
        match action {
            UiAction::GoLive => v.go_live(),
            UiAction::ReplayFrom(seq) => v.timeline.start_replay(model, seq),
            UiAction::TogglePlay => v.timeline.toggle_play(model),
            UiAction::FocusFile(p) => {
                v.code.focus(&p);
                v.files_selected = Some(p);
            }
            UiAction::JumpToTool(id) => v.jump_to_tool(id),
            UiAction::DismissLoop(key) => v.activity.dismiss_loop(key),
            UiAction::FocusPanel(p) => v.focus_panel = Some(p),
            UiAction::ShowResearch(id) => v.show_research(id),
            UiAction::SelectTool(id) => v.selected = Some(id),
            UiAction::ClearSelection => v.selected = None,
            other => debug_assert!(false, "not view-scoped: {other:?}"),
        }
    }

    /// Keeps the main view on the chats: the chat picked (or turned on) is the one it shows,
    /// a chat turned on brings the window forward (the HUD stays the HUD and just shows it), the
    /// view of a chat whose history arrived goes on over it, and the watch list is saved when
    /// due.
    fn sync_chats(&mut self, ctx: &egui::Context, now: Instant, now_ms: u64) {
        // A Claude Code chat that is not shown still proves the hooks work: onboarding is done.
        if !self.settings.seen_first_event && self.chats.gate().lock().hook_seen() {
            self.settings.seen_first_event = true;
            self.mark_settings_dirty();
        }
        self.chats.settle(&self.model, now_ms);
        // Chats no longer shown (turned off, or the setting changed) leave the aggregates.
        self.chats.sync_retired(&mut self.model);
        if self.model.retired_rev() != self.retired_seen {
            self.retired_seen = self.model.retired_rev();
            self.retire_alerts(now);
        }
        let focus = self.chats.take_focus().is_some();
        if focus {
            // A chat just turned on is shown (not one tile of the overview).
            self.overview = false;
        }
        if focus && !self.hud {
            #[cfg(test)]
            {
                self.test_chat_focus += 1;
            }
            Self::focus_window(ctx);
        }
        let active = self.chats.active().cloned();
        if self.main.session != active {
            self.main
                .show_chat(active, self.chats.main_model(&self.model));
        }
        let replaced = self.chats.take_replaced();
        if let Some(k) = &self.main.session
            && replaced.contains(k)
        {
            // Its history arrived: the view goes on with what the user picked meanwhile.
            self.main.refill(self.chats.main_model(&self.model));
        }
        // A chat turned off takes its window along.
        for k in self.chats.take_closed() {
            self.popouts.close(&k);
            self.strip.forget(&k);
        }
        // A chat `/clear` moved to a new session gets its window back.
        for k in self.chats.take_moved() {
            self.pop_out(ctx, k);
        }
        // The pop-outs' chats keep their shards (never evicted while shown, also while the next
        // frame drains its events before this).
        self.chats.keep_shards(self.popouts.keys());
        for p in &mut self.popouts.list {
            self.chats.ensure_shard(&p.key, &self.model);
            self.chats.use_shard(&p.key);
            if replaced.contains(&p.key)
                && let Some(m) = self.chats.model_for(&p.key)
            {
                p.view.refill(m);
            }
        }
        let (due, error) = self.chats.persist(now);
        if let Some(due) = due {
            self.clock.want(due, Class::Indicator);
        }
        if let Some(e) = error {
            self.notice(e, Level::Warning, None);
        }
    }

    /// Shows `key`'s chat in the main view (`None`: every chat at once).
    fn show_chat(&mut self, key: Option<SessionKey>) {
        self.chats.set_active(key, &self.model);
        let active = self.chats.active().cloned();
        if self.main.session != active {
            self.main
                .show_chat(active, self.chats.main_model(&self.model));
        }
    }

    /// Switches the main view to another chat (the keys, a swipe), sliding it in from the side
    /// it went to; `t` is egui's input time.
    fn switch_chat(&mut self, to: Switch, t: f64, reduce_motion: bool) -> bool {
        let order = self.strip.order().to_vec();
        let active = self.chats.active().cloned();
        let Some(next) = crate::switcher::target(&order, active.as_ref(), to) else {
            return false;
        };
        let pos = |k: Option<&SessionKey>| k.and_then(|k| order.iter().position(|o| o == k));
        let dir = match to {
            Switch::Step(d) => d.signum(),
            Switch::Nth(_) => match (pos(active.as_ref()), pos(Some(&next))) {
                (Some(a), Some(b)) if b < a => -1,
                _ => 1,
            },
        };
        self.overview = false;
        self.show_chat(Some(next));
        self.strip.switched(t);
        #[allow(clippy::cast_precision_loss)]
        let dir = dir as f32;
        self.slide = (!reduce_motion).then_some(Slide { dir, start_s: t });
        true
    }

    /// Memory measurements: pops out listed chats, one per frame, until the asked number of
    /// windows are open.
    fn measure_pop_out(&mut self, ctx: &egui::Context, now_ms: u64) {
        let next = self
            .chats
            .list(&self.model, now_ms)
            .into_iter()
            .map(|r| r.key)
            .find(|k| !self.popouts.contains(k));
        if let Some(key) = next {
            self.pop_out(ctx, key);
            self.measure_popouts -= 1;
        }
    }

    /// Opens `key`'s chat in a window of its own, or brings its window forward.
    fn pop_out(&mut self, ctx: &egui::Context, key: SessionKey) {
        let (_, now_ms) = self.now();
        let title = self
            .chats
            .list(&self.model, now_ms)
            .into_iter()
            .find(|r| r.key == key)
            .map_or_else(|| key.as_str().to_owned(), |r| r.title);
        self.chats.ensure_shard(&key, &self.model);
        let model = self.chats.model_for(&key).unwrap_or(&self.model);
        match self
            .popouts
            .open(&key, &title, model, self.settings.follow_newest_file)
        {
            Ok(true) => {
                self.chats.keep_shards(self.popouts.keys());
                // Where its window was last, pinned as it was (this run, or before with
                // `layout.restore_last`).
                if let Some(saved) = self.ui_state.state().remembered_popout(key.as_str()) {
                    let pinned = saved.pinned;
                    let monitors = self.place.monitors();
                    let (pos, size) = crate::place::popout_place(
                        saved,
                        ctx.pixels_per_point(),
                        monitors.as_deref(),
                    );
                    self.popouts.place(&key, pos, size);
                    self.popouts.set_pinned(&key, pinned);
                }
            }
            Ok(false) => {
                let id = crate::popout::viewport_id(&key);
                ctx.send_viewport_cmd_to(id, ViewportCommand::Visible(true));
                ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
            }
            Err(crate::popout::Full) => self.notice(
                format!(
                    "At most {} chats can have their own window",
                    crate::popout::MAX_POPOUTS
                ),
                Level::Info,
                None,
            ),
        }
    }

    /// Draws every pop-out (each in its own window), on the app's one clock; returns what they
    /// asked for, with the view each concerns.
    fn popouts_ui(
        &mut self,
        ctx: &egui::Context,
        keys_to: ViewId,
        reduce_motion: bool,
        now_ms: u64,
    ) -> Vec<(ViewId, UiAction)> {
        let mut routed = Vec::new();
        if self.popouts.list.is_empty() {
            return routed;
        }
        let embedded = ctx.embed_viewports();
        let rows = self.chats.list(&self.model, now_ms);
        let mut pops = std::mem::take(&mut self.popouts.list);
        let mut closed = Vec::new();
        let research = ResearchPrefs::from_settings(&self.settings, &self.favicons);
        for p in &mut pops {
            let model = self.chats.model_for(&p.key).unwrap_or(&self.model);
            let row = rows.iter().find(|r| r.key == p.key);
            let title = row.map_or_else(|| p.key.as_str().to_owned(), |r| r.title.clone());
            let badge = row.and_then(crate::chats::ChatRow::badge);
            p.retitle(&title);
            let cx = crate::popout::PopCx {
                model,
                title: &title,
                badge: badge.as_deref(),
                inspector_w: self.settings.inspector_w,
                keys: !embedded || keys_to == p.view.id,
                research: &research,
            };
            let mut actions = Vec::new();
            let clock = &mut self.clock;
            let last_event_at = self.last_event_at;
            let density = self.settings.density;
            let out = ctx.show_viewport_immediate(p.id, p.builder(), |ui, class| {
                let mut fx = FrameCtx {
                    now_ms,
                    time_s: ui.input(|i| i.time),
                    clock: &mut *clock,
                    reduce_motion,
                    last_event_at,
                    density,
                    opacity: 1.0,
                    selected: None,
                    actions: &mut actions,
                };
                let out = crate::popout::popout_ui(ui, class, p, cx, &mut fx);
                let geometry = if embedded {
                    None
                } else {
                    ui.input(|i| crate::place::popout_geometry(i.viewport(), i.pixels_per_point))
                };
                (out, geometry)
            });
            let (out, geometry) = out;
            // Where its window is, noted when it moved or was resized.
            if let Some((pos_px, size_pt)) = geometry
                && self
                    .ui_state
                    .state()
                    .remembered_popout(p.key.as_str())
                    .is_none_or(|w| (w.pos_px, w.size_pt, w.pinned) != (pos_px, size_pt, p.pinned))
            {
                let win = crate::ui_state::PopoutWindow {
                    chat: p.key.as_str().to_owned(),
                    pos_px,
                    size_pt,
                    pinned: p.pinned,
                };
                self.ui_state
                    .update(Instant::now(), |s| s.remember_popout(win));
            }
            if embedded && let Some((rect, layer)) = out.spot {
                self.key_focus.note(ViewSpot {
                    id: p.view.id,
                    rect,
                    layer,
                });
            }
            if let Some(w) = out.inspector_w {
                self.settings.inspector_w = w;
                self.settings_dirty = Some(Instant::now());
            }
            if let Some(size) = out.size {
                self.popouts.remember(&p.key, size);
            }
            if out.close {
                closed.push(p.key.clone());
            }
            let id = p.view.id;
            routed.extend(actions.into_iter().chain(out.actions).map(|a| (id, a)));
        }
        pops.retain(|p| !closed.contains(&p.key));
        // (Nothing adds pop-outs while they draw.)
        self.popouts.list = pops;
        routed
    }

    /// Draws the main view's panels popped out into windows of their own (opening and closing
    /// their windows as the panels pop out and dock back), on the app's one clock; returns what
    /// they asked for (all of it the main view's).
    fn panel_windows_ui(
        &mut self,
        ctx: &egui::Context,
        keys_to: ViewId,
        reduce_motion: bool,
        now_ms: u64,
    ) -> Vec<(ViewId, UiAction)> {
        let mut routed = Vec::new();
        // A window opens where it was last (asking the platform for its monitors only then).
        let opening = !self.panel_windows.to_open(&self.main.dock).is_empty();
        if opening || !self.panel_windows.list.is_empty() {
            let monitors = if opening { self.place.monitors() } else { None };
            let (state, ppp) = (self.ui_state.state(), ctx.pixels_per_point());
            self.panel_windows.sync(&self.main.dock, |p| {
                let w = state.panels.get(crate::dock_ui::panel_key(p))?.window?;
                Some(crate::place::window_place(
                    w.pos_px,
                    w.size_pt,
                    ppp,
                    monitors.as_deref(),
                ))
            });
        }
        if self.panel_windows.list.is_empty() {
            return routed;
        }
        let embedded = ctx.embed_viewports();
        let live = self.chats.main_model(&self.model);
        let replay = self.main.replay_cache.take();
        let shown = self
            .main
            .session
            .is_none()
            .then(|| self.chats.shown_keys(&self.model));
        let research = ResearchPrefs::from_settings(&self.settings, &self.favicons);
        let mut docked = Vec::new();
        let mut moved = Vec::new();
        for w in &self.panel_windows.list {
            let mut actions = Vec::new();
            let (clock, view, viewport) = (&mut self.clock, &mut self.main, &mut self.viewport);
            let (last_event_at, density) = (self.last_event_at, self.settings.density);
            let (inspector_w, quality, model) =
                (self.settings.inspector_w, self.quality, &self.model);
            let dialog_open = self.clear_confirm || self.settings_ui.open;
            // One scene, one renderer: the main window's, drawn into this window instead.
            let scene_on = w.panel == PanelId::Viewport && !self.settings.zen;
            let (replay, shown, research) = (&replay, &shown, &research);
            let (out, geometry) = ctx.show_viewport_immediate(w.id, w.builder(), |ui, class| {
                let cx = ViewCx {
                    live,
                    replay: replay.as_ref().map(|(s, m)| (*s, m)),
                    hud: false,
                    inspector_w,
                    margin: theme::GAP,
                    dialog_open,
                    scene: scene_on.then_some(SceneCx {
                        viewport: &mut *viewport,
                        quality,
                        see_through: false,
                        model,
                    }),
                    keys: !embedded || keys_to == ViewId::MAIN,
                    shown: shown.as_ref(),
                    research: research.clone(),
                    only: Some(w.panel),
                };
                let mut fx = FrameCtx {
                    now_ms,
                    time_s: ui.input(|i| i.time),
                    clock: &mut *clock,
                    reduce_motion,
                    last_event_at,
                    density,
                    opacity: 1.0,
                    selected: None,
                    actions: &mut actions,
                };
                let out =
                    crate::panel_popout::panel_window_ui(ui, class, w.panel, view, cx, &mut fx);
                let geometry = if embedded {
                    None
                } else {
                    ui.input(|i| crate::place::popout_geometry(i.viewport(), i.pixels_per_point))
                };
                (out, geometry)
            });
            if let Some((pos_px, size_pt)) = geometry {
                moved.push((w.panel, crate::ui_state::PanelWindow { pos_px, size_pt }));
            }
            if embedded {
                let (rect, layer) = out.spot;
                self.key_focus.note(ViewSpot {
                    id: ViewId::MAIN,
                    rect,
                    layer,
                });
            }
            if let Some(iw) = out.view.inspector_w {
                self.settings.inspector_w = iw;
                self.settings_dirty = Some(Instant::now());
            }
            if out.close {
                docked.push(w.panel);
            }
            routed.extend(
                actions
                    .into_iter()
                    .chain(out.view.actions)
                    .map(|a| (ViewId::MAIN, a)),
            );
        }
        self.main.replay_cache = replay;
        let now = Instant::now();
        // Where each window is, noted when it moved or was resized (compared first: never a
        // save per frame).
        for (p, win) in moved {
            let key = crate::dock_ui::panel_key(p);
            if self.ui_state.state().panels.get(key).and_then(|e| e.window) != Some(win) {
                self.ui_state.update(now, |s| {
                    s.panels.entry(key.to_owned()).or_default().window = Some(win);
                });
            }
        }
        // A window closed: its panel docks back where it was.
        for p in docked {
            self.ui_state.update(now, |s| {
                crate::dock_ui::apply(s, crate::dock_ui::PanelChange::DockBack(p));
            });
            self.main.dock = crate::dock_ui::prefs_of(self.ui_state.state());
        }
        routed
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
        // A look for Codex chats on disk may have answered (only while one is under way).
        self.codex_disk.poll(now);
        let mut n = 0usize;
        let mut focus = false;
        self.chats.begin_frame();
        self.main.pictures.tidy();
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
                    // The global model, then the chat's shard (built from the global model when
                    // the chat gets one now).
                    self.model.push((*e).clone());
                    self.chats.route(*e, &self.model);
                }
                UiMsg::Focus => focus = true,
                UiMsg::Reset => {
                    let _ = self.reset();
                }
                UiMsg::Chat(ChatMsg::On {
                    session,
                    focus,
                    loading,
                    auto,
                }) => {
                    // It counts again in the status bar, the header and the alerts.
                    self.model.restore_session(&session);
                    self.chats
                        .turned_on(session, focus, loading, auto, &self.model);
                }
                UiMsg::Chat(ChatMsg::Off { session }) => {
                    // Its events stay until a clear, but it no longer counts anywhere: the
                    // status bar, the header's cost and the loop alerts drop it this frame.
                    self.model.retire_session(&session);
                    self.take_back_loop_alerts(&session, now);
                    self.chats.turned_off(&session, &self.model, now_ms);
                }
                UiMsg::Chat(ChatMsg::Moved { from, to, loading }) => {
                    // Its chip keeps its place, and so does its overview tile (with its size).
                    self.strip.moved(&from, &to);
                    self.ui_state
                        .update(now, |s| s.tile_moved(from.as_str(), to.as_str()));
                    self.chats.moved(&from, to, loading, &self.model, now_ms);
                }
                UiMsg::Shard(fill) => self.chats.apply_fill(*fill, &mut self.model),
                UiMsg::Backfilling { session, fresh } => self.chats.backfilling(&session, fresh),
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
        self.sync_chats(ctx, now, now_ms);
        if self.measure_popouts > 0 {
            self.measure_pop_out(ctx, now_ms);
        }

        for action in self.hotkeys.poll() {
            self.apply_action(ctx, action);
        }
        for action in self.tray.poll() {
            self.apply_tray(ctx, action);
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
            if let Some(url) = self
                .preview
                .as_ref()
                .and_then(|s| s.browser_url(&id, &entry))
            {
                self.open_url(url);
            }
        }

        // Replay cache.
        self.main.sync_replay(self.chats.main_model(&self.model));

        self.note_keyless_usage();

        if let Some(t) = self.settings_dirty {
            if now.duration_since(t) >= SAVE_DEBOUNCE {
                if let Some(merged) = self.save_settings_now() {
                    self.adopt_settings(ctx, merged);
                }
            } else {
                self.clock.want(t + SAVE_DEBOUNCE, Class::Indicator);
            }
        }
        self.reload_settings(ctx, now);
        // The tray's checkboxes and auto-watch follow the settings, whoever changed them.
        self.chats
            .gate()
            .set_auto_watch(self.settings.auto_watch_new);
        self.tray.sync(TrayState {
            auto_watch: self.settings.auto_watch_new,
            zen: self.settings.zen,
        });
        if let Some(due) = self.ui_state.due() {
            match self.ui_state.tick(now) {
                Some(Err(e)) => log::warn!("cannot save the layout state: {e}"),
                Some(Ok(())) => {}
                None => self.clock.want(due, Class::Indicator),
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
        // The palette follows the theme mode and the OS light/dark setting (a change arrives as
        // a repaint, so this frame already paints in the new colours).
        theme::sync(ctx);
        // First: the hotkeys handled in `pump`, and the shortcuts and toolbar of this frame's
        // `ui`, may enter HUD mode, which docks on this monitor.
        if let Some(frame) = frame {
            self.note_work_area(crate::window_alpha::work_area(frame));
        }
        self.pump(ctx);
        if let Some(frame) = frame {
            // After `pump`, which may pin, unpin or enter HUD mode. Not while full-screen, or
            // about to be: an auxiliary window cannot go full-screen.
            let fullscreen =
                self.fullscreen_pending || ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            self.spaces
                .apply(frame, self.pinned || self.hud, fullscreen);
        }
        if std::mem::take(&mut self.fullscreen_pending) {
            // The flags are off now (or could not be changed, where waiting would not help).
            #[cfg(test)]
            self.test_commands.push(ViewportCommand::Fullscreen(true));
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
        }
        self.update_live_state(ctx, frame);
        let (now, now_ms) = self.now();
        let hovered = self.update_hud_pointer(ctx, now);
        self.sync_hud(ctx);
        self.relevel_after_fullscreen(ctx);
        self.update_hud_alpha(hovered, now_ms);
        self.sync_passthrough(ctx);
        // A window that is hidden gets no `ui` pass: hand the wants to egui now.
        self.clock.flush(ctx);
    }

    /// macOS: winit puts the window at the normal level whenever it enters or leaves native
    /// full-screen, and nothing puts the level back. A window kept on top (pinned, or the HUD)
    /// that just left full-screen is raised again here, and once more when the exit animation
    /// is surely over ([`crate::spaces::Relevel`]).
    fn relevel_after_fullscreen(&mut self, ctx: &egui::Context) {
        if !cfg!(target_os = "macos") {
            return;
        }
        let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        let now = self.now().0;
        if self.relevel.step(fullscreen, self.pinned || self.hud, now) {
            self.send(ctx, ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop));
        }
        // Wants are forgotten each frame: re-stated until the second send.
        if let Some(at) = self.relevel.again_at() {
            self.clock.want(at, Class::Indicator);
        }
    }

    /// The window's own shortcuts. Returns whether an Esc pressed this frame may leave
    /// fullscreen (see [`Self::esc_leaves_fullscreen`]).
    fn local_shortcuts(&mut self, ctx: &egui::Context) -> bool {
        use egui::gui_zoom::kb_shortcuts;
        let (f11, esc, fullscreen) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::F11),
                i.key_pressed(egui::Key::Escape),
                i.viewport().fullscreen.unwrap_or(false),
            )
        });
        // Esc closes the topmost thing first: it cancels a tile's or a panel's drag (see
        // `overview` and `dock_ui`) or a chip's drag or rename, closes a menu, a dialog or the
        // overview, leaves a text field, clears a selection (the feed's keys). Only an Esc
        // nothing was open for (as of the last frame), and that nothing took this frame, leaves
        // fullscreen.
        let esc = esc && !self.strip.owns_escape();
        let dragging = self.overview_state.busy() || self.main.docking.dragging();
        let esc_free = esc
            && fullscreen
            && !dragging
            && (self.main.selected.is_none() || self.look_drawn)
            && !self.overview
            && !self.dialog_open()
            && !egui::Popup::is_any_open(ctx)
            && ctx.memory(|m| m.top_modal_layer().is_none())
            && !ctx.text_edit_focused();
        if f11 {
            self.send(ctx, ViewportCommand::Fullscreen(!fullscreen));
        }
        // Zoom: Ctrl+= / Ctrl+- step, Ctrl+0 resets (Cmd on macOS).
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
            self.main.status.toggle_debug();
        }
        // Zen mode (not while typing: Ctrl+Shift+Z is redo there).
        let zen =
            !ctx.text_edit_focused() && ctx.input_mut(|i| i.consume_key(ZEN_KEY.0, ZEN_KEY.1));
        if zen {
            self.set_zen(!self.settings.zen);
        }
        // A shortcut registered system-wide arrives through `pump`; the others work here.
        let pressed = ctx.input(|i| self.hotkeys.pressed_in_window(i));
        for a in pressed {
            self.apply_action(ctx, a);
        }
        esc_free && !f11
    }

    /// At the end of the frame: an Esc that `esc_free` (from [`Self::local_shortcuts`]) let
    /// through, and that nothing consumed since, leaves fullscreen.
    fn esc_leaves_fullscreen(&mut self, ctx: &egui::Context, esc_free: bool) {
        if esc_free && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.send(ctx, ViewportCommand::Fullscreen(false));
        }
    }

    /// The main window's ways to switch chats: Ctrl+Tab, Ctrl+1..9 and Alt+arrows, a deliberate
    /// sideways swipe over the main view (not over panels that scroll sideways, nor over the
    /// strip, which scrolls itself), and Esc to leave the overview (see [`crate::switcher`]).
    fn chat_switching(&mut self, ui: &egui::Ui, reduce_motion: bool) {
        let ctx = ui.ctx().clone();
        let blocked = self.dialog_open()
            || egui::Popup::is_any_open(&ctx)
            || ctx.memory(|m| m.top_modal_layer().is_some())
            // Typing (a focused button does not keep the keys).
            || ctx.text_edit_focused()
            // Esc cancels the drag of a chip.
            || self.strip.dragging();
        let t = ctx.input(|i| i.time);
        if let Some(to) = crate::switcher::keys(&ctx, blocked) {
            self.switch_chat(to, t, reduce_motion);
        }
        // (Esc during a tile's drag cancels the drag, see `overview`.)
        if self.overview
            && !blocked
            && !self.overview_state.busy()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.overview = false;
        }
        let line = ctx.options(|o| o.input_options.line_scroll_speed);
        let (pos, delta) =
            ctx.input(|i| (i.pointer.hover_pos(), crate::switcher::wheel_delta(i, line)));
        let over_view = pos.is_some_and(|p| {
            self.main_rect.is_some_and(|r| r.contains(p))
                && !self.swipe_block.iter().any(|b| b.contains(p))
                && ctx.layer_id_at(p).is_none_or(|l| l == ui.layer_id())
        });
        if over_view
            && !self.hud
            && !blocked
            && let Some(step) = self.swipe.feed(t, delta)
        {
            self.switch_chat(Switch::Step(step), t, reduce_motion);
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

    /// Hands the theme mode and colours of the settings to the palette when they changed (from
    /// the settings window, or `config.toml` edited outside the app). The palette switches at
    /// once and egui's styles at the next frame, which this asks for.
    fn apply_appearance(&mut self) {
        let appearance = self.settings.appearance();
        if appearance != self.appearance_applied {
            theme::set_appearance(appearance.0, &appearance.1);
            self.appearance_applied = appearance;
            self.clock.want_in(Duration::ZERO, Class::Indicator);
        }
    }

    /// Zen mode drops the 3D scene's viewport (its GPU resources go with it), and so does a look,
    /// which has no scene panel (unless the window is too small for the look, or the scene has a
    /// window of its own); leaving them makes it again (with a graphics device).
    fn sync_zen(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let in_look = self.look_chat.is_some()
            && (self.hud || crate::look_view::fits(ctx.content_rect()))
            && !self
                .panel_windows
                .list
                .iter()
                .any(|w| w.panel == PanelId::Viewport);
        if self.settings.zen || in_look {
            self.viewport = None;
        } else if self.viewport.is_none()
            && let Some(rs) = frame.wgpu_render_state()
        {
            self.viewport = Some(Viewport::new(rs));
        }
    }

    /// Turns zen mode on or off (saved in `config.toml`).
    fn set_zen(&mut self, on: bool) {
        if self.settings.zen != on {
            self.settings.zen = on;
            self.mark_settings_dirty();
        }
    }

    /// Saves the strip's manual order in `state.json` when it changed.
    fn save_strip_order(&mut self, now: Instant) {
        let (rev, order) = self.strip.manual();
        if rev == self.strip_saved {
            return;
        }
        self.strip_saved = rev;
        let order: Vec<String> = order.iter().map(|k| k.0.clone()).collect();
        if self.ui_state.update(now, |s| s.strip.order = order)
            && let Some(due) = self.ui_state.due()
        {
            self.clock.want(due, Class::Indicator);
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
            preview_port: self.preview.as_ref().and_then(PreviewServer::port),
            notice: self.toasts.status_line(),
            opacity: self.panel_opacity(),
            extra: self.settings.extra_numbers,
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

    /// Reopens the pop-outs open at the last exit (`layout.restore_last`) as their chats show up
    /// in `rows` (see [`crate::place::Placer::take_reopen`]), where they were and pinned as they
    /// were.
    fn reopen_popouts(&mut self, ctx: &egui::Context, rows: &[ChatRow]) {
        let now = self.now().0;
        let listed = |chat: &str| rows.iter().any(|r| r.key.as_str() == chat);
        for w in self.place.take_reopen(now, listed) {
            let key = SessionKey::new(w.chat.clone());
            self.pop_out(ctx, key.clone());
            if self.popouts.contains(&key) {
                let monitors = self.place.monitors();
                let (pos, size) =
                    crate::place::popout_place(&w, ctx.pixels_per_point(), monitors.as_deref());
                self.popouts.place(&key, pos, size);
                self.popouts.set_pinned(&key, w.pinned);
                // Where it is, until its window says.
                self.ui_state.update(now, |s| s.remember_popout(w));
            }
        }
    }

    /// What changed in the layout this frame, into `state.json` (saved debounced): the
    /// overview's tiles, the main view's panels, the pop-outs open and the main window's
    /// geometry; and on the first frame, the main window put back where it was.
    fn layout_changes(&mut self, ctx: &egui::Context, now: Instant) {
        if let Some(tiles) = self.overview_state.take_commit() {
            self.ui_state.update(now, |s| s.overview.tiles = tiles);
        }
        if let Some(change) = self.main.docking.take_change() {
            self.ui_state
                .update(now, |s| crate::dock_ui::apply(s, change));
            self.main.dock = crate::dock_ui::prefs_of(self.ui_state.state());
        }
        // The pop-outs open now, for the next start (not while the last ones wait to reopen).
        if self.place.reopen.is_empty() {
            let open = self.popouts.list.iter().map(|p| p.key.as_str());
            self.ui_state.set_open_popouts(now, open);
        }
        if self.hud {
            return;
        }
        if let Some(saved) = self.place.pending.take() {
            let monitors = self.place.monitors();
            for cmd in crate::place::restore_commands(
                &saved,
                ctx.pixels_per_point(),
                ctx.zoom_factor(),
                monitors.as_deref(),
            ) {
                self.send(ctx, cmd);
            }
            // Noted again once it is there.
            return;
        }
        // Not while it comes back from HUD mode (the capsule's geometry is not the window's).
        if let Some(until) = self.geom_settle_until {
            if now < until {
                return;
            }
            self.geom_settle_until = None;
        }
        let prev = self.ui_state.state().windows.main.as_ref();
        if let Some(w) =
            ctx.input(|i| crate::place::capture(i.viewport(), i.pixels_per_point, prev))
        {
            self.ui_state.set_main_window(now, w);
        }
    }

    /// Settings > Advanced > Panels > Reset layout: tiles, panels (popped-out ones back in the main window)
    /// and windows to the automatic layout.
    fn reset_layout(&mut self) {
        let now = self.now().0;
        self.ui_state
            .update(now, crate::ui_state::UiState::reset_layout);
        self.main.dock = glassbox_core::layout::dock::Prefs::default();
        self.main.docking.reset();
        self.reply("Layout reset");
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        // Only an open window shows the setup snippet (and so needs the key).
        let usage_key = if self.settings_ui.open {
            self.usage_key()
        } else {
            String::new()
        };
        let cx = SettingsCx {
            usage_key: &usage_key,
            follow: self.main.code.follow,
            quality: self.quality,
            hotkeys: &self.hotkeys,
            endpoint: &self.ipc.endpoint,
            gpu_name: &self.gpu_name,
            fps: self.stats.fps(),
            settings_path: self.config.path(),
            notices: &self.toasts,
            usage: match &self.otel {
                Some(o) => UsageReceiver::Listening {
                    batches: o.stats().accepted.load(Ordering::Relaxed),
                    keyless: o.stats().unauthorized.load(Ordering::Relaxed),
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
            &mut self.look.previews,
            &mut self.clock,
        );
        for a in actions {
            match a {
                SettingsAction::Changed => {
                    self.read_files
                        .store(self.settings.read_files_from_disk, Ordering::Relaxed);
                    glassbox_core::redact::set_enabled(self.settings.redact_secrets);
                    self.settings = self.settings.clone().sanitized();
                    self.chats.set_mode(self.settings.chats);
                    // As an edit of `[providers]` in config.toml does (`adopt_settings`).
                    self.settings.apply_providers(self.chats.gate());
                    self.apply_hotkeys();
                    self.mark_settings_dirty();
                }
                SettingsAction::Follow(f) => {
                    for view in self.views_mut() {
                        view.code.follow = f;
                    }
                }
                SettingsAction::Redock => self.hud_free = false,
                SettingsAction::ResetLayout => self.reset_layout(),
                SettingsAction::UsageReceiver(on) => {
                    self.settings.usage_receiver_enabled = on;
                    self.set_usage_receiver(on);
                    self.mark_settings_dirty();
                }
                SettingsAction::TestNotification => self.notifier.test(&self.settings),
                SettingsAction::Quality(q) => self.set_quality(q),
            }
        }
    }
}

/// Puts `rows` in `order` (the chip bar's, drawn last); rows not in it keep their places after
/// those that are. A stable sort of the frame's own rows: no allocation for a handful of chats.
fn sort_like(rows: &mut [ChatRow], order: &[SessionKey]) {
    rows.sort_by_key(|r| order.iter().position(|k| *k == r.key).unwrap_or(usize::MAX));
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

/// True when the notice about keyless telemetry should be raised now: `keyless` requests were
/// turned away and it was not raised yet this run.
fn keyless_notice_due(noticed: bool, keyless: u64) -> bool {
    !noticed && keyless > 0
}

/// True when a screen `logical_width` points wide at `ui_scale` deserves the zoom hint.
fn wants_zoom_hint(logical_width: f32, ui_scale: f32) -> bool {
    logical_width > ZOOM_HINT_WIDTH && ui_scale < ZOOM_HINT_SCALE
}

/// What keeping a copy of `model` for an undo costs: its events, its files' content and its
/// pictures.
fn clear_bytes(model: &Model) -> usize {
    let files: usize = model.files().values().map(|f| f.content.len()).sum();
    model
        .retained_bytes()
        .saturating_add(files)
        .saturating_add(model.derived_text_bytes())
        .saturating_add(model.picture_bytes())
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
        self.favicons
            .begin_frame(&ctx, self.settings.research_site_icons);
        let (now, now_ms) = self.now();
        let dt = self
            .last_frame_at
            .map_or(0.0, |t| now.duration_since(t).as_secs_f64())
            .min(0.25);
        self.last_frame_at = Some(now);
        self.stats.frame(now);
        let esc_free = self.local_shortcuts(&ctx);
        let reduce_motion = self.apply_motion_and_zoom(&ctx, now);
        self.apply_appearance();
        self.pick_look_chat(&ctx, now_ms);
        self.sync_zen(&ctx, frame);
        self.look.sync(&ctx, &self.settings, self.hud);
        // Which view of this window takes the selection keys (the main view, or a pop-out
        // embedded in this window).
        let keys_to = self.key_focus.target(&ctx, ViewId::MAIN);
        self.chat_switching(ui, reduce_motion);
        // The pop-outs open at the last exit, as their chats show up.
        if !self.place.reopen.is_empty() {
            let rows = self.chats.list(&self.model, now_ms);
            self.reopen_popouts(&ctx, &rows);
        }

        // Replay playback, in the main view and in each pop-out.
        if self.main.timeline.playing {
            let live = self.chats.main_model(&self.model);
            self.main.timeline.advance(live, dt);
            self.main.sync_replay(live);
        }
        for p in &mut self.popouts.list {
            if p.view.timeline.playing {
                let live = self.chats.model_for(&p.key).unwrap_or(&self.model);
                p.view.timeline.advance(live, dt);
                p.view.sync_replay(live);
            }
        }

        let full = ui.max_rect();
        self.maybe_hint_zoom(full.width());
        // The tier for this window shape; a change crossfades in over BASE (no relayout motion).
        let screen = ctx.content_rect().size();
        let tier = hud::choose_tier(
            screen.x,
            screen.y,
            self.main.tier,
            self.hud,
            self.hud_expanded,
            self.settings.lock_layout,
        );
        // The capsule and its card share their top row: hovering is not a tier change to fade.
        if self
            .main
            .tier
            .is_some_and(|t| t != tier && !(t.is_hud() && tier.is_hud()))
        {
            self.main.tier_flip = !self.main.tier_flip;
        }
        self.main.tier = Some(tier);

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
        let flip = self.main.tier_flip;
        let tier_id = ui.make_persistent_id(("glassbox_tier", self.main.id.0));
        let v = motion::animate_bool(&ctx, &mut self.clock, tier_id, flip, fade_s);
        let fade = if flip { v } else { 1.0 - v };
        if fade < 1.0 {
            ui.multiply_opacity(fade);
        }
        // Bars collapse on very small windows so the panels keep the space; the strip shows a
        // state card in place of the header, and the smaller tiers no chrome at all.
        let chrome = matches!(tier, Tier::Full | Tier::Strip);
        // A look fills the window under the header; full screen, the whole of it. (The settings
        // name one a frame before its fonts are there.)
        let look = self.look.ready(&ctx);
        let look_chat = self.look_chat.clone();
        let look_on = look_chat.is_some()
            && tier == Tier::Full
            && !self.overview
            && crate::look_view::fits(full);
        let bare = look_on
            && ctx.input(|i| i.viewport().fullscreen.unwrap_or(false))
            && !self.dialog_open();
        self.look_drawn = look_on;
        if look_on && self.panel_windows.list.is_empty() {
            // The feed's selection is out of sight: nothing may wait for it (Esc would).
            self.main.selected = None;
            self.main.focus_panel = None;
        }
        let header_h = if tier == Tier::Full && full.height() >= 90.0 && !bare {
            theme::HEADER_H
        } else {
            0.0
        };
        let status_h = if chrome && !look_on && full.height() >= 240.0 && full.width() >= 240.0 {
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

        // The glanceable tiers have no timeline to show a replay or to leave it: they go live. A
        // look's HUD has both.
        if !chrome && !(tier.is_hud() && self.hud_wears_look()) {
            self.main.go_live();
        }
        let has_page = chrome && self.folder_has_page(&ctx, now);
        // Take the replay model out so panels can borrow it alongside `&mut self` views.
        let replay = self.main.replay_cache.take();
        let replay_seq = replay.as_ref().map(|(s, _)| *s);
        // What the window's chrome and its view asked for, in the order asked, with the view
        // each concerns.
        let mut routed: Vec<(ViewId, UiAction)> = Vec::new();
        let mut actions: Vec<UiAction> = Vec::new();
        let mut hud_out = HudOut::default();
        // The look had nothing to draw: its chat was not there yet at the moment looked back to.
        let mut no_story = false;
        // The live dot on the logo turns idle LIVE_WINDOW after the last event.
        if let Some(t) = self.last_event_at
            && now.duration_since(t) < LIVE_WINDOW
        {
            self.clock.want(t + LIVE_WINDOW, Class::Indicator);
        }
        self.main.status.observe(
            &self.model,
            self.main.session.as_ref(),
            self.stats.fps(),
            now_ms,
            &mut self.clock,
        );
        if status_h > 0.0
            && let Some(a) = self.main.status.ui(ui, status_rect, &self.status_cx(now))
        {
            actions.push(a);
        }
        // The live state (glance, title, icon, attention ladder) was updated in `logic`; the
        // replay never alerts.
        {
            // The main view's chat: its shard (or every chat, from the global model).
            let live: &Model = self.chats.main_model(&self.model);
            let view: &Model = replay.as_ref().map_or(live, |(_, m)| m);
            let replay_glance = replay.as_ref().map(|(_, m)| {
                // The replay's clock stands at its cursor: timers read as they did then.
                let at = m.ts_span().map_or(now_ms, |(_, last)| last);
                let mut g = glance::build(m, self.main.session.as_ref(), at);
                g.ticking = false;
                g
            });
            // The overview shows every chat: the header's pill and stats are of them all.
            let overview_on =
                self.overview && replay.is_none() && matches!(tier, Tier::Full | Tier::Strip);
            let shown = if overview_on {
                &self.glance_all
            } else {
                replay_glance.as_ref().unwrap_or(&self.main.glance)
            };
            let view: &Model = if overview_on { &self.model } else { view };
            // The HUD sizes itself by what it shows.
            self.replay_kind = replay_glance.as_ref().map(Glance::shown_kind);
            if matches!(tier, Tier::Full | Tier::Strip) {
                // Toasts show again.
                self.hud_notice = None;
            }
            let hud_look = hud::Look {
                square: tier.is_hud() && !self.see_through_panels(),
                grow_up: hud::grows_up(self.settings.hud_corner) && !self.hud_free,
                alert: self.tier_alert(),
                glow: self.glow.is_some() && !tier.is_hud(),
            };
            let dialog = self.dialog_open();
            if tier == Tier::HudExpanded && hud_look.alert.is_some() {
                self.hud_notice_seen = self.hud_notice.is_some();
            }
            let opacity = self.panel_opacity();
            let see_through = self.see_through_panels();
            // The chats shown (the session picker's, the strip's, the empty state's condition).
            let mut chat_rows = self.chats.list(&self.model, now_ms);
            let popped = self.popouts.keys();
            let seen_chats = self.chats.seen();
            // Recent Codex chats on disk for the "+" menu, unless Codex is off under `[providers]`.
            let codex_on = self.chats.gate().provider_enabled(Provider::Codex);
            let codex_chats = if codex_on {
                self.codex_disk.list()
            } else {
                &[]
            };
            let codex_pending = codex_on && self.codex_disk.pending();
            let codex_due = codex_on && self.codex_disk.due(now);
            // The strip under the header (its compact form under the strip's state card).
            let strip_full = tier == Tier::Full && header_h > 0.0 && !chat_rows.is_empty();
            let strip_compact = tier == Tier::Strip && !chat_rows.is_empty();
            let chat_order = self.settings.chat_order;
            if !strip_full && !strip_compact {
                self.strip
                    .follow(&chat_rows, ui.input(|i| i.time), chat_order);
            }
            let strip_cx = |compact: bool| StripCx {
                rows: &chat_rows,
                active: self.main.session.as_ref(),
                overview: self.overview,
                seen: &seen_chats,
                codex: codex_chats,
                codex_pending,
                codex_due,
                popped: &popped,
                compact,
                order: chat_order,
            };
            let pick: Vec<PickChat> = chat_rows.iter().map(PickChat::from).collect();
            let info = HeaderInfo {
                ipc_error: self.ipc.error.is_some(),
                last_event_at: self.last_event_at,
                now,
                hud: self.hud,
                pinned: self.pinned,
                look: self.settings.look,
                extra_numbers: self.settings.extra_numbers,
                strip: strip_full,
                replaying: replay_seq.is_some(),
                preview_available: self.model.preview().is_some() || has_page,
                preview_port: self.preview.as_ref().and_then(PreviewServer::port),
                now_ms,
                opacity,
                fullscreen: ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)),
                dnd: self.settings.dnd,
                glance: shown,
                problems: &self.main.problems,
                #[cfg(not(test))]
                usage_listening: self.otel.is_some(),
                #[cfg(test)]
                usage_listening: self.otel.is_some() || self.test_usage_on,
                chats: &pick,
                overview: overview_on,
                zen: self.settings.zen,
                hotkeys: &self.hotkeys,
            };
            // The window's chrome asks on behalf of its view; the view's panels get the view's
            // own selection (see `view_ui`).
            let main_selected = self.main.selected.clone();
            let mut fx = FrameCtx {
                now_ms,
                time_s: ui.input(|i| i.time),
                clock: &mut self.clock,
                reduce_motion,
                last_event_at: self.last_event_at,
                density: self.settings.density,
                opacity,
                selected: main_selected.as_deref(),
                actions: &mut actions,
            };
            match tier {
                Tier::Micro | Tier::Ticker | Tier::HudCapsule | Tier::HudExpanded => {
                    // No panels to focus at this size.
                    self.main.focus_panel = None;
                }
                Tier::Strip | Tier::Full => {}
            }
            match tier {
                Tier::Micro => hud::micro_ui(ui, full, shown, &hud_look, &mut fx),
                Tier::Ticker => hud::ticker_ui(ui, full, shown, &hud_look, &mut fx),
                Tier::HudCapsule | Tier::HudExpanded => {
                    // The window is the capsule: a larger one (just resized, or room for a
                    // dialog) shows it in the docked corner, where it was. An opaque window is
                    // filled edge to edge.
                    let expanded = tier == Tier::HudExpanded;
                    let worn = look
                        .zip(look_chat.as_ref())
                        .filter(|_| self.settings.look_hud);
                    let size = if hud_look.square && !dialog {
                        full.size()
                    } else if worn.is_some() {
                        crate::look_view::hud_size(self.settings.look_hud_size).min(full.size())
                    } else {
                        hud::hud_size(shown.shown_kind(), expanded).min(full.size())
                    };
                    let left = hud::grows_left(self.settings.hud_corner) && !self.hud_free;
                    let x = if left {
                        full.max.x - size.x
                    } else {
                        full.min.x
                    };
                    let y = if hud_look.grow_up {
                        full.max.y - size.y
                    } else {
                        full.min.y
                    };
                    let rect = Rect::from_min_size(pos2(x, y), size);
                    let in_look = worn.and_then(|(l, session)| {
                        let cx = LookCx {
                            live,
                            shown: view,
                            replay: replay.is_some().then_some(self.main.timeline.playing),
                            session,
                            settings: &self.settings,
                            gpu: frame.wgpu_render_state(),
                        };
                        self.look
                            .hud_ui(ui, rect, l, &cx, hud_look.alert.as_ref(), &mut fx)
                    });
                    no_story = worn.is_some() && in_look.is_none();
                    hud_out = if let Some(out) = in_look {
                        out
                    } else if expanded {
                        let research = self.main.research.hud_line(
                            view,
                            &shown.view.session,
                            replay_glance
                                .as_ref()
                                .and_then(|_| view.ts_span().map(|(_, last)| last))
                                .unwrap_or(now_ms),
                            shown.running_tool.as_deref(),
                            &ResearchPrefs::from_settings(&self.settings, &self.favicons),
                        );
                        hud::expanded_ui(
                            ui,
                            rect,
                            view,
                            shown,
                            research.as_ref(),
                            &hud_look,
                            &mut fx,
                        )
                    } else {
                        hud::capsule_ui(ui, rect, shown, &hud_look, &mut fx)
                    };
                }
                Tier::Strip | Tier::Full => {
                    // The session picker picks the main view's chat (in the overview, none: picking
                    // one leaves it).
                    let mut picked = if overview_on {
                        None
                    } else {
                        self.main.session.clone()
                    };
                    let picked_before = picked.clone();
                    if header_h > 0.0 {
                        header_ui(ui, header_rect, view, &info, &mut picked, &mut fx);
                    }
                    if strip_full {
                        let r = Rect::from_min_size(
                            pos2(full.min.x + margin, header_rect.max.y + 4.0),
                            vec2(full.width() - 2.0 * margin, crate::strip::STRIP_H),
                        );
                        crate::strip::strip_ui(ui, r, &mut self.strip, &strip_cx(false), &mut fx);
                        central.min.y = (r.max.y + 4.0).min(central.max.y);
                    }
                    if tier == Tier::Strip {
                        let used = hud::state_card(
                            ui,
                            central,
                            shown,
                            &mut fx,
                            Some((&pick, &mut picked)),
                        );
                        central.min.y = (central.min.y + used + margin).min(central.max.y);
                        if strip_compact && central.height() > 120.0 {
                            let r = Rect::from_min_size(
                                central.min,
                                vec2(central.width(), crate::strip::COMPACT_H),
                            );
                            crate::strip::strip_ui(
                                ui,
                                r,
                                &mut self.strip,
                                &strip_cx(true),
                                &mut fx,
                            );
                            central.min.y = (r.max.y + margin).min(central.max.y);
                        } else if strip_compact {
                            self.strip
                                .follow(&chat_rows, ui.input(|i| i.time), chat_order);
                        }
                    }
                    if picked != picked_before {
                        fx.actions.push(UiAction::ShowChat(picked));
                    }
                    let hook_seen = self.chats.gate().lock().hook_seen();

                    // Onboarding shows until the first session (or a dismissal), then fades out
                    // over the panels rather than vanishing.
                    let empty = self.model.sessions().is_empty();
                    let onboarding_on = replay_seq.is_none()
                        && (self.onboarding_live || (!self.settings.seen_first_event && empty));
                    // (Only built while onboarding shows: it scans the events.)
                    let onboarding_inputs = onboarding_on.then(|| OnboardingInputs {
                        ipc_ok: self.ipc.error.is_none(),
                        ipc_error: self.ipc.error.clone(),
                        // A chat not shown yet proves the hooks work too.
                        events_seen: self.last_event_at.is_some() || hook_seen,
                        hooks_hint: (),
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
                    // Nothing turned on yet: how to, and the chats seen so far.
                    let no_chats = !onboarding
                        && replay_seq.is_none()
                        && self.chats.mode() == ChatsSetting::TurnedOn
                        && chat_rows.is_empty();
                    self.main_rect = None;
                    if no_chats {
                        let skill = onboarding::skill_status(ui.ctx());
                        #[cfg(test)]
                        let skill = self.test_skill.or(skill);
                        crate::chats_ui::empty_state(ui, central, &seen_chats, skill, &mut fx);
                    } else if !onboarding && self.overview && replay_seq.is_none() {
                        // Every chat at once, each a live mini view. Tiles the user has not
                        // placed follow the chip bar's order (`chats.order`, pinned first;
                        // arranged above this frame); placed ones keep their place
                        // (`overview.tiles`).
                        sort_like(&mut chat_rows, self.strip.order());
                        let (chats, global) = (&self.chats, &self.model);
                        let model_for = |k: &SessionKey| chats.model_for(k).unwrap_or(global);
                        let state = self.ui_state.state();
                        let cx = OverviewCx {
                            rows: &chat_rows,
                            model_for: &model_for,
                            popped: &popped,
                            saved: &state.overview.tiles,
                            dense: state.overview.dense,
                        };
                        crate::overview::overview_ui(
                            ui,
                            central,
                            &mut self.overview_state,
                            &cx,
                            &mut fx,
                        );
                    } else if !onboarding
                        && look_on
                        && (look.is_none()
                            || look.zip(look_chat.as_ref()).is_some_and(|(l, session)| {
                                let r = Rect::from_min_max(
                                    pos2(
                                        full.min.x,
                                        central.min.y - if bare { margin } else { 0.0 },
                                    ),
                                    full.max,
                                );
                                let cx = LookCx {
                                    live,
                                    shown: view,
                                    replay: replay.is_some().then_some(self.main.timeline.playing),
                                    session,
                                    settings: &self.settings,
                                    gpu: frame.wgpu_render_state(),
                                };
                                // The picture lies over the look: the wheel there is not its.
                                // Windows over both still get it.
                                let wheel = ui.input(|i| i.smooth_scroll_delta);
                                let covered =
                                    ui.input(|i| self.main.pictures.covers(i.pointer.hover_pos()));
                                if covered {
                                    ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
                                }
                                no_story = !self.look.full_ui(ui, r, l, &cx, &mut fx);
                                if covered {
                                    ui.input_mut(|i| i.smooth_scroll_delta = wheel);
                                }
                                let asks =
                                    matches!(view.run_brief(session, now_ms).0, RunKind::NeedsYou);
                                if !no_story && !asks {
                                    // A look has no Scene panel: the pictures lie over it, but
                                    // for one that asks for the user.
                                    let made =
                                        crate::pictures_ui::of_view(view, Some(session), None);
                                    self.main.pictures.card_ui(ui, r, l, &made);
                                }
                                !no_story
                            }))
                    {
                        self.main_rect = Some(central);
                        self.swipe_block.clear();
                        self.slide = None;
                        if bare {
                            crate::look_view::corner_buttons(
                                ui,
                                full,
                                &mut self.look_pointer_at,
                                now,
                                &mut fx,
                            );
                        }
                    } else if !onboarding && central.width() > 40.0 && central.height() > 40.0 {
                        // A view of every chat follows only the chats still shown.
                        let shown = self
                            .main
                            .session
                            .is_none()
                            .then(|| self.chats.shown_keys(&self.model));
                        let cx = ViewCx {
                            live,
                            replay: replay.as_ref().map(|(s, m)| (*s, m)),
                            hud: self.hud,
                            inspector_w: self.settings.inspector_w,
                            margin,
                            dialog_open: self.clear_confirm || self.settings_ui.open,
                            // Zen mode: no scene panel at all (the layout without one applies).
                            scene: (!self.settings.zen).then_some(SceneCx {
                                viewport: &mut self.viewport,
                                quality: self.quality,
                                see_through,
                                model: &self.model,
                            }),
                            keys: keys_to == ViewId::MAIN,
                            shown: shown.as_ref(),
                            research: ResearchPrefs::from_settings(&self.settings, &self.favicons),
                            only: None,
                        };
                        // The chrome's requests so far go first, as they were asked.
                        routed.extend(fx.actions.drain(..).map(|a| (ViewId::MAIN, a)));
                        self.key_focus.note(ViewSpot {
                            id: ViewId::MAIN,
                            rect: central,
                            layer: ui.layer_id(),
                        });
                        // After a switch the view slides in from the side it went to.
                        let t = ui.input(|i| i.time);
                        let shift = self.slide.and_then(|sl| sl.at(t));
                        if shift.is_some() {
                            fx.clock.want_in(Duration::ZERO, Class::Arrival);
                        } else {
                            self.slide = None;
                        }
                        let (old_clip, old_opacity) = (ui.clip_rect(), ui.opacity());
                        let view_rect = match shift {
                            Some((dx, a)) => {
                                ui.set_clip_rect(central.intersect(old_clip));
                                ui.multiply_opacity(a);
                                central.translate(vec2(dx, 0.0))
                            }
                            None => central,
                        };
                        let out = view_ui(ui, view_rect, &mut self.main, cx, &mut fx);
                        ui.set_clip_rect(old_clip);
                        ui.set_opacity(old_opacity);
                        self.main_rect = Some(central);
                        self.swipe_block = out.h_scroll;
                        routed.extend(out.actions.into_iter().map(|a| (ViewId::MAIN, a)));
                        if let Some(p) = out.raise_window {
                            let id = crate::panel_popout::viewport_id(p);
                            ctx.send_viewport_cmd_to(id, ViewportCommand::Visible(true));
                            ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
                            ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
                            #[cfg(test)]
                            self.test_raised_panels.push(p);
                        }
                        if let Some(w) = out.inspector_w {
                            self.settings.inspector_w = w;
                            self.settings_dirty = Some(Instant::now());
                        }
                        central = out.panels;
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
            self.main.status.overlay(ui, full, self.stats.fps(), &fx);
        }
        self.main.replay_cache = replay;
        if no_story {
            self.look_drawn = false;
            if replay_seq.is_some() {
                self.main.go_live();
                self.clock.want_in(Duration::ZERO, Class::Arrival);
            }
        }
        routed.extend(actions.into_iter().map(|a| (ViewId::MAIN, a)));
        // The chats in windows of their own (drawn whatever this window's tier).
        let popped = self.popouts_ui(&ctx, keys_to, reduce_motion, now_ms);
        routed.extend(popped);
        // The main view's panels in windows of their own.
        let panels = self.panel_windows_ui(&ctx, keys_to, reduce_motion, now_ms);
        let from_panels = routed.len();
        routed.extend(panels);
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
        self.save_strip_order(now);
        if !routed.is_empty() {
            // Applied after drawing: show their effect in a follow-up frame.
            self.clock.want_in(Duration::ZERO, Class::Arrival);
        }
        for (i, (view, a)) in routed.into_iter().enumerate() {
            // A panel in a window of its own is in sight, whatever the main window wears.
            let drawn = self.look_drawn;
            self.look_drawn &= i < from_panels;
            self.apply_ui_action(&ctx, view, a);
            self.look_drawn = drawn;
        }
        self.settings_window(&ctx);
        self.layout_changes(&ctx, now);
        self.clear_dialog(&ctx);
        self.esc_leaves_fullscreen(&ctx, esc_free);
        // A dialog opened (or closed) this frame, or the replay changed what the HUD shows:
        // the HUD window takes its new size now (nothing is sent when it has it).
        self.sync_hud(&ctx);
        self.sync_passthrough(&ctx);
        // Site icons asked for this frame load in the background (one thread, which wakes the
        // UI once when done).
        self.favicons.end_frame();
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
        if let Err(e) = self.ui_state.flush() {
            log::warn!("cannot save the layout state: {e}");
        }
        // Whatever changed in the watch list since its last save.
        self.chats.persist(Instant::now());
        if self.chats.save_pending()
            && let Err(e) = self.chats.save_now()
        {
            log::warn!("{e}");
        }
    }
}

#[cfg(test)]
impl GlassBoxApp {
    /// Test hook: the strip's "+" menu looks for Codex chats in `home`.
    pub(crate) fn test_set_codex_home(&mut self, home: Option<std::path::PathBuf>) {
        self.codex_disk.set_home(home);
    }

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

    /// Test hook: keeps the window on top or stops, as the pin button does.
    pub(crate) fn test_set_pinned(&mut self, ctx: &egui::Context, on: bool) {
        self.set_pinned(ctx, on);
    }

    /// Test hook: as if the window had opened as the HUD (`--hud`, `hud.start_in_hud`).
    pub(crate) fn test_start_as_hud(&mut self) {
        self.hud = true;
        self.hud_at_start = true;
    }

    /// Test hook: notes `w` as the main window's geometry for the next start.
    pub(crate) fn test_note_main_window(&mut self, w: crate::ui_state::MainWindow) {
        self.ui_state.set_main_window(Instant::now(), w);
    }

    /// Test hook: the main window's geometry noted for the next start.
    pub(crate) fn test_noted_main_window(&self) -> Option<&crate::ui_state::MainWindow> {
        self.ui_state.state().windows.main.as_ref()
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
        self.main.tier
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
        self.main.selected = self.model.tool_calls().get(index).map(|t| t.id.clone());
    }

    /// Test hook: index of the first tool call named `tool`.
    pub(crate) fn test_tool_index(&self, tool: &str) -> Option<usize> {
        self.model.tool_calls().iter().position(|t| t.tool == tool)
    }

    /// Test hook: selects the main view's row `id`.
    pub(crate) fn test_select(&mut self, id: &str) {
        self.main.selected = Some(id.to_owned());
    }

    /// Test hook: the selected tool call id.
    pub(crate) fn test_selected(&self) -> Option<&str> {
        self.main.selected.as_deref()
    }

    /// Test hook: opens the settings window.
    pub(crate) fn test_open_settings(&mut self) {
        self.settings_ui.open = true;
    }

    /// Test hook: the settings as edited so far.
    pub(crate) fn test_settings(&self) -> &Settings {
        &self.settings
    }

    /// Test hook: a tray of the test's own (a fake whose events the test sends).
    pub(crate) fn test_set_tray(&mut self, tray: Tray) {
        self.tray = tray;
    }

    /// Test hook: what the tray's menu shows.
    pub(crate) fn test_tray_shown(&self) -> TrayState {
        self.tray.shown()
    }

    /// Test hook: notifications, the chime and jumps go to `desk` (a recording fake).
    pub(crate) fn test_set_desktop(&mut self, desk: Box<dyn crate::desktop::Desktop>) {
        self.notifier = crate::notify::Notifier::new(desk);
    }

    /// Test hook: new chats are turned on by themselves.
    pub(crate) fn test_auto_watch(&self) -> bool {
        self.chats.gate().auto_watch()
    }

    /// Test hook: a settings save is pending.
    pub(crate) fn test_settings_dirty(&self) -> bool {
        self.settings_dirty.is_some()
    }

    /// Test hook: the work area of the window's monitor, as the platform would report it at the
    /// start of a frame.
    pub(crate) fn test_note_work_area(&mut self, area: Option<Rect>) {
        self.note_work_area(area);
    }

    /// Test hook: the header takes the usage receiver as listening.
    pub(crate) fn test_usage_listening(&mut self, on: bool) {
        self.test_usage_on = on;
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
        self.apply_ui_action(ctx, ViewId::MAIN, action);
    }

    /// Test hook: runs the app's clock `d` further ahead of the real one.
    pub(crate) fn test_skip_time(&mut self, d: Duration) {
        self.test_skew += d;
    }

    /// Test hook: stop the app's clock where it is now (`true`), or let it run again from the
    /// real clock (`false`), for checks of layout that must not race a timed fade on a slow
    /// machine.
    pub(crate) fn test_freeze_time(&mut self, frozen: bool) {
        self.test_frozen = None;
        self.test_frozen = frozen.then(|| self.now());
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

    /// Test hook: the live model.
    pub(crate) fn test_model(&self) -> &Model {
        &self.model
    }

    /// Test hook: the live glance as of the last frame.
    pub(crate) fn test_glance(&self) -> &Glance {
        &self.main.glance
    }

    /// Test hook: the glance of every chat shown (the title, badge and alerts follow it).
    pub(crate) fn test_glance_all(&self) -> &Glance {
        &self.glance_all
    }

    /// Test hook: shows a loop alert of `session`, as [`Self::alert_loops`] does.
    pub(crate) fn test_loop_alert(&mut self, session: SessionKey, text: &str) {
        self.post_loop_alert(Some(session), text.to_owned());
    }

    /// Test hook: the texts of the toasts up.
    pub(crate) fn test_toast_texts(&self) -> Vec<&str> {
        self.toasts.live_texts()
    }

    /// Test hook: how often a chat turned on brought the window forward.
    pub(crate) fn test_set_skill(&mut self, skill: Option<onboarding::SkillCheck>) {
        self.test_skill = skill;
    }

    pub(crate) fn test_chat_focus(&self) -> usize {
        self.test_chat_focus
    }

    /// Test hook: the panel windows brought to the front, in order.
    pub(crate) fn test_raised_panels(&self) -> &[PanelId] {
        &self.test_raised_panels
    }

    /// Test hook: the chats.
    pub(crate) fn test_chats(&self) -> &Chats {
        &self.chats
    }

    /// Test hook: the model the main view shows.
    pub(crate) fn test_main_model(&self) -> &Model {
        self.chats.main_model(&self.model)
    }

    /// Test hook: the main view's panels open in windows of their own.
    pub(crate) fn test_panel_windows(&self) -> &crate::panel_popout::PanelWindows {
        &self.panel_windows
    }

    /// Test hook: Settings > Advanced > Panels > Reset layout.
    pub(crate) fn test_reset_layout(&mut self) {
        self.reset_layout();
    }

    /// Test hook: the chats popped out into windows of their own.
    pub(crate) fn test_popouts(&self) -> &PopOuts {
        &self.popouts
    }

    pub(crate) fn test_popouts_mut(&mut self) -> &mut PopOuts {
        &mut self.popouts
    }

    /// Test hook: the chat a look shows.
    pub(crate) fn test_look_chat(&self) -> Option<&SessionKey> {
        self.look_chat.as_ref()
    }

    pub(crate) fn test_overview(&self) -> bool {
        self.overview
    }

    pub(crate) fn test_strip_dragging(&self) -> bool {
        self.strip.dragging()
    }

    /// Test hook: the 3D scene's viewport exists (with its GPU resources).
    pub(crate) fn test_has_viewport(&self) -> bool {
        self.viewport.is_some()
    }

    /// The main view's pictures from Blender.
    #[cfg(test)]
    pub fn test_pictures(&mut self) -> &mut crate::pictures_ui::PictureView {
        &mut self.main.pictures
    }

    pub(crate) fn test_settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

    pub(crate) fn test_strip_order(&self) -> &[SessionKey] {
        self.strip.order()
    }

    /// The remembered layout (`state.json`).
    pub(crate) fn test_ui_state(&self) -> &crate::ui_state::StateStore {
        &self.ui_state
    }

    /// Changes the remembered layout as a drag or a menu would; the main view's panels follow.
    pub(crate) fn test_update_ui_state(
        &mut self,
        change: impl FnOnce(&mut crate::ui_state::UiState),
    ) {
        let now = self.now().0;
        self.ui_state.update(now, change);
        self.main.dock = crate::dock_ui::prefs_of(self.ui_state.state());
    }

    /// Window placement (the saved geometry to put back, the monitors to put it on).
    pub(crate) fn test_place_mut(&mut self) -> &mut crate::place::Placer {
        &mut self.place
    }

    /// A tile is being dragged or resized.
    pub(crate) fn test_overview_busy(&self) -> bool {
        self.overview_state.busy()
    }

    /// Where the main view was drawn, and where it does not take swipes.
    pub(crate) fn test_main_rect(&self) -> (Option<Rect>, &[Rect]) {
        (self.main_rect, &self.swipe_block)
    }

    pub(crate) fn test_sliding(&self) -> bool {
        self.slide.is_some()
    }

    pub(crate) fn test_main_view_mut(&mut self) -> &mut ViewState {
        &mut self.main
    }

    pub(crate) fn test_main_session(&self) -> Option<&SessionKey> {
        self.main.session.as_ref()
    }

    /// Test hook: the main view's Research panel.
    pub(crate) fn test_research(&self) -> &crate::research_panel::ResearchView {
        &self.main.research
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
    fn keyless_telemetry_is_noticed_once() {
        assert!(!keyless_notice_due(false, 0));
        assert!(keyless_notice_due(false, 1));
        assert!(!keyless_notice_due(true, 1));
        assert!(!keyless_notice_due(true, 50));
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
