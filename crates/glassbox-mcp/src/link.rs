//! The connection from `glassbox-mcp` to the GlassBox app: liveness probe, opt-in one-shot
//! auto-launch of the app, and never-blocking envelope forwarding.
//!
//! The server is registered for every Claude session, including chats where the user never
//! turned GlassBox on, so a tool call does not start the app unless the user opted in with
//! [`ENV_AUTOLAUNCH`]`=1`. Otherwise the tool result says the app is not running.
//!
//! Everything here is bounded in time so a missing, slow or wedged app can never stall the MCP
//! session: the probe runs on a helper thread with a deadline, forwarding goes through a
//! [`BackgroundSender`] (drops instead of blocking; each envelope's fate is reported on a
//! [`Ticket`]), and the auto-launch wait is capped.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use glassbox_core::ipc::{self, BackgroundSender, Ticket};
use glassbox_core::paths::sibling_binary;
use glassbox_core::protocol::Envelope;

/// Environment variable; `"1"` (or `true` / `yes` / `on`) lets `glassbox-mcp` start the app on
/// its first tool call when it is not running. Off by default: a tool call never opens a window
/// the user did not ask for.
pub const ENV_AUTOLAUNCH: &str = "GLASSBOX_AUTOLAUNCH";
/// Environment variable naming the `glassbox-app` executable (or its directory) to auto-launch
/// when it is not installed next to `glassbox-mcp`.
pub const ENV_APP: &str = "GLASSBOX_APP";
/// Base name of the app executable.
const APP_NAME: &str = "glassbox-app";

/// Envelopes queued for the app before new ones are dropped.
const QUEUE_CAPACITY: usize = 256;
/// Longest a single liveness probe may take.
const PROBE_TIMEOUT: Duration = Duration::from_millis(400);
/// Longest we wait for an auto-launched app to start accepting connections.
const LAUNCH_WAIT: Duration = Duration::from_millis(1_500);
/// Interval between probes while waiting for an auto-launched app.
const LAUNCH_POLL: Duration = Duration::from_millis(100);
/// Longest [`AppLink::send`] waits to learn whether an envelope was written.
const SEND_WAIT: Duration = Duration::from_millis(500);

/// Result of [`AppLink::status`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkStatus {
    /// The app accepted a connection just now.
    pub connected: bool,
    /// A one-off remark for the tool result (e.g. "Started the GlassBox app.").
    pub note: Option<String>,
}

/// The fate of one envelope passed to [`AppLink::send`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    /// Written to the app.
    Written,
    /// Not written (queue full, app unreachable, write failed). Counted in [`AppLink::dropped`].
    Dropped,
    /// Still queued or being written when the wait ended. It may yet arrive, so it must not be
    /// resent; if it fails later, [`AppLink::dropped`] grows.
    Pending,
}

/// Abstraction over the app connection so the MCP logic can be tested without a real app.
pub trait AppLink {
    /// Checks whether the app is reachable. On the very first call this may start the app, but
    /// only when the user opted in with [`ENV_AUTOLAUNCH`], and wait briefly for it. Bounded in
    /// time.
    fn status(&mut self) -> LinkStatus;
    /// Forwards one envelope and waits briefly (bounded) to learn whether this very envelope
    /// was written.
    fn send(&mut self, env: Envelope) -> Sent;
    /// Total envelopes dropped so far (queue full, app unreachable, write failure).
    fn dropped(&self) -> u64;
    /// Connections opened to the app so far. Growing past 1 means the link reconnected, usually
    /// because the app restarted and lost its scene, even when no envelope was dropped.
    fn connections(&self) -> u64;
    /// Waits up to `timeout` for queued envelopes to be written. Called before exiting.
    fn shutdown(&mut self, timeout: Duration);
}

/// The real link: local IPC to the GlassBox app.
pub struct IpcLink {
    sender: BackgroundSender,
    autolaunch: bool,
    first_status_done: bool,
    probe_busy: Arc<AtomicBool>,
    /// The last envelope whose fate was still unknown when [`AppLink::send`] returned.
    stuck: Option<Ticket>,
}

impl IpcLink {
    /// Creates the link and starts the background sender thread. `autolaunch` (the user's opt-in)
    /// enables starting the app on the first tool call when it is not running.
    pub fn new(autolaunch: bool) -> Self {
        Self {
            sender: BackgroundSender::spawn(QUEUE_CAPACITY),
            autolaunch,
            first_status_done: false,
            probe_busy: Arc::new(AtomicBool::new(false)),
            stuck: None,
        }
    }

    /// Probes on a helper thread so a wedged endpoint cannot block the MCP loop. If a previous
    /// probe is still stuck, reports "not running" instead of piling up threads.
    fn probe(&self, timeout: Duration) -> bool {
        if self.probe_busy.swap(true, Ordering::AcqRel) {
            return false;
        }
        let (tx, rx) = mpsc::sync_channel::<bool>(1);
        let busy = Arc::clone(&self.probe_busy);
        let spawned = std::thread::Builder::new()
            .name("glassbox-mcp-probe".into())
            .spawn(move || {
                let up = ipc::is_app_running();
                busy.store(false, Ordering::Release);
                let _ = tx.send(up);
            });
        if spawned.is_err() {
            self.probe_busy.store(false, Ordering::Release);
            return false;
        }
        rx.recv_timeout(timeout).unwrap_or(false)
    }

    fn launch_and_wait(&self) -> (bool, String) {
        match launch_app() {
            Ok(path) => {
                crate::diag(&format!("started {}", path.display()));
                let start = Instant::now();
                while start.elapsed() < LAUNCH_WAIT {
                    std::thread::sleep(LAUNCH_POLL);
                    let remaining = LAUNCH_WAIT.saturating_sub(start.elapsed());
                    if self.probe(remaining.min(PROBE_TIMEOUT).max(Duration::from_millis(50))) {
                        return (true, "Started the GlassBox app.".into());
                    }
                }
                (
                    false,
                    "Started the GlassBox app, but it is still starting up.".into(),
                )
            }
            Err(e) => {
                crate::diag(&format!("auto-launch failed: {e}"));
                (false, format!("Could not start the GlassBox app: {e}."))
            }
        }
    }
}

impl AppLink for IpcLink {
    fn status(&mut self) -> LinkStatus {
        let connected = self.probe(PROBE_TIMEOUT);
        let first = !self.first_status_done;
        self.first_status_done = true;
        if !should_launch(connected, first, self.autolaunch) {
            return LinkStatus {
                connected,
                note: None,
            };
        }
        let (connected, note) = self.launch_and_wait();
        LinkStatus {
            connected,
            note: Some(note),
        }
    }

    fn send(&mut self, env: Envelope) -> Sent {
        let Some(ticket) = self.sender.send_tracked(env) else {
            return Sent::Dropped;
        };
        // The queue is FIFO: while an earlier envelope is still stuck (wedged app), this one
        // cannot finish first, so do not spend another full wait on it.
        let stalled = self
            .stuck
            .as_ref()
            .is_some_and(|t| t.wait(Duration::ZERO).is_none());
        let wait = if stalled { Duration::ZERO } else { SEND_WAIT };
        match ticket.wait(wait) {
            Some(written) => {
                self.stuck = None;
                if written {
                    Sent::Written
                } else {
                    Sent::Dropped
                }
            }
            None => {
                self.stuck = Some(ticket);
                Sent::Pending
            }
        }
    }

    fn dropped(&self) -> u64 {
        self.sender.dropped()
    }

    fn connections(&self) -> u64 {
        self.sender.connections()
    }

    fn shutdown(&mut self, timeout: Duration) {
        self.sender.flush(timeout);
    }
}

/// Whether a status check starts the app: only on the first check of this process, only when
/// the app is down, and only when the user opted in ([`ENV_AUTOLAUNCH`]).
fn should_launch(connected: bool, first: bool, autolaunch: bool) -> bool {
    !connected && first && autolaunch
}

/// Whether the user opted in to auto-launch through the environment (see [`ENV_AUTOLAUNCH`]).
pub fn autolaunch_enabled() -> bool {
    autolaunch_value_enabled(std::env::var_os(ENV_AUTOLAUNCH).as_deref())
}

/// Parses an [`ENV_AUTOLAUNCH`] value: only an explicit yes turns auto-launch on.
fn autolaunch_value_enabled(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(std::ffi::OsStr::to_str)
        .map(str::trim)
        .is_some_and(|v| {
            ["1", "true", "yes", "on"]
                .iter()
                .any(|yes| v.eq_ignore_ascii_case(yes))
        })
}

/// Where to look for the `glassbox-app` executable, gathered from the environment once so the
/// search order can be tested without touching the process environment.
#[derive(Clone, Debug, Default)]
struct AppSearch {
    /// `glassbox-app` next to this executable (the normal install layout).
    sibling: Option<PathBuf>,
    /// Value of [`ENV_APP`]: the app executable, or a directory containing it.
    env_app: Option<OsString>,
    /// Value of `PATH`.
    path: Option<OsString>,
    /// `%LOCALAPPDATA%` (Windows installer default: `Programs\GlassBox\bin` below it).
    local_app_data: Option<PathBuf>,
    /// The user's home directory.
    home: Option<PathBuf>,
}

impl AppSearch {
    fn from_env() -> Self {
        Self {
            sibling: sibling_binary(APP_NAME),
            env_app: std::env::var_os(ENV_APP).filter(|v| !v.is_empty()),
            path: std::env::var_os("PATH"),
            local_app_data: std::env::var_os("LOCALAPPDATA")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            home: glassbox_core::paths::home_dir(),
        }
    }

    /// Every candidate path, in search order: sibling, [`ENV_APP`], `PATH`, then the platform's
    /// default install locations. A Claude Desktop extension (`.mcpb`) installs `glassbox-mcp`
    /// alone, so the sibling is missing there and the later entries find the app installed by
    /// the main installer.
    fn candidates(&self) -> Vec<PathBuf> {
        let file = app_file_name();
        let mut out: Vec<PathBuf> = Vec::new();
        out.extend(self.sibling.clone());
        if let Some(v) = &self.env_app {
            // Resolve now: the child is started with its own directory as working directory,
            // which would change what a relative program path means.
            let p = std::path::absolute(v).unwrap_or_else(|_| PathBuf::from(v));
            // Accept either the executable itself or the directory holding it.
            if p.is_dir() {
                out.push(p.join(&file));
            } else {
                out.push(p);
            }
        }
        if let Some(path) = &self.path {
            // Relative PATH entries would resolve against the client's working directory, which
            // is attacker-influenced (e.g. an opened repository): never launch from those.
            out.extend(
                std::env::split_paths(path)
                    .filter(|d| d.is_absolute())
                    .map(|d| d.join(&file)),
            );
        }
        if cfg!(windows)
            && let Some(local) = &self.local_app_data
        {
            out.push(
                local
                    .join("Programs")
                    .join("GlassBox")
                    .join("bin")
                    .join(&file),
            );
        }
        if cfg!(target_os = "macos") {
            if let Some(home) = &self.home {
                out.push(
                    home.join("Applications/GlassBox.app/Contents/MacOS")
                        .join(&file),
                );
            }
            out.push(PathBuf::from("/Applications/GlassBox.app/Contents/MacOS").join(&file));
        }
        if cfg!(unix)
            && let Some(home) = &self.home
        {
            out.push(home.join(".local").join("bin").join(&file));
        }
        out
    }

    /// The first candidate that is an existing file, or a message listing where we looked.
    fn find(&self) -> Result<PathBuf, String> {
        let candidates = self.candidates();
        if let Some(found) = candidates.iter().find(|p| p.is_file()) {
            return Ok(found.clone());
        }
        let shown = self
            .sibling
            .as_ref()
            .map_or_else(app_file_name, |p| p.display().to_string());
        Err(format!(
            "{shown} not found (also searched {ENV_APP}, PATH and the default install folders; \
             set {ENV_APP} to the app's path or start it with `glassbox launch`)"
        ))
    }
}

/// File name of the app executable on this platform.
fn app_file_name() -> String {
    format!("{APP_NAME}{}", std::env::consts::EXE_SUFFIX)
}

/// Starts `glassbox-app` (located by [`AppSearch`]) fully detached: no inherited stdio (so it
/// can never write into the JSON-RPC stream), its own process group, and on Windows no console
/// window and, when the job allows it, outside the MCP client's job object so it survives the
/// client. The app does not inherit the MCP client's agent variables or credentials
/// ([`glassbox_core::launch::scrub_agent_env`]).
fn launch_app() -> Result<PathBuf, String> {
    let path = AppSearch::from_env().find()?;
    disinherit_std_handles();
    let mut cmd = Command::new(&path);
    glassbox_core::launch::scrub_agent_env(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = path.parent() {
        cmd.current_dir(dir);
    }
    spawn_detached(&mut cmd).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// Windows: makes this process's stdin/stdout/stderr non-inheritable.
///
/// `CreateProcessW` is called with `bInheritHandles = TRUE`, which hands the child *every*
/// inheritable handle, not just the three stdio handles `Command` sets. Ours are the MCP
/// client's pipe ends (Node creates them inheritable), so without this the long-lived app would
/// hold the write ends of the client's stdout/stderr pipes and the client would never see this
/// server's output close. `glassbox-mcp` never needs them inherited.
#[cfg(windows)]
#[allow(unsafe_code)]
fn disinherit_std_handles() {
    use std::os::windows::io::AsRawHandle;
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    let handles = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for h in handles {
        // Null: no such handle; -1: INVALID_HANDLE_VALUE.
        if h.is_null() || h as isize == -1 {
            continue;
        }
        // SAFETY: `h` is one of this process's standard handles, valid for the call; clearing
        // the inherit flag changes no ownership and failure is harmless (ignored).
        unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) };
    }
}

/// Unix: `Command` replaces fds 0-2 in the child and every other fd is close-on-exec.
#[cfg(not(windows))]
fn disinherit_std_handles() {}

#[cfg(windows)]
fn spawn_detached(cmd: &mut Command) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let base = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
    cmd.creation_flags(base | CREATE_BREAKAWAY_FROM_JOB);
    match cmd.spawn() {
        // Dropping the handle does not affect the child.
        Ok(_child) => Ok(()),
        // The client's job object may forbid breakaway; launch inside it instead.
        Err(_) => {
            cmd.creation_flags(base);
            cmd.spawn().map(drop)
        }
    }
}

#[cfg(unix)]
fn spawn_detached(cmd: &mut Command) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    // Own process group: the client's Ctrl-C / SIGTERM to our group does not reach the app.
    cmd.process_group(0);
    let mut child = cmd.spawn()?;
    // Reap the child if it exits before we do, so it never lingers as a zombie.
    let _ = std::thread::Builder::new()
        .name("glassbox-mcp-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

#[cfg(not(any(windows, unix)))]
fn spawn_detached(cmd: &mut Command) -> std::io::Result<()> {
    cmd.spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn put_app(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(app_file_name());
        std::fs::write(&p, b"").unwrap();
        p
    }

    #[test]
    fn app_search_order() {
        let tmp = tempfile::tempdir().unwrap();
        let t = tmp.path();
        let sibling = put_app(&t.join("server"));
        let env_app = put_app(&t.join("env"));
        let on_path = put_app(&t.join("onpath"));
        let local = t.join("local");
        let home = t.join("home");
        let win_default = put_app(&local.join("Programs").join("GlassBox").join("bin"));
        let mac_default = put_app(&home.join("Applications/GlassBox.app/Contents/MacOS"));
        let unix_default = put_app(&home.join(".local").join("bin"));

        let path_var = std::env::join_paths([
            PathBuf::from("relative-dir"),
            t.join("empty"),
            t.join("onpath"),
        ])
        .unwrap();
        let mut s = AppSearch {
            sibling: Some(sibling.clone()),
            env_app: Some(env_app.clone().into_os_string()),
            path: Some(path_var),
            local_app_data: Some(local),
            home: Some(home),
        };
        assert!(
            !s.candidates().iter().any(|c| c.starts_with("relative-dir")),
            "relative PATH entries must be ignored"
        );

        // 1. Sibling wins.
        assert_eq!(s.find().unwrap(), sibling);
        // 2. Then GLASSBOX_APP, as a file or as the directory holding the app.
        std::fs::remove_file(&sibling).unwrap();
        assert_eq!(s.find().unwrap(), env_app);
        s.env_app = Some(t.join("env").into_os_string());
        assert_eq!(s.find().unwrap(), env_app);
        // 3. Then PATH.
        s.env_app = Some(t.join("missing").into_os_string());
        assert_eq!(s.find().unwrap(), on_path);
        // 4. Then the platform's default install folders.
        s.path = None;
        if cfg!(windows) {
            assert_eq!(s.find().unwrap(), win_default);
        } else if cfg!(target_os = "macos") {
            assert_eq!(s.find().unwrap(), mac_default);
            std::fs::remove_file(&mac_default).unwrap();
            // /Applications may hold a real install on a developer machine; only assert the
            // home fallback when it does not.
            if !Path::new("/Applications/GlassBox.app/Contents/MacOS")
                .join(app_file_name())
                .is_file()
            {
                assert_eq!(s.find().unwrap(), unix_default);
            }
        } else if cfg!(unix) {
            assert_eq!(s.find().unwrap(), unix_default);
        }
        // 5. Nothing found: a helpful error.
        let none = AppSearch {
            sibling: Some(sibling),
            ..AppSearch::default()
        };
        match none.find() {
            Err(err) => assert!(err.contains(ENV_APP), "{err}"),
            // Only the system-wide /Applications install can be found without any input.
            Ok(p) => assert!(
                cfg!(target_os = "macos") && p.starts_with("/Applications"),
                "{p:?}"
            ),
        }
        let _ = (win_default, mac_default, unix_default);
    }

    #[test]
    fn autolaunch_is_opt_in() {
        use std::ffi::OsStr;
        assert!(!autolaunch_value_enabled(None), "off when unset");
        for off in ["", "0", "false", "no", "off", "2", "maybe"] {
            assert!(!autolaunch_value_enabled(Some(OsStr::new(off))), "{off:?}");
        }
        for on in ["1", " 1 ", "true", "TRUE", "yes", "On"] {
            assert!(autolaunch_value_enabled(Some(OsStr::new(on))), "{on:?}");
        }
    }

    #[test]
    fn launch_only_on_opt_in_first_call_when_down() {
        // (connected, first call, opted in) -> launch?
        assert!(should_launch(false, true, true));
        assert!(
            !should_launch(false, true, false),
            "never without the opt-in"
        );
        assert!(!should_launch(false, false, true), "only once per process");
        assert!(
            !should_launch(true, true, true),
            "not when the app is running"
        );
    }

    #[cfg(windows)]
    #[test]
    #[allow(unsafe_code)]
    fn std_handles_are_not_inheritable_after_disinherit() {
        use std::os::windows::io::AsRawHandle;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetHandleInformation(handle: *mut std::ffi::c_void, flags: *mut u32) -> i32;
        }
        disinherit_std_handles();
        for h in [
            std::io::stdin().as_raw_handle(),
            std::io::stdout().as_raw_handle(),
            std::io::stderr().as_raw_handle(),
        ] {
            if h.is_null() || h as isize == -1 {
                continue;
            }
            let mut flags = 0u32;
            // SAFETY: valid standard handle and a valid out pointer.
            if unsafe { GetHandleInformation(h, &mut flags) } != 0 {
                assert_eq!(flags & 1, 0, "HANDLE_FLAG_INHERIT still set");
            }
        }
    }
}

/// An in-memory [`AppLink`] for tests: records envelopes and simulates outages and losses.
#[cfg(test)]
pub mod fake {
    use super::{AppLink, LinkStatus, Sent};
    use glassbox_core::mcp_tools::{SceneApplyArgs, TOOL_SCENE_APPLY};
    use glassbox_core::protocol::{Envelope, McpToolPayload};
    use glassbox_core::scene::SceneState;
    use std::time::Duration;

    /// Test double for the app connection.
    #[derive(Default)]
    pub struct FakeLink {
        /// Whether [`AppLink::status`] reports the app as running.
        pub connected: bool,
        /// Envelopes that "reached" the app.
        pub sent: Vec<Envelope>,
        /// The next this-many sends are counted as dropped (simulates an app restart).
        pub lose_next: usize,
        /// The next this-many sends reach the app but report [`Sent::Pending`] (slow write).
        pub pending_next: usize,
        /// Drop counter.
        pub dropped: u64,
        /// Number of status calls.
        pub status_calls: usize,
        /// Connections opened (the first send opens one).
        pub connections: u64,
        /// The app restarts before the next send: that send goes over a new connection and the
        /// app's scene starts empty.
        pub restart_before_next_send: bool,
        /// The app's view of the scene, built from the `scene_apply` envelopes it received.
        pub app_scene: SceneState,
    }

    impl FakeLink {
        /// Simulates the app's own scene receiving one envelope.
        fn apply_to_app(&mut self, env: &Envelope) {
            let Ok(payload) = serde_json::from_value::<McpToolPayload>(env.payload.clone()) else {
                return;
            };
            if payload.tool != TOOL_SCENE_APPLY {
                return;
            }
            if let Ok(args) = serde_json::from_value::<SceneApplyArgs>(payload.arguments) {
                self.app_scene.apply_all(&args.ops, 0);
            }
        }
    }

    impl AppLink for FakeLink {
        fn status(&mut self) -> LinkStatus {
            self.status_calls += 1;
            LinkStatus {
                connected: self.connected,
                note: None,
            }
        }
        fn send(&mut self, env: Envelope) -> Sent {
            if !self.connected || self.lose_next > 0 {
                self.lose_next = self.lose_next.saturating_sub(1);
                self.dropped += 1;
                Sent::Dropped
            } else {
                if self.restart_before_next_send {
                    self.restart_before_next_send = false;
                    self.connections += 1;
                    self.app_scene = SceneState::new();
                }
                if self.connections == 0 {
                    self.connections = 1;
                }
                self.apply_to_app(&env);
                self.sent.push(env);
                if self.pending_next > 0 {
                    self.pending_next -= 1;
                    Sent::Pending
                } else {
                    Sent::Written
                }
            }
        }
        fn dropped(&self) -> u64 {
            self.dropped
        }
        fn connections(&self) -> u64 {
            self.connections
        }
        fn shutdown(&mut self, _timeout: Duration) {}
    }
}
