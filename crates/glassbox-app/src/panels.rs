//! Smaller panels: terminal, files (with last diff) and the timeline.

use egui::{Color32, CornerRadius, FontId, Rect, Sense, pos2, vec2};
use glassbox_core::event::SessionKey;
use glassbox_core::model::{DiffKind, Model, TerminalEntry};
use glassbox_core::normalize::truncate_chars;

use crate::actions::UiAction;
use crate::code_panel::file_name;
use crate::motion::{self, Class, FrameCtx};
use crate::theme;

/// Terminal entries rendered (newest).
pub const MAX_TERMINAL_RENDER: usize = 40;
/// Output lines rendered per stream (tail).
pub const MAX_OUTPUT_LINES: usize = 120;
/// Files listed in the files panel.
pub const MAX_FILES_RENDER: usize = 100;

/// Returns the last `max` lines of `s` and how many were hidden.
pub fn tail_lines(s: &str, max: usize) -> (&str, usize) {
    let total = s.lines().count();
    if total <= max {
        return (s, 0);
    }
    let skip = total - max;
    let mut seen = 0usize;
    for (i, b) in s.bytes().enumerate() {
        if b == b'\n' {
            seen += 1;
            if seen == skip {
                return (&s[i + 1..], skip);
            }
        }
    }
    (s, 0)
}

fn mono(text: impl Into<String>, color: Color32) -> egui::RichText {
    egui::RichText::new(text)
        .monospace()
        .size(theme::FONT_MONO - 0.5)
        .color(color)
}

/// Draws the terminal panel into `content`; counts go into the slot's title `bar`. Nothing in
/// it animates yet, so it does not use the frame context.
pub fn terminal_ui(
    ui: &mut egui::Ui,
    content: Rect,
    bar: Rect,
    model: &Model,
    filter: Option<&SessionKey>,
    _fx: &mut FrameCtx,
) {
    let painter = ui.painter_at(content);
    let entries: Vec<&TerminalEntry> = model
        .terminal()
        .iter()
        .filter(|t| filter.is_none_or(|f| *f == t.session))
        .collect();
    if entries.is_empty() {
        theme::empty_state(
            &painter,
            content,
            theme::icon::TERMINAL_WINDOW,
            "No shell commands yet",
            "Commands Claude runs appear here with their output.",
        );
        return;
    }
    let n = entries.len();
    let meta = if n == 1 {
        "1 command".to_owned()
    } else {
        format!("{n} commands")
    };
    crate::chrome::bar_meta(ui, bar, bar.max.x, &meta, theme::FAINT);

    // Console well.
    let well = content.shrink2(vec2(1.0, 0.0));
    painter.rect_filled(
        Rect::from_min_max(well.min, well.max - vec2(0.0, 1.0)),
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: theme::ROUNDING - 1,
            se: theme::ROUNDING - 1,
        },
        Color32::from_rgb(0x0f, 0x12, 0x16),
    );
    let mut child =
        ui.new_child(egui::UiBuilder::new().max_rect(content.shrink2(vec2(theme::PAD, 6.0))));
    child.set_clip_rect(content.shrink(1.0).intersect(ui.clip_rect()));
    egui::ScrollArea::vertical()
        .id_salt("terminal_scroll")
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let skip = entries.len().saturating_sub(MAX_TERMINAL_RENDER);
            if skip > 0 {
                ui.label(
                    egui::RichText::new(format!("{skip} earlier commands not shown"))
                        .size(theme::FONT_CAPTION)
                        .color(theme::FAINT),
                );
            }
            for t in entries.iter().skip(skip) {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(mono("$", theme::OK));
                    ui.label(mono(truncate_chars(&t.command, 2000), theme::TEXT));
                    let (text, c) = match (t.exit_code, t.ended_ms) {
                        (Some(0), _) => (format!("{} exit 0", theme::icon::CHECK), theme::OK),
                        (Some(code), _) => (format!("{} exit {code}", theme::icon::X), theme::ERR),
                        (None, None) => ("running…".to_owned(), theme::ACCENT),
                        (None, Some(_)) => (String::new(), theme::DIM),
                    };
                    if !text.is_empty() {
                        ui.label(egui::RichText::new(text).size(theme::FONT_CAPTION).color(c));
                    }
                    if t.interrupted {
                        ui.label(
                            egui::RichText::new("interrupted")
                                .size(theme::FONT_CAPTION)
                                .color(theme::WARN),
                        );
                    }
                });
                if let Some(d) = &t.description {
                    ui.label(
                        egui::RichText::new(truncate_chars(d, 200))
                            .size(theme::FONT_CAPTION)
                            .italics()
                            .color(theme::FAINT),
                    );
                }
                for (text, color) in [(&t.stdout, theme::DIM), (&t.stderr, theme::ERR)] {
                    if text.trim().is_empty() {
                        continue;
                    }
                    let (tail, hidden) = tail_lines(text, MAX_OUTPUT_LINES);
                    if hidden > 0 {
                        ui.label(
                            egui::RichText::new(format!("{hidden} lines above not shown"))
                                .size(theme::FONT_CAPTION)
                                .color(theme::FAINT),
                        );
                    }
                    ui.add(
                        egui::Label::new(mono(truncate_chars(tail.trim_end(), 20_000), color))
                            .wrap(),
                    );
                }
                ui.add_space(6.0);
            }
        });
}

/// Draws the files panel into `content`; a path the user clicks is focused in the code panel
/// (through [`UiAction::FocusFile`]).
pub fn files_ui(
    ui: &mut egui::Ui,
    content: Rect,
    bar: Rect,
    model: &Model,
    selected: Option<&str>,
    fx: &mut FrameCtx,
) {
    let now_ms = fx.now_ms;
    let painter = ui.painter_at(content);
    let files = model.files_by_recency();
    if files.is_empty() {
        theme::empty_state(
            &painter,
            content,
            theme::icon::FOLDER_OPEN,
            "No files touched yet",
            "Every file Claude writes or edits is listed here with its last diff.",
        );
        return;
    }
    let meta = if files.len() == 1 {
        "1 file".to_owned()
    } else {
        format!("{} files", files.len())
    };
    crate::chrome::bar_meta(ui, bar, bar.max.x, &meta, theme::FAINT);

    // Folder shown per row, relative to the folder all files share.
    let common = common_dir(files.iter().map(|f| f.path.as_str()));
    let list_h = (content.height() * 0.45).clamp(60.0_f32.min(content.height()), 400.0);
    let list_rect = Rect::from_min_size(content.min, vec2(content.width(), list_h));
    let diff_rect = Rect::from_min_max(pos2(content.min.x, list_rect.max.y), content.max);

    let mut child = ui
        .new_child(egui::UiBuilder::new().max_rect(list_rect.shrink2(vec2(theme::PAD - 4.0, 6.0))));
    child.set_clip_rect(list_rect.intersect(ui.clip_rect()));
    egui::ScrollArea::vertical()
        .id_salt("files_scroll")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for f in files.iter().take(MAX_FILES_RENDER) {
                let (r, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
                let name = file_name(&f.path);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                if !ui.is_rect_visible(r) {
                    continue;
                }
                let p = ui.painter_at(r);
                let is_sel = selected == Some(f.path.as_str());
                if is_sel || resp.hovered() {
                    p.rect_filled(
                        r,
                        CornerRadius::same(6),
                        if is_sel {
                            theme::SURFACE_3
                        } else {
                            theme::SURFACE_2
                        },
                    );
                }
                let heat = theme::heat_color(now_ms.saturating_sub(f.last_change_ms));
                p.circle_filled(pos2(r.min.x + 9.0, r.center().y), 3.5, heat);
                let rg = p.text(
                    r.right_center() - vec2(6.0, 0.0),
                    egui::Align2::RIGHT_CENTER,
                    format!("−{}", f.removed),
                    FontId::monospace(theme::FONT_CAPTION),
                    theme::ERR.gamma_multiply(0.85),
                );
                let ag = p.text(
                    pos2(rg.min.x - 6.0, r.center().y),
                    egui::Align2::RIGHT_CENTER,
                    format!("+{}", f.added),
                    FontId::monospace(theme::FONT_CAPTION),
                    theme::OK.gamma_multiply(0.85),
                );
                let clip = Rect::from_min_max(r.min, pos2(ag.min.x - 8.0, r.max.y));
                let cp = p.with_clip_rect(clip);
                let ng = cp.text(
                    pos2(r.min.x + 20.0, r.center().y),
                    egui::Align2::LEFT_CENTER,
                    name,
                    theme::body(),
                    theme::TEXT,
                );
                let dir = crate::code_panel::parent_dir(&f.path)
                    .get(common.len()..)
                    .unwrap_or("")
                    .trim_start_matches(['/', '\\']);
                if !dir.is_empty() {
                    cp.text(
                        pos2(ng.max.x + 8.0, r.center().y),
                        egui::Align2::LEFT_CENTER,
                        crate::code_panel::shorten_path(dir, 60),
                        theme::caption(),
                        theme::FAINT,
                    );
                }
                if resp.on_hover_text(&f.path).clicked() {
                    fx.actions.push(UiAction::FocusFile(f.path.clone()));
                }
            }
        });

    // Last diff of the selected (or newest) file.
    let file = selected
        .and_then(|s| model.files().get(s))
        .or_else(|| files.first().copied());
    if diff_rect.height() < 30.0 {
        return;
    }
    painter.line_segment(
        [
            pos2(diff_rect.min.x + 1.0, diff_rect.min.y),
            pos2(diff_rect.max.x - 1.0, diff_rect.min.y),
        ],
        egui::Stroke::new(1.0, theme::BORDER),
    );
    if let Some(f) = file {
        let mut child =
            ui.new_child(egui::UiBuilder::new().max_rect(diff_rect.shrink2(vec2(theme::PAD, 6.0))));
        child.set_clip_rect(diff_rect.shrink(1.0).intersect(ui.clip_rect()));
        child.label(
            egui::RichText::new(format!(
                "{}  Last change · {}",
                theme::icon::GIT_DIFF,
                file_name(&f.path)
            ))
            .size(theme::FONT_CAPTION)
            .color(theme::DIM),
        );
        egui::ScrollArea::both()
            .id_salt("diff_scroll")
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if f.last_diff.is_empty() {
                    ui.label(
                        egui::RichText::new("No diff recorded")
                            .size(theme::FONT_CAPTION)
                            .color(theme::FAINT),
                    );
                }
                for d in f.last_diff.iter().take(2000) {
                    let (sign, color) = match d.kind {
                        DiffKind::Added => ("+", theme::OK),
                        DiffKind::Removed => ("−", theme::ERR),
                        DiffKind::Context => (" ", theme::FAINT),
                    };
                    let line = format!("{sign}{:>5} {}", d.line_no, truncate_chars(&d.text, 400));
                    ui.label(mono(line, color));
                }
            });
    }
}

/// Longest directory prefix shared by all `paths` (ends at a separator boundary).
pub fn common_dir<'a>(paths: impl Iterator<Item = &'a str>) -> &'a str {
    let mut common: Option<&str> = None;
    for p in paths {
        let dir = crate::code_panel::parent_dir(p);
        common = Some(match common {
            None => dir,
            Some(c) => {
                let mut end = 0;
                for ((i, a), b) in c.char_indices().zip(dir.chars()) {
                    if a != b {
                        break;
                    }
                    end = i + a.len_utf8();
                }
                let shared = &c[..end];
                let boundary = |longer: &str| {
                    longer.len() == shared.len() || longer[shared.len()..].starts_with(['/', '\\'])
                };
                if boundary(c) && boundary(dir) {
                    shared
                } else {
                    shared.rfind(['/', '\\']).map_or("", |i| &shared[..i])
                }
            }
        });
    }
    common.unwrap_or("")
}

/// Timeline state: live, or replaying up to a sequence number.
#[derive(Default)]
pub struct Timeline {
    /// `Some(seq)` while replaying.
    pub replay_seq: Option<u64>,
    /// Replay playback running.
    pub playing: bool,
    /// Playback speed (1 or 4).
    pub speed: u32,
    /// Replay clock (event time, ms).
    clock_ms: f64,
}

impl Timeline {
    /// Leaves replay mode.
    pub fn go_live(&mut self) {
        self.replay_seq = None;
        self.playing = false;
    }

    /// Advances playback by `dt_s` seconds of wall time. Idle gaps longer than 1.5 s are skipped.
    pub fn advance(&mut self, model: &Model, dt_s: f64) {
        let Some(seq) = self.replay_seq else { return };
        if !self.playing {
            return;
        }
        let events = model.events();
        let Some(next) = events.iter().find(|e| e.seq > seq) else {
            self.go_live();
            return;
        };
        #[allow(clippy::cast_precision_loss)]
        let next_ts = next.ts_ms as f64;
        if next_ts - self.clock_ms > 1500.0 {
            self.clock_ms = next_ts - 1500.0;
        }
        self.clock_ms += dt_s * 1000.0 * f64::from(self.speed.max(1));
        let mut new_seq = seq;
        for e in events.iter().filter(|e| e.seq > seq) {
            #[allow(clippy::cast_precision_loss)]
            if e.ts_ms as f64 <= self.clock_ms {
                new_seq = e.seq;
            } else {
                break;
            }
        }
        if new_seq >= model.last_seq() {
            self.go_live();
        } else {
            self.replay_seq = Some(new_seq);
        }
    }

    /// Enters replay mode at `seq` (paused unless already playing).
    pub(crate) fn start_replay(&mut self, model: &Model, seq: u64) {
        self.replay_seq = Some(seq);
        let ts = model
            .events()
            .iter()
            .rev()
            .find(|e| e.seq <= seq)
            .map_or(0, |e| e.ts_ms);
        #[allow(clippy::cast_precision_loss)]
        {
            self.clock_ms = ts as f64;
        }
        if self.speed == 0 {
            self.speed = 1;
        }
    }

    /// Draws the timeline strip: live toggle, play/pause, speed, and a time-based scrubber whose
    /// track is the activity histogram of everything recorded. Playback and the live pulse ask
    /// the frame clock for their frames.
    pub fn ui(&mut self, ui: &mut egui::Ui, rect: Rect, model: &Model, fx: &mut FrameCtx) {
        let painter = ui.painter_at(rect);
        theme::card(&painter, rect, fx.opacity);
        if self.speed == 0 {
            self.speed = 1;
        }
        let inner = rect.shrink2(vec2(theme::PAD - 2.0, 0.0));
        if self.playing {
            fx.clock
                .want_in(std::time::Duration::ZERO, Class::Afterglow);
        }
        if inner.width() < 40.0 || inner.height() < 16.0 {
            return;
        }
        let cy = rect.center().y;
        let live = self.replay_seq.is_none();
        let (first, last) = (model.first_seq(), model.last_seq());
        let has_events = last > first;
        let narrow = inner.width() < 420.0;

        let mut x = inner.min.x;
        // Live toggle.
        {
            let text = "Live";
            let w = theme::pill_width(&painter, text, true);
            let r = Rect::from_min_size(pos2(x, cy - 10.0), vec2(w, 20.0));
            let resp = ui.interact(r, ui.scope_id().with("tl_live"), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, live, "Live"));
            let resp = resp.on_hover_text("Follow live events");
            let (fg, bg, dot) = if live {
                (theme::OK, theme::OK.gamma_multiply(0.14), theme::OK)
            } else if resp.hovered() {
                (theme::TEXT, theme::SURFACE_3, theme::FAINT_DECOR)
            } else {
                (theme::DIM, theme::SURFACE_2, theme::FAINT_DECOR)
            };
            theme::pill(&painter, pos2(x, cy), text, fg, bg, Some(dot));
            // Soft pulse ring after the newest event arrived: a few cycles, then steady. Reduce
            // Motion shows a still ring for as long as the pulse would run.
            let age = fx
                .last_event_at
                .map(|t| fx.clock.now().saturating_duration_since(t));
            if live
                && has_events
                && let Some(age) = age
            {
                let center = pos2(r.min.x + 11.0, cy);
                if fx.reduce_motion {
                    if age < motion::PULSE_TOTAL {
                        painter.circle_stroke(
                            center,
                            6.0,
                            egui::Stroke::new(1.0, theme::OK.gamma_multiply(0.45)),
                        );
                        fx.clock
                            .want_in(motion::PULSE_TOTAL - age, Class::Indicator);
                    }
                } else if let Some(phase) = motion::pulse_phase(age) {
                    painter.circle_stroke(
                        center,
                        3.5 + phase * 5.0,
                        egui::Stroke::new(1.0, theme::OK.gamma_multiply(0.6 * (1.0 - phase))),
                    );
                    fx.clock
                        .want_in(std::time::Duration::ZERO, Class::Indicator);
                }
            }
            if resp.clicked() {
                self.go_live();
            }
            x = r.max.x + 6.0;
        }
        // Play / pause.
        {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(
                pos2(x, cy - theme::CONTROL_H / 2.0),
                vec2(theme::CONTROL_H + 2.0, theme::CONTROL_H),
            )));
            let (glyph, tip) = if self.playing {
                (theme::icon::PAUSE, "Pause replay")
            } else {
                (theme::icon::PLAY, "Replay from the playhead")
            };
            if theme::icon_button(&mut child, glyph, self.playing, has_events, tip).clicked() {
                if self.replay_seq.is_none() {
                    self.start_replay(model, first);
                }
                self.playing = !self.playing;
                if self.playing {
                    fx.clock
                        .want_in(std::time::Duration::ZERO, Class::Afterglow);
                }
            }
            x += theme::CONTROL_H + 4.0;
        }
        // Speed.
        if !narrow {
            let text = format!("{}×", self.speed);
            let w = theme::pill_width(&painter, &text, false);
            let r = Rect::from_min_size(pos2(x, cy - 10.0), vec2(w, 20.0));
            let resp = ui.interact(r, ui.scope_id().with("tl_speed"), Sense::click());
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Replay speed")
            });
            let resp = resp.on_hover_text("Replay speed");
            let bg = if resp.hovered() {
                theme::SURFACE_3
            } else {
                theme::SURFACE_2
            };
            theme::pill(&painter, pos2(x, cy), &text, theme::DIM, bg, None);
            if resp.clicked() {
                self.speed = if self.speed == 1 { 4 } else { 1 };
            }
            x = r.max.x + 10.0;
        }

        // Right label: position relative to now.
        let events = model.events();
        let (t0, t1) = match (events.front(), events.back()) {
            (Some(a), Some(b)) => (a.ts_ms, b.ts_ms.max(a.ts_ms + 1)),
            _ => (0, 1),
        };
        let head_ts = match self.replay_seq {
            Some(seq) => events
                .iter()
                .rev()
                .find(|e| e.seq <= seq)
                .map_or(t0, |e| e.ts_ms),
            None => t1,
        };
        let mut right = inner.max.x;
        if !narrow {
            let label = if live {
                if has_events {
                    format!("{} events", model.events().len())
                } else {
                    String::new()
                }
            } else {
                format!(
                    "−{}",
                    crate::activity::format_duration(t1.saturating_sub(head_ts))
                )
            };
            if !label.is_empty() {
                let g = painter.text(
                    pos2(right, cy),
                    egui::Align2::RIGHT_CENTER,
                    label,
                    theme::caption(),
                    if live { theme::FAINT } else { theme::WARN },
                );
                right = g.min.x - 10.0;
            }
        }

        // Scrubber.
        let track = Rect::from_min_max(pos2(x + 4.0, cy - 11.0), pos2(right - 4.0, cy + 11.0));
        if track.width() < 30.0 {
            return;
        }
        painter.rect_filled(track, CornerRadius::same(5), theme::SURFACE_2);
        if !has_events {
            painter.text(
                track.left_center() + vec2(10.0, 0.0),
                egui::Align2::LEFT_CENTER,
                "Waiting for events",
                theme::caption(),
                theme::FAINT,
            );
            return;
        }
        #[allow(clippy::cast_precision_loss)]
        let span = (t1 - t0) as f32;
        let to_x = |ts: u64| {
            #[allow(clippy::cast_precision_loss)]
            let f = ts.saturating_sub(t0) as f32 / span;
            track.min.x + f.clamp(0.0, 1.0) * track.width()
        };
        // Histogram.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let buckets = ((track.width() / 3.0) as usize).clamp(8, 600);
        let mut hist = vec![0u32; buckets];
        for e in events {
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss
            )]
            let b = ((e.ts_ms.saturating_sub(t0) as f32 / span) * (buckets as f32 - 1.0)) as usize;
            hist[b.min(buckets - 1)] += 1;
        }
        let max = hist.iter().copied().max().unwrap_or(1).max(1);
        #[allow(clippy::cast_precision_loss)]
        let bw = track.width() / buckets as f32;
        let head_x = to_x(head_ts);
        for (i, v) in hist.iter().enumerate() {
            if *v == 0 {
                continue;
            }
            #[allow(clippy::cast_precision_loss)]
            let h = ((*v as f32 / max as f32).sqrt() * (track.height() - 6.0)).max(2.0);
            #[allow(clippy::cast_precision_loss)]
            let bx = track.min.x + i as f32 * bw;
            let r = Rect::from_min_max(
                pos2(bx + 0.5, track.max.y - 3.0 - h),
                pos2((bx + bw - 0.5).max(bx + 1.0), track.max.y - 3.0),
            );
            let c = if bx <= head_x {
                theme::ACCENT.gamma_multiply(0.75)
            } else {
                theme::FAINT_DECOR.gamma_multiply(0.5)
            };
            painter.rect_filled(r, CornerRadius::same(1), c);
        }
        // Playhead.
        painter.line_segment(
            [
                pos2(head_x, track.min.y - 2.0),
                pos2(head_x, track.max.y + 2.0),
            ],
            egui::Stroke::new(2.0, if live { theme::OK } else { theme::WARN }),
        );
        painter.circle_filled(
            pos2(head_x, track.min.y - 2.0),
            3.0,
            if live { theme::OK } else { theme::WARN },
        );

        let resp = ui.interact(
            track,
            ui.scope_id().with("tl_scrub"),
            Sense::click_and_drag(),
        );
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, "Timeline"));
        let resp =
            resp.on_hover_text("Drag to replay history; release at the right end to go live");
        if (resp.dragged() || resp.clicked())
            && let Some(p) = resp.interact_pointer_pos()
        {
            let f = ((p.x - track.min.x) / track.width()).clamp(0.0, 1.0);
            if f >= 0.995 {
                self.go_live();
            } else {
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    clippy::cast_precision_loss
                )]
                let ts = t0 + (f * span) as u64;
                let seq = events
                    .iter()
                    .rev()
                    .find(|e| e.ts_ms <= ts)
                    .map_or(first, |e| e.seq);
                self.playing = false;
                self.start_replay(model, seq);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::event::{Event, EventKind, Level, Origin};

    #[test]
    fn common_dirs() {
        assert_eq!(common_dir(["/a/b/x.rs", "/a/b/c/y.rs"].into_iter()), "/a/b");
        assert_eq!(common_dir(["/a/bc/x.rs", "/a/bd/y.rs"].into_iter()), "/a");
        assert_eq!(common_dir(["x.rs"].into_iter()), "");
        assert_eq!(common_dir(["/a/b/c/x.rs", "/a/b/y.rs"].into_iter()), "/a/b");
        assert_eq!(
            common_dir(["C:\\p\\a.rs", "C:\\p\\b.rs"].into_iter()),
            "C:\\p"
        );
    }

    #[test]
    fn tail() {
        assert_eq!(tail_lines("a\nb\nc", 5), ("a\nb\nc", 0));
        assert_eq!(tail_lines("a\nb\nc\nd", 2), ("c\nd", 2));
        assert_eq!(tail_lines("", 2), ("", 0));
    }

    #[test]
    fn playback_advances_and_goes_live() {
        let mut m = Model::new(100);
        for ts in [1000u64, 1100, 1200, 60_000] {
            m.push(Event::new(
                ts,
                Origin::Demo,
                SessionKey::new("s"),
                EventKind::Status {
                    text: String::new(),
                    level: Level::Info,
                },
            ));
        }
        let mut t = Timeline {
            speed: 1,
            ..Timeline::default()
        };
        t.start_replay(&m, 1);
        t.playing = true;
        t.advance(&m, 0.15);
        assert_eq!(t.replay_seq, Some(2));
        // The 58 s gap is compressed to 1.5 s.
        for _ in 0..3 {
            t.advance(&m, 1.0);
        }
        assert_eq!(t.replay_seq, None, "reaching the end returns to live");
        assert!(!t.playing);
    }
}
