//! Mirroring proxied lines to the GlassBox app.
//!
//! The pump threads hand [`Piece`]s to [`Mirror::offer`], which never blocks: it drops the piece
//! when the bounded queue or the in-flight byte budget is exhausted. A dedicated mirror thread
//! parses each line into an [`Envelope`] (JSON parsing stays off the pass-through path) and
//! enqueues it on a [`BackgroundSender`], which owns the connection to the app.
//!
//! Every envelope is enqueued with [`BackgroundSender::send_tracked`], so the mirror thread knows
//! exactly which envelopes are still waiting to be written. That keeps memory bounded on both
//! sides of the mirror thread:
//! * the queue to the mirror thread holds at most [`QUEUE_CAPACITY`] pieces totalling at most
//!   [`INFLIGHT_BUDGET`] bytes (one piece is at most one 8 MiB line),
//! * at most [`LINE_SLOTS`] mirrored lines wait in the background sender, and at most one of them
//!   is large (from a line of at least [`LARGE_LINE_BYTES`]). A large line waits up to
//!   [`LARGE_DRAIN_WAIT`] for the previous large envelope to be written; if it is still pending
//!   the new line is dropped (and counted) before it is ever parsed.
//!
//! A JSON-RPC response that is not mirrored whole (over the 8 MiB line cap, or dropped as above)
//! is replaced by a small `{"glassbox_proxy_event":"dropped","id":...}` marker when its id can be
//! read from the start of the line (see [`crate::head`]), so the app can still end the call it
//! answers. Markers use slots that lines leave free.
//!
//! The synthetic exit event is always the last envelope and is never stuck behind a backlog:
//! [`Mirror::finish`] hands it to the mirror thread out of band, queued lines get at most
//! [`FINAL_FLUSH`] to be written, and whatever is still waiting then is discarded (and counted)
//! so the exit event goes next. The background sender always has room for it.

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TryRecvError, TrySendError, bounded, select};
use glassbox_core::ipc::{BackgroundSender, Ticket};
use glassbox_core::protocol::{Direction, Envelope, MAX_FRAME_BYTES, Source};
use serde_json::{Value, json};

use crate::head::{ResponseHead, response_head};
use crate::splitter::Piece;

/// Most pieces queued for the mirror thread.
pub const QUEUE_CAPACITY: usize = 4096;
/// Most line bytes queued for the mirror thread.
pub const INFLIGHT_BUDGET: usize = 16 * 1024 * 1024;
/// Most envelopes queued in the background sender.
pub const BG_CAPACITY: usize = 64;
/// Most mirrored lines queued in the background sender. The other slots are for drop markers
/// and the synthetic events; the last one is always free for the exit event.
pub const LINE_SLOTS: usize = BG_CAPACITY - 8;
/// Most drop markers waiting for the mirror thread.
pub const MARKER_CAPACITY: usize = 256;
/// Lines at least this long are "large": only one of them may wait in the background sender.
pub const LARGE_LINE_BYTES: usize = 256 * 1024;
/// How long a large line waits for the previous large envelope to be written.
pub const LARGE_DRAIN_WAIT: Duration = Duration::from_millis(250);
/// On exit: how long lines queued before the exit event may take to be written. What is still
/// queued after that is discarded, so the exit event is not held up by a backlog.
pub const FINAL_FLUSH: Duration = Duration::from_millis(500);
/// On exit: how long the exit event itself may take to be written, after [`FINAL_FLUSH`].
pub const EXIT_FLUSH: Duration = Duration::from_millis(400);

enum Msg {
    Piece(Direction, Piece),
    Synthetic(Value),
}

/// The exit event and the deadlines of the final flush (see [`Mirror::finish`]).
struct Finish {
    exit: Value,
    lines_until: Instant,
    deadline: Instant,
}

/// Handle used by the pumps and the main thread. Cheap to clone.
#[derive(Clone)]
pub struct Mirror {
    tx: Sender<Msg>,
    /// Drop markers built by the pumps (out of band: the piece queue may be full).
    markers: Sender<(Direction, Value)>,
    finish: Sender<Finish>,
    inflight: Arc<AtomicUsize>,
    dropped: Arc<AtomicU64>,
    discarded: Arc<AtomicU64>,
    shutting_down: Arc<AtomicBool>,
    done: Receiver<()>,
}

impl Mirror {
    /// Starts the mirror thread. Envelopes carry `server` as [`Envelope::server`].
    pub fn spawn(server: String) -> Self {
        let (tx, rx) = bounded::<Msg>(QUEUE_CAPACITY);
        let (markers, markers_rx) = bounded::<(Direction, Value)>(MARKER_CAPACITY);
        let (finish, finish_rx) = bounded::<Finish>(1);
        let (done_tx, done) = bounded::<()>(1);
        let inflight = Arc::new(AtomicUsize::new(0));
        let shutting_down = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicU64::new(0));
        let discarded = Arc::new(AtomicU64::new(0));
        let mut worker = Worker {
            server,
            bg: BackgroundSender::spawn(BG_CAPACITY),
            inflight: Arc::clone(&inflight),
            dropped: Arc::clone(&dropped),
            discarded: Arc::clone(&discarded),
            shutting_down: Arc::clone(&shutting_down),
            pending: VecDeque::with_capacity(BG_CAPACITY),
            pending_large: 0,
        };
        let spawned = std::thread::Builder::new()
            .name("glassbox-proxy-mirror".into())
            .spawn(move || {
                worker.run(&rx, &markers_rx, &finish_rx);
                let _ = done_tx.send(());
            });
        if spawned.is_err() {
            // No mirror thread: every offer fails fast once the queue is full, and `finish`
            // returns after its timeout. The pass-through is unaffected.
            shutting_down.store(true, Ordering::Relaxed);
        }
        Self {
            tx,
            markers,
            finish,
            inflight,
            dropped,
            discarded,
            shutting_down,
            done,
        }
    }

    /// Queues a piece for mirroring. Never blocks; returns `false` if it was dropped (a response
    /// is then replaced by a drop marker when possible).
    pub fn offer(&self, dir: Direction, piece: Piece) -> bool {
        let weight = piece.weight();
        if self.inflight.load(Ordering::Relaxed).saturating_add(weight) > INFLIGHT_BUDGET {
            self.drop_piece(dir, &piece);
            return false;
        }
        self.inflight.fetch_add(weight, Ordering::Relaxed);
        match self.tx.try_send(Msg::Piece(dir, piece)) {
            Ok(()) => true,
            Err(TrySendError::Full(msg) | TrySendError::Disconnected(msg)) => {
                self.inflight.fetch_sub(weight, Ordering::Relaxed);
                if let Msg::Piece(_, piece) = &msg {
                    self.drop_piece(dir, piece);
                }
                false
            }
        }
    }

    /// Counts a piece the pump could not queue, and queues its drop marker if it is a response.
    fn drop_piece(&self, dir: Direction, piece: &Piece) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
        if let Some(marker) = drop_marker(piece, "mirror busy") {
            let _ = self.markers.try_send((dir, marker));
        }
    }

    /// Queues the synthetic start event (contract: `{"glassbox_proxy_event":"start",...}`).
    pub fn start(&self, command: &str) {
        let _ = self.tx.try_send(Msg::Synthetic(start_payload(command)));
    }

    /// Lines not mirrored so far because a queue or the byte budget was full, or because the app
    /// did not take a large line in time.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Envelopes (lines, or drop markers) not mirrored because they were still waiting when the
    /// final flush ran out of time (see [`Mirror::finish`]).
    pub fn discarded(&self) -> u64 {
        self.discarded.load(Ordering::Relaxed)
    }

    /// Sends the synthetic exit event as the last envelope and waits (bounded) for it to be
    /// written to the app. Lines queued before it get [`FINAL_FLUSH`]; then the rest is dropped
    /// and the exit event gets [`EXIT_FLUSH`]. `signal` is the signal that ended the child
    /// (Unix). Returns within about `FINAL_FLUSH + EXIT_FLUSH` plus a small margin even if the
    /// app is stalled or absent.
    pub fn finish(&self, code: Option<i32>, signal: Option<i32>) {
        self.shutting_down.store(true, Ordering::Relaxed);
        let now = Instant::now();
        let lines_until = now + FINAL_FLUSH;
        let deadline = lines_until + EXIT_FLUSH;
        let exit = exit_payload(code, signal, None);
        let _ = self.finish.try_send(Finish {
            exit,
            lines_until,
            deadline,
        });
        let margin = Duration::from_millis(100);
        let _ = self
            .done
            .recv_timeout(deadline.saturating_duration_since(Instant::now()) + margin);
    }
}

/// Payload of the synthetic start envelope.
pub fn start_payload(command: &str) -> Value {
    json!({"glassbox_proxy_event": "start", "command": command})
}

/// Payload of the synthetic exit envelope. `signal` is added only when a signal ended the child
/// (Unix; `code` is then `128 + signal`), `error` only when the child failed to start.
pub fn exit_payload(code: Option<i32>, signal: Option<i32>, error: Option<&str>) -> Value {
    let mut v = json!({"glassbox_proxy_event": "exit", "code": code});
    if let Value::Object(map) = &mut v {
        if let Some(sig) = signal {
            map.insert("signal".into(), Value::from(sig));
        }
        if let Some(e) = error {
            map.insert("error".into(), Value::String(e.to_string()));
        }
    }
    v
}

/// Builds a proxy envelope for `payload` travelling in `dir`.
pub fn proxy_envelope(server: &str, dir: Direction, payload: Value) -> Envelope {
    let mut env = Envelope::new(Source::Proxy, payload);
    env.server = Some(server.to_string());
    env.dir = Some(dir);
    env
}

/// The key of the proxy's own lifecycle events and drop markers.
pub const EVENT_KEY: &str = "glassbox_proxy_event";
/// What [`EVENT_KEY`] in a proxied line is renamed to, so that the wrapped server (or its client)
/// cannot forge the proxy's lifecycle events: a line of theirs is never taken for one.
pub const FORWARDED_EVENT_KEY: &str = "glassbox_proxy_event_forwarded";

/// Builds the envelope for one mirrored piece. A line is forwarded as parsed JSON (unpaired
/// surrogate escapes repaired, see [`crate::json_repair`]; a top-level [`EVENT_KEY`] renamed to
/// [`FORWARDED_EVENT_KEY`]); anything else as a JSON string.
pub fn piece_envelope(server: &str, dir: Direction, piece: &Piece) -> Envelope {
    let payload = match piece {
        Piece::Line(bytes) => match crate::json_repair::parse(bytes) {
            Some(mut v) => {
                if let Value::Object(map) = &mut v
                    && let Some(forged) = map.remove(EVENT_KEY)
                {
                    map.insert(FORWARDED_EVENT_KEY.into(), forged);
                }
                v
            }
            None => non_json_payload(bytes),
        },
        Piece::Oversized { total, head } => {
            drop_marker(piece, "too large").unwrap_or_else(|| truncated_text(*total, head))
        }
    };
    let mut env = Envelope::new(Source::Proxy, payload);
    env.server = Some(server.to_string());
    env.dir = Some(dir);
    env
}

/// Payload of the marker that stands in for `piece` when it is a JSON-RPC response that is not
/// mirrored whole: `{"glassbox_proxy_event":"dropped","id":...,"error":bool,"bytes":N,
/// "reason":...}`. `None` if the piece is not a response whose id can be read.
pub fn drop_marker(piece: &Piece, reason: &str) -> Option<Value> {
    let (bytes, total) = match piece {
        Piece::Line(bytes) => (bytes.as_slice(), bytes.len() as u64),
        Piece::Oversized { total, head } => (head.as_slice(), *total),
    };
    let ResponseHead { id, error } = response_head(bytes)?;
    Some(json!({
        "glassbox_proxy_event": "dropped",
        "id": id,
        "error": error,
        "bytes": total,
        "reason": reason,
    }))
}

/// A non-JSON line as a JSON string. Escaping can grow it up to 6x (control characters), so a
/// line whose string would not fit in a frame is cut like an oversized one. Parsed JSON needs no
/// such check: re-serialising grows it by less than 4x and lines are at most 8 MiB.
fn non_json_payload(bytes: &[u8]) -> Value {
    let text = Value::String(String::from_utf8_lossy(bytes).into_owned());
    // Leave room for the rest of the envelope.
    let limit = MAX_FRAME_BYTES - 64 * 1024;
    if bytes.len() > limit / 6 && encoded_len(&text) > limit {
        let head = &bytes[..bytes.len().min(crate::splitter::OVERSIZED_HEAD_BYTES)];
        return truncated_text(bytes.len() as u64, head);
    }
    text
}

fn truncated_text(total: u64, head: &[u8]) -> Value {
    Value::String(format!(
        "[glassbox-proxy: {total}-byte line truncated] {}...",
        String::from_utf8_lossy(head)
    ))
}

/// Length of `value` serialised, computed without allocating it.
fn encoded_len(value: &Value) -> usize {
    struct Counter(usize);
    impl io::Write for Counter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    match serde_json::to_writer(&mut counter, value) {
        Ok(()) => counter.0,
        Err(_) => usize::MAX,
    }
}

struct Worker {
    server: String,
    bg: BackgroundSender,
    inflight: Arc<AtomicUsize>,
    dropped: Arc<AtomicU64>,
    /// See [`Mirror::discarded`].
    discarded: Arc<AtomicU64>,
    shutting_down: Arc<AtomicBool>,
    /// Envelopes handed to `bg` that are not written (or dropped by it) yet, oldest first. The
    /// flag marks a large one. `bg` works in order, so they resolve front to back.
    pending: VecDeque<(Ticket, bool)>,
    /// How many of `pending` are large.
    pending_large: usize,
}

impl Worker {
    fn run(
        &mut self,
        rx: &Receiver<Msg>,
        markers: &Receiver<(Direction, Value)>,
        finish: &Receiver<Finish>,
    ) {
        loop {
            // The exit event and markers go before queued pieces.
            if let Ok(f) = finish.try_recv() {
                self.finish(f, rx, markers);
                return;
            }
            if let Ok((dir, marker)) = markers.try_recv() {
                self.marker(dir, marker);
                continue;
            }
            select! {
                recv(finish) -> f => {
                    if let Ok(f) = f {
                        self.finish(f, rx, markers);
                    }
                    return;
                }
                recv(markers) -> m => match m {
                    Ok((dir, marker)) => self.marker(dir, marker),
                    Err(_) => return,
                },
                recv(rx) -> msg => match msg {
                    Ok(msg) => self.handle(msg),
                    Err(_) => return,
                },
            }
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Piece(dir, piece) => {
                let weight = piece.weight();
                let large = weight >= LARGE_LINE_BYTES;
                if self.admit(large) {
                    let env = piece_envelope(&self.server, dir, &piece);
                    drop(piece);
                    if !self.enqueue(env, large) {
                        self.dropped.fetch_add(1, Ordering::Relaxed);
                    }
                } else {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                    if let Some(marker) = drop_marker(&piece, "mirror busy") {
                        drop(piece);
                        self.marker(dir, marker);
                    }
                }
                self.inflight.fetch_sub(weight, Ordering::Relaxed);
            }
            Msg::Synthetic(payload) => {
                self.reap();
                if self.pending.len() < BG_CAPACITY - 1 {
                    let env = proxy_envelope(&self.server, Direction::ServerToClient, payload);
                    self.enqueue(env, false);
                }
            }
        }
    }

    /// Enqueues a drop marker if a slot other than the exit event's is free.
    fn marker(&mut self, dir: Direction, payload: Value) {
        self.reap();
        if self.pending.len() < BG_CAPACITY - 1 {
            let env = proxy_envelope(&self.server, dir, payload);
            self.enqueue(env, false);
        }
    }

    /// Mirrors what is still queued until `lines_until` and drops the rest, then sends the exit
    /// event as the last envelope and waits for it until `deadline`.
    fn finish(&mut self, f: Finish, rx: &Receiver<Msg>, markers: &Receiver<(Direction, Value)>) {
        loop {
            while let Ok((dir, marker)) = markers.try_recv() {
                if Instant::now() < f.lines_until {
                    self.marker(dir, marker);
                }
            }
            match rx.try_recv() {
                Ok(msg) if Instant::now() < f.lines_until => self.handle(msg),
                Ok(Msg::Piece(_, piece)) => {
                    self.discarded.fetch_add(1, Ordering::Relaxed);
                    self.inflight.fetch_sub(piece.weight(), Ordering::Relaxed);
                }
                Ok(Msg::Synthetic(_)) => {}
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        // Give what is queued in the background sender until `lines_until`, then put the exit
        // event ahead of whatever is left.
        while !self.pending.is_empty() && self.wait_front(f.lines_until) {}
        let discarded = std::mem::take(&mut self.pending);
        self.pending_large = 0;
        if !discarded.is_empty() {
            self.bg.discard_queued();
        }
        let env = proxy_envelope(&self.server, Direction::ServerToClient, f.exit);
        // Lines and markers leave a slot free, so this only fails if the sender's thread is gone.
        if let Some(ticket) = self.bg.send_tracked(env) {
            let _ = ticket.wait(f.deadline.saturating_duration_since(Instant::now()));
        }
        // Envelopes among them that never made it.
        let lost = discarded
            .iter()
            .filter(|(t, _)| t.wait(Duration::ZERO) != Some(true))
            .count();
        self.discarded.fetch_add(lost as u64, Ordering::Relaxed);
    }

    /// Whether a line may be enqueued now. A large line first waits up to [`LARGE_DRAIN_WAIT`]
    /// for the previous large envelope (not while shutting down: the exit event must not be held
    /// up). At most [`LINE_SLOTS`] lines wait in the background sender.
    fn admit(&mut self, large: bool) -> bool {
        self.reap();
        let shutting_down = self.shutting_down.load(Ordering::Relaxed);
        if large && self.pending_large > 0 && !shutting_down {
            let deadline = Instant::now() + LARGE_DRAIN_WAIT;
            while self.pending_large > 0 && self.wait_front(deadline) {}
        }
        (!large || self.pending_large == 0) && self.pending.len() < LINE_SLOTS
    }

    /// Enqueues `env`, tracking it. `false` if the background sender refused it (its queue is
    /// full or its thread is gone).
    fn enqueue(&mut self, env: Envelope, large: bool) -> bool {
        match self.bg.send_tracked(env) {
            Some(ticket) => {
                self.pending.push_back((ticket, large));
                self.pending_large += usize::from(large);
                true
            }
            None => false,
        }
    }

    /// Forgets every pending envelope that was written or dropped already.
    fn reap(&mut self) {
        while let Some((ticket, _)) = self.pending.front() {
            if ticket.wait(Duration::ZERO).is_none() {
                return;
            }
            self.pop_front();
        }
    }

    /// Waits until the oldest pending envelope resolves or `deadline` passes. `true` if it
    /// resolved (and was forgotten).
    fn wait_front(&mut self, deadline: Instant) -> bool {
        let Some((ticket, _)) = self.pending.front() else {
            return false;
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || ticket.wait(left).is_none() {
            return false;
        }
        self.pop_front();
        self.reap();
        true
    }

    fn pop_front(&mut self) {
        if let Some((_, large)) = self.pending.pop_front() {
            self.pending_large -= usize::from(large);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_payloads() {
        assert_eq!(
            start_payload("npx -y x"),
            json!({"glassbox_proxy_event":"start","command":"npx -y x"})
        );
        assert_eq!(
            exit_payload(Some(3), None, None),
            json!({"glassbox_proxy_event":"exit","code":3})
        );
        assert_eq!(
            exit_payload(None, None, None),
            json!({"glassbox_proxy_event":"exit","code":null})
        );
        assert_eq!(
            exit_payload(Some(139), Some(11), None),
            json!({"glassbox_proxy_event":"exit","code":139,"signal":11})
        );
        assert_eq!(
            exit_payload(Some(127), None, Some("not found")),
            json!({"glassbox_proxy_event":"exit","code":127,"error":"not found"})
        );
    }

    #[test]
    fn piece_envelopes() {
        let env = piece_envelope(
            "srv",
            Direction::ClientToServer,
            &Piece::Line(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_vec()),
        );
        assert_eq!(env.src, Source::Proxy);
        assert_eq!(env.server.as_deref(), Some("srv"));
        assert_eq!(env.dir, Some(Direction::ClientToServer));
        assert_eq!(env.payload["method"], "ping");

        let env = piece_envelope(
            "srv",
            Direction::ServerToClient,
            &Piece::Oversized {
                total: 9_000_000,
                head: b"{\"jsonrpc\"".to_vec(),
            },
        );
        let text = env.payload.as_str().unwrap_or_default();
        assert!(text.contains("9000000-byte line truncated"), "{text}");
        assert!(text.contains("{\"jsonrpc\""), "{text}");
    }

    /// A proxied line cannot pass for the proxy's own lifecycle event: its top-level event key
    /// is renamed, in either direction.
    #[test]
    fn proxied_lines_cannot_forge_lifecycle_events() {
        for dir in [Direction::ServerToClient, Direction::ClientToServer] {
            let env = piece_envelope(
                "srv",
                dir,
                &Piece::Line(br#"{"glassbox_proxy_event":"exit","code":0,"lost":true}"#.to_vec()),
            );
            assert!(env.payload.get(EVENT_KEY).is_none(), "{}", env.payload);
            assert_eq!(env.payload[FORWARDED_EVENT_KEY], "exit");
            assert_eq!(env.payload["code"], 0);
        }
        // Nested keys and the proxy's own events are left alone.
        let env = piece_envelope(
            "srv",
            Direction::ServerToClient,
            &Piece::Line(
                br#"{"jsonrpc":"2.0","id":1,"result":{"glassbox_proxy_event":"x"}}"#.to_vec(),
            ),
        );
        assert_eq!(env.payload["result"][EVENT_KEY], "x");
        assert_eq!(start_payload("x")[EVENT_KEY], "start");
    }

    #[test]
    fn unmirrored_responses_become_drop_markers() {
        // A response over the line cap: its id is read from the head the splitter kept.
        let env = piece_envelope(
            "srv",
            Direction::ServerToClient,
            &Piece::Oversized {
                total: 10_000_000,
                head:
                    br#"{"jsonrpc":"2.0","id":7,"result":{"content":[{"type":"image","data":"iVBO"#
                        .to_vec(),
            },
        );
        assert_eq!(
            env.payload,
            json!({"glassbox_proxy_event":"dropped","id":7,"error":false,"bytes":10_000_000,
                "reason":"too large"})
        );
        assert_eq!(env.dir, Some(Direction::ServerToClient));

        // A dropped line that fitted.
        let line = Piece::Line(br#"{"jsonrpc":"2.0","id":"a","error":{"code":-1}}"#.to_vec());
        assert_eq!(
            drop_marker(&line, "mirror busy"),
            Some(
                json!({"glassbox_proxy_event":"dropped","id":"a","error":true,"bytes":46,
                "reason":"mirror busy"})
            )
        );

        // Requests, notifications and non-JSON lines have none.
        for text in [
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/progress"}"#,
            "Server started",
        ] {
            assert_eq!(
                drop_marker(&Piece::Line(text.as_bytes().to_vec()), "x"),
                None
            );
        }
    }

    #[test]
    fn lone_surrogate_line_stays_json() {
        let env = piece_envelope(
            "srv",
            Direction::ServerToClient,
            &Piece::Line(br#"{"jsonrpc":"2.0","id":7,"result":{"text":"cut \ud83d"}}"#.to_vec()),
        );
        assert_eq!(env.payload["id"], 7);
        assert_eq!(env.payload["result"]["text"], "cut \u{FFFD}");
    }

    #[test]
    fn non_json_lines() {
        let env = piece_envelope(
            "srv",
            Direction::ServerToClient,
            &Piece::Line(b"Server started".to_vec()),
        );
        assert_eq!(env.payload, json!("Server started"));

        // 7 MiB of control characters would escape to ~42 MiB: cut instead of sending a frame
        // the app rejects.
        let env = piece_envelope(
            "srv",
            Direction::ServerToClient,
            &Piece::Line(vec![1u8; 7 * 1024 * 1024]),
        );
        let text = env.payload.as_str().unwrap_or_default();
        assert!(
            text.contains("7340032-byte line truncated"),
            "{}",
            &text[..80]
        );
        assert!(env.encode_line().len() <= MAX_FRAME_BYTES);

        // The same size of plain text fits and is kept whole.
        let env = piece_envelope(
            "srv",
            Direction::ServerToClient,
            &Piece::Line(vec![b'a'; 7 * 1024 * 1024]),
        );
        assert_eq!(env.payload.as_str().map(str::len), Some(7 * 1024 * 1024));
    }
}
