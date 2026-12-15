//! The eframe application: state, per-frame logic, header/status bars and panel placement.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use egui::{Color32, CornerRadius, Rect, Stroke, ViewportCommand, WindowLevel, pos2, vec2};
use glassbox_core::event::{Level, SessionKey};
use glassbox_core::ipc::{IpcServer, ServerStats};
use glassbox_core::layout::{self, LayoutInput, Orientation, PanelId};
use glassbox_core::model::{DEFAULT_CAPACITY, Model};
use glassbox_core::normalize::truncate_chars;
use glassbox_viewport::{Viewport, ViewportOptions};

use crate::activity::{self, ActivityView};
use crate::code_panel::CodeView;
use crate::header::{HeaderInfo, UiAction, header_ui};
use crate::hotkeys::{HotkeyAction, Hotkeys};
use crate::ingest::{Ingest, MAX_DRAIN_PER_FRAME, UiMsg, Waker};
use crate::otel::OtelReceiver;
use crate::panels::{self, Timeline};
use crate::preview::{PreviewServer, guess_entry};
use crate::settings::{QualitySetting, Settings};
use crate::theme;

/// How long app notices stay in the status bar.
const NOTICE_TTL: Duration = Duration::from_secs(8);
/// The live dot turns idle after this long without events.
pub const LIVE_WINDOW: Duration = Duration::from_secs(5);
/// Settings are written this long after the last change (slider drags).
const SAVE_DEBOUNCE: Duration = Duration::from_millis(600);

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
    notices: VecDeque<(String, Level, Instant)>,
    show_about: bool,
    prev_orientation: Option<Orientation>,
    last_event_at: Option<Instant>,
    last_frame_at: Option<Instant>,
}

impl GlassBoxApp {
    /// Builds the app inside the eframe creator (on the main thread).
    pub fn new(cc: &eframe::CreationContext<'_>, opts: StartOptions) -> GlassBoxApp {
        let ctx = cc.egui_ctx.clone();
        theme::apply(&ctx);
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
        let mut notices = VecDeque::new();
        for e in &hotkeys.errors {
            notices.push_back((format!("hotkey: {e}"), Level::Warning, Instant::now()));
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
            notices,
            show_about: false,
            prev_orientation: None,
            last_event_at: None,
            last_frame_at: None,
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

    fn notice(&mut self, text: impl Into<String>, level: Level) {
        let text = text.into();
        match level {
            Level::Error => log::error!("{text}"),
            Level::Warning => log::warn!("{text}"),
            _ => log::info!("{text}"),
        }
        self.notices.push_back((text, level, Instant::now()));
        while self.notices.len() > 16 {
            self.notices.pop_front();
        }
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
            self.notice(format!("cannot save settings: {e}"), Level::Warning);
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
                    self.notice("usage receiver listening on 127.0.0.1:4318", Level::Info);
                }
                Err(e) => self.notice(
                    format!("usage receiver: cannot bind 127.0.0.1:4318: {e}"),
                    Level::Error,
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
                    self.notice(format!("preview server failed to start: {e}"), Level::Error);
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
            self.notice("cannot open the browser", Level::Warning);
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
            self.notice("nothing to preview yet", Level::Info);
            return;
        };
        let dir = PathBuf::from(&cwd);
        let Some(entry) = guess_entry(&dir) else {
            self.notice(
                format!("no index.html in {}", truncate_chars(&cwd, 120)),
                Level::Info,
            );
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
            UiAction::CycleQuality => {
                self.quality = self.quality.next();
                self.settings.quality = self.quality;
                self.mark_settings_dirty();
            }
            UiAction::ToggleAbout => self.show_about = !self.show_about,
            UiAction::GoLive => {
                self.timeline.go_live();
                self.replay_cache = None;
            }
            UiAction::FollowChanged(f) => {
                self.settings.follow_newest_file = f;
                self.mark_settings_dirty();
            }
            UiAction::FocusFile(p) => {
                self.code.focus(&p);
                self.files_selected = Some(p);
            }
        }
    }

    /// Non-drawing per-frame work: drain events, hotkeys, preview server, settings.
    fn pump(&mut self, ctx: &egui::Context) {
        self.wake_pending.store(false, Ordering::Release);
        let now = Instant::now();
        let mut n = 0usize;
        let mut focus = false;
        while n < MAX_DRAIN_PER_FRAME {
            let Ok(msg) = self.ingest.messages.try_recv() else {
                break;
            };
            n += 1;
            match msg {
                UiMsg::Event(e) => {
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
            ctx.request_repaint();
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
                ctx.request_repaint_after(SAVE_DEBOUNCE);
            }
        }
        while self
            .notices
            .front()
            .is_some_and(|(_, _, t)| now.duration_since(*t) > NOTICE_TTL)
        {
            self.notices.pop_front();
        }
    }

    fn local_shortcuts(&mut self, ctx: &egui::Context) {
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

    fn status_bar(&self, ui: &mut egui::Ui, rect: Rect) {
        let opacity = self.panel_opacity();
        let painter = ui.painter_at(rect);
        painter.rect_filled(
            rect,
            CornerRadius::ZERO,
            theme::with_opacity(theme::BG, opacity),
        );
        painter.line_segment(
            [
                rect.left_top() + vec2(0.0, 0.5),
                rect.right_top() + vec2(0.0, 0.5),
            ],
            Stroke::new(1.0, theme::with_opacity(theme::BORDER, opacity.max(0.6))),
        );
        let inner = rect.shrink2(vec2(theme::GAP + 2.0, 0.0));
        if inner.width() < 40.0 {
            return;
        }
        let now = Instant::now();
        let font = theme::caption();
        let y = rect.center().y;
        let clip = painter.with_clip_rect(rect);

        // Left: connection, then throughput (dropped first when narrow).
        let mut left: Vec<(String, Color32, &str)> = Vec::new();
        match (&self.ipc.error, &self.ipc.stats) {
            (Some(e), _) => left.push((
                format!(
                    "{}  Not connected: {}",
                    theme::icon::WARNING,
                    truncate_chars(e, 80)
                ),
                theme::ERR,
                "The local IPC endpoint could not be opened",
            )),
            (None, Some(s)) => left.push((
                format!(
                    "{}  Listening · {} received",
                    theme::icon::PLUGS_CONNECTED,
                    human_count(s.received.load(Ordering::Relaxed))
                ),
                theme::DIM,
                "Local IPC endpoint is open",
            )),
            (None, None) => left.push((
                format!("{}  Listening", theme::icon::PLUGS_CONNECTED),
                theme::DIM,
                "Local IPC endpoint",
            )),
        }
        left.push((
            format!(
                "{}  {} ev/s",
                theme::icon::LIGHTNING,
                self.stats.events_per_sec(now)
            ),
            theme::FAINT,
            "Events per second",
        ));
        if let Some(ram) = self.stats.ram {
            #[allow(clippy::cast_precision_loss)]
            let mb = ram as f64 / (1024.0 * 1024.0);
            left.push((
                format!("{}  {mb:.0} MB", theme::icon::MEMORY),
                theme::FAINT,
                "Memory in use",
            ));
        }
        if let Some(o) = &self.otel {
            left.push((
                format!(
                    "{}  usage :{} · {}",
                    theme::icon::COINS,
                    o.port(),
                    o.stats().accepted.load(Ordering::Relaxed)
                ),
                theme::FAINT,
                "Usage receiver (OTLP)",
            ));
        }
        if let Some(p) = &self.preview {
            left.push((
                format!("{}  preview :{}", theme::icon::BROWSER, p.port()),
                theme::FAINT,
                "Local preview server",
            ));
        }

        // Right: the newest notice, else a hotkey hint (only when there is room).
        let right = if let Some((text, level, _)) = self
            .notices
            .iter()
            .rev()
            .find(|(_, l, _)| matches!(l, Level::Info | Level::Success))
        {
            Some((text.clone(), activity::level_color(*level)))
        } else if inner.width() >= 1100.0 {
            Some((
                "Ctrl+Alt+H  HUD   ·   Ctrl+Alt+G  pin   ·   Ctrl+Alt+P  preview".to_string(),
                theme::FAINT,
            ))
        } else {
            None
        };
        let right_g = right.map(|(t, c)| (clip.layout_no_wrap(t, font.clone(), c), c));
        let right_w = right_g
            .as_ref()
            .map_or(0.0, |(g, _)| g.size().x.min(inner.width() * 0.5));

        let mut x = inner.min.x;
        let limit = inner.max.x - right_w - if right_w > 0.0 { 16.0 } else { 0.0 };
        for (i, (text, color, tip)) in left.into_iter().enumerate() {
            let g = clip.layout_no_wrap(text, font.clone(), color);
            let w = g.size().x;
            if x + w > limit && i > 0 {
                break;
            }
            let r = Rect::from_min_size(
                pos2(x, rect.min.y),
                vec2(w.min(limit - x).max(0.0), rect.height()),
            );
            clip.with_clip_rect(r)
                .galley(pos2(x, y - g.size().y / 2.0), g, color);
            let _ = ui
                .interact(r, ui.scope_id().with(("status", i)), egui::Sense::hover())
                .on_hover_text(tip);
            x += w + 18.0;
        }
        if let Some((g, c)) = right_g {
            let w = g.size().x;
            let r = Rect::from_min_max(
                pos2(inner.max.x - right_w, rect.min.y),
                pos2(inner.max.x, rect.max.y),
            );
            clip.with_clip_rect(r).galley(
                pos2(inner.max.x - w.min(right_w), y - g.size().y / 2.0),
                g,
                c,
            );
        }
    }

    /// The 3D scene panel. Returns true if it needs another frame (animation).
    #[allow(clippy::too_many_arguments)]
    fn viewport_ui(
        viewport: &mut Option<Viewport>,
        quality: QualitySetting,
        see_through: bool,
        ui: &mut egui::Ui,
        content: Rect,
        bar: Rect,
        view: &Model,
        animate: bool,
        now_ms: u64,
    ) -> bool {
        let n = view.scene().len();
        if n > 0 {
            let meta = if n == 1 {
                "1 object".to_owned()
            } else {
                format!("{} objects", human_count(n as u64))
            };
            crate::chrome::bar_meta(ui, bar, bar.max.x, &meta, theme::FAINT);
        }
        // Inset so the 3D image keeps the card's rounded bottom corners visible.
        let inner = Rect::from_min_max(content.min + vec2(1.0, 0.0), content.max - vec2(1.0, 1.0));
        if inner.width() < 8.0 || inner.height() < 8.0 {
            return false;
        }
        let painter = ui.painter_at(content);
        let Some(vp) = viewport else {
            theme::empty_state(
                &painter,
                content,
                theme::icon::CUBE,
                "3D view unavailable",
                "The graphics device could not be used for 3D rendering.",
            );
            return false;
        };
        let opts = ViewportOptions {
            quality: quality.to_viewport(),
            now_ms,
            animate,
            show_grid: view.scene().grid().visible,
            transparent_background: see_through,
        };
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.set_clip_rect(inner.intersect(ui.clip_rect()));
        let resp = vp.ui(&mut child, view.scene(), &opts);
        if view.scene().is_empty() {
            let card = Rect::from_center_size(
                inner.center(),
                vec2(inner.width().min(320.0), inner.height().min(110.0)),
            );
            if card.width() > 120.0 && card.height() > 60.0 {
                painter.rect_filled(
                    card,
                    CornerRadius::same(10),
                    theme::with_opacity(theme::PANEL, 0.86),
                );
            }
            theme::empty_state(
                &painter,
                card,
                theme::icon::CUBE,
                "No 3D scene yet",
                "Claude builds here with the scene_apply tool.",
            );
        }
        resp.needs_repaint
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

    fn about_window(&mut self, ctx: &egui::Context) {
        if !self.show_about {
            return;
        }
        let mut open = true;
        let mut usage_toggle = None;
        let mut changed = false;
        let screen = ctx.content_rect();
        let width = (screen.width() - 32.0).clamp(240.0, 520.0);
        let section = |ui: &mut egui::Ui, glyph: &str, title: &str| {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(format!("{glyph}  {title}"))
                    .size(theme::FONT_TITLE)
                    .color(theme::TEXT),
            );
            ui.add_space(2.0);
        };
        let group = |ui: &mut egui::Ui, add: &mut dyn FnMut(&mut egui::Ui)| {
            egui::Frame::new()
                .fill(Color32::from_rgb(0x10, 0x13, 0x18))
                .stroke(Stroke::new(1.0, theme::BORDER))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    add(ui);
                });
        };
        egui::Window::new(format!("{}  Settings", theme::icon::GEAR_SIX))
            .id(egui::Id::unique("glassbox_settings"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .min_width(width)
            .max_width(width)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(screen.center())
            .show(ctx, |ui| {
                // Height follows the window: the content scrolls when it does not fit.
                let body_h = (screen.height() - 110.0).max(60.0);
                egui::ScrollArea::vertical()
                    .id_salt("about_scroll")
                    .max_height(body_h)
                    .min_scrolled_height(body_h.min(620.0))
                    .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "GlassBox {}: a live window into what Claude is doing.",
                            env!("CARGO_PKG_VERSION")
                        ))
                        .color(theme::DIM),
                    );

                    section(ui, theme::icon::EYE, "Display");
                    group(ui, &mut |ui| {
                        if ui.checkbox(&mut self.code.follow, "Code panel follows the newest file").changed() {
                            self.settings.follow_newest_file = self.code.follow;
                            changed = true;
                        }
                        changed |= ui
                            .checkbox(&mut self.settings.read_files_from_disk, "Read edited files from disk to show them in full (up to 2 MiB)")
                            .changed();
                    });

                    section(ui, theme::icon::PICTURE_IN_PICTURE, "HUD overlay");
                    group(ui, &mut |ui| {
                        changed |= ui.checkbox(&mut self.settings.start_in_hud, "Start in HUD mode").changed();
                        changed |= ui
                            .add(egui::Slider::new(&mut self.settings.hud_opacity, Settings::MIN_HUD_OPACITY..=1.0).text("Opacity"))
                            .changed();
                    });

                    section(ui, theme::icon::CUBE, "Graphics");
                    group(ui, &mut |ui| {
                        egui::ComboBox::from_label("Graphics API (applies at next start)")
                            .selected_text(self.settings.graphics.label())
                            .show_ui(ui, |ui| {
                                for g in [
                                    crate::settings::GraphicsSetting::Auto,
                                    crate::settings::GraphicsSetting::OpenGl,
                                    crate::settings::GraphicsSetting::Native,
                                ] {
                                    changed |= ui.selectable_value(&mut self.settings.graphics, g, g.label()).changed();
                                }
                            });
                        ui.label(
                            egui::RichText::new("Auto uses OpenGL on Windows and Linux (lowest memory) and Metal on macOS.")
                                .size(theme::FONT_CAPTION)
                                .color(theme::FAINT),
                        );
                    });

                    section(ui, theme::icon::COINS, "Token and cost usage");
                    group(ui, &mut |ui| {
                        let mut usage = self.settings.usage_receiver_enabled;
                        if ui.checkbox(&mut usage, "Usage receiver (OTLP/HTTP JSON on 127.0.0.1:4318)").changed() {
                            usage_toggle = Some(usage);
                        }
                        ui.label(egui::RichText::new("Then start Claude Code with:").size(theme::FONT_SMALL).color(theme::DIM));
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(
                                    "CLAUDE_CODE_ENABLE_TELEMETRY=1\nOTEL_LOGS_EXPORTER=otlp\nOTEL_EXPORTER_OTLP_PROTOCOL=http/json\nOTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318",
                                )
                                .monospace()
                                .size(theme::FONT_SMALL),
                            )
                            .selectable(true),
                        );
                    });

                    section(ui, theme::icon::LIGHTNING, "Shortcuts");
                    group(ui, &mut |ui| {
                        egui::Grid::new("hotkeys_grid").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                            for a in HotkeyAction::ALL {
                                ui.label(egui::RichText::new(a.binding()).monospace().size(theme::FONT_SMALL).color(theme::ACCENT));
                                let state = if self.hotkeys.is_registered(a) { "" } else { "  (unavailable)" };
                                ui.label(format!("{}{state}", a.description()));
                                ui.end_row();
                            }
                            ui.label(egui::RichText::new("F11").monospace().size(theme::FONT_SMALL).color(theme::ACCENT));
                            ui.label("Fullscreen (Esc leaves it)");
                            ui.end_row();
                        });
                        ui.label(
                            egui::RichText::new("Ctrl+Alt shortcuts work system-wide, even when GlassBox is not focused.")
                                .size(theme::FONT_CAPTION)
                                .color(theme::FAINT),
                        );
                    });

                    section(ui, theme::icon::INFO, "What GlassBox can and cannot see");
                    group(ui, &mut |ui| {
                        for line in [
                            "Claude Desktop chat prose is not visible; only tool calls are, and they arrive when complete.",
                            "Claude Code shows prompts, tool calls, file edits, shell output and subagents as hooks fire; hooks run asynchronously, so events can lag by a moment.",
                            "After an Edit, the full file is shown only if it is readable from disk (otherwise only the edited snippets).",
                            "The 3D view shows only what Claude sends through the GlassBox scene_apply tool.",
                            "Proxied MCP servers show their JSON-RPC traffic, not what the server does internally.",
                            "Everything stays on this machine: no network calls except the localhost preview and usage receiver.",
                        ] {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new("•").color(theme::FAINT));
                                ui.label(egui::RichText::new(line).size(theme::FONT_SMALL).color(theme::DIM));
                            });
                        }
                    });

                    section(ui, theme::icon::GAUGE, "Diagnostics");
                    group(ui, &mut |ui| {
                        let diag = format!(
                            "IPC endpoint: {}\nGraphics adapter: {}\nFrame rate: {} fps\nSettings file: {}",
                            self.ipc.endpoint,
                            self.gpu_name,
                            self.stats.fps(),
                            self.settings_path.display()
                        );
                        ui.add(egui::Label::new(egui::RichText::new(diag).size(theme::FONT_SMALL).color(theme::DIM)).selectable(true));
                    });
                    ui.add_space(6.0);
                });
            });
        if changed {
            self.read_files
                .store(self.settings.read_files_from_disk, Ordering::Relaxed);
            self.settings = self.settings.clone().sanitized();
            self.mark_settings_dirty();
        }
        if let Some(on) = usage_toggle {
            self.settings.usage_receiver_enabled = on;
            self.set_usage_receiver(on);
            self.mark_settings_dirty();
        }
        if !open {
            self.show_about = false;
        }
    }

    /// Warnings and errors as toasts in the bottom-right corner of `area` (newest at the bottom),
    /// so they are seen even when the status bar is hidden on small windows.
    fn toasts(&self, ui: &egui::Ui, area: Rect) {
        let now = Instant::now();
        let mut y = area.max.y - 10.0;
        let width = (area.width() - 20.0).clamp(120.0, 380.0);
        let painter = ui.painter_at(area);
        for (text, level, at) in self
            .notices
            .iter()
            .rev()
            .filter(|(_, l, _)| matches!(l, Level::Warning | Level::Error))
            .take(3)
        {
            let age = now.duration_since(*at).as_secs_f32();
            let ttl = NOTICE_TTL.as_secs_f32();
            let alpha = ((ttl - age) / 0.6).clamp(0.0, 1.0) * (age / 0.15).clamp(0.0, 1.0);
            if alpha <= 0.0 {
                continue;
            }
            let c = activity::level_color(*level);
            let glyph = if *level == Level::Error {
                theme::icon::X_CIRCLE
            } else {
                theme::icon::WARNING
            };
            let galley = painter.layout(
                text.clone(),
                theme::small(),
                theme::TEXT.gamma_multiply(alpha),
                width - 44.0,
            );
            let h = galley.size().y + 18.0;
            let r = Rect::from_min_max(
                pos2(area.max.x - 10.0 - width, y - h),
                pos2(area.max.x - 10.0, y),
            );
            if r.min.y < area.min.y {
                break;
            }
            let shadow = egui::Shadow {
                offset: [0, 4],
                blur: 16,
                spread: 0,
                color: Color32::from_black_alpha((110.0 * alpha) as u8),
            };
            painter.add(shadow.as_shape(r, CornerRadius::same(8)));
            painter.rect_filled(
                r,
                CornerRadius::same(8),
                theme::SURFACE_2.gamma_multiply(alpha),
            );
            painter.rect_stroke(
                r,
                CornerRadius::same(8),
                Stroke::new(1.0, c.gamma_multiply(0.5 * alpha)),
                egui::StrokeKind::Inside,
            );
            painter.text(
                pos2(r.min.x + 16.0, r.min.y + 9.0 + 7.0),
                egui::Align2::CENTER_CENTER,
                glyph,
                theme::icon_font(),
                c.gamma_multiply(alpha),
            );
            painter.galley(pos2(r.min.x + 32.0, r.min.y + 9.0), galley, theme::TEXT);
            y = r.min.y - 8.0;
        }
    }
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
        let now = Instant::now();
        let now_ms = glassbox_core::now_ms();
        let dt = self
            .last_frame_at
            .map_or(0.0, |t| now.duration_since(t).as_secs_f64())
            .min(0.25);
        self.last_frame_at = Some(now);
        self.stats.frame(now);
        self.local_shortcuts(&ctx);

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
        let mut needs_repaint = false;
        let mut repaint_after: Option<Duration> = None;
        let mut actions: Vec<UiAction> = Vec::new();
        {
            let view: &Model = replay.as_ref().map_or(&self.model, |(_, m)| m);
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
                opacity: self.panel_opacity(),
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
            if status_h > 0.0 {
                self.status_bar(ui, status_rect);
            }

            if central.width() > 40.0 && central.height() > 40.0 {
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
                let opacity = self.panel_opacity();
                let filter = self.session_filter.clone();
                self.tabs.observe(view, now_ms);
                let see_through = self.see_through_panels();
                let to_rect = |r: layout::Rect| {
                    Rect::from_min_size(central.min + vec2(r.x, r.y), vec2(r.w, r.h))
                        .intersect(central)
                };
                for slot in &lay.slots {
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
                            if let Some(f) =
                                self.code.ui(ui, content, bar, view, replay_seq.is_some())
                            {
                                actions.push(UiAction::FollowChanged(f));
                            }
                            needs_repaint |= self.code.animating();
                        }
                        PanelId::Activity => {
                            let spinning = self.activity.ui(
                                ui,
                                content,
                                bar,
                                view,
                                filter.as_ref(),
                                replay_seq,
                                now_ms,
                            );
                            if spinning {
                                repaint_after = Some(Duration::from_millis(100));
                            }
                        }
                        PanelId::Terminal => {
                            panels::terminal_ui(ui, content, bar, view, filter.as_ref());
                        }
                        PanelId::Files => {
                            if let Some(p) = panels::files_ui(
                                ui,
                                content,
                                bar,
                                view,
                                self.files_selected.as_deref(),
                                now_ms,
                            ) {
                                actions.push(UiAction::FocusFile(p));
                            }
                        }
                        PanelId::Viewport => {
                            needs_repaint |= Self::viewport_ui(
                                &mut self.viewport,
                                self.quality,
                                see_through,
                                ui,
                                content,
                                bar,
                                view,
                                replay_seq.is_none(),
                                now_ms,
                            );
                        }
                        PanelId::Timeline => {}
                    }
                }
                if let Some(r) = lay.timeline {
                    let rect = to_rect(r);
                    if rect.is_positive() {
                        let out = self.timeline.ui(ui, rect, &self.model, now_ms, opacity);
                        if out.animate {
                            repaint_after = Some(Duration::from_millis(33));
                        }
                    }
                }
            }
            self.activity.detail_window(&ctx, view);
        }
        self.replay_cache = replay;
        for a in actions {
            self.apply_ui_action(&ctx, a);
        }
        self.about_window(&ctx);
        self.toasts(ui, central);
        if self.notices.iter().any(|(_, l, t)| {
            matches!(l, Level::Warning | Level::Error) && now.duration_since(*t) < NOTICE_TTL
        }) {
            ctx.request_repaint_after(Duration::from_millis(50));
        }

        if needs_repaint {
            ctx.request_repaint();
        }
        if let Some(d) = repaint_after {
            ctx.request_repaint_after(d);
        }
        if let Some(t) = self.last_event_at {
            let since = now.duration_since(t);
            if since < LIVE_WINDOW {
                ctx.request_repaint_after(LIVE_WINDOW - since + Duration::from_millis(50));
            }
        }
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
        self.show_about = true;
    }

    /// Test hook: posts a notice (as if something failed).
    pub(crate) fn test_notice(&mut self, text: &str, level: Level) {
        self.notice(text.to_owned(), level);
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
}
