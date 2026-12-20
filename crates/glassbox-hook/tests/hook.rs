//! Integration tests: run the built `glassbox-hook` binary against an in-process GlassBox IPC
//! listener bound to a unique endpoint (never the real app's).

use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use glassbox_core::ipc::IpcServer;
use glassbox_core::paths::ENV_SOCKET;
use glassbox_core::protocol::{Envelope, Source};
use serde_json::{Value, json};

const HOOK: &str = env!("CARGO_BIN_EXE_glassbox-hook");

/// Envelopes received by the shared test listener.
struct Sink {
    got: Mutex<Vec<Envelope>>,
    cv: Condvar,
}

/// Starts (once) a listener on a unique endpoint and points `GLASSBOX_SOCKET` at it, so every
/// hook process spawned by these tests inherits it. Every test calls this first, before spawning
/// anything, so the environment is written before any test reads it.
fn sink() -> &'static Sink {
    static SINK: OnceLock<&'static Sink> = OnceLock::new();
    SINK.get_or_init(|| {
        test_env::set(ENV_SOCKET, &unique_endpoint("hooktest"));
        let server = IpcServer::bind().expect("bind test listener");
        let (tx, rx) = crossbeam_channel::bounded::<Envelope>(1024);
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

/// Waits until `n` envelopes from producer `pid` arrived (or `timeout` passed) and returns them.
fn wait_for(pid: u32, n: usize, timeout: Duration) -> Vec<Envelope> {
    let s = sink();
    let start = Instant::now();
    let mut got = s.got.lock().expect("sink lock");
    loop {
        let mine: Vec<Envelope> = got.iter().filter(|e| e.pid == pid).cloned().collect();
        let left = timeout.saturating_sub(start.elapsed());
        if mine.len() >= n || left.is_zero() {
            return mine;
        }
        got = s.cv.wait_timeout(got, left).expect("sink wait").0;
    }
}

/// Runs the hook with `stdin` piped in; returns the hook's pid and output.
fn run_hook(stdin: Vec<u8>, envs: &[(&str, &str)], args: &[&str]) -> (u32, Output, Duration) {
    let start = Instant::now();
    let mut cmd = Command::new(HOOK);
    cmd.args(args)
        .env("GLASSBOX_HOOK_TIMEOUT_MS", "2000")
        // Never start a real app from a test, whatever the test sends.
        .env("GLASSBOX_HOOK_NO_LAUNCH", "1")
        .env_remove("GLASSBOX_HOOK_DEBUG")
        // The test runner's own API endpoint must not tag the payloads.
        .env_remove("ANTHROPIC_BASE_URL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().expect("spawn hook");
    let pid = child.id();
    let mut child_stdin = child.stdin.take().expect("stdin");
    let writer = std::thread::spawn(move || {
        let _ = child_stdin.write_all(&stdin);
    });
    let out = child.wait_with_output().expect("wait hook");
    let _ = writer.join();
    (pid, out, start.elapsed())
}

fn sample_payload() -> Value {
    json!({
        "session_id": "sess-1",
        "transcript_path": "C:\\Users\\x\\t.jsonl",
        "cwd": "C:\\proj dir",
        "permission_mode": "default",
        "hook_event_name": "PreToolUse",
        "tool_name": "Write",
        "tool_input": {"file_path": "C:\\proj dir\\a.rs", "content": "x".repeat(1800)},
        "tool_use_id": "toolu_01"
    })
}

#[test]
fn forwards_payload_to_listener() {
    sink();
    let payload = sample_payload();
    let raw = serde_json::to_vec(&payload).expect("encode");
    assert!(raw.len() > 1900);
    let (pid, out, _) = run_hook(raw, &[], &[]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty(), "stdout must stay empty");
    assert!(
        out.stderr.is_empty(),
        "stderr must stay empty without debug"
    );
    let got = wait_for(pid, 1, Duration::from_secs(5));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].src, Source::Hook);
    assert_eq!(got[0].payload, payload);
}

#[test]
fn invalid_json_is_forwarded_as_string() {
    sink();
    let (pid, out, _) = run_hook(b"definitely {not json".to_vec(), &[], &[]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    let got = wait_for(pid, 1, Duration::from_secs(5));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].payload, json!("definitely {not json"));
}

#[test]
fn lone_surrogate_escape_is_repaired_not_stringified() {
    sink();
    // What Node's JSON.stringify writes for a string cut in the middle of an emoji.
    let raw = br#"{"session_id":"sur","hook_event_name":"PreToolUse","tool_name":"Write","tool_input":{"content":"x\ud800y"}}"#;
    let (pid, out, _) = run_hook(raw.to_vec(), &[], &[]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    let got = wait_for(pid, 1, Duration::from_secs(5));
    assert_eq!(got.len(), 1);
    assert_eq!(
        got[0].payload,
        json!({"session_id":"sur","hook_event_name":"PreToolUse","tool_name":"Write",
               "tool_input":{"content":"x\u{FFFD}y"}})
    );
}

#[test]
fn empty_stdin_forwards_nothing() {
    sink();
    let (pid, out, _) = run_hook(Vec::new(), &[], &[]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    assert!(wait_for(pid, 1, Duration::from_millis(500)).is_empty());
}

#[test]
fn no_listener_exits_zero_quickly() {
    sink();
    let raw = serde_json::to_vec(&sample_payload()).expect("encode");
    let missing = unique_endpoint("nobody");
    let (_, out, took) = run_hook(
        raw,
        &[(ENV_SOCKET, &missing), ("GLASSBOX_HOOK_TIMEOUT_MS", "150")],
        &[],
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
    // Generous: the first launch of a freshly linked binary can be slowed by antivirus scanning.
    assert!(took < Duration::from_secs(30), "took {took:?}");
}

#[test]
fn debug_flag_writes_one_stderr_line() {
    sink();
    let missing = unique_endpoint("nobody-debug");
    let (_, out, _) = run_hook(
        b"{}".to_vec(),
        &[(ENV_SOCKET, &missing), ("GLASSBOX_HOOK_DEBUG", "1")],
        &[],
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains("app not reachable"), "{err}");
}

#[test]
fn oversized_input_forwards_summary() {
    sink();
    let mut raw = br#"{"session_id":"big","hook_event_name":"PostToolUse","tool_name":"Write","tool_input":{"content":""#.to_vec();
    raw.resize(33 * 1024 * 1024, b'a');
    let (pid, out, _) = run_hook(raw, &[], &[]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    let got = wait_for(pid, 1, Duration::from_secs(10));
    assert_eq!(got.len(), 1);
    let p = &got[0].payload;
    assert_eq!(p["glassbox_truncated"], json!(true));
    assert_eq!(p["original_bytes"], json!(33 * 1024 * 1024));
    assert_eq!(p["session_id"], json!("big"));
    assert_eq!(p["hook_event_name"], json!("PostToolUse"));
    assert_eq!(p["tool_name"], json!("Write"));
    assert!(
        p["head"]
            .as_str()
            .is_some_and(|h| h.starts_with("{\"session_id\""))
    );
}

#[test]
fn check_flag_reports_reachability() {
    sink();
    let (_, yes, _) = run_hook(Vec::new(), &[], &["--check"]);
    assert_eq!(yes.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&yes.stdout).trim(),
        "GlassBox app reachable: yes"
    );
    let missing = unique_endpoint("nobody-check");
    let (_, no, _) = run_hook(Vec::new(), &[(ENV_SOCKET, &missing)], &["--check"]);
    assert_eq!(no.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&no.stdout).trim(),
        "GlassBox app reachable: no"
    );
}

#[test]
fn version_flag() {
    sink();
    let (_, out, _) = run_hook(Vec::new(), &[], &["--version"]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.starts_with("glassbox-hook "), "{text}");
}

#[test]
fn glassbox_on_is_forwarded_to_a_running_app() {
    sink();
    let payload = json!({
        "session_id": "chat-on",
        "transcript_path": "/t/chat-on.jsonl",
        "cwd": "/w",
        "hook_event_name": "UserPromptSubmit",
        "prompt": "/glassbox on"
    });
    let raw = serde_json::to_vec(&payload).expect("encode");
    let (pid, out, _) = run_hook(raw, &[], &[]);
    assert_eq!(out.status.code(), Some(0));
    // Claude Code gets what happened as context for the `glassbox` skill's answer.
    let reply: Value = serde_json::from_slice(&out.stdout).expect("context reply");
    assert_eq!(
        reply,
        json!({"hookSpecificOutput": {"hookEventName": "UserPromptSubmit",
                                      "additionalContext": "GlassBox: showing this chat"}})
    );
    let got = wait_for(pid, 1, Duration::from_secs(5));
    assert_eq!(got.len(), 1);
    // `/glassbox on` also says where the chat runs (for "Jump to chat").
    let mut got = got[0].payload.clone();
    let origin = got
        .as_object_mut()
        .and_then(|o| o.remove(glassbox_core::jump::ORIGIN_KEY));
    assert!(origin.is_some_and(|o| o.is_object()));
    assert_eq!(got, payload);
}

/// With no app and launching turned off, `/glassbox on` costs no more than any other event:
/// the hook neither starts anything nor waits for the app.
#[test]
fn glassbox_on_without_app_and_launch_off_returns_fast() {
    sink();
    let payload = json!({
        "session_id": "chat-off-app",
        "hook_event_name": "UserPromptSubmit",
        "prompt": "/glassbox on"
    });
    let raw = serde_json::to_vec(&payload).expect("encode");
    let nowhere = unique_endpoint("hook-no-app");
    let (_, out, took) = run_hook(
        raw,
        &[
            (ENV_SOCKET, nowhere.as_str()),
            ("GLASSBOX_HOOK_TIMEOUT_MS", "100"),
            ("GLASSBOX_HOOK_DEBUG", "1"),
        ],
        &[],
    );
    assert_eq!(out.status.code(), Some(0));
    // The skill relays the real reason, not a success.
    let reply: Value = serde_json::from_slice(&out.stdout).expect("context reply");
    let context = reply["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("context");
    assert!(context.contains("GLASSBOX_HOOK_NO_LAUNCH=1"), "{context}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("app not reachable"), "{err}");
    // The debug line proves the hook took the no-launch path, which neither starts the app nor
    // waits for it (the unit tests check that with a fake system). A wall-clock bound on a fresh
    // process is not asserted: it flakes under load (first-run virus scans, parallel tests).
    assert!(err.contains("GLASSBOX_HOOK_NO_LAUNCH"), "{err}");
    assert!(took < Duration::from_secs(30), "hung: {took:?}");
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

#[test]
fn glassbox_off_with_no_app_takes_the_chat_off_the_saved_list() {
    sink();
    let dir = std::env::temp_dir().join(unique_endpoint("hookdata"));
    std::fs::create_dir_all(&dir).expect("data dir");
    let file = dir.join("watched-chats.json");
    let mut list = glassbox_core::watch::WatchList::new();
    let now = glassbox_core::now_ms();
    list.watch("chat-off", now);
    list.watch("chat-kept", now);
    list.save(&file).expect("save list");
    let payload = json!({
        "session_id": "chat-off",
        "hook_event_name": "UserPromptSubmit",
        "prompt": "/glassbox off",
    });
    let raw = serde_json::to_vec(&payload).expect("encode");
    // No app listens on this endpoint.
    let endpoint = unique_endpoint("hook-noapp");
    let (_, out, _) = run_hook(
        raw,
        &[
            (ENV_SOCKET, endpoint.as_str()),
            ("GLASSBOX_DATA_DIR", dir.to_str().expect("utf-8 temp dir")),
            ("GLASSBOX_HOOK_TIMEOUT_MS", "200"),
        ],
        &[],
    );
    assert_eq!(out.status.code(), Some(0));
    let reply: Value = serde_json::from_slice(&out.stdout).expect("context reply");
    assert!(
        reply["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .is_some_and(|c| c.contains("stays off")),
        "{reply}"
    );
    let left = glassbox_core::watch::WatchList::load(&file, glassbox_core::now_ms());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!left.contains("chat-off"), "the chat turned off is gone");
    assert!(left.contains("chat-kept"));
}

#[test]
fn codex_events_are_stamped_and_its_command_is_blocked() {
    sink();
    // An ordinary Codex event: stamped with its agent, nothing on stdout.
    let payload = json!({
        "session_id": "codex-1",
        "transcript_path": "/c/rollout.jsonl",
        "cwd": "/w",
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": "ls"},
        "tool_use_id": "call_1"
    });
    let raw = serde_json::to_vec(&payload).expect("encode");
    let (pid, out, _) = run_hook(raw, &[], &["--client", "codex"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    let got = wait_for(pid, 1, Duration::from_secs(5));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].payload["glassbox_provider"], "codex");
    assert_eq!(got[0].payload["tool_use_id"], "call_1");

    // `$glassbox on` reaches the app and is blocked with a reason Codex shows.
    let payload = json!({
        "session_id": "codex-2",
        "cwd": "/w",
        "hook_event_name": "UserPromptSubmit",
        "prompt": "$glassbox on"
    });
    let raw = serde_json::to_vec(&payload).expect("encode");
    let (pid, out, _) = run_hook(raw, &[], &["--client=codex"]);
    assert_eq!(out.status.code(), Some(0));
    let reply: Value = serde_json::from_slice(&out.stdout).expect("block reply");
    assert_eq!(
        reply,
        json!({"decision": "block", "reason": "GlassBox: watching this chat"})
    );
    let got = wait_for(pid, 1, Duration::from_secs(5));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].payload["prompt"], "$glassbox on");

    // No app (and launching off): still blocked, never a model call, and fast.
    let payload = json!({
        "session_id": "codex-3",
        "hook_event_name": "UserPromptSubmit",
        "prompt": "$glassbox off"
    });
    let nowhere = unique_endpoint("hook-codex-no-app");
    let raw = serde_json::to_vec(&payload).expect("encode");
    let (_, out, took) = run_hook(
        raw,
        &[
            (ENV_SOCKET, nowhere.as_str()),
            ("GLASSBOX_HOOK_TIMEOUT_MS", "100"),
            (
                glassbox_core::paths::ENV_DATA_DIR,
                &std::env::temp_dir()
                    .join(nowhere.as_str())
                    .to_string_lossy(),
            ),
        ],
        &["--client", "codex"],
    );
    assert_eq!(out.status.code(), Some(0));
    let reply: Value = serde_json::from_slice(&out.stdout).expect("block reply");
    // Remembered as off in the (temporary) saved list, so it stays off at the next start.
    assert_eq!(
        reply["reason"],
        "GlassBox: stopped showing this chat (the app is not running; the chat stays off when it starts)"
    );
    assert!(took < Duration::from_secs(30), "hung: {took:?}");

    // Claude Code's hook (no `--client`) never writes stdout, even for a Codex-looking prompt.
    let raw = serde_json::to_vec(&json!({
        "session_id": "claude-1",
        "hook_event_name": "UserPromptSubmit",
        "prompt": "$glassbox on"
    }))
    .expect("encode");
    let (_, out, _) = run_hook(raw, &[], &[]);
    assert!(out.stdout.is_empty());
}

#[test]
fn claude_on_another_api_forwards_the_backend_not_the_url() {
    sink();
    let payload = json!({"session_id": "ds", "hook_event_name": "Stop"});
    let raw = serde_json::to_vec(&payload).expect("encode");
    let (pid, out, _) = run_hook(
        raw,
        &[(
            "ANTHROPIC_BASE_URL",
            "https://user:sk-not-a-real-key@api.deepseek.com/anthropic",
        )],
        &[],
    );
    assert_eq!(out.status.code(), Some(0));
    let got = wait_for(pid, 1, Duration::from_secs(5));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].payload["glassbox_backend"], "DeepSeek");
    let text = got[0].payload.to_string();
    assert!(!text.contains("sk-not-a-real-key"), "{text}");
    assert!(!text.contains("api.deepseek.com"), "{text}");
}

#[test]
fn dsh_payloads_are_tagged_and_forwarded() {
    sink();
    let payload = json!({"session_id": "dsh-1", "transcript_path": "", "cwd": "/w",
                         "hook_event_name": "PreToolUse", "tool_name": "bash",
                         "tool_input": {"command": "ls"}});
    let raw = serde_json::to_vec(&payload).expect("encode");
    let (pid, out, _) = run_hook(raw, &[], &["--client", "dsh"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
    let got = wait_for(pid, 1, Duration::from_secs(5));
    assert_eq!(got.len(), 1);
    let mut want = payload;
    want["glassbox_provider"] = json!("deepseek_harness");
    assert_eq!(got[0].payload, want);
}

/// dsh drops a prompt its hook blocks with exit code 2, so `/glassbox on` never reaches the
/// model; the reason goes to stderr.
#[test]
fn dsh_glassbox_on_turns_the_chat_on_and_blocks_the_prompt() {
    sink();
    let payload = json!({"session_id": "dsh-on", "transcript_path": "", "cwd": "/w",
                         "hook_event_name": "UserPromptSubmit", "prompt": "/glassbox on"});
    let raw = serde_json::to_vec(&payload).expect("encode");
    let (pid, out, _) = run_hook(raw, &[], &["--client", "dsh"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.starts_with("GlassBox: showing this chat"), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
    let got = wait_for(pid, 1, Duration::from_secs(5));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].payload["prompt"], "/glassbox on");
    assert_eq!(got[0].payload["glassbox_provider"], "deepseek_harness");

    // Without the app: still blocked, and the reason says so.
    let nowhere = unique_endpoint("dsh-no-app");
    let raw = serde_json::to_vec(&payload).expect("encode");
    let (_, out, _) = run_hook(raw, &[(ENV_SOCKET, nowhere.as_str())], &["--client", "dsh"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not running"));

    // An ordinary prompt goes through.
    let plain = json!({"session_id": "dsh-on", "hook_event_name": "UserPromptSubmit",
                       "prompt": "fix the glassbox tests"});
    let (_, out, _) = run_hook(
        serde_json::to_vec(&plain).expect("encode"),
        &[],
        &["--client", "dsh"],
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
}

/// dsh runs its hooks one at a time and waits for each, so with no app the hook must return in
/// milliseconds, not wait out its 2 s send deadline. Each timed run is paired with a run of
/// `--version`, which measures what merely starting the binary costs right now (a freshly linked
/// binary can be slowed by a virus scan, a loaded machine slows every start), and the hook may
/// take at most 1 s more than that. A hook that waited for the app takes 2 s more, so the
/// check is not fooled by a slow machine and cannot be passed by a hook that waits.
#[test]
fn dsh_hook_without_the_app_returns_in_milliseconds() {
    sink();
    let payload = json!({"session_id": "dsh-fast", "hook_event_name": "PreToolUse",
                         "tool_name": "read", "tool_input": {"path": "/w/a"}});
    let raw = serde_json::to_vec(&payload).expect("encode");
    let nowhere = unique_endpoint("dsh-fast");
    let envs = [
        (ENV_SOCKET, nowhere.as_str()),
        ("GLASSBOX_HOOK_TIMEOUT_MS", "2000"),
    ];
    let run = || {
        let (_, out, took) = run_hook(raw.clone(), &envs, &["--client", "dsh"]);
        assert_eq!(out.status.code(), Some(0));
        took
    };
    let start_only = || {
        let (_, out, took) = run_hook(Vec::new(), &envs, &["--version"]);
        assert_eq!(out.status.code(), Some(0));
        took
    };
    run();
    start_only();
    let extra = (0..3)
        .map(|_| {
            let base = start_only();
            run().saturating_sub(base)
        })
        .min()
        .expect("three runs");
    assert!(
        extra < Duration::from_millis(1000),
        "the hook waited for an app that is not there: {extra:?} over a bare start"
    );
}

#[test]
fn codewhale_hooks_are_built_from_its_variables() {
    sink();
    let (pid, out, _) = run_hook(
        Vec::new(),
        &[
            ("DEEPSEEK_SESSION_ID", "sess_cw000001"),
            ("DEEPSEEK_WORKSPACE", "/w"),
            ("DEEPSEEK_MODEL", "deepseek-chat"),
            ("DEEPSEEK_TOOL_NAME", "bash"),
            ("DEEPSEEK_TOOL_CALL_ID", "call-9"),
            ("DEEPSEEK_TOOL_ARGS", r#"{"command":"cargo test"}"#),
        ],
        &["--client", "codewhale", "--event", "tool_call_before"],
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    let got = wait_for(pid, 1, Duration::from_secs(5));
    assert_eq!(got.len(), 1);
    assert_eq!(
        got[0].payload,
        json!({"hook_event_name": "PreToolUse", "session_id": "sess_cw000001", "cwd": "/w",
               "model": "deepseek-chat", "glassbox_provider": "codewhale", "tool_name": "bash",
               "tool_use_id": "call-9", "tool_input": {"command": "cargo test"}})
    );

    // `/glassbox on` in message_submit: blocked with a structured reason on stdout.
    let doc = json!({"event": "message_submit", "text": "/glassbox on",
                     "session_id": "sess_cw000001", "workspace": "/w"});
    let (pid, out, _) = run_hook(
        serde_json::to_vec(&doc).expect("encode"),
        &[("DEEPSEEK_SESSION_ID", "sess_cw000001")],
        &["--client", "codewhale", "--event", "message_submit"],
    );
    assert_eq!(out.status.code(), Some(2));
    let reply: Value = serde_json::from_slice(&out.stdout).expect("a JSON reason");
    assert!(
        reply["reason"]
            .as_str()
            .is_some_and(|r| r.starts_with("GlassBox: showing this chat"))
    );
    let got = wait_for(pid, 1, Duration::from_secs(5));
    assert_eq!(got[0].payload["prompt"], "/glassbox on");

    // An event GlassBox shows nothing of sends nothing.
    let (pid, out, _) = run_hook(
        Vec::new(),
        &[("DEEPSEEK_SESSION_ID", "sess_cw000001")],
        &["--client", "codewhale", "--event", "mode_change"],
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(wait_for(pid, 1, Duration::from_millis(500)).is_empty());
}

#[test]
fn session_start_carries_the_origin_block_and_other_events_do_not() {
    sink();
    let start = json!({"hook_event_name": "SessionStart", "session_id": "origin-a", "cwd": "/w"});
    let (pid, out, _) = run_hook(
        serde_json::to_vec(&start).unwrap(),
        &[("TERM_PROGRAM", "vscode"), ("WT_SESSION", "")],
        &[],
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    let got = wait_for(pid, 1, Duration::from_secs(5));
    let origin = glassbox_core::jump::ChatOrigin::of_payload(&got[0].payload).expect("origin");
    assert_eq!(origin.env("TERM_PROGRAM"), Some("vscode"));
    assert_eq!(origin.env("WT_SESSION"), None, "empty markers are left out");
    // The test runner is the hook's parent: the chain starts there, and is bounded.
    assert!(!origin.procs.is_empty() && origin.procs.len() <= glassbox_core::jump::MAX_PROCS);
    assert_eq!(got[0].payload["session_id"], "origin-a");

    let tool =
        json!({"hook_event_name": "PreToolUse", "session_id": "origin-b", "tool_name": "Read"});
    let (pid, _, _) = run_hook(serde_json::to_vec(&tool).unwrap(), &[], &[]);
    let got = wait_for(pid, 1, Duration::from_secs(5));
    assert!(
        got[0]
            .payload
            .get(glassbox_core::jump::ORIGIN_KEY)
            .is_none()
    );
}
