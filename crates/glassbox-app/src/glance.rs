//! The glance: one summary of what Claude is doing right now, and the "Now" state pill that shows
//! it in the header.
//!
//! [`build`] derives a [`Glance`] from the model once per frame (no LLM, no I/O): the most urgent
//! run state, a verb-first headline ("Running npm test", "Editing app.rs +12 −3"), a mono timer,
//! the turn's cost and the plan step. [`paint_pill`] draws it as a capsule whose colour is always
//! paired with a shape; the window title ([`TitleTracker`]) and the taskbar badge mirror it.

use std::hash::{Hash, Hasher};
use std::time::Duration;

use egui::text::{LayoutJob, TextWrapping};
use egui::{Color32, CornerRadius, Rect, Response, Sense, Stroke, StrokeKind, pos2, vec2};
use glassbox_core::event::{AttentionKind, Origin, SessionKey};
use glassbox_core::model::{Model, PlanStatus, RunKind, RunState, RunStateView, Session, ToolCall};
use glassbox_core::normalize::truncate_chars;
use serde_json::Value;

use crate::activity::SPIN_LIMIT_MS;
use crate::motion::{self, Class, FrameCtx};
use crate::theme::{self, StateGlyph};

/// Longest shell command, pattern or target shown in a headline (characters).
const MAX_TARGET_CHARS: usize = 40;
/// Longest request or error shown in a headline (characters).
const MAX_HEADLINE_CHARS: usize = 120;
/// Most recent tool calls searched for the running one.
const RUNNING_SEARCH: usize = 200;
/// Sessions listed in the pill's tooltip.
const MAX_TOOLTIP_SESSIONS: usize = 8;
/// Windows narrower than this show the compact pill (glyph and timer only).
pub const COMPACT_BELOW_W: f32 = 360.0;
/// Narrowest full pill.
pub const MIN_PILL_W: f32 = 120.0;
/// Widest pill: long requests are ellipsised, the tooltip has them in full.
pub const MAX_PILL_W: f32 = 440.0;
/// A full pill narrower than this shows only the timer's digits ("0:37", not "waiting 0:37").
const NARROW_PILL_W: f32 = 260.0;
/// The headline crossfade when it changes.
const CROSSFADE: Duration = Duration::from_millis(150);
/// Radius of the state glyph in the pill.
const GLYPH_R: f32 = 7.0;
/// Inner padding of the pill, left and right.
const PAD_L: f32 = 9.0;
const PAD_R: f32 = 12.0;
/// Gap between the glyph and the headline, and between the right-hand numbers.
const GAP: f32 = 7.0;

/// What Claude is doing right now, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Glance {
    /// The most urgent run state among the shown sessions.
    pub view: RunStateView,
    /// Sessions that need the user or ended in an error.
    pub urgent: usize,
    /// Why Claude waits on the user (NeedsYou only).
    pub attention: Option<AttentionKind>,
    /// One verb-first line ("Running npm test", "Needs permission: Bash rm -rf build").
    pub headline: String,
    /// The full request or error behind a shortened headline, for tooltips.
    pub detail: Option<String>,
    /// Mono clock: the turn's elapsed time (Working), the wait (NeedsYou, "waiting 0:37") or the
    /// silence (Quiet).
    pub timer: Option<String>,
    /// The current turn's cost ("~$0.41"), only when usage was reported.
    pub cost: Option<String>,
    /// The plan's running step: (1-based step, steps, what it is doing).
    pub plan: Option<(usize, usize, String)>,
    /// Id of the newest running tool call of the shown session.
    pub running_tool: Option<String>,
    /// How long the finished turn took (Done only).
    pub took_ms: Option<u64>,
    /// Working on an implicit turn (MCP clients and proxied servers never say when they are
    /// done) with nothing running: shown without motion or timer until the model settles it.
    pub settling: bool,
    /// The shown session's project (its working directory's name, else its label).
    pub project: String,
    /// Recently active sessions: (project, state), newest first.
    pub sessions: Vec<(String, RunKind)>,
}

/// Builds the glance for the sessions passing `filter` (all when `None`) as of `now_ms`.
pub fn build(view: &Model, filter: Option<&SessionKey>, now_ms: u64) -> Glance {
    let (state, urgent) = view.global_run_state(filter, now_ms);
    let session = view.sessions().get(&state.session);
    let turn = view.current_turn(&state.session);
    let attention = match session.map(|s| &s.state) {
        Some(RunState::NeedsYou { kind, .. }) if state.kind == RunKind::NeedsYou => Some(*kind),
        _ => None,
    };
    let (running, subagents) = running_tool(view, &state.session, now_ms);
    let plan = plan_step(view, &state.session);
    let took_ms = match session.map(|s| &s.state) {
        _ if state.kind != RunKind::Done => None,
        Some(RunState::Done { took_ms, .. }) => Some(*took_ms),
        _ => turn.map(|t| state.since_ms.saturating_sub(t.prompt_ts)),
    };
    let since = now_ms.saturating_sub(state.since_ms);
    let settling = state.kind == RunKind::Working
        && running.is_none()
        && session.is_some_and(|s| s.origin != Origin::ClaudeCode)
        && turn.is_some_and(|t| t.implicit);
    let headline = match state.kind {
        RunKind::Working => match (running, &plan) {
            (Some(t), _) => verb_target(t, subagents),
            (None, Some((_, _, doing))) if !doing.is_empty() => doing.clone(),
            _ => "Working\u{2026}".to_string(),
        },
        RunKind::NeedsYou => needs_headline(attention, &state.text),
        RunKind::Done => done_headline(took_ms.unwrap_or(0), state.tools),
        RunKind::Error => {
            let line = first_line(&state.text);
            if line.is_empty() {
                "Something failed".to_string()
            } else {
                truncate_chars(line, MAX_HEADLINE_CHARS)
            }
        }
        RunKind::Quiet => format!("No events for {}", clock(since)),
        RunKind::Idle => "Listening".to_string(),
    };
    let timer = match state.kind {
        RunKind::Working if settling => None,
        RunKind::Working | RunKind::Quiet => Some(clock(since)),
        RunKind::NeedsYou => Some(format!("waiting {}", clock(since))),
        RunKind::Done | RunKind::Error | RunKind::Idle => None,
    };
    let cost = (state.kind != RunKind::Idle)
        .then(|| {
            let from = turn.map_or(state.since_ms, |t| t.prompt_ts);
            view.usage_between(from, now_ms, Some(&state.session))
        })
        .filter(|u| u.requests > 0)
        .map(|u| format!("~${:.2}", u.cost_usd));
    let detail = (!state.text.trim().is_empty()).then(|| state.text.trim().to_string());
    let mut recent: Vec<&Session> = view
        .sessions()
        .values()
        .filter(|s| s.tool_count > 0 || view.current_turn(&s.key).is_some())
        .collect();
    recent.sort_by_key(|s| std::cmp::Reverse(s.last_ms));
    let sessions = recent
        .into_iter()
        .take(MAX_TOOLTIP_SESSIONS)
        .map(|s| (project_label(s), view.run_state(&s.key, now_ms).kind))
        .collect();
    Glance {
        urgent,
        attention,
        headline,
        detail,
        timer,
        cost,
        plan,
        running_tool: running.map(|t| t.id.clone()),
        took_ms,
        settling,
        project: session.map(project_label).unwrap_or_default(),
        sessions,
        view: state,
    }
}

/// The newest running tool call of `session` (calls whose end was probably lost stop counting
/// after [`SPIN_LIMIT_MS`]), and how many subagents run in it.
fn running_tool<'m>(
    view: &'m Model,
    session: &SessionKey,
    now_ms: u64,
) -> (Option<&'m ToolCall>, usize) {
    let mut newest = None;
    let mut agents = 0;
    for t in view.tool_calls().iter().rev().take(RUNNING_SEARCH) {
        if t.session != *session
            || t.ok.is_some()
            || t.ended_ms.is_some()
            || now_ms.saturating_sub(t.started_ms) >= SPIN_LIMIT_MS
        {
            continue;
        }
        newest.get_or_insert(t);
        if is_subagent_tool(&t.tool) {
            agents += 1;
        }
    }
    (newest, agents)
}

fn is_subagent_tool(tool: &str) -> bool {
    matches!(tool, "Task" | "Agent")
}

/// The plan's step in progress: (1-based step, steps, its present-tense form).
fn plan_step(view: &Model, session: &SessionKey) -> Option<(usize, usize, String)> {
    let plan = view.plan(session)?;
    let (i, item) = plan
        .items
        .iter()
        .enumerate()
        .find(|(_, it)| it.status == PlanStatus::InProgress)?;
    let doing = item.active_form.as_deref().unwrap_or(&item.content);
    Some((i + 1, plan.items.len(), first_line(doing).to_string()))
}

/// A session's project: the last component of its working directory, else its label.
fn project_label(s: &Session) -> String {
    s.cwd
        .as_deref()
        .map(file_name)
        .filter(|n| !n.is_empty())
        .unwrap_or(&s.label)
        .to_string()
}

/// What a running tool call does, verb first: "Running cargo test", "Editing app.rs +12 −3",
/// "Searching TODO", "3 subagents working", "github: create_issue". `subagents` is the number
/// of subagents running (for `Task` / `Agent`).
pub fn verb_target(t: &ToolCall, subagents: usize) -> String {
    let field = |k: &str| {
        t.input
            .get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let short = |s: &str| truncate_chars(first_line(s), MAX_TARGET_CHARS);
    let file = || {
        field("file_path")
            .or_else(|| field("notebook_path"))
            .or_else(|| field("path"))
            .map_or_else(|| short(&t.summary), |p| short(file_name(p)))
    };
    match t.tool.as_str() {
        "Bash" => format!("Running {}", short(field("command").unwrap_or(&t.summary))),
        "Edit" | "MultiEdit" | "NotebookEdit" => match t.diffstat {
            Some((added, removed)) => format!("Editing {} +{added} \u{2212}{removed}", file()),
            None => format!("Editing {}", file()),
        },
        "Write" => format!("Writing {}", file()),
        "Read" => format!("Reading {}", file()),
        "Grep" | "Glob" => format!(
            "Searching {}",
            short(field("pattern").unwrap_or(&t.summary))
        ),
        "Task" | "Agent" => match subagents.max(1) {
            1 => "1 subagent working".to_string(),
            n => format!("{n} subagents working"),
        },
        "WebFetch" => format!(
            "Fetching {}",
            short(host(field("url").unwrap_or(&t.summary)))
        ),
        "WebSearch" => format!(
            "Searching the web for {}",
            short(field("query").unwrap_or(&t.summary))
        ),
        "TodoWrite" => "Updating the plan".to_string(),
        tool => match tool
            .strip_prefix("mcp__")
            .and_then(|rest| rest.split_once("__"))
        {
            Some((server, name)) => format!("{}: {}", short(server), short(name)),
            None if t.summary.trim().is_empty() => format!("Running {}", short(tool)),
            None => format!("{} {}", short(tool), short(&t.summary)),
        },
    }
}

/// The NeedsYou headline: "Needs permission: Bash rm -rf build" or "Waiting for your input".
fn needs_headline(attention: Option<AttentionKind>, text: &str) -> String {
    let text = first_line(text);
    match attention {
        Some(AttentionKind::Permission) => match text.strip_prefix("Allow ") {
            // "Allow Bash: rm -rf build" reads "Needs permission: Bash rm -rf build".
            Some(what) if !what.trim().is_empty() => format!(
                "Needs permission: {}",
                truncate_chars(&what.replacen(": ", " ", 1), MAX_HEADLINE_CHARS)
            ),
            _ => "Needs your permission".to_string(),
        },
        Some(AttentionKind::Idle) | None => "Waiting for your input".to_string(),
        Some(AttentionKind::Other) if text.is_empty() => "Needs you".to_string(),
        Some(AttentionKind::Other) => truncate_chars(text, MAX_HEADLINE_CHARS),
    }
}

/// "Done in 4m 05s · 24 tools".
fn done_headline(took_ms: u64, tools: u32) -> String {
    let took = duration_words(took_ms);
    match tools {
        0 => format!("Done in {took}"),
        1 => format!("Done in {took} \u{b7} 1 tool"),
        n => format!("Done in {took} \u{b7} {n} tools"),
    }
}

/// A ticking clock: `m:ss`, or `h:mm:ss` from an hour.
pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// A finished duration in words: `42s`, `4m 05s`, `1h 02m`.
pub fn duration_words(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{}h {:02}m", s / 3600, (s / 60) % 60)
    }
}

/// The first non-empty line of `s`, trimmed.
fn first_line(s: &str) -> &str {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

/// The last component of a path (either separator).
fn file_name(path: &str) -> &str {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The host of a URL (`https://docs.rs/egui` → `docs.rs`).
fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    host.rsplit_once('@').map_or(host, |(_, h)| h)
}

/// The colour of a state (always paired with [`state_glyph`]'s shape).
pub fn state_color(kind: RunKind) -> Color32 {
    match kind {
        RunKind::Working => theme::STATE_WORKING,
        RunKind::NeedsYou => theme::STATE_NEEDS,
        RunKind::Done => theme::STATE_DONE,
        RunKind::Error => theme::STATE_ERROR,
        RunKind::Quiet => theme::STATE_QUIET,
        RunKind::Idle => theme::STATE_IDLE,
    }
}

/// The shape of a state; `spin` is the spinner's phase in turns.
pub fn state_glyph(kind: RunKind, spin: f32) -> StateGlyph {
    match kind {
        RunKind::Working => StateGlyph::Spinner { t: spin },
        RunKind::NeedsYou => StateGlyph::RoundSquare,
        RunKind::Done => StateGlyph::Check,
        RunKind::Error => StateGlyph::Triangle,
        RunKind::Quiet => StateGlyph::Clock,
        RunKind::Idle => StateGlyph::Dot,
    }
}

/// A state in words, for screen readers and tooltips.
pub fn kind_words(kind: RunKind) -> &'static str {
    match kind {
        RunKind::Working => "working",
        RunKind::NeedsYou => "needs you",
        RunKind::Done => "done",
        RunKind::Error => "error",
        RunKind::Quiet => "quiet",
        RunKind::Idle => "idle",
    }
}

/// The window title for a state: "GlassBox" when idle, else "Working · app — GlassBox",
/// "● Needs you · app (2) — GlassBox", ... (`urgent` > 1 adds the count).
pub fn window_title(kind: RunKind, project: &str, urgent: usize) -> String {
    let state = match kind {
        RunKind::Idle => return "GlassBox".to_string(),
        RunKind::NeedsYou => "\u{25cf} Needs you",
        RunKind::Working => "Working",
        RunKind::Done => "Done",
        RunKind::Error => "Error",
        RunKind::Quiet => "Quiet",
    };
    let count = if urgent > 1 {
        format!(" ({urgent})")
    } else {
        String::new()
    };
    let project = truncate_chars(project, 60);
    if project.is_empty() {
        format!("{state}{count} \u{2014} GlassBox")
    } else {
        format!("{state} \u{b7} {project}{count} \u{2014} GlassBox")
    }
}

/// Sends the window title only when it changes: on a new state kind, project or urgent count,
/// never because a timer ticked.
#[derive(Debug, Default)]
pub struct TitleTracker {
    last: Option<String>,
}

impl TitleTracker {
    /// The new title for `g`, or `None` if the window already shows it.
    pub fn update(&mut self, g: &Glance) -> Option<String> {
        let title = window_title(g.view.kind, &g.project, g.urgent);
        if self.last.as_deref() == Some(title.as_str()) {
            return None;
        }
        self.last = Some(title.clone());
        Some(title)
    }
}

/// The headline crossfade, kept in egui's memory per pill.
#[derive(Clone, Debug, Default)]
struct Fade {
    /// Identity of the current headline (digits ignored, so ticking numbers do not fade).
    key: u64,
    current: String,
    previous: Option<String>,
    /// egui time of the change, seconds.
    at: f64,
}

/// Identity of a headline for the crossfade: its text without ASCII digits.
fn headline_key(kind: RunKind, headline: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    kind.hash(&mut h);
    for c in headline.chars().filter(|c| !c.is_ascii_digit()) {
        c.hash(&mut h);
    }
    h.finish()
}

/// The timer as the pill shows it: none when the Quiet headline already says it; compact, the
/// digits only ("waiting 0:37" → "0:37").
fn pill_timer(g: &Glance, compact: bool) -> Option<&str> {
    let t = g.timer.as_deref()?;
    if compact {
        t.rsplit(' ').next()
    } else {
        (g.view.kind != RunKind::Quiet).then_some(t)
    }
}

/// The width the pill wants: its full content, or (compact) the glyph and timer.
pub fn pill_width(painter: &egui::Painter, g: &Glance, compact: bool) -> f32 {
    let num_w = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), theme::num(12.0), theme::DIM)
            .size()
            .x
    };
    let timer = pill_timer(g, compact).map_or(0.0, |t| num_w(t) + GAP);
    if compact {
        return PAD_L + 2.0 * GLYPH_R + timer + PAD_R;
    }
    let head = painter
        .layout_no_wrap(g.headline.clone(), theme::label(), theme::TEXT)
        .size()
        .x;
    let cost = g.cost.as_deref().map_or(0.0, |c| num_w(c) + GAP);
    PAD_L + 2.0 * GLYPH_R + GAP + head + 3.0 + timer + cost + PAD_R
}

/// Paints the state pill into `rect` (a [`theme::PILL_H`] capsule centred vertically) and
/// returns its response (click: [`crate::actions::UiAction::PillClicked`], hover: details).
/// `compact` shows the glyph and timer only.
pub fn paint_pill(
    ui: &mut egui::Ui,
    rect: Rect,
    g: &Glance,
    fx: &mut FrameCtx,
    compact: bool,
) -> Response {
    let id = ui.scope_id().with("now_pill");
    let h = theme::PILL_H.min(rect.height());
    let r = Rect::from_center_size(rect.center(), vec2(rect.width(), h));
    let resp = ui.interact(r, id, Sense::click());
    let label = format!("Claude state: {}. {}", kind_words(g.view.kind), g.headline);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    if !ui.is_rect_visible(r) || r.width() < 2.0 * GLYPH_R {
        return resp;
    }
    let color = state_color(g.view.kind);
    let radius = CornerRadius::same(theme::PILL_ROUNDING);
    if resp.hovered() {
        ui.painter().add(theme::ELEV_RAISED.as_shape(r, radius));
        ui.painter().rect_filled(r, radius, theme::PANEL);
    }
    let painter = ui.painter_at(r);
    painter.rect_filled(r, radius, theme::tint(color, theme::TINT_CHIP));
    painter.rect_stroke(
        r,
        radius,
        Stroke::new(1.0, theme::tint(color, 0.35)),
        StrokeKind::Inside,
    );

    // Glyph, with its motion: the spinner turns at 10 fps; "needs you" sends out three rings.
    let center = pos2(r.min.x + PAD_L + GLYPH_R, r.center().y);
    let spin = if fx.reduce_motion || g.settling {
        0.0
    } else {
        // Only the fractional part matters; taking it first keeps f32 precision.
        #[allow(clippy::cast_possible_truncation)]
        let t = fx.time_s.fract() as f32;
        t
    };
    match g.view.kind {
        RunKind::Working if !fx.reduce_motion && !g.settling => {
            fx.clock.want_in(Duration::ZERO, Class::Indicator)
        }
        RunKind::NeedsYou if !fx.reduce_motion => {
            let age = Duration::from_millis(fx.now_ms.saturating_sub(g.view.since_ms));
            if let Some(phase) = motion::pulse_phase(age) {
                let ring = GLYPH_R + 1.0 + phase * (h / 2.0 - GLYPH_R - 1.0);
                painter.circle_stroke(
                    center,
                    ring,
                    Stroke::new(1.5, theme::tint(color, 0.8 * (1.0 - phase))),
                );
                fx.clock.want_in(Duration::ZERO, Class::Arrival);
            }
        }
        _ => {}
    }
    theme::state_glyph(
        &painter,
        center,
        GLYPH_R,
        state_glyph(g.view.kind, spin),
        color,
    );

    // Numbers at the right: timer then cost; dropped (cost first) when the headline needs room.
    let mut right = r.max.x - PAD_R;
    let mut nums = Vec::new();
    // A narrow pill keeps the timer's digits only, leaving the headline more room.
    let timer = pill_timer(g, compact).map(|t| {
        if r.width() < NARROW_PILL_W {
            t.rsplit(' ').next().unwrap_or(t)
        } else {
            t
        }
    });
    let cost = g.cost.as_deref().filter(|_| !compact);
    let text_x = center.x + GLYPH_R + GAP;
    let min_head = if compact { 0.0 } else { 40.0 };
    for s in [cost, timer].into_iter().flatten() {
        let gal = painter.layout_no_wrap(s.to_owned(), theme::num(12.0), theme::DIM);
        if right - gal.size().x < text_x + min_head {
            continue;
        }
        right -= gal.size().x;
        nums.push((right, gal));
        right -= GAP;
    }
    for (x, gal) in nums {
        painter.galley(pos2(x, r.center().y - gal.size().y / 2.0), gal, theme::DIM);
    }
    if g.timer.is_some() {
        fx.clock.want_in(Duration::ZERO, Class::Ticker);
    }

    // Headline, crossfaded when it changes.
    if !compact {
        let avail = (right - text_x - 3.0).max(0.0);
        let key = headline_key(g.view.kind, &g.headline);
        let now = fx.time_s;
        let fade = ui.data_mut(|d| {
            let f = d.get_temp_mut_or_default::<Fade>(id);
            if f.key != key {
                let first = f.current.is_empty();
                f.previous = (!first).then(|| std::mem::take(&mut f.current));
                f.key = key;
                f.at = now;
            }
            f.current.clone_from(&g.headline);
            f.clone()
        });
        let t = if fx.reduce_motion {
            1.0
        } else {
            #[allow(clippy::cast_possible_truncation)]
            let t = ((now - fade.at) / CROSSFADE.as_secs_f64()).clamp(0.0, 1.0) as f32;
            t
        };
        if t < 1.0 {
            fx.clock.want_in(Duration::ZERO, Class::Arrival);
            if let Some(prev) = &fade.previous {
                headline(&painter, text_x, r.center().y, avail, prev, 1.0 - t);
            }
        }
        headline(&painter, text_x, r.center().y, avail, &g.headline, t);
    }

    resp.on_hover_ui(|ui| pill_tooltip(ui, g))
}

/// One ellipsised headline at `alpha`, left-centred at (`x`, `cy`).
fn headline(painter: &egui::Painter, x: f32, cy: f32, avail: f32, text: &str, alpha: f32) {
    if avail < 8.0 || alpha <= 0.0 {
        return;
    }
    let color = theme::TEXT.gamma_multiply(alpha);
    let mut job = LayoutJob::simple_singleline(text.to_owned(), theme::label(), color);
    job.wrap = TextWrapping::truncate_at_width(avail);
    let gal = painter.layout_job(job);
    painter.galley(pos2(x, cy - gal.size().y / 2.0), gal, color);
}

/// The pill's tooltip: the whole headline, the request or error, the plan step and the sessions.
fn pill_tooltip(ui: &mut egui::Ui, g: &Glance) {
    ui.set_max_width(340.0);
    ui.label(
        egui::RichText::new(&g.headline)
            .font(theme::label())
            .color(theme::TEXT),
    );
    if let Some(d) = g.detail.as_deref().filter(|d| *d != g.headline) {
        ui.label(egui::RichText::new(truncate_chars(d, 600)).color(theme::DIM));
    }
    if let Some((step, steps, doing)) = &g.plan {
        ui.label(
            egui::RichText::new(format!("Step {step}/{steps} \u{b7} {doing}")).color(theme::DIM),
        );
    }
    let nums: Vec<&str> = [g.timer.as_deref(), g.cost.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    if !nums.is_empty() {
        ui.label(
            egui::RichText::new(nums.join(" \u{b7} "))
                .font(theme::num(12.0))
                .color(theme::DIM),
        );
    }
    if g.sessions.len() > 1 {
        ui.add_space(4.0);
        let head = match g.urgent {
            0 => format!("{} sessions", g.sessions.len()),
            n => format!("{} sessions \u{b7} {n} need you", g.sessions.len()),
        };
        ui.label(
            egui::RichText::new(head)
                .font(theme::caption())
                .color(theme::FAINT),
        );
        for (project, kind) in &g.sessions {
            ui.label(
                egui::RichText::new(format!(
                    "{} \u{b7} {}",
                    truncate_chars(project, 40),
                    kind_words(*kind)
                ))
                .color(if kind.urgency() >= RunKind::Error.urgency() {
                    state_color(*kind)
                } else {
                    theme::DIM
                }),
            );
        }
    }
    ui.label(
        egui::RichText::new(match g.view.kind {
            RunKind::NeedsYou => "Click to acknowledge",
            RunKind::Working => "Click to jump to the running tool",
            _ => "",
        })
        .font(theme::caption())
        .color(theme::FAINT),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::event::{Event, EventKind, Origin};
    use serde_json::json;

    fn call(tool: &str, input: Value) -> ToolCall {
        ToolCall {
            id: "t1".into(),
            tool: tool.into(),
            summary: "summary".into(),
            input,
            session: SessionKey::new("s"),
            agent: None,
            origin: Origin::ClaudeCode,
            started_ms: 0,
            ended_ms: None,
            ok: None,
            output_preview: String::new(),
            duration_ms: None,
            diffstat: None,
            target_key: None,
            new_file: false,
        }
    }

    #[test]
    fn verb_target_for_each_tool_family() {
        let long = "cargo test --workspace --all-targets -- --nocapture --test-threads 1";
        let bash = verb_target(&call("Bash", json!({"command": long})), 0);
        assert!(bash.starts_with("Running cargo test"), "{bash}");
        assert_eq!(
            bash.chars().count(),
            "Running ".len() + MAX_TARGET_CHARS + 1
        );
        assert!(bash.ends_with('\u{2026}'));
        let mut edit = call("Edit", json!({"file_path": "C:\\src\\app.rs"}));
        assert_eq!(verb_target(&edit, 0), "Editing app.rs");
        edit.diffstat = Some((12, 3));
        assert_eq!(verb_target(&edit, 0), "Editing app.rs +12 \u{2212}3");
        let multi = call("MultiEdit", json!({"file_path": "/a/b/lib.rs"}));
        assert_eq!(verb_target(&multi, 0), "Editing lib.rs");
        assert_eq!(
            verb_target(&call("Write", json!({"file_path": "/x/new.md"})), 0),
            "Writing new.md"
        );
        assert_eq!(
            verb_target(&call("Read", json!({"file_path": "/x/main.rs"})), 0),
            "Reading main.rs"
        );
        assert_eq!(
            verb_target(&call("Grep", json!({"pattern": "TODO"})), 0),
            "Searching TODO"
        );
        assert_eq!(
            verb_target(&call("Glob", json!({"pattern": "**/*.rs"})), 0),
            "Searching **/*.rs"
        );
        assert_eq!(
            verb_target(&call("Task", json!({})), 3),
            "3 subagents working"
        );
        assert_eq!(
            verb_target(&call("Agent", json!({})), 1),
            "1 subagent working"
        );
        assert_eq!(
            verb_target(
                &call("WebFetch", json!({"url": "https://user@docs.rs/egui?x=1"})),
                0
            ),
            "Fetching docs.rs"
        );
        assert_eq!(
            verb_target(&call("mcp__github__create_issue", json!({})), 0),
            "github: create_issue"
        );
        assert_eq!(
            verb_target(&call("Frobnicate", json!({})), 0),
            "Frobnicate summary"
        );
        // A multi-byte command is cut on a character boundary.
        let wide = verb_target(&call("Bash", json!({"command": "é".repeat(100)})), 0);
        assert!(wide.ends_with('\u{2026}'));
    }

    fn push(m: &mut Model, ts: u64, kind: EventKind) {
        m.push(Event::new(
            ts,
            Origin::ClaudeCode,
            SessionKey::new("s"),
            kind,
        ));
    }

    #[test]
    fn working_without_a_running_tool_says_working() {
        let mut m = Model::new(1000);
        push(
            &mut m,
            1_000,
            EventKind::UserPrompt {
                text: "hello".into(),
            },
        );
        let g = build(&m, None, 6_000);
        assert_eq!(g.view.kind, RunKind::Working);
        assert_eq!(g.headline, "Working\u{2026}");
        assert!(!g.headline.to_lowercase().contains("thinking"));
        assert_eq!(g.timer.as_deref(), Some("0:05"));
        assert_eq!(g.running_tool, None);
    }

    #[test]
    fn an_mcp_turn_with_nothing_running_settles_without_a_timer() {
        let mut m = Model::new(1000);
        let mcp = |id: &str, end: bool| {
            let session = SessionKey::new("mcp:1");
            let kind = if end {
                EventKind::ToolEnd {
                    id: id.into(),
                    tool: "scene_apply".into(),
                    ok: true,
                    output_preview: String::new(),
                    duration_ms: None,
                }
            } else {
                EventKind::ToolStart {
                    id: id.into(),
                    tool: "scene_apply".into(),
                    summary: String::new(),
                    input: json!({}),
                }
            };
            Event::new(1_000, Origin::McpClient, session, kind)
        };
        m.push(mcp("a", false));
        let running = build(&m, None, 1_500);
        assert_eq!(running.view.kind, RunKind::Working);
        assert!(!running.settling);
        assert!(running.timer.is_some());
        m.push(mcp("a", true));
        let settling = build(&m, None, 2_000);
        assert_eq!(settling.view.kind, RunKind::Working);
        assert!(settling.settling);
        assert_eq!(settling.timer, None);
    }

    #[test]
    fn timer_formatting() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(37_400), "0:37");
        assert_eq!(clock(245_000), "4:05");
        assert_eq!(clock(3_600_000 + 62_000), "1:01:02");
        assert_eq!(duration_words(42_000), "42s");
        assert_eq!(duration_words(245_000), "4m 05s");
        assert_eq!(duration_words(3_720_000), "1h 02m");
        assert_eq!(done_headline(245_000, 24), "Done in 4m 05s \u{b7} 24 tools");
        assert_eq!(done_headline(9_000, 1), "Done in 9s \u{b7} 1 tool");
    }

    #[test]
    fn cost_is_omitted_without_usage() {
        let mut m = Model::new(1000);
        push(
            &mut m,
            1_000,
            EventKind::UserPrompt {
                text: "hello".into(),
            },
        );
        assert!(m.usage_series().is_empty());
        let g = build(&m, None, 2_000);
        assert_eq!(g.cost, None);
    }

    #[test]
    fn needs_you_headlines() {
        assert_eq!(
            needs_headline(Some(AttentionKind::Permission), "Allow Bash: rm -rf build"),
            "Needs permission: Bash rm -rf build"
        );
        assert_eq!(
            needs_headline(
                Some(AttentionKind::Permission),
                "Claude needs your permission"
            ),
            "Needs your permission"
        );
        assert_eq!(
            needs_headline(Some(AttentionKind::Idle), "Waiting for your input"),
            "Waiting for your input"
        );
    }

    #[test]
    fn idle_model_listens() {
        let g = build(&Model::new(10), None, 5_000);
        assert_eq!(g.view.kind, RunKind::Idle);
        assert_eq!(g.headline, "Listening");
        assert_eq!(g.timer, None);
        assert_eq!(g.cost, None);
    }

    fn glance(kind: RunKind, project: &str, urgent: usize, timer: &str) -> Glance {
        Glance {
            view: RunStateView {
                kind,
                since_ms: 0,
                text: String::new(),
                tools: 0,
                failed: 0,
                session: SessionKey::new("s"),
            },
            urgent,
            attention: None,
            headline: format!("headline {timer}"),
            detail: None,
            timer: Some(timer.into()),
            cost: None,
            plan: None,
            running_tool: None,
            took_ms: None,
            settling: false,
            project: project.into(),
            sessions: Vec::new(),
        }
    }

    #[test]
    fn title_only_changes_on_kind_or_label_change() {
        let mut t = TitleTracker::default();
        assert_eq!(
            t.update(&glance(RunKind::Working, "app", 0, "0:01"))
                .as_deref(),
            Some("Working \u{b7} app \u{2014} GlassBox")
        );
        assert_eq!(
            t.update(&glance(RunKind::Working, "app", 0, "0:02")),
            None,
            "a ticking timer keeps the title"
        );
        assert_eq!(
            t.update(&glance(RunKind::NeedsYou, "app", 2, "0:03"))
                .as_deref(),
            Some("\u{25cf} Needs you \u{b7} app (2) \u{2014} GlassBox")
        );
        assert_eq!(t.update(&glance(RunKind::NeedsYou, "app", 2, "0:04")), None);
        assert_eq!(
            t.update(&glance(RunKind::NeedsYou, "site", 2, "0:05"))
                .as_deref(),
            Some("\u{25cf} Needs you \u{b7} site (2) \u{2014} GlassBox")
        );
        assert_eq!(
            t.update(&glance(RunKind::Idle, "site", 0, "")).as_deref(),
            Some("GlassBox")
        );
        assert_eq!(t.update(&glance(RunKind::Idle, "other", 0, "")), None);
        assert_eq!(window_title(RunKind::Done, "", 0), "Done \u{2014} GlassBox");
    }

    #[test]
    fn headline_key_ignores_ticking_digits() {
        assert_eq!(
            headline_key(RunKind::Quiet, "No events for 1:30"),
            headline_key(RunKind::Quiet, "No events for 1:31")
        );
        assert_ne!(
            headline_key(RunKind::Working, "Running npm test"),
            headline_key(RunKind::Working, "Reading app.rs")
        );
    }

    #[test]
    fn helpers_are_utf8_safe() {
        assert_eq!(file_name("C:\\dir\\ファイル.rs"), "ファイル.rs");
        assert_eq!(file_name("/a/b/"), "b");
        assert_eq!(host("example.com/path"), "example.com");
        assert_eq!(first_line("\n  second line\nthird"), "second line");
    }
}
