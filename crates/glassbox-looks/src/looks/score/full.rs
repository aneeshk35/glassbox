//! The whole window: one engraved sheet.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use egui::{
    Color32, ColorImage, Mesh, Painter, Pos2, Rect, Sense, Shape, TextureHandle, TextureOptions,
    Ui, pos2, vec2,
};

use super::ask::{self, Ask, Want};
use super::block::{self, Block, Kind as Set, Letters, Space, block};
use super::labels::{Label, Many, Style};
use super::layout::{
    self, EDGE, Grid, HELPER, LEAD, NAME, SIZE, SIZE_MONO, label_y, more_words, stave_name,
};
use super::pen::{self, Pen};
use super::plan::{self, Caps, Fig, LANES, Plan, System, compact};
use super::sheet::{Colours, Cut, Page};
use super::stave::{Curve, KNOTS, PLUCK_S, Pluck, Ruler, Warp, Wet, figure, slur};
use super::words::{BOLD, End, Giant, ITALIC, ITALIC_BOLD, MONO, TEXT, Type, giant_width};
use crate::host::{Cx, LookAction};
use crate::kit::code::{CodeStyle, Syntax, TermStyle, code, term, verdict};
use crate::kit::{Affine, Glide, Path, Stage, blend, drag, ease, fade, hit, mix};
use crate::story::{Kind, Mood, SETTLED, Step, Story, clock};

/// The page as it was drawn last, for what glides and what can be drawn again unchanged.
#[derive(Default)]
pub struct Sheet {
    plan: Option<(u64, [Caps; 2], Plan)>,
    curve: Option<Curve>,
    /// Where every step of a line stands now: by line and step.
    at: HashMap<(usize, u64), [f32; 2]>,
    head: Glide,
    low: Glide,
    pitch: Glide,
    hush: Glide,
    /// The task and line on show, and when the page turned to it (egui's clock).
    line: Option<(u64, usize)>,
    turned: f64,
    /// The stave as it was when the page turned.
    before: Option<Curve>,
    verb: Giant,
    target: Giant,
    fitted: Option<(u64, Block)>,
    ask: Option<(u64, Option<Ask>)>,
    /// The giant words, and the steps they came with.
    said: [(String, Option<usize>); 2],
    /// The sheet and its rim.
    paper: Option<(u64, [Arc<Mesh>; 2])>,
    marks: Option<(u64, Arc<Mesh>)>,
    old: Option<(u64, Arc<Mesh>)>,
    words: Option<(u64, Vec<Label>)>,
    grain: Option<TextureHandle>,
}

pub fn key(parts: impl FnOnce(&mut std::hash::DefaultHasher)) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    parts(&mut h);
    h.finish()
}
fn bits(h: &mut impl Hasher, v: impl IntoIterator<Item = f32>) {
    for f in v {
        f.to_bits().hash(h);
    }
}

/// Everything about the line of music on show that the parts of the page need.
struct Now<'a> {
    st: Stage,
    c: Colours,
    page: Page,
    sys: &'a System,
    /// The line's number, counted from 0, and how many there are.
    index: usize,
    curve: Curve,
    pitch: f32,
    head: f32,
    /// Places of the items, as they are this moment.
    xs: Vec<[f32; 2]>,
    /// Where the written part ends.
    end: f32,
    /// 0..=1: it is over, so the page rests.
    over: f32,
    /// 0..=1: how clearly words stand at the notes; they come back once a new line is in place.
    here: f32,
    hush: f32,
    /// The size of the words at the notes, as it came out, and how much bigger than designed.
    word: f32,
    grow: f32,
    /// Nothing is written yet.
    empty: bool,
}

impl Now<'_> {
    fn ink(&self) -> Color32 {
        blend(self.c.ink, self.c.hush, self.hush)
    }
    fn y(&self, x: f32) -> f32 {
        self.curve.y(x)
    }
    fn s(&self, x: f32) -> f32 {
        self.curve.s(x)
    }
    /// The middle line of a stave.
    fn lane_y(&self, lane: usize, x: f32) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        let l = lane as f32;
        self.y(x) + l * self.pitch * self.s(x)
    }
    fn swell(&self) -> (f32, f32, f32) {
        if self.empty {
            return (self.head, 0.0, 84.0);
        }
        let amount = 0.34 - 0.2 * ((self.head / self.page.cut.w - 0.45) / 0.4).clamp(0.0, 1.0);
        (
            self.head,
            amount * (1.0 - self.over),
            84.0 * (self.page.cut.w / 1440.0).clamp(0.7, 1.4),
        )
    }
}

impl Sheet {
    #[allow(clippy::too_many_lines)]
    pub fn draw(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let k = (rect.width() / 1440.0).min(rect.height() / 900.0).max(0.62);
        let st = Stage::fit(ui, rect, rect.width() / k, rect.height() / k);
        let ppp = ui.pixels_per_point();
        let c = Colours::of(cx);
        let story = cx.story;
        self.sheet(ui, &st, &c);

        // The music, and the line of it on show.
        let long = |s: &Sheet| s.plan.as_ref().is_some_and(|p| p.2.systems.len() > 1);
        let mut cut = Cut {
            w: st.w,
            h: st.h,
            straight: cx.choice("stave") == "straight",
            column: cx.on("column"),
            foot: if cx.legend || long(self) { 30.0 } else { 8.0 },
            letter: st.font(NAME, 11.0) * cx.small / st.k * 0.49,
            zoom: 1.0,
            lanes: 0,
            low: false,
        };
        let caps = layout::caps(cut);
        if self
            .plan
            .as_ref()
            .is_none_or(|p| p.0 != story.rev || p.1 != caps)
        {
            self.plan = Some((story.rev, caps, layout::music(story, caps)));
        }
        cut.foot = if cx.legend || long(self) { 30.0 } else { 8.0 };
        let Some((_, _, music)) = self.plan.take() else {
            return;
        };
        let index = layout::on_show(&music);
        let Some(sys) = music.systems.get(index) else {
            return;
        };
        let carried = sys.spans.iter().any(|s| s.carried);
        let lanes = sys.spans.iter().map(|s| s.lane).max().unwrap_or(0);
        let [zoom, wide] = layout::zoom(&music, &caps[0]);
        (cut.zoom, cut.lanes) = (zoom, lanes);
        let grow = 1.0 + (zoom - 1.0) * 0.32;
        // A question that needs room gets it: then the music stands at the foot of the page.
        let ask = self.question(ui.painter(), cx, &st, ppp, |low| {
            Page::new(Cut { low, ..cut }, index > 0, carried)
        });
        cut.low = ask.as_ref().is_some_and(|a| a.low);
        let page = Page::new(cut, index > 0, carried);

        // A line that filled up moves away and the next one begins.
        let line = (story.task_id, index);
        if self.line != Some(line) {
            let next = self.line.is_some_and(|l| l.0 == line.0 && l.1 + 1 == index);
            self.turned = if next && !cx.jump {
                cx.time
            } else {
                cx.time - f64::from(SETTLED)
            };
            self.before = self.curve;
            self.line = Some(line);
            if !next {
                self.curve = None;
                self.at.clear();
            }
        }
        #[allow(clippy::cast_possible_truncation)]
        let turn = ease::both(cx.t01((cx.time - self.turned) as f32, 0.0, 0.9));
        let mut moving = turn < 1.0;
        let curve = self.glide_curve(cx, page.curve, &mut moving);

        // Places along the line.
        let done = matches!(story.mood, Mood::Done | Mood::Stopped | Mood::Failed);
        let r = page.ruler();
        let fit = layout::spread(
            sys,
            &page.caps(page.x[0]),
            done && !story.replay && index + 1 == music.systems.len(),
            wide,
        );
        let place = |q: f32| if q < 0.0 { EDGE } else { r.x(q * fit) };
        // The sign that says "hold", where it has the most room.
        let hold = ask.as_ref().map(|a| {
            let i = sys
                .items
                .iter()
                .rposition(|i| i.fig == Fig::Silent && !i.ahead);
            let taken = ask::taken(&a.boxes, &page, sys, &place, grow);
            let big = if cut.straight { 118.0 } else { 154.0 } * (st.w / 1440.0).clamp(0.7, 1.5);
            let from = i
                .and_then(|i| sys.items.get(i))
                .map_or(page.x[0], |i| place(i.q[0]));
            let to = match i.and_then(|i| sys.items.get(i)) {
                Some(i) if i.lane > 0 => page.lanes_to,
                _ => st.w,
            };
            let x = ask::hold(&page, from, to, big, &taken);
            Hold {
                item: i,
                x,
                from,
                taken,
                big,
            }
        });
        let xs = self.glide_places(cx, index, sys, &place, hold.as_ref(), &mut moving);
        let head = self.head_at(cx, sys, &xs, turn);
        let end = xs
            .iter()
            .zip(&sys.items)
            .filter(|(_, i)| !i.ahead)
            .map(|(x, _)| x[1])
            .fold(page.x[0], f32::max);
        let pitch_to = page.pitch_of(sys, &place);
        let pitch = self.pitch.to(cx, pitch_to, 0.12, 0.02);
        moving |= (pitch - pitch_to).abs() > 0.02;
        let hush = self.hush.to(
            cx,
            f32::from(u8::from(story.mood == Mood::Needs)),
            0.12,
            0.01,
        );
        let over = if done && !story.replay {
            ease::both(cx.t01(story.mood_on, 0.0, 0.6))
        } else {
            0.0
        };
        moving |= over > 0.0 && over < 1.0;
        let word = Type {
            p: ui.painter(),
            st,
            small: cx.small,
        }
        .units(SIZE * grow);
        let now = Now {
            st,
            c,
            page,
            sys,
            index,
            curve,
            pitch,
            head,
            xs,
            end,
            over,
            here: ((turn - 0.45) / 0.55).clamp(0.0, 1.0),
            hush,
            word,
            grow,
            empty: story.mood == Mood::Empty,
        };

        // How low the music reaches where the page is a column.
        let low = {
            #[allow(clippy::cast_precision_loss)]
            let l = lanes as f32 * page_pitch(&now) + 2.0;
            let c = &now.page.curve;
            // Where the staves of helpers are as long as the page, they may end lower than they
            // begin.
            let foot = |x: f32| c.y(x) + l * c.s(x);
            let far = if lanes > 0 { foot(st.w - 60.0) } else { 0.0 };
            let y = foot(60.0).max(far) + 44.0;
            self.low.to(cx, y, 0.12, 0.3)
        };
        let code_box = now.page.code(low);
        let list_box = now.page.files(low).filter(|b| {
            !(now.page.wide && sys.spans.iter().any(|s| place(s.q[0]) < b.right() + 30.0))
        });

        let p = ui.painter().clone();
        let ty = Type {
            p: &p,
            st,
            small: cx.small,
        };

        // Under everything that can be pressed: the staves themselves.
        self.touch_staves(ui, cx, &now);
        self.older(ui, cx, &now, &music, turn, ppp);
        // Under every word and button.
        if let Some(h) = &hold {
            sign(&p, cx, &now, h, ppp);
        }
        let blocks = self.giant(&p, cx, &now, ask.as_ref(), ppp);
        self.place_labels(&ty, cx, &now, &place, code_box, list_box, &blocks);
        self.marks(&p, cx, &now, &place, &blocks, turn, moving, ppp);
        playhead(ui, &ty, cx, &now, &blocks, turn, ppp);
        self.labels(&ty, cx, &now);
        names(&ty, cx, &now, &place);
        if let Some(b) = code_box {
            column(ui, &ty, cx, &now, b);
        }
        if let Some(b) = list_box {
            files(&ty, cx, &now, b);
        }
        helpers_code(&ty, cx, &now, &place);
        top(ui, &ty, cx, &now);
        footer(ui, &ty, cx, &now, &music);
        if let Some(a) = &ask {
            question(ui, &ty, cx, &now, a);
        }
        self.plan = Some((story.rev, caps, music));
        if self.at.len() > 600 {
            self.at.retain(|k, _| k.0 + 1 >= index);
        }
    }

    /// Paper, its grain and the dent of the plate.
    fn sheet(&mut self, ui: &Ui, st: &Stage, c: &Colours) {
        let k = key(|h| {
            bits(h, [st.w, st.h, st.k, st.rect.min.x, st.rect.min.y]);
            c.paper.hash(h);
            ui.pixels_per_point().to_bits().hash(h);
        });
        let ppp = ui.pixels_per_point();
        if self.paper.as_ref().is_none_or(|p| p.0 != k) {
            let mut ink = crate::kit::Ink::new(ppp);
            let r = Rect::from_min_max(st.p(14.0, 14.0), st.p(st.w - 14.0, st.h - 14.0));
            rim(&mut ink, r, st.s(5.0), st.line(1.5), c);
            self.paper = Some((k, [plate(st, c, ppp, 0.0), ink.into_mesh()]));
        }
        let p = ui.painter();
        if let Some((_, [m, _])) = &self.paper {
            p.add(Shape::Mesh(m.clone()));
        }
        let grain = self.grain.get_or_insert_with(|| grain(ui));
        paint_grain(p, grain, st.rect, c.grain, ppp);
        if let Some((_, [_, m])) = &self.paper {
            p.add(Shape::Mesh(m.clone()));
        }
    }

    fn glide_curve(&mut self, cx: &mut Cx, to: Curve, moving: &mut bool) -> Curve {
        let Some(from) = self.curve.filter(|_| !cx.jump && !cx.still) else {
            self.curve = Some(to);
            return to;
        };
        if from == to {
            return to;
        }
        let far = (0..KNOTS)
            .map(|i| (from.y[i] - to.y[i]).abs().max((from.x[i] - to.x[i]).abs()))
            .fold(0.0, f32::max);
        let c = if far < 0.3 {
            to
        } else {
            from.mix(&to, 1.0 - (-cx.dt / 0.2).exp())
        };
        if c != to {
            *moving = true;
            cx.frame(crate::host::Pace::Full);
        }
        self.curve = Some(c);
        c
    }

    fn glide_places(
        &mut self,
        cx: &mut Cx,
        line: usize,
        sys: &System,
        place: &dyn Fn(f32) -> f32,
        hold: Option<&Hold>,
        moving: &mut bool,
    ) -> Vec<[f32; 2]> {
        let k = 1.0 - (-cx.dt / 0.1).exp();
        let mut more = false;
        let xs = sys
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| {
                let mut to = [place(it.q[0]), place(it.q[1])];
                if let Some(h) = hold.filter(|h| h.item == Some(i)) {
                    // Its bar is as long as the wait, and the sign stands over the middle.
                    to[1] = (2.0 * h.x - to[0]).max(to[0] + 1.0);
                }
                let e = self.at.entry((line, it.seq)).or_insert(to);
                for i in 0..2 {
                    let d = to[i] - e[i];
                    if cx.jump || cx.still || d.abs() < 0.3 {
                        e[i] = to[i];
                    } else {
                        e[i] += d * k;
                        more = true;
                    }
                }
                *e
            })
            .collect();
        if more {
            *moving = true;
            cx.frame(crate::host::Pace::Full);
        }
        xs
    }

    /// Where the music is being written (or, looking back, was).
    fn head_at(&mut self, cx: &mut Cx, sys: &System, xs: &[[f32; 2]], turn: f32) -> f32 {
        let story = cx.story;
        let start = xs.first().map_or(80.0, |x| x[0]);
        let written: Vec<_> = sys.items.iter().zip(xs).filter(|(i, _)| !i.ahead).collect();
        let end = written.iter().map(|(_, x)| x[1]).fold(start, f32::max);
        let to = if story.replay {
            times(story, sys, xs).x(story.now_ms)
        } else {
            let open = written
                .iter()
                .filter_map(|(i, _)| i.i.and_then(|i| story.steps.get(i)))
                .filter(|s| s.open())
                .map(Step::progress)
                .fold(1.0, f32::min);
            let last = written.last().map_or(start, |(_, x)| x[0]);
            let silent = written.last().is_some_and(|(i, _)| i.fig == Fig::Silent);
            let from = last + 6.0;
            if silent {
                last + 9.0
            } else {
                mix(from.min(end), end, open)
            }
        };
        if turn < 0.05 {
            self.head.put(to);
        }
        self.head.to(cx, to, 0.09, 0.4)
    }

    /// Notes and staves of the line on show.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn marks(
        &mut self,
        p: &Painter,
        cx: &mut Cx,
        now: &Now,
        place: &dyn Fn(f32) -> f32,
        blocks: &[Rect],
        turn: f32,
        moving: bool,
        ppp: f32,
    ) {
        let story = cx.story;
        let (sys, st) = (now.sys, &now.st);
        // What made the strings move.
        let mut plucks: [Vec<Pluck>; LANES + 1] = std::array::from_fn(|_| Vec::new());
        let mut fresh = moving;
        for (it, x) in sys.items.iter().zip(&now.xs) {
            let Some(s) = it.i.and_then(|i| story.steps.get(i)) else {
                continue;
            };
            if it.ahead {
                continue;
            }
            let (hard, off) = pluck_of(s, &it.fig);
            for (age, hard, x) in [
                (s.on, hard, x[0] + 8.0),
                (s.off.unwrap_or(SETTLED), off, x[1]),
            ] {
                if age < PLUCK_S && hard > 0.0 {
                    cx.t01(age, 0.0, PLUCK_S);
                    fresh |= !cx.still;
                    if !cx.still {
                        plucks[it.lane].push(Pluck::new(x, age, hard));
                    }
                }
            }
        }
        let mut joins: [f32; LANES + 1] = [1.0; LANES + 1];
        for s in &sys.spans {
            let on = s
                .who
                .first()
                .and_then(|w| story.agents.get(*w))
                .map_or(SETTLED, |a| a.on);
            if !s.carried && on < 1.3 {
                joins[s.lane] = ease::back(cx.t01(on, 0.0, 1.1));
                fresh = true;
            }
        }
        let slur_on = now.over > 0.0 && matches!(story.mood, Mood::Done);
        let slur_t = if slur_on {
            ease::both(cx.t01(story.mood_on, 0.1, 1.5))
        } else {
            0.0
        };
        fresh |= slur_on && slur_t < 1.0;

        let k = key(|h| {
            (story.rev, cx.legend, now.index).hash(h);
            bits(
                h,
                [
                    st.w,
                    st.h,
                    st.k,
                    st.rect.min.x,
                    st.rect.min.y,
                    now.pitch,
                    now.hush,
                    now.over,
                    ppp,
                ],
            );
            // Half a unit is less than anyone can see of a head that creeps along.
            bits(h, [(now.head * 2.0).round()]);
            now.c.ink.hash(h);
            now.c.paper.hash(h);
            bits(h, now.curve.y.iter().chain(&now.curve.s).copied());
        });
        if !fresh
            && let Some((had, m)) = &self.marks
            && *had == k
        {
            p.add(Shape::Mesh(m.clone()));
            return;
        }

        let mut pen = Pen::new(ppp, st.k, st.rect.min);
        let ink = now.ink().gamma_multiply(turn);
        let blank = blend(now.c.blank, now.c.paper[0], 0.25 * now.over);
        let warp = |lane: usize| {
            #[allow(clippy::cast_precision_loss)]
            let l = lane as f32;
            Warp {
                curve: &now.curve,
                off: l * now.pitch * joins[lane],
                size: if lane == 0 { 1.0 } else { HELPER },
                plucks: &plucks[lane],
                swell: now.swell(),
            }
        };
        // The staves, with the shadow they throw.
        let left = if sys.spans.iter().any(|s| s.carried) {
            place(sys.brackets.first().map_or(0.0, |b| b.0))
        } else {
            15.0
        };
        let last = closing(sys, now, story);
        let right = st.w - 15.0;
        let main = warp(0);
        let mut runs: Vec<(usize, [f32; 2], f32, f32)> =
            vec![(0, [left, last.unwrap_or(right)], now.head, 0.0)];
        if let Some(x) = last {
            // Paper that stays empty after the end.
            if x < right - 30.0 && !now.page.cut.straight {
                runs.push((0, [x + now.s(x) * 1.2, right], 0.0, 1.0));
            }
        }
        for s in &sys.spans {
            let on = s
                .who
                .first()
                .and_then(|w| story.agents.get(*w))
                .map_or(SETTLED, |a| a.on);
            let grow = if s.carried {
                1.0
            } else {
                ease::out(cx.t01(on, 0.0, 1.0))
            };
            let (a, b) = (place(s.q[0]), place(s.q[1]));
            let b = if s.ended { b } else { now.page.lanes_to.max(b) };
            runs.push((
                s.lane,
                [a, mix(a + 4.0, b, grow)],
                now.head.max(if s.ended { b } else { a }),
                0.0,
            ));
        }
        let shift = vec2(3.0, 7.0) * (now.s(now.page.cut.w * 0.5) / 12.0).min(1.3);
        for (lane, x, _, thin) in &runs {
            if *thin == 0.0 {
                warp(*lane).strings(
                    &mut pen,
                    *x,
                    f32::INFINITY,
                    now.c.shadow.gamma_multiply(turn),
                    Color32::TRANSPARENT,
                    shift,
                    1.7,
                    [0.0, 0.0],
                );
            }
        }
        for (lane, x, head, thin) in &runs {
            let rest = if *thin > 0.0 {
                fade(blank, 0.34 * now.over)
            } else {
                blank
            };
            let run = if *lane > 0 && *head < x[1] - 1.0 {
                60.0
            } else {
                0.0
            };
            warp(*lane).strings(
                &mut pen,
                *x,
                *head,
                ink,
                rest.gamma_multiply(turn),
                egui::Vec2::ZERO,
                1.0,
                [0.0, run],
            );
        }
        // How the line begins.
        let clef_x = if left > 20.0 {
            left + now.s(left) * 2.7
        } else {
            54.0_f32.max(17.0 + 2.75 * now.s(54.0))
        };
        pen::treble(&mut pen, &main.at(clef_x, 0.0, 0.92), ink);
        for (q, low) in &sys.brackets {
            let x = place(*q);
            let low = warp((*low).min(LANES));
            let age = sys
                .spans
                .iter()
                .filter(|s| (s.q[0] - q).abs() < 0.1)
                .filter_map(|s| s.who.first().and_then(|w| story.agents.get(*w)))
                .map(|a| a.on)
                .fold(SETTLED, f32::min);
            let c = fade(ink, if *q < 0.0 { 1.0 } else { cx.t01(age, 0.0, 0.8) });
            bracket(&mut pen, &main, &low, x, c);
        }
        for s in &sys.spans {
            let on = s
                .who
                .first()
                .and_then(|w| story.agents.get(*w))
                .map_or(SETTLED, |a| a.on);
            let c = fade(ink, if s.carried { 1.0 } else { cx.t01(on, 0.1, 0.8) });
            let w = warp(s.lane);
            let x = place(s.q[0]);
            let x = x + w.s(x) * 1.7;
            match s.lane {
                1 => pen::alto(&mut pen, &w.at(x, 0.0, 1.0), c),
                2 => pen::bass(&mut pen, &w.at(x, 0.0, 1.0), c),
                _ => pen::drums(&mut pen, &w.at(x, 0.0, 1.0), c),
            }
            if s.ended {
                let x = place(s.q[1]);
                w.bar(&mut pen, x - w.s(x) * 0.6, [-2.0, 2.0], 0.14, ink);
                w.bar(&mut pen, x - w.s(x) * 0.1, [-2.0, 2.0], 0.42, ink);
            }
        }
        for b in &sys.bars {
            let x = place(b.q);
            let c = if x > now.head + 1.0 {
                fade(ink, 0.3)
            } else {
                ink
            };
            if !b.silent {
                main.bar(&mut pen, x, [-2.0, 2.0], 0.14, c);
            }
            if b.heavy {
                main.bar(&mut pen, x - main.s(x) * 0.5, [-2.0, 2.0], 0.14, c);
            }
        }
        // The notes.
        for (it, x) in sys.items.iter().zip(&now.xs) {
            let s = it.i.and_then(|i| plan::step(story, i));
            let (on, open) = s.map_or((SETTLED, false), |s| {
                (if it.ahead { SETTLED } else { s.on }, s.open() && !it.ahead)
            });
            let w = warp(it.lane);
            let c = if it.ahead { fade(ink, 0.26) } else { ink };
            let upto = if it.ahead {
                f32::INFINITY
            } else if open && it.fig != Fig::Silent {
                now.head
            } else if on < 0.7 {
                // It is over already: written quickly, but written.
                mix(x[0], x[1] + 4.0, ease::both(cx.t01(on, 0.0, 0.7)))
            } else {
                f32::INFINITY
            };
            if let Fig::Call { who: Some(a) } = &it.fig
                && !it.ahead
            {
                call(&mut pen, now, &warp, *a, it, *x, place, on, fade(ink, 0.9));
            }
            figure(
                &mut pen,
                &w,
                it,
                *x,
                Wet {
                    upto,
                    age: on,
                    open: open || on < 0.7,
                    small: false,
                },
                c,
            );
        }
        if let Some(x) = last {
            let c = fade(ink, now.over);
            if story.mood == Mood::Done {
                main.bar(&mut pen, x - main.s(x) * 0.3, [-2.0, 2.0], 0.6, c);
                main.bar(&mut pen, x - main.s(x) * 0.95, [-2.0, 2.0], 0.16, c);
            } else {
                pen::broken_off(&mut pen, &main.at(x + main.s(x) * 0.9, 0.0, 1.0), c);
            }
        }
        if slur_t > 0.0 {
            let from = now
                .xs
                .get(usize::from(now.xs.len() > 6) * 2)
                .map_or(now.page.x[0], |x| x[0]);
            let said = self
                .words
                .iter()
                .flat_map(|w| &w.1)
                .filter(|l| l.above && l.item < 5);
            let from = said
                .filter_map(|l| now.xs.get(l.item).map(|x| x[0] + l.dx + l.w + 8.0))
                .fold(from, f32::max);
            let to = now.end - now.s(now.end) * 1.4;
            if to - from > 140.0 {
                let calm = Warp {
                    plucks: &[],
                    swell: (0.0, 0.0, 1.0),
                    ..warp(0)
                };
                // Over every word that stands above the stave.
                let mut high = if now.page.cut.straight { 6.2_f32 } else { 4.6 };
                for (l, x) in self
                    .words
                    .iter()
                    .flat_map(|w| &w.1)
                    .filter(|l| l.above && l.lane == 0)
                    .filter_map(|l| now.xs.get(l.item).map(|x| (l, x[0] + l.dx)))
                {
                    for x in [x, x + l.w * 0.5, x + l.w] {
                        let u = ((x - from) / (to - from)).clamp(0.02, 0.98);
                        let bow = (4.0 * u * (1.0 - u)).powf(0.62);
                        #[allow(clippy::cast_precision_loss)]
                        let rows = (l.row + l.lines.len()) as f32 * now.word * LEAD;
                        let need = 3.6 + l.lift + rows / now.s(x);
                        high = high.max(((need - mix(2.9, 4.6, u)) / bow).min(8.0));
                    }
                }
                // But under the giant ones.
                for b in blocks {
                    for i in 1..16u8 {
                        let u = f32::from(i) / 16.0;
                        let x = mix(from, to, u);
                        if x > b.left() - 12.0 && x < b.right() + 12.0 {
                            let bow = (4.0 * u * (1.0 - u)).powf(0.62);
                            let free = (now.y(x) - b.bottom() - 12.0) / now.s(x);
                            high = high.min((free - mix(2.9, 4.6, u)) / bow);
                        }
                    }
                }
                let high = high.max(0.6);
                slur(
                    &mut pen,
                    &calm,
                    [from, to],
                    [-2.9, -4.6],
                    high,
                    0.34,
                    slur_t,
                    ink,
                );
            }
        }
        let m = pen.done();
        p.add(Shape::Mesh(m.clone()));
        self.marks = (!fresh).then_some((k, m));
    }

    /// Lines written before: smaller, above, and the one just finished moving there.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn older(&mut self, ui: &mut Ui, cx: &mut Cx, now: &Now, music: &Plan, turn: f32, ppp: f32) {
        if now.index == 0 || now.page.small.is_empty() {
            self.old = None;
            return;
        }
        let story = cx.story;
        let [a, b] = now.page.small_x;
        let n = now.page.small.len().min(now.index);
        let k = key(|h| {
            (story.rev, now.index, n).hash(h);
            bits(
                h,
                [
                    now.st.w,
                    now.st.h,
                    now.st.k,
                    now.st.rect.min.x,
                    now.st.rect.min.y,
                    now.hush,
                    ppp,
                ],
            );
            for c in &now.page.small {
                bits(h, c.y.iter().chain(&c.s).copied());
            }
            now.c.ink.hash(h);
            now.c.paper.hash(h);
        });
        let ty = Type {
            p: &ui.painter().clone(),
            st: now.st,
            small: cx.small,
        };
        let mut pen = Pen::new(ppp, now.st.k, now.st.rect.min);
        let fresh = turn < 1.0 || self.old.as_ref().is_none_or(|o| o.0 != k);
        for i in 0..n {
            let line = now.index - 1 - i;
            let (Some(sys), Some(to)) = (music.systems.get(line), now.page.small.get(i)) else {
                continue;
            };
            // The line just finished comes from where it was written; the others move up by one.
            let from = if i == 0 {
                self.before.unwrap_or(*to)
            } else {
                now.page.small.get(i - 1).copied().unwrap_or(*to)
            };
            let curve = if turn < 1.0 { from.mix(to, turn) } else { *to };
            let (small, bars, len) = compact(sys);
            let x0 = a + (curve.s(a) * 5.0).max(ty.width("Bar 88", ITALIC, 12.5) + 5.0);
            let r = Ruler::new(to, x0, b);
            let fit = (r.len() / len.max(1.0)).min(1.25);
            let place = |q: f32| r.x(q * fit);
            #[allow(clippy::cast_precision_loss)]
            let quiet = 0.22 + 0.13 * i as f32 + 0.45 * now.hush;
            let c = blend(
                now.c.ink,
                now.c.paper[0],
                if i == 0 { mix(0.0, quiet, turn) } else { quiet },
            );
            let end = place(len) + 6.0;
            if fresh {
                let warp = Warp {
                    curve: &curve,
                    off: 0.0,
                    size: 1.0,
                    plucks: &[],
                    swell: (0.0, 0.0, 1.0),
                };
                let left = if i == 0 { mix(15.0, a, turn) } else { a };
                let right = if i == 0 {
                    mix(now.st.w - 15.0, end, turn)
                } else {
                    end
                };
                warp.strings(
                    &mut pen,
                    [left, right],
                    f32::INFINITY,
                    c,
                    c,
                    egui::Vec2::ZERO,
                    0.8,
                    [0.0, 0.0],
                );
                pen::treble(&mut pen, &warp.at(left + curve.s(left) * 2.6, 0.0, 0.92), c);
                for q in &bars {
                    warp.bar(&mut pen, place(*q), [-2.0, 2.0], 0.14, c);
                }
                warp.bar(&mut pen, right, [-2.0, 2.0], 0.14, c);
                // The staves of helpers stay behind and fade; their notes come back on the one.
                let part = |lane: usize| {
                    if i == 0 && lane > 0 && turn < 1.0 {
                        (1.0 - 2.0 * turn).abs()
                    } else {
                        1.0
                    }
                };
                let apart = if i == 0 && turn < 0.5 { now.pitch } else { 0.0 };
                for lane in (1..=LANES).filter(|_| apart > 0.0) {
                    let at = sys
                        .items
                        .iter()
                        .filter(|it| it.lane == lane)
                        .filter_map(|it| self.at.get(&(line, it.seq)))
                        .fold([f32::MAX, 0.0_f32], |v, x| [v[0].min(x[0]), v[1].max(x[1])]);
                    if at[0] < at[1] {
                        #[allow(clippy::cast_precision_loss)]
                        let w = Warp {
                            curve: &curve,
                            off: lane as f32 * apart,
                            size: HELPER,
                            plucks: &[],
                            swell: (0.0, 0.0, 1.0),
                        };
                        w.strings(
                            &mut pen,
                            [at[0] - 40.0, at[1] + 12.0],
                            f32::INFINITY,
                            fade(c, part(lane)),
                            c,
                            egui::Vec2::ZERO,
                            0.8,
                            [30.0, 0.0],
                        );
                    }
                }
                for (it, q) in sys.items.iter().zip(&small) {
                    let to = [place(q[0]), place(q[1])];
                    let was = (i == 0 && turn < 1.0)
                        .then(|| self.at.get(&(line, it.seq)).copied())
                        .flatten()
                        .unwrap_or(to);
                    let x = [mix(was[0], to[0], turn), mix(was[1], to[1], turn)];
                    #[allow(clippy::cast_precision_loss)]
                    let lane = it.lane as f32;
                    let w = Warp {
                        off: lane * apart,
                        size: if it.lane == 0 {
                            1.0
                        } else {
                            mix(HELPER, 0.72, if i == 0 { turn } else { 1.0 })
                        },
                        ..Warp {
                            curve: &curve,
                            off: 0.0,
                            size: 1.0,
                            plucks: &[],
                            swell: (0.0, 0.0, 1.0),
                        }
                    };
                    figure(
                        &mut pen,
                        &w,
                        it,
                        x,
                        Wet {
                            upto: f32::INFINITY,
                            age: SETTLED,
                            open: false,
                            small: true,
                        },
                        fade(c, part(it.lane)),
                    );
                }
            }
            if turn > 0.6 {
                let y = curve.y(a) - 4.9 * curve.s(a) - 3.0;
                ty.put(
                    a - 2.0,
                    y,
                    End::Left,
                    &format!("Bar {}", sys.first_bar),
                    ITALIC,
                    12.5,
                    fade(now.c.quiet, (turn - 0.6) * 2.5),
                );
            }
            // Press or drag along an older line to go back into it.
            let xs: Vec<[f32; 2]> = small.iter().map(|q| [place(q[0]), place(q[1])]).collect();
            for part in 0..3u8 {
                let t = |k: u8| mix(a, end, f32::from(k) / 3.0);
                let (l, r) = (t(part), t(part + 1));
                let y = curve.y(l).min(curve.y(r)) - 4.5 * curve.s(l);
                let y2 = curve.y(l).max(curve.y(r)) + 3.0 * curve.s(l);
                let area = Rect::from_min_max(now.st.p(l, y), now.st.p(r, y2));
                let re = ui.interact(
                    area,
                    ui.scope_id().with(("older", line, part)),
                    Sense::click_and_drag(),
                );
                let re = re.on_hover_cursor(egui::CursorIcon::PointingHand);
                press(cx, &re, &now.st, |x| times(story, sys, &xs).ms(x));
                tell(re, story, sys, &xs, &now.st);
            }
        }
        let turned = music.systems.len().min(now.index).saturating_sub(n);
        if let Some(c) = now.page.small.get(..n).and_then(<[_]>::last)
            && turned > 0
            && turn >= 1.0
            && !story.replay
        {
            let y = c.y(b) - 7.0 * c.s(b) - 6.0;
            let bars = music
                .systems
                .get(turned)
                .map_or(1, |s| s.first_bar)
                .saturating_sub(1);
            if y > 62.0 {
                ty.put(
                    b,
                    y.max(74.0),
                    End::Right,
                    &if bars == 1 {
                        "Bar 1 on an earlier page".to_owned()
                    } else {
                        format!("Bars 1 to {bars} on earlier pages")
                    },
                    ITALIC,
                    12.5,
                    now.c.quiet,
                );
            }
        }
        if fresh {
            let m = pen.done();
            ui.painter().add(Shape::Mesh(m.clone()));
            self.old = (turn >= 1.0).then_some((k, m));
        } else if let Some((_, m)) = &self.old {
            ui.painter().add(Shape::Mesh(m.clone()));
        }
    }

    /// Presses on the stave go to that moment.
    #[allow(clippy::unused_self)]
    fn touch_staves(&self, ui: &mut Ui, cx: &mut Cx, now: &Now) {
        const PARTS: u8 = 10;
        let story = cx.story;
        let (a, b) = (now.page.x[0] - 20.0, now.end.max(now.head) + 16.0);
        for part in 0..PARTS {
            let t = |k: u8| mix(a, b, f32::from(k) / f32::from(PARTS));
            let (l, r) = (t(part), t(part + 1));
            let lanes = now
                .sys
                .spans
                .iter()
                .zip(std::iter::repeat(now.pitch))
                .filter(|(s, _)| {
                    let r2 = now.page.ruler();
                    r2.x(s.q[0]) < r && r2.x(s.q[1]) > l
                })
                .map(|(s, _)| s.lane)
                .max()
                .unwrap_or(0);
            let top = now.y(l).min(now.y(r)) - 5.0 * now.s(l);
            let low = now.lane_y(lanes, l).max(now.lane_y(lanes, r)) + 3.4 * now.s(r);
            let area = Rect::from_min_max(now.st.p(l, top), now.st.p(r, low));
            let re = ui.interact(
                area,
                ui.scope_id().with(("stave", part)),
                Sense::click_and_drag(),
            );
            let re = re.on_hover_cursor(egui::CursorIcon::PointingHand);
            press(cx, &re, &now.st, |x| times(story, now.sys, &now.xs).ms(x));
            tell(re, story, now.sys, &now.xs, &now.st);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn place_labels(
        &mut self,
        ty: &Type,
        cx: &Cx,
        now: &Now,
        place: &dyn Fn(f32) -> f32,
        code: Option<Rect>,
        files: Option<Rect>,
        blocks: &[Rect],
    ) {
        let story = cx.story;
        let many = match cx.choice("labels") {
            "important" => Many::Important,
            "none" => Many::None,
            _ => Many::All,
        };
        let k = key(|h| {
            (story.rev, now.index).hash(h);
            (many as u8).hash(h);
            bits(
                h,
                [
                    now.st.w,
                    now.st.h,
                    now.st.k,
                    cx.small,
                    now.grow,
                    now.page.lanes_to,
                    place(10.0),
                    place(40.0),
                ],
            );
            bits(h, now.page.curve.y.iter().chain(&now.page.curve.s).copied());
            bits(
                h,
                blocks
                    .iter()
                    .chain(&code)
                    .chain(&files)
                    .flat_map(|b| [b.left(), b.top(), b.right(), b.bottom()]),
            );
        });
        if self.words.as_ref().is_none_or(|w| w.0 != k) {
            let grid = Grid {
                page: &now.page,
                sys: now.sys,
                later: now.index > 0,
                place,
                row: now.word * LEAD,
                name: ty.units(NAME * now.grow) / now.word,
                code,
                files,
                blocks,
            };
            let measure = |s: &str, style: Style| {
                ty.width(
                    s,
                    face(style, false),
                    now.grow
                        * if style == Style::Mono {
                            SIZE_MONO
                        } else {
                            SIZE
                        },
                )
            };
            self.words = Some((k, grid.labels(story, many, &measure)));
        }
    }

    fn labels(&self, ty: &Type, cx: &mut Cx, now: &Now) {
        let story = cx.story;
        let row = now.word * LEAD;
        let Some((_, ls)) = &self.words else { return };
        for l in ls {
            let (Some(it), Some(x)) = (now.sys.items.get(l.item), now.xs.get(l.item)) else {
                continue;
            };
            let Some(s) = it.i.and_then(|i| story.steps.get(i)) else {
                continue;
            };
            let x = x[0] + l.dx;
            let t = cx.t01(s.on, 0.0, 0.4);
            let c = if it.fig == Fig::Silent {
                now.c.red
            } else {
                now.ink()
            };
            let c = fade(c, t * now.here);
            let line = |x: f32| {
                label_y(
                    &now.page,
                    now.pitch,
                    l.lane,
                    l.above,
                    x,
                    row,
                    l.row,
                    l.lines.len(),
                    l.lift,
                )
            };
            // Notes being written are bigger, and push their words down.
            let (at, much, wide) = now.swell();
            let near = (at.clamp(x, x + l.w.max(0.0)) - at) / wide;
            let push = if l.above {
                0.0
            } else {
                much * 2.4 * now.s(x) * (-near * near).exp()
            };
            let y = line(x) + push + (1.0 - ease::out(t)) * 7.0;
            // The upright line of the timeline goes behind the words.
            if now.over < 1.0 && now.head > x - 5.0 && now.head < x + l.w + 5.0 {
                let mut pen = Pen::new(ty.p.pixels_per_point(), now.st.k, now.st.rect.min);
                let (a, b) = (
                    (now.head - 9.0).max(x - 3.0),
                    (now.head + 12.0).min(x + l.w + 3.0),
                );
                #[allow(clippy::cast_precision_loss)]
                let h = l.lines.len() as f32 * row;
                let q = |x1: f32, d: f32| pos2(x1, line(x1) + d);
                let paper = blend(now.c.paper[0], now.c.paper[1], 0.5);
                pen.band(
                    &[q(a, -row * 0.86), q(b, -row * 0.86)],
                    &[q(a, h - row * 0.66), q(b, h - row * 0.66)],
                    paper,
                );
                ty.p.add(Shape::Mesh(pen.done()));
            }
            for (i, words) in l.lines.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let y = y + i as f32 * row;
                let mut dx = 0.0;
                for (text, style) in words {
                    let size = now.grow
                        * if *style == Style::Mono {
                            SIZE_MONO
                        } else {
                            SIZE
                        };
                    let f = face(*style, s.active || it.fig == Fig::Silent);
                    ty.lean(x + dx, y, &|d| line(x + dx + d) - line(x), text, f, size, c);
                    dx += ty.width(text, face(*style, false), size);
                }
            }
        }
    }

    /// The question as it is laid out, when the agent waits.
    fn question(
        &mut self,
        p: &Painter,
        cx: &Cx,
        st: &Stage,
        ppp: f32,
        page: impl Fn(bool) -> Page,
    ) -> Option<Ask> {
        let Some(n) = &cx.story.needs else {
            self.ask = None;
            return None;
        };
        let slanted = cx.choice("words") == "italic";
        let usual = page(false);
        let k = key(|h| {
            (&n.ask, &n.what, &n.why, n.permission, slanted).hash(h);
            (cx.legend, usual.small.len(), usual.cut.lanes).hash(h);
            bits(h, [st.w, st.h, st.k, cx.small, ppp, usual.cut.foot]);
            bits(h, usual.curve.y.iter().chain(&usual.curve.s).copied());
        });
        if self.ask.as_ref().is_none_or(|a| a.0 != k) {
            let ty = Type {
                p,
                st: *st,
                small: 1.0,
            };
            let u = usual.u.max(0.86);
            let a = ask::ask(&Want {
                needs: n,
                page: &page,
                letters: &Letters::new(p),
                small: cx.small,
                least: ty.units(1.0) * cx.small,
                verb: giant_width(&cx.story.now.verb, slanted, 1.0),
                button: ty.width("Open chat", BOLD, 25.0 * u) + 76.0 * u,
            });
            self.ask = Some((k, a));
        }
        self.ask.as_ref().and_then(|a| a.1.clone())
    }

    /// The two giant lines. Returns the boxes they take.
    #[allow(clippy::too_many_lines)]
    fn giant(
        &mut self,
        p: &Painter,
        cx: &mut Cx,
        now: &Now,
        ask: Option<&Ask>,
        ppp: f32,
    ) -> Vec<Rect> {
        let story = cx.story;
        let (st, u) = (&now.st, now.page.u);
        let slanted = cx.choice("words") == "italic";
        let c = if ask.is_some() { now.c.red } else { now.c.ink };
        let (verb, target) = say(story);
        let x = ask::X;
        let widest = if now.index > 0 && !now.page.small.is_empty() {
            now.page.small_x[0] - x - 34.0
        } else {
            0.62 * st.w
        };
        let part = ask.map_or(1.0, |a| a.verb);
        let full = 172.0 * u * part;
        let size = full * (widest / giant_width(&verb, slanted, full).max(1.0)).min(1.0);
        let base = 82.0 + 148.0 * u * part;
        self.verb.set(
            st,
            ppp,
            std::slice::from_ref(&verb),
            slanted,
            x - 2.0,
            base,
            size,
            size,
            c,
        );
        let ty = Type {
            p,
            st: *st,
            small: 1.0,
        };
        let detail = if ask.is_some() {
            String::new()
        } else {
            detail(story)
        };
        // Below it the stave rises: whatever is written must stay clear of it.
        let page = &now.page;
        let clear = |x: f32, y: f32| y < page.curve.y(x) - 6.6 * page.curve.s(x);
        if let Some(a) = ask {
            if self.fitted.as_ref().is_none_or(|f| f.1 != a.what) {
                self.fitted = Some((0, a.what.clone()));
            }
        } else {
            let kind = match story.mood {
                Mood::Working if story.now.kind == Kind::Run && !block::simple(&target) => {
                    Set::Code
                }
                Mood::Working if story.now.kind != Kind::Think => Set::Name,
                _ => Set::Prose,
            };
            let k = key(|h| {
                (target.as_str(), kind, slanted, detail.is_empty()).hash(h);
                bits(h, [st.w, st.h, st.k, widest]);
                bits(h, page.curve.y.iter().chain(&page.curve.s).copied());
            });
            if self.fitted.as_ref().is_none_or(|f| f.0 != k) {
                // Letters of the verb that hang down.
                let tail = verb.contains(['g', 'p', 'q', 'y', 'j']) && target.chars().count() > 15;
                let room = |y: f32| {
                    let w = ask::room(page, x, y);
                    w.min(widest)
                };
                let more = if detail.is_empty() { 12.0 } else { 38.0 } * u.max(0.8);
                let b = block(
                    &target,
                    kind,
                    &Space {
                        x: x + 4.0,
                        top: base + if tail { 50.0 } else { 38.0 } * u,
                        room: &room,
                        u,
                        least: ty.units(1.0),
                    },
                    &Letters::new(p),
                    &|foot| clear(x + 200.0, foot + more),
                    0.0,
                );
                self.fitted = Some((k, b.unwrap_or_default()));
            }
        }
        let Some((_, b)) = &self.fitted else {
            return Vec::new();
        };
        let set: &[String] = if b.code { &[] } else { &b.rows };
        self.target
            .set(st, ppp, set, true, x + 4.0, b.first, b.size, b.lead, c);
        // Only words that changed are written again.
        let on = story.now.on;
        let mut part = [1.0; 2];
        for (i, text) in [&verb, &target].into_iter().enumerate() {
            let had = &mut self.said[i];
            if had.0 != *text {
                *had = (text.clone(), story.now.step);
            }
            if had.1 == story.now.step {
                #[allow(clippy::cast_precision_loss)]
                let long = 0.42 + 0.14 * i as f32;
                part[i] = mix(0.12, 1.0, ease::out(cx.t01(on, 0.0, long)));
            }
        }
        let [a, z] = part;
        self.verb.paint(p, st, a);
        self.target.paint(p, st, z);
        let mut boxes = self.verb.boxes.clone();
        if b.code {
            let mut y = b.first;
            for r in &b.rows {
                let w = ty.put(x + 4.0, y, End::Left, r, MONO, b.size, fade(c, z));
                boxes.push(Rect::from_min_max(
                    pos2(x, y - b.size * 0.76),
                    pos2(x + 4.0 + w, y + b.size * 0.24),
                ));
                y += b.lead;
            }
        } else {
            boxes.extend(self.target.boxes.iter().copied());
        }
        if let Some(a) = ask {
            boxes.extend(a.boxes.iter().skip(1).copied());
        }

        // One quiet line of detail.
        if !detail.is_empty() {
            let below = if b.rows.is_empty() {
                self.verb.bottom() + 20.0
            } else {
                b.foot()
            };
            let y = below + 28.0 * u.max(0.8);
            let units = 21.0 * u.max(0.85);
            let room = (ask::room(page, x + 6.0, y + units * 0.3) - 6.0).clamp(180.0, 700.0);
            let w = ty.put_in(
                x + 6.0,
                y,
                End::Left,
                &detail,
                TEXT,
                units,
                room,
                fade(now.c.quiet, z),
            );
            boxes.push(Rect::from_min_max(pos2(x, y - units), pos2(x + w, y + 6.0)));
        }
        boxes
    }
}

/// Where the sign that says "hold" stands.
struct Hold {
    /// The bar it waits in, an index in [`System::items`].
    item: Option<usize>,
    x: f32,
    from: f32,
    /// What it must not touch, and how big it may be.
    taken: Vec<Rect>,
    big: f32,
}

/// The fermata over the silent bar: hold here. Never on anything that must be read or pressed.
fn sign(p: &Painter, cx: &mut Cx, now: &Now, h: &Hold, ppp: f32) {
    let Some(n) = &cx.story.needs else { return };
    let x = h
        .item
        .and_then(|i| now.xs.get(i))
        .map_or(h.x.max(h.from), |x| mix(x[0], x[1], 0.5));
    // It calls for three seconds, then holds still.
    let on = n.on;
    let call = cx.t01(on, 0.0, 3.0);
    let arrive = ease::spring(cx.t01(on, 0.0, 0.9));
    let beat = 1.0 + 0.045 * (on * 5.2).sin() * (1.0 - call);
    let foot = ask::foot(&now.curve, x);
    let most = ask::radius(x, foot, now.page.cut.w, h.big, &h.taken);
    if most < 10.0 {
        return;
    }
    let r = (mix(now.s(x) * 1.5, most, arrive) * beat).min(most * 1.05);
    #[cfg(test)]
    seen::note("sign", ask::covers(x, foot, r));
    let mut pen = Pen::new(ppp, now.st.k, now.st.rect.min);
    let m = Affine {
        a: r,
        d: r,
        e: x,
        f: foot,
        ..Affine::ID
    };
    pen::fermata(&mut pen, &m, now.c.red);
    p.add(Shape::Mesh(pen.done()));
}

/// The question, the reason, and the way to the chat.
fn question(ui: &mut Ui, ty: &Type, cx: &mut Cx, now: &Now, a: &Ask) {
    let Some(n) = &cx.story.needs else { return };
    let st = &now.st;
    let t = ease::out(cx.t01(n.on, 0.1, 0.4));
    let words = Type {
        small: 1.0,
        p: ty.p,
        st: *st,
    };
    for (rows, face) in [(&a.ask, BOLD), (&a.why, TEXT)] {
        for (y, r) in rows {
            words.put(58.0, *y, End::Left, r, face, a.size, fade(now.c.ink, t));
        }
    }
    let r = Rect::from_min_max(
        st.p(a.button.left(), a.button.top()),
        st.p(a.button.right(), a.button.bottom()),
    );
    let re = hit(ui, r, "open-chat", "Open chat");
    #[cfg(test)]
    {
        seen::note("button", a.button);
        for b in &a.boxes {
            seen::note("question", *b);
        }
    }
    let push = if re.is_pointer_button_down_on() {
        2.0
    } else if re.hovered() {
        -2.0
    } else {
        0.0
    };
    let r = r.translate(vec2(0.0, st.s(push)));
    crate::kit::path::fill(
        ty.p,
        &Path::rounded(r, r.height() * 0.5),
        fade(now.c.red, t),
    );
    let at = st.back(r.center());
    let size = 25.0 * now.page.u.max(0.86);
    words.put(
        at.x,
        at.y + size * 0.3,
        End::Mid,
        "Open chat",
        BOLD,
        size,
        fade(now.c.on_red, t),
    );
    if re.clicked() {
        cx.act(LookAction::OpenChat);
    }
}

/// What was drawn where, for tests.
#[cfg(test)]
pub mod seen {
    use std::cell::RefCell;

    use egui::Rect;

    thread_local! {
        static SEEN: RefCell<Vec<(&'static str, Rect)>> = const { RefCell::new(Vec::new()) };
    }
    pub fn note(what: &'static str, r: Rect) {
        SEEN.with_borrow_mut(|s| s.push((what, r)));
    }
    pub fn take() -> Vec<(&'static str, Rect)> {
        SEEN.with_borrow_mut(std::mem::take)
    }
}

fn page_pitch(now: &Now) -> f32 {
    now.page.pitch(0.34 * now.page.cut.w, 1)
}

fn face(style: Style, bold: bool) -> crate::kit::Face {
    match (style, bold) {
        (Style::Plain, false) => TEXT,
        (Style::Plain, true) => BOLD,
        (Style::Italic, false) => ITALIC,
        (Style::Italic, true) => ITALIC_BOLD,
        (Style::Mono, _) => MONO,
    }
}

/// Where the stave ends when the music is over.
fn closing(sys: &System, now: &Now, story: &Story) -> Option<f32> {
    let over = matches!(story.mood, Mood::Done | Mood::Stopped | Mood::Failed)
        && !story.replay
        && !sys.items.is_empty();
    over.then(|| mix(now.st.w - 15.0, now.end + now.s(now.end) * 0.4, now.over))
}

/// The line that leads from the note that called a helper to its stave.
#[allow(clippy::too_many_arguments)]
fn call<'a>(
    pen: &mut Pen,
    now: &Now,
    warp: &dyn Fn(usize) -> Warp<'a>,
    who: usize,
    it: &plan::Item,
    x: [f32; 2],
    place: &dyn Fn(f32) -> f32,
    on: f32,
    c: Color32,
) {
    let Some(span) = now
        .sys
        .spans
        .iter()
        .find(|s| s.who.first() == Some(&who) && !s.carried)
    else {
        return;
    };
    let t = if on > 0.9 { 1.0 } else { ease::both(on / 0.7) };
    let (main, low) = (warp(it.lane), warp(span.lane));
    let mut x = x;
    if place(span.q[0]) - x[0] > 90.0 {
        // Called in long before: the lines would sweep over the page. They start at the last calls.
        let calls = now.sys.items.iter().zip(&now.xs).filter(|(i, _)| {
            matches!(i.fig, Fig::Call { .. }) && i.lane == it.lane && i.q[0] < span.q[0]
        });
        let calls: Vec<_> = calls.map(|c| *c.1).collect();
        let lanes = now
            .sys
            .spans
            .iter()
            .filter(|s| (s.q[0] - span.q[0]).abs() < 0.1)
            .count();
        x = calls
            .get((calls.len() + span.lane).saturating_sub(lanes + 1))
            .copied()
            .unwrap_or(x);
    }
    let s = main.s(x[0]);
    let a = pos2(x[0] + s * 0.7, main.y(x[0], 1.4));
    let bx = place(span.q[0]) - s * 1.0;
    let b = pos2(bx, low.base(bx));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = (24.0 * t).ceil() as usize;
    if n < 2 {
        return;
    }
    pen.ribs((0..=n).map(|i| {
        #[allow(clippy::cast_precision_loss)]
        let u = i as f32 / 24.0;
        let at = pos2(mix(a.x, b.x, u * u), mix(a.y, b.y, u));
        let d = vec2((b.x - a.x) * 2.0 * u, b.y - a.y).normalized();
        (
            super::pen::Rib {
                at,
                across: d.rot90(),
                half: 0.6,
            },
            c,
        )
    }));
}

/// The bracket that ties staves together.
fn bracket(pen: &mut Pen, top: &Warp, low: &Warp, x: f32, c: Color32) {
    let w = top.s(x);
    let (y0, y1) = (top.y(x, -2.0), low.y(x, 2.0));
    pen.line(pos2(x + w * 0.3, y0), pos2(x + w * 0.3, y1), 0.14 * w, c);
    let bx = x - w * 0.3;
    pen.line(pos2(bx, y0 - w * 0.4), pos2(bx, y1 + w * 0.4), w * 0.5, c);
    for (y, d) in [(y0 - w * 0.4, -1.0f32), (y1 + w * 0.4, 1.0)] {
        let l = bx - w * 0.25;
        let q = |a: Pos2, b: Pos2, c: Pos2| -> Vec<Pos2> {
            (0..=8u8)
                .map(|i| {
                    let t = f32::from(i) / 8.0;
                    let u = 1.0 - t;
                    (a.to_vec2() * (u * u) + b.to_vec2() * (2.0 * u * t) + c.to_vec2() * (t * t))
                        .to_pos2()
                })
                .collect()
        };
        let tip = pos2(l + w * 1.7, y + d * w * 0.95);
        let a = q(pos2(l, y), pos2(l + w * 1.05, y + d * w * 0.1), tip);
        let b = q(
            pos2(l, y + d * w * 0.45),
            pos2(l + w * 0.85, y + d * w * 0.5),
            tip,
        );
        pen.band(&a, &b, c);
    }
}

/// How hard a step pulls at the strings when it begins and when it ends.
pub fn pluck_of(s: &Step, fig: &Fig) -> (f32, f32) {
    if *fig == Fig::Silent {
        return (0.7, 0.0);
    }
    match s.kind {
        Kind::Think => (0.16, 0.0),
        Kind::Prompt | Kind::Spawn => (0.5, 0.0),
        Kind::Run => (0.42, if s.failed() { 1.4 } else { 0.3 }),
        Kind::Reply => (1.0, 0.0),
        _ => (0.34, if s.failed() { 0.9 } else { 0.14 }),
    }
}

/// Times and places along a line.
pub struct Times(Vec<(f32, u64)>);

pub fn times(story: &Story, sys: &System, xs: &[[f32; 2]]) -> Times {
    let mut v: Vec<(f32, u64)> = Vec::with_capacity(sys.items.len() + 1);
    for (it, x) in sys.items.iter().zip(xs) {
        let t = v.last().map_or(0, |l| l.1).max(it.start_ms);
        v.push((v.last().map_or(f32::MIN, |l| l.0).max(x[0]), t));
    }
    let end = xs.iter().map(|x| x[1]).fold(0.0, f32::max);
    let t = sys
        .items
        .iter()
        .filter_map(|i| i.end_ms)
        .max()
        .unwrap_or(0)
        .max(if story.replay {
            0
        } else {
            story.end_ms.unwrap_or(story.now_ms)
        })
        .max(v.last().map_or(0, |l| l.1.saturating_add(1)));
    v.push((end.max(v.last().map_or(0.0, |l| l.0 + 1.0)), t));
    Times(v)
}

impl Times {
    pub fn ms(&self, x: f32) -> u64 {
        let i = self.0.partition_point(|p| p.0 <= x);
        let (Some(a), Some(b)) = (self.0.get(i.saturating_sub(1)), self.0.get(i)) else {
            return self.0.last().map_or(0, |p| p.1);
        };
        if i == 0 {
            return a.1;
        }
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let d = ((b.1 - a.1) as f32 * ((x - a.0) / (b.0 - a.0).max(0.01)).clamp(0.0, 1.0)) as u64;
        a.1.saturating_add(d)
    }
    pub fn x(&self, ms: u64) -> f32 {
        let i = self.0.partition_point(|p| p.1 <= ms);
        let (Some(a), Some(b)) = (self.0.get(i.saturating_sub(1)), self.0.get(i)) else {
            return self.0.last().map_or(0.0, |p| p.0);
        };
        if i == 0 {
            return a.0;
        }
        #[allow(clippy::cast_precision_loss)]
        let t = (ms - a.1) as f32 / (b.1 - a.1).max(1) as f32;
        mix(a.0, b.0, t)
    }
}

/// Goes to the moment under the pointer.
pub fn press(cx: &mut Cx, r: &egui::Response, st: &Stage, ms: impl Fn(f32) -> u64) {
    if (r.clicked() || r.dragged())
        && let Some(at) = r.interact_pointer_pos()
    {
        let ms = ms(st.back(at).x);
        let pos = cx.story.axis.pos(ms);
        cx.scrub(pos);
    }
}

/// Says in full what the note under the pointer is.
fn tell(r: egui::Response, story: &Story, sys: &System, xs: &[[f32; 2]], st: &Stage) {
    if !r.hovered() || r.dragged() {
        return;
    }
    let Some(at) = r.hover_pos().map(|p| st.back(p)) else {
        return;
    };
    let near = sys
        .items
        .iter()
        .zip(xs)
        .filter(|(_, x)| at.x >= x[0] - 4.0 && at.x <= x[1] + 4.0)
        .min_by_key(|(i, x)| (i.lane, OrdF((x[0] - at.x).abs())));
    let Some((i, s)) = near
        .and_then(|(i, _)| i.i)
        .and_then(|i| Some((i, plan::step(story, i)?)))
    else {
        return;
    };
    let what = if s.full.is_empty() {
        &s.target
    } else {
        &s.full
    };
    let past = past(story, i, s);
    let mut t = if past.is_empty() {
        what.clone()
    } else {
        format!("{past} {what}")
    };
    if !s.result.is_empty() && s.result != "ok" {
        t = format!("{t}\n{}", s.result);
    }
    r.on_hover_text_at_pointer(t);
}

#[derive(PartialEq)]
struct OrdF(f32);
impl Eq for OrdF {}
impl PartialOrd for OrdF {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for OrdF {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&o.0)
    }
}

/// What step `i` did, for a list. One that waits for permission did nothing yet.
pub fn past(story: &Story, i: usize, s: &Step) -> &'static str {
    let waits = |n: &crate::story::Needs| n.permission && n.step == Some(i);
    if s.open() && story.needs.as_ref().is_some_and(waits) {
        return match s.kind {
            Kind::Run => "Wants to run",
            Kind::Edit => "Wants to change",
            Kind::Read | Kind::Web => "Wants to read",
            Kind::Search => "Wants to search for",
            _ => "Wants to use",
        };
    }
    match (s.kind, s.open()) {
        (Kind::Prompt, _) => "You asked:",
        (Kind::Think | Kind::Reply, _) => "",
        (Kind::Read | Kind::Web, false) => "Read",
        (Kind::Search, false) => "Searched for",
        (Kind::Spawn, false) => "Started a helper:",
        (Kind::Edit, false) => {
            if s.verb == "Writing" {
                "Wrote"
            } else {
                "Edited"
            }
        }
        (Kind::Run, false) => "Ran",
        (Kind::Tool, false) => "Used",
        (Kind::Read | Kind::Web, true) => "Reading",
        (Kind::Search, true) => "Searching for",
        (Kind::Spawn, true) => "Starting a helper:",
        (Kind::Edit, true) => {
            if s.verb == "Writing" {
                "Writing"
            } else {
                "Editing"
            }
        }
        (Kind::Run, true) => "Running",
        (Kind::Tool, true) => "Using",
    }
}

/// The giant words and what they are about.
pub fn say(story: &Story) -> (String, String) {
    let n = &story.now;
    let target = match story.mood {
        Mood::Empty => "Ask, and it is written here".to_owned(),
        Mood::Done | Mood::Stopped if !story.reply.is_empty() => story.reply.clone(),
        // What was asked stands at the top already.
        Mood::Stopped => format!("by you, after {}", clock(story.elapsed_ms())),
        Mood::Working if n.kind == Kind::Spawn => {
            let who = story
                .now_step()
                .and_then(|s| s.spawned)
                .and_then(|a| story.agents.get(a));
            // Its name is known a moment later: no other words flash by before.
            who.map_or_else(
                || {
                    if n.on > 0.6 {
                        n.target.clone()
                    } else {
                        String::new()
                    }
                },
                |a| a.name.clone(),
            )
        }
        // What it said last, while it thinks.
        Mood::Working if n.target.is_empty() => match story.steps.last() {
            Some(s) if s.kind == Kind::Think => s.target.clone(),
            _ => String::new(),
        },
        _ => n.target.clone(),
    };
    (n.verb.clone(), target)
}

/// One plain line more about what it does now, or nothing.
pub fn detail(story: &Story) -> String {
    let n = &story.now;
    if story.quiet {
        return "Nothing heard for a while".to_owned();
    }
    if story.mood == Mood::Empty {
        return String::new();
    }
    if story.mood != Mood::Working {
        return String::new();
    }
    let Some(s) = story.now_step() else {
        return String::new();
    };
    let lines = |n: u32| {
        if n == 1 {
            "1 line".to_owned()
        } else {
            format!("{n} lines")
        }
    };
    let what = match s.kind {
        Kind::Edit if s.add + s.del > 0 => match (s.add, s.del) {
            (a, 0) => format!("{} added", lines(a)),
            (0, d) => format!("{} removed", lines(d)),
            (a, d) => format!("{} added, {d} removed", lines(a)),
        },
        Kind::Edit | Kind::Read => {
            let dir = s
                .file
                .and_then(|f| story.files.get(f))
                .map_or("", |f| f.dir.as_str());
            if dir.is_empty() {
                String::new()
            } else {
                format!("in {dir}")
            }
        }
        Kind::Run | Kind::Tool => match (s.tests, s.ok) {
            (Some(t), _) if t.failed > 0 => format!("{} failed, {} passed", t.failed, t.passed),
            (Some(t), _) => format!("{} passed", t.passed),
            (_, Some(false)) => "It failed".to_owned(),
            _ => story
                .term
                .as_ref()
                .filter(|t| Some(t.step) == n.step)
                .map_or(String::new(), |t| t.why.clone()),
        },
        Kind::Search => s.result.clone(),
        Kind::Web => "on the web".to_owned(),
        Kind::Spawn => s
            .spawned
            .and_then(|a| story.agents.get(a))
            .map_or(String::new(), |a| a.task.clone()),
        _ => String::new(),
    };
    match story.agents.get(n.agent) {
        Some(a) if n.agent > 0 && s.kind != Kind::Spawn => {
            if what.is_empty() {
                format!("{} does this", a.name)
            } else {
                format!("{what}, by {}", a.name)
            }
        }
        _ => what,
    }
}

/// The agents' names at their staves.
fn names(ty: &Type, cx: &mut Cx, now: &Now, place: &dyn Fn(f32) -> f32) {
    let story = cx.story;
    let c = now.ink();
    let left = if now.sys.spans.iter().any(|s| s.carried) {
        EDGE + 4.0
    } else {
        34.0
    };
    let y = now.y(left) - 5.4 * now.s(left);
    let w = ty.put(
        left,
        y,
        End::Left,
        story.main_name(),
        ITALIC_BOLD,
        19.0 * now.grow,
        c,
    );
    if now.index > 0 {
        ty.put(
            left + w,
            y,
            End::Left,
            &format!(", bar {}", now.sys.first_bar),
            ITALIC,
            15.0,
            now.c.quiet,
        );
    }
    for s in &now.sys.spans {
        let Some((name, more)) = stave_name(s, story) else {
            continue;
        };
        let on = s
            .who
            .first()
            .and_then(|w| story.agents.get(*w))
            .map_or(SETTLED, |a| a.on);
        let x = place(s.q[0]) + 8.0;
        let line = |x: f32| now.lane_y(s.lane, x) - now.s(x) * 2.9;
        let t = if s.carried {
            now.here
        } else {
            now.here * cx.t01(on, 0.0, 0.6)
        };
        ty.lean(
            x,
            line(x),
            &|d| line(x + d) - line(x),
            &name,
            ITALIC_BOLD,
            NAME,
            fade(c, t),
        );
        if more > 0 {
            let dx = ty.width(&name, ITALIC_BOLD, NAME) + 8.0;
            ty.lean(
                x + dx,
                line(x),
                &|d| line(x + dx + d) - line(x),
                &more_words(more),
                ITALIC,
                15.0,
                fade(now.c.quiet, t),
            );
        }
    }
}

/// The upright line that shows the moment, and that can be dragged through time.
fn playhead(ui: &mut Ui, ty: &Type, cx: &mut Cx, now: &Now, blocks: &[Rect], turn: f32, ppp: f32) {
    let story = cx.story;
    let (st, x) = (&now.st, now.head);
    let s = now.s(x);
    let lanes = now
        .sys
        .spans
        .iter()
        .filter(|l| {
            let r = now.page.ruler();
            r.x(l.q[0]) < x + 4.0 && (!l.ended || r.x(l.q[1]) > x)
        })
        .map(|l| l.lane)
        .max()
        // Past the end of the helpers' staves there is code.
        .filter(|_| x < now.page.lanes_to)
        .unwrap_or(0);
    let needs = story.mood == Mood::Needs;
    // Over three rows of words above the stave.
    let words = 3.4 * s + 3.0 * now.word * LEAD + 6.0;
    let tall = if needs {
        2.8 * s
    } else {
        (2.0 * s + 82.0_f32.min(7.6 * s)).max(words)
    };
    // Older lines above are left alone.
    let free = now
        .page
        .small
        .first()
        .filter(|_| x > now.page.small_x[0] - 24.0)
        .map_or(f32::INFINITY, |o| now.y(x) - o.y(x) - 2.6 * o.s(x) - 36.0);
    // So are the giant words: the clock stays under them.
    let under = blocks
        .iter()
        .filter(|b| b.left() < x + 26.0 && b.right() > x - 26.0)
        .map(|b| now.y(x) - b.bottom() - 40.0)
        .fold(f32::INFINITY, f32::min);
    let free = free.min(under);
    let tall = tall.min(free.max(4.4 * s));
    let (y0, y1) = (
        now.y(x) - tall,
        now.lane_y(lanes, x) + 2.0 * s + if needs { 8.0 } else { 13.0 },
    );
    let t = if story.mood == Mood::Empty {
        0.0
    } else {
        1.0 - now.over
    };
    let mut pen = Pen::new(ppp, st.k, st.rect.min);
    if needs {
        pen.line(pos2(x, y0), pos2(x, y1), 2.2, now.c.red);
    } else if t > 0.0 {
        let c = fade(now.c.ink, t);
        let own = if lanes > 0 { now.y(x) + 2.6 * s } else { y1 };
        pen.line(
            pos2(x + 4.0, y0 + 10.0),
            pos2(x + 4.0, own + 5.0),
            2.0,
            fade(now.c.shadow, t),
        );
        // Between the staves there are words: there it is only a hint.
        let goes_on = |lane: &usize| {
            let r = now.page.ruler();
            let on = |l: &plan::Span| {
                l.lane == *lane && r.x(l.q[0]) < x + 4.0 && (!l.ended || r.x(l.q[1]) > x)
            };
            now.sys.spans.iter().any(on)
        };
        for lane in (1..=lanes).filter(goes_on) {
            let y = now.lane_y(lane, x);
            let (a, z) = (y - 2.5 * s, y + 2.4 * s);
            let above = now.lane_y(lane - 1, x) + 2.6 * s;
            pen.line(pos2(x, above), pos2(x, a), 0.9, fade(c, 0.2 * turn));
            pen.line(pos2(x, a), pos2(x, z), 1.4, fade(c, turn));
        }
        let rib = |y: f32, half: f32| {
            (
                super::pen::Rib {
                    at: pos2(x, y),
                    across: vec2(1.0, 0.0),
                    half,
                },
                c,
            )
        };
        pen.ribs([rib(y0, 1.2), rib(own, 0.6)]);
        pen.oval(&Affine::ID, (x, y0), (8.4, 5.8), -0.38, c);
        if free > 4.4 * s {
            ty.put(
                x,
                y0 - 12.0,
                End::Mid,
                &clock(story.elapsed_ms()),
                BOLD,
                16.0,
                c,
            );
        }
    }
    ty.p.add(Shape::Mesh(pen.done()));
    let area = Rect::from_min_max(st.p(x - 15.0, y0 - 12.0), st.p(x + 15.0, y1));
    let r = drag(ui, area, "timeline", "Timeline");
    press(cx, &r, st, |x| times(story, now.sys, &now.xs).ms(x));
}

/// The top line: the project, what was asked, and the way back from the past.
fn top(ui: &mut Ui, ty: &Type, cx: &mut Cx, now: &Now) {
    let story = cx.story;
    let y = 60.0;
    let mut right = now.st.w - 44.0;
    if story.replay {
        let link = |ui: &mut Ui, right: f32, label: &str, id: &str, face| {
            let w = ty.width(label, face, 17.0);
            let r = Rect::from_min_max(
                now.st.p(right - w - 10.0, y - 24.0),
                now.st.p(right + 10.0, y + 12.0),
            );
            let re = hit(ui, r, id, label);
            ty.put(right, y, End::Right, label, face, 17.0, now.c.ink);
            let line = now.st.line(if re.hovered() { 1.6 } else { 1.0 });
            let c = if re.hovered() { now.c.ink } else { now.c.blank };
            ty.p.hline(
                now.st.p(right - w, 0.0).x..=now.st.p(right, 0.0).x,
                now.st.p(0.0, y + 7.0).y,
                egui::Stroke::new(line, c),
            );
            (w, re.clicked())
        };
        let (w, back) = link(ui, right, "Back to now", "back-to-now", ITALIC_BOLD);
        right -= w + 30.0;
        let (w, play) = link(
            ui,
            right,
            if cx.playing { "Pause" } else { "Play" },
            "play",
            ITALIC,
        );
        right -= w + 30.0;
        if back {
            cx.act(LookAction::GoLive);
        }
        if play {
            cx.act(LookAction::Play(!cx.playing));
        }
    }
    let project = if story.project.is_empty() {
        "GlassBox"
    } else {
        &story.project
    };
    let w = ty.put_in(56.0, y, End::Left, project, BOLD, 20.0, 260.0, now.c.ink);
    let asked = if story.prompt.is_empty() {
        &story.title
    } else {
        &story.prompt
    };
    let x = 56.0 + w + 18.0;
    ty.put_in(
        x,
        y,
        End::Left,
        asked,
        ITALIC,
        18.0,
        (right - x - 20.0).clamp(60.0, 720.0),
        now.c.quiet,
    );
}

/// The files, each with an oval: filled once it was changed.
fn files(ty: &Type, cx: &mut Cx, now: &Now, b: Rect) {
    let story = cx.story;
    if story.files.is_empty() {
        return;
    }
    let n = story.files.len();
    // A little closer when that shows them all.
    #[allow(clippy::cast_precision_loss)]
    let row =
        (b.height() / n as f32).clamp(ty.units(15.5) * 1.28, (ty.units(15.5) * 1.42).max(22.0));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = ((b.height() / row + 0.01).floor() as usize).clamp(1, 12);
    // The latest touched, in the order they came.
    let mut show: Vec<usize> = (0..n).collect();
    let shown = if n > rows {
        rows.saturating_sub(1).max(1)
    } else {
        n
    };
    if n > shown {
        show.sort_by_key(|i| {
            std::cmp::Reverse(story.files.get(*i).map(|f| (f.active.is_some(), f.step)))
        });
        show.truncate(shown);
        show.sort_unstable();
    }
    let mut pen = Pen::new(ty.p.pixels_per_point(), now.st.k, now.st.rect.min);
    let c = now.ink();
    let mut y = b.top() + row * 0.66;
    for f in show.iter().filter_map(|i| story.files.get(*i)) {
        let m = Affine {
            a: 8.6,
            d: 8.6,
            e: b.left() + 7.5,
            f: y - 5.0,
            ..Affine::ID
        };
        if f.edits > 0 {
            pen::head(&mut pen, &m, c)
        } else {
            pen::half(&mut pen, &m, c)
        }
        let mut counts = if f.edits == 0 {
            "read".to_owned()
        } else {
            crate::story::plus_minus(f.add, f.del)
        };
        if f.edits > 0 && f.add + f.del == 0 {
            counts = "changed".to_owned();
        }
        let w = ty.put(b.right(), y, End::Right, &counts, MONO, 13.2, c);
        let live = f.active.is_some();
        let face = if live { ITALIC_BOLD } else { TEXT };
        ty.put_in(
            b.left() + 24.0,
            y,
            End::Left,
            &name_in(ty, &f.name, face, 15.5, b.width() - w - 40.0),
            face,
            15.5,
            b.width() - w - 40.0,
            c,
        );
        y += row;
    }
    if n > shown {
        ty.put(
            b.left() + 24.0,
            y,
            End::Left,
            &format!("and {} more", n - shown),
            ITALIC,
            14.5,
            now.c.quiet,
        );
    }
    ty.p.add(Shape::Mesh(pen.done()));
}

/// The line each helper is writing, under their staves.
fn helpers_code(ty: &Type, cx: &mut Cx, now: &Now, place: &dyn Fn(f32) -> f32) {
    let story = cx.story;
    if !now.page.wide || !now.page.cut.column || now.sys.spans.is_empty() {
        return;
    }
    let row = ty.units(14.0) * 1.5;
    let who: Vec<_> = story
        .helpers()
        .filter(|(_, a)| !a.done() && a.code.is_some())
        .take(2)
        .collect();
    let x = now
        .sys
        .spans
        .iter()
        .map(|s| place(s.q[0]))
        .fold(f32::INFINITY, f32::min)
        - 30.0;
    let x = x.max(58.0);
    let low = now.sys.spans.iter().map(|s| {
        let x = place(s.q[0]);
        now.lane_y(s.lane, x) + 2.0 * now.s(x)
    });
    let low = low.fold(0.0, f32::max) + 40.0;
    #[allow(clippy::cast_precision_loss)]
    let top = now.page.foot - who.len() as f32 * row + 2.0;
    if top < low || !x.is_finite() {
        return;
    }
    let mut y = top + row * 0.5;
    for (i, a) in who {
        let Some(code) = story.code_of(i) else {
            continue;
        };
        let line = (0..code.lines.len())
            .filter_map(|i| code.shown(i))
            .take(code.head().0 + 1)
            // A lone bracket tells nothing.
            .filter(|l| l.chars().filter(|c| c.is_alphanumeric()).count() > 2)
            .last();
        let w = ty.put(
            x,
            y,
            End::Left,
            &super::words::short(&a.name, 12),
            ITALIC_BOLD,
            15.0,
            now.ink(),
        );
        if let Some(l) = line {
            let from = x + (w + 12.0).max(52.0);
            ty.put_in(
                from,
                y,
                End::Left,
                l.trim(),
                MONO,
                13.0,
                now.page.lanes_to - from,
                now.ink(),
            );
        }
        y += row;
    }
}

/// The key to the signs, and the whole session as one line once it is longer than the page.
fn footer(ui: &mut Ui, ty: &Type, cx: &mut Cx, now: &Now, music: &Plan) {
    let story = cx.story;
    let y = now.st.h - 30.0;
    let long = music.systems.len() > 1;
    let mut left_to = now.st.w - 40.0;
    if long {
        let a = (0.58 * now.st.w).max(now.st.w - 700.0);
        let b = now.st.w - 40.0;
        left_to = a - 30.0;
        ruler(ui, ty, cx, now, [a, b], y - 4.0);
    }
    if !cx.legend {
        return;
    }
    // Only signs that are on the page.
    let seen = |f: &dyn Fn(&plan::Item) -> bool| {
        let from = now.index.saturating_sub(now.page.small.len());
        music
            .systems
            .get(from..=now.index)
            .is_some_and(|s| s.iter().flat_map(|s| &s.items).any(|i| !i.ahead && f(i)))
    };
    let run = Fig::Run {
        notes: vec![(0.0, 1.0, 0), (1.3, 0.5, 0), (2.6, -0.5, 0)],
        beams: 2,
    };
    let all: [(Fig, f32, bool, &str, bool); 10] = [
        (
            Fig::Ask,
            2.0,
            false,
            "you ask",
            seen(&|i| i.fig == Fig::Ask),
        ),
        (
            Fig::Rest,
            2.2,
            false,
            "it speaks",
            seen(&|i| i.fig == Fig::Rest),
        ),
        (
            Fig::Held { high: 0.5 },
            5.0,
            false,
            "read",
            seen(&|i| matches!(i.fig, Fig::Held { .. })),
        ),
        (
            Fig::Climb { n: 3 },
            4.4,
            false,
            "search",
            seen(&|i| matches!(i.fig, Fig::Climb { .. })),
        ),
        (
            Fig::Rolled,
            5.0,
            false,
            "web page",
            seen(&|i| i.fig == Fig::Rolled),
        ),
        (
            run,
            5.0,
            false,
            "edit",
            seen(&|i| matches!(i.fig, Fig::Run { .. })),
        ),
        (
            Fig::Drum { n: 2 },
            5.0,
            false,
            "command",
            seen(&|i| matches!(i.fig, Fig::Drum { .. })),
        ),
        (
            Fig::Odd,
            5.0,
            false,
            "other tool",
            seen(&|i| i.fig == Fig::Odd),
        ),
        (
            Fig::Call { who: None },
            2.2,
            false,
            "calls a helper",
            seen(&|i| matches!(i.fig, Fig::Call { .. })),
        ),
        (Fig::Rest, 3.6, true, "failed", seen(&|i| i.failed)),
    ];
    if all.iter().filter(|a| a.4).count() < 2 {
        return;
    }
    let s = 4.4;
    let mut pen = Pen::new(ty.p.pixels_per_point(), now.st.k, now.st.rect.min);
    let c = blend(now.c.quiet, now.c.paper[0], 0.12 + 0.25 * now.hush);
    let mut x = 58.0;
    for (fig, w, blot, word, on) in all {
        if !on {
            continue;
        }
        let wide = ty.width(word, ITALIC, 14.0);
        if x + w * s + wide + 8.0 > left_to {
            break;
        }
        let low = matches!(
            fig,
            Fig::Run { .. } | Fig::Drum { .. } | Fig::Odd | Fig::Ask | Fig::Call { .. }
        );
        let curve = Curve {
            #[allow(clippy::cast_precision_loss)]
            x: std::array::from_fn(|i| i as f32 * 1000.0),
            y: [y - 5.0 + if low { 5.0 } else { 0.0 }; KNOTS],
            s: [if matches!(fig, Fig::Rolled | Fig::Climb { .. }) {
                s * 0.72
            } else {
                s
            }; KNOTS],
        };
        let warp = Warp {
            curve: &curve,
            off: 0.0,
            size: 1.0,
            plucks: &[],
            swell: (0.0, 0.0, 1.0),
        };
        if blot {
            pen::blot(&mut pen, &warp.at(x + 6.0, 0.6, 0.62), 1.0, c);
        } else {
            let item = plan::Item {
                i: None,
                seq: 1,
                ahead: false,
                lane: 0,
                fig,
                failed: false,
                q: [0.0, w],
                w,
                start_ms: 0,
                end_ms: None,
            };
            let to = x + w * curve.s[0];
            figure(
                &mut pen,
                &warp,
                &item,
                [x, to],
                Wet {
                    upto: to + 9.0,
                    age: SETTLED,
                    open: false,
                    small: true,
                },
                c,
            );
        }
        x += w * s + 5.0;
        ty.put(x, y, End::Left, word, ITALIC, 14.0, c);
        x += wide + 20.0;
    }
    ty.p.add(Shape::Mesh(pen.done()));
    let _ = story;
}

/// The whole session on one thin line, to drag along.
fn ruler(ui: &mut Ui, ty: &Type, cx: &mut Cx, now: &Now, x: [f32; 2], y: f32) {
    let story = cx.story;
    let st = &now.st;
    let total = clock(
        story
            .axis
            .span()
            .1
            .saturating_sub(story.start_ms)
            .max(story.elapsed_ms()),
    );
    let w = ty.width(&total, MONO, 12.5);
    ty.put(x[1], y + 4.0, End::Right, &total, MONO, 12.5, now.c.quiet);
    let (a, b) = (x[0], x[1] - w - 12.0);
    let mut pen = Pen::new(ty.p.pixels_per_point(), st.k, st.rect.min);
    let at = |pos: f32| mix(a, b, pos.clamp(0.0, 1.0));
    let head = at(story.cursor());
    pen.line(pos2(a, y), pos2(head, y), 1.4, now.ink());
    if head < b {
        pen.line(pos2(head, y), pos2(b, y), 1.4, now.c.blank);
    }
    let mut last = f32::MIN;
    for (s, ahead) in story
        .steps
        .iter()
        .map(|s| (s, false))
        .chain(story.ahead.iter().map(|s| (s, true)))
    {
        let x = at(story.axis.pos(s.start_ms));
        let c = if ahead { now.c.blank } else { now.ink() };
        if s.kind == Kind::Prompt {
            pen.line(pos2(x, y - 9.0), pos2(x, y + 5.0), 1.8, c);
        } else if s.failed() {
            pen.disc(&Affine::ID, x, y - 5.0, 3.2, c);
        } else if x - last > 3.0 {
            pen.line(pos2(x, y - 4.0), pos2(x, y), 1.0, fade(c, 0.6));
            last = x;
        }
    }
    pen.oval(&Affine::ID, (head, y), (7.6, 5.2), -0.38, now.ink());
    ty.p.add(Shape::Mesh(pen.done()));
    let area = Rect::from_min_max(st.p(a - 10.0, y - 14.0), st.p(b + 10.0, y + 13.0));
    let r = drag(ui, area, "whole", "Timeline of the whole session");
    if (r.clicked() || r.dragged())
        && let Some(p) = r.interact_pointer_pos()
    {
        cx.scrub(((st.back(p).x - a) / (b - a).max(1.0)).clamp(0.0, 1.0));
    }
}

/// What the column on the right shows.
enum Shows {
    Sum,
    Code,
    Term,
    Finds,
    Log,
}

fn column(ui: &mut Ui, ty: &Type, cx: &mut Cx, now: &Now, b: Rect) {
    let story = cx.story;
    if story.mood == Mood::Empty {
        return;
    }
    let ink = now.ink();
    let code_at = story.code().and_then(|c| c.step).map_or(0, |s| s + 1);
    // A command that waits for permission has printed nothing: the code stays.
    let waits = story.mood == Mood::Needs;
    let term_at = story
        .term
        .as_ref()
        .filter(|t| !(waits && t.open))
        .map_or(0, |t| t.step + 1);
    let finds_at = story
        .finds
        .as_ref()
        .filter(|f| !f.items.is_empty())
        .map_or(0, |f| f.step + 1);
    let sum = sums(story);
    let shows = if story.mood == Mood::Done && !sum.is_empty() {
        Shows::Sum
    } else if finds_at > code_at.max(term_at) && matches!(story.now.kind, Kind::Search | Kind::Web)
    {
        Shows::Finds
    } else if term_at > code_at {
        Shows::Term
    } else if code_at > 0 {
        Shows::Code
    } else {
        Shows::Log
    };
    // A heading over a line.
    let (title, note) = match &shows {
        Shows::Sum => ("The whole piece".to_owned(), clock(story.elapsed_ms())),
        Shows::Code => story.code().map_or_else(Default::default, |c| {
            let path = c
                .file
                .and_then(|f| story.files.get(f))
                .map_or(c.name.clone(), |f| f.path.clone());
            (path, crate::story::plus_minus(c.added, c.removed))
        }),
        Shows::Term => story.term.as_ref().map_or_else(Default::default, |t| {
            let state = match (t.open, t.ok) {
                (true, _) => "running",
                (_, Some(true)) => "done",
                (_, Some(false)) => "failed",
                _ => "stopped",
            };
            let state = if t.tests.is_some_and(|t| t.failed == 0) && t.ok == Some(true) {
                "passed"
            } else {
                state
            };
            (
                t.cmd.lines().next().unwrap_or("").to_owned(),
                state.to_owned(),
            )
        }),
        Shows::Finds => story.finds.as_ref().map_or_else(Default::default, |f| {
            (f.query.clone(), format!("{} results", f.items.len()))
        }),
        Shows::Log if story.mood == Mood::Done => {
            ("The whole piece".to_owned(), clock(story.elapsed_ms()))
        }
        Shows::Log => ("So far".to_owned(), String::new()),
    };
    let y = b.top() + 24.0;
    let w = ty.put(b.right(), y, End::Right, &note, MONO, 14.0, ink);
    // A path too long for the line loses its first folders, not the name of the file.
    let mut title = title;
    if matches!(shows, Shows::Code) {
        let max = b.width() - w - 24.0;
        let wide = |s: &str| ty.width(s, ITALIC_BOLD, 21.0) > max;
        if wide(&title) {
            let mut rest = title.as_str();
            while let Some((_, r)) = rest.split_once('/')
                && wide(&format!("\u{2026}/{rest}"))
            {
                rest = r;
            }
            title = if rest.contains('/') {
                format!("\u{2026}/{rest}")
            } else {
                name_in(ty, rest, ITALIC_BOLD, 21.0, max)
            };
        }
    }
    // A command with marks is written as it was typed.
    let code_like = matches!(shows, Shows::Term) && !block::simple(&title);
    ty.put_in(
        b.left(),
        y,
        End::Left,
        &title,
        if code_like { MONO } else { ITALIC_BOLD },
        if code_like { 16.0 } else { 21.0 },
        b.width() - w - 24.0,
        ink,
    );
    let line = now.st.line(1.5);
    let ly = now.st.p(0.0, b.top() + 33.0).y;
    ty.p.hline(
        now.st.p(b.left(), 0.0).x..=now.st.p(b.right(), 0.0).x,
        ly,
        egui::Stroke::new(line, ink),
    );
    let inner = Rect::from_min_max(pos2(b.left(), b.top() + 42.0), b.max);
    let area = Rect::from_min_max(
        now.st.p(inner.left(), inner.top()),
        now.st.p(inner.right(), inner.bottom()),
    );
    match shows {
        Shows::Sum => totals(ty, cx, now, &sum, inner),
        Shows::Code => {
            let Some(c) = story.code().cloned() else {
                return;
            };
            code(
                ui.painter(),
                area,
                &c,
                &line_style(&now.c, ink, ty.pt(14.0), 1.56, true),
                cx,
            );
        }
        Shows::Term => {
            let Some(t) = story.term.clone() else { return };
            output(ty, cx, now, &t, inner, area);
        }
        Shows::Finds => {
            let row = 34.0_f32.max(ty.units(17.0) * 1.7);
            let mut y = inner.top() + row * 0.6;
            for (title, at) in story.finds.iter().flat_map(|f| &f.items) {
                if y > inner.bottom() - 4.0 {
                    break;
                }
                let host = crate::story::host(at);
                let w = ty.put_in(
                    b.right(),
                    y,
                    End::Right,
                    host,
                    MONO,
                    12.5,
                    b.width() * 0.4,
                    now.c.quiet,
                );
                ty.put_in(
                    b.left(),
                    y,
                    End::Left,
                    if title.is_empty() { at } else { title },
                    TEXT,
                    17.0,
                    b.width() - w - 20.0,
                    ink,
                );
                hair(ty, now, inner, y + row * 0.36);
                y += row;
            }
        }
        Shows::Log => log(ui, ty, cx, now, inner),
    }
}

/// The name of a file so that it fits, with both its ends.
pub fn name_in(ty: &Type, s: &str, face: crate::kit::Face, units: f32, max: f32) -> String {
    let fits = |s: &str| ty.width(s, face, units) <= max;
    let n = s.chars().count();
    if n <= 6 || fits(s) {
        return s.to_owned();
    }
    let (mut least, mut most) = (6, n - 1);
    while least < most {
        let keep = usize::midpoint(least, most + 1);
        if fits(&super::words::short(s, keep)) {
            least = keep;
        } else {
            most = keep - 1;
        }
    }
    super::words::short(s, least)
}

fn hair(ty: &Type, now: &Now, b: Rect, y: f32) {
    let y = now.st.p(0.0, y).y;
    ty.p.hline(
        now.st.p(b.left(), 0.0).x..=now.st.p(b.right(), 0.0).x,
        y,
        egui::Stroke::new(now.st.line(1.0), now.c.hair),
    );
}

/// Code in ink: only strings have a tint.
pub fn line_style(c: &Colours, ink: Color32, size: f32, lead: f32, numbers: bool) -> CodeStyle {
    let soft = blend(ink, c.paper[1], 0.12);
    let faint = blend(ink, c.paper[1], 0.42);
    let string = if ink == c.ink {
        c.text_in_code
    } else {
        blend(c.text_in_code, c.hush, 0.5)
    };
    CodeStyle {
        face: MONO,
        size,
        lead,
        syntax: Syntax {
            plain: soft,
            keyword: ink,
            string,
            number: soft,
            comment: faint,
            function: ink,
            types: soft,
            punct: soft,
        },
        numbers: numbers.then_some(faint),
        wash: None,
        caret: ink,
    }
}

/// Lines that say something failed get a bar of ink behind them.
pub fn bars(ty: &Type, t: &crate::story::Term, area: Rect, s: &TermStyle, ink: Color32) {
    let row = s.size * s.lead;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = ((area.height() / row).floor() as usize).max(1);
    let shown = &t.lines[..t.shown.min(t.lines.len())];
    let shown = &shown[shown.len().saturating_sub(rows)..];
    for (i, l) in shown.iter().enumerate() {
        if verdict(l) == Some(false) {
            #[allow(clippy::cast_precision_loss)]
            let y = area.top() + row * i as f32;
            let w = crate::kit::text::width(ty.p, l, MONO, s.size).min(area.width());
            let r = Rect::from_min_max(
                pos2(area.left() - s.size * 0.6, y + row * 0.06),
                pos2(area.left() + w + s.size * 0.6, y + row * 0.94),
            );
            ty.p.rect_filled(r, 0.0, ink);
        }
    }
}

/// The face a step's target is written in: commands with marks in one where each mark is plain.
pub fn face_of(s: &Step) -> crate::kit::Face {
    if s.kind == Kind::Run && !block::simple(&s.target) {
        MONO
    } else {
        TEXT
    }
}

/// The steps so far as a list; each goes back to its moment.
fn log(ui: &mut Ui, ty: &Type, cx: &mut Cx, now: &Now, b: Rect) {
    let story = cx.story;
    let row = 33.0_f32.max(ty.units(18.0) * 1.7);
    // A short list is written bigger.
    #[allow(clippy::cast_precision_loss)]
    let big = (b.height() / (row * (story.steps.len() + 1) as f32)).clamp(1.0, 1.3);
    let row = row * big;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = ((b.height() / row).floor() as usize).max(1);
    let from = story.steps.len().saturating_sub(rows);
    let mut y = b.top() + row * 0.62;
    for (i, s) in story.steps.iter().enumerate().skip(from) {
        let t = cx.t01(s.on, 0.0, 0.4);
        let c = fade(now.ink(), t);
        let area = Rect::from_min_max(
            now.st.p(b.left(), y - row * 0.6),
            now.st.p(b.right(), y + row * 0.36),
        );
        let re = ui
            .interact(area, ui.scope_id().with(("log", i)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if re.clicked() {
            cx.seek_step(i);
        }
        let w = ty.put(
            b.left(),
            y,
            End::Left,
            &clock(s.start_ms.saturating_sub(story.start_ms)),
            TEXT,
            15.0 * big,
            fade(now.c.quiet, t),
        );
        let mut x = b.left() + (w + 14.0).max(54.0 * big);
        let past = past(story, i, s);
        if !past.is_empty() {
            x += ty.put(x, y, End::Left, past, ITALIC, 18.0 * big, c) + 8.0;
        }
        let face = face_of(s);
        ty.put_in(
            x,
            y,
            End::Left,
            if s.kind == Kind::Read {
                &s.full
            } else {
                &s.target
            },
            face,
            if face == MONO { 15.0 } else { 18.0 } * big,
            b.right() - x,
            c,
        );
        hair(ty, now, b, y + row * 0.36);
        y += row;
    }
}

/// What the session did, in numbers it reported itself.
fn sums(story: &Story) -> Vec<(String, String)> {
    let t = &story.totals;
    let mut v = Vec::new();
    let mut add = |n: usize, one: &str, many: &str| {
        if n > 0 {
            v.push((n.to_string(), if n == 1 { one } else { many }.to_owned()));
        }
    };
    add(t.files, "file changed", "files changed");
    add(t.add as usize, "line added", "lines added");
    add(t.del as usize, "line removed", "lines removed");
    match t.tests {
        Some(r) if r.failed > 0 => add(r.failed as usize, "test failed", "tests failed"),
        Some(r) => add(r.passed as usize, "test passed", "tests passed"),
        None => add(t.steps, "step", "steps"),
    }
    v
}

fn totals(ty: &Type, cx: &mut Cx, now: &Now, sum: &[(String, String)], b: Rect) {
    #[allow(clippy::cast_precision_loss)]
    let row = (b.height() / sum.len().max(1) as f32).min(92.0);
    let size = (row * 0.94).min(86.0);
    let mut ink = crate::kit::Ink::new(ty.p.pixels_per_point());
    let widest = sum
        .iter()
        .map(|(n, _)| giant_width(n, false, size))
        .fold(0.0, f32::max);
    let mut y = b.top() + row * 0.78;
    for (i, (n, what)) in sum.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let t = ease::out(cx.t01(cx.story.mood_on, 0.25 + i as f32 * 0.16, 0.5));
        let dy = (1.0 - t) * 18.0;
        let s = size / 32.0 * now.st.k;
        let at = now.st.p(b.left(), y + dy);
        let l = crate::kit::text::outline(
            crate::kit::Face::new(crate::kit::text::Font::Bodoni, 520),
            n,
            32.0,
            -0.8,
        );
        ink.fill(
            &l.path.transform(&Affine {
                a: s,
                d: s,
                e: at.x,
                f: at.y,
                ..Affine::ID
            }),
            fade(now.c.ink, t),
        );
        let units = (size * 0.32).min(27.0);
        ty.put(
            b.left() + (widest + 34.0).max(138.0 * size / 86.0),
            y + dy,
            End::Left,
            what,
            ITALIC,
            units,
            fade(now.c.ink, t),
        );
        if i + 1 < sum.len() {
            hair(ty, now, b, y + row * 0.21);
        }
        y += row;
    }
    ink.paint(ty.p);
}

/// What the latest command printed; a failure stands out as white on ink.
fn output(ty: &Type, cx: &mut Cx, now: &Now, t: &crate::story::Term, b: Rect, area: Rect) {
    let few = t.lines.len() <= 6;
    let (size, lead) = if few && b.height() > 220.0 {
        (16.0, 1.9)
    } else {
        (13.5, 1.6)
    };
    let (size, ink) = (ty.pt(size), now.ink());
    let paper = now.c.paper[0];
    let sum = t.tests.filter(|_| !t.open && t.shown >= t.lines.len());
    let big = if sum.is_some() { 74.0 } else { 0.0 };
    let area = Rect::from_min_max(area.min, pos2(area.right(), area.bottom() - now.st.s(big)));
    let row = size * lead;
    if area.height() < row {
        return;
    }
    let style = TermStyle {
        face: MONO,
        size,
        lead,
        ink,
        good: ink,
        bad: paper,
    };
    bars(ty, t, area, &style, ink);
    let used = term(ty.p, area, t, &style);
    if t.lines.is_empty() && !t.open {
        ty.put(
            b.left(),
            b.top() + 24.0,
            End::Left,
            "It printed nothing",
            ITALIC,
            17.0,
            now.c.quiet,
        );
    }
    if let Some(s) = sum {
        #[allow(clippy::cast_precision_loss)]
        let y = b.top() + (used as f32 * row) / now.st.k + 58.0;
        let text = if s.failed > 0 {
            format!("{} failed, {} passed", s.failed, s.passed)
        } else {
            format!("{} passed", s.passed)
        };
        ty.put_in(
            b.left(),
            y,
            End::Left,
            &text,
            TEXT,
            50.0 / ty.small,
            b.width(),
            ink,
        );
    }
    let _ = cx;
}

/// The sheet: paper that catches a little light from the upper left. `round`: its corners.
pub fn plate(st: &Stage, c: &Colours, ppp: f32, round: f32) -> Arc<Mesh> {
    let mut ink = crate::kit::Ink::new(ppp);
    let paint = crate::kit::Paint::Linear {
        from: st.rect.min,
        to: st.rect.max,
        a: c.paper[0],
        b: c.paper[1],
    };
    if round > 0.0 {
        ink.fill(&Path::rounded(st.rect, round), paint);
    } else {
        ink.fill(&Path::rect(st.rect.expand(2.0)), paint);
    }
    ink.into_mesh()
}

/// The dent the printing plate left: dark where it falls away from the light, bright opposite.
pub fn rim(ink: &mut crate::kit::Ink, r: Rect, round: f32, w: f32, c: &Colours) {
    let across = |a: Color32, b: Color32| crate::kit::Paint::Linear {
        from: r.min + vec2(r.width() * 0.46, r.height() * 0.46),
        to: r.min + vec2(r.width() * 0.54, r.height() * 0.54),
        a,
        b,
    };
    ink.stroke(
        &Path::rounded(r.shrink(w * 0.5), round),
        w,
        across(c.dent[0], c.dent[1]),
    );
    ink.stroke(
        &Path::rounded(r.expand(w * 0.5), round + w),
        w * 0.8,
        across(fade(c.dent[1], 0.7), fade(c.dent[0], 0.35)),
    );
}

/// A small tile of paper grain.
pub fn grain(ui: &Ui) -> TextureHandle {
    const N: usize = 128;
    let px = (0..N * N)
        .map(|i| {
            #[allow(clippy::cast_possible_truncation)]
            let v = crate::kit::hash01(i as u32) - 0.5;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let a = (v.abs() * 13.0) as u8;
            if v > 0.0 {
                Color32::from_white_alpha(a * 2)
            } else {
                Color32::from_black_alpha(a)
            }
        })
        .collect();
    ui.ctx().load_texture(
        "look-score-grain",
        ColorImage::new([N, N], px),
        TextureOptions::LINEAR_REPEAT,
    )
}

pub fn paint_grain(p: &Painter, t: &TextureHandle, r: Rect, much: f32, ppp: f32) {
    let uv = Rect::from_min_size(pos2(0.0, 0.0), r.size() * ppp / 128.0);
    p.image(t.id(), r, uv, Color32::WHITE.gamma_multiply(much));
}
