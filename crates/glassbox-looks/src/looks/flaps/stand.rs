//! Simple shapes that stand in for the painted parts until those are drawn (the first second or
//! so after the look comes on): the same places and colours, without grain, screws and shadows.

use egui::{Color32, Painter, Pos2, Rect, Ui, Vec2, pos2, vec2};

use super::art;
use super::layout::Layout;
use super::palette::{CREW, Metal};
use crate::kit::{Ink, Paint, Path, rgb};

fn metal(r: Rect, m: Metal) -> Paint {
    let c = m.stops();
    Paint::down(r, rgb(c[1]), rgb(c[3]))
}

/// A metal box with a dark well.
pub fn frame(ui: &Ui, p: &Painter, r: Rect, well: Rect, k: f32, m: Metal) {
    let mut ink = Ink::for_ui(ui);
    ink.fill(
        &Path::rounded(r.translate(vec2(0.0, 6.0 * k)), 8.0 * k),
        Color32::from_black_alpha(80),
    );
    ink.fill(&Path::rounded(r, 8.0 * k), metal(r, m));
    ink.fill(&Path::rounded(well.expand(k), 3.0 * k), rgb(m.stops()[4]));
    ink.fill(&Path::rounded(well, 3.0 * k), rgb(0x110f0e));
    ink.paint(p);
}

/// The clock's rim and face.
pub fn clock(ui: &Ui, p: &Painter, c: Pos2, r: f32, m: Metal) {
    let u = r / 126.0;
    let mut ink = Ink::for_ui(ui);
    let all = Rect::from_center_size(c, Vec2::splat(r * 2.0));
    ink.fill(
        &Path::circle(c + vec2(3.0, 8.0) * u, r),
        Color32::from_black_alpha(70),
    );
    ink.fill(&Path::circle(c, r), metal(all, m));
    ink.fill(&Path::circle(c, 117.0 * u), rgb(0x2c2010));
    ink.fill(&Path::circle(c, 115.0 * u), rgb(0xfaecce));
    ink.paint(p);
}

fn arch(a: &art::Arch, r: f32, bottom: f32, o: Vec2) -> Path {
    use std::f32::consts::PI;
    let c = pos2(a.x, a.y) + o;
    let mut path = Path::arc(c, r, PI, 2.0 * PI);
    path.line(pos2(c.x + r, bottom + o.y));
    path.line(pos2(c.x - r, bottom + o.y));
    path.close();
    path
}

/// Wall, window, poster case, wall by the track, platform.
pub fn hall(ui: &Ui, p: &Painter, l: &Layout, grand: bool, track: bool, m: Metal) {
    let o = l.origin.to_vec2();
    let k = l.k;
    let whole = Rect::from_min_size(l.origin, vec2(l.w, l.h));
    let mut ink = Ink::for_ui(ui);
    let (top, low) = if grand {
        (rgb(0xc9a884), rgb(0x8f735f))
    } else {
        (rgb(0x7a6758), rgb(0x4e4037))
    };
    ink.fill(&Path::rect(whole), Paint::down(whole, top, low));
    if grand {
        let a = art::arch(l);
        let low = l.track + 4.0;
        ink.fill(&arch(&a, a.r + 20.0 * k, low, o), rgb(0xc6a581));
        ink.fill(&arch(&a, a.r, low, o), rgb(0x4a352a));
        let sky = art::sky_rect(l).translate(o);
        ink.fill(
            &arch(&a, a.r - 9.0 * k, low, o),
            Paint::down(sky, rgb(0x5a6690), rgb(0xb98279)),
        );
    }
    if let Some(c) = l.case {
        let c = c.translate(o);
        ink.fill(&Path::rounded(c, 7.0 * k), metal(c, m));
        ink.fill(
            &Path::rounded(c.shrink(art::case_frame(k) - 3.0 * k), 2.0 * k),
            rgb(0x22160a),
        );
    }
    if track {
        let u = art::track_unit(l);
        let y = |v: f32| o.y + l.track + v * u;
        let mut band = |a: f32, b: f32, c: u32| {
            let r = Rect::from_min_max(
                pos2(whole.left(), y(a)),
                pos2(whole.right(), y(b).min(whole.bottom())),
            );
            if r.is_positive() {
                ink.fill(&Path::rect(r), rgb(c));
            }
        };
        band(0.0, 124.0, 0x2a231f);
        if grand {
            band(2.0, 82.0, 0x6e6152);
            band(2.0, 17.0, 0x1c2f2b);
            band(66.0, 82.0, 0x14211f);
        }
        band(85.0, 87.5, 0x8d8377);
        band(96.0, 125.0, 0x9a8068);
        band(96.0, 99.0, 0xe2cfae);
        if grand {
            for r in art::plates(l) {
                let r = r.translate(o);
                ink.fill(&Path::rounded(r.expand(4.0 * u), 4.0 * u), rgb(0xf4e8cf));
                ink.fill(&Path::rounded(r, 2.0 * u), rgb(0x17423c));
            }
        }
    }
    ink.paint(p);
}

/// A train in `r`, `u` points to its unit.
pub fn train(ui: &Ui, p: &Painter, r: Rect, u: f32, colour: u8, nose_right: bool) {
    let c = CREW[usize::from(colour) % CREW.len()];
    let len = r.width() / u.max(0.01);
    let at = |x: f32, y: f32| {
        let x = if nose_right { x } else { len - x };
        r.min + vec2(x, y) * u
    };
    let n = len - 4.0;
    let mut ink = Ink::for_ui(ui);
    let mut body = Path::new();
    body.to(at(0.0, 4.0));
    body.line(at(n - 66.0, 4.0));
    body.cubic(at(n - 24.0, 6.0), at(n - 6.0, 40.0), at(n, 66.0));
    body.line(at(n, 84.0));
    body.line(at(0.0, 84.0));
    body.close();
    ink.fill(&body, Paint::down(r, rgb(c.0), rgb(c.2)));
    ink.fill(
        &Path::rect(Rect::from_two_pos(at(0.0, 51.0), at(n - 11.0, 54.0))),
        rgb(0xf3e5c8),
    );
    let (a, b) = art::train_sign(len);
    ink.fill(
        &Path::rounded(Rect::from_two_pos(at(a, 17.0), at(b, 47.0)), 3.0 * u),
        rgb(0x141210),
    );
    ink.paint(p);
}

/// The plate that carries the big button.
pub fn console(ui: &Ui, p: &Painter, r: Rect, hole: Rect, k: f32, m: Metal) {
    let mut ink = Ink::for_ui(ui);
    ink.fill(&Path::rounded(r, 14.0 * k), metal(r, m));
    ink.fill(
        &Path::rounded(hole.expand(7.0 * k), 20.0 * k),
        rgb(0x241707),
    );
    ink.paint(p);
}

/// A travel poster's day and night.
pub fn poster(ui: &Ui, p: &Painter, r: Rect) {
    let mut ink = Ink::for_ui(ui);
    ink.fill(&Path::rect(r), rgb(0x16294a));
    let day = Path::poly(
        &[
            r.left_top(),
            pos2(r.left() + r.width() * 0.575, r.top()),
            pos2(r.left() + r.width() * 0.42, r.bottom()),
            r.left_bottom(),
        ],
        true,
    );
    ink.fill(&day, rgb(0xf0a35c));
    ink.paint(p);
}
