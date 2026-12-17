//! The chat strip: a row of chips under the header, one per chat shown, to see what each is
//! doing and switch the main view between them.
//!
//! * A leading "Overview" chip shows every chat at once ([`crate::overview`]); a trailing "+"
//!   lists the Claude Code chats seen but not shown ("Show this chat") and says how to add one.
//! * A chip shows the chat's state (the glance glyph and colour), its title and, when it fits, its
//!   project folder. The active chip (the main view's chat) is raised. A click shows the chat;
//!   while hovered, two buttons pop it out or turn it off, and its context menu also copies the
//!   session id.
//! * Most recently active first, but the order holds still while the pointer is over the strip,
//!   so a chip never moves under it.
//! * Chips that do not fit scroll sideways (a trackpad swipe or Shift+wheel over the strip); a
//!   "+N" count says how many are out of view and lists them.
//! * A chat that starts to need the user pulses its chip once (an Arrival class wave, nothing
//!   with Reduce Motion); a working chat's glyph turns (Indicator class). Nothing else asks for
//!   frames, so an idle strip costs none.
//!
//! The Strip tier (a tall, narrow window) shows a compact form under its state card: smaller
//! chips with no folder, the overview chip as an icon.

use std::time::Duration;

use egui::{CornerRadius, Rect, Sense, Stroke, StrokeKind, UiBuilder, pos2, vec2};
use glassbox_core::event::SessionKey;
use glassbox_core::model::RunKind;
use glassbox_core::watch::SeenChat;

use crate::actions::UiAction;
use crate::activity::one_line;
use crate::badge;
use crate::chats::{ChatRow, folder_name};
use crate::glance;
use crate::motion::{self, Class, FrameCtx};
use crate::theme::{self, icon};

/// Height of the strip under the header.
pub const STRIP_H: f32 = 30.0;
/// Height of the compact strip (the Strip tier).
pub const COMPACT_H: f32 = 26.0;
/// Widest title on a chip.
const TITLE_MAX_W: f32 = 180.0;
/// Widest title on a compact chip.
const COMPACT_TITLE_MAX_W: f32 = 110.0;
/// Widest folder on a chip.
const PROJECT_MAX_W: f32 = 96.0;
/// Fewest letters of a folder worth showing (an elided stub is noise).
const MIN_PROJECT_CHARS: usize = 6;
/// Space between chips.
const CHIP_GAP: f32 = 4.0;
/// Size of a chip's hover buttons.
const HOVER_BTN: f32 = 18.0;
/// Most chats the "+" and "+N" menus list.
const MAX_MENU_ROWS: usize = 12;
/// The "+" menu's hint.
pub const ADD_HINT: &str = "Type /glassbox on in a Claude Code chat to add it";
/// The hint for users of the GlassBox plugin, whose command has the plugin's name.
pub const ADD_HINT_PLUGIN: &str = "Type /glassbox:glassbox on in a Claude Code chat to add it";

/// The "+" menu's hint, in the words of the command the user has (as last read; this reads
/// nothing).
pub fn add_hint() -> &'static str {
    if crate::onboarding::cached_skill() == Some(crate::onboarding::SkillCheck::Plugin) {
        ADD_HINT_PLUGIN
    } else {
        ADD_HINT
    }
}
/// The overview chip's label.
pub const OVERVIEW: &str = "Overview";

/// What the strip remembers between frames.
#[derive(Debug, Default)]
pub struct StripState {
    /// The order held while the pointer is over the strip.
    frozen: Option<Vec<SessionKey>>,
    /// The order drawn last (the keys and the swipe step through it).
    order: Vec<SessionKey>,
    /// Where the strip was drawn last (the pointer over it holds the order).
    rect: Option<Rect>,
    /// The chip last scrolled into view (the active one, when it changes).
    revealed: Option<SessionKey>,
    /// One of the strip's menus was open at the end of the last frame: the order holds still
    /// (a context menu reaches below the strip, and its chip must not move away under it).
    menu_open: bool,
    /// Until when (egui input time, s) the order holds still after a switch by key or swipe, so
    /// the next press steps on through the order the user saw, not one re-sorted meanwhile.
    hold_until: f64,
}

/// How long the order holds still after switching chats by key or swipe.
pub const SWITCH_HOLD_S: f64 = 1.5;

/// What the strip draws, besides its own state.
pub struct StripCx<'a> {
    /// The chats shown, most recently active first ([`crate::chats::Chats::list`]).
    pub rows: &'a [ChatRow],
    /// The main view's chat.
    pub active: Option<&'a SessionKey>,
    /// The overview shows.
    pub overview: bool,
    /// Claude Code chats seen but not shown (the "+" menu).
    pub seen: &'a [SeenChat],
    /// Chats that have a window of their own.
    pub popped: &'a [SessionKey],
    /// The compact form (the Strip tier).
    pub compact: bool,
}

impl StripState {
    /// The order drawn last, for the keys and the swipe.
    pub fn order(&self) -> &[SessionKey] {
        &self.order
    }

    /// A switch by key or swipe at `t` (egui input time): the order holds still for
    /// [`SWITCH_HOLD_S`].
    pub fn switched(&mut self, t: f64) {
        self.hold_until = t + SWITCH_HOLD_S;
    }

    /// The order holds after a switch at `t`.
    fn switch_hold(&self, t: f64) -> bool {
        t < self.hold_until
    }

    /// The order to draw `rows` in (indices into `rows`): theirs, or the one held while the
    /// pointer is over the strip (`hold`), chats new since appended and chats gone dropped.
    pub fn arrange(&mut self, rows: &[ChatRow], hold: bool) -> Vec<usize> {
        if !hold {
            self.frozen = None;
        } else if self.frozen.is_none() {
            self.frozen = Some(self.order.clone());
        }
        let out: Vec<usize> = match &self.frozen {
            None => (0..rows.len()).collect(),
            Some(held) => {
                let mut out: Vec<usize> = held
                    .iter()
                    .filter_map(|k| rows.iter().position(|r| &r.key == k))
                    .collect();
                for i in 0..rows.len() {
                    if !out.contains(&i) {
                        out.push(i);
                    }
                }
                out
            }
        };
        self.order = out.iter().map(|&i| rows[i].key.clone()).collect();
        if let Some(f) = &mut self.frozen {
            f.clone_from(&self.order);
        }
        out
    }

    /// Updates the order without drawing (a tier with no strip): the keys still step through
    /// the chats in the order the strip would show (held for a moment after a switch at time
    /// `t`, see [`StripState::switched`]).
    pub fn follow(&mut self, rows: &[ChatRow], t: f64) {
        self.rect = None;
        let hold = self.switch_hold(t);
        self.arrange(rows, hold);
    }
}

/// How a chip looks, measured.
struct ChipPlan {
    title: String,
    project: Option<String>,
    /// The provider badge's text (not in the compact strip).
    badge: Option<std::borrow::Cow<'static, str>>,
    w: f32,
}

/// Measures a chip: the title (elided at `title_max`), the folder when at least a few letters
/// of it fit, the provider badge (not when compact), the glyph and the padding.
fn plan_chip(painter: &egui::Painter, row: &ChatRow, compact: bool) -> ChipPlan {
    let title_max = if compact {
        COMPACT_TITLE_MAX_W
    } else {
        TITLE_MAX_W
    };
    let title_w = one_line(
        painter,
        row.title.clone(),
        chip_font(compact),
        *theme::TEXT,
        title_max,
    )
    .size()
    .x;
    let project = row.project.clone().filter(|_| !compact).filter(|p| {
        let stub: String = p.chars().take(MIN_PROJECT_CHARS).collect();
        let full = painter
            .layout_no_wrap(p.clone(), theme::caption(), *theme::FAINT)
            .size()
            .x;
        let stub_w = painter
            .layout_no_wrap(format!("{stub}\u{2026}"), theme::caption(), *theme::FAINT)
            .size()
            .x;
        full.min(PROJECT_MAX_W) >= stub_w.min(full)
    });
    let project_w = project.as_ref().map_or(0.0, |p| {
        painter
            .layout_no_wrap(p.clone(), theme::caption(), *theme::FAINT)
            .size()
            .x
            .min(PROJECT_MAX_W)
            + 8.0
    });
    let badge = row.badge().filter(|_| !compact);
    let badge_w = badge
        .as_deref()
        .map_or(0.0, |b| badge::width(painter, b) + 6.0);
    let pad = if compact { 7.0 } else { 9.0 };
    // Room for the two hover buttons at least.
    let w =
        (pad + 12.0 + 6.0 + title_w + project_w + badge_w + pad + 2.0).max(2.0 * HOVER_BTN + 40.0);
    ChipPlan {
        title: row.title.clone(),
        project,
        badge,
        w,
    }
}

fn chip_font(compact: bool) -> egui::FontId {
    if compact {
        theme::small()
    } else {
        theme::label()
    }
}

/// Draws the strip into `rect`.
pub fn strip_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    st: &mut StripState,
    cx: &StripCx<'_>,
    fx: &mut FrameCtx,
) {
    let hold = st.menu_open
        || st.switch_hold(ui.input(|i| i.time))
        || st
            .rect
            .zip(ui.ctx().pointer_hover_pos())
            .is_some_and(|(r, p)| r.contains(p));
    st.rect = Some(rect);
    st.menu_open = false;
    let order = st.arrange(cx.rows, hold);
    if rect.width() < 60.0 || rect.height() < 16.0 {
        return;
    }
    let mut ui = ui.new_child(
        UiBuilder::new()
            .id_salt(("gb_strip", cx.compact))
            .max_rect(rect),
    );
    let ui = &mut ui;
    ui.set_clip_rect(rect.intersect(ui.clip_rect()));
    let painter = ui.painter().clone();
    let opacity = fx.opacity;
    let chip_h = (rect.height() - 6.0).max(14.0);
    let cy = rect.center().y;

    // The overview chip, at the left.
    let ov_w = if cx.compact {
        chip_h + 6.0
    } else {
        painter
            .layout_no_wrap(OVERVIEW.to_owned(), theme::small(), *theme::TEXT)
            .size()
            .x
            + 38.0
    };
    let ov = Rect::from_min_size(pos2(rect.min.x, cy - chip_h / 2.0), vec2(ov_w, chip_h));
    let resp = ui.interact(ov, ui.scope_id().with("overview"), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, cx.overview, OVERVIEW)
    });
    let resp = resp.on_hover_text("Every chat at once");
    paint_chip_bg(&painter, ov, cx.overview, resp.hovered(), opacity);
    let fg = if cx.overview {
        theme::ACCENT
    } else {
        theme::DIM
    };
    if cx.compact {
        painter.text(
            ov.center(),
            egui::Align2::CENTER_CENTER,
            icon::SQUARES_FOUR,
            egui::FontId::proportional(14.0),
            theme::with_opacity(fg, opacity),
        );
    } else {
        painter.text(
            pos2(ov.min.x + 9.0, cy),
            egui::Align2::LEFT_CENTER,
            icon::SQUARES_FOUR,
            egui::FontId::proportional(14.0),
            theme::with_opacity(fg, opacity),
        );
        painter.text(
            pos2(ov.min.x + 28.0, cy),
            egui::Align2::LEFT_CENTER,
            OVERVIEW,
            theme::small(),
            theme::with_opacity(if cx.overview { theme::TEXT } else { theme::DIM }, opacity),
        );
    }
    if resp.clicked() {
        fx.actions.push(UiAction::SetOverview(!cx.overview));
    }

    // The "+" at the right.
    let plus = Rect::from_min_size(
        pos2(rect.max.x - chip_h - 4.0, cy - chip_h / 2.0),
        vec2(chip_h + 4.0, chip_h),
    );
    st.menu_open |= plus_menu(ui, plus, cx, fx);

    // The chips between, scrolling sideways when they overflow.
    let plans: Vec<ChipPlan> = order
        .iter()
        .map(|&i| plan_chip(&painter, &cx.rows[i], cx.compact))
        .collect();
    let total: f32 = plans.iter().map(|p| p.w + CHIP_GAP).sum();
    let mut mid = Rect::from_min_max(
        pos2(ov.max.x + 8.0, rect.min.y),
        pos2(plus.min.x - 6.0, rect.max.y),
    );
    let count_w = 46.0;
    let overflow = total > mid.width();
    if overflow {
        mid.max.x -= count_w;
    }
    if mid.width() < 20.0 {
        return;
    }
    let mut chip_rects: Vec<Rect> = Vec::with_capacity(plans.len());
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt("gb_strip_chips")
            .max_rect(mid)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.set_clip_rect(mid.intersect(ui.clip_rect()));
    let reveal = cx
        .active
        .filter(|a| st.revealed.as_ref() != Some(*a))
        .cloned();
    let out = egui::ScrollArea::horizontal()
        .id_salt("gb_strip_scroll")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing = vec2(CHIP_GAP, 0.0);
            ui.horizontal_centered(|ui| {
                for (plan, &i) in plans.iter().zip(&order) {
                    let row = &cx.rows[i];
                    let (r, menu) = chip(ui, row, plan, chip_h, cx, fx);
                    st.menu_open |= menu;
                    if reveal.as_ref() == Some(&row.key) {
                        ui.scroll_to_rect(r, None);
                    }
                    chip_rects.push(r);
                }
            });
        });
    if reveal.is_some() {
        st.revealed = reveal;
    }
    let shown = out.inner_rect;
    // Chips cut at an edge fade out there, so a cut reads as "more this way".
    let fade_w = 18.0_f32.min(shown.width() / 4.0);
    let painter = ui.painter_at(shown);
    let bg = theme::with_opacity(theme::BG, opacity);
    if out.state.clamped_offset().x > 0.5 {
        let r = Rect::from_min_max(shown.min, pos2(shown.min.x + fade_w, shown.max.y));
        edge_fade(&painter, r, true, bg);
    }
    if out.state.clamped_offset().x + shown.width() < out.content_size.x - 0.5 {
        let r = Rect::from_min_max(pos2(shown.max.x - fade_w, shown.min.y), shown.max);
        edge_fade(&painter, r, false, bg);
    }
    let hidden: Vec<usize> = chip_rects
        .iter()
        .zip(&order)
        .filter(|(r, _)| r.min.x < shown.min.x - 1.0 || r.max.x > shown.max.x + 1.0)
        .map(|(_, &i)| i)
        .collect();
    if overflow && !hidden.is_empty() {
        let count = Rect::from_min_size(
            pos2(mid.max.x + 6.0, cy - chip_h / 2.0),
            vec2(count_w - 8.0, chip_h),
        );
        st.menu_open |= overflow_menu(ui, count, &hidden, cx, fx);
    }
}

/// A fade over `r` from `color` at its left (`solid_left`) or right edge to nothing at the other.
fn edge_fade(painter: &egui::Painter, r: Rect, solid_left: bool, color: egui::Color32) {
    let clear = egui::Color32::TRANSPARENT;
    let (l, rt) = if solid_left {
        (color, clear)
    } else {
        (clear, color)
    };
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(r.left_top(), l);
    mesh.colored_vertex(r.right_top(), rt);
    mesh.colored_vertex(r.right_bottom(), rt);
    mesh.colored_vertex(r.left_bottom(), l);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(mesh);
}

/// The chip's surface: raised when `on`, lighter while hovered.
fn paint_chip_bg(painter: &egui::Painter, r: Rect, on: bool, hovered: bool, opacity: f32) {
    let radius = CornerRadius::same(theme::CONTROL_ROUNDING);
    let fill = match (on, hovered) {
        (true, _) => theme::SURFACE_3,
        (false, true) => theme::SURFACE_3,
        (false, false) => theme::SURFACE_2,
    };
    painter.rect_filled(r, radius, theme::with_opacity(fill, opacity));
    if on {
        painter.rect_stroke(
            r,
            radius,
            Stroke::new(1.0, theme::with_opacity(theme::BORDER_STRONG, opacity)),
            StrokeKind::Inside,
        );
    }
}

/// The id of `key`'s chip (its chat's, not its place's: a menu open on it stays with its chat
/// when the chips move).
fn chip_id(ui: &egui::Ui, key: &SessionKey) -> egui::Id {
    ui.scope_id().with(("gb_chip", key.as_str()))
}

/// One chat's chip; returns its rect, and whether its context menu is open.
fn chip(
    ui: &mut egui::Ui,
    row: &ChatRow,
    plan: &ChipPlan,
    h: f32,
    cx: &StripCx<'_>,
    fx: &mut FrameCtx,
) -> (Rect, bool) {
    let (_, rect) = ui.allocate_space(vec2(plan.w, h));
    let resp = ui.interact(rect, chip_id(ui, &row.key), Sense::click());
    let active = cx.active == Some(&row.key);
    let words = glance::kind_words(row.state);
    let label = format!("Chat: {} ({words})", plan.title);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, active, &label));
    if !ui.is_rect_visible(rect) {
        return (rect, false);
    }
    let opacity = fx.opacity;
    let painter = ui.painter().clone();
    let over = resp.contains_pointer() || resp.context_menu_opened();
    // In the overview no chat is raised (the main view shows them all).
    let raised = active && !cx.overview;
    paint_chip_bg(&painter, rect, raised, over, opacity);
    if raised {
        // The bar under the active chip: neutral, so amber stays the colour of a chat that
        // needs the user.
        let bar = Rect::from_min_max(
            pos2(rect.min.x + 8.0, rect.max.y - 2.0),
            pos2(rect.max.x - 8.0, rect.max.y),
        );
        painter.rect_filled(
            bar,
            CornerRadius::same(1),
            theme::with_opacity(theme::TEXT, 0.75 * opacity),
        );
    }
    let color = glance::state_color(row.state);
    if row.needs_you {
        painter.rect_stroke(
            rect,
            CornerRadius::same(theme::CONTROL_ROUNDING),
            Stroke::new(1.0, theme::tint(theme::STATE_NEEDS, 0.7 * opacity)),
            StrokeKind::Inside,
        );
        needs_pulse(&painter, rect, row, fx);
    }
    let pad = if cx.compact { 7.0 } else { 9.0 };
    let cy = rect.center().y;
    let r = if cx.compact { 4.5 } else { 5.0 };
    let spin = if row.state == RunKind::Working && !fx.reduce_motion {
        fx.clock.want_in(Duration::ZERO, Class::Indicator);
        #[allow(clippy::cast_possible_truncation)]
        let t = fx.time_s.fract() as f32;
        t
    } else {
        0.0
    };
    theme::state_glyph(
        &painter,
        pos2(rect.min.x + pad + r, cy),
        r,
        glance::state_glyph(row.state, spin),
        theme::with_opacity(color, opacity),
    );
    let x = rect.min.x + pad + 2.0 * r + 7.0;
    // The hover buttons take the chip's right end; else the provider badge does.
    let mut right = if over {
        rect.max.x - 2.0 * HOVER_BTN - 6.0
    } else {
        rect.max.x - pad
    };
    if !over && let Some(b) = plan.badge.as_deref() {
        let left = badge::paint_right(&painter, x, right, cy, b, 40.0, opacity);
        if left < right {
            right = left - 6.0;
        }
    }
    let ink = if active { theme::TEXT } else { theme::DIM };
    let title = one_line(
        &painter,
        plan.title.clone(),
        chip_font(cx.compact),
        theme::with_opacity(ink, opacity),
        (right - x).max(1.0),
    );
    let tw = title.size().x;
    painter.galley(pos2(x, cy - title.size().y / 2.0), title, *theme::TEXT);
    if let Some(p) = plan.project.as_ref().filter(|_| !over) {
        let px = x + tw + 8.0;
        if right - px >= 24.0 {
            let g = one_line(
                &painter,
                p.clone(),
                theme::caption(),
                theme::with_opacity(theme::FAINT, opacity),
                right - px,
            );
            painter.galley(pos2(px, cy - g.size().y / 2.0), g, *theme::TEXT);
        }
    }
    let popped = cx.popped.contains(&row.key);
    if over {
        let b1 = Rect::from_center_size(
            pos2(rect.max.x - 4.0 - HOVER_BTN * 1.5, cy),
            vec2(HOVER_BTN, HOVER_BTN),
        );
        let b2 = Rect::from_center_size(
            pos2(rect.max.x - 3.0 - HOVER_BTN * 0.5, cy),
            vec2(HOVER_BTN, HOVER_BTN),
        );
        let pop_tip = if popped {
            "Bring its window forward"
        } else {
            "Pop out into its own window"
        };
        if hover_button(ui, b1, icon::PICTURE_IN_PICTURE, pop_tip, &row.key, opacity) {
            fx.actions.push(UiAction::PopOut(row.key.clone()));
        }
        if hover_button(ui, b2, icon::X, "Turn off", &row.key, opacity) {
            fx.actions.push(UiAction::UnwatchChat(row.key.clone()));
        }
    }
    let tip = match &row.project {
        Some(p) => format!("{} \u{b7} {p} \u{b7} {words}", plan.title),
        None => format!("{} \u{b7} {words}", plan.title),
    };
    let resp = resp.on_hover_text(tip);
    if resp.clicked() && !active {
        fx.actions.push(UiAction::ShowChat(Some(row.key.clone())));
    } else if resp.clicked() && cx.overview {
        fx.actions.push(UiAction::SetOverview(false));
    }
    let menu = resp.context_menu(|ui| {
        ui.set_min_width(170.0);
        let pop = if popped { "Show its window" } else { "Pop out" };
        if ui.button(pop).clicked() {
            fx.actions.push(UiAction::PopOut(row.key.clone()));
        }
        if ui.button("Turn off").clicked() {
            fx.actions.push(UiAction::UnwatchChat(row.key.clone()));
        }
        if ui.button("Copy session id").clicked() {
            fx.actions
                .push(UiAction::CopyText(row.key.as_str().to_owned()));
        }
    });
    (rect, menu.is_some())
}

/// A chat that started to need the user sends one wave out of its chip (for
/// [`motion::PULSE_PERIOD`] after it started; none with Reduce Motion).
fn needs_pulse(painter: &egui::Painter, rect: Rect, row: &ChatRow, fx: &mut FrameCtx) {
    if fx.reduce_motion || row.state_since_ms == 0 {
        return;
    }
    let age = Duration::from_millis(fx.now_ms.saturating_sub(row.state_since_ms));
    if age >= motion::PULSE_PERIOD || fx.now_ms < row.state_since_ms {
        return;
    }
    let phase = age.as_secs_f32() / motion::PULSE_PERIOD.as_secs_f32();
    painter.rect_stroke(
        rect.expand(1.0 + 3.0 * phase),
        CornerRadius::same(theme::CONTROL_ROUNDING + 2),
        Stroke::new(1.5, theme::tint(theme::STATE_NEEDS, 0.9 * (1.0 - phase))),
        StrokeKind::Outside,
    );
    fx.clock.want_in(Duration::ZERO, Class::Arrival);
}

/// A small icon button over a chip; true when clicked.
fn hover_button(
    ui: &mut egui::Ui,
    r: Rect,
    glyph: &str,
    tip: &str,
    key: &SessionKey,
    opacity: f32,
) -> bool {
    let resp = ui.interact(
        r,
        ui.scope_id().with(("chip_btn", glyph, key)),
        Sense::click(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    let hovered = resp.hovered();
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(
            r,
            CornerRadius::same(theme::CHIP_ROUNDING),
            theme::with_opacity(theme::BORDER_STRONG, opacity),
        );
    }
    painter.text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        egui::FontId::proportional(12.0),
        theme::with_opacity(if hovered { theme::TEXT } else { theme::DIM }, opacity),
    );
    resp.on_hover_text(tip).clicked()
}

/// The "+" chip and its menu: the chats seen but not shown, and how to add one. True while the
/// menu is open.
fn plus_menu(ui: &mut egui::Ui, r: Rect, cx: &StripCx<'_>, fx: &mut FrameCtx) -> bool {
    let resp = ui.interact(r, ui.scope_id().with("plus"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Add a chat"));
    let painter = ui.painter();
    paint_chip_bg(painter, r, false, resp.hovered(), fx.opacity);
    painter.text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        icon::PLUS,
        egui::FontId::proportional(14.0),
        theme::with_opacity(theme::DIM, fx.opacity),
    );
    let resp = resp.on_hover_text("Add a chat");
    let menu = egui::Popup::menu(&resp).show(|ui| {
        ui.set_min_width(260.0);
        ui.set_max_width(360.0);
        let listed = |s: &SeenChat| cx.rows.iter().any(|r| r.key.as_str() == s.session);
        let seen: Vec<&SeenChat> = cx
            .seen
            .iter()
            .filter(|s| !listed(s))
            .take(MAX_MENU_ROWS)
            .collect();
        if !seen.is_empty() {
            ui.label(theme::caption_upper("Chats seen", *theme::FAINT));
            for s in seen {
                let title = crate::chats_ui::seen_title(s);
                // The folder, unless the title is the folder already (a chat with no prompt).
                let folder = s
                    .cwd
                    .as_deref()
                    .and_then(folder_name)
                    .filter(|f| *f != title);
                // The row is the button: its title, its folder, and what a click does.
                let mut job = egui::text::LayoutJob::default();
                job.append(
                    &title,
                    0.0,
                    egui::TextFormat::simple(theme::label(), *theme::TEXT),
                );
                if let Some(f) = &folder {
                    job.append(
                        f,
                        8.0,
                        egui::TextFormat::simple(theme::caption(), *theme::FAINT),
                    );
                }
                // A chat of another agent says which ("Codex · DeepSeek").
                let tag = crate::chats_ui::seen_tag(s);
                if let Some(t) = &tag {
                    job.append(
                        t,
                        8.0,
                        egui::TextFormat::simple(theme::caption(), *theme::FAINT),
                    );
                }
                let name = match &tag {
                    Some(t) => format!("Show {title} ({t})"),
                    None => format!("Show {title}"),
                };
                let resp = ui.add(egui::Button::new(job).frame(false).truncate());
                // Named for its chat (screen readers).
                resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, name.as_str())
                });
                if resp.on_hover_text("Show this chat").clicked() {
                    fx.actions
                        .push(UiAction::WatchChat(SessionKey::new(s.session.clone())));
                }
            }
            ui.separator();
        }
        ui.label(
            egui::RichText::new(add_hint())
                .font(theme::small())
                .color(theme::DIM),
        );
    });
    menu.is_some()
}

/// The "+N" count of chips out of view, and its menu listing them. True while the menu is
/// open.
fn overflow_menu(
    ui: &mut egui::Ui,
    r: Rect,
    hidden: &[usize],
    cx: &StripCx<'_>,
    fx: &mut FrameCtx,
) -> bool {
    let text = format!("+{}", hidden.len());
    let tip = match hidden.len() {
        1 => "1 more chat".to_owned(),
        n => format!("{n} more chats"),
    };
    let resp = ui.interact(r, ui.scope_id().with("overflow"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
    let painter = ui.painter();
    let needs = hidden.iter().any(|&i| cx.rows[i].needs_you);
    paint_chip_bg(painter, r, false, resp.hovered(), fx.opacity);
    if needs {
        // Marked like the chip of a chat that needs the user.
        painter.rect_stroke(
            r,
            CornerRadius::same(theme::CONTROL_ROUNDING),
            Stroke::new(1.0, theme::tint(theme::STATE_NEEDS, 0.7 * fx.opacity)),
            StrokeKind::Inside,
        );
    }
    painter.text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        text,
        theme::num(theme::FONT_NUM),
        theme::with_opacity(
            if needs {
                theme::STATE_NEEDS
            } else {
                theme::DIM
            },
            fx.opacity,
        ),
    );
    let resp = resp.on_hover_text(tip);
    let menu = egui::Popup::menu(&resp).show(|ui| {
        ui.set_min_width(220.0);
        for &i in hidden.iter().take(MAX_MENU_ROWS) {
            let row = &cx.rows[i];
            let color = glance::state_color(row.state);
            let text = egui::RichText::new(format!("\u{25cf}  {}", row.title));
            if ui
                .add(egui::Button::new(text.color(color)).frame(false))
                .clicked()
            {
                fx.actions.push(UiAction::ShowChat(Some(row.key.clone())));
            }
        }
    });
    menu.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: &str, last_ms: u64) -> ChatRow {
        ChatRow {
            key: SessionKey::new(key),
            title: key.to_owned(),
            project: None,
            origin: None,
            state: RunKind::Idle,
            state_since_ms: 0,
            needs_you: false,
            last_ms,
            live_shard: false,
            loading: false,
            watched: true,
            provider: None,
            backend: None,
        }
    }

    #[test]
    fn chips_make_room_for_their_provider_badge_unless_compact() {
        use glassbox_core::provider::Provider;
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter().clone();
            let plain = row("a chat with a title", 0);
            let claude = ChatRow {
                provider: Some(Provider::ClaudeCode),
                ..plain.clone()
            };
            let deepseek = ChatRow {
                backend: Some("DeepSeek".into()),
                ..claude.clone()
            };
            let plan = |r: &ChatRow, compact| plan_chip(&painter, r, compact);
            assert_eq!(plan(&plain, false).badge, None);
            assert_eq!(plan(&claude, false).badge.as_deref(), Some("Claude"));
            assert_eq!(
                plan(&deepseek, false).badge.as_deref(),
                Some("Claude \u{b7} DeepSeek")
            );
            assert!(plan(&claude, false).w > plan(&plain, false).w);
            assert!(plan(&deepseek, false).w > plan(&claude, false).w);
            // The compact strip has no room for it.
            assert_eq!(plan(&claude, true).badge, None);
            assert!((plan(&claude, true).w - plan(&plain, true).w).abs() < f32::EPSILON);
        });
        out.textures_delta.clear();
    }

    fn keys(st: &StripState) -> Vec<&str> {
        st.order().iter().map(SessionKey::as_str).collect()
    }

    /// What the pulse of a chat that needs the user since `since_ms` asks of the clock at
    /// `now_ms`.
    fn pulse_wants(since_ms: u64, now_ms: u64, reduce: bool) -> Option<Class> {
        let ctx = egui::Context::default();
        let mut clock = motion::AnimClock::new(std::time::Instant::now(), now_ms);
        let mut actions = Vec::new();
        let mut r = row("a", 1);
        r.needs_you = true;
        r.state = RunKind::NeedsYou;
        r.state_since_ms = since_ms;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut fx = FrameCtx {
                now_ms,
                time_s: 0.0,
                clock: &mut clock,
                reduce_motion: reduce,
                last_event_at: None,
                density: crate::settings::Density::default(),
                opacity: 1.0,
                selected: None,
                actions: &mut actions,
            };
            let rect = Rect::from_min_size(pos2(10.0, 10.0), vec2(120.0, 24.0));
            needs_pulse(ui.painter(), rect, &r, &mut fx);
        });
        out.textures_delta.clear();
        clock.pending().map(|(_, class)| class)
    }

    #[test]
    fn the_needs_you_pulse_runs_once_on_arrival_frames() {
        let since = 50_000;
        let period = u64::try_from(motion::PULSE_PERIOD.as_millis()).expect("ms");
        assert_eq!(pulse_wants(since, since + 10, false), Some(Class::Arrival));
        assert_eq!(
            pulse_wants(since, since + period / 2, false),
            Some(Class::Arrival)
        );
        assert_eq!(pulse_wants(since, since + period, false), None, "once");
        assert_eq!(pulse_wants(since, since + 10 * period, false), None);
        assert_eq!(pulse_wants(since, since + 10, true), None, "Reduce Motion");
        assert_eq!(pulse_wants(0, 10, false), None, "no start known");
    }

    #[test]
    fn the_order_holds_still_under_the_pointer() {
        let mut st = StripState::default();
        st.arrange(&[row("a", 3), row("b", 2), row("c", 1)], false);
        assert_eq!(keys(&st), ["a", "b", "c"]);
        // c becomes the most recent while the pointer is over the strip: nothing moves, and a new
        // chat joins at the end.
        st.arrange(&[row("c", 9), row("a", 3), row("b", 2)], true);
        assert_eq!(keys(&st), ["a", "b", "c"]);
        st.arrange(&[row("d", 10), row("c", 9), row("a", 3)], true);
        assert_eq!(keys(&st), ["a", "c", "d"], "b left, d joined at the end");
        // The pointer leaves: the live order.
        st.arrange(&[row("d", 10), row("c", 9), row("a", 3)], false);
        assert_eq!(keys(&st), ["d", "c", "a"]);
    }

    #[test]
    fn the_order_holds_still_between_quick_switches() {
        let mut st = StripState::default();
        st.follow(&[row("a", 3), row("b", 2), row("c", 1)], 10.0);
        assert_eq!(keys(&st), ["a", "b", "c"]);
        // Ctrl+Tab to b; b works on and becomes the most recent: the next press still sees
        // a, b, c (and goes on to c).
        st.switched(10.0);
        st.follow(&[row("b", 9), row("a", 3), row("c", 1)], 10.5);
        assert_eq!(keys(&st), ["a", "b", "c"]);
        assert_eq!(
            crate::switcher::target(
                st.order(),
                Some(&SessionKey::new("b")),
                crate::switcher::Switch::Step(1)
            ),
            Some(SessionKey::new("c"))
        );
        // A moment later the live order is back.
        st.follow(
            &[row("b", 9), row("a", 3), row("c", 1)],
            10.0 + SWITCH_HOLD_S + 0.1,
        );
        assert_eq!(keys(&st), ["b", "a", "c"]);
    }
}
