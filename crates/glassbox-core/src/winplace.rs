//! Restoring a window where it was, without losing it: a saved position is kept on a monitor
//! that is still there.
//!
//! The rules are egui-winit's `WindowSettings` (`clamp_size_to_sane_values`,
//! `clamp_pos_to_monitors`), written against a plain list of monitor rectangles so they can be
//! tested: the size is at least [`MIN_SIZE_PT`] and at most the largest monitor; the window goes
//! on the monitor it overlaps most (the one nearest it when it overlaps none, as when the monitor
//! it was on is unplugged) and is moved fully onto it, title bar included. Positions are in
//! physical pixels (how Windows and X11 place windows), sizes in points at the saved scale.

/// Smallest window restored, points.
pub const MIN_SIZE_PT: f32 = 64.0;
/// Height of a title bar, points (Windows 10 and 11 draw 32).
pub const TITLE_BAR_PT: f32 = 32.0;

/// A rectangle in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct PxRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl PxRect {
    fn right(&self) -> f32 {
        self.x + self.w
    }
    fn bottom(&self) -> f32 {
        self.y + self.h
    }
    fn overlap(&self, o: &PxRect) -> f32 {
        let w = (self.right().min(o.right()) - self.x.max(o.x)).max(0.0);
        let h = (self.bottom().min(o.bottom()) - self.y.max(o.y)).max(0.0);
        w * h
    }
    /// Squared distance from `(x, y)` to the nearest point of the rectangle.
    fn dist_sq(&self, x: f32, y: f32) -> f32 {
        let dx = (self.x - x).max(x - self.right()).max(0.0);
        let dy = (self.y - y).max(y - self.bottom()).max(0.0);
        dx * dx + dy * dy
    }
    fn usable(&self) -> bool {
        [self.x, self.y, self.w, self.h]
            .iter()
            .all(|v| v.is_finite())
            && self.w >= 1.0
            && self.h >= 1.0
    }
}

/// Where and how big to open a window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// Outer position, physical pixels (`None`: let the system place it).
    pub pos_px: Option<[f32; 2]>,
    /// Inner size, points.
    pub size_pt: [f32; 2],
}

/// Where to open a window saved at `pos_px` (outer position, physical pixels) and `size_pt`
/// (inner size, points) at `scale` pixels per point, given the `monitors` there are now (their
/// work areas, physical pixels). `None` monitors (the platform cannot tell): the position is kept
/// as saved; no monitor at all: it is dropped.
pub fn clamp(
    pos_px: [f32; 2],
    size_pt: [f32; 2],
    scale: f32,
    monitors: Option<&[PxRect]>,
) -> Placement {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let sane = |v: f32| if v.is_finite() { v } else { 0.0 };
    let mut size = size_pt.map(|v| sane(v).max(MIN_SIZE_PT));
    let pos = pos_px.iter().all(|v| v.is_finite()).then_some(pos_px);
    let Some(monitors) = monitors else {
        return Placement {
            pos_px: pos,
            size_pt: size,
        };
    };
    let monitors: Vec<PxRect> = monitors.iter().copied().filter(PxRect::usable).collect();
    // No larger than the largest monitor.
    if let Some(largest) = monitors
        .iter()
        .max_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h)))
    {
        size[0] = size[0].min((largest.w / scale).max(MIN_SIZE_PT));
        size[1] = size[1].min((largest.h / scale).max(MIN_SIZE_PT));
    }
    let Some([x, y]) = pos else {
        return Placement {
            pos_px: None,
            size_pt: size,
        };
    };
    // The window as it would be, title bar included.
    let win = PxRect {
        x,
        y,
        w: size[0] * scale,
        h: (size[1] + TITLE_BAR_PT) * scale,
    };
    let on = monitors
        .iter()
        .filter(|m| m.overlap(&win) > 0.0)
        .max_by(|a, b| a.overlap(&win).total_cmp(&b.overlap(&win)))
        .or_else(|| {
            monitors.iter().min_by(|a, b| {
                let (cx, cy) = (x + win.w / 2.0, y + win.h / 2.0);
                a.dist_sq(cx, cy).total_cmp(&b.dist_sq(cx, cy))
            })
        });
    let Some(m) = on else {
        return Placement {
            pos_px: None,
            size_pt: size,
        };
    };
    let max_x = m.x + (m.w - win.w).max(0.0);
    let max_y = m.y + (m.h - win.h).max(0.0);
    Placement {
        pos_px: Some([x.clamp(m.x, max_x), y.clamp(m.y, max_y)]),
        size_pt: size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIMARY: PxRect = PxRect {
        x: 0.0,
        y: 0.0,
        w: 1920.0,
        h: 1040.0,
    };
    const RIGHT: PxRect = PxRect {
        x: 1920.0,
        y: -200.0,
        w: 2560.0,
        h: 1400.0,
    };

    #[test]
    fn a_window_on_a_monitor_stays_put() {
        let p = clamp([120.0, 80.0], [1280.0, 760.0], 1.0, Some(&[PRIMARY, RIGHT]));
        assert_eq!(p.pos_px, Some([120.0, 80.0]));
        assert_eq!(p.size_pt, [1280.0, 760.0]);
        let p = clamp(
            [2000.0, -100.0],
            [800.0, 600.0],
            1.25,
            Some(&[PRIMARY, RIGHT]),
        );
        assert_eq!(p.pos_px, Some([2000.0, -100.0]), "on the second monitor");
    }

    #[test]
    fn a_window_partly_off_screen_is_pulled_back() {
        // Hanging off the bottom right of the primary monitor.
        let p = clamp([1500.0, 900.0], [800.0, 600.0], 1.0, Some(&[PRIMARY]));
        let [x, y] = p.pos_px.expect("pos");
        assert_eq!(x, 1920.0 - 800.0);
        assert_eq!(y, 1040.0 - (600.0 + TITLE_BAR_PT));
        // Above the top: the title bar stays reachable.
        let p = clamp([100.0, -500.0], [800.0, 600.0], 1.0, Some(&[PRIMARY]));
        assert_eq!(p.pos_px, Some([100.0, 0.0]));
    }

    #[test]
    fn a_window_on_an_unplugged_monitor_comes_to_one_that_is_there() {
        // Saved on the right-hand monitor, which is gone.
        let p = clamp([2500.0, 100.0], [1000.0, 700.0], 1.0, Some(&[PRIMARY]));
        let [x, y] = p.pos_px.expect("pos");
        assert!(x + 1000.0 <= PRIMARY.w && y >= 0.0, "{x},{y}");
        // Far away: the nearest monitor.
        let p = clamp(
            [-9000.0, 300.0],
            [500.0, 400.0],
            2.0,
            Some(&[PRIMARY, RIGHT]),
        );
        assert_eq!(p.pos_px.map(|p| p[0]), Some(0.0));
        // No monitor at all: the system places it.
        assert_eq!(
            clamp([10.0, 10.0], [500.0, 400.0], 1.0, Some(&[])).pos_px,
            None
        );
        // Unknown monitors: as saved.
        let p = clamp([-9000.0, 300.0], [500.0, 400.0], 1.0, None);
        assert_eq!(p.pos_px, Some([-9000.0, 300.0]));
    }

    #[test]
    fn sizes_stay_sane() {
        let p = clamp([0.0, 0.0], [10.0, 9000.0], 1.0, Some(&[PRIMARY]));
        assert_eq!(
            p.size_pt,
            [MIN_SIZE_PT, 1040.0],
            "not tiny, not taller than the monitor"
        );
        // At 2x, the monitor is half as many points.
        let p = clamp([0.0, 0.0], [5000.0, 5000.0], 2.0, Some(&[PRIMARY, RIGHT]));
        assert_eq!(p.size_pt, [1280.0, 700.0]);
        let p = clamp(
            [f32::NAN, 0.0],
            [f32::INFINITY, 300.0],
            f32::NAN,
            Some(&[PRIMARY]),
        );
        assert_eq!(p.pos_px, None);
        assert_eq!(p.size_pt, [MIN_SIZE_PT, 300.0]);
        // A bogus monitor is ignored.
        let bad = PxRect {
            w: f32::NAN,
            ..PRIMARY
        };
        assert_eq!(
            clamp([5.0, 5.0], [300.0, 300.0], 1.0, Some(&[bad])).pos_px,
            None
        );
    }
}
