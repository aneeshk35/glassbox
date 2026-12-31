//! What is pasted on a poster: the level sheet with real code or output, helpers' stickers, the
//! list of files, the sheet of totals, and strips of ordinary text.

use std::sync::Arc;

use egui::{Align2, Color32, Galley, Painter, Pos2, Rect, Shape, Vec2, pos2, vec2};
use glassbox_core::highlight::{LineState, TokenKind, highlight_line};

use super::cut::{Board, Inks, Note, Pen, Quad, torn};
use super::letters::{self, BLACK, Hand, count};
use crate::host::Cx;
use crate::kit::text::{self, Font};
use crate::kit::{Affine, Face, code, fade, mix};
use crate::story::{Code, File, Mood, Story, Term};

pub const BOLD: Face = Face::new(Font::Sofia, 800);
pub const MONO: Face = Face::new(Font::OverpassMono, 500);
pub const MONO_BOLD: Face = Face::new(Font::OverpassMono, 800);

/// `t` no wider than `w`: smaller down to `min`, then without its middle (names end in what tells
/// them apart).
pub fn squeeze(p: &Painter, t: &str, face: Face, size: f32, min: f32, w: f32) -> (String, f32) {
    let own = text::width(p, t, face, size);
    if own <= w || own <= 0.0 {
        return (t.to_owned(), size);
    }
    let s = (size * w / own * 0.99).max(min.min(size));
    let own = text::width(p, t, face, s);
    if own <= w {
        return (t.to_owned(), s);
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let mut n = (t.chars().count() as f32 * w / own) as usize;
    loop {
        let short = if n < 5 {
            t.chars().take(n.max(1)).collect::<String>() + "\u{2026}"
        } else {
            letters::shorten(t, n)
        };
        if n <= 1 || text::width(p, &short, face, s) <= w {
            return (short, s);
        }
        n -= 1;
    }
}

/// Draws `t` on one line, squeezed into `w`.
#[allow(clippy::too_many_arguments)]
pub fn line(
    p: &Painter,
    at: Pos2,
    anchor: Align2,
    t: &str,
    face: Face,
    size: f32,
    min: f32,
    w: f32,
    c: Color32,
) -> Rect {
    if w < 8.0 {
        return Rect::from_min_size(at, Vec2::ZERO);
    }
    let (t, s) = squeeze(p, t, face, size, min, w);
    text::put(p, at, anchor, &t, face, s, c)
}

/// A sheet of paper with torn edges and a printed shadow.
pub fn paper(b: &mut Board, id: u32, r: Rect, seed: u32, by: Vec2, solid: bool, drop: f32) {
    let (k, w) = (b.ink.k, b.ink.w);
    let step = 9.0_f32.max(4.0 / b.k());
    b.moved(id, (0.0, drop), |p| {
        let s = r.translate(by);
        if solid {
            p.poly(&torn(s, 4.0, seed, step), k);
        } else {
            p.dots(s.shrink(1.0), 6.6_f32.max(5.0 / p.k()), 35.0, k, |x, y| {
                // The sheet covers the rest: no dots to draw there.
                let under = r.shrink(14.0).contains(pos2(x, y));
                if under { 0.0 } else { 0.52 }
            });
        }
        p.poly(&torn(r, 4.0, seed, step), w);
    });
}

/// How much larger a small piece of code can be printed on a large sheet (1 to 1.5). It goes by
/// the whole change, so nothing grows or shrinks while it is typed.
pub fn roomy(p: &Painter, r: Rect, c: &Code, size: f32) -> f32 {
    let (from, to) = c.changed;
    let lines = c
        .lines
        .get(from.saturating_sub(2)..to.max(from).min(c.lines.len()));
    let longest = lines
        .unwrap_or_default()
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(0);
    let one = text::width(p, "0", MONO, 100.0) / 100.0 * size;
    let wide = r.width() / (count(longest.max(24)) + 2.0) / one.max(0.1);
    let high = r.height() / (count(to.saturating_sub(from)) + 5.0) / (size * CODE_LEAD);
    wide.min(high).clamp(1.0, 1.5)
}

/// Line height of code.
const CODE_LEAD: f32 = 1.36;

/// Real code on the sheet.
pub fn show_code(p: &Painter, r: Rect, c: &Code, size: f32, ink: Inks, cx: &mut Cx) {
    // `text` draws in half points; the marks below must fall on the same places.
    let size = (size * 2.0).round() / 2.0;
    let style = code::CodeStyle {
        face: MONO,
        size,
        lead: CODE_LEAD,
        syntax: code::Syntax {
            // Printed again below, fat.
            keyword: Color32::TRANSPARENT,
            comment: fade(ink.k, 0.62),
            ..code::Syntax::one(ink.k)
        },
        numbers: None,
        wash: None,
        caret: Color32::TRANSPARENT,
    };
    // On a low sheet the line being written is the last one: no empty rows are kept below it.
    let row = size * style.lead;
    let view = r;
    let r = if view.height() < row * 8.0 {
        Rect::from_min_max(view.min, view.max + vec2(0.0, row * 2.0))
    } else {
        view
    };
    let p = &p.with_clip_rect(view.intersect(p.clip_rect()));
    // Words in quotes are marked like with a marker pen, under the text.
    let under = p.add(Shape::Noop);
    let spot = code::code(p, r, c, &style, cx);
    let clip = p.with_clip_rect(view.intersect(p.clip_rect()));
    let mut state = LineState::default();
    let mut marks = Vec::new();
    for i in 0..(spot.top + spot.rows).min(c.lines.len()) {
        let Some(l) = c.lines.get(i) else { break };
        let spans = highlight_line(&c.language, l, &mut state);
        if i < spot.top {
            continue;
        }
        let Some(shown) = c.shown(i) else { continue };
        let y = r.top() + row * (count(i - spot.top) + 0.5);
        for s in spans {
            let (a, b) = (s.start.min(shown.len()), s.end.min(shown.len()));
            let (Some(before), Some(part)) = (shown.get(..a), shown.get(a..b)) else {
                continue;
            };
            if part.is_empty() {
                continue;
            }
            let x = r.left() + text::width(p, before, MONO, size);
            match s.kind {
                TokenKind::String => {
                    let w = text::width(p, &shown[..b], MONO, size) - (x - r.left());
                    let m = Rect::from_min_max(
                        pos2(x, y - row * 0.47),
                        pos2((x + w).min(r.right()), y + row * 0.47),
                    );
                    marks.push(Shape::rect_filled(m, 0.0, ink.y));
                }
                TokenKind::Keyword | TokenKind::Tag => {
                    text::put(
                        &clip,
                        pos2(x, y),
                        Align2::LEFT_CENTER,
                        part,
                        MONO_BOLD,
                        size,
                        ink.k,
                    );
                }
                _ => {}
            }
        }
    }
    if spot.typing {
        let c = Rect::from_min_size(
            spot.caret + vec2(size * 0.08, -size * 0.58),
            vec2(size * 0.62, size * 1.16),
        );
        clip.rect_filled(c, 0.0, ink.k);
    }
    clip.set(under, Shape::Vec(marks));
}

/// What a command printed. Lines that say something failed are printed the other way round, the
/// sum of a good test run is marked.
pub fn show_term(p: &Painter, r: Rect, t: &Term, size: (f32, f32), ink: Inks) {
    if t.shown == 0 || t.lines.is_empty() {
        return;
    }
    // A short output is set large, a long one small.
    let longest = t
        .lines
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(1)
        .max(1);
    let one = text::width(p, "0", MONO, 100.0) / 100.0;
    let by_width = r.width() / (count(longest) + 1.0) / one.max(0.1);
    let by_height = r.height() / count(t.lines.len()) / 1.45;
    let s = by_width.min(by_height).min(size.1).max(size.0.min(size.1));
    let s = (s * 2.0).floor() / 2.0;
    let lead = (r.height() / count(t.lines.len()) / s).clamp(1.42, 2.3);
    let row = s * lead;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = ((r.height() / row).floor() as usize).max(1);
    let shown = &t.lines[..t.shown.min(t.lines.len())];
    let shown = &shown[shown.len().saturating_sub(rows)..];
    let clip = p.with_clip_rect(r.expand2(vec2(s, 0.0)).intersect(p.clip_rect()));
    for (i, l) in shown.iter().enumerate() {
        let paint = match code::verdict(l) {
            Some(false) => ink.k,
            Some(true) if l.contains(" passed") => ink.y,
            _ => continue,
        };
        let w = (text::width(p, l, MONO, s)).min(r.width());
        let y = r.top() + row * (count(i) + 0.5);
        let b = Rect::from_min_max(
            pos2(r.left() - s * 0.5, y - s * 0.86),
            pos2(r.left() + w + s * 0.5, y + s * 0.82),
        );
        clip.rect_filled(b, 0.0, paint);
    }
    let style = code::TermStyle {
        face: MONO,
        size: s,
        lead,
        ink: ink.k,
        good: ink.k,
        bad: ink.w,
    };
    code::term(p, r, t, &style);
}

/// Ordinary text in ordinary words, wrapped (for scripts the big letters lack too).
fn wrapped(
    p: &Painter,
    t: &str,
    face: Face,
    size: f32,
    w: f32,
    rows: usize,
    c: Color32,
) -> Arc<Galley> {
    text::wrapped(p, t, face, size, 1.08, w, rows, c)
}

/// Strips of text over the poster, for words no scissors know.
pub fn notes(p: &Painter, b: &Board, notes: &[Note]) {
    for n in notes {
        let k = b.k();
        let go = b.go(n.delay, 0.36);
        if go <= 0.0 {
            continue;
        }
        let area = Rect::from_min_max(
            b.point((n.area.left(), n.area.top())),
            b.point((n.area.right(), n.area.bottom())),
        );
        // As large as fits, up to what egui draws well.
        let mut size = (n.size * k).clamp(13.0, 58.0);
        let pad = size * 0.35;
        let room = area.width() - pad * 2.0;
        let mut g = wrapped(p, &n.text, BLACK, size, room, n.rows, n.ink);
        while (g.elided || g.size().y + pad > area.height()) && size > 15.0 {
            size *= 0.88;
            g = wrapped(p, &n.text, BLACK, size, room, n.rows, n.ink);
        }
        let box_ = Rect::from_min_size(area.min, g.size() + vec2(pad * 2.0, pad * 0.8))
            .translate(vec2(-(1.0 - go) * (area.right() + 80.0), 0.0));
        let mut pen = b.pen();
        pen.m = Affine::ID;
        let c = |r: Rect, d: Vec2| {
            [
                (r.left() + d.x - 3.0, r.top() + d.y + 2.0),
                (r.right() + d.x + 4.0, r.top() + d.y - 2.0),
                (r.right() + d.x, r.bottom() + d.y + 1.0),
                (r.left() + d.x - 5.0, r.bottom() + d.y - 1.0),
            ]
        };
        pen.poly(
            &c(box_, vec2(7.0, 8.0)),
            if n.ink == n.paper { b.ink.w } else { n.ink },
        );
        pen.poly(&c(box_, Vec2::ZERO), n.paper);
        p.add(Shape::Mesh(pen.done()));
        p.galley(box_.min + vec2(pad, pad * 0.4), g, n.ink);
    }
}

/// A name, a dotted line and a number, as printed in a list.
#[allow(clippy::too_many_arguments)]
pub fn leader(p: &Painter, r: Rect, name: &str, value: &str, size: f32, small: f32, c: Color32) {
    let y = r.center().y;
    let v = text::put(
        p,
        pos2(r.right(), y),
        Align2::RIGHT_CENTER,
        value,
        BLACK,
        size,
        c,
    );
    let n = line(
        p,
        pos2(r.left(), y),
        Align2::LEFT_CENTER,
        name,
        BOLD,
        size,
        small,
        (v.left() - r.left() - size).max(20.0),
        c,
    );
    let (a, b) = (n.right() + size * 0.28, v.left() - size * 0.25);
    let d = (size * 0.13).max(1.2);
    let mut x = b - d;
    let base = y + size * 0.26;
    let mut dots = egui::Mesh::default();
    while x > a {
        dots.add_colored_rect(Rect::from_min_size(pos2(x, base), vec2(d, d)), c);
        x -= d * 2.0;
    }
    p.add(Shape::mesh(dots));
}

/// "+18 −4", "+7", "changed": what came of an edit, without counts of nothing.
pub fn change(add: u32, del: u32) -> String {
    match (add, del) {
        (0, 0) => "changed".to_owned(),
        (_, 0) => format!("+{add}"),
        (0, _) => format!("\u{2212}{del}"),
        _ => format!("+{add} \u{2212}{del}"),
    }
}

/// A task's numbers, as many as are true and more than nothing.
pub(super) fn numbers(story: &Story) -> Vec<(String, &'static str)> {
    let t = &story.totals;
    let mut out = Vec::new();
    if t.add > 0 {
        out.push((
            format!("+{}", t.add),
            if t.add == 1 {
                "line added"
            } else {
                "lines added"
            },
        ));
    }
    if t.del > 0 {
        out.push((
            format!("\u{2212}{}", t.del),
            match (t.add, t.del) {
                (0, 1) => "line removed",
                (0, _) => "lines removed",
                _ => "removed",
            },
        ));
    }
    if let Some(s) = t.tests {
        if s.failed > 0 {
            out.push((
                s.failed.to_string(),
                if s.failed == 1 {
                    "test failed"
                } else {
                    "tests failed"
                },
            ));
        } else if s.passed > 0 {
            out.push((
                s.passed.to_string(),
                if s.passed == 1 {
                    "test passed"
                } else {
                    "tests passed"
                },
            ));
        }
    }
    out.push((crate::host::clock_of(story), "start to end"));
    if t.steps > 0 {
        out.push((
            t.steps.to_string(),
            if t.steps == 1 { "step" } else { "steps" },
        ));
    }
    out
}

/// How the parts of the last sheet lie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lie {
    /// Words at the left, numbers beside them, files under both.
    Beside,
    /// The words take the left half, everything else the right one: for many words.
    Halves,
    /// One under the other.
    Under,
}

/// Everything the last sheet says, and how large it can say it.
struct Sum<'a> {
    p: &'a Painter,
    ink: Inks,
    hand: Hand,
    k: f32,
    small: f32,
    say: &'a str,
    nums: Vec<(String, &'static str)>,
    /// The changed files, those with the most changes first when not all fit.
    files: Vec<&'a File>,
    /// What the command printed that made the task fail.
    out: Option<&'a Term>,
}

/// Lines of the failed command's output on the last sheet, at most.
const LAST_LINES: usize = 6;

impl Sum<'_> {
    fn say_size(&self) -> f32 {
        (36.0 * self.k).max(17.0 * self.small.min(1.1))
    }
    fn label(&self, z: f32) -> f32 {
        (24.0 * self.k).max(12.5 * self.small) * mix(1.0, z, 0.55)
    }
    fn row_size(&self, z: f32) -> f32 {
        (23.0 * self.k).max(12.5 * self.small) * mix(1.0, z, 0.55)
    }
    fn gap(&self, z: f32) -> f32 {
        (26.0 * self.k).max(11.0) * mix(1.0, z, 0.5)
    }
    /// The height of the words at `z` times their size: measured at one size only, or every size
    /// tried would end up in egui's glyph texture.
    fn say_h(&self, w: f32, z: f32) -> f32 {
        if self.say.is_empty() {
            return 0.0;
        }
        let g = text::wrapped(
            self.p,
            self.say,
            BOLD,
            self.say_size(),
            1.0,
            (w / z * 0.985).max(40.0),
            99,
            self.ink.k,
        );
        g.size().y * z
    }
    /// How high the numbers are and how wide each is, when all of them take at most `room`; the
    /// last ones go when they would get too small.
    fn nums_fit(&self, room: f32, z: f32) -> (f32, Vec<f32>) {
        let label = self.label(z);
        let gap = self.gap(z);
        let widths = |tall: f32| -> Vec<f32> {
            self.nums
                .iter()
                .map(|(n, l)| number_w(n, tall).max(text::width(self.p, l, BOLD, label)))
                .collect()
        };
        let total = |w: &[f32]| w.iter().sum::<f32>() + gap * count(w.len().saturating_sub(1));
        let mut tall = (70.0 * self.k).max(30.0) * z;
        let mut w = widths(tall);
        while total(&w) > room && tall > 28.0 {
            tall *= 0.92;
            w = widths(tall);
        }
        while w.len() > 1 && total(&w) > room {
            w.pop();
        }
        (tall, w)
    }
    fn nums_h(&self, tall: f32, z: f32) -> f32 {
        tall + self.label(z) * 1.35
    }
    fn cols(&self, w: f32, z: f32) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = (w / (self.row_size(z) * 12.5)).floor().max(1.0) as usize;
        n.clamp(1, 4).min(self.files.len().max(2))
    }
    /// The room the rule and the files need (a long list is happy with five rows).
    fn files_h(&self, w: f32, z: f32) -> f32 {
        if self.files.is_empty() {
            return 0.0;
        }
        let s = self.row_size(z);
        let rows = self.files.len().div_ceil(self.cols(w, z)).min(5);
        s * 0.95 + s * 1.36 * count(rows)
    }
    fn out_size(&self, z: f32) -> f32 {
        (20.0 * self.k).max(12.0 * self.small) * mix(1.0, z, 0.4)
    }
    fn out_h(&self, z: f32) -> f32 {
        self.out.map_or(0.0, |t| {
            let n = tail(&t.lines).len().min(LAST_LINES);
            self.row_size(z) * 2.4 + self.out_size(z) * 1.5 * count(n)
        })
    }
    fn space(&self, z: f32) -> f32 {
        self.label(z) * 0.6
    }
    /// The width of the words, and of the numbers, when they lie side by side.
    fn split(&self, w: f32, z: f32) -> (f32, f32, Vec<f32>) {
        let (tall, nums) = self.nums_fit(w * 0.56, z);
        let used = nums.iter().sum::<f32>() + self.gap(z) * count(nums.len().saturating_sub(1));
        (w - used - self.gap(z) * 1.8, tall, nums)
    }
    /// How high all of it is.
    fn height(&self, lie: Lie, w: f32, z: f32) -> f32 {
        match lie {
            Lie::Beside => {
                let (say, tall, _) = self.split(w, z);
                let head = self.say_h(say, z).max(self.nums_h(tall, z));
                let low = if self.out.is_some() {
                    self.out_h(z).max(self.files_h(w * 0.36, z))
                } else {
                    self.files_h(w, z)
                };
                head + if low > 0.0 { self.space(z) + low } else { 0.0 }
            }
            Lie::Halves => {
                let half = w * 0.47;
                let (tall, _) = self.nums_fit(half, z);
                let files = self.files_h(half, z);
                let right = self.nums_h(tall, z)
                    + if files > 0.0 {
                        self.space(z) + files
                    } else {
                        0.0
                    };
                let out = self.out_h(z);
                let left = self.say_h(half, z) + if out > 0.0 { self.space(z) + out } else { 0.0 };
                left.max(right)
            }
            Lie::Under => {
                let (tall, _) = self.nums_fit(w, z);
                let say = self.say_h(w, z);
                let mut h = self.nums_h(tall, z);
                if say > 0.0 {
                    h += say + self.space(z);
                }
                for part in [self.files_h(w, z), self.out_h(z)] {
                    if part > 0.0 {
                        h += self.space(z) + part;
                    }
                }
                h
            }
        }
    }
    /// The way to fill `size` with it: as large as goes with every word on it.
    fn best(&self, size: Vec2) -> (Lie, f32) {
        let most = (58.0 / self.say_size()).clamp(1.0, 2.4);
        let steps = |lie: Lie, from: f32, to: f32| {
            (0..40u8)
                .map(|i| from - f32::from(i) * 0.1)
                .take_while(|z| *z >= to)
                .find(|z| self.height(lie, size.x, *z) <= size.y)
                .map(|z| (lie, z))
        };
        if size.x > 700.0 {
            steps(Lie::Beside, most, 1.0)
                .or_else(|| steps(Lie::Halves, most.min(1.4), 0.62))
                .unwrap_or((Lie::Halves, 0.62))
        } else {
            steps(Lie::Under, most, 0.7).unwrap_or((Lie::Under, 0.7))
        }
    }

    /// The words, in at most `h`. Returns how high they are.
    fn draw_say(&self, at: Pos2, w: f32, h: f32, z: f32) -> f32 {
        if self.say.is_empty() || h <= 0.0 {
            return 0.0;
        }
        let size = (self.say_size() * z).max(13.0 * self.small);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rows = (h / size + 0.05).floor().max(1.0) as usize;
        let g = text::wrapped(self.p, self.say, BOLD, size, 1.0, w, rows, self.ink.k);
        let h = g.size().y;
        self.p.galley(at, g, self.ink.k);
        h
    }
    fn draw_nums(&self, b: &Board, at: Pos2, tall: f32, w: &[f32], z: f32) {
        let label = self.label(z);
        let mut x = at.x;
        let mut pen = b.pen();
        pen.m = Affine::ID;
        for ((t, l), w) in self.nums.iter().zip(w) {
            let own = number_w(t, tall);
            pen.word(
                t,
                self.hand,
                &Quad::new((x, at.y, at.y + tall), (x + own, at.y, at.y + tall)),
                self.ink.k,
            );
            text::put(
                self.p,
                pos2(x, at.y + tall + label * 0.15),
                Align2::LEFT_TOP,
                l,
                BOLD,
                label,
                self.ink.k,
            );
            x += w + self.gap(z);
        }
        self.p.add(Shape::Mesh(pen.done()));
    }
    fn rule(&self, r: Rect) {
        self.p.line_segment(
            [r.left_top(), r.right_top()],
            egui::Stroke::new((4.0 * self.k).max(2.0), self.ink.k),
        );
    }
    fn draw_files(&self, r: Rect, z: f32) {
        let fs = self.row_size(z);
        let row = fs * 1.36;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let fit = ((r.height() + 4.0 - fs * 0.5) / row).floor().max(0.0) as usize;
        if fit == 0 || self.files.is_empty() {
            return;
        }
        self.rule(r);
        let cols = self.cols(r.width(), z);
        let slots = fit * cols;
        let n = self.files.len();
        let show = if n > slots { slots - 1 } else { n };
        let between = fs * 1.5;
        let cw = (r.width() - between * count(cols - 1)) / count(cols);
        let place = |i: usize| {
            Rect::from_min_size(
                pos2(
                    r.left() + (cw + between) * count(i % cols),
                    r.top() + fs * 0.5 + row * count(i / cols),
                ),
                vec2(cw, row),
            )
        };
        let mut order = self.files.clone();
        if n > slots {
            order.sort_by_key(|f| std::cmp::Reverse(u64::from(f.add) + u64::from(f.del)));
        }
        let least = (fs * 0.8).max(11.0);
        for (i, f) in order.iter().take(show).enumerate() {
            leader(
                self.p,
                place(i),
                &f.name,
                &change(f.add, f.del),
                fs,
                least,
                self.ink.k,
            );
        }
        if show < n {
            let what = match (show, n - show) {
                (0, _) => "Files changed",
                (_, 1) => "And one more file",
                _ => "And more files",
            };
            let v = (n - show).to_string();
            leader(self.p, place(show), what, &v, fs, least, self.ink.k);
        }
    }
    /// The command that failed and the last it printed.
    fn draw_out(&self, r: Rect, z: f32) {
        let Some(t) = self.out else { return };
        let fs = self.row_size(z);
        let s = self.out_size(z);
        if r.height() < fs * 1.7 {
            return;
        }
        self.rule(r);
        let y = r.top() + fs * 1.05;
        let word = text::put(
            self.p,
            pos2(r.right(), y),
            Align2::RIGHT_CENTER,
            "failed",
            BLACK,
            fs,
            self.ink.k,
        );
        let cmd = t.cmd.lines().next().unwrap_or("").trim();
        let w = word.left() - r.left() - fs;
        let (cmd, cs) = text::fit(self.p, cmd, BLACK, fs, (fs * 0.8).max(11.0), w);
        let at = pos2(r.left(), y);
        text::put(self.p, at, Align2::LEFT_CENTER, &cmd, BLACK, cs, self.ink.k);
        let top = r.top() + fs * 1.95;
        let lines = tail(&t.lines);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let fit = ((r.bottom() - top) / (s * 1.5)).floor().max(0.0) as usize;
        let n = lines.len().min(LAST_LINES).min(fit);
        if n == 0 {
            return;
        }
        let part = Term {
            lines: lines[lines.len() - n..].to_vec(),
            shown: n,
            ..t.clone()
        };
        let r = Rect::from_min_size(
            pos2(r.left() + s * 0.5, top),
            vec2(r.width() - s, s * 1.5 * count(n)),
        );
        show_term(self.p, r, &part, (11.5 * self.small.max(1.0), s), self.ink);
    }
}

/// Whether the last sheet has every word of `say` on it.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn says_all(
    p: &Painter,
    ink: Inks,
    hand: Hand,
    k: f32,
    small: f32,
    story: &Story,
    say: &str,
    size: Vec2,
) -> bool {
    let s = Sum {
        p,
        ink,
        hand,
        k,
        small,
        say,
        nums: numbers(story),
        files: Vec::new(),
        out: None,
    };
    let (lie, z) = s.best(size);
    s.height(lie, size.x, z) <= size.y
}

/// Output without the empty lines at its end.
fn tail(lines: &[String]) -> &[String] {
    let n = lines
        .iter()
        .rposition(|l| !l.trim().is_empty())
        .map_or(0, |i| i + 1);
    &lines[..n]
}

/// How wide a number in cut letters is.
fn number_w(n: &str, tall: f32) -> f32 {
    letters::units(n) / 100.0 * tall * 0.46
}

/// The totals at the end, on a sheet at `r` (units), `drop` lower than where it ends up. `edge`:
/// how much of its right side the pointing hand may cover (points).
#[allow(clippy::too_many_arguments)]
pub fn totals(
    p: &Painter,
    b: &mut Board,
    r: Rect,
    story: &Story,
    say: &str,
    drop: f32,
    small: f32,
    edge: f32,
) {
    let k = b.k();
    paper(b, 60, r, 51, vec2(12.0, 14.0), true, drop);
    for m in b.out.drain(..) {
        p.add(Shape::Mesh(m));
    }
    let at = b.point((r.left(), r.top() + drop));
    let area = Rect::from_min_size(at, r.size() * k);
    let mut area = area.shrink2(vec2((38.0 * k).max(14.0), (26.0 * k).max(11.0)));
    area.max.x = area.max.x.min(area.right() + (38.0 * k).max(14.0) - edge);
    if area.width() < 40.0 || area.height() < 20.0 {
        return;
    }
    let s = Sum {
        p,
        ink: b.ink,
        hand: b.hand,
        k,
        small,
        say,
        nums: numbers(story),
        files: story.files.iter().filter(|f| f.edits > 0).collect(),
        out: story.term.as_ref().filter(|t| {
            story.mood == Mood::Failed && t.ok == Some(false) && !tail(&t.lines).is_empty()
        }),
    };
    let (lie, z) = s.best(area.size());
    let space = s.space(z);
    let below = |top: f32| Rect::from_min_max(pos2(area.left(), top), area.max);
    match lie {
        Lie::Beside => {
            let (w, tall, nums) = s.split(area.width(), z);
            let used = area.width() - w - s.gap(z) * 1.8;
            let h = s.draw_say(area.min, w, area.height(), z);
            let at = pos2(area.right() - used, area.top() + 3.0 * k);
            s.draw_nums(b, at, tall, &nums, z);
            let low = below(area.top() + h.max(s.nums_h(tall, z)) + space);
            if s.out.is_some() {
                let mut l = low;
                if !s.files.is_empty() {
                    l.max.x = low.left() + low.width() * 0.6;
                }
                s.draw_out(l, z);
                let mut f = low;
                f.min.x = low.right() - low.width() * 0.36;
                s.draw_files(f, z);
            } else {
                s.draw_files(low, z);
            }
        }
        Lie::Halves => {
            let half = area.width() * 0.47;
            let out = s.out_h(z);
            let most = area.height() - if out > 0.0 { out + space } else { 0.0 };
            let h = s.draw_say(area.min, half, most, z);
            let mut l = below(area.top() + h + space);
            l.max.x = l.left() + half;
            s.draw_out(l, z);
            let (tall, nums) = s.nums_fit(half, z);
            let x = area.right() - half;
            s.draw_nums(b, pos2(x, area.top() + 3.0 * k), tall, &nums, z);
            let mut f = below(area.top() + s.nums_h(tall, z) + space);
            f.min.x = x;
            s.draw_files(f, z);
        }
        Lie::Under => {
            let (tall, nums) = s.nums_fit(area.width(), z);
            let most = area.height() - s.nums_h(tall, z) - space;
            let h = s.draw_say(area.min, area.width(), most, z);
            let mut y = area.top() + if h > 0.0 { h + space } else { 0.0 };
            s.draw_nums(b, pos2(area.left(), y), tall, &nums, z);
            y += s.nums_h(tall, z) + space;
            if s.out.is_some() {
                s.draw_out(below(y), z);
                y += s.out_h(z) + space;
            }
            s.draw_files(below(y), z);
        }
    }
}

/// The sheet of a command that printed nothing (yet): what it is for, all of it as written, and
/// how long it has been at it.
#[allow(clippy::too_many_arguments)]
pub fn waiting(
    p: &Painter,
    pen: Pen,
    r: Rect,
    t: &Term,
    took: &str,
    size: f32,
    hand: Hand,
    ink: Inks,
    small: f32,
) {
    // The clock keeps the foot of the sheet.
    let tall = (r.height() * 0.32).clamp(20.0, 120.0).min(size * 4.4);
    let clock = r.height() > size * 3.4;
    let air = (r.height() / size / 9.0).clamp(1.0, 1.5);
    let end = r.bottom() - if clock { tall + size * 0.8 } else { 0.0 };
    let mut y = r.top() + size * 0.25;
    if !t.why.is_empty() {
        let g = text::wrapped(p, &t.why, BOLD, size * 1.3 * air, 1.08, r.width(), 3, ink.k);
        let h = g.size().y;
        p.galley(pos2(r.left(), y), g, ink.k);
        y += h + size * 0.5;
    }
    // The command again when its heading could not hold it, or when nothing else tells of it.
    let cmd = t.cmd.trim();
    let mono = (size * 0.78).max(12.0 * small);
    let long = cmd.contains('\n') || text::width(p, cmd, BLACK, size * 0.8) > r.width();
    if (long || t.why.is_empty()) && end - y > mono * 1.4 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rows = ((end - y) / (mono * 1.35)).floor().max(1.0) as usize;
        let g = text::wrapped(p, cmd, MONO, mono, 1.35, r.width(), rows, ink.k);
        p.galley(pos2(r.left(), y), g, ink.k);
    }
    let say = if t.open || !t.lines.is_empty() {
        "Nothing printed yet"
    } else {
        "It printed nothing"
    };
    if clock {
        let w = number_w(took, tall) * 1.15;
        let top = r.bottom() - tall;
        let mut pen = pen;
        pen.m = Affine::ID;
        pen.word(
            took,
            hand,
            &Quad::new((r.left(), top, r.bottom()), (r.left() + w, top, r.bottom())),
            ink.k,
        );
        p.add(Shape::Mesh(pen.done()));
        let x = r.left() + w + size * 0.7;
        let y = r.bottom() - tall * 0.5;
        for (i, l) in [if t.open { "so far" } else { "it took" }, say]
            .iter()
            .enumerate()
        {
            line(
                p,
                pos2(x, y + (count(i) - 0.5) * size * 1.12),
                Align2::LEFT_CENTER,
                l,
                BOLD,
                size,
                12.0 * small,
                r.right() - x,
                ink.k,
            );
        }
    } else if r.bottom() - y > size {
        text::put(
            p,
            pos2(r.left(), y),
            Align2::LEFT_TOP,
            say,
            BOLD,
            size,
            ink.k,
        );
    }
}

/// The big button: the only thing to press when the agent needs the user.
#[allow(clippy::too_many_arguments)]
pub fn button(
    pen: &mut Pen,
    r: Rect,
    words: &str,
    hand: Hand,
    k: Color32,
    w: Color32,
    over: bool,
    down: bool,
) {
    let s = (r.height() / 262.0).clamp(0.1, 1.4);
    let by = if down { 4.0 } else { 14.0 } * s;
    let lift = if down {
        7.0
    } else if over {
        -6.0
    } else {
        0.0
    } * s;
    let r = r.translate(vec2(lift, lift));
    let p = [
        (r.left() + 4.0 * s, r.top() + 14.0 * s),
        (r.right() - 2.0 * s, r.top()),
        (r.right() - 15.0 * s, r.bottom() - 2.0 * s),
        (r.left(), r.bottom() - 8.0 * s),
    ];
    pen.slab(&p, (by, by * 1.1), k, w);
    // Letters no wider than they look good.
    let (px, py) = ((38.0 * s).max(r.width() * 0.045), 44.0 * s);
    let h = r.height() - py * 2.0;
    let own = letters::units(&letters::loud(words)) / 100.0 * h * 1.35;
    let wide = (r.width() - px * 2.0).min(own);
    let x = r.center().x - wide / 2.0 - 3.0 * s;
    pen.word(
        words,
        hand,
        &Quad::new(
            (x, r.top() + py + 5.0 * s, r.bottom() - py - 2.0 * s),
            (x + wide, r.top() + py - 3.0 * s, r.bottom() - py - 2.0 * s),
        ),
        w,
    );
}
