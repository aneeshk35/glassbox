//! Normaliser tests against realistic payloads (built from the Claude Code hooks reference, the
//! MCP specification and the Claude Code monitoring docs), plus an end-to-end fold into the model.

use std::path::PathBuf;

use glassbox_core::event::{AttentionKind, Event, EventKind, Origin};
use glassbox_core::model::{Model, RunKind};
use glassbox_core::normalize::{MAX_INLINE_INPUT_BYTES, Normalizer};
use glassbox_core::protocol::{Envelope, Source, WIRE_VERSION};
use serde_json::{Value, json};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn fixture(name: &str) -> Value {
    let text = std::fs::read_to_string(fixture_path(name)).expect("fixture exists");
    serde_json::from_str(&text).expect("fixture is JSON")
}

fn hook_env(payload: Value) -> Envelope {
    Envelope {
        v: WIRE_VERSION,
        src: Source::Hook,
        ts_ms: 1_765_400_000_000,
        server: None,
        dir: None,
        pid: 1,
        payload,
    }
}

fn hook(n: &mut Normalizer, name: &str) -> Vec<Event> {
    n.normalize(&hook_env(fixture(name)))
}

fn kinds(events: &[Event]) -> Vec<&EventKind> {
    events.iter().map(|e| &e.kind).collect()
}

#[test]
fn claude_code_session_flow() {
    let mut n = Normalizer::new();

    let ev = hook(&mut n, "session_start.json");
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].session.as_str(), "abc123");
    assert_eq!(ev[0].origin, Origin::ClaudeCode);
    assert!(
        matches!(&ev[0].kind, EventKind::SessionStart { cwd: Some(c), label, .. }
        if c == "/Users/dev/my-project" && label == "Claude Code")
    );

    let ev = hook(&mut n, "user_prompt_submit.json");
    assert!(
        matches!(&ev[..], [e] if matches!(&e.kind, EventKind::UserPrompt { text } if text.starts_with("Write a function")))
    );

    let ev = hook(&mut n, "pre_tool_use_write.json");
    match kinds(&ev)[..] {
        [
            EventKind::ToolStart {
                id,
                tool,
                summary,
                input,
            },
            EventKind::FileWrite {
                path,
                content,
                language,
                preview_root: None,
            },
        ] => {
            assert_eq!(id, "toolu_01WRITE");
            assert_eq!(tool, "Write");
            assert_eq!(summary, "my-project/src/factorial.py");
            assert_eq!(input["file_path"], "/Users/dev/my-project/src/factorial.py");
            assert_eq!(path, "/Users/dev/my-project/src/factorial.py");
            assert!(content.starts_with("def factorial"));
            assert_eq!(language, "python");
        }
        ref other => panic!("unexpected {other:?}"),
    }

    let ev = hook(&mut n, "post_tool_use_write.json");
    assert!(
        matches!(kinds(&ev)[..], [EventKind::ToolEnd { id, ok: true, duration_ms: Some(12), output_preview, .. }]
        if id == "toolu_01WRITE" && output_preview.contains("create"))
    );

    let ev = hook(&mut n, "pre_tool_use_edit.json");
    match kinds(&ev)[..] {
        [
            EventKind::ToolStart { .. },
            EventKind::FileEdit {
                edits, language, ..
            },
        ] => {
            assert_eq!(edits.len(), 1);
            assert!(edits[0].new.contains("ValueError"));
            assert!(!edits[0].replace_all);
            assert_eq!(language, "python");
        }
        ref other => panic!("unexpected {other:?}"),
    }

    let ev = hook(&mut n, "pre_tool_use_multiedit.json");
    match kinds(&ev)[..] {
        [
            EventKind::ToolStart { summary, .. },
            EventKind::FileEdit {
                path,
                edits,
                language,
            },
        ] => {
            assert_eq!(summary, "project/src/index.ts");
            assert_eq!(path, "C:\\project\\src\\index.ts");
            assert_eq!(edits.len(), 2);
            assert!(edits[1].replace_all);
            assert_eq!(language, "typescript");
        }
        ref other => panic!("unexpected {other:?}"),
    }

    let ev = hook(&mut n, "pre_tool_use_bash.json");
    match kinds(&ev)[..] {
        [
            EventKind::ToolStart { summary, .. },
            EventKind::Command {
                id,
                command,
                description,
            },
        ] => {
            assert_eq!(summary, "npm test");
            assert_eq!(id, "toolu_01BASH");
            assert_eq!(command, "npm test");
            assert_eq!(description.as_deref(), Some("Run test suite"));
        }
        ref other => panic!("unexpected {other:?}"),
    }

    let ev = hook(&mut n, "post_tool_use_bash.json");
    match kinds(&ev)[..] {
        [
            EventKind::CommandOutput {
                id,
                stdout,
                stderr,
                exit_code,
                interrupted,
            },
            EventKind::ToolEnd {
                ok: true,
                output_preview,
                duration_ms: Some(4187),
                ..
            },
        ] => {
            assert_eq!(id, "toolu_01BASH");
            assert!(stdout.contains("Tests: 3 passed"));
            assert!(stderr.is_empty());
            assert_eq!(*exit_code, None);
            assert!(!interrupted);
            assert!(output_preview.contains("PASS"));
        }
        ref other => panic!("unexpected {other:?}"),
    }

    let ev = hook(&mut n, "post_tool_use_failure_bash.json");
    match kinds(&ev)[..] {
        [
            EventKind::CommandOutput {
                exit_code: Some(1),
                stderr,
                ..
            },
            EventKind::ToolEnd {
                ok: false,
                output_preview,
                ..
            },
        ] => {
            assert!(stderr.contains("Cannot find module"));
            assert!(output_preview.starts_with("Exit code 1"));
        }
        ref other => panic!("unexpected {other:?}"),
    }

    // Subagent: first sight emits SubagentStart once.
    let ev = hook(&mut n, "subagent_start.json");
    assert!(
        matches!(kinds(&ev)[..], [EventKind::SubagentStart { agent_id, agent_type: Some(t) }]
        if agent_id == "agent-def456" && t == "Explore")
    );
    let ev = hook(&mut n, "subagent_pre_tool_use_grep.json");
    assert!(
        matches!(kinds(&ev)[..], [EventKind::ToolStart { summary, .. }] if summary == "def factorial")
    );
    assert_eq!(ev[0].agent.as_deref(), Some("agent-def456"));
    let ev = hook(&mut n, "subagent_stop.json");
    assert!(
        matches!(kinds(&ev)[..], [EventKind::SubagentStop { agent_id }] if agent_id == "agent-def456")
    );

    let ev = hook(&mut n, "notification.json");
    assert!(
        matches!(kinds(&ev)[..], [EventKind::Attention { kind: AttentionKind::Permission, text }] if text.contains("permission"))
    );
    let ev = hook(&mut n, "notification_idle.json");
    assert!(
        matches!(kinds(&ev)[..], [EventKind::Attention { kind: AttentionKind::Idle, text }] if text.contains("waiting"))
    );
    let ev = hook(&mut n, "permission_request.json");
    assert!(
        matches!(kinds(&ev)[..], [EventKind::Attention { kind: AttentionKind::Permission, text }]
        if text.contains("Bash") && text.contains("rm -rf node_modules"))
    );

    // MessageDisplay batches, then Stop must not duplicate the text.
    let ev = hook(&mut n, "message_display_first.json");
    assert!(
        matches!(kinds(&ev)[..], [EventKind::AssistantText { final_: false, text, message_id: Some(_) }]
        if text == "Here is the plan:\n")
    );
    let ev = hook(&mut n, "message_display_final.json");
    assert!(matches!(
        kinds(&ev)[..],
        [EventKind::AssistantText { final_: true, .. }]
    ));
    assert!(matches!(
        kinds(&hook(&mut n, "stop.json"))[..],
        [EventKind::TurnEnd {
            stop_hook_active: false,
            interrupted: false,
        }]
    ));

    // Contract 4: GlassBox's own tools via the hook produce only ToolStart.
    let ev = hook(&mut n, "pre_tool_use_glassbox_scene.json");
    assert!(matches!(kinds(&ev)[..], [EventKind::ToolStart { summary, .. }] if summary == "1 op"));

    let ev = hook(&mut n, "session_end.json");
    assert!(
        matches!(kinds(&ev)[..], [EventKind::SessionEnd { reason: Some(r) }] if r == "prompt_input_exit")
    );
}

#[test]
fn stop_without_message_display_emits_final_text() {
    let mut n = Normalizer::new();
    let ev = hook(&mut n, "stop.json");
    assert!(
        matches!(kinds(&ev)[..], [EventKind::SessionStart { .. }, EventKind::AssistantText { final_: true, message_id: None, text }, EventKind::TurnEnd { .. }]
        if text.starts_with("I've completed"))
    );
}

#[test]
fn file_reader_shows_whole_file_after_edit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("factorial.py");
    std::fs::write(&file, "def factorial(n):\n    return 1\n").expect("write");
    let mut n = Normalizer::new().with_file_reader(Box::new(|p| std::fs::read_to_string(p).ok()));
    let path = file.to_string_lossy().to_string();
    let payload = json!({
        "session_id": "s", "cwd": "/", "hook_event_name": "PostToolUse", "tool_name": "Edit",
        "tool_input": {"file_path": path, "old_string": "1", "new_string": "2"},
        "tool_response": {"filePath": path, "structuredPatch": []},
        "tool_use_id": "toolu_x"
    });
    let ev = n.normalize(&hook_env(payload));
    assert!(
        matches!(kinds(&ev)[..], [EventKind::SessionStart { .. }, EventKind::FileWrite { content, .. }, EventKind::ToolEnd { .. }]
        if content.contains("return 1"))
    );
}

#[test]
fn large_inputs_are_truncated_in_tool_start_but_not_in_file_write() {
    let mut n = Normalizer::new();
    let mut payload = fixture("pre_tool_use_write.json");
    let big = "x = 1\n".repeat(50_000);
    payload["tool_input"]["content"] = Value::String(big.clone());
    let ev = n.normalize(&hook_env(payload));
    let input = match &ev[1].kind {
        EventKind::ToolStart { input, .. } => input,
        other => panic!("unexpected {other:?}"),
    };
    assert!(serde_json::to_string(input).expect("json").len() <= MAX_INLINE_INPUT_BYTES);
    assert!(matches!(&ev[2].kind, EventKind::FileWrite { content, .. } if *content == big));
}

#[test]
fn mcp_envelope_from_wire() {
    let line = std::fs::read(fixture_path("mcp_scene_apply.json")).expect("fixture");
    let env = Envelope::decode_line(&line).expect("envelope");
    let mut n = Normalizer::new();
    let ev = n.normalize(&env);
    assert!(
        ev.iter()
            .all(|e| e.session.as_str() == "mcp:4242" && e.origin == Origin::McpClient)
    );
    match kinds(&ev)[..] {
        [
            EventKind::SessionStart { label, .. },
            EventKind::ToolStart { tool, summary, .. },
            EventKind::Scene { ops },
            EventKind::ToolEnd { ok: true, .. },
        ] => {
            assert_eq!(label, "claude-ai");
            assert_eq!(tool, "mcp__glassbox__scene_apply");
            assert_eq!(summary, "2 ops");
            assert_eq!(ops.len(), 2);
        }
        ref other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn proxy_session_from_wire() {
    let text = std::fs::read_to_string(fixture_path("proxy_session.jsonl")).expect("fixture");
    let mut n = Normalizer::new();
    let mut all = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let env = Envelope::decode_line(line.as_bytes()).expect("envelope");
        all.extend(n.normalize(&env));
    }
    assert!(
        all.iter()
            .all(|e| e.session.as_str() == "proxy:blender" && e.origin == Origin::Proxy)
    );
    let k = kinds(&all);
    assert!(matches!(k[0], EventKind::SessionStart { label, .. } if label == "proxy: blender"));
    assert!(k.iter().any(
        |e| matches!(e, EventKind::McpMessage { method: Some(m), summary, .. }
        if m == "initialize" && summary.contains("BlenderMCP"))
    ));
    assert!(
        k.iter()
            .any(|e| matches!(e, EventKind::McpMessage { summary, .. } if summary == "2 tools"))
    );
    assert!(
        k.iter()
            .any(|e| matches!(e, EventKind::ToolStart { id, tool, .. }
        if id == "blender:2" && tool == "mcp__blender__execute_blender_code"))
    );
    assert!(k.iter().any(|e| matches!(e, EventKind::FileWrite { path, language, content, .. }
        if path == "blender/execute_blender_code.py" && language == "python" && content.contains("bpy"))));
    assert!(k.iter().any(
        |e| matches!(e, EventKind::ToolEnd { ok: true, duration_ms: Some(400), output_preview, .. }
        if output_preview == "Code executed successfully")
    ));
    assert!(
        k.iter().any(
            |e| matches!(e, EventKind::McpMessage { summary, .. } if summary == "non-JSON line")
        )
    );
    assert!(
        matches!(k.last(), Some(EventKind::SessionEnd { reason: Some(r) }) if r == "exit code 0")
    );
}

#[test]
fn otel_usage_from_fixture() {
    let mut n = Normalizer::new();
    let env = Envelope {
        v: WIRE_VERSION,
        src: Source::Otel,
        ts_ms: 5,
        server: None,
        dir: None,
        pid: 0,
        payload: fixture("otel_logs.json"),
    };
    let ev = n.normalize(&env);
    assert_eq!(ev.len(), 2);
    assert!(
        ev.iter()
            .all(|e| e.session.as_str() == "abc123" && e.origin == Origin::Telemetry)
    );
    assert_eq!(ev[0].ts_ms, 1_765_400_000_123);
    match (&ev[0].kind, &ev[1].kind) {
        (
            EventKind::Usage {
                model: Some(m0),
                input_tokens: 1200,
                output_tokens: 350,
                cache_read_tokens: 20480,
                cost_usd: c0,
            },
            EventKind::Usage {
                model: Some(m1),
                input_tokens: 10,
                output_tokens: 5,
                cost_usd: c1,
                ..
            },
        ) => {
            assert_eq!(m0, "claude-opus-5");
            assert_eq!(m1, "claude-haiku-5");
            assert!((c0 - 0.0421).abs() < 1e-9);
            assert!((c1 - 0.0015).abs() < 1e-9);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn end_to_end_into_model() {
    let mut n = Normalizer::new();
    let mut m = Model::default();
    for name in [
        "session_start.json",
        "user_prompt_submit.json",
        "pre_tool_use_write.json",
        "post_tool_use_write.json",
        "pre_tool_use_edit.json",
        "pre_tool_use_bash.json",
        "post_tool_use_bash.json",
        "message_display_first.json",
        "message_display_final.json",
        "stop.json",
    ] {
        for e in hook(&mut n, name) {
            m.push(e);
        }
    }
    let f = m.focus_file().expect("file");
    assert!(f.content_complete);
    assert!(f.content.contains("raise ValueError"));
    assert_eq!(f.writes, 1);
    assert_eq!(f.edits, 1);
    assert_eq!(f.changed_lines, Some((2, 3)));
    assert_eq!(m.terminal().len(), 1);
    assert!(m.terminal()[0].stdout.contains("PASS"));
    assert_eq!(m.transcript().len(), 2);
    assert_eq!(
        m.transcript()[1].text,
        "Here is the plan:\n1. Add input validation"
    );
    assert!(m.transcript()[1].complete);
    let s = m.active_session().expect("session");
    assert_eq!(s.tool_count, 3);
    assert_eq!(s.cwd.as_deref(), Some("/Users/dev/my-project"));
    assert!(m.tool("toolu_01WRITE").is_some_and(|t| t.ok == Some(true)));

    // The Stop closed the prompt's turn.
    let key = s.key.clone();
    let now = m.events().back().map_or(0, |e| e.ts_ms);
    assert_eq!(m.run_state(&key, now).kind, RunKind::Done);
    let turn = m.current_turn(&key).expect("turn");
    assert!(!turn.implicit && turn.end_ms.is_some());
    assert_eq!(turn.tools, 3);
    assert!(turn.prompt.starts_with("Write a function"));
    // A permission request then asks for the user.
    for e in hook(&mut n, "permission_request.json") {
        m.push(e);
    }
    let view = m.run_state(&key, now);
    assert_eq!(view.kind, RunKind::NeedsYou);
    assert!(view.text.contains("Bash"));
}

/// Every fixture with each top-level field removed or replaced by values of the wrong type must
/// normalise without panicking.
#[test]
fn mutated_fixtures_never_panic() {
    let names = [
        "session_start.json",
        "user_prompt_submit.json",
        "pre_tool_use_write.json",
        "post_tool_use_write.json",
        "pre_tool_use_edit.json",
        "pre_tool_use_multiedit.json",
        "pre_tool_use_bash.json",
        "post_tool_use_bash.json",
        "post_tool_use_failure_bash.json",
        "message_display_first.json",
        "message_display_final.json",
        "stop.json",
        "subagent_start.json",
        "subagent_stop.json",
        "notification.json",
        "notification_idle.json",
        "permission_request.json",
        "session_end.json",
        "pre_tool_use_glassbox_scene.json",
        "otel_logs.json",
    ];
    let replacements = [
        Value::Null,
        json!(0),
        json!(-1),
        json!(1.5e300),
        json!(true),
        json!(""),
        json!("é✓🙂\n\r"),
        json!([]),
        json!([1, "a", null]),
        json!({}),
        json!({"nested": {"deep": [{}]}}),
    ];
    let mut n = Normalizer::new().with_file_reader(Box::new(|_| None));
    for name in names {
        let base = fixture(name);
        let Some(obj) = base.as_object() else {
            continue;
        };
        for src in [
            Source::Hook,
            Source::Demo,
            Source::Mcp,
            Source::Proxy,
            Source::Otel,
        ] {
            for key in obj.keys() {
                let mut removed = base.clone();
                if let Some(o) = removed.as_object_mut() {
                    o.remove(key);
                }
                let _ = n.normalize(&Envelope {
                    src,
                    ..hook_env(removed)
                });
                for r in &replacements {
                    let mut replaced = base.clone();
                    replaced[key.as_str()] = r.clone();
                    let _ = n.normalize(&Envelope {
                        src,
                        ..hook_env(replaced)
                    });
                    // Nested mutation one level down.
                    if let Some(inner) = obj.get(key).and_then(Value::as_object) {
                        for inner_key in inner.keys() {
                            let mut nested = base.clone();
                            nested[key.as_str()][inner_key.as_str()] = r.clone();
                            let _ = n.normalize(&Envelope {
                                src,
                                ..hook_env(nested)
                            });
                        }
                    }
                }
            }
        }
    }
}
