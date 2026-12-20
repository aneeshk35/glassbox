//! `glassbox-mcp`: the GlassBox MCP server (stdio transport).
//!
//! Reads newline-delimited JSON-RPC 2.0 from stdin and writes responses to stdout; stdout carries
//! nothing but JSON-RPC messages, diagnostics go to stderr. Exposes the GlassBox tools
//! (`scene_apply`, `code_show`, `preview_write`, `status_note`), validates their arguments and
//! forwards each call to the GlassBox app over local IPC as a `Source::Mcp` envelope.
//!
//! Speaks both the `initialize`-based protocol revisions (2024-11-05 .. 2025-11-25) and the
//! stateless 2026-07-28 revision (`server/discover`, per-request `_meta`).

// stdout is the JSON-RPC channel: printing to it would corrupt the stream.
#![deny(clippy::print_stdout)]

mod link;
mod preview;
mod rpc;
mod server;
mod snapshot;
mod tools;

use std::io::{self, BufReader, Write};
use std::time::Duration;

use serde_json::Value;

use crate::link::{IpcLink, autolaunch_enabled};
use crate::rpc::{Line, MAX_MESSAGE_BYTES, handle_line, oversized_response, read_line_bounded};
use crate::server::Server;

/// Longest we wait on exit for forwarded envelopes to reach the app.
const EXIT_FLUSH: Duration = Duration::from_millis(300);

/// Writes one diagnostic line to stderr (never stdout).
pub(crate) fn diag(msg: &str) {
    let mut err = io::stderr().lock();
    let _ = writeln!(err, "glassbox-mcp: {msg}");
}

fn write_message(out: &mut impl Write, msg: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(msg).map_err(io::Error::other)?;
    bytes.push(b'\n');
    out.write_all(&bytes)?;
    out.flush()
}

fn main() {
    // Tool handler panics are caught (rpc.rs); any other panic ends the server.
    glassbox_core::panic_guard::abort_outside_guards();
    let link = IpcLink::new(autolaunch_enabled());
    let mut server = Server::new(link, glassbox_core::paths::preview_sandbox_dir());

    let mut input = BufReader::with_capacity(64 * 1024, io::stdin().lock());
    let mut output = io::stdout().lock();
    let mut buf: Vec<u8> = Vec::with_capacity(16 * 1024);

    loop {
        let response = match read_line_bounded(&mut input, &mut buf, MAX_MESSAGE_BYTES) {
            Ok(Line::Complete) => handle_line(&mut server, &buf),
            Ok(Line::Oversized { tail }) => {
                diag("dropped an oversized message");
                Some(oversized_response(&buf, &tail))
            }
            Ok(Line::Eof) => break,
            Err(e) => {
                diag(&format!("stdin read failed: {e}"));
                break;
            }
        };
        if let Some(msg) = response
            && let Err(e) = write_message(&mut output, &msg)
        {
            diag(&format!("stdout write failed: {e}"));
            break;
        }
        // Do not keep a huge buffer around after one large message.
        if buf.capacity() > 1024 * 1024 {
            buf = Vec::with_capacity(16 * 1024);
        }
    }

    server.shutdown(EXIT_FLUSH);
}
