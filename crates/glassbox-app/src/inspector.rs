//! The inspector: what the selected tool call did, shaped by its tool.
//!
//! A shell command shows as a terminal well (`$ cmd`, the output's tail and its exit chip), an
//! edit as an inline red/green diff of each replacement (from the `FileEdit` event, so the text is
//! complete, not the 4 KB the model keeps of a call's input), a write as its path and size, a
//! search as its pattern and count, an MCP call as its arguments, and anything else as its JSON
//! input. Every call also has its raw input in a collapsed section. The app docks the inspector
//! beside, below or in place of the feed ([`dock_mode`]).

use std::sync::Arc;
use std::time::Duration;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, CornerRadius, FontId, Galley, Rect, Sense, Stroke, pos2, vec2};
use glassbox_core::event::EventKind;
use glassbox_core::highlight::{self, LineState};
use glassbox_core::model::{Model, ToolCall};
use glassbox_core::provider::ToolKind;
use serde_json::Value;
use similar::{ChangeTag, TextDiff};

use crate::actions::UiAction;
use crate::activity::{self, MAX_DETAIL_BYTES};
use crate::motion::{Class, FrameCtx};
use crate::panels;
use crate::theme;

/// The central area docks the inspector on the right from this width.
const RIGHT_DOCK_MIN_W: f32 = 1100.0;
/// A window this tall (and taller than 1.3× its width) docks it below.
const BOTTOM_DOCK_MIN_H: f32 = 900.0;
/// Share of the central area's height the bottom dock takes.
pub const BOTTOM_SHARE: f32 = 0.45;
/// Below this size there is no inspector at all.
const MIN_W: f32 = 160.0;
const MIN_H: f32 = 90.0;
/// Each side of an edit diffed (longer text is cut).
const MAX_HUNK_BYTES: usize = 64 * 1024;
/// Diff lines drawn across all of an edit's hunks.
const MAX_DIFF_LINES: usize = 2_000;
/// How long a diff may take before it settles for a coarser result.
const DIFF_TIMEOUT: Duration = Duration::from_millis(30);
/// Characters drawn of one diff or argument line.
const MAX_LINE_CHARS: usize = 400;
/// MCP arguments listed.
const MAX_ARGS: usize = 40;
/// Characters of a command shown in the well.
const MAX_COMMAND_CHARS: usize = 4_000;
/// Height of the keycap footer.
const FOOTER_H: f32 = 26.0;
/// Height of the "← Back" row (drill-in mode).
const BACK_H: f32 = 24.0;
/// Below these heights the footer, the back row and the caption are dropped.
const FOOTER_MIN_H: f32 = 200.0;
const ROOMY_MIN_H: f32 = 220.0;
/// Width of the left-edge shadow of a docked inspector.
const SHADOW_W: f32 = 14.0;
/// Room kept right of the well's text for its copy buttons.
const WELL_BUTTON_ROOM: i8 = 34;

/// Where the inspector goes for a central area `w` × `h` points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockMode {
    /// A column on the right (wide windows).
    Right,
    /// A pane along the bottom (tall windows).
    Bottom,
    /// In place of the feed, with a way back (everything else).
    DrillIn,
    /// Too small for one.
    None,
}

/// The [`DockMode`] for a central area `w` × `h` points (outside the HUD tiers, which have none).
pub fn dock_mode(w: f32, h: f32) -> DockMode {
    let (w, h) = (w.max(0.0), h.max(0.0));
    if !(w.is_finite() && h.is_finite()) || w < MIN_W || h < MIN_H {
        DockMode::None
    } else if w >= RIGHT_DOCK_MIN_W {
        DockMode::Right
    } else if h > 1.3 * w && h >= BOTTOM_DOCK_MIN_H {
        DockMode::Bottom
    } else {
        DockMode::DrillIn
    }
}

/// What the inspector shows of a call, by tool.
#[derive(Clone, Debug, PartialEq)]
pub enum DetailBody {
    /// A shell command and what it printed.
    Bash {
        command: String,
        stdout: String,
        stderr: String,
        exit: Option<i32>,
        interrupted: bool,
        dur: Option<u64>,
    },
    /// `Edit` / `MultiEdit`: each replacement as (old, new).
    Edit {
        path: String,
        hunks: Vec<(String, String)>,
    },
    /// `Write`: the file and how big it is now.
    Write {
        path: String,
        bytes: usize,
        new_file: bool,
    },
    /// `Grep` / `Glob`.
    Search {
        pattern: String,
        path: Option<String>,
        count: Option<usize>,
    },
    /// A call to an MCP server's tool, with its top-level arguments.
    Mcp {
        server: String,
        tool: String,
        args: Vec<(String, String)>,
    },
    /// Anything else: the pretty-printed input.
    Generic { json: String },
}

impl DetailBody {
    /// The body of call `id` in `model`, or `None` when the call is gone.
    pub fn from(model: &Model, id: &str) -> Option<DetailBody> {
        let call = model.tool(id)?;
        let start = start_index(model, call);
        let input = start
            .and_then(|i| model.events().get(i))
            .and_then(|e| match &e.kind {
                EventKind::ToolStart { input, .. } => Some(input),
                _ => None,
            })
            .unwrap_or(&call.input);
        let text = |key: &str| input.get(key).and_then(Value::as_str).map(str::to_owned);
        let dur = call
            .duration_ms
            .or_else(|| call.ended_ms.map(|e| e.saturating_sub(call.started_ms)));
        if let Some(term) = model
            .terminal()
            .iter()
            .rev()
            .find(|e| e.id == call.id && e.session == call.session)
        {
            return Some(DetailBody::Bash {
                command: term.command.clone(),
                stdout: term.stdout.clone(),
                stderr: term.stderr.clone(),
                exit: term.exit_code,
                interrupted: term.interrupted,
                dur,
            });
        }
        let body = match call.tool.as_str() {
            _ if call.kind == ToolKind::Shell => DetailBody::Bash {
                command: text("command").unwrap_or_default(),
                stdout: if call.ok == Some(false) {
                    String::new()
                } else {
                    call.output_preview.clone()
                },
                stderr: if call.ok == Some(false) {
                    call.output_preview.clone()
                } else {
                    String::new()
                },
                exit: None,
                interrupted: false,
                dur,
            },
            "Edit" | "MultiEdit" => {
                let path = text("file_path").unwrap_or_default();
                let hunks = following(model, start, call, |kind| match kind {
                    EventKind::FileEdit { path: p, edits, .. } if path.is_empty() || *p == path => {
                        Some(
                            edits
                                .iter()
                                .map(|e| (e.old.clone(), e.new.clone()))
                                .collect(),
                        )
                    }
                    _ => None,
                })
                .unwrap_or_else(|| input_hunks(input));
                DetailBody::Edit { path, hunks }
            }
            _ if call.kind == ToolKind::Write => {
                let path = text("file_path").unwrap_or_default();
                let bytes = following(model, start, call, |kind| match kind {
                    EventKind::FileWrite {
                        path: p, content, ..
                    } if *p == path => Some(content.len()),
                    _ => None,
                })
                .or_else(|| {
                    model
                        .files()
                        .get(&glassbox_core::model::file_key(&path))
                        .map(|f| f.content.len())
                })
                .or_else(|| input.get("content").and_then(Value::as_str).map(str::len))
                .unwrap_or(0);
                DetailBody::Write {
                    path,
                    bytes,
                    new_file: call.new_file,
                }
            }
            "Grep" | "Glob" => DetailBody::Search {
                pattern: text("pattern").unwrap_or_default(),
                path: text("path").filter(|p| !p.is_empty()),
                count: (call.ok == Some(true))
                    .then(|| result_count(&call.output_preview))
                    .flatten(),
            },
            tool => match tool.strip_prefix("mcp__").and_then(|r| r.split_once("__")) {
                Some((server, name)) => DetailBody::Mcp {
                    server: server.to_owned(),
                    tool: name.to_owned(),
                    args: mcp_args(input),
                },
                None => DetailBody::Generic {
                    json: pretty_json(input),
                },
            },
        };
        Some(body)
    }
}

/// Index in `model.events()` of the `ToolStart` of `call`.
fn start_index(model: &Model, call: &ToolCall) -> Option<usize> {
    model.events().iter().rposition(|e| {
        e.session == call.session
            && matches!(&e.kind, EventKind::ToolStart { id, .. } if *id == call.id)
    })
}

/// The first of the few events right after the `ToolStart` at `start` (same session) that `pick`
/// accepts: the domain event the normaliser emits with the call.
fn following<T>(
    model: &Model,
    start: Option<usize>,
    call: &ToolCall,
    pick: impl Fn(&EventKind) -> Option<T>,
) -> Option<T> {
    let start = start?;
    model
        .events()
        .iter()
        .skip(start + 1)
        .take(8)
        .filter(|e| e.session == call.session)
        .find_map(|e| pick(&e.kind))
}

/// An edit's replacements from its input (the fallback when its `FileEdit` event is gone).
fn input_hunks(input: &Value) -> Vec<(String, String)> {
    let pair = |v: &Value| {
        Some((
            v.get("old_string")?.as_str()?.to_owned(),
            v.get("new_string")?.as_str()?.to_owned(),
        ))
    };
    match input.get("edits").and_then(Value::as_array) {
        Some(edits) => edits.iter().filter_map(pair).collect(),
        None => pair(input).into_iter().collect(),
    }
}

/// A search's result count from its output: `Found 3 files`, or none found.
fn result_count(output: &str) -> Option<usize> {
    let first = output.trim_start().lines().next()?.trim();
    if first.starts_with("No ") && first.contains("found") {
        return Some(0);
    }
    first
        .strip_prefix("Found ")?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// The top-level arguments of an MCP call, as (key, one-line value).
fn mcp_args(input: &Value) -> Vec<(String, String)> {
    let Some(obj) = input.as_object() else {
        return match input {
            Value::Null => Vec::new(),
            v => vec![(String::new(), one_line_value(v))],
        };
    };
    obj.iter()
        .take(MAX_ARGS)
        .map(|(k, v)| (k.clone(), one_line_value(v)))
        .collect()
}

/// A JSON value on one line: strings bare, anything else compact JSON; at most
/// [`MAX_LINE_CHARS`] characters.
fn one_line_value(v: &Value) -> String {
    let s = match v {
        Value::String(s) => s.replace(['\n', '\r'], " "),
        v => v.to_string(),
    };
    glassbox_core::normalize::truncate_chars(&s, MAX_LINE_CHARS)
}

/// `input` pretty-printed, at most [`MAX_DETAIL_BYTES`] (cut on a character boundary).
fn pretty_json(input: &Value) -> String {
    let pretty = serde_json::to_string_pretty(input).unwrap_or_default();
    if pretty.len() <= MAX_DETAIL_BYTES {
        return pretty;
    }
    let mut cut = MAX_DETAIL_BYTES;
    while cut > 0 && !pretty.is_char_boundary(cut) {
        cut -= 1;
    }
    format!(
        "{}\n\u{2026} (truncated, {} bytes total)",
        &pretty[..cut],
        pretty.len()
    )
}

/// The raw input of `call`: its `ToolStart`'s inline input (complete up to the normaliser's
/// cap), else what the model kept.
fn raw_input(model: &Model, call: &ToolCall) -> String {
    let input = start_index(model, call)
        .and_then(|i| model.events().get(i))
        .and_then(|e| match &e.kind {
            EventKind::ToolStart { input, .. } => Some(input),
            _ => None,
        })
        .unwrap_or(&call.input);
    pretty_json(input)
}

/// `s` cut to at most `max` bytes on a character boundary.
fn clip_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    &s[..cut]
}

/// One line of an edit's diff.
#[derive(Clone, Debug, PartialEq, Eq)]
enum DiffRow {
    /// "Edit 2 of 3" above a hunk of a multi-edit.
    Hunk(usize, usize),
    Removed(String),
    Added(String),
    Same(String),
    /// Lines left out past [`MAX_DIFF_LINES`].
    More(usize),
}

/// The line diff of each hunk, at most [`MAX_DIFF_LINES`] lines.
fn diff_rows(hunks: &[(String, String)]) -> Vec<DiffRow> {
    let mut rows = Vec::new();
    let mut left_out = 0usize;
    for (n, (old, new)) in hunks.iter().enumerate() {
        if rows.len() >= MAX_DIFF_LINES {
            left_out += old.lines().count().max(new.lines().count());
            continue;
        }
        if hunks.len() > 1 {
            rows.push(DiffRow::Hunk(n + 1, hunks.len()));
        }
        let old = clip_bytes(old, MAX_HUNK_BYTES);
        let new = clip_bytes(new, MAX_HUNK_BYTES);
        let diff = TextDiff::configure()
            .timeout(DIFF_TIMEOUT)
            .diff_lines(old, new);
        for change in diff.iter_all_changes() {
            if rows.len() >= MAX_DIFF_LINES {
                left_out += 1;
                continue;
            }
            let line = change
                .value()
                .trim_end_matches(['\n', '\r'])
                .replace('\t', "    ");
            let line = glassbox_core::normalize::truncate_chars(&line, MAX_LINE_CHARS);
            rows.push(match change.tag() {
                ChangeTag::Delete => DiffRow::Removed(line),
                ChangeTag::Insert => DiffRow::Added(line),
                ChangeTag::Equal => DiffRow::Same(line),
            });
        }
    }
    if left_out > 0 {
        rows.push(DiffRow::More(left_out));
    }
    rows
}

/// JSON with token colours, as one layout job (wrapped at draw time).
fn json_job(json: &str) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mut state = LineState::default();
    let font = theme::mono();
    for (n, line) in json.lines().enumerate() {
        if n > 0 {
            job.append("\n", 0.0, TextFormat::simple(font.clone(), *theme::DIM));
        }
        let mut at = 0;
        for span in highlight::highlight_line("json", line, &mut state) {
            if let Some(gap) = line.get(at..span.start).filter(|g| !g.is_empty()) {
                job.append(gap, 0.0, TextFormat::simple(font.clone(), *theme::DIM));
            }
            if let Some(text) = line.get(span.start..span.end) {
                job.append(
                    text,
                    0.0,
                    TextFormat::simple(font.clone(), theme::token_color(span.kind)),
                );
            }
            at = span.end;
        }
        if let Some(rest) = line.get(at..).filter(|r| !r.is_empty()) {
            job.append(rest, 0.0, TextFormat::simple(font.clone(), *theme::DIM));
        }
    }
    job
}

/// What is cached of the inspected call (rebuilt when it is another call, or it finished).
struct Cached {
    /// (call id, outcome, end time, the model's first retained sequence number, the colours'
    /// [`theme::epoch`]).
    key: (String, Option<bool>, Option<u64>, u64, u64),
    body: DetailBody,
    /// The edit's diff rows.
    diff: Vec<DiffRow>,
    /// The raw input, highlighted.
    raw: LayoutJob,
}

/// State of the inspector.
#[derive(Default)]
pub struct Inspector {
    cache: Option<Cached>,
    /// The body's scroll offset as of its last draw.
    #[cfg(test)]
    scroll_y: f32,
}

/// What a press of `C` copies for a call: its command, its file, else its raw input.
pub fn copy_text(model: &Model, id: &str) -> Option<String> {
    let call = model.tool(id)?;
    Some(match DetailBody::from(model, id)? {
        DetailBody::Bash { command, .. } => command,
        DetailBody::Edit { path, .. } | DetailBody::Write { path, .. } => path,
        DetailBody::Search { pattern, .. } => pattern,
        DetailBody::Mcp { .. } | DetailBody::Generic { .. } => raw_input(model, call),
    })
}

/// What `O` opens for a call: its file in the code panel, or the terminal for a command.
pub fn open_actions(model: &Model, id: &str) -> Vec<UiAction> {
    use glassbox_core::layout::PanelId;
    match DetailBody::from(model, id) {
        Some(DetailBody::Edit { path, .. } | DetailBody::Write { path, .. })
            if !path.is_empty() =>
        {
            vec![
                UiAction::FocusFile(path),
                UiAction::FocusPanel(PanelId::Code),
            ]
        }
        Some(DetailBody::Bash { .. }) => vec![UiAction::FocusPanel(PanelId::Terminal)],
        _ => Vec::new(),
    }
}

/// A status pill's duration: `850ms`, `2.14s`, `3m05s`.
fn pill_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        #[allow(clippy::cast_precision_loss)]
        let s = ms as f64 / 1000.0;
        format!("{s:.2}s")
    } else {
        activity::compact_duration(ms)
    }
}

/// A size in bytes, `512 B`, `2.3 KB`, `1.4 MB`.
fn byte_size(n: usize) -> String {
    #[allow(clippy::cast_precision_loss)]
    let f = n as f64;
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", f / 1024.0)
    } else {
        format!("{:.1} MB", f / (1024.0 * 1024.0))
    }
}

/// The status pill's text and colour: `Succeeded · 2.14s`, `Failed · exit 1`, `Running 0:14`,
/// and whether its timer runs. `now_ms` is `None` in a replay (a running call's timer does not
/// run). A call without a result reads as running only while [`ToolCall::is_running`]: one its
/// turn ended, or one open for [`activity::SPIN_LIMIT_MS`], reads "No result" and asks for no
/// frames.
fn status(call: &ToolCall, body: &DetailBody, now_ms: Option<u64>) -> (String, Color32, bool) {
    let dur = call
        .duration_ms
        .or_else(|| call.ended_ms.map(|e| e.saturating_sub(call.started_ms)));
    match call.ok {
        Some(true) => (
            dur.map_or_else(
                || "Succeeded".to_owned(),
                |d| format!("Succeeded \u{b7} {}", pill_duration(d)),
            ),
            *theme::OK,
            false,
        ),
        Some(false) => {
            let text = match body {
                DetailBody::Bash {
                    interrupted: true, ..
                } => "Interrupted".to_owned(),
                DetailBody::Bash {
                    exit: Some(code), ..
                } if *code != 0 => format!("Failed \u{b7} exit {code}"),
                _ => dur.map_or_else(
                    || "Failed".to_owned(),
                    |d| format!("Failed \u{b7} {}", pill_duration(d)),
                ),
            };
            (text, *theme::ERR, false)
        }
        None => match now_ms {
            Some(now) if call.is_running(now) => (
                format!(
                    "Running {}",
                    activity::clock_mmss(now.saturating_sub(call.started_ms))
                ),
                *theme::ACCENT,
                true,
            ),
            _ => ("No result".to_owned(), *theme::FAINT, false),
        },
    }
}

/// `+3m12s into turn · Explore agent`.
fn caption(model: &Model, call: &ToolCall) -> String {
    let mut parts = Vec::new();
    if let Some(turn) = model
        .turns()
        .iter()
        .rev()
        .find(|t| t.session == call.session && t.prompt_ts <= call.started_ms)
    {
        parts.push(format!(
            "+{} into turn",
            activity::compact_duration(call.started_ms.saturating_sub(turn.prompt_ts))
        ));
    }
    if let Some(agent) = &call.agent {
        let kind = model
            .sessions()
            .get(&call.session)
            .and_then(|s| s.agents.iter().find(|a| a.id == *agent))
            .and_then(|a| a.agent_type.clone());
        parts.push(kind.map_or_else(|| "Subagent".to_owned(), |k| format!("{k} agent")));
    }
    parts.join(" \u{b7} ")
}

/// Paints the drill-in "← Back" row into `rect`; true when it was clicked.
fn back_row(ui: &mut egui::Ui, rect: Rect) -> bool {
    let resp = ui.interact(rect, ui.scope_id().with("inspector_back"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Back to activity"));
    let resp = resp.on_hover_text("Back to the activity feed (Esc)");
    let p = ui.painter_at(rect);
    if resp.hovered() {
        p.rect_filled(
            rect.shrink2(vec2(4.0, 2.0)),
            CornerRadius::same(theme::CONTROL_ROUNDING),
            theme::SURFACE_2,
        );
    }
    let g = activity::one_line(
        &p,
        format!("{}  Back", theme::icon::ARROW_LEFT),
        theme::small(),
        if resp.hovered() {
            *theme::TEXT
        } else {
            *theme::DIM
        },
        rect.width() - 20.0,
    );
    p.galley(
        pos2(rect.min.x + 10.0, rect.center().y - g.size().y / 2.0),
        g,
        *theme::DIM,
    );
    resp.clicked()
}

/// A small text button (`label` in a chip); its right edge centre is `right`.
fn text_button(ui: &egui::Ui, right: egui::Pos2, id: egui::Id, label: &str, tip: &str) -> bool {
    let g = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::small(), *theme::DIM);
    let size = vec2(g.size().x + 14.0, 22.0);
    let r = Rect::from_min_size(pos2(right.x - size.x, right.y - size.y / 2.0), size);
    let resp = ui.interact(r, id, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    let resp = resp.on_hover_text(tip);
    let p = ui.painter();
    let radius = CornerRadius::same(theme::CONTROL_ROUNDING);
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
        Stroke::new(1.0, theme::BORDER_STRONG),
        egui::StrokeKind::Inside,
    );
    let c = if resp.hovered() {
        *theme::TEXT
    } else {
        *theme::DIM
    };
    p.galley(r.center() - g.size() / 2.0, g, c);
    resp.clicked()
}

/// An uppercase section caption.
fn section(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.0);
    let job = theme::caption_upper(text, *theme::FAINT);
    ui.add(egui::Label::new(job).selectable(false).truncate());
    ui.add_space(2.0);
}

/// A monospace well around `text` (wrapped, selectable).
fn text_well(ui: &mut egui::Ui, text: &str, color: Color32, opacity: f32) {
    egui::Frame::NONE
        .fill(theme::with_opacity(theme::WELL, opacity))
        .corner_radius(CornerRadius::same(theme::CONTROL_ROUNDING))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(egui::RichText::new(text).font(theme::mono()).color(color))
                    .selectable(true)
                    .wrap(),
            );
        });
}

/// A row with `path` and a "Show in Code" button: true when the button was clicked. It shows
/// `shown` (the call's short path, as the feed row does, else `path`) shortened in the middle so
/// the file name stays; the full path is in its tooltip.
fn path_row(ui: &mut egui::Ui, id: egui::Id, path: &str, shown: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
    if !ui.is_rect_visible(r) {
        return false;
    }
    let wide = r.width() >= 240.0;
    let label = if wide {
        format!("{}  Show in Code", theme::icon::CODE)
    } else {
        theme::icon::CODE.to_owned()
    };
    let bw = ui
        .painter()
        .layout_no_wrap(label.clone(), theme::small(), *theme::DIM)
        .size()
        .x
        + 14.0;
    let clicked = text_button(
        ui,
        r.right_center(),
        id.with("show_in_code"),
        &label,
        "Show this file in the code panel (O)",
    );
    let p = ui.painter_at(r);
    let max_w = r.width() - bw - 10.0;
    if max_w > 16.0 {
        let shown = if shown.is_empty() { path } else { shown };
        let font = theme::mono();
        let text = activity::fit_path(&p, shown, &font, max_w);
        let g = activity::one_line(&p, text, font, *theme::TEXT, max_w);
        let text_r = Rect::from_min_size(pos2(r.min.x, r.center().y - g.size().y / 2.0), g.size());
        p.galley(text_r.min, g, *theme::TEXT);
        if ui.rect_contains_pointer(text_r) {
            resp.on_hover_text(path);
        }
    }
    clicked
}

/// Paints the diff rows (only those in view), [`theme::CODE_ROW_H`] each.
fn diff_view(ui: &mut egui::Ui, rows: &[DiffRow]) {
    let row_h = theme::CODE_ROW_H;
    #[allow(clippy::cast_precision_loss)]
    let h = rows.len() as f32 * row_h;
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let clip = ui.clip_rect().intersect(r);
    if !clip.is_positive() {
        return;
    }
    let p = ui.painter_at(r);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let first = ((clip.min.y - r.min.y) / row_h).floor().max(0.0) as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let last = ((clip.max.y - r.min.y) / row_h).ceil().max(0.0) as usize;
    for (i, row) in rows.iter().enumerate().take(last + 1).skip(first) {
        #[allow(clippy::cast_precision_loss)]
        let y = r.min.y + i as f32 * row_h;
        let line = Rect::from_min_size(pos2(r.min.x, y), vec2(r.width(), row_h));
        let cy = line.center().y;
        let (sign, text, fg, bg) = match row {
            DiffRow::Hunk(n, of) => {
                let g = activity::one_line(
                    &p,
                    format!("Edit {n} of {of}"),
                    theme::caption(),
                    *theme::FAINT,
                    line.width(),
                );
                p.galley(pos2(line.min.x, cy - g.size().y / 2.0), g, *theme::FAINT);
                continue;
            }
            DiffRow::More(n) => {
                let g = activity::one_line(
                    &p,
                    format!("{n} more lines not shown"),
                    theme::caption(),
                    *theme::FAINT,
                    line.width(),
                );
                p.galley(pos2(line.min.x, cy - g.size().y / 2.0), g, *theme::FAINT);
                continue;
            }
            DiffRow::Removed(t) => (
                "\u{2212}",
                t,
                *theme::TEXT,
                Some(theme::tint(theme::ERR, theme::TINT_WASH)),
            ),
            DiffRow::Added(t) => (
                "+",
                t,
                *theme::TEXT,
                Some(theme::tint(theme::OK, theme::TINT_WASH)),
            ),
            DiffRow::Same(t) => (" ", t, *theme::DIM, None),
        };
        if let Some(bg) = bg {
            p.rect_filled(line, CornerRadius::ZERO, bg);
        }
        let sign_c = match row {
            DiffRow::Removed(_) => *theme::ERR,
            DiffRow::Added(_) => *theme::OK,
            _ => *theme::FAINT_DECOR,
        };
        p.text(
            pos2(line.min.x + 8.0, cy),
            egui::Align2::CENTER_CENTER,
            sign,
            theme::mono(),
            sign_c,
        );
        let max_w = line.width() - 22.0;
        if max_w > 8.0 && !text.is_empty() {
            let g = activity::one_line(&p, text.clone(), theme::mono(), fg, max_w);
            p.galley(pos2(line.min.x + 18.0, cy - g.size().y / 2.0), g, fg);
        }
    }
}

impl Inspector {
    /// Test hook: the body's scroll offset as of its last draw.
    #[cfg(test)]
    pub(crate) fn test_scroll_y(&self) -> f32 {
        self.scroll_y
    }

    /// Forgets the cached call (the model was cleared).
    pub fn reset(&mut self) {
        self.cache = None;
    }

    /// The cached facts of `call`, rebuilt when it is another call or it changed.
    fn cached(&mut self, model: &Model, call: &ToolCall) -> Option<&Cached> {
        let key = (
            call.id.clone(),
            call.ok,
            call.ended_ms,
            model.first_seq(),
            theme::epoch(),
        );
        if self.cache.as_ref().is_none_or(|c| c.key != key) {
            let body = DetailBody::from(model, &call.id)?;
            let diff = match &body {
                DetailBody::Edit { hunks, .. } => diff_rows(hunks),
                _ => Vec::new(),
            };
            let raw = match &body {
                DetailBody::Generic { json } => json_job(json),
                _ => json_job(&raw_input(model, call)),
            };
            self.cache = Some(Cached {
                key,
                raw,
                body,
                diff,
            });
        }
        self.cache.as_ref()
    }

    /// Draws the inspector of call `selected` into `rect` (a docked card's inside, or the feed's
    /// slot when `drill_in`, which adds a way back). `replaying` (the live model, while `view` is
    /// a replay's) stops a running call's timer and tells a call the replay has not reached.
    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        view: &Model,
        selected: &str,
        drill_in: bool,
        replaying: Option<&Model>,
        fx: &mut FrameCtx,
    ) {
        if rect.width() < 40.0 || rect.height() < 24.0 {
            return;
        }
        let roomy = rect.height() >= ROOMY_MIN_H;
        let mut top = rect.min.y;
        if drill_in && roomy {
            let r = Rect::from_min_size(rect.min, vec2(rect.width(), BACK_H));
            if back_row(ui, r) {
                fx.actions.push(UiAction::ClearSelection);
            }
            top = r.max.y;
        }
        let Some(call) = view.tool(selected) else {
            // Missing from a replay but live: the replay has not reached it yet.
            let (title, body) = if replaying.is_some_and(|live| live.tool(selected).is_some()) {
                ("Not started yet", "This call starts later in the replay.")
            } else {
                (
                    "Not in memory",
                    "This call is older than what GlassBox keeps.",
                )
            };
            let painter = ui.painter_at(rect);
            theme::empty_state(
                &painter,
                Rect::from_min_max(pos2(rect.min.x, top), rect.max),
                theme::icon::CLOCK,
                title,
                body,
            );
            return;
        };
        let now_ms = replaying.is_none().then_some(fx.now_ms);
        let Some(cached) = self.cached(view, call) else {
            return;
        };
        let header = Rect::from_min_max(
            pos2(rect.min.x, top),
            pos2(
                rect.max.x,
                (top + if roomy { 52.0 } else { 32.0 }).min(rect.max.y),
            ),
        );
        let back = header_ui(
            ui,
            header,
            view,
            call,
            cached,
            now_ms,
            drill_in && !roomy,
            fx,
        );
        if back {
            fx.actions.push(UiAction::ClearSelection);
        }
        let footer_h = if rect.height() >= FOOTER_MIN_H {
            FOOTER_H
        } else {
            0.0
        };
        let body = Rect::from_min_max(
            pos2(rect.min.x, header.max.y),
            pos2(rect.max.x, rect.max.y - footer_h),
        );
        if body.height() > 12.0 {
            let _scroll_y = body_ui(ui, body, call, cached, fx);
            #[cfg(test)]
            {
                self.scroll_y = _scroll_y;
            }
        }
        if footer_h > 0.0 {
            footer_ui(
                ui,
                Rect::from_min_max(pos2(rect.min.x, rect.max.y - footer_h), rect.max),
            );
        }
    }
}

/// The header: tool tile, name, status pill and (when roomy) the caption. With `back`, a "←"
/// button leads the row; returns whether it was clicked.
#[allow(clippy::too_many_arguments)]
fn header_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    view: &Model,
    call: &ToolCall,
    cached: &Cached,
    now_ms: Option<u64>,
    back: bool,
    fx: &mut FrameCtx,
) -> bool {
    let p = ui.painter_at(rect);
    theme::hairline_below(&p, rect, fx.opacity);
    let roomy = rect.height() >= 48.0;
    let cy = rect.min.y + 16.0;
    let mut x = rect.min.x + theme::PAD;
    let mut clicked = false;
    if back {
        let r = Rect::from_center_size(pos2(x + 10.0, cy), vec2(24.0, 24.0));
        let resp = ui.interact(r, ui.scope_id().with("inspector_back_icon"), Sense::click());
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, "Back to activity")
        });
        let resp = resp.on_hover_text("Back to the activity feed (Esc)");
        if resp.hovered() {
            p.rect_filled(
                r,
                CornerRadius::same(theme::CONTROL_ROUNDING),
                theme::SURFACE_3,
            );
        }
        p.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            theme::icon::ARROW_LEFT,
            FontId::proportional(14.0),
            *theme::DIM,
        );
        clicked = resp.clicked();
        x = r.max.x + 6.0;
    }
    let look = activity::tool_look(&call.tool);
    let tile = Rect::from_center_size(pos2(x + 11.0, cy), vec2(22.0, 22.0));
    p.rect_filled(tile, CornerRadius::same(5), look.color.gamma_multiply(0.14));
    p.text(
        tile.center(),
        egui::Align2::CENTER_CENTER,
        look.icon,
        FontId::proportional(14.0),
        look.color,
    );
    x = tile.max.x + 8.0;
    let (text, color, running) = status(call, &cached.body, now_ms);
    if running {
        fx.clock.want_in(Duration::ZERO, Class::Ticker);
    }
    let right = rect.max.x - theme::PAD;
    let pill_w = theme::pill_width(&p, &text, true);
    // The pill keeps the right end when the name still gets room; else the name wins.
    let pill_fits = right - pill_w - x >= 60.0;
    let name_right = if pill_fits {
        right - pill_w - 8.0
    } else {
        right
    };
    if name_right - x > 16.0 {
        let g = activity::one_line(
            &p,
            look.name.clone(),
            theme::heading(),
            *theme::TEXT,
            name_right - x,
        );
        p.galley(pos2(x, cy - g.size().y / 2.0), g, *theme::TEXT);
    }
    if pill_fits {
        theme::pill(
            &p,
            pos2(right - pill_w, cy),
            &text,
            color,
            theme::tint(color, theme::TINT_CHIP),
            Some(color),
        );
    }
    if roomy {
        let mut cap = caption(view, call);
        if !pill_fits {
            cap = if cap.is_empty() {
                text
            } else {
                format!("{text} \u{b7} {cap}")
            };
        }
        if !cap.is_empty() {
            let g = activity::one_line(
                &p,
                cap,
                theme::caption(),
                *theme::FAINT,
                rect.width() - 2.0 * theme::PAD,
            );
            p.galley(
                pos2(rect.min.x + theme::PAD, rect.min.y + 34.0 - 1.0),
                g,
                *theme::FAINT,
            );
        }
    }
    clicked
}

/// The tool-shaped body, scrollable, then the result and the raw input. Returns its scroll offset.
fn body_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    call: &ToolCall,
    cached: &Cached,
    fx: &mut FrameCtx,
) -> f32 {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(theme::PAD, 2.0)))
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    // Keyed under the view, so two views inspecting the same call scroll on their own.
    let id = crate::view::scope(ui).with(("glassbox_inspector", call.id.as_str()));
    let out = egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.add_space(4.0);
            let generic = matches!(cached.body, DetailBody::Generic { .. });
            match &cached.body {
                DetailBody::Bash {
                    command,
                    stdout,
                    stderr,
                    exit,
                    interrupted,
                    dur,
                } => bash_well(
                    ui,
                    id,
                    call,
                    (command, stdout, stderr),
                    (*exit, *interrupted, *dur),
                    fx,
                ),
                DetailBody::Edit { path, .. } => {
                    if path_row(ui, id, path, &call.summary) {
                        fx.actions.extend(open_file(path));
                    }
                    if cached.diff.is_empty() {
                        section(ui, "No change recorded");
                    } else {
                        diff_view(ui, &cached.diff);
                    }
                }
                DetailBody::Write {
                    path,
                    bytes,
                    new_file,
                } => {
                    if path_row(ui, id, path, &call.summary) {
                        fx.actions.extend(open_file(path));
                    }
                    let what = if *new_file { "New file" } else { "Overwritten" };
                    let line = format!("{what} \u{b7} {}", byte_size(*bytes));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(line)
                                .font(theme::num(theme::FONT_NUM))
                                .color(theme::DIM),
                        )
                        .selectable(false)
                        .truncate(),
                    );
                }
                DetailBody::Search {
                    pattern,
                    path,
                    count,
                } => {
                    section(ui, "Pattern");
                    text_well(ui, pattern, *theme::TEXT, fx.opacity);
                    let mut meta = Vec::new();
                    if let Some(p) = path {
                        meta.push(format!("in {p}"));
                    }
                    if let Some(n) = count {
                        meta.push(if *n == 1 {
                            "1 result".to_owned()
                        } else {
                            format!("{n} results")
                        });
                    }
                    if !meta.is_empty() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(meta.join(" \u{b7} "))
                                    .size(theme::FONT_SMALL)
                                    .color(theme::DIM),
                            )
                            .selectable(false)
                            .truncate(),
                        );
                    }
                }
                DetailBody::Mcp { server, tool, args } => mcp_args_ui(ui, server, tool, args),
                DetailBody::Generic { .. } => {
                    section(ui, "Input");
                    json_well(ui, &cached.raw, fx.opacity);
                }
            }
            // A command's output is in its well; a file change's echo of itself says nothing
            // the diff does not, unless it failed.
            let shown = match cached.body {
                DetailBody::Bash { .. } => false,
                DetailBody::Edit { .. } | DetailBody::Write { .. } => call.ok == Some(false),
                _ => true,
            };
            if shown && !call.output_preview.trim().is_empty() {
                section(ui, "Result");
                let c = if call.ok == Some(false) {
                    theme::tint(theme::ERR, 0.9)
                } else {
                    *theme::DIM
                };
                text_well(ui, call.output_preview.trim_end(), c, fx.opacity);
            }
            if !generic {
                ui.add_space(6.0);
                egui::CollapsingHeader::new(
                    egui::RichText::new("Raw input")
                        .size(theme::FONT_SMALL)
                        .color(theme::DIM),
                )
                .id_salt(id.with("raw"))
                .default_open(false)
                .show(ui, |ui| json_well(ui, &cached.raw, fx.opacity));
            }
            ui.add_space(6.0);
        });
    out.state.clamped_offset().y
}

/// The actions that show `path` in the code panel.
fn open_file(path: &str) -> [UiAction; 2] {
    [
        UiAction::FocusFile(path.to_owned()),
        UiAction::FocusPanel(glassbox_core::layout::PanelId::Code),
    ]
}

/// The highlighted JSON in a well, wrapped to its width.
fn json_well(ui: &mut egui::Ui, job: &LayoutJob, opacity: f32) {
    egui::Frame::NONE
        .fill(theme::with_opacity(theme::WELL, opacity))
        .corner_radius(CornerRadius::same(theme::CONTROL_ROUNDING))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut job = job.clone();
            job.wrap.max_width = ui.available_width().max(8.0);
            job.wrap.break_anywhere = true;
            ui.add(egui::Label::new(job).selectable(true));
        });
}

/// An MCP call's server and tool, then its arguments as key / value rows.
fn mcp_args_ui(ui: &mut egui::Ui, server: &str, tool: &str, args: &[(String, String)]) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(format!("{}  {server} \u{203a} {tool}", theme::icon::PLUG))
                .size(theme::FONT_SMALL)
                .color(theme::DIM),
        )
        .selectable(false)
        .truncate(),
    );
    section(ui, "Arguments");
    if args.is_empty() {
        ui.add(
            egui::Label::new(
                egui::RichText::new("No arguments")
                    .size(theme::FONT_SMALL)
                    .color(theme::FAINT),
            )
            .selectable(false),
        );
        return;
    }
    for (k, v) in args {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
        if !ui.is_rect_visible(r) {
            continue;
        }
        let p = ui.painter_at(r);
        let key_w = (r.width() * 0.35).clamp(40.0, 140.0);
        let kg = activity::one_line(&p, k.clone(), theme::small(), *theme::DIM, key_w - 8.0);
        p.galley(
            pos2(r.min.x, r.center().y - kg.size().y / 2.0),
            kg,
            *theme::DIM,
        );
        let vw = r.width() - key_w;
        if vw > 12.0 {
            let vg = activity::one_line(&p, v.clone(), theme::mono(), *theme::TEXT, vw);
            p.galley(
                pos2(r.min.x + key_w, r.center().y - vg.size().y / 2.0),
                vg,
                *theme::TEXT,
            );
        }
    }
}

/// The terminal well: `$ cmd`, the output's tail, the exit chip and duration, and copy buttons
/// for the command (beside it) and the output (on the exit row).
fn bash_well(
    ui: &mut egui::Ui,
    id: egui::Id,
    call: &ToolCall,
    (command, stdout, stderr): (&str, &str, &str),
    (exit, interrupted, dur): (Option<i32>, bool, Option<u64>),
    fx: &mut FrameCtx,
) {
    let margin = egui::Margin {
        left: 10,
        right: WELL_BUTTON_ROOM,
        top: 8,
        bottom: 8,
    };
    let mut cmd_rect = Rect::NOTHING;
    let mut exit_rect = Rect::NOTHING;
    // The output as the Terminal shows it: without the `Exit code N` line the chip repeats.
    let stdout = panels::without_exit_line(stdout, exit);
    let stderr = panels::without_exit_line(stderr, exit);
    let mut any = false;
    let out = egui::Frame::NONE
        .fill(theme::with_opacity(theme::WELL, fx.opacity))
        .corner_radius(CornerRadius::same(theme::CONTROL_ROUNDING))
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            let cmd = glassbox_core::normalize::truncate_chars(command, MAX_COMMAND_CHARS);
            cmd_rect = ui
                .add(
                    egui::Label::new(
                        egui::RichText::new(format!("$ {cmd}"))
                            .font(theme::mono())
                            .color(theme::TEXT),
                    )
                    .selectable(true)
                    .wrap(),
                )
                .rect;
            ui.add_space(4.0);
            let streams = [
                (stdout, *theme::DIM),
                (stderr, theme::tint(theme::ERR, 0.9)),
            ];
            for (text, color) in streams {
                if text.trim().is_empty() {
                    continue;
                }
                let (tail, hidden) = panels::tail_lines(text, panels::MAX_OUTPUT_LINES);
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
                    egui::Label::new(
                        egui::RichText::new(glassbox_core::normalize::truncate_chars(
                            tail.trim_end(),
                            20_000,
                        ))
                        .font(theme::mono())
                        .color(color),
                    )
                    .selectable(true)
                    .wrap(),
                );
                any = true;
            }
            if !any {
                let none = if call.is_running(fx.now_ms) {
                    "Running\u{2026}"
                } else if call.ok.is_none() {
                    "No result"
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
            ui.add_space(4.0);
            exit_rect = exit_row(ui, call, exit, interrupted, dur);
        });
    let well = out.response.rect;
    if ui.is_rect_visible(well) {
        let x = well.max.x - 6.0;
        if !command.is_empty() {
            panels::copy_button(
                ui,
                pos2(x, cmd_rect.min.y + 9.0),
                id.with("copy_cmd"),
                command,
                "Copy command",
                fx,
            );
        }
        if any && exit_rect.is_positive() {
            let text = match (stdout.trim_end(), stderr.trim_end()) {
                (o, "") => o.to_owned(),
                ("", e) => e.to_owned(),
                (o, e) => format!("{o}\n{e}"),
            };
            panels::copy_button(
                ui,
                pos2(x, exit_rect.center().y.max(cmd_rect.max.y + 14.0)),
                id.with("copy_out"),
                &text,
                "Copy output",
                fx,
            );
        }
    }
}

/// The well's last row: the exit chip (`exit 0`, `exit 1`, `interrupted`; as the Terminal's
/// block says it) and the duration. Returns the row.
fn exit_row(
    ui: &mut egui::Ui,
    call: &ToolCall,
    exit: Option<i32>,
    interrupted: bool,
    dur: Option<u64>,
) -> Rect {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    if !ui.is_rect_visible(r) {
        return r;
    }
    let p = ui.painter_at(r);
    let result = panels::command_result(exit, interrupted, call.ended_ms.is_some(), call.ok);
    let (text, c) = match result {
        panels::BlockResult::Running => ("running".to_owned(), *theme::ACCENT),
        panels::BlockResult::Ok => ("exit 0".to_owned(), *theme::OK),
        panels::BlockResult::Failed(text) if interrupted => (text, *theme::WARN),
        panels::BlockResult::Failed(text) => (text, *theme::ERR),
        panels::BlockResult::Lost => ("no result".to_owned(), *theme::DIM),
    };
    let chip = theme::chip(
        &p,
        pos2(r.min.x, r.center().y),
        &text,
        c,
        theme::tint(c, theme::TINT_CHIP),
    );
    if let Some(d) = dur.filter(|_| chip.max.x + 60.0 < r.max.x) {
        p.text(
            pos2(chip.max.x + 8.0, r.center().y),
            egui::Align2::LEFT_CENTER,
            pill_duration(d),
            theme::num(11.0),
            *theme::FAINT,
        );
    }
    r
}

/// The keycap footer: `j/k move · O open · C copy · Esc close`, dropping what does not fit.
fn footer_ui(ui: &egui::Ui, rect: Rect) {
    let p = ui.painter_at(rect);
    p.line_segment(
        [
            pos2(rect.min.x + 1.0, rect.min.y + 0.5),
            pos2(rect.max.x - 1.0, rect.min.y + 0.5),
        ],
        Stroke::new(1.0, theme::tint(theme::BORDER, 0.5)),
    );
    let cy = rect.center().y;
    let mut x = rect.min.x + theme::PAD;
    let right = rect.max.x - theme::PAD;
    let measure = |text: &str, font: FontId| -> Arc<Galley> {
        p.layout_no_wrap(text.to_owned(), font, *theme::FAINT)
    };
    for (key, what) in [
        ("j/k", "move"),
        ("O", "open"),
        ("C", "copy"),
        ("Esc", "close"),
    ] {
        let label = measure(what, theme::caption());
        let key_w = measure(key, theme::caption()).size().x + 10.0;
        let need = key_w.max(theme::CHIP_H) + 5.0 + label.size().x;
        if x + need > right {
            break;
        }
        let cap = theme::keycap(&p, pos2(x, cy), key);
        let lw = label.size().x;
        p.galley(
            pos2(cap.max.x + 5.0, cy - label.size().y / 2.0),
            label,
            *theme::FAINT,
        );
        x = cap.max.x + 5.0 + lw + 12.0;
    }
}

/// Paints a docked inspector's card into `rect` with the raised shadow along its leading edge
/// only (`left`: the left edge of a right-hand column, else the top edge of a bottom pane).
pub fn dock_card(painter: &egui::Painter, rect: Rect, left: bool, opacity: f32) {
    let edge = if left {
        Rect::from_min_max(
            pos2(rect.min.x - SHADOW_W, rect.min.y),
            pos2(rect.min.x, rect.max.y),
        )
    } else {
        Rect::from_min_max(
            pos2(rect.min.x, rect.min.y - SHADOW_W),
            pos2(rect.max.x, rect.min.y),
        )
    };
    let shadow = theme::ELEV_RAISED;
    painter
        .with_clip_rect(edge.intersect(painter.clip_rect()))
        .add(shadow.as_shape(rect, CornerRadius::same(theme::ROUNDING)));
    theme::card(painter, rect, opacity);
}

#[cfg(test)]
mod tests {
    use glassbox_core::event::{Event, EventKind, Origin, SessionKey, TextEdit};
    use serde_json::json;

    use super::*;

    fn ev(ts: u64, kind: EventKind) -> Event {
        Event::new(ts, Origin::ClaudeCode, SessionKey::new("s"), kind)
    }

    fn start(id: &str, tool: &str, input: Value) -> EventKind {
        EventKind::ToolStart {
            id: id.into(),
            tool: tool.into(),
            summary: String::new(),
            input,
        }
    }

    fn end(id: &str, tool: &str, ok: bool, preview: &str) -> EventKind {
        EventKind::ToolEnd {
            id: id.into(),
            tool: tool.into(),
            ok,
            output_preview: preview.into(),
            duration_ms: Some(2140),
            detail: None,
        }
    }

    #[test]
    fn bash_comes_from_the_terminal_entry() {
        let mut m = Model::new(1000);
        m.push(ev(1, start("b", "Bash", json!({"command": "cargo test"}))));
        m.push(ev(
            1,
            EventKind::Command {
                id: "b".into(),
                command: "cargo test".into(),
                description: None,
            },
        ));
        m.push(ev(
            3,
            EventKind::CommandOutput {
                id: "b".into(),
                stdout: "running 3 tests\nok".into(),
                stderr: "warning: x".into(),
                exit_code: Some(1),
                interrupted: false,
            },
        ));
        m.push(ev(3, end("b", "Bash", false, "Exit code 1")));
        let body = DetailBody::from(&m, "b").expect("body");
        assert_eq!(
            body,
            DetailBody::Bash {
                command: "cargo test".into(),
                stdout: "running 3 tests\nok".into(),
                stderr: "warning: x".into(),
                exit: Some(1),
                interrupted: false,
                dur: Some(2140),
            }
        );
        let call = m.tool("b").expect("call");
        assert_eq!(status(call, &body, None).0, "Failed \u{b7} exit 1");
        assert_eq!(copy_text(&m, "b").as_deref(), Some("cargo test"));
        assert!(DetailBody::from(&m, "nope").is_none());
    }

    /// A call without a result runs (and its timer ticks) only while it is running: once its turn
    /// ended it, or after SPIN_LIMIT_MS, it reads "No result" and asks for no frames.
    #[test]
    fn status_runs_only_while_the_call_runs() {
        let mut m = Model::new(1000);
        m.push(ev(1_000, EventKind::UserPrompt { text: "go".into() }));
        m.push(ev(1_000, start("r", "Bash", json!({"command": "serve"}))));
        let body = DetailBody::Generic {
            json: String::new(),
        };
        let call = m.tool("r").expect("call");
        assert_eq!(
            status(call, &body, Some(15_000)),
            ("Running 00:14".to_owned(), *theme::ACCENT, true)
        );
        let stale = 1_000 + activity::SPIN_LIMIT_MS;
        assert!(!status(call, &body, Some(stale)).2);
        assert_eq!(status(call, &body, None).0, "No result");
        // The turn ends with the call still open: it ended too.
        m.push(ev(
            2_000,
            EventKind::TurnEnd {
                stop_hook_active: false,
                interrupted: false,
            },
        ));
        let call = m.tool("r").expect("call");
        assert!(call.ok.is_none() && call.ended_ms.is_some());
        assert_eq!(
            status(call, &body, Some(3_000)),
            ("No result".to_owned(), *theme::FAINT, false)
        );
    }

    #[test]
    fn edit_comes_from_the_file_edit_not_the_truncated_input() {
        let mut m = Model::new(1000);
        let old = "a".repeat(10_000);
        let new = format!("{old}\nb");
        m.push(ev(
            1,
            start(
                "e",
                "Edit",
                json!({"file_path": "src/x.rs", "old_string": old, "new_string": new}),
            ),
        ));
        m.push(ev(
            1,
            EventKind::FileEdit {
                path: "src/x.rs".into(),
                edits: vec![TextEdit {
                    old: old.clone(),
                    new: new.clone(),
                    replace_all: false,
                }],
                language: "rust".into(),
            },
        ));
        m.push(ev(2, end("e", "Edit", true, "")));
        // The model keeps only 4 KB of the input.
        let kept = m.tool("e").expect("call").input.to_string();
        assert!(kept.len() < 10_000, "input was truncated in the model");
        let Some(DetailBody::Edit { path, hunks }) = DetailBody::from(&m, "e") else {
            panic!("an edit body");
        };
        assert_eq!(path, "src/x.rs");
        assert_eq!(hunks, vec![(old, new)]);
        let rows = diff_rows(&hunks);
        assert!(rows.contains(&DiffRow::Added("b".into())));
        assert_eq!(
            open_actions(&m, "e"),
            vec![
                UiAction::FocusFile("src/x.rs".into()),
                UiAction::FocusPanel(glassbox_core::layout::PanelId::Code)
            ]
        );
        let call = m.tool("e").expect("call");
        assert_eq!(
            status(
                call,
                &DetailBody::Generic {
                    json: String::new()
                },
                None
            )
            .0,
            "Succeeded \u{b7} 2.14s"
        );
    }

    #[test]
    fn mcp_and_generic_bodies() {
        let mut m = Model::new(1000);
        m.push(ev(
            1,
            start(
                "m",
                "mcp__blender__execute_code",
                json!({"code": "print(1)\nprint(2)", "timeout": 5}),
            ),
        ));
        m.push(ev(
            2,
            start("w", "WebFetch", json!({"url": "https://x.test"})),
        ));
        m.push(ev(
            3,
            start("g", "Grep", json!({"pattern": "fn a", "path": "src"})),
        ));
        m.push(ev(4, end("g", "Grep", true, "Found 3 files\na\nb\nc")));
        let Some(DetailBody::Mcp { server, tool, args }) = DetailBody::from(&m, "m") else {
            panic!("an MCP body");
        };
        assert_eq!(
            (server.as_str(), tool.as_str()),
            ("blender", "execute_code")
        );
        assert_eq!(
            args,
            vec![
                ("code".to_owned(), "print(1) print(2)".to_owned()),
                ("timeout".to_owned(), "5".to_owned())
            ]
        );
        let Some(DetailBody::Generic { json }) = DetailBody::from(&m, "w") else {
            panic!("a generic body");
        };
        assert!(json.contains("\"url\": \"https://x.test\""));
        assert_eq!(
            DetailBody::from(&m, "g"),
            Some(DetailBody::Search {
                pattern: "fn a".into(),
                path: Some("src".into()),
                count: Some(3),
            })
        );
        assert_eq!(result_count("No files found"), Some(0));
        assert!(open_actions(&m, "w").is_empty());
    }

    #[test]
    fn raw_json_is_capped_on_a_char_boundary() {
        let big = json!({"x": "é".repeat(MAX_DETAIL_BYTES)});
        let s = pretty_json(&big);
        assert!(s.len() < MAX_DETAIL_BYTES + 100);
        assert!(s.contains("truncated"));
        assert_eq!(clip_bytes("héllo", 2), "h");
    }

    #[test]
    fn dock_follows_the_central_area() {
        assert_eq!(dock_mode(1424.0, 800.0), DockMode::Right);
        assert_eq!(dock_mode(1100.0, 2000.0), DockMode::Right);
        assert_eq!(dock_mode(1064.0, 1830.0), DockMode::Bottom);
        assert_eq!(
            dock_mode(700.0, 899.0),
            DockMode::DrillIn,
            "not tall enough"
        );
        assert_eq!(
            dock_mode(800.0, 1000.0),
            DockMode::DrillIn,
            "not narrow enough"
        );
        assert_eq!(dock_mode(304.0, 156.0), DockMode::DrillIn);
        assert_eq!(dock_mode(100.0, 60.0), DockMode::None);
        assert_eq!(dock_mode(f32::NAN, 500.0), DockMode::None);
    }

    #[test]
    fn durations_and_sizes() {
        assert_eq!(pill_duration(850), "850ms");
        assert_eq!(pill_duration(2140), "2.14s");
        assert_eq!(pill_duration(192_000), "3m12s");
        assert_eq!(byte_size(512), "512 B");
        assert_eq!(byte_size(2355), "2.3 KB");
    }
}
