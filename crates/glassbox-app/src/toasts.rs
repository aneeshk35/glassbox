//! App notices: warnings, errors and actionable hints as toasts in the bottom-right corner, and
//! plain info lines for the status bar.
//!
//! Toasts slide in over [`motion::BASE`] and fade out over the last [`motion::TOAST_FADE`] of
//! their life; the animation clock is asked for frames only during those two phases (plus one
//! frame when the fade starts and one when a notice expires), so a resting toast costs nothing.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use egui::{Color32, CornerRadius, Rect, Sense, Stroke, pos2, vec2};
use glassbox_core::event::Level;

use crate::actions::UiAction;
use crate::activity;
use crate::motion::{self, Class, FrameCtx};
use crate::settings_ui::SettingsSection;
use crate::theme;

/// Notices kept (older ones are dropped).
const MAX_NOTICES: usize = 16;
/// Toasts shown at once.
const MAX_TOASTS: usize = 3;
/// How far a toast slides in from the right.
const SLIDE_PX: f32 = 24.0;

/// A button on a toast.
#[derive(Clone, Debug, PartialEq)]
pub enum NoticeAction {
    /// Undo the last clear.
    #[allow(dead_code, reason = "posted by the clear flow of a later feature")]
    UndoClear,
    /// Open the settings at a section.
    OpenSettings(SettingsSection),
    /// Open the settings at the shortcut table (labelled "Shortcuts": there is no rebinding UI
    /// yet).
    ChangeShortcut,
    /// Try starting the preview server again.
    RetryPreview,
    /// Zoom the UI to this scale.
    SetZoom(f32),
}

impl NoticeAction {
    /// Button text.
    pub fn label(&self) -> String {
        match self {
            NoticeAction::UndoClear => "Undo".into(),
            NoticeAction::OpenSettings(_) => "Settings".into(),
            NoticeAction::ChangeShortcut => "Shortcuts".into(),
            NoticeAction::RetryPreview => "Retry".into(),
            NoticeAction::SetZoom(z) => format!("Zoom to {:.0}%", z * 100.0),
        }
    }

    /// What clicking the button asks the app to do.
    pub fn ui_action(&self) -> UiAction {
        match self {
            NoticeAction::UndoClear => UiAction::UndoClear,
            NoticeAction::OpenSettings(s) => UiAction::OpenSettingsAt(*s),
            NoticeAction::ChangeShortcut => UiAction::OpenSettingsAt(SettingsSection::Hotkeys),
            NoticeAction::RetryPreview => UiAction::RetryPreview,
            NoticeAction::SetZoom(z) => UiAction::SetZoom(*z),
        }
    }
}

/// One notice.
#[derive(Debug)]
struct Notice {
    text: String,
    level: Level,
    at: Instant,
    action: Option<NoticeAction>,
}

impl Notice {
    /// Shown as a toast (rather than as status bar text).
    fn is_toast(&self) -> bool {
        self.action.is_some() || matches!(self.level, Level::Warning | Level::Error)
    }
}

/// The notice queue and its toasts.
#[derive(Debug, Default)]
pub struct Toasts {
    notices: VecDeque<Notice>,
}

impl Toasts {
    /// Posts a notice. Warnings, errors and notices with an action become toasts; the rest show in
    /// the status bar.
    pub fn push(&mut self, text: impl Into<String>, level: Level, action: Option<NoticeAction>) {
        self.notices.push_back(Notice {
            text: text.into(),
            level,
            at: Instant::now(),
            action,
        });
        while self.notices.len() > MAX_NOTICES {
            self.notices.pop_front();
        }
    }

    /// Drops notices older than [`motion::NOTICE_TTL`].
    pub fn expire(&mut self, now: Instant) {
        self.notices
            .retain(|n| now.saturating_duration_since(n.at) <= motion::NOTICE_TTL);
    }

    /// The newest plain info notice, for the status bar.
    pub fn status_line(&self) -> Option<(&str, Level)> {
        self.notices
            .iter()
            .rev()
            .find(|n| !n.is_toast())
            .map(|n| (n.text.as_str(), n.level))
    }

    /// Number of live notices.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.notices.len()
    }

    /// Draws the toasts in the bottom-right corner of `area` (newest at the bottom), so they are
    /// seen even when the status bar is hidden on small windows. Returns the actions of clicked
    /// toast buttons.
    pub fn ui(&mut self, ui: &egui::Ui, area: Rect, fx: &mut FrameCtx) -> Vec<UiAction> {
        let now = fx.clock.now();
        let ttl = motion::NOTICE_TTL;
        let fade = if fx.reduce_motion {
            motion::FAST
        } else {
            motion::TOAST_FADE
        };
        let arrive = if fx.reduce_motion {
            motion::FAST
        } else {
            motion::BASE
        };
        // Every notice needs one frame when it expires (status text disappears then).
        for n in &self.notices {
            fx.clock.want(n.at + ttl, Class::Afterglow);
        }

        let mut out = Vec::new();
        let mut dismissed = Vec::new();
        let mut y = area.max.y - 10.0;
        let width = (area.width() - 20.0).clamp(120.0, 380.0);
        let painter = ui.painter_at(area);
        let shown: Vec<usize> = (0..self.notices.len())
            .rev()
            .filter(|&i| self.notices[i].is_toast())
            .take(MAX_TOASTS)
            .collect();
        for i in shown {
            let n = &self.notices[i];
            let age = now.saturating_duration_since(n.at);
            if age >= ttl {
                continue;
            }
            // Frames only while arriving or fading; otherwise one at the start of the fade.
            let fade_at = ttl.saturating_sub(fade);
            if age < arrive || age >= fade_at {
                fx.clock.want_in(Duration::ZERO, Class::Afterglow);
            } else {
                fx.clock.want(n.at + fade_at, Class::Afterglow);
            }
            let t_in = age.as_secs_f32() / arrive.as_secs_f32();
            let t_out = ttl.saturating_sub(age).as_secs_f32() / fade.as_secs_f32();
            let alpha = motion::standard(t_in) * motion::standard(t_out);
            if alpha <= 0.0 {
                continue;
            }
            let slide = if fx.reduce_motion {
                0.0
            } else {
                (1.0 - motion::ease_out_cubic(t_in)) * SLIDE_PX
            };
            let c = match n.level {
                Level::Info | Level::Success if n.action.is_some() => theme::INFO,
                l => activity::level_color(l),
            };
            let glyph = match n.level {
                Level::Error => theme::icon::X_CIRCLE,
                Level::Warning => theme::icon::WARNING,
                _ => theme::icon::INFO,
            };
            let button = n.action.as_ref().map(|a| {
                painter.layout_no_wrap(a.label(), theme::small(), theme::TEXT.gamma_multiply(alpha))
            });
            let button_w = button.as_ref().map_or(0.0, |g| g.size().x + 20.0);
            let galley = painter.layout(
                n.text.clone(),
                theme::small(),
                theme::TEXT.gamma_multiply(alpha),
                (width - 44.0 - button_w).max(40.0),
            );
            let h = galley
                .size()
                .y
                .max(if button.is_some() { 22.0 } else { 0.0 })
                + 18.0;
            let r = Rect::from_min_max(
                pos2(area.max.x - 10.0 - width + slide, y - h),
                pos2(area.max.x - 10.0 + slide, y),
            );
            if r.min.y < area.min.y {
                break;
            }
            paint_toast(&painter, r, c, alpha);
            painter.text(
                pos2(r.min.x + 16.0, r.min.y + 9.0 + 7.0),
                egui::Align2::CENTER_CENTER,
                glyph,
                theme::icon_font(),
                c.gamma_multiply(alpha),
            );
            painter.galley(pos2(r.min.x + 32.0, r.min.y + 9.0), galley, theme::TEXT);
            if let (Some(g), Some(action)) = (button, &n.action) {
                let br = Rect::from_min_size(
                    pos2(r.max.x - 10.0 - button_w + 8.0, r.center().y - 11.0),
                    vec2(button_w - 8.0, 22.0),
                );
                let resp = ui.interact(br, ui.scope_id().with(("toast_action", i)), Sense::click());
                let label = action.label();
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                let bg = if resp.hovered() {
                    theme::BORDER_STRONG
                } else {
                    theme::SURFACE_3
                };
                painter.rect_filled(
                    br,
                    CornerRadius::same(theme::CONTROL_ROUNDING),
                    bg.gamma_multiply(alpha),
                );
                painter.galley(
                    pos2(
                        br.center().x - g.size().x / 2.0,
                        br.center().y - g.size().y / 2.0,
                    ),
                    g,
                    theme::TEXT,
                );
                if resp.clicked() {
                    out.push(action.ui_action());
                    dismissed.push(i);
                }
            }
            y = r.min.y - 8.0;
        }
        dismissed.sort_unstable();
        for i in dismissed.into_iter().rev() {
            self.notices.remove(i);
        }
        out
    }
}

/// Shadow, fill and level-coloured outline of one toast.
fn paint_toast(painter: &egui::Painter, r: Rect, c: Color32, alpha: f32) {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let shadow_alpha = (110.0 * alpha) as u8;
    let shadow = egui::Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(shadow_alpha),
    };
    painter.add(shadow.as_shape(r, CornerRadius::same(8)));
    painter.rect_filled(
        r,
        CornerRadius::same(8),
        theme::SURFACE_2.gamma_multiply(alpha),
    );
    painter.rect_stroke(
        r,
        CornerRadius::same(8),
        Stroke::new(1.0, c.gamma_multiply(0.5 * alpha)),
        egui::StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_goes_to_the_status_bar_and_actions_to_toasts() {
        let mut t = Toasts::default();
        t.push("saved", Level::Info, None);
        t.push("zoom?", Level::Info, Some(NoticeAction::SetZoom(1.25)));
        t.push(
            "hotkey taken",
            Level::Warning,
            Some(NoticeAction::ChangeShortcut),
        );
        assert_eq!(t.status_line(), Some(("saved", Level::Info)));
        assert_eq!(t.len(), 3);
        t.expire(Instant::now() + motion::NOTICE_TTL + Duration::from_millis(1));
        assert_eq!(t.len(), 0);
        assert_eq!(
            NoticeAction::ChangeShortcut.ui_action(),
            UiAction::OpenSettingsAt(SettingsSection::Hotkeys)
        );
        assert_eq!(NoticeAction::SetZoom(1.25).label(), "Zoom to 125%");
        assert_eq!(NoticeAction::ChangeShortcut.label(), "Shortcuts");
    }

    #[test]
    fn queue_is_bounded() {
        let mut t = Toasts::default();
        for i in 0..40 {
            t.push(format!("n{i}"), Level::Info, None);
        }
        assert_eq!(t.len(), MAX_NOTICES);
        assert_eq!(t.status_line().map(|(s, _)| s), Some("n39"));
    }
}
