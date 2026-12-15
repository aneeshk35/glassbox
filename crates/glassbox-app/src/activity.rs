//! Activity panel: newest-first feed of tool calls (grouped under subagents), prompts, assistant
//! text, MCP messages and status lines.
//!
//! Success is quiet (a faint check, a mono duration and a hairline duration bar); failures are
//! loud (a red rail, a red wash and the line that explains them). A doom loop pins a banner above
//! the feed, Claude's plan sits below it, and `E` / `Shift+E` walk the failed rows.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, CornerRadius, FontId, Galley, Rect, Sense, Stroke, Vec2, pos2, vec2};
use glassbox_core::event::{EventKind, Level, SessionKey};
use glassbox_core::loopwatch::{self, LoopAlert, LoopKind, ProblemIndex, Thresholds};
use glassbox_core::model::{Model, RunKind, Speaker, TerminalEntry, ToolCall};
use glassbox_core::normalize::truncate_chars;
use serde_json::Value;

use crate::actions::UiAction;
use crate::motion::{self, Class, FrameCtx};
use crate::settings::Density;
use crate::theme;

/// Most rows rendered.
pub const MAX_ROWS: usize = 300;
/// Lines shown for collapsed transcript entries.
const COLLAPSED_LINES: usize = 3;
/// Running tools older than this stop spinning (their end was probably lost).
pub const SPIN_LIMIT_MS: u64 = 10 * 60_000;
/// Largest pretty-printed input shown in the details window.
pub const MAX_DETAIL_BYTES: usize = 64 * 1024;
/// A running call turns amber with a "long-running" caption after this long.
pub const LONG_RUNNING_MS: u64 = 60_000;
/// Durations shorter than this are not shown (they are noise).
const MIN_SHOWN_DURATION_MS: u64 = 5;
/// Height of a failed row's error line.
const ERR_LINE_H: f32 = 16.0;
/// Widest a row's content gets, so status icons stay near their labels on ultrawide windows.
const MAX_ROW_W: f32 = 900.0;
/// Width of the duration column (right-aligned, so the bars left of it line up).
const DUR_W: f32 = 50.0;
/// Width of the duration bar column.
const BAR_W: f32 = 48.0;
/// Width of the compact relative-time column.
const TIME_W: f32 = 50.0;
/// Banner height, and its one-line form in short panels.
const BANNER_H: f32 = 36.0;
const BANNER_LINE_H: f32 = 22.0;
/// Below this panel height the loop banner shrinks to one line.
const BANNER_LINE_BELOW: f32 = 160.0;
/// The density toggle shows only in title bars at least this wide.
const TOGGLE_MIN_BAR_W: f32 = 56.0;
/// Width of the density toggle (two segments).
const TOGGLE_W: f32 = 48.0;
/// Feed height the pinned plan list leaves free (about four rows).
const FEED_KEEP_H: f32 = 4.0 * theme::ROW_COMFORT;
/// Space kept right of the rows for the scrollbar's error ticks.
const TICK_GUTTER: f32 = 6.0;
/// Height of a scrollbar error tick.
const TICK_H: f32 = 6.0;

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

/// Cache key: rows are rebuilt only when the model, the filter or the failures-only mode changes.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct RowsKey {
    last_seq: u64,
    events: usize,
    tools: usize,
    transcript: usize,
    filter: Option<SessionKey>,
    replay: Option<u64>,
    /// Key of the loop whose failures alone are shown.
    failures_only: Option<u64>,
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

/// How a failed call shows in the feed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FailInfo {
    /// A real failure (red rail and error line), not an interrupted command or the expected
    /// non-zero exit of `grep`-like commands.
    loud: bool,
    /// The line that explains the failure.
    line: Option<String>,
    /// Nothing can change it any more (the shell output arrived, or the call has none).
    settled: bool,
}

/// How a failed call shows: [`loopwatch::first_error_line`] of its shell output (from the
/// terminal entry with the same id), else of its output preview, else the preview's first
/// non-empty line.
fn failure_info(t: &ToolCall, term: Option<&TerminalEntry>) -> FailInfo {
    let preview = t.output_preview.as_str();
    let line = term
        .and_then(|e| loopwatch::first_error_line(&e.stdout, &e.stderr))
        .or_else(|| loopwatch::first_error_line(preview, ""))
        .or_else(|| preview.lines().map(str::trim).find(|l| !l.is_empty()))
        .map(|l| truncate_chars(l, 200));
    let command = term
        .map(|e| e.command.as_str())
        .filter(|c| !c.trim().is_empty())
        .or_else(|| t.input.get("command").and_then(Value::as_str));
    let exit = term.and_then(|e| e.exit_code);
    let quiet = term.is_some_and(|e| e.interrupted)
        || command.is_some_and(|c| loopwatch::expected_nonzero(c, exit));
    FailInfo {
        loud: !quiet,
        line,
        settled: term.is_some_and(|e| e.ended_ms.is_some()) || command.is_none(),
    }
}

/// Whether a call was started with `run_in_background: true` (a shell left running on purpose).
pub fn in_background(t: &ToolCall) -> bool {
    t.input.get("run_in_background").and_then(Value::as_bool) == Some(true)
}

/// Whether a failed call belongs to a loop: it failed within the loop's span and (for repeat and
/// alternate loops) runs the looping command.
fn in_loop(t: &ToolCall, term: Option<&TerminalEntry>, alert: &LoopAlert) -> bool {
    let at = t.ended_ms.unwrap_or(t.started_ms);
    if at < alert.first_ms || at > alert.last_ms {
        return false;
    }
    if alert.kind == LoopKind::Revert {
        return true;
    }
    let label = term
        .map(|e| e.command.as_str())
        .filter(|c| !c.trim().is_empty())
        .or_else(|| t.input.get("command").and_then(Value::as_str))
        .map_or_else(
            || {
                if t.summary.is_empty() {
                    t.tool.clone()
                } else {
                    format!("{} {}", t.tool, t.summary)
                }
            },
            loopwatch::normalize_command,
        );
    alert
        .label
        .split(" / ")
        .any(|l| !l.is_empty() && label.starts_with(l))
}

/// A finished call's duration.
fn call_duration(t: &ToolCall) -> Option<u64> {
    t.ok?;
    t.duration_ms
        .or_else(|| t.ended_ms.map(|e| e.saturating_sub(t.started_ms)))
}

/// Median durations per tool, cached by (model `last_seq`, filter).
#[derive(Default)]
struct ToolStats {
    key: Option<(u64, Option<SessionKey>)>,
    medians: HashMap<String, u64>,
}

impl ToolStats {
    /// Recomputes the medians if the model or the filter changed; returns whether it did.
    fn update(&mut self, model: &Model, filter: Option<&SessionKey>) -> bool {
        let key = (model.last_seq(), filter.cloned());
        if self.key.as_ref() == Some(&key) {
            return false;
        }
        self.key = Some(key);
        let mut by_tool: HashMap<&str, Vec<u64>> = HashMap::new();
        for t in model
            .tool_calls()
            .iter()
            .filter(|t| filter.is_none_or(|f| *f == t.session))
        {
            if let Some(d) = call_duration(t) {
                by_tool.entry(t.tool.as_str()).or_default().push(d);
            }
        }
        self.medians = by_tool
            .into_iter()
            .map(|(tool, mut v)| {
                v.sort_unstable();
                (tool.to_owned(), v[v.len() / 2])
            })
            .collect();
        true
    }

    /// The session median duration of `tool`'s finished calls.
    fn median(&self, tool: &str) -> Option<u64> {
        self.medians.get(tool).copied()
    }
}

/// Length of a duration bar: log-scaled from 10 ms (2px) to 60 s (48px), clamped to that range.
pub fn duration_bar_px(ms: u64) -> f32 {
    const MIN_MS: f64 = 10.0;
    const MAX_MS: f64 = 60_000.0;
    #[allow(clippy::cast_precision_loss)]
    let ms = (ms as f64).clamp(MIN_MS, MAX_MS);
    let t = (ms.ln() - MIN_MS.ln()) / (MAX_MS.ln() - MIN_MS.ln());
    #[allow(clippy::cast_possible_truncation)]
    let px = (2.0 + t * f64::from(BAR_W - 2.0)) as f32;
    px
}

/// Whether a call was unusually slow: at least a second, and at least 3× its tool's median.
pub fn is_slow(dur_ms: u64, median_ms: u64) -> bool {
    dur_ms >= 1000 && dur_ms >= median_ms.saturating_mul(3)
}

/// Which optional parts a row shows at its width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Columns {
    /// Relative time from the turn start (compact rows only).
    pub time: bool,
    /// The duration bar.
    pub bar: bool,
    /// The duration (or the running timer).
    pub duration: bool,
    /// The diffstat's proportion squares (its numbers show at any width).
    pub diff_squares: bool,
}

/// The columns a row of `width` points has room for: under 600 the time goes, under 420 the bar,
/// under 300 everything but the icon, the summary and the status.
pub fn columns_for(width: f32) -> Columns {
    Columns {
        time: width >= 600.0,
        bar: width >= 420.0,
        duration: width >= 300.0,
        diff_squares: width >= 280.0,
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

/// Formats a duration tightly, for tooltips and captions ("850ms", "1.8s", "3m05s").
pub fn compact_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        #[allow(clippy::cast_precision_loss)]
        let s = ms as f64 / 1000.0;
        format!("{s:.1}s")
    } else if ms < 3_600_000 {
        format!("{}m{:02}s", ms / 60_000, (ms / 1000) % 60)
    } else {
        format!("{}h{:02}m", ms / 3_600_000, (ms / 60_000) % 60)
    }
}

/// A running timer, `mm:ss` (minutes keep counting past 59).
pub fn clock_mmss(ms: u64) -> String {
    format!("{:02}:{:02}", ms / 60_000, (ms / 1000) % 60)
}

/// Time since the turn started, e.g. `+12.4s`.
fn relative_time(ms: u64) -> String {
    format!("+{}", compact_duration(ms))
}

/// Local time of day of a Unix timestamp in ms, e.g. `14:03:27.120`; in UTC, so marked, where the
/// local zone is unknown.
fn clock_time(ms: u64) -> String {
    match local_hms(ms) {
        Some((h, m, s, milli)) => format!("{h:02}:{m:02}:{s:02}.{milli:03}"),
        None => utc_time(ms),
    }
}

/// Local (hour, minute, second, millisecond) of a Unix timestamp in ms, with the daylight
/// saving rule of that date.
#[cfg(windows)]
#[allow(unsafe_code)]
fn local_hms(ms: u64) -> Option<(u16, u16, u16, u16)> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    /// Milliseconds from 1601-01-01 (the `FILETIME` epoch) to the Unix epoch.
    const EPOCH_GAP_MS: u64 = 11_644_473_600_000;
    let ticks = ms.checked_add(EPOCH_GAP_MS)?.checked_mul(10_000)?;
    let ft = FILETIME {
        dwLowDateTime: u32::try_from(ticks & 0xffff_ffff).ok()?,
        dwHighDateTime: u32::try_from(ticks >> 32).ok()?,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: both calls only read and write the stack values passed by reference; a null zone
    // means the current one.
    let ok = unsafe {
        FileTimeToSystemTime(&raw const ft, &raw mut utc) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &raw const utc, &raw mut local)
                != 0
    };
    ok.then_some((
        local.wHour,
        local.wMinute,
        local.wSecond,
        local.wMilliseconds,
    ))
}

/// Elsewhere the tooltip shows UTC.
#[cfg(not(windows))]
fn local_hms(_ms: u64) -> Option<(u16, u16, u16, u16)> {
    None
}

/// Wall-clock time of day (UTC) of a Unix timestamp in ms, e.g. `14:03:27.120 UTC`.
fn utc_time(ms: u64) -> String {
    let day_ms = ms % 86_400_000;
    format!(
        "{:02}:{:02}:{:02}.{:03} UTC",
        day_ms / 3_600_000,
        (day_ms / 60_000) % 60,
        (day_ms / 1000) % 60,
        day_ms % 1000
    )
}

/// The loop banner's message.
fn banner_text(alert: &LoopAlert, since_ms: u64, cost_usd: Option<f64>) -> String {
    let mut s = format!(
        "{} has failed {} times in a row · {}",
        alert.label,
        alert.count,
        clock_mmss(since_ms)
    );
    if let Some(c) = cost_usd {
        s.push_str(&format!(" · ~${c:.2} since first failure"));
    }
    s
}

/// The loop banner's words, in the forms narrower banners fall back to.
#[derive(Clone, Debug, PartialEq)]
struct BannerText {
    /// The whole message on one line ([`banner_text`]).
    full: String,
    /// What is looping (the first line of the two-line form).
    label: String,
    /// The second line of the two-line form, longest first: `failed 3× in a row · 01:05 ·
    /// ~$0.42`, then shorter.
    details: [String; 3],
    /// What follows a cut label in the one-line form: ` failed 3× · 01:05`.
    tail: String,
}

impl BannerText {
    fn new(alert: &LoopAlert, since_ms: u64, cost_usd: Option<f64>) -> BannerText {
        let n = alert.count;
        let t = clock_mmss(since_ms);
        let cost = cost_usd.map(|c| format!(" · ~${c:.2}")).unwrap_or_default();
        BannerText {
            full: banner_text(alert, since_ms, cost_usd),
            label: alert.label.clone(),
            details: [
                format!("failed {n}\u{d7} in a row · {t}{cost}"),
                format!("failed {n}\u{d7} · {t}{cost}"),
                format!("failed {n}\u{d7} · {t}"),
            ],
            tail: format!(" failed {n}\u{d7} · {t}"),
        }
    }
}

/// A loop the user dismissed, as it was then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Dismissal {
    /// Its latest failure when dismissed.
    last_ms: u64,
    /// Its count when dismissed.
    count: u32,
}

impl Dismissal {
    fn of(alert: &LoopAlert) -> Dismissal {
        Dismissal {
            last_ms: alert.last_ms,
            count: alert.count,
        }
    }

    /// Whether this dismissal still hides `alert`: the same run (begun by the dismissed
    /// failure) that has not grown well past what the user saw (twice the count, and at least
    /// three more). A new run of the same command shows the banner again.
    fn hides(&self, alert: &LoopAlert) -> bool {
        alert.first_ms <= self.last_ms
            && alert.count
                < self
                    .count
                    .saturating_mul(2)
                    .max(self.count.saturating_add(3))
    }
}

/// Per-row facts worked out when the rows are rebuilt.
#[derive(Clone, Debug, Default)]
struct RowMeta {
    /// Set for failed tool calls.
    fail: Option<FailInfo>,
    /// Start of the turn the row belongs to.
    turn_start: Option<u64>,
}

/// State of the activity panel.
#[derive(Default)]
pub struct ActivityView {
    key: RowsKey,
    rows: Vec<Row>,
    /// Aligned with `rows`.
    meta: Vec<RowMeta>,
    /// Failure facts by (session, call id), kept across rebuilds once settled.
    fail_cache: HashMap<(SessionKey, String), FailInfo>,
    /// Loud failed rows, top to bottom: (row index, call id).
    failed_rows: Vec<(usize, String)>,
    expanded: HashSet<(String, u64)>,
    stats: ToolStats,
    problems: ProblemIndex,
    /// Each row's top, relative to the top of the scrolled content, in the last frame.
    row_y: Vec<f32>,
    /// Scroll offset and content height in the last frame.
    scroll_y: f32,
    content_h: f32,
    /// The failed call `E` last moved to.
    cursor: Option<String>,
    /// Call to scroll into view while drawing.
    scroll_to: Option<String>,
    /// Call to flash, and when the flash started (set on its first frame).
    flash: Option<(String, Option<Instant>)>,
    /// Loops the user dismissed, by key.
    dismissed: HashMap<u64, Dismissal>,
    /// Loops dismissed elsewhere (`DismissLoop`), recorded once their alert is seen here.
    dismiss_pending: HashSet<u64>,
    /// Key of the loop whose failures alone are shown.
    failures_only: Option<u64>,
    /// The plan strip's state.
    plan: crate::plan::PlanState,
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

/// Lays out `text` on one line in `format`, cut with `…` to `max_w`.
pub(crate) fn one_line_job(
    painter: &egui::Painter,
    text: String,
    format: TextFormat,
    max_w: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text, format);
    job.wrap = TextWrapping {
        max_width: max_w.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('\u{2026}'),
    };
    painter.layout_job(job)
}

/// Lays out `text` on one line, cut with `…` to `max_w`.
pub(crate) fn one_line(
    painter: &egui::Painter,
    text: String,
    font: FontId,
    color: Color32,
    max_w: f32,
) -> Arc<Galley> {
    one_line_job(painter, text, TextFormat::simple(font, color), max_w)
}

/// `text` shortened in the middle (`src/…/main.rs`) to fit `max_w`; unchanged if it fits.
fn middle_ellipsis(painter: &egui::Painter, text: &str, font: &FontId, max_w: f32) -> String {
    let width = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
    };
    if width(text) <= max_w {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    // Keep a third of the kept characters from the start, the rest (the file name) from the end.
    let cut = |k: usize| -> String {
        let head = k / 3;
        let tail = k - head;
        let mut s: String = chars[..head].iter().collect();
        s.push('\u{2026}');
        s.extend(&chars[chars.len() - tail..]);
        s
    };
    let (mut lo, mut hi) = (0, chars.len() - 1);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if width(&cut(mid)) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    cut(lo)
}

/// Whether a summary looks like a file path.
fn is_path(s: &str) -> bool {
    !s.contains(' ') && (s.contains('/') || s.contains('\\'))
}

impl ActivityView {
    /// Clears cached rows and selections.
    pub fn reset(&mut self) {
        *self = ActivityView::default();
    }

    /// Scrolls the feed to the call `id` and flashes its row (from `JumpToTool`).
    pub fn jump_to(&mut self, id: &str) {
        if self.failures_only.is_some() && !self.failed_rows.iter().any(|(_, f)| f == id) {
            self.failures_only = None;
        }
        self.scroll_to = Some(id.to_owned());
        self.flash = Some((id.to_owned(), None));
    }

    /// Hides the loop banner of `key` (from `DismissLoop`, wherever it was dismissed) until the
    /// loop grows well past its current count or starts over.
    pub fn dismiss_loop(&mut self, key: u64) {
        if self.dismiss_pending.len() >= 64 {
            self.dismiss_pending.clear();
        }
        self.dismiss_pending.insert(key);
    }

    /// Rebuilds the rows and their facts.
    fn rebuild(&mut self, model: &Model, filter: Option<&SessionKey>, loop_of: Option<&LoopAlert>) {
        let terms: HashMap<(&SessionKey, &str), &TerminalEntry> = model
            .terminal()
            .iter()
            .map(|e| ((&e.session, e.id.as_str()), e))
            .collect();
        let term_of = |t: &ToolCall| terms.get(&(&t.session, t.id.as_str())).copied();
        let mut cache = HashMap::new();
        let mut rows = Vec::new();
        let mut meta = Vec::new();
        for row in build_rows(model, filter) {
            let mut m = RowMeta::default();
            if let Row::Tool(i) = &row
                && let Some(t) = model.tool_calls().get(*i)
            {
                let term = term_of(t);
                if t.ok == Some(false) {
                    let key = (t.session.clone(), t.id.clone());
                    let info = match self.fail_cache.remove(&key) {
                        Some(f) if f.settled => f,
                        _ => failure_info(t, term),
                    };
                    m.fail = Some(info.clone());
                    cache.insert(key, info);
                }
                if let Some(a) = loop_of
                    && !(m.fail.as_ref().is_some_and(|f| f.loud) && in_loop(t, term, a))
                {
                    continue;
                }
                m.turn_start = model
                    .turns()
                    .iter()
                    .rev()
                    .find(|u| u.session == t.session && u.prompt_ts <= t.started_ms)
                    .or_else(|| model.current_turn(&t.session))
                    .map(|u| u.prompt_ts)
                    .filter(|ts| *ts <= t.started_ms);
            } else if loop_of.is_some() {
                continue;
            }
            rows.push(row);
            meta.push(m);
        }
        self.failed_rows = rows
            .iter()
            .zip(&meta)
            .enumerate()
            .filter(|(_, (_, m))| m.fail.as_ref().is_some_and(|f| f.loud))
            .filter_map(|(k, (r, _))| match r {
                Row::Tool(i) => model.tool_calls().get(*i).map(|t| (k, t.id.clone())),
                _ => None,
            })
            .collect();
        self.fail_cache = cache;
        self.rows = rows;
        self.meta = meta;
    }

    /// The failed row `E` (forward) or `Shift+E` moves to: after (before) the last one it moved
    /// to, else the first below (last above) the top of the view; wraps around.
    fn next_failed(&self, forward: bool) -> Option<&(usize, String)> {
        let n = self.failed_rows.len();
        if n == 0 {
            return None;
        }
        let at = self
            .cursor
            .as_ref()
            .and_then(|c| self.failed_rows.iter().position(|(_, id)| id == c));
        let k = match at {
            Some(k) if forward => (k + 1) % n,
            Some(k) => (k + n - 1) % n,
            None => {
                let y = |row: usize| self.row_y.get(row).copied().unwrap_or(0.0);
                let top = self.scroll_y - 1.0;
                if forward {
                    self.failed_rows
                        .iter()
                        .position(|(r, _)| y(*r) >= top)
                        .unwrap_or(0)
                } else {
                    self.failed_rows
                        .iter()
                        .rposition(|(r, _)| y(*r) < top)
                        .unwrap_or(n - 1)
                }
            }
        };
        self.failed_rows.get(k)
    }

    /// Draws the feed into `content` and its counts into the slot's title `bar`. A visible
    /// running-tool spinner asks the frame clock for 10 fps (a still glyph with Reduce Motion),
    /// running timers and the loop banner for a tick a second.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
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
        let compact = fx.density == Density::Compact;
        self.problems.update(model, filter, &Thresholds::default());
        self.stats.update(model, filter);
        let active = if replay.is_some() {
            self.problems.active_loop()
        } else {
            self.problems.active_loop_at(now_ms)
        };
        for key in self.dismiss_pending.drain() {
            if let Some(a) = active.filter(|a| a.key == key) {
                self.dismissed.insert(key, Dismissal::of(a));
            }
        }
        let alert = active
            .filter(|a| !self.dismissed.get(&a.key).is_some_and(|d| d.hides(a)))
            .cloned();
        if self.failures_only != alert.as_ref().map(|a| a.key) {
            self.failures_only = None;
        }
        let key = RowsKey {
            last_seq: model.last_seq(),
            events: model.events().len(),
            tools: model.tool_calls().len(),
            transcript: model.transcript().len(),
            filter: filter.cloned(),
            replay,
            failures_only: self.failures_only,
        };
        if key != self.key {
            let loop_of = alert.as_ref().filter(|_| self.failures_only.is_some());
            self.rebuild(model, filter, loop_of);
            self.key = key;
        }

        // Counts and the density toggle in the title bar.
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
        let meta = match (tools, running) {
            (0, _) => String::new(),
            (_, 0) => format!("{tools} tools"),
            _ => format!("{tools} tools · {running} running"),
        };
        let meta_w = if meta.is_empty() {
            0.0
        } else {
            ui.painter()
                .layout_no_wrap(meta.clone(), theme::caption(), theme::FAINT)
                .size()
                .x
                + 10.0
        };
        if bar.width() < TOGGLE_MIN_BAR_W {
            crate::chrome::bar_meta(ui, bar, bar.max.x, &meta, theme::FAINT);
        } else if bar.width() >= meta_w + TOGGLE_W + 4.0 {
            let right_x = crate::chrome::bar_meta(ui, bar, bar.max.x, &meta, theme::FAINT);
            density_toggle(ui, bar, right_x, compact, fx.actions);
        } else {
            // A narrow bar (beside tabs): the toggle matters more than counts the header repeats.
            density_toggle(ui, bar, bar.max.x - 2.0, compact, fx.actions);
        }

        let painter = ui.painter_at(content);
        if self.rows.is_empty() && self.failures_only.is_none() {
            theme::empty_state(
                &painter,
                content,
                theme::icon::PULSE,
                "No activity yet",
                "Run `claude` in any terminal; tool calls appear here",
            );
            return;
        }

        // Pinned above the feed: the loop banner, then the plan.
        let side = theme::PAD - 4.0;
        let mut top = content.min.y + 6.0;
        if let Some(a) = &alert {
            let h = if content.height() < BANNER_LINE_BELOW {
                BANNER_LINE_H
            } else {
                BANNER_H
            };
            let r = Rect::from_min_max(
                pos2(content.min.x + side, top),
                pos2(content.max.x - side, (top + h).min(content.max.y)),
            );
            if r.height() >= 12.0 && r.width() >= 60.0 {
                // The timer runs only while Claude works live; otherwise it stops at the last
                // failure (a paused replay, or a loop that ended without a success).
                let working = replay.is_none()
                    && matches!(
                        model.global_run_state(filter, now_ms).0.kind,
                        RunKind::Working | RunKind::Quiet
                    );
                let until = if working { now_ms } else { a.last_ms };
                let since = until.saturating_sub(a.first_ms);
                let usage = model.usage_between(a.first_ms, until.max(a.last_ms), filter);
                let cost = (usage.requests > 0).then_some(usage.cost_usd);
                let text = BannerText::new(a, since, cost);
                let out = loop_banner(ui, r, &text, self.failures_only.is_some());
                if out.toggle {
                    self.failures_only = match self.failures_only {
                        Some(_) => None,
                        None => Some(a.key),
                    };
                }
                if out.dismiss {
                    self.dismissed.insert(a.key, Dismissal::of(a));
                    self.failures_only = None;
                    fx.actions.push(UiAction::DismissLoop(a.key));
                }
                if working {
                    fx.clock.want_in(std::time::Duration::ZERO, Class::Ticker);
                }
                top = r.max.y + 4.0;
            }
        }
        let plan = filter
            .and_then(|f| model.plan(f).map(|p| (f, p)))
            .or_else(|| {
                model
                    .active_session()
                    .and_then(|s| model.plan(&s.key).map(|p| (&s.key, p)))
            });
        if let Some((key, plan)) = plan {
            let r = Rect::from_min_max(
                pos2(content.min.x + side, top),
                pos2(content.max.x - side, content.max.y),
            );
            // In replay, "now" is the replayed moment, and nothing moves.
            let env = crate::plan::PlanEnv {
                now_ms: if replay.is_some() {
                    model.events().back().map_or(now_ms, |e| e.ts_ms)
                } else {
                    now_ms
                },
                live: replay.is_none()
                    && matches!(
                        model.run_state(key, now_ms).kind,
                        RunKind::Working | RunKind::Quiet
                    ),
                max_list_h: crate::plan::max_list_height(
                    content.height(),
                    content.max.y - top,
                    FEED_KEEP_H,
                ),
            };
            let h = crate::plan::plan_strip(ui, r, plan, &mut self.plan, env, fx);
            if h > 0.0 {
                top += h + 4.0;
            }
        }
        let feed = Rect::from_min_max(pos2(content.min.x, top), content.max);
        if feed.height() < 8.0 {
            return;
        }

        if let Some(forward) = nav_key(ui, content)
            && let Some((_, id)) = self.next_failed(forward)
        {
            let id = id.clone();
            self.cursor = Some(id.clone());
            self.jump_to(&id);
        }
        // The flash wash, 1 → 0 over the afterglow.
        let flash_t = match &mut self.flash {
            Some((_, start)) => {
                let started = *start.get_or_insert(fx.clock.now());
                let age = fx.clock.now().saturating_duration_since(started);
                (age < motion::AFTERGLOW)
                    .then(|| 1.0 - age.as_secs_f32() / motion::AFTERGLOW.as_secs_f32())
            }
            None => None,
        };
        if flash_t.is_none() {
            self.flash = None;
        } else {
            fx.clock
                .want_in(std::time::Duration::ZERO, Class::Afterglow);
        }
        let flash_id = self.flash.as_ref().map(|(id, _)| id.as_str());

        let time_s = if fx.reduce_motion { 0.0 } else { fx.time_s };
        let (mut spinning, mut ticking) = (false, false);
        let mut open_detail = None;
        let mut toggle_expand = None;
        let mut row_y = Vec::with_capacity(self.rows.len());
        let inner = feed.shrink2(vec2(side, 0.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.set_clip_rect(feed.shrink(1.0).intersect(ui.clip_rect()));
        let rows = &self.rows;
        let meta = &self.meta;
        let stats = &self.stats;
        let scroll_to = self.scroll_to.as_deref();
        let failures_only = self.failures_only.is_some();
        let gutter = !self.failed_rows.is_empty();
        let out = egui::ScrollArea::vertical()
            .id_salt("activity_scroll")
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = if compact { 0.0 } else { 1.0 };
                if gutter {
                    // Room for the error ticks, so they never touch a row's status glyph.
                    ui.set_max_width((ui.available_width() - TICK_GUTTER).max(1.0));
                }
                let origin = ui.min_rect().min.y;
                if failures_only && rows.is_empty() {
                    ui.label(
                        egui::RichText::new("No failures of this loop in the feed")
                            .small()
                            .color(theme::FAINT),
                    );
                }
                for (k, row) in rows.iter().enumerate() {
                    row_y.push(ui.cursor().min.y - origin);
                    match row {
                        Row::Tool(i) => {
                            let Some(t) = model.tool_calls().get(*i) else {
                                continue;
                            };
                            let m = meta.get(k);
                            let env = RowEnv {
                                now_ms,
                                time_s,
                                compact,
                                odd: k % 2 == 1,
                                fail: m.and_then(|m| m.fail.as_ref()),
                                median: stats.median(&t.tool),
                                turn_start: m.and_then(|m| m.turn_start),
                                flash: if flash_id == Some(t.id.as_str()) {
                                    flash_t.unwrap_or(0.0)
                                } else {
                                    0.0
                                },
                            };
                            let out = tool_row(ui, t, &env);
                            if scroll_to == Some(t.id.as_str()) {
                                ui.scroll_to_rect(out.rect, Some(egui::Align::Center));
                            }
                            spinning |= out.spins;
                            ticking |= out.ticks;
                            if out.clicked {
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
                            event_row(ui, &e.kind, compact);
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
                                compact,
                                theme::icon::ROBOT,
                                theme::AGENT,
                                &text,
                                theme::AGENT,
                                theme::small(),
                            );
                        }
                    }
                }
                if rows.len() >= MAX_ROWS {
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(format!("Showing the newest {MAX_ROWS} entries"))
                            .small()
                            .color(theme::FAINT),
                    );
                }
            });
        self.row_y = row_y;
        self.scroll_y = out.state.clamped_offset().y;
        self.content_h = out.content_size.y;
        self.scroll_to = None;

        // Error ticks on the scrollbar track; ticks closer than 3px merge into one mark.
        let track = out.inner_rect;
        if self.content_h > track.height() + 1.0 && track.height() > 12.0 {
            let p = ui.painter_at(feed);
            let ys = self.failed_rows.iter().map(|(row, _)| {
                let y = self.row_y.get(*row).copied().unwrap_or(0.0) / self.content_h;
                track.min.y + y.clamp(0.0, 1.0) * (track.height() - TICK_H)
            });
            for (y0, y1) in merge_ticks(ys, 3.0) {
                p.rect_filled(
                    Rect::from_min_max(pos2(track.max.x - 2.0, y0), pos2(track.max.x, y1 + TICK_H)),
                    CornerRadius::ZERO,
                    theme::ERR,
                );
            }
        }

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
        if ticking {
            fx.clock.want_in(std::time::Duration::ZERO, Class::Ticker);
        }
    }

    /// Test hook: opens the detail window for the tool call at `index`.
    #[cfg(test)]
    pub(crate) fn open_detail_at(&mut self, model: &Model, index: usize) {
        self.detail = model.tool_calls().get(index).map(ToolDetail::from_call);
    }

    /// Shows the tool details window, if open. Refreshes it from `model` when the call finished.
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

/// Groups tick positions (ascending) that are less than `gap` apart: (first, last) of each group.
fn merge_ticks(ys: impl Iterator<Item = f32>, gap: f32) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::new();
    for y in ys {
        match out.last_mut() {
            Some((_, last)) if y - *last < gap => *last = last.max(y),
            _ => out.push((y, y)),
        }
    }
    out
}

/// `E` (forward) or `Shift+E` (back), when no text field has focus and the pointer is over the
/// feed or the feed fills most of the window.
fn nav_key(ui: &egui::Ui, content: Rect) -> Option<bool> {
    let ctx = ui.ctx();
    if ctx.egui_wants_keyboard_input() {
        return None;
    }
    let screen = ctx.content_rect();
    let sole = content.width() >= screen.width() * 0.8 && content.height() >= screen.height() * 0.5;
    if !sole && !ui.rect_contains_pointer(content) {
        return None;
    }
    ctx.input_mut(|i| {
        // Shift first: a plain pattern also matches with Shift held.
        if i.consume_key(egui::Modifiers::SHIFT, egui::Key::E) {
            Some(false)
        } else if i.consume_key(egui::Modifiers::NONE, egui::Key::E) {
            Some(true)
        } else {
            None
        }
    })
}

/// The two-segment Comfortable / Compact toggle, right-aligned at `right_x` in the title bar.
fn density_toggle(
    ui: &mut egui::Ui,
    bar: Rect,
    right_x: f32,
    compact: bool,
    actions: &mut Vec<UiAction>,
) {
    const SEG: Vec2 = vec2(24.0, 20.0);
    let all = Rect::from_min_size(
        pos2(right_x - 2.0 * SEG.x, bar.center().y - SEG.y / 2.0),
        vec2(2.0 * SEG.x, SEG.y),
    );
    if all.min.x < bar.min.x {
        return;
    }
    let p = ui.painter_at(bar);
    p.rect_filled(
        all,
        CornerRadius::same(theme::CONTROL_ROUNDING),
        theme::SURFACE_2,
    );
    let segments = [
        (theme::icon::ROWS, Density::Comfortable, "Comfortable rows"),
        (theme::icon::LIST_BULLETS, Density::Compact, "Compact rows"),
    ];
    for (k, (glyph, density, tip)) in segments.into_iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let r = Rect::from_min_size(all.min + vec2(k as f32 * SEG.x, 0.0), SEG);
        let on = (density == Density::Compact) == compact;
        let resp = ui.interact(
            r,
            ui.scope_id().with(("activity_density", k)),
            Sense::click(),
        );
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, tip));
        if on {
            p.rect_filled(
                r.shrink(2.0),
                CornerRadius::same(theme::CONTROL_ROUNDING - 2),
                theme::SURFACE_3,
            );
        }
        let color = if on {
            theme::TEXT
        } else if resp.hovered() {
            theme::DIM
        } else {
            theme::FAINT
        };
        p.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(14.0),
            color,
        );
        if resp.on_hover_text(tip).clicked() && !on {
            actions.push(UiAction::SetDensity(density));
        }
    }
}

/// What the loop banner's buttons did.
struct BannerOut {
    toggle: bool,
    dismiss: bool,
}

/// The pinned doom-loop banner: amber wash, a triangle, the message and [Show failures]
/// [Dismiss] buttons (an × when narrow).
fn loop_banner(ui: &mut egui::Ui, rect: Rect, text: &BannerText, failures_only: bool) -> BannerOut {
    let p = ui.painter_at(rect);
    p.rect_filled(
        rect,
        CornerRadius::same(theme::CONTROL_ROUNDING),
        theme::tint(theme::WARN, 0.12),
    );
    let cy = rect.center().y;
    let small = rect.height() < BANNER_H;
    theme::state_glyph(
        &p,
        pos2(rect.min.x + 12.0, cy),
        if small { 4.5 } else { 5.5 },
        theme::StateGlyph::Triangle,
        theme::WARN,
    );
    let btn_h = (rect.height() - 6.0).clamp(10.0, 22.0);
    let mut right = rect.max.x - 4.0;
    let wide = rect.width() >= 420.0;
    let (dismiss_text, dismiss_font) = if wide {
        ("Dismiss", theme::small())
    } else {
        (theme::icon::X, FontId::proportional(13.0))
    };
    let dw = p
        .layout_no_wrap(dismiss_text.to_owned(), dismiss_font.clone(), theme::DIM)
        .size()
        .x
        + 14.0;
    let r = Rect::from_min_max(
        pos2(right - dw, cy - btn_h / 2.0),
        pos2(right, cy + btn_h / 2.0),
    );
    let dismiss = banner_button(
        ui,
        r,
        "loop_dismiss",
        dismiss_text,
        dismiss_font,
        "Dismiss",
        false,
    );
    right = r.min.x - 4.0;
    let mut toggle = false;
    let label = if failures_only {
        "Show all"
    } else {
        "Show failures"
    };
    let lw = p
        .layout_no_wrap(label.to_owned(), theme::small(), theme::DIM)
        .size()
        .x
        + 14.0;
    if rect.width() >= 300.0 {
        let r = Rect::from_min_max(
            pos2(right - lw, cy - btn_h / 2.0),
            pos2(right, cy + btn_h / 2.0),
        );
        toggle = banner_button(
            ui,
            r,
            "loop_failures",
            label,
            theme::small(),
            label,
            failures_only,
        );
        right = r.min.x - 6.0;
    }
    let x = rect.min.x + 24.0;
    let w = right - x;
    if w > 16.0 {
        banner_words(&p, pos2(x, cy), w, text, !small);
    }
    BannerOut { toggle, dismiss }
}

/// The banner's message left-centred at `at` in `w` points: the sentence when it fits, else (in
/// a full-height banner) the label over a shorter count-and-timer line, else one line with the
/// label cut so the count and the timer stay.
fn banner_words(p: &egui::Painter, at: egui::Pos2, w: f32, text: &BannerText, two_lines: bool) {
    let fits =
        |s: &str, font: FontId| p.layout_no_wrap(s.to_owned(), font, theme::TEXT).size().x <= w;
    if fits(&text.full, theme::small()) {
        let g = one_line(p, text.full.clone(), theme::small(), theme::TEXT, w);
        p.galley(pos2(at.x, at.y - g.size().y / 2.0), g, theme::TEXT);
    } else if two_lines {
        let detail = text
            .details
            .iter()
            .find(|d| fits(d, theme::num(11.0)))
            .unwrap_or(&text.details[2]);
        let g1 = one_line(p, text.label.clone(), theme::small(), theme::TEXT, w);
        let g2 = one_line(p, detail.clone(), theme::num(11.0), theme::DIM, w);
        let y0 = at.y - (g1.size().y + 1.0 + g2.size().y) / 2.0;
        let y1 = y0 + g1.size().y + 1.0;
        p.galley(pos2(at.x, y0), g1, theme::TEXT);
        p.galley(pos2(at.x, y1), g2, theme::DIM);
    } else {
        let tail = p.layout_no_wrap(text.tail.clone(), theme::small(), theme::TEXT);
        let label_w = w - tail.size().x;
        if label_w >= 24.0 {
            let g = one_line(p, text.label.clone(), theme::small(), theme::TEXT, label_w);
            let tx = at.x + g.size().x;
            p.galley(pos2(at.x, at.y - g.size().y / 2.0), g, theme::TEXT);
            p.galley(pos2(tx, at.y - tail.size().y / 2.0), tail, theme::TEXT);
        } else {
            let all = format!("{}{}", text.label, text.tail);
            let g = one_line(p, all, theme::small(), theme::TEXT, w);
            p.galley(pos2(at.x, at.y - g.size().y / 2.0), g, theme::TEXT);
        }
    }
}

/// A flat text button on the loop banner; returns whether it was clicked.
fn banner_button(
    ui: &mut egui::Ui,
    r: Rect,
    salt: &str,
    text: &str,
    font: FontId,
    tip: &str,
    on: bool,
) -> bool {
    let resp = ui.interact(
        r,
        ui.scope_id().with(("activity_banner", salt)),
        Sense::click(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    let p = ui.painter_at(r);
    let bg = if on {
        theme::tint(theme::WARN, 0.25)
    } else if resp.hovered() {
        theme::SURFACE_3
    } else {
        theme::tint(theme::WARN, 0.08)
    };
    p.rect_filled(r, CornerRadius::same(theme::CHIP_ROUNDING), bg);
    p.text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        text,
        font,
        if on { theme::WARN } else { theme::TEXT },
    );
    let resp = if text == tip {
        resp
    } else {
        resp.on_hover_text(tip)
    };
    resp.clicked()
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
/// File tools use the sand [`theme::FILE`]; the accent is reserved for what is live.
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
        "code_show" => return look(icon::CODE, theme::FILE, "Show code"),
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
        "Write" => look(icon::FILE_PLUS, theme::FILE, tool),
        "Edit" | "MultiEdit" | "NotebookEdit" => look(icon::PENCIL_SIMPLE, theme::FILE, tool),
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

/// Whether a tool writes files (its row shows a diffstat).
fn is_file_tool(tool: &str) -> bool {
    matches!(tool, "Edit" | "MultiEdit" | "Write" | "NotebookEdit")
}

/// Everything a tool row needs besides the call.
struct RowEnv<'a> {
    now_ms: u64,
    /// Spinner time (0 with Reduce Motion).
    time_s: f64,
    compact: bool,
    /// Odd rows get a zebra stripe in compact density.
    odd: bool,
    fail: Option<&'a FailInfo>,
    /// The tool's median duration.
    median: Option<u64>,
    /// Start of the call's turn.
    turn_start: Option<u64>,
    /// Strength of the jump flash (0 = none).
    flash: f32,
}

/// What drawing a tool row did.
struct RowOut {
    clicked: bool,
    /// A spinner is visible.
    spins: bool,
    /// A running timer is visible.
    ticks: bool,
    rect: Rect,
}

/// One tool call row.
#[allow(clippy::too_many_lines)]
fn tool_row(ui: &mut egui::Ui, t: &ToolCall, env: &RowEnv<'_>) -> RowOut {
    let line_h = if env.compact {
        theme::ROW_COMPACT
    } else {
        theme::ROW_COMFORT
    };
    let loud = t.ok == Some(false) && env.fail.is_some_and(|f| f.loud);
    let err_line = env
        .fail
        .filter(|_| loud)
        .and_then(|f| f.line.as_deref())
        .filter(|l| !l.is_empty());
    let h = line_h + if err_line.is_some() { ERR_LINE_H } else { 0.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    let mut out = RowOut {
        clicked: resp.clicked(),
        spins: false,
        ticks: false,
        rect,
    };
    if !ui.is_rect_visible(rect) {
        return out;
    }
    let look = tool_look(&t.tool);
    // Only on-screen rows are in the accessibility tree.
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &look.name));
    let p = ui.painter_at(rect);
    if env.compact && env.odd {
        p.rect_filled(
            rect,
            CornerRadius::ZERO,
            theme::tint(theme::SURFACE_3, 0.45),
        );
    }
    if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(6), theme::SURFACE_2);
    }
    if loud {
        p.rect_filled(
            rect,
            CornerRadius::ZERO,
            theme::tint(theme::ERR, theme::TINT_ROW_ERR),
        );
    }
    if env.flash > 0.0 {
        let c = if loud { theme::ERR } else { theme::DIM };
        p.rect_filled(
            rect,
            CornerRadius::same(4),
            theme::tint(c, 0.25 * env.flash),
        );
    }
    if loud {
        p.rect_filled(
            Rect::from_min_max(rect.min, pos2(rect.min.x + 3.0, rect.max.y)),
            CornerRadius::ZERO,
            theme::ERR,
        );
    }
    let nested = t.agent.is_some();
    if nested {
        p.line_segment(
            [
                pos2(rect.min.x + 9.0, rect.min.y),
                pos2(rect.min.x + 9.0, rect.max.y),
            ],
            Stroke::new(1.5, theme::AGENT.gamma_multiply(0.45)),
        );
    }
    let row = Rect::from_min_size(rect.min, vec2(rect.width().min(MAX_ROW_W), line_h));
    let cols = columns_for(row.width());
    let cy = row.center().y;
    let mut tip: Option<String> = None;
    let hover = resp.hover_pos();

    // Status at the far right; duration (or the running timer) and its bar left of it.
    let status_c = pos2(row.max.x - 10.0, cy);
    let elapsed = env.now_ms.saturating_sub(t.started_ms);
    let running = t.ok.is_none() && elapsed < SPIN_LIMIT_MS;
    match t.ok {
        None if running => {
            paint_spinner(&p, status_c, 5.0, env.time_s, theme::ACCENT);
            out.spins = true;
        }
        None => {
            p.text(
                status_c,
                egui::Align2::CENTER_CENTER,
                "…",
                theme::small(),
                theme::FAINT,
            );
        }
        Some(true) => paint_check(&p, status_c, theme::FAINT_DECOR),
        Some(false) => paint_cross(&p, status_c, if loud { theme::ERR } else { theme::FAINT }),
    }
    let mut right = status_c.x - 12.0;
    if running && cols.duration {
        out.ticks = true;
        let bg = in_background(t);
        let long = elapsed >= LONG_RUNNING_MS && !bg;
        let g = p.text(
            pos2(right, cy),
            egui::Align2::RIGHT_CENTER,
            clock_mmss(elapsed),
            theme::num(11.0),
            if long { theme::WARN } else { theme::DIM },
        );
        right = g.min.x - 6.0;
        if bg {
            let w = p
                .layout_no_wrap("bg".to_owned(), theme::caption(), theme::FAINT)
                .size()
                .x
                + 14.0;
            let r = theme::chip(
                &p,
                pos2(right - w, cy),
                "bg",
                theme::FAINT,
                theme::SURFACE_3,
            );
            right = r.min.x - 6.0;
        } else if long {
            let g = p.text(
                pos2(right, cy),
                egui::Align2::RIGHT_CENTER,
                "long-running",
                theme::caption(),
                theme::WARN,
            );
            right = g.min.x - 6.0;
        }
    } else if let Some(dur) = call_duration(t).filter(|_| cols.duration) {
        let shown = dur >= MIN_SHOWN_DURATION_MS;
        let slow = shown && env.median.is_some_and(|m| is_slow(dur, m));
        let dur_right = right;
        if shown {
            // Without a bar column, an unusually slow call's duration itself turns amber.
            p.text(
                pos2(right, cy),
                egui::Align2::RIGHT_CENTER,
                format_duration(dur),
                theme::num(11.0),
                if slow && !cols.bar {
                    theme::WARN
                } else {
                    theme::FAINT
                },
            );
        }
        right -= DUR_W + 6.0;
        if cols.bar {
            if shown {
                p.rect_filled(
                    Rect::from_min_size(
                        pos2(right - BAR_W, cy - 0.75),
                        vec2(duration_bar_px(dur), 1.5),
                    ),
                    CornerRadius::ZERO,
                    if slow {
                        theme::WARN
                    } else {
                        theme::FAINT_DECOR
                    },
                );
            }
            right -= BAR_W + 8.0;
        }
        let hit = Rect::from_min_max(pos2(right, row.min.y), pos2(dur_right, row.max.y));
        if shown && hover.is_some_and(|h| hit.contains(h)) {
            tip = Some(duration_tip(&look.name, dur, env.median));
        }
    }

    // Left: relative time (compact), then the icon.
    let mut x = row.min.x + 4.0 + if nested { 12.0 } else { 0.0 };
    if env.compact && cols.time {
        if let Some(ts) = env.turn_start {
            p.text(
                pos2(x, cy),
                egui::Align2::LEFT_CENTER,
                relative_time(t.started_ms.saturating_sub(ts)),
                theme::num(11.0),
                theme::FAINT,
            );
            let hit = Rect::from_min_max(pos2(x, row.min.y), pos2(x + TIME_W, row.max.y));
            if hover.is_some_and(|h| hit.contains(h)) {
                tip = Some(format!("Started {}", clock_time(t.started_ms)));
            }
        }
        x += TIME_W + 4.0;
    }
    if env.compact {
        p.text(
            pos2(x + 7.0, cy),
            egui::Align2::CENTER_CENTER,
            look.icon,
            FontId::proportional(14.0),
            look.color,
        );
        x += 14.0 + 6.0;
    } else {
        let tile = Rect::from_center_size(pos2(x + 10.0, cy), vec2(20.0, 20.0));
        p.rect_filled(tile, CornerRadius::same(5), look.color.gamma_multiply(0.14));
        p.text(
            tile.center(),
            egui::Align2::CENTER_CENTER,
            look.icon,
            FontId::proportional(13.0),
            look.color,
        );
        x = tile.max.x + 8.0;
    }

    // Name, summary and diffstat between the icon and the right-hand columns.
    let text_x = x;
    let text_right = right.max(text_x);
    let summary = truncate_chars(&t.summary.replace('\n', " "), 300);
    if text_right - text_x > 8.0 {
        if look.narration {
            let g = one_line(&p, summary, theme::body(), theme::TEXT, text_right - text_x);
            p.galley(pos2(text_x, cy - g.size().y / 2.0), g, theme::TEXT);
        } else {
            let name_font = if env.compact {
                theme::small()
            } else {
                theme::label()
            };
            let g = one_line(
                &p,
                look.name.clone(),
                name_font,
                theme::TEXT,
                text_right - text_x,
            );
            let mut sx = text_x + g.size().x;
            p.galley(pos2(text_x, cy - g.size().y / 2.0), g, theme::TEXT);
            let diff = is_file_tool(&t.tool)
                .then_some(t.diffstat)
                .flatten()
                .map(|(a, r)| (a, r, cols.diff_squares && !t.new_file));
            // A new file shows `new +N`: its `−0` would only be noise.
            let diff_w = diff.map_or(0.0, |(a, r, sq)| {
                if t.new_file {
                    new_chip_w(&p) + 6.0 + added_width(&p, a)
                } else {
                    diffstat_width(&p, a, r, sq)
                }
            });
            let avail = text_right - sx - 8.0 - if diff.is_some() { diff_w + 8.0 } else { 0.0 };
            if !summary.is_empty() && avail > 24.0 {
                let font = theme::small();
                let text = if is_path(&summary) {
                    middle_ellipsis(&p, &summary, &font, avail)
                } else {
                    summary
                };
                let g = one_line(&p, text, font, theme::DIM, avail);
                p.galley(pos2(sx + 8.0, cy - g.size().y / 2.0), g.clone(), theme::DIM);
                sx += 8.0 + g.size().x;
            }
            if let Some((a, r, squares)) = diff
                && sx + 8.0 + diff_w <= text_right
            {
                let dx = sx + 8.0;
                if t.new_file {
                    let c = theme::chip(
                        &p,
                        pos2(dx, cy),
                        "new",
                        theme::FILE,
                        theme::tint(theme::FILE, theme::TINT_CHIP),
                    );
                    p.text(
                        pos2(c.max.x + 6.0, cy),
                        egui::Align2::LEFT_CENTER,
                        format!("+{a}"),
                        theme::num(11.0),
                        theme::OK,
                    );
                } else {
                    theme::diffstat(&p, pos2(dx, cy), a, r, squares);
                }
            }
        }
    }

    // A failure's explanation on a second line.
    if let Some(line) = err_line {
        let right_edge = rect.min.x + rect.width().min(MAX_ROW_W) - 8.0;
        if right_edge - text_x > 16.0 {
            let c = theme::tint(theme::ERR, 0.85);
            let g = one_line(
                &p,
                truncate_chars(line, 300),
                theme::num(11.0),
                c,
                right_edge - text_x,
            );
            let ly = row.max.y + ERR_LINE_H / 2.0 - 2.0;
            p.galley(pos2(text_x, ly - g.size().y / 2.0), g, c);
        }
    }
    let tip = tip.unwrap_or_else(|| "Click for input and output".to_owned());
    resp.on_hover_text(tip);
    out
}

/// The duration tooltip: `p50 for Bash: 1.8s · this call 14.2s (7.9×)`.
fn duration_tip(tool: &str, dur: u64, median: Option<u64>) -> String {
    match median {
        Some(m) if m > 0 => {
            #[allow(clippy::cast_precision_loss)]
            let x = dur as f64 / m as f64;
            format!(
                "p50 for {tool}: {} · this call {} ({x:.1}\u{d7})",
                compact_duration(m),
                compact_duration(dur)
            )
        }
        _ => format!("this call {}", compact_duration(dur)),
    }
}

/// Width [`theme::diffstat`] takes for these numbers.
fn diffstat_width(p: &egui::Painter, added: u32, removed: u32, squares: bool) -> f32 {
    let w = |s: String| p.layout_no_wrap(s, theme::num(11.0), theme::OK).size().x;
    w(format!("+{added}"))
        + 4.0
        + w(format!("\u{2212}{removed}"))
        + if squares { 6.0 + 5.0 * 8.0 - 1.0 } else { 0.0 }
}

/// Width of a new file's `+N`.
fn added_width(p: &egui::Painter, added: u32) -> f32 {
    p.layout_no_wrap(format!("+{added}"), theme::num(11.0), theme::OK)
        .size()
        .x
}

/// Width of the `new` chip.
fn new_chip_w(p: &egui::Painter) -> f32 {
    p.layout_no_wrap("new".to_owned(), theme::caption(), theme::FILE)
        .size()
        .x
        + 14.0
}

/// A row with a leading icon and one line of (ellipsised) text.
fn icon_row(
    ui: &mut egui::Ui,
    compact: bool,
    glyph: &str,
    glyph_c: Color32,
    text: &str,
    text_c: Color32,
    font: FontId,
) {
    let h = if compact {
        theme::ROW_COMPACT
    } else {
        theme::ROW_COMFORT - 3.0
    };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter_at(rect);
    let cy = rect.center().y;
    p.text(
        pos2(rect.min.x + 14.0, cy),
        egui::Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(13.0),
        glyph_c,
    );
    let x = rect.min.x + 32.0;
    let max_w = rect.min.x + rect.width().min(MAX_ROW_W) - x;
    if max_w > 8.0 {
        let g = one_line(&p, truncate_chars(text, 300), font, text_c, max_w);
        p.galley(pos2(x, cy - g.size().y / 2.0), g, text_c);
    }
}

/// A prompt or assistant message. Returns true if "show more/less" was clicked. The user's
/// prompts sit in a neutral bubble; Claude's prose keeps its blue tint.
fn transcript_row(
    ui: &mut egui::Ui,
    t: &glassbox_core::model::TranscriptEntry,
    expanded: bool,
) -> bool {
    let user = t.speaker == Speaker::User;
    let (who, glyph, color) = match t.speaker {
        Speaker::User => ("You", theme::icon::USER, theme::DIM),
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
    let frame = if user {
        egui::Frame::new().fill(theme::SURFACE_2)
    } else {
        egui::Frame::new()
            .fill(color.gamma_multiply(0.06))
            .stroke(Stroke::new(1.0, color.gamma_multiply(0.18)))
    }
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
fn event_row(ui: &mut egui::Ui, kind: &EventKind, compact: bool) {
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
                compact,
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
                ui.add_space(7.0);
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
    use serde_json::json;

    #[test]
    fn durations() {
        assert_eq!(format_duration(850), "850 ms");
        assert_eq!(format_duration(2400), "2.4 s");
        assert_eq!(format_duration(185_000), "3m 05s");
        assert_eq!(compact_duration(850), "850ms");
        assert_eq!(compact_duration(1800), "1.8s");
        assert_eq!(compact_duration(185_000), "3m05s");
        assert_eq!(compact_duration(3_720_000), "1h02m");
        assert_eq!(clock_mmss(65_400), "01:05");
        assert_eq!(clock_mmss(4_000_000), "66:40");
        assert_eq!(relative_time(12_400), "+12.4s");
        assert_eq!(utc_time(86_400_000 + 3_723_004), "01:02:03.004 UTC");
        // Local time where the zone is known (`hh:mm:ss.mmm`), else marked UTC.
        let t = clock_time(1_700_000_000_123);
        assert!(t.len() == 12 || t.ends_with(" UTC"), "{t}");
        assert!(t.contains(".123"), "{t}");
        assert_eq!(clock_time(u64::MAX), utc_time(u64::MAX), "out of range");
    }

    #[test]
    fn duration_tooltip() {
        assert_eq!(
            duration_tip("Bash", 14_200, Some(1_800)),
            "p50 for Bash: 1.8s · this call 14.2s (7.9\u{d7})"
        );
        assert_eq!(duration_tip("Bash", 900, None), "this call 900ms");
    }

    #[test]
    fn error_ticks_merge_when_close() {
        let got = merge_ticks([10.0, 11.0, 12.5, 20.0, 40.0, 42.9].into_iter(), 3.0);
        assert_eq!(got, vec![(10.0, 12.5), (20.0, 20.0), (40.0, 42.9)]);
        assert!(merge_ticks(std::iter::empty(), 3.0).is_empty());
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
        for t in ["Edit", "MultiEdit", "Write", "NotebookEdit"] {
            assert_eq!(tool_look(t).color, theme::FILE, "{t}");
        }
        for t in [
            "Read",
            "Write",
            "Edit",
            "Bash",
            "Grep",
            "WebFetch",
            "Task",
            "TodoWrite",
            "mcp__x__y",
            "Weird",
            "code_show",
            "scene_apply",
            "preview_write",
            "status_note",
        ] {
            assert_ne!(
                tool_look(t).color,
                theme::ACCENT,
                "{t} must not use the accent"
            );
        }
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

    #[test]
    fn duration_bar_is_log_scaled_and_clamped() {
        assert!((duration_bar_px(10) - 2.0).abs() < 1e-4);
        assert!((duration_bar_px(60_000) - 48.0).abs() < 1e-4);
        assert!((duration_bar_px(0) - 2.0).abs() < 1e-4, "clamps below");
        assert!(
            (duration_bar_px(3_600_000) - 48.0).abs() < 1e-4,
            "clamps above"
        );
        // Log scale: each decade adds the same length.
        let d1 = duration_bar_px(1_000) - duration_bar_px(100);
        let d2 = duration_bar_px(10_000) - duration_bar_px(1_000);
        assert!((d1 - d2).abs() < 1e-3);
        assert!(duration_bar_px(500) < duration_bar_px(5_000));
    }

    #[test]
    fn slow_calls_need_a_second_and_three_medians() {
        assert!(is_slow(3_000, 1_000));
        assert!(!is_slow(2_999, 1_000), "under 3× the median");
        assert!(!is_slow(900, 100), "under a second");
        assert!(is_slow(1_000, 300));
        assert!(!is_slow(5_000, 5_000), "a lone call is its own median");
    }

    #[test]
    fn columns_drop_by_width() {
        let all = columns_for(900.0);
        assert!(all.time && all.bar && all.duration && all.diff_squares);
        let c = columns_for(599.0);
        assert!(!c.time && c.bar && c.duration);
        let c = columns_for(419.0);
        assert!(!c.time && !c.bar && c.duration);
        let c = columns_for(299.0);
        assert!(!c.time && !c.bar && !c.duration && c.diff_squares);
        let c = columns_for(279.0);
        assert!(!c.diff_squares, "numbers only");
    }

    fn call(id: &str, tool: &str, input: serde_json::Value) -> EventKind {
        EventKind::ToolStart {
            id: id.into(),
            tool: tool.into(),
            summary: String::new(),
            input,
        }
    }

    fn end(id: &str, tool: &str, ok: bool, preview: &str, ms: u64) -> EventKind {
        EventKind::ToolEnd {
            id: id.into(),
            tool: tool.into(),
            ok,
            output_preview: preview.into(),
            duration_ms: Some(ms),
        }
    }

    fn ev(ts: u64, kind: EventKind) -> Event {
        Event::new(ts, Origin::ClaudeCode, SessionKey::new("s"), kind)
    }

    #[test]
    fn median_cache_invalidates_on_last_seq() {
        let mut m = Model::new(100);
        m.push(ev(1, call("a", "Bash", json!({"command": "ls"}))));
        m.push(ev(2, end("a", "Bash", true, "", 100)));
        let mut stats = ToolStats::default();
        assert!(stats.update(&m, None));
        assert_eq!(stats.median("Bash"), Some(100));
        assert!(!stats.update(&m, None), "cached");
        for (i, ms) in [(1, 900), (2, 1_000)] {
            let id = format!("b{i}");
            m.push(ev(3, call(&id, "Bash", json!({"command": "ls"}))));
            m.push(ev(4, end(&id, "Bash", true, "", ms)));
        }
        assert!(stats.update(&m, None), "a new last_seq recomputes");
        assert_eq!(stats.median("Bash"), Some(900));
        assert!(
            stats.update(&m, Some(&SessionKey::new("other"))),
            "filter too"
        );
        assert_eq!(stats.median("Bash"), None);
    }

    #[test]
    fn failed_row_line_uses_first_error_line() {
        let mut m = Model::new(100);
        m.push(ev(1, call("b", "Bash", json!({"command": "cargo build"}))));
        m.push(ev(
            2,
            EventKind::Command {
                id: "b".into(),
                command: "cargo build".into(),
                description: None,
            },
        ));
        m.push(ev(
            3,
            EventKind::CommandOutput {
                id: "b".into(),
                stdout: "Compiling x\n".into(),
                stderr: "warning: unused\nerror[E0425]: cannot find value `y`\n  --> src/main.rs\n"
                    .into(),
                exit_code: Some(101),
                interrupted: false,
            },
        ));
        m.push(ev(
            4,
            end("b", "Bash", false, "Exit code 101\nsomething else", 50),
        ));
        let t = m.tool("b").expect("call");
        let term = m.terminal().iter().find(|e| e.id == "b");
        let f = failure_info(t, term);
        assert!(f.loud);
        assert!(f.settled);
        assert_eq!(
            f.line.as_deref(),
            Some("error[E0425]: cannot find value `y`")
        );
        // Without shell output: the preview's error line, else its first line.
        let f = failure_info(t, None);
        assert_eq!(f.line.as_deref(), Some("Exit code 101"));
        m.push(ev(5, call("r", "Read", json!({"file_path": "x"}))));
        m.push(ev(
            6,
            end("r", "Read", false, "\n  File does not exist.", 1),
        ));
        let f = failure_info(m.tool("r").expect("read"), None);
        assert_eq!(f.line.as_deref(), Some("File does not exist."));
        assert!(f.settled, "nothing more will arrive for a non-shell call");
        // grep's "no match" exit is quiet.
        m.push(ev(7, call("g", "Bash", json!({"command": "grep foo x"}))));
        m.push(ev(8, end("g", "Bash", false, "Exit code 1", 1)));
        let g = m.tool("g").expect("grep");
        let term = TerminalEntry {
            id: "g".into(),
            session: SessionKey::new("s"),
            command: "grep foo x".into(),
            description: None,
            stdout: String::new(),
            stderr: String::new(),
            exit_code: Some(1),
            interrupted: false,
            started_ms: 7,
            ended_ms: Some(8),
        };
        assert!(!failure_info(g, Some(&term)).loud);
    }

    #[test]
    fn background_calls_are_detected() {
        let mut m = Model::new(100);
        m.push(ev(
            1,
            call(
                "a",
                "Bash",
                json!({"command": "npm run dev", "run_in_background": true}),
            ),
        ));
        m.push(ev(2, call("b", "Bash", json!({"command": "npm test"}))));
        m.push(ev(
            3,
            call(
                "c",
                "Bash",
                json!({"command": "x", "run_in_background": "yes"}),
            ),
        ));
        assert!(in_background(m.tool("a").expect("a")));
        assert!(!in_background(m.tool("b").expect("b")));
        assert!(!in_background(m.tool("c").expect("c")), "only a real true");
    }

    #[test]
    fn loop_membership_and_banner_text() {
        let alert = LoopAlert {
            key: 7,
            label: "npm test".into(),
            count: 3,
            first_ms: 100,
            last_ms: 300,
            kind: LoopKind::Repeat,
        };
        let mut m = Model::new(100);
        m.push(ev(150, call("a", "Bash", json!({"command": "npm  test"}))));
        m.push(ev(160, end("a", "Bash", false, "FAIL", 10)));
        m.push(ev(
            170,
            call("b", "Bash", json!({"command": "cargo build"})),
        ));
        m.push(ev(180, end("b", "Bash", false, "error: x", 10)));
        m.push(ev(400, call("c", "Bash", json!({"command": "npm test"}))));
        m.push(ev(410, end("c", "Bash", false, "FAIL", 10)));
        assert!(in_loop(m.tool("a").expect("a"), None, &alert));
        assert!(
            !in_loop(m.tool("b").expect("b"), None, &alert),
            "other command"
        );
        assert!(
            !in_loop(m.tool("c").expect("c"), None, &alert),
            "after the loop"
        );
        assert_eq!(
            banner_text(&alert, 65_000, None),
            "npm test has failed 3 times in a row · 01:05"
        );
        assert_eq!(
            banner_text(&alert, 0, Some(0.314)),
            "npm test has failed 3 times in a row · 00:00 · ~$0.31 since first failure"
        );
        let t = BannerText::new(&alert, 65_000, Some(0.42));
        assert_eq!(t.label, "npm test");
        assert_eq!(t.details[0], "failed 3\u{d7} in a row · 01:05 · ~$0.42");
        assert_eq!(t.details[2], "failed 3\u{d7} · 01:05");
        assert_eq!(t.tail, " failed 3\u{d7} · 01:05");
    }

    #[test]
    fn dismissals_hold_for_the_same_run_only() {
        let alert = |first_ms, last_ms, count| LoopAlert {
            key: 7,
            label: "npm test".into(),
            count,
            first_ms,
            last_ms,
            kind: LoopKind::Repeat,
        };
        let d = Dismissal::of(&alert(100, 300, 3));
        assert!(d.hides(&alert(100, 300, 3)));
        assert!(
            d.hides(&alert(100, 500, 5)),
            "the same run, a little longer"
        );
        assert!(
            !d.hides(&alert(100, 900, 6)),
            "twice the count shows it again"
        );
        assert!(
            !d.hides(&alert(4_000, 4_200, 3)),
            "a new run shows it again"
        );
        let d = Dismissal::of(&alert(0, 10, 1));
        assert!(d.hides(&alert(0, 20, 3)));
        assert!(!d.hides(&alert(0, 20, 4)), "at least three more");
    }

    #[test]
    fn dismiss_loop_requests_are_bounded() {
        let mut v = ActivityView::default();
        v.dismiss_loop(7);
        assert!(v.dismiss_pending.contains(&7));
        for k in 0..100 {
            v.dismiss_loop(1_000 + k);
        }
        assert!(v.dismiss_pending.len() <= 64);
    }

    #[test]
    fn rebuild_lists_loud_failures_and_filters_a_loop() {
        let mut m = Model::new(100);
        m.push(ev(1, call("ok", "Bash", json!({"command": "ls"}))));
        m.push(ev(2, end("ok", "Bash", true, "", 5)));
        m.push(ev(3, call("f1", "Bash", json!({"command": "npm test"}))));
        m.push(ev(4, end("f1", "Bash", false, "FAIL a", 5)));
        m.push(ev(5, call("f2", "Read", json!({"file_path": "x"}))));
        m.push(ev(6, end("f2", "Read", false, "missing", 5)));
        let mut v = ActivityView::default();
        v.rebuild(&m, None, None);
        let ids: Vec<&str> = v.failed_rows.iter().map(|(_, id)| id.as_str()).collect();
        assert_eq!(ids, vec!["f2", "f1"], "newest first");
        let alert = LoopAlert {
            key: 1,
            label: "npm test".into(),
            count: 3,
            first_ms: 0,
            last_ms: 10,
            kind: LoopKind::Repeat,
        };
        v.rebuild(&m, None, Some(&alert));
        assert_eq!(v.rows.len(), 1, "only the loop's failures");
        assert_eq!(v.failed_rows.len(), 1);
        // E walks forward and wraps; Shift+E walks back.
        v.rebuild(&m, None, None);
        v.row_y = vec![0.0, 25.0, 50.0];
        assert_eq!(v.next_failed(true).map(|(_, id)| id.as_str()), Some("f2"));
        v.cursor = Some("f2".into());
        assert_eq!(v.next_failed(true).map(|(_, id)| id.as_str()), Some("f1"));
        v.cursor = Some("f1".into());
        assert_eq!(v.next_failed(true).map(|(_, id)| id.as_str()), Some("f2"));
        assert_eq!(v.next_failed(false).map(|(_, id)| id.as_str()), Some("f2"));
        v.jump_to("ok");
        assert_eq!(v.scroll_to.as_deref(), Some("ok"));
    }
}
