//! Orbit camera: pose, projection, user input mapping, framing and easing.
//!
//! Conventions: right-handed, Y up. `yaw` rotates around +Y (0 = looking from +Z toward the
//! target), `pitch` is the elevation above the ground plane. Projection is an infinite
//! reversed-Z perspective (near plane at depth 1, infinity at depth 0) for good depth precision
//! from tiny parts to a 100 km city.

use glam::{Mat4, Vec2, Vec3, Vec4};
use glassbox_core::scene::CameraSpec;

/// Vertical field of view (radians); about a 50 mm lens on a 36 mm sensor.
pub const FOV_Y: f32 = 40.0 * std::f32::consts::PI / 180.0;
/// Smallest orbit distance.
pub const MIN_DISTANCE: f32 = 0.05;
/// Largest orbit distance.
pub const MAX_DISTANCE: f32 = 1.0e6;
/// Pitch limit (radians), just short of straight up/down to keep the basis stable.
pub const MAX_PITCH: f32 = 89.0 * std::f32::consts::PI / 180.0;

/// Where the camera is: an orbit around `target`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraPose {
    /// Orbit centre.
    pub target: Vec3,
    /// Distance from target to eye.
    pub distance: f32,
    /// Rotation around +Y, radians.
    pub yaw: f32,
    /// Elevation, radians, clamped to ±[`MAX_PITCH`].
    pub pitch: f32,
}

impl Default for CameraPose {
    /// A Blender-like three-quarter view of the origin.
    fn default() -> Self {
        Self {
            target: Vec3::new(0.0, 0.5, 0.0),
            distance: 12.0,
            yaw: 45f32.to_radians(),
            pitch: 28f32.to_radians(),
        }
    }
}

impl CameraPose {
    /// Returns a copy with every field finite and within limits.
    pub fn sanitized(self) -> Self {
        let fin = |v: f32, d: f32| if v.is_finite() { v } else { d };
        let d = Self::default();
        Self {
            target: if self.target.is_finite() {
                self.target
            } else {
                d.target
            },
            distance: fin(self.distance, d.distance).clamp(MIN_DISTANCE, MAX_DISTANCE),
            yaw: wrap_angle(fin(self.yaw, d.yaw)),
            pitch: fin(self.pitch, d.pitch).clamp(-MAX_PITCH, MAX_PITCH),
        }
    }

    /// Unit vector from the target toward the eye.
    pub fn back(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(cp * sy, sp, cp * cy)
    }

    /// Eye position.
    pub fn eye(&self) -> Vec3 {
        self.target + self.back() * self.distance
    }

    /// Camera basis: (right, up, forward), all unit length.
    pub fn basis(&self) -> (Vec3, Vec3, Vec3) {
        let forward = -self.back();
        let right = forward.cross(Vec3::Y).try_normalize().unwrap_or(Vec3::X);
        let up = right.cross(forward);
        (right, up, forward)
    }

    /// World → view matrix.
    pub fn view(&self) -> Mat4 {
        let (s, u, f) = self.basis();
        let eye = self.eye();
        Mat4::from_cols(
            Vec4::new(s.x, u.x, -f.x, 0.0),
            Vec4::new(s.y, u.y, -f.y, 0.0),
            Vec4::new(s.z, u.z, -f.z, 0.0),
            Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
        )
    }

    /// Near plane distance, scaled with the orbit distance.
    pub fn near(&self) -> f32 {
        (self.distance * 0.002).clamp(1.0e-3, 10.0)
    }

    /// Infinite reversed-Z projection for the given aspect ratio (width / height).
    pub fn projection(&self, aspect: f32) -> Mat4 {
        let aspect = if aspect.is_finite() && aspect > 1.0e-4 {
            aspect
        } else {
            1.0
        };
        // Right-handed, infinite far plane, reversed Z: view-space z = -near maps to depth 1 and
        // z → -∞ maps to depth 0.
        let f = 1.0 / (FOV_Y * 0.5).tan();
        Mat4::from_cols(
            Vec4::new(f / aspect, 0.0, 0.0, 0.0),
            Vec4::new(0.0, f, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 0.0, -1.0),
            Vec4::new(0.0, 0.0, self.near(), 0.0),
        )
    }

    /// Combined view-projection.
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        self.projection(aspect) * self.view()
    }

    /// World-space ray through a point given in normalised device coordinates
    /// (`x, y ∈ [-1, 1]`, y up). Returns (origin, unit direction).
    pub fn ray(&self, ndc: Vec2, aspect: f32) -> (Vec3, Vec3) {
        let (right, up, forward) = self.basis();
        let t = (FOV_Y * 0.5).tan();
        let aspect = if aspect.is_finite() && aspect > 1.0e-4 {
            aspect
        } else {
            1.0
        };
        let dir = (forward + right * (ndc.x * t * aspect) + up * (ndc.y * t)).normalize();
        (self.eye(), dir)
    }

    /// Orbits by a pointer delta in points.
    pub fn orbit(&mut self, delta: Vec2) {
        self.yaw = wrap_angle(self.yaw - delta.x * 0.008);
        self.pitch = (self.pitch + delta.y * 0.008).clamp(-MAX_PITCH, MAX_PITCH);
    }

    /// Pans so the point under the cursor follows it; `delta` in points, `view_height` in points.
    pub fn pan(&mut self, delta: Vec2, view_height: f32) {
        let (right, up, _) = self.basis();
        let world_per_point = 2.0 * self.distance * (FOV_Y * 0.5).tan() / view_height.max(1.0);
        self.target += (-right * delta.x + up * delta.y) * world_per_point;
        if !self.target.is_finite() {
            self.target = Vec3::ZERO;
        }
    }

    /// Multiplies the distance by `factor` (< 1 zooms in).
    pub fn zoom(&mut self, factor: f32) {
        if factor.is_finite() && factor > 0.0 {
            self.distance = (self.distance * factor).clamp(MIN_DISTANCE, MAX_DISTANCE);
        }
    }
}

/// Wraps an angle into `(-π, π]`.
pub fn wrap_angle(a: f32) -> f32 {
    if !a.is_finite() {
        return 0.0;
    }
    let tau = std::f32::consts::TAU;
    let mut r = a.rem_euclid(tau);
    if r > std::f32::consts::PI {
        r -= tau;
    }
    r
}

/// A pose that frames the axis-aligned box `lo..hi` from the given direction (yaw/pitch kept) in
/// a viewport of the given aspect ratio (width / height), leaving a small margin.
pub fn fit_bounds(lo: Vec3, hi: Vec3, yaw: f32, pitch: f32, aspect: f32) -> CameraPose {
    if !(lo.is_finite() && hi.is_finite()) {
        return CameraPose::default();
    }
    let aspect = if aspect.is_finite() && aspect > 1.0e-3 {
        aspect.clamp(0.1, 10.0)
    } else {
        1.0
    };
    let center = (lo + hi) * 0.5;
    let mut pose = CameraPose {
        target: center,
        distance: 1.0,
        yaw,
        pitch,
    }
    .sanitized();
    let (right, up, forward) = pose.basis();
    // Use 88 % of the field of view so objects do not touch the edges.
    let tan_v = (FOV_Y * 0.5).tan() * 0.88;
    let tan_h = tan_v * aspect;
    let half = ((hi - lo) * 0.5).max(Vec3::splat(0.25));
    let mut distance = 0.0f32;
    for i in 0..8 {
        let c = Vec3::new(
            if i & 1 == 0 { -half.x } else { half.x },
            if i & 2 == 0 { -half.y } else { half.y },
            if i & 4 == 0 { -half.z } else { half.z },
        );
        // A corner at view depth D + c·f must satisfy |c·r| <= depth·tan_h and |c·u| <= depth·tan_v.
        let along = c.dot(forward);
        distance = distance
            .max(c.dot(right).abs() / tan_h - along)
            .max(c.dot(up).abs() / tan_v - along)
            .max(-along + half.length() * 0.1);
    }
    pose.distance = distance.clamp(MIN_DISTANCE * 4.0, MAX_DISTANCE);
    pose
}

/// Applies the fields present in a `camera` scene op on top of `base`.
pub fn pose_from_hint(base: CameraPose, hint: &CameraSpec) -> CameraPose {
    let mut p = base;
    if let Some(t) = hint.target {
        p.target = Vec3::from(t);
    }
    if let Some(d) = hint.distance {
        p.distance = d;
    }
    if let Some(y) = hint.yaw_deg {
        p.yaw = y.to_radians();
    }
    if let Some(pt) = hint.pitch_deg {
        p.pitch = pt.to_radians();
    }
    p.sanitized()
}

/// What the automatic framing logic knows when the scene or its camera hint changed.
#[derive(Clone, Copy, Debug)]
pub struct FrameContext<'a> {
    /// The scene's current camera hint.
    pub hint: Option<&'a CameraSpec>,
    /// The hint changed since the last frame (a new `camera` op or a `clear`).
    pub hint_changed: bool,
    /// Scene bounds, if the scene has objects.
    pub bounds: Option<(Vec3, Vec3)>,
    /// Pose to start from (current goal or camera).
    pub base: CameraPose,
    /// Viewport aspect ratio.
    pub aspect: f32,
}

/// Where automatic framing should move the camera after a scene change (the caller has already
/// checked that the user has not touched the camera recently):
///
/// * a new explicit hint (target/distance/yaw/pitch) → that pose;
/// * an explicit hint that did not change → stay (Claude chose the view; keep it while building);
/// * no hint or `fit_all` → frame the scene bounds;
/// * an empty scene after a `clear` → the default pose.
pub fn auto_frame_target(ctx: &FrameContext<'_>) -> Option<CameraPose> {
    let explicit = ctx.hint.filter(|h| !h.fit_all.unwrap_or(false));
    match explicit {
        Some(h) if ctx.hint_changed => Some(pose_from_hint(ctx.base, h)),
        Some(_) => None,
        None => match ctx.bounds {
            Some((lo, hi)) => Some(fit_bounds(lo, hi, ctx.base.yaw, ctx.base.pitch, ctx.aspect)),
            None if ctx.hint_changed => Some(CameraPose::default()),
            None => None,
        },
    }
}

/// Moves `current` toward `goal` with exponential smoothing; `dt` in seconds. Returns true once
/// it has arrived (and snaps exactly onto the goal).
pub fn ease_toward(current: &mut CameraPose, goal: &CameraPose, dt: f32) -> bool {
    let dt = if dt.is_finite() {
        dt.clamp(0.0, 0.25)
    } else {
        0.016
    };
    let k = 1.0 - (-dt * 7.0).exp();
    let dyaw = wrap_angle(goal.yaw - current.yaw);
    current.yaw = wrap_angle(current.yaw + dyaw * k);
    current.pitch += (goal.pitch - current.pitch) * k;
    // Interpolate distance logarithmically so big zoom changes feel even.
    let ld = current.distance.max(MIN_DISTANCE).ln();
    let lg = goal.distance.max(MIN_DISTANCE).ln();
    current.distance = (ld + (lg - ld) * k).exp();
    current.target += (goal.target - current.target) * k;
    let scale = goal.distance.max(1.0);
    let arrived = dyaw.abs() < 1.0e-3
        && (goal.pitch - current.pitch).abs() < 1.0e-3
        && (lg - ld).abs() < 1.0e-3
        && (goal.target - current.target).length() < 1.0e-3 * scale;
    if arrived {
        *current = *goal;
    }
    arrived
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_eye_is_above_and_in_front() {
        let p = CameraPose::default();
        let e = p.eye();
        assert!(e.y > p.target.y);
        assert!(e.x > 0.0 && e.z > 0.0);
        assert!((e.distance(p.target) - p.distance).abs() < 1e-4);
    }

    #[test]
    fn target_projects_to_screen_centre_and_reverse_z() {
        let p = CameraPose::default();
        let vp = p.view_proj(16.0 / 9.0);
        let c = vp * p.target.extend(1.0);
        let ndc = c.truncate() / c.w;
        assert!(ndc.x.abs() < 1e-4 && ndc.y.abs() < 1e-4);
        // Reversed Z: closer points have larger depth.
        let near_pt = p.eye() + (p.target - p.eye()) * 0.1;
        let n = vp * near_pt.extend(1.0);
        assert!(n.z / n.w > ndc.z);
        assert!(ndc.z > 0.0 && ndc.z < 1.0);
    }

    #[test]
    fn ray_through_centre_hits_target() {
        let p = CameraPose::default();
        let (o, d) = p.ray(Vec2::ZERO, 1.5);
        let to_target = (p.target - o).normalize();
        assert!(d.dot(to_target) > 0.9999);
        // A ray through the right edge should be to the right of the target.
        let (_, dr) = p.ray(Vec2::new(1.0, 0.0), 1.5);
        let (right, _, _) = p.basis();
        assert!(dr.dot(right) > 0.0);
    }

    #[test]
    fn ray_matches_projection() {
        let p = CameraPose {
            target: Vec3::new(3.0, 1.0, -2.0),
            distance: 20.0,
            yaw: 1.0,
            pitch: 0.4,
        };
        let aspect = 1.7;
        let vp = p.view_proj(aspect);
        let world = Vec3::new(5.0, 2.0, 1.0);
        let c = vp * world.extend(1.0);
        let ndc = Vec2::new(c.x / c.w, c.y / c.w);
        let (o, d) = p.ray(ndc, aspect);
        let to_world = (world - o).normalize();
        assert!(d.dot(to_world) > 0.99999, "{d:?} vs {to_world:?}");
    }

    #[test]
    fn input_limits() {
        let mut p = CameraPose::default();
        p.orbit(Vec2::new(0.0, 1.0e6));
        assert!(p.pitch <= MAX_PITCH);
        p.zoom(1.0e-9);
        assert!(p.distance >= MIN_DISTANCE);
        p.zoom(f32::NAN);
        assert!(p.distance.is_finite());
        let before = p.target;
        p.pan(Vec2::new(10.0, 0.0), 500.0);
        assert!(p.target != before && p.target.is_finite());
        let s = CameraPose {
            target: Vec3::NAN,
            distance: f32::INFINITY,
            yaw: f32::NAN,
            pitch: 10.0,
        }
        .sanitized();
        assert!(s.target.is_finite() && s.distance.is_finite() && s.yaw.is_finite());
        assert!(s.pitch <= MAX_PITCH);
    }

    #[test]
    fn fit_contains_bounds() {
        let lo = Vec3::new(-10.0, 0.0, -5.0);
        let hi = Vec3::new(10.0, 8.0, 5.0);
        let aspect = 1.6;
        let p = fit_bounds(lo, hi, 0.7, 0.5, aspect);
        assert_eq!(p.target, (lo + hi) * 0.5);
        let vp = p.view_proj(aspect);
        for i in 0..8 {
            let corner = Vec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            );
            let c = vp * corner.extend(1.0);
            assert!(c.w > 0.0);
            assert!((c.x / c.w).abs() <= 0.9 && (c.y / c.w).abs() <= 0.9);
        }
        // Tight: some corner reaches close to the edge.
        let max_extent = (0..8)
            .map(|i| {
                let corner = Vec3::new(
                    if i & 1 == 0 { lo.x } else { hi.x },
                    if i & 2 == 0 { lo.y } else { hi.y },
                    if i & 4 == 0 { lo.z } else { hi.z },
                );
                let c = vp * corner.extend(1.0);
                (c.x / c.w).abs().max((c.y / c.w).abs())
            })
            .fold(0.0f32, f32::max);
        assert!(max_extent > 0.8, "fit too loose: {max_extent}");
    }

    #[test]
    fn easing_converges_and_wraps_yaw() {
        let mut cur = CameraPose {
            yaw: 3.0,
            ..CameraPose::default()
        };
        let goal = CameraPose {
            target: Vec3::new(5.0, 0.0, 5.0),
            distance: 100.0,
            yaw: -3.0,
            pitch: 0.2,
        };
        let mut arrived = false;
        for _ in 0..600 {
            // Yaw must take the short way round through ±π.
            assert!(cur.yaw.abs() > 2.9 || arrived);
            arrived = ease_toward(&mut cur, &goal, 1.0 / 60.0);
            if arrived {
                break;
            }
        }
        assert!(arrived);
        assert_eq!(cur, goal);
    }

    #[test]
    fn auto_framing_decisions() {
        let base = CameraPose::default();
        let bounds = Some((Vec3::new(-50.0, 0.0, -50.0), Vec3::new(50.0, 20.0, 50.0)));
        let ctx = |hint, hint_changed, bounds| FrameContext {
            hint,
            hint_changed,
            bounds,
            base,
            aspect: 1.5,
        };
        // No hint: fit the bounds.
        let fit = auto_frame_target(&ctx(None, false, bounds)).unwrap();
        assert_eq!(fit.target, Vec3::new(0.0, 10.0, 0.0));
        assert!(fit.distance > base.distance);
        // fit_all hint behaves the same.
        let fit_all = CameraSpec {
            fit_all: Some(true),
            ..CameraSpec::default()
        };
        assert_eq!(
            auto_frame_target(&ctx(Some(&fit_all), true, bounds)),
            Some(fit)
        );
        // Explicit hint: applied once, then kept while the scene keeps changing.
        let explicit = CameraSpec {
            target: Some([1.0, 2.0, 3.0]),
            yaw_deg: Some(90.0),
            ..CameraSpec::default()
        };
        let p = auto_frame_target(&ctx(Some(&explicit), true, bounds)).unwrap();
        assert_eq!(p.target, Vec3::new(1.0, 2.0, 3.0));
        assert!((p.yaw - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
        assert_eq!(p.distance, base.distance);
        assert_eq!(
            auto_frame_target(&ctx(Some(&explicit), false, bounds)),
            None
        );
        // Cleared scene: back to the default pose; empty scene without a hint change: stay.
        assert_eq!(
            auto_frame_target(&ctx(None, true, None)),
            Some(CameraPose::default())
        );
        assert_eq!(auto_frame_target(&ctx(None, false, None)), None);
    }

    #[test]
    fn wrap() {
        assert!((wrap_angle(3.0 * std::f32::consts::PI) - std::f32::consts::PI).abs() < 1e-5);
        assert!((wrap_angle(-0.5) + 0.5).abs() < 1e-6);
        assert_eq!(wrap_angle(f32::NAN), 0.0);
    }
}
