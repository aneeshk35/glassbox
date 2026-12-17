//! Starting the GlassBox app as a detached background process, shared by the CLI (`glassbox
//! launch`, `demo`, `replay`, `chat`) and `glassbox-hook` (which starts the app on `/glassbox on`).

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// File stem of the desktop app binary.
pub const APP_BINARY: &str = "glassbox-app";

/// How long a producer waits for a freshly launched app to accept connections.
pub const APP_START_TIMEOUT: Duration = Duration::from_secs(3);

/// How often [`wait_for_app`] probes the endpoint.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Variables kept even though they match [`is_agent_secret`]'s patterns: where an agent keeps
/// its files, which GlassBox itself reads (Codex's and Claude Code's homes).
const KEEP_VARS: [&str; 2] = ["CODEX_HOME", "CLAUDE_CONFIG_DIR"];

/// Name prefixes of agent and cloud-credential variables (compared without case, as Windows
/// does).
const SECRET_PREFIXES: [&str; 6] = [
    "ANTHROPIC_",
    "CLAUDE",
    "OPENAI_",
    "CODEX_",
    "DEEPSEEK_",
    "AZURE_OPENAI_",
];

/// Name suffixes of credential variables, whatever their prefix.
const SECRET_SUFFIXES: [&str; 6] = [
    "_API_KEY",
    "_APIKEY",
    "_TOKEN",
    "_SECRET",
    "_SECRET_KEY",
    "_ACCESS_KEY",
];

/// Cloud credentials Claude Code on Bedrock or Vertex reads.
const SECRET_NAMES: [&str; 6] = [
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_BEARER_TOKEN_BEDROCK",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_API_KEY",
];

/// Whether the environment variable `name` belongs to an agent or holds a credential, so that
/// no process GlassBox starts may inherit it.
///
/// The hook runs inside the agent (Claude Code, Codex, a DeepSeek agent) and, on `/glassbox on`,
/// starts the app; the app in turn starts VS Code, Codex or a browser for Jump to chat. Without
/// this, the agent's `ANTHROPIC_BASE_URL` / `ANTHROPIC_AUTH_TOKEN`, API keys and `CLAUDECODE`
/// would travel down that chain (a VS Code started that way would hand them to every terminal
/// it opens). Matched: `ANTHROPIC_*`, `CLAUDE*` (`CLAUDECODE`, `CLAUDE_CODE_*`), `OPENAI_*`,
/// `CODEX_*`, `DEEPSEEK_*`, `AZURE_OPENAI_*`, any `*_API_KEY`, `*_TOKEN`, `*_SECRET` or
/// `*_ACCESS_KEY`, and the AWS / Google credential variables. Kept: GlassBox's own `GLASSBOX_*`
/// (test overrides) and the agents' home folders ([`KEEP_VARS`]: `CODEX_HOME`,
/// `CLAUDE_CONFIG_DIR`).
pub fn is_agent_secret(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if upper.starts_with("GLASSBOX_") || KEEP_VARS.contains(&upper.as_str()) {
        return false;
    }
    SECRET_PREFIXES.iter().any(|p| upper.starts_with(p))
        || SECRET_SUFFIXES.iter().any(|s| upper.ends_with(s))
        || SECRET_NAMES.contains(&upper.as_str())
}

/// The names among `names` that [`is_agent_secret`] matches (names that are not Unicode are
/// kept: no agent uses one).
pub fn agent_secret_vars(names: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    names
        .into_iter()
        .filter(|n| n.to_str().is_some_and(is_agent_secret))
        .collect()
}

/// The agent and credential variables in this process's environment ([`is_agent_secret`]).
pub fn own_agent_secret_vars() -> Vec<OsString> {
    agent_secret_vars(std::env::vars_os().map(|(k, _)| k))
}

/// Takes this process's agent and credential variables ([`is_agent_secret`]) out of `cmd`'s
/// environment. Every process GlassBox starts goes through this (or, in the app, starts after
/// they were removed from the app's own environment).
pub fn scrub_agent_env(cmd: &mut Command) -> &mut Command {
    for name in own_agent_secret_vars() {
        cmd.env_remove(name);
    }
    cmd
}

/// Spawns `exe args...` fully detached: null stdio, its own process group (Unix) or no console
/// window and its own process group (Windows), and not waited for. Returns the child's pid.
///
/// The child does not inherit the agent's variables or credentials ([`scrub_agent_env`]): the
/// hook that starts the app runs inside the agent.
///
/// On Windows the child is also taken out of the caller's job object when the job allows it, so
/// a hook runner that kills its job when the hook exits does not take the app down with it.
///
/// The child never holds on to the caller's own stdin, stdout or stderr. On Windows `Command`
/// always lets the child inherit every inheritable handle, and the standard handles a hook
/// runner (Claude Code) or a shell gives us are inheritable pipes: without care the long-lived app
/// would keep the write end of the caller's output pipes open, so whoever reads them (Claude
/// Code waiting for a hook, a Bash tool running `glassbox chat on`) would not see the end of the
/// output until the app exits. The standard handles are marked not inheritable for the spawn (see
/// [`std_handles::NotInherited`]). On Unix the null stdio replaces them and std opens every other
/// descriptor close-on-exec.
pub fn spawn_detached(exe: &Path, args: &[&str]) -> io::Result<u32> {
    #[cfg(windows)]
    {
        /// CREATE_BREAKAWAY_FROM_JOB: leave the caller's job object (refused when the job does
        /// not allow it, hence the retry without it).
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let _guard = std_handles::NotInherited::new();
        match spawn_with(exe, args, CREATE_BREAKAWAY_FROM_JOB) {
            Ok(pid) => Ok(pid),
            Err(_) => spawn_with(exe, args, 0),
        }
    }
    #[cfg(not(windows))]
    {
        spawn_with(exe, args, 0)
    }
}

fn spawn_with(exe: &Path, args: &[&str], extra_flags: u32) -> io::Result<u32> {
    let mut cmd = Command::new(exe);
    scrub_agent_env(&mut cmd);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// DETACHED_PROCESS: no console is inherited or created.
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        /// CREATE_NEW_PROCESS_GROUP: Ctrl+C in this console does not reach the app.
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | extra_flags);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let _ = extra_flags;
        // New process group: closing the terminal / Ctrl+C does not take the app down.
        cmd.process_group(0);
    }
    #[cfg(not(any(windows, unix)))]
    let _ = extra_flags;
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    let child = cmd
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("cannot start {}: {e}", exe.display())))?;
    // Dropping the Child neither waits for nor kills it.
    Ok(child.id())
}

/// Windows: keeping this process's standard handles out of a detached child.
#[cfg(windows)]
#[allow(unsafe_code)]
mod std_handles {
    use windows_sys::Win32::Foundation::{
        GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        SetHandleInformation,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    /// Clears the inherit flag of this process's stdin, stdout and stderr while it lives and puts
    /// back the ones it cleared when dropped. Children spawned meanwhile with `Stdio::inherit`
    /// still get them: std duplicates such handles as inheritable for the child.
    pub(super) struct NotInherited {
        cleared: Vec<HANDLE>,
    }

    impl NotInherited {
        pub(super) fn new() -> Self {
            let mut cleared: Vec<HANDLE> = Vec::with_capacity(3);
            for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                // SAFETY: GetStdHandle has no preconditions; it returns null or
                // INVALID_HANDLE_VALUE when there is no such handle, both skipped below.
                let h = unsafe { GetStdHandle(id) };
                if h.is_null() || h == INVALID_HANDLE_VALUE || cleared.contains(&h) {
                    continue;
                }
                let mut flags = 0u32;
                // SAFETY: `h` is a handle of this process and `flags` a valid out pointer; on
                // failure (e.g. a console pseudo-handle on old Windows) nothing is changed.
                if unsafe { GetHandleInformation(h, &mut flags) } == 0
                    || flags & HANDLE_FLAG_INHERIT == 0
                {
                    continue;
                }
                // SAFETY: as above; only the inherit flag of our own handle changes.
                if unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) } != 0 {
                    cleared.push(h);
                }
            }
            Self { cleared }
        }
    }

    impl Drop for NotInherited {
        fn drop(&mut self) {
            for &h in &self.cleared {
                // SAFETY: `h` is one of our standard handles, which we only re-flag (a failure
                // leaves it not inheritable, which is harmless).
                unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
            }
        }
    }
}

/// Polls [`crate::ipc::is_app_running`] until it is true or `timeout` passes.
pub fn wait_for_app(timeout: Duration) -> bool {
    wait_until(timeout, crate::ipc::is_app_running)
}

/// Calls `ready` every 100 ms until it returns true or `timeout` passes (it is always called at
/// least once).
pub fn wait_until(timeout: Duration, mut ready: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if ready() {
            return true;
        }
        let elapsed = start.elapsed();
        if elapsed >= timeout {
            return false;
        }
        std::thread::sleep(POLL_INTERVAL.min(timeout - elapsed));
    }
}

/// The `glassbox-app` installed next to the running executable, if it exists.
pub fn sibling_app() -> Option<PathBuf> {
    crate::paths::sibling_binary(APP_BINARY).filter(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_until_polls_and_gives_up() {
        let mut calls = 0;
        assert!(wait_until(Duration::from_secs(5), || {
            calls += 1;
            calls >= 2
        }));
        assert_eq!(calls, 2);
        let start = Instant::now();
        assert!(!wait_until(Duration::from_millis(150), || false));
        assert!(start.elapsed() >= Duration::from_millis(150));
        assert!(start.elapsed() < Duration::from_secs(3));
        // A zero timeout still asks once.
        let mut asked = false;
        assert!(!wait_until(Duration::ZERO, || {
            asked = true;
            false
        }));
        assert!(asked);
    }

    /// Set (to a stop-file path) in the processes the inheritance test starts.
    const STOP_ENV: &str = "GLASSBOX_TEST_DETACHED_STOP";

    /// Child role of [`detached_child_does_not_hold_the_callers_pipes`]: a "hook" that starts a
    /// long-lived child with [`spawn_detached`] and exits at once. A no-op in a normal run.
    #[test]
    #[ignore = "helper process of detached_child_does_not_hold_the_callers_pipes"]
    fn detached_helper_hook() {
        if std::env::var_os(STOP_ENV).is_none() {
            return;
        }
        let exe = std::env::current_exe().expect("test binary");
        let args = [
            "--exact",
            "launch::tests::detached_helper_sleeper",
            "--ignored",
        ];
        spawn_detached(&exe, &args).expect("spawn the sleeper");
    }

    /// Grandchild role: lives until the stop file appears (at most 30 s). A no-op in a normal run.
    #[test]
    #[ignore = "helper process of detached_child_does_not_hold_the_callers_pipes"]
    fn detached_helper_sleeper() {
        let Some(stop) = std::env::var_os(STOP_ENV) else {
            return;
        };
        let stop = std::path::PathBuf::from(stop);
        if wait_until(Duration::from_secs(30), || stop.exists()) {
            // Tells the test it may delete its temp folder.
            let _ = std::fs::remove_file(&stop);
        }
    }

    /// The way Claude Code runs a hook: piped stdio, read to the end. A hook that starts the app
    /// with [`spawn_detached`] must not keep those pipes open for as long as the app runs.
    #[test]
    fn detached_child_does_not_hold_the_callers_pipes() {
        use std::io::Read;
        let dir = tempfile::tempdir().expect("temp dir");
        let stop = dir.path().join("stop");
        let exe = std::env::current_exe().expect("test binary");
        let start = Instant::now();
        let mut hook = Command::new(&exe)
            .args([
                "--exact",
                "launch::tests::detached_helper_hook",
                "--ignored",
            ])
            .env(STOP_ENV, &stop)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the hook helper");
        let mut out = hook.stdout.take().expect("stdout");
        let mut err = hook.stderr.take().expect("stderr");
        let (tx, rx) = std::sync::mpsc::channel();
        let tx2 = tx.clone();
        std::thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = out.read_to_end(&mut sink);
            let _ = tx.send(("stdout", String::from_utf8_lossy(&sink).into_owned()));
        });
        std::thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = err.read_to_end(&mut sink);
            let _ = tx2.send(("stderr", String::from_utf8_lossy(&sink).into_owned()));
        });
        drop(hook.stdin.take());
        let status = hook.wait().expect("hook helper exits");
        // Both pipes must close well before the sleeper's 30 s; the bound is loose on purpose.
        let mut got = Vec::new();
        for _ in 0..2 {
            match rx.recv_timeout(Duration::from_secs(20)) {
                Ok(r) => got.push(r),
                Err(_) => break,
            }
        }
        let took = start.elapsed();
        std::fs::write(&stop, b"").expect("stop the sleeper");
        let _ = wait_until(Duration::from_secs(5), || !stop.exists());
        assert!(status.success(), "hook helper failed: {got:?}");
        assert_eq!(
            got.len(),
            2,
            "the detached child kept the caller's pipes open ({took:?})"
        );
        assert!(
            got.iter().any(|(_, s)| s.contains("1 passed")),
            "the hook helper did not run: {got:?}"
        );
    }

    #[test]
    fn agent_variables_and_credentials_are_recognised() {
        for name in [
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_AUTH_TOKEN",
            "anthropic_api_key",
            "CLAUDECODE",
            "CLAUDE_CODE_ENTRYPOINT",
            "CLAUDE_CODE_USE_BEDROCK",
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "CODEX_THREAD_ID",
            "DEEPSEEK_API_KEY",
            "DEEPSEEK_SESSION_ID",
            "AZURE_OPENAI_ENDPOINT",
            "GITHUB_TOKEN",
            "MISTRAL_API_KEY",
            "SOME_SERVICE_SECRET",
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "AWS_BEARER_TOKEN_BEDROCK",
            "GOOGLE_APPLICATION_CREDENTIALS",
        ] {
            assert!(is_agent_secret(name), "{name}");
        }
        for name in [
            "PATH",
            "HOME",
            "USERPROFILE",
            "LOCALAPPDATA",
            "SystemRoot",
            "TEMP",
            "TERM_PROGRAM",
            "WGPU_BACKEND",
            "RUST_LOG",
            "CODEX_HOME",
            "codex_home",
            "CLAUDE_CONFIG_DIR",
            "GLASSBOX_DATA_DIR",
            "GLASSBOX_SOCKET",
            "GLASSBOX_HOOK_NO_LAUNCH",
            "GLASSBOX_SOME_TOKEN",
            "AWS_REGION",
            "DSH_HOME",
        ] {
            assert!(!is_agent_secret(name), "{name}");
        }
        let names = [
            "PATH",
            "ANTHROPIC_AUTH_TOKEN",
            "CODEX_HOME",
            "OPENAI_API_KEY",
        ]
        .map(OsString::from);
        assert_eq!(
            agent_secret_vars(names),
            [
                OsString::from("ANTHROPIC_AUTH_TOKEN"),
                OsString::from("OPENAI_API_KEY")
            ]
        );
    }

    /// Set (to an output file) in the processes the environment test starts.
    const ENV_OUT: &str = "GLASSBOX_TEST_ENV_OUT";
    /// The variables the environment test sets in the "hook" and looks for in the app.
    const PROBED: [&str; 6] = [
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDECODE",
        "OPENAI_API_KEY",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        ENV_OUT,
    ];

    /// "Hook" role of [`a_detached_child_gets_no_agent_secrets`]: starts the "app" with
    /// [`spawn_detached`]. A no-op in a normal run.
    #[test]
    #[ignore = "helper process of a_detached_child_gets_no_agent_secrets"]
    fn env_helper_hook() {
        if std::env::var_os(ENV_OUT).is_none() {
            return;
        }
        let exe = std::env::current_exe().expect("test binary");
        let args = ["--exact", "launch::tests::env_helper_app", "--ignored"];
        spawn_detached(&exe, &args).expect("spawn the app helper");
    }

    /// "App" role: writes which of [`PROBED`] it was given. A no-op in a normal run.
    #[test]
    #[ignore = "helper process of a_detached_child_gets_no_agent_secrets"]
    fn env_helper_app() {
        let Some(out) = std::env::var_os(ENV_OUT) else {
            return;
        };
        let out = std::path::PathBuf::from(out);
        let seen: Vec<&str> = PROBED
            .into_iter()
            .filter(|k| std::env::var_os(k).is_some())
            .collect();
        let tmp = out.with_extension("tmp");
        std::fs::write(&tmp, seen.join("\n")).expect("write");
        std::fs::rename(&tmp, &out).expect("rename");
    }

    /// The hook runs inside the agent; the app it starts must not inherit the agent's
    /// credentials (it would hand them to VS Code, Codex or a browser on Jump to chat).
    #[test]
    fn a_detached_child_gets_no_agent_secrets() {
        let dir = tempfile::tempdir().expect("temp dir");
        let out = dir.path().join("seen");
        let exe = std::env::current_exe().expect("test binary");
        let status = Command::new(&exe)
            .args(["--exact", "launch::tests::env_helper_hook", "--ignored"])
            .env(ENV_OUT, &out)
            .env("ANTHROPIC_AUTH_TOKEN", "sk-test")
            .env("CLAUDECODE", "1")
            .env("OPENAI_API_KEY", "sk-test")
            .env("CODEX_HOME", dir.path())
            .env("CLAUDE_CONFIG_DIR", dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run the hook helper");
        assert!(status.success());
        assert!(
            wait_until(Duration::from_secs(20), || out.exists()),
            "the app helper did not run"
        );
        let seen = std::fs::read_to_string(&out).expect("read");
        let mut seen: Vec<&str> = seen.lines().collect();
        seen.sort_unstable();
        assert_eq!(seen, ["CLAUDE_CONFIG_DIR", "CODEX_HOME", ENV_OUT]);
    }

    #[test]
    fn spawning_a_missing_binary_fails_with_its_name() {
        let err = spawn_detached(Path::new("definitely-not-a-glassbox-binary-xyz"), &[])
            .expect_err("missing binary");
        assert!(
            err.to_string()
                .contains("definitely-not-a-glassbox-binary-xyz")
        );
    }
}
