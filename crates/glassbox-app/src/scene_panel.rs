//! The 3D scene panel: the wgpu viewport, or a static illustration while the scene is empty (so
//! an empty scene costs no GPU work at all).

use egui::{Color32, CornerRadius, Rect, Stroke, vec2};
use glassbox_core::model::Model;
use glassbox_viewport::{Viewport, ViewportOptions};

use crate::app::human_count;
use crate::motion::{Class, FrameCtx};
use crate::settings::QualitySetting;
use crate::theme;

/// Decorative strokes (grids, idle glyphs): never used for text.
const DECOR: Color32 = Color32::from_rgb(0x67, 0x6f, 0x7c);
/// Cells along each side of the empty-scene grid.
const GRID_CELLS: usize = 8;

/// Draws the scene panel into `content` and its object count into the slot's title `bar`.
/// `animate` is false while replaying (no build-out animations).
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
    let n = view.scene().len();
    if n > 0 {
        let meta = if n == 1 {
            "1 object".to_owned()
        } else {
            format!("{} objects", human_count(n as u64))
        };
        crate::chrome::bar_meta(ui, bar, bar.max.x, &meta, theme::FAINT);
    }
    // Inset so the 3D image keeps the card's rounded bottom corners visible.
    let inner = Rect::from_min_max(content.min + vec2(1.0, 0.0), content.max - vec2(1.0, 1.0));
    if inner.width() < 8.0 || inner.height() < 8.0 {
        return;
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
        return;
    };
    if view.scene().is_empty() {
        // No objects: skip the viewport entirely (no render pass, no GPU work).
        empty_grid(
            &painter.with_clip_rect(inner.intersect(ui.clip_rect())),
            inner,
        );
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
        return;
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
    child.set_clip_rect(inner.intersect(ui.clip_rect()));
    if vp.ui(&mut child, view.scene(), &opts).needs_repaint {
        fx.clock.want_in(std::time::Duration::ZERO, Class::Arrival);
    }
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
    let line = Stroke::new(1.0, DECOR.gamma_multiply(0.28));
    let edge = Stroke::new(1.0, DECOR.gamma_multiply(0.5));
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
