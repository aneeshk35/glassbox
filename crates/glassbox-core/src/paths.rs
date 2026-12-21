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
///
/// With no home directory it falls back to the temp dir (`glassbox-data-<uid>` on macOS and
/// Linux, so it is never a name another user could have made first in a shared `/tmp`).
/// Whatever creates or writes it should go through [`ensure_data_dir`] or
/// [`create_private_dir_all`], which keep it private on macOS and Linux.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(ENV_DATA_DIR).filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    directories::ProjectDirs::from("dev", "GlassBox", "GlassBox")
        .map(|p| p.data_local_dir().to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir().join(temp_data_dir_name()))
}

#[cfg(unix)]
fn temp_data_dir_name() -> String {
    format!("glassbox-data-{}", crate::ipc_auth::current_uid())
}

#[cfg(not(unix))]
fn temp_data_dir_name() -> String {
    "glassbox".to_string()
}

/// Creates GlassBox's data directory ([`data_dir`]) if needed and returns it.
///
/// On macOS and Linux it holds chat titles, project folders and every page Claude previewed, so
/// it is made private: created with mode 0700, and an existing one that belongs to this user
/// but is open to others (made by an older GlassBox under the usual umask 022) is tightened to
/// 0700. One that belongs to someone else is refused. Missing parent directories (e.g.
/// `~/.local/share`) are created with the default mode. On Windows the data directory is under
/// `%LOCALAPPDATA%`, which only the user can read, and it is simply created.
pub fn ensure_data_dir() -> std::io::Result<PathBuf> {
    let dir = data_dir();
    make_private_dir(&dir)?;
    Ok(dir)
}

/// Creates `dir` and its missing parents, privately on macOS and Linux: directories it creates
/// get mode 0700, and when `dir` is inside [`data_dir`] the data directory itself is made
/// private first (see [`ensure_data_dir`]). Existing directories other than the data directory
/// keep their mode. On Windows: [`std::fs::create_dir_all`].
pub fn create_private_dir_all(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        if dir.starts_with(data_dir()) {
            ensure_data_dir()?;
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Opens a new file at `path` for writing (failing if it exists), with mode 0600 on macOS and
/// Linux so only its owner can read it. For the temp file of an atomic write: the rename keeps
/// the mode.
pub fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// Creates `dir` (parents with the default mode) and makes it a private directory of this user:
/// see [`ensure_data_dir`].
#[cfg(unix)]
fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    // Followed if it is a link: a data directory moved elsewhere and linked back is fine, as
    // long as what it points to is ours.
    let meta = std::fs::metadata(dir)?;
    if !meta.is_dir() {
        return Err(std::io::Error::other(format!(
            "{} is not a directory",
            dir.display()
        )));
    }
    if meta.uid() != crate::ipc_auth::current_uid() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "{} belongs to uid {}, not to you",
                dir.display(),
                meta.uid()
            ),
        ));
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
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

/// Whether `path` names a plain file on this machine that GlassBox may open for reading on its
/// own initiative (the disk re-read after an agent's edit, whose path the agent chose).
///
/// Refused, on every platform, without touching the filesystem:
/// * anything starting with two separators (`\\host\share`, `//host/share`, `\\host@SSL\x`,
///   `\\?\UNC\host\share`, `\\?\C:\x`, `\\.\pipe\x`, `\\.\COM1`): opening a UNC path makes
///   Windows connect to that host over SMB or WebDAV and offer the user's NTLM credentials, and
///   `\\?\` / `\\.\` paths reach devices and the object namespace;
/// * NT object paths (`\??\UNC\host\share`), which Win32 file APIs pass through as they are;
/// * an empty path or one containing NUL.
///
/// Also refused on Windows: a final component that is a DOS device name (`CON`, `NUL`, `AUX`,
/// `PRN`, `COM1`..`COM9`, `LPT1`..`LPT9`, `CONIN$`, `CONOUT$`, with or without an extension),
/// which would open a console or a port instead of a file. On macOS and Linux: paths under the
/// `/net` automounter, where looking a name up mounts that host's NFS exports.
///
/// A mapped network drive (`Z:\x`) cannot be told apart from a local one without asking the OS,
/// so it is allowed: mapping it was the user's own choice, not the agent's.
pub fn is_plain_local_path(path: &str) -> bool {
    let p = path.trim_start();
    if p.is_empty() || p.contains('\0') {
        return false;
    }
    let is_sep = |c: char| c == '/' || c == '\\';
    let mut chars = p.chars();
    let (first, second) = (chars.next(), chars.next());
    if first.is_some_and(is_sep) && second.is_some_and(is_sep) {
        return false;
    }
    // `\??\…` (and its `/` spellings): an NT object-manager path.
    let b = p.as_bytes();
    if b.len() >= 4 && is_sep(b[0] as char) && &b[1..3] == b"??" && is_sep(b[3] as char) {
        return false;
    }
    if cfg!(windows) {
        let last = p.rsplit(is_sep).next().unwrap_or(p);
        if is_dos_device_name(last) {
            return false;
        }
    }
    // The `/net` automounter (on by default on macOS) mounts the named host's exports.
    !(cfg!(unix) && (p == "/net" || p.starts_with("/net/")))
}

/// Whether a final path component is a reserved DOS device name, which Windows opens as that
/// device whatever the folder and extension (`C:\x\nul.txt` is `NUL`).
fn is_dos_device_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    let stem = stem.trim_end_matches([' ', ':']).to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            }),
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
/// * macOS / Linux: `glassbox.sock` in a private directory (mode 0700, owner-checked) whose path
///   depends only on the effective uid, never on the environment, because MCP clients such as
///   Claude Desktop start servers with a reduced one (no `TMPDIR`, no `XDG_RUNTIME_DIR`):
///   `/run/user/<uid>/glassbox/` when `/run/user/<uid>` is a directory owned by this user (a
///   systemd login session), otherwise `/tmp/glassbox-<uid>/`. At most 43 bytes, well under
///   macOS's 104-byte socket path limit. The socket is never placed directly in a shared
///   directory such as `/tmp`, and both ends check that the peer runs as the same uid.
///   Abstract-namespace sockets are not used on Linux because any local user could connect to
///   them.
///
/// [`ENV_SOCKET`] overrides the endpoint (the peer identity checks still apply). Producers also
/// try the places older GlassBox apps listened on (see [`ipc_endpoint_candidates`]).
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

/// Every endpoint a producer tries, in order. The first is always [`ipc_endpoint`], the one the
/// app binds. On macOS and Linux (unless [`ENV_SOCKET`] is set) the rest are where an app may
/// still listen: the other fixed per-uid directory (`/tmp/glassbox-<uid>/` when `/run/user/<uid>`
/// is used, should the login session have appeared after the app started) and the paths GlassBox
/// 0.3.1 and earlier derived from `XDG_RUNTIME_DIR`, the user name and `TMPDIR`, so a new hook or
/// MCP server still reaches an app that was started before an upgrade. Connecting to a missing
/// socket fails at once, so the extra candidates cost nothing when the first one answers.
pub fn ipc_endpoint_candidates() -> Vec<Endpoint> {
    if socket_override().is_some() {
        return vec![ipc_endpoint()];
    }
    default_endpoint_candidates()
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

#[cfg(not(any(windows, unix)))]
fn default_endpoint() -> Endpoint {
    let user = sanitize_component(&current_user(), "user");
    Endpoint::File(std::env::temp_dir().join(format!("glassbox-{user}.sock")))
}

#[cfg(not(unix))]
fn default_endpoint_candidates() -> Vec<Endpoint> {
    vec![default_endpoint()]
}

#[cfg(unix)]
fn default_endpoint() -> Endpoint {
    let uid = crate::ipc_auth::current_uid();
    Endpoint::File(unix_socket_path(uid, run_user_dir_is_ours(uid)))
}

#[cfg(unix)]
fn default_endpoint_candidates() -> Vec<Endpoint> {
    let uid = crate::ipc_auth::current_uid();
    let legacy_xdg = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    unix_socket_candidates(
        uid,
        run_user_dir_is_ours(uid),
        legacy_xdg.as_deref(),
        &current_user(),
        &std::env::temp_dir(),
    )
    .into_iter()
    .map(Endpoint::File)
    .collect()
}

/// Whether `/run/user/<uid>` (the systemd login session's runtime directory, the same for every
/// process of the user whatever its environment) exists and belongs to `uid`.
#[cfg(unix)]
fn run_user_dir_is_ours(uid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(format!("/run/user/{uid}"))
        .is_ok_and(|m| m.file_type().is_dir() && m.uid() == uid)
}

/// The socket the app binds on macOS and Linux: `/run/user/<uid>/glassbox/glassbox.sock` when
/// that runtime directory is the user's (`run_user_ok`), else `/tmp/glassbox-<uid>/glassbox.sock`.
/// Only the uid goes into it, so every process of the user agrees on it.
#[cfg_attr(not(unix), allow(dead_code))]
fn unix_socket_path(uid: u32, run_user_ok: bool) -> PathBuf {
    if run_user_ok {
        PathBuf::from(format!("/run/user/{uid}/glassbox/glassbox.sock"))
    } else {
        PathBuf::from(format!("/tmp/glassbox-{uid}/glassbox.sock"))
    }
}

/// [`unix_socket_path`] followed by the other places an app of this user may listen (see
/// [`ipc_endpoint_candidates`]), without duplicates. `legacy_xdg`, `legacy_user` and
/// `legacy_tmp` are the `XDG_RUNTIME_DIR`, user name and temp dir GlassBox 0.3.1 built its path
/// from.
#[cfg_attr(not(unix), allow(dead_code))]
fn unix_socket_candidates(
    uid: u32,
    run_user_ok: bool,
    legacy_xdg: Option<&Path>,
    legacy_user: &str,
    legacy_tmp: &Path,
) -> Vec<PathBuf> {
    let mut out = vec![unix_socket_path(uid, run_user_ok)];
    out.push(unix_socket_path(uid, false));
    // Which of these an older app used depended on its own environment, not this process's:
    // try both.
    if let Some(dir) = legacy_xdg {
        out.push(dir.join(format!(
            "glassbox-{}.sock",
            sanitize_component(legacy_user, "user")
        )));
    }
    out.push(
        legacy_tmp
            .join(format!("glassbox-{uid}"))
            .join("glassbox.sock"),
    );
    let mut seen = Vec::with_capacity(out.len());
    out.retain(|p| {
        let new = !seen.contains(p);
        if new {
            seen.push(p.clone());
        }
        new
    });
    out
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
    fn private_dirs_and_files_are_created() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let nested = tmp.path().join("a").join("b");
        create_private_dir_all(&nested).expect("create");
        create_private_dir_all(&nested).expect("exists is fine");
        assert!(nested.is_dir());
        let data = tmp.path().join("share").join("glassbox");
        make_private_dir(&data).expect("data dir");
        make_private_dir(&data).expect("again");
        let file = nested.join("x.json");
        drop(create_private_file(&file).expect("new file"));
        assert!(
            create_private_file(&file).is_err(),
            "never opens an existing file"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode(&tmp.path().join("a")), 0o700);
            assert_eq!(mode(&nested), 0o700);
            assert_eq!(mode(&file), 0o600);
            assert_eq!(mode(&data), 0o700);
            // A data directory an older GlassBox made under umask 022 is tightened.
            std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            make_private_dir(&data).expect("tighten");
            assert_eq!(mode(&data), 0o700);
            // Other existing directories keep their mode.
            std::fs::set_permissions(&nested, std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
            create_private_dir_all(&nested).expect("exists");
            assert_eq!(mode(&nested), 0o755);
            // A file in its place is refused.
            assert!(make_private_dir(&file).is_err());
        }
    }

    #[test]
    fn unix_socket_path_depends_only_on_the_uid() {
        let p = |v: &[PathBuf]| {
            v.iter()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .collect::<Vec<_>>()
        };
        // The bound path ignores the environment entirely.
        assert_eq!(
            unix_socket_path(501, false),
            PathBuf::from("/tmp/glassbox-501/glassbox.sock")
        );
        assert_eq!(
            unix_socket_path(1000, true),
            PathBuf::from("/run/user/1000/glassbox/glassbox.sock")
        );
        // Well under macOS's 104-byte sun_path (including the NUL) for the largest uid.
        for run in [false, true] {
            let longest = unix_socket_path(u32::MAX, run);
            assert!(longest.as_os_str().len() < 100, "{longest:?}");
        }
        // Producers fall back to the other fixed directory and to the 0.3.1 paths.
        let c = unix_socket_candidates(
            1000,
            true,
            Some(Path::new("/run/user/1000")),
            "ann",
            Path::new("/tmp"),
        );
        assert_eq!(
            p(&c),
            [
                "/run/user/1000/glassbox/glassbox.sock",
                "/tmp/glassbox-1000/glassbox.sock",
                "/run/user/1000/glassbox-ann.sock",
            ]
        );
        // macOS without the reduced environment: the old app's TMPDIR path is tried second.
        let c = unix_socket_candidates(501, false, None, "", Path::new("/var/folders/x/T"));
        assert_eq!(
            p(&c),
            [
                "/tmp/glassbox-501/glassbox.sock",
                "/var/folders/x/T/glassbox-501/glassbox.sock",
            ]
        );
    }

    #[test]
    fn network_and_device_paths_are_not_plain_local() {
        for p in [
            r"\\host\share\x.txt",
            r"\\attacker.example@SSL\s\x.txt",
            r"\\attacker.example@80\DavWWWRoot\x",
            "//host/share/x.txt",
            r"\/host/share",
            r"/\host\share",
            r"  \\host\share",
            r"\\?\UNC\host\share\x",
            r"\\?\C:\x.txt",
            r"\\?\GLOBALROOT\Device\Mup\host\share",
            r"\\.\pipe\glassbox",
            r"\\.\C:",
            r"\??\UNC\host\share\x",
            "/??/UNC/host/share",
            "",
            "   ",
            "/w/a\0b",
        ] {
            assert!(!is_plain_local_path(p), "{p:?}");
        }
        for p in [
            "/w/src/lib.rs",
            r"C:\w\src\lib.rs",
            "C:/w/lib.rs",
            r"\w\lib.rs",
            "relative/lib.rs",
            "/w/console.rs",
            "/w/com10.rs",
            "/w/?/x",
            "/network/x",
        ] {
            assert!(is_plain_local_path(p), "{p:?}");
        }
        let devices = [
            r"C:\w\CON",
            r"C:\w\nul.txt",
            r"C:\w\aux.rs",
            "C:/w/com1",
            r"C:\w\LPT9.log",
            r"C:\w\COM¹",
            r"C:\w\conout$",
            r"C:\w\nul ",
        ];
        for p in devices {
            assert_eq!(is_plain_local_path(p), !cfg!(windows), "{p:?}");
        }
        for p in ["/net/host/export/x", "/net"] {
            assert_eq!(is_plain_local_path(p), !cfg!(unix), "{p:?}");
        }
        // Never panics on non-ASCII names.
        assert!(is_plain_local_path(r"C:\w\ÄÄ"));
        assert!(is_plain_local_path(r"C:\w\Ä"));
    }

    #[test]
    fn config_candidates_nonempty() {
        let c = claude_desktop_config_candidates();
        assert!(!c.is_empty());
        assert!(c.iter().all(|p| p.ends_with("claude_desktop_config.json")));
    }
}
