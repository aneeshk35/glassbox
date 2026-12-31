//! The painted flaps and letters, in one texture, and big words printed across many flaps.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};

use egui::{Color32, Pos2, Rect, Ui, pos2, vec2};

use super::art;
use super::palette::{Board, Style};
use super::words::Icon;
use crate::host::{Cx, Pace};
use crate::kit::path::Seg;
use crate::kit::text::{self, Letters};
use crate::kit::{Art, Baked, Face as Font, Path};

/// The sorts of flap. Each has its own size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sort {
    /// A letter of the board.
    Small,
    /// A digit of the counters.
    Num,
    /// A whole word: how a step went.
    Status,
    /// A whole word: who did it.
    Who,
    /// A letter of the big row.
    Big,
    /// The picture before the big row.
    Icon,
}

/// Size and lettering of a sort of flap, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spec {
    pub sort: Sort,
    pub w: f32,
    pub h: f32,
    pub font: Font,
    /// Height of a capital.
    pub cap: f32,
    pub radius: f32,
}

/// What is on a flap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    None,
    Char(char),
    /// A word printed on one flap, by its number in the [`Sheet`].
    Word(u32),
    Icon(Icon),
    /// A piece of a big print, by its id.
    Print(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Face {
    pub style: Style,
    pub mark: Mark,
}

impl Face {
    pub const fn new(style: Style, mark: Mark) -> Face {
        Face { style, mark }
    }
    pub fn ch(style: Style, c: char) -> Face {
        Face {
            style,
            mark: if c == ' ' { Mark::None } else { Mark::Char(c) },
        }
    }
}

struct Atlas {
    key: u64,
    px: [usize; 2],
    blanks: HashMap<(Sort, Style), Rect>,
    marks: HashMap<(Sort, Mark), Rect>,
    white: Pos2,
    baked: Option<Baked>,
}

/// A word that fits one flap.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Word {
    id: u32,
    text: String,
    /// It is painted into the texture. A word that changes all the time (a count) is drawn as
    /// text instead, or the texture would be painted again at every step.
    painted: bool,
}

/// Words kept before those no longer on any flap are let go.
const MOST_WORDS: usize = 48;

/// All painted flaps of one form of the look.
#[derive(Default)]
pub struct Sheet {
    art: Art,
    now: Option<Atlas>,
    next: Option<Atlas>,
    specs: Vec<Spec>,
    board: Option<Board>,
    letters: BTreeSet<char>,
    /// Seldom used letters the big row has needed.
    rare: BTreeSet<char>,
    words: Vec<Word>,
    /// How many words there ever were: a number is never used again.
    named: u32,
    /// Whether the lettering has a character.
    known: HashMap<char, bool>,
    want: u64,
    since: f64,
}

/// Letters every board needs.
const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.,:;/\\-\u{2212}+_?!()[]{}<>=*&%$#@'\"|~^`\u{2026}\u{2013}\u{2014}\u{b7}";
/// Of these, the ones the big row seldom shows: its flaps are the largest part of the texture, so
/// they are painted for it once it needs them.
const RARE: &str = "\\_!()[]{}<>=*&%$#@\"|~^`\u{2013}\u{2014}\u{b7};+\u{2212}?";
const DIGITS: &str = "0123456789:+\u{2212}H";
/// Letters that run past while a flap looks for its own.
pub const RUN: &[u8] = b"ABCDEFGHIKLMNOPRSTUVWXY0123456789";
const STYLES: [Style; 15] = [
    Style::Plain,
    Style::Blue,
    Style::Orange,
    Style::Cream,
    Style::Done,
    Style::Good,
    Style::Bad,
    Style::Needs,
    Style::Crew(0),
    Style::Crew(1),
    Style::Crew(2),
    Style::Crew(3),
    Style::Crew(4),
    Style::Old,
    Style::Wrong,
];

/// The same blank serves lettering of any brightness.
fn blank_of(s: Style) -> Style {
    match s {
        Style::Old | Style::Wrong => Style::Plain,
        s => s,
    }
}

impl Sheet {
    /// The number of a word printed on one flap.
    pub fn word(&mut self, s: &str) -> u32 {
        self.name(s, true)
    }
    /// The same for a word that changes often.
    pub fn count(&mut self, s: &str) -> u32 {
        self.name(s, false)
    }
    fn name(&mut self, s: &str, painted: bool) -> u32 {
        if let Some(w) = self.words.iter().find(|w| w.text == s) {
            return w.id;
        }
        self.named = self.named.wrapping_add(1);
        self.words.push(Word {
            id: self.named,
            text: s.to_owned(),
            painted,
        });
        self.named
    }
    pub fn word_text(&self, id: u32) -> &str {
        self.words
            .iter()
            .find(|w| w.id == id)
            .map_or("", |w| w.text.as_str())
    }
    /// Lets go of words that are on none of `blocks`, when there are many: a long session has
    /// hundreds of helpers and counts.
    pub fn tidy(&mut self, blocks: &[&super::cells::Flaps]) {
        if self.words.len() > MOST_WORDS {
            let used: HashSet<u32> = blocks.iter().flat_map(|b| b.words()).collect();
            self.words.retain(|w| used.contains(&w.id));
        }
    }
    #[cfg(test)]
    pub fn word_count(&self) -> usize {
        self.words.len()
    }

    /// Size and lettering of a sort of flap.
    pub fn spec(&self, sort: Sort) -> Option<&Spec> {
        self.specs.iter().find(|s| s.sort == sort)
    }

    /// The big row shows `s`: its seldom used letters are painted from now on.
    pub fn big(&mut self, s: &str) {
        self.rare.extend(s.chars().filter(|c| RARE.contains(*c)));
    }

    /// Whether the lettering has `c`; a letter it has is painted from now on.
    pub fn knows(&mut self, c: char) -> bool {
        if LETTERS.contains(c) {
            return true;
        }
        if self.known.len() > 4096 {
            self.known.clear();
        }
        let known = *self.known.entry(c).or_insert_with(|| {
            text::has_all(super::SEMI, c.encode_utf8(&mut [0; 4]))
                && text::has_all(super::GOTHIC, c.encode_utf8(&mut [0; 4]))
        });
        if known {
            self.letters.insert(c);
        }
        known
    }

    /// Brings the texture up to date. Returns whether it changed (drawings made with the old one
    /// must be made again).
    pub fn tick(&mut self, ui: &Ui, cx: &mut Cx, specs: &[Spec], board: Board) -> bool {
        // On a very fine screen the largest letters take most of the texture and need its detail
        // least.
        let mut specs = specs.to_vec();
        if ui.pixels_per_point() > 1.6 {
            for s in &mut specs {
                if matches!(s.sort, Sort::Big | Sort::Icon) && s.h > 60.0 {
                    for v in [&mut s.w, &mut s.h, &mut s.cap, &mut s.radius] {
                        *v *= 0.8;
                    }
                }
            }
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for s in &specs {
            (s.sort, s.w as i32, s.h as i32, (s.cap * 4.0) as i32).hash(&mut h);
        }
        (board, &self.letters, &self.rare).hash(&mut h);
        for w in self.words.iter().filter(|w| w.painted) {
            w.hash(&mut h);
        }
        let key = h.finish();
        let t = cx.time;
        if key != self.want {
            self.want = key;
            self.since = t;
        }
        if self.specs != specs || self.board != Some(board) {
            self.specs = specs;
            self.board = Some(board);
        }
        let mut changed = false;
        let have = self.next.as_ref().or(self.now.as_ref()).map(|a| a.key);
        if have != Some(key) {
            // While the window is being resized the old letters are stretched.
            let sizes_only = self.now.is_some() && t - self.since < 0.2 && self.next.is_none();
            if sizes_only && t > self.since {
                cx.frame_in(0.2, Pace::Slow);
            } else {
                self.next = Some(self.plan(key, ui.input(|i| i.max_texture_side) as f32));
            }
        }
        let ppp = ui.pixels_per_point();
        if let Some(mut a) = self.next.take() {
            let size = vec2(a.px[0] as f32, a.px[1] as f32) / ppp;
            let baked = {
                let (specs, letters, words) = (&self.specs, &self.letters, &self.words);
                let plan = &a;
                self.art
                    .get(ui, &format!("flaps-{}", a.key), size, a.key, || {
                        paint(plan, specs, board, letters, words)
                    })
            };
            if let Some(b) = baked {
                a.baked = Some(b);
                self.now = Some(a);
                changed = true;
            } else {
                self.next = Some(a);
            }
        } else if let Some(a) = &self.now {
            // Keeps it from being swept.
            let size = vec2(a.px[0] as f32, a.px[1] as f32) / ppp;
            self.art
                .get(ui, &format!("flaps-{}", a.key), size, a.key, String::new);
        }
        self.art.sweep(8);
        changed
    }

    /// Finds a place for every flap and letter.
    fn plan(&self, key: u64, most: f32) -> Atlas {
        let big = self.specs.iter().map(|s| s.w).fold(0.0, f32::max);
        let width = if big > 110.0 { 4096.0 } else { 2048.0_f32 }.min(most);
        let (mut x, mut y, mut row) = (8.0, 0.0, 0.0_f32);
        let mut place = |w: f32, h: f32| {
            if x + w + 2.0 > width {
                x = 0.0;
                y += row + 2.0;
                row = 0.0;
            }
            let r = Rect::from_min_size(pos2(x, y), vec2(w, h));
            x += w + 2.0;
            row = row.max(h);
            r
        };
        let mut blanks = HashMap::new();
        let mut marks = HashMap::new();
        for s in &self.specs {
            for st in STYLES.iter().take(13) {
                let used = match s.sort {
                    Sort::Small | Sort::Status | Sort::Who => true,
                    Sort::Num => matches!(st, Style::Plain | Style::Cream | Style::Needs),
                    Sort::Big => {
                        matches!(st, Style::Plain | Style::Needs | Style::Bad | Style::Good)
                    }
                    Sort::Icon => !matches!(st, Style::Crew(_) | Style::Done),
                };
                if used {
                    blanks.insert((s.sort, *st), place(s.w, s.h));
                }
            }
            match s.sort {
                Sort::Small | Sort::Big => {
                    let rare = |c: &char| {
                        s.sort == Sort::Small || !RARE.contains(*c) || self.rare.contains(c)
                    };
                    for c in LETTERS
                        .chars()
                        .filter(rare)
                        .chain(self.letters.iter().copied())
                    {
                        marks.insert((s.sort, Mark::Char(c)), place(s.w, s.h));
                    }
                }
                Sort::Num => {
                    for c in DIGITS.chars() {
                        marks.insert((s.sort, Mark::Char(c)), place(s.w, s.h));
                    }
                }
                Sort::Status | Sort::Who => {
                    for w in self.words.iter().filter(|w| w.painted) {
                        marks.insert((s.sort, Mark::Word(w.id)), place(s.w, s.h));
                    }
                }
                Sort::Icon => {
                    for i in Icon::ALL {
                        marks.insert((s.sort, Mark::Icon(i)), place(s.w, s.h));
                    }
                }
            }
        }
        let height = (y + row).ceil().max(8.0);
        Atlas {
            key,
            px: [width as usize, height as usize],
            blanks,
            marks,
            white: pos2(3.0 / width, 3.0 / height),
            baked: None,
        }
    }

    pub fn ready(&self) -> bool {
        self.now.is_some()
    }
    pub fn texture(&self) -> egui::TextureId {
        self.now
            .as_ref()
            .and_then(|a| a.baked)
            .map_or(egui::TextureId::default(), |b| b.id)
    }
    /// The place of plain white, for shadows and lines.
    pub fn white(&self) -> Pos2 {
        self.now.as_ref().map_or(Pos2::ZERO, |a| a.white)
    }
    pub fn blank(&self, sort: Sort, style: Style) -> Option<Rect> {
        self.uv(|a| a.blanks.get(&(sort, blank_of(style))))
    }
    pub fn mark(&self, sort: Sort, mark: Mark) -> Option<Rect> {
        self.uv(|a| a.marks.get(&(sort, mark)))
    }
    fn uv(&self, f: impl Fn(&Atlas) -> Option<&Rect>) -> Option<Rect> {
        let a = self.now.as_ref()?;
        let r = f(a)?;
        let s = vec2(a.px[0] as f32, a.px[1] as f32);
        Some(Rect::from_min_max(
            (r.min.to_vec2() / s).to_pos2(),
            (r.max.to_vec2() / s).to_pos2(),
        ))
    }
}

/// `path` as SVG path data, squeezed by `sx` and moved.
fn data(path: &Path, sx: f32, at: Pos2, out: &mut String) {
    let p = |q: Pos2| (q.x * sx + at.x, q.y + at.y);
    for s in &path.segs {
        let _ = match *s {
            Seg::Move(a) => write!(out, "M{:.2} {:.2}", p(a).0, p(a).1),
            Seg::Line(a) => write!(out, "L{:.2} {:.2}", p(a).0, p(a).1),
            Seg::Quad(a, b) => write!(
                out,
                "Q{:.2} {:.2} {:.2} {:.2}",
                p(a).0,
                p(a).1,
                p(b).0,
                p(b).1
            ),
            Seg::Cubic(a, b, c) => write!(
                out,
                "C{:.2} {:.2} {:.2} {:.2} {:.2} {:.2}",
                p(a).0,
                p(a).1,
                p(b).0,
                p(b).1,
                p(c).0,
                p(c).1
            ),
            Seg::Close => write!(out, "Z"),
        };
    }
}

/// Letters whose capitals are `cap` high.
pub fn letters(font: Font, s: &str, cap: f32) -> Letters {
    let probe = text::outline(font, "H", 100.0, 0.0).cap.max(1.0);
    text::outline(font, s, cap * 100.0 / probe, 0.0)
}

/// The SVG of everything planned.
fn paint(
    a: &Atlas,
    specs: &[Spec],
    board: Board,
    extra: &BTreeSet<char>,
    words: &[Word],
) -> String {
    let mut s = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {} {}">{}<rect width="6" height="6" fill="#fff"/>"##,
        a.px[0],
        a.px[1],
        art::blank_defs()
    );
    let mut ink = String::new();
    for spec in specs {
        for ((sort, style), r) in &a.blanks {
            if *sort == spec.sort {
                art::blank(&mut s, *r, spec.radius, board.colours(*style).0);
            }
        }
        let mut write_in = |mark: Mark, t: &str, cap: f32, side: f32| {
            let Some(r) = a.marks.get(&(spec.sort, mark)) else {
                return;
            };
            let l = letters(spec.font, t, cap);
            let sx = ((spec.w - side) / l.width.max(0.01)).min(1.0);
            let base = (r.center().y + cap / 2.0).round();
            // Brackets and the like reach past the capitals: keep them on their own flap.
            let b = l.path.bounds();
            let (top, low) = (base + b.top(), base + b.bottom());
            let up = (low - r.bottom() + 1.0).max(0.0);
            let k = if b.is_finite() {
                ((r.height() - 2.0) / (low - top).max(1.0)).min(1.0)
            } else {
                1.0
            };
            let path = if k < 1.0 {
                l.path.map(|q| pos2(q.x, q.y * k))
            } else {
                l.path
            };
            let up = if k < 1.0 {
                base + b.bottom() * k - r.bottom() + 1.0
            } else {
                up
            };
            data(
                &path,
                sx,
                pos2(r.center().x - l.width * sx / 2.0, base - up),
                &mut ink,
            );
        };
        let cap = spec.cap.round();
        match spec.sort {
            Sort::Small | Sort::Num | Sort::Big => {
                let side = if spec.sort == Sort::Big {
                    spec.w * 0.12
                } else {
                    spec.w * 0.08
                };
                for c in LETTERS.chars().chain(extra.iter().copied()) {
                    write_in(Mark::Char(c), c.encode_utf8(&mut [0; 4]), cap, side);
                }
            }
            Sort::Status | Sort::Who => {
                for w in words.iter().filter(|w| w.painted) {
                    if text::has_all(spec.font, &w.text) {
                        write_in(Mark::Word(w.id), &w.text, cap, spec.w * 0.1);
                    }
                }
            }
            Sort::Icon => {}
        }
    }
    let _ = write!(s, r##"<path d="{ink}" fill="#fff"/>"##);
    for spec in specs.iter().filter(|s| s.sort == Sort::Icon) {
        for i in Icon::ALL {
            if let Some(r) = a.marks.get(&(Sort::Icon, Mark::Icon(i))) {
                let k = (spec.w / 64.0).min(spec.h / 70.0);
                let _ = write!(
                    s,
                    r##"<g transform="translate({} {}) scale({k})" fill="none" stroke="#fff" stroke-width="{}" stroke-linejoin="round" stroke-linecap="round">{}</g>"##,
                    r.center().x,
                    r.center().y,
                    icon_width(i),
                    icon(i)
                );
            }
        }
    }
    s.push_str("</svg>");
    s
}

pub fn icon_width(i: Icon) -> f32 {
    match i {
        Icon::Bang => 9.0,
        Icon::Cross | Icon::Tick | Icon::Pause => 7.0,
        _ => 5.0,
    }
}

/// Pictograms on a grid 48 across, around 0, 0.
pub fn icon(i: Icon) -> &'static str {
    match i {
        Icon::Book => {
            r#"<path d="M0-14C-6-20-16-20-21-17V16C-15 13-6 14 0 19C6 14 15 13 21 16V-17C16-20 6-20 0-14V17"/>"#
        }
        Icon::Lens => r#"<circle cx="-4" cy="-5" r="14"/><path d="M7 6L19 19"/>"#,
        Icon::Globe => r#"<circle r="20"/><ellipse rx="9" ry="20"/><path d="M-20 0H20"/>"#,
        Icon::Pencil => r#"<path d="M-19 19L-15 5 10-20 20-10-5 15ZM3-13L13-3"/>"#,
        Icon::Prompt => r#"<path d="M-18-15L-3 0-18 15M3 16H20"/>"#,
        Icon::Dots => {
            r##"<g fill="#fff" stroke="none"><circle cx="-16" r="5"/><circle r="5"/><circle cx="16" r="5"/></g>"##
        }
        Icon::Arrow => r#"<path d="M-20 0H18M4-15L19 0 4 15"/>"#,
        Icon::Bang => r#"<path d="M0-32V8M0 28V28.5"/>"#,
        Icon::Cross => r#"<path d="M-15-15L15 15M15-15L-15 15"/>"#,
        Icon::Tick => r#"<path d="M-18 1L-5 15 19-14"/>"#,
        Icon::Bubble => r#"<path d="M-20-16H20V9H-3L-13 19V9H-20Z"/>"#,
        Icon::Plug => {
            r#"<path d="M-8-20V-8M8-20V-8M-14-8H14V0Q14 10 4 11V20M-14-8V0Q-14 10-4 11V20"/>"#
        }
        Icon::Pause => r#"<path d="M-8-14V14M8-14V14"/>"#,
        Icon::Star => r#"<path d="M0-21V21M-18-10.500L18 10.500M-18 10.500L18-10.500"/>"#,
    }
}

/// How a line of a print is placed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    Left,
    Centre,
    Right,
}

/// A line of big words printed across many flaps, in points of the print.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    /// The edge or middle it hangs from, and its baseline.
    pub at: Pos2,
    pub side: Side,
    /// Height of its capitals.
    pub cap: f32,
    pub font: Font,
    pub ink: Color32,
    pub max_w: f32,
}

/// Big words across the whole board.
#[derive(Clone, Debug, PartialEq)]
pub struct Print {
    pub id: u64,
    pub w: f32,
    pub h: f32,
    pub lines: Vec<Line>,
}

impl Print {
    pub fn new(w: f32, h: f32, lines: Vec<Line>) -> Print {
        let mut s = std::collections::hash_map::DefaultHasher::new();
        ((w * 4.0) as i64, (h * 4.0) as i64).hash(&mut s);
        for l in &lines {
            (
                &l.text,
                (l.at.x * 4.0) as i64,
                (l.at.y * 4.0) as i64,
                (l.cap * 4.0) as i64,
                l.font,
                l.ink.to_array(),
            )
                .hash(&mut s);
        }
        Print {
            id: s.finish(),
            w,
            h,
            lines,
        }
    }

    /// Lines in letters the lettering lacks: draw them as plain text instead.
    pub fn loose(&self) -> impl Iterator<Item = &Line> {
        self.lines
            .iter()
            .filter(|l| !text::has_all(l.font, &l.text))
    }

    pub fn svg(&self) -> String {
        let mut s = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {} {}">"#,
            self.w, self.h
        );
        for l in &self.lines {
            if !text::has_all(l.font, &l.text) {
                continue;
            }
            let t = letters(l.font, &l.text, l.cap);
            let sx = (l.max_w / t.width.max(0.01)).min(1.0);
            let w = t.width * sx;
            let x = match l.side {
                Side::Left => l.at.x,
                Side::Centre => l.at.x - w / 2.0,
                Side::Right => l.at.x - w,
            };
            let mut d = String::new();
            data(&t.path, sx, pos2(x, l.at.y), &mut d);
            let _ = write!(
                s,
                r##"<path d="{d}" fill="#{:02x}{:02x}{:02x}"/>"##,
                l.ink.r(),
                l.ink.g(),
                l.ink.b()
            );
        }
        s.push_str("</svg>");
        s
    }
}

/// The width of `s` in capitals `cap` high.
pub fn measure(font: Font, s: &str, cap: f32) -> f32 {
    letters(font, s, cap).width
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_session_does_not_fill_the_sheet_with_words() {
        let mut s = Sheet::default();
        let mut flaps = super::super::cells::Flaps::new(0.06);
        flaps.place(
            vec![super::super::cells::Geo {
                rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(60.0, 20.0)),
                sort: Sort::Who,
                print: Rect::ZERO,
                worn: 0.0,
            }],
            1,
        );
        let first = s.word("CLAUDE");
        flaps.show_at_once(0, Face::new(Style::Plain, Mark::Word(first)));
        for i in 0..2000 {
            s.word(&format!("HELPER {i}"));
            s.count(&format!("{i} STEPS"));
            s.tidy(&[&flaps]);
            assert!(s.word_count() <= MOST_WORDS + 2, "{i}: {}", s.word_count());
        }
        // The word still on show is never taken from it, nor given to another.
        assert_eq!(s.word_text(first), "CLAUDE");
        assert_eq!(s.word("CLAUDE"), first);
    }
}
