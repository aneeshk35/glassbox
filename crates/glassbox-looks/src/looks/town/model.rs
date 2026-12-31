//! The toy town: where everything stands, and its shapes.
//!
//! Coordinates: x to the right on screen, y up, z towards you. Houses stand turned by an eighth,
//! so two of their sides show.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, TAU};

use glam::{Vec2, Vec3, vec2, vec3};

use super::geo::{
    Bin, Mat, Shape, ball, blend, bx, curve, cyl, lathe, loft, place, rbox, shade, slab,
};

/// Height of the ground, of a floor, and of one row of bricks.
pub const GROUND: f32 = 0.62;
pub const FLOOR: f32 = 0.84;
pub const ROW: f32 = FLOOR / 6.0;
/// How houses are turned.
pub const TURN: f32 = -FRAC_PI_4;
/// "Needs you", and nothing else.
pub const NEED: u32 = 0xd9_0f58;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Roof {
    Hip,
    Gable,
    Dome,
    Spire,
}

/// The parts of town. Which files live where: see [`order`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Main,
    Tests,
    Docs,
    East,
    West,
}

/// A place for one file's house.
#[derive(Clone, Copy, Debug)]
pub struct Lot {
    pub at: Vec2,
    pub w: f32,
    pub d: f32,
    pub zone: Zone,
    pub roof: Roof,
    pub wall: u32,
    pub trim: u32,
    pub tile: u32,
    /// Fenced off and waiting while it is free; the others are a bit of wood until needed.
    pub fence: bool,
    /// Where one stands to work on it: a node of [`NODES`].
    pub stand: usize,
}

#[allow(clippy::too_many_arguments)]
const fn lot(
    x: f32,
    z: f32,
    w: f32,
    d: f32,
    zone: Zone,
    roof: Roof,
    wall: u32,
    trim: u32,
    tile: u32,
    fence: bool,
    stand: usize,
) -> Lot {
    Lot {
        at: Vec2::new(x, z),
        w,
        d,
        zone,
        roof,
        wall,
        trim,
        tile,
        fence,
        stand,
    }
}

pub const LOTS: [Lot; 14] = [
    lot(
        -4.7,
        -0.7,
        2.6,
        2.6,
        Zone::Main,
        Roof::Hip,
        0xf2_c879,
        0xff_f3d6,
        0x2f_7f86,
        true,
        1,
    ),
    lot(
        0.0,
        -5.6,
        3.1,
        2.8,
        Zone::Main,
        Roof::Gable,
        0xf3_ead6,
        0xc4_573a,
        0xc4_502f,
        true,
        2,
    ),
    lot(
        4.6,
        -0.2,
        2.3,
        2.3,
        Zone::Main,
        Roof::Dome,
        0x8f_c0a4,
        0xff_f3d6,
        0xd9_9a2b,
        true,
        4,
    ),
    lot(
        4.35,
        -5.9,
        1.9,
        1.8,
        Zone::Main,
        Roof::Spire,
        0xef_e0c4,
        0x2f_7f86,
        0x3b_6f8f,
        false,
        5,
    ),
    lot(
        -4.35,
        -6.0,
        1.9,
        1.8,
        Zone::Main,
        Roof::Gable,
        0xb7_cfd6,
        0xff_f3d6,
        0xb5_5a3a,
        false,
        9,
    ),
    lot(
        4.7,
        7.6,
        2.4,
        2.2,
        Zone::Tests,
        Roof::Gable,
        0xf4_e7cb,
        0x2f_7f86,
        0x2f_7f86,
        true,
        21,
    ),
    lot(
        8.7,
        7.0,
        2.3,
        2.3,
        Zone::Tests,
        Roof::Spire,
        0xe7_935c,
        0xff_f0d2,
        0x35_606f,
        true,
        22,
    ),
    lot(
        7.0,
        10.1,
        1.6,
        1.5,
        Zone::Tests,
        Roof::Hip,
        0xd8_dcb0,
        0xff_f3d6,
        0xc4_502f,
        false,
        23,
    ),
    lot(
        -7.9,
        7.1,
        2.9,
        2.2,
        Zone::Docs,
        Roof::Gable,
        0xf6_efe0,
        0xd9_9a2b,
        0xc4_502f,
        true,
        27,
    ),
    lot(
        -5.0,
        8.6,
        1.6,
        1.6,
        Zone::Docs,
        Roof::Hip,
        0xe9_b98a,
        0xff_f3d6,
        0x5a_7f4f,
        false,
        28,
    ),
    lot(
        11.2,
        -0.5,
        1.9,
        1.9,
        Zone::East,
        Roof::Hip,
        0xf2_c879,
        0xff_f3d6,
        0xb5_5a3a,
        false,
        31,
    ),
    lot(
        13.3,
        1.2,
        1.8,
        1.8,
        Zone::East,
        Roof::Gable,
        0xa9_cbb0,
        0xff_f3d6,
        0x35_606f,
        false,
        32,
    ),
    lot(
        -11.3,
        -0.4,
        1.9,
        1.9,
        Zone::West,
        Roof::Dome,
        0xf3_ead6,
        0xc4_573a,
        0x2f_7f86,
        false,
        35,
    ),
    lot(
        -13.2,
        1.3,
        1.8,
        1.8,
        Zone::West,
        Roof::Spire,
        0xe7_a56c,
        0xff_f0d2,
        0xc4_502f,
        false,
        36,
    ),
];

/// The lots a file may take, best first.
pub fn order(zone: Zone) -> [Zone; 5] {
    match zone {
        Zone::Tests => [Zone::Tests, Zone::East, Zone::West, Zone::Docs, Zone::Main],
        Zone::Docs => [Zone::Docs, Zone::West, Zone::East, Zone::Main, Zone::Tests],
        _ => [Zone::Main, Zone::Docs, Zone::East, Zone::West, Zone::Tests],
    }
}

/// Land in the sea: middle and radii. The last three rise when the town outgrows the first five.
pub const ISLES: [[f32; 4]; 8] = [
    [0.0, -2.6, 8.1, 6.9],
    [6.7, 7.9, 4.5, 4.0],
    [-6.9, 7.8, 4.0, 3.7],
    [-9.6, -5.6, 1.7, 1.6],
    [9.3, -6.2, 2.1, 1.9],
    [12.1, 0.4, 3.1, 2.8],
    [-12.1, 0.6, 3.1, 2.8],
    [-6.3, 15.1, 5.9, 1.8],
];

pub const LIGHTHOUSE: Vec2 = Vec2::new(-9.6, -5.7);
pub const MILL: Vec2 = Vec2::new(9.3, -6.3);
pub const STALL: Vec2 = Vec2::new(1.75, 2.75);

/// Where paths meet.
pub const NODES: [(f32, f32); 40] = [
    (0.0, 0.4), // 0 the square
    (-2.2, 1.0),
    (2.1, -3.3),
    (1.7, -1.4),
    (2.5, 1.2),
    (3.3, -3.9), // 5
    (4.2, -3.1),
    (6.2, -4.1),
    (7.5, -4.6), // 8 the windmill
    (-2.6, -4.4),
    (-1.6, -1.6), // 10
    (-4.2, -3.6),
    (-6.6, -4.4),
    (-7.9, -4.5), // 13 the lighthouse
    (0.0, 4.0),
    (0.0, 8.9),  // 15 the pier, where helpers are waved in
    (0.0, 10.3), // 16 the end of the pier
    (2.6, 2.2),
    (4.2, 3.0),
    (5.5, 5.2),
    (6.6, 6.7), // 20
    (6.55, 8.75),
    (6.95, 7.9),
    (8.7, 10.1),
    (-2.7, 2.4),
    (-3.9, 2.9), // 25
    (-5.4, 5.6),
    (-5.7, 7.05),
    (-6.75, 9.65),
    (7.3, -1.7),
    (7.5, -0.3), // 30
    (10.4, 1.5),
    (11.9, 2.4),
    (-5.7, 1.75),
    (-7.3, 0.4),
    (-10.5, 1.6), // 35
    (-11.8, 2.6),
    (1.5, 1.75), // 37 the stall
    (3.4, 9.1),  // 38 where helpers land: right, left
    (-3.7, 9.0),
];

pub const SQUARE: usize = 0;
pub const AT_MILL: usize = 8;
pub const AT_LIGHT: usize = 13;
pub const AT_WAVE: usize = 15;
pub const AT_PIER: usize = 16;
pub const AT_STALL: usize = 37;
pub const LAND_RIGHT: usize = 38;
pub const LAND_LEFT: usize = 39;
/// Where one stands to look at the terrace: the end of the pier.
pub const AT_TERRACE: usize = AT_PIER;

/// Paths, and whether they are paved.
pub const PATHS: &[(usize, usize, bool)] = &[
    (0, 1, true),
    (0, 3, true),
    (3, 2, true),
    (0, 4, true),
    (3, 6, true),
    (6, 5, false),
    (6, 7, true),
    (7, 8, false),
    (0, 10, true),
    (10, 11, true),
    (11, 9, false),
    (11, 12, true),
    (12, 13, false),
    (0, 14, true),
    (14, 15, false),
    (15, 16, false),
    (0, 17, true),
    (17, 18, true),
    (18, 19, false),
    (19, 20, true),
    (20, 22, true),
    (22, 21, true),
    (21, 23, false),
    (0, 24, true),
    (24, 25, true),
    (25, 26, false),
    (26, 27, true),
    (27, 28, false),
    (7, 29, false),
    (29, 30, false),
    (30, 31, false),
    (31, 32, false),
    (25, 33, false),
    (33, 34, false),
    (34, 35, false),
    (35, 36, false),
    (0, 37, true),
    (38, 21, false),
    (39, 28, false),
    (38, 20, false),
    (39, 27, false),
];

/// The shortest way between two nodes, both included.
pub fn way(from: usize, to: usize) -> Vec<Vec2> {
    let p = |i: usize| vec2(NODES[i].0, NODES[i].1);
    let n = NODES.len();
    let mut cost = vec![f32::MAX; n];
    let mut prev = vec![usize::MAX; n];
    let mut open = vec![true; n];
    if from >= n || to >= n {
        return Vec::new();
    }
    cost[from] = 0.0;
    while let Some(i) = (0..n)
        .filter(|i| open[*i] && cost[*i] < f32::MAX)
        .min_by(|a, b| cost[*a].total_cmp(&cost[*b]))
    {
        open[i] = false;
        for (a, b, _) in PATHS {
            let j = match (*a == i, *b == i) {
                (true, _) => *b,
                (_, true) => *a,
                _ => continue,
            };
            let c = cost[i] + p(i).distance(p(j));
            if c < cost[j] {
                cost[j] = c;
                prev[j] = i;
            }
        }
    }
    let mut out = vec![p(to)];
    let mut i = to;
    while i != from && prev[i] != usize::MAX {
        i = prev[i];
        out.push(p(i));
    }
    out.reverse();
    out
}

/// The node nearest to `at`.
pub fn nearest(at: Vec2) -> usize {
    (0..NODES.len())
        .min_by(|a, b| {
            let d = |i: usize| vec2(NODES[i].0, NODES[i].1).distance_squared(at);
            d(*a).total_cmp(&d(*b))
        })
        .unwrap_or(0)
}

/// Colours of the season.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub turf: [u32; 4],
    pub sand: u32,
    pub cobble: [u32; 4],
    pub fir: [u32; 2],
    pub round: [u32; 2],
    pub bush: [u32; 4],
    /// Every wall and roof goes this far towards `tone`.
    pub tone: (u32, f32),
    pub snow: bool,
    pub candy: bool,
    pub water: ([f32; 3], f32),
}

pub fn palette(id: &str) -> Palette {
    let summer = Palette {
        turf: [0x86_b04f, 0xae_b048, 0x6f_ae78, 0x8f_b562],
        sand: 0xf0_d6a2,
        cobble: [0xd9_c8a4, 0xcd_b88f, 0xbf_ab87, 0xe2_d5b6],
        fir: [0x6a_9c4d, 0x3f_7d63],
        round: [0x7f_ab4c, 0xd7_902f],
        bush: [0x6f_9e55, 0x86_ad58, 0xe8_b84a, 0xf3_e3bd],
        tone: (0, 0.0),
        snow: false,
        candy: false,
        water: ([0.0, 0.0, 0.0], 0.0),
    };
    match id {
        "autumn" => Palette {
            turf: [0xb9_a04a, 0xc2_9340, 0x9c_9a50, 0xad_a050],
            fir: [0x7d_8a42, 0x55_7050],
            round: [0xc8_5a24, 0xe0_9a28],
            bush: [0xc0_702c, 0xd9_9a34, 0xa8_4e28, 0xe6_c060],
            tone: (0xb0_6a30, 0.08),
            water: ([0.16, 0.36, 0.40], 0.22),
            ..summer
        },
        "snow" => Palette {
            turf: [0xf1_f4f4, 0xe9_eef1, 0xee_f3f2, 0xf0_f3f4],
            sand: 0xd8_d6cf,
            cobble: [0xc9_ccd0, 0xba_bec4, 0xad_b0b6, 0xd6_d9dc],
            fir: [0x55_8268, 0x3a_6a5c],
            round: [0xdf_e8ea, 0xcf_dde2],
            bush: [0xf4_f7f8, 0xdf_e8ea, 0xb8_3a2a, 0xf4_f7f8],
            tone: (0xe8_eef2, 0.08),
            snow: true,
            water: ([0.20, 0.42, 0.55], 0.4),
            ..summer
        },
        "candy" => Palette {
            turf: [0xa9_dcc0, 0xf6_e2a0, 0xc9_c2ee, 0xb6_e3d0],
            sand: 0xff_f0dc,
            cobble: [0xff_f6ea, 0xf6_e3c6, 0xd9_d3f2, 0xff_e6b8],
            fir: [0x8f_d3c0, 0xa8_9fe0],
            round: [0xf9_c27e, 0xb7_a8ea],
            bush: [0xff_d98a, 0xb7_a8ea, 0x8f_d3c0, 0xff_f6ea],
            tone: (0xff_f4e4, 0.3),
            candy: true,
            water: ([0.42, 0.70, 0.86], 0.4),
            ..summer
        },
        _ => summer,
    }
}

impl Palette {
    fn toned(&self, c: u32) -> u32 {
        blend(c, self.tone.0, self.tone.1)
    }
    fn wall(&self, l: &Lot, i: usize) -> u32 {
        const SWEET: [u32; 6] = [
            0xff_e2a6, 0xfd_efdc, 0xb6_e6d2, 0xc7_bdf2, 0xa9_d8f0, 0xff_cfa0,
        ];
        if self.candy {
            SWEET[i % 6]
        } else {
            self.toned(l.wall)
        }
    }
    fn trim(&self, l: &Lot) -> u32 {
        if self.candy {
            0xff_fcf4
        } else {
            self.toned(l.trim)
        }
    }
    fn tile(&self, l: &Lot, i: usize) -> u32 {
        const SWEET: [u32; 6] = [
            0x7a_c9c2, 0xf6_a35c, 0xf4_c94e, 0x8f_86dc, 0x6f_b4e6, 0x9b_d07a,
        ];
        if self.candy {
            SWEET[i % 6]
        } else {
            self.toned(l.tile)
        }
    }
}

/// Meshes that are not part of a house on a lot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Model {
    Land,
    East,
    West,
    Terrace,
    Sails,
    Stall,
    Hero,
    HeroArm,
    Peg,
    Boat,
    Pole,
    Flag,
    Cloud,
    Bulb,
    Globe,
    Lantern,
    Paper,
    Brick,
    Mast,
    RowGround,
    RowFloor,
    RowRoof,
    MillGlass,
    Beacon,
}
const MODELS: usize = 24;

/// Parts of the house on a lot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Part {
    Fence,
    Slab,
    Ground,
    FloorA,
    FloorB,
    Roof,
    RowA,
    RowB,
    Jib,
    Grove,
}
const PARTS: usize = 10;

pub fn part(lot: usize, p: Part) -> usize {
    MODELS + lot * PARTS + p as usize
}

/// How tall a lot's roof is.
pub fn roof_height(l: &Lot) -> f32 {
    match l.roof {
        Roof::Hip => 0.1 + 6.0 * 0.24 * 0.86 + 0.4,
        Roof::Spire => 0.1 + 7.0 * 0.27 * 0.86 + 0.4,
        Roof::Gable => (l.d + 0.45) * 0.42 + 0.35,
        Roof::Dome => 1.55,
    }
}

/// Where a crane stands beside a house, and how long its arm is.
pub fn crane_at(l: &Lot) -> (Vec2, f32) {
    let p = vec2(l.w / 2.0 + 0.62, -l.d / 2.0 - 0.25);
    (p, p.length())
}

const POLES: [(&str, [f32; 3]); 7] = [
    ("mill", [8.9, 3.72, -6.1]),
    ("a", [6.7, 3.12, -2.6]),
    ("b", [1.9, 3.12, 0.1]),
    ("c", [-3.0, 3.12, 2.9]),
    ("d", [-4.2, 3.12, 6.0]),
    ("e", [6.2, 3.12, 2.7]),
    ("f", [7.0, 3.12, 6.9]),
];
/// Which poles are joined, and the part of town the wire serves (1: the tests' island).
const WIRES: [(usize, usize, u8); 6] = [
    (0, 1, 0),
    (1, 2, 0),
    (2, 3, 0),
    (3, 4, 2),
    (1, 5, 1),
    (5, 6, 1),
];

/// A bulb on the wire: where, how far along the wire from the windmill, and the part of town.
#[derive(Clone, Copy, Debug)]
pub struct Bulb {
    pub at: Vec3,
    pub along: f32,
    pub zone: u8,
}

pub const LAMPS: [(f32, f32); 10] = [
    (-1.3, 1.9),
    (1.3, 1.9),
    (-3.3, -2.3),
    (3.2, -1.9),
    (-0.86, 4.2),
    (0.86, 8.0),
    (6.9, 6.2),
    (5.9, 10.2),
    (-4.2, 6.5),
    (-6.0, 10.4),
];

fn hang(a: Vec3, b: Vec3, f: f32) -> Vec3 {
    a.lerp(b, f) - Vec3::Y * (4.0 * 0.065 * a.distance(b) * f * (1.0 - f))
}

pub fn bulbs() -> Vec<Bulb> {
    let mut out = Vec::new();
    let mut from = [0.0; POLES.len()];
    for (a, b, zone) in WIRES {
        let (p, q) = (Vec3::from(POLES[a].1), Vec3::from(POLES[b].1));
        let l = p.distance(q);
        let n = (l / 0.62).round() as usize;
        for i in 1..n {
            let f = i as f32 / n as f32;
            out.push(Bulb {
                at: hang(p, q, f) - Vec3::Y * 0.09,
                along: from[a] + l * f,
                zone,
            });
        }
        from[b] = from[a] + l;
    }
    out
}

fn isle(b: &mut Bin, i: usize, seed: f32, rings: &[(f32, f32)], hex: u32) {
    const N: usize = 84;
    let [x, z, rx, rz] = ISLES[i];
    let rings: Vec<Vec<Vec3>> = rings
        .iter()
        .map(|(inset, y)| {
            (0..N)
                .map(|i| {
                    let a = i as f32 / N as f32 * TAU;
                    let w =
                        1.0 + 0.035 * (a * 3.0 + seed).sin() + 0.025 * (a * 5.0 + seed * 2.3).sin();
                    vec3(
                        x + a.cos() * (rx * w - inset),
                        *y,
                        z + a.sin() * (rz * w - inset),
                    )
                })
                .collect()
        })
        .collect();
    b.at(&loft(&rings), hex, 0.0, 0.0, 0.0);
}

const SAND: [(f32, f32); 5] = [
    (-0.1, -0.9),
    (0.0, -0.1),
    (0.1, 0.1),
    (0.32, 0.2),
    (0.9, 0.22),
];
const TURF: [(f32, f32); 5] = [
    (0.62, 0.05),
    (0.6, 0.4),
    (0.66, 0.55),
    (0.82, 0.61),
    (1.3, GROUND),
];

fn bridge(b: &mut Bin, from: (f32, f32), to: (f32, f32), w: f32, arch: f32) {
    let (p, q) = (vec2(from.0, from.1), vec2(to.0, to.1));
    let n = (p.distance(q) / 0.27).round().max(1.0) as usize;
    let ang = (q - p).to_angle();
    let board = rbox(0.23, 0.09, w, 0.03);
    let post = cyl(0.05, 0.06, 0.55, 7);
    for i in 0..=n {
        let f = i as f32 / n as f32;
        let c = p.lerp(q, f);
        let y = GROUND + (f * std::f32::consts::PI).sin() * arch;
        let hex = if i % 3 == 0 { 0xb0_7a48 } else { 0xc0_8a55 };
        b.add(&board, hex, vec3(c.x, y, c.y), vec3(0.0, -ang, 0.0));
        if i % 4 == 1 {
            for s in [-1.0, 1.0] {
                b.at(
                    &post,
                    0x8a_5a35,
                    c.x - ang.sin() * s * w * 0.48,
                    y + 0.2,
                    c.y + ang.cos() * s * w * 0.48,
                );
            }
        }
    }
}

fn tree(b: &mut Bin, p: &Palette, i: usize, (x, z, s): (f32, f32, f32)) {
    let up = |b: &mut Bin, m: &Shape, hex: u32, dx: f32, y: f32, dz: f32, r: f32| {
        b.put(
            m,
            hex,
            Mat::Clay,
            &place(
                vec3(x + dx, GROUND + y, z + dz),
                vec3(0.0, r, 0.0),
                Vec3::splat(s),
            ),
        );
    };
    up(
        b,
        &cyl(0.08, 0.13, 0.7, 8),
        0x8b_5e3c,
        0.0,
        0.3 * s,
        0.0,
        0.0,
    );
    if i.is_multiple_of(3) {
        let hex = p.round[usize::from(i % 2 == 1)];
        up(b, &ball(0.58, 14), hex, 0.0, 1.15 * s, 0.0, 0.0);
        up(b, &ball(0.4, 12), hex, 0.36 * s, 0.95 * s, 0.2 * s, 0.0);
        up(b, &ball(0.36, 12), hex, -0.3 * s, 1.05 * s, 0.25 * s, 0.0);
    } else {
        let hex = p.fir[i % 3 - 1];
        for (k, (r, y)) in [(0.62, 0.9), (0.5, 1.35), (0.34, 1.75)]
            .into_iter()
            .enumerate()
        {
            let skirt = lathe(
                &[
                    (0.0, 0.55),
                    (r * 0.45, 0.22),
                    (r, -0.1),
                    (r * 0.85, -0.2),
                    (0.0, -0.16),
                ],
                14,
            );
            up(b, &skirt, hex, 0.0, y * s, 0.0, i as f32);
            if p.snow {
                let cap = lathe(
                    &[
                        (0.0, 0.58),
                        (r * 0.47, 0.25),
                        (r * (0.78 - 0.1 * k as f32), 0.05),
                        (0.0, 0.1),
                    ],
                    14,
                );
                up(b, &cap, 0xf4_f8fa, 0.0, y * s, 0.0, i as f32);
            }
        }
    }
}

const TREES: [(f32, f32, f32); 17] = [
    (-7.0, -2.4, 1.0),
    (-6.2, -5.9, 1.15),
    (-3.2, -7.7, 1.15),
    (3.0, -7.8, 1.1),
    (6.1, -1.9, 0.9),
    (6.9, 1.0, 0.95),
    (-6.9, 2.2, 0.8),
    (-2.7, -3.4, 0.85),
    (6.0, 2.0, 0.9),
    (3.1, 9.6, 0.8),
    (10.3, 8.6, 0.85),
    (3.3, 5.8, 0.75),
    (-10.1, 8.4, 0.85),
    (-9.0, 9.7, 0.8),
    (-6.3, 10.6, 0.7),
    (10.4, -5.6, 0.7),
    (-3.9, 6.9, 0.7),
];

#[allow(clippy::too_many_lines)]
fn land(b: &mut Bin, p: &Palette) {
    let stone = if p.snow { 0xc4_ccd2 } else { 0xa7_a294 };
    for (i, seed, turf) in [(0, 1.0, 0), (1, 3.0, 1), (2, 5.0, 2)] {
        isle(b, i, seed, &SAND, p.sand);
        isle(b, i, seed, &TURF, p.turf[turf]);
    }
    isle(
        b,
        3,
        2.0,
        &[(-0.1, -0.9), (0.05, 0.2), (0.25, 0.5), (0.5, GROUND)],
        stone,
    );
    isle(b, 4, 4.0, &SAND, p.sand);
    isle(
        b,
        4,
        4.0,
        &[(0.5, 0.05), (0.46, 0.42), (0.55, 0.58), (0.9, GROUND)],
        p.turf[3],
    );

    // Streets of cobbles and the square.
    let cob = cyl(0.17, 0.2, 0.09, 7);
    let mut used: Vec<Vec2> = Vec::new();
    let free = |used: &[Vec2], q: Vec2, r: f32| used.iter().all(|u| u.distance(q) >= r);
    for (a, c, paved) in PATHS {
        if !paved {
            continue;
        }
        let (a, c) = (
            vec2(NODES[*a].0, NODES[*a].1),
            vec2(NODES[*c].0, NODES[*c].1),
        );
        let l = a.distance(c);
        let side = (c - a).perp() / l;
        for k in 0..(l / 0.4).ceil() as usize {
            for o in [-0.42, 0.0, 0.42] {
                let jit = vec2(b.rnd() - 0.5, b.rnd() - 0.5) * 0.1;
                let q = a.lerp(c, k as f32 * 0.4 / l) + side * o + jit;
                if !free(&used, q, 0.31) {
                    continue;
                }
                used.push(q);
                let hex = p.cobble[(b.rnd() * 4.0) as usize % 4];
                let (r, s) = (b.rnd() * 6.0, 0.85 + b.rnd() * 0.3);
                b.put(
                    &cob,
                    hex,
                    Mat::Clay,
                    &place(
                        vec3(q.x, GROUND + 0.02, q.y),
                        vec3(0.0, r, 0.0),
                        Vec3::splat(s),
                    ),
                );
            }
        }
    }
    for k in 0..4 {
        let r = 0.2 + k as f32 * 0.4;
        let n = (r * 15.0).round().max(1.0) as usize;
        for i in 0..n {
            let a = i as f32 / n as f32 * TAU;
            let q = vec2(a.cos() * r, 0.4 + a.sin() * r);
            if free(&used, q, 0.29) {
                used.push(q);
                b.add(
                    &cob,
                    p.cobble[i % 4],
                    vec3(q.x, GROUND + 0.02, q.y),
                    vec3(0.0, a, 0.0),
                );
            }
        }
    }

    // Bridges and the pier.
    bridge(b, (4.0, 2.9), (5.5, 5.2), 1.0, 0.35);
    bridge(b, (-3.9, 2.9), (-5.4, 5.6), 1.0, 0.35);
    bridge(b, (-6.4, -4.3), (-8.4, -4.9), 0.9, 0.22);
    bridge(b, (6.3, -4.2), (8.0, -5.1), 0.9, 0.22);
    bridge(b, (0.0, 3.6), (0.0, 11.1), 1.7, 0.0);
    for z in [5.0, 7.0, 9.0, 11.0] {
        for x in [-0.86, 0.86] {
            b.at(&cyl(0.1, 0.12, 1.6, 8), 0x7d_5131, x, 0.25, z);
        }
    }

    for (i, t) in TREES.iter().enumerate() {
        tree(b, p, i + usize::from(i == 3), *t);
    }
    for i in 0..46 {
        let [x, z, rx, rz] = ISLES[[0, 0, 1, 2][i % 4]];
        let (a, r) = (b.rnd() * TAU, 0.72 + b.rnd() * 0.12);
        let q = vec2(x + a.cos() * rx * r, z + a.sin() * rz * r);
        let s = 0.2 + b.rnd() * 0.12;
        let built = LOTS.iter().any(|l| {
            let d = (q - l.at).abs();
            d.x + d.y < (l.w + l.d) * 0.36 + 0.5
        });
        if (q.x.abs() < 1.4 && q.y > 0.0) || built || !free(&used, q, 0.6) {
            continue;
        }
        b.at(&ball(s, 9), p.bush[i % 4], q.x, GROUND + 0.06, q.y);
    }
    let boulder = rbox(1.5, 1.2, 1.35, 0.45);
    for (x, z, s) in [
        (-10.6, -4.2, 0.5),
        (-8.4, -6.8, 0.42),
        (-10.9, -6.4, 0.34),
        (7.6, 3.4, 0.4),
        (-8.4, 3.4, 0.36),
        (1.9, 11.9, 0.3),
        (-2.3, 8.4, 0.38),
        (-2.0, 9.0, 0.22),
        (2.1, 4.9, 0.3),
        (16.0, -7.5, 0.8),
        (-16.5, -3.0, 0.9),
        (17.5, 6.0, 0.6),
    ] {
        b.put(
            &boulder,
            0xa3_9c8c,
            Mat::Clay,
            &place(vec3(x, 0.05, z), vec3(0.2, x, 0.3), Vec3::splat(s)),
        );
        if p.snow {
            b.put(
                &ball(0.62, 9),
                0xf4_f8fa,
                Mat::Clay,
                &place(vec3(x, 0.05 + 0.42 * s, z), Vec3::ZERO, vec3(s, s * 0.5, s)),
            );
        }
    }
    for (x, z, y) in [
        (0.55, 6.1, 0.0),
        (0.62, 6.75, 0.0),
        (0.55, 6.35, 0.42),
        (-0.55, 9.6, 0.0),
    ] {
        b.add(
            &rbox(0.42, 0.4, 0.42, 0.04),
            0xcf_9a5d,
            vec3(x, GROUND + 0.26 + y, z),
            vec3(0.0, 0.3 + TURN, 0.0),
        );
    }
    b.at(
        &cyl(0.24, 0.24, 0.5, 12),
        0xa8_683a,
        -0.55,
        GROUND + 0.3,
        7.3,
    );
    b.at(
        &cyl(0.255, 0.255, 0.07, 12),
        0x5b_4636,
        -0.55,
        GROUND + 0.42,
        7.3,
    );

    // The fountain.
    b.at(
        &cyl(0.72, 0.8, 0.3, 20),
        0xd9_cfbb,
        -1.75,
        GROUND + 0.15,
        -0.5,
    );
    b.at(
        &cyl(0.58, 0.58, 0.06, 20),
        if p.snow { 0xcf_e6ee } else { 0x5f_b9bd },
        -1.75,
        GROUND + 0.3,
        -0.5,
    );
    b.at(
        &lathe(
            &[
                (0.0, 0.8),
                (0.12, 0.7),
                (0.1, 0.35),
                (0.34, 0.3),
                (0.3, 0.22),
                (0.1, 0.18),
                (0.14, 0.0),
                (0.0, 0.0),
            ],
            18,
        ),
        0xe6_dcc8,
        -1.75,
        GROUND + 0.2,
        -0.5,
    );

    lighthouse(b, p);
    mill(b, p);

    for (x, z) in LAMPS {
        b.at(&cyl(0.045, 0.07, 1.35, 8), 0x35_404a, x, GROUND + 0.68, z);
        b.at(
            &lathe(&[(0.0, 0.2), (0.2, 0.05), (0.16, 0.0), (0.0, 0.0)], 10),
            0x35_404a,
            x,
            GROUND + 1.62,
            z,
        );
    }
    for (_, [x, y, z]) in &POLES[1..] {
        b.at(&cyl(0.05, 0.08, 2.6, 8), 0x8a_5a35, *x, y - 1.25, *z);
        b.at(&rbox(0.5, 0.07, 0.09, 0.02), 0x8a_5a35, *x, *y, *z);
    }
    let line = bx(1.0, 0.028, 0.028);
    for (a, c, _) in WIRES {
        let (p, q) = (Vec3::from(POLES[a].1), Vec3::from(POLES[c].1));
        for i in 0..14 {
            let (s, e) = (
                hang(p, q, i as f32 / 14.0),
                hang(p, q, (i + 1) as f32 / 14.0),
            );
            let d = e - s;
            let m = glam::Mat4::from_scale_rotation_translation(
                vec3(d.length(), 1.0, 1.0),
                glam::Quat::from_rotation_arc(Vec3::X, d.normalize_or(Vec3::X)),
                (s + e) / 2.0,
            );
            b.put(&line, 0x3b_3a38, Mat::Clay, &m);
        }
    }
}

fn lighthouse(b: &mut Bin, p: &Palette) {
    let (x, z) = (LIGHTHOUSE.x, LIGHTHOUSE.y);
    let (white, band) = if p.candy {
        (0xff_fcf4, 0x8f_86dc)
    } else {
        (0xfb_f4e4, 0x2f_7f86)
    };
    b.at(&cyl(1.0, 1.15, 0.3, 24), 0x8d_8878, x, GROUND + 0.1, z);
    for (i, (r0, r1)) in [
        (0.86, 0.78),
        (0.78, 0.7),
        (0.7, 0.62),
        (0.62, 0.55),
        (0.55, 0.49),
    ]
    .into_iter()
    .enumerate()
    {
        b.at(
            &cyl(r1, r0, 0.86, 26),
            if i % 2 == 0 { white } else { band },
            x,
            GROUND + 0.65 + i as f32 * 0.86,
            z,
        );
    }
    b.at(&cyl(0.72, 0.56, 0.18, 26), 0x35_404a, x, GROUND + 4.6, z);
    b.at(&cyl(0.74, 0.74, 0.05, 26), 0xd9_9a2b, x, GROUND + 4.95, z);
    for i in 0..12 {
        let a = i as f32 / 12.0 * TAU;
        b.at(
            &cyl(0.025, 0.025, 0.28, 5),
            0x35_404a,
            x + a.cos() * 0.68,
            GROUND + 4.82,
            z + a.sin() * 0.68,
        );
    }
    let cap = if p.snow { 0xf4_f8fa } else { 0xc4_502f };
    b.at(
        &lathe(
            &[
                (0.0, 0.72),
                (0.05, 0.6),
                (0.24, 0.42),
                (0.46, 0.12),
                (0.5, 0.0),
                (0.0, 0.0),
            ],
            22,
        ),
        cap,
        x,
        GROUND + 5.36,
        z,
    );
    b.at(&ball(0.09, 8), 0xd9_9a2b, x, GROUND + 6.1, z);
    b.at(
        &rbox(0.46, 0.75, 0.12, 0.05),
        0x7d_5131,
        x,
        GROUND + 0.62,
        z + 0.84,
    );
}

/// How the windmill faces.
const MILL_FACE: f32 = -0.3;

/// Where the sails turn, and which way they face.
pub fn sails_at() -> (Vec3, f32) {
    let d = vec2(MILL_FACE.sin(), MILL_FACE.cos());
    (
        vec3(MILL.x + d.x * 1.12, GROUND + 3.3, MILL.y + d.y * 1.12),
        MILL_FACE,
    )
}

fn mill(b: &mut Bin, p: &Palette) {
    let (x, z) = (MILL.x, MILL.y);
    let d = vec2(MILL_FACE.sin(), MILL_FACE.cos());
    let twist = vec3(0.0, 0.2, 0.0);
    b.add(
        &cyl(1.02, 1.22, 0.3, 8),
        0xa3_9c8c,
        vec3(x, GROUND + 0.12, z),
        twist,
    );
    b.add(
        &cyl(0.62, 1.05, 3.1, 10),
        0xf6_ecd4,
        vec3(x, GROUND + 1.7, z),
        twist,
    );
    b.add(
        &cyl(0.9, 0.96, 0.12, 10),
        0xb0_7a48,
        vec3(x, GROUND + 1.5, z),
        twist,
    );
    let cap = if p.snow {
        0xf4_f8fa
    } else if p.candy {
        0xf6_a35c
    } else {
        0xc4_502f
    };
    b.add(
        &lathe(
            &[
                (0.0, 0.85),
                (0.3, 0.72),
                (0.62, 0.3),
                (0.76, 0.0),
                (0.0, 0.0),
            ],
            12,
        ),
        cap,
        vec3(x, GROUND + 3.22, z),
        twist,
    );
    b.put(
        &cyl(0.09, 0.09, 1.0, 8),
        0x7d_5131,
        Mat::Clay,
        &(place(
            vec3(x + d.x * 0.6, GROUND + 3.3, z + d.y * 0.6),
            vec3(0.0, MILL_FACE, 0.0),
            Vec3::ONE,
        ) * place(Vec3::ZERO, vec3(FRAC_PI_2, 0.0, 0.0), Vec3::ONE)),
    );
    b.add(
        &rbox(0.5, 0.85, 0.14, 0.05),
        0x7d_5131,
        vec3(x + d.x * 0.95, GROUND + 0.66, z + d.y * 0.95),
        vec3(0.0, MILL_FACE, 0.0),
    );
}

/// Trees that stand on a lot until it is needed.
fn grove(b: &mut Bin, p: &Palette, i: usize) {
    let l = &LOTS[i];
    let (x, z) = (l.at.x, l.at.y);
    match i {
        3 => tree(b, p, 4, (x + 0.15, z - 0.7, 1.2)),
        4 => tree(b, p, 2, (x - 0.45, z - 0.9, 0.95)),
        7 => tree(b, p, 3, (x, z + 0.1, 0.75)),
        9 => tree(b, p, 6, (x + 0.1, z + 0.5, 0.75)),
        _ => {
            tree(b, p, i, (x - 0.2, z - 0.3, 0.8));
            b.at(
                &ball(0.24, 9),
                p.bush[i % 4],
                x + 0.6,
                GROUND + 0.06,
                z + 0.4,
            );
        }
    }
}

fn roof(b: &mut Bin, p: &Palette, l: &Lot, i: usize) {
    let (w, d) = (l.w + 0.45, l.d + 0.45);
    let (tile, trim, wall) = (p.tile(l, i), p.trim(l), p.wall(l, i));
    let dark = shade(tile, -0.09);
    let white = 0xf4_f8fa;
    match l.roof {
        Roof::Hip | Roof::Spire => {
            let hip = l.roof == Roof::Hip;
            let (n, h, take) = if hip {
                (6, 0.24, 0.82)
            } else {
                (7, 0.27, 0.95)
            };
            for k in 0..n {
                let s = 1.0 - k as f32 / n as f32 * take;
                let y = 0.1 + k as f32 * h * 0.86;
                b.at(
                    &rbox(w * s, h, d * s, 0.06),
                    if k % 2 == 1 { dark } else { tile },
                    0.0,
                    y,
                    0.0,
                );
                if p.snow {
                    b.at(
                        &rbox(w * s - 0.04, 0.08, d * s - 0.04, 0.04),
                        white,
                        0.0,
                        y + h / 2.0,
                        0.0,
                    );
                }
            }
            let top = 0.1 + n as f32 * h * 0.86;
            if hip {
                b.at(&rbox(0.5, 0.3, 0.5, 0.05), trim, 0.0, top, 0.0);
                b.at(&ball(0.17, 12), 0xd9_9a2b, 0.0, top + 0.28, 0.0);
            } else {
                b.at(&cyl(0.03, 0.03, 0.6, 6), 0x35_404a, 0.0, top + 0.2, 0.0);
                b.at(&ball(0.1, 10), 0xd9_9a2b, 0.0, top + 0.5, 0.0);
            }
        }
        Roof::Gable => {
            let h = d * 0.42;
            let slope = (d / 2.0).hypot(h);
            let ang = h.atan2(d / 2.0);
            let gable = [
                vec2(-l.d / 2.0, 0.0),
                vec2(l.d / 2.0, 0.0),
                vec2(0.0, h * 0.93),
            ];
            b.add(
                &slab(&gable, -(l.w - 0.06) / 2.0, (l.w - 0.06) / 2.0),
                wall,
                Vec3::ZERO,
                vec3(0.0, FRAC_PI_2, 0.0),
            );
            let n = 6;
            for s in [-1.0, 1.0] {
                for k in 0..n {
                    let f = (k as f32 + 0.5) / n as f32;
                    let hex = match (p.snow && k < 4, k % 2 == 1) {
                        (true, _) => white,
                        (_, true) => dark,
                        _ => tile,
                    };
                    b.add(
                        &rbox(w, 0.1, slope / n as f32 + 0.1, 0.035),
                        hex,
                        vec3(0.0, h * (1.0 - f) + 0.05, s * d / 2.0 * f),
                        vec3(s * (ang + 0.1), 0.0, 0.0),
                    );
                }
            }
            b.at(
                &rbox(w + 0.06, 0.13, 0.2, 0.05),
                if p.snow { white } else { trim },
                0.0,
                h + 0.08,
                0.0,
            );
            b.at(
                &rbox(0.32, 0.8, 0.32, 0.04),
                0xb5_674a,
                -l.w * 0.28,
                h * 0.85,
                -l.d * 0.2,
            );
            b.at(
                &rbox(0.42, 0.1, 0.42, 0.03),
                0xe9_dcc0,
                -l.w * 0.28,
                h * 0.85 + 0.42,
                -l.d * 0.2,
            );
            // A clock on the side wall.
            b.add(
                &cyl(0.2, 0.2, 0.08, 18),
                0xff_f6e2,
                vec3(l.w / 2.0 + 0.01, h * 0.42, 0.0),
                vec3(0.0, 0.0, FRAC_PI_2),
            );
            b.at(
                &bx(0.03, 0.16, 0.03),
                0x35_404a,
                l.w / 2.0 + 0.07,
                h * 0.42 + 0.06,
                0.0,
            );
            b.at(
                &bx(0.03, 0.03, 0.12),
                0x35_404a,
                l.w / 2.0 + 0.07,
                h * 0.42,
                -0.05,
            );
        }
        Roof::Dome => {
            let s = l.w / 2.3;
            b.at(&rbox(w - 0.1, 0.16, d - 0.1, 0.06), trim, 0.0, 0.06, 0.0);
            let dome = lathe(
                &[
                    (0.0, 1.15),
                    (0.35 * s, 1.08),
                    (0.75 * s, 0.82),
                    (s, 0.42),
                    (1.05 * s, 0.12),
                    (0.0, 0.12),
                ],
                26,
            );
            b.at(&dome, tile, 0.0, 0.0, 0.0);
            if p.snow {
                b.at(
                    &lathe(
                        &[
                            (0.0, 1.2),
                            (0.36 * s, 1.13),
                            (0.72 * s, 0.9),
                            (0.8 * s, 0.76),
                            (0.0, 0.8),
                        ],
                        26,
                    ),
                    white,
                    0.0,
                    0.0,
                    0.0,
                );
            }
            for k in 0..8 {
                let a = k as f32 / 8.0 * TAU;
                b.put(
                    &rbox(0.06, 0.06, 0.9, 0.02),
                    dark,
                    Mat::Clay,
                    &(place(
                        vec3(a.sin() * 0.62 * s, 0.86, a.cos() * 0.62 * s),
                        vec3(0.0, a, 0.0),
                        Vec3::ONE,
                    ) * place(Vec3::ZERO, vec3(0.75, 0.0, 0.0), Vec3::ONE)),
                );
            }
            b.at(&cyl(0.16, 0.2, 0.26, 12), trim, 0.0, 1.22, 0.0);
            b.at(&ball(0.17, 12), 0xd9_9a2b, 0.0, 1.42, 0.0);
        }
    }
}

/// One floor of a house. `ground` has the door and is a little taller.
fn floor(b: &mut Bin, p: &Palette, l: &Lot, li: usize, i: usize, ground: bool) {
    let (trim, tile) = (p.trim(l), p.tile(l, li));
    let wall = shade(p.wall(l, li), if i % 2 == 1 { 0.05 } else { -0.02 });
    let h = if ground { 1.0 } else { FLOOR };
    b.at(&rbox(l.w, h - 0.02, l.d, 0.07), wall, 0.0, h / 2.0, 0.0);
    b.at(
        &rbox(l.w + 0.14, 0.1, l.d + 0.14, 0.04),
        trim,
        0.0,
        h - 0.04,
        0.0,
    );
    let front = if l.w > 2.7 { 3 } else { 2 };
    for side in [false, true] {
        let (len, n) = if side { (l.d, 2) } else { (l.w, front) };
        for k in 0..n {
            let o = (k as f32 + 0.5) / n as f32 * len - len / 2.0;
            let y = if ground { 0.52 } else { h * 0.47 };
            let mut put = |s: &Shape, hex: u32, m: Mat, out: f32, dx: f32, dy: f32| {
                let at = if side {
                    place(
                        vec3(l.w / 2.0 + out, y + dy, o - dx),
                        vec3(0.0, FRAC_PI_2, 0.0),
                        Vec3::ONE,
                    )
                } else {
                    place(vec3(o + dx, y + dy, l.d / 2.0 + out), Vec3::ZERO, Vec3::ONE)
                };
                b.put(s, hex, m, &at);
            };
            if ground && !side && k == usize::from(n == 3) {
                put(
                    &rbox(0.62, 0.86, 0.1, 0.04),
                    trim,
                    Mat::Clay,
                    0.02,
                    0.0,
                    -0.08,
                );
                put(
                    &rbox(0.46, 0.74, 0.12, 0.04),
                    tile,
                    Mat::Clay,
                    0.04,
                    0.0,
                    -0.12,
                );
                put(&ball(0.04, 6), 0xff_d36b, Mat::Clay, 0.12, 0.14, -0.1);
                continue;
            }
            put(
                &rbox(0.52, 0.56, 0.08, 0.03),
                trim,
                Mat::Clay,
                0.015,
                0.0,
                0.0,
            );
            put(
                &rbox(0.6, 0.07, 0.16, 0.02),
                trim,
                Mat::Clay,
                0.05,
                0.0,
                -0.3,
            );
            put(&bx(0.37, 0.41, 0.1), 0xff_ffff, Mat::Glass, 0.025, 0.0, 0.0);
            put(&bx(0.035, 0.41, 0.02), trim, Mat::Clay, 0.085, 0.0, 0.0);
            put(&bx(0.37, 0.035, 0.02), trim, Mat::Clay, 0.085, 0.0, 0.03);
            if ground || (i + k + usize::from(side)).is_multiple_of(3) {
                put(
                    &rbox(0.52, 0.11, 0.13, 0.03),
                    0xa8_683a,
                    Mat::Clay,
                    0.1,
                    0.0,
                    -0.33,
                );
                for q in [-0.16, 0.0, 0.16] {
                    let hex = if p.snow {
                        0xf4_f8fa
                    } else if q == 0.0 {
                        0xf0_b13c
                    } else {
                        0x6f_9e55
                    };
                    put(&ball(0.07, 7), hex, Mat::Clay, 0.12, q, -0.25);
                }
            }
        }
    }
}

/// The bricks of one row round a house, in the order they are laid: place, and size along x and z.
pub fn ring(l: &Lot) -> Vec<(Vec2, Vec2)> {
    const LONG: f32 = 0.46;
    const WIDE: f32 = 0.2;
    let nx = (l.w / LONG).round().max(1.0) as usize;
    let nz = ((l.d - 2.0 * WIDE) / LONG).round().max(1.0) as usize;
    let along_x = |k: usize| (k as f32 + 0.5) / nx as f32 * l.w - l.w / 2.0;
    let along_z = |k: usize| (k as f32 + 0.5) / nz as f32 * (l.d - 2.0 * WIDE) - l.d / 2.0 + WIDE;
    let sx = vec2(l.w / nx as f32 * 0.95, WIDE);
    let sz = vec2(WIDE, (l.d - 2.0 * WIDE) / nz as f32 * 0.95);
    let mut out = Vec::new();
    out.extend((0..nx).map(|k| (vec2(along_x(k), l.d / 2.0 - WIDE / 2.0), sx)));
    out.extend(
        (0..nz)
            .rev()
            .map(|k| (vec2(l.w / 2.0 - WIDE / 2.0, along_z(k)), sz)),
    );
    out.extend(
        (0..nx)
            .rev()
            .map(|k| (vec2(along_x(k), -l.d / 2.0 + WIDE / 2.0), sx)),
    );
    out.extend((0..nz).map(|k| (vec2(-l.w / 2.0 + WIDE / 2.0, along_z(k)), sz)));
    out
}

/// The colour of brick `i` on a lot.
pub fn brick(p: &Palette, li: usize, i: usize) -> u32 {
    shade(
        p.wall(&LOTS[li], li),
        -0.05 - crate::kit::hash01((i * 31 + li) as u32) * 0.14,
    )
}

fn lot_parts(b: &mut Bin, p: &Palette, li: usize) {
    let l = &LOTS[li];
    let (w, d) = (l.w, l.d);
    // Fence.
    b.at(
        &rbox(w + 0.75, 0.1, d + 0.75, 0.05),
        if p.snow { 0xdd_dcd4 } else { 0xc9_a878 },
        0.0,
        0.02,
        0.0,
    );
    for x in [-1.0, 1.0] {
        for z in [-1.0, 1.0] {
            b.at(
                &cyl(0.04, 0.05, 0.5, 6),
                0xf6_ecd4,
                x * (w / 2.0 + 0.24),
                0.25,
                z * (d / 2.0 + 0.24),
            );
        }
    }
    for s in [-1.0, 1.0] {
        b.at(
            &bx(w + 0.48, 0.02, 0.02),
            0xff_f6e2,
            0.0,
            0.4,
            s * (d / 2.0 + 0.24),
        );
        b.at(
            &bx(0.02, 0.02, d + 0.48),
            0xff_f6e2,
            s * (w / 2.0 + 0.24),
            0.4,
            0.0,
        );
    }
    b.mesh();
    b.at(
        &rbox(w + 0.4, 0.18, d + 0.4, 0.05),
        if p.snow { 0xe6_e9ea } else { 0xd9_cfbb },
        0.0,
        0.08,
        0.0,
    );
    b.mesh();
    floor(b, p, l, li, 0, true);
    b.mesh();
    floor(b, p, l, li, 1, false);
    b.mesh();
    floor(b, p, l, li, 2, false);
    b.mesh();
    roof(b, p, l, li);
    b.mesh();
    let bricks = ring(l);
    for r in 0..2 {
        for (k, (at, size)) in bricks.iter().enumerate() {
            let hex = brick(p, li, k + r * 40);
            b.at(
                &rbox(size.x, ROW * 0.93, size.y, 0.03),
                hex,
                at.x,
                ROW / 2.0,
                at.y,
            );
        }
        b.mesh();
    }
    // The arm of its crane.
    let (at, j) = crane_at(l);
    let y = 0xe2_a32f;
    let turn = vec3(0.0, (-at.y).atan2(at.x), 0.0);
    let base = place(Vec3::ZERO, turn, Vec3::ONE);
    let mut arm = |s: &Shape, hex: u32, p: Vec3, r: Vec3| {
        b.put(s, hex, Mat::Clay, &(base * place(p, r, Vec3::ONE)));
    };
    arm(
        &rbox(j + 1.5, 0.11, 0.16, 0.03),
        y,
        vec3(-(j - 0.5) / 2.0 + 0.2, 0.1, 0.0),
        Vec3::ZERO,
    );
    arm(
        &rbox(0.5, 0.42, 0.42, 0.05),
        0x8d_8878,
        vec3(1.05, -0.08, 0.0),
        Vec3::ZERO,
    );
    arm(&cyl(0.05, 0.1, 0.8, 6), y, vec3(0.0, 0.45, 0.0), Vec3::ZERO);
    arm(
        &bx(j + 0.3, 0.03, 0.03),
        0x35_404a,
        vec3(-j / 2.0, 0.45, 0.0),
        vec3(0.0, 0.0, 0.84 / (j + 0.8)),
    );
    arm(
        &rbox(0.36, 0.36, 0.36, 0.05),
        0xff_f6e2,
        vec3(0.0, -0.2, 0.26),
        Vec3::ZERO,
    );
    b.mesh();
    grove(b, p, li);
    b.mesh();
}

fn peg(b: &mut Bin, coat: u32, dark: u32, m: Mat) {
    let up = |b: &mut Bin, s: &Shape, hex: u32, m: Mat, p: Vec3, r: Vec3, k: Vec3| {
        b.put(s, hex, m, &place(p, r, k));
    };
    let one = Vec3::ONE;
    up(
        b,
        &lathe(
            &[
                (0.0, 1.02),
                (0.17, 1.0),
                (0.24, 0.86),
                (0.33, 0.5),
                (0.42, 0.1),
                (0.4, 0.0),
                (0.0, 0.0),
            ],
            18,
        ),
        coat,
        m,
        Vec3::ZERO,
        Vec3::ZERO,
        one,
    );
    up(
        b,
        &lathe(&[(0.415, 0.16), (0.43, 0.1), (0.415, 0.02), (0.0, 0.0)], 18),
        dark,
        m,
        Vec3::ZERO,
        Vec3::ZERO,
        one,
    );
    b.at(&ball(0.31, 16), 0xf3_cfa2, 0.0, 1.24, 0.0);
    for s in [-1.0, 1.0] {
        b.at(&ball(0.04, 7), 0x2b_2420, s * 0.11, 1.26, 0.285);
        b.at(&ball(0.05, 7), 0xe9_9a74, s * 0.19, 1.17, 0.24);
    }
    for y in [0.3, 0.52, 0.74] {
        b.at(&ball(0.04, 6), 0xff_f3d6, 0.0, y, 0.38 - (y - 0.3) * 0.3);
    }
    if m == Mat::Clay {
        let tilt = vec3(-0.3, 0.0, 0.0);
        b.add(
            &lathe(
                &[
                    (0.0, 0.3),
                    (0.2, 0.25),
                    (0.31, 0.08),
                    (0.33, 0.0),
                    (0.41, -0.02),
                    (0.41, -0.06),
                    (0.0, -0.05),
                ],
                18,
            ),
            dark,
            vec3(0.0, 1.44, -0.05),
            tilt,
        );
        b.add(
            &lathe(&[(0.335, 0.07), (0.35, 0.03), (0.335, 0.0), (0.3, 0.0)], 18),
            0xff_f3d6,
            vec3(0.0, 1.44, -0.05),
            tilt,
        );
        b.add(
            &rbox(0.72, 0.17, 0.72, 0.08),
            0xd8_472a,
            vec3(0.0, 0.98, 0.0),
            vec3(0.0, 0.78, 0.0),
        );
    } else {
        up(
            b,
            &ball(0.33, 14),
            dark,
            m,
            vec3(0.0, 1.33, -0.05),
            Vec3::ZERO,
            vec3(1.0, 0.8, 1.0),
        );
        b.at(&ball(0.12, 9), 0xff_f6e2, 0.0, 1.63, -0.05);
        b.at(&ball(0.11, 8), 0xf3_cfa2, 0.36, 0.62, 0.12);
    }
    b.at(&ball(0.11, 8), 0xf3_cfa2, -0.36, 0.62, 0.12);
}

/// The pole the builder carries, held at the origin; its lamp hangs at [`LAMP_HAND`].
fn arm(b: &mut Bin) {
    b.at(&cyl(0.035, 0.04, 2.0, 8), 0x7d_5131, 0.0, 0.5, 0.0);
    b.at(&ball(0.11, 8), 0xf3_cfa2, 0.0, 0.02, 0.0);
    b.at(&bx(0.5, 0.05, 0.05), 0x7d_5131, 0.2, 1.46, 0.0);
    b.at(&cyl(0.15, 0.15, 0.05, 8), 0x35_404a, 0.42, 0.98, 0.0);
    b.at(
        &lathe(&[(0.0, 0.16), (0.18, 0.0), (0.0, 0.0)], 8),
        0x35_404a,
        0.42,
        1.27,
        0.0,
    );
    b.at(&cyl(0.012, 0.012, 0.2, 4), 0x35_404a, 0.42, 1.4, 0.0);
    b.put(
        &cyl(0.12, 0.12, 0.26, 10),
        0xff_e08a,
        Mat::Bulb,
        &place(LAMP_HAND, Vec3::ZERO, Vec3::ONE),
    );
}
pub const LAMP_HAND: Vec3 = Vec3::new(0.42, 1.13, 0.0);

fn boat(b: &mut Bin) {
    let mut hull = vec![vec2(-1.05, -0.36)];
    curve(&mut hull, vec2(0.5, -0.52), vec2(1.25, 0.0), 12);
    curve(&mut hull, vec2(0.5, 0.52), vec2(-1.05, 0.36), 12);
    let at =
        |k: f32, y: f32| -> Vec<Vec3> { hull.iter().map(|p| vec3(p.x * k, y, p.y * k)).collect() };
    b.put(
        &loft(&[
            at(0.72, -0.12),
            at(0.95, 0.02),
            at(1.05, 0.2),
            at(1.06, 0.42),
            at(0.98, 0.43),
        ]),
        0xff_ffff,
        Mat::Coat,
        &place(Vec3::ZERO, Vec3::ZERO, Vec3::ONE),
    );
    b.at(
        &loft(&[at(1.06, 0.41), at(1.1, 0.45), at(1.08, 0.5), at(0.92, 0.51)]),
        0xff_f3d6,
        0.0,
        0.0,
        0.0,
    );
    b.at(&rbox(1.5, 0.04, 0.5, 0.02), 0xb0_7a48, -0.1, 0.52, 0.0);
    b.at(&cyl(0.045, 0.06, 2.4, 8), 0x7d_5131, 0.35, 1.6, 0.0);
    let mut big = vec![vec2(0.0, 0.0)];
    curve(&mut big, vec2(-0.75, 0.16), vec2(-1.25, 0.06), 6);
    curve(&mut big, vec2(-0.55, 0.9), vec2(0.0, 1.9), 10);
    b.at(&slab(&big, 0.0, 0.04), 0xff_f6e2, 0.28, 0.82, -0.02);
    let mut small = vec![vec2(0.0, 0.0), vec2(0.75, 0.05)];
    curve(&mut small, vec2(0.25, 0.7), vec2(0.0, 1.6), 8);
    b.at(&slab(&small, 0.0, 0.03), 0xf4_cf72, 0.42, 0.8, -0.015);
}

fn sails(b: &mut Bin) {
    for i in 0..4 {
        let a = i as f32 * FRAC_PI_2;
        let r = |x: f32, y: f32| Vec2::from_angle(a).rotate(vec2(x, y));
        let mut put = |s: &Shape, hex: u32, x: f32, y: f32, z: f32| {
            let p = r(x, y);
            b.add(s, hex, p.extend(z), vec3(0.0, 0.0, a));
        };
        put(&rbox(0.09, 2.1, 0.08, 0.03), 0x7d_5131, 0.0, 1.05, 0.0);
        put(&rbox(0.42, 1.5, 0.05, 0.02), 0xff_f6e2, 0.24, 1.25, -0.02);
        for k in 0..5 {
            put(
                &bx(0.46, 0.04, 0.08),
                0xa8_683a,
                0.24,
                0.62 + k as f32 * 0.32,
                0.0,
            );
        }
    }
    b.add(
        &cyl(0.16, 0.16, 0.2, 12),
        0xd9_9a2b,
        vec3(0.0, 0.0, 0.05),
        vec3(FRAC_PI_2, 0.0, 0.0),
    );
}

/// The stall where other tools are used: a striped roof over a bench.
fn stall(b: &mut Bin, p: &Palette) {
    let t = |x: f32, y: f32, z: f32| vec3(x, y, z);
    b.at(&rbox(1.35, 0.55, 0.6, 0.05), 0xb0_7a48, 0.0, 0.28, 0.1);
    b.at(&rbox(1.5, 0.08, 0.75, 0.03), 0xe9_dcc0, 0.0, 0.58, 0.1);
    for (x, z) in [(-0.68, 0.42), (0.68, 0.42), (-0.68, -0.4), (0.68, -0.4)] {
        b.at(&cyl(0.04, 0.045, 1.6, 7), 0x7d_5131, x, 0.8, z);
    }
    for i in 0..6 {
        let x = (i as f32 - 2.5) * 0.29;
        let hex = match (i % 2 == 0, p.snow) {
            (_, true) => 0xf4_f8fa,
            (true, _) => 0x3f_8f8a,
            _ => 0xff_f6e2,
        };
        b.add(
            &rbox(0.29, 0.07, 1.25, 0.03),
            hex,
            t(x, 1.68, 0.05),
            vec3(0.32, 0.0, 0.0),
        );
    }
    // A hammer, a pot and a cog on the bench.
    b.add(
        &cyl(0.03, 0.03, 0.42, 6),
        0x7d_5131,
        t(-0.4, 0.66, 0.2),
        vec3(0.0, 0.5, FRAC_PI_2),
    );
    b.at(&rbox(0.12, 0.1, 0.24, 0.02), 0x6f_7a82, -0.57, 0.67, 0.1);
    b.at(&cyl(0.13, 0.1, 0.2, 12), 0xd9_9a2b, 0.05, 0.72, 0.15);
    b.add(
        &cyl(0.15, 0.15, 0.06, 12),
        0x6f_7a82,
        t(0.42, 0.75, 0.15),
        vec3(FRAC_PI_2, 0.0, 0.3),
    );
}

/// The narrow houses that share the files that have no lot of their own.
fn terrace(b: &mut Bin, p: &Palette) {
    let (w, d) = (1.42, 1.5);
    let trim = 0xff_f3d6;
    let glass = |b: &mut Bin, x: f32, y: f32| {
        b.at(&rbox(0.42, 0.5, 0.08, 0.03), trim, x, y, d / 2.0 + 0.015);
        b.put(
            &bx(0.3, 0.37, 0.1),
            0xff_ffff,
            Mat::Glass,
            &place(vec3(x, y, d / 2.0 + 0.02), Vec3::ZERO, Vec3::ONE),
        );
        b.at(&bx(0.03, 0.37, 0.02), trim, x, y, d / 2.0 + 0.08);
        b.at(&bx(0.3, 0.03, 0.02), trim, x, y + 0.03, d / 2.0 + 0.08);
    };
    b.put(
        &rbox(w, 0.9, d, 0.04),
        0xff_ffff,
        Mat::Coat,
        &place(vec3(0.0, 0.45, 0.0), Vec3::ZERO, Vec3::ONE),
    );
    b.at(&rbox(w + 0.02, 0.08, d + 0.1, 0.03), trim, 0.0, 0.88, 0.0);
    b.at(
        &rbox(0.44, 0.68, 0.1, 0.04),
        0x7d_5131,
        -0.32,
        0.36,
        d / 2.0 + 0.02,
    );
    b.at(&ball(0.035, 6), 0xff_d36b, -0.18, 0.36, d / 2.0 + 0.09);
    glass(b, 0.32, 0.48);
    b.mesh();
    b.put(
        &rbox(w, 0.7, d, 0.04),
        0xff_ffff,
        Mat::Coat,
        &place(vec3(0.0, 0.35, 0.0), Vec3::ZERO, Vec3::ONE),
    );
    b.at(&rbox(w + 0.02, 0.07, d + 0.08, 0.03), trim, 0.0, 0.68, 0.0);
    glass(b, -0.32, 0.36);
    glass(b, 0.32, 0.36);
    b.mesh();
    let h = 0.72;
    let gable = [vec2(-w / 2.0, 0.0), vec2(w / 2.0, 0.0), vec2(0.0, h)];
    b.put(
        &slab(&gable, -d / 2.0 + 0.02, d / 2.0 - 0.02),
        0xff_ffff,
        Mat::Coat,
        &place(Vec3::ZERO, Vec3::ZERO, Vec3::ONE),
    );
    let (slope, ang) = ((w / 2.0).hypot(h), h.atan2(w / 2.0));
    for s in [-1.0, 1.0] {
        for k in 0..4 {
            let f = (k as f32 + 0.5) / 4.0;
            let hex = match (p.snow && k < 3, k % 2 == 0) {
                (true, _) => 0xf4_f8fa,
                (_, true) => {
                    if p.candy {
                        0xf6_a35c
                    } else {
                        0xc4_502f
                    }
                }
                _ => {
                    if p.candy {
                        0xee_9850
                    } else {
                        0xb3_4628
                    }
                }
            };
            b.add(
                &rbox(slope / 4.0 + 0.08, 0.09, d + 0.2, 0.03),
                hex,
                vec3(s * w / 2.0 * f, h * (1.0 - f) + 0.04, 0.0),
                vec3(0.0, 0.0, -s * (ang + 0.08)),
            );
        }
    }
    b.put(
        &cyl(0.13, 0.13, 0.08, 14),
        0xff_f6e2,
        Mat::Clay,
        &place(
            vec3(0.0, h * 0.4, d / 2.0),
            vec3(FRAC_PI_2, 0.0, 0.0),
            Vec3::ONE,
        ),
    );
    b.at(&rbox(0.2, 0.55, 0.2, 0.03), 0xb5_674a, 0.38, 0.72, -0.3);
    b.mesh();
}

/// Builds every mesh. The order is that of [`Model`], then [`Part`] for each lot.
pub fn build(p: &Palette) -> Bin {
    let mut b = Bin::default();
    let one = Vec3::ONE;
    land(&mut b, p);
    b.mesh();
    for i in [5, 6, 7] {
        let seed = i as f32 * 1.7;
        isle(&mut b, i, seed, &SAND, p.sand);
        isle(&mut b, i, seed, &TURF, p.turf[(i + 1) % 4]);
        match i {
            5 => {
                bridge(&mut b, NODES[30], (9.6, 0.6), 0.9, 0.3);
                tree(&mut b, p, 1, (13.9, -0.9, 0.85));
                tree(&mut b, p, 6, (10.0, -0.9, 0.7));
            }
            6 => {
                bridge(&mut b, NODES[34], (-9.6, 1.0), 0.9, 0.3);
                tree(&mut b, p, 2, (-13.7, -0.8, 0.9));
                tree(&mut b, p, 4, (-9.9, 0.0, 0.7));
            }
            _ => {
                tree(&mut b, p, 1, (-11.2, 14.9, 0.7));
                tree(&mut b, p, 2, (-1.4, 14.9, 0.75));
            }
        }
        b.mesh();
    }
    sails(&mut b);
    b.mesh();
    stall(&mut b, p);
    b.mesh();
    peg(&mut b, 0xf0_a91e, 0xb8_6f12, Mat::Clay);
    b.mesh();
    arm(&mut b);
    b.mesh();
    peg(&mut b, 0xff_ffff, 0xa8_a8a8, Mat::Coat);
    b.mesh();
    boat(&mut b);
    b.mesh();
    b.at(&cyl(0.075, 0.12, 1.0, 10), 0xff_f6e2, 0.0, 0.5, 0.0);
    b.mesh();
    flag(&mut b);
    b.mesh();
    for (x, y, r) in [
        (-0.95, 0.0, 0.5),
        (-0.35, 0.22, 0.68),
        (0.4, 0.12, 0.6),
        (1.0, -0.02, 0.42),
        (0.1, -0.16, 0.6),
    ] {
        b.put(
            &ball(r, 20),
            0xff_faf0,
            Mat::Clay,
            &place(vec3(x, y, 0.0), Vec3::ZERO, vec3(1.0, 0.8, 1.0)),
        );
    }
    b.mesh();
    let unlit = |b: &mut Bin, s: &Shape| {
        b.put(s, 0xff_ffff, Mat::Bulb, &place(Vec3::ZERO, Vec3::ZERO, one));
        b.mesh();
    };
    unlit(&mut b, &ball(0.085, 7));
    unlit(&mut b, &ball(0.14, 10));
    unlit(&mut b, &cyl(0.34, 0.36, 0.56, 16));
    unlit(
        &mut b,
        &lathe(
            &[
                (0.0, 0.24),
                (0.15, 0.22),
                (0.2, 0.05),
                (0.14, -0.2),
                (0.0, -0.2),
            ],
            12,
        ),
    );
    b.put(
        &rbox(1.0, 1.0, 1.0, 0.12),
        0xff_ffff,
        Mat::Coat,
        &place(Vec3::ZERO, Vec3::ZERO, one),
    );
    b.mesh();
    mast(&mut b);
    b.mesh();
    terrace(&mut b, p);
    // The windmill's windows.
    let d = vec2(MILL_FACE.sin(), MILL_FACE.cos());
    for y in [1.95, 2.6] {
        let out = 1.08 - y * 0.128;
        let at = place(
            vec3(MILL.x + d.x * out, GROUND + y, MILL.y + d.y * out),
            vec3(0.0, MILL_FACE, 0.0),
            one,
        ) * place(Vec3::ZERO, vec3(-0.13, 0.0, 0.0), one);
        b.put(&rbox(0.28, 0.36, 0.1, 0.04), 0xff_ffff, Mat::Glass, &at);
    }
    b.mesh();
    unlit(&mut b, &ball(0.27, 14));
    debug_assert_eq!(b.spans.len(), MODELS);
    for i in 0..LOTS.len() {
        lot_parts(&mut b, p, i);
    }
    debug_assert_eq!(b.spans.len(), MODELS + LOTS.len() * PARTS);
    b
}

/// A yellow lattice mast, its top at the origin.
fn mast(b: &mut Bin) {
    let y = 0xe2_a32f;
    const TALL: f32 = 13.0;
    for (x, z) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        b.at(&bx(0.06, TALL, 0.06), y, x * 0.15, -TALL / 2.0, z * 0.15);
    }
    for i in 0..28 {
        let r = if i % 2 == 1 { 0.75 } else { -0.75 };
        b.add(
            &bx(0.34, 0.045, 0.045),
            y,
            vec3(0.0, i as f32 * -0.45, 0.15),
            vec3(0.0, 0.0, r),
        );
        b.add(
            &bx(0.045, 0.045, 0.34),
            y,
            vec3(0.15, i as f32 * -0.45, 0.0),
            vec3(r, 0.0, 0.0),
        );
    }
}

/// The size of the flag.
pub const FLAG: Vec2 = Vec2::new(5.4, 3.5);

fn flag(b: &mut Bin) {
    let (nx, ny) = (24, 6);
    let mut s = Bin::default();
    // One thin tile per cell, so the cloth bends.
    for i in 0..nx {
        for j in 0..ny {
            let c = vec3(
                (i as f32 + 0.5) / nx as f32 * FLAG.x,
                (j as f32 + 0.5) / ny as f32 * FLAG.y - FLAG.y / 2.0,
                0.0,
            );
            let (w, h) = (FLAG.x / nx as f32, FLAG.y / ny as f32);
            let quad = slab(
                &[
                    vec2(-w / 2.0, -h / 2.0),
                    vec2(w / 2.0, -h / 2.0),
                    vec2(w / 2.0, h / 2.0),
                    vec2(-w / 2.0, h / 2.0),
                ],
                -0.01,
                0.01,
            );
            s.put(&quad, NEED, Mat::Flag, &place(c, Vec3::ZERO, Vec3::ONE));
        }
    }
    let base = b.verts.len() as u32;
    b.verts.extend(s.verts);
    b.index.extend(s.index.iter().map(|i| i + base));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_place_can_be_walked_to() {
        for (to, node) in NODES.iter().enumerate() {
            let w = way(SQUARE, to);
            assert_eq!(w.first(), Some(&vec2(NODES[0].0, NODES[0].1)));
            assert_eq!(w.last(), Some(&vec2(node.0, node.1)), "{to}");
            assert!(to == SQUARE || w.len() > 1, "{to} cannot be reached");
        }
        assert!(LOTS.iter().all(|l| l.stand < NODES.len()));
    }

    #[test]
    fn every_season_builds() {
        for id in ["summer", "autumn", "snow", "candy"] {
            let b = build(&palette(id));
            assert!(b.verts.len() < 260_000, "{id}: {}", b.verts.len());
            assert!(b.spans.iter().all(|s| s.count > 0));
        }
    }
}
