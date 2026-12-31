//! Which stations a story has: steps, some of them folded into one stop, where helpers leave and
//! come back, and which stops lie on the way round from a failure to its fix.

use crate::story::{Kind, Mood, Scope, Step, Story, clock};

/// Stops between a failed command and its fix for which the line still makes a loop.
pub const LOOP_MAX: usize = 8;

/// A station.
#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub agent: usize,
    pub kind: Kind,
    /// Indices into [`Story::steps`]. Empty: where helpers come back.
    pub steps: Vec<usize>,
    /// It failed (and, when `fixed`, worked later on the same spot).
    pub failed: bool,
    pub fixed: bool,
    /// It failed and nothing runs there: the train stands past it, so its cross can be seen.
    pub shut: bool,
    /// Its name, and a few words on what came of it.
    pub name: String,
    pub note: String,
    /// 2: always worth a name, 1: usually, 0: only when there is room.
    pub weight: u8,
}

impl Stop {
    pub fn merge(&self) -> bool {
        self.steps.is_empty()
    }
}

/// A helper's line: it leaves at one stop and comes back at another.
#[derive(Clone, Debug, PartialEq)]
pub struct Branch {
    pub agent: usize,
    pub from: usize,
    pub to: Option<usize>,
}

/// The way round from a failed command to the same command working.
#[derive(Clone, Debug, PartialEq)]
pub struct Detour {
    pub at: usize,
    pub inner: Vec<usize>,
    /// It worked, on the same spot.
    pub closed: bool,
    /// The task ended and it never did.
    pub given_up: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// In order of time.
    pub stops: Vec<Stop>,
    pub branches: Vec<Branch>,
    pub detours: Vec<Detour>,
    /// Stretches of the main line ridden to fix a failure without room for a loop: from one stop
    /// to another.
    pub fixing: Vec<(usize, usize)>,
    /// The stop of each step.
    pub of_step: Vec<usize>,
}

/// How much is folded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fold {
    /// Every step has its station.
    None,
    /// Small steps of one kind in a row share one.
    Same,
    /// Everything read or looked up in a row shares one, and what was only said has none.
    All,
}

fn small(k: Kind) -> bool {
    matches!(k, Kind::Read | Kind::Search | Kind::Web)
}

fn joins(story: &Story, a: &Stop, s: &Step, fold: Fold) -> bool {
    let Some(p) = a.steps.last().and_then(|i| story.steps.get(*i)) else {
        return false;
    };
    if a.failed || s.failed() {
        return false;
    }
    match (a.kind, s.kind) {
        (Kind::Spawn, Kind::Spawn) => true,
        _ if fold == Fold::None => false,
        (Kind::Edit, Kind::Edit) => fold == Fold::All || (p.file.is_some() && p.file == s.file),
        (Kind::Tool, Kind::Tool) => p.target == s.target,
        (Kind::Run, Kind::Run) => {
            fold == Fold::All && p.tests.is_none() && s.tests.is_none() && !p.open() && !s.open()
        }
        (Kind::Think, Kind::Think) => true,
        (a, b) if a == b => small(a),
        (a, b) => fold == Fold::All && small(a) && small(b),
    }
}

/// Reads the stations off a story.
pub fn plan(story: &Story, fold: Fold) -> Plan {
    let mut p = Plan::default();
    let agents = story.agents.len();
    if agents == 0 {
        return p;
    }
    // Where each agent's latest stop is; `None` for the main one after a helper came back, so
    // nothing is folded across that.
    let mut last: Vec<Option<usize>> = vec![None; agents];
    let mut branch: Vec<Option<usize>> = vec![None; agents];
    let mut back: Vec<(u64, usize)> = story
        .helpers()
        .filter_map(|(i, a)| Some((a.end_ms?, i)))
        .filter(|(e, _)| !(story.mood == Mood::Stopped && Some(*e) == story.end_ms))
        .collect();
    back.sort_unstable();
    let mut back = back.into_iter().peekable();
    let closing = story.steps.iter().rposition(|s| s.kind == Kind::Reply);

    for (i, s) in story.steps.iter().enumerate() {
        let agent = s.agent.min(agents - 1);
        while let Some((_, a)) = back.next_if(|(e, _)| *e <= s.start_ms || closing == Some(i)) {
            rejoin(&mut p, &mut last, &mut branch, a);
        }
        if agent != 0 && branch[agent].is_none() {
            // A helper nobody was seen to start sets off from the latest main stop.
            leave(&mut p, &mut branch, agent, None);
        }
        let chat = s.kind == Kind::Think && fold == Fold::All;
        let current = story.agents.get(agent).is_some_and(|a| a.step == Some(i));
        if chat && !current && last[agent].is_some() {
            p.of_step.push(last[agent].unwrap_or(0));
            continue;
        }
        let at = match last[agent] {
            Some(l) if joins(story, &p.stops[l], s, fold) => {
                let kind = p.stops[l].kind;
                p.stops[l].steps.push(i);
                if kind != s.kind {
                    p.stops[l].kind = Kind::Read;
                }
                l
            }
            _ => {
                p.stops.push(Stop {
                    agent,
                    kind: s.kind,
                    steps: vec![i],
                    failed: s.failed(),
                    fixed: false,
                    shut: false,
                    name: String::new(),
                    note: String::new(),
                    weight: 1,
                });
                p.stops.len() - 1
            }
        };
        last[agent] = Some(at);
        p.of_step.push(at);
        if let Some(h) = s.spawned.filter(|h| *h > 0 && *h < agents) {
            leave(&mut p, &mut branch, h, Some(at));
        }
    }
    // Helpers that came but did nothing yet.
    for (i, _) in story.helpers() {
        if branch[i].is_none() && !p.stops.is_empty() {
            leave(&mut p, &mut branch, i, None);
        }
    }
    for (_, a) in back {
        rejoin(&mut p, &mut last, &mut branch, a);
    }
    detours(story, &mut p);
    for s in &mut p.stops {
        let runs = s.steps.last().and_then(|i| story.steps.get(*i));
        s.shut = s.failed && !s.fixed && !runs.is_some_and(Step::open);
        name(story, s);
    }
    p
}

fn leave(p: &mut Plan, branch: &mut [Option<usize>], agent: usize, at: Option<usize>) {
    if branch[agent].is_some() {
        return;
    }
    let from = at.or_else(|| p.stops.iter().rposition(|s| s.agent == 0 && !s.merge()));
    let Some(from) = from else { return };
    branch[agent] = Some(p.branches.len());
    p.branches.push(Branch {
        agent,
        from,
        to: None,
    });
}

fn rejoin(p: &mut Plan, last: &mut [Option<usize>], branch: &mut [Option<usize>], agent: usize) {
    let Some(b) = branch[agent] else { return };
    if p.branches[b].to.is_some() {
        return;
    }
    // Two that come back one after the other share the stop.
    let at = match p.stops.iter().rposition(|s| s.agent == 0) {
        Some(l) if p.stops[l].merge() => l,
        _ => {
            p.stops.push(Stop {
                agent: 0,
                kind: Kind::Spawn,
                steps: Vec::new(),
                failed: false,
                fixed: false,
                shut: false,
                name: String::new(),
                note: String::new(),
                weight: 0,
            });
            p.stops.len() - 1
        }
    };
    p.branches[b].to = Some(at);
    last[0] = None;
}

fn command<'a>(story: &'a Story, s: &Stop) -> Option<&'a str> {
    if s.kind != Kind::Run {
        return None;
    }
    s.steps
        .last()
        .and_then(|i| story.steps.get(*i))
        .map(|s| s.full.as_str())
}

/// Finds the failed commands that worked later, and makes both one station.
fn detours(story: &Story, p: &mut Plan) {
    let mut gone = vec![false; p.stops.len()];
    let mut i = 0;
    while i < p.stops.len() {
        let s = &p.stops[i];
        let Some(cmd) = command(story, s).filter(|_| s.failed && s.agent == 0) else {
            i += 1;
            continue;
        };
        let worked = (i + 1..p.stops.len()).find(|j| {
            let q = &p.stops[*j];
            q.agent == 0
                && command(story, q) == Some(cmd)
                && q.steps
                    .last()
                    .and_then(|k| story.steps.get(*k))
                    .is_some_and(|s| s.ok == Some(true))
        });
        let running = || {
            let j = p.stops.len() - 1;
            let q = &p.stops[j];
            (j > i
                && command(story, q) == Some(cmd)
                && q.steps
                    .last()
                    .and_then(|k| story.steps.get(*k))
                    .is_some_and(Step::open))
            .then_some(j)
        };
        let end = worked.or_else(running);
        let until = end.unwrap_or(p.stops.len());
        let inner: Vec<usize> = (i + 1..until).filter(|j| p.stops[*j].agent == 0).collect();
        let quiet = inner
            .iter()
            .all(|j| !p.stops[*j].merge() && p.stops[*j].kind != Kind::Spawn)
            && p.branches
                .iter()
                .all(|b| b.from >= until || b.to.is_some_and(|t| t < i))
            && p.stops[i + 1..until].iter().all(|s| s.agent == 0);
        if inner.len() > LOOP_MAX || !quiet || (inner.is_empty() && end.is_some()) {
            if let Some(j) = worked {
                p.fixing.push((i, j));
                i = j;
            } else {
                i += 1;
            }
            continue;
        }
        if let Some(j) = end {
            let steps = std::mem::take(&mut p.stops[j].steps);
            gone[j] = true;
            for s in &steps {
                p.of_step[*s] = i;
            }
            p.stops[i].steps.extend(steps);
            p.stops[i].fixed = worked.is_some();
        }
        p.detours.push(Detour {
            at: i,
            inner,
            closed: end.is_some(),
            given_up: end.is_none() && !story.busy(),
        });
        i = until.max(i + 1);
    }
    if !gone.iter().any(|g| *g) {
        return;
    }
    // Close the gaps.
    let mut to = Vec::with_capacity(gone.len());
    let mut n = 0;
    for g in &gone {
        to.push(n);
        n += usize::from(!g);
    }
    let mut k = 0;
    p.stops.retain(|_| {
        k += 1;
        !gone[k - 1]
    });
    for b in &mut p.branches {
        b.from = to[b.from];
        b.to = b.to.map(|t| to[t]);
    }
    for d in &mut p.detours {
        d.at = to[d.at];
        for i in &mut d.inner {
            *i = to[*i];
        }
    }
    for f in &mut p.fixing {
        *f = (to[f.0], to[f.1]);
    }
    for s in &mut p.of_step {
        *s = to[*s];
    }
}

/// `text` with at most `n` letters, cut in the middle so a file keeps its ending.
pub fn shorten(text: &str, n: usize) -> String {
    let all: Vec<char> = text.chars().collect();
    if all.len() <= n || n < 4 {
        return text.to_owned();
    }
    let words = text.contains(' ');
    let tail = if words { 0 } else { (n / 3).max(1) };
    let head: String = all[..n - 1 - tail].iter().collect();
    let end: String = all[all.len() - tail..].iter().collect();
    // No dots beside the dots that say something is left out.
    let dots = |c: char| c == '.' || c == ' ';
    format!(
        "{}\u{2026}{}",
        head.trim_end_matches(dots),
        end.trim_start_matches(dots)
    )
}

/// Lines added and removed; a count of zero is left out.
pub fn plus_minus(add: u32, del: u32) -> String {
    match (add, del) {
        (0, 0) => String::new(),
        (a, 0) => format!("+{a}"),
        (0, d) => format!("\u{2212}{d}"),
        (a, d) => format!("+{a} \u{2212}{d}"),
    }
}

/// The words at a station.
fn name(story: &Story, s: &mut Stop) {
    let steps: Vec<&Step> = s.steps.iter().filter_map(|i| story.steps.get(*i)).collect();
    let (Some(first), Some(last)) = (steps.first(), steps.last()) else {
        return;
    };
    let n = steps.len();
    let mut files: Vec<usize> = steps.iter().filter_map(|s| s.file).collect();
    files.sort_unstable();
    files.dedup();
    let one = |s: &Step| shorten(&s.target, 34);
    let waits = story
        .needs
        .as_ref()
        .and_then(|n| n.step)
        .is_some_and(|i| s.steps.contains(&i));
    let ran = |s: &Step| match s.open() {
        true if waits => "waiting for you".to_owned(),
        true => "running".to_owned(),
        false => s.result.clone(),
    };
    let looks = |s: &Step, now: &str, then: &str| {
        if s.open() && story.busy() { now } else { then }.to_owned()
    };
    (s.name, s.note, s.weight) = match s.kind {
        Kind::Prompt if story.scope == Scope::Chat => {
            (shorten(&first.target, 26), String::new(), 2)
        }
        Kind::Prompt => (format!("You asked {}", story.main_name()), String::new(), 2),
        Kind::Think => (one(last), String::new(), 0),
        _ if s.failed => {
            let mut note = first.result.clone();
            if s.fixed {
                note = format!(
                    "{note}, then {}",
                    if last.tests.is_some() {
                        &last.result
                    } else {
                        "ok"
                    }
                );
            } else if n > 1 {
                note.push_str(", running again");
            }
            (one(first), note, 2)
        }
        Kind::Read | Kind::Search | Kind::Web if n > 1 => {
            let all = |k: Kind| steps.iter().all(|s| s.kind == k);
            if all(Kind::Read) && files.len() == 1 {
                (one(first), format!("read {n} times"), 1)
            } else if all(Kind::Read) {
                (
                    format!("{} files read", files.len().max(2)),
                    String::new(),
                    1,
                )
            } else if all(Kind::Search) {
                (format!("{n} searches"), String::new(), 1)
            } else if all(Kind::Web) {
                (format!("{n} pages read"), String::new(), 1)
            } else {
                (format!("{n} look-ups"), String::new(), 1)
            }
        }
        Kind::Read | Kind::Web => (one(first), looks(first, "reading", "read"), 1),
        Kind::Search => (one(first), looks(first, "searching", &first.result), 1),
        Kind::Spawn => {
            let helpers: Vec<&str> = steps
                .iter()
                .filter_map(|s| story.agents.get(s.spawned?))
                .map(|a| a.name.as_str())
                .collect();
            match helpers[..] {
                [h] if n == 1 => (format!("{} starts", shorten(h, 20)), String::new(), 2),
                _ if n == 1 => ("Helper starts".to_owned(), String::new(), 2),
                _ => ("Helpers start".to_owned(), String::new(), 2),
            }
        }
        Kind::Edit => {
            let (add, del) = steps
                .iter()
                .fold((0, 0), |(a, d), s| (a + s.add, d + s.del));
            let what = if files.len() > 1 {
                format!("{} files edited", files.len())
            } else {
                one(last)
            };
            (what, plus_minus(add, del), 2)
        }
        Kind::Run if n > 1 => (format!("{n} commands"), String::new(), 1),
        Kind::Run => (one(first), ran(first), 2),
        Kind::Tool if n > 1 => (one(first), format!("{n} times"), 1),
        Kind::Tool => (one(first), first.result.clone(), 1),
        Kind::Reply => {
            let word = match story.mood {
                Mood::Stopped => "Stopped",
                Mood::Failed => "Failed",
                _ => "Finished",
            };
            (word.to_owned(), clock(story.elapsed_ms()), 2)
        }
    };
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::demo::{self, Scene};
    use crate::story::{Source, TestCache};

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

    #[test]
    fn the_fix_is_a_loop_back_to_the_failed_station() {
        let p = plan(&story(Scene::Harbor, 35.0, Scope::Task), Fold::None);
        assert_eq!(p.detours.len(), 1);
        assert!(!p.detours[0].closed);
        let p = plan(&story(Scene::Harbor, 62.0, Scope::Task), Fold::None);
        let d = &p.detours[0];
        assert!(d.closed && d.inner.len() == 3, "{d:?}");
        let s = &p.stops[d.at];
        assert!(s.failed && s.fixed);
        assert_eq!(
            (s.name.as_str(), s.note.as_str()),
            ("npm test", "1 failed, then 42 passed")
        );
        assert_eq!(p.of_step.len(), 20);
        assert_eq!(p.branches.len(), 2);
        assert_eq!(
            p.branches[0].to, p.branches[1].to,
            "they come back together"
        );
        assert!(p.branches[0].to.is_some());
        assert_eq!(p.stops.last().unwrap().name, "Finished");
    }

    #[test]
    fn small_steps_fold_and_every_step_has_a_stop() {
        for scene in Scene::ALL {
            for t in [1.0, 5.0, 20.0, 60.0, 300.0, 1100.0] {
                for scope in [Scope::Task, Scope::Chat] {
                    let s = story(scene, t, scope);
                    let mut before = usize::MAX;
                    for fold in [Fold::None, Fold::Same, Fold::All] {
                        let p = plan(&s, fold);
                        assert_eq!(p.of_step.len(), s.steps.len());
                        assert!(p.of_step.iter().all(|i| *i < p.stops.len()));
                        assert!(p.stops.len() <= before);
                        before = p.stops.len();
                        for b in &p.branches {
                            assert!(
                                b.from < p.stops.len()
                                    && b.to.is_none_or(|t| t < p.stops.len() && t > b.from)
                            );
                        }
                    }
                }
            }
        }
        let s = story(Scene::Long, 300.0, Scope::Task);
        assert!(plan(&s, Fold::All).stops.len() * 3 < plan(&s, Fold::None).stops.len() * 2);
    }

    #[test]
    fn long_names_keep_their_ending() {
        assert_eq!(
            shorten("ThemePreferenceSynchronisationProvider.test.tsx", 20),
            "ThemePreferen\u{2026}st.tsx".to_owned()
        );
        assert_eq!(shorten("theme.ts", 20), "theme.ts");
    }

    #[test]
    fn counts_of_zero_are_left_out() {
        assert_eq!(plus_minus(12, 0), "+12");
        assert_eq!(plus_minus(0, 3), "\u{2212}3");
        assert_eq!(plus_minus(7, 2), "+7 \u{2212}2");
        assert_eq!(plus_minus(0, 0), "");
    }

    #[test]
    fn a_name_cut_in_the_middle_has_no_dots_too_many() {
        for n in 4..20 {
            let t = shorten("settings.test.tsx", n);
            assert!(!t.contains(".\u{2026}") && !t.contains("\u{2026}."), "{t}");
        }
    }

    #[test]
    fn the_train_stands_past_a_failure_and_a_task_that_ended_is_not_being_fixed() {
        let p = plan(&story(Scene::Failed, 22.0, Scope::Task), Fold::None);
        let s = p.stops.iter().find(|s| s.failed).unwrap();
        assert!(s.shut && !s.fixed);
        assert!(p.detours.iter().all(|d| d.closed || d.given_up));
        let p = plan(&story(Scene::Harbor, 35.0, Scope::Task), Fold::None);
        assert!(p.detours.iter().all(|d| !d.given_up));
    }
}
