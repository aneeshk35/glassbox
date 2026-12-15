//! Optional OTLP/HTTP JSON receiver for Claude Code usage telemetry (off by default).
//!
//! Listens on `127.0.0.1:4318` (the standard OTLP/HTTP port) and accepts
//! `POST /v1/logs` with `Content-Type: application/json` (body ≤ [`MAX_BODY_BYTES`]). Each body is
//! forwarded unchanged as a [`Source::Otel`] envelope into the ingest queue; the normaliser picks
//! out `claude_code.api_request` records (tokens, cost). Metrics and traces posts are acknowledged
//! and discarded so an exporter configured for them does not log errors.
//!
//! Point Claude Code at it with:
//! `CLAUDE_CODE_ENABLE_TELEMETRY=1 OTEL_LOGS_EXPORTER=otlp OTEL_EXPORTER_OTLP_PROTOCOL=http/json
//! OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318`.

use std::io::{self, Cursor, Read};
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

/// Counters shown in the UI.
#[derive(Debug, Default)]
pub struct OtelStats {
    /// Log batches forwarded to the ingest queue.
    pub accepted: AtomicU64,
    /// Requests rejected (bad path, type, size, JSON, or queue full).
    pub rejected: AtomicU64,
}

/// A running receiver; dropping it stops the server thread.
pub struct OtelReceiver {
    server: Arc<Server>,
    stopping: Arc<AtomicBool>,
    stats: Arc<OtelStats>,
    port: u16,
}

impl OtelReceiver {
    /// Binds `addr` (normally [`DEFAULT_ADDR`]) and forwards accepted bodies into `tx`.
    pub fn start(
        addr: &str,
        tx: Sender<Envelope>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<OtelReceiver> {
        let server = Arc::new(Server::http(addr).map_err(io::Error::other)?);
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
                            if handle(req, port, &tx, &st) {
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

/// Validates method, path, host, content type and declared length.
pub fn check(
    method: &Method,
    url: &str,
    host: Option<&str>,
    content_type: Option<&str>,
    content_length: Option<usize>,
    port: u16,
) -> Verdict {
    let host_ok = host.is_some_and(|h| {
        let h = h.trim();
        h.eq_ignore_ascii_case(&format!("127.0.0.1:{port}"))
            || h.eq_ignore_ascii_case(&format!("localhost:{port}"))
    });
    if !host_ok {
        return Verdict::Reject(403);
    }
    let path = url.split('?').next().unwrap_or("");
    let known = matches!(path, "/v1/logs" | "/v1/metrics" | "/v1/traces");
    if !known {
        return Verdict::Reject(404);
    }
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

/// Handles one request; returns true if an envelope was forwarded.
fn handle(mut req: Request, port: u16, tx: &Sender<Envelope>, stats: &OtelStats) -> bool {
    let verdict = check(
        req.method(),
        req.url(),
        header_value(&req, "Host").as_deref(),
        header_value(&req, "Content-Type").as_deref(),
        req.body_length(),
        port,
    );
    match verdict {
        Verdict::Reject(code) => {
            stats.rejected.fetch_add(1, Ordering::Relaxed);
            reply(req, code, "{}");
            false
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

    #[test]
    fn verdicts() {
        let h = Some("127.0.0.1:4318");
        let j = Some("application/json; charset=utf-8");
        assert_eq!(
            check(&Method::Post, "/v1/logs", h, j, Some(10), 4318),
            Verdict::Forward
        );
        assert_eq!(
            check(&Method::Post, "/v1/metrics", h, j, None, 4318),
            Verdict::Discard
        );
        assert_eq!(
            check(&Method::Get, "/v1/logs", h, j, None, 4318),
            Verdict::Reject(405)
        );
        assert_eq!(
            check(&Method::Post, "/x", h, j, None, 4318),
            Verdict::Reject(404)
        );
        assert_eq!(
            check(
                &Method::Post,
                "/v1/logs",
                h,
                Some("application/x-protobuf"),
                None,
                4318
            ),
            Verdict::Reject(415)
        );
        assert_eq!(
            check(
                &Method::Post,
                "/v1/logs",
                h,
                j,
                Some(MAX_BODY_BYTES + 1),
                4318
            ),
            Verdict::Reject(413)
        );
        assert_eq!(
            check(&Method::Post, "/v1/logs", Some("evil:4318"), j, None, 4318),
            Verdict::Reject(403)
        );
    }

    #[test]
    fn forwards_logs_end_to_end() {
        let (tx, rx) = crossbeam_channel::bounded(4);
        let r = OtelReceiver::start("127.0.0.1:0", tx, Arc::new(|| {})).unwrap();
        let port = r.port();
        let body = r#"{"resourceLogs":[]}"#;
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            s,
            "POST /v1/logs HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        let env = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(env.src, Source::Otel);
        assert_eq!(env.payload, serde_json::json!({"resourceLogs":[]}));
        assert_eq!(r.stats().accepted.load(Ordering::Relaxed), 1);
    }
}
