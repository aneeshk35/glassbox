//! Wire protocol between GlassBox producers (hook, MCP server, proxy, CLI) and the app.
//!
//! The transport is a byte stream (see [`crate::ipc`]). Each message is one JSON object on one
//! line, terminated by `\n`. Producers forward *raw* payloads and leave the interpretation to the
//! app's ingest thread ([`crate::normalize`]). That keeps the producers tiny and means a change in
//! Claude Code's hook payload format only needs an app update, not a reinstall of the hook.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Version of the envelope format. Bump on incompatible changes.
pub const WIRE_VERSION: u32 = 1;

/// Largest accepted frame (one line), in bytes. Claude Code `Write` payloads carry whole files,
/// so this is generous; anything larger is dropped by the receiver.
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

/// Who produced an envelope.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// `glassbox-hook`: a raw Claude Code hook payload (the JSON Claude Code wrote to stdin).
    Hook,
    /// `glassbox-mcp`: a validated GlassBox MCP tool call, payload is [`McpToolPayload`].
    Mcp,
    /// `glassbox-proxy`: one raw JSON-RPC line exchanged with a wrapped MCP server.
    Proxy,
    /// The app's optional OTLP/HTTP JSON receiver: one `ExportLogsServiceRequest` body.
    Otel,
    /// `glassbox demo`: synthetic events, payload is a raw Claude Code hook payload or an
    /// [`McpToolPayload`] (distinguished by the presence of `hook_event_name`).
    Demo,
    /// Control messages for the app itself, payload is [`ControlPayload`].
    Control,
}

/// Direction of a proxied JSON-RPC line.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// From the MCP client (Claude Desktop) to the wrapped server.
    ClientToServer,
    /// From the wrapped server back to the MCP client.
    ServerToClient,
}

/// One message on the wire.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Envelope {
    /// Always [`WIRE_VERSION`] when produced by this version.
    pub v: u32,
    /// Producer kind.
    pub src: Source,
    /// Producer-side timestamp, milliseconds since the Unix epoch.
    pub ts_ms: u64,
    /// For [`Source::Proxy`]: the wrapped server's name as registered in Claude Desktop.
    /// For [`Source::Mcp`]: the MCP client's name if known (e.g. "claude-ai").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// For [`Source::Proxy`]: which way the line travelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<Direction>,
    /// Producer process id, used to tell concurrent producers apart.
    #[serde(default)]
    pub pid: u32,
    /// The raw payload. If a producer received bytes that were not valid JSON it sends them as a
    /// JSON string instead of dropping them.
    pub payload: Value,
}

/// Payload of a [`Source::Mcp`] envelope: a GlassBox tool call that `glassbox-mcp` already
/// validated against [`crate::mcp_tools`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct McpToolPayload {
    /// One of the names in [`crate::mcp_tools`].
    pub tool: String,
    /// The tool arguments exactly as Claude sent them.
    pub arguments: Value,
}

/// Payload of a [`Source::Control`] envelope.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ControlPayload {
    /// Bring the running app window to the front (sent by a second app instance before it exits).
    Focus,
    /// Clear all sessions and the scene.
    Reset,
    /// Liveness probe; the app ignores it.
    Ping,
}

/// Errors decoding a frame.
#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("frame is empty")]
    Empty,
    #[error("frame exceeds {MAX_FRAME_BYTES} bytes")]
    TooLarge,
    #[error("frame is not a valid envelope: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported wire version {0} (this build speaks {WIRE_VERSION})")]
    Version(u32),
}

impl Envelope {
    /// Builds an envelope stamped with the current time and process id.
    pub fn new(src: Source, payload: Value) -> Self {
        Self {
            v: WIRE_VERSION,
            src,
            ts_ms: crate::now_ms(),
            server: None,
            dir: None,
            pid: std::process::id(),
            payload,
        }
    }

    /// Builds an envelope from raw bytes that are expected to be JSON. Invalid JSON (or invalid
    /// UTF-8, replaced lossily) is wrapped as a JSON string so nothing is silently lost.
    pub fn from_raw(src: Source, raw: &[u8]) -> Self {
        let payload = serde_json::from_slice::<Value>(raw)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(raw).into_owned()));
        Self::new(src, payload)
    }

    /// Builds a [`Source::Control`] envelope.
    pub fn control(cmd: &ControlPayload) -> Self {
        Self::new(
            Source::Control,
            serde_json::to_value(cmd).unwrap_or(Value::Null),
        )
    }

    /// Serialises to one line, including the trailing `\n`. `serde_json` never emits raw
    /// newlines (they are escaped inside strings), so the framing is unambiguous.
    pub fn encode_line(&self) -> Vec<u8> {
        let mut out = serde_json::to_vec(self).unwrap_or_default();
        out.push(b'\n');
        out
    }

    /// Parses one line (with or without its trailing newline / carriage return).
    pub fn decode_line(line: &[u8]) -> Result<Self, ProtocolError> {
        let trimmed = trim_line(line);
        if trimmed.is_empty() {
            return Err(ProtocolError::Empty);
        }
        if trimmed.len() > MAX_FRAME_BYTES {
            return Err(ProtocolError::TooLarge);
        }
        let env: Envelope = serde_json::from_slice(trimmed)?;
        if env.v != WIRE_VERSION {
            return Err(ProtocolError::Version(env.v));
        }
        Ok(env)
    }
}

fn trim_line(mut line: &[u8]) -> &[u8] {
    while let [rest @ .., b'\n' | b'\r'] = line {
        line = rest;
    }
    while let [b' ' | b'\t', rest @ ..] = line {
        line = rest;
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn roundtrip_line() {
        let mut env = Envelope::new(
            Source::Proxy,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        );
        env.server = Some("blender".into());
        env.dir = Some(Direction::ClientToServer);
        let line = env.encode_line();
        assert_eq!(*line.last().unwrap(), b'\n');
        assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
        let back = Envelope::decode_line(&line).unwrap();
        assert_eq!(back, env);
    }

    #[test]
    fn embedded_newlines_are_escaped() {
        let env = Envelope::new(Source::Hook, json!({"content":"line1\nline2\r\n"}));
        let line = env.encode_line();
        assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
        assert_eq!(
            Envelope::decode_line(&line).unwrap().payload["content"],
            "line1\nline2\r\n"
        );
    }

    #[test]
    fn invalid_json_is_kept_as_string() {
        let env = Envelope::from_raw(Source::Proxy, b"not json {");
        assert_eq!(env.payload, Value::String("not json {".into()));
    }

    #[test]
    fn rejects_empty_and_wrong_version() {
        assert!(matches!(
            Envelope::decode_line(b"\r\n"),
            Err(ProtocolError::Empty)
        ));
        let mut env = Envelope::new(Source::Demo, Value::Null);
        env.v = 99;
        assert!(matches!(
            Envelope::decode_line(&env.encode_line()),
            Err(ProtocolError::Version(99))
        ));
    }

    #[test]
    fn control_payload_shape() {
        let env = Envelope::control(&ControlPayload::Focus);
        assert_eq!(env.payload, json!({"cmd":"focus"}));
        let back: ControlPayload = serde_json::from_value(env.payload).unwrap();
        assert_eq!(back, ControlPayload::Focus);
    }
}
