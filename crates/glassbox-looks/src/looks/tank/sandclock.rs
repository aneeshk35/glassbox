//! The strip of sand at the front: the whole session as coloured sand, with a snail to drag.

use egui::{Align2, Color32, ColorImage, Mesh, Pos2, Rect, Shape, TextureOptions, Ui, pos2, vec2};

use super::Tank;
use super::draw::{self, BOLD, WHITE, put_plate, sand_of, words};
use crate::host::{Cx, LookAction};
use crate::kit::{self, Ink, Path, blend, fade, hash01, rgb, text};
use crate::story::{self, Mood, Step, Story};

const PLAIN: Color32 = rgb(0x00f0_dcae);

/// Where the sand clock is.
pub struct Clock {
    r: Rect,
    u: f32,
    /// The first and last place the snail can be.
    from: f32,
    to: f32,
    small: bool,
    /// How round the glass is at the bottom corners.
    round: f32,
    text: f32,
    /// Left of the button that goes back to now.
    pub button: Option<Rect>,
}

impl Clock {
    pub fn new(r: Rect, u: f32, text: f32, story: &Story, round: Option<f32>) -> Clock {
        let small = round.is_some();
        let size = (15.5 * u).max(11.0) * text;
        let h = (size * 1.9).min(r.height() * 0.8);
        let button = (story.replay && !small).then(|| {
            let w = size * 7.6;
            Rect::from_min_size(
                pos2(r.right() - w - 14.0 * u, r.center().y - h * 0.5 + 1.0),
                vec2(w, h),
            )
        });
        let snail = if small { r.height() * 1.15 } else { 40.0 * u };
        let end = match button {
            Some(b) => b.left() - snail - 8.0 * u,
            None if small => r.right() - snail * 0.8,
            // Room for the time beside the snail.
            None => r.right() - snail - size * 4.4,
        };
        Clock {
            r,
            u,
            from: r.left() + snail,
            to: end.max(r.left() + snail + 20.0),
            small,
            round: round.unwrap_or(0.0),
            text: size,
            button,
        }
    }
    fn x(&self, pos: f32) -> f32 {
        self.from + (self.to - self.from) * pos.clamp(0.0, 1.0)
    }
}

/// One stretch of sand.
struct Bed {
    x0: f32,
    x1: f32,
    color: Color32,
}

/// The steps of one agent as stretches: each lasts until its next one begins.
fn beds(c: &Clock, story: &Story, steps: &[&Step], now: f32, last: bool) -> Vec<Bed> {
    let mut out: Vec<Bed> = Vec::new();
    let asks = story
        .needs
        .as_ref()
        .and_then(|n| n.step)
        .and_then(|i| story.steps.get(i))
        .map(|s| s.seq);
    for (i, s) in steps.iter().enumerate() {
        let x0 = c.x(story.axis.pos(s.start_ms));
        let end = match steps.get(i + 1) {
            Some(n) => story.axis.pos(n.start_ms),
            // While nothing is heard, nothing is made up: the sand stays plain.
            None if last && !story.quiet => 1.0,
            None => s.end_ms.map_or(story.cursor(), |e| story.axis.pos(e)),
        };
        let x1 = c.x(end).max(x0 + 1.5);
        let color = if asks == Some(s.seq) {
            draw::PINK
        } else {
            sand_of(s)
        };
        let later = blend(color, PLAIN, 0.72);
        if x1 <= now {
            out.push(Bed { x0, x1, color });
        } else if x0 >= now {
            out.push(Bed {
                x0,
                x1,
                color: later,
            });
        } else {
            out.push(Bed { x0, x1: now, color });
            out.push(Bed {
                x0: now,
                x1,
                color: later,
            });
        }
    }
    out
}

fn wave(x: f32) -> f32 {
    1.4 * (x * 0.012).sin() + 1.2 * (x * 0.031 + 1.0).sin()
}

/// Draws the sand and the snail, and lets both be dragged.
#[allow(clippy::too_many_lines)]
pub fn draw(tank: &mut Tank, ui: &mut Ui, cx: &mut Cx, c: &Clock) {
    let story = cx.story;
    let (r, u) = (c.r, c.u);
    let p = ui.painter().clone();
    let now = c.x(if story.steps.is_empty() {
        0.0
    } else {
        story.cursor()
    });

    let bar = Rect::from_min_max(
        r.min,
        pos2(c.button.map_or(r.right(), |b| b.left() - 4.0), r.bottom()),
    );
    let hit = kit::drag(ui, bar, "timeline", "Timeline");
    if (hit.dragged() || hit.clicked())
        && let Some(at) = hit.interact_pointer_pos()
    {
        cx.scrub(((at.x - c.from) / (c.to - c.from).max(1.0)).clamp(0.0, 1.0));
    }

    let key = tank.key(
        &(
            story.rev,
            r.min.x.to_bits(),
            r.min.y.to_bits(),
            now.to_bits(),
            u.to_bits(),
        ),
        r.size(),
        &p,
    );
    let top = |x: f32| r.top() + (3.0 + wave((x - r.left()) / u)) * u;
    let grains = tank.grains(ui);
    let mesh = tank.keep.get("sand", key, || {
        let mut m = Mesh::default();
        let mut ink = Ink::new(p.pixels_per_point());
        // The ground.
        let step = (8.0 * u).max(5.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = ((r.width() / step) as usize).clamp(2, 700);
        let edge: Vec<Pos2> = (0..=n)
            .map(|i| {
                #[allow(clippy::cast_precision_loss)]
                let x = r.left() + r.width() * i as f32 / n as f32;
                pos2(x, top(x))
            })
            .collect();
        let mut ground = edge.clone();
        if c.round > 1.0 {
            for k in 0..=6u8 {
                let a = f32::from(k) / 6.0 * std::f32::consts::FRAC_PI_2;
                ground.push(
                    r.right_bottom() + vec2(-c.round * (1.0 - a.cos()), -c.round * (1.0 - a.sin())),
                );
            }
            for k in (0..=6u8).rev() {
                let a = f32::from(k) / 6.0 * std::f32::consts::FRAC_PI_2;
                ground.push(
                    r.left_bottom() + vec2(c.round * (1.0 - a.cos()), -c.round * (1.0 - a.sin())),
                );
            }
        } else {
            ground.extend([r.right_bottom(), r.left_bottom()]);
        }
        ink.fill(
            &Path::poly(&ground, true),
            kit::Paint::down(
                r,
                blend(PLAIN, WHITE, 0.25),
                blend(PLAIN, rgb(0x00b0_8a50), 0.30),
            ),
        );
        // Coloured beds: each starts with a slanted, crumbly edge over the one before.
        let bed = |ink: &mut Ink, b: &Bed, y0: f32, y1: f32, round: bool, seed: u32| {
            let rows = (((y1 - y0) / (2.6 * u)).ceil()).clamp(3.0, 14.0);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let rows = rows as u32;
            let mid = f32::midpoint(y0, y1);
            let hill = |x: f32| wave((x - r.left()) / u * 1.35) * 0.7 * u;
            #[allow(clippy::cast_precision_loss)]
            let side = |x: f32, k: u32, i: u32| {
                let f = i as f32 / rows as f32;
                let y = y0 + (y1 - y0) * f + if round { 0.0 } else { hill(x) * (1.0 - f) };
                let jitter = (hash01(seed * 131 + k * 57 + i) - 0.5) * 3.0 * u;
                let belly = if round {
                    // Thin at both ends, like a lens.
                    let d = (1.0 - (2.0 * f - 1.0).powi(2)).max(0.0).sqrt();
                    (1.0 - d) * 7.0 * u * if k == 0 { 1.0 } else { -1.0 }
                } else {
                    0.0
                };
                pos2(x - (y - mid) * 0.5 + jitter + belly, y)
            };
            let mut pts: Vec<Pos2> = (0..=rows).rev().map(|i| side(b.x0, 0, i)).collect();
            if !round {
                // Its top follows the hills all beds share.
                let (a, z) = (side(b.x0, 0, 0).x, side(b.x1, 1, 0).x);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let n = ((z - a) / (14.0 * u)) as usize;
                #[allow(clippy::cast_precision_loss)]
                pts.extend((1..n).map(|i| {
                    let x = a + (z - a) * i as f32 / n as f32;
                    pos2(x, y0 + hill(x))
                }));
            }
            pts.extend((0..=rows).map(|i| side(b.x1, 1, i)));
            for q in &mut pts {
                q.x = q.x.min(r.right()).max(r.left());
            }
            ink.fill(&Path::poly(&pts, true), b.color);
        };
        let all: Vec<&Step> = story.steps.iter().chain(&story.ahead).collect();
        let of =
            |a: usize| -> Vec<&Step> { all.iter().copied().filter(|s| s.agent == a).collect() };
        #[allow(clippy::cast_possible_truncation)]
        for (i, b) in beds(c, story, &of(0), now, !matches!(story.mood, Mood::Empty))
            .iter()
            .enumerate()
        {
            let y0 = r.top() + if c.small { r.height() * 0.40 } else { 31.0 * u };
            // A little further to the right, so no gap shows at the crumbly edges.
            let wide = Bed {
                x0: b.x0,
                x1: b.x1 + 2.0 * u,
                color: b.color,
            };
            bed(&mut ink, &wide, y0, r.bottom(), false, i as u32 + 1);
        }
        if !c.small {
            #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
            for a in 1..story.agents.len() {
                let lane = (a - 1) % 3;
                let y = r.top() + (9.5 + lane as f32 * 7.2) * u;
                for (i, b) in beds(c, story, &of(a), now, false).iter().enumerate() {
                    bed(&mut ink, b, y, y + 6.6 * u, true, (a * 997 + i) as u32);
                }
            }
        }
        // A bright rim.
        ink.stroke_flat(&Path::poly(&edge, false), 1.6 * u, fade(WHITE, 0.55));
        m.append_ref(&std::sync::Arc::unwrap_or_clone(ink.into_mesh()));
        m
    });
    p.add(mesh);
    // Grains over it all.
    {
        let id = grains;
        let ppp = p.pixels_per_point();
        let mut m = Mesh::with_texture(id);
        let n = 48u32;
        #[allow(clippy::cast_precision_loss)]
        for i in 0..=n {
            let x = r.left() + r.width() * i as f32 / n as f32;
            for y in [top(x), r.bottom()] {
                m.vertices.push(egui::epaint::Vertex {
                    pos: pos2(x, y),
                    uv: pos2((x - r.left()) * ppp / 512.0, (y - r.top()) * ppp / 64.0),
                    color: WHITE,
                });
            }
        }
        for i in 0..n {
            let a = i * 2;
            m.indices.extend([a, a + 1, a + 2, a + 1, a + 3, a + 2]);
        }
        p.add(Shape::mesh(m));
    }

    // The snail.
    let (w, h) = if c.small {
        (r.height() * 1.9, r.height() * 1.45)
    } else {
        (76.0 * u, 58.0 * u)
    };
    let grab = if hit.dragged() { 1.06 } else { 1.0 };
    let at = Rect::from_center_size(
        pos2(
            now - w * 0.02,
            r.bottom() - h * if c.small { 0.50 } else { 0.55 },
        ),
        vec2(w, h) * grab,
    );
    if let Some(s) = tank
        .art
        .get(ui, "snail", vec2(w, h), 0, || draw::SNAIL.to_owned())
    {
        s.paint(&p, at, WHITE);
    }
    if c.small {
        return;
    }
    // The time beside it.
    let label = if story.replay || matches!(story.mood, Mood::Empty) || !story.busy() {
        story::clock(story.elapsed_ms())
    } else {
        "now".to_owned()
    };
    if !matches!(story.mood, Mood::Empty) {
        let tw = text::width(&p, &label, BOLD, c.text) + c.text * 1.3;
        let th = (c.text * 1.75).min(r.height() * 0.7);
        let mut x = at.right() + 5.0 * u;
        let limit = c.button.map_or(r.right() - 6.0, |b| b.left() - 6.0);
        if x + tw > limit {
            x = at.left() - tw - 5.0 * u;
        }
        let b = Rect::from_min_size(
            pos2(x, r.top() + r.height() * 0.46 - th / 2.0),
            vec2(tw, th),
        );
        draw::shadow(
            &p,
            b,
            th / 2.0,
            2.0 * u,
            4.0 * u,
            fade(rgb(0x003c_2800), 0.45),
        );
        put_plate(&p, b, th / 2.0, &[(0.0, WHITE), (1.0, WHITE)]);
        words(
            &p,
            b.center(),
            Align2::CENTER_CENTER,
            &label,
            BOLD,
            c.text,
            rgb(0x0006_324f),
        );
    }
    if let Some(b) = c.button {
        back_to_now(ui, cx, b, c.text);
    }
}

/// The way back while looking back.
pub fn back_to_now(ui: &mut Ui, cx: &mut Cx, b: Rect, size: f32) {
    let p = ui.painter().clone();
    let hit = kit::hit(ui, b, "back to now", "Back to now");
    let lift = if hit.hovered() { 0.16 } else { 0.0 };
    draw::shadow(
        &p,
        b,
        b.height() / 2.0,
        2.0,
        4.0,
        Color32::from_black_alpha(110),
    );
    put_plate(
        &p,
        b,
        b.height() / 2.0,
        &[
            (0.0, blend(rgb(0x0018_83b8), WHITE, lift)),
            (1.0, blend(rgb(0x000a_5488), WHITE, lift)),
        ],
    );
    draw::words_fit(
        &p,
        b.center(),
        Align2::CENTER_CENTER,
        "Back to now",
        BOLD,
        size,
        11.0,
        b.width() - size * 0.8,
        WHITE,
    );
    if hit.clicked() {
        cx.act(LookAction::GoLive);
    }
}

/// A patch of grains, light and dark, to lay over any colour.
pub fn grain_image() -> (ColorImage, TextureOptions) {
    let (w, h) = (512usize, 64usize);
    #[allow(clippy::cast_possible_truncation)]
    let pixels = (0..(w * h) as u32)
        .map(|k| {
            let (a, b) = (hash01(k), hash01(k.wrapping_add(700_001)));
            if b > 0.965 {
                fade(WHITE, 0.42)
            } else if b < 0.035 {
                fade(rgb(0x005a_3608), 0.34)
            } else if a > 0.5 {
                fade(WHITE, (a - 0.5) * 0.30)
            } else {
                fade(rgb(0x0060_3c10), (0.5 - a) * 0.32)
            }
        })
        .collect();
    let img = ColorImage::new([w, h], pixels);
    (img, TextureOptions::LINEAR_REPEAT)
}
