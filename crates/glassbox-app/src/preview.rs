//! Localhost preview server for files Claude writes (MCP `preview_write` sandboxes) and, on user
//! request, a Claude Code session's working directory.
//!
//! URL scheme: `http://127.0.0.1:<port>/t/<token>/<root-id>/<path>` where `<token>` is 128 random
//! bits (hex) generated per app run.
//!
//! Security:
//! * bound to `127.0.0.1` only, on a random port;
//! * requests whose `Host` header is not `127.0.0.1:<port>` / `localhost:<port>` are rejected
//!   (DNS-rebinding defence);
//! * a wrong or missing token is a plain 404;
//! * only `GET` / `HEAD`;
//! * paths are percent-decoded, `..` / backslashes / drive prefixes are rejected, the result is
//!   canonicalised and must stay inside the canonical root (no symlink escape);
//! * no directory listings (`index.html` is served for directories);
//! * files above [`MAX_SERVE_BYTES`] are refused;
//! * `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`
//!   (the token must not leak to third-party sites through `Referer`).
//!
//! Live reload: HTML responses get a small script that listens on
//! `/t/<token>/__events?root=<id>` (Server-Sent Events) and reloads when the root's generation
//! changes. Regular requests are served by a pool of [`WORKERS`] threads; each SSE client gets its
//! own thread (at most [`MAX_SSE_CLIENTS`]) so long-lived streams never starve the pool.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError, bounded};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

/// Largest file served, in bytes.
pub const MAX_SERVE_BYTES: u64 = 32 * 1024 * 1024;
/// Most concurrent live-reload (SSE) connections.
pub const MAX_SSE_CLIENTS: usize = 16;
/// Request worker threads.
pub const WORKERS: usize = 4;
/// Queued requests waiting for a worker before new ones get `503`.
pub const REQUEST_QUEUE: usize = 64;
/// Interval between SSE keep-alive comments.
pub const KEEPALIVE: Duration = Duration::from_secs(15);
/// Most roots the server tracks (oldest dropped first).
pub const MAX_ROOTS: usize = 64;

/// One served directory.
#[derive(Debug)]
struct RootEntry {
    id: String,
    /// Canonical directory path.
    dir: PathBuf,
    generation: u64,
    subscribers: Vec<Sender<u64>>,
}

/// State shared between the server threads and the app.
#[derive(Debug)]
pub struct Shared {
    token: String,
    port: u16,
    roots: Mutex<Vec<RootEntry>>,
    next_root: AtomicUsize,
    sse_active: AtomicUsize,
    stopping: AtomicBool,
}

impl Shared {
    /// Creates the shared state for a server on `port` with `token`.
    pub fn new(token: String, port: u16) -> Shared {
        Shared {
            token,
            port,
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

    /// Registers `dir` (must be an existing directory) and returns its root id. Registering the
    /// same directory twice returns the same id.
    pub fn add_root(&self, dir: &Path) -> io::Result<String> {
        let canonical = dir.canonicalize()?;
        if !canonical.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "preview root is not a directory",
            ));
        }
        let mut roots = self.roots();
        if let Some(r) = roots.iter().find(|r| r.dir == canonical) {
            return Ok(r.id.clone());
        }
        let id = format!("r{}", self.next_root.fetch_add(1, Ordering::Relaxed));
        roots.push(RootEntry {
            id: id.clone(),
            dir: canonical,
            generation: 1,
            subscribers: Vec::new(),
        });
        if roots.len() > MAX_ROOTS {
            roots.remove(0);
        }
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

    fn root_info(&self, root_id: &str) -> Option<(PathBuf, u64)> {
        self.roots()
            .iter()
            .find(|r| r.id == root_id)
            .map(|r| (r.dir.clone(), r.generation))
    }

    fn subscribe(&self, root_id: &str) -> Option<(Receiver<u64>, u64)> {
        let mut roots = self.roots();
        let r = roots.iter_mut().find(|r| r.id == root_id)?;
        let (tx, rx) = bounded(4);
        r.subscribers.push(tx);
        Some((rx, r.generation))
    }

    /// URL of `entry` (a relative path, `/`-separated) inside a root.
    pub fn url(&self, root_id: &str, entry: &str) -> String {
        let path: Vec<String> = entry
            .split(['/', '\\'])
            .filter(|s| !s.is_empty() && *s != ".")
            .map(percent_encode_segment)
            .collect();
        format!(
            "http://127.0.0.1:{}/t/{}/{}/{}",
            self.port,
            self.token,
            root_id,
            path.join("/")
        )
    }

    fn host_ok(&self, host: Option<&str>) -> bool {
        let Some(host) = host else { return false };
        let host = host.trim();
        let a = format!("127.0.0.1:{}", self.port);
        let b = format!("localhost:{}", self.port);
        host.eq_ignore_ascii_case(&a) || host.eq_ignore_ascii_case(&b)
    }
}

/// What a request resolves to.
#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    /// Serve this file (canonical path inside the root). `html` carries the live-reload info.
    File {
        path: PathBuf,
        content_type: &'static str,
        reload: Option<(String, u64)>,
    },
    /// Redirect a directory URL to its `/`-terminated form.
    Redirect(String),
    /// Live-reload event stream for a root.
    Events(String),
    /// An error status with a short message.
    Error(u16, &'static str),
}

/// Resolves a request. Pure apart from filesystem lookups; never panics on hostile input.
pub fn route(shared: &Shared, method: &Method, url: &str, host: Option<&str>) -> Route {
    if !shared.host_ok(host) {
        return Route::Error(403, "forbidden host");
    }
    if !matches!(method, Method::Get | Method::Head) {
        return Route::Error(405, "method not allowed");
    }
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let Some(rest) = path.strip_prefix("/t/") else {
        return Route::Error(404, "not found");
    };
    let (token, rest) = rest.split_once('/').unwrap_or((rest, ""));
    if !constant_time_eq(token.as_bytes(), shared.token.as_bytes()) {
        return Route::Error(404, "not found");
    }
    if rest == "__events" {
        let root = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("root="))
            .unwrap_or("");
        return if shared.root_info(root).is_some() {
            Route::Events(root.to_string())
        } else {
            Route::Error(404, "not found")
        };
    }
    let (root_id, rel) = rest.split_once('/').unwrap_or((rest, ""));
    let Some((root_dir, generation)) = shared.root_info(root_id) else {
        return Route::Error(404, "not found");
    };
    if rest.len() == root_id.len() {
        // `/t/<token>/<root>` without a trailing slash: relative links would break.
        return Route::Redirect(format!("{path}/"));
    }
    match resolve_in_root(&root_dir, rel) {
        Ok(Resolved::File(p)) => {
            let content_type = content_type_for(&p);
            let reload = content_type
                .starts_with("text/html")
                .then(|| (root_id.to_string(), generation));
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
        // could otherwise fetch.
        if seg.starts_with('.') {
            return Err(404);
        }
        candidate.push(seg);
    }
    let canonical = candidate.canonicalize().map_err(|_| 404u16)?;
    if !canonical.starts_with(root) {
        return Err(403);
    }
    let meta = std::fs::metadata(&canonical).map_err(|_| 404u16)?;
    if meta.is_dir() {
        if !rel.is_empty() && !rel.ends_with('/') {
            return Ok(Resolved::DirNeedsSlash);
        }
        let index = canonical
            .join("index.html")
            .canonicalize()
            .map_err(|_| 404u16)?;
        if !index.starts_with(root) {
            return Err(403);
        }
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
pub fn reload_script(token: &str, root_id: &str, generation: u64) -> String {
    format!(
        "<script>(function(){{try{{var g=\"{generation}\";\
var es=new EventSource(\"/t/{token}/__events?root={root_id}\");\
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

/// The running server. Dropping it stops accepting requests and ends live-reload streams.
pub struct PreviewServer {
    shared: Arc<Shared>,
    server: Arc<Server>,
}

impl PreviewServer {
    /// Binds `127.0.0.1:0` and starts the acceptor and worker threads.
    pub fn start() -> io::Result<PreviewServer> {
        let server = Server::http("127.0.0.1:0").map_err(io::Error::other)?;
        let port = server
            .server_addr()
            .to_ip()
            .map(|a| a.port())
            .ok_or_else(|| io::Error::other("preview server has no IP address"))?;
        let shared = Arc::new(Shared::new(random_token(), port));
        let server = Arc::new(server);

        let (tx, rx) = bounded::<Request>(REQUEST_QUEUE);
        for i in 0..WORKERS {
            let rx = rx.clone();
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name(format!("glassbox-preview-{i}"))
                .spawn(move || {
                    while let Ok(req) = rx.recv() {
                        handle(&shared, req);
                    }
                })?;
        }
        let acc_server = Arc::clone(&server);
        let acc_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("glassbox-preview-accept".into())
            .spawn(move || accept_loop(&acc_server, &acc_shared, &tx))?;
        log::info!("preview server on http://127.0.0.1:{port}/");
        Ok(PreviewServer { shared, server })
    }

    /// Port the server listens on.
    pub fn port(&self) -> u16 {
        self.shared.port
    }

    /// Shared state (roots, URLs).
    pub fn shared(&self) -> &Shared {
        &self.shared
    }
}

impl Drop for PreviewServer {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        // End every SSE stream: dropping the senders makes the readers hit EOF.
        for r in self.shared.roots().iter_mut() {
            r.subscribers.clear();
        }
        self.server.unblock();
    }
}

fn accept_loop(server: &Server, shared: &Shared, tx: &Sender<Request>) {
    loop {
        if shared.stopping.load(Ordering::SeqCst) {
            return;
        }
        match server.recv() {
            Ok(req) => match tx.try_send(req) {
                Ok(()) => {}
                Err(TrySendError::Full(req)) => {
                    let _ = req.respond(text_response(503, "busy"));
                }
                Err(TrySendError::Disconnected(_)) => return,
            },
            Err(e) => {
                if shared.stopping.load(Ordering::SeqCst) {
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

fn handle(shared: &Arc<Shared>, req: Request) {
    let host = host_header(&req);
    let r = route(shared, req.method(), req.url(), host.as_deref());
    let result = match r {
        Route::Error(code, msg) => req.respond(text_response(code, msg)),
        Route::Redirect(to) => {
            let mut resp = text_response(301, "moved");
            if let Some(h) = header("Location", &to) {
                resp.add_header(h);
            }
            req.respond(resp)
        }
        Route::Events(root_id) => {
            start_sse(shared, req, &root_id);
            Ok(())
        }
        Route::File {
            path,
            content_type,
            reload,
        } => serve_file(shared, req, &path, content_type, reload),
    };
    if let Err(e) = result {
        log::debug!("preview response failed: {e}");
    }
}

fn serve_file(
    shared: &Shared,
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
    if let Some((root_id, generation)) = reload {
        let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
        file.take(MAX_SERVE_BYTES).read_to_end(&mut bytes)?;
        let body =
            inject_before_body_end(&bytes, &reload_script(&shared.token, &root_id, generation));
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
    let Some((rx, generation)) = shared.subscribe(root_id) else {
        shared.sse_active.fetch_sub(1, Ordering::SeqCst);
        let _ = req.respond(text_response(404, "not found"));
        return;
    };
    let shared2 = Arc::clone(shared);
    let spawned = std::thread::Builder::new()
        .name("glassbox-preview-sse".into())
        .spawn(move || {
            let _slot = SseSlot(&shared2.sse_active);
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

    fn setup() -> (tempfile::TempDir, Shared, String) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("site");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("index.html"), "<html><BODY>hi</Body></html>").unwrap();
        std::fs::write(root.join("app.js"), "console.log(1)").unwrap();
        std::fs::write(root.join("sub").join("index.html"), "<p>sub</p>").unwrap();
        std::fs::write(root.join("a b.txt"), "space").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "secret").unwrap();
        let shared = Shared::new("tok".into(), 4321);
        let id = shared.add_root(&root).unwrap();
        (dir, shared, id)
    }

    const HOST: Option<&str> = Some("127.0.0.1:4321");

    fn get(shared: &Shared, url: &str) -> Route {
        route(shared, &Method::Get, url, HOST)
    }

    #[test]
    fn serves_files_and_index() {
        let (_d, s, id) = setup();
        match get(&s, &format!("/t/tok/{id}/app.js")) {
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
        match get(&s, &format!("/t/tok/{id}/")) {
            Route::File { path, reload, .. } => {
                assert!(path.ends_with("index.html"));
                assert_eq!(reload, Some((id.clone(), 1)));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            get(&s, &format!("/t/tok/{id}/a%20b.txt?x=1")),
            Route::File { .. }
        ));
        assert_eq!(
            get(&s, &format!("/t/tok/{id}/sub")),
            Route::Redirect(format!("/t/tok/{id}/sub/"))
        );
        assert_eq!(
            get(&s, &format!("/t/tok/{id}")),
            Route::Redirect(format!("/t/tok/{id}/"))
        );
        assert!(matches!(
            get(&s, &format!("/t/tok/{id}/missing.txt")),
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
            let r = get(&s, &format!("/t/tok/{id}/{p}"));
            assert!(
                matches!(r, Route::Error(403 | 404, _)),
                "{p} resolved to {r:?}"
            );
        }
    }

    #[test]
    fn hides_dotfiles() {
        let (d, s, id) = setup();
        let root = d.path().join("site");
        std::fs::write(root.join(".env"), "API_KEY=secret").unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git").join("config"), "[core]").unwrap();
        for p in [".env", "%2Eenv", ".git/config", "sub/../.env", ".git/"] {
            let r = get(&s, &format!("/t/tok/{id}/{p}"));
            assert!(
                matches!(r, Route::Error(403 | 404, _)),
                "{p} resolved to {r:?}"
            );
        }
        // Ordinary files next to them are still served.
        let r = get(&s, &format!("/t/tok/{id}/app.js"));
        assert!(!matches!(r, Route::Error(..)), "app.js: {r:?}");
    }

    #[test]
    fn rejects_symlink_escape() {
        let (d, s, id) = setup();
        let link = d.path().join("site").join("escape.txt");
        let target = d.path().join("secret.txt");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&target, &link).is_ok();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&target, &link).is_ok();
        if !made {
            // Creating symlinks needs Developer Mode or admin rights on Windows.
            eprintln!("symlink creation not permitted; skipping");
            return;
        }
        assert!(matches!(
            get(&s, &format!("/t/tok/{id}/escape.txt")),
            Route::Error(403, _)
        ));
    }

    #[test]
    fn host_token_and_method_checks() {
        let (_d, s, id) = setup();
        let url = format!("/t/tok/{id}/app.js");
        assert!(matches!(
            route(&s, &Method::Get, &url, Some("evil.com:4321")),
            Route::Error(403, _)
        ));
        assert!(matches!(
            route(&s, &Method::Get, &url, Some("127.0.0.1:9999")),
            Route::Error(403, _)
        ));
        assert!(matches!(
            route(&s, &Method::Get, &url, None),
            Route::Error(403, _)
        ));
        assert!(matches!(
            route(&s, &Method::Get, &url, Some("LOCALHOST:4321")),
            Route::File { .. }
        ));
        assert!(matches!(
            route(&s, &Method::Head, &url, HOST),
            Route::File { .. }
        ));
        assert!(matches!(
            route(&s, &Method::Post, &url, HOST),
            Route::Error(405, _)
        ));
        assert!(matches!(
            get(&s, &format!("/t/bad/{id}/app.js")),
            Route::Error(404, _)
        ));
        assert!(matches!(
            get(&s, &format!("/t/to/{id}/app.js")),
            Route::Error(404, _)
        ));
        assert!(matches!(
            get(&s, "/t/tok/r999/app.js"),
            Route::Error(404, _)
        ));
        assert!(matches!(get(&s, "/"), Route::Error(404, _)));
        assert_eq!(
            get(&s, &format!("/t/tok/__events?root={id}")),
            Route::Events(id.clone())
        );
        assert!(matches!(
            get(&s, "/t/tok/__events?root=nope"),
            Route::Error(404, _)
        ));
    }

    #[test]
    fn html_injection() {
        let script = reload_script("tok", "r1", 7);
        assert!(script.contains("/t/tok/__events?root=r1"));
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
        let s = Shared::new("t".into(), 1);
        assert_eq!(
            s.url("r1", "dir/a b.html"),
            "http://127.0.0.1:1/t/t/r1/dir/a%20b.html"
        );
        assert_eq!(s.url("r1", "./x\\y"), "http://127.0.0.1:1/t/t/r1/x/y");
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

    #[test]
    fn end_to_end_server() {
        let (d, _s, _id) = setup();
        let server = PreviewServer::start().unwrap();
        let port = server.port();
        let id = server.shared().add_root(&d.path().join("site")).unwrap();
        let url = server.shared().url(&id, "index.html");
        let path = url.trim_start_matches(&format!("http://127.0.0.1:{port}"));

        let resp = http(
            port,
            &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        );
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

        // Live reload: connect, read the initial generation, bump, expect the new one.
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let token = path.split('/').nth(2).unwrap();
        s.write_all(
            format!("GET /t/{token}/__events?root={id} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n")
                .as_bytes(),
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
