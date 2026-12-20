//! MCP method handling: version negotiation (legacy `initialize` era and the stateless
//! 2026-07-28 era), `server/discover`, `ping`, `tools/list` and `tools/call` dispatch.
//!
//! Era selection follows the 2026-07-28 "dual-era server" rules: a request whose `_meta` names
//! a modern protocol version is answered statelessly with modern result shapes (`resultType`,
//! `_meta` server info, cache hints); everything else gets exactly the 2025 shapes.

use std::collections::HashSet;
use std::path::PathBuf;

use glassbox_core::mcp_tools::tool_definitions;
use glassbox_core::scene::SceneState;
use serde_json::{Map, Value, json};

use crate::link::AppLink;
use crate::rpc::{Handler, RpcError};
use crate::snapshot::Resync;

/// `serverInfo.name`.
pub const SERVER_NAME: &str = "glassbox";
/// `serverInfo.title`.
pub const SERVER_TITLE: &str = "GlassBox";
/// `serverInfo.version`.
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Protocol revisions that use the `initialize` handshake, newest first.
pub const LEGACY_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// Stateless protocol revisions (per-request `_meta`), newest first.
pub const MODERN_VERSIONS: [&str; 1] = ["2026-07-28"];

/// `_meta` key carrying a modern request's protocol version.
pub const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
/// `_meta` key carrying a modern request's client identity.
pub const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
/// `_meta` key carrying the server identity in modern results.
pub const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
/// `UnsupportedProtocolVersionError` code (2026-07-28).
pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;
/// Cache freshness hint for `tools/list` and `server/discover` results (the tool list is static).
const CACHE_TTL_MS: u64 = 3_600_000;
/// Longest client name kept for `Envelope.server`.
const MAX_CLIENT_NAME_CHARS: usize = 64;

/// Sent to the model in `initialize` / `server/discover`. Factual on purpose: this server is
/// registered for every session, including chats where the user never turned GlassBox on, so it
/// must not steer the model into calling the tools (each call costs the user output tokens).
pub const INSTRUCTIONS: &str = "GlassBox is an optional local viewer app. These tools only display \
output in it: scene_apply builds a 3D scene (many ops per call; the array op places repeated \
blocks), code_show shows a file's text, preview_write serves HTML/CSS/JS on localhost in the \
browser, status_note shows a one-line status. They are for when the user asks for GlassBox output \
or has turned GlassBox on; other work does not need them. If GlassBox is not running, the \
result says so and nothing is shown.";

/// How a request must be answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Era {
    /// 2025-11-25 and earlier: plain results.
    Legacy,
    /// 2026-07-28 and later: results carry `resultType` and `_meta` server info.
    Modern,
}

/// The MCP server state. Generic over the app link so tests can use an in-memory fake.
pub struct Server<L: AppLink> {
    pub(crate) link: L,
    /// MCP client name (`clientInfo.name`), forwarded as `Envelope.server`.
    pub(crate) client_name: Option<String>,
    /// Base directory of preview projects (`<data dir>/preview`).
    pub(crate) preview_dir: PathBuf,
    /// Mirror of what Claude built, so the app can be resynchronised.
    pub(crate) shadow: SceneState,
    /// A `scene_apply` call has been processed in this process.
    pub(crate) scene_touched: bool,
    /// The app's scene may differ from the shadow; send a snapshot when it is reachable.
    pub(crate) scene_dirty: bool,
    /// Drop counter value already accounted for.
    pub(crate) dropped_seen: u64,
    /// Connection counter value already accounted for (a reconnect may mean an app restart).
    pub(crate) connections_seen: u64,
    /// This server's removals the app may not have applied, undone by the next snapshot.
    pub(crate) resync: Resync,
    /// Preview projects (lowercased) whose browser tab the app was asked to open in this
    /// process; drives the default of `open`.
    pub(crate) previewed: HashSet<String>,
}

impl<L: AppLink> Server<L> {
    /// Creates a server forwarding through `link` and writing previews below `preview_dir`.
    pub fn new(link: L, preview_dir: PathBuf) -> Self {
        Self {
            link,
            client_name: None,
            preview_dir,
            shadow: SceneState::new(),
            scene_touched: false,
            scene_dirty: false,
            dropped_seen: 0,
            connections_seen: 0,
            resync: Resync::default(),
            previewed: HashSet::new(),
        }
    }

    /// Flushes forwarded envelopes (bounded by `timeout`) before the process exits.
    pub fn shutdown(&mut self, timeout: std::time::Duration) {
        self.link.shutdown(timeout);
    }

    fn remember_client(&mut self, info: Option<&Value>) {
        let name = info
            .and_then(|i| i.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty());
        if let Some(name) = name {
            self.client_name = Some(name.chars().take(MAX_CLIENT_NAME_CHARS).collect());
        }
    }

    fn initialize(&mut self, params: Option<&Value>) -> Value {
        let requested = params
            .and_then(|p| p.get("protocolVersion"))
            .and_then(Value::as_str);
        let version = negotiate(requested);
        self.remember_client(params.and_then(|p| p.get("clientInfo")));
        crate::diag(&format!(
            "initialize: client {:?}, protocol {} (requested {:?})",
            self.client_name.as_deref().unwrap_or("unknown"),
            version,
            requested
        ));
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": server_info(),
            "instructions": INSTRUCTIONS,
        })
    }

    fn tools_call(&mut self, params: Option<&Value>) -> Result<Value, RpcError> {
        let Some(params) = params.and_then(Value::as_object) else {
            return Err(RpcError::invalid_params(
                "tools/call params must be an object",
            ));
        };
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Err(RpcError::invalid_params(
                "tools/call requires a string 'name'",
            ));
        };
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        self.call_tool(name, arguments)
    }
}

impl<L: AppLink> Handler for Server<L> {
    fn call(&mut self, method: &str, params: Option<&Value>) -> Result<Value, RpcError> {
        let meta = params.and_then(|p| p.get("_meta"));
        let era = request_era(method, meta)?;
        if era == Era::Modern {
            self.remember_client(meta.and_then(|m| m.get(META_CLIENT_INFO)));
        }
        let result = match method {
            "initialize" => self.initialize(params),
            "ping" => json!({}),
            "tools/list" => tools_list(era),
            "tools/call" => self.tools_call(params)?,
            "server/discover" => discover(),
            other => return Err(RpcError::method_not_found(other)),
        };
        Ok(match era {
            Era::Modern => decorate_modern(result),
            Era::Legacy => result,
        })
    }

    fn notify(&mut self, method: &str, _params: Option<&Value>) {
        // `notifications/initialized` needs no action; `notifications/cancelled` cannot apply
        // because every request is answered before the next line is read. Others are ignored.
        if method == "notifications/initialized" {
            crate::diag("client initialized");
        }
    }
}

/// Picks the `initialize` reply version: the client's if supported, else the newest legacy one.
pub fn negotiate(requested: Option<&str>) -> &'static str {
    requested
        .and_then(|r| LEGACY_VERSIONS.iter().find(|v| **v == r).copied())
        .unwrap_or(LEGACY_VERSIONS[0])
}

/// Determines the era of a request from its `_meta`, rejecting unknown protocol versions.
pub fn request_era(method: &str, meta: Option<&Value>) -> Result<Era, RpcError> {
    // `initialize` is by definition the legacy handshake, whatever its `_meta` says.
    if method == "initialize" {
        return Ok(Era::Legacy);
    }
    let Some(declared) = meta.and_then(|m| m.get(META_PROTOCOL_VERSION)) else {
        // `server/discover` only exists in the modern era.
        return Ok(if method == "server/discover" {
            Era::Modern
        } else {
            Era::Legacy
        });
    };
    match declared.as_str() {
        Some(v) if MODERN_VERSIONS.contains(&v) => Ok(Era::Modern),
        Some(v) if LEGACY_VERSIONS.contains(&v) => Ok(if method == "server/discover" {
            Era::Modern
        } else {
            Era::Legacy
        }),
        _ => Err(RpcError {
            code: UNSUPPORTED_PROTOCOL_VERSION,
            message: "Unsupported protocol version".into(),
            data: Some(json!({"supported": supported_versions(), "requested": declared})),
        }),
    }
}

/// Every supported version, newest first.
pub fn supported_versions() -> Vec<&'static str> {
    MODERN_VERSIONS
        .iter()
        .chain(LEGACY_VERSIONS.iter())
        .copied()
        .collect()
}

fn server_info() -> Value {
    json!({"name": SERVER_NAME, "title": SERVER_TITLE, "version": SERVER_VERSION})
}

fn tools_list(era: Era) -> Value {
    let mut result = json!({"tools": tool_definitions()});
    if era == Era::Modern {
        add_cache_hints(&mut result);
    }
    result
}

fn discover() -> Value {
    let mut result = json!({
        "supportedVersions": supported_versions(),
        "capabilities": {"tools": {}},
        "instructions": INSTRUCTIONS,
    });
    add_cache_hints(&mut result);
    result
}

fn add_cache_hints(result: &mut Value) {
    if let Some(obj) = result.as_object_mut() {
        obj.insert("ttlMs".into(), json!(CACHE_TTL_MS));
        obj.insert("cacheScope".into(), json!("public"));
    }
}

/// Adds the fields every 2026-07-28 result carries.
fn decorate_modern(mut result: Value) -> Value {
    if let Some(obj) = result.as_object_mut() {
        obj.insert("resultType".into(), json!("complete"));
        let meta = obj
            .entry("_meta")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(meta) = meta.as_object_mut() {
            meta.insert(META_SERVER_INFO.into(), server_info());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::fake::FakeLink;
    use crate::rpc::{INVALID_PARAMS, METHOD_NOT_FOUND, handle_line};

    fn server() -> Server<FakeLink> {
        Server::new(
            FakeLink::default(),
            std::env::temp_dir().join("glassbox-mcp-unit-unused"),
        )
    }

    fn req(s: &mut Server<FakeLink>, v: Value) -> Value {
        handle_line(s, v.to_string().as_bytes()).expect("response")
    }

    #[test]
    fn negotiation() {
        assert_eq!(negotiate(Some("2025-06-18")), "2025-06-18");
        assert_eq!(negotiate(Some("2024-11-05")), "2024-11-05");
        assert_eq!(negotiate(Some("2026-07-28")), "2025-11-25");
        assert_eq!(negotiate(Some("1999-01-01")), "2025-11-25");
        assert_eq!(negotiate(None), "2025-11-25");
    }

    #[test]
    fn initialize_and_list() {
        let mut s = server();
        let r = req(
            &mut s,
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":"2025-03-26","capabilities":{},
                "clientInfo":{"name":"claude-ai","version":"1"}}}),
        );
        let res = &r["result"];
        assert_eq!(res["protocolVersion"], "2025-03-26");
        assert_eq!(res["serverInfo"]["name"], "glassbox");
        assert_eq!(res["serverInfo"]["title"], "GlassBox");
        assert_eq!(res["serverInfo"]["version"], SERVER_VERSION);
        assert_eq!(res["capabilities"], json!({"tools":{"listChanged":false}}));
        let instructions = res["instructions"].as_str().unwrap();
        assert!(instructions.contains("scene_apply"));
        // Registered for every session, so it must not claim the user is watching or tell the
        // model to stream its work through the tools.
        let lower = instructions.to_lowercase();
        for steering in [
            "watching",
            "use code_show",
            "use scene_apply",
            "stream code",
        ] {
            assert!(!lower.contains(steering), "{steering:?} in {instructions}");
        }
        assert!(lower.contains("asks for glassbox"), "{instructions}");
        assert!(res.get("resultType").is_none());
        assert_eq!(s.client_name.as_deref(), Some("claude-ai"));

        assert!(
            handle_line(
                &mut s,
                br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
            )
            .is_none()
        );

        let r = req(
            &mut s,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"cursor":"x"}}),
        );
        assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 4);
        assert!(r["result"].get("nextCursor").is_none());
        assert!(r["result"].get("resultType").is_none());
        assert!(r["result"].get("ttlMs").is_none());

        let r = req(&mut s, json!({"jsonrpc":"2.0","id":3,"method":"ping"}));
        assert_eq!(r["result"], json!({}));
    }

    #[test]
    fn modern_requests() {
        let mut s = server();
        let meta = json!({
            META_PROTOCOL_VERSION: "2026-07-28",
            META_CLIENT_INFO: {"name":"modern-client","version":"2"},
            "io.modelcontextprotocol/clientCapabilities": {}
        });
        let r = req(
            &mut s,
            json!({"jsonrpc":"2.0","id":"d","method":"server/discover","params":{"_meta":meta}}),
        );
        let res = &r["result"];
        assert_eq!(res["resultType"], "complete");
        assert_eq!(res["supportedVersions"][0], "2026-07-28");
        assert!(
            res["supportedVersions"]
                .as_array()
                .unwrap()
                .contains(&json!("2024-11-05"))
        );
        assert_eq!(res["_meta"][META_SERVER_INFO]["name"], "glassbox");
        assert_eq!(res["cacheScope"], "public");
        assert!(res["ttlMs"].as_u64().unwrap() > 0);
        assert!(res["capabilities"]["tools"].is_object());
        assert_eq!(s.client_name.as_deref(), Some("modern-client"));

        let r = req(
            &mut s,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":meta}}),
        );
        assert_eq!(r["result"]["resultType"], "complete");
        assert!(r["result"]["ttlMs"].is_u64());
        assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 4);

        let r = req(
            &mut s,
            json!({"jsonrpc":"2.0","id":3,"method":"tools/list",
                   "params":{"_meta":{META_PROTOCOL_VERSION:"1900-01-01"}}}),
        );
        assert_eq!(r["error"]["code"], UNSUPPORTED_PROTOCOL_VERSION);
        assert_eq!(r["error"]["data"]["requested"], "1900-01-01");
        assert_eq!(r["error"]["data"]["supported"][0], "2026-07-28");

        // Discover without _meta still answers in the modern shape.
        let r = req(
            &mut s,
            json!({"jsonrpc":"2.0","id":4,"method":"server/discover"}),
        );
        assert_eq!(r["result"]["resultType"], "complete");
    }

    #[test]
    fn method_and_tool_errors() {
        let mut s = server();
        let r = req(
            &mut s,
            json!({"jsonrpc":"2.0","id":1,"method":"resources/list"}),
        );
        assert_eq!(r["error"]["code"], METHOD_NOT_FOUND);
        let r = req(
            &mut s,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"nope"}}),
        );
        assert_eq!(r["error"]["code"], INVALID_PARAMS);
        let r = req(
            &mut s,
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{}}),
        );
        assert_eq!(r["error"]["code"], INVALID_PARAMS);
        let r = req(
            &mut s,
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":[1]}),
        );
        assert_eq!(r["error"]["code"], INVALID_PARAMS);
    }
}
