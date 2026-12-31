//! Smaller panels: terminal blocks, files (with diffstats and the last diff) and the timeline.

use std::collections::HashMap;
use std::time::Duration;

use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Sense, pos2, vec2};
use glassbox_core::event::{EventKind, SessionKey};
use glassbox_core::loopwatch;
use glassbox_core::model::{DiffKind, Model, Session, TerminalEntry, ToolCall, Turn};
use glassbox_core::normalize::truncate_chars;
use glassbox_core::provider::ToolKind;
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
pub(crate) enum BlockResult {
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
    command_result(t.exit_code, t.interrupted, t.ended_ms.is_some(), call_ok)
}

/// [`block_result`] from its parts: the command's `exit_code`, whether it was `interrupted` or
/// has `ended`, and whether its call succeeded. The inspector's exit chip agrees with the
/// Terminal's through it.
pub(crate) fn command_result(
    exit_code: Option<i32>,
    interrupted: bool,
    ended: bool,
    call_ok: Option<bool>,
) -> BlockResult {
    if interrupted {
        return BlockResult::Failed("interrupted".to_owned());
    }
    match (exit_code, call_ok, ended) {
        (Some(0), ..) => BlockResult::Ok,
        (Some(code), ..) => BlockResult::Failed(format!("exit {code}")),
        (None, Some(false), _) => BlockResult::Failed("failed".to_owned()),
        (None, None, false) => BlockResult::Running,
        (None, ..) => BlockResult::Ok,
    }
}

/// [`block_result`] at `now_ms`: a command running for [`crate::activity::SPIN_LIMIT_MS`] or more
/// is [`BlockResult::Lost`], like the activity feed's stale rows.
fn current_result(t: &TerminalEntry, call: Option<&ToolCall>, now_ms: u64) -> BlockResult {
    match block_result(t, call.and_then(|c| c.ok)) {
        BlockResult::Running
            if now_ms.saturating_sub(t.started_ms) >= crate::activity::SPIN_LIMIT_MS
                || call.is_some_and(|c| !c.is_running(now_ms)) =>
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
            .layout_no_wrap(t.to_owned(), font.clone(), *theme::TEXT)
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
        *theme::FAINT,
    );
    let cmd_x = dollar.max.x;

    // Right group, in priority order: the result, the tests, the duration, then `bg`.
    let m = measuring(&p);
    let width = |item: &Item<'_>| match item {
        Item::Spinner => 14.0,
        Item::Chip(text, ..) => {
            theme::chip(&m, Pos2::ZERO, text, *theme::TEXT, *theme::TEXT).width()
        }
        Item::Text(text) => {
            m.layout_no_wrap((*text).to_owned(), theme::num(11.0), *theme::FAINT)
                .size()
                .x
                + CHIP_TEXT_PAD
        }
    };
    let result = match (&chips.result, chips.result_text()) {
        (BlockResult::Running, _) => Some(Item::Spinner),
        (BlockResult::Failed(_), Some(text)) => Some(Item::Chip(
            text,
            *theme::ERR,
            theme::tint(theme::ERR, theme::TINT_CHIP),
        )),
        (_, Some(text)) => Some(Item::Chip(text, *theme::FAINT, Color32::TRANSPARENT)),
        (_, None) => None,
    };
    let tests = chips.tests.as_ref().map(|(text, failed)| {
        let c = if *failed { *theme::ERR } else { *theme::OK };
        Item::Chip(text, c, theme::tint(c, theme::TINT_CHIP))
    });
    let duration = chips.duration.as_deref().map(Item::Text);
    let background = chips
        .background
        .then_some(Item::Chip("bg", *theme::DIM, *theme::SURFACE_3));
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
                *theme::ACCENT,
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
                    *theme::FAINT,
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
            *theme::FAINT,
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
        m.layout_no_wrap(s.clone(), theme::caption(), *theme::FAINT)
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
        *theme::TEXT,
    );
    if let Some(s) = suffix {
        p.text(
            pos2(shown.max.x, cy),
            egui::Align2::LEFT_CENTER,
            s,
            theme::caption(),
            *theme::FAINT,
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
        .layout_no_wrap(label.to_owned(), theme::small(), *theme::DIM)
        .size()
        .x;
    vec2(w + 10.0, 20.0)
}

/// A copy button whose right edge centre is `right`: puts `text` on the clipboard and reads
/// "Copied ✓" for a moment.
pub(crate) fn copy_button(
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
            *theme::OK
        } else if resp.hovered() {
            *theme::TEXT
        } else {
            *theme::DIM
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
pub(crate) fn without_exit_line(text: &str, exit_code: Option<i32>) -> &str {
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
fn scrolled_key(ui: &egui::Ui) -> egui::Id {
    crate::view::scope(ui).with("glassbox_term_scrolled_to")
}

/// Key of a flag set while a selected block holds the terminal still (new commands do not
/// scroll it away); when the selection ends, the terminal goes back to following the newest.
fn held_key(ui: &egui::Ui) -> egui::Id {
    crate::view::scope(ui).with("glassbox_term_held")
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
    let scope = crate::view::scope(ui);
    let open_key = scope.with(("glassbox_term_open", t.id.as_str()));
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
        (without_exit_line(&t.stdout, t.exit_code), *theme::DIM),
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

    // Only the part in view: screen readers and automation go by this rectangle, and that of a
    // long output reaches over the panels above and below.
    let in_view = body
        .map(|b| b.intersect(ui.clip_rect()))
        .filter(Rect::is_positive);
    if let Some(b) = in_view {
        let resp = ui.interact(
            b,
            scope.with(("glassbox_term_body", t.id.as_str())),
            Sense::click(),
        );
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Select command"));
        if resp.clicked() {
            fx.actions.push(UiAction::SelectTool(t.id.clone()));
            // Already in view where it was clicked: scrolling would only jump (and unstick the
            // view from new output).
            let key = scrolled_key(ui);
            ui.data_mut(|d| d.insert_temp(key, t.id.clone()));
        }
    }
    if head_resp.clicked() {
        ui.data_mut(|d| d.insert_temp(open_key, !open));
    }

    let clip = ui.clip_rect();
    if ui.is_rect_visible(block) {
        let hovered = ui.rect_contains_pointer(block);
        let copy_cmd = scope.with(("glassbox_term_copy_cmd", t.id.as_str()));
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
                scope.with(("glassbox_term_copy_out", t.id.as_str())),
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
    let scrolled = scrolled_key(ui);
    if fx.selected == Some(t.id.as_str())
        && ui.data(|d| d.get_temp::<String>(scrolled)).as_deref() != Some(t.id.as_str())
    {
        let seen = clip.intersect(block).height().max(0.0);
        if seen < 0.5 * block.height().min(clip.height()) {
            ui.scroll_to_rect(block, None);
        }
        ui.data_mut(|d| d.insert_temp(scrolled, t.id.clone()));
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
        crate::view::scope(ui).with(("glassbox_term_sticky", t.id.as_str())),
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

/// The terminal panel's count: `1 command`, `12 commands`, or `latest 200 of 537` once older
/// commands (`seen` in all) are no longer kept.
fn terminal_meta(kept: usize, seen: usize) -> String {
    if seen > kept {
        format!("latest {kept} of {seen}")
    } else if kept == 1 {
        "1 command".to_owned()
    } else {
        format!("{kept} commands")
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
    let scrolled = scrolled_key(ui);
    if ui.data(|d| d.get_temp::<String>(scrolled)).as_deref() != fx.selected {
        ui.data_mut(|d| d.remove_temp::<String>(scrolled));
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
    // The model keeps the latest commands only: say so once older ones were let go.
    let seen: usize = model
        .sessions()
        .values()
        .filter(|s| filter.is_none_or(|f| *f == s.key))
        .map(|s| s.shell_commands as usize)
        .sum();
    let meta = terminal_meta(n, seen);
    crate::chrome::bar_meta(ui, bar, bar.max.x, &meta, *theme::FAINT);
    let clock = TermClock {
        now_ms: if replaying {
            model.ts_span().map_or(fx.now_ms, |(_, last)| last)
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
        theme::with_opacity(theme::WELL, fx.opacity),
    );
    let mut child =
        ui.new_child(egui::UiBuilder::new().max_rect(content.shrink2(vec2(theme::PAD, 6.0))));
    child.set_clip_rect(content.shrink(1.0).intersect(ui.clip_rect()));
    let mut spinning = false;
    // A selected command's block stays in view while newer ones arrive (it is the inspector's);
    // once the selection ends, the terminal follows the newest again.
    let hold = fx.selected.is_some_and(|id| wanted.contains(id));
    let held = held_key(ui);
    let was_held = ui.data(|d| d.get_temp::<bool>(held)).unwrap_or(false);
    if hold != was_held {
        ui.data_mut(|d| d.insert_temp(held, hold));
    }
    egui::ScrollArea::vertical()
        .id_salt("terminal_scroll")
        .auto_shrink([false, false])
        .stick_to_bottom(!hold)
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
            if was_held && !hold {
                ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
            }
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
    crate::chrome::bar_meta(ui, bar, bar.max.x, &meta, *theme::FAINT);

    // Whether the earliest retained call that changed each file created it (keyed by
    // `file_key`).
    let mut first_new: HashMap<&str, bool> = HashMap::new();
    for c in model.tool_calls() {
        if let Some(k) = &c.target_key {
            first_new.entry(k.as_str()).or_insert(c.new_file);
        }
    }

    // The file of the selected `Edit` / `Write` call (the inspector's), ringed in the list.
    let inspected = fx
        .selected
        .and_then(|id| model.tool(id))
        .and_then(|t| t.target_key.as_deref());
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
                if inspected.is_some_and(|k| k == glassbox_core::model::file_key(&f.path)) {
                    p.rect_stroke(
                        r,
                        CornerRadius::same(theme::CONTROL_ROUNDING),
                        egui::Stroke::new(1.0, theme::ACCENT),
                        egui::StrokeKind::Inside,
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
                    (*theme::OK, "Added")
                } else {
                    (*theme::FILE, "Modified")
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
                    *theme::TEXT,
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
                        *theme::FAINT,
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
                        DiffKind::Added => ("+", *theme::OK),
                        DiffKind::Removed => ("−", *theme::ERR),
                        DiffKind::Context => (" ", *theme::FAINT),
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

/// Tool families of the timeline's density bars (see [`family`]).
const FAMILIES: usize = 6;
/// Colour of each [`family`].
const FAMILY_COLORS: [theme::Token; FAMILIES] = [
    theme::FILE,
    theme::OK,
    theme::INFO,
    theme::SCENE,
    theme::AGENT,
    theme::FAINT_DECOR,
];
/// Width of one density bucket on the track.
const BUCKET_W: f32 = 2.0;
/// Idle gaps longer than this collapse to a break on the track.
const GAP_COMPRESS_MS: u64 = 20_000;
/// Width of a collapsed idle gap's break mark.
const BREAK_W: f32 = 6.0;
/// Clear track either side of a break, so the chapter that usually follows a pause stays legible.
const BREAK_PAD: f32 = 3.0;
/// Idle gaps closer than this (a lone event between two pauses) collapse into one break, with the
/// event drawn on it: two breaks would sit flush, the event lost between them.
const GAP_JOIN_MS: u64 = 1_000;
/// Density bars are scaled against at least this many tool starts per bucket, so a lone call is
/// about half height and bursts stand out.
const PEAK_FLOOR: u32 = 4;
/// Hovering snaps to tool starts and failures this close to the pointer.
const SNAP_PX: f32 = 6.0;
/// Releasing a scrub this close to the track's right end goes live.
const GO_LIVE_PX: f32 = 6.0;
/// The right label's slot grows in steps of this, so ticking digits don't rescale the track.
const LABEL_STEP: f32 = 16.0;
/// Calls covering the hovered time listed in the readout.
const MAX_SPANS: usize = 2;
/// Below this width the timeline drops the speed button, right label, chapters and captions.
const NARROW_W: f32 = 420.0;
/// Below this track width the density bars are one colour.
const MONO_TRACK_W: f32 = 300.0;
/// Height of the running-call lane at the bottom of the track.
const LANE_H: f32 = 3.0;
/// Running calls drawn as lanes (the newest).
const MAX_RUNNING_LANES: usize = 20;
/// Characters of a prompt shown when hovering its chapter diamond.
const CHAPTER_PROMPT_CHARS: usize = 60;
/// Smallest distance between two time captions.
const CAPTION_GAP: f32 = 56.0;
/// Caption steps tried, smallest first, in seconds.
const CAPTION_STEPS_S: [u64; 13] = [
    10, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 21_600, 43_200, 86_400,
];

/// The timeline family of `tool`, which picks its density colour: 0 file changes ([`theme::FILE`]),
/// 1 shell (OK), 2 reading and searching (INFO), 3 MCP and scene tools (SCENE), 4 subagents
/// (AGENT), 5 anything else (FAINT_DECOR).
pub fn family(tool: &str) -> usize {
    // GlassBox's own tools, via Claude Code or the MCP server itself.
    let own = tool
        .strip_prefix("mcp__")
        .and_then(|r| r.split_once("__"))
        .filter(|(server, _)| *server == "glassbox" || server.ends_with("_glassbox"))
        .map(|(_, t)| t);
    // GlassBox's own tools and the Claude Code helpers that are not their kind, then by kind.
    match own.unwrap_or(tool) {
        "code_show" => return 0,
        "scene_apply" | "preview_write" | "status_note" => return 3,
        _ if own.is_some() => return 3,
        "BashOutput" | "KillShell" | "KillBash" => return 1,
        "ToolSearch" => return 2,
        _ => {}
    }
    match ToolKind::of(tool) {
        ToolKind::Edit | ToolKind::Write => 0,
        ToolKind::Shell => 1,
        ToolKind::Read | ToolKind::Fetch | ToolKind::Search => 2,
        ToolKind::Mcp | ToolKind::Browse => 3,
        ToolKind::Agent => 4,
        ToolKind::Plan | ToolKind::Other => 5,
    }
}

/// Maps event time to x on the timeline track (0 at its left end) and back. Time runs linearly,
/// except that idle gaps over 20 s (no events and no tool call running) collapse to a
/// [`BREAK_W`] break with [`BREAK_PAD`] of clearance either side, so a session with a long pause
/// still shows its work.
#[derive(Clone, Debug, PartialEq)]
pub struct TimeMap {
    /// (time, x) knots, strictly increasing in both; at least two.
    knots: Vec<(u64, f32)>,
    /// x ranges of the drawn breaks, left to right.
    breaks: Vec<(f32, f32)>,
    /// (start, end) times of the collapsed gaps, matching `breaks`.
    gaps: Vec<(u64, u64)>,
}

/// Parts of the gap `a..b` that no interval of `busy` (sorted, disjoint) covers.
fn uncovered(a: u64, b: u64, busy: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut cursor = a;
    let first = busy.partition_point(|(_, e)| *e <= a);
    for &(s, e) in busy[first..].iter().take_while(|(s, _)| *s < b) {
        if s > cursor {
            out.push((cursor, s));
        }
        cursor = cursor.max(e);
    }
    if b > cursor {
        out.push((cursor, b));
    }
    out
}

impl TimeMap {
    /// The map of a `width` track over the events at `timestamps` (any order). Gaps overlapping
    /// an `active` (start, end) interval, a tool call that was running, stay linear where the
    /// call ran. Gaps under [`GAP_JOIN_MS`] apart join. When gaps are too many to all fit as
    /// breaks, only the longest collapse.
    pub fn new(mut timestamps: Vec<u64>, active: &[(u64, u64)], width: f32) -> TimeMap {
        timestamps.sort_unstable();
        timestamps.dedup();
        let width = width.max(1.0);
        let t0 = timestamps.first().copied().unwrap_or(0);
        let t1 = timestamps.last().copied().unwrap_or(0).max(t0 + 1);
        let linear = TimeMap {
            knots: vec![(t0, 0.0), (t1, width)],
            breaks: Vec::new(),
            gaps: Vec::new(),
        };
        // Running calls, clipped to the span and merged.
        let mut busy: Vec<(u64, u64)> = active
            .iter()
            .map(|&(a, b)| (a.max(t0), b.min(t1)))
            .filter(|(a, b)| a < b)
            .collect();
        busy.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(busy.len());
        for (a, b) in busy {
            match merged.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        let mut gaps: Vec<(u64, u64)> = Vec::new();
        for (a, b) in timestamps
            .windows(2)
            .filter(|w| w[1] - w[0] > GAP_COMPRESS_MS)
            .flat_map(|w| uncovered(w[0], w[1], &merged))
            .filter(|(a, b)| b - a > GAP_COMPRESS_MS)
        {
            match gaps.last_mut() {
                Some(last) if a.saturating_sub(last.1) < GAP_JOIN_MS => last.1 = b,
                _ => gaps.push((a, b)),
            }
        }
        let slot = BREAK_W + 2.0 * BREAK_PAD;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let max_breaks = (width * 0.4 / slot) as usize;
        if gaps.len() > max_breaks {
            gaps.sort_unstable_by_key(|(a, b)| std::cmp::Reverse(b - a));
            gaps.truncate(max_breaks);
            gaps.sort_unstable();
        }
        let gap_ms: u64 = gaps.iter().map(|(a, b)| b - a).sum();
        let active_ms = (t1 - t0).saturating_sub(gap_ms);
        #[allow(clippy::cast_precision_loss)]
        let room = width - gaps.len() as f32 * slot;
        if gaps.is_empty() || active_ms == 0 || room < 1.0 {
            return linear;
        }
        #[allow(clippy::cast_precision_loss)]
        let rate = f64::from(room) / active_ms as f64;
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let px = |ms: u64| (ms as f64 * rate) as f32;
        let mut knots = vec![(t0, 0.0)];
        let mut breaks = Vec::with_capacity(gaps.len());
        let (mut t, mut x) = (t0, 0.0);
        for &(a, b) in &gaps {
            if a > t {
                x += px(a - t);
                knots.push((a, x));
            }
            breaks.push((x + BREAK_PAD, x + BREAK_PAD + BREAK_W));
            x += slot;
            knots.push((b, x));
            t = b;
        }
        if t1 > t {
            knots.push((t1, width));
        } else if let Some(last) = knots.last_mut() {
            last.1 = width;
        }
        TimeMap {
            knots,
            breaks,
            gaps,
        }
    }

    /// x of time `ts` (clamped to the mapped span).
    pub fn x_of(&self, ts: u64) -> f32 {
        let i = self.knots.partition_point(|k| k.0 <= ts);
        if i == 0 {
            return self.knots[0].1;
        }
        let Some(&(tb, xb)) = self.knots.get(i) else {
            return self.width();
        };
        let (ta, xa) = self.knots[i - 1];
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let f = ((ts - ta) as f64 / (tb - ta) as f64) as f32;
        xa + f * (xb - xa)
    }

    /// Time at `x` (clamped to the track), the inverse of [`TimeMap::x_of`].
    pub fn ts_of(&self, x: f32) -> u64 {
        let i = self.knots.partition_point(|k| k.1 <= x);
        if i == 0 {
            return self.knots[0].0;
        }
        let Some(&(tb, xb)) = self.knots.get(i) else {
            return self.knots[self.knots.len() - 1].0;
        };
        let (ta, xa) = self.knots[i - 1];
        let f = f64::from((x - xa) / (xb - xa));
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let dt = ((tb - ta) as f64 * f).round() as u64;
        ta + dt
    }

    /// Width of the mapped track.
    pub fn width(&self) -> f32 {
        self.knots[self.knots.len() - 1].1
    }

    /// First and last mapped times.
    pub fn span(&self) -> (u64, u64) {
        (self.knots[0].0, self.knots[self.knots.len() - 1].0)
    }

    /// x ranges of the collapsed gaps, left to right.
    pub fn breaks(&self) -> &[(f32, f32)] {
        &self.breaks
    }

    /// Whether `x` lies within `margin` of a break.
    fn near_break(&self, x: f32, margin: f32) -> bool {
        self.breaks
            .iter()
            .any(|(a, b)| x >= a - margin && x <= b + margin)
    }

    /// The collapsed gap (start and end time) whose break, clearance included, covers `x`.
    fn gap_at(&self, x: f32) -> Option<(u64, u64)> {
        self.breaks
            .iter()
            .zip(&self.gaps)
            .find(|((a, b), _)| x >= a - BREAK_PAD && x <= b + BREAK_PAD)
            .map(|(_, g)| *g)
    }
}

/// A real failure on the timeline (see [`loud_failure`]).
#[derive(Clone, Debug, PartialEq)]
struct Notch {
    /// When the call failed.
    ts: u64,
    /// What failed: the call's summary (a shell command), else its tool.
    label: String,
}

/// `N` of an error text that starts with `Exit code N` (Claude Code's shell failures).
fn preview_exit_code(preview: &str) -> Option<i32> {
    let first = preview.lines().next()?.trim();
    first.strip_prefix("Exit code ")?.trim().parse().ok()
}

/// Whether `c` failed for real: not running or fine, not an interrupted command, and not the
/// expected non-zero exit of a `grep`-like command ([`loopwatch::expected_nonzero`]). `term` is
/// its shell output, when retained.
fn loud_failure(c: &ToolCall, term: Option<&TerminalEntry>) -> bool {
    if c.ok != Some(false) || term.is_some_and(|t| t.interrupted) {
        return false;
    }
    let command = term
        .map(|t| t.command.as_str())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| c.input.get("command").and_then(serde_json::Value::as_str));
    let exit = term
        .and_then(|t| t.exit_code)
        .or_else(|| preview_exit_code(&c.output_preview));
    !command.is_some_and(|cmd| loopwatch::expected_nonzero(cmd, exit))
}

/// What the track's cached contents were built from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CacheKey {
    last_seq: u64,
    /// Track width, whole points.
    width: u32,
    /// Time of the oldest retained event, and of the track's right end: the newest event, or
    /// the live edge (whole seconds) while calls run.
    window: (u64, u64),
}

/// The timeline track's contents, rebuilt only when events arrive (or are evicted) or the track
/// resizes, not per frame.
struct TrackCache {
    key: CacheKey,
    map: TimeMap,
    /// Tool starts per [`family`], one bucket per [`BUCKET_W`] of track.
    buckets: Vec<[u16; FAMILIES]>,
    /// Largest bucket total (at least [`PEAK_FLOOR`]).
    peak: u32,
    /// Real failures within the window, oldest first.
    notches: Vec<Notch>,
    /// Finished calls that ran longer than an idle gap, as (start, end, [`family`]), so the
    /// quiet stretch they kept linear is explained.
    long_calls: Vec<(u64, u64, usize)>,
}

/// A call's label on the timeline: its summary's first line (a shell command), else its tool.
fn call_label(c: &ToolCall) -> String {
    let summary = c.summary.lines().next().unwrap_or("").trim();
    if summary.is_empty() {
        crate::activity::display_tool_name(&c.tool)
    } else {
        truncate_chars(summary, 40)
    }
}

/// When `c` stopped running as far as the track is concerned: its end; for a call still
/// running, the track's right end `edge` (unless it started over
/// [`crate::activity::SPIN_LIMIT_MS`] earlier and probably lost its end); else its start.
fn call_end(c: &ToolCall, edge: u64) -> u64 {
    match c.ended_ms {
        Some(end) => end,
        None if c.is_running(edge) => edge.max(c.started_ms),
        None => c.started_ms,
    }
}

impl TrackCache {
    fn build(model: &Model, key: CacheKey) -> TrackCache {
        #[allow(clippy::cast_precision_loss)]
        let width = key.width as f32;
        let events = model.events();
        let ends = events.iter().map(|e| e.ts_ms).chain([key.window.1]);
        // Time a call spends running is not idle, however quiet the events are.
        let active: Vec<(u64, u64)> = model
            .tool_calls()
            .iter()
            .map(|c| (c.started_ms, call_end(c, key.window.1)))
            .filter(|(a, b)| b.saturating_sub(*a) > GAP_COMPRESS_MS)
            .collect();
        let map = TimeMap::new(ends.collect(), &active, width);
        let long_calls = model
            .tool_calls()
            .iter()
            .filter_map(|c| {
                let end = c.ended_ms?;
                (end.saturating_sub(c.started_ms) > GAP_COMPRESS_MS
                    && end >= key.window.0
                    && c.started_ms <= key.window.1)
                    .then(|| (c.started_ms, end, family(&c.tool)))
            })
            .collect();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = ((width / BUCKET_W).ceil() as usize).max(1);
        let mut cache = TrackCache {
            key,
            map,
            buckets: vec![[0u16; FAMILIES]; n],
            peak: PEAK_FLOOR,
            notches: Vec::new(),
            long_calls,
        };
        for e in events {
            if let EventKind::ToolStart { tool, .. } = &e.kind {
                let i = cache.bucket_of(e.ts_ms);
                let slot = &mut cache.buckets[i][family(tool)];
                *slot = slot.saturating_add(1);
            }
        }
        cache.peak = cache
            .buckets
            .iter()
            .map(|b| b.iter().map(|v| u32::from(*v)).sum::<u32>())
            .max()
            .unwrap_or(0)
            .max(PEAK_FLOOR);
        let terms: HashMap<&str, &TerminalEntry> = model
            .terminal()
            .iter()
            .map(|t| (t.id.as_str(), t))
            .collect();
        let window = key.window.0..=key.window.1;
        cache.notches = model
            .tool_calls()
            .iter()
            .filter(|c| loud_failure(c, terms.get(c.id.as_str()).copied()))
            .map(|c| Notch {
                ts: c.ended_ms.unwrap_or(c.started_ms),
                label: call_label(c),
            })
            .filter(|n| window.contains(&n.ts))
            .collect();
        cache
    }

    /// The density bucket of time `ts`.
    fn bucket_of(&self, ts: u64) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let i = (self.map.x_of(ts) / BUCKET_W) as usize;
        i.min(self.buckets.len().saturating_sub(1))
    }

    /// Whether bucket `i` holds tool starts or failures.
    fn busy_bucket(&self, i: usize) -> bool {
        self.buckets
            .get(i)
            .is_some_and(|b| b.iter().any(|v| *v > 0))
            || self.notches.iter().any(|n| self.bucket_of(n.ts) == i)
    }

    /// The bucket the hover readout describes at `x`: the nearest within [`SNAP_PX`] that holds
    /// tool starts or failures.
    fn snap(&self, x: f32) -> Option<usize> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let at = (x.max(0.0) / BUCKET_W) as usize;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let reach = (SNAP_PX / BUCKET_W).ceil() as usize;
        (0..=reach).find_map(|d| {
            [at.checked_sub(d), at.checked_add(d)]
                .into_iter()
                .flatten()
                .find(|i| *i < self.buckets.len() && self.busy_bucket(*i))
        })
    }
}

/// When the live pulse next needs a frame, `age` after the newest event arrived: every indicator
/// frame while its [`motion::PULSE_CYCLES`] run (under Reduce Motion, whose ring is still, once
/// at their end), then never: afterwards the dot is static.
fn pulse_wake(age: Duration, reduce_motion: bool) -> Option<Duration> {
    let left = motion::PULSE_TOTAL
        .checked_sub(age)
        .filter(|d| !d.is_zero())?;
    Some(if reduce_motion { left } else { Duration::ZERO })
}

/// The timeline's right label while live: how long the recorded events span, how many there are
/// and, only when usage was reported, the cost (`4m 12s · 77 events · ~$0.41`).
fn live_label(span_ms: u64, events: usize, cost_usd: Option<f64>) -> String {
    let count = if events == 1 {
        "1 event".to_owned()
    } else {
        format!("{events} events")
    };
    let mut s = format!(
        "{} \u{b7} {count}",
        crate::activity::format_duration(span_ms)
    );
    if let Some(c) = cost_usd {
        s.push_str(&format!(" \u{b7} ~${c:.2}"));
    }
    s
}

/// A time caption: `−30s`, `−5m`, `−2h`, `−1h30m`.
fn caption_text(ago_ms: u64) -> String {
    let s = ago_ms / 1000;
    if s < 60 {
        format!("\u{2212}{s}s")
    } else if s < 3600 {
        format!("\u{2212}{}m", s / 60)
    } else if s.is_multiple_of(3600) {
        format!("\u{2212}{}h", s / 3600)
    } else {
        format!("\u{2212}{}h{}m", s / 3600, (s % 3600) / 60)
    }
}

/// Time captions under the track, as (x, text): `now` at the right end when the track ends at
/// most a minute ago, and up to three marks a round time before `now_ms` that clear the breaks
/// and each other.
fn captions(map: &TimeMap, now_ms: u64) -> Vec<(f32, String)> {
    let (t0, t1) = map.span();
    let w = map.width();
    let mut out = Vec::new();
    if now_ms.saturating_sub(t1) < 60_000 {
        out.push((w, "now".to_owned()));
    }
    for step in CAPTION_STEPS_S {
        let step_ms = step * 1000;
        if (t1 - t0) / step_ms > 2000 {
            continue;
        }
        let mut picks: Vec<(f32, String)> = Vec::new();
        // Nothing is placed after the track's end, so start at the first mark on it.
        let mut ago = now_ms.saturating_sub(t1).div_ceil(step_ms).max(1) * step_ms;
        let mut crowded = false;
        while let Some(ts) = now_ms.checked_sub(ago) {
            if ts < t0 {
                break;
            }
            if ts <= t1 {
                let x = map.x_of(ts);
                let spaced = picks.last().is_none_or(|(px, _)| px - x >= CAPTION_GAP);
                if !spaced {
                    crowded = true;
                    break;
                }
                if x > 18.0 && x < w - 36.0 && !map.near_break(x, 4.0) {
                    picks.push((x, caption_text(ago)));
                }
            }
            ago += step_ms;
        }
        if !crowded && !picks.is_empty() && picks.len() <= 3 {
            out.extend(picks);
            break;
        }
    }
    out
}

/// The hover readout of the track: when, what started there and what failed, e.g.
/// `2m 10s ago · 3 Edit, 1 Bash (failed: cargo build)`, then one line per call running across
/// that time (`spans`).
fn readout_text(when: &str, counts: &[(String, u32)], failed: &[&str], spans: &[String]) -> String {
    let mut s = when.to_owned();
    if counts.is_empty() {
        if spans.is_empty() {
            s.push_str(" \u{b7} no tool calls");
        }
    } else {
        let shown: Vec<String> = counts
            .iter()
            .take(3)
            .map(|(name, n)| format!("{n} {name}"))
            .collect();
        s.push_str(" \u{b7} ");
        s.push_str(&shown.join(", "));
        let rest: u32 = counts.iter().skip(3).map(|(_, n)| n).sum();
        if rest > 0 {
            s.push_str(&format!(", {rest} more"));
        }
    }
    match failed {
        [] => {}
        [one] => s.push_str(&format!(" (failed: {one})")),
        [.., last] => s.push_str(&format!(" ({} failed, last: {last})", failed.len())),
    }
    for span in spans {
        s.push('\n');
        s.push_str(span);
    }
    s
}

/// When a hovered moment was: "now" within a second, else its time of day and how long ago,
/// e.g. `14:02:10 · 2m 10s ago`.
fn when_label(ago_ms: u64, ts_ms: u64) -> String {
    if ago_ms < 1000 {
        "now".to_owned()
    } else {
        format!(
            "{} \u{b7} {} ago",
            crate::activity::clock_hms(ts_ms),
            crate::activity::format_duration(ago_ms)
        )
    }
}

/// The hover readout at `x` on the track (see [`readout_text`]) and where its ghost cursor
/// goes: snapped to the nearest bucket with tool starts or failures (within [`SNAP_PX`]), it
/// reads that bucket's counts, so it always agrees with the bar under the cursor, plus the calls
/// running across it. Over a collapsed gap it says how long the pause lasted.
fn readout(model: &Model, cache: &TrackCache, x: f32, now_ms: u64) -> (f32, String) {
    let map = &cache.map;
    if let Some((from, to)) = map.gap_at(x) {
        let text = format!(
            "Idle for {}, until {} ago",
            crate::activity::format_duration(to - from),
            crate::activity::format_duration(now_ms.saturating_sub(to))
        );
        return (x, text);
    }
    let bucket = cache.snap(x);
    #[allow(clippy::cast_precision_loss)]
    let cursor = bucket.map_or(x, |i| ((i as f32 + 0.5) * BUCKET_W).min(map.width()));
    let ts = map.ts_of(cursor);
    let here = bucket.unwrap_or_else(|| cache.bucket_of(ts));
    let mut counts: Vec<(String, u32)> = Vec::new();
    if bucket.is_some() {
        for e in model.events() {
            let EventKind::ToolStart { tool, .. } = &e.kind else {
                continue;
            };
            if cache.bucket_of(e.ts_ms) != here {
                continue;
            }
            let name = crate::activity::display_tool_name(tool);
            match counts.iter_mut().find(|(n, _)| *n == name) {
                Some(entry) => entry.1 += 1,
                None => counts.push((name, 1)),
            }
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let failed: Vec<&str> = cache
        .notches
        .iter()
        .filter(|n| bucket.is_some() && cache.bucket_of(n.ts) == here)
        .map(|n| n.label.as_str())
        .collect();
    // Calls that started earlier and were still running at `ts`, newest first.
    let edge = cache.key.window.1;
    let spans: Vec<String> = model
        .tool_calls()
        .iter()
        .rev()
        .filter(|c| {
            c.started_ms <= ts && call_end(c, edge) >= ts && cache.bucket_of(c.started_ms) != here
        })
        .take(MAX_SPANS)
        .map(|c| {
            if c.is_running(now_ms) {
                format!(
                    "running: {} \u{b7} {}",
                    call_label(c),
                    crate::activity::format_duration(now_ms.saturating_sub(c.started_ms))
                )
            } else {
                format!(
                    "during: {} ({})",
                    call_label(c),
                    crate::activity::format_duration(
                        call_end(c, edge).saturating_sub(c.started_ms)
                    )
                )
            }
        })
        .collect();
    let text = readout_text(
        &when_label(now_ms.saturating_sub(ts), ts),
        &counts,
        &failed,
        &spans,
    );
    (cursor, text)
}

/// Hover text of a prompt's chapter diamond: the prompt's start and how the turn went.
fn chapter_tip(t: &Turn) -> String {
    let prompt = t.prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let prompt = if prompt.is_empty() {
        "(empty prompt)".to_owned()
    } else {
        truncate_chars(&prompt, CHAPTER_PROMPT_CHARS)
    };
    let tools = if t.tools == 1 {
        "1 tool call".to_owned()
    } else {
        format!("{} tool calls", t.tools)
    };
    let failed = if t.failed > 0 {
        format!(", {} failed", t.failed)
    } else {
        String::new()
    };
    let outcome = match t.end_ms {
        None => format!("Running \u{b7} {tools} so far{failed}"),
        Some(end) => format!(
            "Done in {} \u{b7} {tools}{failed}",
            crate::activity::format_duration(end.saturating_sub(t.prompt_ts))
        ),
    };
    format!("{prompt}\n{outcome}\nClick to replay from this prompt")
}

/// Calls still running at `now_ms` (started under [`crate::activity::SPIN_LIMIT_MS`] ago; older
/// ones probably lost their end), newest first, at most [`MAX_RUNNING_LANES`].
fn running_calls(model: &Model, now_ms: u64) -> Vec<&ToolCall> {
    model
        .tool_calls()
        .iter()
        .rev()
        .filter(|c| c.is_running(now_ms))
        .take(MAX_RUNNING_LANES)
        .collect()
}

/// What the track asks the timeline to do.
enum TrackAction {
    GoLive,
    /// Replay, paused, from this sequence number.
    ReplayAt(u64),
}

/// Everything the track needs besides its cache.
struct TrackView<'a> {
    track: Rect,
    /// The timeline strip (captions and notches reach beyond the track).
    strip: Rect,
    /// Running calls, newest first.
    running: Vec<&'a ToolCall>,
    model: &'a Model,
    /// The playhead's event time.
    head_ts: u64,
    live: bool,
    /// Chapters and captions are dropped.
    narrow: bool,
    now_ms: u64,
    opacity: f32,
}

/// Paints the track (density, breaks, running and long-call lanes, notches, chapters, playhead,
/// hover cursor) and handles scrubbing and chapter clicks.
#[allow(clippy::too_many_lines)]
fn track_ui(ui: &egui::Ui, v: &TrackView<'_>, cache: &TrackCache) -> Option<TrackAction> {
    let TrackView { track, model, .. } = *v;
    let painter = ui.painter_at(v.strip);
    let map = &cache.map;
    let at = |ts: u64| track.min.x + map.x_of(ts);
    let head_x = at(v.head_ts);

    // Density: stacked tool starts per family, sqrt-scaled so single events stay visible.
    let mono = track.width() < MONO_TRACK_W;
    let bottom = track.max.y - LANE_H;
    let max_h = track.height() - 6.0;
    for (i, b) in cache.buckets.iter().enumerate() {
        let total: u32 = b.iter().map(|v| u32::from(*v)).sum();
        if total == 0 {
            continue;
        }
        #[allow(clippy::cast_precision_loss)]
        let h = ((total as f32 / cache.peak as f32).sqrt() * max_h).max(2.0);
        #[allow(clippy::cast_precision_loss)]
        let x0 = track.min.x + i as f32 * BUCKET_W;
        let x1 = (x0 + BUCKET_W).min(track.max.x);
        let alpha = if !v.live && x0 > head_x { 0.3 } else { 0.8 };
        if mono {
            painter.rect_filled(
                Rect::from_min_max(pos2(x0, bottom - h), pos2(x1, bottom)),
                CornerRadius::ZERO,
                theme::FAINT_DECOR.gamma_multiply(alpha),
            );
            continue;
        }
        let mut y = bottom;
        for (f, n) in b.iter().enumerate() {
            if *n == 0 {
                continue;
            }
            #[allow(clippy::cast_precision_loss)]
            let seg = h * f32::from(*n) / total as f32;
            painter.rect_filled(
                Rect::from_min_max(pos2(x0, y - seg), pos2(x1, y)),
                CornerRadius::ZERO,
                FAMILY_COLORS[f].gamma_multiply(alpha),
            );
            y -= seg;
        }
    }

    // Collapsed idle gaps: the track is cut, and two short slashes mark the cut.
    let mid_y = track.center().y;
    for (a, b) in map.breaks() {
        let (x0, x1) = (track.min.x + a, track.min.x + b);
        painter.rect_filled(
            Rect::from_min_max(pos2(x0, track.min.y), pos2(x1, track.max.y)),
            CornerRadius::ZERO,
            theme::with_opacity(theme::PANEL, v.opacity),
        );
        let half = (x1 - x0) / 2.0;
        for dx in [0.5, half + 0.5] {
            painter.line_segment(
                [
                    pos2(x0 + dx, mid_y + 4.0),
                    pos2(x0 + dx + half - 1.0, mid_y - 4.0),
                ],
                egui::Stroke::new(1.2, theme::FAINT_DECOR),
            );
        }
    }

    // Long finished calls: a faint, thinner lane across the time they kept on the track.
    for &(a, b, f) in &cache.long_calls {
        painter.rect_filled(
            Rect::from_min_max(pos2(at(a), track.max.y - 2.0), pos2(at(b), track.max.y)),
            CornerRadius::ZERO,
            FAMILY_COLORS[f].gamma_multiply(0.3),
        );
    }

    // Running calls: a lane from their start to the live edge, faded past a replay's playhead
    // like the bars.
    for c in &v.running {
        let x0 = at(c.started_ms).min(track.max.x - 2.0);
        let alpha = if !v.live && x0 > head_x { 0.3 } else { 0.7 };
        painter.rect_filled(
            Rect::from_min_max(pos2(x0, track.max.y - LANE_H), track.max),
            CornerRadius::ZERO,
            FAMILY_COLORS[family(&c.tool)].gamma_multiply(alpha),
        );
    }

    // Chapters: one per prompt in the window.
    let (t0, t1) = map.span();
    let first = model.first_seq();
    let chapters: Vec<(f32, &Turn)> = if v.narrow {
        Vec::new()
    } else {
        model
            .turns()
            .iter()
            .filter(|t| !t.implicit && t.prompt_seq >= first && (t0..=t1).contains(&t.prompt_ts))
            .map(|t| (at(t.prompt_ts), t))
            .collect()
    };
    for (x, _) in &chapters {
        painter.vline(
            *x,
            track.y_range(),
            egui::Stroke::new(1.0, theme::DIM.gamma_multiply(0.6)),
        );
    }

    // Real failures: a tall red notch rising above the track, readable without colour.
    for n in &cache.notches {
        let x = at(n.ts);
        painter.rect_filled(
            Rect::from_min_max(
                pos2(x - 1.0, track.min.y - 5.0),
                pos2(x + 1.0, track.min.y + 3.0),
            ),
            CornerRadius::ZERO,
            theme::ERR,
        );
    }

    // Playhead: amber in a replay; live, the accent while calls run (it is their moving edge).
    let head_color = if !v.live {
        theme::WARN
    } else if v.running.is_empty() {
        theme::OK
    } else {
        theme::ACCENT
    };
    painter.line_segment(
        [
            pos2(head_x, track.min.y - 2.0),
            pos2(head_x, track.max.y + 2.0),
        ],
        egui::Stroke::new(2.0, head_color),
    );
    // On a chapter the diamond, in the playhead's colour, stands in for the knob.
    let on_chapter = |x: f32| (x - head_x).abs() < 5.0;
    if !chapters.iter().any(|(x, _)| on_chapter(*x)) {
        painter.circle_filled(pos2(head_x, track.min.y - 2.0), 3.0, head_color);
    }

    let mut action = None;
    let resp = ui.interact(
        track,
        ui.scope_id().with("tl_scrub"),
        Sense::click_and_drag(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, "Timeline"));
    let go_live_zone = |x: f32| x >= track.width() - GO_LIVE_PX;
    if (resp.dragged() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        let x = p.x - track.min.x;
        action = Some(if go_live_zone(x) {
            TrackAction::GoLive
        } else {
            let ts = map.ts_of(x);
            let seq = model
                .events()
                .iter()
                .rev()
                .find(|e| e.ts_ms <= ts)
                .map_or(first, |e| e.seq);
            TrackAction::ReplayAt(seq)
        });
    }
    if resp.hovered()
        && let Some(p) = resp.hover_pos()
    {
        let x = p.x - track.min.x;
        let text = if go_live_zone(x) {
            "Click to go live".to_owned()
        } else {
            let (cursor, text) = readout(model, cache, x, v.now_ms);
            painter.vline(
                track.min.x + cursor,
                track.y_range(),
                egui::Stroke::new(1.0, theme::TEXT.gamma_multiply(0.4)),
            );
            format!("{text}\nClick or drag to replay \u{b7} drag to the right end to go live")
        };
        resp.on_hover_text_at_pointer(text);
    }

    // Chapter diamonds, over the scrubber so they take the pointer.
    for (x, t) in chapters {
        let c = pos2(x, track.min.y);
        let r = Rect::from_center_size(c + vec2(0.0, 1.0), vec2(12.0, 14.0));
        let resp = ui.interact(
            r,
            ui.scope_id().with(("tl_chapter", t.prompt_seq)),
            Sense::click(),
        );
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!(
                    "Replay from prompt: {}",
                    truncate_chars(&t.prompt, CHAPTER_PROMPT_CHARS)
                ),
            )
        });
        let s = if resp.hovered() { 4.0 } else { 3.0 };
        let color = if on_chapter(x) {
            head_color
        } else {
            theme::TEXT
        };
        painter.add(egui::Shape::convex_polygon(
            vec![
                c + vec2(0.0, -s),
                c + vec2(s, 0.0),
                c + vec2(0.0, s),
                c + vec2(-s, 0.0),
            ],
            color,
            egui::Stroke::NONE,
        ));
        if resp.on_hover_text(chapter_tip(t)).clicked() {
            action = Some(TrackAction::ReplayAt(t.prompt_seq));
        }
    }

    // Time captions under the track.
    if !v.narrow {
        for (x, text) in captions(map, v.now_ms) {
            let right_end = x >= map.width() - 0.5;
            painter.text(
                pos2(track.min.x + x, track.max.y + 1.0),
                if right_end {
                    egui::Align2::RIGHT_TOP
                } else {
                    egui::Align2::CENTER_TOP
                },
                text,
                theme::caption(),
                *theme::FAINT,
            );
        }
    }
    action
}

/// The earliest and latest event time, `None` without events.
type TimeSpan = Option<(u64, u64)>;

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
    /// The track's contents, kept until events arrive or the track resizes.
    cache: Option<TrackCache>,
    /// Width of the right label's slot, and the strip width (whole points) it was sized for. It
    /// only grows while the strip keeps its width, so the track never rescales under the
    /// pointer as the label changes.
    label_slot: Option<(u32, f32)>,
    /// The model's [`Model::ts_span`], and the (first, last) seq it was taken at.
    span: Option<((u64, u64), TimeSpan)>,
}

impl Timeline {
    /// The earliest and latest event time of `model` (as the track spans them), rescanned only
    /// when events arrive or leave.
    fn span(&mut self, model: &Model) -> TimeSpan {
        let key = (model.first_seq(), model.last_seq());
        match self.span {
            Some((k, span)) if k == key => span,
            _ => {
                let span = model.ts_span();
                self.span = Some((key, span));
                span
            }
        }
    }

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

    /// Plays or pauses the replay; live, it starts from the first event.
    pub(crate) fn toggle_play(&mut self, model: &Model) {
        if self.replay_seq.is_none() {
            self.start_replay(model, model.first_seq());
        }
        self.playing = !self.playing;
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

    /// Rebuilds the track cache for a `width` track when events arrived or were evicted, the
    /// width changed or the track's `live_end` (while calls run) moved. Returns whether it
    /// rebuilt.
    fn refresh_cache(&mut self, model: &Model, width: f32, live_end: Option<u64>) -> bool {
        let events = model.events();
        let newest = events.back().map_or(0, |e| e.ts_ms);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let key = CacheKey {
            last_seq: model.last_seq(),
            width: width.round().max(1.0) as u32,
            window: (
                events.front().map_or(0, |e| e.ts_ms),
                newest.max(live_end.unwrap_or(0)),
            ),
        };
        if self.cache.as_ref().is_some_and(|c| c.key == key) {
            return false;
        }
        self.cache = Some(TrackCache::build(model, key));
        true
    }

    /// Draws the timeline strip: live toggle, play/pause, speed, and a time-based scrubber whose
    /// track tells the session's story: tool starts by family, running calls, failures, prompt
    /// chapters and collapsed idle gaps. Playback and the live pulse ask the frame clock for
    /// their frames.
    #[allow(clippy::too_many_lines)]
    pub fn ui(&mut self, ui: &mut egui::Ui, rect: Rect, model: &Model, fx: &mut FrameCtx) {
        let painter = ui.painter_at(rect);
        theme::card(&painter, rect, fx.opacity);
        if self.speed == 0 {
            self.speed = 1;
        }
        let inner = rect.shrink2(vec2(theme::PAD - 2.0, 0.0));
        if self.playing {
            fx.clock.want_in(Duration::ZERO, Class::Afterglow);
        }
        if inner.width() < 40.0 || inner.height() < 16.0 {
            return;
        }
        let cy = rect.center().y;
        let live = self.replay_seq.is_none();
        let (first, last) = (model.first_seq(), model.last_seq());
        let has_events = last > first;
        let narrow = inner.width() < NARROW_W;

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
                (*theme::OK, theme::OK.gamma_multiply(0.14), *theme::OK)
            } else if resp.hovered() {
                (*theme::TEXT, *theme::SURFACE_3, *theme::FAINT_DECOR)
            } else {
                (*theme::DIM, *theme::SURFACE_2, *theme::FAINT_DECOR)
            };
            theme::pill(&painter, pos2(x, cy), text, fg, bg, Some(dot));
            // A soft ring pulses from the dot when an event arrives: three cycles, then the dot
            // holds still. Reduce Motion shows a still ring for as long as the pulse would run.
            let age = fx
                .last_event_at
                .map(|t| fx.clock.now().saturating_duration_since(t));
            if live
                && has_events
                && let Some(age) = age
                && let Some(wake) = pulse_wake(age, fx.reduce_motion)
            {
                let center = pos2(r.min.x + 11.0, cy);
                if fx.reduce_motion {
                    painter.circle_stroke(
                        center,
                        6.0,
                        egui::Stroke::new(1.0, theme::OK.gamma_multiply(0.45)),
                    );
                } else if let Some(phase) = motion::pulse_phase(age) {
                    painter.circle_stroke(
                        center,
                        3.5 + phase * 5.0,
                        egui::Stroke::new(1.0, theme::OK.gamma_multiply(0.6 * (1.0 - phase))),
                    );
                }
                fx.clock.want_in(wake, Class::Indicator);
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
                self.toggle_play(model);
                if self.playing {
                    fx.clock.want_in(Duration::ZERO, Class::Afterglow);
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
                *theme::SURFACE_3
            } else {
                *theme::SURFACE_2
            };
            theme::pill(&painter, pos2(x, cy), &text, *theme::DIM, bg, None);
            if resp.clicked() {
                self.speed = if self.speed == 1 { 4 } else { 1 };
            }
            x = r.max.x + 10.0;
        }

        // While calls run, the track reaches to now (in whole seconds, ticking once a second)
        // so their lanes show how long they have been running.
        let running = running_calls(model, fx.now_ms);
        let live_end = (!running.is_empty()).then(|| fx.now_ms / 1000 * 1000);
        if live_end.is_some() {
            fx.clock.want_in(Duration::ZERO, Class::Ticker);
        }

        // Right label: the session's span, events and cost live; the playhead's distance from
        // the newest event in a replay.
        let (t0, t1) = match self.span(model) {
            Some((a, b)) => (a, b.max(live_end.unwrap_or(0)).max(a + 1)),
            None => (0, 1),
        };
        let events = model.events();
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
            let label = if !live {
                format!(
                    "\u{2212}{}",
                    crate::activity::format_duration(t1.saturating_sub(head_ts))
                )
            } else if has_events {
                // Not when a chat runs on another backend: its Anthropic-priced cost is wrong.
                let priced = model
                    .sessions()
                    .values()
                    .filter(|s| !model.is_retired(&s.key))
                    .all(Session::anthropic_priced);
                let cost = (priced && !model.usage_series().is_empty()).then(|| model.cost_shown());
                live_label(t1 - t0, events.len(), cost)
            } else {
                String::new()
            };
            let color = if live { *theme::FAINT } else { *theme::WARN };
            let galley = painter.layout_no_wrap(label, theme::num(11.0), color);
            // The slot fits the live label and the longest replay label alike.
            let replay =
                painter.layout_no_wrap("\u{2212}000m 00s".to_owned(), theme::num(11.0), color);
            let need = (galley.size().x.max(replay.size().x) / LABEL_STEP).ceil() * LABEL_STEP;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let strip_w = inner.width().round() as u32;
            let slot = match self.label_slot {
                Some((w, slot)) if w == strip_w => slot.max(need),
                _ => need,
            };
            self.label_slot = Some((strip_w, slot));
            // Only when the track keeps most of the strip.
            if slot <= inner.width() * 0.4 {
                if !galley.is_empty() {
                    // Level with the track, which sits above its captions.
                    let y = cy - 5.5 - galley.size().y / 2.0;
                    painter.galley(pos2(right - galley.size().x, y), galley, color);
                }
                right -= slot + 10.0;
            }
        }

        // Scrubber, with captions below it when there is room for them.
        let track = if narrow {
            Rect::from_min_max(pos2(x + 4.0, cy - 11.0), pos2(right - 4.0, cy + 11.0))
        } else {
            Rect::from_min_max(pos2(x + 4.0, cy - 14.0), pos2(right - 4.0, cy + 3.0))
        };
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
                *theme::FAINT,
            );
            return;
        }
        self.refresh_cache(model, track.width(), live_end);
        let Some(cache) = &self.cache else { return };
        let view = TrackView {
            track,
            strip: rect,
            running,
            model,
            head_ts,
            live,
            narrow,
            now_ms: fx.now_ms,
            opacity: fx.opacity,
        };
        match track_ui(ui, &view, cache) {
            Some(TrackAction::GoLive) => self.go_live(),
            Some(TrackAction::ReplayAt(seq)) => {
                self.start_replay(model, seq);
                self.playing = false;
            }
            None => {}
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
            kind: ToolKind::Shell,
            summary: String::new(),
            input,
            session: SessionKey::new("s"),
            agent: None,
            origin: Origin::Demo,
            started_ms: 1_000,
            start_seq: 0,
            ended_ms: ok.map(|_| 2_500),
            ok,
            output_preview: String::new(),
            duration_ms: ok.map(|_| 1_500),
            diffstat: None,
            target_key: None,
            new_file: false,
            detail: None,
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
    fn terminal_count_says_when_older_commands_were_let_go() {
        assert_eq!(terminal_meta(1, 1), "1 command");
        assert_eq!(terminal_meta(12, 12), "12 commands");
        assert_eq!(terminal_meta(200, 537), "latest 200 of 537");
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

    #[test]
    fn tool_families() {
        for (tool, f) in [
            ("Edit", 0),
            ("MultiEdit", 0),
            ("Write", 0),
            ("mcp__glassbox__code_show", 0),
            ("Bash", 1),
            ("PowerShell", 1),
            ("Read", 2),
            ("Grep", 2),
            ("Glob", 2),
            ("WebFetch", 2),
            ("mcp__blender__execute_code", 3),
            ("mcp__plugin_x_glassbox__scene_apply", 3),
            ("scene_apply", 3),
            ("mcp__glassbox__something_new", 3),
            ("Task", 4),
            ("Agent", 4),
            ("TodoWrite", 5),
            ("", 5),
        ] {
            assert_eq!(family(tool), f, "{tool}");
        }
    }

    fn tool_start(ts: u64, id: &str, tool: &str) -> Event {
        Event::new(
            ts,
            Origin::Demo,
            SessionKey::new("s"),
            EventKind::ToolStart {
                id: id.into(),
                tool: tool.into(),
                summary: String::new(),
                input: serde_json::json!({}),
            },
        )
    }

    #[test]
    fn track_cache_invalidates_on_new_events_and_width_only() {
        let mut m = Model::new(100);
        m.push(tool_start(1_000, "a", "Edit"));
        m.push(tool_start(2_000, "b", "Bash"));
        let mut t = Timeline::default();
        assert!(t.refresh_cache(&m, 500.0, None), "first build");
        assert!(!t.refresh_cache(&m, 500.0, None), "nothing changed");
        assert!(!t.refresh_cache(&m, 500.3, None), "same whole width");
        // Replaying and hovering change nothing the cache holds.
        t.start_replay(&m, 1);
        assert!(!t.refresh_cache(&m, 500.0, None));
        assert!(t.refresh_cache(&m, 520.0, None), "resized");
        m.push(tool_start(3_000, "c", "Read"));
        assert!(t.refresh_cache(&m, 520.0, None), "a new event");
        let cache = t.cache.as_ref().expect("built");
        assert_eq!(cache.buckets.len(), 260);
        let totals: [u32; FAMILIES] = cache.buckets.iter().fold([0; FAMILIES], |mut acc, b| {
            for (a, v) in acc.iter_mut().zip(b) {
                *a += u32::from(*v);
            }
            acc
        });
        assert_eq!(totals, [1, 1, 1, 0, 0, 0]);
        assert!(cache.buckets[0][0] == 1 && cache.buckets[259][2] == 1);
        // While calls run the track reaches the live edge, which moves in whole seconds.
        assert!(t.refresh_cache(&m, 520.0, Some(9_000)));
        assert!(!t.refresh_cache(&m, 520.0, Some(9_000)));
        let cache = t.cache.as_ref().expect("built");
        assert_eq!(cache.map.span(), (1_000, 9_000));
        // A live edge before the newest event changes nothing.
        assert!(t.refresh_cache(&m, 520.0, None));
        assert!(!t.refresh_cache(&m, 520.0, Some(2_000)));
    }

    #[test]
    fn time_map_compresses_idle_gaps() {
        // 10 s of work, a 90 s pause, 10 s more, then a 15 s pause (kept) and 5 s.
        let mut ts: Vec<u64> = (0..=10).map(|s| s * 1_000).collect();
        ts.extend((100..=110).map(|s| s * 1_000));
        ts.extend((125..=130).map(|s| s * 1_000));
        let map = TimeMap::new(ts.clone(), &[], 512.0);
        assert_eq!(map.span(), (0, 130_000));
        assert_eq!(map.breaks().len(), 1);
        // A 6 px break, with clear track either side of it.
        let (a, b) = map.breaks()[0];
        assert!((b - a - BREAK_W).abs() < 1e-3);
        assert!((a - map.x_of(10_000) - BREAK_PAD).abs() < 1e-3);
        assert!((map.x_of(100_000) - b - BREAK_PAD).abs() < 1e-3);
        assert_eq!(map.gap_at(a - 1.0), Some((10_000, 100_000)));
        assert_eq!(map.gap_at(b + 4.0), None);
        // The 40 s of activity (the 15 s pause included) share the other 500 px linearly.
        assert!((map.x_of(10_000) - 125.0).abs() < 0.01);
        assert!((map.x_of(130_000) - 512.0).abs() < 1e-3);
        assert!((map.x_of(125_000) - map.x_of(110_000) - 187.5).abs() < 0.01);
        // Monotonic, and x -> ts -> x round-trips within a pixel.
        let mut prev = -1.0;
        for t in (0..=130_000).step_by(250) {
            let x = map.x_of(t);
            assert!(x >= prev, "monotonic at {t}");
            prev = x;
        }
        let mut x = 0.0;
        while x <= 512.0 {
            assert!(
                (map.x_of(map.ts_of(x)) - x).abs() <= 1.0,
                "round trip at {x}"
            );
            x += 0.5;
        }
        // Clamped outside the span; unordered input is fine.
        assert!(map.x_of(500_000) <= 512.0);
        ts.reverse();
        assert_eq!(TimeMap::new(ts.clone(), &[], 512.0), map);
        // No gaps, or no events: linear.
        let lin = TimeMap::new(vec![0, 10_000], &[], 100.0);
        assert!(lin.breaks().is_empty() && (lin.x_of(5_000) - 50.0).abs() < 1e-3);
        assert_eq!(TimeMap::new(Vec::new(), &[], 100.0).span(), (0, 1));
        // More gaps than fit as breaks: only the longest collapse.
        let many: Vec<u64> = (0..100u64)
            .flat_map(|i| [i * 32_000 + i * i, i * 32_000 + i * i + 2_000])
            .collect();
        let narrow = TimeMap::new(many, &[], 120.0);
        assert_eq!(narrow.breaks().len(), 4);
        assert!((narrow.width() - 120.0).abs() < 1e-3);
        // A lone event between two pauses: one break, the event on it.
        let lone = TimeMap::new(vec![0, 5_000, 60_000, 120_000, 125_000], &[], 512.0);
        assert_eq!(lone.breaks().len(), 1);
        assert_eq!(lone.gap_at(lone.breaks()[0].0), Some((5_000, 120_000)));
        let (a, b) = lone.breaks()[0];
        let x = lone.x_of(60_000);
        assert!(a - BREAK_PAD <= x && x <= b + BREAK_PAD, "{x} on {a}..{b}");

        // A call running through the pause keeps it linear; one covering only part of it leaves
        // the rest to collapse when that is still over 20 s.
        let busy = TimeMap::new(ts.clone(), &[(10_000, 100_000)], 512.0);
        assert!(busy.breaks().is_empty());
        let part = TimeMap::new(ts.clone(), &[(10_000, 40_000)], 512.0);
        assert_eq!(part.gap_at(part.breaks()[0].0), Some((40_000, 100_000)));
        let most = TimeMap::new(ts, &[(15_000, 95_000)], 512.0);
        assert!(
            most.breaks().is_empty(),
            "5 s either side is not idle enough"
        );
    }

    #[test]
    fn long_running_call_keeps_its_lane() {
        // A shell call starts, then nothing for two minutes while it runs.
        let mut m = Model::new(100);
        m.push(tool_start(1_000, "a", "Read"));
        m.push(tool_start(2_000, "b", "Bash"));
        let mut t = Timeline::default();
        t.refresh_cache(&m, 600.0, Some(122_000));
        let cache = t.cache.as_ref().expect("built");
        assert!(cache.map.breaks().is_empty(), "running is not idle");
        let lane = cache.map.width() - cache.map.x_of(2_000);
        assert!(lane > 500.0, "the lane shows the two minutes: {lane}");
        // The readout over the lane names the call, not an idle gap.
        let (_, text) = readout(&m, cache, 400.0, 122_000);
        assert!(text.contains("running: Bash"), "{text}");
        assert!(!text.contains("Idle"), "{text}");
        // Once it has run past the spin limit it probably lost its end: no lane, no live edge,
        // and the quiet two minutes collapse after all.
        assert!(running_calls(&m, 2_000 + crate::activity::SPIN_LIMIT_MS - 1).len() == 1);
        assert!(running_calls(&m, 2_000 + crate::activity::SPIN_LIMIT_MS).is_empty());
        m.push(tool_start(
            2_000 + crate::activity::SPIN_LIMIT_MS + 60_000,
            "c",
            "Read",
        ));
        t.refresh_cache(&m, 600.0, None);
        let cache = t.cache.as_ref().expect("built");
        assert_eq!(cache.map.breaks().len(), 1);
    }

    /// Draws `t` once in a 1200 px strip at `now_ms`; returns the frame it asked for and the
    /// track width its cache was built for.
    fn draw_timeline(t: &mut Timeline, m: &Model, now_ms: u64) -> (Option<Class>, u32) {
        let ctx = egui::Context::default();
        let mut clock = motion::AnimClock::new(std::time::Instant::now(), now_ms);
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 48.0))),
                ..Default::default()
            },
            |ui| {
                let mut fx = FrameCtx {
                    now_ms,
                    time_s: 0.0,
                    clock: &mut clock,
                    reduce_motion: false,
                    last_event_at: None,
                    density: crate::settings::Density::default(),
                    opacity: 1.0,
                    selected: None,
                    actions: &mut actions,
                };
                let rect = ui.max_rect();
                t.ui(ui, rect, m, &mut fx);
            },
        );
        out.textures_delta.clear();
        let width = t.cache.as_ref().map_or(0, |c| c.key.width);
        (clock.pending().map(|(_, c)| c), width)
    }

    #[test]
    fn running_calls_tick_until_the_spin_limit() {
        let mut m = Model::new(100);
        m.push(tool_start(1_000, "a", "Bash"));
        let mut t = Timeline::default();
        let (wants, _) = draw_timeline(&mut t, &m, 61_000);
        assert_eq!(wants, Some(Class::Ticker), "the lane grows once a second");
        // A call that ran past the spin limit probably lost its end: no more frames.
        let lost = 1_000 + crate::activity::SPIN_LIMIT_MS;
        assert_eq!(draw_timeline(&mut t, &m, lost).0, None);
        assert_eq!(draw_timeline(&mut t, &m, lost + 3_600_000).0, None);
    }

    #[test]
    fn label_spans_events_that_arrived_late() {
        let mut m = Model::new(100);
        m.push(tool_start(60_000, "a", "Bash"));
        m.push(tool_start(61_000, "b", "Bash"));
        // Stamped a minute earlier, it arrives last (as usage reports do).
        m.push(tool_start(1_000, "c", "Read"));
        let mut t = Timeline::default();
        assert_eq!(t.span(&m), Some((1_000, 61_000)));
        m.push(tool_start(90_000, "d", "Read"));
        assert_eq!(t.span(&m), Some((1_000, 90_000)), "new events rescan");
        assert_eq!(t.span(&Model::new(100)), None);
    }

    #[test]
    fn track_keeps_its_width_across_labels() {
        let mut m = Model::new(100);
        for i in 0..40u64 {
            m.push(tool_start(1_000 + i * 9_000, &format!("c{i}"), "Read"));
        }
        let mut t = Timeline::default();
        let (_, live) = draw_timeline(&mut t, &m, 400_000);
        assert!(live > 600, "{live}");
        // Replaying (a short label) and the live label ticking keep the track still.
        t.start_replay(&m, 3);
        assert_eq!(draw_timeline(&mut t, &m, 400_000).1, live);
        t.start_replay(&m, 39);
        assert_eq!(draw_timeline(&mut t, &m, 400_000).1, live);
        t.go_live();
        m.push(tool_start(1_000_000, "d", "Read"));
        assert_eq!(draw_timeline(&mut t, &m, 1_000_000).1, live);
    }

    #[test]
    fn notches_skip_expected_nonzero_exits() {
        let mut grep = call(
            Some(false),
            serde_json::json!({"command": "grep -rn foo src"}),
        );
        grep.output_preview = "Exit code 1\n".into();
        let mut term = entry("", Some(1), Some(2_000));
        term.command = "grep -rn foo src".into();
        assert!(!loud_failure(&grep, Some(&term)));
        // Without its shell output, the exit code at the top of the error text decides.
        assert!(!loud_failure(&grep, None));
        let mut build = call(Some(false), serde_json::json!({"command": "cargo build"}));
        build.output_preview = "Exit code 101\nerror[E0425]".into();
        assert!(loud_failure(&build, None));
        // grep exiting 2 is a real error; interrupted commands and successes are not.
        term.exit_code = Some(2);
        assert!(loud_failure(&grep, Some(&term)));
        term.interrupted = true;
        assert!(!loud_failure(&grep, Some(&term)));
        assert!(!loud_failure(
            &call(Some(true), serde_json::json!({})),
            None
        ));
        assert!(!loud_failure(&call(None, serde_json::json!({})), None));
        // A non-shell failure is loud.
        let mut edit = call(Some(false), serde_json::json!({"file_path": "a.rs"}));
        edit.tool = "Edit".into();
        assert!(loud_failure(&edit, None));
    }

    #[test]
    fn right_label_and_readout() {
        assert_eq!(live_label(252_000, 77, None), "4m 12s \u{b7} 77 events");
        assert_eq!(
            live_label(252_000, 77, Some(0.408)),
            "4m 12s \u{b7} 77 events \u{b7} ~$0.41"
        );
        assert_eq!(live_label(850, 1, None), "850 ms \u{b7} 1 event");
        assert_eq!(
            readout_text(
                "14:02:10",
                &[("Edit".into(), 3), ("Bash".into(), 1)],
                &["cargo build"],
                &[]
            ),
            "14:02:10 \u{b7} 3 Edit, 1 Bash (failed: cargo build)"
        );
        assert_eq!(
            readout_text("now", &[], &[], &[]),
            "now \u{b7} no tool calls"
        );
        assert_eq!(
            readout_text(
                "now",
                &[],
                &[],
                &["running: cargo test \u{b7} 2m 40s".into()]
            ),
            "now\nrunning: cargo test \u{b7} 2m 40s"
        );
        let many: Vec<(String, u32)> = ["A", "B", "C", "D", "E"]
            .iter()
            .map(|n| ((*n).to_owned(), 2))
            .collect();
        assert_eq!(
            readout_text("5.0 s ago", &many, &["x", "y"], &[]),
            "5.0 s ago \u{b7} 2 A, 2 B, 2 C, 4 more (2 failed, last: y)"
        );
        assert_eq!(when_label(200, 0), "now");
        let when = when_label(130_000, 1_700_000_000_000);
        assert!(when.ends_with(" \u{b7} 2m 10s ago"), "{when}");
        assert_eq!(when.matches(':').count(), 2, "{when}");
    }

    #[test]
    fn pulse_wakes_stop_after_three_cycles() {
        let ms = Duration::from_millis;
        assert_eq!(pulse_wake(ms(0), false), Some(Duration::ZERO));
        assert_eq!(pulse_wake(ms(1_799), false), Some(Duration::ZERO));
        assert_eq!(pulse_wake(ms(1_800), false), None);
        assert_eq!(pulse_wake(ms(60_000), false), None);
        // Reduce Motion: one frame, when the still ring goes away.
        assert_eq!(pulse_wake(ms(500), true), Some(ms(1_300)));
        assert_eq!(pulse_wake(ms(1_800), true), None);
    }

    #[test]
    fn captions_avoid_breaks_and_crowding() {
        // Ten minutes of steady work ending now.
        let ts: Vec<u64> = (0..=600).map(|s| 1_000_000 + s * 1_000).collect();
        let map = TimeMap::new(ts, &[], 600.0);
        let caps = captions(&map, 1_600_000);
        let texts: Vec<&str> = caps.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(texts.first(), Some(&"now"));
        assert!((2..=4).contains(&caps.len()), "{texts:?}");
        for w in caps.windows(2) {
            assert!((w[0].0 - w[1].0).abs() >= CAPTION_GAP, "{texts:?}");
        }
        assert!(texts.contains(&"\u{2212}5m"), "{texts:?}");
        // An hour after the last event: no `now`, and no marks inside the collapsed hour.
        let caps = captions(&map, 1_600_000 + 3_600_000);
        assert!(caps.iter().all(|(_, t)| t != "now"));
        assert_eq!(caption_text(90 * 60_000), "\u{2212}1h30m");
        assert_eq!(caption_text(30_000), "\u{2212}30s");
    }
}
