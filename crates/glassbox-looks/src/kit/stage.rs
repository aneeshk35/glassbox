//! Design coordinates: a picture is laid out in its own units and fits any window.

use egui::{Pos2, Rect, Vec2, pos2, vec2};

/// Maps design units to the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stage {
    /// The whole area to fill, in points.
    pub rect: Rect,
    /// Points per design unit.
    pub k: f32,
    /// The size of the area in design units (it always covers all of `rect`).
    pub w: f32,
    pub h: f32,
    /// Points per pixel, to keep thin lines sharp.
    pub px: f32,
}

impl Stage {
    /// A stage at least `min_w` by `min_h` design units that fills `rect` whatever its shape: the
    /// units are scaled so both fit, and the longer side gets more units ([`Stage::w`],
    /// [`Stage::h`]). Lay out against `w` and `h`, never against fixed numbers.
    pub fn fit(ui: &egui::Ui, rect: Rect, min_w: f32, min_h: f32) -> Stage {
        let k = (rect.width() / min_w).min(rect.height() / min_h).max(0.01);
        Stage {
            rect,
            k,
            w: rect.width() / k,
            h: rect.height() / k,
            px: 1.0 / ui.pixels_per_point(),
        }
    }
    /// A point.
    pub fn p(&self, x: f32, y: f32) -> Pos2 {
        self.rect.min + vec2(x, y) * self.k
    }
    /// A length.
    pub fn s(&self, v: f32) -> f32 {
        v * self.k
    }
    /// A size or direction.
    pub fn v(&self, x: f32, y: f32) -> Vec2 {
        vec2(x, y) * self.k
    }
    /// A rectangle by its corner and size.
    pub fn r(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.p(x, y), self.v(w, h))
    }
    /// A font size in points for `units`, never under `min` points (11 is the smallest that
    /// reads well).
    pub fn font(&self, units: f32, min: f32) -> f32 {
        (units * self.k).max(min)
    }
    /// A line width in points for `units`, never thinner than a pixel.
    pub fn line(&self, units: f32) -> f32 {
        (units * self.k).max(self.px)
    }
    /// A screen point in design units.
    pub fn back(&self, p: Pos2) -> Pos2 {
        let v = (p - self.rect.min) / self.k;
        pos2(v.x, v.y)
    }
}
