//! Loud Poster: a new poster of cut paper slams onto the wall for every step, with letters you
//! can read from across the room. Real code and output lie level on a sheet; a ticket stub hangs
//! at the right for every step.

use egui::{Rect, Ui};

use crate::host::{Cx, Look};
use crate::kit::Face;
use crate::options::{OptDef, OptKind};

mod art;
#[cfg(test)]
mod checks;
mod cut;
mod hud;
mod letters;
mod paste;
mod side;
mod wall;

/// What can be changed.
pub const OPTIONS: &[OptDef] = &[
    OptDef {
        key: "inks",
        label: "Inks",
        help: "The colours the posters are printed in. Red stays for \"Needs you\" in all of them.",
        kind: OptKind::Choice(&[
            ("yellow", "Yellow and black"),
            ("pink", "Hot pink and black"),
            ("blue", "Blue and cream"),
            ("paper", "Paper white (calm)"),
        ]),
    },
    OptDef {
        key: "slam",
        label: "How posters land",
        help: "Slam them onto the wall, slide them on gently, or just change them.",
        kind: OptKind::Choice(&[("hard", "Slam"), ("soft", "Gentle"), ("none", "No moves")]),
    },
    OptDef {
        key: "letters",
        label: "Big letters",
        help: "Cut out by hand with scissors, or printed in a plain bold face.",
        kind: OptKind::Choice(&[("cut", "Hand-cut"), ("plain", "Plain")]),
    },
    OptDef {
        key: "tilt",
        label: "Tilt",
        help: "How steep the big words run. At 0 everything is level.",
        kind: OptKind::Range {
            min: 0.0,
            max: 100.0,
            step: 10.0,
            default: 100.0,
            unit: "%",
        },
    },
    OptDef {
        key: "dots",
        label: "Printed dots",
        help: "The dots of cheap print in the colours and letters. Off leaves plain, flat colour.",
        kind: OptKind::Toggle(true),
    },
    OptDef {
        key: "stickers",
        label: "Helper stickers",
        help: "Helpers show up as stickers with a face, their name and what they do.",
        kind: OptKind::Toggle(true),
    },
];

/// The fonts it draws with.
pub const FACES: &[Face] = &[letters::BLACK, paste::BOLD, paste::MONO, paste::MONO_BOLD];

/// The look's state.
#[derive(Default)]
pub struct Poster {
    wall: wall::Wall,
    hud: hud::Hud,
}

impl Look for Poster {
    fn full(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        self.wall.show(ui, rect, cx);
    }
    fn hud(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        self.hud.show(ui, rect, cx);
    }
}
