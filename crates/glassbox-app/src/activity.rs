//! Activity panel: newest-first feed of tool calls (grouped under subagents), prompts, assistant
//! text, MCP messages and status lines.

use std::collections::HashSet;

use egui::{Color32, FontId, Rect, Sense, Stroke, Vec2, pos2, vec2};
use glassbox_core::event::{EventKind, Level, SessionKey};
use glassbox_core::model::{Model, Speaker, ToolCall};
use glassbox_core::normalize::truncate_chars;

use crate::motion::{Class, FrameCtx};
use crate::theme;

/// Most rows rendered.
pub const MAX_ROWS: usize = 300;
/// Lines shown for collapsed transcript entries.
const COLLAPSED_LINES: usize = 3;
/// Running tools older than this stop spinning (their end was probably lost).
pub const SPIN_LIMIT_MS: u64 = 10 * 60_000;
/// Largest pretty-printed input shown in the details window.
pub const MAX_DETAIL_BYTES: usize = 64 * 1024;

/// One feed row (indices refer to the model the rows were built from).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// `model.tool_calls()[i]`.
    Tool(usize),
    /// `model.transcript()[i]`.
    Transcript(usize),
    /// `model.events()[i]` (MCP message or status line).
    Event(usize),
    /// A subagent: session key and index into `session.agents`.
    Agent(SessionKey, usize),
}

/// Cache key: rows are rebuilt only when the model or the filter changes.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct RowsKey {
    last_seq: u64,
    events: usize,
    tools: usize,
    transcript: usize,
    filter: Option<SessionKey>,
    replay: Option<u64>,
}

/// Builds the feed rows, newest first, capped at [`MAX_ROWS`].
pub fn build_rows(model: &Model, filter: Option<&SessionKey>) -> Vec<Row> {
    let keep = |s: &SessionKey| filter.is_none_or(|f| f == s);
    // (timestamp, rank, insertion order, row): within one source, later entries are newer, so the
    // insertion order breaks timestamp ties (bursts of hook events often share a millisecond).
    let mut rows: Vec<(u64, u64, usize, Row)> = Vec::new();
    let push = |rows: &mut Vec<(u64, u64, usize, Row)>, ts: u64, rank: u64, row: Row| {
        let n = rows.len();
        rows.push((ts, rank, n, row));
    };
    for (i, t) in model.tool_calls().iter().enumerate() {
        if keep(&t.session) {
            push(&mut rows, t.started_ms, 2, Row::Tool(i));
        }
    }
    for (i, t) in model.transcript().iter().enumerate() {
        if keep(&t.session) {
            push(&mut rows, t.ts_ms, 2, Row::Transcript(i));
        }
    }
    // GlassBox narration arrives both as a `status_note` tool call and as a status line: show
    // it once (as the tool row, which carries its state).
    let narrated: HashSet<&str> = model
        .tool_calls()
        .iter()
        .filter(|t| tool_look(&t.tool).narration)
        .map(|t| t.summary.as_str())
        .collect();
    for (i, e) in model.events().iter().enumerate() {
        if let EventKind::Status { text, .. } = &e.kind
            && narrated.contains(text.as_str())
        {
            continue;
        }
        if matches!(
            e.kind,
            EventKind::McpMessage { .. } | EventKind::Status { .. }
        ) && keep(&e.session)
        {
            push(&mut rows, e.ts_ms, 2, Row::Event(i));
        }
    }
    for (key, s) in model.sessions() {
        if !keep(key) {
            continue;
        }
        for (i, a) in s.agents.iter().enumerate() {
            // Sorts before (below, in newest-first order) tools started at the same instant.
            push(&mut rows, a.started_ms, 1, Row::Agent(key.clone(), i));
        }
    }
    // Newest first; for equal timestamps, later-inserted rows first.
    rows.sort_by_key(|r| std::cmp::Reverse((r.0, r.1, r.2)));
    rows.truncate(MAX_ROWS);
    rows.into_iter().map(|(_, _, _, r)| r).collect()
}

/// State of the activity panel.
#[derive(Default)]
pub struct ActivityView {
    key: RowsKey,
    rows: Vec<Row>,
    expanded: HashSet<(String, u64)>,
    /// Tool call shown in the details window.
    pub detail: Option<ToolDetail>,
}

/// Cached content of the tool details window.
pub struct ToolDetail {
    /// Tool call id.
    pub id: String,
    /// Pretty-printed (truncated) input.
    pub input: String,
    /// Output preview.
    pub output: String,
    /// Status line.
    pub status: String,
    /// Tool name (for the icon and colour).
    pub tool: String,
    /// Outcome: `None` while running.
    pub ok: Option<bool>,
    /// One-line summary of the call.
    pub summary: String,
}

impl ToolDetail {
    fn from_call(t: &ToolCall) -> ToolDetail {
        let pretty = serde_json::to_string_pretty(&t.input).unwrap_or_default();
        let input = if pretty.len() > MAX_DETAIL_BYTES {
            let mut cut = MAX_DETAIL_BYTES;
            while cut > 0 && !pretty.is_char_boundary(cut) {
                cut -= 1;
            }
            format!(
                "{}\n… (truncated, {} bytes total)",
                &pretty[..cut],
                pretty.len()
            )
        } else {
            pretty
        };
        let status = match t.ok {
            None => "running".to_string(),
            Some(true) => "succeeded".to_string(),
            Some(false) => "failed".to_string(),
        };
        let dur = t
            .duration_ms
            .or_else(|| t.ended_ms.map(|e| e.saturating_sub(t.started_ms)));
        ToolDetail {
            id: t.id.clone(),
            tool: t.tool.clone(),
            ok: t.ok,
            summary: truncate_chars(&t.summary, 200),
            input,
            output: t.output_preview.clone(),
            status: match dur {
                Some(d) if d > 0 => format!("{status} in {}", format_duration(d)),
                Some(_) => status,
                None => status,
            },
        }
    }
}

/// Formats a duration compactly ("850 ms", "2.4 s", "3m 05s").
pub fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        #[allow(clippy::cast_precision_loss)]
        let s = ms as f64 / 1000.0;
        format!("{s:.1} s")
    } else {
        format!("{}m {:02}s", ms / 60_000, (ms / 1000) % 60)
    }
}

/// Paints a small spinner (an arc) at `center`; the phase advances at 10 steps per second.
pub fn paint_spinner(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    time_s: f64,
    color: Color32,
) {
    let step = (time_s * 10.0).floor();
    #[allow(clippy::cast_possible_truncation)]
    let start = (step * 0.6).rem_euclid(std::f64::consts::TAU) as f32;
    let n = 10;
    let points: Vec<egui::Pos2> = (0..=n)
        .map(|k| {
            #[allow(clippy::cast_precision_loss)]
            let a = start + (k as f32 / n as f32) * 4.2;
            center + radius * Vec2::new(a.cos(), a.sin())
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.6, color)));
}

impl ActivityView {
    /// Clears cached rows and selections.
    pub fn reset(&mut self) {
        *self = ActivityView::default();
    }

    /// Draws the feed into `content` and its counts into the slot's title `bar`. A visible
    /// running-tool spinner asks the frame clock for 10 fps (a still glyph with Reduce Motion).
    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        content: Rect,
        bar: Rect,
        model: &Model,
        filter: Option<&SessionKey>,
        replay: Option<u64>,
        fx: &mut FrameCtx,
    ) {
        let now_ms = fx.now_ms;
        let painter = ui.painter_at(content);
        let key = RowsKey {
            last_seq: model.last_seq(),
            events: model.events().len(),
            tools: model.tool_calls().len(),
            transcript: model.transcript().len(),
            filter: filter.cloned(),
            replay,
        };
        if key != self.key {
            self.rows = build_rows(model, filter);
            self.key = key;
        }

        // Counts in the title bar.
        let (mut tools, mut running) = (0usize, 0usize);
        for t in model
            .tool_calls()
            .iter()
            .filter(|t| filter.is_none_or(|f| *f == t.session))
        {
            tools += 1;
            if t.ok.is_none() && now_ms.saturating_sub(t.started_ms) < SPIN_LIMIT_MS {
                running += 1;
            }
        }
        if tools > 0 {
            let meta = if running > 0 {
                format!("{tools} tools · {running} running")
            } else {
                format!("{tools} tools")
            };
            crate::chrome::bar_meta(ui, bar, bar.max.x, &meta, theme::FAINT);
        }

        if self.rows.is_empty() {
            theme::empty_state(
                &painter,
                content,
                theme::icon::PULSE,
                "No activity yet",
                "Run `glassbox demo`, or start working in Claude Code or Claude Desktop.",
            );
            return;
        }

        let time_s = if fx.reduce_motion { 0.0 } else { fx.time_s };
        let mut spinning = false;
        let mut open_detail = None;
        let mut toggle_expand = None;
        let inner = content.shrink2(vec2(theme::PAD - 4.0, 6.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.set_clip_rect(content.shrink(1.0).intersect(ui.clip_rect()));
        egui::ScrollArea::vertical()
            .id_salt("activity_scroll")
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for row in &self.rows {
                    match row {
                        Row::Tool(i) => {
                            let Some(t) = model.tool_calls().get(*i) else {
                                continue;
                            };
                            let (clicked, spins) = tool_row(ui, t, now_ms, time_s);
                            spinning |= spins;
                            if clicked {
                                open_detail = Some(*i);
                            }
                        }
                        Row::Transcript(i) => {
                            let Some(t) = model.transcript().get(*i) else {
                                continue;
                            };
                            let id = (t.session.as_str().to_string(), t.ts_ms);
                            let expanded = self.expanded.contains(&id);
                            if transcript_row(ui, t, expanded) {
                                toggle_expand = Some(id);
                            }
                        }
                        Row::Event(i) => {
                            let Some(e) = model.events().get(*i) else {
                                continue;
                            };
                            event_row(ui, &e.kind);
                        }
                        Row::Agent(key, i) => {
                            let Some(a) = model.sessions().get(key).and_then(|s| s.agents.get(*i))
                            else {
                                continue;
                            };
                            let name = a.agent_type.clone().unwrap_or_else(|| "subagent".into());
                            let state = if a.ended_ms.is_some() {
                                "done"
                            } else {
                                "running"
                            };
                            let text = format!("{name}  ·  {} tools  ·  {state}", a.tool_count);
                            icon_row(
                                ui,
                                theme::icon::ROBOT,
                                theme::AGENT,
                                &text,
                                theme::AGENT,
                                theme::small(),
                            );
                        }
                    }
                }
                if self.rows.len() >= MAX_ROWS {
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(format!("Showing the newest {MAX_ROWS} entries"))
                            .small()
                            .color(theme::FAINT),
                    );
                }
            });
        if let Some(id) = toggle_expand
            && !self.expanded.remove(&id)
        {
            if self.expanded.len() > 256 {
                self.expanded.clear();
            }
            self.expanded.insert(id);
        }
        if let Some(i) = open_detail.and_then(|i| model.tool_calls().get(i)) {
            self.detail = Some(ToolDetail::from_call(i));
        }
        if spinning && !fx.reduce_motion {
            fx.clock
                .want_in(std::time::Duration::ZERO, Class::Indicator);
        }
    }

    /// Shows the tool details window, if open. Refreshes it from `model` when the call finished.
    /// Test hook: opens the detail window for the tool call at `index`.
    #[cfg(test)]
    pub(crate) fn open_detail_at(&mut self, model: &Model, index: usize) {
        self.detail = model.tool_calls().get(index).map(ToolDetail::from_call);
    }

    pub fn detail_window(&mut self, ctx: &egui::Context, model: &Model) {
        let Some(d) = &self.detail else { return };
        if d.status == "running"
            && let Some(t) = model.tool(&d.id)
            && t.ok.is_some()
        {
            self.detail = Some(ToolDetail::from_call(t));
        }
        let Some(d) = &self.detail else { return };
        let mut open = true;
        let look = tool_look(&d.tool);
        let screen = ctx.content_rect();
        let width = (screen.width() - 32.0).clamp(220.0, 640.0);
        let body_h = (screen.height() - 150.0).max(60.0);
        let (status_color, status_icon) = match d.ok {
            None => (theme::WARN, theme::icon::HOURGLASS),
            Some(true) => (theme::OK, theme::icon::CHECK_CIRCLE),
            Some(false) => (theme::ERR, theme::icon::X_CIRCLE),
        };
        let well = |ui: &mut egui::Ui, text: &str| {
            egui::Frame::new()
                .fill(egui::Color32::from_rgb(0x0b, 0x0d, 0x11))
                .stroke(egui::Stroke::new(1.0, theme::BORDER))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(text)
                                .font(theme::mono())
                                .color(theme::TEXT),
                        )
                        .selectable(true)
                        .wrap(),
                    );
                });
        };
        let heading = |ui: &mut egui::Ui, text: &str| {
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(text.to_uppercase())
                    .size(theme::FONT_CAPTION)
                    .color(theme::FAINT),
            );
            ui.add_space(2.0);
        };
        egui::Window::new(
            egui::RichText::new(format!("{}  {}", look.icon, look.name)).color(look.color),
        )
        .id(egui::Id::unique("tool_detail"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .min_width(width)
        .max_width(width)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(screen.center())
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(format!("{status_icon} {}", d.status))
                        .size(theme::FONT_SMALL)
                        .color(status_color),
                );
                if !d.summary.is_empty() {
                    ui.label(
                        egui::RichText::new(&d.summary)
                            .size(theme::FONT_SMALL)
                            .color(theme::DIM),
                    );
                }
            });
            egui::ScrollArea::vertical()
                .id_salt("tool_detail_scroll")
                .max_height(body_h)
                .min_scrolled_height(body_h.min(480.0))
                .show(ui, |ui| {
                    heading(ui, "Input");
                    well(ui, &d.input);
                    heading(ui, "Output");
                    if d.output.is_empty() {
                        ui.label(
                            egui::RichText::new(if d.ok.is_none() {
                                "Waiting for the result…"
                            } else {
                                "No output"
                            })
                            .size(theme::FONT_SMALL)
                            .color(theme::FAINT),
                        );
                    } else {
                        well(ui, &d.output);
                    }
                    ui.add_space(4.0);
                });
        });
        if !open {
            self.detail = None;
        }
    }
}

/// Colour for a status level.
pub fn level_color(level: Level) -> Color32 {
    match level {
        Level::Info => theme::TEXT,
        Level::Success => theme::OK,
        Level::Warning => theme::WARN,
        Level::Error => theme::ERR,
    }
}

/// How a tool is presented: icon, colour and a friendly name.
pub struct ToolLook {
    /// Phosphor glyph.
    pub icon: &'static str,
    /// Icon colour.
    pub color: Color32,
    /// Display name.
    pub name: String,
    /// GlassBox narration (`status_note`): the summary is the message itself.
    pub narration: bool,
}

/// Presentation of a tool name (Claude Code built-ins, GlassBox's own tools, other MCP tools).
pub fn tool_look(tool: &str) -> ToolLook {
    use theme::icon;
    let look = |icon: &'static str, color: Color32, name: &str| ToolLook {
        icon,
        color,
        name: name.to_owned(),
        narration: false,
    };
    // GlassBox's own tools, via Claude Code (`mcp__glassbox__x`, `mcp__plugin_y_glassbox__x`) or
    // the MCP server itself (`x`).
    let gb = tool
        .strip_prefix("mcp__")
        .and_then(|r| r.split_once("__"))
        .filter(|(server, _)| *server == "glassbox" || server.ends_with("_glassbox"))
        .map(|(_, t)| t);
    match gb.unwrap_or(tool) {
        "scene_apply" => return look(icon::CUBE, theme::SCENE, "Scene"),
        "code_show" => return look(icon::CODE, theme::ACCENT, "Show code"),
        "preview_write" => return look(icon::BROWSER, theme::INFO, "Preview"),
        "status_note" => {
            return ToolLook {
                narration: true,
                ..look(icon::CHAT_TEXT, theme::SCENE, "Note")
            };
        }
        _ => {}
    }
    match tool {
        "Read" | "NotebookRead" => look(icon::FILE_TEXT, theme::INFO, tool),
        "Write" => look(icon::FILE_PLUS, theme::ACCENT, tool),
        "Edit" | "MultiEdit" | "NotebookEdit" => look(icon::PENCIL_SIMPLE, theme::ACCENT, tool),
        "Bash" | "BashOutput" | "KillShell" | "KillBash" | "PowerShell" => {
            look(icon::TERMINAL, theme::OK, tool)
        }
        "Grep" | "Glob" | "LS" | "ToolSearch" => look(icon::MAGNIFYING_GLASS, theme::DIM, tool),
        "WebFetch" | "WebSearch" => look(icon::GLOBE, theme::INFO, tool),
        "Task" | "Agent" => look(icon::ROBOT, theme::AGENT, tool),
        "TodoWrite" | "TaskCreate" | "TaskUpdate" => look(icon::LIST_BULLETS, theme::WARN, tool),
        _ if tool.starts_with("mcp__") => look(icon::PLUG, theme::DIM, &display_tool_name(tool)),
        _ => look(icon::WRENCH, theme::DIM, tool),
    }
}

/// One tool call row. Returns (clicked, spinner visible).
fn tool_row(ui: &mut egui::Ui, t: &ToolCall, now_ms: u64, time_s: f64) -> (bool, bool) {
    let nested = t.agent.is_some();
    let indent = if nested { 16.0 } else { 0.0 };
    let h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    let look = tool_look(&t.tool);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &look.name));
    if !ui.is_rect_visible(rect) {
        return (resp.clicked(), false);
    }
    let p = ui.painter_at(rect);
    if resp.hovered() {
        p.rect_filled(rect, egui::CornerRadius::same(6), theme::SURFACE_2);
    }
    if nested {
        p.line_segment(
            [
                pos2(rect.min.x + 6.0, rect.min.y),
                pos2(rect.min.x + 6.0, rect.max.y),
            ],
            Stroke::new(1.5, theme::AGENT.gamma_multiply(0.45)),
        );
    }
    let x0 = rect.min.x + indent;
    let cy = rect.center().y;

    // Status at the far right; duration left of it.
    let status_c = pos2(rect.max.x - 10.0, cy);
    let mut spins = false;
    match t.ok {
        None => {
            if now_ms.saturating_sub(t.started_ms) < SPIN_LIMIT_MS {
                paint_spinner(&p, status_c, 5.0, time_s, theme::ACCENT);
                spins = true;
            } else {
                p.text(
                    status_c,
                    egui::Align2::CENTER_CENTER,
                    "…",
                    theme::small(),
                    theme::FAINT,
                );
            }
        }
        Some(true) => paint_check(&p, status_c, theme::OK),
        Some(false) => paint_cross(&p, status_c, theme::ERR),
    }
    let dur = match (t.duration_ms, t.ended_ms) {
        (Some(d), _) => d,
        (None, Some(e)) => e.saturating_sub(t.started_ms),
        (None, None) => 0,
    };
    let mut right = status_c.x - 12.0;
    if dur > 0 && rect.width() > 260.0 {
        let g = p.text(
            pos2(right, cy),
            egui::Align2::RIGHT_CENTER,
            format_duration(dur),
            theme::caption(),
            theme::FAINT,
        );
        right = g.min.x - 8.0;
    }

    // Icon tile.
    let tile = Rect::from_center_size(pos2(x0 + 11.0, cy), vec2(20.0, 20.0));
    p.rect_filled(
        tile,
        egui::CornerRadius::same(5),
        look.color.gamma_multiply(0.14),
    );
    p.text(
        tile.center(),
        egui::Align2::CENTER_CENTER,
        look.icon,
        FontId::proportional(13.0),
        look.color,
    );

    let text_x = tile.max.x + 8.0;
    let clip = p.with_clip_rect(Rect::from_min_max(
        pos2(text_x, rect.min.y),
        pos2(right, rect.max.y),
    ));
    let summary = t.summary.replace('\n', " ");
    if look.narration {
        clip.text(
            pos2(text_x, cy),
            egui::Align2::LEFT_CENTER,
            summary,
            theme::body(),
            theme::TEXT,
        );
    } else {
        let ng = clip.text(
            pos2(text_x, cy),
            egui::Align2::LEFT_CENTER,
            &look.name,
            theme::body(),
            theme::TEXT,
        );
        if !summary.is_empty() && right - ng.max.x > 24.0 {
            clip.text(
                pos2(ng.max.x + 8.0, cy),
                egui::Align2::LEFT_CENTER,
                summary,
                theme::small(),
                theme::DIM,
            );
        }
    }
    let clicked = resp.on_hover_text("Click for input and output").clicked();
    (clicked, spins)
}

/// A row with a leading icon and one line of (truncated) text.
fn icon_row(
    ui: &mut egui::Ui,
    glyph: &str,
    glyph_c: Color32,
    text: &str,
    text_c: Color32,
    font: FontId,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter_at(rect);
    let cy = rect.center().y;
    p.text(
        pos2(rect.min.x + 11.0, cy),
        egui::Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(13.0),
        glyph_c,
    );
    p.text(
        pos2(rect.min.x + 29.0, cy),
        egui::Align2::LEFT_CENTER,
        text,
        font,
        text_c,
    );
}

/// A prompt or assistant message. Returns true if "show more/less" was clicked.
fn transcript_row(
    ui: &mut egui::Ui,
    t: &glassbox_core::model::TranscriptEntry,
    expanded: bool,
) -> bool {
    let (who, glyph, color) = match t.speaker {
        Speaker::User => ("You", theme::icon::USER, theme::ACCENT),
        Speaker::Assistant => ("Claude", theme::icon::SPARKLE, theme::INFO),
    };
    let lines: Vec<&str> = t.text.lines().collect();
    let long = lines.len() > COLLAPSED_LINES || t.text.len() > 400;
    let shown = if expanded || !long {
        truncate_chars(&t.text, 20_000)
    } else {
        truncate_chars(
            &lines
                .iter()
                .take(COLLAPSED_LINES)
                .copied()
                .collect::<Vec<_>>()
                .join("\n"),
            400,
        )
    };
    let mut toggled = false;
    ui.add_space(4.0);
    let frame = egui::Frame::new()
        .fill(color.gamma_multiply(0.06))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.18)))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 7));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(egui::RichText::new(glyph).color(color).size(14.0));
            ui.label(
                egui::RichText::new(who)
                    .color(color)
                    .size(theme::FONT_SMALL),
            );
            if !t.complete {
                ui.label(
                    egui::RichText::new("typing…")
                        .color(theme::FAINT)
                        .size(theme::FONT_CAPTION),
                );
            }
        });
        ui.add(egui::Label::new(egui::RichText::new(shown).color(theme::TEXT)).wrap());
        if long {
            let label = if expanded { "Show less" } else { "Show more" };
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(label)
                            .size(theme::FONT_CAPTION)
                            .color(color),
                    )
                    .frame(false),
                )
                .clicked()
            {
                toggled = true;
            }
        }
    });
    ui.add_space(4.0);
    toggled
}

/// An MCP message or status line.
fn event_row(ui: &mut egui::Ui, kind: &EventKind) {
    match kind {
        EventKind::McpMessage {
            server,
            direction,
            method,
            summary,
        } => {
            let glyph = match direction {
                glassbox_core::protocol::Direction::ClientToServer => theme::icon::ARROW_RIGHT,
                glassbox_core::protocol::Direction::ServerToClient => theme::icon::ARROW_LEFT,
            };
            let text = format!(
                "{server}  {}  {}",
                method.as_deref().unwrap_or(""),
                truncate_chars(summary, 160)
            );
            icon_row(
                ui,
                glyph,
                theme::FAINT,
                &text,
                theme::FAINT,
                theme::caption(),
            );
        }
        EventKind::Status { text, level } => {
            let (glyph, c) = match level {
                Level::Info => (theme::icon::INFO, theme::DIM),
                Level::Success => (theme::icon::CHECK_CIRCLE, theme::OK),
                Level::Warning => (theme::icon::WARNING, theme::WARN),
                Level::Error => (theme::icon::X_CIRCLE, theme::ERR),
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add_space(4.0);
                ui.label(egui::RichText::new(glyph).color(c).size(13.0));
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(truncate_chars(text, 300))
                            .color(if *level == Level::Info { theme::DIM } else { c })
                            .size(theme::FONT_SMALL),
                    )
                    .wrap(),
                );
            });
        }
        _ => {}
    }
}

/// Paints a check mark centred at `c` (drawn, so it needs no emoji font).
pub fn paint_check(painter: &egui::Painter, c: egui::Pos2, color: Color32) {
    let pts = vec![
        c + vec2(-4.0, 0.0),
        c + vec2(-1.2, 3.0),
        c + vec2(4.0, -3.5),
    ];
    painter.add(egui::Shape::line(pts, Stroke::new(1.8, color)));
}

/// Paints a cross centred at `c`.
pub fn paint_cross(painter: &egui::Painter, c: egui::Pos2, color: Color32) {
    let s = Stroke::new(1.8, color);
    painter.line_segment([c + vec2(-3.5, -3.5), c + vec2(3.5, 3.5)], s);
    painter.line_segment([c + vec2(-3.5, 3.5), c + vec2(3.5, -3.5)], s);
}

/// Shortens MCP tool names: `mcp__server__tool` → `server · tool`.
pub fn display_tool_name(tool: &str) -> String {
    if let Some(rest) = tool.strip_prefix("mcp__")
        && let Some((server, name)) = rest.split_once("__")
    {
        return format!("{server} · {name}");
    }
    tool.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::event::{Event, Origin};

    #[test]
    fn durations() {
        assert_eq!(format_duration(850), "850 ms");
        assert_eq!(format_duration(2400), "2.4 s");
        assert_eq!(format_duration(185_000), "3m 05s");
    }

    #[test]
    fn tool_names() {
        assert_eq!(
            display_tool_name("mcp__glassbox__scene_apply"),
            "glassbox · scene_apply"
        );
        assert_eq!(display_tool_name("Bash"), "Bash");
    }

    #[test]
    fn tool_looks() {
        assert_eq!(tool_look("mcp__glassbox__scene_apply").name, "Scene");
        assert_eq!(
            tool_look("mcp__plugin_gb_glassbox__status_note").name,
            "Note"
        );
        assert!(tool_look("status_note").narration);
        assert_eq!(
            tool_look("mcp__github__create_issue").name,
            "github · create_issue"
        );
        assert_eq!(tool_look("Bash").icon, theme::icon::TERMINAL);
        assert_eq!(tool_look("Weird").name, "Weird");
    }

    #[test]
    fn rows_are_newest_first_and_filtered() {
        let mut m = Model::new(100);
        let s1 = SessionKey::new("a");
        let s2 = SessionKey::new("b");
        for (ts, s) in [(10, &s1), (20, &s2), (30, &s1)] {
            m.push(Event::new(
                ts,
                Origin::ClaudeCode,
                s.clone(),
                EventKind::Status {
                    text: format!("t{ts}"),
                    level: Level::Info,
                },
            ));
        }
        let rows = build_rows(&m, None);
        assert_eq!(rows, vec![Row::Event(2), Row::Event(1), Row::Event(0)]);
        let rows = build_rows(&m, Some(&s1));
        assert_eq!(rows, vec![Row::Event(2), Row::Event(0)]);
    }
}
