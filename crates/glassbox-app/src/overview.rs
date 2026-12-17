//! The overview: every chat shown at once, as tiles in the main window.
//!
//! A tile is a live mini view of one chat: its state, title and project, what it is doing now,
//! its last tool calls (the HUD card's rows), its latest research step when it researched in the
//! last few minutes ([`research_line`]), and the running time and cost when known. A click on a
//! tile shows the chat in the main view (and leaves the overview); its button pops it out.
//!
//! One column below [`TWO_COLUMNS_W`], two below [`THREE_COLUMNS_W`], else three; up to three
//! rows share the height, and more scroll.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{CornerRadius, Rect, Sense, Stroke, StrokeKind, UiBuilder, pos2, vec2};
use glassbox_core::event::SessionKey;
use glassbox_core::model::{Model, RunKind};
use glassbox_core::research::{ResearchTrail, TrailCache};

use crate::actions::UiAction;
use crate::activity::one_line;
use crate::badge;
use crate::chats::ChatRow;
use crate::glance::{self, Glance};
use crate::hud;
use crate::motion::FrameCtx;
use crate::theme::{self, icon};

/// Narrower than this: one column of tiles.
pub const TWO_COLUMNS_W: f32 = 560.0;
/// Narrower than this: two columns.
pub const THREE_COLUMNS_W: f32 = 900.0;
/// Rows of tiles that share the height before the overview scrolls.
pub const ROWS_SHOWN: usize = 3;
/// Shortest tile.
pub const MIN_TILE_H: f32 = 168.0;
/// The tallest a tile gets (a few chats do not stretch to fill the window).
pub const MAX_TILE_H: f32 = 228.0;
/// Space between tiles.
const GAP: f32 = 8.0;
/// Most tool rows a tile shows.
const TILE_ROWS: usize = 6;
/// Height of a tool row.
const ROW_H: f32 = 20.0;
/// A research step shows on its tile for this long after it happened.
pub const RESEARCH_RECENT_MS: u64 = 5 * 60 * 1000;
/// Most chats whose research trail is cached at once: more than the tiles a window shows, so
/// the tiles drawn every frame never push each other out (the least recently drawn goes).
const MAX_TRAILS: usize = 64;
/// The overview with no chat to show.
const EMPTY: &str = "No chats shown";

/// What the overview remembers between frames: each chat's research trail, rebuilt only when
/// its model changed.
#[derive(Default)]
pub struct OverviewState {
    /// Each chat's trail, with when it was last asked for ([`OverviewState::uses`]).
    trails: HashMap<SessionKey, (u64, TrailCache)>,
    uses: u64,
}

/// One tile's chat.
pub struct Tile<'a> {
    pub row: &'a ChatRow,
    /// The chat's model: its shard, else the app's global model (the tile shows its session).
    pub model: &'a Model,
    /// It has a window of its own.
    pub popped: bool,
}

/// Columns of tiles for an overview `w` points wide.
pub fn columns(w: f32) -> usize {
    if w < TWO_COLUMNS_W {
        1
    } else if w < THREE_COLUMNS_W {
        2
    } else {
        3
    }
}

/// The tiles' height for `n` tiles in `rect`: rows of up to [`ROWS_SHOWN`] share the height,
/// none shorter than [`MIN_TILE_H`].
pub fn tile_h(rect: Rect, n: usize) -> f32 {
    let cols = columns(rect.width());
    let rows = n.div_ceil(cols).clamp(1, ROWS_SHOWN);
    #[allow(clippy::cast_precision_loss)]
    let rows_f = rows as f32;
    ((rect.height() - GAP * (rows_f - 1.0)) / rows_f).clamp(MIN_TILE_H, MAX_TILE_H)
}

impl OverviewState {
    /// The research trail of `key` in `model`, cached.
    fn trail(&mut self, model: &Model, key: &SessionKey) -> Arc<ResearchTrail> {
        if !self.trails.contains_key(key)
            && self.trails.len() >= MAX_TRAILS
            && let Some(oldest) = self
                .trails
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(k, _)| k.clone())
        {
            self.trails.remove(&oldest);
        }
        self.uses += 1;
        let entry = self.trails.entry(key.clone()).or_default();
        entry.0 = self.uses;
        entry.1.get(model, key)
    }
}

/// The tile's research line: the step running now, else the latest one when it happened in the
/// last [`RESEARCH_RECENT_MS`] ("Searching \"egui viewports\"…", "Read docs.rs"), from
/// [`glassbox_core::research::trail`]; and whether it runs. This is the overview's slot for
/// research: the Research panel shows the whole trail.
pub fn research_line(
    st: &mut OverviewState,
    model: &Model,
    key: &SessionKey,
    now_ms: u64,
) -> Option<(String, bool)> {
    let trail = st.trail(model, key);
    if let Some(step) = trail.current_at(now_ms) {
        return Some((step.line(), true));
    }
    let recent = trail
        .rollup
        .last_ms
        .is_some_and(|at| now_ms.saturating_sub(at) <= RESEARCH_RECENT_MS);
    trail.latest().filter(|_| recent).map(|s| (s.line(), false))
}

/// Draws the overview of `tiles` into `rect`.
pub fn overview_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    st: &mut OverviewState,
    tiles: &[Tile<'_>],
    fx: &mut FrameCtx,
) {
    if rect.width() < 60.0 || rect.height() < 40.0 {
        return;
    }
    if tiles.is_empty() {
        theme::empty_state(
            ui.painter(),
            rect,
            icon::SQUARES_FOUR,
            EMPTY,
            crate::strip::add_hint(),
        );
        return;
    }
    let cols = columns(rect.width());
    let h = tile_h(rect, tiles.len());
    #[allow(clippy::cast_precision_loss)]
    let w = (rect.width() - GAP * (cols as f32 - 1.0)) / cols as f32;
    let rows = tiles.len().div_ceil(cols);
    #[allow(clippy::cast_precision_loss)]
    let content_h = rows as f32 * h + GAP * (rows as f32 - 1.0);
    let mut child = ui.new_child(UiBuilder::new().id_salt("gb_overview").max_rect(rect));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    // A solid bar shows when tiles are out of view (a floating one hides until hovered).
    child.spacing_mut().scroll = egui::style::ScrollStyle::solid();
    egui::ScrollArea::vertical()
        .id_salt("gb_overview_scroll")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            let (area, _) = ui.allocate_exact_size(vec2(rect.width(), content_h), Sense::hover());
            for (i, tile) in tiles.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let (c, r) = ((i % cols) as f32, (i / cols) as f32);
                let tr =
                    Rect::from_min_size(area.min + vec2(c * (w + GAP), r * (h + GAP)), vec2(w, h));
                if ui.is_rect_visible(tr) {
                    tile_ui(ui, tr, st, tile, fx);
                }
            }
        });
}

/// One tile.
fn tile_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    st: &mut OverviewState,
    tile: &Tile<'_>,
    fx: &mut FrameCtx,
) {
    let row = tile.row;
    let key = &row.key;
    let g = glance::build(tile.model, Some(key), fx.now_ms);
    let resp = ui.interact(rect, ui.scope_id().with(("tile", key)), Sense::click());
    let label = format!("Open {}", row.title);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    let opacity = fx.opacity;
    let painter = ui.painter_at(rect);
    let hovered = resp.hovered();
    if hovered {
        theme::card_focused(&painter, rect, opacity);
    } else {
        theme::card(&painter, rect, opacity);
    }
    let kind = g.shown_kind();
    if row.needs_you || kind == RunKind::NeedsYou {
        painter.rect_stroke(
            rect,
            CornerRadius::same(theme::ROUNDING),
            Stroke::new(1.0, theme::tint(theme::STATE_NEEDS, 0.8 * opacity)),
            StrokeKind::Inside,
        );
    }
    let inner = rect.shrink2(vec2(theme::PAD + 2.0, 10.0));
    // The pop-out button at the top right.
    let btn = Rect::from_min_size(
        pos2(inner.max.x - (theme::CONTROL_H + 2.0), inner.min.y - 2.0),
        vec2(theme::CONTROL_H + 2.0, theme::CONTROL_H),
    );
    let tip = if tile.popped {
        "Bring its window forward"
    } else {
        "Pop out into its own window"
    };
    let popped = ui
        .scope_builder(UiBuilder::new().max_rect(btn), |ui| {
            theme::icon_button(ui, icon::PICTURE_IN_PICTURE, tile.popped, true, tip).clicked()
        })
        .inner;
    if popped {
        fx.actions.push(UiAction::PopOut(key.clone()));
    } else if resp.clicked() {
        fx.actions.push(UiAction::ShowChat(Some(key.clone())));
        fx.actions.push(UiAction::SetOverview(false));
    }

    // The state and the title.
    let cy = inner.min.y + 11.0;
    let r = 6.0;
    let color = glance::state_color(kind);
    let spin = if kind == RunKind::Working && !fx.reduce_motion {
        fx.clock
            .want_in(std::time::Duration::ZERO, crate::motion::Class::Indicator);
        #[allow(clippy::cast_possible_truncation)]
        let t = fx.time_s.fract() as f32;
        t
    } else {
        0.0
    };
    theme::state_glyph(
        &painter,
        pos2(inner.min.x + r, cy),
        r,
        glance::state_glyph(kind, spin),
        theme::with_opacity(color, opacity),
    );
    let mut x = inner.min.x + 2.0 * r + 8.0;
    let mut right = btn.min.x - 6.0;
    if let Some(b) = row.badge() {
        let left = badge::paint_right(&painter, x, right, cy, &b, 120.0, opacity);
        if left < right {
            right = left - 8.0;
        }
    }
    let word = state_word(kind);
    let wg = painter.layout_no_wrap(
        word,
        theme::small(),
        theme::with_opacity(state_ink(kind), opacity),
    );
    if right - x > wg.size().x + 60.0 {
        let ww = wg.size().x;
        painter.galley(pos2(x, cy - wg.size().y / 2.0), wg, *theme::TEXT);
        x += ww + 8.0;
    }
    let title = one_line(
        &painter,
        row.title.clone(),
        theme::label(),
        theme::with_opacity(theme::TEXT, opacity),
        (right - x).max(1.0),
    );
    let tw = title.size().x;
    painter.galley(pos2(x, cy - title.size().y / 2.0), title, *theme::TEXT);
    if let Some(p) = &row.project {
        let px = x + tw + 8.0;
        if right - px >= 40.0 {
            let pg = one_line(
                &painter,
                p.clone(),
                theme::caption(),
                theme::with_opacity(theme::FAINT, opacity),
                right - px,
            );
            painter.galley(pos2(px, cy - pg.size().y / 2.0), pg, *theme::TEXT);
        }
    }

    // What it does now.
    let mut y = cy + 16.0;
    let ink = if g.settling {
        theme::FAINT
    } else {
        theme::TEXT
    };
    let line = one_line(
        &painter,
        g.headline.clone(),
        theme::small(),
        theme::with_opacity(ink, opacity),
        inner.width(),
    );
    painter.galley(pos2(inner.min.x, y), line, *theme::TEXT);
    y += 18.0;
    // Its research, when recent.
    if let Some((text, running)) = research_line(st, tile.model, key, fx.now_ms) {
        let ig = painter.layout_no_wrap(
            icon::MAGNIFYING_GLASS.to_owned(),
            egui::FontId::proportional(12.0),
            theme::with_opacity(theme::INFO, opacity),
        );
        painter.galley(pos2(inner.min.x, y + 1.0), ig, *theme::TEXT);
        let rg = one_line(
            &painter,
            text,
            theme::small(),
            theme::with_opacity(if running { theme::INFO } else { theme::DIM }, opacity),
            inner.width() - 18.0,
        );
        painter.galley(pos2(inner.min.x + 18.0, y), rg, *theme::TEXT);
        y += 18.0;
    }

    // The footer: time and cost.
    let footer = footer_text(&g, row);
    let footer_h = if footer.is_empty() { 0.0 } else { 18.0 };
    if !footer.is_empty() {
        let fg = one_line(
            &painter,
            footer,
            theme::num(11.0),
            theme::with_opacity(theme::FAINT, opacity),
            inner.width(),
        );
        painter.galley(
            pos2(inner.max.x - fg.size().x, inner.max.y - fg.size().y),
            fg,
            *theme::TEXT,
        );
    }
    // The last tool calls, as many as fit.
    let rows_rect = Rect::from_min_max(
        pos2(inner.min.x, y + 4.0),
        pos2(inner.max.x, inner.max.y - footer_h),
    );
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fit = ((rows_rect.height() / ROW_H).floor().max(0.0) as usize).min(TILE_ROWS);
    if fit > 0 {
        let calls = hud::recent_calls(tile.model, &g, fit);
        if !calls.is_empty() {
            hud::tool_rows(&painter, rows_rect, ROW_H, &calls, fx);
        }
    }
}

/// The tile's footer: the running timer (or how long the turn took), the cost, and whether its
/// history is still loading.
fn footer_text(g: &Glance, row: &ChatRow) -> String {
    let mut parts = Vec::new();
    if row.loading {
        parts.push("Loading history\u{2026}".to_owned());
    }
    if let Some(t) = &g.timer {
        parts.push(t.clone());
    } else if let Some(ms) = g.took_ms {
        parts.push(glance::duration_words(ms));
    }
    if let Some(c) = &g.cost {
        parts.push(c.clone());
    }
    parts.join(" \u{b7} ")
}

fn state_word(kind: RunKind) -> String {
    let w = glance::kind_words(kind);
    let mut c = w.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

fn state_ink(kind: RunKind) -> egui::Color32 {
    if kind == RunKind::Idle {
        *theme::FAINT
    } else {
        glance::state_color(kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_by_width_and_rows_share_the_height() {
        assert_eq!(columns(360.0), 1);
        assert_eq!(columns(700.0), 2);
        assert_eq!(columns(1400.0), 3);
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(1400.0, 640.0));
        // 3 tiles: one row, as tall as a tile gets.
        assert!((tile_h(r, 3) - MAX_TILE_H).abs() < 0.5);
        // 9 tiles: three rows share it; 20 tiles: still three rows' height, the rest scroll.
        let three = (640.0 - 2.0 * GAP) / 3.0;
        assert!(three < MAX_TILE_H);
        assert!((tile_h(r, 9) - three).abs() < 0.5);
        assert!((tile_h(r, 20) - three).abs() < 0.5);
        // Never shorter than a tile can be.
        let short = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0));
        assert!((tile_h(short, 5) - MIN_TILE_H).abs() < 0.5);
    }

    /// Many tiles drawn every frame, the model unchanged: no trail is built again.
    #[test]
    fn trails_of_many_tiles_are_built_once() {
        let mut st = OverviewState::default();
        let model = Model::new(10);
        let keys: Vec<SessionKey> = (0..20).map(|i| SessionKey::new(format!("c{i}"))).collect();
        let first: Vec<Arc<ResearchTrail>> = keys.iter().map(|k| st.trail(&model, k)).collect();
        for _ in 0..3 {
            for (k, t) in keys.iter().zip(&first) {
                assert!(Arc::ptr_eq(&st.trail(&model, k), t), "{k:?} rebuilt");
            }
        }
        // Bounded: the least recently drawn go.
        for i in 0..(MAX_TRAILS + 10) {
            st.trail(&model, &SessionKey::new(format!("more{i}")));
        }
        assert_eq!(st.trails.len(), MAX_TRAILS);
        assert!(!st.trails.contains_key(&keys[0]));
    }
}
