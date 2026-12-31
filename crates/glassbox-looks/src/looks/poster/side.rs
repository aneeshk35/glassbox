//! The torn edge at the right: a ticket stub for every step, a hand that points at the moment on
//! show (drag it to look back), and the key.

use std::sync::Arc;

use egui::{Align2, Color32, CursorIcon, Mesh, Painter, Rect, Shape, Ui, pos2, vec2};

use super::art;
use super::cut::{Dots, Inks, P, Pen, Setup, append, cut_convex, land, rag};
use super::letters::{BLACK, Hand, count};
use super::paste::{self, BOLD};
use crate::host::{Cx, LookAction, clock_of};
use crate::kit::ease::Glide;
use crate::kit::{Affine, Path, fade, hit, mix, text};
use crate::story::{Kind, Mood, Step, Story};

/// The mockup's units at the size of its stubs' text.
const SLOT: f32 = 41.0;
const TOP: f32 = 20.0;
/// Room for the pile of older stubs.
const PILE: f32 = 72.0;
/// The column's width: from the torn edge to the window's.
pub const WIDE: f32 = 362.0;

/// A stub ready to print (its words do not change while the step does not).
#[derive(Clone, Default)]
struct Row {
    word: String,
    target: String,
    size: f32,
    result: String,
    result_w: f32,
}

#[derive(Default)]
pub struct Side {
    first: Glide,
    /// The user scrolled here.
    manual: Option<f32>,
    /// The rows stand still while the hand is dragged.
    held: Option<f32>,
    hand: Glide,
    wall: Option<(u64, Arc<Mesh>)>,
    stubs: Option<(u64, Arc<Mesh>)>,
    rows: Vec<Row>,
    rows_for: u64,
    task: u64,
}

/// What one frame of the column needs to know.
pub struct Look<'a> {
    pub setup: Setup,
    pub dots: &'a Dots,
    /// Where the column begins and the whole window.
    pub x: f32,
    pub rect: Rect,
    /// Points per mockup unit here.
    pub k: f32,
    /// The whole window is red.
    pub alarm: bool,
    /// Changes when anything about the setup does.
    pub stamp: u64,
}

/// A stub's word.
fn word(s: &Step, story: &Story, i: usize) -> &'static str {
    if story.mood == Mood::Needs && story.needs.as_ref().is_some_and(|n| n.step == Some(i)) {
        return "ASK";
    }
    match s.kind {
        Kind::Prompt => "ASKED",
        Kind::Think => "THINK",
        Kind::Read => "READ",
        Kind::Search => "FIND",
        Kind::Web => "WEB",
        Kind::Spawn => "START",
        Kind::Edit => "EDIT",
        Kind::Run => "RUN",
        Kind::Tool => "USE",
        Kind::Reply if story.mood == Mood::Done => "DONE",
        Kind::Reply => "SAID",
    }
}

fn result(s: &Step) -> String {
    if s.open() || !s.kind.is_work() {
        return String::new();
    }
    if s.kind == Kind::Edit && s.ok == Some(true) {
        return paste::change(s.add, s.del);
    }
    if s.result.is_empty() {
        return match s.kind {
            Kind::Read | Kind::Web => "read",
            Kind::Spawn => "started",
            _ => "done",
        }
        .to_owned();
    }
    s.result.clone()
}

impl Side {
    #[allow(clippy::too_many_lines)]
    pub fn show(&mut self, ui: &mut Ui, l: &Look, cx: &mut Cx) {
        let story = cx.story;
        let p = ui.painter().clone();
        let k = l.k;
        let ink = l.setup.ink;
        let slab = if l.alarm { ink.r } else { ink.k };
        let (rect, x0) = (l.rect, l.x);
        let right = rect.right();
        let sx = x0 + 62.0 * k;

        // The foot: the way back to now, or the key.
        let foot = if story.replay {
            74.0 * k
        } else if cx.legend {
            86.0 * k
        } else {
            8.0 * k
        };
        self.wall(&p, l, slab, sx, foot);
        let (ya, yb) = (rect.top() + TOP * k, rect.bottom() - foot);
        let n = story.steps.len() + story.ahead.len();
        let slot = SLOT * k;
        let pile = PILE * k;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let full = (((yb - ya) / slot).floor().max(1.0)) as usize;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let cap = (((yb - ya - pile) / slot).floor().max(1.0)) as usize;
        let most = if n > full { count(n - cap) } else { 0.0 };
        if self.task != story.task_id {
            self.task = story.task_id;
            self.manual = None;
            self.held = None;
        }
        // Follow the newest stub, or keep the one on show in sight.
        let last = story.steps.len().saturating_sub(1);
        let follow = if story.replay {
            let now = self.first.get();
            count(last)
                .min(now + count(cap) - 3.0)
                .max(0.0)
                .min((count(last) - 1.0).max(0.0))
                .max(now.min(count(last) - 1.0))
                .max(count(last) - count(cap) + 3.0)
        } else {
            most
        };
        let area = Rect::from_min_max(pos2(x0, rect.top()), rect.max);
        let over = ui.rect_contains_pointer(area);
        if over && most > 0.0 {
            let d = ui.input(|i| i.smooth_scroll_delta().y);
            if d != 0.0 {
                let to = self.manual.unwrap_or(self.first.get()) - d / slot;
                self.manual = (to < most - 0.5).then_some(to.max(0.0));
            }
        }
        let want = self.held.or(self.manual).unwrap_or(follow).clamp(0.0, most);
        let first = self.first.to(cx, want, 0.045, 0.01).clamp(0.0, most);
        let base = ya + pile * first.min(1.0);
        let at_row = |i: f32| base + (i - first) * slot;
        // Rows under the pile are those above this one.
        let low_pile = first < most - 0.05;

        // Dragging: a place in the list is a moment. The key and the button below are free.
        let start = |i: usize| -> u64 {
            let steps = &story.steps;
            steps
                .get(i)
                .or_else(|| story.ahead.get(i - steps.len().min(i)))
                .map_or(story.axis.span().1, |s| s.start_ms)
        };
        // All of the hand can be taken, also where it reaches over the poster.
        let rail = Rect::from_min_max(pos2(x0 - reach(story, k), rect.top()), pos2(right, yb));
        let r = crate::kit::drag(ui, rail, "timeline", "Timeline");
        if r.drag_started() {
            self.held = Some(first);
        }
        if (r.dragged() || r.clicked())
            && n > 0
            && let Some(at) = r.interact_pointer_pos()
        {
            let q = first + (at.y - base) / slot;
            let pos = if at.y < base && first > 0.0 {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let edge = story.axis.pos(start(first.ceil() as usize));
                edge * ((at.y - ya) / (base - ya).max(1.0)).clamp(0.0, 1.0)
            } else if q >= count(n) {
                1.0
            } else {
                let q = q.max(0.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let i = q as usize;
                let (a, b) = (start(i), start(i + 1));
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss
                )]
                let ms = a + (b.saturating_sub(a) as f32 * q.fract()) as u64;
                story.axis.pos(ms)
            };
            cx.scrub(pos);
        }
        if r.drag_stopped()
            || (self.held.is_some() && !r.is_pointer_button_down_on() && !r.dragged())
        {
            self.held = None;
        }

        // The stubs.
        self.lay(l, story, k, cx.small);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let from = first.floor().max(0.0) as usize;
        let list = Rect::from_min_max(
            pos2(x0, rect.top()),
            pos2(right, if n > full { yb } else { rect.bottom() }),
        );
        let lp = p.with_clip_rect(list);
        let mut moving = false;
        let mut shift = Vec::new();
        for i in from..n.min(from + full + 2) {
            let s = story.steps.get(i);
            let t = s.map_or(1.0, |s| cx.t01(s.on, 0.0, 0.32));
            let off = 1.0 - s.map_or(1.0, |s| land(l.setup.slam, s.on, 0.0, 0.3, 1.5));
            moving |= t < 1.0;
            shift.push(off * 330.0 * k);
        }
        let stamp = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (
                l.stamp,
                story.rev,
                first.to_bits(),
                l.alarm,
                right.to_bits(),
                yb.to_bits(),
                story.replay,
            )
                .hash(&mut h);
            h.finish()
        };
        if moving || self.stubs.as_ref().is_none_or(|(s, _)| *s != stamp) {
            let mut pen = Pen::new(l.dots, false, Affine::ID, l.setup.ppp);
            for (j, off) in shift.iter().enumerate() {
                let i = from + j;
                let y = at_row(count(i));
                if y > list.bottom() || y + slot < base - 1.0 {
                    continue;
                }
                self.stub(&mut pen, story, i, sx + off, y, right, k, l, slab);
            }
            if first > 0.0 {
                stack(&mut pen, (sx, right), (ya, base), first, k, ink, slab);
            }
            let m = pen.done();
            self.stubs = Some((if moving { stamp ^ 1 } else { stamp }, m));
        }
        if let Some((_, m)) = &self.stubs {
            lp.add(Shape::Mesh(m.clone()));
        }
        for (j, off) in shift.iter().enumerate() {
            let i = from + j;
            let y = at_row(count(i));
            if y > list.bottom() - slot * 0.3 || y + slot * 0.3 < base {
                continue;
            }
            self.words(&lp, story, i, sx + off, *off, y, right, k, ink, cx);
            let row =
                Rect::from_min_max(pos2(sx, y.max(ya)), pos2(right, (y + slot * 0.9).min(yb)));
            if row.height() > slot * 0.4 {
                let s = story
                    .steps
                    .get(i)
                    .or_else(|| story.ahead.get(i.saturating_sub(story.steps.len())));
                if let Some(s) = s {
                    let label = format!("{} {}", s.verb, s.full);
                    if hit(ui, row, ("stub", s.seq), label.trim()).clicked() {
                        if i < story.steps.len() {
                            cx.seek_step(i);
                        } else {
                            cx.act(LookAction::Seek(s.end_ms.unwrap_or(s.start_ms)));
                        }
                    }
                }
            }
        }
        let small = (16.5 * k).max(11.5 * cx.small);
        if first > 0.0 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let older = first.round().max(1.0) as usize;
            let t = format!("{older} earlier step{}", if older == 1 { "" } else { "s" });
            let c = pos2(sx + 16.0 * k, base - 22.0 * k);
            if first > 0.6 {
                paste::line(
                    &lp,
                    c,
                    Align2::LEFT_CENTER,
                    &t,
                    BLACK,
                    19.0 * k,
                    small,
                    right - c.x - 8.0,
                    ink.k,
                );
            }
            let r = Rect::from_min_max(pos2(sx, ya), pos2(right, base - 3.0 * k));
            if r.height() > 8.0 && hit(ui, r, "older", "Show earlier steps").clicked() {
                self.manual = Some((first - count(cap) + 1.0).max(0.0));
            }
        }
        if low_pile && most > 0.0 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let more = (most - first).ceil() as usize;
            let r = Rect::from_min_max(pos2(sx - 6.0 * k, yb - 36.0 * k), pos2(right, yb));
            let mut pen = Pen::new(l.dots, false, Affine::ID, l.setup.ppp);
            let e = rag(
                (r.left(), r.bottom()),
                (r.left(), r.top()),
                3.0 * k,
                5,
                5.0 * k,
            );
            let mut s = e.clone();
            s.extend([(right, r.top()), (right, r.bottom())]);
            pen.poly(
                &s.iter()
                    .map(|q| (q.0 - 2.0, q.1 - 5.0 * k))
                    .collect::<Vec<_>>(),
                slab,
            );
            pen.poly(&s, ink.y);
            lp.add(Shape::Mesh(pen.done()));
            let t = format!("{more} more below");
            paste::line(
                &lp,
                pos2(sx + 16.0 * k, r.center().y),
                Align2::LEFT_CENTER,
                &t,
                BLACK,
                19.0 * k,
                small,
                right - sx - 20.0,
                ink.k,
            );
            if hit(ui, r, "newer", "Show the latest steps").clicked() {
                self.manual = None;
            }
        }

        // The hand.
        if n > 0 {
            let y = if story.replay {
                let (a, b) = (start(last), start(last + 1));
                #[allow(clippy::cast_precision_loss)]
                let f = story.now_ms.saturating_sub(a) as f32 / b.saturating_sub(a).max(1) as f32;
                let q = count(last) + f.clamp(0.0, 0.98);
                if q < first {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let edge = story.axis.pos(start(first.ceil() as usize)).max(1.0e-4);
                    mix(ya, base, (story.cursor() / edge).clamp(0.0, 1.0))
                } else {
                    at_row(q)
                }
            } else {
                at_row(count(last) + 0.43)
            };
            let y = y.clamp(ya, yb - 6.0 * k);
            let y = if self.held.is_some() || r.dragged() {
                self.hand.put(y);
                y
            } else {
                self.hand.to(cx, y, 0.05, 0.3)
            };
            hand(&p, l, pos2(x0 - 51.0 * k, y), k, &clock_at(story));
            if r.hovered() || r.dragged() {
                ui.set_cursor_icon(if r.dragged() {
                    CursorIcon::Grabbing
                } else {
                    CursorIcon::Grab
                });
            }
        }
        self.foot(ui, &p, l, sx, rect.bottom() - foot, cx);
    }

    /// The black wall behind the stubs, with the app's name on it: it gets pasted over step by
    /// step.
    fn wall(&mut self, p: &Painter, l: &Look, slab: Color32, sx: f32, foot: f32) {
        let stamp = l.stamp
            ^ (u64::from(foot.to_bits()) << 8)
            ^ u64::from(l.alarm)
            ^ (u64::from(l.rect.height().to_bits()) << 20);
        if self.wall.as_ref().is_none_or(|(s, _)| *s != stamp) {
            let (k, r, ink) = (l.k, l.rect, l.setup.ink);
            let mut pen = Pen::new(l.dots, l.setup.print_dots, Affine::ID, l.setup.ppp);
            let step = 8.0_f32.max(4.0 / k) * k;
            // The rail leans a little, like any strip torn by hand.
            let a = rag(
                (l.x + 14.0 * k, r.top() - 10.0),
                (l.x - 20.0 * k * l.setup.tilt.max(0.3), r.bottom() + 10.0),
                9.0 * k,
                41,
                step,
            );
            let b: Vec<P> = a
                .iter()
                .enumerate()
                .map(|(i, q)| (q.0 + (7.0 + count(i * 7919 % 9)) * k, q.1))
                .collect();
            let shape = |edge: &[P]| {
                let mut s = edge.to_vec();
                s.extend([
                    (r.right() + 10.0, r.bottom() + 10.0),
                    (r.right() + 10.0, r.top() - 10.0),
                ]);
                s
            };
            pen.poly(&shape(&a), ink.w);
            pen.poly(&shape(&b), slab);
            let mut m = Mesh::clone(&pen.done());
            if !l.alarm {
                // The name from top to bottom.
                let box_ = Rect::from_min_max(
                    pos2(sx, r.top() + 18.0 * k),
                    pos2(r.right() - 8.0 * k, r.bottom() - foot - 8.0 * k),
                );
                let mut name = Pen::new(l.dots, l.setup.print_dots, Affine::ID, l.setup.ppp);
                let w = super::letters::word("GLASSBOX", Hand::Cut);
                for letter in &w.letters {
                    let shapes: Vec<Vec<egui::Pos2>> = letter
                        .shapes
                        .iter()
                        .map(|s| {
                            s.iter()
                                .map(|v| {
                                    pos2(
                                        box_.right() - v.y * box_.width(),
                                        box_.top() + (letter.x + v.x * letter.w) * box_.height(),
                                    )
                                })
                                .collect()
                        })
                        .collect();
                    if l.setup.print_dots {
                        // Dots cut off at the letter's edges.
                        let mut path = Path::new();
                        for s in &shapes {
                            path.add(&Path::poly(s, true));
                        }
                        let mut ink_ = crate::kit::Ink::new(l.setup.ppp);
                        ink_.fill_rule(&path, Color32::WHITE, w.rule);
                        let area = Rect::from_points(&shapes.concat());
                        // Most lie whole inside a letter; only those at its rim are cut.
                        let reach = 9.0 * k * 0.36 * 0.74 + 2.0 / l.setup.ppp;
                        let dots = |at_rim: bool| {
                            let mut d = Pen::new_like(&name);
                            d.dots(area, 9.0 * k, 30.0, ink.y, |x, y| {
                                let q = pos2(x, y);
                                let there = if at_rim {
                                    rim(&shapes, q, reach)
                                } else {
                                    inside(&shapes, q) && !rim(&shapes, q, reach)
                                };
                                if there { 0.36 } else { 0.0 }
                            });
                            d.done()
                        };
                        append(&mut m, &dots(false));
                        append(&mut m, &within(&dots(true), &ink_.into_mesh()));
                    } else {
                        for s in &shapes {
                            name.path(
                                &Path::poly(s, true),
                                mixed(slab, ink.y, 0.22),
                                crate::kit::Rule::EvenOdd,
                            );
                        }
                    }
                }
                append(&mut m, &name.done());
            }
            self.wall = Some((stamp, Arc::new(m)));
        }
        if let Some((_, m)) = &self.wall {
            p.add(Shape::Mesh(m.clone()));
        }
    }

    /// Works out what each stub says, once per change of the story.
    fn lay(&mut self, l: &Look, story: &Story, k: f32, small: f32) {
        let stamp =
            l.stamp ^ story.rev.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(small.to_bits());
        if self.rows_for == stamp && self.rows.len() == story.steps.len() + story.ahead.len() {
            return;
        }
        self.rows_for = stamp;
        let size = 19.0 * k;
        self.rows = story
            .steps
            .iter()
            .chain(&story.ahead)
            .enumerate()
            .map(|(i, s)| {
                let word = word(s, story, i).to_owned();
                let target = match (s.kind, s.spawned.and_then(|a| story.agents.get(a))) {
                    (Kind::Spawn, Some(a)) => a.name.clone(),
                    _ => s.target.clone(),
                };
                Row {
                    word,
                    target,
                    size,
                    result: result(s),
                    result_w: 0.0,
                }
            })
            .collect();
    }

    #[allow(clippy::too_many_arguments)]
    fn stub(
        &self,
        pen: &mut Pen,
        story: &Story,
        i: usize,
        x: f32,
        y: f32,
        right: f32,
        k: f32,
        l: &Look,
        slab: Color32,
    ) {
        let ink = l.setup.ink;
        let ahead = i >= story.steps.len();
        let s = story
            .steps
            .get(i)
            .or_else(|| story.ahead.get(i.saturating_sub(story.steps.len())));
        let Some(s) = s else { return };
        #[allow(clippy::cast_possible_truncation)]
        let seed = (s.seq % 97) as u32;
        let mut r = super::cut::Rng::new(seed * 53 + 9);
        let off = r.next() * 6.0;
        let tilt = r.off() * 1.1 * l.setup.tilt;
        let open = s.open() && !ahead;
        let turn = if open { 0.0 } else { tilt.to_radians() };
        let x = x - if open { 6.0 * k } else { 0.0 };
        let h = 35.0 * k;
        let bright = s.agent != 0;
        let paper = if bright { ink.y } else { ink.w };
        let paper = if ahead {
            mixed(slab, paper, 0.16)
        } else {
            paper
        };
        let at = Affine::turn(turn).about(pos2(right, y + h / 2.0));
        let left = x + if !open {
            17.0
        } else if bright {
            12.0
        } else {
            8.0
        } * k;
        pen.with(at, |pen| {
            let edge = rag(
                (x + off * k, y + h),
                (x + off * k, y),
                3.4 * k,
                seed + 60,
                5.0 * k,
            );
            let has = !result(s).is_empty() || (open && s.kind.is_work());
            let z = right - self.result_width(i, k);
            let failed = s.failed();
            let mut a = edge.clone();
            if has && failed {
                a.extend([(z - 1.0, y), (z - 4.0 * k, y + h * 0.5), (z - 1.0, y + h)]);
            } else {
                a.extend([(right + 20.0, y), (right + 20.0, y + h)]);
            }
            pen.poly(&a, paper);
            if has && failed {
                // The result hangs by a corner.
                let m = Affine::turn(7.0_f32.to_radians())
                    .about(pos2(z, y))
                    .then(Affine::shift(vec2(5.0 * k, 4.0 * k)));
                pen.with(m, |pen| {
                    pen.poly(
                        &[(z, y), (right + 24.0, y), (right + 24.0, y + h), (z, y + h)],
                        paper,
                    )
                });
            } else if has {
                pen.dashes(
                    (z, y + 1.0),
                    (z, y + h),
                    2.6 * k,
                    2.6 * k,
                    3.2 * k,
                    if ahead { fade(ink.w, 0.3) } else { ink.k },
                );
            }
            if bright && !ahead {
                face_on_stub(pen, s.agent - 1, (left + 10.0 * k, y + h / 2.0), k, ink);
            }
        });
    }

    fn result_width(&self, i: usize, k: f32) -> f32 {
        let row = self.rows.get(i);
        // About as wide as its letters (they are all narrow).
        let n = row.map_or(0, |r| r.result.chars().count());
        (84.0_f32).max(count(n) * 7.6 + 24.0) * k
    }

    #[allow(clippy::too_many_arguments)]
    fn words(
        &mut self,
        p: &Painter,
        story: &Story,
        i: usize,
        x: f32,
        off: f32,
        y: f32,
        right: f32,
        k: f32,
        ink: Inks,
        cx: &mut Cx,
    ) {
        let ahead = i >= story.steps.len();
        let Some(s) = story
            .steps
            .get(i)
            .or_else(|| story.ahead.get(i.saturating_sub(story.steps.len())))
        else {
            return;
        };
        let z = right - self.result_width(i, k);
        let Some(row) = self.rows.get_mut(i) else {
            return;
        };
        let c = if ahead { fade(ink.w, 0.62) } else { ink.k };
        let open = s.open() && !ahead;
        let has = !row.result.is_empty() || (open && s.kind.is_work());
        let mid = y + 17.5 * k;
        let mut left = x + if !open {
            17.0
        } else if s.agent != 0 {
            12.0
        } else {
            8.0
        } * k;
        if s.agent != 0 {
            left += 26.0 * k;
        }
        let size = row.size;
        let w = text::put(
            p,
            pos2(left, mid),
            Align2::LEFT_CENTER,
            &row.word,
            BLACK,
            size,
            c,
        );
        let left = w.right() + 7.0 * k;
        let end = if has { z - 6.0 * k } else { right - 8.0 * k };
        if row.result_w == 0.0 {
            // Once: names keep their ending, sentences their beginning.
            let min = (size * 0.76).max(11.0);
            let room = end - (left - off);
            let (t, _) = if matches!(s.kind, Kind::Read | Kind::Edit | Kind::Web | Kind::Tool) {
                paste::squeeze(p, &row.target, BOLD, size, min, room)
            } else {
                text::fit(p, &row.target, BOLD, size, min, room)
            };
            row.target = t;
            row.result_w = 1.0;
        }
        if end - (left - off) > 12.0 {
            let own = text::width(p, &row.target, BOLD, size);
            let room = end - (left - off);
            let s = if own > room {
                (size * room / own * 0.99).max(11.0)
            } else {
                size
            };
            text::put(
                p,
                pos2(left, mid),
                Align2::LEFT_CENTER,
                &row.target,
                BOLD,
                s,
                c,
            );
        }
        if has && !row.result.is_empty() {
            let failed = s.failed();
            let at = pos2(
                z + if failed { 14.0 } else { 10.0 } * k,
                mid + if failed { 5.0 * k } else { 0.0 },
            );
            if failed {
                let g = text::galley(p, &row.result, BLACK, size, c);
                text::put_turned(p, at, Align2::LEFT_CENTER, 0.105, g, c);
            } else {
                paste::line(
                    p,
                    at,
                    Align2::LEFT_CENTER,
                    &row.result,
                    BLACK,
                    size,
                    11.0,
                    right - at.x - 2.0,
                    c,
                );
            }
        }
        // While it waits for the user nothing is getting done.
        if open && story.mood != Mood::Needs {
            // How long it has been at it: a bar that fills, never quite.
            let e = s.progress();
            if e < 0.89 && !story.quiet {
                cx.frame(crate::host::Pace::Calm);
            }
            let end = if has { z } else { right };
            p.rect_filled(
                Rect::from_min_max(
                    pos2(x - 6.0 * k, y + 30.0 * k),
                    pos2(mix(x - 6.0 * k, end, e), y + 35.0 * k),
                ),
                0.0,
                ink.k,
            );
        }
    }

    fn foot(&mut self, ui: &mut Ui, p: &Painter, l: &Look, sx: f32, y: f32, cx: &mut Cx) {
        let (k, ink) = (l.k, l.setup.ink);
        let right = l.rect.right();
        if cx.story.replay {
            let r = Rect::from_min_max(
                pos2(sx - 8.0 * k, y + 10.0 * k),
                pos2(right - 14.0 * k, l.rect.bottom() - 14.0 * k),
            );
            let h = hit(ui, r, "back to now", "Back to now");
            let mut pen = Pen::new(l.dots, false, Affine::ID, l.setup.ppp);
            let d = if h.is_pointer_button_down_on() {
                3.0
            } else if h.hovered() {
                -2.0
            } else {
                0.0
            } * k;
            let q = r.translate(vec2(d, d));
            pen.slab(
                &[
                    (q.left(), q.top() + 3.0 * k),
                    (q.right(), q.top()),
                    (q.right() - 5.0 * k, q.bottom()),
                    (q.left() + 3.0 * k, q.bottom() - 2.0 * k),
                ],
                (6.0 * k, 7.0 * k),
                ink.y,
                ink.w,
            );
            p.add(Shape::Mesh(pen.done()));
            text::put_fit(
                p,
                q.center(),
                Align2::CENTER_CENTER,
                "Back to now",
                BLACK,
                34.0 * k,
                12.0,
                q.width() - 10.0,
                ink.k,
            );
            if h.clicked() {
                self.manual = None;
                cx.act(LookAction::GoLive);
            }
            return;
        }
        if !cx.legend {
            return;
        }
        // The key: what the paper says, in a few quiet words.
        let size = (15.5 * k).max(11.0) * cx.small;
        let c = if l.alarm { ink.k } else { ink.w };
        let cols = [sx, sx + (right - sx) * 0.5];
        let rows = [y + 20.0 * k, y + 43.0 * k, y + 66.0 * k];
        let mut pen = Pen::new(l.dots, false, Affine::ID, l.setup.ppp);
        let main = cx.story.main_name();
        let items: [(usize, usize, &str, u8); 6] = [
            (0, 0, main, 0),
            (0, 1, "A helper", 1),
            (0, 2, "Still going", 2),
            (1, 0, "Failed", 3),
            (1, 1, "Needs you", 4),
            (1, 2, "Drag to look back", 5),
        ];
        for (col, row, words, what) in items {
            let (x, y) = (cols[col], rows[row]);
            let (w, h) = (20.0 * k, 12.0 * k);
            let b = [
                (x, y - h / 2.0),
                (x + w, y - h / 2.0 - k),
                (x + w, y + h / 2.0),
                (x, y + h / 2.0),
            ];
            match what {
                0 => pen.poly(&b, ink.w),
                1 => pen.poly(&b, ink.y),
                2 => {
                    pen.poly(&b, ink.w);
                    pen.rect(x, y + h * 0.12, w * 0.6, h * 0.38, ink.k);
                }
                3 => {
                    pen.poly(
                        &[
                            (x, y - h / 2.0),
                            (x + w * 0.5, y - h / 2.0),
                            (x + w * 0.42, y + h / 2.0),
                            (x, y + h / 2.0),
                        ],
                        ink.w,
                    );
                    pen.with(Affine::turn(0.35).about(pos2(x + w * 0.6, y)), |p| {
                        p.poly(
                            &[
                                (x + w * 0.62, y - h / 2.0),
                                (x + w * 1.05, y - h / 2.0),
                                (x + w * 1.05, y + h / 2.0),
                                (x + w * 0.62, y + h / 2.0),
                            ],
                            ink.w,
                        );
                    });
                }
                4 => {
                    pen.poly(&b, ink.r);
                    if l.alarm {
                        pen.line(&b, true, 2.0 * k, ink.k);
                    }
                }
                _ => pen.with(
                    Affine::scale(0.24 * k, 0.24 * k)
                        .then(Affine::shift(vec2(x - 6.0 * k, y - 7.0 * k))),
                    |p| fist(p, ink),
                ),
            }
            let end = if col == 0 { cols[1] - 4.0 } else { right - 3.0 };
            text::put_fit(
                p,
                pos2(x + 27.0 * k, y),
                Align2::LEFT_CENTER,
                words,
                BOLD,
                size,
                11.0,
                end - x - 27.0 * k,
                c,
            );
        }
        p.add(Shape::Mesh(pen.done()));
    }
}

/// The older stubs: a thick stack seen from its edge, the top one says how many there are.
fn stack(
    pen: &mut Pen,
    (sx, right): (f32, f32),
    (top, base): (f32, f32),
    first: f32,
    k: f32,
    ink: Inks,
    slab: Color32,
) {
    let front = 36.0 * k;
    let edges = first.clamp(1.0, 12.0);
    let room = (base - top - front - 5.0 * k).max(0.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = edges as usize;
    let step = room / count(n.max(1));
    let mut r = super::cut::Rng::new(19);
    for i in 0..n {
        let y = top + step * count(i);
        let x = sx + (r.next() * 12.0 - 2.0) * k;
        let c = if r.next() > 0.7 { ink.y } else { ink.w };
        pen.poly(
            &[
                (x, y + r.off() * k),
                (right + 9.0, y + r.off() * k),
                (right + 9.0, y + front),
                (x + 2.0 * k, y + front),
            ],
            c,
        );
        pen.line(&[(x, y), (right + 9.0, y)], false, 1.6 * k, slab);
    }
    let y = base - front - 5.0 * k;
    if y < top - 4.0 * k {
        return;
    }
    let x = sx - 6.0 * k;
    let mut s = rag((x, y + front), (x, y), 3.0 * k, 77, 5.0 * k);
    s.extend([(right + 9.0, y), (right + 9.0, y + front)]);
    pen.poly(
        &s.iter().map(|q| (q.0, q.1 - 3.0 * k)).collect::<Vec<_>>(),
        slab,
    );
    pen.poly(&s, ink.w);
}

fn mixed(a: Color32, b: Color32, t: f32) -> Color32 {
    crate::kit::blend(a, b, t)
}

/// The moment on show, counted from the start of the task.
fn clock_at(story: &Story) -> String {
    clock_of(story)
}

fn fist(p: &mut Pen, ink: Inks) {
    p.poly(
        &[
            (36.0, 12.0),
            (54.0, 5.0),
            (97.0, 13.0),
            (101.0, 20.0),
            (97.0, 26.0),
            (75.0, 27.0),
            (77.0, 34.0),
            (73.0, 38.0),
            (74.0, 44.0),
            (67.0, 51.0),
            (40.0, 52.0),
            (34.0, 48.0),
        ],
        ink.w,
    );
    p.poly(
        &[(6.0, 8.0), (32.0, 10.0), (31.0, 51.0), (8.0, 54.0)],
        ink.y,
    );
}

/// How wide the hand's cuff is for this clock (units).
fn cuff(clock: &str) -> f32 {
    (count(clock.chars().count()) * 8.0 + 6.0).max(37.0)
}

/// How far the hand reaches over the poster, from the column's edge (points).
pub fn reach(story: &Story, k: f32) -> f32 {
    if story.steps.is_empty() && story.ahead.is_empty() {
        return 0.0;
    }
    (51.0 - 37.0 + cuff(&clock_at(story)) + 3.0) * k
}

/// The pointing hand; the cuff shows the time.
pub fn hand(p: &Painter, l: &Look, at: egui::Pos2, k: f32, clock: &str) {
    let ink = l.setup.ink;
    let mut pen = Pen::new(l.dots, false, Affine::ID, l.setup.ppp);
    let wide = cuff(clock);
    let left = 37.0 - wide;
    pen.with(
        Affine::scale(k, k).then(Affine::shift(at.to_vec2() - vec2(0.0, 22.0 * k))),
        |p| {
            p.poly(
                &[
                    (41.0, 18.0),
                    (59.0, 11.0),
                    (103.0, 19.0),
                    (107.0, 26.0),
                    (102.0, 33.0),
                    (81.0, 34.0),
                    (83.0, 41.0),
                    (79.0, 45.0),
                    (80.0, 51.0),
                    (73.0, 58.0),
                    (45.0, 59.0),
                    (39.0, 54.0),
                ],
                ink.k,
            );
            let palm = [
                (36.0, 12.0),
                (54.0, 5.0),
                (97.0, 13.0),
                (101.0, 20.0),
                (97.0, 26.0),
                (75.0, 27.0),
                (77.0, 34.0),
                (73.0, 38.0),
                (74.0, 44.0),
                (67.0, 51.0),
                (40.0, 52.0),
                (34.0, 48.0),
            ];
            p.line(&palm, true, 5.0, ink.k);
            p.poly(&palm, ink.w);
            p.line(&[(75.0, 27.0), (56.0, 26.0)], false, 3.5, ink.k);
            p.line(&[(73.0, 38.0), (58.0, 37.0)], false, 3.5, ink.k);
            p.line(
                &[(54.0, 5.0), (52.0, 17.0), (66.0, 20.0)],
                false,
                3.5,
                ink.k,
            );
            let cuff = [(left, 8.0), (37.0, 10.0), (36.0, 51.0), (left + 2.0, 54.0)];
            p.line(&cuff, true, 5.0, ink.k);
            p.poly(&cuff, ink.y);
        },
    );
    p.add(Shape::Mesh(pen.done()));
    let mid = at + vec2((left + 37.0) / 2.0 * k, 9.0 * k);
    text::put(
        p,
        mid,
        Align2::CENTER_CENTER,
        clock,
        BLACK,
        (19.0 * k).max(11.0),
        ink.k,
    );
}

/// Whether the letter drawn by `shapes` covers `q`.
fn inside(shapes: &[Vec<egui::Pos2>], q: egui::Pos2) -> bool {
    let mut on = false;
    for s in shapes {
        for (a, b) in edges(s) {
            if (a.y > q.y) != (b.y > q.y) && q.x < (b.x - a.x) * (q.y - a.y) / (b.y - a.y) + a.x {
                on = !on;
            }
        }
    }
    on
}

/// Whether an edge of the letter passes within `r` of `q`.
fn rim(shapes: &[Vec<egui::Pos2>], q: egui::Pos2, r: f32) -> bool {
    shapes.iter().flat_map(|s| edges(s)).any(|(a, b)| {
        let d = b - a;
        let t = ((q - a).dot(d) / d.length_sq().max(1.0e-3)).clamp(0.0, 1.0);
        (a + d * t - q).length() < r
    })
}

fn edges(s: &[egui::Pos2]) -> impl Iterator<Item = (egui::Pos2, egui::Pos2)> + '_ {
    (0..s.len()).map(|i| (s[i], s[(i + 1) % s.len()]))
}

/// The part of `m` that lies on the triangles of `on`.
fn within(m: &Mesh, on: &Mesh) -> Mesh {
    let mut out = Mesh::with_texture(m.texture_id);
    for t in on.indices.as_chunks::<3>().0 {
        let v = [t[0], t[1], t[2]].map(|i| &on.vertices[i as usize]);
        // Only whole colour: the soft edge would double.
        if v.iter().any(|v| v.color != Color32::WHITE) {
            continue;
        }
        let tri = v.map(|v| v.pos);
        let b = Rect::from_points(&tri);
        if b.width() * b.height() < 1.0e-3 {
            continue;
        }
        // Each dot is four corners and two triangles.
        let mut some = Mesh::with_texture(m.texture_id);
        for q in m.vertices.as_chunks::<4>().0 {
            if Rect::from_min_max(q[0].pos, q[2].pos).intersects(b) {
                #[allow(clippy::cast_possible_truncation)]
                let base = some.vertices.len() as u32;
                some.vertices.extend_from_slice(q);
                some.indices.extend([0, 1, 2, 0, 2, 3].map(|j| j + base));
            }
        }
        let cut = cut_convex(&some, &tri);
        append(&mut out, &cut);
    }
    out
}

/// Helpers' faces on the stubs from `from` on.
fn face_on_stub(pen: &mut Pen, which: usize, at: P, k: f32, ink: Inks) {
    pen.with(
        Affine::scale(0.22 * k, 0.22 * k).then(Affine::shift(vec2(at.0, at.1))),
        |p| {
            art::face(p, which, ink.k, ink.y, ink.w, 0.0, false, None);
        },
    );
}
