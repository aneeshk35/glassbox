//! DeepSeek's agents as GlassBox sources: DeepSeek Harness (`dsh`) sessions as chats
//! ([`HarnessSessions`]) and Codewhale's environment-variable hooks as hook-shaped payloads
//! ([`codewhale_payload`]).
//!
//! # DeepSeek Harness
//!
//! dsh runs Claude Code command hooks through its hook bridge, so `glassbox-hook --client dsh`
//! forwards Claude-shaped payloads tagged [`Provider::DeepSeekHarness`]. Two things differ from
//! Claude Code, and [`HarnessSessions`] (on the app's ingest thread) makes up for them:
//!
//! * **Subagents run as sessions of their own.** The bridge reports `SubagentStart` /
//!   `SubagentStop` with the child's session id (Claude Code reports the parent's, plus an
//!   `agent_id`), and the child's tool hooks carry the child's id, with no link to the parent.
//!   The child is mapped to the parent chat only when that is certain: the one open dsh chat in
//!   the child's folder, else the one open dsh chat at all. Its events are then the parent's,
//!   with `agent_id` = the child's id, so they show as a subagent of the chat; the child's own
//!   `Stop`, `SessionStart` and prompts are dropped (they would end or restart the parent's
//!   turn). With two candidates the child stays a chat of its own: guessing could show one
//!   chat's subagent under another, past the per-chat opt-in (a chat not turned on is tracked
//!   here too, and its child would be shown under the chat that is).
//! * **There is no `SessionEnd`.** A chat with no event for [`HARNESS_IDLE_CLOSE_MS`] is closed
//!   with a synthetic `SessionEnd` (reason `idle`). Nothing polls for it: the ingest thread waits
//!   for the earliest deadline ([`HarnessSessions::next_deadline`]) only while a dsh chat is
//!   open, and closes what is due whenever it wakes ([`HarnessSessions::expire`]).
//!
//! # Codewhale
//!
//! Codewhale (community-built, formerly "DeepSeek-TUI") passes a hook's context in `DEEPSEEK_*`
//! environment variables, plus a versioned JSON document on stdin for `message_submit` and
//! `tool_call_after`. [`codewhale_payload`] turns one hook run into the hook-shaped payload the
//! normaliser reads, tagged [`Provider::Codewhale`].

use std::collections::{HashMap, VecDeque};

use serde_json::{Map, Value, json};

use crate::protocol::{Envelope, Source};
use crate::provider::{PROVIDER_KEY, Provider};

/// A DeepSeek Harness chat with no event for this long is closed (dsh sends no `SessionEnd`).
pub const HARNESS_IDLE_CLOSE_MS: u64 = 10 * 60 * 1000;

/// Most open dsh chats tracked; beyond it the least recently active is forgotten (it is then
/// never closed for idleness, as before this tracker).
pub const MAX_HARNESS_SESSIONS: usize = 256;

/// Most child sessions remembered with their parent chat (the oldest go first).
pub const MAX_HARNESS_CHILDREN: usize = 1024;

/// Longest session id or folder kept, in bytes (longer ones are not tracked).
const MAX_ID_BYTES: usize = 4096;

/// What [`HarnessSessions::route`] decided for an envelope.
#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    /// Not a dsh payload to change: handle the envelope as it is.
    Keep,
    /// A child session's payload, rewritten as its parent chat's subagent event.
    Replace(Envelope),
    /// A child session's payload that has no place in its parent chat.
    Drop,
}

/// An open dsh chat.
#[derive(Debug, Clone)]
struct Open {
    /// Its last event, ms since the Unix epoch (the envelope's time).
    last_ms: u64,
    /// Its folder, when a payload said.
    cwd: Option<String>,
}

/// DeepSeek Harness's sessions as chats (see the module docs). Pure: time comes from the
/// envelopes and from the caller.
#[derive(Debug, Default)]
pub struct HarnessSessions {
    /// Open chats (parents only), by session id.
    open: HashMap<String, Open>,
    /// Child session id to parent chat id, oldest first.
    children: VecDeque<(String, String)>,
}

impl HarnessSessions {
    /// No dsh chat known yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Open dsh chats.
    pub fn open_count(&self) -> usize {
        self.open.len()
    }

    /// The parent chat of child session `session`, when it is one.
    pub fn parent_of(&self, session: &str) -> Option<&str> {
        self.children
            .iter()
            .rev()
            .find(|(c, _)| c == session)
            .map(|(_, p)| p.as_str())
    }

    /// Notes `env` and decides what becomes of it (see [`Route`]). Only live dsh hook payloads
    /// are looked at; anything else is [`Route::Keep`] after one field lookup.
    pub fn route(&mut self, env: &Envelope) -> Route {
        if env.src != Source::Hook || !is_harness(&env.payload) {
            return Route::Keep;
        }
        let Some(obj) = env.payload.as_object() else {
            return Route::Keep;
        };
        let text = |k: &str| {
            obj.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES)
        };
        let Some(session) = text("session_id") else {
            return Route::Keep;
        };
        let event = text("hook_event_name").unwrap_or("");
        let cwd = text("cwd");

        let parent = match self.parent_of(session) {
            Some(p) => Some(p.to_string()),
            None if event == "SubagentStart" => {
                // The bridge reports a subagent's start with the child's own id, so the session
                // is a child even if it was seen alone first (its own `SessionStart` may come
                // before this, both run detached).
                let parent = self.pick_parent(session, cwd);
                if let Some(p) = &parent {
                    self.open.remove(session);
                    self.children.push_back((session.to_string(), p.clone()));
                    while self.children.len() > MAX_HARNESS_CHILDREN {
                        self.children.pop_front();
                    }
                }
                parent
            }
            None => None,
        };
        let Some(parent) = parent else {
            // A chat of its own.
            if event == "SessionEnd" {
                self.open.remove(session);
            } else {
                self.touch(session, cwd, env.ts_ms);
            }
            return Route::Keep;
        };
        self.touch(&parent, None, env.ts_ms);
        if matches!(
            event,
            "Stop" | "SessionStart" | "UserPromptSubmit" | "SessionEnd"
        ) {
            return Route::Drop;
        }
        let mut payload = obj.clone();
        payload.insert("session_id".into(), Value::String(parent));
        if !payload
            .get("agent_id")
            .and_then(Value::as_str)
            .is_some_and(|a| !a.is_empty())
        {
            payload.insert("agent_id".into(), Value::String(session.to_string()));
        }
        let mut out = env.clone();
        out.payload = Value::Object(payload);
        Route::Replace(out)
    }

    /// When the next open chat goes idle, ms since the Unix epoch; `None` with none open.
    pub fn next_deadline(&self) -> Option<u64> {
        self.open
            .values()
            .map(|o| o.last_ms.saturating_add(HARNESS_IDLE_CLOSE_MS))
            .min()
    }

    /// Closes the chats idle for [`HARNESS_IDLE_CLOSE_MS`] at `now_ms`: one synthetic
    /// `SessionEnd` envelope each (reason `idle`), to handle like a live one.
    pub fn expire(&mut self, now_ms: u64) -> Vec<Envelope> {
        let due: Vec<String> = self
            .open
            .iter()
            .filter(|(_, o)| now_ms.saturating_sub(o.last_ms) >= HARNESS_IDLE_CLOSE_MS)
            .map(|(s, _)| s.clone())
            .collect();
        let mut out = Vec::with_capacity(due.len());
        for session in due {
            self.open.remove(&session);
            self.children.retain(|(_, p)| *p != session);
            let mut env = Envelope::new(
                Source::Hook,
                json!({
                    "hook_event_name": "SessionEnd",
                    "session_id": session,
                    "reason": "idle",
                    PROVIDER_KEY: Provider::DeepSeekHarness.wire(),
                }),
            );
            env.ts_ms = now_ms;
            out.push(env);
        }
        out
    }

    /// The parent chat of a new child session: the one open chat in the child's folder, else
    /// (none there) the one open chat. `None` when there are two or more: nothing tells which.
    fn pick_parent(&self, child: &str, cwd: Option<&str>) -> Option<String> {
        let only = |same_cwd: bool| {
            let mut found = self.open.iter().filter(|(s, o)| {
                s.as_str() != child && (!same_cwd || (cwd.is_some() && o.cwd.as_deref() == cwd))
            });
            match (found.next(), found.next()) {
                (Some((s, _)), None) => Ok(Some(s.clone())),
                (None, _) => Ok(None),
                _ => Err(()),
            }
        };
        match only(true) {
            Ok(Some(parent)) => Some(parent),
            Ok(None) => only(false).ok().flatten(),
            Err(()) => None,
        }
    }

    fn touch(&mut self, session: &str, cwd: Option<&str>, ts_ms: u64) {
        if let Some(o) = self.open.get_mut(session) {
            o.last_ms = o.last_ms.max(ts_ms);
            if cwd.is_some() {
                o.cwd = cwd.map(str::to_string);
            }
            return;
        }
        if self.open.len() >= MAX_HARNESS_SESSIONS
            && let Some(oldest) = self
                .open
                .iter()
                .min_by_key(|(_, o)| o.last_ms)
                .map(|(s, _)| s.clone())
        {
            self.open.remove(&oldest);
        }
        self.open.insert(
            session.to_string(),
            Open {
                last_ms: ts_ms,
                cwd: cwd.map(str::to_string),
            },
        );
    }
}

/// Whether a hook-shaped payload comes from DeepSeek Harness.
fn is_harness(payload: &Value) -> bool {
    payload.get(PROVIDER_KEY).and_then(Value::as_str) == Some(Provider::DeepSeekHarness.wire())
}

// -------------------------------------------------------------------------------------------------
// Codewhale
// -------------------------------------------------------------------------------------------------

/// Codewhale's hook events GlassBox listens to, in the order `glassbox install --codewhale`
/// registers them, with whether the hook runs in the foreground (only `message_submit`: its
/// exit code 2 drops a `/glassbox on|off` prompt before any model call).
pub const CODEWHALE_EVENTS: [(&str, bool); 8] = [
    ("session_start", false),
    ("session_end", false),
    ("message_submit", true),
    ("tool_call_before", false),
    ("tool_call_after", false),
    ("turn_end", false),
    ("on_error", false),
    ("waiting_for_user", false),
];

/// Whether Codewhale sends a JSON document on stdin for `event` (`message_submit` and
/// `tool_call_after`); other events' stdin is not read.
pub fn codewhale_reads_stdin(event: &str) -> bool {
    matches!(event, "message_submit" | "tool_call_after")
}

/// The hook-shaped payload of one Codewhale hook run: `event` is the `--event` name, `var` reads
/// a `DEEPSEEK_*` environment variable, `stdin` is the parsed stdin document (when the event has
/// one). `None` for an event GlassBox shows nothing of, or without a session id.
pub fn codewhale_payload(
    event: &str,
    var: &dyn Fn(&str) -> Option<String>,
    stdin: Option<&Value>,
) -> Option<Value> {
    let var = |k: &str| var(k).filter(|v| !v.trim().is_empty());
    let doc = |k: &str| {
        stdin
            .and_then(|d| d.get(k))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let session = var("DEEPSEEK_SESSION_ID").or_else(|| doc("session_id"))?;
    let mut p = Map::new();
    p.insert("session_id".into(), Value::String(session));
    p.insert(
        PROVIDER_KEY.into(),
        Value::String(Provider::Codewhale.wire().into()),
    );
    if let Some(cwd) = var("DEEPSEEK_WORKSPACE").or_else(|| doc("workspace")) {
        p.insert("cwd".into(), Value::String(cwd));
    }
    if let Some(model) = var("DEEPSEEK_MODEL").or_else(|| doc("model")) {
        p.insert("model".into(), Value::String(model));
    }
    let tool = || {
        var("DEEPSEEK_TOOL_NAME")
            .or_else(|| doc("tool_name"))
            .unwrap_or_else(|| "tool".into())
    };
    let call_id = var("DEEPSEEK_TOOL_CALL_ID").or_else(|| doc("tool_call_id"));
    let name = match event {
        "session_start" => "SessionStart",
        "session_end" => "SessionEnd",
        "turn_end" => "Stop",
        "message_submit" => {
            let prompt = doc("text").or_else(|| var("DEEPSEEK_MESSAGE"))?;
            p.insert("prompt".into(), Value::String(prompt));
            "UserPromptSubmit"
        }
        "tool_call_before" => {
            p.insert("tool_name".into(), Value::String(tool()));
            let args = var("DEEPSEEK_TOOL_ARGS").unwrap_or_default();
            // A preview capped at 10 kB may be cut mid-JSON: then it is shown as text.
            let input = serde_json::from_str::<Value>(&args).unwrap_or(Value::String(args));
            p.insert("tool_input".into(), input);
            if let Some(id) = call_id {
                p.insert("tool_use_id".into(), Value::String(id));
            }
            "PreToolUse"
        }
        "on_error" if call_id.is_some() => {
            // A tool's failure: `tool_call_after` for the same call already reported it (it
            // fires for every settled result, with DEEPSEEK_TOOL_SUCCESS=false), so this one
            // would count the error twice.
            return None;
        }
        "tool_call_after" | "on_error" => {
            let failed_tool = var("DEEPSEEK_TOOL_SUCCESS").is_some_and(|s| s.trim() == "false");
            if event == "on_error" {
                // Not a tool failure: a transport or capacity error, shown as a status line.
                p.insert(
                    "message".into(),
                    Value::String(var("DEEPSEEK_ERROR").unwrap_or_else(|| "error".into())),
                );
                p.insert(
                    "hook_event_name".into(),
                    Value::String("Notification".into()),
                );
                return Some(Value::Object(p));
            }
            p.insert("tool_name".into(), Value::String(tool()));
            if let Some(id) = call_id {
                p.insert("tool_use_id".into(), Value::String(id));
            }
            let result = var("DEEPSEEK_TOOL_RESULT").unwrap_or_default();
            if failed_tool {
                let error = var("DEEPSEEK_ERROR").unwrap_or(result);
                p.insert("error".into(), Value::String(error));
                "PostToolUseFailure"
            } else {
                p.insert("tool_response".into(), tool_response(stdin, result));
                "PostToolUse"
            }
        }
        "waiting_for_user" => {
            p.insert(
                "notification_type".into(),
                Value::String("idle_prompt".into()),
            );
            p.insert(
                "message".into(),
                Value::String("Codewhale is waiting for you".into()),
            );
            "Notification"
        }
        _ => return None,
    };
    p.insert("hook_event_name".into(), Value::String(name.into()));
    Some(Value::Object(p))
}

/// A tool's result: the shell run's receipt from the stdin document (stdout, stderr, exit code)
/// when there is one, else the result text.
fn tool_response(stdin: Option<&Value>, result: String) -> Value {
    let Some(r) = stdin
        .and_then(|d| d.get("execution_receipt"))
        .and_then(Value::as_object)
    else {
        return Value::String(result);
    };
    let text = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("");
    let mut out = json!({"stdout": text("stdout"), "stderr": text("stderr")});
    if let Some(code) = r.get("exit_code").and_then(Value::as_i64) {
        out["exit_code"] = json!(code);
    }
    let killed = matches!(text("completion"), "killed" | "timed_out");
    if killed {
        out["interrupted"] = json!(true);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dsh(ts_ms: u64, payload: Value) -> Envelope {
        let mut p = payload;
        p[PROVIDER_KEY] = json!("deepseek_harness");
        let mut env = Envelope::new(Source::Hook, p);
        env.ts_ms = ts_ms;
        env
    }

    #[test]
    fn other_payloads_are_kept_as_they_are() {
        let mut h = HarnessSessions::new();
        let claude = Envelope::new(
            Source::Hook,
            json!({"hook_event_name": "Stop", "session_id": "c"}),
        );
        assert_eq!(h.route(&claude), Route::Keep);
        let demo = Envelope::new(
            Source::Demo,
            json!({"hook_event_name": "Stop", "session_id": "c",
                   "glassbox_provider": "deepseek_harness"}),
        );
        assert_eq!(h.route(&demo), Route::Keep);
        assert_eq!(h.open_count(), 0);
        assert_eq!(h.next_deadline(), None);
    }

    #[test]
    fn child_sessions_become_subagents_of_their_parent_chat() {
        let mut h = HarnessSessions::new();
        // Two chats in different folders; "b" is the most recent.
        assert_eq!(
            h.route(&dsh(
                1,
                json!({"hook_event_name": "UserPromptSubmit", "session_id": "a",
                                   "cwd": "/a", "prompt": "hi"})
            )),
            Route::Keep
        );
        h.route(&dsh(
            2,
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "b", "cwd": "/b"}),
        ));
        // A child in "/a" belongs to "a", though "b" is more recent.
        let Route::Replace(start) = h.route(&dsh(
            3,
            json!({"hook_event_name": "SubagentStart", "session_id": "kid", "cwd": "/a",
                   "agent_type": "general-purpose"}),
        )) else {
            panic!("the child's start is the parent's");
        };
        assert_eq!(start.payload["session_id"], "a");
        assert_eq!(start.payload["agent_id"], "kid");
        assert_eq!(start.payload["agent_type"], "general-purpose");
        assert_eq!(h.parent_of("kid"), Some("a"));
        // Its tool calls too.
        let Route::Replace(tool) = h.route(&dsh(
            4,
            json!({"hook_event_name": "PreToolUse", "session_id": "kid", "cwd": "/a",
                   "tool_name": "read", "tool_input": {"path": "/a/x"}}),
        )) else {
            panic!("the child's tool call is the parent's");
        };
        assert_eq!(tool.payload["session_id"], "a");
        assert_eq!(tool.payload["agent_id"], "kid");
        // Its own turn end and prompts would end or restart the parent's turn.
        for event in ["Stop", "UserPromptSubmit", "SessionStart"] {
            assert_eq!(
                h.route(&dsh(
                    5,
                    json!({"hook_event_name": event, "session_id": "kid"})
                )),
                Route::Drop,
                "{event}"
            );
        }
        assert!(matches!(
            h.route(&dsh(
                6,
                json!({"hook_event_name": "SubagentStop", "session_id": "kid"})
            )),
            Route::Replace(_)
        ));
        // The child kept the parent awake; it is not a chat of its own.
        assert_eq!(h.open_count(), 2);
        assert_eq!(h.next_deadline(), Some(2 + HARNESS_IDLE_CLOSE_MS));
        // A child in another folder could be either chat's: it stays a chat of its own.
        assert_eq!(
            h.route(&dsh(
                7,
                json!({"hook_event_name": "SubagentStart", "session_id": "kid2", "cwd": "/z"})
            )),
            Route::Keep
        );
        assert_eq!(h.parent_of("kid2"), None);
    }

    #[test]
    fn a_child_is_never_guessed_into_another_chat() {
        // Two chats in one folder, "on" (turned on) the most recently active: a child there may
        // be "off"'s, which was never turned on, so it is nobody's subagent.
        let mut h = HarnessSessions::new();
        h.route(&dsh(
            1,
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "off", "cwd": "/w"}),
        ));
        h.route(&dsh(
            2,
            json!({"hook_event_name": "PostToolUse", "session_id": "on", "cwd": "/w"}),
        ));
        let start = json!({"hook_event_name": "SubagentStart", "session_id": "kid", "cwd": "/w"});
        assert_eq!(h.route(&dsh(3, start)), Route::Keep);
        assert_eq!(h.parent_of("kid"), None);
        let tool = json!({"hook_event_name": "PreToolUse", "session_id": "kid", "cwd": "/w",
                          "tool_name": "bash", "tool_input": {"command": "ls"}});
        assert_eq!(
            h.route(&dsh(4, tool)),
            Route::Keep,
            "its calls stay its own"
        );
        // Without a folder, likewise.
        assert_eq!(
            h.route(&dsh(
                5,
                json!({"hook_event_name": "SubagentStart", "session_id": "kid2"})
            )),
            Route::Keep
        );
        // The one chat in a folder is certain, however many are open elsewhere.
        h.route(&dsh(
            6,
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "solo", "cwd": "/s"}),
        ));
        assert!(matches!(
            h.route(&dsh(7, json!({"hook_event_name": "SubagentStart", "session_id": "kid3",
                                   "cwd": "/s"}))),
            Route::Replace(e) if e.payload["session_id"] == "solo"
        ));
    }

    #[test]
    fn harness_and_codewhale_chats_have_no_history_log() {
        // dsh passes an empty transcript_path and its own logs are a compressed preview format;
        // Codewhale passes none: neither chat is backfilled.
        for p in [Provider::DeepSeekHarness, Provider::Codewhale] {
            assert!(!p.has_history_log(), "{p:?}");
            assert!(crate::logs::adapter(p).is_none(), "{p:?}");
        }
        let env = dsh(
            1,
            json!({"hook_event_name": "SessionStart", "session_id": "s",
                                "transcript_path": ""}),
        );
        let info = crate::watch::chat_info(&env).expect("a chat");
        assert_eq!(info.transcript_path, None);
        assert_eq!(info.provider, Provider::DeepSeekHarness);
    }

    #[test]
    fn a_subagent_start_with_no_chat_open_is_a_chat_of_its_own() {
        let mut h = HarnessSessions::new();
        let env = dsh(
            1,
            json!({"hook_event_name": "SubagentStart", "session_id": "lone"}),
        );
        assert_eq!(h.route(&env), Route::Keep);
        assert_eq!(h.parent_of("lone"), None);
        assert_eq!(h.open_count(), 1);
    }

    #[test]
    fn a_child_seen_alone_before_its_subagent_start_still_joins_its_chat() {
        let mut h = HarnessSessions::new();
        h.route(&dsh(
            1,
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "p", "cwd": "/w"}),
        ));
        // The child's own SessionStart came first (both run detached in dsh).
        assert_eq!(
            h.route(&dsh(
                2,
                json!({"hook_event_name": "SessionStart", "session_id": "k", "cwd": "/w"})
            )),
            Route::Keep
        );
        assert_eq!(h.open_count(), 2);
        assert!(matches!(
            h.route(&dsh(3, json!({"hook_event_name": "SubagentStart", "session_id": "k",
                                   "cwd": "/w"}))),
            Route::Replace(e) if e.payload["session_id"] == "p"
        ));
        assert_eq!(h.open_count(), 1, "the child is no chat of its own");
        assert_eq!(h.parent_of("k"), Some("p"));
    }

    #[test]
    fn idle_chats_close_on_a_fake_clock() {
        let mut h = HarnessSessions::new();
        h.route(&dsh(
            1_000,
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "a"}),
        ));
        h.route(&dsh(
            5_000,
            json!({"hook_event_name": "PreToolUse", "session_id": "b"}),
        ));
        assert_eq!(h.next_deadline(), Some(1_000 + HARNESS_IDLE_CLOSE_MS));
        // Not yet.
        assert!(h.expire(1_000 + HARNESS_IDLE_CLOSE_MS - 1).is_empty());
        // "a" is due; "b" is not.
        let closed = h.expire(1_000 + HARNESS_IDLE_CLOSE_MS);
        assert_eq!(closed.len(), 1);
        let p = &closed[0].payload;
        assert_eq!(p["hook_event_name"], "SessionEnd");
        assert_eq!(p["session_id"], "a");
        assert_eq!(p["reason"], "idle");
        assert_eq!(p[PROVIDER_KEY], "deepseek_harness");
        assert_eq!(closed[0].src, Source::Hook);
        assert_eq!(closed[0].ts_ms, 1_000 + HARNESS_IDLE_CLOSE_MS);
        assert_eq!(h.next_deadline(), Some(5_000 + HARNESS_IDLE_CLOSE_MS));
        // Activity pushes the deadline back.
        h.route(&dsh(
            9_000,
            json!({"hook_event_name": "Stop", "session_id": "b"}),
        ));
        assert!(h.expire(5_000 + HARNESS_IDLE_CLOSE_MS).is_empty());
        assert_eq!(h.expire(9_000 + HARNESS_IDLE_CLOSE_MS).len(), 1);
        assert_eq!(h.next_deadline(), None, "nothing open: nothing to wake for");
        // A chat that came back after closing is open again.
        h.route(&dsh(
            99_000_000,
            json!({"hook_event_name": "UserPromptSubmit", "session_id": "a"}),
        ));
        assert_eq!(h.open_count(), 1);
    }

    #[test]
    fn tracking_is_bounded() {
        let mut h = HarnessSessions::new();
        for i in 0..(MAX_HARNESS_SESSIONS as u64 + 10) {
            h.route(&dsh(
                i,
                json!({"hook_event_name": "Stop", "session_id": format!("s{i}")}),
            ));
        }
        assert_eq!(h.open_count(), MAX_HARNESS_SESSIONS);
        // The oldest were forgotten.
        assert_eq!(h.next_deadline(), Some(10 + HARNESS_IDLE_CLOSE_MS));
    }

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn codewhale_hooks_become_hook_shaped_payloads() {
        let base = [
            ("DEEPSEEK_SESSION_ID", "sess_12345678"),
            ("DEEPSEEK_WORKSPACE", "/w"),
            ("DEEPSEEK_MODEL", "deepseek-chat"),
        ];
        let p = codewhale_payload("session_start", &vars(&base), None).expect("payload");
        assert_eq!(
            p,
            json!({"hook_event_name": "SessionStart", "session_id": "sess_12345678",
                   "cwd": "/w", "model": "deepseek-chat", "glassbox_provider": "codewhale"})
        );
        assert_eq!(
            codewhale_payload("turn_end", &vars(&base), None).unwrap()["hook_event_name"],
            "Stop"
        );
        assert_eq!(
            codewhale_payload("session_end", &vars(&base), None).unwrap()["hook_event_name"],
            "SessionEnd"
        );

        // A prompt comes from the stdin document (or the variable).
        let doc = json!({"event": "message_submit", "text": "/glassbox on",
                         "session_id": "sess_12345678", "workspace": "/w"});
        let p = codewhale_payload("message_submit", &vars(&base), Some(&doc)).unwrap();
        assert_eq!(p["hook_event_name"], "UserPromptSubmit");
        assert_eq!(p["prompt"], "/glassbox on");
        let mut with_msg = base.to_vec();
        with_msg.push(("DEEPSEEK_MESSAGE", "fix it"));
        let p = codewhale_payload("message_submit", &vars(&with_msg), None).unwrap();
        assert_eq!(p["prompt"], "fix it");

        // A tool call, with its arguments as JSON (or as text when cut short).
        let mut tool = base.to_vec();
        tool.extend([
            ("DEEPSEEK_TOOL_NAME", "bash"),
            ("DEEPSEEK_TOOL_CALL_ID", "call-1"),
            ("DEEPSEEK_TOOL_ARGS", r#"{"command":"ls"}"#),
        ]);
        let p = codewhale_payload("tool_call_before", &vars(&tool), None).unwrap();
        assert_eq!(p["hook_event_name"], "PreToolUse");
        assert_eq!(p["tool_name"], "bash");
        assert_eq!(p["tool_use_id"], "call-1");
        assert_eq!(p["tool_input"], json!({"command": "ls"}));
        tool[5] = ("DEEPSEEK_TOOL_ARGS", r#"{"command":"l"#);
        let p = codewhale_payload("tool_call_before", &vars(&tool), None).unwrap();
        assert_eq!(p["tool_input"], json!(r#"{"command":"l"#));

        // Its result: the shell receipt when there is one, else the result text.
        let mut after = tool.clone();
        after.extend([
            ("DEEPSEEK_TOOL_RESULT", "a\nb"),
            ("DEEPSEEK_TOOL_SUCCESS", "true"),
        ]);
        let p = codewhale_payload("tool_call_after", &vars(&after), None).unwrap();
        assert_eq!(p["hook_event_name"], "PostToolUse");
        assert_eq!(p["tool_response"], "a\nb");
        let receipt = json!({"schema_version": 1, "event": "tool_call_after",
            "execution_receipt": {"stdout": "out", "stderr": "err", "exit_code": 3,
                                  "completion": "failed"}});
        let p = codewhale_payload("tool_call_after", &vars(&after), Some(&receipt)).unwrap();
        assert_eq!(
            p["tool_response"],
            json!({"stdout": "out", "stderr": "err", "exit_code": 3})
        );
        let mut failed = tool.clone();
        failed.extend([
            ("DEEPSEEK_TOOL_RESULT", "no such file"),
            ("DEEPSEEK_TOOL_SUCCESS", "false"),
        ]);
        let p = codewhale_payload("tool_call_after", &vars(&failed), None).unwrap();
        assert_eq!(p["hook_event_name"], "PostToolUseFailure");
        assert_eq!(p["error"], "no such file");

        // Errors: a tool's was reported by `tool_call_after` (not twice), any other is a status
        // line.
        let mut tool_err = failed.clone();
        tool_err.push(("DEEPSEEK_ERROR", "no such file"));
        assert_eq!(codewhale_payload("on_error", &vars(&tool_err), None), None);
        let mut err = base.to_vec();
        err.push(("DEEPSEEK_ERROR", "rate limited"));
        let p = codewhale_payload("on_error", &vars(&err), None).unwrap();
        assert_eq!(p["hook_event_name"], "Notification");
        assert_eq!(p["message"], "rate limited");
        let p = codewhale_payload("waiting_for_user", &vars(&base), None).unwrap();
        assert_eq!(p["notification_type"], "idle_prompt");

        // Events GlassBox does not show, and runs without a session, give nothing.
        assert_eq!(codewhale_payload("mode_change", &vars(&base), None), None);
        assert_eq!(codewhale_payload("session_start", &vars(&[]), None), None);
        assert_eq!(
            codewhale_payload(
                "session_start",
                &vars(&[("DEEPSEEK_SESSION_ID", " ")]),
                None
            ),
            None
        );
        assert!(codewhale_reads_stdin("message_submit"));
        assert!(!codewhale_reads_stdin("session_start"));
    }

    #[test]
    fn codewhale_payloads_normalise_into_a_chat() {
        use crate::event::EventKind;
        let base = [
            ("DEEPSEEK_SESSION_ID", "sess_1"),
            ("DEEPSEEK_WORKSPACE", "/w"),
        ];
        let mut n = crate::normalize::Normalizer::new();
        let p = codewhale_payload("session_start", &vars(&base), None).unwrap();
        let ev = n.normalize(&Envelope::new(Source::Hook, p));
        assert!(matches!(
            &ev[0].kind,
            EventKind::SessionStart { label, provider: Some(Provider::Codewhale), .. }
                if label == "Codewhale"
        ));
    }

    #[test]
    fn codewhale_calls_without_a_call_id_pair_their_start_and_end() {
        let base = [
            ("DEEPSEEK_SESSION_ID", "sess_1"),
            ("DEEPSEEK_WORKSPACE", "/w"),
        ];
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut v: Vec<(&str, &str)> = base.to_vec();
            v.extend_from_slice(extra);
            v
        };
        let mut n = crate::normalize::Normalizer::new();
        let mut m = crate::model::Model::new(1000);
        let mut feed_into =
            |m: &mut crate::model::Model, event: &str, extra: &[(&'static str, &'static str)]| {
                let p = codewhale_payload(event, &vars(&with(extra)), None).unwrap();
                for ev in n.normalize(&Envelope::new(Source::Hook, p)) {
                    m.push(ev);
                }
            };
        macro_rules! feed {
            ($e:expr, $x:expr) => {
                feed_into(&mut m, $e, $x)
            };
        }
        let doc = [("DEEPSEEK_MESSAGE", "go")];
        feed!("message_submit", &doc);
        let shell = [
            ("DEEPSEEK_TOOL_NAME", "shell"),
            ("DEEPSEEK_TOOL_ARGS", "{\"cmd\":\"ls\"}"),
        ];
        let read = [
            ("DEEPSEEK_TOOL_NAME", "read_file"),
            ("DEEPSEEK_TOOL_ARGS", "{\"path\":\"/w/a\"}"),
        ];
        // Two shell calls and a read, none with DEEPSEEK_TOOL_CALL_ID, ends in start order.
        feed!("tool_call_before", &shell);
        feed!("tool_call_before", &read);
        feed!("tool_call_before", &shell);
        feed!(
            "tool_call_after",
            &[
                ("DEEPSEEK_TOOL_NAME", "shell"),
                ("DEEPSEEK_TOOL_RESULT", "a")
            ]
        );
        feed!(
            "tool_call_after",
            &[
                ("DEEPSEEK_TOOL_NAME", "read_file"),
                ("DEEPSEEK_TOOL_RESULT", "x")
            ]
        );
        feed!(
            "tool_call_after",
            &[
                ("DEEPSEEK_TOOL_NAME", "shell"),
                ("DEEPSEEK_TOOL_RESULT", "b")
            ]
        );
        let calls = m.tool_calls();
        assert_eq!(calls.len(), 3, "each call is shown once");
        assert!(calls.iter().all(|c| c.ok == Some(true)), "every call ended");
        let shells: Vec<&str> = calls
            .iter()
            .filter(|c| c.tool == "shell")
            .map(|c| c.output_preview.as_str())
            .collect();
        assert_eq!(shells, ["a", "b"]);
        let s = &m.sessions()[&crate::event::SessionKey::new("sess_1")];
        assert_eq!(s.open_tools, 0);

        // A call whose end never came does not take a later turn's end.
        feed!("tool_call_before", &shell);
        feed!("turn_end", &[]);
        feed!("message_submit", &doc);
        feed!("tool_call_before", &shell);
        feed!(
            "tool_call_after",
            &[
                ("DEEPSEEK_TOOL_NAME", "shell"),
                ("DEEPSEEK_TOOL_RESULT", "c")
            ]
        );
        let last = m.tool_calls().back().unwrap();
        assert_eq!((last.ok, last.output_preview.as_str()), (Some(true), "c"));
        assert_eq!(m.tool_calls().len(), 5);
    }
}
