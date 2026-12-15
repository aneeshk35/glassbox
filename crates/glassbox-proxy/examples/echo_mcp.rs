//! A tiny stdio "MCP server" used by the proxy's integration tests (and handy for manual tests:
//! `glassbox-proxy --name echo -- target/debug/examples/echo_mcp`).
//!
//! * Default (`ECHO_MODE` unset or `json`): reads newline-delimited JSON-RPC and answers every
//!   request (a message with `id` and `method`) with
//!   `{"jsonrpc":"2.0","id":<id>,"result":{"echo":<params>}}`. Notifications get no answer.
//! * `ECHO_MODE=raw`: copies stdin to stdout byte for byte, flushing after every read.
//! * `ECHO_MODE=hang`: like `json`, but keeps running after stdin EOF (until killed).
//!
//! Options for the process-tree and shutdown tests:
//! * `ECHO_GRANDCHILD=1`: at start-up, starts a copy of itself in `hang` mode with null stdio (a
//!   grandchild of the proxy that ignores stdin EOF, like the real server under `npx`).
//! * `ECHO_PID_FILE=<path>`: once started, writes `<own pid> <grandchild pid or 0>` to the file.
//! * `ECHO_BURST=<n>`: after stdin EOF, writes `n` notification lines before exiting.
//!
//! It writes one line to stderr at start-up and exits on stdin EOF with `ECHO_EXIT_CODE`
//! (default 0).

use std::io::{BufRead, Read, Write};
use std::process::{Command, Stdio};

fn main() {
    let mode = std::env::var("ECHO_MODE").unwrap_or_default();
    let _ = writeln!(std::io::stderr(), "echo_mcp: started (mode {mode:?})");
    let grandchild = (std::env::var_os("ECHO_GRANDCHILD").is_some_and(|v| v == "1"))
        .then(spawn_grandchild)
        .flatten();
    if let Some(path) = std::env::var_os("ECHO_PID_FILE") {
        let pids = format!("{} {}", std::process::id(), grandchild.unwrap_or(0));
        // Write then rename, so a reader never sees a partial file.
        let tmp = std::path::PathBuf::from(&path).with_extension("tmp");
        if std::fs::write(&tmp, pids).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    let stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    match mode.as_str() {
        "raw" => raw(stdin, &mut stdout),
        _ => json(stdin, &mut stdout),
    }
    let burst = std::env::var("ECHO_BURST")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0);
    for i in 0..burst {
        let line = format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\",\"params\":{{\"i\":{i}}}}}\n"
        );
        if stdout.write_all(line.as_bytes()).is_err() {
            break;
        }
    }
    let _ = stdout.flush();
    if mode == "hang" {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    let code = std::env::var("ECHO_EXIT_CODE")
        .ok()
        .and_then(|v| v.trim().parse::<i32>().ok())
        .unwrap_or(0);
    std::process::exit(code);
}

/// Starts a copy of this program in `hang` mode with null stdio; returns its pid.
fn spawn_grandchild() -> Option<u32> {
    let exe = std::env::current_exe().ok()?;
    let child = Command::new(exe)
        .env("ECHO_MODE", "hang")
        .env_remove("ECHO_GRANDCHILD")
        .env_remove("ECHO_PID_FILE")
        .env_remove("ECHO_BURST")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Deliberately never waited for: it must outlive us unless something kills it.
    Some(child.id())
}

fn raw(mut input: impl Read, mut output: impl Write) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match input.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                if output
                    .write_all(&buf[..n])
                    .and_then(|()| output.flush())
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

fn json(mut input: impl BufRead, mut output: impl Write) {
    let mut line = Vec::new();
    loop {
        line.clear();
        match input.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let Ok(msg) = serde_json::from_slice::<serde_json::Value>(&line) else {
            continue;
        };
        let (Some(id), Some(_method)) = (msg.get("id"), msg.get("method")) else {
            continue;
        };
        let params = msg
            .get("params")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let reply = serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {"echo": params}});
        let mut bytes = serde_json::to_vec(&reply).unwrap_or_default();
        bytes.push(b'\n');
        if output
            .write_all(&bytes)
            .and_then(|()| output.flush())
            .is_err()
        {
            return;
        }
    }
}
