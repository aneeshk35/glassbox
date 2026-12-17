//! Adaptive layout engine: window size → slots of panels.
//!
//! The central area of the window is divided into *slots*. Each slot shows one panel at a time
//! and lists every panel it can show (the app draws them as tabs), so **every panel stays
//! reachable at every window size**: a wide window gives each panel its own slot, a narrow one
//! stacks them, and a tiny one puts them all behind tabs in a single slot.
//!
//! Guarantees of [`compute`]:
//! * every slot rectangle lies within `[0, width] × [0, height]` and has a positive size;
//! * slots never overlap (they are separated by [`GUTTER`] points);
//! * each of [`PanelId::ALL`] appears in exactly one slot (when the area is non-degenerate);
//! * the timeline strip, when shown, spans the full width under the slots;
//! * degenerate sizes (zero, negative, NaN, infinite) produce an empty layout.
//!
//! The structure depends only on the window size and HUD mode (not on what data has arrived), so
//! panels never jump around while Claude works; [`LayoutInput`]'s activity flags only shift
//! space between panels that share a column. The one exception is a narrow portrait window (a
//! side strip, narrower than [`FEED_FIRST_BELOW_W`]): it puts the feed on top unless the 3D
//! scene has something to show.
//!
//! The Research panel shares the Scene's slot as a tab (`Scene | Research`) where the window has
//! room for columns; a narrow window (one column, under [`RESEARCH_WITH_SCENE_MIN_W`]) puts it
//! behind a tab next to the terminal and files instead, unless the Scene's slot is the larger
//! one. In a view without the scene, Research takes the Scene's slot.
//!
//! [`dock::compute`] lays out on top of [`compute`]: the user's placements (panels docked to an
//! edge, put next to another as a tab, collapsed to a header bar or made larger) and panels with
//! nothing to show joining a neighbour.

pub mod dock;

/// Window shape class (reported for diagnostics and hysteresis).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Orientation {
    /// Landscape: panels side by side.
    Horizontal,
    /// Portrait: panels stacked.
    Vertical,
    /// ≥ 21:10: one more column.
    Ultrawide,
    /// Near-square or small: a grid, or tabs.
    Compact,
}

/// Panels the layout places. The header and status bars are drawn by the app outside the laid-out
/// area; the timeline is a strip, not a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PanelId {
    Activity,
    Code,
    Viewport,
    Terminal,
    Files,
    Timeline,
    /// How Claude gets its information: searches, pages read and visited.
    Research,
}

impl PanelId {
    /// Every panel that lives in a slot, in tab order.
    pub const ALL: [PanelId; 6] = [
        PanelId::Activity,
        PanelId::Code,
        PanelId::Viewport,
        PanelId::Research,
        PanelId::Terminal,
        PanelId::Files,
    ];

    /// Short user-facing name.
    pub fn title(self) -> &'static str {
        match self {
            PanelId::Activity => "Activity",
            PanelId::Code => "Code",
            PanelId::Viewport => "Scene",
            PanelId::Terminal => "Terminal",
            PanelId::Files => "Files",
            PanelId::Timeline => "Timeline",
            PanelId::Research => "Research",
        }
    }
}

/// A rectangle in logical points, origin top-left.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    /// Creates a rectangle.
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    /// x + w.
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    /// y + h.
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    /// w × h.
    pub fn area(&self) -> f32 {
        self.w * self.h
    }
    /// True when the interiors overlap (touching edges do not count).
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }
}

/// What the layout needs to know.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutInput {
    /// Area available for panels and the timeline (logical points).
    pub width: f32,
    pub height: f32,
    /// The 3D scene has objects.
    pub scene_active: bool,
    /// This view shows the 3D scene at all (only the main window's does). Without it the Scene
    /// panel has no slot: a slot it had alone goes to another panel.
    pub scene_available: bool,
    /// A file is being shown in the code panel.
    pub code_active: bool,
    /// Shell output exists.
    pub terminal_active: bool,
    /// The chat has research to show: the Scene / Research slot gets the room an active scene
    /// gets.
    pub research_active: bool,
    /// HUD mode: no timeline, and the Code and Scene panels get the most room.
    pub hud_mode: bool,
}

/// One region of the window: shows one of `panels` at a time (tabs when there are several).
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    /// Where the slot is.
    pub rect: Rect,
    /// Panels this slot can show, in tab order (never empty).
    pub panels: Vec<PanelId>,
}

/// Result of [`compute`].
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// Shape class used.
    pub orientation: Orientation,
    /// The slots.
    pub slots: Vec<Slot>,
    /// The timeline strip, if shown.
    pub timeline: Option<Rect>,
    /// Panels collapsed to a header bar (sized Small by the user, see [`dock`]); always empty
    /// from [`compute`].
    pub bars: Vec<Bar>,
}

/// A panel collapsed to its header bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    /// The panel.
    pub panel: PanelId,
    /// Where its bar is.
    pub rect: Rect,
}

impl Layout {
    /// The slot that can show `id`.
    pub fn slot_of(&self, id: PanelId) -> Option<&Slot> {
        self.slots.iter().find(|s| s.panels.contains(&id))
    }

    /// Rectangle of the slot that can show `id` (or the timeline strip).
    pub fn rect(&self, id: PanelId) -> Option<Rect> {
        if id == PanelId::Timeline {
            return self.timeline;
        }
        self.slot_of(id).map(|s| s.rect)
    }
}

/// Space between slots, in points.
pub const GUTTER: f32 = 8.0;
/// Height of the timeline strip.
pub const TIMELINE_HEIGHT: f32 = 40.0;
/// Below this height there is no timeline strip (the space goes to the panels).
pub const TIMELINE_MIN_AREA_H: f32 = 220.0;
/// Aspect-ratio band around each threshold inside which the previous orientation is kept.
pub const HYSTERESIS: f32 = 0.06;
/// Narrowest useful column.
pub const MIN_COL_W: f32 = 290.0;
/// Shortest useful row.
pub const MIN_ROW_H: f32 = 150.0;
/// Portrait windows narrower than this (side strips) stack the feed first, then the code, and
/// the 3D scene last, unless the scene has objects.
pub const FEED_FIRST_BELOW_W: f32 = 420.0;
/// Narrower than this (one column), the Research panel is a tab next to the terminal and files
/// rather than next to the scene.
pub const RESEARCH_WITH_SCENE_MIN_W: f32 = 2.0 * MIN_COL_W + GUTTER;

/// Aspect (w/h) at or above which a window is ultrawide.
const ULTRAWIDE_MIN: f32 = 2.1;
/// Aspect at or above which a window is horizontal.
const HORIZONTAL_MIN: f32 = 1.15;
/// Aspect at or below which a window is vertical.
const VERTICAL_MAX: f32 = 0.87;

/// Position of an orientation on the aspect-ratio axis.
fn rank(o: Orientation) -> u8 {
    match o {
        Orientation::Vertical => 0,
        Orientation::Compact => 1,
        Orientation::Horizontal => 2,
        Orientation::Ultrawide => 3,
    }
}

fn classify_aspect(aspect: f32) -> Orientation {
    if aspect >= ULTRAWIDE_MIN {
        Orientation::Ultrawide
    } else if aspect >= HORIZONTAL_MIN {
        Orientation::Horizontal
    } else if aspect <= VERTICAL_MAX {
        Orientation::Vertical
    } else {
        Orientation::Compact
    }
}

/// Classifies a window shape, with hysteresis around thresholds when `previous` is given: a
/// window keeps its previous orientation while its aspect ratio is within [`HYSTERESIS`] of the
/// threshold separating it from an adjacent orientation.
pub fn classify(width: f32, height: f32, previous: Option<Orientation>) -> Orientation {
    let aspect = if height > 0.0 && width.is_finite() && height.is_finite() {
        (width / height).max(0.0)
    } else {
        1.0
    };
    let base = classify_aspect(aspect);
    let Some(prev) = previous else {
        return base;
    };
    if prev == base {
        return base;
    }
    let (lo, hi) = (rank(prev).min(rank(base)), rank(prev).max(rank(base)));
    if hi - lo != 1 {
        return base;
    }
    let threshold = match lo {
        0 => VERTICAL_MAX,
        1 => HORIZONTAL_MIN,
        _ => ULTRAWIDE_MIN,
    };
    if (aspect - threshold).abs() < HYSTERESIS {
        prev
    } else {
        base
    }
}

/// How many tracks of at least `min` fit in `total` with gutters between them.
pub(crate) fn fit(total: f32, min: f32) -> usize {
    if total < min {
        return if total > 0.0 { 1 } else { 0 };
    }
    // Truncation is the intent: whole tracks only.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = ((total + GUTTER) / (min + GUTTER)).floor() as usize;
    n.max(1)
}

use PanelId::{Activity, Code, Files, Research, Terminal, Viewport};

/// A slot description before placement: panels and a size weight.
pub(crate) type Track = (Vec<PanelId>, f32);

/// Computes the layout for `input`.
pub fn compute(input: &LayoutInput, previous: Option<Orientation>) -> Layout {
    let (mut layout, main) = frame(input, previous);
    let Some(main) = main else {
        return layout;
    };
    layout.slots = arrange(main, input, layout.orientation, &|_| 1.0);
    finish(layout, input)
}

/// The window's orientation and timeline strip, and the area left for the slots (`None` for a
/// degenerate size, whose layout is empty).
pub(crate) fn frame(input: &LayoutInput, previous: Option<Orientation>) -> (Layout, Option<Rect>) {
    let w = input.width;
    let h = input.height;
    let orientation = classify(w, h, previous);
    let mut layout = Layout {
        orientation,
        slots: Vec::new(),
        timeline: None,
        bars: Vec::new(),
    };
    if !(w.is_finite() && h.is_finite()) || w < 1.0 || h < 1.0 {
        return (layout, None);
    }
    let mut main = Rect::new(0.0, 0.0, w, h);
    if !input.hud_mode && h >= TIMELINE_MIN_AREA_H && w >= 160.0 {
        let main_h = h - TIMELINE_HEIGHT - GUTTER;
        main = Rect::new(0.0, 0.0, w, main_h);
        layout.timeline = Some(Rect::new(0.0, main_h + GUTTER, w, TIMELINE_HEIGHT));
    }
    (layout, Some(main))
}

/// The automatic arrangement of every panel in `main` (Research included, the Scene still in;
/// see [`finish`]). `boost` scales the weight of a track holding the given panels (1: as
/// designed; the dock gives a Large panel's track more).
pub(crate) fn arrange(
    main: Rect,
    input: &LayoutInput,
    orientation: Orientation,
    boost: &dyn Fn(&[PanelId]) -> f32,
) -> Vec<Slot> {
    let w = main.w;
    let t =
        |panels: &[PanelId], weight: f32| -> Track { (panels.to_vec(), weight * boost(panels)) };
    let cols = fit(main.w, MIN_COL_W);
    let rows = fit(main.h, MIN_ROW_H);

    if input.hud_mode {
        // Code and Scene first; the rest behind tabs.
        let (a, b): (&[PanelId], &[PanelId]) = if input.scene_active {
            (&[Code, Activity, Terminal, Files], &[Viewport])
        } else {
            (&[Code, Viewport, Files], &[Activity, Terminal])
        };
        let tracks = vec![t(a, 0.56), t(b, 0.44)];
        let mut slots = if cols >= 2 && main.w >= main.h {
            row_of(main, &tracks)
        } else if rows >= 2 {
            let mut tracks = tracks;
            tracks.reverse();
            column_of(main, &tracks)
        } else {
            vec![single(main)]
        };
        place_research(&mut slots, main.w < RESEARCH_WITH_SCENE_MIN_W);
        return slots;
    }

    // Weights that shift with activity, inside a column.
    let scene_w = if input.scene_active || input.research_active {
        0.62
    } else {
        0.5
    };
    let term_w = 1.0 - scene_w;
    // A side strip reads like a feed: what Claude does on top, the code under it, the scene last.
    let feed_first =
        w < FEED_FIRST_BELOW_W && orientation == Orientation::Vertical && !input.scene_active;

    let mut slots = if cols >= 5 && orientation == Orientation::Ultrawide && rows >= 2 {
        // Files | Activity | Code | Scene over Terminal.
        let mut out = row_of(
            main,
            &[
                t(&[Files], 0.13),
                t(&[Activity], 0.2),
                t(&[Code], 0.33),
                t(&[Viewport], 0.34),
            ],
        );
        split_last_vertically(&mut out, &[t(&[Viewport], scene_w), t(&[Terminal], term_w)]);
        out
    } else if cols >= 4 && rows < 3 {
        // Wide and short: a row of columns.
        row_of(
            main,
            &[
                t(&[Activity, Files], 0.22),
                t(&[Code], 0.32),
                t(&[Viewport], 0.26),
                t(&[Terminal], 0.2),
            ],
        )
    } else if cols >= 3 && orientation != Orientation::Vertical {
        let mut out = row_of(
            main,
            &[
                t(&[Activity, Files], 0.24),
                t(&[Code], 0.4),
                t(&[Viewport, Terminal], 0.36),
            ],
        );
        if rows >= 3 {
            split_last_vertically(
                &mut out,
                &[t(&[Viewport], scene_w), t(&[Terminal, Files], term_w)],
            );
            // Files moved next to the terminal: the activity column shows only the feed.
            if let Some(first) = out.first_mut() {
                first.panels = vec![Activity];
            }
        }
        out
    } else if rows >= 3 && feed_first {
        column_of(
            main,
            &[
                t(&[Activity, Terminal, Files], 0.44),
                t(&[Code], 0.34),
                t(&[Viewport], 0.22),
            ],
        )
    } else if rows >= 3 && (orientation == Orientation::Vertical || cols < 2) {
        // Portrait: Scene / Code / feed (+ terminal beside it when there is room).
        let mut out = column_of(
            main,
            &[
                t(&[Viewport], 0.34),
                t(&[Code], 0.36),
                t(&[Activity, Terminal, Files], 0.3),
            ],
        );
        if cols >= 2
            && let Some(last) = out.pop()
        {
            out.extend(row_of(
                last.rect,
                &[t(&[Activity, Files], 0.5), t(&[Terminal], 0.5)],
            ));
        }
        out
    } else if cols >= 2 && rows >= 2 {
        // Near-square: 2 × 2 grid.
        let top = Rect::new(main.x, main.y, main.w, (main.h - GUTTER) * 0.56);
        let bottom = Rect::new(
            main.x,
            top.bottom() + GUTTER,
            main.w,
            main.bottom() - (top.bottom() + GUTTER),
        );
        let mut out = row_of(top, &[t(&[Code], 0.55), t(&[Viewport], 0.45)]);
        out.extend(row_of(
            bottom,
            &[t(&[Activity, Files], 0.55), t(&[Terminal], 0.45)],
        ));
        out
    } else if cols >= 3 {
        // Portrait-classified but wide enough for three columns (short window).
        row_of(
            main,
            &[
                t(&[Activity, Files], 0.3),
                t(&[Code], 0.4),
                t(&[Viewport, Terminal], 0.3),
            ],
        )
    } else if cols >= 2 {
        row_of(
            main,
            &[
                t(&[Code, Viewport], 0.58),
                t(&[Activity, Terminal, Files], 0.42),
            ],
        )
    } else if rows >= 2 && feed_first {
        column_of(
            main,
            &[
                t(&[Activity, Terminal, Files], 0.55),
                t(&[Code, Viewport], 0.45),
            ],
        )
    } else if rows >= 2 {
        column_of(
            main,
            &[
                t(&[Code, Viewport], 0.55),
                t(&[Activity, Terminal, Files], 0.45),
            ],
        )
    } else if feed_first {
        vec![Slot {
            rect: main,
            panels: vec![Activity, Terminal, Files, Code, Viewport],
        }]
    } else {
        vec![single(main)]
    };
    place_research(&mut slots, main.w < RESEARCH_WITH_SCENE_MIN_W);
    slots
}

/// Adds the Research panel: as a tab right after the Scene; in a `narrow` window, after the
/// terminal and files (in the slot holding the terminal) unless the Scene's slot is larger.
fn place_research(slots: &mut [Slot], narrow: bool) {
    let area_of = |p: PanelId| {
        slots
            .iter()
            .find(|s| s.panels.contains(&p))
            .map_or(0.0, |s| s.rect.area())
    };
    let with_scene = !narrow || area_of(Viewport) > area_of(Terminal);
    let after: &[PanelId] = if with_scene {
        &[Viewport]
    } else {
        &[Files, Terminal]
    };
    for p in after {
        if let Some(s) = slots.iter_mut().find(|s| s.panels.contains(p)) {
            let at = s
                .panels
                .iter()
                .rposition(|x| after.contains(x))
                .unwrap_or(0);
            s.panels.insert(at + 1, Research);
            return;
        }
    }
    if let Some(s) = slots.last_mut() {
        s.panels.push(Research);
    }
}

/// A single slot with every panel behind tabs.
fn single(r: Rect) -> Slot {
    Slot {
        rect: r,
        panels: vec![Code, Viewport, Activity, Terminal, Files],
    }
}

/// Replaces the last slot by a vertical split of its rect.
fn split_last_vertically(out: &mut Vec<Slot>, tracks: &[Track]) {
    if let Some(last) = out.pop() {
        out.extend(column_of(last.rect, tracks));
    }
}

/// Drops degenerate slots (their panels move to a neighbour so nothing becomes unreachable), and
/// the Scene panel where the view has no scene.
pub(crate) fn finish(mut layout: Layout, input: &LayoutInput) -> Layout {
    if !input.scene_available {
        without_scene(&mut layout.slots, input.research_active);
    }
    let mut orphans = Vec::new();
    layout.slots.retain(|s| {
        let ok = s.rect.w >= 1.0 && s.rect.h >= 1.0 && s.rect.w.is_finite() && s.rect.h.is_finite();
        if !ok {
            orphans.extend(s.panels.iter().copied());
        }
        ok
    });
    if let Some(biggest) = layout
        .slots
        .iter_mut()
        .max_by(|a, b| a.rect.area().total_cmp(&b.rect.area()))
    {
        biggest.panels.extend(orphans);
    }
    layout
}

/// Takes the Scene panel out of `slots`. A slot left empty gets the Research panel when it shares
/// a slot with others, else the last tab of the slot with the most tabs; where every slot has one
/// panel, it joins the neighbour it shares a whole edge with.
///
/// With no research yet (`research_active` false), a slot left showing only Research gives its
/// room to a neighbour instead, and Research waits as a tab (next to Terminal/Files when they
/// share a slot), so an empty "No research yet" never takes a third of a pop-out.
fn without_scene(slots: &mut Vec<Slot>, research_active: bool) {
    for s in slots.iter_mut() {
        s.panels.retain(|p| *p != Viewport);
    }
    while let Some(k) = slots.iter().position(|s| s.panels.is_empty()) {
        if let Some(d) = slots
            .iter()
            .position(|s| s.panels.len() > 1 && s.panels.contains(&Research))
        {
            slots[d].panels.retain(|p| *p != Research);
            slots[k].panels.push(Research);
            continue;
        }
        let donor = (0..slots.len())
            .filter(|d| slots[*d].panels.len() > 1)
            .max_by_key(|d| slots[*d].panels.len());
        if let Some(d) = donor
            && let Some(p) = slots[d].panels.pop()
        {
            slots[k].panels.push(p);
            continue;
        }
        let empty = slots.remove(k);
        if let Some(n) = slots.iter_mut().find(|s| share_edge(&s.rect, &empty.rect)) {
            n.rect = union(&n.rect, &empty.rect);
        }
    }
    if !research_active && let Some(k) = slots.iter().position(|s| s.panels == [Research]) {
        let rect = slots[k].rect;
        if let Some(n) = (0..slots.len()).find(|n| *n != k && share_edge(&slots[*n].rect, &rect)) {
            let host = (0..slots.len())
                .find(|h| {
                    *h != k
                        && slots[*h]
                            .panels
                            .iter()
                            .any(|p| [Terminal, Files].contains(p))
                })
                .unwrap_or(n);
            slots[host].panels.push(Research);
            slots[n].rect = union(&slots[n].rect, &rect);
            slots.remove(k);
        }
    }
}

/// `a` and `b` lie side by side (one gutter apart) along an edge of the same length.
pub(crate) fn share_edge(a: &Rect, b: &Rect) -> bool {
    let near = |x: f32, y: f32| (x - y).abs() < 0.5;
    let stacked = near(a.x, b.x)
        && near(a.w, b.w)
        && (near(a.bottom() + GUTTER, b.y) || near(b.bottom() + GUTTER, a.y));
    let beside = near(a.y, b.y)
        && near(a.h, b.h)
        && (near(a.right() + GUTTER, b.x) || near(b.right() + GUTTER, a.x));
    stacked || beside
}

/// The smallest rect holding `a` and `b`.
pub(crate) fn union(a: &Rect, b: &Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect::new(
        x,
        y,
        a.right().max(b.right()) - x,
        a.bottom().max(b.bottom()) - y,
    )
}

pub(crate) fn row_of(r: Rect, tracks: &[Track]) -> Vec<Slot> {
    let sizes = distribute(r.w, tracks, MIN_COL_W);
    let mut x = r.x;
    let mut out = Vec::with_capacity(tracks.len());
    for (k, ((panels, _), size)) in tracks.iter().zip(&sizes).enumerate() {
        let w = if k + 1 == tracks.len() {
            (r.right() - x).max(0.0)
        } else {
            *size
        };
        out.push(Slot {
            rect: Rect::new(x, r.y, w, r.h),
            panels: panels.clone(),
        });
        x += w + GUTTER;
    }
    out
}

pub(crate) fn column_of(r: Rect, tracks: &[Track]) -> Vec<Slot> {
    let sizes = distribute(r.h, tracks, MIN_ROW_H);
    let mut y = r.y;
    let mut out = Vec::with_capacity(tracks.len());
    for (k, ((panels, _), size)) in tracks.iter().zip(&sizes).enumerate() {
        let h = if k + 1 == tracks.len() {
            (r.bottom() - y).max(0.0)
        } else {
            *size
        };
        out.push(Slot {
            rect: Rect::new(r.x, y, r.w, h),
            panels: panels.clone(),
        });
        y += h + GUTTER;
    }
    out
}

/// Splits `total` (minus gutters) by weight, raising tracks below `min` to `min` when everything
/// fits.
fn distribute(total: f32, tracks: &[Track], min: f32) -> Vec<f32> {
    let n = tracks.len();
    if n == 0 {
        return Vec::new();
    }
    #[allow(clippy::cast_precision_loss)]
    let avail = (total - GUTTER * (n as f32 - 1.0)).max(0.0);
    let weights: Vec<f32> = tracks.iter().map(|(_, w)| w.max(0.0)).collect();
    let wsum: f32 = weights.iter().sum::<f32>().max(f32::EPSILON);
    let mut sizes: Vec<f32> = weights.iter().map(|w| avail * w / wsum).collect();
    #[allow(clippy::cast_precision_loss)]
    if min * n as f32 > avail {
        return sizes;
    }
    let mut fixed = vec![false; n];
    for _ in 0..n {
        let mut changed = false;
        for k in 0..n {
            if !fixed[k] && sizes[k] < min {
                fixed[k] = true;
                sizes[k] = min;
                changed = true;
            }
        }
        if !changed {
            break;
        }
        let fixed_sum: f32 = (0..n).filter(|k| fixed[*k]).map(|k| sizes[k]).sum();
        let free_w: f32 = (0..n).filter(|k| !fixed[*k]).map(|k| weights[k]).sum();
        let rest = (avail - fixed_sum).max(0.0);
        for k in 0..n {
            if !fixed[k] {
                sizes[k] = if free_w > 0.0 {
                    rest * weights[k] / free_w
                } else {
                    0.0
                };
            }
        }
    }
    sizes
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn check(l: &Layout, w: f32, h: f32) {
        check_panels(l, w, h, &PanelId::ALL);
    }

    /// Checks `l` fits `w` × `h` without overlaps and shows each of `panels` exactly once.
    fn check_panels(l: &Layout, w: f32, h: f32, panels: &[PanelId]) {
        let eps = 0.01;
        let mut seen = Vec::new();
        for s in &l.slots {
            assert!(!s.panels.is_empty());
            let r = s.rect;
            assert!(r.w > 0.0 && r.h > 0.0, "{r:?} in {w}x{h}");
            assert!(r.x >= -eps && r.y >= -eps, "{r:?} in {w}x{h}");
            assert!(
                r.right() <= w + eps && r.bottom() <= h + eps,
                "{r:?} in {w}x{h}"
            );
            seen.extend(s.panels.iter().copied());
        }
        for (i, a) in l.slots.iter().enumerate() {
            for b in &l.slots[i + 1..] {
                assert!(
                    !a.rect.intersects(&b.rect),
                    "{a:?} overlaps {b:?} in {w}x{h}"
                );
            }
            if let Some(t) = l.timeline {
                assert!(!a.rect.intersects(&t), "slot overlaps timeline in {w}x{h}");
            }
        }
        seen.sort();
        let mut all = panels.to_vec();
        all.sort();
        assert_eq!(seen, all, "each panel exactly once in {w}x{h}: {l:?}");
    }

    #[test]
    fn every_panel_reachable_at_every_size() {
        let mut sizes = Vec::new();
        for w in (20..=4000).step_by(37) {
            for h in (20..=2600).step_by(41) {
                #[allow(clippy::cast_precision_loss)]
                sizes.push((w as f32, h as f32));
            }
        }
        for (w, h) in sizes {
            for hud in [false, true] {
                for scene in [false, true] {
                    let mut i = input(w, h);
                    i.hud_mode = hud;
                    i.scene_active = scene;
                    let l = compute(&i, None);
                    check(&l, w, h);
                    if hud {
                        assert!(l.timeline.is_none());
                    }
                    // Research is a tab next to the scene, or (narrow) the terminal and files.
                    let research = l.slot_of(Research).map(|s| s.panels.clone());
                    if let Some(panels) = research {
                        let area = |p| l.slot_of(p).map_or(0.0, |s| s.rect.area());
                        if w >= RESEARCH_WITH_SCENE_MIN_W || area(Viewport) > area(Terminal) {
                            assert!(panels.contains(&Viewport), "{w}x{h}: {panels:?}");
                        } else {
                            assert!(
                                panels.contains(&Terminal) || panels.contains(&Files),
                                "{w}x{h}: {panels:?}"
                            );
                        }
                    }
                }
                // A view without the scene: the other panels, and no area left blank.
                let mut i = input(w, h);
                i.hud_mode = hud;
                i.scene_active = false;
                i.research_active = true;
                let with = compute(&i, None);
                i.scene_available = false;
                let l = compute(&i, None);
                let rest: Vec<PanelId> = PanelId::ALL
                    .iter()
                    .copied()
                    .filter(|p| *p != Viewport)
                    .collect();
                check_panels(&l, w, h, &rest);
                let area = |l: &Layout| l.slots.iter().map(|s| s.rect.area()).sum::<f32>();
                assert!(
                    area(&l) >= area(&with) - 0.5,
                    "blank area at {w}x{h}: {l:?} vs {with:?}"
                );
                assert_eq!(l.timeline, with.timeline);
                // The scene's own slot shows the research instead.
                if let Some(scene) = with.slot_of(Viewport)
                    && scene
                        .panels
                        .iter()
                        .all(|p| [Viewport, Research].contains(p))
                    && l.slots.len() == with.slots.len()
                {
                    assert_eq!(
                        l.rect(Research),
                        Some(scene.rect),
                        "research in the scene's place at {w}x{h}: {l:?}"
                    );
                }
                // With no research yet, nothing is lost and no area is left blank either.
                i.research_active = false;
                let quiet = compute(&i, None);
                check_panels(&quiet, w, h, &rest);
                assert!(
                    area(&quiet) >= area(&with) - 0.5,
                    "blank area without research at {w}x{h}: {quiet:?}"
                );
            }
        }
    }

    #[test]
    fn a_view_without_the_scene_or_research_gives_the_slot_to_a_neighbour() {
        // A pop-out, portrait: no "No research yet" slot above the code.
        for (w, h) in [
            (560.0, 720.0),
            (1424.0, 800.0),
            (360.0, 900.0),
            (900.0, 500.0),
        ] {
            let mut i = input(w, h);
            i.scene_active = false;
            i.scene_available = false;
            let l = compute(&i, None);
            let research = l.slot_of(Research).expect("research stays reachable");
            assert!(
                research.panels.len() > 1,
                "{w}x{h}: research waits as a tab: {l:?}"
            );
            i.research_active = true;
            let busy = compute(&i, None);
            assert!(
                l.slots.len() < busy.slots.len()
                    || busy.slot_of(Research).expect("r").panels.len() > 1,
                "{w}x{h}: the quiet layout has one slot fewer: {l:?} vs {busy:?}"
            );
        }
    }

    #[test]
    fn a_view_without_the_scene_gives_its_slot_away() {
        let mut i = input(1424.0, 800.0);
        i.research_active = true;
        i.scene_active = false;
        let with = compute(&i, None);
        assert_eq!(
            with.slot_of(Viewport).expect("scene").panels,
            vec![Viewport, Research]
        );
        i.scene_available = false;
        let l = compute(&i, None);
        assert!(l.slot_of(Viewport).is_none());
        // The scene's slot shows the research alone, the feed keeping its column.
        let scene = with.slot_of(Viewport).expect("scene").rect;
        let research = l.slot_of(Research).expect("research");
        assert_eq!(
            (research.rect, research.panels.clone()),
            (scene, vec![Research])
        );
        assert_eq!(l.slot_of(Activity).expect("feed").panels, vec![Activity]);
        assert_eq!(l.slots.len(), with.slots.len());
        // A side strip: research leaves the terminal's tabs for the scene's slot.
        let mut i = input(360.0, 900.0);
        i.research_active = true;
        i.scene_active = false;
        let with = compute(&i, None);
        assert_eq!(
            with.slot_of(Viewport).expect("scene").panels,
            vec![Viewport]
        );
        assert!(
            with.slot_of(Research)
                .expect("research")
                .panels
                .contains(&Terminal)
        );
        i.scene_available = false;
        let l = compute(&i, None);
        let research = l.slot_of(Research).expect("research");
        assert_eq!(research.panels, vec![Research]);
        assert_eq!(Some(research.rect), with.rect(Viewport));
        assert!(
            !l.slot_of(Terminal)
                .expect("terminal")
                .panels
                .contains(&Research)
        );
    }

    #[test]
    fn research_shares_the_scene_slot_or_the_terminal_tabs() {
        // Desktop: `Scene | Research` above the terminal.
        let l = compute(&input(1424.0, 800.0), None);
        assert_eq!(
            l.slot_of(Research).expect("r").panels,
            vec![Viewport, Research]
        );
        // Ultrawide and wide-short windows too.
        for (w, h) in [(3400.0, 1300.0), (1600.0, 290.0), (900.0, 900.0)] {
            let l = compute(&input(w, h), None);
            assert!(
                l.slot_of(Research).expect("r").panels.contains(&Viewport),
                "{w}x{h}: {l:?}"
            );
        }
        // Narrow windows: a tab with the terminal and files (the side strip's feed slot is the
        // larger one)...
        for (w, h) in [(360.0, 900.0), (320.0, 240.0)] {
            let mut i = input(w, h);
            i.scene_active = false;
            let l = compute(&i, None);
            let panels = &l.slot_of(Research).expect("r").panels;
            assert!(panels.contains(&Terminal), "{w}x{h}: {panels:?}");
        }
        // ...unless the scene's slot is larger (a portrait window with the scene on top).
        let l = compute(&input(480.0, 1000.0), None);
        assert_eq!(
            l.slot_of(Research).expect("r").panels,
            vec![Viewport, Research]
        );
    }

    #[test]
    fn degenerate_sizes_are_empty() {
        for (w, h) in [
            (0.0, 100.0),
            (100.0, 0.0),
            (-5.0, 10.0),
            (f32::NAN, 10.0),
            (10.0, f32::INFINITY),
        ] {
            let l = compute(&input(w, h), None);
            assert!(l.slots.is_empty() && l.timeline.is_none(), "{w}x{h}");
        }
    }

    #[test]
    fn desktop_gets_three_columns_and_timeline() {
        let l = compute(&input(1424.0, 800.0), None);
        assert_eq!(l.orientation, Orientation::Horizontal);
        assert!(l.timeline.is_some());
        let code = l.rect(Code).expect("code");
        let act = l.rect(Activity).expect("activity");
        let scene = l.rect(Viewport).expect("scene");
        assert!(act.x < code.x && code.x < scene.x);
        assert!(l.slot_of(Terminal).expect("terminal").rect.y > scene.y);
    }

    #[test]
    fn wide_short_window_uses_columns_not_tabs() {
        let l = compute(&input(1600.0, 290.0), None);
        assert!(l.slots.len() >= 4, "{l:?}");
        assert_eq!(l.slot_of(Code).expect("code").panels, vec![Code]);
    }

    #[test]
    fn narrow_window_stacks_with_tabs() {
        let l = compute(&input(360.0, 820.0), None);
        assert_eq!(l.orientation, Orientation::Vertical);
        assert!(l.slots.len() >= 2);
        assert!(l.slots.iter().all(|s| s.rect.w == 360.0));
    }

    #[test]
    fn narrow_vertical_puts_activity_first() {
        // Stacked in three rows, in two, and in one tabbed slot.
        for (w, h) in [(360.0, 820.0), (360.0, 450.0), (200.0, 300.0)] {
            let mut i = input(w, h);
            i.scene_active = false;
            let l = compute(&i, None);
            check(&l, w, h);
            assert_eq!(l.orientation, Orientation::Vertical);
            let first = l.slots.iter().min_by(|a, b| a.rect.y.total_cmp(&b.rect.y));
            assert_eq!(
                first.map(|s| s.panels[0]),
                Some(Activity),
                "feed on top at {w}x{h}: {l:?}"
            );
            let scene = l.slot_of(Viewport).expect("scene");
            let code = l.slot_of(Code).expect("code");
            assert!(scene.rect.y >= code.rect.y, "scene last at {w}x{h}");
            if scene.rect != code.rect {
                assert!(scene.rect.y > code.rect.y);
            } else {
                let at = |p| scene.panels.iter().position(|x| *x == p);
                assert!(at(Code) < at(Viewport), "code before scene at {w}x{h}");
            }
        }
        // With a scene to show, the strip keeps the scene on top.
        let l = compute(&input(360.0, 820.0), None);
        assert_eq!(l.slots[0].panels, vec![Viewport, Research]);
        // Wider portrait windows keep their layout.
        let mut wide = input(500.0, 1000.0);
        wide.scene_active = false;
        assert_eq!(
            compute(&wide, None).slots[0].panels,
            vec![Viewport, Research]
        );
    }

    #[test]
    fn tiny_window_is_one_tabbed_slot() {
        let l = compute(&input(200.0, 120.0), None);
        assert_eq!(l.slots.len(), 1);
        assert_eq!(l.slots[0].panels.len(), PanelId::ALL.len());
        assert!(l.timeline.is_none());
    }

    #[test]
    fn ultrawide_has_files_column() {
        let l = compute(&input(3400.0, 1300.0), None);
        assert_eq!(l.orientation, Orientation::Ultrawide);
        assert_eq!(l.slot_of(Files).expect("files").panels, vec![Files]);
    }

    #[test]
    fn hysteresis_keeps_orientation_near_threshold() {
        assert_eq!(classify(1150.0, 1000.0, None), Orientation::Horizontal);
        assert_eq!(
            classify(1140.0, 1000.0, Some(Orientation::Horizontal)),
            Orientation::Horizontal
        );
        assert_eq!(
            classify(1140.0, 1000.0, Some(Orientation::Compact)),
            Orientation::Compact
        );
        assert_eq!(classify(900.0, 1000.0, None), Orientation::Compact);
        assert_eq!(
            classify(500.0, 1000.0, Some(Orientation::Horizontal)),
            Orientation::Vertical
        );
    }

    #[test]
    fn structure_does_not_depend_on_activity() {
        let mut a = input(1424.0, 800.0);
        let b = compute(&a, None);
        a.scene_active = false;
        a.terminal_active = false;
        a.code_active = false;
        a.research_active = true;
        let c = compute(&a, None);
        let panels = |l: &Layout| l.slots.iter().map(|s| s.panels.clone()).collect::<Vec<_>>();
        assert_eq!(panels(&b), panels(&c));
    }
}
