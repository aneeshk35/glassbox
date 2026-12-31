//! The small form: one torn strip of poster that floats on the desktop. Under it hangs a tab for
//! every step; dragging along them looks back.

use std::sync::Arc;

use egui::{Align2, Color32, CursorIcon, Mesh, Painter, Rect, Shape, Ui, pos2, vec2};

use super::art::{self, Moment, Spec, Topic};
use super::cut::{
    Board, Dots, Enter, Keep, P, Pen, Print, Pull, Quad, Rng, Setup, Slam, rag, torn,
};
use super::letters::{self, BLACK, count};
use super::paste::{self, BOLD, MONO, MONO_BOLD};
use super::wall::{self, Turn, paint};
use crate::host::{Cx, LookAction, Pace, clock_of};
use crate::kit::{Affine, blend, fade, hit, mix, text};
use crate::story::{Mood, Story};

#[derive(Default)]
pub struct Hud {
    dots: Option<Dots>,
    keep: Keep,
    /// The paper itself, and the red one.
    base: Keep,
    red: Keep,
    stamp: u64,
    /// Where the poster ended when its parts were cut.
    foot: f32,
    turn: Turn,
    top: Vec<Arc<Mesh>>,
    under: Vec<Arc<Mesh>>,
    asked: Option<u64>,
}

/// Sizes in points.
#[derive(Clone, Copy)]
struct Form {
    /// How much larger than 460 by 150 things are.
    k: f32,
    w: f32,
    h: f32,
    /// The paper's lower edge, and where the poster on it ends.
    end: f32,
    foot: f32,
    /// One line only.
    slim: bool,
    tabs: bool,
}

/// The colours of a small poster: ground, band, letters on the band, big letters.
fn colours(s: &Spec, b: &Board) -> (Color32, Color32, Color32, Color32) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    match s.topic {
        Topic::Failed => (k, k, y, y),
        Topic::Run => (k, w, k, y),
        Topic::Search => (k, y, k, w),
        Topic::Prompt => (k, w, k, y),
        Topic::Web => (w, k, w, k),
        Topic::Read if s.seed % 2 == 1 => (k, w, k, y),
        Topic::Read | Topic::Spawn | Topic::Ready => (y, w, k, k),
        Topic::Think => (w, k, y, k),
        _ => (y, k, y, k),
    }
}

impl Hud {
    #[allow(clippy::too_many_lines)]
    pub fn show(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let story = cx.story;
        let set = wall::setup(ui, cx);
        if self.dots.is_none() {
            self.dots = Some(Dots::new(ui));
        }
        let (w, h) = (rect.width(), rect.height());
        let slim = h < 90.0;
        let k = (w / 460.0).min(h / 150.0).clamp(0.72, 1.35);
        let tabs = !slim;
        let end = if tabs { h - 18.0 * k } else { h - 5.0 };
        let settled = cx.jump || cx.still;
        let (spec, new) = self.turn.next(story, settled, cx);
        // High: room for more of the code or output.
        let line = 29.0 * k.min(1.1) * cx.small.max(0.95);
        let rest = end - 6.0 - 97.0 * k;
        let pages = matches!(
            if spec.topic == Topic::Failed {
                spec.base
            } else {
                spec.topic
            },
            Topic::Edit | Topic::Run
        ) && (story.mood != Mood::Failed || printed(story, None).is_some());
        let foot = if slim {
            end
        } else {
            end - line.max(if pages {
                rest * 0.86
            } else {
                (rest * 0.4).min(line * 1.9)
            })
        };
        let f = Form {
            k,
            w,
            h,
            end,
            foot,
            slim,
            tabs,
        };

        let stamp = wall::stamp(&set, Rect::from_min_size(rect.min, rect.size()), cx.small)
            ^ u64::from(cx.on("stickers"));
        if stamp != self.stamp {
            self.stamp = stamp;
            self.keep.clear();
            self.base.clear();
            self.red.clear();
            self.under.clear();
        }
        // The room changes under a poster that stays up, as when a failed command ends the task.
        if f.foot.to_bits() != self.foot.to_bits() {
            self.foot = f.foot;
            self.keep.clear();
        }
        let p = ui.painter().clone();
        if new && self.turn.fixed {
            self.keep.clear();
        } else if new {
            self.keep.clear();
            self.under = if settled {
                Vec::new()
            } else {
                std::mem::take(&mut self.top)
            };
        } else if settled {
            self.under.clear();
        }
        let age = self.turn.age(cx);
        if age < 1.2 && set.slam != Slam::Off {
            cx.frame(Pace::Full);
        }
        let m = self.turn.moment(story, cx);
        let needs = story.needs.as_ref().filter(|_| story.mood == Mood::Needs);
        let asked = needs.map(|n| n.since_ms ^ u64::from(crate::kit::hash_str(&n.what)));
        if asked != self.asked {
            self.asked = asked;
            self.red.clear();
        }
        let Some(dots) = &self.dots else { return };
        let ink = set.ink;

        if f.tabs {
            self::tabs(ui, &p, &set, dots, rect, &f, cx);
        }
        // The paper: white, torn, with a dark line around it.
        let paper = Rect::from_min_max(pos2(4.0, 4.0), pos2(w - 5.0, end));
        let mut b = Board::new(&set, dots, &mut self.base, rect, 1.0, 99.0);
        let back = cx.opacity.clamp(0.0, 1.0);
        b.still(1, |pen| {
            let o = torn(paper, 2.4 * k, 15, 9.0);
            pen.line(&o, true, 4.0, ink.k);
            pen.poly(&o, ink.w);
        });
        paint_through(&p, &b.out, back);
        b.out.clear();

        // The poster is glued on it; the paper's rim stays free.
        let glued = Rect::from_min_max(pos2(6.5, 6.5), pos2(w - 7.5, end - 2.5));
        let on = p.with_clip_rect(glued.translate(rect.min.to_vec2()).intersect(p.clip_rect()));
        if age < 0.43 && set.slam != Slam::Off {
            paint_through(&on, &self.under, back);
        } else {
            self.under.clear();
        }
        let mut b = Board::new(&set, dots, &mut self.keep, rect, 1.0, age);
        b.fine = 0.42 * k;
        // Low strips cannot run steeply.
        b.tilt = set.tilt;
        if let Some(n) = needs {
            if n.on < 0.5 {
                paint_through(&on, &self.top, back);
            }
            let mut b = Board::new(
                &set,
                dots,
                &mut self.red,
                rect,
                1.0,
                if set.slam == Slam::Off { 99.0 } else { n.on },
            );
            red(ui, &on, &mut b, &f, n, cx);
        } else {
            let (ground, words) = match spec.topic {
                Topic::Done => done(&mut b, &f, story, &m),
                _ => small(&mut b, &f, &spec, &m, story, cx),
            };
            paint_through(&on, &ground, back);
            paint(&on, &words);
            let notes = std::mem::take(&mut b.notes);
            paste::notes(&on, &b, &notes);
            self.top = ground;
            self.top.extend(words);
            if spec.topic == Topic::Done {
                // Not before its paper has covered the last poster.
                if age > 0.24 || set.slam == Slam::Off {
                    totals(&on, &b, &f, story, cx.small);
                }
            } else if !f.slim {
                let place =
                    Rect::from_min_max(pos2(18.0 * k, f.foot + 1.0), pos2(w - 18.0 * k, end - 5.0))
                        .translate(rect.min.to_vec2());
                under_line(
                    &on,
                    place,
                    &spec,
                    self.turn.step,
                    self.turn.say.as_deref(),
                    story,
                    (ink, b.hand, b.pen()),
                    cx,
                );
            }
        }
        // Its ragged edge, over the poster.
        let mut b = Board::new(&set, dots, &mut self.base, rect, 1.0, 99.0);
        b.still(2, |pen| {
            let (l, t, r, e) = (
                glued.left() - 1.0,
                glued.top() - 1.0,
                glued.right() + 1.0,
                glued.bottom() + 1.0,
            );
            let deep = 2.2 * k;
            for (i, (a, b, by)) in [
                ((l, t), (r, t), (0.0, 1.0)),
                ((r, t), (r, e), (-1.0, 0.0)),
                ((r, e), (l, e), (0.0, -1.0)),
                ((l, e), (l, t), (1.0, 0.0)),
            ]
            .into_iter()
            .enumerate()
            {
                #[allow(clippy::cast_possible_truncation)]
                let mut s: Vec<P> = rag(a, b, 2.0 * k, 31 + i as u32, 8.0)
                    .into_iter()
                    .map(|q| (q.0 + by.0 * deep, q.1 + by.1 * deep))
                    .collect();
                s.extend([b, a]);
                pen.poly(&s, ink.w);
            }
        });
        if back > 0.98 {
            paint(&p, &b.out);
        }

        if story.replay && needs.is_none() {
            let size = (15.0 * k).max(12.0);
            let tw = text::width(&p, "Back to now", BLACK, size) + 18.0;
            let bh = size * 1.55;
            let r = Rect::from_min_size(
                pos2(
                    rect.left() + w - tw - 14.0 * k,
                    if f.slim {
                        rect.top() + (h - bh) / 2.0
                    } else {
                        rect.top() + end - bh - 9.0
                    },
                ),
                vec2(tw, bh),
            );
            let r2 = hit(ui, r, "back to now", "Back to now");
            slab(&p, dots, &set, r, "Back to now", size, ink.y, ink.k, &r2);
            if r2.clicked() {
                cx.act(LookAction::GoLive);
            }
        }
    }
}

/// Paints meshes, faded for a see-through background.
fn paint_through(p: &Painter, m: &[Arc<Mesh>], back: f32) {
    if back > 0.98 {
        paint(p, m);
        return;
    }
    for m in m {
        let mut m = (**m).clone();
        for v in &mut m.vertices {
            v.color = fade(v.color, back);
        }
        p.add(Shape::mesh(m));
    }
}

#[allow(clippy::too_many_arguments)]
fn slab(
    p: &Painter,
    dots: &Dots,
    set: &Setup,
    r: Rect,
    words: &str,
    size: f32,
    paper: Color32,
    ink: Color32,
    h: &egui::Response,
) {
    let d = if h.is_pointer_button_down_on() {
        2.0
    } else if h.hovered() {
        -1.0
    } else {
        0.0
    };
    let q = r.translate(vec2(d, d));
    let mut pen = Pen::new(dots, false, Affine::ID, set.ppp);
    let c = [
        (q.left(), q.top() + 1.0),
        (q.right(), q.top()),
        (q.right() - 2.0, q.bottom()),
        (q.left() + 1.0, q.bottom() - 1.0),
    ];
    pen.slab(&c, (3.0, 3.0), paper, ink);
    pen.line(&c, true, 3.0, ink);
    pen.poly(&c, paper);
    p.add(Shape::Mesh(pen.done()));
    text::put(
        p,
        q.center(),
        Align2::CENTER_CENTER,
        words,
        BLACK,
        size,
        ink,
    );
}

/// The strip while the agent works, failed, was stopped or has nothing to do. Returns the ground
/// and what is printed on it.
#[allow(clippy::too_many_lines)]
fn small(
    b: &mut Board,
    f: &Form,
    s: &Spec,
    m: &Moment,
    story: &Story,
    cx: &mut Cx,
) -> (Vec<Arc<Mesh>>, Vec<Arc<Mesh>>) {
    let (k, w) = (f.k, f.w);
    let (kk, yy, ww) = (b.ink.k, b.ink.y, b.ink.w);
    let (ground, band_ink, on_band, big) = colours(s, b);
    let foot = f.foot;
    let slim = f.slim;
    // Faces of helpers, or an eye or a wheel, at the right.
    let helpers: Vec<usize> = if cx.on("stickers") && !(slim && story.replay) {
        wall::pick(story, 2)
    } else {
        Vec::new()
    };
    let picture = matches!(
        s.topic,
        Topic::Read | Topic::Web | Topic::Search | Topic::Tool | Topic::Think
    );
    let side = if slim {
        if helpers.is_empty() {
            0.0
        } else {
            (f.end * 0.72) * count(helpers.len().min(2))
        }
    } else if !helpers.is_empty() || picture {
        66.0 * k
    } else {
        0.0
    };
    let end = w - side - 13.0 * k - if story.replay && slim { 92.0 } else { 0.0 };
    // How much taller than in the mockup.
    let t = (foot - 6.0) / 97.0;
    let y = |v: f32| 6.0 + v * t;
    let lean = if matches!(s.topic, Topic::Run) || s.topic == Topic::Failed && s.base == Topic::Run
    {
        1.0
    } else {
        0.0
    };
    let dir = match s.topic {
        Topic::Run | Topic::Web => Pull::Left,
        Topic::Think | Topic::Stopped => Pull::Down,
        Topic::Prompt | Topic::Ready => Pull::Up,
        _ => Pull::Right,
    };
    let all = b.all();
    let full =
        |p: &mut Pen, c: Color32| p.rect(-4.0, -4.0, all.width() + 8.0, all.height() + 8.0, c);
    let cell = 6.4 * k;

    if slim {
        // One line: what it does, and to what.
        let cut = w * match s.topic {
            Topic::Think | Topic::Ready | Topic::Stopped if s.title.is_empty() => 1.2,
            Topic::Failed => 0.42,
            _ => 0.36,
        };
        let tip = 12.0 * b.tilt;
        let e = f.end;
        let failed = s.topic == Topic::Failed;
        let (left, left_ink) = if failed {
            (ww, kk)
        } else {
            (band_ink, on_band)
        };
        if b.pull(dir, 5) {
            b.still(1, |p| {
                full(p, ground);
                p.poly(
                    &[
                        (-4.0, -4.0),
                        (cut + tip, -4.0),
                        (cut - tip, e + 4.0),
                        (-4.0, e + 4.0),
                    ],
                    left,
                );
            });
        }
        b.pulled();
        let grounds = std::mem::take(&mut b.out);
        let words = if failed {
            &s.more
        } else if s.topic == Topic::Ready {
            "Ready"
        } else if s.topic == Topic::Stopped {
            "Stopped"
        } else {
            &s.verb
        };
        let (a, z) = (13.0, e - 9.0);
        let q = Quad::new((14.0, a + 3.0 * b.tilt, z), (cut.min(end) - 12.0, a, z));
        art::title(
            b,
            10,
            words,
            q,
            1,
            0.1,
            &Print {
                lean: lean * 4.0,
                ..Print::flat(left_ink)
            },
            Enter::Left,
            0.1,
            0.02,
        );
        if cut < w {
            let q = Quad::new((cut + 13.0, a + 1.0, z), (end, a - 2.0 * b.tilt, z));
            let what = match s.topic {
                Topic::Spawn if !s.more.is_empty() => format!("{} + {}", s.title, s.more),
                Topic::Web => site(&s.title).to_owned(),
                Topic::Prompt => story.prompt.lines().next().unwrap_or("").to_owned(),
                _ => s.title.clone(),
            };
            art::title(
                b,
                12,
                &what,
                q,
                if e > 50.0 && what.chars().count() > 13 {
                    2
                } else {
                    1
                },
                0.42,
                &Print {
                    lean: lean * 4.0,
                    ..Print::flat(big)
                },
                Enter::Air,
                0.18,
                0.02,
            );
        }
        faces(
            b,
            story,
            &helpers,
            m,
            Rect::from_min_max(pos2(w - side - 9.0, 6.0), pos2(w - 9.0, e - 2.0)),
            true,
            ground,
            cx,
        );
        return (grounds, std::mem::take(&mut b.out));
    }

    let edge = b.quad(-4.0, w + 4.0, (y(13.0), y(39.0)), (y(-1.0), y(21.0)));
    let band = [
        (edge.l.0, edge.l.1),
        (edge.r.0, edge.r.1),
        (edge.r.0, edge.r.2),
        (edge.l.0, edge.l.2),
    ];
    let whole = matches!(s.topic, Topic::Stopped | Topic::Ready) || s.topic == Topic::Think;
    if b.pull(dir, 5) {
        let lines = |p: &mut Pen| {
            let mut r = Rng::new(s.seed + 5);
            for i in 0..7 {
                let (u, len, th, speed) = (
                    r.next(),
                    (90.0 + r.next() * 200.0) * k,
                    (1.5 + r.next() * 4.0) * k,
                    (260.0 + r.next() * 300.0) * k,
                );
                let wide = w + 320.0 * k;
                let x = if m.open {
                    wide - (m.tick * speed + u * wide * 1.3) % (wide * 1.3)
                } else {
                    u * w
                };
                let y0 = y(4.0 + count(i) * 14.0);
                let at = |x: f32| y0 - x * (edge.l.1 - edge.r.1) / w;
                p.poly(
                    &[
                        (x, at(x)),
                        (x + len, at(x + len) - th),
                        (x + len, at(x + len) + th),
                    ],
                    if i % 3 == 0 { ww } else { yy },
                );
            }
        };
        b.still(1, |p| {
            full(p, ground);
            let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(w, foot));
            match s.topic {
                Topic::Ready => art::rays(p, (w * 0.5, foot), 16, w * 1.2, 0.1, ww),
                Topic::Think => p.dots(area, cell, 33.0, kk, |x, y| {
                    ((x - w * 0.55).hypot((y - foot * 0.4) * 2.0) - w * 0.28) / (w * 0.5)
                }),
                Topic::Stopped => p.dots(area, cell, 24.0, kk, |_, y| 0.8 - y / foot),
                Topic::Spawn | Topic::Edit => p.dots(area, cell, 38.0, kk, |x, y| {
                    (y / foot - 0.62) * 0.9 + (x / w - 0.75) * 0.8
                }),
                Topic::Tool => p.dots(area, cell, 24.0, ww, |x, y| 1.0 - (y / foot + x / w * 0.4)),
                _ => {}
            }
            if s.topic == Topic::Edit {
                let c = [
                    (-4.0, -4.0),
                    (w + 4.0, -4.0),
                    (w + 4.0, edge.r.1 + 1.0),
                    (-4.0, edge.l.1 + 1.0),
                ];
                p.poly(&c, ww);
            }
        });
        if s.topic == Topic::Run {
            if m.open {
                b.live(lines)
            } else {
                b.still(2, lines)
            }
            b.still(3, |p| {
                let c = [
                    (-4.0, edge.l.2 - 1.0),
                    (w + 4.0, edge.r.2 - 1.0),
                    (w + 4.0, foot + 4.0),
                    (-4.0, foot + 4.0),
                ];
                p.poly(&c, ground);
            });
        }
        if !whole {
            b.still(4, |p| p.poly(&band, band_ink));
        }
        match s.topic {
            Topic::Think => b.still(4, |p| {
                p.poly(
                    &[
                        (-4.0, y(26.0)),
                        (w + 4.0, y(6.0)),
                        (w + 4.0, y(82.0)),
                        (-4.0, y(90.0)),
                    ],
                    kk,
                );
            }),
            Topic::Stopped => b.still(4, |p| {
                let (a, c) = ((y(18.0), y(4.0)), (y(94.0), y(88.0)));
                p.poly(
                    &[
                        (-4.0, a.0 - 9.0 * t),
                        (w + 4.0, a.1 - 9.0 * t),
                        (w + 4.0, a.1),
                        (-4.0, a.0),
                    ],
                    yy,
                );
                let mut x = -10.0;
                while x < w + 20.0 {
                    let g = |x: f32| mix(a.0, a.1, x / w);
                    p.poly(
                        &[
                            (x, g(x)),
                            (x + 11.0 * k, g(x + 11.0 * k)),
                            (x + 20.0 * k, g(x + 20.0 * k) - 9.0 * t),
                            (x + 9.0 * k, g(x + 9.0 * k) - 9.0 * t),
                        ],
                        kk,
                    );
                    x += 22.0 * k;
                }
                p.poly(
                    &[(-4.0, a.0), (w + 4.0, a.1), (w + 4.0, c.1), (-4.0, c.0)],
                    kk,
                );
            }),
            _ => {}
        }
        b.still(5, |p| p.rect(-4.0, foot, w + 8.0, f.h - foot + 4.0, ww));
    }
    b.pulled();
    let grounds = std::mem::take(&mut b.out);
    let line = Print {
        lean: lean * 4.0 * k,
        ..Print::flat(on_band)
    };
    match s.topic {
        Topic::Think => {
            let q = b.quad(13.0 * k, end, (y(36.0), y(82.0)), (y(16.0), y(75.0)));
            let verb = if s.verb.is_empty() {
                "Thinking"
            } else {
                &s.verb
            };
            art::title(
                b,
                10,
                verb,
                q,
                1,
                0.1,
                &Print::flat(yy),
                Enter::Top,
                0.12,
                0.03,
            );
        }
        Topic::Stopped => {
            let q = b.quad(13.0 * k, end, (y(26.0), y(87.0)), (y(12.0), y(81.0)));
            art::title(
                b,
                10,
                "Stopped",
                q,
                1,
                0.1,
                &Print::flat(ww),
                Enter::Top,
                0.12,
                0.03,
            );
        }
        Topic::Ready => {
            let q = b.quad(
                15.0 * k,
                w - 18.0 * k,
                (y(22.0), y(86.0)),
                (y(9.0), y(82.0)),
            );
            let print = Print {
                edge: Some((7.0 * k, kk)),
                deep: Some(((4.0 * k, 5.0 * k), kk)),
                ..Print::flat(ww)
            };
            art::title(b, 10, "Ready", q, 1, 0.1, &print, Enter::Air, 0.12, 0.05);
        }
        Topic::Failed => {
            // What it was, small, and the rip across it.
            let q = b.quad(12.0 * k, end, (y(17.0), y(35.0)), (y(3.0), y(18.0)));
            art::title(b, 14, &s.title, q, 1, 0.4, &line, Enter::Left, 0.0, 0.01);
            let (a, z) = (b.slant(y(41.0), y(24.0)), b.slant(y(94.0), y(80.0)));
            let fine = 9.0 * k;
            let open = b.land(0.06, 0.3, 1.4);
            let half = (z.0 - a.0) / 2.0 * (1.0 - open);
            b.live(|p| {
                let mut top = rag((-4.0, a.0 + half), (w + 4.0, a.1 + half), 5.0 * k, 12, fine);
                let low = rag((w + 4.0, z.1 - half), (-4.0, z.0 - half), 5.0 * k, 23, fine);
                p.line(&low, false, 5.0 * k, kk);
                p.line(&top, false, 5.0 * k, kk);
                top.extend(low);
                p.poly(&top, ww);
            });
            let q = b.quad(14.0 * k, end, (y(50.0), y(88.0)), (y(34.0), y(77.0)));
            let words = if s.more.is_empty() { "Failed" } else { &s.more };
            art::title(
                b,
                10,
                words,
                q,
                1,
                0.1,
                &Print::flat(kk),
                Enter::Air,
                0.14,
                0.03,
            );
        }
        Topic::Prompt => {
            let q = b.quad(12.0 * k, end, (y(17.0), y(35.0)), (y(3.0), y(18.0)));
            art::title(
                b,
                10,
                "Asked",
                q.until(q.l.0 + 130.0 * k),
                1,
                0.1,
                &line,
                Enter::Left,
                0.06,
                0.02,
            );
            let q = b.quad(
                11.0 * k,
                w - 14.0 * k,
                (y(45.0), y(93.0)),
                (y(28.0), y(93.0)),
            );
            art::title(
                b,
                12,
                &letters::shorten(story.prompt.trim(), 70),
                q,
                if t > 1.3 { 3 } else { 2 },
                0.4,
                &Print::flat(yy),
                Enter::Air,
                0.14,
                0.012,
            );
        }
        _ => {
            let q = b.quad(12.0 * k, end, (y(17.0), y(35.0)), (y(3.0), y(18.0)));
            art::title(
                b,
                10,
                &s.verb,
                q,
                1,
                0.1,
                &line,
                if lean > 0.0 {
                    Enter::Right
                } else {
                    Enter::Left
                },
                0.06,
                0.02,
            );
            let q = b.quad(11.0 * k, end, (y(45.0), y(93.0)), (y(28.0), y(93.0)));
            let what = match s.topic {
                Topic::Spawn if !s.more.is_empty() => format!("{} + {}", s.title, s.more),
                Topic::Web => site(&s.title).to_owned(),
                _ => s.title.clone(),
            };
            art::title(
                b,
                12,
                &what,
                q,
                2,
                0.42,
                &Print {
                    lean: lean * 7.0 * k,
                    ..Print::flat(big)
                },
                if lean > 0.0 { Enter::Right } else { Enter::Air },
                0.14,
                0.022,
            );
        }
    }
    let room = Rect::from_min_max(pos2(w - side - 9.0 * k, 8.0), pos2(w - 10.0 * k, foot));
    if !helpers.is_empty() {
        faces(b, story, &helpers, m, room, false, ground, cx);
    } else if picture && s.topic != Topic::Think {
        icon(
            b,
            s,
            m,
            pos2(room.center().x, y(60.0)),
            0.5 * room.width(),
            ground,
        );
    } else if picture {
        // A small spiral that turns while it thinks.
        let c = pos2(room.center().x, y(48.0));
        let r = 25.0 * k;
        b.turned(30, m.tick * 0.8, (c.x, c.y), |p| {
            let pts: Vec<_> = (0..=60)
                .map(|i| {
                    let a = count(i) / 60.0 * std::f32::consts::TAU * 2.4;
                    let q = r * (0.08 + a / 15.1 * 0.92);
                    pos2(c.x + a.cos() * q, c.y + a.sin() * q)
                })
                .collect();
            p.curve(&crate::kit::Path::poly(&pts, false), 5.0 * k, ww);
        });
    }
    (grounds, std::mem::take(&mut b.out))
}

/// "mozilla.org" of "developer.mozilla.org" (the whole address is written below).
fn site(host: &str) -> &str {
    if host.contains(['/', ' ']) {
        return host;
    }
    let cuts: Vec<usize> = host.match_indices('.').map(|(i, _)| i).collect();
    let from = |n: usize| {
        cuts.len()
            .checked_sub(n)
            .and_then(|i| cuts.get(i))
            .map_or(host, |i| &host[i + 1..])
    };
    let two = from(2);
    // "co.uk" alone says nothing.
    if two.split('.').next().is_some_and(|l| l.len() <= 3) {
        from(3)
    } else {
        two
    }
}

/// An eye that reads or searches, or a wheel for tools.
fn icon(b: &mut Board, s: &Spec, m: &Moment, c: egui::Pos2, r: f32, ground: Color32) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let line = if ground == k { y } else { k };
    if s.topic == Topic::Tool {
        b.turned(
            30,
            if m.open { m.tick * 0.9 } else { 0.0 },
            (c.x, c.y),
            |p| {
                let n = 10;
                let teeth: Vec<P> = (0..n * 4)
                    .map(|j| {
                        let step = std::f32::consts::TAU / count(n * 4);
                        let a = (count(j) + if j % 4 < 2 { 0.12 } else { -0.12 }) * step;
                        let q = if j % 4 == 1 || j % 4 == 2 {
                            r * 0.95
                        } else {
                            r * 0.74
                        };
                        (c.x + a.cos() * q, c.y + a.sin() * q)
                    })
                    .collect();
                p.poly(&teeth, k);
                p.poly(&super::cut::disc((c.x, c.y), r * 0.4, 16), y);
                p.rect(c.x - r * 0.07, c.y - r * 0.42, r * 0.14, r * 0.84, k);
                p.rect(c.x - r * 0.42, c.y - r * 0.07, r * 0.84, r * 0.14, k);
            },
        );
        return;
    }
    let blink = ((m.tick % 4.3) - 4.1).abs() < 0.07;
    let open = if blink {
        0.12
    } else {
        b.land(0.1, 0.35, 1.6).max(0.05)
    };
    let look = if m.open { (m.tick * 3.6).sin() } else { 0.25 };
    b.live(|p| {
        let shape = |rx: f32, ry: f32| -> Vec<P> {
            (0..28)
                .map(|i| {
                    let a = count(i) / 28.0 * std::f32::consts::TAU;
                    let q = a.cos();
                    (
                        c.x + q * rx,
                        c.y + a.sin().signum() * (1.0 - q * q).max(0.0).powf(0.62) * ry * open,
                    )
                })
                .collect()
        };
        p.poly(&shape(r, r * 0.78), line);
        p.poly(&shape(r * 0.84, r * 0.6), w);
        if open > 0.5 {
            let x = c.x + look * r * 0.24;
            p.poly(&super::cut::disc((x, c.y), r * 0.48, 20), k);
            p.poly(&super::cut::disc((x, c.y), r * 0.4, 20), y);
            p.poly(&super::cut::disc((x, c.y), r * 0.26, 16), k);
            p.rect(x + r * 0.06, c.y - r * 0.2, r * 0.12, r * 0.11, w);
        }
    });
}

/// Helpers' faces, one above the other (or side by side), and how many more there are.
#[allow(clippy::too_many_arguments)]
fn faces(
    b: &mut Board,
    story: &Story,
    who: &[usize],
    m: &Moment,
    r: Rect,
    row: bool,
    ground: Color32,
    cx: &mut Cx,
) {
    let ink = b.ink;
    let n = who.len();
    if n == 0 {
        return;
    }
    let more = story.agents.len().saturating_sub(1 + n);
    let size = if row {
        r.height().min(r.width() / count(n))
    } else {
        (r.height() / count(n)).min(r.width() * 0.96)
    };
    for (j, i) in who.iter().enumerate() {
        let Some(a) = story.agents.get(*i) else {
            continue;
        };
        let c = if row {
            pos2(r.right() - size * (count(n - 1 - j) + 0.5), r.center().y)
        } else {
            pos2(
                r.center().x,
                r.center().y + (count(j) - count(n - 1) / 2.0) * size,
            )
        };
        cx.t01(a.on, 0.0, 0.5);
        let p0 = super::cut::land(b.slam, a.on, 0.1, 0.36, 1.6);
        let busy = !a.done() && story.mood == Mood::Working;
        let look = if busy {
            (m.tick * 2.2 + count(*i)).sin()
        } else {
            0.0
        };
        let k = size / 122.0 * (0.94 + (1.0 - p0) * 0.6);
        let rim = if ground == ink.w { ink.k } else { ink.w };
        let rim = if (i - 1) % 5 == 0 { rim } else { ink.k };
        let at = Affine::scale(k, k)
            .then(Affine::turn((0.06 - 0.12 * count(j)) * b.tilt))
            .then(Affine::shift(vec2(c.x + (1.0 - p0) * 200.0, c.y)));
        b.live(|p| {
            p.with(at, |p| {
                art::face(p, i - 1, ink.k, ink.y, ink.w, look, a.done(), Some(rim))
            });
        });
    }
    if more > 0 {
        let h = (size * 0.36).max(14.0);
        let t = format!("+{more}");
        let w = letters::units(&t) / 100.0 * h * 0.62 * 0.8 + h * 0.5;
        let hand = b.hand;
        let at = pos2(r.right() - w + 2.0, r.bottom() - h - 3.0);
        b.still(40, |p| {
            let c = [
                (at.x, at.y + 1.0),
                (at.x + w, at.y),
                (at.x + w - 1.0, at.y + h),
                (at.x + 1.0, at.y + h),
            ];
            p.line(&c, true, 3.0, ink.k);
            p.poly(&c, ink.y);
            p.word(
                &t,
                hand,
                &Quad::new(
                    (at.x + h * 0.24, at.y + h * 0.2, at.y + h * 0.82),
                    (at.x + w - h * 0.24, at.y + h * 0.2, at.y + h * 0.82),
                ),
                ink.k,
            );
        });
    }
}

/// What the command of this step printed; with no step, what the command that ended the task did.
fn printed(story: &Story, step: Option<usize>) -> Option<&crate::story::Term> {
    story.term.as_ref().filter(|t| {
        t.shown > 0
            && match step {
                Some(i) => t.step == i,
                None => t.ok == Some(false),
            }
    })
}

/// The lines under the poster: what is being typed or printed, the whole path, what was said.
#[allow(clippy::too_many_arguments)]
fn under_line(
    p: &Painter,
    r: Rect,
    s: &Spec,
    step: Option<usize>,
    say: Option<&str>,
    story: &Story,
    (ink, hand, pen): (super::cut::Inks, letters::Hand, Pen),
    cx: &mut Cx,
) {
    let k = (r.width() / 424.0).min(1.3);
    let size = (15.0 * k).max(12.0) * cx.small.min(1.15);
    let row = size * 1.36;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = (r.height() / row).floor().max(1.0) as usize;
    let first = Rect::from_min_size(
        r.min,
        vec2(r.width(), if rows > 1 { row } else { r.height() }),
    );
    let room = r.width() - if story.replay { 104.0 } else { 0.0 };
    let one = |t: &str, face, c: Color32| {
        let (t, sz) = text::fit(p, t, face, size, size * 0.86, room);
        text::put(p, first.left_center(), Align2::LEFT_CENTER, &t, face, sz, c);
    };
    let many = |t: &str| {
        let g = text::wrapped(p, t, BOLD, size * 1.06, 1.12, room, rows, ink.k);
        let y = if rows > 1 {
            r.top() + 3.0
        } else {
            r.center().y - g.size().y / 2.0
        };
        p.galley(pos2(r.left(), y), g, ink.k);
    };
    let the = step.and_then(|i| story.steps.get(i));
    if story.quiet && story.mood == Mood::Working {
        many("Quiet. Nothing new for a while.");
        return;
    }
    // What the agent said of a failure, and under it what the command printed.
    let failed = story.mood == Mood::Failed;
    let say = if failed { Some(&*story.reply) } else { say };
    if let Some(t) = say.filter(|t| !t.is_empty()) {
        if rows > 3
            && s.base == Topic::Run
            && let Some(term) = printed(story, if failed { None } else { step })
        {
            let g = text::wrapped(p, t, BOLD, size * 1.06, 1.12, room, rows - 2, ink.k);
            let h = g.size().y;
            p.galley(pos2(r.left(), r.top() + 3.0), g, ink.k);
            let top = r.top() + 3.0 + h + size * 0.4;
            let r = Rect::from_min_max(pos2(r.left() + size * 0.4, top), r.max);
            if r.height() > row {
                paste::show_term(p, r, term, (size, size), ink);
            }
        } else {
            many(t);
        }
        return;
    }
    match if s.topic == Topic::Failed {
        s.base
    } else {
        s.topic
    } {
        _ if story.mood == Mood::Failed => many(if story.reply.is_empty() {
            "It ended with an error."
        } else {
            &story.reply
        }),
        Topic::Edit => {
            let Some(c) = the
                .and_then(|t| story.code_of(t.agent))
                .filter(|c| the.is_some_and(|t| t.file.is_none() || t.file == c.file))
            else {
                one(the.map_or("", |t| &t.full), MONO, ink.k);
                return;
            };
            if rows > 2 {
                paste::show_code(p, r, c, size, ink, cx);
                return;
            }
            // The line being written; its end when it is long.
            let (head, _) = c.head();
            let t = c.shown(head).unwrap_or("").trim_start().replace('\t', "  ");
            let g = text::galley(p, &t, MONO, size, ink.k);
            let caret = if c.typing() { size * 0.7 } else { 0.0 };
            let over = (g.size().x + caret - room).max(0.0);
            let clip = p.with_clip_rect(
                Rect::from_min_size(r.min, vec2(room, r.height())).intersect(p.clip_rect()),
            );
            let at = pos2(r.left() - over, first.center().y - g.size().y / 2.0);
            let x = at.x + g.size().x;
            clip.galley(at, g, ink.k);
            if c.typing() {
                clip.rect_filled(
                    Rect::from_min_size(
                        pos2(x + 1.5, first.center().y - size * 0.58),
                        vec2(size * 0.6, size * 1.16),
                    ),
                    0.0,
                    ink.k,
                );
                cx.frame(Pace::Full);
            }
        }
        Topic::Run => {
            let Some(t) = story.term.as_ref().filter(|t| Some(t.step) == step) else {
                one(the.map_or("", |t| &t.full), MONO, ink.k);
                return;
            };
            if rows > 3 && t.shown == 0 {
                let took = the.map_or(0, |s| s.took_ms(story.now_ms));
                let took = crate::story::clock(took);
                let r = r.shrink2(vec2(0.0, 4.0));
                paste::waiting(p, pen, r, t, &took, size, hand, ink, cx.small);
                return;
            }
            if rows > 2 && t.shown > 0 {
                paste::show_term(p, r.shrink2(vec2(size * 0.4, 0.0)), t, (size, size), ink);
                return;
            }
            // Of a failure the line that says so, else the last one.
            let shown = t.lines.get(..t.shown.min(t.lines.len())).unwrap_or(&[]);
            let bad = shown
                .iter()
                .find(|l| crate::kit::code::verdict(l) == Some(false))
                .filter(|_| t.ok == Some(false));
            match bad.or(shown.iter().rev().find(|l| !l.trim().is_empty())) {
                Some(l) => one(l.trim(), MONO, ink.k),
                None if !t.why.is_empty() => many(&t.why),
                None => one(&t.cmd, MONO, ink.k),
            }
        }
        Topic::Spawn => many(
            the.and_then(|t| t.spawned)
                .and_then(|a| story.agents.get(a))
                .map_or("", |a| &a.task),
        ),
        Topic::Think => many(if s.title.is_empty() {
            story.prompt.lines().next().unwrap_or("")
        } else {
            &s.title
        }),
        Topic::Ready => many("Ask for something in the chat"),
        Topic::Prompt => many(&story.project),
        Topic::Stopped => {
            let n = story.totals.steps;
            many(&format!(
                "After {} and {n} step{}",
                clock_of(story),
                if n == 1 { "" } else { "s" }
            ));
        }
        Topic::Search => {
            let t = the.filter(|t| !t.result.is_empty() && t.ok == Some(true));
            one(
                &t.map_or_else(
                    || the.map_or(String::new(), |t| t.full.clone()),
                    |t| format!("{} for {}", t.result, t.target),
                ),
                BOLD,
                ink.k,
            );
        }
        _ => {
            let t = the.map_or("", |t| &t.full);
            let (t, sz) = paste::squeeze(p, t, MONO, size, size * 0.86, room);
            text::put(
                p,
                first.left_center(),
                Align2::LEFT_CENTER,
                &t,
                MONO,
                sz,
                ink.k,
            );
        }
    }
}

fn done(b: &mut Board, f: &Form, _: &Story, m: &Moment) -> (Vec<Arc<Mesh>>, Vec<Arc<Mesh>>) {
    let (k, y, w) = (b.ink.k, b.ink.y, b.ink.w);
    let cut = f.w * 0.568;
    if b.pull(Pull::Up, 7) {
        b.still(1, |p| {
            p.rect(-4.0, -4.0, f.w + 8.0, f.h + 8.0, y);
            art::rays(p, (cut * 0.5, f.end * 0.5), 18, f.w, 0.0, w);
            let e = rag((cut + 3.0, -4.0), (cut - 3.0, f.h + 4.0), 3.0 * f.k, 9, 7.0);
            let mut s = e;
            s.extend([(f.w + 4.0, f.h + 4.0), (f.w + 4.0, -4.0)]);
            p.poly(&s, w);
        });
    }
    b.pulled();
    let grounds = std::mem::take(&mut b.out);
    let e = if f.slim { 0.5 } else { 1.0 } * f.k;
    let (a, z) = if f.slim {
        (13.0, f.end - 10.0)
    } else {
        (21.0 * f.k, f.end - 17.0 * f.k)
    };
    let hit = if m.won < 0.5 && b.slam == Slam::Hard {
        (m.won * 34.0).sin() * (-m.won * 9.0).exp() * 0.05 * (z - a)
    } else {
        0.0
    };
    let q = b.quad(
        16.0 * f.k,
        cut - 14.0 * e,
        (a + 6.0 * e + hit, z),
        (a - 11.0 * e + hit, z),
    );
    let print = Print {
        edge: Some((7.5 * e, k)),
        deep: Some(((4.5 * e, 6.0 * e), k)),
        loose: 0.05,
        ..Print::flat(y)
    };
    b.word(10, "DONE!", &q, &print, Enter::Air, 0.12, 0.06);
    (grounds, std::mem::take(&mut b.out))
}

/// What came of it, beside the big word.
fn totals(p: &Painter, b: &Board, f: &Form, story: &Story, small: f32) {
    let ink = b.ink;
    let t = &story.totals;
    let k = f.k;
    let left = f.w * 0.568 + 14.0 * k;
    let right = f.w - 16.0 * k;
    let s = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut lines: Vec<String> = Vec::new();
    let changed = t.add + t.del > 0;
    let big = if changed {
        crate::story::plus_minus(t.add, t.del)
    } else {
        clock_of(story)
    };
    if changed {
        lines.push("lines added and removed".to_owned());
    } else {
        lines.push("from start to end".to_owned());
    }
    match t.tests {
        Some(r) if r.failed > 0 => lines.push(s(r.failed as usize, "test failed", "tests failed")),
        Some(r) if r.passed > 0 => lines.push(s(r.passed as usize, "test passed", "tests passed")),
        _ if t.files > 0 => lines.push(s(t.files, "file changed", "files changed")),
        _ if t.steps > 0 => lines.push(s(t.steps, "step", "steps")),
        _ => {}
    }
    let size = (18.5 * k).max(12.0) * small.min(1.12);
    let lead = size * 1.22;
    let room = f.end - 12.0;
    let own = letters::units(&big) / 100.0;
    // Its last words, as many as there is room for.
    let said = story.reply.trim();
    let last = |rows: usize| {
        text::wrapped(
            p,
            said,
            BOLD,
            (size * 0.9).max(12.0),
            1.1,
            right - left,
            rows,
            ink.k,
        )
    };
    let last_h = if f.slim || said.is_empty() {
        0.0
    } else {
        last(20).size().y + 8.0 * k
    };
    let (mut y, tall) = if f.slim {
        lines.truncate(1);
        let tall = (room - lead - 10.0).clamp(12.0, 40.0);
        (9.0, tall)
    } else {
        let tall =
            ((right - left) / own / 0.62).min(46.0 * k * (f.end / 132.0 / k).clamp(1.0, 1.5));
        let need = tall + lead * count(lines.len()) + 8.0 * k;
        // Words that do not get even two lines are left out.
        let last_h = if room - need < size * 2.4 {
            0.0
        } else {
            last_h
        };
        (((room - need - last_h) / 2.0).max(4.0 * k) + 6.0, tall)
    };
    let wide = (own * tall * 0.62).min(right - left);
    let mut pen = b.pen();
    pen.word(
        &big,
        b.hand,
        &Quad::new((left, y, y + tall), (left + wide, y - 1.5, y + tall)),
        ink.k,
    );
    p.add(Shape::Mesh(pen.done()));
    y += tall + if f.slim { 3.0 } else { 8.0 * k };
    let replay = if story.replay && f.slim { 100.0 } else { 0.0 };
    for l in &lines {
        text::put_fit(
            p,
            b.point((left, y)),
            Align2::LEFT_TOP,
            l,
            BOLD,
            size,
            11.0,
            right - left - replay,
            ink.k,
        );
        y += lead;
    }
    let rest = f.end - 8.0 - y;
    if last_h > 0.0 && rest > size * 2.2 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rows = (rest / ((size * 0.9).max(12.0) * 1.1)).floor() as usize;
        p.galley(b.point((left, y + 5.0 * k)), last(rows), ink.k);
    }
}

/// The agent needs the user: the whole strip turns red.
#[allow(clippy::too_many_lines)]
fn red(ui: &mut Ui, p: &Painter, b: &mut Board, f: &Form, n: &crate::story::Needs, cx: &mut Cx) {
    let ink = b.ink;
    let (k, w, e) = (f.k, f.w, f.end);
    let age = b.age;
    if b.go(0.12, 0.26) < 1.0 {
        for i in 0..3 {
            let q = b.go(count(i) * 0.06, 0.26);
            if age <= count(i) * 0.06 {
                continue;
            }
            let dx = (1.0 - q) * w * if i % 2 == 1 { 1.1 } else { -1.1 };
            let (y0, st) = (e / 2.6 * count(i) - 0.1 * e, e / 2.6);
            b.live(|p| {
                p.poly(
                    &[
                        (-10.0 + dx, y0 + 6.0),
                        (w + 10.0 + dx, y0 - 8.0),
                        (w + 10.0 + dx, y0 + st * 1.4),
                        (-10.0 + dx, y0 + st * 1.4 + 14.0),
                    ],
                    ink.r,
                )
            });
        }
    } else {
        b.still(1, |p| p.rect(-4.0, -4.0, w + 8.0, f.h + 8.0, ink.r));
    }
    let mut knock = 0.0;
    if b.slam != Slam::Off && age < 2.9 {
        cx.frame(Pace::Full);
        if age > 1.0 {
            let q = (age - 1.0) % 0.95;
            let one = |q: f32| {
                if q > 0.0 {
                    (-q * 13.0).exp() * (q * 60.0).sin()
                } else {
                    0.0
                }
            };
            knock = one(q) + one(q - 0.19);
        }
    }
    // The small forms have one line for it: what is left out must show.
    let mut lines = n.what.trim().lines();
    let mut what = lines.next().unwrap_or("").trim().to_owned();
    if lines.next().is_some() {
        what.push('\u{2026}');
    }
    if what.is_empty() {
        what.clone_from(&n.ask);
    }
    let what = what.as_str();
    let face = if n.what.trim().is_empty() || !n.permission {
        BOLD
    } else {
        MONO_BOLD
    };
    let print = |z: f32| Print {
        edge: Some((4.6 * z, ink.w)),
        deep: Some(((3.0 * z, 3.6 * z), ink.k)),
        ..Print::flat(ink.k)
    };
    let hand = b.hand;
    let push = |b: &mut Board, from: usize| {
        if knock == 0.0 {
            return;
        }
        let c = b.point((w / 2.0, e * 0.3));
        for m in &mut b.out[from..] {
            let mut q = (**m).clone();
            for v in &mut q.vertices {
                v.pos = c + (v.pos - c) * (1.0 + knock * 0.03);
            }
            *m = Arc::new(q);
        }
    };
    let place = if f.slim {
        let bw = (w * 0.36).clamp(108.0, 190.0);
        let end = w - bw - 24.0;
        let size = 12.0_f32.max(12.5 * k) * cx.small.min(1.1);
        let word = (e - 11.0 - size * 1.35 - 11.0).max(13.0);
        let q = Quad::new(
            (14.0, 13.0, 13.0 + word),
            ((end - 6.0).min(14.0 + word * 9.0), 11.0, 12.0 + word),
        );
        let from = b.out.len();
        b.word(10, "NEEDS YOU", &q, &print(0.62), Enter::Air, 0.16, 0.03);
        push(b, from);
        paint(p, &b.out);
        b.out.clear();
        // The question beside the two words, what it is about under them.
        let x = q.r.0 + 12.0;
        if end - x > 60.0 && what != n.ask {
            let at = b.point((x, 13.0 + word * 0.5));
            text::put_fit(
                p,
                at,
                Align2::LEFT_CENTER,
                &n.ask,
                BOLD,
                size * 1.08,
                11.0,
                end - x,
                ink.k,
            );
        }
        let y = 13.0 + word + 6.0 + size * 0.62;
        let slip = Rect::from_min_max(pos2(11.0, y - size * 0.72), pos2(end, y + size * 0.72));
        b.live(|p| {
            let (l, r, t, e) = (slip.left(), slip.right(), slip.top(), slip.bottom());
            p.poly(&[(l, t + 1.0), (r, t), (r - 2.0, e), (l + 1.0, e)], ink.w);
        });
        paint(p, &b.out);
        b.out.clear();
        let room = slip.width() - 12.0;
        let o = b.point((slip.left() + 6.0, y));
        let used = paste::line(
            p,
            o,
            Align2::LEFT_CENTER,
            what,
            face,
            size,
            11.0,
            room,
            ink.k,
        );
        let left = room - used.width() - size * 0.9;
        if !n.why.is_empty() && left > 70.0 {
            text::put_fit(
                p,
                o + vec2(room - left, 0.0),
                Align2::LEFT_CENTER,
                &n.why,
                BOLD,
                size,
                11.0,
                left,
                ink.k,
            );
        }
        Rect::from_min_max(pos2(w - bw - 14.0, 11.0), pos2(w - 17.0, e - 11.0))
    } else {
        // High enough for all of a long command; else two lines. The giant words give way to it.
        let wide = w - 32.0 * k;
        let fit = |t: f32| {
            let least = 40.0_f32.max(e * 0.16);
            let most = vec2(wide, e - 13.0 * k - 49.0 * t - 9.0 * k - least);
            wall::Ask::fit(p, n, most, 0.42 * k, cx.small, ink.k)
        };
        let mut t = e / 132.0;
        let mut full = (e > 165.0).then(|| fit(t));
        for part in [0.8, 0.62, 0.5] {
            if full.as_ref().is_none_or(|f| !f.what.elided) {
                break;
            }
            t = e / 132.0 * part;
            full = Some(fit(t));
        }
        let q = b.quad(
            14.0 * k,
            w - 16.0 * k,
            (18.0 * t, 44.0 * t),
            (10.0 * t, 41.0 * t),
        );
        let from = b.out.len();
        b.word(10, "NEEDS YOU", &q, &print(k), Enter::Air, 0.16, 0.035);
        push(b, from);
        let shift = (1.0 - b.go(0.34, 0.32)) * -w;
        let a = 49.0 * t;
        let size = (16.0 * k).max(12.0) * cx.small.min(1.15);
        let z = a + full.as_ref().map_or(size * 2.5, |f| {
            f.h.max((e * 0.3).min(e - 13.0 * k - a - e * 0.24))
        });
        b.moved(30, (shift, 0.0), |p| {
            let c = [
                (13.0 * k, a + 1.0),
                (w - 19.0 * k, a),
                (w - 21.0 * k, z),
                (11.0 * k, z + 1.0),
            ];
            p.slab(&c, (3.0 * k, 3.0 * k), ink.w, ink.k);
        });
        paint(p, &b.out);
        b.out.clear();
        if let Some(full) = full {
            let at = b.point((12.0 * k + shift, a));
            full.draw(p, Rect::from_min_size(at, vec2(wide, z - a)), ink);
        } else {
            let room = w - 52.0 * k;
            let o = b.point((23.0 * k + shift, (a + z) / 2.0));
            let up = vec2(0.0, size * 0.56);
            let under = if n.why.is_empty() || what == n.ask {
                n.why.clone()
            } else {
                format!("{} {}", n.ask, n.why)
            };
            let under = if n.why.is_empty() && what != n.ask {
                n.ask.clone()
            } else {
                under
            };
            let up = if under.is_empty() { vec2(0.0, 0.0) } else { up };
            paste::line(
                p,
                o - up,
                Align2::LEFT_CENTER,
                what,
                face,
                size,
                12.0,
                room,
                ink.k,
            );
            let least = (size * 0.86).max(11.0);
            text::put_fit(
                p,
                o + up,
                Align2::LEFT_CENTER,
                &under,
                BOLD,
                size * 0.95,
                least,
                room,
                ink.k,
            );
        }
        Rect::from_min_max(
            pos2(14.0 * k, z + 9.0 * k),
            pos2(w - 21.0 * k, e - 13.0 * k),
        )
    };
    let on = place.translate(b.point((0.0, 0.0)).to_vec2());
    let h = hit(ui, on.expand(3.0), "open chat", "Open chat");
    let (over, down) = (h.hovered(), h.is_pointer_button_down_on());
    if over {
        ui.set_cursor_icon(CursorIcon::PointingHand);
    }
    let up = (1.0 - b.land(0.42, 0.3, 1.5)) * (e * 0.6);
    b.live(|pen| {
        pen.with(Affine::shift(vec2(0.0, up)), |pen| {
            let by = if down { 1.0 } else { 3.5 * k.min(1.2) };
            let d = if down {
                2.0
            } else if over {
                -1.0
            } else {
                0.0
            };
            let r = place.translate(vec2(d, d));
            pen.slab(
                &[
                    (r.left(), r.top() + 1.5),
                    (r.right(), r.top()),
                    (r.right() - 3.0, r.bottom()),
                    (r.left() + 1.5, r.bottom()),
                ],
                (by, by),
                ink.k,
                ink.w,
            );
            let tall = r.height() * 0.62;
            let words = "OPEN CHAT";
            let wide = (letters::units(words) / 100.0 * tall * 1.5).min(r.width() - 16.0);
            // Thin letters are hard to read: rather lower than narrow.
            let tall = tall.min(wide / (letters::units(words) / 100.0) / 0.62);
            let (x, y) = (r.center().x - wide / 2.0 - 1.0, r.center().y - tall / 2.0);
            pen.word(
                words,
                hand,
                &Quad::new((x, y + 1.0, y + tall), (x + wide, y, y + tall)),
                ink.w,
            );
        });
    });
    paint(p, &b.out);
    b.out.clear();
    if h.clicked() {
        cx.act(LookAction::OpenChat);
    }
}

/// A tab for every step, hanging from under the paper. When there are too many, the oldest lie in
/// a pile at the left.
fn tabs(ui: &mut Ui, p: &Painter, set: &Setup, dots: &Dots, rect: Rect, f: &Form, cx: &mut Cx) {
    let story = cx.story;
    let ink = set.ink;
    let k = f.k;
    let n = story.steps.len() + story.ahead.len();
    if n == 0 {
        return;
    }
    let (x0, x1) = (rect.left() + 9.0 * k, rect.right() - 10.0 * k);
    let least = 11.0 * k;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fit = ((x1 - x0) / least).floor().max(1.0) as usize;
    let pile = if n > fit { 34.0 * k } else { 0.0 };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let shown = if n > fit {
        (((x1 - x0 - pile) / least).floor().max(1.0)) as usize
    } else {
        n
    };
    let first = n - shown;
    let tw = ((x1 - x0 - pile) / count(shown)).min(22.0 * k);
    let get = |i: usize| {
        story
            .steps
            .get(i)
            .or_else(|| story.ahead.get(i.saturating_sub(story.steps.len())))
    };
    let start = |i: usize| get(i).map_or(story.axis.span().1, |s| s.start_ms);

    let zone = Rect::from_min_max(pos2(x0, rect.top() + f.end - 2.0), pos2(x1, rect.bottom()));
    let r = crate::kit::drag(ui, zone, "timeline", "Timeline");
    if (r.dragged() || r.clicked())
        && let Some(at) = r.interact_pointer_pos()
    {
        let x = at.x - x0;
        let pos = if x < pile {
            story.axis.pos(start(first)) * (x / pile).max(0.0)
        } else {
            let q = (x - pile) / tw;
            if q >= count(shown) {
                1.0
            } else {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let i = first + q as usize;
                let (a, b) = (start(i), start(i + 1));
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss
                )]
                let ms = a + (b.saturating_sub(a) as f32 * q.fract()) as u64;
                story.axis.pos(ms)
            }
        };
        cx.scrub(pos);
    }
    if r.hovered() || r.dragged() {
        ui.set_cursor_icon(if r.dragged() {
            CursorIcon::Grabbing
        } else {
            CursorIcon::Grab
        });
    }

    let mut pen = Pen::new(dots, false, Affine::ID, set.ppp);
    let top = rect.top() + f.end - 6.0;
    let low = top + 6.0 + 10.0 * k;
    let line = 2.6;
    let mut tab =
        |x: f32, w: f32, low: f32, paper: Color32, fill: f32, turn: f32, edge: Color32| {
            let c = [(x, top), (x + w, top), (x + w, low), (x, low)];
            let m = Affine::turn(turn).about(pos2(x + w / 2.0, top));
            pen.with(m, |p| {
                p.line(&c, true, line, edge);
                p.poly(&c, paper);
                if fill > 0.0 {
                    p.rect(x, top, w * fill, low - top, ink.k);
                }
            });
        };
    if pile > 0.0 {
        for i in (0..5).rev() {
            tab(
                x0 + count(i) * 3.4 * k,
                pile - 20.0 * k,
                low + (count(i) - 4.0) * 0.8 * k,
                if i % 2 == 0 { ink.w } else { ink.y },
                0.0,
                0.0,
                ink.k,
            );
        }
    }
    let last = story.steps.len().saturating_sub(1);
    for i in first..n {
        let Some(s) = get(i) else { continue };
        let x = x0 + pile + tw * count(i - first);
        let ahead = i >= story.steps.len();
        let paper = if s.agent == 0 { ink.w } else { ink.y };
        let gap = (tw * 0.12).max(1.5);
        if ahead {
            tab(
                x,
                tw - gap,
                low - 3.0 * k,
                fade(blend(ink.k, paper, 0.45), 0.55),
                0.0,
                0.0,
                fade(ink.k, 0.5),
            );
            continue;
        }
        let now = i == last;
        let drop = if now { 3.5 * k } else { 0.0 }
            - (1.0 - super::cut::land(set.slam, s.on, 0.0, 0.25, 1.4)) * 14.0 * k;
        cx.t01(s.on, 0.0, 0.3);
        let open = s.open();
        let turn = if s.failed() { 0.3 } else { 0.0 };
        // While it waits for the user nothing is getting done.
        let fill = if open && story.mood == Mood::Needs {
            0.0
        } else if open {
            s.progress()
        } else if now && story.replay {
            1.0
        } else {
            0.0
        };
        tab(
            x,
            tw - gap,
            low + drop,
            if open { ink.y } else { paper },
            fill,
            turn,
            ink.k,
        );
    }
    p.add(Shape::Mesh(pen.done()));
}
