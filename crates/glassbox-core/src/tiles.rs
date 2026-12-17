//! The overview's tile grid: Small, Medium and Large tiles packed into cells.
//!
//! A tile is 1×1 (Small), 2×1 (Medium) or 2×2 (Large) cells of about [`MIN_CELL_W`] points; in a
//! one-column grid Large becomes 1×2 and Medium 1×1. [`pack`] places tiles in order, first fit,
//! with one bitmask of taken cells per row, into buffers the caller keeps, so packing every frame
//! allocates nothing once they have grown. Like CSS `grid-auto-flow: row` it never goes back to
//! fill a hole (tiles keep their reading order) unless asked to pack densely.
//!
//! The same S/M/L sizes are the main view's panel sizes ([`crate::layout::dock`]).

/// Narrowest cell, points.
pub const MIN_CELL_W: f32 = 180.0;
/// Space between cells, points.
pub const GAP: f32 = 8.0;
/// Most columns (one bit each in a row's mask).
pub const MAX_COLS: usize = 64;

/// Small, Medium or Large.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TileSize {
    /// 1×1 cells; a panel collapses to its header bar.
    Small,
    /// 2×1 cells; a panel's usual size.
    #[default]
    Medium,
    /// 2×2 cells; a panel takes the bigger share of its row or column.
    Large,
}

impl TileSize {
    /// Every size, smallest first.
    pub const ALL: [TileSize; 3] = [TileSize::Small, TileSize::Medium, TileSize::Large];

    /// User-facing name.
    pub fn label(self) -> &'static str {
        match self {
            TileSize::Small => "Small",
            TileSize::Medium => "Medium",
            TileSize::Large => "Large",
        }
    }

    /// Cells wide and tall in a grid `cols` columns wide (one column: Large is 1×2, Medium 1×1).
    pub fn span(self, cols: usize) -> (usize, usize) {
        let one = cols <= 1;
        match self {
            TileSize::Small => (1, 1),
            TileSize::Medium if one => (1, 1),
            TileSize::Medium => (2, 1),
            TileSize::Large if one => (1, 2),
            TileSize::Large => (2, 2),
        }
    }

    /// The size for a tile stretched to `w` × `h` cells (fractions allowed), for the resize
    /// grip: past one and a half rows it is Large, past one and a half columns Medium, else
    /// Small.
    pub fn snap(w: f32, h: f32) -> TileSize {
        if !(w.is_finite() && h.is_finite()) {
            TileSize::Medium
        } else if h >= 1.5 {
            TileSize::Large
        } else if w >= 1.5 {
            TileSize::Medium
        } else {
            TileSize::Small
        }
    }
}

/// Where a tile is: its first column and row, and its span in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Cell {
    pub col: u16,
    pub row: u16,
    pub w: u16,
    pub h: u16,
}

impl Cell {
    /// True when the cell `(col, row)` is part of this tile.
    pub fn covers(&self, col: usize, row: usize) -> bool {
        let (c, r) = (usize::from(self.col), usize::from(self.row));
        (c..c + usize::from(self.w)).contains(&col) && (r..r + usize::from(self.h)).contains(&row)
    }

    /// Row-major position of its first cell.
    fn start(&self) -> (u16, u16) {
        (self.row, self.col)
    }
}

/// Columns of cells in a grid `width` points wide: as many as fit at [`MIN_CELL_W`], an even
/// number from two on (so Medium tiles fill whole rows), at most [`MAX_COLS`]; 0 for a degenerate
/// width.
pub fn cols_for(width: f32) -> usize {
    if !width.is_finite() || width < 1.0 {
        return 0;
    }
    // Whole cells only.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = ((width + GAP) / (MIN_CELL_W + GAP)).floor() as usize;
    let n = n.clamp(1, MAX_COLS);
    if n >= 2 { n & !1 } else { n }
}

/// Bits `col .. col + w` of a row's mask.
fn bits(col: usize, w: usize) -> u64 {
    let ones = if w >= 64 { u64::MAX } else { (1u64 << w) - 1 };
    ones << col
}

/// Packs tiles of `sizes`, in order, into a grid `cols` wide: each goes in the first spot it fits
/// at or after the previous tile (anywhere from the top when `dense`). Writes one [`Cell`] per
/// tile to `out` and returns the rows used. `rows` is scratch space (one mask per row); both
/// buffers are cleared and reused, so nothing is allocated once they have grown. `cols` is capped
/// at [`MAX_COLS`]; 0 places nothing.
pub fn pack(
    cols: usize,
    sizes: &[TileSize],
    dense: bool,
    rows: &mut Vec<u64>,
    out: &mut Vec<Cell>,
) -> usize {
    rows.clear();
    out.clear();
    let cols = cols.min(MAX_COLS);
    if cols == 0 {
        return 0;
    }
    let mut cursor = (0usize, 0usize);
    let mut used = 0;
    for size in sizes {
        let (w, h) = size.span(cols);
        let w = w.min(cols);
        let (mut r, mut c) = if dense { (0, 0) } else { cursor };
        loop {
            while rows.len() < r + h {
                rows.push(0);
            }
            let mask = bits(c, w);
            if c + w <= cols && (0..h).all(|dr| rows[r + dr] & mask == 0) {
                for dr in 0..h {
                    rows[r + dr] |= mask;
                }
                // The grid is at most MAX_COLS wide, and its rows fewer than tiles × 2.
                #[allow(clippy::cast_possible_truncation)]
                out.push(Cell {
                    col: c as u16,
                    row: r as u16,
                    w: w as u16,
                    h: h as u16,
                });
                cursor = (r, c + w);
                used = used.max(r + h);
                break;
            }
            c += 1;
            if c + w > cols {
                c = 0;
                r += 1;
            }
        }
    }
    used
}

/// The tile covering cell `(col, row)`.
pub fn tile_at(cells: &[Cell], col: usize, row: usize) -> Option<usize> {
    cells.iter().position(|c| c.covers(col, row))
}

/// Where a tile dropped on cell `(col, row)` goes in the order: the place of the tile there, else
/// of the first tile after that cell in reading order, else the end (the last place).
pub fn drop_index(cells: &[Cell], col: usize, row: usize) -> usize {
    if let Some(i) = tile_at(cells, col, row) {
        return i;
    }
    // Rows and columns past u16 lie after every tile anyway.
    let at = (
        u16::try_from(row).unwrap_or(u16::MAX),
        u16::try_from(col).unwrap_or(u16::MAX),
    );
    cells
        .iter()
        .position(|c| c.start() > at)
        .unwrap_or(cells.len().saturating_sub(1))
}

/// Moves the item at `from` to `to`, shifting the ones between (nothing when either is out of
/// range).
pub fn move_item<T>(items: &mut [T], from: usize, to: usize) {
    if from >= items.len() || to >= items.len() || from == to {
        return;
    }
    if from < to {
        items[from..=to].rotate_left(1);
    } else {
        items[to..=from].rotate_right(1);
    }
}

/// The cell under point `(x, y)` of a grid whose cells are `cell_w` × `cell_h` points with
/// [`GAP`] between them, from its top-left (a point in a gap counts as the cell before it).
pub fn cell_at_point(x: f32, y: f32, cell_w: f32, cell_h: f32) -> (usize, usize) {
    let idx = |v: f32, size: f32| {
        if !(v.is_finite() && size > 0.0) || v <= 0.0 {
            return 0;
        }
        // Whole cells only.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let i = (v / (size + GAP)).floor() as usize;
        i
    };
    (idx(x, cell_w), idx(y, cell_h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use TileSize::{Large, Medium, Small};

    /// A tiny deterministic generator for the property tests (no extra crates).
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            usize::try_from(self.next() % (n as u64)).unwrap_or(0)
        }
        fn sizes(&mut self, n: usize) -> Vec<TileSize> {
            (0..n).map(|_| TileSize::ALL[self.below(3)]).collect()
        }
    }

    /// Checks one packing: every tile placed inside the grid with its size's span, no two tiles
    /// sharing a cell, the rows reported, and (sparse) reading order kept.
    fn check(cols: usize, sizes: &[TileSize], dense: bool, cells: &[Cell], rows: usize) {
        assert_eq!(cells.len(), sizes.len(), "all placed");
        let mut taken = std::collections::HashSet::new();
        let mut bottom = 0;
        for (i, (c, s)) in cells.iter().zip(sizes).enumerate() {
            let (w, h) = s.span(cols);
            assert_eq!((usize::from(c.w), usize::from(c.h)), (w.min(cols), h));
            assert!(
                usize::from(c.col) + usize::from(c.w) <= cols,
                "{c:?} in {cols}"
            );
            for dc in 0..c.w {
                for dr in 0..c.h {
                    assert!(
                        taken.insert((c.col + dc, c.row + dr)),
                        "tile {i} overlaps at {cols} cols: {cells:?}"
                    );
                }
            }
            bottom = bottom.max(usize::from(c.row + c.h));
            if !dense && i > 0 {
                assert!(cells[i - 1].start() <= c.start(), "order kept: {cells:?}");
            }
        }
        assert_eq!(rows, bottom);
    }

    #[test]
    fn packs_without_overlaps_in_order_and_deterministically() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let (mut masks, mut out) = (Vec::new(), Vec::new());
        let (mut masks2, mut out2) = (Vec::new(), Vec::new());
        for _ in 0..3000 {
            let cols = 1 + rng.below(12);
            let n = rng.below(40);
            let sizes = rng.sizes(n);
            for dense in [false, true] {
                let rows = pack(cols, &sizes, dense, &mut masks, &mut out);
                check(cols, &sizes, dense, &out, rows);
                let again = pack(cols, &sizes, dense, &mut masks2, &mut out2);
                assert_eq!((rows, &out), (again, &out2), "deterministic");
            }
        }
    }

    #[test]
    fn one_column_makes_large_tall_and_medium_small() {
        let (mut m, mut out) = (Vec::new(), Vec::new());
        let rows = pack(1, &[Large, Medium, Small], false, &mut m, &mut out);
        assert_eq!(rows, 4);
        assert_eq!((out[0].w, out[0].h), (1, 2));
        assert_eq!((out[1].w, out[1].h, out[1].row), (1, 1, 2));
        assert_eq!(out[2].row, 3);
    }

    #[test]
    fn sparse_keeps_holes_dense_fills_them() {
        let (mut m, mut out) = (Vec::new(), Vec::new());
        // 4 columns: S S, then L does not fit beside them... it does (cols 2-3), then M below.
        pack(4, &[Small, Large, Medium, Small], false, &mut m, &mut out);
        assert_eq!(
            out[1],
            Cell {
                col: 1,
                row: 0,
                w: 2,
                h: 2
            }
        );
        // The last Small does not go back into the hole at (3, 0) ...
        assert_eq!((out[2].col, out[2].row), (0, 2));
        assert_eq!((out[3].col, out[3].row), (2, 2));
        // ... densely it does.
        pack(4, &[Small, Large, Medium, Small], true, &mut m, &mut out);
        assert_eq!((out[3].col, out[3].row), (3, 0));
    }

    #[test]
    fn packing_again_allocates_nothing() {
        let sizes = Rng(7).sizes(64);
        let (mut m, mut out) = (Vec::new(), Vec::new());
        pack(6, &sizes, false, &mut m, &mut out);
        let caps = (m.capacity(), out.capacity());
        let (pm, po) = (m.as_ptr(), out.as_ptr());
        for _ in 0..10 {
            pack(6, &sizes, false, &mut m, &mut out);
        }
        assert_eq!((m.capacity(), out.capacity()), caps);
        assert_eq!((m.as_ptr(), out.as_ptr()), (pm, po), "the same buffers");
    }

    #[test]
    fn degenerate_grids_place_nothing() {
        let (mut m, mut out) = (vec![1], vec![Cell::default()]);
        assert_eq!(pack(0, &[Small, Large], false, &mut m, &mut out), 0);
        assert!(out.is_empty() && m.is_empty());
        assert_eq!(pack(5, &[], false, &mut m, &mut out), 0);
        for w in [0.0, -3.0, f32::NAN, f32::INFINITY] {
            assert_eq!(cols_for(w), 0, "{w}");
        }
    }

    #[test]
    fn columns_are_even_and_about_two_hundred_points() {
        assert_eq!(cols_for(150.0), 1);
        assert_eq!(cols_for(360.0), 1);
        assert_eq!(cols_for(480.0), 2);
        assert_eq!(cols_for(800.0), 4);
        assert_eq!(cols_for(1424.0), 6, "three Medium tiles a row, as before");
        assert_eq!(cols_for(100_000.0), MAX_COLS);
        for w in (1..4000).step_by(7) {
            #[allow(clippy::cast_precision_loss)]
            let c = cols_for(w as f32);
            assert!(c == 1 || c.is_multiple_of(2), "{w}: {c}");
        }
    }

    #[test]
    fn snapping_and_drop_targets() {
        assert_eq!(TileSize::snap(1.1, 0.9), Small);
        assert_eq!(TileSize::snap(1.8, 1.2), Medium);
        assert_eq!(TileSize::snap(2.2, 1.7), Large);
        assert_eq!(TileSize::snap(0.4, 2.4), Large);
        assert_eq!(TileSize::snap(f32::NAN, 1.0), Medium);
        let (mut m, mut out) = (Vec::new(), Vec::new());
        pack(4, &[Medium, Small, Large], false, &mut m, &mut out);
        // M at (0..2, 0), S at (2, 0), L at (0..2, 1..3); (3, 0) is a hole.
        assert_eq!(tile_at(&out, 1, 0), Some(0));
        assert_eq!(drop_index(&out, 1, 2), 2);
        assert_eq!(drop_index(&out, 3, 0), 2, "a hole: the next tile's place");
        assert_eq!(drop_index(&out, 3, 9), 2, "past the end: the last place");
        assert_eq!(drop_index(&[], 0, 0), 0);
        assert_eq!(cell_at_point(0.0, 0.0, 100.0, 50.0), (0, 0));
        assert_eq!(cell_at_point(150.0, 70.0, 100.0, 50.0), (1, 1));
        assert_eq!(cell_at_point(-5.0, f32::NAN, 100.0, 50.0), (0, 0));
        let mut v = [0, 1, 2, 3, 4];
        move_item(&mut v, 0, 3);
        assert_eq!(v, [1, 2, 3, 0, 4]);
        move_item(&mut v, 4, 1);
        assert_eq!(v, [1, 4, 2, 3, 0]);
        move_item(&mut v, 9, 1);
        assert_eq!(v, [1, 4, 2, 3, 0]);
    }
}
