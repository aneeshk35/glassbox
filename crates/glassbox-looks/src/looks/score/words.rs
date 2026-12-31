//! Words on the sheet: small ones on a baseline (level, or leaning along the stave), and the
//! giant ones as outlines.

use std::sync::Arc;

use egui::{Color32, Galley, Mesh, Painter, Pos2, Rect, Shape, pos2, vec2};

use crate::kit::text::{self, Font, Letters, outline};
use crate::kit::{Affine, Face, Ink, Stage};

pub const TEXT: Face = Face::new(Font::Bodoni, 520);
pub const BOLD: Face = Face::new(Font::Bodoni, 700);
pub const ITALIC: Face = Face::new(Font::BodoniItalic, 520);
pub const ITALIC_BOLD: Face = Face::new(Font::BodoniItalic, 660);
pub const MONO: Face = Face::new(Font::PlexMono, 400);
pub const FACES: &[Face] = &[TEXT, BOLD, ITALIC, ITALIC_BOLD, MONO];

/// The giant words: drawn as outlines, so no font has to hold them.
const GIANT: Face = Face::new(Font::Bodoni, 560);
const GIANT_ITALIC: Face = Face::new(Font::BodoniItalic, 440);
/// The size the giant letters are cut for: smaller than they are shown, so hairlines hold.
const CUT: f32 = 32.0;

/// Letters smaller than this many points are printed twice.
const FINE: f32 = 17.0;

/// Writes small words.
pub struct Type<'a> {
    pub p: &'a Painter,
    pub st: Stage,
    /// Multiplies small text.
    pub small: f32,
}

/// Which end of the words is at the given place.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum End {
    Left,
    Mid,
    Right,
}

impl Type<'_> {
    /// Points for `units`, never too small to read.
    pub fn pt(&self, units: f32) -> f32 {
        self.st.font(units, 11.0) * self.small
    }
    /// The same in design units.
    pub fn units(&self, units: f32) -> f32 {
        self.pt(units) / self.st.k
    }
    pub fn width(&self, s: &str, face: Face, units: f32) -> f32 {
        text::width(self.p, s, face, self.pt(units)) / self.st.k
    }
    fn lay(&self, s: &str, face: Face, units: f32, c: Color32) -> Arc<Galley> {
        text::galley(self.p, s, face, self.pt(units), c)
    }
    /// Prints letters. The hairlines of small Bodoni come out grey on a screen, so small words
    /// get a second impression in the same place: thin strokes darken, thick ones stay.
    fn print(&self, at: Pos2, g: &Arc<Galley>, face: Face, size: f32, c: Color32) {
        if size < FINE && face.font != Font::PlexMono {
            self.p.galley(at, g.clone(), c);
        }
        self.p.galley(at, g.clone(), c);
    }
    /// Words with their baseline at `(x, y)`. Returns their width.
    #[allow(clippy::too_many_arguments)]
    pub fn put(
        &self,
        x: f32,
        y: f32,
        end: End,
        s: &str,
        face: Face,
        units: f32,
        c: Color32,
    ) -> f32 {
        let g = self.lay(s, face, units, c);
        let w = g.size().x;
        let dx = match end {
            End::Left => 0.0,
            End::Mid => w * 0.5,
            End::Right => w,
        };
        let at = self.st.p(x, y) - vec2(dx, baseline(&g));
        self.print(at, &g, face, self.pt(units), c);
        w / self.st.k
    }
    /// The same, cut with an ellipsis at `max` units.
    #[allow(clippy::too_many_arguments)]
    pub fn put_in(
        &self,
        x: f32,
        y: f32,
        end: End,
        s: &str,
        face: Face,
        units: f32,
        max: f32,
        c: Color32,
    ) -> f32 {
        let (s, size) = text::fit(
            self.p,
            s,
            face,
            self.pt(units),
            self.pt(units) * 0.86,
            max * self.st.k,
        );
        let g = text::galley(self.p, &s, face, size, c);
        let w = g.size().x;
        let dx = match end {
            End::Left => 0.0,
            End::Mid => w * 0.5,
            End::Right => w,
        };
        let at = self.st.p(x, y) - vec2(dx, baseline(&g));
        self.print(at, &g, face, size, c);
        w / self.st.k
    }
    /// Words that follow a line while their letters stand upright. `rise` gives how much lower the
    /// line runs so many units further on.
    #[allow(clippy::too_many_arguments)]
    pub fn lean(
        &self,
        x: f32,
        y: f32,
        rise: &dyn Fn(f32) -> f32,
        s: &str,
        face: Face,
        units: f32,
        c: Color32,
    ) {
        let g = self.lay(s, face, units, c);
        let base = baseline(&g);
        let mut g = (*g).clone();
        for r in &mut g.rows {
            let left = r.pos.x;
            let row = Arc::make_mut(&mut r.row);
            let mesh = &mut row.visuals.mesh;
            for v in &mut mesh.vertices {
                v.pos.y += rise((v.pos.x + left) / self.st.k) * self.st.k;
            }
            row.visuals.mesh_bounds = mesh.calc_bounds();
        }
        let at = self.st.p(x, y) - vec2(0.0, base);
        self.print(at, &Arc::new(g), face, self.pt(units), c);
    }
}

fn baseline(g: &Galley) -> f32 {
    g.rows.first().map_or(0.0, |r| {
        r.pos.y + r.glyphs.first().map_or(r.size.y * 0.75, |c| c.pos.y)
    })
}

/// Shortens a name to `max` letters, keeping its end (which tells files apart).
pub fn short(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_owned();
    }
    let tail = (max / 2).min(9);
    let head: String = s.chars().take(max - tail - 1).collect();
    let end: String = s.chars().skip(n - tail).collect();
    format!(
        "{}\u{2026}{}",
        head.trim_end_matches([' ', '.']),
        end.trim_start_matches([' ', '.'])
    )
}

/// Shortens words or a command to `max` letters at the end of a word: how it begins tells most.
pub fn head(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    let whole = s.chars().nth(cut.chars().count()) == Some(' ');
    let cut = match cut.rfind(' ') {
        // Not when most of it would go.
        Some(i) if !whole && cut[..i].chars().count() * 2 > max => &cut[..i],
        _ => cut.as_str(),
    };
    let cut = cut.trim_end_matches([' ', '-', '&', '|', '.', ',', ';', '\u{2026}']);
    format!("{cut}\u{2026}")
}

/// Breaks `s` into at most `rows` lines of `max` letters; what is left ends with an ellipsis.
pub fn wrap_letters(s: &str, max: usize, rows: usize) -> Vec<String> {
    wrap_by(s, rows, &|t| t.chars().count() <= max)
}

fn wrap_by(s: &str, rows: usize, fits: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut words: std::collections::VecDeque<String> =
        s.split_whitespace().map(str::to_owned).collect();
    while let Some(w) = words.pop_front() {
        let joined = if line.is_empty() {
            w.clone()
        } else {
            format!("{line} {w}")
        };
        if fits(&joined) {
            line = joined;
            continue;
        }
        if line.is_empty() {
            // One word wider than the line: broken, best after a mark.
            let chars: Vec<char> = w.chars().collect();
            let mut n = (1..chars.len())
                .rev()
                .find(|n| fits(&chars[..*n].iter().collect::<String>()))
                .unwrap_or(1);
            if let Some(m) = (n / 2..n)
                .rev()
                .find(|m| matches!(chars.get(*m), Some('.' | '-' | '_' | '/')))
            {
                n = m + 1;
            }
            line = chars[..n].iter().collect();
            words.push_front(chars[n..].iter().collect());
        } else {
            words.push_front(w);
        }
        if lines.len() + 1 == rows {
            break;
        }
        lines.push(std::mem::take(&mut line));
    }
    if !line.is_empty() {
        lines.push(line);
    }
    if !words.is_empty()
        && let Some(last) = lines.last_mut()
    {
        while !last.is_empty() && !fits(&format!("{last}\u{2026}")) {
            last.pop();
        }
        last.truncate(last.trim_end().len());
        last.push('\u{2026}');
    }
    lines
}

/// Giant words, kept as one mesh until they change.
#[derive(Default)]
pub struct Giant {
    key: Option<Key>,
    mesh: Option<Arc<Mesh>>,
    /// Lines for egui, for scripts the look's font lacks.
    plain: Vec<(Pos2, String, f32)>,
    /// The box of each line, in design units.
    pub boxes: Vec<Rect>,
}

#[derive(Clone, PartialEq)]
struct Key {
    text: String,
    italic: bool,
    /// Baseline of the first line, size, line height, width, all in design units.
    at: [f32; 5],
    rows: usize,
    c: Color32,
    k: f32,
    origin: Pos2,
}

fn cut(text: &str, italic: bool, size: f32) -> Letters {
    let gap = if italic { -0.012 } else { -0.03 } * CUT;
    let mut l = outline(if italic { GIANT_ITALIC } else { GIANT }, text, CUT, gap);
    l.width *= size / CUT;
    l
}

/// The width of a letter among giant ones, for size 1.
pub fn giant_letter(c: char) -> f32 {
    let s = c.encode_utf8(&mut [0; 4]).to_owned();
    if c == ' ' || has(&s) {
        cut(&s, true, 1.0).width - 0.012
    } else {
        guess(&s, 1.0)
    }
}

/// The width of giant words.
pub fn giant_width(text: &str, italic: bool, size: f32) -> f32 {
    if has(text) {
        cut(text, italic, size).width
    } else {
        guess(text, size)
    }
}
/// Good enough for scripts that egui draws.
fn guess(text: &str, size: f32) -> f32 {
    text.chars()
        .map(|c| {
            if c.is_ascii() {
                0.5
            } else if (c as u32) < 0x2000 {
                0.62
            } else {
                1.02
            }
        })
        .sum::<f32>()
        * size
}
fn has(text: &str) -> bool {
    text::has_all(GIANT, text) && text::has_all(GIANT_ITALIC, text)
}

impl Giant {
    /// Lays the lines out with the first baseline at `(x, y)`; does nothing when nothing changed.
    #[allow(clippy::too_many_arguments)]
    pub fn set(
        &mut self,
        st: &Stage,
        ppp: f32,
        lines: &[String],
        italic: bool,
        x: f32,
        y: f32,
        size: f32,
        lead: f32,
        c: Color32,
    ) {
        let key = Key {
            text: lines.join("\n"),
            italic,
            at: [x, y, size, lead, 0.0],
            rows: lines.len(),
            c,
            k: st.k,
            origin: st.rect.min,
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.key = Some(key);
        self.boxes.clear();
        self.plain.clear();
        let mut ink = Ink::new(ppp);
        let mut y = y;
        for l in lines {
            let w = giant_width(l, italic, size);
            self.boxes.push(Rect::from_min_max(
                pos2(x, y - size * 0.74),
                pos2(x + w, y + size * 0.24),
            ));
            if has(l) {
                let s = size / CUT * st.k;
                let at = st.p(x, y);
                let m = Affine {
                    a: s,
                    d: s,
                    e: at.x,
                    f: at.y,
                    ..Affine::ID
                };
                ink.fill(&cut(l, italic, size).path.transform(&m), c);
            } else {
                self.plain.push((pos2(x, y), l.clone(), size));
            }
            y += lead;
        }
        self.mesh = (!ink.is_empty()).then(|| ink.into_mesh());
    }

    /// Draws them; `part` (0..=1) uncovers them from the left.
    pub fn paint(&self, p: &Painter, st: &Stage, part: f32) {
        let all = self.boxes.iter().fold(Rect::NOTHING, |r, b| r.union(*b));
        if part <= 0.0 || !all.is_positive() {
            return;
        }
        let p = if part < 1.0 {
            let pad = all.height() * 0.3;
            let r = Rect::from_min_max(
                st.p(all.left() - pad, all.top() - pad),
                st.p(
                    all.left() - pad + (all.width() + pad * 2.0) * part,
                    all.bottom() + pad,
                ),
            );
            p.with_clip_rect(r.intersect(p.clip_rect()))
        } else {
            p.clone()
        };
        if let Some(m) = &self.mesh {
            p.add(Shape::Mesh(m.clone()));
        }
        let italic = self.key.as_ref().is_some_and(|k| k.italic);
        let c = self.key.as_ref().map_or(Color32::BLACK, |k| k.c);
        for (at, s, size) in &self.plain {
            let g = text::galley(
                &p,
                s,
                if italic { ITALIC } else { TEXT },
                (size * st.k * 0.92).min(58.0),
                c,
            );
            p.galley(st.p(at.x, at.y) - vec2(0.0, baseline(&g)), g, c);
        }
    }

    pub fn bottom(&self) -> f32 {
        self.boxes.last().map_or(0.0, |b| b.bottom())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_both_ends() {
        assert_eq!(short("theme.ts", 20), "theme.ts");
        let s = short(
            "ThemePreferenceSynchronisationProvider.integration.test.tsx",
            22,
        );
        assert_eq!(s.chars().count(), 21);
        assert!(
            s.starts_with("ThemePref") && s.ends_with("\u{2026}test.tsx"),
            "{s}"
        );
    }

    #[test]
    fn commands_keep_how_they_begin() {
        assert_eq!(head("npm test", 18), "npm test");
        assert_eq!(
            head("npm run build -- --mode staging", 18),
            "npm run build\u{2026}"
        );
        assert_eq!(
            head("averylongwordwithoutanyspace", 10),
            "averylong\u{2026}"
        );
        assert_eq!(
            head("\u{4f60}\u{597d}\u{4f60}\u{597d}", 3),
            "\u{4f60}\u{597d}\u{2026}"
        );
        assert_eq!(head("", 3), "");
    }

    #[test]
    fn words_break_where_they_must() {
        assert_eq!(
            wrap_letters("follow system colour scheme", 14, 3),
            ["follow system", "colour scheme"]
        );
        let w = wrap_letters("follow system colour scheme everywhere please", 14, 2);
        assert_eq!(w.len(), 2);
        assert!(
            w[1].ends_with('\u{2026}') && w[1].chars().count() <= 14,
            "{w:?}"
        );
        assert!(
            wrap_letters("averylongwordwithoutanyspaceatall", 10, 9)
                .iter()
                .all(|l| l.chars().count() <= 10)
        );
        assert!(wrap_letters("", 10, 2).is_empty());
    }
}
