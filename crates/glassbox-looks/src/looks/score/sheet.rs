//! What the page is made of: its colours, and where everything goes at any size.

use egui::{Color32, Rect, pos2};

use super::plan::{Caps, LANES, System};
use super::stave::{Curve, KNOTS, Ruler};
use crate::host::Cx;
use crate::kit::{blend, fade, rgb};

/// The colours of one paper.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colours {
    /// Top left and bottom right of the sheet.
    pub paper: [Color32; 2],
    pub ink: Color32,
    /// Quieter words.
    pub quiet: Color32,
    /// Lines not written on yet.
    pub blank: Color32,
    /// Everything while the agent waits.
    pub hush: Color32,
    /// The shadow the lines throw.
    pub shadow: Color32,
    /// Hair lines between rows.
    pub hair: Color32,
    pub text_in_code: Color32,
    /// Needs you, and nothing else.
    pub red: Color32,
    pub on_red: Color32,
    /// The dent of the plate: its dark and its bright side.
    pub dent: [Color32; 2],
    pub grain: f32,
}

/// The ink on a paper when the user picks none.
pub fn own_ink(paper: &str) -> Color32 {
    match paper {
        "ivory" => rgb(0x1c_1a24),
        "night" => rgb(0xdd_e5f2),
        _ => rgb(0x0d_1933),
    }
}

impl Colours {
    pub fn of(cx: &Cx) -> Colours {
        let (paper, ink, tint, red, night) = match cx.choice("paper") {
            "ivory" => (
                [rgb(0xf7_f2e6), rgb(0xed_e5d3)],
                own_ink("ivory"),
                rgb(0x9a_876a),
                rgb(0xd3_2b10),
                false,
            ),
            "night" => (
                [rgb(0x15_2038), rgb(0x0d_1526)],
                own_ink("night"),
                rgb(0x56_719e),
                rgb(0xff_563a),
                true,
            ),
            _ => (
                [rgb(0xf3_f6fa), rgb(0xe8_ecf3)],
                own_ink(""),
                rgb(0x6f_89b2),
                rgb(0xd3_2b10),
                false,
            ),
        };
        let mid = blend(paper[0], paper[1], 0.5);
        let own = readable(cx.colour("ink", ink), ink, mid);
        Colours {
            paper,
            ink: own,
            quiet: blend(own, mid, 0.17),
            blank: blend(tint, mid, if night { 0.1 } else { 0.18 }),
            hush: blend(own, mid, if night { 0.48 } else { 0.36 }),
            shadow: if night {
                Color32::from_black_alpha(80)
            } else {
                fade(tint, 0.2)
            },
            hair: blend(tint, mid, 0.62),
            text_in_code: if own == ink {
                if night {
                    rgb(0x9f_bdf0)
                } else {
                    blend(rgb(0x2c_4a86), tint, 0.1)
                }
            } else {
                blend(own, tint, 0.45)
            },
            red,
            on_red: if night {
                rgb(0x1a_0a08)
            } else {
                Color32::WHITE
            },
            dent: if night {
                [
                    Color32::from_black_alpha(130),
                    Color32::from_white_alpha(26),
                ]
            } else {
                [fade(blend(tint, ink, 0.4), 0.5), Color32::WHITE]
            },
            grain: if night { 0.5 } else { 1.0 },
        }
    }
}

/// How far apart two colours are for the eye (1 to 21).
fn contrast(a: Color32, b: Color32) -> f32 {
    let light = |c: Color32| {
        let c = egui::Rgba::from(c);
        0.05 + 0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}

/// Red says that you are needed, and nothing else may.
fn is_red(c: Color32) -> bool {
    i32::from(c.r()) - i32::from(c.g().max(c.b())) > 64
}

/// The chosen ink, moved towards the paper's own ink until it can be read and is not red.
fn readable(own: Color32, ink: Color32, paper: Color32) -> Color32 {
    (0..10u8)
        .map(|i| blend(own, ink, f32::from(i) / 10.0))
        .find(|c| contrast(*c, paper) >= 5.0 && !is_red(*c))
        .unwrap_or(ink)
}

/// How the page is cut, before anything is known of the music.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cut {
    pub w: f32,
    pub h: f32,
    pub straight: bool,
    pub column: bool,
    /// Room kept at the foot for the key and the timeline of a long session.
    pub foot: f32,
    /// How wide a letter of a helper's name is.
    pub letter: f32,
    /// How much bigger the music is while there is little of it (1: as designed).
    pub zoom: f32,
    /// Staves of helpers under the line on show.
    pub lanes: usize,
    /// A long question needs the page: the music waits at its foot, and only the music.
    pub low: bool,
}

/// Where the parts of the page are, in design units.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub cut: Cut,
    /// Everything else stands beside each other (not in a column).
    pub wide: bool,
    /// How big the giant words are, next to the design.
    pub u: f32,
    pub curve: Curve,
    /// The first and last place for notes.
    pub x: [f32; 2],
    /// Helpers' staves end before this.
    pub lanes_to: f32,
    pub foot: f32,
    /// Older lines, the latest first, and from where to where they run.
    pub small: Vec<Curve>,
    pub small_x: [f32; 2],
}

/// The curve of the approved design at 1440 x 900: x, height (0 at its top, 1 at its start), and
/// the space between lines.
const SWEEP: [(f32, f32, f32); KNOTS] = [
    (-40.0, 1.0, 7.6),
    (150.0, 0.969, 8.35),
    (330.0, 0.898, 9.15),
    (480.0, 0.780, 9.95),
    (660.0, 0.591, 11.0),
    (834.0, 0.373, 12.4),
    (1000.0, 0.196, 14.0),
    (1180.0, 0.071, 16.1),
    (1340.0, 0.018, 18.8),
    (1480.0, 0.0, 22.5),
];

impl Page {
    /// `later`: lines came before this one. `carried`: helpers play from its very start.
    pub fn new(cut: Cut, later: bool, carried: bool) -> Page {
        let Cut { w, h, .. } = cut;
        let wide = w >= h * 1.15;
        let (uw, uh) = (w / 1440.0, h / 900.0);
        let u = uw.min(uh).clamp(0.72, 1.7);
        let ks = (uw * uh).sqrt().min(uh * 1.12).clamp(0.84, 1.6);
        let (from, to) = match (cut.straight, wide, later) {
            (true, true, _) => (0.60 * h, 0.60 * h),
            (true, false, _) => (0.50 * h, 0.50 * h),
            (false, true, false) => (0.725 * h, 0.725 * h - (0.488 * h).min(0.36 * w)),
            (false, true, true) => {
                let from = if carried { 0.635 } else { 0.68 } * h;
                (from, from - (0.225 * h).min(0.2 * w))
            }
            (false, false, false) => (0.57 * h, 0.57 * h - (0.25 * w).min(0.24 * h)),
            (false, false, true) => (0.57 * h, 0.57 * h - (0.13 * w).min(0.14 * h)),
        };
        let flat = if cut.straight {
            1.0
        } else if later {
            0.35
        } else {
            0.0
        };
        // Staves of helpers run beside the main one, which must not swell away from them where
        // they are as long as the page.
        let flat = if !wide {
            0.8_f32.max(flat)
        } else if cut.lanes > 0 && !cut.column {
            0.7_f32.max(flat)
        } else {
            flat
        };
        let (from, to) = if cut.low {
            #[allow(clippy::cast_precision_loss)]
            let under = (cut.lanes as f32 * 7.2 + 3.6) * 10.0 * ks;
            let from = (0.85 * h).min(h - 24.0 - cut.foot - under);
            let rise = if cut.straight {
                0.0
            } else {
                (0.2 * h).min(0.17 * w)
            };
            (from, from - rise)
        } else {
            (from, to)
        };
        let zoom = |i: usize| {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / (KNOTS - 1) as f32;
            1.0 + (cut.zoom - 1.0) * crate::kit::mix(1.0, 0.35, t)
        };
        let curve = Curve {
            x: std::array::from_fn(|i| SWEEP[i].0 * uw),
            y: std::array::from_fn(|i| to + SWEEP[i].1 * (from - to)),
            s: std::array::from_fn(|i| {
                crate::kit::mix(SWEEP[i].2, 10.6, flat)
                    * ks
                    * zoom(i)
                    * if carried && wide { 0.86 } else { 1.0 }
            }),
        };
        // Later lines begin with their names, and nothing tall may stand in those.
        let x0 = (50.0 + 4.1 * curve.s(54.0)).max(if later { 172.0 } else { 0.0 });
        let mut p = Page {
            cut,
            wide,
            u,
            x: [x0, w - 46.0],
            lanes_to: if wide && cut.column {
                0.58 * w - 22.0
            } else {
                w - 24.0
            },
            foot: h - 24.0 - cut.foot,
            small: Vec::new(),
            small_x: [0.565 * w, w - 26.0],
            curve,
        };
        if later && !cut.low {
            p.older();
        }
        p
    }

    /// Curves for older lines in the free corner above this one.
    fn older(&mut self) {
        let [a, b] = self.small_x;
        // Room for the upright line and its clock where the page has it.
        let tall = 116.0 * (self.cut.h / 900.0).min(1.0);
        let clear =
            |x: f32| self.curve.y(x) - (7.4 * self.curve.s(x)).max(2.0 * self.curve.s(x) + tall);
        let (top_a, top_b) = (136.0, 116.0);
        let room = (clear(b) - top_b).min(clear(a) - top_a);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = if room < 20.0 {
            usize::from(room > -24.0)
        } else {
            ((room / 60.0).round() as usize).clamp(1, 4)
        };
        for i in 0..n {
            #[allow(clippy::cast_precision_loss)]
            let (i, n) = (i as f32, n as f32);
            let t = if n > 1.0 { i / (n - 1.0) } else { 0.35 };
            let s = (5.6 - 0.35 * i) * self.u.max(0.85);
            let x: [f32; KNOTS] = std::array::from_fn(|k| {
                #[allow(clippy::cast_precision_loss)]
                let k = k as f32 / (KNOTS - 1) as f32;
                crate::kit::mix(a - 20.0, b + 20.0, k)
            });
            let y = std::array::from_fn(|k| {
                #[allow(clippy::cast_precision_loss)]
                let u = k as f32 / (KNOTS - 1) as f32;
                let low = clear(x[k]) - 4.0;
                let high = crate::kit::mix(top_a, top_b, u);
                crate::kit::mix(low, high, t)
            });
            self.small.push(Curve {
                x,
                y,
                s: [s; KNOTS],
            });
        }
    }

    pub fn ruler(&self) -> Ruler {
        Ruler::new(&self.curve, self.x[0], self.x[1])
    }

    /// How much music fits, for helpers that come in at `x`.
    pub fn caps(&self, x: f32) -> Caps {
        let r = self.ruler();
        let s = self.curve.s(x);
        let slots = if self.wide {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let n = ((self.foot - self.curve.y(x) - 3.0 * s) / (7.4 * s))
                .floor()
                .max(0.0) as usize;
            n
        } else {
            LANES
        };
        Caps {
            full: r.len(),
            lanes: if self.lanes_to >= self.x[1] {
                r.len()
            } else {
                r.q(self.lanes_to)
            },
            slots: slots.clamp(1, LANES),
            letter: self.cut.letter / s,
        }
    }

    /// How far apart the staves are (spaces) with `lanes` helpers' staves that begin at `x`.
    pub fn pitch(&self, x: f32, lanes: usize) -> f32 {
        if !self.wide || lanes == 0 {
            return 10.6;
        }
        let s = self.curve.s(x);
        #[allow(clippy::cast_precision_loss)]
        let p = (self.foot - self.curve.y(x) - 4.6 * s) / (lanes as f32 * s);
        p.clamp(7.0, 12.4)
    }

    /// The same for the staves of a line, wherever `place` puts them.
    pub fn pitch_of(&self, sys: &System, place: &dyn Fn(f32) -> f32) -> f32 {
        let lanes = sys.spans.iter().map(|s| s.lane).max().unwrap_or(0);
        let x = sys
            .spans
            .iter()
            .map(|s| place(s.q[0]))
            .fold(f32::INFINITY, f32::min);
        self.pitch(if x.is_finite() { x } else { 0.34 * self.cut.w }, lanes)
    }

    /// The box for code and output, below everything `low` reaches (bottom of the lowest stave
    /// where the page is a column).
    pub fn code(&self, low: f32) -> Option<Rect> {
        if !self.cut.column || self.cut.low {
            return None;
        }
        let Cut { w, .. } = self.cut;
        let r = if self.wide {
            let x = 0.58 * w;
            let x = if w - x > 860.0 { w - 860.0 } else { x };
            let top = self.curve.y(x) + 2.0 * self.curve.s(x) + 50.0;
            Rect::from_min_max(pos2(x, top), pos2(w - 38.0, self.foot))
        } else {
            Rect::from_min_max(
                pos2((0.36 * w).max(330.0), low + 34.0),
                pos2(w - 38.0, self.foot),
            )
        };
        (r.height() > 96.0 && r.width() > 200.0).then_some(r)
    }

    /// The box for the list of files.
    pub fn files(&self, low: f32) -> Option<Rect> {
        if !self.cut.column || self.cut.low {
            return None;
        }
        let Cut { w, .. } = self.cut;
        let r = if self.wide {
            let top = self.curve.y(58.0)
                + 2.0 * self.curve.s(58.0)
                + if self.cut.straight { 72.0 } else { 58.0 };
            Rect::from_min_max(
                pos2(58.0, top),
                pos2((0.262 * w).clamp(300.0, 380.0), self.foot),
            )
        } else {
            Rect::from_min_max(
                pos2(58.0, low + 34.0),
                pos2((0.36 * w).max(330.0) - 40.0, self.foot),
            )
        };
        (r.height() > 40.0 && r.width() > 160.0).then_some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_chosen_ink_can_be_read_and_is_never_the_red_that_calls_you() {
        let papers = [
            (rgb(0xee_f1f6), rgb(0x0d_1933)),
            (rgb(0xf2_ebdc), rgb(0x1c_1a24)),
            (rgb(0x11_1a2f), rgb(0xdd_e5f2)),
        ];
        for (paper, ink) in papers {
            assert_eq!(readable(ink, ink, paper), ink);
            for own in [
                0xd3_2b10, 0xff_0000, 0xff_ffff, 0x00_0000, 0xff_ff00, 0x80_8080,
            ] {
                let c = readable(rgb(own), ink, paper);
                assert!(contrast(c, paper) >= 5.0, "{own:06x} on {paper:?}");
                assert!(!is_red(c), "{own:06x} on {paper:?}");
            }
            let green = if contrast(ink, rgb(0)) > 8.0 {
                0x8f_d6b0
            } else {
                0x1f_5a3c
            };
            assert_eq!(readable(rgb(green), ink, paper), rgb(green));
        }
    }
}
