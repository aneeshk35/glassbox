//! The hand-cut alphabet: every letter is a slab with scissor slits. Widths and points are in
//! hundredths of the letter's height (a letter is stretched to the shape it is printed in).

use std::collections::HashMap;
use std::sync::OnceLock;

use egui::{Pos2, pos2};

use crate::kit::text::{self, Font};
use crate::kit::{Face, Rule};

/// The heaviest cut of the poster's printed type; big words in it stand in for the hand-cut
/// letters where those lack a letter.
pub const BLACK: Face = Face::new(Font::Sofia, 900);

const O8: &str = "14,0 86,0 100,14 100,86 86,100 14,100 0,86 0,14";

/// Letter, width, outlines (points in percent of its own box; a second outline inside the first
/// is a hole).
const CUTS: &[(&str, f32, &[&str])] = &[
    (
        "A",
        100.0,
        &[
            "17,0 83,0 100,100 61,100 59,80 41,80 39,100 0,100",
            "50,20 57,57 43,57",
        ],
    ),
    (
        "B",
        100.0,
        &[
            "0,0 84,0 98,13 98,38 87,49 100,61 100,87 87,100 0,100",
            "40,21 59,21 59,39 40,39",
            "40,60 61,60 61,79 40,79",
        ],
    ),
    (
        "C",
        96.0,
        &[
            "14,0 86,0 100,14 100,39 61,39 61,21 40,21 40,79 61,79 61,61 100,61 100,86 86,100 14,100 0,86 0,14",
        ],
    ),
    (
        "D",
        100.0,
        &[
            "0,0 79,0 100,20 100,80 79,100 0,100",
            "40,21 60,21 60,79 40,79",
        ],
    ),
    (
        "E",
        88.0,
        &["0,0 100,0 97,25 44,25 44,38 92,38 90,61 44,61 44,75 98,75 100,100 0,100"],
    ),
    (
        "F",
        86.0,
        &["0,0 100,0 97,26 45,26 45,42 92,42 90,67 45,67 45,100 0,100"],
    ),
    (
        "G",
        100.0,
        &[
            "14,0 86,0 100,14 100,35 61,35 61,21 40,21 40,79 61,79 61,64 51,64 51,47 100,47 100,100 14,100 0,86 0,14",
        ],
    ),
    (
        "H",
        100.0,
        &["0,0 40,0 40,38 60,38 60,0 100,0 100,100 60,100 60,62 40,62 40,100 0,100"],
    ),
    ("I", 42.0, &["0,0 100,0 100,100 0,100"]),
    (
        "J",
        84.0,
        &["56,0 100,0 100,84 84,100 16,100 0,84 0,58 40,58 40,78 56,78"],
    ),
    (
        "K",
        102.0,
        &["0,0 39,0 39,34 57,0 100,0 75,48 100,100 58,100 39,63 39,100 0,100"],
    ),
    ("L", 82.0, &["0,0 46,0 46,73 100,73 98,100 0,100"]),
    (
        "M",
        136.0,
        &["0,0 37,0 50,44 63,0 100,0 100,100 71,100 71,46 59,86 41,86 29,46 29,100 0,100"],
    ),
    (
        "N",
        104.0,
        &["0,0 38,0 63,47 63,0 100,0 100,100 62,100 37,53 37,100 0,100"],
    ),
    ("O", 100.0, &[O8, "41,21 59,21 59,79 41,79"]),
    (
        "P",
        96.0,
        &[
            "0,0 86,0 100,14 100,53 86,67 41,67 41,100 0,100",
            "41,21 60,21 60,46 41,46",
        ],
    ),
    (
        "Q",
        100.0,
        &[
            "14,0 86,0 100,14 100,84 92,92 100,100 78,112 66,100 14,100 0,86 0,14",
            "41,21 59,21 59,68 41,79",
        ],
    ),
    (
        "R",
        100.0,
        &[
            "0,0 86,0 100,14 100,46 88,56 100,67 100,100 61,100 61,67 40,67 40,100 0,100",
            "40,21 60,21 60,46 40,46",
        ],
    ),
    (
        "S",
        96.0,
        &[
            "14,0 86,0 100,14 100,35 61,35 61,21 40,21 40,38 86,38 100,52 100,86 86,100 14,100 0,86 0,65 39,65 39,79 60,79 60,62 14,62 0,48 0,14",
        ],
    ),
    (
        "T",
        94.0,
        &["0,0 100,0 98,29 71,29 71,100 29,100 29,29 2,29"],
    ),
    (
        "U",
        100.0,
        &["0,0 40,0 40,78 60,78 60,0 100,0 100,86 86,100 14,100 0,86"],
    ),
    ("V", 100.0, &["0,0 39,0 50,60 61,0 100,0 77,100 23,100"]),
    (
        "W",
        138.0,
        &["0,0 29,0 33,52 41,12 59,12 67,52 71,0 100,0 90,100 58,100 50,56 42,100 10,100"],
    ),
    (
        "X",
        102.0,
        &["0,0 40,0 50,27 60,0 100,0 74,50 100,100 60,100 50,73 40,100 0,100 26,50"],
    ),
    (
        "Y",
        100.0,
        &["0,0 40,0 50,32 60,0 100,0 71,60 71,100 29,100 29,60"],
    ),
    (
        "Z",
        92.0,
        &["0,0 100,0 100,30 50,74 100,74 100,100 0,100 0,70 50,26 0,26"],
    ),
    ("0", 92.0, &[O8, "41,21 59,21 59,79 41,79"]),
    ("1", 62.0, &["24,0 88,0 88,100 24,100 24,34 0,34 0,18"]),
    (
        "2",
        92.0,
        &[
            "14,0 86,0 100,14 100,46 86,60 54,60 41,74 100,74 100,100 0,100 0,62 14,46 60,40 60,21 40,21 40,34 0,34 0,14",
        ],
    ),
    (
        "3",
        92.0,
        &[
            "12,0 86,0 100,14 100,38 88,49 100,60 100,86 86,100 12,100 0,86 0,68 40,68 40,79 60,79 60,60 30,60 30,40 60,40 60,21 40,21 40,32 0,32 0,14",
        ],
    ),
    (
        "4",
        98.0,
        &["0,0 40,0 40,48 58,48 58,12 96,12 96,100 58,100 58,74 0,74"],
    ),
    (
        "5",
        92.0,
        &[
            "4,0 98,0 98,25 42,25 42,37 86,37 100,51 100,86 86,100 14,100 0,86 0,66 40,66 40,79 60,79 60,59 4,59",
        ],
    ),
    (
        "6",
        92.0,
        &[
            "14,0 86,0 100,14 100,30 60,30 60,21 40,21 40,38 86,38 100,52 100,86 86,100 14,100 0,86 0,14",
            "40,59 60,59 60,79 40,79",
        ],
    ),
    ("7", 88.0, &["0,0 100,0 100,28 66,100 22,100 54,28 0,28"]),
    (
        "8",
        92.0,
        &[
            "14,0 86,0 100,14 100,38 89,49 100,60 100,86 86,100 14,100 0,86 0,60 11,49 0,38 0,14",
            "40,21 60,21 60,39 40,39",
            "40,60 60,60 60,79 40,79",
        ],
    ),
    (
        "9",
        92.0,
        &[
            "14,0 86,0 100,14 100,86 86,100 14,100 0,86 0,70 40,70 40,79 60,79 60,62 14,62 0,48 0,14",
            "40,21 60,21 60,41 40,41",
        ],
    ),
    (".", 38.0, &["0,62 100,60 96,100 4,100"]),
    (",", 38.0, &["0,60 100,58 96,90 48,114 4,114 30,92 4,92"]),
    ("-", 54.0, &["0,38 100,36 100,64 0,66"]),
    ("\u{2212}", 60.0, &["0,38 100,36 100,64 0,66"]),
    ("\u{2013}", 74.0, &["0,38 100,36 100,64 0,66"]),
    ("\u{2014}", 110.0, &["0,38 100,36 100,64 0,66"]),
    ("_", 74.0, &["0,79 100,77 100,100 0,100"]),
    (
        "+",
        74.0,
        &["32,22 68,22 68,40 100,40 100,66 68,66 68,84 32,84 32,66 0,66 0,40 32,40"],
    ),
    ("/", 70.0, &["56,0 100,0 44,100 0,100"]),
    ("\\", 70.0, &["0,0 44,0 100,100 56,100"]),
    ("|", 34.0, &["0,-5 100,-5 100,105 0,105"]),
    (
        "!",
        44.0,
        &["0,0 100,0 82,64 18,64", "8,74 92,74 92,100 8,100"],
    ),
    (
        ":",
        36.0,
        &["0,14 100,14 100,42 0,42", "0,60 100,60 100,88 0,88"],
    ),
    (
        ";",
        38.0,
        &[
            "0,18 100,18 100,44 0,44",
            "0,60 100,58 96,90 48,114 4,114 30,92 4,92",
        ],
    ),
    (
        "?",
        92.0,
        &[
            "14,0 86,0 100,14 100,46 86,58 68,60 68,68 30,68 30,42 60,38 60,21 40,21 40,34 0,34 0,14",
            "30,76 68,76 68,100 30,100",
        ],
    ),
    ("'\u{2019}\u{2018}", 32.0, &["0,0 100,0 82,40 18,40"]),
    (
        "\"\u{201c}\u{201d}",
        68.0,
        &["0,0 44,0 36,40 8,40", "56,0 100,0 92,40 64,40"],
    ),
    ("`", 46.0, &["0,0 54,0 100,30 50,30"]),
    (
        "#",
        106.0,
        &[
            "20,0 44,0 44,20 58,20 58,0 82,0 82,20 100,20 100,43 80,43 80,57 98,57 98,80 78,80 78,100 54,100 54,80 40,80 40,100 16,100 16,80 0,80 0,57 18,57 18,43 2,43 2,20 20,20",
            "42,43 56,43 56,57 42,57",
        ],
    ),
    (
        "$",
        96.0,
        &[
            "14,6 86,6 100,18 100,36 61,36 61,25 40,25 40,40 86,40 100,53 100,82 86,94 14,94 0,82 0,64 39,64 39,76 60,76 60,61 14,61 0,48 0,18",
            "38,-9 62,-9 62,6 38,6",
            "38,94 62,94 62,109 38,109",
        ],
    ),
    (
        "%",
        124.0,
        &[
            "4,0 38,0 43,6 43,40 38,46 4,46 0,40 0,6",
            "16,14 27,14 27,32 16,32",
            "70,0 90,0 30,100 10,100",
            "62,54 96,54 100,60 100,94 96,100 62,100 57,94 57,60",
            "73,68 84,68 84,86 73,86",
        ],
    ),
    (
        "&",
        112.0,
        &[
            "18,0 64,0 78,12 78,36 64,48 76,60 84,48 100,60 90,76 100,90 84,100 74,90 62,100 14,100 0,86 0,60 14,48 4,38 4,14",
            "36,20 46,20 46,36 36,36",
            "36,61 46,61 56,74 50,80 36,80",
        ],
    ),
    (
        "(",
        52.0,
        &["46,0 100,0 62,26 62,74 100,100 46,100 0,76 0,24"],
    ),
    (
        ")",
        52.0,
        &["0,0 54,0 100,24 100,76 54,100 0,100 38,74 38,26"],
    ),
    (
        "[",
        52.0,
        &["0,0 100,0 100,22 64,22 64,78 100,78 100,100 0,100"],
    ),
    (
        "]",
        52.0,
        &["0,0 100,0 100,100 0,100 0,78 36,78 36,22 0,22"],
    ),
    (
        "{",
        60.0,
        &[
            "40,0 100,0 100,22 74,22 74,40 58,50 74,60 74,78 100,78 100,100 40,100 24,86 24,62 0,57 0,43 24,38 24,14",
        ],
    ),
    (
        "}",
        60.0,
        &[
            "0,0 60,0 76,14 76,38 100,43 100,57 76,62 76,86 60,100 0,100 0,78 26,78 26,60 42,50 26,40 26,22 0,22",
        ],
    ),
    ("<", 74.0, &["100,10 100,42 58,50 100,58 100,90 0,62 0,38"]),
    (">", 74.0, &["0,10 100,38 100,62 0,90 0,58 42,50 0,42"]),
    (
        "=",
        74.0,
        &["0,22 100,21 100,45 0,46", "0,56 100,55 100,79 0,80"],
    ),
    (
        "*",
        82.0,
        &[
            "36,4 64,4 61,28 82,15 96,38 74,48 96,60 82,83 61,70 64,94 36,94 39,70 18,83 4,60 26,48 4,38 18,15 39,28",
        ],
    ),
    (
        "@",
        122.0,
        &[
            "14,0 86,0 100,14 100,76 52,76 40,66 40,38 50,27 74,27 74,21 28,21 23,28 23,73 29,80 100,84 100,100 14,100 0,86 0,14",
            "60,46 74,46 74,58 60,58",
        ],
    ),
    ("^", 78.0, &["34,0 66,0 100,44 64,44 50,27 36,44 0,44"]),
    (
        "~",
        78.0,
        &["0,44 22,30 48,34 66,46 78,40 78,30 100,30 100,56 78,70 52,66 34,54 22,60 22,70 0,70"],
    ),
    (
        "\u{2026}",
        122.0,
        &[
            "0,70 26,69 25,100 1,100",
            "37,70 63,69 62,100 38,100",
            "74,70 100,69 99,100 75,100",
        ],
    ),
    (
        "\u{00d7}",
        76.0,
        &["0,30 22,14 50,37 78,14 100,30 72,53 100,76 78,92 50,69 22,92 0,76 28,53"],
    ),
    ("\u{00b7}\u{2022}", 40.0, &["0,38 100,37 98,66 2,66"]),
    (
        "\u{2192}\u{203a}",
        98.0,
        &["0,38 54,38 54,14 100,52 54,90 54,66 0,66"],
    ),
    (" \u{a0}", 34.0, &[]),
];

const GAP: f32 = 7.0;

struct Cut {
    w: f32,
    shapes: Vec<Vec<Pos2>>,
}

fn cuts() -> &'static HashMap<char, Cut> {
    static MAP: OnceLock<HashMap<char, Cut>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m = HashMap::new();
        for (chars, w, shapes) in CUTS {
            for c in chars.chars() {
                let read = |s: &&str| {
                    s.split(' ')
                        .filter_map(|p| {
                            let (x, y) = p.split_once(',')?;
                            Some(pos2(
                                x.parse::<f32>().ok()? / 100.0,
                                y.parse::<f32>().ok()? / 100.0,
                            ))
                        })
                        .collect()
                };
                m.insert(
                    c,
                    Cut {
                        w: *w,
                        shapes: shapes.iter().map(read).collect(),
                    },
                );
            }
        }
        m
    })
}

/// One letter in a word.
#[derive(Clone)]
pub struct Letter {
    /// Its left edge and width, as parts of the word's width.
    pub x: f32,
    pub w: f32,
    /// Points in its own box (0..=1; a little may stick out).
    pub shapes: Vec<Vec<Pos2>>,
}

/// A word ready to be printed in any four-sided shape.
#[derive(Clone)]
pub struct Word {
    pub letters: Vec<Letter>,
    /// Its width at a height of 100.
    pub rule: Rule,
}

/// Which letters big words are printed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hand {
    Cut,
    Plain,
}

/// The letters a text is really printed in: hand-cut only when all of it can be.
fn hand_for(text: &str, hand: Hand) -> Option<Hand> {
    if hand == Hand::Cut && text.chars().all(|c| cuts().contains_key(&c)) {
        return Some(Hand::Cut);
    }
    text::has_all(BLACK, text).then_some(Hand::Plain)
}

/// Whether `text` can be cut out in big letters at all (Chinese, say, cannot: it is printed on a
/// strip of paper instead).
pub fn can_cut(text: &str) -> bool {
    hand_for(&loud(text), Hand::Cut).is_some()
}

/// As big letters are written.
pub fn loud(text: &str) -> String {
    text.to_uppercase()
}

/// The width of one letter at a height of 100.
fn wide(c: char) -> f32 {
    cuts().get(&c).map_or(64.0, |g| g.w)
}

/// The width of `text` at a height of 100, near enough to break lines by.
pub fn units(text: &str) -> f32 {
    let mut w = 0.0;
    for c in text.chars() {
        w += wide(c) + GAP;
    }
    (w - GAP).max(1.0)
}

/// Lays `text` out. Letters nobody can cut are left out.
pub fn word(text: &str, hand: Hand) -> Word {
    let hand = hand_for(text, hand).unwrap_or(Hand::Plain);
    let mut letters = Vec::new();
    let mut x = 0.0;
    let gap = if hand == Hand::Cut { GAP } else { 1.0 };
    for c in text.chars() {
        let (w, shapes) = if hand == Hand::Cut {
            cuts()
                .get(&c)
                .map_or((34.0, Vec::new()), |g| (g.w, g.shapes.clone()))
        } else {
            printed(c)
        };
        letters.push(Letter { x, w, shapes });
        x += w + gap;
    }
    let units = (x - gap).max(1.0);
    for l in &mut letters {
        l.x /= units;
        l.w /= units;
    }
    Word {
        letters,
        rule: if hand == Hand::Cut {
            Rule::EvenOdd
        } else {
            Rule::NonZero
        },
    }
}

/// A letter of the printed face, as a cut one.
fn printed(c: char) -> (f32, Vec<Vec<Pos2>>) {
    let l = text::outline(BLACK, c.encode_utf8(&mut [0; 4]), 100.0, 0.0);
    let (w, cap) = (l.width.max(1.0), l.cap.max(1.0));
    let shapes = l
        .path
        .flatten(0.35)
        .into_iter()
        .map(|p| {
            p.pts
                .into_iter()
                .map(|q| pos2(q.x / w, 1.0 + q.y / cap))
                .collect::<Vec<_>>()
        })
        // Scissors need an outline that holds something.
        .filter(|p| p.len() > 2)
        .collect();
    // The hand-cut letters are wider than they look: the same measure for both.
    (w / cap * 100.0 / 0.62, shapes)
}

/// How bad it looks to break a text after its `i`th letter (0: a good place).
fn seam(c: &[char], i: usize) -> f32 {
    let (a, b) = (c[i - 1], c[i]);
    if b == ' ' || a == ' ' {
        0.0
    } else if matches!(a, '/' | '-' | '_' | '\\' | ':' | ',' | '&' | '|' | '=') || b == '.' {
        30.0
    } else if a.is_lowercase() && b.is_uppercase() {
        45.0
    } else if a.is_alphanumeric() != b.is_alphanumeric() {
        90.0
    } else {
        900.0
    }
}

/// `text` in `n` lines of about the same length, broken where it reads well.
pub fn split(text: &str, n: usize) -> Vec<String> {
    let c: Vec<char> = text.chars().collect();
    if n <= 1 || c.len() < 2 * n {
        return vec![loud(text)];
    }
    let mut at = Vec::with_capacity(c.len() + 1);
    let mut sum = 0.0;
    at.push(0.0);
    for ch in &c {
        sum += wide(ch.to_uppercase().next().unwrap_or(*ch)) + GAP;
        at.push(sum);
    }
    // best[i]: the least cost of the first i letters in the lines so far, and the last break.
    let want = sum / count(n);
    let cost = |a: usize, b: usize| ((at[b] - at[a] - want) / want).powi(2) * 400.0;
    let mut best: Vec<f32> = (0..=c.len()).map(|i| cost(0, i)).collect();
    let mut from: Vec<Vec<usize>> = Vec::new();
    for _ in 1..n {
        let mut next = vec![f32::INFINITY; c.len() + 1];
        let mut back = vec![0; c.len() + 1];
        for i in 1..=c.len() {
            for (j, so) in best.iter().enumerate().take(i).skip(1) {
                let v = so + cost(j, i) + seam(&c, j);
                if v < next[i] {
                    next[i] = v;
                    back[i] = j;
                }
            }
        }
        best = next;
        from.push(back);
    }
    let mut ends = vec![c.len()];
    for back in from.iter().rev() {
        let end = ends.last().copied().unwrap_or(0);
        ends.push(back[end]);
    }
    ends.push(0);
    ends.reverse();
    ends.windows(2)
        .map(|w| loud(c[w[0]..w[1].max(w[0])].iter().collect::<String>().trim()))
        .filter(|s| !s.is_empty())
        .collect()
}

/// A small count as a number.
#[allow(clippy::cast_precision_loss)]
pub fn count(n: usize) -> f32 {
    n as f32
}

/// Cuts the middle out of `text` so that at most `max` characters are left.
pub fn shorten(text: &str, max: usize) -> String {
    let c: Vec<char> = text.chars().collect();
    if c.len() <= max || max < 4 {
        return text.to_owned();
    }
    let tail = (max - 1) * 2 / 5;
    let head = max - 1 - tail;
    let a: String = c[..head].iter().collect();
    let b: String = c[c.len() - tail..].iter().collect();
    format!("{}\u{2026}{}", a.trim_end(), b.trim_start())
}

/// `text` in at most `most` lines for a box of `w` by `h`: one line squeezed down to `min` of a
/// letter's height per width, then more lines, then with its middle left out.
pub fn fit(text: &str, w: f32, h: f32, most: usize, min: f32) -> Vec<String> {
    let text = shorten(text, 130);
    let squeeze = |lines: &[String]| {
        let widest = lines.iter().map(|l| units(l)).fold(1.0, f32::max);
        w / (widest / 100.0 * h / count(lines.len().max(1)))
    };
    let mut len = text.chars().count();
    let mut short = text.clone();
    loop {
        let mut last = Vec::new();
        let all = units(&loud(&short));
        for n in 1..=most {
            // Not even with every line the same length.
            if n < most && w / (all / count(n) / 100.0 * h / count(n)) < min {
                continue;
            }
            let lines = split(&short, n);
            if lines.len() == n && squeeze(&lines) >= min {
                return lines;
            }
            last = lines;
        }
        if len <= 8 {
            return last;
        }
        len = (len * 9 / 10).max(8);
        short = shorten(&text, len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_plain_character_can_be_cut() {
        for c in (0x20u8..0x7f).map(char::from) {
            let u = c.to_uppercase().next().unwrap_or(c);
            assert!(cuts().contains_key(&u), "{c:?}");
        }
        assert!(
            cuts()
                .values()
                .all(|g| g.shapes.iter().all(|s| s.len() > 2))
        );
        assert!(can_cut("\u{0440}\u{0435}\u{043b}\u{0438}\u{0437}"));
        assert!(!can_cut("\u{8bf7}\u{5e2e}"));
    }

    #[test]
    fn long_names_break_and_then_shorten() {
        assert_eq!(fit("theme.ts", 1090.0, 165.0, 2, 0.4), ["THEME.TS"]);
        let two = fit(
            "ThemePreferenceProvider.integration.test.tsx",
            1090.0,
            165.0,
            2,
            0.4,
        );
        assert_eq!(two.len(), 2);
        assert_eq!(two.concat(), "THEMEPREFERENCEPROVIDER.INTEGRATION.TEST.TSX");
        let cut = fit(&"abcdefgh/".repeat(25), 1090.0, 165.0, 2, 0.4);
        assert!(
            cut.len() == 2 && cut.concat().contains('\u{2026}'),
            "{cut:?}"
        );
        assert_eq!(
            split("add dark mode to the settings page", 3),
            ["ADD DARK", "MODE TO THE", "SETTINGS PAGE"].map(str::to_owned)
        );
    }
}
