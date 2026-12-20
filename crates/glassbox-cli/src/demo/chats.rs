//! The `chats` demo: three Claude Code chats, each turned on with `/glassbox on`, working at the
//! same time. One edits code and runs tests, one waits on a permission prompt, one searches the
//! web. Their events interleave, as they would live.

use std::path::Path;

use serde_json::{Value, json};

use super::{DemoOptions, FakeSession, Script};

/// The reply the `glassbox` skill asks Claude for: the note `glassbox-hook` adds.
const ON_REPLY: &str = "GlassBox: showing this chat";

const ORDERS_RS_OLD: &str = "    let orders = repo.list_orders().await?;";
const ORDERS_RS_NEW: &str =
    "    let orders = repo.list_orders(page.offset(), page.limit()).await?;";

const ORDERS_RS: &str = "use axum::extract::{Query, State};\nuse axum::Json;\n\nuse crate::page::Page;\nuse crate::repo::Repo;\n\npub async fn list(State(repo): State<Repo>, Query(page): Query<Page>) -> Result<Json<Vec<Order>>, ApiError> {\n    let orders = repo.list_orders().await?;\n    Ok(Json(orders))\n}\n";

const CARGO_TEST_STDOUT: &str = "running 6 tests\ntest page::tests::defaults ... ok\ntest page::tests::clamps_limit ... ok\ntest orders::tests::first_page ... ok\ntest orders::tests::second_page ... ok\ntest orders::tests::empty_page ... ok\ntest orders::tests::bad_offset ... ok\n\ntest result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.04s\n";

const SEARCH_SUMMARY: &str = "egui 0.38 adds multi-viewport improvements, a new `UiBuilder` API for child UIs and faster text layout. The changelog lists breaking changes to `Context::show_viewport_immediate` and to how scroll areas report their size.";

const FETCH_ANSWER: &str = "The release notes list three headline changes: immediate viewports can now share one repaint, `UiBuilder` replaces the old child-UI constructors, and text layout is cached per galley. Breaking: `ScrollArea::show` returns the content size in points.";

/// One chat of the scenario.
struct Chat {
    s: FakeSession,
}

impl Chat {
    fn new(opts: &DemoOptions, n: u32, folder: &str) -> Self {
        let mut o = opts.clone();
        o.session_id = format!("{}-chat-{n}", opts.session_id);
        o.cwd = opts.cwd.parent().unwrap_or(Path::new(".")).join(folder);
        let mut s = FakeSession::new(&o);
        // Tool ids unique across every chat of the demo (the main session counts from 1).
        s.next_tool = 100 * n + 1;
        Self { s }
    }

    fn hook(&self, script: &mut Script, delay_ms: u64, event: &str, extra: Value) {
        script.hook(delay_ms, self.s.payload(event, None, extra));
    }

    /// `SessionStart`, then `/glassbox on` and Claude's one-line reply.
    fn turn_on(&self, script: &mut Script, delay_ms: u64) {
        self.hook(
            script,
            delay_ms,
            "SessionStart",
            json!({"source": "startup", "model": "claude-opus-4-5"}),
        );
        self.hook(
            script,
            400,
            "UserPromptSubmit",
            json!({"prompt": "/glassbox on"}),
        );
        self.stop(script, 900, ON_REPLY);
    }

    fn prompt(&self, script: &mut Script, delay_ms: u64, text: &str) {
        self.hook(
            script,
            delay_ms,
            "UserPromptSubmit",
            json!({"prompt": text}),
        );
    }

    fn stop(&self, script: &mut Script, delay_ms: u64, text: &str) {
        self.hook(
            script,
            delay_ms,
            "Stop",
            json!({"stop_hook_active": false, "last_assistant_message": text}),
        );
    }

    /// `PreToolUse`; returns the call id for [`Self::post`].
    fn pre(&mut self, script: &mut Script, delay_ms: u64, tool: &str, input: &Value) -> String {
        let id = self.s.tool_id();
        self.hook(
            script,
            delay_ms,
            "PreToolUse",
            json!({"tool_name": tool, "tool_input": input, "tool_use_id": id}),
        );
        id
    }

    fn post(
        &self,
        script: &mut Script,
        delay_ms: u64,
        call: (&str, &str, &Value),
        response: Value,
    ) {
        let (id, tool, input) = call;
        self.hook(
            script,
            delay_ms,
            "PostToolUse",
            json!({"tool_name": tool, "tool_input": input, "tool_use_id": id, "tool_response": response}),
        );
    }
}

/// Appends the `chats` scenario to `script`.
pub(super) fn chats(script: &mut Script, opts: &DemoOptions) {
    let mut api = Chat::new(opts, 1, "orders-api");
    let mut site = Chat::new(opts, 2, "docs-site");
    let mut notes = Chat::new(opts, 3, "notes");

    // Each chat is turned on with /glassbox on, a little apart.
    api.turn_on(script, 300);
    site.turn_on(script, 700);
    notes.turn_on(script, 700);

    // orders-api: read, edit, test.
    api.prompt(script, 900, "Add pagination to GET /orders");
    let file = api.s.file("src/orders.rs");
    let read_in = json!({"file_path": file});
    let read = api.pre(script, 500, "Read", &read_in);
    api.post(
        script,
        300,
        (&read, "Read", &read_in),
        json!({"type": "text", "file": {"filePath": file, "content": ORDERS_RS, "numLines": 10, "startLine": 1, "totalLines": 10}}),
    );

    // docs-site asks before deleting anything.
    site.prompt(script, 400, "Clear out the old build output");
    let rm_in = json!({"command": "rm -rf dist .cache", "description": "Delete old build output"});
    let rm = site.pre(script, 600, "Bash", &rm_in);
    site.hook(
        script,
        150,
        "PermissionRequest",
        json!({"tool_name": "Bash", "tool_input": rm_in, "permission_suggestions": []}),
    );

    // notes searches the web.
    notes.prompt(script, 500, "What changed in the latest egui release?");
    let search_in = json!({"query": "egui 0.38 release notes"});
    let search = notes.pre(script, 600, "WebSearch", &search_in);

    let edit_in = json!({"file_path": file, "old_string": ORDERS_RS_OLD, "new_string": ORDERS_RS_NEW, "replace_all": false});
    let edit = api.pre(script, 500, "Edit", &edit_in);
    api.post(
        script,
        700,
        (&edit, "Edit", &edit_in),
        json!({"filePath": file, "oldString": ORDERS_RS_OLD, "newString": ORDERS_RS_NEW, "originalFile": ORDERS_RS,
               "structuredPatch": [{"oldStart": 8, "oldLines": 1, "newStart": 8, "newLines": 1,
                                    "lines": [format!("-{ORDERS_RS_OLD}"), format!("+{ORDERS_RS_NEW}")]}],
               "userModified": false, "replaceAll": false}),
    );

    notes.post(
        script,
        400,
        (&search, "WebSearch", &search_in),
        json!({
            "query": "egui 0.38 release notes",
            "durationSeconds": 1.4,
            "results": [
                {"tool_use_id": "srvtoolu_demo_1", "content": [
                    {"title": "Releases · emilk/egui", "url": "https://github.com/emilk/egui/releases"},
                    {"title": "egui/CHANGELOG.md at main", "url": "https://github.com/emilk/egui/blob/main/CHANGELOG.md"},
                    {"title": "egui - Rust (docs.rs)", "url": "https://docs.rs/egui/latest/egui/"}
                ]},
                SEARCH_SUMMARY
            ]
        }),
    );
    let fetch_in = json!({"url": "https://github.com/emilk/egui/blob/main/CHANGELOG.md", "prompt": "What are the headline and breaking changes in the newest release?"});
    let fetch = notes.pre(script, 500, "WebFetch", &fetch_in);

    let test_in = json!({"command": "cargo test", "description": "Run the tests"});
    let test = api.pre(script, 400, "Bash", &test_in);

    notes.post(
        script,
        900,
        (&fetch, "WebFetch", &fetch_in),
        json!({"url": "https://github.com/emilk/egui/blob/main/CHANGELOG.md", "code": 200, "codeText": "OK",
               "bytes": 48213, "durationMs": 1830, "result": FETCH_ANSWER}),
    );
    api.post(
        script,
        600,
        (&test, "Bash", &test_in),
        json!({"stdout": CARGO_TEST_STDOUT, "stderr": "", "interrupted": false, "isImage": false}),
    );
    api.stop(
        script,
        500,
        "GET /orders now takes `offset` and `limit` (default 50, at most 200). All 6 tests pass.",
    );
    notes.stop(
        script,
        700,
        "The newest egui release reworks immediate viewports, adds `UiBuilder` for child UIs and caches text layout. One breaking change: `ScrollArea::show` now reports its content size in points.",
    );

    // The user approves the delete a while later.
    site.post(
        script,
        2_000,
        (&rm, "Bash", &rm_in),
        json!({"stdout": "", "stderr": "", "interrupted": false, "isImage": false}),
    );
    site.stop(script, 500, "Removed `dist/` and `.cache/`.");
}
