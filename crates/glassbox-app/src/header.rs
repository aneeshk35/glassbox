//! Header bar: brand, session picker, live state and status, stats, usage and window controls.
//!
//! Responsive: everything is placed by measured width with explicit priorities, so nothing ever
//! overlaps. As the window narrows, the stats go first, then the status text, the wordmark and
//! finally the toolbar folds into a "more" menu.
//!
//! Drawing never mutates app state directly (the model being drawn may be borrowed); it returns
//! [`UiAction`]s that the app applies after the frame's panels are drawn.

use std::time::Instant;

use egui::{Color32, CornerRadius, Rect, Stroke, pos2, vec2};
use glassbox_core::event::SessionKey;
use glassbox_core::model::Model;
use glassbox_core::normalize::truncate_chars;

use crate::activity;
use crate::app::human_count;
use crate::hotkeys::HotkeyAction;
use crate::settings::QualitySetting;
use crate::theme::{self, icon};

/// Deferred UI requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiAction {
    /// Same as the hotkey.
    Hotkey(HotkeyAction),
    /// Cycle the quality tier.
    CycleQuality,
    /// Toggle the about/settings window.
    ToggleAbout,
    /// Leave replay mode.
    GoLive,
    /// The code panel's follow toggle changed.
    FollowChanged(bool),
    /// Focus a file in the code panel (from the files panel).
    FocusFile(String),
    /// Enter or leave fullscreen.
    ToggleFullscreen,
}

/// Read-only inputs for the header.
pub struct HeaderInfo {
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
    /// Wall clock, ms.
    pub now_ms: u64,
    /// Panel opacity.
    pub opacity: f32,
    /// The window is fullscreen.
    pub fullscreen: bool,
}

/// Width below which the toolbar folds into a menu.
const FOLD_W: f32 = 600.0;
/// Width from which the wordmark is shown.
const WORDMARK_W: f32 = 780.0;

/// Draws the header. `filter` is the session picker's selection.
pub fn header_ui(
    ui: &mut egui::Ui,
    rect: Rect,
    view: &Model,
    info: &HeaderInfo,
    filter: &mut Option<SessionKey>,
    actions: &mut Vec<UiAction>,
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
    let btn_w = theme::CONTROL_H + 2.0;
    let fold = w < FOLD_W;
    let n_buttons = if fold { 1.0 } else { 7.0 };
    let tool_w = n_buttons * (btn_w + 2.0);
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
            ui.set_min_width(200.0);
            menu_items(ui, info, actions);
        });
    } else {
        toolbar(&mut tool_ui, info, actions);
    }
    let right_limit = tool_rect.min.x - 12.0;

    // ---- Left: brand and session picker --------------------------------------------------
    let mut x = inner.min.x;
    let logo = Rect::from_center_size(pos2(x + 12.0, cy), vec2(24.0, 24.0));
    if logo.max.x < right_limit {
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
        // Live dot on the logo.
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
        x = logo.max.x + 10.0;
    }
    if w >= WORDMARK_W {
        let g = painter.text(
            pos2(x, cy),
            egui::Align2::LEFT_CENTER,
            "GlassBox",
            egui::FontId::proportional(15.0),
            theme::TEXT,
        );
        x = g.max.x + 16.0;
    }

    // Session picker.
    let picker_w = (w * 0.22).clamp(120.0, 230.0);
    if x + picker_w + 8.0 <= right_limit && w >= 300.0 {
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
            "  · all"
        } else {
            ""
        };
        let mut sessions: Vec<_> = view.sessions().values().collect();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.last_ms));
        let r = Rect::from_min_size(pos2(x, cy - 13.0), vec2(picker_w, 26.0));
        let mut pui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(r)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        pui.spacing_mut().interact_size.y = 26.0;
        pui.spacing_mut().button_padding = vec2(10.0, 4.0);
        let chars = ((picker_w - 40.0) / 7.0).max(8.0) as usize;
        egui::ComboBox::from_id_salt("session_picker")
            .selected_text(
                egui::RichText::new(truncate_chars(&format!("{label}{all_suffix}"), chars))
                    .color(theme::TEXT),
            )
            .width(picker_w)
            .height(360.0)
            .show_ui(&mut pui, |ui| {
                ui.selectable_value(filter, None, "All sessions");
                for s in sessions.iter().take(50) {
                    let short = truncate_chars(s.key.as_str(), 10);
                    let text = format!(
                        "{}{}  ·  {short}",
                        s.label,
                        if s.ended { "  (ended)" } else { "" }
                    );
                    ui.selectable_value(filter, Some(s.key.clone()), text);
                }
            })
            .response
            .on_hover_text("Session shown");
        x = r.max.x + 14.0;
    }

    // ---- Middle: state, status, stats -------------------------------------------------------
    let clip = painter.with_clip_rect(Rect::from_min_max(
        pos2(x, rect.min.y),
        pos2(right_limit, rect.max.y),
    ));
    let room = |x: f32, need: f32| x + need <= right_limit;

    if info.replaying {
        let text = "Replaying history";
        let pw = theme::pill_width(&painter, text, true);
        if room(x, pw) {
            let r = theme::pill(
                &clip,
                pos2(x, cy),
                text,
                theme::WARN,
                theme::WARN.gamma_multiply(0.14),
                Some(theme::WARN),
            );
            x = r.max.x + 6.0;
            let bw = theme::pill_width(&painter, "Back to live", false);
            if room(x, bw) {
                let br = Rect::from_min_size(pos2(x, cy - 10.0), vec2(bw, 20.0));
                let resp = ui.interact(br, ui.scope_id().with("hdr_go_live"), egui::Sense::click());
                resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, "Back to live")
                });
                let bg = if resp.hovered() {
                    theme::SURFACE_3
                } else {
                    theme::SURFACE_2
                };
                theme::pill(&clip, pos2(x, cy), "Back to live", theme::TEXT, bg, None);
                if resp.clicked() {
                    actions.push(UiAction::GoLive);
                }
                x = br.max.x + 14.0;
            }
        }
    }

    // Stats (lowest priority: measured first, drawn only if the status still fits after them).
    let f = filter.as_ref();
    let mut tools = 0usize;
    let mut running = 0usize;
    for t in view
        .tool_calls()
        .iter()
        .filter(|t| f.is_none_or(|k| *k == t.session))
    {
        tools += 1;
        if t.ok.is_none() && info.now_ms.saturating_sub(t.started_ms) < activity::SPIN_LIMIT_MS {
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
            theme::ACCENT,
            format!(
                "{} in · {} out · {} requests · cache read {} · model {}",
                human_count(u.input_tokens),
                human_count(u.output_tokens),
                u.requests,
                human_count(u.cache_read_tokens),
                u.last_model.as_deref().unwrap_or("?")
            ),
        ));
    }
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

    // Status text takes the space between; it is dropped before the stats when tight.
    let status = view.status();
    let status_min = 120.0;
    let show_stats =
        room(x, stats_w + if status.is_some() { status_min } else { 0.0 }) && w >= 700.0;
    let stats_x0 = right_limit - if show_stats { stats_w } else { 0.0 };
    if let Some(st) = status {
        let avail = stats_x0 - 12.0 - x;
        if avail >= 60.0 {
            let c = match st.level {
                glassbox_core::event::Level::Info => theme::DIM,
                l => activity::level_color(l),
            };
            let text = st.text.replace('\n', " ");
            let g = painter.layout_no_wrap(text.clone(), theme::body(), c);
            let galley = if g.size().x > avail {
                let mut job = egui::text::LayoutJob::simple_singleline(text, theme::body(), c);
                job.wrap = egui::text::TextWrapping::truncate_at_width(avail);
                painter.layout_job(job)
            } else {
                g
            };
            clip.galley(pos2(x, cy - galley.size().y / 2.0), galley, c);
        }
    }
    if show_stats {
        let mut sx = stats_x0;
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

/// The toolbar: icon buttons, right-aligned.
fn toolbar(ui: &mut egui::Ui, info: &HeaderInfo, actions: &mut Vec<UiAction>) {
    if theme::icon_button(
        ui,
        icon::PUSH_PIN,
        info.pinned,
        true,
        "Keep on top (Ctrl+Alt+G)",
    )
    .clicked()
    {
        actions.push(UiAction::Hotkey(HotkeyAction::TogglePin));
    }
    if theme::icon_button(
        ui,
        icon::PICTURE_IN_PICTURE,
        info.hud,
        true,
        "HUD: translucent click-through overlay (Ctrl+Alt+H toggles it back)",
    )
    .clicked()
    {
        actions.push(UiAction::Hotkey(HotkeyAction::ToggleHud));
    }
    let q = format!("3D quality: {} (click to change)", info.quality.label());
    if theme::icon_button(ui, icon::SPARKLE, false, true, &q).clicked() {
        actions.push(UiAction::CycleQuality);
    }
    let tip = if info.preview_available {
        "Open the live preview in your browser (Ctrl+Alt+P)"
    } else {
        "No preview yet: nothing to open"
    };
    if theme::icon_button(ui, icon::BROWSER, false, info.preview_available, tip).clicked() {
        actions.push(UiAction::Hotkey(HotkeyAction::OpenPreview));
    }
    if theme::icon_button(
        ui,
        icon::ARROW_COUNTER_CLOCKWISE,
        false,
        true,
        "Clear everything (Ctrl+Alt+R)",
    )
    .clicked()
    {
        actions.push(UiAction::Hotkey(HotkeyAction::Reset));
    }
    let (fs_icon, fs_tip) = if info.fullscreen {
        (icon::CORNERS_IN, "Leave fullscreen (F11 or Esc)")
    } else {
        (icon::CORNERS_OUT, "Fullscreen (F11)")
    };
    if theme::icon_button(ui, fs_icon, info.fullscreen, true, fs_tip).clicked() {
        actions.push(UiAction::ToggleFullscreen);
    }
    if theme::icon_button(
        ui,
        icon::GEAR_SIX,
        false,
        true,
        "Settings, hotkeys and about",
    )
    .clicked()
    {
        actions.push(UiAction::ToggleAbout);
    }
}

/// The folded toolbar as a menu.
fn menu_items(ui: &mut egui::Ui, info: &HeaderInfo, actions: &mut Vec<UiAction>) {
    let item = |ui: &mut egui::Ui, glyph: &str, label: &str, on: bool, enabled: bool| {
        let text = if on {
            format!("{glyph}   {label}   {}", icon::CHECK)
        } else {
            format!("{glyph}   {label}")
        };
        ui.add_enabled(
            enabled,
            egui::Button::new(text)
                .frame(false)
                .min_size(vec2(190.0, 24.0)),
        )
        .clicked()
    };
    if item(ui, icon::PUSH_PIN, "Keep on top", info.pinned, true) {
        actions.push(UiAction::Hotkey(HotkeyAction::TogglePin));
    }
    if item(ui, icon::PICTURE_IN_PICTURE, "HUD overlay", info.hud, true) {
        actions.push(UiAction::Hotkey(HotkeyAction::ToggleHud));
    }
    if item(
        ui,
        icon::SPARKLE,
        &format!("Quality: {}", info.quality.label()),
        false,
        true,
    ) {
        actions.push(UiAction::CycleQuality);
    }
    if item(
        ui,
        icon::BROWSER,
        "Open preview",
        false,
        info.preview_available,
    ) {
        actions.push(UiAction::Hotkey(HotkeyAction::OpenPreview));
    }
    if item(ui, icon::CORNERS_OUT, "Fullscreen", info.fullscreen, true) {
        actions.push(UiAction::ToggleFullscreen);
    }
    if info.replaying && item(ui, icon::BROADCAST, "Back to live", false, true) {
        actions.push(UiAction::GoLive);
    }
    ui.separator();
    if item(
        ui,
        icon::ARROW_COUNTER_CLOCKWISE,
        "Clear everything",
        false,
        true,
    ) {
        actions.push(UiAction::Hotkey(HotkeyAction::Reset));
    }
    if item(ui, icon::GEAR_SIX, "Settings and about", false, true) {
        actions.push(UiAction::ToggleAbout);
    }
}
