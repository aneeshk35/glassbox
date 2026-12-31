//! The ingest pipeline: IPC envelopes → chat gate → [`Normalizer`] → events for the UI thread.
//!
//! ```text
//! IPC accept/conn threads ─┐                     ┌─► UI thread (drains ≤ MAX_DRAIN_PER_FRAME)
//! OTLP receiver ───────────┼─► envelopes (8192) ─► ingest thread ─► messages (16384)
//! UI thread (commands) ────┘          ▲
//! backfill threads (≤ 2) ─────────────┘ results
//! ```
//!
//! Producers are never blocked: the IPC server and OTLP receiver use `try_send` and count drops.
//! The ingest thread may block on the bounded message channel when the UI falls behind; that
//! back-pressure only fills the envelope queue, which then drops new envelopes.
//!
//! Before normalising, each envelope passes the chat [`Gate`] (see [`crate::chats`]): a Claude
//! Code chat that is not turned on is only noted, never normalised; `/glassbox on|off` and the
//! `watch` control turn chats on and off. A chat turned on has its history read from its
//! transcript on a backfill thread ([`MAX_RUNNING_BACKFILLS`] at once); meanwhile its live
//! envelopes are also buffered (at most [`MAX_BUFFERED_ENVELOPES`] / [`MAX_BUFFERED_BYTES`]),
//! and when the backfill is done the chat's shard is sent as one [`ShardFill`]: the backfill,
//! then the buffered live envelopes it did not already have, normalised in that order by the
//! backfill's own normaliser. Messages keep their order, so live events after the fill come
//! after it. A failed backfill only ends the loading.
//!
//! A turned-on Codex chat also has its rollout followed ([`codex_live::LiveTail`]) for what only
//! the rollout records (web searches, messages, token use): read before each of the chat's hook
//! events is handled, and polled every second only while one of its turns is under way. A Codex
//! chat known by id alone (no hook or request named its rollout) has its rollout looked for on a
//! thread of its own (at most `MAX_FINDS` at once), since that walks the Codex folders: the
//! ingest thread never walks a folder. The result comes back with the backfills'; the chat shows
//! loading and its live envelopes are buffered meanwhile, as for a backfill.
//!
//! Before all that, a live hook envelope from an agent turned off under `[providers]` in
//! `config.toml` is dropped ([`provider_allowed`]: only its provider tag is read), and DeepSeek
//! Harness envelopes go through [`HarnessSessions`]: a child session's events become its parent
//! chat's, and a dsh chat idle for [`glassbox_core::deepseek::HARNESS_IDLE_CLOSE_MS`] is closed
//! (dsh sends no `SessionEnd`).
//!
//! The ingest thread sleeps until the earlier of the Codex poll (only while a followed Codex
//! chat is mid-turn) and the next dsh idle deadline (only while a dsh chat is open), see
//! [`next_wake`]. At idle it waits on its channels alone: nothing polls.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use glassbox_core::codex_live::{self, LiveTail};
use glassbox_core::deepseek::{HarnessSessions, Route};
use glassbox_core::event::{Event, SessionKey};
use glassbox_core::jump::ChatOrigin;
use glassbox_core::logs;
use glassbox_core::normalize::{FileReader, ImageReader, Normalizer};
use glassbox_core::pictures;
use glassbox_core::protocol::{ControlPayload, Envelope, Source};
use glassbox_core::provider::{BACKEND_KEY, PROVIDER_KEY, Provider};
use glassbox_core::redact::redact_title;
use glassbox_core::transcript::{self, Backfill};
use glassbox_core::watch::{self, ChatInfo};
use serde_json::Value;

use crate::chats::Gate;
use crate::settings::ChatsSetting;

/// Capacity of the envelope queue between IPC/OTLP threads and the ingest thread.
pub const ENVELOPE_QUEUE: usize = 8192;
/// Capacity of the message queue between the ingest thread and the UI thread.
pub const EVENT_QUEUE: usize = 16384;
/// Capacity of the command queue from the UI thread to the ingest thread.
pub const COMMAND_QUEUE: usize = 256;
/// Most messages the UI thread folds into the model per frame.
pub const MAX_DRAIN_PER_FRAME: usize = 4000;
/// Largest file the disk reader returns (the normaliser shows whole files after edits).
pub const MAX_DISK_READ_BYTES: u64 = 2 * 1024 * 1024;
/// Backfills reading a transcript at once; more wait their turn.
pub const MAX_RUNNING_BACKFILLS: usize = 2;
/// Backfills running or waiting at once; more are refused (the chat then shows live events only).
pub const MAX_BACKFILLS: usize = 16;
/// Most live envelopes buffered for one chat while its backfill runs (the oldest go first).
pub const MAX_BUFFERED_ENVELOPES: usize = 4_000;
/// Most payload bytes buffered for one chat while its backfill runs (the oldest go first).
pub const MAX_BUFFERED_BYTES: usize = 8 * 1024 * 1024;
/// Most chats remembered as backfilled this run (a repeated `/glassbox on` reads no history
/// again); beyond it the memory starts over.
const MAX_FILLED: usize = 256;
/// A watched chat's `/clear` (its session ends with reason `clear`) and the session Claude Code
/// starts for it (source `clear`, same folder) are linked when this close in time.
pub const CLEAR_LINK_MS: u64 = 10_000;
/// Most halves of a `/clear` waiting for their other half.
const MAX_CLEAR_NOTES: usize = 8;
/// Most chats remembered as going by another's title (see [`Pipeline::borrowed`]).
const MAX_BORROWED: usize = 64;
/// Most Codex rollouts looked for by id at once ([`Pipeline::start_find`]); more chats wait for
/// a hook that names theirs.
const MAX_FINDS: usize = 16;

/// What the ingest thread hands to the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum UiMsg {
    /// A normalised event to fold into the model.
    Event(Box<Event>),
    /// A second app instance asked us to come to the front.
    Focus,
    /// A control `reset` (clear everything).
    Reset,
    /// A chat was turned on or off.
    Chat(ChatMsg),
    /// A chat's history, read from its transcript (see the module docs).
    Shard(Box<ShardFill>),
    /// The backfill the UI asked for ([`IngestCmd::Backfill`]) buffers the chat's live events
    /// from here on: those that came before this message are not in its [`ShardFill`] (the UI
    /// keeps them, see [`crate::chats::Chats::backfilling`]). `fresh`: it started now; otherwise
    /// one was already running and its fill has every live event since it started.
    Backfilling { session: SessionKey, fresh: bool },
}

/// A chat turned on or off (by `/glassbox on|off`, the `watch` control or the app itself).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatMsg {
    /// Show the chat: make it the main view's chat and, with `focus`, bring the window forward.
    /// `loading`: its history is being read (a [`ShardFill`] follows). `auto`: turned on by
    /// auto-watch, not by the user: it gets a chip, but the main view keeps its chat.
    On {
        session: SessionKey,
        focus: bool,
        loading: bool,
        auto: bool,
    },
    /// Stop showing the chat.
    Off { session: SessionKey },
    /// `/clear` in a watched chat: Claude Code went on in a new session (`to`), which is shown in
    /// place of the old one (`from`, turned off). `loading`: its history is being read.
    Moved {
        from: SessionKey,
        to: SessionKey,
        loading: bool,
    },
}

/// A chat's shard, rebuilt from its transcript (see the module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct ShardFill {
    /// The chat.
    pub session: SessionKey,
    /// Its events: the backfilled history, then the live events that arrived meanwhile and were
    /// not already part of it.
    pub events: Vec<Event>,
    /// Where those live events start in `events` (the history comes before).
    pub live_at: usize,
    /// Its title (the transcript's own, else its first prompt); `None` when it has neither yet.
    pub title: Option<String>,
    /// False when the transcript could not be read (`events` is empty: keep what is shown).
    pub ok: bool,
    /// Older events left out (beyond the backfill's caps).
    pub dropped: usize,
}

/// What the UI thread asks of the ingest thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestCmd {
    /// Turn a chat on or off, as `glassbox chat on|off --session` does (`focus`: bring the window
    /// forward).
    Watch {
        session: String,
        on: bool,
        focus: bool,
    },
    /// Read a chat's history from its transcript (its shard is being rebuilt).
    Backfill {
        session: String,
        transcript_path: String,
    },
    /// Turn on a Codex chat found on disk (its rollout at `transcript_path`), as `$glassbox on`
    /// does; refused while Codex is off under `[providers]`.
    WatchCodex {
        session: String,
        transcript_path: String,
        cwd: Option<String>,
        backend: Option<String>,
    },
}

/// Wakes the UI thread (implemented with `egui::Context::request_repaint` in the app).
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Handle to the running ingest thread.
pub struct Ingest {
    /// Producers (IPC server, OTLP receiver) send envelopes here.
    pub envelopes: Sender<Envelope>,
    /// The UI thread drains this.
    pub messages: Receiver<UiMsg>,
    /// The UI thread's requests (watch, backfill).
    pub commands: Sender<IngestCmd>,
    /// The chat gate the ingest thread consults.
    pub gate: Arc<Gate>,
    _thread: Option<JoinHandle<()>>,
}

impl Ingest {
    /// Starts the ingest thread. `read_files` gates the disk reader at runtime; `gate` decides
    /// which chats are shown. `envelopes` is the envelope queue when producers were started
    /// before it (see [`envelope_queue`]); a new one otherwise.
    pub fn spawn(
        read_files: Arc<AtomicBool>,
        wake: Waker,
        gate: Arc<Gate>,
        envelopes: Option<(Sender<Envelope>, Receiver<Envelope>)>,
    ) -> Ingest {
        let (env_tx, env_rx) = envelopes.unwrap_or_else(envelope_queue);
        let (msg_tx, msg_rx) = bounded::<UiMsg>(EVENT_QUEUE);
        let (cmd_tx, cmd_rx) = bounded::<IngestCmd>(COMMAND_QUEUE);
        let normalizer = Normalizer::new()
            .with_image_reader(image_reader(Arc::clone(&read_files)))
            .with_file_reader(disk_reader(read_files));
        let pipeline = Pipeline::new(normalizer, Arc::clone(&gate));
        let thread = std::thread::Builder::new()
            .name("glassbox-ingest".into())
            .spawn(move || run_ingest(pipeline, &env_rx, &cmd_rx, &msg_tx, &wake))
            .map_err(|e| log::error!("cannot start ingest thread: {e}"))
            .ok();
        Ingest {
            envelopes: env_tx,
            messages: msg_rx,
            commands: cmd_tx,
            gate,
            _thread: thread,
        }
    }
}

/// A new envelope queue (producers to the ingest thread), [`ENVELOPE_QUEUE`] deep.
pub fn envelope_queue() -> (Sender<Envelope>, Receiver<Envelope>) {
    bounded::<Envelope>(ENVELOPE_QUEUE)
}

/// Builds the file reader handed to the normaliser: reads a regular file of at most
/// [`MAX_DISK_READ_BYTES`] that is valid UTF-8, only while `enabled` is set.
pub fn disk_reader(enabled: Arc<AtomicBool>) -> FileReader {
    Box::new(move |path: &str| {
        if !enabled.load(Ordering::Relaxed) {
            return None;
        }
        read_text_file_limited(Path::new(path), MAX_DISK_READ_BYTES)
    })
}

/// Builds the reader of the images a Blender call saves: a regular file of at most
/// [`pictures::MAX_IMAGE_BYTES`] written at or after the given time, only while `enabled` is set.
pub fn image_reader(enabled: Arc<AtomicBool>) -> ImageReader {
    Box::new(move |path: &str, since_ms: u64| {
        if !enabled.load(Ordering::Relaxed) {
            return None;
        }
        let path = Path::new(path);
        let written = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        if written.as_millis() < u128::from(since_ms) {
            return None;
        }
        read_file_limited(path, pictures::MAX_IMAGE_BYTES as u64)
    })
}

/// Reads `path` if it is a regular file no larger than `max` bytes and valid UTF-8.
pub fn read_text_file_limited(path: &Path, max: u64) -> Option<String> {
    String::from_utf8(read_file_limited(path, max)?).ok()
}

/// Reads `path` if it is a regular file no larger than `max` bytes.
fn read_file_limited(path: &Path, max: u64) -> Option<Vec<u8>> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    // `take` guards against the file growing between `metadata` and `read`.
    file.take(max + 1).read_to_end(&mut buf).ok()?;
    if u64::try_from(buf.len()).unwrap_or(u64::MAX) > max {
        return None;
    }
    Some(buf)
}

/// How long the ingest thread may sleep before it has something to do without a message: until
/// the followed Codex chats are polled (`live_every`, their poll interval while one is mid-turn,
/// `since_poll` after the last poll) or the next DeepSeek Harness chat goes idle (`idle_at`, ms
/// since the Unix epoch, against `now_ms`), whichever is first. `None` when neither is pending:
/// the thread then waits on its channels alone.
fn next_wake(
    live_every: Option<Duration>,
    since_poll: Duration,
    idle_at: Option<u64>,
    now_ms: u64,
) -> Option<Duration> {
    let live = live_every.map(|every| every.saturating_sub(since_poll));
    let idle = idle_at.map(|at| Duration::from_millis(at.saturating_sub(now_ms)));
    match (live, idle) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn run_ingest(
    mut pipeline: Pipeline,
    env_rx: &Receiver<Envelope>,
    cmd_rx: &Receiver<IngestCmd>,
    msg_tx: &Sender<UiMsg>,
    wake: &Waker,
) {
    let done_rx = pipeline.done_rx.clone();
    let mut last_poll = Instant::now();
    loop {
        // One timer: the earlier of the Codex mid-turn poll and the dsh idle deadline; none at
        // idle, when only the channels wake the thread.
        let timer = match next_wake(
            pipeline.live_wait(),
            last_poll.elapsed(),
            pipeline.idle_deadline(),
            glassbox_core::now_ms(),
        ) {
            Some(wait) => crossbeam_channel::after(wait),
            None => crossbeam_channel::never(),
        };
        let revision = pipeline.gate.revision();
        let mut sent = 0usize;
        let mut send = |msgs: Vec<UiMsg>| -> bool {
            for msg in msgs {
                // The UI is woken only after a batch; one that fills the queue would otherwise
                // wait for a frame nothing asked for.
                if msg_tx.is_full() {
                    wake();
                }
                if msg_tx.send(msg).is_err() {
                    return false; // UI gone: shut down.
                }
                sent += 1;
            }
            true
        };
        crossbeam_channel::select! {
            recv(timer) -> _ => {
                // The timer may be the dsh deadline's: poll Codex only when its turn is due.
                if pipeline.live_wait().is_some_and(|every| last_poll.elapsed() >= every) {
                    last_poll = Instant::now();
                    if !send(pipeline.poll_live()) {
                        return;
                    }
                }
            }
            recv(env_rx) -> first => {
                let Ok(first) = first else { return };
                let mut pending = Some(first);
                // Process whatever is queued, then wake the UI once per batch.
                let mut batch = 0usize;
                while let Some(env) = pending.take().or_else(|| env_rx.try_recv().ok()) {
                    if !send(pipeline.handle(&env)) {
                        return;
                    }
                    batch += 1;
                    if batch >= 256 {
                        break;
                    }
                }
            }
            recv(cmd_rx) -> cmd => {
                let Ok(cmd) = cmd else { return };
                if !send(pipeline.command(cmd)) {
                    return;
                }
            }
            recv(done_rx) -> done => {
                if let Ok(done) = done
                    && !send(pipeline.finish_backfill(done))
                {
                    return;
                }
            }
        }
        // Whatever woke the thread, close the dsh chats that went idle.
        if !send(pipeline.expire_idle(glassbox_core::now_ms())) {
            return;
        }
        // Chats that are not shown cost the UI no frames: wake it only for news.
        if sent > 0 || pipeline.gate.revision() != revision {
            wake();
        }
    }
}

/// Turns one envelope into UI messages, without the chat gate (tests, and models built outside
/// the app). Control envelopes are handled here (never normalised); `watch` needs the gate and
/// gives nothing.
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "models built outside the app (tests)")
)]
pub fn process_envelope(normalizer: &mut Normalizer, env: &Envelope) -> Vec<UiMsg> {
    if env.src == Source::Control {
        return match serde_json::from_value::<ControlPayload>(env.payload.clone()) {
            Ok(ControlPayload::Focus) => vec![UiMsg::Focus],
            Ok(ControlPayload::Reset) => vec![UiMsg::Reset],
            Ok(ControlPayload::Ping | ControlPayload::Watch { .. }) => Vec::new(),
            Err(e) => {
                log::debug!("ignoring malformed control payload: {e}");
                Vec::new()
            }
        };
    }
    normalize_guarded(normalizer, env)
        .into_iter()
        .map(|e| UiMsg::Event(Box::new(e)))
        .collect()
}

/// Normalises `env`; a panic in the normaliser (it promises not to) drops the envelope instead
/// of taking the pipeline down.
fn normalize_guarded(normalizer: &mut Normalizer, env: &Envelope) -> Vec<Event> {
    let result = glassbox_core::panic_guard::catch(std::panic::AssertUnwindSafe(|| {
        normalizer.normalize(env)
    }));
    result.unwrap_or_else(|_| {
        log::error!("normaliser panicked on a {:?} envelope; dropped", env.src);
        Vec::new()
    })
}

// -------------------------------------------------------------------------------------------------
// The pipeline
// -------------------------------------------------------------------------------------------------

/// What a request to turn a chat on says of it (each `None`: as it was seen).
#[derive(Clone, Copy, Debug, Default)]
struct Known<'a> {
    /// Its working directory.
    cwd: Option<&'a str>,
    /// Its transcript (or other session log).
    transcript_path: Option<&'a str>,
    /// Its agent, and the backend when named.
    agent: Option<(Provider, Option<&'a str>)>,
}

/// A backfill running or waiting, and the live envelopes of its chat buffered meanwhile.
struct Job {
    generation: u64,
    transcript_path: String,
    /// The chat's agent, whose log adapter reads its history.
    provider: Provider,
    /// The model backend the chat runs on, when known: its history is tagged with it.
    backend: Option<String>,
    buffer: VecDeque<(Envelope, usize)>,
    bytes: usize,
    /// Buffered envelopes dropped beyond the caps.
    overflow: usize,
}

impl Job {
    fn buffer(&mut self, env: &Envelope) {
        let size = env.payload.to_string().len();
        self.buffer.push_back((env.clone(), size));
        self.bytes = self.bytes.saturating_add(size);
        while self.buffer.len() > MAX_BUFFERED_ENVELOPES
            || (self.bytes > MAX_BUFFERED_BYTES && self.buffer.len() > 1)
        {
            if let Some((_, n)) = self.buffer.pop_front() {
                self.bytes = self.bytes.saturating_sub(n);
                self.overflow += 1;
            }
        }
    }
}

/// A backfill's result, or a Codex chat's rollout looked for by id, from its thread.
pub struct BackfillDone {
    session: String,
    generation: u64,
    result: Done,
}

/// What a thread of [`BackfillDone`] did.
enum Done {
    /// The backfill (its envelopes taken: only its dedupe index is left), its events, and the
    /// normaliser that made them (it goes on with the buffered live envelopes). `None`: failed.
    History(Option<Box<(Backfill, Vec<Event>, Normalizer)>>),
    /// The Codex chat's rollout, found by its id (`None`: none), see [`Pipeline::start_find`].
    Found(Option<std::path::PathBuf>),
}

/// A Codex chat's rollout being looked for by id ([`Pipeline::start_find`]).
struct Find {
    generation: u64,
    /// Its history is read once it is found (the chat was turned on and shows it loading).
    backfill: bool,
}

/// Half of a `/clear` (see [`Pipeline::follow_clear`]).
struct ClearNote {
    session: String,
    cwd: String,
    ts_ms: u64,
    /// The watched chat's session ended (else: a new session started).
    ended: bool,
}

/// What [`Pipeline::admit`] decided for a chat's envelope.
enum Admit {
    Pass,
    Drop,
    /// A new chat while auto-watch is on: turn it on (as `/glassbox on` would), then pass.
    TurnOn,
}

/// The ingest thread's work, one envelope or command at a time (see the module docs). Pure
/// apart from the backfill threads it starts, so tests drive it directly.
pub struct Pipeline {
    normalizer: Normalizer,
    gate: Arc<Gate>,
    jobs: HashMap<String, Job>,
    /// Chats whose backfill waits for a free thread, in order.
    queue: VecDeque<String>,
    running: usize,
    next_gen: u64,
    done_tx: Sender<BackfillDone>,
    done_rx: Receiver<BackfillDone>,
    /// Chats whose history a backfill brought this run (at most [`MAX_FILLED`]).
    filled: HashSet<String>,
    /// Halves of a `/clear` waiting for the other (at most [`MAX_CLEAR_NOTES`]).
    clears: VecDeque<ClearNote>,
    /// Chats shown under the title of the one they took over from (see
    /// [`Pipeline::move_watch`]) until they have their own (at most [`MAX_BORROWED`]).
    borrowed: HashSet<String>,
    /// The rollouts of turned-on Codex chats being followed.
    live: LiveTail,
    /// Codex chats whose rollout a thread looks for by id (at most [`MAX_FINDS`]).
    finds: HashMap<String, Find>,
    /// Codex chats' backends, read once from their rollouts (at most [`MAX_CODEX_BACKENDS`]).
    codex_backends: HashMap<String, Option<String>>,
    /// DeepSeek Harness chats: child sessions and idle closing (see the module docs).
    harness: HarnessSessions,
}

/// Whether `env` comes from an agent turned on under `[providers]` in `config.toml`. Only a live
/// hook payload's provider tag is read (absent: Claude Code); every other envelope passes.
pub fn provider_allowed(gate: &Gate, env: &Envelope) -> bool {
    if env.src != Source::Hook {
        return true;
    }
    let provider = env
        .payload
        .get(PROVIDER_KEY)
        .and_then(Value::as_str)
        .and_then(Provider::from_wire)
        .unwrap_or_default();
    gate.provider_enabled(provider)
}

/// Most Codex chats whose backend [`Pipeline`] remembers.
const MAX_CODEX_BACKENDS: usize = 256;

impl Pipeline {
    /// A pipeline normalising with `normalizer` behind `gate`.
    pub fn new(normalizer: Normalizer, gate: Arc<Gate>) -> Pipeline {
        let (done_tx, done_rx) = unbounded();
        Pipeline {
            normalizer,
            gate,
            jobs: HashMap::new(),
            queue: VecDeque::new(),
            running: 0,
            next_gen: 1,
            done_tx,
            done_rx,
            filled: HashSet::new(),
            clears: VecDeque::new(),
            borrowed: HashSet::new(),
            live: LiveTail::default(),
            finds: HashMap::new(),
            codex_backends: HashMap::new(),
            harness: HarnessSessions::new(),
        }
    }

    /// When the next DeepSeek Harness chat goes idle, ms since the Unix epoch; `None` while none
    /// is open (nothing to wake for).
    pub fn idle_deadline(&self) -> Option<u64> {
        self.harness.next_deadline()
    }

    /// Closes the DeepSeek Harness chats idle at `now_ms` (the app's clock): each gets a
    /// `SessionEnd`, handled like a live one.
    pub fn expire_idle(&mut self, now_ms: u64) -> Vec<UiMsg> {
        if self.harness.next_deadline().is_none_or(|at| at > now_ms) {
            return Vec::new();
        }
        let ends = self.harness.expire(now_ms);
        ends.iter().flat_map(|env| self.handle(env)).collect()
    }

    /// The backend of the Codex chat a hook payload names but does not say the backend of
    /// (Codex's hooks never do): read from its rollout's first line, once per chat.
    fn codex_backend(&mut self, info: &ChatInfo<'_>, env: &Envelope) -> Option<String> {
        if info.provider != Provider::Codex
            || info.backend.is_some()
            || !codex_live::is_codex_hook(&env.payload)
        {
            return None;
        }
        if let Some(b) = self.codex_backends.get(info.session) {
            return b.clone();
        }
        let found = glassbox_core::codex::rollout_backend(Path::new(info.transcript_path?))?;
        if self.codex_backends.len() >= MAX_CODEX_BACKENDS {
            self.codex_backends.clear();
        }
        self.codex_backends
            .insert(info.session.to_string(), found.clone());
        found
    }

    /// Reads Codex chats' rollouts with `logs` (tests: a temporary Codex home).
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "tests point the pipeline at a temporary Codex home"
        )
    )]
    pub fn set_codex_logs(&mut self, logs: glassbox_core::codex::CodexLogs) {
        self.live = LiveTail::new(logs);
    }

    /// How long until the followed Codex chats are polled; `None` when none is mid-turn.
    pub fn live_wait(&self) -> Option<Duration> {
        self.live.poll_interval()
    }

    /// Reads what the followed Codex chats' rollouts added (see [`codex_live`]).
    pub fn poll_live(&mut self) -> Vec<UiMsg> {
        let mut out = Vec::new();
        for env in self.live.poll(glassbox_core::now_ms()) {
            let Some(session) = env
                .payload
                .get("session_id")
                .and_then(Value::as_str)
                .map(str::to_string)
            else {
                continue;
            };
            if !self.gate.lock().watched().contains(&session) {
                self.live.forget(&session);
                continue;
            }
            // Codex turned off under `[providers]` while a turn was under way: its hooks are
            // dropped now, `Stop` included, so stop polling its rollout (a hook after it is
            // turned back on follows the rollout again).
            if !provider_allowed(&self.gate, &env) {
                self.live.forget(&session);
                continue;
            }
            self.pass(Some(&session), &env, &mut out);
        }
        out
    }

    /// Buffers `env` for its chat's backfill when one runs, and normalises it into `out`.
    fn pass(&mut self, session: Option<&str>, env: &Envelope, out: &mut Vec<UiMsg>) {
        if let Some(session) = session
            && let Some(job) = self.jobs.get_mut(session)
        {
            job.buffer(env);
        }
        let events = normalize_guarded(&mut self.normalizer, env);
        let g = self.gate.lock();
        out.extend(
            events
                .into_iter()
                .filter(|e| g.shows_event(e))
                .map(|e| UiMsg::Event(Box::new(e))),
        );
    }

    /// Where finished backfills arrive (hand each to [`Pipeline::finish_backfill`]).
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "tests drive the pipeline by hand")
    )]
    pub fn backfills(&self) -> &Receiver<BackfillDone> {
        &self.done_rx
    }

    /// Backfills running or waiting.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "tests drive the pipeline by hand")
    )]
    pub fn backfills_pending(&self) -> usize {
        self.jobs.len()
    }

    /// Turns one envelope into UI messages.
    pub fn handle(&mut self, env: &Envelope) -> Vec<UiMsg> {
        if env.src == Source::Control {
            return self.control(env);
        }
        if !provider_allowed(&self.gate, env) {
            return Vec::new();
        }
        let routed;
        let env = match self.harness.route(env) {
            Route::Keep => env,
            Route::Drop => return Vec::new(),
            Route::Replace(e) => {
                routed = e;
                &routed
            }
        };
        let mut out = Vec::new();
        let mut chat = watch::chat_info(env).map(|info| (info.session.to_string(), info));
        // A Codex chat's backend is in its rollout, not its hooks: so the chat lists and the
        // history name it before the chat is turned on.
        let backend = chat
            .as_ref()
            .and_then(|(_, info)| self.codex_backend(info, env));
        if let Some((_, info)) = &mut chat
            && backend.is_some()
        {
            info.backend = backend.as_deref();
        }
        if let Some((session, _)) = &chat
            && env.src == Source::Hook
            && let Some(origin) = ChatOrigin::of_payload(&env.payload)
        {
            self.gate.lock().note_origin(session, origin);
        }
        if let Some((session, info)) = &chat {
            let opt_in = watch::needs_opt_in(env);
            if let Some((cmd, _)) = watch::chat_command(env) {
                let cwd = info.cwd.map(str::to_string);
                let path = info.transcript_path.map(str::to_string);
                out.extend(self.turn(
                    session,
                    cmd.is_on(),
                    true,
                    opt_in,
                    Known {
                        cwd: cwd.as_deref(),
                        transcript_path: path.as_deref(),
                        agent: Some((info.provider, info.backend)),
                    },
                    env.ts_ms,
                ));
                if !cmd.is_on() {
                    // The chat is no longer shown: not even its `/glassbox off`.
                    return out;
                }
            } else {
                if opt_in {
                    out.extend(self.follow_clear(env, info));
                }
                match self.admit(info, opt_in, env.ts_ms) {
                    Admit::Drop => return out,
                    Admit::Pass => {}
                    Admit::TurnOn => {
                        let cwd = info.cwd.map(str::to_string);
                        let path = info.transcript_path.map(str::to_string);
                        let mut on = self.turn(
                            session,
                            true,
                            false,
                            true,
                            Known {
                                cwd: cwd.as_deref(),
                                transcript_path: path.as_deref(),
                                agent: Some((info.provider, info.backend)),
                            },
                            env.ts_ms,
                        );
                        // Nobody asked to look at it: it must not take over the main view.
                        for m in &mut on {
                            if let UiMsg::Chat(ChatMsg::On { auto, .. }) = m {
                                *auto = true;
                            }
                        }
                        out.extend(on);
                    }
                }
                if opt_in {
                    self.name_by_prompt(info);
                }
            }
        }
        // A turned-on Codex chat: what its rollout added first, and a tool event both report
        // once.
        if let Some((session, info)) = &chat
            && info.provider == Provider::Codex
            && codex_live::is_codex_hook(&env.payload)
            && watch::chat_command(env).is_none()
            && self.gate.lock().watched().contains(session)
        {
            let merged = self
                .live
                .on_hook(session, &env.payload, glassbox_core::now_ms());
            // Followed without a rollout: it is looked for on another thread.
            if self.live.wants_rollout(session) {
                self.start_find(session, false);
            }
            for log_env in &merged.before {
                self.pass(Some(session), log_env, &mut out);
            }
            if merged.drop_hook {
                return out;
            }
        }
        self.pass(chat.as_ref().map(|(s, _)| s.as_str()), env, &mut out);
        out
    }

    /// Decides a chat's envelope that is not a command (see [`crate::chats`]).
    fn admit(&mut self, info: &ChatInfo<'_>, opt_in: bool, ts_ms: u64) -> Admit {
        let mut g = self.gate.lock();
        let s = info.session;
        if !opt_in {
            // Demo and replay chats are shown as they come, unless turned off.
            if g.is_hidden(s) {
                return Admit::Drop;
            }
            if g.note_auto(s) {
                drop(g);
                self.gate.bump();
            }
            return Admit::Pass;
        }
        g.mark_hook_seen();
        if g.watched().contains(s) {
            let had_path = g
                .watched()
                .get(s)
                .is_some_and(|e| e.transcript_path.is_some());
            g.watched_mut().touch(s, ts_ms);
            g.mark_touched();
            let mut changed = g
                .watched_mut()
                .set_info(s, info.cwd, info.transcript_path, None);
            changed |= g.watched_mut().set_provider(s, info.provider, info.backend);
            if changed {
                g.mark_watch_dirty();
            }
            drop(g);
            if changed {
                self.gate.bump();
            }
            // A chat turned on before its transcript was known (`glassbox chat on --session`)
            // gets its history as soon as it is.
            if !had_path && let Some(p) = info.transcript_path {
                self.start_backfill(s, p);
            }
            return Admit::Pass;
        }
        let every = g.mode() == ChatsSetting::Every;
        // Auto-watch: a chat's first start or prompt, never seen before, is turned on by itself.
        // A chat the user turned off stays off: the watch list remembers it (saved, so after a
        // restart too, when nothing is "seen" yet).
        let new_chat = matches!(info.event, "SessionStart" | "UserPromptSubmit")
            && !info.in_subagent
            && !every
            && !g.is_hidden(s)
            && !g.watched().is_off(s)
            && g.seen().get(s).is_none();
        if new_chat && self.gate.auto_watch() {
            return Admit::TurnOn;
        }
        let shown = every && !g.is_hidden(s);
        // Seen chats are the ones `glassbox chat on` and the "Show" buttons can turn on; under
        // "every chat" they are shown all the same.
        let changed = g.note_seen(info, ts_ms);
        drop(g);
        if changed {
            self.gate.bump();
        }
        if shown { Admit::Pass } else { Admit::Drop }
    }

    /// Names a watched chat after its first prompt, as reading its history would: a chat turned
    /// on before it had any is not read again until it is opened after a restart, and would go by
    /// its folder's name until then. A chat that has a name keeps it.
    fn name_by_prompt(&mut self, info: &ChatInfo<'_>) {
        // Masked before it is clipped: a secret cut short may no longer look like one.
        let title = info
            .prompt
            .filter(|_| !info.in_subagent)
            .and_then(|p| watch::chat_title(None, Some(&redact_title(p)), None));
        let Some(title) = title else {
            return;
        };
        let borrowed = self.borrowed.remove(info.session);
        let mut g = self.gate.lock();
        let w = g.watched_mut();
        if (borrowed || w.is_unnamed(info.session))
            && w.set_info(info.session, None, None, Some(&title))
        {
            g.mark_watch_dirty();
            drop(g);
            self.gate.bump();
        }
    }

    /// Follows a watched chat through `/clear`: Claude Code ends its session (reason `clear`) and
    /// starts a new one (source `clear`) in the same folder. Whichever half comes second (they
    /// come from separate hook processes) within [`CLEAR_LINK_MS`] of the other moves the watch
    /// to the new session ([`ChatMsg::Moved`]).
    fn follow_clear(&mut self, env: &Envelope, info: &ChatInfo<'_>) -> Vec<UiMsg> {
        let field = |k: &str| env.payload.get(k).and_then(Value::as_str);
        let ended = info.event == "SessionEnd" && field("reason") == Some("clear");
        let started = info.event == "SessionStart" && field("source") == Some("clear");
        let Some(cwd) = info.cwd.filter(|_| ended || started) else {
            return Vec::new();
        };
        if self.gate.lock().watched().contains(info.session) != ended {
            // Only a watched chat's end, and a new session not shown yet, take part.
            return Vec::new();
        }
        let ts = env.ts_ms;
        self.clears
            .retain(|c| c.ts_ms.abs_diff(ts) <= CLEAR_LINK_MS && c.session != info.session);
        let other = self
            .clears
            .iter()
            .position(|c| c.ended != ended && c.cwd == cwd);
        let Some(other) = other.and_then(|i| self.clears.remove(i)) else {
            if self.clears.len() >= MAX_CLEAR_NOTES {
                self.clears.pop_front();
            }
            self.clears.push_back(ClearNote {
                session: info.session.to_string(),
                cwd: cwd.to_string(),
                ts_ms: ts,
                ended,
            });
            return Vec::new();
        };
        if ended {
            // The new session started first: it knew its own folder, transcript and agent.
            let (path, cwd, agent) = {
                let g = self.gate.lock();
                let seen = g.seen().get(&other.session);
                (
                    seen.and_then(|c| c.transcript_path.clone()),
                    seen.and_then(|c| c.cwd.clone()),
                    seen.map(|c| (c.provider, c.backend.clone())),
                )
            };
            let known = Known {
                cwd: cwd.as_deref(),
                transcript_path: path.as_deref(),
                agent: agent.as_ref().map(|(p, b)| (*p, b.as_deref())),
            };
            self.move_watch(info.session, &other.session, known, ts)
        } else {
            let known = Known {
                cwd: info.cwd,
                transcript_path: info.transcript_path,
                agent: Some((info.provider, info.backend)),
            };
            self.move_watch(&other.session, info.session, known, ts)
        }
    }

    /// Shows `to` in place of `from` (see [`Pipeline::follow_clear`]): `from` is turned off,
    /// `to` on (with `from`'s title until its first prompt or its own history names it, `from`'s
    /// agent unless `known` says, and `from`'s pin and nickname).
    fn move_watch(&mut self, from: &str, to: &str, known: Known<'_>, ts_ms: u64) -> Vec<UiMsg> {
        let (title, agent, pinned, nickname) = self.gate.lock().watched().get(from).map_or_else(
            || (None, None, false, None),
            |e| {
                (
                    e.title.clone(),
                    Some((e.provider, e.backend.clone())),
                    e.pinned,
                    e.nickname.clone(),
                )
            },
        );
        let off = self.turn(from, false, false, true, Known::default(), ts_ms);
        let known = Known {
            agent: known
                .agent
                .or_else(|| agent.as_ref().map(|(p, b)| (*p, b.as_deref()))),
            ..known
        };
        let on = self.turn(to, true, false, true, known, ts_ms);
        let Some(UiMsg::Chat(ChatMsg::On { loading, .. })) = on.first() else {
            return off;
        };
        let loading = *loading;
        self.borrowed.remove(from);
        // One that started first may have been named by its first prompt meanwhile.
        let title = title.filter(|_| self.gate.lock().watched().is_unnamed(to));
        if title.is_some() {
            if self.borrowed.len() >= MAX_BORROWED {
                self.borrowed.clear();
            }
            self.borrowed.insert(to.to_string());
        }
        {
            let mut g = self.gate.lock();
            let w = g.watched_mut();
            let mut dirty = title.is_some_and(|t| w.set_info(to, None, None, Some(&t)));
            dirty |= w.set_pinned(to, pinned);
            dirty |= nickname.is_some_and(|n| w.set_nickname(to, &n));
            if dirty {
                g.mark_watch_dirty();
            }
        }
        vec![UiMsg::Chat(ChatMsg::Moved {
            from: SessionKey::new(from),
            to: SessionKey::new(to),
            loading,
        })]
    }

    /// Turns `session` on or off. `opt_in`: an agent chat (it goes on the watch list);
    /// otherwise a chat shown without the list (demo, replay), which is only hidden or shown
    /// again. `known` is what the request says of the chat; the rest comes from when it was seen.
    fn turn(
        &mut self,
        session: &str,
        on: bool,
        focus: bool,
        opt_in: bool,
        known: Known<'_>,
        ts_ms: u64,
    ) -> Vec<UiMsg> {
        let key = SessionKey::new(session);
        let mut g = self.gate.lock();
        if on {
            g.unhide(session);
            let mut path = None;
            let mut follow_codex = false;
            // Turned on again while shown, its history already read this run: the chat only
            // comes forward (a new backfill would replace what its shard got from hooks alone).
            let again = g.watched().contains(session) && self.filled.contains(session);
            if opt_in {
                let seen = g.seen_mut().remove(session);
                if g.watched_mut().watch(session, ts_ms).is_none() {
                    return Vec::new();
                }
                let cwd = known.cwd.or(seen.as_ref().and_then(|c| c.cwd.as_deref()));
                let transcript = known
                    .transcript_path
                    .or(seen.as_ref().and_then(|c| c.transcript_path.as_deref()));
                // Its agent, before the backfill picks the log adapter by it.
                let agent = known
                    .agent
                    .or_else(|| seen.as_ref().map(|c| (c.provider, c.backend.as_deref())));
                if let Some((provider, backend)) = agent {
                    g.watched_mut().set_provider(session, provider, backend);
                }
                // Until its history names it, the chat goes by the prompt it was listed with
                // (as the "Show" button that turned it on did).
                let title = seen
                    .as_ref()
                    .and_then(|c| c.last_prompt.as_deref())
                    .filter(|p| glassbox_core::chat_cmd::parse(p).is_none());
                g.watched_mut().set_info(session, cwd, transcript, title);
                g.mark_watch_dirty();
                path = g
                    .watched()
                    .get(session)
                    .and_then(|e| e.transcript_path.clone());
                follow_codex = g
                    .watched()
                    .get(session)
                    .is_some_and(|e| e.provider == Provider::Codex);
            } else {
                g.note_auto(session);
            }
            drop(g);
            // Its rollout is followed from now (history is the backfill's), and its subagents'.
            // A Codex chat known by id alone: its rollout is looked for by name on another
            // thread (a walk of the Codex folders), then followed and its history read.
            let finding = follow_codex && path.is_none() && self.start_find(session, !again);
            if follow_codex {
                self.live.follow(
                    session,
                    path.as_deref().map(Path::new),
                    glassbox_core::now_ms(),
                );
                if finding {
                    // Looked for already.
                    self.live.wants_rollout(session);
                }
            }
            self.gate.bump();
            let loading =
                !again && (finding || path.is_some_and(|p| self.start_backfill(session, &p)));
            vec![UiMsg::Chat(ChatMsg::On {
                session: key,
                focus,
                loading,
                auto: false,
            })]
        } else {
            // An agent chat is remembered as turned off (auto-watch leaves it alone).
            let (entry, changed) = if opt_in {
                g.watched_mut().turn_off(session, ts_ms)
            } else {
                let entry = g.watched_mut().unwatch(session);
                let changed = entry.is_some();
                (entry, changed)
            };
            if changed {
                g.mark_watch_dirty();
            }
            if !opt_in || g.mode() == ChatsSetting::Every {
                g.hide(session);
            }
            if let Some(e) = &entry {
                // It can be turned on again from the app.
                let info = ChatInfo {
                    session,
                    event: "UserPromptSubmit",
                    cwd: e.cwd.as_deref(),
                    transcript_path: e.transcript_path.as_deref(),
                    prompt: None,
                    in_subagent: false,
                    provider: e.provider,
                    backend: e.backend.as_deref(),
                };
                g.note_seen(&info, ts_ms);
            }
            drop(g);
            self.gate.bump();
            self.cancel_backfill(session);
            self.finds.remove(session);
            self.filled.remove(session);
            self.live.forget(session);
            vec![UiMsg::Chat(ChatMsg::Off { session: key })]
        }
    }

    fn control(&mut self, env: &Envelope) -> Vec<UiMsg> {
        match serde_json::from_value::<ControlPayload>(env.payload.clone()) {
            Ok(ControlPayload::Focus) => vec![UiMsg::Focus],
            Ok(ControlPayload::Reset) => {
                // Results of backfills under way are of the old models: drop them.
                self.jobs.clear();
                self.queue.clear();
                self.finds.clear();
                self.filled.clear();
                vec![UiMsg::Reset]
            }
            Ok(ControlPayload::Ping) => Vec::new(),
            Ok(ControlPayload::Watch { session, on }) => {
                let target = match session {
                    Some(s) => Some(s),
                    None => {
                        let g = self.gate.lock();
                        watch::watch_target(on, g.watched(), g.seen()).map(str::to_string)
                    }
                };
                match target {
                    Some(s) => self.command(IngestCmd::Watch {
                        session: s,
                        on,
                        focus: on,
                    }),
                    None => {
                        log::info!(
                            "glassbox chat {}: no chat to turn",
                            if on { "on" } else { "off" }
                        );
                        Vec::new()
                    }
                }
            }
            Err(e) => {
                log::debug!("ignoring malformed control payload: {e}");
                Vec::new()
            }
        }
    }

    /// Carries out a request of the UI thread (or of the `watch` control).
    pub fn command(&mut self, cmd: IngestCmd) -> Vec<UiMsg> {
        match cmd {
            IngestCmd::Watch { session, on, focus } => {
                if session.is_empty() || session.len() > watch::MAX_SESSION_BYTES {
                    return Vec::new();
                }
                // A chat shown without the list stays so; any other is a Claude Code chat.
                let auto = self.gate.lock().is_auto(&session);
                self.turn(
                    &session,
                    on,
                    focus,
                    !auto,
                    Known::default(),
                    glassbox_core::now_ms(),
                )
            }
            IngestCmd::WatchCodex {
                session,
                transcript_path,
                cwd,
                backend,
            } => {
                if session.is_empty()
                    || session.len() > watch::MAX_SESSION_BYTES
                    || !self.gate.provider_enabled(Provider::Codex)
                {
                    return Vec::new();
                }
                let known = Known {
                    cwd: cwd.as_deref(),
                    transcript_path: Some(transcript_path.as_str()),
                    agent: Some((Provider::Codex, backend.as_deref())),
                };
                self.turn(&session, true, false, true, known, glassbox_core::now_ms())
            }
            IngestCmd::Backfill {
                session,
                transcript_path,
            } => {
                let fresh = !self.jobs.contains_key(&session);
                if self.start_backfill(&session, &transcript_path) {
                    vec![UiMsg::Backfilling {
                        session: SessionKey::new(session),
                        fresh,
                    }]
                } else {
                    vec![UiMsg::Shard(Box::new(ShardFill {
                        session: SessionKey::new(session),
                        events: Vec::new(),
                        live_at: 0,
                        title: None,
                        ok: false,
                        dropped: 0,
                    }))]
                }
            }
        }
    }

    /// Starts (or queues) a backfill of `session` from `transcript_path`; its live envelopes are
    /// buffered from now on. True when one runs or waits for it.
    fn start_backfill(&mut self, session: &str, transcript_path: &str) -> bool {
        if transcript_path.is_empty() {
            return false;
        }
        if self.jobs.contains_key(session) {
            return true;
        }
        if !self.add_job(session, transcript_path) {
            return false;
        }
        self.queue.push_back(session.to_string());
        self.run_queued();
        true
    }

    /// Adds a backfill of `session` from `transcript_path` (empty: its rollout is being looked
    /// for, see [`Pipeline::start_find`]) that buffers its live envelopes from now on, without
    /// starting it. False when there are too many.
    fn add_job(&mut self, session: &str, transcript_path: &str) -> bool {
        if self.jobs.len() >= MAX_BACKFILLS {
            return false;
        }
        let generation = self.next_gen;
        self.next_gen += 1;
        // The chat's agent: as its watch entry says, else as it was seen (a chat shown without
        // the list), else Claude Code.
        let (provider, backend) = {
            let g = self.gate.lock();
            match (g.watched().get(session), g.seen().get(session)) {
                (Some(e), _) => (e.provider, e.backend.clone()),
                (None, Some(c)) => (c.provider, c.backend.clone()),
                (None, None) => (Provider::default(), None),
            }
        };
        self.jobs.insert(
            session.to_string(),
            Job {
                generation,
                transcript_path: transcript_path.to_string(),
                provider,
                backend,
                buffer: VecDeque::new(),
                bytes: 0,
                overflow: 0,
            },
        );
        true
    }

    fn cancel_backfill(&mut self, session: &str) {
        self.jobs.remove(session);
        self.queue.retain(|s| s != session);
    }

    /// Looks for the rollout of the Codex chat `session` by its id on a thread of its own: the
    /// walk of the Codex folders (up to [`logs::MAX_DISCOVER_ENTRIES`] entries) never holds up
    /// this thread, which every shown chat's events wait on. Its result comes back with the
    /// backfills' ([`Pipeline::finish_backfill`]): the rollout is then followed and, with
    /// `backfill`, the chat's history read. False when none is looked for (too many already).
    fn start_find(&mut self, session: &str, backfill: bool) -> bool {
        if let Some(f) = self.finds.get_mut(session) {
            f.backfill |= backfill;
            return true;
        }
        if self.finds.len() >= MAX_FINDS {
            return false;
        }
        // The chat's live envelopes are buffered from now on for the history read once found.
        if backfill && !self.jobs.contains_key(session) {
            self.add_job(session, "");
        }
        let generation = self.next_gen;
        self.next_gen += 1;
        self.finds.insert(
            session.to_string(),
            Find {
                generation,
                backfill,
            },
        );
        let home = self.live.home();
        let tx = self.done_tx.clone();
        let s = session.to_string();
        let spawned = std::thread::Builder::new()
            .name("glassbox-find-rollout".into())
            .spawn(move || {
                let found = glassbox_core::panic_guard::catch(|| {
                    home.and_then(|h| glassbox_core::codex::CodexLogs::new(Some(h)).find(&s))
                })
                .unwrap_or(None);
                let _ = tx.send(BackfillDone {
                    session: s,
                    generation,
                    result: Done::Found(found),
                });
            });
        if let Err(e) = spawned {
            log::warn!("cannot start a thread to find a Codex rollout: {e}");
            let _ = self.done_tx.send(BackfillDone {
                session: session.to_string(),
                generation,
                result: Done::Found(None),
            });
        }
        true
    }

    /// Starts the backfill of `session` from the rollout `path` just found: the one waiting for
    /// it (buffering since the chat was turned on), or a new one.
    fn start_found_backfill(&mut self, session: &str, path: &str) -> bool {
        match self.jobs.get_mut(session) {
            Some(job) if job.transcript_path.is_empty() => {
                job.transcript_path = path.to_string();
                self.queue.push_back(session.to_string());
                self.run_queued();
                true
            }
            Some(_) => true,
            None => self.start_backfill(session, path),
        }
    }

    /// Drops the backfill of `session` that waits for its rollout to be found, if any.
    fn drop_waiting_job(&mut self, session: &str) {
        if self
            .jobs
            .get(session)
            .is_some_and(|j| j.transcript_path.is_empty())
        {
            self.cancel_backfill(session);
        }
    }

    /// The rollout of the Codex chat `session` was looked for ([`Pipeline::start_find`]): found,
    /// it is the chat's from now on, followed from its current end, and its history is read when
    /// asked; not found, a chat shown loading its history stops loading.
    fn found(
        &mut self,
        session: &str,
        generation: u64,
        path: Option<std::path::PathBuf>,
    ) -> Vec<UiMsg> {
        if self
            .finds
            .get(session)
            .is_none_or(|f| f.generation != generation)
        {
            // Turned off (or looked for again) meanwhile.
            return Vec::new();
        }
        let backfill = self.finds.remove(session).is_some_and(|f| f.backfill);
        let path = path.map(|p| p.to_string_lossy().into_owned());
        if let Some(p) = &path {
            let mut g = self.gate.lock();
            let w = g.watched_mut();
            if !w.contains(session) {
                drop(g);
                self.drop_waiting_job(session);
                return Vec::new();
            }
            if w.get(session).is_some_and(|e| e.transcript_path.is_none()) {
                w.set_info(session, None, Some(p), None);
                g.mark_watch_dirty();
            }
            drop(g);
            self.live
                .follow(session, Some(Path::new(p)), glassbox_core::now_ms());
            self.gate.bump();
        }
        if backfill && !path.is_some_and(|p| self.start_found_backfill(session, &p)) {
            self.drop_waiting_job(session);
            return vec![UiMsg::Shard(Box::new(ShardFill {
                session: SessionKey::new(session),
                events: Vec::new(),
                live_at: 0,
                title: None,
                ok: false,
                dropped: 0,
            }))];
        }
        Vec::new()
    }

    /// Starts waiting backfills while threads are free.
    fn run_queued(&mut self) {
        while self.running < MAX_RUNNING_BACKFILLS {
            let Some(session) = self.queue.pop_front() else {
                return;
            };
            let Some(job) = self.jobs.get(&session) else {
                continue;
            };
            let (generation, path) = (job.generation, job.transcript_path.clone());
            let agent = (job.provider, job.backend.clone());
            let tx = self.done_tx.clone();
            let s = session.clone();
            let spawned = std::thread::Builder::new()
                .name("glassbox-backfill".into())
                .spawn(move || {
                    let result = glassbox_core::panic_guard::catch(|| {
                        read_history(&s, Path::new(&path), &agent)
                    })
                    .unwrap_or_else(|_| {
                        log::error!("backfill panicked; the chat shows live events only");
                        None
                    });
                    let _ = tx.send(BackfillDone {
                        session: s,
                        generation,
                        result: Done::History(result.map(Box::new)),
                    });
                });
            match spawned {
                Ok(_) => self.running += 1,
                Err(e) => {
                    log::warn!("cannot start a backfill thread: {e}");
                    // Fails like an unreadable transcript (harmless).
                    let _ = self.done_tx.send(BackfillDone {
                        session,
                        generation,
                        result: Done::History(None),
                    });
                    self.running += 1;
                }
            }
        }
    }

    /// Takes a finished backfill: the shard of its chat, the backfill then the live envelopes
    /// buffered meanwhile that it did not have (see the module docs).
    pub fn finish_backfill(&mut self, done: BackfillDone) -> Vec<UiMsg> {
        let result = match done.result {
            Done::Found(path) => return self.found(&done.session, done.generation, path),
            Done::History(result) => result.map(|r| *r),
        };
        self.running = self.running.saturating_sub(1);
        let current = self
            .jobs
            .get(&done.session)
            .is_some_and(|j| j.generation == done.generation);
        let mut out = Vec::new();
        if current && let Some(job) = self.jobs.remove(&done.session) {
            let session = SessionKey::new(done.session.clone());
            match result {
                Some((bf, mut events, mut n)) => {
                    if job.overflow > 0 {
                        log::info!(
                            "backfill of a chat: {} live events buffered meanwhile were dropped",
                            job.overflow
                        );
                    }
                    let live = job.buffer.into_iter().map(|(e, _)| e);
                    let live_at = events.len();
                    for env in bf.dedupe(live) {
                        events.extend(normalize_guarded(&mut n, &env));
                    }
                    // Its folder's name is no title: it would be kept over its first prompt.
                    let title = bf.own_title();
                    if title.is_some() {
                        self.borrowed.remove(&done.session);
                    }
                    {
                        let mut g = self.gate.lock();
                        let w = g.watched_mut();
                        let cwd = bf
                            .cwd
                            .as_deref()
                            .filter(|_| w.get(&done.session).is_some_and(|e| e.cwd.is_none()));
                        if w.set_info(&done.session, cwd, None, title.as_deref()) {
                            g.mark_watch_dirty();
                        }
                    }
                    self.gate.bump();
                    if self.filled.len() >= MAX_FILLED {
                        self.filled.clear();
                    }
                    self.filled.insert(done.session.clone());
                    out.push(UiMsg::Shard(Box::new(ShardFill {
                        session,
                        events,
                        live_at,
                        title,
                        ok: true,
                        dropped: bf.dropped,
                    })));
                }
                None => out.push(UiMsg::Shard(Box::new(ShardFill {
                    session,
                    events: Vec::new(),
                    live_at: 0,
                    title: None,
                    ok: false,
                    dropped: 0,
                }))),
            }
        }
        self.run_queued();
        out
    }
}

/// Reads a chat's history with its agent's log adapter: its log's newest events, all attributed
/// to `session` (lines of a resumed chat may name the session they were first written in) and
/// to the chat's agent and backend (`agent`; a log line may not say them), normalised by a fresh
/// normaliser that never reads files (the events are history). `None` when the log cannot be
/// read, or the agent keeps none GlassBox reads.
fn read_history(
    session: &str,
    path: &Path,
    agent: &(Provider, Option<String>),
) -> Option<(Backfill, Vec<Event>, Normalizer)> {
    let (provider, backend) = agent;
    let mut bf = logs::adapter(*provider)?
        .backfill(path, transcript::DEFAULT_BACKFILL_EVENTS)
        .map_err(|e| log::info!("no history for a chat: {e}"))
        .ok()?;
    let mut n = Normalizer::new();
    let mut events = Vec::new();
    for mut env in std::mem::take(&mut bf.envelopes) {
        if let Some(obj) = env.payload.as_object_mut() {
            obj.insert("session_id".into(), Value::String(session.to_string()));
            obj.entry(PROVIDER_KEY)
                .or_insert_with(|| Value::String(provider.wire().to_string()));
            if let Some(b) = backend {
                obj.entry(BACKEND_KEY)
                    .or_insert_with(|| Value::String(b.clone()));
            }
        }
        events.extend(normalize_guarded(&mut n, &env));
    }
    Some((bf, events, n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::model::Model;
    use glassbox_core::protocol::{Direction, McpToolPayload};
    use serde_json::json;
    use std::time::Duration;

    fn sample_envelopes() -> Vec<Envelope> {
        let mut v = vec![
            Envelope::new(
                Source::Hook,
                json!({"hook_event_name":"SessionStart","session_id":"s1","cwd":"/tmp/x","source":"startup"}),
            ),
            Envelope::new(
                Source::Hook,
                json!({"hook_event_name":"PreToolUse","session_id":"s1","tool_name":"Write","tool_use_id":"t1",
                       "tool_input":{"file_path":"/tmp/x/a.rs","content":"fn main() {}\n"}}),
            ),
            Envelope::new(
                Source::Hook,
                json!({"hook_event_name":"PostToolUse","session_id":"s1","tool_name":"Write","tool_use_id":"t1",
                       "tool_input":{"file_path":"/tmp/x/a.rs"},"tool_response":{"success":true}}),
            ),
            Envelope::new(
                Source::Mcp,
                serde_json::to_value(McpToolPayload {
                    tool: "scene_apply".into(),
                    arguments: json!({"ops":[{"op":"add","id":"a","shape":"cube"}]}),
                })
                .unwrap(),
            ),
            Envelope::new(Source::Otel, json!({"resourceLogs":[]})),
            Envelope::new(
                Source::Demo,
                json!({"tool":"status_note","arguments":{"text":"hi"}}),
            ),
            Envelope::new(Source::Hook, json!("not an object")),
            Envelope::new(Source::Hook, json!(null)),
            Envelope::control(&ControlPayload::Ping),
        ];
        let mut p = Envelope::new(
            Source::Proxy,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        );
        p.server = Some("blender".into());
        p.dir = Some(Direction::ClientToServer);
        v.push(p);
        v
    }

    #[test]
    fn pipeline_feeds_model_without_panicking() {
        let mut normalizer =
            Normalizer::new().with_file_reader(disk_reader(Arc::new(AtomicBool::new(true))));
        let mut model = Model::new(1000);
        for env in sample_envelopes() {
            for msg in process_envelope(&mut normalizer, &env) {
                match msg {
                    UiMsg::Event(e) => {
                        model.push(*e);
                    }
                    UiMsg::Reset => model.clear(),
                    UiMsg::Focus | UiMsg::Chat(_) | UiMsg::Shard(_) | UiMsg::Backfilling { .. } => {
                    }
                }
            }
        }
        // Derived views must be callable whatever the normaliser produced.
        let _ = model.files_by_recency();
        let _ = model.activity_histogram(60, 300_000, glassbox_core::now_ms());
        let replay = model.replay_until(model.last_seq());
        assert_eq!(replay.last_seq(), model.last_seq());
    }

    #[test]
    fn control_messages_are_not_normalised() {
        let mut n = Normalizer::new();
        assert_eq!(
            process_envelope(&mut n, &Envelope::control(&ControlPayload::Focus)),
            vec![UiMsg::Focus]
        );
        assert_eq!(
            process_envelope(&mut n, &Envelope::control(&ControlPayload::Reset)),
            vec![UiMsg::Reset]
        );
        assert!(process_envelope(&mut n, &Envelope::control(&ControlPayload::Ping)).is_empty());
        assert!(
            process_envelope(
                &mut n,
                &Envelope::new(Source::Control, json!({"cmd":"bogus"}))
            )
            .is_empty()
        );
    }

    #[test]
    fn threaded_ingest_delivers_focus() {
        let gate = Arc::new(Gate::new(ChatsSetting::TurnedOn, Default::default()));
        let ingest = Ingest::spawn(
            Arc::new(AtomicBool::new(false)),
            Arc::new(|| {}),
            gate,
            None,
        );
        ingest
            .envelopes
            .send(Envelope::control(&ControlPayload::Focus))
            .unwrap();
        for env in sample_envelopes() {
            ingest.envelopes.send(env).unwrap();
        }
        let first = ingest
            .messages
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(first, UiMsg::Focus);
    }

    #[test]
    fn the_image_reader_takes_only_what_was_just_written() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("sky.png");
        std::fs::write(&path, b"png").expect("write");
        let name = path.to_str().expect("utf-8");
        let on = Arc::new(AtomicBool::new(true));
        let reader = image_reader(Arc::clone(&on));
        let written = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after 1970");
        let ms = u64::try_from(written.as_millis()).expect("ms");
        assert_eq!(reader(name, ms).as_deref(), Some(b"png".as_slice()));
        assert_eq!(reader(name, ms + 1), None, "written before the call");
        assert_eq!(reader(dir.path().to_str().expect("utf-8"), 0), None);
        assert_eq!(reader("missing.png", 0), None);
        on.store(false, Ordering::Relaxed);
        assert_eq!(reader(name, 0), None, "reading files is turned off");
    }

    #[test]
    fn disk_reader_limits() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("a.txt");
        std::fs::write(&small, "hello").unwrap();
        let bin = dir.path().join("b.bin");
        std::fs::write(&bin, [0xff, 0xfe, 0x00, 0x80]).unwrap();
        let big = dir.path().join("c.txt");
        std::fs::write(&big, "x".repeat(100)).unwrap();

        assert_eq!(read_text_file_limited(&small, 10).as_deref(), Some("hello"));
        assert_eq!(read_text_file_limited(&bin, 10), None);
        assert_eq!(read_text_file_limited(&big, 10), None);
        assert_eq!(read_text_file_limited(dir.path(), 10), None);
        assert_eq!(read_text_file_limited(Path::new(""), 10), None);

        let enabled = Arc::new(AtomicBool::new(true));
        let reader = disk_reader(Arc::clone(&enabled));
        assert_eq!(reader(&small.to_string_lossy()).as_deref(), Some("hello"));
        enabled.store(false, Ordering::Relaxed);
        assert_eq!(reader(&small.to_string_lossy()), None);
    }

    // ---------------------------------------------------------------------------------------------
    // Chats: the opt-in gate, chat commands, the Watch control and backfills. All data is invented.

    use glassbox_core::event::EventKind;
    use glassbox_core::watch::WatchList;

    fn gate(mode: ChatsSetting) -> Arc<Gate> {
        Arc::new(Gate::new(mode, WatchList::default()))
    }

    fn pipeline(gate: &Arc<Gate>) -> Pipeline {
        let mut p = Pipeline::new(Normalizer::new(), Arc::clone(gate));
        // Never the real Codex home.
        p.set_codex_logs(glassbox_core::codex::CodexLogs::new(None));
        p
    }

    #[test]
    fn the_thread_wakes_for_the_earlier_of_the_codex_poll_and_the_dsh_deadline() {
        let ms = Duration::from_millis;
        // Idle: no timer at all.
        assert_eq!(next_wake(None, ms(5_000), None, 1_000), None);
        // Only one pending: its own wait.
        assert_eq!(next_wake(Some(ms(1_000)), ms(300), None, 0), Some(ms(700)));
        assert_eq!(next_wake(None, ms(0), Some(10_500), 10_000), Some(ms(500)));
        // Both: the earlier.
        assert_eq!(
            next_wake(Some(ms(1_000)), ms(0), Some(10_200), 10_000),
            Some(ms(200))
        );
        assert_eq!(
            next_wake(Some(ms(1_000)), ms(400), Some(600_000), 0),
            Some(ms(600))
        );
        // Overdue: at once.
        assert_eq!(next_wake(Some(ms(1_000)), ms(3_000), None, 0), Some(ms(0)));
        assert_eq!(next_wake(None, ms(0), Some(5), 10), Some(ms(0)));
    }

    /// A Claude Code hook envelope of `session`, in the folder `/work/<session>`.
    fn hook(session: &str, event: &str, extra: Value) -> Envelope {
        let mut payload = json!({
            "hook_event_name": event,
            "session_id": session,
            "cwd": format!("/work/{session}"),
        });
        if let (Some(o), Value::Object(e)) = (payload.as_object_mut(), extra) {
            o.extend(e);
        }
        Envelope::new(Source::Hook, payload)
    }

    fn prompt(session: &str, text: &str) -> Envelope {
        hook(session, "UserPromptSubmit", json!({ "prompt": text }))
    }

    fn tool(session: &str, event: &str, id: &str) -> Envelope {
        hook(
            session,
            event,
            json!({"tool_name": "Bash", "tool_use_id": id, "tool_input": {"command": "make"}}),
        )
    }

    fn events(out: &[UiMsg]) -> Vec<&Event> {
        out.iter()
            .filter_map(|m| match m {
                UiMsg::Event(e) => Some(&**e),
                _ => None,
            })
            .collect()
    }

    fn chat_msgs(out: &[UiMsg]) -> Vec<&ChatMsg> {
        out.iter()
            .filter_map(|m| match m {
                UiMsg::Chat(c) => Some(c),
                _ => None,
            })
            .collect()
    }

    fn on(session: &str, focus: bool, loading: bool) -> ChatMsg {
        ChatMsg::On {
            session: SessionKey::new(session),
            focus,
            loading,
            auto: false,
        }
    }

    /// What auto-watch sends for a new chat.
    fn auto_on(session: &str) -> ChatMsg {
        ChatMsg::On {
            session: SessionKey::new(session),
            focus: false,
            loading: false,
            auto: true,
        }
    }

    fn off(session: &str) -> ChatMsg {
        ChatMsg::Off {
            session: SessionKey::new(session),
        }
    }

    #[test]
    fn claude_code_chats_wait_for_glassbox_on() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        let rev = g.revision();

        // Not turned on: nothing reaches a model, but the chat is noted as seen.
        let out = p.handle(&tool("alpha", "PreToolUse", "t1"));
        assert!(out.is_empty(), "{out:?}");
        {
            let st = g.lock();
            assert!(st.hook_seen(), "the hooks work, even with no chat shown");
            assert!(!st.watched().contains("alpha"));
            let seen = st.seen().get("alpha").expect("seen");
            assert_eq!(seen.cwd.as_deref(), Some("/work/alpha"));
        }
        assert!(g.revision() > rev, "the UI hears of a newly seen chat");

        // Everything not from Claude Code hooks is shown as it comes.
        let mcp = Envelope::new(
            Source::Mcp,
            serde_json::to_value(McpToolPayload {
                tool: "status_note".into(),
                arguments: json!({"text": "hi"}),
            })
            .unwrap(),
        );
        assert!(!events(&p.handle(&mcp)).is_empty(), "MCP calls are shown");
        let demo = Envelope::new(
            Source::Demo,
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "demo-1", "prompt": "Hi"}),
        );
        assert!(!events(&p.handle(&demo)).is_empty(), "demos are shown");
        assert!(g.lock().is_auto("demo-1"));
        let mut replay = prompt("old-chat", "Hi");
        replay.payload["glassbox_replay"] = json!(true);
        assert!(!events(&p.handle(&replay)).is_empty(), "replays are shown");
        assert!(!g.lock().seen().get("old-chat").is_some());

        // Usage reports of a chat that is seen but not shown are dropped; of others, kept.
        let usage = |session: &str| Event {
            seq: 0,
            ts_ms: 1,
            origin: glassbox_core::event::Origin::Telemetry,
            session: SessionKey::new(session),
            agent: None,
            kind: EventKind::Status {
                level: glassbox_core::event::Level::Info,
                text: "usage".into(),
            },
        };
        let st = g.lock();
        assert!(!st.shows_event(&usage("alpha")));
        assert!(st.shows_event(&usage("never-seen")));
    }

    #[test]
    fn glassbox_on_and_off_turn_a_chat_on_and_off() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        p.handle(&tool("alpha", "PreToolUse", "t0"));

        let out = p.handle(&prompt("alpha", "/glassbox on"));
        assert_eq!(chat_msgs(&out), vec![&on("alpha", true, false)]);
        let evs = events(&out);
        assert!(
            matches!(evs[0].kind, EventKind::SessionStart { .. }),
            "the chat starts here: {evs:?}"
        );
        assert!(
            evs.iter().any(
                |e| matches!(&e.kind, EventKind::UserPrompt { text } if text == "/glassbox on")
            )
        );
        {
            let st = g.lock();
            assert!(st.watched().contains("alpha"));
            assert!(
                !st.seen().get("alpha").is_some(),
                "seen chats are the ones not on"
            );
            let e = st.watched().get("alpha").expect("entry");
            assert_eq!(
                e.cwd.as_deref(),
                Some("/work/alpha"),
                "kept from when it was seen"
            );
        }
        assert!(!events(&p.handle(&tool("alpha", "PreToolUse", "t1"))).is_empty());

        // Other chats stay out.
        assert!(p.handle(&tool("beta", "PreToolUse", "b1")).is_empty());

        // Off: its own command is not shown, nor anything after it.
        let out = p.handle(&prompt("alpha", "/glassbox off"));
        assert_eq!(chat_msgs(&out), vec![&off("alpha")]);
        assert!(events(&out).is_empty());
        assert!(p.handle(&tool("alpha", "PostToolUse", "t1")).is_empty());
        let st = g.lock();
        assert!(!st.watched().contains("alpha"));
        assert!(
            st.seen().get("alpha").is_some(),
            "it can be turned on from the app again"
        );
        drop(st);

        // A command in a subagent's prompt, or a sentence mentioning it, is not a command.
        let out = p.handle(&prompt("beta", "what does /glassbox on do?"));
        assert!(out.is_empty());
    }

    #[test]
    fn auto_watch_turns_new_chats_on_by_themselves() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);

        // Off (the default): a new chat waits for `/glassbox on`.
        assert!(
            p.handle(&hook("before", "SessionStart", json!({})))
                .is_empty()
        );
        assert!(!g.lock().watched().contains("before"));

        g.set_auto_watch(true);
        // A new chat's start: turned on as `/glassbox on` would (without taking focus), and
        // its event is shown.
        let out = p.handle(&hook("fresh", "SessionStart", json!({})));
        assert_eq!(chat_msgs(&out), vec![&auto_on("fresh")]);
        assert!(!events(&out).is_empty());
        assert!(g.lock().watched().contains("fresh"));
        // So is a new chat's first prompt.
        let out = p.handle(&prompt("typed", "fix the build"));
        assert_eq!(chat_msgs(&out), vec![&auto_on("typed")]);

        // A chat seen before it was turned on (or turned off since) is not new.
        assert!(p.handle(&prompt("before", "again")).is_empty());
        let out = p.handle(&prompt("fresh", "/glassbox off"));
        assert_eq!(chat_msgs(&out), vec![&off("fresh")]);
        assert!(p.handle(&prompt("fresh", "next")).is_empty(), "stays off");
        // After a restart (nothing seen yet, the watch list read back), still off; so is one
        // whose "seen" entry went (more than MAX_SEEN other chats since).
        let saved = WatchList::from_json(&g.lock().watched().to_json(), glassbox_core::now_ms());
        let g2 = Arc::new(Gate::new(ChatsSetting::TurnedOn, saved));
        g2.set_auto_watch(true);
        let mut p2 = pipeline(&g2);
        assert!(p2.handle(&prompt("fresh", "after a restart")).is_empty());
        assert!(!g2.lock().watched().contains("fresh"));
        let out = p2.handle(&prompt("other", "a new one"));
        assert_eq!(chat_msgs(&out), vec![&auto_on("other")]);
        // Turned on again by the user: no longer remembered as off.
        p2.handle(&prompt("fresh", "/glassbox on"));
        assert!(g2.lock().watched().contains("fresh") && !g2.lock().watched().is_off("fresh"));
        // A tool call is not a chat's start; a subagent's start is not a new chat.
        assert!(p.handle(&tool("mid", "PreToolUse", "m1")).is_empty());
        let sub = hook("sub", "SessionStart", json!({"agent_id": "a1"}));
        assert!(chat_msgs(&p.handle(&sub)).is_empty());

        // An agent turned off under `[providers]` is never turned on.
        g.set_provider_enabled(Provider::Codex, false);
        let mut codex = hook("codex-new", "SessionStart", json!({}));
        codex.payload[PROVIDER_KEY] = json!("codex");
        assert!(p.handle(&codex).is_empty());
        assert!(!g.lock().watched().contains("codex-new"));

        // Back off: opt-in again.
        g.set_auto_watch(false);
        assert!(p.handle(&prompt("later", "hi")).is_empty());
    }

    #[test]
    fn origin_blocks_are_kept_per_chat_from_hooks_only() {
        use glassbox_core::jump::{ChatOrigin, ORIGIN_KEY, Proc};
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        let block = ChatOrigin {
            procs: vec![Proc {
                pid: 4,
                created: 9,
                exe: "pwsh.exe".into(),
            }],
            ..ChatOrigin::default()
        };
        // Kept even for a chat not shown yet (it may be turned on later).
        p.handle(&hook(
            "o1",
            "SessionStart",
            json!({ ORIGIN_KEY: block.to_json() }),
        ));
        assert_eq!(g.lock().origin("o1"), Some(&block));
        // A demo's block is not trusted.
        let demo = Envelope::new(
            Source::Demo,
            json!({"hook_event_name": "SessionStart", "session_id": "d1", ORIGIN_KEY: block.to_json()}),
        );
        p.handle(&demo);
        assert_eq!(g.lock().origin("d1"), None);
        // Bounded.
        for i in 0..crate::chats::MAX_ORIGINS + 5 {
            let env = hook(&format!("x{i}"), "SessionStart", json!({ ORIGIN_KEY: {} }));
            p.handle(&env);
        }
        assert_eq!(g.lock().origin("o1"), None, "the oldest went");
    }

    #[test]
    fn every_chat_mode_shows_all_and_off_hides_for_the_run() {
        let g = gate(ChatsSetting::Every);
        let mut p = pipeline(&g);
        assert!(!events(&p.handle(&tool("alpha", "PreToolUse", "t1"))).is_empty());
        assert!(
            g.lock().seen().get("alpha").is_some(),
            "`glassbox chat on` can still find it"
        );
        assert!(
            !g.lock().watched().contains("alpha"),
            "shown without being on the list"
        );

        let out = p.handle(&prompt("alpha", "/glassbox off"));
        assert_eq!(chat_msgs(&out), vec![&off("alpha")]);
        assert!(p.handle(&tool("alpha", "PostToolUse", "t1")).is_empty());
        assert!(g.lock().is_hidden("alpha"));

        let out = p.handle(&prompt("alpha", "/glassbox on"));
        assert_eq!(chat_msgs(&out), vec![&on("alpha", true, false)]);
        assert!(!g.lock().is_hidden("alpha"));
        assert!(!events(&p.handle(&tool("alpha", "PostToolUse", "t1"))).is_empty());

        // A demo turned off is hidden too, and comes back with `/glassbox on`.
        let demo = |text: &str| {
            Envelope::new(
                Source::Demo,
                json!({"hook_event_name": "UserPromptSubmit", "session_id": "demo-2", "prompt": text}),
            )
        };
        assert!(!events(&p.handle(&demo("Hi"))).is_empty());
        assert_eq!(
            chat_msgs(&p.handle(&demo("/glassbox off"))),
            vec![&off("demo-2")]
        );
        assert!(p.handle(&demo("Still there?")).is_empty());
        assert!(
            !g.lock().watched().contains("demo-2"),
            "demos never go on the list"
        );
    }

    #[test]
    fn the_watch_control_turns_the_likely_chat_on_and_off() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        let watch = |session: Option<&str>, on: bool| {
            Envelope::control(&ControlPayload::Watch {
                session: session.map(str::to_string),
                on,
            })
        };
        // Nothing seen yet: nothing to turn on.
        assert!(p.handle(&watch(None, true)).is_empty());

        let mut older = tool("alpha", "PreToolUse", "a1");
        older.ts_ms = 1_000;
        let mut newer = tool("beta", "PreToolUse", "b1");
        newer.ts_ms = 2_000;
        p.handle(&older);
        p.handle(&newer);
        // The newest seen chat.
        let out = p.handle(&watch(None, true));
        assert_eq!(chat_msgs(&out), vec![&on("beta", true, false)]);
        assert!(g.lock().watched().contains("beta"));
        // By id, without focus for `on`... (focus follows `on`).
        let out = p.handle(&watch(Some("alpha"), true));
        assert_eq!(chat_msgs(&out), vec![&on("alpha", true, false)]);
        // Off without a session: the most recently active chat that is on.
        let mut later = tool("alpha", "PreToolUse", "a2");
        later.ts_ms = 3_000;
        p.handle(&later);
        let out = p.handle(&watch(None, false));
        assert_eq!(chat_msgs(&out), vec![&off("alpha")]);
        assert!(g.lock().watched().contains("beta"));

        // The app's buttons go through commands; they never raise the window.
        let out = p.command(IngestCmd::Watch {
            session: "gamma".into(),
            on: true,
            focus: false,
        });
        assert_eq!(chat_msgs(&out), vec![&on("gamma", false, false)]);
        let out = p.command(IngestCmd::Watch {
            session: String::new(),
            on: true,
            focus: false,
        });
        assert!(out.is_empty(), "no session, nothing to do");
    }

    /// An invented transcript line.
    fn line(kind: &str, sec: u32, session: &str, extra: Value) -> String {
        let mut v = json!({
            "type": kind,
            "timestamp": format!("2030-01-02T03:04:{sec:02}.000Z"),
            "sessionId": session,
            "cwd": "/work/gizmo",
            "isSidechain": false,
            "uuid": format!("u-{kind}-{sec}"),
        });
        if let (Some(o), Value::Object(e)) = (v.as_object_mut(), extra) {
            o.extend(e);
        }
        format!("{v}\n")
    }

    fn at(sec: u32) -> u64 {
        glassbox_core::transcript::parse_rfc3339_ms(&format!("2030-01-02T03:04:{sec:02}.000Z"))
            .expect("time")
    }

    /// The saved title of a watched chat.
    fn title_of(g: &Gate, session: &str) -> Option<String> {
        g.lock()
            .watched()
            .get(session)
            .expect("watched")
            .title
            .clone()
    }

    #[test]
    fn a_chat_turned_on_before_its_first_prompt_is_named_by_it() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        p.handle(&prompt("shop", "/glassbox on"));
        assert_eq!(title_of(&g, "shop"), None, "no name yet");
        // Neither a subagent's prompt, nor a command, nor Claude Code's own notice names it.
        p.handle(&hook(
            "shop",
            "UserPromptSubmit",
            json!({"prompt": "Look around", "agent_id": "sub1"}),
        ));
        p.handle(&prompt("shop", "/glassbox on"));
        p.handle(&prompt(
            "shop",
            "<task-notification>\n<status>completed</status>\n</task-notification>",
        ));
        assert_eq!(title_of(&g, "shop"), None);
        g.lock().take_dirty();
        let rev = g.revision();
        p.handle(&prompt("shop", "Add a cart page\nwith a total"));
        assert_eq!(title_of(&g, "shop").as_deref(), Some("Add a cart page"));
        assert!(g.revision() > rev, "the UI hears of it");
        assert!(g.lock().take_dirty().0, "and it is saved");
        p.handle(&prompt("shop", "Now add dark mode"));
        assert_eq!(title_of(&g, "shop").as_deref(), Some("Add a cart page"));

        // After a restart it still has its name, and keeps it.
        let saved = WatchList::from_json(&g.lock().watched().to_json(), glassbox_core::now_ms());
        let g2 = Arc::new(Gate::new(ChatsSetting::TurnedOn, saved));
        assert_eq!(title_of(&g2, "shop").as_deref(), Some("Add a cart page"));
        pipeline(&g2).handle(&prompt("shop", "And a footer"));
        assert_eq!(title_of(&g2, "shop").as_deref(), Some("Add a cart page"));

        // So is a chat that auto-watch turns on, by its start or by the prompt itself.
        g.set_auto_watch(true);
        p.handle(&hook("fresh", "SessionStart", json!({})));
        p.handle(&prompt("fresh", "Fix the build"));
        assert_eq!(title_of(&g, "fresh").as_deref(), Some("Fix the build"));
        p.handle(&prompt("typed", "Write the docs"));
        assert_eq!(title_of(&g, "typed").as_deref(), Some("Write the docs"));

        // A chat whose own title is its folder's name keeps it.
        g.lock()
            .watched_mut()
            .set_info("shop", None, None, Some("shop"));
        p.handle(&prompt("shop", "Sort the orders"));
        assert_eq!(title_of(&g, "shop").as_deref(), Some("shop"));
        // A secret is masked even where the name is cut in the middle of it.
        p.handle(&prompt("db", "/glassbox on"));
        p.handle(&prompt(
            "db",
            "Write a migration script for the orders table, db is \
             postgres://admin:Tr0ub4dor-horse-42@db.internal:5432/orders",
        ));
        let title = title_of(&g, "db").expect("named");
        assert!(title.starts_with("Write a migration"), "{title}");
        assert!(!title.contains("Tr0ub"), "{title}");
        // A chat that is not shown is not put on the list.
        g.set_auto_watch(false);
        p.handle(&prompt("other", "Hello"));
        assert!(!g.lock().watched().contains("other"));
    }

    #[test]
    fn a_chat_that_follows_a_clear_is_renamed_by_its_first_prompt() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        p.handle(&prompt("old", "/glassbox on"));
        p.handle(&prompt("old", "Old work"));
        let cwd = json!("/work/old");
        p.handle(&hook("old", "SessionEnd", json!({"reason": "clear"})));
        p.handle(&hook(
            "new",
            "SessionStart",
            json!({"source": "clear", "cwd": cwd}),
        ));
        assert_eq!(
            title_of(&g, "new").as_deref(),
            Some("Old work"),
            "until then"
        );
        p.handle(&hook(
            "new",
            "UserPromptSubmit",
            json!({"prompt": "New work", "cwd": cwd}),
        ));
        assert_eq!(title_of(&g, "new").as_deref(), Some("New work"));
        p.handle(&hook(
            "new",
            "UserPromptSubmit",
            json!({"prompt": "More of it", "cwd": cwd}),
        ));
        assert_eq!(title_of(&g, "new").as_deref(), Some("New work"));
    }

    /// The old session's end can come after the new one's first prompt (separate hook processes):
    /// the new chat then has a name, which neither the old title nor its next prompt replaces.
    #[test]
    fn a_chat_named_before_the_old_ones_end_keeps_its_name() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        p.handle(&prompt("old", "/glassbox on"));
        p.handle(&prompt("old", "Old work"));
        g.set_auto_watch(true);
        let new = |text: &str| {
            hook(
                "new",
                "UserPromptSubmit",
                json!({"prompt": text, "cwd": "/work/old"}),
            )
        };
        p.handle(&hook(
            "new",
            "SessionStart",
            json!({"source": "clear", "cwd": "/work/old"}),
        ));
        p.handle(&new("New work"));
        p.handle(&hook("old", "SessionEnd", json!({"reason": "clear"})));
        assert!(!g.lock().watched().contains("old"), "moved");
        assert_eq!(title_of(&g, "new").as_deref(), Some("New work"));
        p.handle(&new("More of it"));
        assert_eq!(title_of(&g, "new").as_deref(), Some("New work"));
    }

    /// The history of a chat turned on before its first prompt has no name for it: its folder's
    /// name is not saved as one (it would hide the first prompt), only its folder.
    #[test]
    fn a_history_without_a_prompt_does_not_name_its_chat() {
        let session = "chat-gizmo";
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("chat-gizmo.jsonl");
        std::fs::write(
            &path,
            line(
                "user",
                1,
                session,
                json!({"message": {"role": "user", "content": "/glassbox on"}}),
            ),
        )
        .expect("write");
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        let mut cmd = prompt(session, "/glassbox on");
        cmd.payload["transcript_path"] = json!(path.to_string_lossy());
        cmd.payload.as_object_mut().expect("object").remove("cwd");
        p.handle(&cmd);
        let done = p
            .backfills()
            .recv_timeout(Duration::from_secs(10))
            .expect("backfill finishes");
        let out = p.finish_backfill(done);
        let [UiMsg::Shard(fill)] = out.as_slice() else {
            panic!("one shard fill, got {out:?}");
        };
        assert!(fill.ok);
        assert_eq!(fill.title, None);
        assert_eq!(title_of(&g, session), None);
        assert_eq!(
            g.lock().watched().get(session).and_then(|e| e.cwd.clone()),
            Some("/work/gizmo".to_string())
        );
        p.handle(&prompt(session, "Polish the gizmo"));
        assert_eq!(title_of(&g, session).as_deref(), Some("Polish the gizmo"));
    }

    #[test]
    fn backfill_comes_first_and_racing_live_events_once() {
        let session = "chat-gizmo";
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("chat-gizmo.jsonl");
        let mut text = String::new();
        text += &line(
            "user",
            1,
            session,
            json!({"message": {"role": "user", "content": "Polish the gizmo"}}),
        );
        for (sec, id) in [(2, "toolu_a"), (4, "toolu_b")] {
            text += &line(
                "assistant",
                sec,
                session,
                json!({"message": {"id": format!("m-{id}"), "role": "assistant", "model": "claude-test",
                    "stop_reason": "tool_use",
                    "content": [{"type": "tool_use", "id": id, "name": "Bash", "input": {"command": "make"}}]}}),
            );
        }
        // toolu_a finished; toolu_b still runs when the chat is turned on.
        text += &line(
            "user",
            3,
            session,
            json!({"message": {"role": "user", "content": [
                {"tool_use_id": "toolu_a", "type": "tool_result", "content": "ok", "is_error": false}]}}),
        );
        text += &line(
            "custom-title",
            5,
            session,
            json!({"customTitle": "Gizmo polish"}),
        );
        std::fs::write(&path, text).expect("write");
        let path_s = path.to_string_lossy().into_owned();

        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        let mut cmd = prompt(session, "/glassbox on");
        cmd.payload["transcript_path"] = json!(path_s);
        cmd.ts_ms = at(6);
        let out = p.handle(&cmd);
        assert_eq!(
            chat_msgs(&out),
            vec![&on(session, true, true)],
            "history is loading"
        );
        assert_eq!(p.backfills_pending(), 1);

        // Live events racing the backfill: some it has, some it cannot have yet.
        let live = [
            (tool(session, "PreToolUse", "toolu_b"), 4), // backfilled
            (tool(session, "PostToolUse", "toolu_a"), 3), // backfilled
            (tool(session, "PostToolUse", "toolu_b"), 7), // new: the running call ends
            (tool(session, "PreToolUse", "toolu_c"), 8), // new
        ];
        for (mut env, sec) in live {
            env.ts_ms = at(sec);
            let out = p.handle(&env);
            assert!(
                !events(&out).is_empty(),
                "live events still reach the global model"
            );
        }

        let done = p
            .backfills()
            .recv_timeout(Duration::from_secs(10))
            .expect("backfill finishes");
        let out = p.finish_backfill(done);
        assert_eq!(p.backfills_pending(), 0);
        let fill = match out.as_slice() {
            [UiMsg::Shard(f)] => f,
            other => panic!("one shard fill, got {other:?}"),
        };
        assert!(fill.ok);
        assert_eq!(fill.session, SessionKey::new(session));
        assert_eq!(fill.title.as_deref(), Some("Gizmo polish"));
        assert_eq!(
            g.lock()
                .watched()
                .get(session)
                .and_then(|e| e.title.clone())
                .as_deref(),
            Some("Gizmo polish"),
            "the title is kept with the chat"
        );
        assert!(fill.events.iter().all(|e| e.session.as_str() == session));

        // Backfill first, then the new live events, each call once.
        let starts: Vec<&str> = fill
            .events
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::ToolStart { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(starts, ["toolu_a", "toolu_b", "toolu_c"]);
        let ends: Vec<&str> = fill
            .events
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::ToolEnd { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ends, ["toolu_a", "toolu_b"]);
        let pos = |want: &str| {
            fill.events
                .iter()
                .position(|e| matches!(&e.kind, EventKind::ToolStart { id, .. } if id == want))
                .expect("start")
        };
        assert!(pos("toolu_b") < pos("toolu_c"));
        assert!(
            matches!(fill.events[0].kind, EventKind::SessionStart { .. }),
            "{:?}",
            fill.events[0]
        );

        // A shard built from the fill knows the whole chat.
        let mut m = crate::chats::new_shard_model();
        for e in fill.events.clone() {
            m.push(e);
        }
        assert_eq!(m.tool_calls().len(), 3);
    }

    #[test]
    fn chats_not_shown_cost_the_ui_no_wakes() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        p.handle(&prompt("alpha", "Fix the login page"));
        p.handle(&prompt("beta", "Write the release notes"));
        let rev = g.revision();
        // Both work at once: their order among the seen chats flips on every event, which is
        // no news to the UI.
        for i in 0..20 {
            let id = format!("t{i}");
            for s in ["alpha", "beta"] {
                p.handle(&tool(s, "PreToolUse", &id));
                p.handle(&tool(s, "PostToolUse", &id));
            }
        }
        assert_eq!(g.revision(), rev, "activity alone never wakes the UI");
        assert_eq!(
            g.lock().seen().latest().map(|c| c.session.as_str()),
            Some("beta"),
            "the order still follows activity"
        );
        // A new prompt is news (the empty state lists it).
        p.handle(&prompt("alpha", "Now the signup page"));
        assert!(g.revision() > rev);
    }

    /// The whole thread, as the app runs it: hook traffic of a chat that is not shown wakes the
    /// UI only for news, never once per envelope (the IPC server itself never wakes it).
    #[test]
    fn the_ingest_thread_wakes_the_ui_only_for_news() {
        use std::sync::atomic::AtomicUsize;
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let ingest = Ingest::spawn(
            Arc::new(AtomicBool::new(false)),
            Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
            gate(ChatsSetting::TurnedOn),
            None,
        );
        let settle = |want: usize| {
            let until = Instant::now() + Duration::from_secs(5);
            while wakes.load(Ordering::SeqCst) < want && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            // Nothing more comes after it.
            std::thread::sleep(Duration::from_millis(50));
            wakes.load(Ordering::SeqCst)
        };
        // A chat seen for the first time is news (the empty state lists it).
        ingest
            .envelopes
            .send(prompt("alpha", "Fix the login page"))
            .unwrap();
        let after_prompt = settle(1);
        assert_eq!(after_prompt, 1);
        // Its tool loop is not: 40 envelopes, then a focus request (which is) to know they were
        // all handled.
        for i in 0..20 {
            let id = format!("t{i}");
            ingest
                .envelopes
                .send(tool("alpha", "PreToolUse", &id))
                .unwrap();
            ingest
                .envelopes
                .send(tool("alpha", "PostToolUse", &id))
                .unwrap();
        }
        ingest
            .envelopes
            .send(Envelope::control(&ControlPayload::Focus))
            .unwrap();
        let mut got = Vec::new();
        while let Ok(msg) = ingest.messages.recv_timeout(Duration::from_secs(5)) {
            let focus = msg == UiMsg::Focus;
            got.push(msg);
            if focus {
                break;
            }
        }
        assert_eq!(got.last(), Some(&UiMsg::Focus), "{got:?}");
        assert_eq!(
            settle(after_prompt + 1),
            after_prompt + 1,
            "one wake for the focus"
        );
    }

    #[test]
    fn a_backfill_the_ui_asks_for_says_when_it_buffers() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        let ask = || IngestCmd::Backfill {
            session: "w".into(),
            transcript_path: "/no/such/dir/w.jsonl".into(),
        };
        let out = p.command(ask());
        assert_eq!(
            out,
            vec![UiMsg::Backfilling {
                session: SessionKey::new("w"),
                fresh: true
            }]
        );
        // Asked again while it runs: its fill has every live event since it started.
        let out = p.command(ask());
        assert_eq!(
            out,
            vec![UiMsg::Backfilling {
                session: SessionKey::new("w"),
                fresh: false
            }]
        );
        let done = p
            .backfills()
            .recv_timeout(Duration::from_secs(10))
            .expect("done");
        let out = p.finish_backfill(done);
        assert!(matches!(out.as_slice(), [UiMsg::Shard(f)] if !f.ok && f.live_at == 0));
    }

    #[test]
    fn a_missing_transcript_is_harmless() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        let mut cmd = prompt("lost", "/glassbox on");
        cmd.payload["transcript_path"] = json!("/no/such/dir/lost.jsonl");
        let out = p.handle(&cmd);
        assert_eq!(chat_msgs(&out), vec![&on("lost", true, true)]);
        let done = p
            .backfills()
            .recv_timeout(Duration::from_secs(10))
            .expect("done");
        let out = p.finish_backfill(done);
        assert!(matches!(out.as_slice(), [UiMsg::Shard(f)] if !f.ok && f.events.is_empty()));
        // Live events flow as before.
        assert!(!events(&p.handle(&tool("lost", "PreToolUse", "t1"))).is_empty());

        // A backfill the chat was turned off during is dropped.
        let mut cmd = prompt("brief", "/glassbox on");
        cmd.payload["transcript_path"] = json!("/no/such/dir/brief.jsonl");
        p.handle(&cmd);
        p.handle(&prompt("brief", "/glassbox off"));
        let done = p
            .backfills()
            .recv_timeout(Duration::from_secs(10))
            .expect("done");
        assert!(p.finish_backfill(done).is_empty());
    }

    #[test]
    fn glassbox_on_again_reads_no_history_again() {
        let session = "chat-again";
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("chat-again.jsonl");
        std::fs::write(
            &path,
            line(
                "user",
                1,
                session,
                json!({"message": {"role": "user", "content": "Tidy the shelf"}}),
            ),
        )
        .expect("write");
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        let turn_on = |p: &mut Pipeline| {
            let mut cmd = prompt(session, "/glassbox on");
            cmd.payload["transcript_path"] = json!(path.to_string_lossy());
            chat_msgs(&p.handle(&cmd))
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        };
        let finish = |p: &mut Pipeline| {
            let done = p
                .backfills()
                .recv_timeout(Duration::from_secs(10))
                .expect("backfill finishes");
            p.finish_backfill(done)
        };
        assert_eq!(turn_on(&mut p), vec![on(session, true, true)]);
        assert!(matches!(finish(&mut p).as_slice(), [UiMsg::Shard(f)] if f.ok));
        // Again: the chat comes forward, its shard (with what only hooks told) stays.
        assert_eq!(turn_on(&mut p), vec![on(session, true, false)]);
        assert_eq!(p.backfills_pending(), 0);
        // Off and on again: read afresh.
        p.handle(&prompt(session, "/glassbox off"));
        assert_eq!(turn_on(&mut p), vec![on(session, true, true)]);
        assert!(matches!(finish(&mut p).as_slice(), [UiMsg::Shard(f)] if f.ok));
    }

    #[test]
    fn a_chats_agent_and_backend_reach_its_backfill() {
        let session = "chat-ds";
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("chat-ds.jsonl");
        std::fs::write(
            &path,
            line(
                "user",
                1,
                session,
                json!({"message": {"role": "user", "content": "Port the parser"}}),
            ),
        )
        .expect("write");
        let path_s = path.to_string_lossy().into_owned();
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        let agent = |g: &Arc<Gate>| {
            g.lock()
                .watched()
                .get(session)
                .map(|e| (e.provider, e.backend.clone()))
        };
        // Seen on DeepSeek, not shown.
        let mut seen = prompt(session, "Port the parser");
        seen.payload["transcript_path"] = json!(path_s);
        seen.payload["glassbox_backend"] = json!("DeepSeek");
        assert!(p.handle(&seen).is_empty());
        // Turned on from the app: the watch entry and the history know the backend.
        let out = p.command(IngestCmd::Watch {
            session: session.into(),
            on: true,
            focus: false,
        });
        assert_eq!(chat_msgs(&out), vec![&on(session, false, true)]);
        assert_eq!(
            agent(&g),
            Some((Provider::ClaudeCode, Some("DeepSeek".into())))
        );
        let done = p
            .backfills()
            .recv_timeout(Duration::from_secs(10))
            .expect("backfill finishes");
        let fill = match p.finish_backfill(done).as_slice() {
            [UiMsg::Shard(f)] => f.clone(),
            other => panic!("one shard fill, got {other:?}"),
        };
        assert!(
            matches!(&fill.events[0].kind, EventKind::SessionStart { backend: Some(b), .. } if b == "DeepSeek"),
            "{:?}",
            fill.events[0]
        );
        let mut m = crate::chats::new_shard_model();
        for e in fill.events {
            m.push(e);
        }
        assert!(!m.anthropic_priced(&SessionKey::new(session)));
        // Off, then on again from the app: still on DeepSeek.
        p.command(IngestCmd::Watch {
            session: session.into(),
            on: false,
            focus: false,
        });
        assert_eq!(
            g.lock()
                .seen()
                .get(session)
                .and_then(|c| c.backend.as_deref()),
            Some("DeepSeek")
        );
        p.command(IngestCmd::Watch {
            session: session.into(),
            on: true,
            focus: false,
        });
        assert_eq!(
            agent(&g),
            Some((Provider::ClaudeCode, Some("DeepSeek".into())))
        );
    }

    #[test]
    fn a_chat_turned_on_by_its_own_command_backfills_with_its_agent() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        let mut cmd = prompt("cx", "/glassbox on");
        cmd.payload["transcript_path"] = json!("/no/such/rollout.jsonl");
        cmd.payload["glassbox_provider"] = json!("codex");
        p.handle(&cmd);
        let job = p.jobs.get("cx").expect("a backfill");
        assert_eq!(job.provider, Provider::Codex);
        assert_eq!(
            g.lock().watched().get("cx").map(|e| e.provider),
            Some(Provider::Codex)
        );
    }
    const CODEX_ID: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";

    /// A Codex home in `dir` with one rollout of [`CODEX_ID`]; returns the rollout's path.
    fn codex_home(dir: &Path) -> std::path::PathBuf {
        let day = dir.join("sessions/2026/12/17");
        std::fs::create_dir_all(&day).expect("mkdir");
        let p = day.join(format!("rollout-2026-12-17T10-00-00-{CODEX_ID}.jsonl"));
        let lines = [
            json!({"timestamp": "2026-12-17T10:00:00.000Z", "type": "session_meta",
                "payload": {"id": CODEX_ID, "session_id": CODEX_ID, "timestamp": "t",
                    "cwd": "/w/app", "originator": "codex_cli_rs", "cli_version": "1",
                    "source": "cli", "model_provider": "deepseek"}}),
            json!({"timestamp": "2026-12-17T10:00:01.000Z", "type": "event_msg",
                "payload": {"type": "user_message", "message": "Earlier work"}}),
            json!({"timestamp": "2026-12-17T10:00:02.000Z", "type": "event_msg",
                "payload": {"type": "turn_complete", "last_agent_message": "Done before."}}),
        ];
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&p, text).expect("write");
        std::fs::write(
            dir.join("session_index.jsonl"),
            format!(
                "{}\n",
                json!({"id": CODEX_ID, "thread_name": "Parser port", "updated_at": "t"})
            ),
        )
        .expect("write");
        p
    }

    /// Hands the pipeline's finished threads (rollouts looked for, backfills) back to it until
    /// one gives a shard fill.
    fn next_fill(p: &mut Pipeline) -> Box<ShardFill> {
        loop {
            let done = p
                .backfills()
                .recv_timeout(Duration::from_secs(10))
                .expect("a thread finishes");
            match p.finish_backfill(done).as_slice() {
                [] => {}
                [UiMsg::Shard(f)] => return f.clone(),
                other => panic!("one shard fill, got {other:?}"),
            }
        }
    }

    /// A Codex chat turned on by id alone has its rollout looked for on another thread, never
    /// on the ingest thread: shown loading meanwhile, its live events buffered for the history,
    /// and when there is none, it stops loading.
    #[test]
    fn a_codex_chats_rollout_is_looked_for_off_the_ingest_thread() {
        let dir = tempfile::tempdir().expect("tempdir");
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        p.set_codex_logs(glassbox_core::codex::CodexLogs::new(Some(
            dir.path().to_path_buf(),
        )));
        let out = p.handle(&codex(
            "UserPromptSubmit",
            json!({"prompt": "$glassbox on"}),
        ));
        assert_eq!(chat_msgs(&out), vec![&on(CODEX_ID, true, true)]);
        assert_eq!(p.backfills_pending(), 1, "live events buffered meanwhile");
        // A hook meanwhile does not look again.
        p.handle(&codex("PreToolUse", json!({"tool_name": "Bash"})));
        let fill = next_fill(&mut p);
        assert!(!fill.ok, "no rollout: loading ends");
        assert_eq!(p.backfills_pending(), 0);
        assert!(
            g.lock()
                .watched()
                .get(CODEX_ID)
                .is_some_and(|e| e.transcript_path.is_none())
        );
        // Nothing else comes back.
        assert!(
            p.backfills()
                .recv_timeout(Duration::from_millis(200))
                .is_err()
        );

        // Turned off before its rollout is found: the result is dropped.
        let rollout = codex_home(dir.path());
        p.handle(&codex(
            "UserPromptSubmit",
            json!({"prompt": "$glassbox off"}),
        ));
        let out = p.handle(&codex(
            "UserPromptSubmit",
            json!({"prompt": "$glassbox on"}),
        ));
        assert_eq!(chat_msgs(&out), vec![&on(CODEX_ID, true, true)]);
        p.handle(&codex(
            "UserPromptSubmit",
            json!({"prompt": "$glassbox off"}),
        ));
        let done = p
            .backfills()
            .recv_timeout(Duration::from_secs(10))
            .expect("the look finishes");
        assert!(p.finish_backfill(done).is_empty());
        assert_eq!(p.backfills_pending(), 0);
        assert!(rollout.exists());
    }

    fn codex(event: &str, extra: Value) -> Envelope {
        let mut env = hook(CODEX_ID, event, extra);
        env.payload["glassbox_provider"] = json!("codex");
        env
    }

    fn append(p: &Path, line: &Value) {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(p)
            .expect("open");
        writeln!(f, "{line}").expect("append");
    }

    #[test]
    fn a_seen_codex_chat_is_named_with_its_rollouts_backend() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rollout = codex_home(dir.path());
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        let backend = |g: &Arc<Gate>| {
            g.lock()
                .seen()
                .get(CODEX_ID)
                .and_then(|c| c.backend.clone())
        };
        // No rollout yet: nothing known, and asked again on the next event.
        let mut early = codex("SessionStart", json!({}));
        early.payload["transcript_path"] = json!(dir.path().join("none.jsonl").to_string_lossy());
        assert!(p.handle(&early).is_empty());
        assert_eq!(backend(&g), None);
        // Its hooks never name the backend; its rollout's `session_meta` does.
        let mut pre = codex("PreToolUse", json!({"tool_name": "Bash"}));
        pre.payload["transcript_path"] = json!(rollout.to_string_lossy());
        assert!(p.handle(&pre).is_empty());
        assert_eq!(backend(&g).as_deref(), Some("DeepSeek"));
        assert_eq!(
            p.codex_backends.get(CODEX_ID),
            Some(&Some("DeepSeek".to_string())),
            "read once"
        );
    }

    #[test]
    fn a_turned_on_codex_chat_gets_its_history_and_its_rollouts_live_events_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rollout = codex_home(dir.path());
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        p.set_codex_logs(glassbox_core::codex::CodexLogs::new(Some(
            dir.path().to_path_buf(),
        )));
        // A Codex chat not turned on: noted, never followed, nothing to poll.
        assert!(
            p.handle(&codex("PreToolUse", json!({"tool_name": "Bash"})))
                .is_empty()
        );
        assert_eq!(p.live_wait(), None);

        // `$glassbox on` without a transcript path: the rollout is found by its id.
        let out = p.handle(&codex(
            "UserPromptSubmit",
            json!({"prompt": "$glassbox on"}),
        ));
        assert_eq!(chat_msgs(&out), vec![&on(CODEX_ID, true, true)]);
        assert_eq!(p.live_wait(), None, "a command is no turn");
        let fill = next_fill(&mut p);
        assert!(fill.ok);
        assert_eq!(
            g.lock()
                .watched()
                .get(CODEX_ID)
                .and_then(|e| e.transcript_path.as_deref())
                .map(std::path::PathBuf::from),
            Some(rollout.clone()),
            "found, it is the chat's"
        );
        assert_eq!(fill.title.as_deref(), Some("Parser port"));
        assert!(fill.events.iter().any(|e| matches!(&e.kind,
            EventKind::SessionStart { backend: Some(b), .. } if b == "DeepSeek")));
        assert!(fill.events.iter().any(|e| matches!(&e.kind,
            EventKind::UserPrompt { text } if text == "Earlier work")));

        // A turn: the hook's prompt, then a search only the rollout records.
        let out = p.handle(&codex(
            "UserPromptSubmit",
            json!({"prompt": "Find the zstd crate"}),
        ));
        assert_eq!(events(&out).len(), 1);
        assert_eq!(
            p.live_wait(),
            Some(Duration::from_millis(codex_live::POLL_MS))
        );
        append(
            &rollout,
            &json!({"timestamp": "2026-12-17T10:01:00.000Z", "type": "response_item",
            "payload": {"type": "web_search_call", "id": "ws_1",
                "action": {"type": "search", "query": "rust zstd"}}}),
        );
        let polled = p.poll_live();
        let starts: Vec<&str> = events(&polled)
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::ToolStart { tool, .. } => Some(tool.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(starts, ["web_search"]);
        assert!(p.poll_live().is_empty(), "read once");

        // A shell call both report: shown once.
        let pre = codex(
            "PreToolUse",
            json!({"tool_name": "Bash", "tool_use_id": "call_1",
            "tool_input": {"command": "ls"}}),
        );
        let out = p.handle(&pre);
        assert_eq!(
            events(&out)
                .iter()
                .filter(|e| matches!(e.kind, EventKind::ToolStart { .. }))
                .count(),
            1
        );
        append(
            &rollout,
            &json!({"timestamp": "2026-12-17T10:01:01.000Z", "type": "response_item",
            "payload": {"type": "function_call", "name": "exec_command", "call_id": "call_1",
                "arguments": "{\"cmd\":\"ls\"}"}}),
        );
        append(
            &rollout,
            &json!({"timestamp": "2026-12-17T10:01:02.000Z", "type": "event_msg",
            "payload": {"type": "agent_message", "message": "Found it."}}),
        );
        append(
            &rollout,
            &json!({"timestamp": "2026-12-17T10:01:02.000Z", "type": "event_msg",
            "payload": {"type": "token_count", "info": {"total_token_usage":
                {"input_tokens": 50, "cached_input_tokens": 0, "output_tokens": 5}}}}),
        );
        let out = p.handle(&codex(
            "Stop",
            json!({"last_assistant_message": "Found it."}),
        ));
        let kinds: Vec<&EventKind> = events(&out).iter().map(|e| &e.kind).collect();
        assert!(
            !kinds
                .iter()
                .any(|k| matches!(k, EventKind::ToolStart { .. })),
            "{kinds:?}"
        );
        assert_eq!(
            kinds
                .iter()
                .filter(|k| matches!(k, EventKind::AssistantText { .. }))
                .count(),
            1,
            "the rollout's message, not the Stop's copy: {kinds:?}"
        );
        assert!(kinds.iter().any(
            |k| matches!(k, EventKind::Usage { input_tokens: 50, cost_usd, .. } if *cost_usd == 0.0)
        ));
        assert!(kinds.iter().any(|k| matches!(k, EventKind::TurnEnd { .. })));
        assert_eq!(p.live_wait(), None, "idle: no polling");

        // Off: no longer followed.
        p.handle(&codex(
            "UserPromptSubmit",
            json!({"prompt": "$glassbox off"}),
        ));
        p.handle(&codex(
            "PreToolUse",
            json!({"tool_name": "Bash", "tool_use_id": "c9"}),
        ));
        assert_eq!(p.live_wait(), None);
    }

    /// A Codex chat found on disk turns on as `$glassbox on` does (its agent, folder and backend
    /// known, its history read), unless Codex is off under `[providers]`.
    #[test]
    fn a_codex_chat_picked_from_disk_turns_on_like_its_command() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rollout = codex_home(dir.path());
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        let cmd = || IngestCmd::WatchCodex {
            session: CODEX_ID.into(),
            transcript_path: rollout.to_string_lossy().into_owned(),
            cwd: Some("/w/app".into()),
            backend: Some("DeepSeek".into()),
        };
        g.set_provider_enabled(Provider::Codex, false);
        assert!(p.command(cmd()).is_empty(), "Codex is off");
        assert!(!g.lock().watched().contains(CODEX_ID));
        g.set_provider_enabled(Provider::Codex, true);
        let out = p.command(cmd());
        assert_eq!(chat_msgs(&out), vec![&on(CODEX_ID, false, true)]);
        {
            let gate = g.lock();
            let e = gate.watched().get(CODEX_ID).expect("on the watch list");
            assert_eq!(e.provider, Provider::Codex);
            assert_eq!(e.backend.as_deref(), Some("DeepSeek"));
            assert_eq!(e.cwd.as_deref(), Some("/w/app"));
        }
        let done = p
            .backfills()
            .recv_timeout(Duration::from_secs(10))
            .expect("backfill finishes");
        let fill = match p.finish_backfill(done).as_slice() {
            [UiMsg::Shard(f)] => f.clone(),
            other => panic!("one shard fill, got {other:?}"),
        };
        assert_eq!(fill.title.as_deref(), Some("Parser port"));
        assert!(fill.events.iter().any(|e| matches!(&e.kind,
            EventKind::UserPrompt { text } if text == "Earlier work")));
        // Its rollout is followed: its next turn is polled.
        p.handle(&codex("UserPromptSubmit", json!({"prompt": "More"})));
        assert!(p.live_wait().is_some());
    }

    #[test]
    fn a_codex_chat_turned_off_under_providers_mid_turn_is_no_longer_polled() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rollout = codex_home(dir.path());
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        p.set_codex_logs(glassbox_core::codex::CodexLogs::new(Some(
            dir.path().to_path_buf(),
        )));
        p.handle(&codex(
            "UserPromptSubmit",
            json!({"prompt": "$glassbox on"}),
        ));
        // Its rollout found (by id) and its history read.
        assert!(next_fill(&mut p).ok);
        p.handle(&codex("UserPromptSubmit", json!({"prompt": "Work"})));
        assert!(p.live_wait().is_some(), "mid-turn: polled");
        // Codex is turned off: its `Stop` will never be seen, so the next poll lets it go.
        g.set_provider_enabled(Provider::Codex, false);
        append(
            &rollout,
            &json!({"timestamp": "2026-12-17T10:01:00.000Z", "type": "event_msg",
            "payload": {"type": "agent_message", "message": "Still working."}}),
        );
        assert!(p.poll_live().is_empty());
        assert_eq!(p.live_wait(), None, "an agent turned off is not polled");
        // Turned back on: its next hook follows the rollout again.
        g.set_provider_enabled(Provider::Codex, true);
        p.handle(&codex("UserPromptSubmit", json!({"prompt": "More"})));
        assert!(p.live_wait().is_some());
    }

    // ---------------------------------------------------------------------------------------------
    // DeepSeek: provider toggles, later backends, DeepSeek Harness chats.

    /// A DeepSeek Harness hook envelope of `session` at `ts_ms`, in the folder `/dsh`.
    fn dsh(session: &str, event: &str, ts_ms: u64, extra: Value) -> Envelope {
        let mut env = hook(session, event, extra);
        env.payload["cwd"] = json!("/dsh");
        env.payload["transcript_path"] = json!("");
        env.payload["glassbox_provider"] = json!("deepseek_harness");
        env.ts_ms = ts_ms;
        env
    }

    #[test]
    fn events_of_a_provider_turned_off_are_dropped() {
        let g = gate(ChatsSetting::Every);
        let mut p = pipeline(&g);
        g.set_provider_enabled(Provider::DeepSeekHarness, false);
        assert!(!g.provider_enabled(Provider::DeepSeekHarness));
        assert!(g.provider_enabled(Provider::ClaudeCode));
        // Not even a chat command gets through, and nothing is noted.
        assert!(
            p.handle(&dsh(
                "d",
                "UserPromptSubmit",
                1,
                json!({"prompt": "/glassbox on"})
            ))
            .is_empty()
        );
        assert!(p.handle(&dsh("d", "Stop", 2, json!({}))).is_empty());
        assert!(g.lock().seen().get("d").is_none());
        assert!(g.lock().watched().get("d").is_none());
        assert_eq!(p.idle_deadline(), None, "a dropped chat is not tracked");
        // Other agents' events still come.
        assert!(!events(&p.handle(&prompt("c", "hi"))).is_empty());
        // Turned back on.
        g.set_provider_enabled(Provider::DeepSeekHarness, true);
        assert!(!events(&p.handle(&dsh("d", "Stop", 3, json!({})))).is_empty());
        // Claude Code itself can be turned off; envelopes that are not hook payloads still pass.
        g.set_provider_enabled(Provider::ClaudeCode, false);
        assert!(p.handle(&prompt("c", "again")).is_empty());
        let demo = Envelope::new(
            Source::Demo,
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "demo", "prompt": "x"}),
        );
        assert!(!events(&p.handle(&demo)).is_empty());
    }

    #[test]
    fn the_settings_choose_the_providers() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut s = crate::settings::Settings::default();
        s.apply_providers(&g);
        assert!(g.provider_enabled(Provider::ClaudeCode));
        assert!(g.provider_enabled(Provider::Codex));
        assert!(
            !g.provider_enabled(Provider::DeepSeekHarness),
            "experimental: off by default"
        );
        assert!(!g.provider_enabled(Provider::Codewhale));
        s.provider_deepseek_harness = true;
        s.provider_claude_code = false;
        s.apply_providers(&g);
        assert!(g.provider_enabled(Provider::DeepSeekHarness));
        assert!(!g.provider_enabled(Provider::ClaudeCode));
    }

    #[test]
    fn a_backend_named_later_updates_the_watched_chat() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        p.handle(&prompt("w", "/glassbox on"));
        let agent = |g: &Arc<Gate>| {
            g.lock()
                .watched()
                .get("w")
                .map(|e| (e.provider, e.backend.clone()))
        };
        assert_eq!(agent(&g), Some((Provider::ClaudeCode, None)));
        // No new SessionStart from Claude Code: a tool hook names the backend.
        let mut t = tool("w", "PreToolUse", "t1");
        t.payload["glassbox_backend"] = json!("DeepSeek");
        let out = p.handle(&t);
        assert_eq!(
            agent(&g),
            Some((Provider::ClaudeCode, Some("DeepSeek".into())))
        );
        // The model hears of it through the normaliser's announcement.
        let mut m = Model::new(100);
        for e in events(&out) {
            m.push(e.clone());
        }
        assert!(!m.anthropic_priced(&SessionKey::new("w")));
    }

    #[test]
    fn deepseek_harness_children_join_their_chat_and_idle_chats_close() {
        let g = gate(ChatsSetting::TurnedOn);
        let mut p = pipeline(&g);
        // Turned on by its own `/glassbox on`: no history to read (dsh passes no log).
        let out = p.handle(&dsh(
            "parent",
            "UserPromptSubmit",
            1_000,
            json!({"prompt": "/glassbox on"}),
        ));
        assert_eq!(chat_msgs(&out), [&on("parent", true, false)]);
        assert_eq!(p.backfills_pending(), 0);
        assert_eq!(
            g.lock().watched().get("parent").map(|e| e.provider),
            Some(Provider::DeepSeekHarness)
        );
        // A subagent arrives as a session of its own: it is shown as the chat's subagent.
        let out = p.handle(&dsh(
            "child",
            "SubagentStart",
            2_000,
            json!({"agent_type": "general-purpose"}),
        ));
        let ev = events(&out);
        assert!(ev.iter().all(|e| e.session.as_str() == "parent"));
        assert!(ev.iter().any(
            |e| matches!(&e.kind, EventKind::SubagentStart { agent_id, .. } if agent_id == "child")
        ));
        let out = p.handle(&dsh(
            "child",
            "PreToolUse",
            3_000,
            json!({"tool_name": "bash", "tool_use_id": "c1", "tool_input": {"command": "ls"}}),
        ));
        let ev = events(&out);
        assert!(
            ev.iter()
                .all(|e| e.session.as_str() == "parent" && e.agent.as_deref() == Some("child"))
        );
        assert!(
            ev.iter()
                .any(|e| matches!(&e.kind, EventKind::Command { command, .. } if command == "ls"))
        );
        // The child's own turn end does not end the chat's turn.
        assert!(p.handle(&dsh("child", "Stop", 4_000, json!({}))).is_empty());
        assert!(g.lock().watched().get("child").is_none());
        assert!(g.lock().seen().get("child").is_none());

        // Idle: nothing until ten minutes after the last event (the child's, at 4 s)...
        let idle = glassbox_core::deepseek::HARNESS_IDLE_CLOSE_MS;
        assert_eq!(p.idle_deadline(), Some(4_000 + idle));
        assert!(p.expire_idle(4_000 + idle - 1).is_empty());
        // ...then the chat ends, as a Claude Code chat does on SessionEnd.
        let out = p.expire_idle(4_000 + idle);
        let ev = events(&out);
        assert!(
            ev.iter().any(|e| e.session.as_str() == "parent"
                && matches!(&e.kind, EventKind::SessionEnd { reason: Some(r) } if r == "idle")),
            "{ev:?}"
        );
        assert_eq!(p.idle_deadline(), None);
        assert!(p.expire_idle(u64::MAX).is_empty());
        // It stays turned on: its next event opens it again.
        assert!(g.lock().watched().contains("parent"));
        assert!(
            !events(&p.handle(&dsh(
                "parent",
                "UserPromptSubmit",
                900_000_000,
                json!({"prompt": "go on"})
            )))
            .is_empty()
        );
        assert_eq!(p.idle_deadline(), Some(900_000_000 + idle));
    }
}
