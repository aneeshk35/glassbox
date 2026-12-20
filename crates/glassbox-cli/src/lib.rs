//! The `glassbox` command line: installs GlassBox into Claude Desktop and Claude Code, wraps
//! other MCP servers with the proxy, diagnoses problems, plays a demo and replays recorded
//! Claude Code sessions.
//!
//! The modules hold pure functions over [`serde_json::Value`] and explicit paths (so they can be
//! unit-tested against fixtures) plus thin command handlers that print progress.

pub mod bins;
pub mod claude_cli;
pub mod cli;
pub mod codex;
pub mod deepseek;
pub mod demo;
pub mod desktop;
pub mod doctor;
pub mod hooks;
pub mod install;
pub mod jsonfile;
pub mod launch;
pub mod servers;
pub mod skill;
pub mod transcript;
pub mod update;
