//! End-to-end test of `glassbox-mcp`'s opt-in auto-launch of the app (`GLASSBOX_AUTOLAUNCH=1`).
//!
//! Runs the built `glassbox-mcp` binary over stdio with a private IPC endpoint and data dir, and
//! `GLASSBOX_APP` pointing at a fake app: a copy of this very test executable which, started with
//! [`FAKE_APP_DIR`] in its environment, binds the endpoint like the real app, records that it
//! started (plus its working directory and whether it saw an agent credential) and logs every
//! envelope it receives. The real `glassbox-app` is never started: the server runs from a copy in
//! a temporary folder, so no `glassbox-app` sits next to it, and `GLASSBOX_APP` (searched before
//! `PATH` and the install folders) always names the fake.
//!
//! This file has its own `main` (`harness = false` in Cargo.toml) because the fake app is this
//! executable started with no arguments, which under the default test harness would run every
//! test again.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Set in the environment of the fake app (inherited through `glassbox-mcp`): the folder where
/// it writes [`EVENTS`] and [`RECEIVED`] and watches for [`STOP`].
const FAKE_APP_DIR: &str = "GLASSBOX_TEST_FAKE_APP_DIR";
/// One line per fake-app event: `started ...`, `bound`, `bind-failed ...`, `exit`.
const EVENTS: &str = "events.log";
/// Every envelope the fake app received, one JSON line each.
const RECEIVED: &str = "received.jsonl";
/// Created by the test to make the fake app exit.
const STOP: &str = "stop";
/// A credential-looking variable given to `glassbox-mcp`; the app it starts must not inherit it.
const PLANTED_SECRET: &str = "ANTHROPIC_API_KEY";
/// Longest the fake app lives, in case the test dies before asking it to stop.
const FAKE_APP_LIFETIME: Duration = Duration::from_secs(60);
/// Generous bound for anything the test waits on (slow, loaded CI machines).
const TIMEOUT: Duration = Duration::from_secs(15);

fn main() {
    if let Some(dir) = std::env::var_os(FAKE_APP_DIR) {
        fake_app::run(Path::new(&dir));
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tests: [(&str, fn()); 2] = [
        (
            "autolaunch_starts_the_app_once_and_forwards",
            autolaunch_starts_the_app_once_and_forwards,
        ),
        ("no_launch_without_the_opt_in", no_launch_without_the_opt_in),
    ];
    if args.iter().any(|a| a == "--list") {
        if !args.iter().any(|a| a == "--ignored") {
            for (name, _) in tests {
                println!("{name}: test");
            }
        }
        return;
    }
    // Positional arguments are name filters, as with the default harness; flags are ignored.
    let filters: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str)
        .collect();
    let mut ran = 0;
    for (name, test) in tests {
        if !filters.is_empty() && !filters.iter().any(|f| name.contains(f)) {
            continue;
        }
        println!("test {name} ...");
        test();
        println!("test {name} ... ok");
        ran += 1;
    }
    println!("\ntest result: ok. {ran} passed; 0 failed");
}

// ------------------------------------------------------------------------------------- tests

fn autolaunch_starts_the_app_once_and_forwards() {
    let env = TestEnv::new("on");
    let fake = env.fake_app();
    let mut mcp = McpChild::spawn(&env, &fake, Some("1"));
    mcp.initialize();

    let scene = json!({"ops":[{"op":"add","id":"tower","shape":{"kind":"box","size":[1,4,1]}}]});
    let (text, err) = mcp.call_tool(2, "scene_apply", &scene);
    assert!(!err, "{text}");
    assert!(text.contains("Started the GlassBox app"), "{text}");
    if !text.contains("Shown live") {
        // The fake app took longer than the server's bounded launch wait (a loaded machine):
        // the server says so and keeps the scene, which the next call delivers.
        assert!(text.contains("still starting up"), "{text}");
        fake.wait_for_event("bound");
        let (text, err) = mcp.call_tool(3, "scene_apply", &json!({"ops":[]}));
        assert!(!err, "{text}");
        assert!(text.contains("Shown live"), "{text}");
        assert!(!text.contains("Started"), "a second launch: {text}");
    }
    // The scene reached the app over the endpoint it bound.
    fake.wait_for_received(|line| line.contains("scene_apply") && line.contains("tower"));

    // Later calls reuse the running app; none starts another one.
    let (text, err) = mcp.call_tool(
        4,
        "code_show",
        &json!({"path":"src/lib.rs","content":"pub fn f() {}\n"}),
    );
    assert!(!err, "{text}");
    assert_eq!(text, "Showing src/lib.rs (1 lines) in GlassBox.");
    fake.wait_for_received(|line| line.contains("code_show") && line.contains("src/lib.rs"));

    // The server exits promptly at EOF, and its stdout closes although the app it started is
    // still running: the app does not hold the client's pipes.
    mcp.finish();
    assert!(
        !fake.events().iter().any(|e| e == "exit"),
        "the fake app should still be running: {:?}",
        fake.events()
    );

    fake.stop();
    let events = fake.events();
    let started: Vec<&String> = events.iter().filter(|e| e.starts_with("started")).collect();
    assert_eq!(started.len(), 1, "launched exactly once: {events:?}");
    let started = started[0];
    assert!(
        started.contains("secret=absent"),
        "the app inherited {PLANTED_SECRET}: {started}"
    );
    // The app runs from its own folder, not from the MCP client's working directory.
    let cwd = started
        .split(" cwd=")
        .nth(1)
        .and_then(|rest| rest.split(" secret=").next())
        .expect("cwd recorded");
    assert_eq!(
        std::fs::canonicalize(cwd).unwrap(),
        std::fs::canonicalize(fake.exe.parent().unwrap()).unwrap(),
        "{started}"
    );
}

fn no_launch_without_the_opt_in() {
    let env = TestEnv::new("off");
    let fake = env.fake_app();
    let mut mcp = McpChild::spawn(&env, &fake, None);
    mcp.initialize();

    let scene = json!({"ops":[{"op":"add","id":"tower","shape":{"kind":"box","size":[1,4,1]}}]});
    let (text, err) = mcp.call_tool(2, "scene_apply", &scene);
    assert!(!err, "{text}");
    assert!(text.contains("The GlassBox app is not running"), "{text}");
    assert!(!text.contains("Started"), "{text}");
    let (text, err) = mcp.call_tool(3, "status_note", &json!({"text":"working"}));
    assert!(!err, "{text}");
    assert!(text.contains("not running"), "{text}");
    mcp.finish();

    // A launch would have happened before the first result; give a started app time to write
    // its first line all the same.
    std::thread::sleep(Duration::from_millis(1_500));
    assert!(
        fake.events().is_empty(),
        "the app was started without GLASSBOX_AUTOLAUNCH: {:?}",
        fake.events()
    );
}

// ------------------------------------------------------------------------------- test setup

/// A private temporary world for one test: endpoint, data dir, server copy and fake app.
struct TestEnv {
    tmp: tempfile::TempDir,
    socket: String,
}

impl TestEnv {
    fn new(tag: &str) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let socket = if cfg!(windows) {
            format!(
                "glassbox-mcp-autolaunch-{tag}-{}-{}",
                std::process::id(),
                glassbox_core::now_ms()
            )
        } else {
            tmp.path().join("gb.sock").to_string_lossy().into_owned()
        };
        Self { tmp, socket }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    /// Copies this test executable into its own folder to serve as the fake app.
    fn fake_app(&self) -> FakeApp {
        let app_dir = self.path("app");
        let dir = self.path("fake");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let exe = app_dir.join(format!("fake-glassbox-app{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(std::env::current_exe().unwrap(), &exe).expect("copy the fake app");
        FakeApp { exe, dir }
    }

    /// Copies `glassbox-mcp` into a folder of its own, so the sibling `glassbox-app` it would
    /// launch first can never be a real app built next to it in the target directory.
    fn server_exe(&self) -> PathBuf {
        let dir = self.path("server");
        std::fs::create_dir_all(&dir).unwrap();
        let name = format!("glassbox-mcp{}", std::env::consts::EXE_SUFFIX);
        let exe = dir.join(name);
        std::fs::copy(env!("CARGO_BIN_EXE_glassbox-mcp"), &exe).expect("copy glassbox-mcp");
        let sibling = dir.join(format!("glassbox-app{}", std::env::consts::EXE_SUFFIX));
        assert!(!sibling.exists());
        exe
    }
}

struct FakeApp {
    exe: PathBuf,
    dir: PathBuf,
}

impl FakeApp {
    fn events(&self) -> Vec<String> {
        read_lines(&self.dir.join(EVENTS))
    }

    fn wait_for_event(&self, event: &str) {
        let start = Instant::now();
        while !self.events().iter().any(|e| e == event) {
            assert!(
                start.elapsed() < TIMEOUT,
                "fake app never logged {event:?}: {:?}",
                self.events()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn wait_for_received(&self, pred: impl Fn(&str) -> bool) {
        let path = self.dir.join(RECEIVED);
        let start = Instant::now();
        while !read_lines(&path).iter().any(|l| pred(l)) {
            assert!(
                start.elapsed() < TIMEOUT,
                "the fake app did not receive the envelope; got {:?}, events {:?}",
                read_lines(&path),
                self.events()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Asks the fake app to exit and waits until it has.
    fn stop(&self) {
        std::fs::write(self.dir.join(STOP), b"").unwrap();
        self.wait_for_event("exit");
    }
}

impl Drop for FakeApp {
    fn drop(&mut self) {
        // Whatever happened, do not leave the fake app running (it also exits on its own after
        // FAKE_APP_LIFETIME).
        let _ = std::fs::write(self.dir.join(STOP), b"");
        let start = Instant::now();
        while self.events().iter().any(|e| e.starts_with("started"))
            && !self
                .events()
                .iter()
                .any(|e| e == "exit" || e.starts_with("bind-failed"))
            && start.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn read_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

// ------------------------------------------------------------------------------- MCP client

struct McpChild {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<Result<Value, String>>,
}

impl McpChild {
    /// Starts the server with a private endpoint and data dir and `GLASSBOX_APP` pointing at the
    /// fake app; `autolaunch` is the value of `GLASSBOX_AUTOLAUNCH` (`None`: unset).
    fn spawn(env: &TestEnv, fake: &FakeApp, autolaunch: Option<&str>) -> Self {
        let mut cmd = Command::new(env.server_exe());
        cmd.env("GLASSBOX_SOCKET", &env.socket)
            .env("GLASSBOX_DATA_DIR", env.path("data"))
            .env("GLASSBOX_APP", &fake.exe)
            .env(FAKE_APP_DIR, &fake.dir)
            .env(PLANTED_SECRET, "test-not-a-real-key")
            .current_dir(env.tmp.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        match autolaunch {
            Some(v) => cmd.env("GLASSBOX_AUTOLAUNCH", v),
            None => cmd.env_remove("GLASSBOX_AUTOLAUNCH"),
        };
        let mut child = cmd.spawn().expect("spawn glassbox-mcp");
        let stdout = child.stdout.take().expect("stdout");
        let stdin = child.stdin.take();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                // Everything on stdout must be a JSON-RPC message.
                let parsed = serde_json::from_str::<Value>(&line).map_err(|_| line.clone());
                if tx.send(parsed).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines: rx,
        }
    }

    fn request(&mut self, msg: &Value) -> Value {
        let stdin = self.stdin.as_mut().expect("stdin open");
        stdin.write_all(msg.to_string().as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
        let resp = match self.lines.recv_timeout(TIMEOUT) {
            Ok(Ok(v)) => v,
            Ok(Err(line)) => panic!("non-JSON line on stdout: {line}"),
            Err(e) => panic!("no response from glassbox-mcp: {e}"),
        };
        assert_eq!(resp["id"], msg["id"], "response id mismatch: {resp}");
        resp
    }

    fn initialize(&mut self) {
        let r = self.request(
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"autolaunch-test","version":"0.0.1"}}}),
        );
        assert_eq!(r["result"]["serverInfo"]["name"], "glassbox", "{r}");
    }

    fn call_tool(&mut self, id: u64, name: &str, args: &Value) -> (String, bool) {
        let r = self.request(&json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                                     "params":{"name":name,"arguments":args}}));
        let res = &r["result"];
        assert!(res.is_object(), "tools/call returned no result: {r}");
        (
            res["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            res["isError"].as_bool().unwrap_or(false),
        )
    }

    /// Closes stdin, asserts a clean, prompt exit, and that stdout reaches EOF.
    fn finish(mut self) {
        drop(self.stdin.take());
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "exit status {status}");
                assert!(start.elapsed() < Duration::from_secs(5), "slow exit");
                break;
            }
            if start.elapsed() > TIMEOUT {
                let _ = self.child.kill();
                panic!("glassbox-mcp did not exit after stdin EOF");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // The reader thread ends (dropping its sender) once every write end of the stdout pipe
        // is closed. A launched app that inherited one would keep it open while it runs.
        match self.lines.recv_timeout(TIMEOUT) {
            Err(mpsc::RecvTimeoutError::Disconnected) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!("glassbox-mcp's stdout stayed open after it exited")
            }
            Ok(extra) => panic!("unexpected output after the last response: {extra:?}"),
        }
    }
}

impl Drop for McpChild {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

// --------------------------------------------------------------------------------- fake app

/// The stand-in for `glassbox-app`: binds the endpoint named by `GLASSBOX_SOCKET` (inherited
/// from `glassbox-mcp`) with the real `IpcServer` and logs what happens to files in `dir`.
mod fake_app {
    use super::{EVENTS, FAKE_APP_LIFETIME, PLANTED_SECRET, RECEIVED, STOP};
    use glassbox_core::ipc::IpcServer;
    use glassbox_core::protocol::Envelope;
    use std::io::Write;
    use std::path::Path;
    use std::time::{Duration, Instant};

    fn append(path: &Path, line: &[u8]) {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            // One write per line, so concurrent writers never interleave within a line.
            let mut buf = line.to_vec();
            if buf.last() != Some(&b'\n') {
                buf.push(b'\n');
            }
            let _ = f.write_all(&buf);
        }
    }

    pub fn run(dir: &Path) {
        let events = dir.join(EVENTS);
        let cwd = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let secret = if std::env::var_os(PLANTED_SECRET).is_some() {
            "present"
        } else {
            "absent"
        };
        append(
            &events,
            format!(
                "started pid={} cwd={cwd} secret={secret}",
                std::process::id()
            )
            .as_bytes(),
        );
        let server = match IpcServer::bind() {
            Ok(s) => s,
            Err(e) => {
                append(&events, format!("bind-failed {e}").as_bytes());
                return;
            }
        };
        let (tx, rx) = crossbeam_channel::bounded::<Envelope>(256);
        if let Err(e) = server.spawn(tx, || {}) {
            append(&events, format!("bind-failed {e}").as_bytes());
            return;
        }
        append(&events, b"bound");
        let received = dir.join(RECEIVED);
        let start = Instant::now();
        while start.elapsed() < FAKE_APP_LIFETIME && !dir.join(STOP).exists() {
            if let Ok(env) = rx.recv_timeout(Duration::from_millis(25)) {
                append(&received, &env.encode_line());
            }
        }
        append(&events, b"exit");
    }
}
