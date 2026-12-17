//! The provider badge: a small, quiet tag naming the coding agent a chat runs in ("Claude",
//! "Claude · DeepSeek"), on strip chips, overview tiles and pop-out headers. It is drawn like
//! [`theme::chip`] (caption text on a faint surface), in neutral ink so it never competes with
//! a chat's state colour.

use std::sync::Arc;

use egui::{CornerRadius, Galley, Rect, pos2, vec2};

use crate::theme;

/// Horizontal padding inside the badge, each side.
const PAD_X: f32 = 5.0;

/// Height of the badge.
pub const H: f32 = 16.0;

/// The width of the badge reading `text`.
pub fn width(painter: &egui::Painter, text: &str) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), theme::caption(), *theme::FAINT)
        .size()
        .x
        + 2.0 * PAD_X
}

/// Paints the badge reading `text` with its left edge at `left`, centred on `cy`, at `opacity`;
/// returns its rect.
pub fn paint(painter: &egui::Painter, left: f32, cy: f32, text: &str, opacity: f32) -> Rect {
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        theme::caption(),
        theme::with_opacity(*theme::FAINT, opacity),
    );
    let r = Rect::from_min_size(
        pos2(left, cy - H / 2.0),
        vec2(galley.size().x + 2.0 * PAD_X, H),
    );
    painter.rect_filled(
        r,
        CornerRadius::same(theme::CHIP_ROUNDING),
        theme::with_opacity(theme::SURFACE_3, opacity),
    );
    painter.galley(
        pos2(r.min.x + PAD_X, r.center().y - galley.size().y / 2.0),
        galley,
        *theme::FAINT,
    );
    r
}

/// Paints the badge reading `text` right-aligned at `right` when at least `min_room` is left of
/// it from `left`; returns the badge's left edge (or `right` when it did not fit).
pub fn paint_right(
    painter: &egui::Painter,
    left: f32,
    right: f32,
    cy: f32,
    text: &str,
    min_room: f32,
    opacity: f32,
) -> f32 {
    let w = width(painter, text);
    if right - w - left < min_room {
        return right;
    }
    paint(painter, right - w, cy, text, opacity).min.x
}

/// The badge's text laid out, for callers that keep it between frames ([`paint_right_galley`]).
pub fn layout(painter: &egui::Painter, text: &str) -> Arc<Galley> {
    painter.layout_no_wrap(text.to_owned(), theme::caption(), *theme::FAINT)
}

/// The width of the badge showing `galley` ([`layout`]).
pub fn galley_width(galley: &Galley) -> f32 {
    galley.size().x + 2.0 * PAD_X
}

/// [`paint_right`] with the text laid out already ([`layout`]): lays out nothing.
pub fn paint_right_galley(
    painter: &egui::Painter,
    left: f32,
    right: f32,
    cy: f32,
    galley: &Arc<Galley>,
    min_room: f32,
    opacity: f32,
) -> f32 {
    let w = galley_width(galley);
    if right - w - left < min_room {
        return right;
    }
    let r = Rect::from_min_size(pos2(right - w, cy - H / 2.0), vec2(w, H));
    painter.rect_filled(
        r,
        CornerRadius::same(theme::CHIP_ROUNDING),
        theme::with_opacity(theme::SURFACE_3, opacity),
    );
    painter.galley_with_override_text_color(
        pos2(r.min.x + PAD_X, r.center().y - galley.size().y / 2.0),
        Arc::clone(galley),
        theme::with_opacity(*theme::FAINT, opacity),
    );
    r.min.x
}
