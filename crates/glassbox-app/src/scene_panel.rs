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
/// Skipped-op messages listed in the warning chip's tooltip; the rest are counted.
const MAX_LISTED_ERRORS: usize = 12;
/// Longest skipped-op message listed in the tooltip (characters).
const MAX_ERROR_CHARS: usize = 160;
/// Height of the caption and warning chips.
const STAGE_CHIP_H: f32 = 24.0;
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
    /// The user orbited, panned or zoomed since the last Fit: the bar offers Fit.
    camera_moved: bool,
}

/// A build caption and when its batch landed.
#[derive(Clone, Debug, PartialEq)]
struct Caption {
    /// The whole caption, narration first.
    text: String,
    /// The counts alone, shown when the whole caption does not fit.
    short: String,
    /// Producer timestamp of the batch's `Scene` event (wall clock, ms).
    at_ms: u64,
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
    let id = egui::Id::unique("glassbox_scene_stage");
    let mut st = ui
        .ctx()
        .data_mut(|d| std::mem::take(d.get_temp_mut_or_default::<StageState>(id)));
    track_batches(&mut st, view, animate, fx.now_ms);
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
            fx.clock.want_in(Duration::ZERO, Class::Arrival);
        }
    }
    ui.ctx().data_mut(|d| d.insert_temp(id, st));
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
    if view.scene().is_empty() {
        // No objects: skip the viewport entirely (no render pass, no GPU work).
        st.camera_moved = false;
        st.caption = None;
        empty_grid(&painter.with_clip_rect(clip), inner);
        let card = Rect::from_center_size(
            inner.center(),
            vec2(inner.width().min(320.0), inner.height().min(110.0)),
        );
        if card.width() > 120.0 && card.height() > 60.0 {
            painter.rect_filled(
                card,
                CornerRadius::same(10),
                theme::with_opacity(theme::PANEL, 0.86),
            );
        }
        theme::empty_state(
            &painter,
            card,
            theme::icon::CUBE,
            "No 3D scene yet",
            "Claude builds here with the scene_apply tool.",
        );
        // A batch whose every op was skipped leaves the stage empty: say so.
        skipped_chip(ui, inner, view.last_scene_summary(), fx.opacity);
        return false;
    }
    let opts = ViewportOptions {
        quality: quality.to_viewport(),
        now_ms: fx.now_ms,
        // Reduce Motion: objects appear settled, without the build-out.
        animate: animate && !fx.reduce_motion,
        show_grid: view.scene().grid().visible,
        transparent_background: see_through,
    };
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    child.set_clip_rect(clip);
    let resp = vp.ui(&mut child, view.scene(), &opts);
    if resp.needs_repaint {
        fx.clock.want_in(Duration::ZERO, Class::Arrival);
    }
    if resp.user_moved_camera {
        st.camera_moved = true;
    }
    // Hovering an object: the viewport itself shows its id as a tooltip at the pointer.

    let gizmo = inner.width() >= GIZMO_MIN && inner.height() >= GIZMO_MIN;
    let caption_done = match &st.caption {
        Some(c) => {
            let age = Duration::from_millis(fx.now_ms.saturating_sub(c.at_ms));
            let fade = if fx.reduce_motion {
                motion::FAST
            } else {
                motion::SLOW
            };
            let (alpha, wake) = caption_phase(age, fade);
            if let Some(w) = wake {
                fx.clock.want_in(w, Class::Afterglow);
            }
            if alpha > 0.0 {
                caption_chip(ui, inner, gizmo, c, alpha, fx.opacity);
            }
            wake.is_none()
        }
        None => false,
    };
    if caption_done {
        st.caption = None;
    }
    skipped_chip(ui, inner, view.last_scene_summary(), fx.opacity);
    st.camera_moved
}

/// Notices a new `scene_apply` batch in `model` and, live (`animate`) and fresh, starts its
/// caption. Scans only the events added since the last frame (the whole log after a replay
/// scrubbed backwards or a clear).
fn track_batches(st: &mut StageState, model: &Model, animate: bool, now_ms: u64) {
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
    let fresh = now_ms.saturating_sub(ts) < duration_ms(CAPTION_HOLD);
    st.caption = match model.last_scene_summary() {
        Some(s) if animate && fresh && !model.scene().is_empty() => Some(Caption {
            text: caption_text(s, narration_before(model, ts)),
            short: caption_text(s, None),
            at_ms: ts.min(now_ms),
        }),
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
        .filter(|t| t.started_ms <= ts_ms && ts_ms - t.started_ms <= NARRATION_WINDOW_MS)
        .filter(|t| t.ok != Some(false) && !t.summary.trim().is_empty())
        .find(|t| crate::activity::tool_look(&t.tool).narration)
        .map(|t| t.summary.as_str())
}

/// The caption for a batch: "Built +8 · updated 2 · 39 objects", after the narration that
/// introduced it when there is one ("Raising downtown · Built +8 · …").
fn caption_text(s: &ApplySummary, narration: Option<&str>) -> String {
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
    parts.push(if s.total_objects == 1 {
        "1 object".to_owned()
    } else {
        format!("{} objects", human_count(s.total_objects as u64))
    });
    let body = capitalize(&parts.join(" \u{b7} "));
    let narration = narration
        .and_then(|n| n.lines().map(str::trim).find(|l| !l.is_empty()))
        .map(|n| truncate_chars(n, MAX_NARRATION_CHARS));
    match narration {
        Some(n) => format!("{n} \u{b7} {body}"),
        None => body,
    }
}

/// `s` with its first character upper-cased.
fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The warning chip's text ("2 ops skipped"), or `None` when the batch applied cleanly.
fn skipped_text(s: &ApplySummary) -> Option<String> {
    match s.errors.len() {
        0 => None,
        1 => Some("1 op skipped".to_owned()),
        n => Some(format!("{} ops skipped", human_count(n as u64))),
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
fn fit_line(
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

/// Paints a stage chip at `pos` (left-centre): `glyph` in `accent`, then `text` (or, when that
/// does not fit `max_w`, `short`, cut to fit) on a raised surface. Returns its rect, or `None`
/// when there is no room for it.
#[allow(clippy::too_many_arguments)]
fn stage_chip(
    painter: &egui::Painter,
    pos: egui::Pos2,
    max_w: f32,
    glyph: &str,
    accent: Color32,
    text: &str,
    short: Option<&str>,
    fill: Color32,
    alpha: f32,
) -> Option<Rect> {
    const PAD_X: f32 = 8.0;
    const GLYPH_W: f32 = 14.0;
    let text_max = max_w - 2.0 * PAD_X - GLYPH_W - 6.0;
    if text_max < 24.0 {
        return None;
    }
    let fg = theme::with_opacity(theme::TEXT, alpha);
    let mut galley = fit_line(painter, text.to_owned(), theme::small(), fg, text_max);
    if let Some(short) = short
        && galley.elided
    {
        galley = fit_line(painter, short.to_owned(), theme::small(), fg, text_max);
    }
    let w = 2.0 * PAD_X + GLYPH_W + 6.0 + galley.size().x;
    let r = Rect::from_min_size(
        pos2(pos.x, pos.y - STAGE_CHIP_H / 2.0),
        vec2(w, STAGE_CHIP_H),
    );
    let radius = CornerRadius::same(theme::CONTROL_ROUNDING);
    let mut shadow = theme::ELEV_RAISED;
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
        pos2(r.min.x + PAD_X + GLYPH_W / 2.0, r.center().y),
        egui::Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(13.0),
        theme::with_opacity(accent, alpha),
    );
    painter.galley(
        pos2(
            r.min.x + PAD_X + GLYPH_W + 6.0,
            r.center().y - galley.size().y / 2.0,
        ),
        galley,
        fg,
    );
    Some(r)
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
    let painter = ui.painter_at(inner);
    let fill = theme::with_opacity(theme::SURFACE_2, 0.9 * opacity.max(0.6));
    let Some(r) = stage_chip(
        &painter,
        pos2(x, cy),
        inner.max.x - theme::GAP - x,
        theme::icon::CUBE,
        theme::SCENE,
        &c.text,
        Some(&c.short),
        fill,
        alpha,
    ) else {
        return;
    };
    let resp = ui.interact(
        r,
        egui::Id::unique("glassbox_scene_caption"),
        Sense::hover(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &c.text));
}

/// The persistent "N ops skipped" chip (top-left) while the latest batch had errors, listing
/// them in its tooltip.
fn skipped_chip(ui: &egui::Ui, inner: Rect, summary: Option<&ApplySummary>, opacity: f32) {
    let Some(s) = summary else { return };
    let Some(text) = skipped_text(s) else { return };
    let top = inner.min.y + theme::GAP;
    if top + STAGE_CHIP_H > inner.max.y {
        return;
    }
    let painter = ui.painter_at(inner);
    let fill = theme::lerp_color(
        theme::with_opacity(theme::SURFACE_2, 0.94 * opacity.max(0.6)),
        theme::WARN,
        theme::TINT_CHIP,
    );
    let Some(r) = stage_chip(
        &painter,
        pos2(inner.min.x + theme::GAP, top + STAGE_CHIP_H / 2.0),
        inner.width() - 2.0 * theme::GAP,
        theme::icon::WARNING,
        theme::WARN,
        &text,
        None,
        fill,
        1.0,
    ) else {
        return;
    };
    let resp = ui.interact(
        r,
        egui::Id::unique("glassbox_scene_ops_skipped"),
        Sense::hover(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
    // The tooltip is the chip's whole point; the response itself is not needed.
    let _ = resp.on_hover_ui(|ui| {
        ui.set_max_width(420.0);
        ui.label(
            egui::RichText::new(format!(
                "The last scene_apply batch skipped or clamped {}:",
                plural_ops(s.errors.len())
            ))
            .color(theme::TEXT),
        );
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
        TextFormat::simple(theme::num(11.0), theme::FAINT),
    );
    job.append(
        if n == 1 { "object" } else { "objects" },
        4.0,
        TextFormat::simple(theme::caption(), theme::FAINT),
    );
    let g = painter.layout_job(job);
    let w = g.size().x;
    if bar.max.x - w < bar.min.x {
        return bar.max.x;
    }
    painter.galley(
        pos2(bar.max.x - w, bar.center().y - g.size().y / 2.0),
        g,
        theme::FAINT,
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
        }
    }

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
    fn skipped_chip_only_with_errors() {
        let mut s = summary(3, 0, 0, 3);
        assert_eq!(skipped_text(&s), None);
        s.errors.push("update: unknown id 'a'".into());
        assert_eq!(skipped_text(&s).as_deref(), Some("1 op skipped"));
        s.errors.push("remove: unknown id 'b'".into());
        assert_eq!(skipped_text(&s).as_deref(), Some("2 ops skipped"));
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
        track_batches(&mut st, &m, true, t0 + 300);
        assert_eq!(
            st.caption.as_ref().map(|c| c.text.as_str()),
            Some("Laying out the street grid \u{b7} Built +2 \u{b7} 2 objects")
        );
        // Unchanged model: nothing rescanned, the caption stays.
        let before = st.caption.clone();
        track_batches(&mut st, &m, true, t0 + 400);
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
        track_batches(&mut st, &m, true, t0 + 12_100);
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
        track_batches(&mut st, &m, true, t0 + 13_000);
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
        // Seen long after it landed (an old log, or a panel shown later): no caption.
        let mut st = StageState::default();
        track_batches(&mut st, &m, true, t0 + 60_000);
        assert_eq!(st.caption, None);
        assert!(st.scene_seq.is_some());
        // Replaying: no caption either.
        let mut st = StageState::default();
        track_batches(&mut st, &m, false, t0 + 10);
        assert_eq!(st.caption, None);
        // Live and fresh.
        let mut st = StageState::default();
        track_batches(&mut st, &m, true, t0 + 10);
        assert!(st.caption.is_some());
        // Other events do not restart it.
        push(&mut m, t0 + 20, EventKind::UserPrompt { text: "hi".into() });
        let before = st.caption.clone();
        track_batches(&mut st, &m, true, t0 + 30);
        assert_eq!(st.caption, before);
        // A clear (or a replay before the first batch) forgets it.
        m.clear();
        track_batches(&mut st, &m, true, t0 + 40);
        assert_eq!((st.caption.clone(), st.scene_seq), (None, None));
    }
}
