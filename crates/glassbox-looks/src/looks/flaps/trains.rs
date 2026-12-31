//! Helpers come in as trains, one to a platform, with what they do on the side.

use egui::{Align2, Color32, Painter, Pos2, Rect, Ui, pos2, vec2};

use super::layout::Layout;
use super::palette::{CREW, crew};
use super::{BOLD, SEMI, art, scaled, stand, words};
use crate::host::Cx;
use crate::kit::{Art, ease, fade, rgb, text};
use crate::story::{Kind, Step, Story, file_name};

const ARRIVE: f32 = 2.0;
/// A train stands a moment with "Done" on its side before it leaves.
const STAND: f32 = 1.3;
const LEAVE: f32 = 2.0;

struct Stop {
    agent: String,
    /// When it came in, on the look's clock; long ago when it was there all along.
    came: f64,
}

#[derive(Default)]
pub struct Trains {
    stops: Vec<Option<Stop>>,
}

/// How many platforms fit a trackside this wide.
pub fn platforms(l: &Layout) -> usize {
    let u = art::track_unit(l);
    ((l.w / u.max(0.62) / 620.0).floor() as usize).clamp(1, 3)
}

/// Where the one train ends when there is a single platform.
pub fn single_end(l: &Layout) -> f32 {
    let u = art::track_unit(l);
    let len = length(l, 1, u);
    (34.0 * u).min(l.w - len) + len
}

fn length(l: &Layout, n: usize, u: f32) -> f32 {
    (l.w / n as f32 - if n > 1 { 60.0 } else { 300.0 } * u).min(640.0 * u.max(0.7))
}

/// What a helper does, in a few words with the file's own spelling, and what it changed.
fn doing(st: &Story, i: usize) -> (String, String) {
    let Some(a) = st.agents.get(i) else {
        return Default::default();
    };
    if a.done() {
        let word = if words::cut_off(st, a) {
            "Stopped"
        } else {
            "Done"
        };
        return (word.to_owned(), String::new());
    }
    let Some(s) = a.step.and_then(|s| st.steps.get(s)) else {
        return ("Starting".to_owned(), String::new());
    };
    let what = if matches!(s.kind, Kind::Read | Kind::Edit) {
        file_name(&s.full)
    } else {
        &s.target
    };
    let verb = if s.open() || s.active {
        s.verb.as_str()
    } else {
        finished(s)
    };
    let count = if s.kind == Kind::Edit {
        words::result(s)
    } else {
        String::new()
    };
    (format!("{verb} {what}"), count)
}

fn finished(s: &Step) -> &'static str {
    match s.kind {
        Kind::Read | Kind::Web => "Read",
        Kind::Edit => "Edited",
        Kind::Run => "Ran",
        Kind::Search => "Searched",
        _ => "Used",
    }
}

impl Trains {
    /// Draws the trains. Returns how many helpers at work found no platform.
    /// `people` are the places, in units, of those who stand before them.
    pub fn show(
        &mut self,
        ui: &Ui,
        p: &Painter,
        l: &Layout,
        people: &[f32],
        art_: &mut Art,
        cx: &mut Cx,
    ) -> usize {
        let st = cx.story;
        let n = platforms(l);
        let now = cx.time;
        let gone = |a: &crate::story::Agent| a.off.is_some_and(|o| o > STAND + LEAVE);
        // Free the platforms of helpers that left or do not exist at the moment on show.
        self.stops.resize_with(n, || None);
        for s in &mut self.stops {
            let there = s
                .as_ref()
                .is_some_and(|s| st.agents.iter().any(|a| a.id == s.agent && !gone(a)));
            if !there {
                *s = None;
            }
        }
        // The rest take what is free, those at work first, in the order they came.
        let mut left = 0;
        for (_, a) in st.helpers().filter(|(_, a)| !a.done()) {
            if self.stops.iter().flatten().any(|s| s.agent == a.id) {
                continue;
            }
            match self.stops.iter_mut().find(|s| s.is_none()) {
                Some(s) => {
                    // One that waited for a platform comes in now.
                    let came = match a.on {
                        _ if cx.jump => now - 100.0,
                        on if on < ARRIVE => now - f64::from(on),
                        _ => now,
                    };
                    *s = Some(Stop {
                        agent: a.id.clone(),
                        came,
                    });
                }
                None => left += 1,
            }
        }
        let u = art::track_unit(l);
        let slot = l.w / n as f32;
        let len = length(l, n, u);
        // With three, the middle one passes behind the others.
        let order: &[usize] = if n == 3 { &[1, 0, 2] } else { &[0, 1] };
        for &i in order.iter().filter(|i| **i < n) {
            let Some(Some(s)) = self.stops.get(i) else {
                continue;
            };
            let Some(at) = st.agents.iter().position(|a| a.id == s.agent) else {
                continue;
            };
            let a = &st.agents[at];
            let from_left = i == 0 || n == 3 && i == 1;
            let home = match (n, i) {
                (1, _) => (34.0 * u).min(l.w - len),
                (2, 0) => (92.0 * u).min(slot - len),
                (2, _) => l.w - len - (80.0 * u).min(slot - len),
                (_, 1) => (l.w - len) / 2.0,
                (_, 0) => 24.0 * u,
                _ => l.w - len - 24.0 * u,
            };
            let mut off = 1.0 - ease::out(cx.t01((now - s.came) as f32, 0.0, ARRIVE));
            if let Some(o) = a.off {
                off += ease::into(cx.t01(o, STAND, LEAVE));
            }
            if off > 0.999 {
                continue;
            }
            let away = if from_left { home + len } else { l.w - home };
            let x = home + off * away * if from_left { -1.0 } else { 1.0 };
            train(
                ui,
                p,
                l,
                Rect::from_min_size(l.at(x, l.track), vec2(len, 92.0 * u)),
                at,
                from_left,
                people,
                art_,
                cx,
            );
        }
        left
    }
}

#[allow(clippy::too_many_arguments)]
fn train(
    ui: &Ui,
    p: &Painter,
    l: &Layout,
    r: Rect,
    agent: usize,
    nose_right: bool,
    people: &[f32],
    art_: &mut Art,
    cx: &Cx,
) {
    let u = art::track_unit(l);
    let st = cx.story;
    let colour = crew(agent);
    let units = (r.width() / u).round();
    let key = format!("train{colour}");
    if let Some(b) = art_.get(
        ui,
        &key,
        super::sized(ui, r.size(), 1000.0),
        units as u64,
        || art::train(units, colour),
    ) {
        let (a, z) = if nose_right { (0.0, 1.0) } else { (1.0, 0.0) };
        b.paint_part(
            p,
            r,
            Rect::from_min_max(pos2(a, 0.0), pos2(z, 1.0)),
            Color32::WHITE,
        );
    } else {
        stand::train(ui, p, r, u, colour, nose_right);
    }
    let c = CREW[usize::from(colour)];
    let ink = rgb(c.3);
    let (a, b) = art::train_sign(units);
    let (a, b) = if nose_right {
        (a, b)
    } else {
        (units - b, units - a)
    };
    let sign = Rect::from_min_max(r.min + vec2(a, 17.0) * u, r.min + vec2(b, 47.0) * u);
    let (what, count) = doing(st, agent);
    // The sign and the stripe below it are 30 units high, and letters stay in them.
    let small = |size: f32| cx.small.min((30.0 * u / size).max(1.0));
    let usual = (20.0 * u).max(12.0);
    let size = usual * small(usual);
    let pad = 11.0 * u;
    let glow = rgb(0xffeccb);
    let mut room = sign.width() - 2.0 * pad;
    if !count.is_empty() {
        room -= text::put(
            p,
            pos2(sign.right() - pad, sign.center().y),
            Align2::RIGHT_CENTER,
            &count,
            SEMI,
            size,
            glow,
        )
        .width()
            + pad;
    }
    scaled(
        p,
        pos2(sign.left() + pad, sign.center().y),
        Align2::LEFT_CENTER,
        &what,
        SEMI,
        (usual, 11.0),
        small(usual),
        room,
        glow,
    );
    let Some(who) = st.agents.get(agent) else {
        return;
    };
    let y = r.top() + 66.5 * u;
    let left = r.left()
        + if nose_right {
            if units < 470.0 { 16.0 } else { 92.0 }
        } else {
            92.0_f32.min(units * 0.2)
        } * u;
    let mut end = r.right() - if nose_right { 40.0 } else { 20.0 } * u;
    // Nobody on the platform stands before the words.
    for x in people {
        let x = l.origin.x + (x - 26.0) * u;
        if x > left + 200.0 * u && x < end {
            end = x;
        }
    }
    let size = (25.0 * u).max(13.0);
    if size > 34.0 * u {
        return;
    }
    let name = text::put_fit(
        p,
        pos2(left, y),
        Align2::LEFT_CENTER,
        &who.name,
        BOLD,
        size * small(size),
        11.0,
        (end - left) * 0.6,
        ink,
    );
    let x = name.right() + 14.0 * u;
    if end - x > 40.0 {
        let size = (19.0 * u).max(11.0);
        scaled(
            p,
            pos2(x, y + 0.5 * u),
            Align2::LEFT_CENTER,
            &who.task,
            SEMI,
            (size, 11.0),
            small(size),
            end - x,
            fade(ink, 0.94),
        );
    }
}

impl Layout {
    /// A point of the window.
    pub fn at(&self, x: f32, y: f32) -> Pos2 {
        self.origin + vec2(x, y)
    }
}
