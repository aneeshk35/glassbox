//! Still pictures drawn once: metal, wood, paper, stone.
//!
//! Write the picture as SVG text (shapes, gradients, masks, clips, filters such as blur, noise
//! and lighting; no `<text>`, no images: draw words with [`super::text`] on top). [`Art`] draws it
//! at the size it is shown at, in the background, into a texture, and keeps it until its size or
//! its `tag` changes. While a new version is being drawn the old one shows.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Mutex, PoisonError};

use egui::{
    Color32, ColorImage, Painter, Rect, TextureHandle, TextureId, TextureOptions, Ui, Vec2, pos2,
    vec2,
};
use resvg::{tiny_skia, usvg};

thread_local! {
    /// Draw at once instead of in the background (tests and previews, whose pictures must be whole
    /// on the first frame). For this thread's windows only: tests run side by side.
    static AT_ONCE: Cell<bool> = const { Cell::new(false) };
}

/// See [`AT_ONCE`].
pub fn draw_at_once(on: bool) {
    AT_ONCE.set(on);
}

/// Pictures being drawn in the background now.
static DRAWING: AtomicUsize = AtomicUsize::new(0);

/// Whether a picture is being drawn in the background (tests wait for it).
pub fn drawing() -> bool {
    DRAWING.load(Ordering::Relaxed) > 0
}

/// Counts one picture in [`DRAWING`] for as long as it lives.
struct Count;

impl Count {
    fn new() -> Count {
        DRAWING.fetch_add(1, Ordering::Relaxed);
        Count
    }
}

impl Drop for Count {
    fn drop(&mut self) {
        DRAWING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What stands for a picture that cannot be drawn, so it is not tried again on every frame.
fn nothing() -> ColorImage {
    ColorImage::filled([1, 1], Color32::TRANSPARENT)
}

/// One picture at a time: each needs several buffers of its own size while it is drawn.
static TURN: Mutex<()> = Mutex::new(());

/// A drawn picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Baked {
    pub id: TextureId,
    /// Its size in pixels.
    pub px: [usize; 2],
}

impl Baked {
    /// Draws it into `rect`.
    pub fn paint(&self, p: &Painter, rect: Rect, tint: Color32) {
        p.image(
            self.id,
            rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            tint,
        );
    }
    /// Draws the part `uv` (0..=1) of it into `rect`.
    pub fn paint_part(&self, p: &Painter, rect: Rect, uv: Rect, tint: Color32) {
        p.image(self.id, rect, uv, tint);
    }
    /// Draws it centred at `at`, `size` big, turned by `angle` radians.
    pub fn paint_turned(&self, p: &Painter, at: egui::Pos2, size: Vec2, angle: f32, tint: Color32) {
        let r = egui::emath::Rot2::from_angle(angle);
        let mut m = egui::Mesh::with_texture(self.id);
        for (x, y) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
            m.vertices.push(egui::epaint::Vertex {
                pos: at + r * vec2((x - 0.5) * size.x, (y - 0.5) * size.y),
                uv: pos2(x, y),
                color: tint,
            });
        }
        m.indices.extend([0, 1, 2, 0, 2, 3]);
        p.add(egui::Shape::mesh(m));
    }
}

struct Item {
    texture: Option<(TextureHandle, [usize; 2], u64)>,
    drawing: Option<Drawing>,
    /// The size asked for last, and since when: a window being resized waits.
    want: ([usize; 2], f64),
    used: u64,
}

struct Drawing {
    done: Receiver<Option<ColorImage>>,
    px: [usize; 2],
    tag: u64,
}

/// The pictures of one look. Dropping it frees them.
#[derive(Default)]
pub struct Art {
    items: HashMap<String, Item>,
    pass: u64,
}

/// Seconds a size must hold before a picture is drawn again for it.
const HOLD: f64 = 0.25;
/// Longest side, in pixels (less where the graphics device allows less).
const MAX_SIDE: f32 = 4096.0;

impl Art {
    /// The picture `key`, for a box of `size` points. `svg` gives its text and is called only when
    /// it must be drawn; the picture is stretched to the box, so give it the box's proportions
    /// (or `preserveAspectRatio`). `tag` names everything else it depends on (a palette, say).
    /// `None` until its first version is there (a few frames).
    pub fn get(
        &mut self,
        ui: &Ui,
        key: &str,
        size: Vec2,
        tag: u64,
        svg: impl FnOnce() -> String,
    ) -> Option<Baked> {
        let ppp = ui.pixels_per_point();
        #[allow(clippy::cast_precision_loss)]
        let side = MAX_SIDE
            .min(ui.input(|i| i.max_texture_side) as f32)
            .max(1.0);
        self.pass = ui.ctx().cumulative_pass_nr();
        let px = [size.x, size.y].map(|v| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let v = (v * ppp).round().clamp(1.0, side) as usize;
            v
        });
        let now = ui.input(|i| i.time);
        let at_once = AT_ONCE.get();
        let item = self.items.entry(key.to_owned()).or_insert_with(|| Item {
            texture: None,
            drawing: None,
            want: (px, now - HOLD),
            used: 0,
        });
        item.used = self.pass;
        if item.want.0 != px {
            item.want = (px, now);
        }
        if let Some(d) = &item.drawing {
            match d.done.try_recv() {
                Ok(image) => {
                    put(ui, key, item, image.unwrap_or_else(nothing), d.px, d.tag);
                    item.drawing = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => item.drawing = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        let stale = item
            .texture
            .as_ref()
            .is_none_or(|(_, p, t)| *p != px || *t != tag);
        let other = item.texture.as_ref().is_none_or(|(_, _, t)| *t != tag);
        if stale && item.drawing.is_none() {
            if at_once {
                put(
                    ui,
                    key,
                    item,
                    draw(&svg(), px).unwrap_or_else(nothing),
                    px,
                    tag,
                );
            } else if other || now - item.want.1 >= HOLD {
                let (send, done) = channel();
                let text = svg();
                let ctx = ui.ctx().clone();
                let count = Count::new();
                let started = std::thread::Builder::new()
                    .name("glassbox-look-art".to_owned())
                    .spawn(move || {
                        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
                        let _ = send.send(draw(&text, px));
                        drop(count);
                        ctx.request_repaint();
                    });
                if started.is_ok() {
                    item.drawing = Some(Drawing { done, px, tag });
                }
            } else {
                // Look again once the size has held.
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(260));
            }
        }
        item.texture.as_ref().map(|(h, px, _)| Baked {
            id: h.id(),
            px: *px,
        })
    }

    /// Frees pictures no one asked for in the last `passes` frames.
    pub fn sweep(&mut self, passes: u64) {
        let now = self.pass;
        self.items.retain(|_, i| i.used + passes >= now);
    }

    /// Bytes of texture held.
    pub fn bytes(&self) -> usize {
        self.items
            .values()
            .filter_map(|i| i.texture.as_ref())
            .map(|(_, [w, h], _)| w * h * 4)
            .sum()
    }
}

fn put(ui: &Ui, key: &str, item: &mut Item, image: ColorImage, px: [usize; 2], tag: u64) {
    match &mut item.texture {
        Some((h, p, t)) => {
            h.set(image, TextureOptions::LINEAR);
            *p = px;
            *t = tag;
        }
        None => {
            let h = ui
                .ctx()
                .load_texture(format!("look-{key}"), image, TextureOptions::LINEAR);
            item.texture = Some((h, px, tag));
        }
    }
}

/// Draws SVG text at `px` pixels, stretched to fill them.
pub fn draw(svg: &str, px: [usize; 2]) -> Option<ColorImage> {
    let tree =
        match usvg::Tree::from_str(svg, &usvg::Options::default(), &usvg::Resolvers::default()) {
            Ok(t) => t,
            Err(e) => {
                log::warn!("a look's picture could not be read: {e}");
                debug_assert!(false, "bad SVG: {e}");
                return None;
            }
        };
    let (w, h) = (u32::try_from(px[0]).ok()?, u32::try_from(px[1]).ok()?);
    let mut map = tiny_skia::Pixmap::new(w, h)?;
    let s = tree.size();
    #[allow(clippy::cast_precision_loss)]
    let t = tiny_skia::Transform::from_scale(w as f32 / s.width(), h as f32 / s.height());
    resvg::render(&tree, t, &mut map.as_mut());
    Some(ColorImage::from_rgba_premultiplied(px, map.data()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_draws_with_gradients_and_blur() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20">
            <defs><linearGradient id="g"><stop offset="0" stop-color="#f00"/><stop offset="1" stop-color="#00f"/></linearGradient>
            <filter id="b"><feGaussianBlur stdDeviation="2"/></filter></defs>
            <rect width="40" height="20" fill="url(#g)"/><circle cx="20" cy="10" r="4" fill="#fff" filter="url(#b)"/></svg>"##;
        let i = draw(svg, [80, 40]).unwrap();
        assert_eq!(i.resolution(), [80, 40]);
        assert!(i[(1, 1)].r() > 240 && i[(78, 1)].b() > 240);
        assert!(i[(40, 20)].g() > 100);
    }
}
