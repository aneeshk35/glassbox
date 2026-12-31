//! The parts that move or change: keys, counter, knob, tape, paper, meters, cassette, helpers.

use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use egui::{Align2, Color32, Mesh, Painter, Pos2, Rect, Ui, Vec2, pos2, vec2};

use super::art::{self, ModParts, REEL_Y, REELS, Shell};
use super::lay::{Dock, Lay, at};
use super::screen::{
    FAIL, FAIL_MARK, INK, Mini, NEEDS, facts, icon, keep, kind_colour, pal, short,
};
use super::words::{BOLD, BRAND, HAND, HEAD, ROW, ROW_BOLD, TEXT, Words, fit_lines, small, style};
use super::worker::Act;
use crate::host::{Cx, LookAction, Pace};
use crate::kit::{
    self, Affine, Art, Baked, Glide, Ink, Paint, Path, blend, ease, fade, mix, rgb, rgba,
};
use crate::story::{Kind, Mood, SETTLED, Step, clock};

/// The kinds that have a key, and its word.
pub const KEYS: [(Kind, &str); 6] = [
    (Kind::Read, "Read"),
    (Kind::Search, "Search"),
    (Kind::Web, "Web"),
    (Kind::Edit, "Edit"),
    (Kind::Run, "Run"),
    (Kind::Tool, "Tool"),
];

/// Text on the dark block, bright and quiet.
const PRINT: Color32 = rgb(0xDF_E6_EE);

/// Dies out while it swings `f` times a second.
fn ring(age: f32, f: f32, d: f32) -> f32 {
    if !(0.0..=1.6).contains(&age) {
        0.0
    } else {
        (-age * d).exp() * (age * f * TAU).sin()
    }
}

/// The moments (ms) marked on the scale below the tape, for a session `total` long.
pub fn time_marks(total: u64) -> impl Iterator<Item = u64> {
    let step = [
        5, 10, 20, 30, 60, 120, 300, 600, 1800, 3600, 7200, 21600, 86400,
    ]
    .into_iter()
    .map(|s| s * 1000)
    .find(|s| total / s <= 24)
    .unwrap_or(604_800_000)
    .max(total / 60);
    std::iter::successors(Some(0_u64), move |t| t.checked_add(step))
        .take_while(move |t| *t <= total)
}

/// Everything the parts remember between frames.
#[derive(Default)]
pub struct Parts {
    keys: [Glide; 6],
    needles: [Glide; 6],
    rows: Glide,
    /// How many steps up from the newest the paper is wound back.
    scroll: f32,
    steps: usize,
    reach: Glide,
    /// The tape is still being drawn under the head: marks lie this much too far right.
    stretch: Glide,
    /// The task, the end of its tape and how many steps were on it.
    span: Option<(u64, u64, usize)>,
    marks: Option<(MarkKey, Arc<Mesh>)>,
    /// Each drum: the digit on it, the one before, and when it turned.
    drums: Vec<(u8, u8, f64)>,
    knob: Option<(f32, f32)>,
    slots: Vec<String>,
    placed: HashMap<String, f64>,
    bays: Vec<Glide>,
    /// Where the modules are, and those that slide out as a new task has no helpers yet.
    seats: Vec<Rect>,
    gone: Option<(Vec<Rect>, f64)>,
    pub shift: Shift,
}

/// How long the needles of the dials are.
pub const NEEDLE: f32 = 80.0;

/// The machine lies in the middle of the desk; it moves over when a helper needs the room.
#[derive(Default)]
pub struct Shift {
    /// Columns of modules in use.
    used: Option<usize>,
    from: (Vec2, f32),
    at: (Vec2, f32),
    since: f64,
}

impl Shift {
    /// How far everything is moved now, and how far the machine has made room (0..=1).
    pub fn to(&mut self, cx: &mut Cx, used: usize, target: Vec2) -> (Vec2, f32) {
        if self.used != Some(used) {
            self.from = self.at;
            self.since = if self.used.is_none() {
                f64::MIN
            } else {
                cx.time
            };
            self.used = Some(used);
        }
        if cx.jump {
            self.since = f64::MIN;
        }
        #[allow(clippy::cast_possible_truncation)]
        let age = (cx.time - self.since).min(1.0e3) as f32;
        let t = ease::both(cx.t01(age, 0.0, 0.5));
        let room = if used > 0 { 1.0 } else { 0.0 };
        self.at = (
            self.from.0 + (target - self.from.0) * t,
            mix(self.from.1, room, t),
        );
        self.at
    }
}

type MarkKey = (u64, u32, u32, [u32; 4]);

/// What every part draws with.
pub struct Kit<'a, 'b> {
    pub ui: &'a mut Ui,
    pub p: &'a Painter,
    pub l: &'a Lay,
    pub art: &'a mut Art,
    pub words: &'a mut Words,
    pub cx: &'a mut Cx<'b>,
    pub sh: &'a Shell,
    /// Names the body's colours.
    pub tag: u64,
    pub mono: &'static str,
    pub worker: bool,
}

/// Paints a picture on the box `r` moved by `m` (all in points).
fn place(p: &Painter, b: &Baked, r: Rect, m: &Affine, tint: Color32) {
    let mut q = Mesh::with_texture(b.id);
    for (c, uv) in [
        (r.left_top(), pos2(0.0, 0.0)),
        (r.right_top(), pos2(1.0, 0.0)),
        (r.right_bottom(), pos2(1.0, 1.0)),
        (r.left_bottom(), pos2(0.0, 1.0)),
    ] {
        q.vertices.push(egui::epaint::Vertex {
            pos: m.apply(c),
            uv,
            color: tint,
        });
    }
    q.indices.extend([0, 1, 2, 0, 2, 3]);
    p.add(egui::Shape::mesh(q));
}

const WHITE: Color32 = Color32::WHITE;

/// The words on a key of `size` points, on one line or two.
pub fn keys_words(
    p: &Painter,
    words: &mut Words,
    at: Pos2,
    text: &str,
    size: Vec2,
    color: Color32,
) {
    let wide = |t: &str| words_width(p, words, t);
    let one = wide(text);
    let fits = (size.x * 0.87 / one).min(size.y * 0.44);
    let Some((a, b)) = text.split_once(' ') else {
        return;
    };
    let long = wide(if a.len() > b.len() { a } else { b });
    let two = (size.x * 0.84 / long).min(size.y * 0.33);
    // Two lines only when they come out clearly larger.
    if (fits >= 11.5 && fits * 1.25 > two) || fits >= 22.0 {
        words.put(
            p,
            at,
            Align2::CENTER_CENTER,
            text,
            style(HEAD, fits.clamp(11.0, (size.y * 0.3).max(40.0)), color).gap(-0.015),
        );
        return;
    }
    let s = two.clamp(11.0, 34.0);
    for (t, o) in [(a, -0.54), (b, 0.54)] {
        words.put(
            p,
            at + vec2(0.0, s * o),
            Align2::CENTER_CENTER,
            t,
            style(HEAD, s, color).gap(-0.015),
        );
    }
}

fn words_width(p: &Painter, words: &Words, t: &str) -> f32 {
    words.size(p, t, style(HEAD, 20.0, Color32::WHITE)).x / 20.0
}

impl Kit<'_, '_> {
    fn s(&self, v: f32) -> f32 {
        self.l.st.s(v)
    }
    fn font(&self, v: f32) -> f32 {
        self.l
            .st
            .font(v * self.cx.small, 11.0 * self.cx.small.max(1.0))
    }

    /// The five or six job keys; the one in use is down and lit.
    pub fn keys(&mut self, m: &mut Parts, down: Option<Kind>, failed: bool) {
        let Some(first) = self.l.keys.first().copied() else {
            return;
        };
        let (w, h) = (first.width(), first.height());
        let room = 22.0;
        let size = self.l.st.v(w + room * 2.0, h + room * 2.0);
        let cap = self.art.get(self.ui, "cap", size, 0, || art::cap(w, h));
        let lit = self
            .art
            .get(self.ui, "lit", self.l.st.v(w - 8.0, h - 8.0), 0, || {
                art::lit(w - 8.0, h - 8.0)
            });
        let px = self.p.pixels_per_point();
        // The word next to its sign, or below it on a narrow key.
        let font = self.l.st.font(
            if w > 118.0 {
                20.5
            } else if h < 78.0 {
                15.0
            } else {
                17.5
            },
            11.0,
        );
        let word = self.words.size(self.p, "Search", style(BOLD, font, INK)).x / self.l.st.k;
        let low = h < 78.0;
        let mark = if low {
            19.0
        } else if w > 112.0 {
            28.0
        } else {
            26.0
        };
        let gap = 8.0;
        let line = mark + gap + word;
        let stacked = line + 22.0 > w - 8.0 && word < w - 12.0;
        let bare = !stacked && line + 16.0 > w - 8.0;
        for (i, (k, name)) in KEYS.into_iter().enumerate() {
            let Some(r) = self.l.keys.get(i).copied() else {
                break;
            };
            let on = down == Some(k);
            let d = m.keys[i].to(self.cx, f32::from(u8::from(on)), 0.035, 0.01);
            let c = self.l.r(r);
            let size = 1.0 - 0.035 * d;
            let shift = self.l.st.v(1.0, 2.0) * d;
            let face = Rect::from_center_size(c.center() + shift, c.size() * size);
            match &cap {
                Some(b) => b.paint(
                    self.p,
                    Rect::from_center_size(
                        c.center() + shift,
                        (c.size() + Vec2::splat(self.s(room * 2.0))) * size,
                    ),
                    WHITE,
                ),
                None => {
                    self.p
                        .rect_filled(face.shrink(self.s(4.0)), self.s(11.0), rgb(0xE6_E7_E3));
                }
            }
            if d > 0.01 {
                let f = face.shrink(self.s(4.0) * size);
                let col = if failed && k == Kind::Run {
                    rgb(0xE2_56_6C)
                } else {
                    kind_colour(k)
                };
                let mut ink = Ink::new(px);
                ink.fill(&Path::rounded(f, self.s(11.0)), fade(col, d));
                ink.paint(self.p);
                if let Some(b) = &lit {
                    b.paint(self.p, f, fade(WHITE, d));
                }
            }
            let ms = self.s(mark) / 24.0;
            let (at_icon, at_word, anchor) = if stacked {
                (
                    face.center()
                        + self
                            .l
                            .st
                            .v(-mark / 2.0, -mark - if low { 3.0 } else { 5.0 }),
                    face.center() + self.l.st.v(0.0, if low { 6.5 } else { 9.0 }),
                    Align2::CENTER_CENTER,
                )
            } else if bare {
                (
                    face.center() - Vec2::splat(self.s(mark / 2.0)),
                    face.center(),
                    Align2::CENTER_CENTER,
                )
            } else {
                let x = -(line / 2.0).min(w / 2.0 - 15.0) - 1.0;
                (
                    face.center() + self.l.st.v(x, -mark / 2.0),
                    face.center() + self.l.st.v(x + mark + gap, 0.0),
                    Align2::LEFT_CENTER,
                )
            };
            let mut ink = Ink::new(px);
            let m = Affine::scale(ms, ms).then(Affine::shift(at_icon.to_vec2()));
            ink.stroke(&icon(k).transform(&m), 2.2 * ms, INK);
            // The key's own colour, also when it is not lit.
            if self.cx.legend && d < 0.99 {
                let y = face.bottom() - self.s(if low { 9.5 } else { 14.5 });
                let half = self.s(if low { 11.0 } else { 14.0 });
                let b = Rect::from_center_size(
                    pos2(face.center().x, y),
                    vec2(half * 2.0, self.s(4.0).max(2.0)),
                );
                ink.fill(
                    &Path::rounded(b, b.height() / 2.0),
                    fade(blend(kind_colour(k), INK, 0.12), 1.0 - d),
                );
            }
            ink.paint(self.p);
            if !bare {
                self.words.put(
                    self.p,
                    at_word,
                    anchor,
                    name,
                    style(BOLD, font, INK).gap(-0.01),
                );
            }
        }
    }

    /// Whether what only shows that time goes by may move smoothly. It would ask for frames as
    /// long as a command runs, so it does only while the picture is alive anyway.
    fn alive(&self) -> bool {
        let story = self.cx.story;
        story.mood == Mood::Working && !story.quiet && self.cx.choice("motion") == "full"
    }

    /// The time, on number drums.
    pub fn counter(&mut self, m: &mut Parts) {
        let Some(r) = self.l.counter else { return };
        let story = self.cx.story;
        let text = clock(if story.mood == Mood::Empty {
            0
        } else {
            story.elapsed_ms()
        });
        let c = self.l.r(r.shrink(5.0));
        let digits = text.chars().filter(char::is_ascii_digit).count();
        #[allow(clippy::cast_precision_loss)]
        let need = digits as f32 * 34.0 + (text.chars().count() - digits) as f32 * 14.0;
        let k = (r.shrink(5.0).width() / need).min(1.12);
        let (w, colon) = (self.s(34.0 * k), self.s(14.0 * k));
        let mut x = c.center().x - self.s(need * k) / 2.0;
        if m.drums.len() != digits {
            m.drums = vec![(255, 255, 0.0); digits];
        }
        let size = self.s(35.0 * k);
        let rolls = self.alive() && !self.cx.jump;
        let mut i = 0;
        for ch in text.chars() {
            let Some(d) = ch.to_digit(10) else {
                let mut ink = Ink::new(self.p.pixels_per_point());
                for o in [-7.0, 7.0] {
                    ink.fill(
                        &Path::circle(
                            pos2(x + colon / 2.0, c.center().y + self.s(o * k)),
                            self.s(2.8 * k),
                        ),
                        rgb(0xF6_F6_F0),
                    );
                }
                ink.paint(self.p);
                x += colon;
                continue;
            };
            #[allow(clippy::cast_possible_truncation)]
            let d = d as u8;
            let drum = Rect::from_min_size(
                pos2(x + self.s(1.2), c.top()),
                vec2(w - self.s(2.4), c.height()),
            );
            let p = self.p.with_clip_rect(drum.intersect(self.p.clip_rect()));
            p.rect_filled(drum, self.s(3.0), rgb(0x1A_1C_1F));
            let was = m.drums.get(i).copied().unwrap_or((255, 255, 0.0));
            if was.0 != d {
                let roll = rolls && was.0 != 255;
                m.drums[i] = (d, was.0, if roll { self.cx.time } else { -1.0e6 });
            }
            #[allow(clippy::cast_possible_truncation)]
            let t = ease::both(self.cx.t01((self.cx.time - m.drums[i].2) as f32, 0.0, 0.1));
            let st = style(BOLD, size, rgb(0xF6_F6_F0)).gap(0.0);
            let mid = drum.center();
            self.words.put(
                &p,
                mid + vec2(0.0, drum.height() * (1.0 - t)),
                Align2::CENTER_CENTER,
                &d.to_string(),
                st,
            );
            if t < 1.0 {
                let before = m.drums[i].1.min(9);
                self.words.put(
                    &p,
                    mid - vec2(0.0, drum.height() * t),
                    Align2::CENTER_CENTER,
                    &before.to_string(),
                    st,
                );
            }
            // Round: dark above and below.
            let mut ink = Ink::new(p.pixels_per_point());
            let (a, b) = drum.split_top_bottom_at_fraction(0.42);
            ink.fill(
                &Path::rect(a),
                Paint::down(a, rgba(0, 0.72), rgba(0xFF_FF_FF, 0.05)),
            );
            ink.fill(&Path::rect(b), Paint::down(b, rgba(0, 0.0), rgba(0, 0.72)));
            ink.paint(&p);
            x += w;
            i += 1;
        }
    }

    /// The knob: it turns with the time and winds the tape when it is turned.
    pub fn knob(&mut self, m: &mut Parts) {
        let Some(k) = self.l.knob else { return };
        let c = self.l.st.p(k.x, k.y);
        let size = self.l.st.v(82.0, 82.0);
        #[allow(clippy::cast_precision_loss)]
        let angle = self.cx.story.elapsed_ms() as f32 / 1000.0 * 14.0_f32.to_radians();
        if let Some(b) = self.art.get(self.ui, "ring", size, 0, art::ring) {
            b.paint_turned(self.p, c, size, angle % TAU, WHITE);
        } else {
            self.p.circle_filled(c, self.s(40.0), rgb(0xA9_AFB1));
        }
        if let Some(b) = self.art.get(self.ui, "face", size, 0, art::face) {
            b.paint(self.p, Rect::from_center_size(c, size), WHITE);
        } else {
            self.p.circle_filled(c, self.s(33.0), rgb(0xE4_E7E8));
        }
        let d = vec2((angle - PI / 2.0).cos(), (angle - PI / 2.0).sin());
        let mut ink = Ink::new(self.p.pixels_per_point());
        ink.stroke(
            &Path::poly(&[c + d * self.s(12.0), c + d * self.s(27.0)], false),
            self.s(6.0),
            rgb(0x1D_35_57),
        );
        ink.paint(self.p);

        let r = kit::drag(
            self.ui,
            Rect::from_center_size(c, size),
            "knob",
            "Wind the tape",
        );
        if let Some(at) = r.interact_pointer_pos().filter(|_| r.dragged()) {
            let a = (at - c).angle();
            let (pos, last) = m.knob.unwrap_or((self.cx.story.cursor(), a));
            let mut turn = a - last;
            if turn > PI {
                turn -= TAU;
            } else if turn < -PI {
                turn += TAU;
            }
            let pos = (pos + turn / TAU * 0.3).clamp(0.0, 1.0);
            m.knob = Some((pos, a));
            if turn != 0.0 {
                self.cx.scrub(pos);
            }
        } else {
            m.knob = None;
        }
    }

    /// The tape: every step is a mark on it, the head stands at the moment on show.
    pub fn tape(&mut self, m: &mut Parts) {
        let story = self.cx.story;
        let r = self.l.r(self.l.tape);
        let band = Rect::from_min_max(
            pos2(r.left() + self.s(2.0), r.top() + self.s(5.0)),
            pos2(r.right() - self.s(2.0), r.bottom() - self.s(5.0)),
        );
        let px = self.p.pixels_per_point();
        let mut ink = Ink::new(px);
        let (a, b) = band.split_top_bottom_at_fraction(0.3);
        ink.fill(
            &Path::rect(b.expand2(vec2(0.0, 0.5))),
            Paint::down(b, rgb(0x6D_4F_3E), rgb(0x3C_2A_20)),
        );
        ink.fill(
            &Path::rect(a),
            Paint::down(a, rgb(0x5A_4032), rgb(0x6D_4F_3E)),
        );
        ink.fill(
            &Path::rect(Rect::from_min_size(
                band.min + vec2(0.0, self.s(2.0)),
                vec2(band.width(), self.s(1.4)),
            )),
            rgba(0xFF_FF_FF, 0.14),
        );
        ink.paint(self.p);

        // Fresh tape is left to the right of the head while there is more to come.
        let more = story.busy() && !story.replay;
        let reach = m
            .reach
            .to(self.cx, if more { 0.9 } else { 1.0 }, 0.12, 0.0005);
        let (_, last) = story.axis.span();
        let id = story.task_id;
        let steps = story.steps.len();
        match m.span {
            Some((task, was, had)) if task == id && !self.cx.jump => {
                let r = story.axis.pos(was).max(0.05);
                // A little more of the same step is no news, but no large jump either.
                if !story.replay && was != last && (self.alive() || steps != had || r < 0.85) {
                    m.stretch.put((m.stretch.get().max(1.0) / r).min(20.0));
                }
            }
            _ => m.stretch.put(1.0),
        }
        m.span = Some((id, last, steps));
        let stretch = m.stretch.to(self.cx, 1.0, 0.09, 0.0006);
        let x0 = band.left() + self.s(16.0);
        let full = band.width() - self.s(34.0);
        let len = full * reach;
        let x = |pos: f32| x0 + (pos * stretch).min(1.0) * len;

        let key: MarkKey = (
            story.rev,
            stretch.to_bits(),
            len.to_bits(),
            [x0, band.top(), self.l.st.k, px].map(f32::to_bits),
        );
        if m.marks.as_ref().is_none_or(|(k, _)| *k != key) {
            let mut ink = Ink::new(px);
            let mut mark = |s: &Step, next: Option<u64>, faint: bool| {
                let from = story.axis.pos(s.start_ms);
                let end = s.end_ms.unwrap_or(if story.replay {
                    story.now_ms.max(s.start_ms)
                } else {
                    story.now_ms.max(last)
                });
                let mut to = story.axis.pos(end);
                if end <= s.start_ms {
                    // Words take no time: they last until the next step.
                    to = next.map_or(to, |n| story.axis.pos(n));
                }
                let (a, mut b) = (x(from), x(to));
                if end <= s.start_ms {
                    b = b.min(a + self.l.st.s(26.0));
                }
                let (top, h) = if s.agent == 0 {
                    (4.0, 12.0)
                } else {
                    #[allow(clippy::cast_precision_loss)]
                    let lane = ((s.agent - 1) % 3) as f32;
                    (18.0 + lane * 3.7, 2.7)
                };
                let waits = story.needs.as_ref().is_some_and(|n| {
                    n.step
                        .and_then(|i| story.steps.get(i))
                        .is_some_and(|q| q.seq == s.seq)
                });
                let col = if waits {
                    NEEDS
                } else if s.failed() {
                    FAIL_MARK
                } else {
                    kind_colour(s.kind)
                };
                let k = self.l.st.k;
                let q = Rect::from_min_max(
                    pos2(a + 0.7, band.top() + top * k),
                    pos2(b.max(a + 2.6 * k) - 0.7, band.top() + (top + h) * k),
                );
                ink.fill(
                    &Path::rounded(q, (1.6 * k).min(q.width() / 2.0)),
                    if faint { fade(col, 0.32) } else { col },
                );
            };
            // When the same agent began its next step.
            let mut later: HashMap<usize, u64> = HashMap::new();
            let mut next: Vec<Option<u64>> = story
                .steps
                .iter()
                .rev()
                .map(|s| later.insert(s.agent, s.start_ms))
                .collect();
            next.reverse();
            for (s, next) in story.steps.iter().zip(next) {
                mark(s, next, false);
            }
            for (i, s) in story.ahead.iter().enumerate() {
                mark(s, story.ahead.get(i + 1).map(|n| n.start_ms), true);
            }
            m.marks = Some((key, ink.into_mesh()));
        }
        if let Some((_, mesh)) = &m.marks {
            keep(self.p, mesh);
        }

        // The scale below.
        let y = r.bottom() + self.s(4.0);
        let total = story.elapsed_ms().max(last.saturating_sub(story.start_ms));
        let font = self.font(14.0);
        let mut free = f32::MIN;
        let mut ink = Ink::new(px);
        let head = pos2(x0 + story.cursor() * len, band.center().y);
        for t in time_marks(total) {
            let at_x = x(story.axis.pos(story.start_ms.saturating_add(t)));
            if at_x >= free && at_x < band.right() - self.s(54.0) {
                ink.stroke_flat(
                    &Path::poly(&[pos2(at_x, y), pos2(at_x, y + self.s(8.0))], false),
                    self.s(1.8).max(1.0),
                    PRINT,
                );
                let (text, look) = (clock(t), style(TEXT, font, PRINT));
                let from = at_x + self.s(6.0);
                let wide = self.words.size(self.p, &text, look).x;
                // The head stands over the scale: no words under it.
                if from + wide < head.x - self.s(23.0) || from > head.x + self.s(27.0) {
                    self.words.put(
                        self.p,
                        pos2(from, y + self.s(9.0)),
                        Align2::LEFT_CENTER,
                        &text,
                        look,
                    );
                }
                free = at_x + wide + self.s(26.0);
            }
        }
        for i in 0..=100_u8 {
            let at_x = x0 + full * f32::from(i) / 100.0;
            ink.stroke_flat(
                &Path::poly(&[pos2(at_x, y), pos2(at_x, y + self.s(3.0))], false),
                self.s(1.0),
                fade(PRINT, 0.55),
            );
        }
        ink.paint(self.p);

        // The head.
        let size = self.l.st.v(72.0, 80.0);
        if let Some(b) = self.art.get(self.ui, "head", size, 0, art::head) {
            b.paint(
                self.p,
                Rect::from_center_size(head + self.l.st.v(0.0, 7.0), size),
                WHITE,
            );
        } else {
            let b = Rect::from_center_size(head, self.l.st.v(44.0, 50.0));
            self.p.rect_filled(b, self.s(7.0), rgb(0xE6_E8E8));
            self.p.rect_filled(
                Rect::from_center_size(head + self.l.st.v(0.0, 3.0), self.l.st.v(16.0, 24.0)),
                self.s(3.0),
                rgb(0x15_18_1C),
            );
        }
        let hit = Rect::from_min_max(
            pos2(r.left(), r.top() - self.s(8.0)),
            pos2(r.right(), r.bottom() + self.s(16.0)),
        );
        let drag = kit::drag(self.ui, hit, "tape", "Timeline");
        if let Some(at) = drag
            .interact_pointer_pos()
            .filter(|_| drag.dragged() || drag.clicked())
        {
            self.cx.scrub(((at.x - x0) / len.max(1.0)).clamp(0.0, 1.0));
        }
    }

    /// The paper strip: every step and how it went. It follows the newest and winds back with the
    /// wheel.
    pub fn paper(&mut self, m: &mut Parts) {
        let (Some(bar), Some(_)) = (self.l.bar, self.l.holes) else {
            return;
        };
        let story = self.cx.story;
        let st = self.l.st;
        let font = self.font(14.5);
        let rh = (font * 1.4 / st.k).max(21.5);
        let slot = bar.top() + 4.0;
        let n = story.steps.len();
        #[allow(clippy::cast_precision_loss)]
        let nf = n as f32;
        let x = bar.left() + 10.0;
        let sheet = self.l.r(at(x, 0.0, 278.0, slot));
        // Wound back, it stays where it is while new steps come.
        if m.scroll > 0.0 && n > m.steps {
            #[allow(clippy::cast_precision_loss)]
            let more = (n - m.steps) as f32;
            m.scroll += more;
        }
        m.steps = n;
        let seen = (slot / rh - 2.0).max(1.0);
        if self.ui.rect_contains_pointer(sheet) {
            let d = self.ui.input(|i| i.smooth_scroll_delta().y);
            if d != 0.0 {
                m.scroll += d / (rh * st.k);
            }
        }
        m.scroll = m.scroll.clamp(0.0, (nf - seen).max(0.0));
        let rows = m.rows.to(self.cx, nf, 0.06, 0.004) - m.scroll;

        let top = (slot - 20.0 - rows * rh).max(-34.0);
        let size = st.v(338.0, slot + 60.0);
        let p = self.p.with_clip_rect(
            Rect::from_min_max(
                pos2(self.p.clip_rect().left(), self.p.clip_rect().top()),
                pos2(self.p.clip_rect().right(), st.p(0.0, slot).y),
            )
            .intersect(self.p.clip_rect()),
        );
        match self.art.get(
            self.ui,
            "paper",
            super::limit(self.ui, size, 1000.0),
            0,
            || art::paper(slot + 60.0),
        ) {
            Some(b) => b.paint(
                &p,
                Rect::from_min_size(st.p(x - 30.0, top - 20.0), size),
                WHITE,
            ),
            None => {
                p.rect_filled(
                    self.l
                        .r(Rect::from_min_max(pos2(x, top), pos2(x + 278.0, slot))),
                    0.0,
                    rgb(0xFC_FC_F8),
                );
            }
        }

        let ink = rgb(0x1A_23_30);
        let mut art = Ink::new(p.pixels_per_point());
        #[allow(clippy::cast_precision_loss)]
        let row_y = |i: usize| slot - (rows - i as f32 - 0.5) * rh - 5.0;
        let waits = story.needs.as_ref().and_then(|n| n.step);
        let mut pick = None;
        for (i, s) in story.steps.iter().enumerate().rev() {
            let y = row_y(i);
            if y > slot + rh {
                continue;
            }
            if y < -rh || y < top {
                break;
            }
            let bad = s.failed();
            let col = if bad { FAIL } else { ink };
            let line = self.l.r(at(x + 4.0, y - rh / 2.0, 270.0, rh));
            let seen = line.intersect(sheet);
            if !seen.is_positive() {
                continue;
            }
            let r = kit::hit(
                self.ui,
                seen,
                ("step", s.seq),
                &format!("{} {}", s.verb, s.full),
            );
            if r.hovered() {
                p.rect_filled(line, self.s(3.0), rgba(0x1D_35_57, 0.09));
            }
            if r.clicked() {
                pick = Some(i);
            }
            let k = font * 1.02 / 24.0;
            let at_icon = st.p(x + 12.0, y) - vec2(0.0, 12.0 * k);
            art.stroke(
                &icon(s.kind)
                    .transform(&Affine::scale(k, k).then(Affine::shift(at_icon.to_vec2()))),
                2.2 * k,
                col,
            );
            let said = row_result(s, waits == Some(i), &clock(story.elapsed_ms()));
            let right = st.p(x + 267.0, y);
            let mut end = right.x;
            if !said.is_empty() {
                end = small(
                    &p,
                    right,
                    Align2::RIGHT_CENTER,
                    &said,
                    style(ROW_BOLD, font, col),
                    self.s(120.0),
                )
                .left()
                    - self.s(8.0);
            }
            let mut from = st.p(x + 12.0, y).x + 24.0 * k + self.s(8.0);
            if s.agent != 0
                && let Some(a) = story.agents.get(s.agent)
            {
                from = small(
                    &p,
                    pos2(from, right.y),
                    Align2::LEFT_CENTER,
                    &a.name,
                    style(ROW_BOLD, font, ink),
                    (end - from) * 0.5,
                )
                .right()
                    + self.s(5.0);
            }
            let what = match (s.kind, s.spawned.and_then(|a| story.agents.get(a))) {
                (Kind::Spawn, Some(a)) => helper_name(&a.name),
                (Kind::Reply, _) => if story.mood == Mood::Stopped {
                    "Stopped"
                } else {
                    "Finished"
                }
                .to_owned(),
                _ => s.target.clone(),
            };
            small(
                &p,
                pos2(from, right.y),
                Align2::LEFT_CENTER,
                &what,
                style(ROW, font, ink),
                end - from,
            );
        }
        art.paint(&p);
        if let Some(i) = pick {
            self.cx.seek_step(i);
        }

        // The slot it comes out of.
        let b = self.l.r(bar);
        let mut ink = Ink::new(self.p.pixels_per_point());
        let round = Path::rounded(b, self.s(4.0));
        ink.fill(&round, Paint::down(b, rgb(0xF4_F5_F3), rgb(0x8F_95_98)));
        ink.stroke(
            &Path::poly(
                &[
                    b.left_top() + self.l.st.v(4.0, 1.0),
                    b.right_top() + self.l.st.v(-4.0, 1.0),
                ],
                false,
            ),
            self.s(1.4),
            rgba(0xFF_FF_FF, 0.9),
        );
        ink.paint(self.p);
        if m.scroll >= 0.5 {
            let w = self.s(132.0);
            let tab = Rect::from_center_size(
                b.center_top() - vec2(0.0, self.s(16.0)),
                vec2(w, (font * 1.6).max(self.s(24.0))),
            );
            self.p.rect_filled(tab, tab.height() / 2.0, rgb(0x1D_35_57));
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let more = m.scroll.round() as u32;
            self.words.put_in(
                self.p,
                tab.center(),
                Align2::CENTER_CENTER,
                &format!("{more} newer below"),
                style(ROW_BOLD, font, WHITE),
                10.0,
                w - 10.0,
            );
            if kit::hit(self.ui, tab, "newest", "Show the newest steps").clicked() {
                m.scroll = 0.0;
                self.cx.frame(Pace::Full);
            }
        }
    }

    /// Needles for the numbers.
    pub fn meters(&mut self, m: &mut Parts) {
        if self.l.meters.is_empty() {
            return;
        }
        let story = self.cx.story;
        let t = &story.totals;
        #[allow(clippy::cast_possible_truncation)]
        let n32 = |v: usize| v.min(u32::MAX as usize) as u32;
        let added = ("Added", "lines", t.add, scale(t.add, 50), "+");
        let removed = ("Removed", "lines", t.del, scale(t.del, 20), "\u{2212}");
        let files = (
            "Changed",
            "files",
            n32(t.files),
            scale(n32(t.files), 10),
            "",
        );
        let steps = ("Steps", "so far", n32(t.steps), scale(n32(t.steps), 50), "");
        let tests = t.tests.map(|s| {
            (
                "Passed",
                "tests",
                s.passed,
                (s.passed + s.failed).max(1),
                "",
            )
        });
        let mut all = vec![added];
        match (self.l.meters.len(), tests) {
            (1 | 2, t) => all.push(t.unwrap_or(files)),
            (_, Some(t)) => all.extend([removed, t, files, steps]),
            (_, None) => all.extend([removed, files, steps]),
        }
        let size = self.l.st.v(138.0, 158.0);
        let dial = self.art.get(self.ui, "dial", size, 0, art::dial);
        let sh = self.sh;
        let over = self
            .art
            .get(self.ui, "dial-top", size, self.tag, || art::dial_top(sh));
        #[allow(clippy::cast_possible_truncation)]
        let flow = self.cx.flow as f32;
        let sway = (flow * 2.1).sin() * 0.35 + (flow * 5.3).sin() * 0.18;
        for (i, ((name, unit, v, max, sign), r)) in
            all.into_iter().zip(self.l.meters.clone()).enumerate()
        {
            let o = r.min;
            let st = self.l.st;
            let u = |x: f32, y: f32| st.p(o.x + x, o.y + y);
            if let Some(b) = &dial {
                b.paint(self.p, self.l.r(r), WHITE);
            } else {
                self.p.rect_filled(
                    self.l.r(at_box(o, 9.0, 8.0, 120.0, 104.0)),
                    self.s(6.0),
                    rgb(0xF6_F3E5),
                );
            }
            // The words stand where the needle never goes: what is counted above the marks, the
            // ends of the scale below it.
            let font = st.font(14.0, 11.0);
            for (x, anchor, val) in [
                (14.0, Align2::LEFT_CENTER, 0),
                (125.0, Align2::RIGHT_CENTER, max),
            ] {
                self.words.put(
                    self.p,
                    u(x, 94.0),
                    anchor,
                    &rounded(val),
                    style(BOLD, font, INK).gap(-0.01),
                );
            }
            self.words.put(
                self.p,
                u(69.0, 21.0),
                Align2::CENTER_CENTER,
                unit,
                style(TEXT, st.font(13.5, 11.0), rgb(0x3A_3D_3C)),
            );
            // The needle. Its own colour of ink would hide the numbers: it is thin.
            #[allow(clippy::cast_precision_loss)]
            let want = (v as f32 / max as f32).clamp(0.0, 1.0);
            let at = m
                .needles
                .get_mut(i)
                .map_or(want, |g| g.to(self.cx, want, 0.09, 0.001));
            let mut deg = -48.0 + 96.0 * at + sway;
            let failing = (name == "Passed")
                .then(|| story.steps.iter().rev().find(|s| s.tests.is_some()))
                .flatten()
                .filter(|s| s.tests.is_some_and(|t| t.failed > 0));
            let shock = failing.and_then(|s| s.off);
            if let Some(age) = shock {
                self.cx.t01(age, 0.0, 1.2);
                deg -= ring(age, 4.5, 3.0) * 40.0;
            }
            let window = self.l.r(at_box(o, 9.0, 8.0, 120.0, 104.0));
            let p = self.p.with_clip_rect(window.intersect(self.p.clip_rect()));
            let mut ink = Ink::new(p.pixels_per_point());
            let turn = Affine::turn(deg.to_radians())
                .then(Affine::scale(st.k, st.k))
                .then(Affine::shift(u(69.0, 112.0).to_vec2()));
            let stem = Path::poly(
                &[
                    pos2(-1.7, 4.0),
                    pos2(-0.6, -NEEDLE),
                    pos2(0.6, -NEEDLE),
                    pos2(1.7, 4.0),
                ],
                true,
            );
            ink.fill(
                &stem.transform(&turn.then(Affine::shift(st.v(3.0, 4.0)))),
                rgba(0, 0.18),
            );
            ink.fill(&stem.transform(&turn), INK);
            ink.paint(&p);
            if let Some(b) = &over {
                b.paint(self.p, self.l.r(r), WHITE);
            } else {
                self.p.with_clip_rect(window).circle_filled(
                    u(69.0, 116.0),
                    self.s(15.0),
                    rgb(0x1D_36_59),
                );
            }
            // How many failed drops down in front of the dial.
            if let (Some(s), Some(age)) = (failing, shock)
                && let Some(t) = s.tests
            {
                let d = ease::back(self.cx.t01(age, 0.1, 0.45));
                let swing = ring(age - 0.1, 3.0, 3.0) * 0.1;
                let c = u(69.0, 29.0 - (1.0 - d) * 48.0);
                let w = vec2(self.s(108.0), self.s(33.0));
                let mut ink = Ink::new(p.pixels_per_point());
                let turn = Affine::turn(swing).then(Affine::shift(c.to_vec2()));
                let plate = Path::rounded(Rect::from_center_size(Pos2::ZERO, w), self.s(2.0));
                ink.fill(
                    &plate.transform(&turn.then(Affine::shift(st.v(3.0, 4.0)))),
                    rgba(0, 0.3),
                );
                ink.fill(&plate.transform(&turn), FAIL);
                ink.paint(&p);
                self.words.put(
                    &p,
                    c,
                    Align2::CENTER_CENTER,
                    &format!("{} failed", short(t.failed)),
                    style(BOLD, st.font(19.0, 11.0), WHITE).turn(swing),
                );
            }
            let y = 139.0;
            let value = format!("{}{}", if v == 0 { "" } else { sign }, short(v));
            let name_style = style(TEXT, st.font(15.0, 11.0), PRINT);
            let room = self.s(113.0);
            let least = self.words.size(self.p, name, name_style.size(11.0)).x;
            let vs = self
                .words
                .put_in(
                    self.p,
                    u(130.0, y),
                    Align2::RIGHT_CENTER,
                    &value,
                    style(BOLD, st.font(22.0, 13.0), WHITE),
                    12.0,
                    room - least,
                )
                .x;
            self.words.put_in(
                self.p,
                u(9.0, y),
                Align2::LEFT_CENTER,
                name,
                name_style,
                11.0,
                room - vs,
            );
        }
    }

    /// The big key that opens the chat, and the way back to now.
    pub fn calls(&mut self) {
        let story = self.cx.story;
        let needs = story.needs.as_ref().map(|n| n.on);
        let mut open = self.l.open;
        let mut back = self.l.back;
        if back.is_none() && story.replay {
            // One hole for both.
            if needs.is_some() {
                let (a, b) = open.split_left_right_at_fraction(0.5);
                open = a;
                back = Some(b);
            } else {
                back = Some(open);
                open = Rect::NOTHING;
            }
        }
        if open.is_positive() {
            let w = open.width() - 12.0;
            let h = open.height() - 12.0;
            let c = self.l.r(open);
            let size = self.l.st.v(w + 52.0, h + 52.0);
            let sh = self.sh;
            let off = self.art.get(
                self.ui,
                "big-off",
                super::limit(self.ui, size, 800.0),
                self.tag,
                || art::big(w, h, "off", sh),
            );
            let quiet = blend(rgb(0xDF_E6_EE), rgb(0x1D_36_59), 0.32);
            let hit = kit::hit(self.ui, c, "open", "Open chat");
            if let Some(age) = needs {
                let up = ease::back(self.cx.t01(age, 0.0, 0.4));
                let mut bob = 0.0;
                if age < 3.0 && !self.cx.still {
                    self.cx.frame(Pace::Full);
                    bob = ((age * 4.2).sin() * 0.5 + 0.5) * (1.0 - ease::both((age - 2.2) / 0.8));
                }
                // Where the key is next to the screen the light stops short of the words there.
                let half = if self.l.back.is_some() {
                    vec2(300.0, 220.0)
                } else {
                    let side = self.l.body.right() - open.center().x - 3.0;
                    vec2(
                        side.min(160.0),
                        open.center().y - self.l.screen.bottom() - 3.0,
                    )
                };
                let glow = self.l.r(Rect::from_center_size(open.center(), half * 2.0));
                if let Some(b) = self
                    .art
                    .get(self.ui, "spill", vec2(150.0, 110.0), 0, art::spill)
                {
                    b.paint(
                        self.p,
                        glow,
                        fade(WHITE, ease::out(up) * (0.75 + bob * 0.25)),
                    );
                }
                let press = if hit.is_pointer_button_down_on() {
                    1.0
                } else {
                    0.0
                };
                let k = (1.0 + up * 0.03 + bob * 0.014) * (1.0 - press * 0.03);
                let at = c.center()
                    + self
                        .l
                        .st
                        .v(-3.0 * up + press * 3.0, -2.0 * up - bob * 4.0 + press * 4.0);
                if let Some(b) = self.art.get(
                    self.ui,
                    "big-on",
                    super::limit(self.ui, size, 800.0),
                    0,
                    || art::big(w, h, "needs", sh),
                ) {
                    b.paint(self.p, Rect::from_center_size(at, size * k), WHITE);
                } else {
                    self.p.rect_filled(
                        Rect::from_center_size(at, self.l.st.v(w, h)),
                        self.s(14.0),
                        NEEDS,
                    );
                }
                keys_words(
                    self.p,
                    self.words,
                    at,
                    "Open chat",
                    self.l.st.v(w, h) * k,
                    INK,
                );
            } else {
                if let Some(b) = off {
                    b.paint(
                        self.p,
                        Rect::from_center_size(c.center(), size),
                        if hit.hovered() {
                            WHITE
                        } else {
                            rgb(0xF2_F2_F2)
                        },
                    );
                } else {
                    self.p.rect_filled(
                        Rect::from_center_size(c.center(), self.l.st.v(w, h)),
                        self.s(14.0),
                        art::hex(sh.deep[0]),
                    );
                }
                keys_words(
                    self.p,
                    self.words,
                    c.center(),
                    "Open chat",
                    self.l.st.v(w, h) * 1.0,
                    if hit.hovered() { WHITE } else { quiet },
                );
            }
            if hit.clicked() {
                self.cx.act(LookAction::OpenChat);
            }
        }
        let Some(b) = back else { return };
        let (w, h) = (b.width() - 12.0, b.height() - 12.0);
        let c = self.l.r(b);
        let size = self.l.st.v(w + 52.0, h + 52.0);
        let sh = self.sh;
        let lone = self.l.back.is_none();
        if story.replay {
            let hit = kit::hit(self.ui, c, "back", "Back to now");
            let press = if hit.is_pointer_button_down_on() {
                1.0
            } else {
                0.0
            };
            let at = c.center() + self.l.st.v(-2.0 + press * 2.0, -3.0 + press * 4.0);
            if let Some(a) = self
                .art
                .get(self.ui, "back-on", size, 0, || art::big(w, h, "white", sh))
            {
                a.paint(self.p, Rect::from_center_size(at, size), WHITE);
            } else {
                self.p.rect_filled(
                    Rect::from_center_size(at, self.l.st.v(w, h)),
                    self.s(14.0),
                    rgb(0xF0_F0_EC),
                );
            }
            keys_words(
                self.p,
                self.words,
                at,
                "Back to now",
                self.l.st.v(w, h) * 1.0,
                INK,
            );
            if hit.clicked() {
                self.cx.act(LookAction::GoLive);
            }
        } else {
            if let Some(a) = self.art.get(self.ui, "back-off", size, self.tag, || {
                art::big(w, h, "off", sh)
            }) {
                a.paint(self.p, Rect::from_center_size(c.center(), size), WHITE);
            } else {
                self.p.rect_filled(
                    Rect::from_center_size(c.center(), self.l.st.v(w, h)),
                    self.s(14.0),
                    art::hex(sh.deep[0]),
                );
            }
            keys_words(
                self.p,
                self.words,
                c.center(),
                "Back to now",
                self.l.st.v(w, h) * 1.0,
                fade(PRINT, 0.34),
            );
        }
        if !lone {
            // A lamp: the picture is the present.
            let live = !story.replay;
            let y = b.top() - 21.0;
            let word = if live { "Now" } else { "Past" };
            let font = self.l.st.font(16.0, 11.0);
            let w = self.words.size(self.p, word, style(TEXT, font, PRINT)).x / self.l.st.k + 18.0;
            let x = b.center().x - w / 2.0;
            let c = self.l.st.p(x + 5.0, y);
            let mut ink = Ink::new(self.p.pixels_per_point());
            ink.fill(&Path::circle(c, self.s(7.0)), rgba(0, 0.5));
            ink.fill(
                &Path::circle(c, self.s(4.8)),
                if live {
                    rgb(0xA4_DC_8C)
                } else {
                    rgb(0x3A_44_50)
                },
            );
            ink.fill(
                &Path::circle(c - self.l.st.v(1.4, 1.6), self.s(1.5)),
                rgba(0xFF_FF_FF, if live { 0.9 } else { 0.25 }),
            );
            ink.paint(self.p);
            self.words.put(
                self.p,
                self.l.st.p(x + 18.0, y),
                Align2::LEFT_CENTER,
                word,
                style(TEXT, font, PRINT),
            );
        }
    }

    /// The cassette: its label is the task, its reels turn while the agent works. When all is done
    /// it comes out, turns over and shows the closing words.
    pub fn cassette(&mut self, turning: bool) {
        let Some(tray) = self.l.cassette else { return };
        let story = self.cx.story;
        let st = self.l.st;
        let done = story.mood == Mood::Done;
        let q = if done { story.mood_on } else { 0.0 };
        let (mut a, mut b) = (0.0, 0.0);
        if done {
            a = ease::both(self.cx.t01(q, 0.0, 0.3));
            b = ease::out(self.cx.t01(q, 0.24, 0.75));
            self.cx.t01(q, 0.0, 1.8);
        }
        // Where it lands: over the lower part of the screen, below the word "Finished".
        let ks = self.l.glass.height() / 400.0;
        let g = self.l.glass;
        let ks = ks.min(g.width() / 696.0);
        let top = g.top() + 96.0 * ks;
        let foot = self.l.screen.bottom() + self.l.keys.first().map_or(0.0, |k| k.height() * 0.36);
        let big = ((foot - top) / 372.0).min(g.width() * 0.8 / 540.0);
        let small_k = 0.476;
        let rest = pos2(
            tray.left() + 2.0 + 270.0 * small_k,
            tray.top() + 3.0 + 171.5 * small_k,
        );
        let land = pos2(
            g.left() + (g.width() - 540.0 * big) * 0.36 + 270.0 * big,
            (top + foot) / 2.0,
        );
        let mut k = mix(mix(small_k, small_k * 1.18, a), big, b) + (b * PI).sin() * 0.1 * big;
        if done {
            k += ring(q - 0.98, 2.6, 5.0) * 0.012;
        }
        let turn = -3.2_f32.to_radians() * b;
        let c = pos2(
            mix(rest.x, land.x, b),
            mix(mix(rest.y, rest.y - 24.0, a), land.y, b),
        );
        let flip = ease::both((b - 0.15) / 0.6);
        let squeeze = (flip * PI).cos();
        let side_b = squeeze < 0.0;
        let sx = squeeze.abs().max(0.02);
        let m = Affine::shift(vec2(-270.0, -171.5))
            .then(Affine::scale(k * st.k * sx, k * st.k))
            .then(Affine::turn(turn))
            .then(Affine::shift(st.p(c.x, c.y).to_vec2()));

        // Drawn at the size it has at rest, wherever that is.
        let size = |k: f32| st.v(540.0 * k, 343.0 * k);
        let (name, at_k) = if b > 0.02 {
            ("cassette-out", big)
        } else {
            ("cassette", small_k)
        };
        let far = 0.4;
        for (up, alpha) in [(false, 1.0 - a), (true, a)] {
            if alpha > 0.01 {
                let key = if up { "shade-up" } else { "shade" };
                let s = vec2(680.0, 483.0) * (st.k * if up { big } else { small_k } * far);
                if let Some(t) = self
                    .art
                    .get(self.ui, key, s, 0, || art::cassette_shadow(up))
                {
                    place(
                        self.p,
                        &t,
                        at(-70.0, -70.0, 680.0, 483.0),
                        &m,
                        fade(WHITE, alpha),
                    );
                }
            }
        }
        let pic = self.art.get(self.ui, name, size(at_k), 0, art::cassette);
        if pic.is_none() {
            plain_cassette(self.p, &m);
        }
        // Behind the window of the cassette: tape on two reels. It winds from the left reel to the
        // right one, ever slower, as nobody knows how much is still to come.
        let mut ink = Ink::new(self.p.pixels_per_point());
        let y = REEL_Y;
        ink.fill(
            &Path::rounded(at(106.0, y - 45.0, 328.0, 90.0), 44.0).transform(&m),
            rgb(0x12_18_1F),
        );
        #[allow(clippy::cast_precision_loss)]
        let run =
            1.0 - (-(story.steps.len() as f32 + story.elapsed_ms() as f32 / 20_000.0) / 34.0).exp();
        let run = 0.06 + run * 0.86;
        let r2 = |t: f32| mix(84.0_f32.powi(2), 36.0_f32.powi(2), t).sqrt();
        let packs = [r2(run), r2(1.0 - run)];
        for (x, r) in REELS.into_iter().zip(packs) {
            // Only what the window shows: it is 82 high.
            let mut pts = Vec::with_capacity(49);
            for i in 0..=48_u8 {
                let a = f32::from(i) / 48.0 * TAU;
                pts.push(pos2(
                    (x + a.cos() * r).clamp(108.0, 432.0),
                    y + (a.sin() * r).clamp(-44.0, 44.0),
                ));
            }
            ink.fill(&Path::poly(&pts, true).transform(&m), rgb(0x4A_34_28));
        }
        ink.paint(self.p);
        if let Some(t) = pic {
            place(self.p, &t, at(0.0, 0.0, 540.0, 343.0), &m, WHITE);
        }
        let hub = self.art.get(
            self.ui,
            "hub",
            st.v(64.0 * big.max(small_k), 64.0 * big.max(small_k)),
            0,
            art::hub,
        );
        if hub.is_none() {
            let mut ink = Ink::new(self.p.pixels_per_point());
            for x in REELS {
                ink.fill(
                    &Path::circle(pos2(x, y), 30.5).transform(&m),
                    rgb(0xF4_F3_EC),
                );
                ink.fill(
                    &Path::circle(pos2(x, y), 17.0).transform(&m),
                    rgb(0x0C_16_26),
                );
            }
            ink.paint(self.p);
        }
        if let Some(h) = hub {
            #[allow(clippy::cast_possible_truncation)]
            let t = if turning {
                self.cx.flow as f32 * 2.2
            } else {
                0.0
            };
            for (x, r) in REELS.into_iter().zip(packs) {
                let spin = Affine::turn(-(t * 44.0 / r) % TAU + x)
                    .then(Affine::shift(vec2(x, y)))
                    .then(m);
                place(
                    self.p,
                    &h,
                    Rect::from_center_size(Pos2::ZERO, vec2(64.0, 64.0)),
                    &spin,
                    WHITE,
                );
            }
        }

        // The label.
        let show = ((sx - 0.55) / 0.45).clamp(0.0, 1.0);
        if show <= 0.0 {
            return;
        }
        let pen = fade(rgb(0x1B_2C_55), show);
        let ku = k * st.k;
        let text = if side_b && !story.reply.is_empty() {
            story.reply.as_str()
        } else if !story.prompt.is_empty() {
            story.prompt.as_str()
        } else if !story.title.is_empty() {
            story.title.as_str()
        } else {
            story.project.as_str()
        };
        let zone = if side_b { 118.0 } else { 122.0 };
        let base = if side_b { big } else { small_k } * st.k;
        let (lines, size) = fit_lines(
            self.p,
            text,
            HAND,
            50.0 * base,
            (if side_b { 23.0 } else { 34.0 } * base).max(11.0),
            0.94,
            448.0 * base,
            zone * base,
            6,
        );
        let size = size / base;
        #[allow(clippy::cast_precision_loss)]
        let block = lines.len() as f32 * size * 0.94;
        let mut ly = 34.0 + (zone - block) / 2.0 + size * 0.48;
        // On its way the words are drawn as shapes that turn and shrink with it.
        let flying = done && q < 1.8;
        for l in &lines {
            let s = style(HAND, size * base, pen).gap(0.0);
            if flying && self.words.put_on(self.p, pos2(48.0, ly), l, s, base, &m) {
                ly += size * 0.94;
                continue;
            }
            self.words.put(
                self.p,
                m.apply(pos2(48.0, ly)),
                Align2::LEFT_CENTER,
                l,
                style(HAND, size * ku, pen).gap(0.0).turn(turn),
            );
            ly += size * 0.94;
        }
        if side_b {
            // As many as fit, the most telling ones first.
            let mut facts = facts(story);
            let s = style(BOLD, (21.0 * ku).max(11.0), fade(INK, show)).turn(turn);
            let mut wide = 0.0;
            let mut n = 0;
            for f in &facts {
                let w = self.words.size(self.p, f, s).x / ku;
                #[allow(clippy::cast_precision_loss)]
                if n > 0 && wide + w + 8.0 * n as f32 > 452.0 {
                    break;
                }
                wide += w;
                n += 1;
            }
            facts.truncate(n);
            #[allow(clippy::cast_precision_loss)]
            let gap = ((444.0 - wide) / (facts.len() as f32 - 1.0).max(1.0)).clamp(8.0, 40.0);
            let mut x = 50.0;
            for f in &facts {
                let rest = style(BOLD, (21.0 * base).max(11.0), s.color);
                if flying && self.words.put_on(self.p, pos2(x, 254.0), f, rest, base, &m) {
                    x += self.words.size(self.p, f, rest).x / base + gap;
                    continue;
                }
                x += self
                    .words
                    .put(self.p, m.apply(pos2(x, 254.0)), Align2::LEFT_CENTER, f, s)
                    .x
                    / ku
                    + gap;
            }
        }
    }

    /// The helpers' modules. Returns how far the machine is knocked aside as one plugs in.
    pub fn modules(&mut self, m: &mut Parts) -> f32 {
        let l = self.l;
        if l.dock == Dock::None {
            return 0.0;
        }
        let story = self.cx.story;
        let n = story.agents.len().saturating_sub(1);
        if n == 0 {
            m.slots.clear();
            m.placed.clear();
            m.bays.clear();
            let seats = std::mem::take(&mut m.seats);
            if self.cx.jump {
                m.gone = None;
            } else if !seats.is_empty() {
                m.gone = Some((seats, self.cx.time));
            }
            self.leaving(m);
            return 0.0;
        }
        m.gone = None;
        m.seats.clear();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rows = if l.dock == Dock::Side && n > l.rows * l.cols {
            (((l.bay.height() + 18.0) / 230.0).floor() as usize).max(l.rows)
        } else {
            l.rows
        };
        let room = (rows * l.cols).max(1);
        let list = n > room;
        let places = if list { room - 1 } else { n };
        // Who has a module of its own: it keeps it until it is done and another needs it.
        m.slots
            .retain(|id| story.agents.iter().any(|a| !a.is_main() && a.id == *id));
        m.slots.truncate(places);
        let busy = |id: &str| story.agents.iter().any(|a| a.id == id && !a.done());
        let mut waiting: Vec<&str> = story
            .helpers()
            .filter(|(_, a)| !a.done() && !m.slots.contains(&a.id))
            .map(|(_, a)| a.id.as_str())
            .collect();
        waiting.extend(
            story
                .helpers()
                .filter(|(_, a)| a.done() && !m.slots.contains(&a.id))
                .map(|(_, a)| a.id.as_str()),
        );
        waiting.reverse();
        for i in 0..places {
            match m.slots.get(i) {
                Some(id) if busy(id) => {}
                Some(_) => {
                    if let Some(at) = waiting.iter().rposition(|id| busy(id)) {
                        m.slots[i] = waiting.remove(at).to_owned();
                    }
                }
                None => {
                    if let Some(id) = waiting.pop() {
                        m.slots.push(id.to_owned());
                    }
                }
            }
        }
        let now = self.cx.time;
        let jump = self.cx.jump;
        let slots = &m.slots;
        m.placed.retain(|id, _| slots.contains(id) || id == "+");
        m.bays.resize_with(room, Default::default);

        let mut nudge = 0.0;
        let mut show: Vec<(usize, String)> = m.slots.iter().cloned().enumerate().collect();
        if list {
            show.push((places, "+".to_owned()));
        }
        for (i, id) in show {
            let since = *m
                .placed
                .entry(id.clone())
                .or_insert(if jump { -1.0e6 } else { now });
            #[allow(clippy::cast_possible_truncation)]
            let age = if self.cx.still {
                SETTLED
            } else {
                (now - since) as f32
            };
            self.cx.t01(age, 0.0, 1.5);
            let slide = if age < 0.42 {
                (age / 0.42).powf(1.7)
            } else {
                1.0
            };
            let off = (1.0 - slide) * 330.0 + ring(age - 0.42, 4.0, 9.0) * 5.0;
            if l.dock == Dock::Side {
                nudge -= ring(age - 0.42, 4.0, 9.0) * 3.5;
            }
            let mut r = l.module(i, rows);
            if let Some(g) = m.bays.get_mut(i) {
                // Only its place glides: a height of its own every frame would be a new picture
                // every frame.
                let y = g.to(self.cx, r.min.y, 0.07, 0.3);
                r = Rect::from_min_size(pos2(r.min.x, y), r.size());
            }
            m.seats.push(r);
            let r = r.translate(if l.dock == Dock::Side {
                vec2(off, 0.0)
            } else {
                vec2(0.0, off)
            });
            let agent = story.agents.iter().position(|a| a.id == id);
            self.module(r, agent, age, &m.slots);
        }
        nudge
    }

    /// The modules of the task before slide out, dark.
    fn leaving(&mut self, m: &mut Parts) {
        let Some((seats, since)) = &m.gone else {
            return;
        };
        #[allow(clippy::cast_possible_truncation)]
        let age = (self.cx.time - since).min(1.0e3) as f32;
        let t = self.cx.t01(age, 0.0, 0.4);
        if t >= 1.0 {
            m.gone = None;
            return;
        }
        let off = ease::into(t) * 380.0;
        let below = self.l.dock == Dock::Below;
        for r in seats {
            let r = r.translate(if below {
                vec2(0.0, off)
            } else {
                vec2(off, 0.0)
            });
            self.case(r, &ModParts::new(r.height(), below), true);
        }
    }

    /// The case of a module, with nothing on its screen.
    fn case(&mut self, r: Rect, parts: &ModParts, own: bool) {
        let (l, sh) = (self.l, self.sh);
        let below = l.dock == Dock::Below;
        let (w, h) = (r.width(), r.height());
        let all = Rect::from_min_size(r.min - vec2(40.0, 40.0), vec2(w + 110.0, h + 110.0));
        // One picture for all modules, whatever their height: while the window is resized the old
        // one is stretched until the size holds.
        match self.art.get(
            self.ui,
            if own { "module" } else { "module-list" },
            super::limit(self.ui, l.st.v(all.width(), all.height()), 1000.0),
            super::tag((self.tag, below, parts.ladder.is_some())),
            || art::module(w, h, sh, below, 0, parts),
        ) {
            Some(b) => b.paint(self.p, l.r(all), WHITE),
            None => {
                self.p
                    .rect_filled(l.r(r), self.s(24.0), art::hex(sh.case[1]));
                let dark = |q: Rect, by: f32| l.r(q.translate(r.min.to_vec2()).expand(by));
                self.p
                    .rect_filled(dark(parts.screen, 6.0), self.s(10.0), rgb(0x19_1B_1E));
                if let Some(q) = parts.ladder {
                    self.p
                        .rect_filled(dark(q, 4.0), self.s(5.0), rgb(0x14_17_1A));
                }
            }
        }
    }

    fn module(&mut self, r: Rect, agent: Option<usize>, age: f32, placed: &[String]) {
        let l = self.l;
        let st = l.st;
        let story = self.cx.story;
        let (w, h) = (r.width(), r.height());
        let below = l.dock == Dock::Below;
        let parts = if agent.is_some() {
            ModParts::new(h, below)
        } else {
            ModParts::list(h, below)
        };
        let sh = self.sh;
        self.case(r, &parts, agent.is_some());
        let u = |x: f32, y: f32| st.p(r.left() + x, r.top() + y);
        let scr = l.r(parts.screen.translate(r.min.to_vec2()));
        let lit = self.cx.t01(age, 0.5, 0.2);
        let hidden: Vec<_> = story
            .helpers()
            .filter(|(_, a)| !placed.contains(&a.id))
            .collect();
        let (name, task) = match agent.and_then(|i| story.agents.get(i)) {
            Some(a) => (a.name.clone(), a.task.clone()),
            None => (
                if placed.is_empty() {
                    format!("{} helpers", hidden.len())
                } else {
                    format!("+{} more", hidden.len())
                },
                if hidden.iter().all(|(_, a)| a.done()) {
                    "They are done"
                } else {
                    "Working at the same time"
                }
                .to_owned(),
            ),
        };
        self.words.put_in(
            self.p,
            u(32.0, parts.name_y),
            Align2::LEFT_CENTER,
            &name,
            style(HEAD, st.font(28.0, 13.0), sh.ink).gap(-0.02),
            12.0,
            self.s(w - 76.0),
        );
        if !task.is_empty() {
            // Its job, on label tape stuck on by hand.
            let font = self.font(15.0);
            let tilt = -0.7_f32.to_radians();
            let most = self.s(w - 58.0);
            let (lines, font) = fit_lines(
                self.p,
                &task,
                BOLD,
                font,
                11.0,
                1.2,
                most - self.s(20.0),
                font * 1.25,
                1,
            );
            let text = lines.first().cloned().unwrap_or_default();
            let s = style(BOLD, font, WHITE).gap(0.004).turn(tilt);
            let tw = self.words.size(self.p, &text, s).x + self.s(20.0);
            let th = (font * 1.72).max(self.s(27.0));
            let c = u(27.0, parts.label_y);
            let mut ink = Ink::new(self.p.pixels_per_point());
            let m = Affine::turn(tilt).then(Affine::shift(c.to_vec2()));
            let tape = Rect::from_min_size(pos2(0.0, -th / 2.0), vec2(tw, th));
            ink.fill(
                &Path::rounded(tape.translate(st.v(1.5, 2.5)), self.s(2.0)).transform(&m),
                rgba(0, 0.32),
            );
            ink.fill(
                &Path::rounded(tape, self.s(2.0)).transform(&m),
                Paint::Linear {
                    from: m.apply(tape.left_top()),
                    to: m.apply(tape.left_bottom()),
                    a: rgb(0x26_2B_31),
                    b: rgb(0x14_18_1C),
                },
            );
            ink.stroke(
                &Path::poly(
                    &[
                        tape.left_top() + st.v(2.0, 1.0),
                        tape.right_top() + st.v(-2.0, 1.0),
                    ],
                    false,
                )
                .transform(&m),
                self.s(1.0),
                rgba(0xFF_FF_FF, 0.22),
            );
            ink.paint(self.p);
            self.words.put(
                self.p,
                m.apply(pos2(self.s(10.0), 0.0)),
                Align2::LEFT_CENTER,
                &text,
                s,
            );
        }
        let glass = |k: &mut Self| {
            let (gw, gh) = (parts.screen.width(), parts.screen.height());
            let key = if agent.is_some() {
                "glass-module"
            } else {
                "glass-list"
            };
            if let Some(b) = k
                .art
                .get(k.ui, key, scr.size(), 0, || art::glass(gw, gh, 6.0, 3.0))
            {
                b.paint(k.p, scr, WHITE);
            }
        };
        let Some(i) = agent else {
            self.crowd(scr, &hidden, lit);
            glass(self);
            return;
        };
        let Some(a) = story.agents.get(i) else { return };
        let step = a.step.and_then(|s| story.steps.get(s));
        let kind = match step {
            _ if a.done() => Kind::Reply,
            Some(s) => s.kind,
            None => Kind::Think,
        };
        let mut colours = pal(Act::Think, kind, self.mono);
        if kind == Kind::Edit && self.mono == "job" {
            // Its code is dark on light, as on paper.
            colours.back = rgb(0xFB_FC_F7);
        }
        let mut mini = Mini {
            r: scr,
            k: st.k,
            pal: colours,
            agent: i,
            words: self.words,
            worker: self.worker,
        };
        mini.draw(self.p, self.cx, lit);
        glass(self);

        // Lines it added so far, or steps when it only looks around.
        let add: u32 = story.steps_of(i).map(|s| s.add).sum();
        #[allow(clippy::cast_possible_truncation)]
        let (v, unit, sign) = if add > 0 {
            (add, if add == 1 { "line" } else { "lines" }, "+")
        } else {
            (
                a.steps as u32,
                if a.steps == 1 { "step" } else { "steps" },
                "",
            )
        };
        let max = scale(v, if add > 0 { 40 } else { 20 });
        match parts.ladder {
            Some(q) => {
                let q = l.r(q.translate(r.min.to_vec2()));
                let mut ink = Ink::new(self.p.pixels_per_point());
                let w = (q.width() + self.s(2.0)) / 20.0;
                #[allow(clippy::cast_precision_loss)]
                let lamps = (v as f32 / max as f32 * 20.0).ceil() * lit;
                for j in 0..20_u8 {
                    let c = Rect::from_min_size(
                        pos2(q.left() + w * f32::from(j), q.top()),
                        vec2(w - self.s(2.0), q.height()),
                    );
                    let on = f32::from(j) < lamps;
                    ink.fill(
                        &Path::rounded(c, self.s(1.5)),
                        if on { rgb(0x8F_E0_A4) } else { rgb(0x30_35_3A) },
                    );
                }
                ink.paint(self.p);
                let y = parts.ladder.map_or(0.0, |q| q.center().y);
                self.words.put(
                    self.p,
                    u(w_right(r), y),
                    Align2::RIGHT_CENTER,
                    &format!("{sign}{}", short(v)),
                    style(BOLD, st.font(22.0, 13.0), sh.ink),
                );
                let font = style(TEXT, st.font(14.0, 11.0), sh.ink);
                for (j, x) in [35.0, 121.0, 206.0].into_iter().enumerate() {
                    #[allow(clippy::cast_possible_truncation)]
                    let n = max / 2 * j as u32;
                    self.words.put(
                        self.p,
                        u(x, y + 22.0),
                        Align2::CENTER_CENTER,
                        &n.to_string(),
                        font,
                    );
                }
                self.words.put(
                    self.p,
                    u(w_right(r), y + 22.0),
                    Align2::RIGHT_CENTER,
                    unit,
                    font,
                );
            }
            None => {
                let y = h - 18.0;
                let s = style(BOLD, st.font(17.0, 11.0), sh.ink);
                self.words.put(
                    self.p,
                    u(if below { 32.0 } else { 44.0 }, y),
                    Align2::LEFT_CENTER,
                    &format!("{sign}{} {unit}", short(v)),
                    s,
                );
            }
        }
    }

    /// The helpers that have no module, as a list that turns its pages.
    fn crowd(&mut self, r: Rect, all: &[(usize, &crate::story::Agent)], lit: f32) {
        let story = self.cx.story;
        let c = pal(Act::Think, Kind::Think, self.mono);
        let p = self.p.with_clip_rect(r.intersect(self.p.clip_rect()));
        p.rect_filled(r, 0.0, blend(rgb(0x22_26_2A), c.back, lit));
        if lit < 0.5 {
            return;
        }
        let font = self.font(15.5);
        let rh = font * 1.5;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let fit = (((r.height() - self.s(10.0)) / rh).floor() as usize).max(1);
        let pages = all.len().div_ceil(fit).max(1);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let page = (self.cx.flow / 4.0) as usize % pages;
        let mut ink = Ink::new(p.pixels_per_point());
        for (j, (_, a)) in all.iter().skip(page * fit).take(fit).enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let y = r.top() + self.s(6.0) + rh * (j as f32 + 0.5);
            let dot = pos2(r.left() + self.s(17.0), y);
            if a.done() {
                let k = font / 24.0;
                ink.stroke(
                    &icon(Kind::Reply).transform(
                        &Affine::scale(k, k)
                            .then(Affine::shift(dot.to_vec2() - vec2(12.0, 12.0) * k)),
                    ),
                    3.4 * k,
                    c.ink,
                );
            } else {
                ink.fill(&Path::circle(dot, font * 0.27), c.ink);
            }
            let what = if a.done() {
                "Done"
            } else {
                a.step
                    .and_then(|s| story.steps.get(s))
                    .map_or("Starting", |s| s.verb.as_str())
            };
            let b = small(
                &p,
                pos2(r.right() - self.s(10.0), y),
                Align2::RIGHT_CENTER,
                what,
                style(ROW, font, c.ink),
                r.width() * 0.4,
            );
            let x = r.left() + self.s(30.0);
            small(
                &p,
                pos2(x, y),
                Align2::LEFT_CENTER,
                &a.name,
                style(ROW_BOLD, font, c.ink),
                b.left() - x - self.s(8.0),
            );
        }
        ink.paint(&p);
        if pages > 1 {
            let mut ink = Ink::new(p.pixels_per_point());
            for i in 0..pages.min(12) {
                #[allow(clippy::cast_precision_loss)]
                let x =
                    r.center().x + (i as f32 - (pages.min(12) as f32 - 1.0) / 2.0) * self.s(9.0);
                ink.fill(
                    &Path::circle(pos2(x, r.bottom() - self.s(7.0)), self.s(2.4)),
                    fade(c.ink, if i == page { 1.0 } else { 0.3 }),
                );
            }
            ink.paint(&p);
        }
    }

    /// Where helpers plug in.
    pub fn contacts(&mut self) {
        let l = self.l;
        if l.dock != Dock::Side {
            return;
        }
        let pic = self
            .art
            .get(self.ui, "contact", l.st.v(20.0, 204.0), 0, art::contact);
        for i in 0..l.rows {
            let y = l.module(i, l.rows).center().y;
            let r = l.r(at(l.body.right() - 8.0, y - 102.0, 20.0, 204.0));
            match &pic {
                Some(b) => b.paint(self.p, r, WHITE),
                None => {
                    self.p.rect_filled(r, self.s(4.0), rgb(0x20_26_2A));
                }
            }
        }
    }

    /// The card with what the colours mean. `room`: 0..=1, how far the machine has moved over for
    /// helpers. Without them it is a tall slip of paper beside the machine.
    pub fn card(&mut self, room: f32) {
        let Some(card) = self.l.card else { return };
        match self.l.slip {
            Some(slip) => {
                // One leaves before the other comes.
                let (out, come) = ((room * 2.0).min(1.0), room * 2.0 - 1.0);
                if out < 1.0 {
                    self.key_to_colours(slip.translate(vec2(out * 200.0, 0.0)), true);
                }
                if come > 0.0 {
                    let down = (1.0 - come) * (card.height() + 40.0);
                    self.key_to_colours(card.translate(vec2(0.0, down)), false);
                }
            }
            None => {
                let up = if self.l.dock == Dock::Below {
                    (1.0 - room) * 26.0
                } else {
                    0.0
                };
                self.key_to_colours(card.translate(vec2(0.0, -up)), false);
            }
        }
    }

    fn key_to_colours(&mut self, r: Rect, tall: bool) {
        let (w, h) = (r.width(), r.height());
        let size = self.l.st.v(w + 32.0, h + 32.0);
        let key = if tall { "slip" } else { "card" };
        if let Some(b) = self.art.get(self.ui, key, size, 0, || art::card(w, h)) {
            b.paint(self.p, self.l.r(r.expand(16.0)), WHITE);
        } else {
            self.p
                .rect_filled(self.l.r(r), self.s(3.0), rgb(0xF8_F5_EA));
        }
        let ink = rgb(0x2A_2F_36);
        let font = self.font(14.0);
        let s = style(ROW, font, ink);
        self.words.put_in(
            self.p,
            self.l.st.p(r.left() + 12.0, r.top() + 13.5),
            Align2::LEFT_CENTER,
            "Marks on the tape",
            style(ROW_BOLD, font, ink),
            11.0,
            self.s(w - 24.0),
        );
        let items = [
            ("Read", kind_colour(Kind::Read)),
            ("Edit", kind_colour(Kind::Edit)),
            ("Failed", FAIL_MARK),
            ("Search", kind_colour(Kind::Search)),
            ("Run", kind_colour(Kind::Run)),
            ("Needs you", NEEDS),
            ("Web", kind_colour(Kind::Web)),
            ("Tool", kind_colour(Kind::Tool)),
            ("Talk", kind_colour(Kind::Think)),
        ];
        let mut art = Ink::new(self.p.pixels_per_point());
        let edge = rgba(0x15_18_1C, 0.45);
        for (i, (name, col)) in items.into_iter().enumerate() {
            let (col_no, row_no) = if tall {
                (0, i % 3 * 3 + i / 3)
            } else {
                (i % 3, i / 3)
            };
            #[allow(clippy::cast_precision_loss)]
            let (x, y) = (
                r.left() + 12.0 + col_no as f32 * 86.0,
                r.top() + 37.0 + row_no as f32 * 18.6,
            );
            let b = self.l.r(at(x, y - 5.0, 15.0, 10.0));
            art.fill(&Path::rounded(b, self.s(2.0)), col);
            art.stroke(&Path::rounded(b, self.s(2.0)), self.s(0.8), edge);
            self.words.put_in(
                self.p,
                self.l.st.p(x + 20.0, y),
                Align2::LEFT_CENTER,
                name,
                s,
                11.0,
                self.s(if tall { w - 40.0 } else { 65.0 }),
            );
        }
        let y = r.bottom() - 17.0;
        for o in [-3.0, 1.5] {
            art.fill(
                &Path::rounded(self.l.r(at(r.left() + 12.0, y + o, 15.0, 2.6)), self.s(1.0)),
                blend(kind_colour(Kind::Edit), INK, 0.2),
            );
        }
        art.paint(self.p);
        self.words.put_in(
            self.p,
            self.l.st.p(r.left() + 32.0, y),
            Align2::LEFT_CENTER,
            "Thin: a helper",
            s,
            11.0,
            self.s(w - 40.0),
        );
    }

    /// The maker's name and the project.
    pub fn header(&mut self) {
        let l = self.l;
        let st = l.st;
        let y = (l.body.top() + l.screen.top()) / 2.0 + 1.0;
        let brand = style(BRAND, st.font(27.0, 14.0), self.sh.ink).gap(-0.03);
        let x = l.screen.left() + 3.0;
        let w = self
            .words
            .put(self.p, st.p(x, y), Align2::LEFT_CENTER, "GlassBox", brand)
            .x;
        let right = l.screen.right() - 3.0;
        let mut end = right;
        // Without a counter of its own the time goes here, with the lines changed.
        if l.counter.is_none() {
            let t = &self.cx.story.totals;
            let mut text = clock(self.cx.story.elapsed_ms());
            if t.add + t.del > 0 {
                text = format!(
                    "{}   {text}",
                    crate::story::plus_minus(short(t.add), short(t.del))
                );
            }
            end -= self
                .words
                .put(
                    self.p,
                    st.p(right, y),
                    Align2::RIGHT_CENTER,
                    &text,
                    style(BOLD, st.font(19.0, 12.0), self.sh.ink),
                )
                .x
                / st.k
                + 22.0;
        }
        let room = st.s(end - x) - w - st.s(24.0);
        if room > 40.0 {
            let name = self.cx.story.project.clone();
            let s = style(TEXT, st.font(17.0, 11.0), self.sh.ink);
            small(self.p, st.p(end, y), Align2::RIGHT_CENTER, &name, s, room);
        }
    }
}

/// The cassette while its picture is still being made.
fn plain_cassette(p: &Painter, m: &Affine) {
    let mut ink = Ink::new(p.pixels_per_point());
    let mut put = |r: Rect, round: f32, c: u32| {
        ink.fill(&Path::rounded(r, round).transform(m), rgb(c));
    };
    put(at(0.0, 0.0, 540.0, 343.0), 22.0, 0xEA_E9_E2);
    put(at(34.0, 30.0, 472.0, 243.0), 1.0, 0xFD_FC_F6);
    for (y, c) in [
        (163.0, 0x8E_C5_EC),
        (181.0, 0xF5_CF_3F),
        (199.0, 0xF4_A9_B8),
        (217.0, 0xA4_DC_8C),
    ] {
        put(at(34.0, y, 472.0, 18.3), 0.0, c);
    }
    put(at(122.0, 285.0, 296.0, 57.0), 3.0, 0xDD_DC_D4);
    ink.paint(p);
}

/// "Tests helper", but "Helper 3" as it is.
pub fn helper_name(name: &str) -> String {
    if name.to_lowercase().contains("helper") {
        name.to_owned()
    } else {
        format!("{name} helper")
    }
}

/// A number on a scale, short: 1,000 is "1k", 200,000 is "200k".
pub fn rounded(n: u32) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{}k", (f64::from(n) / 100.0).round() / 10.0),
        _ => format!("{}m", (f64::from(n) / 100_000.0).round() / 10.0),
    }
}

fn w_right(r: Rect) -> f32 {
    r.width() - 26.0
}

fn at_box(o: Pos2, x: f32, y: f32, w: f32, h: f32) -> Rect {
    at(o.x + x, o.y + y, w, h)
}

/// The end of a scale that `v` fits on with room to spare.
pub fn scale(v: u32, least: u32) -> u32 {
    let mut m = 10;
    loop {
        for k in [1, 2, 4, 5] {
            let top = m * k;
            if (k != 4 || m == 10) && top >= least && u64::from(v) * 20 <= u64::from(top) * 19 {
                return top;
            }
        }
        if m >= 100_000_000 {
            return u32::MAX;
        }
        m *= 10;
    }
}

/// How a step went, in a word or two.
fn row_result(s: &Step, waits: bool, time: &str) -> String {
    if waits {
        return "waiting".to_owned();
    }
    if s.open() {
        return if s.kind == Kind::Run {
            "running".to_owned()
        } else {
            String::new()
        };
    }
    match s.kind {
        Kind::Reply => time.to_owned(),
        Kind::Run if s.result == "ok" => "worked".to_owned(),
        _ if !s.result.is_empty() => s.result.clone(),
        Kind::Read | Kind::Web => "read".to_owned(),
        Kind::Spawn => "started".to_owned(),
        _ => String::new(),
    }
}
