//! Status bar: the connection on the left (throughput, frame rate and memory in its tooltip) and
//! Claude's vitals on the right: session time and prompts, files changed, failed tool calls and a
//! one-minute activity sparkline. Nothing here repeats the state pill (no state, no cost). Also
//! the Ctrl+Shift+D frame-budget debug overlay.
//!
//! The sparkline is fed by [`StatusBar::observe`] once per frame. It asks for a once-a-second
//! tick only while events are arriving (until [`LIVE_MS`] after the last one, when its newest bar
//! loses the accent), so a quiet bar costs no frames at all: it holds still until the next event
//! or input brings a frame, which rolls it up to the current second.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, CornerRadius, CursorIcon, FontId, Galley, Rect, Sense, Stroke, pos2, vec2};
use glassbox_core::event::{Level, SessionKey};
use glassbox_core::model::{FileState, Model, Session};
use glassbox_core::normalize::truncate_chars;

use crate::actions::UiAction;
use crate::app::human_count;
use crate::motion::{AnimClock, Class, FrameCtx};
use crate::settings_ui::SettingsSection;
use crate::theme;

/// Seconds the activity sparkline covers (one bucket per wall-clock second).
const RING_SECS: usize = 60;
/// Narrower bars show only the connection item.
const MIN_VITALS_W: f32 = 420.0;
/// Space between items.
const ITEM_GAP: f32 = 16.0;
/// Minimum space between the connection item and the vitals.
const SIDE_GAP: f32 = 24.0;
/// Size of the activity sparkline.
const SPARK_W: f32 = 48.0;
const SPARK_H: f32 = 10.0;
/// The newest sparkline bar is accent-coloured while events arrived this recently.
const LIVE_MS: u64 = 2000;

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
    /// The event rate and its sparkline show too (`[appearance] extra_numbers`).
    pub extra: bool,
}

/// Events per wall-clock second over the last minute, as a ring of buckets.
#[derive(Debug)]
struct ActivityRing {
    buckets: [u16; RING_SECS],
    /// Index of the newest bucket.
    head: usize,
    /// Wall-clock second (Unix seconds) of the newest bucket.
    head_sec: u64,
    /// When events last arrived (Unix ms).
    last_event_ms: Option<u64>,
}

impl Default for ActivityRing {
    fn default() -> Self {
        ActivityRing {
            buckets: [0; RING_SECS],
            head: 0,
            head_sec: 0,
            last_event_ms: None,
        }
    }
}

impl ActivityRing {
    /// Moves the newest bucket up to `now_ms`, emptying the seconds that passed.
    fn roll(&mut self, now_ms: u64) {
        let sec = now_ms / 1000;
        if sec <= self.head_sec {
            return;
        }
        let steps = (sec - self.head_sec).min(RING_SECS as u64);
        for _ in 0..steps {
            self.head = (self.head + 1) % RING_SECS;
            self.buckets[self.head] = 0;
        }
        self.head_sec = sec;
    }

    /// Counts `n` events arriving at `now_ms`.
    fn add(&mut self, now_ms: u64, n: usize) {
        self.roll(now_ms);
        if n > 0 {
            let n = u16::try_from(n).unwrap_or(u16::MAX);
            self.buckets[self.head] = self.buckets[self.head].saturating_add(n);
            self.last_event_ms = Some(now_ms);
        }
    }

    /// When the newest events stop counting as live (Unix ms): [`LIVE_MS`] after the last one.
    fn live_until(&self) -> Option<u64> {
        self.last_event_ms.map(|t| t.saturating_add(LIVE_MS))
    }

    /// No events in the last minute.
    fn is_empty(&self) -> bool {
        self.buckets.iter().all(|&b| b == 0)
    }

    /// Bucket counts, oldest first.
    fn values(&self) -> [u16; RING_SECS] {
        std::array::from_fn(|i| self.buckets[(self.head + 1 + i) % RING_SECS])
    }
}

/// Bar heights (0..=1) for `values` on a square-root scale, so a lone event still shows next to a
/// burst of hundreds.
fn sqrt_heights(values: &[u16]) -> Vec<f32> {
    let max = values.iter().copied().max().unwrap_or(0);
    if max == 0 {
        return vec![0.0; values.len()];
    }
    let top = f32::from(max).sqrt();
    values.iter().map(|&v| f32::from(v).sqrt() / top).collect()
}

/// What the vitals show, derived from the model when it changes.
#[derive(Debug, Default, Clone, PartialEq)]
struct Vitals {
    /// Start of the shown session (Unix ms).
    started_ms: Option<u64>,
    /// Its last activity, once it ended.
    ended_ms: Option<u64>,
    /// Prompts sent in it.
    prompts: usize,
    /// Files the shown session changed and their lines added and removed.
    files: usize,
    added: u32,
    removed: u32,
    /// Failed tool calls in the shown session, and the newest one still retained.
    failed: u32,
    newest_failed: Option<String>,
}

impl Vitals {
    /// The vitals of the filtered session (else the most recently active one). Files count only
    /// the ones that session's tool calls changed.
    fn of(model: &Model, filter: Option<&SessionKey>) -> Vitals {
        let mut v = Vitals::default();
        let Some(s) = shown_session(model, filter) else {
            return v;
        };
        v.started_ms = Some(s.started_ms);
        v.ended_ms = s.ended.then_some(s.last_ms);
        v.prompts = model
            .turns()
            .iter()
            .filter(|t| t.session == s.key && !t.implicit)
            .count();
        v.failed = s.error_count;
        v.newest_failed = model
            .tool_calls()
            .iter()
            .rev()
            .find(|t| t.session == s.key && t.ok == Some(false))
            .map(|t| t.id.clone());
        for f in changed_files(model, &s.key) {
            v.files += 1;
            v.added = v.added.saturating_add(f.total_added);
            v.removed = v.removed.saturating_add(f.total_removed);
        }
        v
    }
}

/// The session the vitals describe: the filtered one, else the most recently active one not
/// retired (a chat turned off no longer counts). The header's files stat counts the same one.
pub fn shown_session<'m>(model: &'m Model, filter: Option<&SessionKey>) -> Option<&'m Session> {
    match filter {
        Some(k) => model.sessions().get(k),
        None => model.active_session(),
    }
}

/// The files whose lines the tool calls of `session` changed (a file only shown or read, or
/// changed and changed back, does not count). The status bar and the header count files this
/// way.
pub fn changed_files<'m>(
    model: &'m Model,
    session: &SessionKey,
) -> impl Iterator<Item = &'m FileState> {
    let keys: HashSet<&str> = model
        .tool_calls()
        .iter()
        .filter(|t| t.diffstat.is_some() && t.session == *session)
        .filter_map(|t| t.target_key.as_deref())
        .collect();
    keys.into_iter()
        .filter_map(|key| model.files().get(key))
        .filter(|f| f.total_added > 0 || f.total_removed > 0)
}

/// One item on the right of the bar, in priority order.
enum Item {
    /// Session time and prompts.
    Session(Arc<Galley>),
    /// Files changed: the count, then `+added −removed`.
    Files {
        label: Arc<Galley>,
        plus: Arc<Galley>,
        minus: Arc<Galley>,
    },
    /// Failed tool calls.
    Failed(Arc<Galley>),
    /// The activity sparkline.
    Activity,
    /// No events for a minute or more.
    Idle(Arc<Galley>),
}

impl Item {
    fn width(&self) -> f32 {
        match self {
            Item::Session(g) | Item::Failed(g) | Item::Idle(g) => g.size().x,
            Item::Files { label, plus, minus } => {
                label.size().x + 6.0 + plus.size().x + 4.0 + minus.size().x
            }
            Item::Activity => SPARK_W,
        }
    }
}

/// How many of the right-hand items (a prefix of `widths`, in priority order) fit a bar `width`
/// wide next to a connection item `left_w` wide. Lower-priority items drop first; under
/// [`MIN_VITALS_W`] none show.
fn items_for(width: f32, left_w: f32, widths: &[f32]) -> usize {
    if width < MIN_VITALS_W {
        return 0;
    }
    let mut room = width - 2.0 * (theme::GAP + 2.0) - left_w - SIDE_GAP;
    let mut n = 0;
    for w in widths {
        let need = w + if n > 0 { ITEM_GAP } else { 0.0 };
        if need > room {
            break;
        }
        room -= need;
        n += 1;
    }
    n
}

/// Elapsed time for the session item: `45s`, `42m`, `3h 05m`.
fn fmt_elapsed(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        _ => format!("{}h {:02}m", s / 3600, s / 60 % 60),
    }
}

/// Quiet time for the idle item: `1m`, `3h 05m`.
fn fmt_idle(ms: u64) -> String {
    let m = (ms / 60_000).max(1);
    if m < 60 {
        format!("{m}m")
    } else {
        format!("{}h {:02}m", m / 60, m % 60)
    }
}

/// `color`, or faint for a zero count (a `−0` is not news).
fn quiet_if_zero(n: u32, color: Color32) -> Color32 {
    if n == 0 { *theme::FAINT } else { color }
}

/// `n` and the noun, singular or plural.
fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A one-line layout job from `(text, font, colour)` parts.
fn line(parts: &[(&str, FontId, Color32)]) -> LayoutJob {
    let mut job = LayoutJob::default();
    for (text, font, color) in parts {
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: *color,
                valign: egui::Align::Center,
                ..TextFormat::default()
            },
        );
    }
    job
}

/// The status bar.
#[derive(Debug, Default)]
pub struct StatusBar {
    /// The frame-budget debug overlay is shown (Ctrl+Shift+D).
    debug: bool,
    /// Events per second over the last minute.
    ring: ActivityRing,
    /// Sequence number of the newest event already counted.
    last_seq: Option<u64>,
    /// The vitals, and the model state (newest seq, event count, retired sessions' revision,
    /// filter) they were derived from.
    vitals: Vitals,
    vitals_of: Option<(u64, usize, u64, Option<SessionKey>)>,
    /// Wall clock (Unix ms) and frame rate as of the last [`StatusBar::observe`].
    now_ms: u64,
    fps: Option<usize>,
}

impl StatusBar {
    /// Shows or hides the debug overlay.
    pub fn toggle_debug(&mut self) {
        self.debug = !self.debug;
    }

    /// Takes in this frame's state: counts the events that arrived since the last frame into the
    /// sparkline, refreshes the vitals when the model or the session filter changed, and asks for
    /// a tick on the next whole second while events are arriving (the last frame lands
    /// [`LIVE_MS`] after the last event, to drop the newest bar's accent). Call once per frame
    /// with the live model (not a replay) before [`StatusBar::ui`].
    pub fn observe(
        &mut self,
        model: &Model,
        filter: Option<&SessionKey>,
        fps: usize,
        now_ms: u64,
        clock: &mut AnimClock,
    ) {
        self.now_ms = now_ms;
        self.fps = Some(fps);
        let events = model.events();
        let newest = events.back().map(|e| e.seq);
        let arrived = match (self.last_seq, newest) {
            (_, None) => 0,
            (None, Some(_)) => events.len(),
            // The model was cleared and refilled: count what is newer than its first event.
            (Some(seen), Some(n)) if n < seen => events.len(),
            (Some(seen), Some(_)) => events.iter().rev().take_while(|e| e.seq > seen).count(),
        };
        self.last_seq = newest;
        self.ring.add(now_ms, arrived);
        // Not for the whole minute the ring holds events: a frame a second after activity ended
        // is what an idle window must not cost.
        if let Some(quiet_at) = self.ring.live_until()
            && now_ms < quiet_at
        {
            clock.want_in(Duration::ZERO, Class::Ticker);
            let left = Duration::from_millis(quiet_at - now_ms);
            clock.want_in(left, Class::Afterglow);
        }
        let last = newest.unwrap_or(0);
        let retired = model.retired_rev();
        let fresh = self.vitals_of.as_ref().is_some_and(|(seq, len, rev, f)| {
            *seq == last && *len == events.len() && *rev == retired && f.as_ref() == filter
        });
        if !fresh {
            self.vitals = Vitals::of(model, filter);
            self.vitals_of = Some((last, events.len(), retired, filter.cloned()));
        }
    }

    /// Draws the bar into `rect`. Returns what a click asked for (opening Diagnostics, jumping to
    /// the newest failed tool call).
    #[must_use = "a click on the bar asks the app for an action"]
    pub fn ui(&self, ui: &mut egui::Ui, rect: Rect, cx: &StatusCx) -> Option<UiAction> {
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
            return None;
        }
        let y = rect.center().y;
        let mut action = None;

        // Left: the connection.
        let (text, color) = match cx.ipc_error {
            Some(_) => (
                format!("{}  Not connected \u{b7} Diagnostics", theme::icon::WARNING),
                *theme::ERR,
            ),
            None => (
                format!("{}  Listening", theme::icon::PLUGS_CONNECTED),
                *theme::DIM,
            ),
        };
        let mut job = line(&[(&text, theme::caption(), color)]);
        job.wrap = TextWrapping::truncate_at_width(inner.width());
        let left = painter.layout_job(job);
        let left_rect = Rect::from_min_size(
            pos2(inner.min.x, rect.min.y),
            vec2(left.size().x, rect.height()),
        );
        let left_w = left.size().x;
        painter.galley(pos2(inner.min.x, y - left.size().y / 2.0), left, color);
        let sense = if cx.ipc_error.is_some() {
            Sense::click()
        } else {
            Sense::hover()
        };
        let resp = ui.interact(left_rect, ui.scope_id().with("status_conn"), sense);
        if cx.ipc_error.is_some() {
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Not connected: Diagnostics")
            });
        }
        // The tooltip text is only built while it shows.
        let resp = resp.on_hover_ui(|ui| {
            ui.label(self.connection_tip(cx));
        });
        if resp.clicked() {
            action = Some(UiAction::OpenSettingsAt(SettingsSection::Diagnostics));
        }
        if cx.ipc_error.is_some() {
            let _ = resp.on_hover_cursor(CursorIcon::PointingHand);
        }

        // Right: the vitals, lowest priority dropped first.
        let items = self.items(&painter, cx.extra);
        let widths: Vec<f32> = items.iter().map(Item::width).collect();
        let n = items_for(rect.width(), left_w, &widths);
        let total: f32 = widths[..n].iter().sum::<f32>() + ITEM_GAP * n.saturating_sub(1) as f32;
        let mut x = inner.max.x - total;
        for (i, item) in items.into_iter().take(n).enumerate() {
            let w = widths[i];
            let r = Rect::from_min_size(pos2(x, rect.min.y), vec2(w, rect.height()));
            let id = ui.scope_id().with(("status_item", i));
            match item {
                Item::Session(g) => {
                    painter.galley(pos2(x, y - g.size().y / 2.0), g, *theme::DIM);
                    let _ = ui
                        .interact(r, id, Sense::hover())
                        .on_hover_text("Time since the session started \u{b7} prompts sent");
                }
                Item::Files { label, plus, minus } => {
                    let mut gx = x;
                    for (g, c, gap) in [
                        (label, *theme::DIM, 6.0),
                        (plus, *theme::OK, 4.0),
                        (minus, *theme::ERR, 0.0),
                    ] {
                        let gw = g.size().x;
                        painter.galley(pos2(gx, y - g.size().y / 2.0), g, c);
                        gx += gw + gap;
                    }
                    let _ = ui
                        .interact(r, id, Sense::hover())
                        .on_hover_text("Files changed, lines added and removed");
                }
                Item::Failed(g) => {
                    let clickable = self.vitals.newest_failed.is_some();
                    let sense = if clickable {
                        Sense::click()
                    } else {
                        Sense::hover()
                    };
                    let resp = ui.interact(r, id, sense);
                    if clickable {
                        resp.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, "Failed tool calls")
                        });
                    }
                    let gy = y - g.size().y / 2.0;
                    if resp.hovered() && clickable {
                        painter.line_segment(
                            [pos2(x, gy + g.size().y), pos2(x + w, gy + g.size().y)],
                            Stroke::new(1.0, theme::tint(theme::ERR, 0.6)),
                        );
                    }
                    painter.galley(pos2(x, gy), g, *theme::ERR);
                    let tip = if clickable {
                        "Failed tool calls in this session: click to show the newest"
                    } else {
                        "Failed tool calls in this session"
                    };
                    let resp = resp.on_hover_text(tip);
                    if resp.clicked()
                        && let Some(tool) = &self.vitals.newest_failed
                    {
                        action = Some(UiAction::JumpToTool(tool.clone()));
                    }
                    if clickable {
                        let _ = resp.on_hover_cursor(CursorIcon::PointingHand);
                    }
                }
                Item::Activity => {
                    self.paint_sparkline(&painter, r);
                    let _ = ui
                        .interact(r, id, Sense::hover())
                        .on_hover_text("Events per second over the last minute");
                }
                Item::Idle(g) => {
                    painter.galley(pos2(x, y - g.size().y / 2.0), g, *theme::FAINT);
                    let _ = ui
                        .interact(r, id, Sense::hover())
                        .on_hover_text("Time since the last event");
                }
            }
            x += w + ITEM_GAP;
        }
        action
    }

    /// The right-hand items that have something to show, in priority order.
    fn items(&self, painter: &egui::Painter, extra: bool) -> Vec<Item> {
        let v = &self.vitals;
        let mut items = Vec::new();
        let caption = theme::caption();
        let num = theme::num(theme::FONT_CAPTION);
        if let Some(start) = v.started_ms {
            let elapsed = v.ended_ms.unwrap_or(self.now_ms).saturating_sub(start);
            let glyph = format!("{}  ", theme::icon::TIMER);
            let time = fmt_elapsed(elapsed);
            let prompts = if v.prompts > 0 {
                format!(" \u{b7} {}", plural(v.prompts, "prompt", "prompts"))
            } else {
                String::new()
            };
            items.push(Item::Session(painter.layout_job(line(&[
                (&glyph, caption.clone(), *theme::FAINT),
                (&time, num.clone(), *theme::DIM),
                (&prompts, caption.clone(), *theme::DIM),
            ]))));
        }
        if v.files > 0 {
            items.push(Item::Files {
                label: painter.layout_no_wrap(
                    plural(v.files, "file", "files"),
                    caption.clone(),
                    *theme::DIM,
                ),
                plus: painter.layout_no_wrap(
                    format!("+{}", v.added),
                    num.clone(),
                    quiet_if_zero(v.added, *theme::OK),
                ),
                minus: painter.layout_no_wrap(
                    format!("\u{2212}{}", v.removed),
                    num.clone(),
                    quiet_if_zero(v.removed, *theme::ERR),
                ),
            });
        }
        if v.failed > 0 {
            let n = v.failed.to_string();
            items.push(Item::Failed(painter.layout_job(line(&[
                ("\u{d7} ", caption.clone(), *theme::ERR),
                (&n, num.clone(), *theme::ERR),
                (" failed", caption.clone(), *theme::ERR),
            ]))));
        }
        if !self.ring.is_empty() {
            if extra {
                items.push(Item::Activity);
            }
        } else if let Some(last) = self.ring.last_event_ms {
            let idle = format!("idle {}", fmt_idle(self.now_ms.saturating_sub(last)));
            items.push(Item::Idle(painter.layout_no_wrap(
                idle,
                caption,
                *theme::FAINT,
            )));
        }
        items
    }

    /// The one-minute sparkline in `r` (vertically centred): faint bars on a square-root scale,
    /// the newest bar accent-coloured while events are arriving.
    fn paint_sparkline(&self, painter: &egui::Painter, r: Rect) {
        let values = self.ring.values();
        let heights = sqrt_heights(&values);
        let base = r.center().y + SPARK_H / 2.0;
        painter.line_segment(
            [pos2(r.min.x, base + 0.5), pos2(r.max.x, base + 0.5)],
            Stroke::new(1.0, theme::tint(theme::FAINT_DECOR, 0.35)),
        );
        let live = self.ring.live_until().is_some_and(|t| self.now_ms < t);
        #[allow(clippy::cast_precision_loss)]
        let step = SPARK_W / RING_SECS as f32;
        for (i, h) in heights.iter().enumerate() {
            if *h <= 0.0 {
                continue;
            }
            let color = if live && i == RING_SECS - 1 {
                theme::ACCENT
            } else {
                theme::FAINT_DECOR
            };
            #[allow(clippy::cast_precision_loss)]
            let x = r.min.x + i as f32 * step;
            let bar = Rect::from_min_max(
                pos2(x, base - (h * SPARK_H).max(1.0)),
                pos2(x + step.max(1.0), base),
            );
            painter.rect_filled(bar, CornerRadius::ZERO, color);
        }
    }

    /// Tooltip of the connection item.
    fn connection_tip(&self, cx: &StatusCx) -> String {
        let mut lines = Vec::new();
        if let Some(e) = cx.ipc_error {
            lines.push(format!(
                "The local IPC endpoint could not be opened: {}",
                truncate_chars(e, 120)
            ));
            lines.push("Click to open Diagnostics.".to_owned());
        } else {
            let mut vitals = Vec::new();
            if let Some(n) = cx.received {
                vitals.push(format!("{} events", human_count(n)));
            }
            vitals.push(format!("{} ev/s", cx.ev_per_s));
            if let Some(fps) = self.fps {
                vitals.push(format!("{fps} fps"));
            }
            if let Some(ram) = cx.ram {
                #[allow(clippy::cast_precision_loss)]
                let mb = ram as f64 / (1024.0 * 1024.0);
                vitals.push(format!("{mb:.0} MB (GlassBox)"));
            }
            lines.push("Listening for your agents on this computer".to_owned());
            if cx.extra {
                lines.push(vitals.join(" \u{b7} "));
            }
        }
        if let Some((port, accepted)) = cx.usage {
            lines.push(format!("Usage receiver :{port} \u{b7} {accepted} records"));
        }
        if let Some(port) = cx.preview_port {
            lines.push(format!("Preview server :{port}"));
        }
        if let Some((text, _)) = cx.notice {
            lines.push(format!("Last notice: {}", truncate_chars(text, 120)));
        }
        lines.join("\n")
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
        let g = painter.layout_no_wrap(text, theme::caption(), *theme::TEXT);
        let r = Rect::from_min_size(
            pos2(area.min.x + 6.0, area.max.y - g.size().y - 12.0),
            g.size() + vec2(12.0, 6.0),
        );
        painter.rect_filled(
            r,
            CornerRadius::same(4),
            theme::with_opacity(theme::BG, 0.85),
        );
        painter.galley(r.min + vec2(6.0, 3.0), g, *theme::TEXT);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use glassbox_core::event::{Event, EventKind, Origin};
    use serde_json::json;
    use std::time::Instant;

    /// Wall clock of the tests: 250 ms into a second.
    const T0: u64 = 1_700_000_000_250;

    fn ev(ts: u64, kind: EventKind) -> Event {
        Event::new(ts, Origin::ClaudeCode, SessionKey::new("s"), kind)
    }

    /// A session that started at `start_ms`, with two prompts, a new two-line file and two failed
    /// tool calls.
    pub(crate) fn busy_model(start_ms: u64) -> Model {
        let mut m = Model::default();
        let t = |s: u64| start_ms + s * 1000;
        m.push(ev(
            t(0),
            EventKind::SessionStart {
                cwd: Some("/w".into()),
                label: "Claude Code".into(),
                transcript_path: None,
                provider: None,
                backend: None,
            },
        ));
        m.push(ev(
            t(1),
            EventKind::UserPrompt {
                text: "add a parser".into(),
            },
        ));
        m.push(ev(
            t(2),
            EventKind::ToolStart {
                id: "w1".into(),
                tool: "Write".into(),
                summary: "src/a.rs".into(),
                input: json!({"file_path": "/w/src/a.rs", "content": "one\ntwo\n"}),
            },
        ));
        m.push(ev(
            t(2),
            EventKind::FileWrite {
                path: "/w/src/a.rs".into(),
                content: "one\ntwo\n".into(),
                language: "rust".into(),
                preview_root: None,
            },
        ));
        m.push(ev(
            t(3),
            EventKind::ToolEnd {
                id: "w1".into(),
                tool: "Write".into(),
                ok: true,
                output_preview: String::new(),
                duration_ms: Some(5),
                detail: None,
            },
        ));
        for (i, id) in ["b1", "b2"].into_iter().enumerate() {
            m.push(ev(
                t(4 + i as u64),
                EventKind::ToolStart {
                    id: id.into(),
                    tool: "Bash".into(),
                    summary: "cargo test".into(),
                    input: json!({"command": "cargo test"}),
                },
            ));
            m.push(ev(
                t(5 + i as u64),
                EventKind::ToolEnd {
                    id: id.into(),
                    tool: "Bash".into(),
                    ok: false,
                    output_preview: "error[E0308]".into(),
                    duration_ms: Some(900),
                    detail: None,
                },
            ));
        }
        m.push(ev(
            t(60),
            EventKind::UserPrompt {
                text: "fix the tests".into(),
            },
        ));
        m
    }

    #[test]
    fn items_drop_lowest_priority_first() {
        let widths = [150.0, 120.0, 100.0, SPARK_W];
        let left = 70.0;
        assert_eq!(items_for(1600.0, left, &widths), 4);
        assert_eq!(
            items_for(419.0, left, &widths),
            0,
            "under 420 only the left item"
        );
        // Just enough room for the first three: the sparkline dropped first, then the failures.
        let pad = 2.0 * (theme::GAP + 2.0) + left + SIDE_GAP;
        let three = pad + 150.0 + 120.0 + 100.0 + 2.0 * ITEM_GAP;
        assert_eq!(items_for(three, left, &widths), 3);
        assert_eq!(items_for(three - 1.0, left, &widths), 2);
        assert_eq!(items_for(MIN_VITALS_W, 200.0, &widths), 1);
        assert_eq!(items_for(MIN_VITALS_W, 300.0, &widths), 0);
    }

    #[test]
    fn ring_rolls_by_the_second() {
        let mut r = ActivityRing::default();
        assert!(r.is_empty());
        r.add(T0, 4);
        r.add(T0 + 500, 5);
        assert_eq!(r.values()[RING_SECS - 1], 9, "same second, same bucket");
        r.add(T0 + 1000, 1);
        let v = r.values();
        assert_eq!((v[RING_SECS - 2], v[RING_SECS - 1]), (9, 1));
        r.add(T0 + 59_000, 0);
        assert_eq!(r.values()[0], 9, "the window is the last 60 seconds");
        r.add(T0 + 60_000, 0);
        assert_eq!(r.values()[0], 1, "the 9 rolled out, the 1 is the oldest");
        r.add(T0 + 61_000, 0);
        assert!(
            r.is_empty(),
            "a minute after the last event every bucket is empty"
        );
        r.add(T0 + 3_600_000, 2);
        assert_eq!(r.values().iter().map(|&b| u32::from(b)).sum::<u32>(), 2);
    }

    #[test]
    fn sparkline_uses_a_square_root_scale() {
        let h = sqrt_heights(&[0, 1, 4, 100]);
        assert_eq!(h[0], 0.0);
        assert!((h[1] - 0.1).abs() < 1e-6, "1 of 100 shows at a tenth");
        assert!((h[2] - 0.2).abs() < 1e-6);
        assert!((h[3] - 1.0).abs() < 1e-6);
        assert!(sqrt_heights(&[0, 0]).iter().all(|&x| x == 0.0));
    }

    #[test]
    fn ticks_only_while_events_arrive() {
        let now = Instant::now();
        let model = busy_model(T0);
        let mut bar = StatusBar::default();
        // Nothing arrived yet: an empty model needs no tick.
        let mut clock = AnimClock::new(now, T0);
        bar.observe(&Model::default(), None, 60, T0, &mut clock);
        assert_eq!(clock.pending(), None, "an empty ring wants no frames");
        // Events arrive: one tick a second.
        let at = T0 + 61_000;
        let mut clock = AnimClock::new(now, at);
        bar.observe(&model, None, 60, at, &mut clock);
        assert_eq!(
            clock.pending(),
            Some((now + Duration::from_millis(750), Class::Ticker))
        );
        // The last tick before the accent goes: the frame that drops it, LIVE_MS after the event.
        let late = at + LIVE_MS - 250;
        let mut clock = AnimClock::new(now, late);
        bar.observe(&model, None, 60, late, &mut clock);
        assert_eq!(
            clock.pending(),
            Some((now + Duration::from_millis(250), Class::Afterglow))
        );
        // Quiet: the ring still holds the events, but the bar holds still and wants no frames.
        let quiet = at + LIVE_MS;
        let mut clock = AnimClock::new(now, quiet);
        bar.observe(&model, None, 60, quiet, &mut clock);
        assert_eq!(clock.pending(), None, "no frames once events stopped");
        assert!(!bar.ring.is_empty(), "the sparkline still shows them");
        // The next frame (input, say) rolls it on; a minute later it is empty.
        let later = at + 61_000;
        let mut clock = AnimClock::new(now, later);
        bar.observe(&model, None, 60, later, &mut clock);
        assert_eq!(clock.pending(), None, "idle after a minute");
        assert!(bar.ring.is_empty());
        assert_eq!(bar.ring.last_event_ms, Some(at));
    }

    #[test]
    fn vitals_come_from_the_session() {
        let model = busy_model(T0);
        let v = Vitals::of(&model, None);
        assert_eq!(v.started_ms, Some(T0));
        assert_eq!(v.prompts, 2);
        assert_eq!((v.files, v.added, v.removed), (1, 2, 0));
        assert_eq!(v.failed, 2);
        assert_eq!(v.newest_failed.as_deref(), Some("b2"));
        let filtered = Vitals::of(&model, Some(&SessionKey::new("s")));
        assert_eq!(filtered, v);
        let other = Vitals::of(&model, Some(&SessionKey::new("nope")));
        assert_eq!(other, Vitals::default());
    }

    #[test]
    fn new_events_are_counted_once() {
        let now = Instant::now();
        let mut model = busy_model(T0);
        let total = model.events().len();
        let mut bar = StatusBar::default();
        let mut clock = AnimClock::new(now, T0);
        bar.observe(&model, None, 60, T0, &mut clock);
        bar.observe(&model, None, 60, T0, &mut clock);
        assert_eq!(usize::from(bar.ring.values()[RING_SECS - 1]), total);
        model.push(ev(
            T0,
            EventKind::UserPrompt {
                text: "again".into(),
            },
        ));
        bar.observe(&model, None, 60, T0, &mut clock);
        assert_eq!(usize::from(bar.ring.values()[RING_SECS - 1]), total + 1);
        assert_eq!(bar.vitals.prompts, 3, "vitals follow the model");
    }

    #[test]
    fn formats() {
        assert_eq!(fmt_elapsed(45_000), "45s");
        assert_eq!(fmt_elapsed(42 * 60_000 + 5), "42m");
        assert_eq!(fmt_elapsed(3 * 3_600_000 + 5 * 60_000), "3h 05m");
        assert_eq!(fmt_idle(10_000), "1m");
        assert_eq!(fmt_idle(4 * 60_000), "4m");
        assert_eq!(fmt_idle(125 * 60_000), "2h 05m");
        assert_eq!(plural(1, "file", "files"), "1 file");
        assert_eq!(plural(3, "file", "files"), "3 files");
    }
}
