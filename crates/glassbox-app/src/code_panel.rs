//! Code panel: tabs of recently changed files, the focused file with line numbers, syntax colours,
//! a diff gutter and the live presentation of each change.
//!
//! A fresh change writes itself out like a pen: the last [`TAIL_CHARS`] characters fade in behind
//! a cursor, the changed lines glow and the glow fades over [`motion::CODE_AFTERGLOW`], and the
//! lines the change removed stay in place as struck-through ghost rows until the glow is gone
//! (for good in [`CodeMode::Diff`]). The view follows the reveal head on a critically damped
//! spring ([`spring_step`]) and pauses while the user scrolls or selects text. Reduce Motion
//! reveals instantly and keeps a steady tint on the changed lines instead.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::Duration;

use egui::text::{CCursor, LayoutJob, TextFormat};
use egui::text_selection::LabelSelectionState;
use egui::{Color32, CornerRadius, CursorIcon, FontId, Rect, Sense, Stroke, Vec2, pos2, vec2};
use glassbox_core::event::EventKind;
use glassbox_core::highlight::{Span, TokenKind};
use glassbox_core::model::{DiffKind, FileState, Model};
use similar::{DiffTag, TextDiff};

use crate::actions::UiAction;
use crate::hlcache::{LineIndex, MAX_HIGHLIGHT_LINE_BYTES, clip_spans, count_lines};
use crate::motion::{self, Class, FrameCtx};
use crate::theme;
use crate::typing::{TAIL_CHARS, TypingAnim, tail_alpha};

/// Number of file tabs.
pub const MAX_TABS: usize = 8;
/// Longest line prefix rendered per row (bytes); the rest is elided.
const MAX_RENDER_LINE_BYTES: usize = 2000;
/// Tint of freshly changed lines while they type out; it then fades to nothing over
/// [`motion::CODE_AFTERGLOW`].
const GLOW_ALPHA: f32 = 0.16;
/// Tint of the changed words inside a rewritten line, at full glow.
const WORD_GLOW_ALPHA: f32 = 0.28;
/// Reduce Motion: the changed lines keep this steady tint until the next change.
const STATIC_GLOW_ALPHA: f32 = 0.10;
/// Fill of a ghost (removed) row.
const GHOST_ALPHA: f32 = 0.10;
/// Fill of a line the last change added (the static diff marker).
const ADDED_ALPHA: f32 = 0.09;
/// See-through HUD panels: row fills are this much stronger so they still read against the
/// desktop behind.
const TRANSLUCENT_FILL_BOOST: f32 = 1.5;
/// A press in the code body becomes a text selection (which pauses following) once the pointer
/// has moved this far (points) with the button down.
const SELECT_DRAG_PX: f32 = 4.0;
/// Live ghost rows wait until the user has not scrolled for this long before they go.
const GHOST_SCROLL_QUIET_S: f64 = 2.0;
/// Following pauses for this long after the user scrolls.
const FOLLOW_SCROLL_PAUSE_S: f64 = 3.0;
/// Angular frequency of the follow spring: critically damped, it settles in about 0.28 s.
const SPRING_OMEGA: f32 = std::f32::consts::TAU / 0.28;
/// The follow spring snaps to its target once this close (points).
const SPRING_REST: f32 = 0.5;
/// Longest step the follow spring takes in one frame (seconds), so a stalled frame does not
/// teleport the view.
const SPRING_MAX_DT: f64 = 0.05;
/// A word diff of one line pair gives up after this long.
const WORD_DIFF_TIMEOUT: Duration = Duration::from_millis(5);
/// Line pairs that share less than this of their tokens were rewritten, not edited: no word tint.
const MIN_WORD_SIMILARITY: f32 = 0.3;

/// Diff gutter marker for one line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    /// Line added or changed by the last change.
    Added,
    /// Lines were removed just above this line.
    RemovedAbove,
}

/// Builds the gutter markers (1-based new-content line numbers) for a file's last diff.
pub fn gutter_markers(file: &FileState) -> HashMap<usize, Marker> {
    let mut out = HashMap::new();
    let mut cur_new = 0usize;
    for d in &file.last_diff {
        match d.kind {
            DiffKind::Context => cur_new = d.line_no,
            DiffKind::Added => {
                cur_new = d.line_no;
                out.insert(d.line_no, Marker::Added);
            }
            DiffKind::Removed => {
                out.entry(cur_new + 1).or_insert(Marker::RemovedAbove);
            }
        }
    }
    out
}

/// How the code panel shows the lines the last change removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CodeMode {
    /// The new content; removed lines show as ghost rows only while a change is fresh.
    #[default]
    Live,
    /// Removed lines stay pinned in place as ghost rows.
    Diff,
}

/// One row of the code view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VRow {
    /// Line `n` (0-based) of the file's current content.
    Real(usize),
    /// A line the last change removed: index into the file's `last_diff`.
    Ghost(usize),
}

/// The rows of `file` in display order: every line of the current content and, in
/// [`CodeMode::Diff`] or when `show_ghosts`, each removed line of the last diff right above the
/// line that now takes its place. Every row has the same height, so the result can drive
/// [`egui::ScrollArea::show_rows`] directly.
pub fn virtual_rows(file: &FileState, mode: CodeMode, show_ghosts: bool) -> Vec<VRow> {
    let n = count_lines(&file.content);
    let ghosts = if mode == CodeMode::Diff || show_ghosts {
        ghost_slots(file, n)
    } else {
        Vec::new()
    };
    let mut rows = Vec::with_capacity(n + ghosts.len());
    let mut pending = ghosts.iter().peekable();
    for line in 0..n {
        while let Some(&(_, d)) = pending.next_if(|(before, _)| *before <= line) {
            rows.push(VRow::Ghost(d));
        }
        rows.push(VRow::Real(line));
    }
    rows.extend(pending.map(|&(_, d)| VRow::Ghost(d)));
    rows
}

/// The removed lines of `file`'s last diff: (0-based line of the current content each sits right
/// above, clamped to `n_lines`; index into `last_diff`), ordered by position. Empty when the
/// content is only edited snippets, whose line numbers mean nothing.
fn ghost_slots(file: &FileState, n_lines: usize) -> Vec<(usize, usize)> {
    if !file.content_complete {
        return Vec::new();
    }
    let mut cur_new = 0usize;
    let mut out = Vec::new();
    for (k, d) in file.last_diff.iter().enumerate() {
        match d.kind {
            DiffKind::Context | DiffKind::Added => cur_new = d.line_no,
            DiffKind::Removed => out.push((cur_new.min(n_lines), k)),
        }
    }
    out.sort_by_key(|s| s.0);
    out
}

/// One step of `dt` seconds of a critically damped spring pulling `pos` (moving at `vel` per
/// second) towards `target`: the exact solution, so it is stable for any step and never
/// overshoots when it starts at rest. Returns the new position and velocity.
pub fn spring_step(pos: f32, vel: f32, target: f32, dt: f32) -> (f32, f32) {
    let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
    let w = SPRING_OMEGA;
    let x0 = pos - target;
    let b = vel + w * x0;
    let decay = (-w * dt).exp();
    (target + (x0 + b * dt) * decay, (vel - w * b * dt) * decay)
}

/// Alpha of the afterglow tint `since_done_s` seconds after the reveal finished: full
/// ([`GLOW_ALPHA`]) while it types, then fading linearly to 0 over [`motion::CODE_AFTERGLOW`].
fn afterglow_alpha(since_done_s: f64) -> f32 {
    if since_done_s.is_nan() {
        return 0.0;
    }
    let t = (since_done_s / motion::CODE_AFTERGLOW.as_secs_f64()).clamp(0.0, 1.0);
    #[allow(clippy::cast_possible_truncation)]
    let left = (1.0 - t) as f32;
    GLOW_ALPHA * left
}

/// Code tokens for the word diff: runs of identifier characters, runs of whitespace, and every
/// other character on its own.
fn code_tokens(s: &str) -> Vec<&str> {
    #[derive(PartialEq)]
    enum K {
        Word,
        Space,
        Other,
    }
    let kind = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            K::Word
        } else if c.is_whitespace() {
            K::Space
        } else {
            K::Other
        }
    };
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut prev: Option<K> = None;
    for (i, c) in s.char_indices() {
        let k = kind(c);
        if i > start && (k == K::Other || prev.as_ref() != Some(&k)) {
            out.push(&s[start..i]);
            start = i;
        }
        prev = Some(k);
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Byte ranges of `new` whose tokens differ from `old` (a word diff of one rewritten line).
/// Empty when the lines have too little in common for a word diff to mean anything.
fn word_changes(old: &str, new: &str) -> Vec<Range<usize>> {
    let a = code_tokens(old);
    let b = code_tokens(new);
    let diff = TextDiff::configure()
        .timeout(WORD_DIFF_TIMEOUT)
        .diff_slices(&a, &b);
    if diff.ratio() < MIN_WORD_SIMILARITY {
        return Vec::new();
    }
    let mut starts = Vec::with_capacity(b.len() + 1);
    let mut at = 0usize;
    for t in &b {
        starts.push(at);
        at += t.len();
    }
    starts.push(at);
    let mut out: Vec<Range<usize>> = Vec::new();
    for op in diff.ops() {
        let (tag, _, n) = op.as_tag_tuple();
        if tag == DiffTag::Equal || n.is_empty() {
            continue;
        }
        let (Some(&s), Some(&e)) = (starts.get(n.start), starts.get(n.end)) else {
            continue;
        };
        match out.last_mut() {
            Some(last) if last.end == s => last.end = e,
            _ => out.push(s..e),
        }
    }
    out
}

/// The changed words of every line the last change rewrote: each run of removed lines is paired
/// with the run of added lines right after it, line by line. Keys are 1-based line numbers of
/// the current content; values are byte ranges within that line.
fn intra_line_changes(file: &FileState) -> HashMap<usize, Vec<Range<usize>>> {
    let diff = &file.last_diff;
    let mut out = HashMap::new();
    let mut i = 0usize;
    while i < diff.len() {
        if diff[i].kind != DiffKind::Removed {
            i += 1;
            continue;
        }
        let removed = i;
        while diff.get(i).is_some_and(|d| d.kind == DiffKind::Removed) {
            i += 1;
        }
        let added = i;
        while diff.get(i).is_some_and(|d| d.kind == DiffKind::Added) {
            i += 1;
        }
        for (r, a) in diff[removed..added].iter().zip(&diff[added..i]) {
            if r.text.len().max(a.text.len()) > MAX_HIGHLIGHT_LINE_BYTES {
                continue;
            }
            let words = word_changes(&r.text, &a.text);
            if !words.is_empty() {
                out.insert(a.line_no, words);
            }
        }
    }
    out
}

/// Width of the line-number gutter for `digits` digits of a mono font `char_w` wide, snapped to
/// whole physical pixels at `ppp` so the code column starts on the pixel grid.
fn gutter_width(digits: usize, char_w: f32, ppp: f32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let w = digits as f32 * char_w + 16.0;
    if ppp > 0.0 && ppp.is_finite() {
        (w * ppp).round() / ppp
    } else {
        w
    }
}

/// What the panel derives from one file revision, kept until the revision changes.
struct RevCache {
    path: String,
    revision: u64,
    markers: HashMap<usize, Marker>,
    /// Changed words of rewritten lines (see [`intra_line_changes`]).
    words: HashMap<usize, Vec<Range<usize>>>,
    /// Colour of the afterglow: accent for a whole-file write, green for an edit.
    glow: theme::Token,
    /// The current-content lines the removed lines sit above, sorted (empty: none removed).
    ghost_lines: Vec<usize>,
    /// The rows with the ghost rows in place, built the first time they show.
    ghost_rows: Option<Vec<VRow>>,
}

impl RevCache {
    fn build(model: &Model, file: &FileState) -> RevCache {
        let events = model.events();
        let write = events
            .binary_search_by_key(&file.last_change_seq, |e| e.seq)
            .ok()
            .and_then(|i| events.get(i))
            .is_some_and(|e| matches!(e.kind, EventKind::FileWrite { .. }));
        let n_lines = count_lines(&file.content);
        RevCache {
            path: file.path.clone(),
            revision: file.revision,
            markers: gutter_markers(file),
            words: intra_line_changes(file),
            glow: if write { theme::ACCENT } else { theme::OK },
            ghost_lines: ghost_slots(file, n_lines)
                .into_iter()
                .map(|(line, _)| line)
                .collect(),
            ghost_rows: None,
        }
    }
}

/// The latest change of the shown file, presented live: typing, afterglow and ghost rows.
struct LiveChange {
    path: String,
    revision: u64,
    /// The reveal (`None`: shown at once, e.g. a file too large to type out).
    anim: Option<TypingAnim>,
    /// When the reveal finished (or will), egui seconds; the afterglow starts there.
    done_s: f64,
    /// The removed lines still show as ghost rows.
    ghosts: bool,
}

impl LiveChange {
    fn typing(&self, now_s: f64) -> bool {
        self.anim.as_ref().is_some_and(|a| !a.finished(now_s))
    }

    fn glowing(&self, now_s: f64) -> bool {
        now_s < self.done_s + motion::CODE_AFTERGLOW.as_secs_f64()
    }
}

/// The tint on a change's lines this frame.
#[derive(Clone, Copy, Debug)]
struct Glow {
    color: Color32,
    alpha: f32,
    /// Reduce Motion's steady tint, which replaces the static marker outright.
    steady: bool,
}

impl Glow {
    /// Strength relative to a full glow (0..=1).
    fn strength(self) -> f32 {
        (self.alpha / GLOW_ALPHA).min(1.0)
    }

    /// A row's fills (colour, alpha), painted in order. On lines the diff marks added the glow
    /// ends in the static added-line tint, so nothing pops: a green glow settles onto it, and an
    /// accent glow crossfades (the green fading in underneath as the accent fades out) rather
    /// than passing through a muddy in-between hue.
    fn fills(self, added: bool) -> [(Color32, f32); 2] {
        if !added || self.steady {
            [(self.color, self.alpha), (self.color, 0.0)]
        } else if self.color == theme::OK {
            [(*theme::OK, self.alpha.max(ADDED_ALPHA)), (*theme::OK, 0.0)]
        } else {
            let under = ADDED_ALPHA * (1.0 - self.strength());
            [(*theme::OK, under), (self.color, self.alpha)]
        }
    }

    /// Colour of the gutter bar, painted over the static marker's (`None`: the marker's own
    /// bar already says it).
    fn bar(self, added: bool) -> Option<Color32> {
        if self.steady {
            Some(self.color)
        } else if added && self.color == theme::OK {
            None
        } else {
            Some(theme::tint(self.color, self.strength()))
        }
    }
}

/// The follow spring: the scroll offset (points) on its way to a target.
#[derive(Clone, Copy, Debug)]
struct Spring {
    pos: f32,
    vel: f32,
    target: f32,
    /// When it last stepped, egui seconds.
    last_s: f64,
}

/// How this frame may move.
#[derive(Clone, Copy, Debug)]
struct Motion {
    /// A replay is scrubbing: nothing animates or glows.
    replaying: bool,
    /// Reduce Motion: instant reveal, no blink, steady tint, ghosts only in Diff mode.
    reduce: bool,
    /// egui input time, seconds.
    now_s: f64,
    /// The panels are see-through (HUD): row fills are drawn stronger.
    translucent: bool,
}

impl Motion {
    /// No live presentation of changes.
    fn still(self) -> bool {
        self.replaying || self.reduce
    }
}

/// State of the code panel.
pub struct CodeView {
    /// Tab the user picked (used when `follow` is off).
    pub selected: Option<String>,
    /// Follow the most recently changed file.
    pub follow: bool,
    mode: CodeMode,
    indexes: HashMap<String, LineIndex>,
    rev: Option<RevCache>,
    live: Option<LiveChange>,
    /// Highest `last_change_seq` already shown (only newer changes animate).
    seen_seq: u64,
    shown: Option<(String, u64)>,
    scroll_to_line: Option<usize>,
    last_offset: f32,
    spring: Option<Spring>,
    /// When the user last scrolled the code, egui seconds.
    last_scroll_s: f64,
    /// The last press landed in the code body.
    press_in_body: bool,
    /// That press went on to select text (a drag, or a double or triple click). A plain click
    /// leaves a collapsed selection behind in egui, which must not pause following.
    selected_by_hand: bool,
    /// The user holds a text selection in the code; following and live ghost removal wait.
    selecting: bool,
    /// Following is paused while the user scrolls or selects; the toggle shows off.
    paused: bool,
    /// What last frame showed: file, revision and whether ghost rows were in.
    last_rows: Option<(String, u64, bool)>,
    /// Blank rows kept below the last line after live ghost rows went while the view was at the
    /// end, so the shorter content does not clamp the view (which would move every row).
    pad_rows: usize,
    /// Measured advance of a mono digit, and the pixels-per-point it was measured at.
    char_w: Option<(f32, f32)>,
}

impl CodeView {
    /// New view; `follow` comes from settings.
    pub fn new(follow: bool) -> CodeView {
        CodeView {
            selected: None,
            follow,
            mode: CodeMode::Live,
            indexes: HashMap::new(),
            rev: None,
            live: None,
            seen_seq: 0,
            shown: None,
            scroll_to_line: None,
            last_offset: 0.0,
            spring: None,
            last_scroll_s: f64::NEG_INFINITY,
            press_in_body: false,
            selected_by_hand: false,
            selecting: false,
            paused: false,
            last_rows: None,
            pad_rows: 0,
            char_w: None,
        }
    }

    /// Forgets everything (after a reset).
    pub fn reset(&mut self) {
        let (follow, mode) = (self.follow, self.mode);
        *self = CodeView::new(follow);
        self.mode = mode;
    }

    /// Treats every change up to `seq` as already shown, so it does not type out again (after an
    /// undo brings back files the panel showed before the clear).
    pub fn mark_seen(&mut self, seq: u64) {
        self.seen_seq = self.seen_seq.max(seq);
    }

    /// Focuses `path` (from the files panel); turns following off.
    pub fn focus(&mut self, path: &str) {
        self.selected = Some(path.to_string());
        self.follow = false;
        self.live = None;
    }

    /// The file the panel shows.
    pub fn shown_file<'m>(&self, model: &'m Model) -> Option<&'m FileState> {
        if !self.follow
            && let Some(f) = self.selected.as_ref().and_then(|p| model.files().get(p))
        {
            return Some(f);
        }
        model.focus_file()
    }

    /// Draws the panel: file tabs and the focused file into `content`, the Diff and Follow
    /// toggles and the file's path into the slot's title `bar`. `replaying` (and Reduce Motion)
    /// disables the live presentation of changes, which otherwise asks the frame clock for
    /// typing, afterglow and follow frames until it settles. A follow change is reported as
    /// [`UiAction::FollowChanged`] (so the app can persist it).
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        content: Rect,
        bar: Rect,
        model: &Model,
        replaying: bool,
        fx: &mut FrameCtx,
    ) {
        let m = Motion {
            replaying,
            reduce: fx.reduce_motion,
            now_s: fx.time_s,
            translucent: fx.opacity < 0.999,
        };
        if let Some(f) = self.draw(ui, content, bar, model, m) {
            fx.actions.push(UiAction::FollowChanged(f));
        }
        for (delay_s, class) in self.wakes(m.now_s) {
            let d = Duration::try_from_secs_f64(delay_s.max(0.0)).unwrap_or(Duration::ZERO);
            fx.clock.want_in(d, class);
        }
    }

    /// The frames the panel needs: (seconds from now, class). Empty once everything settled.
    fn wakes(&self, now_s: f64) -> Vec<(f64, Class)> {
        let mut out = Vec::new();
        if let Some(l) = &self.live {
            if l.typing(now_s) {
                out.push((0.0, Class::Typing));
            } else if l.glowing(now_s) {
                // The fading tint (and the blinking cursor inside it).
                out.push((0.0, Class::Afterglow));
            } else if l.ghosts && !self.selecting {
                // Ghost rows wait for the user to stop scrolling (and, with no frame needed, for
                // a selection to end: that comes with input).
                out.push((
                    self.last_scroll_s + GHOST_SCROLL_QUIET_S - now_s,
                    Class::Afterglow,
                ));
            }
        }
        if self.spring.is_some() {
            out.push((0.0, Class::Arrival));
        }
        let resume_s = self.last_scroll_s + FOLLOW_SCROLL_PAUSE_S;
        if self.follow && self.paused && resume_s > now_s {
            out.push((resume_s - now_s, Class::Afterglow));
        }
        out
    }

    /// Ends a pause of following (the user clicked the paused Follow toggle).
    fn resume(&mut self) {
        self.last_scroll_s = f64::NEG_INFINITY;
        self.press_in_body = false;
        self.selected_by_hand = false;
        self.selecting = false;
        self.paused = false;
    }

    /// Advance of a mono digit at the current scale, measured once per pixels-per-point.
    fn char_width(&mut self, ctx: &egui::Context) -> f32 {
        let ppp = ctx.pixels_per_point();
        if let Some((p, w)) = self.char_w
            && (p - ppp).abs() < f32::EPSILON
        {
            return w;
        }
        let w = ctx.fonts_mut(|f| f.glyph_width(&theme::mono(), '0'));
        let w = if w.is_finite() && w > 0.0 {
            w
        } else {
            theme::FONT_MONO * 0.6
        };
        self.char_w = Some((ppp, w));
        w
    }

    /// [`CodeView::ui`] without the frame context. Returns the new follow state when the user
    /// changed it.
    fn draw(
        &mut self,
        ui: &mut egui::Ui,
        content: Rect,
        bar: Rect,
        model: &Model,
        m: Motion,
    ) -> Option<bool> {
        let painter = ui.painter_at(content);
        let mut follow_changed = None;

        // Follow toggle at the right of the title row, the Diff toggle left of it.
        // Both toggles carry their label, or neither does.
        let labels = bar.width() > 300.0;
        let mut right = bar.max.x;
        if bar.width() > 80.0 {
            let label = if labels { "Follow" } else { "" };
            let tip = "Follow the most recently changed file";
            let on = self.follow && !self.paused;
            let r = toolbar_toggle(ui, bar, right, theme::icon::EYE, label, on, tip);
            if r.clicked() {
                if self.follow && self.paused {
                    self.resume();
                } else {
                    self.follow = !self.follow;
                    if self.follow {
                        self.selected = None;
                    }
                    follow_changed = Some(self.follow);
                }
            }
            right = r.rect.min.x - 6.0;
        }
        if bar.width() > 150.0 {
            let label = if labels { "Diff" } else { "" };
            let tip = "Keep the removed lines in view";
            let diff = self.mode == CodeMode::Diff;
            let r = toolbar_toggle(ui, bar, right, theme::icon::GIT_DIFF, label, diff, tip);
            if r.clicked() {
                self.mode = if diff { CodeMode::Live } else { CodeMode::Diff };
            }
            right = r.rect.min.x - 8.0;
        }

        let files = model.files_by_recency();
        if files.is_empty() {
            theme::empty_state(
                &painter,
                content,
                theme::icon::FILE_CODE,
                "Waiting for code",
                "Files Claude writes or edits stream in here, typed out live.",
            );
            self.settle();
            return follow_changed;
        }

        // Path of the shown file, dimmed, in the remaining title space.
        if let Some(f) = self.shown_file(model) {
            let dir = parent_dir(&f.path);
            if !dir.is_empty() {
                crate::chrome::bar_meta(ui, bar, right, &shorten_path(dir, 48), *theme::FAINT);
            }
        }

        // File tabs.
        let tabs_h = 30.0_f32.min(content.height());
        let tabs_rect = Rect::from_min_size(content.min, vec2(content.width(), tabs_h))
            .shrink2(vec2(theme::PAD - 4.0, 0.0));
        let shown_path = self.shown_file(model).map(|f| f.path.clone());
        let mut clicked_tab = None;
        if tabs_h >= 20.0 {
            let clip = painter.with_clip_rect(tabs_rect.intersect(painter.clip_rect()));
            let now_ms = model.events().back().map_or(0, |e| e.ts_ms);
            let mut x = tabs_rect.min.x;
            for f in files.iter().take(MAX_TABS) {
                let name = file_name(&f.path);
                let selected = shown_path.as_deref() == Some(f.path.as_str());
                let g = clip.layout_no_wrap(
                    name.to_owned(),
                    theme::small(),
                    if selected { *theme::TEXT } else { *theme::DIM },
                );
                let w = g.size().x + 30.0;
                let r = Rect::from_min_size(pos2(x, tabs_rect.center().y - 11.0), vec2(w, 22.0));
                if r.max.x > tabs_rect.max.x {
                    break;
                }
                let resp =
                    ui.interact(r, ui.scope_id().with(("file_tab", &f.path)), Sense::click());
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Button, true, selected, name)
                });
                let resp = resp.on_hover_text(&f.path);
                let radius = CornerRadius::same(theme::CONTROL_ROUNDING);
                if selected {
                    clip.rect_filled(r, radius, theme::SURFACE_3);
                } else if resp.hovered() {
                    clip.rect_filled(r, radius, theme::SURFACE_2);
                }
                let heat = theme::heat_color(now_ms.saturating_sub(f.last_change_ms));
                clip.circle_filled(pos2(r.min.x + 10.0, r.center().y), 3.0, heat);
                clip.galley(
                    pos2(r.min.x + 19.0, r.center().y - g.size().y / 2.0),
                    g,
                    *theme::TEXT,
                );
                if resp.clicked() {
                    clicked_tab = Some(f.path.clone());
                }
                x = r.max.x + 4.0;
            }
        }
        if let Some(p) = clicked_tab {
            self.focus(&p);
            follow_changed = Some(false);
        }

        let body = Rect::from_min_max(pos2(content.min.x, content.min.y + tabs_h), content.max);
        let Some(file) = self.shown_file(model).filter(|_| body.height() >= 8.0) else {
            // Nothing is typed out where it cannot be seen: an unseen animation would only keep
            // asking for frames.
            self.settle();
            return follow_changed;
        };
        painter.line_segment(
            [
                pos2(body.min.x + 1.0, body.min.y),
                pos2(body.max.x - 1.0, body.min.y),
            ],
            Stroke::new(1.0, theme::BORDER),
        );
        self.update_caches(model, file, m);
        self.draw_body(ui, body.shrink2(vec2(0.0, 2.0)), file, m);
        follow_changed
    }

    /// Stops everything that would ask for frames (nothing is on screen to move).
    fn settle(&mut self) {
        self.live = None;
        self.spring = None;
        self.paused = false;
        self.selecting = false;
    }

    fn update_caches(&mut self, model: &Model, file: &FileState, m: Motion) {
        // Keep indexes only for tab files.
        let keep: HashSet<&str> = model
            .files_by_recency()
            .into_iter()
            .take(MAX_TABS)
            .map(|f| f.path.as_str())
            .chain(std::iter::once(file.path.as_str()))
            .collect();
        self.indexes.retain(|k, _| keep.contains(k.as_str()));

        match self.indexes.get_mut(&file.path) {
            Some(idx) if idx.revision == file.revision && idx.matches_len(&file.content) => {}
            Some(idx) => {
                idx.update(&file.content, &file.language, file.revision);
            }
            None => {
                self.indexes.insert(
                    file.path.clone(),
                    LineIndex::build(&file.content, &file.language, file.revision),
                );
            }
        }
        if self
            .rev
            .as_ref()
            .is_none_or(|r| r.path != file.path || r.revision != file.revision)
        {
            self.rev = Some(RevCache::build(model, file));
        }

        let key = (file.path.clone(), file.revision);
        if self.shown.as_ref() != Some(&key) {
            let fresh = file.last_change_seq > self.seen_seq;
            self.seen_seq = self.seen_seq.max(file.last_change_seq);
            self.live = (fresh && !m.still()).then(|| {
                let anim = TypingAnim::start(
                    &file.path,
                    file.revision,
                    &file.content,
                    file.changed_lines,
                    m.now_s,
                );
                LiveChange {
                    path: file.path.clone(),
                    revision: file.revision,
                    done_s: anim.as_ref().map_or(m.now_s, |a| a.finished_at_s),
                    anim,
                    ghosts: self.rev.as_ref().is_some_and(|r| !r.ghost_lines.is_empty()),
                }
            });
            self.scroll_to_line = file.changed_lines.map(|(a, _)| a.saturating_sub(1));
            self.shown = Some(key);
        }
        if m.still() {
            self.live = None;
        }
        if let Some(l) = &self.live
            && (l.path != file.path || l.revision != file.revision)
        {
            self.live = None;
        }
    }

    fn draw_body(&mut self, ui: &mut egui::Ui, body: Rect, file: &FileState, m: Motion) {
        let now_s = m.now_s;
        let row_h = theme::CODE_ROW_H;
        let view_h = body.height();
        let ppp = ui.ctx().pixels_per_point();
        let char_w = self.char_width(ui.ctx());

        // The user's hand: scrolling, and whether a text selection is theirs in this panel.
        let pointer_in = ui.rect_contains_pointer(body);
        let (pressed, wheel, dragging, moved, multi_click) = ui.input(|i| {
            let p = &i.pointer;
            let moved = p
                .press_origin()
                .zip(p.interact_pos())
                .is_some_and(|(a, b)| a.distance(b) > SELECT_DRAG_PX);
            (
                p.any_pressed(),
                i.smooth_scroll_delta != Vec2::ZERO,
                p.primary_down(),
                moved,
                p.button_double_clicked(egui::PointerButton::Primary)
                    || p.button_triple_clicked(egui::PointerButton::Primary),
            )
        });
        if pressed {
            self.press_in_body = pointer_in;
            self.selected_by_hand = false;
        }
        if self.press_in_body && ((dragging && moved) || multi_click) {
            self.selected_by_hand = true;
        }
        if pointer_in && wheel {
            self.last_scroll_s = now_s;
            self.pad_rows = 0;
        }
        self.selecting = self.selected_by_hand
            && ui
                .ctx()
                .plugin_opt::<LabelSelectionState>()
                .is_some_and(|p| p.lock().has_selection());
        self.paused = self.selecting || now_s - self.last_scroll_s < FOLLOW_SCROLL_PAUSE_S;
        if self.paused {
            self.spring = None;
            self.scroll_to_line = None;
        }

        // Live ghost rows go in one frame once the glow is over, but never under a scrolling
        // hand or a selection (its rows would move); the change is then done.
        if let Some(l) = &mut self.live
            && !l.glowing(now_s)
        {
            if l.ghosts && !self.selecting && now_s - self.last_scroll_s >= GHOST_SCROLL_QUIET_S {
                l.ghosts = false;
            }
            if !l.ghosts {
                self.live = None;
            }
        }

        let (Some(idx), Some(rev)) = (self.indexes.get(&file.path), self.rev.as_mut()) else {
            return;
        };
        let live_ghosts = self.live.as_ref().is_some_and(|l| l.ghosts);
        let ghosts_on = !rev.ghost_lines.is_empty()
            && (self.mode == CodeMode::Diff || (live_ghosts && !m.reduce));
        if ghosts_on && rev.ghost_rows.is_none() {
            rev.ghost_rows = Some(virtual_rows(file, self.mode, true));
        }
        let rev: &RevCache = rev;
        let rows = rev.ghost_rows.as_deref().filter(|_| ghosts_on);
        let ghost_lines = rev.ghost_lines.as_slice();
        let n_lines = idx.line_count();
        let base_rows = rows.map_or(n_lines, <[VRow]>::len);
        // Row of current line `line`; `above` also counts the ghost rows sitting right on it.
        let row_of = |line: usize, above: bool| {
            if ghosts_on {
                line + ghost_lines.partition_point(|&b| b < line || (above && b == line))
            } else {
                line
            }
        };

        // Ghost rows appearing or going (same revision) would shift everything below them: keep
        // the line at the top of the view where it is.
        let mut set_offset = None;
        let same_rev = self
            .last_rows
            .as_ref()
            .is_some_and(|(p, r, _)| *p == file.path && *r == file.revision);
        if !same_rev {
            self.pad_rows = 0;
        }
        #[allow(clippy::cast_precision_loss)]
        let max_without_pad = (base_rows as f32 * row_h - view_h).max(0.0);
        if let Some((_, _, was_on)) = &self.last_rows
            && same_rev
            && *was_on != ghosts_on
        {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let top = (self.last_offset / row_h).max(0.0).floor() as usize;
            let shifted = if ghosts_on {
                ghost_lines.partition_point(|&b| b < top)
            } else {
                ghost_lines
                    .iter()
                    .enumerate()
                    .take_while(|(j, b)| **b + j < top)
                    .count()
            };
            #[allow(clippy::cast_precision_loss)]
            let delta = shifted as f32 * row_h * if ghosts_on { 1.0 } else { -1.0 };
            match &mut self.spring {
                Some(s) => {
                    s.pos += delta;
                    s.target += delta;
                }
                None => {
                    let to = (self.last_offset + delta).max(0.0);
                    set_offset = Some(to);
                    if !ghosts_on && to > max_without_pad + 0.5 {
                        // The view sits at the end: blank rows stand in for the ghosts below.
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        let pad = ((to - max_without_pad) / row_h).ceil() as usize;
                        self.pad_rows = pad.min(ghost_lines.len());
                    }
                }
            }
        }
        // Blank rows go as soon as the view no longer needs them.
        let at = set_offset.unwrap_or(self.last_offset);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let needed = ((at - max_without_pad) / row_h).ceil().max(0.0) as usize;
        self.pad_rows = self.pad_rows.min(needed);
        let pad_rows = self.pad_rows;
        let n_rows = base_rows + pad_rows;
        if self
            .last_rows
            .as_ref()
            .is_none_or(|(p, r, on)| *p != file.path || *r != file.revision || *on != ghosts_on)
        {
            self.last_rows = Some((file.path.clone(), file.revision, ghosts_on));
        }

        // Auto-scroll: to the change on a new revision, then follow the reveal head.
        let content = file.content.as_str();
        let anim = self.live.as_ref().and_then(|l| l.anim.as_ref());
        let head = anim.and_then(|a| a.head_byte(content, now_s));
        let mut target = None;
        if let Some(line) = self.scroll_to_line.take() {
            #[allow(clippy::cast_precision_loss)]
            let y = row_of(line, false) as f32 * row_h;
            target = Some(y - view_h * 0.3);
        }
        if let Some(h) = head.filter(|_| !self.paused) {
            #[allow(clippy::cast_precision_loss)]
            let y = row_of(line_of_byte(idx, content, h), true) as f32 * row_h;
            let top = target
                .or(self.spring.map(|s| s.target))
                .unwrap_or(self.last_offset);
            if y < top || y + row_h > top + view_h - row_h {
                target = Some(y - view_h * 0.6);
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let max_offset = (n_rows as f32 * row_h - view_h).max(0.0);
        if let Some(t) = target {
            let t = t.clamp(0.0, max_offset);
            if m.reduce {
                self.spring = None;
                set_offset = Some(t);
            } else {
                let from = set_offset.unwrap_or(self.last_offset);
                self.spring = Some(match self.spring {
                    Some(s) => Spring { target: t, ..s },
                    None => Spring {
                        pos: from,
                        vel: 0.0,
                        target: t,
                        last_s: now_s,
                    },
                });
            }
        }
        if let Some(s) = self.spring {
            #[allow(clippy::cast_possible_truncation)]
            let dt = (now_s - s.last_s).clamp(0.0, SPRING_MAX_DT) as f32;
            let (pos, vel) = spring_step(s.pos, s.vel, s.target, dt);
            if (pos - s.target).abs() < SPRING_REST {
                set_offset = Some(s.target);
                self.spring = None;
            } else {
                set_offset = Some(pos);
                self.spring = Some(Spring {
                    pos,
                    vel,
                    last_s: now_s,
                    ..s
                });
            }
        }

        // Reduce Motion's steady tint is the added-line green whatever the change was, and like
        // the live glow it does not show while a replay scrubs.
        let glow = if m.replaying {
            None
        } else if m.reduce {
            file.changed_lines.map(|_| (*theme::OK, STATIC_GLOW_ALPHA))
        } else {
            self.live
                .as_ref()
                .map(|l| (*rev.glow, afterglow_alpha(now_s - l.done_s)))
        }
        .filter(|(_, a)| *a > 0.0)
        .map(|(color, alpha)| Glow {
            color,
            alpha,
            steady: m.reduce,
        });
        let cursor = anim
            .filter(|a| a.cursor_visible(now_s))
            .and_then(|a| a.cursor_byte(content, now_s));
        let digits = n_lines.to_string().len().max(3);
        let rp = RowPainter {
            idx,
            content,
            file,
            font: theme::mono(),
            row_h,
            char_w,
            gutter_w: gutter_width(digits, char_w, ppp),
            markers: &rev.markers,
            words: &rev.words,
            glow,
            anim,
            head,
            cursor,
            fill_boost: if m.translucent {
                TRANSLUCENT_FILL_BOOST
            } else {
                1.0
            },
            translucent: m.translucent,
            row_id: ui.scope_id().with(("code_line", file.path.as_str())),
        };

        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body.shrink2(vec2(2.0, 1.0))));
        child.set_clip_rect(body.intersect(ui.clip_rect()));
        child.spacing_mut().item_spacing = Vec2::ZERO;
        let mut area = egui::ScrollArea::both()
            .id_salt("code_scroll")
            .auto_shrink([false, false]);
        if let Some(o) = set_offset {
            area = area.vertical_scroll_offset(o);
        }
        let out = area.show_rows(&mut child, row_h, n_rows, |ui, range| {
            let min_w = ui.available_width();
            for r in range {
                let row = match rows {
                    Some(v) => v.get(r).copied(),
                    None => (r < n_lines).then_some(VRow::Real(r)),
                };
                match row {
                    Some(VRow::Ghost(d)) => rp.ghost(ui, d, min_w),
                    Some(VRow::Real(i)) => rp.line(ui, i, min_w),
                    // A blank row kept after ghost rows went (see `pad_rows`).
                    None => {
                        ui.allocate_exact_size(vec2(min_w, row_h), Sense::hover());
                    }
                }
            }
        });
        let offset = out.state.clamped_offset().y;
        // A scroll bar dragged by hand counts as scrolling too.
        if pointer_in && dragging && (offset - set_offset.unwrap_or(self.last_offset)).abs() > 0.5 {
            self.last_scroll_s = now_s;
            self.spring = None;
        }
        self.last_offset = offset;

        if !file.content_complete && body.width() > 220.0 {
            let painter = ui.painter_at(body);
            let text = format!("{}  partial: edited snippets only", theme::icon::WARNING);
            let w = theme::pill_width(&painter, &text, false);
            theme::pill(
                &painter,
                pos2(body.max.x - 10.0 - w, body.min.y + 16.0),
                &text,
                *theme::WARN,
                // Mostly opaque over the code: a warm wash of the card.
                theme::with_opacity(theme::lerp_color(theme::PANEL, theme::WARN, 0.12), 0.92),
                None,
            );
        }
    }
}

/// Everything one frame needs to paint code rows.
struct RowPainter<'a> {
    idx: &'a LineIndex,
    content: &'a str,
    file: &'a FileState,
    font: FontId,
    row_h: f32,
    char_w: f32,
    gutter_w: f32,
    markers: &'a HashMap<usize, Marker>,
    words: &'a HashMap<usize, Vec<Range<usize>>>,
    /// The changed lines' tint (`None`: no glow).
    glow: Option<Glow>,
    /// The running reveal.
    anim: Option<&'a TypingAnim>,
    /// Byte offset of the reveal head (`None`: everything is revealed).
    head: Option<usize>,
    /// Byte offset of the cursor when it shows this frame.
    cursor: Option<usize>,
    /// Row fills are multiplied by this (stronger on see-through HUD panels).
    fill_boost: f32,
    /// The panels are see-through: ghost rows draw brighter.
    translucent: bool,
    /// Base of the code rows' widget ids. A row's id follows its file and line, not its place in
    /// the view, so a text selection stays on its text when ghost rows come or go.
    row_id: egui::Id,
}

impl RowPainter<'_> {
    /// Paints line `i` (0-based) of the current content.
    fn line(&self, ui: &mut egui::Ui, i: usize, min_w: f32) {
        let (ls, le) = self.idx.line_range(self.content, i);
        let full = self.content.get(ls..le).unwrap_or("");
        let visible_len = match (self.anim, self.head) {
            (Some(a), Some(h)) => a.visible_prefix(h, ls, le),
            _ => None,
        };
        let shown = match visible_len {
            None => full,
            Some(k) => &full[..floor_char_boundary(full, k.min(full.len()))],
        };
        // How far the end of the shown text is behind the head, when that is inside the tail.
        let tail = self.head.and_then(|h| {
            let end = ls + shown.len();
            if h < end || h - end > TAIL_CHARS * 4 {
                return None;
            }
            let behind = self.content.get(end..h)?.chars().count();
            (behind < TAIL_CHARS).then_some(behind)
        });
        let job = line_job(
            self.idx,
            self.content,
            i,
            shown,
            full.len(),
            &self.font,
            tail,
        );
        let galley = ui.painter().layout_job(job);
        let w = (self.gutter_w + galley.size().x + 24.0).max(min_w);
        let (row, _) = ui.allocate_exact_size(vec2(w, self.row_h), Sense::hover());
        if !ui.is_rect_visible(row) {
            return;
        }
        let resp = ui.interact(row, self.row_id.with(i), Sense::click_and_drag());
        let p = ui.painter();
        let n = i + 1;
        // Lines not typed out yet carry no marks, not even their number.
        let revealed = visible_len != Some(0);
        let marker = self.markers.get(&n).filter(|_| revealed);
        let added = marker == Some(&Marker::Added);
        let changed = self
            .file
            .changed_lines
            .is_some_and(|(a, b)| (a..=b).contains(&n));
        let glow = self.glow.filter(|_| changed && revealed);
        let fills = match glow {
            Some(g) => g.fills(added),
            None if added => [(*theme::OK, ADDED_ALPHA), (*theme::OK, 0.0)],
            None => [(*theme::OK, 0.0); 2],
        };
        for (c, a) in fills.into_iter().filter(|(_, a)| *a > 0.0) {
            p.rect_filled(row, CornerRadius::ZERO, theme::tint(c, a * self.fill_boost));
        }
        if revealed {
            p.text(
                pos2(row.min.x + self.gutter_w - 12.0, row.center().y),
                egui::Align2::RIGHT_CENTER,
                n.to_string(),
                self.font.clone(),
                if marker.is_some() || glow.is_some() {
                    *theme::DIM
                } else {
                    theme::FAINT_DECOR.gamma_multiply(0.8)
                },
            );
        }
        let gutter_bar = Rect::from_min_size(
            pos2(row.min.x + self.gutter_w - 7.0, row.min.y),
            vec2(3.0, self.row_h),
        );
        match marker {
            Some(Marker::Added) => {
                p.rect_filled(gutter_bar, CornerRadius::ZERO, theme::OK);
            }
            Some(Marker::RemovedAbove) => {
                let x = gutter_bar.min.x - 1.0;
                p.line_segment(
                    [pos2(x, row.min.y), pos2(x + 6.0, row.min.y)],
                    Stroke::new(2.0, theme::ERR),
                );
            }
            None => {}
        }
        let text_pos = pos2(
            row.min.x + self.gutter_w,
            row.center().y - galley.size().y / 2.0,
        );
        if let Some(g) = glow {
            if let Some(c) = g.bar(added) {
                p.rect_filled(gutter_bar, CornerRadius::ZERO, c);
            }
            // The words the change rewrote glow stronger.
            let word_tint = theme::tint(g.color, WORD_GLOW_ALPHA * g.strength());
            for r in self.words.get(&n).into_iter().flatten() {
                let end = r.end.min(shown.len());
                let (Some(before), Some(word)) = (shown.get(..r.start), shown.get(r.start..end))
                else {
                    continue;
                };
                if word.is_empty() {
                    continue;
                }
                let c0 = before.chars().count();
                let c1 = c0 + word.chars().count();
                let x0 = galley.pos_from_cursor(CCursor::new(c0)).min.x;
                let x1 = galley.pos_from_cursor(CCursor::new(c1)).min.x;
                let r = Rect::from_min_max(
                    pos2(text_pos.x + x0, row.min.y + 1.0),
                    pos2(text_pos.x + x1, row.max.y - 1.0),
                );
                p.rect_filled(r, CornerRadius::same(2), word_tint);
            }
        }
        let cursor_x = self.cursor.filter(|c| (ls..=le).contains(c)).map(|c| {
            let k = c - ls;
            match shown.get(..k).filter(|_| k < shown.len()) {
                Some(before) => {
                    galley
                        .pos_from_cursor(CCursor::new(before.chars().count()))
                        .min
                        .x
                }
                None => galley.size().x,
            }
        });
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }
        // Painted through the label selection so code can be selected and copied.
        LabelSelectionState::label_text_selection(
            ui,
            &resp,
            text_pos,
            galley,
            *theme::TEXT,
            Stroke::NONE,
        );
        if let Some(x) = cursor_x {
            let c = Rect::from_min_size(
                pos2(text_pos.x + x + 1.0, row.min.y + 2.0),
                vec2(self.char_w, self.row_h - 4.0),
            );
            ui.painter()
                .rect_filled(c, CornerRadius::same(1), theme::ACCENT);
        }
    }

    /// Paints the removed line `d` of the last diff as a ghost row.
    fn ghost(&self, ui: &mut egui::Ui, d: usize, min_w: f32) {
        let text = self.file.last_diff.get(d).map_or("", |l| l.text.as_str());
        let cut = floor_char_boundary(text, text.len().min(MAX_RENDER_LINE_BYTES));
        // On see-through panels the faint text and its strike would vanish into the desktop.
        let (color, strike) = if self.translucent {
            (*theme::DIM, theme::tint(*theme::ERR, 0.6))
        } else {
            (*theme::FAINT, *theme::FAINT)
        };
        let plain = TextFormat {
            font_id: self.font.clone(),
            color,
            ..Default::default()
        };
        let struck = TextFormat {
            strikethrough: Stroke::new(1.0, strike),
            ..plain.clone()
        };
        // The indentation is not struck through, only the code.
        let shown = &text[..cut];
        let code = shown.trim_start();
        let mut job = LayoutJob::default();
        job.append(&shown[..shown.len() - code.len()], 0.0, plain.clone());
        job.append(code, 0.0, struck);
        if cut < text.len() {
            job.append(" …", 0.0, plain);
        }
        let galley = ui.painter().layout_job(job);
        let w = (self.gutter_w + galley.size().x + 24.0).max(min_w);
        let (row, resp) = ui.allocate_exact_size(vec2(w, self.row_h), Sense::hover());
        if !ui.is_rect_visible(row) {
            return;
        }
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Label, true, format!("Removed line: {code}"))
        });
        let p = ui.painter();
        p.rect_filled(
            row,
            CornerRadius::ZERO,
            theme::tint(theme::ERR, GHOST_ALPHA * self.fill_boost),
        );
        p.text(
            pos2(row.min.x + self.gutter_w - 12.0, row.center().y),
            egui::Align2::RIGHT_CENTER,
            "\u{2212}",
            self.font.clone(),
            *theme::ERR,
        );
        let text_pos = pos2(
            row.min.x + self.gutter_w,
            row.center().y - galley.size().y / 2.0,
        );
        p.galley(text_pos, galley, color);
    }
}

/// Builds the coloured layout job for line `i`, showing only `shown` (a prefix of the line).
/// `tail` is how many characters the end of `shown` is behind the reveal head when the last
/// [`TAIL_CHARS`] revealed characters reach into this line: those fade in, one section per
/// character, in their token colour times [`tail_alpha`].
fn line_job(
    idx: &LineIndex,
    content: &str,
    i: usize,
    shown: &str,
    full_len: usize,
    font: &FontId,
    tail: Option<usize>,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let cut = floor_char_boundary(shown, shown.len().min(MAX_RENDER_LINE_BYTES));
    let text = &shown[..cut];
    let fmt = |c: Color32| TextFormat {
        font_id: font.clone(),
        color: c,
        ..Default::default()
    };
    let highlighted = full_len <= MAX_HIGHLIGHT_LINE_BYTES && !text.is_empty();
    let spans = if highlighted {
        idx.spans(content, i)
    } else {
        vec![Span {
            start: 0,
            end: text.len(),
            kind: TokenKind::Plain,
        }]
    };
    let color = |kind| {
        if highlighted {
            theme::token_color(kind)
        } else {
            *theme::TEXT
        }
    };
    // The fading tail: its first byte and its characters' distance behind the head.
    let tail = tail.filter(|_| cut == shown.len()).and_then(|base| {
        let n = TAIL_CHARS.checked_sub(base).filter(|n| *n > 0)?;
        let start = text.char_indices().rev().nth(n - 1).map_or(0, |(b, _)| b);
        Some((start, base))
    });
    let split = tail.map_or(text.len(), |(start, _)| start);
    for s in clip_spans(&spans, 0..split) {
        if let Some(piece) = text.get(s.start..s.end) {
            job.append(piece, 0.0, fmt(color(s.kind)));
        }
    }
    if let Some((start, base)) = tail {
        let mut behind = base + text.get(start..).map_or(0, |t| t.chars().count());
        for s in clip_spans(&spans, start..text.len()) {
            let Some(piece) = text.get(s.start..s.end) else {
                continue;
            };
            for (b, ch) in piece.char_indices() {
                behind = behind.saturating_sub(1);
                let c = color(s.kind).gamma_multiply(tail_alpha(behind));
                job.append(&piece[b..b + ch.len_utf8()], 0.0, fmt(c));
            }
        }
    }
    if cut < shown.len() {
        job.append(" …", 0.0, fmt(*theme::DIM));
    }
    job
}

/// Largest char boundary ≤ `i`.
fn floor_char_boundary(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Index of the line containing byte `b`.
fn line_of_byte(idx: &LineIndex, content: &str, b: usize) -> usize {
    let n = idx.line_count();
    let (mut lo, mut hi) = (0usize, n);
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if idx.line_range(content, mid).0 <= b {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// A compact toggle button placed right-aligned at `right_x` in a title bar.
pub fn toolbar_toggle(
    ui: &mut egui::Ui,
    bar: Rect,
    right_x: f32,
    glyph: &str,
    label: &str,
    on: bool,
    tooltip: &str,
) -> egui::Response {
    let text = if label.is_empty() {
        glyph.to_owned()
    } else {
        format!("{glyph} {label}")
    };
    let g = ui
        .painter()
        .layout_no_wrap(text, theme::small(), *theme::TEXT);
    let w = g.size().x + 14.0;
    let r = Rect::from_min_size(pos2(right_x - w, bar.center().y - 10.0), vec2(w, 20.0));
    let resp = ui.interact(
        r,
        ui.scope_id().with(("toolbar_toggle", tooltip)),
        Sense::click(),
    );
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, tooltip));
    let resp = resp.on_hover_text(tooltip);
    let p = ui.painter_at(bar);
    let radius = CornerRadius::same(10);
    let (bg, fg) = if on {
        (theme::ACCENT.gamma_multiply(0.18), *theme::ACCENT)
    } else if resp.hovered() {
        (*theme::SURFACE_3, *theme::TEXT)
    } else {
        (*theme::SURFACE_2, *theme::DIM)
    };
    p.rect_filled(r, radius, bg);
    p.galley(pos2(r.min.x + 7.0, r.center().y - g.size().y / 2.0), g, fg);
    resp
}

/// Directory part of a path ("" if none).
pub fn parent_dir(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rfind(['/', '\\']) {
        Some(i) => &trimmed[..i],
        None => "",
    }
}

/// Shortens a path to at most `max` chars by keeping its tail ("…/a/b").
pub fn shorten_path(path: &str, max: usize) -> String {
    let n = path.chars().count();
    if n <= max {
        return path.to_owned();
    }
    let tail: String = path.chars().skip(n - max.saturating_sub(1)).collect();
    format!("…{tail}")
}

/// Last path component (handles `/` and `\`).
pub fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::AnimClock;
    use glassbox_core::event::{Event, Origin, SessionKey, TextEdit};
    use glassbox_core::model::DiffLine;
    use std::time::Instant;

    /// 40 lines `let vN = N;`, then an edit that rewrites line 20 and removes line 21.
    fn edited_model() -> Model {
        let mut m = Model::new(1000);
        let ev = |ts, kind| Event::new(ts, Origin::ClaudeCode, SessionKey::new("s"), kind);
        let old: String = (1..=40).map(|i| format!("let v{i} = {i};\n")).collect();
        m.push(ev(
            1,
            EventKind::FileWrite {
                path: "src/a.rs".into(),
                content: old.into(),
                language: "rust".into(),
                preview_root: None,
            },
        ));
        m.push(ev(
            2,
            EventKind::FileEdit {
                path: "src/a.rs".into(),
                edits: vec![TextEdit {
                    old: "let v20 = 20;\nlet v21 = 21;\n".into(),
                    new: "let v20 = 2000;\n".into(),
                    replace_all: false,
                }],
                language: "rust".into(),
            },
        ));
        m
    }

    #[test]
    fn virtual_rows_place_ghosts_above_the_change() {
        let model = edited_model();
        let file = model.files().get("src/a.rs").expect("file");
        assert_eq!(count_lines(&file.content), 39);
        let removed: Vec<usize> = file
            .last_diff
            .iter()
            .enumerate()
            .filter(|(_, d)| d.kind == DiffKind::Removed)
            .map(|(k, _)| k)
            .collect();
        assert_eq!(removed.len(), 2);

        // Live without ghosts and no-diff files: exactly the current lines, numbered in order.
        let live = virtual_rows(file, CodeMode::Live, false);
        assert_eq!(live, (0..39).map(VRow::Real).collect::<Vec<_>>());
        let mut plain = file.clone();
        plain.last_diff.clear();
        assert_eq!(virtual_rows(&plain, CodeMode::Diff, true), live);

        // Diff (or live ghosts): the two removed lines sit right above new line 20 (index 19).
        let diff = virtual_rows(file, CodeMode::Diff, false);
        assert_eq!(diff, virtual_rows(file, CodeMode::Live, true));
        assert_eq!(diff.len(), 41);
        assert_eq!(
            &diff[19..21],
            &[VRow::Ghost(removed[0]), VRow::Ghost(removed[1])]
        );
        assert_eq!(diff[21], VRow::Real(19));
        // Line numbers follow the new content: real rows count up without gaps.
        let reals: Vec<usize> = diff
            .iter()
            .filter_map(|r| match r {
                VRow::Real(i) => Some(*i),
                VRow::Ghost(_) => None,
            })
            .collect();
        assert_eq!(reals, (0..39).collect::<Vec<_>>());
        assert_eq!(file.last_diff[removed[0]].text, "let v20 = 20;");

        // Snippet-only content has no meaningful line numbers: no ghosts.
        let mut partial = file.clone();
        partial.content_complete = false;
        assert_eq!(virtual_rows(&partial, CodeMode::Diff, true), live);
    }

    #[test]
    fn ghosts_removed_at_the_end_go_last() {
        let d = |kind, line_no: usize| DiffLine {
            kind,
            line_no,
            text: format!("l{line_no}"),
        };
        let mut f = file_with_diff(vec![
            d(DiffKind::Context, 2),
            d(DiffKind::Removed, 3),
            d(DiffKind::Removed, 4),
        ]);
        f.content = "a\nb\n".into();
        assert_eq!(
            virtual_rows(&f, CodeMode::Diff, false),
            vec![VRow::Real(0), VRow::Real(1), VRow::Ghost(1), VRow::Ghost(2)]
        );
    }

    #[test]
    fn spring_settles_quickly_without_overshoot() {
        for (from, to) in [(0.0_f32, 100.0_f32), (500.0, 400.0), (0.0, 30.0)] {
            let (mut pos, mut vel) = (from, 0.0);
            let dt = 1.0 / 60.0;
            for _ in 0..18 {
                (pos, vel) = spring_step(pos, vel, to, dt);
                let overshoot = if to > from { pos - to } else { to - pos };
                assert!(overshoot <= 1.0, "{from}->{to}: overshoot {overshoot}");
            }
            assert!(
                (pos - to).abs() <= 1.0,
                "{from}->{to}: at {pos} after 0.3 s"
            );
        }
        // Frame-rate independent: one big step lands where many small ones do.
        let (a, _) = spring_step(0.0, 0.0, 100.0, 0.2);
        let (mut b, mut v) = (0.0, 0.0);
        for _ in 0..20 {
            (b, v) = spring_step(b, v, 100.0, 0.01);
        }
        assert!((a - b).abs() < 0.1, "{a} vs {b}");
        assert_eq!(spring_step(5.0, 0.0, 5.0, 1.0), (5.0, 0.0));
        assert_eq!(spring_step(1.0, 0.0, 5.0, f32::NAN), (1.0, 0.0));
    }

    #[test]
    fn word_diff_picks_the_changed_token() {
        let new = "let total = price * qty;";
        let r = word_changes("let total = cost * qty;", new);
        assert_eq!(r.len(), 1);
        assert_eq!(&new[r[0].clone()], "price");
        let new = "    foo(a, b, c);";
        let r = word_changes("    foo(a, c);", new);
        let picked: Vec<&str> = r.iter().map(|r| &new[r.clone()]).collect();
        assert_eq!(picked.concat().trim(), "b,");
        // Unrelated lines are a rewrite, not a word edit.
        assert!(word_changes("fn main() {", "// a comment here").is_empty());
        assert!(word_changes("same", "same").is_empty());
        // Multibyte text keeps char boundaries.
        let new = "let s = \"héllo wörld\";";
        for r in word_changes("let s = \"héllo world\";", new) {
            assert!(new.is_char_boundary(r.start) && new.is_char_boundary(r.end));
        }
        // The edit model pairs the removed and added line.
        let model = edited_model();
        let file = model.files().get("src/a.rs").expect("file");
        let words = intra_line_changes(file);
        let line = file.content.lines().nth(19).expect("line 20");
        let r = &words[&20];
        assert_eq!(&line[r[0].clone()], "2000");
    }

    #[test]
    fn afterglow_decays_linearly() {
        assert!(
            (afterglow_alpha(-1.0) - GLOW_ALPHA).abs() < 1e-6,
            "full while typing"
        );
        assert!((afterglow_alpha(0.0) - GLOW_ALPHA).abs() < 1e-6);
        let half = motion::CODE_AFTERGLOW.as_secs_f64() / 2.0;
        assert!((afterglow_alpha(half) - GLOW_ALPHA / 2.0).abs() < 1e-6);
        assert!(afterglow_alpha(motion::CODE_AFTERGLOW.as_secs_f64()).abs() < 1e-6);
        assert!(afterglow_alpha(1e9).abs() < 1e-6);
        assert!(afterglow_alpha(f64::NAN).abs() < 1e-6);

        // A write's accent glow crossfades into the added-line green: never both at full.
        let glow = |alpha| Glow {
            color: *theme::ACCENT,
            alpha,
            steady: false,
        };
        let [(c0, a0), (c1, a1)] = glow(GLOW_ALPHA).fills(true);
        assert_eq!((c0, c1), (*theme::OK, *theme::ACCENT));
        assert!(a0.abs() < 1e-6 && (a1 - GLOW_ALPHA).abs() < 1e-6);
        let [(_, a0), (_, a1)] = glow(0.0).fills(true);
        assert!((a0 - ADDED_ALPHA).abs() < 1e-6 && a1.abs() < 1e-6);
        assert_eq!(glow(0.0).bar(true), Some(Color32::TRANSPARENT));
        // An edit's green glow settles onto the static tint; its bar is the marker's.
        let edit = Glow {
            color: *theme::OK,
            ..glow(0.05)
        };
        assert_eq!(edit.fills(true)[0], (*theme::OK, ADDED_ALPHA));
        assert_eq!(edit.bar(true), None);
    }

    #[test]
    fn typing_tail_fades_per_character() {
        let content = "let answer = 42;\n";
        let idx = LineIndex::build(content, "rust", 1);
        let font = theme::mono();
        let line = idx.line(content, 0);
        // The head right after "let answer": the last 10 characters fade, one section each.
        let job = line_job(&idx, content, 0, &line[..10], line.len(), &font, Some(0));
        assert_eq!(job.text, "let answer");
        assert_eq!(job.sections.len(), 10);
        let alpha = |k: usize| job.sections[k].format.color.a();
        assert!(alpha(9) < alpha(0), "the newest character is the faintest");
        assert!((1..10).all(|k| alpha(k) <= alpha(k - 1)));
        // Far behind the head: plain highlighted spans, no fade.
        let job = line_job(&idx, content, 0, line, line.len(), &font, Some(TAIL_CHARS));
        assert_eq!(job.text, line);
        assert!(job.sections.iter().all(|s| s.format.color.a() == 255));
        // Part of the tail on a previous line: only the tail end fades.
        let job = line_job(&idx, content, 0, line, line.len(), &font, Some(20));
        let faded = job
            .sections
            .iter()
            .filter(|s| s.format.color.a() < 255)
            .count();
        assert_eq!(faded, 4);
        // Never more than TAIL_CHARS sections for the tail, whatever the line.
        let long = format!("{}\n", "x".repeat(300));
        let idx = LineIndex::build(&long, "text", 1);
        let l = idx.line(&long, 0);
        let job = line_job(&idx, &long, 0, l, l.len(), &font, Some(0));
        assert!(job.sections.len() <= TAIL_CHARS + 1);
    }

    /// The gutter is measured from the mono font at the current scale, not a hard-coded width,
    /// and lands on whole physical pixels.
    #[test]
    fn gutter_uses_measured_glyph_width() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut view = CodeView::new(true);
        for ppp in [1.25_f32, 2.0] {
            ctx.set_pixels_per_point(ppp);
            let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
            out.textures_delta.clear();
            let w = view.char_width(&ctx);
            let measured = ctx.fonts_mut(|f| f.glyph_width(&theme::mono(), '0'));
            assert!((w - measured).abs() < 1e-4, "ppp {ppp}: {w} vs {measured}");
            assert!(
                w > 5.0 && w < 9.0 && (w - 7.6).abs() > 0.05,
                "ppp {ppp}: {w}"
            );
            let g = gutter_width(3, w, ppp);
            assert!((g - (3.0 * w + 16.0)).abs() <= 0.5 / ppp, "ppp {ppp}: {g}");
            let px = g * ppp;
            assert!(
                (px - px.round()).abs() < 1e-3,
                "ppp {ppp}: {px} physical px"
            );
            assert_eq!(view.char_w.map(|(p, _)| p), Some(ppp));
        }
    }

    /// Runs one frame of the panel at `t` seconds; returns the frame it wants next, if any.
    fn frame(
        ctx: &egui::Context,
        view: &mut CodeView,
        model: &Model,
        t: f64,
        reduce: bool,
    ) -> Option<(Instant, Class)> {
        frame_with(ctx, view, model, t, reduce, Vec::new())
    }

    /// [`frame`] with input `events`.
    fn frame_with(
        ctx: &egui::Context,
        view: &mut CodeView,
        model: &Model,
        t: f64,
        reduce: bool,
        events: Vec<egui::Event>,
    ) -> Option<(Instant, Class)> {
        let now = Instant::now();
        let mut clock = AnimClock::new(now, 0);
        let mut actions = Vec::new();
        let input = egui::RawInput {
            time: Some(t),
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 300.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            let mut fx = FrameCtx {
                now_ms: 0,
                time_s: t,
                clock: &mut clock,
                reduce_motion: reduce,
                last_event_at: None,
                density: crate::settings::Density::default(),
                opacity: 1.0,
                selected: None,
                actions: &mut actions,
            };
            let bar = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 30.0));
            let content = Rect::from_min_max(pos2(0.0, 30.0), pos2(900.0, 300.0));
            view.ui(ui, content, bar, model, false, &mut fx);
        });
        out.textures_delta.clear();
        clock.pending()
    }

    /// A fresh edit types, glows, shows ghosts and follows, and asks for frames only while it
    /// does: 4 s after the edit the panel wants no frame. With Reduce Motion it never animates.
    #[test]
    fn panel_goes_idle_after_an_edit() {
        let model = edited_model();
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut view = CodeView::new(true);
        let t0 = 10.0;
        let first = frame(&ctx, &mut view, &model, t0, false);
        assert!(first.is_some(), "a fresh change animates");
        let live = view.live.as_ref().expect("live change");
        assert!(live.ghosts && live.anim.is_some());
        let mut t = t0;
        let mut classes = Vec::new();
        while t < t0 + 4.0 {
            t += 1.0 / 30.0;
            if let Some((_, c)) = frame(&ctx, &mut view, &model, t, false) {
                classes.push(c);
            }
        }
        assert!(classes.contains(&Class::Afterglow), "{classes:?}");
        assert_eq!(frame(&ctx, &mut view, &model, t, false), None);
        assert!(view.live.is_none(), "ghosts dropped with the glow");
        assert!(view.spring.is_none());
        assert_eq!(frame(&ctx, &mut view, &model, t + 10.0, false), None);

        // Reduce Motion: instant, steady tint, no ghosts, no frames.
        let mut view = CodeView::new(true);
        assert_eq!(frame(&ctx, &mut view, &model, t0, true), None);
        assert!(view.live.is_none());
        assert_eq!(frame(&ctx, &mut view, &model, t0 + 0.1, true), None);

        // Diff mode keeps the ghost rows once the change settled.
        let mut view = CodeView::new(true);
        view.mode = CodeMode::Diff;
        for k in 0..200 {
            frame(&ctx, &mut view, &model, t0 + f64::from(k) / 30.0, false);
        }
        let rows = view.rev.as_ref().and_then(|r| r.ghost_rows.as_ref());
        assert_eq!(rows.map(Vec::len), Some(41));
        assert_eq!(view.last_rows.as_ref().map(|r| r.2), Some(true));
    }

    /// Scrolling pauses following (the toggle shows off) and keeps live ghosts until the hand
    /// has rested; the pause asks for one frame when it ends.
    #[test]
    fn scrolling_pauses_following() {
        let model = edited_model();
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut view = CodeView::new(true);
        frame(&ctx, &mut view, &model, 1.0, false);
        view.last_scroll_s = 4.0;
        frame(&ctx, &mut view, &model, 4.6, false);
        assert!(view.paused && view.spring.is_none());
        assert!(
            view.live.as_ref().is_some_and(|l| l.ghosts),
            "the glow is over, but the hand is near"
        );
        let wakes = view.wakes(4.6);
        assert!(
            wakes
                .iter()
                .any(|(d, c)| *c == Class::Afterglow && (*d - 1.4).abs() < 1e-6),
            "{wakes:?}"
        );
        frame(&ctx, &mut view, &model, 6.1, false);
        assert!(view.live.is_none(), "ghosts go once the hand rested 2 s");
        frame(&ctx, &mut view, &model, 7.1, false);
        assert!(!view.paused);
        assert!(view.wakes(7.1).is_empty());
    }

    /// A point inside the code body of [`frame`]'s layout.
    const IN_BODY: egui::Pos2 = pos2(300.0, 150.0);

    fn press(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn has_selection(ctx: &egui::Context) -> bool {
        ctx.plugin_opt::<LabelSelectionState>()
            .is_some_and(|p| p.lock().has_selection())
    }

    /// Runs frames at 30 fps from `from` until `to` seconds.
    fn run_until(ctx: &egui::Context, view: &mut CodeView, model: &Model, from: f64, to: f64) {
        let mut t = from;
        while t < to {
            t += 1.0 / 30.0;
            frame(ctx, view, model, t, false);
        }
    }

    /// A plain click in the code (egui leaves a collapsed selection behind) neither pauses
    /// following nor holds the live ghost rows, and the next change is still followed.
    #[test]
    fn a_click_does_not_pause_following() {
        let mut model = edited_model();
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut view = CodeView::new(true);
        frame(&ctx, &mut view, &model, 1.0, false);
        // A click while the change types out.
        let at = vec![egui::Event::PointerMoved(IN_BODY), press(IN_BODY, true)];
        frame_with(&ctx, &mut view, &model, 1.05, false, at);
        assert!(!view.paused && !view.selecting);
        frame_with(
            &ctx,
            &mut view,
            &model,
            1.1,
            false,
            vec![press(IN_BODY, false)],
        );
        assert!(!view.paused && !view.selecting);
        run_until(&ctx, &mut view, &model, 1.1, 6.0);
        assert!(view.live.is_none(), "the ghosts went with the glow");
        assert!(!view.paused && view.follow);
        assert!(view.wakes(6.1).is_empty());

        // A click on the settled code.
        frame_with(
            &ctx,
            &mut view,
            &model,
            6.1,
            false,
            vec![press(IN_BODY, true)],
        );
        frame_with(
            &ctx,
            &mut view,
            &model,
            6.2,
            false,
            vec![press(IN_BODY, false)],
        );
        frame(&ctx, &mut view, &model, 6.3, false);
        assert!(has_selection(&ctx), "egui keeps a collapsed selection");
        assert!(!view.paused && !view.selecting);
        assert!(view.wakes(6.3).is_empty());

        // The next change near the end of the file is followed there.
        let ev = |ts, kind| Event::new(ts, Origin::ClaudeCode, SessionKey::new("s"), kind);
        model.push(ev(
            3,
            EventKind::FileEdit {
                path: "src/a.rs".into(),
                edits: vec![TextEdit {
                    old: "let v38 = 38;\n".into(),
                    new: "let v38 = 3800;\n".into(),
                    replace_all: false,
                }],
                language: "rust".into(),
            },
        ));
        let before = view.last_offset;
        frame(&ctx, &mut view, &model, 6.4, false);
        assert!(view.live.is_some() && !view.paused);
        run_until(&ctx, &mut view, &model, 6.4, 7.0);
        assert!(view.last_offset > before + 100.0, "scrolled to the change");
    }

    /// Dragging out a selection pauses following and keeps the live ghost rows (without asking
    /// for frames) until the selection ends.
    #[test]
    fn a_selection_pauses_following() {
        let model = edited_model();
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut view = CodeView::new(true);
        frame(&ctx, &mut view, &model, 1.0, false);
        let at = vec![egui::Event::PointerMoved(IN_BODY), press(IN_BODY, true)];
        frame_with(&ctx, &mut view, &model, 1.1, false, at);
        let to = pos2(520.0, 190.0);
        let drag = vec![egui::Event::PointerMoved(to)];
        frame_with(&ctx, &mut view, &model, 1.15, false, drag);
        frame_with(&ctx, &mut view, &model, 1.2, false, vec![press(to, false)]);
        assert!(has_selection(&ctx));
        assert!(view.selecting && view.paused);
        run_until(&ctx, &mut view, &model, 1.2, 6.0);
        assert!(view.paused, "still selecting");
        assert!(
            view.live.as_ref().is_some_and(|l| l.ghosts),
            "ghost rows wait for the selection"
        );
        assert!(view.wakes(6.0).is_empty(), "no frames while it waits");
        // Escape drops the selection: following resumes and the ghosts go.
        let esc = vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];
        frame_with(&ctx, &mut view, &model, 6.05, false, esc);
        frame(&ctx, &mut view, &model, 6.1, false);
        assert!(!has_selection(&ctx));
        assert!(!view.paused && view.live.is_none());
    }

    /// The mouse wheel (through real input) pauses following; at the end of the file the live
    /// ghost rows then go without moving a single row on screen.
    #[test]
    fn wheel_pauses_and_ghosts_go_without_a_jump() {
        let model = edited_model();
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut view = CodeView::new(true);
        frame(&ctx, &mut view, &model, 1.0, false);
        let wheel = vec![
            egui::Event::PointerMoved(IN_BODY),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -5000.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        frame_with(&ctx, &mut view, &model, 1.1, false, wheel);
        assert!(view.paused && view.spring.is_none());
        assert!((view.last_scroll_s - 1.1).abs() < 1e-9);
        // Let the smooth scroll land at the end, glow still on.
        let mut t = 1.1;
        while t < 2.0 {
            t += 1.0 / 30.0;
            frame(&ctx, &mut view, &model, t, false);
        }
        let row_h = theme::CODE_ROW_H;
        let ghosts_on = view.last_rows.as_ref().is_some_and(|r| r.2);
        assert!(ghosts_on && view.live.as_ref().is_some_and(|l| l.ghosts));
        // Last line (index 38) sits two ghost rows further down while they show.
        let before = 40.0 * row_h - view.last_offset;
        assert!(view.last_offset > 0.0);
        run_until(&ctx, &mut view, &model, t, t + 4.0);
        assert!(view.live.is_none(), "the ghosts went once the hand rested");
        let after = 38.0 * row_h - view.last_offset;
        assert!(
            (before - after).abs() < 0.5,
            "the last line moved from {before} to {after}"
        );
        assert!(view.pad_rows > 0, "blank rows hold the view");
        // Scrolling up again needs no blank rows.
        let up = vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 400.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        }];
        frame_with(&ctx, &mut view, &model, t + 4.1, false, up);
        run_until(&ctx, &mut view, &model, t + 4.1, t + 5.0);
        assert_eq!(view.pad_rows, 0);
    }

    fn file_with_diff(diff: Vec<DiffLine>) -> FileState {
        FileState {
            path: "a.rs".into(),
            content: String::new(),
            content_complete: true,
            language: "rust".into(),
            last_change_ms: 0,
            last_change_seq: 1,
            revision: 1,
            writes: 1,
            edits: 0,
            added: 0,
            removed: 0,
            last_diff: diff,
            changed_lines: None,
            preview_root: None,
            total_added: 0,
            total_removed: 0,
        }
    }

    #[test]
    fn markers_from_diff() {
        let d = |kind, line_no| DiffLine {
            kind,
            line_no,
            text: String::new(),
        };
        let f = file_with_diff(vec![
            d(DiffKind::Context, 4),
            d(DiffKind::Removed, 5),
            d(DiffKind::Removed, 6),
            d(DiffKind::Added, 5),
            d(DiffKind::Context, 6),
            d(DiffKind::Removed, 8),
        ]);
        let m = gutter_markers(&f);
        assert_eq!(m.get(&5), Some(&Marker::Added));
        assert_eq!(m.get(&7), Some(&Marker::RemovedAbove));
        assert_eq!(m.get(&4), None);
    }

    #[test]
    fn helpers() {
        assert_eq!(file_name("src/a/b.rs"), "b.rs");
        assert_eq!(file_name(r"C:\x\y.ts"), "y.ts");
        assert_eq!(file_name("dir/"), "dir");
        assert_eq!(parent_dir("src/a/b.rs"), "src/a");
        assert_eq!(parent_dir("b.rs"), "");
        assert_eq!(shorten_path("abcdef", 4), "…def");
        assert_eq!(shorten_path("abc", 4), "abc");
        assert_eq!(floor_char_boundary("hé", 2), 1);
        let c = "a\nbb\nccc";
        let idx = LineIndex::build(c, "text", 1);
        assert_eq!(line_of_byte(&idx, c, 0), 0);
        assert_eq!(line_of_byte(&idx, c, 3), 1);
        assert_eq!(line_of_byte(&idx, c, 7), 2);
    }
}
