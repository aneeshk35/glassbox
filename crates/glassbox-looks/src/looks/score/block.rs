//! Big words that fill the free paper above the stave: every row is as wide as the page allows
//! there, and the letters are as big as they can be with nothing cut off.

use std::cell::RefCell;
use std::collections::HashMap;

use egui::{Painter, Rect, pos2};

use super::words::{BOLD, MONO, TEXT, giant_letter};
use crate::kit::{Face, text};

/// What the words are, which decides how they are set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A name or a few words: one giant line when it can be.
    Name,
    /// Sentences.
    Prose,
    /// A command or an address, letter by letter as it was written.
    Code,
}

/// How wide letters are at size 1. Measured once for each letter: asking the font for every try
/// of every row would be slow.
pub struct Letters<'a> {
    p: Option<&'a Painter>,
    seen: RefCell<HashMap<(u8, char), f32>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Set {
    /// Outlines of the leaning giant letters.
    Giant,
    Mono,
    Text,
    Bold,
}

impl<'a> Letters<'a> {
    pub fn new(p: &'a Painter) -> Letters<'a> {
        Letters {
            p: Some(p),
            seen: RefCell::default(),
        }
    }
    /// About as wide as the real letters, for tests without fonts.
    #[cfg(test)]
    pub fn guess() -> Letters<'static> {
        Letters {
            p: None,
            seen: RefCell::default(),
        }
    }
    pub fn one(&self, set: Set, c: char) -> f32 {
        *self
            .seen
            .borrow_mut()
            .entry((set as u8, c))
            .or_insert_with(|| {
                let small = |f: Face| {
                    self.p.map_or(if c.is_ascii() { 0.56 } else { 1.02 }, |p| {
                        text::width(p, c.encode_utf8(&mut [0; 4]), f, 20.0) / 20.0
                    })
                };
                match set {
                    Set::Giant => giant_letter(c),
                    // A hair more than measured: letters are set at whole half points.
                    Set::Mono => small(MONO) * 1.012,
                    Set::Text => small(TEXT) * 1.02,
                    Set::Bold => small(BOLD) * 1.02,
                }
            })
    }
    pub fn width(&self, set: Set, s: &str) -> f32 {
        s.chars().map(|c| self.one(set, c)).sum()
    }
}

/// A command that reads the same in any face: plain words, no marks that matter.
pub fn simple(s: &str) -> bool {
    s.chars().count() <= 24
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '/' | ':' | '_'))
}

/// Breaks `s` into rows, row `i` at most `wide(i)` wide, at most `max` of them. Also says whether
/// all of it is there; when not, the last row ends with an ellipsis.
pub fn flow(
    s: &str,
    wide: &dyn Fn(usize) -> f32,
    letter: &dyn Fn(char) -> f32,
    max: usize,
) -> (Vec<String>, bool) {
    let mut rows: Vec<String> = Vec::new();
    let cs: Vec<char> = s.trim_end().chars().collect();
    let mut at = 0;
    while at < cs.len() {
        // White space at the start of a row says nothing.
        if cs[at].is_whitespace() {
            at += 1;
            continue;
        }
        let room = wide(rows.len());
        if rows.len() >= max || room <= 0.0 {
            // Out of paper: the last row says that there is more.
            if rows.is_empty() {
                return (rows, false);
            }
            return (cut_last(rows, wide, letter), false);
        }
        let (mut w, mut to) = (0.0, at);
        while to < cs.len() && cs[to] != '\n' {
            w += letter(cs[to]);
            if w > room && to > at {
                break;
            }
            to += 1;
        }
        let full = to >= cs.len() || cs[to] == '\n';
        let end = if full {
            to
        } else {
            // Back to the last space; a word wider than the row breaks after a mark, or before a
            // capital that begins a part of a name, or anywhere.
            let space = (at + 1..=to).rev().find(|i| cs[*i].is_whitespace());
            let least = at + (to - at) / 2;
            let mark = (least + 1..=to).rev().find(|i| {
                let (a, b) = (cs[*i - 1], cs[*i]);
                matches!(a, '.' | '-' | '_' | '/' | '=' | ',' | ':' | '&')
                    || (a.is_lowercase() && b.is_uppercase())
            });
            space.or(mark).unwrap_or(to)
        };
        let row: String = cs[at..end].iter().collect();
        rows.push(row.trim_end().to_owned());
        at = end;
    }
    (rows, true)
}

/// The same rows with an ellipsis at the end.
fn cut_last(
    mut rows: Vec<String>,
    wide: &dyn Fn(usize) -> f32,
    letter: &dyn Fn(char) -> f32,
) -> Vec<String> {
    let room = wide(rows.len().saturating_sub(1)) - letter('\u{2026}');
    if let Some(last) = rows.last_mut() {
        last.truncate(last.trim_end_matches('\u{2026}').len());
        while !last.is_empty() && last.chars().map(letter).sum::<f32>() > room {
            last.pop();
        }
        last.truncate(last.trim_end().len());
        last.push('\u{2026}');
    }
    rows
}

/// Rows of the same words, but none much shorter than the others: no word stands alone.
pub fn even(
    rows: Vec<String>,
    s: &str,
    wide: &dyn Fn(usize) -> f32,
    letter: &dyn Fn(char) -> f32,
) -> Vec<String> {
    if rows.len() < 2 || rows.len() > 4 {
        return rows;
    }
    let most = (0..rows.len()).map(wide).fold(0.0, f32::max);
    let mut best = rows;
    for i in 1..14u8 {
        let k = most * (1.0 - 0.035 * f32::from(i));
        let (r, whole) = flow(s, &|i| wide(i).min(k), letter, best.len());
        if !whole || r.len() > best.len() {
            break;
        }
        best = r;
    }
    best
}

/// Words that found their place.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub rows: Vec<String>,
    pub size: f32,
    pub lead: f32,
    /// The first baseline.
    pub first: f32,
    /// Set letter by letter in the face for code.
    pub code: bool,
    /// Nothing is missing.
    pub whole: bool,
}

impl Block {
    #[allow(clippy::cast_precision_loss)]
    pub fn last(&self) -> f32 {
        self.first + self.rows.len().saturating_sub(1) as f32 * self.lead
    }
    /// The lower edge of its letters.
    pub fn foot(&self) -> f32 {
        if self.rows.is_empty() {
            self.first
        } else {
            self.last() + self.size * 0.24
        }
    }
    pub fn boxes(&self, x: f32, l: &Letters) -> Vec<Rect> {
        let set = if self.code { Set::Mono } else { Set::Giant };
        let mut y = self.first;
        self.rows
            .iter()
            .map(|r| {
                let w = l.width(set, r) * self.size;
                let b = Rect::from_min_max(
                    pos2(x, y - self.size * 0.76),
                    pos2(x + w, y + self.size * 0.24),
                );
                y += self.lead;
                b
            })
            .collect()
    }
}

/// Where words may go.
pub struct Space<'a> {
    pub x: f32,
    /// The upper edge of the first row's capitals.
    pub top: f32,
    /// How wide a row may be whose lower edge is at this height (0: none fits).
    pub room: &'a dyn Fn(f32) -> f32,
    /// How big next to the design, and the smallest letters that can be read.
    pub u: f32,
    pub least: f32,
}

/// Sets `s` as big as possible. `ends`: whether what follows still has room below `foot`.
/// `enough`: letters smaller than this are not worth it (the caller has another way).
pub fn block(
    s: &str,
    kind: Kind,
    at: &Space,
    letters: &Letters,
    ends: &dyn Fn(f32) -> bool,
    enough: f32,
) -> Option<Block> {
    let u = at.u;
    let code = kind == Kind::Code;
    let set = if code { Set::Mono } else { Set::Giant };
    let n = s.chars().count();
    let one = kind == Kind::Name && n <= 24 && !(n > 15 && s.contains(' '));
    let width = letters.width(set, s).max(0.01);
    let sizes: &[f32] = match kind {
        _ if one => &[
            124.0, 112.0, 100.0, 90.0, 80.0, 72.0, 64.0, 56.0, 48.0, 42.0, 36.0, 30.0, 26.0,
        ],
        Kind::Code => &[42.0, 37.0, 33.0, 29.0, 26.0, 23.0, 20.5, 18.5, 17.0],
        _ if n > 50 => &[50.0, 46.0, 42.0, 38.0, 34.0, 31.0, 28.0, 25.0],
        _ => &[
            68.0, 62.0, 56.0, 50.0, 46.0, 42.0, 38.0, 34.0, 31.0, 28.0, 25.0,
        ],
    };
    let (mut last, mut lone) = (None, None);
    for z in sizes {
        let size = (z * u).max(at.least);
        let lead = size * if code { 1.42 } else { 1.12 };
        let first = at.top + size * if code { 0.74 } else { 0.72 };
        let letter = |c: char| letters.one(set, c) * size;
        // Long rows are hard to follow.
        let most = if one {
            f32::INFINITY
        } else if code {
            size * 0.62 * 96.0
        } else {
            (size * 15.0).clamp(560.0 * u, 940.0 * u)
        };
        #[allow(clippy::cast_precision_loss)]
        let wide = |i: usize| (at.room)(first + i as f32 * lead + size * 0.24).min(most);
        if one && width * size > wide(0) && *z > 26.0 {
            continue;
        }
        let max = if one { 1 } else { 12 };
        let (mut rows, whole) = flow(s, &wide, &letter, max);
        if whole && kind != Kind::Code {
            rows = even(rows, s, &wide, &letter);
        }
        let mut b = Block {
            rows,
            size,
            lead,
            first,
            code,
            whole,
        };
        if whole && ends(b.foot()) {
            if *z < enough {
                return lone;
            }
            // A last row of one short word: a little smaller may do better.
            let w = |r: &String| letters.width(set, r);
            let longest = b.rows.iter().map(w).fold(0.0, f32::max);
            if kind == Kind::Prose
                && b.rows.len() > 1
                && b.rows.last().is_some_and(|r| w(r) < longest * 0.5)
                && *z > 34.0
            {
                lone.get_or_insert(b);
                continue;
            }
            // Not when it takes much smaller letters.
            return lone.filter(|l: &Block| l.size > b.size * 1.95).or(Some(b));
        }
        // As much as fits, should nothing smaller do.
        if *z >= enough {
            while b.rows.len() > 1 && !ends(b.foot()) {
                b.rows.pop();
                b.whole = false;
            }
            if !b.whole {
                b.rows = cut_last(b.rows, &wide, &letter);
            }
            last = Some(b);
        }
        if at.least >= z * u {
            break;
        }
    }
    lone.or(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(s: &str, w: f32, max: usize) -> (Vec<String>, bool) {
        flow(s, &|_| w, &|_| 1.0, max)
    }

    #[test]
    fn rows_break_where_they_must_and_lose_nothing() {
        let (r, whole) = rows("rsync -az  --delete './my dir/'", 12.0, 9);
        assert!(whole);
        assert_eq!(r, ["rsync -az", "--delete", "'./my dir/'"]);
        // Spaces inside a row stay as they were written.
        let (r, _) = rows("echo 'a  b'", 40.0, 9);
        assert_eq!(r, ["echo 'a  b'"]);
        let (r, whole) = rows("deploy@staging.example.com:/var/www", 20.0, 9);
        assert!(whole && r.iter().all(|l| l.chars().count() <= 20), "{r:?}");
        assert_eq!(r.concat(), "deploy@staging.example.com:/var/www");
        let (r, _) = rows("ThemePreferenceSynchronisationProvider.tsx", 24.0, 9);
        assert_eq!(r[0], "ThemePreference");
        let (r, whole) = rows("one two three four five", 9.0, 2);
        assert!(
            !whole && r.len() == 2 && r[1].ends_with('\u{2026}'),
            "{r:?}"
        );
        for s in [
            "",
            "   ",
            "\n\n",
            "\u{8bf7}\u{5e2e}\u{6211}\u{4fee}\u{590d}",
            "e\u{301}\u{301}",
        ] {
            for w in [0.0, 0.5, 3.0] {
                let _ = rows(s, w, 3);
            }
        }
        assert!(rows("x", 0.0, 3).0.is_empty());
    }

    #[test]
    fn no_word_stands_alone() {
        let s = "The path, the size and the time it last changed.";
        let (r, _) = rows(s, 26.0, 9);
        let r = even(r, s, &|_| 26.0, &|_| 1.0);
        assert_eq!(r.len(), 2, "{r:?}");
        assert!(r.iter().all(|l| l.len() > 18), "{r:?}");
    }

    #[test]
    fn only_plain_commands_are_set_in_a_fine_face() {
        assert!(simple("npm run build") && simple("cargo test"));
        for s in [
            "npm run build -- --mode x",
            "a && b",
            "rm -rf x",
            "echo 'hi'",
        ] {
            assert!(!simple(s), "{s}");
        }
    }
}
