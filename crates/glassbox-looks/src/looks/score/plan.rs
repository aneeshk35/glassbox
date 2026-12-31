//! Writes the session down as music: which signs, how much room each takes, where the bars and
//! the lines of music ("systems") break.
//!
//! Room is counted in staff spaces along the stave, so the same plan fits any window. Steps are
//! only ever added at the end, and nothing here looks ahead, so what is already written never
//! moves to another line.

use crate::kit;
use crate::story::{Kind, Step, Story};

/// Staves below the main one (more helpers at once share them).
pub const LANES: usize = 3;
/// A line may be squeezed to this much of its natural width before a new one begins.
pub const SQUEEZE: f32 = 0.8;
/// Most notes of one edit.
const RUN_MAX: u32 = 12;
/// Room between the notes of an edit, and extra before each new group.
const NOTE: f32 = 1.28;
const GROUP: f32 = 0.5;
/// The bar it waits in, and how much of that a line need not have room for (once answered it is an
/// ordinary command again, and must not have pushed it to a new line).
const SILENT: f32 = 13.0;
const SPARE: f32 = SILENT - 5.8;
/// Most letters of a helper's name.
pub const NAME_MAX: usize = 18;
/// Room for the sign at the start of a helper's stave.
const CLEF: f32 = 4.6;

/// How a step is written.
#[derive(Clone, Debug, PartialEq)]
pub enum Fig {
    /// The user asked.
    Ask,
    /// The agent said something.
    Rest,
    /// Reading: two notes held.
    Held { high: f32 },
    /// Searching: small notes that climb.
    Climb { n: usize },
    /// On the web: a chord rolled upward.
    Rolled,
    /// Calls a helper in; the helper (an agent).
    Call { who: Option<usize> },
    /// Editing: a run of quick notes, each with its place (spaces), pitch and group.
    Run {
        notes: Vec<(f32, f32, u8)>,
        beams: usize,
    },
    /// A command: strokes on a drum.
    Drum { n: usize },
    /// Another tool: diamonds.
    Odd,
    /// It waits for the user.
    Silent,
    /// The closing chord.
    Close,
}

/// A step on the page.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Index in the story's steps, counting on through `ahead`; `None`: a question without a step.
    pub i: Option<usize>,
    pub seq: u64,
    pub ahead: bool,
    /// 0: the main stave.
    pub lane: usize,
    pub fig: Fig,
    pub failed: bool,
    /// From and to, in spaces from the start of the line.
    pub q: [f32; 2],
    /// Its natural width.
    pub w: f32,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    pub q: f32,
    /// The number of the bar that begins here.
    pub number: usize,
    /// A new prompt begins here.
    pub heavy: bool,
    /// A repeat sign already stands here.
    pub silent: bool,
}

/// Part of a helper's stave.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub lane: usize,
    pub q: [f32; 2],
    /// The helpers on it, in the order they came.
    pub who: Vec<usize>,
    pub ended: bool,
    /// It goes on from the line before.
    pub carried: bool,
}

/// One line of music: the main stave and the helpers' under it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct System {
    pub items: Vec<Item>,
    pub bars: Vec<Bar>,
    pub spans: Vec<Span>,
    /// Where helpers come in: place and lowest stave.
    pub brackets: Vec<(f32, usize)>,
    pub first_bar: usize,
    /// How far it is written.
    pub used: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub systems: Vec<System>,
    pub bars: usize,
}

/// How much fits on a line, in spaces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Caps {
    pub full: f32,
    /// While helpers play (their staves must end before the code beside them).
    pub lanes: f32,
    /// Staves for helpers; 0 leaves them out.
    pub slots: usize,
    /// How wide a letter of a helper's name is, in spaces.
    pub letter: f32,
}

/// A step by its running number (first the steps, then those ahead).
pub fn step(story: &Story, i: usize) -> Option<&Step> {
    story
        .steps
        .get(i)
        .or_else(|| story.ahead.get(i.checked_sub(story.steps.len())?))
}

struct Raw<'a> {
    i: Option<usize>,
    step: Option<&'a Step>,
    ahead: bool,
    /// A bar begins here; it is a prompt; a repeat sign stands before it.
    bar: Option<(bool, bool)>,
    start_ms: u64,
}

/// What kind of work a bar holds: a change begins a new bar.
fn class(k: Kind) -> Option<u8> {
    match k {
        Kind::Read | Kind::Search | Kind::Web => Some(0),
        Kind::Edit => Some(1),
        Kind::Run | Kind::Tool => Some(2),
        _ => None,
    }
}

fn raws(story: &Story, helpers: bool) -> Vec<Raw<'_>> {
    let mut out: Vec<Raw> = Vec::with_capacity(story.steps.len() + story.ahead.len() + 1);
    let n = story.steps.len();
    let (mut held, mut kind, mut repeat) = (0, None, false);
    for (i, s) in story.steps.iter().chain(&story.ahead).enumerate() {
        let mut bar = None;
        if s.agent == 0 {
            let c = class(s.kind);
            let turns = c.is_some() && kind.is_some() && c != kind;
            if held > 0
                && (s.kind == Kind::Prompt
                    || repeat
                    || held >= 5
                    || (held >= 3 && turns)
                    || s.kind == Kind::Reply)
            {
                bar = Some((s.kind == Kind::Prompt, repeat));
                held = 0;
                kind = None;
            }
            held += usize::from(s.kind != Kind::Spawn);
            kind = c.or(kind);
            repeat = s.kind == Kind::Run && s.failed();
        } else if !helpers {
            continue;
        }
        out.push(Raw {
            i: Some(i),
            step: Some(s),
            ahead: i >= n,
            bar,
            start_ms: s.start_ms,
        });
    }
    if let Some(q) = &story.needs
        && q.step.is_none()
    {
        out.push(Raw {
            i: None,
            step: None,
            ahead: false,
            bar: (held > 0).then_some((false, repeat)),
            start_ms: q.since_ms,
        });
    }
    out
}

/// Where in an edit's notes the line goes up and down: a tune that is the same every time for the
/// same step.
fn tune(seed: u64, n: u32) -> Vec<(f32, f32, u8)> {
    #[allow(clippy::cast_possible_truncation)]
    let roll = |k: u32| kit::hash01((seed as u32).wrapping_mul(97).wrapping_add(k));
    let mut out = Vec::with_capacity(n as usize);
    let (mut x, mut v, mut group, mut left) = (0.0, 1.5 - roll(0) * 1.5, 0u8, 0u32);
    let mut size = 2 + (roll(1) * 3.0) as u32;
    // Mostly upward, back down at a new group.
    for k in 0..n {
        if left == size {
            left = 0;
            group = group.saturating_add(1);
            size = 2 + (roll(k + 40) * 3.0) as u32;
            // No lonely note at the end.
            if n - k == size + 1 {
                size += 1;
            }
            x += GROUP;
            v += 1.0 + roll(k + 80);
        }
        out.push((x, (v.clamp(-2.0, 2.5) * 2.0).round() / 2.0, group));
        v += if roll(k + 120) < 0.72 {
            -0.5 - (roll(k + 160) * 2.0).floor() * 0.5
        } else {
            1.0
        };
        if v < -2.0 {
            v += 2.5;
        }
        x += NOTE;
        left += 1;
    }
    out
}

/// The sign for a step and the room it takes.
fn sign(story: &Story, s: &Step, i: usize) -> (Fig, f32) {
    let failed = if s.failed() { 1.6 } else { 0.0 };
    if story.needs.as_ref().is_some_and(|n| n.step == Some(i)) && s.open() {
        return (Fig::Silent, SILENT);
    }
    match s.kind {
        Kind::Prompt => (Fig::Ask, 4.4),
        Kind::Think => (Fig::Rest, 3.4),
        Kind::Read => {
            let high = [1.0, 0.0, 1.5, -0.5, -1.0, 0.5][s.file.unwrap_or(i) % 6];
            (Fig::Held { high }, 7.6 + failed)
        }
        Kind::Search => {
            let n = s.results.unwrap_or(4).clamp(2, 8);
            #[allow(clippy::cast_precision_loss)]
            let w = 2.6 + n as f32 * 1.15;
            (Fig::Climb { n }, w + failed)
        }
        Kind::Web => (Fig::Rolled, 8.6 + failed),
        Kind::Spawn => (Fig::Call { who: s.spawned }, 2.3 + failed),
        Kind::Edit => {
            let n = match s.add.max(s.del) {
                0 if s.open() => 8,
                n => n.clamp(1, RUN_MAX),
            };
            let notes = tune(s.seq, n);
            let w = notes.last().map_or(0.0, |n| n.0) + 3.2;
            (
                Fig::Run {
                    notes,
                    beams: if n > 9 {
                        3
                    } else if n > 4 {
                        2
                    } else {
                        1
                    },
                },
                w + failed,
            )
        }
        Kind::Run => {
            let n = if s.tests.is_some() { 3 } else { 2 };
            #[allow(clippy::cast_precision_loss)]
            let w = 1.6 + n as f32 * 2.1;
            (Fig::Drum { n }, if s.failed() { w + 3.4 } else { w })
        }
        Kind::Tool => (Fig::Odd, 5.6 + failed),
        Kind::Reply => (Fig::Close, 3.4),
    }
}

/// A line being written.
#[derive(Clone, Default)]
struct Pen {
    sys: System,
    /// The first free place on each stave.
    at: [f32; LANES + 1],
    /// Where the last step began: later ones never begin before it.
    last: f32,
    /// Helpers called in whose staves are not there yet.
    pending: Vec<usize>,
    bar: usize,
}

impl Pen {
    fn new(bar: usize, carried: Vec<Span>) -> Pen {
        let mut p = Pen {
            bar,
            ..Pen::default()
        };
        p.sys.first_bar = bar;
        if let Some(low) = carried.iter().map(|s| s.lane).max() {
            p.sys.brackets.push((-CLEF, low));
        }
        for mut s in carried {
            s.q = [-CLEF, 0.4];
            s.carried = true;
            p.at[s.lane] = 0.4;
            p.sys.spans.push(s);
        }
        p
    }

    fn active(&self) -> bool {
        !self.pending.is_empty() || self.sys.spans.iter().any(|s| !s.ended)
    }

    fn used(&self) -> f32 {
        self.at.iter().copied().fold(0.0, f32::max)
    }

    /// Gives the helpers called in their staves, behind one bracket.
    fn enter(&mut self, story: &Story, slots: usize) {
        if self.pending.is_empty() || slots == 0 {
            self.pending.clear();
            return;
        }
        let q = self.at[0].max(self.last) + 1.5;
        let mut low = 0;
        for a in std::mem::take(&mut self.pending) {
            let taken = |l: usize, spans: &[Span]| spans.iter().any(|s| s.lane == l && !s.ended);
            let free = (1..=slots.min(LANES)).find(|l| !taken(*l, &self.sys.spans));
            if let Some(lane) = free {
                let q = q.max(self.at[lane] + 1.4);
                self.sys.spans.push(Span {
                    lane,
                    q: [q, q + CLEF],
                    who: vec![a],
                    ended: false,
                    carried: false,
                });
                self.at[lane] = q + CLEF;
                low = low.max(lane);
            } else if let Some(s) = self
                .sys
                .spans
                .iter_mut()
                .filter(|s| !s.ended)
                .min_by_key(|s| {
                    s.who
                        .iter()
                        .filter(|w| story.agents.get(**w).is_some_and(|a| !a.done()))
                        .count()
                        * 8
                        + s.lane
                })
            {
                s.who.push(a);
            }
        }
        if low > 0 {
            self.sys.brackets.push((q, low));
            self.at[0] = self.at[0].max(q + 1.8);
            self.last = self.last.max(q);
        }
    }

    /// The stave of a helper, giving it one when it has none.
    fn lane_of(&mut self, story: &Story, agent: usize, slots: usize) -> usize {
        let find = |p: &Pen| {
            p.sys
                .spans
                .iter()
                .rev()
                .find(|s| !s.ended && s.who.contains(&agent))
                .map(|s| s.lane)
        };
        if self.pending.contains(&agent) {
            self.enter(story, slots);
        }
        if let Some(l) = find(self) {
            return l;
        }
        self.pending.push(agent);
        self.enter(story, slots);
        find(self).unwrap_or(0)
    }

    /// Ends the staves of helpers that were done by `ms`.
    fn close(&mut self, story: &Story, ms: u64) {
        for s in self.sys.spans.iter_mut().filter(|s| !s.ended) {
            s.q[1] = s.q[1].max(self.at[s.lane]);
            if s.who.iter().all(|w| {
                story
                    .agents
                    .get(*w)
                    .is_none_or(|a| a.end_ms.is_some_and(|e| e <= ms))
            }) {
                s.ended = true;
                s.q[1] += 0.5;
                self.at[s.lane] = s.q[1] + 0.6;
            }
        }
    }

    fn push(&mut self, story: &Story, r: &Raw, caps: &Caps) {
        let slots = caps.slots;
        self.close(story, r.start_ms);
        let spawn = r.step.is_some_and(|s| s.kind == Kind::Spawn);
        let agent = r.step.map_or(0, |s| s.agent);
        if !(spawn && agent == 0) {
            self.enter(story, slots);
        }
        let mut lane = if agent == 0 || slots == 0 {
            0
        } else {
            self.lane_of(story, agent, slots)
        };
        lane = lane.min(LANES);
        if let Some((heavy, silent)) = r.bar {
            self.bar += 1;
            if !self.sys.items.is_empty() {
                self.at[0] += if silent { 0.4 } else { 0.2 };
                self.sys.bars.push(Bar {
                    q: self.at[0],
                    number: self.bar,
                    heavy,
                    silent,
                });
                self.at[0] += if silent { 0.6 } else { 1.3 };
            }
        }
        let (fig, w) = match (r.step, r.i) {
            (Some(s), Some(i)) => sign(story, s, i),
            _ => (Fig::Silent, SILENT),
        };
        // Things that begin later stand further right, on every stave.
        let behind = if self.sys.items.last().is_some_and(|i| i.lane != lane) {
            0.9
        } else {
            0.0
        };
        let mut q = self.at[lane].max(self.last + behind);
        let tall = matches!(fig, Fig::Run { .. } | Fig::Drum { .. } | Fig::Climb { .. });
        if let Some(s) = self
            .sys
            .spans
            .iter()
            .rev()
            .find(|s| s.lane == lane && !s.ended && !s.carried && (tall || s.who.len() > 1))
        {
            // Beams would stand in the name.
            let letters = s
                .who
                .first()
                .and_then(|w| story.agents.get(*w))
                .map_or(0, |a| a.name.chars().count());
            #[allow(clippy::cast_precision_loss)]
            let room = letters.min(NAME_MAX) as f32 * caps.letter / SQUEEZE
                + if s.who.len() > 1 {
                    11.0 * caps.letter / SQUEEZE
                } else {
                    1.0
                };
            q = q.max(s.q[0] + room);
        }
        self.last = q;
        for o in &mut self.sys.items {
            // What still went on when this began reaches at least to here.
            if o.lane != lane && o.end_ms.is_none_or(|e| e > r.start_ms) && o.q[1] < q + 1.6 {
                o.q[1] = q + 1.6;
                self.at[o.lane] = self.at[o.lane].max(o.q[1]);
            }
        }
        self.at[lane] = q + w;
        if spawn
            && agent == 0
            && let Some(a) = r.step.and_then(|s| s.spawned)
        {
            self.pending.push(a);
        }
        self.sys.items.push(Item {
            i: r.i,
            seq: r.step.map_or(u64::MAX, |s| s.seq),
            ahead: r.ahead,
            lane,
            fig,
            failed: r.step.is_some_and(Step::failed),
            q: [q, q + w],
            w,
            start_ms: r.start_ms,
            end_ms: r.step.and_then(|s| s.end_ms),
        });
    }

    fn finish(mut self, story: &Story, ms: u64, slots: usize) -> System {
        self.enter(story, slots);
        self.close(story, ms);
        self.sys.used = self.used();
        for s in &mut self.sys.spans {
            if !s.ended {
                s.q[1] = s.q[1].max(self.at[s.lane]);
            }
        }
        self.sys
    }
}

/// Writes the whole story down. The first line has other room than later ones.
pub fn plan(story: &Story, first: Caps, later: Caps) -> Plan {
    let raws = raws(story, first.slots > 0);
    let mut out = Plan::default();
    let mut pen = Pen::new(1, Vec::new());
    let mut at_bar: Option<(Pen, usize)> = None;
    let mut k = 0;
    while let Some(r) = raws.get(k) {
        let caps = if out.systems.is_empty() { first } else { later };
        if r.bar.is_some() && !pen.sys.items.is_empty() {
            at_bar = Some((pen.clone(), k));
        }
        let before = pen.clone();
        pen.push(story, r, &caps);
        let cap = if pen.active() { caps.lanes } else { caps.full };
        let spare = if pen.sys.items.last().is_some_and(|i| i.fig == Fig::Silent) {
            SPARE
        } else {
            0.0
        };
        if (pen.used() - spare) * SQUEEZE > cap && !before.sys.items.is_empty() {
            let (done, from) = at_bar.take().unwrap_or((before, k));
            let ms = raws.get(from).map_or(r.start_ms, |r| r.start_ms);
            let bar = done.bar;
            let sys = done.finish(story, ms, caps.slots);
            let carried = sys.spans.iter().filter(|s| !s.ended).cloned().collect();
            out.systems.push(sys);
            pen = Pen::new(bar, carried);
            // The bar that begins the new line is counted when it is written.
            if raws.get(from).is_some_and(|r| r.bar.is_some()) {
                pen.sys.first_bar += 1;
            }
            k = from;
            continue;
        }
        k += 1;
    }
    let bar = pen.bar;
    let caps = if out.systems.is_empty() { first } else { later };
    out.systems
        .push(pen.finish(story, story.now_ms, caps.slots));
    out.bars = bar;
    out
}

/// The same line written small on one stave: helpers' notes in between, in small print. Gives the
/// place of each item, of each bar line, and the whole length.
pub fn compact(sys: &System) -> (Vec<[f32; 2]>, Vec<f32>, f32) {
    let mut q = 0.0;
    let mut bars = Vec::with_capacity(sys.bars.len());
    let mut next = sys.bars.iter().peekable();
    let items = sys
        .items
        .iter()
        .map(|it| {
            if it.lane == 0 && next.peek().is_some_and(|b| b.q <= it.q[0]) {
                next.next();
                q += 0.3;
                bars.push(q);
                q += 0.9;
            }
            let w = it.w * if it.lane == 0 { 0.64 } else { 0.42 };
            let r = [q, q + w];
            q += w + 0.2;
            r
        })
        .collect();
    (items, bars, q)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::demo::{self, Scene};
    use crate::story::{Scope, Source, TestCache};

    pub fn story(scene: Scene, t: f64, scope: Scope) -> Story {
        let m = demo::model_at(&scene.events(), t);
        let key = scene.session();
        let src = Source {
            live: &m,
            shown: &m,
            session: &key,
            scope,
            now_ms: demo::ms(t),
            replay: false,
        };
        Story::build(&src, &mut TestCache::default()).unwrap()
    }

    const FIRST: Caps = Caps {
        full: 113.0,
        lanes: 80.0,
        slots: 3,
        letter: 0.95,
    };
    const LATER: Caps = Caps {
        full: 125.0,
        lanes: 78.0,
        slots: 3,
        letter: 0.95,
    };

    fn check(p: &Plan, story: &Story) {
        let mut seen = 0;
        let mut bar = 0;
        for s in &p.systems {
            assert!(s.first_bar > bar || bar == 0, "bars go up");
            bar = s.bars.last().map_or(s.first_bar, |b| b.number).max(bar);
            for lane in 0..=LANES {
                let mut end = -10.0;
                for it in s.items.iter().filter(|i| i.lane == lane) {
                    assert!(
                        it.q[0] >= end - 1.0e-3,
                        "{} before {end} on {lane}",
                        it.q[0]
                    );
                    assert!(it.q[1] > it.q[0]);
                    end = it.q[1];
                }
                if lane > 0 {
                    for it in s.items.iter().filter(|i| i.lane == lane) {
                        assert!(
                            s.spans.iter().any(|x| x.lane == lane
                                && x.q[0] < it.q[0]
                                && x.q[1] + 0.01 >= it.q[1]),
                            "a note off its stave"
                        );
                    }
                }
            }
            // In order of time from left to right, whoever plays.
            assert!(s.items.windows(2).all(|w| w[0].q[0] <= w[1].q[0]));
            let helped = s.spans.iter().any(|x| !x.ended);
            if s.items.len() > 1 && !helped {
                assert!(s.used * SQUEEZE <= LATER.full + 0.1, "{}", s.used);
            }
            seen += s.items.len();
        }
        assert_eq!(
            seen,
            story.steps.len() + story.ahead.len(),
            "every step is written once"
        );
    }

    #[test]
    fn every_step_is_written_once_and_in_order() {
        for (scene, times) in [
            (Scene::Harbor, &[0.5, 4.0, 13.0, 20.0, 35.0, 45.0, 62.0][..]),
            (Scene::Long, &[60.0, 300.0, 900.0, 5000.0]),
            (Scene::Messy, &[5.0, 18.0, 24.0, 30.0, 41.0]),
            (Scene::Tiny, &[1.0, 5.0]),
        ] {
            for t in times {
                for scope in [Scope::Task, Scope::Chat] {
                    let s = story(scene, *t, scope);
                    check(&plan(&s, FIRST, LATER), &s);
                }
            }
        }
    }

    #[test]
    fn written_lines_never_change() {
        // Compared while nothing is open, so widths are final.
        let a = story(Scene::Long, 500.0, Scope::Chat);
        let b = story(Scene::Long, 900.0, Scope::Chat);
        let (pa, pb) = (plan(&a, FIRST, LATER), plan(&b, FIRST, LATER));
        assert!(pa.systems.len() > 3 && pb.systems.len() > pa.systems.len());
        for (x, y) in pa
            .systems
            .iter()
            .zip(&pb.systems)
            .take(pa.systems.len() - 1)
        {
            let seqs = |s: &System| s.items.iter().map(|i| i.seq).collect::<Vec<_>>();
            assert_eq!(seqs(x), seqs(y));
        }
    }

    #[test]
    fn helpers_beyond_three_share_staves() {
        let s = story(Scene::Messy, 30.0, Scope::Task);
        let p = plan(&s, FIRST, LATER);
        let last = p.systems.last().unwrap();
        assert!(last.spans.iter().all(|x| x.lane <= LANES));
        let who: usize = last.spans.iter().map(|x| x.who.len()).sum();
        assert!(who >= 5, "{who}");
    }

    #[test]
    fn a_line_written_small_keeps_its_order() {
        let s = story(Scene::Long, 900.0, Scope::Task);
        for sys in plan(&s, FIRST, LATER).systems {
            let (items, bars, len) = compact(&sys);
            assert_eq!(items.len(), sys.items.len());
            assert_eq!(bars.len(), sys.bars.len());
            assert!(items.windows(2).all(|w| w[0][1] <= w[1][0]));
            assert!(items.last().is_none_or(|i| i[1] <= len));
        }
    }

    /// A sender whose clock is far off gives a moment at the end of time.
    #[test]
    fn places_and_times_hold_at_the_end_of_time() {
        let s = story(Scene::Harbor, 20.0, Scope::Task);
        let mut sys = plan(&s, FIRST, LATER).systems.remove(0);
        for it in sys.items.iter_mut().skip(2) {
            it.start_ms = u64::MAX;
        }
        let xs: Vec<[f32; 2]> = sys.items.iter().map(|i| i.q).collect();
        let t = super::super::full::times(&s, &sys, &xs);
        let end = xs.iter().map(|x| x[1]).fold(0.0, f32::max);
        for i in 0..=40_u8 {
            let x = end * f32::from(i) / 40.0;
            assert!(t.ms(x) >= sys.items[0].start_ms);
        }
        assert_eq!(t.ms(end + 5.0), u64::MAX);
        assert!(t.x(s.now_ms).is_finite() && t.x(u64::MAX).is_finite());
    }
}
