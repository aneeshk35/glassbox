//! The poster case: the code being typed, a command's output, what a search found, or the end of
//! the job. Everything here keeps its own spelling.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Align2, Color32, Mesh, Painter, Pos2, Rect, Shape, Ui, pos2, vec2};

use super::{BOLD, GOTHIC, MONO, MONO_BOLD, SEMI, art, scaled, stand, words};
use crate::host::Cx;
use crate::kit::code::{self, CodeStyle, Syntax, TermStyle};
use crate::kit::{Art, Face, Ink, Paint, Path, ease, fade, mix, rgb, text};
use crate::story::{Code, Finds, Kind, Mood, Story, Term, clock};

const PAPER: Color32 = rgb(0xfdfbf4);
const INK: Color32 = rgb(0x1c1a18);
const GOOD: Color32 = rgb(0x17603f);
const BAD: Color32 = rgb(0xb02a1a);
const BLUE: Color32 = rgb(0x23455e);

/// Giant words as outlines, kept while they are in use.
#[derive(Default)]
pub struct Words {
    kept: HashMap<String, (Arc<Mesh>, u64)>,
    pass: u64,
}

impl Words {
    /// Draws `t` with its capitals `cap` high, no wider than `max_w`, at the baseline point `at`.
    #[allow(clippy::too_many_arguments)]
    pub fn put(
        &mut self,
        ui: &Ui,
        p: &Painter,
        at: Pos2,
        side: Align2,
        t: &str,
        face: Face,
        cap: f32,
        max_w: f32,
        ink: Color32,
    ) {
        if !text::has_all(face, t) {
            let r = side.x();
            let a = Align2([r, egui::Align::Center]);
            text::put_fit(
                p,
                at - vec2(0.0, cap * 0.5),
                a,
                t,
                SEMI,
                (cap * 1.2).min(60.0),
                11.0,
                max_w,
                ink,
            );
            return;
        }
        self.pass = ui.ctx().cumulative_pass_nr();
        let key = format!(
            "{t}|{face:?}|{side:?}|{cap:.1}|{max_w:.0}|{:.1}|{:.1}|{ink:?}",
            at.x, at.y
        );
        let pass = self.pass;
        let m = self.kept.entry(key).or_insert_with(|| {
            let probe = text::outline(face, "H", 100.0, 0.0).cap.max(1.0);
            let l = text::outline(face, t, cap * 100.0 / probe, 0.0);
            let sx = (max_w / l.width.max(0.01)).min(1.0);
            let x = at.x - l.width * sx * side.x().to_factor();
            let path = l.path.map(|q| pos2(x + q.x * sx, at.y + q.y));
            let mut i = Ink::for_ui(ui);
            i.fill(&path, ink);
            (i.into_mesh(), pass)
        });
        m.1 = pass;
        p.add(Shape::Mesh(m.0.clone()));
        if self.kept.len() > 24 {
            self.kept.retain(|_, (_, used)| *used + 4 > pass);
        }
    }
}

/// What is pinned up.
#[derive(Clone, Debug)]
enum Sheet {
    Ready,
    Job {
        prompt: String,
        seen: Vec<(String, String, String)>,
    },
    Code {
        code: Box<Code>,
        by: String,
    },
    Term(Box<Term>, u64),
    Finds(Box<Finds>),
    Ask {
        ask: String,
        what: String,
    },
    End {
        title: &'static str,
        bar: Color32,
        text: String,
        art: Option<u32>,
    },
}

impl Sheet {
    /// Names it: another name slides a new sheet in.
    fn key(&self, st: &Story) -> String {
        match self {
            Sheet::Ready => "ready".to_owned(),
            Sheet::Job { .. } => format!("job {}", st.task_id),
            Sheet::Code { code, .. } => format!("code {}", code.path),
            Sheet::Term(t, _) => format!("term {}", st.steps.get(t.step).map_or(0, |s| s.seq)),
            Sheet::Finds(f) => format!("finds {}", st.steps.get(f.step).map_or(0, |s| s.seq)),
            Sheet::Ask { what, .. } => format!("ask {what}"),
            Sheet::End { title, .. } => format!("end {title} {}", st.task_id),
        }
    }
}

/// Which sheet belongs to the moment on show. `whole` is false when the board had to cut the
/// question short.
fn pick(st: &Story, whole: bool) -> Sheet {
    match st.mood {
        Mood::Empty => return Sheet::Ready,
        Mood::Done => {
            return Sheet::End {
                title: "Finished",
                bar: GOOD,
                text: if st.reply.is_empty() {
                    st.prompt.clone()
                } else {
                    st.reply.clone()
                },
                art: Some((st.task_id % 3) as u32),
            };
        }
        Mood::Failed => {
            return Sheet::End {
                title: "Ended with an error",
                bar: BAD,
                text: if st.reply.is_empty() {
                    "No reason was given.".to_owned()
                } else {
                    st.reply.clone()
                },
                art: None,
            };
        }
        Mood::Needs if !whole => {
            if let Some(n) = &st.needs {
                return Sheet::Ask {
                    ask: n.ask.clone(),
                    what: n.what.clone(),
                };
            }
        }
        _ => {}
    }
    let code = |agent: usize| {
        st.code_of(agent).map(|c| Sheet::Code {
            code: Box::new(c.clone()),
            by: if agent == 0 {
                String::new()
            } else {
                st.agents
                    .get(agent)
                    .map(|a| a.name.clone())
                    .unwrap_or_default()
            },
        })
    };
    let term = || {
        st.term.as_ref().map(|t| {
            let s = st.steps.get(t.step);
            Sheet::Term(Box::new(t.clone()), s.map_or(0, |s| s.took_ms(st.now_ms)))
        })
    };
    let finds = || {
        st.finds
            .as_ref()
            .filter(|f| !f.items.is_empty())
            .map(|f| Sheet::Finds(Box::new(f.clone())))
    };
    let now = match st.now.kind {
        Kind::Edit => code(st.now.agent),
        Kind::Run if st.now.step.is_some() => term(),
        Kind::Search | Kind::Web => finds(),
        _ => None,
    };
    now.or_else(|| {
        let last = st
            .steps
            .iter()
            .rev()
            .find(|s| s.agent == 0 && matches!(s.kind, Kind::Edit | Kind::Run))?;
        if last.kind == Kind::Edit {
            code(0)
        } else {
            term()
        }
    })
    .unwrap_or_else(|| {
        let looks = st.steps.iter().filter(|s| s.agent == 0 && s.kind.is_work());
        let mut seen: Vec<_> = looks
            .map(|s| {
                (
                    if s.open() {
                        s.verb.clone()
                    } else {
                        past(s.kind).to_owned()
                    },
                    s.full.clone(),
                    words::result(s),
                )
            })
            .collect();
        seen.drain(..seen.len().saturating_sub(9));
        Sheet::Job {
            prompt: st.prompt.clone(),
            seen,
        }
    })
}

fn past(k: Kind) -> &'static str {
    match k {
        Kind::Read | Kind::Web => "Read",
        Kind::Search => "Searched",
        Kind::Edit => "Edited",
        Kind::Run => "Ran",
        Kind::Spawn => "Started",
        Kind::Tool => "Used",
        _ => "Said",
    }
}

#[derive(Default)]
pub struct Case {
    up: Option<(String, Sheet)>,
    old: Option<Sheet>,
    since: f64,
    rev: (u64, usize),
}

impl Case {
    /// Draws the case's inside in `r`. `k` is the size of a design unit.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &Ui,
        p: &Painter,
        r: Rect,
        k: f32,
        whole: bool,
        art: &mut Art,
        words: &mut Words,
        cx: &mut Cx,
    ) {
        let st = cx.story;
        // The steps' own ages decide what is "now", so look again when that changes too.
        let rev = (st.rev, st.now.step.unwrap_or(usize::MAX));
        if self.up.is_none() || self.rev != rev || cx.jump {
            self.rev = rev;
            let next = pick(st, whole);
            let key = next.key(st);
            if let Some((old, sheet)) = self.up.replace((key, next)) {
                let changed = self.up.as_ref().is_some_and(|(k, _)| *k != old);
                if changed && !cx.jump {
                    self.old = Some(sheet);
                    self.since = cx.time;
                }
            }
            if cx.jump {
                self.old = None;
            }
        }
        if let Some((_, s)) = &mut self.up {
            match s {
                Sheet::Code { code, .. } => {
                    if let Some(c) = st.codes.iter().find(|c| c.path == code.path) {
                        code.typed = c.typed;
                    }
                }
                Sheet::Term(t, took) => {
                    if let Some(now) = &st.term {
                        t.shown = now.shown.min(t.lines.len());
                    }
                    *took = st.steps.get(t.step).map_or(*took, |s| s.took_ms(st.now_ms));
                }
                _ => {}
            }
        }
        let p = p.with_clip_rect(r.intersect(p.clip_rect()));
        let t = if self.old.is_some() {
            cx.t01((cx.time - self.since) as f32, 0.0, 0.8)
        } else {
            1.0
        };
        if t >= 1.0 {
            self.old = None;
        }
        let m = ease::both(ease::both(t));
        if let Some(o) = &self.old {
            sheet(
                ui,
                &p,
                r.translate(vec2(0.0, -m * r.height())),
                k,
                o,
                art,
                words,
                cx,
            );
        }
        if let Some((_, s)) = &self.up {
            sheet(
                ui,
                &p,
                r.translate(vec2(0.0, (1.0 - m) * r.height())),
                k,
                s,
                art,
                words,
                cx,
            );
        }
        glass(ui, &p, r, k);
    }
}

/// A shadow from the frame and a streak of light on the pane.
fn glass(ui: &Ui, p: &Painter, r: Rect, k: f32) {
    let mut ink = Ink::for_ui(ui);
    let dark = Color32::from_black_alpha;
    let top = Rect::from_min_size(r.min, vec2(r.width(), 9.0 * k));
    ink.fill(&Path::rect(top), Paint::down(top, dark(90), dark(0)));
    for (x, w) in [(r.left(), 4.0 * k), (r.right(), -4.0 * k)] {
        let side = Rect::from_two_pos(pos2(x, r.top()), pos2(x + w, r.bottom()));
        ink.fill(
            &Path::rect(side),
            Paint::Linear {
                from: pos2(x, 0.0),
                to: pos2(x + w, 0.0),
                a: dark(55),
                b: dark(0),
            },
        );
    }
    let lean = r.height() * 0.47;
    for (a, b, c) in [(0.45, 0.54, 20), (0.6, 0.635, 14)] {
        let x = |f: f32| r.left() + r.width() * f;
        ink.fill(
            &Path::poly(
                &[
                    pos2(x(a), r.top()),
                    pos2(x(b), r.top()),
                    pos2(x(b) - lean, r.bottom()),
                    pos2(x(a) - lean, r.bottom()),
                ],
                true,
            ),
            Color32::from_white_alpha(c),
        );
    }
    ink.paint(p);
}

/// The coloured head of a sheet. Returns the room below it.
#[allow(clippy::too_many_arguments)]
fn head(
    p: &Painter,
    r: Rect,
    k: f32,
    small: f32,
    title: &str,
    face: Face,
    right: &str,
    bar: Color32,
) -> Rect {
    let h = (34.0 * k).max(23.0) * small;
    let b = Rect::from_min_size(r.min, vec2(r.width(), h));
    p.rect_filled(b, 0.0, bar);
    let pad = (13.0 * k).max(8.0);
    let size = (20.0 * k).max(13.0) * small;
    let mut left = r.width() - 2.0 * pad;
    if !right.is_empty() {
        let w = text::put(
            p,
            pos2(b.right() - pad, b.center().y),
            Align2::RIGHT_CENTER,
            right,
            BOLD,
            size,
            Color32::WHITE,
        );
        left -= w.width() + pad;
    }
    // A path that is too long loses its folders, not its end.
    let mut t = title;
    let least = size * 0.8;
    if title.contains('/') && !title.contains(' ') {
        while text::width(p, t, face, least) > left - least {
            match t.split_once('/') {
                Some((_, rest)) if !rest.is_empty() => t = rest,
                _ => break,
            }
        }
    }
    let t = if t.len() < title.len() {
        format!("\u{2026}/{t}")
    } else {
        t.to_owned()
    };
    text::put_fit(
        p,
        pos2(b.left() + pad, b.center().y),
        Align2::LEFT_CENTER,
        &t,
        face,
        size,
        least,
        left,
        Color32::WHITE,
    );
    Rect::from_min_max(
        pos2(r.left() + pad, b.bottom() + (7.0 * k).max(4.0)),
        pos2(
            r.right() - (6.0 * k).max(4.0),
            r.bottom() - (5.0 * k).max(3.0),
        ),
    )
}

/// Words that fill `r`: as large as they fit, at most `big`.
fn fill(p: &Painter, r: Rect, t: &str, face: Face, big: f32, least: f32, ink: Color32) {
    let mut size = big;
    loop {
        let rows = ((r.height() / (size * 1.14)).floor() as usize).max(1);
        let g = text::wrapped(p, t, face, size, 1.12, r.width(), rows, ink);
        if !g.elided && g.size().y <= r.height() || size <= least {
            p.galley(r.min, g, ink);
            return;
        }
        size = (size * 0.9).max(least);
    }
}

fn syntax() -> Syntax {
    Syntax {
        plain: INK,
        keyword: rgb(0xa3341c),
        string: rgb(0x1c6a48),
        number: rgb(0x7a4a00),
        comment: rgb(0x746c60),
        function: rgb(0x1c1a18),
        types: rgb(0x1d4f86),
        punct: rgb(0x3f3a34),
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn sheet(
    ui: &Ui,
    p: &Painter,
    r: Rect,
    k: f32,
    s: &Sheet,
    art: &mut Art,
    words: &mut Words,
    cx: &mut Cx,
) {
    let small = cx.small;
    p.rect_filled(r, 0.0, PAPER);
    let usual = (15.0 * k).max(11.5);
    let mono = usual * small;
    match s {
        Sheet::Ready => {
            let cut = picture(ui, p, r, 0.6, 0, art);
            let t = Rect::from_min_max(cut, r.max).shrink2(vec2(16.0 * k, 9.0 * k));
            fill(
                p,
                t,
                "Ask your agent for something in its chat. Every step will show up here.",
                BOLD,
                (27.0 * k).max(14.0) * small,
                11.0 * small,
                rgb(0x17263a),
            );
        }
        Sheet::Job { prompt, seen } => {
            let b = head(p, r, k, small, "The job", BOLD, "", BLUE);
            let size = (32.0 * k).max(16.0) * small;
            let g = text::wrapped(p, prompt, SEMI, size, 1.08, b.width(), 3, INK);
            let y = b.top() + 3.0 * k + g.size().y + 8.0 * k;
            p.galley(pos2(b.left(), b.top() + 3.0 * k), g, INK);
            let row = (26.0 * k).max(17.0) * small;
            let size = (19.0 * k).max(12.0) * small;
            let fits = ((b.bottom() - y) / row).floor().max(0.0) as usize;
            let from = seen.len().saturating_sub(fits);
            let col = size * 3.9;
            for (i, (verb, what, result)) in seen[from..].iter().enumerate() {
                let y = y + row * (i as f32 + 0.5);
                text::put(
                    p,
                    pos2(b.left(), y),
                    Align2::LEFT_CENTER,
                    verb,
                    BOLD,
                    size,
                    BLUE,
                );
                let w = if result.is_empty() {
                    0.0
                } else {
                    text::put(
                        p,
                        pos2(b.right() - 6.0 * k, y),
                        Align2::RIGHT_CENTER,
                        result,
                        SEMI,
                        size,
                        INK,
                    )
                    .width()
                        + size
                };
                scaled(
                    p,
                    pos2(b.left() + col, y),
                    Align2::LEFT_CENTER,
                    what,
                    SEMI,
                    (size / small, 11.0),
                    small,
                    b.width() - col - w,
                    rgb(0x3b3632),
                );
            }
        }
        Sheet::Code { code: c, by } => {
            let title = if by.is_empty() {
                c.path.clone()
            } else {
                format!("{by}: {}", c.path)
            };
            let count = words::delta(c.added, c.removed);
            let b = head(p, r, k, small, &title, BOLD, &count, BLUE);
            // A little smaller when that is enough for its longest line to be read whole.
            let long = c.lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
            let em = text::width(p, "00000000", MONO, 100.0) / 800.0;
            let fits = b.width() / (long.max(1) as f32 * em).max(0.1);
            let least = (usual * 0.86).max(11.5);
            let size = if fits >= least {
                usual.min(fits)
            } else {
                usual
            };
            let st = CodeStyle {
                face: MONO,
                // Larger letters stay larger: a line that then is too long is cut.
                size: size * small,
                lead: 1.2,
                syntax: syntax(),
                numbers: None,
                wash: Some(Color32::from_rgba_unmultiplied(0xc4, 0x50, 0x1d, 10)),
                caret: INK,
            };
            code::code(p, b, c, &st, cx);
        }
        Sheet::Term(t, took) => {
            let waits = cx
                .story
                .needs
                .as_ref()
                .is_some_and(|n| n.step == Some(t.step));
            let (word, bar) = match (t.open, t.ok) {
                _ if waits => ("Waiting for you".to_owned(), rgb(0x3a3530)),
                (true, _) => (format!("Running {}", clock(*took)), BLUE),
                (_, Some(true)) => (
                    if t.tests.is_some() { "Passed" } else { "Done" }.to_owned(),
                    rgb(0x1d6343),
                ),
                (_, Some(false)) => ("Failed".to_owned(), BAD),
                _ => ("Stopped".to_owned(), rgb(0x5a534b)),
            };
            let cmd = format!("$ {}", crate::story::one_line(&t.cmd));
            let mut b = head(p, r, k, small, &cmd, MONO_BOLD, &word, bar);
            let verdict = t
                .tests
                .filter(|_| !t.open)
                .map(|t| match (t.failed, t.passed) {
                    (0, p) => (format!("{p} PASSED"), GOOD),
                    (f, 0) => (format!("{f} FAILED"), BAD),
                    (f, p) => (format!("{f} FAILED, {p} PASSED"), BAD),
                });
            if let Some((v, ink)) = verdict
                && b.height() > 90.0 * k
            {
                let cap = (54.0 * k).min(b.height() * 0.3);
                let at = pos2(b.left() + 1.0, r.bottom() - 15.0 * k);
                words.put(
                    ui,
                    p,
                    at,
                    Align2::LEFT_BOTTOM,
                    &v,
                    GOTHIC,
                    cap,
                    b.width() - 8.0 * k,
                    ink,
                );
                b.max.y = at.y - cap - 8.0 * k;
            }
            let st = TermStyle {
                face: MONO,
                size: mono * 1.06,
                lead: 1.32,
                ink: INK,
                good: GOOD,
                bad: BAD,
            };
            if t.lines.is_empty() {
                let say = match (waits, t.open) {
                    (true, _) => "Not started yet",
                    (_, true) => "No output yet",
                    _ => "It printed nothing",
                };
                if t.open && !waits && b.height() > 120.0 * k {
                    let cap = (76.0 * k).min(b.height() * 0.36);
                    words.put(
                        ui,
                        p,
                        pos2(b.left() + 1.0, r.bottom() - 15.0 * k),
                        Align2::LEFT_BOTTOM,
                        &clock(*took),
                        GOTHIC,
                        cap,
                        b.width(),
                        BLUE,
                    );
                }
                let why = if t.why.is_empty() {
                    say.to_owned()
                } else {
                    format!("{}\n{say}", t.why)
                };
                let mut y = b.top() + mono;
                for l in why.lines() {
                    text::put_fit(
                        p,
                        pos2(b.left(), y),
                        Align2::LEFT_CENTER,
                        l,
                        SEMI,
                        (23.0 * k).max(13.0) * small,
                        11.0 * small,
                        b.width(),
                        rgb(0x4b4338),
                    );
                    y += (31.0 * k).max(18.0) * small;
                }
            } else {
                code::term(p, b, t, &st);
            }
        }
        Sheet::Finds(f) => {
            let count = format!(
                "{} result{}",
                f.items.len(),
                if f.items.len() == 1 { "" } else { "s" }
            );
            let b = head(p, r, k, small, &f.query, BOLD, &count, BLUE);
            let row = (36.0 * k).max(24.0) * small;
            let size = (20.0 * k).max(13.0) * small;
            for (i, (title, from)) in f.items.iter().enumerate() {
                let y = b.top() + row * (i as f32 + 0.5);
                if y + row * 0.4 > b.bottom() {
                    break;
                }
                let w = scaled(
                    p,
                    pos2(b.right() - 6.0 * k, y),
                    Align2::RIGHT_CENTER,
                    from,
                    SEMI,
                    (size / small * 0.86, 11.0),
                    small,
                    b.width() * 0.42,
                    rgb(0x746c60),
                )
                .width();
                scaled(
                    p,
                    pos2(b.left(), y),
                    Align2::LEFT_CENTER,
                    title,
                    SEMI,
                    (size / small, 11.0),
                    small,
                    b.width() - w - 16.0 * k,
                    INK,
                );
                p.hline(
                    b.left()..=b.right() - 6.0 * k,
                    y + row * 0.5,
                    egui::Stroke::new(1.0, fade(INK, 0.12)),
                );
            }
        }
        Sheet::Ask { ask, what } => {
            let b = head(p, r, k, small, ask, BOLD, "", rgb(0x3a3530));
            fill(
                p,
                b,
                what,
                MONO,
                (21.0 * k).max(14.0) * small,
                11.0 * small,
                INK,
            );
        }
        Sheet::End {
            title,
            bar,
            text: t,
            art: which,
        } => {
            if let Some(w) = which {
                // Longer words get more of the sheet.
                let share = mix(
                    0.69,
                    0.4,
                    ((t.chars().count() as f32 - 80.0) / 150.0).clamp(0.0, 1.0),
                );
                let cut = picture(ui, p, r, share, *w, art);
                let b = Rect::from_min_max(cut, r.max).shrink2(vec2(15.0 * k, 9.0 * k));
                fill(
                    p,
                    b,
                    t,
                    BOLD,
                    (28.0 * k).max(14.0) * small,
                    11.0 * small,
                    rgb(0x17263a),
                );
            } else {
                let b = head(p, r, k, small, title, BOLD, "", *bar);
                fill(
                    p,
                    b,
                    t,
                    SEMI,
                    (30.0 * k).max(15.0) * small,
                    11.0 * small,
                    INK,
                );
            }
        }
    }
}

/// The painted part of a poster, `share` of its height. Returns the corner below it.
fn picture(ui: &Ui, p: &Painter, r: Rect, share: f32, which: u32, art: &mut Art) -> Pos2 {
    let size = vec2(r.width(), r.width() * 184.0 / 466.0);
    let h = r.height() * share;
    if let Some(b) = art.get(ui, "poster", size, u64::from(which), || art::poster(which)) {
        let top = (size.y - h).max(0.0) * 0.65;
        let p = p.with_clip_rect(
            Rect::from_min_size(r.min, vec2(r.width(), h)).intersect(p.clip_rect()),
        );
        b.paint(
            &p,
            Rect::from_min_size(r.min - vec2(0.0, top), vec2(size.x, size.y.max(h))),
            Color32::WHITE,
        );
    } else {
        stand::poster(ui, p, Rect::from_min_size(r.min, vec2(r.width(), h)));
    }
    pos2(r.left(), r.top() + h)
}
