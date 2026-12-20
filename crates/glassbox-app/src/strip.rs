//! The chat strip: a row of chips under the header, one per chat shown, to see what each is
//! doing and switch the main view between them.
//!
//! * A leading "Overview" chip shows every chat at once ([`crate::overview`]); a trailing "+"
//!   lists the chats seen but not shown ("Show this chat"), then the recent Codex chats found on
//!   disk that are neither ([`crate::codex_disk`], looked for while the menu is open: "Looking
//!   for Codex chats" until they are found), and says how to add one.
//! * A chip shows the chat's state (the glance glyph and colour), a pin when pinned, its title
//!   (or the nickname the user gave it) and, when it fits, its project folder. The active chip
//!   (the main view's chat) is raised. A click shows the chat; while hovered, two buttons pop it
//!   out or turn it off. Its context menu pins or unpins it, renames it, pops it out, turns it
//!   off and copies the session id.
//! * The order (`chats.order`): **manual**, the default, keeps the chips in the order their
//!   chats were turned on, and a chip dragged elsewhere stays there (saved in `state.json`);
//!   **recent** puts the most recently active first. Pinned chats come first in both. Either way
//!   the order holds still while the pointer is over the strip (or one of its menus is open, or
//!   just after a switch by key), so a chip never moves under it.
//! * Dragging a chip (manual order) shows a ghost of it under the pointer and a bar where it will
//!   land; releasing drops it there, Esc cancels. A pinned chip stays among the pinned ones. The
//!   drag paints only when the pointer moves (egui repaints on input; nothing asks for frames).
//! * Chips that do not fit scroll sideways (a trackpad swipe or Shift+wheel over the strip, or
//!   dragging a chip to an edge); a "+N" count says how many are out of view and lists them.
//! * A chat that starts to need the user pulses its chip once (an Arrival class wave, nothing
//!   with Reduce Motion); a working chat's glyph turns (Indicator class). Nothing else asks for
//!   frames, so an idle strip costs none. The strip keeps its buffers between frames: an idle
//!   frame allocates nothing for the order or the chips' plans.
//!
//! The Strip tier (a tall, narrow window) shows a compact form under its state card: smaller
//! chips with no folder, the overview chip as an icon.

use std::sync::Arc;
use std::time::Duration;

use egui::{CornerRadius, Galley, Rect, Sense, Stroke, StrokeKind, UiBuilder, pos2, vec2};
use glassbox_core::codex::DiskChat;
use glassbox_core::event::SessionKey;
use glassbox_core::model::RunKind;
use glassbox_core::watch::{MAX_NICKNAME_CHARS, SeenChat};

use crate::actions::UiAction;
use crate::activity::one_line;
use crate::badge;
use crate::chats::{ChatRow, folder_name};
use crate::glance;
use crate::motion::{self, Class, FrameCtx};
use crate::settings::ChatOrder;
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
/// Room the pin takes before a pinned chip's title.
const PIN_W: f32 = 14.0;
/// Space between chips.
const CHIP_GAP: f32 = 4.0;
/// Size of a chip's hover buttons.
const HOVER_BTN: f32 = 18.0;
/// Most chats the "+" and "+N" menus list.
const MAX_MENU_ROWS: usize = 12;
/// Most chats whose place the manual order remembers (as `state.json` keeps).
const MAX_MANUAL: usize = crate::ui_state::MAX_STRIP;
/// A chip dragged this close to an edge of the strip scrolls it (as the pointer moves).
const EDGE_SCROLL_W: f32 = 24.0;
/// How far one pointer move near an edge scrolls the chips.
const EDGE_SCROLL_STEP: f32 = 12.0;
/// The "+" menu's hint.
pub const ADD_HINT: &str =
    "Type /glassbox on in a Claude Code chat, or $glassbox on in Codex, to add it";
/// The heading of the Codex chats found on disk in the "+" menu.
pub const CODEX_HEADING: &str = "Recent Codex chats";
/// What the "+" menu says while it looks for them.
pub const CODEX_LOOKING: &str = "Looking for Codex chats\u{2026}";
/// The tip of a Codex chat found on disk.
const CODEX_TIP: &str = "Turn this chat on, as $glassbox on does";
/// The hint for users of the GlassBox plugin, whose command has the plugin's name.
pub const ADD_HINT_PLUGIN: &str =
    "Type /glassbox:glassbox on in a Claude Code chat, or $glassbox on in Codex, to add it";
/// The rename box's label (and its text field's accessible name).
pub const NICKNAME: &str = "Nickname";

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

/// A chip being dragged.
#[derive(Debug)]
struct ChipDrag {
    /// Its chat.
    key: SessionKey,
    /// Where on the chip it was grabbed (from its left edge).
    grab_dx: f32,
}

/// A chip being renamed.
#[derive(Debug)]
struct Rename {
    /// Its chat.
    key: SessionKey,
    /// The name being typed.
    text: String,
    /// The title it had when the box opened (unchanged text changes nothing).
    original: String,
    /// The text field took the keyboard focus (with the text selected).
    focused: bool,
    /// The box was drawn before (the click that opened it is no click elsewhere).
    shown: bool,
}

/// The overview chip's label and icon, laid out (kept while they fit).
#[derive(Debug)]
struct OverviewPlan {
    made: PlanFor,
    label: Arc<Galley>,
    icon: Arc<Galley>,
}

/// What the strip remembers between frames.
#[derive(Debug, Default)]
pub struct StripState {
    /// The order held while the pointer is over the strip.
    frozen: Option<Vec<SessionKey>>,
    /// The order drawn last (the keys and the swipe step through it).
    order: Vec<SessionKey>,
    /// The manual order: chats in the order they were turned on, as the user moved them. Chats
    /// not listed right now keep their place (one that is turned off leaves it, see
    /// [`StripState::forget`]).
    manual: Vec<SessionKey>,
    /// Bumped whenever `manual` changes (the app saves it then).
    manual_rev: u64,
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
    /// The chip being dragged.
    drag: Option<ChipDrag>,
    /// The chip being renamed.
    rename: Option<Rename>,
    // Buffers kept between frames (an idle frame allocates none of them).
    /// The drawn order, as indices into the rows.
    idx: Vec<usize>,
    /// Scratch space for reordering `idx`.
    scratch: Vec<usize>,
    /// The chips' measurements, in drawn order (reused while they fit, see [`plan_chips`]).
    plans: Vec<ChipPlan>,
    /// Room for the next frame's plans.
    spare_plans: Vec<ChipPlan>,
    /// The overview chip's label and icon, laid out.
    overview: Option<OverviewPlan>,
    /// Where each chip was laid out, in drawn order.
    rects: Vec<Rect>,
    /// The chips out of view (indices into the rows).
    hidden: Vec<usize>,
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
    /// Recent Codex chats found on disk (the "+" menu; those shown or seen are left out there).
    pub codex: &'a [DiskChat],
    /// Codex chats are being looked for.
    pub codex_pending: bool,
    /// The Codex chats found are stale (or were never looked for): the open menu asks for a look.
    pub codex_due: bool,
    /// Chats that have a window of their own.
    pub popped: &'a [SessionKey],
    /// The compact form (the Strip tier).
    pub compact: bool,
    /// How the chips are ordered (`chats.order`).
    pub order: ChatOrder,
}

impl StripState {
    /// The order drawn last, for the keys and the swipe.
    pub fn order(&self) -> &[SessionKey] {
        &self.order
    }

    /// The manual order (to save), and a revision that changes with it.
    pub fn manual(&self) -> (u64, &[SessionKey]) {
        (self.manual_rev, &self.manual)
    }

    /// Takes the manual order saved last run (`state.json`); chats not in it are added after.
    pub fn restore(&mut self, keys: &[String]) {
        self.manual.clear();
        for k in keys.iter().take(MAX_MANUAL) {
            let key = SessionKey::new(k.as_str());
            if !self.manual.contains(&key) {
                self.manual.push(key);
            }
        }
    }

    /// A chat was turned off (or is no longer listed): it leaves the manual order, so when it
    /// is turned on again it goes last.
    pub fn forget(&mut self, key: &SessionKey) {
        let before = self.manual.len();
        self.manual.retain(|k| k != key);
        if self.manual.len() != before {
            self.manual_rev += 1;
        }
        if self.drag.as_ref().is_some_and(|d| d.key == *key) {
            self.drag = None;
        }
        if self.rename.as_ref().is_some_and(|r| r.key == *key) {
            self.rename = None;
        }
    }

    /// `/clear` moved a chat to a new session (`from` to `to`): `to` takes `from`'s place in the
    /// manual order (so `from` turned off right after leaves no gap and `to` does not go last).
    pub fn moved(&mut self, from: &SessionKey, to: &SessionKey) {
        if from == to || !self.manual.contains(from) {
            return;
        }
        self.manual.retain(|k| k != to);
        if let Some(k) = self.manual.iter_mut().find(|k| *k == from) {
            *k = to.clone();
            self.manual_rev += 1;
        }
    }

    /// A chip is being dragged.
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// A chip is being dragged or renamed: Esc is the strip's (it cancels that) this frame.
    pub fn owns_escape(&self) -> bool {
        self.drag.is_some() || self.rename.is_some()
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

    /// Works out the order to draw `rows` in (see [`Self::drawn`]): by `mode`, pinned chats
    /// first; or the one held while the pointer is over the strip (`hold`), chats new since
    /// appended and chats gone dropped. Allocates only when a chat comes or goes.
    pub fn arrange(&mut self, rows: &[ChatRow], hold: bool, mode: ChatOrder) {
        self.adopt(rows);
        self.idx.clear();
        match mode {
            ChatOrder::Recent => self.idx.extend(0..rows.len()),
            ChatOrder::Manual => {
                for k in &self.manual {
                    if let Some(i) = rows.iter().position(|r| r.key == *k) {
                        self.idx.push(i);
                    }
                }
            }
        }
        pinned_first(rows, &mut self.idx, &mut self.scratch);
        if !hold {
            self.frozen = None;
        } else if self.frozen.is_none() {
            self.frozen = Some(self.order.clone());
        }
        if let Some(held) = &self.frozen {
            self.scratch.clear();
            for k in held {
                if let Some(i) = rows.iter().position(|r| r.key == *k) {
                    self.scratch.push(i);
                }
            }
            for &i in &self.idx {
                if !self.scratch.contains(&i) {
                    self.scratch.push(i);
                }
            }
            std::mem::swap(&mut self.idx, &mut self.scratch);
        }
        let same = self.order.len() == self.idx.len()
            && self
                .order
                .iter()
                .zip(&self.idx)
                .all(|(k, &i)| *k == rows[i].key);
        if !same {
            self.order.clear();
            self.order
                .extend(self.idx.iter().map(|&i| rows[i].key.clone()));
            if let Some(f) = &mut self.frozen {
                f.clone_from(&self.order);
            }
        }
    }

    /// The order worked out last ([`Self::arrange`]), as indices into its rows.
    #[cfg(test)]
    pub fn drawn(&self) -> &[usize] {
        &self.idx
    }

    /// Adds the chats of `rows` the manual order does not know yet, in the order they were turned
    /// on (chats shown without being turned on: the order they became active).
    fn adopt(&mut self, rows: &[ChatRow]) {
        self.scratch.clear();
        for (i, r) in rows.iter().enumerate() {
            if !self.manual.contains(&r.key) {
                self.scratch.push(i);
            }
        }
        if self.scratch.is_empty() {
            return;
        }
        let since = |r: &ChatRow| {
            if r.turned_on_ms > 0 {
                r.turned_on_ms
            } else {
                r.last_ms
            }
        };
        // Ties: the rows are most recent first, so the later row came first.
        self.scratch
            .sort_by(|&a, &b| since(&rows[a]).cmp(&since(&rows[b])).then(b.cmp(&a)));
        for &i in &self.scratch {
            self.manual.push(rows[i].key.clone());
        }
        // Beyond the cap, the places of chats not listed now are forgotten first.
        while self.manual.len() > MAX_MANUAL {
            match self
                .manual
                .iter()
                .position(|k| !rows.iter().any(|r| r.key == *k))
            {
                Some(i) => {
                    self.manual.remove(i);
                }
                None => break,
            }
        }
        self.manual_rev += 1;
    }

    /// Moves the chip at `from` in the drawn order to `to` (its place among the others) and
    /// makes the result the manual order. The held order follows at once.
    fn move_chip(&mut self, rows: &[ChatRow], from: usize, to: usize) {
        let Some(&moved) = self.idx.get(from) else {
            return;
        };
        let mut next: Vec<SessionKey> = self
            .idx
            .iter()
            .filter(|&&i| i != moved)
            .map(|&i| rows[i].key.clone())
            .collect();
        next.insert(to.min(next.len()), rows[moved].key.clone());
        let shown = next.len();
        for k in &self.manual {
            if !next[..shown].contains(k) {
                next.push(k.clone());
            }
        }
        if next != self.manual {
            self.manual = next;
            self.manual_rev += 1;
        }
        self.order.clear();
        self.order.extend_from_slice(&self.manual[..shown]);
        if self.frozen.is_some() {
            self.frozen = Some(self.order.clone());
        }
    }

    /// Where `key`'s chip is in the order worked out last.
    fn idx_of(&self, rows: &[ChatRow], key: &SessionKey) -> Option<usize> {
        self.idx.iter().position(|&i| rows[i].key == *key)
    }

    /// Updates the order without drawing (a tier with no strip): the keys still step through
    /// the chats in the order the strip would show (held for a moment after a switch at time
    /// `t`, see [`StripState::switched`]).
    pub fn follow(&mut self, rows: &[ChatRow], t: f64, mode: ChatOrder) {
        self.rect = None;
        self.drag = None;
        let hold = self.switch_hold(t);
        self.arrange(rows, hold, mode);
    }
}

/// Puts the pinned chats of `idx` first, each part in its order (`scratch` is reused).
fn pinned_first(rows: &[ChatRow], idx: &mut Vec<usize>, scratch: &mut Vec<usize>) {
    if !idx.iter().any(|&i| rows[i].pinned) {
        return;
    }
    scratch.clear();
    scratch.extend(idx.iter().copied().filter(|&i| rows[i].pinned));
    scratch.extend(idx.iter().copied().filter(|&i| !rows[i].pinned));
    std::mem::swap(idx, scratch);
}

/// Where a chip dragged from `from` (in the drawn order `idx`) lands with the pointer at `x`:
/// its place among the other chips (`rects`, drawn order), before the first whose middle is
/// right of the pointer. A pinned chip stays among the pinned ones, the others after them.
fn drop_index(rows: &[ChatRow], idx: &[usize], rects: &[Rect], from: usize, x: f32) -> usize {
    let others = || (0..rects.len().min(idx.len())).filter(move |&j| j != from);
    let to = others().filter(|&j| rects[j].center().x < x).count();
    let pinned = others().filter(|&j| rows[idx[j]].pinned).count();
    if rows[idx[from]].pinned {
        to.min(pinned)
    } else {
        to.max(pinned)
    }
}

/// What a chip's plan was laid out for, besides its chat's text: the form, the colours and font
/// atlas ([`theme::epoch`]) and the scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlanFor {
    compact: bool,
    epoch: u64,
    /// Pixels per point, as bits (galleys are rasterised for one scale).
    ppp: u32,
}

impl PlanFor {
    /// For laying out with `painter` now.
    fn now(painter: &egui::Painter, compact: bool) -> PlanFor {
        PlanFor {
            compact,
            epoch: theme::epoch(),
            ppp: painter.pixels_per_point().to_bits(),
        }
    }
}

/// How a chip looks, measured. Kept between frames ([`StripState`]) and laid out again only when
/// its chat's title, folder, agent or pin, the strip's form, the theme or the scale change.
#[derive(Debug)]
struct ChipPlan {
    /// Its chat.
    key: SessionKey,
    /// What it was laid out for.
    made: PlanFor,
    /// The title laid out at its widest (drawn as is when it fits).
    title: Arc<Galley>,
    /// The folder laid out at its widest (not in the compact strip).
    project: Option<Arc<Galley>>,
    /// The provider badge's text laid out ([`badge::layout`]; not in the compact strip).
    badge: Option<Arc<Galley>>,
    /// The agent and backend the badge names.
    agent: (Option<glassbox_core::provider::Provider>, Option<String>),
    /// The pin laid out, when pinned.
    pin: Option<Arc<Galley>>,
    w: f32,
}

impl ChipPlan {
    /// Still right for `row` laid out for `made` (compares; allocates nothing).
    fn fits(&self, row: &ChatRow, made: PlanFor) -> bool {
        self.made == made
            && self.key == row.key
            && self.pin.is_some() == row.pinned
            && self.title.text() == row.title
            && self.project.as_ref().map(|g| g.text())
                == row.project.as_deref().filter(|_| !made.compact)
            && self.agent.0 == row.provider
            && self.agent.1 == row.backend
    }
}

/// Measures a chip: the title (elided at its widest), the folder, the provider badge (not when
/// compact), the pin, the glyph and the padding.
fn plan_chip(painter: &egui::Painter, row: &ChatRow, compact: bool) -> ChipPlan {
    let made = PlanFor::now(painter, compact);
    let title_max = if compact {
        COMPACT_TITLE_MAX_W
    } else {
        TITLE_MAX_W
    };
    let title = one_line(
        painter,
        row.title.clone(),
        chip_font(compact),
        *theme::TEXT,
        title_max,
    );
    let project = row.project.as_ref().filter(|_| !compact).map(|p| {
        one_line(
            painter,
            p.clone(),
            theme::caption(),
            *theme::FAINT,
            PROJECT_MAX_W,
        )
    });
    let project_w = project.as_ref().map_or(0.0, |g| g.size().x + 8.0);
    let badge = row
        .badge()
        .filter(|_| !compact)
        .map(|b| badge::layout(painter, &b));
    let badge_w = badge.as_ref().map_or(0.0, |g| badge::galley_width(g) + 6.0);
    let pin = row.pinned.then(|| {
        painter.layout_no_wrap(
            icon::PUSH_PIN.to_owned(),
            egui::FontId::proportional(11.0),
            *theme::DIM,
        )
    });
    let pin_w = if row.pinned { PIN_W } else { 0.0 };
    let pad = if compact { 7.0 } else { 9.0 };
    // Room for the hover buttons at least.
    let w = (pad + 12.0 + 6.0 + pin_w + title.size().x + project_w + badge_w + pad + 2.0)
        .max(hover_buttons(row) * HOVER_BTN + 40.0);
    ChipPlan {
        key: row.key.clone(),
        made,
        title,
        project,
        badge,
        agent: (row.provider, row.backend.clone()),
        pin,
        w,
    }
}

/// The plans of the chips `idx` (rows `rows`) into `plans`, reusing those of `prev` that still
/// fit (`prev` is left empty, its room kept): a frame where no chip changed lays out nothing.
fn plan_chips(
    painter: &egui::Painter,
    rows: &[ChatRow],
    idx: &[usize],
    compact: bool,
    prev: &mut Vec<ChipPlan>,
    plans: &mut Vec<ChipPlan>,
) {
    let made = PlanFor::now(painter, compact);
    plans.clear();
    for &i in idx {
        let row = &rows[i];
        let plan = match prev.iter().position(|p| p.fits(row, made)) {
            Some(at) => prev.swap_remove(at),
            None => plan_chip(painter, row, compact),
        };
        plans.push(plan);
    }
    prev.clear();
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
    if cx.order != ChatOrder::Manual {
        st.drag = None;
    }
    let hold = st.menu_open
        || st.drag.is_some()
        || st.rename.is_some()
        || st.switch_hold(ui.input(|i| i.time))
        || st
            .rect
            .zip(ui.ctx().pointer_hover_pos())
            .is_some_and(|(r, p)| r.contains(p));
    st.rect = Some(rect);
    st.menu_open = false;
    st.arrange(cx.rows, hold, cx.order);
    if rect.width() < 60.0 || rect.height() < 16.0 {
        st.drag = None;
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
    let made = PlanFor::now(&painter, cx.compact);
    if st.overview.as_ref().is_none_or(|o| o.made != made) {
        let icon_size = 14.0;
        st.overview = Some(OverviewPlan {
            made,
            label: painter.layout_no_wrap(OVERVIEW.to_owned(), theme::small(), *theme::TEXT),
            icon: painter.layout_no_wrap(
                icon::SQUARES_FOUR.to_owned(),
                egui::FontId::proportional(icon_size),
                *theme::TEXT,
            ),
        });
    }
    let Some(ov_plan) = st.overview.as_ref() else {
        return;
    };
    let (ov_label, ov_icon) = (Arc::clone(&ov_plan.label), Arc::clone(&ov_plan.icon));
    let ov_w = if cx.compact {
        chip_h + 6.0
    } else {
        ov_label.size().x + 38.0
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
    let (icon_at, icon_align) = if cx.compact {
        (ov.center(), egui::Align2::CENTER_CENTER)
    } else {
        (pos2(ov.min.x + 9.0, cy), egui::Align2::LEFT_CENTER)
    };
    let icon_rect = icon_align.anchor_size(icon_at, ov_icon.size());
    painter.galley_with_override_text_color(
        icon_rect.min,
        ov_icon,
        theme::with_opacity(fg, opacity),
    );
    if !cx.compact {
        let at = egui::Align2::LEFT_CENTER.anchor_size(pos2(ov.min.x + 28.0, cy), ov_label.size());
        painter.galley_with_override_text_color(
            at.min,
            ov_label,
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

    // The chips between, scrolling sideways when they overflow. The buffers are taken for the
    // frame and given back at the end.
    let idx = std::mem::take(&mut st.idx);
    let mut prev = std::mem::take(&mut st.plans);
    let mut plans = std::mem::take(&mut st.spare_plans);
    let mut rects = std::mem::take(&mut st.rects);
    rects.clear();
    plan_chips(&painter, cx.rows, &idx, cx.compact, &mut prev, &mut plans);
    st.spare_plans = prev;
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
        st.drag = None;
        st.idx = idx;
        st.plans = plans;
        st.rects = rects;
        return;
    }
    let shown = chips_row(ui, st, cx, fx, (&idx, &plans, &mut rects), mid, chip_h);
    st.idx = idx;
    // The drag and the rename box read the order drawn (given back above).
    drag_ui(ui, st, cx, &plans, &rects, shown, fx);
    rename_ui(ui, st, cx, &rects, shown, fx);
    if overflow && !st.hidden.is_empty() {
        let count = Rect::from_min_size(
            pos2(mid.max.x + 6.0, cy - chip_h / 2.0),
            vec2(count_w - 8.0, chip_h),
        );
        let hidden = std::mem::take(&mut st.hidden);
        st.menu_open |= overflow_menu(ui, count, &hidden, cx, fx);
        st.hidden = hidden;
    }
    st.plans = plans;
    st.rects = rects;
}

/// The chips in `mid`, scrolling sideways; notes the chips out of view in `st.hidden`, a drag
/// started and a rename asked for. Returns the rect the chips show in.
fn chips_row(
    ui: &mut egui::Ui,
    st: &mut StripState,
    cx: &StripCx<'_>,
    fx: &mut FrameCtx,
    (idx, plans, rects): (&[usize], &[ChipPlan], &mut Vec<Rect>),
    mid: Rect,
    chip_h: f32,
) -> Rect {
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
    // A chip dragged to an edge scrolls the strip as the pointer moves there.
    let edge_scroll = st.drag.as_ref().and_then(|_| {
        let (pos, moved) = ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.delta() != egui::Vec2::ZERO,
            )
        });
        let x = pos.filter(|_| moved)?.x;
        if x < mid.min.x + EDGE_SCROLL_W {
            Some(EDGE_SCROLL_STEP)
        } else if x > mid.max.x - EDGE_SCROLL_W {
            Some(-EDGE_SCROLL_STEP)
        } else {
            None
        }
    });
    let draggable = cx.order == ChatOrder::Manual;
    let mut started = None;
    let mut rename = None;
    let out = egui::ScrollArea::horizontal()
        .id_salt("gb_strip_scroll")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(&mut child, |ui| {
            if let Some(dx) = edge_scroll {
                ui.scroll_with_delta(vec2(dx, 0.0));
            }
            ui.spacing_mut().item_spacing = vec2(CHIP_GAP, 0.0);
            ui.horizontal_centered(|ui| {
                for (plan, &i) in plans.iter().zip(idx) {
                    let row = &cx.rows[i];
                    let dragged = st.drag.as_ref().is_some_and(|d| d.key == row.key);
                    let c = chip(ui, row, plan, chip_h, cx, fx, (draggable, dragged));
                    st.menu_open |= c.menu;
                    if reveal.as_ref() == Some(&row.key) {
                        ui.scroll_to_rect(c.rect, None);
                    }
                    if let Some(grab_dx) = c.drag_started {
                        started = Some(ChipDrag {
                            key: row.key.clone(),
                            grab_dx,
                        });
                    }
                    if c.rename {
                        rename = Some(Rename {
                            key: row.key.clone(),
                            text: row.title.clone(),
                            original: row.title.clone(),
                            focused: false,
                            shown: false,
                        });
                    }
                    rects.push(c.rect);
                }
            });
        });
    if reveal.is_some() {
        st.revealed = reveal;
    }
    if started.is_some() {
        st.drag = started;
    }
    if rename.is_some() {
        st.rename = rename;
    }
    let shown = out.inner_rect;
    // Chips cut at an edge fade out there, so a cut reads as "more this way".
    let fade_w = 18.0_f32.min(shown.width() / 4.0);
    let painter = ui.painter_at(shown);
    let bg = theme::with_opacity(theme::BG, fx.opacity);
    if out.state.clamped_offset().x > 0.5 {
        let r = Rect::from_min_max(shown.min, pos2(shown.min.x + fade_w, shown.max.y));
        edge_fade(&painter, r, true, bg);
    }
    if out.state.clamped_offset().x + shown.width() < out.content_size.x - 0.5 {
        let r = Rect::from_min_max(pos2(shown.max.x - fade_w, shown.min.y), shown.max);
        edge_fade(&painter, r, false, bg);
    }
    st.hidden.clear();
    st.hidden.extend(
        rects
            .iter()
            .zip(idx)
            .filter(|(r, _)| r.min.x < shown.min.x - 1.0 || r.max.x > shown.max.x + 1.0)
            .map(|(_, &i)| i),
    );
    shown
}

/// The chip being dragged: a bar where it would land and its ghost under the pointer; on
/// release it moves there, Esc cancels. Asks for no frames: egui paints on pointer moves.
fn drag_ui(
    ui: &egui::Ui,
    st: &mut StripState,
    cx: &StripCx<'_>,
    plans: &[ChipPlan],
    rects: &[Rect],
    shown: Rect,
    fx: &FrameCtx,
) {
    let Some(grab_dx) = st.drag.as_ref().map(|d| d.grab_dx) else {
        return;
    };
    let from = st.drag.as_ref().and_then(|d| st.idx_of(cx.rows, &d.key));
    // Esc is taken: it cancels the drag and nothing else (the feed's selection, fullscreen).
    let (esc, down, pos) = ui.input_mut(|i| {
        (
            take_key(i, egui::Key::Escape),
            i.pointer.primary_down(),
            i.pointer.latest_pos(),
        )
    });
    let (Some(from), Some(pos), false) = (from, pos, esc) else {
        st.drag = None;
        return;
    };
    let (Some(&from_rect), Some(plan)) = (rects.get(from), plans.get(from)) else {
        st.drag = None;
        return;
    };
    let to = drop_index(cx.rows, &st.idx, rects, from, pos.x);
    if !down {
        if to != from {
            st.move_chip(cx.rows, from, to);
        }
        st.drag = None;
        return;
    }
    let layer = egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with("gb_chip_drag"));
    let painter = ui
        .ctx()
        .layer_painter(layer)
        .with_clip_rect(shown.expand(4.0));
    if to != from {
        // The bar in the gap the chip would land in.
        let mut others = (0..rects.len()).filter(|&j| j != from);
        let x = match others.clone().nth(to) {
            Some(j) => rects[j].min.x - CHIP_GAP / 2.0,
            None => others
                .next_back()
                .map_or(from_rect.min.x, |j| rects[j].max.x + CHIP_GAP / 2.0),
        };
        painter.rect_filled(
            Rect::from_center_size(pos2(x, from_rect.center().y), vec2(2.0, from_rect.height())),
            CornerRadius::same(1),
            theme::with_opacity(theme::ACCENT, fx.opacity),
        );
    }
    let x = (pos.x - grab_dx).clamp(
        shown.min.x - from_rect.width() / 2.0,
        (shown.max.x - from_rect.width() / 2.0).max(shown.min.x - from_rect.width() / 2.0),
    );
    let ghost = Rect::from_min_size(pos2(x, from_rect.min.y), from_rect.size());
    let radius = CornerRadius::same(theme::CONTROL_ROUNDING);
    painter.add(theme::ELEV_POPOVER.as_shape(ghost, radius));
    let row = &cx.rows[st.idx[from]];
    let look = ChipLook {
        active: cx.active == Some(&row.key),
        raised: true,
        over: false,
        compact: cx.compact,
        opacity: fx.opacity,
        spin: 0.0,
    };
    paint_chip(&painter, ghost, row, plan, &look);
}

/// The rename box under the chip being renamed: Enter or Save sets the nickname (empty: the
/// chat's own title again); Esc, Cancel or a click elsewhere leave it.
fn rename_ui(
    ui: &egui::Ui,
    st: &mut StripState,
    cx: &StripCx<'_>,
    rects: &[Rect],
    shown: Rect,
    fx: &mut FrameCtx,
) {
    let Some(at) = st.rename.as_ref().map(|r| st.idx_of(cx.rows, &r.key)) else {
        return;
    };
    let anchor = at.and_then(|i| rects.get(i)).map_or(shown, |r| {
        let left = r.min.x.clamp(shown.min.x, shown.max.x);
        Rect::from_min_max(pos2(left, r.min.y), pos2(left.max(r.max.x), r.max.y))
    });
    let Some(r) = st.rename.as_mut().filter(|_| at.is_some()) else {
        st.rename = None;
        return;
    };
    let mut done: Option<bool> = None;
    // The click that opened it (on the chip's menu) is no click elsewhere.
    let opening = !std::mem::replace(&mut r.shown, true);
    let area = egui::Area::new(ui.scope_id().with("gb_chip_rename"))
        .order(egui::Order::Foreground)
        .fixed_pos(anchor.left_bottom() + vec2(0.0, 4.0))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(240.0);
                let label = ui.label(
                    egui::RichText::new(NICKNAME)
                        .font(theme::small())
                        .color(theme::DIM),
                );
                // Focused (asked again until it is: the closing menu hands the focus back to
                // its chip) with the title selected, so typing replaces it.
                let id = ui.make_persistent_id("gb_nickname");
                if !r.focused && ui.memory(|m| m.has_focus(id)) {
                    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                    let all = egui::text::CCursorRange::select_all_str(&r.text);
                    state.cursor.set_char_range(Some(all));
                    state.store(ui.ctx(), id);
                    r.focused = true;
                }
                let edit = ui
                    .add(
                        egui::TextEdit::singleline(&mut r.text)
                            .id(id)
                            .char_limit(MAX_NICKNAME_CHARS)
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(label.id);
                if !r.focused {
                    edit.request_focus();
                }
                // Enter and Esc are taken: the feed under the box does not act on them too.
                if edit.lost_focus() && ui.input_mut(|i| take_key(i, egui::Key::Enter)) {
                    done = Some(true);
                }
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
                ui.label(
                    egui::RichText::new("Shown instead of its title. Empty: its own title.")
                        .font(theme::caption())
                        .color(theme::FAINT),
                );
            });
        });
    if done.is_none()
        && (ui.input_mut(|i| take_key(i, egui::Key::Escape))
            || (!opening && area.response.clicked_elsewhere()))
    {
        done = Some(false);
    }
    match done {
        Some(true) => {
            if r.text.trim() != r.original.trim() {
                let name = std::mem::take(&mut r.text);
                fx.actions.push(UiAction::RenameChat(r.key.clone(), name));
            }
            st.rename = None;
        }
        Some(false) => st.rename = None,
        None => st.menu_open = true,
    }
}

/// Takes a press of `key` (with any modifiers) from this frame's input: true if there was one.
fn take_key(i: &mut egui::InputState, key: egui::Key) -> bool {
    let modifiers = i.modifiers;
    i.consume_key(modifiers, key)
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

/// What a chip reports back.
struct ChipOut {
    /// Where it was laid out.
    rect: Rect,
    /// Its context menu is open.
    menu: bool,
    /// A drag of it started, grabbed this far from its left edge.
    drag_started: Option<f32>,
    /// Rename was picked in its menu.
    rename: bool,
}

/// How a chip is painted.
struct ChipLook {
    /// Its chat is the main view's.
    active: bool,
    /// Drawn raised (the active chip outside the overview, or a dragged ghost).
    raised: bool,
    /// The pointer is over it (or its menu is open): the hover buttons take its right end.
    over: bool,
    /// The compact strip.
    compact: bool,
    opacity: f32,
    /// The working glyph's turn, 0..1.
    spin: f32,
}

/// Paints a chip into `rect`: its surface, state glyph, pin, title, folder and badge (the
/// hover buttons are the caller's).
fn paint_chip(
    painter: &egui::Painter,
    rect: Rect,
    row: &ChatRow,
    plan: &ChipPlan,
    look: &ChipLook,
) {
    let opacity = look.opacity;
    paint_chip_bg(painter, rect, look.raised, look.over, opacity);
    if look.raised {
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
    if row.needs_you {
        painter.rect_stroke(
            rect,
            CornerRadius::same(theme::CONTROL_ROUNDING),
            Stroke::new(1.0, theme::tint(theme::STATE_NEEDS, 0.7 * opacity)),
            StrokeKind::Inside,
        );
    }
    let pad = if look.compact { 7.0 } else { 9.0 };
    let cy = rect.center().y;
    let r = if look.compact { 4.5 } else { 5.0 };
    theme::state_glyph(
        painter,
        pos2(rect.min.x + pad + r, cy),
        r,
        glance::state_glyph(row.state, look.spin),
        theme::with_opacity(glance::state_color(row.state), opacity),
    );
    let mut x = rect.min.x + pad + 2.0 * r + 7.0;
    if let Some(pin) = &plan.pin {
        let at = egui::Align2::LEFT_CENTER.anchor_size(pos2(x, cy), pin.size());
        painter.galley_with_override_text_color(
            at.min,
            Arc::clone(pin),
            theme::with_opacity(theme::DIM, opacity),
        );
        x += PIN_W;
    }
    // The hover buttons take the chip's right end; else the provider badge does.
    let mut right = if look.over {
        rect.max.x - hover_buttons(row) * HOVER_BTN - 6.0
    } else {
        rect.max.x - pad
    };
    if !look.over
        && let Some(b) = &plan.badge
    {
        let left = badge::paint_right_galley(painter, x, right, cy, b, 40.0, opacity);
        if left < right {
            right = left - 6.0;
        }
    }
    let ink = theme::with_opacity(if look.active { theme::TEXT } else { theme::DIM }, opacity);
    let room = (right - x).max(1.0);
    // The title as measured when it fits, else cut shorter.
    let title = if plan.title.size().x <= room + 0.5 {
        Arc::clone(&plan.title)
    } else {
        one_line(
            painter,
            row.title.clone(),
            chip_font(look.compact),
            ink,
            room,
        )
    };
    let tw = title.size().x;
    painter.galley_with_override_text_color(pos2(x, cy - title.size().y / 2.0), title, ink);
    if let Some(p) = plan.project.as_ref().filter(|_| !look.over) {
        let px = x + tw + 8.0;
        if right - px >= 24.0 {
            let faint = theme::with_opacity(theme::FAINT, opacity);
            let g = match row.project.as_ref() {
                Some(name) if p.size().x > right - px + 0.5 => {
                    one_line(painter, name.clone(), theme::caption(), faint, right - px)
                }
                _ => Arc::clone(p),
            };
            painter.galley_with_override_text_color(pos2(px, cy - g.size().y / 2.0), g, faint);
        }
    }
}

/// One chat's chip: `drag` says whether it can be dragged (manual order) and whether it is (it
/// then rests faded in its place while its ghost follows the pointer).
fn chip(
    ui: &mut egui::Ui,
    row: &ChatRow,
    plan: &ChipPlan,
    h: f32,
    cx: &StripCx<'_>,
    fx: &mut FrameCtx,
    (draggable, dragged): (bool, bool),
) -> ChipOut {
    let (_, rect) = ui.allocate_space(vec2(plan.w, h));
    let sense = if draggable {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let resp = ui.interact(rect, chip_id(ui, &row.key), sense);
    let active = cx.active == Some(&row.key);
    let words = glance::kind_words(row.state);
    resp.widget_info(|| {
        let label = format!("Chat: {} ({words})", row.title);
        egui::WidgetInfo::selected(egui::Role::Button, true, active, label)
    });
    let drag_started =
        (draggable && resp.drag_started_by(egui::PointerButton::Primary)).then(|| {
            resp.interact_pointer_pos()
                .map_or(0.0, |p| p.x - rect.min.x)
        });
    let mut out = ChipOut {
        rect,
        menu: false,
        drag_started,
        rename: false,
    };
    if !ui.is_rect_visible(rect) {
        return out;
    }
    let painter = ui.painter().clone();
    let over = !dragged && (resp.contains_pointer() || resp.context_menu_opened());
    let spin = if row.state == RunKind::Working && !fx.reduce_motion {
        fx.clock.want_in(Duration::ZERO, Class::Indicator);
        #[allow(clippy::cast_possible_truncation)]
        let t = fx.time_s.fract() as f32;
        t
    } else {
        0.0
    };
    let look = ChipLook {
        active,
        // In the overview no chat is raised (the main view shows them all).
        raised: active && !cx.overview,
        over,
        compact: cx.compact,
        // The chip being dragged rests faded in its place.
        opacity: if dragged { 0.35 } else { 1.0 } * fx.opacity,
        spin,
    };
    paint_chip(&painter, rect, row, plan, &look);
    if row.needs_you && !dragged {
        needs_pulse(&painter, rect, row, fx);
    }
    let popped = cx.popped.contains(&row.key);
    let cy = rect.center().y;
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
        if hover_button(
            ui,
            b1,
            icon::PICTURE_IN_PICTURE,
            pop_tip,
            &row.key,
            fx.opacity,
        ) {
            fx.actions.push(UiAction::PopOut(row.key.clone()));
        }
        if hover_button(ui, b2, icon::X, "Turn off", &row.key, fx.opacity) {
            fx.actions.push(UiAction::UnwatchChat(row.key.clone()));
        }
        // A chat that waits on the user: straight to where it runs.
        if row.needs_you
            && hover_button(
                ui,
                b1.translate(vec2(-HOVER_BTN - 1.0, 0.0)),
                icon::ARROW_SQUARE_OUT,
                JUMP_TIP,
                &row.key,
                fx.opacity,
            )
        {
            fx.actions.push(UiAction::JumpToChat(row.key.clone()));
        }
    }
    let resp = resp.on_hover_ui(|ui| {
        let tip = match &row.project {
            Some(p) => format!("{} \u{b7} {p} \u{b7} {words}", row.title),
            None => format!("{} \u{b7} {words}", row.title),
        };
        ui.label(tip);
    });
    if resp.clicked() && !active {
        fx.actions.push(UiAction::ShowChat(Some(row.key.clone())));
    } else if resp.clicked() && cx.overview {
        fx.actions.push(UiAction::SetOverview(false));
    }
    let menu = resp.context_menu(|ui| {
        ui.set_min_width(170.0);
        // Only a chat on the watch list keeps a pin and a nickname.
        if row.watched {
            let pin = if row.pinned { "Unpin" } else { "Pin" };
            if ui.button(pin).clicked() {
                fx.actions
                    .push(UiAction::PinChat(row.key.clone(), !row.pinned));
            }
            if ui.button(RENAME).clicked() {
                out.rename = true;
            }
        }
        let pop = if popped { "Show its window" } else { "Pop out" };
        if ui.button(pop).clicked() {
            fx.actions.push(UiAction::PopOut(row.key.clone()));
        }
        if ui.button(JUMP_TO_CHAT).clicked() {
            fx.actions.push(UiAction::JumpToChat(row.key.clone()));
        }
        if ui.button("Turn off").clicked() {
            fx.actions.push(UiAction::UnwatchChat(row.key.clone()));
        }
        if ui.button("Copy session id").clicked() {
            fx.actions
                .push(UiAction::CopyText(row.key.as_str().to_owned()));
        }
    });
    out.menu = menu.is_some();
    out
}

/// The chip menu's rename item.
pub const RENAME: &str = "Rename\u{2026}";
/// "Jump to chat": the menu item, and the tip of its buttons.
pub const JUMP_TO_CHAT: &str = "Jump to chat";
/// The tip of the "Jump to chat" buttons.
pub const JUMP_TIP: &str = "Jump to chat: bring its terminal or app forward";

/// How many hover buttons a chip shows: pop out and turn off, and "Jump to chat" when the chat
/// waits on the user.
fn hover_buttons(row: &ChatRow) -> f32 {
    if row.needs_you { 3.0 } else { 2.0 }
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
        // Codex chats on disk: looked for now that the menu is open (kept briefly).
        if cx.codex_due {
            fx.actions.push(UiAction::ListCodexChats);
        }
        if codex_rows(ui, cx, fx) {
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

/// The "+" menu's recent Codex chats found on disk that are neither shown nor seen; a click turns
/// one on. While they are looked for, says so (asking for frames until they are found). True
/// when it drew anything.
fn codex_rows(ui: &mut egui::Ui, cx: &StripCx<'_>, fx: &mut FrameCtx) -> bool {
    let known = |id: &str| {
        cx.rows.iter().any(|r| r.key.as_str() == id) || cx.seen.iter().any(|s| s.session == id)
    };
    let chats: Vec<&DiskChat> = cx
        .codex
        .iter()
        .filter(|c| !known(&c.session_id))
        .take(MAX_MENU_ROWS)
        .collect();
    if chats.is_empty() && !cx.codex_pending && !cx.codex_due {
        return false;
    }
    ui.label(theme::caption_upper(CODEX_HEADING, *theme::FAINT));
    if chats.is_empty() {
        ui.label(
            egui::RichText::new(CODEX_LOOKING)
                .font(theme::small())
                .color(theme::DIM),
        );
    }
    if cx.codex_pending {
        // The answer comes from another thread: look again shortly, only while the menu is open.
        fx.clock
            .want_in(Class::Indicator.period(), Class::Indicator);
    }
    for c in chats {
        let folder = c.cwd.as_deref().and_then(folder_name);
        let title = c
            .title
            .clone()
            .or_else(|| folder.clone())
            .unwrap_or_else(|| "Codex chat".to_string());
        let folder = folder.filter(|f| *f != title);
        let tag = glassbox_core::provider::badge_text(
            glassbox_core::provider::Provider::Codex,
            c.backend.as_deref(),
        );
        let mut job = egui::text::LayoutJob::default();
        job.append(
            &title,
            0.0,
            egui::TextFormat::simple(theme::label(), *theme::TEXT),
        );
        for part in folder.as_deref().into_iter().chain([tag.as_ref()]) {
            job.append(
                part,
                8.0,
                egui::TextFormat::simple(theme::caption(), *theme::FAINT),
            );
        }
        job.append(
            &crate::chats_ui::ago(fx.now_ms, c.modified_ms),
            8.0,
            egui::TextFormat::simple(theme::caption(), *theme::FAINT),
        );
        let name = format!("Show {title} ({tag})");
        let resp = ui.add(egui::Button::new(job).frame(false).truncate());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name.as_str()));
        if resp.on_hover_text(CODEX_TIP).clicked() {
            fx.actions
                .push(UiAction::WatchCodexChat(Box::new(c.clone())));
        }
    }
    true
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
            pinned: false,
            turned_on_ms: 0,
        }
    }

    /// A chat turned on at `on_ms`, last active at `last_ms`.
    fn on(key: &str, on_ms: u64, last_ms: u64) -> ChatRow {
        ChatRow {
            turned_on_ms: on_ms,
            ..row(key, last_ms)
        }
    }

    fn pinned(r: ChatRow) -> ChatRow {
        ChatRow { pinned: true, ..r }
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
            let badge = |r: &ChatRow, compact| plan(r, compact).badge.map(|g| g.text().to_owned());
            assert_eq!(badge(&plain, false), None);
            assert_eq!(badge(&claude, false).as_deref(), Some("Claude"));
            assert_eq!(
                badge(&deepseek, false).as_deref(),
                Some("Claude \u{b7} DeepSeek")
            );
            assert!(plan(&claude, false).w > plan(&plain, false).w);
            assert!(plan(&deepseek, false).w > plan(&claude, false).w);
            // The compact strip has no room for it.
            assert_eq!(badge(&claude, true), None);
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
        st.arrange(
            &[row("a", 3), row("b", 2), row("c", 1)],
            false,
            ChatOrder::Recent,
        );
        assert_eq!(keys(&st), ["a", "b", "c"]);
        // c becomes the most recent while the pointer is over the strip: nothing moves, and a new
        // chat joins at the end.
        st.arrange(
            &[row("c", 9), row("a", 3), row("b", 2)],
            true,
            ChatOrder::Recent,
        );
        assert_eq!(keys(&st), ["a", "b", "c"]);
        st.arrange(
            &[row("d", 10), row("c", 9), row("a", 3)],
            true,
            ChatOrder::Recent,
        );
        assert_eq!(keys(&st), ["a", "c", "d"], "b left, d joined at the end");
        // The pointer leaves: the live order.
        st.arrange(
            &[row("d", 10), row("c", 9), row("a", 3)],
            false,
            ChatOrder::Recent,
        );
        assert_eq!(keys(&st), ["d", "c", "a"]);
    }

    #[test]
    fn the_order_holds_still_between_quick_switches() {
        let mut st = StripState::default();
        st.follow(
            &[row("a", 3), row("b", 2), row("c", 1)],
            10.0,
            ChatOrder::Recent,
        );
        assert_eq!(keys(&st), ["a", "b", "c"]);
        // Ctrl+Tab to b; b works on and becomes the most recent: the next press still sees
        // a, b, c (and goes on to c).
        st.switched(10.0);
        st.follow(
            &[row("b", 9), row("a", 3), row("c", 1)],
            10.5,
            ChatOrder::Recent,
        );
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
            ChatOrder::Recent,
        );
        assert_eq!(keys(&st), ["b", "a", "c"]);
    }

    fn manual_keys(st: &StripState) -> Vec<&str> {
        st.manual().1.iter().map(SessionKey::as_str).collect()
    }

    #[test]
    fn manual_order_keeps_the_order_chats_were_turned_on() {
        let mut st = StripState::default();
        // Rows come most recently active first; a was turned on first.
        let rows = [on("c", 30, 300), on("a", 10, 200), on("b", 20, 100)];
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["a", "b", "c"]);
        // Activity does not move them.
        let rows = [on("b", 20, 900), on("c", 30, 300), on("a", 10, 200)];
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["a", "b", "c"]);
        // A chat turned on later goes last, even when it is the most active.
        let rows = [
            on("d", 40, 1000),
            on("b", 20, 900),
            on("c", 30, 300),
            on("a", 10, 200),
        ];
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["a", "b", "c", "d"]);
        // Recent: the most recently active first (the manual order is kept for later).
        st.arrange(&rows, false, ChatOrder::Recent);
        assert_eq!(keys(&st), ["d", "b", "c", "a"]);
        assert_eq!(manual_keys(&st), ["a", "b", "c", "d"]);
        // A chat shown without being turned on joins by when it became active.
        let rows = [row("mcp", 950), on("d", 40, 1000), on("a", 10, 200)];
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["a", "d", "mcp"]);
    }

    #[test]
    fn pinned_chats_come_first_in_either_order() {
        let mut st = StripState::default();
        let rows = [on("c", 30, 300), pinned(on("b", 20, 200)), on("a", 10, 100)];
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["b", "a", "c"]);
        st.arrange(&rows, false, ChatOrder::Recent);
        assert_eq!(keys(&st), ["b", "c", "a"]);
        let rows = [
            pinned(on("c", 30, 300)),
            pinned(on("b", 20, 200)),
            on("a", 10, 100),
        ];
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(
            keys(&st),
            ["b", "c", "a"],
            "the pinned keep their own order"
        );
    }

    #[test]
    fn a_dropped_chip_stays_where_it_was_dropped_and_pins_stay_first() {
        let mut st = StripState::default();
        let rows = [
            on("a", 10, 1),
            on("b", 20, 1),
            on("c", 30, 1),
            on("d", 40, 1),
        ];
        st.arrange(&rows, false, ChatOrder::Manual);
        let rev = st.manual().0;
        // Chips 100 wide from x = 0, 4 apart.
        let rects: Vec<Rect> = (0..4)
            .map(|i| {
                #[allow(clippy::cast_precision_loss)]
                let x = i as f32 * 104.0;
                Rect::from_min_size(pos2(x, 0.0), vec2(100.0, 24.0))
            })
            .collect();
        // a dragged past c's middle lands after c.
        let to = drop_index(&rows, st.drawn(), &rects, 0, 260.0);
        assert_eq!(to, 2);
        st.move_chip(&rows, 0, to);
        assert_eq!(keys(&st), ["b", "c", "a", "d"]);
        assert!(st.manual().0 > rev, "a change to save");
        // Held (the pointer is still over the strip): the new order shows at once.
        st.arrange(&rows, true, ChatOrder::Manual);
        assert_eq!(keys(&st), ["b", "c", "a", "d"]);
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["b", "c", "a", "d"]);
        // Dropped left of everything: first.
        assert_eq!(drop_index(&rows, st.drawn(), &rects, 3, -5.0), 0);

        // With b pinned, an unpinned chip cannot go before it, nor b after an unpinned one.
        let rows = [
            on("a", 10, 1),
            pinned(on("b", 20, 1)),
            on("c", 30, 1),
            on("d", 40, 1),
        ];
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["b", "c", "a", "d"]);
        assert_eq!(drop_index(&rows, st.drawn(), &rects, 3, -5.0), 1);
        assert_eq!(drop_index(&rows, st.drawn(), &rects, 0, 400.0), 0);
    }

    #[test]
    fn a_chat_turned_off_and_on_again_goes_last() {
        let mut st = StripState::default();
        let rows = [on("a", 10, 1), on("b", 20, 1), on("c", 30, 1)];
        st.arrange(&rows, false, ChatOrder::Manual);
        st.forget(&SessionKey::new("a"));
        let rows = [on("b", 20, 1), on("c", 30, 1)];
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["b", "c"]);
        let rows = [on("a", 50, 1), on("b", 20, 1), on("c", 30, 1)];
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["b", "c", "a"]);
        // A chat merely not listed for a while keeps its place.
        st.arrange(&rows[1..], false, ChatOrder::Manual);
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["b", "c", "a"]);
    }

    #[test]
    fn the_manual_order_survives_a_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("state.json");
        let rows = [on("a", 10, 1), on("b", 20, 1), on("c", 30, 1)];
        let mut st = StripState::default();
        st.arrange(&rows, false, ChatOrder::Manual);
        st.move_chip(&rows, 2, 0);
        assert_eq!(keys(&st), ["c", "a", "b"]);
        // The app saves it as state.json's strip.order.
        let mut store = crate::ui_state::StateStore::load(Some(path.clone()));
        let order: Vec<String> = st.manual().1.iter().map(|k| k.0.clone()).collect();
        assert!(store.update(std::time::Instant::now(), |s| s.strip.order = order));
        store.flush().expect("saved");
        // Next run.
        let store = crate::ui_state::StateStore::load(Some(path));
        let mut st = StripState::default();
        st.restore(&store.state().strip.order);
        let rev = st.manual().0;
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["c", "a", "b"]);
        assert_eq!(st.manual().0, rev, "nothing new to save");
        // A chat new since then goes after them.
        let rows = [
            on("d", 5, 1),
            on("a", 10, 1),
            on("b", 20, 1),
            on("c", 30, 1),
        ];
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["c", "a", "b", "d"]);
    }

    #[test]
    fn the_manual_order_forgets_chats_gone_first_beyond_its_cap() {
        let mut st = StripState::default();
        let old: Vec<String> = (0..MAX_MANUAL).map(|i| format!("old-{i}")).collect();
        st.restore(&old);
        let rows = [on("new", 10, 1)];
        st.arrange(&rows, false, ChatOrder::Manual);
        let (_, manual) = st.manual();
        assert_eq!(manual.len(), MAX_MANUAL);
        assert_eq!(manual.last().map(SessionKey::as_str), Some("new"));
        assert!(!manual.iter().any(|k| k.as_str() == "old-0"));
    }

    #[test]
    fn an_idle_strip_rebuilds_nothing() {
        let mut st = StripState::default();
        let rows = [on("a", 10, 1), on("b", 20, 1)];
        st.arrange(&rows, false, ChatOrder::Manual);
        let (rev, ptr) = (st.manual().0, st.order().as_ptr());
        for _ in 0..3 {
            st.arrange(&rows, false, ChatOrder::Manual);
            st.arrange(&rows, true, ChatOrder::Manual);
        }
        assert_eq!(st.manual().0, rev);
        assert_eq!(st.order().as_ptr(), ptr, "the drawn order is not rebuilt");
    }

    #[test]
    fn a_chat_moved_by_clear_keeps_its_place() {
        let mut st = StripState::default();
        let rows = [on("a", 10, 1), on("b", 20, 1), on("c", 30, 1)];
        st.arrange(&rows, false, ChatOrder::Manual);
        st.move_chip(&rows, 2, 0);
        assert_eq!(keys(&st), ["c", "a", "b"]);
        let rev = st.manual().0;
        // `/clear` in "c": "n" takes its place, and "c" turned off right after changes nothing.
        st.moved(&SessionKey::new("c"), &SessionKey::new("n"));
        st.forget(&SessionKey::new("c"));
        assert!(st.manual().0 > rev, "saved");
        let rows = [on("a", 10, 1), on("b", 20, 1), on("n", 90, 1)];
        st.arrange(&rows, false, ChatOrder::Manual);
        assert_eq!(keys(&st), ["n", "a", "b"]);
        // A chat the order does not know moves nothing.
        let rev = st.manual().0;
        st.moved(&SessionKey::new("zz"), &SessionKey::new("a"));
        assert_eq!(st.manual().0, rev);
        assert_eq!(keys(&st), ["n", "a", "b"]);
    }

    /// Draws the strip over `rows` once; `st` keeps what it keeps between frames.
    fn draw(ctx: &egui::Context, st: &mut StripState, rows: &[ChatRow]) {
        let mut clock = motion::AnimClock::new(std::time::Instant::now(), 1_000);
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut fx = FrameCtx {
                now_ms: 1_000,
                time_s: 0.0,
                clock: &mut clock,
                reduce_motion: true,
                last_event_at: None,
                density: crate::settings::Density::default(),
                opacity: 1.0,
                selected: None,
                actions: &mut actions,
            };
            let cx = StripCx {
                rows,
                active: None,
                overview: false,
                seen: &[],
                codex: &[],
                codex_pending: false,
                codex_due: false,
                popped: &[],
                compact: false,
                order: ChatOrder::Manual,
            };
            let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, STRIP_H));
            strip_ui(ui, rect, st, &cx, &mut fx);
        });
        out.textures_delta.clear();
    }

    /// The chips' titles as laid out last frame.
    fn titles(st: &StripState) -> Vec<Arc<Galley>> {
        st.plans.iter().map(|p| Arc::clone(&p.title)).collect()
    }

    /// A frame where no chip changed lays nothing out again (the plans, the overview chip's
    /// label); a chip whose title, pin or folder changed is laid out again, the others not.
    #[test]
    fn a_strip_redrawn_unchanged_lays_out_nothing() {
        use glassbox_core::provider::Provider;
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut st = StripState::default();
        let mut rows = vec![
            ChatRow {
                project: Some("shop".into()),
                provider: Some(Provider::ClaudeCode),
                ..on("a", 10, 1)
            },
            on("b", 20, 1),
        ];
        draw(&ctx, &mut st, &rows);
        let (first, label) = (titles(&st), st.overview.as_ref().map(|o| o.label.clone()));
        assert_eq!(first.len(), 2);
        for _ in 0..3 {
            draw(&ctx, &mut st, &rows);
        }
        let again = titles(&st);
        assert!(first.iter().zip(&again).all(|(a, b)| Arc::ptr_eq(a, b)));
        assert!(
            label
                .zip(st.overview.as_ref())
                .is_some_and(|(a, b)| Arc::ptr_eq(&a, &b.label))
        );
        // "b" renamed and "a" pinned: both laid out again, in their new order.
        rows[1].title = "Release train".into();
        draw(&ctx, &mut st, &rows);
        let renamed = titles(&st);
        assert!(Arc::ptr_eq(&renamed[0], &first[0]));
        assert!(!Arc::ptr_eq(&renamed[1], &first[1]));
        assert_eq!(renamed[1].text(), "Release train");
        rows[0].pinned = true;
        draw(&ctx, &mut st, &rows);
        assert!(st.plans[0].pin.is_some());
        assert!(!Arc::ptr_eq(&st.plans[0].title, &first[0]));
        // A new palette lays every chip out again.
        theme::set_palette(&theme::LIGHT);
        draw(&ctx, &mut st, &rows);
        assert!(!Arc::ptr_eq(&st.plans[1].title, &renamed[1]));
        theme::set_palette(&theme::DARK);
    }
}
