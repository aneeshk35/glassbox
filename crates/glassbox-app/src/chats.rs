//! Which chats the app shows, and a model per chat.
//!
//! # The gate (ingest thread)
//!
//! [`Gate`] is shared by the ingest thread and the UI thread. The ingest thread consults it for
//! every envelope, before normalising (see [`crate::ingest::Pipeline`]):
//!
//! * A live Claude Code hook session needs opting in (`/glassbox on`, `glassbox chat on`, or the
//!   "Show" buttons of the app) under the default [`ChatsSetting::TurnedOn`]. Its events are not
//!   normalised and never reach a model until then; the gate only notes the chat in
//!   [`SeenChats`] (at most [`watch::MAX_SEEN`], the latest prompt cut to 120 characters).
//! * Every other source is shown without it: GlassBox's MCP tools, the proxy, OpenTelemetry,
//!   `glassbox demo` and `glassbox replay` ([`watch::needs_opt_in`]).
//! * Under [`ChatsSetting::Every`] every Claude Code chat is shown. Chats not on the watch list
//!   are still noted in [`SeenChats`] there, so `glassbox chat on` (without `--session`) finds
//!   the chat the user is in.
//! * `/glassbox off` (or `glassbox chat off`) takes a chat off the watch list. A chat that is
//!   shown without the list (demo, replay, MCP, or any Claude Code chat under
//!   [`ChatsSetting::Every`]) is hidden instead, for the rest of the run (at most
//!   [`MAX_HIDDEN`]), until it says `/glassbox on` again.
//!
//! The [`WatchList`] lives in the gate too: the ingest thread turns chats on and off and notes
//! their activity, the UI thread saves it ([`Chats::persist`]: debounced, atomic, at most
//! [`watch::MAX_WATCHED`] entries) and loads it at start.
//!
//! # A model per chat (UI thread)
//!
//! [`Chats`] keeps a [`Model`] shard per chat, fed by the same pump as the app's global model:
//! each event goes to the global model (every chat shown this run; the 3D scene and an "every
//! chat" view draw it) and to its chat's shard, so the panels of a view are exact per chat. The
//! window title, the taskbar icon and the attention ladder read the global model's sessions that
//! are still listed ([`Chats::shown_keys`]): a chat turned off keeps its events there until a
//! clear, but no longer shows in them nor alerts. It is also retired from the global model's
//! aggregates ([`Chats::sync_retired`], [`Model::retire_session`]), so the status bar, the
//! header's cost and stats and the loop alerts drop it in the same frame, and count it again
//! once it is turned on. A shard keeps at most [`SHARD_CAPACITY`]
//! events, [`SHARD_EVENT_BYTES`] of event log and [`SHARD_FILE_BYTES`] of file contents; at most
//! [`MAX_LIVE_SHARDS`] are live at once, holding at most [`SHARDS_EVENT_BUDGET`] of event log
//! together (shards a view draws are never dropped for it). An event's written file content
//! ([`glassbox_core::event::SharedText`]) is shared with the global model, not copied; its other
//! payloads are, and count in both models' caps. A chat beyond that keeps its place in [`Chats::list`] (and the global model keeps
//! its events); its shard is rebuilt when it is shown ([`Chats::ensure_shard`]): at once from
//! the global model's events of that chat, then from its transcript by a backfill on a
//! background thread when it has one. Live events that reach the shard before that backfill
//! starts buffering them are kept and merged in ([`Chats::backfilling`]).
//!
//! When a chat is turned on, its history so far is backfilled from its transcript (see
//! [`glassbox_core::transcript::backfill`]); the ingest thread buffers the chat's live events
//! meanwhile and the shard is replaced by the backfill followed by the live events it did not
//! already have ([`crate::ingest::ShardFill`]). Backfilled history goes to the shard only, not
//! to the global model. A clear cuts the histories of the chats shown: no later backfill brings
//! back what they did before it, until the clear is undone ([`Chats::clear_history`]).
//!
//! The HUD shows the main view's chat (its card and glance come from that chat's shard), like
//! the main window; another chat that needs the user shows through the window title, the taskbar
//! icon and the attention ladder, which follow every chat shown.
//!
//! # The main view's chat
//!
//! [`Chats::active`] is the chat the main window shows. `/glassbox on` (and `glassbox chat on`)
//! makes the chat it names active and asks for the window to come forward
//! ([`Chats::take_focus`]). Under [`ChatsSetting::TurnedOn`] the main view always shows one
//! chat while any is shown: with none picked yet, the most recently active one (picked once, so
//! the view does not jump between chats on its own), unless the user picks every chat in the
//! session picker. Under [`ChatsSetting::Every`] no chat is
//! picked by default: the main view shows every chat at once, from the global model, as 0.1 did
//! (`None`), until a chat is picked or turned on. A chat that is turned off leaves the list, its
//! shard is dropped and it is queued for [`Chats::take_closed`] (for its pop-out window, if
//! any).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use glassbox_core::event::{Event, EventKind, Origin, SessionKey};
use glassbox_core::jump::ChatOrigin;
use glassbox_core::model::{Model, RunKind, Session};
use glassbox_core::provider::Provider;
use glassbox_core::transcript;
use glassbox_core::watch::{self, ChatInfo, SeenChat, SeenChats, WatchList};

use crate::ingest::{IngestCmd, ShardFill};
use crate::settings::ChatsSetting;

/// Most events a chat's shard keeps.
pub const SHARD_CAPACITY: usize = 2_000;
/// Most approximate bytes of event log a chat's shard keeps (its transcript and terminal text
/// are bounded in proportion, see [`Model::with_limits`]). The shard caps times
/// [`MAX_LIVE_SHARDS`] count in the app's memory ceiling ([`crate::app::PAYLOAD_CEILING_BYTES`]).
pub const SHARD_EVENT_BYTES: usize = 3 * 1024 * 1024;
/// Most bytes of file contents a chat's shard keeps (the file just changed is always kept).
pub const SHARD_FILE_BYTES: usize = 1024 * 1024;
/// Most payload bytes one shard holds under its byte caps (see
/// [`glassbox_core::model::payload_limit`]).
pub const SHARD_PAYLOAD_BYTES: usize =
    glassbox_core::model::payload_limit(SHARD_EVENT_BYTES, SHARD_FILE_BYTES);
/// Most chat shards live at once.
pub const MAX_LIVE_SHARDS: usize = 8;
/// Most shards kept whatever the frame ([`Chats::keep_shards`]): one less than
/// [`MAX_LIVE_SHARDS`], so the main view's chat always has room.
pub const MAX_KEPT_SHARDS: usize = MAX_LIVE_SHARDS - 1;
/// Most approximate bytes of event log (and the text derived from it) all live shards keep
/// together: beyond it the least recently used shard no view draws goes (it is rebuilt when
/// shown). Shards that views draw are never evicted, so the memory ceiling counts every live
/// shard at its own caps ([`SHARD_PAYLOAD_BYTES`]).
pub const SHARDS_EVENT_BUDGET: usize = 12 * 1024 * 1024;
/// Most bytes of pictures from Blender the live shards keep that the global model has let go of
/// (those it still has are shared with it). Beyond it the oldest go.
pub const SHARD_PICTURES_BUDGET: usize = 4 * 1024 * 1024;
/// Most live events kept for a shard while the backfill the UI asked for has not started.
const MAX_EARLY_EVENTS: usize = 1_000;
/// Most chats whose history a clear cut ([`Chats::clear_history`]).
const MAX_CLEARED: usize = 256;
/// Most chats hidden for the rest of the run (`/glassbox off` of a chat shown without the list).
pub const MAX_HIDDEN: usize = 64;
/// Most demo and replay chats remembered as shown this run.
pub const MAX_AUTO: usize = 64;
/// Most chats whose origin block ("Jump to chat") is kept.
pub const MAX_ORIGINS: usize = 128;
/// Most turned-off chats waiting for [`Chats::take_closed`].
pub const MAX_CLOSED: usize = 16;
/// The watch list is saved this long after the last change to it.
pub const WATCH_SAVE_DEBOUNCE: Duration = Duration::from_secs(2);
/// A watch list whose chats only showed activity is saved this long after the first of it.
pub const WATCH_TOUCH_SAVE_AFTER: Duration = Duration::from_secs(60);
/// While a save runs on its thread, the UI looks for its outcome this often.
const WATCH_SAVE_POLL: Duration = Duration::from_millis(100);
/// A shard neither shown nor fed for this many frames may make room for a new chat's shard.
const SHARD_IDLE_TICKS: u64 = 60 * 60 * 15;
/// Most chats remembered as having lost their shard to the byte budget.
const MAX_BUDGET_EVICTED: usize = 64;

// -------------------------------------------------------------------------------------------------
// The gate
// -------------------------------------------------------------------------------------------------

/// What the gate knows: the setting, the watch list, the chats seen but not shown, and the chats
/// hidden or shown without the list this run.
#[derive(Debug, Default)]
pub struct GateState {
    mode: ChatsSetting,
    watched: WatchList,
    seen: SeenChats,
    /// Chats hidden for the rest of the run, most recent first.
    hidden: VecDeque<String>,
    /// Demo and replay chats shown this run, most recent first.
    auto: VecDeque<String>,
    /// The watch list changed (a chat on or off, what is known about one): save it soon.
    watch_dirty: bool,
    /// Only activity times of watched chats changed: save it eventually.
    touch_dirty: bool,
    /// A live Claude Code hook event arrived (shown or not).
    hook_seen: bool,
    /// Where chats run, as their hooks saw it ("Jump to chat"), most recent first (at most
    /// [`MAX_ORIGINS`]; kept for the run only).
    origins: VecDeque<(String, ChatOrigin)>,
}

impl GateState {
    /// The `chats` setting.
    pub fn mode(&self) -> ChatsSetting {
        self.mode
    }

    /// The chats turned on.
    pub fn watched(&self) -> &WatchList {
        &self.watched
    }

    /// The Claude Code chats seen but not on the watch list.
    pub fn seen(&self) -> &SeenChats {
        &self.seen
    }

    /// True when `session` is hidden for the rest of the run.
    pub fn is_hidden(&self, session: &str) -> bool {
        self.hidden.iter().any(|s| s == session)
    }

    /// True when `session` is a demo or replay chat shown this run.
    pub fn is_auto(&self, session: &str) -> bool {
        self.auto.iter().any(|s| s == session)
    }

    /// A live Claude Code hook event arrived this run.
    pub fn hook_seen(&self) -> bool {
        self.hook_seen
    }

    /// Where `session` runs, when its hook said (see [`glassbox_core::jump`]).
    pub fn origin(&self, session: &str) -> Option<&ChatOrigin> {
        self.origins
            .iter()
            .find(|(s, _)| s == session)
            .map(|(_, o)| o)
    }

    /// Notes where `session` runs (a newer block replaces an older one).
    pub(crate) fn note_origin(&mut self, session: &str, origin: ChatOrigin) {
        self.origins.retain(|(s, _)| s != session);
        self.origins.push_front((session.to_string(), origin));
        self.origins.truncate(MAX_ORIGINS);
    }

    pub(crate) fn set_mode(&mut self, mode: ChatsSetting) -> bool {
        let changed = self.mode != mode;
        self.mode = mode;
        changed
    }

    pub(crate) fn watched_mut(&mut self) -> &mut WatchList {
        &mut self.watched
    }

    pub(crate) fn seen_mut(&mut self) -> &mut SeenChats {
        &mut self.seen
    }

    pub(crate) fn hide(&mut self, session: &str) {
        self.hidden.retain(|s| s != session);
        self.hidden.push_front(session.to_string());
        self.hidden.truncate(MAX_HIDDEN);
    }

    pub(crate) fn unhide(&mut self, session: &str) -> bool {
        let before = self.hidden.len();
        self.hidden.retain(|s| s != session);
        before != self.hidden.len()
    }

    /// Notes a demo or replay chat as shown; true when it is new.
    pub(crate) fn note_auto(&mut self, session: &str) -> bool {
        if self.auto.front().is_some_and(|s| s == session) {
            return false;
        }
        let known = self.is_auto(session);
        self.auto.retain(|s| s != session);
        self.auto.push_front(session.to_string());
        self.auto.truncate(MAX_AUTO);
        !known
    }

    pub(crate) fn mark_watch_dirty(&mut self) {
        self.watch_dirty = true;
    }

    pub(crate) fn mark_touched(&mut self) {
        self.touch_dirty = true;
    }

    pub(crate) fn mark_hook_seen(&mut self) {
        self.hook_seen = true;
    }

    /// Notes an unshown chat; true when what the app lists of it changed (a new chat, a new
    /// prompt or folder). Mere activity, which only reorders the seen chats, is not news: chats
    /// that are not shown cost the UI no frames.
    pub(crate) fn note_seen(&mut self, info: &ChatInfo<'_>, ts_ms: u64) -> bool {
        let fields = |seen: &SeenChats| {
            seen.get(info.session)
                .map(|c| (c.last_prompt.clone(), c.cwd.clone()))
        };
        let before = fields(&self.seen);
        self.seen.note(info, ts_ms);
        before != fields(&self.seen)
    }

    /// Takes the save flags: (the list changed, only activity changed).
    pub(crate) fn take_dirty(&mut self) -> (bool, bool) {
        let out = (self.watch_dirty, self.touch_dirty);
        self.watch_dirty = false;
        self.touch_dirty = false;
        out
    }

    /// Whether an event that reached the app is shown: never one of a hidden chat, nor a usage
    /// report of a Claude Code chat that is not shown.
    pub fn shows_event(&self, ev: &Event) -> bool {
        let s = ev.session.as_str();
        if self.is_hidden(s) {
            return false;
        }
        !(ev.origin == Origin::Telemetry
            && self.mode == ChatsSetting::TurnedOn
            && !self.watched.contains(s)
            && self.seen.get(s).is_some())
    }
}

/// The gate between producers and models, shared by the ingest and UI threads (see the module
/// docs). Lock it briefly; never across a frame.
#[derive(Debug)]
pub struct Gate {
    state: Mutex<GateState>,
    revision: AtomicU64,
    /// One bit per [`Provider::ALL`] entry whose events are dropped (`[providers]` in
    /// `config.toml`); none by default.
    providers_off: AtomicU8,
    /// New chats are turned on by themselves (`chats.auto_watch_new`, the tray's checkbox).
    auto_watch: AtomicBool,
}

impl Gate {
    /// A gate for `mode` with the chats of `watched` turned on.
    pub fn new(mode: ChatsSetting, watched: WatchList) -> Gate {
        Gate {
            state: Mutex::new(GateState {
                mode,
                watched,
                ..GateState::default()
            }),
            revision: AtomicU64::new(1),
            providers_off: AtomicU8::new(0),
            auto_watch: AtomicBool::new(false),
        }
    }

    /// Turns new chats on by themselves (`on`), or only with `/glassbox on` (see
    /// [`crate::ingest::Pipeline`]).
    pub fn set_auto_watch(&self, on: bool) {
        self.auto_watch.store(on, Ordering::Release);
    }

    /// Whether new chats are turned on by themselves.
    pub fn auto_watch(&self) -> bool {
        self.auto_watch.load(Ordering::Acquire)
    }

    /// Takes the events of `provider` (`on`) or drops them as they arrive (`[providers]` in
    /// `config.toml`). The agent's chats leave the list (and the alerts) while it is off, so a
    /// change bumps the revision.
    pub fn set_provider_enabled(&self, provider: Provider, on: bool) {
        let bit = provider_bit(provider);
        let before = if on {
            self.providers_off.fetch_and(!bit, Ordering::AcqRel)
        } else {
            self.providers_off.fetch_or(bit, Ordering::AcqRel)
        };
        if (before & bit == 0) != on {
            self.bump();
        }
    }

    /// Whether the events of `provider` are taken (no lock: checked for every envelope).
    pub fn provider_enabled(&self, provider: Provider) -> bool {
        self.providers_off.load(Ordering::Acquire) & provider_bit(provider) == 0
    }

    /// The agents turned off, one [`provider_bit`] each (see [`listed_session`]).
    fn providers_off(&self) -> u8 {
        self.providers_off.load(Ordering::Acquire)
    }

    /// The state (a panicked holder leaves usable data behind).
    pub fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes whenever the chats the app lists change (turned on or off, seen, hidden, titled);
    /// not for mere activity.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Notes a change of what the app lists.
    pub fn bump(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
    }
}

/// The [`Gate::providers_off`] bit of `provider`.
fn provider_bit(provider: Provider) -> u8 {
    let i = Provider::ALL
        .iter()
        .position(|p| *p == provider)
        .unwrap_or(0);
    1 << i
}

// -------------------------------------------------------------------------------------------------
// The chats
// -------------------------------------------------------------------------------------------------

/// One chat, as the chat strip, the overview and pop-outs show it.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatRow {
    /// The chat (its Claude Code session id, `mcp:<pid>`, a proxied server, …).
    pub key: SessionKey,
    /// Its title: the desktop app's title for it, else its first prompt, else its folder, else
    /// the source's label ("Claude Desktop", …).
    pub title: String,
    /// Its project folder's name, when known.
    pub project: Option<String>,
    /// Where it comes from, when its events say.
    pub origin: Option<Origin>,
    /// What it is doing now.
    pub state: RunKind,
    /// Since when (see [`glassbox_core::model::RunStateView::since_ms`]); 0 when unknown.
    pub state_since_ms: u64,
    /// It waits on the user (a permission prompt or a question).
    pub needs_you: bool,
    /// Its latest activity, ms since the Unix epoch (0: none known).
    pub last_ms: u64,
    /// It has a live shard ([`Chats::model_for`] gives it).
    pub live_shard: bool,
    /// Its history is being read from its transcript.
    pub loading: bool,
    /// It is on the watch list (turned on with `/glassbox on`); false for chats shown without it.
    pub watched: bool,
    /// The coding agent it runs in; `None` for MCP clients and proxied servers.
    pub provider: Option<Provider>,
    /// The model backend it runs on, when not its agent's own (e.g. "DeepSeek").
    pub backend: Option<String>,
    /// Pinned: its chip comes before the others (watched chats only).
    pub pinned: bool,
    /// When it was turned on, ms since the Unix epoch (0: not on the watch list). Chips keep
    /// this order unless the user moves them.
    pub turned_on_ms: u64,
}

impl ChatRow {
    /// The text of its provider badge ("Claude", "Claude · DeepSeek"); `None` without an agent.
    pub fn badge(&self) -> Option<std::borrow::Cow<'static, str>> {
        self.provider
            .map(|p| glassbox_core::provider::badge_text(p, self.backend.as_deref()))
    }
}

/// What "Jump to chat" knows of a chat (see [`glassbox_core::jump`]).
#[derive(Clone, Debug, Default)]
pub struct JumpTarget {
    /// Its agent.
    pub provider: Option<Provider>,
    /// Its working folder.
    pub cwd: Option<String>,
    /// Where its hook ran, when it said.
    pub origin: Option<ChatOrigin>,
    /// It runs in Claude Desktop (an MCP client or a proxied server's chat).
    pub desktop: bool,
}

impl JumpTarget {
    /// The planner's view of the chat `session`.
    pub fn chat<'a>(&'a self, session: &'a str) -> glassbox_core::jump::JumpChat<'a> {
        glassbox_core::jump::JumpChat {
            provider: self.provider,
            session,
            cwd: self.cwd.as_deref(),
            origin: self.origin.as_ref(),
            desktop: self.desktop,
        }
    }
}

/// One chat's model.
struct Shard {
    model: Model,
    /// The frame tick it was last shown or fed on.
    used: u64,
    /// A backfill for it runs.
    loading: bool,
    /// The UI asked for its backfill, which has not started buffering the chat's live events
    /// yet ([`Chats::backfilling`]): the events routed meanwhile go to `early` too.
    early_open: bool,
    /// Live events its fill will not have (at most [`MAX_EARLY_EVENTS`], see
    /// [`Chats::apply_fill`]).
    early: Vec<Event>,
    /// What its fill read from the transcript, while hooks of the same calls may still arrive.
    late: Option<LateHooks>,
}

impl Shard {
    fn new(tick: u64) -> Shard {
        Shard {
            model: new_shard_model(),
            used: tick,
            loading: false,
            early_open: false,
            early: Vec::new(),
            late: None,
        }
    }
}

/// How long after the newest event of a chat's history its hooks can still repeat that history.
const LATE_HOOKS_MS: u64 = 60_000;

/// A live prompt within this many ms of the same prompt in the history is that prompt, once the
/// backfill is over. Shorter than [`transcript::BACKFILL_PROMPT_WINDOW_MS`]: from then on, the
/// same words again ("go on") are more likely sent twice. A subagent announced this soon after its
/// end in the history is that one too, not a new run.
const LATE_REPEAT_MS: u64 = 5_000;

/// Drops the live events that repeat what a chat's backfill read. The transcript is written
/// before a call's hooks run, and those are asynchronous processes: a backfill can be over
/// before the hooks of a call it read arrive, too late for the live events it buffers
/// ([`glassbox_core::transcript::Backfill::dedupe`]) or missed ([`not_in_history`]). Such a call
/// would be listed twice, one of the two running forever.
struct LateHooks {
    known: Known,
    /// Events later than this repeat nothing.
    until_ms: u64,
    /// The time of the dropped call start: the changes its envelope carries go with it.
    dropped_ms: Option<u64>,
}

impl LateHooks {
    /// For a chat filled with `history`; `None` when it is empty.
    fn new(history: &[Event]) -> Option<LateHooks> {
        let newest = history.iter().map(|e| e.ts_ms).max()?;
        // Older ones have had their hooks, and a long history is not held twice.
        let recent = |e: &&Event| e.ts_ms.saturating_add(LATE_HOOKS_MS) >= newest;
        Some(LateHooks {
            known: Known::new(history.iter().filter(recent)),
            until_ms: newest.saturating_add(LATE_HOOKS_MS),
            dropped_ms: None,
        })
    }

    /// Whether the live event `e` repeats the history.
    fn repeats(&mut self, e: &Event) -> bool {
        // A repeated event says nothing about the chat going on.
        self.repeats_call_or_prompt(e) || self.repeats_said(e)
    }

    /// The chat went on with `e`: past the answer the history ends with, unless `e` came before it.
    fn goes_on(&mut self, e: &Event) {
        self.known.answer.take_if(|(_, at)| *at <= e.ts_ms);
    }

    /// Whether the live prompt `e` repeats one of the history, which it uses up: each is repeated
    /// once, and the next one is new.
    fn take_prompt(&mut self, e: &Event) -> bool {
        let at = self.known.prompt_at(e, LATE_REPEAT_MS);
        if let Some(i) = at {
            self.known.prompts.remove(i);
        }
        at.is_some()
    }

    /// Whether `e` repeats what a chat's calls and prompts do not tell: the answer the history
    /// ends with, which `Stop` says again (the same words are a new answer once the chat goes
    /// on), a subagent that was over in it, which the live events announce again before their
    /// first news of it, or a line of a log read twice ([`same_line`]).
    fn repeats_said(&mut self, e: &Event) -> bool {
        if same_line(&self.known.lines, e) {
            return true;
        }
        match &e.kind {
            EventKind::AssistantText {
                message_id: None,
                text,
                ..
            } if e.agent.is_none() => self
                .known
                .answer
                .take()
                .is_some_and(|(a, _)| a == text.trim()),
            EventKind::SubagentStart { agent_id, .. } => self
                .known
                .over
                .get(agent_id)
                .is_some_and(|&end| e.ts_ms <= end.saturating_add(LATE_REPEAT_MS)),
            EventKind::UserPrompt { .. } | EventKind::Resumed | EventKind::TurnEnd { .. } => {
                self.goes_on(e);
                false
            }
            EventKind::ToolStart { .. } if e.agent.is_none() => {
                self.goes_on(e);
                false
            }
            _ => false,
        }
    }

    fn repeats_call_or_prompt(&mut self, e: &Event) -> bool {
        match &e.kind {
            EventKind::ToolStart { .. } => {
                let known = self.known.has(e, LATE_REPEAT_MS);
                self.dropped_ms = known.then_some(e.ts_ms);
                known
            }
            EventKind::ToolEnd { .. } => {
                self.dropped_ms = None;
                self.known.has(e, LATE_REPEAT_MS)
            }
            EventKind::UserPrompt { .. } => {
                self.dropped_ms = None;
                self.take_prompt(e)
            }
            EventKind::Command { id, .. } => self.known.starts.contains(id),
            EventKind::CommandOutput { id, .. } => self.known.ends.contains(id),
            EventKind::FileWrite { .. } | EventKind::FileEdit { .. } => {
                self.dropped_ms == Some(e.ts_ms)
            }
            _ => false,
        }
    }
}

/// When each chat's history was cleared (see [`Chats::clear_history`]): what a backfill reads
/// from before then stays out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClearMarks(HashMap<SessionKey, u64>);

/// An empty model with a shard's limits.
pub fn new_shard_model() -> Model {
    Model::with_limits(SHARD_CAPACITY, SHARD_EVENT_BYTES, SHARD_FILE_BYTES)
}

/// The chats the app shows, their shards, and the main view's chat (see the module docs).
pub struct Chats {
    gate: Arc<Gate>,
    cmd: Option<Sender<IngestCmd>>,
    shards: HashMap<SessionKey, Shard>,
    active: Option<SessionKey>,
    /// The user picked "every chat" (`None`) on purpose: do not pick one for them.
    chose_all: bool,
    focus: Option<SessionKey>,
    closed: VecDeque<SessionKey>,
    /// Shards replaced by a backfill since the last [`Chats::take_replaced`].
    replaced: Vec<SessionKey>,
    /// Shards drawn this frame (pop-outs, the main view): never evicted while in use.
    in_use: HashSet<SessionKey>,
    /// Shards kept whatever the frame (the pop-outs' chats, see [`Chats::keep_shards`]): never
    /// evicted, also while events are drained before the pop-outs say they draw them. At most
    /// [`MAX_KEPT_SHARDS`].
    kept: HashSet<SessionKey>,
    tick: u64,
    watch_path: Option<PathBuf>,
    save_due: Option<Instant>,
    /// The watch list as last handed to a save that has not failed: a list that has not changed
    /// since is not written again.
    saved: Option<WatchList>,
    /// The save running on its own thread (the file is flushed to disk, which can take a while
    /// on a busy or scanned drive; the UI never waits for it while running).
    saving: Option<std::thread::JoinHandle<Result<(), String>>>,
    /// When the first unsaved structural change came (the debounce never waits longer than
    /// [`WATCH_TOUCH_SAVE_AFTER`] after it).
    dirty_since: Option<Instant>,
    /// The gate revision and global model state [`Chats::settle`] last looked at.
    settled: Option<(u64, u64, ChatsSetting)>,
    /// The gate revision and global model state (first and last seq, retired revision)
    /// [`Chats::sync_retired`] last looked at.
    retired_for: Option<(u64, u64, u64, u64)>,
    /// When the chats shown were last cleared: a backfill brings back nothing older.
    cleared: ClearMarks,
    /// Chats whose shard went to make room under [`SHARDS_EVENT_BUDGET`], oldest first (at most
    /// [`MAX_BUDGET_EVICTED`]): their events no longer build a new one (which would push another
    /// out, round and round); [`Chats::ensure_shard`] rebuilds it when a view shows the chat.
    budget_evicted: VecDeque<SessionKey>,
    /// Chats `/clear` moved to a new session while they had a pop-out, oldest first (at most
    /// [`MAX_CLOSED`]): the new session gets one ([`Chats::take_moved`]).
    moved: VecDeque<SessionKey>,
}

impl Chats {
    /// The chats behind `gate`. `cmd` reaches the ingest thread (watch, backfill); `watch_path`
    /// is where the watch list is saved (`None`: never saved).
    pub fn new(
        gate: Arc<Gate>,
        cmd: Option<Sender<IngestCmd>>,
        watch_path: Option<PathBuf>,
    ) -> Self {
        Chats {
            gate,
            cmd,
            shards: HashMap::new(),
            active: None,
            chose_all: false,
            focus: None,
            closed: VecDeque::new(),
            replaced: Vec::new(),
            in_use: HashSet::new(),
            kept: HashSet::new(),
            tick: 0,
            watch_path,
            save_due: None,
            saved: None,
            saving: None,
            dirty_since: None,
            settled: None,
            retired_for: None,
            cleared: ClearMarks::default(),
            budget_evicted: VecDeque::new(),
            moved: VecDeque::new(),
        }
    }

    /// The shared gate.
    pub fn gate(&self) -> &Arc<Gate> {
        &self.gate
    }

    /// The `chats` setting in force.
    pub fn mode(&self) -> ChatsSetting {
        self.gate.lock().mode()
    }

    /// Applies the `chats` setting.
    pub fn set_mode(&mut self, mode: ChatsSetting) {
        if self.gate.lock().set_mode(mode) {
            self.gate.bump();
            self.settled = None;
            if mode == ChatsSetting::TurnedOn {
                // "Every chat" is not a choice there.
                self.chose_all = false;
            }
        }
    }

    /// Starts a frame: shards drawn last frame stay in use until this one ends.
    pub fn begin_frame(&mut self) {
        self.tick = self.tick.wrapping_add(1);
        self.in_use.clear();
        if let Some(a) = self.active.clone() {
            self.in_use.insert(a);
        }
        self.in_use.extend(self.kept.iter().cloned());
    }

    /// The shards to keep from now on, whatever the frame (the pop-outs' chats): they are never
    /// evicted, and one rebuilt anyway is reported by [`Chats::take_replaced`]. At most
    /// [`MAX_KEPT_SHARDS`] are kept (the first ones given), so the main view always has room.
    pub fn keep_shards(&mut self, keys: impl IntoIterator<Item = SessionKey>) {
        self.kept.clear();
        for k in keys.into_iter().take(MAX_KEPT_SHARDS) {
            self.in_use.insert(k.clone());
            self.kept.insert(k);
        }
    }

    /// Notes that a view draws `key`'s shard this frame (it is not evicted meanwhile).
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "for the chat strip, pop-outs and overview (next)")
    )]
    pub fn use_shard(&mut self, key: &SessionKey) {
        if let Some(s) = self.shards.get_mut(key) {
            s.used = self.tick;
        }
        self.in_use.insert(key.clone());
    }

    // ---------------------------------------------------------------------------------------------
    // Events

    /// Routes an event that the global model `global` already took to its chat's shard: the live
    /// shard, or a new one (built from `global`) while fewer than [`MAX_LIVE_SHARDS`] are live or
    /// one has been idle long. A `Reset` clears every shard, as it does the global model.
    pub fn route(&mut self, ev: Event, global: &Model) {
        let picture = matches!(ev.kind, EventKind::Picture { .. });
        self.route_event(ev, global);
        if picture {
            // It may have pushed another chat's out of the global model.
            self.trim_pictures(global);
        }
    }

    fn route_event(&mut self, ev: Event, global: &Model) {
        if matches!(ev.kind, EventKind::Reset) {
            self.clear_history(global, ev.ts_ms);
            self.clear();
            return;
        }
        if ev.origin == Origin::Telemetry && !self.shards.contains_key(&ev.session) {
            // Usage alone does not make a chat.
            return;
        }
        let tick = self.tick;
        if let Some(s) = self.shards.get_mut(&ev.session) {
            s.used = tick;
            // The models hold the pictures (see `kept_pictures`).
            if s.early_open && !matches!(ev.kind, EventKind::Picture { .. }) {
                if s.early.len() >= MAX_EARLY_EVENTS {
                    s.early.remove(0);
                }
                s.early.push(ev.clone());
            }
            if s.late.as_ref().is_some_and(|l| ev.ts_ms > l.until_ms) {
                s.late = None;
            }
            if s.late.as_mut().is_some_and(|l| l.repeats(&ev)) {
                s.model.note_repeated(&ev);
                return;
            }
            let key = ev.session.clone();
            s.model.push(ev);
            self.keep_budget(&key);
            return;
        }
        if self.budget_evicted.contains(&ev.session) {
            // It made way for chats a view draws: it waits until one shows it.
            return;
        }
        if self.shards.len() >= MAX_LIVE_SHARDS && !self.evict_one(Some(SHARD_IDLE_TICKS)) {
            return;
        }
        // Built from the global model, which holds this event already. Its backfill may not: the
        // transcript can be read before the agent writes what its hook said.
        self.create_shard(ev.session.clone(), global);
        if let Some(s) = self.shards.get_mut(&ev.session)
            && s.early_open
            && !matches!(ev.kind, EventKind::Picture { .. })
        {
            s.early.push(ev);
        }
    }

    /// The model of `key`'s chat when it has a live shard.
    pub fn model_for(&self, key: &SessionKey) -> Option<&Model> {
        self.shards.get(key).map(|s| &s.model)
    }

    /// The model the main view shows: the active chat's shard, else `global` (every chat).
    pub fn main_model<'a>(&'a self, global: &'a Model) -> &'a Model {
        self.active
            .as_ref()
            .and_then(|k| self.model_for(k))
            .unwrap_or(global)
    }

    /// Number of live shards.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "for the chat strip, pop-outs and overview (next)")
    )]
    pub fn live_shards(&self) -> usize {
        self.shards.len()
    }

    /// Approximate bytes the live shards hold: their event logs and the transcript and terminal
    /// text derived from them (file contents are bounded apart).
    pub fn shard_bytes(&self) -> usize {
        self.shards
            .values()
            .map(|s| s.model.retained_bytes() + s.model.derived_text_bytes())
            .sum()
    }

    /// The pictures that only chats still hold, oldest first (at most [`SHARD_PICTURES_BUDGET`]).
    pub fn own_pictures(&self, global: &Model) -> Vec<Arc<glassbox_core::pictures::Image>> {
        let mut own: Vec<_> = self
            .shards
            .values()
            .flat_map(|s| s.model.pictures())
            .filter(|p| !global.pictures().iter().any(|g| g.image == p.image))
            .map(|p| (p.ts_ms, Arc::clone(&p.image)))
            .collect();
        own.sort_by_key(|(at, _)| *at);
        own.into_iter().map(|(_, i)| i).collect()
    }

    /// Makes sure `key` has a live shard (evicting the least recently used one not in use if
    /// needed): built at once from `global`, then replaced by a backfill from the chat's
    /// transcript when it has one. Returns false when no room could be made.
    pub fn ensure_shard(&mut self, key: &SessionKey, global: &Model) -> bool {
        if let Some(s) = self.shards.get_mut(key) {
            s.used = self.tick;
            return true;
        }
        self.budget_evicted.retain(|k| k != key);
        if self.shards.len() >= MAX_LIVE_SHARDS && !self.evict_one(None) {
            return false;
        }
        self.create_shard(key.clone(), global);
        true
    }

    fn create_shard(&mut self, key: SessionKey, global: &Model) {
        let mut shard = Shard::new(self.tick);
        // Numbered after the global model, which a view may have drawn meanwhile: nothing it
        // caches by those numbers is taken for this history.
        shard.model.continue_after(global.last_seq());
        // First its folder, which relative paths in the events are resolved against, then again
        // for what the events say of its agent. Its `SessionStart` may be gone (cleared, or
        // evicted from the log).
        shard.model.adopt_agent(global, &key);
        for e in global.events().iter().filter(|e| e.session == key) {
            shard.model.push(e.clone());
        }
        shard.model.adopt_agent(global, &key);
        if let Some(t) = global.sessions().get(&key).and_then(|s| s.title.as_deref()) {
            shard.model.set_session_title(&key, Some(t));
        }
        if let Some(path) = self.transcript_of(&key, global) {
            shard.loading = self.send(IngestCmd::Backfill {
                session: key.0.clone(),
                transcript_path: path,
            });
            // Until the ingest thread takes the request, live events miss the fill.
            shard.early_open = shard.loading;
        }
        if self.kept.contains(&key) && !self.replaced.contains(&key) {
            // A kept shard that had to be rebuilt: the view drawing it starts over on it.
            self.replaced.push(key.clone());
        }
        self.shards.insert(key.clone(), shard);
        self.keep_budget(&key);
    }

    /// Drops the least recently used shards no view draws (never `spare`'s) while all live
    /// shards hold more than [`SHARDS_EVENT_BUDGET`] of event log together.
    fn keep_budget(&mut self, spare: &SessionKey) {
        while self.shard_bytes() > SHARDS_EVENT_BUDGET {
            let victim = self
                .shards
                .iter()
                .filter(|(k, _)| {
                    *k != spare && !self.in_use.contains(*k) && self.active.as_ref() != Some(*k)
                })
                .min_by_key(|(k, s)| (s.used, (*k).clone()))
                .map(|(k, _)| k.clone());
            match victim {
                Some(k) => {
                    self.shards.remove(&k);
                    self.budget_evicted.retain(|e| *e != k);
                    if self.budget_evicted.len() >= MAX_BUDGET_EVICTED {
                        self.budget_evicted.pop_front();
                    }
                    self.budget_evicted.push_back(k);
                }
                None => return,
            }
        }
    }

    /// Keeps the pictures only shards hold within [`SHARD_PICTURES_BUDGET`].
    fn trim_pictures(&mut self, global: &Model) {
        let mut own: Vec<(u64, usize, u64, SessionKey)> = Vec::new();
        for (k, s) in &mut self.shards {
            let mut shared = Vec::new();
            for p in s.model.pictures() {
                match global.pictures().iter().find(|g| g.image == p.image) {
                    // The same bytes twice (the relay's and the hook's): one is enough.
                    Some(g) if !Arc::ptr_eq(&g.image, &p.image) => {
                        shared.push((p.seq, Arc::clone(&g.image)));
                    }
                    Some(_) => {}
                    None => own.push((p.ts_ms, p.image.bytes().len(), p.seq, k.clone())),
                }
            }
            for (seq, image) in shared {
                s.model.share_picture(seq, &image);
            }
        }
        own.sort_unstable();
        let mut bytes: usize = own.iter().map(|o| o.1).sum();
        for (_, size, seq, key) in own {
            if bytes <= SHARD_PICTURES_BUDGET {
                return;
            }
            if let Some(s) = self.shards.get_mut(&key) {
                s.model.drop_picture(seq);
                bytes -= size;
            }
        }
    }

    /// The ingest thread started buffering the live events of `key` for the backfill the UI asked
    /// for ([`crate::ingest::UiMsg::Backfilling`]): the live events routed to its shard before
    /// this are kept for [`Chats::apply_fill`] (`fresh`), or are in the fill already (a backfill
    /// that was running).
    pub fn backfilling(&mut self, key: &SessionKey, fresh: bool) {
        if let Some(s) = self.shards.get_mut(key) {
            s.early_open = false;
            if !fresh {
                s.early.clear();
            }
        }
    }

    /// Drops the least recently used shard that is not in use (and, with `idle`, not used for
    /// that many ticks). True when one was dropped.
    fn evict_one(&mut self, idle: Option<u64>) -> bool {
        let tick = self.tick;
        let victim = self
            .shards
            .iter()
            .filter(|(k, _)| !self.in_use.contains(*k) && self.active.as_ref() != Some(*k))
            .filter(|(_, s)| idle.is_none_or(|t| tick.saturating_sub(s.used) >= t))
            .min_by_key(|(k, s)| (s.used, (*k).clone()))
            .map(|(k, _)| k.clone());
        match victim {
            Some(k) => {
                self.shards.remove(&k);
                true
            }
            None => false,
        }
    }

    /// The transcript a Claude Code chat's history can be read from.
    fn transcript_of(&self, key: &SessionKey, global: &Model) -> Option<String> {
        let g = self.gate.lock();
        let from_list = g
            .watched()
            .get(key.as_str())
            .and_then(|e| e.transcript_path.clone());
        drop(g);
        from_list
            .or_else(|| {
                global
                    .sessions()
                    .get(key)
                    .and_then(|s| s.transcript_path.clone())
            })
            .filter(|p| !p.is_empty())
    }

    fn send(&self, cmd: IngestCmd) -> bool {
        self.cmd.as_ref().is_some_and(|tx| tx.try_send(cmd).is_ok())
    }

    /// Takes a backfill's result: the chat's shard becomes the backfilled history, then the live
    /// events routed before the backfill started buffering them (those it did not read from the
    /// transcript), then the live events it buffered (when the chat still has a shard, or is the
    /// active one). Nothing from before the chat's last clear comes back
    /// ([`Chats::clear_history`]). The title goes to the global model too. A failed backfill
    /// only ends the loading.
    pub fn apply_fill(&mut self, fill: ShardFill, global: &mut Model) {
        let ShardFill {
            session,
            mut events,
            mut live_at,
            title,
            ok,
            ..
        } = fill;
        if let Some(t) = title.as_deref() {
            global.set_session_title(&session, Some(t));
        }
        let wanted = self.shards.contains_key(&session) || self.active.as_ref() == Some(&session);
        if !ok || !wanted {
            if let Some(s) = self.shards.get_mut(&session) {
                s.loading = false;
                s.early_open = false;
                s.early = Vec::new();
            }
            return;
        }
        live_at = live_at.min(events.len());
        let cleared = self.cleared.0.get(&session).copied();
        if let Some(at) = cleared {
            // First, so that a live event is not taken for one that was cut.
            live_at = events[..live_at].iter().filter(|e| e.ts_ms > at).count();
            events.retain(|e| e.ts_ms > at);
        }
        let mut late = LateHooks::new(&events[..live_at]);
        let old = self.shards.remove(&session);
        if old.is_none() && self.shards.len() >= MAX_LIVE_SHARDS && !self.evict_one(None) {
            return;
        }
        if let Some(early) = old.as_ref().map(|s| &s.early).filter(|e| !e.is_empty()) {
            let mut missing = not_in_history(&events[..live_at], early);
            missing.retain(|e| cleared.is_none_or(|at| e.ts_ms > at));
            events.splice(live_at..live_at, missing);
        }
        if let Some(late) = late.as_mut() {
            // The global model took every live prompt so far: those are repeated already.
            for e in global.events().iter().filter(|e| e.session == session) {
                late.take_prompt(e);
            }
            // The live events that came meanwhile, whose calls and prompts are checked already.
            let mut i = 0;
            events.retain(|e| {
                i += 1;
                i <= live_at || !late.repeats_said(e)
            });
        }
        let shots = kept_pictures(&session, old.as_ref().map(|s| &s.model), global);
        put_pictures(&mut events, shots, cleared);
        let mut model = new_shard_model();
        // A view that drew the old shard (or the global model) sees the numbers go on, so
        // nothing it caches by them is taken for the new history.
        let floor = old.as_ref().map_or(0, |s| s.model.last_seq());
        model.continue_after(floor.max(global.last_seq()));
        // Its folder first, as in `create_shard`.
        model.adopt_agent(global, &session);
        for e in events {
            model.push(e);
        }
        // The live events said the chat's agent and backend; its history may not.
        model.adopt_agent(global, &session);
        if let Some(t) = title.as_deref() {
            model.set_session_title(&session, Some(t));
        }
        let tick = self.tick;
        self.shards.insert(
            session.clone(),
            Shard {
                model,
                late,
                ..Shard::new(tick)
            },
        );
        self.keep_budget(&session);
        self.trim_pictures(global);
        if !self.replaced.contains(&session) {
            self.replaced.push(session);
        }
    }

    /// Shards replaced by a backfill since last asked: a view showing one starts over on it
    /// (its sequence numbers start again).
    pub fn take_replaced(&mut self) -> Vec<SessionKey> {
        std::mem::take(&mut self.replaced)
    }

    /// Drops every shard (the models were cleared).
    pub fn clear(&mut self) {
        self.shards.clear();
    }

    /// Notes that what the chats shown did until `now_ms` was cleared (the Clear button, a
    /// control `reset`): a backfill (of a chat watched, shown again, or rebuilt) brings back
    /// nothing older for them. Chats that were not shown are not cut. Call it before the models
    /// are cleared; returns the marks before, for an undo ([`Chats::restore_history`]).
    pub fn clear_history(&mut self, global: &Model, now_ms: u64) -> ClearMarks {
        let before = self.cleared.clone();
        let mut keys: Vec<SessionKey> = self.shards.keys().cloned().collect();
        {
            let g = self.gate.lock();
            keys.extend(
                g.watched()
                    .entries()
                    .iter()
                    .map(|e| SessionKey::new(e.session.clone())),
            );
        }
        // Only agent chats whose agent keeps a log have a history to read again.
        keys.extend(
            global
                .sessions()
                .values()
                .filter(|s| s.hook_agent().is_some_and(Provider::has_history_log))
                .map(|s| s.key.clone()),
        );
        for k in keys {
            if self.cleared.0.len() >= MAX_CLEARED && !self.cleared.0.contains_key(&k) {
                break;
            }
            self.cleared.0.insert(k, now_ms);
        }
        before
    }

    /// Takes back a clear: histories come back as they were before it ([`Chats::clear_history`]
    /// returned `marks`).
    pub fn restore_history(&mut self, marks: ClearMarks) {
        self.cleared = marks;
    }

    // ---------------------------------------------------------------------------------------------
    // Turning chats on and off

    /// A chat was turned on (`/glassbox on`, `glassbox chat on`, a "Show" button): it becomes the
    /// main view's chat, with a shard, and (`focus`) the window is asked to come forward.
    /// `loading`: the ingest thread already reads its history. `auto` (auto-watch, nobody asked
    /// to look at it): it only gets a shard and a chip; the main view keeps its chat (or
    /// "every chat"), and [`Chats::settle`] picks it only when there is none.
    pub fn turned_on(
        &mut self,
        key: SessionKey,
        focus: bool,
        loading: bool,
        auto: bool,
        global: &Model,
    ) {
        self.gate.bump();
        if !auto {
            self.active = Some(key.clone());
            self.chose_all = false;
        }
        self.start_shard(&key, loading, global);
        if focus {
            self.focus = Some(key);
        }
    }

    /// `/clear` took a watched chat to a new session ([`crate::ingest::ChatMsg::Moved`]): `from`
    /// is turned off and `to` takes its place, as the main view's chat if `from` was, and in a
    /// window of its own if `from` had one ([`Chats::take_moved`]).
    pub fn moved(
        &mut self,
        from: &SessionKey,
        to: SessionKey,
        loading: bool,
        global: &Model,
        now_ms: u64,
    ) {
        let follow = self.active.as_ref() == Some(from);
        let popped = self.kept.contains(from);
        if follow {
            // Not another chat in between.
            self.active = Some(to.clone());
        }
        self.turned_off(from, global, now_ms);
        if follow || popped {
            self.start_shard(&to, loading, global);
        }
        if popped {
            self.moved.retain(|k| *k != to);
            self.moved.push_back(to);
            while self.moved.len() > MAX_CLOSED {
                self.moved.pop_front();
            }
        }
    }

    /// Chats that `/clear` moved from a chat with a pop-out since last asked: each gets one.
    pub fn take_moved(&mut self) -> Vec<SessionKey> {
        self.moved.drain(..).collect()
    }

    /// Gives a chat just turned on its shard. `loading`: the ingest thread already reads its
    /// history (no second backfill).
    fn start_shard(&mut self, key: &SessionKey, loading: bool, global: &Model) {
        self.budget_evicted.retain(|k| k != key);
        let key = key.clone();
        if loading && !self.shards.contains_key(&key) {
            // The backfill on its way replaces it: no second one.
            if self.shards.len() < MAX_LIVE_SHARDS || self.evict_one(None) {
                let mut shard = Shard::new(self.tick);
                shard.model.adopt_agent(global, &key);
                for e in global.events().iter().filter(|e| e.session == key) {
                    shard.model.push(e.clone());
                }
                shard.loading = true;
                self.shards.insert(key.clone(), shard);
            }
        } else {
            self.ensure_shard(&key, global);
            if loading && let Some(s) = self.shards.get_mut(&key) {
                s.loading = true;
            }
        }
    }

    /// A chat was turned off: it leaves the list, its shard goes, a pop-out of it closes
    /// ([`Chats::take_closed`]). The main view moves to the next chat (or every chat).
    pub fn turned_off(&mut self, key: &SessionKey, global: &Model, now_ms: u64) {
        self.gate.bump();
        self.shards.remove(key);
        self.closed.retain(|k| k != key);
        self.closed.push_back(key.clone());
        while self.closed.len() > MAX_CLOSED {
            self.closed.pop_front();
        }
        if self.focus.as_ref() == Some(key) {
            self.focus = None;
        }
        if self.active.as_ref() == Some(key) {
            self.active = None;
            self.settled = None;
            self.settle(global, now_ms);
        }
    }

    /// Turns `key` on from inside the app (its window is already in front).
    pub fn watch(&self, key: &SessionKey) -> bool {
        self.send(IngestCmd::Watch {
            session: key.0.clone(),
            on: true,
            focus: false,
        })
    }

    /// Turns on a Codex chat found on disk, from inside the app (as `$glassbox on` does).
    pub fn watch_codex(&self, chat: &glassbox_core::codex::DiskChat) -> bool {
        self.send(IngestCmd::WatchCodex {
            session: chat.session_id.clone(),
            transcript_path: chat.path.to_string_lossy().into_owned(),
            cwd: chat.cwd.clone(),
            backend: chat.backend.clone(),
        })
    }

    /// Turns `key` off from inside the app.
    pub fn unwatch(&self, key: &SessionKey) -> bool {
        self.send(IngestCmd::Watch {
            session: key.0.clone(),
            on: false,
            focus: false,
        })
    }

    /// The chat the window was asked to bring forward (taken once).
    pub fn take_focus(&mut self) -> Option<SessionKey> {
        self.focus.take()
    }

    /// Chats turned off since last asked, oldest first: their pop-outs close.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "for the chat strip, pop-outs and overview (next)")
    )]
    pub fn take_closed(&mut self) -> Vec<SessionKey> {
        self.closed.drain(..).collect()
    }

    // ---------------------------------------------------------------------------------------------
    // The main view's chat

    /// The chat the main view shows (`None`: every chat at once).
    pub fn active(&self) -> Option<&SessionKey> {
        self.active.as_ref()
    }

    /// Picks the main view's chat (`None`: every chat at once, from the global model).
    pub fn set_active(&mut self, key: Option<SessionKey>, global: &Model) {
        if key == self.active {
            return;
        }
        self.chose_all = key.is_none();
        if let Some(k) = &key {
            self.ensure_shard(k, global);
        }
        self.active = key;
    }

    /// Keeps the main view's chat valid: a chat that is no longer listed is let go, and under
    /// [`ChatsSetting::TurnedOn`] (or when none was picked on purpose) the most recently active
    /// chat is picked once when none is. Cheap when nothing changed.
    pub fn settle(&mut self, global: &Model, now_ms: u64) {
        let mode = self.mode();
        let key = (self.gate.revision(), global.last_seq(), mode);
        if self.settled == Some(key) {
            return;
        }
        self.settled = Some(key);
        let rows = self.list(global, now_ms);
        if let Some(a) = &self.active
            && !rows.iter().any(|r| &r.key == a)
        {
            self.active = None;
        }
        if self.active.is_none()
            && mode == ChatsSetting::TurnedOn
            && !self.chose_all
            && let Some(first) = rows.first()
        {
            let k = first.key.clone();
            self.ensure_shard(&k, global);
            self.active = Some(k);
        }
        let listed: HashSet<&SessionKey> = rows.iter().map(|r| &r.key).collect();
        // A chat with a window of its own that the gate no longer lists (the setting changed to
        // chats turned on only) closes its window, as one turned off does: its events no longer
        // arrive. One merely missing from the global model (a clear) keeps it.
        let gone: Vec<SessionKey> = {
            let off = self.gate.providers_off();
            let g = self.gate.lock();
            self.kept
                .iter()
                .filter(|k| !listed.contains(k))
                .filter(|k| {
                    global
                        .sessions()
                        .get(*k)
                        .is_some_and(|s| !listed_session(&g, mode, off, s))
                })
                .cloned()
                .collect()
        };
        for k in gone {
            self.kept.remove(&k);
            self.shards.remove(&k);
            self.closed.retain(|c| *c != k);
            self.closed.push_back(k);
            while self.closed.len() > MAX_CLOSED {
                self.closed.pop_front();
            }
        }
        // The shards of chats no longer listed go, but never one a window still shows (it would
        // be rebuilt, transcript and all, on the next frame).
        if self.shards.len() > rows.len() {
            let kept = &self.kept;
            self.shards
                .retain(|k, _| listed.contains(k) || kept.contains(k));
        }
    }

    /// The chats shown, most recently active first: the watched chats (also those silent this
    /// run) and every chat with events in `global` that is shown without the list.
    pub fn list(&self, global: &Model, now_ms: u64) -> Vec<ChatRow> {
        let off = self.gate.providers_off();
        let g = self.gate.lock();
        let mode = g.mode();
        let mut rows: Vec<ChatRow> = Vec::new();
        for s in global.sessions().values() {
            if listed_session(&g, mode, off, s) {
                rows.push(self.row(&s.key, global, &g, now_ms));
            }
        }
        for e in g.watched().entries() {
            let key = SessionKey::new(e.session.clone());
            if global.sessions().contains_key(&key)
                || g.is_hidden(&e.session)
                || provider_off(off, e.provider)
            {
                continue;
            }
            rows.push(self.row(&key, global, &g, now_ms));
        }
        drop(g);
        rows.sort_by(|a, b| b.last_ms.cmp(&a.last_ms).then_with(|| a.key.cmp(&b.key)));
        rows
    }

    fn row(&self, key: &SessionKey, global: &Model, g: &GateState, now_ms: u64) -> ChatRow {
        let shard = self.shards.get(key);
        let entry = g.watched().get(key.as_str());
        // The shard knows the backfilled history; the global model every live event.
        let model = shard
            .map(|s| &s.model)
            .filter(|m| m.sessions().contains_key(key))
            .unwrap_or(global);
        let session = model
            .sessions()
            .get(key)
            .or_else(|| global.sessions().get(key));
        let cwd = session
            .and_then(|s| s.cwd.clone())
            .or_else(|| entry.and_then(|e| e.cwd.clone()));
        let explicit = entry
            .and_then(|e| e.title.clone())
            .or_else(|| session.and_then(|s| s.title.clone()));
        let first_prompt = model
            .turns()
            .iter()
            .filter(|t| &t.session == key && !t.implicit && !t.prompt.is_empty())
            .find(|t| glassbox_core::chat_cmd::parse(&t.prompt).is_none())
            .map(|t| t.prompt.clone());
        // The user's nickname for it goes everywhere its title would.
        let title = entry
            .and_then(|e| e.nickname.clone())
            .or_else(|| {
                watch::chat_title(explicit.as_deref(), first_prompt.as_deref(), cwd.as_deref())
            })
            .or_else(|| session.map(|s| s.label.clone()).filter(|l| !l.is_empty()))
            .unwrap_or_else(|| key.as_str().to_string());
        let (state, since, needs_you) = if model.sessions().contains_key(key) {
            let v = model.run_state(key, now_ms);
            (v.kind, v.since_ms, v.kind == RunKind::NeedsYou)
        } else {
            (RunKind::Idle, 0, false)
        };
        let last_ms = session
            .map(|s| s.last_ms)
            .unwrap_or(0)
            .max(entry.map_or(0, |e| e.last_seen_ms));
        let provider = session
            .and_then(|s| s.provider)
            .or(entry.map(|e| e.provider));
        let backend = session
            .and_then(|s| s.backend.clone())
            .or_else(|| entry.and_then(|e| e.backend.clone()));
        ChatRow {
            key: key.clone(),
            title,
            project: cwd.as_deref().and_then(folder_name),
            origin: session.map(|s| s.origin),
            state,
            state_since_ms: since,
            needs_you,
            last_ms,
            live_shard: shard.is_some(),
            loading: shard.is_some_and(|s| s.loading),
            watched: entry.is_some(),
            provider,
            backend,
            pinned: entry.is_some_and(|e| e.pinned),
            turned_on_ms: entry.map_or(0, |e| e.since_ms),
        }
    }

    /// What "Jump to chat" needs of `key`'s chat: its agent and folder (from its events, else
    /// the watch list) and where its hook ran.
    pub fn jump_target(&self, key: &SessionKey, global: &Model) -> JumpTarget {
        let g = self.gate.lock();
        let entry = g.watched().get(key.as_str());
        let session = self
            .shards
            .get(key)
            .and_then(|s| s.model.sessions().get(key))
            .or_else(|| global.sessions().get(key));
        JumpTarget {
            provider: session
                .and_then(|s| s.provider)
                .or(entry.map(|e| e.provider)),
            cwd: session
                .and_then(|s| s.cwd.clone())
                .or_else(|| entry.and_then(|e| e.cwd.clone())),
            origin: g.origin(key.as_str()).cloned(),
            desktop: session.is_some_and(|s| matches!(s.origin, Origin::McpClient | Origin::Proxy)),
        }
    }

    /// The name a system notification gives `key`'s chat: its nickname, else its agent and
    /// folder ("Codex in api"), else its agent. Never its title, which may be the user's first
    /// prompt: the OS keeps notifications in a history (its Notification Center).
    pub fn notice_name(&self, key: &SessionKey, global: &Model) -> String {
        let g = self.gate.lock();
        let entry = g.watched().get(key.as_str());
        if let Some(nick) = entry.and_then(|e| e.nickname.clone()) {
            return nick;
        }
        let session = self
            .shards
            .get(key)
            .and_then(|s| s.model.sessions().get(key))
            .or_else(|| global.sessions().get(key));
        let agent = session
            .and_then(|s| s.provider)
            .or(entry.map(|e| e.provider))
            .map(Provider::name)
            .or_else(|| session.map(|s| s.label.as_str()).filter(|l| !l.is_empty()))
            .unwrap_or("A chat");
        let folder = session
            .and_then(|s| s.cwd.as_deref())
            .or_else(|| entry.and_then(|e| e.cwd.as_deref()))
            .and_then(folder_name);
        match folder {
            Some(f) => format!("{agent} in {f}"),
            None => agent.to_string(),
        }
    }

    /// Pins or unpins a watched chat (its chip comes first); saved with the watch list. Returns
    /// whether it changed.
    pub fn set_pinned(&self, key: &SessionKey, pinned: bool) -> bool {
        self.edit_watched(|w| w.set_pinned(key.as_str(), pinned))
    }

    /// Names a watched chat (an empty name clears it, see [`watch::clean_nickname`]); saved with
    /// the watch list. Returns whether it changed.
    pub fn set_nickname(&self, key: &SessionKey, name: &str) -> bool {
        self.edit_watched(|w| w.set_nickname(key.as_str(), name))
    }

    /// Changes the watch list from the UI: a change is saved (debounced) and relisted.
    fn edit_watched(&self, edit: impl FnOnce(&mut watch::WatchList) -> bool) -> bool {
        let changed = {
            let mut g = self.gate.lock();
            let changed = edit(g.watched_mut());
            if changed {
                g.mark_watch_dirty();
            }
            changed
        };
        if changed {
            self.gate.bump();
        }
        changed
    }

    /// The sessions of `global` that [`Chats::list`] lists: the window title, the taskbar icon,
    /// the attention ladder and an "every chat" view's glance only count these, so a chat turned
    /// off (its events stay in the global model until a clear) neither shows nor alerts.
    pub fn shown_keys(&self, global: &Model) -> HashSet<SessionKey> {
        let off = self.gate.providers_off();
        let g = self.gate.lock();
        let mode = g.mode();
        global
            .sessions()
            .values()
            .filter(|s| listed_session(&g, mode, off, s))
            .map(|s| s.key.clone())
            .collect()
    }

    /// Retires from `global`'s aggregates ([`Model::retire_session`]) the sessions no longer
    /// shown and restores those shown again, so a chat turned off (or no longer listed since the
    /// setting changed) leaves the status bar, the header's cost and stats and the loop alerts at
    /// once, and comes back when it is turned on. A usage-only (telemetry) session goes only with
    /// its chat. Cheap when nothing changed; returns whether any session was retired or restored.
    pub fn sync_retired(&mut self, global: &mut Model) -> bool {
        let key = (
            self.gate.revision(),
            global.first_seq(),
            global.last_seq(),
            global.retired_rev(),
        );
        if self.retired_for == Some(key) {
            return false;
        }
        let changes: Vec<(SessionKey, bool)> = {
            let off = self.gate.providers_off();
            let g = self.gate.lock();
            let mode = g.mode();
            global
                .sessions()
                .values()
                .map(|s| (s, retired_session(&g, mode, off, s)))
                .filter(|(s, retire)| global.is_retired(&s.key) != *retire)
                .map(|(s, retire)| (s.key.clone(), retire))
                .collect()
        };
        for (k, retire) in &changes {
            if *retire {
                global.retire_session(k);
            } else {
                global.restore_session(k);
            }
        }
        self.retired_for = Some((key.0, key.1, key.2, global.retired_rev()));
        !changes.is_empty()
    }

    /// The Claude Code chats seen but not on the watch list, most recently active first (the
    /// empty state and the strip's "+" menu offer to show them).
    pub fn seen(&self) -> Vec<SeenChat> {
        self.gate.lock().seen().recent().cloned().collect()
    }

    // ---------------------------------------------------------------------------------------------
    // Persistence

    /// Saves the watch list when due: [`WATCH_SAVE_DEBOUNCE`] after the last change to it (at
    /// most [`WATCH_TOUCH_SAVE_AFTER`] after the first unsaved one), or
    /// [`WATCH_TOUCH_SAVE_AFTER`] after mere activity. A list equal to the one last saved is not
    /// written again, and the write runs on its own thread: the UI thread never waits for the
    /// disk. Returns when to look again, and the error of a save that finished, if any.
    pub fn persist(&mut self, now: Instant) -> (Option<Instant>, Option<String>) {
        let (structural, touched) = self.gate.lock().take_dirty();
        if self.watch_path.is_none() {
            return (None, None);
        }
        let error = self.take_finished_save();
        if structural {
            let first = *self.dirty_since.get_or_insert(now);
            let due = (now + WATCH_SAVE_DEBOUNCE).min(first + WATCH_TOUCH_SAVE_AFTER);
            self.save_due = Some(due);
        } else if touched && self.save_due.is_none() {
            self.save_due = Some(now + WATCH_TOUCH_SAVE_AFTER);
        }
        // One save at a time, so they land in order: a due one waits for the running one.
        if self.saving.is_none()
            && let Some(due) = self.save_due
            && now >= due
        {
            self.start_save();
        }
        let look = match (self.save_due, self.saving.is_some()) {
            (due, false) => due,
            (Some(due), true) => Some(due.min(now + WATCH_SAVE_POLL)),
            (None, true) => Some(now + WATCH_SAVE_POLL),
        };
        (look, error)
    }

    /// The outcome of the save running on its thread, once it is done (`None` meanwhile, or
    /// when none runs). A failed save is retried at the next change.
    fn take_finished_save(&mut self) -> Option<String> {
        if !self.saving.as_ref()?.is_finished() {
            return None;
        }
        self.join_save()
    }

    /// Waits for the save running on its thread; its error, if it failed.
    fn join_save(&mut self) -> Option<String> {
        let done =
            self.saving.take()?.join().unwrap_or_else(|_| {
                Err("cannot save the watched chats: the save stopped".to_string())
            });
        let error = done.err();
        if error.is_some() {
            self.saved = None;
        }
        error
    }

    /// Starts writing the watch list on its own thread, unless it is the one last saved.
    fn start_save(&mut self) {
        self.save_due = None;
        self.dirty_since = None;
        let Some(path) = self.watch_path.clone() else {
            return;
        };
        let list = self.gate.lock().watched().clone();
        if self.saved.as_ref() == Some(&list) {
            return;
        }
        self.saved = Some(list.clone());
        let write = move || {
            list.save(&path)
                .map_err(|e| format!("cannot save the watched chats: {e}"))
        };
        match std::thread::Builder::new()
            .name("glassbox-watch-save".into())
            .spawn(write)
        {
            Ok(handle) => self.saving = Some(handle),
            Err(e) => {
                log::warn!("cannot start the watch list save: {e}");
                self.saved = None;
                self.save_due = Some(Instant::now() + WATCH_SAVE_DEBOUNCE);
            }
        }
    }

    /// Saves the watch list now, on this thread (on exit): after the save that may be running,
    /// and only when the list changed since the last one.
    pub fn save_now(&mut self) -> Result<(), String> {
        let running = self.join_save();
        self.save_due = None;
        self.dirty_since = None;
        let Some(path) = self.watch_path.clone() else {
            return running.map_or(Ok(()), Err);
        };
        let list = self.gate.lock().watched().clone();
        if self.saved.as_ref() == Some(&list) {
            return running.map_or(Ok(()), Err);
        }
        list.save(&path)
            .map_err(|e| format!("cannot save the watched chats: {e}"))?;
        self.saved = Some(list);
        Ok(())
    }

    /// A save is waiting or running (on exit it is done, or waited for, at once).
    pub fn save_pending(&self) -> bool {
        self.save_due.is_some() || self.saving.is_some()
    }
}

/// Whether `provider` is among the agents turned off (`off`: [`Gate::providers_off`]).
fn provider_off(off: u8, provider: Provider) -> bool {
    off & provider_bit(provider) != 0
}

/// Whether the session `s` of the global model is listed: never a hidden chat, a usage
/// pseudo-session nor a chat of an agent turned off (`off`: [`Gate::providers_off`], whose
/// events no longer arrive); Claude Code chats once turned on (replays are noted as auto, and
/// under [`ChatsSetting::Every`] all are); demos, MCP clients and proxies always.
fn listed_session(g: &GateState, mode: ChatsSetting, off: u8, s: &Session) -> bool {
    let k = s.key.as_str();
    if g.is_hidden(k)
        || s.origin == Origin::Telemetry
        || s.hook_agent().is_some_and(|p| provider_off(off, p))
    {
        return false;
    }
    s.hook_agent().is_none()
        || g.watched().contains(k)
        || g.is_auto(k)
        || mode == ChatsSetting::Every
}

/// Whether `s` is left out of the global model's aggregates ([`Chats::sync_retired`]): a chat
/// not listed; a usage-only (telemetry) session, which is never listed, only when the gate drops
/// its chat's usage too (hidden, or turned off: see [`GateState::shows_event`]) or Claude Code,
/// whose telemetry it is, is turned off under `[providers]`.
fn retired_session(g: &GateState, mode: ChatsSetting, off: u8, s: &Session) -> bool {
    let k = s.key.as_str();
    if s.origin == Origin::Telemetry {
        return g.is_hidden(k)
            || provider_off(off, Provider::ClaudeCode)
            || (mode == ChatsSetting::TurnedOn
                && !g.watched().contains(k)
                && g.seen().get(k).is_some());
    }
    !listed_session(g, mode, off, s)
}

/// The pictures of `session` that the live models hold, oldest first, as the events that brought
/// them: a chat's history read again has none of those that were read from a file.
fn kept_pictures(session: &SessionKey, old: Option<&Model>, global: &Model) -> Vec<Event> {
    let mut out: Vec<Event> = Vec::new();
    let mut taken: Vec<Arc<glassbox_core::pictures::Image>> = Vec::new();
    for p in old
        .into_iter()
        .chain([global])
        .flat_map(|m| m.pictures())
        .filter(|p| p.session == *session)
    {
        if taken.iter().any(|i| Arc::ptr_eq(i, &p.image)) {
            continue;
        }
        taken.push(Arc::clone(&p.image));
        out.push(Event::new(
            p.ts_ms,
            p.origin,
            p.session.clone(),
            EventKind::Picture {
                id: p.call.clone(),
                file: p.file.clone(),
                image: glassbox_core::pictures::ImageRef::Held(Arc::clone(&p.image)),
            },
        ));
    }
    out.sort_by_key(|e| e.ts_ms);
    out
}

/// Puts `shots` into a chat's history `events`, each before the end of its call (else by its
/// time), but for those from before the chat was cleared.
fn put_pictures(events: &mut Vec<Event>, shots: Vec<Event>, cleared: Option<u64>) {
    for shot in shots {
        if cleared.is_some_and(|at| shot.ts_ms <= at) {
            continue;
        }
        let EventKind::Picture {
            id: call, image, ..
        } = &shot.kind
        else {
            continue;
        };
        let image = image.get();
        let there = events.iter().any(|e| {
            matches!(&e.kind, EventKind::Picture { id, image: i, .. } if id == call && i.get() == image)
        });
        if there {
            continue;
        }
        let at = events
            .iter()
            .position(|e| matches!(&e.kind, EventKind::ToolEnd { id, .. } if id == call))
            .or_else(|| events.iter().position(|e| e.ts_ms > shot.ts_ms))
            .unwrap_or(events.len());
        events.insert(at, shot);
    }
}

/// The events of `early` (live events a backfill did not buffer) that `history` (what it read
/// from the transcript) does not have: tool calls by id, prompts by text within
/// [`transcript::BACKFILL_PROMPT_WINDOW_MS`], as [`glassbox_core::transcript::Backfill::dedupe`]
/// does for the live events it buffered, other lines of a log by [`same_line`]. An envelope's events share their time: one of them
/// found drops them all (a tool's end takes its file write or command output along).
fn not_in_history(history: &[Event], early: &[Event]) -> Vec<Event> {
    let known = Known::new(history.iter());
    early
        .chunk_by(|a, b| a.ts_ms == b.ts_ms)
        .filter(|envelope| {
            !envelope
                .iter()
                .any(|e| known.has(e, transcript::BACKFILL_PROMPT_WINDOW_MS))
        })
        .flatten()
        .filter(|e| !same_line(&known.lines, e))
        .cloned()
        .collect()
}

/// Whether `lines` has the very line `e` was read from: some agents' live events come from the log
/// their history does, with the line's own time. (A hook's text has the hook's time.)
fn same_line(lines: &[Event], e: &Event) -> bool {
    let same = |h: &Event| match (&h.kind, &e.kind) {
        // Each reader numbers the messages itself.
        (EventKind::AssistantText { text: a, .. }, EventKind::AssistantText { text: b, .. }) => {
            a == b
        }
        (EventKind::Usage { .. }, EventKind::Usage { .. }) => h.kind == e.kind,
        _ => false,
    };
    lines
        .iter()
        .any(|h| h.ts_ms == e.ts_ms && h.agent == e.agent && same(h))
}

/// The tool calls and prompts of a chat's history, to recognise them in its live events.
struct Known {
    /// Ids of the calls that started, and of those that ended.
    starts: HashSet<String>,
    ends: HashSet<String>,
    /// The prompts (trimmed) and their times.
    prompts: Vec<(String, u64)>,
    /// The last thing the main agent said (trimmed), and when, if nothing followed it.
    answer: Option<(String, u64)>,
    /// The texts and token counts, for [`same_line`].
    lines: Vec<Event>,
    /// The subagents that ended, and when.
    over: HashMap<String, u64>,
}

impl Known {
    fn new<'e>(history: impl Iterator<Item = &'e Event>) -> Known {
        let mut known = Known {
            starts: HashSet::new(),
            ends: HashSet::new(),
            prompts: Vec::new(),
            answer: None,
            lines: Vec::new(),
            over: HashMap::new(),
        };
        for e in history {
            match &e.kind {
                EventKind::AssistantText { text, .. } if e.agent.is_none() => {
                    known.answer = Some((text.trim().to_string(), e.ts_ms));
                }
                EventKind::UserPrompt { .. } => known.answer = None,
                EventKind::ToolStart { .. } if e.agent.is_none() => known.answer = None,
                EventKind::SubagentStart { agent_id, .. } => {
                    known.over.remove(agent_id);
                }
                EventKind::SubagentStop { agent_id } => {
                    known.over.insert(agent_id.clone(), e.ts_ms);
                }
                _ => {}
            }
            match &e.kind {
                EventKind::ToolStart { id, .. } => {
                    known.starts.insert(id.clone());
                }
                EventKind::ToolEnd { id, .. } => {
                    known.ends.insert(id.clone());
                }
                EventKind::UserPrompt { text } => {
                    known.prompts.push((text.trim().to_string(), e.ts_ms));
                }
                EventKind::AssistantText { .. } | EventKind::Usage { .. } => {
                    known.lines.push(e.clone());
                }
                _ => {}
            }
        }
        known
    }

    /// Whether the history has `e`: a call's start or end by its id, a prompt by its text within
    /// `prompt_ms`.
    fn has(&self, e: &Event, prompt_ms: u64) -> bool {
        match &e.kind {
            EventKind::ToolStart { id, .. } => self.starts.contains(id),
            EventKind::ToolEnd { id, .. } => self.ends.contains(id),
            EventKind::UserPrompt { .. } => self.prompt_at(e, prompt_ms).is_some(),
            _ => false,
        }
    }

    /// The index in `prompts` of the prompt `e` repeats: the same text within `prompt_ms`.
    fn prompt_at(&self, e: &Event, prompt_ms: u64) -> Option<usize> {
        let EventKind::UserPrompt { text } = &e.kind else {
            return None;
        };
        self.prompts
            .iter()
            .position(|(p, ts)| p == text.trim() && ts.abs_diff(e.ts_ms) <= prompt_ms)
    }
}

/// The last component of a folder path.
pub fn folder_name(path: &str) -> Option<String> {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::Pipeline;
    use glassbox_core::normalize::Normalizer;
    use glassbox_core::protocol::{Envelope, Source};
    use serde_json::{Value, json};

    /// Feeds invented envelopes through the real pipeline into a global model and the shards,
    /// as the app's pump does.
    struct Rig {
        chats: Chats,
        global: Model,
        pipe: Pipeline,
        cmds: crossbeam_channel::Receiver<IngestCmd>,
        ts: u64,
    }

    impl Rig {
        fn new(mode: ChatsSetting) -> Rig {
            let gate = Arc::new(Gate::new(mode, WatchList::default()));
            let (tx, rx) = crossbeam_channel::bounded(64);
            Rig {
                chats: Chats::new(Arc::clone(&gate), Some(tx), None),
                global: Model::new(5_000),
                pipe: Pipeline::new(Normalizer::new(), gate),
                cmds: rx,
                ts: 1_000_000,
            }
        }

        fn send(&mut self, src: Source, session: &str, event: &str, extra: Value) {
            self.ts += 1_000;
            let mut payload = json!({
                "hook_event_name": event,
                "session_id": session,
                "cwd": format!("/work/{session}"),
            });
            if let (Some(o), Value::Object(e)) = (payload.as_object_mut(), extra) {
                o.extend(e);
            }
            let mut env = Envelope::new(src, payload);
            env.ts_ms = self.ts;
            self.chats.begin_frame();
            for msg in self.pipe.handle(&env) {
                self.apply(msg);
            }
            self.chats.settle(&self.global, self.ts);
        }

        fn apply(&mut self, msg: UiMsg) {
            match msg {
                UiMsg::Event(e) => {
                    self.global.push((*e).clone());
                    self.chats.route(*e, &self.global);
                }
                UiMsg::Chat(ChatMsg::On {
                    session,
                    focus,
                    loading,
                    auto,
                }) => self
                    .chats
                    .turned_on(session, focus, loading, auto, &self.global),
                UiMsg::Chat(ChatMsg::Off { session }) => {
                    self.chats.turned_off(&session, &self.global, self.ts);
                }
                UiMsg::Chat(ChatMsg::Moved { from, to, loading }) => {
                    self.chats.moved(&from, to, loading, &self.global, self.ts);
                }
                UiMsg::Shard(fill) => self.chats.apply_fill(*fill, &mut self.global),
                UiMsg::Backfilling { session, fresh } => self.chats.backfilling(&session, fresh),
                UiMsg::Reset => {
                    self.chats.clear_history(&self.global, self.ts);
                    self.global.clear();
                    self.chats.clear();
                }
                UiMsg::Focus => {}
            }
        }

        fn prompt(&mut self, src: Source, session: &str, text: &str) {
            self.send(src, session, "UserPromptSubmit", json!({ "prompt": text }));
        }

        fn keys(&self) -> Vec<String> {
            self.chats
                .list(&self.global, self.ts)
                .into_iter()
                .map(|r| r.key.0)
                .collect()
        }
    }

    use crate::ingest::{ChatMsg, UiMsg};

    #[test]
    fn the_main_view_follows_glassbox_on() {
        let mut r = Rig::new(ChatsSetting::TurnedOn);
        r.prompt(Source::Hook, "alpha", "Fix the login page");
        assert!(r.keys().is_empty(), "nothing shown before /glassbox on");
        assert!(r.chats.list(&r.global, r.ts).is_empty());
        assert_eq!(r.chats.seen().len(), 1);
        assert_eq!(r.chats.active(), None);

        r.prompt(Source::Hook, "alpha", "/glassbox on");
        assert_eq!(r.keys(), ["alpha"]);
        assert_eq!(r.chats.active().map(|k| k.as_str()), Some("alpha"));
        assert_eq!(
            r.chats.take_focus().map(|k| k.0),
            Some("alpha".into()),
            "the window is asked to come forward"
        );
        assert!(r.chats.take_focus().is_none(), "once");
        let rows = r.chats.list(&r.global, r.ts);
        assert!(rows[0].watched && rows[0].live_shard);
        assert_eq!(rows[0].project.as_deref(), Some("alpha"));
        assert_eq!(rows[0].origin, Some(Origin::ClaudeCode));

        r.prompt(Source::Hook, "beta", "/glassbox on");
        assert_eq!(r.chats.active().map(|k| k.as_str()), Some("beta"));
        r.send(
            Source::Hook,
            "alpha",
            "PreToolUse",
            json!({"tool_name": "Bash", "tool_use_id": "a1"}),
        );
        assert_eq!(
            r.chats.active().map(|k| k.as_str()),
            Some("beta"),
            "activity elsewhere does not move the view"
        );
        assert_eq!(r.keys(), ["alpha", "beta"], "most recently active first");
        // The view's model is the chat's own.
        let beta = r.chats.main_model(&r.global);
        assert!(beta.events().iter().all(|e| e.session.as_str() == "beta"));
        assert!(
            r.global
                .events()
                .iter()
                .any(|e| e.session.as_str() == "alpha")
        );

        // Off: the view moves to the chat left, its pop-out (if any) closes.
        r.prompt(Source::Hook, "beta", "/glassbox off");
        assert_eq!(r.keys(), ["alpha"]);
        assert_eq!(r.chats.active().map(|k| k.as_str()), Some("alpha"));
        assert_eq!(r.chats.take_closed(), [SessionKey::new("beta")]);
        assert!(r.chats.model_for(&SessionKey::new("beta")).is_none());

        // The app's own buttons go through the ingest thread, without raising the window.
        assert!(r.chats.watch(&SessionKey::new("beta")));
        let cmd = r.cmds.try_recv().expect("a command");
        for msg in r.pipe.command(cmd) {
            r.apply(msg);
        }
        assert_eq!(r.chats.active().map(|k| k.as_str()), Some("beta"));
        assert!(r.chats.take_focus().is_none());
        assert!(r.chats.unwatch(&SessionKey::new("beta")));
        let cmd = r.cmds.try_recv().expect("a command");
        for msg in r.pipe.command(cmd) {
            r.apply(msg);
        }
        assert_eq!(r.keys(), ["alpha"]);
    }

    #[test]
    fn every_chat_mode_shows_every_chat_at_once() {
        let mut r = Rig::new(ChatsSetting::Every);
        r.prompt(Source::Hook, "alpha", "Fix the login page");
        r.prompt(Source::Hook, "beta", "Write the docs");
        assert_eq!(r.keys(), ["beta", "alpha"]);
        assert_eq!(r.chats.active(), None, "every chat at once");
        assert!(std::ptr::eq(r.chats.main_model(&r.global), &r.global));

        r.chats
            .set_active(Some(SessionKey::new("alpha")), &r.global);
        let m = r.chats.main_model(&r.global);
        assert!(!std::ptr::eq(m, &r.global));
        assert!(m.events().iter().all(|e| e.session.as_str() == "alpha"));
        r.chats.set_active(None, &r.global);
        r.chats.settle(&r.global, r.ts);
        assert_eq!(r.chats.active(), None, "picking every chat sticks");

        // Back to the default: only chats turned on, and the view picks one of them.
        r.chats.set_mode(ChatsSetting::TurnedOn);
        r.chats.settle(&r.global, r.ts);
        assert!(r.keys().is_empty());
        assert_eq!(r.chats.active(), None);
        r.prompt(Source::Hook, "alpha", "/glassbox on");
        assert_eq!(r.keys(), ["alpha"]);
        assert_eq!(r.chats.active().map(|k| k.as_str()), Some("alpha"));
    }

    #[test]
    fn demos_show_without_glassbox_on() {
        let mut r = Rig::new(ChatsSetting::TurnedOn);
        r.prompt(Source::Demo, "demo-chat-1", "Hi");
        r.prompt(Source::Demo, "demo-chat-2", "Hi");
        assert_eq!(r.keys(), ["demo-chat-2", "demo-chat-1"]);
        assert_eq!(
            r.chats.active().map(|k| k.as_str()),
            Some("demo-chat-1"),
            "the first chat is picked once; a newer one does not take the view"
        );
        r.prompt(Source::Demo, "demo-chat-2", "Again");
        assert_eq!(r.chats.active().map(|k| k.as_str()), Some("demo-chat-1"));
        // `/glassbox on` does.
        r.prompt(Source::Demo, "demo-chat-2", "/glassbox on");
        assert_eq!(r.chats.active().map(|k| k.as_str()), Some("demo-chat-2"));
        assert!(!r.chats.gate().lock().watched().contains("demo-chat-1"));
    }

    #[test]
    fn shards_are_capped_and_rebuilt_when_shown() {
        let mut r = Rig::new(ChatsSetting::TurnedOn);
        let n = MAX_LIVE_SHARDS + 4;
        for i in 0..n {
            r.prompt(Source::Demo, &format!("demo-{i:02}"), &format!("Task {i}"));
        }
        assert_eq!(r.keys().len(), n, "every chat keeps its place in the list");
        assert_eq!(r.chats.live_shards(), MAX_LIVE_SHARDS);
        let rows = r.chats.list(&r.global, r.ts);
        assert_eq!(
            rows.iter().filter(|r| r.live_shard).count(),
            MAX_LIVE_SHARDS
        );

        // Showing a chat without a shard rebuilds it from the global model, dropping the least
        // recently used one that is not shown.
        let last = SessionKey::new(format!("demo-{:02}", n - 1));
        assert!(r.chats.model_for(&last).is_none());
        let active = r.chats.active().cloned().expect("one is shown");
        r.chats.begin_frame();
        r.chats.set_active(Some(last.clone()), &r.global);
        assert_eq!(r.chats.live_shards(), MAX_LIVE_SHARDS);
        let m = r.chats.model_for(&last).expect("rebuilt");
        assert!(
            m.turns()
                .iter()
                .any(|t| t.prompt == format!("Task {}", n - 1))
        );
        assert!(m.events().iter().all(|e| e.session == last));
        assert!(
            r.chats.model_for(&active).is_some(),
            "the chat shown last frame is in use: kept"
        );

        // A shard in use by a view (a pop-out) is never dropped either.
        let pinned: Vec<SessionKey> = r
            .chats
            .list(&r.global, r.ts)
            .into_iter()
            .filter(|row| row.live_shard)
            .map(|row| row.key)
            .collect();
        r.chats.begin_frame();
        for k in &pinned {
            r.chats.use_shard(k);
        }
        let other = r
            .chats
            .list(&r.global, r.ts)
            .into_iter()
            .find(|row| !row.live_shard)
            .expect("a chat without a shard")
            .key;
        assert!(
            !r.chats.ensure_shard(&other, &r.global),
            "no room while all are in use"
        );
        assert_eq!(r.chats.live_shards(), MAX_LIVE_SHARDS);
    }

    #[test]
    fn shards_stay_within_their_byte_caps() {
        let mut chats = Chats::new(
            Arc::new(Gate::new(ChatsSetting::Every, WatchList::default())),
            None,
            None,
        );
        let mut global = Model::new(DEFAULT_TEST_CAPACITY);
        let big = "x".repeat(256 * 1024);
        let key = SessionKey::new("demo-big");
        for i in 0..200u64 {
            let ev = Event {
                seq: 0,
                ts_ms: 1_000 + i,
                origin: Origin::Demo,
                session: key.clone(),
                agent: None,
                kind: EventKind::UserPrompt { text: big.clone() },
            };
            global.push(ev.clone());
            chats.route(ev, &global);
        }
        // 200 events of 256 KiB = 50 MiB offered; the shard keeps its cap.
        let held = chats.model_for(&key).expect("shard").retained_bytes();
        assert!(held <= SHARD_EVENT_BYTES, "{held} bytes held");
        // The prompts' text is counted too, within the shard's own (smaller) text limit.
        let (text, _) = new_shard_model().text_limits();
        assert!(text <= SHARD_EVENT_BYTES / 4);
        assert!(chats.shard_bytes() <= held + text);
        assert!(
            held >= SHARD_EVENT_BYTES / 2,
            "{held} bytes held: it does keep recent ones"
        );
        let m = chats.model_for(&key).expect("shard");
        assert!(m.events().len() < 200);
        assert_eq!(m.byte_limits(), (SHARD_EVENT_BYTES, SHARD_FILE_BYTES));

        // And its event count.
        let small = SessionKey::new("demo-small");
        for i in 0..(SHARD_CAPACITY as u64 + 500) {
            let ev = Event {
                seq: 0,
                ts_ms: 10_000 + i,
                origin: Origin::Demo,
                session: small.clone(),
                agent: None,
                kind: EventKind::UserPrompt {
                    text: format!("p{i}"),
                },
            };
            global.push(ev.clone());
            chats.route(ev, &global);
        }
        assert_eq!(
            chats.model_for(&small).expect("shard").events().len(),
            SHARD_CAPACITY
        );
        // Every live shard together: within their shared budget.
        assert!(chats.shard_bytes() <= SHARDS_EVENT_BUDGET);
    }

    #[test]
    fn all_shards_together_stay_within_their_budget() {
        let mut chats = Chats::new(
            Arc::new(Gate::new(ChatsSetting::Every, WatchList::default())),
            None,
            None,
        );
        let mut global = Model::new(DEFAULT_TEST_CAPACITY);
        let big = "z".repeat(512 * 1024);
        // Eight chats of up to a full shard each would hold 128 MiB; the budget is less.
        for round in 0..40u64 {
            for c in 0..MAX_LIVE_SHARDS as u64 {
                chats.begin_frame();
                let ev = Event {
                    seq: 0,
                    ts_ms: 1_000 + round * 100 + c,
                    origin: Origin::Demo,
                    session: SessionKey::new(format!("demo-{c}")),
                    agent: None,
                    kind: EventKind::UserPrompt { text: big.clone() },
                };
                global.push(ev.clone());
                chats.route(ev, &global);
                let held = chats.shard_bytes();
                assert!(held <= SHARDS_EVENT_BUDGET, "{held} bytes held");
            }
        }
        assert!(chats.live_shards() >= 2, "recent chats keep their shards");
        assert!(chats.shard_bytes() >= SHARDS_EVENT_BUDGET / 2);
        const { assert!(SHARD_FILE_BYTES * MAX_LIVE_SHARDS <= 8 * 1024 * 1024) };
    }

    /// The pop-outs' shards are kept whatever the frame: events drained before a pop-out says
    /// it draws its shard never evict it to stay within the budget. One rebuilt anyway (after a
    /// reset) is numbered after the global model and reported, so its view starts over.
    #[test]
    fn kept_shards_survive_the_budget() {
        let mut chats = Chats::new(
            Arc::new(Gate::new(ChatsSetting::Every, WatchList::default())),
            None,
            None,
        );
        let mut global = Model::new(DEFAULT_TEST_CAPACITY);
        let big = "k".repeat(512 * 1024);
        let key = |c: u64| SessionKey::new(format!("demo-{c}"));
        let push = |chats: &mut Chats, global: &mut Model, c: u64, ts: u64| {
            let ev = Event {
                seq: 0,
                ts_ms: ts,
                origin: Origin::Demo,
                session: key(c),
                agent: None,
                kind: EventKind::UserPrompt { text: big.clone() },
            };
            global.push(ev.clone());
            chats.route(ev, global);
        };
        push(&mut chats, &mut global, 0, 1_000);
        push(&mut chats, &mut global, 1, 1_001);
        chats.keep_shards([key(0), key(1)]);
        let first = |chats: &Chats, c: u64| {
            chats
                .model_for(&key(c))
                .and_then(|m| m.events().front().map(|e| e.ts_ms))
        };
        // Four chats of up to a full shard each: more than the budget, every frame.
        for round in 0..40u64 {
            for c in 0..4u64 {
                // A frame starts; its events are drained before any view draws.
                chats.begin_frame();
                push(&mut chats, &mut global, c, 2_000 + round * 10 + c);
                assert!(first(&chats, 0).is_some(), "round {round}: kept");
                assert!(first(&chats, 1).is_some(), "round {round}: kept");
            }
        }
        assert!(chats.take_replaced().is_empty(), "never rebuilt");
        assert!(chats.shard_bytes() <= SHARDS_EVENT_BUDGET + 2 * SHARD_EVENT_BYTES);

        // Rebuilt anyway (the models were cleared): numbered after the global model, reported.
        chats.clear();
        assert!(chats.ensure_shard(&key(0), &global));
        let m = chats.model_for(&key(0)).expect("rebuilt");
        assert!(m.events().iter().all(|e| e.seq > global.last_seq()));
        assert_eq!(chats.take_replaced(), [key(0)]);
        // A chat no longer kept goes back to the usual rule.
        chats.keep_shards([]);
        chats.begin_frame();
        assert!(chats.ensure_shard(&key(1), &global));
        assert!(chats.take_replaced().is_empty());
    }

    fn ev_at(session: &str, ts_ms: u64, kind: EventKind) -> Event {
        Event {
            seq: 0,
            ts_ms,
            origin: Origin::ClaudeCode,
            session: SessionKey::new(session),
            agent: None,
            kind,
        }
    }

    fn start(id: &str) -> EventKind {
        EventKind::ToolStart {
            id: id.into(),
            tool: "Read".into(),
            summary: "notes.md".into(),
            input: serde_json::json!({"file_path": "/work/notes.md"}),
        }
    }

    fn end(id: &str) -> EventKind {
        EventKind::ToolEnd {
            id: id.into(),
            tool: "Read".into(),
            ok: true,
            output_preview: "ok".into(),
            duration_ms: Some(3),
            detail: None,
        }
    }

    fn said(text: &str) -> EventKind {
        EventKind::UserPrompt { text: text.into() }
    }

    /// A chat watched with a known transcript, shown in the main view (its shard asked for a
    /// backfill).
    fn watched_rig() -> (
        Chats,
        Model,
        crossbeam_channel::Receiver<IngestCmd>,
        SessionKey,
    ) {
        let gate = Arc::new(Gate::new(ChatsSetting::TurnedOn, WatchList::default()));
        {
            let mut g = gate.lock();
            g.watched_mut().watch("w", 500);
            g.watched_mut()
                .set_info("w", Some("/work/w"), Some("/t/w.jsonl"), None);
        }
        let (tx, rx) = crossbeam_channel::bounded(16);
        (
            Chats::new(gate, Some(tx), None),
            Model::new(1_000),
            rx,
            SessionKey::new("w"),
        )
    }

    fn feed(chats: &mut Chats, global: &mut Model, ev: Event) {
        global.push(ev.clone());
        chats.route(ev, global);
    }

    fn fill(key: &SessionKey, history: Vec<Event>, live: Vec<Event>) -> ShardFill {
        let live_at = history.len();
        let mut events = history;
        events.extend(live);
        ShardFill {
            session: key.clone(),
            events,
            live_at,
            title: None,
            ok: true,
            dropped: 0,
        }
    }

    fn kinds(m: &Model) -> Vec<String> {
        m.events()
            .iter()
            .map(|e| match &e.kind {
                EventKind::ToolStart { id, .. } => format!("start {id}"),
                EventKind::ToolEnd { id, .. } => format!("end {id}"),
                EventKind::UserPrompt { text } => format!("prompt {text}"),
                k => format!("{k:?}"),
            })
            .collect()
    }

    #[test]
    fn a_clear_stays_cleared_when_a_watched_chat_is_rebuilt() {
        let (mut chats, mut global, cmds, w) = watched_rig();
        feed(
            &mut chats,
            &mut global,
            ev_at("w", 1_000, said("Tidy the notes")),
        );
        feed(&mut chats, &mut global, ev_at("w", 2_000, start("t1")));
        chats.settle(&global, 2_500);
        assert_eq!(chats.active(), Some(&w));
        let history = vec![
            ev_at("w", 1_000, said("Tidy the notes")),
            ev_at("w", 2_000, start("t1")),
        ];
        chats.apply_fill(fill(&w, history.clone(), Vec::new()), &mut global);
        while cmds.try_recv().is_ok() {}

        // The Clear button: the models go, and the chat's history before now with them.
        let marks = chats.clear_history(&global, 5_000);
        global.clear();
        chats.clear();
        // Its next live event rebuilds its shard, which asks for its transcript again …
        feed(&mut chats, &mut global, ev_at("w", 6_000, end("t1")));
        assert!(matches!(
            cmds.try_recv(),
            Ok(IngestCmd::Backfill { session, .. }) if session == "w"
        ));
        // … but what the transcript has from before the clear stays out.
        let mut transcript = history.clone();
        transcript.push(ev_at("w", 6_000, end("t1")));
        chats.apply_fill(fill(&w, transcript.clone(), Vec::new()), &mut global);
        let m = chats.model_for(&w).expect("shard");
        assert_eq!(kinds(m), ["end t1"]);
        assert!(
            m.turns().iter().all(|t| t.prompt != "Tidy the notes"),
            "the old prompt stays cleared"
        );

        // Undo brings the whole history back.
        chats.restore_history(marks);
        chats.clear();
        assert!(chats.ensure_shard(&w, &global));
        assert!(matches!(cmds.try_recv(), Ok(IngestCmd::Backfill { .. })));
        chats.apply_fill(fill(&w, transcript, Vec::new()), &mut global);
        let m = chats.model_for(&w).expect("shard");
        assert_eq!(kinds(m), ["prompt Tidy the notes", "start t1", "end t1"]);

        // Only the chats shown are cut: one seen but not shown keeps its whole history for
        // when it is turned on.
        let before = chats.clear_history(&global, 9_000);
        assert!(before.0.is_empty(), "the undo took the marks back");
        assert!(chats.cleared.0.contains_key(&w));
        assert_eq!(chats.cleared.0.len(), 1);
    }

    #[test]
    fn live_events_before_a_rebuild_backfill_starts_are_kept() {
        let (mut chats, mut global, cmds, w) = watched_rig();
        feed(&mut chats, &mut global, ev_at("w", 1_000, start("t0")));
        chats.settle(&global, 1_500);
        assert!(matches!(cmds.try_recv(), Ok(IngestCmd::Backfill { .. })));
        // Before the ingest thread takes the request: a call starts and a prompt comes.
        feed(&mut chats, &mut global, ev_at("w", 2_000, start("t1")));
        feed(
            &mut chats,
            &mut global,
            ev_at("w", 2_500, said("And the index too")),
        );
        chats.backfilling(&w, true);
        // From here on the backfill buffers them.
        feed(&mut chats, &mut global, ev_at("w", 3_000, end("t1")));
        // The transcript had t0 and the prompt (written at a slightly other time), not t1.
        let history = vec![
            ev_at("w", 1_000, start("t0")),
            ev_at("w", 2_400, said("And the index too")),
        ];
        let live = vec![ev_at("w", 3_000, end("t1"))];
        chats.apply_fill(fill(&w, history, live), &mut global);
        let m = chats.model_for(&w).expect("shard");
        assert_eq!(
            kinds(m),
            ["start t0", "prompt And the index too", "start t1", "end t1"]
        );
        assert!(m.tool("t1").is_some_and(|t| t.ended_ms.is_some()));

        // A backfill that was running already buffered everything: nothing is kept twice.
        chats.clear();
        assert!(chats.ensure_shard(&w, &global));
        assert!(matches!(cmds.try_recv(), Ok(IngestCmd::Backfill { .. })));
        feed(&mut chats, &mut global, ev_at("w", 4_000, start("t2")));
        chats.backfilling(&w, false);
        let history = vec![ev_at("w", 1_000, start("t0"))];
        let live = vec![ev_at("w", 4_000, start("t2"))];
        chats.apply_fill(fill(&w, history, live), &mut global);
        let m = chats.model_for(&w).expect("shard");
        assert_eq!(kinds(m), ["start t0", "start t2"]);
    }

    /// GlassBox opened while the agent works: the transcript already has a call whose hooks
    /// (separate, asynchronous processes) only arrive once the backfill is over.
    #[test]
    fn hooks_later_than_the_backfill_do_not_repeat_its_calls() {
        let (mut chats, mut global, _cmds, w) = watched_rig();
        assert!(chats.ensure_shard(&w, &global));
        let command = |id: &str| EventKind::Command {
            id: id.into(),
            command: "make".into(),
            description: None,
        };
        let history = vec![
            ev_at("w", 10_000, said("Build it")),
            // Running when the transcript was read...
            ev_at("w", 11_000, start("t1")),
            ev_at("w", 11_000, command("t1")),
            // ...and one that was over.
            ev_at("w", 11_100, start("t2")),
            ev_at("w", 11_110, end("t2")),
        ];
        chats.apply_fill(fill(&w, history, Vec::new()), &mut global);
        for (ts, kind) in [
            (10_050, said("Build it")),
            (11_040, start("t1")),
            (11_040, command("t1")),
            // Its hook was slower to start than the call took.
            (11_150, start("t2")),
            (11_160, end("t2")),
            (12_000, end("t1")),
            // New: a call, and the same prompt sent again.
            (13_000, start("t3")),
            (30_000, said("Build it")),
        ] {
            feed(&mut chats, &mut global, ev_at("w", ts, kind));
        }
        let m = chats.model_for(&w).expect("shard");
        let calls: Vec<_> = m
            .tool_calls()
            .iter()
            .map(|t| (t.id.as_str(), t.ok))
            .collect();
        assert_eq!(
            calls,
            [("t1", Some(true)), ("t2", Some(true)), ("t3", None)]
        );
        assert_eq!(m.terminal().len(), 1);
        assert_eq!(m.turns().len(), 2);
        assert_eq!(m.turns()[0].tools, 3);
        // The global model never had the history: it takes every hook.
        assert_eq!(global.tool_calls().len(), 3);
    }

    #[test]
    fn a_stop_later_than_the_backfill_does_not_repeat_the_answer() {
        let (mut chats, mut global, _cmds, w) = watched_rig();
        assert!(chats.ensure_shard(&w, &global));
        let says = |id: Option<&str>| EventKind::AssistantText {
            message_id: id.map(Into::into),
            text: "All done.".into(),
            final_: true,
        };
        let over = || EventKind::TurnEnd {
            stop_hook_active: false,
            interrupted: false,
        };
        let history = vec![
            ev_at("w", 10_000, said("Build it")),
            ev_at("w", 11_000, says(Some("m1"))),
        ];
        chats.apply_fill(fill(&w, history, Vec::new()), &mut global);
        for (ts, kind) in [
            (11_050, says(None)),
            (11_050, over()),
            // The next prompt's answer is new, in the same words.
            (20_000, said("Again")),
            (21_000, says(None)),
            (21_000, over()),
        ] {
            feed(&mut chats, &mut global, ev_at("w", ts, kind));
        }
        let m = chats.model_for(&w).expect("shard");
        let said: Vec<_> = m.transcript().iter().map(|t| t.text.as_str()).collect();
        assert_eq!(said, ["Build it", "All done.", "Again", "All done."]);
        assert_eq!(m.turns()[0].end_ms, Some(11_050));
    }

    fn answer(id: Option<&str>) -> EventKind {
        EventKind::AssistantText {
            message_id: id.map(Into::into),
            text: "Done.".into(),
            final_: true,
        }
    }

    fn turn_end() -> EventKind {
        EventKind::TurnEnd {
            stop_hook_active: false,
            interrupted: false,
        }
    }

    fn texts(chats: &Chats, w: &SessionKey) -> Vec<String> {
        let m = chats.model_for(w).expect("shard");
        m.transcript().iter().map(|t| t.text.clone()).collect()
    }

    #[test]
    fn an_answer_in_the_same_words_as_the_last_is_kept() {
        let history = || {
            vec![
                ev_at("w", 10_000, said("One")),
                ev_at("w", 11_000, answer(Some("m1"))),
            ]
        };
        // The next prompt came while the backfill ran: before it buffered, and in its buffer.
        for buffered in [false, true] {
            let (mut chats, mut global, _cmds, w) = watched_rig();
            let next = ev_at("w", 20_000, said("Two"));
            let mut live = Vec::new();
            if buffered {
                assert!(chats.ensure_shard(&w, &global));
                live.push(next);
            } else {
                feed(&mut chats, &mut global, next);
            }
            chats.apply_fill(fill(&w, history(), live), &mut global);
            feed(&mut chats, &mut global, ev_at("w", 21_000, answer(None)));
            feed(&mut chats, &mut global, ev_at("w", 21_000, turn_end()));
            assert_eq!(texts(&chats, &w), ["One", "Done.", "Two", "Done."]);
        }
    }

    #[test]
    fn a_stop_during_the_backfill_or_after_a_subagents_call_does_not_repeat_the_answer() {
        let history = || {
            vec![
                ev_at("w", 10_000, said("One")),
                ev_at("w", 11_000, answer(Some("m1"))),
            ]
        };
        let (mut chats, mut global, _cmds, w) = watched_rig();
        assert!(chats.ensure_shard(&w, &global));
        let live = vec![
            ev_at("w", 11_050, answer(None)),
            ev_at("w", 11_050, turn_end()),
        ];
        chats.apply_fill(fill(&w, history(), live), &mut global);
        assert_eq!(texts(&chats, &w), ["One", "Done."]);
        assert_eq!(
            chats.model_for(&w).expect("shard").turns()[0].end_ms,
            Some(11_050)
        );

        let (mut chats, mut global, _cmds, w) = watched_rig();
        assert!(chats.ensure_shard(&w, &global));
        chats.apply_fill(fill(&w, history(), Vec::new()), &mut global);
        let of_agent = Event {
            agent: Some("a1".into()),
            ..ev_at("w", 11_020, start("x"))
        };
        feed(&mut chats, &mut global, of_agent);
        feed(&mut chats, &mut global, ev_at("w", 11_050, answer(None)));
        assert_eq!(texts(&chats, &w), ["One", "Done."]);
    }

    #[test]
    fn a_subagent_over_in_the_history_is_not_counted_again_by_its_late_hooks() {
        let (mut chats, mut global, _cmds, w) = watched_rig();
        assert!(chats.ensure_shard(&w, &global));
        let begins = || EventKind::SubagentStart {
            agent_id: "a1".into(),
            agent_type: None,
        };
        let ends = || EventKind::SubagentStop {
            agent_id: "a1".into(),
        };
        let history = vec![
            ev_at("w", 10_000, said("One")),
            ev_at("w", 11_000, begins()),
            ev_at("w", 12_000, ends()),
        ];
        chats.apply_fill(fill(&w, history, Vec::new()), &mut global);
        let agents = |c: &Chats| c.model_for(&w).expect("shard").turns()[0].agents;
        // The live events have not heard of it: its stop hook announces it first.
        feed(&mut chats, &mut global, ev_at("w", 12_100, begins()));
        feed(&mut chats, &mut global, ev_at("w", 12_100, ends()));
        assert_eq!(agents(&chats), 1);
        // Started again later, it is a new run.
        feed(&mut chats, &mut global, ev_at("w", 30_000, begins()));
        assert_eq!(agents(&chats), 2);
    }

    #[test]
    fn a_dropped_end_still_answers_the_request_for_its_call() {
        let (mut chats, mut global, _cmds, w) = watched_rig();
        assert!(chats.ensure_shard(&w, &global));
        let history = vec![
            ev_at("w", 10_000, said("One")),
            ev_at("w", 11_000, start("t1")),
            ev_at("w", 13_000, end("t1")),
        ];
        let live = vec![ev_at(
            "w",
            11_100,
            EventKind::Attention {
                kind: glassbox_core::event::AttentionKind::Permission,
                text: "Allow Read".into(),
            },
        )];
        chats.apply_fill(fill(&w, history, live), &mut global);
        let kind = |c: &Chats| c.model_for(&w).expect("shard").run_state(&w, 13_200).kind;
        assert_eq!(kind(&chats), glassbox_core::model::RunKind::NeedsYou);
        feed(&mut chats, &mut global, ev_at("w", 13_100, end("t1")));
        assert_eq!(kind(&chats), glassbox_core::model::RunKind::Working);
        assert_eq!(chats.model_for(&w).expect("shard").tool_calls().len(), 1);
    }

    /// "go on", Esc, "go on": the history has the first, whose hook is late.
    #[test]
    fn a_prompt_sent_twice_in_a_row_repeats_the_history_once() {
        let (mut chats, mut global, _cmds, w) = watched_rig();
        assert!(chats.ensure_shard(&w, &global));
        let history = vec![ev_at("w", 10_000, said("go on"))];
        chats.apply_fill(fill(&w, history, Vec::new()), &mut global);
        feed(&mut chats, &mut global, ev_at("w", 10_100, said("go on")));
        feed(&mut chats, &mut global, ev_at("w", 13_000, said("go on")));
        assert_eq!(texts(&chats, &w), ["go on", "go on"]);
    }

    /// The first copy's hook came before the fill was applied: the next one is new.
    #[test]
    fn a_prompt_sent_again_after_its_backfill_is_kept() {
        for makes_the_shard in [true, false] {
            let (mut chats, mut global, _cmds, w) = watched_rig();
            let hook = ev_at("w", 10_050, said("go on"));
            if makes_the_shard {
                feed(&mut chats, &mut global, hook);
            } else {
                // Buffered, and dropped there: only the global model took it.
                assert!(chats.ensure_shard(&w, &global));
                global.push(hook);
            }
            let history = vec![ev_at("w", 10_000, said("go on"))];
            chats.apply_fill(fill(&w, history, Vec::new()), &mut global);
            feed(&mut chats, &mut global, ev_at("w", 13_000, said("go on")));
            assert_eq!(texts(&chats, &w), ["go on", "go on"]);
        }
    }

    /// Codex's live events are read from the log the history is.
    #[test]
    fn a_line_of_the_log_that_makes_a_shard_is_there_once() {
        let usage = || EventKind::Usage {
            model: Some("gpt-5".into()),
            input_tokens: 100,
            output_tokens: 10,
            cache_read_tokens: 0,
            cost_usd: 0.0,
        };
        let (mut chats, mut global, _cmds, w) = watched_rig();
        // Each reader numbers the messages itself.
        feed(
            &mut chats,
            &mut global,
            ev_at("w", 20_000, answer(Some("codex-msg-7"))),
        );
        feed(&mut chats, &mut global, ev_at("w", 20_100, usage()));
        // This one the history does not have.
        feed(&mut chats, &mut global, ev_at("w", 20_200, usage()));
        let history = vec![
            ev_at("w", 20_000, answer(Some("codex-msg-1"))),
            ev_at("w", 20_100, usage()),
        ];
        chats.apply_fill(fill(&w, history, Vec::new()), &mut global);
        assert_eq!(texts(&chats, &w), ["Done."]);
        let m = chats.model_for(&w).expect("shard");
        assert_eq!(m.usage_between(0, u64::MAX, Some(&w)).requests, 2);
    }

    /// The tail of a Codex chat's log is read every second, so it can bring lines the backfill
    /// read too: while that ran, and after.
    #[test]
    fn lines_of_the_log_read_again_after_the_history_are_there_once() {
        let usage = || EventKind::Usage {
            model: Some("gpt-5".into()),
            input_tokens: 100,
            output_tokens: 10,
            cache_read_tokens: 0,
            cost_usd: 0.0,
        };
        for buffered in [true, false] {
            let (mut chats, mut global, _cmds, w) = watched_rig();
            assert!(chats.ensure_shard(&w, &global));
            let lines = |id: &str| {
                vec![
                    ev_at("w", 20_000, answer(Some(id))),
                    ev_at("w", 20_100, usage()),
                ]
            };
            let live = if buffered {
                lines("codex-msg-7")
            } else {
                Vec::new()
            };
            chats.apply_fill(fill(&w, lines("codex-msg-1"), live), &mut global);
            if !buffered {
                for e in lines("codex-msg-7") {
                    feed(&mut chats, &mut global, e);
                }
            }
            assert_eq!(texts(&chats, &w), ["Done."]);
            let m = chats.model_for(&w).expect("shard");
            assert_eq!(m.usage_between(0, u64::MAX, Some(&w)).requests, 1);
        }
    }

    #[test]
    fn a_notice_older_than_the_answer_does_not_make_it_new() {
        let (mut chats, mut global, _cmds, w) = watched_rig();
        assert!(chats.ensure_shard(&w, &global));
        let history = vec![
            ev_at("w", 10_000, said("One")),
            ev_at("w", 15_000, answer(Some("m1"))),
        ];
        let live = vec![
            ev_at("w", 12_000, EventKind::Resumed),
            ev_at("w", 15_050, answer(None)),
            ev_at("w", 15_050, turn_end()),
        ];
        chats.apply_fill(fill(&w, history, live), &mut global);
        assert_eq!(texts(&chats, &w), ["One", "Done."]);
    }

    #[test]
    fn the_event_that_makes_a_shard_outlives_its_backfill() {
        let (mut chats, mut global, _cmds, w) = watched_rig();
        // The transcript was read before the prompt's line was written.
        feed(&mut chats, &mut global, ev_at("w", 20_000, said("New")));
        let history = vec![ev_at("w", 10_000, said("Old"))];
        chats.apply_fill(fill(&w, history, Vec::new()), &mut global);
        let prompts = |c: &Chats| -> Vec<String> {
            let m = c.model_for(&w).expect("shard");
            m.turns().iter().map(|t| t.prompt.clone()).collect()
        };
        assert_eq!(prompts(&chats), ["Old", "New"]);

        // A command that makes the shard, and is in the transcript already, is there once.
        let (mut chats, mut global, _cmds, w) = watched_rig();
        let run = || EventKind::Command {
            id: "t1".into(),
            command: "make".into(),
            description: None,
        };
        feed(&mut chats, &mut global, ev_at("w", 20_000, start("t1")));
        feed(&mut chats, &mut global, ev_at("w", 20_000, run()));
        let history = vec![ev_at("w", 19_950, start("t1")), ev_at("w", 19_950, run())];
        chats.apply_fill(fill(&w, history, Vec::new()), &mut global);
        let m = chats.model_for(&w).expect("shard");
        assert_eq!((m.tool_calls().len(), m.terminal().len()), (1, 1));
    }

    #[test]
    fn a_hook_after_a_clear_is_not_taken_for_what_was_cleared() {
        let (mut chats, mut global, _cmds, w) = watched_rig();
        assert!(chats.ensure_shard(&w, &global));
        chats.clear_history(&global, 10_050);
        let history = vec![ev_at("w", 10_000, start("t1"))];
        chats.apply_fill(fill(&w, history, Vec::new()), &mut global);
        feed(&mut chats, &mut global, ev_at("w", 10_150, start("t1")));
        assert_eq!(chats.model_for(&w).expect("shard").tool_calls().len(), 1);
    }

    #[test]
    fn a_chat_turned_off_neither_shows_nor_alerts() {
        let mut r = Rig::new(ChatsSetting::TurnedOn);
        r.prompt(Source::Hook, "alpha", "/glassbox on");
        r.prompt(Source::Hook, "beta", "/glassbox on");
        r.send(
            Source::Hook,
            "alpha",
            "PermissionRequest",
            json!({"tool_name": "Bash", "tool_input": {"command": "ls"}}),
        );
        let alpha = SessionKey::new("alpha");
        let shown = r.chats.shown_keys(&r.global);
        assert!(shown.contains(&alpha));
        let g = crate::glance::build_among(&r.global, &shown, r.ts);
        assert_eq!(g.view.kind, RunKind::NeedsYou);

        r.prompt(Source::Hook, "alpha", "/glassbox off");
        let shown = r.chats.shown_keys(&r.global);
        assert!(!shown.contains(&alpha), "turned off");
        assert!(
            r.global.sessions().contains_key(&alpha),
            "its events stay in the global model"
        );
        let g = crate::glance::build_among(&r.global, &shown, r.ts);
        assert_ne!(
            g.view.kind,
            RunKind::NeedsYou,
            "the title and alerts let it go"
        );
        assert_eq!(g.urgent, 0);
        assert!(g.sessions.len() <= 1);
        // Every chat, as 0.1 had it, would still say it waits.
        assert_eq!(
            crate::glance::build(&r.global, None, r.ts).view.kind,
            RunKind::NeedsYou
        );
        assert_eq!(r.keys(), ["beta"]);
    }

    /// Clear drops a chat's events, not its folder: the window's title and the chat's own view
    /// still say it, and its tab keeps its name.
    #[test]
    fn a_clear_keeps_the_window_title_and_the_tabs_name() {
        let mut r = Rig::new(ChatsSetting::TurnedOn);
        let shop = SessionKey::new("shop");
        r.prompt(Source::Hook, "shop", "/glassbox on");
        r.chats.keep_shards([shop.clone()]);
        r.prompt(Source::Hook, "shop", "Add a cart page");
        r.ts += 1_000;
        r.apply(UiMsg::Reset);
        r.prompt(Source::Hook, "shop", "Now add dark mode");
        let shown = r.chats.shown_keys(&r.global);
        let g = crate::glance::build_among(&r.global, &shown, r.ts);
        assert_eq!(
            crate::glance::window_title(g.shown_kind(), &g.project, g.urgent),
            "Working \u{b7} shop \u{2014} GlassBox"
        );
        let own = crate::glance::build(r.chats.main_model(&r.global), Some(&shop), r.ts);
        assert_eq!(own.project, "shop");
        assert_eq!(r.chats.list(&r.global, r.ts)[0].title, "Add a cart page");

        // A shard built again resolves the paths of its patches against that folder too.
        r.send(
            Source::Hook,
            "shop",
            "PreToolUse",
            json!({"tool_name": "apply_patch", "tool_use_id": "p1", "tool_input": {"command":
                "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-a\n+b\n*** End Patch"}}),
        );
        let target = |m: &Model| m.tool("p1").and_then(|t| t.target_key.clone());
        let want = target(&r.global).expect("a file");
        assert!(want.contains("shop"), "{want}");
        r.chats.shards.remove(&shop);
        r.chats.ensure_shard(&shop, &r.global);
        assert_eq!(
            target(&r.chats.shards[&shop].model).as_deref(),
            Some(want.as_str())
        );
    }

    /// A chat auto-watch turns on gets a chip but never takes over the main view: neither the
    /// chat the user looks at nor an "every chat" choice. With none shown, it is picked.
    #[test]
    fn an_auto_watched_chat_keeps_out_of_the_main_view() {
        let mut r = Rig::new(ChatsSetting::TurnedOn);
        r.prompt(Source::Hook, "alpha", "/glassbox on");
        let alpha = SessionKey::new("alpha");
        assert_eq!(r.chats.active(), Some(&alpha));
        r.chats.gate().set_auto_watch(true);
        r.send(Source::Hook, "fresh", "SessionStart", json!({}));
        r.chats.settle(&r.global, r.ts);
        assert_eq!(r.chats.active(), Some(&alpha), "the user's chat stays");
        assert!(r.keys().contains(&"fresh".to_string()), "it has a chip");

        r.chats.set_active(None, &r.global);
        r.send(Source::Hook, "later", "SessionStart", json!({}));
        r.chats.settle(&r.global, r.ts);
        assert_eq!(r.chats.active(), None, "every chat stays chosen");

        // With no chat shown (and none chosen on purpose), settle picks one as before.
        let mut r = Rig::new(ChatsSetting::TurnedOn);
        r.chats.gate().set_auto_watch(true);
        r.send(Source::Hook, "solo", "SessionStart", json!({}));
        r.chats.settle(&r.global, r.ts);
        assert_eq!(r.chats.active(), Some(&SessionKey::new("solo")));
    }

    /// The chats of an agent turned off under `[providers]` leave the list, the alerts and the
    /// aggregates at once (their later events, `Stop` included, are dropped), and come back
    /// when it is turned on again.
    #[test]
    fn chats_of_an_agent_turned_off_neither_show_nor_alert() {
        let mut r = Rig::new(ChatsSetting::TurnedOn);
        r.prompt(Source::Hook, "alpha", "/glassbox on");
        r.send(
            Source::Hook,
            "alpha",
            "PermissionRequest",
            json!({"tool_name": "Bash", "tool_input": {"command": "ls"}}),
        );
        let alpha = SessionKey::new("alpha");
        assert!(r.chats.shown_keys(&r.global).contains(&alpha));
        let gate = Arc::clone(r.chats.gate());
        let rev = gate.revision();
        gate.set_provider_enabled(Provider::Codex, true);
        assert_eq!(gate.revision(), rev, "no change, no news");

        gate.set_provider_enabled(Provider::ClaudeCode, false);
        assert!(gate.revision() > rev, "the UI hears of it");
        let shown = r.chats.shown_keys(&r.global);
        assert!(!shown.contains(&alpha));
        let g = crate::glance::build_among(&r.global, &shown, r.ts);
        assert_ne!(g.view.kind, RunKind::NeedsYou);
        assert_eq!(g.urgent, 0);
        assert!(r.keys().is_empty());
        assert!(r.chats.sync_retired(&mut r.global));
        assert!(r.global.is_retired(&alpha));

        let rev = gate.revision();
        gate.set_provider_enabled(Provider::ClaudeCode, true);
        assert!(gate.revision() > rev);
        assert!(r.chats.shown_keys(&r.global).contains(&alpha));
        assert_eq!(r.keys(), ["alpha"]);
        assert!(r.chats.sync_retired(&mut r.global));
        assert!(!r.global.is_retired(&alpha));
    }

    /// A chat turned off is retired from the global model's aggregates (the status bar, the
    /// header, the loop alerts), and counts again once turned on or listed again.
    #[test]
    fn a_chat_no_longer_shown_is_retired_from_the_global_model() {
        let mut r = Rig::new(ChatsSetting::TurnedOn);
        r.prompt(Source::Hook, "beta", "/glassbox on");
        r.prompt(Source::Hook, "beta", "Ship it");
        r.prompt(Source::Hook, "alpha", "/glassbox on");
        r.prompt(Source::Hook, "alpha", "Fix the build");
        let alpha = SessionKey::new("alpha");
        assert!(!r.chats.sync_retired(&mut r.global), "every chat is shown");
        assert_eq!(
            r.global.active_session().map(|s| s.key.as_str()),
            Some("alpha")
        );

        r.prompt(Source::Hook, "alpha", "/glassbox off");
        assert!(r.chats.sync_retired(&mut r.global));
        assert!(r.global.is_retired(&alpha));
        assert_eq!(
            r.global.active_session().map(|s| s.key.as_str()),
            Some("beta")
        );
        assert!(
            !r.chats.sync_retired(&mut r.global),
            "cheap when nothing changed"
        );

        // Every chat shows under the other setting: it counts again, until the setting is back.
        r.chats.set_mode(ChatsSetting::Every);
        assert!(r.chats.sync_retired(&mut r.global));
        assert!(!r.global.is_retired(&alpha));
        r.chats.set_mode(ChatsSetting::TurnedOn);
        assert!(r.chats.sync_retired(&mut r.global));
        assert!(r.global.is_retired(&alpha));

        r.prompt(Source::Hook, "alpha", "/glassbox on");
        assert!(r.chats.sync_retired(&mut r.global));
        assert!(!r.global.is_retired(&alpha));
        assert!(!r.global.has_retired());

        // Under "every chat", chats count without being turned on; one turned off is hidden and
        // retired.
        let mut r = Rig::new(ChatsSetting::Every);
        r.prompt(Source::Hook, "alpha", "Hi");
        r.prompt(Source::Hook, "beta", "Hi");
        assert!(!r.chats.sync_retired(&mut r.global));
        assert!(!r.global.has_retired());
        r.prompt(Source::Hook, "alpha", "/glassbox off");
        assert!(r.chats.sync_retired(&mut r.global));
        assert!(r.global.is_retired(&alpha));
        assert!(!r.global.is_retired(&SessionKey::new("beta")));
    }

    const DEFAULT_TEST_CAPACITY: usize = 5_000;

    #[test]
    fn a_backfill_replaces_the_shard_and_names_the_chat() {
        let mut r = Rig::new(ChatsSetting::TurnedOn);
        r.prompt(Source::Demo, "demo-1", "Hi");
        let key = SessionKey::new("demo-1");
        let seq_before = r.chats.model_for(&key).expect("shard").last_seq();
        let history: Vec<Event> = (0..3u64)
            .map(|i| Event {
                seq: 0,
                ts_ms: 10 + i,
                origin: Origin::ClaudeCode,
                session: key.clone(),
                agent: None,
                kind: EventKind::UserPrompt {
                    text: format!("old {i}"),
                },
            })
            .collect();
        r.chats.apply_fill(
            ShardFill {
                session: key.clone(),
                live_at: history.len(),
                events: history,
                title: Some("Old work".into()),
                ok: true,
                dropped: 0,
            },
            &mut r.global,
        );
        assert_eq!(r.chats.take_replaced(), std::slice::from_ref(&key));
        let m = r.chats.model_for(&key).expect("shard");
        assert_eq!(m.turns().len(), 3);
        // Numbered after the old shard and the global model: views' caches see a new model.
        assert_eq!(m.first_seq(), seq_before.max(r.global.last_seq()) + 1);
        assert_eq!(
            r.global
                .sessions()
                .get(&key)
                .and_then(|s| s.title.as_deref()),
            Some("Old work"),
            "the title goes to the global model too"
        );
        assert_eq!(r.chats.list(&r.global, r.ts)[0].title, "Old work");

        // A failed backfill changes nothing but the loading flag.
        r.chats.apply_fill(
            ShardFill {
                session: key.clone(),
                events: Vec::new(),
                live_at: 0,
                title: None,
                ok: false,
                dropped: 0,
            },
            &mut r.global,
        );
        assert!(r.chats.take_replaced().is_empty());
        assert_eq!(r.chats.model_for(&key).expect("shard").turns().len(), 3);
        assert!(!r.chats.list(&r.global, r.ts)[0].loading);

        // A fill for a chat with no shard that is not shown is dropped.
        let gone = SessionKey::new("demo-gone");
        r.chats.apply_fill(
            ShardFill {
                session: gone.clone(),
                events: Vec::new(),
                live_at: 0,
                title: None,
                ok: true,
                dropped: 0,
            },
            &mut r.global,
        );
        assert!(r.chats.model_for(&gone).is_none());
    }

    #[test]
    fn a_watched_chat_asks_for_its_history_when_shown() {
        let gate = Arc::new(Gate::new(ChatsSetting::TurnedOn, WatchList::default()));
        {
            let mut g = gate.lock();
            g.watched_mut().watch("quiet", 5_000);
            g.watched_mut().set_info(
                "quiet",
                Some("/work/quiet"),
                Some("/t/quiet.jsonl"),
                Some("Quiet one"),
            );
        }
        let (tx, rx) = crossbeam_channel::bounded(8);
        let mut chats = Chats::new(gate, Some(tx), None);
        let global = Model::new(100);
        // Watched in an earlier run, silent in this one: listed, and picked.
        let rows = chats.list(&global, 6_000);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Quiet one");
        assert_eq!(rows[0].project.as_deref(), Some("quiet"));
        assert_eq!(rows[0].last_ms, 5_000);
        chats.settle(&global, 6_000);
        assert_eq!(chats.active().map(|k| k.as_str()), Some("quiet"));
        match rx.try_recv() {
            Ok(IngestCmd::Backfill {
                session,
                transcript_path,
            }) => {
                assert_eq!(session, "quiet");
                assert_eq!(transcript_path, "/t/quiet.jsonl");
            }
            other => panic!("a backfill request, got {other:?}"),
        }
        assert!(chats.list(&global, 6_000)[0].loading);
    }

    #[test]
    fn a_notification_names_a_chat_without_its_prompt() {
        let gate = Arc::new(Gate::new(ChatsSetting::TurnedOn, WatchList::default()));
        {
            let mut g = gate.lock();
            g.watched_mut().watch("p", 5_000);
            // Titled by its first prompt, as a chat turned on from the seen list is.
            g.watched_mut().set_info(
                "p",
                Some("/work/api"),
                None,
                Some("use token sk-secret to deploy"),
            );
            g.watched_mut().set_provider("p", Provider::Codex, None);
            g.watched_mut().watch("bare", 5_000);
        }
        let chats = Chats::new(Arc::clone(&gate), None, None);
        let global = Model::new(100);
        assert_eq!(
            chats
                .list(&global, 6_000)
                .iter()
                .find(|r| r.key.as_str() == "p")
                .map(|r| r.title.as_str()),
            Some("use token sk-secret to deploy"),
            "the chip's title is the prompt"
        );
        assert_eq!(
            chats.notice_name(&SessionKey::new("p"), &global),
            "Codex in api"
        );
        assert_eq!(
            chats.notice_name(&SessionKey::new("bare"), &global),
            "Claude Code"
        );
        assert_eq!(
            chats.notice_name(&SessionKey::new("unknown"), &global),
            "A chat"
        );
        assert!(chats.set_nickname(&SessionKey::new("p"), "Deploys"));
        assert_eq!(chats.notice_name(&SessionKey::new("p"), &global), "Deploys");
    }

    #[test]
    fn the_watch_list_is_saved_debounced_and_loaded_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("watch.json");
        let gate = Arc::new(Gate::new(ChatsSetting::TurnedOn, WatchList::default()));
        let mut chats = Chats::new(Arc::clone(&gate), None, Some(path.clone()));
        let t0 = Instant::now();
        assert_eq!(chats.persist(t0), (None, None), "nothing to save");

        {
            let mut g = gate.lock();
            g.watched_mut().watch("alpha", 1_000);
            g.watched_mut().set_info(
                "alpha",
                Some("/work/alpha"),
                Some("/t/alpha.jsonl"),
                Some("Alpha"),
            );
            g.mark_watch_dirty();
        }
        let (due, err) = chats.persist(t0);
        assert_eq!(due, Some(t0 + WATCH_SAVE_DEBOUNCE));
        assert!(err.is_none());
        assert!(chats.save_pending());
        assert!(!path.exists(), "debounced");
        // Another change pushes the save back, but never past a minute after the first.
        gate.lock().mark_watch_dirty();
        let (due, _) = chats.persist(t0 + Duration::from_secs(1));
        assert_eq!(due, Some(t0 + Duration::from_secs(1) + WATCH_SAVE_DEBOUNCE));
        gate.lock().mark_watch_dirty();
        let late = t0 + WATCH_TOUCH_SAVE_AFTER - Duration::from_millis(500);
        let (due, _) = chats.persist(late);
        assert_eq!(due, Some(t0 + WATCH_TOUCH_SAVE_AFTER));
        // The save runs on its own thread: the UI looks again shortly for its outcome.
        let at = t0 + WATCH_TOUCH_SAVE_AFTER;
        let (due, err) = chats.persist(at);
        assert_eq!((due, err), (Some(at + WATCH_SAVE_POLL), None));
        assert!(chats.save_pending(), "running");
        let (due, err) = settle(&mut chats, at);
        assert_eq!((due, err), (None, None));
        assert!(!chats.save_pending());

        let loaded = WatchList::load(&path, 2_000);
        let e = loaded.get("alpha").expect("kept");
        assert_eq!(e.title.as_deref(), Some("Alpha"));
        assert_eq!(e.cwd.as_deref(), Some("/work/alpha"));
        assert_eq!(e.transcript_path.as_deref(), Some("/t/alpha.jsonl"));

        // A list that did not change is not written again.
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        std::fs::remove_file(&path).expect("rm");
        gate.lock().mark_watch_dirty();
        chats.persist(at);
        let (due, err) = chats.persist(at + WATCH_SAVE_DEBOUNCE);
        assert_eq!((due, err), (None, None), "nothing to write");
        assert!(!path.exists() && modified.is_some());

        // Mere activity is saved, but only a minute later.
        let t1 = t0 + Duration::from_secs(120);
        {
            let mut g = gate.lock();
            g.watched_mut().touch("alpha", 5_000);
            g.mark_touched();
        }
        assert_eq!(chats.persist(t1).0, Some(t1 + WATCH_TOUCH_SAVE_AFTER));
        let t2 = t1 + WATCH_TOUCH_SAVE_AFTER;
        chats.persist(t2);
        assert_eq!(settle(&mut chats, t2), (None, None));
        let e = WatchList::load(&path, 6_000);
        assert_eq!(e.get("alpha").map(|e| e.last_seen_ms), Some(5_000));

        // On exit, a change not yet saved is written at once.
        gate.lock().watched_mut().watch("beta", 7_000);
        gate.lock().mark_watch_dirty();
        chats.persist(t2);
        assert!(chats.save_pending());
        assert_eq!(chats.save_now(), Ok(()));
        assert!(WatchList::load(&path, 8_000).get("beta").is_some());

        // A save that fails says so, once.
        let bad = dir.path().join("a-folder");
        std::fs::create_dir(&bad).expect("mkdir");
        let mut chats = Chats::new(Arc::clone(&gate), None, Some(bad));
        gate.lock().mark_watch_dirty();
        chats.persist(t0);
        chats.persist(t0 + WATCH_SAVE_DEBOUNCE);
        let (due, err) = settle(&mut chats, t0 + WATCH_SAVE_DEBOUNCE);
        assert!(due.is_none());
        assert!(err.expect("an error").contains("cannot save"));
        assert_eq!(
            settle(&mut chats, t0 + WATCH_SAVE_DEBOUNCE),
            (None, None),
            "once"
        );
    }

    /// Polls `persist` at `now` until no save runs; what the last poll returned.
    fn settle(chats: &mut Chats, now: Instant) -> (Option<Instant>, Option<String>) {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let out = chats.persist(now);
            if chats.saving.is_none() || Instant::now() > until {
                return out;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn folder_names() {
        assert_eq!(folder_name("/work/alpha").as_deref(), Some("alpha"));
        assert_eq!(folder_name("C:\\work\\beta\\").as_deref(), Some("beta"));
        assert_eq!(folder_name("/"), None);
        assert_eq!(folder_name(""), None);
    }

    /// Four long chats, more than the budget together, the main view on one: a chat whose shard
    /// went for the budget is not rebuilt (transcript and all) by its next event, which would
    /// push another out, round and round. It is rebuilt when a view shows it.
    #[test]
    fn the_budget_does_not_rebuild_shards_round_and_round() {
        let gate = Arc::new(Gate::new(ChatsSetting::TurnedOn, WatchList::default()));
        // Enough chats with full shards to go over the shards' shared budget.
        let names = ["a", "b", "c", "d", "e", "f"];
        const { assert!(6 * SHARD_EVENT_BYTES * 3 / 4 > SHARDS_EVENT_BUDGET) };
        {
            let mut g = gate.lock();
            for n in names {
                g.watched_mut().watch(n, 500);
                let path = format!("/t/{n}.jsonl");
                g.watched_mut().set_info(n, None, Some(&path), None);
            }
        }
        let (tx, rx) = crossbeam_channel::bounded(4096);
        let mut chats = Chats::new(gate, Some(tx), None);
        let mut global = Model::new(DEFAULT_TEST_CAPACITY);
        let big = "q".repeat(512 * 1024);
        let mut ts = 1_000;
        let mut push = |chats: &mut Chats, global: &mut Model, n: &str, text: &str| {
            ts += 1;
            chats.begin_frame();
            feed(
                chats,
                global,
                ev_at(n, ts, EventKind::UserPrompt { text: text.into() }),
            );
        };
        push(&mut chats, &mut global, "a", "start");
        chats.set_active(Some(SessionKey::new("a")), &global);
        // 14 MiB each offered, a full shard kept.
        for _ in 0..28 {
            for n in names {
                push(&mut chats, &mut global, n, &big);
            }
        }
        while rx.try_recv().is_ok() {}
        for _ in 0..10 {
            for n in names {
                push(&mut chats, &mut global, n, "hi");
            }
        }
        let backfills = rx.try_iter().count();
        assert_eq!(backfills, 0, "no shard was rebuilt by mere events");
        assert!(chats.shard_bytes() <= SHARDS_EVENT_BUDGET + SHARD_EVENT_BYTES * 2);
        // Shown again: rebuilt, history and all.
        let gone = names
            .iter()
            .map(|n| SessionKey::new(*n))
            .find(|k| chats.model_for(k).is_none())
            .expect("one chat made way");
        chats.set_active(Some(gone.clone()), &global);
        assert!(chats.model_for(&gone).is_some());
        assert!(
            matches!(rx.try_recv(), Ok(IngestCmd::Backfill { session, .. }) if session == gone.0)
        );
    }

    /// The setting goes from every chat to the chats turned on only: a chat no longer listed
    /// that has a window of its own closes it (its events no longer arrive), instead of its
    /// shard being dropped and rebuilt from its transcript with every event elsewhere.
    #[test]
    fn popped_out_chats_close_when_the_setting_hides_them() {
        let mut r = Rig::new(ChatsSetting::Every);
        r.prompt(Source::Hook, "alpha", "/glassbox on");
        for n in ["beta", "gamma"] {
            let path = format!("/t/{n}.jsonl");
            r.send(
                Source::Hook,
                n,
                "UserPromptSubmit",
                json!({"prompt": "Write the docs", "transcript_path": path}),
            );
        }
        let popped = [SessionKey::new("beta"), SessionKey::new("gamma")];
        r.chats.keep_shards(popped.clone());
        for k in &popped {
            assert!(r.chats.ensure_shard(k, &r.global));
        }
        while r.cmds.try_recv().is_ok() {}
        assert!(r.chats.take_closed().is_empty());

        r.chats.set_mode(ChatsSetting::TurnedOn);
        r.chats.settle(&r.global, r.ts);
        let mut closed = r.chats.take_closed();
        closed.sort();
        assert_eq!(closed, popped);
        // Work goes on in the chat still shown: nothing is rebuilt.
        for k in 0..5 {
            r.send(
                Source::Hook,
                "alpha",
                "PreToolUse",
                json!({"tool_name": "Bash", "tool_use_id": format!("t{k}")}),
            );
            r.chats.keep_shards([]);
        }
        assert_eq!(r.cmds.try_iter().count(), 0, "no transcript read again");
        assert!(r.chats.take_closed().is_empty());
        assert_eq!(r.keys(), ["alpha"]);
    }

    /// `/clear` in a watched chat: Claude Code ends its session and starts another in the same
    /// folder. The new one is shown in its place, in the main view and in its window.
    #[test]
    fn a_watched_chat_is_followed_through_clear() {
        for start_first in [false, true] {
            let mut r = Rig::new(ChatsSetting::TurnedOn);
            r.send(
                Source::Hook,
                "old",
                "UserPromptSubmit",
                json!({"prompt": "/glassbox on", "cwd": "/work/shop"}),
            );
            r.chats.keep_shards([SessionKey::new("old")]);
            // Pinned and renamed: the new session keeps both.
            assert!(r.chats.set_pinned(&SessionKey::new("old"), true));
            assert!(r.chats.set_nickname(&SessionKey::new("old"), "API work"));
            let end = json!({"reason": "clear", "cwd": "/work/shop"});
            let start = json!({"source": "clear", "cwd": "/work/shop"});
            if start_first {
                r.send(Source::Hook, "new", "SessionStart", start);
                r.send(Source::Hook, "old", "SessionEnd", end);
            } else {
                r.send(Source::Hook, "old", "SessionEnd", end);
                r.send(Source::Hook, "new", "SessionStart", start);
            }
            assert_eq!(r.keys(), ["new"], "start first: {start_first}");
            let rows = r.chats.list(&r.global, r.ts);
            assert!(rows[0].pinned, "still pinned");
            assert_eq!(rows[0].title, "API work", "still named");
            assert_eq!(r.chats.active().map(|k| k.as_str()), Some("new"));
            assert_eq!(r.chats.take_closed(), [SessionKey::new("old")]);
            assert_eq!(r.chats.take_moved(), [SessionKey::new("new")]);
            // Its work shows.
            r.send(
                Source::Hook,
                "new",
                "UserPromptSubmit",
                json!({"prompt": "Go on"}),
            );
            assert!(
                r.global
                    .events()
                    .iter()
                    .any(|e| e.session.as_str() == "new")
            );
        }
        // Another folder, or too late: not the same chat.
        let mut r = Rig::new(ChatsSetting::TurnedOn);
        r.prompt(Source::Hook, "old", "/glassbox on");
        r.send(
            Source::Hook,
            "old",
            "SessionEnd",
            json!({"reason": "clear"}),
        );
        r.send(
            Source::Hook,
            "other",
            "SessionStart",
            json!({"source": "clear"}),
        );
        assert_eq!(r.keys(), ["old"]);
        r.ts += crate::ingest::CLEAR_LINK_MS;
        r.send(
            Source::Hook,
            "late",
            "SessionStart",
            json!({"source": "clear", "cwd": "/work/old"}),
        );
        assert_eq!(
            r.keys(),
            ["old"],
            "the same folder, but its other half is gone"
        );
    }

    fn tool_event(key: &SessionKey, ts_ms: u64, id: &str, end: bool) -> Event {
        let kind = if end {
            EventKind::ToolEnd {
                id: id.into(),
                tool: "mcp__blender__render".into(),
                ok: true,
                output_preview: String::new(),
                duration_ms: None,
                detail: None,
            }
        } else {
            EventKind::ToolStart {
                id: id.into(),
                tool: "mcp__blender__render".into(),
                summary: String::new(),
                input: serde_json::Value::Null,
            }
        };
        Event::new(ts_ms, Origin::ClaudeCode, key.clone(), kind)
    }

    fn picture(key: &SessionKey, ts_ms: u64, call: &str, bytes: usize, tag: u8) -> Event {
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        b.resize(bytes.max(9), tag);
        Event::new(
            ts_ms,
            Origin::ClaudeCode,
            key.clone(),
            EventKind::Picture {
                id: call.into(),
                file: Some(format!("{tag}.png")),
                image: glassbox_core::pictures::Image::new(b).expect("png").into(),
            },
        )
    }

    fn shots(m: &Model) -> Vec<(String, u64)> {
        m.pictures()
            .iter()
            .map(|p| (p.call.clone(), p.ts_ms))
            .collect()
    }

    /// A chat's history has its calls but not the renders they saved: those are kept from the
    /// models that saw them live, but for what a clear cut.
    #[test]
    fn renders_outlive_a_backfill() {
        let (mut chats, mut global, _cmds, w) = watched_rig();
        for (at, id, tag) in [(1_000, "a", 1), (2_000, "b", 2)] {
            feed(&mut chats, &mut global, tool_event(&w, at, id, false));
            feed(&mut chats, &mut global, picture(&w, at + 9, id, 64, tag));
            feed(&mut chats, &mut global, tool_event(&w, at + 9, id, true));
        }
        let want = [("a".to_string(), 1_009), ("b".to_string(), 2_009)];
        assert_eq!(shots(chats.model_for(&w).expect("shard")), want);
        // The transcript's own times differ a little; "b" ended before it was read.
        let history = vec![
            tool_event(&w, 1_001, "a", false),
            tool_event(&w, 1_012, "a", true),
            tool_event(&w, 2_001, "b", false),
        ];
        chats.apply_fill(fill(&w, history.clone(), Vec::new()), &mut global);
        let m = chats.model_for(&w).expect("shard");
        assert_eq!(shots(m), want);
        let order: Vec<String> = kinds(m)
            .into_iter()
            .map(|k| {
                if k.starts_with("Picture") {
                    "picture".into()
                } else {
                    k
                }
            })
            .collect();
        assert_eq!(
            order,
            ["start a", "picture", "end a", "start b", "picture", "end b"]
        );
        assert_eq!(m.pictures()[0].file.as_deref(), Some("1.png"));
        // After a clear, only the later one.
        let mut events = history;
        let held = kept_pictures(&w, chats.model_for(&w), &global);
        put_pictures(&mut events, held, Some(1_500));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e.kind, EventKind::Picture { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn pictures_only_shards_hold_stay_in_their_budget() {
        let (mut chats, mut global, _cmds, _) = watched_rig();
        chats.set_mode(ChatsSetting::Every);
        let keys: Vec<SessionKey> = (0..6).map(|i| SessionKey::new(format!("c{i}"))).collect();
        let size = 3 * 1024 * 1024;
        for (i, k) in keys.iter().enumerate() {
            let at = 1_000 + i as u64;
            let tag = u8::try_from(i).expect("few");
            feed(&mut chats, &mut global, tool_event(k, at, "t", false));
            feed(&mut chats, &mut global, picture(k, at, "t", size, tag));
        }
        assert_eq!(global.pictures().len(), 2, "its own cap");
        let held: Vec<usize> = keys
            .iter()
            .map(|k| chats.model_for(k).map_or(0, |m| m.pictures().len()))
            .collect();
        // The two the global model still has cost nothing; of the others one fits.
        assert_eq!(held, [0, 0, 0, 1, 1, 1]);
        // A clear and its undo: what only the chat held comes back while it is held on to.
        for keep in [true, false] {
            let own = chats.own_pictures(&global);
            assert_eq!(own.len(), 1, "the one that fits");
            let own = keep.then_some(own);
            let copy = global.clone();
            global.clear();
            chats.clear();
            global = copy;
            assert!(chats.ensure_shard(&keys[3], &global));
            drop(own);
            let back = chats.model_for(&keys[3]).expect("shard").pictures().len();
            assert_eq!(back, usize::from(keep));
        }
    }

    /// The relay's copy is the one the global model keeps; the chat's own is not kept beside it.
    #[test]
    fn a_chat_shares_the_picture_the_global_model_keeps() {
        let (mut chats, mut global, _cmds, w) = watched_rig();
        let size = 5 * 1024 * 1024;
        feed(&mut chats, &mut global, tool_event(&w, 1_000, "a", false));
        let mut relay = picture(&SessionKey::new("proxy:blender"), 1_010, "r", size, 1);
        relay.origin = Origin::Proxy;
        feed(&mut chats, &mut global, relay);
        feed(&mut chats, &mut global, picture(&w, 1_020, "a", size, 1));
        let shard = chats.model_for(&w).expect("shard");
        assert_eq!(shots(shard), [("a".to_string(), 1_020)]);
        assert_eq!(shots(&global), [("a".to_string(), 1_020)]);
        assert!(Arc::ptr_eq(
            &shard.pictures()[0].image,
            &global.pictures()[0].image
        ));
        let then = shard.replay_until(shard.last_seq());
        assert_eq!(then.pictures().len(), 1, "a replay finds it too");
    }
}
