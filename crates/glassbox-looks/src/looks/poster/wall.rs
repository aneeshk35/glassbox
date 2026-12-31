//! The whole window: the poster of the moment, the sheet with real code or output, helpers'
//! stickers, and the red one that takes it all when the agent needs the user.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use egui::{Align2, Color32, Mesh, Painter, Rect, Shape, Ui, pos2, vec2};

use super::art::{self, Moment, Room, Spec, Topic};
use super::cut::{Board, Dots, Inks, Keep, P, Pen, Quad, Setup, Slam, go, land, rag};
use super::letters::{self, BLACK, Hand, count};
use super::paste::{self, BOLD, MONO_BOLD};
use super::side::{self, Side};
use crate::host::{Cx, LookAction, Pace};
use crate::kit::{Affine, hit, rgb, text};
use crate::story::{Agent, Code, Kind, Mood, Story, Term};

/// The inks as set.
pub fn inks(cx: &Cx) -> Inks {
    let (k, y, w, r) = match cx.choice("inks") {
        "pink" => (0x100F0D, 0xFF6FB5, 0xFFFFFF, 0xFF2A12),
        "blue" => (0x17269A, 0x8FC4FF, 0xFFF3D9, 0xFF2440),
        "paper" => (0x2B2925, 0xDAD2C2, 0xF8F5EE, 0xFF2440),
        _ => (0x100F0D, 0xFFD800, 0xFFFFFF, 0xFF2440),
    };
    Inks {
        k: rgb(k),
        y: rgb(y),
        w: rgb(w),
        r: rgb(r),
    }
}

pub fn setup(ui: &Ui, cx: &Cx) -> Setup {
    Setup {
        ink: inks(cx),
        print_dots: cx.on("dots"),
        hand: if cx.choice("letters") == "plain" {
            Hand::Plain
        } else {
            Hand::Cut
        },
        tilt: cx.num("tilt") / 100.0,
        slam: match cx.choice("slam") {
            _ if cx.still => Slam::Off,
            "soft" => Slam::Soft,
            "none" => Slam::Off,
            _ => Slam::Hard,
        },
        ppp: ui.ctx().pixels_per_point(),
    }
}

/// Changes when kept drawings no longer fit.
pub fn stamp(s: &Setup, rect: Rect, small: f32) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for c in [s.ink.k, s.ink.y, s.ink.w, s.ink.r] {
        c.hash(&mut h);
    }
    (
        s.print_dots,
        s.hand == Hand::Cut,
        s.tilt.to_bits(),
        s.slam,
        s.ppp.to_bits(),
        small.to_bits(),
    )
        .hash(&mut h);
    [rect.left(), rect.top(), rect.right(), rect.bottom()]
        .map(f32::to_bits)
        .hash(&mut h);
    h.finish()
}

/// The poster for the moment on show, and what is only pasted over it: what the agent thinks
/// about a failure.
fn spec_of(story: &Story) -> (Spec, Option<String>, Option<usize>) {
    let of_step = |i: usize| {
        let s = &story.steps[i];
        #[allow(clippy::cast_possible_truncation)]
        let seed = story.steps[..i].iter().filter(|o| o.kind == s.kind).count() as u32;
        let mut spec = Spec::new(Topic::of(s.kind), &s.verb, &s.target, seed);
        if s.kind == Kind::Run {
            spec.title = brief(&s.target);
        }
        if s.kind == Kind::Spawn {
            // Helpers started one right after the other share a poster, two at a time.
            let name = |i: usize| -> String {
                let s = &story.steps[i];
                s.spawned
                    .and_then(|a| story.agents.get(a))
                    .map_or(&s.target, |a| &a.name)
                    .clone()
            };
            let mut first = i;
            while first > 0 && story.steps[first - 1].kind == Kind::Spawn {
                first -= 1;
            }
            let lead = i - (i - first) % 2;
            spec.title = name(lead);
            if lead != i {
                spec.more = name(i);
            }
            #[allow(clippy::cast_possible_truncation)]
            {
                spec.seed = lead as u32;
            }
        }
        spec
    };
    let failed = |i: usize| {
        let s = of_step(i);
        let result = story.steps[i].result.trim();
        let told =
            result.chars().next().is_some_and(char::is_numeric) && result.chars().count() < 16;
        Spec {
            topic: Topic::Failed,
            base: s.topic,
            more: if told {
                result.to_owned()
            } else {
                "Failed".to_owned()
            },
            ..s
        }
    };
    let last_work = story.steps.iter().rposition(|s| s.kind.is_work());
    match story.mood {
        Mood::Empty => return (Spec::new(Topic::Ready, "", "", 0), None, None),
        Mood::Done => return (Spec::new(Topic::Done, "", "", 0), None, None),
        Mood::Stopped => return (Spec::new(Topic::Stopped, "", "", 0), None, None),
        Mood::Failed => {
            // Only a step that failed is ripped: the task may have ended for another reason.
            let of = story.steps.iter().rposition(|s| s.failed()).filter(|i| {
                Some(*i) == last_work
                    || story.steps[*i..]
                        .iter()
                        .all(|s| !s.kind.is_work() || s.ok != Some(true))
            });
            let s = of.map_or_else(|| Spec::new(Topic::Think, "", "", 0), of_step);
            return (
                Spec {
                    topic: Topic::Failed,
                    base: s.topic,
                    more: "Failed".to_owned(),
                    ..s
                },
                None,
                of,
            );
        }
        Mood::Working | Mood::Needs => {}
    }
    let now = &story.now;
    let step = now.step.filter(|i| *i < story.steps.len());
    if now.failed
        && let Some(i) = step
    {
        return (failed(i), None, step);
    }
    if now.kind == Kind::Think {
        // Thinking about a failure: the ripped poster stays up.
        if let Some(i) = last_work
            && story.steps[i].failed()
            && story.steps[i].agent == now.agent
            && story.steps[i..]
                .iter()
                .all(|s| s.agent != now.agent || !s.open() || !s.kind.is_work())
        {
            return (failed(i), Some(now.target.clone()), last_work);
        }
        let seed = step.map_or(0, |i| of_step(i).seed);
        return (
            Spec::new(Topic::Think, &now.verb, &now.target, seed),
            None,
            step,
        );
    }
    if now.kind == Kind::Prompt {
        return (
            Spec::new(Topic::Prompt, "Asked", &story.prompt, 0),
            None,
            step,
        );
    }
    match step {
        Some(i) => (
            Spec {
                verb: now.verb.clone(),
                ..of_step(i)
            },
            None,
            step,
        ),
        None => (
            Spec::new(Topic::of(now.kind), &now.verb, &now.target, 0),
            None,
            None,
        ),
    }
}

/// What lies on the level sheet.
#[derive(Clone)]
enum Page {
    Code(Code, String),
    Term(Term),
}

impl Page {
    fn step(&self) -> Option<usize> {
        match self {
            Page::Code(c, _) => c.step,
            Page::Term(t) => Some(t.step),
        }
    }
}

fn page_of(story: &Story, spec: &Spec, step: Option<usize>) -> Option<Page> {
    let topic = if spec.topic == Topic::Failed {
        spec.base
    } else {
        spec.topic
    };
    let s = story.steps.get(step?)?;
    match topic {
        Topic::Edit => {
            let c = story.code_of(s.agent)?;
            if s.file.is_some() && c.file != s.file {
                return None;
            }
            let head = if s.add + s.del > 0 {
                paste::change(s.add, s.del)
            } else if c.added + c.removed > 0 {
                paste::change(c.added, c.removed)
            } else {
                String::new()
            };
            Some(Page::Code(c.clone(), head))
        }
        Topic::Run | Topic::Tool => {
            let t = story.term.as_ref().filter(|t| Some(t.step) == step)?;
            (topic == Topic::Run || !t.lines.is_empty()).then(|| Page::Term(t.clone()))
        }
        _ => None,
    }
}

/// The first words of a long command (all of it is on the sheet).
fn brief(cmd: &str) -> String {
    let cmd = cmd.trim();
    if cmd.chars().count() <= 26 {
        return cmd.to_owned();
    }
    let mut out = String::new();
    for w in cmd.split_whitespace() {
        if !out.is_empty() && out.chars().count() + w.chars().count() > 22 {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    letters::shorten(&out, 34)
        .trim_end_matches('\u{2026}')
        .to_owned()
        + "\u{2026}"
}

/// Which poster is up, and since when. Both forms have one.
#[derive(Default)]
pub struct Turn {
    pub spec: Option<Spec>,
    /// What the agent thinks about the failure on the poster.
    pub say: Option<String>,
    /// The step it is about.
    pub step: Option<usize>,
    /// When it went up, and when the second helper joined it.
    born: f64,
    joined: f64,
    /// Whose step it is about, and whether it is kept although another one began.
    pub agent: usize,
    pub held: bool,
    /// Its words were put right while it went up: nothing else changes.
    pub fixed: bool,
}

impl Turn {
    /// Looks what the poster should be. Returns the poster, and whether another one goes up.
    pub fn next(&mut self, story: &Story, settled: bool, cx: &mut Cx) -> (Spec, bool) {
        let (spec, say, step) = spec_of(story);
        let at = cx.time - if settled { OLD } else { 0.0 };
        if settled {
            self.born = self.born.min(at);
            self.joined = self.joined.min(at);
        }
        self.held = false;
        self.fixed = false;
        if let Some(old) = &self.spec {
            // What it did last stays up under the question.
            if story.mood == Mood::Needs {
                return (old.clone(), false);
            }
            // A helper's name comes a moment after the helper.
            if *old != spec
                && old.topic == Topic::Spawn
                && spec.topic == Topic::Spawn
                && self.step == step
                && since(cx.time, self.born) < 0.5
            {
                self.fixed = true;
                self.say = say;
                self.spec = Some(spec.clone());
                return (spec, true);
            }
            if *old != spec && !settled {
                // When steps flash by, a poster stays up for a moment: every one must be readable.
                let quick = |t: Topic| {
                    !matches!(
                        t,
                        Topic::Ready | Topic::Prompt | Topic::Failed | Topic::Done | Topic::Stopped
                    )
                };
                let least = if story.now.agent > 0 && self.agent > 0 {
                    2.4
                } else {
                    0.9
                };
                let left = least - since(cx.time, self.born.max(self.joined));
                if quick(old.topic) && quick(spec.topic) && left > 0.0 {
                    self.held = true;
                    cx.frame_in(left, Pace::Full);
                    return (old.clone(), false);
                }
            }
        }
        self.agent = story.now.agent;
        self.say = say;
        self.step = step;
        if self.spec.as_ref() == Some(&spec) {
            return (spec, false);
        }
        let joins = self.spec.as_ref().is_some_and(|o| {
            o.topic == Topic::Spawn
                && spec.topic == Topic::Spawn
                && o.more.is_empty()
                && o.title == spec.title
                && o.seed == spec.seed
        });
        self.spec = Some(spec.clone());
        self.joined = at;
        if !joins {
            self.born = at;
        }
        (spec, !joins)
    }
    pub fn age(&self, cx: &Cx) -> f32 {
        since(cx.time, self.born)
    }
    /// How things stand with its step.
    pub fn moment(&self, story: &Story, cx: &Cx) -> Moment {
        let s = self.step.and_then(|i| story.steps.get(i));
        #[allow(clippy::cast_possible_truncation)]
        let tick = (((cx.flow % 3600.0) * 12.0).floor() / 12.0) as f32;
        // Nothing was heard for a while: nothing on the wall pretends to be busy.
        let quiet = story.quiet && story.mood == Mood::Working;
        let tick = if quiet { 0.0 } else { tick };
        #[allow(clippy::cast_precision_loss)]
        let typed = s
            .and_then(|s| story.code_of(s.agent))
            .filter(|c| c.chars > 0 && c.step.is_some() && c.step == self.step)
            .map(|c| c.typed as f32 / c.chars as f32);
        let open = s.is_none_or(|s| s.open() || typed.is_some_and(|t| t < 1.0));
        Moment {
            open: open && !quiet && story.mood == Mood::Working,
            progress: typed.or(s.map(crate::story::Step::progress)).unwrap_or(1.0),
            tick,
            joined: since(cx.time, self.joined),
            won: story.mood_on,
        }
    }
}

/// Where everything goes, in poster units.
#[derive(Clone, Debug, PartialEq)]
struct Plan {
    room: Room,
    sheet: Option<Rect>,
    /// How large stickers are, and where each lies.
    zoom: f32,
    stickers: Vec<Rect>,
    /// Only faces with names, on the poster's edge.
    small: bool,
    files: Option<Rect>,
}

const STICKER: (f32, f32) = (337.0, 124.0);

#[allow(clippy::too_many_arguments)]
fn plan(
    w: f32,
    h: f32,
    u: f32,
    sheet: bool,
    helpers: (usize, bool),
    files: usize,
    small: f32,
    // How much of the poster's right edge the pointing hand covers.
    hand: f32,
) -> Plan {
    let edge = hand.max(54.0);
    let count_files = files;
    let files = files > 0;
    let (tx, ty) = (w / 1078.0, h / 900.0);
    // Large enough to read, whatever the window's size.
    let zoom = tx.min(ty).clamp(1.0, 1.25).max(0.70 * small.max(1.0) / u);
    let (sw, sh) = (STICKER.0 * zoom, STICKER.1 * zoom);
    let step = sh + 11.0 * zoom;
    // The last piece may be the small one that says how many more there are.
    let n = helpers.0 + usize::from(helpers.1);
    let tall = |n: usize| {
        step * count(n)
            - if helpers.1 && n == helpers.0 + 1 {
                sh - 40.0 * zoom
            } else {
                0.0
            }
    };
    let mut p = Plan {
        room: Room {
            top: None,
            right: w,
        },
        sheet: None,
        zoom,
        stickers: Vec::new(),
        small: false,
        files: None,
    };
    if !sheet {
        if n == 0 {
            return p;
        }
        let x = w - sw - 34.0;
        if x * u < 210.0 || tall(n) > h * 0.42 {
            p.small = true;
            return p;
        }
        let bottom = h - 20.0 * ty.min(1.4);
        for i in 0..n {
            p.stickers.push(Rect::from_min_size(
                pos2(x, bottom - tall(n) + step * count(i)),
                vec2(sw, sh),
            ));
        }
        p.room.right = x - 26.0;
        return p;
    }
    let top = 446.0 * ty.min(1.0 + (ty - 1.0) * 0.55);
    p.room.top = Some(top);
    let (a, z) = (top + 13.0, h - 22.0);
    let col = sw + 22.0;
    if (w - col - 72.0) * u > 330.0 && h < w * 1.35 {
        // The sheet at the left, the rest beside it.
        let has = n > 0 || files;
        let right = if has { w - col - 44.0 } else { w - edge };
        p.sheet = Some(Rect::from_min_max(pos2(26.0, a), pos2(right, z)));
        let x = right + 24.0;
        let mut y = if n > 0 { a - 32.0 } else { a + 6.0 };
        // Room first for stickers, then for the files.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let fit = (((h - 20.0 - y) / step).floor().max(0.0) as usize).min(n);
        for i in 0..fit {
            p.stickers.push(Rect::from_min_size(
                pos2(x, y + step * count(i)),
                vec2(sw, sh),
            ));
        }
        y += tall(fit);
        if files && h - y > 60.0 * zoom {
            p.files = Some(Rect::from_min_max(
                pos2(x + 8.0, y + 4.0 * zoom),
                pos2(w - edge.max(60.0), h - 28.0),
            ));
        }
        return p;
    }
    // Narrow or tall: the rest goes under the sheet.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cols = ((((w - 60.0) / (sw + 20.0)).floor()) as usize).clamp(1, 3);
    let rows = n.div_ceil(cols);
    let list = if files {
        let size = list_size(u, small) / u;
        let cols = list_cols(w - 98.0, size);
        (count(count_files.div_ceil(cols).min(8)) + 0.4) * size * LIST_LEAD + 8.0
    } else {
        0.0
    };
    let mut need = step * count(rows) + list;
    let least = (170.0 / u).max((z - a) * 0.5);
    if z - a - need < least {
        need = step * count(rows);
    }
    if z - a - need < least {
        p.small = n > 0;
        need = 0.0;
    }
    let end = z - need;
    p.sheet = Some(Rect::from_min_max(
        pos2(26.0, a),
        pos2(w - edge, end - if need > 0.0 { 24.0 } else { 0.0 }),
    ));
    if need == 0.0 {
        return p;
    }
    let mut y = end + 8.0;
    if !p.small {
        for i in 0..n {
            p.stickers.push(Rect::from_min_size(
                pos2(
                    26.0 + (sw + 20.0) * count(i % cols),
                    y + step * count(i / cols),
                ),
                vec2(sw, sh),
            ));
        }
        y += step * count(rows);
    }
    if files && z - y > list_size(u, small) / u * LIST_LEAD + 4.0 {
        p.files = Some(Rect::from_min_max(
            pos2(34.0, y),
            pos2(w - edge.max(64.0), z),
        ));
    }
    p
}

/// The state of the window's wall.
#[derive(Default)]
pub struct Wall {
    dots: Option<Dots>,
    /// The parts of the poster, of what is pasted on it, and of the red one.
    keep: Keep,
    glue: Keep,
    red: Keep,
    stamp: u64,
    glued: u64,
    /// The room the poster's parts were cut for.
    room: Option<Room>,
    turn: Turn,
    /// The poster on show and the one under it.
    top: Vec<Arc<Mesh>>,
    under: Vec<Arc<Mesh>>,
    page: Option<Page>,
    page_rev: u64,
    page_born: f64,
    old_page: Option<(Page, Rect)>,
    page_at: Option<Rect>,
    /// The colour of the list of files; it changes when the new poster has got there.
    list_ink: Option<Color32>,
    said: Option<(String, f64)>,
    needed: Option<u64>,
    freed: Option<f64>,
    side: Side,
    /// How far the pointing hand reaches over the poster (points).
    reach: f32,
}

/// Long ago.
const OLD: f64 = 1.0e3;

#[allow(clippy::cast_possible_truncation)]
fn since(time: f64, at: f64) -> f32 {
    (time - at) as f32
}

impl Wall {
    #[allow(clippy::too_many_lines)]
    pub fn show(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let story = cx.story;
        let set = setup(ui, cx);
        if self.dots.is_none() {
            self.dots = Some(Dots::new(ui));
        }
        let stamp = stamp(&set, rect, cx.small);
        if stamp != self.stamp {
            self.stamp = stamp;
            self.keep.clear();
            self.glue.clear();
            self.red.clear();
            self.under.clear();
        }
        let p = ui.painter().clone();
        // The side is as wide as its words need; the poster gets the rest.
        let k = (rect.width() / 1440.0).min(rect.height() / 900.0);
        let side_k = (19.0 * k).clamp(11.5, 32.0) * cx.small / 19.0;
        let side_x = rect.right() - side::WIDE * side_k;
        let at = Rect::from_min_max(rect.min, pos2(side_x, rect.bottom()));
        let u = (at.width() / 1078.0).min(at.height() / 900.0).max(0.05);
        self.reach = side::reach(story, side_k);

        // What to put up.
        let settled = cx.jump || cx.still;
        let before = self.turn.step;
        let (spec, new) = self.turn.next(story, settled, cx);
        if new && self.turn.fixed {
            self.keep.clear();
        } else if new {
            self.keep.clear();
            self.under = if settled {
                Vec::new()
            } else {
                std::mem::take(&mut self.top)
            };
            // The sheet stays when only the poster above it changes, as when a command fails.
            let stays = settled || before.is_some() && before == self.turn.step;
            self.old_page = if stays {
                None
            } else {
                self.page.take().zip(self.page_at)
            };
        } else if settled {
            self.under.clear();
            self.old_page = None;
        }
        let age = self.turn.age(cx);
        let open = self.turn.moment(story, cx);
        let say = self
            .turn
            .say
            .clone()
            .filter(|_| spec.topic == Topic::Failed && story.mood != Mood::Needs);
        if age < 1.4 && set.slam != Slam::Off {
            cx.frame(Pace::Full);
        }
        if story.mood == Mood::Done {
            cx.t01(story.mood_on, 0.0, 2.5);
        }
        match (&say, &self.said) {
            (Some(s), Some((old, _))) if s == old => {}
            (Some(s), _) => {
                self.said = Some((s.clone(), cx.time - if settled { OLD } else { 0.0 }))
            }
            (None, _) => self.said = None,
        }

        let needs = story.needs.as_ref().filter(|_| story.mood == Mood::Needs);
        let need_age = needs.map_or(0.0, |n| if set.slam == Slam::Off { 99.0 } else { n.on });
        if settled {
            self.freed = None;
        } else if self.needed.is_some() && needs.is_none() {
            self.freed = Some(cx.time);
        }
        // Another question gets another slip of paper.
        let asked = needs.map(|n| n.since_ms ^ u64::from(crate::kit::hash_str(&n.what)));
        if asked != self.needed {
            self.needed = asked;
            self.red.clear();
        }

        let shown = needs.is_none() || need_age < 0.5;
        let finale =
            matches!(spec.topic, Topic::Done | Topic::Stopped) || story.mood == Mood::Failed;
        if shown {
            self.poster(&p, &set, at, u, age, &spec, &open, finale, cx);
        }
        if let Some(n) = needs {
            self.needs(ui, &set, rect, at, u, n, need_age, cx);
        } else if let Some(f) = self.freed {
            let out = since(cx.time, f);
            if out < 0.36 && set.slam != Slam::Off {
                cx.frame(Pace::Full);
                if let Some(dots) = &self.dots {
                    let mut b = Board::new(&set, dots, &mut self.red, rect, u, 99.0);
                    art::needs_off(&mut b, out);
                    paint(&p, &b.out);
                }
            } else {
                self.freed = None;
            }
        }
        if (needs.is_some() || shown)
            && let Some(dots) = &self.dots
        {
            let l = side::Look {
                setup: set,
                dots,
                x: side_x,
                rect,
                k: side_k,
                alarm: needs.is_some() && need_age > 0.24,
                stamp,
            };
            self.side.show(ui, &l, cx);
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn poster(
        &mut self,
        p: &Painter,
        set: &Setup,
        at: Rect,
        u: f32,
        age: f32,
        spec: &Spec,
        m: &Moment,
        finale: bool,
        cx: &mut Cx,
    ) {
        let story = cx.story;
        let settled = cx.jump || cx.still || set.slam == Slam::Off;
        // The page is copied only when the story changed or is being typed.
        let typing = |p: &Option<Page>| match p {
            Some(Page::Code(c, _)) => c.typing(),
            Some(Page::Term(t)) => t.open || t.shown < t.lines.len(),
            None => false,
        };
        if (self.page_rev != story.rev || typing(&self.page) || self.page.is_none())
            && !self.turn.held
        {
            self.page_rev = story.rev;
            let new = if finale {
                None
            } else {
                page_of(story, spec, self.turn.step)
            };
            let step = |p: &Option<Page>| p.as_ref().map(Page::step);
            if new.is_some() && step(&new) != step(&self.page) {
                self.page_born = cx.time - if settled { OLD } else { 0.0 };
            }
            self.page = new;
        }
        if settled {
            self.page_born = self.page_born.min(cx.time - OLD);
        }
        let sheet = self.page.is_some() || finale;
        let all = if finale || !cx.on("stickers") {
            0
        } else {
            story.agents.len().saturating_sub(1)
        };
        // At most three pieces of paper: three helpers, or two and how many more there are.
        let most = if all <= if sheet { 3 } else { 2 } {
            all
        } else {
            2
        };
        let helpers = pick(story, most);
        let extra = all - helpers.len();
        let (w, h) = (at.width() / u, at.height() / u);
        let mut lay = plan(
            w,
            h,
            u,
            sheet,
            (helpers.len(), extra > 0),
            if finale || story.files.len() < 2 {
                0
            } else {
                story.files.len()
            },
            cx.small,
            (self.reach + 5.0) / u,
        );
        if finale {
            let top = 596.0 * (h / 900.0).min(1.0 + (h / 900.0 - 1.0) * 0.72);
            // The rip of a failure needs less of the wall than a word in giant letters.
            let top = top
                * if spec.topic == Topic::Failed {
                    0.87
                } else {
                    1.0
                };
            // On a low window the sheet keeps enough room for the words on it.
            let top = top.min(h - 150.0 / u).max(h * 0.4);
            lay.room.top = Some(top);
            lay.sheet = Some(Rect::from_min_max(
                pos2(34.0, top + 10.0),
                pos2(w - 60.0, h - 20.0),
            ));
        }
        let Some(dots) = &self.dots else { return };
        let ink = set.ink;

        // The room changes under a poster that stays up: a helper joins, a sheet is pasted on.
        if self.room != Some(lay.room) {
            self.room = Some(lay.room);
            self.keep.clear();
        }

        // The last poster is still there while the new one comes.
        let covered = if set.slam == Slam::Soft { 0.45 } else { 0.43 };
        if age < covered {
            paint(p, &self.under);
            if let Some((page, r)) = &self.old_page {
                let mut keep = Keep::default();
                let mut b = Board::new(set, dots, &mut keep, at, u, 99.0);
                draw_page(p, &mut b, page, *r, 0.0, 0.0, cx);
            }
        } else {
            self.under.clear();
            self.old_page = None;
        }
        let mut b = Board::new(set, dots, &mut self.keep, at, u, age);
        // Under a second helper the first one's sticker already hangs.
        art::poster(&mut b, spec, m, &lay.room);
        let mut burst = None;
        if let Some(s) = self.turn.step.and_then(|i| story.steps.get(i))
            && let Some(off) = s.off
            && s.ok == Some(true)
            && !finale
            && !self.turn.held
        {
            let words = s.result.as_str();
            match spec.topic {
                Topic::Run if s.tests.is_some() => {
                    burst = Some((
                        words,
                        (0.815 * w, 104.0 * lay.room.top.unwrap_or(600.0) / 446.0),
                        1.0,
                        off,
                    ))
                }
                Topic::Search if s.results.is_some() => {
                    burst = Some((words, (0.19 * w, 0.545 * h), 0.86, off))
                }
                _ => {}
            }
        }
        if let Some((words, at, size, off)) = burst {
            cx.t01(off, 0.0, 0.3);
            let off = if set.slam == Slam::Off { 99.0 } else { off };
            art::burst(&mut b, 80, words, at, off, size);
        }
        let notes = std::mem::take(&mut b.notes);
        let mut out = std::mem::take(&mut b.out);
        // The wall shakes a little when a poster hits it.
        let hit_at = age - 0.2;
        if set.slam == Slam::Hard && hit_at > 0.0 && hit_at < 0.4 && spec.topic != Topic::Think {
            let by = (-hit_at * 11.0).exp()
                * if spec.topic == Topic::Failed {
                    24.0
                } else {
                    10.0
                }
                * u;
            let d = vec2((hit_at * 95.0).sin(), (hit_at * 78.0).cos()) * by;
            out = out
                .into_iter()
                .map(|m| {
                    let mut m = Arc::unwrap_or_clone(m);
                    m.translate(d);
                    Arc::new(m)
                })
                .collect();
        }
        paint(p, &out);
        self.top = out;
        paste::notes(p, &b, &notes);

        // Pasted on: kept apart, as it stays when posters change.
        let names: Vec<(usize, bool)> = helpers
            .iter()
            .map(|i| (*i, story.agents.get(*i).is_some_and(Agent::done)))
            .collect();
        let glued = {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (
                &names,
                extra,
                lay.zoom.to_bits(),
                story.task_id,
                &story.prompt,
                spec.topic,
                lay.small,
                self.said.is_some(),
                story.quiet,
                self.turn.agent,
            )
                .hash(&mut h);
            lay.sheet
                .map(|r| [r.min.x, r.min.y, r.max.x, r.max.y].map(f32::to_bits))
                .hash(&mut h);
            for r in &lay.stickers {
                (r.min.x.to_bits(), r.min.y.to_bits()).hash(&mut h);
            }
            h.finish()
        };
        if glued != self.glued {
            self.glued = glued;
            self.glue.clear();
        }
        let mut b = Board::new(set, dots, &mut self.glue, at, u, age);
        if finale {
            if let Some(r) = lay.sheet {
                let won = age;
                let drop = (1.0 - land(set.slam, won, 0.5, 0.4, 1.2)) * (h - r.top() + 40.0);
                let own = story.reply.trim();
                let own = if own.is_empty() {
                    match story.mood {
                        Mood::Stopped => "You stopped it here.",
                        Mood::Failed => "It ended with an error.",
                        _ => "All done.",
                    }
                } else {
                    own
                };
                let edge = (self.reach - (at.right() - b.point((r.right(), 0.0)).x) + 8.0).max(0.0);
                paste::totals(p, &mut b, r, story, own, drop, cx.small, edge);
            }
        } else if let (Some(page), Some(r)) = (&self.page, lay.sheet) {
            let on = since(cx.time, self.page_born);
            cx.t01(on, 0.0, 0.55);
            let drop = (1.0 - go(set.slam, on, 0.12, 0.4)) * (h - r.top() + 40.0);
            // Low windows have the helpers' names on the sheet.
            let free = if lay.small && !helpers.is_empty() {
                badge_size(u, cx.small) * 1.45
            } else {
                0.0
            };
            draw_page(p, &mut b, page, r, drop, free, cx);
        }
        self.page_at = lay.sheet;
        if let Some(r) = lay.files {
            let c = if art::dark_ground(spec)
                || spec.topic == Topic::Failed
                    && matches!(spec.base, Topic::Run | Topic::Prompt | Topic::Search)
            {
                ink.w
            } else {
                ink.k
            };
            let c = if age < 0.16 {
                self.list_ink.unwrap_or(c)
            } else {
                c
            };
            self.list_ink = Some(c);
            list(p, &b, r, story, c, cx.small);
        }
        if !finale {
            for (slot, i) in helpers.iter().enumerate() {
                let (Some(a), Some(r)) = (story.agents.get(*i), lay.stickers.get(slot)) else {
                    continue;
                };
                sticker(p, &mut b, slot, *i, a, *r, lay.zoom, m.tick, cx);
            }
            if extra > 0
                && let Some(r) = lay.stickers.get(helpers.len())
            {
                more(p, &mut b, *r, extra, lay.zoom, cx);
            }
            if lay.small {
                badges(p, &mut b, &helpers, extra, story, lay.sheet, cx);
            }
        }
        self.tag(p, set, at, u, spec, age, cx);
    }

    /// The app's mark, what the user asked for, and strips with what else there is to say.
    #[allow(clippy::too_many_arguments)]
    fn tag(
        &mut self,
        p: &Painter,
        set: &Setup,
        at: Rect,
        u: f32,
        spec: &Spec,
        age: f32,
        cx: &mut Cx,
    ) {
        let Some(dots) = &self.dots else { return };
        let story = cx.story;
        let ink = set.ink;
        let mut b = Board::new(set, dots, &mut self.glue, at, u, 99.0);
        let s = (0.66 * cx.small / u).max(1.0);
        let left = 20.0 * s.min(1.3);
        let top = 17.0 * s.min(1.3);
        b.still(90, |pen| art::mark(pen, (left, top), s, ink.k, ink.w));
        let ask = story.prompt.lines().next().unwrap_or("").trim();
        if !ask.is_empty() && !matches!(spec.topic, Topic::Prompt | Topic::Ready) {
            let size = 25.0 * s;
            let x = left + 152.0 * s;
            let most = (b.w * if at.width() < 700.0 { 0.84 } else { 0.62 } - x)
                .max(120.0 / u)
                .min(b.w - x - 40.0);
            let (t, fs) = text::fit(
                p,
                ask,
                BLACK,
                size * u,
                (size * u * 0.86).max(11.5),
                (most - 30.0 * s) * u,
            );
            let w = text::width(p, &t, BLACK, fs) / u + 30.0 * s;
            let r = Rect::from_min_size(pos2(x, top + 2.0 * s), vec2(w, 41.0 * s));
            b.still(91, |pen| {
                let c = [
                    (r.left() + 4.0 * s, r.top()),
                    (r.right() + 4.0 * s, r.top()),
                    (r.right(), r.bottom()),
                    (r.left(), r.bottom()),
                ];
                pen.line(&c, true, 6.0 * s, ink.w);
                pen.poly(&c, ink.k);
            });
            paint(p, &b.out);
            b.out.clear();
            text::put(
                p,
                b.point((r.center().x + 1.0, r.center().y)),
                Align2::CENTER_CENTER,
                &t,
                BLACK,
                fs,
                ink.w,
            );
        } else {
            paint(p, &b.out);
            b.out.clear();
        }
        // Strips under it.
        let size = (44.0_f32).max(14.0 * cx.small / u);
        let mut y = top + 74.0 * s;
        let most = b.w * 0.66;
        if let Some(a) = story.agents.get(self.turn.agent)
            && self.turn.agent > 0
            && story.mood == Mood::Working
        {
            let t = format!("Helper: {}", a.name);
            b.age = age;
            art::strip(
                &mut b,
                92,
                &t,
                (24.0, y),
                size * 0.8,
                most,
                -0.03,
                ink.w,
                ink.k,
                0.3,
            );
            y += size * 1.02;
        }
        if let Some((t, on)) = &self.said {
            b.age = since(cx.time, *on);
            cx.t01(b.age, 0.0, 0.9);
            let x = art::strip(
                &mut b,
                93,
                "THINKING",
                (24.0, y),
                size,
                most,
                -0.05,
                ink.y,
                ink.k,
                0.05,
            );
            let (at, most) = (
                (x + 8.0, y - (x - 24.0) * 0.05 * b.tilt),
                (b.w * 0.92 - x).max(200.0),
            );
            art::strip(&mut b, 94, t, at, size, most, -0.05, ink.w, ink.k, 0.14);
        } else if story.quiet && story.mood == Mood::Working {
            b.age = 99.0;
            art::strip(
                &mut b,
                95,
                "Quiet. Nothing new for a while.",
                (24.0, y),
                size * 0.8,
                most,
                -0.03,
                ink.w,
                ink.k,
                0.0,
            );
        }
        let notes = std::mem::take(&mut b.notes);
        paint(p, &b.out);
        paste::notes(p, &b, &notes);
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn needs(
        &mut self,
        ui: &mut Ui,
        set: &Setup,
        rect: Rect,
        at: Rect,
        u: f32,
        n: &crate::story::Needs,
        age: f32,
        cx: &mut Cx,
    ) {
        let Some(dots) = &self.dots else { return };
        let p = ui.painter().clone();
        let ink = set.ink;
        let mut b = Board::new(set, dots, &mut self.red, rect, u, age);
        let pw = at.width() / u;
        let full = (b.h / 900.0).min(1.8);
        // It knocks twice, then stands still.
        let mut knock = 0.0;
        if set.slam != Slam::Off && age < 2.9 {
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
        b.tilt = set.tilt;
        // What it wants to do, as written, large: the one thing to read before answering. The two
        // giant words give way when it is long.
        let from = (1.0 - b.go(0.5, 0.35)) * -(pw + 80.0);
        let foot = (26.0_f32).max(12.0 / u);
        let left = 40.0;
        let right = pw - 60.0_f32.max((self.reach + 6.0) / u + 10.0);
        let gap = 24.0_f32.max(9.0 / u);
        let slip_w = (right - left) * u;
        // Small, the two words stand on one line under the names at the top.
        let tags = 46.0 / u;
        let head = |t: f32, row: bool| if row { tags + 175.0 * t } else { 474.0 * t };
        let high = b.h;
        let fit = |t: f32, row: bool| {
            let room = high - foot - head(t, row);
            // The button takes what is left, but never less than a good target.
            let part = if row { 0.17 } else { 0.24 };
            let least = 60.0_f32.max(room * u * part).min(room * u * 0.45);
            let most = vec2(slip_w, room * u - gap * u - least);
            (Ask::fit(&p, n, most, u, cx.small, ink.k), room, least)
        };
        let (mut t, mut row, mut all) = (full, false, fit(full, false));
        for (part, one) in [(0.86, false), (1.0, true), (0.8, true), (0.6, true)] {
            if !all.0.what.elided {
                break;
            }
            (t, row) = (full * part, one);
            all = fit(t, row);
        }
        let (ask, room, least) = all;
        let words = head(t, row);
        let wide = if row {
            // The hand may point just beside it.
            pw + 30.0 - (self.reach + 8.0) / u
        } else {
            pw
        };
        art::needs(&mut b, wide.min(pw), t, row.then_some(tags), knock);
        paint(&p, &b.out);
        b.out.clear();

        let mut slip_h = ask.h / u;
        let button_h = (room - slip_h - gap).min(288.0 * t).max(least / u);
        // On a high window the slip gets more air before anything stays empty.
        let spare = (room - slip_h - gap - button_h).max(0.0);
        let air = spare.min(slip_h * 0.5);
        slip_h += air;
        let slip = Rect::from_min_size(
            pos2(left, words + (spare - air) * 0.35),
            vec2(right - left, slip_h),
        );
        b.moved(70, (from, 0.0), |pen| {
            let step = 9.0_f32.max(4.0 / u);
            pen.poly(
                &super::cut::torn(slip.translate(vec2(12.0, 14.0)), 4.0, 31, step),
                ink.k,
            );
            pen.poly(&super::cut::torn(slip, 4.0, 31, step), ink.w);
        });
        paint(&p, &b.out);
        b.out.clear();
        let corner = b.point((slip.left() + from, slip.top()));
        ask.draw(&p, Rect::from_min_size(corner, slip.size() * u), ink);

        // The one thing to do.
        let up = (1.0 - b.land(0.6, 0.32, 1.7)) * (button_h + 60.0);
        let r = Rect::from_min_size(
            pos2(left - 5.0, slip.bottom() + gap),
            vec2(right - left + 5.0, (button_h - 14.0).max(20.0)),
        );
        let place = Rect::from_min_max(
            b.point((r.left(), r.top())),
            b.point((r.right() + 10.0, r.bottom() + 12.0)),
        );
        let h = hit(ui, place, "open chat", "Open chat");
        let (over, down) = (h.hovered(), h.is_pointer_button_down_on());
        if over {
            ui.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let hand = set.hand;
        b.live(|pen| {
            pen.with(Affine::shift(vec2(0.0, up)), |pen| {
                paste::button(pen, r, "Open chat", hand, ink.k, ink.w, over, down)
            });
        });
        paint(&p, &b.out);
        if h.clicked() {
            cx.act(LookAction::OpenChat);
        }
        self.tag(&p, set, at, u, &Spec::new(Topic::Edit, "", "", 0), 99.0, cx);
    }
}

/// What the slip on the red poster says: the question small, what it is about large, and why.
pub struct Ask {
    pub ask: Arc<egui::Galley>,
    pub what: Arc<egui::Galley>,
    why: Arc<egui::Galley>,
    /// The question stands beside what it is about, not over it.
    beside: bool,
    /// Something to allow: marked like with a marker pen.
    mark: bool,
    pad: egui::Vec2,
    gap: f32,
    /// How high the slip must be (points).
    pub h: f32,
}

impl Ask {
    /// Everything as large as it goes on a slip of at most `size` points.
    pub fn fit(
        p: &Painter,
        n: &crate::story::Needs,
        size: egui::Vec2,
        u: f32,
        small: f32,
        c: Color32,
    ) -> Ask {
        let what = n.what.trim();
        let face = if n.permission { MONO_BOLD } else { BOLD };
        let big = (44.0 * u).max(17.0 * small).min(58.0);
        let least = 12.5 * small;
        let note = (29.0 * u).max(14.0 * small).min(40.0);
        let pad = vec2((38.0 * u).max(14.0), (22.0 * u).max(9.0));
        let inner = (size.x - pad.x * 2.0).max(40.0);
        let gap = note * 0.42;
        let own = text::width(p, what, face, big);
        let side = text::width(p, &n.ask, BOLD, note).max(text::width(p, &n.why, BOLD, note));
        let beside = !what.is_empty() && !what.contains('\n') && own + side + note * 2.0 < inner;
        let words = |t: &str, rows| {
            let w = if beside { side + 4.0 } else { inner };
            text::wrapped(p, t, BOLD, note, 1.1, w, rows, c)
        };
        let (ask, why) = (words(&n.ask, 2), words(&n.why, 3));
        let high = |g: &egui::Galley, t: &str| if t.is_empty() { 0.0 } else { g.size().y };
        let around = high(&ask, &n.ask) + high(&why, &n.why);
        let gaps = gap * (count(usize::from(!n.why.is_empty())) + 1.0);
        let room = (size.y - pad.y * 2.0 - around - gaps).max(least * LEAD);
        let mut s = big;
        if !beside {
            // Measured at one size: every size tried would fill the glyph texture.
            while s > least {
                let g = text::wrapped(p, what, face, big, LEAD, inner * big / s * 0.985, 99, c);
                if g.size().y * s / big <= room {
                    break;
                }
                s = (s * 0.94).max(least);
            }
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rows = (room / (s * LEAD) + 0.02).floor().max(1.0) as usize;
        let what_g = text::wrapped(
            p,
            what,
            face,
            s,
            LEAD,
            if beside { own + 4.0 } else { inner },
            rows,
            c,
        );
        let ask = if what_g.elided {
            // Never leave it a secret that there is more to read.
            words(&format!("{} It goes on in the chat.", n.ask), 2)
        } else {
            ask
        };
        let what_h = high(&what_g, what);
        let h = pad.y * 2.0
            + if beside {
                what_h.max(around)
            } else {
                around + what_h + gaps
            };
        Ask {
            ask,
            what: what_g,
            why,
            beside,
            mark: n.permission,
            pad,
            gap,
            h,
        }
    }

    pub fn draw(self, p: &Painter, r: Rect, ink: Inks) {
        let r = r.shrink2(self.pad);
        let what_h = if self.what.is_empty() {
            0.0
        } else {
            self.what.size().y
        };
        let marked = |at: egui::Pos2, g: &egui::Galley| {
            if !self.mark {
                return;
            }
            for row in &g.rows {
                let q = row.rect().translate(at.to_vec2());
                if q.width() > 1.0 {
                    let by = vec2(q.height() * 0.22, -q.height() * 0.04);
                    p.rect_filled(q.expand2(by), 0.0, ink.y);
                }
            }
        };
        if self.beside {
            let at = pos2(r.left(), r.center().y - what_h / 2.0);
            marked(at, &self.what);
            p.galley(at, self.what, ink.k);
            let h = [&self.ask, &self.why].map(|g| if g.is_empty() { 0.0 } else { g.size().y });
            let mut y = r.center().y - (h[0] + h[1]) / 2.0;
            for (g, h) in [self.ask, self.why].into_iter().zip(h) {
                if h > 0.0 {
                    p.galley(pos2(r.right() - g.size().x, y), g, ink.k);
                    y += h;
                }
            }
            return;
        }
        let why_h = if self.why.is_empty() {
            0.0
        } else {
            self.why.size().y + self.gap
        };
        let mut y =
            r.center().y - (self.ask.size().y + self.gap + what_h + why_h).min(r.height()) / 2.0;
        let h = self.ask.size().y;
        p.galley(pos2(r.left(), y), self.ask, ink.k);
        y += h + self.gap;
        if what_h > 0.0 {
            let at = pos2(r.left() + if self.mark { self.gap * 0.5 } else { 0.0 }, y);
            marked(at, &self.what);
            p.galley(at, self.what, ink.k);
            y += what_h + self.gap;
        }
        if why_h > 0.0 {
            p.galley(pos2(r.left(), y), self.why, ink.k);
        }
    }
}

/// Line height of what a question is about.
const LEAD: f32 = 1.24;

pub fn paint(p: &Painter, m: &[Arc<Mesh>]) {
    for m in m {
        p.add(Shape::Mesh(m.clone()));
    }
}

/// The helpers worth a sticker: those at work first, then the latest.
pub fn pick(story: &Story, most: usize) -> Vec<usize> {
    let mut v: Vec<usize> = story.helpers().map(|(i, _)| i).collect();
    let n = v.len();
    if n > most {
        v.sort_by_key(|i| {
            let a = &story.agents[*i];
            (a.done(), std::cmp::Reverse(a.end_ms.unwrap_or(0)), *i)
        });
        v.truncate(most);
        v.sort_unstable();
    }
    v
}

/// The sheet with its heading.
fn badge_size(u: f32, small: f32) -> f32 {
    (20.0 * u).max(12.0 * small)
}

fn draw_page(p: &Painter, b: &mut Board, page: &Page, r: Rect, drop: f32, free: f32, cx: &mut Cx) {
    let (u, ink) = (b.k(), b.ink);
    let from = b.out.len();
    paste::paper(b, 61, r, 21, vec2(17.0, 19.0), false, drop);
    for m in b.out.drain(from..) {
        p.add(Shape::Mesh(m));
    }
    let at = b.point((r.left(), r.top() + drop));
    let out = Rect::from_min_size(at, r.size() * u);
    let inner = out.shrink2(vec2((32.0 * u).max(12.0), (20.0 * u).max(8.0)));
    let hs = (26.0 * u).max(14.0 * cx.small).min(48.0 * cx.small);
    let head_h = hs * 1.34;
    let y = inner.top() + head_h * 0.45;
    let (name, right) = match page {
        Page::Code(c, n) => (c.path.as_str(), n.as_str()),
        Page::Term(t) => (t.cmd.lines().next().unwrap_or(""), ""),
    };
    let mut room = inner.width();
    if !right.is_empty() {
        let w = text::put(
            p,
            pos2(inner.right(), y),
            Align2::RIGHT_CENTER,
            right,
            BLACK,
            hs,
            ink.k,
        );
        room -= w.width() + hs;
    }
    paste::line(
        p,
        pos2(inner.left(), y),
        Align2::LEFT_CENTER,
        name,
        BLACK,
        hs,
        hs * 0.62,
        room,
        ink.k,
    );
    let rule = inner.top() + head_h;
    p.line_segment(
        [pos2(inner.left(), rule), pos2(inner.right(), rule)],
        egui::Stroke::new((4.0 * u).max(2.0), ink.k),
    );
    let body = Rect::from_min_max(
        pos2(inner.left(), rule + hs * 0.28),
        pos2(inner.right(), inner.bottom() - free),
    );
    if body.height() < 14.0 {
        return;
    }
    let size = (15.2 * u.min(1.9)).max(12.0) * cx.small;
    match page {
        Page::Code(c, _) => {
            let size = size * paste::roomy(p, body, c, size);
            paste::show_code(p, body, c, size, ink, cx);
        }
        Page::Term(t) if t.shown == 0 || t.lines.is_empty() => {
            let took = cx
                .story
                .steps
                .get(t.step)
                .map_or(0, |s| s.took_ms(cx.story.now_ms));
            let took = crate::story::clock(took);
            let size = (26.0 * u).clamp(14.0, 40.0) * cx.small;
            paste::waiting(p, b.pen(), body, t, &took, size, b.hand, ink, cx.small);
        }
        Page::Term(t) => paste::show_term(p, body, t, (size.max(11.5), (23.0 * u).max(size)), ink),
    }
}

/// Points of a letter in the list of files, and its line height.
fn list_size(u: f32, small: f32) -> f32 {
    (20.5 * u).clamp(12.0, 40.0) * small.max(0.92)
}
const LIST_LEAD: f32 = 1.32;

/// Side by side when there is room for that.
fn list_cols(w: f32, size: f32) -> usize {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = (w / (size * 15.0)).floor().max(1.0) as usize;
    n.min(3)
}

/// The files of the task, printed straight onto the poster.
fn list(p: &Painter, b: &Board, r: Rect, story: &Story, c: Color32, small: f32) {
    let u = b.k();
    let r = Rect::from_min_max(
        b.point((r.left(), r.top())),
        b.point((r.right(), r.bottom())),
    );
    let size = list_size(u, small);
    let row = size * LIST_LEAD;
    let n = story.files.len();
    let cols = list_cols(r.width(), size);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let slots = (r.height() / row).floor().max(0.0) as usize * cols;
    if slots == 0 {
        return;
    }
    let show = if n > slots { slots - 1 } else { n };
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|i| {
        std::cmp::Reverse((story.files[*i].active.is_some(), story.files[*i].step))
    });
    order.truncate(show);
    order.sort_unstable();
    let gap = size * 1.6;
    let w = (r.width() - gap * count(cols - 1)) / count(cols);
    let place = |i: usize| {
        Rect::from_min_size(
            pos2(
                r.left() + (w + gap) * count(i % cols),
                r.top() + row * count(i / cols),
            ),
            vec2(w, row),
        )
    };
    for (at, i) in order.iter().enumerate() {
        let f = &story.files[*i];
        let v = if f.edits > 0 {
            paste::change(f.add, f.del)
        } else {
            "read".to_owned()
        };
        paste::leader(p, place(at), &f.name, &v, size, (size * 0.8).max(11.0), c);
    }
    if show < n {
        let left = n - show;
        let t = match (show, left) {
            (0, _) => format!("{left} files so far"),
            (_, 1) => "and one more file".to_owned(),
            _ => format!("and {left} more files"),
        };
        paste::line(
            p,
            place(show).left_center(),
            Align2::LEFT_CENTER,
            &t,
            BOLD,
            size,
            11.0,
            w,
            c,
        );
    }
}

/// What a helper does, in words, and what came of it.
fn doing(story: &Story, a: &Agent) -> (String, String) {
    let s = a.step.and_then(|i| story.steps.get(i));
    let edits: Vec<_> = story
        .files
        .iter()
        .filter(|f| f.edits > 0 && story.agents.get(f.agent).is_some_and(|o| o.id == a.id))
        .collect();
    let (add, del) = edits
        .iter()
        .fold((0, 0), |(x, y), f| (x + f.add, y + f.del));
    let sum = if add + del > 0 {
        paste::change(add, del)
    } else {
        String::new()
    };
    let steps = format!("{} step{}", a.steps, if a.steps == 1 { "" } else { "s" });
    if a.done() {
        let what = match edits.as_slice() {
            [] => "Finished".to_owned(),
            [f] => format!("Done with {}", f.name),
            more => format!("Done with {} files", more.len()),
        };
        return (what, if sum.is_empty() { steps } else { sum });
    }
    match s {
        Some(s) if s.kind.is_work() => {
            let what = format!("{} {}", s.verb, s.target);
            (what, if sum.is_empty() { steps } else { sum })
        }
        _ if a.task.is_empty() => ("Getting started".to_owned(), String::new()),
        _ => (a.task.clone(), String::new()),
    }
}

/// The outline of a sticker (as if on a sheet of 337 by 122).
fn outline(style: usize) -> Vec<P> {
    match style {
        0 => {
            let mut v: Vec<P> = rag((6.0, 8.0), (356.0, 0.0), 3.0, 71, 9.0);
            v.extend([
                (366.0, 30.0),
                (352.0, 60.0),
                (366.0, 92.0),
                (358.0, 118.0),
                (0.0, 120.0),
                (12.0, 88.0),
                (0.0, 56.0),
                (12.0, 30.0),
            ]);
            v
        }
        1 => vec![
            (0.0, 6.0),
            (362.0, 0.0),
            (366.0, 116.0),
            (330.0, 121.0),
            (4.0, 117.0),
        ],
        _ => vec![
            (4.0, 0.0),
            (344.0, 6.0),
            (366.0, 28.0),
            (360.0, 120.0),
            (22.0, 116.0),
            (0.0, 96.0),
        ],
    }
    .into_iter()
    .map(|(x, y)| (x * 0.92, y))
    .collect()
}

/// A name for a sign `w` wide with letters `h` high: its end goes when it would get too thin.
fn badge(name: &str, w: f32, h: f32) -> String {
    let mut n = letters::loud(name.trim());
    let fits = |n: &str| letters::units(n) / 100.0 * h * 0.4 <= w;
    if fits(&n) {
        return n;
    }
    while !fits(&n) && n.pop().is_some() {}
    n.pop();
    format!("{}\u{2026}", n.trim_end())
}

/// A helper's sticker.
#[allow(clippy::too_many_arguments)]
fn sticker(
    p: &Painter,
    b: &mut Board,
    slot: usize,
    i: usize,
    a: &Agent,
    r: Rect,
    z: f32,
    tick: f32,
    cx: &mut Cx,
) {
    let story = cx.story;
    let ink = b.ink;
    let hand = b.hand;
    let style = (i - 1) % 3;
    let (bg, fg, name_ink) = match style {
        0 => (ink.w, ink.k, ink.k),
        1 => (ink.k, ink.w, ink.y),
        _ => (ink.y, ink.k, ink.k),
    };
    let rim = if style == 1 { ink.w } else { ink.k };
    let p0 = land(b.slam, a.on, 0.1, 0.42, 1.6);
    cx.t01(a.on, 0.0, 0.6);
    let busy = !a.done() && story.mood == Mood::Working;
    let mut thump = 0.0;
    if let Some(off) = a.off
        && b.slam != Slam::Off
    {
        cx.t01(off, 0.0, 0.5);
        if off < 0.5 {
            thump = (-off * 9.0).exp() * (off * 30.0).sin();
        }
    }
    let seat = [-2.2_f32, 1.6, -1.2][style].to_radians() * b.tilt;
    let turn = seat + (1.0 - p0) * 0.5 + thump * 0.09;
    #[allow(clippy::cast_possible_truncation)]
    let id = 100 + slot as u32 * 4;
    let can = letters::can_cut(&a.name);
    let u = b.k();
    let mid = r.center();
    let hop = if busy {
        (tick * 5.0 + count(i)).sin().abs() * -3.0
    } else {
        0.0
    };
    let by = ((1.0 - p0) * (b.w - r.left() + 60.0), hop);
    let at = Affine::scale(z, z).then(Affine::shift(r.min.to_vec2()));
    let name = badge(&a.name, 176.0, 40.0);
    let base = b.piece(id, |pen| {
        pen.with(at, |pen| {
            let o = outline(style);
            let shade: Vec<P> = o.iter().map(|q| (q.0 + 9.0, q.1 + 11.0)).collect();
            pen.poly(&shade, ink.k);
            pen.line(&o, true, 10.0, rim);
            pen.poly(&o, bg);
            if can {
                let w = (letters::units(&name) / 100.0 * 40.0 * 0.82).min(176.0);
                pen.word(
                    &name,
                    hand,
                    &Quad::new((130.0, 15.0, 55.0), (130.0 + w, 15.0, 55.0)),
                    name_ink,
                );
            }
        });
    });
    let about = (mid.x, mid.y);
    b.half(&base, by, turn, about);
    let look = if busy {
        (tick * 2.2 + count(i)).sin()
    } else {
        0.0
    };
    let face = {
        let mut pen = b.pen();
        let m = Affine::scale(1.04, 1.04)
            .then(Affine::shift(vec2(66.0, 61.0)))
            .then(at);
        pen.with(m, |pen| {
            art::face(
                pen,
                i - 1,
                ink.k,
                ink.y,
                ink.w,
                look,
                a.done(),
                if (style == 0) == ((i - 1) % 5 == 1) {
                    Some(ink.k)
                } else {
                    None
                },
            )
        });
        pen.done()
    };
    b.half(&face, by, turn, about);
    paint(p, &b.out);
    b.out.clear();
    // Its words turn with it.
    let m = Affine::turn(turn)
        .about(mid)
        .then(Affine::shift(vec2(by.0, by.1)));
    let place = |x: f32, y: f32| {
        let q = m.apply(r.min + vec2(x, y) * z);
        b.point((q.x, q.y))
    };
    let (what, sum) = doing(story, a);
    let size = (21.0 * z * u).max(11.0 * cx.small).min(44.0);
    let room = 182.0 * z * u;
    let put = |x: f32, y: f32, t: &str, face: crate::kit::Face, size: f32, c: Color32| {
        let (t, s) = text::fit(p, t, face, size, size * 0.86, room);
        text::put_turned(
            p,
            place(x, y),
            Align2::LEFT_CENTER,
            turn,
            text::galley(p, &t, face, s, c),
            c,
        );
    };
    if !can {
        put(
            130.0,
            36.0,
            &a.name,
            BLACK,
            (34.0 * z * u).min(70.0),
            name_ink,
        );
    }
    let lead = (size / (z * u)).max(21.0);
    if sum.is_empty() {
        put(131.0, 80.0, &what, BOLD, size, fg);
    } else {
        put(131.0, 84.0 - lead * 0.52, &what, BOLD, size, fg);
        put(131.0, 84.0 + lead * 0.58, &sum, BOLD, size, fg);
    }
}

/// The helpers there is no room for.
fn more(p: &Painter, b: &mut Board, r: Rect, n: usize, z: f32, cx: &Cx) {
    let ink = b.ink;
    let u = b.k();
    let t = format!("+{n} more helper{}", if n == 1 { "" } else { "s" });
    let size = (23.0 * z * u).max(11.5 * cx.small);
    let w = (text::width(p, &t, BLACK, size) / u + 34.0 * z).min(r.width());
    let h = (size * 1.4 / u).min(40.0 * z);
    b.still(140, |pen| {
        let c = [(0.0, 2.0), (w, 0.0), (w - 4.0, h), (4.0, h + 2.0)]
            .map(|(x, y)| (r.left() + 4.0 + x, r.top() + 5.0 * z + y));
        pen.slab(&c, (6.0, 7.0), ink.w, ink.k);
        pen.line(&c, true, 7.0, ink.k);
        pen.poly(&c, ink.w);
    });
    paint(p, &b.out);
    b.out.clear();
    text::put(
        p,
        b.point((r.left() + 3.0 + w / 2.0, r.top() + 6.0 * z + h / 2.0)),
        Align2::CENTER_CENTER,
        &t,
        BLACK,
        size,
        ink.k,
    );
}

/// Only faces with their names in a row: there is no room for stickers.
#[allow(clippy::too_many_arguments)]
fn badges(
    p: &Painter,
    b: &mut Board,
    helpers: &[usize],
    extra: usize,
    story: &Story,
    sheet: Option<Rect>,
    cx: &Cx,
) {
    let ink = b.ink;
    let u = b.k();
    let size = badge_size(u, cx.small);
    let h = size * 1.75;
    let at = b.point((
        sheet.map_or(30.0, |r| r.left() + 14.0),
        sheet.map_or(b.h - 20.0, |r| r.bottom() + 6.0),
    ));
    let end = b.point((b.w - 40.0, 0.0)).x;
    let mut x = at.x;
    let y = at.y - h;
    let mut names: Vec<(Option<usize>, String, bool)> = helpers
        .iter()
        .filter_map(|i| {
            story
                .agents
                .get(*i)
                .map(|a| (Some(*i), a.name.clone(), a.done()))
        })
        .collect();
    if extra > 0 {
        names.push((None, format!("+{extra}"), false));
    }
    let n = names.len();
    for (j, (i, t, done)) in names.into_iter().enumerate() {
        let room = (end - x) / count(n - j) - 10.0;
        let lead = if i.is_some() { h * 1.1 } else { size * 0.5 };
        if room < lead + size * 2.0 {
            break;
        }
        let (t, s) = text::fit(p, &t, BLACK, size, size * 0.85, room - lead - size * 0.6);
        let w = lead + text::width(p, &t, BLACK, s) + size * 0.6;
        let mut pen = Pen::new_like(&b.pen());
        pen.m = Affine::ID;
        let c = [
            (x, y + 1.0),
            (x + w, y),
            (x + w - 2.0, y + h),
            (x + 1.0, y + h - 1.0),
        ];
        pen.slab(&c, (3.0, 4.0), ink.w, ink.k);
        pen.line(&c, true, 3.0, ink.k);
        pen.poly(&c, if done { ink.w } else { ink.y });
        if let Some(i) = i {
            let k = h / 124.0;
            pen.with(
                Affine::scale(k, k).then(Affine::shift(vec2(x + h * 0.52, y + h * 0.5))),
                |pen| art::face(pen, i - 1, ink.k, ink.y, ink.w, 0.0, done, None),
            );
        }
        p.add(Shape::Mesh(pen.done()));
        text::put(
            p,
            pos2(x + lead, y + h * 0.5),
            Align2::LEFT_CENTER,
            &t,
            BLACK,
            s,
            ink.k,
        );
        x += w + 9.0;
    }
}
