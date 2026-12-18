//! The user's panel placements, on top of the automatic layout.
//!
//! [`Prefs`] says, per panel, where the user put it ([`Spot`]: docked Left, Right or Bottom
//! taking a fraction of the window, or as a tab next to another panel) and how big it is
//! ([`TileSize`]: Small collapses it to a header bar, Large gives its row or column the bigger
//! share). [`compute`] carves the user's placements out of the window first and lets the
//! automatic [`super::compute`] arrangement fill the rest:
//!
//! 1. Small panels become header bars in a shelf above the timeline.
//! 2. Docked panels take columns on the left and right (full height), then a row along the bottom
//!    between them; several on one edge share it.
//! 3. The automatic arrangement lays out what is left in the rest; a slot it leaves empty gives
//!    its room to a neighbour.
//! 4. Panels with nothing to show ([`PanelSet`] `empty`, latched by [`EmptyLatch`] so they do not
//!    flicker) join a neighbour as a tab, giving it their room; they come back once they have
//!    content. User-docked panels stay where the user put them.
//! 5. Panels put next to another join its slot as a tab.
//!
//! Panels the user popped out into windows of their own ([`Prefs::popped`]) are left out of the
//! window altogether, their room going to the others as a docked panel's does.
//!
//! What the window has no room for is set aside (a dock narrower than [`super::MIN_COL_W`], a
//! shelf that would leave the panels shorter than [`super::MIN_ROW_H`]), so the guarantees of
//! [`super::compute`] hold at every size: slots and bars lie inside the window without
//! overlapping, and every panel not popped out is in exactly one slot or bar. In HUD mode, and
//! with no placements and nothing empty, the result is exactly [`super::compute`]'s (less the
//! panels popped out).

use super::{
    Bar, GUTTER, Layout, LayoutInput, MIN_COL_W, MIN_ROW_H, Orientation, PanelId, Rect, Slot,
    arrange, classify, column_of, finish, frame, row_of, share_edge, union,
};
use crate::tiles::TileSize;

/// Height of a collapsed panel's header bar.
pub const BAR_H: f32 = 30.0;
/// Narrowest header bar (more bars than fit at this width wrap to another row).
pub const MIN_BAR_W: f32 = 180.0;
/// Fraction of the width a panel docked left or right takes by default.
pub const SIDE_FRAC: f32 = 0.25;
/// Fraction of the height a panel docked at the bottom takes by default.
pub const BOTTOM_FRAC: f32 = 0.3;
/// How much more weight a Large panel's track gets in the automatic arrangement.
pub const LARGE_BOOST: f32 = 1.6;
/// How much more a Large docked panel's fraction is.
pub const LARGE_DOCK: f32 = 1.4;
/// A panel that got content shows on its own after it kept it this long (at once: what an agent
/// just did shows without delay; [`HIDE_AFTER_MS`] keeps it from flickering).
pub const SHOW_AFTER_MS: u64 = 0;
/// A panel whose content went away stays on its own this long first.
pub const HIDE_AFTER_MS: u64 = 3000;

/// Number of [`PanelId`]s (the index range of [`index`]).
pub const N: usize = 7;

/// A panel's index into per-panel arrays.
pub fn index(p: PanelId) -> usize {
    match p {
        PanelId::Activity => 0,
        PanelId::Code => 1,
        PanelId::Viewport => 2,
        PanelId::Terminal => 3,
        PanelId::Files => 4,
        PanelId::Timeline => 5,
        PanelId::Research => 6,
    }
}

/// Where the user put a panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spot {
    /// Docked on the left, taking this fraction of the width.
    Left(f32),
    /// Docked on the right, taking this fraction of the width.
    Right(f32),
    /// Docked at the bottom, taking this fraction of the height.
    Bottom(f32),
    /// A tab next to this panel.
    TabWith(PanelId),
}

/// The user's placements and sizes, per panel ([`index`]).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Prefs {
    pub spots: [Option<Spot>; N],
    pub sizes: [TileSize; N],
    /// The panels in windows of their own (not laid out here).
    pub popped: PanelSet,
}

impl Prefs {
    /// Where the user put `p` (`None`: the automatic layout places it).
    pub fn spot(&self, p: PanelId) -> Option<Spot> {
        self.spots[index(p)]
    }

    /// How big `p` is.
    pub fn size(&self, p: PanelId) -> TileSize {
        self.sizes[index(p)]
    }

    /// `p` is in a window of its own.
    pub fn is_popped(&self, p: PanelId) -> bool {
        self.popped.contains(p)
    }

    /// Nothing placed, every panel Medium, none popped out.
    pub fn is_default(&self) -> bool {
        *self == Prefs::default()
    }
}

/// A set of panels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub struct PanelSet(u8);

impl PanelSet {
    /// No panel.
    pub const EMPTY: PanelSet = PanelSet(0);

    /// The set of `panels`.
    pub fn of(panels: &[PanelId]) -> PanelSet {
        let mut s = PanelSet::EMPTY;
        for p in panels {
            s.insert(*p);
        }
        s
    }

    pub fn contains(self, p: PanelId) -> bool {
        self.0 & (1 << index(p)) != 0
    }

    pub fn insert(&mut self, p: PanelId) {
        self.0 |= 1 << index(p);
    }

    pub fn remove(&mut self, p: PanelId) {
        self.0 &= !(1 << index(p));
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// How many panels.
    pub fn len(self) -> usize {
        self.0.count_ones() as usize
    }
}

/// Which panels count as empty, latched: a panel that got content counts as having it after
/// [`SHOW_AFTER_MS`], one that lost it as empty after [`HIDE_AFTER_MS`], so a panel never jumps in
/// and out of its slot. The first update (and the first after [`EmptyLatch::reset`], when the
/// view shows another chat) takes the panels as they are.
#[derive(Clone, Copy, Debug, Default)]
pub struct EmptyLatch {
    /// Panels shown as having content.
    shown: PanelSet,
    /// Since when (ms) each panel's content differs from how it is shown.
    since: [Option<u64>; N],
    started: bool,
}

impl EmptyLatch {
    /// Takes the panels as they are on the next update.
    pub fn reset(&mut self) {
        *self = EmptyLatch::default();
    }

    /// Notes which panels have content at `now_ms` (any clock in ms). Returns the panels to treat
    /// as empty, and when (on the same clock) one of them may change next, if one is pending.
    pub fn update(&mut self, has: PanelSet, now_ms: u64) -> (PanelSet, Option<u64>) {
        if !self.started {
            *self = EmptyLatch {
                shown: has,
                since: [None; N],
                started: true,
            };
            return (self.empty(), None);
        }
        let mut next: Option<u64> = None;
        for p in PanelId::ALL {
            let i = index(p);
            let (raw, cur) = (has.contains(p), self.shown.contains(p));
            if raw == cur {
                self.since[i] = None;
                continue;
            }
            let since = *self.since[i].get_or_insert(now_ms);
            let wait = if raw { SHOW_AFTER_MS } else { HIDE_AFTER_MS };
            if now_ms.saturating_sub(since) >= wait {
                if raw {
                    self.shown.insert(p);
                } else {
                    self.shown.remove(p);
                }
                self.since[i] = None;
            } else {
                let at = since.saturating_add(wait);
                next = Some(next.map_or(at, |n| n.min(at)));
            }
        }
        (self.empty(), next)
    }

    /// The panels shown as empty.
    pub fn empty(&self) -> PanelSet {
        let mut s = PanelSet::of(&PanelId::ALL);
        s.0 &= !self.shown.0;
        s
    }
}

/// The layout for `input` with the user's `prefs`, the panels in `empty` joining a neighbour
/// (see the module docs).
pub fn compute(
    input: &LayoutInput,
    previous: Option<Orientation>,
    prefs: &Prefs,
    empty: PanelSet,
) -> Layout {
    if input.hud_mode || (prefs.is_default() && empty.is_empty()) {
        return automatic(input, previous, prefs.popped);
    }
    placed(input, previous, prefs, empty)
        .unwrap_or_else(|| automatic(input, previous, prefs.popped))
}

/// The automatic layout less the panels in `popped`: a slot left with none gives its room to a
/// neighbour; where one has no neighbour to give it to, the rest share the window in one row or
/// column ([`stack`]).
fn automatic(input: &LayoutInput, previous: Option<Orientation>, popped: PanelSet) -> Layout {
    let mut layout = super::compute(input, previous);
    if popped.is_empty() {
        return layout;
    }
    layout.bars.retain(|b| !popped.contains(b.panel));
    for s in &mut layout.slots {
        s.panels.retain(|p| !popped.contains(*p));
    }
    let mut gives_room = true;
    while gives_room && let Some(k) = layout.slots.iter().position(|s| s.panels.is_empty()) {
        gives_room = absorb(&mut layout.slots, k, PanelSet::EMPTY);
    }
    if gives_room {
        return layout;
    }
    let (mut layout, main) = frame(input, previous);
    let rest: Vec<PanelId> = PanelId::ALL
        .into_iter()
        .filter(|p| *p != PanelId::Viewport || input.scene_available)
        .filter(|p| !popped.contains(*p))
        .collect();
    if let Some(main) = main
        && !rest.is_empty()
    {
        layout.slots = stack(main, &rest, main.h > main.w);
    }
    layout
}

/// [`compute`]'s work; `None` where the placements leave a hole the layout cannot fill.
fn placed(
    input: &LayoutInput,
    previous: Option<Orientation>,
    prefs: &Prefs,
    empty: PanelSet,
) -> Option<Layout> {
    let (mut layout, main) = frame(input, previous);
    let Some(mut main) = main else {
        return Some(layout);
    };
    let active: Vec<PanelId> = PanelId::ALL
        .into_iter()
        .filter(|p| *p != PanelId::Viewport || input.scene_available)
        .filter(|p| !prefs.is_popped(*p))
        .collect();
    if active.is_empty() {
        // Every panel is in a window of its own: only the timeline stays.
        return Some(layout);
    }
    let mut auto = PanelSet::of(&active);

    // 1. Small panels: header bars in a shelf above the timeline.
    let smalls: Vec<PanelId> = active
        .iter()
        .copied()
        .filter(|p| prefs.size(*p) == TileSize::Small)
        .collect();
    if !smalls.is_empty() && smalls.len() < active.len() {
        let per_row = super::fit(main.w, MIN_BAR_W).max(1);
        let rows = smalls.len().div_ceil(per_row);
        #[allow(clippy::cast_precision_loss)]
        let shelf_h = rows as f32 * (BAR_H + GUTTER) - GUTTER;
        if main.h - shelf_h - GUTTER >= MIN_ROW_H && main.w >= MIN_BAR_W {
            let top = main.bottom() - shelf_h;
            for (r, row) in smalls.chunks(per_row).enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let (y, k) = (top + r as f32 * (BAR_H + GUTTER), row.len() as f32);
                let w = (main.w - GUTTER * (k - 1.0)) / k;
                for (c, p) in row.iter().enumerate() {
                    #[allow(clippy::cast_precision_loss)]
                    let x = main.x + c as f32 * (w + GUTTER);
                    layout.bars.push(Bar {
                        panel: *p,
                        rect: Rect::new(x, y, w, BAR_H),
                    });
                    auto.remove(*p);
                }
            }
            main.h -= shelf_h + GUTTER;
        }
    }

    // 2. Docked panels: left and right columns, then a row along the bottom between them.
    let mut docked: Vec<Slot> = Vec::new();
    for side in [Side::Left, Side::Right, Side::Bottom] {
        let mut on: Vec<PanelId> = Vec::new();
        let mut frac: f32 = 0.0;
        for p in &active {
            let f = match (side, prefs.spot(*p)) {
                (Side::Left, Some(Spot::Left(f)))
                | (Side::Right, Some(Spot::Right(f)))
                | (Side::Bottom, Some(Spot::Bottom(f))) => f,
                _ => continue,
            };
            // The automatic area keeps at least one panel.
            if !auto.contains(*p) || auto.len() - on.len() <= 1 {
                continue;
            }
            let f = if prefs.size(*p) == TileSize::Large {
                f * LARGE_DOCK
            } else {
                f
            };
            frac = frac.max(if f.is_finite() { f } else { 0.0 });
            on.push(*p);
        }
        if on.is_empty() {
            continue;
        }
        let Some(region) = carve(&mut main, side, frac) else {
            continue;
        };
        for p in &on {
            auto.remove(*p);
        }
        docked.extend(stack(region, &on, side != Side::Bottom));
    }

    // 3. The automatic arrangement of what is left.
    let orientation = classify(main.w, main.h, previous);
    let sub = LayoutInput {
        width: main.w,
        height: main.h,
        ..*input
    };
    let boost = |ps: &[PanelId]| {
        if ps.iter().any(|p| prefs.size(*p) == TileSize::Large) {
            LARGE_BOOST
        } else {
            1.0
        }
    };
    let arranged = finish(
        Layout {
            orientation,
            slots: arrange(main, &sub, orientation, &boost),
            timeline: None,
            bars: Vec::new(),
        },
        &sub,
    );
    let mut slots = arranged.slots;
    for s in &mut slots {
        s.panels.retain(|p| auto.contains(*p));
    }
    while let Some(k) = slots.iter().position(|s| s.panels.is_empty()) {
        if absorb(&mut slots, k, PanelSet::EMPTY) {
            continue;
        }
        // No neighbour to give the room to: a tab of the slot with the most moves there.
        let donor = (0..slots.len())
            .filter(|d| slots[*d].panels.len() > 1)
            .max_by_key(|d| slots[*d].panels.len())?;
        let p = slots[donor].panels.pop()?;
        slots[k].panels.push(p);
    }

    // 4. Panels with nothing to show join a neighbour (automatic slots only).
    // (A slot with no neighbour along a whole edge waits until one next to it has merged.)
    while slots.len() > 1
        && (0..slots.len()).any(|k| {
            slots[k].panels.iter().all(|p| empty.contains(*p)) && absorb(&mut slots, k, empty)
        })
    {}
    slots.extend(docked);

    // 5. Panels put next to another.
    for p in &active {
        let Some(Spot::TabWith(target)) = prefs.spot(*p) else {
            continue;
        };
        let from = slots.iter().position(|s| s.panels.contains(p));
        let to = slots.iter().position(|s| s.panels.contains(&target));
        let (Some(from), Some(to)) = (from, to) else {
            continue;
        };
        if from == to || target == *p {
            continue;
        }
        slots[from].panels.retain(|x| x != p);
        slots[to].panels.push(*p);
        if slots[from].panels.is_empty() && !absorb(&mut slots, from, PanelSet::EMPTY) {
            return None;
        }
    }
    layout.orientation = orientation;
    layout.slots = slots;
    Some(layout)
}

/// An edge of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
    Bottom,
}

/// Cuts a region for `side` taking `frac` of `main` off it, or `None` when what would be left
/// (or the region) is narrower than a column or shorter than a row.
fn carve(main: &mut Rect, side: Side, frac: f32) -> Option<Rect> {
    match side {
        Side::Left | Side::Right => {
            if main.w < 2.0 * MIN_COL_W + GUTTER || main.h < 1.0 {
                return None;
            }
            let w = (frac * main.w).clamp(MIN_COL_W, main.w - MIN_COL_W - GUTTER);
            let x = if side == Side::Left {
                main.x
            } else {
                main.right() - w
            };
            let region = Rect::new(x, main.y, w, main.h);
            if side == Side::Left {
                main.x += w + GUTTER;
            }
            main.w -= w + GUTTER;
            Some(region)
        }
        Side::Bottom => {
            if main.h < 2.0 * MIN_ROW_H + GUTTER || main.w < 1.0 {
                return None;
            }
            let h = (frac * main.h).clamp(MIN_ROW_H, main.h - MIN_ROW_H - GUTTER);
            let region = Rect::new(main.x, main.bottom() - h, main.w, h);
            main.h -= h + GUTTER;
            Some(region)
        }
    }
}

/// Slots for `panels` in `region`: stacked (`vertical`) or side by side where each gets a
/// usable size, else one slot with tabs.
fn stack(region: Rect, panels: &[PanelId], vertical: bool) -> Vec<Slot> {
    #[allow(clippy::cast_precision_loss)]
    let n = panels.len() as f32;
    let (len, min) = if vertical {
        (region.h, MIN_ROW_H)
    } else {
        (region.w, MIN_COL_W)
    };
    if panels.len() > 1 && len >= n * min + (n - 1.0) * GUTTER {
        let tracks: Vec<super::Track> = panels.iter().map(|p| (vec![*p], 1.0)).collect();
        if vertical {
            column_of(region, &tracks)
        } else {
            row_of(region, &tracks)
        }
    } else {
        vec![Slot {
            rect: region,
            panels: panels.to_vec(),
        }]
    }
}

/// Gives slot `k`'s room to a neighbour sharing a whole edge with it (one holding a panel not in
/// `empty` first), its panels becoming tabs there. False when it has no such neighbour.
fn absorb(slots: &mut Vec<Slot>, k: usize, empty: PanelSet) -> bool {
    let rect = slots[k].rect;
    let neighbours = (0..slots.len()).filter(|n| *n != k && share_edge(&slots[*n].rect, &rect));
    let busy = |n: &usize| slots[*n].panels.iter().any(|p| !empty.contains(*p));
    let pick = neighbours
        .clone()
        .find(busy)
        .or_else(|| neighbours.clone().next());
    let Some(n) = pick else {
        return false;
    };
    let moved = std::mem::take(&mut slots[k].panels);
    slots[n].rect = union(&slots[n].rect, &rect);
    slots[n].panels.extend(moved);
    slots.remove(k);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use PanelId::{Activity, Code, Files, Research, Terminal, Viewport};

    fn input(w: f32, h: f32) -> LayoutInput {
        LayoutInput {
            width: w,
            height: h,
            scene_active: true,
            scene_available: true,
            code_active: true,
            terminal_active: true,
            research_active: false,
            hud_mode: false,
        }
    }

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
        fn frac(&mut self) -> f32 {
            #[allow(clippy::cast_precision_loss)]
            let f = (self.below(90) + 5) as f32 / 100.0;
            f
        }
        fn prefs(&mut self) -> Prefs {
            let mut p = Prefs::default();
            for id in PanelId::ALL {
                let i = index(id);
                p.spots[i] = match self.below(7) {
                    0 => Some(Spot::Left(self.frac())),
                    1 => Some(Spot::Right(self.frac())),
                    2 => Some(Spot::Bottom(self.frac())),
                    3 => Some(Spot::TabWith(PanelId::ALL[self.below(6)])),
                    _ => None,
                };
                p.sizes[i] = TileSize::ALL[self.below(3)];
            }
            p
        }
        fn set(&mut self) -> PanelSet {
            let mut s = PanelSet::EMPTY;
            for p in PanelId::ALL {
                if self.below(3) == 0 {
                    s.insert(p);
                }
            }
            s
        }
    }

    /// `l` fits `w` × `h` without overlaps (slots, bars and the timeline) and shows each of
    /// `panels` in exactly one slot or bar.
    fn check(l: &Layout, w: f32, h: f32, panels: &[PanelId], what: &str) {
        let eps = 0.01;
        let mut rects: Vec<Rect> = l.slots.iter().map(|s| s.rect).collect();
        rects.extend(l.bars.iter().map(|b| b.rect));
        rects.extend(l.timeline);
        for r in &rects {
            assert!(r.w > 0.0 && r.h > 0.0, "{what}: {r:?}");
            assert!(r.x >= -eps && r.y >= -eps, "{what}: {r:?}");
            assert!(
                r.right() <= w + eps && r.bottom() <= h + eps,
                "{what}: {r:?}"
            );
        }
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                assert!(!a.intersects(b), "{what}: {a:?} overlaps {b:?}: {l:?}");
            }
        }
        let mut seen: Vec<PanelId> = l.slots.iter().flat_map(|s| s.panels.clone()).collect();
        assert!(l.slots.iter().all(|s| !s.panels.is_empty()), "{what}");
        seen.extend(l.bars.iter().map(|b| b.panel));
        seen.sort();
        let mut all = panels.to_vec();
        all.sort();
        assert_eq!(seen, all, "{what}: each panel once: {l:?}");
    }

    /// No area the automatic layout `plain` fills is left blank in `l`: points sampled over
    /// `plain`'s slots each lie in one of `l`'s slots or bars, or in the gutter beside one.
    fn no_blank_area(l: &Layout, plain: &Layout, what: &str) {
        let near = |x: f32, y: f32| {
            let g = GUTTER + 0.01;
            l.slots
                .iter()
                .map(|s| s.rect)
                .chain(l.bars.iter().map(|b| b.rect))
                .any(|r| x >= r.x - g && x <= r.right() + g && y >= r.y - g && y <= r.bottom() + g)
        };
        for s in &plain.slots {
            let r = s.rect;
            for i in 0..=6u8 {
                for j in 0..=4u8 {
                    let (x, y) = (
                        r.x + r.w * f32::from(i) / 6.0,
                        r.y + r.h * f32::from(j) / 4.0,
                    );
                    assert!(near(x, y), "{what}: blank at ({x}, {y}): {l:?}");
                }
            }
        }
    }

    /// The sweep of `layout`'s guarantee test (every window shape; HUD or not; the scene shown
    /// and active, shown and idle, or not in this view; research or not), with random
    /// placements, sizes and empty panels: the panels fit without overlaps, each shows once, no
    /// area is left blank, the timeline is the automatic layout's, and the HUD is unchanged.
    #[test]
    fn guarantees_hold_with_user_placements_at_every_size() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        for w in (20..=4000).step_by(37) {
            for h in (20..=2600).step_by(41) {
                #[allow(clippy::cast_precision_loss)]
                let (w, h) = (w as f32, h as f32);
                for hud in [false, true] {
                    for (available, active) in [(false, false), (true, false), (true, true)] {
                        let mut i = input(w, h);
                        i.hud_mode = hud;
                        i.scene_available = available;
                        i.scene_active = active;
                        i.research_active = rng.below(2) == 0;
                        let prefs = rng.prefs();
                        let empty = rng.set();
                        let what = format!("{i:?} {prefs:?} {empty:?}");
                        let l = compute(&i, None, &prefs, empty);
                        let panels: Vec<PanelId> = PanelId::ALL
                            .into_iter()
                            .filter(|p| available || *p != Viewport)
                            .collect();
                        check(&l, w, h, &panels, &what);
                        let plain = super::super::compute(&i, None);
                        if hud {
                            assert_eq!(l, plain, "HUD: as before");
                        }
                        assert_eq!(l.timeline, plain.timeline);
                        no_blank_area(&l, &plain, &what);
                        // No placements, nothing empty: the automatic layout itself.
                        let auto = compute(&i, None, &Prefs::default(), PanelSet::EMPTY);
                        assert_eq!(auto, plain, "{i:?}");
                    }
                }
            }
        }
    }

    /// A single tab placement (any panel with any other) and any set of empty panels, at the
    /// shapes where the layout changes most: never a blank area, every panel once.
    #[test]
    fn single_tabs_and_empty_sets_leave_no_gap() {
        // The check sees a slot gone missing.
        let plain = super::super::compute(&input(1424.0, 800.0), None);
        let mut holed = plain.clone();
        holed.slots.pop();
        let caught = std::panic::catch_unwind(|| no_blank_area(&holed, &plain, "a slot gone"));
        assert!(caught.is_err());
        for (w, h) in [
            (1424.0, 800.0),
            (900.0, 700.0),
            (360.0, 900.0),
            (2400.0, 1300.0),
            (640.0, 420.0),
        ] {
            for research in [false, true] {
                let mut i = input(w, h);
                i.research_active = research;
                let plain = super::super::compute(&i, None);
                for a in PanelId::ALL {
                    for b in PanelId::ALL {
                        for bits in 0u8..(1 << 6) {
                            let mut empty = PanelSet::EMPTY;
                            for (k, p) in PanelId::ALL.into_iter().enumerate() {
                                if bits & (1 << k) != 0 {
                                    empty.insert(p);
                                }
                            }
                            let mut prefs = Prefs::default();
                            if a != b {
                                prefs.spots[index(a)] = Some(Spot::TabWith(b));
                            }
                            let what = format!("{w}x{h} {a:?} with {b:?} {empty:?}");
                            let l = compute(&i, None, &prefs, empty);
                            check(&l, w, h, &PanelId::ALL, &what);
                            no_blank_area(&l, &plain, &what);
                        }
                    }
                }
            }
        }
    }

    /// Panels popped out into windows of their own are not laid out, at every shape, with any
    /// placements, sizes and empty panels (HUD or not): the rest fit without overlaps, each once,
    /// and (outside the HUD) leave no area blank; with every panel popped out only the timeline
    /// stays.
    #[test]
    fn popped_panels_leave_the_window() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for w in (20..=4000).step_by(97) {
            for h in (20..=2600).step_by(89) {
                #[allow(clippy::cast_precision_loss)]
                let (w, h) = (w as f32, h as f32);
                for hud in [false, true] {
                    for available in [false, true] {
                        let mut i = input(w, h);
                        i.hud_mode = hud;
                        i.scene_available = available;
                        i.research_active = rng.below(2) == 0;
                        let mut prefs = if rng.below(2) == 0 {
                            Prefs::default()
                        } else {
                            rng.prefs()
                        };
                        prefs.popped = rng.set();
                        let empty = rng.set();
                        let what = format!("{i:?} {prefs:?} {empty:?}");
                        let l = compute(&i, None, &prefs, empty);
                        let panels: Vec<PanelId> = PanelId::ALL
                            .into_iter()
                            .filter(|p| available || *p != Viewport)
                            .filter(|p| !prefs.popped.contains(*p))
                            .collect();
                        check(&l, w, h, &panels, &what);
                        let plain = super::super::compute(&i, None);
                        assert_eq!(l.timeline, plain.timeline, "{what}");
                        if !hud && !panels.is_empty() {
                            no_blank_area(&l, &plain, &what);
                        }
                    }
                }
            }
        }

        // The code panel popped out: in no slot; the others take its room. Docked back (no longer
        // popped): the automatic layout again.
        let i = input(1424.0, 800.0);
        let plain = super::super::compute(&i, None);
        let mut prefs = Prefs::default();
        prefs.popped.insert(Code);
        assert!(!prefs.is_default() && prefs.is_popped(Code));
        let l = compute(&i, None, &prefs, PanelSet::EMPTY);
        assert!(l.slot_of(Code).is_none());
        assert!(l.slot_of(Activity).is_some() && l.slot_of(Files).is_some());
        no_blank_area(&l, &plain, "code popped");
        prefs.popped.remove(Code);
        assert_eq!(compute(&i, None, &prefs, PanelSet::EMPTY), plain);
        // A panel put next to one popped out stays where GlassBox puts it.
        prefs.spots[index(Terminal)] = Some(Spot::TabWith(Research));
        prefs.popped.insert(Research);
        let l = compute(&i, None, &prefs, PanelSet::EMPTY);
        check(
            &l,
            1424.0,
            800.0,
            &[Activity, Code, Viewport, Terminal, Files],
            "tab",
        );
        // Every panel popped out: no slot, the timeline stays.
        let all = Prefs {
            popped: PanelSet::of(&PanelId::ALL),
            ..Prefs::default()
        };
        let l = compute(&i, None, &all, PanelSet::EMPTY);
        assert!(l.slots.is_empty() && l.bars.is_empty());
        assert_eq!(l.timeline, plain.timeline);
    }

    #[test]
    fn no_placements_is_the_automatic_layout() {
        for (w, h) in [
            (1424.0, 800.0),
            (360.0, 900.0),
            (3400.0, 1300.0),
            (200.0, 120.0),
        ] {
            let i = input(w, h);
            assert_eq!(
                compute(&i, None, &Prefs::default(), PanelSet::EMPTY),
                super::super::compute(&i, None)
            );
        }
    }

    #[test]
    fn docks_are_carved_out_first() {
        let mut p = Prefs::default();
        p.spots[index(Activity)] = Some(Spot::Right(0.3));
        p.spots[index(Terminal)] = Some(Spot::Bottom(0.3));
        let l = compute(&input(1600.0, 900.0), None, &p, PanelSet::EMPTY);
        let act = l.slot_of(Activity).expect("feed");
        assert_eq!(act.panels, vec![Activity]);
        assert!((act.rect.right() - 1600.0).abs() < 0.01, "{l:?}");
        assert!((act.rect.w - 480.0).abs() < 0.01);
        let main_h = 900.0 - super::super::TIMELINE_HEIGHT - GUTTER;
        assert!((act.rect.h - main_h).abs() < 0.01, "full height");
        let term = l.slot_of(Terminal).expect("terminal");
        assert_eq!(term.panels, vec![Terminal]);
        assert!((term.rect.bottom() - main_h).abs() < 0.01);
        assert!(term.rect.right() < act.rect.x, "between the side columns");
        // Too small for them: set aside.
        let small = compute(&input(500.0, 300.0), None, &p, PanelSet::EMPTY);
        assert_eq!(small, super::super::compute(&input(500.0, 300.0), None));
    }

    #[test]
    fn tabs_small_bars_and_large_shares() {
        let mut p = Prefs::default();
        p.spots[index(Files)] = Some(Spot::TabWith(Code));
        let l = compute(&input(1424.0, 800.0), None, &p, PanelSet::EMPTY);
        assert_eq!(l.slot_of(Code).expect("code").panels, vec![Code, Files]);
        assert_eq!(l.slot_of(Activity).expect("feed").panels, vec![Activity]);

        let mut p = Prefs::default();
        p.sizes[index(Terminal)] = TileSize::Small;
        p.sizes[index(Files)] = TileSize::Small;
        let l = compute(&input(1424.0, 800.0), None, &p, PanelSet::EMPTY);
        let bars: Vec<PanelId> = l.bars.iter().map(|b| b.panel).collect();
        assert_eq!(bars, vec![Terminal, Files]);
        assert!(l.slot_of(Terminal).is_none());
        assert!(l.bars.iter().all(|b| (b.rect.h - BAR_H).abs() < 0.01));
        let tl = l.timeline.expect("timeline");
        assert!(
            l.bars
                .iter()
                .all(|b| b.rect.bottom() + GUTTER <= tl.y + 0.01)
        );

        let plain = super::super::compute(&input(1424.0, 800.0), None);
        let mut p = Prefs::default();
        p.sizes[index(Code)] = TileSize::Large;
        let l = compute(&input(1424.0, 800.0), None, &p, PanelSet::EMPTY);
        assert!(l.rect(Code).expect("code").w > plain.rect(Code).expect("code").w + 40.0);
        let panels = |l: &Layout| l.slots.iter().map(|s| s.panels.clone()).collect::<Vec<_>>();
        assert_eq!(panels(&l), panels(&plain), "same structure, more room");
    }

    #[test]
    fn empty_panels_join_a_neighbour_and_come_back() {
        let i = input(1424.0, 800.0);
        let plain = super::super::compute(&i, None);
        // No scene, no research yet: their slot gives its room to the terminal's.
        let empty = PanelSet::of(&[Viewport, Research]);
        let l = compute(&i, None, &Prefs::default(), empty);
        assert_eq!(l.slots.len(), plain.slots.len() - 1);
        let term = l.slot_of(Terminal).expect("terminal");
        assert_eq!(term.panels, vec![Terminal, Files, Viewport, Research]);
        let col = plain.rect(Viewport).expect("scene");
        assert!(
            (term.rect.y - col.y).abs() < 0.01,
            "the whole column: {l:?}"
        );
        // A fresh chat with nothing yet: everything waits as tabs next to the feed.
        let all = PanelSet::of(&[Code, Viewport, Research, Terminal, Files]);
        let l = compute(&i, None, &Prefs::default(), all);
        assert_eq!(l.slots.len(), 1, "{l:?}");
        assert_eq!(l.slots[0].panels[0], Activity);
        // Docked panels stay where the user put them.
        let mut p = Prefs::default();
        p.spots[index(Terminal)] = Some(Spot::Left(0.25));
        let l = compute(&i, None, &p, all);
        assert_eq!(l.slot_of(Terminal).expect("t").panels, vec![Terminal]);
        // The feed a bar, the code docked: the empty rest share one slot, whatever their
        // places (some have no neighbour along a whole edge until others merged).
        let mut p = Prefs::default();
        p.spots[index(Code)] = Some(Spot::Left(0.25));
        p.sizes[index(Activity)] = TileSize::Small;
        let empty = PanelSet::of(&[Viewport, Research, Terminal, Files]);
        let l = compute(&i, None, &p, empty);
        assert_eq!(l.slots.len(), 2, "{l:?}");
        assert_eq!(l.bars.len(), 1);
        assert_eq!(l.slot_of(Code).expect("code").panels, vec![Code]);
    }

    #[test]
    fn the_latch_holds_on_a_fake_clock() {
        let mut latch = EmptyLatch::default();
        let none = PanelSet::of(&[Activity]);
        let term = PanelSet::of(&[Activity, Terminal]);
        // First sight: as it is.
        let (e, next) = latch.update(none, 0);
        assert!(e.contains(Terminal) && !e.contains(Activity) && next.is_none());
        // Content arrives: shown on its own at once (`SHOW_AFTER_MS` is zero).
        assert_eq!(SHOW_AFTER_MS, 0);
        let (e, next) = latch.update(term, 100);
        assert!(!e.contains(Terminal));
        assert_eq!(next, None);
        // A blip of content that goes again stays for HIDE_AFTER_MS, then joins again.
        let mut blip = EmptyLatch::default();
        blip.update(none, 0);
        blip.update(term, 10 + SHOW_AFTER_MS);
        assert!(!blip.update(none, 500 + SHOW_AFTER_MS).0.contains(Terminal));
        assert!(
            blip.update(none, 500 + SHOW_AFTER_MS + HIDE_AFTER_MS)
                .0
                .contains(Terminal)
        );
        // Content going away: still shown for HIDE_AFTER_MS.
        let t = 5000;
        let (e, next) = latch.update(none, t);
        assert!(!e.contains(Terminal));
        assert_eq!(next, Some(t + HIDE_AFTER_MS));
        assert!(
            !latch.update(term, t + 1000).0.contains(Terminal),
            "back: nothing to do"
        );
        latch.update(none, t + 2000);
        assert!(
            !latch
                .update(none, t + 2000 + HIDE_AFTER_MS - 1)
                .0
                .contains(Terminal)
        );
        assert!(
            latch
                .update(none, t + 2000 + HIDE_AFTER_MS)
                .0
                .contains(Terminal)
        );
        // Another chat: taken as it is at once.
        latch.reset();
        assert!(!latch.update(term, t + 9000).0.contains(Terminal));
    }

    #[test]
    fn panel_sets() {
        let mut s = PanelSet::of(&[Code, Files]);
        assert_eq!(s.len(), 2);
        assert!(s.contains(Code) && !s.contains(Activity));
        s.remove(Code);
        s.insert(Research);
        assert_eq!(s, PanelSet::of(&[Files, Research]));
        assert!(PanelSet::EMPTY.is_empty());
        let mut seen = std::collections::HashSet::new();
        for p in PanelId::ALL.into_iter().chain([PanelId::Timeline]) {
            assert!(index(p) < N && seen.insert(index(p)));
        }
    }
}
