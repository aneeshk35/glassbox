//! Arranging the main view's panels by hand: sizes, docks and the collapsed header bars.
//!
//! - **Moving a panel.** Drag a panel's title row (the slot's showing panel moves). While it is
//!   dragged, a compass over the slot under the pointer offers to dock it left, right or at the
//!   bottom of the window, or to put it next to that slot's panels as a tab (on its own slot: back
//!   where GlassBox puts it); strips along the window's edges dock it too. Release drops it, Esc
//!   cancels. Frames come only from the pointer moving (egui's input), never from a clock.
//! - **Sizes.** The title row's right-click menu offers Small (a header bar with the panel's live
//!   line, see [`glassbox_core::layout::dock`]), Medium and Large, and the docks. A click on a
//!   header bar opens the panel again.
//! - **Pop-outs.** The same menu pops the panel out into a window of its own
//!   ([`crate::panel_popout`]); there its title row's menu and button dock it back where it was
//!   (as closing the window does) or onto an edge.
//! - **Empty panels.** A panel with nothing to show joins a neighbour as a tab, latched by
//!   [`EmptyLatch`]; the view wakes once when the latch may change.
//! - **Motion.** When the layout's structure changes (a panel collapses, comes back or is docked)
//!   a slot that grows slides into its new room over [`crate::motion::BASE`] on the app's clock;
//!   one that shrinks or appears snaps, so slots never overlap. A resize never animates, and
//!   Reduce Motion snaps.
//!
//! What the user changes leaves the view as a [`PanelChange`]; the app keeps it in `state.json`
//! (`panels`, see [`crate::ui_state`]) and hands the view its [`Prefs`] back.

use std::time::{Duration, Instant};

use egui::{Align2, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use glassbox_core::layout::dock::{self, EmptyLatch, N, PanelSet, Prefs, Spot};
use glassbox_core::layout::{self as core_layout, Layout, PanelId};
use glassbox_core::tiles::TileSize;

use crate::motion::{self, Class, FrameCtx};
use crate::overview::LineMemo;
use crate::theme::{self, icon};
use crate::ui_state::{self, UiState};

/// The menu entry that pops a panel out into a window of its own.
pub const POP_OUT: &str = "Pop out";
/// The menu entry (and the button's tooltip) that docks a popped-out panel back.
pub const DOCK_BACK: &str = "Dock back in";

/// The accessible name of `p`'s title row, which opens its menu (Enter or Space).
pub fn panel_menu_label(p: PanelId) -> String {
    format!("{} panel menu", p.title())
}

/// Width of the window-edge drop strips, points.
const EDGE_W: f32 = 22.0;
/// A compass button's size, and how far its arms reach from the centre.
const COMPASS_BTN: f32 = 34.0;
const COMPASS_ARM: f32 = 42.0;

/// The name of a panel in `state.json`.
pub fn panel_key(p: PanelId) -> &'static str {
    match p {
        PanelId::Activity => "activity",
        PanelId::Code => "code",
        PanelId::Viewport => "scene",
        PanelId::Terminal => "terminal",
        PanelId::Files => "files",
        PanelId::Timeline => "timeline",
        PanelId::Research => "research",
    }
}

/// The panel named `key` in `state.json`.
pub fn panel_of(key: &str) -> Option<PanelId> {
    PanelId::ALL
        .into_iter()
        .chain([PanelId::Timeline])
        .find(|p| panel_key(*p) == key)
}

/// The panel placements kept in `state`.
pub fn prefs_of(state: &UiState) -> Prefs {
    let mut prefs = Prefs::default();
    for (key, panel) in &state.panels {
        let Some(p) = panel_of(key) else { continue };
        let i = dock::index(p);
        prefs.sizes[i] = panel.size.into();
        if panel.dock == Some(ui_state::Dock::PoppedOut) && PanelId::ALL.contains(&p) {
            prefs.popped.insert(p);
        }
        prefs.spots[i] = match &panel.dock {
            Some(ui_state::Dock::Left(f)) => Some(Spot::Left(*f)),
            Some(ui_state::Dock::Right(f)) => Some(Spot::Right(*f)),
            Some(ui_state::Dock::Bottom(f)) => Some(Spot::Bottom(*f)),
            Some(ui_state::Dock::TabWith(t)) => panel_of(t).map(Spot::TabWith),
            Some(ui_state::Dock::PoppedOut) | None => None,
        };
    }
    prefs
}

/// A change the user made to a panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PanelChange {
    /// Its size.
    Size(PanelId, TileSize),
    /// Where it is (`None`: where GlassBox puts it); a panel popped out docks there.
    Spot(PanelId, Option<Spot>),
    /// Into a window of its own.
    PopOut(PanelId),
    /// Its window closed: back where it was docked before.
    DockBack(PanelId),
}

impl PanelChange {
    /// The panel it changes.
    pub fn panel(self) -> PanelId {
        match self {
            PanelChange::Size(p, _)
            | PanelChange::Spot(p, _)
            | PanelChange::PopOut(p)
            | PanelChange::DockBack(p) => p,
        }
    }
}

/// Applies `change` to `state` (a panel back to Medium and automatic placement, with no window
/// remembered, is forgotten).
pub fn apply(state: &mut UiState, change: PanelChange) {
    let key = panel_key(change.panel());
    let entry = state.panels.entry(key.to_owned()).or_default();
    let popped = entry.dock == Some(ui_state::Dock::PoppedOut);
    match change {
        PanelChange::Size(_, s) => entry.size = s.into(),
        PanelChange::Spot(_, spot) => {
            entry.dock = spot.map(|s| match s {
                Spot::Left(f) => ui_state::Dock::Left(f),
                Spot::Right(f) => ui_state::Dock::Right(f),
                Spot::Bottom(f) => ui_state::Dock::Bottom(f),
                Spot::TabWith(t) => ui_state::Dock::TabWith(panel_key(t).to_owned()),
            });
            entry.from = None;
        }
        PanelChange::PopOut(_) if !popped => {
            entry.from = entry.dock.take();
            entry.dock = Some(ui_state::Dock::PoppedOut);
        }
        PanelChange::DockBack(_) if popped => entry.dock = entry.from.take(),
        PanelChange::PopOut(_) | PanelChange::DockBack(_) => {}
    }
    if *entry == ui_state::Panel::default() {
        state.panels.remove(key);
    }
}

/// Where a dragged panel would go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// Docked on this edge of the window.
    Edge(Edge),
    /// A tab in slot `n` of the layout.
    Tab(usize),
}

/// An edge of the window a panel docks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Bottom,
}

impl Edge {
    fn spot(self) -> Spot {
        match self {
            Edge::Left => Spot::Left(dock::SIDE_FRAC),
            Edge::Right => Spot::Right(dock::SIDE_FRAC),
            Edge::Bottom => Spot::Bottom(dock::BOTTOM_FRAC),
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Edge::Left => icon::ARROW_LEFT,
            Edge::Right => icon::ARROW_RIGHT,
            Edge::Bottom => icon::ARROW_DOWN,
        }
    }

    fn words(self) -> &'static str {
        match self {
            Edge::Left => "Dock left",
            Edge::Right => "Dock right",
            Edge::Bottom => "Dock at the bottom",
        }
    }
}

/// The compass over `slot`: its left, right and bottom arms and its centre (a tab), with their
/// buttons' rects.
pub fn compass(slot: Rect) -> [(Option<Edge>, Rect); 4] {
    let c = slot.center();
    let btn =
        |dx: f32, dy: f32| Rect::from_center_size(c + vec2(dx, dy), vec2(COMPASS_BTN, COMPASS_BTN));
    [
        (Some(Edge::Left), btn(-COMPASS_ARM, 0.0)),
        (Some(Edge::Right), btn(COMPASS_ARM, 0.0)),
        (Some(Edge::Bottom), btn(0.0, COMPASS_ARM)),
        (None, btn(0.0, 0.0)),
    ]
}

/// The drop strips along the left, right and bottom edges of `area`.
pub fn edge_strips(area: Rect) -> [(Edge, Rect); 3] {
    let w = EDGE_W
        .min(area.width() / 4.0)
        .min(area.height() / 4.0)
        .max(0.0);
    [
        (
            Edge::Left,
            Rect::from_min_max(area.min, pos2(area.min.x + w, area.max.y)),
        ),
        (
            Edge::Right,
            Rect::from_min_max(pos2(area.max.x - w, area.min.y), area.max),
        ),
        (
            Edge::Bottom,
            Rect::from_min_max(
                pos2(area.min.x + w, area.max.y - w),
                pos2(area.max.x - w, area.max.y),
            ),
        ),
    ]
}

/// What a panel dropped at `p` docks to: an edge strip of `area`, else an arm or the centre of
/// the compass over the slot (of `slots`) under the pointer; `None` elsewhere.
pub fn target_at(p: Pos2, area: Rect, slots: &[Rect]) -> Option<Target> {
    if let Some((e, _)) = edge_strips(area).into_iter().find(|(_, r)| r.contains(p)) {
        return Some(Target::Edge(e));
    }
    let k = slots.iter().position(|s| s.contains(p))?;
    compass(slots[k])
        .into_iter()
        .find(|(_, r)| r.contains(p))
        .map(|(e, _)| e.map_or(Target::Tab(k), Target::Edge))
}

/// What dropping `panel` on `target` changes, in `lay`: an edge docks it; a slot's centre puts it
/// next to that slot's first panel, or back where GlassBox puts it when it is in that slot.
pub fn drop_change(panel: PanelId, target: Target, lay: &Layout) -> Option<PanelChange> {
    match target {
        Target::Edge(e) => Some(PanelChange::Spot(panel, Some(e.spot()))),
        Target::Tab(k) => {
            let slot = lay.slots.get(k)?;
            if slot.panels.contains(&panel) {
                Some(PanelChange::Spot(panel, None))
            } else {
                Some(PanelChange::Spot(
                    panel,
                    Some(Spot::TabWith(*slot.panels.first()?)),
                ))
            }
        }
    }
}

/// A panel being dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Drag {
    panel: PanelId,
    /// Esc was pressed: nothing happens on release.
    cancelled: bool,
}

/// Slides of slots that grow into new room, keyed by each slot's first panel; rects relative to
/// the view's panel area.
#[derive(Debug, Default)]
pub struct Motion {
    /// Each panel's slot rect last frame.
    prev: [Option<core_layout::Rect>; N],
    /// The last layout's structure and the area it filled.
    prev_sig: Option<u64>,
    prev_area: (f32, f32),
    /// Running slides: from where, since when.
    anims: [Option<(core_layout::Rect, Instant)>; N],
}

/// A fingerprint of which panels share which slot and which are bars.
fn structure(lay: &Layout) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    for s in &lay.slots {
        for p in &s.panels {
            mix(dock::index(*p) as u64 + 1);
        }
        mix(100);
    }
    for b in &lay.bars {
        mix(dock::index(b.panel) as u64 + 200);
    }
    h
}

fn lerp_rect(a: core_layout::Rect, b: core_layout::Rect, t: f32) -> core_layout::Rect {
    let l = |x: f32, y: f32| x + (y - x) * t;
    core_layout::Rect::new(l(a.x, b.x), l(a.y, b.y), l(a.w, b.w), l(a.h, b.h))
}

fn contains(outer: &core_layout::Rect, inner: &core_layout::Rect) -> bool {
    let e = 0.5;
    inner.x >= outer.x - e
        && inner.y >= outer.y - e
        && inner.right() <= outer.right() + e
        && inner.bottom() <= outer.bottom() + e
}

impl Motion {
    /// Takes this frame's layout of an area `w` × `h`: a change of structure in an area of the
    /// same size starts a slide for each slot that grew in place.
    pub fn observe(&mut self, lay: &Layout, w: f32, h: f32, now: Instant, reduce: bool) {
        let sig = structure(lay);
        let same_area = (self.prev_area.0 - w).abs() < 0.5 && (self.prev_area.1 - h).abs() < 0.5;
        if reduce || !same_area {
            self.anims = [None; N];
        } else if self.prev_sig.is_some_and(|s| s != sig) {
            for slot in &lay.slots {
                let Some(first) = slot.panels.first() else {
                    continue;
                };
                let k = dock::index(*first);
                match self.prev[k] {
                    Some(from) if from == slot.rect => {}
                    Some(from) if contains(&slot.rect, &from) => {
                        self.anims[k] = Some((from, now));
                    }
                    _ => self.anims[k] = None,
                }
            }
        }
        self.prev = [None; N];
        for slot in &lay.slots {
            for p in &slot.panels {
                self.prev[dock::index(*p)] = Some(slot.rect);
            }
        }
        self.prev_sig = Some(sig);
        self.prev_area = (w, h);
    }

    /// Where the slot whose first panel is `first` draws this frame, heading for `to`; true while
    /// it slides (the caller wants the next frame).
    pub fn rect(
        &mut self,
        first: PanelId,
        to: core_layout::Rect,
        now: Instant,
    ) -> (core_layout::Rect, bool) {
        let k = dock::index(first);
        let Some((from, start)) = self.anims[k] else {
            return (to, false);
        };
        let t = now.saturating_duration_since(start).as_secs_f32() / motion::BASE.as_secs_f32();
        if t >= 1.0 {
            self.anims[k] = None;
            return (to, false);
        }
        (lerp_rect(from, to, motion::standard(t)), true)
    }

    /// True while any slot slides.
    #[cfg(test)]
    pub fn moving(&self) -> bool {
        self.anims.iter().any(Option::is_some)
    }

    /// The slot `p` was in last frame (`None`: not shown in a slot).
    #[cfg(test)]
    pub fn slot_of(&self, p: PanelId) -> Option<core_layout::Rect> {
        self.prev[dock::index(p)]
    }
}

/// A header bar's icon, title and live line, laid out once ([`LineMemo`]).
#[derive(Debug, Default)]
struct BarText {
    icon: LineMemo,
    title: LineMemo,
    line: LineMemo,
}

/// What a view remembers for arranging its panels.
#[derive(Debug, Default)]
pub struct Docking {
    /// The user can move and size this view's panels (the main view).
    pub enabled: bool,
    /// Which panels count as empty.
    pub latch: EmptyLatch,
    pub motion: Motion,
    /// Where the panels were laid out last frame (the layout's rects are relative to it).
    pub area: Option<Rect>,
    drag: Option<Drag>,
    /// Each collapsed panel's live line, with the signature it was made from.
    lines: [Option<(u64, String)>; N],
    /// Each header bar's text as laid out last frame.
    bar_text: [BarText; N],
    /// What the user changed this frame, for the app.
    change: Option<PanelChange>,
    /// Another panel than the one asked about stays in the window this frame (one can pop out).
    pub can_pop: bool,
}

impl Docking {
    /// A view's docking; `enabled` for the main view.
    pub fn new(enabled: bool) -> Docking {
        Docking {
            enabled,
            ..Docking::default()
        }
    }

    /// Forgets what hangs on the chat shown (another chat, or a clear).
    pub fn reset(&mut self) {
        self.latch.reset();
        self.lines = Default::default();
        self.drag = None;
    }

    /// What the user changed, once.
    pub fn take_change(&mut self) -> Option<PanelChange> {
        self.change.take()
    }

    /// A panel is being dragged (or a cancelled drag waits for its release).
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// The panels to treat as empty, given those with content (`has`); wants a frame for when
    /// the latch may change.
    pub fn empty(&mut self, has: PanelSet, fx: &mut FrameCtx) -> PanelSet {
        let (empty, next) = self.latch.update(has, fx.now_ms);
        if let Some(at) = next {
            let wait = Duration::from_millis(at.saturating_sub(fx.now_ms));
            fx.clock.want_in(wait, Class::Indicator);
        }
        empty
    }

    /// Makes the live line of `p` for its header bar again when `sig` changed.
    fn refresh_line(&mut self, p: PanelId, sig: u64, make: impl FnOnce() -> String) {
        let slot = &mut self.lines[dock::index(p)];
        if slot.as_ref().is_none_or(|(s, _)| *s != sig) {
            *slot = Some((sig, make()));
        }
    }

    /// The title row of the slot at `rect` showing `active`: a drag handle and a right-click
    /// menu (in a panel's own window, only the menu). From the keyboard, Tab reaches the title
    /// row and Enter or Space opens the same menu. Call before the slot's chrome so its tabs stay
    /// clickable on top.
    pub fn header(&mut self, ui: &mut egui::Ui, rect: Rect, active: PanelId, prefs: &Prefs) {
        if !self.enabled || rect.height() < theme::TITLE_H {
            return;
        }
        let title = Rect::from_min_size(rect.min, vec2(rect.width(), theme::TITLE_H));
        let id = ui.make_persistent_id(("gb_dock_header", active));
        if prefs.is_popped(active) {
            let resp = ui.interact(title, id, Sense::click());
            self.keyboard_menu(ui, &resp, active, prefs);
            resp.container_context_menu(|ui| self.menu(ui, active, prefs));
            return;
        }
        let resp = ui.interact(title, id, Sense::click_and_drag());
        self.keyboard_menu(ui, &resp, active, prefs);
        if resp.drag_started() {
            self.drag = Some(Drag {
                panel: active,
                cancelled: false,
            });
        }
        if resp.hovered() && self.drag.is_none() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        resp.container_context_menu(|ui| {
            self.menu(ui, active, prefs);
        });
    }

    /// The panel menu of `p`'s title row `resp` from the keyboard (egui opens context menus only
    /// with the secondary button): Enter or Space while the title row has the keyboard focus
    /// opens it under the row. Names the row for screen readers.
    fn keyboard_menu(&mut self, ui: &egui::Ui, resp: &egui::Response, p: PanelId, prefs: &Prefs) {
        let name = panel_menu_label(p);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        let menu = resp.id.with("keyboard_menu");
        if resp.has_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space))
        {
            egui::Popup::open_id(ui.ctx(), menu);
        }
        egui::Popup::menu(resp)
            .id(menu)
            .open_memory(None)
            .accessible_name(name)
            .show(|ui| self.menu(ui, p, prefs));
    }

    /// The right-click menu of `p`: its size, where it docks and popping it out (in its own
    /// window: docking it back).
    fn menu(&mut self, ui: &mut egui::Ui, p: PanelId, prefs: &Prefs) {
        ui.label(egui::RichText::new(p.title()).color(theme::FAINT));
        let popped = prefs.is_popped(p);
        if popped {
            if ui
                .button(format!("{}  {DOCK_BACK}", icon::ARROW_SQUARE_IN))
                .clicked()
            {
                self.change = Some(PanelChange::DockBack(p));
                ui.close();
            }
            ui.separator();
        }
        let size = prefs.size(p);
        for s in TileSize::ALL.into_iter().filter(|_| !popped) {
            let label = match s {
                TileSize::Small => "Small (header bar)",
                TileSize::Medium => "Medium",
                TileSize::Large => "Large",
            };
            if ui.radio(size == s, label).clicked() {
                self.change = Some(PanelChange::Size(p, s));
                ui.close();
            }
        }
        ui.separator();
        for e in [Edge::Left, Edge::Right, Edge::Bottom] {
            if ui.button(format!("{}  {}", e.glyph(), e.words())).clicked() {
                self.change = Some(PanelChange::Spot(p, Some(e.spot())));
                ui.close();
            }
        }
        let placed = prefs.spot(p).is_some() || popped;
        if ui
            .add_enabled(placed, egui::Button::new("Let GlassBox place it"))
            .clicked()
        {
            self.change = Some(PanelChange::Spot(p, None));
            ui.close();
        }
        if !popped {
            ui.separator();
            let pop = egui::Button::new(format!("{}  {POP_OUT}", icon::ARROW_SQUARE_OUT));
            let resp = ui.add_enabled(self.can_pop, pop);
            let resp = if self.can_pop {
                resp
            } else {
                resp.on_disabled_hover_text("The window keeps one panel at least")
            };
            if resp.clicked() {
                self.change = Some(PanelChange::PopOut(p));
                ui.close();
            }
        }
    }

    /// Asks for `change` (from a panel's own window: its button or its window closing).
    pub fn request(&mut self, change: PanelChange) {
        self.change = Some(change);
    }

    /// The main window laid out no panel this frame (every one it can show is in a window of
    /// its own, as when Zen mode takes the Scene away from a window that had only it left): one
    /// docks back ([`keeper`]), unless a change is asked for already. True when it asked.
    pub fn keep_one(&mut self, prefs: &Prefs, scene_available: bool) -> bool {
        if self.change.is_some() {
            return false;
        }
        let Some(p) = keeper(prefs, scene_available) else {
            return false;
        };
        self.change = Some(PanelChange::DockBack(p));
        true
    }

    /// A collapsed panel's header bar at `rect`: its icon, title and live line (made by
    /// `line.1` again only when its signature `line.0` changes). A click opens it again
    /// (Medium); right-click has the panel's menu.
    pub fn bar_ui(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        p: PanelId,
        line: (u64, impl FnOnce() -> String),
        prefs: &Prefs,
        opacity: f32,
    ) {
        let id = ui.make_persistent_id(("gb_dock_bar", p));
        let sense = if self.enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let resp = ui.interact(rect, id, sense);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, p.title()));
        let painter = ui.painter_at(rect);
        if resp.hovered() {
            theme::card_focused(&painter, rect, opacity);
        } else {
            theme::card(&painter, rect, opacity);
        }
        let cy = rect.center().y;
        let x = rect.min.x + theme::PAD;
        let (sig, make) = line;
        self.refresh_line(p, sig, make);
        let i = dock::index(p);
        let text = &mut self.bar_text[i];
        // Laid out once (no text is made per frame), placed like `Painter::text` would.
        let place = |galley: std::sync::Arc<egui::Galley>, left: f32| {
            let r = Align2::LEFT_CENTER.anchor_size(pos2(left, cy), galley.size());
            painter.galley(r.min, galley, *theme::TEXT);
            r
        };
        let g = place(
            text.icon.line(
                &painter,
                theme::panel_icon(p),
                &theme::icon_font(),
                theme::with_opacity(theme::panel_color(p), opacity),
                f32::INFINITY,
            ),
            x,
        );
        let t = place(
            text.title.line(
                &painter,
                p.title(),
                &theme::label(),
                theme::with_opacity(theme::DIM, opacity),
                f32::INFINITY,
            ),
            g.max.x + 7.0,
        );
        let line = self.lines[i].as_ref().map_or("", |(_, l)| l.as_str());
        let room = rect.max.x - theme::PAD - (t.max.x + 10.0);
        if room > 24.0 && !line.is_empty() {
            let gal = text.line.line(
                &painter,
                line,
                &theme::small(),
                theme::with_opacity(theme::TEXT, opacity),
                room,
            );
            painter.galley(
                pos2(t.max.x + 10.0, cy - gal.size().y / 2.0),
                gal,
                *theme::TEXT,
            );
        }
        if !self.enabled {
            return;
        }
        if resp.clicked() {
            self.change = Some(PanelChange::Size(p, TileSize::Medium));
        }
        let resp = resp.on_hover_text("Open");
        resp.context_menu(|ui| self.menu(ui, p, prefs));
    }

    /// The drag in progress: Esc cancels it, a release drops it; while it lasts, the drop targets
    /// over `area` (the view's panel area) and `lay`'s slots, and the ghost at the pointer.
    /// `slots` are the slots' rects on screen.
    pub fn drag_ui(&mut self, ctx: &egui::Context, area: Rect, lay: &Layout, slots: &[Rect]) {
        let Some(d) = self.drag else { return };
        // Esc is the drag's alone (consumed, so the feed keeps its selection).
        let (pos, released, esc, down) = ctx.input_mut(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.any_released(),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
                i.pointer.any_down(),
            )
        });
        if esc {
            self.drag = Some(Drag {
                cancelled: true,
                ..d
            });
        }
        let target = pos.and_then(|p| target_at(p, area, slots));
        if released || !down {
            if !d.cancelled
                && !esc
                && let Some(t) = target
            {
                self.change = drop_change(d.panel, t, lay);
            }
            self.drag = None;
            return;
        }
        if d.cancelled || esc {
            return;
        }
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("gb_dock_overlay"),
        ));
        // The edge strips.
        for (e, r) in edge_strips(area) {
            let on = target == Some(Target::Edge(e));
            painter.rect_filled(
                r,
                CornerRadius::same(4),
                theme::tint(theme::ACCENT, if on { 0.45 } else { 0.12 }),
            );
        }
        // The compass over the slot under the pointer.
        if let Some(k) = pos.and_then(|p| slots.iter().position(|s| s.contains(p))) {
            painter.rect_stroke(
                slots[k],
                CornerRadius::same(theme::ROUNDING),
                Stroke::new(1.5, theme::tint(theme::ACCENT, 0.6)),
                StrokeKind::Inside,
            );
            for (e, r) in compass(slots[k]) {
                let hot = match e {
                    Some(e) => target == Some(Target::Edge(e)),
                    None => target == Some(Target::Tab(k)),
                };
                painter.rect_filled(r, CornerRadius::same(6), theme::PANEL);
                painter.rect_stroke(
                    r,
                    CornerRadius::same(6),
                    Stroke::new(
                        1.0,
                        if hot {
                            theme::with_opacity(theme::ACCENT, 1.0)
                        } else {
                            theme::with_opacity(theme::BORDER_STRONG, 1.0)
                        },
                    ),
                    StrokeKind::Inside,
                );
                let glyph = e.map_or(icon::SQUARES_FOUR, Edge::glyph);
                painter.text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    glyph,
                    theme::icon_font(),
                    if hot { *theme::ACCENT } else { *theme::DIM },
                );
            }
        }
        // The ghost: the panel's name and where it would go.
        if let Some(p) = pos {
            let ghost = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::unique("gb_dock_ghost"),
            ));
            let words = match target {
                Some(Target::Edge(e)) => e.words(),
                Some(Target::Tab(k))
                    if lay
                        .slots
                        .get(k)
                        .is_some_and(|s| s.panels.contains(&d.panel)) =>
                {
                    "Let GlassBox place it"
                }
                Some(Target::Tab(_)) => "Put next to these",
                None => "Drop on a target",
            };
            let text = ghost.layout_no_wrap(
                format!(
                    "{}  {}  \u{b7}  {words}",
                    theme::panel_icon(d.panel),
                    d.panel.title()
                ),
                theme::small(),
                *theme::TEXT,
            );
            let r = Rect::from_min_size(p + vec2(14.0, 14.0), text.size() + vec2(16.0, 10.0));
            ghost.rect_filled(
                r,
                CornerRadius::same(6),
                theme::with_opacity(theme::PANEL, 0.95),
            );
            ghost.rect_stroke(
                r,
                CornerRadius::same(6),
                Stroke::new(1.0, theme::with_opacity(theme::BORDER_STRONG, 1.0)),
                StrokeKind::Inside,
            );
            ghost.galley(r.min + vec2(8.0, 5.0), text, *theme::TEXT);
        }
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    }
}

/// The panel to dock back into a main window left with none: the first one popped out, in tab
/// order (the Activity first), that the window can show (no Scene while it is off).
pub fn keeper(prefs: &Prefs, scene_available: bool) -> Option<PanelId> {
    PanelId::ALL
        .into_iter()
        .filter(|p| *p != PanelId::Viewport || scene_available)
        .find(|p| prefs.is_popped(*p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::layout::LayoutInput;

    #[test]
    fn panel_prefs_round_trip_through_the_state() {
        let mut st = UiState::default();
        apply(
            &mut st,
            PanelChange::Size(PanelId::Research, TileSize::Large),
        );
        apply(
            &mut st,
            PanelChange::Spot(PanelId::Research, Some(Spot::TabWith(PanelId::Viewport))),
        );
        apply(
            &mut st,
            PanelChange::Spot(PanelId::Activity, Some(Spot::Left(0.24))),
        );
        apply(
            &mut st,
            PanelChange::Size(PanelId::Terminal, TileSize::Small),
        );
        assert_eq!(
            st.panels["research"].dock,
            Some(ui_state::Dock::TabWith("scene".into()))
        );
        let p = prefs_of(&st);
        assert_eq!(p.size(PanelId::Research), TileSize::Large);
        assert_eq!(
            p.spot(PanelId::Research),
            Some(Spot::TabWith(PanelId::Viewport))
        );
        assert_eq!(p.spot(PanelId::Activity), Some(Spot::Left(0.24)));
        assert_eq!(p.size(PanelId::Terminal), TileSize::Small);
        // Through the file's JSON and back.
        let back = UiState::from_json(&serde_json::to_value(&st).expect("json"));
        assert_eq!(prefs_of(&back), p);
        // Back to the defaults: forgotten.
        apply(
            &mut st,
            PanelChange::Size(PanelId::Terminal, TileSize::Medium),
        );
        assert!(!st.panels.contains_key("terminal"));
        // Names it does not know are ignored.
        let before = prefs_of(&st);
        assert_eq!(before.size(PanelId::Terminal), TileSize::Medium);
        st.panels.insert("nope".into(), ui_state::Panel::default());
        assert_eq!(prefs_of(&st), before);
    }

    /// Popping a panel out remembers where it was docked; docking it back (its window closed)
    /// puts it there, automatic placement included; an edge or "Let GlassBox place it" docks a
    /// popped-out panel there instead. Its window's geometry stays for the next time.
    #[test]
    fn pop_out_and_dock_back_through_the_state() {
        let mut st = UiState::default();
        let code = PanelId::Code;
        apply(&mut st, PanelChange::Spot(code, Some(Spot::Bottom(0.3))));
        apply(&mut st, PanelChange::PopOut(code));
        apply(&mut st, PanelChange::PopOut(code));
        assert_eq!(st.panels["code"].dock, Some(ui_state::Dock::PoppedOut));
        assert_eq!(
            st.panels["code"].from,
            Some(ui_state::Dock::Bottom(0.3)),
            "popping out twice keeps where it was"
        );
        let p = prefs_of(&st);
        assert!(p.is_popped(code) && p.spot(code).is_none());
        apply(&mut st, PanelChange::DockBack(code));
        apply(&mut st, PanelChange::DockBack(code));
        assert_eq!(st.panels["code"].dock, Some(ui_state::Dock::Bottom(0.3)));
        assert!(!prefs_of(&st).is_popped(code));
        assert_eq!(prefs_of(&st).spot(code), Some(Spot::Bottom(0.3)));

        // Placed by GlassBox before: back to that, and forgotten (nothing left to keep).
        apply(&mut st, PanelChange::PopOut(PanelId::Files));
        assert!(prefs_of(&st).is_popped(PanelId::Files));
        apply(&mut st, PanelChange::DockBack(PanelId::Files));
        assert!(!st.panels.contains_key("files"));

        // With its window's geometry: kept after it docks back.
        apply(&mut st, PanelChange::PopOut(PanelId::Research));
        st.panels.get_mut("research").expect("kept").window = Some(ui_state::PanelWindow {
            pos_px: [10, 20],
            size_pt: [400.0, 300.0],
        });
        apply(
            &mut st,
            PanelChange::Spot(PanelId::Research, Some(Spot::Right(0.25))),
        );
        let r = &st.panels["research"];
        assert_eq!(
            (r.dock.clone(), r.from.clone()),
            (Some(ui_state::Dock::Right(0.25)), None)
        );
        assert!(r.window.is_some());
        apply(&mut st, PanelChange::PopOut(PanelId::Research));
        apply(&mut st, PanelChange::Spot(PanelId::Research, None));
        assert_eq!(st.panels["research"].dock, None);
        assert!(st.panels["research"].window.is_some());

        // The timeline is never popped out (it has no slot to pop out of).
        st.panels.insert(
            "timeline".into(),
            ui_state::Panel {
                dock: Some(ui_state::Dock::PoppedOut),
                ..ui_state::Panel::default()
            },
        );
        assert!(!prefs_of(&st).is_popped(PanelId::Timeline));
    }

    /// A main window left with no panel docks one back: the first popped out in tab order that
    /// it can show (not the Scene while it is off), and never over a change already asked for.
    #[test]
    fn a_window_left_empty_docks_one_back() {
        let mut prefs = Prefs::default();
        assert_eq!(keeper(&prefs, true), None, "none popped out");
        for p in [PanelId::Viewport, PanelId::Research, PanelId::Files] {
            prefs.popped.insert(p);
        }
        assert_eq!(keeper(&prefs, true), Some(PanelId::Viewport));
        assert_eq!(keeper(&prefs, false), Some(PanelId::Research), "Zen mode");
        prefs.popped = PanelSet::of(&PanelId::ALL);
        assert_eq!(keeper(&prefs, false), Some(PanelId::Activity));
        prefs.popped = PanelSet::of(&[PanelId::Viewport]);
        assert_eq!(keeper(&prefs, false), None, "the Scene alone, while off");

        let mut d = Docking::new(true);
        prefs.popped = PanelSet::of(&[PanelId::Code, PanelId::Terminal]);
        assert!(d.keep_one(&prefs, false));
        assert_eq!(d.take_change(), Some(PanelChange::DockBack(PanelId::Code)));
        d.request(PanelChange::DockBack(PanelId::Terminal));
        assert!(!d.keep_one(&prefs, false), "a change asked for already");
        assert_eq!(
            d.take_change(),
            Some(PanelChange::DockBack(PanelId::Terminal))
        );
    }

    #[test]
    fn drop_targets_are_geometry() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 600.0));
        let slots = [
            Rect::from_min_size(pos2(30.0, 0.0), vec2(470.0, 560.0)),
            Rect::from_min_size(pos2(508.0, 0.0), vec2(462.0, 560.0)),
        ];
        assert_eq!(
            target_at(pos2(5.0, 300.0), area, &slots),
            Some(Target::Edge(Edge::Left))
        );
        assert_eq!(
            target_at(pos2(995.0, 300.0), area, &slots),
            Some(Target::Edge(Edge::Right))
        );
        assert_eq!(
            target_at(pos2(500.0, 595.0), area, &slots),
            Some(Target::Edge(Edge::Bottom))
        );
        let c = slots[1].center();
        assert_eq!(target_at(c, area, &slots), Some(Target::Tab(1)));
        assert_eq!(
            target_at(c + vec2(-COMPASS_ARM, 0.0), area, &slots),
            Some(Target::Edge(Edge::Left))
        );
        assert_eq!(
            target_at(c + vec2(0.0, COMPASS_ARM), area, &slots),
            Some(Target::Edge(Edge::Bottom))
        );
        assert_eq!(target_at(c + vec2(150.0, 150.0), area, &slots), None);

        let input = LayoutInput {
            width: 1424.0,
            height: 800.0,
            scene_active: true,
            scene_available: true,
            code_active: true,
            terminal_active: true,
            research_active: false,
            hud_mode: false,
        };
        let lay = core_layout::compute(&input, None);
        let code = lay
            .slots
            .iter()
            .position(|s| s.panels.contains(&PanelId::Code))
            .expect("code");
        assert_eq!(
            drop_change(PanelId::Files, Target::Tab(code), &lay),
            Some(PanelChange::Spot(
                PanelId::Files,
                Some(Spot::TabWith(PanelId::Code))
            ))
        );
        assert_eq!(
            drop_change(PanelId::Code, Target::Tab(code), &lay),
            Some(PanelChange::Spot(PanelId::Code, None)),
            "its own slot: back where GlassBox puts it"
        );
        assert_eq!(
            drop_change(PanelId::Code, Target::Edge(Edge::Right), &lay),
            Some(PanelChange::Spot(
                PanelId::Code,
                Some(Spot::Right(dock::SIDE_FRAC))
            ))
        );
    }

    #[test]
    fn growing_slots_slide_and_the_rest_snap() {
        let input = LayoutInput {
            width: 1424.0,
            height: 800.0,
            scene_active: false,
            scene_available: true,
            code_active: true,
            terminal_active: true,
            research_active: false,
            hud_mode: false,
        };
        let full = core_layout::compute(&input, None);
        let empty = PanelSet::of(&[PanelId::Viewport, PanelId::Research]);
        let collapsed = dock::compute(&input, None, &Prefs::default(), empty);
        let t0 = Instant::now();
        let mut m = Motion::default();
        m.observe(&full, 1424.0, 800.0, t0, false);
        // The scene's slot collapses: the terminal's slot grows into its room, sliding.
        m.observe(&collapsed, 1424.0, 800.0, t0, false);
        let term = collapsed.slot_of(PanelId::Terminal).expect("terminal");
        let (r, moving) = m.rect(term.panels[0], term.rect, t0 + Duration::from_millis(60));
        assert!(moving && r.h < term.rect.h && r.h > full.rect(PanelId::Terminal).expect("t").h);
        let (r, moving) = m.rect(term.panels[0], term.rect, t0 + motion::BASE);
        assert!(!moving && r == term.rect, "done after BASE");
        assert!(!m.moving());
        // It comes back: the terminal shrinks at once, the scene appears in place.
        m.observe(&full, 1424.0, 800.0, t0, false);
        let (r, moving) = m.rect(
            PanelId::Terminal,
            full.rect(PanelId::Terminal).expect("t"),
            t0,
        );
        assert!(!moving && Some(r) == full.rect(PanelId::Terminal));
        // A resize never slides; Reduce Motion snaps.
        m.observe(&collapsed, 1400.0, 800.0, t0, false);
        assert!(!m.moving());
        m.observe(&full, 1400.0, 800.0, t0, false);
        m.observe(&collapsed, 1400.0, 800.0, t0, true);
        assert!(!m.moving());
    }
}
