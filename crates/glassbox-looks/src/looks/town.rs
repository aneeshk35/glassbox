//! Little Town: a toy island town in real 3D that the session builds.
//!
//! Every file is a house that grows a row of bricks for each added line; the builder walks to
//! where the current step happens; helpers sail in with their own boats. A notice board says it
//! in words and shows the real code, output or question, and the quay lists every step.

#[cfg(test)]
mod checks;
mod day;
mod geo;
mod gpu;
mod life;
mod model;
mod small;
mod wood;
mod words;

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Align2, Color32, Mesh, Painter, Pos2, Rect, Ui, pos2, vec2};

use crate::host::{Cx, Look, Pace};
use crate::kit::ease::Glide;
use crate::kit::text::{Font, has_all, outline, put_fit};
use crate::kit::{Art, Baked, Face, Ink, Path, Stage, fade, mix, rgb, rgba};
use crate::options::{OptDef, OptKind};
use crate::story::{Kind, Mood, Step, Story, clock};
use day::Day;
use gpu::{Camera, Renderer};
use life::{Eye, Life, Shown, Tone};

/// What can be changed.
pub const OPTIONS: &[OptDef] = &[
    OptDef {
        key: "season",
        label: "Season",
        help: "The colours of the land, the trees and the roofs.",
        kind: OptKind::Choice(&[
            ("summer", "Summer"),
            ("autumn", "Autumn"),
            ("snow", "Snow"),
            ("candy", "Candy"),
        ]),
    },
    OptDef {
        key: "sky",
        label: "Time of day",
        help: "The day goes by as the task does and night falls when it is done, or it stays day or night.",
        kind: OptKind::Choice(&[
            ("follow", "Follows the task"),
            ("day", "Always day"),
            ("night", "Always night"),
        ]),
    },
    OptDef {
        key: "camera",
        label: "Camera",
        help: "Stand still, drift slowly while the agent works, or stay close to the builder.",
        kind: OptKind::Choice(&[
            ("still", "Still"),
            ("drift", "Slow drift"),
            ("close", "Close to the builder"),
        ]),
    },
    OptDef {
        key: "water",
        label: "Water",
        help: "Small moving waves, or a calm sea that mirrors the town.",
        kind: OptKind::Choice(&[("waves", "Waves"), ("calm", "Calm")]),
    },
    OptDef {
        key: "signs",
        label: "Signs on houses",
        help: "File names on every house, only where someone works, or none.",
        kind: OptKind::Choice(&[
            ("all", "Every house"),
            ("work", "Only at work"),
            ("none", "None"),
        ]),
    },
    OptDef {
        key: "quality",
        label: "Picture",
        help: "Sharp looks best. Light uses fewer pixels and no mirror in the water, for small graphics chips.",
        kind: OptKind::Choice(&[("sharp", "Sharp"), ("light", "Light")]),
    },
];

const BIG: Face = Face::new(Font::Fredoka, 600);
const TEXT: Face = Face::new(Font::Fredoka, 500);
const TIGHT: Face = Face::wide(Font::Fredoka, 600, 88);
const LOG: Face = Face::wide(Font::Fredoka, 500, 86);
const MONO: Face = Face::new(Font::Inconsolata, 600);
const MONO_BOLD: Face = Face::new(Font::Inconsolata, 750);

/// The fonts it draws with.
pub const FACES: &[Face] = &[BIG, TEXT, TIGHT, LOG, MONO, MONO_BOLD];

const CREAM: Color32 = rgb(0xff_f0d2);
const HONEY: Color32 = rgb(0xff_dfa6);
const DARK: Color32 = rgb(0x2d_2219);
const PAPER: Color32 = rgb(0xff_f6e2);
const YELLOW: Color32 = rgb(0xff_d764);
const GREEN: Color32 = rgb(0x17_6b45);
const RED: Color32 = rgb(0xa3_230f);
const NEED: Color32 = rgb(model::NEED);
const NEED_LOW: Color32 = rgb(0x93_0736);
const WOOD: Color32 = rgb(0x5a_3a22);
const WOOD_LIGHT: Color32 = rgb(0x8d_6340);

/// Seconds a new size must hold before the picture gets its pixels.
const RESIZED: f64 = 0.2;

/// How much of a half turn the sun's wire spans.
const SPAN: f32 = 0.867;

/// The most million pixels of the town's picture, sharp and light: about 30 bytes each with its
/// samples, depth and mirror, so the whole look stays near 40 MB on any screen.
const PIXELS: (f32, f32) = (1.1, 0.42);
/// The most million pixels of the notice board's wood and of the quay's.
const BOARD_PIXELS: f32 = 1.3;
const QUAY_PIXELS: f32 = 0.5;

/// Where everything goes, in points.
struct Lay {
    st: Stage,
    /// The picture of the town, over the whole width, and the part of it nothing covers.
    view: Rect,
    focus: Rect,
    board: Rect,
    head: Rect,
    sheet: Rect,
    quay: Rect,
    /// The board stands on posts under a roof; otherwise it lies between the town and the quay.
    roof: bool,
    /// Where the posts of the board end.
    ground: f32,
    /// Columns and lines of steps on the quay, and the height of a line.
    cols: usize,
    rows: usize,
    pitch: f32,
    /// The size of the smallest text.
    tiny: f32,
}

/// Lines of the quay for `steps` steps in `cols` columns: two at first, two more when they are
/// full, so the steps change places only now and then.
fn deck(steps: usize, cols: usize, most: usize) -> usize {
    steps
        .div_ceil(cols.max(1))
        .next_multiple_of(2)
        .clamp(2, most.max(2))
}

impl Lay {
    fn new(ui: &Ui, rect: Rect, small: f32, legend: bool, steps: usize) -> Lay {
        let portrait = rect.width() < rect.height() * 1.08;
        let raw = if portrait {
            (rect.width() / 980.0).min(rect.height() / 1180.0)
        } else {
            (rect.width() / 1440.0).min(rect.height() / 900.0)
        };
        // Small windows get larger things than a plain scale would give: words must stay words.
        let k = if raw < 1.0 { raw.powf(0.62) } else { raw };
        let st = Stage {
            rect,
            k,
            w: rect.width() / k,
            h: rect.height() / k,
            px: 1.0 / ui.pixels_per_point(),
        };
        let tiny = ((14.5 * k).max(11.0) * small).max(11.0);
        let pitch = (23.4 * k).max(tiny * 1.5);
        let top = 13.0 * k;
        let most = (((rect.height() * 0.176 - top) / pitch).round() as usize).clamp(3, 9);
        let cols = (((rect.width() - 14.0 * k) / (354.0 * k).max(tiny * 20.0)) as usize).max(1);
        let rows = deck(steps, cols, most);
        let quay = Rect::from_min_max(
            pos2(
                rect.left(),
                rect.bottom() - top - rows as f32 * pitch - 4.0 * k,
            ),
            rect.max,
        );
        // Down to where the lowest quay would begin, whatever this one covers: a quay that grows
        // then needs no new textures for the town.
        let view = Rect::from_min_max(
            rect.min,
            pos2(rect.right(), rect.bottom() - top - 2.0 * pitch),
        );
        if portrait {
            let h = (st.h * 0.34).clamp(250.0, 420.0) * k;
            let board = Rect::from_min_max(
                pos2(rect.left() + 10.0 * k, quay.top() - h - 8.0 * k),
                pos2(rect.right() - 10.0 * k, quay.top() - 8.0 * k),
            );
            let head = Rect::from_min_max(
                board.min,
                pos2(board.left() + board.width() * 0.36, board.bottom()),
            );
            let sheet = Rect::from_min_max(
                pos2(head.right() + 22.0 * k, board.top() + 20.0 * k),
                board.max - vec2(22.0, 26.0) * k,
            );
            let focus = Rect::from_min_max(rect.min, pos2(rect.right(), board.top() - 2.0 * k));
            return Lay {
                st,
                view,
                focus,
                board,
                head,
                sheet,
                ground: quay.top(),
                quay,
                roof: false,
                cols,
                rows,
                pitch,
                tiny,
            };
        }
        let w = (st.w * 0.38).clamp(400.0, 760.0) * k;
        let roof = (st.h * 0.0934).clamp(44.0, 84.0) * k;
        let legs = if st.h > 820.0 {
            56.0 * k
        } else {
            (24.0 * k).max(if legend { tiny * 1.9 } else { 0.0 })
        };
        let board = Rect::from_min_max(
            pos2(rect.right() - w - 18.0 * k, rect.top() + roof),
            pos2(rect.right() - 18.0 * k, quay.top() - legs),
        );
        let head_h = (142.0 * k).min(board.height() * 0.34);
        let head = Rect::from_min_size(board.min, vec2(w, head_h));
        let sheet = Rect::from_min_max(
            pos2(board.left() + 22.0 * k, head.bottom() + 6.0 * k),
            board.max - vec2(22.0, 22.0) * k,
        );
        let focus = Rect::from_min_max(rect.min, pos2(board.left(), quay.top()));
        Lay {
            st,
            view,
            focus,
            board,
            head,
            sheet,
            ground: quay.top(),
            quay,
            roof: true,
            cols,
            rows,
            pitch,
            tiny,
        }
    }

    /// How the whole town fits the free part of the view: at first the five islands, later (`g`)
    /// all of them, with or without the last one in front (`row`).
    fn camera(&self, (g, row): (f32, f32)) -> Camera {
        let f = self.focus;
        let few = ((f.width() / 23.05).min(f.height() / 18.6), 0.607);
        let many = (
            (f.width() / 31.4).min(f.height() / 19.4),
            mix(0.59, 0.545, row),
        );
        let s = mix(few.0, many.0, g);
        let v = self.view;
        Camera {
            s,
            cx: f.center().x - v.left() - 0.1 * s,
            cy: f.top() - v.top() + f.height() * mix(few.1, many.1, g),
            w: v.width(),
            h: v.height(),
        }
    }
}

/// A word drawn as an outline, kept between frames.
struct Word {
    key: String,
    mesh: Arc<Mesh>,
    width: f32,
}

/// The look's state.
#[derive(Default)]
pub struct Town {
    life: Life,
    art: Art,
    gpu: Option<Renderer>,
    words: HashMap<&'static str, Word>,
    /// The sheet on the board, and since when it hangs there.
    sheet: Option<(String, f64)>,
    camera: [Glide; 3],
    /// The top of the quay, which rises when it needs more lines: the window it is for, and where
    /// it is.
    deck: (Option<Rect>, Glide),
    /// The size in pixels last wanted for the picture, and since when.
    want: ((u32, u32), f64),
    /// Where the small picture looks.
    eye: [Glide; 4],
    reach: Glide,
    /// The first column of steps on the quay, and how far back the user scrolled.
    log_first: Glide,
    log_back: f32,
    wire: Option<(String, Arc<Mesh>)>,
    drawing: Option<(String, Arc<Mesh>)>,
    stamp: Option<(String, Arc<Mesh>)>,
}

/// Big words as an outline, anchored at their left and the middle of their capitals. Returns the
/// width.
#[allow(clippy::too_many_arguments)]
fn big(
    words: &mut HashMap<&'static str, Word>,
    p: &Painter,
    slot: &'static str,
    text: &str,
    at: Pos2,
    size: f32,
    max_w: f32,
    color: Color32,
) -> f32 {
    if !has_all(BIG, text) {
        return put_fit(
            p,
            at,
            Align2::LEFT_CENTER,
            text,
            BIG,
            size.min(60.0),
            14.0,
            max_w,
            color,
        )
        .width();
    }
    let ppp = p.pixels_per_point();
    let key = format!("{text}|{at:?}|{size}|{max_w}|{color:?}|{ppp}");
    if words.get(slot).is_none_or(|w| w.key != key) {
        let mut l = outline(BIG, text, size, -size * 0.008);
        if l.width > max_w {
            l = outline(BIG, text, size * max_w / l.width, -size * 0.008);
        }
        let mut ink = Ink::new(ppp);
        ink.fill(&l.at(at + vec2(0.0, l.cap / 2.0)), color);
        words.insert(
            slot,
            Word {
                key,
                mesh: ink.into_mesh(),
                width: l.width,
            },
        );
    }
    words.get(slot).map_or(0.0, |w| {
        p.add(w.mesh.clone());
        w.width
    })
}

/// A plain panel: a shadow, a lower edge and a face.
fn panel(p: &Painter, r: Rect, round: f32, face: Color32, low: Color32, edge: f32) {
    p.rect_filled(
        r.translate(vec2(0.0, edge * 1.4)).expand(0.5),
        round,
        Color32::from_black_alpha(46),
    );
    p.rect_filled(r, round, low);
    p.rect_filled(
        Rect::from_min_max(r.min, r.max - vec2(0.0, edge)),
        round,
        face,
    );
}

fn sky(p: &Painter, r: Rect, horizon: f32, d: &Day) {
    let c = |c: [f32; 3]| {
        Color32::from_rgb(
            (c[0] * 255.0) as u8,
            (c[1] * 255.0) as u8,
            (c[2] * 255.0) as u8,
        )
    };
    let mut m = Mesh::default();
    let h = (horizon - r.top()).max(40.0);
    let stops = [
        (r.top().min(horizon - h), c(d.top)),
        (r.top() + h * 0.62, c(d.mid)),
        (r.top() + h * 1.05, c(d.low)),
        (r.bottom().max(r.top() + h * 1.05 + 1.0), c(d.low)),
    ];
    for (i, (y, c)) in stops.into_iter().enumerate() {
        m.colored_vertex(pos2(r.left(), y), c);
        m.colored_vertex(pos2(r.right(), y), c);
        if i > 0 {
            let b = i as u32 * 2;
            m.add_triangle(b - 2, b - 1, b);
            m.add_triangle(b - 1, b + 1, b);
        }
    }
    p.add(m);
    let stars = ((d.night - 0.6) / 0.4).clamp(0.0, 1.0);
    if stars > 0.0 {
        for i in 0..110u32 {
            let q = |k| crate::kit::hash01(i * 5 + k);
            let at = pos2(r.left() + q(0) * r.width(), r.top() + q(1) * h * 0.9);
            p.circle_filled(
                at,
                0.6 + q(2) * 1.1,
                rgba(0xff_f6dc, (0.35 + q(3) * 0.6) * stars),
            );
        }
    }
}

/// The wire the sun runs on.
struct Wire {
    c: Pos2,
    r: egui::Vec2,
}

impl Wire {
    fn new(lay: &Lay, horizon: f32) -> Wire {
        let f = lay.focus;
        let k = lay.st.k;
        let top = f.top() + 50.0 * k;
        let rx = (f.width() * 0.378).min(430.0 * k);
        let ry = (horizon + 24.0 * k - top).clamp(40.0 * k, rx * 0.72);
        Wire {
            c: pos2(f.center().x + 13.0 * k, top + ry),
            r: vec2(rx, ry),
        }
    }
    fn at(&self, f: f32) -> Pos2 {
        let a = std::f32::consts::PI * (1.0 - f * SPAN);
        self.c + vec2(a.cos() * self.r.x, -a.sin() * self.r.y)
    }
    /// The place on the wire nearest to a point.
    fn of(&self, p: Pos2) -> f32 {
        let v = (p - self.c) / self.r;
        let mut a = (-v.y).atan2(v.x);
        if a < -std::f32::consts::FRAC_PI_2 {
            a = std::f32::consts::PI;
        }
        ((1.0 - a.max(0.0) / std::f32::consts::PI) / SPAN).clamp(0.0, 1.0)
    }
    fn part(&self, a: f32, b: f32) -> Path {
        let n = ((b - a) * 60.0).ceil().max(1.0) as usize;
        let pts: Vec<Pos2> = (0..=n)
            .map(|i| self.at(mix(a, b, i as f32 / n as f32)))
            .collect();
        Path::poly(&pts, false)
    }
}

impl Town {
    /// Draws the town into `view` (with at least `finer` pixels per point), with the camera already placed. Returns what stands where.
    fn picture(
        &mut self,
        ui: &Ui,
        cx: &mut Cx,
        view: Rect,
        eye: &Eye,
        max_mpx: f32,
        finer: f32,
    ) -> Shown {
        let palette = model::palette(cx.choice("season"));
        let shown = self.life.frame(cx, &palette, eye);
        if let Some(state) = cx.gpu {
            let mut size =
                crate::kit::gpu::pixels(view.size(), ui.pixels_per_point().max(finer), max_mpx);
            if self.want.0 != size {
                self.want = (size, cx.time);
            }
            let r = self.gpu.get_or_insert_with(|| Renderer::new(state));
            // While a window is being resized the picture keeps its pixels: new ones for every
            // size on the way would cost tens of megabytes each.
            if let Some(have) = r.size().filter(|h| *h != size)
                && cx.time - self.want.1 < RESIZED
            {
                size = have;
                cx.frame_in(RESIZED as f32, Pace::Full);
            }
            if let Some(t) = r.draw(&palette, size, shown.frame.clone()) {
                t.paint(ui.painter(), view);
            }
        } else {
            self.gpu = None;
            flat(ui.painter(), view, eye, &shown);
        }
        shown
    }

    /// A still picture of at most `max_mpx` million pixels, never larger than the graphics device
    /// takes.
    fn timber(
        &mut self,
        ui: &Ui,
        key: &str,
        size: egui::Vec2,
        max_mpx: f32,
        tag: u64,
        svg: impl FnOnce() -> String,
    ) -> Option<Baked> {
        let ppp = ui.pixels_per_point();
        let most = ui.input(|i| i.max_texture_side).min(4096) as f32 / ppp;
        let fit = (most / size.max_elem().max(1.0))
            .min((max_mpx * 1.0e6 / (size.x * size.y).max(1.0)).sqrt() / ppp)
            .min(1.0);
        self.art
            .get(ui, key, (size * fit).floor().max(vec2(1.0, 1.0)), tag, svg)
    }

    /// Moves the quay up to where it now belongs, and the ground in front of the camera with it.
    fn rise(&mut self, cx: &mut Cx, lay: &mut Lay) {
        let (whose, top) = &mut self.deck;
        let end = lay.quay.top();
        if *whose != Some(lay.st.rect) || top.get() < end {
            *whose = Some(lay.st.rect);
            top.put(end);
        }
        let more = top.to(cx, end, 0.1, 0.5) - end;
        if more > 0.0 {
            lay.quay = lay.quay.translate(vec2(0.0, more));
            if lay.roof {
                lay.focus.set_bottom(lay.focus.bottom() + more);
            }
        }
    }

    fn eye(&self, cx: &Cx, camera: Camera, small: bool) -> Eye {
        let light = cx.choice("quality") == "light";
        Eye {
            camera,
            sky: cx.choice("sky"),
            calm: cx.choice("water") == "calm",
            small,
            mirror: !light,
        }
    }

    /// The wire, its beads, and the sun or the moon on it.
    fn wire(&mut self, ui: &mut Ui, cx: &mut Cx, lay: &Lay, w: &Wire) -> f32 {
        let s = cx.story;
        let k = lay.st.k;
        let (full, _) = self.life.sun(s);
        let full = self.reach.to(cx, full, 0.25, 0.0005);
        let at = full * s.cursor();
        let key = format!("{}|{:.4}|{:.4}|{:?}|{:?}|{k}", s.rev, full, at, w.c, w.r);
        if self.wire.as_ref().is_none_or(|x| x.0 != key) {
            let mut ink = Ink::for_ui(ui);
            // The way still to go; a task that is over has none.
            if !over(s) {
                ink.dash(
                    &w.part(full, 1.0),
                    3.2 * k,
                    (0.1 * k, 9.0 * k),
                    0.0,
                    rgba(0x7a_5630, 0.42),
                    true,
                );
            }
            if at < full {
                ink.stroke(&w.part(at, full), 3.0 * k, rgba(0x7d_5320, 0.4));
            }
            ink.stroke(&w.part(0.0, at), 5.5 * k, rgb(0x7d_5320));
            ink.stroke(&w.part(0.0, at), 2.6 * k, rgb(0xea_b64c));
            let mut last = pos2(-1.0e4, 0.0);
            let shown = s.steps.iter().filter(|x| x.agent == 0).map(|x| (x, false));
            for (step, ahead) in shown.chain(s.ahead.iter().map(|x| (x, true))) {
                let q = w.at(full * s.axis.pos(step.start_ms));
                let bad = step.failed();
                if q.distance(last) < 9.0 * k && !bad {
                    continue;
                }
                last = q;
                let a = if ahead { 0.45 } else { 1.0 };
                let r = if ahead { 3.6 } else { 5.0 } * k;
                ink.fill(&Path::circle(q, r + 0.9 * k), rgba(0x5f_3d13, a));
                ink.fill(
                    &Path::circle(q, r - 0.7 * k),
                    if bad {
                        rgba(0xb5_301c, a)
                    } else {
                        rgba(0xff_e3a0, a)
                    },
                );
            }
            self.wire = Some((key, ink.into_mesh()));
        }
        if let Some((_, m)) = &self.wire {
            ui.painter().add(m.clone());
        }
        let flip = match cx.choice("sky") {
            "night" => 1.0,
            "follow" if finished(cx) => crate::kit::ease::both(cx.t01(s.mood_on, 1.1, 1.0)),
            _ => 0.0,
        };
        let co = (flip * std::f32::consts::PI).cos();
        let side = 72.0 * k;
        let (name, svg) = if co >= 0.0 {
            ("sun", wood::SUN)
        } else {
            ("moon", wood::MOON)
        };
        if let Some(b) = self
            .art
            .get(ui, name, vec2(side, side), 0, || svg.to_owned())
        {
            let turn = if co >= 0.0 {
                at * 3.8 * (1.0 - flip)
            } else {
                0.0
            };
            b.paint_turned(
                ui.painter(),
                w.at(at),
                vec2(side * co.abs().max(0.04), side),
                turn,
                Color32::WHITE,
            );
        }
        at
    }

    fn timeline(&mut self, ui: &mut Ui, cx: &mut Cx, lay: &Lay, w: &Wire, at: f32) {
        let s = cx.story;
        let k = lay.st.k;
        let full = self.reach.get().max(0.01);
        let area = Rect::from_min_max(
            w.c - w.r - vec2(36.0, 36.0) * k,
            pos2(w.c.x + w.r.x + 36.0 * k, w.c.y - w.r.y * 0.1),
        )
        .intersect(lay.focus);
        let r = crate::kit::drag(ui, area, "timeline", "Timeline");
        if (r.dragged() || r.clicked())
            && let Some(q) = r.interact_pointer_pos()
        {
            cx.scrub((w.of(q) / full).clamp(0.0, 1.0));
        }
        if s.mood == Mood::Empty {
            return;
        }
        // The clock hangs under the sun.
        let p = ui.painter();
        let sun = w.at(at);
        let size = (17.0 * k).max(12.0);
        let words = clock(s.elapsed_ms());
        let wide = crate::kit::text::width(p, &words, BIG, size) + 22.0 * k;
        let c = Rect::from_center_size(
            sun + vec2(0.0, 53.0 * k),
            vec2(wide.max(58.0 * k), size * 1.55),
        );
        panel(p, c, 6.0 * k, WOOD, WOOD_LIGHT, 0.0);
        crate::kit::text::put(
            p,
            c.center(),
            Align2::CENTER_CENTER,
            &words,
            BIG,
            size,
            CREAM,
        );
        if s.replay {
            let mid = pos2(w.c.x - 12.0 * k, w.c.y - w.r.y * 0.72);
            words::back_to_now(ui, cx, mid, k);
        }
    }
}

/// A plain picture for a machine without a graphics device: sky, sea, land and blocks.
fn flat(p: &Painter, view: Rect, eye: &Eye, shown: &Shown) {
    let cam = &eye.camera;
    let to = |x: f32, y: f32, z: f32| view.min + cam.point(glam::vec3(x, y, z)).to_vec2();
    let p = p.with_clip_rect(view.intersect(p.clip_rect()));
    let c = |c: [f32; 4]| {
        Color32::from_rgb(
            (c[0] * 255.0) as u8,
            (c[1] * 255.0) as u8,
            (c[2] * 255.0) as u8,
        )
    };
    let sea = Rect::from_min_max(pos2(view.left(), to(0.0, 0.0, -11.4).y), view.max);
    p.rect_filled(sea, 0.0, c(shown.frame.scene.deep));
    for isle in shown.frame.scene.isles {
        if isle[2] > 0.1 {
            let r = vec2(isle[2], isle[3] * 0.53) * cam.s;
            p.add(egui::Shape::ellipse_filled(
                to(isle[0], 0.0, isle[1]),
                r,
                rgb(0xf0_d6a2),
            ));
            p.add(egui::Shape::ellipse_filled(
                to(isle[0], 0.4, isle[1]),
                r * 0.9,
                rgb(0x86_b04f),
            ));
        }
    }
    for s in shown.signs.iter().rev().filter(|s| s.tone != Tone::Place) {
        let foot = view.min + cam.point(s.at).to_vec2() - vec2(0.0, 0.6 * cam.s);
        let high = (1.8 + life::rows(s.add as f32) * model::ROW) * 0.85 * cam.s;
        let r = Rect::from_min_max(
            foot - vec2(1.2 * cam.s, high),
            foot + vec2(1.2 * cam.s, 0.0),
        );
        p.rect_filled(r, 2.0, rgb(0xf2_c879));
        p.rect_filled(
            Rect::from_min_size(r.min - vec2(0.2, 0.5) * cam.s, vec2(2.8, 0.7) * cam.s),
            2.0,
            rgb(0xc4_502f),
        );
    }
    let s = cam.s;
    let foot = view.min + cam.point(shown.hero).to_vec2();
    p.rect_filled(
        Rect::from_min_max(foot - vec2(0.45, 1.3) * s, foot + vec2(0.45 * s, 0.0)),
        0.4 * s,
        rgb(0xf0_a91e),
    );
    p.circle_filled(foot - vec2(0.0, 1.5 * s), 0.38 * s, rgb(0xf3_cfa2));
    if shown.frame.scene.sea[2] > 0.5 {
        let foot = to(0.62, 0.6, 10.7);
        let top = foot - vec2(0.0, if eye.small { 5.0 } else { 10.6 } * s);
        p.line_segment([foot, top], (0.18 * s, CREAM));
        p.rect_filled(Rect::from_min_size(top, vec2(5.0, 2.8) * s), 2.0, NEED);
        put_fit(
            &p,
            top + vec2(2.5, 1.4) * s,
            Align2::CENTER_CENTER,
            "!",
            BIG,
            (2.4 * s).min(56.0),
            8.0,
            5.0 * s,
            Color32::WHITE,
        );
    }
}

impl Look for Town {
    fn full(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let steps = cx.story.steps.len() + cx.story.ahead.len();
        let mut lay = Lay::new(ui, rect, cx.small, cx.legend, steps);
        self.rise(cx, &mut lay);
        let k = lay.st.k;
        let whole = lay.camera(self.life.grown());
        let close = cx.choice("camera") == "close";
        let mut want = [whole.s, whole.cx, whole.cy];
        // When it is over nobody works any more, and the whole town is the thing to see.
        if close && !over(cx.story) {
            let (mut hero, mut zoom) = self.life.aim(cx.story);
            if cx.story.mood == Mood::Needs {
                // From the end of the pier to the top of the flag.
                (hero.y, zoom) = (5.4, 0.7);
            }
            let s = whole.s * (1.75 * zoom).clamp(1.2, 1.75);
            let to = Camera {
                s,
                cx: 0.0,
                cy: 0.0,
                ..whole
            }
            .point(hero);
            // A little low, so the wire and the sun have their sky.
            let mid = lay.focus.center() - lay.view.min + vec2(0.0, 34.0 * k);
            want = [s, mid.x - to.x, mid.y - to.y];
        }
        // The camera only glides when it has somewhere else to be, not when the window changes.
        let mut camera = whole;
        let near = [0.05, 0.4, 0.4];
        let mut got = [0.0; 3];
        for i in 0..3 {
            let base = [whole.s, whole.cx, whole.cy][i];
            got[i] = base + self.camera[i].to(cx, want[i] - base, 0.45, near[i]);
        }
        [camera.s, camera.cx, camera.cy] = got;
        if cx.choice("camera") == "drift" {
            let t = cx.flow as f32;
            let z = 1.0 + 0.035 * (1.0 - (t * 0.16).cos());
            camera.s *= z;
            camera.cx += (t * 0.11).sin() * 0.9 * camera.s;
            camera.cy += (t * 0.13).sin() * 0.35 * camera.s;
        }
        let horizon = lay.view.top() + camera.point(glam::vec3(0.0, 0.0, -11.4)).y;
        let light = cx.choice("quality") == "light";
        let day = self.life.day();
        sky(ui.painter(), lay.view, horizon, &day);
        let wire = Wire::new(
            &lay,
            lay.view.top() + whole.point(glam::vec3(0.0, 0.0, -11.4)).y,
        );
        let at = if close {
            0.0
        } else {
            self.wire(ui, cx, &lay, &wire)
        };
        let eye = self.eye(cx, camera, false);
        let shown = self.picture(
            ui,
            cx,
            lay.view,
            &eye,
            if light { PIXELS.1 } else { PIXELS.0 },
            0.1,
        );
        if close {
            // Houses reach up to the wire: mist keeps it readable.
            let d = self.life.day();
            let c = Color32::from_rgb(
                (d.top[0] * 255.0) as u8,
                (d.top[1] * 255.0) as u8,
                (d.top[2] * 255.0) as u8,
            );
            let f = lay.focus;
            let y = wire.c.y - wire.r.y * 0.35;
            let mut m = Mesh::default();
            for (y, a) in [(f.top(), 0.86), (mix(f.top(), y, 0.45), 0.62), (y, 0.0)] {
                m.colored_vertex(pos2(lay.view.left(), y), fade(c, a));
                m.colored_vertex(pos2(lay.view.right(), y), fade(c, a));
            }
            for i in [0, 2] {
                m.add_triangle(i, i + 1, i + 2);
                m.add_triangle(i + 1, i + 3, i + 2);
            }
            ui.painter().add(m);
        }
        let at = if close {
            self.wire(ui, cx, &lay, &wire)
        } else {
            at
        };
        self.timeline(ui, cx, &lay, &wire, at);
        let rafts = self.rafts(ui, cx, &lay);
        // Neither the plank with the name nor the sun and its clock may lie on a sign.
        let sun = Rect::from_center_size(wire.at(at) + vec2(0.0, 18.0 * k), vec2(62.0, 96.0) * k);
        let mut taken = vec![sun, words::name_plank(&lay)];
        taken.extend(rafts);
        if close {
            // What stands up there is out of the picture; its sign would hang in the sky.
            let mut top = lay.focus;
            top.set_bottom(top.top() + 104.0 * k);
            taken.push(top);
        }
        self.signs(ui, cx, &lay, &camera, &shown, &taken);
        self.name(ui, cx, &lay);
        self.board(ui, cx, &lay);
        self.quay(ui, cx, &lay);
        self.key(ui, cx, &lay);
        self.art.sweep(600);
    }

    fn hud(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        self.small(ui, rect, cx);
        self.art.sweep(600);
    }
}

/// It is done, and nothing after this moment is known.
fn finished(cx: &Cx) -> bool {
    cx.story.mood == Mood::Done && over(cx.story)
}

/// It has ended, one way or another, and nothing after this moment is known.
fn over(s: &Story) -> bool {
    matches!(s.mood, Mood::Done | Mood::Failed | Mood::Stopped) && s.ahead.is_empty()
}

/// Nothing was heard of the agent for a while, and no step runs that would explain it.
fn hushed(s: &Story) -> bool {
    s.mood == Mood::Working && s.quiet && matches!(s.now.kind, Kind::Think | Kind::Prompt)
}

/// What failed at the very end: the last piece of work.
fn culprit(s: &Story) -> Option<(usize, &Step)> {
    if s.mood != Mood::Failed {
        return None;
    }
    let (i, x) = s
        .steps
        .iter()
        .enumerate()
        .rev()
        .find(|(_, x)| x.kind.is_work())?;
    x.failed().then_some((i, x))
}

/// The one or two big words.
fn verb(s: &Story) -> String {
    match s.mood {
        Mood::Needs => "Needs you",
        Mood::Done => "Done",
        Mood::Failed => "Failed",
        Mood::Stopped => "Stopped",
        Mood::Empty => "Ready",
        Mood::Working if hushed(s) => "Quiet",
        Mood::Working if s.now.failed && s.now.kind == Kind::Run => "Failed",
        Mood::Working if s.now.kind == Kind::Prompt => "Thinking",
        Mood::Working => s.now.verb.as_str(),
    }
    .to_owned()
}

/// The last thing it did, and how long ago that ended ("Read worker.ts", "1:36 ago").
fn last_step(s: &Story) -> Option<(String, String)> {
    let x = s.steps.iter().rev().find(|x| x.kind.is_work())?;
    let ago = s.now_ms.saturating_sub(x.end_ms.unwrap_or(x.start_ms));
    Some((
        format!("{} {}", words::past(x), x.target)
            .trim_end()
            .to_owned(),
        format!("{} ago", clock(ago)),
    ))
}

/// What the big words say under "Editing": the words, and whether they are code.
fn subject(cx: &Cx) -> (String, bool) {
    let s = cx.story;
    let plain = |t: &str| (t.to_owned(), false);
    match s.mood {
        Mood::Empty => return plain("Waiting for your first request"),
        Mood::Needs => {
            return s.needs.as_ref().map_or_else(
                || plain(""),
                |n| (n.what.clone(), n.permission && n.step.is_some()),
            );
        }
        Mood::Done => {
            let t = &s.totals;
            return match t.tests {
                Some(x) if x.failed == 0 && x.passed > 0 => plain(&if x.passed == 1 {
                    "The test passes".to_owned()
                } else {
                    format!("All {} tests pass", x.passed)
                }),
                Some(x) if x.failed > 0 => {
                    plain(&format!("{} of {} tests fail", x.failed, x.total()))
                }
                _ if t.files > 0 => plain(&format!(
                    "{} file{} changed",
                    t.files,
                    if t.files == 1 { "" } else { "s" }
                )),
                _ if t.steps > 0 => plain(&format!(
                    "{} step{} taken",
                    t.steps,
                    if t.steps == 1 { "" } else { "s" }
                )),
                _ => plain("Here is the answer"),
            };
        }
        Mood::Stopped => return plain("You stopped this task"),
        Mood::Failed => {
            return match culprit(s) {
                Some((_, x)) if !x.target.is_empty() => {
                    (x.target.clone(), x.kind == Kind::Run || x.file.is_some())
                }
                _ => plain("It ended with an error"),
            };
        }
        // It counts as quiet after a minute and a half.
        Mood::Working if hushed(s) => return plain("Nothing new for over a minute"),
        Mood::Working => {}
    }
    if s.now.kind == Kind::Prompt {
        return plain("Getting started");
    }
    let code = matches!(s.now.kind, Kind::Read | Kind::Edit | Kind::Run | Kind::Web);
    match s.now_step() {
        Some(x) if matches!(x.kind, Kind::Read | Kind::Edit) && !x.full.is_empty() => {
            (x.full.clone(), true)
        }
        Some(x) if x.kind == Kind::Spawn => match x.spawned.and_then(|a| s.agents.get(a)) {
            Some(a) => plain(&format!("a helper: {}", a.name)),
            None => plain(&s.now.target),
        },
        _ => (s.now.target.clone(), code && !s.now.target.is_empty()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quay_takes_only_the_lines_it_needs() {
        assert_eq!(deck(0, 4, 6), 2);
        assert_eq!(deck(3, 4, 6), 2);
        assert_eq!(deck(9, 4, 6), 4);
        assert_eq!(deck(17, 4, 6), 6);
        assert_eq!(deck(5_000, 4, 6), 6);
        assert_eq!(deck(9, 2, 3), 3);
        assert_eq!(deck(4, 0, 0), 2);
    }
}
