//! Metro: a city metro map that draws itself.
//!
//! Every step is a station and its shape says what kind of step it was; helpers run on lines of
//! their own beside the main one. The enamel sign says what happens now, and the strip along the
//! bottom is the whole task with a train to drag. A failed command closes its station, and the way
//! round to the fix has a white core. Red is kept for one thing: the signal that stops the train
//! when the agent needs the user.
//!
//! [`plan`] finds the stations, [`route`] lays the map, [`sign`], [`strip`] and [`hud`] draw the
//! rest; this file puts them together and moves the trains.

mod draw;
mod hud;
mod plan;
mod route;
mod sign;
mod strip;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use egui::{Align2, Color32, Rect, Sense, Ui, Vec2, pos2, vec2};

use crate::host::{Cx, Look, LookAction, Pace};
use crate::kit::{
    Affine, Face, Glide, Ink, Paint, Path, Stage, blend, ease, fade, hit, rgb, rgba, text,
};
use crate::options::{OptDef, OptKind};
use crate::story::{Kind, Mood, Needs, Story};

pub use draw::own_line;
use draw::{BLACK, Cars, Duo, Fit, HEAVY, MONO, PITCH, Palette, Pen, SEMI, SIGNAL};
use plan::Plan;
use route::{Area, Form, Names, Net};
use sign::Kit;

/// What can be changed.
pub const OPTIONS: &[OptDef] = &[
    OptDef {
        key: "map",
        label: "Map paper",
        help: "The paper the map is printed on.",
        kind: OptKind::Choice(&[
            ("paper", "Paper white"),
            ("night", "Night"),
            ("cream", "Vintage cream"),
        ]),
    },
    OptDef {
        key: "line",
        label: "Main line",
        help: "The colour of the main agent's line. Red turns plum, because red is kept for when you are needed.",
        kind: OptKind::Colour,
    },
    OptDef {
        key: "sign",
        label: "Station sign",
        help: "The enamel of the sign that says what happens now.",
        kind: OptKind::Choice(&[
            ("blue", "Blue enamel"),
            ("black", "Black"),
            ("green", "Green"),
        ]),
    },
    OptDef {
        key: "route",
        label: "Route",
        help: "Straight lines with crisp bends, or long sweeping curves.",
        kind: OptKind::Choice(&[("angular", "Angular"), ("flowing", "Flowing")]),
    },
    OptDef {
        key: "names",
        label: "Station names",
        help: "Important ones are edits, commands, failures and where the train is. Point at a station to read any name.",
        kind: OptKind::Choice(&[("all", "All"), ("important", "Important"), ("none", "None")]),
    },
    OptDef {
        key: "river",
        label: "River and parks",
        help: "A river with a ferry, and parks, behind the lines.",
        kind: OptKind::Toggle(true),
    },
];
/// The fonts it draws with.
pub const FACES: &[Face] = &[BLACK, HEAVY, SEMI, MONO, draw::MONO_BOLD];

/// A train on its way, or at rest.
#[derive(Clone, Copy, Debug, Default)]
struct Ride {
    from: f32,
    to: f32,
    /// Where it was going, to notice a map laid anew.
    at: egui::Pos2,
    /// Seconds since it left.
    t: f32,
    dur: f32,
}

impl Ride {
    fn part(&self) -> f32 {
        if self.dur <= 0.0 {
            1.0
        } else {
            (self.t / self.dur).clamp(0.0, 1.0)
        }
    }
    fn q(&self) -> f32 {
        let t = self.part();
        let e = if t < 0.5 {
            4.0 * t * t * t
        } else {
            1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
        };
        self.from + (self.to - self.from) * e
    }
    fn there(&self) -> bool {
        self.t >= self.dur
    }
}

/// The map as it is laid now.
struct View {
    key: u64,
    plan: Plan,
    net: Net,
}

/// The look's state.
#[derive(Default)]
pub struct Metro {
    kit: Kit,
    cars: Cars,
    view: Option<View>,
    rides: HashMap<String, Ride>,
    /// A helper the sign follows.
    follow: Option<String>,
    cam: Glide,
    /// Where the user moved a long map to; `None`: with the newest station.
    held: Option<f32>,
    /// Where the kept drawing of the map was drawn.
    drawn_at: f32,
    /// Seconds since the map was laid anew.
    laid: f32,
    task: u64,
    widths: HashMap<(String, bool, bool), f32>,
    widths_for: u32,
    /// The last question, and whether it was on show at the last frame: its board leaves after it.
    asked: Option<Needs>,
    row: hud::Row,
    /// What stands at the foot of the map besides the lines: the key and the helpers' lines.
    foot: Vec<Rect>,
}

/// Where everything goes, in units.
struct Plot {
    /// Height of the map.
    h: f32,
    margin: f32,
    brand: f32,
    title: Rect,
    title_max: f32,
    sign: Rect,
    /// Width of a sign unit in map units.
    sign_k: f32,
    tall: bool,
}

impl Plot {
    fn new(w: f32, full: f32) -> Plot {
        let h = full - if full < 660.0 { 66.0 } else { 74.0 };
        let tall = w < full * 1.02;
        let slim = w < 1100.0;
        let margin = if slim { 34.0 } else { 56.0 };
        let brand = if full < 700.0 { 22.0 } else { 34.0 };
        let below = brand + 34.0;
        if tall {
            let title =
                Rect::from_min_size(pos2(margin - 1.0, below), vec2(w - 2.0 * margin, 104.0));
            let sw = w - 2.0 * (margin - 14.0);
            let sh = (sw * 0.6).min(h * 0.38);
            let sign =
                Rect::from_min_size(pos2(margin - 14.0, title.bottom() + 16.0), vec2(sw, sh));
            return Plot {
                h,
                margin,
                brand,
                title,
                title_max: 46.0,
                sign,
                sign_k: (sw / 640.0).min(sh / 380.0),
                tall,
            };
        }
        let right = if slim { 24.0 } else { 40.0 };
        let sw = (w * 0.4445).clamp(400.0, 820.0);
        let sh = (sw * 0.678).min(h * 0.526).max(236.0);
        let top = if slim { 22.0 } else { 30.0 };
        let sign = Rect::from_min_size(pos2(w - right - sw, top), vec2(sw, sh));
        let tw = (sign.left() - margin - if slim { 164.0 } else { 270.0 }).min(640.0);
        let title = Rect::from_min_size(
            pos2(margin - 1.0, below),
            vec2(tw, if full < 700.0 { 92.0 } else { 152.0 }),
        );
        Plot {
            h,
            margin,
            brand,
            title,
            title_max: 49.0,
            sign,
            sign_k: (sw / 640.0).min(sh / 434.0),
            tall,
        }
    }
}

/// Points per unit: small windows get smaller units, but not so small that words cannot be read.
fn stage(ui: &Ui, rect: Rect) -> Stage {
    let fit = (rect.width() / 1440.0).min(rect.height() / 900.0).max(0.05);
    let k = if fit < 1.0 {
        fit.powf(0.55).max(0.6)
    } else {
        fit
    };
    // A narrow window is short of width, not of height.
    let k = k.min(rect.width() / 860.0).max(0.4);
    Stage::fit(ui, rect, rect.width() / k, rect.height() / k)
}

impl Look for Metro {
    fn full(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let pal = Palette::new(cx);
        let st = stage(ui, rect);
        let mut plot = Plot::new(st.w, st.h);
        let story = cx.story;
        if plot.tall {
            // A short title leaves its room to the sign.
            let used = self.title_height(&st, &plot, story);
            let spare = (plot.title.height() - used - 10.0).clamp(0.0, 60.0);
            plot.sign.min.y -= spare;
            plot.sign.max.y -= spare * 0.5;
        }
        if self.task != story.task_id {
            self.task = story.task_id;
            self.held = None;
            self.follow = None;
        }
        self.ground(ui, &st, &plot, &pal, story, cx);
        let title_h = self.title(ui, &st, &plot, &pal, story);
        let area = self.lay(ui, &st, &plot, title_h, cx);
        let follow = self.following(story);
        self.map(ui, &st, &plot, &area, &pal, cx);
        self.lists(ui, &st, &plot, &area, title_h, &pal, cx);

        let board = self.board(&st, &plot);
        // How far it may grow: "Back to now" stays clear.
        let grow = (
            st.p(plot.margin * 0.5, 0.0).x,
            st.p(0.0, plot.h - if story.replay { 84.0 } else { 30.0 }).y,
        );
        let asking = story.needs.as_ref().filter(|_| story.mood == Mood::Needs);
        let leaving = match (asking, &self.asked) {
            (None, Some(_)) if story.mood_on < 0.45 && !cx.jump => {
                Some(cx.t01(story.mood_on, 0.0, 0.45))
            }
            _ => None,
        };
        if asking.is_none() {
            let say = sign::say(story, follow);
            let r = st.r(
                plot.sign.left(),
                plot.sign.top(),
                plot.sign.width(),
                plot.sign.height(),
            );
            sign::sign(ui, r, st.k * plot.sign_k, &say, &pal, &mut self.kit, cx);
        }
        self.frame(ui, &st, &plot, &pal, cx);
        if let Some(n) = asking {
            self.veil(
                ui,
                &st,
                &plot,
                &pal,
                0.66 * ease::out(cx.t01(n.on, 0.0, 0.4)),
            );
            self.held_train(ui, &st, &plot, &pal, cx);
            sign::stop(
                ui,
                board,
                grow,
                st.p(0.0, plot.h - 28.0).y,
                n,
                0.0,
                &mut self.kit,
                cx,
            );
            if self.asked.as_ref().is_none_or(|a| a.what != n.what) {
                self.asked = Some(n.clone());
            }
        } else if let Some(leaving) = leaving.filter(|l| *l < 1.0) {
            self.veil(ui, &st, &plot, &pal, 0.66 * (1.0 - leaving));
            if let Some(n) = self.asked.clone() {
                sign::stop(
                    ui,
                    board,
                    grow,
                    st.p(0.0, plot.h - 28.0).y,
                    &n,
                    leaving,
                    &mut self.kit,
                    cx,
                );
            }
        } else {
            self.asked = None;
        }
        let band = Rect::from_min_max(st.p(0.0, plot.h), rect.max);
        strip::strip(
            ui,
            band,
            st.k,
            plot.margin,
            &pal,
            &mut self.kit,
            &self.cars,
            cx,
        );
        if story.replay {
            let size = st.font(17.0, 12.0);
            let w = text::width(ui.painter(), "Back to now", HEAVY, size) + 34.0 * st.k;
            let h = (size * 2.2).max(26.0);
            let r = self.back_spot(&st, &plot, vec2(w, h) / st.k);
            let r = st.r(r.left(), r.top(), r.width(), r.height());
            if pill(
                ui,
                r,
                "Back to now",
                size,
                pal.sign,
                Color32::WHITE,
                &pal,
                st.k,
            ) {
                cx.act(LookAction::GoLive);
            }
        }
    }

    fn hud(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let pal = Palette::new(cx);
        hud::hud(ui, rect, &pal, &mut self.kit, &self.cars, &mut self.row, cx);
    }
}

/// A round button with words on it.
#[allow(clippy::too_many_arguments)]
fn pill(
    ui: &mut Ui,
    r: Rect,
    label: &str,
    size: f32,
    c: Color32,
    on: Color32,
    pal: &Palette,
    k: f32,
) -> bool {
    let h = hit(ui, r, label, label);
    let mut ink = Ink::for_ui(ui);
    let c = if h.hovered() { blend(c, on, 0.14) } else { c };
    ink.fill(
        &Path::rounded(r.translate(vec2(1.5, 3.5) * k), r.height() / 2.0),
        fade(pal.shade, 1.8),
    );
    ink.fill(&Path::rounded(r, r.height() / 2.0), c);
    ink.stroke(
        &Path::rounded(r.shrink(2.5 * k), r.height() / 2.0 - 2.5 * k),
        1.6 * k,
        fade(on, 0.85),
    );
    ink.paint(ui.painter());
    text::put(
        ui.painter(),
        r.center() + vec2(0.0, size * 0.05),
        Align2::CENTER_CENTER,
        label,
        HEAVY,
        size,
        on,
    );
    h.clicked()
}

impl Metro {
    fn following(&mut self, story: &Story) -> Option<usize> {
        let id = self.follow.as_ref()?;
        let at = story.agents.iter().position(|a| a.id == *id);
        match at {
            Some(i) if story.busy() && story.agents[i].off.is_none_or(|o| o < 2.0) => Some(i),
            _ => {
                self.follow = None;
                None
            }
        }
    }

    /// Where the red board goes: over the sign, a little bigger.
    fn board(&self, st: &Stage, plot: &Plot) -> Rect {
        let s = plot.sign;
        let k = plot.sign_k;
        let r = if plot.tall {
            Rect::from_min_max(s.min - vec2(4.0, 6.0), s.max + vec2(4.0, 26.0))
        } else {
            Rect::from_min_max(
                s.min - vec2(48.0 * k, 4.0),
                s.max + vec2(16.0 * k, 36.0 * k),
            )
        };
        st.r(r.left(), r.top(), r.width(), r.height())
    }

    fn veil(&self, ui: &Ui, st: &Stage, plot: &Plot, pal: &Palette, a: f32) {
        ui.painter()
            .rect_filled(st.r(0.0, 0.0, st.w, plot.h), 0.0, fade(pal.ground, a));
    }

    /// Paper, grid, river, parks and folds.
    fn ground(
        &mut self,
        ui: &Ui,
        st: &Stage,
        plot: &Plot,
        pal: &Palette,
        story: &Story,
        cx: &mut Cx,
    ) {
        let p = ui.painter();
        let river = cx.on("river");
        let (w, h) = (st.w, plot.h);
        let route = river_path(w, plot);
        let id = draw::key(&(
            draw::bits(st.rect),
            pal.ground.to_array(),
            river,
            &story.project,
            w.to_bits(),
        ));
        let mesh = self.kit.keep.get("ground", id, p, |ink| {
            ink.fill(&Path::rect(st.rect), pal.ground);
            let bar = |x: f32, y: f32, w: f32, h: f32| Path::rect(st.r(x, y, w, h));
            let mut x = 90.0;
            while x < w {
                ink.fill(&bar(x - 0.75, 0.0, 1.5, h), pal.grid);
                x += 90.0;
            }
            let mut y = 90.0;
            while y < h {
                ink.fill(&bar(0.0, y - 0.75, w, 1.5), pal.grid);
                y += 90.0;
            }
            if river {
                parks(ink, st, plot, pal);
                let on_stage = route.map(|p| st.p(p.x, p.y));
                ink.stroke_flat(&on_stage, st.s(132.0), pal.water);
                ink.stroke_flat(&on_stage, st.s(92.0), pal.shallow);
                if !plot.tall && !story.project.is_empty() && text::has_all(SEMI, &story.project) {
                    // The project's name runs down the river, as on a printed map.
                    let l = text::outline(SEMI, &story.project, 34.0, 0.6);
                    let k = (200.0 * h / 826.0 / l.width.max(1.0)).min(1.0);
                    let m = Affine::skew_x(-0.2)
                        .then(Affine::scale(k, k))
                        .then(Affine::turn(std::f32::consts::FRAC_PI_2))
                        .then(Affine::shift(vec2(river_x(w, plot) - 9.0, 52.0)))
                        .then(Affine::scale(st.k, st.k))
                        .then(Affine::shift(st.rect.min.to_vec2()));
                    ink.fill(&l.path.transform(&m), pal.bank);
                }
            }
            for i in [1.0, 2.0] {
                let x = w * i / 3.0;
                let (a, b) = if pal.night {
                    (rgba(0, 0.22), rgba(0xff_ffff, 0.035))
                } else {
                    (rgba(0x23_404f, 0.055), rgba(0xff_ffff, 0.45))
                };
                let (l, r) = (st.r(x - 22.0, 0.0, 22.0, h), st.r(x, 0.0, 22.0, h));
                ink.fill(
                    &Path::rect(l),
                    Paint::Linear {
                        from: l.left_top(),
                        to: l.right_top(),
                        a: Color32::TRANSPARENT,
                        b: a,
                    },
                );
                ink.fill(
                    &Path::rect(r),
                    Paint::Linear {
                        from: r.left_top(),
                        to: r.right_top(),
                        a: b,
                        b: Color32::TRANSPARENT,
                    },
                );
            }
        });
        p.add(mesh);
        if river {
            // The ferry, for company while the agent works.
            let track =
                route::Track::new(route.flatten(0.5).into_iter().flat_map(|p| p.pts).collect());
            let q = (372.0 + cx.flow as f32 * 9.0) % track.len().max(1.0);
            let (at, d) = track.at(q);
            let at = st.p(at.x + d.y.abs() * 34.0, at.y);
            let mut ink = Ink::for_ui(ui);
            let hull = Path::svg("M-17-7H8Q17-4 19 0 17 4 8 7H-17Z");
            let mut pen = Pen {
                ink: &mut ink,
                at: at + st.v(3.0, 4.0),
                k: st.k,
                turn: d.angle(),
            };
            pen.fill(&hull, fade(pal.bank, 0.35));
            pen.at = at;
            pen.both(
                &hull,
                if pal.night {
                    rgb(0xdb_e8ee)
                } else {
                    Color32::WHITE
                },
                2.4,
                pal.bank,
            );
            pen.fill(
                &Path::rounded(Rect::from_min_size(pos2(-11.0, -3.5), vec2(13.0, 7.0)), 1.5),
                pal.bank,
            );
            ink.paint(p);
        }
    }

    fn title_height(&mut self, st: &Stage, plot: &Plot, story: &Story) -> f32 {
        let Some((t, fit)) = title_fit(st, plot, story) else {
            return 0.0;
        };
        if text::has_all(BLACK, t) {
            self.kit
                .words
                .set(t, plot.title.size() * st.k, &fit)
                .height()
                / st.k
        } else {
            plot.title.height()
        }
    }

    /// The name of the look and what was asked. Returns the bottom of it.
    fn title(&mut self, ui: &Ui, st: &Stage, plot: &Plot, pal: &Palette, story: &Story) -> f32 {
        let p = ui.painter();
        let mut ink = Ink::for_ui(ui);
        let y = plot.brand + 13.0;
        let x = plot.margin;
        ink.fill(&Path::rect(st.r(x, y - 4.0, 34.0, 8.0)), pal.main);
        let mut pen = Pen {
            ink: &mut ink,
            at: st.p(x + 17.0, y),
            k: st.k,
            turn: 0.0,
        };
        pen.both(
            &Path::rounded(
                Rect::from_center_size(egui::Pos2::ZERO, Vec2::splat(17.0)),
                3.0,
            ),
            pal.hole,
            4.5,
            pal.ink,
        );
        ink.paint(p);
        let size = st.font(21.0, 12.0).min(58.0);
        text::put(
            p,
            st.p(x + 44.0, y + 1.0),
            Align2::LEFT_CENTER,
            "GlassBox",
            BLACK,
            size,
            pal.ink,
        );
        let Some((t, fit)) = title_fit(st, plot, story) else {
            return plot.title.top() + 40.0;
        };
        let r = st.r(
            plot.title.left(),
            plot.title.top(),
            plot.title.width(),
            plot.title.height(),
        );
        if text::has_all(BLACK, t) {
            let words = &mut self.kit.words;
            let set = words.set(t, r.size(), &fit);
            let id = draw::key(&(t, draw::bits(r), pal.ink.to_array()));
            let m = self.kit.keep.get("title", id, p, |ink| {
                words.ink(ink, &set, &fit, r.min, pal.ink)
            });
            p.add(m);
            plot.title.top() + set.height() / st.k
        } else {
            let b = draw::Big::new(p, &mut self.kit.words, t, r, &fit, pal.ink, false);
            b.paint(p, Vec2::ZERO, 1.0);
            plot.title.top() + b.height() / st.k
        }
    }

    /// Lays the map when what it shows changed.
    fn lay(&mut self, ui: &Ui, st: &Stage, plot: &Plot, title: f32, cx: &mut Cx) -> Area {
        let story = cx.story;
        let font = st.font(18.0 * cx.small, 11.0) / st.k;
        let key_h = if cx.legend { 34.0 } else { 6.0 };
        let top = plot.sign.bottom() + if plot.tall { 26.0 } else { 24.0 };
        let bottom = plot.h - 14.0;
        let start = if plot.tall {
            pos2(plot.margin + 34.0, top + 26.0)
        } else {
            pos2(plot.margin + 40.0, (title + 58.0).max(plot.h * 0.2))
        };
        let hi = bottom - 96.0;
        let level = (plot.h * 0.765).clamp((top + 118.0).min(hi), hi);
        let mut keep = vec![
            plot.sign.expand(10.0),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(plot.title.right(), title + 4.0)),
        ];
        if cx.legend {
            keep.push(Rect::from_min_max(
                pos2(0.0, plot.h - 46.0),
                pos2(st.w * 0.46, plot.h),
            ));
        }
        let mut files = files_box(plot, start);
        if story.files.len() == 1 {
            // The heading and one row.
            files.max.y = files.max.y.min(files.top() + 34.0 + file_row(st, cx.small));
        }
        if !story.files.is_empty() && files.height() > 50.0 {
            keep.push(files);
        }
        if story.totals.helpers > 0 {
            keep.push(ticker_box(st, plot));
        }
        let area = Area {
            w: st.w,
            start,
            level,
            top,
            bottom,
            keep,
            flowing: cx.choice("route") == "flowing",
            font,
            small: (12.5 / (font * st.k)).clamp(0.78, 1.0),
            names: match cx.choice("names") {
                "important" => Names::Important,
                "none" => Names::None,
                _ => Names::All,
            },
        };
        let key = draw::key(&(
            story.rev,
            st.w.to_bits(),
            st.h.to_bits(),
            st.k.to_bits(),
            font.to_bits(),
            title.to_bits(),
            (area.flowing, cx.choice("names"), cx.legend),
        ));
        self.laid = if cx.jump || self.view.is_none() {
            10.0
        } else {
            self.laid + cx.dt
        };
        if self.view.as_ref().is_some_and(|v| v.key == key) {
            return area;
        }
        let size = font * st.k;
        if self.widths_for != size.to_bits() || self.widths.len() > 4000 {
            self.widths.clear();
            self.widths_for = size.to_bits();
        }
        let long = Area {
            bottom: plot.h - 12.0 - key_h - low_room(plot, top, story),
            keep: Vec::new(),
            ..area.clone()
        };
        let (plan, mut net) = route::best(|f| plan::plan(story, f), &area, &long);
        let used = if net.form == Form::Long { &long } else { &area };
        let now: Vec<usize> = story
            .agents
            .iter()
            .filter(|a| a.is_main() || !a.done())
            .filter_map(|a| plan.of_step.get(a.step?).copied())
            .collect();
        let plates: Vec<String> = story.agents.iter().map(|a| plate(story, a)).collect();
        let widths = std::cell::RefCell::new(&mut self.widths);
        let p = ui.painter();
        let measure = |t: &str, bold: bool, k: f32| {
            let less = k < 1.0;
            let mut w = widths.borrow_mut();
            if let Some(w) = w.get(&(t.to_owned(), bold, less)) {
                return *w;
            }
            let v = if bold {
                text::width(p, t, HEAVY, size * k)
            } else {
                text::width(p, t, SEMI, (size * k * route::NOTE).max(11.0))
            } / st.k;
            w.insert((t.to_owned(), bold, less), v);
            v
        };
        route::label(&mut net, &plan, used, &now, &plates, &measure);
        // Laid anew: the old stations are somewhere else.
        if let Some(old) = &self.view {
            let moved = old.net.form != net.form
                || old
                    .net
                    .nodes
                    .iter()
                    .zip(&net.nodes)
                    .any(|(a, b)| a.pos.distance(b.pos) > 4.0 && a.q > 0.0 && b.q > 0.0);
            if moved {
                self.laid = 0.0;
            }
        }
        self.view = Some(View { key, plan, net });
        area
    }
}

/// What was asked, and how big it may be.
fn title_fit<'a>(st: &Stage, plot: &Plot, story: &'a Story) -> Option<(&'a str, Fit)> {
    let t = [&story.prompt, &story.title, &story.project]
        .into_iter()
        .find(|t| !t.is_empty())?;
    let n = t.chars().count();
    let max = if n > 110 {
        28.0
    } else if n > 70 {
        38.0
    } else {
        plot.title_max
    };
    let rows = if plot.tall { 2 } else { 4 };
    Some((
        t,
        Fit {
            face: BLACK,
            max: max * st.k,
            min: 22.0 * st.k,
            lead: 1.02,
            gap: -0.024,
            rows,
        },
    ))
}

/// A line's name plate. A helper that was still at work when the user stopped it is not done.
fn plate(story: &Story, a: &crate::story::Agent) -> String {
    if !a.done() {
        return plan::shorten(&a.name, 18);
    }
    let n = plan::shorten(&a.name, 12);
    if story.mood == Mood::Stopped && a.end_ms == story.end_ms {
        format!("{n} stopped")
    } else {
        format!("{n} done")
    }
}

fn river_x(w: f32, plot: &Plot) -> f32 {
    let gap = plot.sign.left() - plot.title.right();
    if plot.tall {
        w * 0.3
    } else {
        plot.sign.left() - if gap < 200.0 { 108.0 } else { 148.0 }
    }
}

/// The middle of the river.
fn river_path(w: f32, plot: &Plot) -> Path {
    let x = river_x(w, plot);
    let k = plot.h / 826.0;
    let (a, b) = (236.0 * k, 276.0 * k);
    let mut p = Path::new();
    p.to(pos2(x, -80.0))
        .line(pos2(x, a))
        .quad(pos2(x, a + 46.0), pos2(x + 33.0, a + 79.0));
    p.line(pos2(x + b + 1.0, a + 46.0 + b));
    p.quad(
        pos2(x + b + 34.0, a + b + 79.0),
        pos2(x + b + 34.0, a + b + 125.0),
    )
    .line(pos2(x + b + 34.0, plot.h + 80.0));
    p
}

fn parks(ink: &mut Ink, st: &Stage, plot: &Plot, pal: &Palette) {
    let (w, h) = (st.w, plot.h);
    // Corners cut at 45 degrees, like everything on this map.
    let mut park = |x: f32, y: f32, pw: f32, ph: f32, cut: f32, seed: u32, trees: u32| {
        let c = [
            pos2(x + cut, y),
            pos2(x + pw - cut * 0.4, y),
            pos2(x + pw, y + cut * 0.4),
            pos2(x + pw, y + ph - cut),
            pos2(x + pw - cut, y + ph),
            pos2(x + cut * 0.4, y + ph),
            pos2(x, y + ph - cut * 0.4),
            pos2(x, y + cut),
        ];
        let p = Path::poly(&c.map(|p| st.p(p.x, p.y)), true);
        ink.fill(&p, pal.park);
        ink.stroke(&p, st.s(14.0), pal.park);
        let tree = blend(pal.park, pal.bank, 0.16);
        for i in 0..trees {
            let u = crate::kit::hash01(seed + i * 2);
            let v = crate::kit::hash01(seed + i * 2 + 1);
            let at = st.p(x + pw * (0.14 + 0.72 * u), y + ph * (0.2 + 0.6 * v));
            ink.fill(
                &Path::circle(at, st.s(4.0 + 3.5 * crate::kit::hash01(seed + 90 + i))),
                tree,
            );
        }
    };
    if plot.tall {
        park(w * 0.72, h * 0.6, w * 0.24, 110.0, 40.0, 5, 7);
        park(-30.0, h * 0.86, 190.0, 90.0, 40.0, 40, 0);
    } else {
        park(
            w - 236.0,
            plot.sign.bottom() + 66.0,
            270.0,
            128.0,
            44.0,
            5,
            7,
        );
        park(-30.0, h * 0.42, 150.0, 124.0, 44.0, 40, 0);
        park(w * 0.335, h - 120.0, 172.0, 150.0, 40.0, 77, 7);
    }
}

/// Room kept under a long line for the files, in a window that is high enough.
fn low_room(plot: &Plot, top: f32, story: &Story) -> f32 {
    if plot.tall && !story.files.is_empty() && plot.h - top > 430.0 {
        190.0
    } else {
        0.0
    }
}

/// Where the list of files goes on a poster: under the slope.
fn files_box(plot: &Plot, start: egui::Pos2) -> Rect {
    let x = plot.margin;
    let w = 278.0;
    let top = start.y + (x + w + 92.0 - start.x);
    Rect::from_min_max(pos2(x, top.min(plot.h - 40.0)), pos2(x + w, plot.h - 50.0))
}

/// Where the helpers' ticker goes on a poster.
fn ticker_box(st: &Stage, plot: &Plot) -> Rect {
    let w = (st.w * 0.362).min(520.0);
    let x = (st.w * 0.414).max(plot.margin + 300.0);
    Rect::from_min_size(
        pos2(x, plot.h - 85.0),
        vec2(w.min(st.w - x - plot.margin), 66.0),
    )
}

impl Metro {
    /// Where "Back to now" stands: at the right, or further left when a train, a name or something
    /// else is there.
    fn back_spot(&self, st: &Stage, plot: &Plot, size: egui::Vec2) -> Rect {
        let first = Rect::from_min_size(
            pos2(st.w - plot.margin - size.x, plot.h - 16.0 - size.y),
            size,
        );
        let Some(view) = &self.view else { return first };
        let cam = vec2(self.cam.get(), 0.0);
        let clear = |r: &Rect| {
            if self.foot.iter().any(|o| o.intersects(r.expand(10.0))) {
                return false;
            }
            // On the map.
            let r = route::Tilted::flat(r.translate(cam).expand(4.0));
            let on = |l: &route::Line| l.track.pts.windows(2).any(|w| r.near(w[0], w[1], 28.0));
            let named = |l: &route::Label| {
                l.rows
                    .iter()
                    .any(|o| r.hits(&route::Tilted::new(o.at, o.size, l.angle)))
            };
            !view.net.lines.iter().any(on) && !view.net.labels.iter().any(named)
        };
        let steps = ((st.w * 0.6) / 24.0) as usize;
        (0..steps)
            .map(|i| first.translate(vec2(-24.0 * i as f32, 0.0)))
            .find(clear)
            .unwrap_or(first)
    }

    /// Files, the key, and what the helpers do right now.
    #[allow(clippy::too_many_arguments)]
    fn lists(
        &mut self,
        ui: &mut Ui,
        st: &Stage,
        plot: &Plot,
        area: &Area,
        title: f32,
        pal: &Palette,
        cx: &mut Cx,
    ) {
        let story = cx.story;
        self.foot.clear();
        let Some(view) = &self.view else { return };
        let long = view.net.form == Form::Long;
        let low = view.net.reach.1;
        let has_core = !view.net.cores.is_empty();
        let ticker = story.totals.helpers > 0 && story.busy();
        let mut room = if !long {
            files_box(plot, area.start)
        } else if plot.tall {
            // Above "Back to now" while looking back.
            let foot = plot.h
                - if story.replay {
                    64.0
                } else if cx.legend {
                    46.0
                } else {
                    18.0
                };
            Rect::from_min_max(
                pos2(plot.margin, foot - low_room(plot, area.top, story)),
                pos2(st.w - plot.margin, foot),
            )
        } else {
            // On this side of the river, whose name stands there.
            let right = if cx.on("river") {
                river_x(st.w, plot) - 70.0
            } else {
                plot.sign.left() - 40.0
            };
            Rect::from_min_max(
                pos2(plot.margin, title + 26.0),
                pos2(right, area.top - 10.0),
            )
        };
        if ticker {
            let n = story.totals.helpers.min(3);
            let r = if long {
                let h = 33.0 * n as f32;
                let r = Rect::from_min_max(
                    pos2(room.left(), room.bottom() - h - 4.0),
                    pos2(room.right(), room.bottom() - 4.0),
                );
                if room.height() > h + 90.0 {
                    room.max.y -= h + 20.0;
                } else {
                    room = Rect::NOTHING;
                }
                r
            } else {
                ticker_box(st, plot)
            };
            let clear = if long {
                r.top() > title + 10.0
            } else {
                low + 22.0 < r.top()
            };
            if r.width() > 240.0 && clear && r.is_positive() {
                self.foot.push(r);
                self.ticker(ui, st, r, if long { n } else { n.min(2) }, pal, cx);
            }
        }
        if room.is_positive() && room.height() > 50.0 && !story.files.is_empty() {
            files(ui, st, room, pal, story, cx.small);
        }
        if cx.legend {
            let r = key(ui, st, plot, pal, story, has_core, cx.small);
            self.foot.push(r);
        }
    }

    /// A line of each helper's own work, on diodes.
    fn ticker(&mut self, ui: &mut Ui, st: &Stage, r: Rect, n: usize, pal: &Palette, cx: &mut Cx) {
        let story = cx.story;
        let id = draw::led(ui.ctx(), &mut self.kit.led);
        let p = ui.painter().clone();
        let box_ = st.r(r.left(), r.top(), r.width(), r.height());
        draw::soft_shadow(
            &p,
            box_.translate(st.v(2.0, 6.0)),
            st.s(7.0),
            st.s(12.0),
            rgba(0x14_3246, 0.32),
        );
        draw::panel(&p, box_, st.s(7.0), id, st.k);
        let size = st.font(14.5, 11.0);
        let row = box_.height() / n as f32;
        let at_work: Vec<(usize, &crate::story::Agent)> =
            story.helpers().filter(|(_, a)| !a.done()).collect();
        let shown = &at_work[at_work.len().saturating_sub(n)..];
        let names: Vec<String> = shown
            .iter()
            .map(|(_, a)| plan::shorten(&a.name, 14))
            .collect();
        let wide = names
            .iter()
            .map(|n| text::width(&p, n, HEAVY, size))
            .fold(0.0, f32::max)
            + st.s(16.0);
        for (i, (a, agent)) in shown.iter().enumerate() {
            let y = box_.top() + row * (i as f32 + 0.5);
            let tag = Rect::from_min_size(
                pos2(box_.left() + st.s(8.0), y - size * 0.76),
                vec2(wide, size * 1.52),
            );
            let c = pal.line(*a);
            p.rect_filled(tag, st.s(4.0), c);
            text::put(
                &p,
                tag.center() + vec2(0.0, size * 0.05),
                Align2::CENTER_CENTER,
                &names[i],
                HEAVY,
                size,
                draw::on(c),
            );
            let step = agent.step.and_then(|s| story.steps.get(s));
            let code = agent
                .code
                .and_then(|c| story.codes.get(c))
                .filter(|c| c.step == agent.step && step.is_some_and(crate::story::Step::open));
            let words = match (code, step) {
                (Some(c), _) => {
                    let (head, _) = c.head();
                    let line = (0..=head)
                        .rev()
                        .filter_map(|i| c.shown(i))
                        .map(str::trim)
                        .find(|l| !l.is_empty());
                    format!("{}\u{258c}", line.unwrap_or(&c.name))
                }
                (None, Some(s)) if s.open() => format!("{} {}", s.verb, s.target),
                (None, Some(s)) if s.active && s.kind == Kind::Run => {
                    format!("{} {}", s.target, s.result)
                }
                (None, Some(s)) if s.active => {
                    format!("{} {} {}", sign::did(s), s.target, s.result)
                }
                (None, Some(s)) if !s.target.is_empty() => format!("Thinking, after {}", s.target),
                (None, Some(_)) => "Thinking".to_owned(),
                (None, None) => agent.task.clone(),
            };
            let x = tag.right() + st.s(12.0);
            let room = box_.right() - st.s(10.0) - x;
            let words = words.trim();
            let fits = (room / text::width(&p, "0", draw::MONO_BOLD, size).max(1.0)) as usize;
            let long = words.chars().count();
            let words = match code {
                // What is being typed stays in sight.
                Some(_) if long > fits => format!(
                    "\u{2026}{}",
                    words
                        .chars()
                        .skip(long + 1 - fits.max(1))
                        .collect::<String>()
                ),
                _ if long > fits && words.starts_with("Thinking") => "Thinking".to_owned(),
                _ => text::fit(&p, words, draw::MONO_BOLD, size, size, room).0,
            };
            text::put(
                &p,
                pos2(x, y + size * 0.05),
                Align2::LEFT_CENTER,
                &words,
                draw::MONO_BOLD,
                size,
                draw::AMBER,
            );
            let all = Rect::from_min_max(
                pos2(box_.left(), y - row / 2.0),
                pos2(box_.right(), y + row / 2.0),
            );
            if hit(ui, all, ("ticker", *a), &format!("Follow {}", agent.name)).clicked() {
                self.pick(&agent.id);
            }
        }
    }

    fn pick(&mut self, id: &str) {
        self.follow = if id.is_empty() || self.follow.as_deref() == Some(id) {
            None
        } else {
            Some(id.to_owned())
        };
    }
}

/// The height of a row of the files, in units.
fn file_row(st: &Stage, small: f32) -> f32 {
    (24.0_f32).max(st.font(16.5 * small, 11.0) * 1.42 / st.k)
}

/// The files, as an index printed on the map.
fn files(ui: &Ui, st: &Stage, r: Rect, pal: &Palette, story: &Story, small: f32) {
    let p = ui.painter();
    let size = st.font(16.5 * small, 11.0);
    let row = file_row(st, small);
    let least = 214.0_f32.max(size * 13.0 / st.k).min(r.width());
    let gap = 28.0;
    let rows = (((r.height() - 26.0) / row).floor() as usize).min(12);
    if rows < 3 {
        return;
    }
    let cols = (((r.width() + gap) / (least + gap)).floor() as usize)
        .clamp(1, 3)
        .min(story.files.len().div_ceil(rows));
    let col = ((r.width() + gap) / cols as f32 - gap).min(278.0);
    let mut most = rows * cols;
    let all = story.files.len();
    if all > most {
        most -= 1;
    }
    // The ones worked on lately, in the order they came.
    let mut pick: Vec<usize> = (0..all).collect();
    pick.sort_by_key(|i| {
        let f = &story.files[*i];
        (f.active.is_none(), f.edits == 0, std::cmp::Reverse(f.step))
    });
    pick.truncate(most);
    pick.sort_unstable();
    text::put(
        p,
        st.p(r.left(), r.top() + 8.0),
        Align2::LEFT_CENTER,
        "Files",
        BLACK,
        st.font(18.0, 12.0),
        pal.ink,
    );
    let cells = pick.len() + usize::from(all > pick.len());
    for n in 0..cells {
        let x = r.left() + (n / rows) as f32 * (col + gap);
        let y = r.top() + 34.0 + (n % rows) as f32 * row;
        let Some(f) = pick.get(n).map(|i| &story.files[*i]) else {
            text::put(
                p,
                st.p(x + 24.0, y),
                Align2::LEFT_CENTER,
                &format!("and {} more", all - pick.len()),
                SEMI,
                size,
                pal.quiet,
            );
            continue;
        };
        let dot = st.r(x, y - 6.5, 13.0, 13.0);
        p.rect_filled(dot, st.s(3.0), pal.line(f.agent));
        if f.active.is_some() {
            p.rect_stroke(
                dot,
                st.s(3.0),
                egui::Stroke::new(st.line(3.0), pal.ink),
                egui::StrokeKind::Middle,
            );
        }
        let right = x + col;
        let num = size * 2.9 / st.k;
        let mut w = col - 32.0 - num * 0.9;
        if f.edits > 0 {
            for (t, x) in [
                (plan::plus_minus(0, f.del), right),
                (
                    match (f.add, f.del) {
                        (0, 0) => "edited".to_owned(),
                        (add, _) => plan::plus_minus(add, 0),
                    },
                    right - num,
                ),
            ] {
                text::put(
                    p,
                    st.p(x, y),
                    Align2::RIGHT_CENTER,
                    &t,
                    HEAVY,
                    size,
                    pal.ink,
                );
            }
            w -= num;
        } else {
            text::put(
                p,
                st.p(right - num, y),
                Align2::RIGHT_CENTER,
                "read",
                SEMI,
                size,
                pal.quiet,
            );
            w -= num;
        }
        let t = draw::middle(p, &f.name, HEAVY, size, st.s(w));
        text::put(
            p,
            st.p(x + 24.0, y),
            Align2::LEFT_CENTER,
            &t,
            HEAVY,
            size,
            pal.ink,
        );
    }
}

/// What the shapes mean.
/// What the marks mean. Returns where it stands.
#[allow(clippy::too_many_arguments)]
fn key(
    ui: &Ui,
    st: &Stage,
    plot: &Plot,
    pal: &Palette,
    story: &Story,
    core: bool,
    small: f32,
) -> Rect {
    let p = ui.painter();
    let size = st.font(14.6 * small, 11.0);
    let y = plot.h - 28.0;
    let mut x = plot.margin + 8.0;
    let mut ink = Ink::for_ui(ui);
    let has = |k: Kind| story.steps.iter().any(|s| s.kind == k);
    let mut items: Vec<(Option<Kind>, &str)> = vec![
        (Some(Kind::Read), "Read"),
        (Some(Kind::Edit), "Edit"),
        (Some(Kind::Run), "Run"),
        (Some(Kind::Search), "Search"),
        (Some(Kind::Web), "Web"),
    ];
    if has(Kind::Tool) {
        items.push((Some(Kind::Tool), "Tool"));
    }
    if story.steps.iter().any(crate::story::Step::failed) {
        items.push((None, "Failed"));
    }
    let end = st.w - plot.margin;
    for (k, word) in items {
        let w = text::width(p, word, SEMI, size) / st.k;
        if x + 17.0 + w > end {
            break;
        }
        let mut pen = Pen {
            ink: &mut ink,
            at: st.p(x, y),
            k: st.k * 0.62,
            turn: 0.0,
        };
        match k {
            Some(k) => draw::mark(&mut pen, k, pal.ink, pal.hole),
            None => {
                pen.k *= 0.6;
                draw::cross(&mut pen, pal.ink, pal.hole, 1.0);
            }
        }
        text::put(
            p,
            st.p(x + 18.0, y + 1.0),
            Align2::LEFT_CENTER,
            word,
            SEMI,
            size,
            pal.ink,
        );
        x += 18.0 + w + 30.0;
    }
    let word = "Fixing a failure";
    let w = text::width(p, word, SEMI, size) / st.k;
    if core && x + 40.0 + w < end {
        ink.fill(&Path::rect(st.r(x - 8.0, y - 6.0, 34.0, 12.0)), pal.main);
        ink.fill(&Path::rect(st.r(x - 8.0, y - 2.0, 34.0, 4.0)), pal.hole);
        text::put(
            p,
            st.p(x + 34.0, y + 1.0),
            Align2::LEFT_CENTER,
            word,
            SEMI,
            size,
            pal.ink,
        );
        x += 34.0 + w + 30.0;
    }
    ink.paint(p);
    Rect::from_min_max(pos2(plot.margin, y - 14.0), pos2(x - 30.0, y + 14.0))
}

/// How a line shows: how far it is built, and where its train is.
#[derive(Clone, Copy)]
struct Shown {
    line: usize,
    agent: usize,
    /// Built up to here for good, and up to here now.
    done: f32,
    front: f32,
    ride: Ride,
    parked: bool,
    cars: usize,
    /// Size of the train.
    k: f32,
}

impl Metro {
    /// Moves every train on towards its station.
    fn rides(&mut self, cx: &mut Cx) -> Vec<Shown> {
        let story = cx.story;
        let Some(View { plan, net, .. }) = &self.view else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (li, l) in net.lines.iter().enumerate() {
            let Some(a) = story.agents.get(l.agent) else {
                continue;
            };
            let (cars, k) = if l.agent == 0 {
                (3, net.train)
            } else {
                (2, net.train * net.z)
            };
            let half = draw::half(cars) * k;
            let len = l.track.len();
            let over = a.done() && l.agent != 0;
            let stop = a.step.and_then(|s| Some((s, *plan.of_step.get(s)?)));
            let to = match stop {
                _ if over && l.home => len - half - 24.0 * net.z,
                None if l.agent == 0 => net.nodes.first().map_or(half + 20.0, |n| n.q),
                None => len - half - 4.0,
                Some((s, i)) => {
                    let n = net.nodes[i];
                    // The second time round it stands where the loop comes back.
                    let first = plan.stops[i].steps.first() == Some(&s);
                    let q = n.again.filter(|_| !first).unwrap_or(n.q);
                    if plan.stops[i].shut {
                        let mark = net.mark * if l.agent == 0 { 1.0 } else { net.z };
                        (q + route::past(half, mark)).min(len - half - 4.0).max(q)
                    } else {
                        q
                    }
                }
            };
            let at = l.track.at(to).0;
            let ride = self.rides.entry(a.id.clone()).or_insert_with(|| Ride {
                from: to.min(40.0),
                to,
                at,
                t: 0.0,
                dur: 0.9,
            });
            if ride.to != to || ride.at.distance(at) > 1.0 {
                let same = l.track.at(ride.to).0.distance(ride.at) < 4.0;
                let from = if same { ride.q() } else { to };
                let far = (to - from).abs();
                *ride = if far < 1.0 && ride.there() {
                    Ride {
                        from: to,
                        to,
                        at,
                        ..*ride
                    }
                } else {
                    Ride {
                        from,
                        to,
                        at,
                        t: 0.0,
                        dur: if far < 1.0 {
                            0.0
                        } else {
                            (far / 190.0).clamp(0.75, 1.5)
                        },
                    }
                };
            }
            if cx.jump {
                (ride.from, ride.t) = (to, 10.0);
            }
            if ride.t < ride.dur + 0.4 {
                ride.t += cx.dt;
                cx.frame(Pace::Full);
            }
            let ride = *ride;
            let built = |q: f32| {
                if over && l.home {
                    len
                } else {
                    (q + half + 8.0).min(len)
                }
            };
            let front = built(ride.q());
            out.push(Shown {
                line: li,
                agent: l.agent,
                done: if ride.there() {
                    front
                } else {
                    built(ride.from.min(ride.to)).min(front)
                },
                front,
                ride,
                parked: over,
                cars,
                k,
            });
        }
        let known: Vec<&str> = story.agents.iter().map(|a| a.id.as_str()).collect();
        self.rides.retain(|k, _| known.contains(&k.as_str()));
        out
    }

    /// The lines, stations, names and trains.
    fn map(
        &mut self,
        ui: &mut Ui,
        st: &Stage,
        plot: &Plot,
        area: &Area,
        pal: &Palette,
        cx: &mut Cx,
    ) {
        let story = cx.story;
        let shown = self.rides(cx);
        let Some(view) = self.view.take() else { return };
        let (plan, net) = (&view.plan, &view.net);
        if plan.stops.is_empty() {
            self.waiting(ui, st, area, pal, cx);
            self.view = Some(view);
            return;
        }
        let long = net.form == Form::Long;
        // The camera: with the newest station, unless the user moved the map.
        let newest = net.nodes.iter().map(|n| n.pos.x).fold(0.0, f32::max);
        let words = net
            .labels
            .iter()
            .map(route::Label::right)
            .fold(0.0, f32::max);
        let ahead = (words + 24.0 - newest).clamp((area.font * 8.0).min(st.w * 0.18), st.w * 0.4);
        let far = if long {
            (newest + ahead - st.w).max(0.0)
        } else {
            0.0
        };
        if self.held.is_some_and(|h| h >= far - 2.0) || !long {
            self.held = None;
        }
        let goal = self.held.unwrap_or(far);
        let cam = if self.held.is_some() {
            self.cam.put(goal);
            goal
        } else {
            self.cam.to(cx, goal, 0.16, 0.3)
        };
        let band = st.r(
            0.0,
            plot.sign.bottom() + 16.0,
            st.w,
            plot.h - plot.sign.bottom() - 16.0,
        );
        if long && far > 0.0 {
            let r = ui.interact(band, ui.scope_id().with("map"), Sense::drag());
            let r = r.on_hover_cursor(egui::CursorIcon::Grab);
            let mut d = if r.dragged() { -r.drag_delta().x } else { 0.0 };
            if r.hovered() {
                let s = ui.input(|i| i.smooth_scroll_delta());
                d -= s.x + s.y;
            }
            if d != 0.0 {
                self.held = Some((cam + d / st.k).clamp(0.0, far));
                cx.frame(Pace::Full);
            }
        }
        let to = |p: egui::Pos2| st.p(p.x - cam, p.y);
        let p = ui
            .painter()
            .with_clip_rect(st.r(0.0, 0.0, st.w, plot.h).intersect(ui.clip_rect()));

        // Which stations move, and which hide under a train.
        let fresh: Vec<(usize, f32)> = plan
            .stops
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let first = s.steps.first().and_then(|i| story.steps.get(*i));
                let age = first.map_or_else(
                    || {
                        plan.branches
                            .iter()
                            .filter(|b| b.to == Some(i))
                            .filter_map(|b| story.agents.get(b.agent)?.off)
                            .fold(f32::MAX, f32::min)
                    },
                    |s| s.on,
                );
                let falls = if s.failed && !s.fixed {
                    first.and_then(|s| s.off).unwrap_or(f32::MAX)
                } else {
                    f32::MAX
                };
                (age < 0.45 || falls < 0.6).then_some((i, age))
            })
            .collect();
        let hidden: Vec<usize> = shown
            .iter()
            .filter(|s| s.ride.there() && !s.parked)
            .filter_map(|s| plan.of_step.get(story.agents.get(s.agent)?.step?).copied())
            .filter(|i| !plan.stops[*i].shut)
            .collect();
        // While a train rides a loop home the station it left stays closed.
        let reach = st.w * 0.6;
        let skip: Vec<usize> = fresh
            .iter()
            .map(|f| f.0)
            .chain(hidden.iter().copied())
            .collect();
        let fronts: Vec<u32> = shown.iter().map(|s| (s.done * 4.0) as u32).collect();
        let settled = (cam - goal).abs() < 0.01;
        let id = draw::key(&(
            view.key,
            &skip,
            &fronts,
            pal.ground.to_array(),
            pal.main.to_array(),
            draw::bits(st.rect),
        ));
        if (settled && (self.drawn_at - cam).abs() > 0.01 && self.held.is_none())
            || (self.drawn_at - cam).abs() > reach * 0.8
        {
            self.drawn_at = cam;
        }
        let at = self.drawn_at;
        let id = draw::key(&(id, at.to_bits()));
        let see = (at - reach, at + st.w + reach);
        let mesh = self.kit.keep.get("map", id, &p, |ink| {
            let to = |p: egui::Pos2| st.p(p.x - at, p.y);
            // Where the helpers wait ahead of the main train, its line is only planned.
            if let (Some(s), Some(l)) = (shown.first(), net.lines.first())
                && plan
                    .stops
                    .iter()
                    .zip(&net.nodes)
                    .any(|(p, n)| p.merge() && n.q > s.ride.to + 60.0)
            {
                for part in visible(&l.track.cut(s.done, l.track.len()), see) {
                    ink.stroke_flat(
                        &Path::poly(&part, false).map(to),
                        st.s(24.0 * net.mark.min(1.0)),
                        blend(pal.ground, pal.main, 0.24),
                    );
                }
            }
            for s in &shown {
                lay_line(ink, net, s.line, 0.0, s.done, st, &to, pal, true, see);
            }
            for s in shown.iter().rev() {
                lay_line(ink, net, s.line, 0.0, s.done, st, &to, pal, false, see);
            }
            if let Some(s) = shown.first() {
                cores(ink, net, 0.0, s.done, st, &to, pal, see);
            }
            for (i, n) in net.nodes.iter().enumerate() {
                if skip.contains(&i) || n.pos.x < see.0 || n.pos.x > see.1 {
                    continue;
                }
                station(ink, st, to(n.pos), net, plan, i, pal, 1.0, 1.0);
            }
        });
        p.add(draw::moved(&mesh, vec2((at - cam) * st.k, 0.0), 1.0));

        // What moves.
        let mut ink = Ink::for_ui(ui);
        for s in shown.iter().filter(|s| s.front - s.done > 0.3).rev() {
            lay_line(
                &mut ink,
                net,
                s.line,
                s.done - 2.0,
                s.front,
                st,
                &to,
                pal,
                true,
                (f32::MIN, f32::MAX),
            );
            lay_line(
                &mut ink,
                net,
                s.line,
                s.done - 2.0,
                s.front,
                st,
                &to,
                pal,
                false,
                (f32::MIN, f32::MAX),
            );
        }
        if let Some(s) = shown.first().filter(|s| s.front - s.done > 0.3) {
            cores(
                &mut ink,
                net,
                s.done - 2.0,
                s.front,
                st,
                &to,
                pal,
                (f32::MIN, f32::MAX),
            );
        }
        for (i, _) in &fresh {
            if hidden.contains(i) {
                continue;
            }
            let s = &plan.stops[*i];
            let first = s.steps.first().and_then(|i| story.steps.get(*i));
            let grown = ease::back(cx.t01(first.map_or(1.0, |s| s.on), 0.0, 0.45));
            let falls = first
                .and_then(|s| s.off)
                .filter(|_| s.failed)
                .map_or(1.0, |off| ease::bounce(cx.t01(off, 0.0, 0.6)));
            station(
                &mut ink,
                st,
                to(net.nodes[*i].pos),
                net,
                plan,
                *i,
                pal,
                grown.max(0.01),
                falls,
            );
        }
        // The end of the line.
        if let Some(i) = plan
            .stops
            .iter()
            .rposition(|s| s.kind == Kind::Reply && s.agent == 0)
            && let Some(s) = shown.first().filter(|s| s.ride.there())
        {
            let n = net.nodes[i];
            let line = &net.lines[0].track;
            let (at, d) = line.at(n.q + draw::half(3) * s.k + 14.0 * s.k);
            let grow = ease::back(cx.t01(story.mood_on, 0.0, 0.4));
            let mut pen = Pen {
                ink: &mut ink,
                at: to(at),
                k: st.k * s.k,
                turn: d.angle(),
            };
            pen.fill(
                &Path::rounded(
                    Rect::from_center_size(egui::Pos2::ZERO, vec2(16.0, 68.0 * grow)),
                    4.0,
                ),
                pal.ink,
            );
        }
        ink.paint(&p);
        // A pulse runs through the whole network when the task is done.
        if story.mood == Mood::Done {
            let t = cx.t01(story.mood_on, 0.0, 2.0);
            if t < 1.0 {
                let mut ink = Ink::for_ui(ui);
                let main = &net.lines[0].track;
                let from = main.near(pos2(cam, net.nodes[0].pos.y), 0.0);
                // It goes under the train at the end, and no further.
                let end = shown.first().map_or(main.len(), |s| s.ride.q());
                let q = from + ease::both(t) * (end - from + 90.0);
                if q - 90.0 < end - 1.0 {
                    let cut = main.cut(q - 90.0, q.min(end));
                    ink.stroke(
                        &Path::poly(&cut, false).map(to),
                        st.s(16.0 * net.mark.min(1.0)),
                        pal.hole,
                    );
                }
                ink.paint(&p);
            }
        }
        self.names(ui, &p, st, net, plan, cam, pal, cx);
        self.trains(ui, &p, st, &shown, net, cam, pal, cx);

        // A map laid anew comes up through the paper.
        if self.laid < 0.35 && !cx.jump {
            let t = cx.t01(self.laid, 0.0, 0.35);
            p.rect_filled(band, 0.0, fade(pal.ground, 1.0 - t));
        }
        self.hits(ui, st, plan, net, cam, band, story, cx);
        if self.held.is_some() {
            let size = st.font(15.0, 11.0);
            let w = text::width(ui.painter(), "Newest station", HEAVY, size) + 30.0 * st.k;
            let h = size * 2.1;
            let r = Rect::from_min_size(
                pos2(
                    band.right() - plot.margin * st.k - w,
                    band.top() + 4.0 * st.k,
                ),
                vec2(w, h),
            );
            if pill(
                ui,
                r,
                "Newest station",
                size,
                pal.ink,
                pal.ground,
                pal,
                st.k,
            ) {
                self.held = None;
                cx.frame(Pace::Full);
            }
        }
        self.view = Some(view);
    }

    #[allow(clippy::too_many_arguments)]
    fn names(
        &self,
        ui: &Ui,
        p: &egui::Painter,
        st: &Stage,
        net: &Net,
        plan: &Plan,
        cam: f32,
        pal: &Palette,
        cx: &mut Cx,
    ) {
        let story = cx.story;
        let size = st.font(18.0 * cx.small, 11.0);
        for l in &net.labels {
            let left = l.rows.iter().map(|r| r.at.x).fold(f32::MAX, f32::min);
            if left - cam > st.w + 30.0 || l.right() - cam < -30.0 {
                continue;
            }
            let on = plan.stops[l.stop]
                .steps
                .first()
                .and_then(|i| story.steps.get(*i))
                .map_or(9.0, |s| s.on);
            let t = ease::out(cx.t01(on, 0.0, 0.4));
            for row in &l.rows {
                let g = Duo {
                    name: &row.name,
                    note: &row.note,
                    size: size * l.k,
                    note_size: (size * l.k * route::NOTE).max(11.0),
                    ink: fade(pal.ink, t),
                }
                .galley(p);
                let at =
                    st.p(row.at.x - cam, row.at.y) + Vec2::angled(l.angle) * st.s((1.0 - t) * 12.0);
                text::put_turned(p, at, Align2::LEFT_CENTER, l.angle, g, pal.ink);
            }
        }
        for l in &net.lines {
            let (Some(r), Some(a)) = (l.tag, story.agents.get(l.agent)) else {
                continue;
            };
            if r.right() - cam < -10.0 || r.left() - cam > st.w {
                continue;
            }
            let t = ease::back(cx.t01(a.on, 0.1, 0.45));
            let done = a
                .off
                .map_or(0.0, |o| ease::bump(cx.t01(o, 0.0, 0.35)) * 0.16);
            let c = pal.line(l.agent);
            let r = Rect::from_min_size(st.p(r.left() - cam, r.top()), r.size() * st.k);
            let r = Rect::from_center_size(r.center(), r.size() * (t + done).max(0.01));
            p.rect_filled(r, st.s(5.0), c);
            if self.follow.as_deref() == Some(a.id.as_str()) {
                p.rect_stroke(
                    r,
                    st.s(5.0),
                    egui::Stroke::new(st.line(3.0), pal.ink),
                    egui::StrokeKind::Outside,
                );
            }
            if t > 0.8 {
                text::put(
                    p,
                    r.center() + vec2(0.0, size * 0.05),
                    Align2::CENTER_CENTER,
                    &plate(story, a),
                    HEAVY,
                    (size * 0.95).max(11.0),
                    draw::on(c),
                );
            }
        }
        let _ = ui;
    }

    #[allow(clippy::too_many_arguments)]
    fn trains(
        &self,
        ui: &Ui,
        p: &egui::Painter,
        st: &Stage,
        shown: &[Shown],
        net: &Net,
        cam: f32,
        pal: &Palette,
        cx: &mut Cx,
    ) {
        let story = cx.story;
        let mut ink = Ink::for_ui(ui);
        for s in shown.iter().rev() {
            let Some(l) = net.lines.get(s.line) else {
                continue;
            };
            let q = s.ride.q();
            let x = l.track.at(q).0.x - cam;
            if x < -120.0 || x > st.w + 120.0 {
                continue;
            }
            let step = story
                .agents
                .get(s.agent)
                .and_then(|a| a.step)
                .and_then(|i| story.steps.get(i));
            let works = step.is_some_and(crate::story::Step::open) && story.mood == Mood::Working;
            if s.ride.there() && !s.parked && step.is_some() && story.mood != Mood::Needs {
                let t = if cx.jump {
                    1.0
                } else {
                    ((s.ride.t - s.ride.dur) / 0.38).clamp(0.0, 1.0)
                };
                platform(&mut ink, st, l, q, s, ease::back(t), works, cam, pal, cx);
            }
            let sway = if works && s.ride.there() {
                (cx.flow as f32 * 2.1 + s.agent as f32).sin() * 0.8
            } else {
                0.0
            };
            train(
                &mut ink,
                st,
                &self.cars,
                l,
                q + sway,
                s,
                cam,
                pal,
                pal.line(s.agent),
            );
        }
        ink.paint(p);
    }

    /// The main train on top of everything, held at a red signal.
    fn held_train(&self, ui: &Ui, st: &Stage, plot: &Plot, pal: &Palette, cx: &mut Cx) {
        let Some(View { net, .. }) = &self.view else {
            return;
        };
        let story = cx.story;
        let who = story.needs.as_ref().map_or(0, |n| n.agent);
        let Some(a) = story.agents.get(who) else {
            return;
        };
        let Some(l) = net.line(who) else { return };
        let Some(ride) = self.rides.get(&a.id) else {
            return;
        };
        let (cars, k) = if who == 0 {
            (3, net.train)
        } else {
            (2, net.train * net.z)
        };
        let s = Shown {
            line: 0,
            agent: who,
            done: 0.0,
            front: 0.0,
            ride: *ride,
            parked: false,
            cars,
            k,
        };
        let mut ink = Ink::for_ui(ui);
        let cam = self.cam.get();
        train(
            &mut ink,
            st,
            &self.cars,
            l,
            ride.q(),
            &s,
            cam,
            pal,
            pal.line(who),
        );
        let q = ride.q() + draw::half(cars) * k + 12.0 * k;
        let end = l.track.at(l.track.len());
        let (mut at, d) = l.track.at(q);
        if q > l.track.len() {
            at = end.0 + end.1 * (q - l.track.len());
        }
        let mut pen = Pen {
            ink: &mut ink,
            at: st.p(at.x - cam, at.y),
            k: st.k * k,
            turn: d.angle(),
        };
        pen.fill(
            &Path::rounded(
                Rect::from_center_size(egui::Pos2::ZERO, vec2(10.0, 44.0)),
                3.0,
            ),
            SIGNAL,
        );
        let clip = st.r(0.0, 0.0, st.w, plot.h).intersect(ui.clip_rect());
        ink.paint(&ui.painter().with_clip_rect(clip));
    }

    /// Stations go back in time; trains and plates make the sign follow a helper.
    #[allow(clippy::too_many_arguments)]
    fn hits(
        &mut self,
        ui: &mut Ui,
        st: &Stage,
        plan: &Plan,
        net: &Net,
        cam: f32,
        band: Rect,
        story: &Story,
        cx: &mut Cx,
    ) {
        for (i, (s, n)) in plan.stops.iter().zip(&net.nodes).enumerate() {
            let x = n.pos.x - cam;
            if x < -20.0 || x > st.w + 20.0 || s.merge() {
                continue;
            }
            let r = Rect::from_center_size(
                st.p(x, n.pos.y),
                Vec2::splat(
                    st.s(30.0 * if s.agent == 0 { 1.0 } else { net.z })
                        .max(16.0),
                ),
            );
            let label = format!("{} {}", s.name, s.note);
            if hit(ui, r, ("stop", i), label.trim()).clicked()
                && let Some(last) = s.steps.last()
            {
                cx.seek_step(*last);
            }
        }
        let mut picked = None;
        for l in net.lines.iter().skip(1) {
            let Some(a) = story.agents.get(l.agent).filter(|_| story.busy()) else {
                continue;
            };
            if a.done() {
                continue;
            }
            let label = if self.follow.as_deref() == Some(a.id.as_str()) {
                format!("Back to {}", story.main_name())
            } else {
                format!("Follow {}", a.name)
            };
            let ride = self.rides.get(&a.id).map(|r| l.track.at(r.q()).0);
            let train = ride.map(|c| {
                Rect::from_center_size(st.p(c.x - cam, c.y), st.v(92.0, 40.0) * net.train * net.z)
            });
            let tag = l
                .tag
                .map(|r| Rect::from_min_size(st.p(r.left() - cam, r.top()), r.size() * st.k));
            for (n, r) in [train, tag]
                .into_iter()
                .enumerate()
                .filter_map(|(n, r)| Some((n, r?)))
            {
                if band.expand(200.0).intersects(r)
                    && hit(ui, r, ("follow", l.agent, n), &label).clicked()
                {
                    picked = Some(a.id.clone());
                }
            }
        }
        if let Some(id) = picked {
            self.pick(&id);
        }
    }

    /// Nothing asked yet: a line that is only planned, and a train ready to leave.
    fn waiting(&mut self, ui: &Ui, st: &Stage, area: &Area, pal: &Palette, cx: &mut Cx) {
        let drop = (area.level - area.start.y).max(0.0);
        let v = [
            area.start,
            area.start + vec2(drop, drop),
            pos2(st.w + 60.0, area.level),
        ];
        let mut path = Path::new();
        path.to(v[0])
            .line(v[1] - vec2(56.0, 56.0).min(vec2(drop, drop) * 0.5))
            .quad(v[1], v[1] + vec2(70.0, 0.0))
            .line(v[2]);
        let path = path.map(|p| st.p(p.x, p.y));
        let mut ink = Ink::for_ui(ui);
        let faint = blend(pal.ground, pal.main, 0.2);
        ink.stroke(&path, st.s(24.0), blend(pal.ground, faint, 0.6));
        ink.dash(
            &path,
            st.s(3.0),
            (st.s(14.0), st.s(12.0)),
            0.0,
            blend(pal.ground, pal.main, 0.55),
            false,
        );
        let track = route::Track::new(vec![v[0], v[1], v[2]]);
        let ring = blend(pal.ground, pal.main, 0.55);
        let mut x = v[1].x + 120.0;
        while x < st.w - 40.0 {
            let c = Path::circle(st.p(x, area.level), st.s(12.0));
            ink.fill(&c, pal.hole);
            ink.stroke(&c, st.s(4.0), ring);
            x += 168.0;
        }
        let l = route::Line {
            agent: 0,
            track,
            tag: None,
            home: false,
        };
        let ride = Ride {
            from: 84.0,
            to: 84.0,
            at: v[0],
            t: 10.0,
            dur: 0.0,
        };
        let s = Shown {
            line: 0,
            agent: 0,
            done: 0.0,
            front: 0.0,
            ride,
            parked: false,
            cars: 3,
            k: 1.0,
        };
        platform(&mut ink, st, &l, 84.0, &s, 1.0, false, 0.0, pal, cx);
        train(&mut ink, st, &self.cars, &l, 84.0, &s, 0.0, pal, pal.main);
        ink.paint(ui.painter());
    }

    /// The finished poster gets its frame.
    fn frame(&self, ui: &Ui, st: &Stage, plot: &Plot, pal: &Palette, cx: &mut Cx) {
        if cx.story.mood != Mood::Done {
            return;
        }
        let t = ease::out(cx.t01(cx.story.mood_on, 0.2, 0.9));
        let (w, h, b) = (st.w, plot.h, 12.0);
        let p = ui.painter();
        for r in [
            st.r(0.0, 0.0, w * t, b),
            st.r(w - b, h * (1.0 - t), b, h * t),
            st.r(w * (1.0 - t), h - b, w * t, b),
            st.r(0.0, 0.0, b, h * t),
        ] {
            p.rect_filled(r, 0.0, pal.main);
        }
    }
}

/// Draws a part of a line, or its shadow.
#[allow(clippy::too_many_arguments)]
fn lay_line(
    ink: &mut Ink,
    net: &Net,
    i: usize,
    from: f32,
    to: f32,
    st: &Stage,
    at: &dyn Fn(egui::Pos2) -> egui::Pos2,
    pal: &Palette,
    shadow: bool,
    see: (f32, f32),
) {
    let Some(l) = net.lines.get(i) else { return };
    let w = if i == 0 {
        24.0 * net.mark.min(1.0)
    } else {
        19.0 * net.z
    };
    let (d, c) = if shadow {
        (st.v(2.5, 4.0), pal.shade)
    } else {
        (Vec2::ZERO, pal.line(l.agent))
    };
    for part in visible(&l.track.cut(from, to), see) {
        ink.stroke_flat(&Path::poly(&part, false).map(|p| at(p) + d), st.s(w), c);
    }
}

/// The pieces of a line between two heights of x.
fn visible(pts: &[egui::Pos2], see: (f32, f32)) -> Vec<Vec<egui::Pos2>> {
    let mut out: Vec<Vec<egui::Pos2>> = Vec::new();
    let mut open = false;
    for w in pts.windows(2) {
        let (lo, hi) = (w[0].x.min(w[1].x), w[0].x.max(w[1].x));
        if hi < see.0 || lo > see.1 {
            open = false;
            continue;
        }
        if !open {
            out.push(vec![w[0]]);
            open = true;
        }
        if let Some(l) = out.last_mut() {
            l.push(w[1]);
        }
    }
    out
}

/// The white core of the way round.
#[allow(clippy::too_many_arguments)]
fn cores(
    ink: &mut Ink,
    net: &Net,
    from: f32,
    to: f32,
    st: &Stage,
    at: &dyn Fn(egui::Pos2) -> egui::Pos2,
    pal: &Palette,
    see: (f32, f32),
) {
    for (a, b) in &net.cores {
        let gap = 16.0 * net.mark;
        let (a, b) = ((a + gap).max(from), (b - gap).min(to));
        if b > a {
            for part in visible(&net.lines[0].track.cut(a, b), see) {
                ink.stroke_flat(
                    &Path::poly(&part, false).map(at),
                    st.s(8.0 * net.mark.min(1.0)),
                    pal.hole,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn station(
    ink: &mut Ink,
    st: &Stage,
    at: egui::Pos2,
    net: &Net,
    plan: &Plan,
    i: usize,
    pal: &Palette,
    grown: f32,
    falls: f32,
) {
    let s = &plan.stops[i];
    let k = net.mark * if s.agent == 0 { 1.0 } else { net.z };
    let mut pen = Pen {
        ink,
        at,
        k: st.k * k * grown,
        turn: 0.0,
    };
    if s.failed && !s.fixed {
        pen.k *= if s.agent == 0 { 0.86 } else { 0.72 };
        draw::cross(&mut pen, pal.ink, pal.hole, falls);
    } else {
        draw::mark(&mut pen, s.kind, pal.ink, pal.hole);
    }
}

/// The platform a train stands at while it works.
#[allow(clippy::too_many_arguments)]
fn platform(
    ink: &mut Ink,
    st: &Stage,
    l: &route::Line,
    q: f32,
    s: &Shown,
    grown: f32,
    works: bool,
    cam: f32,
    pal: &Palette,
    cx: &Cx,
) {
    if grown < 0.03 {
        return;
    }
    let (at, d) = l.track.at(q);
    let w = draw::half(s.cars) * 2.0 + 20.0;
    let at = st.p(at.x - cam, at.y);
    let body = Path::rounded(
        Rect::from_center_size(egui::Pos2::ZERO, vec2(w, 47.0)),
        23.5,
    );
    let mut pen = Pen {
        ink,
        at: at + st.v(2.5, 4.0),
        k: st.k * s.k * grown,
        turn: d.angle(),
    };
    pen.fill(&body, fade(pal.shade, 1.1));
    pen.at = at;
    pen.both(&body, pal.hole, 4.5, pal.ink);
    if works {
        let ring = Path::rounded(
            Rect::from_center_size(egui::Pos2::ZERO, vec2(w - 10.0, 37.0)),
            18.5,
        );
        let k = pen.k;
        let m = Affine::scale(k, k)
            .then(Affine::turn(d.angle()))
            .then(Affine::shift(at.to_vec2()));
        // The dashes close up: a whole number of them goes round.
        let len = 2.0 * (w - 10.0 - 37.0) + 37.0 * std::f32::consts::PI;
        let period = len / (len / 16.0).round();
        ink.dash(
            &ring.transform(&m),
            4.0 * k,
            (period * 0.56 * k, period * 0.44 * k),
            -(cx.flow as f32) * 15.0 * k,
            pal.line(s.agent),
            false,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn train(
    ink: &mut Ink,
    st: &Stage,
    cars: &Cars,
    l: &route::Line,
    q: f32,
    s: &Shown,
    cam: f32,
    pal: &Palette,
    c: Color32,
) {
    let place = |i: usize| {
        let d = q + ((s.cars - 1) as f32 / 2.0 - i as f32) * PITCH * s.k;
        let (at, _) = l.track.at(d);
        let (a, b) = (l.track.at(d - 3.0).0, l.track.at(d + 3.0).0);
        let out = ((d - 6.0 * s.k) / (26.0 * s.k)).clamp(0.0, 1.0);
        (st.p(at.x - cam, at.y), (b - a).angle(), out)
    };
    for i in 0..s.cars {
        let (at, turn, k) = place(i);
        let mut pen = Pen {
            ink,
            at: at + st.v(3.0, 5.0) * s.k,
            k: st.k * s.k * k,
            turn,
        };
        if k > 0.02 {
            pen.fill(
                &Path::rounded(
                    Rect::from_center_size(egui::Pos2::ZERO, vec2(40.0, 28.0)),
                    4.0,
                ),
                rgba(0x0c_2833, 0.26),
            );
        }
    }
    for i in 0..s.cars {
        let (at, turn, k) = place(i);
        if k > 0.02 {
            cars.car(
                &mut Pen {
                    ink,
                    at,
                    k: st.k * s.k * k,
                    turn,
                },
                i == 0,
                c,
                pal.ink,
                pal.hole,
            );
        }
    }
}
