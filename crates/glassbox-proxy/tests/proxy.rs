//! Integration tests: run the built `glassbox-proxy` around the `echo_mcp` example, with an
//! in-process GlassBox IPC listener bound to a unique endpoint (never the real app's).

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use glassbox_core::ipc::IpcServer;
use glassbox_core::paths::ENV_SOCKET;
use glassbox_core::protocol::{Direction, Envelope, Source};
use serde_json::{Value, json};

const PROXY: &str = env!("CARGO_BIN_EXE_glassbox-proxy");
const SERVER: &str = "echo-test";

struct Sink {
    got: Mutex<Vec<Envelope>>,
    cv: Condvar,
}

/// Starts (once) a listener on a unique endpoint and points `GLASSBOX_SOCKET` at it. Every test
/// calls this first, before spawning anything, so the environment is written before any test
/// reads it.
fn sink() -> &'static Sink {
    static SINK: OnceLock<&'static Sink> = OnceLock::new();
    SINK.get_or_init(|| {
        test_env::set(ENV_SOCKET, &unique_endpoint("proxytest"));
        let server = IpcServer::bind().expect("bind test listener");
        let (tx, rx) = crossbeam_channel::bounded::<Envelope>(4096);
        server.spawn(tx, || {}).expect("spawn listener");
        let sink: &'static Sink = Box::leak(Box::new(Sink {
            got: Mutex::new(Vec::new()),
            cv: Condvar::new(),
        }));
        std::thread::spawn(move || {
            for env in rx {
                if let Ok(mut got) = sink.got.lock() {
                    got.push(env);
                }
                sink.cv.notify_all();
            }
        });
        sink
    })
}

fn unique_endpoint(tag: &str) -> String {
    let name = format!(
        "glassbox-{tag}-{}-{}",
        std::process::id(),
        glassbox_core::now_ms()
    );
    if cfg!(windows) {
        name
    } else {
        std::env::temp_dir()
            .join(format!("{name}.sock"))
            .to_string_lossy()
            .into_owned()
    }
}

/// Proxy envelopes from producer `pid`, waiting until `done` says the list is complete or
/// `timeout` passes.
fn proxy_envelopes(
    pid: u32,
    timeout: Duration,
    done: impl Fn(&[Envelope]) -> bool,
) -> Vec<Envelope> {
    let s = sink();
    let start = Instant::now();
    let mut got = s.got.lock().expect("sink lock");
    loop {
        let mine: Vec<Envelope> = got
            .iter()
            .filter(|e| e.pid == pid && e.src == Source::Proxy)
            .cloned()
            .collect();
        let left = timeout.saturating_sub(start.elapsed());
        if done(&mine) || left.is_zero() {
            return mine;
        }
        got = s.cv.wait_timeout(got, left).expect("sink wait").0;
    }
}

fn has_exit(envs: &[Envelope]) -> bool {
    envs.iter()
        .any(|e| e.payload.get("glassbox_proxy_event") == Some(&json!("exit")))
}

fn echo_exe() -> PathBuf {
    let proxy = PathBuf::from(PROXY);
    let dir = proxy.parent().expect("proxy dir").join("examples");
    let exe = dir.join(format!("echo_mcp{}", std::env::consts::EXE_SUFFIX));
    assert!(
        exe.is_file(),
        "{} missing: run through `cargo test`, which builds the examples",
        exe.display()
    );
    exe
}

struct Run {
    pid: u32,
    out: Output,
    took: Duration,
}

/// Runs the proxy around `echo_mcp`, feeding `input` and closing stdin.
fn run_proxy(flags: &[&str], envs: &[(&str, &str)], input: Vec<u8>) -> Run {
    let echo = echo_exe();
    let start = Instant::now();
    let mut cmd = Command::new(PROXY);
    cmd.args(flags)
        .arg("--")
        .arg(&echo)
        .env_remove("GLASSBOX_PROXY_MIRROR")
        .env_remove("ECHO_MODE")
        .env_remove("ECHO_EXIT_CODE")
        .env_remove("ECHO_GRANDCHILD")
        .env_remove("ECHO_PID_FILE")
        .env_remove("ECHO_BURST")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().expect("spawn proxy");
    let pid = child.id();
    let mut stdin = child.stdin.take().expect("stdin");
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let out = child.wait_with_output().expect("wait proxy");
    let _ = writer.join();
    Run {
        pid,
        out,
        took: start.elapsed(),
    }
}

/// A mix of tricky framing: CRLF, a notification, a 1 MiB line, non-ASCII, and a final line
/// without a trailing newline.
fn tricky_input() -> Vec<u8> {
    let mut input = Vec::new();
    input.extend_from_slice(
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\r\n",
    );
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n");
    let big = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"data":"a".repeat(1024 * 1024)}});
    input.extend_from_slice(&serde_json::to_vec(&big).expect("encode"));
    input.push(b'\n');
    input.extend_from_slice(
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\",\"params\":{\"s\":\"h\u{e9}llo \u{2713}\"}}"
            .as_bytes(),
    );
    input
}

#[test]
fn raw_round_trip_is_byte_exact_and_mirrored() {
    sink();
    let input = tricky_input();
    let run = run_proxy(&["--name", SERVER], &[("ECHO_MODE", "raw")], input.clone());
    assert_eq!(run.out.status.code(), Some(0));
    assert!(
        run.out.stdout == input,
        "pass-through differs: {} bytes in, {} bytes out",
        input.len(),
        run.out.stdout.len()
    );
    let stderr = String::from_utf8_lossy(&run.out.stderr);
    assert!(
        stderr.contains("echo_mcp: started"),
        "child stderr is inherited: {stderr}"
    );

    let envs = proxy_envelopes(run.pid, Duration::from_secs(10), has_exit);
    assert!(envs.iter().all(|e| e.server.as_deref() == Some(SERVER)));
    let first = envs.first().expect("start envelope");
    assert_eq!(first.payload["glassbox_proxy_event"], "start");
    assert_eq!(first.dir, Some(Direction::ServerToClient));
    assert!(
        first.payload["command"]
            .as_str()
            .is_some_and(|c| c.contains("echo_mcp")),
        "{}",
        first.payload
    );
    let last = envs.last().expect("exit envelope");
    assert_eq!(
        last.payload,
        json!({"glassbox_proxy_event":"exit","code":0})
    );
    assert_eq!(last.dir, Some(Direction::ServerToClient));

    let lines = |dir: Direction| -> Vec<&Value> {
        envs.iter()
            .filter(|e| e.dir == Some(dir) && e.payload.get("glassbox_proxy_event").is_none())
            .map(|e| &e.payload)
            .collect()
    };
    // The mirror never stalls the pass-through: a second 1 MiB line is skipped (and reported on
    // stderr) when the first is not written to the app within `LARGE_DRAIN_WAIT`, which can
    // happen on a loaded CI runner. And the exit event never waits behind a backlog: lines still
    // queued when the final flush runs out are dropped (reported separately). Only those lines
    // may be missing, and only with their report.
    let reported = stderr.contains("could not keep up");
    let cut_at_exit = stderr.contains("still queued at exit");
    let full = vec![json!(1), Value::Null, json!(2), json!(3)];
    let without_big = vec![json!(1), Value::Null, json!(3)];
    let mut skipped = 0;
    for dir in [Direction::ClientToServer, Direction::ServerToClient] {
        let got = lines(dir);
        let ids: Vec<Value> = got.iter().map(|p| p["id"].clone()).collect();
        let ok = if ids == full {
            true
        } else if reported && ids == without_big {
            skipped += 1;
            true
        } else {
            cut_at_exit && (full.starts_with(&ids) || (reported && without_big.starts_with(&ids)))
        };
        assert!(ok, "{dir:?}: ids {ids:?}; {stderr}");
        if let Some(big) = got.iter().find(|p| p["id"] == 2) {
            assert_eq!(
                big["params"]["data"].as_str().map(str::len),
                Some(1024 * 1024)
            );
        }
        if let Some(last) = got.iter().find(|p| p["id"] == 3) {
            assert_eq!(last["params"]["s"], json!("h\u{e9}llo \u{2713}"));
        }
    }
    if !cut_at_exit {
        // Both big lines are never lost: the first one always fits the empty background queue.
        assert!(skipped < 2, "both large lines were skipped: {stderr}");
        assert_eq!(skipped > 0, reported, "drop report matches: {stderr}");
    }
}

#[test]
fn json_mode_answers_and_propagates_exit_code() {
    sink();
    let mut input = Vec::new();
    for (id, method) in [(1, "initialize"), (2, "tools/list")] {
        let req = json!({"jsonrpc":"2.0","id":id,"method":method,"params":{"n":id}});
        input.extend_from_slice(&serde_json::to_vec(&req).expect("encode"));
        input.push(b'\n');
    }
    let run = run_proxy(&["--name", SERVER], &[("ECHO_EXIT_CODE", "3")], input);
    assert_eq!(run.out.status.code(), Some(3));
    let replies: Vec<Value> = run
        .out
        .stdout
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).expect("reply json"))
        .collect();
    assert_eq!(
        replies,
        vec![
            json!({"jsonrpc":"2.0","id":1,"result":{"echo":{"n":1}}}),
            json!({"jsonrpc":"2.0","id":2,"result":{"echo":{"n":2}}}),
        ]
    );
    let envs = proxy_envelopes(run.pid, Duration::from_secs(10), has_exit);
    let last = envs.last().expect("exit envelope");
    assert_eq!(
        last.payload,
        json!({"glassbox_proxy_event":"exit","code":3})
    );
    let s2c: Vec<&Envelope> = envs
        .iter()
        .filter(|e| e.dir == Some(Direction::ServerToClient) && e.payload.get("result").is_some())
        .collect();
    assert_eq!(s2c.len(), 2);
    let c2s = envs
        .iter()
        .filter(|e| e.dir == Some(Direction::ClientToServer))
        .count();
    assert_eq!(c2s, 2);
}

#[test]
fn no_listener_does_not_affect_pass_through() {
    sink();
    let input = tricky_input();
    let missing = unique_endpoint("nobody");
    let run = run_proxy(
        &["--name", SERVER],
        &[("ECHO_MODE", "raw"), (ENV_SOCKET, &missing)],
        input.clone(),
    );
    assert_eq!(run.out.status.code(), Some(0));
    assert!(run.out.stdout == input, "pass-through differs");
    // Generous: the first launch of a freshly linked binary can be slowed by antivirus scanning.
    assert!(run.took < Duration::from_secs(30), "took {:?}", run.took);
}

#[test]
fn no_mirror_flag_and_env_disable_mirroring() {
    sink();
    let input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n".to_vec();
    let by_flag = run_proxy(
        &["--name", SERVER, "--no-mirror"],
        &[("ECHO_MODE", "raw")],
        input.clone(),
    );
    let by_env = run_proxy(
        &["--name", SERVER],
        &[("ECHO_MODE", "raw"), ("GLASSBOX_PROXY_MIRROR", "0")],
        input.clone(),
    );
    for run in [&by_flag, &by_env] {
        assert_eq!(run.out.status.code(), Some(0));
        assert_eq!(run.out.stdout, input);
    }
    // Anything they (wrongly) mirrored was written before they exited. A mirrored run started
    // after them has to start, connect, mirror and exit before its exit event arrives, which
    // takes far longer than the app reading what is already written, and scales with how
    // loaded the machine is.
    let control = run_proxy(&["--name", SERVER], &[("ECHO_MODE", "raw")], input);
    let envs = proxy_envelopes(control.pid, Duration::from_secs(30), has_exit);
    assert!(has_exit(&envs), "the mirrored control run was not mirrored");
    for run in [&by_flag, &by_env] {
        let envs = proxy_envelopes(run.pid, Duration::ZERO, |_| true);
        assert!(envs.is_empty(), "mirrored {} envelopes", envs.len());
    }
}

#[test]
fn spawn_failure_exits_127_and_reports() {
    sink();
    let mut child = Command::new(PROXY)
        .args([
            "--name",
            SERVER,
            "--",
            "glassbox-definitely-missing-command-xyz",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn proxy");
    let pid = child.id();
    drop(child.stdin.take());
    let mut stderr = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut stderr);
    }
    let out = child.wait_with_output().expect("wait");
    assert_eq!(out.status.code(), Some(127));
    assert!(out.stdout.is_empty());
    assert!(stderr.contains("failed to start"), "{stderr}");
    let envs = proxy_envelopes(pid, Duration::from_secs(5), has_exit);
    assert_eq!(envs.len(), 2, "{envs:?}");
    assert_eq!(envs[0].payload["glassbox_proxy_event"], "start");
    assert_eq!(envs[1].payload["code"], 127);
    assert!(envs[1].payload["error"].is_string());
}

#[test]
fn output_is_forwarded_before_a_newline_arrives() {
    sink();
    let mut child = Command::new(PROXY)
        .args(["--no-mirror", "--"])
        .arg(echo_exe())
        .env("ECHO_MODE", "raw")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn proxy");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = child.stdout.take().expect("stdout");
    stdin.write_all(b"partial").expect("write");
    stdin.flush().expect("flush");
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || {
        let mut buf = [0u8; 7];
        let ok = stdout.read_exact(&mut buf).is_ok();
        let _ = tx.send((ok, buf));
    });
    let got = rx.recv_timeout(Duration::from_secs(30));
    drop(stdin);
    let status = child.wait().expect("wait");
    let (ok, buf) = got.expect("partial line was not forwarded while stdin stayed open");
    assert!(ok);
    assert_eq!(&buf, b"partial");
    assert_eq!(status.code(), Some(0));
}

/// Exit code of a child stopped by `kill_tree`: `taskkill /F` exits it with 1 on Windows; on Unix
/// SIGTERM ends it and the proxy reports `128 + 15`.
const KILLED_CODE: i32 = if cfg!(windows) { 1 } else { 143 };

#[test]
fn child_ignoring_eof_is_killed_after_grace() {
    sink();
    let pid_file = PidFile::new("eof");
    let run = run_proxy(
        &["--name", SERVER],
        &[
            ("ECHO_MODE", "hang"),
            ("ECHO_GRANDCHILD", "1"),
            ("ECHO_PID_FILE", pid_file.path_str()),
        ],
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n".to_vec(),
    );
    assert_eq!(run.out.status.code(), Some(KILLED_CODE));
    assert!(
        run.took >= Duration::from_millis(4500) && run.took < Duration::from_secs(40),
        "took {:?}",
        run.took
    );
    let envs = proxy_envelopes(run.pid, Duration::from_secs(5), has_exit);
    let last = envs.last().expect("exit envelope");
    assert_eq!(last.payload["glassbox_proxy_event"], "exit");
    assert_eq!(last.payload["code"], KILLED_CODE);
    if cfg!(unix) {
        assert_eq!(last.payload["signal"], 15);
    }
    // The grandchild (the real server under `npx` / `uvx`) ignores EOF too; it must not survive.
    let (child, grandchild) = pid_file.read(Duration::from_secs(5));
    let _reaper = Reaper(vec![child, grandchild]);
    assert_ne!(grandchild, 0, "echo_mcp did not start its grandchild");
    assert_gone(&[child, grandchild], Duration::from_secs(10));
}

#[test]
fn burst_before_exit_still_delivers_exit_event() {
    sink();
    let burst = 5000;
    let run = run_proxy(
        &["--name", SERVER],
        &[("ECHO_BURST", &burst.to_string())],
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n".to_vec(),
    );
    assert_eq!(run.out.status.code(), Some(0));
    let lines = run
        .out
        .stdout
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .count();
    assert_eq!(lines, burst + 1, "pass-through lost lines");
    let envs = proxy_envelopes(run.pid, Duration::from_secs(10), has_exit);
    let last = envs.last().expect("exit envelope");
    assert_eq!(
        last.payload,
        json!({"glassbox_proxy_event":"exit","code":0}),
        "the exit event must arrive, after every mirrored line"
    );
}

#[test]
fn oversized_response_is_replaced_by_a_drop_marker() {
    sink();
    let data = "a".repeat(9 * 1024 * 1024);
    let req =
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"big","data":data}});
    let mut input = serde_json::to_vec(&req).expect("encode");
    input.push(b'\n');
    let run = run_proxy(&["--name", SERVER], &[], input);
    assert_eq!(run.out.status.code(), Some(0));
    assert!(
        run.out.stdout.len() > 9 * 1024 * 1024,
        "the reply is forwarded whole"
    );
    let envs = proxy_envelopes(run.pid, Duration::from_secs(10), has_exit);
    let marker = envs
        .iter()
        .find(|e| e.payload.get("glassbox_proxy_event") == Some(&json!("dropped")))
        .unwrap_or_else(|| panic!("no drop marker in {} envelopes", envs.len()));
    assert_eq!(marker.dir, Some(Direction::ServerToClient));
    assert_eq!(marker.payload["id"], 5);
    assert_eq!(marker.payload["error"], false);
    assert_eq!(marker.payload["reason"], "too large");
    assert!(marker.payload["bytes"].as_u64().unwrap_or(0) > 9 * 1024 * 1024);
    // The request is a request, not a response: it is summarised as before.
    assert!(envs.iter().any(|e| {
        e.dir == Some(Direction::ClientToServer)
            && e.payload
                .as_str()
                .is_some_and(|t| t.contains("-byte line truncated"))
    }));
}

/// A proxy killed outright cannot send its exit event; the app's IPC server makes one when the
/// proxy's connection closes, so the session and its pending calls still end.
#[test]
fn killed_proxy_still_gets_an_exit_event() {
    sink();
    let mut proxy = Command::new(PROXY)
        .args(["--name", SERVER, "--"])
        .arg(echo_exe())
        .env_remove("GLASSBOX_PROXY_MIRROR")
        .env_remove("ECHO_MODE")
        .env_remove("ECHO_BURST")
        .env_remove("ECHO_GRANDCHILD")
        .env_remove("ECHO_PID_FILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn proxy");
    let pid = proxy.id();
    let started = proxy_envelopes(pid, Duration::from_secs(30), |e| !e.is_empty());
    assert_eq!(
        started
            .first()
            .map(|e| e.payload["glassbox_proxy_event"].clone()),
        Some(json!("start"))
    );
    proxy.kill().expect("kill proxy");
    let _ = proxy.wait();
    let envs = proxy_envelopes(pid, Duration::from_secs(10), has_exit);
    let last = envs.last().expect("exit envelope");
    assert_eq!(
        last.payload,
        json!({"glassbox_proxy_event":"exit","code":null,"lost":true})
    );
    assert_eq!(last.server.as_deref(), Some(SERVER));
}

/// Starts the proxy around a hanging `echo_mcp` with a grandchild, and waits until both started.
fn start_hanging_tree(pid_file: &PidFile) -> (std::process::Child, u32, u32, Reaper) {
    let proxy = Command::new(PROXY)
        .args(["--name", SERVER, "--"])
        .arg(echo_exe())
        .env_remove("GLASSBOX_PROXY_MIRROR")
        .env_remove("ECHO_BURST")
        .env("ECHO_MODE", "hang")
        .env("ECHO_GRANDCHILD", "1")
        .env("ECHO_PID_FILE", pid_file.path_str())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn proxy");
    let (child, grandchild) = pid_file.read(Duration::from_secs(30));
    let reaper = Reaper(vec![proxy.id(), child, grandchild]);
    assert_ne!(grandchild, 0, "echo_mcp did not start its grandchild");
    // Keep the pipes open (dropping stdin would start the EOF grace instead).
    assert!(proxy.stdin.is_some() && proxy.stdout.is_some());
    (proxy, child, grandchild, reaper)
}

/// SIGTERM to the proxy (what Node's `child.kill()` sends): the tree is stopped, the exit event is
/// still sent, and the proxy exits with 128 + 15.
#[cfg(unix)]
#[test]
fn sigterm_stops_the_tree_and_reports_exit() {
    sink();
    let pid_file = PidFile::new("sigterm");
    let (mut proxy, child, grandchild, _reaper) = start_hanging_tree(&pid_file);
    let pid = proxy.id();
    let start = Instant::now();
    let status = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .expect("run kill");
    assert!(status.success());
    let exit = proxy.wait().expect("wait proxy");
    assert_eq!(exit.code(), Some(143));
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "took {:?}",
        start.elapsed()
    );
    let envs = proxy_envelopes(pid, Duration::from_secs(5), has_exit);
    let last = envs.last().expect("exit envelope");
    assert_eq!(
        last.payload,
        json!({"glassbox_proxy_event":"exit","code":143,"signal":15})
    );
    assert_gone(&[child, grandchild], Duration::from_secs(10));
}

/// A proxy ended by `TerminateProcess` (Node's `child.kill()` on Windows) cannot clean up, but
/// its kill-on-close job object still takes the whole tree down.
#[cfg(windows)]
#[test]
fn terminated_proxy_takes_its_tree_down() {
    sink();
    let pid_file = PidFile::new("terminate");
    let (mut proxy, child, grandchild, _reaper) = start_hanging_tree(&pid_file);
    proxy.kill().expect("terminate proxy");
    let _ = proxy.wait();
    assert_gone(&[child, grandchild], Duration::from_secs(10));
}

/// A file `echo_mcp` writes its pid and its grandchild's pid to; removed on drop.
struct PidFile(PathBuf);

impl PidFile {
    fn new(tag: &str) -> Self {
        Self(std::env::temp_dir().join(format!(
            "glassbox-proxytest-{tag}-{}-{}.pids",
            std::process::id(),
            glassbox_core::now_ms()
        )))
    }

    fn path_str(&self) -> &str {
        self.0.to_str().expect("utf-8 temp path")
    }

    /// Waits for the file and returns `(child pid, grandchild pid)`.
    fn read(&self, timeout: Duration) -> (u32, u32) {
        let start = Instant::now();
        loop {
            if let Ok(text) = std::fs::read_to_string(&self.0) {
                let pids: Vec<u32> = text
                    .split_whitespace()
                    .filter_map(|p| p.parse().ok())
                    .collect();
                if let [child, grandchild] = pids[..] {
                    return (child, grandchild);
                }
            }
            assert!(
                start.elapsed() < timeout,
                "{} never written",
                self.0.display()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for PidFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Kills the listed processes if the test fails, so a broken build never leaves hanging
/// `echo_mcp` processes behind. Does nothing when the test passes (they are gone by then, and
/// their pids may already belong to someone else).
struct Reaper(Vec<u32>);

impl Drop for Reaper {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        for pid in self.0.iter().copied().filter(|p| *p != 0 && alive(*p)) {
            let pid = pid.to_string();
            let mut cmd = if cfg!(windows) {
                let mut c = Command::new("taskkill");
                c.args(["/PID", &pid, "/T", "/F"]);
                c
            } else {
                let mut c = Command::new("kill");
                c.args(["-KILL", &pid]);
                c
            };
            let _ = cmd
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

/// Whether a process with this pid exists.
fn alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .expect("run tasklist");
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    }
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

/// Asserts that every pid is gone within `timeout`.
fn assert_gone(pids: &[u32], timeout: Duration) {
    let start = Instant::now();
    loop {
        let left: Vec<u32> = pids.iter().copied().filter(|p| alive(*p)).collect();
        if left.is_empty() {
            return;
        }
        assert!(start.elapsed() < timeout, "still running: {left:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn usage_errors() {
    sink();
    let out = Command::new(PROXY)
        .args(["--name", SERVER])
        .stdin(Stdio::null())
        .output()
        .expect("run");
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let out = Command::new(PROXY).arg("--version").output().expect("run");
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("glassbox-proxy "));
}

/// Test-only environment mutation, isolated so the `unsafe` stays out of the binary.
#[allow(unsafe_code)]
mod test_env {
    pub fn set(key: &str, value: &str) {
        // SAFETY: called exactly once, inside the `OnceLock` initialiser that every test runs
        // before it spawns a process or reads the environment, so no other thread is reading or
        // writing the environment concurrently.
        unsafe { std::env::set_var(key, value) };
    }
}
