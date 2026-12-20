//! Header bar: brand, the "Now" state pill, problems, session picker, stats and window controls.
//!
//! Responsive: everything is placed by measured width with explicit priorities, so nothing ever
//! overlaps. The state pill is measured first and never dropped (below 360pt it is compact: its
//! glyph, short headline and timer, and the wordmark makes way); then come the problems chip,
//! the replay controls, the cost meter, the session picker (a two-letter monogram at 520pt and
//! below), the stats (from 1100pt) and last the wordmark (see [`plan_header`]). Below 600pt the
//! toolbar folds into a single menu.
//!
//! The cost meter shows what Claude Code reports through OpenTelemetry: the estimated cost, a
//! sparkline of the last 20 minutes' spend per minute and the hourly burn rate, with a breakdown
//! (per turn, tokens, models) on click. Without telemetry it is a faint `$ –` chip that opens the
//! setup in the settings.
//!
//! Drawing never mutates app state directly (the model being drawn may be borrowed); it pushes
//! [`UiAction`]s that the app applies after the frame's panels are drawn.

use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, CornerRadius, Rect, Sense, Stroke, pos2, vec2};
use glassbox_core::event::SessionKey;
use glassbox_core::layout::PanelId;
use glassbox_core::loopwatch::{Problem, ProblemIndex};
use glassbox_core::model::{MAX_USAGE_POINTS, Model, Turn, UsagePoint, UsageTotals};
use glassbox_core::normalize::truncate_chars;

pub use crate::actions::UiAction;
use crate::app::human_count;
use crate::glance::{self, Glance};
use crate::hotkeys::{HotkeyAction, Hotkeys};
use crate::motion::{self, Class, FrameCtx};
use crate::settings::QualitySetting;
use crate::settings_ui::{Os, SettingsSection, zen_key};
use crate::theme::{self, icon};

/// Read-only inputs for the header.
pub struct HeaderInfo<'a> {
    /// IPC failed to bind.
    pub ipc_error: bool,
    /// When the last event arrived.
    pub last_event_at: Option<Instant>,
    /// HUD mode on.
    pub hud: bool,
    /// Pinned on top.
    pub pinned: bool,
    /// Current quality.
    pub quality: QualitySetting,
    /// Timeline is replaying.
    pub replaying: bool,
    /// Preview button enabled.
    pub preview_available: bool,
    /// Port of the running preview server, if it started.
    pub preview_port: Option<u16>,
    /// Wall clock, ms.
    pub now_ms: u64,
    /// Panel opacity.
    pub opacity: f32,
    /// The window is fullscreen.
    pub fullscreen: bool,
    /// Do-not-disturb is on.
    pub dnd: bool,
    /// What Claude is doing now (the state pill).
    pub glance: &'a Glance,
    /// Problems of the shown sessions (the problems chip).
    pub problems: &'a ProblemIndex,
    /// The usage receiver is listening (the `$ –` chip then waits for reports).
    pub usage_listening: bool,
    /// The chats the session picker offers, most recently active first.
    pub chats: &'a [PickChat],
    /// The main window shows the overview (every chat at once): the picker says so.
    pub overview: bool,
    /// Zen mode: no 3D scene.
    pub zen: bool,
    /// The shortcuts (their keys, for tooltips) and whether the session is Wayland, where the
    /// window cannot be kept on top.
    pub hotkeys: &'a Hotkeys,
}

/// A chat the session picker offers (one of [`crate::chats::Chats::list`]).
#[derive(Clone, Debug, PartialEq)]
pub struct PickChat {
    pub key: SessionKey,
    /// Its title.
    pub title: String,
    /// Its project folder's name, when known.
    pub project: Option<String>,
}

impl From<&crate::chats::ChatRow> for PickChat {
    fn from(r: &crate::chats::ChatRow) -> PickChat {
        PickChat {
            key: r.key.clone(),
            title: r.title.clone(),
            project: r.project.clone(),
        }
    }
}

/// Width below which the toolbar folds into a menu.
const FOLD_W: f32 = 600.0;
/// Width at and below which the session picker shrinks to a monogram.
const MONOGRAM_W: f32 = 520.0;
/// Width from which the stats are shown.
const STATS_W: f32 = 1100.0;
/// Width of the monogram session picker.
pub(crate) const MONOGRAM_PICKER_W: f32 = 52.0;
/// Inner width below which the header has no session picker at all.
const MIN_MONOGRAM_W: f32 = 300.0;
/// Problems listed in the chip's popup.
const MAX_LISTED_PROBLEMS: usize = 20;
/// The problems chip pulses once for this long when the count goes up.
const CHIP_PULSE: Duration = Duration::from_millis(600);
/// Gap between header items.
const ITEM_GAP: f32 = 10.0;
/// Most chats the session picker lists.
const MAX_PICKER_CHATS: usize = 50;
/// The session picker with no chat to show.
pub const NO_CHAT: &str = "No chat shown";

/// Draws the header. `filter` is the session picker's selection.
pub fn header_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    view: &Model,
    info: &HeaderInfo,
    filter: &mut Option<SessionKey>,
    fx: &mut FrameCtx,
) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        CornerRadius::ZERO,
        theme::with_opacity(theme::BG, info.opacity),
    );
    painter.line_segment(
        [
            rect.left_bottom() - vec2(0.0, 0.5),
            rect.right_bottom() - vec2(0.0, 0.5),
        ],
        Stroke::new(
            1.0,
            theme::with_opacity(theme::BORDER, info.opacity.max(0.6)),
        ),
    );
    let inner = rect.shrink2(vec2(theme::GAP + 2.0, 0.0));
    if inner.width() < 40.0 || inner.height() < 16.0 {
        return;
    }
    let cy = rect.center().y;
    let w = inner.width();

    // ---- Right: toolbar (or its menu) -----------------------------------------------------
    let fold = w < FOLD_W;
    let tool_w = if fold {
        BTN_W
    } else {
        toolbar_width(&painter, info)
    };
    let tool_rect = Rect::from_min_max(
        pos2(inner.max.x - tool_w, cy - theme::CONTROL_H / 2.0),
        pos2(inner.max.x, cy + theme::CONTROL_H / 2.0),
    );
    let mut tool_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(tool_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    tool_ui.spacing_mut().item_spacing.x = 2.0;
    if fold {
        let r = theme::icon_button(&mut tool_ui, icon::DOTS_THREE, false, true, "Menu");
        egui::Popup::menu(&r).show(|ui| {
            ui.set_min_width(220.0);
            menu_items(ui, info, fx.actions, true);
        });
    } else {
        toolbar(&mut tool_ui, info, fx.actions);
    }
    let right_limit = tool_rect.min.x - 12.0;

    // ---- Measure, in priority order -------------------------------------------------------
    let mut x = inner.min.x;
    let logo = Rect::from_center_size(pos2(x + 12.0, cy), vec2(24.0, 24.0));
    let show_logo = logo.max.x < right_limit;
    if show_logo {
        x = logo.max.x + ITEM_GAP;
    }
    let moon_w = if info.dnd { 22.0 } else { 0.0 };
    let avail = (right_limit - x - moon_w).max(0.0);
    let g = info.glance;

    let unresolved: Vec<&Problem> = info.problems.unresolved().collect();
    // Counted every frame, so a problem after the chip was hidden (count 0) still pulses.
    let chip_pulse = problems_pulse(ui, unresolved.len(), fx.time_s);
    let chip_text = format!("\u{d7} {}", unresolved.len());
    let chip_w = if unresolved.is_empty() {
        0.0
    } else {
        painter
            .layout_no_wrap(chip_text.clone(), theme::caption(), *theme::ERR)
            .size()
            .x
            + 14.0
    };

    let replay_w = if info.replaying {
        theme::pill_width(&painter, "Replaying history", true)
            + 6.0
            + theme::pill_width(&painter, "Back to live", false)
    } else {
        0.0
    };

    // A replay's clock stands at its cursor, so the meter reads as it did then.
    let cost_now = if info.replaying {
        view.ts_span().map_or(info.now_ms, |(_, last)| last)
    } else {
        info.now_ms
    };
    let cost = cost_summary(ui, view, filter.as_ref(), cost_now);
    let cost_ws = cost_widths(&painter, &cost);

    let stats = if w >= STATS_W {
        header_stats(view, filter.as_ref(), info.now_ms)
    } else {
        Vec::new()
    };
    let stat_ws: Vec<f32> = stats
        .iter()
        .map(|(t, _, _)| {
            painter
                .layout_no_wrap(t.clone(), theme::small(), *theme::DIM)
                .size()
                .x
                + 14.0
        })
        .collect();
    let stats_w: f32 = stat_ws.iter().sum();
    let wordmark = painter.layout_no_wrap("GlassBox".to_owned(), theme::heading(), *theme::TEXT);
    let plan = plan_header(
        &HeaderMeasure {
            width: rect.width(),
            inner: w,
            avail,
            pill_full: glance::pill_width(&painter, g, false),
            pill_compact: glance::pill_width(&painter, g, true),
            chip: chip_w,
            replay: replay_w,
            cost: cost_ws,
            stats: if stats.is_empty() { 0.0 } else { stats_w },
            wordmark: if show_logo { wordmark.size().x } else { 0.0 },
        },
        |width, compact| glance::fitted_width(&painter, g, width, compact),
    );
    let HeaderPlan {
        compact,
        pill_w,
        show_chip,
        show_replay,
        cost: cost_slot,
        picker_w,
        show_stats,
        show_wordmark,
    } = plan;

    // ---- Place, left to right -------------------------------------------------------------
    if show_logo {
        paint_logo(&painter, logo, info);
    }
    if show_wordmark {
        let ww = wordmark.size().x;
        painter.galley(
            pos2(x, cy - wordmark.size().y / 2.0),
            wordmark,
            *theme::TEXT,
        );
        x += ww + 16.0;
    }
    if info.dnd {
        let r = Rect::from_center_size(pos2(x + 8.0, cy), vec2(16.0, 20.0));
        painter.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            icon::MOON,
            theme::icon_font(),
            *theme::DIM,
        );
        ui.interact(r, ui.scope_id().with("hdr_dnd"), Sense::hover())
            .on_hover_text("Do not disturb: alerts are off");
        x += moon_w;
    }
    let pill_rect = Rect::from_min_size(
        pos2(x, cy - theme::PILL_H / 2.0),
        vec2(pill_w, theme::PILL_H),
    );
    if pill_w >= 2.0 * 7.0 {
        let resp = glance::paint_pill(ui, pill_rect, g, fx, compact);
        if resp.clicked() {
            fx.actions.push(UiAction::PillClicked);
        }
        glance::jump_menu(&resp, g, fx);
    }
    // The gaps below match the widths reserved above.
    x = pill_rect.max.x;
    if show_chip {
        x += 8.0;
        problems_chip(
            ui,
            pos2(x, cy),
            &chip_text,
            &unresolved,
            chip_pulse,
            info.now_ms,
            fx,
        );
        x += chip_w;
    }
    if let Some((tier, cw)) = cost_slot {
        x += ITEM_GAP;
        let meter = Rect::from_min_size(
            pos2(x, cy - theme::CONTROL_H / 2.0),
            vec2(cw, theme::CONTROL_H),
        );
        let cv = CostView {
            view,
            filter: filter.as_ref(),
            now_ms: cost_now,
            live: !info.replaying,
            listening: info.usage_listening,
        };
        cost_meter(ui, meter, tier, &cost, &cv, fx);
        x += cw;
    }
    if show_replay {
        x = replay_controls(ui, &painter, x + ITEM_GAP, cy, fx.actions);
    }
    if let Some(pw) = picker_w {
        session_picker(
            ui,
            info.chats,
            filter,
            pos2(x + ITEM_GAP, cy),
            pw,
            info.overview,
        );
    }
    if show_stats {
        let clip = painter.with_clip_rect(Rect::from_min_max(
            pos2(right_limit - stats_w, rect.min.y),
            pos2(right_limit, rect.max.y),
        ));
        let mut sx = right_limit - stats_w;
        for ((text, c, tip), sw) in stats.iter().zip(stat_ws) {
            let r = Rect::from_min_size(pos2(sx, cy - 11.0), vec2(sw, 22.0));
            let resp = ui.interact(
                r,
                ui.scope_id().with(("hdr_stat", tip.as_str())),
                egui::Sense::hover(),
            );
            resp.on_hover_text(tip.as_str());
            clip.text(
                pos2(sx + 7.0, cy),
                egui::Align2::LEFT_CENTER,
                text,
                theme::small(),
                *c,
            );
            sx += sw;
        }
    }
}

/// Widths the header's layout is decided from, all measured beforehand (0: the item is absent).
#[derive(Clone, Copy, Debug)]
struct HeaderMeasure {
    /// Width of the whole header.
    width: f32,
    /// Width inside the header's side padding.
    inner: f32,
    /// Room between the logo (or the left edge) and the toolbar.
    avail: f32,
    /// The state pill's full width.
    pill_full: f32,
    /// The state pill's compact width.
    pill_compact: f32,
    /// The problems chip.
    chip: f32,
    /// The replay controls.
    replay: f32,
    /// The cost meter at each tier.
    cost: CostWidths,
    /// The stats.
    stats: f32,
    /// The wordmark (0 while the logo is hidden).
    wordmark: f32,
}

/// What the header shows, and how wide.
#[derive(Clone, Copy, Debug, PartialEq)]
struct HeaderPlan {
    /// The pill is compact (glyph, short headline and timer).
    compact: bool,
    pill_w: f32,
    show_chip: bool,
    show_replay: bool,
    /// The cost meter's tier and width.
    cost: Option<(CostTier, f32)>,
    picker_w: Option<f32>,
    show_stats: bool,
    show_wordmark: bool,
}

/// Lays the header out by priority: the state pill (never dropped), the problems chip, the
/// replay controls, the cost meter, the session picker, the stats, then the wordmark. At
/// [`MONOGRAM_W`] and below the picker's monogram comes before a meter that shows only its value
/// (or the `$ –` chip). `fitted`
/// gives the width a pill of the given width (and compactness) really takes.
fn plan_header(m: &HeaderMeasure, fitted: impl Fn(f32, bool) -> f32) -> HeaderPlan {
    let avail = m.avail.max(0.0);
    let compact = m.width < glance::COMPACT_BELOW_W || avail < glance::MIN_PILL_W;
    let pill_want = if compact {
        m.pill_compact.min(avail)
    } else {
        m.pill_full
            .clamp(glance::MIN_PILL_W, glance::MAX_PILL_W)
            .min(avail)
    };
    // At first the pill leaves room for the items after it; it takes back what they leave.
    let mut pill_w = if compact {
        pill_want
    } else {
        pill_want.min((avail * 0.6).max(glance::MIN_PILL_W))
    };
    let mut left = avail - pill_w;

    let show_chip = m.chip > 0.0 && m.chip + 8.0 <= left;
    if show_chip {
        left -= m.chip + 8.0;
    }
    let show_replay = m.replay > 0.0 && m.replay + ITEM_GAP <= left;
    if show_replay {
        left -= m.replay + ITEM_GAP;
    }
    let w = m.inner;
    let mut cost = cost_tier(&m.cost, m.width, compact, left - ITEM_GAP);
    // In a narrow header the picker's monogram (the only way to switch sessions) outranks a
    // meter reduced to its value or the `$ –` chip: the meter takes what the monogram leaves.
    let monogram = MONOGRAM_PICKER_W + ITEM_GAP;
    if (MIN_MONOGRAM_W..=MONOGRAM_W).contains(&w)
        && monogram <= left
        && matches!(cost, Some((CostTier::Value | CostTier::Off, _)))
    {
        cost = cost_tier(&m.cost, m.width, compact, left - monogram - ITEM_GAP);
    }
    if let Some((_, cw)) = cost {
        left -= cw + ITEM_GAP;
    }

    let full_picker = (w * 0.22).clamp(120.0, 230.0);
    let picker_w = if w > MONOGRAM_W && full_picker + ITEM_GAP <= left {
        Some(full_picker)
    } else if w > MONOGRAM_W && left - ITEM_GAP >= 120.0 {
        Some(left - ITEM_GAP)
    } else if monogram <= left && w >= MIN_MONOGRAM_W {
        Some(MONOGRAM_PICKER_W)
    } else {
        None
    };
    if let Some(pw) = picker_w {
        left -= pw + ITEM_GAP;
    }

    let show_stats = m.stats > 0.0 && m.stats + 16.0 <= left;
    if show_stats {
        left -= m.stats + 16.0;
    }
    let grow = (pill_want - pill_w).clamp(0.0, left.max(0.0));
    pill_w += grow;
    left -= grow;
    // A pill too narrow for its full headline shows the short one: no empty capsule after it.
    let fit = fitted(pill_w, compact).max(if compact {
        0.0
    } else {
        glance::MIN_PILL_W.min(pill_w)
    });
    left += pill_w - fit.min(pill_w);
    pill_w = fit.min(pill_w);
    // The wordmark ranks last: a compact pill gets the room first.
    let show_wordmark = m.wordmark > 0.0 && !compact && m.wordmark + 16.0 <= left;
    HeaderPlan {
        compact,
        pill_w,
        show_chip,
        show_replay,
        cost,
        picker_w,
        show_stats,
        show_wordmark,
    }
}

// ---- Cost meter ------------------------------------------------------------------------------

/// Minutes of spend in the cost sparkline.
const SPARK_MINUTES: usize = 20;
/// Minutes the hourly burn rate is averaged over.
const RATE_MINUTES: usize = 10;
/// One minute, ms.
const MINUTE_MS: u64 = 60_000;
/// The sparkline's last point gets a live dot while the newest report is younger than this.
const FRESH_MS: u64 = 60_000;
/// Header width from which the meter shows the hourly burn rate.
const RATE_W: f32 = 900.0;
/// Header width below which the meter shows only the cost.
const COST_ONLY_BELOW_W: f32 = 520.0;
/// The sparkline's size.
const SPARK_SIZE: egui::Vec2 = vec2(44.0, 12.0);
/// Padding inside the meter's hover area, and the gap between its parts.
const METER_PAD: f32 = 6.0;
const METER_GAP: f32 = 6.0;
/// The sparkline's line and fill: [`theme::TEXT`] at these opacities.
const SPARK_LINE_ALPHA: f32 = 0.55;
const SPARK_FILL_ALPHA: f32 = 0.18;
/// The meter without telemetry.
const COST_OFF: &str = "$ \u{2013}";
/// Its tooltip and accessible name: the receiver is off,
const COST_OFF_TIP: &str = "Cost tracking is off \u{b7} click to set up";
/// it listens but nothing arrived yet,
const COST_WAITING_TIP: &str = "Waiting for usage from Claude Code \u{b7} click for setup";
/// or other sessions reported usage but the selected one did not.
const COST_NONE_HERE_TIP: &str = "No usage reported for this session \u{b7} click for setup";
/// Gap between the meter's coins icon and its value.
const COIN_GAP: f32 = 3.0;
/// Turns listed in the breakdown.
const BREAKDOWN_TURNS: usize = 8;
/// Width of the breakdown popup.
const BREAKDOWN_W: f32 = 300.0;
/// The breakdown's footer.
const BREAKDOWN_NOTE: &str =
    "Reported by Claude Code via OpenTelemetry \u{b7} batches can arrive ~60s late";

/// How much of the cost meter fits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CostTier {
    /// The cost, the sparkline and the hourly burn rate.
    Full,
    /// The cost and the sparkline.
    Spark,
    /// The cost alone.
    Value,
    /// No telemetry: the `$ –` chip.
    Off,
}

/// Widths of the cost meter at each tier (0: the tier is not available).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct CostWidths {
    full: f32,
    spark: f32,
    value: f32,
    off: f32,
}

/// The largest tier of the meter that the header's width allows and that fits in `room`. The
/// `$ –` chip is left out of a compact header.
fn cost_tier(c: &CostWidths, width: f32, compact: bool, room: f32) -> Option<(CostTier, f32)> {
    [
        (CostTier::Full, c.full, width >= RATE_W),
        (CostTier::Spark, c.spark, width >= COST_ONLY_BELOW_W),
        (CostTier::Value, c.value, true),
        (CostTier::Off, c.off, !compact),
    ]
    .into_iter()
    .find(|&(_, w, allowed)| allowed && w > 0.0 && w <= room)
    .map(|(tier, w, _)| (tier, w))
}

/// Usage of the shown sessions, as the meter draws it.
#[derive(Clone, Debug, Default, PartialEq)]
struct CostSummary {
    /// Totals: everything reported for all sessions not retired ([`Model::usage_shown`]), else
    /// the session's retained reports.
    totals: UsageTotals,
    /// Spend per minute (USD), oldest first; the last is the current minute.
    per_minute: Vec<f64>,
    /// When the newest report was made.
    last_ts: Option<u64>,
    /// A session's totals count only the retained reports, and some may have been dropped.
    capped: bool,
    /// Requests in `totals` of chats on another backend (all sessions): no turn of the breakdown
    /// lists them.
    unpriced_requests: u64,
}

impl CostSummary {
    /// Summarises the usage of `filter` (all sessions not retired when `None`) as of `now_ms`.
    fn build(view: &Model, filter: Option<&SessionKey>, now_ms: u64) -> CostSummary {
        // A chat on another backend than Anthropic's: its Anthropic-priced cost is not its cost.
        if filter.is_some_and(|f| !view.anthropic_priced(f)) {
            return CostSummary::default();
        }
        let series = view.usage_series();
        let mut totals = match filter {
            None => view.usage_shown().into_owned(),
            Some(f) => view.usage_between(0, u64::MAX, Some(f)),
        };
        // All chats: the cost of those on another backend is left out (their tokens count),
        // all of it, reports dropped from the series included.
        let priced = |p: &&UsagePoint| filter.is_some() || view.anthropic_priced(&p.session);
        let mut unpriced_requests = 0u64;
        if filter.is_none() {
            let (requests, cost) = view.unpriced_usage_shown();
            totals.cost_usd = (totals.cost_usd - cost).max(0.0);
            unpriced_requests = requests;
        }
        let counted = series
            .iter()
            .filter(|p| view.counts_session(filter, &p.session));
        let last_ts = counted.clone().next_back().map(|p| p.ts_ms);
        CostSummary {
            totals,
            per_minute: minute_buckets(counted.filter(priced), None, now_ms, SPARK_MINUTES),
            last_ts,
            capped: filter.is_some() && series.len() >= MAX_USAGE_POINTS,
            unpriced_requests,
        }
    }

    /// Telemetry reported something for the shown sessions.
    fn has_data(&self) -> bool {
        self.totals.requests > 0
    }

    /// Spend per hour over the last [`RATE_MINUTES`].
    fn per_hour(&self) -> f64 {
        hourly_rate(&self.per_minute, RATE_MINUTES)
    }

    /// The newest report's age at `now_ms` while it is fresh enough for the live dot.
    fn fresh_age(&self, now_ms: u64) -> Option<u64> {
        self.last_ts
            .map(|ts| now_ms.saturating_sub(ts))
            .filter(|age| *age < FRESH_MS)
    }

    /// When the live meter must be drawn again at `now_ms` with nothing else happening, only
    /// while the newest report is fresh: at the next minute if the sparkline shows spend (its
    /// buckets move on), and a last frame when the dot goes out. `None` after that: a quiet
    /// meter holds still until the next event or input brings a frame, which rolls its minutes
    /// up to the current one (a frame a minute for 20 minutes is what an idle window must not
    /// cost).
    fn next_wake(&self, now_ms: u64) -> Option<Duration> {
        let dot = FRESH_MS - self.fresh_age(now_ms)?;
        let minute = self
            .per_minute
            .iter()
            .any(|v| *v > 0.0)
            .then(|| MINUTE_MS - now_ms % MINUTE_MS);
        Some(Duration::from_millis(minute.map_or(dot, |m| m.min(dot))))
    }
}

/// Spend per minute over the `minutes` minutes up to `now_ms`, oldest first: the last bucket is
/// the current minute and minutes without reports are zero. Reports stamped after `now_ms`
/// (another clock) count in the current minute.
fn minute_buckets<'a>(
    points: impl IntoIterator<Item = &'a UsagePoint>,
    filter: Option<&SessionKey>,
    now_ms: u64,
    minutes: usize,
) -> Vec<f64> {
    let mut out = vec![0.0; minutes];
    let now_min = now_ms / MINUTE_MS;
    for p in points {
        if filter.is_some_and(|f| *f != p.session) {
            continue;
        }
        let age = now_min.saturating_sub(p.ts_ms / MINUTE_MS);
        let slot = usize::try_from(age)
            .ok()
            .and_then(|a| minutes.checked_sub(a)?.checked_sub(1))
            .and_then(|i| out.get_mut(i));
        if let Some(slot) = slot {
            *slot += p.cost_usd;
        }
    }
    out
}

/// Average spend per hour over the last `minutes` buckets of [`minute_buckets`].
fn hourly_rate(per_minute: &[f64], minutes: usize) -> f64 {
    let n = minutes.min(per_minute.len());
    if n == 0 {
        return 0.0;
    }
    let sum: f64 = per_minute[per_minute.len() - n..].iter().sum();
    #[allow(clippy::cast_precision_loss)]
    let n = n as f64;
    sum * 60.0 / n
}

/// The meter's summary, rebuilt only when the model (or the sessions it retired) or the session
/// filter changed, or a minute passed.
#[derive(Clone, Debug, Default)]
struct CostCache {
    /// (last sequence number, usage reports, retired sessions' revision, filter, minute) the
    /// summary was built for.
    key: Option<(u64, usize, u64, Option<SessionKey>, u64)>,
    summary: CostSummary,
}

impl CostCache {
    /// The summary of `filter`'s usage as of `now_ms`.
    fn get(&mut self, view: &Model, filter: Option<&SessionKey>, now_ms: u64) -> &CostSummary {
        let key = (
            view.last_seq(),
            view.usage_series().len(),
            view.retired_rev(),
            filter.cloned(),
            now_ms / MINUTE_MS,
        );
        if self.key.as_ref() != Some(&key) {
            self.summary = CostSummary::build(view, filter, now_ms);
            self.key = Some(key);
        }
        &self.summary
    }
}

/// This frame's cost summary (see [`CostCache`]; kept in egui's memory).
fn cost_summary(
    ui: &egui::Ui,
    view: &Model,
    filter: Option<&SessionKey>,
    now_ms: u64,
) -> CostSummary {
    let id = ui.scope_id().with("hdr_cost_cache");
    ui.data_mut(|d| {
        d.get_temp_mut_or_default::<CostCache>(id)
            .get(view, filter, now_ms)
            .clone()
    })
}

/// The `$ –` chip's tooltip: why there is no cost to show.
fn cost_off_tip(cv: &CostView) -> &'static str {
    if cv.filter.is_some() && cv.view.usage().requests > 0 {
        COST_NONE_HERE_TIP
    } else if cv.listening {
        COST_WAITING_TIP
    } else {
        COST_OFF_TIP
    }
}

/// `1 request`, `12 requests`.
fn requests_text(n: u64) -> String {
    match n {
        1 => "1 request".to_owned(),
        n => format!("{} requests", human_count(n)),
    }
}

/// A dollar amount: cents below $1000 (`$1.84`), whole dollars from there (`$1234`).
fn format_cost(usd: f64) -> String {
    let usd = if usd.is_finite() { usd.max(0.0) } else { 0.0 };
    if usd < 1000.0 {
        format!("${usd:.2}")
    } else {
        format!("${usd:.0}")
    }
}

/// The hourly burn rate (`$3.10/h`).
fn rate_text(per_hour: f64) -> String {
    format!("{}/h", format_cost(per_hour))
}

/// The meter's cost.
fn value_font() -> egui::FontId {
    theme::num(theme::FONT_NUM)
}

/// The burn rate and the `$ –` chip.
fn small_num_font() -> egui::FontId {
    theme::num(theme::FONT_CAPTION)
}

/// The coins icon that marks the meter's value as the total (the pill shows the turn's cost).
fn coin_font() -> egui::FontId {
    theme::small()
}

/// Widths of the meter's tiers for `cost`.
fn cost_widths(painter: &egui::Painter, cost: &CostSummary) -> CostWidths {
    let text_w = |text: String, font| painter.layout_no_wrap(text, font, *theme::TEXT).size().x;
    if !cost.has_data() {
        return CostWidths {
            off: text_w(COST_OFF.to_owned(), small_num_font()) + 12.0,
            ..CostWidths::default()
        };
    }
    let value = format_cost(cost.totals.cost_usd);
    let coin = text_w(icon::COINS.to_owned(), coin_font()) + COIN_GAP;
    let spark = 2.0 * METER_PAD
        + coin
        + text_w(format!("~{value}"), value_font())
        + METER_GAP
        + SPARK_SIZE.x;
    CostWidths {
        full: spark + METER_GAP + text_w(rate_text(cost.per_hour()), small_num_font()),
        spark,
        value: 2.0 * METER_PAD + coin + text_w(value, value_font()),
        off: 0.0,
    }
}

/// What the cost meter reads from besides its summary.
struct CostView<'a> {
    view: &'a Model,
    filter: Option<&'a SessionKey>,
    /// The meter's clock (a replay's cursor).
    now_ms: u64,
    /// Not a replay: the meter asks for the frames that age its dot and roll its minutes.
    live: bool,
    /// The usage receiver is listening.
    listening: bool,
}

/// The cost meter in `rect` at `tier`. A click opens the breakdown, or for [`CostTier::Off`] the
/// usage setup in the settings.
fn cost_meter(
    ui: &mut egui::Ui,
    rect: Rect,
    tier: CostTier,
    cost: &CostSummary,
    cv: &CostView,
    fx: &mut FrameCtx,
) {
    if tier == CostTier::Off {
        cost_off_chip(ui, rect, cost_off_tip(cv), fx.actions);
        return;
    }
    let resp = ui.interact(rect, ui.scope_id().with("hdr_cost"), Sense::click());
    let value = format_cost(cost.totals.cost_usd);
    let approx = |v: &str| {
        if tier == CostTier::Value {
            v.to_owned()
        } else {
            format!("~{v}")
        }
    };
    let rate = cost.per_hour();
    // The accessible name reads what the tier shows.
    let name = match tier {
        CostTier::Full => format!(
            "Cost ~{value} \u{b7} {SPARK_MINUTES}-minute trend \u{b7} {}",
            rate_text(rate)
        ),
        CostTier::Spark => format!("Cost ~{value} \u{b7} {SPARK_MINUTES}-minute trend"),
        CostTier::Value | CostTier::Off => format!("Cost ~{value}"),
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    let popup_open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let painter = ui.painter_at(rect);
    if resp.hovered() || popup_open {
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::CONTROL_ROUNDING),
            theme::SURFACE_2,
        );
    }
    let cy = rect.center().y;
    let mut x = rect.min.x + METER_PAD;
    let coin = painter.layout_no_wrap(icon::COINS.to_owned(), coin_font(), *theme::FAINT);
    let coin_w = coin.size().x;
    painter.galley(pos2(x, cy - coin.size().y / 2.0), coin, *theme::FAINT);
    x += coin_w + COIN_GAP;

    // The value crossfades when it changes.
    let fade = value_fade(ui, &value, fx);
    let new_alpha = fade.as_ref().map_or(1.0, |(_, a)| 1.0 - a);
    if let Some((old, a)) = &fade {
        let g = painter.layout_no_wrap(approx(old), value_font(), theme::tint(theme::TEXT, *a));
        painter.galley(pos2(x, cy - g.size().y / 2.0), g, *theme::TEXT);
    }
    let g = painter.layout_no_wrap(
        approx(&value),
        value_font(),
        theme::tint(theme::TEXT, new_alpha),
    );
    let vw = g.size().x;
    painter.galley(pos2(x, cy - g.size().y / 2.0), g, *theme::TEXT);
    x += vw + METER_GAP;

    if matches!(tier, CostTier::Full | CostTier::Spark) {
        let r = Rect::from_min_size(pos2(x, cy - SPARK_SIZE.y / 2.0), SPARK_SIZE);
        #[allow(clippy::cast_possible_truncation)]
        let values: Vec<f32> = cost.per_minute.iter().map(|v| *v as f32).collect();
        // The live dot is for live data: a replay is history.
        let fresh = cost.fresh_age(cv.now_ms).filter(|_| cv.live);
        if values.iter().all(|v| *v <= 0.0) {
            // Nothing spent lately: a flat baseline.
            painter.line_segment(
                [pos2(r.min.x, r.max.y - 0.5), pos2(r.max.x, r.max.y - 0.5)],
                Stroke::new(1.0, theme::FAINT_DECOR),
            );
        }
        theme::sparkline(
            &painter,
            r,
            &values,
            theme::tint(theme::TEXT, SPARK_LINE_ALPHA),
            SPARK_FILL_ALPHA / SPARK_LINE_ALPHA,
            fresh.map(|_| *theme::ACCENT),
        );
        if let Some(wake) = cost.next_wake(cv.now_ms).filter(|_| cv.live) {
            fx.clock.want_in(wake, Class::Ticker);
        }
        x += SPARK_SIZE.x + METER_GAP;
    }
    if tier == CostTier::Full {
        painter.text(
            pos2(x, cy),
            egui::Align2::LEFT_CENTER,
            rate_text(rate),
            small_num_font(),
            *theme::DIM,
        );
    }

    let resp = if popup_open {
        resp
    } else {
        let scope = if cv.filter.is_some() {
            "this session"
        } else {
            "all sessions"
        };
        resp.on_hover_text(format!(
            "~{value} estimated for {scope} \u{b7} {} over the last {RATE_MINUTES} min{}\nClick \
             for the breakdown",
            rate_text(rate),
            capped_note(cost)
        ))
    };
    egui::Popup::menu(&resp)
        .width(BREAKDOWN_W)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| cost_breakdown(ui, cost, cv));
}

/// A line noting that a session's totals count only the retained reports (empty otherwise).
fn capped_note(cost: &CostSummary) -> String {
    if cost.capped {
        format!("\nCounts this session's last {MAX_USAGE_POINTS} reports at most")
    } else {
        String::new()
    }
}

/// The meter without telemetry: a faint `$ –` chip centred in `rect` that opens the usage setup.
/// `tip` says why there is no cost.
fn cost_off_chip(ui: &mut egui::Ui, rect: Rect, tip: &str, actions: &mut Vec<UiAction>) {
    let chip = Rect::from_center_size(rect.center(), vec2(rect.width(), theme::CHIP_H));
    let resp = ui.interact(chip, ui.scope_id().with("hdr_cost_off"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    let (fg, bg) = if resp.hovered() {
        (*theme::DIM, *theme::SURFACE_3)
    } else {
        (*theme::FAINT, *theme::SURFACE_2)
    };
    let painter = ui.painter();
    painter.rect_filled(chip, CornerRadius::same(theme::CHIP_ROUNDING), bg);
    painter.text(
        chip.center(),
        egui::Align2::CENTER_CENTER,
        COST_OFF,
        small_num_font(),
        fg,
    );
    if resp.on_hover_text(tip).clicked() {
        actions.push(UiAction::OpenSettingsAt(SettingsSection::Usage));
    }
}

/// The meter's value crossfade: the value shown, the one before it, and when it changed (egui
/// time, seconds).
#[derive(Clone, Debug)]
struct ValueFade {
    value: String,
    prev: Option<String>,
    at: f64,
}

/// Tracks the meter's value; while it crossfades ([`motion::FAST`]) returns the previous value
/// and its opacity. No crossfade with Reduce Motion.
fn value_fade(ui: &egui::Ui, value: &str, fx: &mut FrameCtx) -> Option<(String, f32)> {
    let id = ui.scope_id().with("hdr_cost_fade");
    let now = fx.time_s;
    let (prev, at) = ui.data_mut(|d| {
        let s = d.get_temp_mut_or_insert_with(id, || ValueFade {
            value: value.to_owned(),
            prev: None,
            at: f64::NEG_INFINITY,
        });
        if s.value != value {
            s.prev = Some(std::mem::replace(&mut s.value, value.to_owned()));
            s.at = now;
        }
        (s.prev.clone(), s.at)
    });
    if fx.reduce_motion {
        return None;
    }
    let prev = prev?;
    #[allow(clippy::cast_possible_truncation)]
    let t = ((now - at) / motion::FAST.as_secs_f64()) as f32;
    if !(0.0..1.0).contains(&t) {
        return None;
    }
    fx.clock.want_in(Duration::ZERO, Class::Arrival);
    Some((prev, 1.0 - motion::standard(t)))
}

/// One turn's spend, for the breakdown.
#[derive(Clone, Debug, PartialEq)]
struct TurnCost {
    /// The prompt's first line (`Tool calls` for an implicit turn).
    label: String,
    cost: f64,
    requests: u64,
    /// The turn still runs.
    running: bool,
    implicit: bool,
}

/// Spend of the last `n` turns of the shown sessions, oldest first. A turn owns the reports from
/// its prompt up to the session's next prompt, since reports can trail the turn's end. Turns of
/// chats on another backend than Anthropic's are left out (their reported cost is not theirs).
fn turn_costs(view: &Model, filter: Option<&SessionKey>, n: usize) -> Vec<TurnCost> {
    let shown: Vec<&Turn> = view
        .turns()
        .iter()
        .filter(|t| view.counts_session(filter, &t.session) && view.anthropic_priced(&t.session))
        .collect();
    let first = shown.len().saturating_sub(n);
    shown
        .iter()
        .enumerate()
        .skip(first)
        .map(|(i, t)| {
            let until = shown[i + 1..]
                .iter()
                .find(|o| o.session == t.session)
                .map_or(u64::MAX, |o| o.prompt_ts.saturating_sub(1));
            let u = view.usage_between(t.prompt_ts, until, Some(&t.session));
            let prompt = t.prompt.lines().next().unwrap_or("").trim();
            let label = if t.implicit {
                "Tool calls"
            } else if prompt.is_empty() {
                "(empty prompt)"
            } else {
                prompt
            };
            TurnCost {
                label: label.to_owned(),
                cost: u.cost_usd,
                requests: u.requests,
                running: t.end_ms.is_none(),
                implicit: t.implicit,
            }
        })
        .collect()
}

/// The spend the listed turns do not account for (reports before the first listed turn, or
/// before any prompt), as a faint row of the breakdown; `None` below half a cent.
fn unattributed(totals: &UsageTotals, turns: &[TurnCost]) -> Option<TurnCost> {
    let listed: f64 = turns.iter().map(|t| t.cost).sum();
    let listed_requests = turns.iter().fold(0u64, |a, t| a.saturating_add(t.requests));
    let cost = totals.cost_usd - listed;
    (cost >= 0.005).then(|| TurnCost {
        label: "Earlier / unattributed".to_owned(),
        cost,
        requests: totals.requests.saturating_sub(listed_requests),
        running: false,
        implicit: true,
    })
}

/// Models in the shown sessions' reports, most recently used first, at most `n`.
fn models_used(view: &Model, filter: Option<&SessionKey>, n: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let shown = view
        .usage_series()
        .iter()
        .rev()
        .filter(|p| view.counts_session(filter, &p.session));
    for p in shown {
        if let Some(m) = p.model.as_deref()
            && !out.iter().any(|o| o == m)
        {
            out.push(m.to_owned());
            if out.len() >= n {
                break;
            }
        }
    }
    out
}

/// Cache reads as a share of all input tokens (fresh input plus cache reads), in percent.
fn cache_share(u: &UsageTotals) -> Option<f64> {
    let all = u.input_tokens.saturating_add(u.cache_read_tokens);
    #[allow(clippy::cast_precision_loss)]
    (u.cache_read_tokens > 0 && all > 0).then(|| u.cache_read_tokens as f64 * 100.0 / all as f64)
}

/// A caption heading a part of the breakdown.
fn breakdown_caption(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(theme::caption_upper(text, *theme::FAINT));
}

/// The cost breakdown: cost per turn, tokens, requests and models.
fn cost_breakdown(ui: &mut egui::Ui, cost: &CostSummary, cv: &CostView) {
    ui.set_width(BREAKDOWN_W);
    // Left-aligned, not the menu's justified layout (which would justify wrapped text too).
    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
        breakdown_body(ui, cost, cv);
    });
}

/// The breakdown's content, top to bottom.
fn breakdown_body(ui: &mut egui::Ui, cost: &CostSummary, cv: &CostView) {
    let u = &cost.totals;
    let scope = if cv.filter.is_some() {
        "this session"
    } else {
        "all sessions"
    };
    let (head, _) = ui.allocate_exact_size(vec2(BREAKDOWN_W, 20.0), Sense::hover());
    let p = ui.painter_at(head);
    p.text(
        head.left_center(),
        egui::Align2::LEFT_CENTER,
        format!("Estimated cost \u{b7} {scope}"),
        theme::label(),
        *theme::TEXT,
    );
    p.text(
        head.right_center(),
        egui::Align2::RIGHT_CENTER,
        format!("~{}", format_cost(u.cost_usd)),
        value_font(),
        *theme::TEXT,
    );

    breakdown_caption(ui, "Cost per turn");
    let turns = turn_costs(cv.view, cv.filter, BREAKDOWN_TURNS);
    if turns.is_empty() {
        ui.label(
            egui::RichText::new("No turns yet")
                .font(theme::small())
                .color(theme::DIM),
        );
    }
    // The turns of chats on another backend are not listed: neither are their requests.
    let priced = UsageTotals {
        requests: u.requests.saturating_sub(cost.unpriced_requests),
        ..u.clone()
    };
    let rest = unattributed(&priced, &turns);
    let max = turns
        .iter()
        .chain(&rest)
        .map(|t| t.cost)
        .fold(0.0_f64, f64::max);
    for t in turns.iter().chain(&rest) {
        turn_cost_row(ui, t, max);
    }

    breakdown_caption(ui, "Tokens");
    token_bar(ui, u);
    if let Some(share) = cache_share(u) {
        ui.label(
            egui::RichText::new(format!("cache read = {share:.0}% of input tokens"))
                .font(theme::small())
                .color(theme::DIM),
        );
    }

    breakdown_caption(ui, "Requests");
    let requests = requests_text(u.requests);
    let models = models_used(cv.view, cv.filter, 4);
    let text = if models.is_empty() {
        requests
    } else {
        format!("{requests} \u{b7} {}", models.join(", "))
    };
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .font(theme::small())
                .color(theme::DIM),
        )
        .wrap(),
    );
    ui.add_space(8.0);
    let note = format!("{BREAKDOWN_NOTE}{}", capped_note(cost));
    ui.add(
        egui::Label::new(
            egui::RichText::new(note)
                .font(theme::caption())
                .color(theme::FAINT),
        )
        .wrap(),
    );
}

/// One turn in the breakdown: its prompt, a bar scaled to the costliest turn (`max`) and its cost.
fn turn_cost_row(ui: &mut egui::Ui, t: &TurnCost, max: f64) {
    const LABEL_W: f32 = 124.0;
    const VALUE_W: f32 = 52.0;
    let (r, resp) = ui.allocate_exact_size(vec2(BREAKDOWN_W, 18.0), Sense::hover());
    let p = ui.painter_at(r);
    let cy = r.center().y;
    let mut job = LayoutJob::single_section(
        t.label.clone(),
        TextFormat::simple(
            theme::small(),
            if t.implicit {
                *theme::FAINT
            } else {
                *theme::DIM
            },
        ),
    );
    job.wrap.max_width = LABEL_W;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    let g = p.layout_job(job);
    p.galley(pos2(r.min.x, cy - g.size().y / 2.0), g, *theme::DIM);
    let track = Rect::from_min_max(
        pos2(r.min.x + LABEL_W + 8.0, cy - 3.0),
        pos2(r.max.x - VALUE_W - 6.0, cy + 3.0),
    );
    let radius = CornerRadius::same(2);
    p.rect_filled(track, radius, theme::SURFACE_3);
    if t.cost > 0.0 && max > 0.0 {
        #[allow(clippy::cast_possible_truncation)]
        let frac = (t.cost / max).clamp(0.0, 1.0) as f32;
        let fill_w = (track.width() * frac).max(2.0);
        let color = if t.running {
            *theme::ACCENT
        } else {
            theme::tint(theme::TEXT, SPARK_LINE_ALPHA)
        };
        p.rect_filled(
            Rect::from_min_size(track.min, vec2(fill_w, track.height())),
            radius,
            color,
        );
    }
    p.text(
        r.right_center(),
        egui::Align2::RIGHT_CENTER,
        format_cost(t.cost),
        theme::num(theme::FONT_CAPTION),
        if t.cost > 0.0 {
            *theme::TEXT
        } else {
            *theme::FAINT
        },
    );
    let state = if t.running { " (running)" } else { "" };
    resp.on_hover_text(format!(
        "{}{state}\n{} \u{b7} {}",
        t.label,
        format_cost(t.cost),
        requests_text(t.requests)
    ));
}

/// The tokens as one stacked bar (input, output, cache read) with its legend.
fn token_bar(ui: &mut egui::Ui, u: &UsageTotals) {
    let parts = [
        ("In", u.input_tokens, theme::INFO),
        ("Out", u.output_tokens, theme::AGENT),
        ("Cache read", u.cache_read_tokens, theme::SCENE),
    ];
    let total = parts.iter().fold(0u64, |a, (_, n, _)| a.saturating_add(*n));
    let (bar, _) = ui.allocate_exact_size(vec2(BREAKDOWN_W, 8.0), Sense::hover());
    let p = ui.painter_at(bar);
    p.rect_filled(bar, CornerRadius::same(3), theme::SURFACE_3);
    if total > 0 {
        let mut x = bar.min.x;
        for (_, n, color) in parts {
            #[allow(clippy::cast_precision_loss)]
            let w = bar.width() * (n as f64 / total as f64) as f32;
            if w > 0.0 {
                p.rect_filled(
                    Rect::from_min_max(pos2(x, bar.min.y), pos2(x + w, bar.max.y)),
                    CornerRadius::same(2),
                    color,
                );
            }
            x += w;
        }
    }
    let (legend, _) = ui.allocate_exact_size(vec2(BREAKDOWN_W, 18.0), Sense::hover());
    let p = ui.painter_at(legend);
    let mut x = legend.min.x;
    let cy = legend.center().y;
    for (name, n, color) in parts {
        p.rect_filled(
            Rect::from_center_size(pos2(x + 3.5, cy), vec2(7.0, 7.0)),
            CornerRadius::same(1),
            color,
        );
        x += 11.0;
        let g = p.layout_no_wrap(
            format!("{name} {}", human_count(n)),
            theme::small(),
            *theme::DIM,
        );
        let gw = g.size().x;
        p.galley(pos2(x, cy - g.size().y / 2.0), g, *theme::DIM);
        x += gw + 12.0;
    }
}

/// The logo with its live dot.
fn paint_logo(painter: &egui::Painter, logo: Rect, info: &HeaderInfo) {
    painter.rect_filled(
        logo,
        CornerRadius::same(7),
        theme::ACCENT.gamma_multiply(0.18),
    );
    painter.rect_stroke(
        logo,
        CornerRadius::same(7),
        Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.5)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        logo.center(),
        egui::Align2::CENTER_CENTER,
        icon::CUBE_TRANSPARENT,
        egui::FontId::proportional(15.0),
        *theme::ACCENT,
    );
    let live = info
        .last_event_at
        .is_some_and(|t| t.elapsed() < crate::app::LIVE_WINDOW);
    let dot = if info.ipc_error {
        Some(theme::ERR)
    } else if live {
        Some(theme::OK)
    } else {
        None
    };
    if let Some(c) = dot {
        let p = logo.right_top() + vec2(-1.0, 1.0);
        painter.circle_filled(p, 4.0, c);
        painter.circle_stroke(p, 4.0, Stroke::new(1.5, theme::BG));
    }
}

/// The "Replaying history" pill and its "Back to live" button; returns their right edge.
fn replay_controls(
    ui: &egui::Ui,
    painter: &egui::Painter,
    x: f32,
    cy: f32,
    actions: &mut Vec<UiAction>,
) -> f32 {
    let r = theme::pill(
        painter,
        pos2(x, cy),
        "Replaying history",
        *theme::WARN,
        theme::WARN.gamma_multiply(0.14),
        Some(*theme::WARN),
    );
    let x = r.max.x + 6.0;
    let bw = theme::pill_width(painter, "Back to live", false);
    let br = Rect::from_min_size(pos2(x, cy - 10.0), vec2(bw, 20.0));
    let resp = ui.interact(br, ui.scope_id().with("hdr_go_live"), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Back to live"));
    let bg = if resp.hovered() {
        *theme::SURFACE_3
    } else {
        *theme::SURFACE_2
    };
    theme::pill(painter, pos2(x, cy), "Back to live", *theme::TEXT, bg, None);
    if resp.clicked() {
        actions.push(UiAction::GoLive);
    }
    br.max.x
}

/// The session picker at `pos` (left-centre), `width` wide, offering `chats` (by title) and
/// every chat at once; at [`MONOGRAM_PICKER_W`] it shows a two-letter monogram. While the
/// `overview` shows it says so (and picking a chat leaves it).
pub(crate) fn session_picker(
    ui: &mut egui::Ui,
    chats: &[PickChat],
    filter: &mut Option<SessionKey>,
    pos: egui::Pos2,
    width: f32,
    overview: bool,
) {
    let title_of = |k: &SessionKey| chats.iter().find(|c| c.key == *k).map(|c| c.title.clone());
    let label = match filter.as_ref() {
        _ if overview => crate::strip::OVERVIEW.to_string(),
        Some(k) => title_of(k).unwrap_or_else(|| k.as_str().to_string()),
        None => chats
            .first()
            .map_or_else(|| NO_CHAT.to_string(), |c| c.title.clone()),
    };
    let all_suffix = if !overview && filter.is_none() && chats.len() > 1 {
        "  \u{b7} all"
    } else {
        ""
    };
    let monogram = width <= MONOGRAM_PICKER_W;
    let shown = if monogram {
        if chats.is_empty() {
            "\u{2014}".to_string()
        } else {
            monogram_of(&label)
        }
    } else {
        let chars = ((width - 40.0) / 7.0).max(8.0) as usize;
        truncate_chars(&format!("{label}{all_suffix}"), chars)
    };
    let r = Rect::from_min_size(pos2(pos.x, pos.y - 13.0), vec2(width, 26.0));
    let mut pui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(r)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    pui.spacing_mut().interact_size.y = 26.0;
    pui.spacing_mut().button_padding = vec2(if monogram { 6.0 } else { 10.0 }, 4.0);
    egui::ComboBox::from_id_salt("session_picker")
        .selected_text(egui::RichText::new(shown).color(theme::TEXT))
        .width(width)
        .height(360.0)
        .show_ui(&mut pui, |ui| {
            ui.set_min_width(220.0);
            ui.selectable_value(filter, None, "All sessions");
            for c in chats.iter().take(MAX_PICKER_CHATS) {
                let title = truncate_chars(&c.title, 60);
                let text = match &c.project {
                    Some(p) => format!("{title}  \u{b7}  {p}"),
                    None => title,
                };
                ui.selectable_value(filter, Some(c.key.clone()), text);
            }
        })
        .response
        .on_hover_text(format!("Session shown: {label}{all_suffix}"));
}

/// Two letters standing for a session label: the initials of its first two words, else its
/// first two letters ("Claude Code" → "CC", "proxy" → "PR").
fn monogram_of(label: &str) -> String {
    let words: Vec<&str> = label
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let letters: String = match words.as_slice() {
        [a, b, ..] => a.chars().take(1).chain(b.chars().take(1)).collect(),
        [a] => a.chars().take(2).collect(),
        [] => "\u{2014}".to_string(),
    };
    letters.to_uppercase()
}

/// The header's stats: (text, colour, tooltip).
fn header_stats(
    view: &Model,
    f: Option<&SessionKey>,
    now_ms: u64,
) -> Vec<(String, Color32, String)> {
    let mut tools = 0usize;
    let mut running = 0usize;
    for t in view
        .tool_calls()
        .iter()
        .filter(|t| view.counts_session(f, &t.session))
    {
        tools += 1;
        if t.is_running(now_ms) {
            running += 1;
        }
    }
    let agents: usize = view
        .sessions()
        .iter()
        .filter(|(k, _)| view.counts_session(f, k))
        .map(|(_, s)| s.agents.len())
        .sum();
    let mut stats: Vec<(String, Color32, String)> = Vec::new();
    if running > 0 {
        stats.push((
            format!("{} {running} running", icon::HOURGLASS),
            *theme::ACCENT,
            "Tool calls in progress".into(),
        ));
    }
    stats.push((
        format!("{} {tools}", icon::WRENCH),
        *theme::DIM,
        "Tool calls".into(),
    ));
    // Counted as the status bar counts them, for the same session (with none selected, the
    // most recently active one), so the two never disagree.
    let files = crate::status::shown_session(view, f)
        .map_or(0, |s| crate::status::changed_files(view, &s.key).count());
    let tip = if f.is_some() {
        "Files changed"
    } else {
        "Files changed in the latest session"
    };
    stats.push((
        format!("{} {files}", icon::FILE_CODE),
        *theme::DIM,
        tip.into(),
    ));
    if agents > 0 {
        stats.push((
            format!("{} {agents}", icon::ROBOT),
            *theme::AGENT,
            "Subagents".into(),
        ));
    }
    // Cost has its own meter (see `cost_meter`).
    stats
}

/// Tracks the unresolved problem count (every frame, shown or not) and returns when it last
/// went up (egui time, seconds). Not when the app starts with problems.
fn problems_pulse(ui: &egui::Ui, n: usize, now: f64) -> Option<f64> {
    let id = ui.scope_id().with("hdr_problems_count");
    ui.data_mut(|d| {
        let slot = d.get_temp_mut_or_insert_with::<(usize, Option<f64>)>(id, || (n, None));
        if n > slot.0 {
            slot.1 = Some(now);
        }
        slot.0 = n;
        slot.1
    })
}

/// The problems chip ("× 3", left-centred at `pos`): pulses once (from `pulse_at`, see
/// [`problems_pulse`]); a click lists the problems, and a row jumps to its tool call.
fn problems_chip(
    ui: &mut egui::Ui,
    pos: egui::Pos2,
    text: &str,
    problems: &[&Problem],
    pulse_at: Option<f64>,
    now_ms: u64,
    fx: &mut FrameCtx,
) {
    let id = ui.scope_id().with("hdr_problems");
    let painter = ui.painter().clone();
    let r = theme::chip(
        &painter,
        pos,
        text,
        *theme::ERR,
        theme::tint(theme::ERR, theme::TINT_CHIP),
    );
    let n = problems.len();
    let now = fx.time_s;
    if let Some(at) = pulse_at
        && !fx.reduce_motion
    {
        let t = ((now - at) / CHIP_PULSE.as_secs_f64()).clamp(0.0, 1.0) as f32;
        if t < 1.0 {
            let grow = motion::ease_out_cubic(t) * 4.0;
            painter.rect_stroke(
                r.expand(grow),
                CornerRadius::same(theme::CHIP_ROUNDING + grow as u8),
                Stroke::new(1.5, theme::tint(theme::ERR, 0.7 * (1.0 - t))),
                egui::StrokeKind::Outside,
            );
            fx.clock.want_in(Duration::ZERO, Class::Arrival);
        }
    }
    let resp = ui.interact(r, id.with("btn"), Sense::click());
    let label = match n {
        1 => "1 problem".to_string(),
        n => format!("{n} problems"),
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    let resp = resp.on_hover_text(format!("{label}: click to list them"));
    egui::Popup::menu(&resp).show(|ui| {
        ui.set_max_width(380.0);
        ui.label(
            egui::RichText::new(format!("{label}, newest first"))
                .font(theme::caption())
                .color(theme::FAINT),
        );
        for p in problems.iter().take(MAX_LISTED_PROBLEMS) {
            let row = problem_row(p, now_ms);
            let clickable = !p.tool_id.is_empty();
            let sense = if clickable {
                Sense::click()
            } else {
                Sense::hover()
            };
            // The hover wash goes in a slot reserved under the row's text.
            let wash = ui.painter().add(egui::Shape::Noop);
            let r = ui.add(egui::Label::new(row).sense(sense).selectable(false));
            if r.hovered() && clickable {
                ui.painter().set(
                    wash,
                    egui::epaint::RectShape::filled(
                        r.rect.expand(2.0),
                        CornerRadius::same(theme::CHIP_ROUNDING),
                        theme::tint(theme::TEXT, 0.06),
                    ),
                );
            }
            if r.clicked() {
                fx.actions.push(UiAction::JumpToTool(p.tool_id.clone()));
                fx.actions.push(UiAction::SelectTool(p.tool_id.clone()));
                fx.actions.push(UiAction::FocusPanel(PanelId::Activity));
                ui.close();
            }
        }
        if n > MAX_LISTED_PROBLEMS {
            ui.label(
                egui::RichText::new(format!("and {} more", n - MAX_LISTED_PROBLEMS))
                    .font(theme::caption())
                    .color(theme::FAINT),
            );
        }
    });
}

/// One problem in the chip's list: age, title, and the cause below in [`theme::FAINT`].
fn problem_row(p: &Problem, now_ms: u64) -> LayoutJob {
    let mut job = LayoutJob::default();
    let fmt = |font_id, color| TextFormat {
        font_id,
        color,
        ..TextFormat::default()
    };
    job.append(
        &format!("{:>4}", age_words(now_ms.saturating_sub(p.at_ms))),
        0.0,
        fmt(theme::num(11.0), *theme::FAINT),
    );
    job.append(
        &truncate_chars(p.title.lines().next().unwrap_or(""), 60),
        8.0,
        fmt(theme::body(), *theme::TEXT),
    );
    if let Some(cause) = p.cause.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        job.append(
            &format!(
                "\n{}",
                truncate_chars(cause.lines().next().unwrap_or(""), 80)
            ),
            0.0,
            fmt(theme::small(), *theme::FAINT),
        );
    }
    job.wrap.max_width = 360.0;
    job.wrap.max_rows = 2;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    job
}

/// A short age: `12s`, `3m`, `2h`, `4d`.
fn age_words(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// Width of one toolbar button.
const BTN_W: f32 = theme::CONTROL_H + 2.0;
/// Width of the divider between the window toggles and the rest.
const DIVIDER_W: f32 = 9.0;

/// Text of the preview pill when the server runs.
fn preview_text(port: u16) -> String {
    format!("{}  :{port}", icon::BROWSER)
}

/// Width of the unfolded toolbar.
fn toolbar_width(painter: &egui::Painter, info: &HeaderInfo) -> f32 {
    let preview = info.preview_port.map_or(BTN_W, |p| {
        painter
            .layout_no_wrap(preview_text(p), theme::num(12.0), *theme::DIM)
            .size()
            .x
            + 16.0
    });
    let spacing = 2.0;
    4.0 * (BTN_W + spacing) + DIVIDER_W + spacing + preview + spacing
}

/// Adds the shortcut keys to a tooltip, as key caps.
fn shortcut_keys(ui: &mut egui::Ui, keys: &[&str]) {
    if keys.is_empty() {
        return;
    }
    let start = ui.cursor().min;
    let y = start.y + theme::CHIP_H / 2.0 + 2.0;
    let mut x = start.x;
    for (i, k) in keys.iter().enumerate() {
        if i > 0 {
            x += 3.0;
        }
        x = theme::keycap(ui.painter(), pos2(x, y), k).max.x;
    }
    ui.allocate_space(vec2(x - start.x, theme::CHIP_H + 4.0));
}

/// The keys of a shortcut as configured, named for this OS (none when it is turned off).
fn keys_of(info: &HeaderInfo, action: HotkeyAction) -> Vec<&'static str> {
    info.hotkeys.keys(action)
}

/// The pin button's tooltip: Wayland has no keep-on-top (winit ignores the window level there).
fn pin_tip(wayland: bool) -> &'static str {
    if wayland {
        "Keep on top: not available on Wayland"
    } else {
        "Keep on top"
    }
}

/// The HUD button's tooltip: click-through is a setting, off by default (#31).
pub const HUD_TIP: &str = "HUD: small translucent overlay";

/// The zen button's tooltip.
pub const ZEN_TIP: &str = "Zen mode: no 3D scene";
/// The zen key on `os`, as its key caps (Cmd on macOS, Ctrl elsewhere, like `app::ZEN_KEY`).
fn zen_keys(os: Os) -> Vec<&'static str> {
    zen_key(os).split('+').collect()
}

/// The toolbar: `[Pin][HUD][Zen] | [Preview] [⋯]`, right-aligned.
fn toolbar(ui: &mut egui::Ui, info: &HeaderInfo, actions: &mut Vec<UiAction>) {
    let wayland = info.hotkeys.wayland();
    let pin = theme::icon_button(
        ui,
        icon::PUSH_PIN,
        info.pinned && !wayland,
        !wayland,
        pin_tip(wayland),
    )
    .on_hover_ui(|ui| shortcut_keys(ui, &keys_of(info, HotkeyAction::TogglePin)));
    if pin.clicked() {
        actions.push(UiAction::Hotkey(HotkeyAction::TogglePin));
    }
    let hud = theme::icon_button(ui, icon::PICTURE_IN_PICTURE, info.hud, true, HUD_TIP)
        .on_hover_ui(|ui| shortcut_keys(ui, &keys_of(info, HotkeyAction::ToggleHud)));
    if hud.clicked() {
        actions.push(UiAction::Hotkey(HotkeyAction::ToggleHud));
    }
    let zen = theme::icon_button(ui, icon::CUBE_TRANSPARENT, info.zen, true, ZEN_TIP)
        .on_hover_ui(|ui| shortcut_keys(ui, &zen_keys(Os::CURRENT)));
    if zen.clicked() {
        actions.push(UiAction::ToggleZen);
    }
    let (div, _) = ui.allocate_exact_size(vec2(DIVIDER_W, theme::CONTROL_H), Sense::hover());
    ui.painter().line_segment(
        [
            pos2(div.center().x, div.min.y + 5.0),
            pos2(div.center().x, div.max.y - 5.0),
        ],
        Stroke::new(1.0, theme::BORDER_STRONG),
    );
    let preview = match info.preview_port {
        Some(port) => preview_pill(ui, port),
        None => {
            let tip = if info.preview_available {
                "Open the live preview in your browser"
            } else {
                "No preview yet: nothing to open"
            };
            theme::icon_button(ui, icon::BROWSER, false, info.preview_available, tip)
        }
    }
    .on_hover_ui(|ui| shortcut_keys(ui, &keys_of(info, HotkeyAction::OpenPreview)));
    if preview.clicked() {
        actions.push(UiAction::Hotkey(HotkeyAction::OpenPreview));
    }
    let more = theme::icon_button(ui, icon::DOTS_THREE, false, true, "More");
    egui::Popup::menu(&more).show(|ui| {
        ui.set_min_width(220.0);
        menu_items(ui, info, actions, false);
    });
}

/// The preview button while the server runs: the port in a pill.
fn preview_pill(ui: &mut egui::Ui, port: u16) -> egui::Response {
    let text = preview_text(port);
    let galley = ui
        .painter()
        .layout_no_wrap(text, theme::num(12.0), *theme::DIM);
    let (rect, resp) = ui.allocate_exact_size(
        vec2(galley.size().x + 16.0, theme::CONTROL_H - 4.0),
        Sense::click(),
    );
    let tip = format!("Open the live preview in your browser (served on port {port})");
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
    let fg = if resp.hovered() {
        *theme::TEXT
    } else {
        *theme::DIM
    };
    let bg = if resp.hovered() {
        theme::SURFACE_3
    } else {
        theme::SURFACE_2
    };
    let radius = CornerRadius::same(theme::PILL_ROUNDING);
    ui.painter().rect_filled(rect, radius, bg);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, fg);
    resp.on_hover_text(tip)
}

/// The "more" menu (and, `folded`, the whole toolbar as a menu).
fn menu_items(ui: &mut egui::Ui, info: &HeaderInfo, actions: &mut Vec<UiAction>, folded: bool) {
    let item = |ui: &mut egui::Ui,
                glyph: &str,
                glyph_color: Color32,
                label: &str,
                on: bool,
                enabled: bool| {
        let mut job = LayoutJob::default();
        job.append(
            glyph,
            0.0,
            TextFormat::simple(theme::icon_font(), glyph_color),
        );
        job.append(label, 10.0, TextFormat::simple(theme::body(), *theme::TEXT));
        if on {
            job.append(
                icon::CHECK,
                10.0,
                TextFormat::simple(theme::icon_font(), *theme::ACCENT),
            );
        }
        ui.add_enabled(
            enabled,
            egui::Button::new(job)
                .frame(false)
                .min_size(vec2(210.0, 24.0)),
        )
        .clicked()
    };
    if folded {
        let wayland = info.hotkeys.wayland();
        if item(
            ui,
            icon::PUSH_PIN,
            *theme::DIM,
            pin_tip(wayland),
            info.pinned && !wayland,
            !wayland,
        ) {
            actions.push(UiAction::Hotkey(HotkeyAction::TogglePin));
        }
        if item(
            ui,
            icon::PICTURE_IN_PICTURE,
            *theme::DIM,
            "HUD overlay",
            info.hud,
            true,
        ) {
            actions.push(UiAction::Hotkey(HotkeyAction::ToggleHud));
        }
        if item(
            ui,
            icon::CUBE_TRANSPARENT,
            *theme::DIM,
            "Zen mode",
            info.zen,
            true,
        ) {
            actions.push(UiAction::ToggleZen);
        }
        let preview = match info.preview_port {
            Some(port) => format!("Open preview (:{port})"),
            None => "Open preview".to_string(),
        };
        if item(
            ui,
            icon::BROWSER,
            *theme::DIM,
            &preview,
            false,
            info.preview_available,
        ) {
            actions.push(UiAction::Hotkey(HotkeyAction::OpenPreview));
        }
        if info.replaying
            && item(
                ui,
                icon::BROADCAST,
                *theme::DIM,
                "Back to live",
                false,
                true,
            )
        {
            actions.push(UiAction::GoLive);
        }
        ui.separator();
    }
    if item(
        ui,
        icon::CORNERS_OUT,
        *theme::DIM,
        "Fullscreen",
        info.fullscreen,
        true,
    ) {
        actions.push(UiAction::ToggleFullscreen);
    }
    ui.label(
        egui::RichText::new("3D quality")
            .font(theme::caption())
            .color(theme::FAINT),
    );
    if let Some(q) = quality_segments(ui, info.quality) {
        actions.push(UiAction::SetQuality(q));
    }
    if item(
        ui,
        icon::MOON,
        *theme::DIM,
        "Do not disturb",
        info.dnd,
        true,
    ) {
        actions.push(UiAction::ToggleDnd);
    }
    ui.separator();
    if item(
        ui,
        icon::TRASH,
        *theme::ERR,
        "Clear session\u{2026}",
        false,
        true,
    ) {
        actions.push(UiAction::RequestClear);
    }
    if item(ui, icon::GEAR_SIX, *theme::DIM, "Settings", false, true) {
        actions.push(UiAction::ToggleAbout);
    }
}

/// The 3D quality as a three-way segmented control; returns a newly picked tier.
fn quality_segments(ui: &mut egui::Ui, current: QualitySetting) -> Option<QualitySetting> {
    const TIERS: [QualitySetting; 3] = [
        QualitySetting::Low,
        QualitySetting::Medium,
        QualitySetting::High,
    ];
    let (track, _) = ui.allocate_exact_size(vec2(210.0, theme::CONTROL_H - 2.0), Sense::hover());
    let painter = ui.painter();
    let radius = CornerRadius::same(theme::CONTROL_ROUNDING);
    painter.rect_filled(track, radius, theme::SURFACE_2);
    painter.rect_stroke(
        track,
        radius,
        Stroke::new(1.0, theme::BORDER_STRONG),
        egui::StrokeKind::Inside,
    );
    let seg_w = track.width() / 3.0;
    let mut picked = None;
    for (i, q) in TIERS.into_iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let x = track.min.x + seg_w * i as f32;
        let seg =
            Rect::from_min_size(pos2(x, track.min.y), vec2(seg_w, track.height())).shrink(2.0);
        let resp = ui.interact(seg, ui.scope_id().with(("quality_seg", i)), Sense::click());
        let on = q == current;
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, q.label())
        });
        let seg_radius = CornerRadius::same(theme::CONTROL_ROUNDING.saturating_sub(2));
        if on {
            painter.rect_filled(
                seg,
                seg_radius,
                theme::tint(theme::ACCENT, theme::TINT_CHIP),
            );
            painter.rect_stroke(
                seg,
                seg_radius,
                Stroke::new(1.0, theme::tint(theme::ACCENT, 0.6)),
                egui::StrokeKind::Inside,
            );
        } else if resp.hovered() {
            painter.rect_filled(seg, seg_radius, theme::SURFACE_3);
        }
        painter.text(
            seg.center(),
            egui::Align2::CENTER_CENTER,
            q.label(),
            theme::body(),
            if on { *theme::TEXT } else { *theme::DIM },
        );
        if resp.clicked() && !on {
            picked = Some(q);
        }
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zen_tooltip_names_the_key_of_each_os() {
        assert_eq!(zen_keys(Os::Mac), ["Cmd", "Shift", "Z"]);
        for os in [Os::Windows, Os::Linux, Os::Other] {
            assert_eq!(zen_keys(os), ["Ctrl", "Shift", "Z"], "{os:?}");
        }
    }

    #[test]
    fn monograms() {
        assert_eq!(monogram_of("Claude Code"), "CC");
        assert_eq!(monogram_of("proxy"), "PR");
        assert_eq!(monogram_of("my-app"), "MA");
        assert_eq!(monogram_of("ürün"), "ÜR");
        assert_eq!(monogram_of(""), "\u{2014}");
    }

    #[test]
    fn ages() {
        assert_eq!(age_words(12_000), "12s");
        assert_eq!(age_words(185_000), "3m");
        assert_eq!(age_words(7_300_000), "2h");
        assert_eq!(age_words(3 * 86_400_000), "3d");
    }

    #[test]
    fn pin_says_when_wayland_cannot_keep_on_top() {
        assert_eq!(pin_tip(false), "Keep on top");
        assert!(pin_tip(true).contains("Wayland"));
        assert!(
            !HUD_TIP.contains("click-through"),
            "click-through is off by default"
        );
    }

    use glassbox_core::event::{Event, EventKind, Origin};

    #[test]
    fn files_stat_counts_what_the_shown_sessions_changed() {
        let mut m = crate::status::tests::busy_model(1_000);
        // Another session's file, written without a tool call (only shown).
        m.push(Event::new(
            9_000,
            Origin::ClaudeCode,
            SessionKey::new("other"),
            EventKind::FileWrite {
                path: "/w/shown.rs".into(),
                content: "x\n".into(),
                language: "rust".into(),
                preview_root: None,
            },
        ));
        assert_eq!(m.files().len(), 2);
        let files = |m: &Model, f: Option<&SessionKey>| {
            header_stats(m, f, 10_000)
                .into_iter()
                .find(|(_, _, tip)| tip.starts_with("Files changed"))
                .map(|(text, _, _)| text)
        };
        let (one, none) = (
            Some(format!("{} 1", icon::FILE_CODE)),
            Some(format!("{} 0", icon::FILE_CODE)),
        );
        assert_eq!(files(&m, Some(&SessionKey::new("s"))), one);
        assert_eq!(
            files(&m, None),
            one,
            "the latest session, as on the status bar"
        );
        assert_eq!(files(&m, Some(&SessionKey::new("other"))), none);
        // With nothing selected, the status bar describes the most recent session: so does the
        // header, rather than adding up every session.
        m.push(Event::new(
            90_000,
            Origin::ClaudeCode,
            SessionKey::new("other"),
            EventKind::UserPrompt {
                text: "look".into(),
            },
        ));
        assert_eq!(files(&m, None), none);
    }

    fn usage_ev(ts_ms: u64, session: &str, cost_usd: f64, model: &str) -> Event {
        Event::new(
            ts_ms,
            Origin::Telemetry,
            SessionKey::new(session),
            EventKind::Usage {
                model: Some(model.into()),
                input_tokens: 100,
                output_tokens: 20,
                cache_read_tokens: 400,
                cost_usd,
            },
        )
    }

    fn prompt_ev(ts_ms: u64, session: &str, text: &str) -> Event {
        Event::new(
            ts_ms,
            Origin::ClaudeCode,
            SessionKey::new(session),
            EventKind::UserPrompt { text: text.into() },
        )
    }

    /// Minute `m` (from an arbitrary epoch), `s` seconds in.
    fn at(m: u64, s: u64) -> u64 {
        1_000 * MINUTE_MS + m * MINUTE_MS + s * 1_000
    }

    #[test]
    fn minute_buckets_fill_gaps_with_zeros() {
        let mut m = Model::new(1_000);
        m.push(usage_ev(at(0, 5), "a", 0.5, "opus")); // 19 minutes before "now": first bucket
        m.push(usage_ev(at(0, 50), "a", 0.25, "opus"));
        m.push(usage_ev(at(10, 1), "b", 1.0, "opus"));
        m.push(usage_ev(at(19, 59), "a", 2.0, "opus")); // the current minute
        m.push(usage_ev(at(21, 0), "a", 4.0, "opus")); // ahead of this clock: counts now
        let now = at(19, 30);
        let b = minute_buckets(m.usage_series(), None, now, SPARK_MINUTES);
        assert_eq!(b.len(), SPARK_MINUTES);
        assert!((b[0] - 0.75).abs() < 1e-9, "{b:?}");
        assert!((b[10] - 1.0).abs() < 1e-9);
        assert!((b[19] - 6.0).abs() < 1e-9);
        let zeros = b.iter().filter(|v| **v == 0.0).count();
        assert_eq!(zeros, SPARK_MINUTES - 3, "minutes without reports are zero");
        // A minute later the oldest bucket falls out of the window.
        let later = minute_buckets(m.usage_series(), None, at(20, 0), SPARK_MINUTES);
        assert!((later[0]).abs() < 1e-9 && (later[9] - 1.0).abs() < 1e-9);
        // The filter keeps one session.
        let only_b = minute_buckets(
            m.usage_series(),
            Some(&SessionKey::new("b")),
            now,
            SPARK_MINUTES,
        );
        assert!((only_b.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        // A clock near the epoch never underflows.
        assert_eq!(minute_buckets(m.usage_series(), None, 0, 3).len(), 3);
        assert!(minute_buckets(m.usage_series(), None, now, 0).is_empty());
    }

    #[test]
    fn cost_summary_is_cached_until_the_model_or_minute_changes() {
        let mut m = Model::new(1_000);
        m.push(usage_ev(at(5, 0), "a", 0.5, "opus"));
        let mut cache = CostCache::default();
        let first = cache.get(&m, None, at(5, 10)).clone();
        let key = cache.key.clone();
        assert!(first.has_data() && (first.totals.cost_usd - 0.5).abs() < 1e-9);
        assert_eq!(first.last_ts, Some(at(5, 0)));
        // Same model, same minute: the cached summary.
        cache.get(&m, None, at(5, 50));
        assert_eq!(cache.key, key);
        // A new report rebuilds it.
        m.push(usage_ev(at(5, 30), "a", 0.25, "opus"));
        let second = cache.get(&m, None, at(5, 50)).clone();
        assert_ne!(cache.key, key);
        assert!((second.totals.cost_usd - 0.75).abs() < 1e-9);
        // So do a new minute and another filter.
        let key = cache.key.clone();
        cache.get(&m, None, at(6, 0));
        assert_ne!(cache.key, key);
        let other = cache.get(&m, Some(&SessionKey::new("z")), at(6, 0));
        assert!(!other.has_data(), "nothing reported for that session");
    }

    /// A chat turned off (retired from the model) leaves the cost meter, its breakdown and the
    /// stats of every chat at once, and comes back when it is turned on again.
    #[test]
    fn a_retired_chat_leaves_the_cost_and_stats() {
        let mut m = Model::new(1_000);
        m.push(prompt_ev(at(5, 0), "a", "tidy"));
        m.push(usage_ev(at(5, 1), "a", 0.5, "opus"));
        m.push(prompt_ev(at(5, 2), "b", "ship"));
        m.push(usage_ev(at(5, 3), "b", 2.0, "sonnet"));
        let now = at(5, 30);
        let mut cache = CostCache::default();
        let all = cache.get(&m, None, now).clone();
        assert!((all.totals.cost_usd - 2.5).abs() < 1e-9);
        assert!(!all.capped);

        let b = SessionKey::new("b");
        assert!(m.retire_session(&b));
        let shown = cache.get(&m, None, now).clone();
        assert!(
            (shown.totals.cost_usd - 0.5).abs() < 1e-9,
            "rebuilt at once"
        );
        assert!((shown.per_minute.iter().sum::<f64>() - 0.5).abs() < 1e-9);
        assert_eq!(shown.last_ts, Some(at(5, 1)));
        assert_eq!(models_used(&m, None, 4), ["opus"]);
        let turns = turn_costs(&m, None, 10);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].label, "tidy");
        // Picked by name, it still answers (its own view).
        let only_b = cache.get(&m, Some(&b), now).clone();
        assert!((only_b.totals.cost_usd - 2.0).abs() < 1e-9);

        assert!(m.restore_session(&b));
        let back = cache.get(&m, None, now).clone();
        assert!((back.totals.cost_usd - 2.5).abs() < 1e-9);
        assert_eq!(turn_costs(&m, None, 10).len(), 2);
    }

    #[test]
    fn hourly_rate_over_ten_minutes() {
        let mut b = vec![0.0; SPARK_MINUTES];
        b[0] = 100.0; // older than ten minutes: left out
        b[10] = 0.2;
        b[19] = 0.3;
        assert!((hourly_rate(&b, RATE_MINUTES) - 3.0).abs() < 1e-9);
        assert!((hourly_rate(&b[..5], RATE_MINUTES) - 1200.0).abs() < 1e-9);
        assert!(hourly_rate(&[], RATE_MINUTES).abs() < f64::EPSILON);
        let s = CostSummary {
            per_minute: b,
            ..CostSummary::default()
        };
        assert_eq!(rate_text(s.per_hour()), "$3.00/h");
    }

    #[test]
    fn cost_formats() {
        assert_eq!(format_cost(1.844), "$1.84");
        assert_eq!(format_cost(0.0), "$0.00");
        assert_eq!(format_cost(f64::NAN), "$0.00");
        assert_eq!(format_cost(-2.0), "$0.00");
        assert_eq!(format_cost(1234.5), "$1234");
    }

    #[test]
    fn meter_tier_or_off_chip() {
        let data = CostWidths {
            full: 170.0,
            spark: 110.0,
            value: 50.0,
            off: 0.0,
        };
        let off = CostWidths {
            off: 40.0,
            ..CostWidths::default()
        };
        let tier = |c: &CostWidths, width: f32, compact: bool, room: f32| {
            cost_tier(c, width, compact, room).map(|(t, _)| t)
        };
        // With data: the header's width picks the tier, the room can only lower it.
        assert_eq!(tier(&data, 1100.0, false, 500.0), Some(CostTier::Full));
        assert_eq!(tier(&data, 899.0, false, 500.0), Some(CostTier::Spark));
        assert_eq!(tier(&data, 519.0, false, 500.0), Some(CostTier::Value));
        assert_eq!(tier(&data, 1100.0, false, 120.0), Some(CostTier::Spark));
        assert_eq!(tier(&data, 1100.0, false, 60.0), Some(CostTier::Value));
        assert_eq!(tier(&data, 1100.0, false, 40.0), None);
        assert_eq!(tier(&data, 340.0, true, 60.0), Some(CostTier::Value));
        // Without data: the `$ –` chip, but not in a compact header.
        assert_eq!(tier(&off, 1100.0, false, 500.0), Some(CostTier::Off));
        assert_eq!(tier(&off, 400.0, false, 41.0), Some(CostTier::Off));
        assert_eq!(tier(&off, 340.0, true, 500.0), None);
        assert_eq!(tier(&off, 1100.0, false, 30.0), None);
        // No reports for the shown sessions: no data, so the meter is the `$ –` chip.
        assert!(!CostSummary::default().has_data());
    }

    /// The header at `window_w` (toolbar folded below [`FOLD_W`], as in `header_ui`).
    fn measure_at(window_w: f32, cost: CostWidths, chip: f32) -> HeaderMeasure {
        let inner = window_w - 2.0 * (theme::GAP + 2.0);
        let tool_w = if inner < FOLD_W { BTN_W } else { 131.0 };
        let avail = inner - tool_w - 12.0 - (24.0 + ITEM_GAP);
        HeaderMeasure {
            width: window_w,
            inner,
            avail,
            pill_full: 300.0,
            pill_compact: 110.0,
            chip,
            replay: 0.0,
            cost,
            stats: if inner >= STATS_W { 200.0 } else { 0.0 },
            wordmark: 72.0,
        }
    }

    #[test]
    fn header_fold_keeps_the_pill_first() {
        let data = CostWidths {
            full: 170.0,
            spark: 110.0,
            value: 50.0,
            off: 0.0,
        };
        let off = CostWidths {
            off: 40.0,
            ..CostWidths::default()
        };
        // A pill that cannot use all its room shows its short headline (fitted narrower).
        let short = |pw: f32, _: bool| pw.min(90.0);
        for cost in [data, off] {
            for chip in [0.0, 36.0] {
                for w in [320.0, 360.0, 480.0, 520.0, 700.0, 1100.0, 1400.0] {
                    let m = measure_at(w, cost, chip);
                    let p = plan_header(&m, |pw, _| pw);
                    assert_eq!(
                        (p.cost, p.picker_w, p.show_chip),
                        {
                            let q = plan_header(&m, short);
                            (q.cost, q.picker_w, q.show_chip)
                        },
                        "{w}: a short headline changes only the pill and the wordmark"
                    );
                    // A compact pill (below 360) keeps its compact width.
                    let min_pill = if p.compact {
                        m.pill_compact
                    } else {
                        glance::MIN_PILL_W
                    };
                    assert!(p.pill_w >= min_pill, "{w}: the pill keeps its room ({p:?})");
                    let used = p.pill_w
                        + if p.show_chip { m.chip + 8.0 } else { 0.0 }
                        + p.cost.map_or(0.0, |(_, cw)| cw + ITEM_GAP)
                        + p.picker_w.map_or(0.0, |pw| pw + ITEM_GAP)
                        + if p.show_stats { m.stats + 16.0 } else { 0.0 };
                    assert!(
                        used <= m.avail + 0.01,
                        "{w}: overflows ({used} > {})",
                        m.avail
                    );
                    // Priority: chip before cost, cost before the full picker, the monogram before
                    // a meter without its sparkline, the picker before stats.
                    if p.cost.is_some() && chip > 0.0 {
                        assert!(p.show_chip, "{w}: the chip outranks the meter");
                    }
                    if p.picker_w.is_some() && m.inner > MONOGRAM_W {
                        assert!(p.cost.is_some(), "{w}: the meter outranks the picker");
                    }
                    let graph = matches!(p.cost, Some((CostTier::Full | CostTier::Spark, _)));
                    if m.inner <= MONOGRAM_W && !graph {
                        assert_eq!(
                            p.picker_w,
                            Some(MONOGRAM_PICKER_W),
                            "{w}: a narrow header keeps the monogram ({p:?})"
                        );
                    }
                    if p.show_stats {
                        assert!(p.picker_w.is_some());
                    }
                }
            }
        }
        // The tiers follow the width.
        let tier_at = |w: f32| plan_header(&measure_at(w, data, 0.0), short).cost;
        assert_eq!(tier_at(480.0).map(|c| c.0), Some(CostTier::Value));
        assert_eq!(tier_at(700.0).map(|c| c.0), Some(CostTier::Spark));
        assert_eq!(tier_at(1100.0).map(|c| c.0), Some(CostTier::Full));
        // At 320 and 360 the session picker stays (as its monogram); the meter takes what is
        // left, so it shows when its value fits beside it.
        for w in [320.0, 360.0] {
            let p = plan_header(&measure_at(w, data, 0.0), short);
            assert_eq!(p.picker_w, Some(MONOGRAM_PICKER_W), "{w}: {p:?}");
            let slim = CostWidths {
                value: 30.0,
                ..data
            };
            let p = plan_header(&measure_at(w, slim, 0.0), short);
            assert_eq!(p.picker_w, Some(MONOGRAM_PICKER_W), "{w}: {p:?}");
            assert_eq!(p.cost.map(|c| c.0), Some(CostTier::Value), "{w}: {p:?}");
        }
        // Without telemetry the narrow header keeps the monogram too.
        let p = plan_header(&measure_at(480.0, off, 0.0), short);
        assert_eq!(p.picker_w, Some(MONOGRAM_PICKER_W));
        // A compact header (below 360) keeps the pill and drops the `$ –` chip.
        let p = plan_header(&measure_at(340.0, off, 0.0), |pw, _| pw);
        assert!(p.compact && p.pill_w > 0.0 && p.cost.is_none());
        // Even when the pill is too wide, the pill stays and the rest makes way.
        let mut m = measure_at(360.0, data, 36.0);
        m.pill_full = 2_000.0;
        let p = plan_header(&m, |pw, _| pw);
        assert!(p.pill_w >= glance::MIN_PILL_W && !p.show_wordmark);
    }

    #[test]
    fn turn_costs_attribute_reports_to_their_prompt() {
        let mut m = Model::new(1_000);
        m.push(prompt_ev(at(0, 0), "a", "Fix the parser\nand more"));
        m.push(usage_ev(at(0, 10), "a", 0.5, "opus"));
        m.push(prompt_ev(at(1, 0), "b", "Other session"));
        m.push(usage_ev(at(1, 5), "b", 2.0, "sonnet"));
        // Reported late, but before session a's next prompt: still the first turn's.
        m.push(usage_ev(at(1, 30), "a", 0.25, "haiku"));
        m.push(prompt_ev(at(2, 0), "a", "Second"));
        m.push(usage_ev(at(2, 10), "a", 1.0, "opus"));
        let all = turn_costs(&m, None, BREAKDOWN_TURNS);
        let labels: Vec<&str> = all.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["Fix the parser", "Other session", "Second"]);
        assert!((all[0].cost - 0.75).abs() < 1e-9 && all[0].requests == 2);
        assert!((all[1].cost - 2.0).abs() < 1e-9);
        assert!((all[2].cost - 1.0).abs() < 1e-9 && all[2].running);
        let a = turn_costs(&m, Some(&SessionKey::new("a")), 1);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].label, "Second");
        assert_eq!(
            models_used(&m, None, 4),
            ["opus", "haiku", "sonnet"],
            "most recent first, once each"
        );
        assert_eq!(models_used(&m, Some(&SessionKey::new("b")), 4), ["sonnet"]);
        let share = cache_share(m.usage()).expect("cache reads");
        assert!((share - 80.0).abs() < 1e-9, "400 of 500 input tokens");
        assert_eq!(cache_share(&UsageTotals::default()), None);
    }

    #[test]
    fn unattributed_spend_is_the_rest_of_the_total() {
        let mut m = Model::new(1_000);
        // Reported before any prompt: no turn owns it.
        m.push(usage_ev(at(0, 5), "a", 0.4, "opus"));
        m.push(prompt_ev(at(1, 0), "a", "Fix it"));
        m.push(usage_ev(at(1, 10), "a", 0.1, "opus"));
        let turns = turn_costs(&m, None, BREAKDOWN_TURNS);
        let rest = unattributed(m.usage(), &turns).expect("unattributed spend");
        assert!((rest.cost - 0.4).abs() < 1e-9 && rest.requests == 1 && rest.implicit);
        // Everything attributed: no row.
        let mut m = Model::new(1_000);
        m.push(prompt_ev(at(1, 0), "a", "Fix it"));
        m.push(usage_ev(at(1, 10), "a", 0.1, "opus"));
        let turns = turn_costs(&m, None, BREAKDOWN_TURNS);
        assert_eq!(unattributed(m.usage(), &turns), None);
        assert_eq!(requests_text(1), "1 request");
        assert_eq!(requests_text(3), "3 requests");
    }

    #[test]
    fn chats_on_another_backend_show_no_cost() {
        let mut m = Model::new(1_000);
        m.push(Event::new(
            at(0, 0),
            Origin::ClaudeCode,
            SessionKey::new("ds"),
            EventKind::SessionStart {
                cwd: None,
                label: "Claude Code".into(),
                transcript_path: None,
                provider: Some(glassbox_core::provider::Provider::ClaudeCode),
                backend: Some("DeepSeek".into()),
            },
        ));
        m.push(prompt_ev(at(0, 1), "a", "Fix it"));
        m.push(usage_ev(at(1, 0), "a", 0.25, "opus"));
        m.push(usage_ev(at(1, 5), "ds", 2.0, "deepseek-chat"));
        let now = at(2, 0);
        // The chat itself: no cost at all.
        let ds = SessionKey::new("ds");
        assert!(!CostSummary::build(&m, Some(&ds), now).has_data());
        // Every chat: its spend is left out of the total and the trend; its request counts.
        let all = CostSummary::build(&m, None, now);
        assert!((all.totals.cost_usd - 0.25).abs() < 1e-9);
        assert_eq!(all.totals.requests, 2);
        assert!((all.per_minute.iter().sum::<f64>() - 0.25).abs() < 1e-9);
        // A chat on Anthropic's API is unchanged.
        let a = CostSummary::build(&m, Some(&SessionKey::new("a")), now);
        assert!((a.totals.cost_usd - 0.25).abs() < 1e-9);
        // The breakdown lists no turn of it, and its spend is not "earlier" spend.
        m.push(prompt_ev(at(1, 1), "ds", "Port it"));
        m.push(usage_ev(at(1, 6), "ds", 1.0, "deepseek-chat"));
        let all = CostSummary::build(&m, None, now);
        assert_eq!(all.unpriced_requests, 2);
        let turns = turn_costs(&m, None, BREAKDOWN_TURNS);
        let labels: Vec<&str> = turns.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["Fix it"]);
        assert!(turn_costs(&m, Some(&ds), BREAKDOWN_TURNS).is_empty());
        let priced = UsageTotals {
            requests: all.totals.requests - all.unpriced_requests,
            ..all.totals.clone()
        };
        assert_eq!(unattributed(&priced, &turns), None);
    }

    /// The cost of a chat on another backend stays out of every chat's total once its reports
    /// are dropped from the usage series.
    #[test]
    fn another_backends_cost_stays_out_past_the_retained_reports() {
        let mut m = Model::new(10_000);
        m.push(Event::new(
            at(0, 0),
            Origin::ClaudeCode,
            SessionKey::new("ds"),
            EventKind::SessionStart {
                cwd: None,
                label: "Claude Code".into(),
                transcript_path: None,
                provider: Some(glassbox_core::provider::Provider::ClaudeCode),
                backend: Some("DeepSeek".into()),
            },
        ));
        for i in 0..10u64 {
            m.push(usage_ev(at(1, 0) + i, "ds", 2.0, "deepseek-chat"));
        }
        let n = MAX_USAGE_POINTS as u64;
        for i in 0..n {
            m.push(usage_ev(at(2, 0) + i, "a", 0.01, "opus"));
        }
        assert!(
            m.usage_series().iter().all(|p| p.session.as_str() == "a"),
            "its reports are dropped"
        );
        let all = CostSummary::build(&m, None, at(3, 0));
        #[allow(clippy::cast_precision_loss)]
        let priced = 0.01 * n as f64;
        assert!((all.totals.cost_usd - priced).abs() < 1e-6);
        assert_eq!(all.unpriced_requests, 10);
        assert_eq!(all.totals.requests, n + 10);
        // Retired, it counts neither way.
        assert!(m.retire_session(&SessionKey::new("ds")));
        let all = CostSummary::build(&m, None, at(3, 0));
        assert_eq!(all.unpriced_requests, 0);
        assert!((all.totals.cost_usd - priced).abs() < 1e-6);
    }

    #[test]
    fn meter_wakes_only_while_its_spend_is_fresh() {
        // A report 30 s old, 10 s into a minute: the dot goes out in 30 s, before the minute
        // rolls (50 s).
        let mut m = Model::new(1_000);
        let now = at(100, 10);
        m.push(usage_ev(now - 30_000, "a", 0.2, "opus"));
        let cost = CostSummary::build(&m, None, now);
        assert_eq!(cost.fresh_age(now), Some(30_000));
        assert_eq!(cost.next_wake(now), Some(Duration::from_secs(30)));
        // A report 20 s old, 50 s into a minute: the minute rolls first (10 s), then the dot
        // goes out (40 s, the last frame).
        let now = at(102, 50);
        m.push(usage_ev(now - 20_000, "a", 0.1, "opus"));
        let cost = CostSummary::build(&m, None, now);
        assert_eq!(cost.next_wake(now), Some(Duration::from_secs(10)));
        let rolled = at(103, 0);
        let cost = CostSummary::build(&m, None, rolled);
        assert_eq!(cost.next_wake(rolled), Some(Duration::from_secs(30)));
        // Once the dot is out the meter holds still, though its minutes still hold spend: the
        // next event or input rolls them on.
        let later = rolled + 30_000;
        let cost = CostSummary::build(&m, None, later);
        assert_eq!(cost.fresh_age(later), None);
        assert!(cost.per_minute.iter().any(|v| *v > 0.0));
        assert_eq!(cost.next_wake(later), None);
        // Once the report is out of the 20 minutes: no frames at all.
        let gone = now + 21 * MINUTE_MS;
        let cost = CostSummary::build(&m, None, gone);
        assert!(cost.has_data(), "the total still shows");
        assert_eq!(cost.next_wake(gone), None);
    }

    #[test]
    fn off_chip_says_why_there_is_no_cost() {
        let mut m = Model::new(1_000);
        let cv = |m: &Model, filter: Option<&SessionKey>, listening: bool| {
            cost_off_tip(&CostView {
                view: m,
                filter,
                now_ms: 0,
                live: true,
                listening,
            })
        };
        assert_eq!(cv(&m, None, false), COST_OFF_TIP);
        assert_eq!(cv(&m, None, true), COST_WAITING_TIP);
        m.push(usage_ev(at(0, 5), "a", 0.4, "opus"));
        let b = SessionKey::new("b");
        assert_eq!(cv(&m, Some(&b), true), COST_NONE_HERE_TIP);
        assert_eq!(cv(&m, Some(&b), false), COST_NONE_HERE_TIP);
    }
}
