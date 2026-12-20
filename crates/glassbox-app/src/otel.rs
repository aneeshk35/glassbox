//! Optional OTLP/HTTP JSON receiver for Claude Code usage telemetry (off by default).
//!
//! Listens on `127.0.0.1:4318` (the standard OTLP/HTTP port) and accepts
//! `POST /v1/logs` with `Content-Type: application/json` (body ≤ [`MAX_BODY_BYTES`]). Each body is
//! forwarded unchanged as a [`Source::Otel`] envelope into the ingest queue; the normaliser picks
//! out `claude_code.api_request` records (tokens, cost). Metrics and traces posts are acknowledged
//! and discarded so an exporter configured for them does not log errors.
//!
//! Loopback TCP is open to every local account, so every request must carry this install's
//! secret in the [`KEY_HEADER`] header (kept in [`KEY_FILE`] in the data directory, owner-only on
//! Unix); requests without it get `401` and are never forwarded.
//!
//! Point Claude Code at it with:
//! `CLAUDE_CODE_ENABLE_TELEMETRY=1 OTEL_LOGS_EXPORTER=otlp OTEL_EXPORTER_OTLP_PROTOCOL=http/json
//! OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 OTEL_EXPORTER_OTLP_HEADERS=x-glassbox-key=<key>`.

use std::io::{self, Cursor, Read};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use crossbeam_channel::{Sender, TrySendError};
use glassbox_core::protocol::{Envelope, Source};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

/// Default listen address.
pub const DEFAULT_ADDR: &str = "127.0.0.1:4318";
/// Largest accepted request body.
pub const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Header carrying the per-install secret (set through `OTEL_EXPORTER_OTLP_HEADERS`).
pub const KEY_HEADER: &str = "x-glassbox-key";
/// File (in the data directory) holding the per-install secret.
pub const KEY_FILE: &str = "usage-receiver.key";

/// Whether `key` has the shape [`load_or_create_key`] writes: 32 lowercase hex characters.
fn valid_key(key: &str) -> bool {
    key.len() == 32
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The receiver's per-install secret from `dir`/[`KEY_FILE`], created (128 random bits, hex;
/// mode 0600 on Unix) when missing or malformed. The same key is used across runs, so the
/// telemetry setup the user pasted keeps working.
pub fn load_or_create_key(dir: &Path) -> io::Result<String> {
    let path = dir.join(KEY_FILE);
    if let Ok(text) = std::fs::read_to_string(&path) {
        let key = text.trim();
        if valid_key(key) {
            return Ok(key.to_string());
        }
        std::fs::remove_file(&path)?;
    }
    std::fs::create_dir_all(dir)?;
    let key = crate::preview::random_token();
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    match opts.open(&path) {
        Ok(mut f) => {
            use std::io::Write;
            f.write_all(key.as_bytes())?;
            f.sync_all()?;
            Ok(key)
        }
        // Another GlassBox wrote it first: use theirs.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let text = std::fs::read_to_string(&path)?;
            let key = text.trim();
            if valid_key(key) {
                Ok(key.to_string())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "usage receiver key file is malformed",
                ))
            }
        }
        Err(e) => Err(e),
    }
}

/// A plain explanation of a failed bind, for the settings and the notice. A port in use is
/// spelled out: Claude Code would then send its telemetry to whatever holds it.
pub fn bind_error_text(e: &io::Error) -> String {
    if e.kind() == io::ErrorKind::AddrInUse {
        "the port is already taken by another program (perhaps another user's, or another OTLP \
         collector). Claude Code's telemetry, with your account email and session ids, would go \
         to that program, not GlassBox: stop it, or unset the OTEL_ variables"
            .to_string()
    } else {
        e.to_string()
    }
}

/// Counters shown in the UI.
#[derive(Debug, Default)]
pub struct OtelStats {
    /// Log batches forwarded to the ingest queue.
    pub accepted: AtomicU64,
    /// Requests rejected (bad path, type, size, JSON, missing key, or queue full).
    pub rejected: AtomicU64,
    /// Of those, requests turned away with `401` for a missing or wrong [`KEY_HEADER`]: an
    /// exporter set up before the key existed (or with another install's key). Settings shows
    /// the count so such a setup is not mistaken for "no data yet".
    pub unauthorized: AtomicU64,
}

/// A running receiver; dropping it stops the server thread.
pub struct OtelReceiver {
    server: Arc<Server>,
    stopping: Arc<AtomicBool>,
    stats: Arc<OtelStats>,
    port: u16,
}

impl OtelReceiver {
    /// Binds `addr` (normally [`DEFAULT_ADDR`]) and forwards accepted bodies that carry `key`
    /// into `tx`. `wake` is called for each forwarded batch and once for the first request
    /// turned away for want of the key (later ones only count, so a misconfigured exporter
    /// retrying in the background never keeps the UI redrawing).
    pub fn start(
        addr: &str,
        key: String,
        tx: Sender<Envelope>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<OtelReceiver> {
        let listener = std::net::TcpListener::bind(addr)?;
        let server = Arc::new(Server::from_listener(listener, None).map_err(io::Error::other)?);
        let port = server
            .server_addr()
            .to_ip()
            .map(|a| a.port())
            .ok_or_else(|| io::Error::other("OTLP receiver has no IP address"))?;
        let stopping = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(OtelStats::default());
        let (srv, stop, st) = (
            Arc::clone(&server),
            Arc::clone(&stopping),
            Arc::clone(&stats),
        );
        std::thread::Builder::new()
            .name("glassbox-otlp".into())
            .spawn(move || {
                loop {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    match srv.recv() {
                        Ok(req) => {
                            if handle(req, port, &key, &tx, &st) {
                                wake();
                            }
                        }
                        Err(_) => {
                            if stop.load(Ordering::SeqCst) {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(20));
                        }
                    }
                }
            })?;
        Ok(OtelReceiver {
            server,
            stopping,
            stats,
            port,
        })
    }

    /// Port actually bound.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Counters.
    pub fn stats(&self) -> &OtelStats {
        &self.stats
    }
}

impl Drop for OtelReceiver {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.server.unblock();
    }
}

/// Outcome of checking a request's metadata.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Read the body and forward it.
    Forward,
    /// Acknowledge with `200 {}` but discard (metrics / traces).
    Discard,
    /// Reply with this status.
    Reject(u16),
}

/// What [`check`] looks at in a request.
#[derive(Debug, Clone, Copy)]
pub struct Meta<'a> {
    /// HTTP method.
    pub method: &'a Method,
    /// Request target (path and query).
    pub url: &'a str,
    /// `Host` header.
    pub host: Option<&'a str>,
    /// `Content-Type` header.
    pub content_type: Option<&'a str>,
    /// Declared body length.
    pub content_length: Option<usize>,
    /// The [`KEY_HEADER`] header.
    pub key: Option<&'a str>,
}

/// Validates host, path, secret, method, content type and declared length. `key` is the
/// install's secret; a missing or wrong [`KEY_HEADER`] is `401`.
pub fn check(m: &Meta, port: u16, key: &str) -> Verdict {
    let host_ok = m.host.is_some_and(|h| {
        let h = h.trim();
        h.eq_ignore_ascii_case(&format!("127.0.0.1:{port}"))
            || h.eq_ignore_ascii_case(&format!("localhost:{port}"))
    });
    if !host_ok {
        return Verdict::Reject(403);
    }
    let path = m.url.split('?').next().unwrap_or("");
    let known = matches!(path, "/v1/logs" | "/v1/metrics" | "/v1/traces");
    if !known {
        return Verdict::Reject(404);
    }
    let key_ok = !key.is_empty()
        && m.key
            .is_some_and(|k| constant_time_eq(k.trim().as_bytes(), key.as_bytes()));
    if !key_ok {
        return Verdict::Reject(401);
    }
    let (method, content_type, content_length) = (m.method, m.content_type, m.content_length);
    if *method != Method::Post {
        return Verdict::Reject(405);
    }
    let json = content_type.is_some_and(|ct| {
        ct.split(';')
            .next()
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json"))
    });
    if !json {
        return Verdict::Reject(415);
    }
    if content_length.is_some_and(|n| n > MAX_BODY_BYTES) {
        return Verdict::Reject(413);
    }
    if path == "/v1/logs" {
        Verdict::Forward
    } else {
        Verdict::Discard
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn header_value(req: &Request, name: &'static str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str().to_string())
}

fn reply(req: Request, code: u16, body: &str) {
    let mut resp = Response::new(
        StatusCode(code),
        Vec::new(),
        Cursor::new(body.as_bytes().to_vec()),
        Some(body.len()),
        None,
    );
    if let Ok(h) = Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]) {
        resp.add_header(h);
    }
    let _ = req.respond(resp);
}

/// Handles one request; returns true if the UI should wake: an envelope was forwarded, or this
/// was the first request turned away for want of the key.
fn handle(
    mut req: Request,
    port: u16,
    key: &str,
    tx: &Sender<Envelope>,
    stats: &OtelStats,
) -> bool {
    let host = header_value(&req, "Host");
    let content_type = header_value(&req, "Content-Type");
    let sent_key = header_value(&req, KEY_HEADER);
    let verdict = check(
        &Meta {
            method: req.method(),
            url: req.url(),
            host: host.as_deref(),
            content_type: content_type.as_deref(),
            content_length: req.body_length(),
            key: sent_key.as_deref(),
        },
        port,
        key,
    );
    match verdict {
        Verdict::Reject(code) => {
            stats.rejected.fetch_add(1, Ordering::Relaxed);
            let first_keyless =
                code == 401 && stats.unauthorized.fetch_add(1, Ordering::Relaxed) == 0;
            reply(req, code, "{}");
            first_keyless
        }
        Verdict::Discard => {
            reply(req, 200, "{}");
            false
        }
        Verdict::Forward => {
            let mut body = Vec::new();
            let limit = u64::try_from(MAX_BODY_BYTES).unwrap_or(u64::MAX) + 1;
            if req.as_reader().take(limit).read_to_end(&mut body).is_err()
                || body.len() > MAX_BODY_BYTES
            {
                stats.rejected.fetch_add(1, Ordering::Relaxed);
                reply(req, 413, "{}");
                return false;
            }
            let Ok(json) = serde_json::from_slice::<serde_json::Value>(&body) else {
                stats.rejected.fetch_add(1, Ordering::Relaxed);
                reply(req, 400, "{}");
                return false;
            };
            match tx.try_send(Envelope::new(Source::Otel, json)) {
                Ok(()) => {
                    stats.accepted.fetch_add(1, Ordering::Relaxed);
                    reply(req, 200, "{}");
                    true
                }
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                    stats.rejected.fetch_add(1, Ordering::Relaxed);
                    // 503 lets the exporter retry later instead of losing the batch silently.
                    reply(req, 503, "{}");
                    false
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpStream;

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    fn meta<'a>(
        method: &'a Method,
        url: &'a str,
        host: Option<&'a str>,
        content_type: Option<&'a str>,
        content_length: Option<usize>,
    ) -> Meta<'a> {
        Meta {
            method,
            url,
            host,
            content_type,
            content_length,
            key: Some(KEY),
        }
    }

    #[test]
    fn verdicts() {
        let h = Some("127.0.0.1:4318");
        let j = Some("application/json; charset=utf-8");
        let (post, get) = (Method::Post, Method::Get);
        let v = |m: Meta| check(&m, 4318, KEY);
        assert_eq!(v(meta(&post, "/v1/logs", h, j, Some(10))), Verdict::Forward);
        assert_eq!(v(meta(&post, "/v1/metrics", h, j, None)), Verdict::Discard);
        assert_eq!(v(meta(&get, "/v1/logs", h, j, None)), Verdict::Reject(405));
        assert_eq!(v(meta(&post, "/x", h, j, None)), Verdict::Reject(404));
        assert_eq!(
            v(meta(
                &post,
                "/v1/logs",
                h,
                Some("application/x-protobuf"),
                None
            )),
            Verdict::Reject(415)
        );
        assert_eq!(
            v(meta(&post, "/v1/logs", h, j, Some(MAX_BODY_BYTES + 1))),
            Verdict::Reject(413)
        );
        assert_eq!(
            v(meta(&post, "/v1/logs", Some("evil:4318"), j, None)),
            Verdict::Reject(403)
        );
    }

    /// Without this install's secret nothing is accepted, not even metrics.
    #[test]
    fn requires_the_install_key() {
        let h = Some("127.0.0.1:4318");
        let j = Some("application/json");
        let post = Method::Post;
        for (key, path) in [
            (None, "/v1/logs"),
            (Some(""), "/v1/logs"),
            (Some("0123456789abcdef0123456789abcdee"), "/v1/logs"),
            (Some("0123456789abcdef"), "/v1/logs"),
            (None, "/v1/metrics"),
        ] {
            let m = Meta {
                key,
                ..meta(&post, path, h, j, Some(2))
            };
            assert_eq!(check(&m, 4318, KEY), Verdict::Reject(401), "{key:?} {path}");
        }
        // An empty configured key never matches (not even an empty header).
        let m = Meta {
            key: Some(""),
            ..meta(&post, "/v1/logs", h, j, Some(2))
        };
        assert_eq!(check(&m, 4318, ""), Verdict::Reject(401));
    }

    #[test]
    fn key_file_is_created_once_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let a = load_or_create_key(dir.path()).unwrap();
        assert!(valid_key(&a), "{a}");
        assert_eq!(load_or_create_key(dir.path()).unwrap(), a);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // A damaged file is replaced.
        std::fs::write(dir.path().join(KEY_FILE), "nope").unwrap();
        let b = load_or_create_key(dir.path()).unwrap();
        assert!(valid_key(&b));
        assert_ne!(a, b);
    }

    #[test]
    fn port_in_use_is_spelled_out() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = taken.local_addr().unwrap().to_string();
        let (tx, _rx) = crossbeam_channel::bounded(1);
        let Err(e) = OtelReceiver::start(&addr, KEY.into(), tx, Arc::new(|| {})) else {
            panic!("bound a port that is in use");
        };
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse, "{e}");
        let text = bind_error_text(&e);
        assert!(text.contains("already taken by another program"), "{text}");
    }

    fn post(port: u16, key: Option<&str>, body: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let key = key
            .map(|k| format!("{KEY_HEADER}: {k}\r\n"))
            .unwrap_or_default();
        write!(
            s,
            "POST /v1/logs HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n{key}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    }

    /// `n`'s value once it reached `want` (or after 5 s).
    fn settled(n: &AtomicU64, want: u64) -> u64 {
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while n.load(Ordering::SeqCst) < want && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(20));
        n.load(Ordering::SeqCst)
    }

    #[test]
    fn forwards_logs_end_to_end() {
        let (tx, rx) = crossbeam_channel::bounded(4);
        let wakes = Arc::new(AtomicU64::new(0));
        let w = Arc::clone(&wakes);
        let wake = Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let r = OtelReceiver::start("127.0.0.1:0", KEY.into(), tx, wake).unwrap();
        let port = r.port();
        let body = r#"{"resourceLogs":[]}"#;

        let out = post(port, None, body);
        assert!(out.starts_with("HTTP/1.1 401"), "{out}");
        let out = post(port, Some("ffffffffffffffffffffffffffffffff"), body);
        assert!(out.starts_with("HTTP/1.1 401"), "{out}");
        assert_eq!(r.stats().rejected.load(Ordering::Relaxed), 2);
        assert_eq!(r.stats().unauthorized.load(Ordering::Relaxed), 2);
        assert!(rx.try_recv().is_err(), "nothing forwarded without the key");
        // Only the first keyless request wakes the UI (for its one-time notice). The wake comes
        // just after the reply, so wait for it.
        assert_eq!(settled(&wakes, 1), 1);

        let out = post(port, Some(KEY), body);
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        let env = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(env.src, Source::Otel);
        assert_eq!(env.payload, serde_json::json!({"resourceLogs":[]}));
        assert_eq!(r.stats().accepted.load(Ordering::Relaxed), 1);
        assert_eq!(settled(&wakes, 2), 2);
        assert_eq!(r.stats().unauthorized.load(Ordering::Relaxed), 2);
    }
}
