//! The posters: one for each kind of step, and one for each way a task can stand.

use egui::{Color32, Rect, pos2, vec2};

use super::cut::{
    Board, Enter, Note, P, Pen, Print, Pull, Quad, Rng, Tone, cut_convex, disc, printed, rag, star,
};
use super::letters::{self, BLACK, Hand, count};
use crate::kit::{Affine, Path, ease, mix};
use crate::story::Kind;

const TAU: f32 = std::f32::consts::TAU;
const PI: f32 = std::f32::consts::PI;

/// Which poster.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Topic {
    Ready,
    Prompt,
    Think,
    Read,
    Search,
    Web,
    Spawn,
    Edit,
    Run,
    Tool,
    Failed,
    Done,
    Stopped,
}

impl Topic {
    pub fn of(kind: Kind) -> Topic {
        match kind {
            Kind::Prompt => Topic::Prompt,
            Kind::Think | Kind::Reply => Topic::Think,
            Kind::Read => Topic::Read,
            Kind::Search => Topic::Search,
            Kind::Web => Topic::Web,
            Kind::Spawn => Topic::Spawn,
            Kind::Edit => Topic::Edit,
            Kind::Run => Topic::Run,
            Kind::Tool => Topic::Tool,
        }
    }
}

/// What a poster says. Two that are equal are the same poster.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub topic: Topic,
    /// The poster a failure rips across.
    pub base: Topic,
    pub verb: String,
    pub title: String,
    /// The helper started right after the first, or how it failed ("1 failed").
    pub more: String,
    pub seed: u32,
}

impl Spec {
    pub fn new(topic: Topic, verb: &str, title: &str, seed: u32) -> Spec {
        Spec {
            topic,
            base: topic,
            verb: verb.to_owned(),
            title: title.to_owned(),
            more: String::new(),
            seed,
        }
    }
}

/// How things stand with the step a poster is about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    /// Something still goes on.
    pub open: bool,
    /// How far the pencil got, 0..=1.
    pub progress: f32,
    /// The clock of living details, in twelfths of a second (like stop motion).
    pub tick: f32,
    /// The part added last (a second helper) went up this long ago.
    pub joined: f32,
    /// Since the task was won.
    pub won: f32,
}

/// The room a poster leaves for what is pasted on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    /// Where the headline ends (units), when the sheet lies under it.
    pub top: Option<f32>,
    /// The right end of what is printed low on the poster: helpers stick there.
    pub right: f32,
}

/// The ground colour under the lower right corner is dark.
pub fn dark_ground(s: &Spec) -> bool {
    matches!(
        if s.topic == Topic::Failed {
            s.base
        } else {
            s.topic
        },
        Topic::Run | Topic::Prompt | Topic::Search
    ) || (s.topic == Topic::Read && s.seed % 2 == 1)
}

/// Big words in as many lines as they need, filling `q`.
#[allow(clippy::too_many_arguments)]
pub fn title(
    b: &mut Board,
    id: u32,
    text: &str,
    q: Quad,
    most: usize,
    min: f32,
    p: &Print,
    from: Enter,
    delay: f32,
    gap: f32,
) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if !letters::can_cut(text) {
        let top = q.l.1.max(q.r.1);
        let bottom = q.l.2.min(q.r.2).max(top + 60.0);
        b.notes.push(Note {
            area: Rect::from_min_max(pos2(q.l.0.max(24.0), top), pos2(q.r.0 - 30.0, bottom)),
            text: text.to_owned(),
            size: ((bottom - top) * 0.42).min(150.0),
            rows: if bottom - top > 200.0 { 4 } else { 2 },
            paper: if p.fill == b.ink.w { b.ink.y } else { b.ink.w },
            ink: b.ink.k,
            delay,
        });
        return;
    }
    let lines = b
        .keep
        .lines
        .entry(id)
        .or_insert_with(|| letters::fit(text, q.w(), q.h(), most, min))
        .clone();
    lay(b, id, &lines, q, p, from, delay, gap);
}

/// Lines of big words, one under the other in `q`.
#[allow(clippy::too_many_arguments)]
fn lay(
    b: &mut Board,
    id: u32,
    lines: &[String],
    q: Quad,
    p: &Print,
    from: Enter,
    delay: f32,
    gap: f32,
) {
    let n = lines.len().max(1);
    let widest = lines.iter().map(|l| letters::units(l)).fold(1.0, f32::max);
    let mut start = delay;
    for (i, l) in lines.iter().enumerate() {
        let g = if n > 1 { 0.02 } else { 0.0 };
        let part = q.part(
            count(i) / count(n) + if i > 0 { g } else { 0.0 },
            count(i + 1) / count(n) - if i + 1 < n { g } else { 0.0 },
        );
        // A short word does not grow into bars across the whole wall.
        let own = letters::units(l);
        let w = part.w() * (own / widest).powf(0.7);
        let most = if id == 10 { 2.6 } else { 2.2 };
        let w = w.min(own / 100.0 * part.h() * most).min(part.w());
        #[allow(clippy::cast_possible_truncation)]
        b.word(
            id + i as u32,
            l,
            &part.until(part.l.0 + w),
            p,
            from,
            start,
            gap,
        );
        start += gap * count(l.chars().count()) * 0.5;
    }
}

/// A pasted strip of type. Returns where it ends.
#[allow(clippy::too_many_arguments)]
pub fn strip(
    b: &mut Board,
    id: u32,
    words: &str,
    at: P,
    size: f32,
    most: f32,
    turn: f32,
    paper: Color32,
    ink: Color32,
    delay: f32,
) -> f32 {
    let pad = size * 0.3;
    if words.is_empty() {
        return at.0;
    }
    let turn = turn * b.tilt;
    if !crate::kit::text::has_all(BLACK, words) {
        b.notes.push(Note {
            area: Rect::from_min_size(pos2(at.0, at.1), vec2(most, size * 1.3)),
            text: words.to_owned(),
            size,
            rows: 1,
            paper,
            ink,
            delay,
        });
        return at.0 + most;
    }
    let p = b.go(delay, 0.36);
    if let Some(w) = b.keep.wide.get(&id).copied() {
        if p > 0.0 {
            b.moved(id, (-(1.0 - p) * (at.0 + w + 60.0), 0.0), |_| {});
        }
        return at.0 + w;
    }
    let mut l = printed(words, BLACK, size);
    let mut size = size;
    let room = most - pad * 2.0;
    if l.width > room {
        let least = (11.5 / b.k()).min(size);
        let s = (size * room / l.width).max(least);
        l = printed(words, BLACK, s);
        size = s;
        if l.width > room {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss
            )]
            let keep = (words.chars().count() as f32 * room / l.width) as usize;
            let cut: String = words.chars().take(keep.saturating_sub(2)).collect();
            l = printed(&format!("{}\u{2026}", cut.trim_end()), BLACK, s);
        }
    }
    let w = l.width + pad * 2.0;
    let h = size * 1.12;
    b.keep.wide.insert(id, w);
    // Even when it is not to be seen yet: it is kept for when it is.
    b.moved(id, (-(1.0 - p) * (at.0 + w + 60.0), 0.0), |pen| {
        pen.with(
            Affine::turn(turn).then(Affine::shift(vec2(at.0, at.1))),
            |pen| {
                let s = (size / 50.0).clamp(0.4, 1.3);
                pen.poly(
                    &[
                        (7.0 * s, 9.0 * s),
                        (w + 12.0 * s, 5.0 * s),
                        (w + 8.0 * s, h + 9.0 * s),
                        (3.0 * s, h + 11.0 * s),
                    ],
                    ink,
                );
                pen.poly(
                    &[
                        (0.0, 2.0 * s),
                        (w + 5.0 * s, -2.0 * s),
                        (w, h + s),
                        (-5.0 * s, h - s),
                    ],
                    paper,
                );
                pen.print(&l, (pad, size * 0.9), ink);
            },
        );
    });
    at.0 + w
}

/// A burst slapped on: "42 PASSED".
pub fn burst(b: &mut Board, id: u32, words: &str, at: P, since: f32, size: f32) {
    let p = super::cut::land(b.slam, since, 0.0, 0.22, 2.4);
    if since <= 0.0 || words.is_empty() || !letters::can_cut(words) {
        return;
    }
    let (k, w) = (b.ink.k, b.ink.w);
    let hand = b.hand;
    let draw = |pen: &mut Pen| {
        let grow = (2.2 - 1.2 * p) * size;
        let m = Affine::scale(grow, grow * 0.76)
            .then(Affine::turn(-0.12 + (1.0 - p) * 0.8))
            .then(Affine::shift(vec2(at.0, at.1)));
        pen.with(m, |pen| {
            pen.poly(&star((12.0, 16.0), 224.0, 168.0, 17, 0.0, 3), k);
            pen.poly(&star((0.0, 0.0), 224.0, 168.0, 17, 0.0, 3), w);
            let lines = letters::split(words, if letters::units(words) > 420.0 { 2 } else { 1 });
            let h = 132.0 / count(lines.len()).sqrt();
            for (i, l) in lines.iter().enumerate() {
                let y0 = (count(i) - count(lines.len()) / 2.0) * h;
                pen.word(
                    l,
                    hand,
                    &Quad::new(
                        (-146.0, y0 + 4.0, y0 + h - 4.0),
                        (146.0, y0 - 2.0, y0 + h + 2.0),
                    ),
                    k,
                );
            }
        });
    };
    if p == 1.0 {
        b.still(id, draw)
    } else {
        b.live(draw)
    }
}

/// Puts the poster up.
pub fn poster(b: &mut Board, s: &Spec, m: &Moment, room: &Room) {
    match s.topic {
        Topic::Ready => ready(b),
        Topic::Prompt => prompt(b, s),
        Topic::Think => think(b, s, m, room),
        Topic::Read => read(b, s, m, room),
        Topic::Search => search(b, s, room),
        Topic::Web => web(b, s, m, room),
        Topic::Spawn => spawn(b, s, m, room),
        Topic::Edit => edit(b, s, m, room),
        Topic::Run => run(b, s, m, room),
        Topic::Tool => tool(b, s, m, room),
        Topic::Failed => failed(b, s, m, room),
        Topic::Done => done(b, m, room),
        Topic::Stopped => stopped(b, room),
    }
}

/// The places of the mockup (1078 by 900) on a poster of another shape.
#[derive(Clone, Copy)]
struct To {
    x: f32,
    y: f32,
}

impl To {
    fn new(b: &Board) -> To {
        To {
            x: b.w / 1078.0,
            y: b.h / 900.0,
        }
    }
}

fn prompt(b: &mut Board, s: &Spec) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let to = To::new(b);
    if b.pull(Pull::Up, 7) {
        let band = b.band((128.0 * to.y, 212.0 * to.y), (36.0 * to.y, 84.0 * to.y));
        let all = b.all();
        b.still(1, |p| {
            p.rect(-20.0, -20.0, all.width() + 60.0, all.height() + 40.0, k);
            p.poly(&band, w);
        });
    }
    b.pulled();
    let text = s.title.trim();
    if !letters::can_cut(text) {
        b.notes.push(Note {
            area: Rect::from_min_max(pos2(30.0, 250.0 * to.y), pos2(b.w - 60.0, b.h - 40.0)),
            text: text.to_owned(),
            size: 96.0,
            rows: 6,
            paper: y,
            ink: k,
            delay: 0.16,
        });
        return;
    }
    // Long questions lose their end.
    let c: Vec<char> = text.chars().collect();
    let text = if c.len() > 110 {
        format!("{}\u{2026}", c[..108].iter().collect::<String>().trim_end())
    } else {
        text.to_owned()
    };
    let q = b.quad(
        -12.0,
        b.w + 6.0,
        (232.0 * to.y, 890.0 * to.y),
        (104.0 * to.y, 890.0 * to.y),
    );
    let n = match text.chars().count() {
        0..=9 => 1,
        10..=22 => 2,
        23..=48 => 3,
        49..=76 => 4,
        _ => 5,
    };
    let lines = b
        .keep
        .lines
        .entry(10)
        .or_insert_with(|| letters::split(&text, n))
        .clone();
    // Longer lines get more height, so their letters stay as fat as those of the short ones.
    let own: Vec<f32> = lines.iter().map(|l| letters::units(l).powf(0.8)).collect();
    let sum: f32 = own.iter().sum();
    let mut v = 0.0;
    for (i, l) in lines.iter().enumerate() {
        let h = own[i] / sum;
        let part = q.part(v + if i > 0 { 0.012 } else { 0.0 }, v + h - 0.012);
        v += h;
        let ink = if i % 2 == 1 { w } else { y };
        #[allow(clippy::cast_possible_truncation)]
        b.word(
            10 + i as u32,
            l,
            &part,
            &Print::flat(ink),
            Enter::Air,
            0.16 + 0.1 * count(i),
            0.016,
        );
    }
}

/// Rows of helpers' and other small words at the bottom left of a full poster.
fn think(b: &mut Board, s: &Spec, m: &Moment, room: &Room) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let to = To::new(b);
    let all = b.all();
    let mid = (640.0 * to.x, 330.0 * to.y);
    // With nothing to say the word itself comes lower and larger.
    let alone = s.title.trim().is_empty();
    // Helpers stick in the lower right corner: the word makes room.
    let up = if room.right > b.w * 0.9 {
        0.0
    } else if alone {
        136.0
    } else {
        88.0
    };
    let v = |y: f32| (y - up) * to.y;
    let band = if alone {
        b.band((v(596.0), v(842.0)), (v(410.0), v(740.0)))
    } else {
        b.band((v(566.0), v(742.0)), (v(394.0), v(664.0)))
    };
    if b.pull(Pull::Down, 8) {
        b.still(1, |p| {
            p.rect(-20.0, -20.0, all.width() + 60.0, all.height() + 40.0, w);
            p.dots(all, 19.0, 33.0, k, |x, y| {
                ((x - mid.0).hypot(y - mid.1) - 330.0) / 560.0
            });
        });
        let go = b.go(0.05, 0.6);
        let draw = |p: &mut Pen| {
            let n = 150;
            let (mut a, mut c) = (Vec::with_capacity(n * 2), Vec::with_capacity(n));
            for i in 0..=n {
                let t = count(i) / count(n) * TAU * 3.1 * go;
                let (q, wide) = (8.0 + t * 21.0, 6.0 + t * 2.7);
                a.push((mid.0 + t.cos() * q, mid.1 + t.sin() * q));
                c.push((mid.0 + t.cos() * (q + wide), mid.1 + t.sin() * (q + wide)));
            }
            c.reverse();
            a.extend(c);
            p.poly(&a, y);
        };
        if go >= 1.0 {
            b.turned(2, m.tick * 0.22, mid, draw)
        } else {
            b.live(draw)
        }
        b.still(3, |p| p.poly(&band, k));
    }
    b.pulled();
    let q = if alone {
        b.quad(-12.0, b.w + 4.0, (v(618.0), v(822.0)), (v(436.0), v(720.0)))
    } else {
        b.quad(-12.0, b.w + 4.0, (v(588.0), v(724.0)), (v(420.0), v(646.0)))
    };
    let verb = if s.verb.is_empty() {
        "Thinking"
    } else {
        &s.verb
    };
    title(
        b,
        10,
        verb,
        q,
        1,
        0.1,
        &Print::flat(y),
        Enter::Top,
        0.16,
        0.035,
    );
    if alone {
        return;
    }
    // What it says, on two strips.
    let size = 60.0_f32.max(13.0 / b.k());
    let y0 = v(742.0);
    let end = room.right - 40.0;
    let words = s.title.as_str();
    if words.chars().count() < 18 {
        strip(b, 20, words, (40.0, y0), size, end - 40.0, -0.03, w, k, 0.3);
        return;
    }
    let (first, rest) = halves(words);
    let a = strip(b, 20, first, (40.0, y0), size, end - 40.0, -0.03, w, k, 0.3);
    let from = (a * 0.42).min(250.0).min(end * 0.3);
    strip(
        b,
        21,
        rest,
        (from, y0 + size * 1.14),
        size,
        end - from,
        -0.03,
        k,
        w,
        0.4,
    );
}

/// A sentence in two, at the space nearest its middle.
fn halves(s: &str) -> (&str, &str) {
    let mid = s.len() / 2;
    let at = s
        .char_indices()
        .filter(|(_, c)| c.is_whitespace())
        .min_by_key(|(i, _)| i.abs_diff(mid))
        .map_or(s.len(), |(i, _)| i);
    (s[..at].trim(), s[at..].trim())
}

fn read(b: &mut Board, s: &Spec, m: &Moment, room: &Room) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let to = To::new(b);
    let all = b.all();
    let odd = s.seed % 2 == 1;
    let (ground, ink) = if odd { (k, y) } else { (y, k) };
    let band = b.band((540.0 * to.y, 632.0 * to.y), (406.0 * to.y, 538.0 * to.y));
    // The eye keeps its roundness and grows with the room above the words.
    let e = (to.y * 0.96).min(1.5).min(to.x * 1.02).max(1.0);
    let wide = (to.x / e).clamp(1.0, 1.5) * e;
    let (cx, cy) = (540.0 * to.x, 326.0 * to.y);
    if b.pull(if odd { Pull::Left } else { Pull::Right }, 5) {
        b.still(1, |p| {
            p.rect(
                -20.0,
                -20.0,
                all.width() + 60.0,
                all.height() + 40.0,
                ground,
            );
            if to.x > 1.25 {
                p.dots(
                    Rect::from_min_max(all.min, pos2(all.right(), 560.0 * to.y)),
                    17.0,
                    24.0,
                    ink,
                    |x, _| {
                        (((x - cx).abs() - 470.0 * wide)
                            / (all.width() * 0.5 - 470.0 * wide).max(1.0))
                            * 0.5
                    },
                );
            }
        });
        // The lids snap open.
        let blink = ((m.tick % 4.3) - 4.1).abs() < 0.07;
        let open = if b.age < 0.9 {
            b.land(0.1, 0.45, 1.9).max(0.02)
        } else if blink {
            0.1
        } else {
            1.0
        };
        let look = if m.open { (m.tick * 3.6).sin() } else { 0.3 };
        let px = look * 112.0 * e;
        let tilt = b.tilt;
        let lid = |side: f32, u: f32| {
            let v = (PI * u).sin().max(0.0).powf(0.82) * 208.0 * e * open;
            (
                cx - 470.0 * wide + 940.0 * wide * u,
                cy + side * v + (u - 0.5) * -90.0 * e * tilt,
            )
        };
        let n = 26;
        let upper: Vec<P> = (0..=n).map(|i| lid(-1.0, count(i) / count(n))).collect();
        let lower: Vec<P> = (0..=n)
            .rev()
            .map(|i| lid(1.0, count(i) / count(n)))
            .collect();
        b.live(|p| {
            for i in 0..11 {
                let u = 0.1 + count(i) * 0.08;
                let (x, y) = lid(-1.0, u);
                let a = -1.57 + (u - 0.5) * 1.7;
                let len = (120.0 + if i % 2 == 1 { 34.0 } else { 0.0 }) * e;
                p.poly(
                    &[
                        (x - 26.0 * e, y + 16.0 * e),
                        (x + a.cos() * len, y + a.sin() * len),
                        (x + 26.0 * e, y + 12.0 * e),
                    ],
                    ink,
                );
            }
            let mut rim: Vec<P> = upper
                .iter()
                .map(|q| (q.0 + (q.0 - cx) * 0.06, q.1 - 24.0 * e))
                .collect();
            rim.extend(
                lower
                    .iter()
                    .map(|q| (q.0 + (q.0 - cx) * 0.06, q.1 + 18.0 * e)),
            );
            p.poly(&rim, ink);
            let mut lens = upper.clone();
            lens.extend(&lower);
            p.poly(&lens, w);
        });
        // The iris, cut off where the lids are.
        let at = (cx + px, cy - px * 0.09);
        let mut lens: Vec<_> = upper
            .iter()
            .step_by(2)
            .chain(lower.iter().step_by(2))
            .map(|q| pos2(q.0, q.1))
            .collect();
        lens.dedup();
        let free = clear_of(&lens, pos2(at.0, at.1), 176.0 * e);
        let draw = |p: &mut Pen| {
            p.poly(&disc((cx, cy), 172.0 * e, 44), k);
            p.dots(
                Rect::from_center_size(pos2(cx, cy), vec2(330.0, 330.0) * e),
                10.0 * e,
                15.0,
                y,
                |x, y| {
                    let d = (x - cx).hypot(y - cy) / e;
                    if !(66.0..=158.0).contains(&d) {
                        0.0
                    } else {
                        0.95 - (d - 112.0).abs() / 60.0
                    }
                },
            );
            p.poly(&disc((cx, cy), 70.0 * e, 22), k);
            p.poly(
                &[(20.0, -62.0), (64.0, -50.0), (50.0, -12.0), (16.0, -24.0)]
                    .map(|(x, y)| (cx + x * e, cy + y * e)),
                w,
            );
        };
        if free {
            b.moved(2, (at.0 - cx, at.1 - cy), draw);
        } else {
            let mut pen = b.pen();
            pen.with(Affine::shift(vec2(at.0 - cx, at.1 - cy)), draw);
            let edge: Vec<_> = lens.iter().map(|q| pen.m.apply(*q)).collect();
            let m = cut_convex(&pen.done(), &edge);
            b.mesh(m);
        }
        b.still(3, |p| {
            p.poly(&band, w);
            let (l, r) = (band[3], band[2]);
            p.poly(
                &[
                    (l.0, l.1),
                    (r.0, r.1),
                    (r.0, all.height() + 20.0),
                    (l.0, all.height() + 20.0),
                ],
                ground,
            );
        });
    }
    b.pulled();
    let q = b.quad(
        14.0,
        b.w - 26.0,
        (552.0 * to.y, 620.0 * to.y),
        (424.0 * to.y, 526.0 * to.y),
    );
    title(
        b,
        10,
        &s.verb,
        q,
        1,
        0.1,
        &Print::flat(k),
        Enter::Left,
        0.14,
        0.02,
    );
    let q = b
        .quad(
            -12.0,
            b.w + 4.0,
            (656.0 * to.y, 888.0 * to.y),
            (562.0 * to.y, 888.0 * to.y),
        )
        .until(room.right);
    let tone = Tone {
        ink: ground,
        cell: 12.0,
        from: 715.0 * to.y,
        to: 925.0 * to.y,
        slope: 0.0,
        most: 0.52,
    };
    title(
        b,
        12,
        &s.title,
        q,
        3,
        0.3,
        &Print {
            tone: Some(tone),
            ..Print::flat(ink)
        },
        Enter::Air,
        0.22,
        0.03,
    );
}

/// Whether a circle lies wholly inside the convex outline `c`.
fn clear_of(c: &[egui::Pos2], at: egui::Pos2, r: f32) -> bool {
    let n = c.len();
    (0..n).all(|i| {
        let (a, b) = (c[i], c[(i + 1) % n]);
        let e = (b - a).normalized();
        // Clockwise on screen: inside is to the right.
        (at - a).dot(-e.rot90()) >= r
    })
}

fn search(b: &mut Board, s: &Spec, room: &Room) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let to = To::new(b);
    let all = b.all();
    let from = (96.0, 770.0 * to.y);
    let far = b.w + 22.0;
    if b.pull(Pull::Right, 5) {
        b.still(1, |p| {
            p.rect(-20.0, -20.0, all.width() + 60.0, all.height() + 40.0, k)
        });
        let open = b.land(0.12, 0.4, 1.2);
        if b.age > 0.12 {
            let mid = 402.0 * to.y;
            let a = open.max(0.0) * 480.0 * to.y;
            let beam = [
                (from.0, from.1 - 34.0),
                (far, mid - a),
                (far, mid + a + 40.0),
                (from.0, from.1 + 34.0),
            ];
            let draw = |p: &mut Pen| {
                p.poly(&beam, y);
                let mut inner = Pen::new_like(p);
                inner.dots(all, 13.0, 12.0, k, |x, _| {
                    (if x < 300.0 { (300.0 - x) / 300.0 } else { 0.0 })
                        + (x - (all.width() - 78.0)) / 400.0
                });
                let edge = beam.map(|q| p.m.apply(pos2(q.0, q.1)));
                p.paste(&cut_convex(&inner.done(), &edge));
            };
            if open == 1.0 {
                b.still(2, draw)
            } else {
                b.live(draw)
            }
        }
        b.still(3, |p| {
            let m = Affine::turn(-0.36).then(Affine::shift(vec2(from.0, from.1)));
            p.with(m, |p| {
                p.poly(
                    &[
                        (-240.0, -30.0),
                        (-56.0, -34.0),
                        (20.0, -70.0),
                        (46.0, -66.0),
                        (50.0, 70.0),
                        (22.0, 74.0),
                        (-56.0, 38.0),
                        (-240.0, 34.0),
                    ],
                    w,
                );
                p.poly(
                    &[(20.0, -70.0), (46.0, -66.0), (50.0, 70.0), (22.0, 74.0)],
                    k,
                );
                p.poly(
                    &[(24.0, -58.0), (38.0, -56.0), (40.0, 60.0), (26.0, 62.0)],
                    y,
                );
                p.poly(
                    &[
                        (-240.0, 10.0),
                        (-56.0, 12.0),
                        (22.0, 48.0),
                        (22.0, 74.0),
                        (-56.0, 38.0),
                        (-240.0, 34.0),
                    ],
                    k,
                );
                p.poly(
                    &[
                        (-130.0, -18.0),
                        (-84.0, -19.0),
                        (-84.0, -5.0),
                        (-130.0, -4.0),
                    ],
                    k,
                );
            });
        });
    }
    b.pulled();
    let q = b.quad(
        22.0,
        640.0 * to.x,
        (250.0 * to.y, 372.0 * to.y),
        (-22.0 * to.y, 152.0 * to.y),
    );
    title(
        b,
        10,
        &s.verb,
        q,
        1,
        0.1,
        &Print::flat(w),
        Enter::Left,
        0.2,
        0.02,
    );
    // The words asked for lie in the beam, one under the other, growing with the distance.
    let text = s.title.trim();
    let rows = |f: f32, v: f32| mix(from.1 - 34.0 + 68.0 * v, (-78.0 + 1000.0 * v) * to.y, f);
    let (f0, f1) = (0.27, ((room.right - from.0) / (far - from.0)).min(1.0));
    let (x0, x1) = (mix(from.0, far, f0), mix(from.0, far, f1));
    if !letters::can_cut(text) {
        b.notes.push(Note {
            area: Rect::from_min_max(pos2(x0 + 40.0, 420.0 * to.y), pos2(x1 - 40.0, 700.0 * to.y)),
            text: text.to_owned(),
            size: 90.0,
            rows: 3,
            paper: w,
            ink: k,
            delay: 0.3,
        });
        return;
    }
    let text = letters::shorten(text, 64);
    let words = text.split_whitespace().count();
    let n = match text.chars().count() {
        0..=7 => 1,
        8..=16 => words.clamp(1, 2),
        17..=25 => words.clamp(2, 3),
        _ => words
            .clamp(3, 5)
            .min(4 + usize::from(text.chars().count() > 44)),
    };
    let lines = b
        .keep
        .lines
        .entry(12)
        .or_insert_with(|| letters::split(&text, n))
        .clone();
    let n = lines.len();
    for (i, l) in lines.iter().enumerate() {
        let (v0, v1) = (count(i) / count(n) + 0.012, count(i + 1) / count(n) - 0.012);
        let q = Quad::new(
            (x0, rows(f0, v0), rows(f0, v1)),
            (x1, rows(f1, v0), rows(f1, v1)),
        );
        // One short word is not pulled out like dough.
        let most = letters::units(l) / 100.0 * q.h() * 1.5;
        let q = if q.w() > most {
            Quad::new(
                (
                    q.r.0 - most,
                    mix(q.r.1, q.l.1, most / q.w()),
                    mix(q.r.2, q.l.2, most / q.w()),
                ),
                q.r,
            )
        } else {
            q
        };
        #[allow(clippy::cast_possible_truncation)]
        b.word(
            12 + i as u32,
            l,
            &q,
            &Print {
                loose: 0.01,
                ..Print::flat(k)
            },
            Enter::Air,
            0.3 + 0.07 * count(i),
            0.02,
        );
    }
}

fn web(b: &mut Board, s: &Spec, m: &Moment, room: &Room) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let to = To::new(b);
    let all = b.all();
    let r = 400.0 * to.y.min(to.x * 1.05);
    let c = (640.0 * to.x, 400.0 * to.y);
    let band = b.band((214.0 * to.y, 300.0 * to.y), (36.0 * to.y, 148.0 * to.y));
    if b.pull(Pull::Left, 6) {
        b.still(1, |p| {
            p.rect(-20.0, -20.0, all.width() + 60.0, all.height() + 40.0, w)
        });
        let grow = b.land(0.08, 0.45, 1.3);
        if b.age > 0.08 {
            let lines = |p: &mut Pen, turn: f32| {
                let tip = Affine::turn(-0.32).then(Affine::shift(vec2(c.0, c.1)));
                p.with(tip, |p| {
                    for i in 0..6 {
                        let q = ((count(i) / 6.0 + turn) % 1.0) * PI;
                        let rx = q.cos() * r;
                        let side = if rx < 0.0 { -1.0 } else { 1.0 };
                        let half: Vec<_> = (0..=20)
                            .map(|j| {
                                let a = -PI / 2.0 + count(j) / 20.0 * PI;
                                pos2(a.cos() * rx.abs() * side, a.sin() * r)
                            })
                            .collect();
                        p.curve(&Path::poly(&half, false), 9.0, w);
                    }
                    for v in [-0.6, -0.275, 0.075, 0.425, 0.725] {
                        let half = (1.0_f32 - v * v).sqrt() * r;
                        let at = pos2(0.0, v * r - 0.1 * r);
                        let bow: Vec<_> = (0..=18)
                            .map(|j| {
                                let a = count(j) / 18.0 * PI;
                                // Kept inside the globe.
                                let q = at + vec2(a.cos() * half, a.sin() * half * 0.22);
                                let d = q.to_vec2().length();
                                if d > r * 0.985 {
                                    (q.to_vec2() * (r * 0.985 / d)).to_pos2()
                                } else {
                                    q
                                }
                            })
                            .collect();
                        p.curve(&Path::poly(&bow, false), 9.0, w);
                    }
                });
            };
            let ball = |p: &mut Pen| {
                p.poly(&disc((c.0 + 20.0, c.1 + 24.0), r * 1.01, 44), k);
                p.poly(&disc(c, r, 44), y);
            };
            let shade = |p: &mut Pen| {
                p.dots(
                    Rect::from_center_size(pos2(c.0, c.1), vec2(r, r) * 2.0),
                    16.0,
                    20.0,
                    k,
                    |x, y| {
                        let d = (x - c.0).hypot(y - c.1) / r;
                        let l = (x - c.0 + 0.35 * r).hypot(y - c.1 + 0.375 * r) / (1.4 * r);
                        if d > 0.985 { 0.0 } else { (l - 0.42) * 1.15 }
                    },
                );
            };
            if grow == 1.0 {
                b.still(2, ball);
                b.live(|p| lines(p, m.tick * 0.02));
                b.still(3, shade);
            } else {
                b.live(|p| {
                    let m = Affine::shift(vec2(-c.0, -c.1))
                        .then(Affine::scale(grow, grow))
                        .then(Affine::turn((1.0 - grow) * 2.0))
                        .then(Affine::shift(vec2(c.0, c.1)));
                    p.with(m, |p| {
                        ball(p);
                        lines(p, 0.0);
                        shade(p);
                    });
                });
            }
        }
        b.still(4, |p| p.poly(&band, k));
    }
    b.pulled();
    let q = b.quad(
        14.0,
        b.w - 26.0,
        (224.0 * to.y, 288.0 * to.y),
        (58.0 * to.y, 142.0 * to.y),
    );
    title(
        b,
        10,
        &s.verb,
        q,
        1,
        0.1,
        &Print::flat(w),
        Enter::Right,
        0.16,
        0.02,
    );
    names(b, s.title.trim(), room, to, 0.24);
}

/// A name in up to three rows over the picture, each letter with a paper rim ("DEVELOPER." /
/// "MOZILLA." / "ORG").
fn names(b: &mut Board, text: &str, room: &Room, to: To, delay: f32) {
    let (k, w) = (b.ink.k, b.ink.w);
    let print = Print {
        edge: Some((13.0, w)),
        ..Print::flat(k)
    };
    let q = b
        .quad(
            -12.0,
            b.w - 14.0,
            (318.0 * to.y, 888.0 * to.y),
            (172.0 * to.y, 888.0 * to.y),
        )
        .until(room.right - 14.0);
    if text.is_empty() {
        return;
    }
    if !letters::can_cut(text) {
        title(b, 12, text, q, 3, 0.3, &print, Enter::Air, delay, 0.02);
        return;
    }
    let dots: Vec<&str> = text.split('.').filter(|p| !p.is_empty()).collect();
    let lines: Vec<String> = if let Some(l) = b.keep.lines.get(&12) {
        l.clone()
    } else if dots.len() == 3 && !text.contains(' ') && letters::units(text) < 2600.0 {
        dots.iter()
            .enumerate()
            .map(|(i, p)| letters::loud(p) + if i < 2 { "." } else { "" })
            .collect()
    } else {
        let n = match text.chars().count() {
            0..=8 => 1,
            9..=18 => 2,
            _ => 3,
        };
        letters::fit(text, q.w(), q.h(), n, 0.3)
    };
    b.keep.lines.insert(12, lines.clone());
    let n = count(lines.len());
    let widest = lines.iter().map(|l| letters::units(l)).fold(1.0, f32::max);
    for (i, l) in lines.iter().enumerate() {
        let part = q.part(
            count(i) / n + if i > 0 { 0.022 } else { 0.0 },
            count(i + 1) / n - 0.014,
        );
        let own = letters::units(l);
        let wide = (part.w() * (own / widest).powf(0.75)).min(own / 100.0 * part.h() * 1.5);
        #[allow(clippy::cast_possible_truncation)]
        b.word(
            12 + i as u32,
            l,
            &part.until(part.l.0 + wide),
            &print,
            Enter::Air,
            delay + 0.1 * count(i),
            0.02,
        );
    }
}

fn spawn(b: &mut Board, s: &Spec, m: &Moment, room: &Room) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let to = To::new(b);
    let all = b.all();
    let two = !s.more.is_empty();
    let band = b.band((116.0 * to.y, 212.0 * to.y), (10.0 * to.y, 94.0 * to.y));
    let low = b.slant(508.0 * to.y, 340.0 * to.y);
    if b.pull(Pull::Right, 5) {
        b.still(1, |p| {
            p.rect(-20.0, -20.0, all.width() + 60.0, all.height() + 40.0, y);
            p.dots(all, 15.0, 38.0, k, |x, y| {
                (y / to.y - 560.0) / 420.0 * 0.75 + (x / to.x - 800.0) / 1400.0
            });
        });
    }
    b.pulled();
    if two {
        // The second one's half of the poster comes up from below.
        let up = 1.0 - super::cut::go(b.slam, m.joined, 0.0, 0.35);
        b.moved(2, (0.0, up * all.height() * 0.6), |p| {
            let half = [
                (-20.0, low.0),
                (all.width() + 30.0, low.1),
                (all.width() + 30.0, all.height() + 20.0),
                (-20.0, all.height() + 20.0),
            ];
            p.poly(&half, k);
            p.dots(all, 15.0, 38.0, y, |x, y| {
                let edge = mix(low.0, low.1, x / all.width());
                if y < edge + 12.0 {
                    0.0
                } else {
                    (y / to.y - 520.0) / 420.0 * 0.8 + (x / to.x - 900.0) / 1200.0
                }
            });
        });
    }
    let slide = (1.0 - b.go(0.05, 0.35)) * all.width() * 1.2;
    b.moved(3, (slide, 0.0), |p| p.poly(&band, w));
    let q = b.quad(
        420.0 * to.x,
        b.w - 14.0,
        (126.0 * to.y, 210.0 * to.y),
        (20.0 * to.y, 88.0 * to.y),
    );
    title(
        b,
        10,
        &s.verb,
        q,
        1,
        0.1,
        &Print::flat(k),
        Enter::Right,
        0.12,
        0.02,
    );
    let q = b.quad(
        -12.0,
        b.w + 4.0,
        (236.0 * to.y, 494.0 * to.y),
        (120.0 * to.y, 320.0 * to.y),
    );
    title(
        b,
        12,
        &s.title,
        q,
        2,
        0.34,
        &Print::flat(k),
        Enter::Air,
        0.14,
        0.04,
    );
    if two {
        let q = b
            .quad(
                -12.0,
                b.w,
                (536.0 * to.y, 890.0 * to.y),
                (402.0 * to.y, 890.0 * to.y),
            )
            .until(room.right.min(b.w * 0.63));
        let age = b.age;
        b.age = if m.joined < 9.0 { m.joined } else { age };
        title(
            b,
            16,
            &s.more,
            q,
            2,
            0.26,
            &Print::flat(y),
            Enter::Air,
            0.08,
            0.04,
        );
        b.age = age;
    }
}

/// The headline of a poster with the sheet under it: how much taller than in the mockup.
fn tall(b: &Board, room: &Room) -> f32 {
    room.top.unwrap_or(b.h * 0.7) / 446.0
}

fn edit(b: &mut Board, s: &Spec, m: &Moment, room: &Room) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let to = To::new(b);
    let t = tall(b, room);
    let all = b.all();
    let band = b.band((184.0 * t, 282.0 * t), (-14.0 * t, 104.0 * t));
    if b.pull(Pull::Right, 5) {
        b.still(1, |p| {
            p.rect(-20.0, -20.0, all.width() + 60.0, all.height() + 40.0, y);
            let (l, r) = (band[0], band[1]);
            p.poly(
                &[
                    (-20.0, -20.0),
                    (r.0, -20.0),
                    (r.0, r.1 + 4.0),
                    (l.0, l.1 + 4.0),
                ],
                w,
            );
            p.dots(
                Rect::from_min_max(all.min, pos2(all.right(), band[0].1.max(band[1].1))),
                15.0,
                24.0,
                k,
                |x, y| {
                    let edge = mix(band[0].1, band[1].1, x / all.width());
                    let (x, yy) = (x / to.x, y / t);
                    if y > edge + 8.0 {
                        0.0
                    } else {
                        0.98 - (yy + x * 0.2) / 330.0 - (1078.0 - x) / 2600.0
                    }
                },
            );
            if room.top.is_none() {
                p.dots(all, 15.0, 38.0, k, |x, y| {
                    (y / all.height() - 0.76) * 2.6 + (x / all.width() - 0.8) * 0.4
                });
            }
        });
    }
    b.pulled();
    let slide = (b.go(0.04, 0.36) - 1.0) * all.width() * 1.2;
    b.moved(2, (slide, 0.0), |p| p.poly(&band, k));
    let q = b.quad(-6.0, b.w + 4.0, (197.0 * t, 268.0 * t), (6.0 * t, 92.0 * t));
    title(
        b,
        10,
        &s.verb,
        q,
        1,
        0.1,
        &Print::flat(y),
        Enter::Left,
        0.1,
        0.02,
    );
    let q = b.quad(
        -12.0,
        b.w + 4.0,
        (296.0 * t, 432.0 * t),
        (122.0 * t, 316.0 * t),
    );
    let (tl, tr) = b.slant(372.0 * t, 266.0 * t);
    let tone = Tone {
        ink: y,
        cell: 11.0,
        from: tl - 12.0 * t,
        to: tl + 150.0 * t,
        slope: (tr - tl) / b.w * 1.7,
        most: 0.62,
    };
    title(
        b,
        12,
        &s.title,
        q,
        2,
        0.4,
        &Print {
            tone: Some(tone),
            ..Print::flat(k)
        },
        Enter::Air,
        0.2,
        0.03,
    );
    // A pencil rules the line under the name; how far it got is how much of the edit is there.
    let (l, r) = b.slant(446.0 * t, 338.0 * t);
    let wide = b.w;
    let line = |x: f32| mix(l, r, x / wide);
    let tip = (0.86 * b.w * if b.age < 0.3 { 0.0 } else { m.progress }).max(0.0);
    let shake = if m.open {
        (m.tick * 26.0).sin() * 1.6
    } else {
        0.0
    };
    let angle = ((r - l) / b.w).atan()
        + if m.open {
            -0.035 + (m.tick * 17.0).sin() * 0.012
        } else {
            0.02
        };
    let size = 1.16 * t.clamp(1.0, 1.5);
    b.live(|p| {
        let mut rng = Rng::new(4);
        let (mut top, mut low) = (Vec::new(), Vec::new());
        let mut x = -10.0;
        while x <= tip {
            top.push((x, line(x) - 3.0 - rng.next() * 4.0));
            low.push((x, line(x) + 4.0 + rng.next() * 5.0));
            x += 22.0;
        }
        top.push((tip, line(tip) - 2.0));
        low.push((tip, line(tip) + 2.0));
        low.reverse();
        top.extend(low);
        p.poly(&top, k);
        let m = Affine::scale(size, size)
            .then(Affine::turn(angle))
            .then(Affine::shift(vec2(tip, line(tip) + shake)));
        p.with(m, |p| pencil(p, k, y, w));
    });
}

fn pencil(p: &mut Pen, k: Color32, y: Color32, w: Color32) {
    let l = 250.0;
    p.poly(
        &[
            (10.0, 6.0),
            (54.0, 26.0),
            (l + 8.0, 26.0),
            (l + 8.0, 34.0),
            (50.0, 34.0),
        ],
        k,
    );
    p.poly(
        &[
            (0.0, 0.0),
            (52.0, -19.0),
            (l, -19.0),
            (l, 19.0),
            (52.0, 19.0),
        ],
        k,
    );
    p.poly(
        &[
            (14.0, -3.0),
            (50.0, -15.0),
            (58.0, -8.0),
            (52.0, -2.0),
            (60.0, 6.0),
            (51.0, 15.0),
            (14.0, 3.0),
        ],
        w,
    );
    p.poly(
        &[
            (60.0, -14.0),
            (l - 52.0, -14.0),
            (l - 52.0, -5.0),
            (62.0, -5.0),
        ],
        w,
    );
    p.poly(
        &[(64.0, 0.0), (l - 52.0, 0.0), (l - 52.0, 4.0), (64.0, 4.0)],
        y,
    );
    p.poly(
        &[
            (l - 46.0, -15.0),
            (l - 22.0, -15.0),
            (l - 22.0, 15.0),
            (l - 46.0, 15.0),
        ],
        w,
    );
    p.poly(
        &[
            (l - 38.0, -19.0),
            (l - 34.0, -19.0),
            (l - 34.0, 19.0),
            (l - 38.0, 19.0),
        ],
        k,
    );
}

fn run(b: &mut Board, s: &Spec, m: &Moment, room: &Room) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let t = tall(b, room);
    let all = b.all();
    let band = b.band((184.0 * t, 282.0 * t), (-14.0 * t, 104.0 * t));
    let under = b.band((280.0 * t, 446.0 * t), (100.0 * t, 324.0 * t));
    if b.pull(Pull::Left, 6) {
        b.still(1, |p| {
            p.rect(-20.0, -20.0, all.width() + 60.0, all.height() + 40.0, k)
        });
        let fall = (under[1].1 - under[0].1) / all.width();
        let wide = all.width() + 360.0;
        let lines = |p: &mut Pen| {
            let mut rng = Rng::new(s.seed.wrapping_add(3));
            for i in 0..18 {
                let u = rng.next();
                let len = 300.0 + rng.next() * 700.0;
                let th = 3.0 + rng.next() * 15.0;
                let speed = 700.0 + rng.next() * 900.0;
                let x = if m.open {
                    wide - 60.0 - ((m.tick * speed + u * (wide + 1000.0)) % (wide + 1000.0))
                } else {
                    u * wide * 0.8 - 200.0
                };
                let y0 = (count(i) - 1.5) * all.height() / 15.0 + 120.0;
                let at = |x: f32| y0 + x * fall;
                // The list of files must stay readable.
                if room.top.is_some_and(|t| at(all.width() * 0.62) > t * 0.96) {
                    continue;
                }
                p.poly(
                    &[
                        (x, at(x)),
                        (x + len, at(x + len) - th),
                        (x + len, at(x + len) + th),
                    ],
                    if i % 3 == 0 { w } else { y },
                );
            }
        };
        if m.open {
            b.live(lines)
        } else {
            b.still(2, lines)
        }
        b.still(3, |p| {
            p.poly(&under, k);
            p.poly(&band, w);
            if room.top.is_none() {
                p.dots(all, 15.0, 38.0, y, |x, y| {
                    let low = mix(under[3].1, under[2].1, x / all.width());
                    if y < low + 20.0 {
                        0.0
                    } else {
                        (y / all.height() - 0.8) * 2.2 + (x / all.width() - 0.8) * 0.4
                    }
                });
            }
        });
    }
    b.pulled();
    let q = b.quad(-6.0, b.w + 4.0, (197.0 * t, 268.0 * t), (6.0 * t, 92.0 * t));
    title(
        b,
        10,
        &s.verb,
        q,
        1,
        0.1,
        &Print {
            lean: 11.0 * t,
            ..Print::flat(k)
        },
        Enter::Right,
        0.1,
        0.02,
    );
    let q = b.quad(
        -10.0,
        b.w - 2.0,
        (298.0 * t, 436.0 * t),
        (124.0 * t, 316.0 * t),
    );
    let (tl, tr) = b.slant(380.0 * t, 270.0 * t);
    let tone = Tone {
        ink: k,
        cell: 11.0,
        from: tl - 12.0 * t,
        to: tl + 150.0 * t,
        slope: (tr - tl) / b.w * 1.7,
        most: 0.55,
    };
    title(
        b,
        12,
        &s.title,
        q,
        2,
        0.4,
        &Print {
            lean: 19.0 * t,
            tone: Some(tone),
            ..Print::flat(y)
        },
        Enter::Right,
        0.16,
        0.022,
    );
}

fn tool(b: &mut Board, s: &Spec, m: &Moment, room: &Room) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let to = To::new(b);
    let all = b.all();
    let band = b.band((214.0 * to.y, 300.0 * to.y), (36.0 * to.y, 148.0 * to.y));
    let z = to.y.min(to.x * 1.1);
    let (big, small) = (
        (690.0 * to.x, 440.0 * to.y),
        (690.0 * to.x + 428.0 * z, 440.0 * to.y + 236.0 * z),
    );
    if b.pull(Pull::Right, 5) {
        b.still(1, |p| {
            p.rect(-20.0, -20.0, all.width() + 60.0, all.height() + 40.0, y);
            p.dots(all, 17.0, 24.0, w, |x, y| {
                1.05 - (y / to.y + x / to.x * 0.27) / 460.0
            });
        });
        let grow = b.land(0.08, 0.45, 1.3);
        if b.age > 0.08 {
            let turn = if m.open { m.tick * 0.5 } else { 0.0 } + (1.0 - grow) * 2.0;
            // Two wheels whose teeth meet: they turn against each other.
            let wheels = [
                (big, 330.0 * z, 16_usize, turn, k, y, w),
                (small, 164.0 * z, 8, -turn * 2.0 + 0.16, w, k, k),
            ];
            for (i, (c, r, n, turn, body, hub, rim)) in wheels.into_iter().enumerate() {
                let draw = |p: &mut Pen| {
                    let teeth: Vec<P> = (0..n * 4)
                        .map(|j| {
                            let step = TAU / count(n * 4);
                            let a = (count(j) + if j % 4 < 2 { 0.12 } else { -0.12 }) * step;
                            let q = if j % 4 == 1 || j % 4 == 2 {
                                r
                            } else {
                                r * 0.83
                            };
                            (c.0 + a.cos() * q, c.1 + a.sin() * q)
                        })
                        .collect();
                    p.poly(&teeth, body);
                    p.line(&teeth, true, 7.0, rim);
                    p.poly(&disc(c, r * 0.52, 26), hub);
                    for j in 0..5 {
                        let a = count(j) / 5.0 * TAU;
                        let (u, v) = ((a.cos(), a.sin()), (-a.sin(), a.cos()));
                        let q = |d: f32, e: f32| {
                            (c.0 + (u.0 * d + v.0 * e) * r, c.1 + (u.1 * d + v.1 * e) * r)
                        };
                        p.poly(
                            &[q(0.1, -0.055), q(0.6, -0.075), q(0.6, 0.075), q(0.1, 0.055)],
                            body,
                        );
                    }
                    p.poly(&disc(c, r * 0.2, 14), body);
                    p.poly(&disc(c, r * 0.09, 8), hub);
                };
                #[allow(clippy::cast_possible_truncation)]
                b.turned(2 + i as u32, turn, c, draw);
            }
        }
        b.still(5, |p| p.poly(&band, k));
    }
    b.pulled();
    let q = b.quad(
        14.0,
        b.w - 26.0,
        (224.0 * to.y, 288.0 * to.y),
        (58.0 * to.y, 142.0 * to.y),
    );
    title(
        b,
        10,
        &s.verb,
        q,
        1,
        0.1,
        &Print::flat(w),
        Enter::Left,
        0.16,
        0.02,
    );
    names(b, s.title.trim(), room, to, 0.24);
}

fn failed(b: &mut Board, s: &Spec, m: &Moment, room: &Room) {
    let (k, w) = (b.ink.k, b.ink.w);
    let all = b.all();
    let full = room.top.is_none();
    let t = if full {
        b.h / 900.0 * 1.35
    } else {
        tall(b, room)
    };
    let shift = if full { 60.0 * b.h / 900.0 } else { 0.0 };
    let (l, r) = b.slant(372.0 * t + shift, 196.0 * t + shift);
    let (from, to) = ((-24.0, l + 4.0), (b.w + 24.0, r - 4.0));
    let base = Spec {
        topic: s.base,
        base: s.base,
        more: String::new(),
        ..s.clone()
    };
    let still = Moment {
        open: false,
        progress: 1.0,
        joined: 99.0,
        won: 99.0,
        ..*m
    };
    // Under a ripped poster the helpers' corner matters no more than on a whole one.
    let halves = b.ripped(40, from, to, |other| poster(other, &base, &still, room));
    b.still(1, |p| {
        p.rect(-20.0, -20.0, all.width() + 60.0, all.height() + 40.0, w);
        p.dots(all, 15.0, 38.0, k, |x, y| {
            (y / all.height() - 0.62) * 1.6 + (x / all.width() - 0.74) * 0.77
        });
    });
    let q = b.quad(
        24.0,
        b.w - 12.0,
        (318.0 * t + shift, 448.0 * t + shift),
        (136.0 * t + shift, 272.0 * t + shift),
    );
    let open = if b.age < 0.12 {
        0.0
    } else {
        b.land(0.12, 0.42, 1.5)
    };
    let words = if s.more.is_empty() { "Failed" } else { &s.more };
    if open > 0.0 {
        title(
            b,
            10,
            words,
            q,
            1,
            0.1,
            &Print::flat(k),
            Enter::Air,
            0.2,
            0.03,
        );
    }
    let gap = (84.0 * t + if full { 16.0 } else { 6.0 }) * open;
    b.half(
        &halves[0],
        (-8.0 * open, -gap),
        -0.016 * open * b.tilt,
        (0.0, l),
    );
    b.half(
        &halves[1],
        (10.0 * open, gap),
        0.014 * open * b.tilt,
        (0.0, l),
    );
    if open == 0.0 {
        // The crack runs across first.
        let run = b.go(0.0, 0.3);
        let line = rag(from, to, 21.0, 12, 13.0);
        let shown: Vec<P> = line
            .into_iter()
            .filter(|q| q.0 <= mix(-20.0, b.w + 20.0, run))
            .collect();
        if shown.len() > 1 {
            b.live(|p| p.line(&shown, false, 9.0, w));
        }
    }
}

/// Rays from `c` over the whole poster.
pub fn rays(p: &mut Pen, c: P, n: usize, reach: f32, turn: f32, ink: Color32) {
    for i in 0..n {
        let a = count(i) / count(n) * TAU + turn;
        let e = a + PI / count(n);
        p.poly(
            &[
                c,
                (c.0 + a.cos() * reach, c.1 + a.sin() * reach),
                (c.0 + e.cos() * reach, c.1 + e.sin() * reach),
            ],
            ink,
        );
    }
}

fn done(b: &mut Board, m: &Moment, room: &Room) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let to = To::new(b);
    let all = b.all();
    let low = room.top.unwrap_or(596.0 * to.y);
    let c = (all.width() / 2.0, low * 0.587);
    if b.pull(Pull::Up, 7) {
        b.still(1, |p| {
            p.rect(-20.0, -20.0, all.width() + 60.0, all.height() + 40.0, y);
            rays(p, c, 18, all.width() + all.height(), 0.0, w);
            p.dots(all, 18.0, 30.0, k, |x, y| {
                (((x - c.0) / to.x * 0.8).hypot((y - c.1) / to.y) - 430.0) / 420.0
            });
        });
    }
    b.pulled();
    scraps(b, m.won, c, low, k, y);
    // The word gives a little when it lands.
    let hit = if m.won < 0.5 && b.age > 0.0 && b.slam == super::cut::Slam::Hard {
        (m.won * 34.0).sin() * (-m.won * 9.0).exp() * 0.03
    } else {
        0.0
    };
    let q = b.quad(
        24.0,
        b.w - 46.0,
        (232.0 / 596.0 * low, low),
        (70.0 / 596.0 * low, low),
    );
    let grown = |v: f32| c.1 + (v - c.1) * (1.0 - hit);
    let q = Quad::new((q.l.0, grown(q.l.1), q.l.2), (q.r.0, grown(q.r.1), q.r.2));
    let tone = Tone {
        ink: w,
        cell: 13.0,
        from: 450.0 / 596.0 * low,
        to: 90.0 / 596.0 * low,
        slope: -0.06,
        most: 0.85,
    };
    let print = Print {
        edge: Some((24.0, k)),
        deep: Some(((14.0, 18.0), k)),
        tone: Some(tone),
        loose: 0.05,
        ..Print::flat(y)
    };
    let text = if b.w / low > 2.6 {
        "ALL DONE!"
    } else {
        "DONE!"
    };
    b.word(10, text, &q, &print, Enter::Air, 0.16, 0.085);
}

/// Scraps of cut paper fly up, then lie where they land.
fn scraps(b: &mut Board, won: f32, c: P, low: f32, k: Color32, y: Color32) {
    if b.slam == super::cut::Slam::Off && won < 9.0 {
        return scraps(b, 99.0, c, low, k, y);
    }
    let all = b.all();
    let draw = |p: &mut Pen| {
        let mut r = Rng::new(77);
        for i in 0..90 {
            let a = -1.57 + r.off() * 2.6;
            let v = 700.0 + r.next() * 900.0;
            let d = r.next() * 0.12;
            let (fx, fy) = (r.next() * all.width(), 60.0 + r.next() * low);
            let z = 12.0 + r.next() * 22.0;
            let dur = 1.1 + r.next() * 0.9;
            let spin = r.off() * 26.0;
            let ph = r.next() * 6.0;
            let bright = i % 3 == 0;
            let q = ((won - d) / dur).clamp(0.0, 1.0);
            if q <= 0.0 {
                continue;
            }
            let e = ease::out(q);
            let x = mix(c.0 + a.cos() * v * q * 0.5, fx, e);
            let yy = mix(low * 0.94 + a.sin() * v * q * 0.9, fy, e * e);
            p.with(
                Affine::turn(ph + spin * (1.0 - e)).then(Affine::shift(vec2(x, yy))),
                |p| {
                    let s = [
                        (-z, -z * 0.4),
                        (z, -z * 0.5),
                        (z * 0.7, z * 0.5),
                        (-z * 0.8, z * 0.4),
                    ];
                    if bright {
                        p.line(&s, true, 7.0, k);
                    }
                    p.poly(&s, if bright { y } else { k });
                },
            );
        }
    };
    if won > 2.4 {
        b.still(5, draw)
    } else {
        b.live(draw)
    }
}

fn stopped(b: &mut Board, room: &Room) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let to = To::new(b);
    let all = b.all();
    let low = room.top.unwrap_or(596.0 * to.y);
    let t = low / 596.0;
    let band = b.band((236.0 * t, 556.0 * t), (84.0 * t, 500.0 * t));
    if b.pull(Pull::Down, 8) {
        b.still(1, |p| {
            p.rect(-20.0, -20.0, all.width() + 60.0, all.height() + 40.0, w);
            p.dots(all, 17.0, 24.0, k, |x, y| {
                0.9 - (y / t + x / to.x * 0.2) / 420.0
            });
            p.dots(all, 15.0, 38.0, k, |x, y| {
                (y / all.height() - 0.6) * 1.6 + (x / all.width() - 0.9) * 0.3
            });
            // A road block: bright and dark stripes along both edges of the band.
            for (at, side) in [
                ((band[0].1, band[1].1), -1.0),
                ((band[3].1, band[2].1), 1.0),
            ] {
                let h = 52.0 * t * side;
                p.poly(
                    &[
                        (-20.0, at.0 + h),
                        (all.width() + 30.0, at.1 + h),
                        (all.width() + 30.0, at.1),
                        (-20.0, at.0),
                    ],
                    y,
                );
                let mut x = -60.0;
                while x < all.width() + 60.0 {
                    let f = |x: f32| mix(at.0, at.1, x / all.width());
                    p.poly(
                        &[
                            (x, f(x)),
                            (x + 46.0, f(x + 46.0)),
                            (x + 46.0 + 40.0, f(x + 86.0) + h),
                            (x + 40.0, f(x + 40.0) + h),
                        ],
                        k,
                    );
                    x += 92.0;
                }
            }
            p.poly(&band, k);
        });
    }
    b.pulled();
    let q = b.quad(
        26.0,
        b.w - 40.0,
        (262.0 * t, 530.0 * t),
        (112.0 * t, 474.0 * t),
    );
    title(
        b,
        10,
        "Stopped",
        q,
        1,
        0.1,
        &Print {
            loose: 0.03,
            ..Print::flat(w)
        },
        Enter::Top,
        0.16,
        0.04,
    );
}

/// A chat where nothing was asked yet: a sun about to rise.
fn ready(b: &mut Board) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let to = To::new(b);
    let all = b.all();
    let c = (all.width() / 2.0, 600.0 * to.y);
    let r = 420.0 * to.y.min(to.x * 1.15);
    let band = b.band((640.0 * to.y, 1000.0 * to.y), (540.0 * to.y, 1000.0 * to.y));
    if b.pull(Pull::Up, 7) {
        b.still(1, |p| {
            p.rect(-20.0, -20.0, all.width() + 60.0, all.height() + 40.0, y);
            rays(p, c, 16, all.width() + all.height(), 0.1, w);
            p.poly(&disc(c, r * 1.05, 40), k);
            p.poly(&disc(c, r, 40), y);
            p.dots(
                Rect::from_center_size(pos2(c.0, c.1), vec2(r, r) * 2.0),
                14.0,
                30.0,
                w,
                |x, y| {
                    if (x - c.0).hypot(y - c.1) > r * 0.96 {
                        0.0
                    } else {
                        (c.1 - r * 0.25 - y) / r * 1.0
                    }
                },
            );
            p.poly(&band, k);
            p.dots(all, 15.0, 38.0, y, |x, y| {
                let edge = mix(band[0].1, band[1].1, x / all.width());
                if y < edge + 14.0 {
                    0.0
                } else {
                    (y / to.y - 640.0) / 420.0 + (x / to.x - 900.0) / 1100.0
                }
            });
        });
    }
    b.pulled();
    let q = b.quad(
        40.0,
        b.w - 60.0,
        (330.0 * to.y, 690.0 * to.y),
        (190.0 * to.y, 620.0 * to.y),
    );
    let print = Print {
        edge: Some((22.0, k)),
        deep: Some(((13.0, 16.0), k)),
        loose: 0.05,
        ..Print::flat(w)
    };
    title(b, 10, "Ready", q, 1, 0.1, &print, Enter::Air, 0.16, 0.07);
    let size = 54.0_f32.max(13.0 / b.k());
    let y0 = 742.0 * to.y;
    strip(
        b,
        20,
        "Ask for something in the chat",
        (40.0, y0),
        size,
        b.w - 80.0,
        -0.03,
        w,
        k,
        0.4,
    );
    strip(
        b,
        21,
        "and the first poster goes up",
        (150.0, y0 + size * 1.14),
        size,
        b.w - 200.0,
        -0.03,
        y,
        k,
        0.5,
    );
}

/// The one red thing: it takes the whole window (`b` covers all of it; the letters stay on the
/// first `pw` units). `t` stretches the words' part.
///
/// `row`: both words on one line, from here down.
pub fn needs(b: &mut Board, pw: f32, t: f32, row: Option<f32>, knock: f32) {
    let (k, w, r) = (b.ink.k, b.ink.w, b.ink.r);
    let all = b.all();
    if b.go(0.18, 0.26) < 1.0 {
        // Four slashes from both sides.
        for i in 0..4 {
            let p = b.go(count(i) * 0.06, 0.26);
            let step = all.height() / 3.5;
            let y0 = -0.13 * all.height() + count(i) * step;
            let dx = (1.0 - p) * all.width() * if i % 2 == 1 { 1.2 } else { -1.2 };
            if b.age > count(i) * 0.06 {
                b.live(|p| {
                    let e = all.width() + 40.0;
                    p.poly(
                        &[
                            (-40.0 + dx, y0 + step * 0.5),
                            (e + dx, y0 - step * 0.25),
                            (e + dx, y0 + step * 1.2),
                            (-40.0 + dx, y0 + step * 1.95),
                        ],
                        r,
                    );
                });
            }
        }
    } else {
        b.still(1, |p| {
            p.rect(-4.0, -4.0, all.width() + 8.0, all.height() + 8.0, r)
        });
    }
    let print = Print {
        edge: Some((16.0, w)),
        deep: Some(((11.0, 13.0), k)),
        ..Print::flat(k)
    };
    let slope = |l: f32, r: f32| b.slant(l * t, r * t);
    let quad = |l: (f32, f32), r: (f32, f32)| {
        let ((lt, rt), (lb, rb)) = (slope(l.0, r.0), slope(l.1, r.1));
        Quad::new((14.0, lt, lb), (pw - 26.0, rt, rb))
    };
    let (top, low) = (
        quad((156.0, 286.0), (24.0, 196.0)),
        quad((318.0, 450.0), (230.0, 444.0)),
    );
    let from = b.out.len();
    if let Some(y) = row {
        let (a, z) = (
            b.slant(y + 26.0 * t, y),
            b.slant(y + 150.0 * t, y + 146.0 * t),
        );
        let q = Quad::new((16.0, a.0, z.0), (pw - 30.0, a.1, z.1));
        b.word(10, "NEEDS YOU", &q, &print, Enter::Air, 0.24, 0.045);
    } else {
        b.word(10, "NEEDS", &top, &print, Enter::Air, 0.24, 0.045);
        b.word(20, "YOU", &low, &print, Enter::Air, 0.46, 0.08);
    }
    if knock != 0.0 {
        // Knock, knock.
        let c = b.point((pw / 2.0, 260.0 * t));
        let (s, turn) = (
            1.0 + knock * 0.022,
            egui::emath::Rot2::from_angle(knock * 0.006),
        );
        for m in &mut b.out[from..] {
            let mut moved = (**m).clone();
            for v in &mut moved.vertices {
                v.pos = c + turn * ((v.pos - c) * s);
            }
            *m = std::sync::Arc::new(moved);
        }
    }
}

/// The red sheet splits and is thrown off to both sides once the user has answered.
pub fn needs_off(b: &mut Board, age: f32) {
    let p = (age / 0.34).clamp(0.0, 1.0).powf(2.2);
    let all = b.all();
    let r = b.ink.r;
    let line = rag(
        (all.width() * 0.49, -20.0),
        (all.width() * 0.26, all.height() + 20.0),
        22.0,
        9,
        9.0,
    );
    b.live(|pen| {
        let mut l: Vec<P> = line
            .iter()
            .map(|q| (q.0 - p * all.width() * 0.7, q.1))
            .collect();
        l.extend([
            (-20.0 - p * all.width(), all.height() + 20.0),
            (-20.0 - p * all.width(), -20.0),
        ]);
        pen.poly(&l, r);
        let mut l: Vec<P> = line
            .iter()
            .map(|q| (q.0 + p * all.width() * 0.9, q.1))
            .collect();
        let e = all.width() + 20.0 + p * all.width();
        l.extend([(e, all.height() + 20.0), (e, -20.0)]);
        pen.poly(&l, r);
    });
}

/// The faces of helpers: five, cut from paper. Drawn about its middle, 100 units high.
#[allow(clippy::too_many_arguments)]
pub fn face(
    p: &mut Pen,
    which: usize,
    k: Color32,
    y: Color32,
    w: Color32,
    look: f32,
    happy: bool,
    rim: Option<Color32>,
) {
    let which = which % 5;
    let body: Vec<P> = match which {
        0 => star((0.0, 0.0), 56.0, 40.0, 11, 0.1, 8),
        1 => vec![
            (-42.0, -50.0),
            (20.0, -52.0),
            (44.0, -28.0),
            (42.0, 50.0),
            (-40.0, 52.0),
        ],
        2 => disc((0.0, 0.0), 50.0, 14),
        3 => vec![
            (-46.0, -30.0),
            (-12.0, -36.0),
            (-8.0, -54.0),
            (8.0, -54.0),
            (12.0, -36.0),
            (48.0, -28.0),
            (44.0, 48.0),
            (-44.0, 50.0),
        ],
        _ => vec![
            (-46.0, -52.0),
            (-14.0, -30.0),
            (16.0, -31.0),
            (46.0, -54.0),
            (50.0, 18.0),
            (22.0, 48.0),
            (-20.0, 50.0),
            (-49.0, 20.0),
        ],
    };
    let (skin, eye, pupil, mouth) = match which {
        0 | 3 => (k, w, k, y),
        1 => (w, k, y, k),
        2 => (y, k, w, k),
        _ => (w, y, k, k),
    };
    if let Some(c) = rim {
        p.line(&body, true, 11.0, c);
    }
    p.poly(&body, skin);
    match which {
        0 => {
            p.poly(
                &[(-28.0, -14.0), (-4.0, -6.0), (-6.0, 8.0), (-26.0, 6.0)],
                eye,
            );
            p.poly(&[(30.0, -14.0), (6.0, -6.0), (8.0, 8.0), (28.0, 6.0)], eye);
            for x in [-18.0, 12.0] {
                p.rect(x + look * 5.0, -5.0, 9.0, 11.0, pupil);
            }
        }
        2 => {
            for x in [-20.0, 20.0] {
                p.poly(&disc((x, -8.0), 13.0, 12), eye);
                p.poly(&disc((x + look * 5.0, -8.0), 5.0, 8), pupil);
            }
        }
        _ => {
            if which == 1 {
                p.poly(&[(20.0, -52.0), (44.0, -28.0), (18.0, -26.0)], k);
            }
            let top = if which == 4 { -14.0 } else { -18.0 };
            for x in [-27.0, 5.0] {
                p.rect(x, top, 23.0, 22.0, eye);
                p.rect(x + 7.0 + look * 5.0, top + 5.0, 9.0, 12.0, pupil);
            }
        }
    }
    let d = if which == 2 { 2.0 } else { 0.0 };
    if happy {
        p.poly(
            &[
                (-21.0, 15.0 + d),
                (0.0, 24.0 + d),
                (22.0, 15.0 + d),
                (19.0, 27.0 + d),
                (0.0, 36.0 + d),
                (-18.0, 27.0 + d),
            ],
            mouth,
        );
    } else if which == 0 {
        p.poly(
            &[(-17.0, 20.0), (17.0, 18.0), (15.0, 26.0), (-15.0, 27.0)],
            mouth,
        );
    } else {
        p.rect(-16.0, 20.0 + d, 32.0, 7.0, mouth);
    }
}

/// The app's name as its mark, and what the user asked for.
pub fn mark(p: &mut Pen, at: P, s: f32, k: Color32, w: Color32) {
    p.with(
        Affine::scale(s, s).then(Affine::shift(vec2(at.0, at.1))),
        |p| {
            let paper = [(0.0, 3.0), (144.0, 0.0), (141.0, 44.0), (3.0, 45.0)];
            p.line(&paper, true, 8.0, k);
            p.poly(&paper, w);
            p.word(
                "GLASSBOX",
                Hand::Cut,
                &Quad::new((12.0, 10.5, 34.5), (131.0, 10.5, 34.5)),
                k,
            );
        },
    );
}
