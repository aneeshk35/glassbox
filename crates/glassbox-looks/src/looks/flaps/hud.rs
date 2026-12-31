//! The small form: a strip of the same board with a little station clock.

use egui::{Align2, Color32, Painter, Pos2, Rect, Ui, Vec2, pos2, vec2};

use super::board::doing;
use super::cells::{Flaps as Block, Geo};
use super::dial::Dial;
use super::palette::{Style, crew, style_of};
use super::poster::Words;
use super::sheet::{Face as Flap, Mark, Sheet, Sort, Spec};
use super::words::{self, Icon, Tone, caps, cut_end, cut_name, cut_path, flaps};
use super::{BOLD, GOTHIC, MONO_BOLD, SEMI, Taste, art, sign, stand, yellow_button};
use crate::host::{Cx, LookAction, Pace};
use crate::kit::{self, Art, fade, hash01, rgb, text};
use crate::story::{Kind, Mood, Needs, Story};

/// Places on the panel, from its corner.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    k: f32,
    case: Option<Rect>,
    well: Option<Rect>,
    big: Vec<Rect>,
    /// Rows of small flaps: the step's name first, then more steps.
    lines: Vec<Vec<Rect>>,
    /// The plate with the question, in place of those rows.
    note: Option<Rect>,
    /// The word at the end of each of those rows but the first.
    ends: Vec<Rect>,
    words: Vec<Rect>,
    nums: Vec<Rect>,
    /// The room at the right for the clock or the button.
    side: Option<Rect>,
}

/// Places everything in `w` by `h`. `ask` is when the panel shows a question.
pub fn plan(w: f32, h: f32, small: f32, ppp: f32, ask: bool) -> Plan {
    let snap = |v: f32| (v * ppp).round() / ppp;
    let k = (h / 150.0).min(w / 460.0).clamp(0.4, 2.0);
    let one = h < 88.0 * small.max(1.0);
    let edge = if one { (h / 100.0).clamp(0.5, 0.8) } else { k };
    let case = Rect::from_min_max(
        pos2(snap(6.0 * edge), snap(4.0 * edge)),
        pos2(snap(w - 6.0 * edge), snap(h - 9.0 * edge)),
    );
    let inset = snap(6.5 * edge);
    let tall = case.height() - inset * 2.0;
    // The clock's room, or the button's.
    let side_w = if one {
        if ask {
            (tall * 2.4).min(w * 0.34).max(84.0 * small)
        } else if w >= 330.0 {
            tall * 1.12
        } else {
            0.0
        }
    } else {
        (tall * 0.98)
            .min(118.0 * k.max(0.8))
            .max(if ask { 84.0 * small } else { 60.0 })
    };
    let well = Rect::from_min_max(
        case.min + Vec2::splat(inset),
        pos2(
            snap(case.right() - inset - if side_w > 0.0 { side_w + inset } else { 0.0 }),
            case.bottom() - inset,
        ),
    );
    let side = (side_w > 0.0).then(|| {
        Rect::from_min_max(
            pos2(well.right() + inset, case.top() + inset),
            case.max - Vec2::splat(inset),
        )
    });

    let gap = snap((3.0 * k).max(2.0));
    let hair = (1.0_f32).max(1.0 / ppp);
    let room = Rect::from_min_max(well.min + Vec2::splat(gap), well.max - Vec2::splat(gap));
    let (rw, rh) = (room.width(), room.height());
    let line_h = snap((23.0 * k).max(18.0) * small);
    let word_h = snap((20.0 * k).max(17.0) * small);
    let least = 32.0 * small;
    let mut left = rh;
    let mut n_lines = 0;
    let mut has_words = false;
    if !one && left - line_h - gap >= least {
        n_lines = 1;
        left -= line_h + gap;
        if left - word_h - gap >= least {
            has_words = true;
            left -= word_h + gap;
        }
        // A high panel has room for the steps before; the big row takes its share.
        let most = (74.0 * k).max(least);
        while left - line_h - gap >= most.min(rw * 0.24) {
            n_lines += 1;
            left -= line_h + gap;
        }
        // The question goes on where the counts would be.
        if ask && has_words {
            has_words = false;
            n_lines += 1;
            left += word_h - line_h;
        }
    }
    let big_h = left;
    let note_h = (line_h + gap) * n_lines as f32 - gap;
    let note = (ask && n_lines > 0).then(|| {
        let y = snap(room.top() + big_h) + gap;
        Rect::from_min_size(pos2(room.left(), y), vec2(rw, note_h))
    });
    if ask {
        n_lines = 0;
    }
    let mut p = Plan {
        note,
        k,
        case: Some(case),
        well: Some(well),
        side,
        ..Plan::default()
    };
    let pitch = big_h * if one { 0.4 } else { 0.47 };
    let n = ((rw / pitch).round() as usize).clamp(10, 22);
    let pitch = rw / n as f32;
    // One row: the command stands beside "NEEDS YOU".
    let words = 10;
    let mut n = n;
    if one && ask && rw - pitch * words as f32 > 104.0 * small {
        n = words;
        p.note = Some(Rect::from_min_max(
            pos2(snap(room.left() + n as f32 * pitch) + gap, room.top()),
            pos2(room.right(), snap(room.top() + big_h)),
        ));
    }
    for i in 0..n {
        let (a, b) = (
            snap(room.left() + i as f32 * pitch),
            snap(room.left() + (i + 1) as f32 * pitch),
        );
        p.big.push(Rect::from_min_max(
            pos2(a, room.top()),
            pos2(
                b - hair * if one { 1.0 } else { 1.5 },
                snap(room.top() + big_h),
            ),
        ));
    }
    let mut y = snap(room.top() + big_h) + gap;
    let pitch = snap((line_h * 0.48).max(8.0 * small));
    for r in 0..n_lines {
        let end = r > 0;
        let end_w = snap(line_h * 2.7);
        let n = ((rw - if end { end_w + gap } else { 0.0 }) / pitch)
            .floor()
            .max(1.0) as usize;
        // The last flap ends where the row ends.
        let cells = (0..n).map(|i| {
            let step = (rw - if end { end_w + gap } else { 0.0 }) / n as f32;
            let (a, b) = (
                snap(room.left() + i as f32 * step),
                snap(room.left() + (i + 1) as f32 * step),
            );
            Rect::from_min_max(pos2(a, y), pos2(b - hair, y + line_h))
        });
        p.lines.push(cells.collect());
        if end {
            p.ends.push(Rect::from_min_size(
                pos2(room.right() - end_w, y),
                vec2(end_w, line_h),
            ));
        }
        y += line_h + gap;
    }
    if has_words {
        let nw = snap(word_h * 0.68);
        // "+123", a gap, "-45".
        let from = room.right() - nw * 7.5;
        for i in 0..7 {
            let x = snap(from + nw * (i as f32 + if i >= 4 { 0.5 } else { 0.0 }));
            p.nums
                .push(Rect::from_min_size(pos2(x, y), vec2(nw - hair, word_h)));
        }
        let space = from - gap - room.left();
        let n = ((space / (84.0 * small.min(1.0).max(k * 0.9))).floor() as usize).clamp(1, 3);
        let ww = (space - gap * (n - 1) as f32) / n as f32;
        for i in 0..n {
            let (a, b) = (
                snap(room.left() + i as f32 * (ww + gap)),
                snap(room.left() + i as f32 * (ww + gap) + ww),
            );
            p.words
                .push(Rect::from_min_max(pos2(a, y), pos2(b, y + word_h)));
        }
    }
    p
}

/// Everything the panel says.
#[derive(Clone, Debug, Default, PartialEq)]
struct Say {
    tone: Option<Tone>,
    kind: Option<Kind>,
    icon: Option<Icon>,
    big: String,
    lines: Vec<(String, Style)>,
    ends: Vec<(String, Style)>,
    words: Vec<(String, Style)>,
    nums: String,
}

fn say(st: &Story, p: &Plan) -> Say {
    let n = p.big.len().saturating_sub(1);
    let h = words::headline(st, n);
    let one = p.lines.is_empty();
    let size = |i: usize| p.lines.get(i).map_or(0, Vec::len);
    let mut s = Say {
        tone: Some(h.tone),
        kind: Some(h.kind),
        icon: Some(h.icon),
        ..Say::default()
    };
    let whole = flaps(&h.verb) + 1 + flaps(&h.what) <= n;
    let (mut big, mut line) = if h.verb.is_empty() {
        (h.what_in(n), String::new())
    } else if h.what.is_empty() {
        (cut_end(&h.verb, n), String::new())
    } else if one {
        // The first flap's picture and colour already say what is done with it.
        (
            if whole {
                format!("{} {}", h.verb, h.what)
            } else {
                h.what_in(n)
            },
            String::new(),
        )
    } else if whole && n >= 16 {
        // Room for both: the row below has the whole path or command.
        let full = st
            .now_step()
            .map(|s| caps(&crate::story::one_line(&s.full)))
            .unwrap_or_default();
        let full = if st.now_step().is_some_and(|s| s.file.is_some()) {
            cut_path(&full, size(0))
        } else {
            cut_end(&full, size(0))
        };
        (format!("{} {}", h.verb, h.what), full)
    } else {
        (cut_end(h.verb.trim_end_matches(':'), n), h.what_in(size(0)))
    };
    if st.quiet && st.mood == Mood::Working && one {
        s.icon = Some(Icon::Pause);
    }
    if h.verb.is_empty() && flaps(&h.what) > n {
        // "1 FAILED, 41 PASSED": the first half is the news.
        if let Some((a, _)) = h.what.split_once(',') {
            a.clone_into(&mut big);
            line = cut_end(&h.what, size(0));
        }
    }
    let t = &st.totals;
    if line.is_empty() {
        let text = match st.mood {
            Mood::Empty => "Ask in the chat".to_owned(),
            Mood::Needs => String::new(),
            Mood::Done => {
                let files = format!("{} file{}", t.files, if t.files == 1 { "" } else { "s" });
                match t.tests {
                    Some(x) if x.failed > 0 => format!("{files}, {} failed", x.failed),
                    Some(x) if x.passed > 0 => format!("{files}, {} passed", x.passed),
                    _ if t.files > 0 => format!("{files} changed"),
                    _ if !st.reply.is_empty() => crate::story::one_line(&st.reply),
                    _ => format!("{} step{}", t.steps, if t.steps == 1 { "" } else { "s" }),
                }
            }
            Mood::Failed if !st.reply.is_empty() => crate::story::one_line(&st.reply),
            Mood::Working if !st.now.target.is_empty() => st.now.target.clone(),
            Mood::Working if st.now_step().is_some_and(|s| !s.full.is_empty()) => st
                .now_step()
                .map(|s| crate::story::one_line(&s.full))
                .unwrap_or_default(),
            _ => crate::story::one_line(&st.prompt),
        };
        line = cut_end(&caps(&text), size(0));
    }
    if !one {
        s.lines.push((line, Style::Plain));
    }
    s.big = big;

    if st.mood == Mood::Needs {
        // The question itself is on its own plate.
        s.lines.clear();
        return s;
    }
    // The steps before, newest first.
    let mut before = st.steps.iter().enumerate().rev().filter(|(i, s)| {
        // The step of the big row is not said twice; but "FAILED" does not say what failed.
        s.kind.is_work() && (Some(*i) != st.now.step || st.mood != Mood::Working)
    });
    for r in 0..p.ends.len() {
        let Some((_, x)) = before.next() else {
            s.lines.push((String::new(), Style::Plain));
            s.ends.push((String::new(), Style::Plain));
            continue;
        };
        let n = size(r + 1);
        let t = match x.kind {
            Kind::Read | Kind::Edit => {
                let (path, name) = (caps(&x.full), caps(crate::story::file_name(&x.full)));
                let count = if x.kind == Kind::Edit {
                    words::result(x)
                } else {
                    String::new()
                };
                let count = if flaps(&name) + flaps(&count) < n {
                    count
                } else {
                    String::new()
                };
                let room = n.saturating_sub(flaps(&count) + usize::from(!count.is_empty()));
                let name = if flaps(&path) <= room {
                    path
                } else {
                    cut_name(&name, room)
                };
                format!(
                    "{name}{}{count}",
                    " ".repeat(n.saturating_sub(flaps(&name) + flaps(&count)))
                )
            }
            _ => cut_end(&caps(&crate::story::one_line(&x.target)), n),
        };
        let (style, end) = if x.open() {
            (style_of(x.kind), doing(x.kind))
        } else if x.failed() {
            (Style::Bad, "FAILED")
        } else if x.ok.is_none() {
            (Style::Cream, "STOPPED")
        } else {
            (Style::Done, "DONE")
        };
        s.lines
            .push((t, if x.failed() { Style::Wrong } else { Style::Old }));
        s.ends.push((end.to_owned(), style));
    }
    if !p.words.is_empty() {
        let helpers: Vec<usize> = st.helpers().map(|(i, _)| i).collect();
        let slots = p.words.len();
        let more = helpers.len().saturating_sub(slots);
        let shown = if more > 0 { slots - 1 } else { helpers.len() };
        // Those at work go first.
        let mut order = helpers.clone();
        order.sort_by_key(|i| st.agents[*i].done());
        order.truncate(shown);
        order.sort_unstable();
        for i in order {
            let a = &st.agents[i];
            let what = match a.step.and_then(|s| st.steps.get(s)) {
                _ if words::cut_off(st, a) => "STOPPED",
                _ if a.done() => "DONE",
                Some(s) if s.open() || s.active => doing(s.kind),
                _ => "",
            };
            s.words.push((
                format!("{} {what}", cut_end(&caps(&a.name), 9))
                    .trim()
                    .to_owned(),
                Style::Crew(crew(i)),
            ));
        }
        if more > 0 {
            let n = helpers.len() - shown;
            s.words.push((
                if shown > 0 {
                    format!("+{n} MORE")
                } else {
                    format!("{n} HELPERS")
                },
                Style::Plain,
            ));
        }
        if st.quiet && s.words.len() < slots {
            s.words.push(("QUIET".to_owned(), Style::Cream));
        }
        if s.words.len() < slots && st.mood != Mood::Empty {
            s.words.push((
                format!("{} STEP{}", t.steps, if t.steps == 1 { "" } else { "S" }),
                Style::Plain,
            ));
        }
        if s.words.len() < slots && t.files > 0 {
            s.words.push((
                format!("{} FILE{}", t.files, if t.files == 1 { "" } else { "S" }),
                Style::Plain,
            ));
        }
        s.words.resize(slots, (String::new(), Style::Plain));
        if st.mood == Mood::Empty {
            s.nums = " ".repeat(7);
        } else {
            let short = |c: char, v: u32, n: usize| {
                if v == 0 {
                    return " ".repeat(n);
                }
                let t = format!("{c}{v}");
                if t.chars().count() <= n {
                    format!("{t:>n$}")
                } else {
                    format!("{:>n$}", format!("{c}{}K", v / 1000))
                }
            };
            s.nums = format!("{}{}", short('+', t.add, 4), short('\u{2212}', t.del, 3));
        }
    }
    s
}

pub struct Hud {
    art: Art,
    sheet: Sheet,
    words: Words,
    plan: Plan,
    size: (Pos2, Vec2, f32, f32, bool),
    head: Block,
    body: Block,
    dial: Dial,
    said: Option<Say>,
    waves: u8,
    stir: f64,
}

impl Default for Hud {
    fn default() -> Hud {
        Hud {
            art: Art::default(),
            sheet: Sheet::default(),
            words: Words::default(),
            plan: Plan::default(),
            size: (Pos2::ZERO, Vec2::ZERO, 0.0, 0.0, false),
            head: Block::new(0.095),
            body: Block::new(0.062),
            dial: Dial::default(),
            said: None,
            waves: 0,
            stir: 3.0,
        }
    }
}

/// The question, exactly as it is written: the command, then what it is for when there is room.
fn note(p: &Painter, r: Rect, n: &Needs, s: Taste, small: f32) {
    let (bg, ink) = s.board.colours(Style::Plain);
    let old = s.board.ink(Style::Old);
    p.rect_filled(r, 2.0, rgb(bg));
    let room = r.shrink2(vec2(7.0, 3.0));
    let face = if n.permission { MONO_BOLD } else { BOLD };
    let least = 11.5 * small;
    let mut size = (room.height() * 0.42).min(20.0 * small).max(least);
    let (mut y, mut left) = (room.top(), room.height());
    // The question and the reason take room only where the command keeps three lines.
    let small_size = 13.0 * small;
    let row = small_size * 1.3;
    let rows = |h: f32| (h / (least * 1.2)).floor() as usize;
    let mut why = None;
    if rows(left - row) >= 3 {
        text::put_fit(
            p,
            pos2(room.left(), y + row * 0.5),
            Align2::LEFT_CENTER,
            &n.ask,
            BOLD,
            small_size,
            11.0,
            room.width(),
            old,
        );
        y += row;
        left -= row;
    }
    if !n.why.is_empty() && rows(left - row) >= 3 {
        left -= row;
        why = Some(room.bottom() - row * 0.5);
    }
    loop {
        let rows = ((left / (size * 1.2)).floor() as usize).max(1);
        let g = text::wrapped(p, &n.what, face, size, 1.2, room.width(), rows, rgb(ink));
        if size > least && (g.elided || g.size().y > left) {
            size = (size * 0.93).max(least);
            continue;
        }
        let free = (left - g.size().y).max(0.0);
        p.galley(pos2(room.left(), y + free * 0.5), g, rgb(ink));
        break;
    }
    if let Some(y) = why {
        text::put_fit(
            p,
            pos2(room.left(), y),
            Align2::LEFT_CENTER,
            &n.why,
            SEMI,
            small_size,
            11.0,
            room.width(),
            old,
        );
    }
}

impl Hud {
    pub fn show(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let st = cx.story;
        let s = Taste::read(cx);
        let ppp = ui.pixels_per_point();
        let p = ui.painter().clone();
        let origin = pos2(
            (rect.left() * ppp).round() / ppp,
            (rect.top() * ppp).round() / ppp,
        );
        let o = origin.to_vec2();
        let ask = st.mood == Mood::Needs;
        let size = (origin, rect.size(), cx.small, ppp, ask);
        if size != self.size {
            self.size = size;
            self.plan = plan(rect.width(), rect.height(), cx.small, ppp, ask);
            let zero = Rect::from_min_size(Pos2::ZERO, Vec2::ZERO);
            let geo = |r: &Rect, sort: Sort| Geo {
                rect: r.translate(o),
                sort,
                print: zero,
                worn: 0.0,
            };
            let q = &self.plan;
            self.head.place(
                q.big
                    .iter()
                    .enumerate()
                    .map(|(i, r)| geo(r, if i == 0 { Sort::Icon } else { Sort::Big }))
                    .collect(),
                100,
            );
            let body = q.lines.iter().flatten().map(|r| geo(r, Sort::Small));
            let body = body.chain(q.ends.iter().map(|r| geo(r, Sort::Who)));
            let body = body.chain(q.words.iter().map(|r| geo(r, Sort::Status)));
            let body = body.chain(q.nums.iter().map(|r| geo(r, Sort::Num)));
            self.body.place(body.collect(), 1000);
            self.said = None;
        }
        self.head.dur = 0.095 / s.speed;
        self.body.dur = 0.062 / s.speed;
        let q = self.plan.clone();
        let (Some(case), Some(well)) = (q.case, q.well) else {
            return;
        };

        let said = say(st, &q);
        if self.said.as_ref() != Some(&said) {
            self.tell(&said, s, cx);
            self.said = Some(said);
        }
        let specs = self.specs(&q, ppp);
        if self.sheet.tick(ui, cx, &specs, s.board) {
            self.head.redraw();
            self.body.redraw();
        }
        self.sheet.tidy(&[&self.body]);

        let solid = cx.opacity.clamp(0.0, 1.0);
        let edge = (rect.height() / 150.0).clamp(0.5, 1.3);
        let tag = s.metal as u64 | (well.right().round() as u64) << 4;
        let whole = Rect::from_min_size(origin, rect.size());
        if let Some(b) = self.art.get(ui, "case", whole.size(), tag, || {
            art::hud(whole.width(), whole.height(), case, well, edge, s.metal)
        }) {
            b.paint(&p, whole, fade(Color32::WHITE, solid));
        } else if solid > 0.0 {
            stand::frame(ui, &p, case.translate(o), well.translate(o), edge, s.metal);
        }
        let none = |_: u64| None;
        self.head
            .draw(&p, &self.sheet, s.board, &none, Vec2::ZERO, cx);
        self.body
            .draw(&p, &self.sheet, s.board, &none, Vec2::ZERO, cx);
        if let (Some(r), Some(n)) = (q.note, &st.needs) {
            note(&p, r.translate(o), n, s, cx.small);
        }

        if let Some(side) = q.side {
            let side = side.translate(o);
            if ask {
                // A high panel keeps its clock above the button.
                let h = (side.width() * 0.62).max(34.0).min(side.height());
                let clock =
                    (side.height() - h > side.width() * 0.8).then_some(side.height() - h - 6.0);
                if let Some(room) = clock {
                    let r = Rect::from_min_size(side.min, vec2(side.width(), room));
                    self.clock(ui, r, s, cx);
                }
                let r = if clock.is_some() {
                    Rect::from_min_max(pos2(side.left(), side.bottom() - h), side.max)
                } else {
                    Rect::from_center_size(
                        side.center(),
                        vec2(side.width(), side.height().min(side.width() * 0.86)),
                    )
                };
                let hit = kit::hit(ui, r, "open chat", "Open chat");
                if hit.clicked() {
                    cx.act(LookAction::OpenChat);
                }
                yellow_button(
                    ui,
                    &p,
                    &mut self.words,
                    r,
                    r.height() / 126.0,
                    hit.hovered(),
                    hit.is_pointer_button_down_on(),
                );
            } else {
                self.clock(ui, side, s, cx);
            }
        }
        if st.replay {
            let size = (16.0 * q.k).max(12.0) * cx.small;
            let w = text::width(&p, "Back to now", BOLD, size) + size * 1.5;
            let h = size * 1.6;
            let r = Rect::from_min_max(
                well.max - vec2(w + 5.0, h + 5.0),
                well.max - Vec2::splat(5.0),
            )
            .translate(o);
            let hit = kit::hit(ui, r, "now", "Back to now");
            sign(ui, &p, r, "Back to now", size, hit.hovered());
            if hit.clicked() {
                cx.act(LookAction::GoLive);
            }
        }
        self.art.sweep(40);
        self.life(cx);
    }

    fn clock(&mut self, ui: &mut Ui, room: Rect, s: Taste, cx: &mut Cx) {
        // The rim and its shadow need a little more than the face.
        let r = (room.width().min(room.height()) / 2.0 / 1.16).max(8.0);
        let c = pos2(
            room.center().x,
            room.top() + (room.height() / 2.0).min(room.width() * 0.75),
        );
        let face = Rect::from_min_size(
            c - vec2(150.0, 136.0) * r / 126.0,
            vec2(300.0, 272.0) * r / 126.0,
        );
        let p = ui.painter().clone();
        if let Some(b) = self.art.get(ui, "clock", face.size(), s.metal as u64, || {
            art::clock(s.metal)
        }) {
            b.paint(&p, face, Color32::WHITE);
        } else {
            stand::clock(ui, &p, c, r, s.metal);
        }
        self.dial.show(ui, &p, c, r, r > 58.0, cx);
        // A high panel has room for the time below.
        let left = room.bottom() - face.bottom();
        if left > 40.0 && cx.story.mood != Mood::Empty {
            let size = (left * 0.7).min(room.width() * 0.42).min(56.0);
            let t = crate::story::clock(cx.story.elapsed_ms());
            super::pressed(
                &p,
                pos2(room.center().x, face.bottom() + left * 0.5),
                Align2::CENTER_CENTER,
                &t,
                GOTHIC,
                size,
                room.width() * 0.9,
                s.metal,
            );
        }
    }

    fn specs(&self, q: &Plan, ppp: f32) -> Vec<Spec> {
        let px =
            |r: Option<&Rect>| r.map(|r| ((r.width() * ppp).round(), (r.height() * ppp).round()));
        let r = 2.0 * q.k * ppp;
        let mut out = Vec::new();
        for (i, sort) in [(0, Sort::Icon), (1, Sort::Big)] {
            if let Some((w, h)) = px(q.big.get(i)) {
                out.push(Spec {
                    sort,
                    w,
                    h,
                    font: GOTHIC,
                    cap: (h * 0.8).min(w * 2.35).round(),
                    radius: 3.0 * q.k * ppp,
                });
            }
        }
        let small = [
            (Sort::Small, px(q.lines.first().and_then(|l| l.first()))),
            (Sort::Who, px(q.ends.first())),
            (Sort::Status, px(q.words.first())),
            (Sort::Num, px(q.nums.first())),
        ];
        for (sort, size) in small {
            let Some((w, h)) = size else { continue };
            let cap = match sort {
                Sort::Small => (w * 1.42).min(h * 0.67),
                Sort::Num => (h * 0.6).min(w * 1.1),
                _ => h * 0.6,
            };
            out.push(Spec {
                sort,
                w,
                h,
                font: SEMI,
                cap: cap.round().max(5.0),
                radius: r,
            });
        }
        out
    }

    fn tell(&mut self, t: &Say, s: Taste, cx: &Cx) {
        let q = &self.plan;
        let (row, first) = match t.tone.unwrap_or(Tone::Plain) {
            Tone::Step => (
                Style::Plain,
                if t.icon == Some(Icon::Tick) {
                    Style::Good
                } else {
                    style_of(t.kind.unwrap_or(Kind::Think))
                },
            ),
            Tone::Needs => (Style::Needs, Style::Needs),
            Tone::Bad => (Style::Bad, Style::Bad),
            Tone::Good => (Style::Good, Style::Good),
            Tone::Plain => (Style::Plain, Style::Cream),
        };
        let spell = |sheet: &mut Sheet, t: &str, n: usize, style: Style| {
            let mut out = vec![Flap::new(style, Mark::None); n];
            let mut at = 0;
            for c in t.chars() {
                sheet.knows(c);
                if let Some(f) = out.get_mut(at) {
                    *f = Flap::ch(style, c);
                }
                at += if words::wide(c) { 2 } else { 1 };
            }
            out
        };
        let rnd = |i: usize| {
            hash01(
                (i as u32)
                    .wrapping_mul(131)
                    .wrapping_add(cx.story.rev as u32),
            )
        };
        self.sheet.big(&t.big);
        let mut head = spell(&mut self.sheet, &t.big, q.big.len().saturating_sub(1), row);
        head.insert(0, Flap::new(first, t.icon.map_or(Mark::None, Mark::Icon)));
        for (i, f) in head.into_iter().enumerate() {
            let spins = if f.mark == Mark::None {
                1
            } else {
                2 + (rnd(i) * 97.0) as u8 % 2
            };
            self.head.set(
                i,
                f,
                (i as f32 * 0.026 + rnd(i) * 0.06) / s.speed,
                spins,
                cx,
            );
        }
        let mut faces = Vec::new();
        for (cells, (text, style)) in q.lines.iter().zip(
            t.lines
                .iter()
                .chain(std::iter::repeat(&(String::new(), Style::Plain))),
        ) {
            faces.extend(spell(&mut self.sheet, text, cells.len(), *style));
        }
        let mut words_of = |list: &[(String, Style)], n: usize| {
            for i in 0..n {
                let (text, style) = list
                    .get(i)
                    .cloned()
                    .unwrap_or((String::new(), Style::Plain));
                for c in text.chars() {
                    self.sheet.knows(c);
                }
                let mark = if text.is_empty() {
                    Mark::None
                } else {
                    // "12 STEPS" is another word at every step.
                    Mark::Word(if text.starts_with(|c: char| c.is_ascii_digit()) {
                        self.sheet.count(&text)
                    } else {
                        self.sheet.word(&text)
                    })
                };
                faces.push(Flap::new(style, mark));
            }
        };
        words_of(&t.ends, q.ends.len());
        words_of(&t.words, q.words.len());
        faces.extend(spell(&mut self.sheet, &t.nums, q.nums.len(), Style::Plain));
        for (i, f) in faces.into_iter().enumerate() {
            let spins = if matches!(f.mark, Mark::None | Mark::Word(_)) {
                0
            } else {
                1 + (rnd(i + 40) * 97.0) as u8 % 2
            };
            self.body.set(
                i,
                f,
                (0.12 + (i % 40) as f32 * 0.012 + rnd(i) * 0.07) / s.speed,
                spins,
                cx,
            );
        }
    }

    fn life(&mut self, cx: &mut Cx) {
        if let Some(n) = &cx.story.needs {
            for (i, at) in [1.25, 2.1].into_iter().enumerate() {
                if usize::from(self.waves) == i && n.on > at && n.on < at + 0.5 {
                    self.waves += 1;
                    for c in 0..self.head.geo.len() {
                        self.head.flick(c, c as f32 * 0.03, cx);
                    }
                }
            }
            if n.on < 2.7 && !cx.still {
                cx.frame(Pace::Full);
            }
            return;
        }
        self.waves = 0;
        if cx.flow > self.stir && !self.body.geo.is_empty() {
            let r = hash01((cx.flow * 997.0) as u32);
            self.stir = cx.flow + 3.0 + f64::from(r) * 3.0;
            self.body
                .flick((r * self.body.geo.len() as f32) as usize, 0.0, cx);
            cx.frame(Pace::Full);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_stays_on_the_panel() {
        for (w, h) in [
            (300.0, 56.0),
            (460.0, 64.0),
            (300.0, 150.0),
            (460.0, 90.0),
            (460.0, 110.0),
            (460.0, 150.0),
            (520.0, 300.0),
            (300.0, 300.0),
            (520.0, 56.0),
        ] {
            for small in [1.0, 1.25] {
                for ask in [false, true] {
                    let q = plan(w, h, small, 1.5, ask);
                    let what = format!("{w}x{h} {small} {ask}: {q:?}");
                    let well = q.well.unwrap().expand(0.5);
                    assert!(q.big.len() >= 10, "{what}");
                    for r in q
                        .big
                        .iter()
                        .chain(q.lines.iter().flatten())
                        .chain(&q.ends)
                        .chain(&q.words)
                        .chain(&q.nums)
                    {
                        assert!(well.contains_rect(*r) && r.is_positive(), "{r:?} in {what}");
                    }
                    assert!(!ask || q.side.is_some_and(|s| s.width() >= 60.0), "{what}");
                    if let Some(s) = q.side {
                        assert!(
                            q.case.unwrap().contains_rect(s) && s.is_positive(),
                            "{what}"
                        );
                    }
                }
            }
        }
    }
}
