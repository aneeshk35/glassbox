//! The card in the cabinet: the code, the output or the words that matter now, with a few plain
//! facts around them so it is never an empty sheet.

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Align2, Color32, Mesh, Painter, Rect, Shape, Ui, pos2, vec2};

use super::Tank;
use super::draw::{
    self, BOLD, MONO_BOLD, TEXT, Theme, WHITE, diff, lay, plate, put_plate, words, words_fit,
};
use super::full::{Plan, helper_name, step_words};
use crate::host::Cx;
use crate::kit::{self, Face, Ink, Path, blend, code, fade, rgb, text};
use crate::story::{self, Kind, Mood, Step, Story};

/// Pieces of one line, each with its own face and colour.
type Parts = Vec<(String, Face, Color32)>;

/// One thing worth knowing: "Took" "1.8 s".
#[derive(Clone, Debug, PartialEq)]
pub struct Fact {
    pub label: String,
    pub parts: Parts,
}

impl Fact {
    fn new(label: &str, s: impl Into<String>, t: &Theme) -> Fact {
        Fact {
            label: label.to_owned(),
            parts: vec![(s.into(), TEXT, t.ink)],
        }
    }
    fn code(label: &str, s: impl Into<String>, t: &Theme) -> Fact {
        Fact {
            label: label.to_owned(),
            parts: vec![(s.into(), MONO_BOLD, t.ink)],
        }
    }
}

fn job(p: &Painter, parts: &Parts, size: f32, max: f32, rows: usize) -> Arc<egui::Galley> {
    let mut job = LayoutJob {
        wrap: TextWrapping {
            max_width: max.max(1.0),
            max_rows: rows.max(1),
            break_anywhere: false,
            overflow_character: Some('\u{2026}'),
        },
        ..LayoutJob::default()
    };
    let size = (size * 2.0).round() / 2.0;
    let high = (size * LEAD).round();
    for (s, face, color) in parts {
        // The code's letters are small for their size.
        let size = if *face == MONO_BOLD {
            size * 1.04
        } else {
            size
        };
        job.append(
            s,
            0.0,
            TextFormat {
                font_id: face.id(size),
                color: *color,
                line_height: Some(high),
                ..TextFormat::default()
            },
        );
    }
    p.layout_job(job)
}

const LEAD: f32 = 1.46;

/// Writes `facts` down `r`, one row each; what is left over lets long ones go on.
fn list(p: &Painter, r: Rect, size: f32, facts: &[Fact], t: &Theme) {
    let row = (size * LEAD).round();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fit = (r.height() / row + 0.12).floor().max(0.0) as usize;
    let n = facts.len().min(fit);
    let mut spare = fit - n;
    let gap = facts
        .iter()
        .take(n)
        .map(|f| text::width(p, &f.label, TEXT, size))
        .fold(0.0, f32::max)
        .min(r.width() * 0.4)
        + size * 0.9;
    let mut y = r.top();
    for f in &facts[..n] {
        let label = vec![(f.label.clone(), TEXT, t.soft)];
        p.galley(pos2(r.left(), y), job(p, &label, size, gap, 1), t.soft);
        let g = job(p, &f.parts, size, r.width() - gap, 1 + spare);
        spare -= (g.rows.len().max(1) - 1).min(spare);
        let h = g.size().y;
        p.galley(pos2(r.left() + gap, y), g, t.ink);
        y += h.max(row);
    }
}

/// A length of time in few letters: "1.8 s", "12 s", "2:05".
fn span(ms: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    match ms {
        0..10_000 => format!("{:.1} s", ms as f32 / 1000.0),
        10_000..60_000 => format!("{} s", ms / 1000),
        _ => story::clock(ms),
    }
}

/// The same for a clock that runs: whole seconds only.
fn ticks(ms: u64) -> String {
    if ms < 60_000 {
        format!("{} s", ms / 1000)
    } else {
        story::clock(ms)
    }
}

/// How long nothing was heard of the session.
pub fn silent_ms(story: &Story) -> u64 {
    let last = story
        .steps
        .iter()
        .map(|s| s.end_ms.unwrap_or(s.start_ms))
        .max()
        .unwrap_or(story.start_ms);
    story.now_ms.saturating_sub(last)
}

/// What a step was, once it is over: "Edited theme.ts".
fn did(s: &Step, story: &Story) -> String {
    let verb = match s.kind {
        Kind::Read | Kind::Web => "Read",
        Kind::Search => "Searched for",
        Kind::Spawn => "Started",
        Kind::Edit => "Edited",
        Kind::Run => "Ran",
        Kind::Tool => "Used",
        Kind::Prompt | Kind::Think | Kind::Reply => "",
    };
    format!("{verb} {}", step_words(s, story)).trim().to_owned()
}

fn changed(story: &Story, t: &Theme) -> Parts {
    let tot = &story.totals;
    if tot.files == 0 {
        return vec![("nothing yet".to_owned(), TEXT, t.ink)];
    }
    let mut v = vec![(count(tot.files, "file"), TEXT, t.ink)];
    v.extend(plus_minus(tot.add, tot.del, t));
    v
}

/// "  +18 −4"; a zero is left out.
fn plus_minus(add: u32, del: u32, t: &Theme) -> Parts {
    let mut v = Vec::new();
    if add > 0 {
        v.push((format!("  +{add}"), BOLD, t.good));
    }
    if del > 0 {
        let gap = if add > 0 { " " } else { "  " };
        v.push((format!("{gap}\u{2212}{del}"), BOLD, t.bad));
    }
    v
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn tests(story: &Story, t: &Theme) -> Option<Fact> {
    let k = story.totals.tests?;
    let part = if k.failed > 0 {
        (format!("{} failed", k.failed), BOLD, t.bad)
    } else {
        (format!("{} passed", k.passed), BOLD, t.good)
    };
    Some(Fact {
        label: "Last test".to_owned(),
        parts: vec![part],
    })
}

/// The last thing the main agent said, unless `but` is that.
fn said(story: &Story, but: Option<&Step>, t: &Theme) -> Option<Fact> {
    let s = story
        .steps
        .iter()
        .rev()
        .find(|s| s.kind == Kind::Think && s.agent == 0 && s.id.starts_with("say:"))?;
    if but.is_some_and(|b| b.seq == s.seq) || s.full.is_empty() {
        return None;
    }
    let who = format!("{} said", story::clip(story.main_name(), 14));
    Some(Fact::new(&who, story::one_line(&s.full), t))
}

/// The last work of `agent` before step `but`.
fn before(story: &Story, agent: usize, but: Option<&Step>, t: &Theme) -> Option<Fact> {
    let s = story.steps.iter().rev().find(|s| {
        s.agent == agent && s.kind.is_work() && !s.open() && but.is_none_or(|b| s.seq < b.seq)
    })?;
    let mut parts = vec![(did(s, story), TEXT, t.ink)];
    if s.kind == Kind::Edit {
        parts.extend(plus_minus(s.add, s.del, t));
    } else if s.failed() {
        parts.push((format!("  {}", story::clip(&s.result, 24)), BOLD, t.bad));
    } else if s.tests.is_some() {
        parts.push((format!("  {}", s.result), BOLD, t.good));
    }
    Some(Fact {
        label: "Before this".to_owned(),
        parts,
    })
}

/// What is known of step `s` itself.
fn about(story: &Story, s: &Step, t: &Theme) -> Vec<Fact> {
    let mut v = Vec::new();
    if !matches!(s.kind, Kind::Prompt | Kind::Think | Kind::Reply) {
        if s.open() {
            v.push(Fact::new("So far", ticks(s.took_ms(story.now_ms)), t));
        } else {
            v.push(Fact::new("Took", span(s.took_ms(story.now_ms)), t));
        }
    }
    if s.kind == Kind::Prompt {
        // Nothing else has come yet: it is at work on the answer.
        let since = story.now_ms.saturating_sub(s.end_ms.unwrap_or(s.start_ms));
        v.push(Fact::new("Thinking", format!("for {}", ticks(since)), t));
    } else if let Some(e) = s.end_ms
        && !s.active
        && story.mood == Mood::Working
    {
        v.push(Fact::new(
            "Ended",
            format!("{} ago", ticks(story.now_ms.saturating_sub(e))),
            t,
        ));
    }
    if let Some(f) = s.file.and_then(|f| story.files.get(f)) {
        if f.add + f.del > 0 {
            let mut parts = plus_minus(f.add, f.del, t);
            if let Some(p) = parts.first_mut() {
                p.0 = p.0.trim_start().to_owned();
            }
            v.push(Fact {
                label: "Changed".to_owned(),
                parts,
            });
        }
        if f.reads > 1 {
            v.push(Fact::new("Read", format!("{} times", f.reads), t));
        }
    }
    v
}

/// What went on around a step: the agent's words, its job, the other files.
fn around(story: &Story, shown: usize, s: &Step, t: &Theme) -> Vec<Fact> {
    let mut v = Vec::new();
    if shown == 0 {
        v.extend(said(story, Some(s), t));
    } else if let Some(a) = story.agents.get(shown)
        && !a.task.is_empty()
    {
        v.push(Fact::new("Its job", a.task.clone(), t));
    }
    let mut names: Vec<&str> = Vec::new();
    for o in story.steps.iter().rev() {
        if o.agent == shown
            && o.kind == Kind::Read
            && o.file != s.file
            && !o.target.is_empty()
            && !names.contains(&o.target.as_str())
        {
            names.push(&o.target);
        }
        if names.len() == 12 {
            break;
        }
    }
    if !names.is_empty() {
        v.push(Fact::new("Also read", names.join(", "), t));
    }
    v
}

/// What the user should know before answering.
fn waiting(story: &Story, t: &Theme) -> Vec<Fact> {
    let Some(n) = &story.needs else {
        return Vec::new();
    };
    let step = n.step.and_then(|i| story.steps.get(i));
    let mut v = Vec::new();
    if n.agent > 0
        && let Some(a) = story.agents.get(n.agent)
    {
        v.push(Fact::new("Who asks", helper_name(&a.name), t));
    }
    if !n.why.is_empty() {
        v.push(Fact::new("Reason", story::one_line(&n.why), t));
    }
    v.push(Fact::new(
        "Waiting",
        format!("for {}", ticks(story.now_ms.saturating_sub(n.since_ms))),
        t,
    ));
    v.extend(before(story, n.agent, step, t));
    v.extend(said(story, step, t));
    v.push(Fact {
        label: "Changed".to_owned(),
        parts: changed(story, t),
    });
    v.extend(tests(story, t));
    v
}

/// How the task ended.
fn ended(story: &Story, t: &Theme) -> Vec<Fact> {
    let mut v = Vec::new();
    let failed = story.now_step().filter(|s| s.failed());
    if story.mood == Mood::Failed
        && let Some(s) = failed
    {
        let what = if s.full.is_empty() {
            &s.target
        } else {
            &s.full
        };
        v.push(Fact::code("What failed", story::one_line(what), t));
        if let Some(x) = &story.term
            && story.steps.get(x.step).is_some_and(|o| o.seq == s.seq)
            && let Some(line) = x
                .lines
                .iter()
                .find(|l| code::verdict(l) == Some(false))
                .or_else(|| x.lines.iter().rev().find(|l| !l.trim().is_empty()))
        {
            v.push(Fact::code("It printed", line.trim(), t));
        }
    }
    v.push(Fact {
        label: "Changed".to_owned(),
        parts: if story.totals.files == 0 {
            vec![("no files".to_owned(), TEXT, t.ink)]
        } else {
            changed(story, t)
        },
    });
    v.extend(tests(story, t));
    let mut files: Vec<&story::File> = story.files.iter().filter(|f| f.edits > 0).collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.add + f.del));
    let mut parts: Parts = Vec::new();
    for (i, f) in files.iter().take(12).enumerate() {
        let gap = if i > 0 { "   " } else { "" };
        parts.push((format!("{gap}{}", f.name), TEXT, t.ink));
        parts.extend(
            plus_minus(f.add, f.del, t)
                .into_iter()
                .map(|(s, face, c)| (format!(" {}", s.trim_start()), face, c)),
        );
    }
    // One file needs no list: its name takes the place of the count.
    if files.len() == 1 && !parts.is_empty() {
        if let Some(c) = v.iter_mut().find(|f| f.label == "Changed") {
            c.parts = std::mem::take(&mut parts);
        }
    } else if !parts.is_empty() {
        v.push(Fact {
            label: "Files".to_owned(),
            parts,
        });
    }
    let helpers = story.agents.len().saturating_sub(1);
    let mut work = ticks(story.elapsed_ms());
    if story.totals.steps > 0 {
        work = format!("{} in {work}", count(story.totals.steps, "step"));
    }
    if helpers > 0 {
        work = format!("{work}, with {}", count(helpers, "helper"));
    }
    v.push(Fact::new("Work", work, t));
    v
}

/// The latest command, in the middle of its run or without a word printed.
fn command(story: &Story, x: &story::Term, shown: usize, t: &Theme) -> Vec<Fact> {
    let mut v = Vec::new();
    let Some(s) = story.steps.get(x.step) else {
        return v;
    };
    if x.lines.is_empty() {
        v.push(Fact::new(
            "Output",
            if x.open {
                "none yet"
            } else {
                "it printed nothing"
            },
            t,
        ));
    }
    v.extend(about(story, s, t));
    if !x.why.is_empty() {
        v.push(Fact::new("Reason", x.why.clone(), t));
    }
    let same = story
        .steps
        .iter()
        .rev()
        .find(|o| o.kind == Kind::Run && o.seq < s.seq && o.full == s.full && !o.open());
    if let Some(o) = same
        && !o.result.is_empty()
    {
        let c = if o.failed() || o.tests.is_some_and(|k| k.failed > 0) {
            t.bad
        } else {
            t.good
        };
        v.push(Fact {
            label: "Last time".to_owned(),
            parts: vec![(o.result.clone(), BOLD, c)],
        });
    }
    v.extend(before(story, shown, Some(s), t));
    if shown == 0 {
        v.extend(said(story, Some(s), t));
    }
    v
}

/// Which agents get a tab: the main one, the one on show, then the others while there is room.
pub fn tabs(helpers: &[usize], shown: usize, fits: impl Fn(&[usize]) -> bool) -> Vec<usize> {
    let mut out = vec![0];
    if helpers.contains(&shown) {
        out.push(shown);
    }
    for i in helpers {
        if out.contains(i) {
            continue;
        }
        out.push(*i);
        if !fits(&out) {
            out.pop();
            break;
        }
    }
    out.sort_unstable();
    out
}

/// The card's ground and the end of its title's room.
struct Sheet<'a> {
    p: &'a Painter,
    t: &'a Theme,
    u: f32,
    size: f32,
    big: f32,
    body: Rect,
    /// Where the title goes: left, middle, right end.
    head: (f32, f32, f32),
}

impl Sheet<'_> {
    fn title(&self, s: &str, max: f32) -> Rect {
        let (x, y, _) = self.head;
        words_fit(
            self.p,
            pos2(x, y),
            Align2::LEFT_CENTER,
            s,
            BOLD,
            self.size * 1.04,
            11.0,
            max,
            self.t.ink,
        )
    }

    /// A few big words with facts under them.
    fn say(&self, head: &str, big: &str, facts: &[Fact]) {
        self.title(head, self.head.2 - self.head.0 - 8.0);
        let inner = self.body.shrink2(vec2(4.0 * self.u, 2.0 * self.u));
        let row = (self.size * LEAD).round();
        let mut y = inner.top();
        if !big.is_empty() {
            // The facts keep room for three rows; the big words shrink before they are cut.
            #[allow(clippy::cast_precision_loss)]
            let keep = (row * facts.len().min(3) as f32).min(inner.height() * 0.55);
            let room = inner.height() - keep;
            let mut bs = self.big;
            let g = loop {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let rows = ((room / (bs * 1.26)) as usize).clamp(1, 7);
                let g = text::wrapped(self.p, big, BOLD, bs, 1.26, inner.width(), rows, self.t.ink);
                if !g.elided || bs <= self.size * 1.02 {
                    break g;
                }
                bs = (bs * 0.88).max(self.size);
            };
            let h = g.size().y;
            self.p.galley(pos2(inner.left(), y), g, self.t.ink);
            y += h + 5.0 * self.u;
        }
        list(
            self.p,
            Rect::from_min_max(pos2(inner.left(), y), inner.max),
            self.size,
            facts,
            self.t,
        );
    }
}

/// The card with code, output or words.
#[allow(clippy::too_many_lines)]
pub fn draw(tank: &mut Tank, ui: &mut Ui, p: &Painter, pl: &Plan, t: &Theme, cx: &mut Cx) {
    let story = cx.story;
    let (r, u) = (pl.card, pl.u);
    let size = pl.f(16.0);
    let head_h = size * 2.05;
    let head = ground(ui, p, r, head_h, u, t);

    // Tabs: one for each agent at work.
    let mut end = r.right() - 9.0 * u;
    let helpers: Vec<usize> = story
        .helpers()
        .filter(|(_, a)| !a.done())
        .map(|(i, _)| i)
        .collect();
    // A choice lasts as long as there is something to choose from.
    let gone = |id: &String| {
        helpers.is_empty()
            || (!id.is_empty() && !helpers.iter().any(|i| story.agents[*i].id == *id))
    };
    if tank.tab.as_ref().is_some_and(gone) {
        tank.tab = None;
    }
    let shown = match &tank.tab {
        Some(id) => story.agents.iter().position(|a| a.id == *id).unwrap_or(0),
        None => story.now.agent.min(story.agents.len().saturating_sub(1)),
    };
    if !helpers.is_empty() && !matches!(story.mood, Mood::Needs) {
        let ts = pl.f(14.0);
        let wide = |i: usize| {
            text::width(p, &story::clip(&story.agents[i].name, 14), BOLD, ts) + ts * 1.7 + 5.0 * u
        };
        let most = r.width() * 0.56;
        let list = tabs(&helpers, shown, |l| {
            l.iter().map(|i| wide(*i)).sum::<f32>() <= most
        });
        for i in list.into_iter().rev() {
            let w = wide(i) - 5.0 * u;
            let b = Rect::from_min_size(
                pos2(end - w, head.center().y - head_h * 0.38),
                vec2(w, head_h * 0.76),
            );
            end = b.left() - 5.0 * u;
            let on = i == shown;
            let name = &story.agents[i].name;
            let hit = kit::hit(ui, b, ("tab", i), &format!("Show what {name} works on"));
            let stops = if on {
                [(0.0, rgb(0x0014_6f9f)), (1.0, rgb(0x000a_5488))]
            } else if t.dark {
                [(0.0, rgb(0x003a_4f5d)), (1.0, rgb(0x0028_3843))]
            } else {
                [(0.0, WHITE), (1.0, blend(t.head[0], t.head[1], 0.4))]
            };
            put_plate(p, b, b.height() / 2.0, &stops);
            let mut ink = Ink::for_ui(ui);
            ink.stroke(
                &Path::rounded(b, b.height() / 2.0),
                1.0,
                if on { rgb(0x0008_4a76) } else { t.line },
            );
            ink.paint(p);
            let c = if on || t.dark { WHITE } else { t.ink };
            let g = text::galley(p, &story::clip(name, 14), BOLD, ts, c);
            lay(p, b.center(), Align2::CENTER_CENTER, g, c);
            if hit.clicked() {
                // A second press on the chosen one follows the work again.
                let id = &story.agents[i].id;
                tank.tab = (tank.tab.as_ref() != Some(id)).then(|| id.clone());
            }
        }
    }

    let s = Sheet {
        p,
        t,
        u,
        size,
        big: (23.0 * u).max(15.0) * pl.small.min(1.1),
        body: Rect::from_min_max(
            pos2(r.left() + 12.0 * u, head.bottom() + 7.0 * u),
            r.max - vec2(12.0 * u, 7.0 * u),
        ),
        head: (r.left() + 16.0 * u, head.center().y, end),
    };
    match story.mood {
        Mood::Needs => return s.say("Waiting for you", "", &waiting(story, t)),
        Mood::Done => {
            let words = if story.reply.is_empty() {
                &story.prompt
            } else {
                &story.reply
            };
            return s.say("Finished", &story::one_line(words), &ended(story, t));
        }
        Mood::Failed => {
            let words = if story.reply.is_empty() {
                "It ended with an error."
            } else {
                &story.reply
            };
            return s.say("Failed", &story::one_line(words), &ended(story, t));
        }
        Mood::Stopped => {
            let words = if story.reply.is_empty() {
                "You stopped it before it was done.".to_owned()
            } else {
                story::one_line(&story.reply)
            };
            let last = before(story, 0, None, t).map(|f| Fact {
                label: "Last step".to_owned(),
                ..f
            });
            let mut facts: Vec<Fact> = last.into_iter().collect();
            facts.extend(ended(story, t));
            return s.say("Stopped", &words, &facts);
        }
        Mood::Empty => {
            let facts = [
                Fact::new("Coral", "each file it reads or changes grows one", t),
                Fact::new("Chest", "opens while a command runs", t),
                Fact::new("Small fish", "one for each helper", t),
            ];
            return s.say(
                "Ready",
                "Ask for something and the tank comes to life.",
                &facts,
            );
        }
        Mood::Working => {}
    }
    work(story, shown, &s, pl, cx);
}

/// What an agent works on.
fn work(story: &Story, shown: usize, s: &Sheet, pl: &Plan, cx: &mut Cx) {
    let (p, t, u, size, body) = (s.p, s.t, s.u, s.size, s.body);
    let (hx, hy, end) = s.head;
    let mine = |s: &&Step| s.agent == shown;
    let cur = story.steps.iter().rev().find(mine);
    if let (Some(c), Some(f)) = (cur, &story.finds)
        && matches!(c.kind, Kind::Search | Kind::Web)
        && !f.items.is_empty()
        && story.steps.get(f.step).is_some_and(|s| s.agent == shown)
        && c.active
    {
        s.title(&count(f.items.len(), "result"), end - hx - 8.0);
        finds(p, body, size, u, f, c, t);
        return;
    }
    let last = story
        .steps
        .iter()
        .rev()
        .filter(mine)
        .find(|s| matches!(s.kind, Kind::Edit | Kind::Run))
        // Old output beside another tool at work would read as that tool's.
        .filter(|_| !cur.is_some_and(|c| c.kind == Kind::Tool && c.active));
    let term = story
        .term
        .as_ref()
        .filter(|x| story.steps.get(x.step).is_some_and(|s| s.agent == shown));
    match last {
        Some(l) if l.kind == Kind::Edit && story.code_of(shown).is_some() => {
            let Some(c) = story.code_of(shown) else {
                return;
            };
            let path = c
                .file
                .and_then(|f| story.files.get(f))
                .map_or(c.path.as_str(), |f| f.path.as_str());
            let d = diff(p, size, c.added, c.removed, t.good, t.bad);
            let max = end - hx - d.size().x - 24.0 * u;
            let b = s.title(&tail(p, path, size * 1.04, max), max);
            lay(
                p,
                pos2(b.right() + 12.0 * u, hy),
                Align2::LEFT_CENTER,
                d,
                t.ink,
            );
            washed(p, body, c, t, pl.f(16.0), cx);
        }
        Some(_) if term.is_some() => {
            let Some(x) = term else { return };
            let b = s.title("Output", end - hx - 8.0);
            let (w, c) = match (x.open, x.ok, x.tests) {
                (true, ..) => ("running".to_owned(), t.soft),
                (_, _, Some(k)) if k.failed > 0 => (format!("{} failed", k.failed), t.bad),
                (_, Some(false), _) => ("failed".to_owned(), t.bad),
                (_, _, Some(k)) => (format!("{} passed", k.passed), t.good),
                (_, Some(true), _) => ("done".to_owned(), t.good),
                _ => (String::new(), t.soft),
            };
            words(
                p,
                pos2(b.right() + 12.0 * u, hy),
                Align2::LEFT_CENTER,
                &w,
                BOLD,
                size * 0.94,
                c,
            );
            output(p, body, x, &command(story, x, shown, t), pl, t);
        }
        _ => {
            let Some(c) = cur else {
                let a = story.agents.get(shown);
                let job = a.map_or(String::new(), |a| a.task.clone());
                s.say(
                    "Starting",
                    if job.is_empty() { "No steps yet" } else { &job },
                    &[],
                );
                return;
            };
            let words_ = match c.kind {
                Kind::Spawn => c.spawned.and_then(|i| story.agents.get(i)).map_or_else(
                    || c.full.clone(),
                    |a| {
                        if a.task.is_empty() {
                            helper_name(&a.name)
                        } else {
                            format!("{}: {}", a.name, a.task)
                        }
                    },
                ),
                _ if c.full.is_empty() => c.target.clone(),
                _ => c.full.clone(),
            };
            let head = match c.kind {
                Kind::Prompt => "You asked",
                _ if c.open() || c.active => &c.verb,
                _ => "Last step",
            };
            let mut facts = about(story, c, t);
            facts.extend(around(story, shown, c, t));
            if !matches!(c.kind, Kind::Prompt | Kind::Read) {
                facts.extend(before(story, shown, Some(c), t));
            }
            s.say(head, &story::one_line(&words_), &facts);
        }
    }
}

/// The empty card and its head. Returns the head.
fn ground(ui: &Ui, p: &Painter, r: Rect, head_h: f32, u: f32, t: &Theme) -> Rect {
    draw::shadow(
        p,
        r,
        12.0 * u,
        4.0 * u,
        9.0 * u,
        Color32::from_black_alpha(90),
    );
    put_plate(p, r, 12.0 * u, &[(0.0, t.card), (1.0, t.card)]);
    let head = Rect::from_min_size(r.min, vec2(r.width(), head_h));
    let px = 1.0 / ui.pixels_per_point();
    let mut m = Mesh::default();
    let hr = 12.0 * u;
    plate(
        &mut m,
        head,
        [hr, hr, 0.0, 0.0],
        &[(0.0, t.head[0]), (1.0, t.head[1])],
        px,
    );
    let gloss = Rect::from_min_max(
        head.min + vec2(3.0, 2.0) * u,
        pos2(head.right() - 3.0 * u, head.top() + head_h * 0.52),
    );
    let shine = if t.dark { 0.10 } else { 0.75 };
    plate(
        &mut m,
        gloss,
        [hr * 0.8; 4],
        &[(0.0, fade(WHITE, shine)), (1.0, fade(WHITE, shine * 0.3))],
        px,
    );
    p.add(Shape::mesh(m));
    let mut ink = Ink::for_ui(ui);
    ink.stroke_flat(
        &Path::poly(&[head.left_bottom(), head.right_bottom()], false),
        1.0,
        t.line,
    );
    ink.stroke(&Path::rounded(r.shrink(0.5), hr), 1.0, fade(t.edge, 0.55));
    ink.paint(p);
    head
}

/// The code with a wash behind the changed lines that leaves the line numbers readable.
fn washed(p: &Painter, body: Rect, c: &story::Code, t: &Theme, size: f32, cx: &mut Cx) {
    let mut st = t.code(size);
    let wash = st.wash.take();
    let on = p.with_clip_rect(body.intersect(p.clip_rect()));
    let under = on.add(Shape::Noop);
    let spot = code::code(p, body, c, &st, cx);
    let Some(wash) = wash else { return };
    let row = (st.size * st.lead).max(4.0);
    let from = c.changed.0.max(spot.top);
    // Not under lines that are still to be typed.
    let to = (from..c.changed.1.min(spot.top + spot.rows))
        .take_while(|i| c.shown(*i).is_some())
        .last();
    if let Some(to) = to {
        #[allow(clippy::cast_precision_loss)]
        let y = |i: usize| body.top() + row * (i - spot.top) as f32;
        let r = Rect::from_min_max(pos2(body.left(), y(from)), pos2(body.right(), y(to + 1)));
        on.set(under, Shape::rect_filled(r, 0.0, wash));
    }
}

/// The command, what it printed, and what there is to say when that is little.
fn output(p: &Painter, body: Rect, x: &story::Term, facts: &[Fact], pl: &Plan, t: &Theme) {
    let u = pl.u;
    let st = t.term(pl.f(16.5));
    let row = st.size * st.lead;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = ((body.height() / row) as usize).max(1);
    let inner = Rect::from_min_max(pos2(body.left() + 6.0 * u, body.top()), body.max);
    // A long command may go on while the output leaves room.
    let spare = rows.saturating_sub(1 + x.lines.len().max(2)).min(3);
    let g = text::wrapped(
        p,
        &format!("$ {}", story::one_line(&x.cmd)),
        MONO_BOLD,
        st.size,
        st.lead,
        inner.width() - 4.0 * u,
        1 + spare,
        st.ink,
    );
    let h = g.size().y;
    p.galley(inner.min, g, st.ink);
    let rest = inner.with_min_y(inner.top() + h.max(row));
    let used = if x.lines.is_empty() || rest.height() < row * 0.8 {
        0
    } else {
        code::term(p, rest, x, &st)
    };
    // Facts wait until all of the output is out.
    if x.shown < x.lines.len() {
        return;
    }
    #[allow(clippy::cast_precision_loss)]
    let top = rest.top() + used as f32 * row + 4.0 * u;
    if top < rest.bottom() {
        list(p, rest.with_min_y(top), pl.f(16.0), facts, t);
    }
}

/// What a search found.
fn finds(p: &Painter, body: Rect, size: f32, u: f32, f: &story::Finds, c: &Step, t: &Theme) {
    let row = size * 1.55;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = ((body.height() / row) as usize).max(1);
    for (i, (title, url)) in f.items.iter().take(rows).enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let y = body.top() + row * (i as f32 + 0.5);
        let host = story::host(url);
        let h = words_fit(
            p,
            pos2(body.right() - 4.0 * u, y),
            Align2::RIGHT_CENTER,
            host,
            TEXT,
            size * 0.9,
            11.0,
            body.width() * 0.4,
            t.soft,
        );
        let open = c.kind == Kind::Web && c.full == *url;
        words_fit(
            p,
            pos2(body.left() + 6.0 * u, y),
            Align2::LEFT_CENTER,
            if title.is_empty() { url } else { title },
            if open { BOLD } else { TEXT },
            size,
            size,
            h.left() - body.left() - 18.0 * u,
            if open { t.name } else { t.ink },
        );
    }
}

/// The end of a path that fits: the file's name matters most.
fn tail(p: &Painter, path: &str, size: f32, max: f32) -> String {
    if text::width(p, path, BOLD, size) <= max {
        return path.to_owned();
    }
    let mut rest = path;
    while let Some((_, after)) = rest.split_once('/') {
        rest = after;
        let s = format!("\u{2026}/{rest}");
        if text::width(p, &s, BOLD, size) <= max {
            return s;
        }
    }
    rest.to_owned()
}
