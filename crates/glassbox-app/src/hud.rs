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
use glassbox_core::model::{Model, RunKind};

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

/// Tool rows in the expanded card.
const EXPANDED_ROWS: usize = 6;
/// Height of one tool row in the expanded card.
const ROW_H: f32 = 20.0;
/// Width of the capsule's drag grip.
const GRIP_W: f32 = 18.0;
/// Most recent tool calls searched for the shown session's rows.
const ROW_SEARCH: usize = 400;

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
/// expanded card.
pub fn hud_size(kind: RunKind, expanded: bool) -> Vec2 {
    if expanded {
        EXPANDED_SIZE
    } else if kind == RunKind::NeedsYou {
        vec2(CAPSULE_NEEDS_W, CAPSULE_SIZE.y)
    } else {
        CAPSULE_SIZE
    }
}

/// Where a HUD window `size` large sits on a `monitor` (its size) docked at `corner`, with
/// [`HUD_MARGIN`] from the edges. A bottom corner keeps the bottom edge, so a growing card grows
/// upwards.
pub fn hud_position(corner: Corner, monitor: Vec2, size: Vec2) -> Pos2 {
    let left = HUD_MARGIN;
    let top = HUD_MARGIN;
    let right = (monitor.x - HUD_MARGIN - size.x).max(0.0);
    let bottom = (monitor.y - HUD_MARGIN - size.y).max(0.0);
    match corner {
        Corner::TopLeft => pos2(left, top),
        Corner::TopRight => pos2(right, top),
        Corner::BottomLeft => pos2(left, bottom),
        Corner::BottomRight => pos2(right, bottom),
    }
}

/// The monitor corner nearest to a window at `rect` (by its centre), for snapping the HUD after
/// a drag.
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

/// Asks for the next tick of a running timer.
fn tick(g: &Glance, fx: &mut FrameCtx) {
    if g.timer.is_some() && g.ticking {
        fx.clock.want_in(Duration::ZERO, Class::Ticker);
    }
}

/// The timer's digits ("0:37" of "waiting 0:37"), or how long a finished turn took.
fn timer_digits(g: &Glance) -> Option<String> {
    match g.timer.as_deref() {
        Some(t) => Some(t.rsplit_once(' ').map_or(t, |(_, d)| d).to_owned()),
        None => g.took_ms.map(glance::duration_words),
    }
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
        theme::FAINT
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
/// the state's colour.
fn tier_card(painter: &egui::Painter, rect: Rect, rounding: f32, g: &Glance, opacity: f32) {
    if rect.width() < 2.0 || rect.height() < 2.0 {
        return;
    }
    // Clamped to 0..=255 first, so the cast cannot truncate.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let radius = CornerRadius::same(
        rounding
            .min(rect.height() / 2.0)
            .min(rect.width() / 2.0)
            .clamp(0.0, 255.0) as u8,
    );
    painter.rect_filled(rect, radius, theme::with_opacity(theme::PANEL, opacity));
    let color = glance::state_color(g.shown_kind());
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, theme::tint(color, 0.35 * opacity.max(0.6))),
        StrokeKind::Inside,
    );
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

/// The micro tier: the state glyph (28 px), the timer and one word, centred in `rect`. Parts
/// that do not fit are dropped, the word first.
pub fn micro_ui(ui: &mut egui::Ui, rect: Rect, g: &Glance, fx: &mut FrameCtx) {
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let hovered = state_area(ui, rect, "micro", g, fx);
    let painter = ui.painter_at(rect);
    let card = rect.shrink(4.0_f32.min(rect.width() / 4.0).min(rect.height() / 4.0));
    tier_card(&painter, card, f32::from(theme::ROUNDING), g, fx.opacity);
    if hovered && card.width() > 4.0 {
        painter.rect_stroke(
            card,
            CornerRadius::same(theme::ROUNDING),
            Stroke::new(1.0, theme::BORDER_STRONG),
            StrokeKind::Inside,
        );
    }
    let inner = card.shrink(6.0_f32.min(card.width() / 4.0).min(card.height() / 4.0));
    let glyph_d = 28.0_f32.min(inner.width()).min(inner.height());
    let timer = timer_digits(g).map(|t| painter.layout_no_wrap(t, theme::num(18.0), theme::TEXT));
    let word = micro_word(g);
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
        glyph(
            &painter,
            pos2(inner.center().x, y + glyph_d / 2.0),
            glyph_d / 2.0,
            g,
            fx,
        );
    }
    y += glyph_d;
    if let Some(t) = timer.filter(|_| show_timer) {
        y += GAP;
        let size = t.size();
        painter.galley(pos2(inner.center().x - size.x / 2.0, y), t, theme::TEXT);
        y += size.y;
    }
    if show_word {
        y += GAP;
        let gal = one_line(&painter, word, theme::label(), theme::TEXT, inner.width());
        let size = gal.size();
        painter.galley(pos2(inner.center().x - size.x / 2.0, y), gal, theme::TEXT);
    }
    tick(g, fx);
}

// ---------------------------------------------------------------------------------------------
// Ticker

/// The ticker tier: one line with the glyph, the state word (in its colour), the headline
/// (ellipsised), and at the right the plan step, the cost and the timer. The numbers drop
/// first-to-last as the line narrows: step, cost, then timer.
pub fn ticker_ui(ui: &mut egui::Ui, rect: Rect, g: &Glance, fx: &mut FrameCtx) {
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let hovered = state_area(ui, rect, "ticker", g, fx);
    let painter = ui.painter_at(rect);
    let card = rect.shrink(4.0_f32.min(rect.height() / 4.0));
    tier_card(&painter, card, f32::from(theme::ROUNDING), g, fx.opacity);
    if hovered && card.height() > 4.0 {
        painter.rect_stroke(
            card,
            CornerRadius::same(theme::ROUNDING),
            Stroke::new(1.0, theme::BORDER_STRONG),
            StrokeKind::Inside,
        );
    }
    let cy = card.center().y;
    let r = 9.0_f32.min(card.height() / 2.0 - 2.0);
    let mut x = card.min.x + theme::PAD;
    if r >= 3.0 {
        glyph(&painter, pos2(x + r, cy), r, g, fx);
        x += 2.0 * r + theme::GAP;
    }
    let mut right = card.max.x - theme::PAD;
    let num = theme::num(theme::FONT_NUM);
    let timer = timer_digits(g);
    let cost = g.cost.clone();
    let step = step_caption(g);
    let kind = g.shown_kind();
    let word = state_word(kind);
    let word_w = text_width(&painter, &word, theme::label());
    // Keep room for the state word and some headline; drop numbers that do not leave it.
    let min_left = x + word_w + theme::GAP + 80.0;
    for (text, font, color) in [
        (timer, num.clone(), theme::TEXT),
        (cost, num, theme::DIM),
        (step, theme::caption(), theme::FAINT),
    ] {
        let Some(t) = text else { continue };
        let w = text_width(&painter, &t, font.clone());
        if right - w >= min_left {
            text_right(&painter, right, cy, &t, font, color);
            right -= w + theme::GAP + 4.0;
        }
    }
    let w = text_at(
        &painter,
        x,
        cy,
        &word,
        theme::label(),
        state_ink(kind),
        right - x,
    );
    if w > 0.0 {
        x += w + theme::GAP;
    }
    let ink = if g.settling {
        theme::FAINT
    } else {
        theme::TEXT
    };
    text_at(
        &painter,
        x,
        cy,
        &g.headline,
        theme::label(),
        ink,
        right - x - 4.0,
    );
    tick(g, fx);
}

// ---------------------------------------------------------------------------------------------
// Strip

/// The strip's state card at the top of `rect` (in place of the header): the state pill with the
/// plan caption beside it, then the headline wrapped on up to two lines. Returns the height it
/// took ([`STATE_CARD_H`], less in a shorter rect).
pub fn state_card(ui: &mut egui::Ui, rect: Rect, g: &Glance, fx: &mut FrameCtx) -> f32 {
    let h = STATE_CARD_H.min(rect.height()).max(0.0);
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
    let pill_max = if show_gear {
        gear.min.x - theme::GAP - inner.min.x
    } else {
        inner.width()
    };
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
            theme::FAINT,
            pill_max - (x - inner.min.x),
        );
    }
    // The headline, on up to two lines.
    let top = pill.max.y + 4.0;
    let room = inner.max.y - top;
    if room >= 12.0 {
        let mut job = LayoutJob::simple(
            g.headline.clone(),
            theme::small(),
            if g.settling {
                theme::FAINT
            } else {
                theme::TEXT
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
        painter.galley(pos2(inner.min.x, top), gal, theme::TEXT);
    }
    h
}

// ---------------------------------------------------------------------------------------------
// HUD capsule and card

/// The HUD capsule filling `rect` (380×64, or 460 wide while Claude needs the user): a 6-dot drag
/// grip at the left edge, the 18 px state glyph, the headline over a caption (plan step or
/// project), and the timer over the cost at the right.
pub fn capsule_ui(ui: &mut egui::Ui, rect: Rect, g: &Glance, fx: &mut FrameCtx) -> HudOut {
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return HudOut::default();
    }
    let painter = ui.painter_at(rect);
    tier_card(&painter, rect, rect.height() / 2.0, g, fx.opacity);
    capsule_row(ui, rect, g, fx)
}

/// The capsule's content in `rect` (no card behind it).
fn capsule_row(ui: &mut egui::Ui, rect: Rect, g: &Glance, fx: &mut FrameCtx) -> HudOut {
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
            theme::DIM
        } else {
            theme::FAINT_DECOR
        },
    );
    let body = Rect::from_min_max(pos2(grip.max.x, rect.min.y), rect.max);
    state_area(ui, body, "capsule", g, fx);
    let r = 9.0_f32.min(rect.height() / 2.0 - 3.0);
    let mut x = body.min.x + 4.0;
    if r >= 3.0 {
        glyph(&painter, pos2(x + r, cy), r, g, fx);
        x += 2.0 * r + 10.0;
    }
    // Numbers at the right: the timer over the cost.
    let mut right = body.max.x - 16.0;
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
            theme::TEXT,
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
            theme::DIM,
        ));
    }
    if nums_w > 0.0 {
        right -= nums_w + 12.0;
    }
    // The headline over its caption.
    let avail = right - x;
    let ink = if g.settling {
        theme::FAINT
    } else {
        theme::TEXT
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
                theme::FAINT,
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

/// The expanded HUD card filling `rect` (380×260): the capsule row, the last six tool calls of
/// the shown session (read-only), and the pending request (needs you), the error, or the
/// turn's receipt (done).
pub fn expanded_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    view: &Model,
    g: &Glance,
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
        fx.opacity,
    );
    let head = Rect::from_min_size(
        rect.min,
        vec2(rect.width(), CAPSULE_SIZE.y.min(rect.height())),
    );
    let out = capsule_row(ui, head, g, fx);
    if rect.height() < head.height() + ROW_H {
        return out;
    }
    let inner = Rect::from_min_max(
        pos2(rect.min.x + theme::PAD + 4.0, head.max.y),
        pos2(rect.max.x - theme::PAD - 4.0, rect.max.y - theme::PAD),
    );
    theme::hairline_below(
        &painter,
        Rect::from_min_max(pos2(inner.min.x, head.min.y), pos2(inner.max.x, head.max.y)),
        fx.opacity,
    );

    // The footer: what needs the user, what failed, or the receipt.
    let footer = footer_line(view, g);
    let footer_h = match &footer {
        Some(Footer::Note { .. }) => 40.0,
        Some(Footer::Receipt { .. }) => 22.0,
        None => 0.0,
    };
    let rows_rect = Rect::from_min_max(
        pos2(inner.min.x, inner.min.y + 6.0),
        pos2(inner.max.x, (inner.max.y - footer_h).max(inner.min.y + 6.0)),
    );
    tool_rows(&painter, rows_rect, view, g, fx);
    if let Some(f) = footer {
        let r = Rect::from_min_max(pos2(inner.min.x, inner.max.y - footer_h), inner.max);
        paint_footer(&painter, r, &f, fx.opacity);
    }
    out
}

/// The last tool calls of the glance's session, newest at the bottom: icon, name, summary, and
/// their status (spinner, duration, or a cross and the duration when they failed).
fn tool_rows(painter: &egui::Painter, rect: Rect, view: &Model, g: &Glance, fx: &mut FrameCtx) {
    // Whole rows only.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fit = (rect.height() / ROW_H).floor().max(0.0) as usize;
    let n = fit.min(EXPANDED_ROWS);
    if n == 0 {
        return;
    }
    let mut calls: Vec<_> = view
        .tool_calls()
        .iter()
        .rev()
        .take(ROW_SEARCH)
        .filter(|t| t.session == g.view.session)
        .take(n)
        .collect();
    calls.reverse();
    if calls.is_empty() {
        text_at(
            painter,
            rect.min.x,
            rect.min.y + ROW_H / 2.0,
            "No tool calls yet",
            theme::small(),
            theme::FAINT,
            rect.width(),
        );
        return;
    }
    let mut spinning = false;
    for (i, t) in calls.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let cy = rect.min.y + ROW_H * (i as f32 + 0.5);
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
        let running = t.ok.is_none() && t.ended_ms.is_none();
        let failed = t.ok == Some(false);
        if running {
            let time_s = if fx.reduce_motion { 0.0 } else { fx.time_s };
            activity::paint_spinner(painter, pos2(right - 6.0, cy), 5.0, time_s, theme::ACCENT);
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
                    theme::FAINT,
                );
                right -= w + 6.0;
            }
            if failed {
                activity::paint_cross(painter, pos2(right - 5.0, cy), theme::ERR);
                right -= 16.0;
            }
        }
        let name_w = text_at(
            painter,
            x,
            cy,
            &look.name,
            theme::small(),
            if failed { theme::ERR } else { theme::TEXT },
            (right - x).min(120.0),
        );
        let sx = x + name_w + 6.0;
        text_at(
            painter,
            sx,
            cy,
            t.summary.lines().next().unwrap_or(""),
            theme::small(),
            theme::DIM,
            right - sx - 4.0,
        );
    }
    if spinning && !fx.reduce_motion {
        fx.clock.want_in(Duration::ZERO, Class::Indicator);
    }
}

/// The expanded card's last line.
enum Footer {
    /// The pending request (needs you) or the error, in the state's colour.
    Note { text: String, color: Color32 },
    /// "Done in 4m 05s · 7 files" with the turn's diffstat and cost.
    Receipt {
        text: String,
        diff: Option<(u32, u32)>,
        cost: Option<String>,
    },
}

fn footer_line(view: &Model, g: &Glance) -> Option<Footer> {
    match g.shown_kind() {
        RunKind::NeedsYou | RunKind::Error => {
            let text = g.detail.clone().unwrap_or_else(|| g.headline.clone());
            Some(Footer::Note {
                text,
                color: glance::state_color(g.shown_kind()),
            })
        }
        RunKind::Done => {
            let mut text = format!("Done in {}", glance::duration_words(g.took_ms.unwrap_or(0)));
            let turn = view.current_turn(&g.view.session);
            let files = turn.map_or(0, |t| t.files.len());
            let diff = turn.and_then(|t| {
                let (a, r) = t.files.iter().fold((0u32, 0u32), |(a, r), f| {
                    (a.saturating_add(f.1), r.saturating_add(f.2))
                });
                (a > 0 || r > 0).then_some((a, r))
            });
            match files {
                0 => {}
                1 => text.push_str(" \u{b7} 1 file"),
                n => text.push_str(&format!(" \u{b7} {n} files")),
            }
            Some(Footer::Receipt {
                text,
                diff,
                cost: g.cost.clone(),
            })
        }
        _ => None,
    }
}

fn paint_footer(painter: &egui::Painter, rect: Rect, f: &Footer, opacity: f32) {
    match f {
        Footer::Note { text, color } => {
            // A rail in the state's colour, then the request on up to two lines.
            let rail =
                Rect::from_min_size(rect.min + vec2(0.0, 4.0), vec2(2.0, rect.height() - 8.0));
            painter.rect_filled(rail, CornerRadius::same(1), *color);
            let width = (rect.width() - 10.0).max(1.0);
            let mut job = LayoutJob::simple(text.clone(), theme::small(), theme::TEXT, width);
            job.wrap = TextWrapping {
                max_width: width,
                max_rows: 2,
                break_anywhere: true,
                overflow_character: Some('\u{2026}'),
            };
            let gal = painter.layout_job(job);
            let y = rect.center().y - gal.size().y / 2.0;
            painter.galley(pos2(rect.min.x + 10.0, y), gal, theme::TEXT);
        }
        Footer::Receipt { text, diff, cost } => {
            theme::hairline_below(
                painter,
                Rect::from_min_max(rect.min - vec2(0.0, 1.0), pos2(rect.max.x, rect.min.y)),
                opacity,
            );
            let cy = rect.center().y + 1.0;
            let cost_w = cost
                .as_deref()
                .map_or(0.0, |c| text_width(painter, c, theme::num(11.0)) + 10.0);
            let diff_w = diff.map_or(0.0, |(a, r)| {
                text_width(painter, &format!("+{a} \u{2212}{r}"), theme::num(11.0)) + 14.0
            });
            let mut right = rect.max.x;
            if let Some(c) = cost.as_deref().filter(|_| cost_w + 60.0 < rect.width()) {
                right -= text_right(painter, right, cy, c, theme::num(11.0), theme::DIM) + 10.0;
            }
            let w = text_at(
                painter,
                rect.min.x,
                cy,
                text,
                theme::small(),
                theme::DIM,
                right - rect.min.x - if diff.is_some() { diff_w } else { 0.0 },
            );
            if let Some((a, r)) = *diff
                && rect.min.x + w + diff_w <= right
            {
                theme::diffstat(painter, pos2(rect.min.x + w + 8.0, cy), a, r, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let size = monitor.size();
        assert_eq!(
            hud_position(Corner::TopRight, size, CAPSULE_SIZE),
            pos2(1920.0 - 16.0 - 380.0, 16.0)
        );
        assert_eq!(
            hud_position(Corner::BottomLeft, size, EXPANDED_SIZE),
            pos2(16.0, 1080.0 - 16.0 - 260.0)
        );
        // Expanding at a bottom corner moves the window up; at a top corner it stays.
        let collapsed = hud_position(Corner::BottomRight, size, CAPSULE_SIZE);
        let expanded = hud_position(Corner::BottomRight, size, EXPANDED_SIZE);
        assert!(expanded.y < collapsed.y && (expanded.x - collapsed.x).abs() < 1e-3);
        assert_eq!(
            hud_position(Corner::TopLeft, size, EXPANDED_SIZE),
            hud_position(Corner::TopLeft, size, CAPSULE_SIZE)
        );
        // A monitor smaller than the HUD keeps it on screen at the origin.
        assert_eq!(
            hud_position(Corner::BottomRight, vec2(100.0, 50.0), CAPSULE_SIZE),
            pos2(0.0, 0.0)
        );
        assert_eq!(hud_size(RunKind::NeedsYou, false).x, CAPSULE_NEEDS_W);
        assert_eq!(hud_size(RunKind::Working, false), CAPSULE_SIZE);
        assert_eq!(hud_size(RunKind::NeedsYou, true), EXPANDED_SIZE);
    }

    #[test]
    fn words_and_digits() {
        assert_eq!(state_word(RunKind::NeedsYou), "Needs you");
        assert_eq!(state_word(RunKind::Idle), "Idle");
    }
}
