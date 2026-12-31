//! A plain drawing of the tank for when there is no graphics device to draw the real one.

use egui::{Painter, Rect, pos2, vec2};

use super::draw::small_fish;
use super::mesh::Build;
use super::world::{Life, Room, Spot};
use crate::kit::{Ink, Paint, Path, blend, rgb};
use crate::story::{Mood, Story};

pub fn water(
    p: &Painter,
    g: &Rect,
    round: f32,
    r: &Room,
    story: &Story,
    places: &[Spot],
    life: &Life,
) {
    let p = p.with_clip_rect(g.intersect(p.clip_rect()));
    let mut ink = Ink::new(p.pixels_per_point());
    let (top, low) = match story.mood {
        Mood::Done => (rgb(0x00fd_e08a), rgb(0x0058_b8a8)),
        Mood::Failed => (rgb(0x009a_a868), rgb(0x0040_5c38)),
        _ => (rgb(0x0092_e6f6), rgb(0x0012_74b4)),
    };
    ink.fill(&Path::rounded(*g, round), Paint::down(*g, top, low));
    let floor = g.bottom() - g.height() * 0.24;
    let sand = Path::smooth(
        &[
            pos2(g.left() - 9.0, floor + 14.0),
            pos2(g.left() + g.width() * 0.3, floor),
            pos2(g.left() + g.width() * 0.7, floor + 8.0),
            pos2(g.right() + 9.0, floor),
            pos2(g.right() + 9.0, g.bottom() + 9.0),
            pos2(g.left() - 9.0, g.bottom() + 9.0),
        ],
        true,
    );
    ink.fill(&sand, rgb(0x00f3_dca6));
    let colours = [
        0x00f5_b81c,
        0x002f_c67a,
        0x00f0_6a1f,
        0x004c_b53a,
        0x002f_8df0,
        0x008a_66e6,
    ];
    for (i, f) in story.files.iter().take(places.len()).enumerate() {
        let at = r.project(places[i].at);
        #[allow(clippy::cast_precision_loss)]
        let h = r.scale() * (0.5 + 0.35 * (1.0 + f.add as f32).ln().min(4.0));
        for k in -2..=2i8 {
            let lean = f32::from(k) * 0.16;
            let tip = at + vec2(lean * h, -h * (1.0 - lean.abs()));
            ink.stroke(
                &Path::poly(&[at, tip], false),
                0.09 * r.scale(),
                rgb(colours[i % 6]),
            );
        }
    }
    for f in &life.fish {
        let at = r.project(f.at);
        let (c, w) = match f.build {
            Build::Gold => (rgb(0x00ff_6a2a), 2.6),
            Build::Angel => (rgb(0x00ff_c400), 1.3),
            Build::Dart => (rgb(0x001b_5fe0), 1.5),
            Build::Round => (rgb(0x0012_a58c), 1.2),
        };
        small_fish(
            &mut ink,
            at,
            w * r.scale() * f.s.min(1.6),
            c,
            blend(c, rgb(0), 0.35),
            f.build == Build::Angel,
        );
    }
    ink.paint(&p);
}
