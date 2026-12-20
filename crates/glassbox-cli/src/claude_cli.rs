//! Driving the `claude` (Claude Code) CLI for MCP registration.
//!
//! GlassBox never edits `~/.claude.json` itself; it runs `claude mcp add/remove/get` and, when
//! `claude` is not on `PATH`, prints the command for the user to run.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

/// Name the Claude Code MCP server is registered under.
pub const MCP_NAME: &str = "glassbox";

/// How long a `claude mcp ...` invocation may take before it is killed.
pub const CLAUDE_TIMEOUT: Duration = Duration::from_secs(30);

/// Most output captured from a child process, per stream.
pub const MAX_CAPTURE_BYTES: usize = 64 * 1024;

/// Finds `name` on `PATH` (`PATHEXT` extensions on Windows: `claude` is usually `claude.exe`
/// from the native installer or `claude.cmd` from npm).
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    find_in(&path, name)
}

/// Overrides the folder [`find_claude`] searches when `claude` is not on `PATH` (tests: on
/// Windows the home folder does not follow `USERPROFILE`, so without it a test would find the
/// machine's real `claude`).
pub const ENV_CLAUDE_BIN_DIR: &str = "GLASSBOX_CLAUDE_BIN_DIR";

/// Finds the Claude Code CLI: on `PATH`, else where Claude's native installer puts it
/// (`~/.local/bin`), a folder that installer does not always add to `PATH`.
pub fn find_claude() -> Option<PathBuf> {
    find_on_path("claude").or_else(|| {
        let dir = match std::env::var_os(ENV_CLAUDE_BIN_DIR).filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => glassbox_core::paths::home_dir()?.join(".local").join("bin"),
        };
        native_claude(&dir)
    })
}

/// The native installer's `claude` in `dir` (its `~/.local/bin`), when it is there.
pub fn native_claude(dir: &Path) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    };
    let p = dir.join(exe);
    is_executable(&p).then_some(p)
}

/// Where [`find_claude`] looks, for messages when it finds nothing.
pub const CLAUDE_NOT_FOUND: &str = "`claude` is not on PATH or in ~/.local/bin";

/// [`find_on_path`] with an explicit `PATH` value. Empty and relative entries (`.`,
/// `node_modules\.bin`) are skipped: they resolve against the current folder, which may be a
/// repository just cloned, and GlassBox must not run a `claude` script shipped there (the same
/// rule as `glassbox-mcp`'s app lookup; see docs/SECURITY.md).
pub fn find_in(path_var: &OsStr, name: &str) -> Option<PathBuf> {
    let exts: Vec<String> = if cfg!(windows) {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        pathext
            .split(';')
            .filter(|e| !e.is_empty())
            .map(str::to_ascii_lowercase)
            .collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(path_var) {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            continue;
        }
        for ext in &exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    p.is_file()
}

/// Output of a finished (or killed) child process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOutput {
    /// Exit code; `None` if killed by the timeout or a signal.
    pub code: Option<i32>,
    /// Captured standard output (at most [`MAX_CAPTURE_BYTES`]).
    pub stdout: String,
    /// Captured standard error (at most [`MAX_CAPTURE_BYTES`]).
    pub stderr: String,
    /// The process was killed because it exceeded the timeout.
    pub timed_out: bool,
}

impl RunOutput {
    /// Exit code 0.
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

fn capture(mut r: impl Read + Send + 'static) -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = MAX_CAPTURE_BYTES.saturating_sub(kept.len());
                    kept.extend_from_slice(&buf[..n.min(room)]);
                }
            }
        }
        let _ = tx.send(String::from_utf8_lossy(&kept).into_owned());
    });
    rx
}

/// Runs `program args...` with null stdin, captured (bounded) output and a hard timeout.
pub fn run_with_timeout(
    program: &Path,
    args: &[&str],
    envs: &[(&str, &str)],
    timeout: Duration,
) -> Result<RunOutput> {
    run_with_timeout_in(program, args, envs, timeout, None)
}

/// [`run_with_timeout`] in the working folder `cwd` (else this process's own).
pub fn run_with_timeout_in(
    program: &Path,
    args: &[&str],
    envs: &[(&str, &str)],
    timeout: Duration,
    cwd: Option<&Path>,
) -> Result<RunOutput> {
    let mut command = Command::new(program);
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    let mut child = command
        .args(args)
        .envs(envs.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot run {}", program.display()))?;
    let out = child.stdout.take().map(capture);
    let err = child.stderr.take().map(capture);
    let start = Instant::now();
    let (code, timed_out) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (status.code(), false),
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                break (None, true);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => {
                let _ = child.kill();
                return Err(e).context("waiting for child process");
            }
        }
    };
    // A grandchild (e.g. node behind claude.cmd) may hold the pipes open after the direct child
    // exited; wait only briefly for the reader threads, they end on their own when the pipes close.
    let join = |rx: Option<std::sync::mpsc::Receiver<String>>| {
        let wait = if timed_out {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(2)
        };
        rx.and_then(|rx| rx.recv_timeout(wait).ok())
            .unwrap_or_default()
    };
    Ok(RunOutput {
        code,
        stdout: join(out),
        stderr: join(err),
        timed_out,
    })
}

/// Arguments of `claude mcp add` for the GlassBox server.
pub fn mcp_add_args(mcp_path: &str) -> Vec<String> {
    ["mcp", "add", "--scope", "user", MCP_NAME, "--", mcp_path]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// Arguments of `claude mcp remove` for the GlassBox server.
pub fn mcp_remove_args() -> Vec<String> {
    ["mcp", "remove", "--scope", "user", MCP_NAME]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// Arguments of `claude mcp get` for the GlassBox server.
pub fn mcp_get_args() -> Vec<String> {
    ["mcp", "get", MCP_NAME]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// Renders a command line for the user to copy, quoting arguments with spaces.
pub fn display_command(program: &str, args: &[String]) -> String {
    std::iter::once(program.to_string())
        .chain(args.iter().cloned())
        .map(|a| {
            if a.is_empty() || a.contains(char::is_whitespace) || a.contains('"') {
                format!("\"{}\"", a.replace('"', "\\\""))
            } else {
                a
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Runs `claude` with `args`. `GLASSBOX_AUTOLAUNCH=0` is set so that a health check of the
/// GlassBox MCP server (which `claude mcp get` performs) does not pop up the app.
pub fn run_claude(claude: &Path, args: &[String]) -> Result<RunOutput> {
    run_claude_in(claude, args, None)
}

/// [`run_claude`] in the working folder `cwd`. Claude Code reads local- and project-scope MCP
/// servers from the folder it runs in, so `claude mcp get` run in an empty folder shows the
/// user-scope entry rather than a project's own `glassbox`.
pub fn run_claude_in(claude: &Path, args: &[String], cwd: Option<&Path>) -> Result<RunOutput> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_with_timeout_in(
        claude,
        &refs,
        &[("GLASSBOX_AUTOLAUNCH", "0")],
        CLAUDE_TIMEOUT,
        cwd,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_lookup_finds_only_real_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = std::env::join_paths([dir.path()]).unwrap();
        assert!(find_in(&path, "claude").is_none());
        let name = if cfg!(windows) {
            "claude.cmd"
        } else {
            "claude"
        };
        let f = dir.path().join(name);
        std::fs::write(&f, "echo").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(find_in(&path, "claude"), Some(f));
    }

    #[test]
    fn path_lookup_skips_relative_entries() {
        // A relative PATH entry resolves against the current folder; a `claude` there is never
        // run. The test's current folder is the crate, so plant the file under it by a relative
        // path and check only the absolute form finds it.
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let name = if cfg!(windows) {
            "claude.cmd"
        } else {
            "claude"
        };
        let f = dir.path().join(name);
        std::fs::write(&f, "echo").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let rel = dir
            .path()
            .strip_prefix(env!("CARGO_MANIFEST_DIR"))
            .unwrap()
            .to_path_buf();
        assert!(rel.is_relative());
        let cwd = std::env::current_dir().unwrap();
        assert!(
            cwd.join(&rel).join(name).is_file(),
            "tests run in the crate folder"
        );
        let path = std::env::join_paths([rel.clone(), PathBuf::from(".")]).unwrap();
        assert_eq!(find_in(&path, "claude"), None);
        let path = std::env::join_paths([rel, dir.path().to_path_buf()]).unwrap();
        assert_eq!(find_in(&path, "claude"), Some(f));
    }

    #[test]
    fn the_native_installers_claude_is_found_in_its_folder() {
        let bin = tempfile::tempdir().unwrap();
        assert!(native_claude(bin.path()).is_none());
        let f = bin.path().join(if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        });
        std::fs::write(&f, "echo").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(native_claude(bin.path()), Some(f));
    }

    #[test]
    fn command_rendering() {
        let args = mcp_add_args(r"C:\Program Files\GlassBox\glassbox-mcp.exe");
        assert_eq!(
            display_command("claude", &args),
            r#"claude mcp add --scope user glassbox -- "C:\Program Files\GlassBox\glassbox-mcp.exe""#
        );
        assert_eq!(
            display_command("claude", &mcp_remove_args()),
            "claude mcp remove --scope user glassbox"
        );
    }

    #[test]
    fn run_reports_failure_to_spawn() {
        assert!(
            run_with_timeout(
                Path::new("definitely-not-a-real-program-xyz"),
                &[],
                &[],
                Duration::from_secs(1)
            )
            .is_err()
        );
    }
}
