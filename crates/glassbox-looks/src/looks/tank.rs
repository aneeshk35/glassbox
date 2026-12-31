//! Aquarium: a sunlit fish tank. The big fish is the agent and swims to what it works on; every
//! file grows a coral with its added lines; helpers are small fish; the sand at the front is the
//! session, with a snail to drag along it.

mod card;
mod draw;
mod flat;
mod full;
mod gpu;
mod mesh;
mod sandclock;
mod sign;
mod small;
#[cfg(test)]
mod tests;
mod world;

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use egui::epaint::RectShape;
use egui::{Color32, CornerRadius, Mesh, Painter, Rect, TextureHandle, TextureId, Ui, Vec2, pos2};

use crate::host::{Cx, Look, Pace};
use crate::kit::text::{self, Letters};
use crate::kit::{Art, Face, Glide, gpu as kgpu};
use crate::options::{OptDef, OptKind};

/// What can be changed.
pub const OPTIONS: &[OptDef] = &[
    OptDef {
        key: "water",
        label: "Water",
        help: "The colour of the water and the light in it.",
        kind: OptKind::Choice(&[
            ("blue", "Clear blue"),
            ("deep", "Deep sea"),
            ("green", "Tropical green"),
            ("night", "Night"),
        ]),
    },
    OptDef {
        key: "fish",
        label: "Big fish",
        help: "The fish that is the agent.",
        kind: OptKind::Choice(&[
            ("orange", "Orange veiltail"),
            ("koi", "White and red koi"),
            ("tang", "Blue tang"),
        ]),
    },
    OptDef {
        key: "lid",
        label: "Lid and cabinet",
        help: "What the tank is made of. Black also makes the lists and the code dark.",
        kind: OptKind::Choice(&[
            ("white", "White enamel"),
            ("wood", "Wood"),
            ("black", "Black"),
        ]),
    },
    OptDef {
        key: "rays",
        label: "Light rays",
        help: "Shafts of sunlight falling through the water.",
        kind: OptKind::Toggle(true),
    },
    OptDef {
        key: "bubbles",
        label: "Bubbles",
        help: "Air rising from the sand and from the chest.",
        kind: OptKind::Toggle(true),
    },
    OptDef {
        key: "tags",
        label: "Name tags",
        help: "Names on every coral and helper. Off, only the files being worked on are named.",
        kind: OptKind::Toggle(true),
    },
    OptDef {
        key: "quality",
        label: "Picture",
        help: "Light uses less of the graphics chip and its memory; the water looks a little softer.",
        kind: OptKind::Choice(&[("sharp", "Sharp"), ("light", "Light")]),
    },
];

/// The fonts it draws with.
pub const FACES: &[Face] = &[draw::BOLD, draw::TEXT, draw::MONO, draw::MONO_BOLD];

/// Meshes that stay the same from frame to frame.
#[derive(Default)]
struct Keep(HashMap<&'static str, (u64, Arc<Mesh>)>);

impl Keep {
    fn get(&mut self, name: &'static str, key: u64, make: impl FnOnce() -> Mesh) -> Arc<Mesh> {
        if let Some((k, m)) = self.0.get(name)
            && *k == key
        {
            return m.clone();
        }
        let m = Arc::new(make());
        self.0.insert(name, (key, m.clone()));
        m
    }
}

/// The look's state.
#[derive(Default)]
pub struct Tank {
    world: world::World,
    /// The renderer, whether its tank is the long one, and its samples.
    gpu: Option<(gpu::Gpu, bool, u32)>,
    keep: Keep,
    art: Art,
    letters: HashMap<String, Arc<Letters>>,
    grains: Option<TextureHandle>,
    /// The size the picture should have, and since when.
    want: ((u32, u32), f64),
    /// Columns in the list of steps.
    cols: Glide,
    /// The agent whose work the card shows; none follows what happens now.
    tab: Option<String>,
}

impl Look for Tank {
    fn full(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        full::draw(self, ui, rect, cx);
        self.art.sweep(240);
    }
    fn hud(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        small::draw(self, ui, rect, cx);
        self.art.sweep(240);
    }
}

impl Tank {
    fn taste(&self, cx: &Cx) -> world::Taste {
        world::Taste {
            water: cx.choice("water"),
            fish: cx.choice("fish"),
            rays: cx.on("rays"),
            bubbles: cx.on("bubbles"),
        }
    }

    /// A number that changes when a kept mesh must be made again.
    fn key(&self, what: &impl Hash, size: Vec2, p: &Painter) -> u64 {
        let mut h = DefaultHasher::new();
        what.hash(&mut h);
        [size.x, size.y, p.pixels_per_point()]
            .map(f32::to_bits)
            .hash(&mut h);
        h.finish()
    }

    /// Big words as an outline 1 point high.
    fn letters(&mut self, face: Face, s: &str) -> Arc<Letters> {
        let key = format!("{face:?}{s}");
        if let Some(l) = self.letters.get(&key) {
            return l.clone();
        }
        if self.letters.len() > 24 {
            self.letters.clear();
        }
        let l = Arc::new(text::outline(face, s, 1.0, 0.0));
        self.letters.insert(key, l.clone());
        l
    }

    /// The grains of the sand, as a small picture that repeats.
    fn grains(&mut self, ui: &Ui) -> TextureId {
        self.grains
            .get_or_insert_with(|| {
                let (img, opt) = sandclock::grain_image();
                ui.ctx().load_texture("tank-grains", img, opt)
            })
            .id()
    }

    /// Draws the scene into its picture and shows it. False when there is no device for it.
    fn paint_water(
        &mut self,
        ui: &Ui,
        cx: &mut Cx,
        scene: &gpu::Scene,
        r: Rect,
        round: CornerRadius,
        far: bool,
    ) -> bool {
        let Some(state) = cx.gpu else {
            self.gpu = None;
            return false;
        };
        let light = cx.choice("quality") == "light";
        // Millions of pixels; each takes 36 bytes (four samples of colour and depth, and the
        // finished picture).
        let most = match (far, light) {
            (true, false) => 0.30,
            (true, true) => 0.09,
            (false, false) => 1.0,
            (false, true) => 0.42,
        };
        let samples = 4;
        if self
            .gpu
            .as_ref()
            .is_none_or(|(_, f, s)| *f != far || *s != samples)
        {
            self.gpu = Some((gpu::Gpu::new(state, far, samples), far, samples));
        }
        let Some((g, ..)) = &mut self.gpu else {
            return false;
        };
        let size = kgpu::pixels(r.size(), ui.pixels_per_point(), most);
        let has = g.target.as_ref().map(|t| (t.width, t.height));
        if self.want.0 != size {
            self.want = (size, cx.time);
        }
        let size = match settle(has, size, cx.time - self.want.1) {
            Ok(s) => s,
            Err((s, wait)) => {
                cx.frame_in(wait, Pace::Slow);
                s
            }
        };
        g.draw(scene, size);
        let Some(t) = &g.target else { return false };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let tint = if far {
            Color32::from_white_alpha((cx.opacity.clamp(0.0, 1.0) * 255.0) as u8)
        } else {
            Color32::WHITE
        };
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter()
            .add(RectShape::filled(r, round, tint).with_texture(t.id(), whole));
        true
    }
}

/// How long the size of the picture must stay the same before memory is taken for it, seconds.
const REST: f64 = 0.20;

/// The size to draw at. While a window is being resized the old picture is drawn into and
/// stretched: a new one for every step would fill the graphics memory. `Err`: ask again so many
/// seconds later.
fn settle(
    has: Option<(u32, u32)>,
    want: (u32, u32),
    since: f64,
) -> Result<(u32, u32), ((u32, u32), f32)> {
    let Some(has) = has else { return Ok(want) };
    let far = |a: u32, b: u32| a > b.saturating_mul(2) || b > a.saturating_mul(2);
    if has == want || since >= REST || far(has.0, want.0) || far(has.1, want.1) {
        return Ok(want);
    }
    #[allow(clippy::cast_possible_truncation)]
    Err((has, (REST - since).clamp(0.01, REST) as f32 + 0.01))
}
