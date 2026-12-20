//! App notices: warnings, errors and actionable hints as toasts in the top-right corner of the
//! central area, and a Diagnostics ring of recent notices (plain info notices only go there,
//! unless they answer a click: see [`Toasts::reply_at`]).
//!
//! A toast slides in over [`motion::BASE`]. A warning (or an actionable hint) runs a timer of
//! [`motion::NOTICE_TTL`], drawn as a progress line along its bottom; hovering it pauses the
//! timer. It fades out over the last [`motion::TOAST_FADE`]. An error stays until its × is
//! clicked. At most [`MAX_TOASTS`] show at once, plus a "+N more" chip; the timers of the toasts
//! waiting behind it are paused, so none expires unseen.
//!
//! The animation clock is asked for frames only while something moves: the slide, the progress
//! line (at 10 fps) and the fades. A resting sticky toast costs nothing, and neither does a
//! waiting one.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, CornerRadius, FontId, Galley, Id, Order, Rect, Sense, Stroke, pos2, vec2};
use glassbox_core::event::Level;

use crate::actions::UiAction;
use crate::motion::{self, Class, FrameCtx};
use crate::settings_ui::SettingsSection;
use crate::theme;

/// Notices kept for Diagnostics.
const DIAG_LEN: usize = 50;
/// Toasts shown at once.
const MAX_TOASTS: usize = 3;
/// Toasts kept alive (beyond the shown ones they wait behind the "+N more" chip).
const MAX_LIVE: usize = 20;
/// How far a toast slides in from the right.
const SLIDE_PX: f32 = 12.0;
/// Inset of the toast stack from the top-right corner of its area.
const INSET: f32 = 10.0;
/// Space between stacked toasts.
const STACK_GAP: f32 = 8.0;
/// Height kept clear at the bottom of the area, so toasts never cover the timeline.
const BOTTOM_CLEAR: f32 = 56.0;
/// Toast width bounds.
const MIN_WIDTH: f32 = 240.0;
const MAX_WIDTH: f32 = 380.0;
/// Narrower than this (tiny windows) toasts are not drawn; they stay in Diagnostics.
const MIN_DRAW_WIDTH: f32 = 120.0;
/// Rows of message text before it is cut off with "…".
const MAX_TEXT_ROWS: usize = 4;
/// The same text posted again within this window counts up instead of adding a notice.
const DEDUP_WINDOW: Duration = Duration::from_secs(30);
/// Height of the action and close buttons.
const BUTTON_H: f32 = 24.0;
/// Side of the close button.
const CLOSE_SIDE: f32 = 20.0;
/// Height of the "+N more" chip.
const MORE_CHIP_H: f32 = theme::CHIP_H + 2.0;
/// Timer of a reply to a click (see [`Toasts::reply_at`]).
const REPLY_TTL: Duration = Duration::from_secs(3);
/// A toast the pointer reaches while it fades out comes back with this much time left.
const HOVER_REVIVE: Duration = Duration::from_millis(1500);

/// A button on a toast.
#[derive(Clone, Debug, PartialEq)]
pub enum NoticeAction {
    /// Undo the last clear.
    UndoClear,
    /// Open the settings at a section.
    OpenSettings(SettingsSection),
    /// Open the settings at the shortcut table.
    ChangeShortcut,
    /// Try starting the preview server again.
    RetryPreview,
    /// Zoom the UI to this scale.
    SetZoom(f32),
}

impl NoticeAction {
    /// Button text.
    pub fn label(&self) -> &'static str {
        match self {
            NoticeAction::UndoClear => "Undo",
            NoticeAction::OpenSettings(_) => "Open settings",
            NoticeAction::ChangeShortcut => "Change shortcut",
            NoticeAction::RetryPreview => "Retry",
            NoticeAction::SetZoom(_) => "Make larger",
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

/// A notice as kept for Diagnostics.
#[derive(Clone, Debug, PartialEq)]
pub struct DiagNotice {
    /// The message.
    pub text: String,
    /// Its severity.
    pub level: Level,
    /// When it was last posted.
    pub at: Instant,
    /// How often it was posted in a row, each within [`DEDUP_WINDOW`] of the previous time.
    pub count: u32,
    /// It showed as a toast (warnings, errors and notices with an action do).
    pub toast: bool,
}

/// One toast on screen (or waiting behind the "+N more" chip).
#[derive(Debug)]
struct Toast {
    /// Stable id for its buttons.
    id: u64,
    text: String,
    level: Level,
    action: Option<NoticeAction>,
    /// How often the same text was posted (the "×N" badge from 2 on).
    count: u32,
    /// When it first showed (drives the slide-in).
    shown_at: Instant,
    /// Length of its timer; `None` for an error, which stays until dismissed.
    ttl: Option<Duration>,
    /// When the timer runs out (moved later by hovering and by repeats).
    deadline: Instant,
    /// The pointer has rested on it (or it was hidden) since then; its timer is paused meanwhile.
    hover_since: Option<Instant>,
    /// Dismissed (× or its action) at this time; it fades out over [`motion::FAST`].
    closing: Option<Instant>,
    /// Not drawn last frame (waiting behind the "+N more" chip, or no room); its timer is paused
    /// and it slides in again when it shows.
    hidden: bool,
}

impl Toast {
    /// Time left on its timer (frozen while hovered); `None` for a sticky toast.
    fn remaining(&self, now: Instant) -> Option<Duration> {
        self.ttl?;
        Some(
            self.deadline
                .saturating_duration_since(self.hover_since.unwrap_or(now)),
        )
    }

    /// Fully gone: its timer ran out or its dismissal fade finished.
    fn is_done(&self, now: Instant) -> bool {
        match self.closing {
            Some(c) => now.saturating_duration_since(c) >= motion::FAST,
            None => self.remaining(now).is_some_and(|r| r.is_zero()),
        }
    }

    /// Opacity for the slide-in, the timer's fade-out and the dismissal fade.
    fn alpha(&self, now: Instant, arrive: Duration, reduce: bool) -> f32 {
        let t_in = fraction(now.saturating_duration_since(self.shown_at), arrive);
        let alpha_in = if reduce {
            t_in
        } else {
            motion::ease_out_cubic(t_in)
        };
        let alpha_out = match (self.closing, self.remaining(now)) {
            (Some(c), _) => 1.0 - fraction(now.saturating_duration_since(c), motion::FAST),
            (None, Some(left)) => motion::standard(fraction(left, motion::TOAST_FADE)),
            (None, None) => 1.0,
        };
        alpha_in * alpha_out
    }
}

/// `part / whole`, clamped to 0..=1.
fn fraction(part: Duration, whole: Duration) -> f32 {
    if whole.is_zero() {
        return 1.0;
    }
    (part.as_secs_f32() / whole.as_secs_f32()).clamp(0.0, 1.0)
}

/// Shown as a toast (rather than only in Diagnostics).
fn is_toast(level: Level, action: Option<&NoticeAction>) -> bool {
    action.is_some() || matches!(level, Level::Warning | Level::Error)
}

/// The notice queue: live toasts and the Diagnostics ring.
#[derive(Debug, Default)]
pub struct Toasts {
    /// Recent notices of every level, oldest first.
    diag: VecDeque<DiagNotice>,
    /// Live toasts, oldest first.
    toasts: Vec<Toast>,
    /// Toasts drawn in the last frame (the newest ones).
    shown: usize,
    next_id: u64,
}

impl Toasts {
    /// Posts a notice. Warnings, errors and notices with an action become toasts; plain info only
    /// goes to Diagnostics.
    pub fn push(&mut self, text: impl Into<String>, level: Level, action: Option<NoticeAction>) {
        self.push_at(Instant::now(), text.into(), level, action);
    }

    /// Answers a click with a short info toast (it times out after 3 s), such as "nothing to
    /// preview yet" after the preview button: unlike other plain info, the user is looking for it.
    /// `now` is the app's clock, which toast timers are checked against.
    pub fn reply_at(&mut self, now: Instant, text: impl Into<String>) {
        self.post(now, text.into(), Level::Info, None, true);
    }

    /// [`Toasts::push`] at a given time.
    pub(crate) fn push_at(
        &mut self,
        now: Instant,
        text: String,
        level: Level,
        action: Option<NoticeAction>,
    ) {
        self.post(now, text, level, action, false);
    }

    /// Posts a notice at `now`; a `reply` always toasts, with a short timer.
    fn post(
        &mut self,
        now: Instant,
        text: String,
        level: Level,
        action: Option<NoticeAction>,
        reply: bool,
    ) {
        let toast = reply || is_toast(level, action.as_ref());
        // Diagnostics: a repeat within the window counts up and moves to the front.
        let repeat = self
            .diag
            .iter()
            .rposition(|d| d.text == text && d.level == level)
            .filter(|&i| now.saturating_duration_since(self.diag[i].at) <= DEDUP_WINDOW)
            .and_then(|i| self.diag.remove(i));
        let count = repeat.map_or(1, |d| d.count.saturating_add(1));
        self.diag.push_back(DiagNotice {
            text: text.clone(),
            level,
            at: now,
            count,
            toast,
        });
        while self.diag.len() > DIAG_LEN {
            self.diag.pop_front();
        }
        if !toast {
            return;
        }
        let ttl = match level {
            _ if reply => Some(REPLY_TTL),
            Level::Error => None,
            _ => Some(motion::NOTICE_TTL),
        };
        // The same toast still up counts up, restarts its timer and becomes the newest (so a
        // repeat of one waiting behind the "+N more" chip shows again).
        if let Some(i) = self
            .toasts
            .iter()
            .position(|t| t.closing.is_none() && t.text == text && t.level == level)
        {
            let mut t = self.toasts.remove(i);
            t.count = t.count.saturating_add(1);
            t.ttl = ttl;
            t.deadline = now + ttl.unwrap_or_default();
            if t.hover_since.is_some() {
                t.hover_since = Some(now);
            }
            if action.is_some() {
                t.action = action;
            }
            self.toasts.push(t);
            return;
        }
        self.next_id = self.next_id.wrapping_add(1);
        self.toasts.push(Toast {
            id: self.next_id,
            text,
            level,
            action,
            count,
            shown_at: now,
            ttl,
            deadline: now + ttl.unwrap_or_default(),
            hover_since: None,
            closing: None,
            hidden: false,
        });
        if self.toasts.len() > MAX_LIVE {
            self.toasts.remove(0);
        }
    }

    /// Recent notices of every level for Diagnostics, newest first.
    pub fn recent(&self) -> impl Iterator<Item = &DiagNotice> {
        self.diag.iter().rev()
    }

    /// Drops toasts whose timer ran out or whose dismissal fade finished.
    pub fn expire(&mut self, now: Instant) {
        self.toasts.retain(|t| !t.is_done(now));
    }

    /// Whether a toast still offers `action` (shown or waiting behind the "+N more" chip, and not
    /// dismissed): what its button does must keep working until it goes.
    pub fn offers(&self, action: &NoticeAction) -> bool {
        self.toasts
            .iter()
            .any(|t| t.closing.is_none() && t.action.as_ref() == Some(action))
    }

    /// Dismisses the toasts that offer `action` (they fade out), when a newer one replaces them.
    pub fn dismiss_offering(&mut self, action: &NoticeAction, now: Instant) {
        for t in &mut self.toasts {
            if t.closing.is_none() && t.action.as_ref() == Some(action) {
                t.closing = Some(now);
            }
        }
    }

    /// Dismisses the toasts saying `text` (they fade out), when what they report is over (a loop
    /// alert of a chat turned off).
    pub fn dismiss_text(&mut self, text: &str, now: Instant) {
        for t in &mut self.toasts {
            if t.closing.is_none() && t.text == text {
                t.closing = Some(now);
            }
        }
    }

    /// The texts of the toasts up (shown or waiting, and not dismissed), oldest first.
    #[cfg(test)]
    pub fn live_texts(&self) -> Vec<&str> {
        self.toasts
            .iter()
            .filter(|t| t.closing.is_none())
            .map(|t| t.text.as_str())
            .collect()
    }

    /// The newest plain info notice (one that did not show as a toast).
    pub fn status_line(&self) -> Option<(&str, Level)> {
        self.recent()
            .find(|d| !d.toast)
            .map(|d| (d.text.as_str(), d.level))
    }

    /// When the toasts next need a frame, and for what. Hidden toasts are paused and need none.
    fn next_wake(&self, now: Instant, reduce: bool) -> Option<(Instant, Class)> {
        let arrive = arrive_time(reduce);
        let mut best: Option<(Instant, Class)> = None;
        // Compared by when the clock would really deliver the frame (after its class's cap).
        let mut want = |at: Instant, class: Class| {
            let due = |(at, class): (Instant, Class)| at.max(now + class.period());
            if best.is_none_or(|b| due((at, class)) < due(b)) {
                best = Some((at, class));
            }
        };
        for t in self.toasts.iter().filter(|t| !t.hidden) {
            if t.closing.is_some() {
                want(now, Class::Afterglow);
                continue;
            }
            if now.saturating_duration_since(t.shown_at) < arrive {
                want(now, Class::Arrival);
            }
            if t.ttl.is_none() || t.hover_since.is_some() {
                continue;
            }
            if t.remaining(now).is_some_and(|r| r <= motion::TOAST_FADE) {
                want(now, Class::Afterglow);
            } else {
                want(now, Class::Indicator);
            }
        }
        best
    }

    /// Draws the toasts in the top-right corner of `area` (the central area: the panels' title
    /// row stays clear at its top, and its bottom [`BOTTOM_CLEAR`] px for the timeline), newest on
    /// top, on the foreground layer. Returns the actions of clicked buttons.
    pub fn ui(&mut self, ui: &egui::Ui, area: Rect, fx: &mut FrameCtx) -> Vec<UiAction> {
        let now = fx.clock.now();
        self.expire(now);
        let mut out = Vec::new();
        let area = Rect::from_min_max(
            pos2(area.min.x, area.min.y + theme::TITLE_H),
            pos2(area.max.x, area.max.y - BOTTOM_CLEAR),
        );
        let width = (area.width() * 0.3)
            .clamp(MIN_WIDTH, MAX_WIDTH)
            .min(area.width() - 2.0 * INSET);
        let mut shown = 0;
        if width >= MIN_DRAW_WIDTH && area.height() > 2.0 * INSET {
            let mut y = area.min.y + INSET;
            let arrive = arrive_time(fx.reduce_motion);
            for i in (0..self.toasts.len()).rev().take(MAX_TOASTS) {
                let t = &mut self.toasts[i];
                // Toasts left behind this one need room for the "+N more" chip below.
                let chip = if i > 0 { STACK_GAP + MORE_CHIP_H } else { 0.0 };
                let Some(card) = ToastLayout::fit(ui, t, width, area.max.y - chip - y) else {
                    break;
                };
                if t.hidden {
                    // Showing (again): slide in.
                    t.hidden = false;
                    t.shown_at = now;
                }
                let slide = if fx.reduce_motion {
                    0.0
                } else {
                    let t_in = fraction(now.saturating_duration_since(t.shown_at), arrive);
                    (1.0 - motion::ease_out_cubic(t_in)) * SLIDE_PX
                };
                let r = Rect::from_min_size(
                    pos2(area.max.x - INSET - width + slide, y),
                    vec2(width, card.height),
                );
                let alpha = t.alpha(now, arrive, fx.reduce_motion);
                let (clicked, hovered) = egui::Area::new(slot_id(shown))
                    .order(Order::Foreground)
                    .fixed_pos(r.min)
                    .constrain(false)
                    .fade_in(false)
                    .show(ui.ctx(), |ui| {
                        ui.multiply_opacity(alpha);
                        let (rect, _) = ui.allocate_exact_size(r.size(), Sense::hover());
                        let hovered = ui.rect_contains_pointer(rect);
                        (card.paint(ui, rect, t, now), hovered)
                    })
                    .inner;
                set_hover(t, hovered && t.closing.is_none(), now);
                match clicked {
                    Some(ToastClick::Action) => {
                        if let Some(a) = &t.action {
                            out.push(a.ui_action());
                        }
                        t.closing = Some(now);
                    }
                    Some(ToastClick::Close) => t.closing = Some(now),
                    None => {}
                }
                shown += 1;
                y = r.max.y + STACK_GAP;
            }
            let more = self.toasts.len() - shown;
            if more > 0 && more_chip(ui, area, y, more) {
                out.push(UiAction::OpenSettingsAt(SettingsSection::Diagnostics));
            }
        }
        // Toasts that are not on screen wait with their timers paused.
        let hidden = self.toasts.len() - shown;
        for t in &mut self.toasts[..hidden] {
            set_hover(t, true, now);
            t.hidden = true;
        }
        self.shown = shown;
        if let Some((at, class)) = self.next_wake(now, fx.reduce_motion) {
            fx.clock.want(at, class);
        }
        out
    }

    /// Keeps every toast off screen this frame (a dialog is open): they wait with their timers
    /// paused, as behind the "+N more" chip, and slide in again when they show.
    pub fn hold(&mut self, now: Instant) {
        for t in &mut self.toasts {
            set_hover(t, true, now);
            t.hidden = true;
        }
        self.shown = 0;
    }

    /// Lists the recent notices of every level, newest first, for the Diagnostics section of the
    /// settings: age, level glyph, text and repeat count.
    pub fn diagnostics_ui(&self, ui: &mut egui::Ui, now: Instant) {
        ui.label(
            egui::RichText::new("Recent notices")
                .size(theme::FONT_CAPTION)
                .color(theme::FAINT),
        );
        if self.diag.is_empty() {
            ui.label(
                egui::RichText::new("None yet.")
                    .size(theme::FONT_SMALL)
                    .color(theme::DIM),
            );
            return;
        }
        for d in self.recent() {
            let mut job = LayoutJob::default();
            let fmt = |font_id: FontId, color: Color32| TextFormat {
                font_id,
                color,
                valign: egui::Align::Center,
                ..TextFormat::default()
            };
            job.append(
                &format!("{:>4}", fmt_age(now.saturating_duration_since(d.at))),
                0.0,
                fmt(theme::num(theme::FONT_CAPTION), *theme::FAINT),
            );
            job.append(
                level_glyph(d.level),
                8.0,
                fmt(theme::small(), level_color(d.level)),
            );
            job.append(&d.text, 6.0, fmt(theme::small(), *theme::DIM));
            if d.count > 1 {
                job.append(
                    &format!("\u{d7}{}", d.count),
                    6.0,
                    fmt(theme::num(theme::FONT_CAPTION), *theme::TEXT),
                );
            }
            ui.add(egui::Label::new(job).wrap());
        }
    }
}

/// Id of the egui area of the `k`th toast from the top (areas are reused by slot, so a long
/// session does not pile up area state).
fn slot_id(k: usize) -> Id {
    Id::unique(("glassbox_toast_slot", k))
}

/// Short age of a notice: `12s`, `4m`, `2h`.
fn fmt_age(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        _ => format!("{}h", s / 3600),
    }
}

/// How long a toast takes to arrive.
fn arrive_time(reduce: bool) -> Duration {
    if reduce { motion::FAST } else { motion::BASE }
}

/// Pauses a toast's timer while it is hovered (or hidden); when the pointer leaves, the timer
/// resumes where it stopped. A toast caught while fading out comes back to full opacity.
fn set_hover(t: &mut Toast, hovered: bool, now: Instant) {
    match (hovered, t.hover_since) {
        (true, None) => {
            if t.remaining(now).is_some_and(|r| r < motion::TOAST_FADE) {
                t.deadline = now + HOVER_REVIVE;
            }
            t.hover_since = Some(now);
        }
        (false, Some(since)) => {
            t.deadline += now.saturating_duration_since(since);
            t.hover_since = None;
        }
        _ => {}
    }
}

/// What was clicked on a toast.
enum ToastClick {
    Action,
    Close,
}

/// The measured content of one toast.
struct ToastLayout {
    /// The message, with the "×N" repeat count after it.
    text: Arc<Galley>,
    button: Option<Arc<Galley>>,
    height: f32,
}

impl ToastLayout {
    /// Lays out `t` for a toast `width` wide and at most `room` tall, cutting the message to
    /// fewer rows as needed; `None` when not even one row fits.
    fn fit(ui: &egui::Ui, t: &Toast, width: f32, room: f32) -> Option<ToastLayout> {
        (1..=MAX_TEXT_ROWS)
            .rev()
            .map(|rows| ToastLayout::new(ui, t, width, rows))
            .find(|card| card.height <= room)
    }

    /// Lays out `t` for a toast `width` wide, its message cut to `max_rows` rows.
    fn new(ui: &egui::Ui, t: &Toast, width: f32, max_rows: usize) -> ToastLayout {
        let painter = ui.painter();
        let text_w = (width - 2.0 * theme::PAD - 22.0 - CLOSE_SIDE - 4.0).max(20.0);
        let format = |font_id: FontId, color: Color32| TextFormat {
            font_id,
            color,
            valign: egui::Align::Center,
            ..TextFormat::default()
        };
        let mut job =
            LayoutJob::single_section(t.text.clone(), format(theme::body(), *theme::TEXT));
        if t.count > 1 {
            job.append(
                &format!("\u{d7}{}", t.count),
                8.0,
                format(theme::num(theme::FONT_CAPTION), *theme::DIM),
            );
        }
        job.wrap = TextWrapping {
            max_width: text_w,
            max_rows,
            break_anywhere: false,
            overflow_character: Some('\u{2026}'),
        };
        let text = painter.layout_job(job);
        let button = t.action.as_ref().map(|a| {
            let mut job = LayoutJob::single_section(
                a.label().to_owned(),
                format(theme::label(), *theme::ACCENT),
            );
            job.wrap = TextWrapping::truncate_at_width(text_w - 20.0);
            painter.layout_job(job)
        });
        let height = theme::PAD
            + text.size().y.max(CLOSE_SIDE - 4.0)
            + if button.is_some() {
                8.0 + BUTTON_H
            } else {
                0.0
            }
            + theme::PAD
            + 2.0;
        ToastLayout {
            text,
            button,
            height,
        }
    }

    /// Paints the toast into `r`; returns what was clicked.
    fn paint(&self, ui: &egui::Ui, r: Rect, t: &Toast, now: Instant) -> Option<ToastClick> {
        let painter = ui.painter();
        let c = level_color(t.level);
        let glyph = level_glyph(t.level);
        let radius = CornerRadius::same(theme::ROUNDING);
        painter.add(theme::ELEV_OVERLAY.as_shape(r, radius));
        painter.rect_filled(r, radius, theme::SURFACE_2);
        let edge = if t.level == Level::Error {
            theme::tint(theme::ERR, 0.45)
        } else {
            *theme::BORDER_STRONG
        };
        painter.rect_stroke(r, radius, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
        painter.line_segment(
            [
                pos2(r.min.x + f32::from(theme::ROUNDING), r.min.y + 1.5),
                pos2(r.max.x - f32::from(theme::ROUNDING), r.min.y + 1.5),
            ],
            Stroke::new(1.0, theme::HIGHLIGHT_TOP),
        );

        let top = r.min.y + theme::PAD;
        let first_row = self.text.rows.first().map_or(16.0, |row| row.height());
        painter.text(
            pos2(r.min.x + theme::PAD + 8.0, top + first_row / 2.0),
            egui::Align2::CENTER_CENTER,
            glyph,
            theme::icon_font(),
            c,
        );
        let text_x = r.min.x + theme::PAD + 22.0;
        painter.galley(pos2(text_x, top), self.text.clone(), *theme::TEXT);

        let mut clicked = None;
        let close = Rect::from_center_size(
            pos2(
                r.max.x - theme::PAD - CLOSE_SIDE / 2.0 + 4.0,
                top + first_row / 2.0,
            ),
            vec2(CLOSE_SIDE, CLOSE_SIDE),
        );
        let resp = ui.interact(close, Id::unique(("toast_close", t.id)), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Dismiss"));
        if resp.hovered() {
            painter.rect_filled(
                close,
                CornerRadius::same(theme::CONTROL_ROUNDING),
                theme::SURFACE_3,
            );
        }
        painter.text(
            close.center(),
            egui::Align2::CENTER_CENTER,
            theme::icon::X,
            theme::icon_font(),
            if resp.hovered() {
                *theme::TEXT
            } else {
                *theme::DIM
            },
        );
        if resp.on_hover_text("Dismiss").clicked() {
            clicked = Some(ToastClick::Close);
        }

        if let (Some(g), Some(action)) = (&self.button, &t.action) {
            let br = Rect::from_min_size(
                pos2(text_x, top + self.text.size().y.max(CLOSE_SIDE - 4.0) + 8.0),
                vec2(g.size().x + 20.0, BUTTON_H),
            );
            let resp = ui.interact(br, Id::unique(("toast_action", t.id)), Sense::click());
            let label = action.label();
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
            // The toast's one action is its primary button.
            let bg = theme::tint(
                theme::ACCENT,
                if resp.hovered() {
                    2.0 * theme::TINT_CHIP
                } else {
                    theme::TINT_CHIP
                },
            );
            painter.rect_filled(br, CornerRadius::same(theme::CONTROL_ROUNDING), bg);
            painter.galley(br.center() - g.size() / 2.0, g.clone(), *theme::ACCENT);
            if resp.clicked() {
                clicked = Some(ToastClick::Action);
            }
        }

        // The timer: a 2px line along the bottom that shrinks as time runs out.
        if let (Some(ttl), Some(left)) = (t.ttl, t.remaining(now)) {
            let inset = f32::from(theme::ROUNDING);
            let full = r.width() - 2.0 * inset;
            let x0 = r.min.x + inset;
            let y = r.max.y - 2.0;
            painter.line_segment(
                [pos2(x0, y), pos2(x0 + full * fraction(left, ttl), y)],
                Stroke::new(2.0, theme::tint(c, 0.7)),
            );
        }
        clicked
    }
}

/// The "+N more" chip under the stack (right-aligned at `y` in `area`); true when clicked.
fn more_chip(ui: &egui::Ui, area: Rect, y: f32, more: usize) -> bool {
    let text = format!("+{more} more");
    let galley = ui
        .painter()
        .layout_no_wrap(text.clone(), theme::caption(), *theme::DIM);
    let size = vec2(galley.size().x + 14.0, MORE_CHIP_H);
    let r = Rect::from_min_size(pos2(area.max.x - INSET - size.x, y), size);
    if r.max.y > area.max.y || r.min.x < area.min.x {
        return false;
    }
    egui::Area::new(Id::unique("glassbox_toast_more"))
        .order(Order::Foreground)
        .fixed_pos(r.min)
        .constrain(false)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
            let bg = if resp.hovered() {
                theme::BORDER_STRONG
            } else {
                theme::SURFACE_3
            };
            let radius = CornerRadius::same(theme::CHIP_ROUNDING + 2);
            ui.painter().add(theme::ELEV_OVERLAY.as_shape(rect, radius));
            ui.painter().rect_filled(rect, radius, bg);
            ui.painter()
                .galley(rect.center() - galley.size() / 2.0, galley, *theme::DIM);
            resp.on_hover_text("Show all recent notices in Diagnostics")
                .clicked()
        })
        .inner
}

/// Glyph of a notice's level.
fn level_glyph(level: Level) -> &'static str {
    match level {
        Level::Error => theme::icon::X_CIRCLE,
        Level::Warning => theme::icon::WARNING,
        Level::Success => theme::icon::CHECK_CIRCLE,
        Level::Info => theme::icon::INFO,
    }
}

/// Colour of a toast's glyph and timer line (plain info is blue here, not body text).
fn level_color(level: Level) -> Color32 {
    match level {
        Level::Error => *theme::ERR,
        Level::Warning => *theme::WARN,
        Level::Success => *theme::OK,
        Level::Info => *theme::INFO,
    }
}

/// Screen rects of the toasts drawn in the last frame, top to bottom.
#[cfg(test)]
pub(crate) fn drawn_rects(ctx: &egui::Context) -> Vec<Rect> {
    ctx.memory(|m| {
        (0..MAX_TOASTS)
            .map(slot_id)
            .filter(|&id| {
                m.areas()
                    .visible_last_frame(&egui::LayerId::new(Order::Foreground, id))
            })
            .filter_map(|id| m.area_rect(id))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(t: &mut Toasts, now: Instant, text: &str, level: Level) {
        t.push_at(now, text.to_owned(), level, None);
    }

    #[test]
    fn plain_info_goes_to_diagnostics_only() {
        let mut t = Toasts::default();
        let now = Instant::now();
        post(&mut t, now, "saved", Level::Info);
        t.push_at(
            now,
            "zoom?".into(),
            Level::Info,
            Some(NoticeAction::SetZoom(1.25)),
        );
        t.push_at(
            now,
            "hotkey taken".into(),
            Level::Warning,
            Some(NoticeAction::ChangeShortcut),
        );
        assert_eq!(t.toasts.len(), 2, "info with an action and the warning");
        assert_eq!(t.status_line(), Some(("saved", Level::Info)));
        assert_eq!(
            t.recent().map(|d| d.text.as_str()).collect::<Vec<_>>(),
            ["hotkey taken", "zoom?", "saved"]
        );
        assert_eq!(
            NoticeAction::ChangeShortcut.ui_action(),
            UiAction::OpenSettingsAt(SettingsSection::Hotkeys)
        );
        assert_eq!(NoticeAction::SetZoom(1.25).label(), "Make larger");
        assert_eq!(NoticeAction::ChangeShortcut.label(), "Change shortcut");
        assert_eq!(NoticeAction::UndoClear.label(), "Undo");
        assert_eq!(NoticeAction::RetryPreview.label(), "Retry");
        assert_eq!(
            NoticeAction::OpenSettings(SettingsSection::Usage).label(),
            "Open settings"
        );
    }

    #[test]
    fn diagnostics_ring_is_bounded() {
        let mut t = Toasts::default();
        let now = Instant::now();
        for i in 0..80 {
            post(&mut t, now, &format!("n{i}"), Level::Info);
        }
        assert_eq!(t.recent().count(), DIAG_LEN);
        assert_eq!(t.status_line().map(|(s, _)| s), Some("n79"));
        for i in 0..40 {
            post(&mut t, now, &format!("w{i}"), Level::Warning);
        }
        assert_eq!(t.toasts.len(), MAX_LIVE, "live toasts are bounded too");
    }

    #[test]
    fn repeats_count_up_and_restart_the_timer() {
        let mut t = Toasts::default();
        let now = Instant::now();
        post(&mut t, now, "disk full", Level::Warning);
        let later = now + Duration::from_secs(5);
        post(&mut t, later, "disk full", Level::Warning);
        post(&mut t, later, "disk full", Level::Warning);
        assert_eq!(t.toasts.len(), 1);
        assert_eq!(t.toasts[0].count, 3);
        assert_eq!(t.toasts[0].deadline, later + motion::NOTICE_TTL);
        assert_eq!(t.recent().next().map(|d| d.count), Some(3));
        // After its toast expired, the same text within 30 s comes back counting on.
        let gone = later + motion::NOTICE_TTL;
        t.expire(gone);
        assert!(t.toasts.is_empty());
        post(
            &mut t,
            gone + Duration::from_secs(10),
            "disk full",
            Level::Warning,
        );
        assert_eq!(t.toasts[0].count, 4);
        // Beyond the window it starts over.
        let much_later = gone + Duration::from_secs(60);
        t.expire(much_later);
        post(
            &mut t,
            much_later + DEDUP_WINDOW,
            "disk full",
            Level::Warning,
        );
        assert_eq!(t.toasts.last().map(|x| x.count), Some(1));
    }

    #[test]
    fn errors_stay_and_warnings_time_out() {
        let mut t = Toasts::default();
        let now = Instant::now();
        post(&mut t, now, "preview failed", Level::Error);
        post(&mut t, now, "hotkey taken", Level::Warning);
        let before = now + motion::NOTICE_TTL - Duration::from_millis(1);
        t.expire(before);
        assert_eq!(t.toasts.len(), 2);
        t.expire(now + motion::NOTICE_TTL);
        assert_eq!(t.toasts.len(), 1);
        assert_eq!(t.toasts[0].level, Level::Error);
        t.expire(now + Duration::from_secs(3600));
        assert_eq!(t.toasts.len(), 1, "an error stays until dismissed");
        t.toasts[0].closing = Some(now);
        t.expire(now + motion::FAST);
        assert!(t.toasts.is_empty());
    }

    #[test]
    fn hover_pauses_the_timer() {
        let mut t = Toasts::default();
        let now = Instant::now();
        post(&mut t, now, "hotkey taken", Level::Warning);
        set_hover(&mut t.toasts[0], true, now + Duration::from_secs(2));
        t.expire(now + Duration::from_secs(60));
        assert_eq!(t.toasts.len(), 1, "a hovered toast never expires");
        set_hover(&mut t.toasts[0], false, now + Duration::from_secs(62));
        assert_eq!(
            t.toasts[0].remaining(now + Duration::from_secs(62)),
            Some(motion::NOTICE_TTL - Duration::from_secs(2)),
            "it resumes where it stopped"
        );
    }

    #[test]
    fn at_most_three_show_and_the_rest_wait() {
        let mut t = Toasts::default();
        let now = Instant::now();
        for i in 0..5 {
            post(&mut t, now, &format!("e{i}"), Level::Error);
        }
        let ctx = egui::Context::default();
        let mut clock = motion::AnimClock::new(now + Duration::from_secs(1), 0);
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 900.0))),
                ..Default::default()
            },
            |ui| {
                let mut fx = FrameCtx {
                    now_ms: 0,
                    time_s: 0.0,
                    clock: &mut clock,
                    reduce_motion: false,
                    last_event_at: None,
                    density: crate::settings::Density::default(),
                    opacity: 1.0,
                    selected: None,
                    actions: &mut actions,
                };
                let area = ui.max_rect();
                let _ = t.ui(ui, area, &mut fx);
            },
        );
        out.textures_delta.clear();
        assert_eq!(t.shown, MAX_TOASTS);
        assert_eq!(t.toasts.len() - t.shown, 2, "two behind the +2 more chip");
        assert_eq!(clock.pending(), None, "resting errors need no frames");
    }

    #[test]
    fn next_wake_only_while_something_moves() {
        let now = Instant::now();
        let t = Toasts::default();
        assert_eq!(t.next_wake(now, false), None, "no toasts, no wake");

        let mut t = Toasts::default();
        post(&mut t, now, "preview failed", Level::Error);
        assert_eq!(
            t.next_wake(now, false).map(|(_, c)| c),
            Some(Class::Arrival),
            "sliding in"
        );
        let rest = now + Duration::from_secs(1);
        assert_eq!(t.next_wake(rest, false), None, "a resting error");

        post(&mut t, rest, "hotkey taken", Level::Warning);
        let mid = rest + Duration::from_secs(2);
        assert_eq!(
            t.next_wake(mid, false),
            Some((mid, Class::Indicator)),
            "the progress line"
        );
        let fading = rest + motion::NOTICE_TTL - Duration::from_millis(100);
        assert_eq!(
            t.next_wake(fading, false),
            Some((fading, Class::Afterglow)),
            "the fade"
        );
        set_hover(&mut t.toasts[1], true, mid);
        assert_eq!(t.next_wake(mid, false), None, "hovered: paused");
        set_hover(&mut t.toasts[1], false, mid);
        t.toasts[1].hidden = true;
        assert_eq!(t.next_wake(mid, false), None, "waiting off screen: no wake");
    }

    #[test]
    fn replies_to_clicks_toast_briefly() {
        let mut t = Toasts::default();
        let now = Instant::now();
        t.post(
            now,
            "nothing to preview yet".into(),
            Level::Info,
            None,
            true,
        );
        assert_eq!(t.toasts.len(), 1);
        assert_eq!(t.toasts[0].ttl, Some(REPLY_TTL));
        assert_eq!(
            t.status_line(),
            None,
            "it showed, so the status line skips it"
        );
        t.expire(now + REPLY_TTL);
        assert!(t.toasts.is_empty());
        assert_eq!(t.recent().count(), 1, "still listed in Diagnostics");
    }

    #[test]
    fn hovering_a_fading_toast_brings_it_back() {
        let mut t = Toasts::default();
        let now = Instant::now();
        post(&mut t, now, "hotkey taken", Level::Warning);
        let late = now + motion::NOTICE_TTL - Duration::from_millis(200);
        assert!(t.toasts[0].alpha(late, motion::BASE, false) < 0.5);
        set_hover(&mut t.toasts[0], true, late);
        assert_eq!(t.toasts[0].remaining(late), Some(HOVER_REVIVE));
        assert!((t.toasts[0].alpha(late, motion::BASE, false) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_hidden_repeat_becomes_the_newest() {
        let mut t = Toasts::default();
        let now = Instant::now();
        for i in 0..4 {
            post(&mut t, now, &format!("w{i}"), Level::Warning);
        }
        // w0 waits behind the chip, paused.
        set_hover(&mut t.toasts[0], true, now);
        t.toasts[0].hidden = true;
        let later = now + Duration::from_secs(20);
        t.expire(later);
        assert_eq!(
            t.toasts.len(),
            1,
            "the shown ones timed out, the hidden one waited"
        );
        post(&mut t, later, "w1", Level::Warning);
        post(&mut t, later, "w0", Level::Warning);
        assert_eq!(
            t.toasts.last().map(|x| (x.text.as_str(), x.count)),
            Some(("w0", 2))
        );
        assert_eq!(fmt_age(Duration::from_secs(12)), "12s");
        assert_eq!(fmt_age(Duration::from_secs(250)), "4m");
        assert_eq!(fmt_age(Duration::from_secs(7300)), "2h");
    }
}
