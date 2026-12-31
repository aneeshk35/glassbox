//! What the board says: a page of steps, the question when the agent needs you, or the summary.

use egui::pos2;

use super::layout::{Col, Layout};
use super::palette::{Board, Style, crew, style_of};
use super::sheet::{Face, Line, Mark, Print, Sheet, Side, measure};
use super::words::{self, Pages, caps, cut_end, cut_path, flaps};
use super::{BOLD, GOTHIC, MONO_BOLD, SEMI};
use crate::kit::rgb;
use crate::story::{Kind, Mood, Step, Story};

/// A whole board: one face for each flap, row by row.
pub struct Content {
    pub faces: Vec<Face>,
    pub rows: Vec<RowId>,
    /// Flaps a time takes at the start of each row.
    pub time: usize,
    pub print: Option<Print>,
    /// The question did not fit whole.
    pub cut: bool,
}

/// What a row is about. Another id is another row; the same id only changes its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RowId {
    #[default]
    Empty,
    /// The step with this number, and its place in the story.
    Step(u64, usize),
    Print(u64),
}

/// The board's columns as flap numbers.
#[derive(Clone, Copy, Debug)]
pub struct Cols {
    pub time: (usize, usize),
    pub what: (usize, usize),
    pub who: (usize, usize),
    pub place: (usize, usize),
    pub status: usize,
    pub len: usize,
}

impl Cols {
    pub fn of(l: &Layout) -> Cols {
        let mut at = 0;
        let mut take = |c: &Col| {
            let from = at;
            at += c.n;
            (from, c.n)
        };
        let (time, what, who, place) = (take(&l.time), take(&l.what), take(&l.who), take(&l.place));
        Cols {
            time,
            what,
            who,
            place,
            status: at,
            len: at + 1,
        }
    }
}

struct Writer<'a> {
    sheet: &'a mut Sheet,
    c: Cols,
    faces: Vec<Face>,
    rows: Vec<RowId>,
}

impl Writer<'_> {
    fn text(&mut self, row: usize, (from, n): (usize, usize), t: &str, style: Style) {
        let mut at = from;
        for c in t.chars() {
            let w = if words::wide(c) { 2 } else { 1 };
            if at + w > from + n {
                break;
            }
            self.sheet.knows(c);
            self.put(row, at, Face::ch(style, c));
            if w == 2 {
                self.put(row, at + 1, Face::new(style, Mark::None));
            }
            at += w;
        }
        while at < from + n {
            self.put(row, at, Face::new(style, Mark::None));
            at += 1;
        }
    }
    fn word(&mut self, row: usize, at: usize, t: &str, style: Style) {
        for c in t.chars() {
            self.sheet.knows(c);
        }
        let mark = if t.is_empty() {
            Mark::None
        } else {
            Mark::Word(self.sheet.word(t))
        };
        self.put(row, at, Face::new(style, mark));
    }
    fn put(&mut self, row: usize, at: usize, f: Face) {
        if let Some(c) = self.faces.get_mut(row * self.c.len + at) {
            *c = f;
        }
    }
    fn band(&mut self, rows: std::ops::Range<usize>, style: Style, id: u64) {
        for r in rows {
            for c in 0..self.c.len {
                self.put(r, c, Face::new(style, Mark::Print(id)));
            }
            if let Some(i) = self.rows.get_mut(r) {
                *i = RowId::Print(id);
            }
        }
    }

    /// One step on one row.
    fn step(&mut self, row: usize, st: &Story, i: usize, took: bool) {
        let Some(s) = st.steps.get(i) else { return };
        if let Some(r) = self.rows.get_mut(row) {
            *r = RowId::Step(s.seq, i);
        }
        let waits = st.needs.as_ref().is_some_and(|n| n.step == Some(i));
        let bright = s.open() || s.active;
        let tone = match s.kind {
            Kind::Prompt => Style::Cream,
            _ if s.failed() => Style::Wrong,
            _ if bright => Style::Plain,
            _ => Style::Old,
        };
        let words_tone = if tone == Style::Wrong {
            if bright { Style::Plain } else { Style::Old }
        } else {
            tone
        };
        let c = self.c;
        // Without a column for names a helper's time carries its colour.
        let helper = (s.agent > 0).then(|| Style::Crew(crew(s.agent)));
        let time_tone = helper.filter(|_| c.who.1 == 0).unwrap_or(words_tone);
        let time = if !took {
            words::clock(s.start_ms.saturating_sub(st.start_ms), c.time.1)
        } else if s.kind.is_work() {
            words::clock(s.took_ms(st.now_ms), c.time.1)
        } else {
            String::new()
        };
        self.text(row, c.time, &format!("{time:>w$}", w = c.time.1), time_tone);
        let verb = match s.kind {
            Kind::Prompt => "YOU ASKED".to_owned(),
            Kind::Web if !s.open() && s.verb != "Searching" => "READING".to_owned(),
            _ => caps(&s.verb),
        };
        self.text(row, c.what, &cut_end(&verb, c.what.1), words_tone);
        if c.who.1 > 0 {
            if s.kind == Kind::Prompt {
                self.word(row, c.who.0, "YOU", Style::Cream);
            } else {
                let name = st.agents.get(s.agent).map_or("", |a| a.name.as_str());
                self.word(
                    row,
                    c.who.0,
                    &cut_end(&caps(name), 12),
                    helper.unwrap_or(words_tone),
                );
            }
        }
        self.text(row, c.place, &place(st, s, c.place.1, c.who.1 == 0), tone);
        let (style, word) = if waits {
            (Style::Needs, "WAITING")
        } else if s.open() && st.quiet {
            (Style::Cream, "QUIET")
        } else if s.open() {
            (style_of(s.kind), doing(s.kind))
        } else if s.kind == Kind::Prompt {
            (Style::Cream, "ASKED")
        } else if s.failed() {
            (Style::Bad, "FAILED")
        } else if s.ok.is_none() {
            (Style::Cream, "STOPPED")
        } else {
            (Style::Done, "DONE")
        };
        self.word(row, c.status, word, style);
    }
}

pub fn doing(k: Kind) -> &'static str {
    match k {
        Kind::Read | Kind::Web => "READING",
        Kind::Search => "LOOKING",
        Kind::Edit => "EDITING",
        Kind::Run => "RUNNING",
        Kind::Spawn => "STARTING",
        Kind::Tool => "WORKING",
        _ => "THINKING",
    }
}

/// The widest column: what the step was about at its left, what came of it at its right. With
/// `named` a helper's name comes first (there is no column for it).
fn place(st: &Story, s: &Step, n: usize, named: bool) -> String {
    let result = match s.tests {
        Some(t) if t.failed > 0 && t.passed > 0 && n >= 30 => {
            format!("{} FAILED, {} PASSED", t.failed, t.passed)
        }
        _ => caps(&words::result(s)),
    };
    let r = flaps(&result);
    let (result, r) = if r + 8 > n {
        (String::new(), 0)
    } else {
        (result, r)
    };
    let room = if r > 0 { n - r - 1 } else { n };
    let who = st
        .agents
        .get(s.agent)
        .filter(|_| named && s.agent > 0)
        .map(|a| cut_end(&caps(&a.name), room / 3) + ": ")
        .unwrap_or_default();
    let (all, room) = (room, room.saturating_sub(flaps(&who)));
    let left = match s.kind {
        Kind::Read | Kind::Edit => cut_path(&caps(&s.full), room),
        Kind::Spawn => {
            let who = s
                .spawned
                .and_then(|i| st.agents.get(i))
                .map(|a| format!("{}: ", a.name))
                .unwrap_or_default();
            cut_end(&caps(&format!("{who}{}", s.target)), room)
        }
        Kind::Web => {
            let u = s.full.split_once("://").map_or(s.full.as_str(), |(_, r)| r);
            cut_end(
                &caps(u.trim_end_matches('/').trim_start_matches("www.")),
                room,
            )
        }
        Kind::Run => cut_end(&caps(&crate::story::one_line(&s.full)), room),
        _ => cut_end(&caps(&s.full), room),
    };
    let left = cut_end(&format!("{who}{left}"), all);
    if r == 0 {
        return left;
    }
    let gap = (n - r).saturating_sub(flaps(&left));
    format!("{left}{}{result}", " ".repeat(gap))
}

/// The steps the board lists: everything but the prompt that is above it anyway.
pub fn listed(st: &Story) -> Vec<usize> {
    let whole = st.steps.iter().filter(|s| s.kind == Kind::Prompt).count() > 1;
    (0..st.steps.len())
        .filter(|i| whole || st.steps[*i].kind != Kind::Prompt)
        .collect()
}

/// Rows of a coloured band of the summary.
fn band_rows(rows: usize) -> usize {
    (rows / 5).max(2)
}

pub struct Ask<'a> {
    pub page: usize,
    pub pages: Pages,
    pub list: &'a [usize],
    pub took: bool,
    pub board: Board,
    /// Rows the button's plate covers at the bottom.
    pub plate: f32,
    pub small: f32,
}

pub fn content(st: &Story, l: &Layout, sheet: &mut Sheet, a: &Ask) -> Content {
    let c = Cols::of(l);
    let mut w = Writer {
        sheet,
        c,
        faces: vec![Face::new(Style::Plain, Mark::None); c.len * l.rows],
        rows: vec![RowId::Empty; l.rows],
    };
    let mut print = None;
    let mut cut = false;
    let (pw, ph) = print_size(l);
    match st.mood {
        Mood::Needs if st.needs.is_some() && a.page + 1 == a.pages.count() => {
            let (p, whole) = question(st, pw, ph, a);
            cut = !whole;
            w.band(0..l.rows, Style::Plain, p.id);
            print = Some(p);
        }
        Mood::Empty => {
            let p = welcome(st, pw, ph, a);
            w.band(0..l.rows, Style::Plain, p.id);
            print = Some(p);
        }
        _ if a.pages.is_summary(a.page) => {
            let p = summary(st, l, pw, ph, a);
            let b = band_rows(l.rows);
            w.band(0..b, Style::Good, p.id);
            if st.totals.steps == 0 {
                w.band(b..l.rows, Style::Plain, p.id);
                print = Some(p);
                return Content {
                    faces: w.faces,
                    rows: w.rows,
                    time: c.time.1,
                    print,
                    cut,
                };
            }
            w.band(l.rows - b..l.rows, Style::Cream, p.id);
            print = Some(p);
            let mid = l.rows - 2 * b;
            files(&mut w, st, a, b, mid);
        }
        _ => {
            for (row, i) in a.pages.range(a.page).enumerate() {
                if let Some(i) = a.list.get(i) {
                    w.step(row, st, *i, a.took);
                }
            }
        }
    }
    Content {
        faces: w.faces,
        rows: w.rows,
        time: c.time.1,
        print,
        cut,
    }
}

/// The middle of the summary: the files that changed (each at its last edit), or the last steps.
fn files(w: &mut Writer, st: &Story, a: &Ask, from: usize, room: usize) {
    if room == 0 {
        return;
    }
    let mut last: Vec<(usize, usize)> = st
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.edits > 0)
        .filter_map(|(k, _)| {
            st.steps
                .iter()
                .rposition(|s| s.kind == Kind::Edit && s.file == Some(k))
                .map(|i| (i, k))
        })
        .collect();
    last.sort_unstable();
    if last.is_empty() {
        let steps: Vec<usize> = a
            .list
            .iter()
            .copied()
            .filter(|i| st.steps[*i].kind != Kind::Reply)
            .collect();
        let shown = &steps[steps.len().saturating_sub(room)..];
        for (r, i) in shown.iter().enumerate() {
            w.step(from + r, st, *i, a.took);
        }
        return;
    }
    // With room to spare every other row stays empty.
    let loose = last.len() * 2 <= room;
    let start = from + usize::from(loose);
    let fits = if loose { last.len() } else { room };
    let more = last.len().saturating_sub(fits);
    let keep = if more > 0 {
        fits - 1
    } else {
        fits.min(last.len())
    };
    for (r, (i, k)) in last.iter().take(keep).enumerate() {
        let row = start + if loose { r * 2 } else { r };
        w.step(row, st, *i, a.took);
        // The file's whole change, not only the last edit's.
        let (Some(f), n) = (st.files.get(*k), w.c.place) else {
            continue;
        };
        let count = words::delta(f.add, f.del);
        let name = cut_path(&caps(&f.path), n.1.saturating_sub(flaps(&count) + 1));
        let gap = n.1.saturating_sub(flaps(&name) + flaps(&count));
        w.text(
            row,
            n,
            &format!("{name}{}{count}", " ".repeat(gap)),
            Style::Plain,
        );
        w.text(row, w.c.what, "EDITED", Style::Old);
    }
    if more > 0 {
        let n = last.len() - keep;
        w.text(
            from + room - 1,
            w.c.place,
            &format!("AND {n} MORE FILES"),
            Style::Old,
        );
    }
}

/// A print's size: all the board's flaps and the posts between them.
pub fn print_size(l: &Layout) -> (f32, f32) {
    (
        l.status.right() - l.time.x.min(l.what.x),
        l.row_h * l.rows as f32,
    )
}

fn line(
    text: String,
    x: f32,
    y: f32,
    side: Side,
    cap: f32,
    ink: egui::Color32,
    max_w: f32,
) -> Line {
    Line {
        text,
        at: pos2(x, y),
        side,
        cap,
        font: GOTHIC,
        ink,
        max_w,
    }
}

fn summary(st: &Story, l: &Layout, w: f32, h: f32, a: &Ask) -> Print {
    let t = &st.totals;
    let band = l.row_h * band_rows(l.rows) as f32;
    let cap = band * 0.72;
    let pad = 12.0 * l.k.max(0.6);
    let white = rgb(a.board.colours(Style::Good).1);
    let dark = rgb(a.board.colours(Style::Cream).1);
    let mut lines = Vec::new();
    let top = band * 0.5 + cap * 0.5;
    let low = h - band * 0.5 + cap * 0.5;
    let plural = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "S" });
    let left = if t.files > 0 {
        format!("{} CHANGED", plural(t.files, "FILE"))
    } else if t.steps > 0 {
        "NO FILES CHANGED".to_owned()
    } else {
        "ANSWERED".to_owned()
    };
    lines.push(line(left, pad, top, Side::Left, cap, white, w * 0.55));
    let mut right = w - pad;
    for (sign, n) in [('\u{2212}', t.del), ('+', t.add)] {
        if t.files > 0 && n > 0 {
            let n = format!("{sign}{n}");
            let nw = measure(GOTHIC, &n, cap).min(w * 0.2);
            lines.push(line(n, right, top, Side::Right, cap, white, w * 0.2));
            right -= nw + cap * 0.75;
        }
    }
    let time = crate::story::clock(st.elapsed_ms());
    lines.push(line(time, w - pad, low, Side::Right, cap, dark, w * 0.25));
    let steps = plural(t.steps, "STEP");
    if t.steps == 0 {
        // Nothing but an answer: the question gets the board.
        if let Some(l) = lines.last_mut() {
            (l.at.y, l.ink) = (top, white);
        }
        let ink = rgb(a.board.colours(Style::Plain).1);
        let room = h - band;
        let mut cap = room * 0.3;
        while cap > 14.0 * a.small {
            let most = (room * 0.72 / (cap * 1.35)).floor().max(1.0) as usize;
            if let Some(rows) = Widths::of(&st.prompt, GOTHIC).wrap(cap, w * 0.92, most) {
                let used = cap * (1.35 * rows.len() as f32 - 0.35);
                let mut y = band + (room - used) / 2.0;
                for r in rows {
                    y += cap;
                    lines.push(line(r, w / 2.0, y, Side::Centre, cap, ink, w * 0.95));
                    y += cap * 0.35;
                }
                break;
            }
            cap *= 0.93;
        }
        return Print::new(w, h, lines);
    }
    match t.tests {
        Some(r) if r.failed > 0 => {
            lines.push(line(
                format!("{} FAILED", r.failed),
                pad,
                low,
                Side::Left,
                cap,
                rgb(if a.board == Board::Cream {
                    0xff9c86
                } else {
                    0xac2413
                }),
                w * 0.34,
            ));
            lines.push(line(
                steps,
                w * 0.58,
                low,
                Side::Centre,
                cap,
                dark,
                w * 0.28,
            ));
        }
        Some(r) if r.passed > 0 => {
            lines.push(line(
                format!("{} PASSED", r.passed),
                pad,
                low,
                Side::Left,
                cap,
                rgb(if a.board == Board::Cream {
                    0x9fe0ba
                } else {
                    0x174f36
                }),
                w * 0.34,
            ));
            lines.push(line(
                steps,
                w * 0.58,
                low,
                Side::Centre,
                cap,
                dark,
                w * 0.28,
            ));
        }
        _ => lines.push(line(steps, pad, low, Side::Left, cap, dark, w * 0.5)),
    }
    Print::new(w, h, lines)
}

fn welcome(st: &Story, w: f32, h: f32, a: &Ask) -> Print {
    let ink = a.board.ink(Style::Plain);
    let old = a.board.ink(Style::Old);
    let name = if st.project.is_empty() {
        "Ready".to_owned()
    } else {
        st.project.clone()
    };
    let mut cap = h * 0.34;
    let wide = measure(GOTHIC, &name, cap);
    if wide > w * 0.9 {
        cap = (cap * w * 0.9 / wide).max(h * 0.12);
    }
    let sub = (h * 0.055).max(12.0) * a.small;
    let mid = h * 0.5 + cap * 0.35;
    Print::new(
        w,
        h,
        vec![
            line(name, w / 2.0, mid, Side::Centre, cap, ink, w * 0.92),
            Line {
                text: "Ready for the first job".to_owned(),
                at: pos2(w / 2.0, mid - cap - sub * 1.3),
                side: Side::Centre,
                cap: sub,
                font: SEMI,
                ink: old,
                max_w: w * 0.9,
            },
            Line {
                text: "Ask for something in the chat".to_owned(),
                at: pos2(w / 2.0, mid + sub * 2.4),
                side: Side::Centre,
                cap: sub,
                font: SEMI,
                ink: old,
                max_w: w * 0.9,
            },
        ],
    )
}

/// How wide each letter of a text is, to break it into lines at any size.
struct Widths(Vec<(char, f32)>);

impl Widths {
    /// Widths add up letter by letter, which is close enough here.
    fn of(s: &str, face: crate::kit::Face) -> Widths {
        let l = crate::kit::text::outline(face, s, 100.0, 0.0);
        let k = 1.0 / l.cap.max(1.0);
        let at = |c: char, w: f32| if words::wide(c) { 1.5 } else { w * k };
        Widths(
            s.chars()
                .zip(&l.starts)
                .map(|(c, x)| (c, at(c, x.1)))
                .collect(),
        )
    }

    /// The width of one of the lines, at capitals `cap` high.
    fn wide(&self, cap: f32) -> f32 {
        self.0.iter().map(|x| x.1).sum::<f32>() * cap
    }

    /// Breaks the text into lines at most `w` wide at capitals `cap` high: at spaces, inside a
    /// word only when it is wider than a whole line. `None` when it takes more than `most` lines.
    fn wrap(&self, cap: f32, w: f32, most: usize) -> Option<Vec<String>> {
        let per = &self.0;
        let mut lines = Vec::new();
        let (mut from, mut i, mut used, mut space) = (0, 0, 0.0, None);
        while i < per.len() {
            let (c, cw) = per[i];
            if c == ' ' {
                space = Some(i);
            }
            if used + cw * cap > w && i > from {
                let (end, next) = match space {
                    Some(p) if p > from => (p, p + 1),
                    _ => (i, i),
                };
                lines.push(per[from..end].iter().map(|x| x.0).collect::<String>());
                if lines.len() >= most {
                    return None;
                }
                from = next;
                i = next;
                used = 0.0;
                space = None;
                continue;
            }
            used += cw * cap;
            i += 1;
        }
        lines.push(per[from..].iter().map(|x| x.0).collect());
        (lines.len() <= most).then_some(lines)
    }
}

/// The question, as large as it fits. Also whether all of it is there. A command stands in
/// letters of one width with its own spelling, line under line, so it can be read exactly.
fn question(st: &Story, w: f32, h: f32, a: &Ask) -> (Print, bool) {
    let ink = a.board.ink(Style::Plain);
    let old = a.board.ink(Style::Old);
    let Some(n) = &st.needs else {
        return (Print::new(w, h, Vec::new()), true);
    };
    let room = (h - a.plate).max(h * 0.3);
    let ask_cap = (room * 0.125).clamp(12.0 * a.small, 60.0);
    let who = if n.agent > 0 {
        st.agents
            .get(n.agent)
            .map(|a| format!("{}: ", a.name))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let top = room * 0.04 + ask_cap;
    let mut lines = vec![line(
        caps(&format!("{who}{}", n.ask)),
        w / 2.0,
        top,
        Side::Centre,
        ask_cap,
        ink,
        w * 0.94,
    )];

    // Why: one line, two when it is long.
    let mut why_cap = (room * 0.055).clamp(8.5, 22.0) * a.small;
    let whys = if n.why.is_empty() {
        Vec::new()
    } else {
        let per = Widths::of(&n.why, SEMI);
        let one = w * 0.94 / per.wide(1.0).max(0.01);
        // A little smaller is better than two lines.
        if one < why_cap {
            why_cap = one.max(why_cap * 0.75).max(8.5 * a.small).min(why_cap);
        }
        per.wrap(why_cap, w * 0.95, 2).unwrap_or_else(|| {
            let half = (0.95 * w / why_cap / 0.62) as usize;
            Widths::of(&cut_end(&n.why, half * 3 / 2), SEMI)
                .wrap(why_cap, w * 0.95, 2)
                .unwrap_or_else(|| vec![cut_end(&n.why, half)])
        })
    };
    let why_h = if whys.is_empty() {
        0.0
    } else {
        why_cap * (1.75 * whys.len() as f32 + 0.6)
    };

    let (face, lead) = if n.permission {
        (MONO_BOLD, 1.95)
    } else {
        (BOLD, 1.75)
    };
    let from = top + ask_cap * 0.42;
    let left = (room - from - why_h).max(20.0);
    // 11.5 points or more.
    let least = 7.4 * a.small;
    let width = w * 0.95;
    let mut text = n.what.clone();
    let mut whole = true;
    let (rows, cap) = loop {
        let per = Widths::of(&text, face);
        let mut cap = (left * 0.4).min(h * 0.16);
        let found = loop {
            // The letters under the line of the last row need room too.
            let most = ((left / cap - 1.45) / lead + 1.0).floor().max(0.0) as usize;
            if let Some(l) = per.wrap(cap, width, most.max(1)).filter(|_| most > 0) {
                break Some(l);
            }
            if cap <= least {
                break None;
            }
            cap = (cap * 0.95).max(least);
        };
        match found {
            Some(l) => break (l, cap),
            None => {
                whole = false;
                let n = flaps(&text);
                if n < 12 {
                    break (vec![text], least);
                }
                // The end of a command matters as much as its start.
                text = words::cut_middle(&text, n * 9 / 10);
            }
        }
    };
    let used = cap * (lead * (rows.len() as f32 - 1.0) + 1.0);
    // In the middle of the room it has.
    let mut y = from + ((left - used - cap * 0.45).max(0.0)) * 0.5 + cap;
    let widest = rows
        .iter()
        .map(|r| Widths::of(r, face).wide(cap))
        .fold(0.0, f32::max)
        .min(width);
    let one = rows.len() == 1 || !n.permission;
    for r in rows {
        lines.push(Line {
            text: r,
            at: pos2(if one { w / 2.0 } else { (w - widest) / 2.0 }, y),
            side: if one { Side::Centre } else { Side::Left },
            cap,
            font: face,
            ink,
            max_w: w * 0.97,
        });
        y += cap * lead;
    }
    let mut y = room - why_h + why_cap * 1.25;
    for r in whys {
        lines.push(Line {
            text: r,
            at: pos2(w / 2.0, y),
            side: Side::Centre,
            cap: why_cap,
            font: SEMI,
            ink: old,
            max_w: w * 0.96,
        });
        y += why_cap * 1.75;
    }
    (Print::new(w, h, lines), whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(s: &str, cap: f32, w: f32, most: usize) -> Option<Vec<String>> {
        Widths::of(s, GOTHIC).wrap(cap, w, most)
    }

    #[test]
    fn a_long_command_is_whole_and_exact_on_the_usual_board() {
        let events = crate::demo::Scene::Asks.events();
        let model = crate::demo::model_at(&events, 8.0);
        let session = crate::demo::Scene::Asks.session();
        let src = crate::story::Source {
            live: &model,
            shown: &model,
            session: &session,
            scope: crate::story::Scope::Task,
            now_ms: crate::demo::ms(8.0),
            replay: false,
        };
        let st = Story::build(&src, &mut crate::story::TestCache::default()).unwrap();
        let what = &st.needs.as_ref().unwrap().what;
        let ask = Ask {
            page: 0,
            pages: Pages {
                rows: 10,
                steps: 0,
                summary: false,
            },
            list: &[],
            took: false,
            board: Board::Black,
            plate: 160.0,
            small: 1.0,
        };
        let (p, whole) = question(&st, 880.0, 440.0, &ask);
        assert!(whole, "{p:?}");
        let mono: Vec<&Line> = p.lines.iter().filter(|l| l.font == MONO_BOLD).collect();
        let said: Vec<&str> = mono.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(&said.join(" "), what);
        // At least 16 points, and nothing under the button.
        assert!(mono.iter().all(|l| l.cap > 10.0), "{p:?}");
        assert!(p.lines.iter().all(|l| l.at.y < 280.0), "{p:?}");
        // Any size of board, and a question without a reason: never a panic.
        for (w, h) in [(60.0, 40.0), (400.0, 220.0), (3000.0, 1500.0)] {
            question(&st, w, h, &ask);
        }
    }

    #[test]
    fn long_commands_wrap_and_nothing_is_lost() {
        let s = "cargo test --workspace --all-features -- --nocapture --test-threads=1";
        let l = wrap(s, 20.0, 160.0, 12).unwrap();
        assert!(l.len() > 2, "{l:?}");
        assert_eq!(l.join(" "), s);
        assert!(wrap(s, 20.0, 160.0, 2).is_none());
        let word = "a".repeat(80);
        let l = wrap(&word, 20.0, 100.0, 40).unwrap();
        assert_eq!(l.concat(), word);
        assert_eq!(wrap("", 20.0, 100.0, 1).unwrap(), [""]);
    }
}
