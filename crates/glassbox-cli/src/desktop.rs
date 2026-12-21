//! Claude Desktop `claude_desktop_config.json` edits: registering the GlassBox MCP server and
//! wrapping / unwrapping other stdio MCP servers with `glassbox-proxy`.
//!
//! Every function here takes the parsed config as a [`Value`] and reports what it changed; file
//! I/O is done by [`crate::jsonfile::edit_json_file`]. The only reads of the file system are
//! [`same_binary`] (does a wrapped server's proxy path name this install's proxy?) and
//! [`glassbox_extensions`].

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::{Map, Value, json};

use crate::bins;
use crate::jsonfile::object_entry;

/// Overrides the Claude Desktop config location with a single file (used by tests and by users
/// with unusual installs).
pub const ENV_DESKTOP_CONFIG: &str = "GLASSBOX_CLAUDE_DESKTOP_CONFIG";

/// Key of the GlassBox server under `mcpServers`.
pub const SERVER_NAME: &str = "glassbox";

/// Key holding MCP servers in the config.
pub const MCP_SERVERS: &str = "mcpServers";

/// Separator between proxy options and the wrapped command in a wrapped server's `args`.
pub const PROXY_SEPARATOR: &str = "--";

/// Every Claude Desktop config location to consider: the override if set, else
/// [`glassbox_core::paths::claude_desktop_config_candidates`].
pub fn config_candidates() -> Vec<PathBuf> {
    match std::env::var_os(ENV_DESKTOP_CONFIG).filter(|v| !v.is_empty()) {
        Some(p) => vec![PathBuf::from(p)],
        None => glassbox_core::paths::claude_desktop_config_candidates(),
    }
}

/// True when the config location comes from [`ENV_DESKTOP_CONFIG`].
pub fn config_overridden() -> bool {
    std::env::var_os(ENV_DESKTOP_CONFIG).is_some_and(|v| !v.is_empty())
}

/// Chooses the config files to edit from `candidates`.
///
/// * Every candidate that exists as a file is returned.
/// * If none exists and `create` is set, the first candidate whose directory exists (Claude
///   Desktop is installed but has no config yet) is returned so it can be created. With
///   `force_first` (an explicit override) the first candidate is returned even if its directory
///   does not exist yet.
pub fn select_targets(candidates: &[PathBuf], create: bool, force_first: bool) -> Vec<PathBuf> {
    let existing: Vec<PathBuf> = candidates.iter().filter(|p| p.is_file()).cloned().collect();
    if !existing.is_empty() || !create {
        return existing;
    }
    if force_first {
        return candidates.first().cloned().into_iter().collect();
    }
    candidates
        .iter()
        .find(|p| p.parent().is_some_and(Path::is_dir))
        .cloned()
        .into_iter()
        .collect()
}

/// The environment variable that lets the GlassBox MCP server start the app on a tool call.
pub const ENV_AUTOLAUNCH: &str = "GLASSBOX_AUTOLAUNCH";

/// The `mcpServers.glassbox` entry for an MCP server binary at `mcp_path`. Claude Desktop has no
/// per-chat "GlassBox on" switch, and Claude only calls GlassBox's tools when asked, so the entry
/// lets a tool call start the app (`GLASSBOX_AUTOLAUNCH=1`); Claude Code sessions do not.
pub fn glassbox_server_entry(mcp_path: &str) -> Value {
    json!({"command": mcp_path, "args": [], "env": {ENV_AUTOLAUNCH: "1"}})
}

/// Registers (or updates) `mcpServers.glassbox`. An existing entry keeps its position, its `env`
/// object (users may set e.g. `GLASSBOX_AUTOLAUNCH=0`) and any extra keys; `command` and `args` are
/// replaced. An entry from before auto-launch became opt-in (no `GLASSBOX_AUTOLAUNCH`, which then
/// meant "launch") gets `GLASSBOX_AUTOLAUNCH=1`, so it keeps starting the app. Returns whether
/// anything changed.
pub fn set_glassbox_server(cfg: &mut Value, mcp_path: &str) -> Result<bool> {
    let servers = object_entry(cfg, MCP_SERVERS)?;
    let desired = glassbox_server_entry(mcp_path);
    let new_entry = match servers.get(SERVER_NAME) {
        Some(Value::Object(existing)) => {
            let mut e = existing.clone();
            e.insert("command".into(), json!(mcp_path));
            e.insert("args".into(), json!([]));
            if !e.get("env").is_some_and(Value::is_object) {
                e.insert("env".into(), json!({}));
            }
            if let Some(Value::Object(env)) = e.get_mut("env")
                && !env.contains_key(ENV_AUTOLAUNCH)
            {
                env.insert(ENV_AUTOLAUNCH.into(), json!("1"));
            }
            Value::Object(e)
        }
        _ => desired,
    };
    if servers.get(SERVER_NAME) == Some(&new_entry) {
        return Ok(false);
    }
    servers.insert(SERVER_NAME.into(), new_entry);
    Ok(true)
}

/// Removes `mcpServers.glassbox`, keeping the order of the remaining servers. Returns whether it
/// was present.
pub fn remove_glassbox_server(cfg: &mut Value) -> bool {
    cfg.get_mut(MCP_SERVERS)
        .and_then(Value::as_object_mut)
        .and_then(|s| s.shift_remove(SERVER_NAME))
        .is_some()
}

/// Result of wrapping one server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WrapStatus {
    /// Rewritten to run through `glassbox-proxy`.
    Wrapped,
    /// Already runs through `glassbox-proxy`; left alone.
    AlreadyWrapped,
    /// Ran through a `glassbox-proxy` elsewhere (an older or moved install); now runs through
    /// this one. The old path is given.
    Repointed(String),
    /// No server of that name.
    NotFound,
    /// The GlassBox server itself is never wrapped.
    IsGlassbox,
    /// A remote (`url` / http / sse) server: there is no stdio to proxy.
    Remote,
    /// The entry is malformed (reason given); left alone.
    Invalid(String),
}

impl WrapStatus {
    /// Short human description.
    pub fn describe(&self) -> String {
        match self {
            WrapStatus::Wrapped => "wrapped".into(),
            WrapStatus::AlreadyWrapped => "already wrapped".into(),
            WrapStatus::Repointed(old) => format!("already wrapped; proxy updated (was {old})"),
            WrapStatus::NotFound => "not found".into(),
            WrapStatus::IsGlassbox => "skipped (GlassBox's own server)".into(),
            WrapStatus::Remote => {
                "skipped (remote server: GlassBox can only proxy stdio servers)".into()
            }
            WrapStatus::Invalid(why) => format!("skipped ({why})"),
        }
    }
}

/// Result of unwrapping one server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnwrapStatus {
    /// Restored to the original command.
    Unwrapped,
    /// Not wrapped; left alone.
    NotWrapped,
    /// No server of that name.
    NotFound,
    /// Wrapped, but the proxy args cannot be decoded (reason given); left alone.
    Invalid(String),
}

impl UnwrapStatus {
    /// Short human description.
    pub fn describe(&self) -> String {
        match self {
            UnwrapStatus::Unwrapped => "unwrapped".into(),
            UnwrapStatus::NotWrapped => "not wrapped".into(),
            UnwrapStatus::NotFound => "not found".into(),
            UnwrapStatus::Invalid(why) => format!("skipped ({why})"),
        }
    }
}

fn is_remote(entry: &Map<String, Value>) -> bool {
    if entry.contains_key("url") {
        return true;
    }
    matches!(
        entry.get("type").and_then(Value::as_str),
        Some("sse" | "http" | "streamable-http" | "streamableHttp" | "ws")
    )
}

fn string_args(entry: &Map<String, Value>) -> Result<Vec<String>, String> {
    match entry.get("args") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| "args contains a non-string value".to_string())
            })
            .collect(),
        Some(_) => Err("args is not an array".into()),
    }
}

/// Wraps `mcpServers.<name>` with the proxy at `proxy_path`: `command` becomes the proxy and
/// `args` becomes `["--name", name, "--", <original command>, <original args>...]`. `env` and
/// every other key are kept.
pub fn wrap_server(cfg: &mut Value, name: &str, proxy_path: &str) -> WrapStatus {
    let Some(servers) = cfg.get_mut(MCP_SERVERS).and_then(Value::as_object_mut) else {
        return WrapStatus::NotFound;
    };
    let Some(entry_value) = servers.get_mut(name) else {
        return WrapStatus::NotFound;
    };
    let Some(entry) = entry_value.as_object_mut() else {
        return WrapStatus::Invalid("entry is not an object".into());
    };
    if is_remote(entry) {
        return WrapStatus::Remote;
    }
    let Some(command) = entry
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return WrapStatus::Invalid("no \"command\"".into());
    };
    if bins::command_is(&command, bins::PROXY) {
        if same_binary(&command, proxy_path) {
            return WrapStatus::AlreadyWrapped;
        }
        entry.insert("command".into(), json!(proxy_path));
        return WrapStatus::Repointed(command);
    }
    if name == SERVER_NAME || bins::command_is(&command, bins::MCP) {
        return WrapStatus::IsGlassbox;
    }
    let args = match string_args(entry) {
        Ok(a) => a,
        Err(why) => return WrapStatus::Invalid(why),
    };
    let mut new_args: Vec<Value> = vec![
        json!("--name"),
        json!(name),
        json!(PROXY_SEPARATOR),
        json!(command),
    ];
    new_args.extend(args.into_iter().map(Value::String));
    entry.insert("command".into(), json!(proxy_path));
    entry.insert("args".into(), Value::Array(new_args));
    WrapStatus::Wrapped
}

/// True when the commands `a` and `b` name the same binary: the same string, or two paths that
/// resolve to the same file (on macOS `~/.local/bin/glassbox-proxy` is a symlink into the app
/// bundle, and a wrap from a terminal and one from the app must not keep swapping the two). A
/// path that does not resolve (a deleted install) is the same only as itself.
pub fn same_binary(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Points every wrapped server that runs a `glassbox-proxy` other than `proxy_path` (one from an
/// older or moved install, or one that is gone) at `proxy_path`, keeping everything else. A proxy
/// path that resolves to the same file as `proxy_path` (a symlink to it) is left alone. Returns
/// the names changed.
pub fn repoint_wrapped(cfg: &mut Value, proxy_path: &str) -> Vec<String> {
    let mut changed = Vec::new();
    for name in server_names(cfg) {
        let wrapped_elsewhere = cfg
            .get(MCP_SERVERS)
            .and_then(|s| s.get(&name))
            .and_then(|e| e.get("command"))
            .and_then(Value::as_str)
            .is_some_and(|c| bins::command_is(c, bins::PROXY) && !same_binary(c, proxy_path));
        if wrapped_elsewhere
            && matches!(
                wrap_server(cfg, &name, proxy_path),
                WrapStatus::Repointed(_)
            )
        {
            changed.push(name);
        }
    }
    changed
}

/// Decodes a wrapped server's original command line from the proxy `args`.
pub fn original_command(args: &[String]) -> Option<(String, Vec<String>)> {
    let sep = args.iter().position(|a| a == PROXY_SEPARATOR)?;
    let mut rest = args[sep + 1..].iter().cloned();
    let command = rest.next()?;
    Some((command, rest.collect()))
}

/// Restores `mcpServers.<name>` from the proxy args (see [`wrap_server`]).
pub fn unwrap_server(cfg: &mut Value, name: &str) -> UnwrapStatus {
    let Some(servers) = cfg.get_mut(MCP_SERVERS).and_then(Value::as_object_mut) else {
        return UnwrapStatus::NotFound;
    };
    let Some(entry) = servers.get_mut(name).and_then(Value::as_object_mut) else {
        return if servers.contains_key(name) {
            UnwrapStatus::Invalid("entry is not an object".into())
        } else {
            UnwrapStatus::NotFound
        };
    };
    let is_wrapped = entry
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| bins::command_is(c, bins::PROXY));
    if !is_wrapped {
        return UnwrapStatus::NotWrapped;
    }
    let args = match string_args(entry) {
        Ok(a) => a,
        Err(why) => return UnwrapStatus::Invalid(why),
    };
    let Some((command, orig_args)) = original_command(&args) else {
        return UnwrapStatus::Invalid("no original command after \"--\" in args".into());
    };
    entry.insert("command".into(), json!(command));
    entry.insert(
        "args".into(),
        Value::Array(orig_args.into_iter().map(Value::String).collect()),
    );
    UnwrapStatus::Unwrapped
}

/// Names of all servers in the config, in file order.
pub fn server_names(cfg: &Value) -> Vec<String> {
    cfg.get(MCP_SERVERS)
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

/// How a server runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerKind {
    /// The GlassBox MCP server.
    GlassBox {
        /// Path of `glassbox-mcp`.
        command: String,
    },
    /// A stdio server running through `glassbox-proxy`; `command` is the original command line.
    Wrapped {
        /// The original command line.
        command: String,
    },
    /// A plain stdio server.
    Stdio {
        /// The command line.
        command: String,
    },
    /// A remote server.
    Remote {
        /// The server URL.
        url: String,
    },
    /// Something GlassBox does not understand.
    Unknown,
}

/// One row of `glassbox list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInfo {
    /// Key under `mcpServers`.
    pub name: String,
    /// How it runs.
    pub kind: ServerKind,
}

fn command_line(command: &str, args: &[String]) -> String {
    std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .map(|a| {
            if a.is_empty() || a.contains(char::is_whitespace) {
                format!("\"{a}\"")
            } else {
                a.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Describes every server in the config.
pub fn list_servers(cfg: &Value) -> Vec<ServerInfo> {
    let Some(servers) = cfg.get(MCP_SERVERS).and_then(Value::as_object) else {
        return Vec::new();
    };
    servers
        .iter()
        .map(|(name, v)| {
            let kind = match v.as_object() {
                None => ServerKind::Unknown,
                Some(e) if is_remote(e) => ServerKind::Remote {
                    url: e
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                },
                Some(e) => match e.get("command").and_then(Value::as_str) {
                    None => ServerKind::Unknown,
                    Some(cmd) => {
                        let args = string_args(e).unwrap_or_default();
                        if bins::command_is(cmd, bins::PROXY) {
                            match original_command(&args) {
                                Some((c, a)) => ServerKind::Wrapped {
                                    command: command_line(&c, &a),
                                },
                                None => ServerKind::Unknown,
                            }
                        } else if name == SERVER_NAME || bins::command_is(cmd, bins::MCP) {
                            ServerKind::GlassBox {
                                command: cmd.to_string(),
                            }
                        } else {
                            ServerKind::Stdio {
                                command: command_line(cmd, &args),
                            }
                        }
                    }
                },
            };
            ServerInfo {
                name: name.clone(),
                kind,
            }
        })
        .collect()
}

/// The `command` of `mcpServers.glassbox`, if registered.
pub fn glassbox_command(cfg: &Value) -> Option<String> {
    cfg.get(MCP_SERVERS)?
        .get(SERVER_NAME)?
        .get("command")?
        .as_str()
        .map(str::to_string)
}

/// The proxy path used by wrapped servers (the first one found), to check it still exists.
pub fn proxy_commands(cfg: &Value) -> Vec<String> {
    let Some(servers) = cfg.get(MCP_SERVERS).and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out: Vec<String> = servers
        .values()
        .filter_map(|v| v.get("command")?.as_str())
        .filter(|c| bins::command_is(c, bins::PROXY))
        .map(str::to_string)
        .collect();
    out.dedup();
    out
}

/// Directory next to `claude_desktop_config.json` where Claude Desktop unpacks `.mcpb`
/// extensions, one sub-directory (named after the extension id) each.
pub const EXTENSIONS_DIR: &str = "Claude Extensions";

/// Directory next to `claude_desktop_config.json` holding per-extension settings
/// (`<extension id>.json`, with `isEnabled`).
pub const EXTENSION_SETTINGS_DIR: &str = "Claude Extensions Settings";

/// A GlassBox `.mcpb` extension installed in Claude Desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledExtension {
    /// The unpacked extension directory.
    pub dir: PathBuf,
    /// Extension id (the directory name).
    pub id: String,
    /// False only when Claude Desktop's settings for it say `"isEnabled": false`.
    pub enabled: bool,
    /// True only when the extension is positively known to run: Claude Desktop's settings
    /// file for it exists and says `"isEnabled": true`, and the server binary its manifest
    /// names (`server.entry_point`) is in the extension directory. A folder left behind by a
    /// removed extension, or one Claude Desktop never wrote settings for, is not confirmed.
    pub confirmed: bool,
}

/// Finds GlassBox `.mcpb` extensions installed for the Claude Desktop whose config file is
/// `config_file` (whether or not that file exists): every `<config dir>/Claude Extensions/*/`
/// whose `manifest.json` has `"name": "glassbox"`. Unreadable entries are skipped.
pub fn glassbox_extensions(config_file: &Path) -> Vec<InstalledExtension> {
    let Some(config_dir) = config_file.parent() else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(config_dir.join(EXTENSIONS_DIR)) else {
        return Vec::new();
    };
    let mut found: Vec<InstalledExtension> = rd
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let dir = e.path();
            let manifest = crate::jsonfile::read_doc(&dir.join("manifest.json")).ok()?;
            if !manifest.existed
                || manifest.value.get("name").and_then(Value::as_str) != Some(SERVER_NAME)
            {
                return None;
            }
            let id = e.file_name().to_string_lossy().into_owned();
            let settings = config_dir
                .join(EXTENSION_SETTINGS_DIR)
                .join(format!("{id}.json"));
            let is_enabled = crate::jsonfile::read_doc(&settings)
                .ok()
                .filter(|d| d.existed)
                .and_then(|d| d.value.get("isEnabled").and_then(Value::as_bool));
            let enabled = is_enabled.unwrap_or(true);
            let confirmed = is_enabled == Some(true) && entry_point_present(&dir, &manifest.value);
            Some(InstalledExtension {
                dir,
                id,
                enabled,
                confirmed,
            })
        })
        .collect();
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

/// The GlassBox extension that decides how Claude Desktop (config file `config_file`) gets its
/// GlassBox server: a confirmed one if there is any (it runs, so it is the server), else the
/// first enabled one (perhaps a folder left behind: its state cannot be verified). `None` when
/// no extension is installed, or all are disabled. `glassbox install` and `glassbox doctor`
/// both decide from this, so they agree.
pub fn serving_extension(config_file: &Path) -> Option<InstalledExtension> {
    let found = glassbox_extensions(config_file);
    let confirmed = found.iter().position(|e| e.confirmed);
    let pick = confirmed.or_else(|| found.iter().position(|e| e.enabled))?;
    found.into_iter().nth(pick)
}

/// Whether the server binary an extension's manifest names (`server.entry_point`, relative to
/// the extension directory; `.exe` added on Windows) is a file in `dir`.
fn entry_point_present(dir: &Path, manifest: &Value) -> bool {
    let Some(entry) = manifest
        .get("server")
        .and_then(|s| s.get("entry_point"))
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty())
    else {
        return false;
    };
    let path = dir.join(entry);
    path.is_file() || PathBuf::from(format!("{}.exe", path.display())).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROXY: &str = r"C:\Program Files\GlassBox\glassbox-proxy.exe";

    #[test]
    fn new_and_old_entries_may_start_the_app() {
        let mut cfg = json!({});
        assert!(set_glassbox_server(&mut cfg, "/g/glassbox-mcp").unwrap());
        assert_eq!(
            cfg["mcpServers"]["glassbox"]["env"],
            json!({"GLASSBOX_AUTOLAUNCH": "1"})
        );
        // An entry written before auto-launch became opt-in keeps launching the app.
        let mut cfg = json!({"mcpServers": {"glassbox": {"command": "/g/glassbox-mcp", "args": [], "env": {"K": "v"}}}});
        assert!(set_glassbox_server(&mut cfg, "/g/glassbox-mcp").unwrap());
        assert_eq!(
            cfg["mcpServers"]["glassbox"]["env"],
            json!({"K": "v", "GLASSBOX_AUTOLAUNCH": "1"})
        );
    }

    #[test]
    fn set_preserves_order_and_env() {
        let mut cfg = json!({
            "globalShortcut": "",
            "mcpServers": {
                "a": {"command": "x"},
                "glassbox": {"command": "old", "args": ["--x"], "env": {"GLASSBOX_AUTOLAUNCH": "0"}},
                "b": {"command": "y"}
            },
            "z": 1
        });
        assert!(set_glassbox_server(&mut cfg, "/new/glassbox-mcp").unwrap());
        assert_eq!(server_names(&cfg), ["a", "glassbox", "b"]);
        assert_eq!(
            cfg["mcpServers"]["glassbox"],
            json!({"command":"/new/glassbox-mcp","args":[],"env":{"GLASSBOX_AUTOLAUNCH":"0"}})
        );
        assert!(!set_glassbox_server(&mut cfg, "/new/glassbox-mcp").unwrap());
        let keys: Vec<&String> = cfg.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["globalShortcut", "mcpServers", "z"]);
    }

    #[test]
    fn set_creates_servers_and_remove_restores() {
        let mut cfg = json!({"other": true});
        assert!(set_glassbox_server(&mut cfg, r"C:\a b\glassbox-mcp.exe").unwrap());
        assert_eq!(
            cfg["mcpServers"]["glassbox"]["command"],
            r"C:\a b\glassbox-mcp.exe"
        );
        assert!(remove_glassbox_server(&mut cfg));
        assert!(!remove_glassbox_server(&mut cfg));
        assert_eq!(cfg, json!({"other": true, "mcpServers": {}}));
    }

    #[test]
    fn set_refuses_non_object_servers() {
        let mut cfg = json!({"mcpServers": []});
        assert!(set_glassbox_server(&mut cfg, "x").is_err());
    }

    #[test]
    fn wrap_and_unwrap_round_trip() {
        let original = json!({
            "mcpServers": {
                "blender": {"command": "uvx", "args": ["blender-mcp"], "env": {"K": "v"}, "extra": 1}
            }
        });
        let mut cfg = original.clone();
        assert_eq!(wrap_server(&mut cfg, "blender", PROXY), WrapStatus::Wrapped);
        assert_eq!(
            cfg["mcpServers"]["blender"],
            json!({"command": PROXY, "args": ["--name","blender","--","uvx","blender-mcp"], "env": {"K":"v"}, "extra": 1})
        );
        assert_eq!(
            wrap_server(&mut cfg, "blender", PROXY),
            WrapStatus::AlreadyWrapped
        );
        // Installed elsewhere since: wrapping again points it at the new proxy.
        let moved = r"D:\GlassBox\glassbox-proxy.exe";
        assert_eq!(
            wrap_server(&mut cfg, "blender", moved),
            WrapStatus::Repointed(PROXY.into())
        );
        assert_eq!(cfg["mcpServers"]["blender"]["command"], moved);
        assert_eq!(
            cfg["mcpServers"]["blender"]["args"],
            json!(["--name", "blender", "--", "uvx", "blender-mcp"])
        );
        assert_eq!(unwrap_server(&mut cfg, "blender"), UnwrapStatus::Unwrapped);
        assert_eq!(cfg, original);
        assert_eq!(unwrap_server(&mut cfg, "blender"), UnwrapStatus::NotWrapped);
    }

    #[test]
    fn install_repoints_servers_wrapped_by_another_install() {
        let mut cfg = json!({"mcpServers": {
            "glassbox": {"command": "/old/glassbox-mcp", "args": []},
            "a": {"command": "/old/glassbox-proxy", "args": ["--name", "a", "--", "uvx", "a"]},
            "b": {"command": PROXY, "args": ["--name", "b", "--", "npx", "b"]},
            "c": {"command": "uvx", "args": ["c"]},
            "r": {"url": "https://example.invalid/mcp"}
        }});
        let before = cfg.clone();
        assert_eq!(repoint_wrapped(&mut cfg, PROXY), ["a"]);
        assert_eq!(cfg["mcpServers"]["a"]["command"], PROXY);
        assert_eq!(
            cfg["mcpServers"]["a"]["args"],
            before["mcpServers"]["a"]["args"]
        );
        for unchanged in ["glassbox", "b", "c", "r"] {
            assert_eq!(
                cfg["mcpServers"][unchanged],
                before["mcpServers"][unchanged]
            );
        }
        assert!(repoint_wrapped(&mut cfg, PROXY).is_empty());
        assert!(repoint_wrapped(&mut json!({}), PROXY).is_empty());
    }

    #[test]
    fn a_proxy_path_to_the_same_file_is_not_repointed() {
        let dir = tempfile::tempdir().unwrap();
        let name = format!("glassbox-proxy{}", std::env::consts::EXE_SUFFIX);
        let real = dir.path().join("app").join(&name);
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        std::fs::write(&real, "proxy").unwrap();
        let real = real.to_string_lossy().into_owned();
        let wrapped = |command: &str| json!({"mcpServers": {"a": {"command": command, "args": ["--name", "a", "--", "uvx", "a"]}}});

        // The same path spelled another way (`dir/./app/...`) resolves to the same file.
        let dotted = dir.path().join(".").join("app").join(&name);
        let dotted = dotted.to_string_lossy().into_owned();
        assert!(same_binary(&dotted, &real));
        let mut cfg = wrapped(&dotted);
        assert!(repoint_wrapped(&mut cfg, &real).is_empty());
        assert_eq!(
            wrap_server(&mut cfg, "a", &real),
            WrapStatus::AlreadyWrapped
        );
        assert_eq!(cfg, wrapped(&dotted));

        // A proxy that is gone, or another file: repointed.
        let gone = dir.path().join("old").join(&name);
        let gone = gone.to_string_lossy().into_owned();
        assert!(!same_binary(&gone, &real));
        let mut cfg = wrapped(&gone);
        assert_eq!(repoint_wrapped(&mut cfg, &real), ["a"]);
        assert_eq!(cfg, wrapped(&real));
        let other = dir.path().join("other").join(&name);
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::write(&other, "proxy").unwrap();
        let other = other.to_string_lossy().into_owned();
        assert!(!same_binary(&other, &real));
        let mut cfg = wrapped(&other);
        assert_eq!(repoint_wrapped(&mut cfg, &real), ["a"]);

        // macOS: `~/.local/bin/glassbox-proxy` is a symlink into the app bundle. A server wrapped
        // through either stays as it is when the other one installs.
        #[cfg(unix)]
        {
            let link = dir.path().join("bin").join(&name);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let link = link.to_string_lossy().into_owned();
            assert!(same_binary(&link, &real) && same_binary(&real, &link));
            let mut cfg = wrapped(&link);
            assert!(repoint_wrapped(&mut cfg, &real).is_empty());
            assert_eq!(cfg, wrapped(&link));
            let mut cfg = wrapped(&real);
            assert!(repoint_wrapped(&mut cfg, &link).is_empty());
            assert_eq!(
                wrap_server(&mut cfg, "a", &link),
                WrapStatus::AlreadyWrapped
            );
            assert_eq!(cfg, wrapped(&real));
        }
    }

    #[test]
    fn wrap_skips_special_servers() {
        let mut cfg = json!({
            "mcpServers": {
                "glassbox": {"command": "glassbox-mcp"},
                "remote": {"url": "https://example.com/mcp"},
                "typed": {"type": "sse", "command": "x"},
                "broken": {"args": []},
                "badargs": {"command": "x", "args": [1]},
                "notobj": 3
            }
        });
        let before = cfg.clone();
        assert_eq!(
            wrap_server(&mut cfg, "glassbox", PROXY),
            WrapStatus::IsGlassbox
        );
        assert_eq!(wrap_server(&mut cfg, "remote", PROXY), WrapStatus::Remote);
        assert_eq!(wrap_server(&mut cfg, "typed", PROXY), WrapStatus::Remote);
        assert!(matches!(
            wrap_server(&mut cfg, "broken", PROXY),
            WrapStatus::Invalid(_)
        ));
        assert!(matches!(
            wrap_server(&mut cfg, "badargs", PROXY),
            WrapStatus::Invalid(_)
        ));
        assert!(matches!(
            wrap_server(&mut cfg, "notobj", PROXY),
            WrapStatus::Invalid(_)
        ));
        assert_eq!(
            wrap_server(&mut cfg, "missing", PROXY),
            WrapStatus::NotFound
        );
        assert_eq!(cfg, before);
    }

    #[test]
    fn wrap_without_args_and_windows_command() {
        let mut cfg = json!({"mcpServers": {"fs": {"command": r"C:\Tools\fs server.exe"}}});
        assert_eq!(wrap_server(&mut cfg, "fs", PROXY), WrapStatus::Wrapped);
        assert_eq!(
            cfg["mcpServers"]["fs"]["args"],
            json!(["--name", "fs", "--", r"C:\Tools\fs server.exe"])
        );
        assert_eq!(unwrap_server(&mut cfg, "fs"), UnwrapStatus::Unwrapped);
        assert_eq!(
            cfg["mcpServers"]["fs"],
            json!({"command": r"C:\Tools\fs server.exe", "args": []})
        );
    }

    #[test]
    fn unwrap_rejects_malformed_proxy_args() {
        let mut cfg = json!({"mcpServers": {"x": {"command": PROXY, "args": ["--name", "x"]}}});
        assert!(matches!(
            unwrap_server(&mut cfg, "x"),
            UnwrapStatus::Invalid(_)
        ));
    }

    #[test]
    fn list_describes_servers() {
        let mut cfg = json!({
            "mcpServers": {
                "glassbox": {"command": "/b/glassbox-mcp"},
                "blender": {"command": "uvx", "args": ["blender-mcp"]},
                "fs": {"command": "npx", "args": ["-y", "@x/fs", "/my dir"]},
                "remote": {"url": "https://e.com"},
                "odd": 1
            }
        });
        wrap_server(&mut cfg, "blender", PROXY);
        let l = list_servers(&cfg);
        assert_eq!(l.len(), 5);
        assert!(matches!(&l[0].kind, ServerKind::GlassBox { .. }));
        assert_eq!(
            l[1].kind,
            ServerKind::Wrapped {
                command: "uvx blender-mcp".into()
            }
        );
        assert_eq!(
            l[2].kind,
            ServerKind::Stdio {
                command: "npx -y @x/fs \"/my dir\"".into()
            }
        );
        assert!(matches!(&l[3].kind, ServerKind::Remote { .. }));
        assert_eq!(l[4].kind, ServerKind::Unknown);
        assert_eq!(proxy_commands(&cfg), [PROXY]);
        assert_eq!(glassbox_command(&cfg).as_deref(), Some("/b/glassbox-mcp"));
    }

    #[test]
    fn target_selection() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("A").join("claude_desktop_config.json");
        let b = dir.path().join("B").join("claude_desktop_config.json");
        let cands = vec![a.clone(), b.clone()];
        assert!(select_targets(&cands, true, false).is_empty());
        assert_eq!(select_targets(&cands, true, true), vec![a.clone()]);
        std::fs::create_dir_all(b.parent().unwrap()).unwrap();
        assert_eq!(select_targets(&cands, true, false), vec![b.clone()]);
        assert!(select_targets(&cands, false, false).is_empty());
        std::fs::write(&b, "{}").unwrap();
        assert_eq!(select_targets(&cands, false, false), vec![b]);
    }

    #[test]
    fn finds_installed_extension() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("claude_desktop_config.json");
        assert!(glassbox_extensions(&cfg).is_empty());
        let ext = dir.path().join(EXTENSIONS_DIR);
        std::fs::create_dir_all(ext.join("local.mcpb.glassbox")).unwrap();
        std::fs::write(
            ext.join("local.mcpb.glassbox").join("manifest.json"),
            r#"{"name": "glassbox", "version": "0.1.0"}"#,
        )
        .unwrap();
        std::fs::create_dir_all(ext.join("other")).unwrap();
        std::fs::write(ext.join("other").join("manifest.json"), r#"{"name": "x"}"#).unwrap();
        std::fs::create_dir_all(ext.join("broken")).unwrap();
        std::fs::write(ext.join("broken").join("manifest.json"), "{nope").unwrap();
        let found = glassbox_extensions(&cfg);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "local.mcpb.glassbox");
        assert!(found[0].enabled);
        // No settings file and no server binary: counted, but not confirmed.
        assert!(!found[0].confirmed);
        let settings = dir.path().join(EXTENSION_SETTINGS_DIR);
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::write(
            settings.join("local.mcpb.glassbox.json"),
            r#"{"isEnabled": false}"#,
        )
        .unwrap();
        assert!(!glassbox_extensions(&cfg)[0].enabled);
        assert!(!glassbox_extensions(&cfg)[0].confirmed);

        // Enabled in the settings, but the manifest names no server binary, or it is missing.
        std::fs::write(
            settings.join("local.mcpb.glassbox.json"),
            r#"{"isEnabled": true}"#,
        )
        .unwrap();
        assert!(glassbox_extensions(&cfg)[0].enabled);
        assert!(!glassbox_extensions(&cfg)[0].confirmed);
        std::fs::write(
            ext.join("local.mcpb.glassbox").join("manifest.json"),
            r#"{"name": "glassbox", "server": {"entry_point": "server/glassbox-mcp"}}"#,
        )
        .unwrap();
        assert!(!glassbox_extensions(&cfg)[0].confirmed);
        // The binary is there (`.exe` as Claude Desktop unpacks it on Windows): confirmed.
        let server = ext.join("local.mcpb.glassbox").join("server");
        std::fs::create_dir_all(&server).unwrap();
        std::fs::write(server.join("glassbox-mcp.exe"), "").unwrap();
        assert!(glassbox_extensions(&cfg)[0].confirmed);
        std::fs::remove_file(server.join("glassbox-mcp.exe")).unwrap();
        std::fs::write(server.join("glassbox-mcp"), "").unwrap();
        assert!(glassbox_extensions(&cfg)[0].confirmed);
        // A settings file without a boolean `isEnabled` is not a confirmation.
        std::fs::write(settings.join("local.mcpb.glassbox.json"), r#"{}"#).unwrap();
        assert!(glassbox_extensions(&cfg)[0].enabled);
        assert!(!glassbox_extensions(&cfg)[0].confirmed);
    }

    #[test]
    fn a_confirmed_extension_wins_over_a_leftover_folder() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("claude_desktop_config.json");
        assert_eq!(serving_extension(&cfg), None);
        let ext = dir.path().join(EXTENSIONS_DIR);
        let settings = dir.path().join(EXTENSION_SETTINGS_DIR);
        std::fs::create_dir_all(&settings).unwrap();
        // "a.old" sorts first: a folder left behind (no settings, no server binary).
        // "b.new" is enabled in the settings and has its server binary.
        for id in ["a.old", "b.new"] {
            std::fs::create_dir_all(ext.join(id).join("server")).unwrap();
            std::fs::write(
                ext.join(id).join("manifest.json"),
                r#"{"name": "glassbox", "server": {"entry_point": "server/glassbox-mcp"}}"#,
            )
            .unwrap();
        }
        assert_eq!(serving_extension(&cfg).unwrap().id, "a.old");
        assert!(!serving_extension(&cfg).unwrap().confirmed);
        std::fs::write(settings.join("b.new.json"), r#"{"isEnabled": true}"#).unwrap();
        std::fs::write(ext.join("b.new").join("server").join("glassbox-mcp"), "").unwrap();
        let e = serving_extension(&cfg).unwrap();
        assert_eq!(e.id, "b.new");
        assert!(e.confirmed);
        // Disabled extensions never serve.
        std::fs::write(settings.join("a.old.json"), r#"{"isEnabled": false}"#).unwrap();
        std::fs::write(settings.join("b.new.json"), r#"{"isEnabled": false}"#).unwrap();
        assert_eq!(serving_extension(&cfg), None);
    }
}
