//! Letters in the stone, names on the lead, and the sheet of plaster with the steps, the code or
//! the output.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Align2, Color32, Mesh, Painter, Pos2, Rect, Shape, Ui, pos2, vec2};

use super::light::Glass;
use crate::host::Cx;
use crate::kit::code::{CodeStyle, Syntax, TermStyle};
use crate::kit::path::Poly;
use crate::kit::text::{self, Font};
use crate::kit::{self, Face, Ink, Paint, Path, ease, fade, rgb, rgba};
use crate::story::{Kind, Mood, Step, Story};

pub const SERIF: Face = Face::new(Font::Grenze, 500);
pub const SEMI: Face = Face::new(Font::Grenze, 600);
pub const BOLD: Face = Face::new(Font::Grenze, 700);
pub const MONO: Face = Face::new(Font::Inconsolata, 500);
pub const MONO_BOLD: Face = Face::new(Font::Inconsolata, 700);

/// Letters let into the wall.
pub const CREAM: Color32 = rgb(0xf0ebe0);
/// Ink on plaster.
pub const INK: Color32 = rgb(0x1b1d22);
const BAD: Color32 = rgb(0xa50d20);
const GOOD: Color32 = rgb(0x0a5c40);
const LIVE: Color32 = rgb(0x173a9e);

/// Meshes kept from frame to frame, by what is on them.
#[derive(Default)]
pub struct Kept {
    items: HashMap<u64, (Arc<Mesh>, f32, u64)>,
    pass: u64,
}

impl Kept {
    pub fn tick(&mut self) {
        self.pass += 1;
        let now = self.pass;
        if self.items.len() > 48 {
            self.items.retain(|_, (_, _, used)| *used + 30 > now);
        }
    }
    fn get(&mut self, key: u64, make: impl FnOnce() -> (Arc<Mesh>, f32)) -> (Arc<Mesh>, f32) {
        let now = self.pass;
        let e = self.items.entry(key).or_insert_with(|| {
            let (m, w) = make();
            (m, w, now)
        });
        e.2 = now;
        (e.0.clone(), e.1)
    }
}

fn key(x: impl std::hash::Hash) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    BuildHasherDefault::<DefaultHasher>::default().hash_one(x)
}

fn faded(m: &Arc<Mesh>, a: f32, by: egui::Vec2) -> Arc<Mesh> {
    if a >= 0.999 && by == egui::Vec2::ZERO {
        return m.clone();
    }
    let mut m = (**m).clone();
    for v in &mut m.vertices {
        v.color = fade(v.color, a);
        v.pos += by;
    }
    Arc::new(m)
}

/// Text cut into the stone: a dark upper edge, a light lower one. Returns its box.
pub fn cut(
    p: &Painter,
    at: Pos2,
    anchor: Align2,
    t: &str,
    face: Face,
    size: f32,
    ink: Color32,
) -> Rect {
    let e = (size * 0.05).clamp(0.6, 1.5);
    let a = f32::from(ink.a()) / 255.0;
    text::put(
        p,
        at - vec2(0.0, e),
        anchor,
        t,
        face,
        size,
        rgba(0x08080c, 0.75 * a),
    );
    text::put(
        p,
        at + vec2(0.0, e * 0.7),
        anchor,
        t,
        face,
        size,
        rgba(0xffffff, 0.12 * a),
    );
    text::put(p, at, anchor, t, face, size, ink)
}

/// The same, on up to `rows` lines from the top left corner `at`. Returns the box.
#[allow(clippy::too_many_arguments)]
pub fn cut_wrapped(
    p: &Painter,
    at: Pos2,
    t: &str,
    face: Face,
    size: f32,
    lead: f32,
    w: f32,
    rows: usize,
    ink: Color32,
) -> Rect {
    let e = (size * 0.05).clamp(0.6, 1.5);
    let a = f32::from(ink.a()) / 255.0;
    let mut r = Rect::from_min_size(at, egui::Vec2::ZERO);
    for (dy, c) in [
        (-e, rgba(0x08080c, 0.75 * a)),
        (e * 0.7, rgba(0xffffff, 0.12 * a)),
        (0.0, ink),
    ] {
        let g = text::wrapped(p, t, face, size, lead, w, rows, c);
        r = Rect::from_min_size(at, g.size());
        p.galley(at + vec2(0.0, dy), g, c);
    }
    r
}

/// Big letters let into the wall as outlines, at most `w` wide, standing on the line at `base`.
/// Returns their width and size. Letters the face lacks: plain text of the largest safe size.
#[allow(clippy::too_many_arguments)]
pub fn carve(
    kept: &mut Kept,
    p: &Painter,
    base: Pos2,
    t: &str,
    size: f32,
    w: f32,
    ink: Color32,
    arrive: f32,
) -> f32 {
    let ppp = p.pixels_per_point();
    let (a, by) = (
        arrive.clamp(0.0, 1.0),
        vec2(0.0, (1.0 - arrive) * size * 0.1),
    );
    if !text::has_all(SEMI, t) {
        let size = size.min(56.0);
        let r = text::put_fit(
            p,
            base + by,
            Align2::LEFT_BOTTOM,
            t,
            SEMI,
            size,
            size * 0.4,
            w,
            fade(ink, a),
        );
        return r.width();
    }
    let k = key((
        "verb",
        t,
        size.to_bits(),
        w.to_bits(),
        base.x.to_bits(),
        base.y.to_bits(),
        ink.to_array(),
        ppp.to_bits(),
    ));
    let (m, width) = kept.get(k, || {
        let gap = -size * 0.0145;
        let l = text::outline(SEMI, t, size, gap);
        let (l, size) = if l.width > w {
            (
                text::outline(SEMI, t, size * w / l.width, gap * w / l.width),
                size * w / l.width,
            )
        } else {
            (l, size)
        };
        let mut i = Ink::new(ppp);
        let e = (size * 0.017).max(0.8);
        i.fill(&l.at(base + vec2(0.0, e * 1.6)), rgba(0xffffff, 0.10));
        i.fill(&l.at(base - vec2(0.0, e)), rgba(0x08080c, 0.80));
        let box_ = Rect::from_min_max(base - vec2(0.0, l.cap), base + vec2(l.width, size * 0.2));
        // The hollow is darker under its upper edge.
        i.fill(
            &l.at(base),
            Paint::down(box_, kit::blend(ink, rgb(0xb0a898), 0.30), ink),
        );
        (i.into_mesh(), l.width)
    });
    p.add(Shape::mesh(faded(&m, a, by)));
    width
}

// -------------------------------------------------------------------- names on the lead

/// What a step's pane says.
pub fn words(s: &Step) -> String {
    let t = &s.target;
    match s.kind {
        Kind::Read | Kind::Web => format!("{} {t}", if s.open() { "Reading" } else { "Read" }),
        Kind::Edit if !s.result.is_empty() => format!("{t} {}", s.result),
        Kind::Search | Kind::Run | Kind::Tool => {
            if s.open() {
                format!(
                    "{t}: {}",
                    if s.kind == Kind::Search {
                        "searching"
                    } else {
                        "running"
                    }
                )
            } else if s.result.is_empty() {
                t.clone()
            } else {
                format!("{t}: {}", s.result)
            }
        }
        _ => t.clone(),
    }
}

/// The place `d` along a line and the direction there; past its ends it goes straight on.
fn along(line: &Poly, len: f32, d: f32) -> (Pos2, egui::Vec2) {
    let (q, dir) = line.at(d.clamp(0.01, len - 0.01));
    (q + dir * (d - d.clamp(0.0, len)), dir)
}

/// A name on a line of lead that swells to carry it. `line` is in points, `h` half its height
/// where it is thickest.
#[allow(clippy::too_many_arguments)]
pub fn name_on_lead(
    kept: &mut Kept,
    p: &Painter,
    line: &[Pos2],
    at: f32,
    t: &str,
    size: f32,
    bad: bool,
    alpha: f32,
) {
    if alpha <= 0.01 || line.len() < 2 {
        return;
    }
    let line = Poly {
        pts: line.to_vec(),
        closed: false,
    };
    let len = line.length();
    let swell = size * 1.7;
    let room = (len - swell * 0.7).max(size * 3.0);
    let ink = if bad { rgb(0xffb8a2) } else { rgb(0xf3eee2) };
    let own = text::has_all(SEMI, t);
    let (t, size) = fit_outline(t, size, room, own, p);
    let first = line.pts.first().copied().unwrap_or_default();
    let ppp = p.pixels_per_point();
    let k = key((
        "name",
        &t,
        size.to_bits(),
        first.x.to_bits(),
        first.y.to_bits(),
        len.to_bits(),
        at.to_bits(),
        bad,
        ppp.to_bits(),
    ));
    let mut spot = None;
    let (m, _) = kept.get(k, || {
        let l = text::outline(SEMI, &t, size, size * 0.012);
        let w = if own {
            l.width
        } else {
            text::width(p, &t, SEMI, size)
        };
        let mid = (at * len).clamp(
            w / 2.0 + swell * 0.3,
            (len - w / 2.0 - swell * 0.3).max(w / 2.0 + swell * 0.3),
        );
        let mut i = Ink::new(ppp);
        i.fill(&banner(&line, len, mid, w, swell, size), rgb(0x1b1d21));
        i.stroke(&banner(&line, len, mid, w, swell, size), 0.8, rgb(0x4a4e55));
        if own {
            // Letters stand on a line a little below the middle of the lead.
            let down = l.cap * 0.44;
            let bent = l.path.map(|q| {
                let (o, d) = along(&line, len, mid - w / 2.0 + q.x);
                o - d.rot90() * (q.y + down)
            });
            i.fill(&bent, ink);
        }
        (i.into_mesh(), mid)
    });
    p.add(Shape::mesh(faded(&m, alpha, egui::Vec2::ZERO)));
    if !own {
        spot = Some(at * len);
    }
    if let Some(mid) = spot {
        // Another script: plain text, turned to the middle of its line.
        let (o, d) = along(&line, len, mid);
        text::put_turned(
            p,
            o,
            Align2::CENTER_CENTER,
            d.angle(),
            text::galley(p, &t, SEMI, size, fade(ink, alpha)),
            fade(ink, alpha),
        );
    }
}

fn banner(line: &Poly, len: f32, mid: f32, w: f32, swell: f32, size: f32) -> Path {
    let (mut up, mut down) = (Vec::new(), Vec::new());
    let full = w + 2.0 * swell;
    #[allow(clippy::cast_precision_loss)]
    for i in 0..=48 {
        let s = mid - full / 2.0 + full * i as f32 / 48.0;
        if s < 0.0 || s > len {
            continue;
        }
        let e = ((s - mid).abs() - w / 2.0).max(0.0) / swell;
        let h = size * (0.10 + 0.57 * (1.0 - ease::both(e)));
        let (o, d) = along(line, len, s);
        up.push(o + d.rot90() * h);
        down.push(o - d.rot90() * h);
    }
    up.extend(down.into_iter().rev());
    Path::poly(&up, true)
}

/// Shortens `t` until it fits `room`; the size gives way a little first.
fn fit_outline(t: &str, size: f32, room: f32, own: bool, p: &Painter) -> (String, f32) {
    if !own {
        return text::fit(p, t, SEMI, size, size * 0.85, room);
    }
    let width = |t: &str, s: f32| text::outline(SEMI, t, s, s * 0.012).width;
    let w = width(t, size);
    if w <= room {
        return (t.to_owned(), size);
    }
    let s = (size * room / w).max(size * 0.85).max(11.0_f32.min(size));
    if width(t, s) <= room {
        return (t.to_owned(), s);
    }
    let chars: Vec<char> = t.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let m = usize::midpoint(lo, hi + 1);
        let cut: String = chars[..m].iter().collect::<String>().trim_end().to_owned() + "\u{2026}";
        if width(&cut, s) <= room {
            lo = m
        } else {
            hi = m - 1
        }
    }
    (
        chars[..lo].iter().collect::<String>().trim_end().to_owned() + "\u{2026}",
        s,
    )
}

/// A flat bar of lead across a side window, with one or two lines.
pub fn bar(p: &Painter, r: Rect, lines: &[&str], size: f32, bad: bool, alpha: f32) {
    if alpha <= 0.01 {
        return;
    }
    p.rect_filled(r, 0.0, rgba(0x1b1d21, alpha));
    p.rect_stroke(
        r,
        0.0,
        egui::Stroke::new(0.8, rgba(0x4a4e55, alpha)),
        egui::StrokeKind::Inside,
    );
    let ink = fade(if bad { rgb(0xffb8a2) } else { rgb(0xf3eee2) }, alpha);
    #[allow(clippy::cast_precision_loss)]
    let step = r.height() / lines.len().max(1) as f32;
    for (i, l) in lines.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let y = r.top() + step * (i as f32 + 0.5);
        text::put_fit(
            p,
            pos2(r.center().x, y),
            Align2::CENTER_CENTER,
            l,
            SEMI,
            size,
            size * 0.86,
            r.width() - 6.0,
            ink,
        );
    }
}

// -------------------------------------------------------------------- the sheet of plaster

/// What the sheet shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Steps,
    Code,
    Output,
    Finds,
}

/// The page that fits the moment.
pub fn page_of(story: &Story) -> Page {
    if !matches!(story.mood, Mood::Working) {
        return Page::Steps;
    }
    let code = story.code().and_then(|c| c.step);
    let term = story.term.as_ref().map(|t| t.step);
    let finds = story
        .finds
        .as_ref()
        .filter(|f| !f.items.is_empty())
        .map(|f| f.step);
    match story.now.kind {
        Kind::Edit if code.is_some() => return Page::Code,
        Kind::Run if term.is_some() && story.now.step == term => return Page::Output,
        Kind::Search if finds.is_some() && story.now.step == finds => return Page::Finds,
        _ => {}
    }
    // Between steps the last thing worth reading stays.
    [
        (code, Page::Code),
        (term, Page::Output),
        (finds, Page::Finds),
    ]
    .into_iter()
    .filter_map(|(s, p)| s.map(|s| (s, p)))
    .max_by_key(|(s, _)| *s)
    .map_or(Page::Steps, |(_, p)| p)
}

/// How the sheet is drawn.
pub struct Sheet<'a> {
    pub rect: Rect,
    /// Points per design unit, for its letters.
    pub k: f32,
    pub glass: &'a Glass,
}

/// The step in the past tense, or the present while it runs.
pub fn did(s: &Step) -> &'static str {
    if s.open() && s.kind != Kind::Prompt {
        return s.kind.doing();
    }
    match s.kind {
        Kind::Prompt => "You asked",
        Kind::Think => "Thought",
        Kind::Read | Kind::Web => "Read",
        Kind::Search => "Searched",
        Kind::Spawn => "Started",
        Kind::Edit => "Edited",
        Kind::Run => "Ran",
        Kind::Tool => "Used",
        Kind::Reply => "Finished",
    }
}

impl Sheet<'_> {
    fn u(&self, v: f32) -> f32 {
        v * self.k
    }
    /// A size of letters, never too small to read.
    fn size(&self, cx: &Cx, v: f32, min: f32) -> f32 {
        ((v * self.k).max(min) * cx.small).max(11.0)
    }

    /// The title row; returns the box under it.
    fn head(
        &self,
        p: &Painter,
        cx: &Cx,
        title: &str,
        stat: &str,
        stat_ink: Color32,
        right: f32,
    ) -> Rect {
        let pad = self.u(18.0).clamp(9.0, 24.0);
        let r = self.rect.shrink2(vec2(pad, self.u(12.0).max(6.0)));
        let size = self.size(cx, 17.0, 12.0);
        let y = r.top() + size * 0.8;
        let mut edge = r.right() - right;
        if !stat.is_empty() {
            let b = text::put(
                p,
                pos2(edge, y),
                Align2::RIGHT_CENTER,
                stat,
                SEMI,
                size,
                stat_ink,
            );
            edge = b.left() - self.u(12.0);
        }
        text::put_fit(
            p,
            pos2(r.left(), y),
            Align2::LEFT_CENTER,
            title,
            MONO_BOLD,
            size,
            size * 0.8,
            (edge - r.left()).max(20.0),
            INK,
        );
        let line = y + size * 0.95;
        p.hline(
            r.x_range(),
            line,
            egui::Stroke::new((self.k * 1.5).max(1.0), rgba(0x14161c, 0.35)),
        );
        Rect::from_min_max(pos2(r.left(), line + self.u(12.0).max(5.0)), r.max)
    }

    /// Draws `page`, with the files at its foot. `toggle` is the label of the link that turns the
    /// page over; returns whether it was pressed.
    pub fn show(
        &self,
        ui: &mut Ui,
        cx: &mut Cx,
        page: Page,
        toggle: Option<&str>,
        files: bool,
        scroll: &mut f32,
    ) -> bool {
        let story = cx.story;
        let p = ui.painter().clone();
        let mut pressed = false;
        let mut right = 0.0;
        if let Some(label) = toggle {
            let pad = self.u(18.0).clamp(9.0, 24.0);
            let size = self.size(cx, 16.0, 12.0);
            let at = pos2(
                self.rect.right() - pad,
                self.rect.top() + self.u(12.0).max(6.0) + self.size(cx, 17.0, 12.0) * 0.8,
            );
            let b = text::put(&p, at, Align2::RIGHT_CENTER, label, SEMI, size, INK);
            let r = kit::hit(
                ui,
                b.expand2(vec2(5.0, 6.0)),
                ("page", self.rect.left() as i32),
                label,
            );
            p.hline(
                b.x_range(),
                b.bottom() - size * 0.12,
                egui::Stroke::new(if r.hovered() { 2.0 } else { 1.2 }, INK),
            );
            pressed = r.clicked();
            right = b.width() + self.u(14.0).max(8.0);
        }
        let mut body = match page {
            Page::Steps => {
                let title = if story.steps.is_empty() {
                    "No steps yet"
                } else {
                    "Every step so far"
                };
                let stat = match story.mood {
                    Mood::Done => format!(
                        "{} from start to finish",
                        crate::story::clock(story.elapsed_ms())
                    ),
                    _ => String::new(),
                };
                self.head(&p, cx, title, &stat, INK, right)
            }
            Page::Code => {
                let c = story.code();
                let stat = c
                    .map(|c| {
                        if c.removed > 0 {
                            format!("+{} \u{2212}{}", c.added, c.removed)
                        } else {
                            format!("+{}", c.added)
                        }
                    })
                    .unwrap_or_default();
                self.head(&p, cx, c.map_or("", |c| &c.path), &stat, INK, right)
            }
            Page::Output => {
                let t = story.term.as_ref();
                let (stat, ink) = match t {
                    Some(t) if asked(story, t.step) => ("not started", INK),
                    Some(t) if t.open => ("running", INK),
                    Some(t) if t.ok == Some(false) => ("failed", BAD),
                    Some(t) if t.ok == Some(true) => ("passed", GOOD),
                    _ => ("stopped", INK),
                };
                self.head(&p, cx, t.map_or("", |t| &t.cmd), stat, ink, right)
            }
            Page::Finds => {
                let f = story.finds.as_ref();
                let n = f.map_or(0, |f| f.items.len());
                self.head(
                    &p,
                    cx,
                    f.map_or("", |f| &f.query),
                    &format!("{n} result{}", if n == 1 { "" } else { "s" }),
                    INK,
                    right,
                )
            }
        };
        if files && !story.files.is_empty() && self.rect.height() > 210.0 {
            let foot = self.files(&p, cx, body);
            body.max.y = foot - self.u(8.0);
        } else {
            body.max.y -= self.u(4.0);
        }
        match page {
            Page::Steps => self.steps(ui, &p, cx, body, scroll),
            Page::Code => self.code(&p, cx, body),
            Page::Output => {
                let rest = self.output(&p, cx, body);
                // While a command has printed nothing, the steps before it fill the sheet (they
                // have their own where there are two).
                if toggle.is_some() && rest.height() > self.size(cx, 16.0, 12.0) * 5.0 {
                    p.hline(
                        rest.x_range(),
                        rest.top(),
                        egui::Stroke::new(1.0, rgb(0x8d8f94)),
                    );
                    let list = rest.with_min_y(rest.top() + self.u(10.0));
                    self.steps(ui, &p, cx, list, scroll);
                }
            }
            Page::Finds => self.finds(&p, cx, body),
        }
        pressed
    }

    fn code(&self, p: &Painter, cx: &mut Cx, r: Rect) {
        let Some(c) = cx.story.code().cloned() else {
            return;
        };
        // As large as the lines on show allow.
        let from = c.changed.0.saturating_sub(2).min(c.lines.len());
        let on_show = &c.lines[from..];
        let longest = on_show
            .iter()
            .map(|l| l.chars().count())
            .max()
            .unwrap_or(0)
            .max(1);
        #[allow(clippy::cast_precision_loss)]
        let want = (r.height() / (on_show.len().max(1) as f32 * 1.37))
            .min(r.width() / (longest as f32 * 0.505));
        let least = self.size(cx, 15.0, 11.5);
        let style = CodeStyle {
            face: MONO,
            size: want.clamp(least, self.size(cx, 21.0, 12.0).max(least)),
            lead: 1.36,
            syntax: Syntax {
                plain: INK,
                keyword: rgb(0x173a9e),
                string: rgb(0x9c1023),
                number: rgb(0x7a4400),
                comment: rgb(0x55585f),
                function: INK,
                types: rgb(0x0a5648),
                punct: rgb(0x33363d),
            },
            numbers: None,
            wash: None,
            caret: rgb(0xc0152a),
        };
        kit::code::code(p, r, &c, &style, cx);
    }

    /// The output, or the command alone while there is none. Returns what is left below it.
    fn output(&self, p: &Painter, cx: &mut Cx, r: Rect) -> Rect {
        let story = cx.story;
        let Some(t) = &story.term else {
            return Rect::NOTHING;
        };
        let mut r = r;
        // The verdict in large letters under the lines.
        if let Some(s) = t.tests.filter(|_| !t.open && t.shown >= t.lines.len()) {
            let (words, ink) = if s.failed > 0 {
                (format!("{} failed, {} passed", s.failed, s.passed), BAD)
            } else {
                (format!("{} passed", s.passed), GOOD)
            };
            let size = self.u(44.0).clamp(18.0, 52.0);
            if r.height() > size * 4.0 {
                let age = story
                    .steps
                    .get(t.step)
                    .and_then(|s| s.off)
                    .unwrap_or(crate::story::SETTLED);
                let a = ease::out(cx.t01(age, 0.35, 0.4));
                r.max.y -= size * 1.35;
                text::put_fit(
                    p,
                    pos2(r.left(), r.bottom() + size * 0.7 + (1.0 - a) * 6.0),
                    Align2::LEFT_CENTER,
                    &words,
                    SEMI,
                    size,
                    size * 0.6,
                    r.width(),
                    fade(ink, a),
                );
            }
        }
        if t.lines.is_empty() {
            // Nothing to read yet: the whole command, and what it is for.
            let step = story.steps.get(t.step);
            let whole = step.map_or(&t.cmd, |s| if s.full.is_empty() { &t.cmd } else { &s.full });
            let state = if asked(story, t.step) {
                "Starts when you allow it"
            } else if t.open {
                "Waiting for its output"
            } else {
                "It printed nothing"
            };
            let mut y = r.top();
            for (text, face, size, rows, ink) in [
                (whole.as_str(), MONO_BOLD, self.size(cx, 25.0, 13.0), 5, INK),
                (t.why.as_str(), SEMI, self.size(cx, 23.0, 13.0), 3, INK),
                (state, SERIF, self.size(cx, 20.0, 13.0), 1, rgb(0x474a52)),
            ] {
                if text.is_empty() || y + size > r.bottom() {
                    continue;
                }
                let g = text::wrapped(p, text, face, size, 1.25, r.width(), rows, ink);
                let h = g.size().y;
                p.with_clip_rect(r.intersect(p.clip_rect()))
                    .galley(pos2(r.left(), y), g, ink);
                y += h + size * 0.55;
            }
            return r.with_min_y(y + self.u(6.0));
        }
        // Few lines are set large; many get smaller before the oldest leave.
        #[allow(clippy::cast_precision_loss)]
        let want = r.height() / (t.lines.len() as f32 * 1.6);
        let size = want.clamp(self.size(cx, 14.5, 11.5), self.size(cx, 22.0, 12.0));
        let style = TermStyle {
            face: MONO,
            size,
            lead: if want > size { 1.75 } else { 1.4 },
            ink: INK,
            good: GOOD,
            bad: BAD,
        };
        kit::code::term(p, r, t, &style);
        Rect::NOTHING
    }

    fn finds(&self, p: &Painter, cx: &mut Cx, r: Rect) {
        let Some(f) = &cx.story.finds else { return };
        let size = self.size(cx, 18.0, 12.5);
        let row = size * 2.75;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        for (i, (title, url)) in f
            .items
            .iter()
            .take((r.height() / row).max(1.0) as usize)
            .enumerate()
        {
            let y = r.top() + row * i as f32;
            diamond(
                p,
                pos2(r.left() + size * 0.45, y + size * 0.62),
                size * 0.34,
                self.glass.mark(Kind::Search),
            );
            let x = r.left() + size * 1.35;
            text::put_fit(
                p,
                pos2(x, y),
                Align2::LEFT_TOP,
                title,
                SEMI,
                size,
                size,
                r.right() - x,
                INK,
            );
            text::put_fit(
                p,
                pos2(x, y + size * 1.25),
                Align2::LEFT_TOP,
                crate::story::host(url),
                MONO,
                size * 0.82,
                size * 0.82,
                r.right() - x,
                rgb(0x474a52),
            );
        }
    }

    /// Files at the foot; returns the top of their box.
    fn files(&self, p: &Painter, cx: &Cx, r: Rect) -> f32 {
        let story = cx.story;
        let size = self.size(cx, 17.0, 11.5);
        let row = size * 1.3;
        let columns = if r.width() > size * 44.0 { 3 } else { 2 };
        let rows = story.files.len().min(6).div_ceil(columns);
        #[allow(clippy::cast_precision_loss)]
        let top = r.bottom() - row * rows as f32 - self.u(4.0);
        p.hline(
            r.x_range(),
            top - self.u(4.0),
            egui::Stroke::new((self.k * 1.5).max(1.0), rgba(0x14161c, 0.35)),
        );
        // The six touched last, each keeping its place in the order they came.
        let mut order: Vec<usize> = (0..story.files.len()).collect();
        order.sort_by_key(|i| {
            std::cmp::Reverse((story.files[*i].active.is_some(), story.files[*i].step))
        });
        let hidden = order.len().saturating_sub(6);
        order.truncate(if hidden > 0 { 5 } else { 6 });
        order.sort_unstable();
        let gap = self.u(26.0).max(14.0);
        #[allow(clippy::cast_precision_loss)]
        let w = (r.width() - gap * (columns - 1) as f32) / columns as f32;
        let slot = |n: usize| {
            #[allow(clippy::cast_precision_loss)]
            let (c, y) = ((n / rows) as f32, (n % rows) as f32);
            pos2(r.left() + c * (w + gap), top + row * (y + 0.55))
        };
        for (n, i) in order.iter().enumerate() {
            let f = &story.files[*i];
            let at = slot(n);
            let (ink, face) = if f.active.is_some() {
                (LIVE, BOLD)
            } else {
                (INK, SERIF)
            };
            let what = match (f.edits > 0, f.del > 0) {
                (true, true) => format!("+{} \u{2212}{}", f.add, f.del),
                (true, false) => format!("+{}", f.add),
                _ => "read".to_owned(),
            };
            let b = text::put(
                p,
                at + vec2(w, 0.0),
                Align2::RIGHT_CENTER,
                &what,
                SEMI,
                size,
                ink,
            );
            text::put_fit(
                p,
                at,
                Align2::LEFT_CENTER,
                &f.name,
                face,
                size,
                size * 0.9,
                w - b.width() - 8.0,
                ink,
            );
        }
        if hidden > 0 {
            text::put(
                p,
                slot(5),
                Align2::LEFT_CENTER,
                &format!("{} more files", hidden + 1),
                SERIF,
                size,
                rgb(0x474a52),
            );
        }
        top - self.u(8.0)
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn steps(&self, ui: &mut Ui, p: &Painter, cx: &mut Cx, r: Rect, scroll: &mut f32) {
        let story = cx.story;
        if story.steps.is_empty() {
            let size = self.size(cx, 23.0, 13.5);
            let g = text::wrapped(
                p,
                "Each step lights a pane of the window, and is written here.",
                SERIF,
                size,
                1.35,
                r.width(),
                5,
                rgb(0x33363d),
            );
            p.galley(r.min, g, INK);
            return;
        }
        // The closing words are on the wall already.
        let list: Vec<usize> = (0..story.steps.len())
            .filter(|i| story.steps[*i].kind != Kind::Reply)
            .collect();
        let n = list.len();
        // Large while the list is short; the letters shrink before the oldest steps leave.
        let mut size = self.size(cx, 23.0, 13.5);
        for v in [23.0, 21.0, 19.5, 18.0, 16.5, 15.5, 14.5] {
            size = self.size(cx, v, 11.5).min(size);
            if size * 1.24 * n as f32 <= r.height() {
                break;
            }
        }
        let row = (r.height() / n as f32).clamp(size * 1.24, size * 1.75);
        let fits = ((r.height() / row + 0.01) as usize).max(1);
        // The newest steps show; the wheel goes back to older ones.
        let most = n.saturating_sub(fits) as f32;
        let over = ui.rect_contains_pointer(self.rect);
        if over && most > 0.0 {
            *scroll += ui.input(|i| i.smooth_scroll_delta().y) / row;
        }
        *scroll = scroll.clamp(0.0, most);
        let first = n.saturating_sub(fits + scroll.round() as usize);
        let more = first > 0;
        let clip = p.with_clip_rect(r.expand2(vec2(4.0, 0.0)));
        let mark = size * 0.36;
        let x1 = r.left() + size * 1.25;
        let x2 = x1 + size * 5.6;
        for (y, i) in list[first..(first + fits).min(n)].iter().enumerate() {
            let s = &story.steps[*i];
            let at = r.top() + row * (y as f32 + 0.5);
            if more && y == 0 {
                text::put(
                    &clip,
                    pos2(x1, at),
                    Align2::LEFT_CENTER,
                    &format!("{} earlier steps", first + 1),
                    SERIF,
                    size * 0.94,
                    rgb(0x474a52),
                );
                continue;
            }
            let line = Rect::from_min_max(
                pos2(r.left() - 4.0, at - row / 2.0),
                pos2(r.right() + 4.0, at + row / 2.0),
            );
            let tip = if s.full.is_empty() {
                &s.target
            } else {
                &s.full
            };
            let hit = kit::hit(ui, line, ("step", s.seq), &format!("{}: {tip}", did(s)));
            if hit.hovered() {
                clip.rect_filled(line, 2.0, rgba(0x14161c, 0.09));
            }
            if hit.clicked() {
                cx.seek_step(*i);
            }
            let come = ease::out(cx.t01(s.on, 0.0, 0.25));
            let asks = story.needs.as_ref().is_some_and(|n| n.step == Some(*i));
            let live = s.open();
            let (soft, face) = if live { (BOLD, BOLD) } else { (SERIF, SERIF) };
            let ink = fade(INK, come);
            diamond(
                &clip,
                pos2(r.left() + mark, at),
                mark * come,
                if asks {
                    Color32::WHITE
                } else {
                    self.glass.mark(s.kind)
                },
            );
            text::put_fit(
                &clip,
                pos2(x1, at),
                Align2::LEFT_CENTER,
                if asks { "Asks for" } else { did(s) },
                soft,
                size,
                size * 0.8,
                x2 - x1 - 4.0,
                ink,
            );
            let end = if asks {
                "waits for you"
            } else if live {
                "now"
            } else {
                s.result.as_str()
            };
            let mut edge = r.right();
            if !end.is_empty() {
                let b = text::put(
                    &clip,
                    pos2(edge, at),
                    Align2::RIGHT_CENTER,
                    end,
                    SEMI,
                    size,
                    if s.failed() { BAD } else { ink },
                );
                edge = b.left() - size * 0.6;
            }
            let mut x = x2;
            if s.agent != 0
                && let Some(a) = story.agents.get(s.agent)
            {
                let b = text::put_fit(
                    &clip,
                    pos2(x, at),
                    Align2::LEFT_CENTER,
                    &a.name,
                    SEMI,
                    size * 0.94,
                    size * 0.94,
                    (edge - x) * 0.36,
                    rgba(0x474a52, come),
                );
                x = b.right() + size * 0.45;
            }
            // The whole path when there is room for it.
            let room = (edge - x).max(10.0);
            let whole = matches!(s.kind, Kind::Read | Kind::Edit | Kind::Run)
                && !s.full.is_empty()
                && s.full.len() < 90
                && !s.full.contains('\n')
                && text::width(&clip, &s.full, face, size) <= room;
            text::put_fit(
                &clip,
                pos2(x, at),
                Align2::LEFT_CENTER,
                if whole { &s.full } else { &s.target },
                face,
                size,
                (size * 0.8).max(11.0),
                room,
                ink,
            );
        }
    }
}

/// The mark of a step: a small pane of its colour.
pub fn diamond(p: &Painter, c: Pos2, r: f32, ink: Color32) {
    if r <= 0.2 {
        return;
    }
    p.add(Shape::convex_polygon(
        [vec2(0.0, -r), vec2(r, 0.0), vec2(0.0, r), vec2(-r, 0.0)]
            .map(|v| c + v * 1.2)
            .to_vec(),
        ink,
        egui::Stroke::new((r * 0.2).clamp(0.8, 1.5), rgb(0x15171b)),
    ));
}

/// Whether this step has not begun: it waits for the user's word.
fn asked(story: &Story, step: usize) -> bool {
    story
        .needs
        .as_ref()
        .is_some_and(|n| n.permission && n.step == Some(step))
}
