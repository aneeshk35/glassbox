//! What lives in the tank: where every fish is, how far every coral has grown, how the water
//! looks. Read from the story; nothing here is made up.

use std::collections::{HashMap, HashSet};
use std::f32::consts::PI;

use egui::{Pos2, Rect, pos2};
use glam::{EulerRot, Mat4, Quat, Vec3, Vec4, vec3, vec4};

use super::gpu::{self, BLOBS, Frame, RINGS, Scene, Shape, Skin, Thing};
use super::mesh::{BASE_W, Build, CORALS, PADS, clamp01, floor_y, hex, mix, smooth};
use crate::host::{Cx, Pace};
use crate::kit::Glide;
use crate::story::{Kind, Mood, Step, Story};

/// How far the camera is from the front glass.
const EYE: f32 = 12.0;
/// The sand meets the front glass this high.
pub const FRONT: f32 = 0.56;
/// Most lily pads on the water.
const MOST_PADS: usize = 9;
/// Helpers with a fish of their own; when there are more, the rest are one shoal.
const OWN_FISH: usize = 4;
const LEFT: f32 = -162.0;
const RIGHT: f32 = -20.0;

/// The size of the tank and the part of it in the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub w: f32,
    /// Height of the water.
    pub surf: f32,
    /// The part in the window: x0, x1, y0, y1 in the front glass.
    pub view: [f32; 4],
    /// Where the window is on screen.
    pub rect: Rect,
    /// The small form: the tank goes on past its right wall.
    pub far: bool,
}

impl Room {
    fn eye(&self) -> Vec3 {
        let [x0, x1, y0, y1] = self.view;
        let y = if self.far {
            f32::midpoint(y0, y1) * 0.4 + 2.9 * 0.6
        } else {
            (self.surf + 0.38) * 0.533
        };
        vec3(f32::midpoint(x0, x1), y, EYE)
    }
    /// Points per unit in the front glass.
    pub fn scale(&self) -> f32 {
        self.rect.width() / (self.view[1] - self.view[0]).max(0.1)
    }
    /// Where a point in the tank is on screen.
    pub fn project(&self, p: Vec3) -> Pos2 {
        let e = self.eye();
        let k = EYE / (EYE - p.z);
        let (x, y) = (e.x + (p.x - e.x) * k, e.y + (p.y - e.y) * k);
        let s = self.scale();
        pos2(
            self.rect.left() + (x - self.view[0]) * s,
            self.rect.top() + (self.view[3] - y) * s,
        )
    }
    pub fn spread(&self) -> f32 {
        self.w / BASE_W
    }
    /// Height of the sand.
    pub fn sand(&self, x: f32, z: f32) -> f32 {
        floor_y(x / self.spread(), z)
    }
    pub fn chest(&self) -> Vec3 {
        let x = self.w - 1.22;
        vec3(x, self.sand(x, -1.95) - 0.04, -1.95)
    }
    fn star(&self) -> Vec3 {
        let x = self.w - 2.22;
        vec3(x, self.sand(x, -1.1) + 0.33, -1.15)
    }
}

/// Where a file grows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub at: Vec3,
    /// In the second row.
    pub back: bool,
}

/// The places for corals, in the order files get them, and the meadow for the rest. `min_gap` is
/// how far apart neighbours must be for their names to fit.
pub fn spots(room: &Room, min_gap: f32) -> (Vec<Spot>, Vec3) {
    let (a, b) = (1.2, room.w - 3.05);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = (((b - a) / min_gap.max(1.52)).floor() as usize + 1).clamp(2, 9);
    let gap = (b - a) / (n - 1) as f32;
    let mut out = Vec::new();
    // Neighbours come one after another only when the places between are taken, so a tank with
    // few files looks full too.
    let step = (2..n)
        .find(|s| gcd(*s, n) == 1 && *s * 5 >= n * 2)
        .unwrap_or(1);
    let mut i = usize::from(n > 3);
    for _ in 0..n {
        let x = a + gap * i as f32;
        out.push(spot(room, x, -1.95, false));
        i = (i + step) % n;
    }
    for k in 0..n - 1 {
        // The second row fills from the middle outwards.
        let mid = (n - 1) / 2;
        let j = if k % 2 == 0 {
            mid + k / 2
        } else {
            mid.wrapping_sub(k / 2 + 1)
        };
        if j < n - 1 {
            out.push(spot(room, a + gap * (j as f32 + 0.5), -3.35, true));
        }
    }
    let m = spot(room, room.w - 2.45, -3.3, true).at;
    (out, m)
}

fn spot(room: &Room, x: f32, z: f32, back: bool) -> Spot {
    Spot {
        at: vec3(x, room.sand(x, z), z),
        back,
    }
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// What the user chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Taste {
    pub water: &'static str,
    pub fish: &'static str,
    pub rays: bool,
    pub bubbles: bool,
}

/// Things to draw, in order.
type Parts = Vec<(Skin, Shape, Thing)>;

/// Where and how a fish is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    at: Vec3,
    /// Degrees.
    yaw: f32,
    pitch: f32,
    s: f32,
    /// Its length can shrink on its own (face on, it would reach far into the tank).
    sx: f32,
    /// Face to face with the user; happy; sad.
    face: f32,
    joy: f32,
    sad: f32,
}

impl Pose {
    fn new(x: f32, y: f32, z: f32, yaw: f32, pitch: f32, s: f32) -> Pose {
        Pose {
            at: vec3(x, y, z),
            yaw,
            pitch,
            s,
            sx: s,
            face: 0.0,
            joy: 0.0,
            sad: 0.0,
        }
    }
    fn between(a: &Pose, b: &Pose, u: f32) -> Pose {
        let k = u * u * u * (u * (u * 6.0 - 15.0) + 10.0);
        let m = |x, y| mix(x, y, k);
        let way = if b.at.x > a.at.x + 0.25 {
            Some(RIGHT)
        } else if b.at.x < a.at.x - 0.25 {
            Some(LEFT)
        } else {
            None
        };
        // It turns, swims facing where it goes, and turns again when it is there.
        let yaw = match way {
            Some(d) if u < 1.0 && b.face < 0.5 => {
                if u < 0.5 {
                    mix(a.yaw, d, smooth(0.0, 0.32, u))
                } else {
                    mix(d, b.yaw, smooth(0.62, 1.0, u))
                }
            }
            _ => m(a.yaw, b.yaw),
        };
        Pose {
            at: a.at.lerp(b.at, k),
            yaw,
            pitch: m(a.pitch, b.pitch),
            s: m(a.s, b.s),
            sx: m(a.sx, b.sx),
            face: m(a.face, b.face),
            joy: m(a.joy, b.joy),
            sad: m(a.sad, b.sad),
        }
    }
}

struct Fish {
    key: u64,
    from: Pose,
    /// How far it is on its way (0..=1), and how long the way takes.
    u: f32,
    dur: f32,
    now: Pose,
    /// Swimming, blinking.
    phase: f32,
    speed: f32,
    /// Which side of its work it is on, and how far above it.
    side: usize,
}

/// Where the big fish calls the user from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Call {
    pub x: f32,
    pub y: f32,
    pub size: f32,
    /// Right of here hangs the question.
    pub edge: f32,
}

/// A fish on screen, for its name.
pub struct Shown {
    pub agent: usize,
    pub build: Build,
    pub at: Vec3,
    /// Where its eyes are.
    pub head: Vec3,
    pub s: f32,
}

/// What the picture holds, for the words around it.
pub struct Life {
    pub fish: Vec<Shown>,
    /// Helpers in the shoal, and where it is.
    pub rest: Vec<usize>,
    pub shoal: Vec3,
    /// 0..1: how close the tap on the glass is, and where.
    pub tap: Option<Vec3>,
    /// The middle of the starfish and whether the last tests passed, once there were any.
    pub star: Option<(Vec3, bool)>,
}

/// The tank's state from frame to frame.
#[derive(Default)]
pub struct World {
    t: f32,
    flow: f64,
    speed: Glide,
    murk: Glide,
    gold: Glide,
    green: Glide,
    lid: Glide,
    run: Glide,
    star: [Glide; 3],
    pads: [Glide; MOST_PADS],
    corals: HashMap<String, (Glide, Glide)>,
    meadow: Glide,
    shoal: Glide,
    fish: HashMap<String, Fish>,
    view: [Glide; 3],
}

/// The step an agent is on right now.
fn doing(story: &Story, agent: usize) -> Option<&Step> {
    let s = story.steps.get(story.agents.get(agent)?.step?)?;
    s.active.then_some(s)
}

/// How big a coral is: a read shows a sprout, added lines make it grow.
fn growth(add: u32, reads: u32) -> f32 {
    if add == 0 {
        return if reads > 0 { 0.28 } else { 0.30 };
    }
    0.30 + 0.70 * clamp01((1.0 + add as f32).ln() / 121.0f32.ln()).powf(0.8)
}

/// The helpers with a fish of their own, and the rest.
fn split(story: &Story) -> (Vec<usize>, Vec<usize>) {
    let all: Vec<usize> = story.helpers().map(|(i, _)| i).collect();
    if all.len() <= OWN_FISH {
        return (all, Vec::new());
    }
    let mut order = all.clone();
    order.sort_by_key(|i| (story.agents[*i].done(), usize::MAX - i));
    let mut own: Vec<usize> = order.into_iter().take(3).collect();
    own.sort_unstable();
    let rest = all.into_iter().filter(|i| !own.contains(i)).collect();
    (own, rest)
}

/// The kind of fish a helper is.
pub fn build_of(agent: usize) -> Build {
    match agent {
        0 => Build::Gold,
        n => [Build::Angel, Build::Dart, Build::Round, Build::Angel][(n - 1) % 4],
    }
}

struct Coat {
    pattern: f32,
    /// Back, side, belly, marks, tail.
    body: [Vec4; 5],
    /// Root, middle, edge.
    fins: [Vec4; 3],
    /// How solid the fins are at their root and their edge.
    solid: (f32, f32),
    tail: Option<[Vec4; 2]>,
    lid: Vec4,
    iris: [Vec4; 2],
    lip: Vec4,
}

fn col(h: u32) -> Vec4 {
    hex(h).extend(1.0)
}

fn coat(agent: usize, taste: &Taste) -> Coat {
    let warm = [vec4(0.55, 0.24, 0.02, 1.0), vec4(1.0, 0.74, 0.16, 1.0)];
    if agent == 0 {
        return match taste.fish {
            "koi" => Coat {
                pattern: 1.0,
                body: [
                    col(0x00f4_ede2),
                    col(0x00ff_f8ee),
                    col(0x00ff_fffa),
                    col(0x00ee_4310),
                    Vec4::ONE,
                ],
                fins: [col(0x00ff_d9c4), col(0x00ff_f1e6), col(0x00ff_ffff)],
                solid: (0.95, 0.66),
                tail: None,
                lid: col(0x00f1_e4d6),
                iris: [col(0x0020_1a1c), col(0x0066_5048)],
                lip: col(0x00ff_c9b2),
            },
            "tang" => Coat {
                pattern: 2.0,
                body: [
                    col(0x000d_3bd0),
                    col(0x001a_62ff),
                    col(0x0058_9cff),
                    col(0x0008_0f2c),
                    Vec4::ONE,
                ],
                fins: [col(0x0012_48e0), col(0x002a_72ff), col(0x0009_1440)],
                solid: (1.0, 0.86),
                tail: Some([col(0x00ff_c400), col(0x00ff_e24a)]),
                lid: col(0x000f_45d8),
                iris: [col(0x0060_3a04), col(0x00ff_c845)],
                lip: col(0x0060_a4ff),
            },
            _ => Coat {
                pattern: 0.0,
                body: [
                    vec4(0.86, 0.16, 0.07, 1.0),
                    vec4(1.0, 0.36, 0.16, 1.0),
                    vec4(1.0, 0.90, 0.72, 1.0),
                    Vec4::ONE,
                    Vec4::ONE,
                ],
                fins: [
                    vec4(0.98, 0.25, 0.09, 1.0),
                    vec4(1.0, 0.47, 0.20, 1.0),
                    vec4(1.0, 0.88, 0.70, 1.0),
                ],
                solid: (1.0, 0.82),
                tail: None,
                lid: vec4(0.93, 0.27, 0.12, 1.0),
                iris: warm,
                lip: vec4(1.0, 0.56, 0.36, 1.0),
            },
        };
    }
    match (agent - 1) % 4 {
        0 => Coat {
            pattern: 3.0,
            body: [
                vec4(1.0, 0.70, 0.0, 1.0),
                vec4(1.0, 0.80, 0.05, 1.0),
                vec4(1.0, 0.95, 0.55, 1.0),
                vec4(0.06, 0.10, 0.20, 1.0),
                Vec4::ONE,
            ],
            fins: [
                vec4(1.0, 0.76, 0.05, 1.0),
                vec4(1.0, 0.90, 0.35, 1.0),
                vec4(0.10, 0.14, 0.26, 1.0),
            ],
            solid: (0.92, 0.92),
            tail: None,
            lid: vec4(1.0, 0.80, 0.06, 1.0),
            iris: [vec4(0.75, 0.3, 0.0, 1.0), vec4(1.0, 0.55, 0.1, 1.0)],
            lip: vec4(1.0, 0.86, 0.3, 1.0),
        },
        1 => {
            // Next to a blue tang the blue one would be lost, so it turns green.
            let green = taste.fish == "tang";
            Coat {
                pattern: 4.0,
                body: if green {
                    [
                        col(0x0024_6a12),
                        col(0x0062_b81c),
                        col(0x00f2_ffd0),
                        col(0x00f4_ff6a),
                        col(0x00ff_a01c),
                    ]
                } else {
                    [
                        vec4(0.02, 0.13, 0.58, 1.0),
                        vec4(0.05, 0.33, 0.92, 1.0),
                        vec4(0.80, 0.95, 1.0, 1.0),
                        vec4(0.35, 0.95, 1.0, 1.0),
                        vec4(1.0, 0.84, 0.1, 1.0),
                    ]
                },
                fins: if green {
                    [col(0x00ff_9410), col(0x00ff_bb3c), col(0x00ff_edb0)]
                } else {
                    [
                        vec4(1.0, 0.80, 0.08, 1.0),
                        vec4(1.0, 0.90, 0.30, 1.0),
                        vec4(1.0, 0.98, 0.75, 1.0),
                    ]
                },
                solid: (0.9, 0.9),
                tail: None,
                lid: if green {
                    col(0x003c_8a12)
                } else {
                    vec4(0.05, 0.24, 0.75, 1.0)
                },
                iris: [vec4(1.0, 0.86, 0.3, 1.0); 2],
                lip: if green {
                    col(0x009c_e050)
                } else {
                    vec4(0.35, 0.62, 1.0, 1.0)
                },
            }
        }
        2 => Coat {
            pattern: 5.0,
            body: [
                col(0x0004_5f58),
                col(0x0012_a58c),
                col(0x00d8_ffe8),
                col(0x00f6_ffff),
                Vec4::ONE,
            ],
            fins: [col(0x0008_7a70), col(0x0052_d8b4), col(0x00f0_ffe8)],
            solid: (0.95, 0.88),
            tail: None,
            lid: col(0x000b_8474),
            iris: warm,
            lip: col(0x0088_ecd0),
        },
        _ => Coat {
            pattern: 3.0,
            body: [
                col(0x009d_c6e6),
                col(0x00ea_f6ff),
                col(0x00ff_ffff),
                col(0x0018_3a6e),
                Vec4::ONE,
            ],
            fins: [col(0x00b8_dcf4), col(0x00e6_f6ff), col(0x0022_4c86)],
            solid: (0.92, 0.9),
            tail: None,
            lid: col(0x00b4_d8f0),
            iris: warm,
            lip: col(0x00d0_e8f8),
        },
    }
}

/// Deep, middle, top, light on things (w: glow of the fish), daylight, strength of the shafts.
fn water(taste: &Taste) -> ([Vec4; 4], f32, f32) {
    let v = |r, g, b| vec4(r, g, b, 1.0);
    match taste.water {
        "deep" => (
            [
                v(0.01, 0.13, 0.40),
                v(0.02, 0.33, 0.68),
                v(0.26, 0.68, 0.92),
                vec4(0.88, 0.94, 1.0, 0.04),
            ],
            0.85,
            0.95,
        ),
        "green" => (
            [
                v(0.0, 0.40, 0.42),
                v(0.10, 0.70, 0.60),
                v(0.70, 0.97, 0.80),
                vec4(1.0, 1.0, 0.93, 0.0),
            ],
            1.0,
            1.0,
        ),
        "night" => (
            [
                v(0.015, 0.035, 0.15),
                v(0.035, 0.11, 0.32),
                v(0.14, 0.32, 0.60),
                vec4(0.50, 0.62, 0.92, 0.26),
            ],
            0.40,
            0.55,
        ),
        _ => (
            [
                v(0.02, 0.40, 0.70),
                v(0.07, 0.62, 0.86),
                v(0.56, 0.91, 0.97),
                vec4(1.0, 1.0, 1.0, 0.0),
            ],
            1.0,
            1.0,
        ),
    }
}

/// How far a coral reaches up when grown, by kind.
const TALL: [f32; CORALS] = [1.95, 1.55, 2.1, 1.75, 1.5, 2.1];
/// Its size.
const SIZE: [f32; CORALS] = [0.96, 1.0, 0.98, 1.02, 1.15, 0.95];
/// Gloss and light let through.
const SHEEN: [(f32, f32); CORALS] = [
    (0.3, 0.35),
    (0.5, 0.55),
    (0.35, 0.35),
    (0.5, 0.6),
    (0.5, 0.35),
    (0.35, 0.35),
];
/// The second and third time a coral comes it has another colour (degrees of hue). None is near
/// the pink that means "needs you".
const HUES: [[f32; CORALS]; 3] = [
    [0.0; CORALS],
    [150.0, -115.0, 205.0, 55.0, -70.0, 140.0],
    [70.0, 45.0, 120.0, -45.0, 170.0, -90.0],
];

/// Half the room a fish takes: nose to tail (ahead, behind), up and down.
fn reach(b: Build) -> (f32, f32, f32) {
    match b {
        Build::Gold => (1.0, 2.3, 1.1),
        Build::Angel => (0.6, 1.0, 0.95),
        Build::Dart => (0.85, 1.25, 0.4),
        Build::Round => (0.62, 1.0, 0.5),
    }
}

fn box_of(p: &Pose, b: Build) -> Rect {
    let (ahead, behind, half) = reach(b);
    let (ahead, behind, half) = (ahead * p.sx, behind * p.sx, half * p.s);
    if p.face > 0.5 {
        // Face on: a round head with a fin on each side.
        return Rect::from_center_size(pos2(p.at.x, p.at.y), egui::vec2(1.3, 1.0) * p.s);
    }
    let c = p.yaw.to_radians().cos().abs().max(0.3);
    let (l, r) = if p.yaw.to_radians().cos() > 0.0 {
        (behind, ahead)
    } else {
        (ahead, behind)
    };
    Rect::from_min_max(
        pos2(p.at.x - l * c, p.at.y - half),
        pos2(p.at.x + r * c, p.at.y + half),
    )
}

impl World {
    /// Where the big fish thinks: the first place no helper is in.
    fn think(room: &Room, sad: bool) -> [Pose; 4] {
        let (w, top) = (room.w, room.surf);
        let places = if sad {
            [(0.70, 2.5), (0.40, 2.5), (0.60, 2.2), (0.25, 2.4)]
        } else {
            [(0.48, 2.1), (0.70, 2.3), (0.33, 2.2), (0.60, 2.7)]
        };
        places.map(|(x, y)| {
            let (yaw, pitch) = if sad { (-62.0, -8.0) } else { (-128.0, 4.0) };
            let mut p = Pose::new(w * x, top - y, -1.5, yaw, pitch, 1.12);
            p.sad = if sad { 1.0 } else { 0.0 };
            p
        })
    }

    /// Where agent `i` belongs, and a name for the place (a new name is a new journey).
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn target(
        &self,
        story: &Story,
        room: &Room,
        spots: &[Spot],
        meadow: Vec3,
        i: usize,
        slot: usize,
        needs: Option<Call>,
        taken: &[Rect],
        side: usize,
    ) -> (Pose, u64, usize) {
        let b = build_of(i);
        let main = i == 0;
        let sc = if main { 1.12 } else { 0.92 };
        let half = b.len() / 2.0 * sc;
        let (w, top) = (room.w, room.surf);
        let from_top = |v: f32| (top - v).max(1.3);
        let key = |k: u64, n: u64| k * 0x1_0000_0000 + n;
        if main {
            if let Some(Call { x, y, size: s, .. }) = needs {
                let mut p = Pose::new(x, y, -2.25, -90.0, 0.0, s);
                p.sx = s * 0.64;
                p.face = 1.0;
                return (p, key(1, 0), 0);
            }
            match story.mood {
                Mood::Done => {
                    let mut p = Pose::new(w * 0.531, from_top(2.11), -1.3, -30.0, 7.0, 1.42);
                    p.joy = 1.0;
                    return (p, key(2, 0), 0);
                }
                Mood::Empty => {
                    let mut p = Pose::new(w * 0.52, from_top(2.3), -1.2, -48.0, 4.0, 1.42);
                    p.joy = 0.7;
                    return (p, key(3, 0), 0);
                }
                Mood::Stopped => {
                    return (
                        Pose::new(w * 0.5, from_top(2.6), -1.8, -140.0, -2.0, 1.12),
                        key(4, 0),
                        0,
                    );
                }
                Mood::Failed => {
                    let [mut p, ..] = Self::think(room, true);
                    p.at.x = w * 0.5;
                    p.s = 1.3;
                    p.sx = 1.3;
                    return (p, key(5, 0), 0);
                }
                Mood::Working | Mood::Needs => {}
            }
        } else {
            let done = story.agents[i].done();
            if story.mood == Mood::Done {
                let at = [
                    (0.755, 1.81, -150.0),
                    (0.271, 1.71, -28.0),
                    (0.135, 2.6, -24.0),
                    (0.87, 1.1, -155.0),
                ];
                let (x, y, yaw) = at[slot % 4];
                let mut p = Pose::new(w * x, from_top(y), -1.6 - slot as f32 * 0.3, yaw, 6.0, 1.0);
                p.joy = 1.0;
                return (p, key(6, slot as u64), 0);
            }
            if done || !story.busy() {
                // At rest on the left, or on the right when somebody is busy there.
                let at = [(1.05, 1.76), (2.55, 0.76), (4.1, 1.9), (w * 0.60, 0.8)];
                let z = -2.6 - 0.2 * (slot % 4) as f32;
                let rest = |k: usize, right: bool| {
                    let (x, y) = at[k % 4];
                    let (x, yaw) = if right {
                        (w - x, LEFT + 8.0)
                    } else {
                        (x, RIGHT - 8.0)
                    };
                    Pose::new(x, from_top(y), z, yaw, 0.0, 0.92)
                };
                let tries = [
                    rest(slot, false),
                    rest(slot, true),
                    rest(slot + 1, false),
                    rest(slot + 1, true),
                    rest(slot + 2, false),
                    rest(slot + 2, true),
                ];
                let (p, n) = pick(&tries, b, taken, side, w);
                return (p, key(7, slot as u64), n);
            }
        }
        let Some(s) = doing(story, i) else {
            if main {
                let sad = self.murk.get() > 0.5;
                let (p, n) = pick(&Self::think(room, sad), b, taken, side, w);
                return (p, key(8, u64::from(sad)), n);
            }
            // A helper between two steps waits in the open water.
            let tries = [
                (0.80, 1.5),
                (0.20, 1.5),
                (0.68, 1.3),
                (0.33, 1.2),
                (0.88, 2.3),
                (0.12, 2.5),
            ]
            .map(|(x, y)| {
                Pose::new(
                    w * x,
                    from_top(y),
                    -2.4,
                    if x > 0.5 { LEFT } else { RIGHT },
                    0.0,
                    sc,
                )
            });
            let (p, n) = pick(&tries, b, taken, side, w);
            return (p, key(9, 0), n);
        };
        let up = |v: f32| from_top(v) - if main { 0.0 } else { -0.2 };
        let one = |p: Pose, k: u64| (p, key(k, s.seq), 0);
        match s.kind {
            Kind::Prompt => one(Pose::new(w * 0.5, from_top(2.06), -1.5, -58.0, 6.0, sc), 10),
            Kind::Think | Kind::Reply => {
                let sad = self.murk.get() > 0.5;
                let (p, n) = pick(&Self::think(room, sad), b, taken, side, w);
                (p, key(11, s.seq), n)
            }
            Kind::Search => one(
                Pose::new(
                    w * 0.473 - slot as f32 * 1.3,
                    up(1.44),
                    -1.4,
                    -22.0,
                    33.0,
                    sc,
                ),
                12,
            ),
            Kind::Web => one(
                Pose::new(
                    w * 0.582 - slot as f32 * 1.3,
                    up(1.40),
                    -1.4,
                    -26.0,
                    31.0,
                    sc,
                ),
                13,
            ),
            Kind::Spawn => {
                let tries = [(0.462, 2.26), (0.68, 2.2), (0.30, 2.2)]
                    .map(|(x, y)| Pose::new(w * x, from_top(y), -1.5, -34.0, 14.0, sc));
                let (p, n) = pick(&tries, b, taken, side, w);
                (p, key(14, s.seq), n)
            }
            Kind::Run | Kind::Tool => {
                let x = room.chest().x - 1.3 - half;
                let tries = [(0.0, 0.0), (-0.3, 1.5), (-2.2, 0.4), (-2.2, 1.7)].map(
                    |(dx, dy): (f32, f32)| {
                        Pose::new(x + dx, (2.15 + dy).min(top - 0.6), -1.45, RIGHT, -10.0, sc)
                    },
                );
                let (p, n) = pick(&tries, b, taken, side, w);
                (p, key(15, s.seq), n)
            }
            Kind::Read | Kind::Edit => {
                let place = s
                    .file
                    .map(|f| spots.get(f).map(|p| (p.at, f % CORALS, p.back)));
                let (at, tall, back) = match place {
                    Some(Some(p)) => p,
                    Some(None) => (meadow, 4, true),
                    // A folder: over the sand in the middle.
                    None => (vec3(w * 0.5, room.sand(w * 0.5, -1.9), -1.9), 1, false),
                };
                let grown = s
                    .file
                    .and_then(|f| story.files.get(f))
                    .map_or(0.3, |f| growth(f.add, f.reads));
                let h = at.y + TALL[tall] * (0.3 + 0.7 * grown);
                let low = if main { 1.95 } else { 1.75 } + if back { 0.35 } else { 0.0 };
                let y = (h + 0.1).clamp(low, (top - 1.6).max(low));
                let z = if back { -2.45 } else { -1.35 };
                let gap = if main { 0.42 } else { 0.34 } + half * 0.93;
                let pitch = if s.kind == Kind::Read { -16.0 } else { -11.0 };
                let tries = [
                    (1.0, 0.0),
                    (-1.0, 0.0),
                    (1.0, 0.95),
                    (-1.0, 0.95),
                    (1.0, 1.7),
                    (-1.0, 1.7),
                ]
                .map(|(d, dy)| {
                    let y = (y + dy).min(top - 0.55);
                    // Higher up it looks down more.
                    let pitch = pitch - dy * 12.0;
                    Pose::new(
                        at.x + gap * d,
                        y,
                        z,
                        if d > 0.0 { LEFT } else { RIGHT },
                        pitch,
                        sc,
                    )
                });
                let (p, n) = pick(&tries, b, taken, side, w);
                (p, key(16, s.file.map_or(0xffff, |f| f as u64)), n)
            }
        }
    }

    /// Moves everything on by one frame and says what to draw.
    #[allow(clippy::too_many_lines)]
    pub fn update(
        &mut self,
        cx: &mut Cx,
        room: &Room,
        spots: &[Spot],
        meadow: Vec3,
        taste: &Taste,
        needs: Option<Call>,
    ) -> (Scene, Life) {
        let story = cx.story;
        // Life runs with the flow and slows to a stop when it does.
        let runs = cx.flow > self.flow || (cx.flow > 0.0 && cx.dt == 0.0);
        self.flow = cx.flow;
        let calls = story.needs.as_ref().map(|n| n.on).filter(|on| *on < 3.0);
        if calls.is_some() {
            cx.t01(calls.unwrap_or(3.0), 0.0, 3.0);
        }
        let v = self.speed.to(
            cx,
            if runs || calls.is_some() { 1.0 } else { 0.0 },
            0.35,
            0.03,
        );
        if cx.still {
            self.t = 0.0;
        } else {
            self.t += cx.dt * v;
        }
        let t = 52.0 + self.t;
        let live = if cx.still { 0.0 } else { 1.0 };

        // The last command says how things are.
        let last_run = story
            .steps
            .iter()
            .rev()
            .find(|s| s.kind == Kind::Run && !s.open());
        let last_test = story
            .steps
            .iter()
            .rev()
            .find(|s| !s.open() && s.tests.is_some());
        let murk = match (story.mood, last_run) {
            (Mood::Failed, _) => 0.92,
            (Mood::Done, Some(r)) if r.failed() => 0.35,
            (Mood::Done | Mood::Empty, _) => 0.0,
            (_, Some(r)) if r.failed() => {
                let fix = story
                    .steps
                    .iter()
                    .find(|s| s.kind == Kind::Edit && s.start_ms >= r.end_ms.unwrap_or(r.start_ms));
                let clear = fix.map_or(0.0, |f| smooth(0.0, 0.8, f.progress()));
                if story.mood == Mood::Stopped {
                    0.5
                } else {
                    mix(0.92, 0.04, clear)
                }
            }
            _ => 0.0,
        };
        let murk = self.murk.to(cx, murk, 0.35, 0.004);
        let gold = self.gold.to(
            cx,
            if story.mood == Mood::Done { 1.0 } else { 0.0 },
            0.55,
            0.004,
        );
        let added = story.totals.add as f32;
        let green = self.green.to(
            cx,
            0.40 + 0.60 * clamp01((1.0 + added).ln() / 301.0f32.ln()),
            0.5,
            0.003,
        );

        let mut frame = Frame::new();
        let mut things: Parts = Vec::new();
        let ([deep, mid, top, light], day, shafts) = water(taste);
        let [x0, x1, y0, y1] = room.view;
        let eye = room.eye();
        frame.vp = gpu::window(eye, x0, x1, y0, y1);
        frame.eye = eye.extend(EYE);
        frame.t = vec4(t, murk, gold, room.surf);
        frame.room = vec4(room.w, room.spread(), day, shafts);
        (frame.deep, frame.mid, frame.top, frame.light) = (deep, mid, top, light);
        let mut blobs: Vec<Vec4> = Vec::new();

        // The room.
        let wall = |x: f32, y: f32, z: f32, w: f32, h: f32, turn: f32| {
            Thing::at(
                Mat4::from_translation(vec3(x, y, z))
                    * Mat4::from_rotation_y(turn)
                    * Mat4::from_scale(vec3(w, h, 1.0)),
            )
        };
        let wide = if room.far {
            room.w + 76.0
        } else {
            room.w + 8.0
        };
        let high = room.surf + 6.0;
        things.push((
            Skin::Back,
            Shape::Wall,
            wall(-5.0, -2.0, -6.0, wide, high, 0.0),
        ));
        things.push((
            Skin::Side,
            Shape::Wall,
            wall(0.02, -2.0, 0.0, 6.0, high, PI / 2.0),
        ));
        if !room.far {
            things.push((
                Skin::Side,
                Shape::Wall,
                wall(room.w - 0.02, -2.0, -6.0, 6.0, high, -PI / 2.0),
            ));
        }
        things.push((Skin::Sand, Shape::Sand, Thing::default()));
        things.push((Skin::Surface, Shape::Surface, Thing::default()));
        let rocks = Thing {
            g1: vec4(0.12, 0.0, 1.0, 0.0),
            ..Thing::default()
        };
        things.push((Skin::Scenery, Shape::Rocks, rocks));
        let leaves = Thing {
            g0: vec4(green, live, 0.0, 0.0),
            g1: vec4(0.3, 0.6, 1.0, 0.0),
            ..Thing::default()
        };
        things.push((Skin::Scenery, Shape::Greens, leaves));

        // One coral for each file.
        let seen: HashSet<&str> = story.files.iter().map(|f| f.key.as_str()).collect();
        self.corals.retain(|k, _| seen.contains(k.as_str()));
        let own = spots.len().min(story.files.len());
        for (i, f) in story.files.iter().take(own).enumerate() {
            let (mut g, mut hot) = self.corals.get(&f.key).copied().unwrap_or_else(|| {
                let mut g = Glide::default();
                if !cx.jump {
                    g.put(0.0);
                }
                (g, Glide::default())
            });
            let step = f.active.and_then(|s| story.steps.get(s));
            let mut size = growth(f.add, f.reads);
            if let Some(s) = step
                && s.kind == Kind::Edit
                && s.open()
            {
                size = mix(
                    growth(f.add.saturating_sub(s.add), f.reads),
                    size,
                    s.progress().min(1.0),
                );
            }
            let g_now = g.to(cx, size, 0.28, 0.003);
            let glow = hot.to(cx, if step.is_some() { 0.14 } else { 0.0 }, 0.2, 0.003);
            self.corals.insert(f.key.clone(), (g, hot));
            // A finished edit makes it bounce once.
            let bounce = step
                .and_then(|s| s.off)
                .filter(|_| step.is_some_and(|s| s.kind == Kind::Edit));
            let bounce = match bounce {
                Some(off) if off < 1.6 && !cx.still => {
                    cx.frame(Pace::Full);
                    0.09 * (-off * 2.6).exp() * (off * 11.0).sin()
                }
                _ => 0.0,
            };
            let spot = spots[i];
            let k = i % CORALS;
            let s = SIZE[k] * (0.52 + 0.48 * g_now) * (1.0 + bounce);
            let turn = if i < CORALS { 0.0 } else { i as f32 * 1.7 };
            let turn = if k == 2 {
                0.12 + (turn * 0.3).sin() * 0.4
            } else {
                turn
            };
            let mut th = Thing::at(
                Mat4::from_translation(spot.at)
                    * Mat4::from_rotation_y(turn)
                    * Mat4::from_scale(Vec3::splat(s)),
            );
            th.g0 = vec4(g_now * 1.02, live, spot.at.x, glow);
            let hue = HUES[(i / CORALS) % HUES.len()][k].to_radians();
            th.g1 = vec4(SHEEN[k].0, SHEEN[k].1, hue.cos(), hue.sin());
            things.push((Skin::Grow, Shape::Coral(k), th));
            blobs.push(vec4(
                spot.at.x + 0.1,
                spot.at.z + 0.1,
                0.25 + 0.75 * g_now,
                0.55 * clamp01(g_now * 3.0),
            ));
        }
        // The rest is a meadow.
        let more = story.files.len() - own;
        let m = self.meadow.to(
            cx,
            if more == 0 {
                0.0
            } else {
                0.45 + 0.55 * clamp01(more as f32 / 24.0)
            },
            0.4,
            0.004,
        );
        if m > 0.02 {
            let busy = story.files.iter().skip(own).any(|f| f.active.is_some());
            let mut th = Thing::at(
                Mat4::from_translation(meadow) * Mat4::from_scale(vec3(1.0, 0.72 + 0.4 * m, 1.0)),
            );
            th.g0 = vec4(m * 1.02, live, 3.0, if busy { 0.14 } else { 0.0 });
            th.g1 = vec4(0.4, 0.7, 1.0, 0.0);
            things.push((Skin::Grow, Shape::Meadow, th));
            blobs.push(vec4(meadow.x, meadow.z + 0.1, 1.1, 0.5 * m));
        }

        // The chest: it opens while a command or a tool runs.
        let running = story.steps.iter().rev().take(24).any(|s| {
            s.open() && matches!(s.kind, Kind::Run | Kind::Tool) && story.mood == Mood::Working
        });
        let lid = self
            .lid
            .to(cx, if running { 1.0 } else { 0.0 }, 0.12, 0.004);
        let run = self.run.to(cx, if running { 1.0 } else { 0.0 }, 0.35, 0.01);
        let at = room.chest();
        let chest = Mat4::from_translation(at) * Mat4::from_rotation_y(-0.30);
        let metal = |m: Mat4, gloss: f32, glow: f32| {
            let mut th = Thing::at(m);
            th.g0 = vec4(1.0, 0.0, 0.0, glow);
            th.g1 = vec4(gloss, 0.0, 1.0, 0.0);
            th
        };
        things.push((Skin::Grow, Shape::Chest(0), metal(chest, 0.6, 0.0)));
        things.push((Skin::Grow, Shape::Chest(1), metal(chest, 1.1, lid * 0.35)));
        let rattle = if running {
            0.10 * (t * 9.0).sin() * live
        } else {
            0.0
        };
        let hinge = chest
            * Mat4::from_translation(vec3(0.0, 0.61, -0.35))
            * Mat4::from_rotation_x(-lid * (0.95 + rattle));
        things.push((Skin::Grow, Shape::Chest(2), metal(hinge, 0.6, 0.0)));
        blobs.push(vec4(at.x + 0.1, at.z + 0.15, 1.0, 0.62));

        // The starfish: the last test run.
        let tone = match last_test.and_then(|s| s.tests) {
            None => hex(0x00f3_cf8a),
            Some(t) if t.failed > 0 => hex(0x00e5_161f),
            Some(_) => hex(0x0025_b33c),
        };
        let tone: Vec<f32> = self
            .star
            .iter_mut()
            .zip(tone.to_array())
            .map(|(g, v)| g.to(cx, v, 0.12, 0.003))
            .collect();
        let pop = match last_test.and_then(|s| s.off) {
            Some(off) if off < 2.0 && !cx.still => {
                cx.frame(Pace::Full);
                (-off * 2.2).exp() * (off * 14.0).sin()
            }
            _ => 0.0,
        };
        let star = room.star();
        let mut th = Thing::at(Mat4::from_scale_rotation_translation(
            Vec3::splat(1.0 + 0.22 * pop),
            Quat::from_euler(EulerRot::XYZ, -0.42, 0.15, 0.2 + 0.12 * pop),
            star,
        ));
        th.c[0] = vec4(tone[0], tone[1], tone[2], 1.0);
        things.push((Skin::Star, Shape::Star, th));
        blobs.push(vec4(star.x + 0.1, star.z + 0.05, 0.42, 0.5));

        // Lily pads: what the last search found.
        let search = story.steps.iter().rev().find(|s| s.kind == Kind::Search);
        let found = search.map_or(0, |s| s.results.unwrap_or(0)).min(MOST_PADS);
        let first = room.w * 0.433;
        let gap = ((room.w - 1.2 - first) / MOST_PADS.max(1) as f32).min(0.83);
        for (k, g) in self.pads.iter_mut().enumerate() {
            let since = search.and_then(|s| s.off).unwrap_or(99.0);
            let due = cx.t01(since, k as f32 * 0.08, 0.02);
            let want = if k < found && due >= 1.0 { 1.0 } else { 0.0 };
            let g = g.to(cx, want, 0.12, 0.004);
            if g <= 0.01 {
                continue;
            }
            let k_ = k as f32;
            let at = vec3(
                first + k_ * gap + 0.06 * (t * 0.4 + k_ * 2.0).sin(),
                room.surf - 0.02 + 0.02 * (t * 0.9 + k_).sin(),
                -0.55 - (k % 3) as f32 * 0.55,
            );
            let turn = Quat::from_euler(
                EulerRot::XYZ,
                0.10 + 0.06 * (t * 0.7 + k_).sin(),
                k_ * 1.3 + 0.1 * (t * 0.2 + k_).sin(),
                0.05 * (t * 0.6 + k_ * 2.0).cos(),
            );
            let mut th = Thing::at(Mat4::from_scale_rotation_translation(
                Vec3::splat(g),
                turn,
                at,
            ));
            th.g1 = vec4(0.4, 0.8, 1.0, 0.0);
            things.push((Skin::Grow, Shape::Pad(k % PADS), th));
        }

        // Fish.
        let (own_fish, rest) = split(story);
        let who: Vec<usize> = std::iter::once(0)
            .chain(own_fish)
            .filter(|i| *i < story.agents.len())
            .collect();
        let here: HashSet<&str> = who.iter().map(|i| story.agents[*i].id.as_str()).collect();
        self.fish.retain(|k, _| here.contains(k.as_str()));
        let mut taken: Vec<Rect> = Vec::new();
        let mut fins: Vec<(f32, Parts)> = Vec::new();
        let mut life = Life {
            fish: Vec::new(),
            rest,
            shoal: vec3(room.w * 0.80, room.surf - 1.15, -3.0),
            tap: None,
            star: last_test
                .and_then(|s| s.tests)
                .map(|t| (star + vec3(0.0, 0.0, 0.12), t.failed == 0)),
        };
        if !life.rest.is_empty() {
            taken.push(Rect::from_center_size(
                pos2(life.shoal.x, life.shoal.y - 0.2),
                egui::vec2(2.4, 1.3),
            ));
        }
        if let Some(c) = needs {
            taken.push(Rect::from_min_max(
                pos2(c.edge, 0.0),
                pos2(c.edge.max(room.w), room.surf),
            ));
        }
        let mut rings: Vec<Vec4> = Vec::new();
        // Helpers choose first where the big fish has no place it must be.
        let mut order: Vec<(usize, usize)> = who.iter().copied().enumerate().collect();
        let tied = doing(story, 0)
            .is_some_and(|s| !matches!(s.kind, Kind::Think | Kind::Spawn | Kind::Reply));
        if needs.is_none() && story.mood == Mood::Working && !tied && !order.is_empty() {
            order.rotate_left(1);
        }
        for (slot, i) in order {
            let agent = &story.agents[i];
            let build = build_of(i);
            let slot = slot.saturating_sub(1);
            let old = self.fish.remove(&agent.id);
            let side = old.as_ref().map_or(0, |f| f.side);
            let (goal, key, side) =
                self.target(story, room, spots, meadow, i, slot, needs, &taken, side);
            taken.push(box_of(&goal, build));
            let mut f = old.unwrap_or_else(|| {
                // A new helper drops in from above.
                let mut from = goal;
                from.at = vec3(
                    room.w * (0.6 + 0.1 * (slot % 3) as f32),
                    room.surf + 0.9,
                    -1.6,
                );
                from.pitch = -60.0;
                let arrives = !cx.jump && i > 0;
                Fish {
                    key,
                    from: if arrives { from } else { goal },
                    u: if arrives { 0.0 } else { 1.0 },
                    dur: 1.4,
                    now: goal,
                    phase: i as f32 * 1.9,
                    speed: 0.0,
                    side,
                }
            });
            if f.key != key || f.side != side {
                let far = (goal.at - f.now.at).length();
                f.from = f.now;
                f.u = 0.0;
                f.dur = (0.7 + far * 0.16).clamp(0.7, 1.7);
                (f.key, f.side) = (key, side);
            }
            if cx.jump || cx.still {
                f.u = 1.0;
            }
            if f.u < 1.0 {
                cx.frame(Pace::Full);
                f.u = (f.u + cx.dt / f.dur).min(1.0);
            }
            let p = Pose::between(&f.from, &goal, f.u);
            f.now = p;
            let far = (goal.at - f.from.at).truncate().length();
            let hurry = (PI * f.u).sin() * clamp01(far / 2.5);
            f.speed = mix(f.speed, hurry, 1.0 - (-cx.dt * 6.0).exp());
            let step = doing(story, i);
            let edits = step.is_some_and(|s| s.open() && s.kind == Kind::Edit);
            let quick = if i == 0 { 1.0 } else { 1.5 };
            let pace = (2.6 * v + 7.0 * hurry.max(f.speed * v) + if edits { 1.2 * v } else { 0.0 })
                * quick;
            f.phase += cx.dt * pace * live;
            self.draw_fish(
                &mut things,
                &mut fins,
                &f,
                i,
                build,
                &p,
                step,
                edits,
                t,
                live,
                v,
                taste,
                calls,
            );
            let n = 1.7 * (i as f32 + 2.0);
            let sg = if p.yaw.to_radians().cos() > 0.0 {
                1.0
            } else {
                -1.0
            };
            let long = build.len() / 2.0;
            let (ys, yc) = p.yaw.to_radians().sin_cos();
            let (ps, pc) = p.pitch.to_radians().sin_cos();
            let hover = 0.07 * (t * 1.05 + n).sin() * live;
            let mouth = p.at
                + vec3(
                    (long + 0.06) * p.sx * yc * pc,
                    long * p.sx * ps + hover,
                    -long * p.sx * ys,
                );
            if i == 0 {
                let talks = step.is_some_and(|s| s.kind == Kind::Think && s.open())
                    || story.now.kind == Kind::Think;
                frame.mouth = mouth.extend(if talks { 1.0 } else { 0.45 * (1.0 - p.face) });
                frame.tend = vec4(
                    mouth.x - 0.12 * -sg,
                    mouth.y,
                    mouth.z,
                    if edits { 1.0 } else { 0.0 },
                );
            }
            let near = smooth(
                room.surf - 1.86,
                room.surf - 0.46,
                p.at.y + 0.9 * p.pitch.to_radians().sin(),
            );
            if near > 0.0 && rings.len() < RINGS {
                rings.push(vec4(p.at.x + sg * 0.8, p.at.z, t * 5.0, near * 0.9));
            }
            blobs.push(vec4(
                p.at.x,
                p.at.z + 0.2,
                p.s.min(1.6),
                0.34 * (1.0 - smooth(1.6, 4.6, p.at.y)),
            ));
            if p.face > 0.5 {
                // Where its fin meets the glass.
                life.tap = Some(vec3(p.at.x + 0.84 * p.s, p.at.y - 0.02 * p.s, -0.1));
            }
            life.fish.push(Shown {
                agent: i,
                build,
                at: p.at + vec3(0.0, hover, 0.0),
                head: p.at.lerp(mouth, 0.68),
                s: p.s,
            });
            self.fish.insert(agent.id.clone(), f);
        }

        // Shafts of light behind the fish, then the fins (far ones first), then what is in front.
        let ray = |z: f32, k: f32| {
            let mut th = wall(
                -3.0,
                0.0,
                z,
                room.w + if room.far { 74.0 } else { 6.0 },
                room.surf + 1.4,
                0.0,
            );
            th.s0 = vec4(k, 0.0, 0.0, 0.0);
            th
        };
        if taste.rays {
            things.push((Skin::Ray, Shape::Wall, ray(-3.4, 1.0)));
        }
        let n = life.rest.len();
        let shoal = self
            .shoal
            .to(cx, if n > 0 { 1.0 } else { 0.0 }, 0.45, 0.004);
        if n > 0 {
            let mut th = Thing::at(Mat4::from_translation(life.shoal));
            #[allow(clippy::cast_possible_truncation)]
            let count = n.min(40) as u32;
            let wide = 0.55 + 0.13 * (n as f32).sqrt();
            th.s0 = vec4(shoal, 0.34, wide * 1.5, wide * 0.62);
            th.c = [
                col(0x0024_5f9a),
                col(0x00a9_d3ee),
                col(0x00ff_ffff),
                col(0x0022_c3dc),
                col(0x00ff_c23a),
                Vec4::ONE,
            ];
            things.push((Skin::Shoal, Shape::Dots(count), th));
        }
        fins.sort_by(|a, b| a.0.total_cmp(&b.0));
        things.extend(fins.into_iter().flat_map(|(_, f)| f));
        // A new prompt feeds the fish.
        let fed = story
            .steps
            .iter()
            .rev()
            .find(|s| s.kind == Kind::Prompt)
            .map_or(9.0, |s| s.on);
        if fed < 5.0 {
            cx.t01(fed, 0.0, 5.0);
        }
        let air = if taste.bubbles { 1.0 } else { 0.0 };
        frame.fx = vec4(run, if fed < 5.0 { fed + 0.001 } else { 0.0 }, air, gold);
        frame.spot = vec4(at.x, room.w * 0.5, room.w * 0.582, 0.0);
        things.push((Skin::Dots, gpu::ALL_DOTS, Thing::default()));
        if taste.rays {
            things.push((Skin::Ray, Shape::Wall, ray(-0.05, 0.42)));
        }
        blobs.truncate(BLOBS);
        for (to, b) in frame.blobs.iter_mut().zip(blobs) {
            *to = b;
        }
        for (to, r) in frame.rings.iter_mut().zip(rings) {
            *to = r;
        }
        (Scene { frame, things }, life)
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn draw_fish(
        &self,
        things: &mut Parts,
        fins: &mut Vec<(f32, Parts)>,
        f: &Fish,
        i: usize,
        build: Build,
        p: &Pose,
        step: Option<&Step>,
        edits: bool,
        t: f32,
        live: f32,
        speed: f32,
        taste: &Taste,
        calls: Option<f32>,
    ) {
        let coat = coat(i, taste);
        let n = 1.7 * (i as f32 + 2.0);
        let sg = if p.yaw.to_radians().cos() > 0.0 {
            1.0
        } else {
            -1.0
        };
        let nib = if edits {
            (t * 6.2 + n).sin().max(0.0) * live
        } else {
            0.0
        };
        let hx = 0.05 * (t * 0.7 + n).sin() * live + sg * nib * 0.055;
        let hy = 0.07 * (t * 1.05 + n).sin() * live;
        // Two quick taps on the glass, twice.
        let tap = calls.map_or(0.0, |on| {
            let k = (on - 0.5).max(0.0) % 1.25;
            let hit = |at: f32| (-((k - at) / 0.09).powi(2)).exp();
            p.face * (hit(0.35) + hit(0.68))
        });
        let body = Mat4::from_translation(p.at + vec3(hx, hy, tap * 0.12))
            * Mat4::from_quat(Quat::from_euler(
                EulerRot::YZX,
                p.yaw.to_radians() + 0.05 * (t * 0.45 + n).sin() * live,
                p.pitch.to_radians() + 0.02 * (t * 0.9).sin() * live,
                (0.03 * (t * 0.6 + n).sin() + p.face * 0.07 * (t * 0.8).sin()) * live,
            ))
            * Mat4::from_scale(vec3(p.sx, p.s, p.s * mix(1.0, 1.12, p.face)));
        let nose = build.len() / 2.0;
        let mut b = Thing::at(body);
        b.s0 = vec4(
            f.phase,
            0.62 + 0.55 * f.speed,
            0.18 * (t * 0.5 + n).sin() * live,
            nose,
        );
        b.s1 = vec4(build.len(), coat.pattern, 0.85 - 0.55 * p.face, 0.0);
        b.c[..5].copy_from_slice(&coat.body);
        let mut fin = b;
        fin.c[3..6].copy_from_slice(&coat.fins);
        fin.c[4].w = coat.solid.1;
        fin.c[5].w = coat.solid.0;
        if let Some([a, c]) = coat.tail {
            fin.s1.w = 1.0;
            (fin.c[0], fin.c[1]) = (a, c);
        }
        things.push((Skin::Body, Shape::Body(build), b));
        let mut mine = vec![(Skin::Fin, Shape::Fins(build), fin)];
        let root = match build {
            Build::Gold => vec3(0.30, -0.10, 0.345),
            Build::Angel => vec3(0.22, -0.06, 0.10),
            Build::Dart => vec3(0.40, -0.04, 0.13),
            Build::Round => vec3(0.24, -0.05, 0.18),
        };
        for (k, side) in [-1.0f32, 1.0].into_iter().enumerate() {
            let fl = (f.phase * 0.9 + if side > 0.0 { 0.5 } else { 0.0 }).sin();
            let mut y = side * mix(0.42, 0.12, p.face) + side * fl * 0.22;
            let mut x = side * (0.60 - 0.28 * fl) * mix(1.0, 0.25, p.face);
            if side < 0.0 {
                x += 0.75 * p.face;
                y -= 0.5 * tap;
            }
            let mut th = fin;
            th.m = body
                * Mat4::from_translation(vec3(root.x, root.y, side * root.z))
                * Mat4::from_quat(Quat::from_euler(EulerRot::YXZ, y, x, 0.0));
            th.s0 = vec4(f.phase, 0.0, 0.0, nose);
            mine.push((Skin::Fin, Shape::Side(build, k), th));
        }
        fins.push((p.at.z, mine));
        let [ex, ey, ez, er] = build.eye();
        let blink = speed > 0.6 && live > 0.0 && (t * 0.23 + n).fract() < 0.012;
        let looks = match step {
            Some(s) if matches!(s.kind, Kind::Edit | Kind::Read) => -0.32,
            Some(s) if matches!(s.kind, Kind::Search | Kind::Web) && s.open() => 0.3,
            _ => 0.03,
        };
        for side in [-1.0f32, 1.0] {
            let mut e = Thing::at(
                body * Mat4::from_translation(vec3(
                    ex + 0.07 * p.face,
                    ey + 0.04 * p.face,
                    side * ez,
                )) * Mat4::from_scale(Vec3::splat(er)),
            );
            e.look = vec4(0.25 + 2.3 * p.face, looks, 0.0, side);
            let open = mix(0.80, 0.42, p.sad) + 0.1 * p.face;
            e.lid = vec4(if blink { -0.9 } else { open }, 0.34 * p.sad, 0.0, 0.0);
            (e.c[0], e.c[1], e.c[2]) = (coat.iris[0], coat.iris[1], coat.lid);
            things.push((Skin::Eye, Shape::Eye, e));
        }
        let [mx, my, _] = build.mouth();
        let talk = if edits {
            0.5 + 0.5 * nib
        } else {
            0.35 + 0.2 * (t * 1.6 + n).sin() * live
        };
        let mut m = Thing::at(
            body * Mat4::from_translation(vec3(mx, my, 0.0))
                * Mat4::from_scale(vec3(
                    1.0,
                    mix(0.62, 1.05, talk) * (1.0 + 0.15 * p.joy),
                    1.0 + 0.25 * p.joy,
                )),
        );
        m.g1 = vec4(0.7, 0.0, 1.0, 0.0);
        m.c[0] = coat.lip;
        things.push((Skin::Grow, Shape::Mouth(build), m));
    }

    /// The window of the small form: it follows the big fish around.
    pub fn follow(&mut self, cx: &mut Cx, rect: Rect, free: f32, room_w: f32, surf: f32) -> Room {
        let p = self.fish.get("").map_or_else(
            || {
                Self::think(
                    &Room {
                        w: room_w,
                        surf,
                        view: [0.0, 1.0, 0.0, 1.0],
                        rect,
                        far: true,
                    },
                    false,
                )[0]
            },
            |f| f.now,
        );
        let face = clamp01((p.s - 1.6) / 1.4);
        let side = p.yaw.to_radians().cos();
        let tall = mix(mix(2.95, 3.5, clamp01((p.s - 1.12) / 0.3)), 3.75, face);
        let aspect = rect.width() / rect.height().max(1.0);
        // The free part must hold the whole fish.
        let tall = tall.max(3.3 * p.sx.min(1.42) * rect.height() / free.max(1.0));
        let tall = tall.min(surf - 0.1);
        let k = rect.height() / tall;
        let x = p.at.x - side * 0.62 * p.sx.min(1.4);
        let x0 = (x - free / 2.0 / k).max(0.05);
        let y0 = (p.at.y - tall * 0.5).clamp(0.62, (surf + 0.44 - tall).max(0.63));
        let [h, x0, y0] =
            [(tall, 0), (x0, 1), (y0, 2)].map(|(v, i)| self.view[i].to(cx, v, 0.12, 0.004));
        Room {
            w: room_w,
            surf,
            view: [x0, x0 + h * aspect, y0, y0 + h],
            rect,
            far: true,
        }
    }
}

/// The first place that is free, starting with the one it has; or the least crowded.
fn pick(tries: &[Pose], b: Build, taken: &[Rect], now: usize, w: f32) -> (Pose, usize) {
    let crowd = |p: &Pose| {
        let r = box_of(p, b);
        let over: f32 = taken
            .iter()
            .map(|t| {
                let i = r.intersect(*t);
                if i.is_positive() { i.area() } else { 0.0 }
            })
            .sum();
        over + 2.0 * ((0.1 - r.left()).max(0.0) + (r.right() - w + 0.1).max(0.0))
    };
    let now = now.min(tries.len() - 1);
    if crowd(&tries[now]) < 0.45 {
        return (tries[now], now);
    }
    let mut best = (f32::MAX, 0);
    for (i, p) in tries.iter().enumerate() {
        // Close to the work is better than alone.
        let c = crowd(p) + i as f32 * 0.12;
        if c < best.0 {
            best = (c, i);
        }
    }
    (tries[best.1], best.1)
}
