//! One view onto a chat: the panels (feed, code, terminal, files, scene), the inspector and the
//! timeline, with everything they remember (selection, scroll, tabs, replay).
//!
//! The main window has one view; later, pop-outs and overview tiles get one each, possibly of
//! different chats, so a view never reaches for app state: it draws the [`Model`] it is handed
//! and keeps its own [`ViewState`]. It draws inside a child `Ui` salted with its [`ViewId`] and
//! tagged [`VIEW_TAG`], so egui ids and egui memory keyed under it (see [`scope`]) never clash
//! between two views drawn in the same frame or in two windows.

use egui::{CornerRadius, Rect, pos2, vec2};
use glassbox_core::event::SessionKey;
use glassbox_core::layout::dock::{self, PanelSet, Prefs};
use glassbox_core::layout::{self, LayoutInput, Orientation, PanelId};
use glassbox_core::loopwatch::ProblemIndex;
use glassbox_core::model::Model;
use glassbox_viewport::Viewport;

use crate::actions::UiAction;
use crate::activity::ActivityView;
use crate::chrome::Tabs;
use crate::code_panel::CodeView;
use crate::glance::{self, Glance};
use crate::hud::Tier;
use crate::inspector::{DockMode, Inspector};
use crate::motion::FrameCtx;
use crate::panels::{self, Timeline};
use crate::research_panel::ResearchView;
use crate::settings::{QualitySetting, Settings};
use crate::status::StatusBar;
use crate::{scene_panel, theme};

/// The [`egui::UiStackInfo`] tag on a view's root `Ui` (its value is the [`ViewId`]).
pub const VIEW_TAG: &str = "gb_view";
/// Width of the draggable seam left of the docked inspector.
const SEAM_W: f32 = 6.0;
/// Height of the grip line painted on the hovered inspector seam.
const SEAM_GRIP_H: f32 = 48.0;

/// Which view: unique among the views alive at once (in any window).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ViewId(pub u64);

impl ViewId {
    /// The main window's view.
    pub const MAIN: ViewId = ViewId(0);
}

/// The egui id scope of the view `ui` is drawn in: per-view widget state (open blocks, the
/// terminal's scroll anchor, the scene stage) is keyed under it, the same from any depth of the
/// view's `Ui` tree. Outside a view (panels drawn on their own, in unit tests) it is one fixed
/// scope.
pub fn scope(ui: &egui::Ui) -> egui::Id {
    ui.stack()
        .iter()
        .find(|s| s.tags().contains(VIEW_TAG))
        .map_or_else(|| egui::Id::unique("gb_view_none"), |s| s.scope_id)
}

/// Where a view was drawn in its window, for [`KeyFocus`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewSpot {
    pub id: ViewId,
    pub rect: Rect,
    /// The egui layer it was drawn on (a pop-out embedded in the main window is a window
    /// above the main view).
    pub layer: egui::LayerId,
}

/// Most views tracked in one window.
const MAX_SPOTS: usize = 16;

/// Which view of a window takes its selection keys, now that several can be on screen: the view
/// under the pointer, else the view clicked last, else the window's own (main) view. A pop-out
/// in its own native window reads its own input, so this only matters where views share one
/// window's input (the main window with pop-outs embedded in it, as in tests or on platforms
/// without native windows).
#[derive(Debug, Default)]
pub struct KeyFocus {
    /// Where the views were drawn last frame.
    spots: Vec<ViewSpot>,
    /// The views drawn this frame so far.
    next: Vec<ViewSpot>,
    /// The view clicked last.
    last_clicked: Option<ViewId>,
}

impl KeyFocus {
    /// The view that takes this frame's keys (call before drawing the views): a press on a view
    /// makes it the one clicked last. `default` is the window's own view.
    pub fn target(&mut self, ctx: &egui::Context, default: ViewId) -> ViewId {
        self.spots = std::mem::take(&mut self.next);
        let (hover, press) = ctx.input(|i| {
            (
                i.pointer.hover_pos(),
                i.pointer
                    .any_pressed()
                    .then(|| i.pointer.press_origin())
                    .flatten(),
            )
        });
        let top = |p| ctx.layer_id_at(p);
        if let Some(p) = press
            && let Some(id) = pick_at(&self.spots, p, top(p))
        {
            self.last_clicked = Some(id);
        }
        let under = hover.and_then(|p| pick_at(&self.spots, p, top(p)));
        under
            .or(self
                .last_clicked
                .filter(|id| self.spots.iter().any(|s| s.id == *id)))
            .unwrap_or(default)
    }

    /// Notes where a view is drawn this frame.
    pub fn note(&mut self, spot: ViewSpot) {
        if self.next.len() < MAX_SPOTS {
            self.next.push(spot);
        }
    }
}

/// The view at `p`: the one on the top layer there (`top`), else the last drawn that contains it.
pub fn pick_at(spots: &[ViewSpot], p: egui::Pos2, top: Option<egui::LayerId>) -> Option<ViewId> {
    let mut under = spots.iter().filter(|s| s.rect.contains(p));
    let all: Vec<&ViewSpot> = under.by_ref().collect();
    all.iter()
        .find(|s| Some(s.layer) == top)
        .or(all.last())
        .map(|s| s.id)
}

/// What one view remembers between frames.
pub struct ViewState {
    /// Which view this is.
    pub id: ViewId,
    /// The session shown (`None`: every session).
    pub session: Option<SessionKey>,
    /// The selected tool call id.
    pub selected: Option<String>,
    /// The selection the inspector last showed in place of the feed (a new one brings the feed's
    /// slot forward).
    pub drilled: Option<String>,
    /// A panel to bring forward in its slot on the next layout.
    pub focus_panel: Option<PanelId>,
    /// The file picked in the files panel.
    pub files_selected: Option<String>,
    pub code: CodeView,
    pub activity: ActivityView,
    /// The Research panel (its trail, folds and scroll).
    pub research: ResearchView,
    /// The inspector of the selected call.
    pub inspector: Inspector,
    pub tabs: Tabs,
    pub timeline: Timeline,
    /// The model at the replay's cursor (sequence number, model), while replaying.
    pub replay_cache: Option<(u64, Model)>,
    /// The layout's orientation last frame (it changes with some hysteresis).
    pub prev_orientation: Option<Orientation>,
    /// The tier shown last frame, and the crossfade's direction (flipped on every tier change).
    pub tier: Option<Tier>,
    pub tier_flip: bool,
    /// What Claude is doing now in this view's chat (live, not the replay), as of the last frame.
    pub glance: Glance,
    /// Problems and loops of the live model (recomputed only when it changes).
    pub problems: ProblemIndex,
    pub status: StatusBar,
    /// The user's panel placements and sizes (the main view's; a pop-out keeps the defaults).
    pub dock: Prefs,
    /// Moving and sizing panels, empty panels joining a neighbour, and slots sliding.
    pub docking: crate::dock_ui::Docking,
    /// The pictures from Blender: which one shows, and its texture.
    pub pictures: crate::pictures_ui::PictureView,
}

impl ViewState {
    /// A fresh view; the code panel follows the newest file when `follow` is set.
    pub fn new(id: ViewId, follow: bool) -> ViewState {
        ViewState {
            id,
            session: None,
            selected: None,
            drilled: None,
            focus_panel: None,
            files_selected: None,
            code: CodeView::new(follow),
            activity: ActivityView::default(),
            research: ResearchView::default(),
            inspector: Inspector::default(),
            tabs: Tabs::default(),
            timeline: Timeline::default(),
            replay_cache: None,
            prev_orientation: None,
            tier: None,
            tier_flip: false,
            glance: glance::build(&Model::new(1), None, 0),
            problems: ProblemIndex::new(),
            status: StatusBar::default(),
            dock: Prefs::default(),
            docking: crate::dock_ui::Docking::new(id == ViewId::MAIN),
            pictures: crate::pictures_ui::PictureView::default(),
        }
    }

    /// Forgets what the view showed of a model that was cleared.
    pub fn reset(&mut self) {
        self.replay_cache = None;
        self.timeline.go_live();
        self.code.reset();
        self.activity.reset();
        self.research.reset();
        self.tabs.reset();
        self.files_selected = None;
        self.selected = None;
        self.inspector.reset();
        self.focus_panel = None;
        self.session = None;
        self.docking.reset();
        self.pictures = crate::pictures_ui::PictureView::default();
    }

    /// Shows `session`'s chat (`None`: every chat), drawn from `model`: forgets what the view
    /// showed of the previous one (selection, replay, scroll, tabs) and takes what `model`
    /// already holds as seen, so its files do not type out again.
    pub fn show_chat(&mut self, session: Option<SessionKey>, model: &Model) {
        self.pictures.leave();
        let pictures = std::mem::take(&mut self.pictures);
        self.reset();
        self.pictures = pictures;
        self.problems = ProblemIndex::new();
        self.session = session;
        self.code.mark_seen(model.last_seq());
    }

    /// The model of the chat shown took another's place (its history arrived, see
    /// [`crate::chats::Chats::take_replaced`]; numbered after the old one): the view goes on
    /// with what the user picked (the selection, drill-in, file and tabs, while the new model
    /// still has them) and only forgets what hangs on the old model's numbers (the replay, what
    /// counts as new).
    pub fn refill(&mut self, model: &Model) {
        self.replay_cache = None;
        self.timeline.go_live();
        if self
            .selected
            .as_ref()
            .is_some_and(|id| model.tool(id).is_none())
        {
            self.selected = None;
        }
        if self
            .drilled
            .as_ref()
            .is_some_and(|id| model.tool(id).is_none())
        {
            self.drilled = None;
        }
        if self.files_selected.as_ref().is_some_and(|p| {
            !model
                .files()
                .contains_key(&glassbox_core::model::file_key(p))
        }) {
            self.files_selected = None;
        }
        self.activity.model_replaced();
        self.research.model_replaced();
        self.inspector.reset();
        self.problems = ProblemIndex::new();
        self.code.mark_seen(model.last_seq());
    }

    /// Scrolls the feed to a tool call and selects it.
    pub fn jump_to_tool(&mut self, id: String) {
        // The row flashes once the feed draws it, so bring the feed on screen.
        self.activity.jump_to(&id);
        self.selected = Some(id);
        self.focus_panel = Some(PanelId::Activity);
    }

    /// Shows tool call `id`'s step in the Research panel (from a feed chip).
    pub fn show_research(&mut self, id: String) {
        self.research.show_step(id);
        self.focus_panel = Some(PanelId::Research);
    }

    /// Keeps the replay model in step with the timeline's cursor over `live`. Moving forward
    /// (playback, dragging right) applies only the events in between; the model is rebuilt from
    /// the start of the log only when the cursor moves back, or when the cached model cannot be
    /// advanced (another chat's model, a clear, evicted events).
    pub fn sync_replay(&mut self, live: &Model) {
        let Some(seq) = self.timeline.replay_seq else {
            self.replay_cache = None;
            return;
        };
        if let Some((at, model)) = self.replay_cache.as_mut() {
            if *at == seq {
                return;
            }
            if *at < seq && live.replay_advance(model, seq) {
                *at = seq;
                return;
            }
        }
        self.replay_cache = Some((seq, live.replay_until(seq)));
    }

    /// Leaves the replay.
    pub fn go_live(&mut self) {
        self.timeline.go_live();
        self.replay_cache = None;
    }
}

/// The 3D scene, which only the main window's view shows. It stays global: every chat's scene
/// operations build one scene, shown whichever chat the view shows.
pub struct SceneCx<'a> {
    pub viewport: &'a mut Option<Viewport>,
    pub quality: QualitySetting,
    pub see_through: bool,
    /// The model the scene comes from (the app's global model), when not replaying.
    pub model: &'a Model,
}

/// What a view draws from, besides its own state.
pub struct ViewCx<'a> {
    /// The chat's live model.
    pub live: &'a Model,
    /// The replay: its cursor and the model at it (taken out of the view's state while drawing).
    pub replay: Option<(u64, &'a Model)>,
    /// The window is the HUD.
    pub hud: bool,
    /// The docked inspector's width (the settings').
    pub inspector_w: f32,
    /// Space between panels.
    pub margin: f32,
    /// A dialog of the app (clear, settings) is open: it owns the keys.
    pub dialog_open: bool,
    /// The scene, where this view shows it.
    pub scene: Option<SceneCx<'a>>,
    /// The view takes the selection keys (j/k, Enter, o, c, Esc) this frame: it is the one its
    /// window's keys go to ([`KeyFocus::target`]).
    pub keys: bool,
    /// The chats shown ([`crate::chats::Chats::shown_keys`]), for a view of every chat: its
    /// Research panel follows only these (a chat turned off keeps its events in the global
    /// model). `None`: every chat in the model.
    pub shown: Option<&'a std::collections::HashSet<SessionKey>>,
    /// Plain-English errors and site icons for the Research panel.
    pub research: crate::research_panel::ResearchPrefs,
    /// Draw only this panel, filling the rect: the main view's panel popped out into a window of
    /// its own ([`crate::panel_popout`]), drawn from the same view state (no timeline, no
    /// layout; the inspector of the selection only with the feed).
    pub only: Option<PanelId>,
}

/// Width of a popped-out panel's "Dock back in" button in its title row.
const DOCK_BACK_W: f32 = theme::CONTROL_H + 2.0;

/// What a view asks of the app after drawing.
#[derive(Debug)]
pub struct ViewOut {
    /// Requests of its panels, applied to this view (or the app, for global ones).
    pub actions: Vec<UiAction>,
    /// The inspector seam was dragged to this width.
    pub inspector_w: Option<f32>,
    /// The panels' area, less the docked inspector (toasts keep to it).
    pub panels: Rect,
    /// Where its panels scroll sideways (code, diffs): a sideways swipe there scrolls them
    /// rather than switching chats.
    pub h_scroll: Vec<Rect>,
    /// A panel asked to come into view that is popped out into a window of its own: the app
    /// brings that window to the front (the view selected what it should show).
    pub raise_window: Option<PanelId>,
    /// Test hook: the view's egui id scope ([`scope`] inside it), its egui memory keyed under it.
    #[cfg(test)]
    pub scope: egui::Id,
}

/// Draws one view into `rect`: its panels laid out for the rect's shape, the inspector of its
/// selection and the timeline. `fx` gives the frame's clock and timing; the view's own selection
/// replaces `fx.selected`, and the actions its panels ask for come back in [`ViewOut`].
pub fn view_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    view: &mut ViewState,
    mut cx: ViewCx<'_>,
    fx: &mut FrameCtx,
) -> ViewOut {
    let only = cx.only;
    // A popped-out panel's window has ids of its own (in tests it shares the main window).
    let builder = match only {
        None => egui::UiBuilder::new().id_salt((VIEW_TAG, view.id.0)),
        Some(p) => egui::UiBuilder::new().id_salt((VIEW_TAG, view.id.0, dock::index(p))),
    };
    let mut ui = ui.new_child(
        builder
            .max_rect(rect)
            .ui_stack_info(egui::UiStackInfo::default().with_tag_value(VIEW_TAG, view.id)),
    );
    let ui = &mut ui;
    #[cfg(test)]
    let view_scope = scope(ui);
    let ctx = ui.ctx().clone();
    let ViewState {
        session,
        selected,
        drilled,
        focus_panel,
        files_selected,
        code,
        activity,
        research,
        inspector,
        tabs,
        timeline,
        prev_orientation,
        dock: prefs,
        docking,
        pictures,
        ..
    } = view;
    let mut actions = Vec::new();
    let mut out_w = None;
    let mut h_scroll = Vec::new();
    let now_ms = fx.now_ms;
    let opacity = fx.opacity;
    let mut fx = FrameCtx {
        now_ms: fx.now_ms,
        time_s: fx.time_s,
        clock: &mut *fx.clock,
        reduce_motion: fx.reduce_motion,
        last_event_at: fx.last_event_at,
        density: fx.density,
        opacity: fx.opacity,
        selected: selected.as_deref(),
        actions: &mut actions,
    };
    let live = cx.live;
    let replay_seq = cx.replay.map(|(s, _)| s);
    let shown: &Model = cx.replay.map_or(live, |(_, m)| m);
    let margin = cx.margin;
    let mut central = rect;

    // The selected call's inspector: a column on the right of wide windows, a pane along the
    // bottom of tall ones, else in place of the feed. It goes with the feed: in the feed's own
    // window when it is popped out.
    let feed_here = match only {
        Some(p) => p == PanelId::Activity,
        None => !prefs.is_popped(PanelId::Activity),
    };
    let dock = match fx.selected {
        Some(_) if feed_here => crate::inspector::dock_mode(central.width(), central.height()),
        _ => DockMode::None,
    };
    let mut docked = None;
    match dock {
        DockMode::Right => {
            let w = Settings::clamp_inspector_w(cx.inspector_w);
            let r = Rect::from_min_max(pos2(central.max.x - w, central.min.y), central.max);
            central.max.x = r.min.x - margin;
            let seam = Rect::from_center_size(
                pos2(r.min.x - margin / 2.0, r.center().y),
                vec2(SEAM_W, r.height()),
            );
            let resp = ui
                .interact(
                    seam,
                    ui.make_persistent_id("glassbox_inspector_seam"),
                    egui::Sense::drag(),
                )
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            if resp.dragged() && resp.drag_delta().x != 0.0 {
                out_w = Some(Settings::clamp_inspector_w(w - resp.drag_delta().x));
            }
            // Hovered or dragged, the seam shows where it is: a short grip.
            if resp.hovered() || resp.dragged() {
                let grip = Rect::from_center_size(
                    seam.center(),
                    vec2(2.0, (seam.height() - 16.0).clamp(0.0, SEAM_GRIP_H)),
                );
                ui.painter()
                    .rect_filled(grip, CornerRadius::ZERO, theme::BORDER_STRONG);
            }
            docked = Some((r, true));
        }
        DockMode::Bottom => {
            let h = (central.height() * crate::inspector::BOTTOM_SHARE).round();
            let r = Rect::from_min_max(pos2(central.min.x, central.max.y - h), central.max);
            central.max.y = r.min.y - margin;
            docked = Some((r, false));
        }
        DockMode::DrillIn => {
            // A new selection brings the feed's slot (where it shows) forward.
            if *drilled != *selected {
                drilled.clone_from(selected);
                *focus_panel = Some(PanelId::Activity);
            }
        }
        DockMode::None => {}
    }
    if dock != DockMode::DrillIn {
        *drilled = None;
    }
    // The scene: the global one live, the replayed chat's while replaying.
    let scene_model: Option<&Model> = cx
        .scene
        .as_ref()
        .map(|s| if replay_seq.is_some() { shown } else { s.model });
    // Research's clock: the replay's moment in a replay.
    let research_ms = match replay_seq {
        Some(_) => shown.ts_span().map_or(now_ms, |(_, last)| last),
        None => now_ms,
    };
    if only.is_none_or(|p| p == PanelId::Research) {
        research.refresh(
            shown,
            session.as_ref(),
            cx.shown,
            replay_seq,
            fx.clock.now(),
        );
    }
    // The pictures from Blender share the scene's panel.
    let made = crate::pictures_ui::of_view(shown, session.as_ref(), cx.shown);
    let input = LayoutInput {
        width: central.width(),
        height: central.height(),
        scene_active: scene_model.is_some_and(|m| !m.scene().is_empty() || !made.is_empty()),
        scene_available: cx.scene.is_some(),
        code_active: !shown.files().is_empty(),
        terminal_active: !shown.terminal().is_empty(),
        research_active: !research.trail().is_empty(),
        hud_mode: cx.hud,
    };
    // Panels with nothing to show join a neighbour (latched, see `dock_ui`). The activity and
    // the code panel always keep their place (an empty code panel says what it waits for).
    let mut has = PanelSet::of(&[PanelId::Activity, PanelId::Code]);
    for (on, panels) in [
        (input.code_active, &[PanelId::Files][..]),
        (input.terminal_active, &[PanelId::Terminal]),
        (input.scene_active, &[PanelId::Viewport]),
        (input.research_active, &[PanelId::Research]),
    ] {
        if on {
            panels.iter().for_each(|p| has.insert(*p));
        }
    }
    let lay = match only {
        // A panel in its own window: it fills it.
        Some(p) => layout::Layout {
            orientation: prev_orientation.unwrap_or(Orientation::Horizontal),
            slots: vec![layout::Slot {
                rect: layout::Rect::new(0.0, 0.0, central.width(), central.height()),
                panels: vec![p],
            }],
            timeline: None,
            bars: Vec::new(),
        },
        None => {
            let empty = docking.empty(has, &mut fx);
            let lay = dock::compute(&input, *prev_orientation, prefs, empty);
            *prev_orientation = Some(lay.orientation);
            docking.area = Some(central);
            docking.motion.observe(
                &lay,
                central.width(),
                central.height(),
                fx.clock.now(),
                fx.reduce_motion,
            );
            let shots = crate::pictures_ui::signature(&made);
            tabs.observe_with_scene(shown, scene_model, shots, now_ms);
            tabs.note_research(research.signature(), !research.trail().is_empty());
            lay
        }
    };
    // A panel can pop out while another stays in the main window. One left with none (Zen mode
    // took the Scene, the last one it had) docks one back, laid out next frame.
    if only.is_none() {
        let panels = lay.slots.iter().map(|s| s.panels.len()).sum::<usize>() + lay.bars.len();
        docking.can_pop = panels > 1;
        if panels == 0 && docking.enabled && docking.keep_one(prefs, input.scene_available) {
            fx.clock
                .want_in(std::time::Duration::ZERO, crate::motion::Class::Arrival);
        }
    }
    let to_rect = |r: layout::Rect| {
        Rect::from_min_size(central.min + vec2(r.x, r.y), vec2(r.w, r.h)).intersect(central)
    };
    for slot in &lay.slots {
        if let Some(p) = *focus_panel
            && slot.panels.contains(&p)
        {
            tabs.pick(slot, p);
            *focus_panel = None;
        }
        let first = slot.panels.first().copied().unwrap_or(PanelId::Activity);
        let (r, sliding) = match only {
            Some(_) => (slot.rect, false),
            None => docking.motion.rect(first, slot.rect, fx.clock.now()),
        };
        if sliding {
            fx.clock
                .want_in(std::time::Duration::ZERO, crate::motion::Class::Arrival);
        }
        let rect = to_rect(r);
        if !rect.is_positive() || rect.width() < 8.0 || rect.height() < 8.0 {
            continue;
        }
        let active = tabs.active(slot, now_ms);
        docking.header(ui, rect, active, prefs);
        let chrome = crate::chrome::slot_frame(ui, rect, slot, active, tabs, opacity, fx.clock);
        if let Some(p) = chrome.clicked {
            tabs.pick(slot, p);
        }
        tabs.mark_seen(active);
        let content = chrome.content;
        let mut bar = chrome.bar;
        if only.is_some() && bar.width() > DOCK_BACK_W + 40.0 {
            // In its own window: "Dock back in" at the right of its title row.
            let r = Rect::from_center_size(
                pos2(bar.max.x - DOCK_BACK_W / 2.0, bar.center().y),
                vec2(DOCK_BACK_W, theme::CONTROL_H),
            );
            bar.max.x = r.min.x - theme::GAP;
            let tip = crate::dock_ui::DOCK_BACK;
            let clicked = ui
                .scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
                    theme::icon_button(ui, theme::icon::ARROW_SQUARE_IN, false, true, tip).clicked()
                })
                .inner;
            if clicked {
                docking.request(crate::dock_ui::PanelChange::DockBack(active));
            }
        }
        if content.height() < 4.0 {
            continue;
        }
        if matches!(active, PanelId::Code | PanelId::Files) {
            h_scroll.push(content);
        }
        match active {
            PanelId::Code => {
                code.ui(ui, content, bar, shown, replay_seq.is_some(), &mut fx);
            }
            PanelId::Activity => {
                if dock == DockMode::DrillIn
                    && let Some(id) = fx.selected
                {
                    inspector.ui(
                        ui,
                        content,
                        shown,
                        id,
                        true,
                        replay_seq.map(|_| live),
                        &mut fx,
                    );
                } else {
                    activity.friendly_errors = cx.research.friendly_errors;
                    // Its keys work wherever the pointer is when this view takes the window's
                    // keys and nothing (a dialog, a menu) owns them.
                    activity.keys_ok = cx.keys
                        && !cx.dialog_open
                        && !egui::Popup::is_any_open(&ctx)
                        && ctx.memory(|m| m.top_modal_layer().is_none());
                    activity.ui(
                        ui,
                        content,
                        bar,
                        shown,
                        session.as_ref(),
                        replay_seq,
                        &mut fx,
                    );
                }
            }
            PanelId::Terminal => {
                panels::terminal_ui(
                    ui,
                    content,
                    bar,
                    shown,
                    session.as_ref(),
                    replay_seq.is_some(),
                    &mut fx,
                );
            }
            PanelId::Files => {
                panels::files_ui(ui, content, bar, shown, files_selected.as_deref(), &mut fx);
            }
            PanelId::Viewport if cx.scene.is_none() && only.is_some() => {
                // Its own window while the scene is off (Zen mode).
                ui.painter().text(
                    content.center(),
                    egui::Align2::CENTER_CENTER,
                    "The scene is off in Zen mode",
                    theme::small(),
                    *theme::FAINT,
                );
            }
            PanelId::Viewport => {
                if let Some(s) = cx.scene.as_mut() {
                    let scene = if replay_seq.is_some() { shown } else { s.model };
                    let built = scene.scene();
                    let changed = (!built.is_empty()).then(|| built.changed_ms());
                    let mut picture = pictures.shows(&made, changed);
                    let bar = match changed {
                        Some(ms) if !made.is_empty() => {
                            pictures.switch(ui, bar, &mut picture, &made, ms)
                        }
                        _ => bar,
                    };
                    if picture {
                        pictures.panel_ui(ui, content, bar, &made);
                        continue;
                    }
                    scene_panel::ui(
                        s.viewport,
                        s.quality,
                        s.see_through,
                        ui,
                        content,
                        bar,
                        scene,
                        replay_seq.is_none(),
                        &mut fx,
                    );
                }
            }
            PanelId::Research => research.ui(
                ui,
                content,
                bar,
                research_ms,
                replay_seq.is_none(),
                &cx.research,
                &mut fx,
            ),
            PanelId::Timeline => {}
        }
    }
    // Panels collapsed to a header bar, with their live line.
    for b in &lay.bars {
        let rect = to_rect(b.rect);
        if rect.width() < 24.0 || rect.height() < 8.0 {
            continue;
        }
        let sig = match b.panel {
            PanelId::Research => research.signature(),
            PanelId::Viewport => scene_model
                .map_or(0, |m| m.scene().revision())
                .wrapping_add(crate::pictures_ui::signature(&made))
                .wrapping_add(made.len() as u64),
            p => crate::chrome::signature(shown, p),
        };
        let make = || bar_line(b.panel, shown, scene_model, made.len(), research);
        docking.bar_ui(ui, rect, b.panel, (sig, make), prefs, opacity);
    }
    if let Some(r) = lay.timeline {
        let rect = to_rect(r);
        if rect.is_positive() {
            timeline.ui(ui, rect, live, &mut fx);
        }
    }
    // A drag is the main window's, read against its input (a panel's own window has its own,
    // where no button is down: it would end the drag the main window just started).
    if only.is_none() && docking.dragging() {
        let slots: Vec<Rect> = lay.slots.iter().map(|s| to_rect(s.rect)).collect();
        docking.drag_ui(&ctx, central, &lay, &slots);
    }
    if let Some((r, left)) = docked
        && let Some(id) = fx.selected
    {
        crate::inspector::dock_card(ui.painter(), r, left, opacity);
        inspector.ui(ui, r, shown, id, false, replay_seq.map(|_| live), &mut fx);
    }
    // An open dialog, Settings or popup owns the keys (Enter, Esc, arrows).
    let blocked = cx.dialog_open
        || egui::Popup::is_any_open(&ctx)
        || ctx.memory(|m| m.top_modal_layer().is_some());
    // Only the view the window's keys go to takes them (the others still forget their hover),
    // where the feed is.
    let blocked = blocked || !cx.keys || !feed_here;
    activity.selection_keys(&ctx, shown, fx.selected, blocked, fx.actions);
    // A panel to focus that is popped out: its window comes to the front. One that is not on
    // screen at this size: forget it.
    let raise_window = focus_panel
        .take()
        .filter(|p| only.is_none() && prefs.is_popped(*p));
    ViewOut {
        raise_window,
        actions,
        inspector_w: out_w,
        panels: central,
        h_scroll,
        #[cfg(test)]
        scope: view_scope,
    }
}

/// A collapsed panel's live line: what the feed did last, the file in the code panel, the
/// latest command, how many files or scene objects, the latest research step.
fn bar_line(
    p: PanelId,
    shown: &Model,
    scene: Option<&Model>,
    pictures: usize,
    research: &ResearchView,
) -> String {
    match p {
        PanelId::Activity => shown.tool_calls().back().map_or_else(
            || {
                shown
                    .transcript()
                    .back()
                    .map(|_| "Talking".to_owned())
                    .unwrap_or_default()
            },
            |t| glance::verb_target(t, 0).0,
        ),
        PanelId::Code => shown
            .focus_file()
            .map(|f| {
                f.path
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(&f.path)
                    .to_owned()
            })
            .unwrap_or_default(),
        PanelId::Files => match shown.files().len() {
            0 => String::new(),
            1 => "1 file".to_owned(),
            n => format!("{n} files"),
        },
        PanelId::Terminal => shown
            .terminal()
            .back()
            .map(|t| {
                t.description
                    .as_deref()
                    .unwrap_or(&t.command)
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            })
            .unwrap_or_default(),
        PanelId::Viewport => match scene.map_or(0, |m| m.scene().len()) {
            0 => match pictures {
                0 => String::new(),
                1 => "1 picture".to_owned(),
                n => format!("{n} pictures"),
            },
            1 => "1 object".to_owned(),
            n => format!("{n} objects"),
        },
        PanelId::Research => research
            .trail()
            .latest()
            .map(glassbox_core::research::Step::line)
            .unwrap_or_default(),
        PanelId::Timeline => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use egui::vec2;
    use egui_kittest::kittest::{NodeT, Queryable};
    use egui_kittest::{Harness, Node};
    use glassbox_cli::demo::{DemoOptions, Scenario, build_timeline};
    use glassbox_core::model::{DEFAULT_CAPACITY, Model};
    use glassbox_core::normalize::Normalizer;

    use super::*;
    use crate::ingest::{UiMsg, process_envelope};
    use crate::motion::AnimClock;
    use crate::settings::Density;

    /// Width and height of each of the two views, side by side.
    const VIEW_W: f32 = 760.0;
    const VIEW_H: f32 = 700.0;

    /// The scripted coding demo as one session's model.
    fn demo_model(session: &str) -> Model {
        let mut opts = DemoOptions::new(Scenario::All);
        opts.session_id = session.into();
        let mut normalizer = Normalizer::new();
        let mut model = Model::new(DEFAULT_CAPACITY);
        for step in build_timeline(&opts) {
            for msg in process_envelope(&mut normalizer, &step.envelope) {
                if let UiMsg::Event(e) = msg {
                    model.push(*e);
                }
            }
        }
        model
    }

    #[test]
    fn replay_steps_forward_and_back_match_a_full_rebuild() {
        let live = demo_model("replay");
        let seqs: Vec<u64> = live.events().iter().map(|e| e.seq).collect();
        assert!(seqs.len() > 4, "the demo has a log to play");
        let mut v = ViewState::new(ViewId::MAIN, true);
        v.show_chat(Some(SessionKey::new("replay")), &live);
        // Play forward one event at a time, jump back, then forward again past the end.
        let mut path: Vec<u64> = seqs.clone();
        path.push(seqs[1]);
        path.extend([seqs[seqs.len() / 2], live.last_seq() + 5]);
        for seq in path {
            v.timeline.replay_seq = Some(seq);
            v.sync_replay(&live);
            let (at, got) = v.replay_cache.as_ref().expect("a replay");
            assert_eq!(*at, seq);
            let want = live.replay_until(seq);
            assert_eq!(got.events(), want.events(), "events at {seq}");
            assert_eq!(got.tool_calls(), want.tool_calls(), "tool calls at {seq}");
            assert_eq!(got.files(), want.files(), "files at {seq}");
            assert_eq!(got.sessions(), want.sessions(), "sessions at {seq}");
        }
        v.go_live();
        v.sync_replay(&live);
        assert!(v.replay_cache.is_none());
    }

    #[test]
    fn a_refilled_chat_keeps_what_the_user_picked() {
        let old = demo_model("refill");
        let call = old
            .tool_calls()
            .front()
            .map(|t| t.id.clone())
            .expect("a call");
        let file = old.files().keys().next().cloned().expect("a file");
        let mut v = ViewState::new(ViewId::MAIN, true);
        v.show_chat(Some(SessionKey::new("refill")), &old);
        v.selected = Some(call.clone());
        v.drilled = Some(call.clone());
        v.files_selected = Some(file.clone());
        v.timeline.replay_seq = Some(old.first_seq());
        v.sync_replay(&old);
        assert!(v.replay_cache.is_some());
        // The history arrives: the same chat, numbered on.
        let mut new = Model::new(DEFAULT_CAPACITY);
        new.continue_after(old.last_seq());
        for e in old.events() {
            new.push(e.clone());
        }
        v.refill(&new);
        assert_eq!(v.session.as_ref().map(|k| k.as_str()), Some("refill"));
        assert_eq!(
            v.selected.as_deref(),
            Some(call.as_str()),
            "the selection stays"
        );
        assert_eq!(v.drilled.as_deref(), Some(call.as_str()));
        assert_eq!(v.files_selected.as_deref(), Some(file.as_str()));
        assert!(
            v.replay_cache.is_none() && v.timeline.replay_seq.is_none(),
            "live again"
        );
        // What the new history lacks goes.
        v.refill(&Model::new(10));
        assert!(v.selected.is_none() && v.drilled.is_none() && v.files_selected.is_none());
    }

    /// Two views of two chats, drawn side by side in one frame.
    struct Two {
        models: [Model; 2],
        views: [ViewState; 2],
        clock: AnimClock,
        now_ms: u64,
        /// What each view asked for, frame after frame.
        asked: [Vec<UiAction>; 2],
        /// Each view's id scope, as of the last frame.
        scopes: [egui::Id; 2],
        /// Which view takes the keys.
        focus: KeyFocus,
    }

    fn rects() -> [Rect; 2] {
        [
            Rect::from_min_size(pos2(0.0, 0.0), vec2(VIEW_W, VIEW_H)),
            Rect::from_min_size(pos2(VIEW_W, 0.0), vec2(VIEW_W, VIEW_H)),
        ]
    }

    fn draw(ui: &mut egui::Ui, st: &mut Two) {
        let time_s = ui.input(|i| i.time);
        let keys_to = st.focus.target(ui.ctx(), st.views[0].id);
        for (i, rect) in rects().into_iter().enumerate() {
            let mut actions = Vec::new();
            let mut fx = FrameCtx {
                now_ms: st.now_ms,
                time_s,
                clock: &mut st.clock,
                reduce_motion: true,
                last_event_at: None,
                density: Density::default(),
                opacity: 1.0,
                selected: None,
                actions: &mut actions,
            };
            let cx = ViewCx {
                live: &st.models[i],
                replay: None,
                hud: false,
                inspector_w: Settings::default().inspector_w,
                margin: theme::GAP,
                dialog_open: false,
                scene: None,
                keys: keys_to == st.views[i].id,
                shown: None,
                research: crate::research_panel::ResearchPrefs::default(),
                only: None,
            };
            st.focus.note(ViewSpot {
                id: st.views[i].id,
                rect,
                layer: ui.layer_id(),
            });
            let out = view_ui(ui, rect, &mut st.views[i], cx, &mut fx);
            st.asked[i].extend(out.actions);
            st.scopes[i] = out.scope;
        }
    }

    /// Two views with these ids, of the chats "chat-a" and "chat-b". Where snapshots are asked
    /// for (and a GPU is there) it renders, holding the GPU lock the harness's life long.
    fn harness(
        ids: [ViewId; 2],
    ) -> (
        Option<crate::snapshot_tests::GpuGuard>,
        Harness<'static, Two>,
    ) {
        let gpu = (snapshot_dir().is_some() && crate::snapshot_tests::gpu_available())
            .then(crate::snapshot_tests::gpu_lock);
        let models = [demo_model("chat-a"), demo_model("chat-b")];
        let now_ms = models[0].ts_span().map_or(0, |(_, last)| last) + 1_000;
        let st = Two {
            models,
            views: ids.map(|id| ViewState::new(id, true)),
            clock: AnimClock::new(Instant::now(), now_ms),
            now_ms,
            asked: [Vec::new(), Vec::new()],
            scopes: [egui::Id::NULL; 2],
            focus: KeyFocus::default(),
        };
        let builder = Harness::builder()
            .with_size(vec2(2.0 * VIEW_W, VIEW_H))
            .with_step_dt(1.0 / 30.0)
            // egui's clash warning starts with an emoji the bundled fonts lack.
            .allow_missing_glyphs()
            .with_context_setup(|ctx| {
                theme::apply(ctx);
                ctx.options_mut(|o| o.warn_on_id_clash = true);
            });
        // Rendered (to look at) only where snapshots are asked for, which needs a GPU.
        let builder = if gpu.is_some() {
            builder.wgpu()
        } else {
            builder
        };
        let mut h = builder.build_ui_state(draw, st);
        for _ in 0..8 {
            h.step();
        }
        (gpu, h)
    }

    fn snapshot_dir() -> Option<std::path::PathBuf> {
        std::env::var_os("GLASSBOX_UI_SNAPSHOT_DIR").map(std::path::PathBuf::from)
    }

    fn save(gpu: Option<&crate::snapshot_tests::GpuGuard>, h: &mut Harness<'_, Two>, name: &str) {
        if let Some(dir) = snapshot_dir().filter(|_| gpu.is_some()) {
            let img = h.render().expect("render");
            std::fs::create_dir_all(&dir).expect("snapshot dir");
            img.save(dir.join(format!("{name}.png"))).expect("save png");
        }
    }

    /// The id clash warnings egui painted last frame (it paints them on its debug layer).
    fn clashes(h: &Harness<'_, Two>) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) => {
                    let text = t.galley.text();
                    if text.contains(" use of ") && text.contains(" ID ") {
                        out.push(text.to_owned());
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for c in &h.output().shapes {
            walk(&c.shape, &mut out);
        }
        out
    }

    /// Steps a frame with the pointer at `pos`, sending a wheel scroll of `dy` points (negative:
    /// down).
    fn wheel(h: &mut Harness<'_, Two>, pos: egui::Pos2, dy: f32) {
        h.hover_at(pos);
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }

    /// The slot of panel `p` in view `i`, as a view without the scene lays itself out.
    fn slot_rect(i: usize, p: PanelId) -> Rect {
        let input = LayoutInput {
            width: VIEW_W,
            height: VIEW_H,
            scene_active: false,
            scene_available: false,
            code_active: true,
            terminal_active: true,
            research_active: false,
            hud_mode: false,
        };
        let r = layout::compute(&input, None)
            .rect(p)
            .expect("panel on screen");
        Rect::from_min_size(rects()[i].min + vec2(r.x, r.y), vec2(r.w, r.h))
    }

    /// Where to point at the feed of view `i` (or the inspector drilled in in its place).
    fn feed_point(i: usize) -> egui::Pos2 {
        slot_rect(i, PanelId::Activity).center()
    }

    /// The header of the terminal block of command `npm test` in view `i`.
    fn npm_test_header<'h>(h: &'h Harness<'_, Two>, i: usize) -> Node<'h> {
        let term = slot_rect(i, PanelId::Terminal);
        h.query_all_by_label_contains("npm test")
            .find(|n| {
                let r = n.rect();
                n.accesskit_node().toggled().is_some()
                    && r.min.x >= term.min.x
                    && r.max.x <= term.max.x
            })
            .expect("the block's header")
    }

    /// The terminal block of `npm test` is open in view `i`.
    fn npm_test_open(h: &Harness<'_, Two>, i: usize) -> bool {
        npm_test_header(h, i).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    }

    #[test]
    fn two_views_of_two_chats_keep_their_own_state() {
        let (gpu, mut h) = harness([ViewId(1), ViewId(2)]);
        save(gpu.as_ref(), &mut h, "two_views");
        assert_eq!(clashes(&h), Vec::<String>::new(), "no id clashes");

        // Scrolling one feed leaves the other where it was.
        let before = h
            .state()
            .views
            .each_ref()
            .map(|v| v.activity.test_scroll_y());
        let left = feed_point(0);
        for _ in 0..4 {
            wheel(&mut h, left, -300.0);
        }
        for _ in 0..10 {
            h.step();
        }
        let after = h
            .state()
            .views
            .each_ref()
            .map(|v| v.activity.test_scroll_y());
        assert!(after[0] > before[0] + 100.0, "{before:?} -> {after:?}");
        assert!(
            (after[1] - before[1]).abs() < 0.5,
            "{before:?} -> {after:?}"
        );

        // A key over one view's feed selects in that view only, in its own chat.
        h.state_mut().asked = [Vec::new(), Vec::new()];
        h.key_press(egui::Key::J);
        h.step();
        let asked = std::mem::take(&mut h.state_mut().asked);
        let Some(UiAction::SelectTool(id)) = asked[0].first().cloned() else {
            panic!("the left feed selects: {asked:?}");
        };
        assert!(asked[1].is_empty(), "{asked:?}");
        let calls = &h.state().models[0].tool_calls();
        let call = calls.iter().find(|c| c.id == id).expect("a call of chat-a");
        assert!(
            call.session.as_str().contains("chat-a"),
            "{:?}",
            call.session
        );
        h.state_mut().views[0].selected = Some(id);
        for _ in 0..4 {
            h.step();
        }
        assert!(h.state().views[1].selected.is_none());
        assert!(h.state().views[1].drilled.is_none());
        assert_eq!(
            clashes(&h),
            Vec::<String>::new(),
            "none with an inspector open"
        );
        // The right view scrolls on its own too, the left staying put.
        let before = h
            .state()
            .views
            .each_ref()
            .map(|v| v.activity.test_scroll_y());
        let right = feed_point(1);
        for _ in 0..4 {
            wheel(&mut h, right, -300.0);
        }
        for _ in 0..10 {
            h.step();
        }
        let after = h
            .state()
            .views
            .each_ref()
            .map(|v| v.activity.test_scroll_y());
        assert!(after[1] > before[1] + 100.0, "{before:?} -> {after:?}");
        assert!(
            (after[0] - before[0]).abs() < 0.5,
            "{before:?} -> {after:?}"
        );
        save(gpu.as_ref(), &mut h, "two_views_scrolled_and_selected");
    }

    #[test]
    fn two_views_inspecting_one_call_id_keep_their_own_state() {
        let (gpu, mut h) = harness([ViewId(1), ViewId(2)]);
        let scopes = h.state().scopes;
        assert_ne!(
            scopes[0], scopes[1],
            "each view keys its memory under its own scope"
        );
        // The demo chats share their tool ids: one id, a call in each chat.
        let id = h.state().models[0]
            .tool_calls()
            .iter()
            .find(|c| c.tool == "Bash")
            .expect("a command")
            .id
            .clone();
        assert!(h.state().models[1].tool(&id).is_some());

        // Selected in the left view only: its terminal holds on the block, the right one's not.
        h.state_mut().views[0].selected = Some(id.clone());
        for _ in 0..4 {
            h.step();
        }
        let held = |h: &Harness<'_, Two>, s: egui::Id| {
            h.ctx
                .data(|d| d.get_temp::<bool>(s.with("glassbox_term_held")))
                .unwrap_or(false)
        };
        let scrolled = |h: &Harness<'_, Two>, s: egui::Id| {
            h.ctx
                .data(|d| d.get_temp::<String>(s.with("glassbox_term_scrolled_to")))
        };
        assert!(held(&h, scopes[0]) && !held(&h, scopes[1]));
        assert_eq!(scrolled(&h, scopes[0]).as_deref(), Some(id.as_str()));
        assert_eq!(scrolled(&h, scopes[1]), None);

        // Both inspect it: no clashes, and each inspector scrolls on its own.
        h.state_mut().views[1].selected = Some(id.clone());
        for _ in 0..4 {
            h.step();
        }
        assert_eq!(clashes(&h), Vec::<String>::new(), "no id clashes");
        assert!(held(&h, scopes[1]));
        for (moved, still) in [(0, 1), (1, 0)] {
            let before = h
                .state()
                .views
                .each_ref()
                .map(|v| v.inspector.test_scroll_y());
            for _ in 0..3 {
                wheel(&mut h, feed_point(moved), -120.0);
            }
            for _ in 0..10 {
                h.step();
            }
            let after = h
                .state()
                .views
                .each_ref()
                .map(|v| v.inspector.test_scroll_y());
            assert!(
                after[moved] > before[moved] + 20.0,
                "{before:?} -> {after:?}"
            );
            assert!(
                (after[still] - before[still]).abs() < 0.5,
                "{before:?} -> {after:?}"
            );
        }

        // Folding the command in the left terminal leaves it open in the right one.
        assert!(npm_test_open(&h, 0) && npm_test_open(&h, 1));
        npm_test_header(&h, 0).click_accesskit();
        for _ in 0..3 {
            h.step();
        }
        assert!(!npm_test_open(&h, 0), "folded where clicked");
        assert!(npm_test_open(&h, 1), "still open in the other view");
        assert_eq!(clashes(&h), Vec::<String>::new(), "no id clashes");
        save(gpu.as_ref(), &mut h, "two_views_one_call");
    }

    /// The check above can fail: two views under one id do clash.
    #[test]
    fn views_sharing_an_id_clash() {
        let (gpu, mut h) = harness([ViewId(7), ViewId(7)]);
        save(gpu.as_ref(), &mut h, "two_views_one_id");
        assert!(!clashes(&h).is_empty());
    }

    /// Both views have a selection: j moves the one under the pointer only; with the pointer
    /// gone, the one clicked last; with neither, the main (first) one.
    #[test]
    fn selection_keys_go_to_the_view_under_the_pointer() {
        let (_gpu, mut h) = harness([ViewId(1), ViewId(2)]);
        let first = |m: &Model| {
            m.tool_calls()
                .iter()
                .find(|c| c.tool == "Bash")
                .map(|c| c.id.clone())
                .expect("a command")
        };
        let ids = h.state().models.each_ref().map(first);
        for (v, id) in h.state_mut().views.iter_mut().zip(ids.clone()) {
            v.selected = Some(id);
        }
        for _ in 0..3 {
            h.step();
        }
        let press_j = |h: &mut Harness<'_, Two>| {
            h.state_mut().asked = [Vec::new(), Vec::new()];
            h.key_press(egui::Key::J);
            h.step();
            std::mem::take(&mut h.state_mut().asked)
                .map(|a| a.iter().any(|x| matches!(x, UiAction::SelectTool(_))))
        };
        // Over the right view's terminal: the right one moves.
        h.hover_at(slot_rect(1, PanelId::Terminal).center());
        h.step();
        assert_eq!(press_j(&mut h), [false, true]);
        // Over the left one's: the left one.
        h.hover_at(slot_rect(0, PanelId::Terminal).center());
        h.step();
        assert_eq!(press_j(&mut h), [true, false]);
        // The pointer leaves the window: the main view (none was clicked yet).
        h.event(egui::Event::PointerGone);
        h.step();
        assert_eq!(press_j(&mut h), [true, false]);
    }

    /// A press on a view makes it the one the keys go to once the pointer is gone.
    #[test]
    fn the_view_clicked_last_keeps_the_keys() {
        let ctx = egui::Context::default();
        let rect = |x: f32| Rect::from_min_size(pos2(x, 0.0), vec2(100.0, 100.0));
        let mut focus = KeyFocus::default();
        let layer = egui::LayerId::background();
        let frame = |focus: &mut KeyFocus, events: Vec<egui::Event>| {
            let mut out = ViewId(99);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 100.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                out = focus.target(ui.ctx(), ViewId(1));
                for (id, x) in [(1, 0.0), (2, 150.0)] {
                    focus.note(ViewSpot {
                        id: ViewId(id),
                        rect: rect(x),
                        layer,
                    });
                }
            });
            output.textures_delta.clear();
            out
        };
        assert_eq!(frame(&mut focus, vec![]), ViewId(1), "the main view");
        let at = pos2(170.0, 50.0);
        let press = egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(
            frame(&mut focus, vec![egui::Event::PointerMoved(at), press]),
            ViewId(2)
        );
        let release = egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(
            frame(&mut focus, vec![release, egui::Event::PointerGone]),
            ViewId(2),
            "clicked last"
        );
        // Between the two views: still the one clicked last.
        assert_eq!(
            frame(
                &mut focus,
                vec![egui::Event::PointerMoved(pos2(125.0, 50.0))]
            ),
            ViewId(2)
        );
        assert_eq!(
            frame(
                &mut focus,
                vec![egui::Event::PointerMoved(pos2(50.0, 50.0))]
            ),
            ViewId(1),
            "under the pointer"
        );
    }

    #[test]
    fn the_top_layer_wins_where_views_overlap() {
        let main = ViewSpot {
            id: ViewId::MAIN,
            rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0)),
            layer: egui::LayerId::background(),
        };
        let pop_layer = egui::LayerId::new(egui::Order::Middle, egui::Id::unique("pop"));
        let pop = ViewSpot {
            id: ViewId(3),
            rect: Rect::from_min_size(pos2(100.0, 100.0), vec2(200.0, 200.0)),
            layer: pop_layer,
        };
        let p = pos2(150.0, 150.0);
        assert_eq!(pick_at(&[main, pop], p, Some(pop_layer)), Some(ViewId(3)));
        assert_eq!(pick_at(&[pop, main], p, Some(pop_layer)), Some(ViewId(3)));
        assert_eq!(
            pick_at(&[main, pop], pos2(500.0, 500.0), None),
            Some(ViewId::MAIN)
        );
        assert_eq!(pick_at(&[main, pop], pos2(900.0, 10.0), None), None);
    }

    /// A panel's own (native) window draws the main view's panel with its own input, where no
    /// button is down: it leaves a drag the main window started alone, so the drag lasts until
    /// the main window's release.
    #[test]
    fn a_panel_window_leaves_the_main_windows_drag_alone() {
        let (_gpu, mut h) = harness([ViewId::MAIN, ViewId(2)]);
        h.state_mut().views[0].dock.popped.insert(PanelId::Code);
        for _ in 0..3 {
            h.step();
        }
        let view = &h.state().views[0];
        let area = view.docking.area.expect("laid out");
        let act = view
            .docking
            .motion
            .slot_of(PanelId::Activity)
            .expect("activity shown");
        assert!(view.docking.motion.slot_of(PanelId::Code).is_none());
        let from = area.min + vec2(act.x + act.w * 0.5, act.y + 12.0);
        let primary = egui::PointerButton::Primary;
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(egui::Event::PointerMoved(from));
        h.step();
        h.event(press(from, true));
        h.step();
        for i in 1..=4u8 {
            h.event(egui::Event::PointerMoved(
                from + vec2(30.0 * f32::from(i), 0.0),
            ));
            h.step();
        }
        assert!(h.state().views[0].docking.dragging(), "the drag started");

        // The Code panel's window, a viewport of its own: no button down in its input.
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let st = h.state_mut();
        let mut actions = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 400.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            let mut fx = FrameCtx {
                now_ms: st.now_ms,
                time_s: 0.0,
                clock: &mut st.clock,
                reduce_motion: true,
                last_event_at: None,
                density: Density::default(),
                opacity: 1.0,
                selected: None,
                actions: &mut actions,
            };
            let cx = ViewCx {
                live: &st.models[0],
                replay: None,
                hud: false,
                inspector_w: Settings::default().inspector_w,
                margin: theme::GAP,
                dialog_open: false,
                scene: None,
                keys: false,
                shown: None,
                research: crate::research_panel::ResearchPrefs::default(),
                only: Some(PanelId::Code),
            };
            let rect = ui.max_rect();
            view_ui(ui, rect, &mut st.views[0], cx, &mut fx);
        });
        out.textures_delta.clear();
        assert!(
            h.state().views[0].docking.dragging(),
            "the panel's window did not end the main window's drag"
        );
        assert!(h.state_mut().views[0].docking.take_change().is_none());

        // Released in the main window: the drag ends there.
        let to = from + vec2(120.0, 0.0);
        h.event(press(to, false));
        h.step();
        assert!(!h.state().views[0].docking.dragging());
    }
}
