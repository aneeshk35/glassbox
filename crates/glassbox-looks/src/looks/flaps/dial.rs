//! The station clock: every step is an arc on its face, and its red hand is the timeline.

use std::f32::consts::TAU;
use std::sync::Arc;

use egui::{Align2, Color32, Mesh, Painter, Pos2, Rect, Shape, Ui, Vec2, pos2, vec2};

use super::palette::on_dial;
use super::{BOLD, SEMI};
use crate::host::Cx;
use crate::kit::{self, Affine, Glide, Ink, Path, fade, rgb, text};
use crate::story::Story;

/// How long one turn of the hand is, and how much of it the task has used.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    pub ms: u64,
    pub used: f32,
}

/// Round lengths of time for a whole turn, in seconds.
const TURNS: [u64; 16] = [
    10, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 14_400, 28_800, 43_200, 86_400, 172_800,
    604_800,
];
const DAY: u64 = 86_400;
/// Round steps for the numbers.
const STEPS: [u64; 15] = [
    1, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 14_400, 86_400,
];

pub fn turn(total_ms: u64) -> Turn {
    let s = total_ms / 1000;
    // A little of the turn stays free, so the end never sits on the start.
    let t = TURNS
        .into_iter()
        .find(|t| s * 100 <= t * 97)
        .unwrap_or_else(|| s.saturating_mul(100) / 97 + 1);
    let ms = t.saturating_mul(1000);
    Turn {
        ms,
        used: (total_ms as f32 / ms as f32).clamp(0.0, 0.98),
    }
}

/// The place of a moment on the face, in turns.
fn place(st: &Story, t: Turn, ms: u64) -> f32 {
    let (from, to) = st.axis.span();
    if ms <= to {
        return st.axis.pos(ms) * t.used;
    }
    let rest = from.saturating_add(t.ms).saturating_sub(to).max(1);
    t.used + (ms - to) as f32 / rest as f32 * (1.0 - t.used)
}

/// The timeline position (0..=1) for a pointer at `at` turns, when the hand was at `was`.
fn grab(at: f32, was: f32, used: f32) -> f32 {
    let used = used.max(1.0e-3);
    let mut at = at.rem_euclid(1.0);
    // Past the end: whichever end is nearer; and no jump across twelve o'clock.
    if at > used {
        at = if at - used < 1.0 - at { used } else { 0.0 };
    }
    let v = at / used;
    if (v - was).abs() > 0.75 && used > 0.6 {
        was.round()
    } else {
        v
    }
}

fn dir(turns: f32) -> Vec2 {
    let a = turns * TAU;
    vec2(a.sin(), -a.cos())
}

fn arc(c: Pos2, r: f32, a: f32, b: f32) -> Path {
    let q = TAU / 4.0;
    Path::arc(c, r, a * TAU - q, b * TAU - q)
}

#[derive(Default)]
pub struct Dial {
    /// How far the hand still is from its place, in turns, after something moved that.
    lag: Glide,
    /// Its place in the last frame, and what that depends on besides the clock.
    was: Option<(f32, (u64, u64, u32, bool))>,
    marks: Option<([i64; 8], Arc<Mesh>)>,
    /// Where the drag has put the hand.
    held: Option<f32>,
}

impl Dial {
    /// The whole clock's marks, numbers and hand on a face whose rim has radius `r`.
    pub fn show(&mut self, ui: &mut Ui, p: &Painter, c: Pos2, r: f32, words: bool, cx: &mut Cx) {
        let st = cx.story;
        let (from, to) = st.axis.span();
        let end = if st.replay {
            to
        } else {
            // A chat that is done has no clock to follow, even when no one said that it ended.
            to.max(st.end_ms.unwrap_or(if st.busy() { st.now_ms } else { to }))
        };
        let t = turn(end.saturating_sub(from));
        let u = r / 126.0;
        // Nothing has happened yet: the hand stands at twelve.
        let cursor = if st.steps.is_empty() {
            0.0
        } else {
            st.cursor()
        };

        // The pointer.
        let area = Rect::from_center_size(c, Vec2::splat(r * 2.0));
        let resp = kit::drag(ui, area, "timeline", "Timeline");
        if (resp.dragged() || resp.clicked())
            && let Some(at) = resp.interact_pointer_pos()
            && !st.steps.is_empty()
        {
            let v = at - c;
            if v.length() > r * 0.1 {
                let was = self.held.unwrap_or(cursor);
                let v = grab(v.x.atan2(-v.y) / TAU, was, t.used);
                self.held = Some(v);
                cx.scrub(v);
            }
        }
        if !resp.dragged() {
            self.held = None;
        }

        // The marks, kept until something changes.
        let key = [
            st.rev as i64,
            (t.used * 4000.0) as i64,
            t.ms as i64,
            (cursor * 4000.0) as i64,
            (c.x * 8.0) as i64,
            (c.y * 8.0) as i64,
            (r * 8.0) as i64,
            i64::from(words),
        ];
        let px = 1.0 / ui.pixels_per_point();
        if self.marks.as_ref().is_none_or(|(k, _)| *k != key) {
            self.marks = Some((key, marks(st, c, u, t, ui.pixels_per_point(), px, cursor)));
        }
        if let Some((_, m)) = &self.marks {
            p.add(Shape::Mesh(m.clone()));
        }
        // The clock moves the hand a little in every frame, like any clock: gliding after it would
        // never end. What else moves it (a click, an event, another length of the turn) is glided.
        let v = self.held.unwrap_or(cursor);
        let (home, by) = (v * t.used, (from, t.ms, v.to_bits(), st.busy()));
        if let Some((was, old)) = self.was
            && old != by
        {
            self.lag.put(self.lag.get() + was - home);
        }
        self.was = Some((home, by));
        let hand = home + self.lag.to(cx, 0.0, 0.07, 0.0005);
        if words {
            numbers(p, st, c, u, t, hand, cx);
        }

        // The hand, over its shadow.
        let turned = |o: Vec2| Affine::turn(hand * TAU).then(Affine::shift(c.to_vec2() + o));
        let red = rgb(0xa61e12);
        let mut ink = Ink::for_ui(ui);
        let shadow = Path::poly(
            &[
                pos2(-3.5, 20.0),
                pos2(-2.0, -100.0),
                pos2(2.0, -100.0),
                pos2(3.5, 20.0),
            ]
            .map(|q| (q.to_vec2() * u).to_pos2()),
            true,
        );
        ink.fill(
            &shadow.transform(&turned(vec2(3.0, 5.0) * u)),
            Color32::from_black_alpha(60),
        );
        let thick = if words { 1.0 } else { 1.7 };
        let leaf = Path::poly(
            &[
                pos2(-4.0 * thick, 24.0),
                pos2(-2.0 * thick, -84.0),
                pos2(2.0 * thick, -84.0),
                pos2(4.0 * thick, 24.0),
            ]
            .map(|q| (q.to_vec2() * u).to_pos2()),
            true,
        );
        ink.fill(&leaf.transform(&turned(Vec2::ZERO)), red);
        let knob = c + dir(hand) * 93.0 * u;
        let grown = if resp.hovered() || resp.dragged() {
            1.2
        } else {
            1.0
        } * thick.sqrt();
        ink.fill(&Path::circle(knob, 12.5 * u * grown), red);
        ink.fill(&Path::circle(knob, 7.5 * u * grown), rgb(0xfdf0d2));
        ink.fill(&Path::circle(c, 9.0 * u * thick), red);
        ink.fill(&Path::circle(c, 3.5 * u * thick), rgb(0xe9c582));
        ink.paint(p);
    }
}

fn marks(st: &Story, c: Pos2, u: f32, t: Turn, ppp: f32, px: f32, cursor: f32) -> Arc<Mesh> {
    let mut ink = Ink::new(ppp);
    // A pale track for time not used yet, so the face reads as a ring being filled.
    let at = |ms: u64| place(st, t, ms);
    let until = cursor * t.used;
    let min = (1.6 * px / (107.0 * u) / TAU).max(0.0022);
    let mut one = |s: &crate::story::Step, ahead: bool| {
        let (a, b) = (at(s.start_ms), at(s.end_ms.unwrap_or(st.now_ms)));
        let b = if ahead { b } else { b.min(until.max(a)) };
        let gap = 0.0012;
        let (a, b) = (a + gap, (b - gap).max(a + gap + min));
        let (r, w) = match s.agent {
            0 => (107.0, 11.0),
            i if i % 2 == 1 => (98.0, 4.0),
            _ => (93.0, 4.0),
        };
        let mut ink_of = on_dial(s.kind, s.failed());
        if ahead {
            ink_of = fade(ink_of, 0.3);
        }
        ink.stroke_flat(&arc(c, r * u, a, b), (w * u).max(1.2), ink_of);
    };
    for s in &st.steps {
        one(s, false);
    }
    for s in &st.ahead {
        one(s, true);
    }
    if let Some(n) = &st.needs {
        let (a, b) = (at(n.since_ms), at(st.now_ms).max(at(n.since_ms) + 0.012));
        ink.stroke_flat(&arc(c, 107.0 * u, a, b), 12.0 * u, rgb(0xffd400));
    }
    // Lines at round times.
    let dark = rgb(0x2b2119);
    let step = number_step(t);
    let (from, _) = st.axis.span();
    let fine = fine_step(step);
    let mut last = -1.0;
    let mut s = 0;
    while s < t.ms / 1000 {
        let a = at(from.saturating_add(s * 1000));
        let big = s % step == 0;
        if big || a - last > 0.0062 {
            let (i, w) = if big { (79.0, 4.0) } else { (84.0, 1.4) };
            ink.stroke_flat(
                &Path::poly(&[c + dir(a) * i * u, c + dir(a) * 90.0 * u], false),
                (w * u).max(px),
                dark,
            );
            last = a;
        }
        s += fine;
    }
    ink.into_mesh()
}

fn number_step(t: Turn) -> u64 {
    let s = t.ms / 1000;
    // Longer than a week: whole days, so there are never more numbers and lines than on any face.
    STEPS
        .into_iter()
        .find(|step| s / step <= 7)
        .unwrap_or_else(|| (s / 7).div_ceil(DAY).saturating_mul(DAY))
}

/// From one fine line to the next, in seconds.
fn fine_step(step: u64) -> u64 {
    if step >= 10 { step / 10 } else { 1 }
}

/// How many lines a face gets.
#[cfg(test)]
pub fn lines(t: Turn) -> u64 {
    (t.ms / 1000).div_ceil(fine_step(number_step(t)))
}

fn numbers(p: &Painter, st: &Story, c: Pos2, u: f32, t: Turn, hand: f32, cx: &Cx) {
    let dark = rgb(0x2b2119);
    let step = number_step(t);
    let (from, _) = st.axis.span();
    let size = (24.0 * u).max(11.0) * cx.small;
    let (unit, div) = match step {
        0..=59 if t.ms <= 60_000 => ("seconds", 1),
        0..=3599 => ("minutes", 60),
        3600..=DAY => ("hours", 3600),
        _ => ("days", DAY),
    };
    let room = size * 1.25 / (63.0 * u) / TAU;
    let mut taken: Vec<f32> = Vec::new();
    let mut s = 0;
    while s < t.ms / 1000 {
        let a = if st.steps.is_empty() {
            (s * 1000) as f32 / t.ms as f32
        } else {
            place(st, t, from.saturating_add(s * 1000))
        };
        if taken
            .iter()
            .all(|b| (a - b).abs() > room && (a - b).abs() < 1.0 - room)
        {
            // "1" beside "0:30" and "1:30" would be read as something else: all in one way.
            let label = if s == 0 || step.is_multiple_of(div) {
                (s / div).to_string()
            } else {
                format!("{}:{:02}", s / 60, s % 60)
            };
            // Only a wrong clock makes a number too long for the face.
            if label.len() > 5 {
                break;
            }
            let small = if label.len() > 3 { 0.72 } else { 1.0 };
            text::put(
                p,
                c + dir(a) * 63.0 * u,
                Align2::CENTER_CENTER,
                &label,
                BOLD,
                (size * small).max(11.0 * cx.small),
                dark,
            );
            taken.push(a);
        }
        s += step;
    }
    // A hint, on the side the hand leaves free.
    let tip = ((15.0 * u).max(11.0) * cx.small).min(19.0 * u.max(0.58));
    let below = !(0.3..0.7).contains(&hand);
    let y = if below { 34.0 } else { -34.0 };
    let ink = rgb(0x4d4032);
    let g = text::galley(p, unit, SEMI, tip, ink);
    p.galley(
        c + vec2(-g.size().x / 2.0, y * u - g.size().y / 2.0),
        g,
        ink,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_is_a_round_time_with_some_room() {
        assert_eq!(
            turn(0),
            Turn {
                ms: 10_000,
                used: 0.0
            }
        );
        assert_eq!(turn(20_000).ms, 30_000);
        assert_eq!(turn(58_000).ms, 60_000);
        assert_eq!(turn(59_900).ms, 120_000);
        assert_eq!(turn(17 * 60_000).ms, 1_800_000);
        for s in [1u64, 90, 4_000, 90_000, 3_000_000, 90_000_000] {
            let t = turn(s * 1000);
            assert!(t.used > 0.0 && t.used <= 0.98, "{s}: {t:?}");
        }
    }

    #[test]
    fn dragging_never_jumps_over_twelve() {
        assert!((grab(0.4, 0.4, 0.8) - 0.5).abs() < 1e-6);
        assert!((grab(0.85, 0.9, 0.8) - 1.0).abs() < 1e-6);
        assert!(grab(0.98, 0.1, 0.8).abs() < 1e-6);
        assert!((grab(0.02, 0.98, 0.95) - 1.0).abs() < 1e-6);
        assert!(grab(0.9, 0.0, 0.5) < 1e-6);
    }
}
