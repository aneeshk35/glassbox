//! Departures: a brass split-flap board in a station hall at dusk.
//!
//! The big row says what happens now, the board lists every step, the poster case shows the code
//! being typed, helpers come in as trains, and the red hand of the station clock is the timeline.
//! Yellow is kept for the one moment the agent needs the user.

mod art;
mod board;
mod cells;
#[cfg(test)]
mod checks;
mod dial;
mod hud;
mod layout;
mod palette;
mod poster;
mod sheet;
mod stand;
mod trains;
mod words;

use egui::{Align2, Color32, Mesh, Painter, Pos2, Rect, Ui, Vec2, pos2, vec2};

use self::board::{Cols, Content, RowId};
use self::cells::{Flaps as Block, Geo};
use self::layout::{Ask, Layout, layout};
use self::palette::{Board, CREW, Metal, Style, crew, style_of};
use self::sheet::{Face as Flap, Mark, Print, Sheet, Sort, Spec, measure};
use self::words::{Pages, Tone};
use crate::host::{Cx, Look, LookAction};
use crate::kit::text::Font;
use crate::kit::{self, Art, Baked, Face, Ink, Paint, Path, ease, fade, hash01, rgb, text};
use crate::options::{OptDef, OptKind};
use crate::story::{Mood, Story};

const GOTHIC: Face = Face::new(Font::LeagueGothic, 400);
const SEMI: Face = Face::new(Font::BarlowSemi, 600);
const BOLD: Face = Face::new(Font::BarlowBold, 700);
const MONO: Face = Face::wide(Font::Inconsolata, 550, 92);
const MONO_BOLD: Face = Face::wide(Font::Inconsolata, 750, 92);

/// What can be changed.
pub const OPTIONS: &[OptDef] = &[
    OptDef {
        key: "board",
        label: "Board",
        help: "The colour of the flaps.",
        kind: OptKind::Choice(&[("black", "Black"), ("navy", "Navy"), ("cream", "Cream")]),
    },
    OptDef {
        key: "frame",
        label: "Frame",
        help: "The metal around the board, the clock and the poster.",
        kind: OptKind::Choice(&[
            ("brass", "Brass"),
            ("steel", "Steel"),
            ("iron", "Dark green iron"),
        ]),
    },
    OptDef {
        key: "speed",
        label: "Flap speed",
        help: "How fast the flaps turn.",
        kind: OptKind::Range {
            min: 50.0,
            max: 200.0,
            step: 10.0,
            default: 100.0,
            unit: "%",
        },
    },
    OptDef {
        key: "rows",
        label: "Rows on the board",
        help: "The most it shows at once. A short task gets fewer rows with bigger letters.",
        kind: OptKind::Range {
            min: 8.0,
            max: 20.0,
            step: 1.0,
            default: 14.0,
            unit: "",
        },
    },
    OptDef {
        key: "times",
        label: "Times",
        help: "When each step began, counted from the start, or how long it took.",
        kind: OptKind::Choice(&[("start", "When it began"), ("took", "How long it took")]),
    },
    OptDef {
        key: "trains",
        label: "Trains",
        help: "Helpers arrive as trains with their work on the side.",
        kind: OptKind::Toggle(true),
    },
    OptDef {
        key: "hall",
        label: "Station hall",
        help: "The hall with its big window; off leaves a plain wall.",
        kind: OptKind::Toggle(true),
    },
];

/// The fonts it draws with.
pub const FACES: &[Face] = &[GOTHIC, SEMI, BOLD, MONO, MONO_BOLD];

/// The look's state.
#[derive(Default)]
pub struct Flaps {
    full: Option<Box<Hall>>,
    small: Option<Box<hud::Hud>>,
}

impl Look for Flaps {
    fn full(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        self.small = None;
        self.full
            .get_or_insert_with(Default::default)
            .show(ui, rect, cx);
    }
    fn hud(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        self.full = None;
        self.small
            .get_or_insert_with(Default::default)
            .show(ui, rect, cx);
    }
}

/// What the user chose, read once a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Taste {
    board: Board,
    metal: Metal,
    /// Flap times are divided by this.
    speed: f32,
}

impl Taste {
    fn read(cx: &Cx) -> Taste {
        Taste {
            board: Board::parse(cx.choice("board")),
            metal: Metal::parse(cx.choice("frame")),
            speed: (cx.num("speed") / 100.0).clamp(0.2, 4.0),
        }
    }
}

/// The counters in the beam: (caption, digits), each only when there is something to count.
type Counts = Vec<(&'static str, String)>;

fn counts(st: &Story) -> Counts {
    let t = &st.totals;
    let mut c = Counts::new();
    if st.mood == Mood::Empty {
        return c;
    }
    let mut add = |caption, s: String, n: usize| c.push((caption, format!("{s:>n$}")));
    if t.files > 0 {
        add("Files", t.files.to_string(), 2);
    }
    if t.add > 0 {
        add("Lines", format!("+{}", t.add), 4);
    }
    if t.del > 0 {
        // Lines come as a pair with one caption.
        let caption = if t.add > 0 { "" } else { "Lines" };
        add(caption, format!("\u{2212}{}", t.del), 3);
    }
    add("Time", words::clock(st.elapsed_ms(), 7), 5);
    c
}

/// A print and its picture.
struct Printed {
    print: Print,
    baked: Option<Baked>,
}

/// The whole-window form.
struct Hall {
    art: Art,
    sheet: Sheet,
    words: poster::Words,
    lay: Option<(Ask, Pos2, Layout)>,
    head: Block,
    nums: Block,
    board: Block,
    /// The counters' places and the caption before each block.
    caps: Vec<(&'static str, Pos2)>,
    strip_end: f32,
    count_shape: Vec<(&'static str, usize)>,
    /// Counters left out for want of room.
    count_skip: usize,
    /// What the board and the big row were last told to show.
    shown: Vec<RowId>,
    board_key: Option<BoardKey>,
    head_key: Option<(words::Headline, usize, usize)>,
    cut: bool,
    prints: Vec<Printed>,
    /// When the print on show was put up, on the look's clock.
    print_on: f64,
    dial: dial::Dial,
    case: poster::Case,
    trains: trains::Trains,
    /// Pages turned back by the user, and what the board was about then.
    back: usize,
    wheel: f32,
    last_wheel: f64,
    /// The last scroll, and whether it has turned a page already.
    scrolled: f64,
    flicked: bool,
    seen: (u64, usize),
    /// The next flap that stirs, on the look's clock of life.
    stir: f64,
    waves: u8,
    /// The clock of life at the last frame, and whether it runs. While it stands, a second that
    /// passes must cost no more than the one frame that shows it, so no flap turns for it.
    flow: f64,
    alive: bool,
}

impl Default for Hall {
    fn default() -> Hall {
        Hall {
            art: Art::default(),
            sheet: Sheet::default(),
            words: poster::Words::default(),
            lay: None,
            head: Block::new(0.095),
            nums: Block::new(0.062),
            board: Block::new(0.062),
            caps: Vec::new(),
            strip_end: 0.0,
            count_shape: Vec::new(),
            count_skip: 0,
            shown: Vec::new(),
            board_key: None,
            head_key: None,
            cut: false,
            prints: Vec::new(),
            print_on: -100.0,
            dial: dial::Dial::default(),
            case: poster::Case::default(),
            trains: trains::Trains::default(),
            back: 0,
            wheel: 0.0,
            last_wheel: 0.0,
            scrolled: 0.0,
            flicked: false,
            seen: (0, 0),
            stir: 3.0,
            waves: 0,
            flow: 0.0,
            alive: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct BoardKey {
    rev: u64,
    page: usize,
    now: (Option<usize>, bool),
    quiet: bool,
    mood: Mood,
    board: Board,
    took: Option<u64>,
    /// Which steps are the ones at work (they stay bright for a moment after they end).
    active: u64,
}

fn moved(r: Rect, by: Vec2) -> Rect {
    r.translate(by)
}

/// A quad with a colour at its top and one at its bottom.
fn wash(p: &Painter, r: Rect, top: Color32, bottom: Color32) {
    let mut m = Mesh::default();
    for (q, c) in [
        (r.left_top(), top),
        (r.right_top(), top),
        (r.right_bottom(), bottom),
        (r.left_bottom(), bottom),
    ] {
        m.colored_vertex(q, c);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(egui::Shape::mesh(m));
}

impl Hall {
    /// Lays everything out again when the window or an option changed.
    fn arrange(&mut self, ui: &Ui, rect: Rect, cx: &Cx) -> Layout {
        let ppp = ui.pixels_per_point();
        let ask = Ask {
            w: rect.width(),
            h: rect.height(),
            ppp,
            small: cx.small,
            rows: words::board_rows(
                board::listed(cx.story).len() + cx.story.ahead.len(),
                cx.num("rows").round() as usize,
            ),
            hall: cx.on("hall"),
            trains: cx.on("trains"),
            legend: cx.legend,
            time: words::clock_flaps(cx.story.elapsed_ms()),
        };
        // Whole pixels, or every flap would be blurred.
        let origin = pos2(
            (rect.left() * ppp).round() / ppp,
            (rect.top() * ppp).round() / ppp,
        );
        if let Some((a, o, l)) = &self.lay
            && *a == ask
            && *o == origin
        {
            return *l;
        }
        let l = Layout {
            origin,
            ..layout(&ask)
        };
        self.lay = Some((ask, origin, l));
        let o = origin.to_vec2();
        let snap = |v: f32| (v * ppp).round() / ppp;
        let zero = Rect::from_min_size(Pos2::ZERO, Vec2::ZERO);

        // The big row.
        let gap = snap((3.0 * l.k).max(1.0));
        let mut geo = Vec::new();
        for line in 0..l.lines {
            let y = snap(l.well.top() + 1.5 * l.k) + snap(line as f32 * l.line_step);
            for i in 0..=l.letters {
                let at = |i: usize| {
                    l.well.left()
                        + 3.0 * l.k
                        + i as f32 * (l.well.width() - 4.0 * l.k) / (l.letters + 1) as f32
                };
                let (x0, next) = (at(i), at(i + 1));
                let r = Rect::from_min_max(pos2(snap(x0), y), pos2(snap(next) - gap, y + l.big.y));
                geo.push(Geo {
                    rect: moved(r, o),
                    sort: if i == 0 { Sort::Icon } else { Sort::Big },
                    print: zero,
                    worn: 0.0,
                });
            }
        }
        self.head.place(geo, l.letters + 1);

        // The board.
        let hair = (1.0 * l.k.max(1.0)).max(1.0 / ppp);
        let hair = snap(hair);
        let (pw, _) = board::print_size(&l);
        let mut geo = Vec::new();
        for r in 0..l.rows {
            let y = l.rows_top + r as f32 * l.row_h;
            for (c, sort) in [
                (&l.time, Sort::Small),
                (&l.what, Sort::Small),
                (&l.who, Sort::Who),
                (&l.place, Sort::Small),
                (&l.status, Sort::Status),
            ] {
                for i in 0..c.n {
                    let x = snap(c.x + i as f32 * c.pitch);
                    let cell =
                        Rect::from_min_size(pos2(x, y), vec2(c.pitch - hair, l.row_h - hair * 2.0));
                    let f = |v: f32| (v - l.time.x.min(l.what.x)) / pw;
                    let (y0, y1) = (
                        r as f32 / l.rows as f32,
                        (r as f32 + (l.row_h - hair * 2.0) / l.row_h) / l.rows as f32,
                    );
                    let print = Rect::from_min_max(pos2(f(x), y0), pos2(f(x + c.pitch - hair), y1));
                    geo.push(Geo {
                        rect: moved(cell, o),
                        sort,
                        print,
                        worn: (hash01(geo.len() as u32 + 31) - 0.45).max(0.0) * 0.18,
                    });
                }
            }
        }
        let len = Cols::of(&l).len;
        self.board.place(geo, len);
        self.shown.resize(l.rows, RowId::Empty);
        self.board_key = None;
        self.head_key = None;
        self.count_shape.clear();
        l
    }

    /// Places the counters from the right end of the strip.
    fn arrange_counts(&mut self, ui: &Ui, p: &Painter, l: &Layout, c: &Counts, small: f32) {
        let shape: Vec<_> = c.iter().map(|p| (p.0, p.1.chars().count())).collect();
        if shape == self.count_shape {
            return;
        }
        self.count_shape = shape;
        let ppp = ui.pixels_per_point();
        let snap = |v: f32| (v * ppp).round() / ppp;
        let (w, h) = num_size(l, small);
        let (w, h) = (snap(w), snap(h));
        let hair = snap(1.0_f32.max(l.k)).max(1.0 / ppp);
        let y = snap(l.strip.center().y + 1.0 * l.k - h / 2.0);
        let mut x = l.strip.right() - (24.0 * l.k).max(12.0);
        let size = cap_size(l, small);
        let least = l.strip.left() + l.strip.width() * 0.5;
        let mut parts: Vec<(usize, Vec<Rect>, Option<Pos2>)> = Vec::new();
        self.caps.clear();
        self.strip_end = x;
        // Right to left; what does not fit is left out, the time last.
        let mut i = c.len();
        while i > 0 {
            i -= 1;
            let (caption, digits) = &c[i];
            let n = digits.chars().count() as f32;
            let cap_w = if caption.is_empty() {
                0.0
            } else {
                text::width(p, caption, SEMI, size) + 7.0 * l.k.max(0.7)
            };
            // Lines come as a pair.
            let pair = if caption.is_empty() && i > 0 {
                c[i - 1].1.chars().count() as f32 * w + text::width(p, "Lines", SEMI, size)
            } else {
                0.0
            };
            if x - n * w - cap_w - pair < least {
                break;
            }
            let from = snap(x - n * w);
            let cells = (0..digits.chars().count())
                .map(|k| Rect::from_min_size(pos2(from + k as f32 * w, y), vec2(w - hair, h)))
                .collect();
            let at = (!caption.is_empty())
                .then(|| pos2(from - 6.0 * l.k.max(0.7), l.strip.center().y + 1.5 * l.k));
            parts.push((i, cells, at));
            x = from - cap_w - if caption.is_empty() { 3.0 } else { 15.0 } * l.k.max(0.6);
            self.strip_end = x;
        }
        parts.reverse();
        let o = l.origin.to_vec2();
        let zero = Rect::from_min_size(Pos2::ZERO, Vec2::ZERO);
        let first = parts.first().map_or(0, |p| p.0);
        let mut geo = Vec::new();
        for (i, cells, at) in parts {
            if let Some(at) = at {
                self.caps.push((c[i].0, at + o));
            }
            geo.extend(cells.into_iter().map(|r| Geo {
                rect: moved(r, o),
                sort: Sort::Num,
                print: zero,
                worn: 0.0,
            }));
        }
        self.count_skip = first;
        self.nums.place(geo, 1000);
    }

    fn specs(&self, l: &Layout, small: f32, ppp: f32, side: usize) -> Vec<Spec> {
        let px = |g: Option<&Geo>| {
            g.map_or((8.0, 8.0), |g| {
                (
                    (g.rect.width() * ppp).round(),
                    (g.rect.height() * ppp).round(),
                )
            })
        };
        let find = |b: &Block, s: Sort| px(b.geo.iter().find(|g| g.sort == s));
        let mut out = Vec::new();
        let (w, h) = find(&self.board, Sort::Small);
        // Letters fill their flap: a word then reads as a word.
        let cap = (w * 1.42).min(h * 0.67).round().max(5.0);
        let r = 2.0 * l.k * ppp;
        out.push(Spec {
            sort: Sort::Small,
            w,
            h,
            font: SEMI,
            cap,
            radius: r,
        });
        let whole = (h * 0.56).min(w * 1.25).round().max(5.0);
        for s in [Sort::Status, Sort::Who] {
            let (w, h) = find(&self.board, s);
            if w > 8.0 {
                out.push(Spec {
                    sort: s,
                    w,
                    h,
                    font: SEMI,
                    cap: whole,
                    radius: r,
                });
            }
        }
        let (w, h) = num_size(l, small);
        let (w, h) = (
            (w * ppp).round() - (ppp * l.k.max(1.0)).round(),
            (h * ppp).round(),
        );
        out.push(Spec {
            sort: Sort::Num,
            w,
            h,
            font: SEMI,
            cap: (h * 0.64).min(w * 1.13).round(),
            radius: r,
        });
        for s in [Sort::Big, Sort::Icon] {
            let (mut w, mut h) = find(&self.head, s);
            // Letters over 300 pixels high would fill a huge texture; these are stretched a little.
            let f = (if side > 2048 { 300.0 } else { 220.0 } / h).min(1.0);
            (w, h) = ((w * f).round(), (h * f).round());
            out.push(Spec {
                sort: s,
                w,
                h,
                font: GOTHIC,
                cap: (h * 0.826).min(w * 2.35).round(),
                radius: 5.0 * l.k * ppp * f,
            });
        }
        out
    }
}

/// The size to draw a big part at, `most` pixels long or wide: smaller than it is shown on a fine
/// screen, where every part at its full size would take a hundred megabytes. The soft parts of
/// the picture have a small `most`.
fn sized(ui: &Ui, size: Vec2, most: f32) -> Vec2 {
    let most = (ui.input(|i| i.max_texture_side) as f32).min(most) / ui.pixels_per_point();
    size * (most / size.x.max(size.y).max(1.0)).min(1.0)
}

/// A flap of the counters.
fn num_size(l: &Layout, small: f32) -> (f32, f32) {
    let h = ((24.0 * l.k).max(17.0) * small).min(l.strip.height() * 0.74);
    (h * 0.6, h)
}

/// Lettering on the metal strip.
fn cap_size(l: &Layout, small: f32) -> f32 {
    (17.0 * l.k).max(11.5) * small
}

/// Lettering pressed into metal.
#[allow(clippy::too_many_arguments)]
fn pressed(
    p: &Painter,
    at: Pos2,
    a: Align2,
    t: &str,
    face: Face,
    size: f32,
    max_w: f32,
    m: Metal,
) -> Rect {
    let (ink, edge) = m.ink();
    let (t, size) = text::fit(p, t, face, size, (size * 0.78).max(11.0), max_w);
    text::put(p, at + vec2(0.0, 1.0), a, &t, face, size, edge);
    text::put(p, at, a, &t, face, size, ink)
}

/// Text in a place that does not grow with the text size: it shrinks to fit as text of the usual
/// size does, and is then made larger or smaller by `small`. What is too long loses its end, for
/// shrinking it back would undo the user's choice.
#[allow(clippy::too_many_arguments)]
fn scaled(
    p: &Painter,
    at: Pos2,
    a: Align2,
    t: &str,
    face: Face,
    (size, min): (f32, f32),
    small: f32,
    max_w: f32,
    ink: Color32,
) -> Rect {
    let size = text::fit(p, t, face, size, min, max_w).1 * small;
    text::put_fit(p, at, a, t, face, size, size, max_w, ink)
}

/// The size of the button's plate on the board.
fn plate_size(l: &Layout) -> Vec2 {
    let h = l.row_h * l.rows as f32;
    let w = l.inside.width();
    let ph = (h * 0.335).clamp(62.0, 220.0 * l.k.max(1.0)).min(h * 0.5);
    vec2((ph * 3.4).min(w * 0.86), ph)
}

/// Where people stand on the platform: (which picture, place in units, seconds of a sway).
fn spots(l: &Layout) -> Vec<(usize, f32, f32)> {
    let w = l.w / art::track_unit(l);
    let mut all = vec![(0, 44.0, 7.0), (3, w - 94.0, 11.0), (2, w - 48.0, 8.0)];
    // On a single platform nobody stands before the train's sign; with three, they stand in the
    // first gap between trains.
    match trains::platforms(l) {
        1 => {}
        3 => all.push((1, w / 3.0 - 20.0, 9.0)),
        _ => all.push((1, w * 0.5 - 122.0, 9.0)),
    }
    all
}

impl Hall {
    #[allow(clippy::too_many_lines)]
    fn show(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let st = cx.story;
        let s = Taste::read(cx);
        let (grand, with_trains) = (cx.on("hall"), cx.on("trains"));
        self.alive = cx.flow > self.flow;
        self.flow = cx.flow;
        let p = ui.painter().clone();
        let ppp = ui.pixels_per_point();
        // Until the hall is drawn.
        p.rect_filled(rect, 0.0, if grand { rgb(0x7d6552) } else { rgb(0x584a40) });
        let l = self.arrange(ui, rect, cx);
        let o = l.origin.to_vec2();
        let c = counts(st);
        self.arrange_counts(ui, &p, &l, &c, cx.small);

        let specs = self.specs(&l, cx.small, ppp, ui.input(|i| i.max_texture_side));
        // The board decides its words before the texture is made, so new ones are in it.
        self.tell(ui, &l, &c, s, cx);
        if self.sheet.tick(ui, cx, &specs, s.board) {
            self.head.redraw();
            self.nums.redraw();
            self.board.redraw();
        }
        self.sheet.tidy(&[&self.board]);

        let whole = Rect::from_min_size(l.origin, vec2(l.w, l.h));
        self.behind(ui, &p, &l, whole, s, grand, with_trains, cx);

        // The clock and the poster case.
        let cr = l.clock_r;
        let face = Rect::from_min_size(
            l.clock + o - vec2(150.0, 136.0) * cr / 126.0,
            vec2(300.0, 272.0) * cr / 126.0,
        );
        if let Some(b) = self.art.get(ui, "clock", face.size(), s.metal as u64, || {
            art::clock(s.metal)
        }) {
            b.paint(&p, face, Color32::WHITE);
        } else {
            stand::clock(ui, &p, l.clock + o, cr, s.metal);
        }
        self.dial.show(ui, &p, l.clock + o, cr, cr > 58.0, cx);
        if let Some(r) = l.case {
            let r = moved(r.shrink(art::case_frame(l.k)), o);
            self.case.show(
                ui,
                &p,
                r,
                (r.width() / 466.0).min(l.k * 1.25),
                !self.cut,
                &mut self.art,
                &mut self.words,
                cx,
            );
        }

        // When it needs you everything else goes dim, and yellow light falls from the big row.
        let needs = st.needs.as_ref().map(|n| n.on);
        let dim = needs.map_or(0.0, |on| ease::both(cx.t01(on, 0.0, 0.7)));
        if dim > 0.0 {
            p.rect_filled(whole, 0.0, Color32::from_black_alpha((118.0 * dim) as u8));
            if let (Some(r), true) = (l.case, self.cut) {
                // The whole question is in the case: keep it lit.
                let r = moved(r.shrink(art::case_frame(l.k)), o);
                self.case.show(
                    ui,
                    &p,
                    r,
                    (r.width() / 466.0).min(l.k * 1.25),
                    false,
                    &mut self.art,
                    &mut self.words,
                    cx,
                );
            }
        }

        // The beam and the board hang from the roof: a failure shakes them, the end settles them.
        let shake = self.shake(&l, cx);
        self.light(ui, &p, &l, whole, whole, grand, 1.0, cx);
        self.hanging(ui, &p, &l, s, shake, cx);
        // Light from the high windows lies on the metal and the big row too, and faintly on the
        // board: its small letters come first.
        self.light(ui, &p, &l, whole, moved(l.beam, o), grand, 0.8, cx);
        self.light(ui, &p, &l, whole, moved(l.board, o), grand, 0.35, cx);
        self.glow(&p, &l, whole, dim, cx);

        if let Some(on) = needs {
            self.button(ui, &p, &l, s, on, cx);
        } else {
            self.touch_rows(ui, &p, &l, cx);
        }
        if st.replay {
            self.back_to_now(ui, &p, &l, cx);
        }
        self.art.sweep(40);
        self.life(cx);
    }

    /// Wall, window, trackside, trains, people, key.
    #[allow(clippy::too_many_arguments)]
    fn behind(
        &mut self,
        ui: &mut Ui,
        p: &Painter,
        l: &Layout,
        whole: Rect,
        s: Taste,
        grand: bool,
        with_trains: bool,
        cx: &mut Cx,
    ) {
        let st = cx.story;
        let o = l.origin.to_vec2();
        let track = grand || with_trains;
        let tag = s.metal as u64
            | u64::from(grand) << 4
            | u64::from(track) << 5
            | u64::from(cx.legend) << 6
            // The clock and the case move with the size of the labels above them.
            | ((cx.small * 10.0).round() as u64) << 8;
        let hall = self
            .art
            .get(ui, "hall", sized(ui, whole.size(), 1760.0), tag, || {
                art::hall(l, grand, track, s.metal)
            });
        if grand {
            let r = moved(art::sky_rect(l), o);
            // The later in the job, the later in the evening.
            let sec = st.elapsed_ms() as f32 / 1000.0;
            let night = if st.mood == Mood::Empty {
                0.0
            } else {
                (sec / (sec + 45.0)).min(1.0)
            };
            for (key, is_night, a) in [("day", false, 1.0), ("night", true, night)] {
                if a > 0.02
                    && let Some(b) = self.art.get(ui, key, sized(ui, r.size(), 680.0), 0, || {
                        art::sky(l, is_night)
                    })
                    && hall.is_some()
                {
                    b.paint(p, r, fade(Color32::WHITE, a));
                }
            }
        }
        match hall {
            Some(b) => b.paint(p, whole, Color32::WHITE),
            None => stand::hall(ui, p, l, grand, track, s.metal),
        }
        let u = art::track_unit(l);
        if grand && !st.project.is_empty() {
            // On one platform "+1 more helper" takes the place of the last name.
            let crowd = st.helpers().filter(|(_, a)| !a.done()).count() > 1
                && with_trains
                && trains::platforms(l) == 1;
            let plates = art::plates(l);
            let free = plates.len() - usize::from(crowd);
            for r in plates.into_iter().take(free) {
                text::put_fit(
                    p,
                    moved(r, o).center(),
                    Align2::CENTER_CENTER,
                    &st.project,
                    SEMI,
                    (27.0 * u).max(11.0) * cx.small,
                    11.0,
                    r.width() - 16.0 * u,
                    rgb(0xfff6e2),
                );
            }
        }
        let spots = spots(l);
        let people: Vec<f32> = spots.iter().map(|s| s.1).collect();
        if with_trains {
            let left = self.trains.show(
                ui,
                p,
                l,
                if grand { &people } else { &[] },
                &mut self.art,
                cx,
            );
            if left > 0 {
                let t = format!("+{left} more helper{}", if left == 1 { "" } else { "s" });
                let mut size = (19.0 * u).max(12.0) * cx.small;
                let mut w = text::width(p, &t, BOLD, size) + 1.4 * size;
                // On one platform it hangs behind the train, over the station's sign there; with
                // more it hangs between two.
                let r = if trains::platforms(l) == 1 {
                    let r = art::plates(l)
                        .last()
                        .map_or(Rect::NOTHING, |r| r.expand(3.0 * u));
                    let x = trains::single_end(l) + 8.0 * u;
                    // It ends inside the window, before the man who stands there.
                    let free = l.w - x - if grand { 54.0 } else { 3.0 } * u;
                    while w > free && size > 9.0 {
                        size -= 0.5;
                        w = text::width(p, &t, BOLD, size) + 1.4 * size;
                    }
                    let h = r.height().max(size * 1.5);
                    let end = (x + w).max(r.right());
                    Rect::from_min_max(
                        pos2(x, r.center().y - h / 2.0),
                        pos2(end, r.center().y + h / 2.0),
                    )
                } else {
                    let c = pos2(l.w / 2.0, l.track + (4.0 * u).max(size * 0.75 - 4.0));
                    Rect::from_center_size(c, vec2(w, size * 1.5))
                };
                let r = moved(r, o);
                p.rect_filled(r.expand(2.0 * u.max(0.6)), 4.0 * u, rgb(0xf4e8cf));
                p.rect_filled(r, 3.0 * u, rgb(0x17423c));
                text::put(
                    p,
                    r.center(),
                    Align2::CENTER_CENTER,
                    &t,
                    BOLD,
                    size,
                    rgb(0xfff6e2),
                );
            }
        }
        if grand {
            self.people(ui, p, l, cx);
        }
        if let Some(r) = l.key {
            key(ui, p, moved(r, o), l, track, cx);
        }
    }

    /// People on the platform; they shift their weight while the agent works.
    fn people(&mut self, ui: &Ui, p: &Painter, l: &Layout, cx: &Cx) {
        let u = art::track_unit(l);
        let size = vec2(120.0, 104.0) * u;
        for (i, (which, x, beat)) in spots(l).iter().enumerate() {
            let Some(b) = self
                .art
                .get(ui, &format!("folk{which}"), size, 0, || art::folk(*which))
            else {
                continue;
            };
            let feet = l.at(x * u, l.track + 118.0 * u);
            #[allow(clippy::cast_possible_truncation)]
            let a = 0.011
                * ((cx.flow / f64::from(*beat) * std::f64::consts::TAU + i as f64 * 2.0).sin()
                    as f32)
                * f32::from(u8::from(!cx.still));
            // Feet are 48 units below the picture's middle.
            let mid = feet - egui::emath::Rot2::from_angle(a) * vec2(0.0, 48.0 * u);
            b.paint_turned(p, mid, size, a, Color32::WHITE);
        }
    }

    fn shake(&self, l: &Layout, cx: &mut Cx) -> Vec2 {
        let st = cx.story;
        let bad = st.now.failed;
        if bad {
            let t = cx.t01(st.now.on, 0.25, 0.55);
            if t > 0.0 && t < 1.0 {
                let a = (1.0 - t) * 5.0 * l.k;
                return vec2((t * 26.0).sin() * a, (t * 26.0).sin().abs() * a * 0.4);
            }
        } else if st.mood == Mood::Done {
            let t = cx.t01(st.mood_on, 0.5, 0.6);
            if t > 0.0 && t < 1.0 {
                return vec2(0.0, (t * 9.5).sin() * (1.0 - t) * 3.5 * l.k);
            }
        }
        Vec2::ZERO
    }

    /// The beam, the board and their flaps.
    fn hanging(
        &mut self,
        ui: &mut Ui,
        p: &Painter,
        l: &Layout,
        s: Taste,
        shift: Vec2,
        cx: &mut Cx,
    ) {
        let st = cx.story;
        let o = l.origin.to_vec2() + shift;
        let k = l.k;
        let halo = art::halo(k);
        // The name plate at the left of the strip.
        let name = if st.agents.is_empty() {
            "GlassBox"
        } else {
            st.main_name()
        };
        let size = (23.0 * k).max(13.0) * cx.small;
        let nw = text::width(p, name, BOLD, size).min(l.strip.width() * 0.2);
        let ph = ((31.0 * k).max(19.0) * cx.small).min(l.strip.height() * 0.8);
        let plate = Rect::from_min_size(
            pos2(
                l.strip.left() + (14.0 * k).max(9.0),
                l.strip.center().y - ph / 2.0 + k * 0.5,
            ),
            vec2((nw + 26.0 * k.max(0.6)).max(78.0 * k), ph),
        );
        let ppp = ui.pixels_per_point();
        let g = (halo * ppp).round() / ppp;
        let tag = s.metal as u64 | ((plate.width() * 4.0) as u64) << 4;
        let r = moved(l.beam, o).expand(g);
        // The board's frame is painted low, for its middle is the same all the way.
        let rim_h = (200.0 * k).min(l.board.height());
        // Drawn with the same margin the picture has.
        let frame = self.art.get(
            ui,
            "board",
            sized(
                ui,
                vec2(l.board.width(), rim_h) + Vec2::splat(2.0 * g),
                2560.0,
            ),
            s.metal as u64,
            || art::board(l, s.metal, rim_h),
        );
        match frame {
            Some(b) => {
                // The top and the bottom as they are, the sides stretched between them.
                let (r, end) = (moved(l.board, o).expand(g), g + rim_h * 0.3);
                let v = end / (rim_h + 2.0 * g);
                for (y0, y1, v0, v1) in [
                    (r.top(), r.top() + end, 0.0, v),
                    (r.top() + end, r.bottom() - end, v, 1.0 - v),
                    (r.bottom() - end, r.bottom(), 1.0 - v, 1.0),
                ] {
                    b.paint_part(
                        p,
                        Rect::from_x_y_ranges(r.x_range(), y0..=y1),
                        Rect::from_min_max(pos2(0.0, v0), pos2(1.0, v1)),
                        Color32::WHITE,
                    );
                }
            }
            None => stand::frame(ui, p, moved(l.board, o), moved(l.inside, o), k, s.metal),
        }
        // The strip with the names of the columns.
        p.rect_filled(
            Rect::from_min_max(
                moved(l.inside, o).min + Vec2::splat(k),
                pos2(l.inside.right() - k, l.rows_top - k) + o,
            ),
            0.0,
            rgb(s.board.strip().0),
        );
        if s.board == Board::Cream {
            // Dark gaps between light flaps would be louder than the letters.
            p.rect_filled(
                Rect::from_min_max(
                    pos2(l.inside.left() + k, l.rows_top - 1.0),
                    l.inside.max - Vec2::splat(k),
                )
                .translate(o),
                0.0,
                rgb(0xbfae8a),
            );
        }
        let beam = self
            .art
            .get(ui, "beam", sized(ui, r.size(), 2160.0), tag, || {
                art::beam(l, s.metal, plate)
            });
        if let Some(b) = beam {
            b.paint(p, r, Color32::WHITE);
        } else {
            stand::frame(ui, p, moved(l.beam, o), moved(l.well, o), k, s.metal);
            p.rect_filled(moved(plate, o), 5.0 * k, rgb(0x7e2419));
        }
        text::put_fit(
            p,
            moved(plate, o).center() + vec2(0.0, 0.5),
            Align2::CENTER_CENTER,
            name,
            BOLD,
            size,
            11.0,
            plate.width() - 12.0 * k,
            rgb(0xfff3da),
        );

        // The strip: the prompt, who the big row is about, the counters.
        let y = l.strip.center().y + 1.5 * k + o.y;
        let mut end = self.strip_end + o.x;
        for (t, at) in &self.caps {
            pressed(
                p,
                *at + shift,
                Align2::RIGHT_CENTER,
                t,
                SEMI,
                cap_size(l, cx.small),
                200.0 * cx.small,
                s.metal,
            );
        }
        let helper = (st.now.agent > 0 && st.mood == Mood::Working)
            .then(|| st.agents.get(st.now.agent))
            .flatten();
        if let Some(a) = helper {
            let c = CREW[usize::from(crew(st.now.agent))];
            let size = cap_size(l, cx.small) * 1.1;
            let w = text::width(p, &a.name, BOLD, size).min(140.0 * k.max(0.7) * cx.small) + size;
            let r = Rect::from_min_max(pos2(end - w, y - ph * 0.42), pos2(end, y + ph * 0.42));
            if r.left() > plate.right() + o.x + 90.0 {
                p.rect_filled(r, 3.0 * k, rgb(c.1));
                text::put_fit(
                    p,
                    r.center(),
                    Align2::CENTER_CENTER,
                    &a.name,
                    BOLD,
                    size,
                    11.0,
                    w - size * 0.6,
                    rgb(c.3),
                );
                end = r.left() - 12.0 * k;
            }
        }
        if st.quiet && st.mood == Mood::Working {
            let r = pressed(
                p,
                pos2(end, y),
                Align2::RIGHT_CENTER,
                "Quiet for a while",
                SEMI,
                cap_size(l, cx.small),
                200.0 * cx.small,
                s.metal,
            );
            end = r.left() - 16.0 * k;
        }
        let from = plate.right() + o.x + 16.0 * k;
        if end - from > 60.0 {
            let t = if st.prompt.is_empty() {
                "No job yet"
            } else {
                st.prompt.as_str()
            };
            pressed(
                p,
                pos2(from, y),
                Align2::LEFT_CENTER,
                t,
                SEMI,
                (25.0 * k).max(14.0) * cx.small,
                end - from,
                s.metal,
            );
        }

        // The names of the columns and the page.
        let ink = rgb(s.board.strip().1);
        let hy = (l.inside.top() + l.rows_top) / 2.0 + o.y;
        let size = (17.0 * k).max(12.0) * cx.small;
        let put =
            |x: f32, a: Align2, t: &str| text::put(p, pos2(x + o.x, hy), a, t, SEMI, size, ink);
        let took = cx.choice("times") == "took";
        let prints = self
            .shown
            .iter()
            .filter(|r| matches!(r, RowId::Print(_)))
            .count();
        let headed = prints == 0;
        if headed && l.time.n > 0 {
            put(
                l.time.x + 1.0,
                Align2::LEFT_CENTER,
                if took { "Took" } else { "Time" },
            );
        }
        if headed {
            put(l.what.x + 1.0, Align2::LEFT_CENTER, "Step");
            if l.who.n > 0 {
                put(l.who.x + 1.0, Align2::LEFT_CENTER, "Who");
            }
            put(l.place.x + 1.0, Align2::LEFT_CENTER, "What");
            put(l.place.right() - 4.0 * k, Align2::RIGHT_CENTER, "Result");
            put(l.status.x + 1.0, Align2::LEFT_CENTER, "Status");
        }

        // The flaps.
        self.under_print(p, l, s, shift, cx);
        let prints = &self.prints;
        let find = |id: u64| {
            prints
                .iter()
                .find(|p| p.print.id == id)
                .and_then(|p| p.baked)
        };
        self.board.draw(p, &self.sheet, s.board, &find, shift, cx);
        self.head.draw(p, &self.sheet, s.board, &find, shift, cx);
        self.nums.draw(p, &self.sheet, s.board, &find, shift, cx);
        self.over_print(ui, p, l, shift, cx);
        self.loose_print(p, l, shift, cx);
        self.pager(ui, p, l, s, shift, cx);
    }

    /// The current print once more, faintly, so its letters carry over the gaps between flaps.
    fn under_print(&self, p: &Painter, l: &Layout, s: Taste, shift: Vec2, cx: &mut Cx) {
        let Some(id) = self.shown.iter().find_map(|r| {
            if let RowId::Print(id) = r {
                Some(*id)
            } else {
                None
            }
        }) else {
            return;
        };
        let Some(b) = self
            .prints
            .iter()
            .find(|p| p.print.id == id)
            .and_then(|p| p.baked)
        else {
            return;
        };
        let a = ease::both(cx.t01((cx.time - self.print_on) as f32, 1.0, 0.5));
        if a <= 0.0 {
            return;
        }
        // The posts between the columns turn with a print too.
        let (pw, ph) = board::print_size(l);
        let left = pos2(l.time.x.min(l.what.x), l.rows_top) + l.origin.to_vec2() + shift;
        let len = Cols::of(l).len;
        let columns = [l.time, l.what, l.who, l.place, l.status];
        let mut posts = Mesh::with_texture(b.id);
        for r in 0..l.rows {
            let Some(f) = self.board.goal(r * len) else {
                continue;
            };
            if !matches!(f.mark, Mark::Print(x) if x == id) {
                continue;
            }
            let y = r as f32 * l.row_h;
            let ground = rgb(s.board.colours(f.style).0);
            let mut end = 0.0;
            for c in columns.iter().filter(|c| c.n > 0) {
                let x = l.origin.x + shift.x + c.x - left.x;
                if x - end > 1.0 {
                    let post = Rect::from_min_max(pos2(end, y), pos2(x, y + l.row_h - 1.0));
                    p.rect_filled(
                        post.translate(left.to_vec2()),
                        0.0,
                        fade(kit::blend(ground, Color32::BLACK, 0.22), a),
                    );
                    let uv = Rect::from_min_max(
                        pos2(end / pw, y / ph),
                        pos2(x / pw, (y + l.row_h - 1.0) / ph),
                    );
                    posts.add_rect_with_uv(
                        post.translate(left.to_vec2()),
                        uv,
                        fade(Color32::WHITE, a * 0.86),
                    );
                }
                end = x + c.pitch * c.n as f32;
            }
        }
        p.add(egui::Shape::mesh(posts));
        // Between two flaps of one print there is a gap: fill it from the print.
        let tint = fade(
            Color32::WHITE,
            a * if s.board == Board::Cream { 0.5 } else { 0.42 },
        );
        let mut m = Mesh::with_texture(b.id);
        for (i, g) in self.board.geo.iter().enumerate() {
            let is = matches!(self.board.goal(i).map(|f| f.mark), Some(Mark::Print(x)) if x == id);
            if !is {
                continue;
            }
            let grow = 1.0;
            let (r, u) = (g.rect.translate(shift), g.print);
            let per = u.size() / g.rect.size();
            m.add_rect_with_uv(
                r.expand(grow),
                Rect::from_min_max(u.min - per * grow, u.max + per * grow),
                tint,
            );
        }
        p.add(egui::Shape::mesh(m));
    }

    /// The words of a print once more on top: a question is read letter by letter, so once it is
    /// up the folds of the flaps no longer cut through it. Before the print is painted, its words
    /// as outlines.
    fn over_print(&mut self, ui: &Ui, p: &Painter, l: &Layout, shift: Vec2, cx: &mut Cx) {
        let Some(id) = self.shown.iter().find_map(|r| match r {
            RowId::Print(id) => Some(*id),
            _ => None,
        }) else {
            return;
        };
        let Some(pr) = self.prints.iter().find(|p| p.print.id == id) else {
            return;
        };
        let left = pos2(l.time.x.min(l.what.x), l.rows_top) + l.origin.to_vec2() + shift;
        let (pw, ph) = board::print_size(l);
        if let (Some(b), true) = (pr.baked, self.sheet.ready()) {
            let most = if cx.story.mood == Mood::Needs {
                0.92
            } else {
                0.6
            };
            let a = ease::both(cx.t01((cx.time - self.print_on) as f32, 1.1, 0.5));
            if a > 0.0 {
                let r = Rect::from_min_size(left, vec2(pw, ph));
                b.paint(p, r, fade(Color32::WHITE, a * most));
            }
            return;
        }
        for line in &pr.print.lines {
            if !text::has_all(line.font, &line.text) {
                continue;
            }
            let side = match line.side {
                sheet::Side::Left => Align2::LEFT_BOTTOM,
                sheet::Side::Centre => Align2::CENTER_BOTTOM,
                sheet::Side::Right => Align2::RIGHT_BOTTOM,
            };
            self.words.put(
                ui,
                p,
                left + line.at.to_vec2(),
                side,
                &line.text,
                line.font,
                line.cap,
                line.max_w,
                line.ink,
            );
        }
    }

    /// Lines of a print in letters the lettering lacks: plain text, once the flaps lie still.
    fn loose_print(&self, p: &Painter, l: &Layout, shift: Vec2, cx: &mut Cx) {
        let Some(id) = self.shown.iter().find_map(|r| {
            if let RowId::Print(id) = r {
                Some(*id)
            } else {
                None
            }
        }) else {
            return;
        };
        let Some(pr) = self.prints.iter().find(|p| p.print.id == id) else {
            return;
        };
        let left = pos2(l.time.x.min(l.what.x), l.rows_top) + l.origin.to_vec2() + shift;
        for line in pr.print.loose() {
            let a = ease::both(cx.t01((cx.time - self.print_on) as f32, 0.9, 0.4));
            if a > 0.0 {
                let at = left + vec2(line.at.x, line.at.y - line.cap / 2.0);
                let anchor = match line.side {
                    sheet::Side::Left => Align2::LEFT_CENTER,
                    sheet::Side::Centre => Align2::CENTER_CENTER,
                    sheet::Side::Right => Align2::RIGHT_CENTER,
                };
                text::put_fit(
                    p,
                    at,
                    anchor,
                    &line.text,
                    if line.font == GOTHIC { SEMI } else { line.font },
                    (line.cap * 1.45).min(60.0),
                    11.0,
                    line.max_w,
                    fade(line.ink, a),
                );
            }
        }
    }

    /// "Page 3 of 5" with a way to older and newer pages.
    fn pager(&mut self, ui: &mut Ui, p: &Painter, l: &Layout, s: Taste, shift: Vec2, cx: &mut Cx) {
        let Some(pages) = self.pages(cx.story, l) else {
            return;
        };
        let n = pages.count();
        if n < 2 {
            return;
        }
        let o = l.origin.to_vec2() + shift;
        let page = pages.page(self.back);
        let k = l.k;
        let size = (16.0 * k).max(12.0) * cx.small;
        let y = (l.inside.top() + l.rows_top) / 2.0 + o.y;
        let h = (l.rows_top - l.inside.top()) - 5.0 * k.max(0.6);
        let ink = rgb(s.board.strip().1);
        let (bg, fg) = s.board.colours(Style::Plain);
        let t = if pages.is_summary(page) {
            "Summary".to_owned()
        } else {
            format!("Page {} of {}", page + 1, n - usize::from(pages.summary))
        };
        let mut w = text::width(p, &t, BOLD, size) + size * 1.2;
        // It stays between the headings.
        let (a, b) = (
            l.place.x + size * 3.2 + o.x,
            l.place.right() - size * 3.6 + o.x,
        );
        w = w.min(b - a - 2.0 * h * 1.3);
        if w < size * 2.5 {
            return;
        }
        let mid = Rect::from_center_size(pos2((a + b) / 2.0, y), vec2(w, h));
        p.rect_filled(mid, 2.0 * k, rgb(bg));
        text::put_fit(
            p,
            mid.center(),
            Align2::CENTER_CENTER,
            &t,
            BOLD,
            size,
            11.0,
            w - 4.0,
            rgb(fg),
        );
        let (mut older, mut newer) = (false, false);
        for (left, on, label) in [
            (true, page > 0, "Older steps"),
            (false, page + 1 < n, "Newer steps"),
        ] {
            let c = if left {
                mid.left() - h * 0.75
            } else {
                mid.right() + h * 0.75
            };
            let r = Rect::from_center_size(pos2(c, y), vec2(h * 1.1, h));
            let d = if left { -1.0 } else { 1.0 } * h * 0.18;
            let mut tint = fade(ink, 0.3);
            if on {
                let hit = kit::hit(ui, r.expand(2.0), ("page", left), label);
                tint = if hit.hovered() { rgb(fg) } else { ink };
                if hit.hovered() {
                    p.rect_filled(r, 2.0 * k, rgb(bg));
                }
                if hit.clicked() {
                    if left { older = true } else { newer = true }
                }
            }
            let tri = Path::poly(
                &[
                    r.center() + vec2(d, 0.0),
                    r.center() + vec2(-d, -h * 0.26),
                    r.center() + vec2(-d, h * 0.26),
                ],
                true,
            );
            let mut i = Ink::for_ui(ui);
            i.fill(&tri, tint);
            i.paint(p);
        }
        if older {
            self.turn(1, cx);
        }
        if newer {
            self.turn(-1, cx);
        }
    }

    fn turn(&mut self, by: i32, cx: &Cx) {
        self.back = if by > 0 {
            self.back + 1
        } else {
            self.back.saturating_sub(1)
        };
        self.last_wheel = cx.time;
    }

    /// The pages the board has now; none while it is one big print.
    fn pages(&self, st: &Story, l: &Layout) -> Option<Pages> {
        if st.mood == Mood::Empty || st.mood == Mood::Needs {
            return None;
        }
        Some(Pages {
            rows: l.rows,
            steps: board::listed(st).len(),
            summary: st.mood == Mood::Done,
        })
    }

    /// Tells every flap what to show.
    #[allow(clippy::too_many_lines)]
    fn tell(&mut self, ui: &Ui, l: &Layout, c: &Counts, s: Taste, cx: &mut Cx) {
        let st = cx.story;
        self.head.dur = 0.095 / s.speed;
        self.board.dur = 0.062 / s.speed;
        self.nums.dur = 0.062 / s.speed;

        // Another task, or news while an older page has not been touched for a while: the newest.
        let list = board::listed(st);
        let seen = (st.task_id, list.len());
        if seen != self.seen {
            if seen.0 != self.seen.0 || cx.time - self.last_wheel > 15.0 {
                self.back = 0;
            }
            self.seen = seen;
        }
        let pages = self.pages(st, l).unwrap_or(Pages {
            rows: l.rows,
            steps: 0,
            summary: false,
        });
        let inside = moved(l.inside, l.origin.to_vec2());
        if pages.count() > 1 && ui.rect_contains_pointer(inside) {
            let by = ui.input(|i| i.smooth_scroll_delta().y);
            if by != 0.0 {
                // One flick turns one page; only a long scroll goes on to the next.
                if cx.time - self.scrolled > 0.12 {
                    (self.wheel, self.flicked) = (0.0, false);
                }
                self.scrolled = cx.time;
                self.wheel += by;
                if self.wheel.abs() > if self.flicked { 120.0 } else { 24.0 } {
                    self.turn(if self.wheel > 0.0 { 1 } else { -1 }, cx);
                    (self.wheel, self.flicked) = (0.0, true);
                }
            }
        } else {
            self.wheel = 0.0;
        }
        self.back = self.back.min(pages.count() - 1);
        let page = pages.page(self.back);

        // The board.
        let took = cx.choice("times") == "took";
        let active = st
            .steps
            .iter()
            .filter(|s| s.active)
            .fold(st.steps.len() as u64, |h, s| h.rotate_left(7) ^ s.seq);
        let key = BoardKey {
            rev: st.rev,
            page,
            now: (st.now.step, st.now.failed),
            quiet: st.quiet,
            mood: st.mood,
            board: s.board,
            took: (took && st.busy()).then_some(st.now_ms / 1000),
            active,
        };
        if self.board_key.as_ref() != Some(&key) {
            let ask = board::Ask {
                page,
                pages,
                list: &list,
                took,
                board: s.board,
                plate: plate_size(l).y + 16.0 * l.k,
                small: cx.small,
            };
            let content = board::content(st, l, &mut self.sheet, &ask);
            self.cut = content.cut;
            let turned = self.board_key.as_ref().is_some_and(|k| k.page != page);
            if let Some(print) = &content.print
                && self.prints.iter().all(|p| p.print.id != print.id)
            {
                self.prints.push(Printed {
                    print: print.clone(),
                    baked: None,
                });
                let extra = self.prints.len().saturating_sub(3);
                self.prints.drain(..extra);
            }
            self.board_key = Some(key);
            let printed = |r: &RowId| matches!(r, RowId::Print(_));
            if content.rows.iter().find(|r| printed(r)) != self.shown.iter().find(|r| printed(r)) {
                self.print_on = if cx.jump { cx.time - 100.0 } else { cx.time };
            }
            self.write(&content, turned, s, cx);
        }
        // Keep the prints on show in memory.
        let (pw, ph) = board::print_size(l);
        let on: Vec<u64> = self
            .shown
            .iter()
            .filter_map(|r| {
                if let RowId::Print(i) = r {
                    Some(*i)
                } else {
                    None
                }
            })
            .collect();
        let busy = self.board.moving();
        self.prints.retain(|p| busy || on.contains(&p.print.id));
        for p in &mut self.prints {
            let print = &p.print;
            p.baked = self.art.get(
                ui,
                &format!("print{}", print.id),
                sized(ui, vec2(pw, ph), 1440.0),
                print.id,
                || print.svg(),
            );
        }

        // The big row.
        let head = words::headline(st, l.letters);
        let hk = (head, l.letters, l.lines);
        if self.head_key.as_ref() != Some(&hk) {
            self.write_head(&hk.0, l, s, cx);
            self.head_key = Some(hk);
            self.waves = 0;
        }

        // The counters.
        let digits: Vec<char> = c
            .iter()
            .skip(self.count_skip)
            .flat_map(|p| p.1.chars())
            .collect();
        // The time comes last.
        let time = digits.len()
            - c.last()
                .map_or(0, |p| p.1.chars().count())
                .min(digits.len());
        let ticks = !self.alive;
        for (i, d) in digits.into_iter().enumerate() {
            let f = Flap::ch(Style::Plain, d);
            if ticks && i >= time {
                self.nums.put(i, f);
            } else {
                self.nums.set(i, f, 0.0, 0, cx);
            }
        }
    }

    fn write(&mut self, c: &Content, turned: bool, s: Taste, cx: &Cx) {
        let len = c.faces.len() / c.rows.len().max(1);
        let rows = c.rows.len();
        let pieces: Vec<bool> = c
            .rows
            .iter()
            .map(|r| matches!(r, RowId::Print(_)))
            .collect();
        let printed = pieces.iter().all(|p| *p);
        let ticks = !self.alive;
        for (r, id) in c.rows.iter().enumerate() {
            let old = self.shown.get(r).copied().unwrap_or_default();
            let fresh = match (old, *id) {
                (RowId::Step(a, _), RowId::Step(b, _)) => a != b,
                (a, b) => a != b,
            };
            for i in 0..len {
                let n = r * len + i;
                let Some(f) = c.faces.get(n) else { continue };
                // The time a step takes so far.
                if ticks && !fresh && !pieces[r] && i < c.time {
                    self.board.put(n, *f);
                    continue;
                }
                let rnd = hash01(
                    (n as u32)
                        .wrapping_mul(97)
                        .wrapping_add(cx.story.rev as u32),
                );
                let more = (hash01(n as u32 ^ 0x55) * 3.0) as u8;
                let (delay, spins) = if pieces[r] {
                    let d = if printed {
                        (rows - 1 - r) as f32 * 0.018 + (i as f32 - len as f32 * 0.5).abs() * 0.007
                    } else {
                        r as f32 * 0.055 + i as f32 * 0.007
                    };
                    (d + rnd * 0.13, 1 + more.min(1))
                } else if fresh {
                    let row = if turned { r as f32 * 0.03 } else { 0.0 };
                    let spins = if f.mark == Mark::None { 0 } else { 1 + more };
                    (row + 0.04 + i as f32 * 0.012 + rnd * 0.07, spins)
                } else {
                    (rnd * 0.05, 0)
                };
                self.board.set(n, *f, delay / s.speed, spins, cx);
            }
        }
        self.shown.clone_from(&c.rows);
    }

    fn write_head(&mut self, h: &words::Headline, l: &Layout, s: Taste, cx: &Cx) {
        let (row, first) = match h.tone {
            Tone::Step => (
                Style::Plain,
                if h.icon == words::Icon::Tick {
                    Style::Good
                } else {
                    style_of(h.kind)
                },
            ),
            Tone::Needs => (Style::Needs, Style::Needs),
            Tone::Bad => (Style::Bad, Style::Bad),
            Tone::Good => (Style::Good, Style::Good),
            Tone::Plain => (Style::Plain, Style::Cream),
        };
        let mut lines = h.rows(l.letters, l.lines);
        // Two rows and one word: the first says who.
        if let [one, two] = lines.as_mut_slice()
            && two.is_empty()
        {
            let st = cx.story;
            let who = st
                .agents
                .get(st.now.agent)
                .map_or("GlassBox", |a| a.name.as_str());
            let who = if h.tone == Tone::Good && !one.starts_with("FINISHED") {
                "Finished"
            } else {
                who
            };
            *two = std::mem::replace(one, words::cut_end(&words::caps(who), l.letters));
        }
        for line in 0..l.lines {
            let t = lines.get(line).map_or("", String::as_str);
            self.sheet.big(t);
            let n = words::flaps(t);
            // Short news stands in the middle, work starts at the left.
            let from = if h.tone == Tone::Step || h.tone == Tone::Bad && n > l.letters / 2 {
                0
            } else {
                (l.letters.saturating_sub(n + 1)) / 2
            };
            let mut faces = vec![Flap::new(row, Mark::None); l.letters + 1];
            faces[0] = Flap::new(
                first,
                if line == 0 {
                    Mark::Icon(h.icon)
                } else {
                    Mark::None
                },
            );
            let mut at = from + 1;
            for c in t.chars() {
                self.sheet.knows(c);
                if let Some(f) = faces.get_mut(at) {
                    *f = Flap::ch(row, c);
                }
                at += if words::wide(c) { 2 } else { 1 };
            }
            for (i, f) in faces.into_iter().enumerate() {
                let n = line * (l.letters + 1) + i;
                let r = hash01(
                    (n as u32)
                        .wrapping_mul(131)
                        .wrapping_add(cx.story.rev as u32),
                );
                let more = (r * 97.0) as u8 % 3;
                let spins = if f.mark == Mark::None {
                    1 + more % 2
                } else {
                    2 + more
                };
                self.head
                    .set(n, f, (i as f32 * 0.026 + r * 0.06) / s.speed, spins, cx);
            }
        }
    }

    /// Yellow or green light from the big row.
    fn glow(&self, p: &Painter, l: &Layout, whole: Rect, dim: f32, cx: &mut Cx) {
        let st = cx.story;
        let (c, a) = match st.mood {
            Mood::Needs => (rgb(0xffd400), dim * 0.33),
            Mood::Done => (
                rgb(0x57c78a),
                ease::both(cx.t01(st.mood_on, 0.2, 0.7)) * 0.2,
            ),
            Mood::Failed => (
                rgb(0xe0402c),
                ease::both(cx.t01(st.mood_on, 0.2, 0.7)) * 0.2,
            ),
            _ => return,
        };
        if a <= 0.0 {
            return;
        }
        let y = l.beam.bottom() + l.origin.y;
        let (none, some) = (fade(c, 0.0), fade(c, a));
        wash(
            p,
            Rect::from_min_max(
                pos2(whole.left(), y - 8.0 * l.k),
                pos2(whole.right(), y + 18.0 * l.k),
            ),
            none,
            some,
        );
        wash(
            p,
            Rect::from_min_max(
                pos2(whole.left(), y + 18.0 * l.k),
                pos2(whole.right(), y + 250.0 * l.k),
            ),
            some,
            none,
        );
    }

    /// The light over `part` of the window, `a` strong.
    #[allow(clippy::too_many_arguments)]
    fn light(
        &mut self,
        ui: &Ui,
        p: &Painter,
        l: &Layout,
        whole: Rect,
        part: Rect,
        grand: bool,
        a: f32,
        cx: &Cx,
    ) {
        let q = 0.25;
        // As soft on any screen.
        let size = whole.size() * q / ui.pixels_per_point();
        let Some(b) = self.art.get(ui, "light", size, u64::from(grand), || {
            art::light(l.w * q, l.h * q, grand)
        }) else {
            return;
        };
        #[allow(clippy::cast_possible_truncation)]
        let breath = 0.86 + 0.14 * (cx.flow / 11.0 * std::f64::consts::PI).cos() as f32;
        let tint = fade(Color32::WHITE, breath * a);
        let uv = |v: Pos2| ((v - whole.min) / whole.size()).to_pos2();
        if part != whole {
            b.paint_part(
                p,
                part,
                Rect::from_min_max(uv(part.min), uv(part.max)),
                tint,
            );
            return;
        }
        let Some(hole) = l
            .case
            .map(|c| moved(c.shrink(art::case_frame(l.k)), l.origin.to_vec2()))
        else {
            b.paint(p, whole, tint);
            return;
        };
        for r in [
            Rect::from_min_max(whole.min, pos2(whole.right(), hole.top())),
            Rect::from_min_max(pos2(whole.left(), hole.bottom()), whole.max),
            Rect::from_min_max(pos2(whole.left(), hole.top()), hole.left_bottom()),
            Rect::from_min_max(hole.right_top(), pos2(whole.right(), hole.bottom())),
        ] {
            if r.is_positive() {
                b.paint_part(p, r, Rect::from_min_max(uv(r.min), uv(r.max)), tint);
            }
        }
    }

    /// The plate with the big button: it rises when the question is up.
    fn button(&mut self, ui: &mut Ui, p: &Painter, l: &Layout, s: Taste, on: f32, cx: &mut Cx) {
        let size = plate_size(l);
        let k = size.y / 178.0;
        let ppp = ui.pixels_per_point();
        let snap = |v: f32| (v * ppp).round() / ppp;
        let at = pos2(
            snap(l.inside.center().x - size.x / 2.0),
            snap(l.inside.bottom() - size.y - 12.0 * l.k),
        );
        let place = moved(Rect::from_min_size(at, size), l.origin.to_vec2());
        let cap = art::console_button(size.x, size.y, k).translate(place.min.to_vec2());
        let r = kit::hit(ui, cap, "open chat", "Open chat");
        if r.clicked() {
            cx.act(LookAction::OpenChat);
        }
        let t = cx.t01(on, 0.5, 0.55);
        if t <= 0.0 {
            return;
        }
        let up = vec2(0.0, (1.0 - ease::back(t)) * 60.0 * k);
        let a = (t * 3.0).min(1.0);
        let g = 10.0 * k;
        if let Some(b) = self.art.get(
            ui,
            "console",
            size + Vec2::splat(2.0 * g),
            s.metal as u64,
            || art::console(size.x, size.y, k, s.metal),
        ) {
            b.paint(p, place.expand(g).translate(up), fade(Color32::WHITE, a));
        } else {
            stand::console(ui, p, place.translate(up), cap.translate(up), k, s.metal);
        }
        if a < 1.0 {
            return;
        }
        yellow_button(
            ui,
            p,
            &mut self.words,
            cap.translate(up),
            k,
            r.hovered(),
            r.is_pointer_button_down_on(),
        );
    }

    /// Clicking a row goes back to that step.
    fn touch_rows(&mut self, ui: &mut Ui, p: &Painter, l: &Layout, cx: &mut Cx) {
        let st = cx.story;
        let o = l.origin.to_vec2();
        let x = l.time.x.min(l.what.x);
        for r in 0..l.rows {
            let Some(RowId::Step(_, i)) = self.shown.get(r).copied() else {
                continue;
            };
            let Some(step) = st.steps.get(i) else {
                continue;
            };
            let row = Rect::from_min_max(
                pos2(x, l.rows_top + r as f32 * l.row_h),
                pos2(l.status.right(), l.rows_top + (r + 1) as f32 * l.row_h),
            );
            let row = moved(row, o);
            let full = crate::story::clip(&crate::story::one_line(&step.full), 160);
            let label = format!("{} {full}", step.verb);
            let h = kit::hit(ui, row, ("row", r), &label);
            if h.hovered() {
                p.rect_filled(
                    row.expand2(vec2(1.0, 0.0)),
                    2.0,
                    Color32::from_white_alpha(22),
                );
            }
            if h.clicked() {
                cx.seek_step(i);
            }
        }
    }

    /// A station sign under the clock.
    fn back_to_now(&mut self, ui: &mut Ui, p: &Painter, l: &Layout, cx: &mut Cx) {
        let size = (22.0 * l.k).max(14.0) * cx.small;
        let w = text::width(p, "Back to now", BOLD, size) + size * 1.8;
        let h = size * 1.75;
        let low = l.case.map_or(l.track - 6.0, |c| c.top() + h * 0.2);
        let y = (l.clock.y + l.clock_r * 0.98).min(low);
        let r = Rect::from_center_size(l.at(l.clock.x, y), vec2(w, h));
        let hit = kit::hit(ui, r, "now", "Back to now");
        sign(ui, p, r, "Back to now", size, hit.hovered());
        if hit.clicked() {
            cx.act(LookAction::GoLive);
        }
    }

    /// Now and then a flap stirs while the agent works; when it needs you, waves run through the
    /// big row, for three seconds at most.
    fn life(&mut self, cx: &mut Cx) {
        let st = cx.story;
        if let Some(n) = &st.needs {
            for (i, at) in [1.25, 2.1].into_iter().enumerate() {
                if usize::from(self.waves) == i && n.on > at && n.on < at + 0.5 {
                    self.waves += 1;
                    for c in 0..self.head.geo.len() {
                        self.head.flick(c, c as f32 * 0.022, cx);
                    }
                    cx.frame(crate::host::Pace::Full);
                }
            }
            if n.on < 2.7 && !cx.still {
                cx.frame(crate::host::Pace::Full);
            }
            return;
        }
        if cx.flow > self.stir {
            let r = hash01((cx.flow * 997.0) as u32);
            self.stir = cx.flow + 2.6 + f64::from(r) * 3.0;
            let i = (r * self.board.geo.len() as f32) as usize;
            self.board.flick(i, 0.0, cx);
            cx.frame(crate::host::Pace::Full);
        }
    }
}

/// An enamel sign with a cream border.
fn sign(ui: &Ui, p: &Painter, r: Rect, t: &str, size: f32, bright: bool) {
    let mut ink = Ink::for_ui(ui);
    let k = r.height() / 38.0;
    ink.fill(
        &Path::rounded(r.translate(vec2(0.0, 3.0 * k)).expand(3.5 * k), 6.0 * k),
        Color32::from_black_alpha(110),
    );
    ink.fill(&Path::rounded(r.expand(3.5 * k), 6.0 * k), rgb(0xf4e8cf));
    ink.fill(
        &Path::rounded(r, 3.5 * k),
        rgb(if bright { 0x226058 } else { 0x17423c }),
    );
    ink.paint(p);
    text::put(
        p,
        r.center() + vec2(0.0, 0.5),
        Align2::CENTER_CENTER,
        t,
        BOLD,
        size,
        rgb(0xfff6e2),
    );
}

/// The big yellow button with its words.
fn yellow_button(
    ui: &Ui,
    p: &Painter,
    words: &mut poster::Words,
    base: Rect,
    k: f32,
    hover: bool,
    down: bool,
) {
    let deep = 9.0 * k;
    let sink = if down { deep * 0.75 } else { 0.0 };
    let cap = Rect::from_min_max(
        base.min + vec2(0.0, sink),
        base.max - vec2(0.0, deep - sink),
    );
    let round = 16.0 * k;
    let mut ink = Ink::for_ui(ui);
    ink.fill(
        &Path::rounded(
            Rect::from_min_max(cap.min + vec2(0.0, round), base.max),
            round,
        ),
        rgb(0x8a6800),
    );
    let (top, low) = if hover {
        (rgb(0xffdf2e), rgb(0xffcb0a))
    } else {
        (rgb(0xffd810), rgb(0xf2be00))
    };
    ink.fill(&Path::rounded(cap, round), Paint::down(cap, top, low));
    let shine = Rect::from_min_max(
        cap.min + vec2(round * 0.6, 2.5 * k),
        pos2(cap.right() - round * 0.6, cap.top() + 5.5 * k),
    );
    ink.fill(
        &Path::rounded(shine, 2.0 * k),
        Color32::from_white_alpha(130),
    );
    ink.paint(p);
    let h = cap.height() * 0.47;
    let h = h * (cap.width() * 0.84 / measure(GOTHIC, "Open chat", h).max(1.0)).min(1.0);
    words.put(
        ui,
        p,
        pos2(cap.center().x, cap.center().y + h * 0.5),
        Align2::CENTER_BOTTOM,
        "Open chat",
        GOTHIC,
        h,
        cap.width() * 0.86,
        rgb(0x171204),
    );
}

/// What the colours mean, on the platform's edge (or on the wall below).
fn key(ui: &Ui, p: &Painter, r: Rect, l: &Layout, on_platform: bool, cx: &Cx) {
    let items: [(Style, &str); 7] = [
        (Style::Blue, "looks up"),
        (Style::Orange, "changes a file"),
        (Style::Cream, "runs or thinks"),
        (Style::Done, "done"),
        (Style::Bad, "failed"),
        (Style::Needs, "needs you"),
        (Style::Crew(0), "helpers have their own colours"),
    ];
    let usual = (16.0 * l.k).max(12.0);
    let board = Board::Black;
    let ink = if on_platform {
        rgb(0x23160d)
    } else {
        rgb(0xe9dcc4)
    };
    // On the platform it stands between the people.
    let r = if on_platform {
        let u = art::track_unit(l);
        let w = r.width() + 2.0 * (r.left() - l.origin.x);
        Rect::from_min_max(
            pos2(l.origin.x + w * 0.5 - 46.0 * u, r.top()),
            pos2(l.origin.x + w - 146.0 * u, r.bottom()),
        )
    } else {
        r
    };
    let room = r.width();
    let width = |t: &str, size: f32| size * 1.2 + text::width(p, t, SEMI, size);
    let total = |n: usize, size: f32| {
        let words: f32 = items[..n].iter().map(|(_, t)| width(t, size)).sum();
        words + size * 1.25 * n.saturating_sub(1) as f32
    };
    let mut n = items.len();
    while n > 0 && total(n, usual.min(usual * cx.small)) > room {
        n -= 1;
    }
    if n < 3 {
        return;
    }
    // Larger only as far as nothing has to go for it.
    let mut size = usual * cx.small;
    while size > usual && total(n, size) > room {
        size = (size - 0.5).max(usual);
    }
    let chip = vec2(size * 0.8, size * 0.95);
    let mut x = r.center().x - total(n, size) / 2.0;
    let mut dots = Ink::for_ui(ui);
    for (s, t) in items.iter().take(n) {
        let c = Rect::from_min_size(pos2(x, r.center().y - chip.y / 2.0), chip);
        dots.fill(
            &Path::rounded(c.expand(0.8), 2.5),
            Color32::from_black_alpha(150),
        );
        dots.fill(&Path::rounded(c, 2.0), rgb(board.colours(*s).0));
        dots.fill(
            &Path::rect(Rect::from_center_size(c.center(), vec2(c.width(), 1.0))),
            Color32::from_black_alpha(130),
        );
        text::put(
            p,
            pos2(c.right() + size * 0.4, r.center().y),
            Align2::LEFT_CENTER,
            t,
            SEMI,
            size,
            ink,
        );
        x += width(t, size) + size * 1.25;
    }
    dots.paint(p);
}

#[cfg(test)]
mod tests {
    use egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    use crate::demo::{self, Scene};
    use crate::{Host, HostInput, LookId, Opts};

    fn rows(h: &Harness) -> Vec<String> {
        let names = h.query_all_by_role(Role::Button);
        names
            .filter_map(|n| n.accesskit_node().label())
            .filter(|l| l.contains('.'))
            .collect()
    }

    #[test]
    fn older_pages_come_by_button_and_by_wheel() {
        let events = Scene::Long.events();
        let (model, session) = (demo::model_at(&events, 300.0), Scene::Long.session());
        let (mut host, opts) = (Host::new(LookId::Flaps), Opts::default());
        let mut h = Harness::builder()
            .with_size(egui::vec2(1200.0, 760.0))
            .with_step_dt(1.0 / 30.0)
            .allow_missing_glyphs()
            .with_context_setup(|ctx| {
                let mut defs = egui::FontDefinitions::default();
                crate::kit::text::add_fonts(&mut defs, super::FACES);
                ctx.set_fonts(defs);
            })
            .build_ui(move |ui| {
                let time = ui.input(|i| i.time);
                let input = HostInput {
                    live: &model,
                    shown: &model,
                    session: &session,
                    opts: &opts,
                    now_ms: demo::ms(300.0),
                    time,
                    replay: None,
                    reduce_motion: false,
                    gpu: None,
                    opacity: 1.0,
                    hud: false,
                };
                let _ = host.ui(ui, ui.max_rect(), &input);
            });
        h.run_steps(5);
        let newest = rows(&h);
        h.get_by_label("Older steps").click();
        h.run_steps(5);
        let older = rows(&h);
        assert!(!older.is_empty() && older != newest, "{older:?}");
        h.get_by_label("Newer steps").click();
        h.run_steps(5);
        assert_eq!(rows(&h), newest);
        // The wheel, over the board.
        h.hover_at(egui::pos2(300.0, 400.0));
        h.run_steps(20);
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 60.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(30);
        assert_eq!(rows(&h), older, "one flick, one page");
    }

    /// Bytes of texture the look holds at its busiest of the moments `at` of the usual task,
    /// without the shared letters of the text drawing.
    fn texture_bytes(size: egui::Vec2, scale: f32, hud: bool, at: &[f64]) -> usize {
        crate::kit::art::draw_at_once(true);
        let events = Scene::Harbor.events();
        let (session, opts) = (Scene::Harbor.session(), Opts::default());
        let mut host = Host::new(LookId::Flaps);
        let mut h = Harness::builder()
            .with_size(size)
            .with_pixels_per_point(scale)
            .with_step_dt(1.0 / 30.0)
            .allow_missing_glyphs()
            .with_context_setup(|ctx| {
                let mut defs = egui::FontDefinitions::default();
                crate::kit::text::add_fonts(&mut defs, super::FACES);
                ctx.set_fonts(defs);
            })
            .build_ui_state(
                move |ui, t: &mut f64| {
                    let model = demo::model_at(&events, *t);
                    let input = HostInput {
                        live: &model,
                        shown: &model,
                        session: &session,
                        opts: &opts,
                        now_ms: demo::ms(*t),
                        time: ui.input(|i| i.time),
                        replay: None,
                        reduce_motion: false,
                        gpu: None,
                        opacity: 1.0,
                        hud,
                    };
                    let _ = host.ui(ui, ui.max_rect(), &input);
                },
                at[0],
            );
        let mut most = 0;
        for t in at {
            for i in 0..150 {
                // What a graphics card allows; the harness says less.
                h.input_mut().max_texture_side = Some(8192);
                *h.state_mut() = t + f64::from(i) / 30.0;
                h.step();
            }
            let tex = h.ctx.tex_manager();
            let now: usize = tex
                .read()
                .allocated()
                .filter(|(_, m)| !m.name.contains("font"))
                .map(|(_, m)| m.bytes_used())
                .sum();
            most = most.max(now);
        }
        most
    }

    #[test]
    fn textures_stay_within_their_share() {
        for scale in [1.0, 1.5, 2.0] {
            let full = texture_bytes(egui::vec2(1440.0, 900.0), scale, false, &[16.0, 42.0, 60.0]);
            let hud = texture_bytes(egui::vec2(460.0, 150.0), scale, true, &[16.0, 42.0, 60.0]);
            println!("scale {scale}: full {full} bytes, HUD {hud} bytes");
            assert!(full > 1_000_000 && full <= 40_500_000, "{scale}: {full}");
            assert!(hud > 100_000 && hud <= 6_000_000, "{scale}: {hud}");
        }
    }
}
