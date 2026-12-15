//! Smaller panels: terminal blocks, files (with diffstats and the last diff) and the timeline.

use std::collections::HashMap;
use std::time::Duration;

use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Sense, pos2, vec2};
use glassbox_core::event::SessionKey;
use glassbox_core::model::{DiffKind, Model, TerminalEntry, ToolCall};
use glassbox_core::normalize::truncate_chars;
use glassbox_core::testparse;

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

/// Height of a terminal block's header.
const BLOCK_HEADER_H: f32 = 28.0;
/// Space between two terminal blocks; a hairline runs through its middle.
const BLOCK_GAP: f32 = 12.0;
/// The newest blocks that always render open.
const OPEN_NEWEST: usize = 3;
/// The command keeps at least this much of a header; chips that would squeeze it are dropped.
const MIN_COMMAND_W: f32 = 72.0;
/// How long a copy button reads "Copied" after a click, in seconds.
const COPIED_S: f64 = 1.2;
/// Characters of a command's first line considered for its header (it is ellipsised anyway).
const HEADER_COMMAND_CHARS: usize = 400;

/// Whether the block at `index` of `total` (oldest first) renders header-only unless the user
/// toggled it: with more than [`OPEN_NEWEST`] blocks, successful blocks older than the newest
/// [`OPEN_NEWEST`] collapse. `failed` blocks (anything that did not succeed) stay open.
fn block_collapsed(index: usize, total: usize, failed: bool) -> bool {
    !failed && total > OPEN_NEWEST && index + OPEN_NEWEST < total
}

/// How a shell command ended.
#[derive(Clone, Debug, PartialEq)]
enum BlockResult {
    /// Still running.
    Running,
    /// Succeeded.
    Ok,
    /// Failed; the chip text (`exit 2`, `interrupted`, ...).
    Failed(String),
    /// Started over [`crate::activity::SPIN_LIMIT_MS`] ago with no result: its end was probably
    /// lost (a crashed session, a missed hook), so it no longer spins.
    Lost,
}

/// The result of `t`, given whether its tool call succeeded (`call_ok`, `None` while running or
/// unknown). Claude Code reports a non-zero exit as a failed call, so a successful call is
/// exit 0 even when the output carries no code.
fn block_result(t: &TerminalEntry, call_ok: Option<bool>) -> BlockResult {
    if t.interrupted {
        return BlockResult::Failed("interrupted".to_owned());
    }
    match (t.exit_code, call_ok, t.ended_ms) {
        (Some(0), ..) => BlockResult::Ok,
        (Some(code), ..) => BlockResult::Failed(format!("exit {code}")),
        (None, Some(false), _) => BlockResult::Failed("failed".to_owned()),
        (None, None, None) => BlockResult::Running,
        (None, ..) => BlockResult::Ok,
    }
}

/// [`block_result`] at `now_ms`: a command running for [`crate::activity::SPIN_LIMIT_MS`] or more
/// is [`BlockResult::Lost`], like the activity feed's stale rows.
fn current_result(t: &TerminalEntry, call: Option<&ToolCall>, now_ms: u64) -> BlockResult {
    match block_result(t, call.and_then(|c| c.ok)) {
        BlockResult::Running
            if now_ms.saturating_sub(t.started_ms) >= crate::activity::SPIN_LIMIT_MS =>
        {
            BlockResult::Lost
        }
        r => r,
    }
}

/// What a block header shows at its right.
#[derive(Clone, Debug, PartialEq)]
struct BlockChips {
    /// Run time (elapsed so far while running).
    duration: Option<String>,
    result: BlockResult,
    /// Exact test-runner summary, and whether any test failed.
    tests: Option<(String, bool)>,
    /// Started with `run_in_background`.
    background: bool,
}

impl BlockChips {
    /// Text of the result chip; `None` for the running spinner, and for a background command
    /// that started fine (its process is still running, so "exit 0" would be wrong).
    fn result_text(&self) -> Option<&str> {
        match &self.result {
            BlockResult::Running => None,
            BlockResult::Ok if self.background => None,
            BlockResult::Ok => Some("exit 0"),
            BlockResult::Lost => Some("no result"),
            BlockResult::Failed(text) => Some(text),
        }
    }

    /// The accessible label of a header for `command` (its first line): the command, then the
    /// result, tests and background state the chips paint.
    fn label(&self, command: &str) -> String {
        let mut parts = vec![truncate_chars(command, 200)];
        if self.result == BlockResult::Running {
            parts.push("running".to_owned());
        }
        parts.extend(self.result_text().map(str::to_owned));
        parts.extend(self.tests.as_ref().map(|(text, _)| text.clone()));
        if self.background {
            parts.push("in background".to_owned());
        }
        parts.join(", ")
    }
}

/// The test chip for a command's output: `3 passed`, or `1 failed · 2 passed`. `None` unless
/// [`testparse::parse`] reads an exact summary.
fn test_chip(stdout: &str, stderr: &str) -> Option<(String, bool)> {
    let s = testparse::parse(stdout, stderr)?;
    Some(if s.failed > 0 {
        (
            format!("{} failed \u{b7} {} passed", s.failed, s.passed),
            true,
        )
    } else {
        (format!("{} passed", s.passed), false)
    })
}

/// Builds the header chips of `t` at `now_ms`; `call` is its tool call when still retained.
fn block_chips(t: &TerminalEntry, call: Option<&ToolCall>, now_ms: u64) -> BlockChips {
    let result = current_result(t, call, now_ms);
    let duration = match result {
        BlockResult::Running => Some(now_ms.saturating_sub(t.started_ms)),
        // Hours of "elapsed" would only measure how long ago the end was lost.
        BlockResult::Lost => None,
        _ => call
            .and_then(|c| c.duration_ms)
            .filter(|d| *d > 0)
            .or_else(|| {
                t.ended_ms
                    .or_else(|| call.and_then(|c| c.ended_ms))
                    .filter(|end| *end > t.started_ms)
                    .map(|end| end - t.started_ms)
            }),
    };
    let tests = match result {
        BlockResult::Running | BlockResult::Lost => None,
        _ => test_chip(&t.stdout, &t.stderr),
    };
    let background = call.is_some_and(|c| {
        c.input
            .get("run_in_background")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    });
    BlockChips {
        duration: duration.map(crate::activity::format_duration),
        result,
        tests,
        background,
    }
}

/// `s` cut to `keep` characters with an ellipsis in the middle (head and tail kept).
fn middle_truncate(s: &str, keep: usize) -> String {
    let n = s.chars().count();
    if n <= keep {
        return s.to_owned();
    }
    let room = keep.saturating_sub(1);
    let head = room.div_ceil(2);
    let tail = room - head;
    let mut out: String = s.chars().take(head).collect();
    out.push('\u{2026}');
    out.extend(s.chars().skip(n - tail));
    out
}

/// `s` middle-ellipsised to fit `max_w` points in `font`.
fn fit_middle(painter: &egui::Painter, s: &str, font: &FontId, max_w: f32) -> String {
    let fits = |t: &str| {
        painter
            .layout_no_wrap(t.to_owned(), font.clone(), theme::TEXT)
            .size()
            .x
            <= max_w
    };
    let s = middle_truncate(s, HEADER_COMMAND_CHARS);
    if fits(&s) {
        return s;
    }
    // Largest character count that fits (binary search; one character always shows).
    let (mut lo, mut hi) = (1usize, s.chars().count());
    while lo + 1 < hi {
        let mid = usize::midpoint(lo, hi);
        if fits(&middle_truncate(&s, mid)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    middle_truncate(&s, lo)
}

/// A painter that draws nothing (its shapes become no-ops), for measuring painted components
/// before placing them.
fn measuring(painter: &egui::Painter) -> egui::Painter {
    let mut m = painter.clone();
    m.set_invisible();
    m
}

/// One item at the right of a block header.
enum Item<'a> {
    /// The running spinner.
    Spinner,
    /// A chip: text, foreground, background.
    Chip(&'a str, Color32, Color32),
    /// A plain number (the duration), padded at its right like a chip's text so every right-hand
    /// label ends on one edge.
    Text(&'a str),
}

/// Horizontal padding of a chip's text (see [`theme::chip`]).
const CHIP_TEXT_PAD: f32 = 6.0;

/// How a block header is drawn, besides its content.
struct HeaderLook {
    /// The body is shown below (only the top corners are rounded).
    open: bool,
    hovered: bool,
    /// Spinner phase of a running command.
    spin_t: f32,
    /// Width kept free at the right (for the hover copy button).
    reserve: f32,
    /// Panel opacity (below 1 in see-through HUD mode).
    opacity: f32,
}

/// The first non-empty line of `command`, and how many lines follow it.
fn command_head(command: &str) -> (&str, usize) {
    let command = command.trim();
    let first = command.lines().next().unwrap_or("").trim_end();
    (first, command.lines().count().saturating_sub(1))
}

/// Paints a block header for `command` into `r`.
fn paint_block_header(
    painter: &egui::Painter,
    r: Rect,
    command: &str,
    chips: &BlockChips,
    look: &HeaderLook,
) {
    let p = painter.with_clip_rect(r.intersect(painter.clip_rect()));
    let round = theme::CONTROL_ROUNDING;
    let radius = if look.open {
        CornerRadius {
            nw: round,
            ne: round,
            sw: 0,
            se: 0,
        }
    } else {
        CornerRadius::same(round)
    };
    let fill = if look.hovered {
        theme::SURFACE_3
    } else {
        theme::SURFACE_2
    };
    p.rect_filled(r, radius, theme::with_opacity(fill, look.opacity));
    let cy = r.center().y;
    let dollar = p.text(
        pos2(r.min.x + 10.0, cy),
        egui::Align2::LEFT_CENTER,
        "$ ",
        theme::mono(),
        theme::FAINT,
    );
    let cmd_x = dollar.max.x;

    // Right group, in priority order: the result, the tests, the duration, then `bg`.
    let m = measuring(&p);
    let width = |item: &Item<'_>| match item {
        Item::Spinner => 14.0,
        Item::Chip(text, ..) => theme::chip(&m, Pos2::ZERO, text, theme::TEXT, theme::TEXT).width(),
        Item::Text(text) => {
            m.layout_no_wrap((*text).to_owned(), theme::num(11.0), theme::FAINT)
                .size()
                .x
                + CHIP_TEXT_PAD
        }
    };
    let result = match (&chips.result, chips.result_text()) {
        (BlockResult::Running, _) => Some(Item::Spinner),
        (BlockResult::Failed(_), Some(text)) => Some(Item::Chip(
            text,
            theme::ERR,
            theme::tint(theme::ERR, theme::TINT_CHIP),
        )),
        (_, Some(text)) => Some(Item::Chip(text, theme::FAINT, Color32::TRANSPARENT)),
        (_, None) => None,
    };
    let tests = chips.tests.as_ref().map(|(text, failed)| {
        let c = if *failed { theme::ERR } else { theme::OK };
        Item::Chip(text, c, theme::tint(c, theme::TINT_CHIP))
    });
    let duration = chips.duration.as_deref().map(Item::Text);
    let background = chips
        .background
        .then_some(Item::Chip("bg", theme::DIM, theme::SURFACE_3));
    // Shown left to right as: bg, tests, result, duration.
    let mut slots: [Option<Item<'_>>; 4] = [background, tests, result, duration];
    let right = r.max.x - 8.0 - look.reserve;
    let mut room = right - (cmd_x + MIN_COMMAND_W);
    for i in [2, 1, 3, 0] {
        let Some(item) = &slots[i] else { continue };
        let w = width(item) + 6.0;
        if w <= room {
            room -= w;
        } else {
            slots[i] = None;
        }
    }
    let mut x = right;
    for item in slots.iter().rev().flatten() {
        let w = width(item);
        let left = pos2(x - w, cy);
        match item {
            Item::Spinner => theme::state_glyph(
                &p,
                pos2(x - w / 2.0, cy),
                5.5,
                theme::StateGlyph::Spinner { t: look.spin_t },
                theme::ACCENT,
            ),
            Item::Chip(text, fg, bg) => {
                theme::chip(&p, left, text, *fg, *bg);
            }
            Item::Text(text) => {
                p.text(
                    left,
                    egui::Align2::LEFT_CENTER,
                    *text,
                    theme::num(11.0),
                    theme::FAINT,
                );
            }
        }
        x -= w + 6.0;
    }

    let (first, more) = command_head(command);
    if first.is_empty() {
        p.text(
            pos2(cmd_x, cy),
            egui::Align2::LEFT_CENTER,
            "unknown command",
            theme::caption(),
            theme::FAINT,
        );
        return;
    }
    // A multi-line command (a heredoc, `&&` continuations) says how much more there is.
    let suffix = (more > 0).then(|| {
        if more == 1 {
            " +1 line".to_owned()
        } else {
            format!(" +{more} lines")
        }
    });
    let suffix_w = suffix.as_ref().map_or(0.0, |s| {
        m.layout_no_wrap(s.clone(), theme::caption(), theme::FAINT)
            .size()
            .x
    });
    let avail = x - cmd_x;
    let suffix = suffix.filter(|_| avail - suffix_w >= MIN_COMMAND_W / 2.0);
    let cmd_w = if suffix.is_some() {
        avail - suffix_w
    } else {
        avail
    };
    let text = fit_middle(&p, first, &theme::mono(), cmd_w.max(8.0));
    let shown = p.text(
        pos2(cmd_x, cy),
        egui::Align2::LEFT_CENTER,
        text,
        theme::mono(),
        theme::TEXT,
    );
    if let Some(s) = suffix {
        p.text(
            pos2(shown.max.x, cy),
            egui::Align2::LEFT_CENTER,
            s,
            theme::caption(),
            theme::FAINT,
        );
    }
}

/// A copy button's label: the copy icon, or "Copied ✓" for [`COPIED_S`] after a click (asking
/// the clock for the frame that flips it back).
fn copy_label(ui: &egui::Ui, key: egui::Id, fx: &mut FrameCtx) -> (String, bool) {
    let age = ui
        .data(|d| d.get_temp::<f64>(key))
        .map(|t| fx.time_s - t)
        .filter(|a| (0.0..COPIED_S).contains(a));
    match age {
        Some(a) => {
            fx.clock
                .want_in(Duration::from_secs_f64(COPIED_S - a), Class::Afterglow);
            (format!("Copied {}", theme::icon::CHECK), true)
        }
        None => (theme::icon::COPY.to_owned(), false),
    }
}

/// Size of a copy button showing `label`.
fn copy_button_size(painter: &egui::Painter, label: &str) -> egui::Vec2 {
    let w = painter
        .layout_no_wrap(label.to_owned(), theme::small(), theme::DIM)
        .size()
        .x;
    vec2(w + 10.0, 20.0)
}

/// A copy button whose right edge centre is `right`: puts `text` on the clipboard and reads
/// "Copied ✓" for a moment.
fn copy_button(
    ui: &egui::Ui,
    right: Pos2,
    key: egui::Id,
    text: &str,
    tooltip: &str,
    fx: &mut FrameCtx,
) {
    let (label, copied) = copy_label(ui, key, fx);
    let size = copy_button_size(ui.painter(), &label);
    let r = Rect::from_min_size(pos2(right.x - size.x, right.y - size.y / 2.0), size);
    let resp = ui.interact(r, key.with("button"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tooltip));
    let resp = resp.on_hover_text(tooltip);
    let p = ui.painter();
    let radius = CornerRadius::same(theme::CHIP_ROUNDING);
    p.rect_filled(
        r,
        radius,
        if resp.hovered() {
            theme::SURFACE_3
        } else {
            theme::SURFACE_2
        },
    );
    p.rect_stroke(
        r,
        radius,
        egui::Stroke::new(1.0, theme::BORDER_STRONG),
        egui::StrokeKind::Inside,
    );
    p.text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        label,
        theme::small(),
        if copied {
            theme::OK
        } else if resp.hovered() {
            theme::TEXT
        } else {
            theme::DIM
        },
    );
    if resp.clicked() {
        fx.actions.push(UiAction::CopyText(text.to_owned()));
        ui.data_mut(|d| d.insert_temp(key, fx.time_s));
        fx.clock
            .want_in(Duration::from_secs_f64(COPIED_S), Class::Afterglow);
    }
}

/// The text a block's "copy output" button copies: stdout, then stderr.
fn output_text(t: &TerminalEntry) -> String {
    match (t.stdout.trim_end(), t.stderr.trim_end()) {
        (out, "") => out.to_owned(),
        ("", err) => err.to_owned(),
        (out, err) => format!("{out}\n{err}"),
    }
}

/// `text` without a leading `Exit code N` line when `N` is the command's exit code: the header's
/// chip already says it.
fn without_exit_line(text: &str, exit_code: Option<i32>) -> &str {
    let Some(code) = exit_code else { return text };
    let trimmed = text.trim_start_matches(['\r', '\n']);
    let (first, rest) = trimmed.split_once('\n').unwrap_or((trimmed, ""));
    if first.trim_end() == format!("Exit code {code}") {
        rest
    } else {
        text
    }
}

/// Where a block landed in the scroll area.
struct Placed<'a> {
    entry: &'a TerminalEntry,
    head: Rect,
    block: Rect,
}

/// The terminal's notion of now.
#[derive(Clone, Copy)]
struct TermClock {
    /// Unix ms: the wall clock live, the playhead's event time in a replay.
    now_ms: u64,
    /// Live (not replaying): running commands spin and their elapsed time ticks.
    live: bool,
}

/// Key of the selected block's id once it was scrolled into view (or clicked, which needs no
/// scroll), so it scrolls once per selection.
fn scrolled_key() -> egui::Id {
    egui::Id::unique("glassbox_term_scrolled_to")
}

/// Lays out one block (header, and the body when open) and paints it. `collapsed` is its
/// default state; the user's toggle overrides it. Returns where it landed.
fn block_ui<'a>(
    ui: &mut egui::Ui,
    t: &'a TerminalEntry,
    call: Option<&ToolCall>,
    collapsed: bool,
    clock: TermClock,
    spinning: &mut bool,
    fx: &mut FrameCtx,
) -> Placed<'a> {
    let open_key = egui::Id::unique(("glassbox_term_open", t.id.as_str()));
    let open = ui
        .data(|d| d.get_temp::<bool>(open_key))
        .unwrap_or(!collapsed);
    let w = ui.available_width();
    let (head, head_resp) = ui.allocate_exact_size(vec2(w, BLOCK_HEADER_H), Sense::click());
    head_resp.widget_info(|| {
        let label = block_chips(t, call, clock.now_ms).label(command_head(&t.command).0);
        egui::WidgetInfo::selected(egui::Role::Button, true, open, label)
    });
    let head_resp = head_resp.on_hover_text(if open {
        "Collapse this command"
    } else {
        "Expand this command"
    });

    let result = current_result(t, call, clock.now_ms);
    let failed = matches!(result, BlockResult::Failed(_));
    let streams = [
        (without_exit_line(&t.stdout, t.exit_code), theme::DIM),
        (
            without_exit_line(&t.stderr, t.exit_code),
            theme::ERR.gamma_multiply(0.85),
        ),
    ];
    let has_output = streams.iter().any(|(s, _)| !s.trim().is_empty());
    let body = open.then(|| {
        let margin = egui::Margin {
            left: 12,
            right: 8,
            top: 6,
            bottom: 8,
        };
        egui::Frame::NONE
            .fill(theme::with_opacity(
                theme::SURFACE_2.gamma_multiply(0.35),
                fx.opacity,
            ))
            .corner_radius(CornerRadius {
                nw: 0,
                ne: 0,
                sw: theme::CONTROL_ROUNDING,
                se: theme::CONTROL_ROUNDING,
            })
            .inner_margin(margin)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 2.0;
                if let Some(d) = &t.description {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(truncate_chars(d, 200))
                                .size(theme::FONT_CAPTION)
                                .color(theme::FAINT),
                        )
                        .selectable(false)
                        .truncate(),
                    );
                }
                for (text, color) in streams {
                    if text.trim().is_empty() {
                        continue;
                    }
                    let (tail, hidden) = tail_lines(text, MAX_OUTPUT_LINES);
                    if hidden > 0 {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("{hidden} lines above not shown"))
                                    .size(theme::FONT_CAPTION)
                                    .color(theme::FAINT),
                            )
                            .selectable(false),
                        );
                    }
                    ui.add(
                        egui::Label::new(mono(truncate_chars(tail.trim_end(), 20_000), color))
                            .selectable(false)
                            .wrap(),
                    );
                }
                if !has_output {
                    let none = if result == BlockResult::Running {
                        "Running\u{2026}"
                    } else {
                        "No output"
                    };
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(none)
                                .size(theme::FONT_CAPTION)
                                .color(theme::FAINT),
                        )
                        .selectable(false),
                    );
                }
            })
            .response
            .rect
    });
    let block = body.map_or(head, |b| head.union(b));

    if let Some(b) = body {
        let resp = ui.interact(
            b,
            egui::Id::unique(("glassbox_term_body", t.id.as_str())),
            Sense::click(),
        );
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Select command"));
        if resp.clicked() {
            fx.actions.push(UiAction::SelectTool(t.id.clone()));
            // Already in view where it was clicked: scrolling would only jump (and unstick the
            // view from new output).
            ui.data_mut(|d| d.insert_temp(scrolled_key(), t.id.clone()));
        }
    }
    if head_resp.clicked() {
        ui.data_mut(|d| d.insert_temp(open_key, !open));
    }

    let clip = ui.clip_rect();
    if ui.is_rect_visible(block) {
        let hovered = ui.rect_contains_pointer(block);
        let copy_cmd = egui::Id::unique(("glassbox_term_copy_cmd", t.id.as_str()));
        let reserve = if hovered && !t.command.is_empty() {
            let (label, _) = copy_label(ui, copy_cmd, fx);
            copy_button_size(ui.painter(), &label).x + 6.0
        } else {
            0.0
        };
        if ui.is_rect_visible(head) {
            let chips = block_chips(t, call, clock.now_ms);
            *spinning |= clock.live && chips.result == BlockResult::Running;
            paint_block_header(
                ui.painter(),
                head,
                &t.command,
                &chips,
                &HeaderLook {
                    open,
                    hovered: head_resp.hovered(),
                    spin_t: spin_phase(fx, clock),
                    reserve,
                    opacity: fx.opacity,
                },
            );
        }
        if reserve > 0.0 {
            copy_button(
                ui,
                head.right_center() - vec2(6.0, 0.0),
                copy_cmd,
                &t.command,
                "Copy command",
                fx,
            );
        }
        if hovered
            && has_output
            && let Some(b) = body
        {
            // Below the pinned header while the body's top is scrolled away, so long output (the
            // case that needs copying most) can still be copied.
            let y = (b.min.y + 16.0)
                .max(clip.min.y + BLOCK_HEADER_H + 14.0)
                .min(b.max.y - 14.0);
            copy_button(
                ui,
                pos2(b.max.x - 6.0, y),
                egui::Id::unique(("glassbox_term_copy_out", t.id.as_str())),
                &output_text(t),
                "Copy output",
                fx,
            );
        }
        let p = ui.painter();
        if fx.selected == Some(t.id.as_str()) {
            p.rect_stroke(
                block,
                CornerRadius::same(theme::CONTROL_ROUNDING),
                egui::Stroke::new(1.0, theme::ACCENT),
                egui::StrokeKind::Inside,
            );
        }
        // Over the ring's left edge (no orange-and-red double line), inset to clear the rounded
        // corners.
        if failed {
            let inset = f32::from(theme::CONTROL_ROUNDING);
            p.rect_filled(
                Rect::from_min_max(
                    pos2(block.min.x, block.min.y + inset),
                    pos2(
                        block.min.x + 2.0,
                        (block.max.y - inset).max(block.min.y + inset),
                    ),
                ),
                CornerRadius::same(1),
                theme::ERR,
            );
        }
    }
    // The selected block scrolls into view once per selection, unless it is already in view.
    if fx.selected == Some(t.id.as_str())
        && ui.data(|d| d.get_temp::<String>(scrolled_key())).as_deref() != Some(t.id.as_str())
    {
        let seen = clip.intersect(block).height().max(0.0);
        if seen < 0.5 * block.height().min(clip.height()) {
            ui.scroll_to_rect(block, None);
        }
        ui.data_mut(|d| d.insert_temp(scrolled_key(), t.id.clone()));
    }
    Placed {
        entry: t,
        head,
        block,
    }
}

/// Spinner phase for running commands: one turn a second, still under Reduce Motion and in a
/// replay.
fn spin_phase(fx: &FrameCtx, clock: TermClock) -> f32 {
    if fx.reduce_motion || !clock.live {
        0.0
    } else {
        #[allow(clippy::cast_possible_truncation)]
        let t = fx.time_s.fract() as f32;
        t
    }
}

/// Pins the header of the block whose header scrolled above the viewport while its body is still
/// visible, painted over the blocks with a raised shadow; the block's end pushes it up and out.
/// Clicking it scrolls to the block start. Sets `spinning` when the pinned command is running.
fn sticky_header(
    ui: &egui::Ui,
    placed: &[Placed<'_>],
    calls: &HashMap<&str, &ToolCall>,
    clock: TermClock,
    spinning: &mut bool,
    fx: &mut FrameCtx,
) {
    let clip = ui.clip_rect();
    let Some(pl) = placed
        .iter()
        .find(|p| p.head.min.y < clip.min.y && p.block.max.y > clip.min.y + 4.0)
    else {
        return;
    };
    // Pushed up by the block's end so it never covers the next block.
    let top = clip.min.y.min(pl.block.max.y - BLOCK_HEADER_H);
    let r = Rect::from_min_size(pos2(pl.head.min.x, top), pl.head.size());
    let t = pl.entry;
    let call = calls.get(t.id.as_str()).copied();
    let chips = block_chips(t, call, clock.now_ms);
    let resp = ui.interact(
        r,
        egui::Id::unique(("glassbox_term_sticky", t.id.as_str())),
        Sense::click(),
    );
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            true,
            format!("Scroll to {}", chips.label(command_head(&t.command).0)),
        )
    });
    let resp = resp.on_hover_text("Scroll to the start of this command");
    let painter = ui.painter().with_clip_rect(clip);
    painter.add(theme::ELEV_RAISED.as_shape(r, CornerRadius::same(theme::CONTROL_ROUNDING)));
    *spinning |= clock.live && chips.result == BlockResult::Running;
    paint_block_header(
        &painter,
        r,
        &t.command,
        &chips,
        &HeaderLook {
            open: false,
            hovered: resp.hovered(),
            spin_t: spin_phase(fx, clock),
            reserve: 0.0,
            // Raised over the output: opaque even in see-through mode, so the lines under it
            // do not show through.
            opacity: 1.0,
        },
    );
    if resp.clicked() {
        ui.scroll_to_rect(pl.head, Some(egui::Align::TOP));
    }
}

/// Draws the terminal panel into `content`: one block per shell command (newest last), with a
/// header of chips, the output below and the older successful ones collapsed. Counts go into the
/// slot's title `bar`. `replaying` is set while `model` is a timeline replay: running commands
/// then show their elapsed time at the playhead and do not spin.
pub fn terminal_ui(
    ui: &mut egui::Ui,
    content: Rect,
    bar: Rect,
    model: &Model,
    filter: Option<&SessionKey>,
    replaying: bool,
    fx: &mut FrameCtx,
) {
    let painter = ui.painter_at(content);
    let entries: Vec<&TerminalEntry> = model
        .terminal()
        .iter()
        .filter(|t| filter.is_none_or(|f| *f == t.session))
        .collect();
    // A new selection (from any panel) may scroll again.
    if ui.data(|d| d.get_temp::<String>(scrolled_key())).as_deref() != fx.selected {
        ui.data_mut(|d| d.remove_temp::<String>(scrolled_key()));
    }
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
    let clock = TermClock {
        now_ms: if replaying {
            model.events().back().map_or(fx.now_ms, |e| e.ts_ms)
        } else {
            fx.now_ms
        },
        live: !replaying,
    };

    let skip = n.saturating_sub(MAX_TERMINAL_RENDER);
    // Tool calls of the rendered commands, found in one pass (newest call wins).
    let mut calls: HashMap<&str, &ToolCall> = HashMap::new();
    let wanted: std::collections::HashSet<&str> =
        entries[skip..].iter().map(|t| t.id.as_str()).collect();
    for c in model.tool_calls().iter().rev() {
        if wanted.contains(c.id.as_str()) {
            calls.entry(c.id.as_str()).or_insert(c);
        }
    }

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
        theme::with_opacity(Color32::from_rgb(0x0f, 0x12, 0x16), fx.opacity),
    );
    let mut child =
        ui.new_child(egui::UiBuilder::new().max_rect(content.shrink2(vec2(theme::PAD, 6.0))));
    child.set_clip_rect(content.shrink(1.0).intersect(ui.clip_rect()));
    let mut spinning = false;
    egui::ScrollArea::vertical()
        .id_salt("terminal_scroll")
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if skip > 0 {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("{skip} earlier commands not shown"))
                            .size(theme::FONT_CAPTION)
                            .color(theme::FAINT),
                    )
                    .selectable(false)
                    .truncate(),
                );
                ui.add_space(6.0);
            }
            let mut placed = Vec::with_capacity(n - skip);
            for (i, t) in entries.iter().enumerate().skip(skip) {
                if i > skip {
                    let (gap, _) = ui
                        .allocate_exact_size(vec2(ui.available_width(), BLOCK_GAP), Sense::hover());
                    ui.painter().hline(
                        gap.x_range(),
                        gap.center().y,
                        egui::Stroke::new(1.0, theme::BORDER),
                    );
                }
                let call = calls.get(t.id.as_str()).copied();
                let failed = block_result(t, call.and_then(|c| c.ok)) != BlockResult::Ok;
                let collapsed = block_collapsed(i, n, failed);
                placed.push(block_ui(ui, t, call, collapsed, clock, &mut spinning, fx));
            }
            ui.add_space(4.0);
            sticky_header(ui, &placed, &calls, clock, &mut spinning, fx);
        });
    if spinning {
        if fx.reduce_motion {
            // Still spinners; the elapsed time ticks once a second.
            fx.clock.want_in(Duration::ZERO, Class::Ticker);
        } else {
            fx.clock.want_in(Duration::ZERO, Class::Indicator);
        }
    }
}

/// Height of a files-list row.
const FILE_ROW_H: f32 = 24.0;
/// Pitch of files-list rows (a row plus the 1pt between rows).
const FILE_ROW_PITCH: f32 = FILE_ROW_H + 1.0;
/// Vertical padding of the files list (top plus bottom).
const FILE_LIST_PAD: f32 = 12.0;
/// Below this height the last-diff view is not drawn.
const DIFF_MIN_H: f32 = 30.0;
/// Below this row width the diffstat shows numbers only (no squares).
const DIFFSTAT_SQUARES_MIN_W: f32 = 280.0;

/// Height of the files list for `rows` rows in a panel `content_h` tall: just enough for the rows,
/// at most 45% of the panel (the rest is the last-diff view), snapped down to whole rows so none is
/// cut by the diff view's divider (at least one row shows). When the diff view would be too short
/// to draw, the list may use the whole panel.
fn files_list_h(rows: usize, content_h: f32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let want = rows as f32 * FILE_ROW_PITCH + FILE_LIST_PAD;
    let content_h = content_h.max(0.0);
    if content_h * 0.55 < DIFF_MIN_H {
        return want.min(content_h);
    }
    let cap = content_h * 0.45;
    if want <= cap {
        return want;
    }
    let whole = ((cap - FILE_LIST_PAD) / FILE_ROW_PITCH).floor().max(1.0);
    (FILE_LIST_PAD + whole * FILE_ROW_PITCH).min(content_h)
}

/// The badge of a file: `A` when it was added (written at least once, and the earliest retained
/// call that changed it wrote a file GlassBox had not seen, [`ToolCall::new_file`]), `M` when
/// modified. `first_new` is that call's `new_file`; without a retained call, a file never edited
/// counts as added.
fn file_badge(writes: u32, edits: u32, first_new: Option<bool>) -> &'static str {
    if writes >= 1 && first_new.unwrap_or(edits == 0) {
        "A"
    } else {
        "M"
    }
}

/// Draws the files panel into `content`: a content-sized list of the files Claude changed, then the
/// last diff of the selected (or newest) one. A path the user clicks is focused in the code panel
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
    let (added, removed) = files.iter().fold((0u64, 0u64), |(a, r), f| {
        (a + u64::from(f.total_added), r + u64::from(f.total_removed))
    });
    let meta = if files.len() == 1 {
        format!("1 file +{added} \u{2212}{removed}")
    } else {
        format!("{} files +{added} \u{2212}{removed}", files.len())
    };
    crate::chrome::bar_meta(ui, bar, bar.max.x, &meta, theme::FAINT);

    // Whether the earliest retained call that changed each file created it (keyed by
    // `file_key`).
    let mut first_new: HashMap<&str, bool> = HashMap::new();
    for c in model.tool_calls() {
        if let Some(k) = &c.target_key {
            first_new.entry(k.as_str()).or_insert(c.new_file);
        }
    }

    // Folder shown per row, relative to the folder all files share.
    let common = common_dir(files.iter().map(|f| f.path.as_str()));
    let rows = files.len().min(MAX_FILES_RENDER);
    let list_h = files_list_h(rows, content.height());
    let list_rect = Rect::from_min_size(content.min, vec2(content.width(), list_h));
    let diff_rect = Rect::from_min_max(pos2(content.min.x, list_rect.max.y), content.max);

    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(list_rect.shrink2(vec2(theme::PAD - 4.0, FILE_LIST_PAD / 2.0))),
    );
    // Clipped to the rows' own area: the scroll area's clip margin would otherwise show a sliver
    // of the next row in the padding.
    child.set_clip_rect(
        list_rect
            .shrink2(vec2(0.0, FILE_LIST_PAD / 2.0))
            .intersect(ui.clip_rect()),
    );
    egui::ScrollArea::vertical()
        .id_salt("files_scroll")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = FILE_ROW_PITCH - FILE_ROW_H;
            for f in files.iter().take(MAX_FILES_RENDER) {
                let (r, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width(), FILE_ROW_H), Sense::click());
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
                        CornerRadius::same(theme::CONTROL_ROUNDING),
                        if is_sel {
                            theme::SURFACE_3
                        } else {
                            theme::SURFACE_2
                        },
                    );
                }
                let heat = theme::heat_color(now_ms.saturating_sub(f.last_change_ms));
                p.circle_filled(pos2(r.min.x + 9.0, r.center().y), 3.5, heat);

                // Right: the M / A badge, then the diffstat.
                let badge = file_badge(
                    f.writes,
                    f.edits,
                    first_new
                        .get(glassbox_core::model::file_key(&f.path).as_str())
                        .copied(),
                );
                let (fg, tip) = if badge == "A" {
                    (theme::OK, "Added")
                } else {
                    (theme::FILE, "Modified")
                };
                let m = measuring(&p);
                let badge_w = theme::chip(&m, Pos2::ZERO, badge, fg, fg).width();
                let badge_r = theme::chip(
                    &p,
                    pos2(r.max.x - 6.0 - badge_w, r.center().y),
                    badge,
                    fg,
                    theme::tint(fg, theme::TINT_CHIP),
                );
                let squares = r.width() >= DIFFSTAT_SQUARES_MIN_W;
                let stat_w =
                    theme::diffstat(&m, Pos2::ZERO, f.total_added, f.total_removed, squares)
                        .width();
                let stat_r = theme::diffstat(
                    &p,
                    pos2(badge_r.min.x - 8.0 - stat_w, r.center().y),
                    f.total_added,
                    f.total_removed,
                    squares,
                );

                let clip = Rect::from_min_max(r.min, pos2(stat_r.min.x - 8.0, r.max.y));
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
                let resp = resp.on_hover_text(format!(
                    "{}\n{tip} \u{b7} +{} \u{2212}{}",
                    f.path, f.total_added, f.total_removed
                ));
                if resp.clicked() {
                    fx.actions.push(UiAction::FocusFile(f.path.clone()));
                }
            }
        });

    // Last diff of the selected (or newest) file.
    let file = selected
        .and_then(|s| model.files().get(s))
        .or_else(|| files.first().copied());
    if diff_rect.height() < DIFF_MIN_H {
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

    fn entry(stdout: &str, exit_code: Option<i32>, ended_ms: Option<u64>) -> TerminalEntry {
        TerminalEntry {
            id: "t1".into(),
            session: SessionKey::new("s"),
            command: "node --test".into(),
            description: None,
            stdout: stdout.into(),
            stderr: String::new(),
            exit_code,
            interrupted: false,
            started_ms: 1_000,
            ended_ms,
        }
    }

    fn call(ok: Option<bool>, input: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "t1".into(),
            tool: "Bash".into(),
            summary: String::new(),
            input,
            session: SessionKey::new("s"),
            agent: None,
            origin: Origin::Demo,
            started_ms: 1_000,
            ended_ms: ok.map(|_| 2_500),
            ok,
            output_preview: String::new(),
            duration_ms: ok.map(|_| 1_500),
            diffstat: None,
            target_key: None,
            new_file: false,
        }
    }

    #[test]
    fn collapse_rule() {
        // Three or fewer blocks: all open.
        for i in 0..3 {
            assert!(!block_collapsed(i, 3, false));
        }
        // Older successful blocks collapse; the newest three stay open.
        assert!(block_collapsed(0, 5, false));
        assert!(block_collapsed(1, 5, false));
        assert!(!block_collapsed(2, 5, false));
        assert!(!block_collapsed(4, 5, false));
        // Failed blocks never collapse by default.
        assert!(!block_collapsed(0, 5, true));
    }

    #[test]
    fn chip_text() {
        const TAP: &str = "TAP version 13\nok 1 - a\n1..3\n# tests 3\n# pass 3\n# fail 0\n";
        const CARGO_FAIL: &str = "test result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
        let ok = call(Some(true), serde_json::json!({"command": "node --test"}));
        let c = block_chips(&entry(TAP, None, Some(2_000)), Some(&ok), 9_000);
        assert_eq!(c.result, BlockResult::Ok);
        assert_eq!(c.tests, Some(("3 passed".to_owned(), false)));
        assert_eq!(
            c.duration.as_deref(),
            Some("1.5 s"),
            "the call's duration wins"
        );
        assert!(!c.background);

        // No exact summary: no test chip.
        let c = block_chips(
            &entry("all tests passed!\n", None, Some(2_000)),
            Some(&ok),
            9_000,
        );
        assert_eq!(testparse::parse("all tests passed!\n", ""), None);
        assert_eq!(c.tests, None);

        let failed = call(Some(false), serde_json::json!({}));
        let c = block_chips(
            &entry(CARGO_FAIL, Some(101), Some(2_000)),
            Some(&failed),
            9_000,
        );
        assert_eq!(c.result, BlockResult::Failed("exit 101".to_owned()));
        assert_eq!(c.tests, Some(("1 failed \u{b7} 2 passed".to_owned(), true)));
        // A failed call without an exit code.
        let c = block_chips(&entry("", None, Some(2_000)), Some(&failed), 9_000);
        assert_eq!(c.result, BlockResult::Failed("failed".to_owned()));

        let mut t = entry("", None, Some(2_000));
        t.interrupted = true;
        assert_eq!(
            block_chips(&t, None, 9_000).result,
            BlockResult::Failed("interrupted".to_owned())
        );

        // Running: elapsed so far, no test chip yet.
        let bg = call(
            None,
            serde_json::json!({"command": "npm run dev", "run_in_background": true}),
        );
        let c = block_chips(&entry(TAP, None, None), Some(&bg), 4_000);
        assert_eq!(c.result, BlockResult::Running);
        assert_eq!(c.duration.as_deref(), Some("3.0 s"));
        assert_eq!(c.tests, None);
        assert!(c.background);
        // Without its call: the entry's own times.
        let c = block_chips(&entry("", Some(0), Some(1_250)), None, 9_000);
        assert_eq!(c.result, BlockResult::Ok);
        assert_eq!(c.duration.as_deref(), Some("250 ms"));
        assert_eq!(c.result_text(), Some("exit 0"));

        // Running past the spin limit: its end was lost; no spinner, no runaway elapsed time.
        let limit = crate::activity::SPIN_LIMIT_MS;
        let c = block_chips(&entry("", None, None), None, 1_000 + limit);
        assert_eq!(c.result, BlockResult::Lost);
        assert_eq!(c.duration, None);
        assert_eq!(c.result_text(), Some("no result"));
        assert_eq!(
            block_chips(&entry("", None, None), None, 999 + limit).result,
            BlockResult::Running
        );

        // A background command that started fine is still running: no "exit 0".
        let bg_ok = call(
            Some(true),
            serde_json::json!({"command": "npm run dev", "run_in_background": true}),
        );
        let c = block_chips(&entry("", None, Some(2_000)), Some(&bg_ok), 9_000);
        assert_eq!(c.result, BlockResult::Ok);
        assert_eq!(c.result_text(), None);
        assert_eq!(c.label("npm run dev"), "npm run dev, in background");
    }

    #[test]
    fn header_labels() {
        const CARGO_FAIL: &str = "test result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
        let failed = call(Some(false), serde_json::json!({}));
        let c = block_chips(
            &entry(CARGO_FAIL, Some(101), Some(2_000)),
            Some(&failed),
            9_000,
        );
        assert_eq!(
            c.label("cargo test"),
            "cargo test, exit 101, 1 failed \u{b7} 2 passed"
        );
        let c = block_chips(&entry("", None, None), None, 2_000);
        assert_eq!(c.label("sleep 30"), "sleep 30, running");
    }

    #[test]
    fn command_heads_and_exit_lines() {
        assert_eq!(command_head("ls"), ("ls", 0));
        assert_eq!(
            command_head("\ncat <<EOF > a.txt\nhello\nEOF\n"),
            ("cat <<EOF > a.txt", 2)
        );
        assert_eq!(command_head("  "), ("", 0));
        // The header's chip already says the exit code.
        assert_eq!(
            without_exit_line("Exit code 101\nrunning 3 tests\n", Some(101)),
            "running 3 tests\n"
        );
        assert_eq!(without_exit_line("Exit code 101", Some(101)), "");
        // Only a matching code, and only as the first line.
        assert_eq!(
            without_exit_line("Exit code 2\nx", Some(101)),
            "Exit code 2\nx"
        );
        assert_eq!(
            without_exit_line("x\nExit code 1", Some(1)),
            "x\nExit code 1"
        );
        assert_eq!(without_exit_line("Exit code 1\nx", None), "Exit code 1\nx");
    }

    #[test]
    fn middle_ellipsis() {
        assert_eq!(middle_truncate("abcdef", 6), "abcdef");
        assert_eq!(middle_truncate("abcdefgh", 5), "ab\u{2026}gh");
        assert_eq!(middle_truncate("héllo wörld", 4), "hé\u{2026}d");
        assert_eq!(middle_truncate("abc", 1), "\u{2026}");
    }

    #[test]
    fn files_list_height() {
        // Sized to the rows when they fit in 45% of the panel.
        assert!((files_list_h(3, 1000.0) - (3.0 * 25.0 + 12.0)).abs() < 1e-3);
        // Capped at 45% otherwise (the rest goes to the diff view), in whole rows: 17 rows fit
        // in 450.
        assert!((files_list_h(100, 1000.0) - (17.0 * 25.0 + 12.0)).abs() < 1e-3);
        // 45% of 190 is 85.5: two whole rows, not two and a half.
        assert!((files_list_h(5, 190.0) - (2.0 * 25.0 + 12.0)).abs() < 1e-3);
        // At least one row, even when 45% is less than that.
        assert!((files_list_h(5, 70.0) - 37.0).abs() < 1e-3);
        // Too short for a diff view: the list may use the whole panel.
        assert!((files_list_h(1, 40.0) - 37.0).abs() < 1e-3);
        assert!((files_list_h(10, 40.0) - 40.0).abs() < 1e-3);
        assert!(files_list_h(0, 0.0).abs() < 1e-3);
    }

    #[test]
    fn badges() {
        assert_eq!(file_badge(1, 0, Some(true)), "A");
        assert_eq!(file_badge(1, 3, Some(true)), "A");
        // Read, then rewritten with Write: the file existed, so modified.
        assert_eq!(file_badge(1, 0, Some(false)), "M");
        assert_eq!(file_badge(1, 3, Some(false)), "M");
        assert_eq!(file_badge(0, 2, Some(false)), "M");
        // The first call was evicted: never edited means added.
        assert_eq!(file_badge(2, 0, None), "A");
        assert_eq!(file_badge(1, 1, None), "M");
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
