//! Fonts and words.
//!
//! The looks' fonts are open-licence files compiled into the program (`assets/fonts`, each with
//! its licence). A look lists the [`Face`]s it uses; the app registers them while that look is on
//! screen ([`add_fonts`]), so a look that is off costs no memory.
//!
//! Use egui text (the functions here) for anything up to about 60 points, and letter outlines
//! ([`outline`]) for bigger, bent, carved or squeezed words: big letters would fill egui's glyph
//! texture.

use std::sync::Arc;

use egui::epaint::text::VariationCoords;
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Galley, Painter, Pos2, Rect,
    Shape, Vec2, epaint::TextShape, pos2, vec2,
};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::FontRef;
use skrifa::{MetadataProvider, Tag};

use super::path::{Affine, Path, Poly};

/// A bundled font file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Font {
    Overpass,
    OverpassMono,
    HindMedium,
    HindBold,
    LeagueGothic,
    BarlowSemi,
    BarlowBold,
    Inconsolata,
    Archivo,
    DmMono,
    DmMonoMedium,
    CoveredByYourGrace,
    Fredoka,
    Grenze,
    Sofia,
    Bodoni,
    BodoniItalic,
    PlexMono,
    PlexMonoSemi,
}

/// The variable axes of a font, in the order of [`Face::wght`] and [`Face::wdth`].
#[derive(Clone, Copy, PartialEq, Eq)]
struct Axes {
    wght: bool,
    wdth: bool,
    opsz: bool,
}

impl Font {
    fn bytes(self) -> &'static [u8] {
        macro_rules! f {
            ($n:literal) => {
                include_bytes!(concat!("../../assets/fonts/", $n))
            };
        }
        match self {
            Font::Overpass => f!("Overpass.ttf"),
            Font::OverpassMono => f!("OverpassMono.ttf"),
            Font::HindMedium => f!("Hind-Medium.ttf"),
            Font::HindBold => f!("Hind-Bold.ttf"),
            Font::LeagueGothic => f!("LeagueGothic.ttf"),
            Font::BarlowSemi => f!("BarlowCondensed-SemiBold.ttf"),
            Font::BarlowBold => f!("BarlowCondensed-Bold.ttf"),
            Font::Inconsolata => f!("Inconsolata.ttf"),
            Font::Archivo => f!("Archivo.ttf"),
            Font::DmMono => f!("DMMono-Regular.ttf"),
            Font::DmMonoMedium => f!("DMMono-Medium.ttf"),
            Font::CoveredByYourGrace => f!("CoveredByYourGrace.ttf"),
            Font::Fredoka => f!("Fredoka.ttf"),
            Font::Grenze => f!("Grenze.ttf"),
            Font::Sofia => f!("SofiaSansExtraCondensed.ttf"),
            Font::Bodoni => f!("BodoniModa.ttf"),
            Font::BodoniItalic => f!("BodoniModa-Italic.ttf"),
            Font::PlexMono => f!("IBMPlexMono-Regular.ttf"),
            Font::PlexMonoSemi => f!("IBMPlexMono-SemiBold.ttf"),
        }
    }
    fn axes(self) -> Axes {
        let a = |wght, wdth, opsz| Axes { wght, wdth, opsz };
        match self {
            Font::Overpass | Font::OverpassMono | Font::Grenze | Font::Sofia => {
                a(true, false, false)
            }
            Font::Inconsolata | Font::Archivo | Font::Fredoka => a(true, true, false),
            Font::LeagueGothic => a(false, true, false),
            Font::Bodoni | Font::BodoniItalic => a(true, false, true),
            _ => a(false, false, false),
        }
    }
}

/// A font at one weight and width. Declare as a constant and list it in the look's `FACES`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Face {
    pub font: Font,
    /// Weight (100-900); ignored by a font without that axis.
    pub wght: u16,
    /// Width in percent; ignored by a font without that axis.
    pub wdth: u16,
}

impl Face {
    pub const fn new(font: Font, wght: u16) -> Face {
        Face {
            font,
            wght,
            wdth: 100,
        }
    }
    pub const fn wide(font: Font, wght: u16, wdth: u16) -> Face {
        Face { font, wght, wdth }
    }
    fn name(self) -> String {
        format!("look-{:?}-{}-{}", self.font, self.wght, self.wdth)
    }
    /// For egui text of `size` points.
    pub fn id(self, size: f32) -> FontId {
        FontId::new(size, FontFamily::Name(self.name().into()))
    }
    fn coords(self, size: f32) -> Vec<(&'static [u8; 4], f32)> {
        let a = self.font.axes();
        let mut v: Vec<(&'static [u8; 4], f32)> = Vec::new();
        if a.wght {
            v.push((b"wght", f32::from(self.wght)));
        }
        if a.wdth {
            v.push((b"wdth", f32::from(self.wdth)));
        }
        if a.opsz {
            v.push((b"opsz", size.clamp(6.0, 96.0)));
        }
        v
    }
}

/// Adds `faces` to the app's fonts. Letters a face lacks come from the app's own text font.
pub fn add_fonts(defs: &mut FontDefinitions, faces: &[Face]) {
    let rest = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for f in faces {
        let name = f.name();
        let mut data = FontData::from_static(f.font.bytes());
        // Optical size: text drawn by egui is small.
        data.tweak.coords = VariationCoords::new(f.coords(24.0));
        defs.font_data.insert(name.clone(), Arc::new(data));
        let mut chain = vec![name.clone()];
        chain.extend(rest.iter().cloned());
        defs.families.insert(FontFamily::Name(name.into()), chain);
    }
}

/// Lays `text` out on one line.
pub fn galley(p: &Painter, text: &str, face: Face, size: f32, color: Color32) -> Arc<Galley> {
    spaced(p, text, face, size, color, 0.0)
}

/// The same with extra space between letters (points).
pub fn spaced(
    p: &Painter,
    text: &str,
    face: Face,
    size: f32,
    color: Color32,
    gap: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob {
        wrap: TextWrapping::no_max_width(),
        break_on_newline: false,
        ..LayoutJob::default()
    };
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: face.id(round_size(size)),
            color,
            extra_letter_spacing: gap,
            ..TextFormat::default()
        },
    );
    p.layout_job(job)
}

/// The width of `text` on one line.
pub fn width(p: &Painter, text: &str, face: Face, size: f32) -> f32 {
    galley(p, text, face, size, Color32::WHITE).size().x
}

/// Half a point is as fine as sizes go, so a resized window does not fill the glyph texture with
/// near copies.
fn round_size(s: f32) -> f32 {
    (s * 2.0).round().max(2.0) / 2.0
}

/// Draws `text` on one line with `anchor` of its box at `at`. Returns the box.
pub fn put(
    p: &Painter,
    at: Pos2,
    anchor: Align2,
    text: &str,
    face: Face,
    size: f32,
    color: Color32,
) -> Rect {
    let g = galley(p, text, face, size, color);
    let r = anchor.anchor_size(at, g.size());
    p.galley(r.min, g, color);
    r
}

/// Draws `text` on one line no wider than `max_w`: it shrinks down to `min` points, then loses
/// its end to an ellipsis. Returns the box.
#[allow(clippy::too_many_arguments)]
pub fn put_fit(
    p: &Painter,
    at: Pos2,
    anchor: Align2,
    text: &str,
    face: Face,
    size: f32,
    min: f32,
    max_w: f32,
    color: Color32,
) -> Rect {
    let (text, size) = fit(p, text, face, size, min, max_w);
    put(p, at, anchor, &text, face, size, color)
}

/// `text` and a size at which it is at most `max_w` wide.
pub fn fit(p: &Painter, text: &str, face: Face, size: f32, min: f32, max_w: f32) -> (String, f32) {
    let w = width(p, text, face, size);
    if w <= max_w || w <= 0.0 {
        return (text.to_owned(), size);
    }
    let s = (size * max_w / w * 0.995).max(min.min(size));
    if width(p, text, face, s) <= max_w {
        return (text.to_owned(), s);
    }
    // Still too long: cut characters off the end.
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = usize::midpoint(lo, hi + 1);
        let t: String = chars[..mid]
            .iter()
            .collect::<String>()
            .trim_end()
            .to_owned()
            + "\u{2026}";
        if width(p, &t, face, s) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let t: String = chars[..lo].iter().collect();
    (t.trim_end().to_owned() + "\u{2026}", s)
}

/// Lays `text` out in at most `rows` lines of `max_w`, the last one ending with an ellipsis when
/// more is left. `lead` is the line height as a multiple of the size (0: the font's own).
#[allow(clippy::too_many_arguments)]
pub fn wrapped(
    p: &Painter,
    text: &str,
    face: Face,
    size: f32,
    lead: f32,
    max_w: f32,
    rows: usize,
    color: Color32,
) -> Arc<Galley> {
    let mut job = LayoutJob {
        wrap: TextWrapping {
            max_width: max_w.max(1.0),
            max_rows: rows.max(1),
            break_anywhere: false,
            overflow_character: Some('\u{2026}'),
        },
        ..LayoutJob::default()
    };
    let size = round_size(size);
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: face.id(size),
            color,
            line_height: (lead > 0.0).then_some(size * lead),
            ..TextFormat::default()
        },
    );
    p.layout_job(job)
}

/// Draws a laid-out text turned by `angle` (radians, clockwise) about `at`, which is where
/// `anchor` of its box lands.
pub fn put_turned(
    p: &Painter,
    at: Pos2,
    anchor: Align2,
    angle: f32,
    g: Arc<Galley>,
    color: Color32,
) {
    let off = anchor.anchor_size(Pos2::ZERO, g.size()).min.to_vec2();
    let off = egui::emath::Rot2::from_angle(angle) * off;
    p.add(Shape::Text(
        TextShape::new(at + off, g, color).with_angle(angle),
    ));
}

struct Pen<'a> {
    path: &'a mut Path,
    m: Affine,
}

impl OutlinePen for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.to(self.m.apply(pos2(x, y)));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line(self.m.apply(pos2(x, y)));
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.path
            .quad(self.m.apply(pos2(cx, cy)), self.m.apply(pos2(x, y)));
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.path.cubic(
            self.m.apply(pos2(ax, ay)),
            self.m.apply(pos2(bx, by)),
            self.m.apply(pos2(x, y)),
        );
    }
    fn close(&mut self) {
        self.path.close();
    }
}

/// Words as an outline.
#[derive(Clone, Debug, Default)]
pub struct Letters {
    /// Baseline at y = 0, starting at x = 0, y down.
    pub path: Path,
    pub width: f32,
    /// Height of a capital letter.
    pub cap: f32,
    /// Where each letter starts, and its own width.
    pub starts: Vec<(f32, f32)>,
}

/// The outline of `text` at `size`, with `gap` extra between letters. A letter the font lacks is
/// drawn as a space (check with [`has_all`] and fall back to egui text for other scripts). Cache
/// the result: this reads the font every time.
pub fn outline(face: Face, text: &str, size: f32, gap: f32) -> Letters {
    let mut out = Letters::default();
    let Ok(font) = FontRef::new(face.font.bytes()) else {
        return out;
    };
    let coords: Vec<(Tag, f32)> = face
        .coords(size)
        .into_iter()
        .map(|(t, v)| (Tag::new(t), v))
        .collect();
    let loc = font.axes().location(coords);
    let loc: LocationRef = (&loc).into();
    let glyphs = font.outline_glyphs();
    let metrics = font.glyph_metrics(Size::new(size), loc);
    out.cap = font
        .metrics(Size::new(size), loc)
        .cap_height
        .unwrap_or(size * 0.7);
    let map = font.charmap();
    let mut x = 0.0;
    for c in text.chars() {
        let id = map.map(c);
        let adv = id
            .and_then(|g| metrics.advance_width(g))
            .unwrap_or(size * 0.3);
        if let Some(g) = id.and_then(|g| glyphs.get(g)) {
            let mut pen = Pen {
                path: &mut out.path,
                m: Affine {
                    d: -1.0,
                    e: x,
                    ..Affine::ID
                },
            };
            let _ = g.draw(DrawSettings::unhinted(Size::new(size), loc), &mut pen);
        }
        out.starts.push((x, adv));
        x += adv + gap;
    }
    out.width = (x - gap).max(0.0);
    out
}

/// Whether `face` itself has every letter of `text`.
pub fn has_all(face: Face, text: &str) -> bool {
    FontRef::new(face.font.bytes()).is_ok_and(|f| {
        let m = f.charmap();
        text.chars()
            .all(|c| c.is_whitespace() || m.map(c).is_some())
    })
}

impl Letters {
    /// Bends the words along a line: x runs along `line` from `start`, y away from it.
    pub fn along(&self, line: &Poly, start: f32) -> Path {
        self.path.map(|p| {
            let (at, d) = line.at(start + p.x);
            at - d.rot90() * p.y
        })
    }
    /// Moved so its baseline starts at `at`.
    pub fn at(&self, at: Pos2) -> Path {
        self.path.transform(&Affine::shift(at.to_vec2()))
    }
    /// Squeezed or stretched into `r`: the baseline on its bottom, capitals up to its top.
    pub fn into_rect(&self, r: Rect) -> Path {
        let s: Vec2 = vec2(
            r.width() / self.width.max(1.0),
            r.height() / self.cap.max(1.0),
        );
        self.path
            .transform(&Affine::scale(s.x, s.y).then(Affine::shift(r.left_bottom().to_vec2())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_font_reads_and_draws() {
        use Font::*;
        for f in [
            Overpass,
            OverpassMono,
            HindMedium,
            HindBold,
            LeagueGothic,
            BarlowSemi,
            BarlowBold,
            Inconsolata,
            Archivo,
            DmMono,
            DmMonoMedium,
            CoveredByYourGrace,
            Fredoka,
            Grenze,
            Sofia,
            Bodoni,
            BodoniItalic,
            PlexMono,
            PlexMonoSemi,
        ] {
            let l = outline(Face::new(f, 700), "Editing theme.ts", 100.0, 0.0);
            assert!(
                l.width > 200.0 && l.cap > 40.0,
                "{f:?}: {} {}",
                l.width,
                l.cap
            );
            assert!(l.path.segs.len() > 100, "{f:?}");
        }
        // Weight and width are applied.
        let w = |g, d| outline(Face::wide(Archivo, g, d), "Settings", 100.0, 0.0).width;
        assert!(w(800, 100) > w(400, 100));
        assert!(w(400, 125) > w(400, 62) * 1.2);
        assert!(has_all(Face::new(Overpass, 700), "plain words"));
        assert!(!has_all(Face::new(Overpass, 700), "\u{4f60}\u{597d}"));
    }

    #[test]
    fn bent_words_stand_on_their_line() {
        let l = outline(Face::new(Font::Overpass, 700), "H", 100.0, 0.0);
        let line = Path::poly(&[pos2(0.0, 200.0), pos2(500.0, 200.0)], false).flatten(0.1);
        let b = l.along(&line[0], 10.0).bounds();
        assert!(b.top() < 140.0 && b.bottom() < 201.0, "{b:?}");
    }
}
