//! The colour screen: what is happening now in big words, acted out by the worker.

use egui::{Align2, Color32, Painter, Rect, Shape, pos2, vec2};

use super::lay::{at, on};
use super::words::{
    BOLD, HAND, HEAD, HEAD_SOFT, MONO, ROW, ROW_BOLD, TEXT, Words, fit_all, fit_lines, small, style,
};
use super::worker::{Act, Beat, Pal, Pen, Pose, cheer, scene, small_scene, worker};
use crate::host::{Cx, Pace};
use crate::kit::code::{CodeStyle, Syntax, TermStyle, code, term};
use crate::kit::{Affine, Ink, Path, Stage, blend, ease, fade, mix, rgb, rgba};
use crate::story::{Code, Kind, Mood, Needs, Step, Story, Term, clock};

pub const INK: Color32 = rgb(0x15_18_1C);
pub const NEEDS: Color32 = rgb(0xFF_6B_12);
pub const FAIL: Color32 = rgb(0xB3_14_2F);
/// A failure as a mark on the brown tape, where the deep red would drown.
pub const FAIL_MARK: Color32 = rgb(0xE2_3B_57);

/// The colour of each kind of work.
pub fn kind_colour(k: Kind) -> Color32 {
    rgb(match k {
        Kind::Prompt | Kind::Think | Kind::Spawn => 0xEE_F0_E9,
        Kind::Read => 0x8E_C5_EC,
        Kind::Search => 0x74_D0_C6,
        Kind::Web => 0xF4_A9_B8,
        Kind::Edit => 0xF7_CF_3C,
        Kind::Run | Kind::Reply => 0xA4_DC_8C,
        Kind::Tool => 0xC9_B8_F3,
    })
}

/// The colours of the screen for `act`. `mono`: the option's id.
pub fn pal(act: Act, kind: Kind, mono: &str) -> Pal {
    let full = |back, words| Pal {
        back,
        ink: INK,
        paper: Color32::WHITE,
        words,
    };
    match act {
        Act::Needs => return full(NEEDS, INK),
        Act::Fail => return full(FAIL, Color32::WHITE),
        _ => {}
    }
    match mono {
        "amber" => Pal {
            back: rgb(0x1B_11_05),
            ink: rgb(0xFF_BE_4D),
            paper: rgb(0x2B_1B_08),
            words: rgb(0xFF_C8_62),
        },
        "green" => Pal {
            back: rgb(0x07_18_0E),
            ink: rgb(0x74_EE_98),
            paper: rgb(0x0D_28_18),
            words: rgb(0x8C_F5_AA),
        },
        _ if act == Act::Stopped => full(rgb(0xD2_D5_D0), INK),
        _ => full(kind_colour(kind), INK),
    }
}

/// What the screen says, worked out from the story.
pub struct View {
    pub act: Act,
    pub kind: Kind,
    pub verb: String,
    pub target: String,
    pub sub: String,
    /// The helper it is about, when it is not the main agent.
    pub by: String,
    pub step: Option<usize>,
    /// Seconds since it began, and since its step ended.
    pub on: f32,
    pub off: Option<f32>,
    /// The key that is pressed.
    pub key: Option<Kind>,
    /// The step whose output shows, when it is not `step`.
    pub about: Option<usize>,
    /// What else to know: that it has been quiet for a while, or what failed just before.
    pub note: String,
}

/// What went wrong with a step, in a few words.
fn trouble(s: &Step) -> String {
    match (s.tests, s.kind) {
        (Some(t), _) if t.failed == 1 => "1 test failed".to_owned(),
        (Some(t), _) if t.failed > 1 => format!("{} tests failed", short(t.failed)),
        (_, Kind::Run) => "The command failed".to_owned(),
        (_, Kind::Edit) => "The change failed".to_owned(),
        _ => "The last step failed".to_owned(),
    }
}

impl View {
    pub fn new(s: &Story) -> View {
        let n = &s.now;
        let step = s.now_step();
        let mut v = View {
            act: Act::Think,
            kind: n.kind,
            verb: n.verb.clone(),
            target: n.target.clone(),
            sub: String::new(),
            by: s
                .agents
                .get(n.agent)
                .filter(|a| !a.is_main())
                .map(|a| a.name.clone())
                .unwrap_or_default(),
            step: n.step,
            on: n.on,
            off: step.and_then(|s| s.off),
            key: None,
            about: None,
            note: String::new(),
        };
        if s.quiet {
            "Quiet for a while".clone_into(&mut v.note);
        }
        match s.mood {
            Mood::Empty => {
                v.act = Act::Ready;
                "Ask for something in the chat. Every step shows up here.".clone_into(&mut v.sub);
                return v;
            }
            Mood::Needs => {
                v.act = Act::Needs;
                v.target.clear();
                return v;
            }
            Mood::Done => {
                v.act = Act::Done;
                v.sub = std::mem::take(&mut v.target);
                return v;
            }
            Mood::Stopped => {
                v.act = Act::Stopped;
                v.target.clear();
                v.sub = if s.reply.is_empty() {
                    s.prompt.clone()
                } else {
                    s.reply.clone()
                };
                return v;
            }
            Mood::Failed => {
                v.act = Act::Fail;
                v.off = Some(s.mood_on);
                v.sub = std::mem::take(&mut v.target);
                return v;
            }
            Mood::Working => {}
        }
        let working = step.is_some_and(|s| s.open());
        if n.failed {
            v.act = Act::Fail;
            v.sub = std::mem::take(&mut v.target);
            v.verb = match step.filter(|s| s.tests.is_some_and(|t| t.failed > 0)) {
                Some(s) => trouble(s),
                None => "Failed".to_owned(),
            };
            v.key = Some(n.kind);
            return v;
        }
        if matches!(
            n.kind,
            Kind::Read | Kind::Search | Kind::Web | Kind::Edit | Kind::Run | Kind::Tool
        ) && (working || v.off.is_some_and(|o| o < 0.25))
        {
            v.key = Some(n.kind);
        }
        v.act = match n.kind {
            Kind::Read => {
                if let Some(d) = step
                    .and_then(|s| s.file)
                    .and_then(|f| s.files.get(f))
                    .map(|f| f.dir.as_str())
                    .filter(|d| !d.is_empty())
                {
                    v.sub = format!("{d} folder");
                }
                Act::Read
            }
            Kind::Search => {
                v.sub = std::mem::take(&mut v.target);
                Act::Search
            }
            Kind::Web => Act::Web,
            Kind::Edit => Act::Edit,
            Kind::Tool => {
                v.sub = step.map(|s| s.full.clone()).unwrap_or_default();
                if let Some((_, what)) = v.sub.split_once(": ") {
                    v.sub = what.to_owned();
                } else {
                    v.sub.clear();
                }
                Act::Tool
            }
            Kind::Run if working => {
                v.sub = s
                    .term
                    .as_ref()
                    .filter(|t| Some(t.step) == n.step)
                    .map(|t| t.why.clone())
                    .unwrap_or_default();
                Act::Run
            }
            Kind::Run => {
                "Ran".clone_into(&mut v.verb);
                // Nothing to cheer about when nobody said how it went.
                if step.is_some_and(|s| s.ok == Some(true)) {
                    Act::Cheer
                } else {
                    Act::Think
                }
            }
            Kind::Spawn => match step.and_then(|s| s.spawned).and_then(|i| s.agents.get(i)) {
                Some(a) => {
                    v.target.clone_from(&a.name);
                    v.sub.clone_from(&a.task);
                    Act::Plug
                }
                None if n.step.is_some() => {
                    v.sub = std::mem::take(&mut v.target);
                    v.target = "a helper".to_owned();
                    Act::Plug
                }
                None => Act::Wait,
            },
            Kind::Prompt | Kind::Reply => Act::Think,
            Kind::Think => {
                v.sub = std::mem::take(&mut v.target);
                let mut act = Act::Think;
                if let (Some(i), Some(now)) = (n.step, step) {
                    v.sub.clone_from(&now.full);
                    // Right after a failure it still thinks about that.
                    let before = s
                        .steps
                        .iter()
                        .take(i)
                        .rposition(|p| p.agent == n.agent && p.kind.is_work());
                    if let Some(j) = before
                        && let Some(bad) = s.steps.get(j).filter(|p| p.failed())
                    {
                        act = Act::Fail;
                        v.about = Some(j);
                        v.note = trouble(bad);
                        v.off = bad.off;
                    }
                } else if s.steps.last().is_some_and(|p| p.kind == Kind::Prompt) {
                    v.sub.clone_from(&s.prompt);
                    if n.on < 4.0 {
                        act = Act::Asked;
                        "You asked".clone_into(&mut v.verb);
                    }
                }
                act
            }
        };
        v
    }
}

/// What the screen needs besides the story.
pub struct Scr<'a> {
    /// The screen's own units: 400 high.
    pub st: Stage,
    pub view: &'a View,
    pub pal: Pal,
    /// The colour before the last change, and how far the new one has come (0..=1).
    pub was: Color32,
    pub wipe: f32,
    pub worker: bool,
    /// There is no cassette: the closing words go on a label here.
    pub label: bool,
    /// Helpers are named in the strip below (there is no room for modules).
    pub helpers: bool,
    pub mono: bool,
}

/// Height of the strip of files, in the screen's units.
const STRIP: f32 = 45.0;
/// Line spacing of a command: closer when there is much of it.
fn mono_lead(wide: bool) -> f32 {
    if wide { 1.28 } else { 1.36 }
}

/// Where the box of a long command begins.
const ASK_WIDE: f32 = 124.0;

impl Scr<'_> {
    /// Height of the strip of files: its two lines of small text always fit.
    fn strip_h(&self, small: f32) -> f32 {
        STRIP.max(34.0 * small / self.st.k)
    }

    fn pen<'p>(&self, ink: &'p mut Ink, small: f32) -> Pen<'p> {
        // The ground is above the strip, also where that is higher than usual.
        let up = self.st.h - 400.0 - (self.strip_h(small) - STRIP);
        Pen {
            ink,
            m: Affine::shift(vec2(0.0, up))
                .then(Affine::scale(self.st.k, self.st.k))
                .then(Affine::shift(self.st.rect.min.to_vec2())),
            pal: self.pal,
        }
    }

    pub fn draw(&self, p: &Painter, words: &mut Words, cx: &mut Cx) {
        let st = &self.st;
        let story = cx.story;
        let v = self.view;
        let r = st.rect;
        let full = p.with_clip_rect(r.intersect(p.clip_rect()));
        full.rect_filled(
            r,
            0.0,
            if self.wipe < 1.0 {
                self.was
            } else {
                self.pal.back
            },
        );
        let cut = Rect::from_min_max(r.min, pos2(mix(r.left(), r.right(), self.wipe), r.bottom()));
        let p = full.with_clip_rect(cut.intersect(full.clip_rect()));
        if self.wipe < 1.0 {
            p.rect_filled(cut, 0.0, self.pal.back);
        }

        let beat = self.beat(cx);
        // A long command or question gets the whole screen.
        let wide =
            v.act == Act::Needs && story.needs.as_ref().is_some_and(|n| self.long(&p, n, cx));
        let strip = v.act != Act::Done
            && !wide
            && !(story.files.is_empty() && (!self.helpers || story.agents.len() < 2));
        let y = self.headline(&p, words, cx);
        match v.act {
            Act::Edit => self.sheet(&p, cx, y, &beat),
            Act::Done => {
                if self.label {
                    self.closing(&p, words, cx, y);
                }
                if self.worker {
                    let hop = ease::bump((story.mood_on * 1.6).fract())
                        * (1.0 - story.mood_on / 2.5).max(0.0)
                        * 9.0;
                    let mut ink = Ink::new(p.pixels_per_point());
                    let mut pen = self.pen(&mut ink, cx.small);
                    pen.m = Affine::scale(st.k, st.k).then(Affine::shift(st.rect.min.to_vec2()));
                    worker(
                        &mut pen.at(st.w - 60.0, 142.0 - hop, 0.0, 0.98, 0.98),
                        &cheer(),
                    );
                    ink.paint(&p);
                }
            }
            _ => {
                if self.worker && wide {
                    // It stands on the command and waves.
                    let mut ink = Ink::new(p.pixels_per_point());
                    let mut pen = self.pen(&mut ink, cx.small);
                    pen.m = Affine::scale(st.k, st.k).then(Affine::shift(st.rect.min.to_vec2()));
                    small_scene(
                        &mut pen.at(st.w - 74.0, ASK_WIDE - 1.0, 0.0, 0.8, 0.8),
                        Act::Needs,
                        &beat,
                    );
                    ink.paint(&p);
                } else if self.worker {
                    let mut ink = Ink::new(p.pixels_per_point());
                    scene(&mut self.pen(&mut ink, cx.small), v.act, st.w, &beat);
                    ink.paint(&p);
                } else {
                    self.emblem(&p, story.term.as_ref());
                }
                match v.act {
                    Act::Needs => self.ask(&p, words, cx, wide),
                    Act::Run | Act::Cheer | Act::Fail => self.output(&p, cx, y),
                    _ => {}
                }
            }
        }
        if strip {
            self.strip(&p, cx);
        }
    }

    fn beat(&self, cx: &mut Cx) -> Beat {
        let v = self.view;
        let over = v.off.map_or(0.0, |o| cx.t01(o, 0.0, 1.0));
        let enter = cx.t01(v.on, 0.0, 0.6);
        let since = cx.story.needs.as_ref().map_or(0.0, |n| n.on);
        let call = if v.act == Act::Needs && since < 3.0 && !cx.still {
            cx.frame(Pace::Calm);
            1.0 - ease::both(((since - 2.0) / 1.0).max(0.0))
        } else {
            0.0
        };
        if v.act == Act::Done && cx.story.mood_on < 2.5 && !cx.still {
            cx.frame(Pace::Calm);
        }
        #[allow(clippy::cast_possible_truncation)]
        let t = cx.flow as f32;
        let step = v.step.and_then(|i| cx.story.steps.get(i));
        #[allow(clippy::cast_precision_loss)]
        let typed = self.code(cx).map_or(0.0, |c| c.typed as f32);
        Beat {
            t,
            enter,
            over,
            open: v.off.is_none(),
            found: step.and_then(|s| s.results).unwrap_or(0),
            typed,
            call,
            since,
        }
    }

    fn code<'c>(&self, cx: &Cx<'c>) -> Option<&'c Code> {
        let now = &cx.story.now;
        cx.story
            .code_of(now.agent)
            .filter(|c| c.step == self.view.step)
    }

    /// The big words and the line below them. Returns where they end, in the screen's units.
    fn headline(&self, p: &Painter, words: &mut Words, cx: &mut Cx) -> f32 {
        let st = &self.st;
        let v = self.view;
        let ink = self.pal.words;
        let slide = (1.0 - ease::out(cx.t01(v.on, 0.0, 0.3))) * 26.0;
        let x = 24.0 + slide;
        let size = st.font(45.0, 20.0);
        let mut room = st.s(st.w - 48.0);

        // Whose step it is, on a strip of label tape.
        let tag = if !v.by.is_empty() {
            v.by.as_str()
        } else {
            v.note.as_str()
        };
        if !tag.is_empty() {
            let s = style(
                BOLD,
                st.font(19.0, 11.0 * cx.small.max(1.0)),
                if self.mono && v.act != Act::Fail {
                    self.pal.back
                } else {
                    Color32::WHITE
                },
            );
            let w = words.size(p, tag, s).x.min(st.s(st.w * 0.4)) + st.s(22.0);
            let h = (s.size * 1.5).max(st.s(29.0));
            let b = Rect::from_min_size(
                pos2(
                    st.rect.right() - st.s(24.0) - w,
                    st.p(0.0, 39.0).y - h / 2.0,
                ),
                vec2(w, h),
            );
            p.rect_filled(
                b,
                st.s(3.0),
                if self.mono && v.act != Act::Fail {
                    self.pal.ink
                } else {
                    INK
                },
            );
            small(
                p,
                b.left_center() + vec2(st.s(11.0), 0.0),
                Align2::LEFT_CENTER,
                tag,
                s,
                w - st.s(20.0),
            );
            room -= w + st.s(18.0);
        }
        if v.act == Act::Done && self.worker {
            room -= st.s(84.0);
        }

        let bold = style(HEAD, size, ink).gap(-0.022);
        let soft = style(HEAD_SOFT, size, ink).gap(-0.022);
        let at_y = st.p(0.0, 39.0).y;
        let a = words.size(p, &v.verb, bold).x;
        let gap = size * 0.26;
        let mut y = 66.0;
        let mut sub = v.sub.as_str();
        let b = words.size(p, &v.target, soft).x;
        // One line, a little smaller when that is enough; else what it is about goes below.
        let k = (room / (a + gap + b)).min(1.0);
        if v.target.is_empty() || k < 0.72 {
            words.put_in(
                p,
                pos2(st.p(x, 0.0).x, at_y),
                Align2::LEFT_CENTER,
                &v.verb,
                bold,
                14.0,
                room,
            );
            if !v.target.is_empty() {
                sub = &v.target;
            }
        } else {
            let at_x = st.p(x, 0.0).x;
            words.put(
                p,
                pos2(at_x, at_y),
                Align2::LEFT_CENTER,
                &v.verb,
                bold.size(size * k),
            );
            words.put(
                p,
                pos2(at_x + (a + gap) * k, at_y),
                Align2::LEFT_CENTER,
                &v.target,
                soft.size(size * k),
            );
        }
        if sub.is_empty() {
            return y;
        }
        let (most, rows, w) = match v.act {
            Act::Asked | Act::Ready => (31.0, 5, st.w - if self.worker { 270.0 } else { 60.0 }),
            Act::Stopped => (24.0, 6, st.w - if self.worker { 270.0 } else { 60.0 }),
            Act::Done => (21.0, 1, st.w - if self.worker { 140.0 } else { 50.0 }),
            Act::Edit => (24.0, 1, st.w - 50.0),
            _ => (23.0, 2, st.w - 50.0),
        };
        let least = st.font(if v.act == Act::Asked { 21.0 } else { 18.0 }, 12.0);
        let most = st.font(most, 13.0);
        let lead = 1.25;
        #[allow(clippy::cast_precision_loss)]
        let height = most * lead * rows as f32 + 1.0;
        let (lines, size) = fit_lines(p, sub, TEXT, most, least, lead, st.s(w), height, rows);
        for l in &lines {
            words.put(
                p,
                st.p(x + 1.0, y + (size * lead / 2.0 / st.k).max(14.0)),
                Align2::LEFT_CENTER,
                l,
                style(TEXT, size, ink),
            );
            y += size * lead / st.k;
        }
        y + 4.0
    }

    /// The sheet of code that comes out of the roller.
    fn sheet(&self, p: &Painter, cx: &mut Cx, top: f32, beat: &Beat) {
        let st = &self.st;
        let foot = st.h - self.strip_h(cx.small) - if self.worker { 17.0 } else { 0.0 };
        let left = if self.worker { 144.0 } else { 24.0 };
        let right = st.w - if self.worker { 6.0 } else { 24.0 };
        let top = (top + 6.0).max(72.0);
        let size = st.font(14.0 * cx.small, 11.0 * cx.small.max(1.0));
        let row = (size * 1.43).round();
        let room = st.s(foot - top) - st.s(16.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let most = ((room / row).floor() as usize).max(2);
        let c = self.code(cx);
        let rows = c.as_ref().map_or(2, |c| c.lines.len().clamp(2, most));
        #[allow(clippy::cast_precision_loss)]
        let h = rows as f32 * row + st.s(16.0);
        let up = ease::out(cx.t01(self.view.on, 0.05, 0.4));
        let y1 = st.p(0.0, foot).y;
        let y0 = y1 - h * up;
        let edge = st.line(3.0);
        let paper = Rect::from_min_max(pos2(st.p(left, 0.0).x, y0), pos2(st.p(right, 0.0).x, y1));
        {
            let p = p.with_clip_rect(
                Rect::from_min_max(paper.min, pos2(paper.right(), y1)).intersect(p.clip_rect()),
            );
            p.rect_filled(paper, 0.0, self.pal.paper);
            let frame = Rect::from_min_max(paper.min, pos2(paper.right(), y1 + edge * 2.0));
            p.rect_stroke(
                frame,
                0.0,
                egui::Stroke::new(edge, self.pal.ink),
                egui::StrokeKind::Inside,
            );
            #[allow(clippy::cast_precision_loss)]
            let text = Rect::from_min_size(
                paper.min + vec2(edge + st.s(10.0), edge + st.s(6.0)),
                vec2(
                    (paper.width() - edge * 2.0 - st.s(14.0)).max(1.0),
                    rows as f32 * row + 0.5,
                ),
            );
            if let Some(c) = c {
                // Marked only when it is a small part of what shows.
                let whole = (c.changed.1 - c.changed.0.min(c.changed.1)) * 2 > c.lines.len();
                let syntax = if self.mono {
                    Syntax::one(self.pal.ink)
                } else {
                    Syntax {
                        plain: INK,
                        keyword: rgb(0x17_46_A2),
                        string: rgb(0x0B_6B_48),
                        number: rgb(0x9A_3A_10),
                        comment: rgb(0x63_6A_70),
                        function: INK,
                        types: rgb(0x5B_2A_8C),
                        punct: rgb(0x33_39_40),
                    }
                };
                let look = CodeStyle {
                    face: MONO,
                    size,
                    lead: row / size,
                    syntax,
                    numbers: None,
                    wash: (!whole).then(|| {
                        if self.mono {
                            fade(self.pal.ink, 0.13)
                        } else {
                            rgba(0xF7_CF_3C, 0.3)
                        }
                    }),
                    caret: self.pal.ink,
                };
                code(&p, text, c, &look, cx);
            } else {
                // Its text is not known: say which file, not what is in it.
                let step = self.view.step.and_then(|i| cx.story.steps.get(i));
                if let Some(s) = step {
                    small(
                        &p,
                        text.left_top() + vec2(0.0, row * 0.5),
                        Align2::LEFT_CENTER,
                        &s.full,
                        style(MONO, size, self.pal.ink).gap(0.0),
                        text.width(),
                    );
                    small(
                        &p,
                        text.left_top() + vec2(0.0, row * 1.5),
                        Align2::LEFT_CENTER,
                        &s.result,
                        style(MONO, size, self.pal.ink).gap(0.0),
                        text.width(),
                    );
                }
            }
        }
        if self.worker {
            let mut ink = Ink::new(p.pixels_per_point());
            scene(&mut self.pen(&mut ink, cx.small), Act::Edit, st.w, beat);
            ink.paint(p);
        }
    }

    /// The last lines a command printed.
    fn output(&self, p: &Painter, cx: &mut Cx, top: f32) {
        let st = &self.st;
        let about = self.view.about.or(self.view.step);
        let Some(t) = cx.story.term.as_ref().filter(|t| Some(t.step) == about) else {
            return;
        };
        let size = st.font(17.0 * cx.small, 11.0 * cx.small.max(1.0));
        let row = (size * 1.47).round();
        let top = top.max(72.0) + 2.0;
        let foot = st.h
            - self.strip_h(cx.small)
            - if self.worker && self.view.act == Act::Run {
                90.0
            } else {
                16.0
            };
        let right = st.w - if self.worker { 236.0 } else { 24.0 };
        let r = Rect::from_min_max(st.p(25.0, top), st.p(right, foot));
        if r.height() < row || r.width() < 40.0 {
            return;
        }
        let ink = self.pal.words;
        let (good, bad) = if self.view.act == Act::Fail {
            (rgb(0xFF_D9_DC), Color32::WHITE)
        } else {
            (ink, ink)
        };
        let look = TermStyle {
            face: MONO,
            size,
            lead: row / size,
            ink: if self.view.act == Act::Fail {
                rgb(0xFF_D9_DC)
            } else {
                ink
            },
            good,
            bad,
        };
        term(p, r, t, &look);
    }

    /// The command, file or question in lines beside the worker, or (`wide`) below it, and whether
    /// all of it is there.
    fn asked(&self, p: &Painter, n: &Needs, small: f32, wide: bool) -> (Vec<String>, f32, bool) {
        let all = self.asked_in(p, n, small, wide, true);
        // Better the whole command than the reason for it.
        if wide && !all.2 && !n.why.is_empty() {
            return self.asked_in(p, n, small, wide, false);
        }
        all
    }

    fn asked_in(
        &self,
        p: &Painter,
        n: &Needs,
        small: f32,
        wide: bool,
        why: bool,
    ) -> (Vec<String>, f32, bool) {
        let st = &self.st;
        let w = st.w - if self.worker && !wide { 286.0 } else { 50.0 };
        let (top, foot) = if wide {
            (ASK_WIDE, st.h - 8.0)
        } else {
            (122.0, st.h - self.strip_h(small) - 14.0)
        };
        let why = if !why || n.why.is_empty() {
            0.0
        } else if wide && st.w > 640.0 {
            // One line is enough across a wide screen.
            (st.font(20.0, 12.0) * 1.3 / st.k + 16.0).max(36.0)
        } else {
            52.0
        };
        let left = foot - top - why;
        if n.permission {
            let least = if wide {
                st.font(14.0, 11.0)
            } else {
                st.font(15.0, 11.0)
            };
            fit_all(
                p,
                &n.what,
                MONO,
                st.font(27.0, 13.0),
                least,
                mono_lead(wide),
                st.s(w - 34.0),
                st.s(left - 22.0),
                if wide { 40 } else { 6 },
            )
        } else {
            fit_all(
                p,
                &n.what,
                TEXT,
                st.font(25.0, 14.0),
                st.font(17.0, 12.0),
                1.25,
                st.s(w),
                st.s(left),
                if wide { 40 } else { 8 },
            )
        }
    }

    /// Whether what it asks does not fit beside the worker.
    fn long(&self, p: &Painter, n: &Needs, cx: &Cx) -> bool {
        !self.asked(p, n, cx.small, false).2
    }

    /// The question.
    fn ask(&self, p: &Painter, words: &mut Words, cx: &mut Cx, wide: bool) {
        let st = &self.st;
        let Some(n) = &cx.story.needs else { return };
        let ink = self.pal.words;
        let w = st.w - if self.worker { 286.0 } else { 50.0 };
        let (lines, size_of, _) = self.asked(p, n, cx.small, wide);
        let size = st.font(27.0, 14.0);
        words.put_in(
            p,
            st.p(25.0, 90.0),
            Align2::LEFT_CENTER,
            &n.ask,
            style(TEXT, size, ink).gap(-0.014),
            12.0,
            st.s(w),
        );
        let (mut y, foot, w) = if wide {
            (ASK_WIDE, st.h - 6.0, st.w - 50.0)
        } else {
            (122.0, st.h - self.strip_h(cx.small) - 14.0, w)
        };
        let size = size_of;
        if n.permission {
            // The command or file, exactly as it is written.
            let pad = st.s(17.0);
            let s = style(MONO, size, Color32::WHITE).gap(0.0);
            let (full, lead) = (wide, mono_lead(wide));
            let wide = lines
                .iter()
                .map(|l| words.size(p, l, s).x)
                .fold(0.0, f32::max);
            #[allow(clippy::cast_precision_loss)]
            let h = lines.len() as f32 * size * lead + pad * 1.2;
            let b = Rect::from_min_size(
                st.p(25.0, y),
                vec2(
                    if full {
                        st.s(w)
                    } else {
                        (wide + pad * 2.0).min(st.s(w))
                    },
                    h,
                ),
            );
            p.rect_filled(b, st.s(5.0), INK);
            for (i, l) in lines.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let at = pos2(
                    b.left() + pad,
                    b.top() + pad * 0.6 + size * lead * (i as f32 + 0.5),
                );
                words.put(p, at, Align2::LEFT_CENTER, l, s);
            }
            y += h / st.k + 14.0;
        } else {
            for l in &lines {
                words.put(
                    p,
                    st.p(25.0, y + 12.0),
                    Align2::LEFT_CENTER,
                    l,
                    style(TEXT, size, ink),
                );
                y += size * 1.25 / st.k;
            }
            y += 8.0;
        }
        if !n.why.is_empty() && st.s(foot - y) > 13.0 {
            let (lines, size) = fit_lines(
                p,
                &n.why,
                TEXT,
                st.font(20.0, 12.0),
                st.font(16.0, 11.0),
                1.3,
                st.s(w),
                st.s((foot - y).max(20.0)),
                2,
            );
            for l in &lines {
                words.put(
                    p,
                    st.p(25.0, y + 13.0),
                    Align2::LEFT_CENTER,
                    l,
                    style(TEXT, size, ink),
                );
                y += size * 1.3 / st.k;
            }
        }
    }

    /// The closing words and the totals, on a label like the one of the cassette.
    fn closing(&self, p: &Painter, words: &mut Words, cx: &mut Cx, top: f32) {
        let st = &self.st;
        let story = cx.story;
        let up = ease::back(cx.t01(story.mood_on, 0.2, 0.5));
        let right = if self.worker { 118.0 } else { 24.0 };
        let r = at(24.0, top + 8.0, st.w - 24.0 - right, st.h - top - 22.0);
        let b = on(st, r.translate(vec2(0.0, (1.0 - up) * st.h)));
        let round = st.s(8.0);
        p.rect_filled(b.translate(st.v(3.0, 5.0)), round, rgba(0x06_16_12, 0.3));
        p.rect_filled(b, round, rgb(0xFD_FD_FA));
        let facts = facts(story);
        let font = st.font(20.0, 11.0 * cx.small.max(1.0));
        let foot = font * 2.0;
        let bar = Rect::from_min_max(
            pos2(b.left(), b.bottom() - foot - st.s(26.0)),
            pos2(b.right(), b.bottom() - foot),
        );
        for (i, c) in [0x8D_C4_ED, 0xF7_CF_3C, 0xF4_A8_B8, 0xA6_DC_8C]
            .into_iter()
            .enumerate()
        {
            #[allow(clippy::cast_precision_loss)]
            let y = bar.top() + bar.height() * i as f32 / 4.0;
            p.rect_filled(
                Rect::from_min_size(
                    pos2(bar.left(), y),
                    vec2(bar.width(), bar.height() / 4.0 + 0.3),
                ),
                0.0,
                rgb(c),
            );
        }
        let pad = st.s(18.0);
        let text = if story.reply.is_empty() {
            &story.prompt
        } else {
            &story.reply
        };
        let room = vec2(b.width() - pad * 2.0, bar.top() - b.top() - pad);
        let (lines, size) = fit_lines(
            p,
            text,
            HAND,
            st.font(42.0, 15.0),
            st.font(24.0, 12.0),
            1.02,
            room.x,
            room.y,
            6,
        );
        #[allow(clippy::cast_precision_loss)]
        let mut y =
            b.top() + pad * 0.5 + (room.y - lines.len() as f32 * size * 1.02) / 2.0 + size * 0.52;
        for l in &lines {
            words.put(
                p,
                pos2(b.left() + pad, y),
                Align2::LEFT_CENTER,
                l,
                style(HAND, size, rgb(0x1B_2C_55)).gap(0.0),
            );
            y += size * 1.02;
        }
        let mut x = b.left() + pad;
        let y = b.bottom() - foot / 2.0;
        for f in &facts {
            let s = style(BOLD, font, INK);
            if x + words.size(p, f, s).x > b.right() - pad * 0.5 {
                break;
            }
            x += words.put(p, pos2(x, y), Align2::LEFT_CENTER, f, s).x + font * 1.3;
        }
    }

    /// Without the worker: the job's sign, large and faint, where it would stand.
    fn emblem(&self, p: &Painter, term: Option<&Term>) {
        let kind = match self.view.act {
            Act::Needs | Act::Fail | Act::Cheer | Act::Ready | Act::Stopped => return,
            Act::Run
                if term.is_some_and(|t| Some(t.step) == self.view.step && !t.lines.is_empty()) =>
            {
                return;
            }
            _ => self.view.kind,
        };
        let st = &self.st;
        let mut ink = Ink::new(p.pixels_per_point());
        let s = ((st.h - 160.0) / 24.0).min(11.0);
        let m = Affine::scale(s, s)
            .then(Affine::shift(vec2(
                st.w - 24.0 * s - 50.0,
                st.h - STRIP - 24.0 * s - 20.0,
            )))
            .then(Affine::scale(st.k, st.k))
            .then(Affine::shift(st.rect.min.to_vec2()));
        ink.stroke(
            &icon(kind).transform(&m),
            1.7 * s * st.k,
            fade(self.pal.ink, 0.9),
        );
        ink.paint(p);
    }

    /// The files it read or changed, each in its own box; helpers first when they have no module.
    fn strip(&self, p: &Painter, cx: &mut Cx) {
        let st = &self.st;
        let story = cx.story;
        let ink = self.pal.words;
        let h = self.strip_h(cx.small);
        let y = st.h - h;
        let line = st.line(3.0);
        let r = on(st, at(0.0, y, st.w, h));
        p.rect_filled(r, 0.0, self.pal.back);
        p.hline(r.x_range(), r.top(), egui::Stroke::new(line, ink));
        let size = st.font(14.0 * cx.small, 11.0 * cx.small.max(1.0));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let cells = ((r.width() / (size * 8.2)).floor() as usize).max(2);
        #[allow(clippy::cast_precision_loss)]
        let w = r.width() / cells as f32;
        let on_ink = if self.mono && self.view.act != Act::Needs && self.view.act != Act::Fail {
            self.pal.back
        } else {
            Color32::WHITE
        };
        let mut i = 0;
        let mut cell = |a: &str, b: &str, live: bool| {
            #[allow(clippy::cast_precision_loss)]
            let c = Rect::from_min_size(
                pos2(r.left() + w * i as f32, r.top() + line * 0.5),
                vec2(w, r.height()),
            );
            i += 1;
            let col = if live {
                p.rect_filled(c, 0.0, self.pal.ink);
                on_ink
            } else {
                ink
            };
            p.vline(c.right(), c.y_range(), egui::Stroke::new(st.line(1.5), ink));
            let pad = size * 0.55;
            let mid = c.center().y;
            small(
                p,
                pos2(c.left() + pad, mid - size * 0.58),
                Align2::LEFT_CENTER,
                a,
                style(ROW_BOLD, size, col),
                w - pad * 1.5,
            );
            small(
                p,
                pos2(c.left() + pad, mid + size * 0.62),
                Align2::LEFT_CENTER,
                b,
                style(ROW, size, col),
                w - pad * 1.5,
            );
        };
        let mut left = cells;
        if self.helpers {
            let all: Vec<_> = story.helpers().collect();
            let mut show: Vec<_> = all
                .iter()
                .filter(|(_, a)| !a.done())
                .chain(all.iter().filter(|(_, a)| a.done()))
                .collect();
            let most = (cells / 2).max(1);
            let more = show.len().saturating_sub(most);
            show.truncate(if more > 0 { most - 1 } else { most });
            let hidden = all.len() - show.len();
            for (_, a) in &show {
                let what = if a.done() {
                    "Done".to_owned()
                } else {
                    a.step
                        .and_then(|s| story.steps.get(s))
                        .map_or("Starting".to_owned(), |s| s.verb.clone())
                };
                cell(&a.name, &what, !a.done() && self.view.act != Act::Needs);
                left -= 1;
            }
            if hidden > 0 {
                cell(
                    &format!("+{hidden} more"),
                    if hidden == 1 { "helper" } else { "helpers" },
                    false,
                );
                left -= 1;
            }
        }
        let n = story.files.len();
        let shown: Vec<usize> = if n <= left {
            (0..n).collect()
        } else {
            let mut by: Vec<usize> = (0..n).collect();
            by.sort_by_key(|&i| {
                std::cmp::Reverse((story.files[i].active.is_some(), story.files[i].step))
            });
            by.truncate(left.saturating_sub(1));
            by.sort_unstable();
            by
        };
        for &i in &shown {
            let f = &story.files[i];
            let what = if f.edits > 0 {
                crate::story::plus_minus(f.add, f.del)
            } else {
                "read".to_owned()
            };
            cell(
                &f.name,
                &what,
                f.active.is_some() && self.view.act != Act::Needs,
            );
        }
        if shown.len() < n && left > 0 {
            cell(&format!("+{} more", n - shown.len()), "files", false);
        }
    }
}

/// What came of it, in a few short pieces.
pub fn facts(story: &Story) -> Vec<String> {
    let t = &story.totals;
    let tests = |n: u32| if n == 1 { "test" } else { "tests" };
    let mut facts = vec![clock(story.elapsed_ms())];
    if let Some(s) = t.tests {
        facts.push(if s.failed > 0 {
            format!("{} {} failed", short(s.failed), tests(s.failed))
        } else {
            format!("{} {} passed", short(s.passed), tests(s.passed))
        });
    }
    if t.files > 0 {
        facts.push(format!(
            "{} file{} changed",
            t.files,
            if t.files == 1 { "" } else { "s" }
        ));
    }
    if t.add + t.del > 0 {
        facts.push(crate::story::plus_minus(short(t.add), short(t.del)));
    }
    if facts.len() == 1 && t.steps > 0 {
        facts.push(format!(
            "{} step{}",
            t.steps,
            if t.steps == 1 { "" } else { "s" }
        ));
    }
    facts
}

/// 1234 as "1,234", 12345 as "12.3k".
pub fn short(n: u32) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=9_999 => format!("{},{:03}", n / 1000, n % 1000),
        _ => format!("{:.1}k", f64::from(n) / 1000.0),
    }
}

/// The sign of each kind of work, in a box of 24 by 24.
pub fn icon(k: Kind) -> &'static Path {
    use std::sync::OnceLock;
    static ALL: OnceLock<Vec<Path>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        Kind::ALL
            .iter()
            .map(|k| {
                let d = match k {
                    Kind::Prompt => "M3 4.5h18v12H11l-5 4.5v-4.5H3z",
                    Kind::Think => "M2 15c3-9 6-9 6-2s-5 5-3-1S15 3 14 11s-6 7-3 1 8-5 11 2",
                    Kind::Read => "M2 12s4-6.5 10-6.5S22 12 22 12s-4 6.5-10 6.5S2 12 2 12z",
                    Kind::Search => "M15 15l6 6",
                    Kind::Web => "M2.5 12h19M12 2.5c5 5 5 14 0 19M12 2.5c-5 5-5 14 0 19",
                    Kind::Spawn => "M8 2.5v6M16 2.5v6M5 8.5h14v3a7 7 0 0 1-14 0zM12 18.5v4",
                    Kind::Edit => "M3 21l1.2-5L16 4.2l3.8 3.8L8 19.8 3 21zM13.5 6.7l3.8 3.8",
                    Kind::Run => "M6 3.5l13.5 8.5L6 20.5z",
                    Kind::Tool => "M14.500 6.500a4.500 4.500 0 0 1 6-3l-3 3 .600 2.900 2.900.600 3-3a4.500 4.500 0 0 1-6 5.700L8.500 21.200a2.300 2.300 0 0 1-3.400-3.400z",
                    Kind::Reply => "M4 12.5l5.5 5.5L20.5 6",
                };
                let mut p = Path::svg(d);
                match k {
                    Kind::Read => p.add(&Path::circle(pos2(12.0, 12.0), 2.8)),
                    Kind::Search => p.add(&Path::circle(pos2(10.0, 10.0), 6.5)),
                    Kind::Web => p.add(&Path::circle(pos2(12.0, 12.0), 9.5)),
                    _ => &mut p,
                };
                p
            })
            .collect()
    });
    let i = Kind::ALL.iter().position(|x| *x == k).unwrap_or(0);
    &all[i.min(all.len() - 1)]
}

/// The small screen of a helper's module, in points.
pub struct Mini<'a> {
    pub r: Rect,
    pub k: f32,
    pub pal: Pal,
    /// The helper's index.
    pub agent: usize,
    pub words: &'a mut Words,
    pub worker: bool,
}

impl Mini<'_> {
    /// `lit`: 0..=1 as the module wakes up.
    pub fn draw(&mut self, p: &Painter, cx: &mut Cx, lit: f32) {
        let story = cx.story;
        let Some(a) = story.agents.get(self.agent) else {
            return;
        };
        let (r, k) = (self.r, self.k);
        let p = p.with_clip_rect(r.intersect(p.clip_rect()));
        p.rect_filled(r, 0.0, blend(rgb(0x22_26_2A), self.pal.back, lit));
        if lit < 0.5 {
            return;
        }
        let ink = self.pal.ink;
        #[allow(clippy::cast_possible_truncation)]
        let t = cx.flow as f32 + self.agent as f32 * 0.7;
        let step = a.step.and_then(|i| story.steps.get(i));
        let mut art = Ink::new(p.pixels_per_point());
        let pen = |art: &mut Ink, x: f32, y: f32, s: f32, pal: Pal, f: &mut dyn FnMut(&mut Pen)| {
            let m =
                Affine::scale(s * k, s * k).then(Affine::shift(r.min.to_vec2() + vec2(x, y) * k));
            f(&mut Pen { ink: art, m, pal });
        };
        let (w, h) = (r.width() / k, r.height() / k);
        let small_size = (17.0 * k * cx.small).max(11.0 * cx.small.max(1.0));
        if a.done() {
            let big = style(HEAD, (30.0 * k).max(14.0), ink).gap(-0.02);
            let word = self.words.put(
                &p,
                r.min + vec2(11.0, 28.0) * k,
                Align2::LEFT_CENTER,
                "Done",
                big,
            );
            let draw = ease::out(cx.t01(a.off.unwrap_or(crate::story::SETTLED), 0.1, 0.5));
            let s = (h / 166.0).clamp(0.55, 1.0);
            let low = h < 130.0;
            if self.worker {
                pen(
                    &mut art,
                    w - 58.0 * s,
                    h - 8.0,
                    0.98 * s,
                    self.pal,
                    &mut |q| worker(q, &cheer()),
                );
            }
            // Below the word, or next to it on a low screen.
            let x = word.x / k + 25.0;
            let (at, t) = if low {
                let room = w - x - if self.worker { 132.0 * s } else { 20.0 };
                let t = ((h - 34.0) / 60.0).min(room / 80.0).max(0.3);
                (vec2(x - 24.0 * t, h / 2.0 - 104.0 * t), t)
            } else {
                (vec2(2.0, h - 166.0 * s), s)
            };
            let tick = Path::poly(
                &[pos2(24.0, 106.0), pos2(52.0, 134.0), pos2(104.0, 74.0)]
                    .map(|q| r.min + (at + q.to_vec2() * t) * k),
                false,
            );
            art.stroke_to(&tick, 11.0 * k * t, draw, ink);
            art.paint(&p);
            return;
        }
        let kind = step.map(|s| s.kind);
        let pad = 11.0 * k;
        if let Some(s) = step {
            let head = style(ROW_BOLD, small_size, ink);
            let y = r.top() + 18.0 * k;
            let g = small(
                &p,
                pos2(r.left() + pad, y),
                Align2::LEFT_CENTER,
                &s.verb,
                head,
                r.width() - pad * 2.0,
            );
            small(
                &p,
                pos2(g.right() + small_size * 0.28, y),
                Align2::LEFT_CENTER,
                &s.target,
                style(ROW, small_size, ink),
                r.right() - g.right() - pad,
            );
        }
        let below = Rect::from_min_max(
            pos2(r.left() + pad, r.top() + 32.0 * k),
            pos2(r.right(), r.bottom() - 6.0 * k),
        );
        let code_here = (kind == Some(Kind::Edit))
            .then(|| story.code_of(self.agent))
            .flatten()
            .filter(|c| c.step == a.step);
        match (kind, code_here) {
            (Some(Kind::Edit), Some(c)) => {
                let size = (13.5 * k * cx.small).max(11.0 * cx.small.max(1.0));
                let st = CodeStyle {
                    face: MONO,
                    size,
                    lead: 1.32,
                    syntax: Syntax::one(ink),
                    numbers: None,
                    wash: None,
                    caret: ink,
                };
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let rows = (below.height() / (size * 1.32)).floor().max(1.0);
                code(
                    &p,
                    Rect::from_min_size(below.min, vec2(below.width(), rows * size * 1.32 + 0.5)),
                    c,
                    &st,
                    cx,
                );
            }
            (Some(Kind::Read), _) if h > 84.0 => {
                let s = ((h - 40.0) / 116.0).clamp(0.5, 1.0);
                let scan = (t * 0.9).fract();
                let px = mix(
                    -13.0,
                    13.0,
                    if scan < 0.85 {
                        scan / 0.85
                    } else {
                        1.0 - (scan - 0.85) / 0.15
                    },
                );
                pen(
                    &mut art,
                    w / 2.0,
                    32.0 + (h - 32.0) / 2.0 - 4.0,
                    s,
                    self.pal,
                    &mut |q| {
                        for e in [-40.0, 40.0] {
                            q.both(&Path::circle(pos2(e, 0.0), 34.0), 4.0);
                            q.dot(e + px, 10.0, 12.0);
                        }
                        q.stroke(&Path::arc(pos2(0.0, -1.0), 8.0, 3.5, 5.9), 4.0, ink);
                    },
                );
            }
            (Some(k2), _) if h > 84.0 && k2 != Kind::Read => {
                let s = (h - 52.0) / 24.0 * 0.86;
                let m = Affine::scale(s * k, s * k).then(Affine::shift(
                    r.min.to_vec2()
                        + vec2(w / 2.0 - 12.0 * s, 34.0 + (h - 40.0 - 24.0 * s) / 2.0) * k,
                ));
                art.stroke(&icon(k2).transform(&m), 1.8 * s * k, ink);
            }
            _ => {
                let s = (h / 166.0).clamp(0.5, 1.0);
                let pose = Pose {
                    blink: super::worker::blink(t),
                    look: vec2(-0.8, 0.0),
                    ..Pose::default()
                };
                pen(&mut art, w - 44.0, h - 10.0, s, self.pal, &mut |q| {
                    worker(q, &pose)
                });
                if kind.is_none() {
                    small(
                        &p,
                        pos2(r.left() + pad, r.top() + 18.0 * k),
                        Align2::LEFT_CENTER,
                        "Starting",
                        style(ROW_BOLD, small_size, ink),
                        below.width(),
                    );
                }
            }
        }
        art.paint(&p);
    }
}

/// A mesh kept from frame to frame.
pub fn keep(p: &Painter, m: &std::sync::Arc<egui::Mesh>) {
    if !m.is_empty() {
        p.add(Shape::Mesh(m.clone()));
    }
}
