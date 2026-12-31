//! Where everything on the page goes: how the music is cut into lines, and which rows near the
//! staves are free for words. Nothing is drawn here, so it can be tested without a window.

use egui::Rect;

use super::labels::{Label, Many, Room, Style, labels, top};
use super::plan::{self, Caps, Fig, Plan, Span, System};
use super::sheet::{Cut, Page};
use super::words::head;
use crate::story::Story;

/// Staves of helpers are a little smaller.
pub const HELPER: f32 = 0.92;
/// Where the staves of helpers that play on from the line before begin.
pub const EDGE: f32 = 46.0;
/// The size of the words at the notes, of code among them, and of names.
pub const SIZE: f32 = 13.8;
pub const SIZE_MONO: f32 = 13.0;
pub const NAME: f32 = 18.0;
/// From one row of words to the next, for words of one unit.
pub const LEAD: f32 = 1.13;

/// How much music fits the first line and later ones.
pub fn caps(cut: Cut) -> [Caps; 2] {
    let first = Page::new(cut, false, false);
    [
        first.caps(0.34 * cut.w),
        Page::new(cut, true, true).caps(first.x[0]),
    ]
}

/// The line on show: the last one that has something written.
pub fn on_show(p: &Plan) -> usize {
    p.systems
        .iter()
        .rposition(|s| s.items.iter().any(|i| !i.ahead))
        .unwrap_or(0)
}

/// Spreads or squeezes a line so it fits, and fills the page once it is over. `wide`: how much
/// room notes get while there are few ([`zoom`]).
pub fn spread(sys: &System, caps: &Caps, over: bool, wide: f32) -> f32 {
    let used = sys.used.max(1.0);
    let full = caps.full / used;
    let mut fit = match (over, used > caps.full * 0.45) {
        (false, _) => full.min(1.0),
        // The last line of a piece reaches the margin unless it is short.
        (true, true) => full.min(1.6),
        (true, false) => full.min(1.3_f32.max(wide)),
    };
    if !over {
        fit = fit.max(wide.min(full));
    }
    for s in &sys.spans {
        fit = fit.min(caps.lanes / s.q[1].max(1.0));
    }
    fit.max(0.3)
}

/// How much bigger the music is, and how much more room its notes get, while there is little of
/// it: a short piece fills its page too. It shrinks in a few steps as the piece grows.
pub fn zoom(p: &Plan, caps: &Caps) -> [f32; 2] {
    let [sys] = p.systems.as_slice() else {
        return [1.0, 1.0];
    };
    if !sys.spans.is_empty() {
        return [1.0, 1.0];
    }
    // The bar it waits in ends where the page does.
    let used = match sys.items.last() {
        Some(i) if i.fig == Fig::Silent => i.q[0] + 5.8,
        _ => sys.used,
    };
    match used / caps.full.max(1.0) {
        u if u < 0.13 => [1.9, 2.2],
        u if u < 0.24 => [1.65, 1.5],
        u if u < 0.37 => [1.4, 1.3],
        u if u < 0.52 => [1.2, 1.15],
        _ => [1.0, 1.0],
    }
}

/// How many helpers more share a stave, in words.
pub fn more_words(more: usize) -> String {
    format!("and {more} more")
}

/// The name at a helper's stave, and how many more share it.
pub fn stave_name(s: &Span, story: &Story) -> Option<(String, usize)> {
    let a = s.who.first().and_then(|w| story.agents.get(*w))?;
    Some((head(&a.name, plan::NAME_MAX), s.who.len().saturating_sub(1)))
}

/// One line of music on its page.
pub struct Grid<'a> {
    pub page: &'a Page,
    pub sys: &'a System,
    /// It is not the first line.
    pub later: bool,
    /// The place of `q` spaces along the stave.
    pub place: &'a dyn Fn(f32) -> f32,
    /// The height of a row of words.
    pub row: f32,
    /// How much bigger names are than the words at the notes.
    pub name: f32,
    pub code: Option<Rect>,
    pub files: Option<Rect>,
    /// The giant words.
    pub blocks: &'a [Rect],
}

/// The baseline of row `at` of a label with `lines` lines.
#[allow(clippy::too_many_arguments, clippy::cast_precision_loss)]
pub fn label_y(
    page: &Page,
    pitch: f32,
    lane: usize,
    above: bool,
    x: f32,
    row: f32,
    at: usize,
    lines: usize,
    lift: f32,
) -> f32 {
    let s = page.curve.s(x);
    let y = page.curve.y(x) + lane as f32 * pitch * s;
    if above {
        y - (3.1 + lift) * s - (at + lines.max(1) - 1) as f32 * row - 2.0
    } else {
        y + 3.5 * s + row * 0.62 + at as f32 * row
    }
}

/// Whole rows in `free`, counting one that nearly fits.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn rows(free: f32, row: f32, nearly: f32) -> usize {
    (free / row + nearly).floor().clamp(0.0, 3.0) as usize
}

impl Grid<'_> {
    fn pitch(&self) -> f32 {
        self.page.pitch_of(self.sys, self.place)
    }

    /// Where the names at the staves stand.
    fn names(&self, story: &Story, measure: &dyn Fn(&str, Style) -> f32) -> Vec<(usize, [f32; 2])> {
        let grow = self.name * 1.08;
        let own = measure(story.main_name(), Style::Italic) * grow
            + if self.later {
                measure(", bar 88", Style::Italic) * 1.1
            } else {
                0.0
            };
        let mut v = vec![(0, [30.0, 34.0 + own])];
        for s in &self.sys.spans {
            if let Some((name, more)) = stave_name(s, story) {
                let x = (self.place)(s.q[0]) + 8.0;
                v.push((
                    s.lane,
                    [
                        x,
                        x + measure(&name, Style::Italic) * grow
                            + if more > 0 {
                                8.0 + measure(&more_words(more), Style::Italic) * 1.1
                            } else {
                                0.0
                            },
                    ],
                ));
            }
        }
        v
    }

    /// How many rows of words fit under (or above) a stave between two places.
    fn free(
        &self,
        names: &[(usize, [f32; 2])],
        lane: usize,
        above: bool,
        a: f32,
        b: f32,
        lift: f32,
    ) -> usize {
        let (page, row, pitch) = (self.page, self.row, self.pitch());
        let s = page.curve.s(a);
        let ends = |a: f32, b: f32, at: usize| {
            [a, b].map(|x| label_y(page, pitch, lane, above, x, row, at, 1, lift))
        };
        let named = |lane: usize| {
            names
                .iter()
                .any(|(l, x)| *l == lane && x[0] - 8.0 < b && x[1] + 8.0 > a)
        };
        if above {
            if lift > 5.5 || named(lane) {
                return 0;
            }
            // Under the stave above is room for one row at most.
            let most = if lane > 0 { 1 } else { 3 };
            return (0..most)
                .take_while(|at| {
                    let y = ends(a, b, *at);
                    let top = y[0].min(y[1]) - row;
                    top >= 72.0
                        && !self
                            .blocks
                            .iter()
                            .any(|k| k.left() < b && k.right() + 10.0 > a && k.bottom() + 6.0 > top)
                })
                .count();
        }
        // Where the lines to helpers' staves come down.
        let calls = self
            .sys
            .brackets
            .iter()
            .filter(|(q, _)| lane == 0 && *q > 0.0)
            .any(|(q, _)| {
                let to = (self.place)(*q);
                let calls = self
                    .sys
                    .items
                    .iter()
                    .filter(|i| matches!(i.fig, Fig::Call { .. }) && i.q[0] < *q);
                calls
                    .map(|i| (self.place)(i.q[0]))
                    .filter(|x| to - x <= 90.0)
                    .any(|x| x < b && to > a)
            });
        if calls {
            return 0;
        }
        let mut most = 3;
        let below = self.sys.spans.iter().any(|s| {
            let to = if s.ended {
                (self.place)(s.q[1])
            } else {
                page.lanes_to
            };
            s.lane == lane + 1 && (self.place)(s.q[0]) - 30.0 < b && to > a
        });
        if below {
            most = most.min(rows((pitch - 7.5) * s, row, 0.35));
        }
        if named(lane + 1) {
            most = most.min(rows((pitch - 6.4) * s - 17.0, row, 0.1));
        }
        // Beams of the stave below stand up into this room.
        let notes: Vec<([f32; 2], f32)> = self
            .sys
            .items
            .iter()
            .filter(|i| i.lane == lane + 1)
            .map(|i| {
                (
                    [(self.place)(i.q[0]) - 3.0, (self.place)(i.q[1]) + 3.0],
                    // A little more: notes grow while they are written.
                    top(i) * HELPER * 1.06,
                )
            })
            .collect();
        (0..most)
            .take_while(|at| {
                let low = |a: f32, b: f32| {
                    let y = ends(a, b, *at);
                    y[0].max(y[1]) + row * 0.3
                };
                low(a, b) <= page.foot
                    && !notes.iter().any(|(x, t)| {
                        let (l, r) = (x[0].max(a), x[1].min(b));
                        l < r
                            && [l, r].iter().any(|x| {
                                #[allow(clippy::cast_precision_loss)]
                                let stave = (lane + 1) as f32 * pitch * page.curve.s(*x);
                                page.curve.y(*x) + stave - t * page.curve.s(*x) < low(*x, *x) + 1.0
                            })
                    })
                    && !self.code.iter().chain(&self.files).any(|k| {
                        let (l, r) = ((k.left() - 14.0).max(a), (k.right() + 14.0).min(b));
                        l < r && k.top() + 3.0 < low(l, r)
                    })
            })
            .count()
    }

    /// The words at the notes. `measure`: how wide words are at their size.
    pub fn labels(
        &self,
        story: &Story,
        many: Many,
        measure: &dyn Fn(&str, Style) -> f32,
    ) -> Vec<Label> {
        let names = self.names(story, measure);
        let rows = |lane: usize, above: bool, a: f32, b: f32, lift: f32| {
            self.free(&names, lane, above, a, b, lift)
        };
        labels(
            story,
            self.sys,
            &Room {
                x: self.place,
                measure,
                rows: &rows,
                right: self.page.cut.w - 24.0,
                many,
            },
        )
    }
}

/// Writes the story down for a page.
pub fn music(story: &Story, caps: [Caps; 2]) -> Plan {
    plan::plan(story, caps[0], caps[1])
}

#[cfg(test)]
mod tests {
    use super::super::labels::touching;
    use super::super::plan::tests::story as told;
    use super::super::stave::Curve;
    use super::*;
    use crate::demo::Scene;
    use crate::story::{Mood, Scope};

    /// About as wide as the real letters.
    fn measure(s: &str, style: Style) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        let n = s
            .chars()
            .map(|c| if (c as u32) < 0x2e80 { 1.0 } else { 1.9 })
            .sum::<f32>();
        n * if style == Style::Mono { 7.8 } else { 6.7 }
    }

    /// The corners of a label at `x`: its top and its foot.
    fn sides(g: &Grid, l: &Label, x: f32) -> [f32; 2] {
        let y = label_y(
            g.page,
            g.pitch(),
            l.lane,
            l.above,
            x,
            g.row,
            l.row,
            l.lines.len(),
            l.lift,
        );
        #[allow(clippy::cast_precision_loss)]
        let more = (l.lines.len() - 1) as f32 * g.row;
        [y - g.row * 0.72, y + more + g.row * 0.2]
    }

    fn check(s: &Story, w: f32, h: f32, straight: bool) -> usize {
        let mut cut = Cut {
            w,
            h,
            straight,
            column: true,
            foot: 30.0,
            letter: 8.8,
            zoom: 1.0,
            lanes: 0,
            low: false,
        };
        let p = music(s, caps(cut));
        let i = on_show(&p);
        let sys = &p.systems[i];
        let [z, wide] = zoom(&p, &caps(cut)[0]);
        cut.zoom = z;
        cut.lanes = sys.spans.iter().map(|s| s.lane).max().unwrap_or(0);
        let grow = 1.0 + (z - 1.0) * 0.32;
        let page = Page::new(cut, i > 0, sys.spans.iter().any(|s| s.carried));
        let done = s.mood == Mood::Done;
        let fit = spread(sys, &page.caps(page.x[0]), done, wide);
        let r = page.ruler();
        let place = |q: f32| if q < 0.0 { EDGE } else { r.x(q * fit) };
        let c: Curve = page.curve;
        for it in &sys.items {
            let (x, z) = (place(it.q[0]), place(it.q[1]));
            assert!(x >= 40.0 && x < w - 20.0, "a note at {x} of {w}");
            assert!(
                it.lane == 0 || z <= page.lanes_to + 1.0,
                "a helper's note at {z}, their staves end at {}",
                page.lanes_to
            );
        }
        let low = c.y(60.0)
            + (super::super::plan::LANES as f32 * page.pitch_of(sys, &place) + 2.0) * c.s(60.0)
            + 44.0;
        let g = Grid {
            page: &page,
            sys,
            later: i > 0,
            place: &place,
            row: SIZE * grow * LEAD,
            name: NAME / SIZE,
            code: page.code(low),
            files: page
                .files(low)
                .filter(|b| sys.spans.iter().all(|s| place(s.q[0]) >= b.right() + 30.0)),
            blocks: &[],
        };
        let ls = g.labels(s, Many::All, &|s, y| measure(s, y) * grow);
        let x = |l: &Label| place(sys.items[l.item].q[0]) + l.dx;
        assert!(!touching(&ls, x), "labels touch at {w} x {h}");
        for (n, l) in ls.iter().enumerate() {
            let (a, b) = (x(l), x(l) + l.w);
            assert!(
                a >= 0.0 && b <= w - 20.0,
                "{l:?} sticks out: {a} to {b} of {w}"
            );
            for at in [a, b] {
                let [top, foot] = sides(&g, l, at);
                assert!(
                    top > 40.0 && foot < h - 24.0,
                    "{l:?} is off the page: {top} to {foot} of {h}"
                );
                for k in g.code.iter().chain(&g.files) {
                    assert!(
                        at < k.left() || at > k.right() || foot < k.top() + 8.0,
                        "{l:?} stands in a box"
                    );
                }
            }
            // Nor do notes with their beams, of any stave, run through it.
            for it in &sys.items {
                let own = it.lane == l.lane;
                if own && !l.above {
                    continue;
                }
                let (l2, r2) = (a.max(place(it.q[0])), b.min(place(it.q[1])));
                for at in [l2, r2].into_iter().filter(|_| l2 < r2) {
                    let s = c.s(at);
                    let size = if it.lane > 0 { HELPER } else { 1.0 };
                    let mid = c.y(at) + it.lane as f32 * g.pitch() * s;
                    let notes = [mid - top(it) * size * s, mid + 2.0 * size * s];
                    let [t, f] = sides(&g, l, at);
                    let words = it.fig == Fig::Rest && own;
                    assert!(
                        words || f <= notes[0] + 1.5 || t >= notes[1] - 1.5,
                        "{l:?} is crossed by {it:?} at {at}: {t} to {f}, {notes:?} ({w} x {h})"
                    );
                }
            }
            // Across staves too: where two share a place, one is wholly above the other.
            for o in &ls[n + 1..] {
                let (l2, r2) = (a.max(x(o)), b.min(x(o) + o.w));
                if l2 < r2 {
                    for at in [l2, r2] {
                        let (p, q) = (sides(&g, l, at), sides(&g, o, at));
                        assert!(
                            p[1] <= q[0] + 1.0 || q[1] <= p[0] + 1.0,
                            "{l:?} and {o:?} meet at {at}: {p:?} {q:?}"
                        );
                    }
                }
            }
        }
        ls.len()
    }

    #[test]
    fn words_never_touch_and_stay_on_the_page() {
        let mut seen = 0;
        for (scene, times) in [
            (
                Scene::Harbor,
                &[4.0, 10.0, 20.0, 26.0, 35.0, 45.0, 62.0][..],
            ),
            (Scene::Long, &[30.0, 60.0, 120.0, 300.0, 610.0, 900.0]),
            (Scene::Messy, &[5.0, 18.0, 24.0, 30.0, 36.0, 41.0]),
            (Scene::Tiny, &[2.0, 6.0]),
        ] {
            for t in times {
                let s = told(scene, *t, Scope::Chat);
                for (w, h) in [
                    (1440.0, 900.0),
                    (1451.0, 1000.0),
                    (1032.0, 677.0),
                    (1226.0, 1451.0),
                    (2200.0, 900.0),
                    (1500.0, 850.0),
                ] {
                    for straight in [false, true] {
                        seen += check(&s, w, h, straight);
                    }
                }
            }
        }
        assert!(seen > 600, "only {seen} labels in all");
    }

    #[test]
    fn a_page_leaves_room_for_every_part() {
        for (w, h) in [
            (1440.0, 900.0),
            (1032.0, 677.0),
            (2200.0, 900.0),
            (1226.0, 1451.0),
        ] {
            for later in [false, true] {
                let cut = Cut {
                    w,
                    h,
                    straight: false,
                    column: true,
                    foot: 30.0,
                    letter: 8.8,
                    zoom: 1.0,
                    lanes: 0,
                    low: false,
                };
                let p = Page::new(cut, later, false);
                let code = p.code(0.7 * h).expect("room for code");
                assert!(code.bottom() <= h - 40.0 && code.right() < w);
                for x in [100.0, 0.5 * w, w - 60.0] {
                    assert!(p.curve.y(x) > 80.0 && p.curve.y(x) + 3.0 * p.curve.s(x) < h - 60.0);
                    for older in &p.small {
                        let x = x.max(p.small_x[0]);
                        assert!(
                            older.y(x) + 3.0 * older.s(x) < p.curve.y(x) - 2.0 * p.curve.s(x),
                            "an older line in the way"
                        );
                    }
                }
            }
        }
    }
}
