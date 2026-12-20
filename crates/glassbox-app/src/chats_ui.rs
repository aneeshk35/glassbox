//! The main view with no chat to show (the default `chats` setting, nothing turned on yet): how
//! to turn a chat on (`/glassbox on` in Claude Code, `$glassbox on` in Codex), and the chats seen
//! so far as buttons that show them.

use egui::{Align, CornerRadius, Layout, Rect, RichText, Sense, Stroke, UiBuilder, vec2};
use glassbox_core::event::SessionKey;
use glassbox_core::provider::Provider;
use glassbox_core::watch::{self, SeenChat};

use crate::actions::UiAction;
use crate::chats::folder_name;
use crate::motion::FrameCtx;
use crate::onboarding::SkillCheck;
use crate::settings_ui::SettingsSection;
use crate::theme::{self, icon};

/// The empty state's first line, before and after the command.
pub const HEADLINE: (&str, &str, &str) = (
    "Type ",
    "/glassbox on",
    " in any Claude Code chat to watch it here.",
);
/// What follows the command: Codex's own command (its chats are turned on with the `glassbox`
/// skill, `$glassbox on`), then what happens.
pub const SUBLINE: &str = "In Codex, type $glassbox on. The chat answers with one line, and this \
     window shows what it does.";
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
/// Fewest letters of a seen chat's folder worth showing.
const MIN_FOLDER_CHARS: usize = 6;
/// Size of the empty state's icon.
const ICON_SIZE: f32 = 28.0;
/// The space above the seen chats when their heading does not fit.
const LIST_GAP: f32 = 8.0;
/// Room the icon leaves at least for the rest (else it goes first).
const SUBLINE_ROOM: f32 = 24.0;
/// What the empty state says when the `/glassbox` command is not installed.
pub const SKILL_MISSING: &str =
    "The /glassbox command is not installed \u{b7} run glassbox\u{a0}install";
/// What it says when another skill named glassbox is in its way.
pub const SKILL_FOREIGN: &str =
    "Another skill named glassbox is in the way of the /glassbox command";

/// The title a seen chat is listed under.
pub fn seen_title(c: &SeenChat) -> String {
    watch::chat_title(None, c.last_prompt.as_deref(), c.cwd.as_deref()).unwrap_or_else(|| {
        match c.provider {
            Provider::ClaudeCode => "Claude Code chat".to_string(),
            other => format!("{} chat", other.badge()),
        }
    })
}

/// The agent tag a seen chat is listed with: none for Claude Code (the default), else its
/// provider badge ("Codex", "Codex · DeepSeek").
pub fn seen_tag(c: &SeenChat) -> Option<std::borrow::Cow<'static, str>> {
    (c.provider != Provider::ClaudeCode)
        .then(|| glassbox_core::provider::badge_text(c.provider, c.backend.as_deref()))
}

/// "just now", "4m ago", "2h ago", "3d ago".
pub fn ago(now_ms: u64, at_ms: u64) -> String {
    let s = now_ms.saturating_sub(at_ms) / 1000;
    match s {
        0..60 => "just now".to_string(),
        60..3600 => format!("{}m ago", s / 60),
        3600..86_400 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86_400),
    }
}

/// The command that turns a chat on: the plugin's own name for it when it comes from the
/// GlassBox plugin.
pub fn command_for(skill: Option<SkillCheck>) -> &'static str {
    match skill {
        Some(SkillCheck::Plugin) => "/glassbox:glassbox on",
        _ => HEADLINE.1,
    }
}

/// What the empty state says about the `/glassbox` command when it would not work: `None` when
/// it is installed (or unknown).
pub fn skill_line(skill: Option<SkillCheck>) -> Option<&'static str> {
    match skill {
        Some(SkillCheck::Missing) => Some(SKILL_MISSING),
        Some(SkillCheck::Foreign) => Some(SKILL_FOREIGN),
        _ => None,
    }
}

/// Draws the empty state into `rect`; a click on a seen chat asks for
/// [`UiAction::WatchChat`]. `skill` is whether the `/glassbox` command is installed. What does
/// not fit goes: the icon, then the subline, then seen chats from the bottom; the link to the
/// setting always stays.
pub fn empty_state(
    ui: &mut egui::Ui,
    rect: Rect,
    seen: &[SeenChat],
    skill: Option<SkillCheck>,
    fx: &mut FrameCtx,
) {
    if rect.width() < 60.0 || rect.height() < 40.0 {
        return;
    }
    let opacity = fx.opacity;
    let w = (rect.width() - 24.0).clamp(40.0, CARD_W);
    let painter = ui.painter().clone();
    // "Type /glassbox on in any Claude Code chat to watch it here."
    let mut job = egui::text::LayoutJob::default();
    let text_fmt = |color| egui::TextFormat {
        font_id: theme::heading(),
        color: theme::with_opacity(color, opacity),
        ..Default::default()
    };
    job.append(HEADLINE.0, 0.0, text_fmt(theme::TEXT));
    job.append(
        command_for(skill),
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::monospace(theme::FONT_HEADING),
            color: theme::with_opacity(theme::ACCENT, opacity),
            background: theme::with_opacity(theme::SURFACE_2, opacity),
            // Room around the command inside its chip, kept apart from the words around it.
            background_margin: egui::Margin::symmetric(4, 1),
            background_corner_radius: CornerRadius::same(3),
            ..Default::default()
        },
    );
    job.append(HEADLINE.2, 0.0, text_fmt(theme::TEXT));
    job.halign = Align::Center;
    job.wrap.max_width = w;
    // Measured first, to fit what shows to the room there is (each widget is followed by the
    // item spacing).
    let sp = ui.spacing().item_spacing.y;
    let small_h = |text: &str| {
        painter
            .layout(text.to_owned(), theme::small(), *theme::TEXT, w)
            .size()
            .y
            + sp
    };
    let headline_h = painter.layout_job(job.clone()).size().y + sp;
    let warning = skill_line(skill);
    let warning_h = warning.map_or(0.0, |t| 6.0 + small_h(t));
    // (Nothing follows the link.)
    let link_h = 10.0 + small_h(EVERY_LINK) - sp;
    // What always shows: the headline, the warning, the link (and the margin above).
    let margin = 8.0;
    let must = margin + headline_h + warning_h + link_h;
    let mut room = rect.height() - must;
    let icon_h = painter
        .layout_no_wrap(
            icon::CHAT_TEXT.to_owned(),
            egui::FontId::proportional(ICON_SIZE),
            *theme::TEXT,
        )
        .size()
        .y
        + sp
        + 8.0;
    let pitch = ROW_H + sp + 4.0;
    let head_full = 16.0
        + painter
            .layout_job(theme::caption_upper(SEEN_HEADING, *theme::FAINT))
            .size()
            .y
        + sp
        + 4.0;
    let first_row = if seen.is_empty() {
        0.0
    } else {
        LIST_GAP + pitch
    };
    let show_icon = room - icon_h >= SUBLINE_ROOM + first_row;
    if show_icon {
        room -= icon_h;
    }
    let sub_h = 4.0 + small_h(SUBLINE);
    let show_sub = room >= sub_h + first_row;
    if show_sub {
        room -= sub_h;
    }
    let fit = |head: f32| {
        (((room - head) / pitch).floor().max(0.0) as usize)
            .min(seen.len())
            .min(MAX_SEEN_ROWS)
    };
    // The heading goes before the last row does.
    let (rows, head_h) = match fit(head_full) {
        0 => (fit(LIST_GAP), LIST_GAP),
        n => (n, head_full),
    };
    let heading = head_h == head_full;
    let list_h = if rows == 0 {
        0.0
    } else {
        head_h + rows as f32 * pitch
    };
    let total = must - margin
        + if show_icon { icon_h } else { 0.0 }
        + if show_sub { sub_h } else { 0.0 }
        + list_h;
    let top = (rect.center().y - total / 2.0).max(rect.min.y + 8.0);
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
    if show_icon {
        ui.label(
            RichText::new(icon::CHAT_TEXT)
                .size(ICON_SIZE)
                .color(theme::with_opacity(theme::FAINT_DECOR, opacity)),
        );
        ui.add_space(8.0);
    }
    ui.add(egui::Label::new(job).wrap());
    if show_sub {
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                RichText::new(SUBLINE)
                    .font(theme::small())
                    .color(theme::with_opacity(theme::DIM, opacity)),
            )
            .wrap(),
        );
    }
    if let Some(t) = warning {
        ui.add_space(6.0);
        ui.add(
            egui::Label::new(
                RichText::new(t)
                    .font(theme::small())
                    .color(theme::with_opacity(theme::WARN, opacity)),
            )
            .wrap(),
        );
    }
    if rows > 0 {
        if heading {
            ui.add_space(16.0);
            ui.label(theme::caption_upper(
                SEEN_HEADING,
                theme::with_opacity(theme::FAINT, opacity),
            ));
            ui.add_space(4.0);
        } else {
            ui.add_space(LIST_GAP);
        }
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
    let tag = seen_tag(c);
    let label = match (&folder, &tag) {
        (Some(f), Some(t)) => format!("Show {title} ({f}, {t})"),
        (Some(f), None) => format!("Show {title} ({f})"),
        (None, Some(t)) => format!("Show {title} ({t})"),
        (None, None) => format!("Show {title}"),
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
        *theme::TEXT,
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
            *theme::TEXT,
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
    // The folder only where at least a few of its letters fit (an elided stub is noise).
    let title_w = painter
        .layout_no_wrap(title.clone(), theme::label(), *theme::TEXT)
        .size()
        .x;
    let folder = folder.filter(|f| {
        let stub: String = f.chars().take(MIN_FOLDER_CHARS).collect();
        let stub_w = painter
            .layout_no_wrap(format!("  {stub}\u{2026}"), theme::small(), *theme::FAINT)
            .size()
            .x;
        text_w - title_w >= stub_w
    });
    let faint = egui::TextFormat {
        font_id: theme::small(),
        color: theme::with_opacity(theme::FAINT, opacity),
        ..Default::default()
    };
    if let Some(t) = &tag {
        job.append(&format!("  {t}"), 0.0, faint.clone());
    }
    if let Some(f) = &folder {
        job.append(&format!("  {f}"), 0.0, faint);
    }
    job.wrap = egui::text::TextWrapping::truncate_at_width(text_w.max(1.0));
    let g = painter.layout_job(job);
    painter.galley(
        egui::pos2(rect.min.x + pad, rect.center().y - g.size().y / 2.0),
        g,
        *theme::TEXT,
    );
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_hint_names_codexs_command_too() {
        for hint in [
            SUBLINE,
            crate::strip::ADD_HINT,
            crate::strip::ADD_HINT_PLUGIN,
            crate::settings_ui::chats_hint(crate::settings::ChatsSetting::TurnedOn),
        ] {
            assert!(hint.contains("$glassbox on"), "{hint}");
        }
        for hint in [
            HEADLINE.2,
            crate::strip::ADD_HINT,
            crate::strip::ADD_HINT_PLUGIN,
        ] {
            assert!(hint.contains("Claude Code chat"), "{hint}");
        }
    }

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
            provider: glassbox_core::provider::Provider::ClaudeCode,
            backend: None,
        };
        assert_eq!(seen_title(&c), "Add paging to the orders endpoint");
        let c = SeenChat {
            last_prompt: Some("/glassbox on".into()),
            ..c
        };
        assert_eq!(seen_title(&c), "shop-api");
        let c = SeenChat { cwd: None, ..c };
        assert_eq!(seen_title(&c), "Claude Code chat");
        assert_eq!(seen_tag(&c), None);
        let c = SeenChat {
            provider: glassbox_core::provider::Provider::Codex,
            ..c
        };
        assert_eq!(seen_title(&c), "Codex chat");
        assert_eq!(seen_tag(&c).as_deref(), Some("Codex"));
        let c = SeenChat {
            backend: Some("DeepSeek".into()),
            ..c
        };
        assert_eq!(seen_tag(&c).as_deref(), Some("Codex \u{b7} DeepSeek"));
    }
}
