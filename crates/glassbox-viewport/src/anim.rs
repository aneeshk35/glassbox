//! Build-out animation timing. The GPU evaluates the same curve per vertex (see `scene.wgsl`);
//! these CPU copies drive repaint decisions, glow sprites and tests.

/// Length of one object's spawn animation.
pub const SPAWN_DURATION_MS: u64 = 380;

/// Fraction of the spawn animation over which the object fades in.
pub const FADE_FRACTION: f32 = 0.35;

/// Linear progress 0..=1 of the spawn animation at `now_ms` for an object spawning at `spawn_ms`.
pub fn spawn_progress(now_ms: u64, spawn_ms: u64) -> f32 {
    if now_ms <= spawn_ms {
        return 0.0;
    }
    let dt = now_ms - spawn_ms;
    if dt >= SPAWN_DURATION_MS {
        1.0
    } else {
        dt as f32 / SPAWN_DURATION_MS as f32
    }
}

/// Ease-out-back: starts fast, overshoots by about 10 % and settles at exactly 1.
pub fn ease_out_back(t: f32) -> f32 {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        1.0
    };
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.0;
    let u = t - 1.0;
    1.0 + C3 * u * u * u + C1 * u * u
}

/// Opacity multiplier during the fade-in part of the animation.
pub fn spawn_fade(t: f32) -> f32 {
    let x = (t / FADE_FRACTION).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// True while an object that spawns at `spawn_ms` is still animating at `now_ms`.
pub fn is_animating(now_ms: u64, spawn_ms: u64) -> bool {
    now_ms < spawn_ms.saturating_add(SPAWN_DURATION_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_bounds() {
        assert_eq!(spawn_progress(0, 1000), 0.0);
        assert_eq!(spawn_progress(1000, 1000), 0.0);
        assert!((spawn_progress(1190, 1000) - 0.5).abs() < 1e-6);
        assert_eq!(spawn_progress(5000, 1000), 1.0);
        assert_eq!(spawn_progress(u64::MAX, 0), 1.0);
    }

    #[test]
    fn ease_shape() {
        assert!(ease_out_back(0.0).abs() < 1e-6);
        assert!((ease_out_back(1.0) - 1.0).abs() < 1e-6);
        // Overshoots somewhere in the second half.
        let peak = (0..=100)
            .map(|i| ease_out_back(i as f32 / 100.0))
            .fold(0.0f32, f32::max);
        assert!(peak > 1.05 && peak < 1.15, "peak {peak}");
        assert_eq!(ease_out_back(f32::NAN), 1.0);
        assert_eq!(ease_out_back(-3.0), 0.0);
    }

    #[test]
    fn fade_and_animating() {
        assert_eq!(spawn_fade(0.0), 0.0);
        assert_eq!(spawn_fade(1.0), 1.0);
        assert_eq!(spawn_fade(FADE_FRACTION), 1.0);
        assert!(is_animating(1000, 900));
        assert!(!is_animating(1280, 900));
        assert!(is_animating(0, u64::MAX));
    }
}
