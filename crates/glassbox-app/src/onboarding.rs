//! First-run onboarding: a welcome card with a setup checklist that ticks itself, shown instead
//! of the panel layout until the first real event arrives.
//!
//! The checklist is derived each frame from [`OnboardingInputs`] plus one read-only look at
//! Claude Code's `settings.json`, taken on a background thread once per process. Nothing moves
//! unless a row just ticked or the card is fading out, so a static card costs no frames.

use std::path::Path;
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Galley, Painter, Pos2, Rect, Sense, Shape,
    Stroke, Vec2, pos2, vec2,
};
use serde_json::Value;

use crate::actions::UiAction;
use crate::motion::{self, Class, FrameCtx};
use crate::settings_ui::SettingsSection;
use crate::theme::{self, icon};

/// What onboarding knows about the setup so far.
pub struct OnboardingInputs {
    /// The IPC endpoint is listening.
    pub ipc_ok: bool,
    /// Any event (demo included) has arrived this run.
    pub events_seen: bool,
    /// Placeholder the app still passes; the hooks are detected here (see [`hooks_in_settings`]).
    #[allow(
        dead_code,
        reason = "superseded by onboarding's own settings.json check; app.rs still passes it"
    )]
    pub hooks_hint: (),
    /// An MCP client (Claude Desktop) has connected.
    pub mcp_seen: bool,
    /// Usage (token and cost) records have arrived.
    pub usage_seen: bool,
    /// The usage receiver is running.
    pub otel_enabled: bool,
}

/// What onboarding did this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OnboardingOut {
    /// It took the space (the app then skips the panel layout).
    pub shown: bool,
    /// The user chose "I'll do it later": the app should persist `seen_first_event`. Until it
    /// does, the card stays hidden for the rest of this run.
    #[allow(
        dead_code,
        reason = "app.rs persists it as settings.seen_first_event in a later pass"
    )]
    pub dismissed: bool,
}

/// Whether Claude Code's user settings register the GlassBox hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookCheck {
    /// A hook command mentions `glassbox-hook`.
    Installed,
    /// The settings parse but no hook command mentions `glassbox-hook`.
    NotFound,
    /// The settings file is missing, unreadable or not JSON.
    Unknown,
}

/// What GlassBox's hook commands contain (`glassbox install` points them at `glassbox-hook`).
const HOOK_MARKER: &str = "glassbox-hook";
/// The command that installs the hooks (and the MCP server).
const INSTALL_CMD: &str = "glassbox install";
/// The command that plays the scripted demo.
const DEMO_CMD: &str = "glassbox demo";

/// Width of the welcome card; narrower windows get their full width minus [`SIDE_MARGIN`].
const CARD_W: f32 = 520.0;
/// Space left beside the card on narrow windows (both sides together).
const SIDE_MARGIN: f32 = 24.0;
/// Inside padding of the card.
const CARD_PAD: f32 = 24.0;
/// Inside padding of the card when space is short.
const CARD_PAD_TIGHT: f32 = 16.0;
/// Side of the GlassBox mark's tile.
const MARK: f32 = 40.0;
/// Below this size only the checklist text is shown.
const MIN_CARD: Vec2 = vec2(320.0, 240.0);
/// Horizontal padding inside a checklist row.
const ROW_PAD_X: f32 = 12.0;
/// Vertical padding inside a checklist row.
const ROW_PAD_Y: f32 = 9.0;
/// Width of the glyph column of a checklist row.
const GLYPH_COL: f32 = 26.0;
/// Narrowest the text of a row may get before its action moves below it.
const MIN_ROW_TEXT: f32 = 150.0;
/// Height of a row in the text-only fallback.
const TEXT_ROW_H: f32 = 18.0;
/// Height of the primary button.
const BUTTON_H: f32 = 30.0;
/// Side of the copy button beside the install command.
const COPY_SIDE: f32 = 22.0;
/// How long a row's check takes to stroke in.
const TICK: Duration = Duration::from_millis(220);
/// How long the card polls for the hooks check before calling it unknown.
const HOOK_POLL_FOR: Duration = Duration::from_secs(3);
/// How often the card polls for the hooks check.
const HOOK_POLL_EVERY: Duration = Duration::from_millis(100);

/// The checklist, in order.
const LISTENING: &str = "GlassBox is listening";
const HOOKS: &str = "Claude Code hooks installed";
const MCP: &str = "GlassBox MCP server (optional, for 3D scenes)";
const USAGE: &str = "Token and cost tracking (optional)";

const TITLE: &str = "Watch Claude work";
const SUBTITLE: &str = "Every tool call, edit and command Claude runs, live as it happens.";
const PLAY: &str = "Play the demo";
const PLAY_COPIED: &str = "Copied \u{b7} run it in a terminal";
const PLAY_TIP: &str = "Copies `glassbox demo` to the clipboard. Run it in a terminal to stream \
                        a scripted session into GlassBox.";
const LATER: &str = "I'll do it later";
const TIP: &str = "Tip: hover any icon to see its shortcut";

// ---------------------------------------------------------------------------------------------
// Hook detection

/// Looks for the GlassBox hook in the text of a Claude Code `settings.json`. Bad JSON is
/// [`HookCheck::Unknown`]; JSON without a hook command mentioning `glassbox-hook` is
/// [`HookCheck::NotFound`].
pub fn hooks_in_settings(text: &str) -> HookCheck {
    let Ok(settings) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        return HookCheck::Unknown;
    };
    match settings.get("hooks") {
        Some(hooks) if mentions_hook(hooks) => HookCheck::Installed,
        _ => HookCheck::NotFound,
    }
}

/// True when any `command` string under `v` mentions the GlassBox hook.
fn mentions_hook(v: &Value) -> bool {
    match v {
        Value::Object(map) => map.iter().any(|(k, v)| match v {
            Value::String(s) => k == "command" && s.contains(HOOK_MARKER),
            _ => mentions_hook(v),
        }),
        Value::Array(items) => items.iter().any(mentions_hook),
        _ => false,
    }
}

/// Reads a settings file (read-only); a missing or unreadable file is [`HookCheck::Unknown`].
fn hooks_in_file(path: Option<&Path>) -> HookCheck {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map_or(HookCheck::Unknown, |text| hooks_in_settings(&text))
}

/// The settings file the hooks check reads. Tests never read the user's real configuration.
fn claude_settings_file() -> Option<std::path::PathBuf> {
    if cfg!(test) {
        None
    } else {
        glassbox_core::paths::claude_code_settings_file()
    }
}

/// The hooks check's result (`None` until the background read finishes).
static HOOK_CHECK: OnceLock<Mutex<Option<HookCheck>>> = OnceLock::new();
/// Starts the background read once per process.
static HOOK_CHECK_STARTED: Once = Once::new();

/// The hooks check, starting its background read on first use. `None` while it runs.
fn hook_check() -> Option<HookCheck> {
    let cell = HOOK_CHECK.get_or_init(|| Mutex::new(None));
    HOOK_CHECK_STARTED.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("glassbox-hooks-check".into())
            .spawn(|| {
                let found = hooks_in_file(claude_settings_file().as_deref());
                if let Some(cell) = HOOK_CHECK.get() {
                    *cell.lock().unwrap_or_else(PoisonError::into_inner) = Some(found);
                }
            });
        if let Err(e) = spawned {
            log::warn!("could not start the hooks check: {e}");
            *cell.lock().unwrap_or_else(PoisonError::into_inner) = Some(HookCheck::Unknown);
        }
    });
    *cell.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------------------------------------
// The checklist

/// Where a checklist row stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    /// Not done yet.
    Pending,
    /// Done (an OK check).
    Done,
    /// Broken (an ERR triangle).
    Failed,
}

/// What a row offers to do about itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fix {
    /// Nothing.
    None,
    /// A link to the Diagnostics settings.
    OpenDiagnostics,
    /// The install command as a mono chip, with a copy button.
    CopyInstall,
    /// A link to the usage settings.
    SetUpUsage,
}

/// One checklist row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    label: &'static str,
    status: Status,
    /// What the status means, in a few words.
    caption: String,
    fix: Fix,
}

/// "2s ago", "3m ago" ("just now" under a second).
fn ago(d: Duration) -> String {
    match d.as_secs() {
        0 => "just now".to_owned(),
        s @ 1..60 => format!("{s}s ago"),
        s => format!("{}m ago", s / 60),
    }
}

/// The checklist for `inputs`, the hooks check (`None`: still reading) and how long ago the
/// first event arrived.
fn checklist(
    inputs: &OnboardingInputs,
    hooks: Option<HookCheck>,
    first_event_ago: Option<Duration>,
) -> [Item; 4] {
    let listening = if inputs.ipc_ok {
        Item {
            label: LISTENING,
            status: Status::Done,
            caption: "Ready for events".to_owned(),
            fix: Fix::None,
        }
    } else {
        Item {
            label: LISTENING,
            status: Status::Failed,
            caption: "Could not open the event pipe".to_owned(),
            fix: Fix::OpenDiagnostics,
        }
    };
    let (status, caption, fix) = if inputs.events_seen {
        let when = first_event_ago.map_or_else(|| "just now".to_owned(), ago);
        (
            Status::Done,
            format!("Connected \u{b7} first event {when}"),
            Fix::None,
        )
    } else {
        match hooks {
            Some(HookCheck::Installed) => (
                Status::Done,
                "Installed \u{b7} waiting for the first event".to_owned(),
                Fix::None,
            ),
            Some(HookCheck::NotFound) => (
                Status::Pending,
                "Not set up yet \u{b7} run this in a terminal".to_owned(),
                Fix::CopyInstall,
            ),
            Some(HookCheck::Unknown) => (
                Status::Pending,
                "Not detected \u{b7} run this in a terminal".to_owned(),
                Fix::CopyInstall,
            ),
            None => (
                Status::Pending,
                "Checking Claude Code settings\u{2026}".to_owned(),
                Fix::None,
            ),
        }
    };
    let hooks = Item {
        label: HOOKS,
        status,
        caption,
        fix,
    };
    let mcp = Item {
        label: MCP,
        status: if inputs.mcp_seen {
            Status::Done
        } else {
            Status::Pending
        },
        caption: if inputs.mcp_seen {
            "Claude Desktop connected".to_owned()
        } else {
            "Waiting for Claude Desktop \u{b7} glassbox install adds it".to_owned()
        },
        fix: Fix::None,
    };
    let usage = if inputs.usage_seen {
        Item {
            label: USAGE,
            status: Status::Done,
            caption: "Receiving usage".to_owned(),
            fix: Fix::None,
        }
    } else {
        Item {
            label: USAGE,
            status: Status::Pending,
            caption: if inputs.otel_enabled {
                "Receiver on \u{b7} waiting for Claude Code telemetry".to_owned()
            } else {
                "Off \u{b7} shows tokens and cost per turn".to_owned()
            },
            fix: Fix::SetUpUsage,
        }
    };
    [listening, hooks, mcp, usage]
}

// ---------------------------------------------------------------------------------------------
// State between frames

/// Onboarding's state between frames (egui temp memory).
#[derive(Clone, Debug, Default)]
struct Memory {
    /// Row statuses as last drawn (`None` before the first frame).
    last: Option<[Status; 4]>,
    /// When each row's check started stroking in (`None`: not stroking).
    ticked_at: [Option<Instant>; 4],
    /// When the card started fading out.
    fade_at: Option<Instant>,
    /// The pass the card was last drawn in.
    drawn_pass: Option<u64>,
    /// When the first event arrived (while the card was up).
    first_event_at: Option<Instant>,
    /// When the card started waiting for the hooks check.
    hooks_since: Option<Instant>,
    /// "Play the demo" copied its command.
    demo_copied: bool,
    /// The install command was copied.
    install_copied: bool,
    /// "I'll do it later" was clicked.
    dismissed: bool,
}

impl Memory {
    /// Notes this frame's row statuses: a row that turned [`Status::Done`] since the last frame
    /// strokes its check in over [`TICK`] (instantly with Reduce Motion). Returns each row's
    /// check progress (0..=1) and whether a stroke is still running (wants frames).
    fn tick(&mut self, statuses: [Status; 4], now: Instant, reduce: bool) -> ([f32; 4], bool) {
        let prev = self.last.replace(statuses);
        let mut progress = [0.0; 4];
        let mut moving = false;
        for (i, status) in statuses.iter().enumerate() {
            if *status != Status::Done {
                self.ticked_at[i] = None;
                continue;
            }
            if !reduce && prev.is_some_and(|p| p[i] != Status::Done) {
                self.ticked_at[i] = Some(now);
            }
            progress[i] = match self.ticked_at[i] {
                Some(at) => {
                    let t = now.saturating_duration_since(at).as_secs_f32() / TICK.as_secs_f32();
                    if t >= 1.0 {
                        self.ticked_at[i] = None;
                        1.0
                    } else {
                        moving = true;
                        motion::ease_out_cubic(t)
                    }
                }
                None => 1.0,
            };
        }
        (progress, moving)
    }

    /// The card's opacity this frame, or `None` when it is gone. Once an event arrives, a card
    /// that was on screen last pass fades out over `fade`; one that was not stays away.
    fn visibility(
        &mut self,
        events_seen: bool,
        pass: u64,
        now: Instant,
        fade: Duration,
    ) -> Option<f32> {
        if self.dismissed {
            return None;
        }
        let drawn_last = self.drawn_pass.is_some_and(|p| p + 1 >= pass);
        if !events_seen {
            self.fade_at = None;
            self.drawn_pass = Some(pass);
            return Some(1.0);
        }
        let at = match self.fade_at {
            Some(at) => at,
            None if drawn_last => *self.fade_at.insert(now),
            None => return None,
        };
        let t = now.saturating_duration_since(at).as_secs_f32() / fade.as_secs_f32().max(1e-3);
        if t >= 1.0 {
            self.drawn_pass = None;
            return None;
        }
        self.drawn_pass = Some(pass);
        Some(1.0 - motion::standard(t))
    }
}

// ---------------------------------------------------------------------------------------------
// Drawing

/// Draws onboarding into `rect`. Returns true when it took the space (the app then skips the
/// panel layout).
pub fn show(ui: &mut egui::Ui, rect: Rect, inputs: &OnboardingInputs, fx: &mut FrameCtx) -> bool {
    run(ui, rect, inputs, fx).shown
}

/// Draws onboarding into `rect`: the welcome card centred over skeleton panels, or only the
/// checklist text when `rect` is under 320×240 or the card does not fit.
pub fn run(
    ui: &mut egui::Ui,
    rect: Rect,
    inputs: &OnboardingInputs,
    fx: &mut FrameCtx,
) -> OnboardingOut {
    if !rect.is_finite() || rect.width() < 40.0 || rect.height() < TEXT_ROW_H {
        return OnboardingOut::default();
    }
    let id = ui.scope_id().with("onboarding");
    let now = fx.clock.now();
    let pass = ui.ctx().cumulative_pass_nr();
    let mut mem: Memory = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let fade = if fx.reduce_motion {
        motion::FAST
    } else {
        motion::SLOW
    };
    let Some(alpha) = mem.visibility(inputs.events_seen, pass, now, fade) else {
        let dismissed = mem.dismissed;
        ui.data_mut(|d| d.insert_temp(id, mem));
        return OnboardingOut {
            shown: false,
            dismissed,
        };
    };
    if alpha < 1.0 {
        fx.clock.want_in(Duration::ZERO, Class::Arrival);
    }

    let mut hooks = hook_check();
    if hooks.is_none() {
        let since = *mem.hooks_since.get_or_insert(now);
        if now.saturating_duration_since(since) < HOOK_POLL_FOR {
            fx.clock.want_in(HOOK_POLL_EVERY, Class::Indicator);
        } else {
            hooks = Some(HookCheck::Unknown);
        }
    }
    if inputs.events_seen {
        mem.first_event_at
            .get_or_insert(fx.last_event_at.unwrap_or(now));
    } else {
        mem.first_event_at = None;
    }
    let first_event_ago = mem.first_event_at.map(|t| now.saturating_duration_since(t));
    let items = checklist(inputs, hooks, first_event_ago);
    let (progress, moving) = mem.tick(items.clone().map(|i| i.status), now, fx.reduce_motion);
    if moving {
        fx.clock.want_in(Duration::ZERO, Class::Arrival);
    }

    let mut painter = ui.painter_at(rect);
    painter.multiply_opacity(alpha);
    let mut cx = Cx {
        ui,
        painter,
        id,
        interactive: alpha >= 1.0,
        opacity: fx.opacity,
        mem: &mut mem,
        actions: fx.actions,
    };
    let fits = rect.width() >= MIN_CARD.x
        && rect.height() >= MIN_CARD.y
        && card(&mut cx, rect, &items, &progress);
    if !fits {
        text_only(&mut cx, rect, &items, &progress);
    }
    let dismissed = mem.dismissed;
    ui.data_mut(|d| d.insert_temp(id, mem));
    OnboardingOut {
        shown: true,
        dismissed,
    }
}

/// What the drawing functions share.
struct Cx<'a, 'u> {
    ui: &'u mut egui::Ui,
    /// Clipped to onboarding's rect, at the fade's opacity.
    painter: Painter,
    id: egui::Id,
    /// Clicks count (not while fading out).
    interactive: bool,
    /// Surface opacity (below 1 in see-through HUD mode).
    opacity: f32,
    mem: &'a mut Memory,
    actions: &'a mut Vec<UiAction>,
}

impl Cx<'_, '_> {
    /// A clickable (or, while fading, hover-only) area with an accessible name.
    fn button(&mut self, rect: Rect, key: &str, role: egui::Role, label: &str) -> egui::Response {
        let sense = if self.interactive {
            Sense::click()
        } else {
            Sense::hover()
        };
        let resp = self.ui.interact(rect, self.id.with(key), sense);
        resp.widget_info(|| egui::WidgetInfo::labeled(role, self.interactive, label));
        if self.interactive && resp.hovered() {
            self.ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        resp
    }

    /// Names a painted area for assistive tech (and tests).
    fn label(&mut self, rect: Rect, key: &str, label: &str) {
        let resp = self.ui.interact(rect, self.id.with(key), Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
    }
}

/// A galley of `text` wrapped at `width` into at most `rows` rows, cut with an ellipsis.
fn wrapped(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
    rows: usize,
) -> Arc<Galley> {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, width.max(1.0));
    job.wrap.max_rows = rows;
    job.wrap.overflow_character = Some('\u{2026}');
    painter.layout_job(job)
}

/// A single line of `text`, cut with an ellipsis at `width`.
fn line(painter: &Painter, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(width.max(1.0));
    painter.layout_job(job)
}

/// The accessible name of a row: its label and where it stands.
fn row_name(item: &Item) -> String {
    let state = match item.status {
        Status::Pending => "to do",
        Status::Done => "done",
        Status::Failed => "failed",
    };
    format!("{}: {state} \u{b7} {}", item.label, item.caption)
}

/// Paints a row's glyph centred on `c` at radius `r`: an open circle while pending, an OK check
/// stroked in by `progress` when done, an ERR triangle when failed.
fn row_glyph(painter: &Painter, c: Pos2, r: f32, status: Status, progress: f32) {
    match status {
        Status::Pending => {
            painter.circle_stroke(c, r - 1.0, Stroke::new(1.25, theme::FAINT_DECOR));
        }
        Status::Failed => {
            theme::state_glyph(painter, c, r * 0.8, theme::StateGlyph::Triangle, theme::ERR);
        }
        Status::Done => {
            let p = progress.clamp(0.0, 1.0);
            if p < 1.0 {
                painter.circle_stroke(
                    c,
                    r - 1.0,
                    Stroke::new(1.25, theme::FAINT_DECOR.gamma_multiply(1.0 - p)),
                );
            }
            painter.circle_filled(c, r, theme::tint(theme::OK, theme::TINT_CHIP * 1.5 * p));
            // The check, drawn along its length up to `p`.
            let pts = [
                c + vec2(-0.5, 0.02) * r,
                c + vec2(-0.14, 0.4) * r,
                c + vec2(0.55, -0.4) * r,
            ];
            let first = pts[0].distance(pts[1]);
            let total = first + pts[1].distance(pts[2]);
            let along = total * p;
            let mut path = vec![pts[0]];
            if along <= first {
                path.push(pts[0].lerp(pts[1], along / first));
            } else {
                path.push(pts[1]);
                path.push(pts[1].lerp(pts[2], (along - first) / (total - first)));
            }
            painter.add(Shape::line(path, Stroke::new(1.75, theme::OK)));
        }
    }
}

/// A row's text colours: label, then caption.
fn row_colors(status: Status) -> (Color32, Color32) {
    match status {
        Status::Pending => (theme::TEXT, theme::DIM),
        Status::Done => (theme::DIM, theme::FAINT),
        Status::Failed => (theme::TEXT, theme::ERR),
    }
}

/// The only-text fallback: one line per row ("glyph label · status") that fits, as a block
/// centred in `rect`. A row whose fix is the install command names it instead of its caption.
fn text_only(cx: &mut Cx, rect: Rect, items: &[Item; 4], progress: &[f32; 4]) {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fit = ((rect.height() / TEXT_ROW_H).floor() as usize).min(items.len());
    let text_w = (rect.width() - 16.0 - 16.0).max(1.0);
    let lines: Vec<Arc<Galley>> = items
        .iter()
        .take(fit)
        .map(|item| {
            let (ink, sub) = row_colors(item.status);
            let mut job = LayoutJob::default();
            job.append(
                item.label,
                0.0,
                egui::TextFormat::simple(theme::small(), ink),
            );
            if item.fix == Fix::CopyInstall {
                job.append(
                    " \u{b7} run ",
                    0.0,
                    egui::TextFormat::simple(theme::small(), sub),
                );
                job.append(
                    INSTALL_CMD,
                    0.0,
                    egui::TextFormat {
                        font_id: FontId::monospace(theme::FONT_SMALL - 1.0),
                        color: theme::TEXT,
                        background: theme::SURFACE_3,
                        valign: egui::Align::Center,
                        ..egui::TextFormat::default()
                    },
                );
            } else {
                job.append(
                    &format!(" \u{b7} {}", item.caption),
                    0.0,
                    egui::TextFormat::simple(theme::small(), sub),
                );
            }
            job.wrap = TextWrapping::truncate_at_width(text_w);
            cx.painter.layout_job(job)
        })
        .collect();
    let block_w = lines.iter().map(|g| g.size().x).fold(0.0, f32::max) + 16.0;
    let x = (rect.center().x - block_w / 2.0).max(rect.min.x + 8.0);
    #[allow(clippy::cast_precision_loss)]
    let mut y = rect.center().y - fit as f32 * TEXT_ROW_H / 2.0;
    for ((item, p), g) in items.iter().zip(progress).zip(lines) {
        let row = Rect::from_min_size(pos2(x, y), vec2(block_w, TEXT_ROW_H));
        row_glyph(
            &cx.painter,
            pos2(x + 5.0, row.center().y),
            5.0,
            item.status,
            *p,
        );
        let ink = row_colors(item.status).0;
        cx.painter
            .galley(pos2(x + 16.0, row.center().y - g.size().y / 2.0), g, ink);
        cx.label(row, item.label, &row_name(item));
        y += TEXT_ROW_H;
    }
}

/// How much of the card is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    /// Mark, headline, subtitle, checklist, buttons and tip.
    Full,
    /// Headline, subtitle, checklist and buttons.
    NoMark,
    /// Headline, checklist and buttons, tighter.
    Bare,
}

/// One row, laid out.
struct RowLayout {
    label: Arc<Galley>,
    caption: Arc<Galley>,
    /// Width of the row's fix (0: none).
    fix_w: f32,
    /// The fix sits right of the text (else on a line below it).
    fix_inline: bool,
    h: f32,
}

/// Width of a row's fix.
fn fix_width(painter: &Painter, fix: Fix) -> f32 {
    match fix {
        Fix::None => 0.0,
        Fix::OpenDiagnostics => link_width(painter, "Open Diagnostics"),
        Fix::SetUpUsage => link_width(painter, "Set up"),
        Fix::CopyInstall => command_chip_width(painter) + 4.0 + COPY_SIDE,
    }
}

/// Width of a link's text.
fn link_width(painter: &Painter, text: &str) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), theme::small(), theme::INFO)
        .size()
        .x
}

/// Width of the mono chip showing the install command.
fn command_chip_width(painter: &Painter) -> f32 {
    painter
        .layout_no_wrap(INSTALL_CMD.to_owned(), theme::mono(), theme::TEXT)
        .size()
        .x
        + 12.0
}

/// Lays out a row for a checklist `width` wide.
fn layout_row(painter: &Painter, item: &Item, width: f32) -> RowLayout {
    let text_w = width - 2.0 * ROW_PAD_X - GLYPH_COL;
    let fix_w = fix_width(painter, item.fix);
    let fix_inline = fix_w > 0.0 && text_w - fix_w - 12.0 >= MIN_ROW_TEXT;
    let text_w = if fix_inline {
        text_w - fix_w - 12.0
    } else {
        text_w
    };
    let (ink, sub) = row_colors(item.status);
    let label = wrapped(painter, item.label, theme::label(), ink, text_w, 2);
    let caption = wrapped(painter, &item.caption, theme::small(), sub, text_w, 2);
    let mut h = 2.0 * ROW_PAD_Y + label.size().y + 2.0 + caption.size().y;
    if fix_w > 0.0 && !fix_inline {
        h += 6.0 + theme::CHIP_H.max(COPY_SIDE);
    }
    RowLayout {
        label,
        caption,
        fix_w,
        fix_inline,
        h,
    }
}

/// Paints the card centred in `rect` over skeleton panels; false (painting nothing) when even
/// its barest form does not fit.
fn card(cx: &mut Cx, rect: Rect, items: &[Item; 4], progress: &[f32; 4]) -> bool {
    let card_w = CARD_W.min(rect.width() - SIDE_MARGIN);
    let painter = cx.painter.clone();
    let list_w = |pad: f32| card_w - 2.0 * pad;
    let rows_for = |pad: f32| -> Vec<RowLayout> {
        items
            .iter()
            .map(|it| layout_row(&painter, it, list_w(pad)))
            .collect()
    };
    let play_text = if cx.mem.demo_copied {
        PLAY_COPIED
    } else {
        PLAY
    };
    let play_label = format!(
        "{}  {play_text}",
        if cx.mem.demo_copied {
            icon::CHECK
        } else {
            icon::PLAY
        }
    );
    let play_g = painter.layout_no_wrap(play_label, theme::label(), theme::BG);
    let later_g = painter.layout_no_wrap(LATER.to_owned(), theme::body(), theme::DIM);

    let mut chosen = None;
    for level in [Level::Full, Level::NoMark, Level::Bare] {
        let pad = if level == Level::Bare {
            CARD_PAD_TIGHT
        } else {
            CARD_PAD
        };
        let inner = list_w(pad);
        let title = line(&painter, TITLE, theme::display(), theme::TEXT, inner);
        let subtitle = (level != Level::Bare)
            .then(|| wrapped(&painter, SUBTITLE, theme::body(), theme::DIM, inner, 2));
        let tip = (level == Level::Full)
            .then(|| line(&painter, TIP, theme::caption(), theme::FAINT, inner));
        let rows = rows_for(pad);
        let stacked = play_g.size().x + 28.0 + 16.0 + later_g.size().x > inner;
        let buttons_h = if stacked {
            BUTTON_H + 8.0 + later_g.size().y
        } else {
            BUTTON_H
        };
        let gap = if level == Level::Bare { 12.0 } else { 18.0 };
        let h = 2.0 * pad
            + if level == Level::Full {
                MARK + 14.0
            } else {
                0.0
            }
            + title.size().y
            + subtitle.as_ref().map_or(0.0, |g| 4.0 + g.size().y)
            + gap
            + rows.iter().map(|r| r.h).sum::<f32>()
            + gap
            + buttons_h
            + tip.as_ref().map_or(0.0, |g| 12.0 + g.size().y);
        if h <= rect.height() - 16.0 {
            chosen = Some((level, pad, h, title, subtitle, tip, rows, stacked, gap));
            break;
        }
    }
    let Some((level, pad, h, title, subtitle, tip, rows, stacked, gap)) = chosen else {
        return false;
    };

    skeleton(&painter, rect, cx.opacity);
    let card = Rect::from_center_size(rect.center(), vec2(card_w, h));
    painter.add(theme::ELEV_OVERLAY.as_shape(card, CornerRadius::same(theme::ROUNDING)));
    theme::card(&painter, card, cx.opacity.max(0.9));

    let x = card.min.x + pad;
    let inner = card_w - 2.0 * pad;
    let mut y = card.min.y + pad;
    if level == Level::Full {
        let tile = Rect::from_min_size(pos2(x, y), Vec2::splat(MARK));
        painter.rect_filled(tile, CornerRadius::same(theme::ROUNDING), theme::SURFACE_3);
        painter.text(
            tile.center(),
            Align2::CENTER_CENTER,
            icon::CUBE_TRANSPARENT,
            FontId::proportional(22.0),
            theme::ACCENT,
        );
        y += MARK + 14.0;
    }
    let title_h = title.size().y;
    let title_rect = Rect::from_min_size(pos2(x, y), title.size());
    painter.galley(title_rect.min, title, theme::TEXT);
    cx.label(title_rect, "title", TITLE);
    y += title_h;
    if let Some(g) = subtitle {
        y += 4.0;
        let gh = g.size().y;
        painter.galley(pos2(x, y), g, theme::DIM);
        y += gh;
    }
    y += gap;

    // The checklist: one SURFACE_2 block, hairlines between rows.
    let list_h = rows.iter().map(|r| r.h).sum::<f32>();
    let list = Rect::from_min_size(pos2(x, y), vec2(inner, list_h));
    painter.rect_filled(
        list,
        CornerRadius::same(theme::CONTROL_ROUNDING + 2),
        theme::with_opacity(theme::SURFACE_2, cx.opacity.max(0.9)),
    );
    for (i, ((item, row), p)) in items.iter().zip(rows).zip(progress).enumerate() {
        let r = Rect::from_min_size(pos2(x, y), vec2(inner, row.h));
        if i > 0 {
            painter.line_segment(
                [
                    pos2(r.min.x + ROW_PAD_X, r.min.y),
                    pos2(r.max.x - ROW_PAD_X, r.min.y),
                ],
                Stroke::new(1.0, theme::BORDER),
            );
        }
        draw_row(cx, r, item, row, *p);
        y += r.height();
    }
    y += gap;

    // Buttons.
    let play = Rect::from_min_size(pos2(x, y), vec2(play_g.size().x + 28.0, BUTTON_H));
    let resp = cx.button(play, "play", egui::Role::Button, play_text);
    let fill = if resp.hovered() && cx.interactive {
        theme::lerp_color(theme::ACCENT, theme::TEXT, 0.15)
    } else {
        theme::ACCENT
    };
    painter.rect_filled(play, CornerRadius::same(theme::CONTROL_ROUNDING), fill);
    painter.galley(play.center() - play_g.size() / 2.0, play_g, theme::BG);
    if resp.on_hover_text(PLAY_TIP).clicked() {
        cx.actions.push(UiAction::CopyText(DEMO_CMD.to_owned()));
        cx.mem.demo_copied = true;
    }
    let later_pos = if stacked {
        pos2(x, play.max.y + 8.0)
    } else {
        pos2(play.max.x + 16.0, play.center().y - later_g.size().y / 2.0)
    };
    let later = Rect::from_min_size(later_pos, later_g.size());
    let resp = cx.button(later.expand(2.0), "later", egui::Role::Link, LATER);
    let hovered = resp.hovered() && cx.interactive;
    let ink = if hovered { theme::TEXT } else { theme::DIM };
    painter.galley(later.min, later_g, ink);
    if hovered {
        painter.line_segment(
            [pos2(later.min.x, later.max.y), later.max],
            Stroke::new(1.0, ink),
        );
    }
    if resp
        .on_hover_text("Hide this for now; it comes back until the first event arrives")
        .clicked()
    {
        cx.mem.dismissed = true;
    }
    y = if stacked { later.max.y } else { play.max.y };

    if let Some(g) = tip {
        painter.galley(pos2(x, y + 12.0), g, theme::FAINT);
    }
    true
}

/// One checklist row in `r`: glyph, label, caption and its fix.
fn draw_row(cx: &mut Cx, r: Rect, item: &Item, row: RowLayout, progress: f32) {
    let painter = cx.painter.clone();
    cx.label(r, item.label, &row_name(item));
    let text_x = r.min.x + ROW_PAD_X + GLYPH_COL;
    let top = r.min.y + ROW_PAD_Y;
    let label_h = row.label.size().y;
    let first_h = row
        .label
        .rows
        .first()
        .map_or(label_h, |r| r.rect().height());
    row_glyph(
        &painter,
        pos2(r.min.x + ROW_PAD_X + 8.0, top + first_h / 2.0),
        7.0,
        item.status,
        progress,
    );
    let (ink, sub) = row_colors(item.status);
    painter.galley(pos2(text_x, top), row.label, ink);
    let cap_y = top + label_h + 2.0;
    let cap_h = row.caption.size().y;
    painter.galley(pos2(text_x, cap_y), row.caption, sub);
    if row.fix_w <= 0.0 {
        return;
    }
    let fix_h = theme::CHIP_H.max(COPY_SIDE);
    let origin = if row.fix_inline {
        pos2(r.max.x - ROW_PAD_X - row.fix_w, r.center().y - fix_h / 2.0)
    } else {
        pos2(text_x, cap_y + cap_h + 6.0)
    };
    let fix = Rect::from_min_size(origin, vec2(row.fix_w, fix_h));
    draw_fix(cx, fix, item.fix);
}

/// A row's fix in `rect` (a link, or the install command with its copy button).
fn draw_fix(cx: &mut Cx, rect: Rect, fix: Fix) {
    let painter = cx.painter.clone();
    match fix {
        Fix::None => {}
        Fix::OpenDiagnostics | Fix::SetUpUsage => {
            let (text, section) = if fix == Fix::OpenDiagnostics {
                ("Open Diagnostics", SettingsSection::Diagnostics)
            } else {
                ("Set up", SettingsSection::Usage)
            };
            let g = painter.layout_no_wrap(text.to_owned(), theme::small(), theme::INFO);
            let at = pos2(rect.min.x, rect.center().y - g.size().y / 2.0);
            let hit = Rect::from_min_size(at, g.size()).expand(3.0);
            let resp = cx.button(hit, text, egui::Role::Link, text);
            let hovered = resp.hovered() && cx.interactive;
            let gs = g.size();
            painter.galley(at, g, theme::INFO);
            if hovered {
                let y = at.y + gs.y;
                painter.line_segment(
                    [pos2(at.x, y), pos2(at.x + gs.x, y)],
                    Stroke::new(1.0, theme::INFO),
                );
            }
            if resp.clicked() {
                cx.actions.push(UiAction::OpenSettingsAt(section));
            }
        }
        Fix::CopyInstall => {
            let chip_w = command_chip_width(&painter);
            let chip = Rect::from_min_size(
                pos2(rect.min.x, rect.center().y - theme::CHIP_H / 2.0),
                vec2(chip_w, theme::CHIP_H),
            );
            painter.rect_filled(
                chip,
                CornerRadius::same(theme::CHIP_ROUNDING),
                theme::SURFACE_3,
            );
            painter.text(
                chip.center(),
                Align2::CENTER_CENTER,
                INSTALL_CMD,
                theme::mono(),
                theme::TEXT,
            );
            let copy = Rect::from_min_size(
                pos2(chip.max.x + 4.0, rect.center().y - COPY_SIDE / 2.0),
                Vec2::splat(COPY_SIDE),
            );
            let name = format!("Copy {INSTALL_CMD}");
            let resp = cx.button(copy, "copy_install", egui::Role::Button, &name);
            if resp.hovered() && cx.interactive {
                painter.rect_filled(
                    copy,
                    CornerRadius::same(theme::CHIP_ROUNDING),
                    theme::SURFACE_3,
                );
            }
            let (glyph, ink, tip) = if cx.mem.install_copied {
                (icon::CHECK, theme::OK, "Copied")
            } else {
                (icon::COPY, theme::DIM, "Copy to the clipboard")
            };
            painter.text(
                copy.center(),
                Align2::CENTER_CENTER,
                glyph,
                FontId::proportional(14.0),
                ink,
            );
            if resp.on_hover_text(tip).clicked() {
                cx.actions.push(UiAction::CopyText(INSTALL_CMD.to_owned()));
                cx.mem.install_copied = true;
            }
        }
    }
}

/// Static skeleton outlines of three panels filling `rect` (no shimmer).
fn skeleton(painter: &Painter, rect: Rect, opacity: f32) {
    let fill = theme::with_opacity(theme::SURFACE_2, 0.45 * opacity.max(0.6));
    let bar = theme::with_opacity(theme::SURFACE_3, 0.45 * opacity.max(0.6));
    let gap = theme::GAP;
    let left_w = ((rect.width() - gap) * 0.4).floor();
    let right_x = rect.min.x + left_w + gap;
    let top_h = ((rect.height() - gap) * 0.58).floor();
    let panels = [
        Rect::from_min_size(rect.min, vec2(left_w, rect.height())),
        Rect::from_min_max(
            pos2(right_x, rect.min.y),
            pos2(rect.max.x, rect.min.y + top_h),
        ),
        Rect::from_min_max(pos2(right_x, rect.min.y + top_h + gap), rect.max),
    ];
    for p in panels {
        if p.width() < 24.0 || p.height() < 24.0 {
            continue;
        }
        painter.rect_filled(p, CornerRadius::same(theme::ROUNDING), fill);
        // A title bar and a few content lines.
        let mut y = p.min.y + 14.0;
        for (i, frac) in [0.28, 0.7, 0.55, 0.62].into_iter().enumerate() {
            if y + 8.0 > p.max.y - 10.0 {
                break;
            }
            let h = if i == 0 { 8.0 } else { 6.0 };
            let w = ((p.width() - 28.0) * frac).max(0.0);
            painter.rect_filled(
                Rect::from_min_size(pos2(p.min.x + 14.0, y), vec2(w, h)),
                CornerRadius::same(3),
                bar,
            );
            y += if i == 0 { 26.0 } else { 16.0 };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs() -> OnboardingInputs {
        OnboardingInputs {
            ipc_ok: true,
            events_seen: false,
            hooks_hint: (),
            mcp_seen: false,
            usage_seen: false,
            otel_enabled: false,
        }
    }

    #[test]
    fn detects_the_hook_in_settings() {
        let present = r#"{"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [
            {"type": "command", "command": "C:\\Users\\a b\\bin\\glassbox-hook.exe", "args": []}
        ]}]}}"#;
        assert_eq!(hooks_in_settings(present), HookCheck::Installed);
        let bom = format!("\u{feff}{present}");
        assert_eq!(hooks_in_settings(&bom), HookCheck::Installed);

        let absent = r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "notify"}]}]},
                         "env": {"command": "glassbox-hook"}}"#;
        assert_eq!(
            hooks_in_settings(absent),
            HookCheck::NotFound,
            "only hook commands count"
        );
        assert_eq!(hooks_in_settings("{}"), HookCheck::NotFound);
        assert_eq!(
            hooks_in_settings(r#"{"hooks": {"x": [{"note": "glassbox-hook"}]}}"#),
            HookCheck::NotFound,
            "a non-command mention"
        );

        assert_eq!(hooks_in_settings("{\"hooks\": "), HookCheck::Unknown);
        assert_eq!(hooks_in_settings("not json"), HookCheck::Unknown);
        assert_eq!(hooks_in_settings(""), HookCheck::Unknown);
    }

    #[test]
    fn missing_settings_file_is_unknown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        assert_eq!(hooks_in_file(Some(&path)), HookCheck::Unknown);
        assert_eq!(hooks_in_file(None), HookCheck::Unknown);
        let text = r#"{"hooks": {"Stop": [{"hooks": [{"command": "/x/glassbox-hook"}]}]}}"#;
        std::fs::write(&path, text).expect("write");
        assert_eq!(hooks_in_file(Some(&path)), HookCheck::Installed);
        // Reading never writes.
        assert_eq!(std::fs::read_to_string(&path).expect("read"), text);
    }

    #[test]
    fn checklist_follows_the_inputs() {
        let statuses = |items: &[Item; 4]| items.clone().map(|i| i.status);
        let fixes = |items: &[Item; 4]| items.clone().map(|i| i.fix);

        let first_run = checklist(&inputs(), Some(HookCheck::NotFound), None);
        assert_eq!(
            statuses(&first_run),
            [
                Status::Done,
                Status::Pending,
                Status::Pending,
                Status::Pending
            ]
        );
        assert_eq!(
            fixes(&first_run),
            [Fix::None, Fix::CopyInstall, Fix::None, Fix::SetUpUsage]
        );
        assert_eq!(first_run[0].label, LISTENING);

        let broken = OnboardingInputs {
            ipc_ok: false,
            ..inputs()
        };
        let items = checklist(&broken, None, None);
        assert_eq!(items[0].status, Status::Failed);
        assert_eq!(items[0].fix, Fix::OpenDiagnostics);
        assert_eq!(items[1].fix, Fix::None, "no install hint while checking");
        assert!(items[1].caption.starts_with("Checking"));

        let installed = checklist(&inputs(), Some(HookCheck::Installed), None);
        assert_eq!(installed[1].status, Status::Done);
        let unknown = checklist(&inputs(), Some(HookCheck::Unknown), None);
        assert_eq!(unknown[1].fix, Fix::CopyInstall);

        let connected = OnboardingInputs {
            events_seen: true,
            mcp_seen: true,
            usage_seen: true,
            ..inputs()
        };
        let items = checklist(
            &connected,
            Some(HookCheck::NotFound),
            Some(Duration::from_millis(2400)),
        );
        assert_eq!(statuses(&items), [Status::Done; 4]);
        assert_eq!(items[1].caption, "Connected \u{b7} first event 2s ago");
        assert_eq!(fixes(&items), [Fix::None; 4]);

        let receiver = OnboardingInputs {
            otel_enabled: true,
            ..inputs()
        };
        let items = checklist(&receiver, None, None);
        assert!(items[3].caption.starts_with("Receiver on"));
        assert_eq!(items[3].fix, Fix::SetUpUsage);

        assert_eq!(ago(Duration::from_millis(300)), "just now");
        assert_eq!(ago(Duration::from_secs(150)), "2m ago");
    }

    #[test]
    fn nothing_moves_when_nothing_changes() {
        let now = Instant::now();
        let mut mem = Memory::default();
        let s = [
            Status::Done,
            Status::Pending,
            Status::Pending,
            Status::Pending,
        ];
        // Rows already done on the first frame are drawn settled.
        let (p, moving) = mem.tick(s, now, false);
        assert!(!moving);
        assert!((p[0] - 1.0).abs() < f32::EPSILON && p[1] == 0.0);
        let (_, moving) = mem.tick(s, now + Duration::from_secs(5), false);
        assert!(!moving, "no clock wants when nothing changes");
        assert_eq!(mem.visibility(false, 1, now, motion::SLOW), Some(1.0));
        assert_eq!(mem.visibility(false, 2, now, motion::SLOW), Some(1.0));

        // A row that ticks strokes its check in, then settles.
        let t0 = now + Duration::from_secs(6);
        let ticked = [Status::Done, Status::Done, Status::Pending, Status::Pending];
        let (p, moving) = mem.tick(ticked, t0, false);
        assert!(moving && p[1] < 0.01);
        let (p, moving) = mem.tick(ticked, t0 + TICK / 2, false);
        assert!(moving && p[1] > 0.5 && p[1] < 1.0);
        let (p, moving) = mem.tick(ticked, t0 + TICK, false);
        assert!(!moving && (p[1] - 1.0).abs() < f32::EPSILON);
        let (_, moving) = mem.tick(ticked, t0 + TICK * 3, false);
        assert!(!moving);

        // With Reduce Motion the check appears at once.
        let mut mem = Memory::default();
        mem.tick(s, now, true);
        let (p, moving) = mem.tick(ticked, now, true);
        assert!(!moving && (p[1] - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn card_fades_out_once_an_event_arrives() {
        let now = Instant::now();
        let fade = motion::SLOW;
        let mut mem = Memory::default();
        assert_eq!(mem.visibility(false, 10, now, fade), Some(1.0));
        // Drawn last pass: fades out over SLOW, then stays gone.
        assert_eq!(mem.visibility(true, 11, now, fade), Some(1.0));
        let mid = mem
            .visibility(true, 12, now + fade / 2, fade)
            .expect("fading");
        assert!(mid > 0.0 && mid < 1.0);
        assert_eq!(mem.visibility(true, 13, now + fade, fade), None);
        assert_eq!(mem.visibility(true, 14, now + fade * 4, fade), None);

        // Not on screen when the event arrived (e.g. after a clear): no fade at all.
        let mut mem = Memory::default();
        assert_eq!(mem.visibility(true, 3, now, fade), None);

        // Dismissed: gone for the rest of the run.
        let mut mem = Memory {
            dismissed: true,
            ..Memory::default()
        };
        assert_eq!(mem.visibility(false, 1, now, fade), None);
    }
}
