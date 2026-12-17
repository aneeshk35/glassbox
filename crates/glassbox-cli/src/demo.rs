//! `glassbox demo`: a scripted, realistic session sent to the app as [`Source::Demo`] envelopes.
//!
//! The timeline is built by pure functions ([`build_timeline`]) so it can be tested without an
//! app, then played back by [`play`] over one IPC connection (one connection keeps the order of
//! envelopes exactly as scripted). Payloads follow cross-crate contract 5: Claude Code hook
//! payloads carry `hook_event_name`, GlassBox tool calls are [`McpToolPayload`]s.

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use glassbox_core::mcp_tools::{TOOL_PREVIEW_WRITE, TOOL_SCENE_APPLY, TOOL_STATUS_NOTE};
use glassbox_core::protocol::{Envelope, McpToolPayload, Source};

mod chats;

/// Label used as `Envelope.server` for the demo's MCP-style payloads.
pub const DEMO_CLIENT: &str = "GlassBox demo";

/// Preview project name used by `--preview`.
pub const DEMO_PREVIEW_PROJECT: &str = "demo";

/// Which part of the demo to play.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Scenario {
    /// Everything: a Claude Code session with an Explore and a research subagent, building a
    /// landing page while a city rises in the 3D viewport, then the `chats` scenario.
    All,
    /// The Claude Code coding session only.
    Code,
    /// The 3D city only (GlassBox MCP tool calls).
    City,
    /// Subagents only.
    Agents,
    /// Live research: a research subagent searches the web and reads pages (one fails).
    Research,
    /// Three Claude Code chats, each turned on with `/glassbox on`, working at once: one edits
    /// and tests code, one asks for permission, one searches the web.
    Chats,
}

/// Inputs of [`build_timeline`].
#[derive(Clone, Debug)]
pub struct DemoOptions {
    /// Which part of the demo to play.
    pub scenario: Scenario,
    /// Claude Code session id for the fake session.
    pub session_id: String,
    /// Project directory shown for the fake session (files are not created there).
    pub cwd: PathBuf,
    /// Also write the landing page to the preview sandbox and send a `preview_write`.
    pub preview_root: Option<PathBuf>,
}

impl DemoOptions {
    /// Defaults: a fresh session id and `~/projects/skyline` as the fake project.
    pub fn new(scenario: Scenario) -> Self {
        let cwd = glassbox_core::paths::home_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("projects")
            .join("skyline");
        Self {
            scenario,
            session_id: format!("demo-{}", glassbox_core::now_ms()),
            cwd,
            preview_root: None,
        }
    }
}

/// One scripted step: wait `delay_ms` (before speed scaling), write `files` (preview only), then
/// send `envelope`.
#[derive(Clone, Debug)]
pub struct Step {
    /// Pause before this step, in ms at speed 1.
    pub delay_ms: u64,
    /// Files to write (absolute path, content) before sending.
    pub files: Vec<(PathBuf, String)>,
    /// What to send.
    pub envelope: Envelope,
}

impl From<glassbox_core::transcript::Step> for Step {
    /// A replayed transcript step: no files to write.
    fn from(step: glassbox_core::transcript::Step) -> Self {
        Self {
            delay_ms: step.delay_ms,
            files: Vec::new(),
            envelope: step.envelope,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Content of the fake project
// ---------------------------------------------------------------------------------------------

/// The landing page the demo "writes".
pub const INDEX_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Skyline - cities you can see think</title>
  <link rel="stylesheet" href="styles.css">
</head>
<body>
  <header class="nav">
    <a class="logo" href="#">Skyline</a>
    <nav>
      <a href="#features">Features</a>
      <a href="#pricing">Pricing</a>
      <a class="cta" href="#start">Get started</a>
    </nav>
  </header>

  <main>
    <section class="hero">
      <h1>Build a city in one prompt.</h1>
      <p class="lede">Describe a skyline. Watch every block rise in real time.</p>
      <button id="launch" class="cta big">Launch the demo</button>
      <p class="counter"><span id="blocks">0</span> blocks placed</p>
    </section>

    <section id="features" class="grid">
      <article>
        <h2>Live</h2>
        <p>Every tool call streams straight into the viewport.</p>
      </article>
      <article>
        <h2>Light</h2>
        <p>Native renderer. No browser, no Electron, tiny memory.</p>
      </article>
      <article>
        <h2>Local</h2>
        <p>Nothing leaves your machine. Ever.</p>
      </article>
    </section>
  </main>

  <script src="app.js"></script>
</body>
</html>
"##;

/// The stylesheet the demo "writes".
pub const STYLES_CSS: &str = r##":root {
  --bg: #0b0f17;
  --panel: #131a26;
  --text: #e6edf7;
  --muted: #8b98ad;
  --accent: #ff8c1a;
  --radius: 14px;
}

* { box-sizing: border-box; }

body {
  margin: 0;
  font: 16px/1.6 system-ui, -apple-system, "Segoe UI", sans-serif;
  background: radial-gradient(1200px 600px at 70% -10%, #1d2a44, var(--bg));
  color: var(--text);
}

.nav {
  display: flex;
  justify-content: space-between;
  align-items: center;
  padding: 20px 48px;
}

.nav a { color: var(--muted); margin-left: 24px; text-decoration: none; }
.logo { font-weight: 800; color: var(--text) !important; margin: 0 !important; }

.hero {
  max-width: 880px;
  margin: 96px auto 64px;
  text-align: center;
}

.hero h1 {
  font-size: clamp(40px, 6vw, 72px);
  line-height: 1.05;
  letter-spacing: -0.03em;
  margin: 0 0 16px;
}

.lede { color: var(--muted); font-size: 20px; }

.cta {
  background: var(--accent);
  color: #10131a !important;
  border: 0;
  border-radius: 999px;
  padding: 8px 18px;
  font-weight: 700;
}

.cta.big { font-size: 18px; padding: 14px 32px; cursor: pointer; }

.grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
  gap: 20px;
  max-width: 1040px;
  margin: 0 auto 96px;
  padding: 0 24px;
}

.grid article {
  background: var(--panel);
  border-radius: var(--radius);
  padding: 24px;
}
"##;

/// The script the demo "writes".
pub const APP_JS: &str = r##"// Skyline landing page: a tiny counter that pretends to build a city.
const counter = document.getElementById("blocks");
const button = document.getElementById("launch");

let placed = 0;
let timer = null;

export function step(current, target) {
  const remaining = target - current;
  return current + Math.max(1, Math.ceil(remaining / 12));
}

function tick(target) {
  placed = step(placed, target);
  counter.textContent = placed.toLocaleString();
  if (placed >= target) {
    clearInterval(timer);
    button.disabled = false;
    button.textContent = "Build another";
  }
}

button?.addEventListener("click", () => {
  placed = 0;
  button.disabled = true;
  button.textContent = "Building...";
  clearInterval(timer);
  timer = setInterval(() => tick(1200), 40);
});
"##;

const EDIT_OLD: &str = "<h1>Build a city in one prompt.</h1>";
const EDIT_NEW: &str = "<h1>Watch Claude build a city.</h1>";

const NPM_TEST_STDOUT: &str = "\n> skyline@0.1.0 test\n> node --test\n\nTAP version 13\n# Subtest: step() always makes progress\nok 1 - step() always makes progress\n  ---\n  duration_ms: 0.84\n  ...\n# Subtest: step() never overshoots the target\nok 2 - step() never overshoots the target\n  ---\n  duration_ms: 0.31\n  ...\n# Subtest: hero copy renders\nok 3 - hero copy renders\n  ---\n  duration_ms: 2.12\n  ...\n1..3\n# tests 3\n# suites 0\n# pass 3\n# fail 0\n# cancelled 0\n# skipped 0\n# todo 0\n# duration_ms 64.5\n";

const GIT_LOG_STDOUT: &str =
    "3f2a9c1 Add hero section\n8be41d0 Scaffold landing page\n1c07e55 Initial commit\n";

const PACKAGE_JSON: &str = "{\n  \"name\": \"skyline\",\n  \"version\": \"0.1.0\",\n  \"type\": \"module\",\n  \"scripts\": {\n    \"test\": \"node --test\"\n  }\n}\n";

const README_MD: &str = "# Skyline\n\nA landing page for a city builder.\n\n- `index.html`: the page\n- `styles.css`: dark theme\n- `app.js`: block counter\n";

const FINAL_MESSAGE: [&str; 3] = [
    "Done. Here's what I built:\n\n",
    "- **Landing page**: `index.html`, `styles.css` and `app.js` with a dark theme, a hero, three feature cards and an animated block counter.\n- **Tests**: `npm test` passes (3/3).\n",
    "- **City**: a small downtown in the 3D viewport: 25 towers, a row of houses, an L-shaped block, a glass landmark and a park, lit by a low sun.\n\nWant me to add a pricing section next?\n",
];

// ---------------------------------------------------------------------------------------------
// Payload builders
// ---------------------------------------------------------------------------------------------

/// Builds the Claude Code hook payloads of one fake session.
struct FakeSession {
    id: String,
    cwd: String,
    transcript: String,
    next_tool: u32,
}

/// A subagent context for tool calls made inside a subagent.
#[derive(Clone, Copy)]
struct Agent<'a> {
    id: &'a str,
    kind: &'a str,
}

impl FakeSession {
    fn new(opts: &DemoOptions) -> Self {
        let transcript = std::env::temp_dir()
            .join("glassbox-demo")
            .join(format!("{}.jsonl", opts.session_id));
        Self {
            id: opts.session_id.clone(),
            cwd: opts.cwd.to_string_lossy().into_owned(),
            transcript: transcript.to_string_lossy().into_owned(),
            next_tool: 1,
        }
    }

    fn file(&self, rel: &str) -> String {
        Path::new(&self.cwd)
            .join(rel)
            .to_string_lossy()
            .into_owned()
    }

    fn payload(&self, event: &str, agent: Option<Agent<'_>>, extra: Value) -> Value {
        let mut p = json!({
            "session_id": self.id,
            "transcript_path": self.transcript,
            "cwd": self.cwd,
            "permission_mode": "acceptEdits",
            "hook_event_name": event,
        });
        if let (Some(a), Some(obj)) = (agent, p.as_object_mut()) {
            obj.insert("agent_id".into(), json!(a.id));
            obj.insert("agent_type".into(), json!(a.kind));
        }
        if let (Some(obj), Value::Object(extra)) = (p.as_object_mut(), extra) {
            for (k, v) in extra {
                obj.insert(k, v);
            }
        }
        p
    }

    fn tool_id(&mut self) -> String {
        let id = format!("toolu_demo_{:04}", self.next_tool);
        self.next_tool += 1;
        id
    }
}

fn hook_env(payload: Value) -> Envelope {
    Envelope::new(Source::Demo, payload)
}

fn mcp_env(tool: &str, arguments: Value) -> Envelope {
    let payload = McpToolPayload {
        tool: tool.to_string(),
        arguments,
    };
    let mut env = Envelope::new(
        Source::Demo,
        serde_json::to_value(payload).unwrap_or(Value::Null),
    );
    env.server = Some(DEMO_CLIENT.to_string());
    env
}

/// Accumulates steps.
struct Script {
    steps: Vec<Step>,
}

impl Script {
    fn new() -> Self {
        Self { steps: Vec::new() }
    }

    fn push(&mut self, delay_ms: u64, envelope: Envelope) {
        self.steps.push(Step {
            delay_ms,
            files: Vec::new(),
            envelope,
        });
    }

    fn hook(&mut self, delay_ms: u64, payload: Value) {
        self.push(delay_ms, hook_env(payload));
    }

    fn mcp(&mut self, delay_ms: u64, tool: &str, arguments: Value) {
        self.push(delay_ms, mcp_env(tool, arguments));
    }

    fn note(&mut self, delay_ms: u64, text: &str, level: &str) {
        self.mcp(
            delay_ms,
            TOOL_STATUS_NOTE,
            json!({"text": text, "level": level}),
        );
    }

    /// A complete tool call: PreToolUse, a pause of `work_ms`, PostToolUse.
    /// `timing` is (delay before PreToolUse, time until PostToolUse) in ms.
    fn tool(
        &mut self,
        s: &mut FakeSession,
        agent: Option<Agent<'_>>,
        tool: &str,
        input: Value,
        response: Value,
        timing: (u64, u64),
    ) {
        let (delay_ms, work_ms) = timing;
        let id = s.tool_id();
        let pre = s.payload(
            "PreToolUse",
            agent,
            json!({"tool_name": tool, "tool_input": input, "tool_use_id": id}),
        );
        self.hook(delay_ms, pre);
        let post = s.payload(
            "PostToolUse",
            agent,
            json!({"tool_name": tool, "tool_input": input, "tool_response": response, "tool_use_id": id}),
        );
        self.hook(work_ms, post);
    }
}

/// Time a file "takes to write" so the code panel's typing replay has room to play.
fn typing_ms(content: &str) -> u64 {
    let chars = u64::try_from(content.chars().count()).unwrap_or(u64::MAX);
    chars.saturating_mul(2).saturating_add(700).min(4_000)
}

fn write_call(script: &mut Script, s: &mut FakeSession, delay_ms: u64, rel: &str, content: &str) {
    let path = s.file(rel);
    script.tool(
        s,
        None,
        "Write",
        json!({"file_path": path, "content": content}),
        json!({"type": "create", "filePath": path, "content": content, "structuredPatch": []}),
        (delay_ms, typing_ms(content)),
    );
}

// ---------------------------------------------------------------------------------------------
// Scenes
// ---------------------------------------------------------------------------------------------

/// Deterministic pseudo-random value in 0..1 (no RNG dependency, same city every run).
fn hash01(i: u32, salt: u32) -> f32 {
    let mut x = i.wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    x = x.wrapping_mul(0x297A_2D39);
    x ^= x >> 15;
    // Use the top 24 bits for an exact f32.
    (x >> 8) as f32 / (1u32 << 24) as f32
}

fn heights(n: u32, min: f32, max: f32, salt: u32) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let t = hash01(i, salt);
            // Bias towards shorter buildings with a few tall ones.
            let v = min + (max - min) * t * t;
            (v * 10.0).round() / 10.0
        })
        .collect()
}

/// The `scene_apply` batches that build the demo city, in order.
pub fn city_batches() -> Vec<Value> {
    let warm = [
        "#e9c46a", "#f4a261", "#e76f51", "#d4a373", "#cdb4db", "#f1faee",
    ];
    let glass = ["#8ecae6", "#219ebc", "#a8dadc", "#90e0ef", "#bde0fe"];
    vec![
        // 1. Clean slate, ground, streets and a park.
        json!([
            {"op": "clear"},
            {"op": "grid", "size": 60, "spacing": 4, "visible": true},
            {"op": "camera", "target": [0, 0, 0], "distance": 150, "yaw_deg": 30, "pitch_deg": 38},
            {"op": "add", "id": "ground", "shape": {"kind": "plane", "size": [96, 96]}, "color": "#1b2230", "tag": "base"},
            {"op": "add", "id": "road-x", "shape": {"kind": "box", "size": [96, 0.06, 5]}, "color": "#2c3442", "tag": "base"},
            {"op": "add", "id": "road-z", "shape": {"kind": "box", "size": [5, 0.06, 96]}, "color": "#2c3442", "tag": "base"},
            {"op": "add", "id": "park", "shape": {"kind": "box", "size": [26, 0.15, 18]}, "position": [-24, 0, 33], "color": "grass", "tag": "base"},
            {"op": "add", "id": "pond", "shape": {"kind": "cylinder", "radius": 4, "height": 0.2, "segments": 32}, "position": [-30, 0, 33], "color": "water", "opacity": 0.85, "tag": "base"}
        ]),
        // 2. Downtown: a 4x4 block of warm towers of varied height.
        json!([
            {"op": "array", "id": "downtown", "shape": {"kind": "box", "size": [5, 1, 5]},
             "count": [4, 1, 4], "spacing": [8, 0, 8], "origin": [-38, 0, -38],
             "heights": heights(16, 4.0, 30.0, 7), "colors": warm, "tag": "towers"}
        ]),
        // 3. Financial district: glass towers.
        json!([
            {"op": "array", "id": "glass", "shape": {"kind": "box", "size": [6, 1, 6]},
             "count": [3, 1, 3], "spacing": [10, 0, 10], "origin": [14, 0, -38],
             "heights": heights(9, 12.0, 42.0, 11), "colors": glass,
             "emissive": 0.15, "opacity": 0.92, "tag": "towers"},
            {"op": "array", "id": "houses", "shape": {"kind": "box", "size": [4, 1, 4]},
             "count": [5, 1, 1], "spacing": [7, 0, 0], "origin": [-38, 0, 14],
             "heights": [3, 4, 3.5, 5, 3], "colors": ["#f1faee", "#e9c46a", "#f4a261"], "tag": "houses"}
        ]),
        // 4. An L-shaped mid-rise, extruded from its footprint.
        json!([
            {"op": "add", "id": "l-block",
             "shape": {"kind": "extrude", "points": [[0, 0], [16, 0], [16, 6], [6, 6], [6, 16], [0, 16]], "height": 14},
             "position": [10, 0, 10], "color": "concrete", "tag": "landmarks"},
            {"op": "add", "id": "l-roof", "shape": {"kind": "box", "size": [4, 2, 4]}, "position": [13, 14, 13], "color": "#ff8c1a", "emissive": 0.6, "tag": "landmarks"}
        ]),
        // 5. The landmark: a tall glass cylinder.
        json!([
            {"op": "add", "id": "landmark",
             "shape": {"kind": "cylinder", "radius": 4, "height": 46, "segments": 40},
             "position": [32, 0, 30], "color": "#9ad1ff", "emissive": 0.25, "opacity": 0.9, "tag": "landmarks"},
            {"op": "add", "id": "landmark-base", "shape": {"kind": "cylinder", "radius": 6, "height": 3, "segments": 40},
             "position": [32, 0, 30], "color": "concrete", "tag": "landmarks"}
        ]),
        // 6. Lighting: a low volumetric sun and a warm plaza light.
        json!([
            {"op": "light", "id": "sun", "kind": "sun", "position": [-60, 80, -40], "direction": [0.55, -0.7, 0.45],
             "color": "#ffd7a0", "intensity": 2.5, "volumetric": true},
            {"op": "light", "id": "plaza", "kind": "point", "position": [0, 6, 0], "color": "orange", "intensity": 1.5},
            {"op": "update", "id": "landmark", "scale": [1, 1.15, 1], "emissive": 0.4}
        ]),
        // 7. Pick a tower and frame everything.
        json!([
            {"op": "select", "ids": ["downtown/5"]},
            {"op": "camera", "fit_all": true, "yaw_deg": 38, "pitch_deg": 30}
        ]),
    ]
}

fn scene(script: &mut Script, delay_ms: u64, ops: Value) {
    script.mcp(delay_ms, TOOL_SCENE_APPLY, json!({"ops": ops}));
}

// ---------------------------------------------------------------------------------------------
// Timeline
// ---------------------------------------------------------------------------------------------

fn session_start(script: &mut Script, s: &FakeSession, prompt: &str) {
    script.hook(
        0,
        s.payload(
            "SessionStart",
            None,
            json!({"source": "startup", "model": "claude-opus-4-5"}),
        ),
    );
    script.hook(
        700,
        s.payload("UserPromptSubmit", None, json!({"prompt": prompt})),
    );
}

fn explore_subagent(script: &mut Script, s: &mut FakeSession, agent_id: &str, delay_ms: u64) {
    let task_id = s.tool_id();
    let task_input = json!({
        "description": "Survey the project",
        "prompt": "List the files in this project, read package.json and README.md, and find TODOs.",
        "subagent_type": "Explore"
    });
    script.hook(
        delay_ms,
        s.payload(
            "PreToolUse",
            None,
            json!({"tool_name": "Task", "tool_input": task_input, "tool_use_id": task_id}),
        ),
    );
    script.hook(
        250,
        s.payload(
            "SubagentStart",
            None,
            json!({"agent_id": agent_id, "agent_type": "Explore"}),
        ),
    );
    let a = Some(Agent {
        id: agent_id,
        kind: "Explore",
    });
    let pkg = s.file("package.json");
    script.tool(s, a, "Read", json!({"file_path": pkg}), json!({"type": "text", "file": {"filePath": pkg, "content": PACKAGE_JSON, "numLines": 8, "startLine": 1, "totalLines": 8}}), (400, 350));
    let readme = s.file("README.md");
    script.tool(s, a, "Read", json!({"file_path": readme}), json!({"type": "text", "file": {"filePath": readme, "content": README_MD, "numLines": 7, "startLine": 1, "totalLines": 7}}), (250, 300));
    let cwd = s.cwd.clone();
    script.tool(
        s,
        a,
        "Grep",
        json!({"pattern": "TODO|FIXME", "path": cwd, "output_mode": "files_with_matches"}),
        json!({"mode": "files_with_matches", "filenames": [], "numFiles": 0}),
        (250, 450),
    );
    script.tool(
        s,
        a,
        "Glob",
        json!({"pattern": "**/*.{html,css,js}"}),
        json!({"filenames": [], "numFiles": 0, "truncated": false, "durationMs": 4}),
        (200, 300),
    );
    let summary = "The project is empty apart from package.json (node --test) and a README describing index.html, styles.css and app.js. No TODOs.";
    script.hook(
        300,
        s.payload(
            "SubagentStop",
            None,
            json!({
                "stop_hook_active": false,
                "agent_id": agent_id,
                "agent_type": "Explore",
                "agent_transcript_path": s.transcript.replace(".jsonl", &format!("/subagents/{agent_id}.jsonl")),
                "last_assistant_message": summary
            }),
        ),
    );
    script.hook(
        150,
        s.payload(
            "PostToolUse",
            None,
            json!({"tool_name": "Task", "tool_input": task_input, "tool_use_id": task_id,
                   "tool_response": agent_result(agent_id, &task_input, summary, 4)}),
        ),
    );
}

/// An `Agent` / `Task` call's `tool_response` as Claude Code reports it: the subagent's id
/// (which links the subagent to the call), its final text and totals.
fn agent_result(agent_id: &str, input: &Value, text: &str, tools: u32) -> Value {
    json!({
        "status": "completed",
        "prompt": input["prompt"],
        "agentId": agent_id,
        "content": [{"type": "text", "text": text}],
        "totalDurationMs": 9_840,
        "totalTokens": 18_412,
        "totalToolUseCount": tools,
        "usage": {"input_tokens": 12, "output_tokens": 806, "cache_read_input_tokens": 17_594}
    })
}

/// One `WebSearch` result object, as the live hook reports it.
fn search_result(query: &str, links: &[(&str, &str)], summary: &str, seconds: f64) -> Value {
    let content: Vec<Value> = links
        .iter()
        .map(|(title, url)| json!({"title": title, "url": url}))
        .collect();
    json!({
        "query": query,
        "results": [{"tool_use_id": "srvtoolu_demo", "content": content}, summary],
        "durationSeconds": seconds,
        "searchCount": 1
    })
}

/// One `WebFetch` result object, as the live hook reports it.
fn fetch_result(url: &str, bytes: u64, ms: u64, answer: &str) -> Value {
    json!({"bytes": bytes, "code": 200, "codeText": "OK", "result": answer, "durationMs": ms, "url": url})
}

const RESEARCH_QUESTION: &str = "How should the block counter animate for people who prefer reduced motion, and how do screen readers hear it?";

const RESEARCH_SUMMARY: &str = "- **Reduced motion**: check `prefers-reduced-motion: reduce` and jump straight to the final number; keep a short fade at most.\n- **Animation loop**: drive the counter with `requestAnimationFrame` and an easing curve instead of `setInterval`; it pauses in background tabs.\n- **Screen readers**: put the count in an `aria-live=\"polite\"` region and announce only the final value, not every tick.\n- One reference (a 2019 article on counters) is gone (404); the other three agree.";

/// A research subagent: three web searches and four page reads (one fails), each with
/// realistic, invented results.
fn research_subagent(script: &mut Script, s: &mut FakeSession, agent_id: &str, delay_ms: u64) {
    let task_id = s.tool_id();
    let task_input = json!({
        "description": "Research counter animation",
        "prompt": RESEARCH_QUESTION,
        "subagent_type": "general-purpose"
    });
    script.hook(
        delay_ms,
        s.payload(
            "PreToolUse",
            None,
            json!({"tool_name": "Agent", "tool_input": task_input, "tool_use_id": task_id}),
        ),
    );
    script.hook(
        250,
        s.payload(
            "SubagentStart",
            None,
            json!({"agent_id": agent_id, "agent_type": "general-purpose"}),
        ),
    );
    let a = Some(Agent {
        id: agent_id,
        kind: "general-purpose",
    });

    let q1 = "prefers-reduced-motion number counter animation";
    script.tool(
        s,
        a,
        "WebSearch",
        json!({"query": q1}),
        search_result(
            q1,
            &[
                ("prefers-reduced-motion - CSS media feature reference", "https://docs.example.org/css/media/prefers-reduced-motion"),
                ("Designing with reduced motion in mind", "https://a11yweekly.example.com/posts/designing-reduced-motion"),
                ("Animated counters that respect user settings", "https://blog.example.net/2024/animated-counters"),
                ("Reduced motion: a practical checklist", "https://uxnotes.example.com/reduced-motion-checklist"),
                ("Stack Exchange: disable count-up animation for reduced motion", "https://qa.example.com/questions/41822/count-up-reduced-motion"),
            ],
            "Sites honour `prefers-reduced-motion: reduce` by skipping the count-up and showing the final value right away. The media query can be read in JavaScript with `matchMedia`, and the change event lets a page react when the setting changes.",
            3.1,
        ),
        (500, 2_600),
    );
    let u1 = "https://docs.example.org/css/media/prefers-reduced-motion";
    script.tool(
        s,
        a,
        "WebFetch",
        json!({"url": u1, "prompt": "How do I detect reduced motion from JavaScript, and what should an animation do instead?"}),
        fetch_result(u1, 48_213, 1_420, "Use `window.matchMedia('(prefers-reduced-motion: reduce)')`. When it matches, **remove or shorten** non-essential motion: skip the animation and render the end state. Listen for the `change` event so the page follows the setting live.\n\n```js\nconst reduce = matchMedia('(prefers-reduced-motion: reduce)');\nif (reduce.matches) showFinal();\n```"),
        (350, 1_700),
    );

    let q2 = "requestAnimationFrame vs setInterval count up easing";
    script.tool(
        s,
        a,
        "WebSearch",
        json!({"query": q2}),
        search_result(
            q2,
            &[
                ("Timing animations with requestAnimationFrame", "https://docs.example.org/api/window/requestAnimationFrame"),
                ("Why your setInterval animation stutters", "https://perf.example.net/articles/setinterval-stutter"),
                ("Easing functions cheat sheet", "https://easings.example.com/"),
                ("Count-up numbers in 20 lines", "https://blog.example.net/2019/count-up-numbers"),
            ],
            "`requestAnimationFrame` syncs updates with the display refresh and pauses in hidden tabs, so it avoids the drift and wasted work of `setInterval`. Count-ups usually compute the value from elapsed time with an ease-out curve.",
            2.4,
        ),
        (450, 2_200),
    );
    let u2 = "https://perf.example.net/articles/setinterval-stutter";
    script.tool(
        s,
        a,
        "WebFetch",
        json!({"url": u2, "prompt": "Why does setInterval stutter for animations, and what is the fix?"}),
        fetch_result(u2, 31_904, 1_130, "Timers are not aligned with frames: callbacks drift and can fire twice in one frame or skip one. Compute progress from `performance.now()` inside `requestAnimationFrame`, so a late frame still lands on the right value."),
        (350, 1_400),
    );
    // A reference that no longer exists: the fetch fails.
    let u3 = "https://blog.example.net/2019/count-up-numbers";
    let fetch3 = json!({"url": u3, "prompt": "What easing does the count-up use?"});
    let fail_id = s.tool_id();
    script.hook(
        300,
        s.payload(
            "PreToolUse",
            a,
            json!({"tool_name": "WebFetch", "tool_input": fetch3, "tool_use_id": fail_id}),
        ),
    );
    script.hook(
        900,
        s.payload(
            "PostToolUseFailure",
            a,
            json!({"tool_name": "WebFetch", "tool_input": fetch3, "tool_use_id": fail_id,
                   "error": "Request failed with status code 404", "is_interrupt": false}),
        ),
    );

    let q3 = "aria-live polite animated number screen reader";
    script.tool(
        s,
        a,
        "WebSearch",
        json!({"query": q3}),
        search_result(
            q3,
            &[
                ("ARIA live regions", "https://docs.example.org/accessibility/aria/live-regions"),
                ("Announcing changing numbers without the noise", "https://a11yweekly.example.com/posts/announcing-numbers"),
                ("Live region pitfalls", "https://uxnotes.example.com/live-region-pitfalls"),
            ],
            "Put the number in a polite live region and update the announced text only when the animation ends; announcing every frame floods screen readers.",
            2.0,
        ),
        (500, 2_000),
    );
    let u4 = "https://a11yweekly.example.com/posts/announcing-numbers";
    script.tool(
        s,
        a,
        "WebFetch",
        json!({"url": u4, "prompt": "How should a count-up be announced to screen readers?"}),
        fetch_result(u4, 22_317, 980, "Keep the animated digits `aria-hidden` and put a visually hidden copy with the **final** value in an `aria-live=\"polite\"` region. Update it once, when the count finishes."),
        (350, 1_300),
    );

    script.hook(
        400,
        s.payload(
            "SubagentStop",
            None,
            json!({
                "stop_hook_active": false,
                "agent_id": agent_id,
                "agent_type": "general-purpose",
                "agent_transcript_path": s.transcript.replace(".jsonl", &format!("/subagents/{agent_id}.jsonl")),
                "last_assistant_message": RESEARCH_SUMMARY
            }),
        ),
    );
    script.hook(
        150,
        s.payload(
            "PostToolUse",
            None,
            json!({"tool_name": "Agent", "tool_input": task_input, "tool_use_id": task_id,
                   "tool_response": agent_result(agent_id, &task_input, RESEARCH_SUMMARY, 7)}),
        ),
    );
}

/// The end of the research scenario: Claude reports what the research found.
fn research_wrap_up(script: &mut Script, s: &FakeSession) {
    let message_id = format!("{}-msg-research", s.id);
    let turn_id = format!("{}-turn-research", s.id);
    let parts = [
        "Here's what the research found:\n\n",
        RESEARCH_SUMMARY,
        "\n\nWant me to update `app.js` to follow it?\n",
    ];
    for (i, delta) in parts.iter().enumerate() {
        script.hook(
            if i == 0 { 600 } else { 400 },
            s.payload(
                "MessageDisplay",
                None,
                json!({"turn_id": turn_id, "message_id": message_id, "index": i, "final": i + 1 == parts.len(), "delta": delta}),
            ),
        );
    }
    script.hook(
        400,
        s.payload(
            "Stop",
            None,
            json!({"stop_hook_active": false, "last_assistant_message": parts.concat()}),
        ),
    );
}

/// A Bash call that waits on a permission prompt (PreToolUse, PermissionRequest, then the user's
/// approval and PostToolUse), so the run state shows "needs you" before the tool runs.
fn permission_call(script: &mut Script, s: &mut FakeSession, delay_ms: u64) {
    let id = s.tool_id();
    let input = json!({"command": "git log --oneline -3", "description": "Show recent commits"});
    script.hook(
        delay_ms,
        s.payload(
            "PreToolUse",
            None,
            json!({"tool_name": "Bash", "tool_input": input, "tool_use_id": id}),
        ),
    );
    script.hook(
        150,
        s.payload(
            "PermissionRequest",
            None,
            json!({"tool_name": "Bash", "tool_input": input, "permission_suggestions": []}),
        ),
    );
    script.hook(
        2_200,
        s.payload(
            "PostToolUse",
            None,
            json!({"tool_name": "Bash", "tool_input": input, "tool_use_id": id,
                   "tool_response": {"stdout": GIT_LOG_STDOUT, "stderr": "", "interrupted": false, "isImage": false}}),
        ),
    );
}

fn edit_and_test(script: &mut Script, s: &mut FakeSession) {
    let index = s.file("index.html");
    script.tool(s, None, "Edit", json!({"file_path": index, "old_string": EDIT_OLD, "new_string": EDIT_NEW, "replace_all": false}), json!({"filePath": index, "oldString": EDIT_OLD, "newString": EDIT_NEW, "originalFile": INDEX_HTML,
               "structuredPatch": [{"oldStart": 21, "oldLines": 1, "newStart": 21, "newLines": 1,
                                    "lines": [format!("-      {EDIT_OLD}"), format!("+      {EDIT_NEW}")]}],
               "userModified": false, "replaceAll": false}), (700, 900));
    script.tool(
        s,
        None,
        "Bash",
        json!({"command": "npm test", "description": "Run the test suite"}),
        json!({"stdout": NPM_TEST_STDOUT, "stderr": "", "interrupted": false, "isImage": false}),
        (600, 1_600),
    );
}

fn wrap_up(script: &mut Script, s: &FakeSession) {
    let message_id = format!("{}-msg-final", s.id);
    let turn_id = format!("{}-turn-1", s.id);
    let n = FINAL_MESSAGE.len();
    for (i, delta) in FINAL_MESSAGE.iter().enumerate() {
        script.hook(
            if i == 0 { 700 } else { 450 },
            s.payload(
                "MessageDisplay",
                None,
                json!({"turn_id": turn_id, "message_id": message_id, "index": i, "final": i + 1 == n, "delta": delta}),
            ),
        );
    }
    let last: String = FINAL_MESSAGE.concat();
    script.hook(
        400,
        s.payload(
            "Stop",
            None,
            json!({"stop_hook_active": false, "last_assistant_message": last}),
        ),
    );
    script.hook(
        900,
        s.payload(
            "Notification",
            None,
            json!({"message": "Claude is waiting for your input", "notification_type": "idle_prompt"}),
        ),
    );
}

fn preview_step(script: &mut Script, root: &Path) {
    let files = [
        ("index.html", INDEX_HTML.replacen(EDIT_OLD, EDIT_NEW, 1)),
        ("styles.css", STYLES_CSS.to_string()),
        ("app.js", APP_JS.to_string()),
    ];
    let args = json!({
        "files": files.iter().map(|(p, c)| json!({"path": p, "content": c})).collect::<Vec<_>>(),
        "project": DEMO_PREVIEW_PROJECT,
        "entry": "index.html",
        "_root": root.to_string_lossy(),
        "_open": true
    });
    script.steps.push(Step {
        delay_ms: 600,
        files: files
            .iter()
            .map(|(p, c)| (root.join(p), c.clone()))
            .collect(),
        envelope: mcp_env(TOOL_PREVIEW_WRITE, args),
    });
}

/// Builds the whole scripted timeline for `opts`.
pub fn build_timeline(opts: &DemoOptions) -> Vec<Step> {
    let mut script = Script::new();
    let mut s = FakeSession::new(opts);
    let city = city_batches();
    let mut city_iter = city.into_iter();
    let mut next_city = |script: &mut Script, delay_ms: u64| {
        if let Some(ops) = city_iter.next() {
            scene(script, delay_ms, ops);
        }
    };
    let notes = [
        "Laying out the street grid",
        "Raising downtown",
        "Adding the financial district",
        "Extruding the L-block",
        "Topping out the landmark",
        "Setting the sun",
    ];

    match opts.scenario {
        Scenario::All => {
            session_start(&mut script, &s, "Build a landing page and a tiny city");
            explore_subagent(&mut script, &mut s, "agent-explore-1", 900);
            research_subagent(&mut script, &mut s, "agent-research-1", 600);
            script.note(500, notes[0], "info");
            next_city(&mut script, 200);
            write_call(&mut script, &mut s, 400, "index.html", INDEX_HTML);
            script.note(300, notes[1], "info");
            next_city(&mut script, 150);
            write_call(&mut script, &mut s, 500, "styles.css", STYLES_CSS);
            script.note(300, notes[2], "info");
            next_city(&mut script, 150);
            write_call(&mut script, &mut s, 500, "app.js", APP_JS);
            script.note(300, notes[3], "info");
            next_city(&mut script, 150);
            script.note(900, notes[4], "info");
            next_city(&mut script, 150);
            edit_and_test(&mut script, &mut s);
            script.note(400, notes[5], "info");
            next_city(&mut script, 150);
            next_city(&mut script, 1_200);
            if let Some(root) = &opts.preview_root {
                preview_step(&mut script, root);
            }
            script.note(300, "City block complete: 32 buildings", "success");
            wrap_up(&mut script, &s);
            chats::chats(&mut script, opts);
        }
        Scenario::Code => {
            session_start(
                &mut script,
                &s,
                "Build a landing page for Skyline and make sure the tests pass",
            );
            write_call(&mut script, &mut s, 1_000, "index.html", INDEX_HTML);
            write_call(&mut script, &mut s, 600, "styles.css", STYLES_CSS);
            write_call(&mut script, &mut s, 600, "app.js", APP_JS);
            edit_and_test(&mut script, &mut s);
            if let Some(root) = &opts.preview_root {
                preview_step(&mut script, root);
            }
            wrap_up(&mut script, &s);
        }
        Scenario::City => {
            for (i, note) in notes.iter().enumerate() {
                script.note(if i == 0 { 0 } else { 900 }, note, "info");
                next_city(&mut script, 250);
            }
            next_city(&mut script, 1_000);
            script.note(500, "City block complete: 32 buildings", "success");
        }
        Scenario::Agents => {
            session_start(&mut script, &s, "Survey this repo before we start");
            explore_subagent(&mut script, &mut s, "agent-explore-1", 900);
            permission_call(&mut script, &mut s, 500);
            explore_subagent(&mut script, &mut s, "agent-explore-2", 600);
            script.hook(
                600,
                s.payload(
                    "Stop",
                    None,
                    json!({"stop_hook_active": false, "last_assistant_message": "Survey complete."}),
                ),
            );
        }
        Scenario::Research => {
            session_start(&mut script, &s, RESEARCH_QUESTION);
            research_subagent(&mut script, &mut s, "agent-research-1", 900);
            research_wrap_up(&mut script, &s);
        }
        Scenario::Chats => chats::chats(&mut script, opts),
    }
    script.steps
}

// ---------------------------------------------------------------------------------------------
// Playback
// ---------------------------------------------------------------------------------------------

/// Speed multipliers outside this range are clamped.
pub const SPEED_RANGE: (f64, f64) = (0.1, 50.0);

/// Scales a scripted delay by `speed` (2.0 = twice as fast).
pub fn scaled_delay(delay_ms: u64, speed: f64) -> Duration {
    let speed = if speed.is_finite() {
        speed.clamp(SPEED_RANGE.0, SPEED_RANGE.1)
    } else {
        1.0
    };
    #[allow(clippy::cast_precision_loss)]
    let ms = delay_ms as f64 / speed;
    Duration::from_secs_f64(ms.max(0.0) / 1000.0)
}

/// Writes preview files for a step, creating directories.
fn write_step_files(files: &[(PathBuf, String)]) -> Result<()> {
    for (path, content) in files {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        std::fs::write(path, content)
            .with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(())
}

/// Most events [`play_stream_to`] sends a second: events are stamped at least a millisecond
/// apart, and the player never runs more than [`PACE_LEAD_MS`] ahead of its stamps. The app
/// takes envelopes into a bounded queue and drops what does not fit, so an unpaced replay could
/// lose events while the app is busy.
pub const MAX_EVENTS_PER_SEC: u64 = 1000;

/// How far (in milliseconds, so in events) the player may run ahead of the clock before it waits.
pub const PACE_LEAD_MS: u64 = 64;

/// Envelopes the app queues before it drops new ones (`glassbox-app`'s `ingest::ENVELOPE_QUEUE`).
pub const APP_QUEUE_ENVELOPES: usize = 8192;

/// Window over which [`PlayReport::burst`] counts the envelopes sent.
pub const BURST_WINDOW_MS: u64 = 30_000;

/// What [`play_stream_to`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayReport {
    /// Envelopes sent.
    pub sent: usize,
    /// The player had to wait to stay under [`MAX_EVENTS_PER_SEC`] (events came back to back).
    pub paced: bool,
    /// More than [`APP_QUEUE_ENVELOPES`] envelopes were sent within [`BURST_WINDOW_MS`]: more
    /// than the app's queue holds, so an app that stopped draining it for that long (a hidden
    /// or busy window) dropped some. Set whether or not the player had to wait.
    pub burst: bool,
}

/// Plays `steps` to `out` (one NDJSON line per envelope), sleeping between steps.
pub fn play_to(out: &mut impl Write, steps: &[Step], speed: f64, sleep: bool) -> Result<usize> {
    Ok(play_stream_to(out, steps.iter().cloned(), speed, sleep)?.sent)
}

/// Plays steps to `out` as they come from `steps` (one NDJSON line per envelope), sleeping
/// between steps when `sleep` is set; nothing is kept once sent. Envelopes are re-stamped with
/// the current time, at least a millisecond apart, and (when sleeping) at most
/// [`MAX_EVENTS_PER_SEC`] are sent a second. Each step is consumed: its envelope is re-stamped in
/// place, not copied.
pub fn play_stream_to(
    out: &mut impl Write,
    steps: impl IntoIterator<Item = Step>,
    speed: f64,
    sleep: bool,
) -> Result<PlayReport> {
    let mut report = PlayReport::default();
    let mut last_ts = 0u64;
    // Stamps of the envelopes sent within the last BURST_WINDOW_MS (at most one more than the
    // app's queue holds).
    let mut recent: VecDeque<u64> = VecDeque::new();
    for step in steps {
        let Step {
            delay_ms,
            files,
            envelope: mut env,
        } = step;
        if sleep {
            std::thread::sleep(scaled_delay(delay_ms, speed));
        }
        write_step_files(&files)?;
        // Re-stamp so the app sees real-time timestamps, at least a millisecond apart so that
        // events sent back to back (`--max-gap 0`) keep their order in time.
        let mut now = glassbox_core::now_ms();
        if sleep && last_ts > now.saturating_add(PACE_LEAD_MS) {
            // Back to back: let the clock catch up with the stamps.
            std::thread::sleep(Duration::from_millis(last_ts - now));
            now = glassbox_core::now_ms();
            report.paced = true;
        }
        env.ts_ms = now.max(last_ts.saturating_add(1));
        last_ts = env.ts_ms;
        out.write_all(&env.encode_line())
            .and_then(|()| out.flush())
            .context("the GlassBox app closed the connection")?;
        report.sent += 1;
        recent.push_back(last_ts);
        while recent
            .front()
            .is_some_and(|t| last_ts.saturating_sub(*t) >= BURST_WINDOW_MS)
        {
            recent.pop_front();
        }
        if recent.len() > APP_QUEUE_ENVELOPES {
            report.burst = true;
            recent.pop_front();
        }
    }
    Ok(report)
}

/// Plays `steps` to the running app over one IPC connection.
pub fn play(steps: &[Step], speed: f64) -> Result<usize> {
    if steps.is_empty() {
        bail!("nothing to play");
    }
    Ok(play_stream(steps.iter().cloned(), speed)?.sent)
}

/// Plays steps to the running app over one IPC connection as they come from `steps`.
pub fn play_stream(steps: impl IntoIterator<Item = Step>, speed: f64) -> Result<PlayReport> {
    let mut stream = glassbox_core::ipc::connect(Duration::from_secs(2))
        .context("cannot connect to the GlassBox app")?;
    play_stream_to(&mut stream, steps, speed, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::mcp_tools::{SceneApplyArgs, StatusNoteArgs};
    use glassbox_core::scene::SceneState;

    fn opts(s: Scenario) -> DemoOptions {
        let mut o = DemoOptions::new(s);
        o.session_id = "demo-test".into();
        o.cwd = PathBuf::from("/home/you/projects/skyline");
        o
    }

    #[test]
    fn city_builds_without_errors() {
        let mut scene = SceneState::new();
        let mut total_errors = Vec::new();
        for batch in city_batches() {
            let args: SceneApplyArgs =
                serde_json::from_value(json!({"ops": batch})).expect("valid scene ops");
            let summary = scene.apply_all(&args.ops, 0);
            total_errors.extend(summary.errors);
        }
        assert!(total_errors.is_empty(), "{total_errors:?}");
        assert!(scene.len() >= 30, "{}", scene.len());
        assert_eq!(scene.selection(), ["downtown/5"]);
        assert!(scene.lights().iter().any(|l| l.volumetric));
    }

    #[test]
    fn every_payload_is_well_formed() {
        for scenario in [
            Scenario::All,
            Scenario::Code,
            Scenario::City,
            Scenario::Agents,
            Scenario::Research,
            Scenario::Chats,
        ] {
            let steps = build_timeline(&opts(scenario));
            assert!(!steps.is_empty());
            for step in &steps {
                let env = &step.envelope;
                assert_eq!(env.src, Source::Demo);
                let p = &env.payload;
                if let Some(ev) = p.get("hook_event_name") {
                    assert!(ev.is_string());
                    // The main session, or one of the `chats` scenario's (`demo-test-chat-N`).
                    let session = p["session_id"].as_str().unwrap();
                    assert!(
                        session == "demo-test" || session.starts_with("demo-test-chat-"),
                        "{session}"
                    );
                    assert!(p.get("tool").is_none());
                } else {
                    let call: McpToolPayload =
                        serde_json::from_value(p.clone()).expect("tool payload");
                    match call.tool.as_str() {
                        TOOL_SCENE_APPLY => {
                            serde_json::from_value::<SceneApplyArgs>(call.arguments).unwrap();
                        }
                        TOOL_STATUS_NOTE => {
                            serde_json::from_value::<StatusNoteArgs>(call.arguments).unwrap();
                        }
                        other => panic!("unexpected tool {other}"),
                    }
                    assert_eq!(env.server.as_deref(), Some(DEMO_CLIENT));
                }
                // Every envelope round-trips through the wire format.
                Envelope::decode_line(&env.encode_line()).unwrap();
            }
        }
    }

    #[test]
    fn tool_calls_are_paired() {
        let steps = build_timeline(&opts(Scenario::All));
        let mut open = std::collections::HashMap::new();
        for step in &steps {
            let p = &step.envelope.payload;
            match p.get("hook_event_name").and_then(Value::as_str) {
                Some("PreToolUse") => {
                    open.insert(p["tool_use_id"].as_str().unwrap().to_string(), ());
                }
                Some("PostToolUse" | "PostToolUseFailure") => {
                    assert!(open.remove(p["tool_use_id"].as_str().unwrap()).is_some());
                }
                _ => {}
            }
        }
        assert!(open.is_empty());
        let events: Vec<&str> = steps
            .iter()
            .filter_map(|s| s.envelope.payload.get("hook_event_name")?.as_str())
            .collect();
        for needed in [
            "SessionStart",
            "UserPromptSubmit",
            "SubagentStart",
            "SubagentStop",
            "MessageDisplay",
            "Stop",
        ] {
            assert!(events.contains(&needed), "missing {needed}");
        }
        let writes = steps
            .iter()
            .filter(|s| {
                s.envelope.payload.get("hook_event_name") == Some(&json!("PreToolUse"))
                    && s.envelope.payload["tool_name"] == "Write"
            })
            .count();
        assert_eq!(writes, 3);
    }

    #[test]
    fn agents_scenario_asks_permission_and_stops() {
        let steps = build_timeline(&opts(Scenario::Agents));
        let events: Vec<&str> = steps
            .iter()
            .filter_map(|s| s.envelope.payload.get("hook_event_name")?.as_str())
            .collect();
        let ask = events.iter().position(|e| *e == "PermissionRequest");
        let stop = events.iter().rposition(|e| *e == "Stop");
        assert!(ask.is_some() && stop.is_some(), "{events:?}");
        assert!(ask < stop);
        assert_eq!(events.last(), Some(&"Stop"));
        let ask = &steps
            .iter()
            .find(|s| s.envelope.payload["hook_event_name"] == "PermissionRequest")
            .map(|s| &s.envelope.payload);
        assert!(ask.is_some_and(|p| p["tool_name"] == "Bash" && p["tool_input"].is_object()));
    }

    #[test]
    fn subagent_tools_carry_agent_id() {
        let steps = build_timeline(&opts(Scenario::Agents));
        let reads: Vec<&Value> = steps
            .iter()
            .map(|s| &s.envelope.payload)
            .filter(|p| p["tool_name"] == "Read")
            .collect();
        assert!(!reads.is_empty());
        assert!(reads.iter().all(|p| p["agent_type"] == "Explore"));
    }

    #[test]
    fn preview_is_augmented_per_contract() {
        let mut o = opts(Scenario::Code);
        o.preview_root = Some(PathBuf::from("/data/preview/demo"));
        let steps = build_timeline(&o);
        let step = steps
            .iter()
            .find(|s| s.envelope.payload["tool"] == TOOL_PREVIEW_WRITE)
            .expect("preview step");
        let args = &step.envelope.payload["arguments"];
        assert_eq!(args["_open"], true);
        assert_eq!(args["_root"], "/data/preview/demo");
        assert_eq!(args["files"].as_array().unwrap().len(), 3);
        assert_eq!(step.files.len(), 3);
        // Without the augmentation fields the arguments are valid preview_write arguments.
        let mut plain = args.clone();
        plain.as_object_mut().unwrap().remove("_root");
        plain.as_object_mut().unwrap().remove("_open");
        serde_json::from_value::<glassbox_core::mcp_tools::PreviewWriteArgs>(plain).unwrap();
        assert!(
            !build_timeline(&opts(Scenario::Code))
                .iter()
                .any(|s| s.envelope.payload["tool"] == TOOL_PREVIEW_WRITE)
        );
    }

    #[test]
    fn delays_scale_and_clamp() {
        assert_eq!(scaled_delay(1000, 2.0), Duration::from_millis(500));
        assert_eq!(scaled_delay(1000, 1000.0), Duration::from_millis(20));
        assert_eq!(scaled_delay(1000, f64::NAN), Duration::from_millis(1000));
        assert_eq!(scaled_delay(100, 0.0), Duration::from_millis(1000));
    }

    #[test]
    fn play_to_writes_ndjson() {
        let steps = build_timeline(&opts(Scenario::City));
        let mut buf = Vec::new();
        let n = play_to(&mut buf, &steps, 50.0, false).unwrap();
        assert_eq!(n, steps.len());
        let lines: Vec<&[u8]> = buf
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .collect();
        assert_eq!(lines.len(), n);
        let mut last = 0;
        for l in lines {
            let env = Envelope::decode_line(l).unwrap();
            assert!(env.ts_ms > last, "timestamps strictly increase");
            last = env.ts_ms;
        }
    }

    /// Steps with no pause between them are paced: the player waits rather than outrun the
    /// app's queue (only a lower bound on the time is checked).
    #[test]
    fn back_to_back_steps_are_paced() {
        let step = Step {
            delay_ms: 0,
            files: Vec::new(),
            envelope: Envelope::new(Source::Hook, json!({"hook_event_name": "Stop"})),
        };
        let n = 200;
        let started = std::time::Instant::now();
        let mut buf = Vec::new();
        let report = play_stream_to(&mut buf, std::iter::repeat_n(step, n), 1.0, true).unwrap();
        assert_eq!(report.sent, n);
        assert!(report.paced);
        // Stamps are a millisecond apart and the player runs at most PACE_LEAD_MS ahead of them:
        // 200 events take at least about 135 ms (100 ms leaves room for clock rounding).
        let floor = 100;
        assert!(
            started.elapsed() >= Duration::from_millis(floor),
            "{:?}",
            started.elapsed()
        );
        // Without sleeping (tests, `--print`) nothing waits.
        let mut buf = Vec::new();
        let step = Step {
            delay_ms: 0,
            files: Vec::new(),
            envelope: Envelope::new(Source::Hook, json!({})),
        };
        let report = play_stream_to(&mut buf, std::iter::repeat_n(step, n), 1.0, false).unwrap();
        assert!(!report.paced);
        assert!(!report.burst);
    }

    /// More envelopes than the app's queue holds within the burst window are reported, paced
    /// or not.
    #[test]
    fn bursts_past_the_app_queue_are_reported() {
        let step = Step {
            delay_ms: 0,
            files: Vec::new(),
            envelope: Envelope::new(Source::Hook, json!({})),
        };
        let mut sink = std::io::sink();
        let n = APP_QUEUE_ENVELOPES;
        let report =
            play_stream_to(&mut sink, std::iter::repeat_n(step.clone(), n), 1.0, false).unwrap();
        assert!(!report.burst);
        let report =
            play_stream_to(&mut sink, std::iter::repeat_n(step, n + 1), 1.0, false).unwrap();
        assert!(report.burst);
        assert!(!report.paced);
    }

    #[test]
    fn chats_scenario_turns_three_chats_on() {
        use glassbox_core::chat_cmd::ChatCmd;
        use glassbox_core::watch::{chat_command, needs_opt_in};
        let steps = build_timeline(&opts(Scenario::Chats));
        let mut sessions: Vec<&str> = Vec::new();
        for step in &steps {
            let p = &step.envelope.payload;
            let s = p["session_id"].as_str().unwrap();
            if !sessions.contains(&s) {
                // Each chat's first prompt is `/glassbox on`, after its SessionStart.
                sessions.push(s);
                assert_eq!(p["hook_event_name"], "SessionStart");
                let first_prompt = steps
                    .iter()
                    .find(|x| {
                        x.envelope.payload["session_id"] == s
                            && x.envelope.payload["hook_event_name"] == "UserPromptSubmit"
                    })
                    .unwrap();
                assert_eq!(chat_command(&first_prompt.envelope), Some((ChatCmd::On, s)));
            }
            // Demo chats are shown without opting in; their `/glassbox on` still takes the
            // command path.
            assert!(!needs_opt_in(&step.envelope));
        }
        assert_eq!(sessions.len(), 3);
        // Tool calls pair up and their ids are unique across chats.
        let mut open = std::collections::HashMap::new();
        for step in &steps {
            let p = &step.envelope.payload;
            match p["hook_event_name"].as_str() {
                Some("PreToolUse") => {
                    assert!(
                        open.insert(p["tool_use_id"].as_str().unwrap(), ())
                            .is_none()
                    );
                }
                Some("PostToolUse") => {
                    assert!(open.remove(p["tool_use_id"].as_str().unwrap()).is_some());
                }
                _ => {}
            }
        }
        assert!(open.is_empty());
        let tools: Vec<&str> = steps
            .iter()
            .filter(|s| s.envelope.payload["hook_event_name"] == "PreToolUse")
            .filter_map(|s| s.envelope.payload["tool_name"].as_str())
            .collect();
        assert!(
            tools.contains(&"WebSearch") && tools.contains(&"WebFetch"),
            "{tools:?}"
        );
        assert!(
            steps
                .iter()
                .any(|s| s.envelope.payload["hook_event_name"] == "PermissionRequest")
        );
        // Every chat ends its turn.
        for s in &sessions {
            let last = steps
                .iter()
                .rev()
                .find(|x| x.envelope.payload["session_id"] == *s)
                .unwrap();
            assert_eq!(last.envelope.payload["hook_event_name"], "Stop");
        }
        // `all` plays them too, after the main session, with ids that do not collide.
        let all = build_timeline(&opts(Scenario::All));
        assert!(
            all.iter()
                .any(|s| s.envelope.payload["session_id"] == "demo-test-chat-3")
        );
    }

    #[test]
    fn chats_scenario_feeds_three_watched_sessions() {
        use glassbox_core::model::{Model, RunState};
        use glassbox_core::normalize::Normalizer;
        let steps = build_timeline(&opts(Scenario::Chats));
        let mut n = Normalizer::new();
        let mut m = Model::default();
        let mut needs_you = false;
        for step in &steps {
            for ev in n.normalize(&step.envelope) {
                m.push(ev);
            }
            needs_you |= m
                .sessions()
                .values()
                .any(|s| matches!(s.state, RunState::NeedsYou { .. }));
        }
        assert_eq!(m.sessions().len(), 3);
        assert!(needs_you, "the docs-site chat waits on a permission prompt");
        assert!(m.sessions().values().all(|s| {
            s.transcript_path
                .as_deref()
                .is_some_and(|p| p.ends_with(".jsonl"))
        }));
    }

    #[test]
    fn heights_are_deterministic_and_bounded() {
        let a = heights(16, 4.0, 30.0, 7);
        assert_eq!(a, heights(16, 4.0, 30.0, 7));
        assert!(a.iter().all(|h| (4.0..=30.0).contains(h)));
        assert!(a.iter().any(|h| *h > 10.0));
    }

    /// The research scenario, normalised and folded into a model, gives the trail it promises:
    /// three searches and four reads by the research subagent, one failed, linked exactly to
    /// its `Agent` call.
    #[test]
    fn research_scenario_builds_a_trail() {
        use glassbox_core::model::Model;
        use glassbox_core::normalize::Normalizer;
        use glassbox_core::research::{StepKind, StepStatus, trail};

        for scenario in [Scenario::Research, Scenario::All] {
            let steps = build_timeline(&opts(scenario));
            let mut n = Normalizer::new();
            let mut m = Model::new(5_000);
            for (i, step) in steps.iter().enumerate() {
                let mut env = step.envelope.clone();
                env.ts_ms = 1_000_000 + i as u64 * 100;
                for e in n.normalize(&env) {
                    m.push(e);
                }
            }
            let session = glassbox_core::event::SessionKey::new("demo-test");
            let t = trail(&m, &session);
            assert_eq!(t.rollup.searches, 3, "{scenario:?}");
            assert_eq!(t.rollup.reads, 4);
            assert_eq!(t.rollup.failed, 1);
            assert!(!t.active_at(1_000_000 + steps.len() as u64 * 100));
            let failed: Vec<_> = t
                .steps
                .iter()
                .filter(|s| s.status == StepStatus::Failed)
                .collect();
            assert_eq!(failed.len(), 1);
            assert_eq!(failed[0].kind, StepKind::Read);
            assert_eq!(failed[0].code(), Some(404));
            for s in &t.steps {
                let agent = s.agent.as_ref().expect("research runs in the subagent");
                assert_eq!(agent.id, "agent-research-1");
                assert!(agent.exact, "linked by the Agent result's agentId");
                assert_eq!(
                    agent.description.as_deref(),
                    Some("Research counter animation")
                );
                assert_eq!(agent.agent_type.as_deref(), Some("general-purpose"));
            }
            // Three of the four reads opened a search result.
            let opened: usize = t
                .steps
                .iter()
                .map(|s| s.opened.iter().filter(|o| o.is_some()).count())
                .sum();
            assert_eq!(opened, 3);
            assert!(t.rollup.sources >= 5);
            assert!(
                t.steps
                    .iter()
                    .filter(|s| s.kind == StepKind::Search)
                    .all(|s| s.links().len() >= 3 && !s.text().is_empty())
            );
        }
    }
}
