//! The timetable along the bottom: the whole task on one straight line, with a small train to drag.

use egui::{Align2, Color32, Rect, Ui, Vec2, pos2, vec2};

use super::draw::{self, BLACK, Cars, HEAVY, Palette, Pen, SIGNAL};
use super::sign::Kit;
use crate::host::{Cx, LookAction, clock_of};
use crate::kit::{Path, blend, drag, fade, hit, text};
use crate::story::{Kind, Mood, Story, clock};

/// Rows for the helpers' bars, above and below the line in turn.
fn rows(story: &Story) -> Vec<(usize, i32, f32, f32)> {
    const ORDER: [i32; 6] = [-1, 1, -2, 2, -3, 3];
    let mut out: Vec<(usize, i32, f32, f32)> = Vec::new();
    for (i, a) in story.helpers() {
        let from = story.axis.pos(a.start_ms);
        let to = a
            .end_ms
            .map_or_else(|| story.cursor(), |e| story.axis.pos(e))
            .min(story.cursor());
        let free = |r: i32| {
            out.iter()
                .all(|(_, o, _, end)| *o != r || *end <= from + 0.002)
        };
        let row = ORDER
            .into_iter()
            .find(|r| free(*r))
            .unwrap_or(if i % 2 == 0 { 3 } else { -3 });
        out.push((i, row, from, to));
    }
    out
}

/// Steps between the marks on the line, in seconds.
const NICE: [u64; 14] = [
    1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 1200, 1800, 3600, 7200,
];

/// Draws the strip in `r` with `k` points per unit.
#[allow(clippy::too_many_arguments)]
pub fn strip(
    ui: &mut Ui,
    r: Rect,
    k: f32,
    margin: f32,
    pal: &Palette,
    kit: &mut Kit,
    cars: &Cars,
    cx: &mut Cx,
) {
    let story = cx.story;
    let p = ui.painter().clone();
    let y = r.top() + r.height() * 0.43;
    let button = Rect::from_center_size(
        pos2(r.left() + margin * k + 19.0 * k, r.center().y),
        Vec2::splat(42.0 * k),
    );
    let time = (31.0 * k).max(15.0);
    let idle = story.mood == Mood::Empty;
    let now = if idle {
        "0:00".to_owned()
    } else {
        clock_of(story)
    };
    let blank: String = now
        .chars()
        .map(|c| if c.is_ascii_digit() { '0' } else { c })
        .collect();
    let time_x = button.right() + 12.0 * k;
    let x0 = time_x + text::width(&p, &blank, BLACK, time) + 44.0 * k;
    let x1 = r.right() - (margin + 4.0) * k;
    let at = |pos: f32| x0 + (x1 - x0) * pos.clamp(0.0, 1.0);
    let cursor = at(if idle { 0.0 } else { story.cursor() });
    let small = (14.0 * k * cx.small).max(11.0);

    // Marks at round times, where there is room for them.
    let (_, end) = story.axis.span();
    let whole = end.saturating_sub(story.start_ms) / 1000;
    let most = ((x1 - x0) / (small * 4.6)).max(1.0) as u64;
    let every = NICE
        .into_iter()
        .find(|n| whole / n <= most)
        .unwrap_or(14_400);
    let mut ticks: Vec<(f32, String)> = Vec::new();
    for i in 0..=(whole / every).min(if idle { 0 } else { 200 }) {
        let s = i * every;
        let x = if idle {
            x0
        } else {
            at(story.axis.pos(story.start_ms + s * 1000))
        };
        if ticks.last().is_none_or(|(l, _)| x - l > small * 3.4) {
            ticks.push((x, clock(s * 1000)));
        }
    }
    let line = pal.main;
    let id = draw::key(&(
        story.rev,
        story.mood == Mood::Needs,
        draw::bits(r),
        cursor.to_bits(),
        x0.to_bits(),
        line.to_array(),
        pal.band.to_array(),
    ));
    let mesh = kit.keep.get("strip", id, &p, |ink| {
        ink.fill(&Path::rect(r), pal.band);
        let edge =
            |y: f32, h: f32| Path::rect(Rect::from_min_size(pos2(r.left(), y), vec2(r.width(), h)));
        ink.fill(&edge(r.top() - 1.0 * k, 1.0 * k), pal.band_edge);
        ink.fill(
            &edge(r.top(), 2.0 * k),
            blend(pal.band, Color32::WHITE, if pal.night { 0.08 } else { 0.9 }),
        );
        for (x, _) in &ticks {
            ink.fill(
                &Path::rect(Rect::from_center_size(pos2(*x, y), vec2(2.5, 17.0) * k)),
                blend(pal.rail, pal.ink, 0.2),
            );
        }
        let bar = |a: f32, b: f32, y: f32, h: f32| {
            Path::rounded(
                Rect::from_min_max(pos2(a, y - h / 2.0), pos2(b.max(a + h), y + h / 2.0)),
                h / 2.0,
            )
        };
        ink.fill(&bar(x0, x1, y, 4.0 * k), pal.rail);
        let rows = rows(story);
        let deep = rows.iter().any(|r| r.1.abs() > 1);
        for (i, row, a, b) in rows {
            let d = if deep {
                8.5 + 5.0 * (row.abs() - 1) as f32
            } else {
                12.0
            } * row.signum() as f32;
            let h = if deep { 3.6 } else { 7.0 };
            ink.fill(&bar(at(a), at(b), y + d * k, h * k), pal.line(i));
        }
        ink.fill(&bar(x0, cursor, y, 11.0 * k), line);
        if let Some(n) = &story.needs {
            let a = at(story.axis.pos(n.since_ms));
            ink.fill(
                &Path::rect(Rect::from_min_max(
                    pos2(a, y - 5.5 * k),
                    pos2(cursor.max(a + 1.0), y + 5.5 * k),
                )),
                SIGNAL,
            );
        }
        let mut last = f32::MIN;
        for s in story
            .ahead
            .iter()
            .filter(|s| s.agent == 0 && s.kind != Kind::Think)
        {
            let x = at(story.axis.pos(s.start_ms));
            if x - last > 9.0 * k {
                ink.fill(
                    &Path::circle(pos2(x, y), 4.4 * k),
                    blend(pal.rail, pal.band, 0.25),
                );
                last = x;
            }
        }
        let mut last = f32::MIN;
        let mut fails = Vec::new();
        for s in story
            .steps
            .iter()
            .filter(|s| s.agent == 0 && s.kind != Kind::Think)
        {
            let x = at(story.axis.pos(s.start_ms));
            if s.failed() {
                fails.push(at(story.axis.pos(s.end_ms.unwrap_or(s.start_ms))));
            } else if x - last > 9.0 * k {
                let c = Path::circle(pos2(x, y), 5.0 * k);
                ink.fill(&c, pal.hole);
                ink.stroke(&c, 2.6 * k, pal.ink);
                last = x;
            }
        }
        for x in fails {
            let d = 7.0 * k;
            for (w, c) in [(8.5, pal.band), (4.5, pal.ink)] {
                for s in [1.0, -1.0] {
                    ink.stroke(
                        &Path::poly(&[pos2(x - d, y - d * s), pos2(x + d, y + d * s)], false),
                        w * k,
                        c,
                    );
                }
            }
        }
    });
    p.add(mesh);
    for (x, t) in &ticks {
        text::put(
            &p,
            pos2(*x, r.bottom() - 3.0 * k),
            Align2::CENTER_BOTTOM,
            t,
            HEAVY,
            small,
            pal.quiet,
        );
    }
    text::put(
        &p,
        pos2(time_x, r.center().y + time * 0.04),
        Align2::LEFT_CENTER,
        &now,
        BLACK,
        time,
        pal.ink,
    );

    // Play: from here while looking back, from the start otherwise.
    let label = match (story.replay, cx.playing) {
        (true, true) => "Pause",
        (true, false) => "Play from here",
        _ => "Play it from the start",
    };
    let on = !story.steps.is_empty();
    let press = on.then(|| hit(ui, button, "play", label));
    let hot = press.as_ref().is_some_and(|p| p.hovered());
    let mut ink = crate::kit::Ink::for_ui(ui);
    let ring = Path::circle(button.center(), 18.5 * k);
    let edge = fade(pal.ink, if on { 1.0 } else { 0.35 });
    ink.fill(
        &ring,
        if hot {
            blend(pal.hole, line, 0.18)
        } else {
            pal.hole
        },
    );
    ink.stroke(&ring, 5.0 * k, edge);
    let sign = if cx.playing {
        "M-6 -7h4.500v14H-6zM1.500 -7H6v14H1.500z"
    } else {
        "M-4 -7.500 8.500 0 -4 7.500Z"
    };
    Pen {
        ink: &mut ink,
        at: button.center(),
        k,
        turn: 0.0,
    }
    .fill(&Path::svg(sign), edge);
    // The train.
    let s = k * 0.68;
    let c = pos2(cursor.clamp(x0, x1), y);
    for i in [1, 0] {
        let at = c + vec2(if i == 0 { 13.5 } else { -14.5 } * k * 1.05, 0.0);
        ink.fill(
            &Path::rounded(
                Rect::from_center_size(at + vec2(3.0, 4.0) * k, vec2(40.0, 28.0) * s),
                4.0 * k,
            ),
            fade(pal.shade, 1.6),
        );
    }
    for i in [1, 0] {
        let at = c + vec2(if i == 0 { 13.5 } else { -14.5 } * k * 1.05, 0.0);
        cars.car(
            &mut Pen {
                ink: &mut ink,
                at,
                k: s,
                turn: 0.0,
            },
            i == 0,
            line,
            pal.ink,
            pal.hole,
        );
    }
    ink.paint(&p);
    if press.is_some_and(|p| p.clicked()) {
        if story.replay {
            cx.act(LookAction::Play(!cx.playing));
        } else {
            cx.act(LookAction::Seek(story.start_ms));
            cx.act(LookAction::Play(true));
        }
    }
    let line = drag(
        ui,
        Rect::from_min_max(
            pos2(x0 - 12.0 * k, r.top()),
            pos2(x1 + 28.0 * k, r.bottom()),
        ),
        "timeline",
        "Timeline",
    );
    if (line.dragged() || line.is_pointer_button_down_on())
        && let Some(q) = line.interact_pointer_pos()
    {
        cx.scrub(((q.x - x0) / (x1 - x0).max(1.0)).clamp(0.0, 1.0));
    }
}
