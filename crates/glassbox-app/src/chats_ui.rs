//! The main view with no chat to show (the default `chats` setting, nothing turned on yet): how
//! to turn a chat on, and the Claude Code chats seen so far as buttons that show them.

use egui::{Align, CornerRadius, Layout, Rect, RichText, Sense, Stroke, UiBuilder, vec2};
use glassbox_core::event::SessionKey;
use glassbox_core::watch::{self, SeenChat};

use crate::actions::UiAction;
use crate::chats::folder_name;
use crate::motion::FrameCtx;
use crate::settings_ui::SettingsSection;
use crate::theme::{self, icon};

/// The empty state's first line, before and after the command.
pub const HEADLINE: (&str, &str, &str) = (
    "Type ",
    "/glassbox on",
    " in any Claude Code chat to watch it here.",
);
/// What follows the command.
const SUBLINE: &str = "Claude answers with one line, and this window shows what the chat does.";
/// The heading above the seen chats.
const SEEN_HEADING: &str = "Chats GlassBox has seen";
/// The link to the setting.
const EVERY_LINK: &str = "Show every Claude Code chat instead";
/// Most seen chats listed.
pub const MAX_SEEN_ROWS: usize = 6;
/// Widest card.
const CARD_W: f32 = 480.0;
/// Height of a seen chat's row.
const ROW_H: f32 = 34.0;

/// The title a seen chat is listed under.
pub fn seen_title(c: &SeenChat) -> String {
    watch::chat_title(None, c.last_prompt.as_deref(), c.cwd.as_deref())
        .unwrap_or_else(|| "Claude Code chat".to_string())
}

/// "just now", "4m ago", "2h ago", "3d ago".
fn ago(now_ms: u64, at_ms: u64) -> String {
    let s = now_ms.saturating_sub(at_ms) / 1000;
    match s {
        0..60 => "just now".to_string(),
        60..3600 => format!("{}m ago", s / 60),
        3600..86_400 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86_400),
    }
}

/// Draws the empty state into `rect`; a click on a seen chat asks for
/// [`UiAction::WatchChat`].
pub fn empty_state(ui: &mut egui::Ui, rect: Rect, seen: &[SeenChat], fx: &mut FrameCtx) {
    if rect.width() < 60.0 || rect.height() < 40.0 {
        return;
    }
    let w = (rect.width() - 24.0).clamp(40.0, CARD_W);
    let rows = seen.len().min(MAX_SEEN_ROWS);
    let tight = rect.height() < 260.0;
    let list_h = if rows == 0 {
        0.0
    } else {
        30.0 + rows as f32 * (ROW_H + 4.0)
    };
    let est_h = if tight { 0.0 } else { 44.0 } + 62.0 + list_h + 34.0;
    let top = (rect.center().y - est_h / 2.0).max(rect.min.y + 8.0);
    let card = Rect::from_min_max(
        egui::pos2(rect.center().x - w / 2.0, top),
        egui::pos2(rect.center().x + w / 2.0, rect.max.y),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt("glassbox_chats_empty")
            .max_rect(card)
            .layout(Layout::top_down(Align::Center)),
    );
    let ui = &mut child;
    ui.set_clip_rect(rect.intersect(ui.clip_rect()));
    let opacity = fx.opacity;
    if !tight {
        ui.label(
            RichText::new(icon::CHAT_TEXT)
                .size(28.0)
                .color(theme::with_opacity(theme::FAINT_DECOR, opacity)),
        );
        ui.add_space(8.0);
    }
    // "Type /glassbox on in any Claude Code chat to watch it here."
    let mut job = egui::text::LayoutJob::default();
    let text_fmt = |color| egui::TextFormat {
        font_id: theme::heading(),
        color: theme::with_opacity(color, opacity),
        ..Default::default()
    };
    job.append(HEADLINE.0, 0.0, text_fmt(theme::TEXT));
    job.append(
        HEADLINE.1,
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::monospace(theme::FONT_HEADING),
            color: theme::with_opacity(theme::ACCENT, opacity),
            background: theme::with_opacity(theme::SURFACE_2, opacity),
            ..Default::default()
        },
    );
    job.append(HEADLINE.2, 0.0, text_fmt(theme::TEXT));
    job.halign = Align::Center;
    job.wrap.max_width = w;
    ui.add(egui::Label::new(job).wrap());
    ui.add_space(4.0);
    ui.add(
        egui::Label::new(
            RichText::new(SUBLINE)
                .font(theme::small())
                .color(theme::with_opacity(theme::DIM, opacity)),
        )
        .wrap(),
    );
    if rows > 0 {
        ui.add_space(16.0);
        ui.label(theme::caption_upper(
            SEEN_HEADING,
            theme::with_opacity(theme::FAINT, opacity),
        ));
        ui.add_space(4.0);
        for c in seen.iter().take(rows) {
            if seen_row(ui, w, c, fx.now_ms, opacity) {
                fx.actions
                    .push(UiAction::WatchChat(SessionKey::new(c.session.clone())));
            }
            ui.add_space(4.0);
        }
    }
    ui.add_space(10.0);
    let link = ui.add(
        egui::Label::new(
            RichText::new(EVERY_LINK)
                .font(theme::small())
                .color(theme::with_opacity(theme::INFO, opacity)),
        )
        .sense(Sense::click()),
    );
    if link.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if link.on_hover_text("Settings \u{b7} Chats").clicked() {
        fx.actions
            .push(UiAction::OpenSettingsAt(SettingsSection::Chats));
    }
}

/// One seen chat: its title, folder and age, and a "Show" affordance. True when clicked.
fn seen_row(ui: &mut egui::Ui, w: f32, c: &SeenChat, now_ms: u64, opacity: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click());
    let title = seen_title(c);
    let folder = c.cwd.as_deref().and_then(folder_name);
    let label = match &folder {
        Some(f) => format!("Show {title} ({f})"),
        None => format!("Show {title}"),
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    if !ui.is_rect_visible(rect) {
        return resp.clicked();
    }
    let hovered = resp.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let painter = ui.painter_at(rect);
    let fill = if hovered {
        theme::SURFACE_3
    } else {
        theme::SURFACE_2
    };
    painter.rect(
        rect,
        CornerRadius::same(theme::CONTROL_ROUNDING),
        theme::with_opacity(fill, opacity),
        Stroke::new(1.0, theme::with_opacity(theme::BORDER, opacity)),
        egui::StrokeKind::Inside,
    );
    let pad = 10.0;
    // "Show" on the right.
    let show = painter.layout_no_wrap(
        format!("{}  Show", icon::EYE),
        theme::small(),
        theme::with_opacity(if hovered { theme::ACCENT } else { theme::DIM }, opacity),
    );
    let show_x = rect.max.x - pad - show.size().x;
    painter.galley(
        egui::pos2(show_x, rect.center().y - show.size().y / 2.0),
        show,
        theme::TEXT,
    );
    // Age, then the title and folder, elided to the room left.
    let age = painter.layout_no_wrap(
        ago(now_ms, c.last_ms),
        theme::caption(),
        theme::with_opacity(theme::FAINT, opacity),
    );
    let age_x = show_x - 12.0 - age.size().x;
    let text_w = (age_x - 12.0 - (rect.min.x + pad)).max(0.0);
    if text_w > 40.0 {
        painter.galley(
            egui::pos2(age_x, rect.center().y - age.size().y / 2.0),
            age,
            theme::TEXT,
        );
    }
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &title,
        0.0,
        egui::TextFormat {
            font_id: theme::label(),
            color: theme::with_opacity(theme::TEXT, opacity),
            ..Default::default()
        },
    );
    if let Some(f) = &folder {
        job.append(
            &format!("  {f}"),
            0.0,
            egui::TextFormat {
                font_id: theme::small(),
                color: theme::with_opacity(theme::FAINT, opacity),
                ..Default::default()
            },
        );
    }
    job.wrap = egui::text::TextWrapping::truncate_at_width(text_w.max(1.0));
    let g = painter.layout_job(job);
    painter.galley(
        egui::pos2(rect.min.x + pad, rect.center().y - g.size().y / 2.0),
        g,
        theme::TEXT,
    );
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages_read_naturally() {
        assert_eq!(ago(10_000, 9_500), "just now");
        assert_eq!(ago(10 * 60_000, 0), "10m ago");
        assert_eq!(ago(3 * 3_600_000, 0), "3h ago");
        assert_eq!(ago(2 * 86_400_000, 0), "2d ago");
        assert_eq!(ago(0, 5_000), "just now", "a clock behind never panics");
    }

    #[test]
    fn seen_titles() {
        let c = SeenChat {
            session: "s".into(),
            cwd: Some("/w/shop-api".into()),
            transcript_path: None,
            last_prompt: Some("Add paging to the orders endpoint".into()),
            last_ms: 0,
        };
        assert_eq!(seen_title(&c), "Add paging to the orders endpoint");
        let c = SeenChat {
            last_prompt: Some("/glassbox on".into()),
            ..c
        };
        assert_eq!(seen_title(&c), "shop-api");
        let c = SeenChat { cwd: None, ..c };
        assert_eq!(seen_title(&c), "Claude Code chat");
    }
}
