//! The four GlassBox tools: validation, side effects (shadow scene, preview files), forwarding to
//! the app and the text returned to the model.
//!
//! Invalid arguments never become JSON-RPC errors: they come back as a normal tool result with
//! `isError: true` and a precise message, so the model can correct itself. App problems (not
//! running, lost envelopes) are reported in the result text and never break the session.

use glassbox_core::mcp_tools::{
    CodeShowArgs, MAX_SCENE_OPS, PreviewWriteArgs, SceneApplyArgs, StatusNoteArgs, TOOL_CODE_SHOW,
    TOOL_PREVIEW_WRITE, TOOL_SCENE_APPLY, TOOL_STATUS_NOTE, clip,
};
use glassbox_core::paths::sanitize_component;
use glassbox_core::protocol::{Envelope, MAX_FRAME_BYTES, McpToolPayload, Source};
use glassbox_core::scene::{ApplySummary, SceneOp};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::link::{AppLink, LinkStatus, Sent};
use crate::preview::{self, PlannedFile};
use crate::rpc::RpcError;
use crate::server::Server;
use crate::snapshot::{Resync, snapshot_chunks};

/// Longest status note forwarded, in characters (matches the tool schema's `maxLength`).
const MAX_NOTE_CHARS: usize = 200;
/// Most scene errors listed in a result.
const MAX_LISTED_ERRORS: usize = 12;
/// Preview files per forwarded envelope are grouped to stay well below the app's frame limit.
const PREVIEW_ENVELOPE_BYTES: usize = 24 * 1024 * 1024;
/// Most remembered preview projects (for the default of `open`).
const MAX_REMEMBERED_PROJECTS: usize = 256;

const NOT_RUNNING: &str = "The GlassBox app is not running";

/// What happened to a forwarded envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Delivery {
    /// Written to the app.
    Written,
    /// Still being written when the wait ended (never resent: it may yet arrive).
    Pending,
    /// Dropped (queue full, write failed).
    Lost,
    /// Larger than the app accepts; not sent.
    TooLarge,
}

impl Delivery {
    /// Written, or still being written.
    fn delivered(self) -> bool {
        matches!(self, Self::Written | Self::Pending)
    }
}

fn text_result(text: impl Into<String>, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text.into()}], "isError": is_error})
}

fn invalid(tool: &str, detail: impl std::fmt::Display) -> Value {
    text_result(format!("Invalid {tool} arguments: {detail}"), true)
}

impl<L: AppLink> Server<L> {
    /// Dispatches a `tools/call`. Only an unknown tool name is a protocol error.
    pub(crate) fn call_tool(&mut self, name: &str, args: Value) -> Result<Value, RpcError> {
        if !args.is_object() {
            return match name {
                TOOL_SCENE_APPLY | TOOL_CODE_SHOW | TOOL_PREVIEW_WRITE | TOOL_STATUS_NOTE => {
                    Ok(invalid(name, "arguments must be a JSON object"))
                }
                other => Err(unknown_tool(other)),
            };
        }
        match name {
            TOOL_SCENE_APPLY => Ok(self.scene_apply(args)),
            TOOL_CODE_SHOW => Ok(self.code_show(args)),
            TOOL_PREVIEW_WRITE => Ok(self.preview_write(args)),
            TOOL_STATUS_NOTE => Ok(self.status_note(args)),
            other => Err(unknown_tool(other)),
        }
    }

    // ---------------------------------------------------------------- scene_apply

    fn scene_apply(&mut self, args: Value) -> Value {
        if let Some(n) = args.get("ops").and_then(Value::as_array).map(Vec::len)
            && n > MAX_SCENE_OPS
        {
            return invalid(
                TOOL_SCENE_APPLY,
                format!("{n} ops exceeds the limit of {MAX_SCENE_OPS} per call; split the batch"),
            );
        }
        let parsed = match SceneApplyArgs::deserialize(&args) {
            Ok(p) => p,
            Err(e) => return invalid(TOOL_SCENE_APPLY, describe_scene_error(&args, &e)),
        };
        let status = self.prepare_link();
        let probe = Resync::probe(&self.shadow, &parsed.ops);
        let summary = self.shadow.apply_all(&parsed.ops, glassbox_core::now_ms());
        probe.finish(&self.shadow, &mut self.resync);
        self.scene_touched = true;

        let shown = if !status.connected {
            self.scene_dirty = true;
            false
        } else if self.scene_dirty {
            // An earlier resync failed: a full snapshot (which includes this batch) is the only
            // way to make the viewport complete.
            self.send_snapshot()
        } else {
            match self.deliver(self.envelope(TOOL_SCENE_APPLY, args)) {
                Delivery::Lost | Delivery::TooLarge => {
                    self.scene_dirty = true;
                    self.send_snapshot()
                }
                delivery => {
                    if self.note_link_events() {
                        // The batch went over a new connection (the app restarted, with an empty
                        // scene) or an earlier batch was lost: on its own it is a partial scene.
                        self.send_snapshot()
                    } else {
                        if delivery == Delivery::Written {
                            // The app applied this batch's removals itself.
                            self.resync.reset();
                        }
                        true
                    }
                }
            }
        };

        let mut text = scene_summary_text(&summary);
        text.push('\n');
        if shown {
            text.push_str("Shown live in the user's GlassBox viewport.");
        } else if status.connected {
            text.push_str(
                "The GlassBox app did not accept the update; it will be resent with the next call.",
            );
        } else {
            text.push_str(&format!(
                "{NOT_RUNNING}, so nothing is displayed yet; the scene is kept and will appear \
                 when the app starts (`glassbox launch`)."
            ));
        }
        push_note(&mut text, &status);
        text_result(text, false)
    }

    // ---------------------------------------------------------------- code_show

    fn code_show(&mut self, args: Value) -> Value {
        let parsed = match CodeShowArgs::deserialize(&args) {
            Ok(p) => p,
            Err(e) => return invalid(TOOL_CODE_SHOW, e),
        };
        if parsed.path.trim().is_empty() {
            return invalid(TOOL_CODE_SHOW, "path must not be empty");
        }
        let lines = parsed.content.lines().count();
        let path = clip(&parsed.path);
        let status = self.prepare_link();
        let mut text = if status.connected {
            let delivery = self.deliver_with_retry(self.envelope(TOOL_CODE_SHOW, args));
            self.resync_after_reconnect();
            match delivery {
                Delivery::Written | Delivery::Pending => {
                    format!("Showing {path} ({lines} lines) in GlassBox.")
                }
                Delivery::TooLarge => format!(
                    "{path} ({lines} lines) is too large to display in GlassBox; show a smaller excerpt."
                ),
                Delivery::Lost => {
                    format!("Could not deliver {path} to GlassBox (the app did not accept it).")
                }
            }
        } else {
            format!(
                "{NOT_RUNNING}, so {path} ({lines} lines) was not displayed (the user can start it \
                 with `glassbox launch`)."
            )
        };
        push_note(&mut text, &status);
        text_result(text, false)
    }

    // ---------------------------------------------------------------- preview_write

    fn preview_write(&mut self, args: Value) -> Value {
        let parsed = match PreviewWriteArgs::deserialize(&args) {
            Ok(p) => p,
            Err(e) => return invalid(TOOL_PREVIEW_WRITE, e),
        };
        let project = sanitize_component(parsed.project.as_deref().unwrap_or("default"), "default");
        let explicit_open = parsed.open;
        let plan = match preview::plan(parsed) {
            Ok(p) => p,
            Err(e) => return invalid(TOOL_PREVIEW_WRITE, e),
        };
        let root = self.preview_dir.join(&project);
        let root_abs = std::path::absolute(&root).unwrap_or_else(|_| root.clone());

        let (written, failure) = match preview::write_all(&root, &plan.files) {
            Ok(()) => (plan.files.clone(), None),
            Err((done, err)) => {
                let files = plan
                    .files
                    .iter()
                    .filter(|f| done.contains(&f.path))
                    .cloned()
                    .collect::<Vec<_>>();
                (files, Some(err))
            }
        };

        // Project names that differ only in case share one folder on Windows and macOS.
        let project_key = project.to_ascii_lowercase();
        let opened_before = self.previewed.contains(&project_key);
        let open = explicit_open.unwrap_or(!opened_before);
        if written.is_empty() && failure.is_some() {
            return text_result(
                format!(
                    "preview_write failed: {}. Nothing was written.",
                    failure.unwrap_or_default()
                ),
                true,
            );
        }
        let status = self.prepare_link();
        let mut delivered = status.connected;
        // Whether the envelope carrying `_open: true` (the last group) reached the app.
        let mut open_sent = false;
        if status.connected {
            let root_str = root_abs.to_string_lossy().into_owned();
            let groups = group_files(&written);
            let last = groups.len().saturating_sub(1);
            for (i, group) in groups.into_iter().enumerate() {
                let opens = open && i == last;
                let forwarded = preview_arguments(&args, group, &plan.entry, &root_str, opens);
                if self
                    .deliver_with_retry(self.envelope(TOOL_PREVIEW_WRITE, forwarded))
                    .delivered()
                {
                    open_sent |= opens;
                } else {
                    delivered = false;
                }
            }
            self.resync_after_reconnect();
        }
        // Remember the project only once the app actually got the request to open it; otherwise
        // the next call (default `open`) must still open the browser.
        if open_sent {
            if self.previewed.len() >= MAX_REMEMBERED_PROJECTS {
                self.previewed.clear();
            }
            self.previewed.insert(project_key);
        }

        let names: Vec<&str> = written.iter().map(|f| f.path.as_str()).collect();
        let mut text = format!(
            "Wrote {} file{} to preview project '{project}': {}.",
            written.len(),
            if written.len() == 1 { "" } else { "s" },
            if names.is_empty() {
                "(none)".to_string()
            } else {
                names.join(", ")
            }
        );
        if let Some(err) = &failure {
            text.push_str(&format!("\nStopped at an error: {err}."));
        }
        text.push('\n');
        if !status.connected {
            text.push_str(&format!(
                "{NOT_RUNNING}, so the preview is not being served right now; the files are saved \
                 and will be served when GlassBox starts (`glassbox launch`)."
            ));
        } else if !delivered {
            text.push_str(
                "The files are saved, but the GlassBox app did not acknowledge the update.",
            );
        } else if open {
            text.push_str(&format!(
                "GlassBox serves it on localhost and opens {} in the user's browser; it reloads on every call.",
                plan.entry
            ));
        } else if opened_before {
            text.push_str("GlassBox reloads the open preview in the user's browser.");
        } else {
            text.push_str(
                "GlassBox serves it on localhost; call again with open:true to open it in the browser.",
            );
        }
        text.push_str(&format!("\nFolder: {}", root_abs.display()));
        push_note(&mut text, &status);
        text_result(text, failure.is_some())
    }

    // ---------------------------------------------------------------- status_note

    fn status_note(&mut self, args: Value) -> Value {
        let parsed = match StatusNoteArgs::deserialize(&args) {
            Ok(p) => p,
            Err(e) => return invalid(TOOL_STATUS_NOTE, e),
        };
        let truncated = parsed.text.chars().count() > MAX_NOTE_CHARS;
        let mut forwarded = args;
        if truncated && let Some(obj) = forwarded.as_object_mut() {
            let short: String = parsed.text.chars().take(MAX_NOTE_CHARS).collect();
            obj.insert("text".into(), Value::String(short));
        }
        let status = self.prepare_link();
        let mut text = if !status.connected {
            format!("ok ({NOT_RUNNING}, so the note was not shown.)")
        } else {
            let delivered = self
                .deliver_with_retry(self.envelope(TOOL_STATUS_NOTE, forwarded))
                .delivered();
            self.resync_after_reconnect();
            if delivered {
                "ok".to_string()
            } else {
                "ok (the GlassBox app did not accept the note.)".to_string()
            }
        };
        if truncated {
            text.push_str(&format!(" Note truncated to {MAX_NOTE_CHARS} characters."));
        }
        push_note(&mut text, &status);
        text_result(text, false)
    }

    // ---------------------------------------------------------------- forwarding

    fn envelope(&self, tool: &str, arguments: Value) -> Envelope {
        make_envelope(self.client_name.as_deref(), tool, arguments)
    }

    /// Checks the app and settles scene bookkeeping before a tool forwards anything: records
    /// drops and reconnects seen since the last call (the app may have restarted with an empty
    /// scene) and, when the app is reachable and the scene is out of sync, sends a snapshot first.
    fn prepare_link(&mut self) -> LinkStatus {
        let status = self.link.status();
        self.note_link_events();
        if !status.connected {
            if self.scene_touched {
                self.scene_dirty = true;
            }
        } else if self.scene_dirty && self.scene_touched {
            self.send_snapshot();
        }
        status
    }

    /// Records drops nobody handled yet and reconnects (a new connection after the first one:
    /// the app may have restarted with an empty scene, although nothing was dropped). Marks the
    /// scene out of sync and returns `true` when either happened after scene work.
    fn note_link_events(&mut self) -> bool {
        let mut lost = false;
        let dropped = self.link.dropped();
        if dropped > self.dropped_seen {
            self.dropped_seen = dropped;
            lost = true;
        }
        let connections = self.link.connections();
        if connections > self.connections_seen {
            // The first connection is not a restart; any later one may be.
            lost |= connections > 1;
            self.connections_seen = connections;
        }
        let resync = lost && self.scene_touched;
        if resync {
            self.scene_dirty = true;
        }
        resync
    }

    /// After a non-scene tool forwarded something: if that reconnected to a restarted app,
    /// rebuild the scene now instead of waiting for the next `scene_apply`.
    fn resync_after_reconnect(&mut self) {
        if self.note_link_events() {
            self.send_snapshot();
        }
    }

    /// Sends one envelope and reports whether it was written.
    fn deliver(&mut self, env: Envelope) -> Delivery {
        deliver_via(&mut self.link, &mut self.dropped_seen, env)
    }

    /// Like [`Self::deliver`], resending once if the first attempt was lost (the background
    /// sender reconnects after the app restarted).
    fn deliver_with_retry(&mut self, env: Envelope) -> Delivery {
        match self.deliver(env.clone()) {
            Delivery::Lost => self.deliver(env),
            other => other,
        }
    }

    /// Rebuilds this server's part of the app's scene from the shadow scene, leaving other
    /// chats' objects alone. Returns `true` if every chunk was delivered (and clears the dirty
    /// flag).
    fn send_snapshot(&mut self) -> bool {
        let Self {
            link,
            client_name,
            shadow,
            dropped_seen,
            connections_seen,
            resync,
            ..
        } = self;
        let mut ok = true;
        // Chunks are built and delivered one at a time, so at most one chunk's JSON is held.
        for (i, chunk) in snapshot_chunks(shadow, resync).enumerate() {
            let env = make_envelope(
                client_name.as_deref(),
                TOOL_SCENE_APPLY,
                snapshot_arguments(chunk),
            );
            if !deliver_via(link, dropped_seen, env).delivered() {
                ok = false;
                break;
            }
            if i == 0 {
                // A reconnect up to here only means the whole snapshot went to the new app; a
                // later one (mid-snapshot restart) is still noticed by the next call.
                *connections_seen = (*connections_seen).max(link.connections());
            }
        }
        if ok {
            self.resync.reset();
        }
        self.scene_dirty = !ok;
        ok
    }
}

/// Builds a [`Source::Mcp`] envelope carrying a tool call (contract 3: `server` = client name).
fn make_envelope(client_name: Option<&str>, tool: &str, arguments: Value) -> Envelope {
    let payload = McpToolPayload {
        tool: tool.to_string(),
        arguments,
    };
    let mut env = Envelope::new(
        Source::Mcp,
        serde_json::to_value(payload).unwrap_or(Value::Null),
    );
    env.server = client_name.map(str::to_string);
    env
}

/// Sends one envelope through `link` and reports what happened to this very envelope.
fn deliver_via<L: AppLink>(link: &mut L, dropped_seen: &mut u64, env: Envelope) -> Delivery {
    if encoded_len(&env) > MAX_FRAME_BYTES {
        return Delivery::TooLarge;
    }
    match link.send(env) {
        Sent::Written => Delivery::Written,
        // Its fate is unknown, so it is not resent (that could duplicate side effects such as a
        // second browser tab). If it fails later, the drop counter grows past `dropped_seen` and
        // the next call resyncs the scene.
        Sent::Pending => Delivery::Pending,
        Sent::Dropped => {
            // This drop is handled by the caller; only drops nobody handled trigger a resync.
            *dropped_seen += 1;
            Delivery::Lost
        }
    }
}

fn unknown_tool(name: &str) -> RpcError {
    RpcError::invalid_params(format!(
        "Unknown tool: {}. Available tools: scene_apply, code_show, preview_write, status_note",
        clip(name)
    ))
}

fn push_note(text: &mut String, status: &LinkStatus) {
    if let Some(note) = &status.note {
        text.push('\n');
        text.push_str(note);
    }
}

fn encoded_len(env: &Envelope) -> usize {
    // Payload dominates; serialising to a counting sink avoids keeping a second copy.
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut c = Counter(0);
    match serde_json::to_writer(&mut c, env) {
        Ok(()) => c.0 + 1,
        Err(_) => usize::MAX,
    }
}

fn snapshot_arguments(ops: Vec<SceneOp>) -> Value {
    serde_json::to_value(SceneApplyArgs { ops }).unwrap_or_else(|_| json!({"ops": []}))
}

fn scene_summary_text(s: &ApplySummary) -> String {
    let mut text = format!(
        "Scene updated: {} added, {} updated, {} removed ({} objects).",
        s.added, s.updated, s.removed, s.total_objects
    );
    if !s.errors.is_empty() {
        let shown: Vec<&str> = s
            .errors
            .iter()
            .take(MAX_LISTED_ERRORS)
            .map(String::as_str)
            .collect();
        text.push_str(&format!(" Errors: {}", shown.join("; ")));
        if s.errors.len() > MAX_LISTED_ERRORS {
            text.push_str(&format!(
                " (and {} more)",
                s.errors.len() - MAX_LISTED_ERRORS
            ));
        }
        text.push('.');
    }
    text
}

/// Points at the first bad op when the batch does not deserialise.
fn describe_scene_error(args: &Value, err: &serde_json::Error) -> String {
    const HINT: &str = " Example: {\"ops\":[{\"op\":\"add\",\"id\":\"a\",\"shape\":{\"kind\":\"box\",\"size\":[1,1,1]}}]}";
    if let Some(ops) = args.get("ops").and_then(Value::as_array) {
        for (i, op) in ops.iter().enumerate() {
            if let Err(e) = SceneOp::deserialize(op) {
                let kind = op
                    .get("op")
                    .and_then(Value::as_str)
                    .map(|k| format!(" (op \"{k}\")"))
                    .unwrap_or_default();
                return format!("ops[{i}]{kind}: {e}.{HINT}");
            }
        }
    }
    format!("{err}.{HINT}")
}

/// Splits written files into groups whose JSON stays below [`PREVIEW_ENVELOPE_BYTES`].
fn group_files(files: &[PlannedFile]) -> Vec<Vec<&PlannedFile>> {
    let mut groups: Vec<Vec<&PlannedFile>> = vec![Vec::new()];
    let mut bytes = 0usize;
    for f in files {
        // Escaping can grow content (worst case \u00XX for control bytes); assume 2x.
        let size = f.content.len().saturating_mul(2) + f.path.len() + 64;
        let current_nonempty = groups.last().is_some_and(|g| !g.is_empty());
        if current_nonempty && bytes + size > PREVIEW_ENVELOPE_BYTES {
            groups.push(Vec::new());
            bytes = 0;
        }
        bytes += size;
        if let Some(g) = groups.last_mut() {
            g.push(f);
        }
    }
    groups
}

/// The forwarded `preview_write` arguments (contract 2): the caller's arguments with `files`
/// replaced by the normalised files actually written, `entry` normalised, plus `_root` and
/// `_open`.
fn preview_arguments(
    original: &Value,
    files: Vec<&PlannedFile>,
    entry: &str,
    root: &str,
    open: bool,
) -> Value {
    let mut obj = original.as_object().cloned().unwrap_or_else(Map::new);
    let files: Vec<Value> = files
        .into_iter()
        .map(|f| json!({"path": f.path, "content": f.content}))
        .collect();
    obj.insert("files".into(), Value::Array(files));
    if obj.contains_key("entry") {
        obj.insert("entry".into(), Value::String(entry.to_string()));
    }
    obj.insert("_root".into(), Value::String(root.to_string()));
    obj.insert("_open".into(), Value::Bool(open));
    Value::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::fake::FakeLink;
    use crate::rpc::handle_line;
    use glassbox_core::protocol::McpToolPayload;

    fn server(dir: &std::path::Path) -> Server<FakeLink> {
        let mut s = Server::new(
            FakeLink {
                connected: true,
                ..FakeLink::default()
            },
            dir.join("preview"),
        );
        s.client_name = Some("claude-ai".into());
        s
    }

    fn call(s: &mut Server<FakeLink>, name: &str, args: Value) -> (String, bool) {
        let line = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                          "params":{"name":name,"arguments":args}});
        let r = handle_line(s, line.to_string().as_bytes()).unwrap();
        let res = &r["result"];
        (
            res["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            res["isError"].as_bool().unwrap_or(false),
        )
    }

    fn payloads(s: &Server<FakeLink>) -> Vec<McpToolPayload> {
        s.link
            .sent
            .iter()
            .map(|e| serde_json::from_value(e.payload.clone()).unwrap())
            .collect()
    }

    fn box_op(id: &str) -> Value {
        json!({"op":"add","id":id,"shape":{"kind":"box","size":[1,1,1]}})
    }

    #[test]
    fn scene_apply_forwards_and_summarises() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        let args =
            json!({"ops":[box_op("a"), box_op("b"), {"op":"update","id":"zzz","color":"red"}]});
        let (text, err) = call(&mut s, "scene_apply", args.clone());
        assert!(!err);
        assert!(
            text.starts_with("Scene updated: 2 added, 0 updated, 0 removed (2 objects)."),
            "{text}"
        );
        assert!(text.contains("unknown id 'zzz'"), "{text}");
        assert!(text.contains("Shown live"), "{text}");
        let p = payloads(&s);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].tool, "scene_apply");
        assert_eq!(p[0].arguments, args);
        assert_eq!(s.link.sent[0].server.as_deref(), Some("claude-ai"));
        assert_eq!(s.link.sent[0].src, Source::Mcp);
    }

    #[test]
    fn scene_apply_invalid_arguments() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        let (text, err) = call(
            &mut s,
            "scene_apply",
            json!({"ops":[box_op("a"), {"op":"add","id":"b","shape":{"kind":"cube"}}]}),
        );
        assert!(err);
        assert!(text.contains("ops[1] (op \"add\")"), "{text}");
        assert!(text.contains("cube"), "{text}");

        let (text, err) = call(&mut s, "scene_apply", json!({"ops":[], "extra": 1}));
        assert!(err);
        assert!(text.contains("extra"), "{text}");

        let (text, err) = call(&mut s, "scene_apply", json!({}));
        assert!(err && text.contains("ops"), "{text}");

        let many: Vec<Value> = (0..=MAX_SCENE_OPS).map(|_| json!({"op":"clear"})).collect();
        let (text, err) = call(&mut s, "scene_apply", json!({"ops": many}));
        assert!(err && text.contains("exceeds"), "{text}");

        let r = handle_line(
            &mut s,
            br#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"scene_apply","arguments":[1]}}"#,
        )
        .unwrap();
        assert_eq!(r["result"]["isError"], true);
        assert!(s.link.sent.is_empty());
        assert_eq!(s.shadow.len(), 0);
    }

    #[test]
    fn offline_scene_is_resynced_with_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        s.link.connected = false;
        let (text, _) = call(
            &mut s,
            "scene_apply",
            json!({"ops":[box_op("a"), box_op("b")]}),
        );
        assert!(text.contains("not running"), "{text}");
        assert!(s.link.sent.is_empty());
        assert!(s.scene_dirty);

        s.link.connected = true;
        let (text, _) = call(&mut s, "scene_apply", json!({"ops":[box_op("c")]}));
        assert!(text.contains("Shown live"), "{text}");
        let p = payloads(&s);
        assert_eq!(p.len(), 2, "snapshot then the new batch");
        let snap: SceneApplyArgs = serde_json::from_value(p[0].arguments.clone()).unwrap();
        assert!(
            !snap.ops.contains(&SceneOp::Clear),
            "never wipes other chats"
        );
        let added: Vec<&str> = snap
            .ops
            .iter()
            .filter_map(|o| match o {
                SceneOp::Add(a) => Some(a.id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(added, ["a", "b"]);
        assert_eq!(p[1].arguments, json!({"ops":[box_op("c")]}));
        assert!(!s.scene_dirty);
    }

    #[test]
    fn lost_scene_batch_triggers_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        call(&mut s, "scene_apply", json!({"ops":[box_op("a")]}));
        s.link.lose_next = 1; // e.g. the app restarted and the old connection broke
        call(&mut s, "scene_apply", json!({"ops":[box_op("b")]}));
        let p = payloads(&s);
        assert_eq!(p.len(), 2);
        let snap: SceneApplyArgs = serde_json::from_value(p[1].arguments.clone()).unwrap();
        assert!(!snap.ops.contains(&SceneOp::Clear));
        assert_eq!(
            snap.ops
                .iter()
                .filter(|o| matches!(o, SceneOp::Add(_)))
                .count(),
            2
        );
    }

    fn app_ids(s: &Server<FakeLink>) -> Vec<String> {
        let mut ids: Vec<String> = s
            .link
            .app_scene
            .objects()
            .iter()
            .map(|o| o.id.clone())
            .collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn app_restart_between_calls_resends_the_scene() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        call(
            &mut s,
            "scene_apply",
            json!({"ops":[box_op("a"), box_op("b")]}),
        );
        call(&mut s, "scene_apply", json!({"ops":[box_op("c")]}));
        assert_eq!(app_ids(&s), ["a", "b", "c"]);
        assert_eq!(s.link.connections, 1);

        // The app restarts (empty scene). The next batch is written over a new connection
        // without any drop; it updates an object the new app does not have.
        s.link.restart_before_next_send = true;
        let (text, _) = call(
            &mut s,
            "scene_apply",
            json!({"ops":[{"op":"update","id":"a","color":"red"}, box_op("d")]}),
        );
        assert!(text.contains("Shown live"), "{text}");
        assert_eq!(s.link.dropped, 0);
        assert_eq!(app_ids(&s), ["a", "b", "c", "d"], "whole scene resent");
        assert_eq!(
            s.link.app_scene.get("a").unwrap().material.color,
            s.shadow.get("a").unwrap().material.color,
            "the update is in the resent scene"
        );
        assert!(!s.scene_dirty);

        // No further reconnect: the next batch is sent alone.
        let before = s.link.sent.len();
        call(&mut s, "scene_apply", json!({"ops":[box_op("e")]}));
        assert_eq!(s.link.sent.len(), before + 1);
    }

    #[test]
    fn app_restart_noticed_by_another_tool_resends_the_scene() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        call(&mut s, "scene_apply", json!({"ops":[box_op("a")]}));
        s.link.restart_before_next_send = true;
        call(&mut s, "status_note", json!({"text":"working"}));
        assert_eq!(
            app_ids(&s),
            ["a"],
            "rebuilt without waiting for scene_apply"
        );
        // Nothing to resend for a server that never built a scene.
        let mut quiet = server(tmp.path());
        call(&mut quiet, "status_note", json!({"text":"1"}));
        quiet.link.restart_before_next_send = true;
        call(&mut quiet, "status_note", json!({"text":"2"}));
        assert_eq!(quiet.link.sent.len(), 2);
    }

    #[test]
    fn one_chats_resync_keeps_another_chats_scene() {
        let tmp = tempfile::tempdir().unwrap();
        // Two chats, two glassbox-mcp processes, one app scene.
        let mut a = server(tmp.path());
        let mut b = server(tmp.path());
        call(
            &mut a,
            "scene_apply",
            json!({"ops":[box_op("a1"), box_op("a2")]}),
        );
        call(
            &mut b,
            "scene_apply",
            json!({"ops":[box_op("b1"), box_op("b2")]}),
        );
        b.link.lose_next = 1;
        call(
            &mut b,
            "scene_apply",
            json!({"ops":[{"op":"remove","ids":["b2"]}, box_op("b3")]}),
        );

        let mut app = glassbox_core::scene::SceneState::new();
        for p in payloads(&a).into_iter().chain(payloads(&b)) {
            let args: SceneApplyArgs = serde_json::from_value(p.arguments).unwrap();
            app.apply_all(&args.ops, 0);
        }
        let mut ids: Vec<&str> = app.objects().iter().map(|o| o.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["a1", "a2", "b1", "b3"]);
    }

    #[test]
    fn no_snapshot_without_scene_work() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        s.link.connected = false;
        call(
            &mut s,
            "code_show",
            json!({"path":"a.rs","content":"fn main() {}"}),
        );
        s.link.connected = true;
        call(&mut s, "status_note", json!({"text":"hi"}));
        let p = payloads(&s);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].tool, "status_note");
    }

    #[test]
    fn code_show_and_status_note() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        let (text, err) = call(
            &mut s,
            "code_show",
            json!({"path":"src/app.ts","content":"a\nb\nc\n"}),
        );
        assert!(!err);
        assert_eq!(text, "Showing src/app.ts (3 lines) in GlassBox.");
        let (text, err) = call(&mut s, "code_show", json!({"path":"x"}));
        assert!(err && text.contains("content"), "{text}");

        let (text, err) = call(
            &mut s,
            "status_note",
            json!({"text":"Laying out streets","level":"info"}),
        );
        assert_eq!((text.as_str(), err), ("ok", false));
        let (text, err) = call(&mut s, "status_note", json!({"text":"x","level":"loud"}));
        assert!(err && text.contains("loud"), "{text}");
        let long = "y".repeat(300);
        let (text, _) = call(&mut s, "status_note", json!({"text": long}));
        assert!(
            text.starts_with("ok") && text.contains("truncated"),
            "{text}"
        );
        let p = payloads(&s);
        assert_eq!(p.len(), 3);
        assert_eq!(
            p[2].arguments["text"].as_str().unwrap().len(),
            MAX_NOTE_CHARS
        );
    }

    #[test]
    fn lost_code_show_is_resent() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        s.link.lose_next = 1;
        let (text, _) = call(&mut s, "code_show", json!({"path":"a","content":"1"}));
        assert!(text.starts_with("Showing"), "{text}");
        assert_eq!(payloads(&s).len(), 1);
    }

    #[test]
    fn preview_write_writes_and_forwards() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        let (text, err) = call(
            &mut s,
            "preview_write",
            json!({"project":"My Site!","files":[
                {"path":"index.html","content":"<h1>hi</h1>"},
                {"path":"css\\site.css","content":"h1{}"}]}),
        );
        assert!(!err, "{text}");
        assert!(
            text.contains("Wrote 2 files to preview project 'MySite'"),
            "{text}"
        );
        assert!(text.contains("opens index.html"), "{text}");
        let root = tmp.path().join("preview").join("MySite");
        assert_eq!(
            std::fs::read_to_string(root.join("index.html")).unwrap(),
            "<h1>hi</h1>"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("css/site.css")).unwrap(),
            "h1{}"
        );

        let p = payloads(&s);
        assert_eq!(p.len(), 1);
        let a = &p[0].arguments;
        assert_eq!(a["_open"], true);
        assert_eq!(a["project"], "My Site!");
        assert_eq!(a["files"][1]["path"], "css/site.css");
        let forwarded_root = std::path::PathBuf::from(a["_root"].as_str().unwrap());
        assert!(forwarded_root.is_absolute());
        assert!(forwarded_root.ends_with("MySite"));

        // Second write of the same project does not reopen the browser unless asked.
        call(
            &mut s,
            "preview_write",
            json!({"project":"My Site!","files":[{"path":"index.html","content":"2"}]}),
        );
        assert_eq!(payloads(&s)[1].arguments["_open"], false);
        call(
            &mut s,
            "preview_write",
            json!({"project":"My Site!","open":true,"files":[]}),
        );
        assert_eq!(payloads(&s)[2].arguments["_open"], true);
    }

    #[test]
    fn preview_write_rejects_bad_input() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        let (text, err) = call(
            &mut s,
            "preview_write",
            json!({"files":[{"path":"ok.html","content":"1"},{"path":"../evil.html","content":"x"}]}),
        );
        assert!(err && text.contains("files[1]"), "{text}");
        assert!(
            !tmp.path()
                .join("preview")
                .join("default")
                .join("ok.html")
                .exists()
        );
        assert!(!tmp.path().join("preview").join("evil.html").exists());
        let (text, err) = call(&mut s, "preview_write", json!({"files":[{"path":"a"}]}));
        assert!(err && text.contains("content"), "{text}");
        assert!(s.link.sent.is_empty());
    }

    #[test]
    fn preview_without_app_still_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        s.link.connected = false;
        let (text, err) = call(
            &mut s,
            "preview_write",
            json!({"files":[{"path":"index.html","content":"x"}]}),
        );
        assert!(!err);
        assert!(text.contains("not running"), "{text}");
        assert!(tmp.path().join("preview/default/index.html").exists());
    }

    #[test]
    fn preview_opens_once_the_app_is_reachable() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        let write = json!({"project":"site","files":[{"path":"index.html","content":"x"}]});
        // First call: the app is still starting, so nothing is opened.
        s.link.connected = false;
        let (text, _) = call(&mut s, "preview_write", write.clone());
        assert!(text.contains("not running"), "{text}");
        assert!(s.link.sent.is_empty());
        // Next call without `open`: the browser must still be opened.
        s.link.connected = true;
        let (text, _) = call(&mut s, "preview_write", write.clone());
        assert!(text.contains("opens index.html"), "{text}");
        assert_eq!(payloads(&s)[0].arguments["_open"], true);
        // Lost deliveries do not count as opened either.
        let other = json!({"project":"other","files":[{"path":"index.html","content":"y"}]});
        s.link.lose_next = 2; // the first attempt and its resend
        let (text, _) = call(&mut s, "preview_write", other.clone());
        assert!(text.contains("did not acknowledge"), "{text}");
        call(&mut s, "preview_write", other);
        assert_eq!(payloads(&s)[1].arguments["_open"], true);
        // Project names differing only in case share a folder and an "opened" state.
        call(
            &mut s,
            "preview_write",
            json!({"project":"SITE","files":[]}),
        );
        assert_eq!(payloads(&s)[2].arguments["_open"], false);
    }

    #[test]
    fn explicit_no_open_is_not_remembered_as_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        let (text, _) = call(
            &mut s,
            "preview_write",
            json!({"open":false,"files":[{"path":"index.html","content":"x"}]}),
        );
        assert!(text.contains("open:true"), "{text}");
        call(&mut s, "preview_write", json!({"files":[]}));
        assert_eq!(payloads(&s)[1].arguments["_open"], true);
    }

    #[test]
    fn pending_delivery_is_not_resent() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        // A slow write of a large envelope: its fate is unknown when the wait ends.
        s.link.pending_next = 1;
        let (text, _) = call(
            &mut s,
            "preview_write",
            json!({"files":[{"path":"index.html","content":"x"}]}),
        );
        assert!(text.contains("opens index.html"), "{text}");
        assert_eq!(payloads(&s).len(), 1, "no duplicate open request");
        // A later unrelated drop is not blamed on the next envelope.
        s.link.pending_next = 1;
        call(&mut s, "status_note", json!({"text":"a"}));
        s.link.dropped += 1; // the pending note failed after the call returned
        let (text, _) = call(&mut s, "status_note", json!({"text":"b"}));
        assert_eq!(text, "ok");
        let notes = payloads(&s)
            .iter()
            .filter(|p| p.tool == "status_note")
            .count();
        assert_eq!(notes, 2, "each note sent exactly once");
    }

    #[test]
    fn late_drop_of_pending_scene_batch_triggers_resync() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        s.link.pending_next = 1;
        call(&mut s, "scene_apply", json!({"ops":[box_op("a")]}));
        assert_eq!(payloads(&s).len(), 1);
        s.link.dropped += 1; // the pending batch failed after the call returned
        call(&mut s, "scene_apply", json!({"ops":[box_op("b")]}));
        let p = payloads(&s);
        assert_eq!(p.len(), 3, "snapshot, then the new batch");
        let snap: SceneApplyArgs = serde_json::from_value(p[1].arguments.clone()).unwrap();
        assert!(matches!(&snap.ops[0], SceneOp::Add(a) if a.id == "a"));
    }

    #[test]
    fn caller_strings_are_clipped_in_results() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = server(tmp.path());
        let huge = "p".repeat(1_000_000);
        let (text, _) = call(&mut s, "code_show", json!({"path": huge, "content":"x"}));
        assert!(text.len() < 400, "{} bytes", text.len());
        s.link.connected = false;
        let (text, _) = call(&mut s, "code_show", json!({"path": huge, "content":"x"}));
        assert!(text.len() < 400, "{} bytes", text.len());

        let line = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                          "params":{"name": huge, "arguments":{}}});
        let r = handle_line(&mut s, line.to_string().as_bytes()).unwrap();
        let msg = r["error"]["message"].as_str().unwrap();
        assert!(msg.len() < 400, "{} bytes", msg.len());

        let (text, err) = call(
            &mut s,
            "preview_write",
            json!({"files":[{"path": format!("{huge}!"), "content":""}]}),
        );
        assert!(err && text.len() < 500, "{} bytes", text.len());
    }

    #[test]
    fn file_grouping() {
        let big = "x".repeat(8 * 1024 * 1024);
        let files: Vec<PlannedFile> = (0..4)
            .map(|i| PlannedFile {
                path: format!("f{i}"),
                content: big.clone(),
            })
            .collect();
        let groups = group_files(&files);
        assert_eq!(groups.len(), 4);
        assert_eq!(group_files(&[]).len(), 1);
    }
}
