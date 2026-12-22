//! Activity panel: the story of each prompt, newest card first.
//!
//! A card opens with the prompt, then (once a long turn ends) a verified receipt and Claude's
//! reply, then the turn's rows in reading order: tool calls (subagents grouped under the `Task`
//! that started them, runs of reads and scene edits merged), Claude's prose rendered as Markdown,
//! MCP messages and status lines, and a "Worked 4m 12s · …" footer. Older finished cards fold to
//! their header and footer.
//!
//! Success is quiet (a faint check, a mono duration and a hairline duration bar); failures are
//! loud (a red rail, a red wash and the line that explains them) and stay visible in folded
//! cards. A doom loop pins a banner above the feed, Claude's plan sits below it, `E` / `Shift+E`
//! walk the failed rows and `[` / `]` the cards.
//!
//! Clicking a row selects it for the inspector; `j` / `k` move the selection. The feed follows
//! the live edge until it pauses (the user scrolled away, selected a row or rests the pointer on
//! it): it then holds the row at the top of the view in place while rows land above it, and a
//! "↑ 37 new · Resume" pill leads back. Rows that land while it follows ease in with a wash.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, CornerRadius, FontId, Galley, Rect, Sense, Stroke, Vec2, pos2, vec2};
use glassbox_core::event::{EventKind, Level, SessionKey};
use glassbox_core::layout::PanelId;
use glassbox_core::loopwatch::{self, LoopAlert, LoopKind, ProblemIndex, Thresholds};
use glassbox_core::model::{
    Model, RunKind, Speaker, TerminalEntry, ToolCall, TranscriptEntry, Turn, UsageTotals,
};
use glassbox_core::normalize::truncate_chars;
use glassbox_core::provider::ToolKind;
use glassbox_core::testparse::{self, TestSummary};
use serde_json::Value;

use crate::actions::UiAction;
use crate::glance;
use crate::md;
use crate::motion::{self, Class, FrameCtx};
use crate::settings::Density;
use crate::theme;

/// Most feed items (the oldest cards are dropped first).
pub const MAX_ROWS: usize = 300;
/// Lines shown for collapsed transcript entries.
const COLLAPSED_LINES: usize = 3;
/// Running tools older than this stop spinning (their end was probably lost); the model's own
/// limit, so a session's run state stops reading as working at the same moment.
pub use glassbox_core::model::SPIN_LIMIT_MS;
/// Largest pretty-printed input shown in the inspector.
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
/// Narrowest summary kept beside a research chip (about a dozen characters).
const CHIP_SUMMARY_MIN_W: f32 = 80.0;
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
/// Shortest run of same-family successful calls merged into one row.
const MIN_RUN: usize = 3;
/// A finished turn gets a receipt when it lasted at least this long.
pub const RECEIPT_MIN_MS: u64 = 30_000;
/// A finished card folds this long after a newer turn of its session started.
const AUTO_COLLAPSE_MS: u64 = 10_000;
/// Usage reported this long after a turn ended still counts for it.
const USAGE_GRACE_MS: u64 = 60_000;
/// Receipts hide in feeds narrower than this.
const RECEIPT_MIN_W: f32 = 300.0;
/// Indent of a subagent's calls and of an expanded merged row's calls.
const CHILD_INDENT: f32 = 16.0;
/// Bound on remembered per-card and per-row toggles.
const MAX_TOGGLES: usize = 256;
/// Laid-out Markdown entries kept.
const MD_CACHE_LEN: usize = 64;
/// Characters of a reply laid out while collapsed, and when expanded.
const COLLAPSED_CHARS: usize = 4_000;
const EXPANDED_CHARS: usize = 20_000;
/// Longest prompt shown when its header is expanded.
const MAX_PROMPT_CHARS: usize = 4_000;
/// Opacity of the card's fills (header bubbles, prompt bubbles, code chips) in HUD mode.
const HUD_FILL: f32 = 0.55;
/// Failures listed in a copied turn summary.
const MAX_COPIED_FAILURES: usize = 10;
/// Resting the pointer on the feed this long pauses the live tail.
const HOVER_PAUSE: Duration = Duration::from_millis(300);
/// Most item pitches remembered for anchoring the paused view.
const MAX_PITCHES: usize = 512;
/// How far a landing row slides down into place.
const ARRIVAL_SLIDE: f32 = 6.0;
/// The landing wash with Reduce Motion: a static tint this long.
const REDUCED_WASH: Duration = Duration::from_secs(1);
/// The burst rule: this many arrivals within [`BURST_WINDOW`], or more than [`BURST_RATE`] in a
/// second, and only the newest row animates.
const BURST_COUNT: usize = 4;
const BURST_WINDOW: Duration = Duration::from_millis(250);
const BURST_RATE: usize = 30;
/// Height of the "N new · Resume" pill.
const RESUME_PILL_H: f32 = 24.0;
/// Height of the band fading the rows behind the Resume pill.
const RESUME_FADE_H: f32 = 32.0;

/// The turn a card shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TurnRef {
    /// `turns[i]` of the slice the feed was built from.
    Turn(usize),
    /// What a session did before its first known turn (everything, for a session without turns).
    Earlier(SessionKey),
}

/// The family of a run-length merged row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeKind {
    /// Consecutive `scene_apply` calls.
    Scene,
    /// Consecutive `Read`, `Grep` and `Glob` calls.
    Explore,
}

/// One feed item. Tool, transcript and event indices refer to the model the feed was built from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedItem {
    /// The prompt that opens a card.
    TurnHeader { turn: TurnRef },
    /// The end-of-turn receipt of `turns[turn]` (or, while it runs, its "needs you" line).
    Receipt { turn: usize },
    /// `model.tool_calls()[i]`.
    Tool(usize),
    /// Three or more consecutive successful calls of one family, shown as one row.
    Merged {
        kind: MergeKind,
        tools: Vec<usize>,
        label: String,
    },
    /// A subagent (`session.agents[agent_idx]`), the `Task` call that started it (if known) and
    /// its calls, oldest first; `hidden` older calls were left out for [`MAX_ROWS`].
    AgentGroup {
        session: SessionKey,
        agent_idx: usize,
        parent_tool: Option<usize>,
        children: Vec<usize>,
        hidden: usize,
    },
    /// The first row of a card too long for [`MAX_ROWS`]: `count` older entries are not shown.
    Trimmed { count: usize },
    /// `model.transcript()[i]`.
    Transcript(usize),
    /// `model.events()[i]` (MCP message or status line).
    Event(usize),
    /// The card's closing line ("Worked 4m 12s · 24 tools · …").
    TurnFooter { turn: TurnRef },
}

impl FeedItem {
    /// Rows the item takes against [`MAX_ROWS`].
    fn weight(&self) -> usize {
        match self {
            FeedItem::AgentGroup { children, .. } => 1 + children.len(),
            _ => 1,
        }
    }
}

/// A built feed: cards newest first, each `TurnHeader … TurnFooter`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Feed {
    pub items: Vec<FeedItem>,
    /// Shown below the feed when older items were dropped for [`MAX_ROWS`].
    pub note: Option<String>,
}

/// Cache key: the feed is rebuilt only when the model, the filter, the failures-only mode, the
/// density (merges are a Comfortable-density feature) or the palette (cards keep colours) changes.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct RowsKey {
    last_seq: u64,
    events: usize,
    tools: usize,
    transcript: usize,
    turns: usize,
    filter: Option<SessionKey>,
    replay: Option<u64>,
    /// Key of the loop whose failures alone are shown.
    failures_only: Option<u64>,
    density: Density,
    /// [`theme::epoch`]: receipts and monograms store the colours they were built with.
    theme: u64,
}

/// The turns a feed for `filter` shows, oldest first.
pub fn feed_turns<'m>(model: &'m Model, filter: Option<&SessionKey>) -> Vec<&'m Turn> {
    model
        .turns()
        .iter()
        .filter(|t| filter.is_none_or(|f| *f == t.session))
        .collect()
}

/// The merge family of a tool call, if it has one: reading a file or searching files explore
/// ([`explored`]); GlassBox scene calls make a scene run.
fn merge_kind(t: &ToolCall) -> Option<MergeKind> {
    if explored(t).is_some() {
        return Some(MergeKind::Explore);
    }
    (tool_look(&t.tool).name == "Scene").then_some(MergeKind::Scene)
}

/// What a read-kind call of the explore family looked at: `None` for a search (`Grep`, `Glob`,
/// or any call by `pattern`), else the file a read names (`file_path`). A call with neither
/// (`LS` lists a folder, `NotebookRead` reads a notebook) is not explored: it keeps its own row.
#[allow(
    clippy::option_option,
    reason = "outer: in the family; inner: the file read"
)]
fn explored(t: &ToolCall) -> Option<Option<&str>> {
    if t.kind != ToolKind::Read {
        return None;
    }
    if matches!(t.tool.as_str(), "Grep" | "Glob") || t.input.get("pattern").is_some() {
        return Some(None);
    }
    t.input.get("file_path").and_then(Value::as_str).map(Some)
}

/// `n` and the noun, singular or plural.
fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The title bar's counts: `1 tool`, `12 tools · 2 running`; nothing without tool calls.
fn title_counts(tools: usize, running: usize) -> String {
    match (tools, running) {
        (0, _) => String::new(),
        (_, 0) => plural(tools, "tool", "tools"),
        _ => format!("{} · {running} running", plural(tools, "tool", "tools")),
    }
}

/// The label of a merged run: `Scene ×8 · 23 ops`, `Explored 6 files · 2 searches`.
fn merged_label(kind: MergeKind, calls: &[&ToolCall]) -> String {
    match kind {
        MergeKind::Scene => {
            let scenes: Vec<&&ToolCall> = calls
                .iter()
                .filter(|t| merge_kind(t) == Some(MergeKind::Scene))
                .collect();
            let ops: usize = scenes
                .iter()
                .filter_map(|t| t.input.get("ops").and_then(Value::as_array))
                .map(Vec::len)
                .sum();
            let mut s = format!("Scene \u{d7}{}", scenes.len());
            if ops > 0 {
                s.push_str(&format!(" · {}", plural(ops, "op", "ops")));
            }
            s
        }
        MergeKind::Explore => {
            let files: HashSet<&str> = calls.iter().filter_map(|t| explored(t)?).collect();
            let searches = calls
                .iter()
                .filter(|t| explored(t).is_some_and(|f| f.is_none()))
                .count();
            let mut parts = Vec::new();
            if !files.is_empty() {
                parts.push(plural(files.len(), "file", "files"));
            }
            if searches > 0 {
                parts.push(plural(searches, "search", "searches"));
            }
            format!("Explored {}", parts.join(" · "))
        }
    }
}

/// Replaces runs of [`MIN_RUN`] or more consecutive successful same-family calls with one
/// [`FeedItem::Merged`]; anything else (a failed or running call included) breaks a run, except
/// GlassBox narration (`status_note`) between two scene calls, which joins the scene run (it shows
/// when the run is expanded).
fn merge_runs(items: Vec<FeedItem>, model: &Model) -> Vec<FeedItem> {
    let calls = model.tool_calls();
    let family_of = |i: usize| {
        calls
            .get(i)
            .filter(|t| t.ok == Some(true))
            .and_then(merge_kind)
    };
    let narration = |i: usize| {
        calls
            .get(i)
            .is_some_and(|t| t.ok == Some(true) && tool_look(&t.tool).narration)
    };
    let flush = |out: &mut Vec<FeedItem>, run: &mut Vec<usize>, kind: Option<MergeKind>| {
        let run = std::mem::take(run);
        let members = run.iter().filter(|i| family_of(**i) == kind).count();
        match kind {
            Some(kind) if members >= MIN_RUN => {
                let ts: Vec<&ToolCall> = run.iter().filter_map(|i| calls.get(*i)).collect();
                out.push(FeedItem::Merged {
                    kind,
                    label: merged_label(kind, &ts),
                    tools: run,
                });
            }
            _ => out.extend(run.into_iter().map(FeedItem::Tool)),
        }
    };
    let mut out = Vec::with_capacity(items.len());
    let mut run = Vec::new();
    // Narration after the run's last scene call: it joins the run only if another one follows.
    let mut pending = Vec::new();
    let mut kind = None;
    for item in items {
        let tool = match &item {
            FeedItem::Tool(i) => Some(*i),
            _ => None,
        };
        match (tool, tool.and_then(family_of)) {
            (Some(i), Some(k)) if kind == Some(k) => {
                run.append(&mut pending);
                run.push(i);
            }
            (Some(i), None) if kind == Some(MergeKind::Scene) && narration(i) => pending.push(i),
            (Some(i), Some(k)) => {
                flush(&mut out, &mut run, kind);
                out.extend(pending.drain(..).map(FeedItem::Tool));
                run.push(i);
                kind = Some(k);
            }
            _ => {
                flush(&mut out, &mut run, kind);
                out.extend(pending.drain(..).map(FeedItem::Tool));
                kind = None;
                out.push(item);
            }
        }
    }
    flush(&mut out, &mut run, kind);
    out.extend(pending.into_iter().map(FeedItem::Tool));
    out
}

/// Whether `turn` gets a receipt item: once it ended after at least [`RECEIPT_MIN_MS`], or while
/// it runs (for the "needs you" line).
fn receipt_due(turn: &Turn) -> bool {
    turn.end_ms
        .is_none_or(|e| e.saturating_sub(turn.prompt_ts) >= RECEIPT_MIN_MS)
}

/// Builds the feed from `model` (for `filter`) and its `turns` ([`feed_turns`]): one card per
/// turn, newest first, chronological inside, capped at [`MAX_ROWS`] items by dropping the oldest
/// cards. Items before a session's first turn form an "Earlier" card. `merge_runs` merges runs of
/// same-family calls ([`MergeKind`]).
#[allow(clippy::too_many_lines)]
pub fn build_feed(
    model: &Model,
    filter: Option<&SessionKey>,
    turns: &[&Turn],
    merge: bool,
) -> Feed {
    let keep = |s: &SessionKey| filter.is_none_or(|f| f == s);
    // Each session's turns by start: (prompt_ts, prompt_seq, index into `turns`).
    let mut starts: HashMap<&SessionKey, Vec<(u64, u64, usize)>> = HashMap::new();
    for (k, t) in turns.iter().enumerate() {
        if keep(&t.session) {
            starts
                .entry(&t.session)
                .or_default()
                .push((t.prompt_ts, t.prompt_seq, k));
        }
    }
    for v in starts.values_mut() {
        v.sort_unstable();
    }
    // The card of something that happened at `ts` (event sequence number `seq`): the latest
    // turn that started before it. Events of the same millisecond (a replay sent back to back)
    // are ordered by their sequence number.
    let card_of = |s: &SessionKey, ts: u64, seq: u64| -> TurnRef {
        starts
            .get(s)
            .and_then(|v| {
                let p = v.partition_point(|e| (e.0, e.1) <= (ts, seq));
                p.checked_sub(1).map(|i| TurnRef::Turn(v[i].2))
            })
            .unwrap_or_else(|| TurnRef::Earlier(s.clone()))
    };
    // Each card's entries: (timestamp, sequence number, insertion order, item).
    type Entries = Vec<(u64, u64, usize, FeedItem)>;
    let mut cards: HashMap<TurnRef, Entries> = HashMap::new();
    for v in starts.values() {
        for (_, _, k) in v {
            cards.insert(TurnRef::Turn(*k), Vec::new());
        }
    }
    let mut order = 0usize;
    let mut put =
        |cards: &mut HashMap<TurnRef, Entries>, card: TurnRef, (ts, seq): (u64, u64), item| {
            order += 1;
            cards.entry(card).or_default().push((ts, seq, order, item));
        };

    // Subagents: each `Task` call that ran one ([`Model::agent_parents`]: named by its result, else
    // matched by time) holds its group; the rest get a group of their own.
    let calls = model.tool_calls();
    let mut children_of: HashMap<(&SessionKey, &str), Vec<usize>> = HashMap::new();
    for (i, t) in calls.iter().enumerate() {
        if let Some(a) = &t.agent
            && keep(&t.session)
        {
            children_of
                .entry((&t.session, a.as_str()))
                .or_default()
                .push(i);
        }
    }
    let mut claimed: HashSet<(&SessionKey, usize)> = HashSet::new();
    let mut group_of_task: HashMap<usize, usize> = HashMap::new();
    for (key, s) in model.sessions() {
        if !keep(key) || s.agents.is_empty() {
            continue;
        }
        for (k, parent) in model.agent_parents(key).into_iter().enumerate() {
            if let Some(i) = parent {
                claimed.insert((key, k));
                group_of_task.insert(i, k);
            }
        }
    }
    let group = |session: &SessionKey, k: usize, parent: Option<usize>| {
        let id = model
            .sessions()
            .get(session)
            .and_then(|s| s.agents.get(k))
            .map_or("", |a| a.id.as_str());
        let mut children = children_of.get(&(session, id)).cloned().unwrap_or_default();
        children.sort_by_key(|i| (calls[*i].started_ms, *i));
        FeedItem::AgentGroup {
            session: session.clone(),
            agent_idx: k,
            parent_tool: parent,
            children,
            hidden: 0,
        }
    };
    // Calls of a known subagent live in its group.
    let grouped = |t: &ToolCall| {
        t.agent.as_ref().is_some_and(|a| {
            model
                .sessions()
                .get(&t.session)
                .is_some_and(|s| s.agents.iter().any(|n| n.id == *a))
        })
    };
    for (i, t) in calls.iter().enumerate() {
        if !keep(&t.session) || grouped(t) {
            continue;
        }
        let card = card_of(&t.session, t.started_ms, t.start_seq);
        let item = match group_of_task.get(&i) {
            Some(k) => group(&t.session, *k, Some(i)),
            None => FeedItem::Tool(i),
        };
        put(&mut cards, card, (t.started_ms, t.start_seq), item);
    }
    for (key, s) in model.sessions() {
        if !keep(key) {
            continue;
        }
        for (k, a) in s.agents.iter().enumerate() {
            if !claimed.contains(&(key, k)) {
                put(
                    &mut cards,
                    card_of(key, a.started_ms, a.started_seq),
                    (a.started_ms, a.started_seq),
                    group(key, k, None),
                );
            }
        }
    }
    for (i, e) in model.transcript().iter().enumerate() {
        if !keep(&e.session) {
            continue;
        }
        let card = card_of(&e.session, e.ts_ms, e.seq);
        // A prompt shows in its card's header.
        let prompt = e.speaker == Speaker::User
            && matches!(&card, TurnRef::Turn(k) if turns[*k].prompt_seq == e.seq && !turns[*k].implicit);
        if !prompt {
            put(&mut cards, card, (e.ts_ms, e.seq), FeedItem::Transcript(i));
        }
    }
    // GlassBox narration arrives both as a `status_note` tool call and as a status line: show
    // it once (as the tool row, which carries its state).
    let narrated: HashSet<&str> = calls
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
            put(
                &mut cards,
                card_of(&e.session, e.ts_ms, e.seq),
                (e.ts_ms, e.seq),
                FeedItem::Event(i),
            );
        }
    }

    // Newest card first: turns by start, "Earlier" cards by their latest entry.
    let mut order_keys: Vec<(u64, u64, TurnRef)> = cards
        .iter()
        .map(|(r, v)| match r {
            TurnRef::Turn(k) => (turns[*k].prompt_ts, turns[*k].prompt_seq, r.clone()),
            TurnRef::Earlier(_) => (v.iter().map(|e| e.0).max().unwrap_or(0), 0, r.clone()),
        })
        .collect();
    order_keys.sort_by_key(|k| std::cmp::Reverse((k.0, k.1)));
    let mut feed = Feed::default();
    let mut used = 0usize;
    for (shown, (_, _, card)) in order_keys.into_iter().enumerate() {
        let mut entries = cards.remove(&card).unwrap_or_default();
        entries.sort_by_key(|e| (e.0, e.1, e.2));
        let mut body: Vec<FeedItem> = entries.into_iter().map(|e| e.3).collect();
        if merge {
            body = merge_runs(body, model);
        }
        let mut head = vec![FeedItem::TurnHeader { turn: card.clone() }];
        if let TurnRef::Turn(k) = card
            && receipt_due(turns[k])
        {
            head.push(FeedItem::Receipt { turn: k });
            // A finished turn's reply reads right under its receipt.
            if turns[k].end_ms.is_some()
                && let Some(p) = body.iter().rposition(|it| {
                    matches!(it, FeedItem::Transcript(i)
                        if model.transcript().get(*i).is_some_and(|e| e.speaker == Speaker::Assistant))
                })
            {
                head.push(body.remove(p));
            }
        }
        let weight = |items: &[FeedItem]| items.iter().map(FeedItem::weight).sum::<usize>();
        let fixed = weight(&head) + 1;
        let budget = MAX_ROWS.saturating_sub(used);
        let full = fixed + weight(&body) > budget;
        if full {
            if shown > 0 {
                feed.note = Some(format!(
                    "Showing the newest {}",
                    plural(shown, "turn", "turns")
                ));
                break;
            }
            // The newest card alone is too long: keep its newest rows, behind a row that says
            // how many older ones are left out.
            trim_oldest(&mut body, budget.saturating_sub(fixed));
        }
        used += fixed + weight(&body);
        feed.items.extend(head);
        feed.items.extend(body);
        feed.items.push(FeedItem::TurnFooter { turn: card });
        if full {
            break;
        }
    }
    feed
}

/// Cuts the oldest items of a card's `body` so that it weighs at most `room`, behind one
/// [`FeedItem::Trimmed`] row. A subagent group cut in the middle keeps its header and its newest
/// calls.
fn trim_oldest(body: &mut Vec<FeedItem>, room: usize) {
    let total: usize = body.iter().map(FeedItem::weight).sum();
    if total <= room {
        return;
    }
    // Room left for kept items, after the `Trimmed` row.
    let mut left = room.saturating_sub(1);
    let mut cut = body.len();
    while let Some(w) = cut.checked_sub(1).map(|k| body[k].weight()) {
        if w > left {
            break;
        }
        left -= w;
        cut -= 1;
    }
    let mut count: usize = body[..cut].iter().map(FeedItem::weight).sum();
    // The item that straddles the cut: a group keeps its header and as many newest calls as fit.
    if let Some(k) = cut.checked_sub(1)
        && left >= 2
        && let FeedItem::AgentGroup {
            children, hidden, ..
        } = &mut body[k]
    {
        let drop = children.len().saturating_sub(left - 1);
        children.drain(..drop);
        *hidden += drop;
        count = count.saturating_sub(1 + children.len());
        cut = k;
    }
    body.drain(..cut);
    if count > 0 {
        body.insert(0, FeedItem::Trimmed { count });
    }
}

/// The key of a card: its prompt's sequence number, or (for an "Earlier" card) a hash of the
/// session with the top bit set.
fn card_key(turn: &TurnRef, turns: &[&Turn]) -> u64 {
    match turn {
        TurnRef::Turn(k) => turns.get(*k).map_or(0, |t| t.prompt_seq),
        TurnRef::Earlier(s) => {
            let mut h = DefaultHasher::new();
            s.hash(&mut h);
            h.finish() | (1 << 63)
        }
    }
}

/// A turn's duration for receipts: `4:51`, `1:02:03`.
fn receipt_clock(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// A turn's duration for footers: `42s`, `4m 12s`, `1h 05m`.
fn worked_duration(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{}h {:02}m", s / 3600, (s / 60) % 60)
    }
}

/// `Worked 4m 12s`, or nothing for a turn under a second (no zeros in a footer).
fn worked_part(took_ms: u64) -> Option<String> {
    (took_ms >= 1_000).then(|| format!("Worked {}", worked_duration(took_ms)))
}

/// A token count, short: `850`, `18.2k`, `1.4M`.
fn tokens_short(n: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let f = n as f64;
    if n < 1_000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}k", f / 1_000.0)
    } else {
        format!("{:.1}M", f / 1_000_000.0)
    }
}

/// `3 files +86 −19`, or `None` without files.
fn files_text(files: &[(String, u32, u32)], parens: bool) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let added: u32 = files.iter().map(|f| f.1).fold(0, u32::saturating_add);
    let removed: u32 = files.iter().map(|f| f.2).fold(0, u32::saturating_add);
    let n = plural(files.len(), "file", "files");
    Some(if parens {
        format!("{n} (+{added} \u{2212}{removed})")
    } else {
        format!("{n} +{added} \u{2212}{removed}")
    })
}

/// The footer's figures after the duration: tools, files, agents, then tokens and cost when
/// `usage` has points. Zeros are left out.
fn footer_parts(
    tools: u32,
    files: &[(String, u32, u32)],
    agents: u32,
    usage: &UsageTotals,
) -> Vec<String> {
    let mut parts = Vec::new();
    if tools > 0 {
        parts.push(plural(tools as usize, "tool", "tools"));
    }
    parts.extend(files_text(files, false));
    if agents > 0 {
        parts.push(plural(agents as usize, "agent", "agents"));
    }
    parts.extend(tokens_part(usage));
    if usage.requests > 0 && usage.cost_usd >= 0.005 {
        parts.push(format!("~${:.2}", usage.cost_usd));
    }
    parts
}

/// `~18.2k tok`, when `usage` has points with tokens.
fn tokens_part(usage: &UsageTotals) -> Option<String> {
    let tok = usage.input_tokens.saturating_add(usage.output_tokens);
    (usage.requests > 0 && tok > 0).then(|| format!("~{} tok", tokens_short(tok)))
}

/// What clicking a receipt segment does.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SegAction {
    /// Show the first changed file (its path) in the code and files panels.
    Files(String),
    /// Jump to the first failed call (its id).
    Failed(String),
    /// Show the terminal at the test command (its call id).
    Tests(String),
}

/// One `·`-separated segment of a receipt.
#[derive(Clone, Debug, PartialEq)]
struct Seg {
    text: String,
    color: Color32,
    action: Option<SegAction>,
}

/// How a finished turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Done,
    /// Its last call failed loudly.
    Failed,
    /// Its last call was interrupted.
    Stopped,
}

/// A finished turn's receipt.
#[derive(Clone, Debug, PartialEq)]
struct Receipt {
    outcome: Outcome,
    segments: Vec<Seg>,
}

impl Receipt {
    /// The whole line, as text.
    fn line(&self) -> String {
        self.segments
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// What a receipt is made of besides the turn.
struct ReceiptInput<'a> {
    /// How the turn's last call ended ([`turn_outcome`]).
    outcome: Outcome,
    /// Loud failures and the first one's call id.
    failed: u32,
    first_failed: Option<&'a str>,
    /// The newest test summary of the turn and its call id.
    tests: Option<(TestSummary, String)>,
    usage: &'a UsageTotals,
}

/// The receipt of a turn that ended after at least [`RECEIPT_MIN_MS`]: `Done in 4:51 · 7 files
/// (+214 −38) · 24 tools (1 failed) · 3 agents · ~$0.31 · tests 3/3 pass`.
fn receipt(turn: &Turn, input: &ReceiptInput<'_>) -> Option<Receipt> {
    let end = turn.end_ms?;
    let took = end.saturating_sub(turn.prompt_ts);
    if took < RECEIPT_MIN_MS {
        return None;
    }
    let seg = |text: String, color: Color32, action: Option<SegAction>| Seg {
        text,
        color,
        action,
    };
    let (head, color) = match input.outcome {
        Outcome::Done => (format!("Done in {}", receipt_clock(took)), *theme::TEXT),
        Outcome::Failed => (format!("Failed after {}", receipt_clock(took)), *theme::ERR),
        Outcome::Stopped => (
            format!("Stopped after {}", receipt_clock(took)),
            *theme::DIM,
        ),
    };
    let mut segments = vec![seg(head, color, None)];
    if let Some(text) = files_text(&turn.files, true) {
        let first = turn.files.first().map(|f| SegAction::Files(f.0.clone()));
        segments.push(seg(text, *theme::DIM, first));
    }
    if turn.tools > 0 {
        let mut text = plural(turn.tools as usize, "tool", "tools");
        if input.failed > 0 {
            text.push_str(&format!(" ({} failed)", input.failed));
        }
        let (color, action) = match input.first_failed.filter(|_| input.failed > 0) {
            Some(id) => (*theme::ERR, Some(SegAction::Failed(id.to_owned()))),
            None => (*theme::DIM, None),
        };
        segments.push(seg(text, color, action));
    }
    if turn.agents > 0 {
        segments.push(seg(
            plural(turn.agents as usize, "agent", "agents"),
            *theme::DIM,
            None,
        ));
    }
    if input.usage.requests > 0 && input.usage.cost_usd >= 0.005 {
        segments.push(seg(
            format!("~${:.2}", input.usage.cost_usd),
            *theme::DIM,
            None,
        ));
    }
    if let Some((t, id)) = &input.tests {
        let (text, color) = if t.failed > 0 {
            (
                format!("tests {}/{} failed", t.failed, t.total()),
                *theme::ERR,
            )
        } else {
            (format!("tests {}/{} pass", t.passed, t.total()), *theme::OK)
        };
        segments.push(seg(text, color, Some(SegAction::Tests(id.clone()))));
    }
    Some(Receipt {
        outcome: input.outcome,
        segments,
    })
}

/// How a finished turn ended: stopped when the user interrupted it (`Turn::interrupted`), else by
/// its latest finished call (of `calls`, indices into the model's calls), when the turn's last
/// call failed (`Turn::last_error`). A failure that is not loud ([`FailInfo`]) counts as done, an
/// interrupted call as stopped.
fn turn_outcome(
    turn: &Turn,
    model: &Model,
    calls: &[usize],
    fails: &HashMap<usize, FailInfo>,
) -> Outcome {
    if turn.interrupted {
        return Outcome::Stopped;
    }
    if turn.last_error.is_none() {
        return Outcome::Done;
    }
    let last = calls
        .iter()
        .filter_map(|i| model.tool_calls().get(*i).map(|t| (*i, t)))
        .filter(|(_, t)| t.ok.is_some())
        .max_by_key(|(i, t)| (t.ended_ms.unwrap_or(t.started_ms), *i));
    match last {
        Some((i, t)) if t.ok == Some(false) => match fails.get(&i) {
            Some(f) if f.interrupted => Outcome::Stopped,
            Some(f) if !f.loud => Outcome::Done,
            _ => Outcome::Failed,
        },
        Some(_) => Outcome::Done,
        // The last call was cut for MAX_ROWS: trust the model.
        None => Outcome::Failed,
    }
}

/// The Markdown summary a receipt's copy button puts on the clipboard: the prompt, the outcome
/// line, the changed files and the failures with their first error line.
fn receipt_markdown(
    prompt: &str,
    outcome: &str,
    files: &[(String, u32, u32)],
    failures: &[(String, String)],
) -> String {
    let mut s = String::new();
    let prompt = prompt.trim();
    if !prompt.is_empty() {
        s.push_str(&format!("**Prompt:** {}\n\n", prompt.replace('\n', " ")));
    }
    s.push_str(outcome);
    s.push('\n');
    if !files.is_empty() {
        s.push_str("\n**Files**\n");
        for (path, a, r) in files {
            s.push_str(&format!("- `{path}` +{a} \u{2212}{r}\n"));
        }
    }
    if !failures.is_empty() {
        s.push_str("\n**Failures**\n");
        for (tool, line) in failures {
            if line.is_empty() {
                s.push_str(&format!("- {tool}\n"));
            } else {
                s.push_str(&format!("- {tool}: {line}\n"));
            }
        }
    }
    s
}

/// The newest test summary among the turn's shell commands, and its call id.
fn turn_tests(model: &Model, turn: &Turn) -> Option<(TestSummary, String)> {
    let end = turn.end_ms.unwrap_or(u64::MAX);
    model
        .terminal()
        .iter()
        .rev()
        .filter(|e| {
            e.session == turn.session && e.started_ms >= turn.prompt_ts && e.started_ms <= end
        })
        .find_map(|e| testparse::parse(&e.stdout, &e.stderr).map(|t| (t, e.id.clone())))
}

/// How a failed call shows in the feed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FailInfo {
    /// A real failure (red rail and error line), not an interrupted command or the expected
    /// non-zero exit of `grep`-like commands.
    loud: bool,
    /// The user interrupted the command.
    interrupted: bool,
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
    let interrupted = term.is_some_and(|e| e.interrupted);
    let quiet = interrupted || command.is_some_and(|c| loopwatch::expected_nonzero(c, exit));
    FailInfo {
        loud: !quiet,
        interrupted,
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

/// Median durations per tool, cached by (model `first_seq` and `last_seq`, filter).
#[derive(Default)]
struct ToolStats {
    key: Option<(u64, u64, Option<SessionKey>)>,
    medians: HashMap<String, u64>,
}

impl ToolStats {
    /// Recomputes the medians if the model or the filter changed; returns whether it did.
    fn update(&mut self, model: &Model, filter: Option<&SessionKey>) -> bool {
        let key = (model.first_seq(), model.last_seq(), filter.cloned());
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

/// Formats a duration compactly ("850 ms", "2.4 s", "3m 05s", "56h 07m").
pub fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        #[allow(clippy::cast_precision_loss)]
        let s = ms as f64 / 1000.0;
        format!("{s:.1} s")
    } else if ms < 3_600_000 {
        format!("{}m {:02}s", ms / 60_000, (ms / 1000) % 60)
    } else {
        format!("{}h {:02}m", ms / 3_600_000, (ms / 60_000) % 60)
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

/// Local time of day of a Unix timestamp in ms to the second, e.g. `14:03:27` (or
/// `14:03:27 UTC` where the local zone is unknown).
pub(crate) fn clock_hms(ms: u64) -> String {
    match local_hms(ms) {
        Some((h, m, s, _)) => format!("{h:02}:{m:02}:{s:02}"),
        None => {
            let day_s = (ms / 1000) % 86_400;
            format!(
                "{:02}:{:02}:{:02} UTC",
                day_s / 3600,
                (day_s / 60) % 60,
                day_s % 60
            )
        }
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

/// macOS and Linux: the system zone (`TZ`, else `/etc/localtime`), with the daylight saving rule
/// of that date. jiff reads the zone file itself, so there is no `localtime_r` (and none of its
/// races with `setenv`); it caches the zone and notices when it changes.
#[cfg(unix)]
fn local_hms(ms: u64) -> Option<(u16, u16, u16, u16)> {
    let tz = jiff::tz::TimeZone::try_system().ok()?;
    local_hms_in(ms, &tz)
}

/// [`local_hms`] in a given zone.
#[cfg(unix)]
fn local_hms_in(ms: u64, tz: &jiff::tz::TimeZone) -> Option<(u16, u16, u16, u16)> {
    let ts = jiff::Timestamp::from_millisecond(i64::try_from(ms).ok()?).ok()?;
    hms_at_offset(ms, tz.to_offset(ts).seconds())
}

/// Elsewhere the tooltip shows UTC.
#[cfg(not(any(windows, unix)))]
fn local_hms(_ms: u64) -> Option<(u16, u16, u16, u16)> {
    None
}

/// (hour, minute, second, millisecond) of a Unix timestamp in ms at a UTC offset in seconds.
#[cfg(any(unix, test))]
fn hms_at_offset(ms: u64, offset_s: i32) -> Option<(u16, u16, u16, u16)> {
    let local_ms = i64::try_from(ms)
        .ok()?
        .checked_add(i64::from(offset_s) * 1000)?;
    let day_ms = local_ms.rem_euclid(86_400_000);
    Some((
        u16::try_from(day_ms / 3_600_000).ok()?,
        u16::try_from((day_ms / 60_000) % 60).ok()?,
        u16::try_from((day_ms / 1000) % 60).ok()?,
        u16::try_from(day_ms % 1000).ok()?,
    ))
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

/// `once`, `2 times`.
pub(crate) fn times(n: u32) -> String {
    if n == 1 {
        "once".to_owned()
    } else {
        format!("{n} times")
    }
}

/// What a loop alert says, in its kind's words: `npm test has failed 3 times in a row`,
/// `a / b keep failing in turn (2 cycles)`, `main.rs: an edit undid an earlier one`, `main.rs: edits undid each other 3 times`.
pub(crate) fn loop_message(kind: LoopKind, label: &str, count: u32) -> String {
    match kind {
        LoopKind::Repeat => format!("{label} has failed {} in a row", times(count)),
        LoopKind::Alternate => format!(
            "{label} keep failing in turn ({})",
            plural(count as usize, "cycle", "cycles")
        ),
        LoopKind::Revert if count <= 1 => format!("{label}: an edit undid an earlier one"),
        LoopKind::Revert => format!("{label}: edits undid each other {}", times(count)),
    }
}

/// The loop banner's message.
fn banner_text(alert: &LoopAlert, since_ms: u64, cost_usd: Option<f64>) -> String {
    let mut s = format!(
        "{} · {}",
        loop_message(alert.kind, &alert.label, alert.count),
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
        // What happened n times, in the loop's own words.
        let (long, short) = match alert.kind {
            LoopKind::Repeat => (
                format!("failed {n}\u{d7} in a row"),
                format!("failed {n}\u{d7}"),
            ),
            LoopKind::Alternate => (
                format!("failing in turn {n}\u{d7}"),
                format!("in turn {n}\u{d7}"),
            ),
            LoopKind::Revert => (format!("reverted {n}\u{d7}"), format!("reverted {n}\u{d7}")),
        };
        BannerText {
            full: banner_text(alert, since_ms, cost_usd),
            label: alert.label.clone(),
            details: [
                format!("{long} · {t}{cost}"),
                format!("{short} · {t}{cost}"),
                format!("{short} · {t}"),
            ],
            tail: format!(" {short} · {t}"),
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

/// A card's facts, worked out when the feed is rebuilt.
#[derive(Clone, Debug)]
struct Card {
    turn: TurnRef,
    /// [`card_key`]: keys the fold toggle, the height animation and the receipt's arrival.
    key: u64,
    session: SessionKey,
    /// Indices of the card's header and footer in the items.
    start: usize,
    end: usize,
    /// When the turn started and ended (`None` for an "Earlier" card, and while it runs).
    start_ms: Option<u64>,
    end_ms: Option<u64>,
    /// When the session's next turn started.
    newer_start: Option<u64>,
    /// The full prompt (bounded); empty for implicit turns and "Earlier" cards.
    prompt: String,
    implicit: bool,
    /// The session's newest turn.
    current: bool,
    /// Loud failures among the card's rows.
    failed: u32,
    /// The footer's figures after the duration ([`footer_parts`]).
    footer: Vec<String>,
    /// The token figure ([`tokens_part`]): all a footer shows under a receipt, which has the rest.
    tokens: Option<String>,
    receipt: Option<Receipt>,
    /// The receipt's Markdown summary.
    copy: String,
    /// The session's monogram and colour (All-sessions view with several sessions).
    monogram: Option<(String, Color32)>,
}

impl Card {
    /// Whether the card folds on its own: it finished and a newer turn of its session started at
    /// least [`AUTO_COLLAPSE_MS`] before `now_ms`.
    fn auto_folded(&self, now_ms: u64) -> bool {
        let finished = match self.turn {
            TurnRef::Turn(_) => self.end_ms.is_some(),
            TurnRef::Earlier(_) => true,
        };
        finished
            && self
                .newer_start
                .is_some_and(|s| now_ms >= s.saturating_add(AUTO_COLLAPSE_MS))
    }
}

/// Key of a laid-out reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct MdKey {
    /// Hash of the session.
    session: u64,
    /// The reply's [`TranscriptEntry::seq`]: two replies of the same length in the same
    /// millisecond are still two replies.
    seq: u64,
    len: usize,
    /// Layout width in 8px steps.
    width8: u32,
    /// The whole reply (expanded) or its head (collapsed).
    full: bool,
    /// Pixels per point (galleys are rasterised for one scale).
    ppp: u32,
    /// HUD mode (code chips are translucent).
    hud: bool,
    /// The colours and font atlas it was laid out with ([`theme::epoch`]).
    epoch: u64,
}

impl MdKey {
    /// The key of `t` laid out `width` wide.
    fn new(t: &TranscriptEntry, width: f32, full: bool, ppp: f32, hud: bool) -> MdKey {
        let mut h = DefaultHasher::new();
        t.session.hash(&mut h);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let width8 = (width / 8.0).floor().max(1.0) as u32;
        MdKey {
            session: h.finish(),
            seq: t.seq,
            len: t.text.len(),
            width8,
            full,
            ppp: ppp.to_bits(),
            hud,
            epoch: theme::epoch(),
        }
    }
}

/// Laid-out replies, least recently used first, and the heights of drawn transcript rows (so a
/// row outside the view is skipped without laying it out).
#[derive(Default)]
struct MdCache {
    entries: VecDeque<(MdKey, Arc<Vec<md::MdBlock>>)>,
    /// Height of each drawn transcript row, by its key at the row's outer width.
    rows: HashMap<MdKey, f32>,
}

impl MdCache {
    /// The laid-out Markdown of `t` at `width` (rounded down to 8px), cached.
    fn get(
        &mut self,
        painter: &egui::Painter,
        t: &TranscriptEntry,
        width: f32,
        full: bool,
        hud: bool,
    ) -> Arc<Vec<md::MdBlock>> {
        let key = MdKey::new(t, width, full, painter.pixels_per_point(), hud);
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == key)
            && let Some(hit) = self.entries.remove(pos)
        {
            let blocks = hit.1.clone();
            self.entries.push_back(hit);
            return blocks;
        }
        let limit = if full {
            EXPANDED_CHARS
        } else {
            COLLAPSED_CHARS
        };
        #[allow(clippy::cast_precision_loss)]
        let w = key.width8 as f32 * 8.0;
        let blocks = Arc::new(md::layout(
            painter,
            &md::parse(&truncate_chars(&t.text, limit)),
            w,
            *theme::TEXT,
            if hud {
                theme::tint(theme::TEXT, theme::TINT_WASH)
            } else {
                *theme::SURFACE_3
            },
        ));
        self.entries.push_back((key, blocks.clone()));
        while self.entries.len() > MD_CACHE_LEN {
            self.entries.pop_front();
        }
        blocks
    }
}

/// Measured heights of a card's body: everything, and the rows a folded card keeps.
#[derive(Clone, Copy, Debug, Default)]
struct BodyHeights {
    full: Option<f32>,
    pinned: Option<f32>,
}

/// The test results of ended turns, by the turn's card and its end (a turn can be reopened and end
/// again).
type TestsCache = HashMap<(u64, Option<u64>), Option<(TestSummary, String)>>;

/// State of the activity panel.
#[derive(Default)]
pub struct ActivityView {
    key: RowsKey,
    items: Vec<FeedItem>,
    cards: Vec<Card>,
    /// Shown below the feed when older items were dropped.
    note: Option<String>,
    /// Failure facts of the feed's failed calls, by tool index.
    fails: HashMap<usize, FailInfo>,
    /// Failure facts by (session, call id), kept across rebuilds once settled.
    fail_cache: HashMap<(SessionKey, String), FailInfo>,
    /// Loud failed rows, top to bottom: (item index, call id).
    failed_rows: Vec<(usize, String)>,
    /// Expanded replies, by (session, timestamp).
    expanded: HashSet<(String, u64)>,
    /// Cards the user folded (`false`) or unfolded (`true`), by card key.
    card_open: HashMap<u64, bool>,
    /// Cards whose prompt shows in full.
    prompt_open: HashSet<u64>,
    /// Merged rows shown expanded, by their first call's id.
    merged_open: HashSet<String>,
    /// Subagent groups the user folded, by group id.
    groups_closed: HashSet<String>,
    /// Body heights measured in the last frames, by card key.
    body_h: HashMap<u64, BodyHeights>,
    /// When each card's receipt first showed (it slides in once).
    receipt_seen: HashMap<u64, Instant>,
    /// Test summaries of finished turns, by card key (parsing output is not free).
    tests_cache: TestsCache,
    md: MdCache,
    stats: ToolStats,
    problems: ProblemIndex,
    /// Each item's top, relative to the top of the scrolled content, in the last frame.
    row_y: Vec<f32>,
    /// Each card header's top, likewise.
    header_y: Vec<f32>,
    /// Scroll offset and content height in the last frame.
    scroll_y: f32,
    content_h: f32,
    /// A scroll offset to apply next frame (`[` / `]`).
    scroll_set: Option<f32>,
    /// The user scrolled away from the live edge ([`live_edge`]); the view stays put.
    unfollowed: bool,
    /// Until when scrolling is a jump's animation, not the user (it never resumes following).
    nav_until: Option<Instant>,
    /// A scroll offset to apply next frame to keep the live edge in view.
    follow_to: Option<f32>,
    /// The failed call `E` last moved to.
    cursor: Option<String>,
    /// Call to scroll into view while drawing.
    scroll_to: Option<String>,
    /// Call to unfold (its card, group or merged row) before drawing.
    reveal: Option<String>,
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
    /// Stable keys of the items ([`item_keys`]), for anchoring the paused view.
    item_keys: Vec<u64>,
    /// Each item key's pitch (its top to the next item's top) as last drawn.
    pitches: HashMap<u64, f32>,
    /// The tool rows drawn last frame, top to bottom, with their tops: what `j` / `k` walk.
    tool_rows: Vec<(String, f32)>,
    /// The feed's keys apply ([`nav_allowed`]), as of the last draw.
    hot: bool,
    /// Call to scroll into view without centring it (a keyboard selection).
    scroll_near: Option<String>,
    /// The live edge's offset and the view's height in the last frame (where Resume goes).
    edge_target: f32,
    view_h: f32,
    /// The live tail.
    tail: LiveTail,
    /// Failed web searches and page reads name their failure in plain English on their chips
    /// (`research.friendly_errors`), as the Research panel does. Set by the view each frame.
    pub friendly_errors: bool,
    /// The view of this feed takes its window's keys, and no dialog, menu or popup owns them:
    /// the feed's keys then apply wherever the pointer is (while no widget has the keyboard
    /// focus). Set by the view each frame.
    pub keys_ok: bool,
}

/// The live tail: whether the feed follows the live edge, what arrived while it did not, and the
/// rows landing while it does.
#[derive(Default)]
struct LiveTail {
    /// Last sequence number looked at (`None`: not yet, or in a replay).
    seen_seq: Option<u64>,
    /// Rows (tool calls and prompts) that arrived while paused.
    new_rows: usize,
    /// When the pointer came to rest over the feed.
    hover_since: Option<Instant>,
    /// The user resumed with the pointer over the feed: resting on it pauses again only after it
    /// leaves.
    hover_suppressed: bool,
    /// The selection the user resumed over (it no longer pauses the feed).
    resumed_over: Option<String>,
    /// The item at the top of the view while paused: its key, its top and the scroll offset.
    anchor: Option<(u64, f32, f32)>,
    /// An offset that puts the anchor back where it was, for the next pass.
    anchor_set: Option<f32>,
    /// Glide to the live edge (Resume) with egui's scroll animation.
    glide: bool,
    /// Tool calls landing (sliding in, then washed), by id, and when they landed.
    arrivals: HashMap<String, Instant>,
    /// Landings in the last second (the burst rule).
    recent: VecDeque<Instant>,
    /// Calls that just succeeded (their check pops), by id.
    completions: HashMap<String, Instant>,
    /// The feed was paused in the last frame.
    paused: bool,
    /// When (wall clock) the feed paused: cards fold on their own only as of then, so a card
    /// the user is reading does not fold under them.
    paused_since_ms: Option<u64>,
}

/// Whether landings at `recent` make a burst at `now` ([`BURST_COUNT`] within [`BURST_WINDOW`],
/// or more than [`BURST_RATE`] in the last second): then only the newest row animates.
fn is_burst(recent: &VecDeque<Instant>, now: Instant) -> bool {
    let within = |d: Duration| {
        recent
            .iter()
            .filter(|t| now.saturating_duration_since(**t) <= d)
            .count()
    };
    within(BURST_WINDOW) >= BURST_COUNT || within(Duration::from_secs(1)) > BURST_RATE
}

/// The pill that leads back to the live edge: `↑ 37 new · Resume`, or `↑ Resume` with nothing
/// new; `↓` when the edge is `below` the view (a running card grows down past it).
fn new_pill_text(new: usize, below: bool) -> String {
    let arrow = if below { '\u{2193}' } else { '\u{2191}' };
    if new == 0 {
        format!("{arrow} Resume")
    } else {
        format!("{arrow} {new} new \u{b7} Resume")
    }
}

/// The [`item_keys`] key of the tool call `t`'s own row.
fn tool_row_key(t: &ToolCall) -> u64 {
    let mut h = DefaultHasher::new();
    ("t", &t.session, &t.id).hash(&mut h);
    h.finish()
}

/// How many of the rows in `items` (keyed by `keys`, see [`item_keys`]) are new since the feed
/// was keyed `old`: tool rows, merged rows and folded agent groups, and turn headers (a prompt).
/// A merged row that took over its first call's row is not new.
fn fresh_rows(old: &HashSet<u64>, items: &[FeedItem], keys: &[u64], model: &Model) -> usize {
    items
        .iter()
        .zip(keys)
        .filter(|(item, key)| {
            !old.contains(key)
                && match item {
                    FeedItem::Tool(_)
                    | FeedItem::AgentGroup { .. }
                    | FeedItem::TurnHeader { .. } => true,
                    FeedItem::Merged { tools, .. } => tools
                        .first()
                        .and_then(|i| model.tool_calls().get(*i))
                        .is_none_or(|t| !old.contains(&tool_row_key(t))),
                    _ => false,
                }
        })
        .count()
}

/// The offset that keeps the paused view's `anchor` (its key, its top and the offset then) in
/// place when the items are now `keys`, each `pitches` high (`guess` for one not measured yet):
/// rows inserted above it move the offset down by exactly their height.
fn anchored_offset(
    keys: &[u64],
    pitches: &HashMap<u64, f32>,
    (key, top, offset): (u64, f32, f32),
    guess: f32,
) -> Option<f32> {
    let i = keys.iter().position(|k| *k == key)?;
    let y: f32 = keys[..i]
        .iter()
        .map(|k| pitches.get(k).copied().unwrap_or(guess))
        .sum();
    Some((offset + y - top).max(0.0))
}

/// The item at the top of the view at `offset` (the last one starting at or above it, else the
/// first) and its top.
fn first_visible(keys: &[u64], row_y: &[f32], offset: f32) -> Option<(u64, f32)> {
    let n = keys.len().min(row_y.len());
    let k = row_y[..n]
        .iter()
        .rposition(|y| *y <= offset + 0.5)
        .unwrap_or(0);
    Some((*keys.get(k)?, *row_y.get(k)?))
}

/// The selection after a `j` (`forward`) or `k` over the tool rows `order`: the next or previous
/// row (staying at the ends), or without a selection (or one no longer drawn) the row at
/// `first_in_view`.
fn step_selection(
    order: &[String],
    current: Option<&str>,
    forward: bool,
    first_in_view: usize,
) -> Option<String> {
    let at = current.and_then(|c| order.iter().position(|id| id == c));
    let k = match at {
        Some(k) if forward => (k + 1).min(order.len().saturating_sub(1)),
        Some(k) => k.saturating_sub(1),
        None => first_in_view.min(order.len().saturating_sub(1)),
    };
    order.get(k).cloned()
}

/// A stable key for each item (it survives rebuilds that move the item): what the paused view
/// anchors to.
fn item_keys(items: &[FeedItem], cards: &[Card], model: &Model) -> Vec<u64> {
    let mut card_of = vec![0u64; items.len()];
    for c in cards {
        for k in card_of.iter_mut().take(c.end + 1).skip(c.start) {
            *k = c.key;
        }
    }
    let calls = model.tool_calls();
    items
        .iter()
        .enumerate()
        .map(|(k, item)| {
            let mut h = DefaultHasher::new();
            let card = card_of.get(k).copied().unwrap_or(0);
            match item {
                FeedItem::TurnHeader { .. } => ("h", card).hash(&mut h),
                FeedItem::Receipt { .. } => ("r", card).hash(&mut h),
                FeedItem::TurnFooter { .. } => ("f", card).hash(&mut h),
                FeedItem::Trimmed { .. } => ("x", card).hash(&mut h),
                FeedItem::Tool(i) => {
                    if let Some(t) = calls.get(*i) {
                        return tool_row_key(t);
                    }
                }
                FeedItem::Merged { tools, .. } => {
                    if let Some(t) = tools.first().and_then(|i| calls.get(*i)) {
                        ("m", &t.session, &t.id).hash(&mut h);
                    }
                }
                FeedItem::AgentGroup {
                    session,
                    agent_idx,
                    parent_tool,
                    ..
                } => ("g", group_id(model, session, *agent_idx, *parent_tool)).hash(&mut h),
                FeedItem::Transcript(i) => {
                    if let Some(t) = model.transcript().get(*i) {
                        ("s", &t.session, t.seq).hash(&mut h);
                    }
                }
                FeedItem::Event(i) => {
                    if let Some(e) = model.events().get(*i) {
                        ("e", e.seq).hash(&mut h);
                    }
                }
            }
            h.finish()
        })
        .collect()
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
pub(crate) fn middle_ellipsis(
    painter: &egui::Painter,
    text: &str,
    font: &FontId,
    max_w: f32,
) -> String {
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

/// Whether a tool's summary is the file path its input names (whatever characters it holds).
fn is_path_tool(tool: &str) -> bool {
    matches!(
        tool,
        "Write" | "Edit" | "MultiEdit" | "Read" | "NotebookRead" | "NotebookEdit" | "LS"
    )
}

/// The largest `k` in `1..=n` for which `fits(k)` holds, `fits` holding for every `k` below one
/// that holds.
fn longest_fit(n: usize, fits: impl Fn(usize) -> bool) -> Option<usize> {
    if n == 0 || !fits(1) {
        return None;
    }
    let (mut lo, mut hi) = (1, n);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    Some(lo)
}

/// `path` cut from the left at a separator so that it `fits`, keeping the whole file name and
/// as much of its folders as fit (`…/src/main.rs`). `None` when even `…/main.rs` does not fit.
/// A binary search over the separators: O(log n) measures for a path of n folders.
fn elide_path(path: &str, fits: impl Fn(&str) -> bool) -> Option<String> {
    let seps: Vec<usize> = path
        .char_indices()
        .filter(|(i, c)| matches!(c, '/' | '\\') && *i + 1 < path.len())
        .map(|(i, _)| i)
        .collect();
    // `cut(k)` keeps the last `k` separators: the larger `k`, the longer the text.
    let cut = |k: usize| format!("\u{2026}{}", &path[seps[seps.len() - k]..]);
    longest_fit(seps.len(), |k| fits(&cut(k))).map(cut)
}

/// A URL shortened to fit: without its scheme, then its host and last path segment
/// (`example.com/…/page.html`). `None` when neither fits.
fn elide_url(url: &str, fits: impl Fn(&str) -> bool) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    if fits(rest) {
        return Some(rest.to_owned());
    }
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let path = path.split(['?', '#']).next().unwrap_or("");
    let last = path.rsplit('/').find(|s| !s.is_empty());
    let candidates = match last {
        Some(last) => vec![
            format!("{host}/\u{2026}/{last}"),
            format!("\u{2026}/{last}"),
        ],
        None => vec![host.to_owned()],
    };
    candidates.into_iter().find(|c| fits(c))
}

fn is_url(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

/// A row's `summary` of a `tool` call fitted to `max_w`: a path keeps its file name
/// (`…/dir/file.ext`, the file name cut in its middle when even that is too wide), a URL its host
/// and last segment. Other text is returned as it is, for the caller to cut at the end.
pub(crate) fn fit_summary(
    painter: &egui::Painter,
    tool: &str,
    summary: &str,
    font: &FontId,
    max_w: f32,
) -> String {
    let fits = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
            <= max_w
    };
    if fits(summary) {
        return summary.to_owned();
    }
    if is_url(summary) {
        return elide_url(summary, fits).unwrap_or_else(|| {
            let rest = summary.split_once("://").map_or(summary, |(_, r)| r);
            middle_ellipsis(painter, rest, font, max_w)
        });
    }
    if is_path_tool(tool) || is_path(summary) {
        return fit_path(painter, summary, font, max_w);
    }
    summary.to_owned()
}

/// A file path fitted to `max_w`, keeping its file name (`…/dir/file.ext`; the file name cut in
/// its middle when even that is too wide).
pub(crate) fn fit_path(painter: &egui::Painter, path: &str, font: &FontId, max_w: f32) -> String {
    let fits = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
            <= max_w
    };
    if fits(path) {
        return path.to_owned();
    }
    elide_path(path, fits).unwrap_or_else(|| {
        let name = path
            .rsplit(['/', '\\'])
            .find(|s| !s.is_empty())
            .unwrap_or(path);
        middle_ellipsis(painter, name, font, max_w)
    })
}

/// A tool's display name fitted to `max_w`: an MCP name (`server · tool`) gives up its server's
/// characters first and always keeps the tool's (`claude-in-c… · navigate`, then `navigate`).
pub(crate) fn fit_tool_name(
    painter: &egui::Painter,
    name: &str,
    font: &FontId,
    max_w: f32,
) -> String {
    let fits = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
            <= max_w
    };
    elide_server(name, fits)
}

/// [`fit_tool_name`] with a measure of its own.
fn elide_server(name: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(name) {
        return name.to_owned();
    }
    let Some((server, tool)) = name.split_once(" \u{b7} ") else {
        return name.to_owned();
    };
    let chars: Vec<char> = server.chars().collect();
    let cut = |k: usize| {
        let head: String = chars[..k].iter().collect();
        format!("{head}\u{2026} \u{b7} {tool}")
    };
    match longest_fit(chars.len().saturating_sub(1), |k| fits(&cut(k))) {
        Some(k) => cut(k),
        None => tool.to_owned(),
    }
}

impl ActivityView {
    /// Test hook: the feed's scroll offset as of its last draw.
    #[cfg(test)]
    pub(crate) fn test_scroll_y(&self) -> f32 {
        self.scroll_y
    }

    /// Clears cached rows and selections.
    pub fn reset(&mut self) {
        *self = ActivityView::default();
    }

    /// The model the feed draws took another's place (a chat's history read again, numbered
    /// after the old one): nothing in it counts as just arrived. What the user unfolded,
    /// scrolled to and dismissed stays.
    pub fn model_replaced(&mut self) {
        self.tail = LiveTail::default();
    }

    /// Scrolls the feed to the call `id` and flashes its row (from `JumpToTool`), unfolding
    /// whatever hides it.
    pub fn jump_to(&mut self, id: &str) {
        if self.failures_only.is_some() && !self.failed_rows.iter().any(|(_, f)| f == id) {
            self.failures_only = None;
        }
        self.scroll_to = Some(id.to_owned());
        self.reveal = Some(id.to_owned());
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

    /// Rebuilds the feed and its facts. With `loop_of`, only that loop's loud failures show,
    /// newest first and without cards.
    fn rebuild(
        &mut self,
        model: &Model,
        filter: Option<&SessionKey>,
        loop_of: Option<&LoopAlert>,
        merge: bool,
    ) {
        let terms: HashMap<(&SessionKey, &str), &TerminalEntry> = model
            .terminal()
            .iter()
            .map(|e| ((&e.session, e.id.as_str()), e))
            .collect();
        let term_of = |t: &ToolCall| terms.get(&(&t.session, t.id.as_str())).copied();
        let mut cache = HashMap::new();
        let mut fails = HashMap::new();
        for (i, t) in model.tool_calls().iter().enumerate() {
            if t.ok != Some(false) || !filter.is_none_or(|f| *f == t.session) {
                continue;
            }
            let key = (t.session.clone(), t.id.clone());
            let info = match self.fail_cache.remove(&key) {
                Some(f) if f.settled => f,
                _ => failure_info(t, term_of(t)),
            };
            fails.insert(i, info.clone());
            cache.insert(key, info);
        }
        self.fail_cache = cache;
        if let Some(a) = loop_of {
            self.items = model
                .tool_calls()
                .iter()
                .enumerate()
                .rev()
                .filter(|(i, t)| fails.get(i).is_some_and(|f| f.loud) && in_loop(t, term_of(t), a))
                .map(|(i, _)| FeedItem::Tool(i))
                .take(MAX_ROWS)
                .collect();
            self.cards.clear();
            self.note = None;
        } else {
            let turns = feed_turns(model, filter);
            let feed = build_feed(model, filter, &turns, merge);
            if self.tests_cache.len() > MAX_TOGGLES {
                self.tests_cache.clear();
            }
            self.cards = make_cards(
                model,
                filter,
                &turns,
                &feed.items,
                &fails,
                &mut self.tests_cache,
            );
            self.items = feed.items;
            self.note = feed.note;
        }
        let loud = |i: usize| fails.get(&i).is_some_and(|f| f.loud);
        let id_of = |i: usize| model.tool_calls().get(i).map(|t| t.id.clone());
        let mut failed_rows = Vec::new();
        for (k, item) in self.items.iter().enumerate() {
            match item {
                FeedItem::Tool(i) if loud(*i) => failed_rows.extend(id_of(*i).map(|id| (k, id))),
                FeedItem::AgentGroup {
                    parent_tool,
                    children,
                    ..
                } => {
                    for i in parent_tool.iter().chain(children) {
                        if loud(*i) {
                            failed_rows.extend(id_of(*i).map(|id| (k, id)));
                        }
                    }
                }
                _ => {}
            }
        }
        self.failed_rows = failed_rows;
        self.fails = fails;
        self.item_keys = item_keys(&self.items, &self.cards, model);
    }

    /// Unfolds the card, group or merged row that hides the call [`Self::reveal`] names.
    fn apply_reveal(&mut self, model: &Model) {
        let Some(id) = self.reveal.take() else {
            return;
        };
        let is = |i: &usize| model.tool_calls().get(*i).is_some_and(|t| t.id == id);
        for card in &self.cards {
            for item in self.items.get(card.start..card.end).unwrap_or_default() {
                let found = match item {
                    FeedItem::Tool(i) => is(i),
                    FeedItem::Merged { tools, .. } => {
                        let hit = tools.iter().any(is);
                        if hit
                            && let Some(first) =
                                tools.first().and_then(|i| model.tool_calls().get(*i))
                        {
                            self.merged_open.insert(first.id.clone());
                        }
                        hit
                    }
                    FeedItem::AgentGroup {
                        parent_tool,
                        children,
                        session,
                        agent_idx,
                        ..
                    } => {
                        let hit = parent_tool.iter().chain(children).any(is);
                        if hit {
                            self.groups_closed.remove(&group_id(
                                model,
                                session,
                                *agent_idx,
                                *parent_tool,
                            ));
                        }
                        hit
                    }
                    _ => false,
                };
                if found {
                    if self.card_open.len() >= MAX_TOGGLES {
                        self.card_open.clear();
                    }
                    self.card_open.insert(card.key, true);
                    return;
                }
            }
        }
    }

    /// The failed row `E` (forward) or `Shift+E` (back) moves to: after (before) the last one it
    /// moved to, else the first below (last above) the top of the view; wraps around.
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

    /// Where `]` (forward) or `[` (back) scrolls: the next card header below (above) the top of
    /// the view.
    fn next_header(&self, forward: bool) -> Option<f32> {
        let top = self.scroll_y;
        if forward {
            self.header_y.iter().copied().find(|y| *y > top + 2.0)
        } else {
            self.header_y.iter().copied().rev().find(|y| *y < top - 2.0)
        }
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
            turns: model.turns().len(),
            filter: filter.cloned(),
            replay,
            failures_only: self.failures_only,
            density: fx.density,
            theme: theme::epoch(),
        };
        let rebuilt = key != self.key;
        // Rows that new data put in the feed (not a new filter, mode or density): what the
        // paused feed's pill counts.
        let mut fresh = 0;
        if rebuilt {
            let same_view = replay.is_none()
                && key.filter == self.key.filter
                && key.failures_only == self.key.failures_only
                && key.density == self.key.density
                && self.key.replay.is_none();
            let old: HashSet<u64> = if same_view {
                self.item_keys.iter().copied().collect()
            } else {
                HashSet::new()
            };
            let loop_of = alert.as_ref().filter(|_| self.failures_only.is_some());
            self.rebuild(model, filter, loop_of, !compact);
            if !old.is_empty() {
                fresh = fresh_rows(&old, &self.items, &self.item_keys, model);
            }
            self.key = key;
        }
        // The live tail: paused or following, and what landed since the last frame.
        let live = replay.is_none();
        let now = fx.clock.now();
        self.hot = nav_allowed(ui, content, self.keys_ok);
        let hovered = ui.rect_contains_pointer(content);
        let mut paused = live && self.pause_state(hovered, fx);
        if paused && self.hot && resume_key(ui) {
            self.resume(fx.selected, hovered, fx.reduce_motion);
            paused = false;
        }
        self.scan(model, filter, live, !paused, fresh, now);
        self.tail.paused = paused;
        self.tail.paused_since_ms = if paused {
            Some(self.tail.paused_since_ms.unwrap_or(now_ms))
        } else {
            None
        };

        // Counts and the density toggle in the title bar.
        let (mut tools, mut running) = (0usize, 0usize);
        for t in model
            .tool_calls()
            .iter()
            .filter(|t| filter.is_none_or(|f| *f == t.session))
        {
            tools += 1;
            if t.is_running(now_ms) {
                running += 1;
            }
        }
        let meta = title_counts(tools, running);
        // Paused: a warm "⏸ paused" left of the counts (the glyph alone when it does not fit).
        let pause = if paused {
            format!("{} paused", theme::icon::PAUSE)
        } else {
            String::new()
        };
        let width = |text: &str| {
            if text.is_empty() {
                0.0
            } else {
                ui.painter()
                    .layout_no_wrap(text.to_owned(), theme::caption(), *theme::FAINT)
                    .size()
                    .x
                    + 10.0
            }
        };
        let meta_w = width(&meta) + width(&pause);
        if bar.width() < TOGGLE_MIN_BAR_W {
            let x = crate::chrome::bar_meta(ui, bar, bar.max.x, &meta, *theme::FAINT);
            pause_meta(ui, bar, x, paused);
        } else if bar.width() >= meta_w + TOGGLE_W + 4.0 {
            let x = crate::chrome::bar_meta(ui, bar, bar.max.x, &meta, *theme::FAINT);
            let x = pause_meta(ui, bar, x, paused);
            density_toggle(ui, bar, x, compact, fx.actions);
        } else {
            // A narrow bar (beside tabs): the toggle matters more than counts the header repeats.
            density_toggle(ui, bar, bar.max.x - 2.0, compact, fx.actions);
        }

        let painter = ui.painter_at(content);
        if self.items.is_empty() && self.failures_only.is_none() {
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
                // Chats on another backend than Anthropic's have no cost to show.
                let cost = model.priced_cost_between(a.first_ms, until.max(a.last_ms), filter);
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
        // In replay, "now" is the replayed moment, and nothing moves.
        let feed_now = if replay.is_some() {
            model.ts_span().map_or(now_ms, |(_, last)| last)
        } else {
            now_ms
        };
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
            let env = crate::plan::PlanEnv {
                now_ms: feed_now,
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

        if let Some(forward) = nav_key(ui, content, self.keys_ok, egui::Key::E)
            && let Some((_, id)) = self.next_failed(forward)
        {
            let id = id.clone();
            self.cursor = Some(id.clone());
            self.jump_to(&id);
        }
        if let Some(forward) = bracket_key(ui, content, self.keys_ok)
            && let Some(y) = self.next_header(forward)
        {
            self.scroll_set = Some(y);
        }
        self.apply_reveal(model);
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

        let inner = feed.shrink2(vec2(side, 0.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.set_clip_rect(feed.shrink(1.0).intersect(ui.clip_rect()));
        let failures_only = self.failures_only.is_some();
        let gutter = !self.failed_rows.is_empty();
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("activity_scroll")
            .auto_shrink([false, false]);
        // A move the user asked for (`[` / `]`, a jump) wins over following the live edge.
        let navigated = self.scroll_set.is_some() || self.scroll_to.is_some();
        let follow_to = self.follow_to.take().filter(|_| !navigated);
        // Paused: rows landing above the view move the offset by their height, so what is at the
        // top of the view stays put (measured heights predict it; the pass after drawing fixes
        // what they could not).
        let anchor_set = self.tail.anchor_set.take().filter(|_| paused && !navigated);
        let predicted = self
            .tail
            .anchor
            .filter(|_| paused && rebuilt && !navigated && anchor_set.is_none())
            .and_then(|a| {
                let guess = if compact {
                    theme::ROW_COMPACT
                } else {
                    theme::ROW_COMFORT
                };
                anchored_offset(&self.item_keys, &self.pitches, a, guess)
            })
            .filter(|y| (y - self.scroll_y).abs() > 0.5);
        let kept = anchor_set.or(predicted);
        if let Some(y) = self.scroll_set.take().or(kept).or(follow_to) {
            scroll = scroll.vertical_scroll_offset(y);
        }
        let last_offset = follow_to.or(kept).unwrap_or(self.scroll_y);
        // Only the user's wheel or drag over the feed counts as scrolling away (a resize or a
        // relayout that moves the offset does not). Read before the scroll area consumes it.
        let user_scroll = ui.rect_contains_pointer(feed)
            && ui.input(|i| {
                i.smooth_scroll_delta.y != 0.0 || i.is_scrolling() || i.pointer.primary_down()
            });
        let glide = std::mem::take(&mut self.tail.glide).then_some(self.edge_target);
        let view_h = self.view_h;
        let mut draw = FeedDraw {
            items: &self.items,
            cards: &self.cards,
            fails: &self.fails,
            stats: &self.stats,
            expanded: &self.expanded,
            card_open: &self.card_open,
            prompt_open: &self.prompt_open,
            merged_open: &self.merged_open,
            groups_closed: &self.groups_closed,
            receipt_seen: &self.receipt_seen,
            md: &mut self.md,
            body_h: &mut self.body_h,
            env: FeedEnv {
                model,
                now_ms,
                feed_now,
                fold_now: self
                    .tail
                    .paused_since_ms
                    .map_or(feed_now, |p| p.min(feed_now)),
                live,
                time_s: if fx.reduce_motion { 0.0 } else { fx.time_s },
                compact,
                reduce_motion: fx.reduce_motion,
                clock_now: now,
                flash_id: self.flash.as_ref().map(|(id, _)| id.as_str()),
                flash_t: flash_t.unwrap_or(0.0),
                scroll_to: self.scroll_to.as_deref(),
                scroll_near: self.scroll_near.as_deref(),
                selected: fx.selected,
                arrivals: &self.tail.arrivals,
                completions: &self.tail.completions,
                hud: fx.opacity < 0.999,
                friendly_errors: self.friendly_errors,
            },
            out: FeedOut::default(),
            row_y: Vec::new(),
            header_y: Vec::new(),
            tool_rows: Vec::new(),
            origin: 0.0,
            zebra: 0,
            receipt_shown: false,
            first_bottom: None,
        };
        let note = self.note.as_deref();
        let out = scroll.show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = if compact { 0.0 } else { 1.0 };
            if gutter {
                // Room for the error ticks, so they never touch a row's status glyph.
                ui.set_max_width((ui.available_width() - TICK_GUTTER).max(1.0));
            }
            if failures_only && draw.items.is_empty() {
                ui.label(
                    egui::RichText::new("No failures of this loop in the feed")
                        .small()
                        .color(theme::FAINT),
                );
            }
            let origin = ui.min_rect().min;
            draw.draw(ui);
            if let Some(note) = note {
                ui.add_space(4.0);
                ui.label(egui::RichText::new(note).small().color(theme::FAINT));
            }
            if let Some(y) = glide {
                ui.scroll_to_rect(
                    Rect::from_min_size(origin + vec2(0.0, y), vec2(1.0, view_h.max(1.0))),
                    Some(egui::Align::TOP),
                );
            }
        });
        let first_bottom = draw.first_bottom;
        let first_running = self.cards.first().is_some_and(|c| {
            live && c.current && c.end_ms.is_none() && matches!(c.turn, TurnRef::Turn(_))
        });
        let FeedDraw {
            out: drawn,
            row_y,
            header_y,
            tool_rows,
            ..
        } = draw;
        self.row_y = row_y;
        self.header_y = header_y;
        self.tool_rows = tool_rows;
        let offset = out.state.clamped_offset().y;
        let view_h = out.inner_rect.height();
        let max_offset = (out.content_size.y - view_h).max(0.0);
        // Follow the live edge until the feed pauses (the user scrolls away from it or jumps
        // elsewhere, selects a row or rests the pointer on it); scrolling back to it resumes.
        if navigated {
            self.unfollowed = true;
            self.nav_until = Some(now + motion::SLOW * 2);
        }
        if glide.is_some() {
            self.nav_until = Some(now + motion::SLOW * 2);
        }
        let settling = self.nav_until.is_some_and(|t| now < t);
        if let Some(bottom) = first_bottom {
            let edge = live_edge(bottom, view_h, first_running, max_offset);
            self.edge_target = edge.target;
            if !settling {
                if user_scroll && (offset - last_offset).abs() > 0.5 {
                    let closer =
                        (offset - edge.target).abs() + 0.5 < (last_offset - edge.target).abs();
                    self.unfollowed = !(closer && edge.contains(offset));
                }
                if !paused && !self.unfollowed && (offset - edge.target).abs() > 0.5 {
                    self.follow_to = Some(edge.target);
                    fx.clock.want_in(Duration::ZERO, Class::Arrival);
                }
            }
        }
        self.view_h = view_h;
        self.remember_pitches(out.content_size.y);
        if paused {
            self.keep_anchor(ui, offset, max_offset, user_scroll || navigated);
        } else {
            self.tail.anchor = None;
        }
        self.scroll_y = offset;
        self.content_h = out.content_size.y;
        self.scroll_to = None;
        self.scroll_near = None;
        if live
            && paused
            && (self.tail.new_rows > 0 || self.unfollowed)
            && resume_pill(
                ui,
                feed,
                self.tail.new_rows,
                self.edge_target > offset + 0.5,
            )
        {
            self.resume(fx.selected, true, fx.reduce_motion);
        }
        self.want_landing_frames(fx);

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
        self.apply(drawn, fx);
    }

    /// Whether the live tail is paused: the user scrolled away from the live edge, a row is
    /// selected (unless the user resumed over it), or the pointer rested on the feed for
    /// [`HOVER_PAUSE`] (unless the user resumed since it came).
    fn pause_state(&mut self, hovered: bool, fx: &mut FrameCtx) -> bool {
        let now = fx.clock.now();
        let t = &mut self.tail;
        if hovered {
            let since = *t.hover_since.get_or_insert(now);
            if !t.hover_suppressed && now.saturating_duration_since(since) < HOVER_PAUSE {
                // One frame when the rest begins to count (the bar shows the pause glyph).
                fx.clock.want(since + HOVER_PAUSE, Class::Afterglow);
            }
        } else {
            t.hover_since = None;
            t.hover_suppressed = false;
        }
        let hover = !t.hover_suppressed
            && t.hover_since
                .is_some_and(|s| now.saturating_duration_since(s) >= HOVER_PAUSE);
        if fx.selected.is_none() {
            t.resumed_over = None;
        }
        let selected = fx
            .selected
            .is_some_and(|s| t.resumed_over.as_deref() != Some(s));
        self.unfollowed || selected || hover
    }

    /// Resumes following (the pill, `End` or `L`): glides back to the live edge (jumps with
    /// Reduce Motion), and neither the current selection nor the resting pointer pauses again.
    fn resume(&mut self, selected: Option<&str>, hovered: bool, reduce_motion: bool) {
        self.unfollowed = false;
        self.tail.resumed_over = selected.map(str::to_owned);
        self.tail.hover_suppressed = hovered;
        self.tail.new_rows = 0;
        self.tail.anchor = None;
        self.tail.anchor_set = None;
        if reduce_motion {
            self.follow_to = Some(self.edge_target);
        } else {
            self.tail.glide = true;
        }
    }

    /// Looks at the events that arrived since the last frame (live only): while paused adds the
    /// `fresh` rows they put in the feed ([`fresh_rows`]) to the count, and while following lands
    /// new tool calls (the burst rule picks which animate) and pops the checks of calls that
    /// just succeeded.
    fn scan(
        &mut self,
        model: &Model,
        filter: Option<&SessionKey>,
        live: bool,
        following: bool,
        fresh: usize,
        now: Instant,
    ) {
        let t = &mut self.tail;
        let last = model.last_seq();
        let seen = match t.seen_seq {
            Some(s) if live && s <= last => s,
            _ => {
                // First look, a replay, or a model that started over: nothing is new.
                t.seen_seq = live.then_some(last);
                t.new_rows = 0;
                return;
            }
        };
        t.seen_seq = Some(last);
        if following {
            t.new_rows = 0;
        } else {
            t.arrivals.clear();
            t.completions.clear();
            t.new_rows += fresh;
            return;
        }
        let mut landed: Vec<&str> = Vec::new();
        let fresh = model
            .events()
            .iter()
            .rev()
            .take_while(|e| e.seq > seen)
            .filter(|e| filter.is_none_or(|f| *f == e.session));
        for e in fresh {
            match &e.kind {
                EventKind::ToolStart { id, .. } => landed.push(id),
                EventKind::ToolEnd { id, ok: true, .. } => {
                    if t.completions.len() >= MAX_TOGGLES {
                        t.completions.clear();
                    }
                    t.completions.insert(id.clone(), now);
                }
                _ => {}
            }
        }
        // Newest first above: the first is the newest.
        let Some(newest) = landed.first().copied() else {
            return;
        };
        for _ in &landed {
            t.recent.push_back(now);
        }
        while t
            .recent
            .front()
            .is_some_and(|f| now.saturating_duration_since(*f) > Duration::from_secs(1))
        {
            t.recent.pop_front();
        }
        if is_burst(&t.recent, now) {
            t.arrivals.clear();
            t.arrivals.insert(newest.to_owned(), now);
        } else {
            if t.arrivals.len() + landed.len() > MAX_TOGGLES {
                t.arrivals.clear();
            }
            for id in landed {
                t.arrivals.insert(id.to_owned(), now);
            }
        }
    }

    /// Asks for the frames the landing rows and popping checks need, and forgets the finished.
    fn want_landing_frames(&mut self, fx: &mut FrameCtx) {
        let now = fx.clock.now();
        let t = &mut self.tail;
        let reduce = fx.reduce_motion;
        let wash_for = if reduce {
            REDUCED_WASH
        } else {
            motion::AFTERGLOW
        };
        t.arrivals
            .retain(|_, at| now.saturating_duration_since(*at) < wash_for);
        t.completions
            .retain(|_, at| !reduce && now.saturating_duration_since(*at) < motion::FAST);
        if !t.completions.is_empty()
            || (!reduce
                && t.arrivals
                    .values()
                    .any(|at| now.saturating_duration_since(*at) < motion::BASE))
        {
            fx.clock.want_in(Duration::ZERO, Class::Arrival);
        }
        if let Some(end) = t.arrivals.values().map(|at| *at + wash_for).min() {
            if reduce {
                // A static tint: one frame to take it away.
                fx.clock.want(end, Class::Afterglow);
            } else {
                fx.clock.want_in(Duration::ZERO, Class::Afterglow);
            }
        }
    }

    /// Remembers each drawn item's pitch (its top to the next item's top; the last item's runs
    /// to `content_h`).
    fn remember_pitches(&mut self, content_h: f32) {
        let n = self.item_keys.len().min(self.row_y.len());
        if self.pitches.len() + n > MAX_PITCHES {
            self.pitches.clear();
        }
        for k in 0..n {
            let next = self.row_y.get(k + 1).copied().unwrap_or(content_h);
            self.pitches
                .insert(self.item_keys[k], (next - self.row_y[k]).max(0.0));
        }
    }

    /// While paused: when the anchor (the item at the top of the view) moved in the content,
    /// moves the offset with it and redoes the pass (so the moved frame is never shown); else
    /// re-anchors to the item now at the top. `scrolled` (the user or a jump moved the view)
    /// only re-anchors.
    fn keep_anchor(&mut self, ui: &egui::Ui, offset: f32, max_offset: f32, scrolled: bool) {
        let t = &mut self.tail;
        let fix = t
            .anchor
            .filter(|_| !scrolled)
            .and_then(|(key, top, at)| {
                let i = self.item_keys.iter().position(|k| *k == key)?;
                let moved = self.row_y.get(i)? - top;
                (moved.abs() > 0.5).then(|| (at + moved).clamp(0.0, max_offset))
            })
            .filter(|want| (offset - want).abs() > 0.5);
        if let Some(want) = fix {
            t.anchor_set = Some(want);
            ui.ctx().request_discard("the paused feed keeps its view");
        } else {
            t.anchor = first_visible(&self.item_keys, &self.row_y, offset)
                .map(|(key, top)| (key, top, offset));
        }
    }

    /// The selection keys: `j` / `↓` and `k` / `↑` move it over the drawn tool rows (from the
    /// top of the view when nothing is selected), `Enter` / `O` open the call's file or command,
    /// `C` copies its command, path or input, `Esc` clears it. Never while a text field has the
    /// keyboard or `blocked` (a dialog, Settings or a popup is open and owns them); without a
    /// selection only while the feed takes the keys this frame ([`nav_allowed`]: under the
    /// pointer, filling the window, or its view has the window's keys and no widget has focus).
    pub fn selection_keys(
        &mut self,
        ctx: &egui::Context,
        model: &Model,
        selected: Option<&str>,
        blocked: bool,
        actions: &mut Vec<UiAction>,
    ) {
        #[derive(Clone, Copy)]
        enum Press {
            Move(bool),
            Open,
            Copy,
            Clear,
        }
        let hot = std::mem::take(&mut self.hot);
        if blocked || ctx.egui_wants_keyboard_input() || (selected.is_none() && !hot) {
            return;
        }
        let some = selected.is_some();
        let press = ctx.input_mut(|i| {
            let mut take = |key| i.consume_key(egui::Modifiers::NONE, key);
            if take(egui::Key::J) || take(egui::Key::ArrowDown) {
                Some(Press::Move(true))
            } else if take(egui::Key::K) || take(egui::Key::ArrowUp) {
                Some(Press::Move(false))
            } else if take(egui::Key::Enter) {
                Some(if some { Press::Open } else { Press::Move(true) })
            } else if some && take(egui::Key::O) {
                Some(Press::Open)
            } else if some && take(egui::Key::C) {
                Some(Press::Copy)
            } else if some && take(egui::Key::Escape) {
                Some(Press::Clear)
            } else {
                None
            }
        });
        let id = selected.unwrap_or_default();
        match press {
            Some(Press::Move(forward)) => {
                let order: Vec<String> = self.tool_rows.iter().map(|(id, _)| id.clone()).collect();
                let top = self.scroll_y - 1.0;
                let first = self
                    .tool_rows
                    .iter()
                    .position(|(_, y)| *y >= top)
                    .unwrap_or(0);
                if let Some(next) = step_selection(&order, selected, forward, first) {
                    self.scroll_near = Some(next.clone());
                    actions.push(UiAction::SelectTool(next));
                }
            }
            Some(Press::Open) => actions.extend(crate::inspector::open_actions(model, id)),
            Some(Press::Copy) => {
                actions.extend(crate::inspector::copy_text(model, id).map(UiAction::CopyText));
            }
            Some(Press::Clear) => actions.push(UiAction::ClearSelection),
            None => {}
        }
    }

    /// Applies what drawing the feed asked for.
    fn apply(&mut self, out: FeedOut, fx: &mut FrameCtx) {
        if let Some(id) = out.toggle_reply
            && !self.expanded.remove(&id)
        {
            if self.expanded.len() > MAX_TOGGLES {
                self.expanded.clear();
            }
            self.expanded.insert(id);
        }
        if self.card_open.len() >= MAX_TOGGLES {
            self.card_open.clear();
        }
        if out.expand_all {
            for c in &self.cards {
                self.card_open.insert(c.key, true);
            }
        } else if let Some((key, open)) = out.toggle_card {
            self.card_open.insert(key, !open);
        }
        if let Some(key) = out.toggle_prompt
            && !self.prompt_open.remove(&key)
        {
            if self.prompt_open.len() >= MAX_TOGGLES {
                self.prompt_open.clear();
            }
            self.prompt_open.insert(key);
        }
        if let Some(id) = out.toggle_merged
            && !self.merged_open.remove(&id)
        {
            if self.merged_open.len() >= MAX_TOGGLES {
                self.merged_open.clear();
            }
            self.merged_open.insert(id);
        }
        if let Some(id) = out.toggle_group
            && !self.groups_closed.remove(&id)
        {
            if self.groups_closed.len() >= MAX_TOGGLES {
                self.groups_closed.clear();
            }
            self.groups_closed.insert(id);
        }
        if self.receipt_seen.len() + out.receipts_seen.len() > MAX_TOGGLES {
            self.receipt_seen.clear();
        }
        self.receipt_seen.extend(out.receipts_seen);
        // Heights of cards no longer shown are forgotten.
        if self.body_h.len() > self.cards.len() + MAX_TOGGLES {
            let live: HashSet<u64> = self.cards.iter().map(|c| c.key).collect();
            self.body_h.retain(|k, _| live.contains(k));
        }
        fx.actions.extend(out.actions);
        if out.spinning && !fx.reduce_motion {
            fx.clock
                .want_in(std::time::Duration::ZERO, Class::Indicator);
        }
        if out.ticking {
            fx.clock.want_in(std::time::Duration::ZERO, Class::Ticker);
        }
        if out.animating {
            fx.clock.want_in(std::time::Duration::ZERO, Class::Arrival);
        }
        if let Some(at) = out.fold_at {
            let wait = at.saturating_sub(fx.now_ms);
            fx.clock
                .want_in(std::time::Duration::from_millis(wait), Class::Ticker);
        }
    }
}

/// The id a subagent group's fold state is kept under: its `Task` call's id, else the agent's.
fn group_id(
    model: &Model,
    session: &SessionKey,
    agent_idx: usize,
    parent: Option<usize>,
) -> String {
    match parent.and_then(|i| model.tool_calls().get(i)) {
        Some(t) => t.id.clone(),
        None => format!(
            "agent:{}",
            model
                .sessions()
                .get(session)
                .and_then(|s| s.agents.get(agent_idx))
                .map_or("", |a| a.id.as_str())
        ),
    }
}

/// A session's monogram (the first letter of its folder, else of its label) and colour.
fn monogram(model: &Model, key: &SessionKey) -> (String, Color32) {
    const COLORS: [theme::Token; 5] = [
        theme::INFO,
        theme::AGENT,
        theme::SCENE,
        theme::FILE,
        theme::DIM,
    ];
    let s = model.sessions().get(key);
    let name = s
        .and_then(|s| s.cwd.as_deref())
        .and_then(|c| c.rsplit(['/', '\\']).find(|p| !p.is_empty()))
        .or_else(|| s.map(|s| s.label.as_str()))
        .unwrap_or(key.as_str());
    let letter = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect());
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    #[allow(clippy::cast_possible_truncation)]
    let color = *COLORS[(h.finish() % COLORS.len() as u64) as usize];
    (letter, color)
}

/// Works out each card's facts from the built `items`.
#[allow(clippy::too_many_lines)]
fn make_cards(
    model: &Model,
    filter: Option<&SessionKey>,
    turns: &[&Turn],
    items: &[FeedItem],
    fails: &HashMap<usize, FailInfo>,
    tests_cache: &mut TestsCache,
) -> Vec<Card> {
    // Each session's turn starts, for "the next turn" and "the first turn".
    let mut starts: HashMap<&SessionKey, Vec<u64>> = HashMap::new();
    for t in turns {
        starts.entry(&t.session).or_default().push(t.prompt_ts);
    }
    for v in starts.values_mut() {
        v.sort_unstable();
    }
    let next_start = |s: &SessionKey, after: Option<u64>| {
        starts.get(s).and_then(|v| match after {
            Some(a) => v.iter().copied().find(|x| *x > a),
            None => v.first().copied(),
        })
    };
    // Full prompts, by (session, sequence number).
    let prompts: HashMap<(&SessionKey, u64), &str> = model
        .transcript()
        .iter()
        .filter(|e| e.speaker == Speaker::User)
        .map(|e| ((&e.session, e.seq), e.text.as_str()))
        .collect();
    let calls = model.tool_calls();
    let mut sessions: HashSet<SessionKey> = HashSet::new();
    let mut cards = Vec::new();
    let mut k = 0;
    while k < items.len() {
        let FeedItem::TurnHeader { turn } = &items[k] else {
            k += 1;
            continue;
        };
        let end = items[k..]
            .iter()
            .position(|it| matches!(it, FeedItem::TurnFooter { .. }))
            .map_or(items.len() - 1, |p| k + p);
        let body = &items[k + 1..end];
        // The card's calls and its loud failures, top to bottom (tool indices).
        let mut card_calls: Vec<usize> = Vec::new();
        let mut agents = 0u32;
        for it in body {
            match it {
                FeedItem::Tool(i) => card_calls.push(*i),
                FeedItem::Merged { tools: ts, .. } => card_calls.extend(ts),
                FeedItem::AgentGroup {
                    parent_tool,
                    children,
                    ..
                } => {
                    agents += 1;
                    card_calls.extend(parent_tool.iter().chain(children));
                }
                _ => {}
            }
        }
        let tools = u32::try_from(card_calls.len()).unwrap_or(u32::MAX);
        let failed: Vec<usize> = card_calls
            .iter()
            .copied()
            .filter(|i| fails.get(i).is_some_and(|f| f.loud))
            .collect();
        let failures: Vec<(String, String)> = failed
            .iter()
            .filter_map(|i| calls.get(*i).map(|t| (*i, t)))
            .take(MAX_COPIED_FAILURES)
            .map(|(i, t)| {
                let line = fails
                    .get(&i)
                    .and_then(|f| f.line.clone())
                    .unwrap_or_default();
                (tool_look(&t.tool).name, line)
            })
            .collect();
        let first_failed = failed
            .first()
            .and_then(|i| calls.get(*i))
            .map(|t| t.id.as_str());
        let key = card_key(turn, turns);
        let mut card = Card {
            turn: turn.clone(),
            key,
            session: SessionKey::new(""),
            start: k,
            end,
            start_ms: None,
            end_ms: None,
            newer_start: None,
            prompt: String::new(),
            implicit: false,
            current: false,
            failed: u32::try_from(failed.len()).unwrap_or(u32::MAX),
            footer: Vec::new(),
            tokens: None,
            receipt: None,
            copy: String::new(),
            monogram: None,
        };
        match turn {
            TurnRef::Turn(ti) => {
                let Some(t) = turns.get(*ti) else {
                    k = end + 1;
                    continue;
                };
                let newer = next_start(&t.session, Some(t.prompt_ts));
                let to = t.end_ms.map_or(u64::MAX, |e| {
                    let grace = e.saturating_add(USAGE_GRACE_MS);
                    newer.map_or(grace, |n| grace.min(n.saturating_sub(1)).max(e))
                });
                let mut usage = model.usage_between(t.prompt_ts, to, Some(&t.session));
                if !model.anthropic_priced(&t.session) {
                    // Its tokens are real; its Anthropic-priced cost is not.
                    usage.cost_usd = 0.0;
                }
                let prompt = if t.implicit {
                    ""
                } else {
                    prompts
                        .get(&(&t.session, t.prompt_seq))
                        .copied()
                        .unwrap_or(t.prompt.as_str())
                };
                let prompt = truncate_chars(prompt.trim(), MAX_PROMPT_CHARS);
                let tests = if receipt_due(t) && t.end_ms.is_some() {
                    tests_cache
                        // A call soon after its end reopens a turn: its next end counts anew.
                        .entry((key, t.end_ms))
                        .or_insert_with(|| turn_tests(model, t))
                        .clone()
                } else {
                    None
                };
                let receipt = receipt(
                    t,
                    &ReceiptInput {
                        outcome: turn_outcome(t, model, &card_calls, fails),
                        failed: card.failed,
                        first_failed,
                        tests,
                        usage: &usage,
                    },
                );
                if let Some(r) = &receipt {
                    card.copy = receipt_markdown(&prompt, &r.line(), &t.files, &failures);
                }
                card.session = t.session.clone();
                card.start_ms = Some(t.prompt_ts);
                card.end_ms = t.end_ms;
                card.newer_start = newer;
                card.current = newer.is_none();
                card.implicit = t.implicit;
                card.prompt = prompt;
                card.footer = footer_parts(t.tools, &t.files, t.agents, &usage);
                card.tokens = tokens_part(&usage);
                card.receipt = receipt;
            }
            TurnRef::Earlier(s) => {
                card.session = s.clone();
                card.newer_start = next_start(s, None);
                card.footer = footer_parts(tools, &[], agents, &UsageTotals::default());
            }
        }
        sessions.insert(card.session.clone());
        cards.push(card);
        k = end + 1;
    }
    if filter.is_none() && sessions.len() > 1 {
        for c in &mut cards {
            c.monogram = Some(monogram(model, &c.session));
        }
    }
    cards
}

/// Per-frame values the feed is drawn with.
struct FeedEnv<'a> {
    model: &'a Model,
    now_ms: u64,
    /// "Now" for folding and timers: the replayed moment in replay.
    feed_now: u64,
    /// "Now" for folding: held at the moment the feed paused while it is paused.
    fold_now: u64,
    /// Live (not a replay).
    live: bool,
    /// Spinner time (0 with Reduce Motion).
    time_s: f64,
    compact: bool,
    reduce_motion: bool,
    clock_now: Instant,
    flash_id: Option<&'a str>,
    flash_t: f32,
    scroll_to: Option<&'a str>,
    /// Call to scroll into view without centring it.
    scroll_near: Option<&'a str>,
    /// The selected call (its row is ringed).
    selected: Option<&'a str>,
    /// Calls landing, and calls whose check pops, by id ([`LiveTail`]).
    arrivals: &'a HashMap<String, Instant>,
    completions: &'a HashMap<String, Instant>,
    /// See-through HUD mode: fills are translucent.
    hud: bool,
    /// Research chips name failures in plain English ([`ActivityView::friendly_errors`]).
    friendly_errors: bool,
}

/// What drawing the feed asked for (applied by [`ActivityView::apply`]).
#[derive(Default)]
struct FeedOut {
    spinning: bool,
    ticking: bool,
    /// A card body or a receipt is mid-animation.
    animating: bool,
    /// When (wall clock) the next card folds on its own.
    fold_at: Option<u64>,
    toggle_reply: Option<(String, u64)>,
    /// A card header was clicked: (card key, whether it was open).
    toggle_card: Option<(u64, bool)>,
    expand_all: bool,
    toggle_prompt: Option<u64>,
    toggle_merged: Option<String>,
    toggle_group: Option<String>,
    /// Receipts shown for the first time, and when they count as shown from.
    receipts_seen: Vec<(u64, Instant)>,
    actions: Vec<UiAction>,
}

/// Which of a card's body rows to draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Everything.
    Full,
    /// Only failed and running calls (a folded card).
    Pinned,
}

/// Draws the feed for one frame.
struct FeedDraw<'a> {
    items: &'a [FeedItem],
    cards: &'a [Card],
    fails: &'a HashMap<usize, FailInfo>,
    stats: &'a ToolStats,
    expanded: &'a HashSet<(String, u64)>,
    card_open: &'a HashMap<u64, bool>,
    prompt_open: &'a HashSet<u64>,
    merged_open: &'a HashSet<String>,
    groups_closed: &'a HashSet<String>,
    receipt_seen: &'a HashMap<u64, Instant>,
    md: &'a mut MdCache,
    body_h: &'a mut HashMap<u64, BodyHeights>,
    env: FeedEnv<'a>,
    out: FeedOut,
    /// Each item's top (relative to `origin`); hidden items get their card header's.
    row_y: Vec<f32>,
    header_y: Vec<f32>,
    /// The tool rows drawn, with their tops.
    tool_rows: Vec<(String, f32)>,
    origin: f32,
    /// Tool rows drawn so far (compact rows are zebra-striped).
    zebra: usize,
    /// The card being drawn showed its receipt.
    receipt_shown: bool,
    /// The bottom of the first card (relative to `origin`).
    first_bottom: Option<f32>,
}

impl FeedDraw<'_> {
    /// The cursor's height in the scrolled content.
    fn y(&self, ui: &egui::Ui) -> f32 {
        ui.cursor().min.y - self.origin
    }

    /// Draws every card (or, in failures-only mode, the bare rows).
    fn draw(&mut self, ui: &mut egui::Ui) {
        self.origin = ui.min_rect().min.y;
        self.row_y = vec![0.0; self.items.len()];
        let cards = self.cards;
        if cards.is_empty() {
            for k in 0..self.items.len() {
                self.row_y[k] = self.y(ui);
                self.item(ui, k, None, Mode::Full);
            }
            return;
        }
        for (n, card) in cards.iter().enumerate() {
            if n > 0 {
                ui.add_space(if self.env.compact { 6.0 } else { 10.0 });
            }
            let y = self.y(ui);
            self.header_y.push(y);
            for k in card.start..=card.end.min(self.items.len().saturating_sub(1)) {
                self.row_y[k] = y;
            }
            let open = self
                .card_open
                .get(&card.key)
                .copied()
                .unwrap_or_else(|| !card.auto_folded(self.env.fold_now));
            self.header(ui, card, open);
            self.receipt_shown = false;
            self.body(ui, card, open);
            // The footer item's top (the paused view anchors to it like to any row).
            let y = self.y(ui);
            if let Some(r) = self.row_y.get_mut(card.end) {
                *r = y;
            }
            self.footer(ui, card);
            if n == 0 {
                self.first_bottom = Some(self.y(ui));
            }
        }
    }

    /// A card's body, folding to its failed and running rows over [`motion::SLOW`].
    fn body(&mut self, ui: &mut egui::Ui, card: &Card, open: bool) {
        // Paused, nothing folds until the feed follows again (no frame to ask for).
        if self.env.live
            && self.env.fold_now >= self.env.feed_now
            && !card.auto_folded(self.env.feed_now)
            && let Some(s) = card.newer_start
            && (card.end_ms.is_some() || matches!(card.turn, TurnRef::Earlier(_)))
        {
            let at = s.saturating_add(AUTO_COLLAPSE_MS);
            self.out.fold_at = Some(self.out.fold_at.map_or(at, |f| f.min(at)));
        }
        let secs = if self.env.reduce_motion {
            0.0
        } else {
            motion::SLOW.as_secs_f32()
        };
        let to = if open { 1.0 } else { 0.0 };
        let t = motion::tween_unit(
            ui.ctx(),
            ui.scope_id().with(("activity_card", card.key)),
            to,
            secs,
        );
        // Frames through the clock until it has folded (see `apply`), from the frame it starts.
        if t != to {
            self.out.animating = true;
        }
        let h = self.body_h.get(&card.key).copied().unwrap_or_default();
        let top = ui.cursor().min;
        let mode = if open { Mode::Full } else { Mode::Pinned };
        match (h.full, h.pinned) {
            (Some(full), Some(pinned)) if t > 0.0 && t < 1.0 => {
                // Mid-fold: the whole body, clipped to a height between the two.
                self.out.animating = true;
                let w = ui.available_width();
                let shown = pinned + (full - pinned) * t;
                let clip = Rect::from_min_size(top, vec2(w, shown.max(0.0)));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("activity_card_body", card.key))
                        .max_rect(Rect::from_min_size(top, vec2(w, full.max(1.0) + 1.0)))
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                child.set_clip_rect(clip.intersect(ui.clip_rect()));
                child.spacing_mut().item_spacing = ui.spacing().item_spacing;
                self.rows(&mut child, card, Mode::Full);
                ui.advance_cursor_after_rect(clip);
            }
            _ => {
                self.rows(ui, card, mode);
                let drawn = ui.cursor().min.y - top.y;
                let e = self.body_h.entry(card.key).or_default();
                match mode {
                    Mode::Full => e.full = Some(drawn),
                    Mode::Pinned => e.pinned = Some(drawn),
                }
            }
        }
    }

    /// The rows between a card's header and footer.
    fn rows(&mut self, ui: &mut egui::Ui, card: &Card, mode: Mode) {
        for k in card.start + 1..card.end.min(self.items.len()) {
            let y = self.y(ui);
            if let Some(r) = self.row_y.get_mut(k) {
                *r = y;
            }
            self.item(ui, k, Some(card), mode);
        }
    }

    /// Whether a call stays visible in a folded card: it runs, or failed loudly.
    fn pinned(&self, i: usize) -> bool {
        self.env.model.tool_calls().get(i).is_some_and(|t| {
            t.is_running(self.env.now_ms) || self.fails.get(&i).is_some_and(|f| f.loud)
        })
    }

    /// Draws one body item.
    fn item(&mut self, ui: &mut egui::Ui, k: usize, card: Option<&Card>, mode: Mode) {
        let items = self.items;
        let model = self.env.model;
        let turn_start = card.and_then(|c| c.start_ms);
        match &items[k] {
            FeedItem::Receipt { .. } if mode == Mode::Full => {
                if let Some(card) = card {
                    self.receipt(ui, card);
                }
            }
            FeedItem::Tool(i) if mode == Mode::Full || self.pinned(*i) => {
                let indent = if model
                    .tool_calls()
                    .get(*i)
                    .is_some_and(|t| t.agent.is_some())
                {
                    CHILD_INDENT
                } else {
                    0.0
                };
                let rail = (indent > 0.0).then_some(*theme::AGENT);
                self.tool(ui, *i, indent, rail, turn_start);
            }
            FeedItem::Merged { kind, tools, label } if mode == Mode::Full => {
                let first = tools
                    .first()
                    .and_then(|i| model.tool_calls().get(*i))
                    .map_or("", |t| t.id.as_str());
                let open = self.merged_open.contains(first);
                let total: u64 = tools
                    .iter()
                    .filter_map(|i| model.tool_calls().get(*i))
                    .filter_map(call_duration)
                    .sum();
                if merged_row(ui, *kind, label, tools.len(), total, open, self.env.compact) {
                    self.out.toggle_merged = Some(first.to_owned());
                }
                if open {
                    for i in tools {
                        self.tool(ui, *i, CHILD_INDENT, Some(*theme::FAINT_DECOR), turn_start);
                    }
                }
            }
            FeedItem::AgentGroup {
                session,
                agent_idx,
                parent_tool,
                children,
                hidden,
            } => self.group(
                ui,
                (session, *agent_idx, *parent_tool, children, *hidden),
                turn_start,
                mode,
            ),
            FeedItem::Trimmed { count } if mode == Mode::Full => {
                footer_row(
                    ui,
                    &format!(
                        "{} not shown",
                        plural(*count, "earlier entry", "earlier entries")
                    ),
                    self.env.compact,
                );
            }
            FeedItem::Transcript(i) if mode == Mode::Full => {
                let Some(t) = model.transcript().get(*i) else {
                    return;
                };
                let id = (t.session.as_str().to_string(), t.seq);
                let expanded = self.expanded.contains(&id);
                // A row known not to be in view is skipped at its last height.
                let key = MdKey::new(
                    t,
                    ui.available_width(),
                    expanded,
                    ui.ctx().pixels_per_point(),
                    self.env.hud,
                );
                let top = ui.cursor().min;
                if let Some(h) = self.md.rows.get(&key).copied()
                    && !ui.is_rect_visible(Rect::from_min_size(top, vec2(ui.available_width(), h)))
                {
                    ui.add_space(h);
                    return;
                }
                let out = transcript_row(ui, t, expanded, self.md, self.env.hud);
                if self.md.rows.len() >= MAX_TOGGLES {
                    self.md.rows.clear();
                }
                self.md.rows.insert(key, ui.cursor().min.y - top.y);
                if out.toggled {
                    self.out.toggle_reply = Some(id);
                }
                if let Some(url) = out.open_url {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
            }
            FeedItem::Event(i) if mode == Mode::Full => {
                if let Some(e) = model.events().get(*i) {
                    event_row(ui, &e.kind, self.env.compact);
                }
            }
            _ => {}
        }
    }

    /// Draws the tool row of call `i`.
    fn tool(
        &mut self,
        ui: &mut egui::Ui,
        i: usize,
        indent: f32,
        rail: Option<Color32>,
        turn_start: Option<u64>,
    ) {
        let Some(t) = self.env.model.tool_calls().get(i) else {
            return;
        };
        self.zebra += 1;
        let top = self.y(ui);
        let (arrive, wash) = self.landing(&t.id);
        let pop = self
            .env
            .completions
            .get(&t.id)
            .filter(|_| !self.env.reduce_motion)
            .map_or(1.0, |at| {
                let age = self.env.clock_now.saturating_duration_since(*at);
                motion::ease_out_cubic(age.as_secs_f32() / motion::FAST.as_secs_f32())
            });
        let selected = self.env.selected == Some(t.id.as_str());
        let env = RowEnv {
            now_ms: self.env.now_ms,
            time_s: self.env.time_s,
            compact: self.env.compact,
            odd: self.zebra.is_multiple_of(2),
            fail: self.fails.get(&i),
            median: self.stats.median(&t.tool),
            turn_start: turn_start.filter(|ts| *ts <= t.started_ms),
            flash: if self.env.flash_id == Some(t.id.as_str()) {
                self.env.flash_t
            } else {
                0.0
            },
            indent,
            rail,
            selected,
            arrive,
            wash,
            pop,
            friendly_errors: self.env.friendly_errors,
        };
        let out = tool_row(ui, t, &env);
        self.tool_rows.push((t.id.clone(), top));
        if self.env.scroll_to == Some(t.id.as_str()) {
            ui.scroll_to_rect(out.rect, Some(egui::Align::Center));
        } else if self.env.scroll_near == Some(t.id.as_str()) {
            ui.scroll_to_rect(out.rect, None);
        }
        self.out.spinning |= out.spins;
        self.out.ticking |= out.ticks;
        if out.research {
            self.out.actions.push(UiAction::ShowResearch(t.id.clone()));
        } else if out.clicked {
            self.out.actions.push(if selected {
                UiAction::ClearSelection
            } else {
                UiAction::SelectTool(t.id.clone())
            });
        }
    }

    /// How far call `id` has landed (0 → 1: it slides down and fades in over [`motion::BASE`])
    /// and the strength of its wash (1 → 0 over [`motion::AFTERGLOW`]; with Reduce Motion no
    /// slide and a static wash for [`REDUCED_WASH`]).
    fn landing(&self, id: &str) -> (f32, f32) {
        let Some(at) = self.env.arrivals.get(id) else {
            return (1.0, 0.0);
        };
        let age = self.env.clock_now.saturating_duration_since(*at);
        if self.env.reduce_motion {
            return (1.0, if age < REDUCED_WASH { 1.0 } else { 0.0 });
        }
        let t = age.as_secs_f32() / motion::BASE.as_secs_f32();
        let wash = 1.0 - age.as_secs_f32() / motion::AFTERGLOW.as_secs_f32();
        (motion::ease_out_cubic(t), wash.clamp(0.0, 1.0))
    }

    /// A subagent group: its header (the `Task` call), then its calls indented on an agent rail.
    fn group(
        &mut self,
        ui: &mut egui::Ui,
        (session, agent_idx, parent, children, hidden): (
            &SessionKey,
            usize,
            Option<usize>,
            &[usize],
            usize,
        ),
        turn_start: Option<u64>,
        mode: Mode,
    ) {
        let model = self.env.model;
        let node = model
            .sessions()
            .get(session)
            .and_then(|s| s.agents.get(agent_idx));
        let task = parent.and_then(|i| model.tool_calls().get(i));
        let gid = group_id(model, session, agent_idx, parent);
        let open = !self.groups_closed.contains(&gid);
        let started = task.map_or(node.map_or(0, |n| n.started_ms), |t| t.started_ms);
        let ended = match task {
            Some(t) => t.ended_ms.or_else(|| t.ok.and(Some(t.started_ms))),
            None => node.and_then(|n| n.ended_ms),
        };
        let running = match task {
            Some(t) => t.is_running(self.env.now_ms),
            None => ended.is_none() && self.env.now_ms.saturating_sub(started) < SPIN_LIMIT_MS,
        };
        let loud = parent.is_some_and(|i| self.fails.get(&i).is_some_and(|f| f.loud));
        // A folded card keeps the header above any call of the group it keeps.
        if mode == Mode::Full || running || loud || children.iter().any(|c| self.pinned(*c)) {
            let name = node
                .and_then(|n| n.agent_type.clone())
                .or_else(|| {
                    task.and_then(|t| t.input.get("subagent_type").and_then(Value::as_str))
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "Subagent".to_owned());
            let mut meta = vec![plural(children.len() + hidden, "tool", "tools")];
            if let Some(d) = ended
                .map(|e| e.saturating_sub(started))
                .filter(|d| *d >= 1000)
            {
                meta.push(compact_duration(d));
            }
            if hidden > 0 {
                meta.push(format!("{hidden} earlier not shown"));
            }
            let g = GroupRow {
                name: &name,
                meta: &meta.join(" · "),
                running,
                failed: loud,
                elapsed: running.then(|| self.env.now_ms.saturating_sub(started)),
                open,
                flash: if task.is_some_and(|t| self.env.flash_id == Some(t.id.as_str())) {
                    self.env.flash_t
                } else {
                    0.0
                },
            };
            let out = group_row(ui, &g, &self.env);
            if task.is_some_and(|t| self.env.scroll_to == Some(t.id.as_str())) {
                ui.scroll_to_rect(out.rect, Some(egui::Align::Center));
            }
            self.out.spinning |= out.spins;
            self.out.ticking |= out.ticks;
            if out.clicked {
                self.out.toggle_group = Some(gid);
            }
        }
        let all = mode == Mode::Full && open;
        for c in children {
            if all || self.pinned(*c) {
                self.tool(ui, *c, CHILD_INDENT, Some(*theme::AGENT), turn_start);
            }
        }
    }

    /// The card header.
    fn header(&mut self, ui: &mut egui::Ui, card: &Card, open: bool) {
        let model = self.env.model;
        let view = (card.current && card.end_ms.is_none())
            .then(|| model.run_state(&card.session, self.env.feed_now))
            .filter(|_| matches!(card.turn, TurnRef::Turn(_)));
        // Only a turn that works spins: a quiet one is still (as on the pill), and so is an
        // implicit turn that only waits to settle (the pill reads "Finishing…" for it).
        let settling = view
            .as_ref()
            .is_some_and(|v| glance::is_settling(model, v, self.env.feed_now));
        let state = match view.as_ref().map(|v| v.kind) {
            Some(RunKind::Working) if self.env.live && !settling => HeaderState::Running,
            Some(RunKind::NeedsYou) => HeaderState::NeedsYou,
            _ if matches!(card.turn, TurnRef::Earlier(_)) => HeaderState::None,
            _ if card.failed > 0 => HeaderState::Failed(card.failed),
            _ if card.end_ms.is_some() => HeaderState::Done,
            _ => HeaderState::None,
        };
        let out = header_row(
            ui,
            card,
            &HeaderEnv {
                open,
                prompt_open: self.prompt_open.contains(&card.key),
                state,
                compact: self.env.compact,
                time_s: self.env.time_s,
                hud: self.env.hud,
            },
        );
        self.out.spinning |= out.spins;
        if out.expand_all {
            self.out.expand_all = true;
        } else if out.toggle_prompt {
            self.out.toggle_prompt = Some(card.key);
        } else if out.toggle_card {
            self.out.toggle_card = Some((card.key, open));
        }
    }

    /// The card footer: "Worked 4m 12s · 24 tools · …" (ticking while the turn runs; an implicit
    /// turn that only waits to settle reads as worked until its last event).
    fn footer(&mut self, ui: &mut egui::Ui, card: &Card) {
        let model = self.env.model;
        let state = (card.current
            && card.end_ms.is_none()
            && self.env.live
            && matches!(card.turn, TurnRef::Turn(_)))
        .then(|| model.run_state(&card.session, self.env.now_ms));
        let settled_at = state
            .as_ref()
            .filter(|v| glance::is_settling(model, v, self.env.now_ms))
            .and_then(|_| model.sessions().get(&card.session))
            .map(|s| s.last_ms);
        let running = settled_at.is_none()
            && state.as_ref().is_some_and(|v| {
                matches!(
                    v.kind,
                    RunKind::Working | RunKind::Quiet | RunKind::NeedsYou
                )
            });
        let mut parts = Vec::new();
        if self.receipt_shown {
            // The receipt above has the duration and the figures; only the tokens are new.
            parts.extend(card.tokens.iter().cloned());
        } else {
            if let Some(s) = card.start_ms {
                if running {
                    parts.push(format!(
                        "Working {}",
                        worked_duration(self.env.now_ms.saturating_sub(s))
                    ));
                    self.out.ticking = true;
                } else if let Some(e) = card.end_ms.or(settled_at) {
                    parts.extend(worked_part(e.saturating_sub(s)));
                }
            }
            parts.extend(card.footer.iter().cloned());
        }
        footer_row(ui, &parts.join(" · "), self.env.compact);
    }

    /// The receipt line (or, while the turn waits on the user, the "needs you" line). Hidden in
    /// narrow feeds.
    fn receipt(&mut self, ui: &mut egui::Ui, card: &Card) {
        if ui.available_width() < RECEIPT_MIN_W {
            return;
        }
        let model = self.env.model;
        if card.current && card.end_ms.is_none() {
            let view = model.run_state(&card.session, self.env.feed_now);
            if view.kind == RunKind::NeedsYou {
                needs_row(ui, &view.text);
            }
            return;
        }
        let Some(r) = &card.receipt else {
            return;
        };
        let now = self.env.clock_now;
        let seen = match self.receipt_seen.get(&card.key) {
            Some(at) => *at,
            None => {
                // Only a turn that just ended slides in; older receipts are simply there.
                let fresh = !self.env.reduce_motion
                    && self.env.live
                    && card
                        .end_ms
                        .is_some_and(|e| self.env.now_ms.saturating_sub(e) < 5_000);
                let at = if fresh {
                    now
                } else {
                    now.checked_sub(motion::SLOW).unwrap_or(now)
                };
                self.out.receipts_seen.push((card.key, at));
                at
            }
        };
        let t = (now.saturating_duration_since(seen).as_secs_f32() / motion::BASE.as_secs_f32())
            .clamp(0.0, 1.0);
        if t < 1.0 {
            self.out.animating = true;
        }
        self.receipt_shown = true;
        let actions = receipt_row(ui, card.key, r, motion::ease_out_cubic(t));
        if actions.copy {
            self.out.actions.push(UiAction::CopyText(card.copy.clone()));
        }
        match actions.segment {
            Some(SegAction::Files(path)) => {
                self.out.actions.push(UiAction::FocusFile(path));
                self.out.actions.push(UiAction::FocusPanel(PanelId::Files));
            }
            Some(SegAction::Failed(id)) => self.out.actions.push(UiAction::JumpToTool(id)),
            Some(SegAction::Tests(id)) => {
                self.out
                    .actions
                    .push(UiAction::FocusPanel(PanelId::Terminal));
                self.out.actions.push(UiAction::SelectTool(id));
            }
            None => {}
        }
    }
}

/// What a card header shows at its right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeaderState {
    None,
    Running,
    NeedsYou,
    Done,
    /// Loud failures.
    Failed(u32),
}

/// How a card header draws.
struct HeaderEnv {
    open: bool,
    prompt_open: bool,
    state: HeaderState,
    compact: bool,
    time_s: f64,
    hud: bool,
}

/// What clicking a card header did.
#[derive(Default)]
struct HeaderOut {
    toggle_card: bool,
    toggle_prompt: bool,
    expand_all: bool,
    spins: bool,
}

/// A card header: a neutral bubble with a fold chevron, who asked ("You"), the prompt on one
/// line (all of it when expanded), the session monogram and the outcome. A click on an open
/// card's cut prompt shows it in full; any other click folds or unfolds the card; Shift+click
/// unfolds every card.
#[allow(clippy::too_many_lines)]
fn header_row(ui: &mut egui::Ui, card: &Card, env: &HeaderEnv) -> HeaderOut {
    let mut out = HeaderOut::default();
    let line_h = if env.compact { 24.0 } else { 30.0 };
    let w = ui.available_width();
    let bw = w.min(MAX_ROW_W);
    let text_x = 50.0;
    let full = (env.open && env.prompt_open && !card.prompt.is_empty()).then(|| {
        let mut job = LayoutJob::single_section(
            card.prompt.clone(),
            TextFormat::simple(theme::body(), *theme::TEXT),
        );
        job.wrap = TextWrapping {
            max_width: (bw - text_x - 12.0).max(8.0),
            break_anywhere: true,
            ..TextWrapping::default()
        };
        ui.painter().layout_job(job)
    });
    let h = line_h + full.as_ref().map_or(0.0, |g| g.size().y + 8.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    if !ui.is_rect_visible(rect) {
        return out;
    }
    let (glyph, who) = match (&card.turn, card.implicit) {
        (TurnRef::Earlier(_), _) => (theme::icon::ARROW_COUNTER_CLOCKWISE, "Earlier"),
        (_, true) => (theme::icon::SPARKLE, "Claude"),
        _ => (theme::icon::USER, "You"),
    };
    let label = if card.prompt.is_empty() {
        who.to_owned()
    } else {
        format!("{who}: {}", truncate_chars(&card.prompt, 200))
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    let bubble = Rect::from_min_size(rect.min, vec2(bw, h));
    let p = ui.painter_at(rect);
    let fill = if resp.hovered() {
        *theme::SURFACE_3
    } else {
        *theme::SURFACE_2
    };
    p.rect_filled(
        bubble,
        CornerRadius::same(8),
        // On HUD glass an opaque bubble reads as a dark slab.
        if env.hud {
            theme::with_opacity(fill, HUD_FILL)
        } else {
            fill
        },
    );
    let cy = rect.min.y + line_h / 2.0;
    p.text(
        pos2(bubble.min.x + 11.0, cy),
        egui::Align2::CENTER_CENTER,
        if env.open {
            theme::icon::CARET_DOWN
        } else {
            theme::icon::CARET_RIGHT
        },
        FontId::proportional(11.0),
        *theme::FAINT,
    );
    // Right: the outcome, then the monogram.
    let mut right = bubble.max.x - 10.0;
    let r_c = pos2(right - 6.0, cy);
    match env.state {
        HeaderState::Running => {
            paint_spinner(&p, r_c, 5.0, env.time_s, *theme::ACCENT);
            out.spins = true;
            right -= 18.0;
        }
        HeaderState::NeedsYou => {
            theme::state_glyph(&p, r_c, 5.5, theme::StateGlyph::RoundSquare, *theme::WARN);
            right -= 18.0;
        }
        HeaderState::Done => {
            let g = p.layout_no_wrap(
                format!("{} done", theme::icon::CHECK),
                theme::caption(),
                *theme::FAINT,
            );
            if right - g.size().x > bubble.min.x + text_x + 40.0 {
                let gw = g.size().x;
                p.galley(pos2(right - gw, cy - g.size().y / 2.0), g, *theme::FAINT);
                right -= gw + 8.0;
            }
        }
        HeaderState::Failed(n) => {
            let text = format!("\u{d7} {n} failed");
            let cw = p
                .layout_no_wrap(text.clone(), theme::caption(), *theme::ERR)
                .size()
                .x
                + 12.0;
            if right - cw > bubble.min.x + text_x + 40.0 {
                let r = theme::chip(
                    &p,
                    pos2(right - cw, cy),
                    &text,
                    *theme::ERR,
                    theme::tint(theme::ERR, theme::TINT_CHIP),
                );
                right = r.min.x - 8.0;
            }
        }
        HeaderState::None => {}
    }
    if let Some((m, c)) = &card.monogram
        && right - 24.0 > bubble.min.x + text_x + 40.0
    {
        let cw = p.layout_no_wrap(m.clone(), theme::caption(), *c).size().x + 12.0;
        let r = theme::chip(
            &p,
            pos2(right - cw, cy),
            m,
            *c,
            theme::tint(*c, theme::TINT_CHIP),
        );
        right = r.min.x - 8.0;
    }
    // Left: who asked, then the prompt.
    let mut x = bubble.min.x + 22.0;
    p.text(
        pos2(x + 6.0, cy),
        egui::Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(13.0),
        *theme::DIM,
    );
    x += 16.0;
    if right - x > 12.0 {
        let g = one_line(&p, who.to_owned(), theme::small(), *theme::DIM, right - x);
        let gw = g.size().x;
        p.galley(pos2(x, cy - g.size().y / 2.0), g, *theme::DIM);
        x += gw + 8.0;
    }
    let mut cut = false;
    let prompt_hit = Rect::from_min_max(pos2(x, rect.min.y), pos2(right.max(x), rect.max.y));
    if let Some(g) = &full {
        p.galley(
            pos2(bubble.min.x + text_x - 12.0, rect.min.y + line_h),
            g.clone(),
            *theme::TEXT,
        );
    } else if !card.prompt.is_empty() && right - x > 16.0 {
        let g = one_line(
            &p,
            card.prompt.replace('\n', " "),
            theme::label(),
            *theme::TEXT,
            right - x,
        );
        cut = g.elided;
        p.galley(pos2(x, cy - g.size().y / 2.0), g, *theme::TEXT);
    }
    let tip = if !env.open {
        "Click to unfold · Shift+click unfolds all"
    } else if cut || full.is_some() {
        "Click the prompt to show it in full · elsewhere to fold · Shift+click unfolds all"
    } else {
        "Click to fold · Shift+click unfolds all"
    };
    let resp = resp.on_hover_text(tip);
    if resp.clicked() {
        if ui.input(|i| i.modifiers.shift) {
            out.expand_all = true;
        } else if env.open
            && (cut || full.is_some())
            && resp
                .interact_pointer_pos()
                .is_some_and(|q| prompt_hit.contains(q) || q.y > rect.min.y + line_h)
        {
            out.toggle_prompt = true;
        } else {
            out.toggle_card = true;
        }
    }
    out
}

/// Lays out a caption whose figures (`4m`, `+86`, `~$0.41`) are mono, cut with `…` to `max_w`.
fn figure_job(text: &str, color: Color32, max_w: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    for (k, word) in text.split(' ').enumerate() {
        if k > 0 {
            job.append(" ", 0.0, TextFormat::simple(theme::caption(), color));
        }
        let figure = word.chars().any(|c| c.is_ascii_digit())
            && !word.starts_with(|c: char| c.is_alphabetic());
        let font = if figure {
            theme::num(theme::FONT_CAPTION)
        } else {
            theme::caption()
        };
        job.append(word, 0.0, TextFormat::simple(font, color));
    }
    job.wrap = TextWrapping {
        max_width: max_w.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('\u{2026}'),
    };
    job
}

/// A card's closing caption line.
fn footer_row(ui: &mut egui::Ui, text: &str, compact: bool) {
    if text.is_empty() {
        ui.add_space(2.0);
        return;
    }
    let h = if compact { 18.0 } else { 22.0 };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter_at(rect);
    let x = rect.min.x + 10.0;
    let w = rect.min.x + rect.width().min(MAX_ROW_W) - x - 4.0;
    if w < 12.0 {
        return;
    }
    let g = p.layout_job(figure_job(text, *theme::FAINT, w));
    p.galley(
        pos2(x, rect.center().y - g.size().y / 2.0),
        g,
        *theme::FAINT,
    );
}

/// What a receipt's buttons did.
#[derive(Default)]
struct ReceiptOut {
    copy: bool,
    segment: Option<SegAction>,
}

/// The receipt line: a 1px state-coloured bar, the segments (the clickable ones underline on
/// hover) and a copy button; slides in from the left as `appear` goes 0 → 1.
fn receipt_row(ui: &mut egui::Ui, key: u64, r: &Receipt, appear: f32) -> ReceiptOut {
    let mut out = ReceiptOut::default();
    let h = 26.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return out;
    }
    let rect = Rect::from_min_size(rect.min, vec2(rect.width().min(MAX_ROW_W), h));
    let dx = (1.0 - appear) * 16.0;
    let fade = |c: Color32| c.gamma_multiply(appear);
    let state = match r.outcome {
        Outcome::Done => *theme::OK,
        Outcome::Failed => *theme::ERR,
        Outcome::Stopped => *theme::FAINT,
    };
    let p = ui.painter_at(rect);
    p.rect_filled(
        rect.translate(vec2(dx, 0.0)),
        CornerRadius::same(4),
        fade(theme::tint(state, 0.06)),
    );
    p.rect_filled(
        Rect::from_min_size(rect.min + vec2(dx, 0.0), vec2(1.0, h)),
        CornerRadius::ZERO,
        fade(state),
    );
    let cy = rect.center().y;
    // The copy button.
    let copy_r = Rect::from_center_size(pos2(rect.max.x - 14.0, cy), vec2(22.0, 20.0));
    let copy = ui.interact(
        copy_r,
        ui.scope_id().with(("receipt_copy", key)),
        Sense::click(),
    );
    copy.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Copy turn summary"));
    if copy.hovered() {
        p.rect_filled(
            copy_r,
            CornerRadius::same(theme::CHIP_ROUNDING),
            theme::SURFACE_3,
        );
    }
    p.text(
        copy_r.center(),
        egui::Align2::CENTER_CENTER,
        theme::icon::CLIPBOARD_TEXT,
        FontId::proportional(13.0),
        fade(if copy.hovered() {
            *theme::TEXT
        } else {
            *theme::FAINT
        }),
    );
    out.copy = copy
        .on_hover_text("Copy a Markdown summary of this turn")
        .clicked();
    // The segments. When they do not all fit, the plain ones (tools, agents, cost) go first,
    // newest first, then the clickable ones from the end; the first ("Done in …") always stays
    // and is elided last.
    let right = copy_r.min.x - 6.0;
    let mut x = rect.min.x + 10.0 + dx;
    let sep = p.layout_no_wrap(" · ".to_owned(), theme::small(), *theme::FAINT);
    let galleys: Vec<Arc<Galley>> = r
        .segments
        .iter()
        .enumerate()
        .map(|(k, seg)| {
            let font = if k == 0 {
                theme::label()
            } else {
                theme::small()
            };
            p.layout_no_wrap(seg.text.clone(), font, seg.color)
        })
        .collect();
    let mut shown: Vec<usize> = (0..galleys.len()).collect();
    let width = |shown: &[usize]| -> f32 {
        shown.iter().map(|k| galleys[*k].size().x).sum::<f32>()
            + shown.len().saturating_sub(1) as f32 * sep.size().x
    };
    while shown.len() > 1 && x + width(&shown) > right {
        let drop = shown
            .iter()
            .rposition(|k| *k > 0 && r.segments[*k].action.is_none())
            .unwrap_or(shown.len() - 1);
        shown.remove(drop);
    }
    for (n, &k) in shown.iter().enumerate() {
        let seg = &r.segments[k];
        if n > 0 {
            p.galley(
                pos2(x, cy - sep.size().y / 2.0),
                sep.clone(),
                fade(*theme::FAINT),
            );
            x += sep.size().x;
        }
        let g = if x + galleys[k].size().x <= right {
            galleys[k].clone()
        } else {
            one_line(
                &p,
                seg.text.clone(),
                theme::label(),
                seg.color,
                (right - x).max(1.0),
            )
        };
        let seg_r = Rect::from_min_size(pos2(x, cy - g.size().y / 2.0), g.size());
        let gw = g.size().x;
        p.galley(seg_r.min, g, fade(seg.color));
        if let Some(action) = &seg.action {
            let resp = ui.interact(
                seg_r.expand2(vec2(2.0, 3.0)),
                ui.scope_id().with(("receipt_seg", key, k)),
                Sense::click(),
            );
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &seg.text));
            if resp.hovered() {
                p.line_segment(
                    [
                        pos2(seg_r.min.x, seg_r.max.y),
                        pos2(seg_r.max.x, seg_r.max.y),
                    ],
                    Stroke::new(1.0, seg.color.gamma_multiply(0.7)),
                );
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let tip = match action {
                SegAction::Files(_) => "Show the changed files",
                SegAction::Failed(_) => "Jump to the first failure",
                SegAction::Tests(_) => "Show the test run in the terminal",
            };
            if resp.on_hover_text(tip).clicked() {
                out.segment = Some(action.clone());
            }
        }
        x += gw;
    }
    out
}

/// The amber "needs you" line of a turn that waits on the user, quoting the request.
fn needs_row(ui: &mut egui::Ui, text: &str) {
    let h = 26.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let rect = Rect::from_min_size(rect.min, vec2(rect.width().min(MAX_ROW_W), h));
    let p = ui.painter_at(rect);
    p.rect_filled(
        rect,
        CornerRadius::same(4),
        theme::tint(theme::WARN, theme::TINT_WASH),
    );
    p.rect_filled(
        Rect::from_min_size(rect.min, vec2(1.0, h)),
        CornerRadius::ZERO,
        theme::WARN,
    );
    let cy = rect.center().y;
    theme::state_glyph(
        &p,
        pos2(rect.min.x + 14.0, cy),
        4.5,
        theme::StateGlyph::RoundSquare,
        *theme::WARN,
    );
    let quote = if text.is_empty() {
        "Needs you".to_owned()
    } else {
        format!(
            "Needs you · \u{201c}{}\u{201d}",
            truncate_chars(&text.replace('\n', " "), 300)
        )
    };
    let x = rect.min.x + 26.0;
    if rect.max.x - 8.0 - x > 12.0 {
        let g = one_line(
            &p,
            quote,
            theme::small(),
            *theme::TEXT,
            rect.max.x - 8.0 - x,
        );
        p.galley(pos2(x, cy - g.size().y / 2.0), g, *theme::TEXT);
    }
}

/// A run-length merged row: the family's icon, `Explored 6 files · 2 searches`, a caret and the
/// total duration. Returns whether it was clicked (it expands).
fn merged_row(
    ui: &mut egui::Ui,
    kind: MergeKind,
    label: &str,
    n: usize,
    total_ms: u64,
    open: bool,
    compact: bool,
) -> bool {
    let line_h = if compact {
        theme::ROW_COMPACT
    } else {
        theme::ROW_COMFORT
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), line_h), Sense::click());
    if !ui.is_rect_visible(rect) {
        return resp.clicked();
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let p = ui.painter_at(rect);
    if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(6), theme::SURFACE_2);
    }
    let row = Rect::from_min_size(rect.min, vec2(rect.width().min(MAX_ROW_W), line_h));
    let cy = row.center().y;
    let (glyph, color) = match kind {
        MergeKind::Scene => (theme::icon::CUBE, *theme::SCENE),
        MergeKind::Explore => (theme::icon::MAGNIFYING_GLASS, *theme::DIM),
    };
    let status_c = pos2(row.max.x - 10.0, cy);
    paint_check(&p, status_c, *theme::FAINT_DECOR);
    let mut right = status_c.x - 12.0;
    if total_ms >= MIN_SHOWN_DURATION_MS && columns_for(row.width()).duration {
        let g = p.text(
            pos2(right, cy),
            egui::Align2::RIGHT_CENTER,
            format_duration(total_ms),
            theme::num(11.0),
            *theme::FAINT,
        );
        right = g.min.x - 8.0;
    }
    let mut x = row.min.x + 4.0;
    if compact {
        p.text(
            pos2(x + 7.0, cy),
            egui::Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(14.0),
            color,
        );
        x += 20.0;
    } else {
        let tile = Rect::from_center_size(pos2(x + 10.0, cy), vec2(20.0, 20.0));
        p.rect_filled(tile, CornerRadius::same(5), color.gamma_multiply(0.14));
        p.text(
            tile.center(),
            egui::Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(13.0),
            color,
        );
        x = tile.max.x + 8.0;
    }
    let (name, rest) = label.split_once(' ').unwrap_or((label, ""));
    if right - x > 8.0 {
        let font = if compact {
            theme::small()
        } else {
            theme::label()
        };
        let g = one_line(&p, name.to_owned(), font, *theme::TEXT, right - x);
        let gw = g.size().x;
        p.galley(pos2(x, cy - g.size().y / 2.0), g, *theme::TEXT);
        x += gw + 6.0;
    }
    if !rest.is_empty() && right - x > 24.0 {
        let g = one_line(
            &p,
            rest.to_owned(),
            theme::small(),
            *theme::DIM,
            right - x - 16.0,
        );
        let gw = g.size().x;
        p.galley(pos2(x, cy - g.size().y / 2.0), g, *theme::DIM);
        x += gw + 6.0;
    }
    if right - x > 12.0 {
        p.text(
            pos2(x + 4.0, cy),
            egui::Align2::CENTER_CENTER,
            if open {
                theme::icon::CARET_DOWN
            } else {
                theme::icon::CARET_RIGHT
            },
            FontId::proportional(10.0),
            *theme::FAINT,
        );
    }
    let tip = if open {
        "Click to merge these calls again".to_owned()
    } else {
        format!("Click to show the {n} calls")
    };
    resp.on_hover_text(tip).clicked()
}

/// What a subagent group header shows.
struct GroupRow<'a> {
    /// The subagent type (`Explore`).
    name: &'a str,
    /// `4 tools · 18s`.
    meta: &'a str,
    running: bool,
    /// Its `Task` call failed loudly.
    failed: bool,
    /// Time since it started, while it runs.
    elapsed: Option<u64>,
    open: bool,
    /// Strength of the jump flash (0 = none).
    flash: f32,
}

/// A subagent group header: an agent tile, `Explore · 4 tools · 18s`, a caret and the state.
fn group_row(ui: &mut egui::Ui, g: &GroupRow<'_>, env: &FeedEnv<'_>) -> RowOut {
    let line_h = if env.compact {
        theme::ROW_COMPACT
    } else {
        theme::ROW_COMFORT
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), line_h), Sense::click());
    let mut out = RowOut {
        clicked: resp.clicked(),
        spins: false,
        ticks: false,
        research: false,
        rect,
    };
    if !ui.is_rect_visible(rect) {
        return out;
    }
    let label = format!("{} · {}", g.name, g.meta);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    let p = ui.painter_at(rect);
    if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(6), theme::SURFACE_2);
    }
    if g.failed {
        p.rect_filled(
            rect,
            CornerRadius::ZERO,
            theme::tint(theme::ERR, theme::TINT_ROW_ERR),
        );
    }
    if g.flash > 0.0 {
        p.rect_filled(
            rect,
            CornerRadius::same(4),
            theme::tint(theme::DIM, 0.25 * g.flash),
        );
    }
    let row = Rect::from_min_size(rect.min, vec2(rect.width().min(MAX_ROW_W), line_h));
    let cy = row.center().y;
    let status_c = pos2(row.max.x - 10.0, cy);
    if g.running {
        paint_spinner(&p, status_c, 5.0, env.time_s, *theme::ACCENT);
        out.spins = true;
    } else if g.failed {
        paint_cross(&p, status_c, *theme::ERR);
    } else {
        paint_check(&p, status_c, *theme::FAINT_DECOR);
    }
    let mut right = status_c.x - 12.0;
    if let Some(e) = g.elapsed.filter(|_| columns_for(row.width()).duration) {
        let r = p.text(
            pos2(right, cy),
            egui::Align2::RIGHT_CENTER,
            clock_mmss(e),
            theme::num(11.0),
            *theme::DIM,
        );
        right = r.min.x - 6.0;
        out.ticks = true;
    }
    let mut x = row.min.x + 4.0;
    if env.compact {
        p.text(
            pos2(x + 7.0, cy),
            egui::Align2::CENTER_CENTER,
            theme::icon::ROBOT,
            FontId::proportional(14.0),
            *theme::AGENT,
        );
        x += 20.0;
    } else {
        let tile = Rect::from_center_size(pos2(x + 10.0, cy), vec2(20.0, 20.0));
        p.rect_filled(
            tile,
            CornerRadius::same(5),
            theme::AGENT.gamma_multiply(0.14),
        );
        p.text(
            tile.center(),
            egui::Align2::CENTER_CENTER,
            theme::icon::ROBOT,
            FontId::proportional(13.0),
            *theme::AGENT,
        );
        x = tile.max.x + 8.0;
    }
    if right - x > 8.0 {
        let font = if env.compact {
            theme::small()
        } else {
            theme::label()
        };
        let n = one_line(&p, g.name.to_owned(), font, *theme::TEXT, right - x);
        let nw = n.size().x;
        p.galley(pos2(x, cy - n.size().y / 2.0), n, *theme::TEXT);
        x += nw + 6.0;
    }
    if right - x > 24.0 {
        let m = one_line(
            &p,
            format!("· {}", g.meta),
            theme::small(),
            *theme::DIM,
            right - x - 16.0,
        );
        let mw = m.size().x;
        p.galley(pos2(x, cy - m.size().y / 2.0), m, *theme::DIM);
        x += mw + 6.0;
    }
    if right - x > 12.0 {
        p.text(
            pos2(x + 4.0, cy),
            egui::Align2::CENTER_CENTER,
            if g.open {
                theme::icon::CARET_DOWN
            } else {
                theme::icon::CARET_RIGHT
            },
            FontId::proportional(10.0),
            *theme::FAINT,
        );
    }
    resp.on_hover_text(if g.open {
        "Click to fold this subagent's calls"
    } else {
        "Click to show this subagent's calls"
    });
    out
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

/// Whether feed keys apply: no text field has focus, and the pointer is over the feed, the feed
/// fills most of the window, or the feed's view takes the window's keys (`keys_ok`, see
/// [`ActivityView::keys_ok`]) and no widget has the keyboard focus (a focused button keeps its
/// Enter, Space and arrows).
fn nav_allowed(ui: &egui::Ui, content: Rect, keys_ok: bool) -> bool {
    let ctx = ui.ctx();
    if ctx.egui_wants_keyboard_input() {
        return false;
    }
    let screen = ctx.content_rect();
    let sole = content.width() >= screen.width() * 0.8 && content.height() >= screen.height() * 0.5;
    sole || ui.rect_contains_pointer(content) || (keys_ok && ctx.memory(|m| m.focused().is_none()))
}

/// Where the feed follows what happens now: the offset that shows the newest card's newest rows
/// (its bottom at the bottom of the view while it runs, its top once it ended), and the offsets
/// that count as "at the edge".
#[derive(Clone, Copy, Debug, PartialEq)]
struct LiveEdge {
    target: f32,
    /// The newest card's bottom, from the top of the content.
    bottom: f32,
    view_h: f32,
}

impl LiveEdge {
    /// Whether the view at scroll `offset` is at the live edge: near the target, or (while the
    /// card runs past the view) with the card's bottom in the lower half of the view.
    fn contains(&self, offset: f32) -> bool {
        (offset - self.target).abs() <= 8.0
            || (self.target > 0.0
                && self.bottom <= offset + self.view_h + 8.0
                && self.bottom >= offset + self.view_h * 0.5)
    }
}

/// The [`LiveEdge`] of a feed whose first card ends at `bottom`, in a view `view_h` high that
/// scrolls at most to `max_offset` (a target past it could never be reached, and following it
/// would ask for a frame every frame).
fn live_edge(bottom: f32, view_h: f32, running: bool, max_offset: f32) -> LiveEdge {
    LiveEdge {
        target: if running {
            (bottom - view_h).min(max_offset).max(0.0)
        } else {
            0.0
        },
        bottom,
        view_h,
    }
}

/// `End` or `L`: resume following the live edge.
fn resume_key(ui: &egui::Ui) -> bool {
    if ui.ctx().egui_wants_keyboard_input() {
        return false;
    }
    ui.ctx().input_mut(|i| {
        i.consume_key(egui::Modifiers::NONE, egui::Key::End)
            || i.consume_key(egui::Modifiers::NONE, egui::Key::L)
    })
}

/// The title bar's pause mark left of `right_x` while `paused`: `⏸ paused` in the warning colour
/// (or the glyph alone when the words do not fit), with a tooltip. Returns the x left of it.
fn pause_meta(ui: &egui::Ui, bar: Rect, right_x: f32, paused: bool) -> f32 {
    if !paused {
        return right_x;
    }
    let words = format!("{} paused", theme::icon::PAUSE);
    let mut x = crate::chrome::bar_meta(ui, bar, right_x, &words, *theme::WARN);
    if x >= right_x {
        x = crate::chrome::bar_meta(ui, bar, right_x, theme::icon::PAUSE, *theme::WARN);
    }
    if x < right_x {
        let r = Rect::from_min_max(pos2(x + 10.0, bar.min.y), pos2(right_x, bar.max.y));
        ui.interact(r, ui.scope_id().with("activity_paused"), Sense::hover())
            .on_hover_text(
                "Paused: the feed holds its view while new calls arrive (End or L resumes)",
            );
    }
    x
}

/// The floating `↑ 37 new · Resume` pill on the `feed`'s edge towards the live edge: at the top,
/// or at the bottom when the edge is `below` the view. A band fading from the card's surface sits
/// behind it, so the rows it floats over read as dimmed. True when it was clicked.
fn resume_pill(ui: &egui::Ui, feed: Rect, new: usize, below: bool) -> bool {
    let text = new_pill_text(new, below);
    let p = ui.painter_at(feed);
    let g = p.layout_no_wrap(text.clone(), theme::small(), *theme::TEXT);
    let w = (g.size().x + 24.0).min(feed.width() - 8.0);
    if w < 40.0 || feed.height() < RESUME_PILL_H + 16.0 {
        return false;
    }
    let inset = 8.0 + RESUME_PILL_H / 2.0;
    let y = if below {
        feed.max.y - inset
    } else {
        feed.min.y + inset
    };
    let r = Rect::from_center_size(pos2(feed.center().x, y), vec2(w, RESUME_PILL_H));
    let band_h = RESUME_FADE_H.min(feed.height() / 2.0);
    let band = if below {
        Rect::from_min_max(pos2(feed.min.x, feed.max.y - band_h), feed.max)
    } else {
        Rect::from_min_max(feed.min, pos2(feed.max.x, feed.min.y + band_h))
    };
    fade_band(&p, band, below);
    let resp = ui.interact(r, ui.scope_id().with("activity_resume"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
    let resp = resp.on_hover_text("Back to the live edge (End or L)");
    let radius = CornerRadius::same(theme::PILL_ROUNDING);
    p.add(theme::ELEV_RAISED.as_shape(r, radius));
    p.rect(
        r,
        radius,
        if resp.hovered() {
            theme::BORDER_STRONG
        } else {
            theme::SURFACE_3
        },
        Stroke::new(1.0, theme::BORDER_STRONG),
        egui::StrokeKind::Inside,
    );
    let g = one_line(&p, text, theme::small(), *theme::TEXT, r.width() - 16.0);
    p.galley(r.center() - g.size() / 2.0, g, *theme::TEXT);
    resp.clicked()
}

/// A band over `rect` fading from the card's surface (at its bottom edge when `solid_bottom`,
/// else at its top) to transparent.
fn fade_band(p: &egui::Painter, rect: Rect, solid_bottom: bool) {
    let (top, bottom) = if solid_bottom {
        (Color32::TRANSPARENT, *theme::PANEL)
    } else {
        (*theme::PANEL, Color32::TRANSPARENT)
    };
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    p.add(mesh);
}

/// `]` (forward) or `[` (back), Shift or not ([`nav_allowed`]).
fn bracket_key(ui: &egui::Ui, content: Rect, keys_ok: bool) -> Option<bool> {
    if !nav_allowed(ui, content, keys_ok) {
        return None;
    }
    ui.ctx().input_mut(|i| {
        [
            (egui::Key::CloseBracket, true),
            (egui::Key::OpenBracket, false),
        ]
        .into_iter()
        .find(|(key, _)| {
            i.consume_key(egui::Modifiers::SHIFT, *key)
                || i.consume_key(egui::Modifiers::NONE, *key)
        })
        .map(|(_, forward)| forward)
    })
}

/// `key` (forward) or `Shift+key` (back) ([`nav_allowed`]).
fn nav_key(ui: &egui::Ui, content: Rect, keys_ok: bool, key: egui::Key) -> Option<bool> {
    if !nav_allowed(ui, content, keys_ok) {
        return None;
    }
    ui.ctx().input_mut(|i| {
        // Shift first: a plain pattern also matches with Shift held.
        if i.consume_key(egui::Modifiers::SHIFT, key) {
            Some(false)
        } else if i.consume_key(egui::Modifiers::NONE, key) {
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
            *theme::TEXT
        } else if resp.hovered() {
            *theme::DIM
        } else {
            *theme::FAINT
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

/// The pinned doom-loop banner: amber wash, a triangle, the message and `[Show failures]`
/// `[Dismiss]` buttons (an × when narrow).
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
        *theme::WARN,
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
        .layout_no_wrap(dismiss_text.to_owned(), dismiss_font.clone(), *theme::DIM)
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
        "Dismiss loop alert",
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
        .layout_no_wrap(label.to_owned(), theme::small(), *theme::DIM)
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
        |s: &str, font: FontId| p.layout_no_wrap(s.to_owned(), font, *theme::TEXT).size().x <= w;
    if fits(&text.full, theme::small()) {
        let g = one_line(p, text.full.clone(), theme::small(), *theme::TEXT, w);
        p.galley(pos2(at.x, at.y - g.size().y / 2.0), g, *theme::TEXT);
    } else if two_lines {
        let detail = text
            .details
            .iter()
            .find(|d| fits(d, theme::num(11.0)))
            .unwrap_or(&text.details[2]);
        let g1 = one_line(p, text.label.clone(), theme::small(), *theme::TEXT, w);
        let g2 = one_line(p, detail.clone(), theme::num(11.0), *theme::DIM, w);
        let y0 = at.y - (g1.size().y + 1.0 + g2.size().y) / 2.0;
        let y1 = y0 + g1.size().y + 1.0;
        p.galley(pos2(at.x, y0), g1, *theme::TEXT);
        p.galley(pos2(at.x, y1), g2, *theme::DIM);
    } else {
        let tail = p.layout_no_wrap(text.tail.clone(), theme::small(), *theme::TEXT);
        let label_w = w - tail.size().x;
        if label_w >= 24.0 {
            let g = one_line(p, text.label.clone(), theme::small(), *theme::TEXT, label_w);
            let tx = at.x + g.size().x;
            p.galley(pos2(at.x, at.y - g.size().y / 2.0), g, *theme::TEXT);
            p.galley(pos2(tx, at.y - tail.size().y / 2.0), tail, *theme::TEXT);
        } else {
            let all = format!("{}{}", text.label, text.tail);
            let g = one_line(p, all, theme::small(), *theme::TEXT, w);
            p.galley(pos2(at.x, at.y - g.size().y / 2.0), g, *theme::TEXT);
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
        *theme::SURFACE_3
    } else {
        theme::tint(theme::WARN, 0.08)
    };
    p.rect_filled(r, CornerRadius::same(theme::CHIP_ROUNDING), bg);
    p.text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        text,
        font,
        if on { *theme::WARN } else { *theme::TEXT },
    );
    let resp = if text == tip {
        resp
    } else {
        resp.on_hover_text(tip)
    };
    resp.clicked()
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
        "scene_apply" => return look(icon::CUBE, *theme::SCENE, "Scene"),
        "code_show" => return look(icon::CODE, *theme::FILE, "Show code"),
        "preview_write" => return look(icon::BROWSER, *theme::INFO, "Preview"),
        "status_note" => {
            return ToolLook {
                narration: true,
                ..look(icon::CHAT_TEXT, *theme::SCENE, "Note")
            };
        }
        _ => {}
    }
    // Claude Code tools that look like a kind they are not, then by kind.
    match tool {
        "Grep" | "Glob" | "LS" | "ToolSearch" => {
            return look(icon::MAGNIFYING_GLASS, *theme::DIM, tool);
        }
        "BashOutput" | "KillShell" | "KillBash" => return look(icon::TERMINAL, *theme::OK, tool),
        "TaskCreate" | "TaskUpdate" => return look(icon::LIST_BULLETS, *theme::WARN, tool),
        _ => {}
    }
    match ToolKind::of(tool) {
        ToolKind::Read => look(icon::FILE_TEXT, *theme::INFO, tool),
        ToolKind::Write => look(icon::FILE_PLUS, *theme::FILE, tool),
        ToolKind::Edit => look(icon::PENCIL_SIMPLE, *theme::FILE, tool),
        ToolKind::Shell => look(icon::TERMINAL, *theme::OK, tool),
        ToolKind::Fetch | ToolKind::Search => look(icon::GLOBE, *theme::INFO, tool),
        ToolKind::Agent => look(icon::ROBOT, *theme::AGENT, tool),
        ToolKind::Plan => look(icon::LIST_BULLETS, *theme::WARN, tool),
        ToolKind::Mcp | ToolKind::Browse => look(icon::PLUG, *theme::DIM, &display_tool_name(tool)),
        ToolKind::Other => look(icon::WRENCH, *theme::DIM, tool),
    }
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
    /// Left indent (a subagent's call, a merged row's call).
    indent: f32,
    /// Colour of the rail drawn in the indent.
    rail: Option<Color32>,
    /// The inspector shows this call.
    selected: bool,
    /// How far the row has landed (1 = in place).
    arrive: f32,
    /// Strength of the landing wash (0 = none).
    wash: f32,
    /// How far the success check has popped (1 = full size).
    pop: f32,
    /// The research chip names a failure in plain English, its raw text in the hover.
    friendly_errors: bool,
}

/// What drawing a tool row did.
struct RowOut {
    clicked: bool,
    /// A spinner is visible.
    spins: bool,
    /// A running timer is visible.
    ticks: bool,
    /// The research chip ("8 results", "200 · 34 KB") was clicked.
    research: bool,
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
        research: false,
        rect,
    };
    if !ui.is_rect_visible(rect) {
        return out;
    }
    let look = tool_look(&t.tool);
    // Only on-screen rows are in the accessibility tree, as the tool and what it worked on.
    resp.widget_info(|| {
        let what = truncate_chars(t.summary.trim(), 120);
        let label = if what.is_empty() {
            look.name.clone()
        } else {
            format!("{} {what}", look.name)
        };
        egui::WidgetInfo::selected(egui::Role::Button, true, env.selected, label)
    });
    // A landing row slides down into place as it fades in.
    let arrive = env.arrive.clamp(0.0, 1.0);
    let rect = rect.translate(vec2(0.0, -ARRIVAL_SLIDE * (1.0 - arrive)));
    let mut p = ui.painter_at(rect);
    if arrive < 1.0 {
        p.multiply_opacity(arrive);
    }
    if env.compact && env.odd {
        p.rect_filled(
            rect,
            CornerRadius::ZERO,
            theme::tint(theme::SURFACE_3, 0.45),
        );
    }
    if resp.hovered() || env.selected {
        p.rect_filled(rect, CornerRadius::same(6), theme::SURFACE_2);
    }
    if env.wash > 0.0 {
        p.rect_filled(
            rect,
            CornerRadius::same(6),
            theme::tint(look.color, theme::TINT_WASH * env.wash),
        );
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
    if let Some(c) = env.rail {
        let x = rect.min.x + env.indent - 7.0;
        p.line_segment(
            [pos2(x, rect.min.y), pos2(x, rect.max.y)],
            Stroke::new(1.5, c.gamma_multiply(0.45)),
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
    let running = t.is_running(env.now_ms);
    match t.ok {
        None if running => {
            paint_spinner(&p, status_c, 5.0, env.time_s, *theme::ACCENT);
            out.spins = true;
        }
        None => {
            p.text(
                status_c,
                egui::Align2::CENTER_CENTER,
                "…",
                theme::small(),
                *theme::FAINT,
            );
        }
        Some(true) => paint_check_scaled(
            &p,
            status_c,
            *theme::FAINT_DECOR,
            0.6 + 0.4 * env.pop.clamp(0.0, 1.0),
        ),
        Some(false) => paint_cross(&p, status_c, if loud { *theme::ERR } else { *theme::FAINT }),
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
            if long { *theme::WARN } else { *theme::DIM },
        );
        right = g.min.x - 6.0;
        if bg {
            let w = p
                .layout_no_wrap("bg".to_owned(), theme::caption(), *theme::FAINT)
                .size()
                .x
                + 14.0;
            let r = theme::chip(
                &p,
                pos2(right - w, cy),
                "bg",
                *theme::FAINT,
                *theme::SURFACE_3,
            );
            right = r.min.x - 6.0;
        } else if long {
            let g = p.text(
                pos2(right, cy),
                egui::Align2::RIGHT_CENTER,
                "long-running",
                theme::caption(),
                *theme::WARN,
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
                    *theme::WARN
                } else {
                    *theme::FAINT
                },
            );
        }
        // The columns take room only when they show something.
        if shown {
            right -= DUR_W + 6.0;
            if cols.bar {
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
                right -= BAR_W + 8.0;
            }
        }
        let hit = Rect::from_min_max(pos2(right, row.min.y), pos2(dur_right, row.max.y));
        if shown && hover.is_some_and(|h| hit.contains(h)) {
            tip = Some(duration_tip(&look.name, dur, env.median));
        }
    }

    // A web search's result count or a page's status and size, which opens the Research panel
    // at its step; only where the name and a readable summary keep their room. Short of room
    // the chip drops its size ("200"), then gives way; a failure's chip stays and the summary
    // goes instead (a cut-down "d…tion" says nothing).
    let mut keep_name = false;
    let mut drop_summary = false;
    if let Some(chip) = crate::research_panel::feed_chip(t, env.friendly_errors) {
        let font = FontId::new(theme::FONT_CAPTION, egui::FontFamily::Name("medium".into()));
        let width_of = |text: &str| {
            p.layout_no_wrap(text.to_owned(), font.clone(), *theme::TEXT)
                .size()
                .x
                + 12.0
        };
        let time_w = if env.compact && cols.time {
            TIME_W + 4.0
        } else {
            0.0
        };
        let left_edge =
            row.min.x + env.indent + 4.0 + time_w + if env.compact { 20.0 } else { 28.0 };
        let name_w = p
            .layout_no_wrap(look.name.clone(), theme::label(), *theme::TEXT)
            .size()
            .x;
        let summary_w = if t.summary.trim().is_empty() {
            0.0
        } else {
            8.0 + CHIP_SUMMARY_MIN_W
        };
        let fits = |w: f32, summary: f32| right - w - 6.0 > left_edge + name_w + summary;
        let full_w = width_of(&chip.text);
        let short_w = chip.short.as_deref().map(width_of);
        let shown = if fits(full_w, summary_w) {
            Some((chip.text.clone(), full_w))
        } else if let (Some(text), Some(w)) = (&chip.short, short_w)
            && fits(w, summary_w)
        {
            Some((text.clone(), w))
        } else if chip.failed && fits(full_w, 8.0) {
            drop_summary = true;
            Some((chip.text.clone(), full_w))
        } else {
            None
        };
        if let Some((text, w)) = shown {
            let r = Rect::from_min_size(
                pos2(right - w, cy - theme::CHIP_H / 2.0),
                vec2(w, theme::CHIP_H),
            );
            let chip_resp = ui.interact(
                r,
                ui.scope_id().with(("research_chip", &t.id)),
                Sense::click(),
            );
            chip_resp.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    true,
                    format!("{}: show in Research", chip.text),
                )
            });
            let mut tip = if text == chip.text {
                "Show in Research".to_owned()
            } else {
                format!("{}: show in Research", chip.text)
            };
            // A failure named in plain English keeps its raw details (status code, exact error)
            // in the hover.
            if let Some(raw) = &chip.raw {
                tip = format!("{raw}\n{tip}");
            }
            let fg = if chip.failed {
                *theme::ERR
            } else {
                *theme::INFO
            };
            let strength = if chip_resp.hovered() {
                0.26
            } else {
                theme::TINT_CHIP
            };
            theme::chip(&p, r.left_center(), &text, fg, theme::tint(fg, strength));
            if chip_resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            out.research = chip_resp.on_hover_text(tip).clicked();
            right = r.min.x - 8.0;
            // The chip took the summary's room, not the name's.
            keep_name = true;
        }
    }

    // Left: relative time (compact), then the icon.
    let mut x = row.min.x + 4.0 + env.indent;
    if env.compact && cols.time {
        if let Some(ts) = env.turn_start {
            p.text(
                pos2(x, cy),
                egui::Align2::LEFT_CENTER,
                relative_time(t.started_ms.saturating_sub(ts)),
                theme::num(11.0),
                *theme::FAINT,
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
            let g = one_line(
                &p,
                summary,
                theme::body(),
                *theme::TEXT,
                text_right - text_x,
            );
            p.galley(pos2(text_x, cy - g.size().y / 2.0), g, *theme::TEXT);
        } else {
            let name_font = if env.compact {
                theme::small()
            } else {
                theme::label()
            };
            // The name leaves room for the summary; an MCP name gives up its server first.
            let room = text_right - text_x;
            let name_room = if summary.is_empty() {
                room
            } else if keep_name {
                let full = p
                    .layout_no_wrap(look.name.clone(), name_font.clone(), *theme::TEXT)
                    .size()
                    .x;
                (room * 0.55).max(room.min(full))
            } else {
                (room * 0.55).max(room.min(64.0))
            };
            let name = fit_tool_name(&p, &look.name, &name_font, name_room);
            let g = one_line(&p, name, name_font, *theme::TEXT, name_room);
            let mut sx = text_x + g.size().x;
            p.galley(pos2(text_x, cy - g.size().y / 2.0), g, *theme::TEXT);
            let diff = t
                .kind
                .changes_files()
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
            // Beside a research chip, a summary shows only where it stays readable.
            let summary_min = if keep_name { CHIP_SUMMARY_MIN_W } else { 24.0 };
            if !summary.is_empty() && !drop_summary && avail > summary_min {
                let font = theme::small();
                let text = fit_summary(&p, &t.tool, &summary, &font, avail);
                let g = one_line(&p, text, font, *theme::DIM, avail);
                p.galley(
                    pos2(sx + 8.0, cy - g.size().y / 2.0),
                    g.clone(),
                    *theme::DIM,
                );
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
                        *theme::FILE,
                        theme::tint(theme::FILE, theme::TINT_CHIP),
                    );
                    p.text(
                        pos2(c.max.x + 6.0, cy),
                        egui::Align2::LEFT_CENTER,
                        format!("+{a}"),
                        theme::num(11.0),
                        *theme::OK,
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
    if env.selected {
        p.rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(1.0, theme::ACCENT),
            egui::StrokeKind::Inside,
        );
    }
    let tip = tip.unwrap_or_else(|| {
        if env.selected {
            "Click to close the inspector".to_owned()
        } else {
            "Click to inspect (j / k move the selection)".to_owned()
        }
    });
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
    let w = |s: String| p.layout_no_wrap(s, theme::num(11.0), *theme::OK).size().x;
    w(format!("+{added}"))
        + 4.0
        + w(format!("\u{2212}{removed}"))
        + if squares { 6.0 + 5.0 * 8.0 - 1.0 } else { 0.0 }
}

/// Width of a new file's `+N`.
fn added_width(p: &egui::Painter, added: u32) -> f32 {
    p.layout_no_wrap(format!("+{added}"), theme::num(11.0), *theme::OK)
        .size()
        .x
}

/// Width of the `new` chip.
fn new_chip_w(p: &egui::Painter) -> f32 {
    p.layout_no_wrap("new".to_owned(), theme::caption(), *theme::FILE)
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

/// What a reply row's controls did.
#[derive(Default)]
struct TranscriptOut {
    /// "Show more/less" was clicked.
    toggled: bool,
    /// A link was clicked.
    open_url: Option<String>,
}

/// Height of the first `n` rows of laid-out Markdown, and the height of the last of them.
pub(crate) fn collapsed_height(blocks: &[md::MdBlock], n: usize) -> (f32, f32) {
    let mut left = n;
    for b in blocks {
        for row in &b.galley.rows {
            left = left.saturating_sub(1);
            if left == 0 {
                return (b.y + row.rect().max.y, row.rect().height());
            }
        }
    }
    (md::height(blocks), 0.0)
}

/// Paints laid-out Markdown with its top-left at `origin`, `width` wide. With `fade` (the height
/// of a cut-off reply's last visible line), the lower part of that line fades from full to a
/// quarter opacity, in one strip per physical pixel, which reads right on any background, HUD
/// glass included.
pub(crate) fn paint_md(
    p: &egui::Painter,
    origin: egui::Pos2,
    width: f32,
    blocks: &[md::MdBlock],
    fade: Option<f32>,
) {
    /// The faded part of the line, and the opacity it ends at.
    const SHARE: f32 = 0.6;
    const LAST: f32 = 0.25;
    let clip = p.clip_rect();
    let Some(h) = fade
        .map(|h| h * SHARE)
        .filter(|h| *h > 0.0 && clip.height() > *h)
    else {
        paint_md_at(p, origin, width, blocks, 1.0);
        return;
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let strips = (h * p.pixels_per_point()).ceil().clamp(2.0, 48.0) as u8;
    let top = clip.max.y - h;
    let above = Rect::from_min_max(clip.min, pos2(clip.max.x, top));
    paint_md_at(&p.with_clip_rect(above), origin, width, blocks, 1.0);
    let n = f32::from(strips);
    for s in 0..strips {
        let y0 = top + h * f32::from(s) / n;
        let y1 = top + h * f32::from(s + 1) / n;
        let strip = Rect::from_min_max(pos2(clip.min.x, y0), pos2(clip.max.x, y1));
        let o = 1.0 - (1.0 - LAST) * (f32::from(s) + 0.5) / n;
        paint_md_at(&p.with_clip_rect(strip), origin, width, blocks, o);
    }
}

/// [`paint_md`] at one opacity.
fn paint_md_at(
    p: &egui::Painter,
    origin: egui::Pos2,
    width: f32,
    blocks: &[md::MdBlock],
    opacity: f32,
) {
    let clip = p.clip_rect();
    for b in blocks {
        let at = origin + vec2(0.0, b.y);
        let rows = Rect::from_min_size(at - vec2(0.0, 4.0), vec2(width, b.galley.size().y + 8.0));
        if !rows.intersects(clip) {
            continue;
        }
        if b.code {
            p.rect_filled(
                rows,
                CornerRadius::same(theme::CHIP_ROUNDING),
                theme::with_opacity(theme::WELL, 0.8 * opacity),
            );
        }
        if let Some(m) = &b.marker {
            p.add(
                egui::epaint::TextShape::new(at + vec2(b.x, 0.0), m.clone(), *theme::DIM)
                    .with_opacity_factor(opacity),
            );
        }
        p.add(
            egui::epaint::TextShape::new(at + vec2(b.text_x, 0.0), b.galley.clone(), *theme::TEXT)
                .with_opacity_factor(opacity),
        );
    }
}

/// Claude's reply (or a prompt outside any card), rendered as Markdown. Long text collapses to
/// three lines whose last fades out, with "Show more/less". The user's prompts sit in a neutral
/// bubble; Claude's prose keeps its blue tint.
fn transcript_row(
    ui: &mut egui::Ui,
    t: &TranscriptEntry,
    expanded: bool,
    md_cache: &mut MdCache,
    hud: bool,
) -> TranscriptOut {
    let user = t.speaker == Speaker::User;
    let (who, glyph, color) = match t.speaker {
        Speaker::User => ("You", theme::icon::USER, theme::DIM),
        Speaker::Assistant => ("Claude", theme::icon::SPARKLE, theme::INFO),
    };
    let mut out = TranscriptOut::default();
    ui.add_space(4.0);
    let frame = if user {
        egui::Frame::new().fill(if hud {
            theme::with_opacity(theme::SURFACE_2, HUD_FILL)
        } else {
            *theme::SURFACE_2
        })
    } else {
        egui::Frame::new()
            .fill(color.gamma_multiply(0.06))
            .stroke(Stroke::new(1.0, color.gamma_multiply(0.18)))
    };
    let frame = frame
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
        let width = ui.available_width().max(8.0);
        let blocks = md_cache.get(ui.painter(), t, width, expanded, hud);
        let rows: usize = blocks.iter().map(|b| b.galley.rows.len()).sum();
        let long = rows > COLLAPSED_LINES || t.text.chars().nth(COLLAPSED_CHARS).is_some();
        let (shown, last_row) = if expanded || !long {
            (md::height(&blocks), 0.0)
        } else {
            collapsed_height(&blocks, COLLAPSED_LINES)
        };
        let (rect, resp) = ui.allocate_exact_size(vec2(width, shown.max(1.0)), Sense::hover());
        // Screen readers (and tests) get the rendered text, without Markdown syntax.
        resp.widget_info(|| {
            let text: Vec<&str> = blocks.iter().map(|b| b.galley.text()).collect();
            egui::WidgetInfo::labeled(egui::Role::Label, true, text.join("\n"))
        });
        if ui.is_rect_visible(rect) {
            let p = ui.painter_at(rect);
            paint_md(
                &p,
                rect.min,
                width,
                &blocks,
                (!expanded && long && last_row > 0.0).then_some(last_row),
            );
            for (bi, b) in blocks.iter().enumerate() {
                for (li, (r, url)) in b.links.iter().enumerate() {
                    let r = r.translate(rect.min.to_vec2() + vec2(b.text_x, b.y));
                    let r = r.intersect(rect);
                    if !r.is_positive() {
                        continue;
                    }
                    let resp = ui.interact(
                        r,
                        ui.scope_id().with(("md_link", t.seq, bi, li)),
                        Sense::click(),
                    );
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, url));
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.on_hover_text(url).clicked()
                        && (url.starts_with("https://") || url.starts_with("http://"))
                    {
                        out.open_url = Some(url.clone());
                    }
                }
            }
        }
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
                out.toggled = true;
            }
        }
    });
    ui.add_space(4.0);
    out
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
                *theme::FAINT,
                &text,
                *theme::FAINT,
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
    paint_check_scaled(painter, c, color, 1.0);
}

/// [`paint_check`] at `scale` (a check popping in grows from 0.6 to 1).
fn paint_check_scaled(painter: &egui::Painter, c: egui::Pos2, color: Color32, scale: f32) {
    let pts = vec![
        c + vec2(-4.0, 0.0) * scale,
        c + vec2(-1.2, 3.0) * scale,
        c + vec2(4.0, -3.5) * scale,
    ];
    painter.add(egui::Shape::line(pts, Stroke::new(1.8, color)));
}

/// Paints a cross centred at `c`.
pub fn paint_cross(painter: &egui::Painter, c: egui::Pos2, color: Color32) {
    let s = Stroke::new(1.8, color);
    painter.line_segment([c + vec2(-3.5, -3.5), c + vec2(3.5, 3.5)], s);
    painter.line_segment([c + vec2(-3.5, 3.5), c + vec2(3.5, -3.5)], s);
}

/// Shortens MCP tool names: `mcp__server__tool` → `server · tool`. A server named by a UUID
/// (claude.ai connectors) keeps its first eight characters.
pub fn display_tool_name(tool: &str) -> String {
    if let Some(rest) = tool.strip_prefix("mcp__")
        && let Some((server, name)) = rest.split_once("__")
    {
        let server = if is_uuid(server) {
            &server[..8]
        } else {
            server
        };
        return format!("{server} · {name}");
    }
    tool.to_string()
}

/// Whether `s` is a UUID (`8-4-4-4-12` hex digits).
fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::event::{Event, Origin};
    use serde_json::json;

    /// Shortened by characters, as the painter shortens by width.
    fn chars_fit(n: usize) -> impl Fn(&str) -> bool {
        move |s: &str| s.chars().count() <= n
    }

    #[test]
    fn paths_keep_their_file_name() {
        let path = "demo app/src/very long folder name/main window.rs";
        assert_eq!(
            elide_path(path, chars_fit(40)).as_deref(),
            Some("\u{2026}/very long folder name/main window.rs")
        );
        assert_eq!(
            elide_path(path, chars_fit(20)).as_deref(),
            Some("\u{2026}/main window.rs")
        );
        assert_eq!(elide_path(path, chars_fit(10)), None);
        assert_eq!(
            elide_path("C:\\Users\\dev\\notes.md", chars_fit(14)).as_deref(),
            Some("\u{2026}\\dev\\notes.md")
        );
        assert_eq!(elide_path("no-separator.md", chars_fit(5)), None);
        assert!(is_path_tool("Edit") && !is_path_tool("Bash"));
    }

    #[test]
    fn urls_keep_their_host_and_last_segment() {
        let url = "https://docs.example.com/guide/chapter-two/install.html?ref=x";
        assert_eq!(
            elide_url(url, chars_fit(80)).as_deref(),
            Some("docs.example.com/guide/chapter-two/install.html?ref=x")
        );
        assert_eq!(
            elide_url(url, chars_fit(40)).as_deref(),
            Some("docs.example.com/\u{2026}/install.html")
        );
        assert_eq!(
            elide_url(url, chars_fit(16)).as_deref(),
            Some("\u{2026}/install.html")
        );
        assert_eq!(
            elide_url("https://example.com", chars_fit(11)).as_deref(),
            Some("example.com")
        );
        assert_eq!(elide_url(url, chars_fit(5)), None);
    }

    #[test]
    fn mcp_names_keep_the_tool() {
        assert_eq!(
            display_tool_name("mcp__00000000-1111-4222-8333-444455556666__prose"),
            "00000000 · prose"
        );
        assert_eq!(
            display_tool_name("mcp__claude-in-chrome__navigate"),
            "claude-in-chrome · navigate"
        );
        assert!(is_uuid("00000000-1111-4222-8333-444455556666"));
        assert!(!is_uuid("00000000-1111-4222-8333-44445555666"));
        assert!(!is_uuid("00000000x1111-4222-8333-444455556666"));
        let name = "claude-in-chrome \u{b7} navigate";
        assert_eq!(elide_server(name, chars_fit(40)), name);
        assert_eq!(
            elide_server(name, chars_fit(20)),
            "claude-i\u{2026} \u{b7} navigate"
        );
        assert_eq!(elide_server(name, chars_fit(8)), "navigate");
        assert_eq!(elide_server("Bash", chars_fit(2)), "Bash");
        assert_eq!(longest_fit(5, |k| k <= 3), Some(3));
        assert_eq!(longest_fit(5, |_| false), None);
        assert_eq!(longest_fit(0, |_| true), None);
    }

    #[test]
    fn title_counts_agree_in_number() {
        assert_eq!(title_counts(0, 0), "");
        assert_eq!(title_counts(1, 0), "1 tool");
        assert_eq!(title_counts(1, 1), "1 tool · 1 running");
        assert_eq!(title_counts(12, 2), "12 tools · 2 running");
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration(850), "850 ms");
        assert_eq!(format_duration(2400), "2.4 s");
        assert_eq!(format_duration(185_000), "3m 05s");
        assert_eq!(format_duration(3_599_999), "59m 59s");
        assert_eq!(format_duration(3_600_000), "1h 00m");
        assert_eq!(format_duration(202_029_000), "56h 07m");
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
    fn local_time_at_fixed_offsets() {
        // 2023-11-14 22:13:20.123 UTC.
        let ms = 1_700_000_000_123;
        assert_eq!(hms_at_offset(ms, 0), Some((22, 13, 20, 123)));
        assert_eq!(hms_at_offset(ms, -8 * 3600), Some((14, 13, 20, 123)));
        // Past midnight, and half-hour zones.
        assert_eq!(hms_at_offset(ms, 5 * 3600 + 1800), Some((3, 43, 20, 123)));
        assert_eq!(
            hms_at_offset(0, -3600),
            Some((23, 0, 0, 0)),
            "before the epoch"
        );
        assert_eq!(hms_at_offset(u64::MAX, 0), None);
    }

    /// macOS and Linux read the zone through jiff, with the daylight saving rule of the date.
    #[cfg(unix)]
    #[test]
    fn unix_local_time_follows_the_zone_rules() {
        let tz = jiff::tz::TimeZone::posix("PST8PDT,M3.2.0,M11.1.0").unwrap();
        // 2023-11-14 22:13:20 UTC is winter (UTC-8); 2023-07-01 12:00:00 UTC is summer (UTC-7).
        assert_eq!(
            local_hms_in(1_700_000_000_123, &tz),
            Some((14, 13, 20, 123))
        );
        assert_eq!(local_hms_in(1_688_212_800_000, &tz), Some((5, 0, 0, 0)));
        assert_eq!(local_hms_in(u64::MAX, &tz), None);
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
            detail: None,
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

        // An undone clear: the restored model ends on the same seq as the cleared one did.
        let kept = m.clone();
        m.clear();
        let late = ev(5, call("c", "Read", json!({})));
        m.push(late.clone());
        assert!(stats.update(&m, None));
        assert_eq!(stats.median("Bash"), None);
        let last = m.last_seq();
        m = kept;
        m.push(late);
        assert_eq!(m.last_seq(), last);
        assert!(stats.update(&m, None), "the swapped-in model recomputes");
        assert_eq!(stats.median("Bash"), Some(900));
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
        // A revert loop is not a failure loop, and counts read as words.
        let revert = LoopAlert {
            label: "build.bat".into(),
            count: 1,
            kind: LoopKind::Revert,
            ..alert.clone()
        };
        assert_eq!(
            banner_text(&revert, 0, None),
            "build.bat: an edit undid an earlier one · 00:00"
        );
        let t = BannerText::new(&revert, 0, None);
        assert_eq!(t.details[0], "reverted 1\u{d7} · 00:00");
        assert_eq!(t.tail, " reverted 1\u{d7} · 00:00");
        assert_eq!(
            loop_message(LoopKind::Revert, "build.bat", 3),
            "build.bat: edits undid each other 3 times"
        );
        let alternate = LoopAlert {
            label: "a / b".into(),
            count: 2,
            kind: LoopKind::Alternate,
            ..alert.clone()
        };
        assert_eq!(
            loop_message(alternate.kind, &alternate.label, 2),
            "a / b keep failing in turn (2 cycles)"
        );
        assert_eq!(
            BannerText::new(&alternate, 0, None).tail,
            " in turn 2\u{d7} · 00:00"
        );
        assert_eq!(
            loop_message(LoopKind::Repeat, "x", 1),
            "x has failed once in a row"
        );
        assert_eq!(times(2), "2 times");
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

    fn prompt(ts: u64, text: &str) -> Event {
        ev(ts, EventKind::UserPrompt { text: text.into() })
    }

    fn turn_end(ts: u64) -> Event {
        ev(
            ts,
            EventKind::TurnEnd {
                stop_hook_active: false,
                interrupted: false,
            },
        )
    }

    fn reply(ts: u64, text: &str) -> Event {
        ev(
            ts,
            EventKind::AssistantText {
                message_id: Some(format!("m{ts}")),
                text: text.into(),
                final_: true,
            },
        )
    }

    /// A finished call `id` of `tool` from `ts` to `ts + 5`.
    fn done(m: &mut Model, ts: u64, id: &str, tool: &str, ok: bool) {
        m.push(ev(
            ts,
            call(id, tool, json!({"file_path": format!("{id}.rs")})),
        ));
        m.push(ev(ts + 5, end(id, tool, ok, "error: boom", 5)));
    }

    fn feed(m: &Model, filter: Option<&SessionKey>, merge: bool) -> Vec<FeedItem> {
        build_feed(m, filter, &feed_turns(m, filter), merge).items
    }

    /// The tool ids of a feed's `Tool` items, top to bottom.
    fn tool_ids(m: &Model, items: &[FeedItem]) -> Vec<String> {
        items
            .iter()
            .filter_map(|it| match it {
                FeedItem::Tool(i) => Some(m.tool_calls()[*i].id.clone()),
                _ => None,
            })
            .collect()
    }

    /// Where each tool row and reply of a feed sits: (call id or reply text, its card's prompt).
    fn placement(m: &Model, items: &[FeedItem]) -> Vec<(String, String)> {
        let turns = feed_turns(m, None);
        let mut card = String::new();
        let mut out = Vec::new();
        for it in items {
            match it {
                FeedItem::TurnHeader {
                    turn: TurnRef::Turn(k),
                } => card.clone_from(&turns[*k].prompt),
                FeedItem::Tool(i) => out.push((m.tool_calls()[*i].id.clone(), card.clone())),
                FeedItem::Transcript(i) => {
                    out.push((m.transcript()[*i].text.clone(), card.clone()));
                }
                _ => {}
            }
        }
        out
    }

    /// Everything stamped in one millisecond (a replay sent back to back): rows go to the card
    /// of the prompt they followed, in the order they came.
    #[test]
    fn same_millisecond_rows_go_to_the_prompt_they_followed() {
        let mut m = Model::new(1_000);
        let t = 5_000;
        let say = |text: &str, id: &str| {
            ev(
                t,
                EventKind::AssistantText {
                    message_id: Some(id.into()),
                    text: text.into(),
                    final_: true,
                },
            )
        };
        m.push(prompt(t, "first"));
        m.push(say("Looking.", "r1"));
        m.push(ev(t, call("a1", "Bash", json!({"command": "ls"}))));
        m.push(ev(t, end("a1", "Bash", true, "ok", 1)));
        m.push(say("Listed.", "r2"));
        m.push(turn_end(t));
        m.push(prompt(t, "second"));
        m.push(ev(t, call("b1", "Bash", json!({"command": "ls"}))));
        m.push(ev(t, end("b1", "Bash", true, "ok", 1)));
        m.push(say("Again.", "r3"));
        let pairs = |v: &[(&str, &str)]| -> Vec<(String, String)> {
            v.iter()
                .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
                .collect()
        };
        assert_eq!(
            placement(&m, &feed(&m, None, false)),
            pairs(&[
                ("b1", "second"),
                ("Again.", "second"),
                ("Looking.", "first"),
                ("a1", "first"),
                ("Listed.", "first"),
            ])
        );
    }

    /// Two replies of the same length in the same millisecond are laid out (and sized) apart:
    /// one never borrows the other's layout.
    #[test]
    fn same_millisecond_replies_keep_their_own_layout() {
        let entry = |seq: u64, text: &str| TranscriptEntry {
            session: SessionKey::new("s"),
            speaker: Speaker::Assistant,
            message_id: None,
            text: text.into(),
            complete: true,
            ts_ms: 5_000,
            seq,
        };
        let (a, b) = (entry(1, "First reply."), entry(2, "Other reply."));
        assert_eq!(a.text.len(), b.text.len());
        assert_ne!(
            MdKey::new(&a, 320.0, false, 1.0, false),
            MdKey::new(&b, 320.0, false, 1.0, false)
        );
        // And the feed lists each once.
        let mut m = Model::new(1_000);
        m.push(prompt(5_000, "go"));
        for id in ["x1", "x2"] {
            m.push(ev(
                5_000,
                EventKind::AssistantText {
                    message_id: Some(id.into()),
                    text: format!("Reply {id}."),
                    final_: true,
                },
            ));
        }
        let shown: Vec<String> = placement(&m, &feed(&m, None, false))
            .into_iter()
            .map(|(t, _)| t)
            .collect();
        assert_eq!(shown, ["Reply x1.", "Reply x2."]);
    }

    /// Calls after a turn ended, without a new prompt (a background task's follow-up), make its
    /// card run again, so the feed follows its newest rows.
    #[test]
    fn calls_after_the_end_make_the_card_run_again() {
        let mut m = Model::new(1_000);
        m.push(prompt(1_000, "serve"));
        done(&mut m, 1_100, "a1", "Bash", true);
        m.push(turn_end(1_200));
        let mut v = ActivityView::default();
        v.rebuild(&m, None, None, true);
        assert!(v.cards[0].end_ms.is_some());
        m.push(ev(
            9_000,
            call("a2", "Bash", json!({"command": "tail log"})),
        ));
        v.rebuild(&m, None, None, true);
        assert_eq!(v.cards.len(), 1);
        assert_eq!(v.cards[0].end_ms, None, "the card runs");
    }

    #[test]
    fn feed_is_newest_turn_first_and_chronological_inside() {
        let mut m = Model::new(1_000);
        m.push(prompt(1_000, "first"));
        done(&mut m, 1_100, "a1", "Bash", true);
        done(&mut m, 1_200, "a2", "Edit", true);
        m.push(reply(1_300, "Did **it**."));
        m.push(turn_end(1_400));
        m.push(prompt(2_000, "second"));
        done(&mut m, 2_100, "b1", "Bash", true);
        done(&mut m, 2_200, "b2", "Write", true);
        let items = feed(&m, None, true);
        let turns = feed_turns(&m, None);
        // Card 2 (newest) first: its header, rows, footer; then card 1 with the reply last.
        assert_eq!(
            items[0],
            FeedItem::TurnHeader {
                turn: TurnRef::Turn(1)
            }
        );
        assert_eq!(turns[1].prompt, "second");
        assert_eq!(
            tool_ids(&m, &items),
            vec!["b1", "b2", "a1", "a2"],
            "newest card first, chronological inside"
        );
        let second_header = items
            .iter()
            .position(|it| {
                *it == FeedItem::TurnHeader {
                    turn: TurnRef::Turn(0),
                }
            })
            .expect("first card");
        assert_eq!(
            items[second_header - 1],
            FeedItem::TurnFooter {
                turn: TurnRef::Turn(1)
            }
        );
        // The prompt shows in the header, not as a transcript row; the reply stays (last).
        let transcripts: Vec<&FeedItem> = items
            .iter()
            .filter(|it| matches!(it, FeedItem::Transcript(_)))
            .collect();
        assert_eq!(transcripts.len(), 1);
        assert!(matches!(items[items.len() - 2], FeedItem::Transcript(_)));
        assert!(
            !items.contains(&FeedItem::Receipt { turn: 0 }),
            "a short finished turn has no receipt"
        );
        assert!(
            items.contains(&FeedItem::Receipt { turn: 1 }),
            "a running turn keeps a slot for its \"needs you\" line"
        );
    }

    #[test]
    fn feed_filters_sessions_and_keeps_earlier_items() {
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
        // Sessions without turns: one "Earlier" card each, newest activity first.
        let items = feed(&m, None, true);
        assert_eq!(
            items,
            vec![
                FeedItem::TurnHeader {
                    turn: TurnRef::Earlier(s1.clone())
                },
                FeedItem::Event(0),
                FeedItem::Event(2),
                FeedItem::TurnFooter {
                    turn: TurnRef::Earlier(s1.clone())
                },
                FeedItem::TurnHeader {
                    turn: TurnRef::Earlier(s2.clone())
                },
                FeedItem::Event(1),
                FeedItem::TurnFooter {
                    turn: TurnRef::Earlier(s2.clone())
                },
            ]
        );
        let items = feed(&m, Some(&s2), true);
        assert_eq!(items.len(), 3);
        // Items before a session's first prompt go into its "Earlier" card, below the turn.
        m.push(Event::new(
            40,
            Origin::ClaudeCode,
            s1.clone(),
            EventKind::UserPrompt { text: "go".into() },
        ));
        let items = feed(&m, Some(&s1), true);
        assert_eq!(
            items.last(),
            Some(&FeedItem::TurnFooter {
                turn: TurnRef::Earlier(s1.clone())
            })
        );
        assert!(matches!(
            items[0],
            FeedItem::TurnHeader {
                turn: TurnRef::Turn(_)
            }
        ));
    }

    #[test]
    fn sessions_without_prompts_use_implicit_turns() {
        let mut m = Model::new(1_000);
        done(&mut m, 1_000, "a", "Bash", true);
        // A long pause opens a second implicit turn.
        done(
            &mut m,
            1_000 + 2 * glassbox_core::model::IMPLICIT_TURN_GAP_MS,
            "b",
            "Bash",
            true,
        );
        let turns = feed_turns(&m, None);
        assert_eq!(turns.len(), 2);
        assert!(turns.iter().all(|t| t.implicit));
        let items = feed(&m, None, true);
        let headers = items
            .iter()
            .filter(|it| matches!(it, FeedItem::TurnHeader { .. }))
            .count();
        assert_eq!(headers, 2);
        assert_eq!(tool_ids(&m, &items), vec!["b", "a"]);
    }

    #[test]
    fn subagent_children_follow_their_task() {
        let mut m = Model::new(1_000);
        m.push(prompt(1_000, "explore"));
        m.push(ev(
            1_100,
            call(
                "task",
                "Task",
                json!({"subagent_type": "Explore", "description": "Survey"}),
            ),
        ));
        m.push(ev(
            1_150,
            EventKind::SubagentStart {
                agent_id: "ag1".into(),
                agent_type: Some("Explore".into()),
            },
        ));
        for (k, ts) in [(1, 1_200), (2, 1_300)] {
            let mut e = ev(
                ts,
                call(&format!("c{k}"), "Read", json!({"file_path": "x"})),
            );
            e.agent = Some("ag1".into());
            m.push(e);
            let mut e = ev(ts + 10, end(&format!("c{k}"), "Read", true, "", 10));
            e.agent = Some("ag1".into());
            m.push(e);
        }
        // The main agent works meanwhile.
        done(&mut m, 1_250, "main", "Bash", true);
        m.push(ev(
            1_400,
            EventKind::SubagentStop {
                agent_id: "ag1".into(),
            },
        ));
        m.push(ev(1_450, end("task", "Task", true, "done", 350)));
        let items = feed(&m, None, true);
        let task = m.tool("task").map(|_| {
            m.tool_calls()
                .iter()
                .position(|t| t.id == "task")
                .expect("task index")
        });
        let group = items
            .iter()
            .find_map(|it| match it {
                FeedItem::AgentGroup {
                    parent_tool,
                    children,
                    ..
                } => Some((parent_tool, children)),
                _ => None,
            })
            .expect("a group");
        assert_eq!(*group.0, task);
        let kids: Vec<&str> = group
            .1
            .iter()
            .map(|i| m.tool_calls()[*i].id.as_str())
            .collect();
        assert_eq!(kids, vec!["c1", "c2"], "children, oldest first");
        // Children are not repeated as rows; the main agent's call is.
        assert_eq!(tool_ids(&m, &items), vec!["main"]);
        // The children's reads are never merged.
        assert!(!items.iter().any(|it| matches!(it, FeedItem::Merged { .. })));
    }

    #[test]
    fn exact_agent_links_beat_the_time_window() {
        use glassbox_core::event::{AgentDetail, ToolDetail};
        let mut m = Model::new(1_000);
        m.push(prompt(1_000, "two agents"));
        // Two Task calls run at once; both subagents start while both run. By time alone the
        // first call claims the first subagent; the results say it is the other way round.
        for (id, ts) in [("t1", 1_100), ("t2", 1_110)] {
            m.push(ev(ts, call(id, "Task", json!({"description": id}))));
        }
        for (agent, ts) in [("first", 1_150), ("second", 1_160)] {
            m.push(ev(
                ts,
                EventKind::SubagentStart {
                    agent_id: agent.into(),
                    agent_type: None,
                },
            ));
            let mut e = ev(
                ts + 5,
                call(&format!("c-{agent}"), "Read", json!({"file_path": agent})),
            );
            e.agent = Some(agent.into());
            m.push(e);
        }
        let groups = |m: &Model| -> Vec<(String, Vec<String>)> {
            feed(m, None, true)
                .iter()
                .filter_map(|it| match it {
                    FeedItem::AgentGroup {
                        parent_tool: Some(p),
                        children,
                        ..
                    } => Some((
                        m.tool_calls()[*p].id.clone(),
                        children
                            .iter()
                            .map(|i| m.tool_calls()[*i].id.clone())
                            .collect(),
                    )),
                    _ => None,
                })
                .collect()
        };
        let has = |g: &[(String, Vec<String>)], task: &str, child: &str| {
            g.iter()
                .any(|(t, c)| t == task && c.len() == 1 && c[0] == child)
        };
        // While both run: one call per subagent, in order, and the research trail's attribution
        // (the core's `agent_parents`) agrees.
        let g = groups(&m);
        assert!(
            has(&g, "t1", "c-first") && has(&g, "t2", "c-second"),
            "{g:?}"
        );
        let s = SessionKey::new("s");
        assert_eq!(
            m.agent_parent(&s, "first").map(|t| t.id.as_str()),
            Some("t1")
        );
        assert_eq!(
            m.agent_parent(&s, "second").map(|t| t.id.as_str()),
            Some("t2")
        );

        for (id, agent, ts) in [("t1", "second", 1_400), ("t2", "first", 1_500)] {
            let mut k = end(id, "Task", true, "done", 300);
            if let EventKind::ToolEnd { detail, .. } = &mut k {
                *detail = Some(std::sync::Arc::new(ToolDetail::Agent(AgentDetail {
                    agent_id: agent.into(),
                    status: Some("completed".into()),
                })));
            }
            m.push(ev(ts, k));
        }
        let g = groups(&m);
        assert!(
            has(&g, "t1", "c-second") && has(&g, "t2", "c-first"),
            "{g:?}"
        );
        assert_eq!(
            m.agent_parent(&s, "second").map(|t| t.id.as_str()),
            Some("t1")
        );
    }

    #[test]
    fn unmatched_subagents_get_a_group_of_their_own() {
        let mut m = Model::new(1_000);
        m.push(prompt(1_000, "x"));
        m.push(ev(
            1_100,
            EventKind::SubagentStart {
                agent_id: "lone".into(),
                agent_type: None,
            },
        ));
        let mut e = ev(1_200, call("k", "Bash", json!({"command": "ls"})));
        e.agent = Some("lone".into());
        m.push(e);
        let items = feed(&m, None, true);
        assert!(items.iter().any(|it| matches!(
            it,
            FeedItem::AgentGroup { parent_tool: None, children, .. } if children.len() == 1
        )));
    }

    #[test]
    fn runs_merge_from_three_and_a_failure_breaks_them() {
        let mut m = Model::new(1_000);
        m.push(prompt(1_000, "x"));
        done(&mut m, 1_100, "r1", "Read", true);
        done(&mut m, 1_200, "r2", "Grep", true);
        // Two only: not merged.
        done(&mut m, 1_300, "b1", "Bash", true);
        done(&mut m, 1_400, "r3", "Read", true);
        done(&mut m, 1_500, "r4", "Glob", true);
        done(&mut m, 1_600, "r5", "Read", true);
        done(&mut m, 1_650, "r5b", "Read", true);
        // A failed read breaks the run.
        done(&mut m, 1_700, "r6", "Read", false);
        done(&mut m, 1_800, "r7", "Read", true);
        done(&mut m, 1_900, "r8", "Read", true);
        for k in 0..4 {
            let id = format!("s{k}");
            m.push(ev(
                2_000 + k * 10,
                call(&id, "mcp__glassbox__scene_apply", json!({"ops": [1, 2, 3]})),
            ));
            m.push(ev(
                2_005 + k * 10,
                end(&id, "mcp__glassbox__scene_apply", true, "", 5),
            ));
        }
        let items = feed(&m, None, true);
        let merged: Vec<(&MergeKind, usize, &str)> = items
            .iter()
            .filter_map(|it| match it {
                FeedItem::Merged { kind, tools, label } => {
                    Some((kind, tools.len(), label.as_str()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            merged,
            vec![
                (&MergeKind::Explore, 4, "Explored 3 files · 1 search"),
                (&MergeKind::Scene, 4, "Scene \u{d7}4 · 12 ops"),
            ]
        );
        assert_eq!(
            tool_ids(&m, &items),
            vec!["r1", "r2", "b1", "r6", "r7", "r8"]
        );
        // Compact density shows every call.
        let items = feed(&m, None, false);
        assert!(!items.iter().any(|it| matches!(it, FeedItem::Merged { .. })));
    }

    #[test]
    fn folder_listings_and_notebook_reads_are_not_merged() {
        let mut m = Model::new(1_000);
        m.push(prompt(1_000, "x"));
        for (i, (tool, input)) in [
            ("LS", json!({"path": "/w"})),
            ("LS", json!({"path": "/w/src"})),
            ("NotebookRead", json!({"notebook_path": "/w/a.ipynb"})),
            ("LS", json!({"path": "/w/docs"})),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("l{i}");
            let ts = 1_100 + i as u64 * 100;
            m.push(ev(ts, call(&id, tool, input)));
            m.push(ev(ts + 5, end(&id, tool, true, "", 5)));
        }
        let items = feed(&m, None, true);
        assert!(!items.iter().any(|it| matches!(it, FeedItem::Merged { .. })));
        assert_eq!(tool_ids(&m, &items), ["l0", "l1", "l2", "l3"]);
    }

    #[test]
    fn feed_is_capped_by_dropping_the_oldest_turns() {
        let mut m = Model::new(5_000);
        for t in 0..4u64 {
            let base = 1_000 + t * 100_000;
            m.push(prompt(base, &format!("turn {t}")));
            for k in 0..120u64 {
                done(
                    &mut m,
                    base + 10 + k * 10,
                    &format!("t{t}_{k}"),
                    "Bash",
                    true,
                );
            }
            m.push(turn_end(base + 5_000));
        }
        let built = build_feed(&m, None, &feed_turns(&m, None), true);
        assert!(built.items.len() <= MAX_ROWS);
        assert_eq!(built.note.as_deref(), Some("Showing the newest 2 turns"));
        assert!(tool_ids(&m, &built.items)[0].starts_with("t3_"));
        // One huge turn keeps its newest rows.
        let mut m = Model::new(5_000);
        m.push(prompt(1_000, "big"));
        for k in 0..400u64 {
            done(&mut m, 1_010 + k * 10, &format!("k{k}"), "Bash", true);
        }
        let built = build_feed(&m, None, &feed_turns(&m, None), true);
        assert!(built.items.len() <= MAX_ROWS);
        assert_eq!(
            tool_ids(&m, &built.items).last().map(String::as_str),
            Some("k399")
        );
        // The card says so at its top, right under its header (and its "needs you" line).
        assert!(
            built.items[..3]
                .iter()
                .any(|it| matches!(it, FeedItem::Trimmed { count } if *count > 100)),
            "{:?}",
            &built.items[..3]
        );
        assert!(built.note.is_none());
    }

    #[test]
    fn a_huge_subagent_keeps_its_group_and_newest_calls() {
        let mut m = Model::new(5_000);
        m.push(prompt(1_000, "survey"));
        m.push(ev(
            1_100,
            call("task", "Task", json!({"subagent_type": "Explore"})),
        ));
        m.push(ev(
            1_150,
            EventKind::SubagentStart {
                agent_id: "ag".into(),
                agent_type: Some("Explore".into()),
            },
        ));
        for k in 0..400u64 {
            let id = format!("c{k}");
            let mut e = ev(1_200 + k * 10, call(&id, "Bash", json!({"command": "ls"})));
            e.agent = Some("ag".into());
            m.push(e);
            let mut e = ev(1_205 + k * 10, end(&id, "Bash", true, "", 5));
            e.agent = Some("ag".into());
            m.push(e);
        }
        let built = build_feed(&m, None, &feed_turns(&m, None), true);
        let weight: usize = built.items.iter().map(FeedItem::weight).sum();
        assert!(weight <= MAX_ROWS, "{weight}");
        let (children, hidden) = built
            .items
            .iter()
            .find_map(|it| match it {
                FeedItem::AgentGroup {
                    children, hidden, ..
                } => Some((children, *hidden)),
                _ => None,
            })
            .expect("the group stays");
        assert!(children.len() >= 290, "{}", children.len());
        assert_eq!(children.len() + hidden, 400);
        assert_eq!(
            children.last().map(|i| m.tool_calls()[*i].id.as_str()),
            Some("c399"),
            "the newest calls stay"
        );
        assert!(
            built.items[..3]
                .iter()
                .any(|it| matches!(it, FeedItem::Trimmed { count } if *count == hidden))
        );
    }

    #[test]
    fn receipt_outcome_follows_the_last_calls_failure() {
        let mut m = Model::new(1_000);
        m.push(prompt(1_000, "find"));
        m.push(ev(
            1_100,
            call("g", "Bash", json!({"command": "grep -q foo x"})),
        ));
        m.push(ev(41_000, end("g", "Bash", false, "exit 1", 10)));
        m.push(turn_end(41_100));
        let turns = feed_turns(&m, None);
        assert!(turns[0].last_error.is_some());
        let built = build_feed(&m, None, &turns, true);
        let info = |loud: bool, interrupted: bool| {
            HashMap::from([(
                0usize,
                FailInfo {
                    loud,
                    interrupted,
                    line: None,
                    settled: true,
                },
            )])
        };
        let card = |fails: &HashMap<usize, FailInfo>| {
            make_cards(&m, None, &turns, &built.items, fails, &mut HashMap::new())
                .into_iter()
                .next()
                .expect("card")
        };
        // A quiet failure (`grep` finding nothing): the header and the receipt agree it is done.
        let c = card(&info(false, false));
        let r = c.receipt.as_ref().expect("receipt");
        assert_eq!(c.failed, 0);
        assert_eq!(r.outcome, Outcome::Done);
        assert!(r.line().starts_with("Done in 0:40"), "{}", r.line());
        let c = card(&info(false, true));
        let r = c.receipt.as_ref().expect("receipt");
        assert_eq!(r.outcome, Outcome::Stopped);
        assert!(r.line().starts_with("Stopped after"), "{}", r.line());
        let c = card(&info(true, false));
        let r = c.receipt.as_ref().expect("receipt");
        assert_eq!((c.failed, r.outcome), (1, Outcome::Failed));
        assert!(r.line().starts_with("Failed after"), "{}", r.line());
    }

    /// A turn the user interrupted reads as stopped, whatever its last call did.
    #[test]
    fn an_interrupted_turns_receipt_says_stopped() {
        let mut m = Model::new(1_000);
        m.push(prompt(1_000, "fetch"));
        m.push(ev(1_100, call("w", "WebFetch", json!({"url": "x"}))));
        m.push(ev(41_000, end("w", "WebFetch", false, "Interrupted", 10)));
        m.push(ev(
            41_000,
            EventKind::TurnEnd {
                stop_hook_active: false,
                interrupted: true,
            },
        ));
        let turns = feed_turns(&m, None);
        assert!(turns[0].interrupted);
        let built = build_feed(&m, None, &turns, true);
        let c = make_cards(
            &m,
            None,
            &turns,
            &built.items,
            &HashMap::new(),
            &mut HashMap::new(),
        )
        .into_iter()
        .next()
        .expect("card");
        let r = c.receipt.as_ref().expect("receipt");
        assert_eq!(r.outcome, Outcome::Stopped);
        assert!(r.line().starts_with("Stopped after 0:40"), "{}", r.line());
    }

    #[test]
    fn narration_between_scene_calls_joins_the_run() {
        let mut m = Model::new(1_000);
        m.push(prompt(1_000, "city"));
        let mut ts = 1_100;
        let mut step = |m: &mut Model, id: &str, tool: &str| {
            m.push(ev(ts, call(id, tool, json!({"ops": [1, 2]}))));
            m.push(ev(ts + 5, end(id, tool, true, "", 5)));
            ts += 10;
        };
        step(&mut m, "n0", "mcp__glassbox__status_note");
        for k in 0..3 {
            step(&mut m, &format!("s{k}"), "mcp__glassbox__scene_apply");
            step(&mut m, &format!("n{}", k + 1), "mcp__glassbox__status_note");
        }
        let items = feed(&m, None, true);
        let merged: Vec<(usize, &str)> = items
            .iter()
            .filter_map(|it| match it {
                FeedItem::Merged { tools, label, .. } => Some((tools.len(), label.as_str())),
                _ => None,
            })
            .collect();
        // s0 n1 s1 n2 s2: the narration before the first and after the last scene call stays.
        assert_eq!(merged, vec![(5, "Scene \u{d7}3 · 6 ops")]);
        assert_eq!(tool_ids(&m, &items), vec!["n0", "n3"]);
    }

    #[test]
    fn the_live_edge_follows_a_running_card() {
        // A running card taller than the view: its bottom sits at the bottom of the view.
        let e = live_edge(2_000.0, 800.0, true, 5_000.0);
        assert!((e.target - 1_200.0).abs() < 1e-3);
        assert!(e.contains(1_200.0));
        assert!(
            e.contains(1_400.0),
            "the newest rows are still in the lower half"
        );
        assert!(!e.contains(1_100.0), "scrolled up to older rows");
        assert!(!e.contains(1_700.0), "scrolled down to older cards");
        // A short or finished card: the top.
        assert_eq!(live_edge(300.0, 800.0, true, 0.0).target, 0.0);
        let e = live_edge(2_000.0, 800.0, false, 5_000.0);
        assert_eq!(e.target, 0.0);
        assert!(e.contains(4.0) && !e.contains(100.0));
        // The card's bottom a pixel past the content (rounding): the target is the furthest the
        // view scrolls, which the view reaches and then stays at.
        let e = live_edge(1_412.0, 732.0, true, 679.0);
        assert!((e.target - 679.0).abs() < 1e-3);
        assert!(e.contains(679.0));
    }

    #[test]
    fn folding_never_hides_failed_or_running_rows() {
        let mut m = Model::new(1_000);
        m.push(prompt(1_000, "old"));
        done(&mut m, 1_100, "ok", "Bash", true);
        done(&mut m, 1_200, "bad", "Bash", false);
        // A subagent's call (a background agent's): the turn's end does not end it.
        let mut hung = ev(1_300, call("hung", "Bash", json!({"command": "sleep 9"})));
        hung.agent = Some("bg".into());
        m.push(hung);
        m.push(turn_end(1_400));
        m.push(prompt(2_000, "new"));
        let mut v = ActivityView::default();
        v.rebuild(&m, None, None, true);
        let old = v
            .cards
            .iter()
            .find(|c| c.prompt == "old")
            .expect("old card");
        assert!(!old.auto_folded(2_000 + AUTO_COLLAPSE_MS - 1), "not yet");
        assert!(old.auto_folded(2_000 + AUTO_COLLAPSE_MS));
        let new = v.cards.iter().find(|c| c.prompt == "new").expect("new");
        assert!(
            !new.auto_folded(u64::MAX),
            "the newest card never folds on its own"
        );
        // A folded card draws only its pinned rows: the failure and the running call.
        let fx_now = 1_500;
        let none = HashMap::new();
        let draw = FeedDraw {
            items: &v.items,
            cards: &v.cards,
            fails: &v.fails,
            stats: &v.stats,
            expanded: &v.expanded,
            card_open: &v.card_open,
            prompt_open: &v.prompt_open,
            merged_open: &v.merged_open,
            groups_closed: &v.groups_closed,
            receipt_seen: &v.receipt_seen,
            md: &mut v.md,
            body_h: &mut v.body_h,
            env: FeedEnv {
                model: &m,
                now_ms: fx_now,
                feed_now: fx_now,
                fold_now: fx_now,
                live: true,
                time_s: 0.0,
                compact: false,
                reduce_motion: true,
                clock_now: Instant::now(),
                flash_id: None,
                flash_t: 0.0,
                scroll_to: None,
                scroll_near: None,
                selected: None,
                arrivals: &none,
                completions: &none,
                hud: false,
                friendly_errors: true,
            },
            out: FeedOut::default(),
            row_y: Vec::new(),
            header_y: Vec::new(),
            tool_rows: Vec::new(),
            origin: 0.0,
            zebra: 0,
            receipt_shown: false,
            first_bottom: None,
        };
        let pinned: Vec<&str> = m
            .tool_calls()
            .iter()
            .enumerate()
            .filter(|(i, _)| draw.pinned(*i))
            .map(|(_, t)| t.id.as_str())
            .collect();
        assert_eq!(pinned, vec!["bad", "hung"]);
    }

    #[test]
    fn footer_omits_usage_without_points_and_zeros() {
        let files = vec![
            ("src/a.rs".to_owned(), 80, 19),
            ("src/b.rs".to_owned(), 6, 0),
        ];
        let none = UsageTotals::default();
        assert_eq!(
            footer_parts(24, &files, 2, &none),
            vec!["24 tools", "2 files +86 \u{2212}19", "2 agents"]
        );
        assert_eq!(footer_parts(1, &[], 0, &none), vec!["1 tool"]);
        assert!(footer_parts(0, &[], 0, &none).is_empty(), "never zeros");
        let usage = UsageTotals {
            requests: 3,
            input_tokens: 15_000,
            output_tokens: 3_200,
            cost_usd: 0.414,
            ..UsageTotals::default()
        };
        assert_eq!(
            footer_parts(24, &[], 0, &usage),
            vec!["24 tools", "~18.2k tok", "~$0.41"]
        );
        assert_eq!(worked_duration(252_000), "4m 12s");
        assert_eq!(worked_part(252_000).as_deref(), Some("Worked 4m 12s"));
        assert_eq!(worked_part(999), None, "never 'Worked 0s'");
        assert_eq!(worked_duration(42_000), "42s");
        assert_eq!(worked_duration(3_900_000), "1h 05m");
        assert_eq!(tokens_short(850), "850");
        assert_eq!(tokens_short(1_400_000), "1.4M");
    }

    #[test]
    fn receipts_need_thirty_seconds_and_tests_are_optional() {
        let mut m = Model::new(1_000);
        m.push(prompt(1_000, "short"));
        done(&mut m, 1_100, "a", "Bash", true);
        m.push(turn_end(20_000));
        m.push(prompt(40_000, "long"));
        done(&mut m, 40_100, "b", "Bash", true);
        m.push(reply(80_000, "All done."));
        m.push(turn_end(80_000 + 251_000 - 40_000));
        let items = feed(&m, None, true);
        let receipts: Vec<&FeedItem> = items
            .iter()
            .filter(|it| matches!(it, FeedItem::Receipt { .. }))
            .collect();
        assert_eq!(
            receipts,
            vec![&FeedItem::Receipt { turn: 1 }],
            "the long turn only"
        );
        // The reply reads right under the receipt.
        assert!(matches!(items[2], FeedItem::Transcript(_)));

        let turns = feed_turns(&m, None);
        let usage = UsageTotals::default();
        let input = ReceiptInput {
            outcome: Outcome::Done,
            failed: 0,
            first_failed: None,
            tests: None,
            usage: &usage,
        };
        assert!(receipt(turns[0], &input).is_none(), "under 30 s");
        let r = receipt(turns[1], &input).expect("receipt");
        assert_eq!(r.line(), "Done in 4:11 · 1 tool");
        assert!(!r.segments.iter().any(|s| s.text.starts_with("tests")));
        let tests = TestSummary {
            framework: "tap",
            passed: 3,
            failed: 0,
            skipped: 0,
        };
        let usage = UsageTotals {
            requests: 1,
            cost_usd: 0.31,
            ..UsageTotals::default()
        };
        let r = receipt(
            turns[1],
            &ReceiptInput {
                outcome: Outcome::Done,
                failed: 1,
                first_failed: Some("b"),
                tests: Some((tests, "b".into())),
                usage: &usage,
            },
        )
        .expect("receipt");
        assert_eq!(
            r.line(),
            "Done in 4:11 · 1 tool (1 failed) · ~$0.31 · tests 3/3 pass"
        );
        assert_eq!(r.segments[1].action, Some(SegAction::Failed("b".into())));
        assert_eq!(r.segments[3].action, Some(SegAction::Tests("b".into())));
        assert_eq!(receipt_clock(3_723_000), "1:02:03");
    }

    #[test]
    fn copied_summary_is_markdown() {
        let md = receipt_markdown(
            "Build the\nlanding page",
            "Done in 4:51 · 2 files (+10 \u{2212}2)",
            &[("src/a.rs".into(), 8, 2), ("src/b.rs".into(), 2, 0)],
            &[("Bash".into(), "error[E0425]: cannot find value `y`".into())],
        );
        assert_eq!(
            md,
            "**Prompt:** Build the landing page\n\n\
             Done in 4:51 · 2 files (+10 \u{2212}2)\n\n\
             **Files**\n\
             - `src/a.rs` +8 \u{2212}2\n\
             - `src/b.rs` +2 \u{2212}0\n\n\
             **Failures**\n\
             - Bash: error[E0425]: cannot find value `y`\n"
        );
        assert_eq!(
            receipt_markdown("", "Done in 0:31", &[], &[]),
            "Done in 0:31\n"
        );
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
        v.rebuild(&m, None, None, true);
        let ids: Vec<&str> = v.failed_rows.iter().map(|(_, id)| id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["f1", "f2"],
            "top to bottom: chronological in their card"
        );
        let alert = LoopAlert {
            key: 1,
            label: "npm test".into(),
            count: 3,
            first_ms: 0,
            last_ms: 10,
            kind: LoopKind::Repeat,
        };
        v.rebuild(&m, None, Some(&alert), true);
        assert_eq!(v.items.len(), 1, "only the loop's failures");
        assert!(v.cards.is_empty());
        assert_eq!(v.failed_rows.len(), 1);
        // E walks forward and wraps; Shift+E walks back.
        v.rebuild(&m, None, None, true);
        v.row_y = vec![0.0, 25.0, 50.0, 75.0, 100.0];
        assert_eq!(v.next_failed(true).map(|(_, id)| id.as_str()), Some("f1"));
        v.cursor = Some("f1".into());
        assert_eq!(v.next_failed(true).map(|(_, id)| id.as_str()), Some("f2"));
        v.cursor = Some("f2".into());
        assert_eq!(v.next_failed(true).map(|(_, id)| id.as_str()), Some("f1"));
        assert_eq!(v.next_failed(false).map(|(_, id)| id.as_str()), Some("f1"));
        // Jumping unfolds the card that holds the call.
        v.jump_to("ok");
        assert_eq!(v.scroll_to.as_deref(), Some("ok"));
        v.apply_reveal(&m);
        assert_eq!(v.card_open.get(&v.cards[0].key), Some(&true));
        // `]` and `[` walk the card headers.
        v.header_y = vec![0.0, 300.0, 600.0];
        v.scroll_y = 300.0;
        assert_eq!(v.next_header(true), Some(600.0));
        assert_eq!(v.next_header(false), Some(0.0));
    }

    /// A light/dark switch with no new events rebuilds the cards: receipts keep no colours of
    /// the old palette.
    #[test]
    fn cards_follow_a_palette_switch() {
        let mut m = Model::new(1_000);
        m.push(prompt(40_000, "long"));
        done(&mut m, 40_100, "b", "Bash", true);
        m.push(turn_end(291_000));
        let head = |v: &ActivityView| {
            v.cards
                .iter()
                .find_map(|c| c.receipt.as_ref())
                .map(|r| r.segments[0].color)
        };
        let mut v = ActivityView::default();
        theme::set_appearance(theme::Mode::Dark, &theme::Overrides::default());
        draw_feed(&mut v, &m, 300_000, None, &[]);
        assert_eq!(head(&v), Some(theme::DARK.text));
        theme::set_appearance(theme::Mode::Light, &theme::Overrides::default());
        draw_feed(&mut v, &m, 300_000, None, &[]);
        assert_eq!(head(&v), Some(theme::LIGHT.text));
        theme::set_appearance(theme::Mode::System, &theme::Overrides::default());
    }

    /// Draws `v` once (800 × 600) at `now_ms` with `selected`, sending `keys`; then runs the
    /// selection keys. Returns the actions both asked for.
    fn draw_feed(
        v: &mut ActivityView,
        m: &Model,
        now_ms: u64,
        selected: Option<&str>,
        keys: &[egui::Key],
    ) -> Vec<UiAction> {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut clock = motion::AnimClock::new(Instant::now(), now_ms);
        let mut actions = Vec::new();
        let events = keys
            .iter()
            .map(|key| egui::Event::Key {
                key: *key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .collect();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            let mut fx = FrameCtx {
                now_ms,
                time_s: 0.0,
                clock: &mut clock,
                reduce_motion: true,
                last_event_at: None,
                density: Density::Comfortable,
                opacity: 1.0,
                selected,
                actions: &mut actions,
            };
            let rect = ui.max_rect();
            v.ui(ui, rect, Rect::NOTHING, m, None, None, &mut fx);
            // The keys need the feed to be hot: the window is all feed.
            v.selection_keys(ui.ctx(), m, selected, false, fx.actions);
        });
        out.textures_delta.clear();
        actions
    }

    /// The frame the feed of `m` wants at `now_ms` once its rows have arrived: it is drawn
    /// twice, the second time ten seconds later on the animation clock.
    fn feed_wants(m: &Model, now_ms: u64) -> Option<Class> {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut v = ActivityView::default();
        let start = Instant::now();
        let mut wants = None;
        for later in [0.0, 10.0] {
            let mut clock = motion::AnimClock::new(start + Duration::from_secs_f64(later), now_ms);
            let mut actions = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                time: Some(later),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let mut fx = FrameCtx {
                    now_ms,
                    time_s: later,
                    clock: &mut clock,
                    reduce_motion: false,
                    last_event_at: None,
                    density: Density::Comfortable,
                    opacity: 1.0,
                    selected: None,
                    actions: &mut actions,
                };
                let rect = ui.max_rect();
                v.ui(ui, rect, Rect::NOTHING, m, None, None, &mut fx);
            });
            out.textures_delta.clear();
            wants = clock.pending().map(|(_, c)| c);
        }
        wants
    }

    /// Folding a card animates on the frame clock from its very first frame (egui is never asked
    /// for a repaint of its own), and stops asking once it has folded.
    #[test]
    fn a_card_folds_on_the_frame_clock() {
        let mut m = Model::new(1000);
        m.push(prompt(1_000, "one"));
        done(&mut m, 1_010, "a1", "Bash", true);
        m.push(turn_end(1_100));
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut v = ActivityView::default();
        let start = Instant::now();
        // One frame at `t` seconds: the class the clock wants, and egui's own repaint delay.
        let frame = |v: &mut ActivityView, t: f64| {
            let mut clock = motion::AnimClock::new(start + Duration::from_secs_f64(t), 1_200);
            let mut actions = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                time: Some(t),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let mut fx = FrameCtx {
                    now_ms: 1_200,
                    time_s: t,
                    clock: &mut clock,
                    reduce_motion: false,
                    last_event_at: None,
                    density: Density::Comfortable,
                    opacity: 1.0,
                    selected: None,
                    actions: &mut actions,
                };
                let rect = ui.max_rect();
                v.ui(ui, rect, Rect::NOTHING, &m, None, None, &mut fx);
            });
            out.textures_delta.clear();
            let delay = out
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map_or(Duration::MAX, |o| o.repaint_delay);
            (clock.pending().map(|(_, c)| c), delay)
        };
        // Settle: rows landed, heights measured.
        for t in [0.0, 5.0, 10.0] {
            frame(&mut v, t);
        }
        assert_eq!(frame(&mut v, 11.0), (None, Duration::MAX), "at rest");
        let key = v.cards.first().expect("a card").key;
        v.card_open.insert(key, false);
        assert_eq!(
            frame(&mut v, 12.0),
            (Some(Class::Arrival), Duration::MAX),
            "the fold's first frame asks the clock for the next"
        );
        let secs = motion::SLOW.as_secs_f64();
        assert_eq!(frame(&mut v, 12.0 + secs / 2.0).0, Some(Class::Arrival));
        assert_eq!(
            frame(&mut v, 12.0 + secs + 0.01),
            (None, Duration::MAX),
            "folded"
        );
    }

    #[test]
    fn only_a_working_turn_spins() {
        let mut m = Model::new(1000);
        m.push(prompt(1_000, "build it"));
        done(&mut m, 1_100, "a", "Read", true);
        assert_eq!(
            feed_wants(&m, 1_200),
            Some(Class::Indicator),
            "a working turn spins"
        );
        // Quiet (no event for 90 s): still, as on the pill; its footer keeps counting.
        assert_eq!(
            feed_wants(&m, 1_105 + glassbox_core::model::QUIET_AFTER_MS + 1_000),
            Some(Class::Ticker)
        );
        // A tool whose end never came: still once the spin limit passed.
        m.push(ev(2_000, call("b", "Bash", json!({"command": "make"}))));
        assert_eq!(feed_wants(&m, 2_000 + SPIN_LIMIT_MS), None);

        // An MCP client's implicit turn waiting to settle reads as worked, as on the pill.
        let mut m = Model::new(1000);
        let mcp = |ts: u64, kind: EventKind| {
            Event::new(ts, Origin::McpClient, SessionKey::new("mcp"), kind)
        };
        m.push(mcp(1_000, call("s", "scene_apply", json!({}))));
        m.push(mcp(1_005, end("s", "scene_apply", true, "", 5)));
        assert_eq!(
            feed_wants(&m, 3_000),
            None,
            "settling: no spinner, no ticks"
        );
    }

    #[test]
    fn j_and_k_walk_the_drawn_tool_rows_in_reading_order() {
        let mut m = Model::new(1000);
        m.push(prompt(1_000, "one"));
        done(&mut m, 1_010, "a1", "Bash", true);
        done(&mut m, 1_020, "a2", "Edit", true);
        m.push(turn_end(1_100));
        m.push(prompt(2_000, "two"));
        for (k, id) in ["b1", "b2", "b3"].into_iter().enumerate() {
            done(&mut m, 2_010 + 10 * k as u64, id, "Bash", true);
        }
        let mut v = ActivityView::default();
        draw_feed(&mut v, &m, 2_100, None, &[]);
        let order: Vec<&str> = v.tool_rows.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            order,
            ["b1", "b2", "b3", "a1", "a2"],
            "newest card first, oldest row first inside it"
        );
        let ids: Vec<String> = order.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(
            step_selection(&ids, Some("b3"), true, 0).as_deref(),
            Some("a1")
        );
        assert_eq!(
            step_selection(&ids, Some("b1"), false, 0).as_deref(),
            Some("b1"),
            "k stays at the top"
        );
        assert_eq!(
            step_selection(&ids, Some("a2"), true, 0).as_deref(),
            Some("a2"),
            "j stays at the bottom"
        );
        assert_eq!(step_selection(&ids, None, true, 3).as_deref(), Some("a1"));
        assert_eq!(step_selection(&[], None, true, 0), None);
        // The keys themselves: j moves down, k up, Esc clears, C copies the command.
        let a = draw_feed(&mut v, &m, 2_100, Some("b2"), &[egui::Key::J]);
        assert!(a.contains(&UiAction::SelectTool("b3".into())), "{a:?}");
        let a = draw_feed(&mut v, &m, 2_100, Some("b2"), &[egui::Key::ArrowUp]);
        assert!(a.contains(&UiAction::SelectTool("b1".into())), "{a:?}");
        let a = draw_feed(&mut v, &m, 2_100, Some("b2"), &[egui::Key::Escape]);
        assert!(a.contains(&UiAction::ClearSelection), "{a:?}");
        let a = draw_feed(&mut v, &m, 2_100, None, &[egui::Key::J]);
        assert!(
            a.contains(&UiAction::SelectTool("b1".into())),
            "j without a selection starts at the top of the view: {a:?}"
        );
    }

    #[test]
    fn rows_inserted_above_the_anchor_move_the_offset_by_their_height() {
        let (a, b, c, n1, n2) = (1u64, 2, 3, 10, 11);
        let mut pitches = HashMap::from([(a, 20.0), (b, 30.0), (c, 25.0), (n1, 40.0), (n2, 10.5)]);
        // The view's top is 5px into `b` (its top at 20, the offset at 25).
        let anchor = (b, 20.0, 25.0);
        assert_eq!(
            anchored_offset(&[a, b, c], &pitches, anchor, 25.0),
            Some(25.0),
            "nothing moved"
        );
        assert_eq!(
            anchored_offset(&[n1, n2, a, b, c], &pitches, anchor, 25.0),
            Some(25.0 + 40.0 + 10.5),
            "exactly the inserted height"
        );
        // Rows below the anchor change nothing; unmeasured rows above count as the guess.
        pitches.remove(&n2);
        assert_eq!(
            anchored_offset(&[n1, n2, a, b, n2, c], &pitches, anchor, 18.0),
            Some(25.0 + 40.0 + 18.0)
        );
        assert_eq!(anchored_offset(&[a, c], &pitches, anchor, 18.0), None);
        // The anchor is the item at the top of the view (hidden rows share their successor's top).
        let keys = [a, b, c, n1];
        let row_y = [0.0, 20.0, 50.0, 50.0];
        assert_eq!(first_visible(&keys, &row_y, 25.0), Some((b, 20.0)));
        assert_eq!(first_visible(&keys, &row_y, 50.0), Some((n1, 50.0)));
        assert_eq!(first_visible(&keys, &row_y, 0.0), Some((a, 0.0)));
        assert_eq!(first_visible(&[], &[], 0.0), None);
    }

    #[test]
    fn bursts_animate_only_the_newest_row() {
        let now = Instant::now();
        let at = |ms: u64| now - Duration::from_millis(ms);
        let three: VecDeque<Instant> = [at(0), at(100), at(240)].into();
        assert!(!is_burst(&three, now));
        let four: VecDeque<Instant> = [at(0), at(100), at(200), at(250)].into();
        assert!(is_burst(&four, now), "four within 250 ms");
        let spread: VecDeque<Instant> = [at(0), at(300), at(600), at(900)].into();
        assert!(!is_burst(&spread, now));
        // More than 30 in the last second, even with none in the last 250 ms.
        let busy: VecDeque<Instant> = (0..31).map(|k| at(300 + k * 20)).collect();
        assert!(is_burst(&busy, now));
        // Landing while following: a burst keeps only the newest call animating.
        let mut m = Model::new(1000);
        m.push(prompt(1_000, "go"));
        let mut v = ActivityView::default();
        v.scan(&m, None, true, true, 0, now);
        for k in 0..5 {
            m.push(ev(1_010 + k, call(&format!("c{k}"), "Bash", json!({}))));
        }
        v.scan(&m, None, true, true, 0, now);
        assert_eq!(v.tail.arrivals.keys().collect::<Vec<_>>(), ["c4"]);
    }

    #[test]
    fn the_pill_points_at_the_live_edge() {
        assert_eq!(new_pill_text(37, false), "\u{2191} 37 new \u{b7} Resume");
        assert_eq!(new_pill_text(0, false), "\u{2191} Resume");
        // A running card grows down past the view: its newest rows land below.
        assert_eq!(new_pill_text(3, true), "\u{2193} 3 new \u{b7} Resume");
        assert_eq!(new_pill_text(0, true), "\u{2193} Resume");
    }

    #[test]
    fn the_pill_counts_what_landed_while_paused() {
        let mut m = Model::new(1000);
        m.push(prompt(1_000, "go"));
        let mut v = ActivityView::default();
        let now = Instant::now();
        v.rebuild(&m, None, None, true);
        v.scan(&m, None, true, false, 0, now);
        assert_eq!(v.tail.new_rows, 0, "the first look counts nothing");
        let old: HashSet<u64> = v.item_keys.iter().copied().collect();
        m.push(prompt(2_000, "more"));
        for k in 0..39 {
            m.push(ev(2_010 + k, call(&format!("c{k}"), "Bash", json!({}))));
            m.push(ev(2_011 + k, end(&format!("c{k}"), "Bash", true, "", 1)));
        }
        // A subagent's calls fold into one group row.
        m.push(ev(
            2_100,
            call(
                "task",
                "Task",
                json!({"subagent_type": "Explore", "description": "Survey"}),
            ),
        ));
        m.push(ev(
            2_110,
            EventKind::SubagentStart {
                agent_id: "ag1".into(),
                agent_type: Some("Explore".into()),
            },
        ));
        for k in 0..5 {
            let mut e = ev(
                2_120 + k,
                call(&format!("a{k}"), "Read", json!({"file_path": "x"})),
            );
            e.agent = Some("ag1".into());
            m.push(e);
        }
        v.rebuild(&m, None, None, true);
        let fresh = fresh_rows(&old, &v.items, &v.item_keys, &m);
        assert_eq!(
            fresh, 41,
            "a prompt, 39 calls and the agent's group: {:?}",
            v.items
        );
        v.scan(&m, None, true, false, fresh, now);
        assert_eq!(v.tail.new_rows, 41);
        assert!(v.tail.arrivals.is_empty(), "nothing lands while paused");
        // Following again starts the count over; a replay forgets where it was.
        v.scan(&m, None, true, true, 0, now);
        assert_eq!(v.tail.new_rows, 0);
        v.scan(&m, None, false, true, 0, now);
        assert_eq!(v.tail.seen_seq, None);
    }
}
