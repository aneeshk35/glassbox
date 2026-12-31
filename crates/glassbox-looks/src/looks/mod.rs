//! The looks. Each lives in its own file behind its own feature.

use egui::Color32;
use serde::{Deserialize, Serialize};

use crate::host::Look;
use crate::options::{OptDef, Opts};

#[cfg(feature = "deck")]
pub mod deck;
#[cfg(feature = "flaps")]
pub mod flaps;
#[cfg(feature = "metro")]
pub mod metro;
#[cfg(feature = "poster")]
pub mod poster;
#[cfg(feature = "score")]
pub mod score;
#[cfg(feature = "tank")]
pub mod tank;
#[cfg(feature = "town")]
pub mod town;
#[cfg(feature = "window")]
pub mod window;

/// Which look.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LookId {
    /// A pocket tape recorder on a desk.
    Deck,
    /// A toy island town that the session builds.
    Town,
    /// A city metro map that draws itself.
    Metro,
    /// A sunlit fish tank.
    Tank,
    /// A split-flap departures board.
    Flaps,
    /// A stained-glass window.
    Window,
    /// Cut-paper posters.
    Poster,
    /// A page of sheet music.
    Score,
}

impl LookId {
    /// Every look, in the order the picker shows them.
    pub const ALL: [LookId; 8] = [
        LookId::Deck,
        LookId::Town,
        LookId::Metro,
        LookId::Tank,
        LookId::Flaps,
        LookId::Window,
        LookId::Poster,
        LookId::Score,
    ];

    /// Its id in `config.toml` and file names.
    pub fn id(self) -> &'static str {
        match self {
            LookId::Deck => "deck",
            LookId::Town => "town",
            LookId::Metro => "metro",
            LookId::Tank => "tank",
            LookId::Flaps => "flaps",
            LookId::Window => "window",
            LookId::Poster => "poster",
            LookId::Score => "score",
        }
    }

    /// Whether it is in this build (each look has its own feature; the app has them all).
    pub fn built(self) -> bool {
        match self {
            LookId::Deck => cfg!(feature = "deck"),
            LookId::Town => cfg!(feature = "town"),
            LookId::Metro => cfg!(feature = "metro"),
            LookId::Tank => cfg!(feature = "tank"),
            LookId::Flaps => cfg!(feature = "flaps"),
            LookId::Window => cfg!(feature = "window"),
            LookId::Poster => cfg!(feature = "poster"),
            LookId::Score => cfg!(feature = "score"),
        }
    }

    pub fn parse(s: &str) -> Option<LookId> {
        LookId::ALL.into_iter().find(|l| l.id() == s)
    }

    /// Its name.
    pub fn label(self) -> &'static str {
        match self {
            LookId::Deck => "Field Recorder",
            LookId::Town => "Little Town",
            LookId::Metro => "Metro",
            LookId::Tank => "Aquarium",
            LookId::Flaps => "Departures",
            LookId::Window => "Stained Glass",
            LookId::Poster => "Loud Poster",
            LookId::Score => "Sheet Music",
        }
    }

    /// The colour it draws for a colour option the user has not set, with these options.
    #[allow(unused_variables)]
    pub fn own_colour(self, opts: &Opts, key: &str) -> Option<Color32> {
        match (self, key) {
            #[cfg(feature = "metro")]
            (LookId::Metro, "line") => Some(metro::own_line(opts.choice(self.options(), "map"))),
            #[cfg(feature = "score")]
            (LookId::Score, "ink") => Some(score::own_ink(opts.choice(self.options(), "paper"))),
            _ => None,
        }
    }

    /// One plain sentence about it.
    pub fn about(self) -> &'static str {
        match self {
            LookId::Deck => "A pocket tape recorder whose screen changes colour with each job.",
            LookId::Town => "A toy island town that grows a building for every file.",
            LookId::Metro => "A metro map that lays one station for every step.",
            LookId::Tank => "A fish tank where the agent tends a reef made of your files.",
            LookId::Flaps => "A clattering split-flap board that lists every step.",
            LookId::Window => "A stained-glass window that lights up pane by pane.",
            LookId::Poster => "Cut-paper posters with giant words you can read across the room.",
            LookId::Score => "A printed page of music where every step is written as notes.",
        }
    }

    /// The options of its own (see also [`crate::options::COMMON`]).
    pub fn options(self) -> &'static [OptDef] {
        match self {
            #[cfg(feature = "deck")]
            LookId::Deck => deck::OPTIONS,
            #[cfg(feature = "town")]
            LookId::Town => town::OPTIONS,
            #[cfg(feature = "metro")]
            LookId::Metro => metro::OPTIONS,
            #[cfg(feature = "tank")]
            LookId::Tank => tank::OPTIONS,
            #[cfg(feature = "flaps")]
            LookId::Flaps => flaps::OPTIONS,
            #[cfg(feature = "window")]
            LookId::Window => window::OPTIONS,
            #[cfg(feature = "poster")]
            LookId::Poster => poster::OPTIONS,
            #[cfg(feature = "score")]
            LookId::Score => score::OPTIONS,
            #[allow(unreachable_patterns, reason = "a look left out of this build")]
            _ => &[],
        }
    }

    /// The fonts it draws with (loaded only while it is on screen).
    pub fn faces(self) -> &'static [crate::kit::Face] {
        match self {
            #[cfg(feature = "deck")]
            LookId::Deck => deck::FACES,
            #[cfg(feature = "town")]
            LookId::Town => town::FACES,
            #[cfg(feature = "metro")]
            LookId::Metro => metro::FACES,
            #[cfg(feature = "tank")]
            LookId::Tank => tank::FACES,
            #[cfg(feature = "flaps")]
            LookId::Flaps => flaps::FACES,
            #[cfg(feature = "window")]
            LookId::Window => window::FACES,
            #[cfg(feature = "poster")]
            LookId::Poster => poster::FACES,
            #[cfg(feature = "score")]
            LookId::Score => score::FACES,
            #[allow(unreachable_patterns, reason = "a look left out of this build")]
            _ => &[],
        }
    }

    /// A new look (it bakes and loads what it needs when first drawn).
    pub fn make(self) -> Box<dyn Look> {
        match self {
            #[cfg(feature = "deck")]
            LookId::Deck => Box::<deck::Deck>::default(),
            #[cfg(feature = "town")]
            LookId::Town => Box::<town::Town>::default(),
            #[cfg(feature = "metro")]
            LookId::Metro => Box::<metro::Metro>::default(),
            #[cfg(feature = "tank")]
            LookId::Tank => Box::<tank::Tank>::default(),
            #[cfg(feature = "flaps")]
            LookId::Flaps => Box::<flaps::Flaps>::default(),
            #[cfg(feature = "window")]
            LookId::Window => Box::<window::Window>::default(),
            #[cfg(feature = "poster")]
            LookId::Poster => Box::<poster::Poster>::default(),
            #[cfg(feature = "score")]
            LookId::Score => Box::<score::Score>::default(),
            #[allow(unreachable_patterns, reason = "a look left out of this build")]
            _ => Box::new(crate::host::Blank),
        }
    }
}
