//! The small words at the notes: what each says, and where it can stand without touching another.
//!
//! Words lean along the stave, so along a stave (x) and across it (rows) they are plain boxes.

use super::plan::{Fig, Item, System, step};
use super::words::{head, short, wrap_letters};
use crate::story::{Kind, Step, Story};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Plain,
    Italic,
    Mono,
}

/// One line of a label: pieces next to each other.
pub type Line = Vec<(String, Style)>;

#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    /// Index in [`System::items`].
    pub item: usize,
    pub lane: usize,
    pub above: bool,
    /// From the first place of its item (it may be shifted to stay on the page).
    pub dx: f32,
    pub w: f32,
    /// Free rows between it and the stave.
    pub row: usize,
    /// Extra spaces between it and the stave (above tall notes).
    pub lift: f32,
    pub lines: Vec<Line>,
    weight: u8,
}

/// How many labels are wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Many {
    All,
    Important,
    None,
}

/// What the page allows.
pub struct Room<'a> {
    /// The place of `q` spaces along the stave.
    pub x: &'a dyn Fn(f32) -> f32,
    /// The width of words.
    pub measure: &'a dyn Fn(&str, Style) -> f32,
    /// Rows free under (or above) a stave between two places, `lift` spaces away from it.
    pub rows: &'a dyn Fn(usize, bool, f32, f32, f32) -> usize,
    /// Nothing goes further right.
    pub right: f32,
    pub many: Many,
}

const GAP: f32 = 9.0;

fn words(story: &Story, it: &Item, s: &Step) -> Option<(Vec<Line>, u8)> {
    let one = |t: String| vec![(t, Style::Plain)];
    let last = |t: &str| vec![(t.to_owned(), Style::Italic)];
    // Files are told apart by their ends too, commands and tools by how they begin.
    let name = |max: usize| {
        if s.file.is_some() || matches!(s.kind, Kind::Edit | Kind::Read) {
            short(&s.target, max)
        } else {
            head(&s.target, max)
        }
    };
    let mut weight = 1;
    let lines = match s.kind {
        Kind::Prompt => {
            // The first question stands at the top of the page already.
            if story.steps.first().is_some_and(|f| f.seq == s.seq) {
                return None;
            }
            weight = 3;
            let mut l: Vec<Line> = wrap_letters(&s.target, 20, 2)
                .into_iter()
                .map(|t| last(&t))
                .collect();
            if let Some(f) = l.first_mut() {
                f.insert(0, ("You: ".to_owned(), Style::Plain));
            }
            l
        }
        Kind::Think => {
            // Its last words are the big ones already.
            let said = s.target.trim_end_matches(['\u{2026}', ' ']);
            if !said.is_empty() && story.reply.starts_with(said) {
                return None;
            }
            weight = 2;
            wrap_letters(&s.target, 16, 3)
                .into_iter()
                .map(|t| last(&t))
                .collect()
        }
        Kind::Reply => return None,
        Kind::Spawn => {
            if s.spawned.is_some() && !s.failed() {
                return None;
            }
            vec![one(name(18))]
        }
        Kind::Edit => {
            weight = 2;
            let mut l = one(name(20));
            if s.add + s.del > 0 {
                let counts = format!(" {}", crate::story::plus_minus(s.add, s.del));
                l.push((counts, Style::Mono));
            }
            vec![l]
        }
        Kind::Search => {
            let mut l: Vec<Line> = wrap_letters(&s.target, 15, 2)
                .into_iter()
                .map(one)
                .collect();
            if !s.result.is_empty() && !s.failed() {
                l.push(last(&s.result));
            }
            l
        }
        Kind::Run => {
            let mut l = vec![one(name(18))];
            if let Some(t) = s.tests {
                weight = 2;
                l.push(last(&if t.failed > 0 {
                    format!("{} failed, {} passed", t.failed, t.passed)
                } else {
                    format!("{} passed", t.passed)
                }));
            }
            l
        }
        Kind::Web => wrap_letters(&s.target, 15, 2)
            .into_iter()
            .map(one)
            .collect(),
        Kind::Tool => wrap_letters(&s.target, 16, 2)
            .into_iter()
            .map(one)
            .collect(),
        Kind::Read => vec![one(name(20))],
    };
    let mut lines = lines;
    if it.fig == Fig::Silent && s.target.chars().count() > 18 {
        // The question stands in full above.
        lines = vec![one("waiting for you".to_owned())];
    }
    if s.failed() {
        weight = 3;
        if s.tests.is_none() {
            lines.push(last("failed"));
        }
    }
    if matches!(it.fig, Fig::Silent) {
        weight = 4;
    }
    (!lines.is_empty()).then_some((lines, weight))
}

/// How far a sign reaches above the middle line, in spaces.
pub fn top(it: &Item) -> f32 {
    let t = match &it.fig {
        Fig::Run { notes, beams } => {
            #[allow(clippy::cast_precision_loss)]
            let more = *beams as f32 * 0.35;
            3.4 + more - notes.iter().map(|n| n.1).fold(2.0, f32::min)
        }
        Fig::Climb { .. } => 5.4,
        Fig::Drum { .. } if it.failed => 7.2,
        Fig::Drum { .. } => 4.4,
        Fig::Rolled => 4.6,
        Fig::Call { .. } | Fig::Odd => 4.0,
        Fig::Silent => 9.0,
        _ => 2.6,
    };
    if it.failed { t.max(6.0) } else { t }
}

fn hits(a: &Label, xa: f32, b: &Label, xb: f32) -> bool {
    a.lane == b.lane
        && a.above == b.above
        && xa < xb + b.w + GAP
        && xb < xa + a.w + GAP
        && a.row < b.row + b.lines.len()
        && b.row < a.row + a.lines.len()
}

/// Places the labels of one line of music. More important ones push others away; what finds no
/// room is left out.
pub fn labels(story: &Story, sys: &System, room: &Room) -> Vec<Label> {
    if room.many == Many::None {
        return Vec::new();
    }
    let mut out: Vec<(Label, f32)> = Vec::new();
    for (i, it) in sys.items.iter().enumerate() {
        let Some(s) = it.i.and_then(|i| step(story, i)) else {
            continue;
        };
        if it.ahead {
            continue;
        }
        let Some((lines, weight)) = words(story, it, s) else {
            continue;
        };
        if room.many == Many::Important && weight < 2 {
            continue;
        }
        let x0 = (room.x)(it.q[0]);
        let width = |lines: &[Line]| {
            lines
                .iter()
                .map(|l| l.iter().map(|(t, s)| (room.measure)(t, *s)).sum::<f32>())
                .fold(0.0, f32::max)
        };
        let above = matches!(it.fig, Fig::Rest);
        // First as it is, then on one line.
        let mut tries = vec![lines.clone()];
        if lines.len() > 1 {
            let mut l = if above {
                vec![(head(&s.target, 26), Style::Italic)]
            } else {
                vec![(head(&s.target, 20), Style::Plain)]
            };
            if let Some(r) = lines
                .last()
                .filter(|_| s.tests.is_some() || s.results.is_some())
            {
                l.extend(r.iter().map(|(t, s)| (format!("  {t}"), *s)));
            }
            if lines.len() > 2 {
                tries.push(lines[..2].to_vec());
            }
            tries.push(vec![l]);
        }
        'tries: for lines in tries {
            let w = width(&lines);
            // Words may begin a little later than their notes when that makes room.
            let late = ((room.x)(it.q[1]) - x0) * 0.55;
            let sides = [above, false];
            // Free room first; only then does an important label push another away.
            for (push, side, by) in [false, true].into_iter().flat_map(|push| {
                sides
                    .into_iter()
                    .take(1 + usize::from(above))
                    .flat_map(move |s| {
                        [0.0, 7.0, 14.0, 21.0, 28.0, 36.0, 44.0].map(|by| (push, s, by))
                    })
            }) {
                if by > late {
                    continue;
                }
                let x = (x0 + by).min(room.right - w).max(0.0);
                let lift = if side {
                    sys.items
                        .iter()
                        .filter(|o| {
                            o.lane == it.lane && (room.x)(o.q[1]) > x && (room.x)(o.q[0]) < x + w
                        })
                        .map(|o| top(o) - 3.0)
                        .fold(0.0, f32::max)
                } else {
                    0.0
                };
                let rows = (room.rows)(it.lane, side, x, x + w, lift);
                let make = |row: usize| Label {
                    item: i,
                    lane: it.lane,
                    above: side,
                    dx: x - x0,
                    w,
                    row,
                    lift,
                    lines: lines.clone(),
                    weight,
                };
                let last = if push {
                    0
                } else {
                    (rows + 1).saturating_sub(lines.len())
                };
                for row in 0..last {
                    let l = make(row);
                    if !out.iter().any(|(o, ox)| hits(&l, x, o, *ox)) {
                        out.push((l, x));
                        break 'tries;
                    }
                }
                if push && rows >= lines.len() && weight > 1 {
                    let l = make(0);
                    if out
                        .iter()
                        .all(|(o, ox)| !hits(&l, x, o, *ox) || o.weight < weight)
                    {
                        out.retain(|(o, ox)| !hits(&l, x, o, *ox));
                        out.push((l, x));
                        break 'tries;
                    }
                }
            }
        }
    }
    out.into_iter().map(|l| l.0).collect()
}

/// Whether any two labels touch (for tests).
#[cfg(test)]
pub fn touching(ls: &[Label], x: impl Fn(&Label) -> f32) -> bool {
    let g = GAP * 0.5;
    ls.iter().enumerate().any(|(i, a)| {
        ls[i + 1..].iter().any(|b| {
            let (xa, xb) = (x(a), x(b));
            a.lane == b.lane
                && a.above == b.above
                && xa < xb + b.w + g
                && xb < xa + a.w + g
                && a.row < b.row + b.lines.len()
                && b.row < a.row + a.lines.len()
        })
    })
}
