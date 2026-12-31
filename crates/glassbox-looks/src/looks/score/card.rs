//! The small form: a card with a printed plate, the action in big letters and the last few notes.

use std::sync::Arc;

use egui::epaint::{CornerRadius, Shadow};
use egui::{Color32, Mesh, Rect, Shape, TextureHandle, Ui, pos2, vec2};

use super::block::{self, Letters, Set, even, flow};
use super::full::{
    Times, detail, grain, line_style, paint_grain, plate, pluck_of, press, rim, say, times,
};
use super::pen::{self, Pen};
use super::plan::{self, Caps, Fig, Plan};
use super::sheet::Colours;
use super::stave::{Curve, KNOTS, PLUCK_S, Pluck, Ruler, Warp, Wet, figure};
use super::words::{BOLD, End, Giant, ITALIC, ITALIC_BOLD, MONO, TEXT, Type, giant_width};
use crate::host::{Cx, LookAction};
use crate::kit::code::{code, term};
use crate::kit::{Affine, Glide, Path, Stage, drag, ease, fade, hit, mix};
use crate::story::{Kind, Mood, SETTLED, Step, Story, clock};

/// The card as it was drawn last.
#[derive(Default)]
pub struct Card {
    plan: Option<(u64, Plan)>,
    head: Glide,
    hush: Glide,
    task: u64,
    /// Where the page stood when the upright line was taken hold of.
    hold: Option<f32>,
    verb: Giant,
    target: Giant,
    said: [(String, Option<usize>); 2],
    /// Rows of words by what they are, and the question of the lower half.
    rows: Option<(u64, Vec<String>)>,
    ask: Option<(u64, [Vec<String>; 2])>,
    paper: Option<(Rect, [Color32; 2], Arc<Mesh>)>,
    grain: Option<TextureHandle>,
}

/// How the card is cut.
struct Cut {
    st: Stage,
    /// The sheet and the plate printed in it.
    card: Rect,
    plate: Rect,
    /// Only one line of words fits.
    line: bool,
    /// The lower edge of the music and big words; code may follow below.
    low: f32,
}

/// `ask`: a long command waits for a yes and needs the lower half.
fn cut(ui: &Ui, rect: Rect, ask: bool) -> Cut {
    let st = Stage::fit(ui, rect, rect.width(), rect.height());
    let line = st.h < 96.0;
    let card = if line {
        Rect::from_min_max(pos2(7.0, 4.0), pos2(st.w - 7.0, st.h - 9.0))
    } else {
        Rect::from_min_max(pos2(8.0, 5.0), pos2(st.w - 8.0, st.h - 11.0))
    };
    let plate = card.shrink(if line { 4.0 } else { 6.0 });
    let low = if st.h >= 210.0 {
        plate.top() + (plate.height() * if ask { 0.4 } else { 0.52 }).clamp(112.0, 150.0)
    } else {
        plate.bottom()
    };
    Cut {
        st,
        card,
        plate,
        line,
        low,
    }
}

const ROOM: Caps = Caps {
    full: 1.0e9,
    lanes: 1.0e9,
    slots: 0,
    letter: 1.0,
};

impl Card {
    pub fn draw(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let story = cx.story;
        if rect.width() < 120.0 || rect.height() < 34.0 {
            return;
        }
        let long = |n: &crate::story::Needs| has_marks(story, &n.what);
        let k = cut(ui, rect, story.needs.as_ref().is_some_and(long));
        let c = Colours::of(cx);
        if self.task != story.task_id {
            *self = Card {
                grain: self.grain.take(),
                task: story.task_id,
                ..Card::default()
            };
        }
        self.sheet(ui, &k, &c, cx.opacity);
        if self.plan.as_ref().is_none_or(|p| p.0 != story.rev) {
            self.plan = Some((story.rev, plan::plan(story, ROOM, ROOM)));
        }
        let hush = self.hush.to(
            cx,
            f32::from(u8::from(story.mood == Mood::Needs)),
            0.12,
            0.01,
        );
        let p = ui.painter().clone();
        let ty = Type {
            p: &p,
            st: k.st,
            small: cx.small,
        };
        if k.line {
            self.one_line(ui, &ty, cx, &k, &c, hush);
        } else {
            self.whole(ui, &ty, cx, &k, &c, hush);
        }
    }

    fn sheet(&mut self, ui: &Ui, k: &Cut, c: &Colours, opacity: f32) {
        let p = ui.painter();
        let r = Rect::from_min_max(
            k.st.p(k.card.left(), k.card.top()),
            k.st.p(k.card.right(), k.card.bottom()),
        );
        let ppp = ui.pixels_per_point();
        let round = if k.line { 6 } else { 8 };
        let shade = Shadow {
            offset: [0, if k.line { 2 } else { 3 }],
            blur: if k.line { 6 } else { 8 },
            spread: 0,
            color: Color32::from_rgba_unmultiplied(14, 24, 48, 84).gamma_multiply(opacity),
        };
        p.add(shade.as_shape(r, CornerRadius::same(round)));
        if self
            .paper
            .as_ref()
            .is_none_or(|m| m.0 != r || m.1 != c.paper)
        {
            let st = Stage { rect: r, ..k.st };
            self.paper = Some((r, c.paper, plate(&st, c, ppp, f32::from(round))));
        }
        if let Some((_, _, m)) = &self.paper {
            if opacity >= 1.0 {
                p.add(Shape::Mesh(m.clone()));
            } else {
                let mut m = (**m).clone();
                for v in &mut m.vertices {
                    v.color = v.color.gamma_multiply(opacity);
                }
                p.add(Shape::Mesh(Arc::new(m)));
            }
        }
        let t = self.grain.get_or_insert_with(|| grain(ui));
        paint_grain(p, t, r.shrink(2.0), c.grain * opacity, ppp);
        let mut ink = crate::kit::Ink::new(ppp);
        let q = Rect::from_min_max(
            k.st.p(k.plate.left(), k.plate.top()),
            k.st.p(k.plate.right(), k.plate.bottom()),
        );
        rim(&mut ink, q, 3.0, 1.0, c);
        ink.stroke(
            &Path::rounded(r.shrink(0.5), f32::from(round)),
            1.0,
            fade(c.quiet, 0.2),
        );
        ink.paint(p);
    }

    /// How much of the two big words is uncovered.
    fn uncover(&mut self, cx: &mut Cx, verb: &str, target: &str) -> [f32; 2] {
        let step = cx.story.now.step;
        let mut part = [1.0; 2];
        for (i, text) in [verb, target].into_iter().enumerate() {
            let had = &mut self.said[i];
            if had.0 != text {
                *had = (text.to_owned(), step);
            }
            if had.1 == step {
                #[allow(clippy::cast_precision_loss)]
                let long = 0.38 + 0.12 * i as f32;
                part[i] = mix(0.12, 1.0, ease::out(cx.t01(cx.story.now.on, 0.0, long)));
            }
        }
        part
    }

    #[allow(clippy::too_many_lines)]
    fn whole(&mut self, ui: &mut Ui, ty: &Type, cx: &mut Cx, k: &Cut, c: &Colours, hush: f32) {
        let story = cx.story;
        let st = &k.st;
        let needs = story.mood == Mood::Needs;
        let (b, ppp) = (k.plate, ui.pixels_per_point());
        let (w, h) = (b.width(), k.low - b.top());
        let slanted = cx.choice("words") == "italic";
        let straight = cx.choice("stave") == "straight";
        let (verb, mut target) = say(story);
        let mut marks = has_marks(story, &target);
        // On a tall card a long command stands whole in the lower half; here is what is asked.
        let tall = k.low < b.bottom() - 40.0;
        let split = tall && marks && story.needs.as_ref().is_some_and(|n| !n.ask.is_empty());
        if let Some(n) = story.needs.as_ref().filter(|_| split) {
            target = n.ask.clone();
            marks = false;
        }
        let [pa, pb] = self.uncover(cx, &verb, &target);

        // The stave rises from the lower left corner.
        let s = (h / 122.0).clamp(0.8, 1.25);
        let head_x = b.left() + 0.67 * w;
        let curve = Curve {
            #[allow(clippy::cast_precision_loss)]
            x: std::array::from_fn(|i| b.left() + w * i as f32 / (KNOTS - 1) as f32),
            y: std::array::from_fn(|i| {
                #[allow(clippy::cast_precision_loss)]
                let t = i as f32 / (KNOTS - 1) as f32;
                let up = if straight {
                    0.5
                } else {
                    mix(0.86, 0.22, (t * 0.86).powf(1.35) + 0.14 * t)
                };
                b.top() + h * up
            }),
            s: std::array::from_fn(|i| {
                #[allow(clippy::cast_precision_loss)]
                let t = i as f32 / (KNOTS - 1) as f32;
                if straight {
                    6.6 * s
                } else {
                    mix(3.9, 8.8, t.powf(0.8)) * s
                }
            }),
        };

        // Big words.
        let ink = if needs { c.red } else { c.ink };
        let left = b.left() + 12.0;
        let full = (0.39 * h).min(58.0);
        let size = full * (0.6 * w / giant_width(&verb, slanted, full).max(1.0)).min(1.0);
        let base = b.top() + 0.355 * h;
        self.verb.set(
            st,
            ppp,
            std::slice::from_ref(&verb),
            slanted,
            left,
            base,
            size,
            size,
            ink,
        );
        let wide = 0.56 * w;
        let right = b.right() - 15.0;
        let low = k.low - 11.0;
        // The lower right corner is taken: by the button, or by the counts.
        let (first, counts) = corner(story);
        let time = clock(story.elapsed_ms());
        let side = if needs {
            [button_width(ty, 31.0, 17.0) + 14.0, low - 8.0 - 31.0 - 5.0]
        } else {
            let w = ty.width(&time, TEXT, 15.0) + ty.width(&counts, MONO, 12.5) + 24.0;
            [w, low - ty.units(15.0)]
        };
        let one = 0.225 * h * (wide / giant_width(&target, true, 0.225 * h).max(1.0)).min(1.0);
        let tail = if verb.contains(['p', 'y', 'q', 'j']) {
            0.115
        } else {
            0.085
        } * h;
        let (size, lead, first_y);
        if !marks && (one >= 17.0 || target.is_empty()) {
            (size, lead) = (one, one);
            first_y = base + tail + size * 0.86;
            let row: Vec<String> = Some(target.clone())
                .filter(|t| !t.is_empty())
                .into_iter()
                .collect();
            self.rows = Some((0, row));
        } else {
            size = if marks {
                ty.units(12.5)
            } else {
                16.5 * cx.small.min(1.2)
            };
            lead = size * if marks { 1.24 } else { 1.16 };
            first_y = base + tail + size * if marks { 0.74 } else { 0.86 };
            // The question itself needs a row too.
            let ask = if needs && !split { 17.0 } else { 0.0 };
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let most = (((low + 8.0 - ask - first_y) / lead).floor().clamp(0.0, 3.0) as usize) + 1;
            let key = super::full::key(|h| {
                use std::hash::Hash;
                (target.as_str(), marks, most).hash(h);
                for v in [first_y, size, wide, low, right, side[0], side[1], ppp] {
                    v.to_bits().hash(h);
                }
            });
            if self.rows.as_ref().is_none_or(|r| r.0 != key) {
                let l = Letters::new(ty.p);
                let set = if marks { Set::Mono } else { Set::Giant };
                let letter = |c: char| l.one(set, c) * size;
                let room = |i: usize| {
                    #[allow(clippy::cast_precision_loss)]
                    let y = first_y + i as f32 * lead + size * 0.24;
                    if y > side[1] {
                        wide.min(right - side[0] - left - 2.0)
                    } else {
                        wide
                    }
                };
                let (mut rows, whole) = flow(&target, &room, &letter, most);
                if whole && !marks {
                    rows = even(rows, &target, &room, &letter);
                }
                self.rows = Some((key, rows));
            }
        }
        let rows: &[String] = self.rows.as_ref().map_or(&[], |r| &r.1);
        self.target.set(
            st,
            ppp,
            if marks { &[] } else { rows },
            true,
            left + 2.0,
            first_y,
            size,
            lead,
            ink,
        );
        let mut said: Vec<Rect> = self.target.boxes.clone();
        if marks {
            let mut y = first_y;
            for r in rows {
                let w = ty.put(left + 2.0, y, End::Left, r, MONO, 12.5, fade(ink, pb));
                said.push(Rect::from_min_max(
                    pos2(left, y - size * 0.76),
                    pos2(left + 2.0 + w, y + size * 0.24),
                ));
                y += lead;
            }
        }
        // Where words reach into the stave it begins only after them.
        let mut from = b.left() + 1.0;
        for r in self.verb.boxes.iter().chain(&said) {
            let x = r.right().min(head_x);
            if curve.y(x) - 3.2 * curve.s(x) < r.bottom() - r.height() * 0.24 {
                from = from.max(r.right() + 4.0);
            }
        }
        let soft = if from > b.left() + 2.0 { 30.0 } else { 0.0 };
        let from = from.min(head_x - 44.0);

        let clip = ty.p.with_clip_rect(Rect::from_min_max(
            st.p(b.left() + 1.0, b.top() + 1.0),
            st.p(b.right() - 1.0, k.low - 1.0),
        ));
        let head = self.music(
            ui,
            &clip,
            cx,
            c,
            &Stave {
                curve: &curve,
                st,
                x: [from, b.right() - 1.0],
                soft,
                head: head_x,
                hush,
                high: b.top() + 9.0,
                tall: true,
            },
        );
        self.verb.paint(ty.p, st, pa);
        self.target.paint(ty.p, st, pb);

        // The lower right corner: what else there is to know, or what to do.
        if let Some(n) = &story.needs {
            open_chat(ui, ty, cx, c, pos2(right, low - 8.0), 31.0, 17.0);
            // Over the middle of the silent bar.
            let x = head.0 + 5.7 * curve.s(head.0);
            let r = (x, curve.y(x) - 2.0 * curve.s(x) - 6.0);
            let big = 34.0_f32
                .min(r.1 - b.top() - 1.0)
                .min(r.0 - self.verb.boxes.first().map_or(0.0, |b| b.right()) - 5.0)
                .max(9.0);
            sign(ty, cx, c, n.on, r, big, ppp);
            #[cfg(test)]
            for b in self.verb.boxes.iter().chain(&said) {
                super::full::seen::note("question", *b);
            }
            let under = said.last().map_or(first_y, |b| b.bottom()) + 14.0;
            let words = if n.ask.is_empty() { &n.why } else { &n.ask };
            if under < low + 9.0 && !words.is_empty() && !split {
                ty.put_in(
                    left + 1.0,
                    under,
                    End::Left,
                    words,
                    BOLD,
                    13.5,
                    right - left - side[0],
                    c.ink,
                );
            }
        } else if story.mood != Mood::Empty {
            // Below the stave; as wide as is free there.
            let max = 0.47 * w;
            let t = ty.put(right, low, End::Right, &time, TEXT, 15.0, c.ink);
            ty.put(
                right - t - 11.0,
                low,
                End::Right,
                &counts,
                MONO,
                12.5,
                c.ink,
            );
            let y = low - ty.units(15.0) * 1.32;
            if story.replay {
                link(ui, ty, cx, c, pos2(right, y), 15.0);
            } else if !first.is_empty() && {
                let x = right - ty.width(&first, ITALIC, 15.0).min(max);
                said.iter()
                    .all(|b| b.bottom() < y - 12.0 || b.right() < x - 8.0)
                    && curve.y(x) + 2.2 * curve.s(x) + ty.units(15.0) * 0.8 < y
            } {
                ty.put_in(right, y, End::Right, &first, ITALIC, 15.0, max, c.quiet);
            }
        }
        if k.low < b.bottom() - 40.0 {
            let used = self.whole_question(ty, cx, c, k, split);
            below(ty, cx, c, k, hush, used);
        }
        // The button comes first where the two meet.
        let end = if needs { side[1] + 3.0 } else { k.low };
        handle(self, ui, cx, st, head, &curve, [b.top(), end]);
    }

    /// On a tall card: the whole command if it did not fit above, and the reason. Returns how much
    /// of the lower half that takes.
    fn whole_question(&mut self, ty: &Type, cx: &Cx, c: &Colours, k: &Cut, split: bool) -> f32 {
        let Some(n) = &cx.story.needs else {
            self.ask = None;
            return 0.0;
        };
        let (left, right) = (k.plate.left() + 14.0, k.plate.right() - 14.0);
        let (code, text) = (ty.units(12.5), ty.units(14.0));
        let what = if split { n.what.as_str() } else { "" };
        let room = k.plate.bottom() - 10.0 - k.low - 13.0;
        let key = super::full::key(|h| {
            use std::hash::Hash;
            (what, &n.why).hash(h);
            for v in [left, right, code, text, room] {
                v.to_bits().hash(h);
            }
        });
        if self.ask.as_ref().is_none_or(|a| a.0 != key) {
            let l = Letters::new(ty.p);
            let wide = |_: usize| right - left;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let fit = |room: f32, lead: f32| (room / lead).floor().clamp(0.0, 40.0) as usize;
            let why = if room < text * 1.35 * 2.0 {
                Vec::new()
            } else {
                flow(
                    &super::ask::sentence(&n.why),
                    &wide,
                    &|c| l.one(Set::Text, c) * text,
                    3,
                )
                .0
            };
            #[allow(clippy::cast_precision_loss)]
            let left_over = room - why.len() as f32 * text * 1.35;
            let most = fit(left_over, code * 1.4);
            let what = flow(what, &wide, &|c| l.one(Set::Mono, c) * code, most).0;
            self.ask = Some((key, [what, why]));
        }
        let Some((_, [what, why])) = &self.ask else {
            return 0.0;
        };
        let top = k.low + 8.0;
        let mut y = top;
        for r in what {
            ty.put(left, y + code * 1.05, End::Left, r, MONO, 12.5, c.red);
            y += code * 1.4;
        }
        if !what.is_empty() && !why.is_empty() {
            y += 5.0;
        }
        for r in why {
            ty.put(left, y + text * 1.05, End::Left, r, TEXT, 14.0, c.ink);
            y += text * 1.35;
        }
        if y > top { y - top + 6.0 } else { 0.0 }
    }

    /// State and action on one line.
    fn one_line(&mut self, ui: &mut Ui, ty: &Type, cx: &mut Cx, k: &Cut, c: &Colours, hush: f32) {
        let story = cx.story;
        let (st, b, ppp) = (&k.st, k.plate, ui.pixels_per_point());
        let (verb, target) = say(story);
        let [pa, pb] = self.uncover(cx, &verb, &target);
        let ink = if story.mood == Mood::Needs {
            c.red
        } else {
            c.ink
        };
        let h = b.height();
        let base = b.top() + h * 0.68;
        let mut right = b.right() - 10.0;
        if story.needs.is_some() {
            let tall = (h - 8.0).max(h * 0.8).min(31.0);
            right -= open_chat(
                ui,
                ty,
                cx,
                c,
                pos2(right, b.center().y + tall * 0.5),
                tall,
                tall * 0.55,
            ) + 10.0;
        } else if story.replay {
            right -= link(ui, ty, cx, c, pos2(right, base - 1.0), 14.5) + 12.0;
        } else if story.mood != Mood::Empty {
            right -= ty.put(
                right,
                base - 1.0,
                End::Right,
                &clock(story.elapsed_ms()),
                TEXT,
                14.5,
                c.quiet,
            ) + 12.0;
        }
        let left = b.left() + 10.0;
        let size = (h * 0.68).min(32.0);
        let size =
            size * ((right - left) * 0.62 / giant_width(&verb, false, size).max(1.0)).min(1.0);
        self.verb.set(
            st,
            ppp,
            std::slice::from_ref(&verb),
            cx.choice("words") == "italic",
            left,
            base,
            size,
            size,
            ink,
        );
        let mut x = self.verb.boxes.first().map_or(left, |b| b.right()) + 9.0;
        self.verb.paint(ty.p, st, pa);
        if right - x > 30.0 && !target.is_empty() {
            let marks = has_marks(story, &target);
            let units = if marks { 12.5 } else { (size * 0.66).max(14.0) };
            x += ty.put_in(
                x,
                base,
                End::Left,
                &target,
                if marks { MONO } else { ITALIC },
                units,
                right - x,
                fade(ink, pb),
            ) + 14.0;
        }
        // Whatever is left over holds the music.
        let music = right - x > 90.0 && story.mood != Mood::Empty;
        if music {
            let s = (h * 0.098).min(5.0);
            let curve = Curve {
                #[allow(clippy::cast_precision_loss)]
                x: std::array::from_fn(|i| x + (right - x) * i as f32 / (KNOTS - 1) as f32),
                #[allow(clippy::cast_precision_loss)]
                y: std::array::from_fn(|i| {
                    b.top() + h * mix(0.65, 0.58, i as f32 / (KNOTS - 1) as f32)
                }),
                s: [s; KNOTS],
            };
            let clip = ty.p.with_clip_rect(Rect::from_min_max(
                st.p(x - 4.0, b.top() + 1.0),
                st.p(right + 2.0, b.bottom() - 1.0),
            ));
            self.music(
                ui,
                &clip,
                cx,
                c,
                &Stave {
                    curve: &curve,
                    st,
                    x: [x, right],
                    soft: 16.0,
                    head: mix(x, right, 0.76),
                    hush,
                    high: b.top() + 3.0,
                    tall: false,
                },
            );
        }
        if story.steps.is_empty() {
            return;
        }
        // The whole session as a line along the foot, to drag along.
        let (y, a, z) = (b.bottom() - 1.0, b.left() + 4.0, b.right() - 4.0);
        let at = mix(a, z, story.cursor().clamp(0.0, 1.0));
        let mut pen = Pen::new(ppp, st.k, st.rect.min);
        if story.replay {
            pen.line(pos2(a, y), pos2(z, y), 1.4, c.blank);
        }
        pen.line(pos2(a, y), pos2(at, y), 1.6, ink);
        pen.oval(&Affine::ID, (at, y), (4.4, 3.0), -0.38, ink);
        ty.p.add(Shape::Mesh(pen.done()));
        let area = Rect::from_min_max(st.p(a - 4.0, y - 6.0), st.p(z + 4.0, y + 5.0));
        let r = drag(ui, area, "timeline", "Timeline");
        if (r.clicked() || r.dragged())
            && let Some(p) = r.interact_pointer_pos()
        {
            cx.scrub(((st.back(p).x - a) / (z - a).max(1.0)).clamp(0.0, 1.0));
        }
    }

    /// The last notes and the upright line. Returns where that stands, and how places are times.
    #[allow(clippy::too_many_lines)]
    fn music(
        &mut self,
        ui: &Ui,
        p: &egui::Painter,
        cx: &mut Cx,
        c: &Colours,
        v: &Stave,
    ) -> (f32, Option<Times>) {
        let story = cx.story;
        let Some((_, music)) = self.plan.take() else {
            return (v.head, None);
        };
        let Some(sys) = music.systems.first() else {
            return (v.head, None);
        };
        let done = matches!(story.mood, Mood::Done | Mood::Stopped | Mood::Failed) && !story.replay;
        let qs: Vec<[f32; 2]> = sys.items.iter().map(|i| i.q).collect();
        let written: Vec<_> = sys.items.iter().filter(|i| !i.ahead).collect();
        let end = written.iter().map(|i| i.q[1]).fold(0.0, f32::max);
        let to = if story.replay {
            times(story, sys, &qs).x(story.now_ms)
        } else if let Some(last) = written.last() {
            let open = written
                .iter()
                .rev()
                .take(24)
                .filter_map(|i| i.i.and_then(|i| story.steps.get(i)));
            let open = open
                .filter(|s| s.open())
                .map(Step::progress)
                .fold(1.0, f32::min);
            if last.fig == Fig::Silent {
                last.q[0] + 0.4
            } else {
                mix(last.q[0] + 0.5, last.q[1], open)
            }
        } else {
            0.0
        };
        let head_q = self.head.to(cx, to, 0.09, 0.04);
        let ruler = Ruler::new(v.curve, v.curve.x[0], v.curve.x[KNOTS - 1]);
        let at = ruler.q(v.head);
        let cam = self.hold.unwrap_or(head_q);
        let place = |q: f32| ruler.x(at + (q - cam) * 0.92);
        let head = place(head_q);

        let ink = crate::kit::blend(c.ink, c.hush, v.hush);
        let mut plucks = Vec::new();
        for it in written.iter().rev().take(12) {
            let Some(s) = it.i.and_then(|i| story.steps.get(i)) else {
                continue;
            };
            let (on, off) = pluck_of(s, &it.fig);
            for (age, hard, q) in [
                (s.on, on, it.q[0] + 0.6),
                (s.off.unwrap_or(SETTLED), off, it.q[1]),
            ] {
                if age < PLUCK_S && hard > 0.0 {
                    cx.t01(age, 0.0, PLUCK_S);
                    if !cx.still {
                        plucks.push(Pluck::new(place(q), age, hard * 0.7));
                    }
                }
            }
        }
        let over = if done {
            ease::both(cx.t01(story.mood_on, 0.0, 0.6))
        } else {
            0.0
        };
        let w = Warp {
            curve: v.curve,
            off: 0.0,
            size: 1.0,
            plucks: &plucks,
            swell: (head, if v.tall { 0.2 * (1.0 - over) } else { 0.0 }, 44.0),
        };
        let mut pen = Pen::new(ui.pixels_per_point(), v.st.k, v.st.rect.min);
        let [a, z] = v.x;
        let close = done
            .then(|| mix(z, place(end) + w.s(place(end)) * 0.4, over))
            .filter(|x| *x < z);
        let line_end = close.unwrap_or(z);
        if v.tall {
            w.strings(
                &mut pen,
                [a, line_end],
                f32::INFINITY,
                c.shadow,
                Color32::TRANSPARENT,
                vec2(1.4, 3.0),
                1.5,
                [v.soft, 0.0],
            );
        }
        if let Some(x) = close {
            w.strings(
                &mut pen,
                [x + w.s(x), z],
                0.0,
                ink,
                fade(c.blank, 0.34 * over),
                egui::Vec2::ZERO,
                1.0,
                [0.0, 0.0],
            );
        }
        w.strings(
            &mut pen,
            [a, line_end],
            if done { line_end } else { head },
            ink,
            c.blank,
            egui::Vec2::ZERO,
            1.0,
            [v.soft, 0.0],
        );
        let near = |x: f32| {
            if v.soft > 0.0 {
                ((x - a) / v.soft.max(1.0)).clamp(0.0, 1.0)
            } else {
                1.0
            }
        };
        let clef = place(-1.9);
        if clef > a + 6.0 {
            pen::treble(&mut pen, &w.at(clef, 0.0, 0.9), fade(ink, near(clef)));
        }
        for b in &sys.bars {
            let x = place(b.q);
            if x < a || x > z {
                continue;
            }
            let c = fade(ink, near(x) * if x > head + 1.0 { 0.3 } else { 1.0 });
            if !b.silent {
                w.bar(&mut pen, x, [-2.0, 2.0], 0.14, c);
            }
            if b.heavy {
                w.bar(&mut pen, x - w.s(x) * 0.5, [-2.0, 2.0], 0.14, c);
            }
        }
        for it in &sys.items {
            let x = [place(it.q[0]), place(it.q[1])];
            let hide = if v.soft > 0.0 { near(x[0]) } else { 1.0 };
            if x[1] < a - 24.0 || x[0] > z || hide <= 0.0 {
                continue;
            }
            let s = it.i.and_then(|i| plan::step(story, i));
            let (on, open) = s.map_or((SETTLED, false), |s| {
                (if it.ahead { SETTLED } else { s.on }, s.open() && !it.ahead)
            });
            let c = fade(ink, hide * if it.ahead { 0.26 } else { 1.0 });
            let upto = if it.ahead || it.fig == Fig::Silent {
                f32::INFINITY
            } else if open {
                head
            } else if on < 0.6 {
                mix(x[0], x[1] + 4.0, ease::both(cx.t01(on, 0.0, 0.6)))
            } else {
                f32::INFINITY
            };
            figure(
                &mut pen,
                &w,
                it,
                x,
                Wet {
                    upto,
                    age: on,
                    open: open || on < 0.6,
                    small: !v.tall,
                },
                c,
            );
        }
        if let Some(x) = close {
            let c = fade(ink, over);
            if story.mood == Mood::Done {
                w.bar(&mut pen, x - w.s(x) * 0.3, [-2.0, 2.0], 0.6, c);
                w.bar(&mut pen, x - w.s(x) * 0.95, [-2.0, 2.0], 0.16, c);
            } else {
                pen::broken_off(&mut pen, &w.at(x + w.s(x) * 0.9, 0.0, 1.0), c);
            }
        }
        // The upright line.
        let (y0, y1) = (w.y(head, -2.0), w.y(head, 2.0));
        if story.mood == Mood::Needs {
            pen.line(
                pos2(head, y0 - 3.0),
                pos2(head, y1 + 3.0),
                if v.tall { 1.8 } else { 1.4 },
                c.red,
            );
        } else if !done && story.mood != Mood::Empty {
            let top = (y0 - 26.0).max(v.high);
            pen.line(
                pos2(head, top),
                pos2(head, y1 + if v.tall { 3.0 } else { 2.0 }),
                if v.tall { 1.6 } else { 1.1 },
                ink,
            );
            if v.tall {
                pen.oval(&Affine::ID, (head, top), (5.2, 3.6), -0.38, ink);
            }
        }
        p.add(Shape::Mesh(pen.done()));
        let clock = times(
            story,
            sys,
            &sys.items
                .iter()
                .map(|i| [place(i.q[0]), place(i.q[1])])
                .collect::<Vec<_>>(),
        );
        self.plan = Some((story.rev, music));
        (head, Some(clock))
    }
}

/// Where the music goes.
struct Stave<'a> {
    curve: &'a Curve,
    st: &'a Stage,
    x: [f32; 2],
    /// Over this far it comes out of the paper at the left.
    soft: f32,
    head: f32,
    hush: f32,
    /// The upright line reaches no higher.
    high: f32,
    tall: bool,
}

/// Makes the upright line something to drag through time. The page stands still meanwhile.
fn handle(
    card: &mut Card,
    ui: &mut Ui,
    cx: &mut Cx,
    st: &Stage,
    head: (f32, Option<Times>),
    curve: &Curve,
    y: [f32; 2],
) {
    let (x, Some(t)) = head else { return };
    if cx.story.steps.is_empty() {
        return;
    }
    let s = curve.s(x);
    let area = Rect::from_min_max(
        st.p(x - 13.0, (curve.y(x) - 7.0 * s).max(y[0])),
        st.p(x + 13.0, (curve.y(x) + 3.2 * s).min(y[1])),
    );
    if !area.is_positive() {
        return;
    }
    let r = drag(ui, area, "timeline", "Timeline");
    if r.drag_started() {
        card.hold = Some(card.head.get());
    }
    press(cx, &r, st, |x| t.ms(x));
    if !r.dragged() && card.hold.take().is_some() {
        cx.frame(crate::host::Pace::Full);
    }
}

fn button_width(ty: &Type, tall: f32, size: f32) -> f32 {
    let own = Type {
        p: ty.p,
        st: ty.st,
        small: 1.0,
    };
    own.width("Open chat", BOLD, size) + tall * 0.95
}

/// The red button. `at`: its lower right corner. Returns its width.
fn open_chat(
    ui: &mut Ui,
    ty: &Type,
    cx: &mut Cx,
    c: &Colours,
    at: egui::Pos2,
    tall: f32,
    size: f32,
) -> f32 {
    let own = Type {
        p: ty.p,
        st: ty.st,
        small: 1.0,
    };
    let w = button_width(ty, tall, size);
    let r = Rect::from_min_max(ty.st.p(at.x - w, at.y - tall), ty.st.p(at.x, at.y));
    let re = hit(ui, r, "open-chat", "Open chat");
    #[cfg(test)]
    super::full::seen::note(
        "button",
        Rect::from_min_max(pos2(at.x - w, at.y - tall), pos2(at.x, at.y)),
    );
    let dy = if re.is_pointer_button_down_on() {
        1.0
    } else if re.hovered() {
        -1.0
    } else {
        0.0
    };
    crate::kit::path::fill(
        ty.p,
        &Path::rounded(r.translate(vec2(0.0, dy)), r.height() * 0.5),
        c.red,
    );
    own.put(
        at.x - w * 0.5,
        at.y - tall * 0.5 + size * 0.3 + dy,
        End::Mid,
        "Open chat",
        BOLD,
        size,
        c.on_red,
    );
    if re.clicked() {
        cx.act(LookAction::OpenChat);
    }
    w
}

/// The way back from the past. `at`: the right end of its baseline. Returns its width.
fn link(ui: &mut Ui, ty: &Type, cx: &mut Cx, c: &Colours, at: egui::Pos2, size: f32) -> f32 {
    let w = ty.width("Back to now", ITALIC_BOLD, size);
    let r = Rect::from_min_max(
        ty.st.p(at.x - w - 6.0, at.y - size - 3.0),
        ty.st.p(at.x + 6.0, at.y + 6.0),
    );
    let re = hit(ui, r, "back-to-now", "Back to now");
    ty.put(
        at.x,
        at.y,
        End::Right,
        "Back to now",
        ITALIC_BOLD,
        size,
        c.ink,
    );
    let y = ty.st.p(0.0, at.y + 3.5).y;
    ty.p.hline(
        ty.st.p(at.x - w, 0.0).x..=ty.st.p(at.x, 0.0).x,
        y,
        egui::Stroke::new(1.0, if re.hovered() { c.ink } else { c.blank }),
    );
    if re.clicked() {
        cx.act(LookAction::GoLive);
    }
    w
}

/// The fermata: hold here. It calls for three seconds, then stands still.
fn sign(ty: &Type, cx: &mut Cx, c: &Colours, on: f32, at: (f32, f32), big: f32, ppp: f32) {
    let call = cx.t01(on, 0.0, 3.0);
    let beat = 1.0 + 0.05 * (on * 5.2).sin() * (1.0 - call);
    let r = big * mix(0.3, 1.0, ease::spring(cx.t01(on, 0.0, 0.9))) * beat;
    #[cfg(test)]
    super::full::seen::note("sign", super::ask::covers(at.0, at.1, r));
    let mut pen = Pen::new(ppp, ty.st.k, ty.st.rect.min);
    pen::fermata(
        &mut pen,
        &Affine {
            a: r,
            d: r,
            e: at.0,
            f: at.1,
            ..Affine::ID
        },
        c.red,
    );
    ty.p.add(Shape::Mesh(pen.done()));
}

/// Whether what the big word is about is a command whose marks must be read exactly.
fn has_marks(story: &Story, target: &str) -> bool {
    let run = match &story.needs {
        Some(n) => n.permission && n.kind == Kind::Run,
        None => story.mood == Mood::Working && story.now.kind == Kind::Run,
    };
    run && !block::simple(target)
}

/// Two short lines: who else is at work or what came out, and the lines written so far.
fn corner(story: &Story) -> (String, String) {
    let t = &story.totals;
    let mut second = String::new();
    if t.add + t.del > 0 {
        second = crate::story::plus_minus(t.add, t.del);
    }
    let busy: Vec<&str> = story
        .helpers()
        .filter(|(_, a)| !a.done())
        .map(|(_, a)| a.name.as_str())
        .collect();
    let first = match (story.mood, busy.as_slice()) {
        (Mood::Done | Mood::Stopped | Mood::Failed, _) => t
            .tests
            .filter(|_| story.mood == Mood::Done)
            .map_or(String::new(), |t| {
                if t.failed > 0 {
                    format!("{} failed, {} passed", t.failed, t.passed)
                } else {
                    format!("{} tests passed", t.passed)
                }
            }),
        (_, _) if story.quiet => detail(story),
        (_, [a]) => format!("with {}", super::words::short(a, 18)),
        (_, [a, b]) => format!(
            "with {} and {}",
            super::words::short(a, 12),
            super::words::short(b, 12)
        ),
        (_, [])
            if matches!(
                story.now.kind,
                Kind::Run | Kind::Search | Kind::Web | Kind::Tool
            ) =>
        {
            detail(story)
        }
        (_, []) => String::new(),
        (_, more) => format!("with {} helpers", more.len()),
    };
    (first, second)
}

/// On a tall card: the code or output, under a line.
fn below(ty: &Type, cx: &mut Cx, c: &Colours, k: &Cut, hush: f32, used: f32) {
    let story = cx.story;
    let b = Rect::from_min_max(
        pos2(k.plate.left() + 14.0, k.low),
        pos2(k.plate.right() - 14.0, k.plate.bottom() - 8.0),
    );
    let ink = crate::kit::blend(c.ink, c.hush, hush);
    let y = ty.st.p(0.0, b.top() + 3.0).y;
    let rule = |c| {
        ty.p.hline(
            ty.st.p(b.left(), 0.0).x..=ty.st.p(b.right(), 0.0).x,
            y,
            egui::Stroke::new(1.0, c),
        )
    };
    let area = Rect::from_min_max(
        ty.st.p(b.left(), b.top() + 10.0 + used),
        ty.st.p(b.right(), b.bottom()),
    );
    if used > 0.0 && b.height() - used < 44.0 {
        rule(ink);
        return;
    }
    let waits = story.mood == Mood::Needs;
    let code_at = story.code().and_then(|c| c.step).map_or(0, |s| s + 1);
    let printed = story
        .term
        .as_ref()
        .filter(|t| !(waits && t.open) && t.step + 1 > code_at && !t.lines.is_empty());
    if let Some(t) = printed {
        rule(ink);
        let s = crate::kit::code::TermStyle {
            face: MONO,
            size: ty.pt(12.0),
            lead: 1.45,
            ink,
            good: ink,
            bad: ink,
        };
        super::full::bars(ty, t, area, &s, ink);
        term(
            ty.p,
            area,
            t,
            &crate::kit::code::TermStyle {
                bad: c.paper[0],
                ..s
            },
        );
    } else if let Some(d) = story.code().cloned() {
        rule(ink);
        code(
            ty.p,
            area,
            &d,
            &line_style(c, ink, ty.pt(12.0), 1.45, false),
            cx,
        );
    } else if !story.steps.is_empty() {
        rule(ink);
        // What it did so far, the latest last.
        let row = ty.units(14.0) * 1.5;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rows = (((b.height() - 8.0 - used) / row).floor() as usize).max(1);
        let mut y = b.top() + 8.0 + used + row * 0.72;
        for (i, s) in story
            .steps
            .iter()
            .enumerate()
            .skip(story.steps.len().saturating_sub(rows))
        {
            let past = super::full::past(story, i, s);
            let w = if past.is_empty() {
                0.0
            } else {
                ty.put(b.left(), y, End::Left, past, ITALIC, 14.0, ink) + 6.0
            };
            ty.put_in(
                b.left() + w,
                y,
                End::Left,
                &s.target,
                super::full::face_of(s),
                if super::full::face_of(s) == MONO {
                    12.5
                } else {
                    14.0
                },
                b.width() - w,
                ink,
            );
            y += row;
        }
    }
}
