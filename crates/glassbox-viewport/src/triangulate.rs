//! Polygon clean-up and ear-clipping triangulation for [`Shape::Extrude`] outlines.
//!
//! The scene schema asks for counter-clockwise, simple polygons, but Claude (or a human) may send
//! clockwise outlines, duplicated closing points, collinear runs or even slightly self-touching
//! shapes. Everything here is total: any input yields either `None` (fewer than three usable
//! points) or a valid triangle list, never a panic or an endless loop.
//!
//! [`Shape::Extrude`]: glassbox_core::scene::Shape::Extrude

/// Points closer than this (in world units) are merged.
const MERGE_EPS: f32 = 1.0e-5;

/// A cleaned polygon: counter-clockwise (positive signed area in the x/z plane, see
/// [`signed_area`]), no duplicate or collinear consecutive points, at least three points.
#[derive(Clone, Debug, PartialEq)]
pub struct CleanPolygon {
    /// The cleaned outline, counter-clockwise.
    pub points: Vec<[f32; 2]>,
    /// True if the input was clockwise and had to be reversed.
    pub was_clockwise: bool,
}

/// Twice the signed area of a polygon (shoelace formula); positive for counter-clockwise input
/// when the first coordinate is x and the second is z.
pub fn signed_area(points: &[[f32; 2]]) -> f32 {
    let n = points.len();
    if n < 3 {
        return 0.0;
    }
    let mut acc = 0.0f64;
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        acc += f64::from(a[0]) * f64::from(b[1]) - f64::from(b[0]) * f64::from(a[1]);
    }
    (acc * 0.5) as f32
}

fn cross(o: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

fn dist2(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx * dx + dy * dy
}

/// Removes non-finite points, merges near-duplicates (including a repeated closing point), drops
/// collinear points and orients the result counter-clockwise. Returns `None` when fewer than three
/// points or zero area remain.
pub fn clean_polygon(input: &[[f32; 2]]) -> Option<CleanPolygon> {
    let mut pts: Vec<[f32; 2]> = Vec::with_capacity(input.len());
    for p in input {
        if !(p[0].is_finite() && p[1].is_finite()) {
            continue;
        }
        if pts
            .last()
            .is_some_and(|l| dist2(*l, *p) <= MERGE_EPS * MERGE_EPS)
        {
            continue;
        }
        pts.push(*p);
    }
    while pts.len() > 1
        && pts
            .first()
            .zip(pts.last())
            .is_some_and(|(f, l)| dist2(*f, *l) <= MERGE_EPS * MERGE_EPS)
    {
        pts.pop();
    }
    // Remove collinear points until stable (each pass is O(n); at most n passes).
    let scale = pts
        .iter()
        .fold(0.0f32, |m, p| m.max(p[0].abs()).max(p[1].abs()))
        .max(1.0);
    let eps = 1.0e-7 * scale * scale;
    loop {
        if pts.len() < 3 {
            return None;
        }
        let n = pts.len();
        let mut removed = false;
        let mut i = 0;
        while i < pts.len() && pts.len() >= 3 {
            let len = pts.len();
            let prev = pts[(i + len - 1) % len];
            let next = pts[(i + 1) % len];
            if cross(prev, pts[i], next).abs() <= eps {
                pts.remove(i);
                removed = true;
            } else {
                i += 1;
            }
        }
        if !removed || pts.len() == n {
            break;
        }
    }
    if pts.len() < 3 {
        return None;
    }
    let area = signed_area(&pts);
    if area.abs() <= eps {
        return None;
    }
    let was_clockwise = area < 0.0;
    if was_clockwise {
        pts.reverse();
    }
    Some(CleanPolygon {
        points: pts,
        was_clockwise,
    })
}

/// True if `p` lies inside or on the triangle `a, b, c` (counter-clockwise).
fn point_in_triangle(p: [f32; 2], a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> bool {
    cross(a, b, p) >= 0.0 && cross(b, c, p) >= 0.0 && cross(c, a, p) >= 0.0
}

/// Ear-clipping triangulation of a counter-clockwise polygon (as produced by [`clean_polygon`]).
///
/// Returns `points.len() - 2` triangles as index triples into `points`, each counter-clockwise.
/// Concave polygons are handled; degenerate or self-intersecting input still terminates and
/// produces a best-effort triangulation.
pub fn triangulate(points: &[[f32; 2]]) -> Vec<[u32; 3]> {
    let n = points.len();
    if n < 3 {
        return Vec::new();
    }
    let mut remaining: Vec<usize> = (0..n).collect();
    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(n - 2);
    while remaining.len() > 3 {
        let m = remaining.len();
        let mut ear: Option<usize> = None;
        let mut fallback_convex: Option<usize> = None;
        for k in 0..m {
            let ia = remaining[(k + m - 1) % m];
            let ib = remaining[k];
            let ic = remaining[(k + 1) % m];
            let (a, b, c) = (points[ia], points[ib], points[ic]);
            if cross(a, b, c) <= 0.0 {
                continue; // reflex or degenerate corner
            }
            if fallback_convex.is_none() {
                fallback_convex = Some(k);
            }
            let blocked = remaining.iter().any(|&j| {
                if j == ia || j == ib || j == ic {
                    return false;
                }
                let p = points[j];
                // Coincident points (touching polygons) do not block.
                if dist2(p, a) <= f32::EPSILON
                    || dist2(p, b) <= f32::EPSILON
                    || dist2(p, c) <= f32::EPSILON
                {
                    return false;
                }
                point_in_triangle(p, a, b, c)
            });
            if !blocked {
                ear = Some(k);
                break;
            }
        }
        // No proper ear means the input is not simple; clip something anyway so we terminate.
        let k = ear.or(fallback_convex).unwrap_or(0);
        let ia = remaining[(k + m - 1) % m];
        let ib = remaining[k];
        let ic = remaining[(k + 1) % m];
        tris.push([ia as u32, ib as u32, ic as u32]);
        remaining.remove(k);
    }
    tris.push([
        remaining[0] as u32,
        remaining[1] as u32,
        remaining[2] as u32,
    ]);
    tris
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tri_area_sum(points: &[[f32; 2]], tris: &[[u32; 3]]) -> f32 {
        tris.iter()
            .map(|t| {
                cross(
                    points[t[0] as usize],
                    points[t[1] as usize],
                    points[t[2] as usize],
                ) * 0.5
            })
            .sum()
    }

    #[test]
    fn square_ccw() {
        let p = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let c = clean_polygon(&p).unwrap();
        assert!(!c.was_clockwise);
        let t = triangulate(&c.points);
        assert_eq!(t.len(), 2);
        assert!((tri_area_sum(&c.points, &t) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn clockwise_input_is_reversed() {
        let p = [[0.0, 0.0], [0.0, 2.0], [3.0, 2.0], [3.0, 0.0]];
        let c = clean_polygon(&p).unwrap();
        assert!(c.was_clockwise);
        assert!(signed_area(&c.points) > 0.0);
        let t = triangulate(&c.points);
        assert!((tri_area_sum(&c.points, &t) - 6.0).abs() < 1e-4);
        for tri in &t {
            let a = cross(
                c.points[tri[0] as usize],
                c.points[tri[1] as usize],
                c.points[tri[2] as usize],
            );
            assert!(a > 0.0, "every triangle must be CCW");
        }
    }

    #[test]
    fn concave_l_shape() {
        // L-shaped building footprint, area = 3.
        let p = [
            [0.0, 0.0],
            [2.0, 0.0],
            [2.0, 1.0],
            [1.0, 1.0],
            [1.0, 2.0],
            [0.0, 2.0],
        ];
        let c = clean_polygon(&p).unwrap();
        let t = triangulate(&c.points);
        assert_eq!(t.len(), 4);
        assert!((tri_area_sum(&c.points, &t) - 3.0).abs() < 1e-4);
        // No triangle may cover the notch at (1.5, 1.5).
        for tri in &t {
            let (a, b, cc) = (
                c.points[tri[0] as usize],
                c.points[tri[1] as usize],
                c.points[tri[2] as usize],
            );
            assert!(!point_in_triangle([1.5, 1.5], a, b, cc));
        }
    }

    #[test]
    fn concave_star_area_matches() {
        let mut p = Vec::new();
        for i in 0..10 {
            let ang = i as f32 / 10.0 * std::f32::consts::TAU;
            let r = if i % 2 == 0 { 2.0 } else { 0.8 };
            p.push([r * ang.cos(), r * ang.sin()]);
        }
        let c = clean_polygon(&p).unwrap();
        let t = triangulate(&c.points);
        assert_eq!(t.len(), c.points.len() - 2);
        let expect = signed_area(&c.points);
        assert!((tri_area_sum(&c.points, &t) - expect).abs() < 1e-3);
    }

    #[test]
    fn duplicates_collinear_and_closing_point_removed() {
        let p = [
            [0.0, 0.0],
            [0.0, 0.0],
            [0.5, 0.0],
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
            [0.0, 0.0],
        ];
        let c = clean_polygon(&p).unwrap();
        assert_eq!(c.points.len(), 4);
    }

    #[test]
    fn degenerate_inputs() {
        assert!(clean_polygon(&[]).is_none());
        assert!(clean_polygon(&[[0.0, 0.0], [1.0, 1.0]]).is_none());
        assert!(clean_polygon(&[[0.0, 0.0], [1.0, 1.0], [2.0, 2.0]]).is_none());
        assert!(clean_polygon(&[[f32::NAN, 0.0], [1.0, 0.0], [1.0, 1.0]]).is_none());
        assert!(triangulate(&[[0.0, 0.0]]).is_empty());
    }

    #[test]
    fn self_intersecting_terminates() {
        // Bow-tie: not simple, but must still terminate with n-2 triangles.
        let p = [[0.0, 0.0], [2.0, 2.0], [2.0, 0.0], [0.0, 2.0], [-1.0, 1.0]];
        if let Some(c) = clean_polygon(&p) {
            let t = triangulate(&c.points);
            assert_eq!(t.len(), c.points.len() - 2);
        }
    }

    #[test]
    fn large_circle() {
        let p: Vec<[f32; 2]> = (0..256)
            .map(|i| {
                let a = i as f32 / 256.0 * std::f32::consts::TAU;
                [a.cos() * 10.0, a.sin() * 10.0]
            })
            .collect();
        let c = clean_polygon(&p).unwrap();
        let t = triangulate(&c.points);
        assert_eq!(t.len(), c.points.len() - 2);
    }
}
