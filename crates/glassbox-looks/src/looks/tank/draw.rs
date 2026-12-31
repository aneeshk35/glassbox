//! Flat drawing for what is around the water: enamel, wood, labels, buttons, the snail.

use std::sync::Arc;

use egui::epaint::{Shadow, Vertex};
use egui::{Align2, Color32, Mesh, Painter, Pos2, Rect, Shape, Vec2, pos2, vec2};

use crate::kit::code::{CodeStyle, Syntax, TermStyle};
use crate::kit::text::{self, Font};
use crate::kit::{Affine, Face, Ink, Paint, Path, blend, fade, hash01, rgb};
use crate::story::{Kind, Step};

pub const BOLD: Face = Face::new(Font::HindBold, 700);
pub const TEXT: Face = Face::new(Font::HindMedium, 500);
pub const MONO: Face = Face::new(Font::Inconsolata, 500);
pub const MONO_BOLD: Face = Face::new(Font::Inconsolata, 750);

/// The one colour that means "needs you".
pub const PINK: Color32 = rgb(0x00d6_006c);
const PINK_DEEP: Color32 = rgb(0x0096_004b);
pub const WHITE: Color32 = Color32::WHITE;

/// The lid and what goes with it.
#[derive(Clone, Copy, PartialEq)]
pub struct Theme {
    pub wood: bool,
    pub dark: bool,
    /// Down the lid and down the cabinet.
    pub metal: [Color32; 4],
    pub edge: Color32,
    pub gloss: f32,
    /// The bright strip where lid and water meet.
    pub trim: [Color32; 3],
    /// Words, quieter words, what is being worked on.
    pub ink: Color32,
    pub soft: Color32,
    pub name: Color32,
    pub good: Color32,
    pub bad: Color32,
    /// Panels: ground, card, its head (top, bottom), lines.
    pub panel: Color32,
    pub card: Color32,
    pub head: [Color32; 2],
    pub line: Color32,
    /// A row being worked on: ground and edge.
    pub live: [Color32; 2],
    /// Words straight on the lid.
    pub on_lid: Color32,
    pub on_lid_soft: Color32,
    pub on_lid_good: Color32,
    pub on_lid_bad: Color32,
    /// Behind it all: the wall and the shelf.
    pub wall: [Color32; 2],
    pub syntax: Syntax,
}

const LIGHT_CODE: Syntax = Syntax {
    plain: rgb(0x000b_2a3c),
    keyword: rgb(0x000a_5aa8),
    string: rgb(0x000a_6b2f),
    number: rgb(0x008a_3b00),
    comment: rgb(0x004f_6b7c),
    function: rgb(0x0007_5f7a),
    types: rgb(0x0068_3aa8),
    punct: rgb(0x0034_5467),
};
const DARK_CODE: Syntax = Syntax {
    plain: rgb(0x00e4_f1f8),
    keyword: rgb(0x007c_c4ff),
    string: rgb(0x0093_e3a4),
    number: rgb(0x00ff_c07a),
    comment: rgb(0x0092_adbd),
    function: rgb(0x0078_e0ee),
    types: rgb(0x00c9_b0ff),
    punct: rgb(0x00b4_c9d6),
};

pub fn theme(lid: &str) -> Theme {
    let light = Theme {
        wood: false,
        dark: false,
        metal: [
            rgb(0x00ff_ffff),
            rgb(0x00ef_f8fc),
            rgb(0x00cf_e3ed),
            rgb(0x00a9_c8d8),
        ],
        edge: rgb(0x008f_b4c6),
        gloss: 0.95,
        trim: [rgb(0x008f_e9f6), rgb(0x0025_b3d6), rgb(0x000a_7fae)],
        ink: rgb(0x0006_324f),
        soft: rgb(0x0035_607a),
        name: rgb(0x000a_6397),
        good: rgb(0x000c_7030),
        bad: rgb(0x00b8_121f),
        panel: rgb(0x00f5_fbfe),
        card: WHITE,
        head: [rgb(0x00d9_f1fa), rgb(0x00b9_e3f2)],
        line: rgb(0x008f_c7dd),
        live: [WHITE, rgb(0x0015_83c7)],
        on_lid: rgb(0x0006_324f),
        on_lid_soft: rgb(0x001c_4a63),
        on_lid_good: rgb(0x000c_7030),
        on_lid_bad: rgb(0x00b8_121f),
        wall: [rgb(0x00e9_f7fc), rgb(0x00a9_d3e6)],
        syntax: LIGHT_CODE,
    };
    match lid {
        "wood" => Theme {
            wood: true,
            metal: [
                rgb(0x00c0_8044),
                rgb(0x00a0_622c),
                rgb(0x0088_4e20),
                rgb(0x0067_3812),
            ],
            edge: rgb(0x005c_3212),
            gloss: 0.34,
            trim: [rgb(0x00ff_e9a6), rgb(0x00e0_ac3c), rgb(0x0095_661a)],
            on_lid: rgb(0x00ff_f6e6),
            on_lid_soft: rgb(0x00ff_ead0),
            on_lid_good: rgb(0x00d4_ff9e),
            on_lid_bad: rgb(0x00ff_d0b8),
            panel: rgb(0x00fd_f8ee),
            card: rgb(0x00ff_fdf8),
            head: [rgb(0x00f8_e7c8), rgb(0x00ec_d0a0)],
            line: rgb(0x00c8_a26a),
            ink: rgb(0x0032_1d0c),
            soft: rgb(0x0068_4a30),
            live: [WHITE, rgb(0x00b2_6a1e)],
            wall: [rgb(0x00f7_efe2), rgb(0x00d9_c6a8)],
            ..light
        },
        "black" => Theme {
            dark: true,
            metal: [
                rgb(0x003c_464e),
                rgb(0x0022_2a31),
                rgb(0x0014_1a1f),
                rgb(0x000a_0e12),
            ],
            edge: rgb(0x0002_0406),
            gloss: 0.22,
            trim: [rgb(0x00f4_f8fa), rgb(0x00a2_b2bc), rgb(0x0052_616b)],
            ink: rgb(0x00ee_f7fc),
            soft: rgb(0x00a9_c1cf),
            name: rgb(0x0084_d2ff),
            good: rgb(0x0078_e096),
            bad: rgb(0x00ff_938c),
            panel: rgb(0x0012_1b22),
            card: rgb(0x0015_2029),
            head: [rgb(0x002c_3d49), rgb(0x0021_2f39)],
            line: rgb(0x003b_5160),
            live: [rgb(0x001f_323f), rgb(0x005c_c0f5)],
            on_lid: rgb(0x00ee_f7fc),
            on_lid_soft: rgb(0x00b6_cad6),
            on_lid_good: rgb(0x0078_e096),
            on_lid_bad: rgb(0x00ff_938c),
            wall: [rgb(0x0039_4751), rgb(0x001c_252c)],
            syntax: DARK_CODE,
            ..light
        },
        _ => light,
    }
}

impl Theme {
    pub fn code(&self, size: f32) -> CodeStyle {
        CodeStyle {
            face: MONO,
            size,
            lead: 1.30,
            syntax: self.syntax,
            numbers: Some(self.soft),
            wash: Some(if self.dark {
                rgb(0x001b_3a2c)
            } else {
                rgb(0x00e6_f6e6)
            }),
            caret: rgb(0x00f0_532d),
        }
    }
    pub fn term(&self, size: f32) -> TermStyle {
        TermStyle {
            face: MONO,
            size,
            lead: 1.42,
            ink: self.syntax.plain,
            good: self.good,
            bad: self.bad,
        }
    }
}

/// The colour of a kind of step: on its badge, and as sand.
pub fn badge(kind: Kind) -> Color32 {
    match kind {
        Kind::Prompt => rgb(0x000b_63a5),
        Kind::Think => rgb(0x0068_7885),
        Kind::Read => rgb(0x0015_83c7),
        Kind::Search | Kind::Web => rgb(0x0009_8388),
        Kind::Spawn => rgb(0x005c_7f12),
        Kind::Edit => rgb(0x0016_863a),
        Kind::Run => rgb(0x00a8_6a00),
        Kind::Tool => rgb(0x0066_4bb8),
        Kind::Reply => rgb(0x00b2_7a00),
    }
}
pub const BAD: Color32 = rgb(0x00cf_1020);

pub fn sand(kind: Kind) -> Color32 {
    match kind {
        Kind::Prompt => rgb(0x002f_8fd6),
        Kind::Think => rgb(0x00a9_b4bb),
        Kind::Read => rgb(0x0039_a4e6),
        Kind::Search | Kind::Web => rgb(0x0012_b3b0),
        Kind::Spawn => rgb(0x0093_bf2a),
        Kind::Edit => rgb(0x002f_ae4c),
        Kind::Run => rgb(0x00f0_a81e),
        Kind::Tool => rgb(0x008b_70dc),
        Kind::Reply => rgb(0x00ff_c93a),
    }
}
pub fn sand_of(s: &Step) -> Color32 {
    if s.failed() {
        rgb(0x00e0_232f)
    } else {
        sand(s.kind)
    }
}

fn glyph(kind: Kind) -> &'static str {
    match kind {
        Kind::Prompt => "M3 4h10v6H8l-3 3v-3H3z",
        Kind::Think => "M4 8h1.6M7.2 8h1.6M10.4 8H12",
        Kind::Read => {
            "M8 4.5C6.5 3.4 4.6 3.2 3 3.5v8.6c1.7-.3 3.5 0 5 1 1.5-1 3.3-1.3 5-1V3.5C11.4 3.2 9.5 3.4 8 4.5zM8 4.5v8.4"
        }
        Kind::Search => "M7 3a4 4 0 1 0 0 8 4 4 0 0 0 0-8zM10 10l3.2 3.2",
        Kind::Web => {
            "M8 2.7a5.3 5.3 0 1 0 0 10.6A5.3 5.3 0 0 0 8 2.7zM2.7 8h10.6M8 2.7c-3 3-3 7.6 0 10.6 3-3 3-7.6 0-10.6"
        }
        Kind::Spawn => "M8 3v10M3 8h10",
        Kind::Edit => "M3.5 12.5l.6-2.6 6.4-6.4 2 2-6.4 6.4zM9.2 4.8l2 2",
        Kind::Run => "M3.5 4.5L7 8l-3.5 3.5M8.5 12H13",
        Kind::Tool => {
            "M10.6 3.2a3 3 0 0 0-3.9 3.7L3 10.6 5.4 13l3.7-3.7a3 3 0 0 0 3.7-3.9L10.9 7.3 9 7l-.3-1.900z"
        }
        Kind::Reply => "M3 8.5l3.5 3.5L13 4.5",
    }
}

/// What a badge says beyond its kind.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Plain,
    Failed,
    Asks,
}

/// A round badge with a sign for the kind of step.
pub fn orb(ink: &mut Ink, c: Pos2, r: f32, kind: Kind, mark: Mark) {
    let (color, d) = match mark {
        Mark::Plain => (badge(kind), glyph(kind)),
        Mark::Failed => (BAD, "M4 4l8 8M12 4l-8 8"),
        Mark::Asks => (PINK, "M8 3v6.5M8 12.2v.3"),
    };
    let ball = Path::circle(c, r);
    ink.fill(
        &ball,
        Paint::down(
            Rect::from_center_size(c, Vec2::splat(r * 2.0)),
            blend(color, WHITE, 0.10),
            blend(color, Color32::BLACK, 0.10),
        ),
    );
    ink.fill(
        &Path::ellipse(c - vec2(0.0, r * 0.52), r * 0.66, r * 0.33),
        fade(WHITE, 0.30),
    );
    let s = r / 8.0 * 0.76;
    let sign = Path::svg(d).transform(
        &Affine::shift(vec2(-8.0, -8.0))
            .then(Affine::scale(s, s))
            .then(Affine::shift(c.to_vec2())),
    );
    ink.stroke(&sign, 1.75 * s, WHITE);
}

/// The colours of a helper's fish as a small sign: body, edge.
pub fn small_fish_colours(agent: usize, tang: bool) -> (Color32, Color32) {
    match (agent.wrapping_sub(1)) % 4 {
        0 => (rgb(0x00ff_c400), rgb(0x0010_203a)),
        1 if tang => (rgb(0x0062_b81c), rgb(0x00d8_7c08)),
        1 => (rgb(0x001b_5fe0), rgb(0x00d8_a800)),
        2 => (rgb(0x0012_a58c), rgb(0x0004_5048)),
        _ => (rgb(0x00d6_ecfa), rgb(0x0018_3a6e)),
    }
}

/// A small fish that swims left, `w` wide.
pub fn small_fish(ink: &mut Ink, at: Pos2, w: f32, body: Color32, edge: Color32, tall: bool) {
    let d = if tall {
        "M1 7Q6 -2 12 6L18 1.5V12.5L12 8Q6 16 1 7z"
    } else {
        "M1 7Q7 1.5 13 6L18.5 2.5V11.5L13 8Q7 12.5 1 7z"
    };
    let s = w / 20.0;
    let m = Affine::shift(vec2(-10.0, -7.0))
        .then(Affine::scale(s, s))
        .then(Affine::shift(at.to_vec2()));
    let p = Path::svg(d).transform(&m);
    ink.fill(&p, body);
    ink.stroke(&p, s.max(0.8), edge);
    ink.fill(
        &Path::circle(m.apply(pos2(5.0, 6.0)), 1.2 * s),
        rgb(0x0006_202f),
    );
}

/// Adds a rounded box with colours down it to `m`. `stops` are (0..1, colour), in order.
pub fn plate(m: &mut Mesh, r: Rect, radius: [f32; 4], stops: &[(f32, Color32)], px: f32) {
    if !r.is_positive() || stops.is_empty() {
        return;
    }
    let [tl, tr, br, bl] = radius.map(|v| v.clamp(0.0, (r.width() / 2.0).max(0.0)));
    // Corners above one another must fit; a corner alone may be higher than the box.
    let k = (r.height() / (tl + bl).max(tr + br).max(0.01)).min(1.0);
    let k = if (bl.max(br)) > 0.0 && tl.max(tr) > 0.0 {
        k
    } else {
        1.0
    };
    let [tl, tr, br, bl] = [tl * k, tr * k, br * k, bl * k];
    let color = |y: f32| {
        let t = (y - r.top()) / r.height();
        let i = stops.partition_point(|s| s.0 <= t);
        if i == 0 {
            return stops[0].1;
        }
        let a = stops[i - 1];
        match stops.get(i) {
            Some(b) => blend(a.1, b.1, (t - a.0) / (b.0 - a.0).max(1.0e-4)),
            None => a.1,
        }
    };
    let mut ys: Vec<f32> = stops.iter().map(|s| r.top() + s.0 * r.height()).collect();
    for (rad, top) in [(tl.max(tr), true), (bl.max(br), false)] {
        for k in 0..=7 {
            #[allow(clippy::cast_precision_loss)]
            let a = k as f32 / 7.0 * std::f32::consts::FRAC_PI_2;
            let d = rad * (1.0 - a.cos());
            ys.push(if top { r.top() + d } else { r.bottom() - d });
        }
    }
    ys.retain(|y| *y >= r.top() - 0.01 && *y <= r.bottom() + 0.01);
    ys.sort_by(f32::total_cmp);
    ys.dedup_by(|a, b| (*a - *b).abs() < 0.05);
    let inset = |y: f32, rad: f32, top: bool| {
        let d = if top {
            r.top() + rad - y
        } else {
            y - (r.bottom() - rad)
        };
        if d <= 0.0 || rad <= 0.0 {
            0.0
        } else {
            rad - (rad * rad - d.min(rad).powi(2)).max(0.0).sqrt()
        }
    };
    let h = px * 0.5;
    let mut rows: Vec<(f32, f32, f32, Color32, bool)> = Vec::new();
    for y in &ys {
        let l = r.left() + inset(*y, tl, true).max(inset(*y, bl, false));
        let e = r.right() - inset(*y, tr, true).max(inset(*y, br, false));
        rows.push((*y, l, e, color(*y), true));
    }
    let (Some(first), Some(last)) = (rows.first().copied(), rows.last().copied()) else {
        return;
    };
    rows.insert(0, (first.0 - h, first.1, first.2, first.3, false));
    rows.push((last.0 + h, last.1, last.2, last.3, false));
    rows[1].0 += h;
    let n = rows.len();
    rows[n - 2].0 -= h;
    #[allow(clippy::cast_possible_truncation)]
    let base = m.vertices.len() as u32;
    for (y, l, e, c, solid) in rows {
        let inner = if solid { c } else { Color32::TRANSPARENT };
        for (x, c) in [
            (l - h, Color32::TRANSPARENT),
            (l + h, inner),
            (e - h, inner),
            (e + h, Color32::TRANSPARENT),
        ] {
            m.vertices.push(Vertex {
                pos: pos2(x, y),
                uv: egui::epaint::WHITE_UV,
                color: c,
            });
        }
    }
    #[allow(clippy::cast_possible_truncation)]
    for k in 0..n as u32 - 1 {
        for j in 0..3 {
            let a = base + k * 4 + j;
            m.indices.extend([a, a + 1, a + 4, a + 1, a + 5, a + 4]);
        }
    }
}

/// The same, painted at once.
pub fn put_plate(p: &Painter, r: Rect, radius: f32, stops: &[(f32, Color32)]) {
    let mut m = Mesh::default();
    plate(&mut m, r, [radius; 4], stops, 1.0 / p.pixels_per_point());
    p.add(Shape::mesh(m));
}

/// A soft shadow under a box.
pub fn shadow(p: &Painter, r: Rect, radius: f32, down: f32, blur: f32, color: Color32) {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let s = Shadow {
        offset: [0, down.round().clamp(-100.0, 100.0) as i8],
        blur: blur.round().clamp(0.0, 200.0) as u8,
        spread: 0,
        color,
    };
    p.add(s.as_shape(r, radius));
}

/// Words with the middle of their capitals at the height of `at`: this font's own box sits high.
pub fn words(
    p: &Painter,
    at: Pos2,
    side: Align2,
    s: &str,
    face: Face,
    size: f32,
    color: Color32,
) -> Rect {
    let g = text::galley(p, s, face, size, color);
    lay(p, at, side, g, color)
}

/// The same for text that must not be wider than `max`.
#[allow(clippy::too_many_arguments)]
pub fn words_fit(
    p: &Painter,
    at: Pos2,
    side: Align2,
    s: &str,
    face: Face,
    size: f32,
    min: f32,
    max: f32,
    color: Color32,
) -> Rect {
    if max < min * 1.2 {
        return Rect::from_min_size(at, Vec2::ZERO);
    }
    let (s, size) = text::fit(p, s, face, size, min, max);
    words(p, at, side, &s, face, size, color)
}

/// Puts a laid-out line down with the middle of its letters at the height of `at`.
pub fn lay(p: &Painter, at: Pos2, side: Align2, g: Arc<egui::Galley>, color: Color32) -> Rect {
    lay_seen(p, at, side, g, color, 1.0)
}

/// The same, see-through: laid-out words keep their own colours, so those cannot fade by colour.
pub fn lay_seen(
    p: &Painter,
    at: Pos2,
    side: Align2,
    g: Arc<egui::Galley>,
    color: Color32,
    seen: f32,
) -> Rect {
    let font = g.job.sections.first().map(|s| s.format.font_id.clone());
    // Hind's letters sit high in their line.
    let down = font.map_or(0.0, |f| {
        if f.family.to_string().contains("Hind") {
            f.size * 0.06
        } else {
            0.0
        }
    });
    let r = side.anchor_size(at + vec2(0.0, down), g.size());
    p.add(egui::epaint::TextShape::new(r.min, g, color).with_opacity_factor(seen));
    r
}

/// Several pieces of text in a row, each with its own face, size and colour; returns the width.
pub struct Run<'a> {
    pub s: &'a str,
    pub face: Face,
    pub color: Color32,
}

/// Lays pieces on one line (all of one size).
pub fn runs(p: &Painter, size: f32, parts: &[Run]) -> Arc<egui::Galley> {
    use egui::text::{LayoutJob, TextFormat, TextWrapping};
    let mut job = LayoutJob {
        wrap: TextWrapping::no_max_width(),
        break_on_newline: false,
        ..LayoutJob::default()
    };
    let size = (size * 2.0).round() / 2.0;
    for r in parts {
        job.append(
            r.s,
            0.0,
            TextFormat {
                font_id: r.face.id(size),
                color: r.color,
                ..TextFormat::default()
            },
        );
    }
    p.layout_job(job)
}

/// "+18 −4" in green and red. A count of zero says nothing, so it is left out.
pub fn diff(
    p: &Painter,
    size: f32,
    add: u32,
    del: u32,
    good: Color32,
    bad: Color32,
) -> Arc<egui::Galley> {
    let more = if add > 0 {
        format!("+{add}")
    } else {
        String::new()
    };
    let less = match (add, del) {
        (_, 0) => String::new(),
        (0, d) => format!("\u{2212}{d}"),
        (_, d) => format!(" \u{2212}{d}"),
    };
    let part = |s, color| Run {
        s,
        face: BOLD,
        color,
    };
    runs(p, size, &[part(&more, good), part(&less, bad)])
}

/// A glossy button. Pink with white words, or white with pink ones.
pub fn gel(p: &Painter, r: Rect, pink: bool, down: bool, hover: bool) {
    let r = if down {
        r.translate(vec2(0.0, r.height() * 0.03))
    } else {
        r
    };
    let rad = r.height() / 2.0;
    shadow(
        p,
        r,
        rad,
        r.height() * 0.09,
        r.height() * 0.16,
        Color32::from_black_alpha(95),
    );
    let lift = |c: Color32| if hover { blend(c, WHITE, 0.10) } else { c };
    let stops = if pink {
        [
            (0.0, lift(rgb(0x00c4_0063))),
            (0.48, lift(rgb(0x00c9_0065))),
            (0.75, lift(rgb(0x00e3_117d))),
            (1.0, lift(rgb(0x00ff_5fb0))),
        ]
    } else {
        [
            (0.0, rgb(0x00ff_e9f4)),
            (0.45, WHITE),
            (0.70, WHITE),
            (1.0, rgb(0x00ff_d3e8)),
        ]
    };
    put_plate(p, r, rad, &stops);
    if pink {
        let gloss = Rect::from_min_max(
            r.min + vec2(rad * 0.42, r.height() * 0.055),
            pos2(r.right() - rad * 0.42, r.top() + r.height() * 0.37),
        );
        put_plate(
            p,
            gloss,
            gloss.height() / 2.0,
            &[(0.0, fade(WHITE, 0.62)), (1.0, fade(WHITE, 0.06))],
        );
        let mut ink = Ink::new(p.pixels_per_point());
        let w = (r.height() * 0.026).max(1.0);
        ink.stroke(&Path::rounded(r.shrink(w / 2.0), rad), w, PINK_DEEP);
        ink.paint(p);
    }
}

/// The strip of light where glass meets lid and cabinet.
pub fn trim(m: &mut Mesh, r: Rect, t: &Theme, px: f32) {
    let rad = [r.height() * 0.3; 4];
    plate(
        m,
        r,
        rad,
        &[(0.0, t.trim[0]), (0.4, t.trim[1]), (1.0, t.trim[2])],
        px,
    );
    let shine = Rect::from_min_max(
        r.min + vec2(r.height() * 0.5, r.height() * 0.14),
        pos2(r.right() - r.height() * 0.5, r.top() + r.height() * 0.38),
    );
    plate(
        m,
        shine,
        [shine.height() / 2.0; 4],
        &[(0.0, fade(WHITE, 0.72)), (1.0, fade(WHITE, 0.45))],
        px,
    );
}

/// Long wavy lines of wood across `r`.
pub fn grain(ink: &mut Ink, r: Rect, seed: u32, u: f32) {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let n = (r.height() / (4.6 * u)).clamp(6.0, 60.0) as u32;
    for k in 0..n {
        let h = |i: u32| hash01(seed * 977 + k * 31 + i);
        #[allow(clippy::cast_precision_loss)]
        let y = r.top() + (k as f32 + 0.3 + 0.4 * h(0)) / n as f32 * r.height();
        let (amp, len, ph) = (
            (1.0 + 3.0 * h(1)) * u,
            (260.0 + 420.0 * h(2)) * u,
            h(3) * std::f32::consts::TAU,
        );
        let (from, to) = (h(4) * 0.4 - 0.15, 0.75 + h(5) * 0.45);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let steps = ((r.width() / (46.0 * u)) as usize).clamp(6, 80);
        let pts: Vec<Pos2> = (0..=steps)
            .map(|i| {
                #[allow(clippy::cast_precision_loss)]
                let f = i as f32 / steps as f32;
                let x = r.left() + (from + (to - from) * f).clamp(0.002, 0.998) * r.width();
                let v = (x / len * std::f32::consts::TAU + ph).sin()
                    + 0.4 * (x / len * 15.0 + ph * 2.0).sin();
                pos2(x, (y + v * amp).min(r.bottom() - u).max(r.top() + u))
            })
            .collect();
        let dark = h(6) > 0.30;
        let c = if dark {
            rgb(0x0055_2b0e)
        } else {
            rgb(0x00ff_dca8)
        };
        ink.stroke(
            &Path::smooth(&pts, false),
            (0.7 + 1.5 * h(7)) * u,
            fade(c, 0.10 + 0.16 * h(8)),
        );
    }
}

pub const SNAIL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 76 58"><defs><radialGradient id="sh" cx=".38" cy=".3" r=".85"><stop offset="0" stop-color="#fff6d2"/><stop offset=".3" stop-color="#ffcf5a"/><stop offset=".72" stop-color="#d9821a"/><stop offset="1" stop-color="#8a4206"/></radialGradient><linearGradient id="sn" x1="0" x2="0" y1="0" y2="1"><stop offset="0" stop-color="#fff3dc"/><stop offset="1" stop-color="#d79a63"/></linearGradient></defs>
<ellipse cx="38" cy="54" rx="33" ry="3.5" fill="#4a2c00" opacity=".35"/><path d="M4 53 Q14 45 26 45 H50 Q56 44 57 34 Q58 24 65 25 Q73 27 72 37 Q71 53 58 53z" fill="url(#sn)" stroke="#8f5a2b" stroke-width="1.2"/><path d="M63 27 Q61 17 58 13 M68 27 Q70 17 72 12" stroke="#c98a56" stroke-width="3" fill="none" stroke-linecap="round"/><circle cx="58" cy="12" r="3.6" fill="#fff" stroke="#8f5a2b"/><circle cx="72" cy="11" r="3.6" fill="#fff" stroke="#8f5a2b"/><circle cx="59" cy="12" r="1.7" fill="#10202a"/><circle cx="73" cy="11" r="1.7" fill="#10202a"/><path d="M63 40 q3.5 2.5 6 -.5" stroke="#7a431a" stroke-width="1.5" fill="none" stroke-linecap="round"/>
<circle cx="32" cy="27" r="22.5" fill="url(#sh)" stroke="#7a3a05" stroke-width="1.3"/><path d="M32 27 q3 -5 7 -1 q4 7 -4 11 q-11 4 -15 -7 q-2 -14 11 -17 q16 -1 19 13 q1 8 -4 14" fill="none" stroke="#8a4206" stroke-width="2.6" stroke-linecap="round" opacity=".75"/><ellipse cx="25" cy="13.5" rx="10" ry="4.6" fill="#fff" opacity=".8" transform="rotate(-24 25 13.5)"/></svg>"##;

/// A suction cup that holds a sign to the glass.
pub const CUP: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 54 54"><defs><radialGradient id="c" cx=".4" cy=".35" r=".7"><stop offset="0" stop-color="#fff"/><stop offset=".5" stop-color="#bfe9f4"/><stop offset="1" stop-color="#5fb4cd"/></radialGradient></defs><circle cx="27" cy="29" r="23" fill="#063a57" opacity=".25"/><circle cx="27" cy="27" r="23" fill="url(#c)" stroke="#3a93b0"/><circle cx="27" cy="27" r="11" fill="#e9fbff" stroke="#6bb9d0"/><ellipse cx="20" cy="15" rx="9" ry="4.5" fill="#fff" opacity=".9" transform="rotate(-28 20 15)"/><circle cx="25" cy="24" r="4" fill="#fff"/></svg>"##;

/// Shine on the front glass: slanted bands of light, fading down.
pub fn shine(ink: &mut Ink, r: Rect, u: f32, strength: f32) {
    let h = r.height();
    for (x, w, a) in [
        (0.03, 0.195, 0.19),
        (0.256, 0.042, 0.14),
        (0.86, 0.12, 0.10),
    ] {
        let x0 = r.left() + x * r.width();
        let (w, lean) = (w * r.width(), h * 0.40);
        let y = r.top() + 18.0 * u;
        let quad = [
            pos2(x0, y),
            pos2(x0 + w, y),
            pos2((x0 + w - lean).max(r.left()), r.bottom()),
            pos2((x0 - lean).max(r.left()), r.bottom()),
        ];
        ink.fill(
            &Path::poly(&quad, true),
            Paint::Linear {
                from: pos2(x0, y),
                to: pos2(x0 + h * 0.12, r.top() + h * 0.86),
                a: fade(WHITE, a * strength),
                b: fade(WHITE, 0.0),
            },
        );
    }
}

/// The upright edge of the glass.
pub fn glass_edge(m: &mut Mesh, r: Rect, flip: bool) {
    let stops = [
        (0.0, rgb(0x000b_6d74)),
        (0.18, rgb(0x00ae_f4ee)),
        (0.45, fade(rgb(0x003f_b9bd), 0.85)),
        (0.8, fade(rgb(0x00e8_ffff), 0.9)),
        (1.0, fade(rgb(0x000c_7f92), 0.55)),
    ];
    #[allow(clippy::cast_possible_truncation)]
    let base = m.vertices.len() as u32;
    for (t, c) in stops {
        let x = if flip {
            r.right() - t * r.width()
        } else {
            r.left() + t * r.width()
        };
        for y in [r.top(), r.bottom()] {
            m.vertices.push(Vertex {
                pos: pos2(x, y),
                uv: egui::epaint::WHITE_UV,
                color: c,
            });
        }
    }
    for k in 0..4 {
        let a = base + k * 2;
        m.indices.extend([a, a + 1, a + 2, a + 1, a + 3, a + 2]);
    }
}
