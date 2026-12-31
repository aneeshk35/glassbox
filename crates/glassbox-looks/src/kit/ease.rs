//! Easings and springs. All take and give 0..=1 (some overshoot).

use crate::host::{Cx, Pace};

/// Fast, then gentle: things arriving.
pub fn out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}
/// Gentle, then fast: things leaving.
pub fn into(t: f32) -> f32 {
    t.clamp(0.0, 1.0).powi(3)
}
/// Gentle at both ends.
pub fn both(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
/// Very fast, then very gentle.
pub fn expo(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t >= 1.0 {
        1.0
    } else {
        1.0 - (-10.0 * t).exp2()
    }
}
/// Goes a little past, then settles.
pub fn back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    1.0 + 2.70158 * t * t * t + 1.70158 * t * t
}
/// Springs past and back a few times.
pub fn spring(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t >= 1.0 {
        return 1.0;
    }
    1.0 - (-6.0 * t).exp() * (t * 14.0).cos()
}
/// Lands and bounces.
pub fn bounce(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let n = 7.5625;
    let d = 2.75;
    if t < 1.0 / d {
        n * t * t
    } else if t < 2.0 / d {
        let t = t - 1.5 / d;
        n * t * t + 0.75
    } else if t < 2.5 / d {
        let t = t - 2.25 / d;
        n * t * t + 0.9375
    } else {
        let t = t - 2.625 / d;
        n * t * t + 0.984_375
    }
}
/// 0 at both ends, 1 in the middle.
pub fn bump(t: f32) -> f32 {
    (t.clamp(0.0, 1.0) * std::f32::consts::PI).sin()
}

/// A number that glides to where it should be (a needle, a camera, a growing building).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Glide {
    v: f32,
    set: bool,
}

impl Glide {
    /// Moves towards `target`, covering half of what is left every `half` seconds, and returns
    /// where it is. Asks for frames while it moves; jumps when the picture jumps. `near` is the
    /// distance that counts as there (choose it so a jump of that size cannot be seen).
    pub fn to(&mut self, cx: &mut Cx, target: f32, half: f32, near: f32) -> f32 {
        if !self.set || cx.jump || cx.still || !self.v.is_finite() {
            self.v = target;
            self.set = true;
            return target;
        }
        let k = 1.0 - (-cx.dt * std::f32::consts::LN_2 / half.max(1.0e-3)).exp();
        self.v += (target - self.v) * k;
        if (target - self.v).abs() <= near {
            self.v = target;
        } else {
            cx.frame(Pace::Full);
        }
        self.v
    }
    pub fn get(&self) -> f32 {
        self.v
    }
    /// Puts it at `v` at once.
    pub fn put(&mut self, v: f32) {
        self.v = v;
        self.set = true;
    }
}
