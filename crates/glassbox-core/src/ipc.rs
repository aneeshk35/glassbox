//! Local IPC between GlassBox producers and the app.
//!
//! * Windows: a named pipe (`\\.\pipe\glassbox-<user>`).
//! * macOS / Linux: a Unix domain socket file in a per-user directory.
//!
//! Producers must never slow Claude down, so every client API here is bounded in time:
//! [`send_with_deadline`] gives up after a deadline and [`BackgroundSender`] drops envelopes
//! instead of blocking when the app is slow or absent.

use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use interprocess::ConnectWaitMode;
use interprocess::local_socket::{
    ConnectOptions, GenericFilePath, GenericNamespaced, ListenerOptions, Name, Stream, prelude::*,
};

use crate::paths::{Endpoint, ipc_endpoint, ipc_endpoint_candidates, ipc_endpoint_overridden};
use crate::protocol::{Envelope, MAX_FRAME_BYTES};

/// Most simultaneous producer connections the app serves; extra connections are closed at once.
pub const MAX_CONNECTIONS: usize = 64;

fn name_for(ep: &Endpoint) -> io::Result<Name<'_>> {
    match ep {
        Endpoint::Namespaced(n) => n.as_str().to_ns_name::<GenericNamespaced>(),
        Endpoint::File(p) => p.as_path().to_fs_name::<GenericFilePath>(),
    }
}

/// Connects to the app, waiting at most `timeout` for the connection to be established.
///
/// The connection is only returned once the server is known to run as the current user (Windows:
/// the pipe is owned by the current user's SID; Unix: the peer's effective uid matches). A pipe or
/// socket held by anyone else fails with [`io::ErrorKind::PermissionDenied`] and nothing is sent.
///
/// Every endpoint of [`ipc_endpoint_candidates`] is tried in order (each with `timeout`), so a
/// producer also reaches an app that an older GlassBox started elsewhere. On failure the error is
/// the first endpoint's: only the one the app binds can make [`app_status`] report
/// [`AppStatus::Foreign`].
pub fn connect(timeout: Duration) -> io::Result<Stream> {
    connect_any(&ipc_endpoint_candidates(), timeout)
}

/// [`connect_to`] the first of `endpoints` that answers, or the first one's error.
fn connect_any(endpoints: &[Endpoint], timeout: Duration) -> io::Result<Stream> {
    let mut first_err = None;
    for ep in endpoints {
        match connect_to(ep, timeout) {
            Ok(stream) => return Ok(stream),
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    Err(first_err
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no IPC endpoint to try")))
}

/// [`connect`] to an explicit endpoint.
fn connect_to(ep: &Endpoint, timeout: Duration) -> io::Result<Stream> {
    let stream = open_stream(ep, timeout)?;
    verify_server(&stream)?;
    Ok(stream)
}

/// Opens a raw connection, honouring `timeout` even while the endpoint exists but is busy.
#[cfg(windows)]
fn open_stream(ep: &Endpoint, timeout: Duration) -> io::Result<Stream> {
    use interprocess::os::windows::named_pipe::{DuplexPipeStream, pipe_mode};
    use std::os::windows::io::OwnedHandle;
    match ep {
        Endpoint::Namespaced(name) => {
            // `interprocess`'s local-socket connect ignores the wait mode on Windows and waits
            // forever for a free pipe instance, so connect at the named-pipe level, where
            // `Timeout` is honoured, and wrap the handle afterwards.
            let pipe = DuplexPipeStream::<pipe_mode::Bytes>::connect_by_path_with_wait_mode(
                format!(r"\\.\pipe\{name}"),
                ConnectWaitMode::Timeout(timeout),
            )?;
            let handle = OwnedHandle::try_from(pipe)
                .map_err(|_| io::Error::other("named pipe stream unexpectedly split"))?;
            let inner =
                interprocess::os::windows::named_pipe::local_socket::Stream::try_from(handle)
                    .map_err(|e| io::Error::other(e.to_string()))?;
            Ok(Stream::from(inner))
        }
        Endpoint::File(_) => ConnectOptions::new()
            .name(name_for(ep)?)
            .wait_mode(ConnectWaitMode::Timeout(timeout))
            .connect_sync(),
    }
}

#[cfg(not(windows))]
fn open_stream(ep: &Endpoint, timeout: Duration) -> io::Result<Stream> {
    ConnectOptions::new()
        .name(name_for(ep)?)
        .wait_mode(ConnectWaitMode::Timeout(timeout))
        .connect_sync()
}

#[cfg(windows)]
fn verify_server(stream: &Stream) -> io::Result<()> {
    crate::ipc_auth::verify_server(stream)
}

#[cfg(unix)]
fn verify_server(stream: &Stream) -> io::Result<()> {
    crate::ipc_auth::verify_peer(stream)
}

#[cfg(not(any(windows, unix)))]
fn verify_server(_stream: &Stream) -> io::Result<()> {
    Ok(())
}

/// Whether the app can be reached, as seen by [`app_status`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppStatus {
    /// A GlassBox app of the current user accepts connections.
    Running,
    /// Nothing is listening (or it did not answer in time).
    NotRunning,
    /// The endpoint exists but belongs to another user (or denies us access). Producers never
    /// send to it, and the app cannot bind it.
    Foreign,
}

/// Probes the endpoint for up to 200 ms.
pub fn app_status() -> AppStatus {
    match connect(Duration::from_millis(200)) {
        Ok(_) => AppStatus::Running,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => AppStatus::Foreign,
        Err(_) => AppStatus::NotRunning,
    }
}

/// Returns true if a GlassBox app of the current user is accepting connections right now. An
/// endpoint held by another user counts as not running (see [`app_status`]).
pub fn is_app_running() -> bool {
    app_status() == AppStatus::Running
}

/// Connects, writes every envelope and flushes. Blocks; prefer [`send_with_deadline`] or
/// [`BackgroundSender`] from anything on Claude's critical path.
pub fn send_blocking(envs: &[Envelope], connect_timeout: Duration) -> io::Result<()> {
    let mut stream = connect(connect_timeout)?;
    for env in envs {
        stream.write_all(&env.encode_line())?;
    }
    stream.flush()
}

/// Sends envelopes on a helper thread and waits at most `deadline` for it to finish.
///
/// Returns `true` if everything was written before the deadline. On `false` the helper thread is
/// left to finish (or fail) on its own; a short-lived process such as the hook simply exits and
/// the OS tears the thread down, so Claude is never held up for longer than `deadline`.
pub fn send_with_deadline(envs: Vec<Envelope>, deadline: Duration) -> bool {
    let (done_tx, done_rx) = bounded::<bool>(1);
    let spawned = std::thread::Builder::new()
        .name("glassbox-send".into())
        .spawn(move || {
            let ok = send_blocking(&envs, deadline).is_ok();
            let _ = done_tx.send(ok);
        });
    if spawned.is_err() {
        return false;
    }
    done_rx.recv_timeout(deadline).unwrap_or(false)
}

/// A long-lived, never-blocking sender for producers that emit many envelopes (MCP server, proxy).
///
/// [`BackgroundSender::send`] only enqueues. A worker thread owns the connection and connects
/// lazily, at most every [`BackgroundSender::RECONNECT_EVERY`] while the app is unreachable. When
/// a write fails (typically because the app restarted) the worker reconnects at once and writes
/// the same envelope again; only if that also fails is it dropped. When the queue is full new
/// envelopes are dropped and counted.
#[derive(Clone)]
pub struct BackgroundSender {
    tx: Sender<Queued>,
    dropped: Arc<AtomicU64>,
    /// Envelopes accepted by the queue whose write (or drop) has not finished yet.
    in_flight: Arc<AtomicUsize>,
    /// Connections the worker has opened so far.
    connections: Arc<AtomicU64>,
    /// Sequence number of the next envelope enqueued.
    next_seq: Arc<AtomicU64>,
    /// Envelopes with a lower sequence number are dropped instead of written
    /// ([`BackgroundSender::discard_queued`]).
    discard_below: Arc<AtomicU64>,
}

/// One queued envelope and, for [`BackgroundSender::send_tracked`], where to report its fate.
struct Queued {
    env: Envelope,
    done: Option<Sender<bool>>,
    seq: u64,
}

/// Reports whether one envelope sent with [`BackgroundSender::send_tracked`] was written.
#[derive(Debug)]
pub struct Ticket {
    rx: Receiver<bool>,
    outcome: std::cell::Cell<Option<bool>>,
}

impl Ticket {
    /// Waits up to `timeout` for the envelope's fate: `Some(true)` once written to the app,
    /// `Some(false)` if it was dropped, `None` while it is still queued or being written. The
    /// outcome is remembered, so later calls return it again at once.
    pub fn wait(&self, timeout: Duration) -> Option<bool> {
        if let Some(v) = self.outcome.get() {
            return Some(v);
        }
        let v = match self.rx.recv_timeout(timeout) {
            Ok(v) => v,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => return None,
            // The worker discarded it without reporting (it is gone): treat as dropped.
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => false,
        };
        self.outcome.set(Some(v));
        Some(v)
    }
}

impl BackgroundSender {
    /// Minimum time between connection attempts while the app is unreachable.
    pub const RECONNECT_EVERY: Duration = Duration::from_millis(750);

    /// Starts the worker thread with a queue of `capacity` envelopes.
    pub fn spawn(capacity: usize) -> Self {
        Self::spawn_with(capacity, || connect(Duration::from_millis(100)))
    }

    /// Like [`BackgroundSender::spawn`] with a custom connector (tests).
    fn spawn_with<W, F>(capacity: usize, connector: F) -> Self
    where
        W: Write,
        F: FnMut() -> io::Result<W> + Send + 'static,
    {
        let (tx, rx) = bounded::<Queued>(capacity.max(1));
        let dropped = Arc::new(AtomicU64::new(0));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let connections = Arc::new(AtomicU64::new(0));
        let discard_below = Arc::new(AtomicU64::new(0));
        let worker = Worker {
            dropped: Arc::clone(&dropped),
            in_flight: Arc::clone(&in_flight),
            connections: Arc::clone(&connections),
            discard_below: Arc::clone(&discard_below),
        };
        let _ = std::thread::Builder::new()
            .name("glassbox-bg-send".into())
            .spawn(move || worker.run(&rx, connector));
        Self {
            tx,
            dropped,
            in_flight,
            connections,
            next_seq: Arc::new(AtomicU64::new(0)),
            discard_below,
        }
    }

    /// Enqueues an envelope. Returns `false` (and counts a drop) if the queue is full or the worker
    /// is gone. Never blocks.
    pub fn send(&self, env: Envelope) -> bool {
        self.enqueue(env, None)
    }

    /// Like [`BackgroundSender::send`], but returns a [`Ticket`] that tells whether this very
    /// envelope was written. `None` means it was dropped at once (queue full or worker gone).
    pub fn send_tracked(&self, env: Envelope) -> Option<Ticket> {
        let (done_tx, done_rx) = bounded::<bool>(1);
        self.enqueue(env, Some(done_tx)).then(|| Ticket {
            rx: done_rx,
            outcome: std::cell::Cell::new(None),
        })
    }

    fn enqueue(&self, env: Envelope, done: Option<Sender<bool>>) -> bool {
        // Count before queueing so `flush` can never observe the item as finished early.
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        match self.tx.try_send(Queued { env, done, seq }) {
            Ok(()) => true,
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                self.in_flight.fetch_sub(1, Ordering::SeqCst);
                self.dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// Drops every envelope enqueued so far that the worker has not started writing yet: they
    /// are counted as dropped and their tickets report `Some(false)`. Envelopes enqueued later are
    /// written as usual, so a producer about to exit can put its last envelope ahead of a backlog
    /// (at most the one envelope being written right now still goes first).
    pub fn discard_queued(&self) {
        let upto = self.next_seq.load(Ordering::SeqCst);
        self.discard_below.fetch_max(upto, Ordering::SeqCst);
    }

    /// Number of envelopes dropped so far (queue full, app unreachable or write failure).
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Number of connections the worker has opened so far. A count above 1 means the worker
    /// reconnected, typically because the app restarted, and a restarted app has lost whatever
    /// state earlier envelopes built (e.g. a scene), even though no envelope was dropped. The count
    /// is updated before the outcome of the envelope that needed the connection is reported on
    /// its [`Ticket`].
    pub fn connections(&self) -> u64 {
        self.connections.load(Ordering::SeqCst)
    }

    /// Waits up to `timeout` until every envelope accepted so far has been written to the app (or
    /// given up on), not merely taken off the queue. Used right before a producer exits, so its
    /// last envelopes are not lost. Returns `true` if everything was handled in time.
    pub fn flush(&self, timeout: Duration) -> bool {
        let start = Instant::now();
        loop {
            if self.in_flight.load(Ordering::SeqCst) == 0 {
                return true;
            }
            if start.elapsed() >= timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// State shared between a [`BackgroundSender`] and its worker thread.
struct Worker {
    dropped: Arc<AtomicU64>,
    in_flight: Arc<AtomicUsize>,
    connections: Arc<AtomicU64>,
    discard_below: Arc<AtomicU64>,
}

impl Worker {
    fn run<W: Write>(&self, rx: &Receiver<Queued>, mut connector: impl FnMut() -> io::Result<W>) {
        let mut conn: Option<W> = None;
        let mut last_attempt: Option<Instant> = None;
        let mut try_connect = |last_attempt: &mut Option<Instant>| -> Option<W> {
            let due = last_attempt.is_none_or(|t| t.elapsed() >= BackgroundSender::RECONNECT_EVERY);
            if !due {
                return None;
            }
            *last_attempt = Some(Instant::now());
            let conn = connector().ok();
            if conn.is_some() {
                self.connections.fetch_add(1, Ordering::SeqCst);
            }
            conn
        };
        while let Ok(Queued { env, done, seq }) = rx.recv() {
            if seq < self.discard_below.load(Ordering::SeqCst) {
                drop(env);
                self.dropped.fetch_add(1, Ordering::Relaxed);
                if let Some(done) = done {
                    let _ = done.try_send(false);
                }
                self.in_flight.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let line = env.encode_line();
            drop(env);
            let mut written = false;
            // At most two attempts: the current connection (or a fresh one), then one reconnect
            // after a failed write, e.g. on the first write after the app restarted.
            for attempt in 0..2 {
                if conn.is_none() {
                    conn = try_connect(&mut last_attempt);
                }
                let Some(stream) = conn.as_mut() else {
                    break;
                };
                if stream
                    .write_all(&line)
                    .and_then(|()| stream.flush())
                    .is_ok()
                {
                    written = true;
                    break;
                }
                conn = None;
                if attempt == 0 {
                    // Allow the immediate reconnect even if the last attempt was recent: the
                    // failure was on an established connection, not a refused connect.
                    last_attempt = None;
                }
            }
            if !written {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            if let Some(done) = done {
                let _ = done.try_send(written);
            }
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Statistics the app shows in its status bar.
#[derive(Default, Debug)]
pub struct ServerStats {
    /// Envelopes decoded and delivered to the app.
    pub received: AtomicU64,
    /// Frames rejected (too large, invalid JSON, wrong version) or dropped because the app queue
    /// was full.
    pub rejected: AtomicU64,
    /// Currently open producer connections.
    pub connections: AtomicUsize,
}

/// The app side: accepts producer connections and forwards decoded envelopes to a channel.
pub struct IpcServer {
    listener: LocalSocketListener,
    endpoint: Endpoint,
    stats: Arc<ServerStats>,
    /// Exclusive lock held for the server's lifetime (Unix socket files only), so a second app
    /// starting at the same moment can never replace this one's socket.
    bind_lock: Option<std::fs::File>,
}

impl IpcServer {
    /// Binds the endpoint.
    ///
    /// Fails with [`io::ErrorKind::AddrInUse`] if another GlassBox app of this user is already
    /// listening (or is binding right now), and with [`io::ErrorKind::PermissionDenied`] if the
    /// endpoint is held by another user. A stale socket file left by a crashed app is replaced.
    pub fn bind() -> io::Result<Self> {
        let endpoint = ipc_endpoint();
        let bind_lock = match &endpoint {
            Endpoint::File(path) => {
                if !ipc_endpoint_overridden()
                    && let Some(dir) = path.parent()
                {
                    prepare_socket_dir(dir)?;
                }
                Some(acquire_bind_lock(path)?)
            }
            Endpoint::Namespaced(_) => None,
        };
        match app_status() {
            AppStatus::Running => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "another GlassBox app is already running",
                ));
            }
            AppStatus::Foreign => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "the GlassBox IPC endpoint {endpoint} is held by another user; \
                         set GLASSBOX_SOCKET to use a different endpoint"
                    ),
                ));
            }
            AppStatus::NotRunning => {}
        }
        let listener = listener_options(&endpoint)?.create_sync()?;
        #[cfg(unix)]
        if let Endpoint::File(path) = &endpoint {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(Self {
            listener,
            endpoint,
            stats: Arc::new(ServerStats::default()),
            bind_lock,
        })
    }

    /// The endpoint actually bound, for display.
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Shared counters, readable while the server runs.
    pub fn stats(&self) -> Arc<ServerStats> {
        Arc::clone(&self.stats)
    }

    /// Runs the accept loop on a new thread. Each connection gets its own reader thread. Decoded
    /// envelopes go to `tx` with `try_send`, so a slow consumer causes drops, never back-pressure on
    /// producers. `on_envelope` is called after each successful delivery (the app passes a no-op:
    /// its ingest thread wakes the UI only for envelopes that change what is shown). Connections
    /// from other users are closed unread.
    pub fn spawn(
        self,
        tx: Sender<Envelope>,
        on_envelope: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<JoinHandle<()>> {
        let on_envelope: Arc<dyn Fn() + Send + Sync> = Arc::new(on_envelope);
        std::thread::Builder::new()
            .name("glassbox-ipc-accept".into())
            .spawn(move || {
                // Keep the bind lock alive for as long as the accept loop runs.
                let _lock = self.bind_lock;
                for conn in self.listener.incoming() {
                    let stream = match conn {
                        Ok(s) => s,
                        Err(e) => {
                            log::warn!("ipc accept failed: {e}");
                            std::thread::sleep(Duration::from_millis(50));
                            continue;
                        }
                    };
                    if let Err(e) = verify_client(&stream) {
                        log::warn!("ipc connection refused: {e}");
                        continue;
                    }
                    if self.stats.connections.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
                        drop(stream);
                        continue;
                    }
                    self.stats.connections.fetch_add(1, Ordering::Relaxed);
                    let stats = Arc::clone(&self.stats);
                    let tx = tx.clone();
                    let wake = Arc::clone(&on_envelope);
                    let spawned = std::thread::Builder::new()
                        .name("glassbox-ipc-conn".into())
                        .spawn(move || {
                            serve_connection(stream, &tx, &stats, wake.as_ref());
                            stats.connections.fetch_sub(1, Ordering::Relaxed);
                        });
                    if spawned.is_err() {
                        self.stats.connections.fetch_sub(1, Ordering::Relaxed);
                    }
                }
            })
    }
}

/// Listener options for `endpoint`: on Windows the pipe gets an explicit owner-only security
/// descriptor; on Unix the socket file may replace a stale one (the caller holds the bind lock).
/// Binds a bare listener at `endpoint` with the same owner-only security as [`IpcServer`], but
/// without its single-instance checks or accept loop. For tests that stand in for the app.
#[doc(hidden)]
pub fn bind_test_listener(endpoint: &Endpoint) -> io::Result<LocalSocketListener> {
    listener_options(endpoint)?.create_sync()
}

fn listener_options(endpoint: &Endpoint) -> io::Result<ListenerOptions<'_>> {
    let opts = ListenerOptions::new()
        .name(name_for(endpoint)?)
        .reclaim_name(true)
        .try_overwrite(true);
    #[cfg(windows)]
    let opts = {
        use interprocess::os::windows::local_socket::ListenerOptionsExt;
        opts.security_descriptor(crate::ipc_auth::owner_only_security_descriptor()?)
    };
    Ok(opts)
}

/// Server-side peer check. On Windows the pipe's security descriptor already admits only the
/// current user and SYSTEM; on Unix the peer's effective uid must match.
#[cfg(unix)]
fn verify_client(stream: &Stream) -> io::Result<()> {
    crate::ipc_auth::verify_peer(stream)
}

#[cfg(not(unix))]
fn verify_client(_stream: &Stream) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn prepare_socket_dir(dir: &Path) -> io::Result<()> {
    crate::ipc_auth::ensure_private_dir(dir)
}

#[cfg(not(unix))]
fn prepare_socket_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// Path of the lock file guarding the socket file at `socket`.
fn bind_lock_path(socket: &Path) -> PathBuf {
    let mut name = socket.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    socket.with_file_name(name)
}

/// Takes the exclusive bind lock next to `socket`, failing with [`io::ErrorKind::AddrInUse`] if
/// another process holds it. The lock is released when the returned file is dropped (or the
/// process exits, including on a crash), so it never goes stale.
fn acquire_bind_lock(socket: &Path) -> io::Result<std::fs::File> {
    let path = bind_lock_path(socket);
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(&path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "another GlassBox app is already running (or starting)",
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

/// Most proxy processes tracked on one connection (a proxy uses one connection; this only bounds
/// a misbehaving producer).
const MAX_PROXIES_PER_CONNECTION: usize = 16;
/// How long delivering a synthetic exit event may wait for room in the app's queue.
const LOST_EXIT_WAIT: Duration = Duration::from_millis(500);

/// The proxy processes ((server, pid)) that sent envelopes on one connection and have not sent
/// their exit event yet. When the connection closes without it (the proxy was killed outright),
/// [`ProxyWatch::lost`] makes one for each, so the app ends their sessions and pending calls.
#[derive(Default)]
struct ProxyWatch {
    live: Vec<(Option<String>, u32)>,
}

impl ProxyWatch {
    /// The proxy process `env` comes from, and whether it is its exit event. `None` for other
    /// producers.
    fn identify(env: &Envelope) -> Option<(Option<String>, u32, bool)> {
        (env.src == crate::protocol::Source::Proxy).then(|| {
            let exit = env
                .payload
                .get("glassbox_proxy_event")
                .and_then(serde_json::Value::as_str)
                == Some("exit");
            (env.server.clone(), env.pid, exit)
        })
    }

    /// Notes an envelope from proxy (`server`, `pid`); `delivered` says whether it reached the
    /// app's queue. A delivered exit event ends the watch; anything else starts it.
    fn note(&mut self, (server, pid, exit): (Option<String>, u32, bool), delivered: bool) {
        let pos = self
            .live
            .iter()
            .position(|(s, p)| *p == pid && *s == server);
        match pos {
            Some(i) if exit && delivered => {
                self.live.swap_remove(i);
            }
            None if !(exit && delivered) && self.live.len() < MAX_PROXIES_PER_CONNECTION => {
                self.live.push((server, pid));
            }
            _ => {}
        }
    }

    /// Exit events (`{"glassbox_proxy_event":"exit","code":null,"lost":true}`) for every proxy
    /// that did not send its own.
    fn lost(self) -> impl Iterator<Item = Envelope> {
        self.live.into_iter().map(|(server, pid)| {
            let mut env = Envelope::new(
                crate::protocol::Source::Proxy,
                serde_json::json!({"glassbox_proxy_event": "exit", "code": null, "lost": true}),
            );
            env.server = server;
            env.pid = pid;
            env.dir = Some(crate::protocol::Direction::ServerToClient);
            env
        })
    }
}

fn serve_connection(
    stream: Stream,
    tx: &Sender<Envelope>,
    stats: &ServerStats,
    wake: &(dyn Fn() + Send + Sync),
) {
    let mut reader = BufReader::with_capacity(64 * 1024, stream);
    let mut buf = Vec::with_capacity(8 * 1024);
    let mut proxies = ProxyWatch::default();
    loop {
        match read_frame(&mut reader, &mut buf, MAX_FRAME_BYTES) {
            Ok(Frame::Line) => match Envelope::decode_line(&buf) {
                Ok(env) => {
                    let proxy = ProxyWatch::identify(&env);
                    let sent = tx.try_send(env);
                    if let Some(proxy) = proxy {
                        proxies.note(proxy, sent.is_ok());
                    }
                    match sent {
                        Ok(()) => {
                            stats.received.fetch_add(1, Ordering::Relaxed);
                            wake();
                        }
                        Err(TrySendError::Full(_)) => {
                            stats.rejected.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(TrySendError::Disconnected(_)) => return,
                    }
                }
                Err(crate::protocol::ProtocolError::Empty) => {}
                Err(e) => {
                    log::debug!("ipc frame rejected: {e}");
                    stats.rejected.fetch_add(1, Ordering::Relaxed);
                }
            },
            Ok(Frame::TooLarge) => {
                stats.rejected.fetch_add(1, Ordering::Relaxed);
            }
            Ok(Frame::Eof) | Err(_) => {
                for env in proxies.lost() {
                    if tx.send_timeout(env, LOST_EXIT_WAIT).is_err() {
                        break;
                    }
                    stats.received.fetch_add(1, Ordering::Relaxed);
                    wake();
                }
                return;
            }
        }
        // Do not let one huge frame pin memory for the lifetime of a long-lived connection.
        if buf.capacity() > 1024 * 1024 {
            buf = Vec::with_capacity(8 * 1024);
        }
    }
}

/// Result of [`read_frame`].
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    /// `buf` holds one complete line (without the trailing `\n`).
    Line,
    /// A line longer than the limit was read and discarded; `buf` is empty.
    TooLarge,
    /// The peer closed the stream. Any trailing bytes without a newline are delivered as a final
    /// `Line` first.
    Eof,
}

/// Reads one `\n`-terminated line into `buf` (cleared first), never buffering more than `max`
/// bytes. Oversized lines are skipped up to their newline and reported as [`Frame::TooLarge`].
pub fn read_frame<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>, max: usize) -> io::Result<Frame> {
    buf.clear();
    let mut oversized = false;
    loop {
        let available = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if available.is_empty() {
            return Ok(if oversized {
                Frame::TooLarge
            } else if buf.is_empty() {
                Frame::Eof
            } else {
                Frame::Line
            });
        }
        let (chunk, found_newline) = match available.iter().position(|b| *b == b'\n') {
            Some(i) => (&available[..i], true),
            None => (available, false),
        };
        let consumed = chunk.len() + usize::from(found_newline);
        if !oversized {
            if buf.len() + chunk.len() > max {
                oversized = true;
                buf.clear();
            } else {
                buf.extend_from_slice(chunk);
            }
        }
        reader.consume(consumed);
        if found_newline {
            return Ok(if oversized {
                Frame::TooLarge
            } else {
                Frame::Line
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Source;
    use serde_json::json;
    use std::io::Cursor;

    #[test]
    fn read_frame_splits_lines() {
        let mut r = BufReader::with_capacity(4, Cursor::new(b"abc\ndefgh\n\nlast".to_vec()));
        let mut buf = Vec::new();
        assert_eq!(read_frame(&mut r, &mut buf, 100).unwrap(), Frame::Line);
        assert_eq!(buf, b"abc");
        assert_eq!(read_frame(&mut r, &mut buf, 100).unwrap(), Frame::Line);
        assert_eq!(buf, b"defgh");
        assert_eq!(read_frame(&mut r, &mut buf, 100).unwrap(), Frame::Line);
        assert_eq!(buf, b"");
        assert_eq!(read_frame(&mut r, &mut buf, 100).unwrap(), Frame::Line);
        assert_eq!(buf, b"last");
        assert_eq!(read_frame(&mut r, &mut buf, 100).unwrap(), Frame::Eof);
    }

    #[test]
    fn read_frame_skips_oversized() {
        let mut r = BufReader::with_capacity(3, Cursor::new(b"0123456789\nok\n".to_vec()));
        let mut buf = Vec::new();
        assert_eq!(read_frame(&mut r, &mut buf, 5).unwrap(), Frame::TooLarge);
        assert!(buf.is_empty());
        assert_eq!(read_frame(&mut r, &mut buf, 5).unwrap(), Frame::Line);
        assert_eq!(buf, b"ok");
    }

    #[test]
    fn end_to_end_over_real_socket() {
        let unique = format!("glassbox-test-{}-{}", std::process::id(), crate::now_ms());
        let ep = if cfg!(windows) {
            unique.clone()
        } else {
            std::env::temp_dir()
                .join(format!("{unique}.sock"))
                .to_string_lossy()
                .into_owned()
        };
        // Use a unique endpoint so the test never collides with a running GlassBox app.
        with_socket_env(&ep, || {
            let server = IpcServer::bind().expect("bind");
            let (tx, rx) = bounded(16);
            let _h = server.spawn(tx, || {}).expect("spawn");
            let env = Envelope::new(Source::Demo, json!({"hello":"world"}));
            assert!(send_with_deadline(
                vec![env.clone(), env.clone()],
                Duration::from_secs(2)
            ));
            let got = rx.recv_timeout(Duration::from_secs(2)).expect("first");
            assert_eq!(got.payload, json!({"hello":"world"}));
            rx.recv_timeout(Duration::from_secs(2)).expect("second");
            assert!(is_app_running());
            assert!(
                IpcServer::bind().is_err(),
                "second bind must fail while first runs"
            );

            let bg = BackgroundSender::spawn(8);
            assert!(bg.send(Envelope::new(Source::Proxy, json!(1))));
            assert!(bg.flush(Duration::from_secs(2)));
            let got = rx.recv_timeout(Duration::from_secs(2)).expect("bg");
            assert_eq!(got.src, Source::Proxy);

            let ticket = bg
                .send_tracked(Envelope::new(Source::Mcp, json!(2)))
                .expect("queued");
            assert_eq!(ticket.wait(Duration::from_secs(2)), Some(true));
            let got = rx.recv_timeout(Duration::from_secs(2)).expect("tracked");
            assert_eq!(got.src, Source::Mcp);
            assert_eq!(bg.dropped(), 0);

            // A proxy whose connection closes without its exit event (killed outright) gets one
            // made for it; a proxy that sent its own does not.
            let proxy = |pid: u32, payload: serde_json::Value| {
                let mut e = Envelope::new(Source::Proxy, payload);
                e.server = Some("srv".into());
                e.pid = pid;
                e
            };
            let start = json!({"glassbox_proxy_event":"start","command":"x"});
            let exit = json!({"glassbox_proxy_event":"exit","code":0});
            send_blocking(
                &[
                    proxy(7001, start.clone()),
                    proxy(7002, start),
                    proxy(7001, json!({"jsonrpc":"2.0","id":1,"method":"tools/call"})),
                    proxy(7002, exit.clone()),
                ],
                Duration::from_secs(2),
            )
            .expect("send");
            let mut got = Vec::new();
            for _ in 0..5 {
                got.push(
                    rx.recv_timeout(Duration::from_secs(5))
                        .expect("proxy envelope"),
                );
            }
            assert_eq!(got[3].payload, exit);
            let lost = &got[4];
            assert_eq!(lost.src, Source::Proxy);
            assert_eq!(lost.pid, 7001);
            assert_eq!(lost.server.as_deref(), Some("srv"));
            assert_eq!(
                lost.payload,
                json!({"glassbox_proxy_event":"exit","code":null,"lost":true})
            );
            assert!(
                rx.recv_timeout(Duration::from_millis(200)).is_err(),
                "only the proxy without an exit event gets one"
            );
        });
    }

    #[test]
    fn proxy_watch_tracks_exit_events() {
        let mut w = ProxyWatch::default();
        let id = |pid: u32, exit: bool| (Some("s".to_string()), pid, exit);
        w.note(id(1, false), true);
        w.note(id(1, false), false);
        w.note(id(2, false), true);
        // An exit event that the app's queue refused does not count.
        w.note(id(2, true), false);
        w.note(id(3, false), true);
        w.note(id(3, true), true);
        // A lone exit event (the proxy's other envelopes went elsewhere) needs nothing.
        w.note(id(4, true), true);
        let mut lost: Vec<u32> = w.lost().map(|e| e.pid).collect();
        lost.sort_unstable();
        assert_eq!(lost, vec![1, 2]);

        let mut w = ProxyWatch::default();
        for pid in 0..100 {
            w.note(id(pid, false), true);
        }
        assert_eq!(w.lost().count(), MAX_PROXIES_PER_CONNECTION);
    }

    #[test]
    fn ticket_reports_each_envelopes_fate() {
        // Drive the queue by hand (no real worker), as the worker would.
        let (tx, rx) = bounded::<Queued>(1);
        let bg = BackgroundSender {
            tx,
            dropped: Arc::new(AtomicU64::new(0)),
            in_flight: Arc::new(AtomicUsize::new(0)),
            connections: Arc::new(AtomicU64::new(0)),
            next_seq: Arc::new(AtomicU64::new(0)),
            discard_below: Arc::new(AtomicU64::new(0)),
        };
        let first = bg
            .send_tracked(Envelope::new(Source::Mcp, json!(1)))
            .unwrap();
        assert!(
            bg.send_tracked(Envelope::new(Source::Mcp, json!(2)))
                .is_none(),
            "queue full: dropped at once"
        );
        assert_eq!(bg.dropped(), 1);
        assert_eq!(first.wait(Duration::from_millis(10)), None, "still queued");
        let item = rx.recv().unwrap();
        item.done.unwrap().try_send(false).unwrap();
        assert_eq!(first.wait(Duration::from_secs(1)), Some(false));

        let second = bg
            .send_tracked(Envelope::new(Source::Mcp, json!(3)))
            .unwrap();
        let item = rx.recv().unwrap();
        item.done.unwrap().try_send(true).unwrap();
        assert_eq!(second.wait(Duration::from_secs(1)), Some(true));

        // Discarded without a report (worker gone): treated as dropped.
        let third = bg
            .send_tracked(Envelope::new(Source::Mcp, json!(4)))
            .unwrap();
        drop(rx.recv().unwrap());
        assert_eq!(third.wait(Duration::from_secs(1)), Some(false));
    }

    /// A writer that appends to shared memory, optionally slowly or failing.
    #[derive(Clone)]
    struct MemWriter {
        buf: Arc<std::sync::Mutex<Vec<u8>>>,
        delay: Duration,
        fail: bool,
    }

    impl Write for MemWriter {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if self.fail {
                return Err(io::Error::from(io::ErrorKind::BrokenPipe));
            }
            std::thread::sleep(self.delay);
            self.buf.lock().expect("lock").extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn lines(buf: &std::sync::Mutex<Vec<u8>>) -> usize {
        buf.lock()
            .expect("lock")
            .iter()
            .filter(|b| **b == b'\n')
            .count()
    }

    #[test]
    fn flush_waits_for_the_write_not_just_the_queue() {
        let buf = Arc::new(std::sync::Mutex::new(Vec::new()));
        let w = MemWriter {
            buf: Arc::clone(&buf),
            delay: Duration::from_millis(80),
            fail: false,
        };
        let bg = BackgroundSender::spawn_with(8, move || Ok(w.clone()));
        for k in 0..3 {
            assert!(bg.send(Envelope::new(Source::Mcp, json!(k))));
        }
        assert!(bg.flush(Duration::from_secs(5)));
        assert_eq!(
            lines(&buf),
            3,
            "every envelope is written when flush returns"
        );
        assert_eq!(bg.dropped(), 0);
        // Nothing in flight: returns at once.
        assert!(bg.flush(Duration::ZERO));
    }

    #[test]
    fn broken_connection_is_retried_once_on_a_fresh_one() {
        let buf = Arc::new(std::sync::Mutex::new(Vec::new()));
        let good = MemWriter {
            buf: Arc::clone(&buf),
            delay: Duration::ZERO,
            fail: false,
        };
        let mut calls = 0u32;
        let bg = BackgroundSender::spawn_with(8, move || {
            calls += 1;
            let mut w = good.clone();
            // The first connection is the one the app closed when it restarted.
            w.fail = calls == 1;
            Ok(w)
        });
        let ticket = bg
            .send_tracked(Envelope::new(Source::Proxy, json!("tools/call")))
            .expect("queued");
        assert_eq!(ticket.wait(Duration::from_secs(5)), Some(true));
        // The outcome is remembered.
        assert_eq!(ticket.wait(Duration::ZERO), Some(true));
        assert!(bg.flush(Duration::from_secs(5)));
        assert_eq!(lines(&buf), 1, "the envelope survives the reconnect");
        assert_eq!(bg.dropped(), 0);
        // No drop, but the reconnect is visible, so a producer can tell the app may have
        // restarted (and lost its state).
        assert_eq!(bg.connections(), 2);
    }

    #[test]
    fn connections_count_only_successful_connects() {
        let buf = Arc::new(std::sync::Mutex::new(Vec::new()));
        let good = MemWriter {
            buf: Arc::clone(&buf),
            delay: Duration::ZERO,
            fail: false,
        };
        let bg = BackgroundSender::spawn_with(8, move || Ok(good.clone()));
        assert_eq!(bg.connections(), 0, "connects lazily");
        for k in 0..3 {
            let t = bg
                .send_tracked(Envelope::new(Source::Mcp, json!(k)))
                .expect("queued");
            assert_eq!(t.wait(Duration::from_secs(5)), Some(true));
        }
        assert_eq!(bg.connections(), 1, "one connection is reused");

        let refused = BackgroundSender::spawn_with(8, || -> io::Result<MemWriter> {
            Err(io::Error::from(io::ErrorKind::NotFound))
        });
        let t = refused
            .send_tracked(Envelope::new(Source::Mcp, json!(1)))
            .expect("queued");
        assert_eq!(t.wait(Duration::from_secs(5)), Some(false));
        assert_eq!(refused.connections(), 0);
    }

    #[test]
    fn discard_queued_lets_a_last_envelope_jump_the_backlog() {
        let buf = Arc::new(std::sync::Mutex::new(Vec::new()));
        let w = MemWriter {
            buf: Arc::clone(&buf),
            delay: Duration::from_millis(200),
            fail: false,
        };
        let bg = BackgroundSender::spawn_with(16, move || Ok(w.clone()));
        let backlog: Vec<Ticket> = (0..10)
            .map(|k| {
                bg.send_tracked(Envelope::new(Source::Proxy, json!(k)))
                    .expect("queued")
            })
            .collect();
        bg.discard_queued();
        let last = bg
            .send_tracked(Envelope::new(Source::Proxy, json!("exit")))
            .expect("queued");
        assert_eq!(last.wait(Duration::from_secs(30)), Some(true));
        // At most the envelope the worker had already taken was written before it.
        let written = backlog
            .iter()
            .filter(|t| t.wait(Duration::ZERO) == Some(true))
            .count();
        assert!(written <= 1, "{written} backlog envelopes written");
        assert_eq!(lines(&buf), written + 1);
        assert_eq!(bg.dropped(), (10 - written) as u64);
        assert!(bg.flush(Duration::from_secs(5)));
    }

    #[test]
    fn unreachable_app_drops_and_counts() {
        let bg = BackgroundSender::spawn_with(8, || -> io::Result<MemWriter> {
            Err(io::Error::from(io::ErrorKind::NotFound))
        });
        let ticket = bg
            .send_tracked(Envelope::new(Source::Proxy, json!(1)))
            .expect("queued");
        assert_eq!(ticket.wait(Duration::from_secs(5)), Some(false));
        assert!(bg.flush(Duration::from_secs(5)));
        assert_eq!(bg.dropped(), 1);
    }

    /// A producer reaches an app listening on a later candidate (an older app's endpoint) when
    /// the first one has nothing behind it; with nothing anywhere it gets the first one's error.
    #[test]
    fn connect_falls_back_to_later_endpoints() {
        let unique = format!(
            "glassbox-test-any-{}-{}",
            std::process::id(),
            crate::now_ms()
        );
        let dir = tempfile::tempdir().expect("tempdir");
        let ep = |name: &str| {
            if cfg!(windows) {
                Endpoint::Namespaced(format!("{unique}-{name}"))
            } else {
                Endpoint::File(dir.path().join(format!("{name}.sock")))
            }
        };
        let (missing, old) = (ep("new"), ep("old"));
        let listener = listener_options(&old)
            .expect("options")
            .create_sync()
            .expect("listen");
        let accept = std::thread::spawn(move || listener.accept().map(|_| ()));
        // Kept open until the accept returned: a pipe client that disconnects before the
        // server's accept runs leaves that accept waiting for the next client.
        let stream =
            connect_any(&[missing.clone(), old], Duration::from_secs(2)).expect("fallback");
        let _ = accept.join();
        drop(stream);
        assert!(connect_any(&[missing.clone(), ep("none")], Duration::from_millis(200)).is_err());
        assert!(connect_any(&[], Duration::from_millis(200)).is_err());
    }

    #[test]
    fn bind_lock_is_exclusive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("glassbox.sock");
        assert_eq!(bind_lock_path(&sock), dir.path().join("glassbox.sock.lock"));
        let first = acquire_bind_lock(&sock).expect("first lock");
        let err = acquire_bind_lock(&sock).expect_err("second lock must fail");
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
        drop(first);
        assert!(acquire_bind_lock(&sock).is_ok(), "released on drop");
    }

    #[cfg(unix)]
    #[test]
    fn private_dir_is_created_and_checked() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let private = dir.path().join("glassbox-test");
        prepare_socket_dir(&private).expect("create");
        let mode = std::fs::metadata(&private)
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        // A loose mode on our own directory is tightened.
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        prepare_socket_dir(&private).expect("tighten");
        let mode = std::fs::metadata(&private)
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        // A symlink is refused.
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&private, &link).expect("symlink");
        assert!(prepare_socket_dir(&link).is_err());
    }

    /// A pipe created without GlassBox's owner-only descriptor by someone else is refused; a pipe
    /// created by this user with it is accepted (the squatting check itself).
    #[cfg(windows)]
    #[test]
    fn pipe_owner_is_verified() {
        let unique = format!(
            "glassbox-test-owner-{}-{}",
            std::process::id(),
            crate::now_ms()
        );
        let ep = Endpoint::Namespaced(unique);
        let listener = listener_options(&ep)
            .expect("options")
            .create_sync()
            .expect("listen");
        let accept = std::thread::spawn(move || listener.accept().map(|_| ()));
        let stream = connect_to(&ep, Duration::from_secs(2)).expect("own pipe is trusted");
        assert!(crate::ipc_auth::verify_server(&stream).is_ok());
        let _ = accept.join();
        let err = crate::ipc_auth::foreign_endpoint("test");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    /// The connect timeout must hold even when the pipe exists but has no free instance (the
    /// app's accept loop is stalled); `interprocess`'s local-socket layer would wait forever.
    #[cfg(windows)]
    #[test]
    fn connect_times_out_on_busy_pipe() {
        let unique = format!(
            "glassbox-test-busy-{}-{}",
            std::process::id(),
            crate::now_ms()
        );
        let ep = Endpoint::Namespaced(unique);
        let _listener = listener_options(&ep)
            .expect("options")
            .create_sync()
            .expect("listen");
        // Occupies the only pipe instance; nobody accepts, so no new instance is created.
        let _first = connect_to(&ep, Duration::from_secs(2)).expect("first connect");
        let (done_tx, done_rx) = bounded(1);
        let ep2 = ep.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            let r = connect_to(&ep2, Duration::from_millis(200));
            let _ = done_tx.send((r.is_err(), start.elapsed()));
        });
        let (failed, took) = done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("connect must respect its timeout on a busy pipe");
        assert!(failed);
        assert!(took < Duration::from_secs(5), "{took:?}");
    }

    fn with_socket_env(value: &str, f: impl FnOnce()) {
        test_env::set(crate::paths::ENV_SOCKET, value);
        f();
    }

    /// Test-only environment mutation, isolated so the `unsafe` stays out of library code.
    #[allow(unsafe_code)]
    mod test_env {
        pub fn set(key: &str, value: &str) {
            // SAFETY: called from a single test before any thread in this test reads the variable;
            // no other test in this crate reads or writes GLASSBOX_SOCKET.
            unsafe { std::env::set_var(key, value) };
        }
    }
}
