//! Sends a handful of demo envelopes to a running GlassBox app (honours `GLASSBOX_SOCKET`).
//!
//! `cargo run -p glassbox-app --example send_demo`

use std::time::Duration;

use glassbox_core::ipc::send_blocking;
use glassbox_core::protocol::{ControlPayload, Envelope, McpToolPayload, Source};
use serde_json::json;

fn main() {
    let mut envs = vec![
        Envelope::new(
            Source::Hook,
            json!({"hook_event_name":"SessionStart","session_id":"demo-1","cwd":".","source":"startup"}),
        ),
        Envelope::new(
            Source::Hook,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"demo-1","prompt":"Build a tiny web page"}),
        ),
        Envelope::new(
            Source::Hook,
            json!({"hook_event_name":"PreToolUse","session_id":"demo-1","tool_name":"Write","tool_use_id":"tu1",
                   "tool_input":{"file_path":"index.html","content":"<html><body><h1>Hello</h1></body></html>\n"}}),
        ),
        Envelope::new(
            Source::Hook,
            json!({"hook_event_name":"PostToolUse","session_id":"demo-1","tool_name":"Write","tool_use_id":"tu1",
                   "tool_input":{"file_path":"index.html"},"tool_response":{"success":true}}),
        ),
        Envelope::new(
            Source::Hook,
            json!({"hook_event_name":"PreToolUse","session_id":"demo-1","tool_name":"Bash","tool_use_id":"tu2",
                   "tool_input":{"command":"echo hi","description":"Say hi"}}),
        ),
    ];
    if let Ok(payload) = serde_json::to_value(McpToolPayload {
        tool: "scene_apply".into(),
        arguments: json!({"ops":[{"op":"add","id":"box","shape":"cube","position":[0,0.5,0]}]}),
    }) {
        envs.push(Envelope::new(Source::Demo, payload));
    }
    envs.push(Envelope::new(
        Source::Hook,
        json!("garbage that is not an object"),
    ));
    envs.push(Envelope::control(&ControlPayload::Ping));
    envs.push(Envelope::control(&ControlPayload::Focus));
    match send_blocking(&envs, Duration::from_secs(2)) {
        Ok(()) => println!("sent {} envelopes", envs.len()),
        Err(e) => {
            eprintln!("send failed: {e}");
            std::process::exit(1);
        }
    }
}
