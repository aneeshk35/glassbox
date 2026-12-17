//! The overview: every chat shown at once, as tiles in the main window.
//!
//! A tile is a live mini view of one chat, Small, Medium or Large ([`TileSize`], packed by
//! [`glassbox_core::tiles::pack`] into cells of about 200 points; Medium is the default and the
//! size tiles always had):
//!
//! - **Small:** its state, provider badge, title and what it is doing now.
//! - **Medium:** adds its last tool calls (the HUD card's rows), its latest research step when it
//!   researched in the last few minutes ([`research_line`]), and the running time and cost.
//! - **Large:** adds a preview: the latest command's output, else the file it last changed, else
//!   more tool calls.
//!
//! A click on a tile shows the chat in the main view (and leaves the overview); its button pops
//! it out. Drag a tile to move it (a ghost follows the pointer, the tile it would take the place
//! of is outlined; Esc cancels), drag its corner grip to make it Small, Medium or Large, or pick a
//! size from its right-click menu. Tiles slide to their new places after a drop (on the app's
//! clock, [`crate::motion::BASE`]; snapped with Reduce Motion). The order and sizes are kept in
//! `state.json` (`overview.tiles`): the app takes them from [`OverviewState::take_commit`]. Until
//! a tile is dropped the tiles follow the chip bar's order (pinned first); a drop places every
//! tile shown, and placed tiles keep their order ahead of chats turned on later. A size chosen
//! for a tile not placed is kept without placing it.
//!
//! Up to three rows share the height, and more scroll. Drawing allocates no buffers per frame
//! (the order, sizes and packing are reused), each tile's glance, research line, footer and
//! preview are built again only when its chat changed or a quarter second passed, and its own
//! lines of text are laid out again only when they or their look change ([`LineMemo`]).

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Instant;

use egui::{
    Color32, CornerRadius, FontId, Galley, Rect, Sense, Stroke, StrokeKind, UiBuilder, Vec2, pos2,
    vec2,
};
use glassbox_core::event::SessionKey;
use glassbox_core::model::{Model, RunKind, ToolCall};
use glassbox_core::research::{ResearchTrail, TrailCache};
use glassbox_core::tiles::{self, Cell, TileSize};

use crate::actions::UiAction;
use crate::activity::one_line;
use crate::badge;
use crate::chats::ChatRow;
use crate::glance::{self, Glance};
use crate::hud;
use crate::motion::{self, Class, FrameCtx};
use crate::theme::{self, icon};
use crate::ui_state;

/// Rows of tiles that share the height before the overview scrolls.
pub const ROWS_SHOWN: usize = 3;
/// Shortest cell.
pub const MIN_TILE_H: f32 = 168.0;
/// The tallest a cell gets (a few chats do not stretch to fill the window).
pub const MAX_TILE_H: f32 = 228.0;
/// Space between tiles.
const GAP: f32 = tiles::GAP;
/// Most tool rows a Medium tile shows.
const TILE_ROWS: usize = 6;
/// Most tool rows a Large tile shows.
const LARGE_ROWS: usize = 14;
/// Height of a tool row.
const ROW_H: f32 = 20.0;
/// Size of the resize grip in a tile's bottom-right corner.
const GRIP: f32 = 14.0;
/// Most lines a Large tile's preview shows.
const PREVIEW_LINES: usize = 12;
/// The distance between the preview's lines.
const PREVIEW_LINE_H: f32 = 14.0;
/// A research step shows on its tile for this long after it happened.
pub const RESEARCH_RECENT_MS: u64 = 5 * 60 * 1000;
/// Most chats whose research trail or glance is cached at once: more than the tiles a window
/// shows, so the tiles drawn every frame never push each other out (the least recently drawn
/// goes).
const MAX_TRAILS: usize = 64;
/// A tile's glance is built again at most this often while its chat does not change.
const GLANCE_EVERY_MS: u64 = 250;
/// The overview with no chat to show.
const EMPTY: &str = "No chats shown";

/// A tile being dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TileDrag {
    /// Its place in the order, looked up again each frame by its chat
    /// ([`OverviewState::held`]).
    from: usize,
    /// Where the pointer took hold of it, from its top-left.
    grab: Vec2,
    /// Esc was pressed: nothing happens on release.
    cancelled: bool,
}

/// A tile being resized by its grip.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TileResize {
    /// Its place in the order, looked up again each frame by its chat
    /// ([`OverviewState::held`]).
    at: usize,
    /// The size it snaps to now.
    size: TileSize,
}

/// Tiles sliding to their places after a drop: where each chat's tile was.
struct Settle {
    start: Option<Instant>,
    from: HashMap<SessionKey, Rect>,
}

/// Text laid out once and drawn again while what it is made of stays the same, so a frame that
/// changes nothing lays out (and allocates) nothing for it.
#[derive(Debug, Default)]
pub(crate) struct LineMemo {
    /// What `galley` was made from (text, look, width, scale and [`theme::epoch`]).
    key: u64,
    galley: Option<Arc<Galley>>,
}

impl LineMemo {
    /// `text` on one line in `font` and `color`, cut with `…` to `max_w` (see [`one_line`]).
    pub(crate) fn line(
        &mut self,
        painter: &egui::Painter,
        text: &str,
        font: &FontId,
        color: Color32,
        max_w: f32,
    ) -> Arc<Galley> {
        self.get(painter, (text, font, color, max_w.to_bits(), 1u8), || {
            one_line(painter, text.to_owned(), font.clone(), color, max_w)
        })
    }

    /// `text` as it is, line after line `line_h` apart, in `font` and `color`.
    fn block(
        &mut self,
        painter: &egui::Painter,
        text: &str,
        font: &FontId,
        color: Color32,
        line_h: f32,
    ) -> Arc<Galley> {
        self.get(painter, (text, font, color, line_h.to_bits(), 2u8), || {
            let mut format = egui::TextFormat::simple(font.clone(), color);
            format.line_height = Some(line_h);
            painter.layout_job(egui::text::LayoutJob::single_section(
                text.to_owned(),
                format,
            ))
        })
    }

    /// The galley made by `make` from what `what` says, made again only when that or the scale or
    /// the palette changed.
    fn get(
        &mut self,
        painter: &egui::Painter,
        what: impl Hash,
        make: impl FnOnce() -> Arc<Galley>,
    ) -> Arc<Galley> {
        let mut h = DefaultHasher::new();
        what.hash(&mut h);
        painter.pixels_per_point().to_bits().hash(&mut h);
        theme::epoch().hash(&mut h);
        let key = h.finish();
        if self.key != key {
            self.key = key;
            self.galley = None;
        }
        Arc::clone(self.galley.get_or_insert_with(make))
    }
}

/// A tile's lines of text, laid out once ([`LineMemo`]).
#[derive(Default)]
struct TileLines {
    word: LineMemo,
    title: LineMemo,
    project: LineMemo,
    headline: LineMemo,
    research_icon: LineMemo,
    research: LineMemo,
    footer: LineMemo,
    preview: LineMemo,
}

/// A tile's glance, research line, footer and preview, with when they were made, and its laid
/// out text.
struct TileCache {
    /// When it was last asked for ([`OverviewState::uses`]).
    used: u64,
    /// The model's last sequence number when it was made.
    seq: u64,
    /// The time slot ([`GLANCE_EVERY_MS`]) its glance was built for.
    slot: u64,
    glance: Glance,
    /// The Large tile's preview (`Some(None)`: nothing to preview), made when first asked for.
    preview: Option<Option<String>>,
    /// The Medium and Large tile's research line ([`research_line`]), made when first asked for
    /// in this time slot.
    research: Option<Option<(String, bool)>>,
    /// The footer ([`footer_text`]) and whether the chat's history was loading when it was made.
    footer: String,
    loading: bool,
    lines: TileLines,
}

/// What the overview remembers between frames: each chat's research trail and glance (rebuilt
/// only when its model changed), the buffers the grid is packed into, and a drag in progress.
#[derive(Default)]
pub struct OverviewState {
    /// Each chat's trail, with when it was last asked for ([`OverviewState::uses`]).
    trails: HashMap<SessionKey, (u64, TrailCache)>,
    /// Each chat's glance: when it was last asked for, the model's last sequence number and the
    /// time slot it was built for.
    glances: HashMap<SessionKey, TileCache>,
    uses: u64,
    /// The rows in tile order, their sizes, a scratch flag per row, and the packing.
    order: Vec<usize>,
    sizes: Vec<TileSize>,
    taken: Vec<bool>,
    masks: Vec<u64>,
    cells: Vec<Cell>,
    drag: Option<TileDrag>,
    resize: Option<TileResize>,
    /// The chat of the tile being dragged or resized: the rows' order (the chip bar's) can
    /// change under the pointer, so its place is found again by it ([`OverviewState::arrange`]).
    held: Option<SessionKey>,
    settle: Option<Settle>,
    /// The tiles' new order and sizes, for `state.json`.
    commit: Option<Vec<ui_state::Tile>>,
}

/// What the overview draws.
pub struct OverviewCx<'a> {
    /// The chats shown.
    pub rows: &'a [ChatRow],
    /// A chat's model: its shard, else the app's global model (the tile shows its session).
    pub model_for: &'a dyn Fn(&SessionKey) -> &'a Model,
    /// The chats with a window of their own.
    pub popped: &'a [SessionKey],
    /// The tiles' order and sizes as kept in `state.json`.
    pub saved: &'a [ui_state::Tile],
    /// Pack densely (fill holes, changing the reading order).
    pub dense: bool,
}

/// The cells' height for a grid of `rows` rows in `rect`: up to [`ROWS_SHOWN`] share the
/// height, none shorter than [`MIN_TILE_H`] or taller than [`MAX_TILE_H`].
pub fn cell_h(rect: Rect, rows: usize) -> f32 {
    let rows = rows.clamp(1, ROWS_SHOWN);
    #[allow(clippy::cast_precision_loss)]
    let rows_f = rows as f32;
    ((rect.height() - GAP * (rows_f - 1.0)) / rows_f).clamp(MIN_TILE_H, MAX_TILE_H)
}

/// Where `cell` is in a grid at `origin` whose cells are `cw` × `ch`.
fn cell_rect(cell: Cell, origin: egui::Pos2, cw: f32, ch: f32) -> Rect {
    let (c, r, w, h) = (
        f32::from(cell.col),
        f32::from(cell.row),
        f32::from(cell.w),
        f32::from(cell.h),
    );
    Rect::from_min_size(
        origin + vec2(c * (cw + GAP), r * (ch + GAP)),
        vec2(w * cw + (w - 1.0) * GAP, h * ch + (h - 1.0) * GAP),
    )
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
        if let Some(entry) = self.trails.get_mut(key) {
            entry.0 = self.uses;
            return entry.1.get(model, key);
        }
        let entry = self.trails.entry(key.clone()).or_default();
        entry.0 = self.uses;
        entry.1.get(model, key)
    }

    /// Brings the cache of `row`'s tile up to date at `now_ms`: its glance and footer, built
    /// again only when the model changed or [`GLANCE_EVERY_MS`] passed (or, for the footer, when
    /// its history started or stopped loading); its research line when `size` shows one, and its
    /// Large tile's preview (made again only when the model changed). The key is cloned only for
    /// a chat not cached yet.
    fn refresh(&mut self, model: &Model, row: &ChatRow, now_ms: u64, size: TileSize) {
        let key = &row.key;
        let (seq, slot) = (model.last_seq(), now_ms / GLANCE_EVERY_MS);
        let fresh = self
            .glances
            .get(key)
            .is_some_and(|e| e.seq == seq && e.slot == slot);
        // The research line goes with the glance's time slot.
        let research = (size != TileSize::Small
            && !(fresh && self.glances.get(key).is_some_and(|e| e.research.is_some())))
        .then(|| research_line(self, model, key, now_ms));
        if !self.glances.contains_key(key) {
            if self.glances.len() >= MAX_TRAILS
                && let Some(oldest) = self
                    .glances
                    .iter()
                    .min_by_key(|(_, e)| e.used)
                    .map(|(k, _)| k.clone())
            {
                self.glances.remove(&oldest);
            }
            let glance = glance::build(model, Some(key), now_ms);
            self.glances.insert(
                key.clone(),
                TileCache {
                    used: 0,
                    seq,
                    slot,
                    footer: footer_text(&glance, row),
                    loading: row.loading,
                    glance,
                    preview: None,
                    research: None,
                    lines: TileLines::default(),
                },
            );
        }
        self.uses += 1;
        let Some(e) = self.glances.get_mut(key) else {
            return;
        };
        e.used = self.uses;
        if e.seq != seq {
            e.preview = None;
        }
        if e.seq != seq || e.slot != slot {
            e.seq = seq;
            e.slot = slot;
            e.glance = glance::build(model, Some(key), now_ms);
            e.research = None;
            e.footer = footer_text(&e.glance, row);
            e.loading = row.loading;
        } else if e.loading != row.loading {
            e.footer = footer_text(&e.glance, row);
            e.loading = row.loading;
        }
        if let Some(r) = research {
            e.research = Some(r);
        }
        if size == TileSize::Large && e.preview.is_none() {
            e.preview = Some(preview_text(model, key));
        }
    }

    /// The tiles' new order and sizes, once (after a drop, a resize or a size picked).
    pub fn take_commit(&mut self) -> Option<Vec<ui_state::Tile>> {
        self.commit.take()
    }

    /// A tile is being dragged or resized (Esc is the drag's, not the overview's).
    pub fn busy(&self) -> bool {
        self.drag.is_some() || self.resize.is_some()
    }

    /// Puts the rows of `cx` in tile order with their sizes (into the reused buffers): the tiles
    /// placed by dragging in their kept order, then the rest in the rows' own order (the chip
    /// bar's), each at its kept size.
    fn arrange(&mut self, cx: &OverviewCx<'_>) {
        self.order.clear();
        self.sizes.clear();
        self.taken.clear();
        self.taken.resize(cx.rows.len(), false);
        for t in cx.saved.iter().filter(|t| !t.unplaced) {
            if let Some(i) = cx.rows.iter().position(|r| r.key.as_str() == t.chat)
                && !self.taken[i]
            {
                self.taken[i] = true;
                self.order.push(i);
                self.sizes.push(t.size.into());
            }
        }
        for (i, row) in cx.rows.iter().enumerate() {
            if !self.taken[i] {
                self.order.push(i);
                self.sizes.push(
                    cx.saved
                        .iter()
                        .find(|t| t.chat == row.key.as_str())
                        .map_or_else(TileSize::default, |t| t.size.into()),
                );
            }
        }
        self.follow_held(cx);
    }

    /// Keeps a drag or a resize on its chat's tile: its place in the new order, or nothing to
    /// hold when the chat is no longer shown.
    fn follow_held(&mut self, cx: &OverviewCx<'_>) {
        if !self.busy() {
            self.held = None;
            return;
        }
        let at = self.held.as_ref().and_then(|key| {
            self.order
                .iter()
                .position(|i| cx.rows.get(*i).is_some_and(|r| r.key == *key))
        });
        match at {
            Some(k) => {
                if let Some(d) = &mut self.drag {
                    d.from = k;
                }
                if let Some(r) = &mut self.resize {
                    r.at = k;
                }
            }
            None => {
                self.drag = None;
                self.resize = None;
                self.held = None;
            }
        }
    }

    /// Asks the app to keep the tiles in their order now (a tile was dropped: every tile shown
    /// is placed), with the remembered tiles of chats not shown after them.
    fn commit_order(&mut self, cx: &OverviewCx<'_>) {
        let mut tiles: Vec<ui_state::Tile> = self
            .order
            .iter()
            .zip(&self.sizes)
            .map(|(i, s)| ui_state::Tile {
                chat: cx.rows[*i].key.as_str().to_owned(),
                size: (*s).into(),
                unplaced: false,
            })
            .collect();
        tiles.extend(
            cx.saved
                .iter()
                .filter(|t| !cx.rows.iter().any(|r| r.key.as_str() == t.chat))
                .cloned(),
        );
        self.commit = Some(tiles);
    }

    /// Asks the app to keep `size` for the tile at `at` in the order. Only its size: a tile not
    /// placed by dragging stays unplaced (it keeps following the chip bar), and no other tile
    /// becomes placed.
    fn commit_size(&mut self, cx: &OverviewCx<'_>, at: usize, size: TileSize) {
        let Some(row) = self.order.get(at).and_then(|i| cx.rows.get(*i)) else {
            return;
        };
        let chat = row.key.as_str();
        let mut tiles = cx.saved.to_vec();
        match tiles.iter_mut().find(|t| t.chat == chat) {
            Some(t) => t.size = size.into(),
            None => tiles.push(ui_state::Tile {
                chat: chat.to_owned(),
                size: size.into(),
                unplaced: true,
            }),
        }
        self.commit = Some(tiles);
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

/// Draws the overview of `cx`'s chats into `rect`.
pub fn overview_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    st: &mut OverviewState,
    cx: &OverviewCx<'_>,
    fx: &mut FrameCtx,
) {
    if rect.width() < 60.0 || rect.height() < 40.0 {
        return;
    }
    if cx.rows.is_empty() {
        theme::empty_state(
            ui.painter(),
            rect,
            icon::SQUARES_FOUR,
            EMPTY,
            crate::strip::add_hint(),
        );
        return;
    }
    st.arrange(cx);
    let cols = tiles::cols_for(rect.width());
    let mut sizes = std::mem::take(&mut st.sizes);
    let rows = tiles::pack(cols, &sizes, cx.dense, &mut st.masks, &mut st.cells);
    std::mem::swap(&mut st.sizes, &mut sizes);
    let ch = cell_h(rect, rows);
    #[allow(clippy::cast_precision_loss)]
    let content_h = rows as f32 * ch + GAP * (rows as f32 - 1.0);
    // Esc during a drag or a resize is theirs alone (consumed, so nothing else acts on it).
    let busy = st.busy();
    let (pointer, released, esc) = ui.input_mut(|i| {
        (
            i.pointer.latest_pos(),
            i.pointer.any_released() || !i.pointer.any_down(),
            busy && i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
        )
    });
    if esc {
        if let Some(d) = &mut st.drag {
            d.cancelled = true;
        }
        st.resize = None;
    }
    let now = fx.clock.now();
    let mut child = ui.new_child(UiBuilder::new().id_salt("gb_overview").max_rect(rect));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    // A solid bar shows when tiles are out of view (a floating one hides until hovered).
    child.spacing_mut().scroll = egui::style::ScrollStyle::solid();
    egui::ScrollArea::vertical()
        .id_salt("gb_overview_scroll")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            // Clear of the scroll bar when there is one.
            let w = ui.available_width().min(rect.width());
            #[allow(clippy::cast_precision_loss)]
            let cw = (w - GAP * (cols as f32 - 1.0)) / cols as f32;
            let (area, _) = ui.allocate_exact_size(vec2(w, content_h), Sense::hover());
            // Where a dragged tile would go.
            let target = st.drag.filter(|d| !d.cancelled).and_then(|_| {
                let p = pointer?;
                let (c, r) = tiles::cell_at_point(p.x - area.min.x, p.y - area.min.y, cw, ch);
                Some(tiles::drop_index(
                    &st.cells,
                    c.min(cols.saturating_sub(1)),
                    r,
                ))
            });
            // Tiles settling after a drop slide from where they were.
            let t = st.settle.as_mut().map(|s| {
                let start = *s.start.get_or_insert(now);
                now.saturating_duration_since(start).as_secs_f32() / motion::BASE.as_secs_f32()
            });
            if t.is_some_and(|t| t >= 1.0) || fx.reduce_motion {
                st.settle = None;
            } else if t.is_some() {
                fx.clock.want_in(std::time::Duration::ZERO, Class::Arrival);
            }
            for k in 0..st.order.len() {
                let (Some(cell), Some(&i)) = (st.cells.get(k).copied(), st.order.get(k)) else {
                    continue;
                };
                let row = &cx.rows[i];
                let mut tr = cell_rect(cell, area.min, cw, ch);
                if let (Some(s), Some(t)) = (&st.settle, t)
                    && let Some(from) = s.from.get(&row.key)
                {
                    let e = motion::standard(t);
                    tr = Rect::from_min_max(from.min.lerp(tr.min, e), from.max.lerp(tr.max, e));
                }
                if !ui.is_rect_visible(tr) {
                    continue;
                }
                let model = (cx.model_for)(&row.key);
                let tile = TileCx {
                    row,
                    model,
                    popped: cx.popped.contains(&row.key),
                    size: st.sizes[k],
                    dragged: st.drag.is_some_and(|d| d.from == k && !d.cancelled),
                    target: target.is_some_and(|t| st.drag.is_some_and(|d| d.from != t) && t == k),
                };
                let out = tile_ui(ui, tr, st, &tile, fx);
                if out.drag_started && st.resize.is_none() {
                    st.drag = Some(TileDrag {
                        from: k,
                        grab: pointer.map_or(Vec2::ZERO, |p| p - tr.min),
                        cancelled: false,
                    });
                    st.held = Some(row.key.clone());
                }
                if out.grip_started {
                    st.drag = None;
                    st.resize = Some(TileResize {
                        at: k,
                        size: st.sizes[k],
                    });
                    st.held = Some(row.key.clone());
                }
                if let Some(r) = st.resize.filter(|r| r.at == k)
                    && let Some(p) = pointer
                {
                    // The grip follows the pointer: the size it snaps to, outlined.
                    let w = (p.x - tr.min.x + GAP) / (cw + GAP);
                    let h = (p.y - tr.min.y + GAP) / (ch + GAP);
                    let size = TileSize::snap(w, h);
                    st.resize = Some(TileResize { size, ..r });
                    let (sw, sh) = size.span(cols);
                    #[allow(clippy::cast_possible_truncation)]
                    let ghost = cell_rect(
                        Cell {
                            w: sw as u16,
                            h: sh as u16,
                            ..cell
                        },
                        area.min,
                        cw,
                        ch,
                    );
                    ui.painter().rect_stroke(
                        ghost,
                        CornerRadius::same(theme::ROUNDING),
                        Stroke::new(1.5, theme::ACCENT),
                        StrokeKind::Inside,
                    );
                }
                if let Some(size) = out.picked {
                    st.commit_size(cx, k, size);
                }
            }
            // The ghost of a dragged tile follows the pointer.
            if let Some(d) = st.drag.filter(|d| !d.cancelled)
                && let (Some(p), Some(&i)) = (pointer, st.order.get(d.from))
            {
                let size = st
                    .cells
                    .get(d.from)
                    .map_or(vec2(cw, ch), |c| cell_rect(*c, area.min, cw, ch).size());
                let ghost = Rect::from_min_size(p - d.grab, size.min(vec2(cw, ch)));
                paint_ghost(ui.ctx(), ghost, &cx.rows[i]);
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            if released {
                if let Some(d) = st.drag.take()
                    && !d.cancelled
                    && let Some(to) = target
                    && to != d.from
                {
                    // Where each tile was, to slide from.
                    let from: HashMap<SessionKey, Rect> = st
                        .order
                        .iter()
                        .zip(&st.cells)
                        .map(|(i, c)| (cx.rows[*i].key.clone(), cell_rect(*c, area.min, cw, ch)))
                        .collect();
                    tiles::move_item(&mut st.order, d.from, to);
                    tiles::move_item(&mut st.sizes, d.from, to);
                    st.commit_order(cx);
                    if !fx.reduce_motion {
                        st.settle = Some(Settle { start: None, from });
                    }
                }
                if let Some(r) = st.resize.take()
                    && st.sizes.get(r.at).is_some_and(|s| *s != r.size)
                {
                    st.commit_size(cx, r.at, r.size);
                }
            }
        });
}

/// One tile's chat and how it is drawn.
struct TileCx<'a> {
    row: &'a ChatRow,
    model: &'a Model,
    /// It has a window of its own.
    popped: bool,
    size: TileSize,
    /// It is being dragged (drawn faint in its place).
    dragged: bool,
    /// A dragged tile would take its place.
    target: bool,
}

/// What a tile reported.
#[derive(Default)]
struct TileOut {
    drag_started: bool,
    grip_started: bool,
    /// A size picked from its menu.
    picked: Option<TileSize>,
}

/// The ghost of a dragged tile: a card with its title, on top of everything.
fn paint_ghost(ctx: &egui::Context, rect: Rect, row: &ChatRow) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::unique("gb_overview_ghost"),
    ));
    painter.rect_filled(
        rect,
        CornerRadius::same(theme::ROUNDING),
        theme::with_opacity(theme::PANEL, 0.85),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(theme::ROUNDING),
        Stroke::new(1.5, theme::ACCENT),
        StrokeKind::Inside,
    );
    let inner = rect.shrink2(vec2(theme::PAD + 2.0, 10.0));
    let title = one_line(
        &painter,
        row.title.clone(),
        theme::label(),
        *theme::TEXT,
        inner.width().max(1.0),
    );
    painter.galley(inner.min, title, *theme::TEXT);
}

/// One tile.
fn tile_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    st: &mut OverviewState,
    tile: &TileCx<'_>,
    fx: &mut FrameCtx,
) -> TileOut {
    let mut out = TileOut::default();
    let row = tile.row;
    let key = &row.key;
    let resp = ui.interact(
        rect,
        ui.scope_id().with(("tile", key)),
        Sense::click_and_drag(),
    );
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Open {}", row.title))
    });
    out.drag_started = resp.drag_started();
    let opacity = if tile.dragged {
        0.35 * fx.opacity
    } else {
        fx.opacity
    };
    let painter = ui.painter_at(rect);
    if resp.hovered() || tile.target {
        theme::card_focused(&painter, rect, opacity);
    } else {
        theme::card(&painter, rect, opacity);
    }
    if tile.target {
        painter.rect_stroke(
            rect,
            CornerRadius::same(theme::ROUNDING),
            Stroke::new(2.0, theme::ACCENT),
            StrokeKind::Inside,
        );
    }
    // Its size, from the right-click menu.
    resp.context_menu(|ui| {
        ui.label(egui::RichText::new("Tile size").color(theme::FAINT));
        for s in TileSize::ALL {
            if ui.radio(tile.size == s, s.label()).clicked() {
                if s != tile.size {
                    out.picked = Some(s);
                }
                ui.close();
            }
        }
    });
    // Its glance, research line (Medium and Large, when recent), footer and preview (Large),
    // cached, and its text as laid out last frame.
    st.refresh(tile.model, row, fx.now_ms, tile.size);
    let Some(TileCache {
        glance: g,
        preview,
        research,
        footer,
        lines,
        ..
    }) = st.glances.get_mut(key)
    else {
        return out;
    };
    let g = &*g;
    let research = research
        .as_ref()
        .and_then(Option::as_ref)
        .filter(|_| tile.size != TileSize::Small);
    let preview = preview
        .as_ref()
        .and_then(Option::as_deref)
        .filter(|_| tile.size == TileSize::Large);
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
    // A chat that waits on the user: "Jump to chat" left of it (the header ends before it).
    let jump_btn = (row.needs_you || kind == RunKind::NeedsYou)
        .then(|| btn.translate(vec2(-btn.width() - 2.0, 0.0)));
    let jumped = jump_btn.is_some_and(|jb| {
        ui.scope_builder(UiBuilder::new().max_rect(jb), |ui| {
            theme::icon_button(
                ui,
                icon::ARROW_SQUARE_OUT,
                false,
                true,
                crate::strip::JUMP_TIP,
            )
            .clicked()
        })
        .inner
    });
    if jumped {
        fx.actions.push(UiAction::JumpToChat(key.clone()));
    } else if popped {
        fx.actions.push(UiAction::PopOut(key.clone()));
    } else if resp.clicked() {
        fx.actions.push(UiAction::ShowChat(Some(key.clone())));
        fx.actions.push(UiAction::SetOverview(false));
    }
    // The resize grip in the bottom-right corner.
    let grip = Rect::from_min_size(rect.max - vec2(GRIP + 2.0, GRIP + 2.0), vec2(GRIP, GRIP));
    let gresp = ui
        .interact(grip, ui.scope_id().with(("tile_grip", key)), Sense::drag())
        .on_hover_cursor(egui::CursorIcon::ResizeNwSe);
    out.grip_started = gresp.drag_started();
    if resp.hovered() || gresp.hovered() || gresp.dragged() {
        let c = theme::with_opacity(theme::FAINT, opacity);
        for d in [4.0, 8.0, 12.0] {
            painter.line_segment(
                [
                    pos2(grip.max.x - d, grip.max.y),
                    pos2(grip.max.x, grip.max.y - d),
                ],
                Stroke::new(1.0, c),
            );
        }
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
    let mut right = jump_btn.unwrap_or(btn).min.x - 6.0;
    if let Some(b) = row.badge() {
        let left = badge::paint_right(&painter, x, right, cy, &b, 120.0, opacity);
        if left < right {
            right = left - 8.0;
        }
    }
    let wg = lines.word.line(
        &painter,
        state_word(kind),
        &theme::small(),
        theme::with_opacity(state_ink(kind), opacity),
        f32::INFINITY,
    );
    if right - x > wg.size().x + 60.0 {
        let ww = wg.size().x;
        painter.galley(pos2(x, cy - wg.size().y / 2.0), wg, *theme::TEXT);
        x += ww + 8.0;
    }
    let title = lines.title.line(
        &painter,
        &row.title,
        &theme::label(),
        theme::with_opacity(theme::TEXT, opacity),
        (right - x).max(1.0),
    );
    let tw = title.size().x;
    painter.galley(pos2(x, cy - title.size().y / 2.0), title, *theme::TEXT);
    if let Some(p) = &row.project {
        let px = x + tw + 8.0;
        if right - px >= 40.0 {
            let pg = lines.project.line(
                &painter,
                p,
                &theme::caption(),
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
    let line = lines.headline.line(
        &painter,
        &g.headline,
        &theme::small(),
        theme::with_opacity(ink, opacity),
        inner.width(),
    );
    painter.galley(pos2(inner.min.x, y), line, *theme::TEXT);
    y += 18.0;
    if tile.size == TileSize::Small {
        return out;
    }
    // Its research, when recent.
    if let Some((text, running)) = research {
        let ig = lines.research_icon.line(
            &painter,
            icon::MAGNIFYING_GLASS,
            &FontId::proportional(12.0),
            theme::with_opacity(theme::INFO, opacity),
            f32::INFINITY,
        );
        painter.galley(pos2(inner.min.x, y + 1.0), ig, *theme::TEXT);
        let rg = lines.research.line(
            &painter,
            text,
            &theme::small(),
            theme::with_opacity(if *running { theme::INFO } else { theme::DIM }, opacity),
            inner.width() - 18.0,
        );
        painter.galley(pos2(inner.min.x + 18.0, y), rg, *theme::TEXT);
        y += 18.0;
    }

    // The footer: time and cost.
    let footer_h = if footer.is_empty() { 0.0 } else { 18.0 };
    if !footer.is_empty() {
        let fg = lines.footer.line(
            &painter,
            footer,
            &theme::num(11.0),
            theme::with_opacity(theme::FAINT, opacity),
            inner.width() - GRIP,
        );
        painter.galley(
            pos2(inner.max.x - GRIP - fg.size().x, inner.max.y - fg.size().y),
            fg,
            *theme::TEXT,
        );
    }
    let mut bottom = inner.max.y - footer_h;
    // A Large tile's preview takes the lower part.
    if let Some(text) = preview {
        let h = ((bottom - y) * 0.5).max(0.0);
        let r = Rect::from_min_max(
            pos2(inner.min.x, bottom - h),
            pos2(inner.max.x, bottom - 4.0),
        );
        if r.height() > 3.0 * ROW_H {
            painter.rect_filled(
                r,
                CornerRadius::same(6),
                theme::with_opacity(theme::BG, opacity),
            );
            // Its lines (at most [`PREVIEW_LINES`], see `preview_text`), cut at the bottom.
            let clip = painter.with_clip_rect(r.shrink(4.0));
            let pg = lines.preview.block(
                &painter,
                text,
                &FontId::monospace(11.0),
                theme::with_opacity(theme::DIM, opacity),
                PREVIEW_LINE_H,
            );
            clip.galley(pos2(r.min.x + 8.0, r.min.y + 6.0), pg, *theme::TEXT);
            bottom = r.min.y - 4.0;
        }
    }
    // The last tool calls, as many as fit.
    let rows_rect = Rect::from_min_max(pos2(inner.min.x, y + 4.0), pos2(inner.max.x, bottom));
    let most = if tile.size == TileSize::Large {
        LARGE_ROWS
    } else {
        TILE_ROWS
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fit = ((rows_rect.height() / ROW_H).floor().max(0.0) as usize).min(most);
    // The newest `fit` of the chat's calls, oldest first (into a buffer on the stack).
    let mut calls = tile
        .model
        .tool_calls()
        .iter()
        .rev()
        .take(hud::ROW_SEARCH)
        .filter(|t| t.session == g.view.session)
        .take(fit);
    if let Some(first) = calls.next() {
        let mut buf: [&ToolCall; LARGE_ROWS] = [first; LARGE_ROWS];
        let mut n = 1;
        for (slot, t) in buf.iter_mut().skip(1).zip(calls) {
            *slot = t;
            n += 1;
        }
        let shown = &mut buf[..n];
        shown.reverse();
        hud::tool_rows(&painter, rows_rect, ROW_H, shown, fx);
    }
    out
}

/// A Large tile's preview of `key`'s chat: the tail of its latest command's output, else the
/// start of the file it changed last.
fn preview_text(model: &Model, key: &SessionKey) -> Option<String> {
    if let Some(t) = model.terminal().iter().rev().find(|t| &t.session == key) {
        let out = if t.stdout.trim().is_empty() {
            &t.stderr
        } else {
            &t.stdout
        };
        let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(PREVIEW_LINES - 1)..].join("\n");
        let command = t.command.lines().next().unwrap_or("");
        return Some(format!("$ {command}\n{tail}"));
    }
    // Files are not kept per chat: only a model of this chat alone tells which is its.
    if model.sessions().len() > 1 {
        return None;
    }
    let f = model.focus_file()?;
    let head: Vec<&str> = f.content.lines().take(PREVIEW_LINES).collect();
    Some(head.join("\n")).filter(|s| !s.trim().is_empty())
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

/// The tile's word for `kind` ([`glance::kind_words`], capitalised).
fn state_word(kind: RunKind) -> &'static str {
    match kind {
        RunKind::Working => "Working",
        RunKind::NeedsYou => "Needs you",
        RunKind::Done => "Done",
        RunKind::Error => "Error",
        RunKind::Quiet => "Quiet",
        RunKind::Idle => "Idle",
    }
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
    fn rows_share_the_height() {
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(1400.0, 640.0));
        // One row: as tall as a cell gets.
        assert!((cell_h(r, 1) - MAX_TILE_H).abs() < 0.5);
        // Three rows share it; more still three rows' height, the rest scroll.
        let three = (640.0 - 2.0 * GAP) / 3.0;
        assert!(three < MAX_TILE_H);
        assert!((cell_h(r, 3) - three).abs() < 0.5);
        assert!((cell_h(r, 7) - three).abs() < 0.5);
        // Never shorter than a tile can be.
        let short = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0));
        assert!((cell_h(short, 5) - MIN_TILE_H).abs() < 0.5);
        // Cells and their gaps.
        let c = Cell {
            col: 1,
            row: 1,
            w: 2,
            h: 2,
        };
        let r = cell_rect(c, pos2(10.0, 20.0), 100.0, 50.0);
        assert_eq!(r.min, pos2(10.0 + 100.0 + GAP, 20.0 + 50.0 + GAP));
        assert_eq!(r.size(), vec2(200.0 + GAP, 100.0 + GAP));
    }

    /// A chat row for `id`.
    fn row(id: &str) -> ChatRow {
        ChatRow {
            key: SessionKey::new(id.to_owned()),
            title: id.to_owned(),
            project: None,
            origin: None,
            state: RunKind::Idle,
            state_since_ms: 0,
            needs_you: false,
            last_ms: 0,
            live_shard: false,
            loading: false,
            watched: false,
            provider: None,
            backend: None,
            pinned: false,
            turned_on_ms: 0,
        }
    }

    /// Resizing a tile keeps its size without placing it (or any other tile): the overview still
    /// follows the chip bar's order. A drop places every tile shown, in the order dropped.
    #[test]
    fn a_size_alone_does_not_place_a_tile() {
        let model = Model::new(10);
        let ids = |st: &OverviewState, rows: &[ChatRow]| {
            st.order
                .iter()
                .map(|i| rows[*i].title.clone())
                .collect::<Vec<_>>()
        };
        let mut st = OverviewState::default();
        let mut rows = vec![row("a"), row("b"), row("c")];
        let mut saved: Vec<ui_state::Tile> = Vec::new();
        // The overview of `rows` with `saved` tiles (for one statement).
        macro_rules! cx {
            () => {
                &OverviewCx {
                    rows: &rows,
                    model_for: &|_: &SessionKey| &model,
                    popped: &[],
                    saved: &saved,
                    dense: false,
                }
            };
        }
        st.arrange(cx!());
        // Tile c made Large: kept, but not placed.
        st.commit_size(cx!(), 2, TileSize::Large);
        saved = st.take_commit().expect("a commit");
        assert_eq!(saved.len(), 1);
        assert!(saved[0].chat == "c" && saved[0].unplaced);
        // c pinned: the chip bar (the rows' order) puts it first, and so does the overview, at
        // its size.
        rows.rotate_right(1);
        st.arrange(cx!());
        assert_eq!(ids(&st, &rows), ["c", "a", "b"]);
        assert_eq!(
            st.sizes,
            [TileSize::Large, TileSize::Medium, TileSize::Medium]
        );
        // Resizing a placed tile keeps it placed.
        st.commit_order(cx!());
        saved = st.take_commit().expect("a commit");
        assert!(saved.iter().all(|t| !t.unplaced));
        st.commit_size(cx!(), 1, TileSize::Small);
        saved = st.take_commit().expect("a commit");
        assert!(saved.iter().all(|t| !t.unplaced));
        // Placed: the chip bar's order no longer moves them.
        rows.rotate_left(1);
        st.arrange(cx!());
        assert_eq!(ids(&st, &rows), ["c", "a", "b"]);
        assert_eq!(
            st.sizes,
            [TileSize::Large, TileSize::Small, TileSize::Medium]
        );
    }

    /// A drag or a resize stays on its chat's tile when the rows' order changes under it (a
    /// chat's activity under `order = recent`, one turned on or off), and lets go when the chat
    /// is no longer shown.
    #[test]
    fn a_held_tile_follows_its_chat() {
        let model = Model::new(10);
        let mut rows = vec![row("a"), row("b"), row("c")];
        let saved: Vec<ui_state::Tile> = Vec::new();
        macro_rules! cx {
            () => {
                &OverviewCx {
                    rows: &rows,
                    model_for: &|_: &SessionKey| &model,
                    popped: &[],
                    saved: &saved,
                    dense: false,
                }
            };
        }
        let mut st = OverviewState::default();
        st.arrange(cx!());
        st.drag = Some(TileDrag {
            from: 2,
            grab: Vec2::ZERO,
            cancelled: false,
        });
        st.held = Some(SessionKey::new("c"));
        // c (now the most recent) goes first in the chip bar's order.
        rows.rotate_right(1);
        st.arrange(cx!());
        let from = st.drag.expect("still dragged").from;
        assert_eq!(rows[st.order[from]].title, "c");

        st.drag = None;
        st.resize = Some(TileResize {
            at: 0,
            size: TileSize::Large,
        });
        rows.rotate_left(1);
        st.arrange(cx!());
        let at = st.resize.expect("still resized").at;
        assert_eq!(rows[st.order[at]].title, "c");
        st.commit_size(cx!(), at, TileSize::Large);
        let saved_now = st.take_commit().expect("a commit");
        assert_eq!(saved_now[0].chat, "c", "the size is c's");

        // c turned off: nothing is held any more.
        rows.retain(|r| r.title != "c");
        st.arrange(cx!());
        assert!(!st.busy() && st.held.is_none());
    }

    /// A tile drawn again at once finds its glance, research line, footer and preview cached;
    /// they are made again when the time slot passes or the history starts loading.
    #[test]
    fn tile_text_is_made_once_per_slot() {
        let mut st = OverviewState::default();
        let model = Model::new(10);
        let mut r = row("c1");
        st.refresh(&model, &r, 1_000, TileSize::Large);
        let e = &st.glances[&r.key];
        assert!(e.research.is_some() && e.preview.is_some());
        let footer = e.footer.clone();
        let ptr = e.footer.as_ptr();
        st.refresh(&model, &r, 1_100, TileSize::Large);
        assert_eq!(st.glances[&r.key].footer.as_ptr(), ptr, "not made again");
        r.loading = true;
        st.refresh(&model, &r, 1_100, TileSize::Large);
        assert_ne!(st.glances[&r.key].footer, footer, "loading shows");
        // The research line is kept for the slot, then made again.
        let stale = Some(Some(("stale".to_owned(), false)));
        st.glances.get_mut(&r.key).expect("cached").research = stale.clone();
        st.refresh(&model, &r, 1_100, TileSize::Medium);
        assert_eq!(st.glances[&r.key].research, stale);
        st.refresh(&model, &r, 1_000 + GLANCE_EVERY_MS, TileSize::Medium);
        assert_eq!(st.glances[&r.key].research, Some(None));
        assert_eq!(state_word(RunKind::NeedsYou), "Needs you");
        for k in [RunKind::Working, RunKind::Done, RunKind::Idle] {
            assert_eq!(state_word(k).to_lowercase(), glance::kind_words(k));
        }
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
        for i in 0..(MAX_TRAILS + 10) {
            st.refresh(&model, &row(&format!("g{i}")), 0, TileSize::Large);
        }
        assert_eq!(st.glances.len(), MAX_TRAILS);
    }
}
