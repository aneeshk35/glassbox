//! GlassBox shared core.
//!
//! Everything that more than one GlassBox binary needs lives here:
//!
//! * [`protocol`]: the newline-delimited JSON wire format (one [`protocol::Envelope`] per line)
//!   that the hook, MCP server, proxy and CLI use to talk to the app.
//! * [`ipc`]: the local socket transport (a named pipe on Windows, a Unix domain socket elsewhere),
//!   with a never-blocking client for producers and a threaded listener for the app.
//! * [`event`]: the normalised event model the app renders.
//! * [`normalize`]: turns raw envelopes (Claude Code hook payloads, proxied MCP JSON-RPC lines,
//!   GlassBox MCP tool calls, OTLP logs) into [`event::Event`]s.
//! * [`scene`]: the 3D scene operation schema Claude uses through the `scene_apply` tool, plus the
//!   CPU-side scene state the viewport renders.
//! * [`mcp_tools`]: names, JSON Schemas and typed arguments of the GlassBox MCP tools.
//! * [`model`]: the bounded event store and the derived state (sessions, tool calls, files, agents).
//! * [`layout`]: the adaptive panel layout engine (horizontal, vertical, ultrawide, compact), and
//!   the user's panel placements on top of it ([`layout::dock`]).
//! * [`tiles`]: the overview's Small/Medium/Large tile grid ([`tiles::pack`]).
//! * [`winplace`]: restoring a window where it was, kept on a monitor that is still there.
//! * [`highlight`]: a small, allocation-light syntax highlighter for the code stream.
//! * [`paths`]: platform paths (Claude Desktop config candidates, Claude Code settings, data dirs).
//! * [`testparse`]: reads pass / fail / skip counts from test-runner output (cargo, jest, vitest,
//!   pytest, TAP).
//! * [`loopwatch`]: problems (failed calls, error statuses) and doom-loop detection.
//! * [`tool_detail`]: structured, bounded detail of research tool calls (web search, page
//!   fetch, browser and docs MCP tools) and of subagent launches.
//! * [`research`]: the research trail of a session (searches, pages read, sources), derived from
//!   the model.
//! * [`friendly`]: plain-English names for failed research steps ("Blocked", "Not found").
//! * [`sites`]: how a website is named in the research views (its registrable domain).
//! * [`favicon`]: the pure parts of opt-in site icons (which hosts, cache bounds, `.ico` decoding).
//! * [`chat_cmd`]: recognises the `/glassbox on|off` chat command in a prompt.
//! * [`watch`]: which Claude Code chats are shown (watch list, seen chats, opt-in rule).
//! * [`launch`]: starting the app detached and waiting for it (CLI and hook).
//! * [`transcript`]: converts a Claude Code transcript into the hook payloads it would have sent
//!   (`glassbox replay`, and the app's backfill of a chat's history).
//! * [`provider`]: which coding agent a chat runs in ([`provider::Provider`], on which backend)
//!   and what each tool does ([`provider::ToolKind`]).
//! * [`logs`]: the [`logs::LogAdapter`] contract every agent's session log reader follows, and
//!   its Claude Code transcript implementation.
//! * [`codex`]: Codex's session logs (rollouts) as hook-shaped payloads ([`codex::CodexLogs`]).
//! * [`codex_live`]: following a turned-on Codex chat's rollout live, merged with its hooks.
//! * [`apply_patch`]: reads Codex's `apply_patch` format into per-file changes.
//! * [`redact`]: masks secrets (API keys, tokens, private keys, `.env` values) in every event
//!   [`normalize`] makes, so nothing on screen or in the model shows them.
//! * [`panic_guard`]: `catch_unwind` guards that also hold in release builds, and the hook that
//!   aborts on any panic outside them.

// The MCP tool schemas are large `json!` literals.
#![recursion_limit = "512"]

pub mod apply_patch;
pub mod chat_cmd;
pub mod codex;
pub mod codex_live;
pub mod deepseek;
pub mod event;
pub mod favicon;
pub mod friendly;
pub mod highlight;
pub mod ipc;
mod ipc_auth;
pub mod jump;
pub mod launch;
pub mod layout;
pub mod logs;
pub mod loopwatch;
pub mod mcp_tools;
pub mod model;
pub mod normalize;
pub mod panic_guard;
pub mod paths;
pub mod pictures;
pub mod protocol;
pub mod provider;
pub mod redact;
pub mod research;
pub mod scene;
pub mod sites;
pub mod testparse;
pub mod tiles;
pub mod tool_detail;
pub mod transcript;
pub mod watch;
pub mod winplace;

/// Milliseconds since the Unix epoch, saturating to 0 if the clock is before 1970.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
