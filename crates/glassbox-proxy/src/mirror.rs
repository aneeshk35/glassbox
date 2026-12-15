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
//! * at most [`BG_CAPACITY`] envelopes wait in the background sender, and at most one of them is
//!   large (from a line of at least [`LARGE_LINE_BYTES`]). A large line waits up to
//!   [`LARGE_DRAIN_WAIT`] for the previous large envelope to be written; if it is still pending
//!   the new line is dropped (and counted) before it is ever parsed.
//!
//! The synthetic exit event is never lost to a full queue: once the proxy is shutting down,
//! mirrored lines leave one background slot free, and [`Mirror::finish`] waits (bounded) for the
//! exit event itself to be written.

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use glassbox_core::ipc::{BackgroundSender, Ticket};
use glassbox_core::protocol::{Direction, Envelope, MAX_FRAME_BYTES, Source};
use serde_json::{Value, json};

use crate::splitter::Piece;

/// Most pieces queued for the mirror thread.
pub const QUEUE_CAPACITY: usize = 4096;
/// Most line bytes queued for the mirror thread.
pub const INFLIGHT_BUDGET: usize = 16 * 1024 * 1024;
/// Most envelopes queued in the background sender.
pub const BG_CAPACITY: usize = 64;
/// Lines at least this long are "large": only one of them may wait in the background sender.
pub const LARGE_LINE_BYTES: usize = 256 * 1024;
/// How long a large line waits for the previous large envelope to be written.
pub const LARGE_DRAIN_WAIT: Duration = Duration::from_millis(250);
/// How long the final flush may take before the proxy exits.
pub const FINAL_FLUSH: Duration = Duration::from_millis(300);

enum Msg {
    Piece(Direction, Piece),
    Synthetic(Value),
    /// The exit event, to be written by `deadline`; the worker stops after it.
    Finish {
        exit: Value,
        deadline: Instant,
    },
}

/// Handle used by the pumps and the main thread. Cheap to clone.
#[derive(Clone)]
pub struct Mirror {
    tx: Sender<Msg>,
    inflight: Arc<AtomicUsize>,
    dropped: Arc<AtomicU64>,
    shutting_down: Arc<AtomicBool>,
    done: Receiver<()>,
}

impl Mirror {
    /// Starts the mirror thread. Envelopes carry `server` as [`Envelope::server`].
    pub fn spawn(server: String) -> Self {
        let (tx, rx) = bounded::<Msg>(QUEUE_CAPACITY);
        let (done_tx, done) = bounded::<()>(1);
        let inflight = Arc::new(AtomicUsize::new(0));
        let shutting_down = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicU64::new(0));
        let mut worker = Worker {
            server,
            bg: BackgroundSender::spawn(BG_CAPACITY),
            inflight: Arc::clone(&inflight),
            dropped: Arc::clone(&dropped),
            shutting_down: Arc::clone(&shutting_down),
            pending: VecDeque::with_capacity(BG_CAPACITY + 1),
            pending_large: 0,
        };
        let spawned = std::thread::Builder::new()
            .name("glassbox-proxy-mirror".into())
            .spawn(move || {
                worker.run(&rx);
                let _ = done_tx.send(());
            });
        if spawned.is_err() {
            // No mirror thread: every offer fails fast once the queue is full, and `finish`
            // returns after its timeout. The pass-through is unaffected.
            shutting_down.store(true, Ordering::Relaxed);
        }
        Self {
            tx,
            inflight,
            dropped,
            shutting_down,
            done,
        }
    }

    /// Queues a piece for mirroring. Never blocks; returns `false` if it was dropped.
    pub fn offer(&self, dir: Direction, piece: Piece) -> bool {
        let weight = piece.weight();
        if self.inflight.load(Ordering::Relaxed).saturating_add(weight) > INFLIGHT_BUDGET {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        self.inflight.fetch_add(weight, Ordering::Relaxed);
        match self.tx.try_send(Msg::Piece(dir, piece)) {
            Ok(()) => true,
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                self.inflight.fetch_sub(weight, Ordering::Relaxed);
                self.dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// Queues the synthetic start event (contract: `{"glassbox_proxy_event":"start",...}`).
    pub fn start(&self, command: &str) {
        let _ = self.tx.try_send(Msg::Synthetic(start_payload(command)));
    }

    /// Lines not mirrored so far: dropped because a queue or the byte budget was full, or
    /// because the app did not take a large line in time.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Sends the synthetic exit event after everything already queued, then waits (bounded) for
    /// it to be written to the app. `signal` is the signal that ended the child (Unix). Returns
    /// within about `FINAL_FLUSH + LARGE_DRAIN_WAIT` plus a small margin even if the app is
    /// stalled or absent.
    pub fn finish(&self, code: Option<i32>, signal: Option<i32>) {
        self.shutting_down.store(true, Ordering::Relaxed);
        let margin = Duration::from_millis(100);
        let deadline = Instant::now() + FINAL_FLUSH + LARGE_DRAIN_WAIT + margin;
        let left = || deadline.saturating_duration_since(Instant::now());
        let exit = exit_payload(code, signal, None);
        let _ = self.tx.send_timeout(Msg::Finish { exit, deadline }, left());
        let _ = self.done.recv_timeout(left());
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

/// Builds the envelope for one mirrored piece. A line is forwarded as parsed JSON (unpaired
/// surrogate escapes repaired, see [`crate::json_repair`]); anything else as a JSON string.
pub fn piece_envelope(server: &str, dir: Direction, piece: &Piece) -> Envelope {
    let payload = match piece {
        Piece::Line(bytes) => {
            crate::json_repair::parse(bytes).unwrap_or_else(|| non_json_payload(bytes))
        }
        Piece::Oversized { total, head } => truncated_text(*total, head),
    };
    let mut env = Envelope::new(Source::Proxy, payload);
    env.server = Some(server.to_string());
    env.dir = Some(dir);
    env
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
    shutting_down: Arc<AtomicBool>,
    /// Envelopes handed to `bg` that are not written (or dropped by it) yet, oldest first. The
    /// flag marks a large one. `bg` works in order, so they resolve front to back.
    pending: VecDeque<(Ticket, bool)>,
    /// How many of `pending` are large.
    pending_large: usize,
}

impl Worker {
    fn run(&mut self, rx: &Receiver<Msg>) {
        while let Ok(msg) = rx.recv() {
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
                        drop(piece);
                        self.dropped.fetch_add(1, Ordering::Relaxed);
                    }
                    self.inflight.fetch_sub(weight, Ordering::Relaxed);
                }
                Msg::Synthetic(payload) => {
                    self.reap();
                    if self.pending.len() < BG_CAPACITY {
                        let env = proxy_envelope(&self.server, Direction::ServerToClient, payload);
                        self.enqueue(env, false);
                    }
                }
                Msg::Finish { exit, deadline } => {
                    // Lines admitted while shutting down leave a slot free; lines admitted before
                    // may not have, so wait (bounded) for room.
                    self.reap();
                    while self.pending.len() >= BG_CAPACITY && self.wait_front(deadline) {}
                    let env = proxy_envelope(&self.server, Direction::ServerToClient, exit);
                    if let Some(ticket) = self.bg.send_tracked(env) {
                        // Everything queued before it is written first, so this also flushes.
                        let _ = ticket.wait(deadline.saturating_duration_since(Instant::now()));
                    }
                    return;
                }
            }
        }
    }

    /// Whether a line may be enqueued now. A large line first waits up to [`LARGE_DRAIN_WAIT`]
    /// for the previous large envelope (not while shutting down: the exit event must not be held
    /// up). While shutting down one slot stays free for the exit event.
    fn admit(&mut self, large: bool) -> bool {
        self.reap();
        let shutting_down = self.shutting_down.load(Ordering::Relaxed);
        if large && self.pending_large > 0 && !shutting_down {
            let deadline = Instant::now() + LARGE_DRAIN_WAIT;
            while self.pending_large > 0 && self.wait_front(deadline) {}
        }
        let capacity = if shutting_down {
            BG_CAPACITY - 1
        } else {
            BG_CAPACITY
        };
        (!large || self.pending_large == 0) && self.pending.len() < capacity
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
