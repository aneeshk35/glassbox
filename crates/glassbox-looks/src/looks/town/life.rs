//! What the town does: which file lives where, who walks where, how tall a house is. It turns
//! the story into one [`Frame`] for the renderer and a list of [`Sign`]s for the labels.

use std::collections::HashMap;

use glam::{Mat4, Vec2, Vec3, vec2, vec3};

use super::day::{self, Day};
use super::geo::{blend, lin3, place};
use super::gpu::{Camera, Frame, Glow, Inst, Scene, sun_view};
use super::model::{self, FLOOR, GROUND, LOTS, Model, NODES, Palette, Part, ROW, TURN, Zone};
use crate::host::{Cx, Pace};
use crate::kit::{ease, hash_str, hash01, mix};
use crate::story::{File, Kind, Mood, Story};

/// Coats: the main agent, then the helpers in turn.
pub const COATS: [u32; 6] = [
    0xf0_a91e, 0x3f_a67b, 0x58_a0de, 0x9a_86e0, 0xe0_7b3a, 0x7f_9a3c,
];
pub fn coat(agent: usize) -> u32 {
    if agent == 0 {
        COATS[0]
    } else {
        COATS[1 + (agent - 1) % 5]
    }
}

/// Rows of bricks for a number of added lines: one each at first, then fewer and fewer, so a
/// file of ten thousand lines still fits the sky.
pub fn rows(lines: f32) -> f32 {
    if lines <= 20.0 {
        lines
    } else {
        20.0 + 5.2 * (1.0 + (lines - 20.0) / 9.0).ln()
    }
}

/// A file's part of town.
fn zone(path: &str) -> Zone {
    let p = path.to_ascii_lowercase();
    let name = p.rsplit('/').next().unwrap_or(&p);
    let test = p
        .split('/')
        .rev()
        .skip(1)
        .any(|d| matches!(d, "test" | "tests" | "__tests__" | "spec" | "specs" | "e2e"))
        || [".test.", ".spec.", "_test.", "_spec."]
            .iter()
            .any(|t| name.contains(t))
        || name.starts_with("test_");
    let ext = name.rsplit('.').next().unwrap_or("");
    let docs = matches!(ext, "md" | "mdx" | "rst" | "txt" | "adoc")
        || p.split('/')
            .rev()
            .skip(1)
            .any(|d| matches!(d, "docs" | "doc" | "notes"));
    match (test, docs) {
        (true, _) => Zone::Tests,
        (_, true) => Zone::Docs,
        _ => Zone::Main,
    }
}

/// A file's house.
struct Home {
    lot: usize,
    /// It was written new: it starts without a ground floor.
    fresh: bool,
    /// When it went up (egui's clock).
    born: f64,
    lines: ease::Glide,
    crane: ease::Glide,
    lit: ease::Glide,
}

/// Someone who walks along the paths.
struct Walker {
    to: usize,
    way: Vec<Vec2>,
    len: f32,
    from: f64,
    dur: f32,
}

impl Walker {
    fn at(node: usize) -> Walker {
        Walker {
            to: node,
            way: vec![spot(node)],
            len: 0.0,
            from: -1.0e6,
            dur: 0.0,
        }
    }
    fn go(&mut self, node: usize, now: f64, jump: bool) {
        if node == self.to && !(jump && self.dur > 0.0) {
            return;
        }
        if jump {
            *self = Walker::at(node);
            return;
        }
        let here = self.now(now);
        let mut way = vec![here.at];
        way.extend(model::way(
            if here.moving {
                model::nearest(here.at)
            } else {
                self.to
            },
            node,
        ));
        self.len = way.windows(2).map(|w| w[0].distance(w[1])).sum();
        self.way = way;
        self.to = node;
        self.from = now;
        self.dur = (self.len / 7.0).clamp(0.35, 2.6);
    }
    fn now(&self, now: f64) -> Step {
        let f = if self.dur <= 0.0 {
            1.0
        } else {
            ((now - self.from) as f32 / self.dur).clamp(0.0, 1.0)
        };
        let gone = self.len * ease::both(f);
        let mut left = gone;
        for w in self.way.windows(2) {
            let l = w[0].distance(w[1]);
            if left <= l && l > 0.0 {
                return Step {
                    at: w[0].lerp(w[1], left / l),
                    dir: w[1] - w[0],
                    gone,
                    moving: f < 1.0,
                };
            }
            left -= l;
        }
        Step {
            at: self.way.last().copied().unwrap_or_default(),
            dir: Vec2::Y,
            gone,
            moving: false,
        }
    }
}

struct Step {
    at: Vec2,
    dir: Vec2,
    gone: f32,
    moving: bool,
}

fn spot(node: usize) -> Vec2 {
    let (x, z) = NODES.get(node).copied().unwrap_or(NODES[0]);
    vec2(x, z)
}

/// A place at the pier for a helper's boat.
struct Berth {
    sea: Vec2,
    dock: Vec2,
    face: f32,
    land: usize,
}
const BERTHS: [Berth; 3] = [
    Berth {
        sea: Vec2::new(1.5, 18.6),
        dock: Vec2::new(2.0, 9.7),
        face: 1.0,
        land: model::LAND_RIGHT,
    },
    Berth {
        sea: Vec2::new(-0.4, 18.6),
        dock: Vec2::new(-2.5, 9.9),
        face: -1.0,
        land: model::LAND_LEFT,
    },
    Berth {
        sea: Vec2::new(3.0, 19.0),
        dock: Vec2::new(0.35, 12.3),
        face: 1.0,
        land: model::AT_PIER,
    },
];

struct Guest {
    id: String,
    walker: Walker,
}

/// How a sign looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tone {
    Plain,
    Live,
    Bad,
    /// A place, not a file.
    Place,
}

/// A label in the world.
#[derive(Clone, Debug, PartialEq)]
pub struct Sign {
    pub at: Vec3,
    /// The words, longest form first.
    pub words: Vec<String>,
    pub tone: Tone,
    pub add: u32,
    pub del: u32,
    /// Words instead of the numbers.
    pub note: String,
    /// The step to go back to when it is pressed.
    pub step: Option<usize>,
    /// Who gets the room first.
    pub rank: u32,
}

/// The state of the town.
#[derive(Default)]
pub struct Life {
    task: Option<u64>,
    rev: u64,
    homes: HashMap<String, Home>,
    /// Files without a house of their own: folder, files, the file to show.
    rest: Vec<(String, usize, usize)>,
    rest_files: usize,
    hero: Option<Walker>,
    guests: [Option<Guest>; 3],
    sail: f32,
    sail_v: f32,
    flow: f64,
    day: ease::Glide,
    grown: ease::Glide,
    crowded: bool,
    terrace: ease::Glide,
    dark: ease::Glide,
    search: ease::Glide,
    run: ease::Glide,
    bad_run: ease::Glide,
    /// Which files a failed test run named: the run, and their names.
    named: Option<(u64, Vec<String>)>,
    full: Option<f32>,
}

/// What [`Life::frame`] gives besides the picture.
pub struct Shown {
    pub frame: Frame,
    pub signs: Vec<Sign>,
    /// Where the builder stands.
    pub hero: Vec3,
}

/// How the town is framed.
#[derive(Clone, Copy, Debug)]
pub struct Eye {
    pub camera: Camera,
    pub sky: &'static str,
    pub calm: bool,
    /// The small picture: a shorter flag, closer things.
    pub small: bool,
    pub mirror: bool,
}

fn colour(hex: u32) -> [f32; 4] {
    let [r, g, b] = lin3(hex);
    [r, g, b, 0.0]
}

impl Life {
    /// How far the day has come (0..=1) at the end of what is known: it grows with every step and
    /// is over when the task is.
    fn reach(&mut self, s: &Story) -> f32 {
        let grow = |n: usize| 0.12 + 0.7 * (1.0 - (-(n as f32) / 26.0).exp());
        let now = match s.mood {
            Mood::Empty => 0.1,
            Mood::Working | Mood::Needs => grow(s.steps.len()),
            // Past any day still going on, and short of the windmill, which would hide the moon.
            Mood::Done | Mood::Failed | Mood::Stopped => 0.86,
        };
        if s.replay {
            if s.ahead.is_empty() {
                now
            } else {
                self.full
                    .unwrap_or_else(|| grow(s.steps.len() + s.ahead.len()).max(now))
            }
        } else {
            self.full = Some(now);
            now
        }
    }

    /// The part of the day's wire that is known, and where the sun is on it.
    pub fn sun(&mut self, s: &Story) -> (f32, f32) {
        let full = self.reach(s);
        (full, full * s.cursor())
    }

    /// More files than the first islands hold: the view must take in the new ones.
    pub fn grown(&self) -> (f32, f32) {
        (ease::both(self.grown.get()), ease::both(self.terrace.get()))
    }

    /// The place at the pier a helper has: 0 right, 1 left, 2 between.
    pub fn berth(&self, id: &str) -> Option<usize> {
        self.guests
            .iter()
            .position(|g| g.as_ref().is_some_and(|g| g.id == id))
    }

    /// The light at the last picture (the sky is painted before the town is).
    pub fn day(&self) -> Day {
        Day::at(self.day.get())
    }

    /// Where the builder is going, on the ground.
    pub fn heading(&self) -> Vec2 {
        spot(self.hero.as_ref().map_or(model::SQUARE, |w| w.to))
    }

    /// What the small picture looks at: a point, and how close (1: the builder fills it).
    pub fn aim(&self, s: &Story) -> (Vec3, f32) {
        let at = self.heading();
        match s.mood {
            Mood::Done | Mood::Stopped | Mood::Failed | Mood::Empty => {
                return (vec3(0.2, 2.5, 0.6), 0.385);
            }
            Mood::Needs => return (vec3(2.0, 3.6, 10.4), 0.84),
            Mood::Working => {}
        }
        let step = s
            .agents
            .first()
            .and_then(|a| a.step)
            .and_then(|i| s.steps.get(i));
        let to = self.hero.as_ref().map_or(model::SQUARE, |w| w.to);
        if to == model::AT_LIGHT {
            return (vec3(-7.9, 3.5, -5.0), 0.74);
        }
        if to == model::AT_MILL {
            return (vec3(8.3, 2.6, -5.4), 0.84);
        }
        if to == model::AT_WAVE {
            return (vec3(0.0, 1.4, 9.0), 0.8);
        }
        let home = step
            .and_then(|x| x.file)
            .and_then(|f| s.files.get(f))
            .and_then(|f| self.homes.get(&f.key));
        match home {
            Some(h) => {
                let l = &LOTS[h.lot];
                let lift = if step.is_some_and(|x| x.kind == Kind::Edit && x.active) {
                    1.6
                } else {
                    0.0
                };
                let top = 1.6
                    + if h.fresh { 0.0 } else { 1.0 }
                    + rows(h.lines.get().round()) * ROW
                    + lift;
                let mid = at.lerp(vec2(l.at.x, l.at.y), 0.5);
                (
                    vec3(mid.x, 0.6 + top * 0.5, mid.y),
                    (5.4 / (top + 1.6)).clamp(0.45, 1.0),
                )
            }
            None => (vec3(at.x, 1.6, at.y), 0.9),
        }
    }

    /// Gives files their houses. Only runs when the story changed.
    fn settle(&mut self, cx: &Cx) {
        let s = cx.story;
        if self.task != Some(s.task_id) {
            self.task = Some(s.task_id);
            self.homes.clear();
            self.named = None;
            self.full = None;
            self.rev = 0;
        }
        if self.rev == s.rev {
            return;
        }
        self.rev = s.rev;
        let at: HashMap<&str, &File> = s.files.iter().map(|f| (f.key.as_str(), f)).collect();
        self.homes.retain(|k, _| at.contains_key(k.as_str()));
        let mut first: Vec<Option<usize>> = vec![None; s.files.len()];
        for (i, step) in s.steps.iter().enumerate() {
            if let Some(slot) = step.file.and_then(|f| first.get_mut(f)) {
                slot.get_or_insert(i);
            }
        }
        for (i, f) in s.files.iter().enumerate() {
            if self.homes.contains_key(&f.key) {
                continue;
            }
            let Some(lot) = self.lot_for(&at, f) else {
                continue;
            };
            let step = first[i].and_then(|k| s.steps.get(k));
            let fresh = step.is_some_and(|x| x.kind == Kind::Edit && x.verb == "Writing");
            let age = if cx.jump { 1.0e4 } else { 0.0 };
            self.homes.insert(
                f.key.clone(),
                Home {
                    lot,
                    fresh,
                    born: cx.time - age,
                    lines: ease::Glide::default(),
                    crane: ease::Glide::default(),
                    lit: ease::Glide::default(),
                },
            );
        }
        // The rest share a row, a house for each folder.
        let mut rest: Vec<(String, usize, usize)> = Vec::new();
        self.rest_files = 0;
        for (i, f) in s.files.iter().enumerate() {
            if self.homes.contains_key(&f.key) {
                continue;
            }
            self.rest_files += 1;
            match rest.iter_mut().find(|r| r.0 == f.dir) {
                Some(r) => {
                    r.1 += 1;
                    if f.step >= s.files[r.2].step {
                        r.2 = i;
                    }
                }
                None => rest.push((f.dir.clone(), 1, i)),
            }
        }
        rest.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        self.rest = rest;
        // Which files the failed tests are in, when the output names them.
        if let Some(t) = &s.term
            && let Some(step) = s.steps.get(t.step)
            && step.tests.is_some_and(|x| x.failed > 0)
        {
            let bad: Vec<&String> = t
                .lines
                .iter()
                .filter(|l| crate::kit::code::verdict(l) == Some(false))
                .collect();
            let names = s
                .files
                .iter()
                .filter(|f| bad.iter().any(|l| l.contains(f.name.as_str())))
                .map(|f| f.key.clone())
                .collect();
            self.named = Some((step.seq, names));
        }
    }

    fn lot_for(&mut self, files: &HashMap<&str, &File>, f: &File) -> Option<usize> {
        let taken = |i: usize| self.homes.values().any(|h| h.lot == i);
        let free = model::order(zone(&f.path))
            .into_iter()
            .flat_map(|z| (0..LOTS.len()).filter(move |i| LOTS[*i].zone == z))
            .find(|i| !taken(*i));
        if free.is_some() {
            return free;
        }
        // Full. A file that is worked on more takes the place of the one worked on least.
        let (key, old) = self
            .homes
            .keys()
            .filter_map(|k| files.get(k.as_str()))
            .min_by_key(|x| (x.edits, x.step))
            .map(|x| (x.key.clone(), x))?;
        let stale = old.step + 40 < f.step;
        if f.edits > old.edits || (f.edits > 0 && f.edits == old.edits && stale) {
            self.homes.remove(&key).map(|h| h.lot)
        } else {
            None
        }
    }

    /// Where the main agent, or a helper, works.
    fn place(&self, s: &Story, agent: usize, stay: usize) -> usize {
        if agent == 0 {
            match s.mood {
                Mood::Empty => return model::SQUARE,
                Mood::Needs | Mood::Done | Mood::Stopped | Mood::Failed => return model::AT_PIER,
                Mood::Working => {}
            }
        }
        let Some(step) = s
            .agents
            .get(agent)
            .and_then(|a| a.step)
            .and_then(|i| s.steps.get(i))
        else {
            return stay;
        };
        match step.kind {
            Kind::Read | Kind::Edit => {
                let home = step
                    .file
                    .and_then(|f| s.files.get(f))
                    .and_then(|f| self.homes.get(&f.key));
                match home {
                    Some(h) => LOTS[h.lot].stand,
                    None if step.file.is_some() => model::AT_TERRACE,
                    None => stay,
                }
            }
            Kind::Search | Kind::Web => model::AT_LIGHT,
            Kind::Run => model::AT_MILL,
            Kind::Spawn => model::AT_WAVE,
            Kind::Tool => model::AT_STALL,
            Kind::Prompt => model::SQUARE,
            Kind::Think | Kind::Reply => stay,
        }
    }

    /// The town now.
    #[allow(clippy::too_many_lines)]
    pub fn frame(&mut self, cx: &mut Cx, p: &Palette, eye: &Eye) -> Shown {
        self.settle(cx);
        let s = cx.story;
        // The clock of living things; it goes on for a moment after they were called to a halt.
        let since = match s.mood {
            Mood::Needs => 3.0,
            Mood::Done => 2.0,
            _ => 0.0,
        };
        let rest_t = if since > 0.0 {
            cx.t01(s.mood_on, 0.0, since)
        } else {
            0.0
        };
        let amb = cx.flow as f32 % 3600.0 + since * (1.0 - (1.0 - rest_t).powi(2));
        let gone = (cx.flow - self.flow).clamp(0.0, 0.2) as f32;
        self.flow = cx.flow;

        let (_, at) = self.sun(s);
        let want = match eye.sky {
            "day" => mix(16.0, 32.0, at),
            "night" => day::NIGHT,
            _ if s.mood == Mood::Done && !(s.replay && !s.ahead.is_empty()) => day::NIGHT,
            _ if matches!(s.mood, Mood::Failed | Mood::Stopped) => day::DUSK,
            _ => (day::DAWN + at * 52.0).min(day::LATE),
        };
        let mut hour = self.day;
        let t = hour.to(cx, want, 0.55, 0.05);
        self.day = hour;
        let d = Day::at(t);
        let night = d.night;

        let mut out = Build {
            things: Vec::with_capacity(400),
            glows: Vec::new(),
            signs: Vec::new(),
        };
        out.add(Model::Land as usize, Mat4::IDENTITY, [1.0; 4]);

        // New islands.
        let grown = self
            .homes
            .values()
            .any(|h| LOTS[h.lot].zone == Zone::East || LOTS[h.lot].zone == Zone::West)
            || self.rest_files > 0;
        let g = self.grown.to(cx, f32::from(u8::from(grown)), 0.35, 0.004);
        self.crowded = grown;
        let row = self
            .terrace
            .to(cx, f32::from(u8::from(self.rest_files > 0)), 0.35, 0.004);
        for (m, k) in [(Model::East, g), (Model::West, g), (Model::Terrace, row)] {
            if k > 0.0 {
                out.add(
                    m as usize,
                    Mat4::from_translation(vec3(0.0, (k - 1.0) * 2.6, 0.0)),
                    [1.0; 4],
                );
            }
        }
        let mut isles = model::ISLES;
        for (i, k) in [(5, g), (6, g), (7, row)] {
            isles[i][2] *= ease::both(k);
            isles[i][3] *= ease::both(k);
        }

        // Commands and tests.
        let test = s
            .steps
            .iter()
            .rev()
            .find(|x| x.tests.is_some() && !x.open());
        let failed_test = test.filter(|x| x.failed() || x.tests.is_some_and(|t| t.failed > 0));
        let last_run = s
            .steps
            .iter()
            .rev()
            .find(|x| x.kind == Kind::Run && !x.open());
        let running =
            s.steps.iter().any(|x| x.kind == Kind::Run && x.open()) && s.mood == Mood::Working;
        let seeking = s
            .steps
            .iter()
            .any(|x| matches!(x.kind, Kind::Search | Kind::Web) && (x.open() || x.active))
            && s.mood == Mood::Working;
        let run = self.run.to(cx, f32::from(u8::from(running)), 0.25, 0.01);
        let beam = self.search.to(cx, f32::from(u8::from(seeking)), 0.15, 0.01);
        let dark = self
            .dark
            .to(cx, f32::from(u8::from(failed_test.is_some())), 0.12, 0.01);
        let bad_run = self.bad_run.to(
            cx,
            f32::from(u8::from(
                last_run.is_some_and(|x| x.failed() && x.tests.is_none()),
            )),
            0.2,
            0.01,
        );
        let flicker = match failed_test.and_then(|x| x.off) {
            Some(age) if cx.t01(age, 0.0, 0.9) < 1.0 && (age * 38.0).sin() > 0.3 => 0.35,
            _ => 1.0,
        };
        let outage = dark * flicker;

        self.houses(cx, p, &d, outage, failed_test.map(|x| x.seq), &mut out);
        self.terrace_row(cx, p, night, row, &mut out);
        self.people(cx, amb, night, eye, &mut out);
        let hero = self.builder(cx, amb, night, &mut out);

        // The windmill.
        self.sail_v += (mix(0.35, 4.2, run) - self.sail_v) * (gone * 2.2).min(1.0);
        self.sail += self.sail_v * gone;
        let (hub, face) = model::sails_at();
        out.add(
            Model::Sails as usize,
            Mat4::from_translation(hub)
                * Mat4::from_rotation_y(face)
                * Mat4::from_rotation_z(-self.sail - 0.5),
            [1.0; 4],
        );
        let glow = night.max(run);
        out.add(
            Model::MillGlass as usize,
            Mat4::IDENTITY,
            [1.0, 1.0, 1.0, glow],
        );
        out.glow(
            vec3(8.9, GROUND + 2.1, -5.1),
            170.0,
            [1.0, 0.68, 0.26],
            glow * 0.5,
        );
        if bad_run > 0.02 {
            let at = vec3(model::MILL.x, GROUND + 4.35, model::MILL.y);
            out.add(
                Model::Beacon as usize,
                place(at, Vec3::ZERO, Vec3::splat(0.75 * bad_run)),
                colour(0xf0_3a22),
            );
            out.glow(at, 130.0, [1.0, 0.2, 0.05], bad_run * 0.7);
        }

        // Lamps, and the bulbs on the wire: a light runs along them while a command runs.
        let globe = blend(0xe9_e2cf, 0xff_e2a0, night);
        for (i, (x, z)) in model::LAMPS.iter().enumerate() {
            let off = outage > 0.5 && (i == 6 || i == 7);
            let at = vec3(*x, GROUND + 1.5, *z);
            out.add(
                Model::Globe as usize,
                Mat4::from_translation(at),
                colour(if off { 0x4a_4038 } else { globe }),
            );
            if !off {
                out.glow(at, 105.0, [1.0, 0.7, 0.3], night * 0.75);
            }
        }
        for (i, b) in model::bulbs().iter().enumerate() {
            let cut = outage > 0.5 && b.zone == 1;
            let wave = if run > 0.0 {
                (1.0 - ((amb * 9.0 - b.along).rem_euclid(7.0) - 1.0).abs() / 1.6).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let on = if cut {
                0.0
            } else {
                night.max(run * (0.35 + wave * 0.65))
            };
            let hex = if cut {
                0x5b_2a22
            } else {
                blend(0xf4_eedd, 0xff_d15e, on)
            };
            out.add(
                Model::Bulb as usize,
                Mat4::from_translation(b.at),
                colour(hex),
            );
            if on > 0.3 && i % 2 == 0 {
                out.glow(b.at, 46.0, [1.0, 0.72, 0.28], on * 0.62);
            }
        }

        // The lighthouse.
        let lamp = beam.max(night * 0.8);
        let head = vec3(model::LIGHTHOUSE.x, GROUND + 5.0, model::LIGHTHOUSE.y);
        out.add(
            Model::Lantern as usize,
            Mat4::from_translation(head),
            colour(blend(0xcf_dcd8, 0xff_f0a8, lamp)),
        );
        out.glow(
            head + vec3(0.0, 0.0, 0.4),
            190.0,
            [1.0, 0.9, 0.55],
            lamp * 0.75,
        );
        let shine = (beam * 0.86).max(night * 0.36);
        if shine > 0.02 {
            let turn = amb * mix(0.4, 1.25, beam) + 0.35;
            for a in [turn, turn + std::f32::consts::PI] {
                out.glows.push(Glow {
                    at: [head.x, head.y, head.z, 15.0],
                    color: [1.0, 0.93, 0.66, shine],
                    dir: [a.cos(), 0.0, a.sin(), 1.0],
                });
            }
        }

        if s.steps.iter().chain(&s.ahead).any(|x| x.kind == Kind::Tool) {
            let at = vec3(model::STALL.x, GROUND, model::STALL.y);
            out.add(
                Model::Stall as usize,
                place(at, vec3(0.0, -0.35, 0.0), Vec3::splat(1.1)),
                [1.0; 4],
            );
            out.signs
                .push(Sign::place(at + vec3(0.0, 0.0, 0.62), "Tools"));
        }
        out.signs.push(Sign::place(vec3(-9.5, GROUND, -4.0), "Web"));
        out.signs
            .push(Sign::place(vec3(9.2, GROUND, -5.5), "Commands"));

        // The flag that calls you.
        let mut call = 0.0;
        if let Some(n) = &s.needs {
            let up = ease::back(cx.t01(n.on, 0.0, 0.8));
            call = up.clamp(0.0, 1.0);
            let tall = if eye.small { 5.6 } else { 12.6 };
            let foot = vec3(0.62, GROUND, 10.7);
            let sway = (amb * 2.4).sin() * 0.03 * (1.0 - rest_t);
            let base = Mat4::from_translation(foot)
                * Mat4::from_rotation_z(sway)
                * Mat4::from_scale(vec3(1.0, up.max(0.01), 1.0));
            out.add(
                Model::Pole as usize,
                base * Mat4::from_scale(vec3(1.0, tall, 1.0)),
                [1.0; 4],
            );
            out.add(
                Model::Globe as usize,
                base * place(vec3(0.0, tall + 0.05, 0.0), Vec3::ZERO, Vec3::splat(1.3)),
                colour(0xd9_9a2b),
            );
            let k = if eye.small { 0.78 } else { 1.0 };
            out.add(
                Model::Flag as usize,
                base * place(vec3(0.0, tall - 1.9 * k, 0.0), Vec3::ZERO, Vec3::splat(k)),
                [1.0; 4],
            );
        }

        // Paper lanterns drift up when it is done.
        if s.mood == Mood::Done && night > 0.4 {
            let t = cx.t01(s.mood_on, 0.6, 6.0);
            for i in 0..18 {
                let r = |k: u32| hash01(i * 7 + k);
                let home = [
                    (-4.7, -0.7),
                    (0.0, -4.6),
                    (4.6, -0.2),
                    (4.7, 7.6),
                    (8.6, 6.6),
                    (-6.9, 7.2),
                    (1.6, 8.0),
                    (-2.0, 4.0),
                ][i as usize % 8];
                let go = ((t * 6.0 - i as f32 * 0.14) / 3.2).clamp(0.0, 1.0);
                if go <= 0.0 {
                    continue;
                }
                let lift = ease::out(go);
                let at = vec3(
                    home.0 + (r(0) - 0.5) * 2.4 + (r(3) * 6.0 + lift * 2.0).sin() * 0.3,
                    GROUND + 1.4 + lift * (1.6 + 4.6 * r(2)),
                    home.1 + (r(1) - 0.5) * 1.5,
                );
                out.add(
                    Model::Paper as usize,
                    Mat4::from_translation(at),
                    colour(0xff_cf80),
                );
                out.glow(at, 120.0, [1.0, 0.66, 0.26], (go * 3.0).min(1.0) * 0.85);
            }
        }

        // Clouds, behind everything. Wide windows get a few more.
        for (i, (x, y, k)) in [
            (-2.7, 1.25, 0.95),
            (3.9, 0.9, 0.8),
            (1.6, 0.15, 0.55),
            (-17.0, 1.0, 1.0),
            (17.5, 1.3, 0.9),
            (24.0, 0.4, 0.7),
            (-25.0, 0.6, 0.8),
            (31.0, 1.4, 1.0),
        ]
        .into_iter()
        .enumerate()
        {
            let i = i as f32;
            let at = vec3(
                x + (amb * 0.05 + i * 2.0).sin() * 0.7,
                y + (amb * 0.3 + i).sin() * 0.05,
                -14.0,
            );
            out.add(
                Model::Cloud as usize,
                place(at, Vec3::ZERO, Vec3::splat(k)),
                [1.0; 4],
            );
        }

        let lamp = |x: f32, y: f32, z: f32, power: f32| [x, y, z, power];
        let warm = [1.0, 0.456, 0.102, 9.0];
        let lamp_at = [
            lamp(-1.5, 2.4, 0.6, night * 1.9),
            if outage > 0.02 {
                lamp(
                    6.8,
                    2.2,
                    9.2,
                    outage
                        * if p.snow {
                            1.6
                        } else if p.candy {
                            2.4
                        } else {
                            4.2
                        },
                )
            } else {
                lamp(6.8, 2.2, 9.2, night * 1.9)
            },
            lamp(-5.2, 2.2, 9.0, night * 1.9),
            lamp(hero.x + 0.5, hero.y + 1.9, hero.z + 0.6, 0.5 + night * 1.6),
            lamp(12.0, 2.6, 1.6, night * 1.8 * g),
            lamp(-12.0, 2.6, 1.6, night * 1.8 * g),
        ];
        let mut lamp_col = [warm; 6];
        if outage > 0.02 {
            // Deep red on snow too: the light of a lamp there would look pink.
            lamp_col[1] = [1.0, 0.03, 0.005, if p.snow { 6.0 } else { 9.0 }];
        }
        let a = d.at;
        let sun = vec3(
            mix(-13.0, 13.0, a),
            14.0 + 9.0 * (a * std::f32::consts::PI).sin(),
            9.0,
        )
        .normalize();
        let four = |c: [f32; 3], w: f32| [c[0], c[1], c[2], w];
        let tinted =
            |c: [f32; 3]| day::mix3(c, p.water.0.map(|v| v * mix(1.0, 0.3, night)), p.water.1);
        let scene = Scene {
            view: eye.camera.matrix(),
            light: sun_view(sun, vec3(0.0, 0.0, mix(1.0, 3.0, g)), mix(15.0, 19.0, g)),
            sun: four(sun.to_array(), d.sun_power),
            sun_col: four(d.sun, 0.0),
            up: four(d.up, d.fill),
            down: four(d.down, 0.0),
            outage: [6.7, 7.9, 5.2, outage],
            lamp_at,
            lamp_col,
            isles,
            deep: four(tinted(d.deep), 0.0),
            near: four(tinted(d.near), 0.0),
            low: four(d.low, 0.0),
            sea: [
                if eye.calm { 0.0 } else { amb },
                night,
                call,
                -8.0 + 17.0 * at,
            ],
            size: [1.0, 1.0, 0.0, if eye.calm { 0.0 } else { 1.0 }],
            misc: [amb, 0.0, eye.camera.s / 38.0, 0.0],
        };
        out.things.sort_by_key(|t| t.0);
        out.signs.sort_by_key(|x| std::cmp::Reverse(x.rank));
        Shown {
            frame: Frame {
                scene,
                things: out.things,
                glows: out.glows,
                mirror: eye.mirror,
            },
            signs: out.signs,
            hero,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn houses(
        &mut self,
        cx: &mut Cx,
        p: &Palette,
        d: &Day,
        outage: f32,
        failed: Option<u64>,
        out: &mut Build,
    ) {
        let s = cx.story;
        let mut taken = [false; LOTS.len()];
        let named: Vec<String> = match (&self.named, failed) {
            (Some((seq, names)), Some(f)) if *seq == f => names.clone(),
            _ => Vec::new(),
        };
        for f in &s.files {
            let Some(h) = self.homes.get_mut(&f.key) else {
                continue;
            };
            let l = &LOTS[h.lot];
            taken[h.lot] = true;
            let up = ease::back(cx.t01((cx.time - h.born) as f32, 0.0, 0.75));
            let code = s.codes.iter().find(|c| {
                s.files
                    .get(c.file.unwrap_or(usize::MAX))
                    .is_some_and(|x| x.key == f.key)
            });
            let step = f.active.and_then(|i| s.steps.get(i));
            let typing = code.is_some_and(|c| c.typing()) && !cx.jump;
            let editing = step.is_some_and(|x| x.kind == Kind::Edit && x.open()) || typing;
            let left = match code {
                Some(c) if typing => {
                    let add = c.step.and_then(|i| s.steps.get(i)).map_or(0, |x| x.add) as f32;
                    add * (1.0 - c.typed as f32 / c.chars.max(1) as f32)
                }
                _ => 0.0,
            };
            // Lines still to come, rounded as the sheet and the log round them.
            let to_come = |n: u32| {
                code.filter(|c| c.typing()).map_or(0, |c| {
                    n - n.min((n as f32 * c.typed as f32 / c.chars.max(1) as f32).round() as u32)
                })
            };
            let last = code.and_then(|c| c.step).and_then(|i| s.steps.get(i));
            let count = (
                f.add.saturating_sub(to_come(last.map_or(0, |x| x.add))),
                f.del.saturating_sub(to_come(last.map_or(0, |x| x.del))),
            );
            let lines = h.lines.to(cx, (f.add as f32 - left).max(0.0), 0.08, 0.03);
            let crane = h
                .crane
                .to(cx, f32::from(u8::from(editing && s.busy())), 0.16, 0.004);
            let is_test = l.zone == Zone::Tests || zone(&f.path) == Zone::Tests;
            let off = outage > 0.5 && is_test;
            let bad = off && named.contains(&f.key);
            let evening = ease::both((d.night - 0.1 - hash01(hash_str(&f.key)) * 0.4) / 0.4);
            let live = f.active.is_some();
            let lit = h.lit.to(
                cx,
                if off {
                    0.0
                } else {
                    evening.max(f32::from(u8::from(live)))
                },
                0.12,
                0.01,
            );

            let base = place(
                vec3(l.at.x, GROUND, l.at.y),
                vec3(0.0, TURN, 0.0),
                Vec3::ONE,
            );
            let light = [1.0, 1.0, 1.0, lit];
            out.add(model::part(h.lot, Part::Slab), base, light);
            let wide = mix(0.86, 1.0, up.clamp(0.0, 1.0));
            let body = base
                * place(
                    vec3(0.0, 0.14, 0.0),
                    Vec3::ZERO,
                    vec3(wide, up.max(0.01), wide),
                );
            let y0 = if h.fresh { 0.02 } else { 1.0 };
            if !h.fresh {
                out.add(model::part(h.lot, Part::Ground), body, light);
            }
            let r = rows(lines);
            let floors = (r / 6.0 + 1.0e-3).floor();
            for i in 0..floors as usize {
                let part = if i % 2 == 0 {
                    Part::FloorA
                } else {
                    Part::FloorB
                };
                // The newest floor lands with a little squash.
                let over = r - 6.0 * (i as f32 + 1.0);
                let k = if editing && over < 3.0 {
                    1.0 + 0.1 * (-over * 2.4).exp() * (over * 6.0).cos()
                } else {
                    1.0
                };
                out.add(
                    model::part(h.lot, part),
                    body * place(
                        vec3(0.0, y0 + i as f32 * FLOOR, 0.0),
                        Vec3::ZERO,
                        vec3(k, 2.0 - k, k),
                    ),
                    light,
                );
            }
            // Rows of bricks of the floor being laid, the last one brick by brick.
            let part = r - floors * 6.0;
            let whole = (part + 1.0e-3).floor();
            let y1 = y0 + floors * FLOOR;
            for k in 0..whole as usize {
                let m = if k.is_multiple_of(2) {
                    Part::RowA
                } else {
                    Part::RowB
                };
                out.add(
                    model::part(h.lot, m),
                    body * Mat4::from_translation(vec3(0.0, y1 + k as f32 * ROW, 0.0)),
                    light,
                );
            }
            let bricks = (part - whole).max(0.0);
            if bricks > 0.01 && editing {
                let ring = model::ring(l);
                let n = bricks * ring.len() as f32;
                for (i, (at, size)) in ring.iter().enumerate().take(n.ceil() as usize) {
                    let fall = 1.0 - ((n - i as f32) / 5.0).clamp(0.0, 1.0);
                    let y = y1 + (whole + 0.5) * ROW + fall * fall * 0.9;
                    out.add(
                        Model::Brick as usize,
                        body * place(
                            vec3(at.x, y, at.y),
                            vec3(0.0, fall * 0.5, 0.0),
                            vec3(size.x, ROW * 0.93, size.y),
                        ),
                        colour(model::brick(p, h.lot, i)),
                    );
                }
            }
            let top = y0 + r * ROW;
            let lift = 1.35 * ease::both(crane);
            // A file that has only just been started has no roof to lift yet.
            if !(h.fresh && r < 0.5 && !editing) || f.edits > 0 {
                out.add(
                    model::part(h.lot, Part::Roof),
                    body * Mat4::from_translation(vec3(0.0, top + lift, 0.0)),
                    light,
                );
            }
            let roof = model::roof_height(l);
            if crane > 0.01 {
                let (at, _) = model::crane_at(l);
                let high = (top + 1.35 + roof + 1.25) * ease::both(crane);
                let head = base * Mat4::from_translation(vec3(at.x, high, at.y));
                out.add(Model::Mast as usize, head, [1.0; 4]);
                out.add(model::part(h.lot, Part::Jib), head, [1.0; 4]);
                let drop = (high - (top + lift + roof)).max(0.05);
                out.add(
                    Model::Brick as usize,
                    base * place(
                        vec3(0.0, high - drop / 2.0, 0.0),
                        Vec3::ZERO,
                        vec3(0.035, drop, 0.035),
                    ),
                    colour(0x35_404a),
                );
            }
            // Old bricks: one for each line taken out, up to a small pile.
            for i in 0..count.1.min(9) {
                let i = i as f32;
                let (level, k) = if i < 4.0 {
                    (0.0, i)
                } else if i < 7.0 {
                    (1.0, i - 4.0)
                } else {
                    (2.0, i - 7.0)
                };
                let at = vec3(
                    -l.w / 2.0 + (k + level * 0.5) * 0.36,
                    0.16 + level * 0.15,
                    l.d / 2.0 + 0.6,
                );
                out.add(
                    Model::Brick as usize,
                    base * place(
                        at,
                        vec3(0.0, (i * 3.7 % 1.0 - 0.5) * 0.3, 0.0),
                        vec3(0.32, 0.14, 0.18),
                    ),
                    colour(0xa4_523a),
                );
            }
            if bad {
                let at = base.transform_point3(vec3(0.62, 0.14 + top + roof - 0.9, 0.62));
                out.add(
                    Model::Beacon as usize,
                    Mat4::from_translation(at),
                    colour(0xf0_3a22),
                );
                out.glow(at, 190.0, [1.0, 0.2, 0.05], outage * 0.9);
            }
            if lit > 0.02 {
                for i in 0..=(floors * 0.6) as usize {
                    out.glow(
                        vec3(l.at.x, GROUND + 0.8 + i as f32 * 1.3, l.at.y + l.d * 0.6),
                        150.0,
                        [1.0, 0.66, 0.24],
                        lit * mix(0.28, 0.42, d.night),
                    );
                }
            }
            let foot = (l.w + l.d) * 0.3535;
            // A full town has room for names only.
            let words = if self.crowded || f.path == f.name {
                // Two of the same name: each with its folder.
                let twin = s.files.iter().any(|x| x.name == f.name && x.key != f.key);
                let folder = f.dir.rsplit('/').next().unwrap_or("");
                if twin && !folder.is_empty() {
                    vec![format!("{folder}/{}", f.name), f.name.clone()]
                } else {
                    vec![f.name.clone()]
                }
            } else {
                vec![f.path.clone(), f.name.clone()]
            };
            out.signs.push(Sign {
                at: vec3(l.at.x, GROUND, l.at.y + foot + 0.5),
                words,
                tone: if bad {
                    Tone::Bad
                } else if live {
                    Tone::Live
                } else {
                    Tone::Plain
                },
                add: count.0,
                del: count.1,
                note: if bad {
                    "test failed".to_owned()
                } else {
                    String::new()
                },
                step: Some(f.step),
                rank: if live {
                    1000
                } else if bad {
                    900
                } else {
                    (f.edits > 0) as u32 * 500
                } + f.edits.min(90),
            });
        }
        // The tests failed but the output names no file of ours: the island says so itself.
        if outage > 0.5 && named.is_empty() {
            let n = s
                .steps
                .iter()
                .rev()
                .find(|x| x.tests.is_some() && !x.open())
                .and_then(|x| x.tests)
                .map_or(0, |t| t.failed);
            let at = vec3(6.9, GROUND, 6.2);
            out.add(
                Model::Beacon as usize,
                Mat4::from_translation(at + vec3(0.0, 1.5, 0.0)),
                colour(0xf0_3a22),
            );
            out.glow(
                at + vec3(0.0, 1.5, 0.0),
                160.0,
                [1.0, 0.2, 0.05],
                outage * 0.9,
            );
            let words = match n {
                0 => "tests failed".to_owned(),
                1 => "1 test failed".to_owned(),
                n => format!("{n} tests failed"),
            };
            out.signs.push(Sign {
                tone: Tone::Bad,
                rank: 950,
                ..Sign::place(vec3(6.8, GROUND, 11.4), &words)
            });
        }
        for (i, l) in LOTS.iter().enumerate() {
            let there = match l.zone {
                Zone::East | Zone::West => self.grown.get() > 0.98,
                _ => true,
            };
            if !taken[i] && there {
                let part = if l.fence { Part::Fence } else { Part::Grove };
                let at = vec3(l.at.x, GROUND, l.at.y);
                let m = if l.fence {
                    place(at, vec3(0.0, TURN, 0.0), Vec3::ONE)
                } else {
                    Mat4::IDENTITY
                };
                out.add(model::part(i, part), m, [1.0; 4]);
            }
        }
    }

    /// The houses of the files without a lot: one for each folder.
    fn terrace_row(&mut self, cx: &mut Cx, p: &Palette, night: f32, up: f32, out: &mut Build) {
        const WALLS: [u32; 6] = [
            0xf2_c879, 0xf3_ead6, 0x8f_c0a4, 0xe7_935c, 0xb7_cfd6, 0xe9_cfa0,
        ];
        const SWEET: [u32; 6] = [
            0xff_e2a6, 0xb6_e6d2, 0xc7_bdf2, 0xa9_d8f0, 0xff_cfa0, 0xfd_efdc,
        ];
        if self.rest.is_empty() || up <= 0.0 {
            return;
        }
        let s = cx.story;
        let [x, z, ..] = model::ISLES[7];
        let n = self.rest.len().min(6);
        let sink = (up - 1.0) * 2.6;
        let mut live = None;
        for i in 0..n {
            let (dir, mut files, mut top) = self.rest[i].clone();
            if i + 1 == n {
                for r in &self.rest[n..] {
                    files += r.1;
                    if s.files.get(r.2).map_or(0, |f| f.step)
                        > s.files.get(top).map_or(0, |f| f.step)
                    {
                        top = r.2;
                    }
                }
            }
            let on = s.files.iter().any(|f| {
                f.active.is_some()
                    && !self.homes.contains_key(&f.key)
                    && (f.dir == dir || (i + 1 == n && self.rest[n..].iter().any(|r| r.0 == f.dir)))
            });
            if on {
                live = s
                    .files
                    .iter()
                    .find(|f| f.active.is_some() && !self.homes.contains_key(&f.key));
            }
            let floors = ((files as f32).sqrt().round() as usize).clamp(1, 4) - 1;
            let base = Mat4::from_translation(vec3(
                x + (i as f32 - (n as f32 - 1.0) / 2.0) * 1.42,
                GROUND + sink,
                z - 0.1,
            ));
            let [r, g, b] = lin3(if p.candy { SWEET[i] } else { WALLS[i] });
            let tint = [r, g, b, if on { 1.0 } else { night }];
            out.add(Model::RowGround as usize, base, tint);
            for k in 0..floors {
                out.add(
                    Model::RowFloor as usize,
                    base * Mat4::from_translation(vec3(0.0, 0.9 + k as f32 * 0.7, 0.0)),
                    tint,
                );
            }
            out.add(
                Model::RowRoof as usize,
                base * Mat4::from_translation(vec3(0.0, 0.9 + floors as f32 * 0.7, 0.0)),
                tint,
            );
            if tint[3] > 0.05 {
                out.glow(
                    vec3(base.w_axis.x, GROUND + 0.8, z + 0.9),
                    120.0,
                    [1.0, 0.66, 0.24],
                    tint[3] * 0.35,
                );
            }
        }
        let more = self.rest_files;
        let folders = self.rest.len();
        let all = format!("+{more} more file{}", if more == 1 { "" } else { "s" });
        let long = if folders > 1 {
            format!("{all} in {folders} folders")
        } else {
            all.clone()
        };
        out.signs.push(Sign {
            words: match live {
                Some(f) => vec![format!("{all}, now {}", f.name), all],
                None => vec![long, all],
            },
            tone: if live.is_some() {
                Tone::Live
            } else {
                Tone::Plain
            },
            step: live.map(|f| f.step),
            rank: 990,
            ..Sign::place(vec3(x, GROUND, z + 1.45), "")
        });
    }

    /// Helpers and their boats.
    fn people(&mut self, cx: &mut Cx, amb: f32, night: f32, eye: &Eye, out: &mut Build) {
        let s = cx.story;
        let gone = |a: &crate::story::Agent| a.off.is_some_and(|o| o > 4.7);
        for g in &mut self.guests {
            if g.as_ref()
                .is_some_and(|g| !s.agents.iter().any(|a| a.id == g.id && !gone(a)))
            {
                *g = None;
            }
        }
        let mut waiting = 0;
        for (i, a) in s.helpers() {
            if gone(a) {
                continue;
            }
            let slot = self
                .guests
                .iter()
                .position(|g| g.as_ref().is_some_and(|g| g.id == a.id));
            let slot = match slot.or_else(|| self.guests.iter().position(Option::is_none)) {
                Some(k) => k,
                None => {
                    if !a.done() {
                        // A small boat in the bay for each of the first few.
                        if waiting < 2 {
                            let at = [vec2(-1.95, 7.3), vec2(-1.9, 5.7)][waiting];
                            let m = place(
                                vec3(
                                    at.x,
                                    -0.05 + (amb * 1.5 + waiting as f32).sin() * 0.03,
                                    at.y,
                                ),
                                vec3(0.0, -1.9, 0.0),
                                Vec3::splat(0.62),
                            );
                            out.add(Model::Boat as usize, m, colour(coat(i)));
                        }
                        waiting += 1;
                    }
                    continue;
                }
            };
            let b = &BERTHS[slot];
            if self.guests[slot].is_none() {
                self.guests[slot] = Some(Guest {
                    id: a.id.clone(),
                    walker: Walker::at(b.land),
                });
            }
            let arrive = ease::both(cx.t01(a.on, 0.1, 1.8));
            let leave = a.off.map_or(0.0, |o| ease::into(cx.t01(o, 1.2, 3.4)));
            let want = if a.done() || arrive < 1.0 {
                b.land
            } else {
                self.place(s, i, b.land)
            };
            let Some(guest) = &mut self.guests[slot] else {
                continue;
            };
            guest.walker.go(want, cx.time, cx.jump || cx.still);
            let step = guest.walker.now(cx.time);
            if step.moving {
                cx.frame(Pace::Full);
            }
            let bob = (amb * 1.6 + b.face).sin() * 0.05;
            let at = b
                .sea
                .lerp(b.dock, arrive)
                .lerp(b.sea + vec2(0.0, 0.6), leave);
            let turn = a.off.map_or(0.0, |o| ease::both(cx.t01(o, 0.5, 1.3)));
            let side = if slot == 2 { 1.5 } else { 0.85 };
            let head = mix(
                -std::f32::consts::FRAC_PI_2 + b.face * side,
                std::f32::consts::FRAC_PI_2 - b.face * 0.5,
                turn,
            );
            let hull = Mat4::from_translation(vec3(at.x, bob - 0.04, at.y))
                * Mat4::from_rotation_y(-head)
                * Mat4::from_rotation_x((amb * 1.3).sin() * 0.035)
                * Mat4::from_rotation_z((amb * 1.1).sin() * 0.03);
            let tint = colour(coat(i));
            out.add(Model::Boat as usize, hull, tint);
            // Ashore between coming and going.
            let aboard = arrive < 1.0 || leave > 0.0 || a.off.is_some_and(|o| o >= 1.2);
            let (pos, dir, lean) = if aboard {
                (vec3(at.x, 0.42 + bob, at.y), 0.0, 0.0)
            } else {
                let work = !step.moving
                    && s.agents
                        .get(i)
                        .and_then(|a| a.step)
                        .and_then(|k| s.steps.get(k))
                        .is_some_and(|x| x.active);
                let hop = if step.moving {
                    (step.gone * 2.6).sin().abs() * 0.18
                } else if work {
                    (amb * 5.0 + i as f32).sin().abs() * 0.06
                } else {
                    0.0
                };
                let near = vec2(0.28 * b.face, 0.1 * slot as f32);
                (
                    vec3(step.at.x + near.x, GROUND + 0.05 + hop, step.at.y + near.y),
                    if step.moving {
                        step.dir.x.atan2(step.dir.y)
                    } else {
                        0.0
                    },
                    if step.moving {
                        (step.gone * 2.6).sin() * 0.1
                    } else {
                        0.0
                    },
                )
            };
            let sway = 0.12 * amb.sin();
            out.add(
                Model::Peg as usize,
                Mat4::from_translation(pos)
                    * Mat4::from_rotation_y(dir + sway)
                    * Mat4::from_rotation_z(lean)
                    * Mat4::from_scale(Vec3::splat(1.05)),
                tint,
            );
            if night > 0.3 {
                out.glow(
                    pos + vec3(0.0, 0.8, 0.4),
                    60.0,
                    [1.0, 0.7, 0.3],
                    night * 0.4,
                );
            }
        }
        if waiting > 0 && !eye.small {
            out.signs.push(Sign {
                rank: 980,
                ..Sign::place(
                    vec3(-1.9, GROUND, 8.1),
                    &format!("+{waiting} helper{}", if waiting == 1 { "" } else { "s" }),
                )
            });
        }
    }

    /// The builder. Returns where he stands.
    fn builder(&mut self, cx: &mut Cx, amb: f32, night: f32, out: &mut Build) -> Vec3 {
        let s = cx.story;
        let stay = self.hero.as_ref().map_or(model::SQUARE, |w| w.to);
        let want = self.place(s, 0, stay);
        // After a jump a thought happens where the step before it did.
        let want = if cx.jump && want == stay {
            self.before(s).unwrap_or(want)
        } else {
            want
        };
        let still = cx.jump || cx.still;
        let hero = self.hero.get_or_insert_with(|| Walker::at(want));
        hero.go(want, cx.time, still);
        let step = hero.now(cx.time);
        if step.moving {
            cx.frame(Pace::Full);
        }
        let busy = s
            .agents
            .first()
            .and_then(|a| a.step)
            .and_then(|i| s.steps.get(i))
            .filter(|x| x.active && !step.moving && s.mood == Mood::Working);
        let nod = match busy.map(|x| x.kind) {
            Some(Kind::Edit) => (amb * 5.0).sin().abs() * 0.07,
            Some(Kind::Run) => (amb * 9.0).sin() * 0.02,
            _ => 0.0,
        };
        let hop = if step.moving {
            (step.gone * 2.6).sin().abs() * 0.2
        } else {
            nod
        };
        let pos = vec3(step.at.x, GROUND + 0.05 + hop, step.at.y);
        let yaw = if step.moving {
            step.dir.x.atan2(step.dir.y)
        } else {
            0.15 * (amb * 0.6).sin()
        };
        let lean = if step.moving {
            (step.gone * 2.6).sin() * 0.13
        } else {
            (amb * 1.3).sin() * 0.02
        };
        let body = Mat4::from_translation(pos)
            * Mat4::from_rotation_y(yaw)
            * Mat4::from_rotation_z(lean)
            * Mat4::from_scale(Vec3::splat(1.36));
        out.add(Model::Hero as usize, body, [1.0; 4]);
        let cheer = !step.moving && matches!(s.mood, Mood::Needs | Mood::Done);
        let wave = if cheer {
            let quick = if s.mood == Mood::Needs { 7.0 } else { 2.0 };
            let calm = cx.t01(s.mood_on, 0.0, 3.0);
            0.12 + 0.2 * (amb * quick).sin() * (1.0 - calm)
        } else {
            0.02 * (amb * 2.0).sin()
        };
        let arm = body
            * Mat4::from_translation(vec3(0.42, if cheer { 0.95 } else { 0.6 }, 0.12))
            * Mat4::from_rotation_z(wave);
        out.add(Model::HeroArm as usize, arm, [1.0; 4]);
        out.glow(
            arm.transform_point3(model::LAMP_HAND),
            150.0,
            [1.0, 0.75, 0.32],
            0.2 + 0.75 * night,
        );
        pos
    }

    /// Where the main agent last had something to do at a place.
    fn before(&self, s: &Story) -> Option<usize> {
        if s.mood != Mood::Working {
            return None;
        }
        s.steps_of(0).rev().find_map(|x| match x.kind {
            Kind::Read | Kind::Edit => x
                .file
                .and_then(|f| s.files.get(f))
                .and_then(|f| self.homes.get(&f.key))
                .map(|h| LOTS[h.lot].stand),
            Kind::Search | Kind::Web => Some(model::AT_LIGHT),
            Kind::Run => Some(model::AT_MILL),
            Kind::Spawn => Some(model::AT_WAVE),
            Kind::Tool => Some(model::AT_STALL),
            _ => None,
        })
    }
}

impl Sign {
    fn place(at: Vec3, words: &str) -> Sign {
        Sign {
            at,
            words: vec![words.to_owned()],
            tone: Tone::Place,
            add: 0,
            del: 0,
            note: String::new(),
            step: None,
            rank: 400,
        }
    }
}

struct Build {
    things: Vec<(u32, Inst)>,
    glows: Vec<Glow>,
    signs: Vec<Sign>,
}

impl Build {
    fn add(&mut self, mesh: usize, m: Mat4, tint: [f32; 4]) {
        self.things.push((mesh as u32, Inst::new(&m, tint)));
    }
    /// A soft light, `size` points wide at the usual scale.
    fn glow(&mut self, at: Vec3, size: f32, c: [f32; 3], a: f32) {
        if a > 0.01 && self.glows.len() < 160 {
            self.glows.push(Glow {
                at: [at.x, at.y, at.z, size],
                color: [c[0], c[1], c[2], a],
                dir: [0.0; 4],
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn houses_grow_with_every_line_but_never_leave_the_sky() {
        assert!((rows(9.0) - 9.0).abs() < 1.0e-6);
        assert!(rows(31.0) > 23.0 && rows(100.0) > rows(60.0) + 1.0);
        assert!(rows(1.0e5) < 72.0);
    }

    #[test]
    fn files_live_where_they_belong() {
        assert_eq!(zone("src/theme.ts"), Zone::Main);
        assert_eq!(zone("tests/toggle.test.tsx"), Zone::Tests);
        assert_eq!(zone("src/api/auth_test.go"), Zone::Tests);
        assert_eq!(zone("docs/settings.md"), Zone::Docs);
        assert_eq!(zone("src/latest.rs"), Zone::Main);
    }

    #[test]
    fn a_walker_goes_the_whole_way() {
        let mut w = Walker::at(0);
        w.go(model::AT_MILL, 10.0, false);
        assert!(w.now(10.5).moving);
        assert!(w.now(20.0).at.distance(spot(model::AT_MILL)) < 1.0e-3 && !w.now(20.0).moving);
        // Turning round half way starts from where he is.
        let mid = w.now(11.0).at;
        w.go(0, 11.0, false);
        assert!(w.now(11.0).at.distance(mid) < 1.0e-3);
        w.go(3, 12.0, true);
        assert!(!w.now(12.0).moving && w.now(12.0).at.distance(spot(3)) < 1.0e-3);
    }
}
