//! Rows of split flaps: what each shows, what it is turning to, and drawing them.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Align2, Color32, Mesh, Painter, Pos2, Rect, Shape, Vec2, pos2, vec2};

use super::palette::{Board, Style};
use super::sheet::{Face, Mark, RUN, Sheet, Sort, letters};
use crate::host::{Cx, Pace};
use crate::kit::text::Letters;
use crate::kit::{Baked, Ink, Path, hash01, rgb, text};

/// Where a flap is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geo {
    pub rect: Rect,
    pub sort: Sort,
    /// Its part of a print across the whole board, 0..=1.
    pub print: Rect,
    /// How much darker it is than the others: no two flaps are quite alike.
    pub worn: f32,
}

#[derive(Clone, Copy, Debug)]
struct Cell {
    from: Face,
    to: Face,
    /// The flap already falling when the goal changed.
    first: Option<Face>,
    seed: u32,
    spins: u8,
    t0: f64,
    moving: bool,
}

const EMPTY: Face = Face::new(Style::Plain, Mark::None);

/// What a cell looks like at a moment.
enum Look {
    Rest(Face),
    /// `from` falls away and shows `to`; how far (0..=1), and whether it is the last fall.
    Fall {
        from: Face,
        to: Face,
        p: f32,
        last: bool,
    },
}

impl Cell {
    fn resting(face: Face) -> Cell {
        Cell {
            from: face,
            to: face,
            first: None,
            seed: 0,
            spins: 0,
            t0: 0.0,
            moving: false,
        }
    }

    fn step(&self, i: u32) -> Face {
        if i == 0
            && let Some(f) = self.first
        {
            return f;
        }
        if i >= u32::from(self.spins) {
            return self.to;
        }
        let letters = matches!(self.to.mark, Mark::Char(_) | Mark::None);
        if letters {
            let r = hash01(self.seed.wrapping_add(i * 31));
            let c = RUN[((r * RUN.len() as f32) as usize).min(RUN.len() - 1)];
            Face::ch(self.to.style, char::from(c))
        } else {
            EMPTY
        }
    }

    fn look(&self, now: f64, dur: f32) -> Look {
        if !self.moving {
            return Look::Rest(self.to);
        }
        let t = (now - self.t0) as f32;
        if t < 0.0 {
            return Look::Rest(self.from);
        }
        let i = ((t / dur) as u32).min(u32::from(self.spins));
        let last = i == u32::from(self.spins);
        let p = (t - i as f32 * dur) / if last { dur * 1.9 } else { dur };
        if p >= 1.0 {
            return Look::Rest(self.to);
        }
        let from = if i == 0 { self.from } else { self.step(i - 1) };
        Look::Fall {
            from,
            to: self.step(i),
            p,
            last,
        }
    }

    fn over(&self, now: f64, dur: f32) -> bool {
        now - self.t0 >= f64::from(dur * (f32::from(self.spins) + 1.9))
    }
}

/// A row's drawing, kept while nothing in it moves.
#[derive(Default)]
struct Row {
    flat: Option<Arc<Mesh>>,
    prints: Vec<(u64, Arc<Mesh>)>,
    /// Letters and words the texture does not have (yet), drawn as text.
    loose: Vec<Loose>,
    dirty: bool,
    moving: bool,
}

/// A letter or word drawn as text: where, how big, how wide at most.
struct Loose {
    text: String,
    at: Pos2,
    size: f32,
    room: f32,
    ink: Color32,
}

/// A block of flaps, `len` in each row.
pub struct Flaps {
    pub geo: Vec<Geo>,
    cells: Vec<Cell>,
    rows: Vec<Row>,
    len: usize,
    /// Seconds one flap takes to fall.
    pub dur: f32,
    seed: u32,
}

impl Flaps {
    pub fn new(dur: f32) -> Flaps {
        Flaps {
            geo: Vec::new(),
            cells: Vec::new(),
            rows: Vec::new(),
            len: 1,
            dur,
            seed: 1,
        }
    }

    /// Puts the flaps in place. What they show stays when their number stays.
    pub fn place(&mut self, geo: Vec<Geo>, len: usize) {
        if geo.len() != self.cells.len() || len != self.len {
            self.cells = vec![Cell::resting(EMPTY); geo.len()];
            self.len = len.max(1);
            self.rows = (0..geo.len().div_ceil(self.len))
                .map(|_| Row::default())
                .collect();
        }
        self.geo = geo;
        self.redraw();
    }

    /// Throws the kept drawings away.
    pub fn redraw(&mut self) {
        for r in &mut self.rows {
            r.dirty = true;
        }
    }

    /// The words on them, those just turning away too.
    pub fn words(&self) -> impl Iterator<Item = u32> {
        self.cells
            .iter()
            .flat_map(|c| [Some(c.from), Some(c.to), c.first])
            .filter_map(|f| match f?.mark {
                Mark::Word(i) => Some(i),
                _ => None,
            })
    }

    pub fn goal(&self, i: usize) -> Option<Face> {
        self.cells.get(i).map(|c| c.to)
    }

    fn touch(&mut self, i: usize) {
        if let Some(r) = self.rows.get_mut(i / self.len) {
            r.dirty = true;
            r.moving = true;
        }
    }

    #[cfg(test)]
    pub fn show_at_once(&mut self, i: usize, face: Face) {
        self.cells[i].to = face;
    }

    /// Turns flap `i` to `face`, `delay` seconds from now, past `spins` other letters.
    pub fn set(&mut self, i: usize, face: Face, delay: f32, spins: u8, cx: &Cx) {
        let (now, dur) = (cx.time, self.dur);
        let Some(c) = self.cells.get_mut(i) else {
            return;
        };
        if c.to == face {
            if cx.jump && c.moving {
                c.moving = false;
                self.touch(i);
            }
            return;
        }
        self.seed = self.seed.wrapping_add(7919);
        if cx.jump || cx.still {
            *c = Cell::resting(face);
        } else {
            let same_letter =
                c.to.mark == face.mark && matches!(face.mark, Mark::Char(_) | Mark::None);
            let same_flap = plain(c.to.style) && plain(face.style);
            if same_letter && same_flap {
                // Only its brightness changes.
                c.to = face;
                if !c.moving {
                    c.from = face;
                }
            } else {
                match c.look(now, dur) {
                    Look::Rest(f) => {
                        *c = Cell {
                            from: f,
                            to: face,
                            first: None,
                            seed: self.seed,
                            spins,
                            t0: now + f64::from(delay),
                            moving: true,
                        };
                    }
                    Look::Fall { from, to, p, last } => {
                        let done = p * if last { dur * 1.9 } else { dur };
                        *c = Cell {
                            from,
                            to: face,
                            first: Some(to),
                            seed: self.seed,
                            spins: spins + 1,
                            t0: now - f64::from(done.min(dur * 0.98)),
                            moving: true,
                        };
                    }
                }
            }
        }
        self.touch(i);
    }

    /// Shows `face` on flap `i` without turning it.
    pub fn put(&mut self, i: usize, face: Face) {
        if let Some(c) = self.cells.get_mut(i).filter(|c| c.to != face) {
            *c = Cell::resting(face);
            self.touch(i);
        }
    }

    /// Lets flap `i` fall onto the same thing again.
    pub fn flick(&mut self, i: usize, delay: f32, cx: &Cx) {
        if cx.still {
            return;
        }
        let Some(c) = self.cells.get_mut(i).filter(|c| !c.moving) else {
            return;
        };
        *c = Cell {
            from: c.to,
            spins: 0,
            first: None,
            t0: cx.time + f64::from(delay),
            moving: true,
            ..*c
        };
        self.touch(i);
    }

    /// Whether anything moves.
    pub fn moving(&self) -> bool {
        self.rows.iter().any(|r| r.moving)
    }

    /// Draws them in flat colours, where they are going: the first moment, before there is a
    /// texture.
    fn stand_in(&mut self, p: &Painter, sheet: &Sheet, board: Board, shift: Vec2) {
        let mut kept = HashMap::new();
        for (r, row) in self.rows.iter_mut().enumerate() {
            if row.dirty {
                let to = ((r + 1) * self.len).min(self.cells.len());
                let mut ink = Ink::new(p.pixels_per_point());
                for i in r * self.len..to {
                    flat(
                        &mut ink,
                        sheet,
                        board,
                        &self.geo[i],
                        self.cells[i].to,
                        &mut kept,
                    );
                }
                row.flat = Some(ink.into_mesh());
                row.dirty = false;
            }
            if let Some(m) = &row.flat {
                put(p, m.clone(), shift);
            }
        }
    }

    /// Draws them. `prints` finds a print's texture.
    pub fn draw(
        &mut self,
        p: &Painter,
        sheet: &Sheet,
        board: Board,
        prints: &dyn Fn(u64) -> Option<Baked>,
        shift: Vec2,
        cx: &mut Cx,
    ) {
        if !sheet.ready() {
            self.stand_in(p, sheet, board, shift);
            return;
        }
        let (now, dur) = (cx.time, self.dur);
        let mut live = Pen::new(sheet, board);
        let mut any = false;
        for (r, row) in self.rows.iter_mut().enumerate() {
            let from = r * self.len;
            let to = (from + self.len).min(self.cells.len());
            if row.moving {
                let mut still = true;
                for c in &mut self.cells[from..to] {
                    if c.moving {
                        if cx.still || c.over(now, dur) {
                            c.moving = false;
                            c.from = c.to;
                            row.dirty = true;
                        } else {
                            still = false;
                        }
                    }
                }
                row.moving = !still;
            }
            if row.dirty {
                let mut pen = Pen::new(sheet, board);
                row.loose.clear();
                for i in from..to {
                    if !self.cells[i].moving {
                        pen.rest(&self.geo[i], self.cells[i].to);
                        if let Some(l) = loose(sheet, board, &self.geo[i], self.cells[i].to) {
                            row.loose.push(l);
                        }
                    }
                }
                row.flat = Some(Arc::new(pen.mesh));
                row.prints = pen
                    .prints
                    .into_iter()
                    .map(|(id, m)| (id, Arc::new(m)))
                    .collect();
                row.dirty = false;
            }
            if let Some(m) = &row.flat {
                put(p, m.clone(), shift);
            }
            for (id, m) in &row.prints {
                if let Some(b) = prints(*id) {
                    let mut m = m.clone();
                    if m.texture_id != b.id {
                        Arc::make_mut(&mut m).texture_id = b.id;
                    }
                    put(p, m, shift);
                }
            }
            for l in &row.loose {
                text::put_fit(
                    p,
                    l.at + shift,
                    Align2::CENTER_CENTER,
                    &l.text,
                    super::SEMI,
                    l.size,
                    // Rather small than cut to a dot.
                    l.size.min(11.0) * 0.5,
                    l.room,
                    l.ink,
                );
            }
            if row.moving {
                any = true;
                for i in from..to {
                    let c = &self.cells[i];
                    if !c.moving {
                        continue;
                    }
                    match c.look(now, dur) {
                        Look::Rest(f) => live.rest(&self.geo[i], f),
                        Look::Fall { from, to, p, last } => {
                            live.fall(&self.geo[i], from, to, p, last)
                        }
                    }
                }
            }
        }
        if any {
            cx.frame(Pace::Full);
            put(p, Arc::new(live.mesh), shift);
            for (id, mut m) in live.prints {
                if let Some(b) = prints(id) {
                    m.texture_id = b.id;
                    put(p, Arc::new(m), shift);
                }
            }
        }
    }
}

fn plain(s: Style) -> bool {
    matches!(s, Style::Plain | Style::Old | Style::Wrong)
}

fn put(p: &Painter, m: Arc<Mesh>, shift: Vec2) {
    if m.indices.is_empty() {
        return;
    }
    let mut s = Shape::Mesh(m);
    if shift != Vec2::ZERO {
        s.translate(shift);
    }
    p.add(s);
}

/// A letter or word that is not in the texture, as text over the flap (over two for a wide
/// letter): one from another script, or a new one until the texture has it.
fn loose(sheet: &Sheet, board: Board, g: &Geo, f: Face) -> Option<Loose> {
    if sheet.mark(g.sort, f.mark).is_some() {
        // A painted word whose letters the font lacks was left out of the picture.
        match f.mark {
            Mark::Word(i) if !text::has_all(super::SEMI, sheet.word_text(i)) => {}
            _ => return None,
        }
    }
    let spec = sheet.spec(g.sort)?;
    // Capitals of the lettering are 0.7 of its size.
    let size = (spec.cap / spec.h.max(1.0) * g.rect.height() / 0.7).min(60.0);
    let ink = board.ink(f.style);
    match f.mark {
        Mark::Char(c) => {
            let wide = super::words::wide(c);
            let (at, room) = if wide {
                let edge = pos2(g.rect.right(), g.rect.center().y);
                (edge, g.rect.width() * 2.0)
            } else {
                (g.rect.center(), g.rect.width() * 1.05)
            };
            Some(Loose {
                text: c.to_string(),
                at,
                // One size for the letters of a word, though some are wider than others.
                size: size.min(room / if wide { 1.05 } else { 0.72 }),
                room,
                ink,
            })
        }
        Mark::Word(i) => Some(Loose {
            text: sheet.word_text(i).to_owned(),
            at: g.rect.center(),
            size,
            room: g.rect.width() * 0.94,
            ink,
        }),
        _ => None,
    }
}

/// A flap in flat colours with its letter or word, for as long as there is no texture.
fn flat(
    ink: &mut Ink,
    sheet: &Sheet,
    board: Board,
    g: &Geo,
    f: Face,
    kept: &mut HashMap<(Sort, char), Letters>,
) {
    let (bg, fg) = board.colours(f.style);
    let r = g.rect;
    let bg = crate::kit::blend(rgb(bg), Color32::BLACK, g.worn);
    ink.fill(&Path::rect(r), bg);
    let line = (r.height() / 24.0).clamp(0.7, 3.0);
    let fold = Rect::from_center_size(r.center(), vec2(r.width(), line));
    let Some(spec) = sheet.spec(g.sort) else {
        return;
    };
    let cap = spec.cap / spec.h.max(1.0) * r.height();
    let mut write = |l: &Letters, side: f32| {
        let sx = (r.width() * (1.0 - side) / l.width.max(0.01)).min(1.0);
        let at = pos2(r.center().x - l.width * sx / 2.0, r.center().y + cap / 2.0);
        ink.fill(&l.path.map(|q| pos2(at.x + q.x * sx, at.y + q.y)), rgb(fg));
    };
    match f.mark {
        Mark::Char(c) => {
            let l = kept
                .entry((g.sort, c))
                .or_insert_with(|| letters(spec.font, c.encode_utf8(&mut [0; 4]), cap));
            write(l, 0.08);
        }
        Mark::Word(i) => write(&letters(spec.font, sheet.word_text(i), cap), 0.1),
        _ => {}
    }
    ink.fill(&Path::rect(fold), Color32::from_black_alpha(125));
}

/// Collects quads.
struct Pen<'a> {
    sheet: &'a Sheet,
    board: Board,
    mesh: Mesh,
    prints: Vec<(u64, Mesh)>,
}

/// A part of a flap, as fractions of its height: the band of the picture shown.
#[derive(Clone, Copy)]
struct Band(f32, f32);

fn quad(m: &mut Mesh, top: (f32, f32, f32), bottom: (f32, f32, f32), uv: Rect, c: Color32) {
    let base = m.vertices.len() as u32;
    let mut v = |x, y, u, w| {
        m.vertices.push(egui::epaint::Vertex {
            pos: pos2(x, y),
            uv: pos2(u, w),
            color: c,
        });
    };
    v(top.0, top.2, uv.left(), uv.top());
    v(top.1, top.2, uv.right(), uv.top());
    v(bottom.1, bottom.2, uv.right(), uv.bottom());
    v(bottom.0, bottom.2, uv.left(), uv.bottom());
    m.indices
        .extend([base, base + 1, base + 2, base, base + 2, base + 3]);
}

fn cut(uv: Rect, b: Band) -> Rect {
    Rect::from_min_max(
        pos2(uv.left(), uv.top() + uv.height() * b.0),
        pos2(uv.right(), uv.top() + uv.height() * b.1),
    )
}

impl<'a> Pen<'a> {
    fn new(sheet: &'a Sheet, board: Board) -> Pen<'a> {
        Pen {
            sheet,
            board,
            mesh: Mesh::with_texture(sheet.texture()),
            prints: Vec::new(),
        }
    }

    fn solid(&mut self, r: Rect, c: Color32) {
        let w = self.sheet.white();
        quad(
            &mut self.mesh,
            (r.left(), r.right(), r.top()),
            (r.left(), r.right(), r.bottom()),
            Rect::from_min_max(w, w),
            c,
        );
    }

    /// The band `b` of a face between two edges, `shade` darker (or lighter below 0).
    #[allow(clippy::too_many_arguments)]
    fn face(
        &mut self,
        g: &Geo,
        f: Face,
        b: Band,
        top: (f32, f32, f32),
        bottom: (f32, f32, f32),
        shade: f32,
    ) {
        let dim = 1.0 - shade.max(0.0);
        let grey = |c: Color32| {
            if shade <= 0.0 {
                c
            } else {
                Color32::from_rgb(
                    (f32::from(c.r()) * dim) as u8,
                    (f32::from(c.g()) * dim) as u8,
                    (f32::from(c.b()) * dim) as u8,
                )
            }
        };
        if let Some(uv) = self.sheet.blank(g.sort, f.style) {
            // On light flaps the same wear looks like dirt behind the letters.
            let light = self.board == Board::Cream;
            let worn = g.worn * if light { 0.25 } else { 1.0 };
            let worn = Color32::from_gray((255.0 * (1.0 - worn)) as u8);
            quad(&mut self.mesh, top, bottom, cut(uv, b), grey(worn));
        } else {
            // A column that has just come up: plain, until the texture has its flaps.
            let w = Rect::from_min_max(self.sheet.white(), self.sheet.white());
            let bg = rgb(self.board.colours(f.style).0);
            quad(&mut self.mesh, top, bottom, w, grey(bg));
        }
        match f.mark {
            Mark::None => {}
            Mark::Print(id) => {
                let uv = cut(g.print, b);
                let at = self
                    .prints
                    .iter()
                    .position(|(i, _)| *i == id)
                    .unwrap_or_else(|| {
                        self.prints.push((id, Mesh::default()));
                        self.prints.len() - 1
                    });
                quad(
                    &mut self.prints[at].1,
                    top,
                    bottom,
                    uv,
                    grey(Color32::WHITE),
                );
            }
            m => {
                if let Some(uv) = self.sheet.mark(g.sort, m) {
                    quad(
                        &mut self.mesh,
                        top,
                        bottom,
                        cut(uv, b),
                        grey(self.board.ink(f.style)),
                    );
                }
            }
        }
        if shade < 0.0 {
            // Light on the flap as it tips towards the lamp.
            let w = self.sheet.white();
            quad(
                &mut self.mesh,
                top,
                bottom,
                Rect::from_min_max(w, w),
                Color32::from_rgba_unmultiplied(255, 240, 210, (-shade * 255.0) as u8),
            );
        }
    }

    fn rest(&mut self, g: &Geo, f: Face) {
        let r = g.rect;
        self.face(
            g,
            f,
            Band(0.0, 1.0),
            (r.left(), r.right(), r.top()),
            (r.left(), r.right(), r.bottom()),
            0.0,
        );
        self.hinge(g);
    }

    /// As a flap falls: the next letter's top half behind, this one's bottom half below, and the
    /// falling leaf in front, wider as it comes towards you.
    fn fall(&mut self, g: &Geo, from: Face, to: Face, p: f32, last: bool) {
        use std::f32::consts::PI;
        let r = g.rect;
        let (l, rr, y, m, e) = (r.left(), r.right(), r.top(), r.center().y, r.bottom());
        let half = r.height() / 2.0;
        let a = if last {
            if p < 0.62 {
                PI * (p / 0.62).powf(1.7)
            } else {
                PI - 0.3 * (PI * (p - 0.62) / 0.38).sin()
            }
        } else {
            PI * p.powf(1.35)
        };
        let (k, out) = (a.cos(), a.sin() * (r.width() * 0.024).clamp(0.4, 2.0));
        if k > 0.0 {
            let edge = m - half * k;
            let seen = Band(0.0, 0.5 * (1.0 - k));
            self.face(g, to, seen, (l, rr, y), (l, rr, edge), 0.4 * k);
            self.face(g, from, Band(0.5, 1.0), (l, rr, m), (l, rr, e), 0.0);
            self.face(
                g,
                from,
                Band(0.0, 0.5),
                (l - out, rr + out, edge),
                (l, rr, m),
                0.5 * (1.0 - k),
            );
        } else {
            let edge = m - half * k;
            self.face(g, to, Band(0.0, 0.5), (l, rr, y), (l, rr, m), 0.0);
            self.face(
                g,
                from,
                Band(0.5 - 0.5 * k, 1.0),
                (l, rr, edge),
                (l, rr, e),
                0.45 * (1.0 + k) + 0.12,
            );
            self.face(
                g,
                to,
                Band(0.5, 1.0),
                (l, rr, m),
                (l - out, rr + out, edge),
                -0.22 * (1.0 + k),
            );
        }
        self.hinge(g);
    }

    /// The fold, with metal pins on big flaps.
    fn hinge(&mut self, g: &Geo) {
        let r = g.rect;
        let m = r.center().y;
        let dark = Color32::from_rgb(11, 10, 10);
        if !matches!(g.sort, Sort::Big | Sort::Icon) {
            let t = (r.height() / 24.0).clamp(0.7, 1.5);
            // Dark lines across light flaps would be louder than the letters.
            let c = if matches!(g.sort, Sort::Status | Sort::Who) {
                Color32::from_black_alpha(70)
            } else if self.board == Board::Cream && g.sort == Sort::Small {
                Color32::from_rgba_unmultiplied(0x6b, 0x5c, 0x40, 0x70)
            } else {
                Color32::from_black_alpha(125)
            };
            self.solid(
                Rect::from_min_max(pos2(r.left(), m - t / 2.0), pos2(r.right(), m + t / 2.0)),
                c,
            );
            return;
        }
        let n = (r.height() / 138.0).max(0.4);
        let bar = |x0: f32, x1: f32, h: f32| Rect::from_min_max(pos2(x0, m - h), pos2(x1, m + h));
        self.solid(bar(r.left(), r.right(), 1.5 * n), dark);
        self.solid(
            Rect::from_min_max(pos2(r.left(), m + 1.5 * n), pos2(r.right(), m + 2.5 * n)),
            Color32::from_white_alpha(38),
        );
        self.solid(bar(r.left(), r.left() + 4.0 * n, 9.0 * n), dark);
        self.solid(bar(r.right() - 4.0 * n, r.right(), 9.0 * n), dark);
        let pin = Color32::from_rgb(0x8f, 0x85, 0x76);
        self.solid(bar(r.left() + 0.5 * n, r.left() + 3.0 * n, 6.0 * n), pin);
        self.solid(bar(r.right() - 3.0 * n, r.right() - 0.5 * n, 6.0 * n), pin);
    }
}
