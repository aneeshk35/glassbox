//! Where the parts of the recorder go, in design units, for a window of any size and shape.

use egui::{Pos2, Rect, Ui, Vec2, pos2, vec2};

use crate::kit::Stage;

/// The smallest scale: under it labels would be smaller than 11 points.
const LEAST: f32 = 0.76;
/// Width of the paper column with its margins, and of a helper module that sticks out.
const PAPER_W: f32 = 298.0;
pub const MOD_W: f32 = 300.0;
const MOD_STEP: f32 = 312.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dock {
    /// No room: helpers share the strip under the screen.
    None,
    /// Helpers plug in on the right.
    Side,
    /// Helpers plug in below.
    Below,
}

/// All of it.
#[derive(Clone, Debug)]
pub struct Lay {
    pub st: Stage,
    pub body: Rect,
    /// Where the dark block begins.
    pub deep: f32,
    /// The hole of the screen, and its picture.
    pub screen: Rect,
    pub glass: Rect,
    /// Speaker holes, and the slot the paper comes out of.
    pub holes: Option<Rect>,
    pub bar: Option<Rect>,
    /// Each key's hole.
    pub keys: Vec<Rect>,
    pub counter: Option<Rect>,
    pub knob: Option<Pos2>,
    pub tape: Rect,
    pub cassette: Option<Rect>,
    pub meters: Vec<Rect>,
    /// The big key, and the small one next to it.
    pub open: Rect,
    pub back: Option<Rect>,
    pub dock: Dock,
    /// Where helper modules may go, how many side by side and one above the other.
    pub bay: Rect,
    pub cols: usize,
    pub rows: usize,
    /// The paper card that explains the colours, where it lies when helpers are plugged in (or
    /// where there is room for it anyway).
    pub card: Option<Rect>,
    /// The same as a tall slip beside the machine while no helper is there.
    pub slip: Option<Rect>,
    /// The machine floats over the screen: its shadow is short.
    pub pocket: bool,
}

pub fn at(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn count(v: f32) -> usize {
    v.floor().max(0.0) as usize
}

impl Lay {
    /// `keys`: how many job keys; `paper`: the strip is on; `card`: the key to the colours is on.
    pub fn new(ui: &Ui, rect: Rect, keys: usize, paper: bool, card: bool) -> Lay {
        let k = (rect.width() / 1440.0)
            .min(rect.height() / 900.0)
            .max(LEAST);
        let st = Stage {
            rect,
            k,
            w: rect.width() / k,
            h: rect.height() / k,
            px: 1.0 / ui.pixels_per_point(),
        };
        let (w, h) = (st.w, st.h);
        let m = if w < 1000.0 && h < 700.0 {
            12.0
        } else if h < 850.0 || w < 1000.0 {
            20.0
        } else {
            34.0
        };
        let dock = if w >= 1290.0 && h >= 560.0 {
            Dock::Side
        } else if h >= 1040.0 {
            Dock::Below
        } else {
            Dock::None
        };
        let cols = if dock == Dock::Side {
            count((w - 2.0 * m - 1400.0) / MOD_STEP).clamp(1, 3)
        } else {
            1
        };
        #[allow(clippy::cast_precision_loss)]
        let side = if dock == Dock::Side {
            cols as f32 * MOD_STEP - 24.0
        } else {
            0.0
        };
        let below = if dock == Dock::Below { 262.0 } else { 0.0 };
        let body = at(
            m,
            m,
            (w - 2.0 * m - side).max(300.0),
            (h - 2.0 * m - below).max(300.0),
        );
        let low = body.height() < 700.0;
        let (l, r, b) = (body.left() + 24.0, body.right() - 24.0, body.bottom());
        let wide = body.width() >= 880.0;
        let head = if low { 40.0 } else { 46.0 };
        let deep = b - if low { 90.0 } else { 255.0 };
        let key_h = if low { 66.0 } else { 84.0 };
        let key_y = deep - 13.0 - key_h;
        let foot = key_y - 14.0;

        // The right column: speaker and paper above, counter and knob below.
        let col = r - PAPER_W + 2.0;
        let left_w = if wide { col - 22.0 - l } else { r - l };
        let show_paper = paper && wide;
        let screen = at(
            l,
            body.top() + head,
            if show_paper { left_w } else { r - l },
            foot - body.top() - head,
        );
        let holes = show_paper.then(|| {
            Rect::from_min_max(
                pos2(col + 10.0, screen.top() + 10.0),
                pos2(col + 290.0, foot - 26.0),
            )
        });
        let bar = show_paper.then(|| at(col, foot - 25.0, PAPER_W, 17.0));

        let mut open = Rect::NOTHING;
        let mut counter = None;
        let mut knob = None;
        let mut keys_w = left_w;
        if wide {
            counter = Some(at(
                col + 4.0,
                key_y + (key_h - 64.0) / 2.0,
                if low { 116.0 } else { 172.0 },
                64.0,
            ));
            if low {
                open = at(col + 130.0, key_y, PAPER_W - 132.0, key_h);
            } else {
                knob = Some(pos2(col + 255.0, key_y + 41.0));
            }
        } else if low {
            open = at(r - 172.0, key_y, 172.0, key_h);
            keys_w -= 186.0;
        } else {
            counter = Some(at(r - 172.0, key_y + (key_h - 64.0) / 2.0, 172.0, 64.0));
            keys_w -= 190.0;
        }
        #[allow(clippy::cast_precision_loss)]
        let n = keys.max(1) as f32;
        let gap = if n > 5.0 || low { 8.0 } else { 11.5 };
        let key_w = (keys_w - gap * (n - 1.0)) / n;
        #[allow(clippy::cast_precision_loss)]
        let keys = (0..keys)
            .map(|i| at(l + i as f32 * (key_w + gap), key_y, key_w, key_h))
            .collect();

        let tape = at(l, deep + 11.0, r - l, 38.0);
        let row = at(l - 2.0, deep + 74.0, r - l + 4.0, 170.0);
        let mut cassette = None;
        let mut meters = Vec::new();
        let mut back = None;
        if !low {
            let mut x = row.left();
            if row.width() > 660.0 {
                cassette = Some(at(x, row.top(), 262.0, 170.0));
                x += 280.0;
            }
            let n = count((row.right() - x - 270.0) / 150.0).min(4);
            for _ in 0..n {
                meters.push(at(x, row.top() + 5.0, 138.0, 158.0));
                x += 150.0;
            }
            let space = Rect::from_min_max(
                pos2(x + 8.0, row.top() + 3.0),
                pos2(row.right(), row.top() + 165.0),
            );
            open = Rect::from_min_max(space.min, pos2(space.right() - 98.0, space.bottom()));
            back = Some(Rect::from_min_max(
                pos2(space.right() - 92.0, space.top() + 42.0),
                space.max,
            ));
        }

        // Helpers and the card.
        let card_h = 112.0;
        let (bay, rows, card) = match dock {
            Dock::None => (Rect::NOTHING, 0, None),
            Dock::Side => {
                let top = body.top() + 14.0;
                let end = h - m - if card { card_h + 14.0 } else { 6.0 };
                let bay = Rect::from_min_max(pos2(body.right() - 12.0, top), pos2(w, end));
                let rows = count((bay.height() + 18.0) / 318.0).max(1);
                let c = card.then(|| at(body.right() + 16.0, h - m - card_h + 8.0, 272.0, card_h));
                (bay, rows, c)
            }
            Dock::Below => {
                let end = body.right() - if card { 292.0 } else { 0.0 };
                let bay = Rect::from_min_max(
                    pos2(body.left() + 26.0, body.bottom() - 10.0),
                    pos2(end, h),
                );
                let c = card.then(|| at(body.right() - 274.0, body.bottom() + 78.0, 272.0, card_h));
                (bay, 1, c)
            }
        };
        // Beside a machine in the middle there is only room for a narrow slip of paper.
        let slip = (card.is_some() && dock == Dock::Side && cols == 1).then(|| {
            let (wide, high) = (128.0, 224.0);
            let gap = w - side / 2.0 - body.right();
            at(
                body.right() + (gap - wide) / 2.0 + 3.0,
                body.bottom() - high - 14.0,
                wide,
                high,
            )
        });
        let cols = if dock == Dock::Below {
            count((bay.width() + 14.0) / (MOD_W + 14.0)).max(1)
        } else {
            cols
        };
        Lay {
            st,
            body,
            deep,
            screen,
            glass: screen.shrink(10.0),
            holes,
            bar,
            keys,
            counter,
            knob,
            tape,
            cassette,
            meters,
            open,
            back,
            dock,
            bay,
            cols,
            rows,
            card,
            slip,
            pocket: false,
        }
    }

    /// The tall pocket form: the screen, the tape and one key.
    pub fn pocket(ui: &Ui, rect: Rect) -> Lay {
        let k = LEAST.min(rect.width() / 560.0);
        let st = Stage {
            rect,
            k,
            w: rect.width() / k,
            h: rect.height() / k,
            px: 1.0 / ui.pixels_per_point(),
        };
        let body = at(8.0, 6.0, st.w - 24.0, st.h - 24.0);
        let (l, r) = (body.left() + 18.0, body.right() - 18.0);
        let deep = body.bottom() - 84.0;
        let screen = Rect::from_min_max(pos2(l, body.top() + 38.0), pos2(r, deep - 12.0));
        let open = at(r - 164.0, deep + 10.0, 166.0, 62.0);
        Lay {
            st,
            body,
            deep,
            screen,
            glass: screen.shrink(9.0),
            holes: None,
            bar: None,
            keys: Vec::new(),
            counter: None,
            knob: None,
            tape: at(l, deep + 11.0, r - l - 182.0, 38.0),
            cassette: None,
            meters: Vec::new(),
            open,
            back: None,
            dock: Dock::None,
            bay: Rect::NOTHING,
            cols: 1,
            rows: 0,
            card: None,
            slip: None,
            pocket: true,
        }
    }

    /// A rectangle in points.
    pub fn r(&self, u: Rect) -> Rect {
        on(&self.st, u)
    }

    /// How many columns of modules `helpers` helpers take.
    pub fn used(&self, helpers: usize) -> usize {
        helpers.div_ceil(self.rows.max(1)).min(self.cols)
    }

    /// How far everything moves (design units) so that the machine and the modules that are there
    /// lie in the middle of the desk. The places of all parts are those with every module there.
    pub fn centred(&self, used: usize) -> Vec2 {
        #[allow(clippy::cast_precision_loss)]
        match self.dock {
            Dock::None => Vec2::ZERO,
            Dock::Side if used == 0 => vec2((self.cols as f32 * MOD_STEP - 24.0) / 2.0, 0.0),
            Dock::Side => vec2(
                (self.cols - used.min(self.cols)) as f32 * MOD_STEP / 2.0,
                0.0,
            ),
            Dock::Below if used > 0 => Vec2::ZERO,
            // The card needs room below.
            Dock::Below => vec2(0.0, if self.card.is_some() { 62.0 } else { 131.0 }),
        }
    }

    /// Everything moved by `by` design units, to a whole pixel (so lines stay sharp).
    pub fn moved(mut self, by: Vec2) -> Lay {
        let px = self.st.px.max(1.0e-3);
        let d = by * self.st.k;
        let d = vec2((d.x / px).round() * px, (d.y / px).round() * px);
        self.st.rect = self.st.rect.translate(d);
        self
    }

    /// The place of helper module `i` when `n` rows share the height.
    pub fn module(&self, i: usize, rows: usize) -> Rect {
        let rows = rows.max(1);
        #[allow(clippy::cast_precision_loss)]
        match self.dock {
            Dock::Below => at(
                self.bay.left() + i as f32 * (MOD_W + 14.0),
                self.bay.top(),
                MOD_W,
                264.0,
            ),
            _ => {
                let gap = 18.0;
                let h = ((self.bay.height() - gap * (rows - 1) as f32) / rows as f32).min(366.0);
                let (c, r) = (i / rows, i % rows);
                at(
                    self.bay.left() + c as f32 * MOD_STEP,
                    self.bay.top() + r as f32 * (h + gap),
                    MOD_W,
                    h,
                )
            }
        }
    }
}

/// `u` (design units) in points.
pub fn on(st: &Stage, u: Rect) -> Rect {
    Rect::from_min_size(st.p(u.min.x, u.min.y), st.v(u.width(), u.height()))
}
