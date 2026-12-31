//! The small form: a station sign with the line running through it. The train stays put and the
//! line slides past.

use egui::{Align2, Color32, Pos2, Rect, Ui, Vec2, pos2, vec2};

use super::draw::{self, BLACK, Cars, HEAVY, MONO_BOLD, Palette, Pen, SEMI, SIGNAL};
use super::plan::{self, Fold, Plan};
use super::sign::{self, Kit, Mode, Say};
use crate::host::{Cx, LookAction, clock_of};
use crate::kit::{Glide, Ink, Path, ease, fade, text};
use crate::story::{Kind, Mood, Needs, Story};

/// Units from one stop to the next.
const GAP: f32 = 78.0;

/// A stop on the straight line.
#[derive(Clone, Copy)]
struct Bead {
    kind: Kind,
    failed: bool,
    /// The step it began with.
    step: Option<usize>,
}

/// The line as it was last read.
#[derive(Default)]
pub struct Row {
    key: Option<(u64, u64)>,
    beads: Vec<Bead>,
    /// (from, to) of each stretch with a white core.
    cores: Vec<(usize, usize)>,
    /// Helpers: agent, where they left and came back.
    side: Vec<(usize, usize, Option<usize>)>,
    now: usize,
    /// Where the train stands: at `now`, or one stop on when that one is closed.
    goal: f32,
    at: Glide,
}

impl Row {
    fn read(&mut self, story: &Story) {
        let key = (story.task_id, story.rev);
        if self.key == Some(key) {
            return;
        }
        self.key = Some(key);
        let p: Plan = plan::plan(story, Fold::Same);
        self.beads.clear();
        self.cores.clear();
        let mut at = vec![0; p.stops.len()];
        let current = story.agents.first().and_then(|a| a.step);
        self.now = 0;
        let mut close: Option<(usize, usize, usize)> = None;
        let finish = |beads: &mut Vec<Bead>,
                      cores: &mut Vec<(usize, usize)>,
                      c: (usize, usize, usize),
                      now: &mut usize| {
            let s = &p.stops[c.0];
            cores.push((c.2, beads.len()));
            if current.is_some_and(|c| s.steps.last() == Some(&c)) {
                *now = beads.len();
            }
            beads.push(Bead {
                kind: s.kind,
                failed: false,
                step: s.steps.last().copied(),
            });
        };
        for (i, s) in p.stops.iter().enumerate().filter(|(_, s)| s.agent == 0) {
            if let Some(c) = close
                && i > c.1
            {
                finish(&mut self.beads, &mut self.cores, c, &mut self.now);
                close = None;
            }
            at[i] = self.beads.len();
            let again = p.detours.iter().find(|d| d.at == i);
            if let Some(d) = again {
                if d.closed {
                    close = Some((i, d.inner.last().copied().unwrap_or(i), at[i]));
                } else if !d.given_up {
                    self.cores.push((at[i], usize::MAX));
                }
            }
            if current.is_some_and(|c| s.steps.contains(&c)) {
                self.now = at[i];
            }
            self.beads.push(Bead {
                kind: s.kind,
                failed: s.failed,
                step: s.steps.first().copied(),
            });
        }
        if let Some(c) = close {
            finish(&mut self.beads, &mut self.cores, c, &mut self.now);
        }
        let shut = current
            .and_then(|c| p.stops.get(*p.of_step.get(c)?))
            .is_some_and(|s| s.shut);
        self.goal = self.now as f32 + if shut { 1.0 } else { 0.0 };
        self.cores
            .extend(p.fixing.iter().map(|(a, b)| (at[*a], at[*b])));
        self.side = p
            .branches
            .iter()
            .map(|b| (b.agent, at[b.from], b.to.map(|t| at[t])))
            .collect();
    }
}

/// Draws the small form in `rect`.
pub fn hud(
    ui: &mut Ui,
    rect: Rect,
    pal: &Palette,
    kit: &mut Kit,
    cars: &Cars,
    row: &mut Row,
    cx: &mut Cx,
) {
    let story = cx.story;
    let u = (rect.width() / 460.0)
        .min(rect.height() / 150.0)
        .clamp(0.72, 1.35);
    let line = rect.height() < 96.0;
    let m = if line { 0.7 } else { u };
    let r = Rect::from_min_max(rect.min + vec2(5.0, 3.0) * m, rect.max - vec2(5.0, 9.0) * m);
    row.read(story);
    let to = row.goal;
    let at = row.at.to(cx, to, 0.13, 0.004);
    let p = ui.painter().clone();
    let shade =
        |c: Color32| draw::soft_shadow(&p, r.translate(vec2(1.0, 4.0) * m), 13.0 * u, 7.0 * m, c);
    if story.mood == Mood::Needs
        && let Some(n) = &story.needs
    {
        shade(fade(Color32::from_rgb(15, 35, 50), 0.45));
        needs(ui, r, u, line, n, kit, cx);
        return;
    }
    shade(fade(Color32::from_rgb(15, 35, 50), 0.4 * cx.opacity));
    let mut say = sign::say(story, None);
    let tall = r.height() / u > 190.0;
    if say.mode == Mode::Totals && !tall && !say.sub.is_empty() && say.name.chars().count() < 14 {
        // "Done." alone says little: what follows comes along.
        say.name = format!("{} {}", say.name, say.sub.replace('\n', " "));
    } else if say.mode == Mode::Totals && tall && say.name.chars().count() > 64 {
        // A long reply gets the room below what was asked.
        say.sub = format!("{} {}", say.name, say.sub);
        say.name.clone_from(&story.prompt);
    }
    let c = if say.agent == 0 {
        pal.sign
    } else {
        pal.line(say.agent)
    };
    let on = if say.agent == 0 {
        pal.on_sign
    } else {
        draw::on(c)
    };
    let glass = Color32::from_rgba_unmultiplied(
        c.r(),
        c.g(),
        c.b(),
        (cx.opacity.clamp(0.0, 1.0) * 255.0) as u8,
    );
    if story.replay && story.mood != Mood::Empty {
        say.verb = format!("Earlier: {}", say.verb);
    }
    let id = draw::key(&(draw::bits(r), glass.to_array()));
    let plate = kit.keep.get("hud-sign", id, &p, |ink| {
        draw::enamel(ink, r, 13.0 * u, u.min(1.0), glass, true)
    });
    p.add(plate);
    if line {
        one_line(ui, r, &say, (c, on), pal, kit, cx);
        return;
    }
    let full = matches!(say.mode, Mode::Code(_) | Mode::Output | Mode::Trouble);
    let bed_h = if tall && !full {
        // Nothing else to show: the line gets the room.
        (r.height() / u - 79.0 - if say.mode == Mode::Totals { 84.0 } else { 46.0 })
            .clamp(64.0, 150.0)
    } else if tall {
        64.0
    } else {
        (r.height() / u - 79.0).clamp(30.0, 64.0)
    } * u;
    let head = Rect::from_min_max(r.min, pos2(r.right(), r.top() + 72.0 * u));
    heading(ui, head, &say, u, (c, on), pal, kit, cx);
    let bed = Rect::from_min_max(
        pos2(r.left() + 7.0 * u, r.bottom() - 7.0 * u - bed_h),
        r.max - vec2(7.0, 7.0) * u,
    );
    p.rect_filled(bed, 7.0 * u, pal.ground);
    if tall {
        let body = Rect::from_min_max(
            pos2(bed.left(), head.bottom()),
            pos2(bed.right(), bed.top() - 6.0 * u),
        );
        detail(ui, body, &say, u, pal, kit, cx);
    }
    track(ui, bed, u, at, row, pal, cars, cx);
}

/// "Back to now", with its right end in the middle at `end`. Returns where the button begins.
fn back(
    ui: &mut Ui,
    end: Pos2,
    size: f32,
    (c, on): (Color32, Color32),
    pal: &Palette,
    k: f32,
    cx: &mut Cx,
) -> f32 {
    let w = text::width(ui.painter(), "Back to now", HEAVY, size) + size * 1.5;
    let h = size * 1.85;
    let r = Rect::from_min_size(pos2(end.x - w, end.y - h / 2.0), vec2(w, h));
    if super::pill(ui, r, "Back to now", size, c, on, pal, k) {
        cx.act(LookAction::GoLive);
    }
    r.left()
}

/// Tile, what it does, and the target as big as fits. `c`: the sign and what is printed on it.
#[allow(clippy::too_many_arguments)]
fn heading(
    ui: &mut Ui,
    r: Rect,
    say: &Say,
    u: f32,
    (c, on): (Color32, Color32),
    pal: &Palette,
    kit: &mut Kit,
    cx: &mut Cx,
) {
    let p = &ui.painter().clone();
    let story = cx.story;
    let at = |x: f32, y: f32| r.min + vec2(x, y) * u;
    let mut ink = Ink::new(p.ctx().pixels_per_point());
    draw::tile(
        &mut ink,
        Rect::from_min_size(at(11.0, 11.0), Vec2::splat(54.0 * u)),
        say.tile(story.mood),
        u,
    );
    ink.paint(p);
    let small = (17.0 * u).max(11.0);
    let mut num = if story.mood == Mood::Empty {
        String::new()
    } else {
        clock_of(story)
    };
    if !say.num.is_empty() && !story.replay {
        num = format!("{}    {num}", say.num);
    }
    let right = r.right() - 16.0 * u;
    let mut w = text::put(
        p,
        pos2(right, at(0.0, 20.0).y),
        Align2::RIGHT_CENTER,
        &num,
        HEAVY,
        small,
        on,
    )
    .width();
    if story.replay {
        // The time is the moment on show; the way back stands before it.
        let end = pos2(right - w - 10.0 * u, at(0.0, 18.5).y);
        let size = (13.0 * u).max(12.0);
        w = right - back(ui, end, size, (on, c), pal, 0.6 * u, cx);
        if !say.num.is_empty() {
            w += 12.0 * u;
            w += text::put(
                p,
                pos2(right - w, at(0.0, 20.0).y),
                Align2::RIGHT_CENTER,
                &say.num,
                HEAVY,
                small,
                on,
            )
            .width();
        }
    }
    let mut verb = say.verb.clone();
    // Beside "Back to now" is no room for the totals.
    if story.mood == Mood::Done && !story.replay {
        let t = &story.totals;
        let mut parts = Vec::new();
        if t.files > 0 {
            parts.push(format!(
                "{} file{} {}",
                t.files,
                if t.files == 1 { "" } else { "s" },
                plan::plus_minus(t.add, t.del)
            ));
        }
        if let Some(x) = t.tests {
            let (n, word) = if x.failed > 0 {
                (x.failed, "failed")
            } else {
                (x.passed, "passed")
            };
            let long = format!("{n} test{} {word}", if n == 1 { "" } else { "s" });
            let all = format!("{verb}: {}, {long}", parts.join(", "));
            let room = right - r.left() - 77.0 * u - w - 12.0 * u;
            parts.push(if text::width(p, &all, HEAVY, small) < room {
                long
            } else {
                format!("{n} {word}")
            });
        }
        if !parts.is_empty() {
            verb = format!("{verb}: {}", parts.join(", "));
        }
    }
    let x = r.left() + 77.0 * u;
    text::put_fit(
        p,
        pos2(x, at(0.0, 20.0).y),
        Align2::LEFT_CENTER,
        &verb,
        HEAVY,
        small,
        11.0,
        right - x - w - 12.0 * u,
        on,
    );
    let slide = (1.0 - ease::back(cx.t01(say.on, 0.0, 0.4))) * 14.0 * u;
    name(
        p,
        Rect::from_min_max(at(76.0, 29.0), pos2(right, at(0.0, 71.0).y)),
        &say.name,
        41.0 * u,
        on,
        slide,
        kit,
    );
}

/// The big name, shrunk to one line (two when it is long).
fn name(p: &egui::Painter, r: Rect, t: &str, max: f32, on: Color32, slide: f32, kit: &mut Kit) {
    if t.is_empty() {
        return;
    }
    let long = t.chars().count() > 30;
    let fit = draw::Fit {
        // Small letters need more air than the heaviest have.
        face: if long { HEAVY } else { BLACK },
        max: if long {
            (r.height() * 0.47).min(max * 0.62)
        } else {
            max
        },
        min: 12.0,
        lead: 1.04,
        gap: -0.015,
        rows: if long { 2 } else { 1 },
    };
    let clip = p.with_clip_rect(r.expand2(vec2(4.0, 1.0)).intersect(p.clip_rect()));
    if !long && text::has_all(fit.face, t) {
        let words = &mut kit.words;
        let id = draw::key(&(t, draw::bits(r), on.to_array()));
        let m = kit.keep.get("hud-name", id, p, |ink| {
            let set = words.set(t, r.size(), &fit);
            words.ink(
                ink,
                &set,
                &fit,
                pos2(r.left(), r.center().y - set.height() / 2.0),
                on,
            );
        });
        clip.add(draw::moved(&m, vec2(0.0, slide), 1.0));
    } else {
        let mut size = (if long { r.height() * 0.42 } else { max * 0.7 }).clamp(12.0, 40.0);
        let g = loop {
            let g = text::wrapped(&clip, t, fit.face, size, 1.12, r.width(), fit.rows, on);
            if !g.elided || size <= 12.0 {
                break g;
            }
            size = (size * 0.94).max(12.0);
        };
        let at = pos2(r.left(), r.center().y - g.size().y / 2.0 + slide);
        clip.galley(at, g, on);
    }
}

/// Everything on one line. `c`: the sign and what is printed on it.
fn one_line(
    ui: &mut Ui,
    r: Rect,
    say: &Say,
    (c, on): (Color32, Color32),
    pal: &Palette,
    kit: &mut Kit,
    cx: &mut Cx,
) {
    let p = &ui.painter().clone();
    let story = cx.story;
    let h = r.height();
    let tile = Rect::from_min_size(r.min + Vec2::splat(h * 0.15), Vec2::splat(h * 0.66));
    let mut ink = Ink::new(p.ctx().pixels_per_point());
    draw::tile(&mut ink, tile, say.tile(story.mood), 0.8);
    ink.paint(p);
    let y = r.center().y - 1.0;
    let mut right = r.right() - 12.0;
    if story.mood != Mood::Empty {
        right -= text::put(
            p,
            pos2(right, y),
            Align2::RIGHT_CENTER,
            &clock_of(story),
            HEAVY,
            14.0,
            on,
        )
        .width()
            + 12.0;
    }
    if story.replay {
        // The time is the moment on show; the way back stands before it.
        right = back(ui, pos2(right, y), 12.5, (on, c), pal, 0.6, cx) - 12.0;
    }
    let x = tile.right() + 10.0;
    let verb = text::fit(p, &say.verb, SEMI, 13.0, 11.0, (right - x) * 0.42);
    let w = text::put(
        p,
        pos2(x, y + 0.5),
        Align2::LEFT_CENTER,
        &verb.0,
        SEMI,
        verb.1,
        on,
    )
    .width();
    let slide = (1.0 - ease::back(cx.t01(say.on, 0.0, 0.4))) * 8.0;
    name(
        p,
        Rect::from_min_max(
            pos2(x + w + 8.0, r.top() + 4.0),
            pos2(right, r.bottom() - 6.0),
        ),
        &say.name,
        21.0,
        on,
        slide,
        kit,
    );
}

/// What a taller window has room for: the code, the output, or a word more.
fn detail(ui: &Ui, r: Rect, say: &Say, u: f32, pal: &Palette, kit: &mut Kit, cx: &mut Cx) {
    let p = ui.painter().clone();
    let story = cx.story;
    if r.height() < 24.0 {
        return;
    }
    let size = (12.0 * u * cx.small).max(11.0);
    match say.mode {
        Mode::Code(c) => {
            p.rect_filled(r, 7.0 * u, sign::syntax(pal).0);
            let caret = if say.agent == 0 {
                pal.main
            } else {
                pal.line(say.agent)
            };
            sign::typed(
                &p.with_clip_rect(r.intersect(p.clip_rect())),
                r.shrink2(vec2(9.0, 5.0) * u),
                story,
                c,
                size,
                pal,
                caret,
                cx,
            );
        }
        Mode::Output | Mode::Trouble => {
            let led = draw::led(ui.ctx(), &mut kit.led);
            draw::panel(&p, r, 7.0 * u, led, u);
            sign::output(
                &p,
                r.shrink2(vec2(12.0, 6.0) * u),
                story,
                u,
                16.0 * u * cx.small,
                11.0,
                kit,
            );
        }
        _ => {
            let words = if say.sub.is_empty() {
                &story.prompt
            } else {
                &say.sub
            };
            let on = if say.agent == 0 {
                pal.on_sign
            } else {
                draw::on(pal.line(say.agent))
            };
            let mut size = size * 1.35;
            let g = loop {
                let rows = ((r.height() - 12.0 * u) / (size * 1.25)).max(1.0) as usize;
                let wide = r.width() - 12.0 * u;
                let g = text::wrapped(&p, words.trim(), SEMI, size, 1.25, wide, rows, on);
                if !g.elided || size <= 11.5 {
                    break g;
                }
                size = (size * 0.94).max(11.5);
            };
            p.galley(pos2(r.left() + 5.0 * u, r.top() + 8.0 * u), g, on);
        }
    }
}

/// The line, unrolled.
#[allow(clippy::too_many_arguments)]
fn track(ui: &Ui, bed: Rect, u: f32, at: f32, row: &Row, pal: &Palette, cars: &Cars, cx: &mut Cx) {
    let story = cx.story;
    let p = ui.painter().with_clip_rect(bed.intersect(ui.clip_rect()));
    let v = (bed.height() / 62.0).min(u * 1.35);
    let y = bed.center().y;
    let home = bed.left() + bed.width() * 0.735;
    let x = |i: f32| home + (i - at) * GAP * v;
    let mut ink = Ink::for_ui(ui);
    let bar = |a: f32, b: f32, h: f32| {
        Path::rect(Rect::from_min_max(
            pos2(a.max(bed.left()), y - h * v / 2.0),
            pos2(b.min(bed.right()), y + h * v / 2.0),
        ))
    };
    if row.beads.is_empty() {
        ink.fill(
            &bar(bed.left(), bed.right(), 12.0),
            crate::kit::blend(pal.ground, pal.main, 0.22),
        );
    }
    let front = x(row.goal).min(home) + 54.0 * v;
    // The last few helpers, one above and one below.
    let in_sight: Vec<_> = row
        .side
        .iter()
        .filter(|(_, _, to)| to.is_none_or(|t| x(t as f32) > bed.left()))
        .collect();
    for (i, (agent, from, to)) in in_sight.iter().rev().take(2).rev().enumerate() {
        let Some(a) = story.agents.get(*agent) else {
            continue;
        };
        let row_y = y + if i == 0 { -21.5 } else { 21.5 } * v;
        let d = 21.5 * v;
        let x0 = x(*from as f32) + 6.0 * v;
        let c = pal.line(*agent);
        let end = to.map(|t| x(t as f32) - 6.0 * v);
        let work = 1.0 - (-(a.steps as f32) / 2.5).exp();
        let tip = end.map_or_else(
            || (x0 + d + 22.0 * v + work * (home + 44.0 * v - x0 - d)).max(x0 + d + 22.0 * v),
            |e| (e - d - 17.0 * v).max(x0 + d),
        );
        let mut line = Path::new();
        line.to(pos2(x0, y))
            .line(pos2(x0 + d, row_y))
            .line(pos2(end.map_or(tip, |e| (e - d).max(x0 + d)), row_y));
        if let Some(e) = end {
            line.line(pos2(e, y));
        }
        ink.stroke(&line, 7.0 * v, c);
        cars.car(
            &mut Pen {
                ink: &mut ink,
                at: pos2(tip, row_y),
                k: v * 0.52,
                turn: 0.0,
            },
            true,
            c,
            pal.ink,
            pal.hole,
        );
    }
    if !row.beads.is_empty() {
        ink.fill(&bar(x(0.0), front, 12.0), pal.main);
    }
    for (a, b) in &row.cores {
        let b = if *b == usize::MAX {
            front
        } else {
            x(*b as f32).min(front)
        };
        let a = x(*a as f32) + 14.0 * v;
        if b > a && b > bed.left() {
            ink.fill(&bar(a, b, 4.0), pal.hole);
        }
    }
    let there = (at - row.goal).abs() < 0.02;
    for (i, b) in row.beads.iter().enumerate() {
        let c = pos2(x(i as f32), y);
        if c.x < bed.left() - 30.0 || c.x > bed.right() + 30.0 || (i as f32 == row.goal && there) {
            continue;
        }
        let on = b
            .step
            .and_then(|s| story.steps.get(s))
            .map_or(9.0, |s| s.on);
        let k = 0.66 * v * ease::back(cx.t01(on, 0.0, 0.4)).max(0.01);
        let mut pen = Pen {
            ink: &mut ink,
            at: c,
            k,
            turn: 0.0,
        };
        if b.failed {
            pen.k *= 0.9;
            draw::cross(&mut pen, pal.ink, pal.hole, 1.0);
        } else {
            draw::mark(&mut pen, b.kind, pal.ink, pal.hole);
        }
    }
    // Platform and train.
    let works = story.mood == Mood::Working
        && story
            .agents
            .first()
            .and_then(|a| a.step)
            .and_then(|s| story.steps.get(s))
            .is_some_and(crate::story::Step::open);
    let sway = if works {
        (cx.flow as f32 * 2.1).sin() * 0.6 * v
    } else {
        0.0
    };
    let c = pos2(home, y);
    if there {
        let body = Path::rounded(Rect::from_center_size(c, vec2(108.0, 30.0) * v), 15.0 * v);
        ink.fill(&body, pal.hole);
        ink.stroke(&body, 3.4 * v, pal.ink);
        if works {
            let ring = Path::rounded(Rect::from_center_size(c, vec2(101.0, 23.0) * v), 11.5 * v);
            let len = 2.0 * (101.0 - 23.0) + 23.0 * std::f32::consts::PI;
            let period = len / (len / 12.0).round() * v;
            ink.dash(
                &ring,
                2.4 * v,
                (period * 0.58, period * 0.42),
                -(cx.flow as f32) * 12.0 * v,
                pal.main,
                false,
            );
        }
    }
    if matches!(story.mood, Mood::Done | Mood::Stopped | Mood::Failed) && there {
        ink.fill(
            &Path::rounded(
                Rect::from_center_size(c + vec2(58.0 * v, 0.0), vec2(9.0, 34.0) * v),
                2.0 * v,
            ),
            pal.ink,
        );
    }
    for i in [2, 1, 0] {
        let at = c + vec2((1.0 - i as f32) * 25.5 * v + sway, 0.0);
        cars.car(
            &mut Pen {
                ink: &mut ink,
                at,
                k: v * 0.59,
                turn: 0.0,
            },
            i == 0,
            pal.main,
            pal.ink,
            pal.hole,
        );
    }
    ink.paint(&p);
}

/// The red signal, small.
fn needs(ui: &mut Ui, r: Rect, u: f32, line: bool, n: &Needs, kit: &mut Kit, cx: &mut Cx) {
    let p = ui.painter().clone();
    let white = Color32::WHITE;
    let past = cx.story.replay;
    let head = if past { "Needed you" } else { "Needs you" };
    let burn = sign::glow(n.on, cx);
    let t = cx.t01(n.on, 0.0, 0.45);
    let slide = vec2(0.0, (ease::bounce(t) - 1.0) * r.height() * 0.4);
    let r = r.translate(slide);
    let mut ink = Ink::for_ui(ui);
    draw::enamel(&mut ink, r, 13.0 * u, u.min(1.0), SIGNAL, false);
    if line {
        let c = pos2(r.left() + r.height() * 0.5, r.center().y - 1.0);
        let k = r.height() * 0.36;
        ink.fill(&Path::circle(c, k * 1.12), draw::PRINT);
        for (f, c1) in [
            (0.86, SIGNAL),
            (0.5 + 0.12 * burn, crate::kit::rgb(0xff_5a4f)),
            (0.26 + 0.1 * burn, crate::kit::rgb(0xff_d9cf)),
        ] {
            ink.fill(&Path::circle(c, k * f), c1);
        }
        ink.paint(&p);
        let w = 98.0_f32.min(r.width() * 0.34);
        let mut right = r.right() - 9.0;
        if past {
            // The moment on show.
            let at = pos2(right - 3.0, c.y);
            let time = clock_of(cx.story);
            right -= text::put(&p, at, Align2::RIGHT_CENTER, &time, HEAVY, 14.0, white).width();
            right -= 13.0;
        }
        let button = Rect::from_min_max(
            pos2(right - w, r.top() + 8.0),
            pos2(right, r.bottom() - 11.0),
        );
        let x = c.x + r.height() * 0.5;
        let room = button.left() - x - 10.0;
        let head_w = text::width(&p, head, BLACK, 17.0);
        if room > head_w + 70.0 {
            text::put(
                &p,
                pos2(x, c.y + 1.0),
                Align2::LEFT_CENTER,
                head,
                BLACK,
                17.0,
                white,
            );
            let face = if n.permission { MONO_BOLD } else { SEMI };
            let wide = room - head_w - 10.0;
            let one = text::width(&p, &n.what, face, 12.5) <= wide;
            let (size, rows) = if one { (12.5, 1) } else { (11.0, 2) };
            let g = text::wrapped(&p, &n.what, face, size, 1.2, wide, rows, white);
            let y = c.y + 1.0 - g.size().y / 2.0;
            p.galley(pos2(x + head_w + 10.0, y), g, white);
        } else {
            text::put_fit(
                &p,
                pos2(x, c.y + 1.0),
                Align2::LEFT_CENTER,
                head,
                BLACK,
                17.0,
                12.0,
                room,
                white,
            );
        }
        // One button has room: from the past, now comes first.
        let (label, act) = if past {
            ("Back to now", LookAction::GoLive)
        } else {
            ("Open chat", LookAction::OpenChat)
        };
        if sign::button(ui, button, label, 0.55, 14.0) {
            cx.act(act);
        }
        return;
    }
    let k = u;
    ink.stroke(&Path::rounded(r.shrink(6.5 * k), 8.0 * k), 2.5 * k, white);
    let lamp_h = (r.height() - 30.0 * k).min(180.0 * k);
    let lamp = Rect::from_min_size(
        r.min + vec2(17.0, 15.0) * k,
        vec2((lamp_h * 0.6).min(66.0 * k), lamp_h),
    );
    sign::lamps(&mut ink, lamp, burn, false);
    ink.paint(&p);
    let x = lamp.right() + 16.0 * k;
    let right = r.right() - 18.0 * k;
    let fit = draw::Fit {
        face: BLACK,
        max: 35.0 * k,
        min: 18.0,
        lead: 1.0,
        gap: -0.03,
        rows: 1,
    };
    let words = &mut kit.words;
    let set = words.set(head, vec2(right - x, 40.0 * k), &fit);
    let mut ink = Ink::for_ui(ui);
    words.ink(&mut ink, &set, &fit, pos2(x, r.top() + 13.0 * k), white);
    ink.paint(&p);
    let face = if n.permission { MONO_BOLD } else { SEMI };
    let tall = r.height() / k > 170.0;
    let button_h = if tall { 38.0 } else { 32.0 } * k;
    let button = Rect::from_min_max(
        pos2(x, r.bottom() - 21.0 * k - button_h),
        pos2(right, r.bottom() - 21.0 * k),
    );
    let mut y = r.top() + 49.0 * k;
    if tall {
        y += text::put_fit(
            &p,
            pos2(x, y),
            Align2::LEFT_TOP,
            &n.ask,
            HEAVY,
            17.0 * k,
            11.0,
            right - x,
            white,
        )
        .height()
            + 6.0 * k;
    }
    // As big as lets all of it show; the reason keeps a line.
    let floor = button.top() - 5.0 * k;
    let why = if tall && !n.why.is_empty() {
        20.0 * k
    } else {
        0.0
    };
    let mut size = (if n.what.chars().count() < 28 {
        21.0
    } else {
        16.5
    } * k)
        .max(11.0);
    let g = loop {
        let rows = ((floor - y - why) / (size * 1.22)).floor().max(1.0) as usize;
        let g = text::wrapped(&p, &n.what, face, size, 1.22, right - x, rows, white);
        if !g.elided || size <= 11.0 {
            break g;
        }
        size = (size * 0.94).max(11.0);
    };
    let h = g.size().y;
    let at = if tall { y } else { (y + floor - h) / 2.0 };
    p.galley(pos2(x, at), g, white);
    let small = (15.0 * k).max(11.0);
    if !n.why.is_empty() && floor - at - h > small * 1.3 {
        text::put_fit(
            &p,
            pos2(x, at + h + small * 0.75),
            Align2::LEFT_CENTER,
            &n.why,
            SEMI,
            small,
            11.0,
            right - x,
            white,
        );
    }
    let size = (19.0 * k).max(13.0);
    let mut open = button;
    if past {
        let (a, b) = button.split_left_right_at_fraction(0.5);
        open = a.with_max_x(a.right() - 5.0 * k);
        let now = b.with_min_x(b.left() + 5.0 * k);
        if sign::button(ui, now, "Back to now", 0.6 * k, size) {
            cx.act(LookAction::GoLive);
        }
    }
    if sign::button(ui, open, "Open chat", 0.6 * k, size) {
        cx.act(LookAction::OpenChat);
    }
}
