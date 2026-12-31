//! Which panes are lit, by what: the story as light.

use egui::{Color32, Pos2};

use super::gpu::{CELLS, DAY};
use super::pic::{Fill, Part, Picture};
use crate::host::Cx;
use crate::kit::{ease, mix, rgb};
use crate::story::{Kind, Mood, Step, Story};

/// The colours of one set of glass: six tones for each kind of step.
pub struct Glass {
    pub think: [u32; 6],
    pub read: [u32; 6],
    pub search: [u32; 6],
    pub edit: [u32; 6],
    pub run: [u32; 6],
    /// The user's words, helpers, and the closing words.
    pub pale: [u32; 6],
}

const MOON: [u32; 6] = [0xeef3ff, 0xdfe9fb, 0xffffff, 0xd3e2f6, 0xf6f8ff, 0xe6eefc];

const CLASSIC: Glass = Glass {
    read: [0x1238b8, 0x1d56d8, 0x0c2c96, 0x2f7be6, 0x1a48c9, 0x0f3fae],
    search: [0x04705a, 0x0a9a72, 0x045450, 0x1fb88c, 0x0c8a88, 0x067d62],
    edit: [0xb30a1c, 0xd81a20, 0x8a0618, 0xec4a1c, 0x9c0820, 0xe2301a],
    run: [0xde8208, 0xf2a417, 0xc26206, 0xf9bf42, 0xd57210, 0xeb950f],
    think: [0x4a2aa6, 0x6438bd, 0x33208a, 0x7d55cc, 0x3a3aa8, 0x54249a],
    pale: [0xf09a6e, 0xf7c48e, 0xe47a78, 0xeea0a8, 0xf6d6b0, 0xea8a5c],
};
const ROSE: Glass = Glass {
    read: [0x2c55a8, 0x4a7cc9, 0x1f3f8a, 0x6fa0dc, 0x3a68b8, 0x2a4c9c],
    search: [0x2f7a5c, 0x54a078, 0x1f5c4c, 0x86c09a, 0x3f8c80, 0x3a8464],
    edit: [0xb80e4c, 0xdd2466, 0x8a0840, 0xf25a88, 0xa00c4e, 0xe63c74],
    run: [0xe08a3c, 0xf2ae5c, 0xc06a28, 0xf8cc88, 0xd87c38, 0xeca04c],
    think: [0x6a2478, 0x8c3a98, 0x4c1a62, 0xa860b4, 0x5c2c86, 0x7a2a84],
    pale: [0xf4b0a4, 0xf9d2c0, 0xee9aa0, 0xf3b8c4, 0xf8e2d4, 0xf0a898],
};
const WINTER: Glass = Glass {
    read: [0x0a2f86, 0x1444a8, 0x08246c, 0x2460c4, 0x103a98, 0x0c3080],
    search: [0x08727c, 0x14949c, 0x055860, 0x3cb8bc, 0x0a8090, 0x0c7c80],
    edit: [0x7cbcee, 0xa4d6f6, 0x5aa0de, 0xc4e6fa, 0x6cb0e8, 0x94cbf2],
    run: [0xe0b060, 0xf0ca84, 0xc89444, 0xf6dca8, 0xd8a454, 0xeabe74],
    think: [0x40389a, 0x5a50b8, 0x2c2878, 0x7c74cc, 0x3a3c90, 0x4a40a6],
    pale: [0xc8b8e0, 0xdcd0ee, 0xb4a4d4, 0xd0c4e8, 0xe6e0f4, 0xbcb0dc],
};
const HARVEST: Glass = Glass {
    read: [0x1a4a70, 0x2c6890, 0x123858, 0x4a88ac, 0x20567c, 0x184466],
    search: [0x56741a, 0x769a2c, 0x3e5a12, 0x9ab848, 0x64842a, 0x5a7c20],
    edit: [0xb03a0c, 0xd65814, 0x842608, 0xee7c2c, 0x9c300a, 0xe06a20],
    run: [0xe0a010, 0xf4c02c, 0xc07e08, 0xfad660, 0xd49214, 0xecb020],
    think: [0x6a2048, 0x8a3060, 0x4c1434, 0xa84c78, 0x5a1c4c, 0x7a2858],
    pale: [0xf0c888, 0xf8e0b0, 0xe4b070, 0xecc89c, 0xf8ecd0, 0xe8bc7c],
};

impl Glass {
    pub fn named(id: &str) -> &'static Glass {
        match id {
            "rose" => &ROSE,
            "winter" => &WINTER,
            "harvest" => &HARVEST,
            _ => &CLASSIC,
        }
    }
    pub fn of(&self, k: Kind) -> &[u32; 6] {
        match k {
            Kind::Think => &self.think,
            Kind::Read => &self.read,
            Kind::Search | Kind::Web => &self.search,
            Kind::Edit => &self.edit,
            Kind::Run | Kind::Tool => &self.run,
            Kind::Prompt | Kind::Spawn | Kind::Reply => &self.pale,
        }
    }
    /// The colour of a kind in one word (lists, keys).
    pub fn mark(&self, k: Kind) -> Color32 {
        rgb(self.of(k)[1])
    }
}

fn channels(c: u32) -> [f32; 3] {
    let [_, r, g, b] = c.to_be_bytes();
    [r, g, b].map(|v| f32::from(v) / 255.0)
}

/// Light in one pane.
#[derive(Clone, Copy, Debug)]
struct Beam {
    kind: Kind,
    /// How much of it is lit (0..=1), how bright, how broken (0..=1; 2: broken before, mended
    /// as far as it is lit), how hot the edge of the light is.
    fill: f32,
    bright: f32,
    broken: f32,
    hot: f32,
}

/// A name to write on the lead: the region, the step it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Name {
    pub region: usize,
    pub step: usize,
}

/// A helper's place in the side windows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// An index in [`Story::agents`].
    pub agent: usize,
    pub side: usize,
    /// The band it has when a window is shared: top and bottom.
    pub band: Option<(f32, f32)>,
}

/// Everything the light needs to know.
#[derive(Clone, Debug, Default)]
pub struct Lamps {
    /// Four rows of [`CELLS`]: colour and what it is; fill, brightness, broken, hot; the way the
    /// light runs; where cracks begin, how awake dark glass is, the pane's own number.
    pub cells: Vec<[f32; 4]>,
    /// The step each pane stands for (to look back to it).
    pub owner: Vec<Option<usize>>,
    pub names: Vec<Name>,
    pub places: Vec<Place>,
    /// Helpers not shown.
    pub more: usize,
    /// Share of panes lit.
    pub lit: f32,
}

/// The light of one step.
fn beam(cx: &mut Cx, s: &Step) -> Beam {
    let (glow, hot) = match s.off {
        None => (1.06, 1.0),
        Some(off) => {
            cx.t01(off, 0.0, 1.8);
            (1.0 + 0.75 * (-off * 3.2).exp(), (-off * 7.0).exp())
        }
    };
    let broken = if s.failed() {
        s.off.map_or(0.0, |o| ease::out(o / 0.45))
    } else {
        0.0
    };
    Beam {
        kind: s.kind,
        fill: s.progress(),
        bright: glow,
        broken,
        hot,
    }
}

struct Lighter<'a> {
    pic: &'a Picture,
    glass: &'a Glass,
    out: Lamps,
}

impl Lighter<'_> {
    fn put(&mut self, i: usize, b: Beam, run: Fill, crack: Pos2, owner: Option<usize>) {
        let Some(c) = self.pic.cells.get(i) else {
            return;
        };
        let tones = self.glass.of(b.kind);
        let mut rgb = channels(tones[c.tone % 6]);
        for v in &mut rgb {
            *v = if c.shade > 0.0 {
                mix(*v, 1.0, c.shade)
            } else {
                *v * (1.0 + c.shade)
            };
            *v = mix(*v, 1.0, c.pale);
        }
        self.out.cells[i] = [rgb[0], rgb[1], rgb[2], 0.0];
        self.out.cells[CELLS + i] = [b.fill, b.bright, b.broken, b.hot];
        self.out.cells[CELLS * 2 + i] = run;
        self.out.cells[CELLS * 3 + i] = [crack.x, crack.y, self.out.cells[CELLS * 3 + i][2], c.rn];
        self.out.owner[i] = owner;
    }

    fn cells_of(&self, group: &[usize]) -> Vec<usize> {
        group
            .iter()
            .filter_map(|r| self.pic.regions.get(*r))
            .flat_map(|r| r.from..r.to)
            .collect()
    }

    /// Lights whole regions with one beam.
    fn whole(&mut self, group: &[usize], b: Beam, owner: Option<usize>) {
        let cells = self.cells_of(group);
        let mid = self.middle(&cells);
        for i in cells {
            let run = self
                .pic
                .cells
                .get(i)
                .and_then(|c| self.pic.regions.get(c.region))
                .map_or([0.0, 1.0, 0.0, 1.0], |r| r.fill);
            self.put(i, b, run, mid, owner);
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn middle(&self, cells: &[usize]) -> Pos2 {
        let sum = cells
            .iter()
            .filter_map(|i| self.pic.cells.get(*i))
            .fold(egui::Vec2::ZERO, |a, c| a + c.mid.to_vec2());
        (sum / cells.len().max(1) as f32).to_pos2()
    }

    /// Shares `cells` between `beams`, in order: with more beams than panes each pane stands for
    /// a run of steps, as bright as the share of them that is done.
    #[allow(clippy::cast_precision_loss)]
    fn share(&mut self, cells: &[usize], beams: &[(usize, Beam)]) {
        let (c, n) = (cells.len(), beams.len());
        if c == 0 || n == 0 {
            return;
        }
        let along = |s: &Self, i: usize| s.pic.cells.get(i).map_or(0.0, |x| s.pic.along(x));
        let mut k = 0;
        while k < c {
            let from = k * n / c;
            let mut end = k + 1;
            while end < c && end * n / c == from {
                end += 1;
            }
            let to = (end * n / c)
                .clamp(from + 1, n)
                .max(((k + 1) * n / c).min(n));
            let run = &beams[from..to];
            let last = run[run.len() - 1];
            let mut b = last.1;
            if run.len() > 1 {
                let share = run.len() as f32;
                b.kind = most_common(run);
                b.bright = run.iter().map(|(_, b)| b.fill * b.bright).sum::<f32>() / share;
                b.fill = if run.iter().any(|(_, b)| b.fill > 0.5) {
                    1.0
                } else {
                    b.fill
                };
                b.broken = if run.iter().filter(|(_, b)| b.broken > 0.0).count() * 2 > run.len() {
                    b.broken
                } else {
                    0.0
                };
            }
            // The light runs through this share alone.
            let own = &cells[k..end];
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for i in own {
                let a = along(self, *i);
                lo = lo.min(a);
                hi = hi.max(a);
            }
            let mid = self.middle(own);
            for i in own {
                let fill = self
                    .pic
                    .cells
                    .get(*i)
                    .and_then(|c| self.pic.regions.get(c.region))
                    .map_or([0.0, 1.0, 0.0, 1.0], |r| r.fill);
                let pad = 26.0 / fill[3].max(1.0);
                let run = [
                    fill[0],
                    fill[1],
                    fill[2] + fill[3] * (lo - pad),
                    fill[3] * (hi - lo + 2.0 * pad),
                ];
                self.put(*i, b, run, mid, Some(last.0));
            }
            k = end;
        }
    }

    /// One part of the picture for the steps it stands for: a region for each while there are
    /// enough, then all its panes shared between them.
    fn part(&mut self, groups: &[Vec<usize>], beams: &[(usize, Beam)]) {
        if groups.is_empty() || beams.is_empty() {
            return;
        }
        if beams.len() <= groups.len() {
            for (g, (i, b)) in groups.iter().zip(beams) {
                self.whole(g, *b, Some(*i));
            }
        } else {
            let mut cells = Vec::new();
            for g in groups {
                let mut c = self.cells_of(g);
                c.retain(|i| self.pic.cells.get(*i).is_some_and(|c| c.seen));
                c.sort_by(|a, b| {
                    let at = |i: &usize| self.pic.cells.get(*i).map_or(0.0, |x| self.pic.along(x));
                    at(a).total_cmp(&at(b))
                });
                cells.extend(c);
            }
            self.share(&cells, beams);
        }
        // The newest step in each region names it.
        for r in groups.iter().flatten() {
            let Some(region) = self.pic.regions.get(*r).filter(|r| r.name.is_some()) else {
                continue;
            };
            if let Some(step) = self.out.owner[region.from..region.to]
                .iter()
                .flatten()
                .max()
            {
                self.out.names.push(Name {
                    region: *r,
                    step: *step,
                });
            }
        }
    }
}

fn most_common(run: &[(usize, Beam)]) -> Kind {
    let count = |k: Kind| run.iter().filter(|(_, b)| b.kind == k).count();
    run.iter()
        .map(|(_, b)| b.kind)
        .max_by_key(|k| (count(*k), *k))
        .unwrap_or(Kind::Think)
}

/// Whether a command is a test run: it reported test results, or it is named like one.
pub fn is_test(s: &Step) -> bool {
    s.kind == Kind::Run
        && (s.tests.is_some()
            || s.full.split(|c: char| !c.is_alphanumeric()).any(|w| {
                matches!(
                    w,
                    "test" | "tests" | "pytest" | "jest" | "vitest" | "nextest"
                )
            }))
}

/// Helpers with a place, at most eight: the newest ones when there are more.
fn places(story: &Story) -> (Vec<Place>, usize) {
    let all: Vec<usize> = story.helpers().map(|(i, _)| i).collect();
    if all.len() <= 2 {
        let p = all
            .iter()
            .enumerate()
            .map(|(k, i)| Place {
                agent: *i,
                side: k,
                band: None,
            })
            .collect();
        return (p, 0);
    }
    let shown = &all[all.len().saturating_sub(8)..];
    let mut out = Vec::new();
    for side in 0..2 {
        let own: Vec<usize> = shown.iter().copied().skip(side).step_by(2).collect();
        #[allow(clippy::cast_precision_loss)]
        let h = (756.0 - 330.0) / own.len().max(1) as f32;
        for (k, agent) in own.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let top = 330.0 + h * k as f32;
            out.push(Place {
                agent: *agent,
                side,
                band: Some((top, top + h)),
            });
        }
    }
    (out, all.len() - shown.len())
}

/// Brightness, fill and heat of the panes no step stands for. Finished work lights the whole
/// window: they fill up last (`since` from 0 to 1).
pub fn unclaimed(mood: Mood, since: f32) -> (f32, f32, f32) {
    match mood {
        Mood::Empty => (0.20, 1.0, 0.0),
        Mood::Done => {
            let t = ease::both(since);
            (0.88, t, 1.0 - t)
        }
        _ => (0.0, 0.0, 0.0),
    }
}

/// Lights the whole picture.
#[allow(clippy::too_many_lines)]
pub fn light(cx: &mut Cx, pic: &Picture, glass: &Glass) -> Lamps {
    let story = cx.story;
    let mut l = Lighter {
        pic,
        glass,
        out: Lamps {
            cells: vec![[0.0; 4]; CELLS * 4],
            owner: vec![None; pic.cells.len()],
            ..Lamps::default()
        },
    };
    // Dark glass first: it still shows a hint of its colour, more so before anything happened.
    let since = if story.mood == Mood::Done {
        cx.t01(story.mood_on, 0.2, 1.5)
    } else {
        1.0
    };
    let (ghost, fill, hot) = unclaimed(story.mood, since);
    for r in &pic.regions {
        let kind = match r.part {
            Part::Think => Kind::Think,
            Part::Read | Part::Water(_) => Kind::Read,
            Part::Search => Kind::Search,
            Part::Edit | Part::Body(_) => Kind::Edit,
            Part::Test | Part::Run => Kind::Run,
            _ => Kind::Prompt,
        };
        for i in r.from..r.to {
            let b = Beam {
                kind,
                fill,
                bright: ghost,
                broken: 0.0,
                hot,
            };
            l.put(i, b, r.fill, pic.moon.0, None);
        }
    }

    // The agent's own steps.
    let mut by: [Vec<(usize, Beam)>; 8] = Default::default();
    let mut tests: Vec<usize> = Vec::new();
    for (i, s) in story.steps.iter().enumerate().filter(|(_, s)| s.agent == 0) {
        let slot = match s.kind {
            Kind::Prompt => 0,
            Kind::Think => 1,
            Kind::Read => 2,
            Kind::Search | Kind::Web => 3,
            Kind::Edit => 4,
            Kind::Run if is_test(s) => {
                tests.push(i);
                continue;
            }
            Kind::Run | Kind::Tool => 5,
            Kind::Reply => 6,
            Kind::Spawn => continue,
        };
        let mut b = beam(cx, s);
        if story.needs.as_ref().is_some_and(|n| n.step == Some(i)) {
            // It has not begun: it waits for the user.
            (b.fill, b.hot) = (0.0, 0.0);
        }
        by[slot].push((i, b));
    }
    for (slot, part) in [
        Part::Prompt,
        Part::Think,
        Part::Read,
        Part::Search,
        Part::Edit,
    ]
    .into_iter()
    .enumerate()
    {
        l.part(&pic.of(part), &by[slot]);
    }
    // The hull is the latest test run; without one it takes the first of the other commands.
    let (hull, wake) = (pic.of(Part::Test), pic.of(Part::Run));
    if let Some(i) = tests.last() {
        let s = &story.steps[*i];
        let mut b = beam(cx, s);
        let before = tests[..tests.len() - 1]
            .iter()
            .any(|i| story.steps[*i].failed());
        if s.failed() {
            // The dead pane is whole, only broken: the light goes out of it.
            b.fill = 1.0;
        } else if before {
            b.broken = 2.0;
        }
        let groups: Vec<Vec<usize>> = vec![hull.concat()];
        l.part(&groups, &[(*i, b)]);
        l.part(&wake, &by[5]);
    } else {
        l.part(&[hull, wake].concat(), &by[5]);
    }
    l.part(&pic.of(Part::Reply), &by[6]);
    if story.mood == Mood::Done && by[6].is_empty() {
        // Finished without closing words: the last light comes with the end itself.
        let t = cx.t01(story.mood_on, 0.0, 1.0);
        l.part(
            &pic.of(Part::Reply),
            &[(
                story.steps.len().saturating_sub(1),
                Beam {
                    kind: Kind::Reply,
                    fill: t,
                    bright: 1.0,
                    broken: 0.0,
                    hot: 1.0 - t,
                },
            )],
        );
    }

    // The moon: pale when the work is done, ablaze when the agent needs the user.
    let end = if story.mood == Mood::Done {
        cx.t01(story.mood_on, 0.0, 0.7)
    } else {
        0.0
    };
    let call = story
        .needs
        .as_ref()
        .map_or(0.0, |n| ease::out(cx.t01(n.on, 0.0, 0.5)));
    for g in pic.of(Part::Moon) {
        l.whole(
            &g,
            Beam {
                kind: Kind::Reply,
                fill: end.max(call),
                bright: 1.0,
                broken: 0.0,
                hot: 0.0,
            },
            story.needs.as_ref().and_then(|n| n.step),
        );
        for i in l.cells_of(&g) {
            let c = channels(MOON[pic.cells[i].tone % 6]);
            l.out.cells[i] = [c[0], c[1], c[2], 1.0];
        }
    }
    for g in pic.of(Part::Day) {
        for i in l.cells_of(&g) {
            l.out.cells[i][3] = 2.0;
        }
    }

    // Helpers in the side windows.
    let (places, more) = places(story);
    let mut awake = [0.62f32; 2];
    for p in &places {
        let Some(a) = story.agents.get(p.agent) else {
            continue;
        };
        let come = ease::both(cx.t01(a.on, 0.0, 0.8));
        let side = u8::try_from(p.side).unwrap_or(0);
        awake[p.side.min(1)] = 1.0;
        let here = Beam {
            kind: Kind::Spawn,
            fill: come,
            bright: 1.0,
            broken: 0.0,
            hot: 1.0 - come,
        };
        let started = story.steps.iter().position(|s| s.spawned == Some(p.agent));
        let mut hands = Vec::new();
        let mut eyes = Vec::new();
        for (i, s) in story
            .steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.agent == p.agent && s.kind.is_work())
        {
            let b = beam(cx, s);
            if matches!(s.kind, Kind::Read | Kind::Search | Kind::Web) {
                eyes.push((i, b))
            } else {
                hands.push((i, b))
            }
        }
        let (head, body, water) = (
            pic.of(Part::Head(side)),
            pic.of(Part::Body(side)),
            pic.of(Part::Water(side)),
        );
        if let Some((top, bottom)) = p.band {
            let mut cells: Vec<usize> = l
                .cells_of(&[head, body, water].concat().concat())
                .into_iter()
                .filter(|i| {
                    pic.cells.get(*i).is_some_and(|c| {
                        c.seen
                            && c.mid.y >= if top <= 331.0 { 0.0 } else { top }
                            && c.mid.y < bottom
                    })
                })
                .collect();
            cells.sort_by(|a, b| pic.cells[*b].mid.y.total_cmp(&pic.cells[*a].mid.y));
            let mut all = [hands, eyes].concat();
            all.sort_by_key(|(i, _)| *i);
            if all.is_empty() {
                l.share(&cells, &[(started.unwrap_or(0), here)]);
            } else {
                l.share(&cells, &all);
            }
            continue;
        }
        for g in &head {
            l.whole(g, here, started);
        }
        if hands.is_empty() || eyes.is_empty() {
            // It only reads (or only writes): the whole window is that.
            l.part(
                &[[water, body].concat().concat()],
                if hands.is_empty() { &eyes } else { &hands },
            );
        } else {
            l.part(&body, &hands);
            l.part(&water, &eyes);
        }
    }
    for r in &pic.regions {
        let k = match r.part {
            Part::Head(s) | Part::Body(s) | Part::Water(s) => awake[usize::from(s).min(1)],
            _ => 1.0,
        };
        for i in r.from..r.to {
            l.out.cells[CELLS * 3 + i][2] = k;
        }
    }
    if story.quiet {
        for c in &mut l.out.cells[CELLS..CELLS * 2] {
            c[1] *= 0.72;
        }
    }
    l.out.places = places;
    l.out.more = more;
    #[allow(clippy::cast_precision_loss)]
    let lit = l.out.cells[CELLS..CELLS + pic.cells.len()]
        .iter()
        .map(|c| c[0] * c[1].min(1.0))
        .sum::<f32>()
        / pic.cells.len().max(1) as f32;
    l.out.lit = lit;
    l.out
}

/// How far round the arch the session has come: it nears the end but never says it is there, as
/// nobody knows how long the work takes.
#[allow(clippy::cast_precision_loss)]
pub fn day_end(story: &Story) -> f32 {
    let (a, b) = story.axis.span();
    // The story is rebuilt only now and then; the clock runs on.
    let b = if story.busy() && !story.replay {
        b.max(story.now_ms)
    } else {
        b
    };
    let s = b.saturating_sub(a) as f32 / 1000.0;
    0.06 + 0.92 * s / (s + 26.0)
}

/// The day round the arch as [`DAY`] colours: the main agent's steps, then faintly those still
/// ahead while looking back. `end` is where now is.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub fn day(story: &Story, glass: &Glass, end: f32) -> Vec<u8> {
    let mut out = vec![0u8; DAY * 4];
    let at = |ms: u64| (story.axis.pos(ms) * end * DAY as f32) as usize;
    for (steps, alpha) in [(&story.ahead, 128u8), (&story.steps, 255)] {
        for s in steps.iter().filter(|s| s.agent == 0) {
            let from = at(s.start_ms);
            let to = at(s.end_ms.unwrap_or(story.now_ms)).max(from + 3).min(DAY);
            let tones = glass.of(s.kind);
            let [_, r, g, b] = tones[if s.kind == Kind::Prompt { 4 } else { 1 }].to_be_bytes();
            let from = from.min(to);
            for px in out[from * 4..to * 4].as_chunks_mut().0 {
                *px = [r, g, b, alpha];
            }
        }
    }
    out
}
