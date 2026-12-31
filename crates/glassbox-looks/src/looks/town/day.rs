//! The light of the day, from dawn to night.

use super::geo::lin;

/// Sky, sea and light at one time of day. Sky and sea colours are sRGB, light is linear.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Day {
    pub top: [f32; 3],
    pub mid: [f32; 3],
    pub low: [f32; 3],
    pub deep: [f32; 3],
    pub near: [f32; 3],
    pub sun: [f32; 3],
    pub sun_power: f32,
    pub up: [f32; 3],
    pub down: [f32; 3],
    pub fill: f32,
    /// 0 by day, 1 at night.
    pub night: f32,
    /// How far the sun has gone across the sky, 0..=1.
    pub at: f32,
}

/// The start, the evening, a sad end and the night at the end: times for [`Day::at`].
pub const DAWN: f32 = 5.0;
pub const LATE: f32 = 50.0;
pub const DUSK: f32 = 55.5;
pub const NIGHT: f32 = 62.0;

type Row = (f32, [u32; 6], f32, [u32; 2], f32, f32);
const DAY: [Row; 9] = [
    (
        0.0,
        [
            0x6f_9fb4, 0xf0_c3a0, 0xff_d9a8, 0x4b_8f9d, 0x8c_c7bd, 0xff_b878,
        ],
        0.95,
        [0xa9_c6d4, 0x8f_7763],
        0.5,
        0.35,
    ),
    (
        6.0,
        [
            0x86_c4d6, 0xf6_dcb8, 0xff_e7bd, 0x3a_9aa6, 0x8f_d3c4, 0xff_d49c,
        ],
        1.12,
        [0xbc_dbe4, 0x8f_8266],
        0.46,
        0.0,
    ),
    (
        18.0,
        [
            0x5f_bcd8, 0xb9_e2e3, 0xee_f6e2, 0x1f_97a6, 0x7f_d6c6, 0xff_edc8,
        ],
        1.2,
        [0xc4_e2ea, 0x8f_8a6c],
        0.46,
        0.0,
    ),
    (
        34.0,
        [
            0x62_b8d2, 0xc6_e4dc, 0xf9_efcf, 0x20_94a2, 0x7f_d2c0, 0xff_e8ba,
        ],
        1.2,
        [0xc0_dde6, 0x8f_8466],
        0.45,
        0.0,
    ),
    (
        47.0,
        [
            0x6a_a9c0, 0xef_d9ac, 0xff_d992, 0x27_879a, 0x7c_c4b2, 0xff_c67c,
        ],
        1.16,
        [0xb2_cfdc, 0x8a_7556],
        0.44,
        0.05,
    ),
    (
        54.0,
        [
            0x4f_7f9c, 0xe9_b277, 0xff_b25c, 0x24_6b81, 0x6b_a79f, 0xff_9f50,
        ],
        1.02,
        [0x98_b4c8, 0x7a_6049],
        0.46,
        0.3,
    ),
    (
        57.6,
        [
            0x27_486b, 0x9a_7a68, 0xf9_8f45, 0x18_4b64, 0x3f_7f86, 0xff_8a48,
        ],
        0.7,
        [0x7f_9fba, 0x5c_5148],
        0.5,
        0.75,
    ),
    (
        60.0,
        [
            0x10_274a, 0x2b_4d6b, 0xe9_8a4a, 0x0e_3049, 0x23_606e, 0x8f_b0d8,
        ],
        0.42,
        [0x6b_8fbd, 0x3a_4350],
        0.5,
        1.0,
    ),
    (
        70.0,
        [
            0x0c_1f3f, 0x22_4363, 0xc9_733f, 0x0b_2a42, 0x1e_5665, 0x8f_b0d8,
        ],
        0.4,
        [0x64_88b8, 0x36_4050],
        0.48,
        1.0,
    ),
];

fn rgb(hex: u32) -> [f32; 3] {
    let [_, r, g, b] = hex.to_be_bytes();
    [r, g, b].map(|c| f32::from(c) / 255.0)
}

pub fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

fn linear(c: [f32; 3]) -> [f32; 3] {
    c.map(|v| lin((v * 255.0).round().clamp(0.0, 255.0) as u8))
}

impl Day {
    /// The light at `t`: 0 dawn, 24 noon, 55 dusk, 62 night.
    pub fn at(t: f32) -> Day {
        let i = (1..DAY.len() - 1)
            .rev()
            .find(|i| t >= DAY[*i].0)
            .unwrap_or(0);
        let (a, b) = (&DAY[i], &DAY[i + 1]);
        let f = ((t - a.0) / (b.0 - a.0)).clamp(0.0, 1.0);
        let c = |k: usize| mix3(rgb(a.1[k]), rgb(b.1[k]), f);
        let h = |k: usize| linear(mix3(rgb(a.3[k]), rgb(b.3[k]), f));
        let n = |x: f32, y: f32| x + (y - x) * f;
        Day {
            top: c(0),
            mid: c(1),
            low: c(2),
            deep: c(3),
            near: c(4),
            sun: linear(c(5)),
            sun_power: n(a.2, b.2),
            up: h(0),
            down: h(1),
            fill: n(a.4, b.4),
            night: n(a.5, b.5),
            at: (t / 70.0).clamp(0.0, 1.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_go_from_light_to_dark() {
        assert!(Day::at(24.0).night == 0.0 && Day::at(NIGHT).night == 1.0);
        assert!(
            Day::at(-3.0)
                == Day {
                    at: 0.0,
                    ..Day::at(0.0)
                }
        );
        assert!(Day::at(NIGHT).top[0] < Day::at(24.0).top[0]);
    }
}
