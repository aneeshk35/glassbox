//! Pop-outs: a chat in a window of its own, beside the main window.
//!
//! Each pop-out is an immediate egui viewport ([`egui::Context::show_viewport_immediate`]) with a
//! stable [`ViewportId`] ([`viewport_id`]) and a [`ViewportBuilder`] that only changes when the
//! user pins the window, so the window is never re-created or resized behind the user's back. It
//! opens at [`DEFAULT_SIZE`], or at the size the chat's last pop-out had this run (at most
//! [`MAX_SIZES`] remembered). At most [`MAX_POPOUTS`] are open at once; they are not restored
//! after a restart.
//!
//! The window paints its own background and shows a compact header (the state pill, the chat's
//! title, a pin that keeps it on top of other windows, and "Pop back in", which closes it and
//! shows the chat in the main window) over the chat's own view ([`crate::view`]), laid out for
//! the window's shape like the main window: a tiny or short window shows the HUD's micro or
//! ticker tier instead. It closes when the user closes it or the chat is turned off.
//!
//! Pop-outs share the app's one animation clock: a pop-out is drawn inside the main window's
//! frame (eframe repaints its parent for it), only states what it wants, and the main window
//! hands the clock to egui once at the end of its frame. Where the platform has no native
//! windows (and in tests), egui shows the viewport as a window inside the main one.

use std::collections::VecDeque;

use egui::{
    CornerRadius, Rect, Sense, UiBuilder, Vec2, ViewportBuilder, ViewportClass, ViewportId,
    WindowLevel, pos2, vec2,
};
use glassbox_core::event::SessionKey;
use glassbox_core::model::{Model, RunKind};

use crate::actions::UiAction;
use crate::glance;
use crate::hud::{self, Tier};
use crate::motion::FrameCtx;
use crate::theme::{self, icon};
use crate::view::{ViewCx, ViewId, ViewState, view_ui};

/// Most pop-outs open at once.
pub const MAX_POPOUTS: usize = 6;
/// A pop-out's size the first time its chat pops out.
pub const DEFAULT_SIZE: Vec2 = vec2(560.0, 720.0);
/// The smallest a pop-out can be made (its micro tier still reads).
pub const MIN_SIZE: Vec2 = vec2(140.0, 72.0);
/// Most chats whose pop-out size is remembered.
pub const MAX_SIZES: usize = 50;
/// Height of a pop-out's header.
pub const HEADER_H: f32 = 38.0;
/// The first view id given to a pop-out (the main view is 0).
const FIRST_VIEW: u64 = 100;
/// Tooltip (and accessible name) of the pin.
pub const PIN_TIP: &str = "Keep this window on top";
/// The pin's context-menu entry while pinned.
pub const UNPIN: &str = "Stop keeping on top";
/// Tooltip (and accessible name) of "Pop back in".
pub const POP_IN_TIP: &str = "Pop back in";

/// The viewport of `key`'s pop-out (stable across frames and runs).
pub fn viewport_id(key: &SessionKey) -> ViewportId {
    ViewportId::from_hash_of(("gb_popout", key.as_str()))
}

/// One chat's window.
pub struct PopOut {
    pub key: SessionKey,
    /// The window's view of the chat.
    pub view: ViewState,
    /// It is kept on top of other windows.
    pub pinned: bool,
    pub id: ViewportId,
    /// The window as built; changed only by pinning and by the chat's title (egui sends a
    /// changed builder's difference as commands, so the window is not re-created).
    builder: ViewportBuilder,
}

/// The OS title of a window showing the chat titled `title`.
fn window_title(title: &str) -> String {
    format!("{title} \u{2014} GlassBox")
}

impl PopOut {
    /// The window's builder (the same every frame unless pinned, unpinned or retitled).
    pub fn builder(&self) -> ViewportBuilder {
        self.builder.clone()
    }

    /// The chat's title is now `title` (it often comes after the window opened, from the
    /// transcript): the window's own title (the taskbar, Alt+Tab) follows.
    pub fn retitle(&mut self, title: &str) {
        let t = window_title(title);
        if self.builder.title.as_deref() != Some(t.as_str()) {
            self.builder = self.builder.clone().with_title(t);
        }
    }
}

/// The open pop-outs and the sizes their chats' windows last had.
#[derive(Default)]
pub struct PopOuts {
    pub list: Vec<PopOut>,
    sizes: VecDeque<(SessionKey, Vec2)>,
    next_view: u64,
}

/// Why a chat could not pop out.
#[derive(Debug, PartialEq, Eq)]
pub struct Full;

impl PopOuts {
    /// Opens `key`'s window titled `title` (true), or says it is open already (false); `Full`
    /// when [`MAX_POPOUTS`] are open. `model` is what its view shows first; `follow` the code
    /// panel's follow setting.
    pub fn open(
        &mut self,
        key: &SessionKey,
        title: &str,
        model: &Model,
        follow: bool,
    ) -> Result<bool, Full> {
        if self.contains(key) {
            return Ok(false);
        }
        if self.list.len() >= MAX_POPOUTS {
            return Err(Full);
        }
        let n = self.next_view;
        self.next_view = self.next_view.wrapping_add(1);
        let mut view = ViewState::new(ViewId(FIRST_VIEW + n), follow);
        view.show_chat(Some(key.clone()), model);
        let size = self.size_for(key);
        let builder = ViewportBuilder::default()
            .with_title(window_title(title))
            .with_app_id("glassbox")
            .with_inner_size(size)
            .with_min_inner_size(MIN_SIZE)
            .with_window_level(WindowLevel::Normal);
        self.list.push(PopOut {
            key: key.clone(),
            view,
            pinned: false,
            id: viewport_id(key),
            builder,
        });
        Ok(true)
    }

    /// Closes `key`'s window; true when it was open.
    pub fn close(&mut self, key: &SessionKey) -> bool {
        let before = self.list.len();
        self.list.retain(|p| &p.key != key);
        before != self.list.len()
    }

    pub fn contains(&self, key: &SessionKey) -> bool {
        self.list.iter().any(|p| &p.key == key)
    }

    /// The chats with a window.
    pub fn keys(&self) -> Vec<SessionKey> {
        self.list.iter().map(|p| p.key.clone()).collect()
    }

    /// Keeps `key`'s window on top of other windows (or not).
    pub fn set_pinned(&mut self, key: &SessionKey, on: bool) {
        if let Some(p) = self.list.iter_mut().find(|p| &p.key == key) {
            p.pinned = on;
            let level = if on {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            };
            p.builder = p.builder.clone().with_window_level(level);
        }
    }

    /// Opens `key`'s window (when it has not shown yet) at `pos` (outer, points; `None`: where
    /// the platform puts it) and `size` (inner, points), where it was last.
    pub fn place(&mut self, key: &SessionKey, pos: Option<egui::Pos2>, size: Vec2) {
        if let Some(p) = self.list.iter_mut().find(|p| &p.key == key) {
            let mut b = p.builder.clone().with_inner_size(size.max(MIN_SIZE));
            if let Some(pos) = pos {
                b = b.with_position(pos);
            }
            p.builder = b;
        }
    }

    /// The size `key`'s window opens at.
    pub fn size_for(&self, key: &SessionKey) -> Vec2 {
        self.sizes
            .iter()
            .find(|(k, _)| k == key)
            .map_or(DEFAULT_SIZE, |(_, s)| *s)
    }

    /// Remembers the size of `key`'s window (for the next time it pops out this run).
    pub fn remember(&mut self, key: &SessionKey, size: Vec2) {
        if !(size.x.is_finite() && size.y.is_finite()) || size.x < 1.0 || size.y < 1.0 {
            return;
        }
        let size = size.max(MIN_SIZE);
        if self
            .sizes
            .front()
            .is_some_and(|(k, s)| k == key && *s == size)
        {
            return;
        }
        self.sizes.retain(|(k, _)| k != key);
        self.sizes.push_front((key.clone(), size));
        self.sizes.truncate(MAX_SIZES);
    }

    /// The views of every pop-out.
    pub fn views_mut(&mut self) -> impl Iterator<Item = &mut ViewState> {
        self.list.iter_mut().map(|p| &mut p.view)
    }
}

/// What a pop-out draws from.
#[derive(Clone, Copy)]
pub struct PopCx<'a> {
    /// The chat's model (its shard, else the global model).
    pub model: &'a Model,
    /// The chat's title.
    pub title: &'a str,
    /// The chat's provider badge ("Claude"), when it runs in a coding agent.
    pub badge: Option<&'a str>,
    /// The docked inspector's width.
    pub inspector_w: f32,
    /// The window's view takes the selection keys (always, in a window of its own).
    pub keys: bool,
    /// Plain-English errors and site icons for the Research panel.
    pub research: &'a crate::research_panel::ResearchPrefs,
}

/// What a pop-out asked for.
#[derive(Debug, Default)]
pub struct PopOutput {
    /// Its view's and its header's requests (for its view, or the app).
    pub actions: Vec<UiAction>,
    /// The user closed the window.
    pub close: bool,
    /// Its size this frame.
    pub size: Option<Vec2>,
    /// The inspector seam was dragged to this width.
    pub inspector_w: Option<f32>,
    /// Where its view was drawn, and on which layer (for the main window's key routing when
    /// it is embedded there).
    pub spot: Option<(Rect, egui::LayerId)>,
}

/// Draws a pop-out's window content into `ui` (the viewport's, or the embedded window's).
pub fn popout_ui(
    ui: &mut egui::Ui,
    class: ViewportClass,
    p: &mut PopOut,
    cx: PopCx<'_>,
    fx: &mut FrameCtx,
) -> PopOutput {
    let mut out = PopOutput::default();
    let embedded = class == ViewportClass::EmbeddedWindow;
    if !embedded && ui.ctx().input(|i| i.viewport().close_requested()) {
        out.close = true;
    }
    let rect = if embedded {
        Rect::from_min_size(ui.max_rect().min, ui.max_rect().size().max(vec2(1.0, 1.0)))
    } else {
        ui.max_rect()
    };
    out.size = Some(if embedded {
        rect.size()
    } else {
        ui.ctx()
            .input(|i| i.viewport().inner_rect.map(|r| r.size()))
            .unwrap_or(rect.size())
    });
    if embedded {
        // The embedded window takes its full size (its content does not shrink it).
        ui.allocate_rect(rect, Sense::hover());
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(("gb_popout", p.key.as_str()))
            .max_rect(rect),
    );
    let ui = &mut child;
    ui.set_clip_rect(rect.intersect(ui.clip_rect()));
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, theme::BG);
    let g = glance::build(cx.model, Some(&p.key), fx.now_ms);
    let tier = hud::choose_tier(
        rect.width(),
        rect.height(),
        p.view.tier,
        false,
        false,
        false,
    );
    p.view.tier = Some(tier);
    let mut actions = Vec::new();
    if matches!(tier, Tier::Micro | Tier::Ticker) {
        // No timeline there to leave a replay with.
        p.view.go_live();
    }
    {
        let mut wfx = FrameCtx {
            now_ms: fx.now_ms,
            time_s: ui.input(|i| i.time),
            clock: &mut *fx.clock,
            reduce_motion: fx.reduce_motion,
            last_event_at: fx.last_event_at,
            density: fx.density,
            opacity: 1.0,
            selected: None,
            actions: &mut actions,
        };
        match tier {
            Tier::Micro => {
                hud::micro_ui(ui, rect, &g, &hud::Look::default(), &mut wfx);
            }
            Tier::Ticker => {
                hud::ticker_ui(ui, rect, &g, &hud::Look::default(), &mut wfx);
            }
            _ => {
                let header = Rect::from_min_size(rect.min, vec2(rect.width(), HEADER_H));
                header_ui(ui, header, p, cx, &g, &mut wfx);
            }
        }
    }
    p.view.glance = g;
    if matches!(tier, Tier::Micro | Tier::Ticker) {
        // No room for the header's buttons: its context menu has them.
        let whole = ui.interact(rect, ui.scope_id().with("gb_popout_menu"), Sense::hover());
        whole.container_context_menu(|ui| {
            ui.set_min_width(180.0);
            let pin = if p.pinned { UNPIN } else { PIN_TIP };
            if ui.button(pin).clicked() {
                actions.push(UiAction::PinPopOut(p.key.clone(), !p.pinned));
            }
            if ui.button(POP_IN_TIP).clicked() {
                actions.push(UiAction::PopIn(p.key.clone()));
            }
            if ui.button(crate::strip::JUMP_TO_CHAT).clicked() {
                actions.push(UiAction::JumpToChat(p.key.clone()));
            }
        });
    }
    if matches!(tier, Tier::Full | Tier::Strip) {
        let margin = if rect.width() >= 320.0 {
            theme::GAP
        } else {
            2.0
        };
        let body = Rect::from_min_max(
            pos2(rect.min.x + margin, rect.min.y + HEADER_H + margin),
            pos2(rect.max.x - margin, rect.max.y - margin),
        );
        if body.width() > 40.0 && body.height() > 40.0 {
            p.view.sync_replay(cx.model);
            let replay = p.view.replay_cache.take();
            let vcx = ViewCx {
                live: cx.model,
                replay: replay.as_ref().map(|(s, m)| (*s, m)),
                hud: false,
                inspector_w: cx.inspector_w,
                margin,
                dialog_open: false,
                scene: None,
                keys: cx.keys,
                shown: None,
                research: cx.research.clone(),
                only: None,
            };
            let selected = p.view.selected.clone();
            let mut vfx = FrameCtx {
                now_ms: fx.now_ms,
                time_s: ui.input(|i| i.time),
                clock: &mut *fx.clock,
                reduce_motion: fx.reduce_motion,
                last_event_at: fx.last_event_at,
                density: fx.density,
                opacity: 1.0,
                selected: selected.as_deref(),
                actions: &mut actions,
            };
            p.view.pictures.tidy();
            let vout = view_ui(ui, body, &mut p.view, vcx, &mut vfx);
            p.view.replay_cache = replay;
            actions.extend(vout.actions);
            out.inspector_w = vout.inspector_w;
            out.spot = Some((body, ui.layer_id()));
        }
    }
    out.actions = actions;
    out
}

/// The pop-out's header: the state pill, the title, the provider badge, the pin and "Pop back
/// in".
fn header_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    p: &PopOut,
    cx: PopCx<'_>,
    g: &glance::Glance,
    fx: &mut FrameCtx,
) {
    let painter = ui.painter_at(rect);
    painter.line_segment(
        [
            rect.left_bottom() - vec2(0.0, 0.5),
            rect.right_bottom() - vec2(0.0, 0.5),
        ],
        egui::Stroke::new(1.0, theme::BORDER),
    );
    let inner = rect.shrink2(vec2(theme::GAP, 0.0));
    if inner.width() < 40.0 {
        return;
    }
    let cy = rect.center().y;
    let btn_w = theme::CONTROL_H + 2.0;
    let mut right = inner.max.x;
    let buttons = inner.width() >= 2.0 * btn_w + 60.0;
    if buttons {
        let pop_in = Rect::from_min_size(
            pos2(right - btn_w, cy - theme::CONTROL_H / 2.0),
            vec2(btn_w, theme::CONTROL_H),
        );
        let pin = pop_in.translate(vec2(-btn_w - 2.0, 0.0));
        right = pin.min.x - theme::GAP;
        let clicked = ui
            .scope_builder(UiBuilder::new().max_rect(pin), |ui| {
                theme::icon_button(ui, icon::PUSH_PIN, p.pinned, true, PIN_TIP).clicked()
            })
            .inner;
        if clicked {
            fx.actions
                .push(UiAction::PinPopOut(p.key.clone(), !p.pinned));
        }
        let clicked = ui
            .scope_builder(UiBuilder::new().max_rect(pop_in), |ui| {
                theme::icon_button(ui, icon::ARROW_SQUARE_IN, false, true, POP_IN_TIP).clicked()
            })
            .inner;
        if clicked {
            fx.actions.push(UiAction::PopIn(p.key.clone()));
        }
        // The chat waits on the user: "Jump to chat" left of the pin, room permitting.
        let jump = pin.translate(vec2(-btn_w - 2.0, 0.0));
        if g.shown_kind() == RunKind::NeedsYou && jump.min.x > inner.min.x + 120.0 {
            right = jump.min.x - theme::GAP;
            let clicked = ui
                .scope_builder(UiBuilder::new().max_rect(jump), |ui| {
                    theme::icon_button(
                        ui,
                        icon::ARROW_SQUARE_OUT,
                        false,
                        true,
                        crate::strip::JUMP_TIP,
                    )
                    .clicked()
                })
                .inner;
            if clicked {
                fx.actions.push(UiAction::JumpToChat(p.key.clone()));
            }
        }
    }
    let room = (right - inner.min.x).max(0.0);
    let pill_w = glance::pill_width(&painter, g, true)
        .clamp(glance::MIN_PILL_W, 220.0)
        .min(room);
    let pill = Rect::from_min_size(
        pos2(inner.min.x, cy - theme::PILL_H / 2.0),
        vec2(pill_w, theme::PILL_H),
    );
    if pill_w >= 14.0 {
        let resp = glance::paint_pill(ui, pill, g, fx, true);
        if resp.clicked() {
            fx.actions.push(UiAction::PillClicked);
        }
        glance::jump_menu(&resp, g, fx);
    }
    let x = pill.max.x + theme::GAP + 2.0;
    if let Some(b) = cx.badge {
        let left = crate::badge::paint_right(&painter, x, right, cy, b, 80.0, 1.0);
        if left < right {
            right = left - theme::GAP;
        }
    }
    if right - x >= 40.0 {
        let t = crate::activity::one_line(
            &painter,
            cx.title.to_owned(),
            theme::label(),
            *theme::TEXT,
            right - x,
        );
        painter.galley(pos2(x, cy - t.size().y / 2.0), t, *theme::TEXT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_most_six_and_sizes_are_remembered() {
        let mut pops = PopOuts::default();
        let model = Model::new(10);
        let k = |i: usize| SessionKey::new(format!("chat-{i}"));
        for i in 0..MAX_POPOUTS {
            assert_eq!(pops.open(&k(i), "t", &model, true), Ok(true));
        }
        assert_eq!(
            pops.open(&k(0), "t", &model, true),
            Ok(false),
            "open already"
        );
        assert_eq!(pops.open(&k(9), "t", &model, true), Err(Full));
        // Unique view ids, each window its own viewport, each view on its chat.
        let ids: std::collections::HashSet<_> = pops.list.iter().map(|p| p.view.id).collect();
        assert_eq!(ids.len(), MAX_POPOUTS);
        assert!(ids.iter().all(|id| *id != ViewId::MAIN));
        assert_eq!(pops.list[2].id, viewport_id(&k(2)));
        assert_eq!(pops.list[2].view.session, Some(k(2)));
        assert_eq!(pops.size_for(&k(0)), DEFAULT_SIZE);
        pops.remember(&k(0), vec2(400.0, 300.0));
        assert!(pops.close(&k(0)));
        assert!(!pops.close(&k(0)));
        assert_eq!(pops.size_for(&k(0)), vec2(400.0, 300.0));
        assert_eq!(pops.open(&k(0), "t", &model, true), Ok(true));
        assert_eq!(
            pops.list.last().map(|p| p.builder().inner_size),
            Some(Some(vec2(400.0, 300.0)))
        );
        // The remembered sizes are capped.
        for i in 0..2 * MAX_SIZES {
            pops.remember(&k(100 + i), vec2(300.0, 300.0));
        }
        assert_eq!(pops.sizes.len(), MAX_SIZES);
    }

    #[test]
    fn the_builder_only_changes_when_pinned_or_retitled() {
        let mut pops = PopOuts::default();
        let key = SessionKey::new("c");
        pops.open(&key, "Fix the parser", &Model::new(10), true)
            .expect("room");
        let before = pops.list[0].builder();
        assert_eq!(pops.list[0].builder(), before, "stable");
        pops.set_pinned(&key, true);
        let pinned = pops.list[0].builder();
        assert_ne!(pinned, before);
        assert_eq!(pinned.window_level, Some(WindowLevel::AlwaysOnTop));
        pops.set_pinned(&key, false);
        assert_eq!(pops.list[0].builder(), before);
        // The same title changes nothing; a new one is the window's title (a Title command,
        // the window stays).
        pops.list[0].retitle("Fix the parser");
        assert_eq!(pops.list[0].builder(), before);
        pops.list[0].retitle("Parser accepts trailing commas");
        let renamed = pops.list[0].builder();
        assert_eq!(
            renamed.title.as_deref(),
            Some("Parser accepts trailing commas \u{2014} GlassBox")
        );
        let mut live = before.clone();
        let (commands, recreate) = live.patch(renamed);
        assert!(!recreate, "retitling keeps the window");
        assert!(
            commands
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::Title(_))),
            "{commands:?}"
        );
    }
}
