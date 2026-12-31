//! Stained Glass: a great window that lights pane by pane as the agent works.
//!
//! Every kind of step has its part of the picture and its colour: changes are the red sails,
//! reading and searching the sea, thinking the night sky, tests the ship's hull. The side
//! windows are helpers, the sun on the arch is the time, and when the agent needs the user every
//! pane dims and only the moon blazes.

mod gpu;
mod light;
mod pic;
#[cfg(test)]
mod tests;
mod words;

use std::sync::Arc;

use egui::{
    Align2, Color32, ColorImage, Pos2, Rect, Sense, Shape, TextureHandle, TextureOptions, Ui, pos2,
    vec2,
};

use self::gpu::{Baked, Baking, CELLS, Pick, Pipes, Recipe, Scene, Uniforms};
use self::light::{Glass, Lamps};
use self::pic::{CX, LAN, Part, Picture, RO, SILL, Which, day_at, day_pos};
use self::words::{BOLD, CREAM, Kept, MONO, MONO_BOLD, Page, SEMI, SERIF, Sheet, cut};
use crate::host::{Cx, Look, LookAction};
use crate::kit::gpu::pixels;
use crate::kit::{self, Art, Face, Glide, Ink, Paint, Path, ease, fade, mix, rgb, rgba, text};
use crate::options::{OptDef, OptKind};
use crate::story::{Kind, Mood, Step, Story, clock};

/// What can be changed.
pub const OPTIONS: &[OptDef] = &[
    OptDef {
        key: "picture",
        label: "Picture",
        help: "What the glass shows: a ship under the moon, or a rose window of petals and rings.",
        kind: OptKind::Choice(&[("ship", "Ship"), ("rose", "Rose window")]),
    },
    OptDef {
        key: "glass",
        label: "Glass",
        help: "The colours of the glass. Each kind of step keeps a colour of its own.",
        kind: OptKind::Choice(&[
            ("classic", "Classic"),
            ("rose", "Rose"),
            ("winter", "Winter"),
            ("harvest", "Harvest"),
        ]),
    },
    OptDef {
        key: "stone",
        label: "Stone",
        help: "The wall around the window.",
        kind: OptKind::Choice(&[("warm", "Warm"), ("pale", "Pale"), ("dark", "Dark")]),
    },
    OptDef {
        key: "floor_light",
        label: "Light on the floor",
        help: "The glass throws its colours on the floor and the wall beside it.",
        kind: OptKind::Toggle(true),
    },
    OptDef {
        key: "names",
        label: "Names on the glass",
        help: "Writes the latest file or command on each part of the picture.",
        kind: OptKind::Toggle(true),
    },
    OptDef {
        key: "glow",
        label: "Glow",
        help: "How strongly the light spills from the glass.",
        kind: OptKind::Range {
            min: 40.0,
            max: 160.0,
            step: 10.0,
            default: 100.0,
            unit: "%",
        },
    },
];
/// The fonts it draws with.
pub const FACES: &[Face] = &[SERIF, SEMI, BOLD, MONO, MONO_BOLD];

/// The look's state.
#[derive(Default)]
pub struct Window {
    pic: Option<Arc<Picture>>,
    pipes: Option<Pipes>,
    scene: Option<Scene>,
    /// The glass on show is only [`gpu::rough`]: the finished one is on its way.
    rough: bool,
    /// The glass before, and since when it fades out.
    old: Option<(Scene, f64)>,
    baking: Option<Baking>,
    /// The finished glass could not be drawn; it is not tried again.
    failed: bool,
    pick: Option<Arc<Pick>>,
    plain: Option<Plain>,
    kept: Kept,
    art: Art,
    dim: Glide,
    /// The user asked for the list of steps.
    list: bool,
    scroll: f32,
    /// Where the sheet begins, below the top of the words (it makes room for the closing words),
    /// and the window that was for.
    head: Glide,
    head_of: Option<Rect>,
    /// What each part of the picture was last called, and since when.
    names: Vec<(usize, String, f64)>,
}

/// The picture without a graphics card: coloured pixel by pixel, a good deal plainer.
struct Plain {
    baked: Baked,
    /// The colour each piece had last; the pixels are only drawn again when one changed.
    last: Vec<[u8; 3]>,
    image: Option<TextureHandle>,
}

/// Where everything is, in points.
#[derive(Clone, Copy, Debug)]
struct Lay {
    rect: Rect,
    /// Points per unit of the picture, and where its (0, 0) is.
    s: f32,
    o: Pos2,
    /// Points per design unit of the words.
    k: f32,
    /// The column of words: left, right.
    col: (f32, f32),
    top: f32,
    sheet: Rect,
    second: Option<Rect>,
    /// Units: where the floor begins.
    floor: f32,
    key: Rect,
    tall: bool,
}

impl Lay {
    fn p(&self, x: f32, y: f32) -> Pos2 {
        self.o + vec2(x, y) * self.s
    }
    fn at(&self, q: Pos2) -> Pos2 {
        self.p(q.x, q.y)
    }
    fn back(&self, q: Pos2) -> Pos2 {
        ((q - self.o) / self.s).to_pos2()
    }

    fn full(rect: Rect) -> Lay {
        let (w, h) = (rect.width(), rect.height());
        if w < h * 1.12 {
            Lay::tall(rect)
        } else {
            Lay::wide(rect)
        }
    }

    /// The window on the left, the words on the right.
    fn wide(rect: Rect) -> Lay {
        let (w, h) = (rect.width(), rect.height());
        let mut k = (w / 1440.0).min(h / 900.0).clamp(0.52, 2.4);
        let margin = 24.0 * k;
        let mut col = (508.0 * k).max(268.0).min(w * 0.46);
        let s = ((w - col - margin * 1.5) / 906.0).min(h / 900.0).max(0.05);
        // What is left over goes to the words first, then to the wall.
        let slack = (w - 906.0 * s - col - margin * 1.5).max(0.0);
        let two = col + slack > 940.0 * k;
        let want = if two { 1180.0 * k } else { 660.0 * k };
        let grow = slack.min((want - col).max(0.0));
        col += grow;
        let left = (slack - grow) * 0.5;
        k = k.min(s * 1.35).max(0.52);
        let units = h / s;
        let extra = (units - 900.0).max(0.0);
        let floor_h = 94.0 + extra * 0.42;
        let o = rect.min + vec2(left, (units - 806.0 - floor_h) * s);
        let x1 = rect.right() - margin;
        let x0 = x1 - col;
        let sill = o.y + SILL * s;
        let top = rect.top() + (o.y - rect.top()).min(60.0 * k) + 14.0 * k;
        let head = top + 222.0 * k;
        let full = Rect::from_min_max(pos2(x0, head), pos2(x1, sill));
        let (sheet, second) = if two {
            let gap = 26.0 * k;
            let half = (full.width() - gap) / 2.0;
            (
                Rect::from_min_size(full.min, vec2(half, full.height())),
                Some(Rect::from_min_size(
                    full.min + vec2(half + gap, 0.0),
                    vec2(half, full.height()),
                )),
            )
        } else {
            (full, None)
        };
        Lay {
            rect,
            s,
            o,
            k,
            col: (x0, x1),
            top,
            sheet,
            second,
            floor: 806.0,
            key: Rect::from_min_max(pos2(x0, sill + 9.0 * s), pos2(x1, sill + 50.0 * s)),
            tall: false,
        }
    }

    /// The words above the window, the sheet on the wall below it.
    fn tall(rect: Rect) -> Lay {
        let (w, h) = (rect.width(), rect.height());
        let k = (w / 820.0).min(h / 1050.0).clamp(0.56, 1.8);
        let margin = 26.0 * k;
        let words = 228.0 * k;
        let key = (26.0 * k).max(18.0);
        let s = ((w - 8.0) / 906.0)
            .min((h - words - key) * 0.68 / 800.0)
            .max(0.05);
        let o = pos2(rect.center().x - 456.0 * s, rect.top() + words - 8.0 * s);
        let ledge = o.y + 806.0 * s;
        let bottom = rect.bottom() - key - 8.0 * k;
        let sheet = Rect::from_min_max(
            pos2(rect.left() + margin, ledge + 20.0 * k),
            pos2(rect.right() - margin, bottom),
        );
        Lay {
            rect,
            s,
            o,
            k,
            col: (rect.left() + margin, rect.right() - margin),
            top: rect.top() + 16.0 * k,
            sheet,
            second: None,
            floor: 1.0e5,
            key: Rect::from_min_max(
                pos2(sheet.left(), bottom + 5.0 * k),
                pos2(sheet.right(), rect.bottom() - 3.0 * k),
            ),
            tall: true,
        }
    }

    /// The big word on the wall: its size and the line it stands on.
    fn verb(&self) -> (f32, f32) {
        let big = 104.0 * self.k * if self.tall { 0.92 } else { 1.0 };
        let small = (22.0 * self.k).max(12.5);
        (big, self.top + small * 1.5 + big * 0.80)
    }

    /// How the glass is baked for this size.
    fn recipe(&self, ppp: f32) -> Recipe {
        Recipe {
            // Finer than the screen where that is cheap; a screen of many pixels hides the rest.
            scale: (self.s * ppp * 1.5).clamp(0.5, 1.55),
            heavy: 1.0,
            fine: true,
            tile: 512,
        }
    }

    /// A box in units.
    fn units(&self, r: Rect) -> [f32; 4] {
        let q = self.back(r.min);
        [q.x, q.y, r.width() / self.s, r.height() / self.s]
    }
}

/// The most the full window is drawn with, in millions of pixels.
const MPX: f32 = 3.0;

/// Height of a line on the wall, as a multiple of its letters.
const LEAD: f32 = 1.1;

/// The words on the wall, fitted.
struct Say {
    verb: String,
    what: String,
    size: f32,
    rows: usize,
    height: f32,
}

/// The words on the wall: what it does, and to what. The second line may take two rows.
fn headline(story: &Story) -> (String, String) {
    let now = &story.now;
    let step = story.now_step();
    match story.mood {
        Mood::Empty => ("Ready".into(), "Ask for something in your chat".into()),
        Mood::Needs => {
            // The whole command is in the question; a long one is told by what it is for.
            let what = story.needs.as_ref().map_or(&now.target, |n| {
                if n.what.is_empty() {
                    &n.ask
                } else if n.what.chars().count() > 70 && !n.why.is_empty() {
                    &n.why
                } else {
                    &n.what
                }
            });
            ("Needs you".into(), crate::story::one_line(what))
        }
        Mood::Done => (
            "Finished".into(),
            if story.reply.is_empty() {
                story.prompt.clone()
            } else {
                story.reply.clone()
            },
        ),
        Mood::Stopped => ("Stopped".into(), "You stopped it before the end".into()),
        Mood::Failed => ("Failed".into(), story.reply.clone()),
        Mood::Working => match step {
            Some(s) if s.failed() => match s.tests {
                Some(t) => (
                    "Tests failed".into(),
                    format!("{} failed, {} passed", t.failed, t.passed),
                ),
                None => ("That failed".into(), full_target(s)),
            },
            Some(s) if !s.open() && s.kind != Kind::Edit && s.kind != Kind::Think => {
                (words::did(s).into(), full_target(s))
            }
            Some(s) => (now.verb.clone(), full_target(s)),
            None => (now.verb.clone(), now.target.clone()),
        },
    }
}

/// What goes on a second sheet beside the list of steps: the latest code or output.
fn beside_steps(story: &Story) -> Option<Page> {
    match (story.code(), &story.term) {
        (Some(c), Some(t)) if c.step.is_some_and(|s| s > t.step) => Some(Page::Code),
        (_, Some(_)) => Some(Page::Output),
        (Some(_), None) => Some(Page::Code),
        _ => None,
    }
}

/// A step's path or command, unless that is too long to read at a glance.
fn full_target(s: &Step) -> String {
    let long = matches!(s.kind, Kind::Read | Kind::Edit | Kind::Run)
        && !s.full.is_empty()
        && s.full.chars().count() <= 60;
    if long {
        crate::story::one_line(&s.full)
    } else {
        s.target.clone()
    }
}

fn stone(id: &str) -> ([f32; 3], f32) {
    match id {
        "pale" => ([0.86, 0.83, 0.76], 1.28),
        "dark" => ([0.40, 0.42, 0.49], 0.82),
        _ => ([0.66, 0.60, 0.52], 1.0),
    }
}

/// Whether pictures are drawn at once (previews and tests) instead of in the background.
fn at_once(art: &mut Art, ui: &Ui) -> bool {
    art.get(ui, "probe", vec2(1.0, 1.0), 0, || {
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"/>".to_owned()
    })
    .is_some()
}

impl Window {
    fn picture(&mut self, cx: &Cx) -> Arc<Picture> {
        let which = if cx.choice("picture") == "rose" {
            Which::Rose
        } else {
            Which::Ship
        };
        if self.pic.as_ref().is_none_or(|p| p.which != which) {
            self.pic = None;
            self.scene = None;
            self.old = None;
            self.failed = false;
            self.baking = None;
            self.plain = None;
            self.pick = None;
            self.names.clear();
        }
        self.pic
            .get_or_insert_with(|| Arc::new(Picture::new(which)))
            .clone()
    }

    /// Bakes the glass for this size when needed. A rough one shows at once; the old one stays
    /// until the new one is there.
    fn prepare(&mut self, ui: &Ui, cx: &Cx, pic: &Arc<Picture>, want: Recipe, hud: bool) {
        let card = cx.gpu.filter(|rs| self.pipes.is_some() || gpu::able(rs));
        let want = if card.is_some() {
            want
        } else {
            Recipe {
                scale: 0.6,
                heavy: 1.3,
                fine: true,
                tile: 0,
            }
        };
        // A little too coarse or too fine is not worth baking again for.
        let near = |a: Recipe| {
            a.fine == want.fine && a.tile == want.tile && (a.scale / want.scale - 1.0).abs() < 0.12
        };
        let any = match card {
            Some(_) => self.scene.is_some(),
            None => self.plain.is_some(),
        };
        let have = any
            && (self.failed
                || !self.rough
                    && (card.is_none() || self.scene.as_ref().is_some_and(|s| near(s.recipe))));
        let whole = !have && at_once(&mut self.art, ui);
        if !any && !whole {
            let (recipe, baked) = gpu::rough(pic, want);
            self.install(cx, card, recipe, baked, hud);
            self.rough = true;
        }
        let ready = if let Some(b) = &self.baking {
            let r = b.recipe;
            b.poll().map(|b| (r, b))
        } else if have {
            None
        } else if whole {
            Some((want, gpu::bake(pic, want)))
        } else {
            self.baking = Baking::start(ui.ctx(), pic, want);
            None
        };
        let Some((recipe, baked)) = ready else { return };
        self.baking = None;
        match baked {
            Some(baked) => {
                self.install(cx, card, recipe, baked, hud);
                self.rough = false;
            }
            None => self.failed = true,
        }
    }

    fn install(
        &mut self,
        cx: &Cx,
        card: Option<&eframe::egui_wgpu::RenderState>,
        recipe: Recipe,
        baked: Baked,
        hud: bool,
    ) {
        self.pick = Some(baked.pick.clone());
        if let Some(rs) = card {
            self.pipes.get_or_insert_with(|| Pipes::new(rs));
            let new = Scene::new(rs, recipe, &baked, hud);
            // Only the rough glass fades out: a finer cut of the same picture just takes over,
            // and two whole ones would need twice the memory.
            let old = self.scene.replace(new);
            self.old = old.filter(|_| self.rough).map(|s| (s, cx.time));
            self.plain = None;
        } else {
            self.plain = Some(Plain {
                baked,
                last: Vec::new(),
                image: None,
            });
        }
    }

    /// The lit glass and the wall round it, the glass before fading out over it.
    fn show_scene(&mut self, ui: &Ui, cx: &mut Cx, rect: Rect) {
        if let Some(s) = &self.scene {
            s.paint(ui.painter(), rect, 1.0);
        }
        if let Some((old, since)) = &self.old {
            #[allow(clippy::cast_possible_truncation)]
            let left = 1.0 - ease::both(cx.t01((cx.time - since) as f32, 0.0, 0.45));
            if left > 0.0 {
                old.paint(ui.painter(), rect, left);
            } else {
                self.old = None;
            }
        }
    }

    /// The light and everything that moves in it.
    #[allow(clippy::cast_possible_truncation)]
    fn uniforms(&mut self, cx: &mut Cx, pic: &Picture, lamps: &Lamps) -> (Uniforms, Pos2, f32) {
        let story = cx.story;
        let needs = story.needs.as_ref();
        let dim = self
            .dim
            .to(cx, if needs.is_some() { 1.0 } else { 0.0 }, 0.16, 0.004);
        let end = light::day_end(story);
        // The moon calls for three seconds, then holds steady.
        let pulse = needs.map_or(0.0, |n| {
            let t = cx.t01(n.on, 0.0, 3.0);
            if t < 1.0 {
                (n.on * 5.2).sin() * (1.0 - t)
            } else {
                0.0
            }
        });
        let ring = end * story.cursor();
        let sun = day_pos(ring, f32::midpoint(pic::R, RO));
        let done = story.mood == Mood::Done;
        let (surge, finished) = if done {
            let a = cx.t01(story.mood_on, 0.0, 1.8);
            (1.0 - a, ease::both(cx.t01(story.mood_on, 0.0, 1.2)))
        } else {
            (0.0, 0.0)
        };
        let (stone, room) = stone(cx.choice("stone"));
        let u = Uniforms {
            sun: [sun.x, sun.y, 1.0, ring],
            light: [dim, dim, surge, finished],
            time: [
                cx.flow as f32,
                pulse,
                ((CX - sun.x) / 291.0).clamp(-1.0, 1.0),
                ((SILL - sun.y) / 732.0).clamp(0.0, 1.0),
            ],
            env: [
                lamps.lit,
                1.0,
                if cx.on("floor_light") { 1.0 } else { 0.0 },
                0.0,
            ],
            moon: [pic.moon.0.x, pic.moon.0.y, pic.moon.1, end],
            stone: [stone[0], stone[1], stone[2], cx.num("glow") / 100.0],
            hud: [0.0, 0.0, 1.0, 1.0],
            misc: [1.0, 0.0, room, 0.0],
            ..Uniforms::default()
        };
        (u, sun, end)
    }

    /// The picture where there is no graphics card to light it.
    fn plain(&mut self, ui: &Ui, cx: &Cx, lay: &Lay, lamps: &Lamps, u: &Uniforms, sides: bool) {
        let p = ui.painter();
        let (st, _) = stone(cx.choice("stone"));
        let dim = 1.0 - 0.5 * u.light[0];
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let wall = |f: f32| {
            let c = st.map(|v| (v * f * dim * 255.0) as u8);
            Color32::from_rgb(c[0], c[1], c[2])
        };
        let r = lay.rect;
        let mut i = Ink::for_ui(ui);
        if sides {
            i.fill(&Path::rect(r), Paint::down(r, wall(0.52), wall(0.62)));
            i.fill(
                &Path::rect(Rect::from_min_max(
                    pos2(r.left(), lay.p(0.0, SILL).y),
                    pos2(r.right(), lay.p(0.0, 806.0).y),
                )),
                wall(0.72),
            );
            if lay.floor < 1.0e4 {
                i.fill(
                    &Path::rect(Rect::from_min_max(
                        pos2(r.left(), lay.p(0.0, lay.floor).y),
                        r.max,
                    )),
                    Paint::down(r, wall(0.3), wall(0.5)),
                );
            }
            for s in [Some(lay.sheet), lay.second].into_iter().flatten() {
                i.fill(&Path::rect(s.translate(vec2(3.0, 4.0))), rgba(0, 0.4));
                i.fill(
                    &Path::rect(s),
                    kit::blend(rgb(0xd4d4d2), rgb(0xa8a8a6), u.light[0]),
                );
            }
        } else {
            i.fill(
                &Path::rounded(r.shrink(3.0), 3.0),
                fade(wall(0.56), cx.opacity),
            );
        }
        i.paint(p);
        let Some(plain) = &mut self.plain else { return };
        let cells = tints(lamps, u);
        if plain.image.is_none() || plain.last != cells {
            let image = colour_in(&plain.baked, &cells, sides);
            plain.last = cells;
            match &mut plain.image {
                Some(h) => h.set(image, TextureOptions::LINEAR),
                None => {
                    plain.image = Some(ui.ctx().load_texture(
                        "look-window",
                        image,
                        TextureOptions::LINEAR,
                    ))
                }
            }
        }
        if let Some(h) = &plain.image {
            let g = pic::GLASS;
            p.image(
                h.id(),
                Rect::from_min_max(lay.at(g.min), lay.at(g.max)),
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        let mut i = Ink::for_ui(ui);
        let story = cx.story;
        let glass = Glass::named(cx.choice("glass"));
        for t in story.steps.iter().filter(|t| t.agent == 0) {
            let at = |ms: u64| (story.axis.pos(ms) * u.moon[3]).min(u.sun[3]);
            let (a, b) = (at(t.start_ms), at(t.end_ms.unwrap_or(story.now_ms)));
            #[allow(clippy::cast_precision_loss)]
            let line: Vec<Pos2> = (0..=12)
                .map(|i| {
                    lay.at(day_pos(
                        mix(a, b.max(a + 0.003), i as f32 / 12.0),
                        f32::midpoint(pic::R, RO),
                    ))
                })
                .collect();
            i.stroke(
                &Path::poly(&line, false),
                20.0 * lay.s,
                kit::blend(glass.mark(t.kind), rgb(0x1a1612), 0.7 * u.light[0]),
            );
        }
        let sun = lay.p(u.sun[0], u.sun[1]);
        let k = lay.s * u.sun[2];
        i.fill(&Path::circle(sun, 23.0 * k), rgb(0x1a1612));
        i.fill(
            &Path::circle(sun, 19.0 * k),
            kit::blend(rgb(0xf6b83a), rgb(0x9a6a1a), u.light[0]),
        );
        i.paint(p);
    }
}

/// What each piece looks like without a graphics card.
fn tints(lamps: &Lamps, u: &Uniforms) -> Vec<[u8; 3]> {
    let dim = u.light[0];
    // Coarse steps, so that slow changes do not draw the picture again every time.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 31.0).round() as u8 * 8;
    (0..CELLS)
        .map(|i| {
            let (c, l) = (lamps.cells[i], lamps.cells[CELLS + i]);
            let moon = (c[3] - 1.0).abs() < 0.5;
            let lit = l[0]
                * l[1].min(1.0)
                * if l[2] > 0.0 && l[2] < 1.5 { 0.25 } else { 1.0 }
                * if moon { 1.0 } else { 1.0 - 0.8 * dim };
            let dark = [0.17, 0.20, 0.25].map(|v| v * (1.0 - 0.4 * dim));
            [0, 1, 2].map(|k| byte(mix(dark[k], c[k], lit.clamp(0.0, 1.0))))
        })
        .collect()
}

/// Colours the baked glass pixel by pixel.
fn colour_in(b: &Baked, cells: &[[u8; 3]], sides: bool) -> ColorImage {
    let mut px = Vec::with_capacity(b.w * b.h);
    #[allow(clippy::cast_precision_loss)]
    for (i, id) in b.ids.as_chunks().0.iter().enumerate() {
        let id = usize::from(u16::from_be_bytes(*id));
        let x = pic::GLASS.left() + (i % b.w) as f32 / b.w as f32 * pic::GLASS.width();
        let Some(c) = id
            .checked_sub(1)
            .and_then(|i| cells.get(i))
            .filter(|_| sides || (x - CX).abs() < RO + 4.0)
        else {
            px.push(Color32::TRANSPARENT);
            continue;
        };
        let lead = b.lead.get(i * 4).map_or(0, |v| u32::from(*v));
        #[allow(clippy::cast_possible_truncation)]
        let v = c.map(|v| ((u32::from(v) * (255 - lead) + 23 * lead) / 255) as u8);
        px.push(Color32::from_rgb(v[0], v[1], v[2]));
    }
    ColorImage::new([b.w, b.h], px)
}

impl Look for Window {
    #[allow(clippy::too_many_lines)]
    fn full(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let story = cx.story;
        let ppp = ui.pixels_per_point();
        self.kept.tick();
        let mut lay = Lay::full(rect);
        let say = self.say(ui, cx, &mut lay);
        let pic = self.picture(cx);
        let glass = Glass::named(cx.choice("glass"));
        self.prepare(ui, cx, &pic, lay.recipe(ppp), false);
        let lamps = light::light(cx, &pic, glass);
        let (mut u, sun, end) = self.uniforms(cx, &pic, &lamps);
        let px = pixels(rect.size(), ppp, MPX);
        let origin = lay.back(rect.min);
        let (w, h) = (rect.width() / lay.s, rect.height() / lay.s);
        #[allow(clippy::cast_precision_loss)]
        let per = [w / px.0 as f32, h / px.1 as f32];
        u.view = [origin.x, origin.y, per[0], per[1]];
        u.size = [w, h, lay.floor, (origin.y + h - lay.floor).max(1.0)];
        u.sheet = lay.units(lay.sheet);
        u.sheet2 = lay.second.map_or([0.0; 4], |r| lay.units(r));
        match (cx.gpu, &self.pipes, &mut self.scene) {
            (Some(rs), Some(p), Some(s)) => {
                u.env[3] = s.surface_level(per[0], 1.0);
                s.draw(rs, p, px, u, &lamps.cells, &light::day(story, glass, end));
                self.show_scene(ui, cx, rect);
            }
            _ => self.plain(ui, cx, &lay, &lamps, &u, true),
        }

        let hover = self.touch(ui, cx, &lay, &lamps, sun, end);
        self.lead_names(ui, cx, &lay, &pic, &lamps, hover);
        self.ledge(ui, cx, &lay, &lamps);
        self.wall(ui, cx, &lay, &say);
        self.sheets(ui, cx, &lay, glass);
        if cx.legend {
            legend(ui, cx, &lay, glass);
        }
        self.question(ui, cx, &lay, pic.moon);
    }

    fn hud(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let ppp = ui.pixels_per_point();
        self.kept.tick();
        let h = Hud::new(rect);
        let pic = self.picture(cx);
        let glass = Glass::named(cx.choice("glass"));
        let recipe = Recipe {
            scale: (h.lay.s * ppp * 1.6).clamp(0.12, 1.4),
            heavy: ((h.lay.s * 14.7).clamp(1.5, 2.6) / (7.0 * h.lay.s)).clamp(1.0, 5.0),
            fine: h.lay.s * ppp > 0.62,
            tile: 256,
        };
        self.prepare(ui, cx, &pic, recipe, true);
        let lamps = light::light(cx, &pic, glass);
        let (mut u, _, end) = self.uniforms(cx, &pic, &lamps);
        let px = pixels(rect.size(), ppp, 1.0);
        let origin = h.lay.back(rect.min);
        let (w, t) = (rect.width() / h.lay.s, rect.height() / h.lay.s);
        #[allow(clippy::cast_precision_loss)]
        let per = [w / px.0 as f32, t / px.1 as f32];
        u.view = [origin.x, origin.y, per[0], per[1]];
        u.size = [w, t, 1.0e5, 1.0];
        if let Some(s) = h.sheet {
            u.sheet = [
                s.left() - rect.left(),
                s.top() - rect.top(),
                s.width(),
                s.height(),
            ];
        }
        u.sun[2] = if h.strip { 2.6 } else { 1.5 };
        u.env[1] = 0.32;
        u.hud = [
            rect.width(),
            rect.height(),
            cx.opacity,
            if h.strip { 0.0 } else { 1.0 },
        ];
        u.misc[0] = 1.0 / h.lay.s;
        u.misc[1] = h.stone.height();
        match (cx.gpu, &self.pipes, &mut self.scene) {
            (Some(rs), Some(p), Some(s)) => {
                u.env[3] = s.surface_level(per[0], 0.32);
                s.draw(
                    rs,
                    p,
                    px,
                    u,
                    &lamps.cells,
                    &light::day(cx.story, glass, end),
                );
                self.show_scene(ui, cx, rect);
            }
            _ => self.plain(ui, cx, &h.lay, &lamps, &u, false),
        }
        self.hud_words(ui, cx, &h, glass);
    }
}

/// The small form, in points.
struct Hud {
    lay: Lay,
    stone: Rect,
    /// One line of words beside the great window alone.
    strip: bool,
    /// The box for words, right of the window.
    words: Rect,
    sheet: Option<Rect>,
}

impl Hud {
    fn new(rect: Rect) -> Hud {
        let stone = Rect::from_min_max(rect.min + vec2(5.0, 4.0), rect.max - vec2(5.0, 8.0));
        let strip = rect.height() < 92.0;
        let tall = rect.height() >= 190.0;
        let mut band = stone;
        if tall {
            band.max.y = stone.top() + (stone.height() * 0.58).min(168.0);
        }
        let units = if strip { 612.0 } else { 902.0 };
        let mut s = (band.height() - 5.0) / 746.0;
        s = s.min(stone.width() * 0.45 / units);
        let left = if strip {
            stone.left() + 8.0 - 150.0 * s
        } else {
            stone.left() + 6.0 - 16.0 * s
        };
        let o = pos2(left, band.bottom() - SILL * s);
        let edge = o.x + if strip { 768.0 } else { 900.0 } * s;
        let words = Rect::from_min_max(
            pos2(edge + if strip { 9.0 } else { 14.0 }, band.top()),
            pos2(stone.right() - 13.0, band.bottom()),
        );
        let sheet = tall.then(|| {
            Rect::from_min_max(
                pos2(stone.left() + 9.0, band.bottom() + 12.0),
                stone.max - vec2(9.0, 9.0),
            )
        });
        let lay = Lay {
            rect,
            s,
            o,
            k: (band.height() / 138.0).clamp(0.5, 1.4),
            col: (words.left(), words.right()),
            top: band.top(),
            sheet: Rect::NOTHING,
            second: None,
            floor: 1.0e5,
            key: Rect::NOTHING,
            tall,
        };
        Hud {
            lay,
            stone,
            strip,
            words,
            sheet,
        }
    }
}

impl Window {
    /// The timeline round the arch, and the panes under the pointer. Returns whether the pointer
    /// is on the glass.
    fn touch(
        &mut self,
        ui: &mut Ui,
        cx: &mut Cx,
        lay: &Lay,
        lamps: &Lamps,
        sun: Pos2,
        end: f32,
    ) -> bool {
        let story = cx.story;
        let box_ = Rect::from_min_max(lay.p(24.0, 24.0), lay.p(888.0, SILL));
        let r = ui.interact(box_, ui.scope_id().with("glass"), Sense::click());
        let over = r.hover_pos().is_some();
        let cell = r
            .hover_pos()
            .and_then(|q| self.pick.as_ref()?.at(lay.back(q)));
        if let Some(step) = cell.and_then(|c| lamps.owner.get(c).copied().flatten())
            && let Some(s) = story.steps.get(step)
            && story.needs.is_none()
        {
            if r.clicked() {
                cx.seek_step(step);
            }
            let tip = format!(
                "{} {}",
                words::did(s),
                if s.full.is_empty() {
                    &s.target
                } else {
                    &s.full
                }
            );
            r.on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text_at_pointer(tip);
        }
        // The ring itself, piece by piece (so the glass inside stays free), then the sun on it.
        let mut held = None;
        let half = (22.0 * lay.s).max(9.0);
        for i in 0..14 {
            #[allow(clippy::cast_precision_loss)]
            let (a, b) = (i as f32 / 14.0, (i + 1) as f32 / 14.0);
            let mid = f32::midpoint(pic::R, RO);
            let area = [a, f32::midpoint(a, b), b]
                .iter()
                .fold(Rect::NOTHING, |r, t| {
                    r.union(Rect::from_center_size(
                        lay.at(day_pos(*t, mid)),
                        vec2(half, half) * 2.0,
                    ))
                });
            let r = ui.interact(
                area,
                ui.scope_id().with(("day", i)),
                Sense::click_and_drag(),
            );
            let near = |q: &Pos2| lay.at(day_pos(day_at(lay.back(*q)), mid)).distance(*q) < half;
            if r.dragged()
                || (r.is_pointer_button_down_on()
                    && r.interact_pointer_pos().is_some_and(|q| near(&q)))
            {
                held = r.interact_pointer_pos();
            }
            if r.hover_pos().is_some_and(|q| near(&q)) {
                r.on_hover_cursor(egui::CursorIcon::Grab);
            }
        }
        let knob = Rect::from_center_size(lay.at(sun), vec2(1.0, 1.0) * (52.0 * lay.s).max(26.0));
        let r = kit::drag(ui, knob, "sun", "Timeline");
        if r.dragged() || r.is_pointer_button_down_on() {
            held = r.interact_pointer_pos();
        }
        if let Some(q) = held {
            cx.scrub((day_at(lay.back(q)) / end.max(0.01)).clamp(0.0, 1.0));
        }
        over
    }

    /// What each part of the picture was last lit by.
    fn lead_names(
        &mut self,
        ui: &mut Ui,
        cx: &mut Cx,
        lay: &Lay,
        pic: &Picture,
        lamps: &Lamps,
        hover: bool,
    ) {
        let story = cx.story;
        let size = (15.5 * lay.s).max(11.0) * cx.small.min(1.1);
        if !cx.on("names") || lay.s < 0.54 {
            self.names.clear();
            return;
        }
        // They leave the picture alone when it is finished, and while the moon calls.
        let hide = match story.mood {
            Mood::Done if !hover => 1.0 - ease::both(cx.t01(story.mood_on, 0.6, 1.2)),
            Mood::Needs => 1.0 - ease::both(cx.t01(story.mood_on, 0.0, 0.4)),
            _ => 1.0,
        };
        let p = ui.painter().clone();
        let mut names = Vec::new();
        for n in &lamps.names {
            let (Some(r), Some(s)) = (pic.regions.get(n.region), story.steps.get(n.step)) else {
                continue;
            };
            let Some((line, at)) = &r.name else { continue };
            let t = words::words(s);
            let since = match self.names.iter().find(|(i, ..)| *i == n.region) {
                Some((_, old, since)) if *old == t => *since,
                // Only a part that had no name fades in; a new word replaces the old one at once.
                Some(_) => f64::MIN,
                None if cx.jump => f64::MIN,
                None => cx.time,
            };
            #[allow(clippy::cast_possible_truncation)]
            let age = (cx.time - since).min(1.0e4) as f32;
            let alpha = hide * cx.t01(age, 0.1, 0.35);
            match r.part {
                Part::Body(_) | Part::Water(_) => {
                    if s.kind == Kind::Edit {
                        let h = size * 2.7;
                        let c = lay.at(line[0]) + vec2(54.0 * lay.s, 0.0);
                        words::bar(
                            &p,
                            Rect::from_center_size(
                                c,
                                vec2(
                                    108.0 * lay.s,
                                    if s.result.is_empty() { size * 1.55 } else { h },
                                ),
                            ),
                            &[s.target.as_str(), s.result.as_str()]
                                [..if s.result.is_empty() { 1 } else { 2 }],
                            size,
                            s.failed(),
                            alpha,
                        );
                    } else {
                        let c = lay.at(line[0]) + vec2(54.0 * lay.s, 0.0);
                        words::bar(
                            &p,
                            Rect::from_center_size(c, vec2(108.0 * lay.s, size * 1.55)),
                            &[&s.target],
                            size,
                            s.failed(),
                            alpha,
                        );
                    }
                }
                _ => {
                    let line: Vec<Pos2> = line.iter().map(|q| lay.at(*q)).collect();
                    words::name_on_lead(
                        &mut self.kept,
                        &p,
                        &line,
                        *at,
                        &t,
                        size,
                        s.failed(),
                        alpha,
                    );
                }
            }
            names.push((n.region, t, since));
        }
        self.names = names;
        // Helpers that share a side window: a bar with each one's name.
        for l in lamps.places.iter().filter(|l| l.band.is_some()) {
            let (Some(a), Some((top, bottom))) = (story.agents.get(l.agent), l.band) else {
                continue;
            };
            let c = lay.p(LAN[l.side.min(1)], bottom - (bottom - top).min(60.0) * 0.32);
            let r = Rect::from_center_size(c, vec2(108.0 * lay.s, size * 1.5));
            words::bar(
                &p,
                r,
                &[&a.name],
                size * 0.95,
                false,
                hide * cx.t01(a.on, 0.3, 0.35),
            );
        }
    }

    /// The prompt and the helpers, cut into the ledge.
    fn ledge(&mut self, ui: &mut Ui, cx: &mut Cx, lay: &Lay, lamps: &Lamps) {
        let story = cx.story;
        let p = ui.painter().clone();
        let y = |v: f32| lay.p(0.0, v).y;
        let mid = y(785.5);
        if !story.prompt.is_empty() {
            let size = (27.0 * lay.s).max(12.5);
            let (t, size) = text::fit(
                &p,
                &story.prompt,
                SERIF,
                size,
                size.min((19.0 * lay.s).max(12.0)),
                620.0 * lay.s,
            );
            cut(
                &p,
                pos2(lay.p(CX, 0.0).x, mid),
                Align2::CENTER_CENTER,
                &t,
                SERIF,
                size,
                CREAM,
            );
        }
        let two = lay.s > 0.62;
        for (side, middle) in LAN.into_iter().enumerate() {
            let own: Vec<_> = lamps
                .places
                .iter()
                .filter(|l| l.side == side)
                .filter_map(|l| story.agents.get(l.agent))
                .collect();
            let Some(first) = own.first() else { continue };
            let more = if side == 1 { lamps.more } else { 0 };
            let come = cx.t01(first.on, 0.2, 0.5);
            let working = own.iter().filter(|a| !a.done()).count();
            let (name, state) = if own.len() == 1 {
                (
                    first.name.clone(),
                    if first.done() {
                        "done".to_owned()
                    } else {
                        "working".to_owned()
                    },
                )
            } else {
                let n = if more > 0 {
                    format!("{} +{more} more", own.len())
                } else {
                    format!("{} helpers", own.len())
                };
                (
                    n,
                    if working > 0 {
                        format!("{working} working")
                    } else {
                        "all done".to_owned()
                    },
                )
            };
            let x = lay.p(middle, 0.0).x;
            let w = 128.0 * lay.s;
            let ink = fade(CREAM, come);
            let size = (21.0 * lay.s).max(11.5);
            let (t, s1) = text::fit(&p, &name, SEMI, size, size * 0.72, w);
            if two {
                cut(
                    &p,
                    pos2(x, y(776.0)),
                    Align2::CENTER_CENTER,
                    &t,
                    SEMI,
                    s1,
                    ink,
                );
                cut(
                    &p,
                    pos2(x, y(795.0)),
                    Align2::CENTER_CENTER,
                    &state,
                    SERIF,
                    (16.0 * lay.s).max(11.0),
                    ink,
                );
            } else {
                cut(&p, pos2(x, mid), Align2::CENTER_CENTER, &t, SEMI, s1, ink);
            }
        }
    }

    /// The big words.
    fn wall(&mut self, ui: &mut Ui, cx: &mut Cx, lay: &Lay, say: &Say) {
        let story = cx.story;
        let p = ui.painter().clone();
        let k = lay.k;
        let (x0, x1) = lay.col;
        let w = x1 - x0;
        let size = (22.0 * k).max(12.5);
        let y = lay.top + size * 0.7;
        let time = clock(story.elapsed_ms());
        let time = if story.mood == Mood::Empty {
            String::new()
        } else {
            time
        };
        let b = cut(
            &p,
            pos2(x1, y),
            Align2::RIGHT_CENTER,
            &time,
            SERIF,
            size,
            CREAM,
        );
        if story.replay {
            let r = back_to_now(ui, cx, pos2(b.left() - 14.0 * k, y), size * 0.92);
            text::put_fit(
                &p,
                pos2(x0, y),
                Align2::LEFT_CENTER,
                "Looking back",
                SEMI,
                size,
                size * 0.8,
                r.left() - x0 - 8.0,
                CREAM,
            );
        } else {
            let (t, s) = text::fit(
                &p,
                &story.project,
                SEMI,
                size * 1.08,
                size * 0.8,
                b.left() - x0 - 20.0,
            );
            cut(&p, pos2(x0, y), Align2::LEFT_CENTER, &t, SEMI, s, CREAM);
        }
        let (big, base) = lay.verb();
        let ink = if story.mood == Mood::Needs {
            Color32::WHITE
        } else {
            CREAM
        };
        let age = if story.mood == Mood::Working {
            story.now.on
        } else {
            story.mood_on
        };
        // Never quite gone, so that quick steps do not make the words blink.
        let come = 0.4 + 0.6 * ease::out(cx.t01(age, 0.0, 0.38));
        words::carve(
            &mut self.kept,
            &p,
            pos2(x0 - big * 0.02, base),
            &say.verb,
            big,
            w,
            ink,
            come,
        );
        if !say.what.is_empty() {
            words::cut_wrapped(
                &p,
                pos2(x0, base + big * 0.26),
                &say.what,
                SERIF,
                say.size,
                LEAD,
                w,
                say.rows,
                fade(CREAM, come),
            );
        }
    }

    /// Fits the words under the big one, and moves the sheet to make room for them: closing
    /// words get as many lines as they need, and a short list no more plaster than it fills.
    #[allow(clippy::cast_precision_loss)]
    fn say(&mut self, ui: &Ui, cx: &mut Cx, lay: &mut Lay) -> Say {
        let story = cx.story;
        let p = ui.painter();
        let k = lay.k;
        let (verb, mut what) = headline(story);
        if story.quiet {
            what = format!("{what}\nNothing heard for a while");
        }
        let what = what.trim().to_owned();
        // With nothing else to show, one sheet takes the room of two.
        let auto = words::page_of(story);
        if let Some(r) = lay.second
            && auto == Page::Steps
            && beside_steps(story).is_none()
        {
            lay.sheet = lay.sheet.union(r);
            lay.second = None;
        }
        let calm = story.mood != Mood::Working && !lay.tall;
        let short = auto == Page::Steps && !lay.tall && lay.second.is_none();
        let (big, base) = lay.verb();
        let top = base + big * 0.26;
        let w = lay.col.1 - lay.col.0;
        let sill = lay.sheet.bottom();
        // The sheet's height: at least, and to hold all it says in large letters.
        let steps = story.steps.iter().filter(|s| s.kind != Kind::Reply).count();
        let foot = match story.files.len().min(6) {
            0 => 0.0,
            n => 26.0 + 24.0 * n.div_ceil(2) as f32,
        };
        let sheet = |n: usize, row: f32| (66.0 + foot + n.max(1) as f32 * row) * k * cx.small;
        let (whole, least) = (sheet(steps.min(20), 18.0), sheet(steps.min(8), 20.0));
        let most = sheet(steps.max(2), 42.0);
        // Only a long reply may push steps off the list.
        let room = |size: f32| {
            if lay.tall {
                lay.o.y + 18.0 * lay.s - top
            } else if calm {
                sill - if size < 30.0 { least } else { whole } - top - 16.0 * k
            } else {
                lay.sheet.top() - top - 8.0 * k
            }
            .max(16.0)
        };
        let tries: &[(f32, usize)] = if calm {
            &[
                (46.0, 2),
                (40.0, 3),
                (34.0, 4),
                (30.0, 5),
                (27.0, 6),
                (24.0, 9),
            ]
        } else {
            &[(34.0, 1), (27.0, 2), (23.0, 3), (19.0, 4), (15.5, 5)]
        };
        let mut say = Say {
            verb,
            size: 12.0,
            rows: 1,
            height: 0.0,
            what,
        };
        for (i, (size, rows)) in tries.iter().enumerate() {
            say.size = (size * k).max(if *size > 30.0 { 15.0 } else { 13.0 });
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let fits = ((room(*size) / (say.size * LEAD)) as usize).max(1);
            say.rows = (*rows).min(fits);
            let g = text::wrapped(p, &say.what, SERIF, say.size, LEAD, w, say.rows, CREAM);
            say.height = g.size().y;
            if !g.elided || i + 1 == tries.len() {
                break;
            }
        }
        if lay.tall {
            return say;
        }
        let own = lay.sheet.top();
        let mut want = own;
        if calm {
            want = want.max(top + say.height + 16.0 * k);
        }
        if short {
            want = want.max(sill - most);
        }
        if self.head_of != Some(lay.rect) {
            self.head_of = Some(lay.rect);
            self.head.put(want - lay.top);
        }
        let ppp = ui.pixels_per_point();
        let at = lay.top + self.head.to(cx, want - lay.top, 0.09, 0.5);
        let at = ((at * ppp).round() / ppp).min(sill - 20.0);
        lay.sheet.min.y = at;
        if let Some(r) = &mut lay.second {
            r.min.y = at;
        }
        say
    }

    fn sheets(&mut self, ui: &mut Ui, cx: &mut Cx, lay: &Lay, glass: &Glass) {
        let story = cx.story;
        let auto = words::page_of(story);
        let k = lay.k;
        if let Some(second) = lay.second {
            // Room for both: the work on one sheet, the steps on the other.
            let first = if auto == Page::Steps {
                None
            } else {
                Some(auto)
            };
            if let Some(page) = first {
                Sheet {
                    rect: lay.sheet,
                    k,
                    glass,
                }
                .show(ui, cx, page, None, true, &mut self.scroll);
                Sheet {
                    rect: second,
                    k,
                    glass,
                }
                .show(ui, cx, Page::Steps, None, false, &mut self.scroll);
            } else {
                Sheet {
                    rect: lay.sheet,
                    k,
                    glass,
                }
                .show(ui, cx, Page::Steps, None, false, &mut self.scroll);
                if let Some(page) = beside_steps(story) {
                    Sheet {
                        rect: second,
                        k,
                        glass,
                    }
                    .show(ui, cx, page, None, true, &mut 0.0);
                }
            }
            return;
        }
        let page = if self.list { Page::Steps } else { auto };
        let toggle = (auto != Page::Steps).then_some(if self.list {
            "Back to the work"
        } else {
            "All steps"
        });
        if (Sheet {
            rect: lay.sheet,
            k,
            glass,
        })
        .show(ui, cx, page, toggle, true, &mut self.scroll)
        {
            self.list = !self.list;
            self.scroll = 0.0;
        }
    }

    /// The question on a beam of stone laid across the window.
    fn question(&mut self, ui: &mut Ui, cx: &mut Cx, lay: &Lay, moon: (Pos2, f32)) {
        let story = cx.story;
        let Some(n) = &story.needs else { return };
        let come = ease::out(cx.t01(n.on, 0.15, 0.55));
        let p = ui.painter().clone();
        let s = lay.s.max(0.62);
        let w = (560.0 * s).max(330.0).min(lay.rect.width() - 24.0);
        let pad = 20.0 * s;
        let inner = w - pad * 2.0;
        let (h1, h2, h3) = (
            (46.0 * s).max(24.0),
            (23.0 * s).max(14.0),
            (21.0 * s).max(13.0),
        );
        let (ask, h1) = text::fit(&p, &n.ask, BOLD, h1, h1 * 0.6, inner);
        let ink = rgb(0x17181c);
        let gap = 7.0 * s;
        let bh = (56.0 * s).max(36.0);
        let why =
            (!n.why.is_empty()).then(|| text::wrapped(&p, &n.why, SEMI, h3, 1.2, inner, 3, ink));
        let fixed = pad * 0.35
            + h1 * 1.42
            + bh
            + pad * 1.45
            + why.as_ref().map_or(0.0, |g| g.size().y + gap);
        // Between the moon and the ledge; over the ledge, then over the moon, only where the
        // whole command does not fit otherwise.
        let under = lay.p(0.0, moon.0.y + moon.1 + 34.0).y;
        let ledge = lay.p(0.0, SILL + 9.0).y;
        let floor = lay.rect.bottom() - 8.0;
        let high = lay.rect.top() + 4.0;
        // A command as code, a question as words; long ones in smaller letters.
        let face = if n.permission { MONO_BOLD } else { SEMI };
        let what = (!n.what.is_empty()).then(|| {
            let fit = |size: f32, room: f32| {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let rows = (((room - fixed - gap) / (size * 1.2)) as usize).max(1);
                text::wrapped(&p, &n.what, face, size, 1.2, inner, rows, ink)
            };
            for (from, to) in [(under, ledge.min(floor)), (under, floor), (high, floor)] {
                let mut size = h2;
                while size > 12.9 {
                    let g = fit(size, to - from);
                    if !g.elided {
                        return g;
                    }
                    size -= 1.0;
                }
            }
            fit(13.0, floor - high)
        });
        let h = fixed + what.as_ref().map_or(0.0, |g| g.size().y + gap);
        let top = under.min(floor - h).max(high) + (1.0 - come) * 46.0 * s;
        let left = (lay.p(CX, 0.0).x - w / 2.0).clamp(
            lay.rect.left() + 10.0,
            (lay.rect.right() - w - 10.0).max(lay.rect.left() + 10.0),
        );
        let r = Rect::from_min_size(pos2(left, top), vec2(w, h));
        // Nothing under the slab can be pressed through it.
        ui.interact(r, ui.scope_id().with("slab"), Sense::click_and_drag());
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let shadow = egui::Shadow {
            offset: [0, (18.0 * s) as i8],
            blur: (34.0 * s) as u8,
            spread: 0,
            color: fade(Color32::BLACK, 0.7 * come),
        };
        p.add(shadow.as_shape(r, 2.0));
        let size = vec2(r.width().round(), r.height().round());
        if let Some(b) = self.art.get(ui, "beam", size, 1, || beam_svg(size)) {
            b.paint(&p, r, fade(Color32::WHITE, come));
        } else {
            p.rect_filled(r, 2.0, fade(rgb(0xb9b5ab), come));
        }
        let x = r.center().x;
        let mut y = r.top() + pad * 0.35;
        text::put(
            &p,
            pos2(x, y + 1.0),
            Align2::CENTER_TOP,
            &ask,
            BOLD,
            h1,
            rgba(0xffffff, 0.6 * come),
        );
        text::put(
            &p,
            pos2(x, y),
            Align2::CENTER_TOP,
            &ask,
            BOLD,
            h1,
            fade(ink, come),
        );
        y += h1 * 1.42;
        for g in [what, why].into_iter().flatten() {
            let gh = g.size().y;
            // One line stands in the middle, several start at the same edge.
            let left = if g.rows.len() > 1 {
                r.left() + pad
            } else {
                x - g.size().x / 2.0
            };
            p.add(Shape::galley_with_override_text_color(
                pos2(left, y),
                g,
                fade(ink, come),
            ));
            y += gh + gap;
        }
        let bw = (300.0 * s).max(170.0).min(inner);
        let b = Rect::from_min_size(
            pos2(x - bw / 2.0, r.bottom() - pad * 0.9 - bh),
            vec2(bw, bh),
        );
        if open_chat(ui, b, (27.0 * s).max(17.0), come) {
            cx.act(LookAction::OpenChat);
        }
    }
}

impl Window {
    fn hud_words(&mut self, ui: &mut Ui, cx: &mut Cx, h: &Hud, glass: &Glass) {
        let story = cx.story;
        let p = ui.painter().clone();
        let (verb, mut what) = headline(story);
        if h.strip && story.quiet && what.is_empty() {
            "Nothing heard for a while".clone_into(&mut what);
        }
        let needs = story.mood == Mood::Needs;
        let ink = if needs { Color32::WHITE } else { CREAM };
        let age = if story.mood == Mood::Working {
            story.now.on
        } else {
            story.mood_on
        };
        // Never quite gone, so that quick steps do not make the words blink.
        let come = 0.4 + 0.6 * ease::out(cx.t01(age, 0.0, 0.38));
        let r = h.words;
        let time = clock(story.elapsed_ms());
        if h.strip {
            let y = r.center().y;
            let mut right = r.right();
            if needs {
                let size = (r.height() * 0.34).clamp(13.0, 19.0);
                let w = text::width(&p, "Open chat", BOLD, size) + size * 1.5;
                let b = Rect::from_min_max(
                    pos2(right - w, y - r.height() * 0.32),
                    pos2(right, y + r.height() * 0.30),
                );
                if open_chat(ui, b, size, 1.0) {
                    cx.act(LookAction::OpenChat);
                }
                right = b.left() - 12.0;
            } else if story.replay {
                right = back_to_now(ui, cx, pos2(right, y), 12.5).left() - 10.0;
            } else if story.mood != Mood::Empty {
                right = cut(
                    &p,
                    pos2(right, y),
                    Align2::RIGHT_CENTER,
                    &time,
                    SEMI,
                    14.0,
                    CREAM,
                )
                .left()
                    - 12.0;
            }
            let size = (r.height() * 0.62).clamp(18.0, 40.0);
            // The verb makes room for what it is about, down to a point.
            let all = right - r.left();
            let beside = if what.is_empty() {
                0.0
            } else {
                text::width(&p, &what, SERIF, (size * 0.56).clamp(12.0, 18.0)) + size * 0.42
            };
            let most = (all - beside).clamp(all * 0.46, all.max(1.0));
            let w = words::carve(
                &mut self.kept,
                &p,
                pos2(r.left(), y + size * 0.24),
                &verb,
                size,
                most,
                ink,
                come,
            );
            let x = r.left() + w + size * 0.42;
            if right - x > 34.0 {
                let s = (size * 0.56).clamp(12.0, 18.0);
                let (t, s) = text::fit(&p, &what, SERIF, s, 11.5, right - x);
                cut(
                    &p,
                    pos2(x, y + size * 0.05),
                    Align2::LEFT_CENTER,
                    &t,
                    SERIF,
                    s,
                    fade(CREAM, come),
                );
            }
            return;
        }
        let k = r.height() / 138.0;
        let big = if needs { 42.0 } else { 50.0 } * k;
        let base = r.top() + (8.0 + if needs { 32.0 } else { 40.0 }) * k;
        words::carve(
            &mut self.kept,
            &p,
            pos2(r.left() - 1.0, base),
            &verb,
            big,
            r.width(),
            ink,
            come,
        );
        let size = (21.0 * k).max(12.5);
        let at = pos2(r.left(), base + 9.0 * k);
        let ink = fade(CREAM, come);
        if needs {
            let (t, s) = text::fit(&p, &what, SERIF, size, size * 0.72, r.width());
            cut(&p, at, Align2::LEFT_TOP, &t, SERIF, s, ink);
            let bh = (42.0 * k).max(24.0);
            let b = Rect::from_min_size(
                pos2(r.left(), r.bottom() - bh - 13.0 * k),
                vec2(r.width().min(260.0 * k.max(1.0)), bh),
            );
            if open_chat(ui, b, (21.0 * k).max(14.0), 1.0) {
                cx.act(LookAction::OpenChat);
            }
        } else {
            let room = r.width();
            if text::width(&p, &what, SERIF, size) <= room {
                cut(&p, at, Align2::LEFT_TOP, &what, SERIF, size, ink);
            } else {
                // As many lines as there are above the last one.
                let size = (16.5 * k).max(12.0);
                let free = r.bottom() - 27.0 * k - at.y;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let rows = ((free / (size * 1.08)) as usize).clamp(1, 4);
                words::cut_wrapped(&p, at, &what, SERIF, size, 1.08, room, rows, ink);
            }
            // What came of it on the left; who else works, or the time, on the right.
            let s = (17.0 * k).max(12.0);
            let y = r.bottom() - 17.0 * k;
            let mut right = r.right();
            if story.replay {
                right = back_to_now(ui, cx, pos2(right, y), s * 0.95).left();
            } else {
                let busy: Vec<&str> = story
                    .helpers()
                    .filter(|(_, a)| !a.done())
                    .map(|(_, a)| a.name.as_str())
                    .collect();
                let t = match busy.as_slice() {
                    [] if story.mood == Mood::Empty => String::new(),
                    [] => time,
                    [a] => format!("{a} working"),
                    [a, b] if a.len() + b.len() < 16 => format!("{a} and {b} working"),
                    more => format!("{} helpers working", more.len()),
                };
                let t = if busy.len() > 1 && text::width(&p, &t, SEMI, s) > room {
                    format!("{} helpers", busy.len())
                } else {
                    t
                };
                let (t, s) = text::fit(&p, &t, SEMI, s, 11.0, room);
                right = cut(&p, pos2(right, y), Align2::RIGHT_CENTER, &t, SEMI, s, CREAM).left();
            }
            let t = &story.totals;
            let left = match story.mood {
                Mood::Done if t.files > 0 => format!(
                    "+{} \u{2212}{} in {} file{}",
                    t.add,
                    t.del,
                    t.files,
                    if t.files == 1 { "" } else { "s" }
                ),
                Mood::Working if story.quiet => {
                    let all = "Nothing heard for a while";
                    let fits = text::width(&p, all, SEMI, s) < right - r.left() - 8.0;
                    if fits { all } else { "quiet" }.to_owned()
                }
                Mood::Working => story
                    .now_step()
                    .map(|s| s.result.clone())
                    .unwrap_or_default(),
                _ => String::new(),
            };
            if text::width(&p, &left, SEMI, s) < right - r.left() - 8.0 {
                cut(
                    &p,
                    pos2(r.left(), y),
                    Align2::LEFT_CENTER,
                    &left,
                    SEMI,
                    s,
                    CREAM,
                );
            }
        }
        if let Some(sheet) = h.sheet {
            let page = words::page_of(story);
            Sheet {
                rect: sheet,
                k: 0.72,
                glass,
            }
            .show(ui, cx, page, None, false, &mut self.scroll);
        }
    }
}

/// The way back from looking back: `at` is the middle of its right edge. Returns its box.
fn back_to_now(ui: &mut Ui, cx: &mut Cx, at: Pos2, s: f32) -> Rect {
    let label = "Back to now";
    let p = ui.painter().clone();
    let w = text::width(&p, label, SEMI, s) + s * 2.6;
    let r = Rect::from_min_size(pos2(at.x - w, at.y - s * 0.95), vec2(w, s * 1.9));
    let hit = kit::hit(ui, r, "live", label);
    let mut i = Ink::for_ui(ui);
    i.fill(
        &Path::rounded(r, 3.0),
        rgb(if hit.hovered() { 0x2c2f36 } else { 0x1b1d21 }),
    );
    i.stroke(&Path::rounded(r, 3.0), 1.0, rgb(0x6a6f78));
    i.fill(
        &Path::circle(pos2(r.left() + s * 0.95, at.y), s * 0.34),
        rgb(0xf6b83a),
    );
    i.paint(&p);
    text::put(
        &p,
        pos2(r.left() + s * 1.65, at.y),
        Align2::LEFT_CENTER,
        label,
        SEMI,
        s,
        CREAM,
    );
    if hit.clicked() {
        cx.act(LookAction::GoLive);
    }
    r
}

/// The one big button: moonlight, like the pane that calls. Returns whether it was pressed.
fn open_chat(ui: &mut Ui, r: Rect, size: f32, alpha: f32) -> bool {
    let hit = kit::hit(ui, r, "open", "Open chat");
    let down = hit.is_pointer_button_down_on();
    let e = (r.height() * 0.08).clamp(2.5, 5.0);
    let at = r.translate(vec2(0.0, if down { e * 0.7 } else { 0.0 }));
    let p = ui.painter();
    let radius = 4.0;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let halo = egui::Shadow {
        offset: [0, 0],
        blur: (e * 5.0) as u8,
        spread: 1,
        color: rgba(0xffffff, alpha * if hit.hovered() { 0.62 } else { 0.42 }),
    };
    p.add(halo.as_shape(r, radius));
    let mut i = Ink::for_ui(ui);
    i.fill(
        &Path::rounded(r.translate(vec2(0.0, e)), radius),
        rgba(0x5c5f68, alpha),
    );
    i.fill(
        &Path::rounded(at, radius),
        Paint::down(at, rgba(0xffffff, alpha), rgba(0xe4e8f2, alpha)),
    );
    i.paint(p);
    text::put(
        p,
        at.center(),
        Align2::CENTER_CENTER,
        "Open chat",
        BOLD,
        size,
        rgba(0x14161c, alpha),
    );
    hit.clicked()
}

/// A beam of weathered stone, lit from the moon above it.
fn beam_svg(size: egui::Vec2) -> String {
    let (w, h) = (size.x.max(1.0), size.y.max(1.0));
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}"><defs>
<radialGradient id="l" cx="0.66" cy="-0.1" r="0.95"><stop offset="0" stop-color="#d6d2c8"/><stop offset="0.55" stop-color="#b3aea3"/><stop offset="1" stop-color="#928d83"/></radialGradient>
<filter id="n" x="0" y="0" width="1" height="1" color-interpolation-filters="sRGB"><feTurbulence type="fractalNoise" baseFrequency="0.012 0.03" numOctaves="6" seed="4"/><feColorMatrix values="0 0 0 0 0.1  0 0 0 0 0.09  0 0 0 0 0.08  1.7 0 0 0 -0.62"/></filter>
<filter id="g" x="0" y="0" width="1" height="1" color-interpolation-filters="sRGB"><feTurbulence type="fractalNoise" baseFrequency="0.8" numOctaves="2" seed="9"/><feColorMatrix values="0 0 0 0 1  0 0 0 0 1  0 0 0 0 1  0 1.2 0 0 -0.42"/></filter>
<filter id="p" x="0" y="0" width="1" height="1" color-interpolation-filters="sRGB"><feTurbulence type="fractalNoise" baseFrequency="0.16 0.22" numOctaves="2" seed="21"/><feColorMatrix values="0 0 0 0 0.12  0 0 0 0 0.11  0 0 0 0 0.10  0 14 0 0 -10.6"/></filter>
<linearGradient id="e" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity="0.75"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></linearGradient>
<linearGradient id="b" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#000" stop-opacity="0"/><stop offset="0.35" stop-color="#000" stop-opacity="0.42"/><stop offset="1" stop-color="#000" stop-opacity="0.55"/></linearGradient></defs>
<rect width="{w}" height="{h}" fill="url(#l)"/><rect width="{w}" height="{h}" filter="url(#n)" opacity="0.35"/><rect width="{w}" height="{h}" filter="url(#g)" opacity="0.30"/><rect width="{w}" height="{h}" filter="url(#p)" opacity="0.45"/>
<rect width="{w}" height="5" fill="url(#e)"/><rect y="{b}" width="{w}" height="10" fill="url(#b)"/></svg>"##,
        b = h - 10.0
    )
}

/// What the colours mean, in a line or two on the ledge.
fn legend(ui: &Ui, cx: &Cx, lay: &Lay, glass: &Glass) {
    let p = ui.painter().clone();
    let r = lay.key;
    let size = (15.0 * lay.k).max(11.0) * cx.small.min(1.1);
    let ink = CREAM;
    let kinds = [
        (Kind::Edit, "changes"),
        (Kind::Read, "reading"),
        (Kind::Search, "searching"),
        (Kind::Run, "commands"),
        (Kind::Think, "thinking"),
    ];
    let rows = if r.height() > size * 2.5 { 2 } else { 1 };
    let y = |i: f32| {
        if rows == 2 {
            r.top() + r.height() * (0.27 + 0.46 * i)
        } else {
            r.center().y
        }
    };
    let mut size = size;
    let line = |size: f32, gap: f32, draw: bool| {
        let mut x = r.left();
        for (k, w) in kinds {
            if draw {
                words::diamond(&p, pos2(x + size * 0.4, y(0.0)), size * 0.34, glass.mark(k));
                cut(
                    &p,
                    pos2(x + size * 1.05, y(0.0)),
                    Align2::LEFT_CENTER,
                    w,
                    SERIF,
                    size,
                    ink,
                );
            }
            x += size * 1.05 + text::width(&p, w, SERIF, size) + size * gap;
        }
        x - r.left() - size * gap
    };
    let w = line(size, 1.0, false);
    if w > r.width() {
        size = (size * r.width() / w).max(11.0);
    }
    // Closer together before anything leaves the window.
    let over = (line(size, 1.0, false) - r.width()) / size / 4.0;
    line(size, (1.0 - over.max(0.0)).max(0.3), true);
    if rows == 2 {
        let t = "White moon: needs you. Cracked: it failed. Drag the sun to look back.";
        let (t, s) = text::fit(&p, t, SERIF, size, 11.0, r.width());
        cut(
            &p,
            pos2(r.left(), y(1.0)),
            Align2::LEFT_CENTER,
            &t,
            SERIF,
            s,
            ink,
        );
    }
}
