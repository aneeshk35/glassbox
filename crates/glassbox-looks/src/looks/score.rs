//! Sheet Music: a rare engraved print on cold white paper. Giant Bodoni words name what the agent
//! does while a sweeping stave writes every step down as music.
//!
//! * [`plan`]: writes the session down: signs, room, bars, lines.
//! * [`stave`], [`pen`]: the curve, its strings and the signs.
//! * [`labels`], [`words`]: the small words at the notes, and the giant ones.
//! * [`block`], [`ask`]: words that fill the free paper, and the question when it waits.
//! * [`sheet`], [`full`]: the window; [`card`]: the small form.

use egui::{Rect, Ui};

use crate::host::{Cx, Look};
use crate::kit::Face;
use crate::options::{OptDef, OptKind};

mod ask;
mod block;
mod card;
#[cfg(test)]
mod drawn;
mod full;
mod labels;
mod layout;
mod pen;
mod plan;
mod sheet;
mod stave;
mod words;

pub use sheet::own_ink;

/// What can be changed.
pub const OPTIONS: &[OptDef] = &[
    OptDef {
        key: "paper",
        label: "Paper",
        help: "The sheet the music is printed on. Night blue has silver ink.",
        kind: OptKind::Choice(&[
            ("cold", "Cold white"),
            ("ivory", "Ivory"),
            ("night", "Night blue"),
        ]),
    },
    OptDef {
        key: "ink",
        label: "Ink",
        help: "The colour of the notes and words. The red for \"needs you\" stays as it is.",
        kind: OptKind::Colour,
    },
    OptDef {
        key: "stave",
        label: "Stave",
        help: "Whether the music sweeps up across the page or runs straight.",
        kind: OptKind::Choice(&[("sweep", "Sweeping curve"), ("straight", "Straight")]),
    },
    OptDef {
        key: "words",
        label: "Big word",
        help: "Whether the biggest word stands upright or leans.",
        kind: OptKind::Choice(&[("upright", "Upright"), ("italic", "Italic")]),
    },
    OptDef {
        key: "labels",
        label: "Words at the notes",
        help: "Name every step, only edits, tests and failures, or none.",
        kind: OptKind::Choice(&[("all", "All"), ("important", "Important"), ("none", "None")]),
    },
    OptDef {
        key: "column",
        label: "Files and code",
        help: "Show the files and the code or output beside the music.",
        kind: OptKind::Toggle(true),
    },
];

/// The fonts it draws with.
pub const FACES: &[Face] = words::FACES;

/// The look's state.
#[derive(Default)]
pub struct Score {
    sheet: full::Sheet,
    card: card::Card,
}

impl Look for Score {
    fn full(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        self.card = card::Card::default();
        self.sheet.draw(ui, rect, cx);
    }
    fn hud(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        self.sheet = full::Sheet::default();
        self.card.draw(ui, rect, cx);
    }
}
