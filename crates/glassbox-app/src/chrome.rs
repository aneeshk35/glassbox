//! Slot chrome: the card around each layout slot, its title row (a title, or tabs when the slot
//! holds several panels) and which tab is showing.
//!
//! Tab choice: a tab the user clicked stays; otherwise the slot follows the action (the panel
//! that changed most recently), switching at most every [`MIN_DWELL_MS`] so it never flickers.
//! Background tabs that changed since they were last shown carry a dot.
//!
//! The Research panel's data is the research trail, not the model itself: the view reports its
//! signature with [`Tabs::note_research`]. Seen first (nothing changed yet), a trail with steps
//! wins its slot over an empty 3D scene.

use std::collections::HashMap;
use std::time::Duration;

use egui::{Color32, CornerRadius, Rect, Sense, Stroke, pos2, vec2};
use glassbox_core::layout::{PanelId, Slot};
use glassbox_core::model::Model;

use crate::motion::{AnimClock, Class};
use crate::theme;

/// Shortest time an automatically chosen tab stays before following newer activity.
pub const MIN_DWELL_MS: u64 = 1500;

/// How long the active-tab underline takes to slide to a newly chosen tab.
const TAB_SLIDE_S: f64 = crate::motion::BASE.as_secs_f64();

/// How long a single-panel title's icon keeps its panel colour after the panel's data changed
/// ([`crate::motion::AFTERGLOW`]).
pub const AFTERGLOW_MS: u64 = crate::motion::AFTERGLOW.as_millis() as u64;

/// A cheap fingerprint of each panel's data, so changes can be noticed without diffing.
pub fn signature(model: &Model, id: PanelId) -> u64 {
    match id {
        PanelId::Activity => {
            model.tool_calls().len() as u64 * 1_000_003
                + model.transcript().len() as u64 * 7_919
                + model.tool_calls().iter().filter(|t| t.ok.is_some()).count() as u64
        }
        PanelId::Code | PanelId::Files => model
            .focus_file()
            .map_or(0, |f| f.last_change_seq * 31 + f.revision)
            .wrapping_add(model.files().len() as u64 * 1_000_003),
        // The view adds the pictures it shows ([`Tabs::observe_with_scene`]).
        PanelId::Viewport => model.scene().revision(),
        PanelId::Terminal => {
            model.terminal().back().map_or(0, |t| {
                (t.stdout.len() + t.stderr.len()) as u64 + u64::from(t.ended_ms.is_some())
            }) + model.terminal().len() as u64 * 1_000_003
        }
        PanelId::Timeline => model.last_seq(),
        // Reported by the view from the trail ([`Tabs::note_research`]).
        PanelId::Research => 0,
    }
}

/// Per-panel change tracking and per-slot tab choices.
#[derive(Default)]
pub struct Tabs {
    /// Latest signature and when it changed (event clock, ms).
    sig: HashMap<PanelId, (u64, u64)>,
    /// Signature when the panel was last on screen.
    seen: HashMap<PanelId, u64>,
    /// Tabs the user picked, keyed by the slot's panel list.
    user: HashMap<Vec<PanelId>, PanelId>,
    /// Automatic choice per slot and when it was made.
    auto: HashMap<Vec<PanelId>, (PanelId, u64)>,
    /// Event clock at the latest [`Tabs::observe`].
    now_ms: u64,
    /// The 3D scene has nothing to show, and the research trail has steps (as of the latest
    /// [`Tabs::observe`] / [`Tabs::note_research`]).
    scene_empty: bool,
    research_any: bool,
    /// The newest picture beside the scene (0: none).
    pictures: u64,
}

impl Tabs {
    /// Forgets everything (after a reset).
    pub fn reset(&mut self) {
        *self = Tabs::default();
    }

    /// Records the current signatures. Call once per frame before choosing tabs (and then
    /// [`Tabs::note_research`]).
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "tests; views observe with the scene")
    )]
    pub fn observe(&mut self, model: &Model, now_ms: u64) {
        self.observe_with_scene(model, None, 0, now_ms);
    }

    /// [`Tabs::observe`], with the scene's signature taken from `scene` when given (the scene is
    /// global: a view of one chat still shows every chat's scene), and the signature of the
    /// newest picture the view shows beside it (0: none).
    pub fn observe_with_scene(
        &mut self,
        model: &Model,
        scene: Option<&Model>,
        pictures: u64,
        now_ms: u64,
    ) {
        self.now_ms = now_ms;
        self.scene_empty = scene.unwrap_or(model).scene().is_empty() && pictures == 0;
        for id in PanelId::ALL {
            if id == PanelId::Research {
                continue;
            }
            let from = if id == PanelId::Viewport {
                scene.unwrap_or(model)
            } else {
                model
            };
            let mut s = signature(from, id);
            if id == PanelId::Viewport {
                if pictures < self.pictures {
                    // Some were let go: that is nothing new to look at.
                    let was = s.wrapping_add(self.pictures);
                    let s = s.wrapping_add(pictures);
                    if let Some((sig, _)) = self.sig.get_mut(&id).filter(|(sig, _)| *sig == was) {
                        *sig = s;
                        if let Some(seen) = self.seen.get_mut(&id).filter(|seen| **seen == was) {
                            *seen = s;
                        }
                    }
                }
                self.pictures = pictures;
                s = s.wrapping_add(pictures);
            }
            self.note(id, s);
        }
    }

    /// Records the research trail's signature (any number that changes when the trail does) and
    /// whether it has steps. Call after [`Tabs::observe`].
    pub fn note_research(&mut self, sig: u64, any: bool) {
        self.research_any = any;
        self.note(PanelId::Research, sig);
    }

    fn note(&mut self, id: PanelId, s: u64) {
        let now_ms = self.now_ms;
        match self.sig.get_mut(&id) {
            Some((old, at)) if *old != s => {
                *old = s;
                *at = now_ms;
            }
            Some(_) => {}
            None => {
                // First sight: nothing is "new" yet.
                self.sig.insert(id, (s, 0));
                self.seen.insert(id, s);
            }
        }
    }

    /// How fresh `id` is, for choosing a slot's tab: when it changed, except that research seen
    /// first (not changed yet) ranks above an empty scene.
    fn rank(&self, id: PanelId) -> u64 {
        let t = self.changed_at(id);
        if id == PanelId::Research && t == 0 && self.research_any && self.scene_empty {
            1
        } else {
            t
        }
    }

    fn changed_at(&self, id: PanelId) -> u64 {
        self.sig.get(&id).map_or(0, |(_, t)| *t)
    }

    /// If `id` changed less than `window_ms` before the latest [`Tabs::observe`], the time left
    /// in that window (ms). A panel's first sight is not a change.
    pub fn changed_recently(&self, id: PanelId, window_ms: u64) -> Option<u64> {
        let at = self.changed_at(id);
        if at == 0 {
            return None;
        }
        let age = self.now_ms.saturating_sub(at);
        (age < window_ms).then(|| window_ms - age)
    }

    /// True if `id` changed since it was last shown.
    pub fn unseen(&self, id: PanelId) -> bool {
        match (self.sig.get(&id), self.seen.get(&id)) {
            (Some((s, _)), Some(seen)) => s != seen,
            _ => false,
        }
    }

    /// The panel `slot` shows this frame.
    pub fn active(&mut self, slot: &Slot, now_ms: u64) -> PanelId {
        let first = slot.panels.first().copied().unwrap_or(PanelId::Code);
        if slot.panels.len() <= 1 {
            return first;
        }
        if let Some(p) = self.user.get(&slot.panels)
            && slot.panels.contains(p)
        {
            return *p;
        }
        // Freshest panel; ties keep tab order.
        let mut best = first;
        let mut best_t = self.rank(first);
        for p in &slot.panels {
            let t = self.rank(*p);
            if t > best_t {
                best = *p;
                best_t = t;
            }
        }
        match self.auto.get(&slot.panels).copied() {
            Some((cur, since)) if cur != best && now_ms.saturating_sub(since) < MIN_DWELL_MS => cur,
            Some((cur, _)) if cur == best => cur,
            _ => {
                self.auto.insert(slot.panels.clone(), (best, now_ms));
                best
            }
        }
    }

    /// The user picked `id` in `slot`.
    pub fn pick(&mut self, slot: &Slot, id: PanelId) {
        self.user.insert(slot.panels.clone(), id);
    }

    /// `id` was drawn this frame.
    pub fn mark_seen(&mut self, id: PanelId) {
        if let Some((s, _)) = self.sig.get(&id) {
            self.seen.insert(id, *s);
        }
    }
}

/// Result of [`slot_frame`].
pub struct SlotChrome {
    /// Area for the panel's content (below the title row).
    pub content: Rect,
    /// Free part of the title row, right of the title/tabs: for the panel's meta text and
    /// controls (right-aligned).
    pub bar: Rect,
    /// A tab the user clicked.
    pub clicked: Option<PanelId>,
}

/// Paints the card and title row of a slot showing `active`.
pub fn slot_frame(
    ui: &mut egui::Ui,
    rect: Rect,
    slot: &Slot,
    active: PanelId,
    tabs: &Tabs,
    opacity: f32,
    clock: &mut AnimClock,
) -> SlotChrome {
    let painter = ui.painter_at(rect);
    if ui.rect_contains_pointer(rect) || focus_inside(ui.ctx(), rect) {
        theme::card_focused(&painter, rect, opacity);
    } else {
        theme::card(&painter, rect, opacity);
    }
    let title_h = theme::TITLE_H.min(rect.height());
    let title = Rect::from_min_size(rect.min, vec2(rect.width(), title_h));
    let content = Rect::from_min_max(pos2(rect.min.x, title.max.y), rect.max);
    let mut clicked = None;
    if title.width() < 24.0 || title.height() < 12.0 {
        return SlotChrome {
            content,
            bar: Rect::NOTHING,
            clicked,
        };
    }
    theme::hairline_below(&painter, title, opacity);
    let inner = title.shrink2(vec2(theme::PAD - 2.0, 0.0));
    let clip = painter.with_clip_rect(title.intersect(painter.clip_rect()));

    let mut x = inner.min.x;
    if slot.panels.len() <= 1 {
        let (icon_c, glow_left) = title_icon_color(tabs, active);
        if let Some(ms) = glow_left {
            // One frame when the glow ends so the icon settles without further input.
            clock.want_in(Duration::from_millis(ms), Class::Afterglow);
        }
        let g = clip.text(
            pos2(x + 2.0, title.center().y),
            egui::Align2::LEFT_CENTER,
            theme::panel_icon(active),
            theme::icon_font(),
            icon_c,
        );
        let t = clip.text(
            g.right_center() + vec2(7.0, 0.0),
            egui::Align2::LEFT_CENTER,
            active.title(),
            theme::label(),
            *theme::DIM,
        );
        x = t.max.x;
    } else {
        // Full tabs if they fit in ~70% of the row, else icon-only tabs.
        let full_w: f32 = slot
            .panels
            .iter()
            .map(|p| tab_width(&clip, *p, true))
            .sum::<f32>();
        let labels = full_w <= inner.width() * 0.72;
        // Horizontal extent of the active tab's underline, if the tab fits.
        let mut underline = None;
        for p in &slot.panels {
            let w = tab_width(&clip, *p, labels);
            let r = Rect::from_min_size(pos2(x, title.min.y + 4.0), vec2(w, title_h - 8.0));
            if r.max.x > inner.max.x {
                break;
            }
            let id = ui
                .scope_id()
                .with(("slot_tab", slot.panels.first().copied(), *p));
            let resp = ui.interact(r, id, Sense::click());
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Tab, true, *p == active, p.title())
            });
            let resp = if labels {
                resp
            } else {
                resp.on_hover_text(p.title())
            };
            let is_active = *p == active;
            if resp.hovered() && !is_active {
                clip.rect_filled(
                    r,
                    CornerRadius::same(theme::CONTROL_ROUNDING),
                    theme::SURFACE_3,
                );
            }
            let color = theme::panel_color(*p);
            let (icon_c, text_c) = if is_active {
                (*theme::DIM, *theme::TEXT)
            } else {
                (*theme::FAINT_DECOR, *theme::FAINT)
            };
            let ig = clip.text(
                pos2(r.min.x + 8.0, r.center().y),
                egui::Align2::LEFT_CENTER,
                theme::panel_icon(*p),
                theme::icon_font(),
                icon_c,
            );
            if labels {
                clip.text(
                    ig.right_center() + vec2(6.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    p.title(),
                    theme::label(),
                    text_c,
                );
            }
            if is_active {
                underline = Some((r.min.x + 6.0, r.max.x - 6.0));
            } else if tabs.unseen(*p) {
                clip.circle_filled(ig.right_top() + vec2(1.0, 2.0), 3.0, color);
                clip.circle_stroke(
                    ig.right_top() + vec2(1.0, 2.0),
                    3.0,
                    Stroke::new(1.5, theme::with_opacity(theme::PANEL, opacity)),
                );
            }
            if resp.clicked() {
                clicked = Some(*p);
            }
            x = r.max.x + 2.0;
        }
        // Slides between tabs; keyed per slot so each slot animates on its own. Positions are
        // relative to the slot so moving or resizing the window never starts a slide.
        let id = ui.scope_id().with(("slot_tab_underline", &slot.panels));
        let target = underline.map(|(x0, x1)| [x0 - title.min.x, x1 - title.min.x]);
        if let Some([x0, x1]) = underline_at(ui, id, active, target, clock) {
            let (x0, x1) = (title.min.x + x0, title.min.x + x1);
            clip.line_segment(
                [
                    pos2(x0, title.max.y - 1.5),
                    pos2(x1.max(x0), title.max.y - 1.5),
                ],
                Stroke::new(2.0, theme::ACCENT),
            );
        }
    }
    let bar = Rect::from_min_max(
        pos2((x + 10.0).min(inner.max.x), title.min.y),
        pos2(inner.max.x, title.max.y),
    );
    SlotChrome {
        content,
        bar,
        clicked,
    }
}

/// True if the widget with keyboard focus lies in `rect`.
fn focus_inside(ctx: &egui::Context, rect: Rect) -> bool {
    ctx.memory(|m| m.focused())
        .and_then(|id| ctx.read_response(id))
        .is_some_and(|r| rect.contains(r.rect.center()))
}

/// Colour of a single-panel slot's title icon: the panel colour for [`AFTERGLOW_MS`] after its
/// data changed, else decoration grey. Also returns how long the glow has left (ms).
fn title_icon_color(tabs: &Tabs, id: PanelId) -> (Color32, Option<u64>) {
    match tabs.changed_recently(id, AFTERGLOW_MS) {
        Some(left) => (theme::panel_color(id), Some(left)),
        None => (*theme::FAINT_DECOR, None),
    }
}

/// Slide state of a slot's active-tab underline (x extents relative to the slot).
#[derive(Clone, Copy)]
struct Underline {
    active: PanelId,
    from: [f32; 2],
    to: [f32; 2],
    /// `ctx` time the slide started (s).
    start: f64,
}

impl Underline {
    /// Position at `now` with ease-out-cubic over `dur` seconds.
    fn at(&self, now: f64, dur: f64) -> [f32; 2] {
        let t = if dur > 0.0 {
            ((now - self.start) / dur).clamp(0.0, 1.0)
        } else {
            1.0
        };
        // Display precision: f32 is plenty for a 0..=1 fraction.
        #[allow(clippy::cast_possible_truncation)]
        let e = (1.0 - (1.0 - t).powi(3)) as f32;
        [0, 1].map(|i| self.from[i] + (self.to[i] - self.from[i]) * e)
    }
}

/// Where the underline of slot `id` is drawn this frame, for the active tab at `target` (`None`
/// when the tab is cut off). Slides only when the active tab changes; follows layout changes
/// instantly, and snaps when Reduce Motion sets the animation time to zero.
fn underline_at(
    ui: &egui::Ui,
    id: egui::Id,
    active: PanelId,
    target: Option<[f32; 2]>,
    clock: &mut AnimClock,
) -> Option<[f32; 2]> {
    let ctx = ui.ctx();
    let Some(target) = target else {
        // Forget the position so the tab reappears in place rather than sliding in.
        ctx.data_mut(|d| d.remove::<Underline>(id));
        return None;
    };
    let dur = if ui.style().animation_time > 0.0 {
        TAB_SLIDE_S
    } else {
        0.0
    };
    let now = ctx.input(|i| i.time);
    let prev = ctx.data(|d| d.get_temp::<Underline>(id));
    let state = match prev {
        Some(p) if p.active == active => Underline { to: target, ..p },
        Some(p) if dur > 0.0 => Underline {
            active,
            from: p.at(now, dur),
            to: target,
            start: now,
        },
        _ => Underline {
            active,
            from: target,
            to: target,
            start: now,
        },
    };
    ctx.data_mut(|d| d.insert_temp(id, state));
    // Frames only while it slides (a first sight is already in place).
    if now - state.start < dur && state.from != state.to {
        clock.want_in(Duration::ZERO, Class::Arrival);
    }
    Some(state.at(now, dur))
}

fn tab_width(painter: &egui::Painter, p: PanelId, label: bool) -> f32 {
    if label {
        painter
            .layout_no_wrap(p.title().to_owned(), theme::label(), Color32::WHITE)
            .size()
            .x
            + 16.0
            + 22.0
    } else {
        34.0
    }
}

/// Paints right-aligned meta text in a slot's bar; returns the x where it starts (so controls can
/// be placed left of it), or `bar.max.x` if it did not fit.
pub fn bar_meta(ui: &egui::Ui, bar: Rect, right_x: f32, text: &str, color: Color32) -> f32 {
    if bar.width() < 30.0 || text.is_empty() {
        return right_x;
    }
    let painter = ui.painter_at(bar);
    let g = painter.layout_no_wrap(text.to_owned(), theme::caption(), color);
    let w = g.size().x;
    if right_x - w < bar.min.x {
        return right_x;
    }
    painter.galley(
        pos2(right_x - w, bar.center().y - g.size().y / 2.0),
        g,
        color,
    );
    right_x - w - 10.0
}

#[cfg(test)]
mod tests {
    use glassbox_core::event::{Event, EventKind, Origin, SessionKey};

    use super::*;

    fn prompt(ts: u64) -> Event {
        Event::new(
            ts,
            Origin::Demo,
            SessionKey::new("s"),
            EventKind::UserPrompt { text: "hi".into() },
        )
    }

    /// The single-panel title icon depends on how long ago the panel changed, not on whether a
    /// frame happened to land between the change and `mark_seen`.
    #[test]
    fn title_icon_glows_for_afterglow_then_settles() {
        let mut model = Model::new(100);
        let mut tabs = Tabs::default();
        tabs.observe(&model, 10_000);
        assert_eq!(
            title_icon_color(&tabs, PanelId::Activity),
            (*theme::FAINT_DECOR, None)
        );

        model.push(prompt(10_000));
        tabs.observe(&model, 10_100);
        let first = title_icon_color(&tabs, PanelId::Activity);
        tabs.mark_seen(PanelId::Activity);
        tabs.observe(&model, 10_116);
        let second = title_icon_color(&tabs, PanelId::Activity);
        assert_eq!(first.0, theme::panel_color(PanelId::Activity));
        assert_eq!(second.0, first.0, "same colour on the next frame");
        assert_eq!(first.1, Some(AFTERGLOW_MS));
        assert_eq!(second.1, Some(AFTERGLOW_MS - 16));

        tabs.observe(&model, 10_100 + AFTERGLOW_MS);
        assert_eq!(
            title_icon_color(&tabs, PanelId::Activity),
            (*theme::FAINT_DECOR, None)
        );
    }

    /// A new picture is news for the Scene panel; one that was let go of is not.
    #[test]
    fn only_a_newer_picture_marks_the_scene() {
        let model = Model::new(100);
        let mut tabs = Tabs::default();
        let at = |tabs: &mut Tabs, pictures, now| {
            tabs.observe_with_scene(&model, None, pictures, now);
            tabs.changed_at(PanelId::Viewport)
        };
        assert_eq!(at(&mut tabs, 0, 1_000), 0);
        assert_eq!(at(&mut tabs, 7, 2_000), 2_000);
        assert_eq!(at(&mut tabs, 0, 3_000), 2_000);
        assert_eq!(at(&mut tabs, 9, 4_000), 4_000);
    }

    #[test]
    fn underline_eases_out_and_snaps_without_motion() {
        let u = Underline {
            active: PanelId::Code,
            from: [0.0, 10.0],
            to: [100.0, 110.0],
            start: 1.0,
        };
        assert_eq!(u.at(1.0, TAB_SLIDE_S), [0.0, 10.0]);
        assert_eq!(u.at(1.0 + TAB_SLIDE_S, TAB_SLIDE_S), [100.0, 110.0]);
        // Ease-out: past the halfway point in the first half of the time.
        assert!(u.at(1.0 + TAB_SLIDE_S / 2.0, TAB_SLIDE_S)[0] > 80.0);
        assert_eq!(u.at(1.0, 0.0), [100.0, 110.0]);
    }

    /// The underline's slide asks the frame clock for its frames, never egui: egui is left with
    /// no repaint request of its own, and the clock wants nothing once it has landed.
    #[test]
    fn underline_slides_on_the_frame_clock() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("underline_test");
        // One frame at `time` with `active` at `target`: the clock's want and egui's repaint delay.
        let frame = |time: f64, active: PanelId, target: [f32; 2]| {
            let mut clock = AnimClock::new(std::time::Instant::now(), 1_000);
            let mut at = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ui| at = underline_at(ui, id, active, Some(target), &mut clock),
            );
            out.textures_delta.clear();
            let delay = out
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map_or(Duration::MAX, |v| v.repaint_delay);
            (at, clock.pending().map(|(_, c)| c), delay)
        };
        // egui's own first frames (fonts, sizing) ask for repaints; let them settle.
        for t in [0.0, 0.1, 0.2] {
            ctx.run_ui(
                egui::RawInput {
                    time: Some(t),
                    ..Default::default()
                },
                |_| {},
            )
            .textures_delta
            .clear();
        }
        let (at, want, delay) = frame(1.0, PanelId::Code, [0.0, 10.0]);
        assert_eq!(delay, Duration::MAX, "egui settled");
        assert_eq!(
            (at, want),
            (Some([0.0, 10.0]), None),
            "first sight: in place"
        );
        // Another tab: it slides, on the clock.
        let (at, want, delay) = frame(1.05, PanelId::Files, [100.0, 110.0]);
        assert_eq!(at, Some([0.0, 10.0]));
        assert_eq!(want, Some(Class::Arrival));
        assert_eq!(delay, Duration::MAX, "no repaint asked of egui");
        let (at, want, _) = frame(1.05 + TAB_SLIDE_S / 2.0, PanelId::Files, [100.0, 110.0]);
        assert!(at.is_some_and(|[x, _]| x > 50.0 && x < 100.0), "{at:?}");
        assert_eq!(want, Some(Class::Arrival));
        // Landed: nothing more.
        let (at, want, delay) = frame(1.1 + TAB_SLIDE_S, PanelId::Files, [100.0, 110.0]);
        assert_eq!((at, want), (Some([100.0, 110.0]), None));
        assert_eq!(delay, Duration::MAX);
    }
}
