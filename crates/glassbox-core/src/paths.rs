//! Platform paths used by GlassBox.
//!
//! Claude Desktop's config location is not fixed on Windows: the Microsoft Store / MSIX build
//! virtualises `%APPDATA%` into its package folder, and newer builds have used other locations.
//! [`claude_desktop_config_candidates`] therefore returns every known location, and callers
//! (installer, doctor) operate on each one that exists.

use std::path::{Path, PathBuf};

/// Environment variable that overrides the IPC endpoint (named pipe name on Windows, socket file
/// path elsewhere). Useful for tests and for running two GlassBox instances side by side.
pub const ENV_SOCKET: &str = "GLASSBOX_SOCKET";

/// Environment variable that overrides the GlassBox data directory.
pub const ENV_DATA_DIR: &str = "GLASSBOX_DATA_DIR";

/// The user's home directory.
pub fn home_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf())
}

/// GlassBox's own data directory (preview sandbox, logs, settings).
///
/// * Windows: `%LOCALAPPDATA%\GlassBox\GlassBox\data`
/// * macOS: `~/Library/Application Support/dev.GlassBox.GlassBox`
/// * Linux: `$XDG_DATA_HOME/glassbox`
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(ENV_DATA_DIR).filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    directories::ProjectDirs::from("dev", "GlassBox", "GlassBox")
        .map(|p| p.data_local_dir().to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir().join("glassbox"))
}

/// Directory where `glassbox-mcp` writes files from the `preview_write` tool. The app's preview
/// server serves it. Each Claude Desktop conversation gets its own subdirectory (see
/// [`preview_sandbox_for`]).
pub fn preview_sandbox_dir() -> PathBuf {
    data_dir().join("preview")
}

/// Sandbox subdirectory for one preview project. `project` is sanitised to `[A-Za-z0-9_-]`, so it
/// can never escape the sandbox.
pub fn preview_sandbox_for(project: &str) -> PathBuf {
    preview_sandbox_dir().join(sanitize_component(project, "default"))
}

/// The 0.2 settings file (JSON). Since 0.3 it is only read once, to migrate it into
/// [`app_config_file`], and then kept as `settings.json.v2-backup`.
pub fn app_settings_file() -> PathBuf {
    data_dir().join("settings.json")
}

/// The app's preferences (`config.toml`): commented, human-editable, applied while it runs.
pub fn app_config_file() -> PathBuf {
    data_dir().join("config.toml")
}

/// What the app remembers about its layout (`state.json`): tile sizes, order, window positions.
pub fn app_state_file() -> PathBuf {
    data_dir().join("state.json")
}

/// The version of the app that is running (`app-version`): the app writes its version there
/// once it listens on the IPC endpoint and removes the file when it quits, so `glassbox doctor`
/// can tell when the running app is from another release than the installed binaries. A crash
/// leaves it behind until the next app starts, so it only means something while an app runs.
pub fn app_version_file() -> PathBuf {
    data_dir().join("app-version")
}

/// The AppUserModelID GlassBox's Windows notifications are attributed to (registered under
/// `HKCU\Software\Classes\AppUserModelId\<id>` the first time one is shown).
pub const NOTIFICATIONS_AUMID: &str = "GlassBox.App";

/// The marker the app writes once it registered [`NOTIFICATIONS_AUMID`]: `glassbox uninstall`
/// removes the registration only when it is there.
pub fn notifications_marker() -> PathBuf {
    data_dir().join("notifications-registered")
}

/// The list of Claude Code chats shown with `/glassbox on` (see [`crate::watch::WatchList`]).
pub fn watch_list_file() -> PathBuf {
    data_dir().join("watched-chats.json")
}

/// Keeps only `[A-Za-z0-9_-]`, truncates to 64 chars, falls back to `fallback` when empty.
pub fn sanitize_component(s: &str, fallback: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

/// Where the IPC endpoint lives, in a form [`crate::ipc`] can turn into a socket name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    /// A namespaced name (a named pipe `\\.\pipe\<name>` on Windows).
    Namespaced(String),
    /// A filesystem socket path (Unix domain socket).
    File(PathBuf),
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Endpoint::Namespaced(n) if cfg!(windows) => write!(f, r"\\.\pipe\{n}"),
            Endpoint::Namespaced(n) => write!(f, "@{n}"),
            Endpoint::File(p) => write!(f, "{}", p.display()),
        }
    }
}

/// The endpoint the app listens on and producers connect to.
///
/// * Windows: named pipe `\\.\pipe\glassbox-<SID>`, named after the current user's security
///   identifier (unique per account, unlike the user name). The app creates the pipe with a
///   security descriptor that is owned by that user and grants access only to that user and
///   SYSTEM, and producers refuse to talk to a pipe owned by anyone else, so another local user
///   can neither inject events nor squat the name to receive them.
/// * Unix: a socket file in `$XDG_RUNTIME_DIR` (mode 0700 per user) or, failing that, in a
///   private `glassbox-<uid>` directory (mode 0700, owner-checked) under the temp dir. The socket
///   is never placed directly in a shared directory such as `/tmp`, and both ends check that the
///   peer runs as the same uid. Abstract-namespace sockets are not used on Linux because any local
///   user could connect to them.
///
/// [`ENV_SOCKET`] overrides the endpoint (the peer identity checks still apply).
pub fn ipc_endpoint() -> Endpoint {
    if let Some(over) = socket_override() {
        let s = over.to_string_lossy().into_owned();
        return if cfg!(windows) {
            Endpoint::Namespaced(s.trim_start_matches(r"\\.\pipe\").to_string())
        } else {
            Endpoint::File(PathBuf::from(s))
        };
    }
    default_endpoint()
}

/// True when [`ENV_SOCKET`] chooses the endpoint (the caller then owns its directory).
pub fn ipc_endpoint_overridden() -> bool {
    socket_override().is_some()
}

fn socket_override() -> Option<std::ffi::OsString> {
    std::env::var_os(ENV_SOCKET).filter(|v| !v.is_empty())
}

#[cfg(windows)]
fn default_endpoint() -> Endpoint {
    match crate::ipc_auth::current_user_sid() {
        Ok(sid) => Endpoint::Namespaced(format!("glassbox-{sid}")),
        // Practically unreachable. Producers verify the pipe owner against the same SID lookup, so
        // a pipe found under this fallback name is never trusted.
        Err(_) => Endpoint::Namespaced(format!(
            "glassbox-user-{}",
            sanitize_component(&current_user(), "unknown")
        )),
    }
}

#[cfg(unix)]
fn default_endpoint() -> Endpoint {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        Some(dir) => {
            let user = sanitize_component(&current_user(), "user");
            Endpoint::File(PathBuf::from(dir).join(format!("glassbox-{user}.sock")))
        }
        None => {
            let uid = crate::ipc_auth::current_uid();
            Endpoint::File(
                std::env::temp_dir()
                    .join(format!("glassbox-{uid}"))
                    .join("glassbox.sock"),
            )
        }
    }
}

#[cfg(not(any(windows, unix)))]
fn default_endpoint() -> Endpoint {
    let user = sanitize_component(&current_user(), "user");
    Endpoint::File(std::env::temp_dir().join(format!("glassbox-{user}.sock")))
}

fn current_user() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_default()
}

/// Every location where Claude Desktop may read `claude_desktop_config.json` on this platform,
/// most likely first. Paths are returned whether or not they exist; filter with `Path::exists`.
pub fn claude_desktop_config_candidates() -> Vec<PathBuf> {
    const FILE: &str = "claude_desktop_config.json";
    let mut out = Vec::new();
    let Some(home) = home_dir() else { return out };

    if cfg!(target_os = "macos") {
        out.push(home.join("Library/Application Support/Claude").join(FILE));
    } else if cfg!(windows) {
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(r"AppData\Roaming"));
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(r"AppData\Local"));
        out.push(appdata.join("Claude").join(FILE));
        // MSIX virtualised location: %LOCALAPPDATA%\Packages\Claude_<hash>\LocalCache\Roaming\Claude
        out.extend(
            glob_dirs(&local.join("Packages"), |n| n.starts_with("Claude_"))
                .into_iter()
                .map(|p| p.join(r"LocalCache\Roaming\Claude").join(FILE)),
        );
        // Reported for newer MSIX builds: %LOCALAPPDATA%\Claude-Data\<package family>\
        for base in ["Claude-Data", "Claude-3p"] {
            out.extend(
                glob_dirs(&local.join(base), |_| true)
                    .into_iter()
                    .map(|p| p.join(FILE)),
            );
        }
    } else {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        out.push(config.join("Claude").join(FILE));
    }
    out
}

/// Directories where Claude Desktop writes its logs (`mcp.log`, `mcp-server-<name>.log`).
pub fn claude_desktop_log_dirs() -> Vec<PathBuf> {
    claude_desktop_config_candidates()
        .into_iter()
        .filter_map(|cfg| {
            let dir = cfg.parent()?.to_path_buf();
            if cfg!(target_os = "macos") {
                Some(home_dir()?.join("Library/Logs/Claude"))
            } else {
                Some(dir.join("logs"))
            }
        })
        .fold(Vec::new(), |mut acc, p| {
            if !acc.contains(&p) {
                acc.push(p);
            }
            acc
        })
}

/// Claude Code's config directory: `$CLAUDE_CONFIG_DIR` or `~/.claude`.
pub fn claude_code_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    home_dir().map(|h| h.join(".claude"))
}

/// Claude Code's user settings file, where the installer registers the GlassBox hooks.
pub fn claude_code_settings_file() -> Option<PathBuf> {
    claude_code_dir().map(|d| d.join("settings.json"))
}

/// Where `glassbox install` writes the `glassbox` skill (the `/glassbox` command):
/// `<Claude Code dir>/skills/glassbox/SKILL.md`.
pub fn claude_code_skill_file() -> Option<PathBuf> {
    claude_code_dir().map(|d| d.join("skills").join("glassbox").join("SKILL.md"))
}

/// Claude Code's user-scope MCP config (`~/.claude.json`), where `claude mcp add --scope user`
/// writes. The installer prefers running `claude mcp add` and only falls back to this file.
pub fn claude_code_user_mcp_file() -> Option<PathBuf> {
    home_dir().map(|h| h.join(".claude.json"))
}

/// Environment variable naming Codex's home directory (as Codex itself reads it).
pub const ENV_CODEX_HOME: &str = "CODEX_HOME";

/// Environment variable that overrides the `~/.agents` directory where agent skills live (tests).
pub const ENV_AGENTS_DIR: &str = "GLASSBOX_AGENTS_DIR";

/// Codex's home directory: `$CODEX_HOME` or `~/.codex` (shared by the Codex CLI and desktop app).
pub fn codex_home() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(ENV_CODEX_HOME).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    home_dir().map(|h| h.join(".codex"))
}

/// Codex's user hooks file, `$CODEX_HOME/hooks.json`.
pub fn codex_hooks_file() -> Option<PathBuf> {
    codex_home().map(|d| d.join("hooks.json"))
}

/// Codex's user config, `$CODEX_HOME/config.toml` (GlassBox only reads it).
pub fn codex_config_file() -> Option<PathBuf> {
    codex_home().map(|d| d.join("config.toml"))
}

/// Where `glassbox install --codex` writes the `glassbox` skill (`$glassbox on`):
/// `~/.agents/skills/glassbox/SKILL.md` (`$GLASSBOX_AGENTS_DIR` replaces `~/.agents`).
pub fn agents_skill_file() -> Option<PathBuf> {
    let dir = match std::env::var_os(ENV_AGENTS_DIR).filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => home_dir()?.join(".agents"),
    };
    Some(dir.join("skills").join("glassbox").join("SKILL.md"))
}

/// Directory of the running executable (installed binaries are siblings of each other).
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

/// Path of a sibling GlassBox binary (`glassbox-app`, `glassbox-hook`, ...), with the platform's
/// executable suffix.
pub fn sibling_binary(name: &str) -> Option<PathBuf> {
    exe_dir().map(|d| d.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
}

fn glob_dirs(parent: &Path, keep: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut v: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter(|e| keep(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_component("../../etc/passwd", "x"), "etcpasswd");
        assert_eq!(sanitize_component("", "x"), "x");
        assert_eq!(sanitize_component("a b-c_d", "x"), "ab-c_d");
        assert_eq!(sanitize_component(&"a".repeat(200), "x").len(), 64);
    }

    #[test]
    fn sandbox_cannot_escape() {
        let p = preview_sandbox_for("..\\..\\Windows");
        assert!(p.starts_with(preview_sandbox_dir()));
    }

    #[test]
    fn config_candidates_nonempty() {
        let c = claude_desktop_config_candidates();
        assert!(!c.is_empty());
        assert!(c.iter().all(|p| p.ends_with("claude_desktop_config.json")));
    }
}
