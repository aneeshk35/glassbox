//! Code and command output that is easy to read: flat, sharp, real file names, real lines.

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Align2, Color32, Painter, Rect, pos2, vec2};
use glassbox_core::highlight::{LineState, TokenKind, highlight_line};

use super::Face;
use crate::host::{Cx, Pace};
use crate::story::{Code, Term};

/// The colours of code.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Syntax {
    pub plain: Color32,
    pub keyword: Color32,
    pub string: Color32,
    pub number: Color32,
    pub comment: Color32,
    pub function: Color32,
    pub types: Color32,
    pub punct: Color32,
}

impl Syntax {
    /// All of it in one colour, comments fainter.
    pub fn one(ink: Color32) -> Syntax {
        Syntax {
            plain: ink,
            keyword: ink,
            string: ink,
            number: ink,
            comment: super::fade(ink, 0.55),
            function: ink,
            types: ink,
            punct: super::fade(ink, 0.8),
        }
    }
    fn of(&self, k: TokenKind) -> Color32 {
        match k {
            TokenKind::Plain => self.plain,
            TokenKind::Keyword | TokenKind::Tag => self.keyword,
            TokenKind::Type => self.types,
            TokenKind::String => self.string,
            TokenKind::Number => self.number,
            TokenKind::Comment => self.comment,
            TokenKind::Punct => self.punct,
            TokenKind::Function | TokenKind::Attribute | TokenKind::Macro => self.function,
        }
    }
}

/// How code is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CodeStyle {
    pub face: Face,
    /// Points.
    pub size: f32,
    /// Line height as a multiple of the size.
    pub lead: f32,
    pub syntax: Syntax,
    /// Line numbers, in this colour.
    pub numbers: Option<Color32>,
    /// A wash behind the changed lines.
    pub wash: Option<Color32>,
    /// The typing mark.
    pub caret: Color32,
}

/// What [`code`] drew: where the typing mark is (for a pencil, a brush, a lantern), and the rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CodeSpot {
    pub caret: egui::Pos2,
    pub typing: bool,
    /// Index into [`Code::lines`] of the first row, and how many rows are drawn.
    pub top: usize,
    pub rows: usize,
}

/// Draws `c` in `rect`, following what is being typed. Lines longer than the box are cut at its
/// edge.
pub fn code(p: &Painter, rect: Rect, c: &Code, st: &CodeStyle, cx: &mut Cx) -> CodeSpot {
    let p = p.with_clip_rect(rect.intersect(p.clip_rect()));
    let row_h = (st.size * st.lead).max(4.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = ((rect.height() / row_h).floor() as usize).max(1);
    let (head, col) = c.head();
    let top = top_row(c, rows);
    if let Some(w) = st.wash {
        for i in 0..rows {
            let line = top + i;
            if (c.changed.0..c.changed.1).contains(&line) && c.shown(line).is_some() {
                let y = row_y(rect, row_h, i);
                p.rect_filled(
                    Rect::from_x_y_ranges(rect.x_range(), y - row_h / 2.0..=y + row_h / 2.0),
                    0.0,
                    w,
                );
            }
        }
    }
    let gutter = st.numbers.map_or(0.0, |ink| {
        let digits = (c.first_line + c.lines.len()).to_string().len().max(2);
        let w = super::text::width(&p, &"0".repeat(digits), st.face, st.size);
        for i in 0..rows {
            if c.shown(top + i).is_some() {
                super::text::put(
                    &p,
                    pos2(rect.left() + w, row_y(rect, row_h, i)),
                    Align2::RIGHT_CENTER,
                    &(c.first_line + top + i).to_string(),
                    st.face,
                    st.size,
                    ink,
                );
            }
        }
        w + st.size * 1.1
    });
    let left = rect.left() + gutter;
    let mut state = LineState::default();
    let mut caret = pos2(left, row_y(rect, row_h, head.saturating_sub(top)));
    for i in 0..(top + rows).min(c.lines.len()) {
        let line = &c.lines[i];
        let spans = highlight_line(&c.language, line, &mut state);
        if i < top {
            continue;
        }
        let Some(shown) = c.shown(i) else { continue };
        let y = row_y(rect, row_h, i - top);
        let mut job = LayoutJob {
            wrap: TextWrapping::no_max_width(),
            ..LayoutJob::default()
        };
        let mut add = |s: &str, color: Color32| {
            job.append(
                s,
                0.0,
                TextFormat {
                    font_id: st.face.id(st.size),
                    color,
                    ..TextFormat::default()
                },
            );
        };
        let mut at = 0;
        for s in &spans {
            let (a, b) = (s.start.max(at).min(shown.len()), s.end.min(shown.len()));
            if a > at
                && let Some(t) = shown.get(at..a)
            {
                add(t, st.syntax.plain);
            }
            if b > a
                && let Some(t) = shown.get(a..b)
            {
                add(t, st.syntax.of(s.kind));
            }
            at = at.max(b);
        }
        if let Some(t) = shown.get(at..)
            && !t.is_empty()
        {
            add(t, st.syntax.plain);
        }
        let g = p.layout_job(job);
        let size = g.size();
        p.galley(pos2(left, y - size.y / 2.0), g, st.syntax.plain);
        if i == head {
            caret = pos2(left + if col == 0 { 0.0 } else { size.x }, y);
        }
    }
    if c.typing() {
        p.rect_filled(
            Rect::from_center_size(
                caret + vec2(st.size * 0.12, 0.0),
                vec2((st.size * 0.12).max(1.5), st.size * 1.1),
            ),
            0.0,
            st.caret,
        );
        cx.frame(Pace::Full);
    }
    CodeSpot {
        caret,
        typing: c.typing(),
        top,
        rows,
    }
}

/// The line in the first of `rows` rows: a line or two of what is around, then the change. When
/// that is longer than the box, it follows the typing with two rows to spare below; a box of one
/// or two rows has none to spare.
fn top_row(c: &Code, rows: usize) -> usize {
    let (head, _) = c.head();
    let start = c.changed.0.saturating_sub(if rows > 6 { 2 } else { 0 });
    let spare = if rows > 2 { 2 } else { 0 };
    start
        .max((head + 1 + spare).saturating_sub(rows))
        .min(c.lines.len().saturating_sub(rows).max(start.min(head)))
}

fn row_y(rect: Rect, row_h: f32, i: usize) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let i = i as f32;
    rect.top() + row_h * (i + 0.5)
}

/// How command output is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TermStyle {
    pub face: Face,
    pub size: f32,
    pub lead: f32,
    pub ink: Color32,
    /// Lines that say something passed, and that something failed.
    pub good: Color32,
    pub bad: Color32,
}

/// What a line of output says.
pub fn verdict(line: &str) -> Option<bool> {
    let l = line.trim_start();
    let first = l.split_whitespace().next().unwrap_or("");
    let bad = matches!(
        first,
        "\u{2717}" | "\u{2718}" | "\u{00d7}" | "\u{274c}" | "FAIL" | "FAILED" | "not"
    ) || l.starts_with("error")
        || l.starts_with("Error")
        || l.contains("... FAILED")
        || (l.contains(" failed") && !l.contains(" 0 failed") && !l.starts_with("0 failed"));
    if bad {
        return Some(false);
    }
    let good = matches!(
        first,
        "\u{2713}" | "\u{2714}" | "\u{2705}" | "PASS" | "PASSED" | "ok"
    ) || l.contains("... ok")
        || l.contains(" passed")
        || l.contains("test result: ok");
    good.then_some(true)
}

/// Draws the last lines of `t` in `rect`. Returns how many rows it used.
pub fn term(p: &Painter, rect: Rect, t: &Term, st: &TermStyle) -> usize {
    let p = p.with_clip_rect(rect.intersect(p.clip_rect()));
    let row_h = (st.size * st.lead).max(4.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = ((rect.height() / row_h).floor() as usize).max(1);
    let lines = &t.lines[..t.shown.min(t.lines.len())];
    let lines = &lines[lines.len().saturating_sub(rows)..];
    for (i, l) in lines.iter().enumerate() {
        let ink = match verdict(l) {
            Some(true) => st.good,
            Some(false) => st.bad,
            None => st.ink,
        };
        super::text::put(
            &p,
            pos2(rect.left(), row_y(rect, row_h, i)),
            Align2::LEFT_CENTER,
            l,
            st.face,
            st.size,
            ink,
        );
    }
    lines.len()
}

#[cfg(test)]
mod tests {
    use super::{top_row, verdict};
    use crate::story::Code;

    /// Fifteen lines, 1 to 11 of them changed, `typed` characters of those on show.
    fn change(typed: usize) -> Code {
        let lines: Vec<String> = (0..15).map(|i| format!("let v{i} = {i};")).collect();
        let changed = (1, 12);
        Code {
            path: "src/a.ts".into(),
            name: "a.ts".into(),
            language: "typescript".into(),
            file: None,
            step: None,
            first_line: 1,
            chars: lines[changed.0..changed.1]
                .iter()
                .map(|l| l.chars().count() + 1)
                .sum(),
            lines,
            changed,
            added: 11,
            removed: 0,
            rev: 1,
            typed,
        }
    }

    #[test]
    fn the_line_being_typed_is_on_show_in_the_lowest_box() {
        let all = change(0).chars;
        for rows in 1..=16 {
            for typed in 0..=all {
                let c = change(typed);
                let (top, head) = (top_row(&c, rows), c.head().0);
                assert!(
                    (top..top + rows).contains(&head),
                    "{rows} rows from {top}, line {head} is typed"
                );
            }
        }
        // Where there is no room to spare, every row has something to read, and the end of the
        // change is what stays.
        assert_eq!(top_row(&change(all), 1), 11);
        assert_eq!(top_row(&change(all), 2), 10);
        assert_eq!(top_row(&change(all), 5), 9);
    }

    #[test]
    fn output_lines_read_as_good_or_bad() {
        assert_eq!(verdict("\u{2713} theme.test.ts (12)"), Some(true));
        assert_eq!(
            verdict("test result: ok. 3 passed; 0 failed; 0 ignored"),
            Some(true)
        );
        assert_eq!(verdict("1 failed, 41 passed"), Some(false));
        assert_eq!(verdict("error[E0308]: mismatched types"), Some(false));
        assert_eq!(verdict("Compiling glassbox v0.3"), None);
    }
}
