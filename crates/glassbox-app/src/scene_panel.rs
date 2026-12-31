//! The 3D scene panel: the wgpu viewport, or a static illustration while the scene is empty (so
//! an empty scene costs no GPU work at all).
//!
//! The stage around the viewport says what just happened: a build caption chip for a few seconds
//! after each `scene_apply` batch ("Raising downtown · Built +16 · 24 objects"), a persistent
//! warning chip while the latest batch had ops that were skipped (honesty over polish), and a
//! Fit button in the panel bar once the user has moved the camera. None of it costs GPU work:
//! the 3D image is re-rendered only when the viewport itself needs it.

use std::sync::Arc;
use std::time::Duration;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, CornerRadius, FontId, Galley, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use glassbox_core::event::EventKind;
use glassbox_core::model::Model;
use glassbox_core::normalize::truncate_chars;
use glassbox_core::scene::ApplySummary;
use glassbox_viewport::{Viewport, ViewportOptions};

use crate::app::human_count;
use crate::motion::{self, Class, FrameCtx};
use crate::settings::QualitySetting;
use crate::theme;

/// Cells along each side of the empty-scene grid.
const GRID_CELLS: usize = 8;
/// How long a build caption stays fully visible after its batch landed; then it fades.
const CAPTION_HOLD: Duration = Duration::from_secs(4);
/// A narration (`status_note`) this long before a batch titles the batch's caption.
const NARRATION_WINDOW_MS: u64 = 10_000;
/// Longest narration shown in a caption (characters, before the chip's own truncation).
const MAX_NARRATION_CHARS: usize = 80;
/// Narrower than this, a caption drops its narration rather than show a stub of it.
const MIN_NARRATION_W: f32 = 60.0;
/// Skipped-op messages listed in the warning chip's tooltip; the rest are counted.
const MAX_LISTED_ERRORS: usize = 12;
/// Longest skipped-op message listed in the tooltip (characters).
const MAX_ERROR_CHARS: usize = 160;
/// Height of the caption and warning chips.
pub(crate) const STAGE_CHIP_H: f32 = 24.0;
/// Horizontal padding inside a stage chip.
const CHIP_PAD_X: f32 = 8.0;
/// Width of a stage chip's glyph, and the gap after it.
const CHIP_GLYPH_W: f32 = 14.0;
const CHIP_GLYPH_GAP: f32 = 6.0;
/// Stages shorter than this show the warning chip as a glyph and a count only.
const COMPACT_STAGE_H: f32 = 160.0;
/// The viewport draws its axis gizmo in the bottom-left corner of views at least this large.
const GIZMO_MIN: f32 = 80.0;
/// Distance from the viewport's left edge to the right of the axis gizmo (plus a gap).
const GIZMO_CLEAR_X: f32 = 72.0;
/// Distance from the viewport's bottom edge to the axis gizmo's centre.
const GIZMO_CENTER_Y: f32 = 34.0;

/// The panel's memory between frames (kept in egui's temporary data, so the app holds no state
/// for it).
#[derive(Clone, Debug, Default)]
struct StageState {
    /// `last_seq` of the drawn model when it was last scanned for scene batches.
    scanned_seq: u64,
    /// Sequence number of the newest `Scene` event found.
    scene_seq: Option<u64>,
    /// The caption on show, if any.
    caption: Option<Caption>,
    /// The user orbited, panned or zoomed since the view was last fitted: the bar offers Fit.
    camera_moved: bool,
    /// The frames the stage asked for during its last draw (for tests).
    #[cfg(test)]
    wakes: Vec<(Duration, Class)>,
}

/// A build caption and when its batch landed.
#[derive(Clone, Debug, PartialEq)]
struct Caption {
    /// The whole caption, narration first (also its accessible label).
    text: String,
    /// The narration that introduced the batch, if any (first line, bounded).
    narration: Option<String>,
    /// What the batch did: "Built +8 · updated 2".
    counts: String,
    /// The scene's size after it: "39 objects".
    total: String,
    /// When the stage first saw the batch (local wall clock, ms).
    at_ms: u64,
}

impl Caption {
    /// The caption for a batch: "Built +8 · updated 2 · 39 objects", after the narration that
    /// introduced it when there is one ("Raising downtown · Built +8 · …").
    fn new(s: &ApplySummary, narration: Option<&str>, at_ms: u64) -> Caption {
        let mut parts = Vec::new();
        if s.added > 0 {
            parts.push(format!("built +{}", human_count(s.added as u64)));
        }
        if s.updated > 0 {
            parts.push(format!("updated {}", human_count(s.updated as u64)));
        }
        if s.removed > 0 {
            parts.push(format!("removed {}", human_count(s.removed as u64)));
        }
        if parts.is_empty() {
            parts.push(if s.errors.is_empty() {
                "scene updated".to_owned()
            } else {
                "no changes".to_owned()
            });
        }
        let counts = capitalize(&parts.join(" \u{b7} "));
        let total = if s.total_objects == 1 {
            "1 object".to_owned()
        } else {
            format!("{} objects", human_count(s.total_objects as u64))
        };
        let narration = narration
            .and_then(|n| n.lines().map(str::trim).find(|l| !l.is_empty()))
            .map(|n| truncate_chars(n, MAX_NARRATION_CHARS));
        let text = match &narration {
            Some(n) => format!("{n} \u{b7} {counts} \u{b7} {total}"),
            None => format!("{counts} \u{b7} {total}"),
        };
        Caption {
            text,
            narration,
            counts,
            total,
            at_ms,
        }
    }
}

/// The stage's memory in egui's temporary data (one per view).
fn stage_id(ui: &egui::Ui) -> egui::Id {
    crate::view::scope(ui).with("glassbox_scene_stage")
}

/// Where tests read the frames the last drawn stage asked for.
#[cfg(test)]
fn test_wakes_id() -> egui::Id {
    egui::Id::unique("glassbox_scene_stage_test_wakes")
}

/// Draws the scene panel into `content` and its object count (and the Fit button) into the
/// slot's title `bar`. `animate` is false while replaying (no build-out animations, no captions).
#[allow(clippy::too_many_arguments)]
pub fn ui(
    viewport: &mut Option<Viewport>,
    quality: QualitySetting,
    see_through: bool,
    ui: &mut egui::Ui,
    content: Rect,
    bar: Rect,
    view: &Model,
    animate: bool,
    fx: &mut FrameCtx,
) {
    let id = stage_id(ui);
    let mut st = ui
        .ctx()
        .data_mut(|d| std::mem::take(d.get_temp_mut_or_default::<StageState>(id)));
    #[cfg(test)]
    st.wakes.clear();
    let arrived_ago = fx
        .last_event_at
        .map(|t| fx.clock.now().saturating_duration_since(t));
    track_batches(&mut st, view, animate, fx.now_ms, arrived_ago);
    let fit = stage(
        viewport,
        quality,
        see_through,
        ui,
        content,
        view,
        animate,
        fx,
        &mut st,
    );
    let n = view.scene().len();
    if n > 0 {
        let right_x = object_count(ui, bar, n);
        if fit
            && let Some(vp) = viewport.as_mut()
            && fit_button(ui, bar, right_x)
        {
            vp.reset_camera();
            st.camera_moved = false;
            // The viewport eases to the new framing from the next frame on.
            want(fx, &mut st, Duration::ZERO, Class::Arrival);
        }
    }
    #[cfg(test)]
    let wakes = st.wakes.clone();
    ui.ctx().data_mut(|d| {
        d.insert_temp(id, st);
        #[cfg(test)]
        d.insert_temp(test_wakes_id(), wakes);
    });
}

/// Asks the frame clock for a frame `d` from now (and, in tests, notes it).
#[cfg_attr(not(test), allow(unused_variables))]
fn want(fx: &mut FrameCtx, st: &mut StageState, d: Duration, class: Class) {
    fx.clock.want_in(d, class);
    #[cfg(test)]
    st.wakes.push((d, class));
}

/// The frames the scene stage asked for during its last draw.
#[cfg(test)]
pub(crate) fn test_stage_wakes(ctx: &egui::Context) -> Vec<(Duration, Class)> {
    ctx.data(|d| {
        d.get_temp::<Vec<(Duration, Class)>>(test_wakes_id())
            .unwrap_or_default()
    })
}

/// Draws the panel content; returns whether the bar should offer Fit.
#[allow(clippy::too_many_arguments)]
fn stage(
    viewport: &mut Option<Viewport>,
    quality: QualitySetting,
    see_through: bool,
    ui: &mut egui::Ui,
    content: Rect,
    view: &Model,
    animate: bool,
    fx: &mut FrameCtx,
    st: &mut StageState,
) -> bool {
    // Inset so the 3D image keeps the card's rounded bottom corners visible.
    let inner = Rect::from_min_max(content.min + vec2(1.0, 0.0), content.max - vec2(1.0, 1.0));
    if inner.width() < 8.0 || inner.height() < 8.0 {
        return false;
    }
    let painter = ui.painter_at(content);
    let Some(vp) = viewport else {
        theme::empty_state(
            &painter,
            content,
            theme::icon::CUBE,
            "3D view unavailable",
            "The graphics device could not be used for 3D rendering.",
        );
        return false;
    };
    let clip = inner.intersect(ui.clip_rect());
    let summary = view.last_scene_summary();
    if view.scene().is_empty() {
        // No objects: skip the viewport entirely (no render pass, no GPU work).
        st.camera_moved = false;
        st.caption = None;
        empty_grid(&painter.with_clip_rect(clip), inner);
        // A batch whose every op was skipped leaves the stage empty: the warning chip says so,
        // and the card moves down out of its way.
        let mut area = inner;
        if summary.is_some_and(|s| !s.errors.is_empty()) {
            area.min.y += STAGE_CHIP_H + 2.0 * theme::GAP;
        }
        let card = Rect::from_center_size(
            area.center(),
            vec2(area.width().min(320.0), area.height().min(110.0)),
        );
        if card.width() > 120.0 && card.height() > 60.0 {
            painter.rect_filled(
                card,
                CornerRadius::same(10),
                theme::with_opacity(theme::PANEL, 0.86),
            );
        }
        if card.height() > 0.0 {
            theme::empty_state(
                &painter,
                card,
                theme::icon::CUBE,
                "No 3D scene yet",
                "Claude builds here with the scene_apply tool. Pictures from Blender show here too.",
            );
        }
        skipped_chip(ui, inner, summary, fx.opacity);
        return false;
    }
    let bg = *theme::SCENE_BG;
    let opts = ViewportOptions {
        quality: quality.to_viewport(),
        now_ms: fx.now_ms,
        // Reduce Motion: objects appear settled, without the build-out.
        animate: animate && !fx.reduce_motion,
        show_grid: view.scene().grid().visible,
        transparent_background: see_through,
        background_srgb: [bg.r(), bg.g(), bg.b()],
    };
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    child.set_clip_rect(clip);
    let resp = vp.ui(&mut child, view.scene(), &opts);
    if resp.needs_repaint {
        want(fx, st, Duration::ZERO, Class::Arrival);
    }
    if resp.user_moved_camera {
        st.camera_moved = true;
    }
    if resp.fit_requested {
        // A double-click or F / Home fitted the view itself: nothing left for Fit to do.
        st.camera_moved = false;
    }
    // Hovering an object: the viewport itself shows its id as a tooltip at the pointer.

    let gizmo = inner.width() >= GIZMO_MIN && inner.height() >= GIZMO_MIN;
    if let Some(c) = st.caption.clone() {
        let age = Duration::from_millis(fx.now_ms.saturating_sub(c.at_ms));
        let fade = if fx.reduce_motion {
            motion::FAST
        } else {
            motion::SLOW
        };
        let (alpha, wake) = caption_phase(age, fade);
        match wake {
            Some(w) => want(fx, st, w, Class::Afterglow),
            None => st.caption = None,
        }
        if alpha > 0.0 {
            caption_chip(ui, inner, gizmo, &c, alpha, fx.opacity);
        }
    }
    skipped_chip(ui, inner, summary, fx.opacity);
    st.camera_moved
}

/// Notices a new `scene_apply` batch in `model` and, live (`animate`) and fresh, starts its
/// caption. Scans only the events added since the last frame (the whole log after a replay
/// scrubbed backwards or a clear). `arrived_ago` is how long ago the app last received an event.
///
/// A batch is fresh when events arrived moments ago and the batch is among the newest of them
/// (by the producer's own clock, so a producer whose clock is off still gets captions).
fn track_batches(
    st: &mut StageState,
    model: &Model,
    animate: bool,
    now_ms: u64,
    arrived_ago: Option<Duration>,
) {
    if !animate {
        // Replaying: no captions, not even one that was on show when replay began.
        st.caption = None;
    }
    let last = model.last_seq();
    if last == st.scanned_seq {
        return;
    }
    let after = (last > st.scanned_seq).then_some(st.scanned_seq);
    st.scanned_seq = last;
    let newest = model
        .events()
        .iter()
        .rev()
        .take_while(|e| after.is_none_or(|a| e.seq > a))
        .find(|e| matches!(e.kind, EventKind::Scene { .. }))
        .map(|e| (e.seq, e.ts_ms));
    let Some((seq, ts)) = newest else {
        if after.is_none() {
            // Rescanned from scratch and found no batch at all.
            st.scene_seq = None;
            st.caption = None;
        }
        return;
    };
    if st.scene_seq == Some(seq) {
        return;
    }
    st.scene_seq = Some(seq);
    // Only a batch that landed moments ago gets a caption (not one found in an old log, or when
    // the panel is shown again later).
    let hold = duration_ms(CAPTION_HOLD);
    let latest_ts = model.events().back().map_or(ts, |e| e.ts_ms);
    let fresh =
        arrived_ago.is_some_and(|d| d < CAPTION_HOLD) && latest_ts.saturating_sub(ts) < hold;
    st.caption = match model.last_scene_summary() {
        Some(s) if animate && fresh && !model.scene().is_empty() => {
            Some(Caption::new(s, narration_before(model, ts), now_ms))
        }
        _ => None,
    };
}

/// The latest successful narration (`status_note`) that started within
/// [`NARRATION_WINDOW_MS`] before `ts_ms`.
fn narration_before(model: &Model, ts_ms: u64) -> Option<&str> {
    model
        .tool_calls()
        .iter()
        .rev()
        // Calls are kept in start order: everything older than the window is out of it too.
        .take_while(|t| t.started_ms.saturating_add(NARRATION_WINDOW_MS) >= ts_ms)
        .filter(|t| t.started_ms <= ts_ms)
        .filter(|t| t.ok != Some(false) && !t.summary.trim().is_empty())
        .find(|t| crate::activity::tool_look(&t.tool).narration)
        .map(|t| t.summary.as_str())
}

/// `s` with its first character upper-cased.
fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// How many of the batch's problems skipped an op, and how many only adjusted one.
fn problem_counts(s: &ApplySummary) -> (usize, usize) {
    let adjusted = s.adjusted.min(s.errors.len());
    (s.errors.len() - adjusted, adjusted)
}

/// The warning chip's text ("2 ops skipped", "4 skipped · 2 adjusted"), or `None` when the batch
/// applied cleanly.
fn skipped_text(s: &ApplySummary) -> Option<String> {
    match problem_counts(s) {
        (0, 0) => None,
        (skipped, 0) => Some(format!("{} skipped", plural_ops(skipped))),
        (0, adjusted) => Some(format!("{} adjusted", plural_ops(adjusted))),
        (skipped, adjusted) => Some(format!(
            "{} skipped \u{b7} {} adjusted",
            human_count(skipped as u64),
            human_count(adjusted as u64)
        )),
    }
}

/// The first line of the warning chip's tooltip.
fn skipped_heading(s: &ApplySummary) -> String {
    match problem_counts(s) {
        (skipped, 0) => format!(
            "The last scene_apply batch skipped {}:",
            plural_ops(skipped)
        ),
        (0, adjusted) => format!(
            "The last scene_apply batch applied {} with a fallback:",
            plural_ops(adjusted)
        ),
        (skipped, adjusted) => format!(
            "The last scene_apply batch skipped {} and applied {} with a fallback:",
            plural_ops(skipped),
            human_count(adjusted as u64)
        ),
    }
}

/// A caption's opacity `age` after its batch landed, and how long until it next needs a frame
/// (`None`: gone, no more frames). Fully visible for [`CAPTION_HOLD`], then fades over `fade`.
fn caption_phase(age: Duration, fade: Duration) -> (f32, Option<Duration>) {
    if age < CAPTION_HOLD {
        return (1.0, Some(CAPTION_HOLD - age));
    }
    let fading = age - CAPTION_HOLD;
    if fading < fade {
        let t = fading.as_secs_f32() / fade.as_secs_f32().max(f32::EPSILON);
        return (1.0 - motion::standard(t), Some(Duration::ZERO));
    }
    (0.0, None)
}

/// `d` in whole milliseconds (saturating).
fn duration_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Lays out `text` on one line in `font`, cut with `…` to `max_w`.
pub(crate) fn fit_line(
    painter: &egui::Painter,
    text: String,
    font: FontId,
    color: Color32,
    max_w: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text, TextFormat::simple(font, color));
    job.wrap = TextWrapping {
        max_width: max_w.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('\u{2026}'),
    };
    painter.layout_job(job)
}

/// Room for text in a stage chip at most `max_w` wide, or `None` when there is too little.
pub(crate) fn chip_text_max(max_w: f32) -> Option<f32> {
    let w = max_w - 2.0 * CHIP_PAD_X - CHIP_GLYPH_W - CHIP_GLYPH_GAP;
    (w >= 12.0).then_some(w)
}

/// Paints a stage chip at `pos` (left-centre): `glyph` in `accent`, then the `texts` side by
/// side, on a raised surface. Returns its rect.
pub(crate) fn stage_chip(
    painter: &egui::Painter,
    pos: egui::Pos2,
    glyph: &str,
    accent: Color32,
    texts: &[Arc<Galley>],
    fill: Color32,
    alpha: f32,
) -> Rect {
    let text_w: f32 = texts.iter().map(|g| g.size().x).sum();
    let w = 2.0 * CHIP_PAD_X + CHIP_GLYPH_W + CHIP_GLYPH_GAP + text_w;
    let r = Rect::from_min_size(
        pos2(pos.x, pos.y - STAGE_CHIP_H / 2.0),
        vec2(w, STAGE_CHIP_H),
    );
    let radius = CornerRadius::same(theme::CONTROL_ROUNDING);
    let mut shadow = *theme::ELEV_RAISED;
    shadow.color = theme::with_opacity(shadow.color, alpha);
    painter.add(shadow.as_shape(r, radius));
    painter.rect_filled(r, radius, theme::with_opacity(fill, alpha));
    painter.rect_stroke(
        r,
        radius,
        Stroke::new(1.0, theme::with_opacity(theme::tint(accent, 0.35), alpha)),
        StrokeKind::Inside,
    );
    painter.text(
        pos2(r.min.x + CHIP_PAD_X + CHIP_GLYPH_W / 2.0, r.center().y),
        egui::Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(13.0),
        theme::with_opacity(accent, alpha),
    );
    let mut x = r.min.x + CHIP_PAD_X + CHIP_GLYPH_W + CHIP_GLYPH_GAP;
    for g in texts {
        let size = g.size();
        painter.galley(
            pos2(x, r.center().y - size.y / 2.0),
            Arc::clone(g),
            *theme::TEXT,
        );
        x += size.x;
    }
    r
}

/// The caption's text laid out to fit `max_w`: the whole caption when it fits; else the
/// narration cut with `…` before the counts (dropping the object count, which the panel bar
/// shows); else the counts alone.
fn caption_galleys(
    painter: &egui::Painter,
    c: &Caption,
    max_w: f32,
    color: Color32,
) -> Vec<Arc<Galley>> {
    let line = |text: String, w: f32| fit_line(painter, text, theme::small(), color, w);
    let full = line(c.text.clone(), max_w);
    if !full.elided {
        return vec![full];
    }
    if let Some(n) = &c.narration {
        let tail = line(format!(" \u{b7} {}", c.counts), max_w);
        let room = max_w - tail.size().x;
        if !tail.elided && room >= MIN_NARRATION_W {
            return vec![line(n.clone(), room), tail];
        }
    }
    let counts = line(format!("{} \u{b7} {}", c.counts, c.total), max_w);
    if !counts.elided {
        return vec![counts];
    }
    vec![line(c.counts.clone(), max_w)]
}

/// The build caption, bottom-left (right of the axis gizmo when the viewport draws one).
fn caption_chip(ui: &egui::Ui, inner: Rect, gizmo: bool, c: &Caption, alpha: f32, opacity: f32) {
    let (x, cy) = if gizmo {
        (inner.min.x + GIZMO_CLEAR_X, inner.max.y - GIZMO_CENTER_Y)
    } else {
        (
            inner.min.x + theme::GAP,
            inner.max.y - theme::GAP - STAGE_CHIP_H / 2.0,
        )
    };
    if cy - STAGE_CHIP_H / 2.0 < inner.min.y {
        return;
    }
    let Some(text_max) = chip_text_max(inner.max.x - theme::GAP - x) else {
        return;
    };
    let painter = ui.painter_at(inner);
    let fg = theme::with_opacity(theme::TEXT, alpha);
    let texts = caption_galleys(&painter, c, text_max, fg);
    let fill = theme::with_opacity(theme::SURFACE_2, 0.9 * opacity.max(0.6));
    let r = stage_chip(
        &painter,
        pos2(x, cy),
        theme::icon::CUBE,
        *theme::SCENE,
        &texts,
        fill,
        alpha,
    );
    let resp = ui.interact(
        r,
        crate::view::scope(ui).with("glassbox_scene_caption"),
        Sense::hover(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &c.text));
}

/// The persistent warning chip (top-left) while the latest batch had ops skipped or adjusted,
/// listing them in its tooltip. On a short stage it shows only a glyph and the count.
fn skipped_chip(ui: &egui::Ui, inner: Rect, summary: Option<&ApplySummary>, opacity: f32) {
    let Some(s) = summary else { return };
    let Some(text) = skipped_text(s) else { return };
    let top = inner.min.y + theme::GAP;
    if top + STAGE_CHIP_H > inner.max.y {
        return;
    }
    let Some(text_max) = chip_text_max(inner.width() - 2.0 * theme::GAP) else {
        return;
    };
    let painter = ui.painter_at(inner);
    let shown = if inner.height() < COMPACT_STAGE_H {
        human_count(s.errors.len() as u64)
    } else {
        text.clone()
    };
    let galley = fit_line(&painter, shown, theme::small(), *theme::TEXT, text_max);
    let fill = theme::lerp_color(
        theme::with_opacity(theme::SURFACE_2, 0.94 * opacity.max(0.6)),
        theme::WARN,
        theme::TINT_CHIP,
    );
    let r = stage_chip(
        &painter,
        pos2(inner.min.x + theme::GAP, top + STAGE_CHIP_H / 2.0),
        theme::icon::WARNING,
        *theme::WARN,
        &[galley],
        fill,
        1.0,
    );
    let resp = ui.interact(
        r,
        crate::view::scope(ui).with("glassbox_scene_ops_skipped"),
        Sense::hover(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
    // The tooltip is the chip's whole point; the response itself is not needed.
    let _ = resp.on_hover_ui(|ui| {
        ui.set_max_width(420.0);
        ui.label(egui::RichText::new(skipped_heading(s)).color(theme::TEXT));
        for e in s.errors.iter().take(MAX_LISTED_ERRORS) {
            ui.label(
                egui::RichText::new(truncate_chars(e, MAX_ERROR_CHARS))
                    .font(theme::small())
                    .color(theme::DIM),
            );
        }
        let more = s.errors.len().saturating_sub(MAX_LISTED_ERRORS);
        if more > 0 {
            ui.label(
                egui::RichText::new(format!("\u{2026} and {} more", human_count(more as u64)))
                    .font(theme::small())
                    .color(theme::FAINT),
            );
        }
    });
}

/// "1 op" / "N ops".
fn plural_ops(n: usize) -> String {
    if n == 1 {
        "1 op".to_owned()
    } else {
        format!("{} ops", human_count(n as u64))
    }
}

/// Paints the object count right-aligned in the bar (the number in mono so it never jitters);
/// returns the x where controls left of it may end.
fn object_count(ui: &egui::Ui, bar: Rect, n: usize) -> f32 {
    if bar.width() < 30.0 {
        return bar.max.x;
    }
    let painter = ui.painter_at(bar);
    let mut job = LayoutJob::default();
    job.append(
        &human_count(n as u64),
        0.0,
        TextFormat::simple(theme::num(11.0), *theme::FAINT),
    );
    job.append(
        if n == 1 { "object" } else { "objects" },
        4.0,
        TextFormat::simple(theme::caption(), *theme::FAINT),
    );
    let g = painter.layout_job(job);
    let w = g.size().x;
    if bar.max.x - w < bar.min.x {
        return bar.max.x;
    }
    painter.galley(
        pos2(bar.max.x - w, bar.center().y - g.size().y / 2.0),
        g,
        *theme::FAINT,
    );
    bar.max.x - w - 10.0
}

/// The Fit button left of `right_x` in the bar; returns whether it was clicked.
fn fit_button(ui: &mut egui::Ui, bar: Rect, right_x: f32) -> bool {
    let size = vec2(theme::CONTROL_H + 2.0, theme::CONTROL_H.min(bar.height()));
    if right_x - size.x < bar.min.x || size.y < 16.0 {
        return false;
    }
    let r = Rect::from_min_size(pos2(right_x - size.x, bar.center().y - size.y / 2.0), size);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
    theme::icon_button(
        &mut child,
        theme::icon::CORNERS_IN,
        false,
        true,
        "Fit the scene in view",
    )
    .clicked()
}

/// A static isometric floor grid filling `area`: the stage the 3D scene will be built on.
fn empty_grid(painter: &egui::Painter, area: Rect) {
    // Rhombus half-diagonals: 2:1 isometric (30°), as large as fits with a margin.
    let half_w = (area.width() * 0.42).min(area.height() * 0.4 / 0.577_35);
    let half_h = half_w * 0.577_35;
    if half_w < 40.0 {
        return;
    }
    let c = area.center();
    let top = c - vec2(0.0, half_h);
    // Unit steps along the two grid axes (towards the right and the left corner).
    #[allow(clippy::cast_precision_loss)]
    let cells = GRID_CELLS as f32;
    let u = vec2(half_w, half_h) / cells;
    let v = vec2(-half_w, half_h) / cells;
    let line = Stroke::new(1.0, theme::FAINT_DECOR.gamma_multiply(0.28));
    let edge = Stroke::new(1.0, theme::FAINT_DECOR.gamma_multiply(0.5));
    for i in 0..=GRID_CELLS {
        #[allow(clippy::cast_precision_loss)]
        let f = i as f32;
        let stroke = if i == 0 || i == GRID_CELLS {
            edge
        } else {
            line
        };
        painter.line_segment([top + u * f, top + u * f + v * cells], stroke);
        painter.line_segment([top + v * f, top + v * f + u * cells], stroke);
    }
}

#[cfg(test)]
mod tests {
    use glassbox_core::event::{Event, Origin, SessionKey};
    use glassbox_core::scene::SceneOp;
    use serde_json::json;

    use super::*;

    fn summary(added: usize, updated: usize, removed: usize, total: usize) -> ApplySummary {
        ApplySummary {
            added,
            updated,
            removed,
            total_objects: total,
            errors: Vec::new(),
            adjusted: 0,
        }
    }

    fn caption_text(s: &ApplySummary, narration: Option<&str>) -> String {
        Caption::new(s, narration, 0).text
    }

    /// Arrival of the latest event, moments ago.
    const JUST_NOW: Option<Duration> = Some(Duration::from_millis(5));

    #[test]
    fn caption_text_from_summary_and_narration() {
        let s = summary(8, 2, 0, 39);
        assert_eq!(
            caption_text(&s, None),
            "Built +8 \u{b7} updated 2 \u{b7} 39 objects"
        );
        assert_eq!(
            caption_text(&s, Some("City block complete: 32 buildings")),
            "City block complete: 32 buildings \u{b7} Built +8 \u{b7} updated 2 \u{b7} 39 objects"
        );
        assert_eq!(
            caption_text(&summary(0, 1, 3, 1), None),
            "Updated 1 \u{b7} removed 3 \u{b7} 1 object"
        );
        assert_eq!(
            caption_text(&summary(0, 0, 0, 12), None),
            "Scene updated \u{b7} 12 objects",
            "a lights- or camera-only batch"
        );
        let mut failed = summary(0, 0, 0, 0);
        failed.errors.push("update: unknown id 'x'".into());
        assert_eq!(caption_text(&failed, None), "No changes \u{b7} 0 objects");
        assert_eq!(
            caption_text(&summary(1_500, 0, 0, 2_000), None),
            "Built +1.5k \u{b7} 2.0k objects"
        );
        // Narration: first non-blank line only, bounded, UTF-8 safe.
        let long = format!("\n  {}\nsecond line", "建".repeat(200));
        let t = caption_text(&summary(1, 0, 0, 1), Some(&long));
        assert!(t.starts_with(&"建".repeat(MAX_NARRATION_CHARS)), "{t}");
        assert!(t.contains("\u{2026} \u{b7} Built +1") && !t.contains("second"));
        assert_eq!(
            caption_text(&summary(1, 0, 0, 1), Some("   ")),
            "Built +1 \u{b7} 1 object",
            "blank narration is ignored"
        );
    }

    #[test]
    fn caption_parts_for_narrow_stages() {
        let c = Caption::new(&summary(14, 0, 0, 35), Some("Adding the district"), 7);
        assert_eq!(c.narration.as_deref(), Some("Adding the district"));
        assert_eq!(
            (c.counts.as_str(), c.total.as_str()),
            ("Built +14", "35 objects")
        );
        assert_eq!(c.at_ms, 7);
        let c = Caption::new(&summary(0, 2, 1, 1), None, 0);
        assert_eq!(c.narration, None);
        assert_eq!(
            (c.counts.as_str(), c.total.as_str()),
            ("Updated 2 \u{b7} removed 1", "1 object")
        );
    }

    #[test]
    fn skipped_chip_only_with_errors() {
        let mut s = summary(3, 0, 0, 3);
        assert_eq!(skipped_text(&s), None);
        s.errors.push("update: unknown id 'a'".into());
        assert_eq!(skipped_text(&s).as_deref(), Some("1 op skipped"));
        assert_eq!(
            skipped_heading(&s),
            "The last scene_apply batch skipped 1 op:"
        );
        s.errors.push("remove: unknown id 'b'".into());
        assert_eq!(skipped_text(&s).as_deref(), Some("2 ops skipped"));
        // Ops that applied with a fallback are not counted as skipped.
        s.errors
            .push("unknown colour 'x'; kept previous colour".into());
        s.adjusted = 1;
        assert_eq!(
            skipped_text(&s).as_deref(),
            Some("2 skipped \u{b7} 1 adjusted")
        );
        assert_eq!(
            skipped_heading(&s),
            "The last scene_apply batch skipped 2 ops and applied 1 with a fallback:"
        );
        let mut s = summary(1, 0, 0, 1);
        s.errors
            .push("unknown colour 'x'; kept previous colour".into());
        s.adjusted = 1;
        assert_eq!(skipped_text(&s).as_deref(), Some("1 op adjusted"));
        // A count larger than the list never underflows.
        s.adjusted = 9;
        assert_eq!(skipped_text(&s).as_deref(), Some("1 op adjusted"));
    }

    #[test]
    fn core_reports_adjusted_ops_apart_from_skipped_ones() {
        let mut m = Model::new(100);
        scene(
            &mut m,
            1_000,
            json!([
                {"op": "add", "id": "a", "shape": {"kind": "box", "size": [1, 1, 1]}, "color": "not-a-colour"},
                {"op": "update", "id": "ghost", "color": "red"}
            ]),
        );
        let s = m.last_scene_summary().expect("applied");
        assert_eq!(s.added, 1);
        assert_eq!(
            skipped_text(s).as_deref(),
            Some("1 skipped \u{b7} 1 adjusted")
        );
    }

    #[test]
    fn caption_holds_then_fades_then_stops_waking() {
        let fade = motion::SLOW;
        assert_eq!(
            caption_phase(Duration::ZERO, fade),
            (1.0, Some(CAPTION_HOLD))
        );
        // Holding: one wake, at the start of the fade (no frames in between).
        let (a, wake) = caption_phase(Duration::from_secs(1), fade);
        assert!((a - 1.0).abs() < f32::EPSILON);
        assert_eq!(wake, Some(Duration::from_secs(3)));
        // Fading: a frame each time (the clock caps them to the afterglow rate).
        let (a, wake) = caption_phase(CAPTION_HOLD + fade / 2, fade);
        assert!(a > 0.0 && a < 1.0, "{a}");
        assert_eq!(wake, Some(Duration::ZERO));
        // Gone: no more frames.
        assert_eq!(caption_phase(CAPTION_HOLD + fade, fade), (0.0, None));
        assert_eq!(caption_phase(Duration::from_secs(5), fade), (0.0, None));
        // Reduce Motion fades faster; a zero fade ends at once.
        assert_eq!(
            caption_phase(CAPTION_HOLD + motion::FAST, motion::FAST),
            (0.0, None)
        );
        assert_eq!(caption_phase(CAPTION_HOLD, Duration::ZERO), (0.0, None));
    }

    fn push(m: &mut Model, ts: u64, kind: EventKind) {
        m.push(Event::new(ts, Origin::Demo, SessionKey::new("s"), kind));
    }

    fn call(m: &mut Model, ts: u64, id: &str, tool: &str, summary: &str) {
        push(
            m,
            ts,
            EventKind::ToolStart {
                id: id.into(),
                tool: tool.into(),
                summary: summary.into(),
                input: json!({}),
            },
        );
        push(
            m,
            ts + 1,
            EventKind::ToolEnd {
                id: id.into(),
                tool: tool.into(),
                ok: true,
                output_preview: String::new(),
                duration_ms: Some(1),
                detail: None,
            },
        );
    }

    fn scene(m: &mut Model, ts: u64, ops: serde_json::Value) {
        let ops: Vec<SceneOp> = serde_json::from_value(ops).expect("ops");
        push(m, ts, EventKind::Scene { ops });
    }

    fn add(id: &str) -> serde_json::Value {
        json!({"op": "add", "id": id, "shape": {"kind": "box", "size": [1, 1, 1]}})
    }

    #[test]
    fn narration_within_ten_seconds_titles_the_caption() {
        let t0 = 1_700_000_000_000;
        let mut m = Model::new(1000);
        call(
            &mut m,
            t0,
            "n1",
            "status_note",
            "Laying out the street grid",
        );
        call(&mut m, t0 + 100, "r1", "Read", "src/main.rs");
        scene(&mut m, t0 + 200, json!([add("a"), add("b")]));
        let mut st = StageState::default();
        track_batches(&mut st, &m, true, t0 + 300, JUST_NOW);
        assert_eq!(
            st.caption.as_ref().map(|c| c.text.as_str()),
            Some("Laying out the street grid \u{b7} Built +2 \u{b7} 2 objects")
        );
        // Unchanged model: nothing rescanned, the caption stays.
        let before = st.caption.clone();
        track_batches(&mut st, &m, true, t0 + 400, JUST_NOW);
        assert_eq!(st.caption, before);

        // A note more than 10 s before the next batch does not title it; the MCP-prefixed name
        // counts as narration too.
        call(
            &mut m,
            t0 + 1_000,
            "n2",
            "mcp__glassbox__status_note",
            "Old note",
        );
        scene(
            &mut m,
            t0 + 12_000,
            json!([{"op": "update", "id": "a", "color": "red"}]),
        );
        track_batches(&mut st, &m, true, t0 + 12_100, JUST_NOW);
        assert_eq!(
            st.caption.as_ref().map(|c| c.text.as_str()),
            Some("Updated 1 \u{b7} 2 objects")
        );
        call(
            &mut m,
            t0 + 12_500,
            "n3",
            "mcp__glassbox__status_note",
            "Fresh note",
        );
        scene(&mut m, t0 + 13_000, json!([add("c")]));
        track_batches(&mut st, &m, true, t0 + 13_000, JUST_NOW);
        assert_eq!(
            st.caption.as_ref().map(|c| c.text.as_str()),
            Some("Fresh note \u{b7} Built +1 \u{b7} 3 objects")
        );
    }

    #[test]
    fn captions_only_for_fresh_live_batches() {
        let t0 = 1_700_000_000_000;
        let mut m = Model::new(1000);
        scene(&mut m, t0, json!([add("a")]));
        // Seen long after it arrived (an old log, or a panel shown later): no caption.
        let mut st = StageState::default();
        track_batches(
            &mut st,
            &m,
            true,
            t0 + 60_000,
            Some(Duration::from_secs(60)),
        );
        assert_eq!(st.caption, None);
        assert!(st.scene_seq.is_some());
        let mut st = StageState::default();
        track_batches(&mut st, &m, true, t0 + 60_000, None);
        assert_eq!(st.caption, None, "nothing ever arrived live");
        // Replaying: no caption either.
        let mut st = StageState::default();
        track_batches(&mut st, &m, false, t0 + 10, JUST_NOW);
        assert_eq!(st.caption, None);
        // Live and fresh; the caption's clock is the stage's own.
        let mut st = StageState::default();
        track_batches(&mut st, &m, true, t0 + 10, JUST_NOW);
        assert_eq!(st.caption.as_ref().map(|c| c.at_ms), Some(t0 + 10));
        // Other events do not restart it.
        push(&mut m, t0 + 20, EventKind::UserPrompt { text: "hi".into() });
        let before = st.caption.clone();
        track_batches(&mut st, &m, true, t0 + 30, JUST_NOW);
        assert_eq!(st.caption, before);
        // Replay entered at the newest event (same last_seq): the caption goes at once.
        track_batches(&mut st, &m, false, t0 + 40, JUST_NOW);
        assert_eq!(st.caption, None, "no caption while replaying");
        // A clear (or a replay before the first batch) forgets the batch.
        m.clear();
        track_batches(&mut st, &m, true, t0 + 50, JUST_NOW);
        assert_eq!((st.caption.clone(), st.scene_seq), (None, None));
    }

    #[test]
    fn freshness_does_not_trust_the_producer_clock() {
        // The producer's clock runs a minute behind ours: the batch just arrived all the same.
        let t0 = 1_700_000_000_000;
        let mut m = Model::new(1000);
        scene(&mut m, t0 - 60_000, json!([add("a")]));
        let mut st = StageState::default();
        track_batches(&mut st, &m, true, t0, JUST_NOW);
        assert!(
            st.caption.is_some(),
            "a skewed producer still gets captions"
        );
        // A batch well before the newest event (by the producer's clock) is old news.
        scene(&mut m, t0 - 50_000, json!([add("b")]));
        push(
            &mut m,
            t0 - 40_000,
            EventKind::UserPrompt { text: "hi".into() },
        );
        let mut st = StageState::default();
        track_batches(&mut st, &m, true, t0, JUST_NOW);
        assert_eq!(st.caption, None);
    }

    #[test]
    fn narration_lookup_stops_at_the_window() {
        let t0 = 1_700_000_000_000;
        let mut m = Model::new(1000);
        call(&mut m, t0, "n1", "status_note", "Too early");
        for i in 0..50u64 {
            call(
                &mut m,
                t0 + 20_000 + i * 10,
                &format!("r{i}"),
                "Read",
                "a.rs",
            );
        }
        assert_eq!(narration_before(&m, t0 + 21_000), None);
        assert_eq!(narration_before(&m, t0 + 5_000), Some("Too early"));
    }
}
