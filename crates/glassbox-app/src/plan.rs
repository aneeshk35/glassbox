//! Claude's plan as a live checklist: a strip at the top of the Activity feed.
//!
//! Collapsed, it is a segmented progress bar and the current step ("Step 3 of 7 · Writing the
//! parser tests"); expanded, the whole list with a glyph per status and each step's time. In a
//! narrow or short panel only a one-line caption shows.

use egui::text::TextFormat;
use egui::{Color32, CornerRadius, FontId, Rect, Sense, Stroke, pos2, vec2};
use glassbox_core::model::{DONE_FADES_AFTER_MS, Plan, PlanItem, PlanStatus};

use crate::actions::UiAction;
use crate::activity::{SPIN_LIMIT_MS, compact_duration, one_line, one_line_job};
use crate::motion::{Class, FrameCtx};
use crate::theme;

/// Height of the collapsed strip.
const STRIP_H: f32 = 22.0;
/// Height of the caption-only strip.
const COMPACT_H: f32 = 18.0;
/// Height of one item of the expanded list.
const ITEM_H: f32 = 20.0;
/// Share of the panel height the expanded list may take.
const LIST_SHARE: f32 = 0.45;
/// Space below the expanded list, with a hairline across its middle.
const LIST_GAP: f32 = 7.0;
/// How long a completed step's check takes to stroke in, seconds.
const CHECK_STROKE_S: f32 = 0.22;

/// What the plan strip keeps between frames.
#[derive(Clone, Debug, Default)]
pub struct PlanState {
    /// The list is expanded.
    pub expanded: bool,
    /// The step the list last scrolled to (so it scrolls once per change of the current step).
    scrolled_to: Option<String>,
}

/// What the plan strip needs to know about its surroundings.
#[derive(Clone, Copy, Debug)]
pub struct PlanEnv {
    /// "Now" for the plan: the wall clock live, the newest replayed event in replay.
    pub now_ms: u64,
    /// The plan's session is working live, so the step in progress spins and its timer ticks.
    pub live: bool,
    /// Tallest the expanded list may be (see [`max_list_height`]).
    pub max_list_h: f32,
}

/// Tallest the expanded list may be in a panel of `panel_h` with `free_h` left below the banner:
/// [`LIST_SHARE`] of the panel, minus the strip, keeping `keep_h` for the feed below.
pub fn max_list_height(panel_h: f32, free_h: f32, keep_h: f32) -> f32 {
    (panel_h * LIST_SHARE).min(free_h - STRIP_H - 2.0 - LIST_GAP - keep_h)
}

/// How many whole steps of `n` the list shows within `max_h`: 0 (only the strip) when fewer
/// than two would fit (one for a single-step plan).
pub fn list_rows(n: usize, max_h: f32) -> usize {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fit = (max_h / ITEM_H).floor().max(0.0) as usize;
    let rows = fit.min(n);
    if rows < n.min(2) { 0 } else { rows }
}

/// Colour of a status's segment in the progress bar.
pub fn segment_color(status: PlanStatus) -> Color32 {
    match status {
        PlanStatus::Completed => *theme::OK,
        PlanStatus::InProgress => *theme::ACCENT,
        PlanStatus::Pending => *theme::SURFACE_3,
    }
}

/// Whether a panel of `width` × `height` shows only the one-line caption.
pub fn is_compact(width: f32, height: f32) -> bool {
    width < 260.0 || height < 120.0
}

/// Whether every step is completed.
fn all_done(plan: &Plan) -> bool {
    plan.items.iter().all(|i| i.status == PlanStatus::Completed)
}

/// When the strip of a plan whose every step is done goes away (`None` while a step is left):
/// [`DONE_FADES_AFTER_MS`] after its last step or update.
fn hides_at(plan: &Plan) -> Option<u64> {
    if !all_done(plan) {
        return None;
    }
    let done_at = plan
        .items
        .iter()
        .filter_map(|i| i.done_ms)
        .max()
        .unwrap_or(plan.updated_ms)
        .max(plan.updated_ms);
    Some(done_at.saturating_add(DONE_FADES_AFTER_MS))
}

/// Whether the strip shows: the plan has steps and was not finished more than
/// [`DONE_FADES_AFTER_MS`] before `now_ms`.
pub fn visible(plan: &Plan, now_ms: u64) -> bool {
    !plan.items.is_empty() && hides_at(plan).is_none_or(|at| now_ms <= at)
}

/// The current step (1-based) and its item: the step in progress, else the first pending one.
/// `None` when every step is done.
fn current(plan: &Plan) -> Option<(usize, &PlanItem)> {
    let find = |s: PlanStatus| {
        plan.items
            .iter()
            .enumerate()
            .find(|(_, i)| i.status == s)
            .map(|(k, i)| (k + 1, i))
    };
    find(PlanStatus::InProgress).or_else(|| find(PlanStatus::Pending))
}

/// What a step says: its present-tense form while it runs, else its content.
fn step_text(item: &PlanItem) -> &str {
    match (&item.active_form, item.status) {
        (Some(a), PlanStatus::InProgress) if !a.is_empty() => a,
        _ => &item.content,
    }
}

/// The collapsed strip's caption: "Step 3 of 7 · Writing the parser tests", or "All 7 steps
/// done".
pub fn caption(plan: &Plan) -> String {
    let n = plan.items.len();
    match current(plan) {
        Some((k, item)) => format!("Step {k} of {n} · {}", step_text(item)),
        None if n == 1 => "The step is done".to_owned(),
        None => format!("All {n} steps done"),
    }
}

/// The caption-only form for narrow panels: "3/7 · Writing the parser tests" (ellipsised when
/// drawn), or "7/7 done".
pub fn compact_caption(plan: &Plan) -> String {
    let n = plan.items.len();
    match current(plan) {
        Some((k, item)) => format!("{k}/{n} · {}", step_text(item)),
        None => format!("{n}/{n} done"),
    }
}

/// Draws the plan strip at the top of `rect` (the free part of the Activity panel) and returns
/// the height it used: 0 when the plan is empty or long finished. Clicking the strip expands it;
/// clicking a started step replays from it. A finished plan's strip wakes the UI once when it
/// goes away (nothing else may draw a frame then).
pub fn plan_strip(
    ui: &mut egui::Ui,
    rect: Rect,
    plan: &Plan,
    state: &mut PlanState,
    env: PlanEnv,
    fx: &mut FrameCtx,
) -> f32 {
    if !visible(plan, env.now_ms) || rect.width() < 40.0 || rect.height() < COMPACT_H {
        return 0.0;
    }
    if let Some(at) = hides_at(plan) {
        let left = at.saturating_sub(env.now_ms).saturating_add(1);
        fx.clock
            .want_in(std::time::Duration::from_millis(left), Class::Afterglow);
    }
    let p = ui.painter_at(rect);
    if is_compact(rect.width(), rect.height()) {
        let g = one_line(
            &p,
            compact_caption(plan),
            theme::small(),
            *theme::DIM,
            rect.width() - 4.0,
        );
        let cy = rect.min.y + COMPACT_H / 2.0;
        p.galley(
            pos2(rect.min.x + 2.0, cy - g.size().y / 2.0),
            g,
            *theme::DIM,
        );
        return COMPACT_H;
    }

    let head = Rect::from_min_size(rect.min, vec2(rect.width(), STRIP_H));
    let resp = ui.interact(head, ui.scope_id().with("plan_strip"), Sense::click());
    let expanded = state.expanded;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, expanded, "Plan"));
    if resp.hovered() {
        p.rect_filled(
            head,
            CornerRadius::same(theme::CHIP_ROUNDING),
            theme::SURFACE_2,
        );
    }
    paint_segments(
        &p,
        Rect::from_min_size(head.min, vec2(head.width(), 3.0)),
        plan,
    );
    let cy = head.min.y + 3.0 + (STRIP_H - 3.0) / 2.0;
    let caret = if expanded {
        theme::icon::CARET_DOWN
    } else {
        theme::icon::CARET_RIGHT
    };
    p.text(
        pos2(head.max.x - 8.0, cy),
        egui::Align2::CENTER_CENTER,
        caret,
        FontId::proportional(12.0),
        *theme::FAINT,
    );
    let mut x = head.min.x + 2.0;
    if current(plan).is_none() {
        paint_check_progress(&p, pos2(x + 6.0, cy), 5.0, 1.0, *theme::OK);
        x += 16.0;
    }
    let g = one_line(
        &p,
        caption(plan),
        theme::small(),
        *theme::DIM,
        head.max.x - 20.0 - x,
    );
    p.galley(pos2(x, cy - g.size().y / 2.0), g, *theme::DIM);
    let tip = if expanded {
        "Hide the plan"
    } else {
        "Show the plan"
    };
    if resp.on_hover_text(tip).clicked() {
        state.expanded = !expanded;
    }
    if !state.expanded {
        state.scrolled_to = None;
        return STRIP_H;
    }

    let max_h = env.max_list_h.min(rect.height() - STRIP_H - 2.0 - LIST_GAP);
    let rows = list_rows(plan.items.len(), max_h);
    if rows == 0 {
        return STRIP_H;
    }
    #[allow(clippy::cast_precision_loss)]
    let list_h = rows as f32 * ITEM_H;
    let list = Rect::from_min_size(
        pos2(rect.min.x, head.max.y + 2.0),
        vec2(rect.width(), list_h),
    );
    let mut area = egui::ScrollArea::vertical()
        .id_salt("plan_list")
        .max_height(list_h)
        .auto_shrink([false, false]);
    // Opens on (and follows) the current step rather than the finished ones above it, centred
    // and on whole rows.
    if let Some((k, item)) = current(plan)
        && state.scrolled_to.as_deref() != Some(item.id.as_str())
    {
        let first = (k - 1)
            .saturating_sub(rows / 2)
            .min(plan.items.len() - rows);
        #[allow(clippy::cast_precision_loss)]
        let offset = first as f32 * ITEM_H;
        area = area.vertical_scroll_offset(offset);
        state.scrolled_to = Some(item.id.clone());
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list));
    child.set_clip_rect(list.intersect(ui.clip_rect()));
    let (mut spins, mut ticks) = (false, false);
    area.show(&mut child, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (k, item) in plan.items.iter().enumerate() {
            // Each row keys its own state: two steps may still repeat an id.
            let (s, t) = ui.push_id(k, |ui| item_row(ui, item, &env, fx)).inner;
            spins |= s;
            ticks |= t;
        }
    });
    // Keeps the list apart from the feed below it.
    let y = list.max.y + LIST_GAP / 2.0;
    ui.painter_at(rect)
        .hline(rect.x_range(), y, Stroke::new(1.0, theme::BORDER));
    if spins && !fx.reduce_motion {
        fx.clock
            .want_in(std::time::Duration::ZERO, Class::Indicator);
    }
    if ticks {
        fx.clock.want_in(std::time::Duration::ZERO, Class::Ticker);
    }
    STRIP_H + 2.0 + list_h + LIST_GAP
}

/// The segmented progress bar: one segment per step with a 2px gap (less when crowded).
fn paint_segments(p: &egui::Painter, bar: Rect, plan: &Plan) {
    let n = plan.items.len();
    if n == 0 || bar.width() < 1.0 {
        return;
    }
    #[allow(clippy::cast_precision_loss)]
    let nf = n as f32;
    let seg_w = |gap: f32| (bar.width() - gap * (nf - 1.0)) / nf;
    let gap = [2.0, 1.0, 0.0]
        .into_iter()
        .find(|g| seg_w(*g) >= 2.0)
        .unwrap_or(0.0);
    let w = seg_w(gap).max(0.5);
    for (k, item) in plan.items.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let x = bar.min.x + k as f32 * (w + gap);
        p.rect_filled(
            Rect::from_min_size(pos2(x, bar.min.y), vec2(w, bar.height())),
            CornerRadius::same(1),
            segment_color(item.status),
        );
    }
}

/// One step of the expanded list. Returns (a spinner turns, a timer ticks): the step in progress
/// spins and its timer ticks only while the session works live, and for at most
/// [`SPIN_LIMIT_MS`] (its end was probably lost after that).
fn item_row(ui: &mut egui::Ui, item: &PlanItem, env: &PlanEnv, fx: &mut FrameCtx) -> (bool, bool) {
    let replay = item.started_seq;
    let sense = if replay.is_some() {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ITEM_H), sense);
    let done = item.status == PlanStatus::Completed;
    // Stroked in when a step completes while on screen (already-done steps show at once). Only
    // a completed step paints its check (below), so a step that is no longer done snaps to 0:
    // stroking out would ask for frames that draw nothing.
    let stroke = crate::motion::animate_unit(
        ui.ctx(),
        fx.clock,
        ui.scope_id().with(("plan_check", &item.id)),
        if done { 1.0 } else { 0.0 },
        if fx.reduce_motion || !done {
            0.0
        } else {
            CHECK_STROKE_S
        },
    );
    if !ui.is_rect_visible(rect) {
        return (false, false);
    }
    let stale = item.status == PlanStatus::InProgress
        && item
            .started_ms
            .is_some_and(|s| env.now_ms.saturating_sub(s) >= SPIN_LIMIT_MS);
    let animate = env.live && !stale;
    let p = ui.painter_at(rect);
    if resp.hovered() && replay.is_some() {
        p.rect_filled(
            rect,
            CornerRadius::same(theme::CHIP_ROUNDING),
            theme::SURFACE_2,
        );
    }
    let cy = rect.center().y;
    let gc = pos2(rect.min.x + 10.0, cy);
    let mut spins = false;
    match item.status {
        PlanStatus::Pending => {
            p.text(
                gc,
                egui::Align2::CENTER_CENTER,
                theme::icon::CIRCLE,
                FontId::proportional(12.0),
                *theme::FAINT_DECOR,
            );
        }
        PlanStatus::InProgress => {
            // A still arc once nothing moves (idle, replay, or long past any plausible end).
            let t = if fx.reduce_motion || !animate {
                0.0
            } else {
                fx.time_s.fract()
            };
            #[allow(clippy::cast_possible_truncation)]
            let t = t as f32;
            let c = if animate { *theme::ACCENT } else { *theme::DIM };
            theme::state_glyph(&p, gc, 5.0, theme::StateGlyph::Spinner { t }, c);
            spins = animate;
        }
        PlanStatus::Completed => paint_check_progress(&p, gc, 5.0, stroke, *theme::OK),
    }

    // Elapsed at the right.
    let elapsed = match (item.status, item.started_ms, item.done_ms) {
        (PlanStatus::Completed, Some(s), Some(d)) => Some(d.saturating_sub(s)),
        (PlanStatus::InProgress, Some(s), _) if !stale => Some(env.now_ms.saturating_sub(s)),
        _ => None,
    };
    let ticks = animate && item.status == PlanStatus::InProgress && elapsed.is_some();
    let mut right = rect.max.x - 4.0;
    if let Some(ms) = elapsed.filter(|ms| *ms >= 1000 && rect.width() >= 160.0) {
        let g = p.text(
            pos2(right, cy),
            egui::Align2::RIGHT_CENTER,
            compact_duration(ms),
            theme::num(11.0),
            *theme::FAINT,
        );
        right = g.min.x - 8.0;
    }
    let x = rect.min.x + 22.0;
    if right - x > 8.0 {
        let (color, strike) = match item.status {
            PlanStatus::InProgress => (*theme::TEXT, Stroke::NONE),
            PlanStatus::Pending => (*theme::DIM, Stroke::NONE),
            PlanStatus::Completed => (*theme::DIM, Stroke::new(1.0, *theme::DIM)),
        };
        let format = TextFormat {
            strikethrough: strike,
            ..TextFormat::simple(theme::small(), color)
        };
        let g = one_line_job(&p, step_text(item).to_owned(), format, right - x);
        p.galley(pos2(x, cy - g.size().y / 2.0), g, color);
    }
    if let Some(seq) = replay {
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &item.content));
        if resp.on_hover_text("Replay from this step").clicked() {
            fx.actions.push(UiAction::ReplayFrom(seq));
        }
    }
    (spins, ticks)
}

/// Paints a check mark of radius `r` at `c`, stroked in up to `t` (0..1) of its length.
fn paint_check_progress(p: &egui::Painter, c: egui::Pos2, r: f32, t: f32, color: Color32) {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return;
    }
    let a = c + vec2(-0.8, 0.0) * r;
    let b = c + vec2(-0.25, 0.55) * r;
    let e = c + vec2(0.85, -0.65) * r;
    let (l1, l2) = ((b - a).length(), (e - b).length());
    let len = t * (l1 + l2);
    let mut pts = vec![a];
    if len <= l1 {
        pts.push(a + (b - a) * (len / l1));
    } else {
        pts.push(b);
        pts.push(b + (e - b) * ((len - l1) / l2));
    }
    p.add(egui::Shape::line(pts, Stroke::new(1.6, color)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(content: &str, status: PlanStatus) -> PlanItem {
        PlanItem {
            id: content.to_owned(),
            content: content.to_owned(),
            active_form: Some(format!("{content}ing")),
            status,
            started_ms: None,
            started_seq: None,
            done_ms: None,
        }
    }

    fn plan(statuses: &[PlanStatus]) -> Plan {
        Plan {
            items: statuses
                .iter()
                .enumerate()
                .map(|(k, s)| item(&format!("step{}", k + 1), *s))
                .collect(),
            updated_ms: 1_000,
        }
    }

    use PlanStatus::{Completed as C, InProgress as I, Pending as P};

    #[test]
    fn captions() {
        let p = plan(&[C, C, I, P, P, P, P]);
        assert_eq!(caption(&p), "Step 3 of 7 · step3ing");
        assert_eq!(compact_caption(&p), "3/7 · step3ing");
        // Nothing in progress: the first pending step, by its content.
        let p = plan(&[C, P, P]);
        assert_eq!(caption(&p), "Step 2 of 3 · step2");
        let p = plan(&[C, C, C, C, C, C, C]);
        assert_eq!(caption(&p), "All 7 steps done");
        assert_eq!(compact_caption(&p), "7/7 done");
        assert_eq!(caption(&plan(&[C])), "The step is done");
        let mut p = plan(&[I]);
        p.items[0].active_form = None;
        assert_eq!(caption(&p), "Step 1 of 1 · step1");
    }

    #[test]
    fn segment_colours_follow_status() {
        assert_eq!(segment_color(C), theme::OK);
        assert_eq!(segment_color(I), theme::ACCENT);
        assert_eq!(segment_color(P), theme::SURFACE_3);
    }

    #[test]
    fn compact_threshold() {
        assert!(is_compact(259.0, 500.0));
        assert!(is_compact(600.0, 119.0));
        assert!(!is_compact(260.0, 120.0));
    }

    #[test]
    fn list_keeps_room_for_the_feed() {
        // A tall panel: the share of the panel caps the list.
        assert!((max_list_height(900.0, 850.0, 110.0) - 405.0).abs() < 0.01);
        // A short one: the feed's reserve does.
        let h = max_list_height(300.0, 260.0, 110.0);
        assert!((h - (260.0 - STRIP_H - 2.0 - LIST_GAP - 110.0)).abs() < 0.01);
        // Whole steps only, and at least two (or the strip alone).
        assert_eq!(list_rows(64, 405.0), 20);
        assert_eq!(list_rows(3, 405.0), 3);
        assert_eq!(list_rows(64, 39.0), 0);
        assert_eq!(list_rows(64, 40.0), 2);
        assert_eq!(list_rows(1, 20.0), 1);
        assert_eq!(list_rows(5, -30.0), 0);
    }

    #[test]
    fn visibility() {
        assert!(!visible(&Plan::default(), 0), "empty plans hide");
        let p = plan(&[C, I]);
        assert!(visible(&p, u64::MAX), "unfinished plans stay");
        let mut p = plan(&[C, C]);
        p.items[1].done_ms = Some(5_000);
        assert!(visible(&p, 5_000 + DONE_FADES_AFTER_MS));
        assert!(
            !visible(&p, 5_001 + DONE_FADES_AFTER_MS),
            "finished long ago"
        );
    }

    /// Draws the strip of `plan` (expanded) once on `ctx` at `now_ms`; returns the frame its
    /// clock wants (when, from the frame's start, and what for) and egui's repaint delay.
    fn draw_strip(
        ctx: &egui::Context,
        plan: &Plan,
        now_ms: u64,
    ) -> (Option<(std::time::Duration, Class)>, std::time::Duration) {
        let start = std::time::Instant::now();
        let mut clock = crate::motion::AnimClock::new(start, now_ms);
        let mut actions = Vec::new();
        let mut state = PlanState {
            expanded: true,
            scrolled_to: None,
        };
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 400.0))),
                ..Default::default()
            },
            |ui| {
                let mut fx = FrameCtx {
                    now_ms,
                    time_s: 0.0,
                    clock: &mut clock,
                    reduce_motion: false,
                    last_event_at: None,
                    density: crate::settings::Density::default(),
                    opacity: 1.0,
                    selected: None,
                    actions: &mut actions,
                };
                let env = PlanEnv {
                    now_ms,
                    live: false,
                    max_list_h: 300.0,
                };
                plan_strip(ui, ui.max_rect(), plan, &mut state, env, &mut fx);
            },
        );
        out.textures_delta.clear();
        let delay = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(std::time::Duration::MAX, |v| v.repaint_delay);
        (
            clock.pending().map(|(at, c)| (at.duration_since(start), c)),
            delay,
        )
    }

    /// Two steps sharing an id (one done, one not) keep separate check strokes: were they to
    /// share one, the done row would restart its stroke and the other snap it back every frame,
    /// asking the clock for frames forever.
    #[test]
    fn repeated_step_ids_do_not_animate_forever() {
        let mut p = plan(&[C, P]);
        p.items[1].id = p.items[0].id.clone();
        let ctx = egui::Context::default();
        for frame in 0..4 {
            let (want, delay) = draw_strip(&ctx, &p, 2_000);
            assert_eq!(
                want, None,
                "frame {frame}: the two checks must not fight over one animation"
            );
            if frame == 3 {
                assert_eq!(delay, std::time::Duration::MAX, "no repaint asked of egui");
            }
        }
    }

    /// A step that is no longer done paints no check, so its stroke snaps to nothing instead
    /// of asking the clock for frames nobody would see.
    #[test]
    fn a_step_undone_wants_no_frames() {
        let ctx = egui::Context::default();
        assert_eq!(draw_strip(&ctx, &plan(&[C, P]), 2_000).0, None);
        assert_eq!(draw_strip(&ctx, &plan(&[P, P]), 2_000).0, None);
        assert_eq!(draw_strip(&ctx, &plan(&[P, P]), 2_000).0, None);
    }

    #[test]
    fn a_finished_plan_wakes_the_ui_when_it_hides() {
        let p = plan(&[C, C]);
        let ctx = egui::Context::default();
        let (want, _) = draw_strip(&ctx, &p, 1_000 + 60_000);
        let (after, class) = want.expect("a wake when the strip hides");
        assert_eq!(class, Class::Afterglow);
        let left = std::time::Duration::from_millis(DONE_FADES_AFTER_MS - 60_000);
        assert!(
            after > left && after < left + std::time::Duration::from_millis(100),
            "{after:?}"
        );
        assert_eq!(draw_strip(&ctx, &plan(&[C, I]), 61_000).0, None);
    }
}
