//! Code panel: tabs of recently changed files, the focused file with line numbers, syntax colours,
//! a diff gutter and the typing animation.

use std::collections::{HashMap, HashSet};

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, CornerRadius, FontId, Rect, Sense, Stroke, Vec2, pos2, vec2};
use glassbox_core::model::{DiffKind, FileState, Model};

use crate::actions::UiAction;
use crate::hlcache::{LineIndex, MAX_HIGHLIGHT_LINE_BYTES};
use crate::motion::{Class, FrameCtx};
use crate::theme;
use crate::typing::TypingAnim;

/// Number of file tabs.
pub const MAX_TABS: usize = 8;
/// Longest line prefix rendered per row (bytes); the rest is elided.
const MAX_RENDER_LINE_BYTES: usize = 2000;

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

/// State of the code panel.
pub struct CodeView {
    /// Tab the user picked (used when `follow` is off).
    pub selected: Option<String>,
    /// Follow the most recently changed file.
    pub follow: bool,
    indexes: HashMap<String, LineIndex>,
    markers: Option<(String, u64, HashMap<usize, Marker>)>,
    anim: Option<TypingAnim>,
    /// Highest `last_change_seq` already shown (only newer changes animate).
    seen_seq: u64,
    shown: Option<(String, u64)>,
    scroll_to_line: Option<usize>,
    last_offset: f32,
}

impl CodeView {
    /// New view; `follow` comes from settings.
    pub fn new(follow: bool) -> CodeView {
        CodeView {
            selected: None,
            follow,
            indexes: HashMap::new(),
            markers: None,
            anim: None,
            seen_seq: 0,
            shown: None,
            scroll_to_line: None,
            last_offset: 0.0,
        }
    }

    /// Forgets everything (after a reset).
    pub fn reset(&mut self) {
        let follow = self.follow;
        *self = CodeView::new(follow);
    }

    /// Focuses `path` (from the files panel); turns following off.
    pub fn focus(&mut self, path: &str) {
        self.selected = Some(path.to_string());
        self.follow = false;
        self.anim = None;
    }

    /// True while the typing animation runs (it asks the frame clock for frames).
    pub fn animating(&self) -> bool {
        self.anim.is_some()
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

    /// Draws the panel: file tabs and the focused file into `content`, the follow toggle and the
    /// file's path into the slot's title `bar`. `replaying` (and Reduce Motion) disables the
    /// typing animation, which otherwise asks the frame clock for up to 60 fps. A follow change
    /// is reported as [`UiAction::FollowChanged`] (so the app can persist it).
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        content: Rect,
        bar: Rect,
        model: &Model,
        replaying: bool,
        fx: &mut FrameCtx,
    ) {
        if let Some(f) = self.draw(ui, content, bar, model, replaying || fx.reduce_motion) {
            fx.actions.push(UiAction::FollowChanged(f));
        }
        if self.animating() {
            fx.clock.want_in(std::time::Duration::ZERO, Class::Typing);
        }
    }

    /// [`CodeView::ui`] without the frame context; `still` disables the typing animation. Returns
    /// the new follow state when the user changed it.
    fn draw(
        &mut self,
        ui: &mut egui::Ui,
        content: Rect,
        bar: Rect,
        model: &Model,
        still: bool,
    ) -> Option<bool> {
        let painter = ui.painter_at(content);
        let mut follow_changed = None;

        // Follow toggle, right of the title row.
        let mut right = bar.max.x;
        if bar.width() > 80.0 {
            let label = if bar.width() > 260.0 { "Follow" } else { "" };
            let tip = "Follow the most recently changed file";
            let r = toolbar_toggle(ui, bar, right, theme::icon::EYE, label, self.follow, tip);
            if r.clicked() {
                self.follow = !self.follow;
                if self.follow {
                    self.selected = None;
                }
                follow_changed = Some(self.follow);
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
            self.anim = None;
            return follow_changed;
        }

        // Path of the shown file, dimmed, in the remaining title space.
        if let Some(f) = self.shown_file(model) {
            let dir = parent_dir(&f.path);
            if !dir.is_empty() {
                crate::chrome::bar_meta(ui, bar, right, &shorten_path(dir, 48), theme::FAINT);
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
                    if selected { theme::TEXT } else { theme::DIM },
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
                    theme::TEXT,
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
            self.anim = None;
            return follow_changed;
        };
        painter.line_segment(
            [
                pos2(body.min.x + 1.0, body.min.y),
                pos2(body.max.x - 1.0, body.min.y),
            ],
            Stroke::new(1.0, theme::BORDER),
        );
        self.update_caches(ui, model, file, still);
        self.draw_body(ui, body.shrink2(vec2(0.0, 2.0)), file);
        follow_changed
    }

    fn update_caches(&mut self, ui: &egui::Ui, model: &Model, file: &FileState, replaying: bool) {
        let now_s = ui.input(|i| i.time);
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

        let key = (file.path.clone(), file.revision);
        if self.shown.as_ref() != Some(&key) {
            let fresh = file.last_change_seq > self.seen_seq;
            self.seen_seq = self.seen_seq.max(file.last_change_seq);
            self.anim = if fresh && !replaying {
                TypingAnim::start(
                    &file.path,
                    file.revision,
                    &file.content,
                    file.changed_lines,
                    now_s,
                )
            } else {
                None
            };
            self.scroll_to_line = file.changed_lines.map(|(a, _)| a.saturating_sub(1));
            self.shown = Some(key);
        }
        if replaying {
            self.anim = None;
        }
        if let Some(a) = &self.anim
            && (a.path != file.path || a.revision != file.revision || a.finished(now_s))
        {
            self.anim = None;
        }
        let stale = self
            .markers
            .as_ref()
            .is_none_or(|(p, r, _)| *p != file.path || *r != file.revision);
        if stale {
            self.markers = Some((file.path.clone(), file.revision, gutter_markers(file)));
        }
    }

    fn draw_body(&mut self, ui: &mut egui::Ui, body: Rect, file: &FileState) {
        let Some(idx) = self.indexes.get(&file.path) else {
            return;
        };
        let content = file.content.as_str();
        let now_s = ui.input(|i| i.time);
        let head = self.anim.as_ref().and_then(|a| a.head_byte(content, now_s));
        let font = theme::mono();
        let n_lines = idx.line_count();
        let digits = n_lines.to_string().len().max(3);
        let char_w = 7.6_f32;
        #[allow(clippy::cast_precision_loss)]
        let gutter_w = digits as f32 * char_w + 16.0;

        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body.shrink2(vec2(2.0, 1.0))));
        child.set_clip_rect(body.intersect(ui.clip_rect()));
        child.spacing_mut().item_spacing = Vec2::ZERO;
        let row_h = child
            .text_style_height(&egui::TextStyle::Monospace)
            .max(13.0)
            + 2.0;
        let view_h = body.height();

        // Skip the animation when the user scrolls.
        let user_scrolled = child.rect_contains_pointer(body)
            && child.input(|i| {
                i.smooth_scroll_delta != Vec2::ZERO
                    || (i.pointer.primary_down() && i.pointer.is_moving())
            });
        if user_scrolled {
            self.anim = None;
            self.scroll_to_line = None;
        }

        // Auto-scroll: to the change on a new revision, then follow the reveal head.
        let mut target = None;
        if let Some(line) = self.scroll_to_line.take() {
            #[allow(clippy::cast_precision_loss)]
            let y = line as f32 * row_h;
            target = Some((y - view_h * 0.3).max(0.0));
        }
        let head_line = head.map(|h| line_of_byte(idx, content, h));
        if let Some(hl) = head_line {
            #[allow(clippy::cast_precision_loss)]
            let y = hl as f32 * row_h;
            let top = target.unwrap_or(self.last_offset);
            if y < top || y + row_h > top + view_h - row_h {
                target = Some((y - view_h * 0.6).max(0.0));
            }
        }

        let markers = self.markers.as_ref().map(|(_, _, m)| m);
        let anim = self.anim.clone();
        let blink_on = (now_s * 2.0).rem_euclid(2.0) < 1.3;

        let mut area = egui::ScrollArea::both()
            .id_salt("code_scroll")
            .auto_shrink([false, false]);
        if let Some(t) = target {
            area = area.vertical_scroll_offset(t);
        }
        let out = area.show_rows(&mut child, row_h, n_lines, |ui, range| {
            let min_w = ui.available_width();
            for i in range {
                let (ls, le) = idx.line_range(content, i);
                let full = content.get(ls..le).unwrap_or("");
                let visible_len = match (&anim, head) {
                    (Some(a), Some(h)) => a.visible_prefix(h, ls, le),
                    _ => None,
                };
                let (shown, cursor_here) = match visible_len {
                    None => (full, false),
                    Some(k) => {
                        let k = floor_char_boundary(full, k.min(full.len()));
                        (&full[..k], head.is_some_and(|h| h >= ls && h <= le))
                    }
                };
                let job = line_job(idx, content, i, shown, full.len(), &font);
                let galley = ui.painter().layout_job(job);
                let w = (gutter_w + galley.size().x + 24.0).max(min_w);
                let (row, _) = ui.allocate_exact_size(vec2(w, row_h), Sense::hover());
                if !ui.is_rect_visible(row) {
                    continue;
                }
                let p = ui.painter();
                let marker = markers.and_then(|m| m.get(&(i + 1)));
                if marker == Some(&Marker::Added) {
                    p.rect_filled(row, CornerRadius::ZERO, theme::OK.gamma_multiply(0.09));
                }
                p.text(
                    pos2(row.min.x + gutter_w - 12.0, row.center().y),
                    egui::Align2::RIGHT_CENTER,
                    (i + 1).to_string(),
                    font.clone(),
                    if marker.is_some() {
                        theme::DIM
                    } else {
                        theme::FAINT_DECOR.gamma_multiply(0.8)
                    },
                );
                match marker {
                    Some(Marker::Added) => {
                        let r = Rect::from_min_size(
                            pos2(row.min.x + gutter_w - 7.0, row.min.y),
                            vec2(3.0, row_h),
                        );
                        p.rect_filled(r, CornerRadius::ZERO, theme::OK);
                    }
                    Some(Marker::RemovedAbove) => {
                        let x = row.min.x + gutter_w - 8.0;
                        p.line_segment(
                            [pos2(x, row.min.y), pos2(x + 6.0, row.min.y)],
                            Stroke::new(2.0, theme::ERR),
                        );
                    }
                    None => {}
                }
                let text_pos = pos2(row.min.x + gutter_w, row.center().y - galley.size().y / 2.0);
                let gw = galley.size().x;
                p.galley(text_pos, galley, theme::TEXT);
                if cursor_here && blink_on {
                    let c = Rect::from_min_size(
                        pos2(text_pos.x + gw + 1.0, row.min.y + 1.0),
                        vec2(7.0, row_h - 2.0),
                    );
                    p.rect_filled(c, CornerRadius::same(1), theme::ACCENT);
                }
            }
        });
        self.last_offset = out.state.clamped_offset().y;

        if !file.content_complete && body.width() > 220.0 {
            let painter = ui.painter_at(body);
            let text = format!("{}  partial: edited snippets only", theme::icon::WARNING);
            let w = theme::pill_width(&painter, &text, false);
            theme::pill(
                &painter,
                pos2(body.max.x - 10.0 - w, body.min.y + 16.0),
                &text,
                theme::WARN,
                Color32::from_rgba_unmultiplied(0x3a, 0x2e, 0x12, 235),
                None,
            );
        }
    }
}

/// Builds the coloured layout job for line `i`, showing only `shown` (a prefix of the line).
fn line_job(
    idx: &LineIndex,
    content: &str,
    i: usize,
    shown: &str,
    full_len: usize,
    font: &FontId,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let cut = floor_char_boundary(shown, shown.len().min(MAX_RENDER_LINE_BYTES));
    let text = &shown[..cut];
    let fmt = |c: Color32| TextFormat {
        font_id: font.clone(),
        color: c,
        ..Default::default()
    };
    if full_len <= MAX_HIGHLIGHT_LINE_BYTES && !text.is_empty() {
        for s in idx.spans(content, i) {
            if s.start >= text.len() {
                break;
            }
            let end = s.end.min(text.len());
            if let Some(piece) = text.get(s.start..end) {
                job.append(piece, 0.0, fmt(theme::token_color(s.kind)));
            }
        }
    } else {
        job.append(text, 0.0, fmt(theme::TEXT));
    }
    if cut < shown.len() {
        job.append(" …", 0.0, fmt(theme::DIM));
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
        .layout_no_wrap(text, theme::small(), theme::TEXT);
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
        (theme::ACCENT.gamma_multiply(0.18), theme::ACCENT)
    } else if resp.hovered() {
        (theme::SURFACE_3, theme::TEXT)
    } else {
        (theme::SURFACE_2, theme::DIM)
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
    use glassbox_core::model::DiffLine;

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
