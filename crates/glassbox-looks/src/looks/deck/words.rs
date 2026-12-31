//! Words on the machine: small ones through egui, big ones as outlines, both at any angle.

use std::collections::HashMap;
use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Align2, Color32, Galley, Mesh, Painter, Pos2, Rect, Shape, Vec2, vec2};

use crate::kit::text::{Font, has_all, outline, put_turned, spaced};
use crate::kit::{Affine, Face, Ink};

/// Headlines.
pub const HEAD: Face = Face::wide(Font::Archivo, 700, 98);
/// What a headline is about.
pub const HEAD_SOFT: Face = Face::wide(Font::Archivo, 450, 98);
/// Sentences and labels.
pub const TEXT: Face = Face::new(Font::Archivo, 550);
/// Labels that carry weight, and numbers.
pub const BOLD: Face = Face::new(Font::Archivo, 680);
/// The paper strip and the file strip.
pub const ROW: Face = Face::wide(Font::Archivo, 530, 84);
pub const ROW_BOLD: Face = Face::wide(Font::Archivo, 720, 84);
/// The maker's name.
pub const BRAND: Face = Face::wide(Font::Archivo, 750, 112);
/// Code and commands.
pub const MONO: Face = Face::new(Font::DmMonoMedium, 500);
/// The cassette's label.
pub const HAND: Face = Face::new(Font::CoveredByYourGrace, 400);

pub const FACES: &[Face] = &[
    HEAD, HEAD_SOFT, TEXT, BOLD, ROW, ROW_BOLD, BRAND, MONO, HAND,
];

/// Above this many points letters are drawn as outlines.
const BIG: f32 = 58.0;
/// The size text is measured at when it is only broken into lines.
const REF: f32 = 20.0;

/// Outlines of big words, made once.
#[derive(Default)]
pub struct Words {
    big: HashMap<(String, Face, u32), Big>,
    pass: u64,
}

struct Big {
    mesh: Arc<Mesh>,
    size: Vec2,
    used: u64,
}

/// How a word looks.
#[derive(Clone, Copy)]
pub struct Style {
    pub face: Face,
    pub size: f32,
    pub color: Color32,
    /// Extra space between letters, as a part of the size.
    pub gap: f32,
    /// Turned clockwise by this much (radians) about the anchor.
    pub turn: f32,
}

pub fn style(face: Face, size: f32, color: Color32) -> Style {
    Style {
        face,
        size,
        color,
        gap: -0.008,
        turn: 0.0,
    }
}

impl Style {
    pub fn gap(self, gap: f32) -> Style {
        Style { gap, ..self }
    }
    pub fn turn(self, turn: f32) -> Style {
        Style { turn, ..self }
    }
    pub fn size(self, size: f32) -> Style {
        Style { size, ..self }
    }
}

impl Words {
    /// Call once a frame: drops outlines that were not used lately.
    pub fn sweep(&mut self) {
        self.pass += 1;
        let now = self.pass;
        self.big.retain(|_, b| b.used + 120 > now);
    }

    /// The box `text` takes on one line.
    pub fn size(&self, p: &Painter, text: &str, s: Style) -> Vec2 {
        if s.size <= BIG {
            spaced(p, text, s.face, s.size, s.color, s.gap * s.size).size()
        } else {
            spaced(p, text, s.face, REF, s.color, s.gap * REF).size() * (s.size / REF)
        }
    }

    /// Draws `text` on one line with `anchor` of its box at `at`. Returns its size.
    pub fn put(&mut self, p: &Painter, at: Pos2, anchor: Align2, text: &str, s: Style) -> Vec2 {
        if text.is_empty() {
            return Vec2::ZERO;
        }
        if s.size <= BIG || !has_all(s.face, text) {
            let g = spaced(
                p,
                text,
                s.face,
                s.size.min(BIG * 1.6),
                s.color,
                s.gap * s.size,
            );
            let size = g.size();
            if s.turn == 0.0 {
                p.galley(anchor.anchor_size(at, size).min, g, s.color);
            } else {
                put_turned(p, at, anchor, s.turn, g, s.color);
            }
            return size;
        }
        let (mesh, size) = self.outlined(p, text, s);
        let off = anchor.anchor_size(Pos2::ZERO, size).min.to_vec2();
        let map = Affine::shift(off)
            .then(Affine::turn(s.turn))
            .then(Affine::shift(at.to_vec2()));
        lay_on(p, &mesh, &map, s.color);
        size
    }

    /// Draws one line on something that moves, turns or is squeezed: `m` places its units on the
    /// screen, `at` (in its units) is the left middle, `unit` is how many points one unit is worth
    /// at rest and `s.size` the size there. The letters are outlines, made once, so a flight does
    /// not fill the glyph texture with a new size every frame. `false`: the font lacks a letter
    /// and nothing was drawn.
    pub fn put_on(
        &mut self,
        p: &Painter,
        at: Pos2,
        text: &str,
        s: Style,
        unit: f32,
        m: &Affine,
    ) -> bool {
        if !has_all(s.face, text) {
            return false;
        }
        let (mesh, size) = self.outlined(p, text, s);
        let k = 1.0 / unit.max(1.0e-3);
        let map = Affine::shift(vec2(0.0, -size.y / 2.0))
            .then(Affine::scale(k, k))
            .then(Affine::shift(at.to_vec2()))
            .then(*m);
        lay_on(p, &mesh, &map, s.color);
        true
    }

    /// The outline of a line of `s.size` points, from its top left corner, and its box.
    fn outlined(&mut self, p: &Painter, text: &str, s: Style) -> (Arc<Mesh>, Vec2) {
        let pass = self.pass;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let key = (text.to_owned(), s.face, (s.size * 4.0) as u32);
        let b = self.big.entry(key).or_insert_with(|| {
            let g = spaced(p, text, s.face, REF, s.color, s.gap * REF);
            let base = g
                .rows
                .first()
                .and_then(|r| r.glyphs.first())
                .map_or(REF, |g| g.pos.y);
            let l = outline(s.face, text, s.size, s.gap * s.size);
            let mut ink = Ink::new(p.pixels_per_point());
            ink.fill(&l.at(Pos2::new(0.0, base * s.size / REF)), Color32::WHITE);
            Big {
                mesh: ink.into_mesh(),
                size: vec2(l.width, g.size().y * s.size / REF),
                used: pass,
            }
        });
        b.used = pass;
        (b.mesh.clone(), b.size)
    }

    /// Draws one line no wider than `max`: it shrinks to `min` points, then ends in "…".
    #[allow(clippy::too_many_arguments)]
    pub fn put_in(
        &mut self,
        p: &Painter,
        at: Pos2,
        anchor: Align2,
        text: &str,
        s: Style,
        min: f32,
        max: f32,
    ) -> Vec2 {
        let w = self.size(p, text, s).x;
        if w <= max || w <= 0.0 {
            return self.put(p, at, anchor, text, s);
        }
        let size = (s.size * max / w * 0.995).max(min.min(s.size));
        let s = s.size(size);
        if self.size(p, text, s).x <= max * 1.002 {
            return self.put(p, at, anchor, text, s);
        }
        let cut = cut(p, text, s, max);
        self.put(p, at, anchor, &cut, s)
    }
}

fn lay_on(p: &Painter, mesh: &Mesh, map: &Affine, color: Color32) {
    let mut m = Mesh::clone(mesh);
    for v in &mut m.vertices {
        v.pos = map.apply(v.pos);
        v.color = tint(v.color, color);
    }
    p.add(Shape::mesh(m));
}

fn tint(v: Color32, c: Color32) -> Color32 {
    if v == Color32::TRANSPARENT { v } else { c }
}

fn job(p: &Painter, text: &str, s: Style, max: f32, rows: usize, anywhere: bool) -> Arc<Galley> {
    let mut job = LayoutJob {
        wrap: TextWrapping {
            max_width: max.max(1.0),
            max_rows: rows.max(1),
            break_anywhere: anywhere,
            overflow_character: Some('\u{2026}'),
        },
        ..LayoutJob::default()
    };
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: s.face.id((s.size * 2.0).round().max(2.0) / 2.0),
            color: s.color,
            extra_letter_spacing: s.gap * s.size,
            ..TextFormat::default()
        },
    );
    p.layout_job(job)
}

/// The start of `text` that fits in `max`, ending in "…".
fn cut(p: &Painter, text: &str, s: Style, max: f32) -> String {
    let g = job(p, text, s.size(REF), max * REF / s.size, 1, true);
    g.rows.first().map(|r| r.text()).unwrap_or_default()
}

/// One small line that ends in "…" when it is longer than `max`, drawn from its left (or right)
/// middle. Returns the box.
pub fn small(p: &Painter, at: Pos2, anchor: Align2, text: &str, s: Style, max: f32) -> Rect {
    let g = job(p, text, s, max, 1, true);
    let r = anchor.anchor_size(at, g.size());
    p.galley(r.min, g, s.color);
    r
}

/// `text` broken into at most `rows` lines of `max` at the largest size between `most` and
/// `least` at which all of it fits in `height` (with lines `lead` sizes apart). At `least` the
/// last line may end in "…".
#[allow(clippy::too_many_arguments)]
pub fn fit_lines(
    p: &Painter,
    text: &str,
    face: Face,
    most: f32,
    least: f32,
    lead: f32,
    max: f32,
    height: f32,
    rows: usize,
) -> (Vec<String>, f32) {
    let (lines, size, _) = fit_all(p, text, face, most, least, lead, max, height, rows);
    (lines, size)
}

/// The same, and whether all of the text is there.
#[allow(clippy::too_many_arguments)]
pub fn fit_all(
    p: &Painter,
    text: &str,
    face: Face,
    most: f32,
    least: f32,
    lead: f32,
    max: f32,
    height: f32,
    rows: usize,
) -> (Vec<String>, f32, bool) {
    let mut size = most.max(least);
    loop {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let can = ((height / (size * lead)).floor() as usize).clamp(1, rows.max(1));
        let g = job(
            p,
            text,
            style(face, REF, Color32::WHITE),
            max * REF / size * 0.99,
            can,
            false,
        );
        if !g.elided || size <= least {
            return (
                g.rows
                    .iter()
                    .map(|r| r.text().trim_end().to_owned())
                    .collect(),
                size,
                !g.elided,
            );
        }
        size = (size * 0.93).max(least);
    }
}
