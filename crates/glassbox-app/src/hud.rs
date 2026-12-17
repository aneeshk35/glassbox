//! Glance tiers and the HUD capsule: every window shape keeps the state and drops chrome first.
//!
//! [`choose_tier`] maps the window's size (and HUD mode) to a [`Tier`]: a tiny window shows a
//! centred state glyph and timer ([`micro_ui`]), a short wide one a single line ([`ticker_ui`]),
//! a side strip a state card above the panels ([`state_card`]), and HUD mode a 380×64 capsule
//! ([`capsule_ui`]) that expands into a card while hovered ([`expanded_ui`]). All of them draw
//! the same [`Glance`] the header's pill shows, labelled "Claude state" for screen readers.
//!
//! The HUD's opacity follows the state ([`hud_opacity`]): bright when something needs the user,
//! quieter while Claude works, and see-through at rest.

use std::time::Duration;

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, UiBuilder, Vec2, pos2, vec2,
};
use glassbox_core::model::{Model, RunKind, ToolCall};

use crate::actions::UiAction;
use crate::activity::{self, one_line};
use crate::glance::{self, Glance};
use crate::motion::{self, Class, FrameCtx};
use crate::settings::Corner;
use crate::theme::{self, icon};

/// A window shape's presentation, from the smallest to the HUD.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tier {
    /// A tiny window: the state glyph, the timer and one word, centred.
    Micro,
    /// A short, wide window: one line with the state, the headline and the numbers.
    Ticker,
    /// A tall, narrow window: a state card in place of the header, then the panels.
    Strip,
    /// The whole app: header, panels, timeline and status bar.
    Full,
    /// HUD mode: the 380×64 capsule.
    HudCapsule,
    /// HUD mode, hovered: the capsule over the last tool calls.
    HudExpanded,
}

/// Windows narrower than this show the micro tier.
pub const MICRO_BELOW_W: f32 = 200.0;
/// Windows shorter than this show the micro tier (unless the ticker fits).
pub const MICRO_BELOW_H: f32 = 140.0;
/// Windows shorter than this and at least [`TICKER_MIN_W`] wide show the ticker.
pub const TICKER_BELOW_H: f32 = 120.0;
/// Narrowest ticker.
pub const TICKER_MIN_W: f32 = 500.0;
/// Windows narrower than this and at least [`STRIP_MIN_H`] tall show the strip.
pub const STRIP_BELOW_W: f32 = 420.0;
/// Shortest strip.
pub const STRIP_MIN_H: f32 = 600.0;
/// Width of the band around each tier threshold inside which the previous tier is kept: a window
/// enters a tier 10 px past the threshold and leaves it 10 px past it on the other side.
pub const TIER_HYSTERESIS: f32 = 20.0;

/// The HUD capsule's size (points).
pub const CAPSULE_SIZE: Vec2 = vec2(380.0, 64.0);
/// The capsule's width while Claude needs the user (room for the request).
pub const CAPSULE_NEEDS_W: f32 = 460.0;
/// The expanded HUD card's size.
pub const EXPANDED_SIZE: Vec2 = vec2(380.0, 260.0);
/// Gap between the HUD and the screen edges.
pub const HUD_MARGIN: f32 = 16.0;
/// How long the pointer rests on the capsule before it expands.
pub const EXPAND_AFTER: Duration = Duration::from_millis(400);
/// How long after the pointer left the expanded card collapses.
pub const COLLAPSE_AFTER: Duration = Duration::from_millis(1200);
/// Height of the strip's state card.
pub const STATE_CARD_H: f32 = 72.0;

/// HUD opacity while Claude works (unless the resting opacity is higher).
pub const WORKING_OPACITY: f32 = 0.80;
/// A finished turn shows at full opacity this long...
pub const DONE_BRIGHT: Duration = Duration::from_secs(10);
/// ...then eases to the resting opacity over this long.
pub const DONE_EASE: Duration = Duration::from_secs(2);

/// The HUD window's size while a dialog (the clear confirmation, the settings) is open in HUD
/// mode: room for the dialog, which a 64 px capsule would clip.
pub const DIALOG_SIZE: Vec2 = vec2(540.0, 520.0);
/// Below this opacity the card keeps a darker scrim behind its text, so text stays readable over
/// a light desktop; only a rim of [`SCRIM_INSET`] shows the resting opacity.
pub const SCRIM_OPACITY: f32 = 0.88;
/// Width of the see-through rim around the scrim.
const SCRIM_INSET: f32 = 5.0;

/// Tool rows in the expanded card.
const EXPANDED_ROWS: usize = 6;
/// Height of one tool row in the expanded card (they grow to [`ROW_MAX_H`] to fill it).
const ROW_H: f32 = 20.0;
/// Tallest tool row in the expanded card.
const ROW_MAX_H: f32 = 26.0;
/// Width of the capsule's drag grip.
const GRIP_W: f32 = 18.0;
/// Most recent tool calls searched for the shown session's rows.
pub(crate) const ROW_SEARCH: usize = 400;

/// The tier for a window `w`×`h` points large. `prev` is the tier shown last: near a threshold it
/// is kept (see [`TIER_HYSTERESIS`]). HUD mode always shows the capsule (or, `hud_expanded`, the
/// card); `lock_layout` keeps the full app otherwise.
pub fn choose_tier(
    w: f32,
    h: f32,
    prev: Option<Tier>,
    hud: bool,
    hud_expanded: bool,
    lock_layout: bool,
) -> Tier {
    if hud {
        return if hud_expanded {
            Tier::HudExpanded
        } else {
            Tier::HudCapsule
        };
    }
    if lock_layout {
        return Tier::Full;
    }
    let (w, h) = (finite_or_zero(w), finite_or_zero(h));
    // A tier's thresholds move 10 px in its favour when it is the one shown, 10 px against it
    // when another is: `below(x, t)` is "x < t", `at_least(x, t)` is "x >= t", both biased.
    let bias = |tier: Tier| match prev {
        None => 0.0,
        Some(p) if p == tier => TIER_HYSTERESIS / 2.0,
        Some(_) => -TIER_HYSTERESIS / 2.0,
    };
    let below = |tier: Tier, x: f32, t: f32| x < t + bias(tier);
    let at_least = |tier: Tier, x: f32, t: f32| x >= t - bias(tier);
    if below(Tier::Ticker, h, TICKER_BELOW_H) && at_least(Tier::Ticker, w, TICKER_MIN_W) {
        Tier::Ticker
    } else if below(Tier::Micro, w, MICRO_BELOW_W) || below(Tier::Micro, h, MICRO_BELOW_H) {
        Tier::Micro
    } else if below(Tier::Strip, w, STRIP_BELOW_W) && at_least(Tier::Strip, h, STRIP_MIN_H) {
        Tier::Strip
    } else {
        Tier::Full
    }
}

fn finite_or_zero(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

impl Tier {
    /// The HUD capsule or its expanded card.
    pub fn is_hud(self) -> bool {
        matches!(self, Tier::HudCapsule | Tier::HudExpanded)
    }
}

/// The HUD window's size for a state: the capsule (wider while Claude needs the user) or the
/// expanded card, never narrower than the capsule it grew from (so a pointer resting anywhere on
/// the capsule stays inside the card).
pub fn hud_size(kind: RunKind, expanded: bool) -> Vec2 {
    let capsule_w = if kind == RunKind::NeedsYou {
        CAPSULE_NEEDS_W
    } else {
        CAPSULE_SIZE.x
    };
    if expanded {
        vec2(capsule_w.max(EXPANDED_SIZE.x), EXPANDED_SIZE.y)
    } else {
        vec2(capsule_w, CAPSULE_SIZE.y)
    }
}

/// Where a HUD window `size` large sits in a monitor's work `area` (global coordinates, points)
/// docked at `corner`, with [`HUD_MARGIN`] from the edges. A bottom corner keeps the bottom
/// edge, so a growing card grows upwards; a right corner keeps the right edge. An area smaller
/// than the HUD keeps it at the area's top-left.
pub fn hud_position(corner: Corner, area: Rect, size: Vec2) -> Pos2 {
    let left = area.min.x + HUD_MARGIN;
    let top = area.min.y + HUD_MARGIN;
    let right = (area.max.x - HUD_MARGIN - size.x).max(area.min.x);
    let bottom = (area.max.y - HUD_MARGIN - size.y).max(area.min.y);
    match corner {
        Corner::TopLeft => pos2(left, top),
        Corner::TopRight => pos2(right, top),
        Corner::BottomLeft => pos2(left, bottom),
        Corner::BottomRight => pos2(right, bottom),
    }
}

/// True for the corners whose HUD grows upwards (see [`hud_position`]).
pub fn grows_up(corner: Corner) -> bool {
    matches!(corner, Corner::BottomLeft | Corner::BottomRight)
}

/// True for the corners whose HUD grows leftwards (see [`hud_position`]).
pub fn grows_left(corner: Corner) -> bool {
    matches!(corner, Corner::TopRight | Corner::BottomRight)
}

/// The monitor corner nearest to a window at `rect` (by its centre), for snapping the HUD after
/// a drag. `monitor` is the monitor's work area in the same (global) coordinates.
pub fn nearest_corner(rect: Rect, monitor: Rect) -> Corner {
    let c = rect.center();
    let m = monitor.center();
    match (c.x < m.x, c.y < m.y) {
        (true, true) => Corner::TopLeft,
        (false, true) => Corner::TopRight,
        (true, false) => Corner::BottomLeft,
        (false, false) => Corner::BottomRight,
    }
}

/// The HUD's opacity for a state (0..1): full while hovered, when Claude needs the user or
/// failed, and for [`DONE_BRIGHT`] after a turn finished (then easing to `resting` over
/// [`DONE_EASE`]); [`WORKING_OPACITY`] while it works; `resting` when idle. `since_done_ms` is
/// how long ago the turn finished (Done only).
pub fn hud_opacity(kind: RunKind, since_done_ms: u64, hovered: bool, resting: f32) -> f32 {
    let resting = if resting.is_finite() {
        resting.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if hovered {
        return 1.0;
    }
    match kind {
        RunKind::NeedsYou | RunKind::Error => 1.0,
        RunKind::Working | RunKind::Quiet => WORKING_OPACITY.max(resting),
        RunKind::Idle => resting,
        RunKind::Done => {
            let bright = duration_ms(DONE_BRIGHT);
            if since_done_ms < bright {
                return 1.0;
            }
            #[allow(clippy::cast_precision_loss)]
            let t = (since_done_ms - bright) as f32 / duration_ms(DONE_EASE) as f32;
            1.0 + (resting - 1.0) * motion::standard(t)
        }
    }
}

/// When [`hud_opacity`] next changes on its own, for the frame clock: the start of a finished
/// turn's fade, or `ZERO` (every frame) while it fades. `None` when it holds.
pub fn opacity_wake(kind: RunKind, since_done_ms: u64) -> Option<Duration> {
    if kind != RunKind::Done {
        return None;
    }
    let bright = duration_ms(DONE_BRIGHT);
    if since_done_ms < bright {
        Some(Duration::from_millis(bright - since_done_ms))
    } else if since_done_ms < bright + duration_ms(DONE_EASE) {
        Some(Duration::ZERO)
    } else {
        None
    }
}

fn duration_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// What a HUD tier's controls did this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HudOut {
    /// The drag grip was grabbed: the window should follow the pointer.
    pub drag_started: bool,
    /// "Open full window" was clicked: leave HUD mode.
    pub leave_hud: bool,
}

/// How the glance tiers are drawn on this window, beyond the [`Glance`] itself.
#[derive(Clone, Debug, Default)]
pub struct Look {
    /// The window is opaque (no per-pixel transparency): the card fills it edge to edge, with
    /// square corners, so no dark box shows around a rounded capsule.
    pub square: bool,
    /// The HUD is docked at a bottom corner and grows upwards: the expanded card keeps its
    /// capsule row at the bottom, under the pointer.
    pub grow_up: bool,
    /// Something the user should know that these tiers have no toast or status bar for ("Not
    /// connected", a warning raised in HUD mode), in its colour: a dot on the state glyph, and
    /// the text in the expanded card.
    pub alert: Option<(String, Color32)>,
    /// The attention glow frames the window: the card drops its own state ring.
    pub glow: bool,
}

// ---------------------------------------------------------------------------------------------
// Shared pieces

/// The screen-reader name of a tier's state area (the same as the header pill's).
fn state_label(g: &Glance) -> String {
    format!(
        "Claude state: {}. {}",
        glance::kind_words(g.view.kind),
        g.headline
    )
}

/// Makes `rect` the clickable state area: a button named "Claude state: ..." that acts like the
/// header pill (acknowledge a wait, jump to the running tool).
fn state_area(ui: &mut egui::Ui, rect: Rect, salt: &str, g: &Glance, fx: &mut FrameCtx) -> bool {
    let resp = ui.interact(
        rect,
        ui.scope_id().with(("glance_tier", salt)),
        Sense::click(),
    );
    let label = state_label(g);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    let hovered = resp.hovered();
    if resp.clicked() {
        fx.actions.push(UiAction::PillClicked);
    }
    hovered
}

/// Paints the state glyph of radius `r` at `center`, with its motion: the spinner turns at
/// 10 fps while Claude works, and "needs you" sends out its three rings. Asks for the frames.
fn glyph(painter: &egui::Painter, center: Pos2, r: f32, g: &Glance, fx: &mut FrameCtx) {
    let kind = g.shown_kind();
    let color = glance::state_color(kind);
    let spin = if fx.reduce_motion {
        0.0
    } else {
        // Only the fractional part matters; taking it first keeps f32 precision.
        #[allow(clippy::cast_possible_truncation)]
        let t = fx.time_s.fract() as f32;
        t
    };
    match kind {
        RunKind::Working if !fx.reduce_motion => {
            fx.clock.want_in(Duration::ZERO, Class::Indicator);
        }
        RunKind::NeedsYou if !fx.reduce_motion => {
            let age = Duration::from_millis(fx.now_ms.saturating_sub(g.view.since_ms));
            if let Some(phase) = motion::pulse_phase(age) {
                painter.circle_stroke(
                    center,
                    r + 1.0 + phase * r,
                    Stroke::new(1.5, theme::tint(color, 0.8 * (1.0 - phase))),
                );
                fx.clock.want_in(Duration::ZERO, Class::Arrival);
            }
        }
        _ => {}
    }
    theme::state_glyph(painter, center, r, glance::state_glyph(kind, spin), color);
}

/// [`glyph`], with the look's alert as a dot on its top-right.
fn glyph_with_alert(
    painter: &egui::Painter,
    center: Pos2,
    r: f32,
    g: &Glance,
    look: &Look,
    fx: &mut FrameCtx,
) {
    glyph(painter, center, r, g, fx);
    if let Some((_, color)) = &look.alert {
        let dot_r = (r * 0.38).clamp(2.5, 5.0);
        let at = center + vec2(r * 0.8, -r * 0.8);
        painter.circle_filled(at, dot_r + 1.5, theme::PANEL);
        painter.circle_filled(at, dot_r, *color);
    }
}

/// Asks for the next tick of a running timer.
fn tick(g: &Glance, fx: &mut FrameCtx) {
    if g.timer.is_some() && g.ticking {
        fx.clock.want_in(Duration::ZERO, Class::Ticker);
    }
}

/// The running timer's digits ("0:37" of "waiting 0:37"). A finished turn has none: its
/// headline already says how long it took.
fn timer_digits(g: &Glance) -> Option<String> {
    g.timer
        .as_deref()
        .map(|t| t.rsplit_once(' ').map_or(t, |(_, d)| d).to_owned())
}

/// The state in one or two words, capitalised ("Working", "Needs you").
fn state_word(kind: RunKind) -> String {
    let w = glance::kind_words(kind);
    let mut c = w.chars();
    c.next().map_or_else(String::new, |f| {
        f.to_uppercase().chain(c).collect::<String>()
    })
}

/// A state's colour for text: idle's decorative grey is too faint to read, so it reads in
/// [`theme::FAINT`].
fn state_ink(kind: RunKind) -> Color32 {
    if kind == RunKind::Idle {
        *theme::FAINT
    } else {
        glance::state_color(kind)
    }
}

/// The one word a tiny tier shows: the running tool's target or the request ("cargo test",
/// "Allow Bash?"), else the state.
fn micro_word(g: &Glance) -> String {
    match g.shown_kind() {
        RunKind::Working | RunKind::NeedsYou if !g.short.trim().is_empty() => g.short.clone(),
        kind => state_word(kind),
    }
}

/// The plan's running step, "Step 3/7".
fn step_caption(g: &Glance) -> Option<String> {
    g.plan
        .as_ref()
        .map(|(step, steps, _)| format!("Step {step}/{steps}"))
}

/// Paints the card behind a tier: the panel surface (at the HUD's opacity) with a faint ring in
/// the state's colour (none while the attention glow frames the window). Below
/// [`SCRIM_OPACITY`] the card keeps a darker scrim inside a see-through rim, so its text stays
/// readable over any desktop.
fn tier_card(
    painter: &egui::Painter,
    rect: Rect,
    rounding: f32,
    g: &Glance,
    look: &Look,
    opacity: f32,
) {
    if rect.width() < 2.0 || rect.height() < 2.0 {
        return;
    }
    let radius = |r: f32| {
        // Clamped to 0..=255 first, so the cast cannot truncate.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let v = r
            .min(rect.height() / 2.0)
            .min(rect.width() / 2.0)
            .clamp(0.0, 255.0) as u8;
        CornerRadius::same(v)
    };
    let rounding = if look.square { 0.0 } else { rounding };
    let opacity = if opacity.is_finite() {
        opacity.clamp(0.0, 1.0)
    } else {
        1.0
    };
    painter.rect_filled(
        rect,
        radius(rounding),
        theme::with_opacity(theme::PANEL, opacity),
    );
    let scrim = rect.shrink(SCRIM_INSET);
    if opacity < SCRIM_OPACITY && scrim.is_positive() {
        // Over the rim's fill, this alpha makes the scrim SCRIM_OPACITY in all.
        let a = (SCRIM_OPACITY - opacity) / (1.0 - opacity);
        painter.rect_filled(
            scrim,
            radius((rounding - SCRIM_INSET).max(0.0)),
            theme::with_opacity(theme::PANEL, a),
        );
    }
    if look.glow {
        return;
    }
    let color = glance::state_color(g.shown_kind());
    painter.rect_stroke(
        rect,
        radius(rounding),
        Stroke::new(1.0, theme::tint(color, 0.35 * opacity.max(0.6))),
        StrokeKind::Inside,
    );
}

/// The caption colour on a card at `opacity`: brighter while the card is see-through.
fn caption_ink(opacity: f32) -> Color32 {
    if opacity < 1.0 {
        *theme::DIM
    } else {
        *theme::FAINT
    }
}

/// Paints `text` on one line, cut with `…` to `max_w`, left-centred at (`x`, `cy`); returns its
/// width (0 when nothing fits).
fn text_at(
    painter: &egui::Painter,
    x: f32,
    cy: f32,
    text: &str,
    font: egui::FontId,
    color: Color32,
    max_w: f32,
) -> f32 {
    if max_w < 8.0 || text.is_empty() {
        return 0.0;
    }
    let gal = one_line(painter, text.to_owned(), font, color, max_w);
    let w = gal.size().x;
    painter.galley(pos2(x, cy - gal.size().y / 2.0), gal, color);
    w
}

/// Paints `text` right-aligned to `right`, centred on `cy`; returns its width.
fn text_right(
    painter: &egui::Painter,
    right: f32,
    cy: f32,
    text: &str,
    font: egui::FontId,
    color: Color32,
) -> f32 {
    let gal = painter.layout_no_wrap(text.to_owned(), font, color);
    let size = gal.size();
    painter.galley(pos2(right - size.x, cy - size.y / 2.0), gal, color);
    size.x
}

fn text_width(painter: &egui::Painter, text: &str, font: egui::FontId) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
        .size()
        .x
}

// ---------------------------------------------------------------------------------------------
// Micro

/// The micro tier: the state glyph (28 px), the timer (or how long a finished turn took) and one
/// word, centred in `rect`: stacked, or in one row when `rect` is wide and short. Parts that do
/// not fit are dropped, the word first.
pub fn micro_ui(ui: &mut egui::Ui, rect: Rect, g: &Glance, look: &Look, fx: &mut FrameCtx) {
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let hovered = state_area(ui, rect, "micro", g, fx);
    let painter = ui.painter_at(rect);
    let card = if look.square {
        rect
    } else {
        rect.shrink(4.0_f32.min(rect.width() / 4.0).min(rect.height() / 4.0))
    };
    tier_card(
        &painter,
        card,
        f32::from(theme::ROUNDING),
        g,
        look,
        fx.opacity,
    );
    if hovered && card.width() > 4.0 {
        painter.rect_stroke(
            card,
            CornerRadius::same(if look.square { 0 } else { theme::ROUNDING }),
            Stroke::new(1.0, theme::BORDER_STRONG),
            StrokeKind::Inside,
        );
    }
    let inner = card.shrink(6.0_f32.min(card.width() / 4.0).min(card.height() / 4.0));
    let glyph_d = 28.0_f32.min(inner.width()).min(inner.height());
    let digits = timer_digits(g).or_else(|| g.took_ms.map(glance::duration_words));
    let timer = digits.map(|t| painter.layout_no_wrap(t, theme::num(18.0), *theme::TEXT));
    let word = micro_word(g);
    if inner.width() > 2.5 * inner.height() {
        micro_row(&painter, inner, glyph_d, timer, &word, g, look, fx);
    } else {
        micro_stack(&painter, inner, glyph_d, timer, &word, g, look, fx);
    }
    tick(g, fx);
}

/// The micro tier's parts stacked and centred in `inner`.
#[allow(clippy::too_many_arguments)]
fn micro_stack(
    painter: &egui::Painter,
    inner: Rect,
    glyph_d: f32,
    timer: Option<std::sync::Arc<egui::Galley>>,
    word: &str,
    g: &Glance,
    look: &Look,
    fx: &mut FrameCtx,
) {
    const GAP: f32 = 4.0;
    let mut used = glyph_d;
    let timer_h = timer.as_ref().map_or(0.0, |t| t.size().y);
    let show_timer = timer.as_ref().is_some_and(|t| t.size().x <= inner.width())
        && used + GAP + timer_h <= inner.height();
    if show_timer {
        used += GAP + timer_h;
    }
    let word_h = theme::FONT_LABEL + 4.0;
    let show_word =
        !word.is_empty() && used + GAP + word_h <= inner.height() && inner.width() >= 24.0;
    if show_word {
        used += GAP + word_h;
    }
    let mut y = inner.center().y - used / 2.0;
    if glyph_d >= 6.0 {
        glyph_with_alert(
            painter,
            pos2(inner.center().x, y + glyph_d / 2.0),
            glyph_d / 2.0,
            g,
            look,
            fx,
        );
    }
    y += glyph_d;
    if let Some(t) = timer.filter(|_| show_timer) {
        y += GAP;
        let size = t.size();
        painter.galley(pos2(inner.center().x - size.x / 2.0, y), t, *theme::TEXT);
        y += size.y;
    }
    if show_word {
        y += GAP;
        let gal = one_line(
            painter,
            word.to_owned(),
            theme::label(),
            *theme::TEXT,
            inner.width(),
        );
        let size = gal.size();
        painter.galley(pos2(inner.center().x - size.x / 2.0, y), gal, *theme::TEXT);
    }
}

/// The micro tier's parts in one centred row (a wide, short window): glyph, timer, word.
#[allow(clippy::too_many_arguments)]
fn micro_row(
    painter: &egui::Painter,
    inner: Rect,
    glyph_d: f32,
    timer: Option<std::sync::Arc<egui::Galley>>,
    word: &str,
    g: &Glance,
    look: &Look,
    fx: &mut FrameCtx,
) {
    const GAP: f32 = 10.0;
    let glyph_d = glyph_d.min(22.0);
    let mut used = glyph_d;
    let timer_w = timer.as_ref().map_or(0.0, |t| t.size().x);
    let show_timer = timer.as_ref().is_some_and(|t| t.size().y <= inner.height())
        && used + GAP + timer_w <= inner.width();
    if show_timer {
        used += GAP + timer_w;
    }
    let room = inner.width() - used - GAP;
    let word_gal = (!word.is_empty() && room >= 24.0)
        .then(|| one_line(painter, word.to_owned(), theme::label(), *theme::TEXT, room));
    if let Some(w) = &word_gal {
        used += GAP + w.size().x;
    }
    let cy = inner.center().y;
    let mut x = inner.center().x - used / 2.0;
    if glyph_d >= 6.0 {
        glyph_with_alert(
            painter,
            pos2(x + glyph_d / 2.0, cy),
            glyph_d / 2.0,
            g,
            look,
            fx,
        );
    }
    x += glyph_d;
    if let Some(t) = timer.filter(|_| show_timer) {
        x += GAP;
        let size = t.size();
        painter.galley(pos2(x, cy - size.y / 2.0), t, *theme::TEXT);
        x += size.x;
    }
    if let Some(w) = word_gal {
        x += GAP;
        let size = w.size();
        painter.galley(pos2(x, cy - size.y / 2.0), w, *theme::TEXT);
    }
}

// ---------------------------------------------------------------------------------------------
// Ticker

/// The ticker tier: one line with the glyph, the state word (in its colour, left out when the
/// headline already says it: "Needs permission: ...", "Done in ..."), the headline
/// (ellipsised), and at the right the plan step, the cost and the timer. The numbers drop
/// first-to-last as the line narrows: step, cost, then timer. A taller ticker uses larger type.
pub fn ticker_ui(ui: &mut egui::Ui, rect: Rect, g: &Glance, look: &Look, fx: &mut FrameCtx) {
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let hovered = state_area(ui, rect, "ticker", g, fx);
    let painter = ui.painter_at(rect);
    let card = if look.square {
        rect
    } else {
        rect.shrink(4.0_f32.min(rect.height() / 4.0))
    };
    tier_card(
        &painter,
        card,
        f32::from(theme::ROUNDING),
        g,
        look,
        fx.opacity,
    );
    if hovered && card.height() > 4.0 {
        painter.rect_stroke(
            card,
            CornerRadius::same(if look.square { 0 } else { theme::ROUNDING }),
            Stroke::new(1.0, theme::BORDER_STRONG),
            StrokeKind::Inside,
        );
    }
    // Room to breathe: larger type once the line has the height for it.
    let big = card.height() >= 56.0;
    let (text_font, num, num_small, glyph_r, pad) = if big {
        (
            theme::heading(),
            theme::num(16.0),
            theme::num(13.0),
            12.0_f32,
            18.0,
        )
    } else {
        (
            theme::label(),
            theme::num(theme::FONT_NUM),
            theme::num(theme::FONT_NUM),
            9.0,
            theme::PAD,
        )
    };
    let cy = card.center().y;
    let r = glyph_r.min(card.height() / 2.0 - 2.0);
    let mut x = card.min.x + pad;
    if r >= 3.0 {
        glyph_with_alert(&painter, pos2(x + r, cy), r, g, look, fx);
        x += 2.0 * r + theme::GAP + if big { 4.0 } else { 0.0 };
    }
    let mut right = card.max.x - pad;
    let timer = timer_digits(g);
    let cost = g.cost.clone();
    let step = step_caption(g);
    let kind = g.shown_kind();
    let word = Some(state_word(kind)).filter(|w| !says_state(&g.headline, w));
    let word_w = word.as_deref().map_or(0.0, |w| {
        text_width(&painter, w, text_font.clone()) + theme::GAP
    });
    // Keep room for the state word and some headline; drop numbers that do not leave it.
    let min_left = x + word_w + 80.0;
    let step_font = if big {
        theme::small()
    } else {
        theme::caption()
    };
    for (text, font, color) in [
        (timer, num, *theme::TEXT),
        (cost, num_small, *theme::DIM),
        (step, step_font, *theme::FAINT),
    ] {
        let Some(t) = text else { continue };
        let w = text_width(&painter, &t, font.clone());
        if right - w >= min_left {
            text_right(&painter, right, cy, &t, font, color);
            right -= w + theme::GAP + 4.0;
        }
    }
    if let Some(word) = &word {
        let w = text_at(
            &painter,
            x,
            cy,
            word,
            text_font.clone(),
            state_ink(kind),
            right - x,
        );
        if w > 0.0 {
            x += w + theme::GAP;
        }
    }
    let ink = if g.settling {
        *theme::FAINT
    } else {
        *theme::TEXT
    };
    text_at(
        &painter,
        x,
        cy,
        &g.headline,
        text_font,
        ink,
        right - x - 4.0,
    );
    tick(g, fx);
}

/// True when `headline` starts with the state's first word ("Needs permission" for "Needs
/// you", "Done in 4s" for "Done"): the state word would only repeat it.
fn says_state(headline: &str, state_word: &str) -> bool {
    let first = |s: &str| {
        s.split(|c: char| !c.is_alphanumeric())
            .next()
            .unwrap_or("")
            .to_lowercase()
    };
    let w = first(state_word);
    !w.is_empty() && first(headline) == w
}

// ---------------------------------------------------------------------------------------------
// Strip

/// The line under the strip card's pill: what the headline adds to the pill's short text ("10
/// tools" under "Done in 4s"), the detail when the headline only repeats the pill, else the
/// headline. `None` when there is nothing new to say.
fn card_line(g: &Glance) -> Option<String> {
    let rest = g
        .headline
        .strip_prefix(g.short.as_str())
        .map(|r| r.trim_start_matches([' ', '\u{b7}']).trim_end());
    match rest {
        Some("") => g
            .detail
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty() && *d != g.short)
            .map(str::to_owned),
        Some(r) => Some(r.to_owned()),
        None => Some(g.headline.clone()),
    }
}

/// The strip's state card at the top of `rect` (in place of the header): the state pill with the
/// plan caption beside it, then what the headline adds to the pill ([`card_line`]) wrapped on up
/// to two lines. Returns the height it took ([`STATE_CARD_H`], or only the pill row's when there
/// is no second line; less in a shorter rect).
///
/// With `picker` (the model and the session filter) and room for it, a two-letter session
/// picker sits left of the gear: the strip has no header, and it is the only way to switch.
pub fn state_card(
    ui: &mut egui::Ui,
    rect: Rect,
    g: &Glance,
    fx: &mut FrameCtx,
    picker: Option<(
        &[crate::header::PickChat],
        &mut Option<glassbox_core::event::SessionKey>,
    )>,
) -> f32 {
    let line = card_line(g);
    let full_h = if line.is_some() {
        STATE_CARD_H
    } else {
        theme::PILL_H.max(theme::CONTROL_H) + 12.0
    };
    let h = full_h.min(rect.height()).max(0.0);
    let card = Rect::from_min_size(rect.min, vec2(rect.width(), h));
    if card.width() < 24.0 || card.height() < theme::PILL_H {
        return h;
    }
    theme::card(ui.painter(), card, fx.opacity);
    let inner = card.shrink2(vec2(theme::PAD, 6.0));
    let painter = ui.painter_at(card);
    // Settings at the right of the pill row: the header (and its menu) is not shown in the strip.
    let gear = Rect::from_min_size(
        pos2(inner.max.x - (theme::CONTROL_H + 2.0), inner.min.y),
        vec2(theme::CONTROL_H + 2.0, theme::CONTROL_H),
    );
    let show_gear = inner.width() >= 200.0;
    let picker_w = crate::header::MONOGRAM_PICKER_W;
    let picker = picker.filter(|(chats, _)| !chats.is_empty() && inner.width() >= 260.0);
    let right_edge = match (&picker, show_gear) {
        (Some(_), true) => gear.min.x - theme::GAP - picker_w,
        (Some(_), false) => inner.max.x - picker_w,
        (None, true) => gear.min.x,
        (None, false) => inner.max.x + theme::GAP,
    };
    let pill_max = (right_edge - theme::GAP - inner.min.x).max(0.0);
    if let Some((chats, filter)) = picker {
        let at = pos2(right_edge, inner.min.y + theme::CONTROL_H / 2.0);
        crate::header::session_picker(ui, chats, filter, at, picker_w, false);
    }
    let pill_w = glance::pill_width(&painter, g, true)
        .max(glance::MIN_PILL_W)
        .min(pill_max)
        .max(0.0);
    let pill = Rect::from_min_size(inner.min, vec2(pill_w, theme::PILL_H));
    if pill_w >= 14.0 {
        let resp = glance::paint_pill(ui, pill, g, fx, true);
        if resp.clicked() {
            fx.actions.push(UiAction::PillClicked);
        }
    }
    if show_gear {
        let clicked = ui
            .scope_builder(UiBuilder::new().max_rect(gear), |ui| {
                theme::icon_button(ui, icon::GEAR_SIX, false, true, "Settings").clicked()
            })
            .inner;
        if clicked {
            fx.actions.push(UiAction::ToggleAbout);
        }
    }
    // The plan step between the pill and the gear.
    if let Some((step, steps, doing)) = &g.plan {
        let x = pill.max.x + theme::GAP;
        let text = format!("Step {step}/{steps} \u{b7} {doing}");
        text_at(
            &painter,
            x,
            pill.center().y,
            &text,
            theme::caption(),
            *theme::FAINT,
            pill_max - (x - inner.min.x),
        );
    }
    // The second line, on up to two lines.
    let top = pill.max.y + 4.0;
    let room = inner.max.y - top;
    if let Some(line) = line.filter(|_| room >= 12.0) {
        let mut job = LayoutJob::simple(
            line,
            theme::small(),
            if g.settling {
                *theme::FAINT
            } else {
                *theme::TEXT
            },
            inner.width(),
        );
        job.wrap = TextWrapping {
            max_width: inner.width().max(1.0),
            max_rows: if room >= 28.0 { 2 } else { 1 },
            break_anywhere: true,
            overflow_character: Some('\u{2026}'),
        };
        let gal = painter.layout_job(job);
        painter.galley(pos2(inner.min.x, top), gal, *theme::TEXT);
    }
    h
}

// ---------------------------------------------------------------------------------------------
// HUD capsule and card

/// The HUD capsule filling `rect` (380×64, or 460 wide while Claude needs the user): a 6-dot drag
/// grip at the left edge, the 18 px state glyph, the headline over a caption (plan step or
/// project), and the timer over the cost at the right.
pub fn capsule_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    g: &Glance,
    look: &Look,
    fx: &mut FrameCtx,
) -> HudOut {
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return HudOut::default();
    }
    let painter = ui.painter_at(rect);
    tier_card(&painter, rect, rect.height() / 2.0, g, look, fx.opacity);
    capsule_row(ui, rect, g, look, fx, false)
}

/// The capsule's content in `rect` (no card behind it). The expanded card's row also has an
/// "Open full window" button at its right.
fn capsule_row(
    ui: &mut egui::Ui,
    rect: Rect,
    g: &Glance,
    look: &Look,
    fx: &mut FrameCtx,
    expanded: bool,
) -> HudOut {
    let mut out = HudOut::default();
    let painter = ui.painter_at(rect);
    let cy = rect.center().y;
    // The grip: drag to move the HUD (it snaps to the nearest corner when let go).
    let grip = Rect::from_min_max(
        rect.min + vec2(4.0, 0.0),
        pos2((rect.min.x + 4.0 + GRIP_W).min(rect.max.x), rect.max.y),
    );
    let grip_resp = ui.interact(grip, ui.scope_id().with("hud_grip"), Sense::drag());
    grip_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Move HUD"));
    if grip_resp.hovered() || grip_resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
    out.drag_started = grip_resp.drag_started();
    painter.text(
        grip.center(),
        egui::Align2::CENTER_CENTER,
        icon::DOTS_SIX_VERTICAL,
        theme::icon_font(),
        if grip_resp.hovered() {
            *theme::TEXT
        } else {
            *theme::DIM
        },
    );
    let mut body = Rect::from_min_max(pos2(grip.max.x, rect.min.y), rect.max);
    // "Open full window" at the right of the expanded card's row.
    let leave_w = theme::CONTROL_H + 2.0;
    if expanded && body.width() >= 200.0 && rect.height() >= theme::CONTROL_H {
        let button = Rect::from_center_size(
            pos2(body.max.x - 12.0 - leave_w / 2.0, cy),
            vec2(leave_w, theme::CONTROL_H),
        );
        let clicked = ui
            .scope_builder(UiBuilder::new().max_rect(button), |ui| {
                theme::icon_button(
                    ui,
                    icon::CORNERS_OUT,
                    false,
                    true,
                    "Open full window (Ctrl+Alt+H)",
                )
                .clicked()
            })
            .inner;
        out.leave_hud = clicked;
        body.max.x = button.min.x - 2.0;
    }
    state_area(ui, body, "capsule", g, fx);
    let r = 9.0_f32.min(rect.height() / 2.0 - 3.0);
    let mut x = body.min.x + 4.0;
    if r >= 3.0 {
        glyph_with_alert(&painter, pos2(x + r, cy), r, g, look, fx);
        x += 2.0 * r + 10.0;
    }
    // Numbers at the right: the timer over the cost.
    let mut right = body.max.x - if expanded { 6.0 } else { 16.0 };
    let timer = timer_digits(g);
    let two_rows = rect.height() >= 44.0;
    let row_dy = if two_rows { 9.0 } else { 0.0 };
    let mut nums_w = 0.0_f32;
    let has_cost = g.cost.is_some() && two_rows;
    if let Some(t) = &timer {
        let y = if has_cost { cy - row_dy } else { cy };
        nums_w = nums_w.max(text_right(
            &painter,
            right,
            y,
            t,
            theme::num(14.0),
            *theme::TEXT,
        ));
    }
    if let Some(c) = g.cost.as_deref().filter(|_| has_cost || timer.is_none()) {
        let y = if timer.is_some() { cy + row_dy } else { cy };
        nums_w = nums_w.max(text_right(
            &painter,
            right,
            y,
            c,
            theme::num(11.0),
            *theme::DIM,
        ));
    }
    if nums_w > 0.0 {
        right -= nums_w + 12.0;
    }
    // The headline over its caption.
    let avail = right - x;
    let ink = if g.settling {
        *theme::FAINT
    } else {
        *theme::TEXT
    };
    let caption = match (&g.plan, g.project.is_empty()) {
        (Some((step, steps, doing)), _) => Some(format!("Step {step}/{steps} \u{b7} {doing}")),
        (None, false) => Some(g.project.clone()),
        (None, true) => None,
    };
    match caption.filter(|_| two_rows) {
        Some(c) => {
            text_at(
                &painter,
                x,
                cy - 8.0,
                &g.headline,
                theme::label(),
                ink,
                avail,
            );
            text_at(
                &painter,
                x,
                cy + 9.0,
                &c,
                theme::caption(),
                caption_ink(fx.opacity),
                avail,
            );
        }
        None => {
            text_at(&painter, x, cy, &g.headline, theme::label(), ink, avail);
        }
    }
    tick(g, fx);
    out
}

/// The expanded HUD card filling `rect` (380×260, wider when the capsule is): the capsule row,
/// the research running now (`research`, as [`crate::research_panel::ResearchView::hud_line`]
/// gives it: its line, or its counts when the capsule already names the step; a page's site as
/// a pill), the last tool calls of the shown session (read-only), and the pending request
/// (needs you), the error, the look's alert, or the turn's files and diffstat (done). Docked at
/// a bottom corner (`look.grow_up`) the capsule row is at the bottom, where the capsule was.
pub fn expanded_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    view: &Model,
    g: &Glance,
    research: Option<&crate::research_panel::HudResearch>,
    look: &Look,
    fx: &mut FrameCtx,
) -> HudOut {
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return HudOut::default();
    }
    let painter = ui.painter_at(rect);
    tier_card(
        &painter,
        rect,
        f32::from(theme::ROUNDING) + 6.0,
        g,
        look,
        fx.opacity,
    );
    let head_h = CAPSULE_SIZE.y.min(rect.height());
    let head = if look.grow_up {
        Rect::from_min_max(pos2(rect.min.x, rect.max.y - head_h), rect.max)
    } else {
        Rect::from_min_size(rect.min, vec2(rect.width(), head_h))
    };
    let out = capsule_row(ui, head, g, look, fx, true);
    if rect.height() < head.height() + ROW_H {
        return out;
    }
    let (x0, x1) = (rect.min.x + theme::PAD + 4.0, rect.max.x - theme::PAD - 4.0);
    // The hairline between the capsule row and the rest.
    let line_y = if look.grow_up { head.min.y } else { head.max.y };
    theme::hairline_below(
        &painter,
        Rect::from_min_max(pos2(x0, line_y - 1.0), pos2(x1, line_y)),
        fx.opacity,
    );
    // The space for the rows and the footer, on the far side of the capsule row.
    let space = if look.grow_up {
        Rect::from_min_max(
            pos2(x0, rect.min.y + theme::PAD),
            pos2(x1, head.min.y - 6.0),
        )
    } else {
        Rect::from_min_max(
            pos2(x0, head.max.y + 6.0),
            pos2(x1, rect.max.y - theme::PAD),
        )
    };
    if space.height() < ROW_H {
        return out;
    }

    // The footer: what needs the user, what failed, the alert, or the receipt.
    let footer = footer_line(view, g, look);
    let footer_h = match &footer {
        Some(Footer::Note { .. }) => 40.0,
        Some(Footer::Receipt { .. }) => 24.0,
        None => 0.0,
    };
    // The research line takes a row of its own when there is room for a tool row besides.
    let research = research.filter(|_| space.height() - footer_h >= 2.0 * ROW_H);
    let research_h = if research.is_some() { ROW_MAX_H } else { 0.0 };
    // Whole rows only, as tall as the space allows (up to ROW_MAX_H).
    let rows_room = (space.height() - footer_h - research_h).max(0.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fit = (rows_room / ROW_H).floor().max(0.0) as usize;
    let calls = recent_calls(view, g, fit.min(EXPANDED_ROWS));
    let n = calls.len().max(1);
    #[allow(clippy::cast_precision_loss)]
    let row_h = (rows_room / n as f32).clamp(ROW_H, ROW_MAX_H);
    #[allow(clippy::cast_precision_loss)]
    let rows_h = if fit == 0 { 0.0 } else { row_h * n as f32 };
    // The block (research, rows, then the footer) sits against the capsule row.
    let block_h = (research_h + rows_h + footer_h).min(space.height());
    let top = if look.grow_up {
        space.max.y - block_h
    } else {
        space.min.y
    };
    if let Some(line) = research {
        let r = Rect::from_min_size(pos2(x0, top), vec2(space.width(), research_h));
        research_row(&painter, r, line, fx);
    }
    let rows_rect = Rect::from_min_size(pos2(x0, top + research_h), vec2(space.width(), rows_h));
    if fit > 0 {
        tool_rows(&painter, rows_rect, row_h, &calls, fx);
    }
    if let Some(f) = footer {
        let r = Rect::from_min_size(
            pos2(x0, rows_rect.max.y),
            vec2(space.width(), footer_h.min(space.max.y - rows_rect.max.y)),
        );
        paint_footer(&painter, r, &f, fx.opacity);
    }
    out
}

/// The research running now, on a tinted line: a spinner, then its line ("Searching
/// "egui viewports"…" or "So far: 2 searches · 1 page"), or its verb and the site's pill
/// ("Reading [docs.rs]").
fn research_row(
    painter: &egui::Painter,
    rect: Rect,
    line: &crate::research_panel::HudResearch,
    fx: &mut FrameCtx,
) {
    let r = rect.shrink2(vec2(0.0, 2.0));
    painter.rect_filled(
        r.expand2(vec2(6.0, 0.0)),
        egui::CornerRadius::same(6),
        theme::tint(theme::INFO, theme::TINT_CHIP),
    );
    let cy = r.center().y;
    let time_s = if fx.reduce_motion { 0.0 } else { fx.time_s };
    activity::paint_spinner(
        painter,
        pos2(r.min.x + 6.0, cy),
        5.0,
        time_s,
        *theme::ACCENT,
    );
    if !fx.reduce_motion {
        fx.clock.want_in(Duration::ZERO, Class::Indicator);
    }
    painter.text(
        pos2(r.min.x + 20.0, cy),
        egui::Align2::LEFT_CENTER,
        theme::icon::BINOCULARS,
        egui::FontId::proportional(13.0),
        *theme::INFO,
    );
    let x = r.min.x + 38.0;
    let room = r.width() - 40.0;
    let w = text_at(
        painter,
        x,
        cy,
        &line.text,
        theme::small(),
        *theme::TEXT,
        room,
    );
    if let Some(site) = &line.site
        && let Some(pill) =
            crate::research_panel::site_pill(painter, site, theme::caption(), room - w - 6.0)
    {
        crate::research_panel::paint_site_pill(
            painter,
            pos2(x + w + 6.0, cy),
            site,
            pill,
            line.icon,
            *theme::TEXT,
        );
    }
}

/// The newest `n` tool calls of the glance's session, oldest first.
pub(crate) fn recent_calls<'a>(view: &'a Model, g: &Glance, n: usize) -> Vec<&'a ToolCall> {
    let mut calls: Vec<_> = view
        .tool_calls()
        .iter()
        .rev()
        .take(ROW_SEARCH)
        .filter(|t| t.session == g.view.session)
        .take(n)
        .collect();
    calls.reverse();
    calls
}

/// The tool calls in `rect`, newest at the bottom, `row_h` apart: icon, name, summary, and their
/// status (spinner, duration, or a cross and the duration when they failed).
pub(crate) fn tool_rows(
    painter: &egui::Painter,
    rect: Rect,
    row_h: f32,
    calls: &[&ToolCall],
    fx: &mut FrameCtx,
) {
    if calls.is_empty() {
        text_at(
            painter,
            rect.min.x,
            rect.min.y + ROW_H / 2.0,
            "No tool calls yet",
            theme::small(),
            *theme::FAINT,
            rect.width(),
        );
        return;
    }
    let mut spinning = false;
    for (i, t) in calls.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let cy = rect.min.y + row_h * (i as f32 + 0.5);
        let look = activity::tool_look(&t.tool);
        painter.text(
            pos2(rect.min.x + 7.0, cy),
            egui::Align2::CENTER_CENTER,
            look.icon,
            egui::FontId::proportional(13.0),
            look.color,
        );
        let x = rect.min.x + 20.0;
        // Status at the right.
        let mut right = rect.max.x;
        let running = t.is_running(fx.now_ms);
        let failed = t.ok == Some(false);
        if running {
            let time_s = if fx.reduce_motion { 0.0 } else { fx.time_s };
            activity::paint_spinner(painter, pos2(right - 6.0, cy), 5.0, time_s, *theme::ACCENT);
            spinning = true;
            right -= 18.0;
        } else {
            if let Some(ms) = t.duration_ms {
                let w = text_right(
                    painter,
                    right,
                    cy,
                    &activity::compact_duration(ms),
                    theme::num(11.0),
                    *theme::FAINT,
                );
                right -= w + 6.0;
            }
            if failed {
                activity::paint_cross(painter, pos2(right - 5.0, cy), *theme::ERR);
                right -= 16.0;
            }
        }
        // An MCP name gives up its server before its tool; a path keeps its file name.
        let name_room = (right - x).min(120.0);
        let name = activity::fit_tool_name(painter, &look.name, &theme::small(), name_room);
        let name_w = text_at(
            painter,
            x,
            cy,
            &name,
            theme::small(),
            if failed { *theme::ERR } else { *theme::TEXT },
            name_room,
        );
        let sx = x + name_w + 6.0;
        let summary_room = right - sx - 4.0;
        let summary = activity::fit_summary(
            painter,
            &t.tool,
            t.summary.lines().next().unwrap_or(""),
            &theme::small(),
            summary_room,
        );
        text_at(
            painter,
            sx,
            cy,
            &summary,
            theme::small(),
            *theme::DIM,
            summary_room,
        );
    }
    if spinning && !fx.reduce_motion {
        fx.clock.want_in(Duration::ZERO, Class::Indicator);
    }
}

/// The expanded card's last line.
enum Footer {
    /// The pending request (needs you), the error or an alert, in its colour.
    Note { text: String, color: Color32 },
    /// A finished turn's files and diffstat ("7 files +214 −38"): the capsule row above already
    /// says how long it took and what it cost.
    Receipt {
        files: usize,
        diff: Option<(u32, u32)>,
    },
}

fn footer_line(view: &Model, g: &Glance, look: &Look) -> Option<Footer> {
    let kind = g.shown_kind();
    match kind {
        RunKind::NeedsYou | RunKind::Error => {
            let text = g.detail.clone().unwrap_or_else(|| g.headline.clone());
            return Some(Footer::Note {
                text,
                color: glance::state_color(kind),
            });
        }
        _ => {}
    }
    if let Some((text, color)) = &look.alert {
        return Some(Footer::Note {
            text: text.clone(),
            color: *color,
        });
    }
    if kind != RunKind::Done {
        return None;
    }
    let turn = view.current_turn(&g.view.session)?;
    let files = turn.files.len();
    let (a, r) = turn.files.iter().fold((0u32, 0u32), |(a, r), f| {
        (a.saturating_add(f.1), r.saturating_add(f.2))
    });
    let diff = (a > 0 || r > 0).then_some((a, r));
    (files > 0 || diff.is_some()).then_some(Footer::Receipt { files, diff })
}

fn paint_footer(painter: &egui::Painter, rect: Rect, f: &Footer, opacity: f32) {
    if rect.height() < 8.0 {
        return;
    }
    match f {
        Footer::Note { text, color } => {
            // A rail in the note's colour, then the text on up to two lines.
            let rail =
                Rect::from_min_size(rect.min + vec2(0.0, 4.0), vec2(2.0, rect.height() - 8.0));
            painter.rect_filled(rail, CornerRadius::same(1), *color);
            let width = (rect.width() - 10.0).max(1.0);
            let mut job = LayoutJob::simple(text.clone(), theme::small(), *theme::TEXT, width);
            job.wrap = TextWrapping {
                max_width: width,
                max_rows: 2,
                break_anywhere: true,
                overflow_character: Some('\u{2026}'),
            };
            let gal = painter.layout_job(job);
            let y = rect.center().y - gal.size().y / 2.0;
            painter.galley(pos2(rect.min.x + 10.0, y), gal, *theme::TEXT);
        }
        Footer::Receipt { files, diff } => {
            theme::hairline_below(
                painter,
                Rect::from_min_max(
                    rect.min - vec2(0.0, 1.0),
                    pos2(rect.max.x, rect.min.y + 1.0),
                ),
                opacity,
            );
            let cy = rect.center().y + 1.0;
            let text = match files {
                0 => String::new(),
                1 => "1 file".to_owned(),
                n => format!("{n} files"),
            };
            let mut x = rect.min.x;
            if !text.is_empty() {
                let w = text_at(
                    painter,
                    x,
                    cy,
                    &format!("{}  {text}", icon::RECEIPT),
                    theme::small(),
                    *theme::DIM,
                    rect.width(),
                );
                x += w + 8.0;
            }
            if let Some((a, r)) = *diff {
                let w = text_width(painter, &format!("+{a} \u{2212}{r}"), theme::num(11.0));
                if x + w <= rect.max.x {
                    theme::diffstat(painter, pos2(x, cy), a, r, false);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_card_line_does_not_repeat_the_pill() {
        let mut g = glance::build(&Model::default(), None, 0);
        // "Listening" twice: nothing to add.
        assert_eq!(g.headline, g.short);
        assert_eq!(card_line(&g), None);
        g.detail = Some("waiting for hooks".into());
        assert_eq!(card_line(&g).as_deref(), Some("waiting for hooks"));
        g.detail = None;
        g.short = "Done in 4s".into();
        g.headline = "Done in 4s \u{b7} 10 tools".into();
        assert_eq!(card_line(&g).as_deref(), Some("10 tools"));
        // The pill cuts the command short; the headline says the whole of it.
        g.short = "npm run dev".into();
        g.headline = "Running npm run dev".into();
        assert_eq!(card_line(&g).as_deref(), Some("Running npm run dev"));
    }

    #[test]
    fn tiers_by_size() {
        let t = |w: f32, h: f32| choose_tier(w, h, None, false, false, false);
        assert_eq!(t(120.0, 80.0), Tier::Micro);
        assert_eq!(t(180.0, 120.0), Tier::Micro);
        assert_eq!(t(1600.0, 130.0), Tier::Micro, "short but not ticker-short");
        assert_eq!(t(900.0, 90.0), Tier::Ticker);
        assert_eq!(t(499.0, 90.0), Tier::Micro, "too narrow for a ticker");
        assert_eq!(t(360.0, 900.0), Tier::Strip);
        assert_eq!(t(419.0, 600.0), Tier::Strip);
        assert_eq!(t(420.0, 900.0), Tier::Full);
        assert_eq!(t(360.0, 599.0), Tier::Full);
        assert_eq!(t(320.0, 240.0), Tier::Full);
        assert_eq!(t(1440.0, 900.0), Tier::Full);
        assert_eq!(t(2.0, 900.0), Tier::Micro);
        assert_eq!(
            t(f32::NAN, 900.0),
            Tier::Micro,
            "degenerate sizes never panic"
        );
        // HUD wins over every size; a locked layout keeps the full app.
        assert_eq!(
            choose_tier(120.0, 80.0, None, true, false, false),
            Tier::HudCapsule
        );
        assert_eq!(
            choose_tier(1440.0, 900.0, None, true, true, true),
            Tier::HudExpanded
        );
        assert_eq!(
            choose_tier(120.0, 80.0, None, false, false, true),
            Tier::Full
        );
        assert_eq!(
            choose_tier(360.0, 900.0, None, false, true, true),
            Tier::Full
        );
    }

    #[test]
    fn tier_hysteresis_holds_ten_px_each_side() {
        let t = |w: f32, h: f32, prev: Tier| choose_tier(w, h, Some(prev), false, false, false);
        // Width 200: micro is kept up to 210, entered below 190.
        assert_eq!(t(205.0, 500.0, Tier::Micro), Tier::Micro);
        assert_eq!(t(211.0, 500.0, Tier::Micro), Tier::Full);
        assert_eq!(t(195.0, 500.0, Tier::Full), Tier::Full);
        assert_eq!(t(189.0, 500.0, Tier::Full), Tier::Micro);
        // Height 140.
        assert_eq!(t(400.0, 145.0, Tier::Micro), Tier::Micro);
        assert_eq!(t(400.0, 151.0, Tier::Micro), Tier::Full);
        assert_eq!(t(400.0, 135.0, Tier::Full), Tier::Full);
        assert_eq!(t(400.0, 129.0, Tier::Full), Tier::Micro);
        // Height 120 (the ticker).
        assert_eq!(t(900.0, 125.0, Tier::Ticker), Tier::Ticker);
        assert_eq!(
            t(900.0, 131.0, Tier::Ticker),
            Tier::Full,
            "straight past micro"
        );
        assert_eq!(t(900.0, 115.0, Tier::Micro), Tier::Micro);
        assert_eq!(t(900.0, 109.0, Tier::Micro), Tier::Ticker);
        // Width 420 (the strip).
        assert_eq!(t(425.0, 900.0, Tier::Strip), Tier::Strip);
        assert_eq!(t(431.0, 900.0, Tier::Strip), Tier::Full);
        assert_eq!(t(415.0, 900.0, Tier::Full), Tier::Full);
        assert_eq!(t(409.0, 900.0, Tier::Full), Tier::Strip);
        // A HUD tier as `prev` biases nothing it does not name.
        assert_eq!(t(360.0, 900.0, Tier::HudCapsule), Tier::Strip);
    }

    #[test]
    fn opacity_follows_the_state() {
        let rest = 0.55;
        let o = |kind, since, hovered| hud_opacity(kind, since, hovered, rest);
        assert!((o(RunKind::Working, 0, false) - WORKING_OPACITY).abs() < 1e-6);
        assert!((o(RunKind::Idle, 0, false) - rest).abs() < 1e-6);
        assert!((o(RunKind::NeedsYou, 0, false) - 1.0).abs() < 1e-6);
        assert!((o(RunKind::Error, 0, false) - 1.0).abs() < 1e-6);
        assert!((o(RunKind::Idle, 0, true) - 1.0).abs() < 1e-6, "hover");
        // Done: bright for 10 s, then eases to resting over 2 s.
        assert!((o(RunKind::Done, 9_999, false) - 1.0).abs() < 1e-6);
        let mid = o(RunKind::Done, 11_000, false);
        assert!(mid < 1.0 && mid > rest, "{mid}");
        assert!((mid - (1.0 + rest) / 2.0).abs() < 1e-3, "half way: {mid}");
        assert!((o(RunKind::Done, 12_000, false) - rest).abs() < 1e-6);
        assert!((o(RunKind::Done, 60_000, false) - rest).abs() < 1e-6);
        // A resting opacity above the working one is not lowered while working.
        assert!((hud_opacity(RunKind::Working, 0, false, 0.9) - 0.9).abs() < 1e-6);
        assert!((hud_opacity(RunKind::Idle, 0, false, f32::NAN) - 1.0).abs() < 1e-6);
        // The frames the fade needs.
        assert_eq!(
            opacity_wake(RunKind::Done, 4_000),
            Some(Duration::from_secs(6))
        );
        assert_eq!(opacity_wake(RunKind::Done, 11_000), Some(Duration::ZERO));
        assert_eq!(opacity_wake(RunKind::Done, 12_000), None);
        assert_eq!(opacity_wake(RunKind::Working, 0), None);
        // Quantized to 5% steps for the window.
        assert_eq!(
            crate::window_alpha::quantize(o(RunKind::Idle, 0, false)),
            140
        );
        assert_eq!(
            crate::window_alpha::quantize(o(RunKind::Working, 0, false)),
            204
        );
    }

    #[test]
    fn corners_snap_and_place() {
        let monitor = Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0));
        let at = |x: f32, y: f32| Rect::from_min_size(pos2(x, y), CAPSULE_SIZE);
        assert_eq!(nearest_corner(at(10.0, 10.0), monitor), Corner::TopLeft);
        assert_eq!(nearest_corner(at(1500.0, 40.0), monitor), Corner::TopRight);
        assert_eq!(
            nearest_corner(at(100.0, 900.0), monitor),
            Corner::BottomLeft
        );
        assert_eq!(
            nearest_corner(at(1400.0, 700.0), monitor),
            Corner::BottomRight
        );
        // By the centre: a capsule straddling the middle goes where most of it is.
        assert_eq!(nearest_corner(at(900.0, 10.0), monitor), Corner::TopRight);
        assert_eq!(nearest_corner(at(700.0, 10.0), monitor), Corner::TopLeft);
        assert_eq!(
            hud_position(Corner::TopRight, monitor, CAPSULE_SIZE),
            pos2(1920.0 - 16.0 - 380.0, 16.0)
        );
        assert_eq!(
            hud_position(Corner::BottomLeft, monitor, EXPANDED_SIZE),
            pos2(16.0, 1080.0 - 16.0 - 260.0)
        );
        // Expanding at a bottom corner moves the window up; at a top corner it stays.
        let collapsed = hud_position(Corner::BottomRight, monitor, CAPSULE_SIZE);
        let expanded = hud_position(Corner::BottomRight, monitor, EXPANDED_SIZE);
        assert!(expanded.y < collapsed.y && (expanded.x - collapsed.x).abs() < 1e-3);
        assert_eq!(
            hud_position(Corner::TopLeft, monitor, EXPANDED_SIZE),
            hud_position(Corner::TopLeft, monitor, CAPSULE_SIZE)
        );
        assert!(grows_up(Corner::BottomLeft) && !grows_up(Corner::TopRight));
        assert!(grows_left(Corner::TopRight) && !grows_left(Corner::BottomLeft));
        // An area smaller than the HUD keeps it on screen at the area's origin.
        let small = Rect::from_min_size(pos2(50.0, 20.0), vec2(100.0, 50.0));
        assert_eq!(
            hud_position(Corner::BottomRight, small, CAPSULE_SIZE),
            pos2(50.0, 20.0)
        );
        // A second monitor to the right (and a work area above a taskbar): corners are its own.
        let second = Rect::from_min_size(pos2(1920.0, 0.0), vec2(2560.0, 1392.0));
        assert_eq!(
            hud_position(Corner::BottomLeft, second, CAPSULE_SIZE),
            pos2(1920.0 + 16.0, 1392.0 - 16.0 - 64.0)
        );
        assert_eq!(
            nearest_corner(at(1950.0, 1200.0), second),
            Corner::BottomLeft,
            "on the second monitor's left half"
        );
        assert_eq!(nearest_corner(at(4000.0, 30.0), second), Corner::TopRight);
        // The expanded card is never narrower than the capsule it grew from.
        assert_eq!(hud_size(RunKind::NeedsYou, false).x, CAPSULE_NEEDS_W);
        assert_eq!(hud_size(RunKind::Working, false), CAPSULE_SIZE);
        assert_eq!(hud_size(RunKind::Done, true), EXPANDED_SIZE);
        assert_eq!(
            hud_size(RunKind::NeedsYou, true),
            vec2(CAPSULE_NEEDS_W, EXPANDED_SIZE.y)
        );
        // A pointer on the left of the NeedsYou capsule at the top-right corner stays inside
        // the card it expands into.
        let capsule = hud_size(RunKind::NeedsYou, false);
        let card = hud_size(RunKind::NeedsYou, true);
        let pointer = hud_position(Corner::TopRight, monitor, capsule) + vec2(20.0, 32.0);
        let card_rect = Rect::from_min_size(hud_position(Corner::TopRight, monitor, card), card);
        assert!(card_rect.contains(pointer));
    }

    #[test]
    fn words_and_digits() {
        assert_eq!(state_word(RunKind::NeedsYou), "Needs you");
        assert_eq!(state_word(RunKind::Idle), "Idle");
        // The ticker leaves out a state word the headline already says.
        assert!(says_state("Needs permission: Bash", "Needs you"));
        assert!(says_state("Done in 4s \u{b7} 3 tools", "Done"));
        assert!(says_state("Working\u{2026}", "Working"));
        assert!(!says_state("Running cargo test", "Working"));
        assert!(!says_state("Waiting for your input", "Needs you"));
        assert!(!says_state("", "Idle"));
    }
}
