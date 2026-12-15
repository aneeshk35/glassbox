//! The eframe application: state, per-frame logic and panel placement.
//!
//! Panels, bars, toasts and the settings window live in their own modules; this one owns the
//! state, drains events, applies deferred [`UiAction`]s and drives the single animation clock
//! ([`AnimClock`]) that decides when the next frame happens.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use egui::{CornerRadius, Rect, ViewportCommand, WindowLevel, pos2, vec2};
use glassbox_core::event::{Level, Origin, SessionKey};
use glassbox_core::ipc::{IpcServer, ServerStats};
use glassbox_core::layout::{self, LayoutInput, Orientation, PanelId};
use glassbox_core::model::{DEFAULT_CAPACITY, Model};
use glassbox_core::normalize::truncate_chars;
use glassbox_viewport::Viewport;

use crate::actions::UiAction;
use crate::activity::ActivityView;
use crate::code_panel::CodeView;
use crate::header::{HeaderInfo, header_ui};
use crate::hotkeys::{HotkeyAction, Hotkeys};
use crate::ingest::{Ingest, MAX_DRAIN_PER_FRAME, UiMsg, Waker};
use crate::motion::{self, AnimClock, Class, FrameCtx, OsMotionPref};
use crate::onboarding::{self, OnboardingInputs};
use crate::otel::OtelReceiver;
use crate::panels::{self, Timeline};
use crate::preview::{PreviewServer, guess_entry};
use crate::settings::{QualitySetting, ReduceMotionSetting, Settings};
use crate::settings_ui::{SettingsAction, SettingsCx, SettingsSection, SettingsUiState};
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
    /// Test hook: how far the app's clock runs ahead of the real one.
    #[cfg(test)]
    test_skew: Duration,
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
            focus_panel: None,
            clock: AnimClock::new(Instant::now(), glassbox_core::now_ms()),
            os_motion: OsMotionPref::default(),
            reduce_applied: None,
            zoom_applied: ui_scale,
            prev_orientation: None,
            last_event_at: None,
            last_frame_at: None,
            #[cfg(test)]
            test_skew: Duration::ZERO,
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
        self.toasts.reply(text);
    }

    /// Logs a notice and shows it (as a toast, or in the status bar for plain info).
    fn notice(&mut self, text: impl Into<String>, level: Level, action: Option<NoticeAction>) {
        let text = text.into();
        match level {
            Level::Error => log::error!("{text}"),
            Level::Warning => log::warn!("{text}"),
            _ => log::info!("{text}"),
        }
        self.toasts.push(text, level, action);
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

    fn set_hud(&mut self, ctx: &egui::Context, on: bool) {
        self.hud = on;
        let passthrough = on && self.hotkeys.hud_escape_available();
        ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(passthrough));
        ctx.send_viewport_cmd(ViewportCommand::Decorations(!on));
        let level = if on || self.pinned {
            WindowLevel::AlwaysOnTop
        } else {
            WindowLevel::Normal
        };
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(level));
        if on && !passthrough {
            self.notice(
                "HUD without click-through: the Ctrl+Alt+H hotkey is unavailable, so the window stays clickable",
                Level::Warning,
                Some(NoticeAction::ChangeShortcut),
            );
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
                    self.reply("usage receiver listening on 127.0.0.1:4318");
                }
                Err(e) => self.notice(
                    format!("usage receiver: cannot bind 127.0.0.1:4318: {e}"),
                    Level::Error,
                    Some(NoticeAction::OpenSettings(SettingsSection::Usage)),
                ),
            }
        } else if !on {
            self.otel = None;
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
        self.focus_panel = None;
        self.last_preview_gen = 0;
        self.session_filter = None;
        if let Some(vp) = &mut self.viewport {
            vp.reset_camera();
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
            HotkeyAction::Reset => self.reset(),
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
            // Until the clear flow with undo lands, clearing works as before.
            UiAction::RequestClear => self.reset(),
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
            UiAction::JumpToTool(id) => {
                // Until the feed can scroll to it: bring the feed forward and open the call.
                self.focus_panel = Some(PanelId::Activity);
                if let Some(i) = self.model.tool_calls().iter().position(|t| t.id == id) {
                    self.activity.open_detail_at(&self.model, i);
                }
                self.selected = Some(id);
            }
            // Declared for features that land later.
            UiAction::ConfirmClear
            | UiAction::UndoClear
            | UiAction::ToggleDnd
            | UiAction::PillClicked
            | UiAction::DismissLoop(_) => {}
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
        if f11 || (esc && fullscreen) {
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

    /// Applies Reduce Motion and the UI zoom to egui when they changed.
    fn apply_motion_and_zoom(&mut self, ctx: &egui::Context, now: Instant) -> bool {
        let reduce = match self.settings.reduce_motion {
            ReduceMotionSetting::Auto => self.os_motion.reduced(now),
            ReduceMotionSetting::On => true,
            ReduceMotionSetting::Off => false,
        };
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

    fn panel_opacity(&self) -> f32 {
        if self.see_through_panels() {
            self.settings
                .hud_opacity
                .clamp(Settings::MIN_HUD_OPACITY, 1.0)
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
        };
        let actions = crate::settings_ui::settings_window(
            ctx,
            &mut self.settings_ui,
            &mut self.settings,
            &cx,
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
                SettingsAction::UsageReceiver(on) => {
                    self.settings.usage_receiver_enabled = on;
                    self.set_usage_receiver(on);
                    self.mark_settings_dirty();
                }
            }
        }
    }
}

/// True when a screen `logical_width` points wide at `ui_scale` deserves the zoom hint.
fn wants_zoom_hint(logical_width: f32, ui_scale: f32) -> bool {
    logical_width > ZOOM_HINT_WIDTH && ui_scale < ZOOM_HINT_SCALE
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
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump(ctx);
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
        let window_alpha = (self.hud && !self.transparent_surface)
            .then(|| crate::window_alpha::alpha_for(self.settings.hud_opacity));
        self.window_alpha.apply(frame, window_alpha);
        if !self.see_through_panels() {
            ui.painter()
                .rect_filled(full, CornerRadius::ZERO, theme::BG);
        }
        // Bars collapse on very small windows so the panels keep the space.
        let header_h = if full.height() >= 90.0 {
            theme::HEADER_H
        } else {
            0.0
        };
        let status_h = if full.height() >= 240.0 && full.width() >= 240.0 {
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
        let central = Rect::from_min_max(
            pos2(full.min.x + margin, header_rect.max.y + margin),
            pos2(full.max.x - margin, status_rect.min.y - margin),
        );

        // Take the replay model out so panels can borrow it alongside `&mut self` views.
        let replay = self.replay_cache.take();
        let replay_seq = replay.as_ref().map(|(s, _)| *s);
        let mut actions: Vec<UiAction> = Vec::new();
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
        {
            let view: &Model = replay.as_ref().map_or(&self.model, |(_, m)| m);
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
                now_ms,
                opacity,
                fullscreen: ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)),
            };
            if header_h > 0.0 {
                header_ui(
                    ui,
                    header_rect,
                    view,
                    &info,
                    &mut self.session_filter,
                    &mut actions,
                );
            }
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

            let onboarding = !self.settings.seen_first_event
                && self.model.sessions().is_empty()
                && replay_seq.is_none()
                && onboarding::show(
                    ui,
                    central,
                    &OnboardingInputs {
                        ipc_ok: self.ipc.error.is_none(),
                        events_seen: self.last_event_at.is_some(),
                        hooks_hint: (),
                        mcp_seen: self
                            .model
                            .events()
                            .iter()
                            .any(|e| e.origin == Origin::McpClient),
                        usage_seen: self.model.usage().requests > 0,
                        otel_enabled: self.otel.is_some(),
                    },
                    &mut fx,
                );
            if !onboarding && central.width() > 40.0 && central.height() > 40.0 {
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
                    let chrome =
                        crate::chrome::slot_frame(ui, rect, slot, active, &self.tabs, opacity);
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
                            self.code
                                .ui(ui, content, bar, view, replay_seq.is_some(), &mut fx);
                        }
                        PanelId::Activity => {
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
                        PanelId::Terminal => {
                            panels::terminal_ui(ui, content, bar, view, filter.as_ref(), &mut fx);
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
                // A panel to focus that is not on screen at this size: forget it.
                self.focus_panel = None;
            }
            self.activity.detail_window(&ctx, view);
            let clicked = self.toasts.ui(ui, central, &mut fx);
            fx.actions.extend(clicked);
            self.status.overlay(ui, full, self.stats.fps(), &fx);
        }
        self.replay_cache = replay;
        if !actions.is_empty() {
            // Applied after drawing: show their effect in a follow-up frame.
            self.clock.want_in(Duration::ZERO, Class::Arrival);
        }
        for a in actions {
            self.apply_ui_action(&ctx, a);
        }
        self.settings_window(&ctx);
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

    /// Test hook: switches HUD mode without touching a real window.
    pub(crate) fn test_set_hud(&mut self, on: bool) {
        self.hud = on;
    }

    /// Test hook: opens the settings window.
    /// Test hook: opens the detail window of the tool call at `index`.
    pub(crate) fn test_open_tool_detail(&mut self, index: usize) {
        self.activity.open_detail_at(&self.model, index);
    }

    /// Test hook: index of the first tool call named `tool`.
    pub(crate) fn test_tool_index(&self, tool: &str) -> Option<usize> {
        self.model.tool_calls().iter().position(|t| t.tool == tool)
    }

    /// Test hook: closes the tool detail window.
    pub(crate) fn test_close_tool_detail(&mut self) {
        self.activity.detail = None;
    }

    pub(crate) fn test_open_settings(&mut self) {
        self.settings_ui.open = true;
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

    /// Test hook: the UI zoom as handed to egui.
    pub(crate) fn test_zoom_applied(&self) -> f32 {
        self.zoom_applied
    }

    /// Test hook: number of events folded into the model.
    pub(crate) fn test_event_count(&self) -> usize {
        self.model.events().len()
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
    fn zoom_hint_only_on_very_wide_unzoomed_screens() {
        assert!(wants_zoom_hint(3840.0, 1.0));
        assert!(!wants_zoom_hint(2560.0, 1.0), "a QHD screen is fine");
        assert!(!wants_zoom_hint(3840.0, 1.3), "already zoomed");
    }
}
