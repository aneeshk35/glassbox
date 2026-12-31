//! Field Recorder: a pocket tape recorder on a desk.
//!
//! The colour of its screen and the key that is down say what kind of work goes on; a box-headed
//! worker acts it out. The tape under the keys is the timeline, the needles count lines and tests,
//! a strip of paper lists the steps, and helpers plug in as modules of their own. Orange means one
//! thing: it needs you.

mod art;
mod hud;
mod lay;
mod parts;
mod screen;
#[cfg(test)]
mod tests;
mod words;
mod worker;

use std::hash::{Hash, Hasher};

use egui::{Color32, Painter, Rect, Ui, pos2, vec2};

use crate::host::{Cx, Look};
use crate::kit::{Art, Face, Stage, ease, fade, rgb};
use crate::options::{OptDef, OptKind};
use crate::story::{Kind, Story};
use lay::Lay;
use parts::{Kit, Parts, keys_words};
use screen::{Scr, View};
use words::Words;

/// What can be changed.
pub const OPTIONS: &[OptDef] = &[
    OptDef {
        key: "body",
        label: "Recorder",
        help: "The colour of the recorder's case.",
        kind: OptKind::Choice(&[
            ("aluminium", "Aluminium"),
            ("black", "Black"),
            ("cream", "Cream"),
            ("red", "Racing red"),
        ]),
    },
    OptDef {
        key: "desk",
        label: "Desk",
        help: "What the recorder lies on.",
        kind: OptKind::Choice(&[
            ("green", "Green linoleum"),
            ("walnut", "Walnut"),
            ("slate", "Slate"),
            ("plain", "Plain paper"),
        ]),
    },
    OptDef {
        key: "screen",
        label: "Screen",
        help: "A colour for every job, or one glowing colour as on an old display.",
        kind: OptKind::Choice(&[
            ("job", "A colour per job"),
            ("amber", "Amber glow"),
            ("green", "Green glow"),
        ]),
    },
    OptDef {
        key: "worker",
        label: "Little worker",
        help: "A small box-headed worker acts out each job; without it code and output get more room.",
        kind: OptKind::Toggle(true),
    },
    OptDef {
        key: "reels",
        label: "Turning reels",
        help: "The reels of the cassette turn while the agent works.",
        kind: OptKind::Toggle(true),
    },
    OptDef {
        key: "paper",
        label: "Paper strip",
        help: "The printed list of steps; without it the screen is wider.",
        kind: OptKind::Toggle(true),
    },
];
/// The fonts it draws with.
pub const FACES: &[Face] = words::FACES;

/// The look's state.
#[derive(Default)]
pub struct Deck {
    art: Art,
    words: Words,
    parts: Parts,
    wipe: Wipe,
}

/// The change from one screen colour to the next.
#[derive(Default)]
struct Wipe {
    now: Option<Color32>,
    was: Color32,
    since: f64,
}

impl Wipe {
    /// The colour before, and how far the new one has come.
    fn to(&mut self, cx: &mut Cx, colour: Color32) -> (Color32, f32) {
        if self.now != Some(colour) {
            let first = self.now.is_none() || cx.jump;
            self.was = self.now.unwrap_or(colour);
            self.since = if first { f64::MIN } else { cx.time };
            self.now = Some(colour);
        }
        #[allow(clippy::cast_possible_truncation)]
        let age = (cx.time - self.since).min(1.0e3) as f32;
        (self.was, ease::both(cx.t01(age, 0.0, 0.3)))
    }
}

fn tag(of: impl Hash) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    of.hash(&mut h);
    h.finish()
}

fn keys(story: &Story) -> usize {
    // The sixth key is there once some other tool was used.
    if story
        .steps
        .iter()
        .chain(&story.ahead)
        .any(|s| s.kind == Kind::Tool)
    {
        6
    } else {
        5
    }
}

/// The screen's stage inside `r`: 400 units high, at least 696 wide.
fn stage(ui: &Ui, r: Rect) -> Stage {
    Stage::fit(ui, r, 696.0, 400.0)
}

impl Look for Deck {
    fn full(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let p = &ui.painter().clone();
        self.words.sweep();
        let body = cx.choice("body");
        let desk = cx.choice("desk");
        let mono = cx.choice("screen");
        let worker = cx.on("worker");
        let sh = art::shell(body);
        let l = Lay::new(ui, rect, keys(cx.story), cx.on("paper"), cx.legend);
        let (w, h) = (l.st.w, l.st.h);

        // The desk.
        match self.art.get(
            ui,
            "desk",
            limit(ui, rect.size(), 1600.0),
            tag(desk),
            || art::desk(w, h, desk),
        ) {
            Some(b) => b.paint(p, rect, Color32::WHITE),
            None => {
                let c = match desk {
                    "walnut" => 0x6B_41_28,
                    "slate" => 0x4F_56_5E,
                    "plain" => 0xDE_DA_D0,
                    _ => 0x1F_7C_5E,
                };
                p.rect_filled(rect, 0.0, rgb(c));
            }
        }
        self.leaf(ui, p, &l, cx, 1.0);
        let window = l.clone();

        // The machine lies in the middle until helpers need the room at its side.
        let used = l.used(cx.story.agents.len().saturating_sub(1));
        let (by, room) = self.parts.shift.to(cx, used, l.centred(used));
        let l = l.moved(by);

        let shell_tag = tag(body);
        let mut kit = Kit {
            ui,
            p,
            l: &l,
            art: &mut self.art,
            words: &mut self.words,
            cx,
            sh: &sh,
            tag: shell_tag,
            mono,
            worker,
        };
        kit.contacts();
        kit.card(room);
        let nudge = kit.modules(&mut self.parts);

        // The machine, knocked aside a little when a helper plugs in.
        let mut l = l;
        l.st.rect = l.st.rect.translate(vec2(l.st.s(nudge), 0.0));
        let l = l;
        // Its picture depends on nothing else but the size of the window: a tag that changed with
        // it would have a new one drawn all the time while the window is resized.
        // Only the part with the machine and its shadow; the rest would be empty memory.
        let part = vec2(
            (l.body.right() + 120.0).min(l.st.w),
            (l.body.bottom() + 140.0).min(l.st.h),
        );
        let whole = l.r(Rect::from_min_size(egui::Pos2::ZERO, part));
        let seen = tag((body, l.keys.len(), l.bar.is_some()));
        match self
            .art
            .get(ui, "body", limit(ui, whole.size(), 2700.0), seen, || {
                art::body(&l, &sh, part)
            }) {
            Some(b) => b.paint(p, whole, Color32::WHITE),
            None => bare(p, &l, &sh),
        }

        // What it says and does.
        let view = View::new(cx.story);
        let colours = screen::pal(view.act, view.kind, mono);
        let (was, wipe) = self.wipe.to(cx, colours.back);
        let glass = l.r(l.glass);
        let scr = Scr {
            st: stage(ui, glass),
            view: &view,
            pal: colours,
            was,
            wipe,
            worker,
            label: l.cassette.is_none(),
            helpers: l.dock == lay::Dock::None,
            mono: mono != "job",
        };
        scr.draw(p, &mut self.words, cx);
        let (gw, gh) = (l.glass.width(), l.glass.height());
        if let Some(b) = self
            .art
            .get(ui, "glass", limit(ui, glass.size(), 1100.0), 0, || {
                art::glass(gw, gh, 9.0, 4.0)
            })
        {
            b.paint(p, glass, Color32::WHITE);
        }

        let mut kit = Kit {
            ui,
            p,
            l: &l,
            art: &mut self.art,
            words: &mut self.words,
            cx,
            sh: &sh,
            tag: shell_tag,
            mono,
            worker,
        };
        kit.header();
        kit.keys(&mut self.parts, view.key, view.act == worker::Act::Fail);
        kit.counter(&mut self.parts);
        kit.knob(&mut self.parts);
        kit.meters(&mut self.parts);
        kit.calls();
        kit.tape(&mut self.parts);
        kit.paper(&mut self.parts);
        let turning = kit.cx.on("reels");
        kit.cassette(turning);
        if l.dock != lay::Dock::None {
            self.leaf(ui, p, &window, cx, 0.3);
        }
        self.art.sweep(90);
        #[cfg(test)]
        {
            tests::BYTES.set(self.art.bytes());
            tests::SEEN.set(Some(cx.story.clone()));
        }
    }

    fn hud(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        self.words.sweep();
        let p = ui.painter().clone();
        let mut hud = hud::Hud {
            art: &mut self.art,
            words: &mut self.words,
            parts: &mut self.parts,
            wipe: &mut self.wipe,
        };
        hud::draw(ui, &p, rect, cx, &mut hud);
        self.art.sweep(90);
        #[cfg(test)]
        {
            tests::BYTES.set(self.art.bytes());
            tests::SEEN.set(Some(cx.story.clone()));
        }
    }
}

impl Deck {
    /// The shadow of a plant by the window. It moves a little in the air.
    fn leaf(&mut self, ui: &Ui, p: &Painter, l: &Lay, cx: &Cx, alpha: f32) {
        #[allow(clippy::cast_possible_truncation)]
        let t = cx.flow as f32;
        let turn = ((t * 0.42).sin() * 1.3 + (t * 0.9).sin() * 0.4).to_radians();
        // It is blurred: a small picture is enough.
        let Some(b) = self.art.get(
            ui,
            "leaf",
            vec2(300.0, 300.0) / ui.pixels_per_point(),
            0,
            art::leaf,
        ) else {
            return;
        };
        let st = &l.st;
        let size = 760.0 * (l.st.h / 900.0).clamp(0.7, 1.5);
        let hang = st.p(st.w + size * 0.16, -size * 0.08);
        let r = egui::emath::Rot2::from_angle(turn);
        let centre = hang + r * (vec2(-0.5, 0.5) * st.s(size));
        b.paint_turned(
            p,
            centre,
            st.v(size, size),
            turn,
            fade(Color32::WHITE, alpha),
        );
    }
}

/// `size` made smaller where its picture would be too large for the screen's driver, or larger
/// than `most` pixels.
fn limit(ui: &Ui, size: egui::Vec2, most: f32) -> egui::Vec2 {
    #[allow(clippy::cast_precision_loss)]
    let side = ui.input(|i| i.max_texture_side) as f32;
    let px = size.max_elem() * ui.pixels_per_point();
    size * ((side.min(most) - 1.0) / px).min(1.0)
}

/// The machine while its picture is still being made: plain shapes, but all of them.
fn bare(p: &Painter, l: &Lay, sh: &art::Shell) {
    let hole = |r: Rect, round: f32, c: Color32| {
        p.rect_filled(l.r(r), l.st.s(round), c);
    };
    let b = l.r(l.body);
    let r = l.st.s(30.0);
    p.rect_filled(b, r, art::hex(sh.case[1]));
    let deep = Rect::from_min_max(pos2(b.left(), l.st.p(0.0, l.deep).y), b.max);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let r8 = r.min(255.0) as u8;
    p.rect_filled(
        deep,
        egui::CornerRadius {
            nw: 0,
            ne: 0,
            sw: r8,
            se: r8,
        },
        art::hex(sh.deep[1]),
    );
    hole(l.screen, 17.0, rgb(0x19_1B_1E));
    if let Some(h) = l.holes {
        art::each_hole(h, |x, y| {
            p.circle_filled(l.st.p(x, y), l.st.s(3.5), art::hex(sh.holes[0]));
        });
    }
    for k in &l.keys {
        hole(*k, 14.0, rgb(0x33_37_3B));
    }
    for (r, round) in [
        (l.counter, 7.0),
        (Some(l.tape), 9.0),
        (l.cassette, 13.0),
        (Some(l.open), 18.0),
        (l.back, 16.0),
    ] {
        if let Some(r) = r.filter(|r| r.is_positive()) {
            hole(r, round, rgb(0x0B_0F_17));
        }
    }
    for m in &l.meters {
        hole(*m, 10.0, rgb(0x0F_16_20));
    }
}
