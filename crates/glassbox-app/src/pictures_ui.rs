//! Pictures of what the agent makes in Blender ([`glassbox_core::pictures`]): in the Scene panel,
//! and as a card over a look.
//!
//! The model holds the pictures as they were sent; one of them at a time is decoded, on a thread
//! of its own, shrunk to at most [`TEXTURE_PX`] and uploaded. Nothing is decoded for a picture
//! that is not on screen, and nothing moves: a picture costs its one upload.

use std::sync::Arc;

use crossbeam_channel::{Receiver, TryRecvError, bounded};
use egui::{Color32, ColorImage, CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use glassbox_core::event::SessionKey;
use glassbox_core::favicon::{Rgba, downscale};
use glassbox_core::model::{Model, Picture};
use glassbox_core::pictures::{Image, ImageFormat};
use glassbox_looks::LookId;

use crate::scene_panel::{STAGE_CHIP_H, chip_text_max, fit_line, stage_chip};
use crate::theme::{self, icon};

/// Longest side of the texture a picture is shown with.
const TEXTURE_PX: u32 = 1600;
/// Most pixels decoded (a 4K render has 8.3 million): a larger picture is not shown. They take
/// 4 bytes each until the picture is shrunk.
const MAX_PIXELS: usize = 9_000_000;
/// Most pixels of a progressive JPEG, whose decoder holds up to 6 more bytes for each.
const MAX_PROGRESSIVE_PIXELS: usize = 4_000_000;
/// The largest a small picture is blown up.
const MAX_ZOOM: f32 = 2.0;
/// Room around a picture opened over a look.
const BIG_MARGIN: f32 = 28.0;

/// What is on show of the pictures, and its texture.
#[derive(Default)]
pub struct PictureView {
    /// The picture stepped back to (its sequence number); `None` follows the newest.
    picked: Option<u64>,
    /// The user's pick between the 3D scene (`true`) and the pictures, where the Scene panel has
    /// both, and when the later of the two had changed then: the next change takes over again.
    pick: Option<(bool, u64)>,
    /// The newest picture (its chat and time) when the card over a look was closed: a later one
    /// brings it back. Not its number, which changes when a chat's history is read again.
    closed: Vec<(SessionKey, u64)>,
    /// Where the card over a look was last drawn.
    card: Option<Rect>,
    /// The card over a look is opened up.
    big: bool,
    decoded: Option<Decoded>,
    loading: Option<Loading>,
    /// A picture was drawn since [`PictureView::tidy`].
    drawn: bool,
}

/// A picture being decoded, for as long as somebody waits for it.
struct Loading {
    of: Arc<Image>,
    rx: Receiver<Option<ColorImage>>,
    _wanted: Arc<()>,
}

/// The last picture decoded.
struct Decoded {
    of: Arc<Image>,
    /// `None`: it could not be read.
    texture: Option<egui::TextureHandle>,
}

/// The pictures of `model` a view shows, oldest first: its chat's, or (a view of every chat)
/// those of the chats still shown.
pub fn of_view<'a>(
    model: &'a Model,
    session: Option<&SessionKey>,
    shown: Option<&std::collections::HashSet<SessionKey>>,
) -> Vec<&'a Picture> {
    model
        .pictures()
        .iter()
        .filter(|p| match session {
            Some(s) => p.session == *s,
            None => shown.is_none_or(|k| k.contains(&p.session)),
        })
        .collect()
}

/// Grows with the newest picture a view shows (0: none).
pub fn signature(list: &[&Picture]) -> u64 {
    list.last().map_or(0, |p| p.seq.wrapping_mul(1_000_003))
}

/// The most chats whose closed card is remembered.
const MAX_CLOSED: usize = 32;

impl PictureView {
    /// Starts over for another chat; the cards closed stay closed.
    pub fn leave(&mut self) {
        *self = PictureView {
            closed: std::mem::take(&mut self.closed),
            ..PictureView::default()
        };
    }

    /// Starts a frame: lets go of a picture the last one did not show (its panel is hidden, its
    /// card closed, its chat left).
    pub fn tidy(&mut self) {
        if !std::mem::take(&mut self.drawn) {
            self.decoded = None;
            self.loading = None;
            self.card = None;
        }
    }

    /// Whether the Scene panel shows a picture this frame, given the pictures there are and when
    /// the 3D scene last changed (`None`: it is empty). What changed last shows, or what the user
    /// picked since.
    pub fn shows(&mut self, list: &[&Picture], scene_ms: Option<u64>) -> bool {
        let Some(newest) = list.last() else {
            self.picked = None;
            return false;
        };
        let Some(scene_ms) = scene_ms else {
            return true;
        };
        let last = scene_ms.max(newest.ts_ms);
        match self.pick {
            Some((scene, at)) if last <= at => !scene,
            _ => newest.ts_ms >= scene_ms,
        }
    }

    /// Test hook: a picture is decoded or being decoded.
    #[cfg(test)]
    pub fn holds(&self) -> bool {
        self.decoded.is_some() || self.loading.is_some()
    }

    /// Test hook: no picture is being decoded.
    #[cfg(test)]
    pub fn is_settled(&self) -> bool {
        self.loading.is_none()
    }

    /// The place in `list` of the picture on show (never empty).
    fn at(&mut self, list: &[&Picture]) -> usize {
        let last = list.len() - 1;
        match self.picked.map(|s| list.iter().position(|p| p.seq == s)) {
            Some(Some(i)) => i,
            // Following the newest, or the one picked is no longer kept.
            _ => {
                self.picked = None;
                last
            }
        }
    }

    fn go(&mut self, list: &[&Picture], to: usize) {
        self.picked = (to + 1 < list.len()).then(|| list[to].seq);
    }

    /// The picture's texture, once it is decoded (`Err`: it cannot be shown). Until then the one
    /// before it stays, so stepping does not flicker.
    fn texture(&mut self, ctx: &egui::Context, image: &Arc<Image>) -> Result<Option<Tex>, ()> {
        if let Some(Loading { of, rx, .. }) = &self.loading {
            match rx.try_recv() {
                Ok(made) => {
                    let texture = made.map(|i| {
                        ctx.load_texture("blender-picture", i, egui::TextureOptions::LINEAR)
                    });
                    self.decoded = Some(Decoded {
                        of: Arc::clone(of),
                        texture,
                    });
                    self.loading = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.decoded = Some(Decoded {
                        of: Arc::clone(of),
                        texture: None,
                    });
                    self.loading = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        self.drawn = true;
        let ready = self
            .decoded
            .as_ref()
            .is_some_and(|d| Arc::ptr_eq(&d.of, image));
        if !ready && self.loading.is_none() {
            let (tx, rx) = bounded(1);
            // Held by the view while it waits; the channel cannot tell its sender.
            let wanted = Arc::new(());
            let (of, wake) = (Arc::clone(image), ctx.clone());
            let asked = Arc::downgrade(&wanted);
            let work = move || {
                if let Some(made) = decode_alone(&of, || asked.strong_count() > 0, decode) {
                    let _ = tx.send(made);
                    wake.request_repaint();
                }
            };
            // Without a thread the channel is closed: the picture counts as unreadable.
            if let Err(e) = std::thread::Builder::new()
                .name("glassbox-picture".into())
                .spawn(work)
            {
                log::warn!("cannot start the picture thread: {e}");
            }
            self.loading = Some(Loading {
                of: Arc::clone(image),
                rx,
                _wanted: wanted,
            });
        }
        match &self.decoded {
            Some(d) if d.texture.is_none() && ready => Err(()),
            Some(d) => Ok(d.texture.as_ref().map(|t| Tex {
                id: t.id(),
                size: t.resolution_vec2(),
            })),
            None => Ok(None),
        }
    }

    /// Draws the picture on show into the Scene panel's `content`, and its controls into the
    /// title `bar`.
    pub fn panel_ui(&mut self, ui: &mut Ui, content: Rect, bar: Rect, list: &[&Picture]) {
        if list.is_empty() {
            return;
        }
        let i = self.steps(ui, bar, list);
        let p = list[i];
        let inner = Rect::from_min_max(content.min + vec2(1.0, 0.0), content.max - vec2(1.0, 1.0));
        if inner.width() < 8.0 || inner.height() < 8.0 {
            return;
        }
        let texture = self.texture(ui.ctx(), &p.image);
        paint(ui, inner, texture);
        let resp = ui.interact(
            inner,
            crate::view::scope(ui).with("glassbox_picture"),
            Sense::hover(),
        );
        let name = describe(p);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &name));
        let y = inner.max.y - theme::GAP - STAGE_CHIP_H / 2.0;
        let x = inner.min.x + theme::GAP;
        if inner.height() > 2.0 * STAGE_CHIP_H
            && let Some(max) = chip_text_max(inner.max.x - theme::GAP - x)
        {
            let painter = ui.painter_at(inner);
            let text = fit_line(&painter, caption(p), theme::small(), *theme::TEXT, max);
            stage_chip(
                &painter,
                pos2(x, y),
                icon::IMAGE,
                *theme::SCENE,
                &[text],
                theme::with_opacity(theme::SURFACE_2, 0.9),
                1.0,
            );
        }
    }

    /// The steps through the pictures in the panel's title bar; returns the one to show.
    fn steps(&mut self, ui: &mut Ui, bar: Rect, list: &[&Picture]) -> usize {
        let i = self.at(list);
        let n = list.len();
        if n < 2 {
            return i;
        }
        let mut to = i;
        let mut x = bar.max.x;
        for (glyph, ok, tip, step) in [
            (icon::CARET_RIGHT, i + 1 < n, "Next picture", 1),
            (icon::CARET_LEFT, i > 0, "Previous picture", -1),
        ] {
            match bar_button(ui, bar, x, glyph, ok, tip) {
                Some((left, clicked)) => {
                    x = left;
                    if clicked {
                        to = i.saturating_add_signed(step).min(n - 1);
                    }
                }
                None => return i,
            }
        }
        let painter = ui.painter_at(bar);
        let g = painter.layout_no_wrap(
            format!("{} of {n}", to + 1),
            theme::caption(),
            *theme::FAINT,
        );
        if x - g.size().x - 4.0 >= bar.min.x {
            painter.galley(
                pos2(x - g.size().x - 4.0, bar.center().y - g.size().y / 2.0),
                g,
                *theme::FAINT,
            );
        }
        if to != i {
            self.go(list, to);
        }
        to
    }

    /// The switch between the 3D scene and the pictures at the right end of `bar`, for a panel
    /// with both; `picture` is what shows now. Returns what is left of the bar.
    pub fn switch(
        &mut self,
        ui: &mut Ui,
        bar: Rect,
        picture: &mut bool,
        list: &[&Picture],
        scene_ms: u64,
    ) -> Rect {
        let (glyph, tip) = if !*picture {
            (icon::IMAGE, "Show the pictures from Blender")
        } else {
            (icon::CUBE, "Show the 3D scene")
        };
        match bar_button(ui, bar, bar.max.x, glyph, true, tip) {
            Some((left, clicked)) => {
                if clicked {
                    let newest = list.last().map_or(0, |p| p.ts_ms);
                    self.pick = Some((*picture, scene_ms.max(newest)));
                    *picture = !*picture;
                }
                Rect::from_min_max(bar.min, pos2(left - 2.0, bar.max.y))
            }
            None => bar,
        }
    }

    /// Whether the card over a look is under `pointer`: the wheel is then not for the look.
    pub fn covers(&self, pointer: Option<egui::Pos2>) -> bool {
        self.card.zip(pointer).is_some_and(|(r, p)| r.contains(p))
    }

    /// Over a look filling `area`: the newest picture as a small card in a free corner, which
    /// opens up on a click and can be closed until the next picture.
    pub fn card_ui(&mut self, ui: &mut Ui, area: Rect, look: LookId, list: &[&Picture]) {
        let Some(newest) = list.last() else {
            return;
        };
        let closed = |(s, at): &(SessionKey, u64)| *s == newest.session && newest.ts_ms <= *at;
        if self.closed.iter().any(closed) {
            return;
        }
        self.closed.retain(|(s, _)| *s != newest.session);
        if !self.big {
            // The small card follows the newest: it has no steps.
            self.picked = None;
        }
        let i = self.at(list);
        let p = list[i];
        let texture = self.texture(ui.ctx(), &p.image);
        let card = if self.big {
            area.shrink(BIG_MARGIN)
        } else {
            let w = (area.width() * 0.24).clamp(180.0, 340.0);
            let ratio = match texture {
                Ok(Some(t)) if t.size.x > 0.0 => (t.size.y / t.size.x).clamp(0.4, 1.0),
                _ => 0.6,
            };
            let size = vec2(w, (w * ratio).round() + CARD_BAR);
            let area = area.shrink(12.0);
            crate::look_view::free_place(ui, area, size, crate::look_view::picture_places(look))
        };
        let id = ui.scope_id().with("look_picture");
        self.card = Some(card);
        // Drags too, or they would reach the look below.
        let resp = ui.interact(card, id, Sense::click_and_drag());
        let label = format!(
            "{} {}",
            if self.big { "Shrink" } else { "Open" },
            describe(p)
        );
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        let painter = ui.painter_at(card.expand(1.0));
        let radius = CornerRadius::same(8);
        painter.rect_filled(card, radius, *theme::PANEL);
        painter.rect_stroke(
            card,
            radius,
            Stroke::new(1.0, *theme::BORDER),
            StrokeKind::Outside,
        );
        let head = Rect::from_min_max(card.min, pos2(card.max.x, card.min.y + CARD_BAR));
        paint(
            ui,
            Rect::from_min_max(pos2(card.min.x, head.max.y), card.max).shrink(1.0),
            texture,
        );
        let mut bar = head.shrink2(vec2(6.0, 2.0));
        if let Some((left, clicked)) =
            bar_button(ui, bar, bar.max.x, icon::X, true, "Close the picture")
        {
            bar.max.x = left - 2.0;
            if clicked {
                if self.closed.len() >= MAX_CLOSED {
                    self.closed.remove(0);
                }
                self.closed.push((newest.session.clone(), newest.ts_ms));
                self.big = false;
                ui.ctx().request_repaint();
            }
        }
        if self.big {
            self.steps(ui, bar, list);
        }
        let painter = ui.painter_at(bar);
        // Opened up, the count and the arrows take the bar's right end.
        let room = if self.big && list.len() > 1 {
            120.0
        } else {
            0.0
        };
        let max = bar.width() - room - 4.0;
        if max > 24.0 {
            let text = fit_line(&painter, caption(p), theme::caption(), *theme::DIM, max);
            painter.galley(
                pos2(bar.min.x + 2.0, bar.center().y - text.size().y / 2.0),
                text,
                *theme::DIM,
            );
        }
        if resp.clicked() {
            self.big = !self.big;
            ui.ctx().request_repaint();
        }
    }
}

/// Height of the card's title row.
const CARD_BAR: f32 = theme::CONTROL_H + 4.0;

/// A texture to draw.
#[derive(Clone, Copy)]
struct Tex {
    id: egui::TextureId,
    size: egui::Vec2,
}

/// Draws the picture as large as fits `area`, or what is up with it.
fn paint(ui: &Ui, area: Rect, texture: Result<Option<Tex>, ()>) {
    let painter = ui.painter_at(area);
    match texture {
        Ok(Some(t)) => {
            let zoom = (area.width() / t.size.x)
                .min(area.height() / t.size.y)
                .min(MAX_ZOOM);
            let r = Rect::from_center_size(area.center(), t.size * zoom);
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(t.id, r, uv, Color32::WHITE);
        }
        Ok(None) => {}
        Err(()) => {
            painter.text(
                area.center(),
                egui::Align2::CENTER_CENTER,
                "This picture could not be shown",
                theme::small(),
                *theme::FAINT,
            );
        }
    }
}

/// A button in a title bar ending at `right`: its left edge, and whether it was clicked. `None`
/// where there is no room.
fn bar_button(
    ui: &mut Ui,
    bar: Rect,
    right: f32,
    glyph: &str,
    enabled: bool,
    tip: &str,
) -> Option<(f32, bool)> {
    let size = vec2(theme::CONTROL_H + 2.0, theme::CONTROL_H.min(bar.height()));
    if right - size.x < bar.min.x || size.y < 16.0 {
        return None;
    }
    let r = Rect::from_min_size(pos2(right - size.x, bar.center().y - size.y / 2.0), size);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
    let resp = theme::icon_button(&mut child, glyph, false, enabled, tip);
    if !enabled {
        // It senses no clicks itself: they would go to the card below.
        ui.interact(r, resp.id.with("off"), Sense::click());
    }
    Some((r.min.x, resp.clicked()))
}

/// What a picture is and when it came: "skyline.png · 14:02:10".
fn caption(p: &Picture) -> String {
    format!(
        "{} \u{b7} {}",
        p.file.as_deref().unwrap_or("Blender"),
        crate::activity::clock_hms(p.ts_ms)
    )
}

fn describe(p: &Picture) -> String {
    match &p.file {
        Some(f) => format!("picture from Blender: {f}"),
        None => "picture from Blender".to_owned(),
    }
}

/// Runs `decode` on a thread of its own: one at a time in the whole app, since each takes tens of
/// megabytes for a moment, and guarded, since a broken file can trip the decoders (they panic;
/// it then counts as unreadable). `wanted` is asked once it is this picture's turn.
fn decode_alone(
    image: &Image,
    wanted: impl Fn() -> bool,
    decode: fn(&Image) -> Option<ColorImage>,
) -> Option<Option<ColorImage>> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !wanted() {
        return None;
    }
    let work = std::panic::AssertUnwindSafe(|| decode(image));
    Some(glassbox_core::panic_guard::catch(work).ok().flatten())
}

/// The picture as pixels, its longest side at most [`TEXTURE_PX`].
fn decode(image: &Image) -> Option<ColorImage> {
    let raw = match image.format() {
        ImageFormat::Png => decode_png(image.bytes())?,
        ImageFormat::Jpeg => decode_jpeg(image.bytes())?,
    };
    let small = downscale(raw, TEXTURE_PX);
    Some(ColorImage::from_rgba_unmultiplied(
        [small.w as usize, small.h as usize],
        &small.px,
    ))
}

/// Whether a picture this large is decoded.
fn fits(w: usize, h: usize) -> bool {
    w > 0 && h > 0 && w.checked_mul(h).is_some_and(|n| n <= MAX_PIXELS)
}

fn decode_png(bytes: &[u8]) -> Option<Rgba> {
    let mut dec = png::Decoder::new_with_limits(
        std::io::Cursor::new(bytes),
        png::Limits {
            bytes: MAX_PIXELS * 4,
        },
    );
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().ok()?;
    let (w, h) = reader.info().size();
    if !fits(w as usize, h as usize) {
        return None;
    }
    let (w, h) = (w as usize, h as usize);
    let (color, _) = reader.output_color_type();
    let mut px = Vec::with_capacity(w * h * 4);
    if reader.info().interlaced {
        let mut buf = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buf).ok()?;
        push_rgba(color, buf.get(..info.buffer_size())?, &mut px)?;
    } else {
        // Row by row: the picture is never held twice.
        while let Some(row) = reader.next_row().ok()? {
            push_rgba(color, row.data(), &mut px)?;
            if px.len() > w * h * 4 {
                return None;
            }
        }
    }
    whole(w, h, px)
}

/// Adds pixels of 8 bits a channel as RGBA.
fn push_rgba(color: png::ColorType, from: &[u8], px: &mut Vec<u8>) -> Option<()> {
    match color {
        png::ColorType::Rgba => px.extend_from_slice(from),
        png::ColorType::Rgb => {
            let (from, _) = from.as_chunks::<3>();
            px.extend(from.iter().flat_map(|p| [p[0], p[1], p[2], 255]));
        }
        png::ColorType::GrayscaleAlpha => {
            let (from, _) = from.as_chunks::<2>();
            px.extend(from.iter().flat_map(|p| [p[0], p[0], p[0], p[1]]));
        }
        png::ColorType::Grayscale => px.extend(from.iter().flat_map(|g| [*g, *g, *g, 255])),
        png::ColorType::Indexed => return None,
    }
    Some(())
}

/// Whether a JPEG is a progressive one, by the markers before its first scan.
fn is_progressive(bytes: &[u8]) -> bool {
    let mut at = 2;
    while let Some(&[0xff, marker]) = bytes.get(at..at + 2) {
        match marker {
            0xc2 | 0xc6 | 0xca | 0xce => return true,
            0xda => return false,
            // Fill bytes, and markers without a length.
            0xff => at += 1,
            0x01 | 0xd0..=0xd9 => at += 2,
            _ => match bytes.get(at + 2..at + 4) {
                Some(&[a, b]) => at += 2 + usize::from(u16::from_be_bytes([a, b])).max(2),
                _ => return false,
            },
        }
    }
    false
}

fn decode_jpeg(bytes: &[u8]) -> Option<Rgba> {
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut dec = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    dec.decode_headers().ok()?;
    let (w, h) = dec.dimensions()?;
    if !fits(w, h) || (w * h > MAX_PROGRESSIVE_PIXELS && is_progressive(bytes)) {
        return None;
    }
    whole(w, h, dec.decode().ok()?)
}

fn whole(w: usize, h: usize, px: Vec<u8>) -> Option<Rgba> {
    (px.len() == w * h * 4).then_some(Rgba {
        w: u32::try_from(w).ok()?,
        h: u32::try_from(h).ok()?,
        px,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use glassbox_core::event::{Event, EventKind, Origin};

    use super::*;

    /// A PNG of `w` x `h` pixels, each `at(x, y)`.
    pub(crate) fn png_of(w: u32, h: u32, at: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        let px: Vec<u8> = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .flat_map(|(x, y)| at(x, y))
            .collect();
        e.write_header()
            .and_then(|mut w| w.write_image_data(&px))
            .expect("png");
        out
    }

    fn model(chats: &[&str]) -> Model {
        let mut m = Model::new(100);
        for (i, c) in chats.iter().enumerate() {
            let shade = u8::try_from(i).expect("few");
            let image = Image::new(png_of(4, 3, |_, _| [shade; 3])).expect("png");
            m.push(Event::new(
                1_000 + i as u64,
                Origin::ClaudeCode,
                SessionKey::new(*c),
                EventKind::Picture {
                    id: format!("t{i}"),
                    file: None,
                    image: image.into(),
                },
            ));
        }
        m
    }

    #[test]
    fn a_view_shows_its_chats_pictures() {
        let m = model(&["a", "b", "a"]);
        let a = SessionKey::new("a");
        let seqs = |v: Vec<&Picture>| v.iter().map(|p| p.seq).collect::<Vec<_>>();
        assert_eq!(seqs(of_view(&m, Some(&a), None)), [1, 3]);
        assert_eq!(seqs(of_view(&m, None, None)), [1, 2, 3]);
        let shown = std::collections::HashSet::from([SessionKey::new("b")]);
        assert_eq!(seqs(of_view(&m, None, Some(&shown))), [2]);
    }

    #[test]
    fn what_changed_last_shows_and_a_pick_sticks() {
        let m = model(&["a", "a"]);
        let all = of_view(&m, None, None);
        let mut v = PictureView::default();
        // The pictures came at 1,000 and 1,001.
        assert!(!v.shows(&[], Some(3)));
        assert!(v.shows(&all[..1], None), "no 3D scene");
        assert!(v.shows(&all[..1], Some(900)));
        assert!(
            !v.shows(&all[..1], Some(1_001)),
            "the scene changed after it"
        );
        assert!(v.shows(&all, Some(1_001)), "a new picture");
        v.pick = Some((true, 1_001));
        assert!(!v.shows(&all, Some(1_001)), "the user's pick");
        assert!(!v.shows(&all[..1], Some(900)), "in a replay too");
        assert!(v.shows(&all, None), "nothing else to show");
        v.pick = Some((false, 1_001));
        assert!(!v.shows(&all, Some(1_002)), "until something changes");
    }

    #[test]
    fn stepping_back_stays_until_the_newest_again() {
        let m = model(&["a", "a", "a"]);
        let all = of_view(&m, None, None);
        let mut v = PictureView::default();
        assert_eq!(v.at(&all[..2]), 1);
        v.go(&all[..2], 0);
        assert_eq!(v.at(&all), 0, "a new picture does not take over");
        assert_eq!(v.at(&all[1..]), 1, "the one picked is gone");
        v.go(&all, 2);
        assert_eq!(v.picked, None);
    }

    #[test]
    fn decodes_and_shrinks() {
        let i = Image::new(png_of(3200, 400, |x, _| [(x / 13) as u8, 9, 9])).expect("png");
        assert_eq!(decode(&i).expect("decoded").resolution(), [1600, 200]);
        let mut cut = png_of(40, 40, |x, y| [x as u8, y as u8, 0]);
        cut.truncate(60);
        assert!(decode(&Image::new(cut).expect("png")).is_none());
        let jpeg = Image::new(vec![0xff, 0xd8, 0xff, 0xe0, 0, 1]).expect("jpeg");
        assert!(decode(&jpeg).is_none());
        // A JPEG as Blender writes them.
        let j = Image::new(include_bytes!("../assets/test/dot.jpg").to_vec()).expect("jpeg");
        assert_eq!(decode(&j).expect("decoded").resolution(), [16, 9]);
        assert!(!fits(1 << 20, 1 << 20) && !fits(0, 4) && fits(3840, 2160));
        assert!(fits(4096, 2160) && !fits(3840, 3840));
    }

    #[test]
    fn progressive_jpegs_are_told_by_their_frame_marker() {
        let jpeg = |marker: u8| {
            let mut b = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 0xc2, 0xff];
            b.extend([0xff, 0xff, marker, 0, 3, 8, 0xff, 0xda, 0, 2]);
            b
        };
        assert!(is_progressive(&jpeg(0xc2)));
        assert!(!is_progressive(&jpeg(0xc0)));
        assert!(!is_progressive(include_bytes!("../assets/test/dot.jpg")));
        for cut in 0..18 {
            let _ = is_progressive(&jpeg(0xc0)[..cut]);
        }
    }

    #[test]
    fn every_kind_of_png_becomes_rgba() {
        let make = |color, depth, data: &[u8]| {
            let mut out = Vec::new();
            let mut e = png::Encoder::new(&mut out, 2, 2);
            e.set_color(color);
            e.set_depth(depth);
            if color == png::ColorType::Indexed {
                e.set_palette(vec![1, 2, 3, 4, 5, 6]);
            }
            e.write_header()
                .and_then(|mut w| w.write_image_data(data))
                .expect("png");
            decode_png(&out).expect("decoded").px
        };
        use png::{BitDepth::*, ColorType::*};
        assert_eq!(make(Rgba, Eight, &[7; 16]), [7; 16]);
        assert_eq!(make(Rgb, Sixteen, &[9; 24])[..4], [9, 9, 9, 255]);
        assert_eq!(make(Grayscale, Eight, &[5, 6, 7, 8])[4..8], [6, 6, 6, 255]);
        assert_eq!(make(GrayscaleAlpha, Eight, &[5; 8])[..4], [5; 4]);
        assert_eq!(make(Indexed, Eight, &[0, 1, 0, 1])[4..8], [4, 5, 6, 255]);
    }

    #[test]
    fn a_decode_nobody_waits_for_is_skipped_and_a_panic_is_contained() {
        let i = Image::new(png_of(4, 4, |_, _| [1; 3])).expect("png");
        assert!(decode_alone(&i, || false, decode).is_none());
        assert!(decode_alone(&i, || true, decode).flatten().is_some());
        // zune-jpeg panics on some broken files.
        let trips = |_: &Image| -> Option<ColorImage> { panic!("a broken file") };
        assert!(matches!(decode_alone(&i, || true, trips), Some(None)));
        assert!(decode_alone(&i, || true, decode).flatten().is_some());
    }
}
