//! Localhost preview server for files Claude writes (MCP `preview_write` sandboxes) and, on user
//! request, a Claude Code session's working directory.
//!
//! Every root gets its **own listener on its own random loopback port** and its own 128-bit token,
//! so each root is a separate browser origin (`http://127.0.0.1:<port>`). A page from one root
//! cannot read another root (another chat's preview, or a project folder served on request): the
//! same-origin policy blocks it, and it would not know the other root's token anyway.
//!
//! URL scheme: `http://127.0.0.1:<port>/t/<token>/<path>`.
//!
//! Security:
//! * bound to `127.0.0.1` only, on random ports;
//! * requests whose `Host` header is not `127.0.0.1:<port>` / `localhost:<port>` of that root's
//!   own port are rejected (DNS-rebinding defence);
//! * a wrong or missing token is a plain 404;
//! * only `GET` / `HEAD`;
//! * paths are percent-decoded; `..`, backslashes, drive prefixes, hidden components (`.env`,
//!   `.git`) and Windows 8.3 short names (`ENV~1`, `GIT~1`) are rejected; the result is
//!   canonicalised, must stay inside the canonical root (no symlink escape) and every component of
//!   the canonical path below the root is checked again (no symlink, junction or short-name route
//!   to a hidden file);
//! * no directory listings (`index.html` is served for directories);
//! * files above [`MAX_SERVE_BYTES`] are refused;
//! * `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`
//!   (the token must not leak to third-party sites through `Referer`).
//!
//! Opening a page: on Linux and the BSDs the browser is started with a one-time launch link
//! (`/l/<code>`, see [`PreviewServer::browser_url`]) instead of the tokenised URL, because a
//! process's command line is readable by other local users there. The first request for the code
//! redirects to the real URL and spends it.
//!
//! Live reload: HTML responses get a small script that listens on `/__events/<token>`
//! (Server-Sent Events) and reloads when the root's generation changes. Each root's listener
//! hands its requests to one shared pool of [`WORKERS`] threads; each SSE client gets its own
//! thread (at most [`MAX_SSE_CLIENTS`]) so long-lived streams never starve the pool.
//!
//! Cost: a root's listener is a `tiny_http` server, which keeps an accept thread and four
//! connection threads of its own, plus the root's acceptor here: six idle threads and a port per
//! root. So at most [`MAX_ROOTS`] roots are open, and adding one first closes those idle for
//! [`ROOT_IDLE`] (no request and no live-reload page open); the app registers a root again (on a
//! new port) whenever it opens it.

use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError, bounded};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

/// Largest file served, in bytes.
pub const MAX_SERVE_BYTES: u64 = 32 * 1024 * 1024;
/// Most concurrent live-reload (SSE) connections.
pub const MAX_SSE_CLIENTS: usize = 16;
/// Request worker threads (shared by every root).
pub const WORKERS: usize = 4;
/// Queued requests waiting for a worker before new ones get `503`.
pub const REQUEST_QUEUE: usize = 64;
/// Interval between SSE keep-alive comments.
pub const KEEPALIVE: Duration = Duration::from_secs(15);
/// Most roots the server tracks (oldest dropped first, closing its port). Each root has its own
/// listener and six idle threads (see the module docs), so this stays small.
pub const MAX_ROOTS: usize = 8;
/// A root with no request and no live-reload stream for this long is closed when another root is
/// added (see [`Shared::add_root_with`]).
pub const ROOT_IDLE: Duration = Duration::from_secs(30 * 60);
/// How long a one-time launch link stays valid.
pub const LAUNCH_TTL: Duration = Duration::from_secs(60);
/// Most unspent launch links kept per root.
const MAX_LAUNCHES: usize = 8;

/// A root's listener: dropping it ends its acceptor thread and closes the port.
struct Listener {
    server: Arc<Server>,
    stop: Arc<AtomicBool>,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listener").finish_non_exhaustive()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.server.unblock();
    }
}

/// A one-time launch link: `/l/<code>` redirects once to `target`.
#[derive(Debug)]
struct Launch {
    code: String,
    target: String,
    created: Instant,
}

/// One served directory, with its own port and token.
#[derive(Debug)]
struct RootEntry {
    id: String,
    /// Canonical directory path.
    dir: PathBuf,
    token: String,
    port: u16,
    generation: u64,
    subscribers: Vec<Sender<u64>>,
    /// Live-reload streams open on this root (each holds a [`RootStream`] on it).
    streams: Arc<AtomicUsize>,
    /// When the root was registered, last registered again, or last asked for anything.
    last_used: Instant,
    launches: Vec<Launch>,
    /// `None` in unit tests that route requests without a socket.
    _listener: Option<Listener>,
}

impl RootEntry {
    /// True if nothing used the root for [`ROOT_IDLE`] and no page listens for its reloads.
    fn idle(&self, now: Instant) -> bool {
        self.streams.load(Ordering::SeqCst) == 0
            && now.saturating_duration_since(self.last_used) >= ROOT_IDLE
    }
}

/// What a request needs to know about its root.
#[derive(Debug, Clone)]
struct RootView {
    dir: PathBuf,
    token: String,
    port: u16,
    generation: u64,
}

/// State shared between the server threads and the app.
#[derive(Debug)]
pub struct Shared {
    roots: Mutex<Vec<RootEntry>>,
    next_root: AtomicUsize,
    sse_active: AtomicUsize,
    stopping: AtomicBool,
}

impl Default for Shared {
    fn default() -> Self {
        Shared::new()
    }
}

impl Shared {
    /// Empty state (no roots).
    pub fn new() -> Shared {
        Shared {
            roots: Mutex::new(Vec::new()),
            next_root: AtomicUsize::new(1),
            sse_active: AtomicUsize::new(0),
            stopping: AtomicBool::new(false),
        }
    }

    fn roots(&self) -> MutexGuard<'_, Vec<RootEntry>> {
        self.roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Registers `dir` (must be an existing directory) at `now` and returns its root id.
    /// Registering the same directory twice returns the same id. `bind` gets the new id and
    /// returns the root's token, port and listener. A new root first closes the roots that are
    /// [idle](ROOT_IDLE), then the oldest beyond [`MAX_ROOTS`].
    fn add_root_with(
        &self,
        dir: &Path,
        now: Instant,
        bind: impl FnOnce(&str) -> io::Result<(String, u16, Option<Listener>)>,
    ) -> io::Result<String> {
        let canonical = dir.canonicalize()?;
        if !canonical.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "preview root is not a directory",
            ));
        }
        let evicted;
        let id;
        {
            let mut roots = self.roots();
            if let Some(r) = roots.iter_mut().find(|r| r.dir == canonical) {
                r.last_used = now;
                return Ok(r.id.clone());
            }
            id = format!("r{}", self.next_root.fetch_add(1, Ordering::Relaxed));
            let (token, port, listener) = bind(&id)?;
            let (idle, mut kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *roots)
                .into_iter()
                .partition(|r| r.idle(now));
            kept.push(RootEntry {
                id: id.clone(),
                dir: canonical,
                token,
                port,
                generation: 1,
                subscribers: Vec::new(),
                streams: Arc::new(AtomicUsize::new(0)),
                last_used: now,
                launches: Vec::new(),
                _listener: listener,
            });
            let excess = kept.len().saturating_sub(MAX_ROOTS);
            evicted = idle
                .into_iter()
                .chain(kept.drain(..excess))
                .collect::<Vec<_>>();
            *roots = kept;
        }
        // Dropping an evicted root closes its port and ends its live-reload streams.
        drop(evicted);
        Ok(id)
    }

    /// Bumps the root's generation and tells connected browsers to reload.
    pub fn notify(&self, root_id: &str) {
        let mut roots = self.roots();
        if let Some(r) = roots.iter_mut().find(|r| r.id == root_id) {
            r.generation += 1;
            let g = r.generation;
            r.subscribers
                .retain(|tx| !matches!(tx.try_send(g), Err(TrySendError::Disconnected(_))));
        }
    }

    /// What a request on `root_id` needs; notes the root as used.
    fn view(&self, root_id: &str) -> Option<RootView> {
        self.roots().iter_mut().find(|r| r.id == root_id).map(|r| {
            r.last_used = Instant::now();
            RootView {
                dir: r.dir.clone(),
                token: r.token.clone(),
                port: r.port,
                generation: r.generation,
            }
        })
    }

    /// A live-reload stream on `root_id`: its generations, the current one, and its place in
    /// the root's count of open streams (given back when dropped).
    fn subscribe(&self, root_id: &str) -> Option<(Receiver<u64>, u64, RootStream)> {
        let mut roots = self.roots();
        let r = roots.iter_mut().find(|r| r.id == root_id)?;
        let (tx, rx) = bounded(4);
        r.subscribers.push(tx);
        r.streams.fetch_add(1, Ordering::SeqCst);
        Some((rx, r.generation, RootStream(Arc::clone(&r.streams))))
    }

    /// Port of the most recently registered root, if any.
    pub fn latest_port(&self) -> Option<u16> {
        self.roots().last().map(|r| r.port)
    }

    /// URL of `entry` (a relative path, `/`-separated) inside a root; `None` for an unknown root.
    pub fn url(&self, root_id: &str, entry: &str) -> Option<String> {
        let roots = self.roots();
        let r = roots.iter().find(|r| r.id == root_id)?;
        Some(format!(
            "http://127.0.0.1:{}{}",
            r.port,
            token_path(&r.token, entry)
        ))
    }

    /// A one-time link that redirects to `entry` inside a root: the URL contains no token, and
    /// the code is spent by its first use or after [`LAUNCH_TTL`].
    pub fn launch_url(&self, root_id: &str, entry: &str) -> Option<String> {
        let mut roots = self.roots();
        let r = roots.iter_mut().find(|r| r.id == root_id)?;
        let now = Instant::now();
        r.launches
            .retain(|l| now.duration_since(l.created) < LAUNCH_TTL);
        if r.launches.len() >= MAX_LAUNCHES {
            r.launches.remove(0);
        }
        let code = random_token();
        r.launches.push(Launch {
            code: code.clone(),
            target: token_path(&r.token, entry),
            created: now,
        });
        Some(format!("http://127.0.0.1:{}/l/{code}", r.port))
    }

    /// Spends a launch code; returns where it leads.
    fn redeem(&self, root_id: &str, code: &str) -> Option<String> {
        let mut roots = self.roots();
        let r = roots.iter_mut().find(|r| r.id == root_id)?;
        let now = Instant::now();
        r.launches
            .retain(|l| now.duration_since(l.created) < LAUNCH_TTL);
        let i = r
            .launches
            .iter()
            .position(|l| constant_time_eq(l.code.as_bytes(), code.as_bytes()))?;
        Some(r.launches.remove(i).target)
    }
}

/// `/t/<token>/<entry, percent-encoded>`.
fn token_path(token: &str, entry: &str) -> String {
    let path: Vec<String> = entry
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .map(percent_encode_segment)
        .collect();
    format!("/t/{token}/{}", path.join("/"))
}

fn host_ok(port: u16, host: Option<&str>) -> bool {
    let Some(host) = host else { return false };
    let host = host.trim();
    let a = format!("127.0.0.1:{port}");
    let b = format!("localhost:{port}");
    host.eq_ignore_ascii_case(&a) || host.eq_ignore_ascii_case(&b)
}

/// What a request resolves to.
#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    /// Serve this file (canonical path inside the root). `reload` carries the live-reload info
    /// (token, generation) for HTML.
    File {
        path: PathBuf,
        content_type: &'static str,
        reload: Option<(String, u64)>,
    },
    /// Redirect a directory URL to its `/`-terminated form.
    Redirect(String),
    /// A spent launch link: `303 See Other` to the real URL.
    Launch(String),
    /// Live-reload event stream for the root.
    Events,
    /// An error status with a short message.
    Error(u16, &'static str),
}

/// Resolves a request that arrived on `root_id`'s listener. Pure apart from filesystem lookups
/// and spending launch codes; never panics on hostile input.
pub fn route(
    shared: &Shared,
    root_id: &str,
    method: &Method,
    url: &str,
    host: Option<&str>,
) -> Route {
    let Some(root) = shared.view(root_id) else {
        return Route::Error(404, "not found");
    };
    if !host_ok(root.port, host) {
        return Route::Error(403, "forbidden host");
    }
    if !matches!(method, Method::Get | Method::Head) {
        return Route::Error(405, "method not allowed");
    }
    let (path, _query) = url.split_once('?').unwrap_or((url, ""));
    if let Some(code) = path.strip_prefix("/l/") {
        return match shared.redeem(root_id, code) {
            Some(target) => Route::Launch(target),
            None => Route::Error(
                404,
                "this preview link has expired or was already used; open the preview from GlassBox again",
            ),
        };
    }
    if let Some(token) = path.strip_prefix("/__events/") {
        return if constant_time_eq(token.as_bytes(), root.token.as_bytes()) {
            Route::Events
        } else {
            Route::Error(404, "not found")
        };
    }
    let Some(rest) = path.strip_prefix("/t/") else {
        return Route::Error(404, "not found");
    };
    let (token, rel) = rest.split_once('/').unwrap_or((rest, ""));
    if !constant_time_eq(token.as_bytes(), root.token.as_bytes()) {
        return Route::Error(404, "not found");
    }
    if rest.len() == token.len() {
        // `/t/<token>` without a trailing slash: relative links would break.
        return Route::Redirect(format!("{path}/"));
    }
    match resolve_in_root(&root.dir, rel) {
        Ok(Resolved::File(p)) => {
            let content_type = content_type_for(&p);
            let reload = content_type
                .starts_with("text/html")
                .then(|| (root.token.clone(), root.generation));
            Route::File {
                path: p,
                content_type,
                reload,
            }
        }
        Ok(Resolved::DirNeedsSlash) => Route::Redirect(format!("{path}/")),
        Err(code) => Route::Error(
            code,
            if code == 403 {
                "forbidden"
            } else {
                "not found"
            },
        ),
    }
}

enum Resolved {
    File(PathBuf),
    DirNeedsSlash,
}

/// Whether a file name looks like a Windows 8.3 short name (`GIT~1`, `ENV~1`, `PROGRA~2.TXT`):
/// up to 8 characters, a `~` followed by digits, an optional extension of up to 3. Such a name can
/// be an alias of a hidden long name (`.git`, `.env`), so it is never accepted in a URL.
pub fn looks_like_short_name(name: &str) -> bool {
    let (base, ext) = match name.rfind('.') {
        Some(i) => (&name[..i], &name[i + 1..]),
        None => (name, ""),
    };
    if base.is_empty() || base.len() > 8 || ext.len() > 3 {
        return false;
    }
    base.rfind('~').is_some_and(|t| {
        let digits = &base[t + 1..];
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

/// A name that is never served: hidden (`.env`, `.git`) or a possible short-name alias of one.
fn forbidden_name(name: &str) -> bool {
    name.starts_with('.') || looks_like_short_name(name)
}

/// Checks the part of the canonical `path` below `root`: it must exist (be inside the root) and
/// none of its components may be hidden. Catches symlinks, junctions and short names that resolve
/// to `.env` / `.git` inside the root.
fn check_canonical(root: &Path, path: &Path) -> Result<(), u16> {
    let rel = path.strip_prefix(root).map_err(|_| 403u16)?;
    for c in rel.components() {
        match c {
            Component::Normal(name) => {
                if forbidden_name(&name.to_string_lossy()) {
                    return Err(404);
                }
            }
            _ => return Err(403),
        }
    }
    Ok(())
}

/// Maps a URL path (relative to a root) to a canonical file inside `root` (canonical).
fn resolve_in_root(root: &Path, rel: &str) -> Result<Resolved, u16> {
    let decoded = percent_decode(rel).ok_or(404u16)?;
    let mut candidate = root.to_path_buf();
    for seg in decoded.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.contains(['\\', ':', '\0']) || Path::new(seg).is_absolute() {
            return Err(403);
        }
        // Hidden files and folders (`.env`, `.git/`, `.ssh/`...) are never served: when the
        // preview root is a whole project folder, they hold secrets a previewed page's scripts
        // could otherwise fetch. Short names are refused too: `ENV~1` may be `.env`.
        if forbidden_name(seg) {
            return Err(404);
        }
        candidate.push(seg);
    }
    let canonical = candidate.canonicalize().map_err(|_| 404u16)?;
    // The canonical path is checked again: a symlink or junction inside the root may point at a
    // hidden folder, or outside the root.
    check_canonical(root, &canonical)?;
    let meta = std::fs::metadata(&canonical).map_err(|_| 404u16)?;
    if meta.is_dir() {
        if !rel.is_empty() && !rel.ends_with('/') {
            return Ok(Resolved::DirNeedsSlash);
        }
        let index = canonical
            .join("index.html")
            .canonicalize()
            .map_err(|_| 404u16)?;
        check_canonical(root, &index)?;
        if !std::fs::metadata(&index)
            .map(|m| m.is_file())
            .unwrap_or(false)
        {
            return Err(404);
        }
        return Ok(Resolved::File(index));
    }
    if !meta.is_file() {
        return Err(404);
    }
    Ok(Resolved::File(canonical))
}

/// Decodes `%XX` escapes; `None` for malformed escapes or non-UTF-8 results.
pub fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hi = hex_val(*bytes.get(i + 1)?)?;
                let lo = hex_val(*bytes.get(i + 2)?)?;
                out.push(hi * 16 + lo);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-encodes one path segment (unreserved characters pass through).
pub fn percent_encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Content type by file extension.
pub fn content_type_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "txt" | "md" | "csv" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "wasm" => "application/wasm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// The live-reload script injected into HTML responses.
pub fn reload_script(token: &str, generation: u64) -> String {
    format!(
        "<script>(function(){{try{{var g=\"{generation}\";\
var es=new EventSource(\"/__events/{token}\");\
es.onmessage=function(e){{if(e.data!==g){{es.close();location.reload();}}}};\
}}catch(_){{}}}})();</script>"
    )
}

/// Inserts `script` before the last `</body>` (case-insensitive), or appends it.
pub fn inject_before_body_end(html: &[u8], script: &str) -> Vec<u8> {
    const NEEDLE: &[u8] = b"</body";
    let pos = html
        .windows(NEEDLE.len())
        .rposition(|w| w.eq_ignore_ascii_case(NEEDLE));
    let mut out = Vec::with_capacity(html.len() + script.len());
    match pos {
        Some(p) => {
            out.extend_from_slice(&html[..p]);
            out.extend_from_slice(script.as_bytes());
            out.extend_from_slice(&html[p..]);
        }
        None => {
            out.extend_from_slice(html);
            out.extend_from_slice(script.as_bytes());
        }
    }
    out
}

/// Server-Sent Events body: emits `data: <generation>` lines from a channel and keep-alive
/// comments every [`KEEPALIVE`]. Reaches EOF when the channel disconnects.
pub struct SseReader {
    rx: Receiver<u64>,
    pending: Vec<u8>,
    pos: usize,
    initial: Option<u64>,
    keepalive: Duration,
}

impl SseReader {
    /// A reader that first reports `initial`, then every generation received on `rx`.
    pub fn new(rx: Receiver<u64>, initial: u64, keepalive: Duration) -> SseReader {
        SseReader {
            rx,
            pending: Vec::new(),
            pos: 0,
            initial: Some(initial),
            keepalive,
        }
    }
}

impl Read for SseReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.pending.len() {
            self.pending.clear();
            self.pos = 0;
            if let Some(g) = self.initial.take() {
                self.pending = format!("retry: 2000\ndata: {g}\n\n").into_bytes();
            } else {
                match self.rx.recv_timeout(self.keepalive) {
                    Ok(g) => self.pending = format!("data: {g}\n\n").into_bytes(),
                    Err(RecvTimeoutError::Timeout) => self.pending = b": keep-alive\n\n".to_vec(),
                    Err(RecvTimeoutError::Disconnected) => return Ok(0),
                }
            }
        }
        let n = buf.len().min(self.pending.len() - self.pos);
        buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// A request tagged with the root whose listener received it.
type Job = (String, Request);

/// The running server. Dropping it closes every root's port and ends live-reload streams.
pub struct PreviewServer {
    shared: Arc<Shared>,
    jobs: Sender<Job>,
}

impl PreviewServer {
    /// Starts the worker threads. Roots (each with its own `127.0.0.1` port) are added with
    /// [`PreviewServer::add_root`].
    pub fn start() -> io::Result<PreviewServer> {
        let shared = Arc::new(Shared::new());
        let (tx, rx) = bounded::<Job>(REQUEST_QUEUE);
        for i in 0..WORKERS {
            let rx = rx.clone();
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name(format!("glassbox-preview-{i}"))
                .spawn(move || {
                    while let Ok((root_id, req)) = rx.recv() {
                        handle(&shared, &root_id, req);
                    }
                })?;
        }
        Ok(PreviewServer { shared, jobs: tx })
    }

    /// Registers `dir` and returns its root id, binding a new `127.0.0.1:0` listener (a separate
    /// browser origin) for it. Registering the same directory twice returns the same id.
    pub fn add_root(&self, dir: &Path) -> io::Result<String> {
        self.shared.add_root_with(dir, Instant::now(), |id| {
            let server = Arc::new(Server::http("127.0.0.1:0").map_err(io::Error::other)?);
            let port = server
                .server_addr()
                .to_ip()
                .map(|a| a.port())
                .ok_or_else(|| io::Error::other("preview server has no IP address"))?;
            let stop = Arc::new(AtomicBool::new(false));
            let (srv, st, jobs, root_id) = (
                Arc::clone(&server),
                Arc::clone(&stop),
                self.jobs.clone(),
                id.to_string(),
            );
            std::thread::Builder::new()
                .name("glassbox-preview-accept".into())
                .spawn(move || accept_loop(&srv, &st, &root_id, &jobs))?;
            log::info!("preview root {id} on http://127.0.0.1:{port}/");
            Ok((random_token(), port, Some(Listener { server, stop })))
        })
    }

    /// Port of the most recently registered root, if any.
    pub fn port(&self) -> Option<u16> {
        self.shared.latest_port()
    }

    /// Shared state (roots, URLs).
    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    /// The URL to hand to the browser for `entry` in a root. On Linux and the BSDs, where other
    /// local users can read a process's command line (`/proc/<pid>/cmdline`), this is a one-time
    /// launch link without the token ([`Shared::launch_url`]); elsewhere it is the page's URL.
    pub fn browser_url(&self, root_id: &str, entry: &str) -> Option<String> {
        if cfg!(all(unix, not(target_os = "macos"))) {
            self.shared.launch_url(root_id, entry)
        } else {
            self.shared.url(root_id, entry)
        }
    }
}

impl Drop for PreviewServer {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        // Dropping the roots closes their listeners and ends every SSE stream (the readers hit
        // EOF once their senders are gone).
        let roots = std::mem::take(&mut *self.shared.roots());
        drop(roots);
    }
}

fn accept_loop(server: &Server, stop: &AtomicBool, root_id: &str, jobs: &Sender<Job>) {
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        match server.recv() {
            Ok(req) => match jobs.try_send((root_id.to_string(), req)) {
                Ok(()) => {}
                Err(TrySendError::Full((_, req))) => {
                    let _ = req.respond(text_response(503, "busy"));
                }
                Err(TrySendError::Disconnected(_)) => return,
            },
            Err(e) => {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                log::debug!("preview accept error: {e}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn header(name: &str, value: &str) -> Option<Header> {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).ok()
}

fn common_headers(content_type: &str) -> Vec<Header> {
    [
        ("Content-Type", content_type),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("Referrer-Policy", "no-referrer"),
    ]
    .iter()
    .filter_map(|(k, v)| header(k, v))
    .collect()
}

fn text_response(code: u16, msg: &str) -> Response<io::Cursor<Vec<u8>>> {
    let body = msg.as_bytes().to_vec();
    let len = body.len();
    Response::new(
        StatusCode(code),
        common_headers("text/plain; charset=utf-8"),
        io::Cursor::new(body),
        Some(len),
        None,
    )
}

fn host_header(req: &Request) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv("Host"))
        .map(|h| h.value.as_str().to_string())
}

fn redirect(req: Request, code: u16, to: &str) -> io::Result<()> {
    let mut resp = text_response(code, "moved");
    if let Some(h) = header("Location", to) {
        resp.add_header(h);
    }
    req.respond(resp)
}

fn handle(shared: &Arc<Shared>, root_id: &str, req: Request) {
    let host = host_header(&req);
    let r = route(shared, root_id, req.method(), req.url(), host.as_deref());
    let result = match r {
        Route::Error(code, msg) => req.respond(text_response(code, msg)),
        Route::Redirect(to) => redirect(req, 301, &to),
        Route::Launch(to) => redirect(req, 303, &to),
        Route::Events => {
            start_sse(shared, req, root_id);
            Ok(())
        }
        Route::File {
            path,
            content_type,
            reload,
        } => serve_file(req, &path, content_type, reload),
    };
    if let Err(e) = result {
        log::debug!("preview response failed: {e}");
    }
}

fn serve_file(
    req: Request,
    path: &Path,
    content_type: &'static str,
    reload: Option<(String, u64)>,
) -> io::Result<()> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return req.respond(text_response(404, "not found")),
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(u64::MAX);
    if len > MAX_SERVE_BYTES {
        return req.respond(text_response(413, "file too large"));
    }
    if let Some((token, generation)) = reload {
        let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
        file.take(MAX_SERVE_BYTES).read_to_end(&mut bytes)?;
        let body = inject_before_body_end(&bytes, &reload_script(&token, generation));
        let n = body.len();
        return req.respond(Response::new(
            StatusCode(200),
            common_headers(content_type),
            io::Cursor::new(body),
            Some(n),
            None,
        ));
    }
    let n = usize::try_from(len).unwrap_or(0);
    req.respond(Response::new(
        StatusCode(200),
        common_headers(content_type),
        file.take(MAX_SERVE_BYTES),
        Some(n),
        None,
    ))
}

/// Guard decrementing a root's count of live-reload streams when its stream ends (or never
/// started), so the root can be closed once idle.
struct RootStream(Arc<AtomicUsize>);
impl Drop for RootStream {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Guard decrementing the SSE client count when a stream ends.
struct SseSlot<'a>(&'a AtomicUsize);
impl Drop for SseSlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn start_sse(shared: &Arc<Shared>, req: Request, root_id: &str) {
    let prev = shared.sse_active.fetch_add(1, Ordering::SeqCst);
    if prev >= MAX_SSE_CLIENTS {
        shared.sse_active.fetch_sub(1, Ordering::SeqCst);
        let _ = req.respond(text_response(503, "too many live-reload clients"));
        return;
    }
    let Some((rx, generation, streams)) = shared.subscribe(root_id) else {
        shared.sse_active.fetch_sub(1, Ordering::SeqCst);
        let _ = req.respond(text_response(404, "not found"));
        return;
    };
    let shared2 = Arc::clone(shared);
    let spawned = std::thread::Builder::new()
        .name("glassbox-preview-sse".into())
        .spawn(move || {
            let _slot = SseSlot(&shared2.sse_active);
            let _stream = streams;
            let is_head = *req.method() == Method::Head;
            let mut w = req.into_writer();
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\n\
X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
            if w.write_all(head.as_bytes()).and_then(|()| w.flush()).is_err() || is_head {
                return;
            }
            let mut reader = SseReader::new(rx, generation, KEEPALIVE);
            let mut buf = [0u8; 256];
            loop {
                if shared2.stopping.load(Ordering::SeqCst) {
                    return;
                }
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        if w.write_all(&buf[..n]).and_then(|()| w.flush()).is_err() {
                            return;
                        }
                    }
                }
            }
        });
    if spawned.is_err() {
        // The closure was dropped with the error, and with it the stream's count on the root.
        shared.sse_active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 128 random bits as 32 lowercase hex characters.
pub fn random_token() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // std's RandomState keys come from the OS RNG as well; use them as a fallback.
        use std::hash::{BuildHasher, Hasher};
        for chunk in bytes.chunks_mut(8) {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u64(glassbox_core::now_ms());
            let v = h.finish().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Picks the entry page for serving a project directory: `index.html` at the root, else the first
/// of `dist/`, `build/`, `public/`, `out/` that has one.
pub fn guess_entry(dir: &Path) -> Option<String> {
    [
        "index.html",
        "dist/index.html",
        "build/index.html",
        "public/index.html",
        "out/index.html",
    ]
    .into_iter()
    .find(|e| dir.join(e).is_file())
    .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream;

    const PORT: u16 = 4321;
    const HOST: Option<&str> = Some("127.0.0.1:4321");

    /// Registers `dir` without a socket, with token `tok` on [`PORT`].
    fn add(shared: &Shared, dir: &Path, token: &str, port: u16) -> String {
        shared
            .add_root_with(dir, Instant::now(), |_| Ok((token.to_string(), port, None)))
            .unwrap()
    }

    fn setup() -> (tempfile::TempDir, Shared, String) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("site");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("index.html"), "<html><BODY>hi</Body></html>").unwrap();
        std::fs::write(root.join("app.js"), "console.log(1)").unwrap();
        std::fs::write(root.join("sub").join("index.html"), "<p>sub</p>").unwrap();
        std::fs::write(root.join("a b.txt"), "space").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "secret").unwrap();
        let shared = Shared::new();
        let id = add(&shared, &root, "tok", PORT);
        (dir, shared, id)
    }

    fn get(shared: &Shared, id: &str, url: &str) -> Route {
        route(shared, id, &Method::Get, url, HOST)
    }

    #[test]
    fn serves_files_and_index() {
        let (_d, s, id) = setup();
        match get(&s, &id, "/t/tok/app.js") {
            Route::File {
                content_type,
                reload,
                ..
            } => {
                assert!(content_type.starts_with("text/javascript"));
                assert!(reload.is_none());
            }
            other => panic!("unexpected {other:?}"),
        }
        match get(&s, &id, "/t/tok/") {
            Route::File { path, reload, .. } => {
                assert!(path.ends_with("index.html"));
                assert_eq!(reload, Some(("tok".to_string(), 1)));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            get(&s, &id, "/t/tok/a%20b.txt?x=1"),
            Route::File { .. }
        ));
        assert_eq!(
            get(&s, &id, "/t/tok/sub"),
            Route::Redirect("/t/tok/sub/".into())
        );
        assert_eq!(get(&s, &id, "/t/tok"), Route::Redirect("/t/tok/".into()));
        assert!(matches!(
            get(&s, &id, "/t/tok/missing.txt"),
            Route::Error(404, _)
        ));
    }

    #[test]
    fn rejects_traversal() {
        let (_d, s, id) = setup();
        for p in [
            "../secret.txt",
            "%2e%2e/secret.txt",
            "sub/../../secret.txt",
            "..%2Fsecret.txt",
            "..%5Csecret.txt",
            "C:%5CWindows%5Cwin.ini",
            "%2Fetc%2Fpasswd",
            "%00",
            "%zz",
        ] {
            let r = get(&s, &id, &format!("/t/tok/{p}"));
            assert!(
                matches!(r, Route::Error(403 | 404, _)),
                "{p} resolved to {r:?}"
            );
        }
    }

    #[test]
    fn hides_dotfiles_and_short_names() {
        let (d, s, id) = setup();
        let root = d.path().join("site");
        std::fs::write(root.join(".env"), "API_KEY=secret").unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git").join("config"), "[core]").unwrap();
        for p in [
            ".env",
            "%2Eenv",
            ".git/config",
            "sub/../.env",
            ".git/",
            // Windows 8.3 aliases of `.env` / `.git`, whether or not this volume has them.
            "ENV~1",
            "env~1",
            "GIT~1/config",
            "GIT%7E1/config",
        ] {
            let r = get(&s, &id, &format!("/t/tok/{p}"));
            assert!(
                matches!(r, Route::Error(403 | 404, _)),
                "{p} resolved to {r:?}"
            );
        }
        // Ordinary files next to them are still served.
        let r = get(&s, &id, "/t/tok/app.js");
        assert!(!matches!(r, Route::Error(..)), "app.js: {r:?}");
    }

    #[test]
    fn short_name_shapes() {
        for n in ["GIT~1", "ENV~1", "PROGRA~2.TXT", "a~10", "~1", "SSH~1.d"] {
            assert!(looks_like_short_name(n), "{n}");
        }
        for n in [
            "index.html",
            "a~b",
            "file~",
            "backup~1.json5",
            "longername~1",
            "x~1y",
            ".env",
            "~",
        ] {
            assert!(!looks_like_short_name(n), "{n}");
        }
    }

    /// A link inside the root that points at a hidden folder (or file) inside the root is
    /// refused: the canonical path is checked, not only the URL.
    #[test]
    fn rejects_links_to_hidden_entries() {
        let (d, s, id) = setup();
        let root = d.path().join("site");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git").join("config"), "[remote]").unwrap();
        std::fs::write(root.join(".env"), "API_KEY=secret").unwrap();
        if make_dir_link(&root.join(".git"), &root.join("gitlink")) {
            for p in ["gitlink/config", "gitlink/"] {
                let r = get(&s, &id, &format!("/t/tok/{p}"));
                assert!(matches!(r, Route::Error(404, _)), "{p} resolved to {r:?}");
            }
        } else {
            eprintln!("directory link creation not permitted; skipping that part");
        }
        if make_file_link(&root.join(".env"), &root.join("env.txt")) {
            let r = get(&s, &id, "/t/tok/env.txt");
            assert!(
                matches!(r, Route::Error(404, _)),
                "env.txt resolved to {r:?}"
            );
        } else {
            eprintln!("symlink creation not permitted; skipping that part");
        }
    }

    #[test]
    fn rejects_symlink_escape() {
        let (d, s, id) = setup();
        let link = d.path().join("site").join("escape.txt");
        let target = d.path().join("secret.txt");
        if !make_file_link(&target, &link) {
            // Creating symlinks needs Developer Mode or admin rights on Windows.
            eprintln!("symlink creation not permitted; skipping");
            return;
        }
        assert!(matches!(
            get(&s, &id, "/t/tok/escape.txt"),
            Route::Error(403, _)
        ));
    }

    #[cfg(unix)]
    fn make_file_link(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn make_file_link(target: &Path, link: &Path) -> bool {
        std::os::windows::fs::symlink_file(target, link).is_ok()
    }

    #[cfg(unix)]
    fn make_dir_link(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn make_dir_link(target: &Path, link: &Path) -> bool {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        // Symlinks need a privilege; a junction does not and must be refused just the same.
        std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    #[test]
    fn host_token_and_method_checks() {
        let (_d, s, id) = setup();
        let url = "/t/tok/app.js";
        assert!(matches!(
            route(&s, &id, &Method::Get, url, Some("evil.com:4321")),
            Route::Error(403, _)
        ));
        assert!(matches!(
            route(&s, &id, &Method::Get, url, Some("127.0.0.1:9999")),
            Route::Error(403, _)
        ));
        assert!(matches!(
            route(&s, &id, &Method::Get, url, None),
            Route::Error(403, _)
        ));
        assert!(matches!(
            route(&s, &id, &Method::Get, url, Some("LOCALHOST:4321")),
            Route::File { .. }
        ));
        assert!(matches!(
            route(&s, &id, &Method::Head, url, HOST),
            Route::File { .. }
        ));
        assert!(matches!(
            route(&s, &id, &Method::Post, url, HOST),
            Route::Error(405, _)
        ));
        assert!(matches!(
            get(&s, &id, "/t/bad/app.js"),
            Route::Error(404, _)
        ));
        assert!(matches!(get(&s, &id, "/t/to/app.js"), Route::Error(404, _)));
        assert!(matches!(
            get(&s, "r999", "/t/tok/app.js"),
            Route::Error(404, _)
        ));
        assert!(matches!(get(&s, &id, "/"), Route::Error(404, _)));
        assert_eq!(get(&s, &id, "/__events/tok"), Route::Events);
        assert!(matches!(
            get(&s, &id, "/__events/nope"),
            Route::Error(404, _)
        ));
    }

    /// Each root is its own origin: its own port (checked through `Host`) and its own token, so a
    /// page from one root can name neither the other root's origin nor its token.
    #[test]
    fn roots_are_isolated_from_each_other() {
        let (d, s, a) = setup();
        let other = d.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("data.json"), "{}").unwrap();
        let b = add(&s, &other, "tok2", 4322);
        assert_ne!(a, b);
        let host_b = Some("127.0.0.1:4322");
        assert!(matches!(
            route(&s, &b, &Method::Get, "/t/tok2/data.json", host_b),
            Route::File { .. }
        ));
        // Root A's token does not open root B, and root B's port does not serve root A.
        assert!(matches!(
            route(&s, &b, &Method::Get, "/t/tok/data.json", host_b),
            Route::Error(404, _)
        ));
        assert!(matches!(
            route(&s, &b, &Method::Get, "/t/tok/app.js", host_b),
            Route::Error(404, _)
        ));
        assert!(matches!(
            route(&s, &a, &Method::Get, "/t/tok2/data.json", HOST),
            Route::Error(404, _)
        ));
        // A request reaching B's listener with A's Host header is refused.
        assert!(matches!(
            route(&s, &b, &Method::Get, "/t/tok2/data.json", HOST),
            Route::Error(403, _)
        ));
        assert_eq!(
            s.url(&b, "data.json").unwrap(),
            "http://127.0.0.1:4322/t/tok2/data.json"
        );
        assert_eq!(s.latest_port(), Some(4322));
        // Re-registering returns the same root.
        assert_eq!(add(&s, &other, "ignored", 1), b);
    }

    #[test]
    fn old_roots_are_evicted() {
        let d = tempfile::tempdir().unwrap();
        let s = Shared::new();
        let mut ids = Vec::new();
        for i in 0..=MAX_ROOTS {
            let dir = d.path().join(format!("p{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            ids.push(add(
                &s,
                &dir,
                &format!("t{i}"),
                5000 + u16::try_from(i).unwrap(),
            ));
        }
        assert!(s.url(&ids[0], "x").is_none(), "the oldest root is gone");
        assert!(s.url(&ids[MAX_ROOTS], "x").is_some());
    }

    #[test]
    fn idle_roots_close_when_another_is_added() {
        let d = tempfile::tempdir().unwrap();
        let dir = |name: &str| {
            let p = d.path().join(name);
            std::fs::create_dir_all(&p).unwrap();
            p
        };
        let s = Shared::new();
        let t0 = Instant::now();
        let at = |s: &Shared, name: &str, now: Instant| {
            s.add_root_with(&dir(name), now, |_| Ok(("tok".into(), 4400, None)))
                .unwrap()
        };
        let idle = at(&s, "idle", t0);
        let watched = at(&s, "watched", t0);
        let asked = at(&s, "asked", t0);
        // A page listens for reloads on one; another gets a request a little later.
        let (_rx, _, stream) = s.subscribe(&watched).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert!(matches!(
            route(&s, &asked, &Method::Get, "/", Some("127.0.0.1:4400")),
            Route::Error(404, _)
        ));
        // Re-registering a root counts as using it.
        assert_eq!(at(&s, "idle", t0), idle);

        // Still within the idle time: nothing closes.
        let fresh = at(&s, "fresh", t0 + ROOT_IDLE - Duration::from_secs(1));
        assert!(s.url(&idle, "x").is_some());

        // Past it: the unused root closes; the watched and the recently asked ones stay.
        let late = t0 + ROOT_IDLE + Duration::from_millis(10);
        let newest = at(&s, "newest", late);
        assert!(s.url(&idle, "x").is_none(), "idle root closed");
        assert!(
            s.url(&watched, "x").is_some(),
            "a live-reload page keeps it"
        );
        assert!(s.url(&asked, "x").is_some(), "a request keeps it");
        assert!(s.url(&fresh, "x").is_some());
        assert!(s.url(&newest, "x").is_some());

        // Once the page is gone, the watched root is idle too.
        drop(stream);
        at(&s, "later", late + ROOT_IDLE);
        assert!(s.url(&watched, "x").is_none());
        assert!(s.url(&asked, "x").is_none());
        assert!(s.url(&fresh, "x").is_none());
        // Opening a closed root again registers it anew.
        let again = at(&s, "idle", late + ROOT_IDLE);
        assert_ne!(again, idle);
        assert!(s.url(&again, "x").is_some());
    }

    #[test]
    fn launch_links_work_once() {
        let (_d, s, id) = setup();
        let link = s.launch_url(&id, "sub/index.html").unwrap();
        assert!(link.starts_with("http://127.0.0.1:4321/l/"), "{link}");
        assert!(
            !link.contains("tok"),
            "the launch link carries no token: {link}"
        );
        let path = link.trim_start_matches("http://127.0.0.1:4321");
        assert_eq!(
            get(&s, &id, path),
            Route::Launch("/t/tok/sub/index.html".into())
        );
        // Spent.
        assert!(matches!(get(&s, &id, path), Route::Error(404, _)));
        assert!(matches!(get(&s, &id, "/l/"), Route::Error(404, _)));
        assert!(matches!(get(&s, &id, "/l/0123"), Route::Error(404, _)));
        // A code only works on its own root.
        let d2 = tempfile::tempdir().unwrap();
        let b = add(&s, d2.path(), "tokb", 4322);
        let link = s.launch_url(&id, "index.html").unwrap();
        let path = link.trim_start_matches("http://127.0.0.1:4321");
        assert!(matches!(
            route(&s, &b, &Method::Get, path, Some("127.0.0.1:4322")),
            Route::Error(404, _)
        ));
        assert_eq!(
            get(&s, &id, path),
            Route::Launch("/t/tok/index.html".into())
        );
        // Expired codes are refused.
        let link = s.launch_url(&id, "index.html").unwrap();
        for r in s.roots().iter_mut() {
            for l in &mut r.launches {
                l.created = Instant::now().checked_sub(LAUNCH_TTL).unwrap();
            }
        }
        let path = link.trim_start_matches("http://127.0.0.1:4321");
        assert!(matches!(get(&s, &id, path), Route::Error(404, _)));
    }

    #[test]
    fn html_injection() {
        let script = reload_script("tok", 7);
        assert!(script.contains("/__events/tok"));
        assert!(script.contains("\"7\""));
        let out = inject_before_body_end(b"<html><body>x</BODY></html>", "<s/>");
        assert_eq!(out, b"<html><body>x<s/></BODY></html>");
        let out = inject_before_body_end(b"<p>no body</p>", "<s/>");
        assert_eq!(out, b"<p>no body</p><s/>");
        let out = inject_before_body_end(b"</body></body>", "<s/>");
        assert_eq!(out, b"</body><s/></body>");
    }

    #[test]
    fn sse_reader_emits_events_and_keepalive() {
        let (tx, rx) = bounded(4);
        let mut r = SseReader::new(rx, 3, Duration::from_millis(10));
        let mut buf = [0u8; 64];
        let n = r.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"retry: 2000\ndata: 3\n\n");
        let n = r.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b": keep-alive\n\n");
        tx.send(4).unwrap();
        let n = r.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"data: 4\n\n");
        drop(tx);
        assert_eq!(r.read(&mut buf).unwrap(), 0);
    }

    #[test]
    fn url_encoding_and_decoding() {
        let d = tempfile::tempdir().unwrap();
        let s = Shared::new();
        let id = add(&s, d.path(), "t", 1);
        assert_eq!(
            s.url(&id, "dir/a b.html").unwrap(),
            "http://127.0.0.1:1/t/t/dir/a%20b.html"
        );
        assert_eq!(s.url(&id, "./x\\y").unwrap(), "http://127.0.0.1:1/t/t/x/y");
        assert!(s.url("nope", "x").is_none());
        assert_eq!(percent_decode("a%20b%2F"), Some("a b/".into()));
        assert_eq!(percent_decode("%"), None);
        assert_eq!(percent_decode("%ff"), None);
        let t = random_token();
        assert_eq!(t.len(), 32);
        assert!(t.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(t, random_token());
    }

    fn http(port: u16, raw: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(raw.as_bytes()).unwrap();
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match s.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn get_raw(port: u16, path: &str) -> String {
        http(
            port,
            &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        )
    }

    #[test]
    fn end_to_end_server() {
        let (d, _s, _id) = setup();
        let other = d.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("data.json"), "{\"a\":1}").unwrap();

        let server = PreviewServer::start().unwrap();
        assert_eq!(server.port(), None);
        let id = server.add_root(&d.path().join("site")).unwrap();
        let url = server.shared().url(&id, "index.html").unwrap();
        let port: u16 = url
            .trim_start_matches("http://127.0.0.1:")
            .split('/')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(server.port(), Some(port));
        let path = url.trim_start_matches(&format!("http://127.0.0.1:{port}"));
        let token = path.split('/').nth(2).unwrap().to_string();

        let resp = get_raw(port, path);
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
        assert!(resp.contains("EventSource"));
        assert!(
            resp.to_ascii_lowercase()
                .contains("cache-control: no-store")
        );

        let resp = http(
            port,
            &format!(
                "GET {path} HTTP/1.1\r\nHost: attacker.example:{port}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(resp.starts_with("HTTP/1.1 403"), "{resp}");

        // A second root gets its own port and token; neither reaches the other.
        let id2 = server.add_root(&other).unwrap();
        let url2 = server.shared().url(&id2, "data.json").unwrap();
        let port2: u16 = url2
            .trim_start_matches("http://127.0.0.1:")
            .split('/')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert_ne!(port, port2, "each root is its own origin");
        let path2 = url2.trim_start_matches(&format!("http://127.0.0.1:{port2}"));
        assert!(!path2.contains(&token), "each root has its own token");
        assert!(get_raw(port2, path2).starts_with("HTTP/1.1 200"));
        assert!(get_raw(port, path2).starts_with("HTTP/1.1 404"));
        assert!(get_raw(port2, path).starts_with("HTTP/1.1 404"));

        // Launch links redirect once.
        let link = server.shared().launch_url(&id, "index.html").unwrap();
        let lpath = link.trim_start_matches(&format!("http://127.0.0.1:{port}"));
        let resp = get_raw(port, lpath);
        assert!(resp.starts_with("HTTP/1.1 303"), "{resp}");
        assert!(resp.contains(&format!("/t/{token}/index.html")), "{resp}");
        assert!(get_raw(port, lpath).starts_with("HTTP/1.1 404"));

        // Live reload: connect, read the initial generation, bump, expect the new one.
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(
            format!("GET /__events/{token} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n").as_bytes(),
        )
        .unwrap();
        let mut got = String::new();
        let mut buf = [0u8; 512];
        while !got.contains("data: 1") {
            let n = s.read(&mut buf).unwrap();
            assert!(n > 0);
            got.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        assert!(got.contains("text/event-stream"));
        server.shared().notify(&id);
        while !got.contains("data: 2") {
            let n = s.read(&mut buf).unwrap();
            assert!(n > 0);
            got.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        drop(server);
    }
}
