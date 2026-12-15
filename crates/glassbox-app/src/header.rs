//! Header bar: brand, the "Now" state pill, problems, session picker, stats and window controls.
//!
//! Responsive: everything is placed by measured width with explicit priorities, so nothing ever
//! overlaps. The state pill is measured first and never dropped (below 360pt it is compact: its
//! glyph, short headline and timer, and the wordmark makes way); then come the problems chip,
//! the session picker (a two-letter monogram at 520pt and below), the stats (from 1100pt) and
//! last the wordmark. Below 600pt the toolbar folds into a single menu.
//!
//! Drawing never mutates app state directly (the model being drawn may be borrowed); it pushes
//! [`UiAction`]s that the app applies after the frame's panels are drawn.

use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, CornerRadius, Rect, Sense, Stroke, pos2, vec2};
use glassbox_core::event::SessionKey;
use glassbox_core::layout::PanelId;
use glassbox_core::loopwatch::{Problem, ProblemIndex};
use glassbox_core::model::Model;
use glassbox_core::normalize::truncate_chars;

pub use crate::actions::UiAction;
use crate::activity;
use crate::app::human_count;
use crate::glance::{self, Glance};
use crate::hotkeys::HotkeyAction;
use crate::motion::{self, Class, FrameCtx};
use crate::settings::QualitySetting;
use crate::theme::{self, icon};

/// Read-only inputs for the header.
pub struct HeaderInfo<'a> {
    /// IPC failed to bind.
    pub ipc_error: bool,
    /// When the last event arrived.
    pub last_event_at: Option<Instant>,
    /// HUD mode on.
    pub hud: bool,
    /// Pinned on top.
    pub pinned: bool,
    /// Current quality.
    pub quality: QualitySetting,
    /// Timeline is replaying.
    pub replaying: bool,
    /// Preview button enabled.
    pub preview_available: bool,
    /// Port of the running preview server, if it started.
    pub preview_port: Option<u16>,
    /// Wall clock, ms.
    pub now_ms: u64,
    /// Panel opacity.
    pub opacity: f32,
    /// The window is fullscreen.
    pub fullscreen: bool,
    /// Do-not-disturb is on.
    pub dnd: bool,
    /// What Claude is doing now (the state pill).
    pub glance: &'a Glance,
    /// Problems of the shown sessions (the problems chip).
    pub problems: &'a ProblemIndex,
}

/// Width below which the toolbar folds into a menu.
const FOLD_W: f32 = 600.0;
/// Width at and below which the session picker shrinks to a monogram.
const MONOGRAM_W: f32 = 520.0;
/// Width from which the stats are shown.
const STATS_W: f32 = 1100.0;
/// Width of the monogram session picker.
const MONOGRAM_PICKER_W: f32 = 52.0;
/// Problems listed in the chip's popup.
const MAX_LISTED_PROBLEMS: usize = 20;
/// The problems chip pulses once for this long when the count goes up.
const CHIP_PULSE: Duration = Duration::from_millis(600);
/// Gap between header items.
const ITEM_GAP: f32 = 10.0;

/// Draws the header. `filter` is the session picker's selection.
pub fn header_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    view: &Model,
    info: &HeaderInfo,
    filter: &mut Option<SessionKey>,
    fx: &mut FrameCtx,
) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        CornerRadius::ZERO,
        theme::with_opacity(theme::BG, info.opacity),
    );
    painter.line_segment(
        [
            rect.left_bottom() - vec2(0.0, 0.5),
            rect.right_bottom() - vec2(0.0, 0.5),
        ],
        Stroke::new(
            1.0,
            theme::with_opacity(theme::BORDER, info.opacity.max(0.6)),
        ),
    );
    let inner = rect.shrink2(vec2(theme::GAP + 2.0, 0.0));
    if inner.width() < 40.0 || inner.height() < 16.0 {
        return;
    }
    let cy = rect.center().y;
    let w = inner.width();

    // ---- Right: toolbar (or its menu) -----------------------------------------------------
    let fold = w < FOLD_W;
    let tool_w = if fold {
        BTN_W
    } else {
        toolbar_width(&painter, info)
    };
    let tool_rect = Rect::from_min_max(
        pos2(inner.max.x - tool_w, cy - theme::CONTROL_H / 2.0),
        pos2(inner.max.x, cy + theme::CONTROL_H / 2.0),
    );
    let mut tool_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(tool_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    tool_ui.spacing_mut().item_spacing.x = 2.0;
    if fold {
        let r = theme::icon_button(&mut tool_ui, icon::DOTS_THREE, false, true, "Menu");
        egui::Popup::menu(&r).show(|ui| {
            ui.set_min_width(220.0);
            menu_items(ui, info, fx.actions, true);
        });
    } else {
        toolbar(&mut tool_ui, info, fx.actions);
    }
    let right_limit = tool_rect.min.x - 12.0;

    // ---- Measure, in priority order -------------------------------------------------------
    let mut x = inner.min.x;
    let logo = Rect::from_center_size(pos2(x + 12.0, cy), vec2(24.0, 24.0));
    let show_logo = logo.max.x < right_limit;
    if show_logo {
        x = logo.max.x + ITEM_GAP;
    }
    let moon_w = if info.dnd { 22.0 } else { 0.0 };
    let avail = (right_limit - x - moon_w).max(0.0);
    let g = info.glance;
    let compact = rect.width() < glance::COMPACT_BELOW_W || avail < glance::MIN_PILL_W;
    let pill_want = if compact {
        glance::pill_width(&painter, g, true).min(avail)
    } else {
        glance::pill_width(&painter, g, false)
            .clamp(glance::MIN_PILL_W, glance::MAX_PILL_W)
            .min(avail)
    };
    // At first the pill leaves room for the items after it; it takes back what they leave.
    let mut pill_w = if compact {
        pill_want
    } else {
        pill_want.min((avail * 0.6).max(glance::MIN_PILL_W))
    };
    let mut left = avail - pill_w;

    let unresolved: Vec<&Problem> = info.problems.unresolved().collect();
    // Counted every frame, so a problem after the chip was hidden (count 0) still pulses.
    let chip_pulse = problems_pulse(ui, unresolved.len(), fx.time_s);
    let chip_text = format!("\u{d7} {}", unresolved.len());
    let chip_w = if unresolved.is_empty() {
        0.0
    } else {
        painter
            .layout_no_wrap(chip_text.clone(), theme::caption(), theme::ERR)
            .size()
            .x
            + 14.0
    };
    let show_chip = chip_w > 0.0 && chip_w + 8.0 <= left;
    if show_chip {
        left -= chip_w + 8.0;
    }

    let replay_w = if info.replaying {
        theme::pill_width(&painter, "Replaying history", true)
            + 6.0
            + theme::pill_width(&painter, "Back to live", false)
    } else {
        0.0
    };
    let show_replay = info.replaying && replay_w + ITEM_GAP <= left;
    if show_replay {
        left -= replay_w + ITEM_GAP;
    }

    let full_picker = (w * 0.22).clamp(120.0, 230.0);
    let picker_w = if w > MONOGRAM_W && full_picker + ITEM_GAP <= left {
        Some(full_picker)
    } else if w > MONOGRAM_W && left - ITEM_GAP >= 120.0 {
        Some(left - ITEM_GAP)
    } else if MONOGRAM_PICKER_W + ITEM_GAP <= left && w >= 300.0 {
        Some(MONOGRAM_PICKER_W)
    } else {
        None
    };
    if let Some(pw) = picker_w {
        left -= pw + ITEM_GAP;
    }

    let stats = if w >= STATS_W {
        header_stats(view, filter.as_ref(), info.now_ms)
    } else {
        Vec::new()
    };
    let stat_ws: Vec<f32> = stats
        .iter()
        .map(|(t, _, _)| {
            painter
                .layout_no_wrap(t.clone(), theme::small(), theme::DIM)
                .size()
                .x
                + 14.0
        })
        .collect();
    let stats_w: f32 = stat_ws.iter().sum();
    let show_stats = !stats.is_empty() && stats_w + 16.0 <= left;
    if show_stats {
        left -= stats_w + 16.0;
    }
    let grow = (pill_want - pill_w).clamp(0.0, left.max(0.0));
    pill_w += grow;
    left -= grow;
    // A pill too narrow for its full headline shows the short one: no empty capsule after it.
    let fitted = glance::fitted_width(&painter, g, pill_w, compact).max(if compact {
        0.0
    } else {
        glance::MIN_PILL_W.min(pill_w)
    });
    left += pill_w - fitted.min(pill_w);
    pill_w = fitted.min(pill_w);
    let wordmark = painter.layout_no_wrap("GlassBox".to_owned(), theme::heading(), theme::TEXT);
    // The wordmark ranks last: a compact pill gets the room first.
    let show_wordmark = show_logo && !compact && wordmark.size().x + 16.0 <= left;

    // ---- Place, left to right -------------------------------------------------------------
    if show_logo {
        paint_logo(&painter, logo, info);
    }
    if show_wordmark {
        let ww = wordmark.size().x;
        painter.galley(pos2(x, cy - wordmark.size().y / 2.0), wordmark, theme::TEXT);
        x += ww + 16.0;
    }
    if info.dnd {
        let r = Rect::from_center_size(pos2(x + 8.0, cy), vec2(16.0, 20.0));
        painter.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            icon::MOON,
            theme::icon_font(),
            theme::DIM,
        );
        ui.interact(r, ui.scope_id().with("hdr_dnd"), Sense::hover())
            .on_hover_text("Do not disturb: alerts are off");
        x += moon_w;
    }
    let pill_rect = Rect::from_min_size(
        pos2(x, cy - theme::PILL_H / 2.0),
        vec2(pill_w, theme::PILL_H),
    );
    if pill_w >= 2.0 * 7.0 {
        let resp = glance::paint_pill(ui, pill_rect, g, fx, compact);
        if resp.clicked() {
            fx.actions.push(UiAction::PillClicked);
        }
    }
    // The gaps below match the widths reserved above.
    x = pill_rect.max.x;
    if show_chip {
        x += 8.0;
        problems_chip(
            ui,
            pos2(x, cy),
            &chip_text,
            &unresolved,
            chip_pulse,
            info.now_ms,
            fx,
        );
        x += chip_w;
    }
    if show_replay {
        x = replay_controls(ui, &painter, x + ITEM_GAP, cy, fx.actions);
    }
    if let Some(pw) = picker_w {
        session_picker(ui, view, filter, pos2(x + ITEM_GAP, cy), pw);
    }
    if show_stats {
        let clip = painter.with_clip_rect(Rect::from_min_max(
            pos2(right_limit - stats_w, rect.min.y),
            pos2(right_limit, rect.max.y),
        ));
        let mut sx = right_limit - stats_w;
        for ((text, c, tip), sw) in stats.iter().zip(stat_ws) {
            let r = Rect::from_min_size(pos2(sx, cy - 11.0), vec2(sw, 22.0));
            let resp = ui.interact(
                r,
                ui.scope_id().with(("hdr_stat", tip.as_str())),
                egui::Sense::hover(),
            );
            resp.on_hover_text(tip.as_str());
            clip.text(
                pos2(sx + 7.0, cy),
                egui::Align2::LEFT_CENTER,
                text,
                theme::small(),
                *c,
            );
            sx += sw;
        }
    }
}

/// The logo with its live dot.
fn paint_logo(painter: &egui::Painter, logo: Rect, info: &HeaderInfo) {
    painter.rect_filled(
        logo,
        CornerRadius::same(7),
        theme::ACCENT.gamma_multiply(0.18),
    );
    painter.rect_stroke(
        logo,
        CornerRadius::same(7),
        Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.5)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        logo.center(),
        egui::Align2::CENTER_CENTER,
        icon::CUBE_TRANSPARENT,
        egui::FontId::proportional(15.0),
        theme::ACCENT,
    );
    let live = info
        .last_event_at
        .is_some_and(|t| t.elapsed() < crate::app::LIVE_WINDOW);
    let dot = if info.ipc_error {
        Some(theme::ERR)
    } else if live {
        Some(theme::OK)
    } else {
        None
    };
    if let Some(c) = dot {
        let p = logo.right_top() + vec2(-1.0, 1.0);
        painter.circle_filled(p, 4.0, c);
        painter.circle_stroke(p, 4.0, Stroke::new(1.5, theme::BG));
    }
}

/// The "Replaying history" pill and its "Back to live" button; returns their right edge.
fn replay_controls(
    ui: &egui::Ui,
    painter: &egui::Painter,
    x: f32,
    cy: f32,
    actions: &mut Vec<UiAction>,
) -> f32 {
    let r = theme::pill(
        painter,
        pos2(x, cy),
        "Replaying history",
        theme::WARN,
        theme::WARN.gamma_multiply(0.14),
        Some(theme::WARN),
    );
    let x = r.max.x + 6.0;
    let bw = theme::pill_width(painter, "Back to live", false);
    let br = Rect::from_min_size(pos2(x, cy - 10.0), vec2(bw, 20.0));
    let resp = ui.interact(br, ui.scope_id().with("hdr_go_live"), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Back to live"));
    let bg = if resp.hovered() {
        theme::SURFACE_3
    } else {
        theme::SURFACE_2
    };
    theme::pill(painter, pos2(x, cy), "Back to live", theme::TEXT, bg, None);
    if resp.clicked() {
        actions.push(UiAction::GoLive);
    }
    br.max.x
}

/// The session picker at `pos` (left-centre), `width` wide; at [`MONOGRAM_PICKER_W`] it shows
/// a two-letter monogram.
fn session_picker(
    ui: &mut egui::Ui,
    view: &Model,
    filter: &mut Option<SessionKey>,
    pos: egui::Pos2,
    width: f32,
) {
    let label = match filter.as_ref() {
        Some(k) => view
            .sessions()
            .get(k)
            .map_or_else(|| k.as_str().to_string(), |s| s.label.clone()),
        None => view
            .active_session()
            .map_or_else(|| "No session yet".to_string(), |s| s.label.clone()),
    };
    let all_suffix = if filter.is_none() && view.sessions().len() > 1 {
        "  \u{b7} all"
    } else {
        ""
    };
    let monogram = width <= MONOGRAM_PICKER_W;
    let shown = if monogram {
        monogram_of(&label)
    } else {
        let chars = ((width - 40.0) / 7.0).max(8.0) as usize;
        truncate_chars(&format!("{label}{all_suffix}"), chars)
    };
    let mut sessions: Vec<_> = view.sessions().values().collect();
    sessions.sort_by_key(|s| std::cmp::Reverse(s.last_ms));
    let r = Rect::from_min_size(pos2(pos.x, pos.y - 13.0), vec2(width, 26.0));
    let mut pui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(r)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    pui.spacing_mut().interact_size.y = 26.0;
    pui.spacing_mut().button_padding = vec2(if monogram { 6.0 } else { 10.0 }, 4.0);
    egui::ComboBox::from_id_salt("session_picker")
        .selected_text(egui::RichText::new(shown).color(theme::TEXT))
        .width(width)
        .height(360.0)
        .show_ui(&mut pui, |ui| {
            ui.set_min_width(220.0);
            ui.selectable_value(filter, None, "All sessions");
            for s in sessions.iter().take(50) {
                let short = truncate_chars(s.key.as_str(), 10);
                let text = format!(
                    "{}{}  \u{b7}  {short}",
                    s.label,
                    if s.ended { "  (ended)" } else { "" }
                );
                ui.selectable_value(filter, Some(s.key.clone()), text);
            }
        })
        .response
        .on_hover_text(format!("Session shown: {label}{all_suffix}"));
}

/// Two letters standing for a session label: the initials of its first two words, else its
/// first two letters ("Claude Code" → "CC", "proxy" → "PR").
fn monogram_of(label: &str) -> String {
    let words: Vec<&str> = label
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let letters: String = match words.as_slice() {
        [a, b, ..] => a.chars().take(1).chain(b.chars().take(1)).collect(),
        [a] => a.chars().take(2).collect(),
        [] => "\u{2014}".to_string(),
    };
    letters.to_uppercase()
}

/// The header's stats: (text, colour, tooltip).
fn header_stats(
    view: &Model,
    f: Option<&SessionKey>,
    now_ms: u64,
) -> Vec<(String, Color32, String)> {
    let mut tools = 0usize;
    let mut running = 0usize;
    for t in view
        .tool_calls()
        .iter()
        .filter(|t| f.is_none_or(|k| *k == t.session))
    {
        tools += 1;
        if t.ok.is_none() && now_ms.saturating_sub(t.started_ms) < activity::SPIN_LIMIT_MS {
            running += 1;
        }
    }
    let agents: usize = view
        .sessions()
        .iter()
        .filter(|(k, _)| f.is_none_or(|sel| sel == *k))
        .map(|(_, s)| s.agents.len())
        .sum();
    let mut stats: Vec<(String, Color32, String)> = Vec::new();
    if running > 0 {
        stats.push((
            format!("{} {running} running", icon::HOURGLASS),
            theme::ACCENT,
            "Tool calls in progress".into(),
        ));
    }
    stats.push((
        format!("{} {tools}", icon::WRENCH),
        theme::DIM,
        "Tool calls".into(),
    ));
    stats.push((
        format!("{} {}", icon::FILE_CODE, view.files().len()),
        theme::DIM,
        "Files changed".into(),
    ));
    if agents > 0 {
        stats.push((
            format!("{} {agents}", icon::ROBOT),
            theme::AGENT,
            "Subagents".into(),
        ));
    }
    let u = view.usage();
    if u.requests > 0 {
        stats.push((
            format!("{} ${:.2}", icon::COINS, u.cost_usd),
            theme::DIM,
            format!(
                "{} in \u{b7} {} out \u{b7} {} requests \u{b7} cache read {} \u{b7} model {}",
                human_count(u.input_tokens),
                human_count(u.output_tokens),
                u.requests,
                human_count(u.cache_read_tokens),
                u.last_model.as_deref().unwrap_or("?")
            ),
        ));
    }
    stats
}

/// Tracks the unresolved problem count (every frame, shown or not) and returns when it last
/// went up (egui time, seconds). Not when the app starts with problems.
fn problems_pulse(ui: &egui::Ui, n: usize, now: f64) -> Option<f64> {
    let id = ui.scope_id().with("hdr_problems_count");
    ui.data_mut(|d| {
        let slot = d.get_temp_mut_or_insert_with::<(usize, Option<f64>)>(id, || (n, None));
        if n > slot.0 {
            slot.1 = Some(now);
        }
        slot.0 = n;
        slot.1
    })
}

/// The problems chip ("× 3", left-centred at `pos`): pulses once (from `pulse_at`, see
/// [`problems_pulse`]); a click lists the problems, and a row jumps to its tool call.
fn problems_chip(
    ui: &mut egui::Ui,
    pos: egui::Pos2,
    text: &str,
    problems: &[&Problem],
    pulse_at: Option<f64>,
    now_ms: u64,
    fx: &mut FrameCtx,
) {
    let id = ui.scope_id().with("hdr_problems");
    let painter = ui.painter().clone();
    let r = theme::chip(
        &painter,
        pos,
        text,
        theme::ERR,
        theme::tint(theme::ERR, theme::TINT_CHIP),
    );
    let n = problems.len();
    let now = fx.time_s;
    if let Some(at) = pulse_at
        && !fx.reduce_motion
    {
        let t = ((now - at) / CHIP_PULSE.as_secs_f64()).clamp(0.0, 1.0) as f32;
        if t < 1.0 {
            let grow = motion::ease_out_cubic(t) * 4.0;
            painter.rect_stroke(
                r.expand(grow),
                CornerRadius::same(theme::CHIP_ROUNDING + grow as u8),
                Stroke::new(1.5, theme::tint(theme::ERR, 0.7 * (1.0 - t))),
                egui::StrokeKind::Outside,
            );
            fx.clock.want_in(Duration::ZERO, Class::Arrival);
        }
    }
    let resp = ui.interact(r, id.with("btn"), Sense::click());
    let label = match n {
        1 => "1 problem".to_string(),
        n => format!("{n} problems"),
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    let resp = resp.on_hover_text(format!("{label}: click to list them"));
    egui::Popup::menu(&resp).show(|ui| {
        ui.set_max_width(380.0);
        ui.label(
            egui::RichText::new(format!("{label}, newest first"))
                .font(theme::caption())
                .color(theme::FAINT),
        );
        for p in problems.iter().take(MAX_LISTED_PROBLEMS) {
            let row = problem_row(p, now_ms);
            let clickable = !p.tool_id.is_empty();
            let sense = if clickable {
                Sense::click()
            } else {
                Sense::hover()
            };
            // The hover wash goes in a slot reserved under the row's text.
            let wash = ui.painter().add(egui::Shape::Noop);
            let r = ui.add(egui::Label::new(row).sense(sense).selectable(false));
            if r.hovered() && clickable {
                ui.painter().set(
                    wash,
                    egui::epaint::RectShape::filled(
                        r.rect.expand(2.0),
                        CornerRadius::same(theme::CHIP_ROUNDING),
                        theme::tint(theme::TEXT, 0.06),
                    ),
                );
            }
            if r.clicked() {
                fx.actions.push(UiAction::JumpToTool(p.tool_id.clone()));
                fx.actions.push(UiAction::SelectTool(p.tool_id.clone()));
                fx.actions.push(UiAction::FocusPanel(PanelId::Activity));
                ui.close();
            }
        }
        if n > MAX_LISTED_PROBLEMS {
            ui.label(
                egui::RichText::new(format!("and {} more", n - MAX_LISTED_PROBLEMS))
                    .font(theme::caption())
                    .color(theme::FAINT),
            );
        }
    });
}

/// One problem in the chip's list: age, title, and the cause below in [`theme::FAINT`].
fn problem_row(p: &Problem, now_ms: u64) -> LayoutJob {
    let mut job = LayoutJob::default();
    let fmt = |font_id, color| TextFormat {
        font_id,
        color,
        ..TextFormat::default()
    };
    job.append(
        &format!("{:>4}", age_words(now_ms.saturating_sub(p.at_ms))),
        0.0,
        fmt(theme::num(11.0), theme::FAINT),
    );
    job.append(
        &truncate_chars(p.title.lines().next().unwrap_or(""), 60),
        8.0,
        fmt(theme::body(), theme::TEXT),
    );
    if let Some(cause) = p.cause.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        job.append(
            &format!(
                "\n{}",
                truncate_chars(cause.lines().next().unwrap_or(""), 80)
            ),
            0.0,
            fmt(theme::small(), theme::FAINT),
        );
    }
    job.wrap.max_width = 360.0;
    job.wrap.max_rows = 2;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    job
}

/// A short age: `12s`, `3m`, `2h`, `4d`.
fn age_words(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// Width of one toolbar button.
const BTN_W: f32 = theme::CONTROL_H + 2.0;
/// Width of the divider between the window toggles and the rest.
const DIVIDER_W: f32 = 9.0;

/// Text of the preview pill when the server runs.
fn preview_text(port: u16) -> String {
    format!("{}  :{port}", icon::BROWSER)
}

/// Width of the unfolded toolbar.
fn toolbar_width(painter: &egui::Painter, info: &HeaderInfo) -> f32 {
    let preview = info.preview_port.map_or(BTN_W, |p| {
        painter
            .layout_no_wrap(preview_text(p), theme::num(12.0), theme::DIM)
            .size()
            .x
            + 16.0
    });
    let spacing = 2.0;
    3.0 * (BTN_W + spacing) + DIVIDER_W + spacing + preview + spacing
}

/// Adds the shortcut keys to a tooltip, as key caps.
fn shortcut_keys(ui: &mut egui::Ui, keys: &[&str]) {
    let start = ui.cursor().min;
    let y = start.y + theme::CHIP_H / 2.0 + 2.0;
    let mut x = start.x;
    for (i, k) in keys.iter().enumerate() {
        if i > 0 {
            x += 3.0;
        }
        x = theme::keycap(ui.painter(), pos2(x, y), k).max.x;
    }
    ui.allocate_space(vec2(x - start.x, theme::CHIP_H + 4.0));
}

/// The keys of a global shortcut ("Ctrl+Alt+G" → ["Ctrl", "Alt", "G"]).
fn keys_of(action: HotkeyAction) -> Vec<&'static str> {
    action.binding().split('+').collect()
}

/// The toolbar: [Pin][HUD] | [Preview] [⋯], right-aligned.
fn toolbar(ui: &mut egui::Ui, info: &HeaderInfo, actions: &mut Vec<UiAction>) {
    let pin = theme::icon_button(ui, icon::PUSH_PIN, info.pinned, true, "Keep on top")
        .on_hover_ui(|ui| shortcut_keys(ui, &keys_of(HotkeyAction::TogglePin)));
    if pin.clicked() {
        actions.push(UiAction::Hotkey(HotkeyAction::TogglePin));
    }
    let hud = theme::icon_button(
        ui,
        icon::PICTURE_IN_PICTURE,
        info.hud,
        true,
        "HUD: translucent click-through overlay",
    )
    .on_hover_ui(|ui| shortcut_keys(ui, &keys_of(HotkeyAction::ToggleHud)));
    if hud.clicked() {
        actions.push(UiAction::Hotkey(HotkeyAction::ToggleHud));
    }
    let (div, _) = ui.allocate_exact_size(vec2(DIVIDER_W, theme::CONTROL_H), Sense::hover());
    ui.painter().line_segment(
        [
            pos2(div.center().x, div.min.y + 5.0),
            pos2(div.center().x, div.max.y - 5.0),
        ],
        Stroke::new(1.0, theme::BORDER_STRONG),
    );
    let preview = match info.preview_port {
        Some(port) => preview_pill(ui, port),
        None => {
            let tip = if info.preview_available {
                "Open the live preview in your browser"
            } else {
                "No preview yet: nothing to open"
            };
            theme::icon_button(ui, icon::BROWSER, false, info.preview_available, tip)
        }
    }
    .on_hover_ui(|ui| shortcut_keys(ui, &keys_of(HotkeyAction::OpenPreview)));
    if preview.clicked() {
        actions.push(UiAction::Hotkey(HotkeyAction::OpenPreview));
    }
    let more = theme::icon_button(ui, icon::DOTS_THREE, false, true, "More");
    egui::Popup::menu(&more).show(|ui| {
        ui.set_min_width(220.0);
        menu_items(ui, info, actions, false);
    });
}

/// The preview button while the server runs: the port in a pill.
fn preview_pill(ui: &mut egui::Ui, port: u16) -> egui::Response {
    let text = preview_text(port);
    let galley = ui
        .painter()
        .layout_no_wrap(text, theme::num(12.0), theme::DIM);
    let (rect, resp) = ui.allocate_exact_size(
        vec2(galley.size().x + 16.0, theme::CONTROL_H - 4.0),
        Sense::click(),
    );
    let tip = format!("Open the live preview in your browser (served on port {port})");
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
    let fg = if resp.hovered() {
        theme::TEXT
    } else {
        theme::DIM
    };
    let bg = if resp.hovered() {
        theme::SURFACE_3
    } else {
        theme::SURFACE_2
    };
    let radius = CornerRadius::same(theme::PILL_ROUNDING);
    ui.painter().rect_filled(rect, radius, bg);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, fg);
    resp.on_hover_text(tip)
}

/// The "more" menu (and, `folded`, the whole toolbar as a menu).
fn menu_items(ui: &mut egui::Ui, info: &HeaderInfo, actions: &mut Vec<UiAction>, folded: bool) {
    let item = |ui: &mut egui::Ui,
                glyph: &str,
                glyph_color: Color32,
                label: &str,
                on: bool,
                enabled: bool| {
        let mut job = LayoutJob::default();
        job.append(
            glyph,
            0.0,
            TextFormat::simple(theme::icon_font(), glyph_color),
        );
        job.append(label, 10.0, TextFormat::simple(theme::body(), theme::TEXT));
        if on {
            job.append(
                icon::CHECK,
                10.0,
                TextFormat::simple(theme::icon_font(), theme::ACCENT),
            );
        }
        ui.add_enabled(
            enabled,
            egui::Button::new(job)
                .frame(false)
                .min_size(vec2(210.0, 24.0)),
        )
        .clicked()
    };
    if folded {
        if item(
            ui,
            icon::PUSH_PIN,
            theme::DIM,
            "Keep on top",
            info.pinned,
            true,
        ) {
            actions.push(UiAction::Hotkey(HotkeyAction::TogglePin));
        }
        if item(
            ui,
            icon::PICTURE_IN_PICTURE,
            theme::DIM,
            "HUD overlay",
            info.hud,
            true,
        ) {
            actions.push(UiAction::Hotkey(HotkeyAction::ToggleHud));
        }
        let preview = match info.preview_port {
            Some(port) => format!("Open preview (:{port})"),
            None => "Open preview".to_string(),
        };
        if item(
            ui,
            icon::BROWSER,
            theme::DIM,
            &preview,
            false,
            info.preview_available,
        ) {
            actions.push(UiAction::Hotkey(HotkeyAction::OpenPreview));
        }
        if info.replaying && item(ui, icon::BROADCAST, theme::DIM, "Back to live", false, true) {
            actions.push(UiAction::GoLive);
        }
        ui.separator();
    }
    if item(
        ui,
        icon::CORNERS_OUT,
        theme::DIM,
        "Fullscreen",
        info.fullscreen,
        true,
    ) {
        actions.push(UiAction::ToggleFullscreen);
    }
    ui.label(
        egui::RichText::new("3D quality")
            .font(theme::caption())
            .color(theme::FAINT),
    );
    if let Some(q) = quality_segments(ui, info.quality) {
        actions.push(UiAction::SetQuality(q));
    }
    if item(ui, icon::MOON, theme::DIM, "Do not disturb", info.dnd, true) {
        actions.push(UiAction::ToggleDnd);
    }
    ui.separator();
    if item(
        ui,
        icon::TRASH,
        theme::ERR,
        "Clear session\u{2026}",
        false,
        true,
    ) {
        actions.push(UiAction::RequestClear);
    }
    if item(ui, icon::GEAR_SIX, theme::DIM, "Settings", false, true) {
        actions.push(UiAction::ToggleAbout);
    }
}

/// The 3D quality as a three-way segmented control; returns a newly picked tier.
fn quality_segments(ui: &mut egui::Ui, current: QualitySetting) -> Option<QualitySetting> {
    const TIERS: [QualitySetting; 3] = [
        QualitySetting::Low,
        QualitySetting::Medium,
        QualitySetting::High,
    ];
    let (track, _) = ui.allocate_exact_size(vec2(210.0, theme::CONTROL_H - 2.0), Sense::hover());
    let painter = ui.painter();
    let radius = CornerRadius::same(theme::CONTROL_ROUNDING);
    painter.rect_filled(track, radius, theme::SURFACE_2);
    painter.rect_stroke(
        track,
        radius,
        Stroke::new(1.0, theme::BORDER_STRONG),
        egui::StrokeKind::Inside,
    );
    let seg_w = track.width() / 3.0;
    let mut picked = None;
    for (i, q) in TIERS.into_iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let x = track.min.x + seg_w * i as f32;
        let seg =
            Rect::from_min_size(pos2(x, track.min.y), vec2(seg_w, track.height())).shrink(2.0);
        let resp = ui.interact(seg, ui.scope_id().with(("quality_seg", i)), Sense::click());
        let on = q == current;
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, q.label())
        });
        let seg_radius = CornerRadius::same(theme::CONTROL_ROUNDING.saturating_sub(2));
        if on {
            painter.rect_filled(
                seg,
                seg_radius,
                theme::tint(theme::ACCENT, theme::TINT_CHIP),
            );
            painter.rect_stroke(
                seg,
                seg_radius,
                Stroke::new(1.0, theme::tint(theme::ACCENT, 0.6)),
                egui::StrokeKind::Inside,
            );
        } else if resp.hovered() {
            painter.rect_filled(seg, seg_radius, theme::SURFACE_3);
        }
        painter.text(
            seg.center(),
            egui::Align2::CENTER_CENTER,
            q.label(),
            theme::body(),
            if on { theme::TEXT } else { theme::DIM },
        );
        if resp.clicked() && !on {
            picked = Some(q);
        }
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monograms() {
        assert_eq!(monogram_of("Claude Code"), "CC");
        assert_eq!(monogram_of("proxy"), "PR");
        assert_eq!(monogram_of("my-app"), "MA");
        assert_eq!(monogram_of("ürün"), "ÜR");
        assert_eq!(monogram_of(""), "\u{2014}");
    }

    #[test]
    fn ages() {
        assert_eq!(age_words(12_000), "12s");
        assert_eq!(age_words(185_000), "3m");
        assert_eq!(age_words(7_300_000), "2h");
        assert_eq!(age_words(3 * 86_400_000), "3d");
    }

    #[test]
    fn shortcut_keys_split() {
        assert_eq!(keys_of(HotkeyAction::Reset), ["Ctrl", "Alt", "R"]);
    }
}
