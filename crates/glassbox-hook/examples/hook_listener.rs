//! A stand-in for the GlassBox app's IPC listener, for manual testing and benchmarking of the
//! hook and the proxy.
//!
//! Binds the endpoint from `GLASSBOX_SOCKET` (set it to something unique so a running app is not
//! disturbed) and prints one line per received envelope to stdout: `<src> <pid> <payload bytes>`.
//! With `--json` the whole envelope is printed instead. Runs until killed.

use std::io::Write;

use glassbox_core::ipc::IpcServer;

fn main() {
    let json = std::env::args().any(|a| a == "--json");
    let server = match IpcServer::bind() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("hook_listener: cannot bind: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("hook_listener: listening on {}", server.endpoint());
    let (tx, rx) = crossbeam_channel::bounded(4096);
    if let Err(e) = server.spawn(tx, || {}) {
        eprintln!("hook_listener: cannot start: {e}");
        std::process::exit(1);
    }
    let mut out = std::io::stdout().lock();
    for env in rx {
        let line = if json {
            String::from_utf8_lossy(&env.encode_line())
                .trim_end()
                .to_string()
        } else {
            let bytes = serde_json::to_vec(&env.payload).map_or(0, |v| v.len());
            format!("{:?} {} {bytes}", env.src, env.pid)
        };
        if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
            return;
        }
    }
}
