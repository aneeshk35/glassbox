//! Drawing tools shared by the looks.
//!
//! * [`path`]: outlines of any shape, filled and stroked with smooth edges into one mesh.
//! * [`text`]: the looks' fonts; text that fits a width, turns, or follows a curve; letters as
//!   outlines for giant or carved words.
//! * [`art`]: still pictures (metal, wood, paper) written as SVG, drawn once into a texture.
//! * [`gpu`]: an offscreen picture drawn with own shaders.
//! * [`code`]: code and command output that is easy to read.
//! * [`stage`]: design coordinates that fit any window.
//! * [`ease`]: easings and springs.

pub mod art;
pub mod code;
pub mod ease;
pub mod gpu;
pub mod path;
pub mod stage;
pub mod text;

pub use art::{Art, Baked};
pub use ease::Glide;
pub use path::{Affine, Ink, Paint, Path, Rule};
pub use stage::Stage;
pub use text::Face;

use egui::{Color32, Rect, Response, Sense, Ui};

/// `a` towards `b` by `t` (0..=1).
pub fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// `a` towards `b` by `t`, colour by colour.
pub fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

/// `c` with its opacity multiplied by `a` (0..=1).
pub fn fade(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a.clamp(0.0, 1.0))
}

/// An opaque colour from `0xrrggbb`.
pub const fn rgb(hex: u32) -> Color32 {
    let [_, r, g, b] = hex.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

/// The same with an opacity (0..=1).
pub fn rgba(hex: u32, a: f32) -> Color32 {
    fade(rgb(hex), a)
}

/// The same number in 0..1 every time for the same `n` (for scatter that never moves).
pub fn hash01(n: u32) -> f32 {
    let mut x = n.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    #[allow(clippy::cast_precision_loss)]
    let v = (x >> 8) as f32 / 16_777_216.0;
    v
}

/// A stable number from text (a file's place, say).
pub fn hash_str(s: &str) -> u32 {
    s.bytes().fold(0x811C_9DC5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// Makes `rect` clickable. `label` is what a screen reader says and what the tooltip shows.
pub fn hit(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
) -> Response {
    sense(ui, rect, id, label, Sense::click())
}

/// Makes `rect` draggable (and clickable): a timeline. Its label is for screen readers only: a
/// tooltip would cover what is being dragged.
pub fn drag(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
) -> Response {
    sense(ui, rect, id, label, Sense::click_and_drag())
}

fn sense(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    s: Sense,
) -> Response {
    let r = ui.interact(rect, ui.scope_id().with(id), s);
    let enabled = ui.is_enabled();
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let r = r.on_hover_cursor(if s.senses_drag() {
        egui::CursorIcon::Grab
    } else {
        egui::CursorIcon::PointingHand
    });
    if label.is_empty() || s.senses_drag() {
        r
    } else {
        r.on_hover_text(label)
    }
}
