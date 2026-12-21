//! End-to-end test: spawns the built `glassbox-mcp` binary, drives it over stdio like an MCP
//! client would, and captures what it forwards with a real `IpcServer` on a unique endpoint.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use glassbox_core::ipc::IpcServer;
use glassbox_core::protocol::{Envelope, McpToolPayload, Source};
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(10);

/// Test-only environment mutation, isolated so the `unsafe` stays tiny and documented.
#[allow(unsafe_code)]
mod test_env {
    pub fn set(key: &str, value: &str) {
        // SAFETY: this test binary contains a single test, which sets the variable once before
        // it starts any thread of its own; nothing else in the process reads or writes it
        // concurrently.
        unsafe { std::env::set_var(key, value) };
    }
}

struct McpChild {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<Result<Value, String>>,
}

impl McpChild {
    fn spawn(socket: &str, data_dir: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_glassbox-mcp"))
            .env("GLASSBOX_SOCKET", socket)
            .env("GLASSBOX_DATA_DIR", data_dir)
            .env("GLASSBOX_AUTOLAUNCH", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn glassbox-mcp");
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

    fn send(&mut self, msg: &Value) {
        self.send_raw(&msg.to_string());
    }

    fn send_raw(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    fn recv(&self) -> Value {
        match self.lines.recv_timeout(TIMEOUT) {
            Ok(Ok(v)) => v,
            Ok(Err(line)) => panic!("non-JSON line on stdout: {line}"),
            Err(e) => panic!("no response from glassbox-mcp: {e}"),
        }
    }

    fn request(&mut self, msg: Value) -> Value {
        let id = msg["id"].clone();
        self.send(&msg);
        let resp = self.recv();
        assert_eq!(resp["id"], id, "response id mismatch: {resp}");
        assert_eq!(resp["jsonrpc"], "2.0");
        resp
    }

    fn call_tool(&mut self, id: u64, name: &str, args: Value) -> (String, bool) {
        let r = self.request(json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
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

    /// Closes stdin and asserts a clean, prompt exit.
    fn finish(mut self) {
        drop(self.stdin.take());
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "exit status {status}");
                // The exit flush is bounded to 300 ms; this only catches an exit that waits out a
                // multi-second timeout, with room for a loaded machine.
                assert!(start.elapsed() < Duration::from_secs(5), "slow exit");
                return;
            }
            if start.elapsed() > TIMEOUT {
                let _ = self.child.kill();
                panic!("glassbox-mcp did not exit after stdin EOF");
            }
            std::thread::sleep(Duration::from_millis(20));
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

fn next_payload(rx: &crossbeam_channel::Receiver<Envelope>) -> (Envelope, McpToolPayload) {
    let env = rx.recv_timeout(TIMEOUT).expect("forwarded envelope");
    assert_eq!(env.src, Source::Mcp);
    let payload: McpToolPayload = serde_json::from_value(env.payload.clone()).expect("payload");
    (env, payload)
}

#[test]
fn stdio_sessions_forward_to_the_app() {
    let tmp = tempfile::tempdir().unwrap();
    let unique = format!(
        "glassbox-mcp-it-{}-{}",
        std::process::id(),
        glassbox_core::now_ms()
    );
    let socket = if cfg!(windows) {
        unique
    } else {
        tmp.path().join("gb.sock").to_string_lossy().into_owned()
    };
    test_env::set("GLASSBOX_SOCKET", &socket);
    let data_dir = tmp.path().join("data");

    let server = IpcServer::bind().expect("bind test endpoint");
    let (tx, rx) = crossbeam_channel::bounded::<Envelope>(1024);
    let _accept = server.spawn(tx, || {}).expect("spawn ipc server");

    // ------------------------------------------------------------------ legacy session
    let mut mcp = McpChild::spawn(&socket, &data_dir);
    let r = mcp.request(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},
        "clientInfo":{"name":"test-client","version":"0.0.1"}}}),
    );
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(r["result"]["serverInfo"]["name"], "glassbox");
    assert_eq!(r["result"]["capabilities"]["tools"]["listChanged"], false);
    assert!(r["result"].get("resultType").is_none());

    // A notification gets no response: the next line must answer the next request.
    mcp.send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}));

    let r = mcp.request(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    let names: Vec<&str> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["scene_apply", "code_show", "preview_write", "status_note"]
    );

    let scene = json!({"ops":[
        {"op":"array","id":"city","shape":{"kind":"box","size":[1,1,1]},"count":[3,1,3],"spacing":[2,0,2]},
        {"op":"camera","fit_all":true}
    ]});
    let (text, err) = mcp.call_tool(3, "scene_apply", scene.clone());
    assert!(!err, "{text}");
    assert!(
        text.starts_with("Scene updated: 9 added, 0 updated, 0 removed (9 objects)."),
        "{text}"
    );
    assert!(text.contains("Shown live"), "{text}");
    let (env, p) = next_payload(&rx);
    assert_eq!(env.server.as_deref(), Some("test-client"));
    assert_eq!(p.tool, "scene_apply");
    assert_eq!(p.arguments, scene);

    let (text, err) = mcp.call_tool(4, "scene_apply", json!({"ops":[{"op":"explode"}]}));
    assert!(err, "{text}");
    assert!(
        text.contains("ops[0]") && text.contains("explode"),
        "{text}"
    );

    let (text, err) = mcp.call_tool(
        5,
        "code_show",
        json!({"path":"src/main.rs","content":"fn main() {\n}\n"}),
    );
    assert!(!err);
    assert_eq!(text, "Showing src/main.rs (2 lines) in GlassBox.");
    let (_, p) = next_payload(&rx);
    assert_eq!(p.tool, "code_show");
    assert_eq!(p.arguments["path"], "src/main.rs");

    let (text, err) = mcp.call_tool(
        6,
        "preview_write",
        json!({"project":"demo","files":[
            {"path":"index.html","content":"<!doctype html><h1>GlassBox</h1>"},
            {"path":"js/app.js","content":"console.log(1)"}]}),
    );
    assert!(!err, "{text}");
    assert!(text.contains("Wrote 2 files"), "{text}");
    let root = data_dir.join("preview").join("demo");
    assert_eq!(
        std::fs::read_to_string(root.join("index.html")).unwrap(),
        "<!doctype html><h1>GlassBox</h1>"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("js").join("app.js")).unwrap(),
        "console.log(1)"
    );
    let (_, p) = next_payload(&rx);
    assert_eq!(p.tool, "preview_write");
    assert_eq!(p.arguments["_open"], true);
    let forwarded_root = std::path::PathBuf::from(p.arguments["_root"].as_str().unwrap());
    assert!(forwarded_root.is_absolute());
    assert_eq!(
        std::fs::canonicalize(&forwarded_root).unwrap(),
        std::fs::canonicalize(&root).unwrap()
    );
    assert_eq!(p.arguments["files"].as_array().unwrap().len(), 2);

    let (text, err) = mcp.call_tool(
        7,
        "preview_write",
        json!({"project":"demo","files":[{"path":"../../escape.html","content":"x"}]}),
    );
    assert!(err, "{text}");
    assert!(!data_dir.join("escape.html").exists());
    assert!(!data_dir.join("preview").join("escape.html").exists());

    let (text, err) = mcp.call_tool(8, "status_note", json!({"text":"Laying out streets"}));
    assert_eq!((text.as_str(), err), ("ok", false));
    let (_, p) = next_payload(&rx);
    assert_eq!(p.tool, "status_note");

    let r = mcp.request(json!({"jsonrpc":"2.0","id":9,"method":"ping"}));
    assert_eq!(r["result"], json!({}));

    let r = mcp.request(json!({"jsonrpc":"2.0","id":10,"method":"no/such/method"}));
    assert_eq!(r["error"]["code"], -32601);

    let r = mcp.request(json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"nope","arguments":{}}}));
    assert_eq!(r["error"]["code"], -32602);

    mcp.send_raw("{this is not json");
    let r = mcp.recv();
    assert_eq!(r["error"]["code"], -32700);
    assert_eq!(r["id"], Value::Null);

    mcp.finish();
    // Nothing else was forwarded (the invalid calls were not).
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());

    // ------------------------------------------------------------------ 2026-07-28 session
    let mut mcp = McpChild::spawn(&socket, &data_dir);
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name":"modern-client","version":"1"},
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let r = mcp.request(json!({"jsonrpc":"2.0","id":"call-1","method":"tools/call","params":{
        "name":"scene_apply","arguments":{"ops":[{"op":"add","id":"a","shape":{"kind":"box","size":[1,2,1]}}]},
        "_meta": meta}}));
    assert_eq!(r["result"]["resultType"], "complete", "{r}");
    assert_eq!(
        r["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "glassbox"
    );
    assert_eq!(r["result"]["isError"], false);
    let (env, p) = next_payload(&rx);
    assert_eq!(env.server.as_deref(), Some("modern-client"));
    assert_eq!(p.tool, "scene_apply");

    let r = mcp.request(
        json!({"jsonrpc":"2.0","id":"d","method":"server/discover","params":{"_meta": meta}}),
    );
    assert_eq!(r["result"]["resultType"], "complete");
    assert!(
        r["result"]["supportedVersions"]
            .as_array()
            .unwrap()
            .contains(&json!("2026-07-28"))
    );
    assert!(r["result"]["capabilities"]["tools"].is_object());

    let r = mcp
        .request(json!({"jsonrpc":"2.0","id":"l","method":"tools/list","params":{"_meta": meta}}));
    assert_eq!(r["result"]["resultType"], "complete");
    assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 4);

    let r = mcp.request(json!({"jsonrpc":"2.0","id":"v","method":"tools/list",
        "params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2099-01-01"}}}));
    assert_eq!(r["error"]["code"], -32022);
    assert_eq!(r["error"]["data"]["requested"], "2099-01-01");

    // A batch: two requests and a notification produce a two-element array.
    mcp.send(&json!([
        {"jsonrpc":"2.0","id":"b1","method":"ping"},
        {"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"x"}},
        {"jsonrpc":"2.0","id":"b2","method":"tools/list"}
    ]));
    let r = mcp.recv();
    let arr = r.as_array().expect("batch response");
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["id"], "b1");
    assert_eq!(arr[1]["id"], "b2");

    mcp.finish();
}
