//! Tests of [`super`], on synthetic rollouts shaped after Codex's own serde definitions.

use super::*;
use crate::event::EventKind;
use crate::model::Model;
use crate::normalize::Normalizer;
use serde_json::json;

const ID: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";
const CHILD: &str = "0199a213-81c0-7800-8aa1-ccccccccccc1";

fn line(sec: u32, kind: &str, payload: Value) -> String {
    json!({"timestamp": format!("2026-12-17T10:00:{sec:02}.000Z"), "type": kind, "payload": payload})
        .to_string()
}

fn meta(id: &str, provider: &str) -> String {
    line(
        0,
        "session_meta",
        json!({"id": id, "session_id": id, "timestamp": "2026-12-17T10:00:00Z", "cwd": "/w/app",
            "originator": "codex_cli_rs", "cli_version": "0.130.0", "source": "cli",
            "model_provider": provider,
            "base_instructions": {"text": "long instructions"}}),
    )
}

/// A legacy-mode rollout: raw response items plus the legacy `event_msg` forms.
fn legacy() -> Vec<String> {
    vec![
        meta(ID, "openai"),
        line(
            1,
            "turn_context",
            json!({"cwd": "/w/app", "model": "gpt-5.5", "approval_policy": "never"}),
        ),
        line(
            1,
            "event_msg",
            json!({"type": "task_started", "turn_id": "t1"}),
        ),
        // Injected context and the prompt, as response items: not prompts.
        line(
            1,
            "response_item",
            json!({"type": "message", "role": "user",
            "content": [{"type": "input_text", "text": "<environment_context>...</environment_context>"}]}),
        ),
        line(
            1,
            "event_msg",
            json!({"type": "user_message", "message": "fix the bug", "images": []}),
        ),
        line(
            2,
            "response_item",
            json!({"type": "reasoning", "summary": [],
            "encrypted_content": "gAAAAB-secret"}),
        ),
        line(
            2,
            "response_item",
            json!({"type": "function_call", "name": "exec_command",
            "call_id": "call_ls", "arguments": "{\"cmd\":\"ls -la\",\"workdir\":\"/w/app\"}"}),
        ),
        line(
            3,
            "response_item",
            json!({"type": "function_call_output", "call_id": "call_ls",
            "output": "Chunk ID: 1\nProcess exited with code 0\nOutput:\nsrc\n"}),
        ),
        line(
            3,
            "response_item",
            json!({"type": "function_call", "name": "exec_command",
            "call_id": "call_fail", "arguments": "{\"cmd\":[\"bash\",\"-lc\",\"cargo test\"]}"}),
        ),
        line(
            4,
            "response_item",
            json!({"type": "function_call_output", "call_id": "call_fail",
            "output": "Process exited with code 101\nOutput:\nfailed\n"}),
        ),
        line(
            4,
            "response_item",
            json!({"type": "custom_tool_call", "status": "completed",
            "call_id": "call_patch", "name": "apply_patch",
            "input": "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n fn a() {}\n-fn b() {}\n+fn c() {}\n*** Add File: src/new.rs\n+pub fn n() {}\n*** End Patch\n"}),
        ),
        line(
            5,
            "event_msg",
            json!({"type": "patch_apply_end", "call_id": "call_patch",
            "turn_id": "t1", "stdout": "Success.", "stderr": "", "success": true,
            "changes": {}, "status": "completed"}),
        ),
        line(
            5,
            "response_item",
            json!({"type": "custom_tool_call_output", "call_id": "call_patch",
            "output": "Success. Updated the following files:\nM src/lib.rs\n"}),
        ),
        line(
            6,
            "response_item",
            json!({"type": "web_search_call", "id": "ws_1", "status": "completed",
            "action": {"type": "search", "query": "rust zstd", "queries": ["rust zstd", "ruzstd docs"]}}),
        ),
        line(
            6,
            "event_msg",
            json!({"type": "web_search_end", "call_id": "ws_1", "query": "rust zstd",
            "action": {"type": "search", "query": "rust zstd"}}),
        ),
        line(
            7,
            "response_item",
            json!({"type": "web_search_call", "status": "completed",
            "action": {"type": "open_page", "url": "https://docs.rs/ruzstd"}}),
        ),
        line(
            7,
            "response_item",
            json!({"type": "web_search_call", "status": "completed",
            "action": {"type": "find_in_page", "url": "https://docs.rs/ruzstd", "pattern": "StreamingDecoder"}}),
        ),
        line(
            8,
            "event_msg",
            json!({"type": "mcp_tool_call_end", "call_id": "call_mcp",
            "invocation": {"server": "docs", "tool": "lookup", "arguments": {"q": "x"}},
            "duration": {"secs": 0, "nanos": 5}, "result": {"Ok": {"content": []}}}),
        ),
        line(
            8,
            "response_item",
            json!({"type": "message", "role": "assistant",
            "content": [{"type": "output_text", "text": "Fixed it."}]}),
        ),
        line(
            8,
            "event_msg",
            json!({"type": "agent_message", "message": "Fixed it."}),
        ),
        line(
            9,
            "event_msg",
            json!({"type": "token_count", "info": {
            "total_token_usage": {"input_tokens": 1000, "cached_input_tokens": 600, "output_tokens": 50,
                "reasoning_output_tokens": 20, "total_tokens": 1050},
            "last_token_usage": {"input_tokens": 1000, "cached_input_tokens": 600, "output_tokens": 50,
                "reasoning_output_tokens": 20, "total_tokens": 1050},
            "model_context_window": 200000}, "rate_limits": null}),
        ),
        line(
            9,
            "event_msg",
            json!({"type": "turn_complete", "turn_id": "t1",
            "last_agent_message": "Fixed it."}),
        ),
        line(10, "some_future_type", json!({"x": 1})),
        "not json at all".to_string(),
        String::new(),
    ]
}

/// A paginated-mode rollout: `item_completed` items instead of the legacy events.
fn paginated() -> Vec<String> {
    vec![
        meta(ID, "deepseek"),
        line(
            1,
            "turn_context",
            json!({"cwd": "/w/app", "model": "deepseek-v4"}),
        ),
        line(
            1,
            "event_msg",
            json!({"type": "turn_started", "turn_id": "t1"}),
        ),
        line(
            1,
            "event_msg",
            json!({"type": "item_completed", "thread_id": ID, "turn_id": "t1",
            "item": {"type": "UserMessage", "id": "u1",
                "content": [{"type": "text", "text": "list files", "text_elements": []}]}}),
        ),
        line(
            1,
            "event_msg",
            json!({"type": "item_completed", "thread_id": ID, "turn_id": "t1",
            "item": {"type": "UserMessage", "id": "u0",
                "content": [{"type": "text", "text": "$glassbox on", "text_elements": []}]}}),
        ),
        line(
            2,
            "event_msg",
            json!({"type": "item_completed", "thread_id": ID, "turn_id": "t1",
            "item": {"type": "CommandExecution", "id": "call_ls", "command": "ls", "cwd": "/w/app",
                "status": "completed", "aggregated_output": "a\nb\n", "exit_code": 0}}),
        ),
        line(
            3,
            "event_msg",
            json!({"type": "item_completed", "thread_id": ID, "turn_id": "t1",
            "item": {"type": "FileChange", "id": "call_fc", "status": "completed",
                "changes": {"src/main.rs": {"type": "update", "move_path": null,
                    "unified_diff": "@@ -1 +1 @@\n-old\n+new\n"}}}}),
        ),
        line(
            4,
            "event_msg",
            json!({"type": "item_completed", "thread_id": ID, "turn_id": "t1",
            "item": {"type": "McpToolCall", "id": "call_m", "server": "gh", "tool": "search",
                "status": "failed", "arguments": {"q": "x"}, "error": {"message": "boom"}}}),
        ),
        line(
            5,
            "event_msg",
            json!({"type": "item_completed", "thread_id": ID, "turn_id": "t1",
            "item": {"type": "WebSearch", "id": "ws_9", "query": "deepseek api",
                "action": {"type": "search", "query": "deepseek api"}}}),
        ),
        line(
            5,
            "event_msg",
            json!({"type": "item_completed", "thread_id": ID, "turn_id": "t1",
            "item": {"type": "Extension", "id": "ext_1", "kind": "web.search", "query": "other",
                "action": {"type": "open_page", "url": "https://api-docs.deepseek.com"}}}),
        ),
        line(
            5,
            "event_msg",
            json!({"type": "item_completed", "thread_id": ID, "turn_id": "t1",
            "item": {"type": "Extension", "id": "ext_2", "kind": "something.else"}}),
        ),
        line(
            6,
            "event_msg",
            json!({"type": "item_completed", "thread_id": ID, "turn_id": "t1",
            "item": {"type": "AgentMessage", "id": "a1",
                "content": [{"type": "Text", "text": "Two files."}]}}),
        ),
        line(
            7,
            "token_usage_record",
            json!({"model": "deepseek-v4",
            "usage": {"input_tokens": 300, "cached_input_tokens": 100, "output_tokens": 30, "total_tokens": 330},
            "thread_token_usage": {"input_tokens": 300, "cached_input_tokens": 100, "output_tokens": 30, "total_tokens": 330}}),
        ),
        line(
            7,
            "token_usage_record",
            json!({"model": "deepseek-v4",
            "thread_token_usage": {"input_tokens": 500, "cached_input_tokens": 100, "output_tokens": 40, "total_tokens": 540}}),
        ),
        line(
            8,
            "event_msg",
            json!({"type": "turn_complete", "turn_id": "t1"}),
        ),
    ]
}

fn convert(lines: &[String]) -> Vec<Envelope> {
    let mut logs = CodexLogs::new(None);
    let mut out = Vec::new();
    let path = Path::new("/c/rollout.jsonl");
    for l in lines {
        logs.convert_line(path, l.as_bytes(), &mut out);
    }
    out
}

fn names(envs: &[Envelope]) -> Vec<String> {
    envs.iter()
        .map(|e| {
            let p = &e.payload;
            let ev = p["hook_event_name"].as_str().unwrap_or("");
            match p["tool_name"].as_str() {
                Some(t) => format!("{ev}:{t}"),
                None => ev.to_string(),
            }
        })
        .collect()
}

#[test]
fn file_names_give_session_ids() {
    let id = "0199a213-81c0-7800-8aa1-bbab2a035a53";
    assert_eq!(
        session_id_of(&format!("rollout-2026-12-17T10-00-00-{id}.jsonl")),
        Some(id)
    );
    assert_eq!(
        session_id_of(&format!("rollout-2026-12-17T10-00-00-{id}.jsonl.zst")),
        Some(id)
    );
    assert_eq!(
        session_id_of(&format!("rollout-2026-12-17T10-00-00-{id}_{CHILD}.jsonl")),
        Some(id),
        "a reverted thread's file is its thread's"
    );
    for bad in [
        "rollout-2026-12-17T10-00-00-not-a-uuid.jsonl",
        "session_index.jsonl",
        &format!("rollout-2026-12-17T10-00-00-{id}.json"),
        &format!("rollout-garbage-{id}.jsonl"),
        "rollout-.jsonl",
    ] {
        assert_eq!(session_id_of(bad), None, "{bad}");
    }
}

#[test]
fn backends_from_the_model_provider() {
    assert_eq!(backend_of(None), None);
    assert_eq!(backend_of(Some("openai")), None);
    assert_eq!(backend_of(Some("OpenAI")), None);
    assert_eq!(backend_of(Some("deepseek")).as_deref(), Some("DeepSeek"));
    assert_eq!(backend_of(Some("ollama")).as_deref(), Some("Ollama"));
    assert_eq!(backend_of(Some("lm-studio")).as_deref(), Some("Lm-Studio"));
    assert_eq!(backend_of(Some("  ")), None);
    assert_eq!(backend_of(Some(&"x".repeat(200))), None);
}

#[test]
fn a_legacy_rollout_converts_to_hook_payloads() {
    let out = convert(&legacy());
    assert_eq!(
        names(&out),
        [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse:exec_command",
            "PostToolUse:exec_command",
            "PreToolUse:exec_command",
            "PostToolUseFailure:exec_command",
            "PreToolUse:apply_patch",
            "PostToolUse:apply_patch",
            "PreToolUse:web_search",
            "PostToolUse:web_search",
            "PreToolUse:web_search",
            "PostToolUse:web_search",
            "PreToolUse:open_page",
            "PostToolUse:open_page",
            "PreToolUse:find_in_page",
            "PostToolUse:find_in_page",
            "PreToolUse:mcp__docs__lookup",
            "PostToolUse:mcp__docs__lookup",
            "MessageDisplay",
            "GlassboxUsage",
            "Stop",
        ]
    );
    for e in &out {
        let p = &e.payload;
        assert_eq!(p["session_id"], ID);
        assert_eq!(p["glassbox_provider"], "codex");
        assert!(p.get("glassbox_backend").is_none(), "OpenAI is no backend");
        assert_eq!(p[LOG_KEY], true, "convert_line is the live form");
        assert_eq!(p["cwd"], "/w/app");
        assert!(e.ts_ms > 0);
        assert!(
            !p.to_string().contains("gAAAAB-secret"),
            "reasoning never shown"
        );
        assert!(!p.to_string().contains("environment_context"));
    }
    let p = |i: usize| &out[i].payload;
    assert_eq!(p(1)["prompt"], "fix the bug");
    assert_eq!(p(2)["tool_input"]["command"], "ls -la");
    assert_eq!(p(2)["tool_use_id"], "call_ls");
    assert_eq!(p(3)["tool_response"]["exit_code"], 0);
    assert_eq!(
        p(4)["tool_input"]["command"],
        "cargo test",
        "a shell wrapper is its script"
    );
    assert!(p(5)["error"].as_str().unwrap().starts_with("Exit code 101"));
    assert!(
        p(6)["tool_input"]
            .as_str()
            .unwrap()
            .starts_with("*** Begin Patch")
    );
    assert_eq!(p(6)["tool_use_id"], "call_patch");
    assert_eq!(p(8)["tool_input"]["query"], "rust zstd");
    assert_eq!(p(8)["tool_use_id"], "ws_1#0");
    assert_eq!(p(10)["tool_input"]["query"], "ruzstd docs");
    assert_eq!(p(12)["tool_input"]["url"], "https://docs.rs/ruzstd");
    assert_eq!(p(14)["tool_input"]["prompt"], "StreamingDecoder");
    assert_eq!(p(18)["delta"], "Fixed it.");
    assert_eq!(p(18)["final"], true);
    assert_eq!(p(19)["input_tokens"], 400);
    assert_eq!(p(19)["cache_read_tokens"], 600);
    assert_eq!(p(19)["output_tokens"], 50);
    assert_eq!(p(19)["model"], "gpt-5.5");
    assert!(p(19).get("cost_usd").is_none(), "Codex reports no cost");
    assert_eq!(p(20)["last_assistant_message"], "Fixed it.");
}

#[test]
fn a_paginated_rollout_converts_to_hook_payloads() {
    let out = convert(&paginated());
    assert_eq!(
        names(&out),
        [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse:exec_command",
            "PostToolUse:exec_command",
            "PreToolUse:apply_patch",
            "PostToolUse:apply_patch",
            "PreToolUse:mcp__gh__search",
            "PostToolUseFailure:mcp__gh__search",
            "PreToolUse:web_search",
            "PostToolUse:web_search",
            "PreToolUse:open_page",
            "PostToolUse:open_page",
            "MessageDisplay",
            "GlassboxUsage",
            "GlassboxUsage",
            "Stop",
        ]
    );
    for e in &out {
        assert_eq!(e.payload["glassbox_backend"], "DeepSeek");
    }
    let p = |i: usize| &out[i].payload;
    assert_eq!(
        p(1)["prompt"],
        "list files",
        "a $glassbox command is no prompt"
    );
    assert_eq!(p(3)["tool_response"]["stdout"], "a\nb\n");
    let patch = p(4)["tool_input"].as_str().unwrap();
    assert_eq!(
        crate::apply_patch::parse(patch),
        vec![crate::apply_patch::FileChange::Update {
            path: "src/main.rs".into(),
            move_to: None,
            hunks: vec![crate::apply_patch::Hunk {
                old: "old".into(),
                new: "new".into()
            }],
        }]
    );
    assert_eq!(p(7)["error"], "boom");
    assert_eq!(p(8)["tool_input"]["query"], "deepseek api");
    assert_eq!(p(10)["tool_input"]["url"], "https://api-docs.deepseek.com");
    assert_eq!(p(12)["delta"], "Two files.");
    // Usage is reported as it grows: 200 fresh + 100 cached, then 200 more fresh.
    assert_eq!(
        (
            p(13)["input_tokens"].as_u64(),
            p(13)["cache_read_tokens"].as_u64()
        ),
        (Some(200), Some(100))
    );
    assert_eq!(
        (
            p(14)["input_tokens"].as_u64(),
            p(14)["output_tokens"].as_u64()
        ),
        (Some(200), Some(10))
    );
    assert_eq!(p(14)["model"], "deepseek-v4");
    assert_eq!(p(15)["last_assistant_message"], "Two files.");
}

#[test]
fn raw_items_and_completed_items_of_one_call_show_once() {
    let mut lines = vec![meta(ID, "openai")];
    lines.push(line(
        1,
        "response_item",
        json!({"type": "function_call", "name": "exec_command",
        "call_id": "c1", "arguments": "{\"cmd\":\"ls\"}"}),
    ));
    lines.push(line(
        2,
        "response_item",
        json!({"type": "function_call_output", "call_id": "c1",
        "output": "Process exited with code 0\nOutput:\n"}),
    ));
    // Both forms of the same call, and of the same search.
    lines.push(line(
        2,
        "event_msg",
        json!({"type": "item_completed", "turn_id": "t",
        "item": {"type": "CommandExecution", "id": "c1", "command": "ls", "status": "completed",
            "aggregated_output": "", "exit_code": 0}}),
    ));
    lines.push(line(
        3,
        "response_item",
        json!({"type": "web_search_call", "id": "w1",
        "action": {"type": "search", "query": "q"}}),
    ));
    lines.push(line(
        3,
        "event_msg",
        json!({"type": "web_search_end", "call_id": "w1", "query": "q",
        "action": {"type": "search", "query": "q"}}),
    ));
    lines.push(line(3, "event_msg", json!({"type": "item_completed",
        "item": {"type": "WebSearch", "id": "w1", "query": "q", "action": {"type": "search", "query": "q"}}})));
    // A search without an id, repeated in its turn: once.
    for _ in 0..2 {
        lines.push(line(
            4,
            "response_item",
            json!({"type": "web_search_call",
            "action": {"type": "search", "query": "same"}}),
        ));
    }
    // A completed item whose raw call had another id: paired by its command.
    lines.push(line(
        5,
        "response_item",
        json!({"type": "function_call", "name": "exec_command",
        "call_id": "raw_2", "arguments": "{\"cmd\":\"pwd\"}"}),
    ));
    lines.push(line(6, "event_msg", json!({"type": "item_completed",
        "item": {"type": "CommandExecution", "id": "item_2", "command": "pwd", "status": "completed",
            "aggregated_output": "/w", "exit_code": 0}})));
    lines.push(line(
        6,
        "response_item",
        json!({"type": "function_call_output", "call_id": "raw_2",
        "output": "Process exited with code 0\nOutput:\n/w\n"}),
    ));
    let out = convert(&lines);
    assert_eq!(
        names(&out),
        [
            "SessionStart",
            "PreToolUse:exec_command",
            "PostToolUse:exec_command",
            "PreToolUse:web_search",
            "PostToolUse:web_search",
            "PreToolUse:web_search",
            "PostToolUse:web_search",
            "PreToolUse:exec_command",
            "PostToolUse:exec_command",
        ]
    );
    assert_eq!(out[8].payload["tool_use_id"], "raw_2");
}

/// The history and the live tail are read by converters of their own: a search without an id is
/// the same call for both, and never another search's.
#[test]
fn a_search_without_an_id_is_the_same_call_for_every_reader() {
    let search = |sec, q: &str| {
        line(
            sec,
            "response_item",
            json!({"type": "web_search_call", "status": "completed",
            "action": {"type": "search", "query": q}}),
        )
    };
    let ids = |lines: &[String]| -> Vec<String> {
        convert(lines)
            .iter()
            .filter(|e| e.payload["hook_event_name"] == "PreToolUse")
            .map(|e| e.payload["tool_use_id"].as_str().unwrap().to_string())
            .collect()
    };
    let m = meta("s1", "openai");
    let all = ids(&[m.clone(), search(1, "a"), search(2, "b")]);
    assert_eq!(all.len(), 2);
    assert_ne!(all[0], all[1]);
    assert_eq!(ids(&[m, search(2, "b")]), all[1..]);
}

#[test]
fn a_subagents_rollout_belongs_to_its_root_chat() {
    let lines = vec![
        line(
            0,
            "session_meta",
            json!({"id": CHILD, "session_id": ID, "parent_thread_id": ID,
            "timestamp": "t", "cwd": "/w", "originator": "o", "cli_version": "1",
            "source": {"subagent": {"thread_spawn": {"parent_thread_id": ID, "depth": 1}}},
            "agent_role": "explorer", "model_provider": "openai"}),
        ),
        line(
            1,
            "response_item",
            json!({"type": "function_call", "name": "exec_command",
            "call_id": "c", "arguments": "{\"cmd\":\"ls\"}"}),
        ),
        line(2, "event_msg", json!({"type": "turn_complete"})),
    ];
    let out = convert(&lines);
    assert_eq!(
        names(&out),
        ["SubagentStart", "PreToolUse:exec_command", "SubagentStop"]
    );
    for e in &out {
        assert_eq!(e.payload["session_id"], ID);
        assert_eq!(e.payload["agent_id"], CHILD);
        assert_eq!(e.payload["agent_type"], "explorer");
    }
}

#[test]
fn lines_before_the_chat_is_known_and_oversized_lines_are_skipped() {
    let mut logs = CodexLogs::new(None);
    let mut out = Vec::new();
    let path = Path::new("/c/r.jsonl");
    logs.convert_line(
        path,
        line(
            1,
            "event_msg",
            json!({"type": "user_message", "message": "x"}),
        )
        .as_bytes(),
        &mut out,
    );
    assert!(out.is_empty(), "no session_meta yet");
    logs.convert_line(path, meta(ID, "openai").as_bytes(), &mut out);
    let big = format!(
        "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"{}\"}}}}",
        "x".repeat(MAX_LINE_BYTES)
    );
    logs.convert_line(path, big.as_bytes(), &mut out);
    assert_eq!(names(&out), ["SessionStart"]);
    // `finish` forgets the log: a new meta line starts it over.
    logs.finish(path, &mut out);
    logs.convert_line(
        path,
        b"{\"type\":\"turn_context\",\"payload\":{}}\r\n",
        &mut out,
    );
    assert_eq!(out.len(), 1);
}

#[test]
fn converted_events_fill_the_model_without_cost() {
    let mut envs = convert(&legacy());
    // As history (no disk reads).
    for e in &mut envs {
        e.payload["glassbox_replay"] = json!(true);
    }
    let mut n = Normalizer::new();
    let mut kinds = Vec::new();
    let mut m = Model::default();
    for e in &envs {
        for ev in n.normalize(e) {
            kinds.push(ev.kind.clone());
            m.push(ev);
        }
    }
    // The patch became an edit and a write, with paths resolved against the chat's folder.
    assert!(kinds.iter().any(|k| matches!(k, EventKind::FileEdit { path, edits, .. }
        if path == "/w/app/src/lib.rs" && edits.len() == 1 && edits[0].new == "fn a() {}\nfn c() {}")));
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, EventKind::FileWrite { path, content, .. }
        if path == "/w/app/src/new.rs" && content == "pub fn n() {}\n"))
    );
    assert!(kinds.iter().any(
        |k| matches!(k, EventKind::Usage { input_tokens: 400, cache_read_tokens: 600,
        output_tokens: 50, cost_usd, .. } if *cost_usd == 0.0)
    ));
    let patch = m
        .tool_calls()
        .iter()
        .find(|t| t.tool == "apply_patch")
        .expect("patch call");
    assert!(
        patch.target_key.is_some(),
        "the patch's first file is its target"
    );
    assert!(patch.ok == Some(true));
    let searches = m
        .tool_calls()
        .iter()
        .filter(|t| t.tool == "web_search")
        .count();
    assert_eq!(searches, 2);
    assert!(
        m.tool_calls()
            .iter()
            .any(|t| t.tool == "exec_command" && t.ok == Some(false))
    );
}

fn write_rollout(dir: &Path, sub: &str, id: &str, lines: &[String]) -> PathBuf {
    let day = dir.join(sub).join("2026/12/17");
    std::fs::create_dir_all(&day).unwrap();
    let p = day.join(format!("rollout-2026-12-17T10-00-00-{id}.jsonl"));
    std::fs::write(&p, lines.join("\n") + "\n").unwrap();
    p
}

#[test]
fn backfill_reads_history_with_a_title() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_rollout(dir.path(), "sessions", ID, &legacy());
    let logs = CodexLogs::new(Some(dir.path().to_path_buf()));
    let bf = logs.backfill(&p, 1000).unwrap();
    assert_eq!(bf.session_id.as_deref(), Some(ID));
    assert_eq!(bf.cwd.as_deref(), Some("/w/app"));
    assert_eq!(bf.first_prompt.as_deref(), Some("fix the bug"));
    assert_eq!(bf.title, None);
    assert_eq!(bf.own_title().as_deref(), Some("fix the bug"));
    assert_eq!(bf.envelopes.len(), 21);
    assert!(
        bf.envelopes
            .iter()
            .all(|e| e.payload["glassbox_replay"] == true)
    );
    assert!(
        bf.envelopes
            .iter()
            .all(|e| e.payload.get(LOG_KEY).is_none())
    );
    assert_eq!(bf.stats.malformed, 1);

    // A name the user gave it wins: the last one for its id.
    let other = "0199a213-81c0-7800-8aa1-000000000000";
    let index = [
        json!({"id": ID, "thread_name": "first name", "updated_at": "t"}),
        json!({"id": other, "thread_name": "not this", "updated_at": "t"}),
        json!({"id": ID, "thread_name": "Bug hunt", "updated_at": "t"}),
    ]
    .map(|v| v.to_string())
    .join("\n");
    std::fs::write(dir.path().join("session_index.jsonl"), index + "\nbroken\n").unwrap();
    let bf = logs.backfill(&p, 1000).unwrap();
    assert_eq!(bf.title.as_deref(), Some("Bug hunt"));
    assert_eq!(
        session_title(dir.path(), other).as_deref(),
        Some("not this")
    );
    assert_eq!(session_title(dir.path(), "nope"), None);
    // A secret in a name is masked.
    let secret = "0199a213-81c0-7800-8aa1-000000000001";
    let index = json!({"id": secret, "thread_name": "use password: hunter2 here"}).to_string();
    std::fs::write(dir.path().join("session_index.jsonl"), index).unwrap();
    assert_eq!(
        session_title(dir.path(), secret).as_deref(),
        Some("use password: ••• here")
    );

    // Bounded: the newest events only.
    let bf = logs.backfill(&p, 5).unwrap();
    assert_eq!(bf.envelopes.len(), 5);
    assert_eq!(bf.dropped, 16);
    assert_eq!(bf.envelopes[4].payload["hook_event_name"], "Stop");

    assert!(
        logs.backfill(&dir.path().join("missing.jsonl"), 10)
            .is_err()
    );
}

#[test]
fn compressed_rollouts_are_read_streaming() {
    let dir = tempfile::tempdir().unwrap();
    let day = dir.path().join("sessions/2026/12/01");
    std::fs::create_dir_all(&day).unwrap();
    let p = day.join(format!("rollout-2026-12-01T10-00-00-{ID}.jsonl.zst"));
    let text = paginated().join("\n") + "\n";
    // Two frames, as a rewritten file may hold.
    let (a, b) = text.split_at(text.len() / 2);
    let mut z = ruzstd::encoding::compress_to_vec(
        a.as_bytes(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    z.extend(ruzstd::encoding::compress_to_vec(
        b.as_bytes(),
        ruzstd::encoding::CompressionLevel::Fastest,
    ));
    std::fs::write(&p, &z).unwrap();
    let logs = CodexLogs::new(Some(dir.path().to_path_buf()));
    let bf = logs.backfill(&p, 1000).unwrap();
    assert_eq!(bf.envelopes.len(), 16);
    assert_eq!(bf.first_prompt.as_deref(), Some("list files"));
    let mut plain = String::new();
    open_rollout(&p)
        .unwrap()
        .read_to_string(&mut plain)
        .unwrap();
    assert_eq!(plain, text);
    // A corrupt file fails softly.
    let bad = day.join(format!("rollout-2026-12-01T11-00-00-{CHILD}.jsonl.zst"));
    std::fs::write(&bad, b"not zstd").unwrap();
    assert!(
        logs.backfill(&bad, 10).is_err() || logs.backfill(&bad, 10).unwrap().envelopes.is_empty()
    );
}

#[test]
fn discover_lists_rollouts_by_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let a = write_rollout(dir.path(), "sessions", ID, &legacy());
    let b = write_rollout(dir.path(), "archived_sessions", CHILD, &paginated());
    std::fs::write(a.with_file_name("notes.txt"), "x").unwrap();
    let logs = CodexLogs::new(Some(dir.path().to_path_buf()));
    let found = logs.discover(10);
    assert_eq!(found.len(), 2);
    assert!(
        found
            .iter()
            .all(|l| l.provider == Provider::Codex && l.len > 0)
    );
    let ids: Vec<&str> = found.iter().map(|l| l.session_id.as_str()).collect();
    assert!(ids.contains(&ID) && ids.contains(&CHILD));
    assert_eq!(logs.discover(1).len(), 1);
    assert_eq!(logs.find(ID), Some(a));
    assert_eq!(logs.find(CHILD), Some(b));
    assert_eq!(logs.find("0199a213-81c0-7800-8aa1-000000000000"), None);
    assert!(CodexLogs::new(None).discover(10).is_empty());
    assert!(
        CodexLogs::new(Some(dir.path().join("none")))
            .discover(10)
            .is_empty()
    );
}

#[test]
fn capped_lines_are_read_whole_or_cut() {
    let mut r = io::Cursor::new(b"abc\ndefghij\nk".to_vec());
    let mut buf = Vec::new();
    assert_eq!(read_line_capped(&mut r, 100, &mut buf).unwrap(), Some(3));
    assert_eq!(buf, b"abc");
    assert_eq!(read_line_capped(&mut r, 3, &mut buf).unwrap(), Some(7));
    assert_eq!(buf, b"def");
    assert_eq!(read_line_capped(&mut r, 3, &mut buf).unwrap(), Some(1));
    assert_eq!(read_line_capped(&mut r, 3, &mut buf).unwrap(), None);
}

#[test]
fn a_rollouts_home_is_the_folder_of_its_sessions() {
    let p = Path::new("/h/.codex/sessions/2026/12/17/rollout.jsonl");
    assert_eq!(home_of(p), Some(PathBuf::from("/h/.codex")));
    let p = Path::new("/h/.codex/archived_sessions/rollout.jsonl.zst");
    assert_eq!(home_of(p), Some(PathBuf::from("/h/.codex")));
    assert_eq!(home_of(Path::new("/tmp/rollout.jsonl")), None);
}

/// A subagent's `session_meta` (spawned by `parent`, in the chat `root`).
fn child_meta(sec: u32, id: &str, root: &str, parent: &str) -> String {
    line(
        sec,
        "session_meta",
        json!({"id": id, "session_id": root, "parent_thread_id": parent,
            "timestamp": "t", "cwd": "/w/app", "originator": "o", "cli_version": "1",
            "source": {"subagent": {"thread_spawn": {"parent_thread_id": parent, "depth": 1,
                "agent_role": "explorer"}}},
            "agent_role": "explorer", "model_provider": "openai"}),
    )
}

/// Writes `lines` as the rollout of `id` in the day folder of [`write_rollout`], started at
/// `time` (`hh-mm-ss`).
fn write_named(dir: &Path, time: &str, id: &str, lines: &[String]) -> PathBuf {
    let day = dir.join("sessions/2026/12/17");
    std::fs::create_dir_all(&day).unwrap();
    let p = day.join(format!("rollout-2026-12-17T{time}-{id}.jsonl"));
    std::fs::write(&p, lines.join("\n") + "\n").unwrap();
    p
}

/// The parent chat of the subagent tests: a turn that spawns a subagent and waits for it.
fn parent_lines() -> Vec<String> {
    vec![
        meta(ID, "openai"),
        line(1, "event_msg", json!({"type": "task_started"})),
        line(
            1,
            "event_msg",
            json!({"type": "user_message", "message": "explore the repo"}),
        ),
        line(
            2,
            "response_item",
            json!({"type": "function_call", "name": "spawn_agent", "call_id": "spawn",
                "arguments": "{\"message\":\"list the crates\"}"}),
        ),
        line(
            6,
            "response_item",
            json!({"type": "function_call_output", "call_id": "spawn", "output": "done"}),
        ),
        line(
            8,
            "event_msg",
            json!({"type": "agent_message", "message": "The repo has four crates."}),
        ),
        line(9, "event_msg", json!({"type": "turn_complete"})),
    ]
}

/// The subagent's own turn: its task, a command, its answer.
fn child_lines(id: &str, root: &str) -> Vec<String> {
    vec![
        child_meta(3, id, root, root),
        line(3, "event_msg", json!({"type": "task_started"})),
        line(
            3,
            "event_msg",
            json!({"type": "user_message", "message": "list the crates"}),
        ),
        line(
            4,
            "response_item",
            json!({"type": "function_call", "name": "exec_command", "call_id": "ls",
                "arguments": "{\"cmd\":\"ls crates\"}"}),
        ),
        line(
            5,
            "response_item",
            json!({"type": "function_call_output", "call_id": "ls",
                "output": "Process exited with code 0\nOutput:\na b c d\n"}),
        ),
        line(
            5,
            "event_msg",
            json!({"type": "agent_message", "message": "Four crates."}),
        ),
        line(5, "event_msg", json!({"type": "turn_complete"})),
    ]
}

#[test]
fn uuid_v7_ids_give_their_time() {
    assert_eq!(uuid_v7_ms(ID), Some(0x0199_a213_81c0));
    assert_eq!(
        uuid_v7_ms("0199a213-81c0-4800-8aa1-bbab2a035a53"),
        None,
        "v4"
    );
    assert_eq!(uuid_v7_ms("not an id"), None);
}

#[test]
fn a_rollouts_header_says_whose_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_named(dir.path(), "10-00-00", ID, &parent_lines());
    let c = write_named(dir.path(), "10-00-03", CHILD, &child_lines(CHILD, ID));
    let h = read_header(&p).unwrap();
    assert_eq!(h.id, ID);
    assert!(!h.subagent);
    assert_eq!(h.root, None);
    assert_eq!(h.cwd.as_deref(), Some("/w/app"));
    let h = read_header(&c).unwrap();
    assert!(h.subagent);
    assert_eq!(h.root.as_deref(), Some(ID));
    assert_eq!(h.parent.as_deref(), Some(ID));
    // A first line not yet whole is no header.
    let half = write_named(dir.path(), "10-00-04", OTHER, &[]);
    std::fs::write(&half, &meta(OTHER, "openai")[..40]).unwrap();
    assert_eq!(read_header(&half), None);
}

const OTHER: &str = "0199a213-81c0-7800-8aa1-dddddddddddd";
const GRANDCHILD: &str = "0199a213-81c0-7800-8aa1-eeeeeeeeeeee";

#[test]
fn a_chats_history_merges_its_subagents_rollouts_by_time() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_named(dir.path(), "10-00-00", ID, &parent_lines());
    write_named(dir.path(), "10-00-03", CHILD, &child_lines(CHILD, ID));
    // Another chat, and a subagent of that chat: not this chat's.
    write_named(dir.path(), "10-00-01", OTHER, &legacy_of(OTHER));
    write_named(
        dir.path(),
        "10-00-05",
        GRANDCHILD,
        &child_lines(GRANDCHILD, OTHER),
    );
    let logs = CodexLogs::new(None);
    let bf = logs.backfill(&p, 1000).unwrap();
    assert_eq!(bf.stats.subagent_files, 1);
    assert_eq!(
        names(&bf.envelopes),
        [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse:spawn_agent",
            "SubagentStart",
            "PreToolUse:exec_command",
            "PostToolUse:exec_command",
            "SubagentStop",
            "PostToolUse:spawn_agent",
            "MessageDisplay",
            "Stop",
        ]
    );
    for e in &bf.envelopes {
        assert_eq!(e.payload["session_id"], ID, "{e:?}");
        assert_eq!(e.payload["glassbox_replay"], true);
    }
    let agents: Vec<&Envelope> = bf
        .envelopes
        .iter()
        .filter(|e| e.payload.get("agent_id").is_some())
        .collect();
    assert_eq!(agents.len(), 4);
    assert!(agents.iter().all(|e| e.payload["agent_id"] == CHILD));
    assert!(agents.iter().all(|e| e.payload["agent_type"] == "explorer"));
    // The subagent's task and text are not the chat's prompt and messages.
    assert_eq!(bf.first_prompt.as_deref(), Some("explore the repo"));
    assert_eq!(
        agents[3].payload["last_assistant_message"], "Four crates.",
        "its last message ends its turn"
    );

    // Normalised: the subagent's calls show as subagent activity of the chat.
    let mut n = Normalizer::new();
    let mut kinds = Vec::new();
    for e in &bf.envelopes {
        for ev in n.normalize(e) {
            if let EventKind::ToolStart { tool, .. } = &ev.kind {
                assert_eq!(ev.agent.is_some(), tool == "exec_command", "{tool}");
            }
            kinds.push(ev.kind);
        }
    }
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, EventKind::SubagentStart { agent_id, .. } if agent_id == CHILD))
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, EventKind::SubagentStop { agent_id } if agent_id == CHILD))
    );
    let prompts = kinds
        .iter()
        .filter(|k| matches!(k, EventKind::UserPrompt { .. }))
        .count();
    assert_eq!(prompts, 1, "only the chat's own prompt");
}

/// A legacy rollout of the chat `id`.
fn legacy_of(id: &str) -> Vec<String> {
    let mut lines = legacy();
    lines[0] = meta(id, "openai");
    lines
}

#[test]
fn subagent_rollouts_are_found_by_their_first_line_and_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_named(dir.path(), "10-00-00", ID, &parent_lines());
    let c = write_named(dir.path(), "10-00-03", CHILD, &child_lines(CHILD, ID));
    // A grandchild whose rollout names only its parent.
    let mut g = child_lines(GRANDCHILD, GRANDCHILD);
    g[0] = child_meta(4, GRANDCHILD, GRANDCHILD, CHILD);
    let gp = write_named(dir.path(), "10-00-04", GRANDCHILD, &g);
    // A v4-named file and a thread started before the chat are never looked at.
    let older = "0199a213-0000-7800-8aa1-bbab2a035a53";
    write_named(dir.path(), "09-00-00", older, &child_lines(older, ID));
    let mut checked = HashSet::new();
    let mut found = child_rollouts(&p, &mut checked, false);
    found.sort();
    let mut want = vec![c.clone(), gp];
    want.sort();
    assert_eq!(found, want);
    assert!(!checked.iter().any(|x| x.to_string_lossy().contains(older)));
    // Looked at once: a second look finds nothing new.
    assert!(child_rollouts(&p, &mut checked, false).is_empty());
    // The newest day folders alone.
    let mut fresh = HashSet::new();
    assert_eq!(child_rollouts(&p, &mut fresh, true).len(), 2);
    // A rollout outside a Codex home has no subagents.
    assert!(child_rollouts(Path::new("/tmp/x.jsonl"), &mut HashSet::new(), false).is_empty());

    // Many subagents: the most recently changed are merged.
    for i in 0..MAX_CHILD_ROLLOUTS + 4 {
        let id = format!("0199a213-81c0-7800-8aa1-{i:012x}");
        write_named(dir.path(), "10-00-06", &id, &child_lines(&id, ID));
    }
    let bf = CodexLogs::new(None).backfill(&p, 10_000).unwrap();
    assert_eq!(bf.stats.subagent_files, MAX_CHILD_ROLLOUTS as u64);
}

#[test]
fn lines_a_subagent_inherited_from_its_parent_are_skipped() {
    let mut lines = vec![line(
        0,
        "session_meta",
        json!({"id": CHILD, "session_id": ID, "parent_thread_id": ID, "timestamp": "t",
            "cwd": "/w", "originator": "o", "cli_version": "1",
            "source": {"subagent": {"thread_spawn": {"parent_thread_id": ID, "depth": 1}}},
            "subagent_history_start_ordinal": 2, "model_provider": "openai"}),
    )];
    for (ordinal, call) in [
        (0, "inherited_a"),
        (1, "inherited_b"),
        (2, "own"),
        (3, "own2"),
    ] {
        let mut v: Value = serde_json::from_str(&line(
            1,
            "response_item",
            json!({"type": "function_call", "name": "exec_command", "call_id": call,
                "arguments": "{\"cmd\":\"ls\"}"}),
        ))
        .unwrap();
        v["ordinal"] = json!(ordinal);
        lines.push(v.to_string());
    }
    let ids: Vec<String> = convert(&lines)
        .iter()
        .filter_map(|e| e.payload["tool_use_id"].as_str().map(str::to_string))
        .collect();
    assert_eq!(ids, ["own", "own2"]);
}

#[test]
fn recent_chats_come_from_metadata_headers_and_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let now = std::time::SystemTime::now();
    let at = |p: &Path, ago_s: u64| {
        let f = std::fs::File::options().write(true).open(p).unwrap();
        f.set_modified(now - std::time::Duration::from_secs(ago_s))
            .unwrap();
    };
    let a = write_named(dir.path(), "10-00-00", ID, &parent_lines());
    at(&a, 60);
    let mut b_lines = legacy_of(OTHER);
    b_lines[0] = meta(OTHER, "deepseek");
    let b = write_named(dir.path(), "11-00-00", OTHER, &b_lines);
    at(&b, 10);
    // A subagent's rollout is no chat of its own.
    let c = write_named(dir.path(), "10-00-03", CHILD, &child_lines(CHILD, ID));
    at(&c, 5);
    // Too old.
    let old = "0199a213-81c0-7800-8aa1-0000000000aa";
    let d = write_named(dir.path(), "09-00-00", old, &legacy_of(old));
    at(&d, 8 * 86_400);
    std::fs::write(
        dir.path().join("session_index.jsonl"),
        json!({"id": ID, "thread_name": "Repo tour", "updated_at": "t"}).to_string() + "\n",
    )
    .unwrap();
    let now_ms = crate::now_ms();
    let week = 7 * 86_400_000;
    let found = recent_chats(dir.path(), now_ms, 20, week);
    let ids: Vec<&str> = found.iter().map(|c| c.session_id.as_str()).collect();
    assert_eq!(
        ids,
        [OTHER, ID],
        "newest first, no subagent, nothing too old"
    );
    assert_eq!(found[0].backend.as_deref(), Some("DeepSeek"));
    assert_eq!(found[0].title, None);
    assert_eq!(found[0].cwd.as_deref(), Some("/w/app"));
    assert_eq!(found[0].path, b);
    assert_eq!(found[1].title.as_deref(), Some("Repo tour"));
    assert_eq!(recent_chats(dir.path(), now_ms, 1, week).len(), 1);
    assert!(recent_chats(&dir.path().join("none"), now_ms, 20, week).is_empty());

    // A chat archived in Codex is no recent chat, however recently it changed.
    let gone = "0199a213-81c0-7800-8aa1-0000000000bb";
    let day = dir.path().join("archived_sessions/2026/12/17");
    std::fs::create_dir_all(&day).unwrap();
    let e = day.join(format!("rollout-2026-12-17T12-00-00-{gone}.jsonl"));
    std::fs::write(&e, legacy_of(gone).join("\n") + "\n").unwrap();
    at(&e, 1);
    let ids: Vec<String> = recent_chats(dir.path(), now_ms, 20, week)
        .into_iter()
        .map(|c| c.session_id)
        .collect();
    assert_eq!(ids, [OTHER, ID]);
}

/// Busy multi-agent chats: their many subagents, changed more recently than any chat, neither
/// hide those chats nor use up the reads before the other chats.
#[test]
fn recent_chats_are_found_past_many_subagents() {
    let dir = tempfile::tempdir().unwrap();
    let now = std::time::SystemTime::now();
    let at = |p: &Path, ago_s: u64| {
        let f = std::fs::File::options().write(true).open(p).unwrap();
        f.set_modified(now - std::time::Duration::from_secs(ago_s))
            .unwrap();
    };
    let mut want: Vec<String> = Vec::new();
    for n in 0..3u64 {
        let chat = format!("0199a213-81c0-7800-8aa1-{n:012x}");
        let p = write_named(dir.path(), "10-00-00", &chat, &legacy_of(&chat));
        at(&p, 3600 + n);
        for k in 0..25u64 {
            let kid = format!("0199a213-81c0-7800-9{n:03x}-{k:012x}");
            let c = write_named(dir.path(), "10-00-03", &kid, &child_lines(&kid, &chat));
            at(&c, 10 + k * 3 + n);
        }
        want.push(chat);
    }
    for n in 0..2u64 {
        let chat = format!("0199a213-81c0-7800-8aa2-{n:012x}");
        let p = write_named(dir.path(), "09-00-00", &chat, &legacy_of(&chat));
        at(&p, 86_400 + n);
        want.push(chat);
    }
    let found = recent_chats(dir.path(), crate::now_ms(), 20, 7 * 86_400_000);
    let ids: Vec<String> = found.into_iter().map(|c| c.session_id).collect();
    assert_eq!(ids, want, "every chat, newest first");
}

#[test]
fn shell_exit_code_comes_only_from_codex_header() {
    let code = |text: &str| match shell_output(text) {
        Ok(v) => v.get("exit_code").and_then(Value::as_i64),
        Err(e) => e
            .strip_prefix("Exit code ")
            .and_then(|r| r.split('\n').next())
            .and_then(|n| n.parse().ok()),
    };
    // Finished exec_command: the header's code wins, even over a later output line.
    assert_eq!(
        code(
            "Chunk ID: 1\nWall time: 0.2 seconds\nProcess exited with code 0\nOriginal token count: 3\nOutput:\nExit code: 2\n"
        ),
        Some(0)
    );
    assert_eq!(
        code("Process exited with code 101\nOutput:\nfailed\n"),
        Some(101)
    );
    // The legacy shell header.
    assert_eq!(
        code("Exit code: 1\nWall time: 1 seconds\nOutput:\nnope\n"),
        Some(1)
    );
    // Still running: the command's own `Exit code:` lines are not the call's result.
    let running = "Chunk ID: 7\nWall time: 10.0 seconds\nProcess running with session ID 3\nOutput:\nExit code: 2\nProcess exited with code 9\n";
    assert_eq!(code(running), None);
    assert!(
        shell_output(running).is_ok(),
        "a running call has not failed"
    );
    // No `Output:` line: only the known leading header lines count.
    assert_eq!(code("plain text\nExit code: 2\n"), None);
    assert_eq!(code("Wall time: 1 seconds\nExit code: 3"), Some(3));
}

fn usage_line(input: u64, output: u64) -> String {
    line(
        9,
        "event_msg",
        json!({"type": "token_count", "info": {
            "total_token_usage": {"input_tokens": input, "cached_input_tokens": 0,
                "output_tokens": output}}}),
    )
}

/// The token total a tail starts from is the newest one before it, read backwards in pieces
/// whatever lies between (lines across pieces, lines longer than a piece), and a rollout too
/// long to look through says so instead of being read whole.
#[test]
fn last_usage_total_reads_backwards_and_gives_up_on_huge_rollouts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.jsonl");
    let big = |n: usize| {
        line(
            5,
            "response_item",
            json!({"type": "function_call_output", "call_id": "c", "output": "x".repeat(n)}),
        )
    };
    let write = |lines: &[String]| {
        let text = lines.join("\n") + "\n";
        std::fs::write(&path, &text).unwrap();
        text.len() as u64
    };
    // Nothing reported: zeros.
    let end = write(&[meta(ID, "openai"), big(10)]);
    assert_eq!(last_usage_total(&path, end), Some((0, 0, 0)));
    // The first line of the file counts.
    let end = write(&[usage_line(7, 1), big(10)]);
    assert_eq!(last_usage_total(&path, end), Some((7, 0, 1)));
    // The newest before `upto`, past outputs larger than a piece; one after `upto` is not read,
    // nor an incomplete last line.
    let piece = USAGE_SCAN_BYTES as usize;
    let lines = [
        meta(ID, "openai"),
        usage_line(10, 2),
        big(piece / 3),
        usage_line(20, 4),
        big(piece * 2 + 17),
        big(piece / 2),
        usage_line(30, 6),
    ];
    let end = write(&lines);
    let upto = end - lines[6].len() as u64 - 1;
    assert_eq!(last_usage_total(&path, upto), Some((20, 0, 4)));
    assert_eq!(last_usage_total(&path, end), Some((30, 0, 6)));
    assert_eq!(
        last_usage_total(&path, end - 3),
        Some((20, 0, 4)),
        "cut off"
    );
    // A usage line split across two pieces is still read whole.
    for pad in [0usize, 1, 100, 400] {
        let lines = [meta(ID, "openai"), usage_line(40, 8), big(piece - pad)];
        let end = write(&lines);
        assert_eq!(last_usage_total(&path, end), Some((40, 0, 8)), "pad {pad}");
    }
    // More than the scan cap without a usage line: unknown, not read whole.
    let mut lines = vec![meta(ID, "openai"), usage_line(50, 9)];
    let chunk = big(piece * 4);
    let n = usize::try_from(MAX_USAGE_SCAN_BYTES).unwrap() / chunk.len() + 2;
    lines.extend(std::iter::repeat_n(chunk, n));
    let end = write(&lines);
    assert_eq!(last_usage_total(&path, end), None);
}

/// A long rollout is backfilled from its end: the same newest events (token counts and model
/// included), folder, session and first prompt as read whole, its subagent's older lines left
/// out; read again, its head is not.
#[test]
fn a_long_rollout_is_backfilled_from_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let at = |i: u32, kind: &str, payload: Value| {
        let ts = format!(
            "2026-12-17T{:02}:{:02}:{:02}.000Z",
            10 + i / 3600,
            (i / 60) % 60,
            i % 60
        );
        json!({"timestamp": ts, "type": kind, "payload": payload}).to_string()
    };
    let call = |i: u32, id: &str| {
        [
            at(
                i,
                "response_item",
                json!({"type": "function_call", "name": "exec_command", "call_id": id,
                    "arguments": format!("{{\"cmd\":\"echo {i} {}\"}}", "z".repeat(200))}),
            ),
            at(
                i + 1,
                "response_item",
                json!({"type": "function_call_output", "call_id": id,
                    "output": "Process exited with code 0\nOutput:\nok\n"}),
            ),
        ]
    };
    let mut lines = vec![
        meta(ID, "deepseek"),
        at(
            1,
            "turn_context",
            json!({"cwd": "/w/app", "model": "gpt-5.5"}),
        ),
        at(
            1,
            "event_msg",
            json!({"type": "user_message", "message": "start the port"}),
        ),
    ];
    for i in 0..300u32 {
        let s = 10 + 3 * i;
        lines.extend(call(s, &format!("call_{i}")));
        lines.push(at(
            s + 2,
            "event_msg",
            json!({"type": "token_count", "info": {"total_token_usage": {
                "input_tokens": 100 * (i + 1), "cached_input_tokens": 0,
                "output_tokens": 10 * (i + 1)}}}),
        ));
    }
    let p = write_named(dir.path(), "10-00-00", ID, &lines);
    // A subagent that worked early and late.
    let mut child = vec![child_meta(3, CHILD, ID, ID)];
    child.extend(call(20, "sub_early"));
    child.extend(call(10 + 3 * 295, "sub_late"));
    write_named(dir.path(), "10-00-03", CHILD, &child);

    let len = std::fs::metadata(&p).unwrap().len();
    let window = 16 * 1024;
    assert!(len > 4 * window, "long enough to read from its end");
    let whole = backfill_rollout(&p, 30, u64::MAX / 8).unwrap();
    let tail = backfill_rollout(&p, 30, window).unwrap();
    assert_eq!(tail.envelopes.len(), 30);
    let shown = |b: &Backfill| {
        b.envelopes
            .iter()
            .filter(|e| e.payload["hook_event_name"] != "SubagentStart")
            .map(|e| (e.ts_ms, e.payload.clone()))
            .collect::<Vec<_>>()
    };
    let (got, want) = (shown(&tail), shown(&whole));
    assert!(got.len() >= 29);
    assert_eq!(got[..], want[want.len() - got.len()..]);
    assert!(
        got.iter()
            .any(|(_, p)| p["hook_event_name"] == USAGE_EVENT && p["model"] == "gpt-5.5"),
        "token counts as read whole, with the model"
    );
    assert!(
        got.iter().any(|(_, p)| p["tool_use_id"] == "sub_late"),
        "the subagent's late call"
    );
    assert_eq!(tail.first_prompt.as_deref(), Some("start the port"));
    assert_eq!(tail.first_prompt, whole.first_prompt);
    assert_eq!(tail.cwd, whole.cwd);
    assert_eq!(tail.session_id.as_deref(), Some(ID));
    assert!(tail.dropped >= 30 && tail.dropped < whole.dropped);
    assert!(
        tail.stats.lines < whole.stats.lines,
        "only the end was read"
    );
    // Who the chat is comes from its first line, never read again in the tail.
    assert!(
        tail.envelopes
            .iter()
            .filter(|e| e.payload.get("agent_id").is_none())
            .all(|e| e.payload[BACKEND_KEY] == "DeepSeek")
    );

    // Read from the middle, the subagent's early call is left out.
    let start = len - window;
    let (mid, _) = backfill_rollout_from(
        &p,
        &[p.with_file_name(format!("rollout-2026-12-17T10-00-03-{CHILD}.jsonl"))],
        usize::MAX,
        start,
    )
    .unwrap();
    assert!(
        !mid.envelopes
            .iter()
            .any(|e| e.payload["tool_use_id"] == "sub_early")
    );
    assert!(
        mid.envelopes
            .iter()
            .any(|e| e.payload["tool_use_id"] == "sub_late")
    );

    // Read again: the first prompt is the one remembered, not read from the head.
    let head = transcript::cached_head(&p, len).expect("remembered");
    assert_eq!(head.first_prompt.as_deref(), Some("start the port"));
    transcript::remember_head(
        &p,
        len,
        transcript::HeadInfo {
            first_prompt: Some("remembered".into()),
            ..head
        },
    );
    let again = backfill_rollout(&p, 30, window).unwrap();
    assert_eq!(again.first_prompt.as_deref(), Some("remembered"));
    assert_eq!(shown(&again), got);
}

/// A Blender screenshot is far larger than what a result is cut to, and reaches the app whole,
/// from an MCP call's end as from a raw output item; another server's does not.
#[test]
fn blender_screenshots_survive_the_cut() {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(300_000, 7);
    let mut b64 = String::from("iVBORw0KGgoH");
    b64.push_str(&"BwcH".repeat((png.len() - 9) / 3));
    let long = "x".repeat(200_000);
    for (server, shown) in [("blender", 1), ("browser", 0)] {
        let ended = line(
            2,
            "event_msg",
            json!({"type": "mcp_tool_call_end", "call_id": "c1",
                "invocation": {"server": server, "tool": "shot", "arguments": {}},
                "result": {"Ok": {"content": [{"type": "text", "text": long},
                    {"type": "image", "data": b64, "mimeType": "image/png"}]}}}),
        );
        let call = line(
            2,
            "response_item",
            json!({"type": "function_call", "call_id": "c1", "arguments": "{}",
                "name": format!("mcp__{server}__shot")}),
        );
        let output = line(
            3,
            "response_item",
            json!({"type": "function_call_output", "call_id": "c1", "output": [
                {"type": "input_text", "text": long},
                {"type": "input_image", "image_url": format!("data:image/png;base64,{b64}")}]}),
        );
        for lines in [vec![ended], vec![call, output]] {
            let mut all = vec![meta("s1", "openai")];
            all.extend(lines);
            let mut n = crate::normalize::Normalizer::new();
            let events: Vec<_> = convert(&all).iter().flat_map(|e| n.normalize(e)).collect();
            let shots = events
                .iter()
                .filter(|e| matches!(&e.kind, crate::event::EventKind::Picture { image, .. } if image.get().is_some()))
                .count();
            assert_eq!(shots, shown, "{server} {all:.300?}");
            let ends = events
                .iter()
                .filter_map(|e| match &e.kind {
                    crate::event::EventKind::ToolEnd { output_preview, .. } => Some(output_preview),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(ends.len(), 1);
            assert!(!ends[0].contains("BwcHBwcH"), "no picture as text");
        }
    }
}
