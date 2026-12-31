//! Runs the look on screen: keeps its story up to date, its clock, and what it asks for.

use std::collections::HashMap;
use std::time::Duration;

use eframe::egui_wgpu::RenderState;
use egui::{Rect, Ui};
use glassbox_core::event::SessionKey;
use glassbox_core::model::Model;

use crate::looks::LookId;
use crate::options::{OptDef, Opts};
use crate::story::{
    self, Kind, LINGER_LONG_S, LINGER_S, Mood, SETTLED, Scope, Source, Story, TestCache,
};

/// How soon a look needs its next frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pace {
    /// Something moves into place (at most 60 a second). Only for a second or two after
    /// something happened.
    Full,
    /// Living details while the agent works (20 a second).
    Calm,
    /// A blink, a slow pulse (4 a second).
    Slow,
    /// A clock (once a second).
    Tick,
}

impl Pace {
    pub fn period(self) -> Duration {
        Duration::from_millis(match self {
            Pace::Full => 16,
            Pace::Calm => 50,
            Pace::Slow => 250,
            Pace::Tick => 1000,
        })
    }
}

/// What the user asked for in a look.
#[derive(Clone, Debug, PartialEq)]
pub enum LookAction {
    /// Look back to a moment (Unix ms).
    Seek(u64),
    /// Back to now.
    GoLive,
    /// Play or pause looking back.
    Play(bool),
    /// Bring the chat's own window forward, to answer there.
    OpenChat,
    /// Put text on the clipboard.
    Copy(String),
}

/// A look: the same story as one picture, in two sizes.
pub trait Look {
    /// Draws the whole-window form in `rect` (any size from about 640x420 up, any shape). Must
    /// fill all of `rect`.
    fn full(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx);
    /// Draws the small form in `rect` (from about 300x56 to 520x300: a HUD).
    fn hud(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx);
}

/// Stands in for a look left out of a build.
pub struct Blank;

impl Look for Blank {
    fn full(&mut self, _: &mut Ui, _: Rect, _: &mut Cx) {}
    fn hud(&mut self, _: &mut Ui, _: Rect, _: &mut Cx) {}
}

/// What a look draws from and reports to.
pub struct Cx<'a> {
    pub story: &'a Story,
    opts: &'a Opts,
    defs: &'static [OptDef],
    /// Seconds of life: it runs while the agent works and stands still when nothing happens, so
    /// anything that sways, turns or blinks by it costs nothing at rest. Starts at 0.
    pub flow: f64,
    /// Seconds since the last frame (at most 0.1).
    pub dt: f32,
    /// egui's clock, seconds. Prefer the ages in the story and `flow`.
    pub time: f64,
    /// Nothing may move (Still, or the system asks for reduced motion). Ages in the story then
    /// read as long ago, so most code needs no special case.
    pub still: bool,
    /// The picture jumped (first frame, another task, dragging the timeline): put things where
    /// they belong instead of moving them there.
    pub jump: bool,
    /// Multiply the size of small text (labels, code) by this.
    pub small: f32,
    /// Show the key that explains the picture.
    pub legend: bool,
    /// The graphics device (`None` in a test without one: draw without custom shaders).
    pub gpu: Option<&'a RenderState>,
    /// 0..=1; below 1 for a see-through HUD background.
    pub opacity: f32,
    /// Looking back is playing.
    pub playing: bool,
    out: &'a mut HostOutput,
}

impl Cx<'_> {
    /// Asks for another frame.
    pub fn frame(&mut self, pace: Pace) {
        self.frame_in(0.0, pace);
    }

    /// Asks for a frame in `secs` seconds (and no sooner than `pace` allows).
    pub fn frame_in(&mut self, secs: f32, pace: Pace) {
        self.out.want(secs, pace);
    }

    /// 0..=1 of a move that starts `delay` after something happened `age` seconds ago and lasts
    /// `dur`. Asks for the frames it needs. Feed it to an ease ([`crate::kit::ease`]).
    pub fn t01(&mut self, age: f32, delay: f32, dur: f32) -> f32 {
        if self.still || age >= delay + dur {
            return 1.0;
        }
        self.frame(Pace::Full);
        ((age - delay) / dur.max(1.0e-3)).clamp(0.0, 1.0)
    }

    /// Something the user asked for.
    pub fn act(&mut self, a: LookAction) {
        self.out.actions.push(a);
    }

    /// The user put the timeline at `pos` (0..=1).
    pub fn scrub(&mut self, pos: f32) {
        self.act(if pos >= 0.995 {
            LookAction::GoLive
        } else {
            LookAction::Seek(self.story.axis.at(pos))
        });
    }

    /// The user picked step `i` of [`Story::steps`]: go back to the end of it.
    pub fn seek_step(&mut self, i: usize) {
        if let Some(s) = self.story.steps.get(i) {
            let last = i + 1 == self.story.steps.len() && !self.story.replay;
            self.act(if last {
                LookAction::GoLive
            } else {
                LookAction::Seek(s.end_ms.unwrap_or(s.start_ms))
            });
        }
    }

    /// The id a choice is set to.
    pub fn choice(&self, key: &str) -> &'static str {
        self.opts.choice(self.defs, key)
    }
    /// Whether a toggle is on.
    pub fn on(&self, key: &str) -> bool {
        self.opts.on(self.defs, key)
    }
    /// A range's number.
    pub fn num(&self, key: &str) -> f32 {
        self.opts.num(self.defs, key)
    }
    /// A colour the user may have changed.
    pub fn colour(&self, key: &str, own: egui::Color32) -> egui::Color32 {
        self.opts.colour(key, own)
    }
    /// All options at once, to notice a change that needs art baked again.
    pub fn opts(&self) -> &Opts {
        self.opts
    }
}

/// What the app gives a look every frame.
pub struct HostInput<'a> {
    pub live: &'a Model,
    /// The session at the moment on show (`live` when not looking back).
    pub shown: &'a Model,
    pub session: &'a SessionKey,
    pub opts: &'a Opts,
    /// The moment on show, Unix ms.
    pub now_ms: u64,
    /// egui's clock, seconds.
    pub time: f64,
    /// Looking back; `Some(true)` while it plays.
    pub replay: Option<bool>,
    pub reduce_motion: bool,
    pub gpu: Option<&'a RenderState>,
    pub opacity: f32,
    /// Draw the small form.
    pub hud: bool,
}

/// What a look asks for.
#[derive(Debug, Default)]
pub struct HostOutput {
    pub actions: Vec<LookAction>,
    /// When the next frame is needed; `None`: not until something happens.
    pub next: Option<(Duration, Pace)>,
}

impl HostOutput {
    fn want(&mut self, secs: f32, pace: Pace) {
        let at = Duration::from_secs_f32(secs.clamp(0.0, 3600.0)).max(pace.period());
        if self.next.is_none_or(|(n, _)| at < n) {
            self.next = Some((at, pace));
        }
    }
}

/// When something was first seen on screen, and when it was first seen to have ended.
#[derive(Clone, Copy)]
struct Seen {
    on: f64,
    off: Option<f64>,
}

#[derive(Clone, PartialEq)]
struct BuildKey {
    live: (u64, u64),
    shown: (u64, u64),
    session: String,
    scope: Scope,
    replay: bool,
    /// While busy the session's state also changes with time alone.
    slot: u64,
}

/// Runs one look on one view of the app.
pub struct Host {
    id: LookId,
    look: Box<dyn Look>,
    story: Option<Story>,
    key: Option<BuildKey>,
    tests: TestCache,
    steps: HashMap<u64, Seen>,
    agents: HashMap<String, Seen>,
    code: HashMap<String, (u64, f64)>,
    term: Option<(u64, f64)>,
    /// What [`Story::now`] was and since when.
    now: Option<(NowKey, f64)>,
    mood: Option<(Mood, f64)>,
    task: Option<u64>,
    flow: f64,
    last_time: Option<f64>,
    revs: u64,
}

type NowKey = (Option<u64>, Kind, String, String, bool);

impl Host {
    pub fn new(id: LookId) -> Host {
        Host {
            id,
            look: id.make(),
            story: None,
            key: None,
            tests: TestCache::default(),
            steps: HashMap::new(),
            agents: HashMap::new(),
            code: HashMap::new(),
            term: None,
            now: None,
            mood: None,
            task: None,
            flow: 0.0,
            last_time: None,
            revs: 0,
        }
    }

    pub fn id(&self) -> LookId {
        self.id
    }

    /// The story on screen (after the first [`Host::ui`]).
    pub fn story(&self) -> Option<&Story> {
        self.story.as_ref()
    }

    /// Draws the look in `rect`. `None` when there is no such session (nothing is drawn).
    pub fn ui(&mut self, ui: &mut Ui, rect: Rect, input: &HostInput) -> Option<HostOutput> {
        let defs = self.id.options();
        let mut out = HostOutput::default();
        let dt = self
            .last_time
            .map_or(0.0, |l| (input.time - l).clamp(0.0, 0.1));
        self.last_time = Some(input.time);
        let motion = input.opts.choice(defs, "motion");
        let still = input.reduce_motion || motion == "still";
        let jump = self.refresh(input, still)?;
        self.tick(input, still, jump, &mut out);
        let story = self.story.as_ref()?;
        // Life runs only while the agent works, and only where the user wants it.
        let lively = !still && motion == "full" && story.mood == Mood::Working && !story.quiet;
        let replay_stands = input.replay == Some(false);
        if lively && !replay_stands {
            self.flow += dt;
            out.want(0.0, Pace::Calm);
        }
        if story.busy() && input.replay.is_none() {
            // The clock; once nothing was heard for long, it only counts minutes.
            out.want(if story.asleep { 60.0 } else { 1.0 }, Pace::Tick);
        }
        #[allow(clippy::cast_possible_truncation)]
        let mut cx = Cx {
            story,
            opts: input.opts,
            defs,
            flow: self.flow,
            dt: dt as f32,
            time: input.time,
            still,
            jump,
            small: match input.opts.choice(defs, "text") {
                "large" => 1.2,
                "small" => 0.9,
                _ => 1.0,
            },
            legend: input.opts.on(defs, "legend"),
            gpu: input.gpu,
            opacity: input.opacity,
            playing: input.replay == Some(true),
            out: &mut out,
        };
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.set_clip_rect(rect.intersect(ui.clip_rect()));
            if input.hud {
                self.look.hud(ui, rect, &mut cx);
            } else {
                self.look.full(ui, rect, &mut cx);
            }
        });
        Some(out)
    }

    /// Rebuilds the story when something changed. Returns whether the picture jumped.
    fn refresh(&mut self, input: &HostInput, still: bool) -> Option<bool> {
        let defs = self.id.options();
        let scope = match input.opts.choice(defs, "scope") {
            "chat" => Scope::Chat,
            _ => Scope::Task,
        };
        let busy = self.story.as_ref().is_none_or(Story::busy);
        let key = BuildKey {
            live: (input.live.first_seq(), input.live.last_seq()),
            shown: (input.shown.first_seq(), input.shown.last_seq()),
            session: input.session.as_str().to_owned(),
            scope,
            replay: input.replay.is_some(),
            slot: input.now_ms / if busy { 5_000 } else { 60_000 },
        };
        let mut jump = self.story.is_none();
        if self.key.as_ref() != Some(&key) {
            let src = Source {
                live: input.live,
                shown: input.shown,
                session: input.session,
                scope,
                now_ms: input.now_ms,
                replay: input.replay.is_some(),
            };
            let Some(mut story) = Story::build(&src, &mut self.tests) else {
                self.story = None;
                self.key = None;
                return None;
            };
            self.revs += 1;
            story.rev = self.revs;
            if let Some(old) = &self.key {
                jump |= old.session != key.session
                    || old.scope != key.scope
                    || old.replay != key.replay
                    // Dragging the timeline, or going back.
                    || (input.replay == Some(false) && old.shown != key.shown)
                    || key.shown.1 < old.shown.1;
            }
            let fresh = story
                .steps
                .iter()
                .filter(|s| !self.steps.contains_key(&s.seq))
                .count();
            // A new task is watched from its start; a pile of steps at once (the app was asleep,
            // a chat was just turned on) is not acted out one by one.
            jump |= fresh > 8;
            self.task = Some(story.task_id);
            self.key = Some(key);
            self.story = Some(story);
        }
        Some(jump || still)
    }

    /// Fills in the parts of the story that change with time.
    #[allow(clippy::too_many_lines)]
    fn tick(&mut self, input: &HostInput, still: bool, jump: bool, out: &mut HostOutput) {
        let t = input.time;
        let long_ago = t - f64::from(SETTLED) - 1.0;
        let Some(story) = &mut self.story else { return };
        story.now_ms = input.now_ms;
        #[allow(clippy::cast_possible_truncation)]
        let age = |at: f64| {
            if still {
                SETTLED
            } else {
                (t - at).max(0.0) as f32
            }
        };

        // Steps.
        for s in &mut story.steps {
            let seen = self.steps.entry(s.seq).or_insert_with(|| {
                #[allow(clippy::cast_precision_loss)]
                let real = input.now_ms.saturating_sub(s.start_ms) as f64 / 1000.0;
                Seen {
                    // A step that runs keeps its true age, but its arrival is over.
                    on: if !jump {
                        t
                    } else if s.end_ms.is_none() {
                        t - real.max(2.0)
                    } else {
                        long_ago
                    },
                    off: None,
                }
            });
            if s.end_ms.is_some() {
                if seen.off.is_none() {
                    seen.off = Some(if jump { long_ago } else { t });
                }
            } else {
                seen.off = None;
            }
            if jump && s.end_ms.is_some() {
                seen.on = seen.on.min(long_ago);
                seen.off = Some(long_ago);
            }
            s.on = age(seen.on);
            s.off = seen.off.map(age);
            s.active = false;
        }
        if self.steps.len() > story.steps.len() + 64 {
            let keep: std::collections::HashSet<u64> = story.steps.iter().map(|s| s.seq).collect();
            self.steps.retain(|k, _| keep.contains(k));
        }

        // Which step each agent is on: the one that runs, or the last one for a moment.
        // Lingering goes by the session's clock when the picture jumped or stands still.
        for f in &mut story.files {
            f.active = None;
        }
        let over = !matches!(story.mood, Mood::Working | Mood::Needs);
        let replay_stands = input.replay == Some(false);
        for a in &mut story.agents {
            let seen = self.agents.entry(a.id.clone()).or_insert(Seen {
                on: if jump { long_ago } else { t },
                off: None,
            });
            if a.end_ms.is_some() {
                if seen.off.is_none() || jump {
                    seen.off = Some(if jump { long_ago } else { t });
                }
            } else {
                seen.off = None;
            }
            if jump {
                seen.on = seen.on.min(long_ago);
            }
            a.on = age(seen.on);
            a.off = seen.off.map(age);
            let Some(i) = a.step else { continue };
            if over || (a.end_ms.is_some() && !a.id.is_empty()) {
                continue;
            }
            let s = &mut story.steps[i];
            let linger = if s.kind == Kind::Edit || s.failed() {
                LINGER_LONG_S
            } else {
                LINGER_S
            };
            #[allow(clippy::cast_precision_loss)]
            let since_end = s
                .end_ms
                .map(|e| input.now_ms.saturating_sub(e) as f32 / 1000.0);
            s.active = match since_end {
                None => true,
                Some(e) if e < linger => {
                    if !replay_stands {
                        out.want(linger - e + 0.02, Pace::Slow);
                    }
                    true
                }
                Some(_) => false,
            };
            if s.active
                && let Some(f) = s.file
            {
                story.files[f].active = Some(i);
            }
        }

        // Code types out from when it is first seen.
        for c in &mut story.codes {
            let seen = self
                .code
                .entry(c.path.clone())
                .and_modify(|e| {
                    if e.0 != c.rev {
                        *e = (c.rev, if jump { long_ago } else { t });
                    }
                })
                .or_insert((c.rev, if jump { long_ago } else { t }));
            if jump {
                seen.1 = long_ago;
            }
            c.typed = c.chars;
            if !still {
                #[allow(clippy::cast_precision_loss)]
                let total = c.chars as f64;
                let dur = (total / 70.0).clamp(0.6, 6.0);
                let at = (t - seen.1) / dur;
                if at < 1.0 {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let n = (total * at.max(0.0)) as usize;
                    c.typed = n.min(c.chars);
                    out.want(0.0, Pace::Full);
                }
            }
        }

        // Output runs out line by line.
        if let Some(term) = &mut story.term {
            let step = &story.steps[term.step];
            let key = step.seq * 2 + u64::from(!step.open());
            let seen = match self.term {
                Some((k, at)) if k == key && !jump => at,
                _ => {
                    let at = if jump { long_ago } else { t };
                    self.term = Some((key, at));
                    at
                }
            };
            term.shown = term.lines.len();
            if !still && !term.lines.is_empty() {
                #[allow(clippy::cast_precision_loss)]
                let n = term.lines.len() as f64;
                let at = (t - seen) / (n / 25.0).clamp(0.2, 1.2);
                if at < 1.0 {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let shown = (n * at.max(0.0)).ceil() as usize;
                    term.shown = shown.min(term.lines.len());
                    out.want(0.0, Pace::Full);
                }
            }
        }

        // The big words, and how things go.
        let mut now = story.pick_now();
        let key: NowKey = (
            now.step.map(|i| story.steps[i].seq),
            now.kind,
            now.verb.clone(),
            now.target.clone(),
            now.failed,
        );
        let since = match &self.now {
            Some((k, at)) if *k == key && !jump => *at,
            _ => {
                if jump {
                    long_ago
                } else {
                    t
                }
            }
        };
        self.now = Some((key, since));
        now.on = age(since);
        story.now = now;
        let since = match self.mood {
            Some((m, at)) if m == story.mood && !jump => at,
            _ => {
                if jump {
                    long_ago
                } else {
                    t
                }
            }
        };
        self.mood = Some((story.mood, since));
        story.mood_on = age(since);
        if let Some(n) = &mut story.needs {
            n.on = age(since);
        }
        if self.agents.len() > story.agents.len() + 32 {
            let keep: std::collections::HashSet<&str> =
                story.agents.iter().map(|a| a.id.as_str()).collect();
            self.agents.retain(|k, _| keep.contains(k.as_str()));
        }
        if self.code.len() > 64 {
            let keep: std::collections::HashSet<&str> =
                story.codes.iter().map(|c| c.path.as_str()).collect();
            self.code.retain(|k, _| keep.contains(k.as_str()));
        }
    }
}

/// A moment on show as a clock time from the start of the task, for labels.
pub fn clock_of(story: &Story) -> String {
    story::clock(story.elapsed_ms())
}
