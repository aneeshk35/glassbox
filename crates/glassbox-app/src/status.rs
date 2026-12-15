//! Status bar: connection, throughput and memory on the left; the newest info notice (or a hotkey
//! hint) on the right. Also the Ctrl+Shift+D frame-budget debug overlay.

use egui::{Color32, CornerRadius, Rect, Stroke, pos2, vec2};
use glassbox_core::event::Level;
use glassbox_core::normalize::truncate_chars;

use crate::activity;
use crate::app::human_count;
use crate::motion::FrameCtx;
use crate::theme;

/// Read-only inputs for the status bar.
pub struct StatusCx<'a> {
    /// The IPC endpoint could not be opened.
    pub ipc_error: Option<&'a str>,
    /// Envelopes received over IPC (`None` without a running IPC server).
    pub received: Option<u64>,
    /// Events folded per second.
    pub ev_per_s: usize,
    /// Resident memory, bytes.
    pub ram: Option<usize>,
    /// Usage receiver port and accepted records, when it runs.
    pub usage: Option<(u16, u64)>,
    /// Preview server port, when it runs.
    pub preview_port: Option<u16>,
    /// The newest info notice.
    pub notice: Option<(&'a str, Level)>,
    /// Panel opacity.
    pub opacity: f32,
}

/// The status bar.
#[derive(Debug, Default)]
pub struct StatusBar {
    /// The frame-budget debug overlay is shown (Ctrl+Shift+D).
    debug: bool,
}

impl StatusBar {
    /// Shows or hides the debug overlay.
    pub fn toggle_debug(&mut self) {
        self.debug = !self.debug;
    }

    /// Draws the bar into `rect`.
    pub fn ui(&self, ui: &mut egui::Ui, rect: Rect, cx: &StatusCx) {
        let painter = ui.painter_at(rect);
        painter.rect_filled(
            rect,
            CornerRadius::ZERO,
            theme::with_opacity(theme::BG, cx.opacity),
        );
        painter.line_segment(
            [
                rect.left_top() + vec2(0.0, 0.5),
                rect.right_top() + vec2(0.0, 0.5),
            ],
            Stroke::new(1.0, theme::with_opacity(theme::BORDER, cx.opacity.max(0.6))),
        );
        let inner = rect.shrink2(vec2(theme::GAP + 2.0, 0.0));
        if inner.width() < 40.0 {
            return;
        }
        let font = theme::caption();
        let y = rect.center().y;
        let clip = painter.with_clip_rect(rect);

        // Left: connection, then throughput (dropped first when narrow).
        let mut left: Vec<(String, Color32, &str)> = Vec::new();
        match (cx.ipc_error, cx.received) {
            (Some(e), _) => left.push((
                format!(
                    "{}  Not connected: {}",
                    theme::icon::WARNING,
                    truncate_chars(e, 80)
                ),
                theme::ERR,
                "The local IPC endpoint could not be opened",
            )),
            (None, Some(n)) => left.push((
                format!(
                    "{}  Listening · {} received",
                    theme::icon::PLUGS_CONNECTED,
                    human_count(n)
                ),
                theme::DIM,
                "Local IPC endpoint is open",
            )),
            (None, None) => left.push((
                format!("{}  Listening", theme::icon::PLUGS_CONNECTED),
                theme::DIM,
                "Local IPC endpoint",
            )),
        }
        left.push((
            format!("{}  {} ev/s", theme::icon::LIGHTNING, cx.ev_per_s),
            theme::FAINT,
            "Events per second",
        ));
        if let Some(ram) = cx.ram {
            #[allow(clippy::cast_precision_loss)]
            let mb = ram as f64 / (1024.0 * 1024.0);
            left.push((
                format!("{}  {mb:.0} MB", theme::icon::MEMORY),
                theme::FAINT,
                "Memory in use",
            ));
        }
        if let Some((port, accepted)) = cx.usage {
            left.push((
                format!("{}  usage :{port} · {accepted}", theme::icon::COINS),
                theme::FAINT,
                "Usage receiver (OTLP)",
            ));
        }
        if let Some(port) = cx.preview_port {
            left.push((
                format!("{}  preview :{port}", theme::icon::BROWSER),
                theme::FAINT,
                "Local preview server",
            ));
        }

        // Right: the newest notice, else a hotkey hint (only when there is room).
        let right = if let Some((text, level)) = cx.notice {
            Some((text.to_owned(), activity::level_color(level)))
        } else if inner.width() >= 1100.0 {
            Some((
                "Ctrl+Alt+H  HUD   ·   Ctrl+Alt+G  pin   ·   Ctrl+Alt+P  preview".to_string(),
                theme::FAINT,
            ))
        } else {
            None
        };
        let right_g = right.map(|(t, c)| (clip.layout_no_wrap(t, font.clone(), c), c));
        let right_w = right_g
            .as_ref()
            .map_or(0.0, |(g, _)| g.size().x.min(inner.width() * 0.5));

        let mut x = inner.min.x;
        let limit = inner.max.x - right_w - if right_w > 0.0 { 16.0 } else { 0.0 };
        for (i, (text, color, tip)) in left.into_iter().enumerate() {
            let g = clip.layout_no_wrap(text, font.clone(), color);
            let w = g.size().x;
            if x + w > limit && i > 0 {
                break;
            }
            let r = Rect::from_min_size(
                pos2(x, rect.min.y),
                vec2(w.min(limit - x).max(0.0), rect.height()),
            );
            clip.with_clip_rect(r)
                .galley(pos2(x, y - g.size().y / 2.0), g, color);
            let _ = ui
                .interact(r, ui.scope_id().with(("status", i)), egui::Sense::hover())
                .on_hover_text(tip);
            x += w + 18.0;
        }
        if let Some((g, c)) = right_g {
            let w = g.size().x;
            let r = Rect::from_min_max(
                pos2(inner.max.x - right_w, rect.min.y),
                pos2(inner.max.x, rect.max.y),
            );
            clip.with_clip_rect(r).galley(
                pos2(inner.max.x - w.min(right_w), y - g.size().y / 2.0),
                g,
                c,
            );
        }
    }

    /// The debug overlay in the bottom-left corner of `area`: frame rate, what woke this frame and
    /// when the next animation frame is due. Draws nothing unless toggled on.
    pub fn overlay(&self, ui: &egui::Ui, area: Rect, fps: usize, fx: &FrameCtx) {
        if !self.debug {
            return;
        }
        let woke = fx.clock.woke_by().map_or("input", |c| c.label());
        let next = match fx.clock.pending() {
            Some((at, class)) => format!(
                "{} in {} ms",
                class.label(),
                at.saturating_duration_since(fx.clock.now()).as_millis()
            ),
            None => "idle".to_owned(),
        };
        let text = format!("{} fps · woke by {woke} · next {next}", fps);
        let painter = ui.painter_at(area);
        let g = painter.layout_no_wrap(text, theme::caption(), theme::TEXT);
        let r = Rect::from_min_size(
            pos2(area.min.x + 6.0, area.max.y - g.size().y - 12.0),
            g.size() + vec2(12.0, 6.0),
        );
        painter.rect_filled(r, CornerRadius::same(4), Color32::from_black_alpha(200));
        painter.galley(r.min + vec2(6.0, 3.0), g, theme::TEXT);
    }
}
