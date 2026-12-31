//! Colours of the flaps and of the metal around them.

use egui::Color32;

use crate::kit::rgb;
use crate::story::Kind;

/// How a flap is painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Style {
    /// The board's own colour, with bright, older and failed lettering.
    Plain,
    Old,
    Wrong,
    /// Looks something up.
    Blue,
    /// Changes a file.
    Orange,
    /// Runs, thinks, starts a helper.
    Cream,
    Done,
    Good,
    Bad,
    /// Needs you. Nothing else is yellow.
    Needs,
    /// One of [`CREW`].
    Crew(u8),
}

/// The helpers' colours: (light, body, dark, lettering).
pub const CREW: [(u32, u32, u32, u32); 5] = [
    (0x1f7f78, 0x17645f, 0x0d4541, 0xfff6e6),
    (0xeab0ad, 0xd99494, 0xa86064, 0x2c0f12),
    (0x7c6bb0, 0x5e4f91, 0x3a2f63, 0xfaf3ff),
    (0xa98463, 0x86634a, 0x563c2b, 0xfff3e2),
    (0xb9c4cf, 0x94a3b2, 0x5f6e7e, 0x141c26),
];

/// The colour of helper `i` (1 is the first).
pub fn crew(i: usize) -> u8 {
    (i.saturating_sub(1) % CREW.len()) as u8
}

/// The board's colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Board {
    Black,
    Navy,
    Cream,
}

/// The frame's metal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Metal {
    Brass,
    Steel,
    Iron,
}

impl Board {
    pub fn parse(s: &str) -> Board {
        match s {
            "navy" => Board::Navy,
            "cream" => Board::Cream,
            _ => Board::Black,
        }
    }
    /// The flap and its lettering.
    pub fn colours(self, s: Style) -> (u32, u32) {
        let (bg, ink, old, wrong) = match self {
            Board::Black => (0x2b2a2b, 0xfff3da, 0xdccfb6, 0xff9c86),
            Board::Navy => (0x1c3352, 0xf6f3ea, 0xc5cfdd, 0xffa390),
            Board::Cream => (0xefe4cb, 0x1a1510, 0x4b4135, 0xb3261a),
        };
        match s {
            Style::Plain => (bg, ink),
            Style::Old => (bg, old),
            Style::Wrong => (bg, wrong),
            Style::Blue => (
                if self == Board::Navy {
                    0x3f82b5
                } else {
                    0x2a628f
                },
                0xfff6e6,
            ),
            Style::Orange => (0xc4501d, 0xfffaf0),
            // On a cream board the same step is dark.
            Style::Cream if self == Board::Cream => (0x3a352f, 0xfff3da),
            Style::Cream => (0xf1e4c8, 0x1f1a14),
            Style::Done if self == Board::Cream => (0x3b7558, 0xf4fff6),
            Style::Done => (0x22503c, 0xd9f0dc),
            Style::Good => (0x1f6a47, 0xfff8e6),
            Style::Bad => (0xbd2c1b, 0xfff6e6),
            Style::Needs => (0xffd400, 0x171204),
            Style::Crew(i) => {
                let c = CREW[usize::from(i) % CREW.len()];
                (c.1, c.3)
            }
        }
    }
    pub fn ink(self, s: Style) -> Color32 {
        rgb(self.colours(s).1)
    }
    /// The strip with the names of the columns, and its lettering.
    pub fn strip(self) -> (u32, u32) {
        match self {
            Board::Black => (0x1b1917, 0xdccba9),
            Board::Navy => (0x101d31, 0xc9d3e2),
            Board::Cream => (0xd8c7a3, 0x3a3026),
        }
    }
}

impl Metal {
    pub fn parse(s: &str) -> Metal {
        match s {
            "steel" => Metal::Steel,
            "iron" => Metal::Iron,
            _ => Metal::Brass,
        }
    }
    /// Top to bottom: edge light, light, middle, dark, bottom edge.
    pub fn stops(self) -> [u32; 5] {
        match self {
            Metal::Brass => [0xf0d39a, 0xd2aa66, 0xbd914c, 0x96703a, 0x5d421e],
            Metal::Steel => [0xf4f6f6, 0xc8ced2, 0xa9b1b7, 0x838d95, 0x4b545c],
            Metal::Iron => [0x7f9d8a, 0x3f6552, 0x2f5141, 0x21402f, 0x11241a],
        }
    }
    /// A thin light along the edge.
    pub fn shine(self) -> &'static str {
        match self {
            Metal::Brass => "#ffedc4",
            Metal::Steel => "#ffffff",
            Metal::Iron => "#b9d6c3",
        }
    }
    /// Lettering on it, and the light or dark line that makes it look pressed in.
    pub fn ink(self) -> (Color32, Color32) {
        match self {
            Metal::Brass => (
                rgb(0x1d1104),
                Color32::from_rgba_unmultiplied(0xf3, 0xd9, 0xa2, 0xaa),
            ),
            Metal::Steel => (
                rgb(0x14181b),
                Color32::from_rgba_unmultiplied(0xff, 0xff, 0xff, 0x99),
            ),
            Metal::Iron => (
                rgb(0xf4ead2),
                Color32::from_rgba_unmultiplied(0, 0, 0, 0x99),
            ),
        }
    }
    /// Screw heads: (shadow, head, slot).
    pub fn screw(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Metal::Brass => ("#4e3614", "#e7c78a", "#5d421e"),
            Metal::Steel => ("#3b4248", "#e6eaec", "#565f66"),
            Metal::Iron => ("#0d1b14", "#d6b06a", "#4e3614"),
        }
    }
}

/// The colour of a step on the first flap and on the status flap.
pub fn style_of(k: Kind) -> Style {
    match k {
        Kind::Read | Kind::Search | Kind::Web => Style::Blue,
        Kind::Edit => Style::Orange,
        Kind::Reply => Style::Good,
        Kind::Prompt | Kind::Think | Kind::Spawn | Kind::Run | Kind::Tool => Style::Cream,
    }
}

/// The colour of a step on the clock's paper face.
pub fn on_dial(k: Kind, failed: bool) -> Color32 {
    if failed {
        return rgb(0xc8301e);
    }
    match k {
        Kind::Read | Kind::Search | Kind::Web => rgb(0x2a628f),
        Kind::Edit => rgb(0xc4501d),
        Kind::Run | Kind::Tool => rgb(0x3a352f),
        Kind::Prompt | Kind::Think | Kind::Spawn => rgb(0xa89a82),
        Kind::Reply => rgb(0x1f6a47),
    }
}
