//! Jump to chat: where a chat runs, as the hook saw it, and how to bring that place forward.
//!
//! At a chat's `SessionStart` (and with a `/glassbox on`) the hook adds a small **origin block**
//! to the payload under [`ORIGIN_KEY`] ([`capture`]): the hook's parent processes (at most
//! [`MAX_PROCS`], nearest first) with their creation times, the console window's root window on
//! Windows, and a few terminal markers from the environment ([`ENV_MARKERS`]). It is local
//! process bookkeeping only (never transcript content), costs the hook one process snapshot, and
//! the app keeps it in memory for the run.
//!
//! [`plan`] turns a chat and its origin into [`JumpStep`]s, tried in order until one works:
//!
//! 1. Codex: `codex://threads/<id>` when the chat is a Codex chat with a UUID id.
//! 2. VS Code: `vscode://file/<folder>/` when the chat runs in its terminal.
//! 3. The recorded window (the terminal the hook's console belongs to, when it is a visible
//!    window: other ConPTY hosts give the hook a hidden pseudo-console window).
//! 4. The first window of the parent processes, nearest first.
//! 5. Claude Desktop's window, for chats that run in it.
//! 6. Otherwise a flash: GlassBox only highlights the chat.
//!
//! A window found that the OS will not bring forward (the foreground lock) flashes on the
//! taskbar instead, and the jump stops there ([`Raised::Flashed`]): it is the chat's window.
//!
//! A window or process is only raised after its process's creation time is checked again
//! ([`process_created`]): a PID (or window handle) the OS has since reused is never raised.

use serde_json::{Map, Value, json};

use crate::provider::Provider;

/// The payload key of the origin block.
pub const ORIGIN_KEY: &str = "glassbox_origin";
/// Most parent processes recorded.
pub const MAX_PROCS: usize = 8;
/// Longest environment value kept (bytes).
pub const MAX_ENV_VALUE: usize = 128;
/// Longest executable name kept (bytes).
pub const MAX_EXE: usize = 64;
/// The environment variables that say which terminal (or app) a chat runs in.
pub const ENV_MARKERS: &[&str] = &[
    "WT_SESSION",
    "TERM_PROGRAM",
    "TMUX_PANE",
    "KITTY_WINDOW_ID",
    "WEZTERM_PANE",
    "ITERM_SESSION_ID",
    "CLAUDE_CODE_ENTRYPOINT",
];

/// Processes whose windows are never "the chat's window" (raising them would bring forward an
/// unrelated folder or nothing at all).
const NOT_A_CHAT_WINDOW: &[&str] = &[
    "explorer.exe",
    "svchost.exe",
    "services.exe",
    "wininit.exe",
    "winlogon.exe",
    "sihost.exe",
    "userinit.exe",
    "runtimebroker.exe",
    "launchd",
    "systemd",
    "init",
    "login",
    "sshd",
    "kernel_task",
];

/// Executables of VS Code (any build); a terminal inside them sets `TERM_PROGRAM=vscode`.
const VSCODE_EXES: &[&str] = &["code.exe", "code"];
/// Executables of VS Code Insiders.
const VSCODE_INSIDERS_EXES: &[&str] = &["code - insiders.exe", "code-insiders"];
/// Editors that also say `TERM_PROGRAM=vscode` but are not VS Code (its link would open the
/// wrong app): their window is raised instead.
const VSCODE_FORKS: &[&str] = &["cursor.exe", "cursor", "windsurf.exe", "windsurf"];
/// Claude Desktop's executable names.
pub const CLAUDE_DESKTOP_EXES: &[&str] = &["claude.exe", "claude"];

/// One parent process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Proc {
    /// Its process id.
    pub pid: u32,
    /// When it started, in the platform's own unit (0: unknown, never raised).
    pub created: u64,
    /// Its executable's file name, lowercase.
    pub exe: String,
}

/// A window, and the process that owned it when recorded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowRef {
    /// The native window handle.
    pub handle: u64,
    /// Its process.
    pub pid: u32,
    /// Its process's creation time.
    pub created: u64,
}

/// Where a chat runs, as its hook saw it (see the module docs).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatOrigin {
    /// The hook's parent processes, nearest first.
    pub procs: Vec<Proc>,
    /// The root window of the hook's console (Windows).
    pub window: Option<WindowRef>,
    /// The [`ENV_MARKERS`] that were set.
    pub env: Vec<(String, String)>,
}

impl ChatOrigin {
    /// The block as the hook writes it.
    pub fn to_json(&self) -> Value {
        let procs: Vec<Value> = self
            .procs
            .iter()
            .map(|p| json!([p.pid, p.created, p.exe]))
            .collect();
        let env: Map<String, Value> = self
            .env
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        let mut out = json!({ "procs": procs, "env": env });
        if let Some(w) = self.window {
            out["window"] = json!([w.handle, w.pid, w.created]);
        }
        out
    }

    /// Reads a block leniently: entries that do not fit are skipped, lists and strings are cut to
    /// their caps. `None` when `v` is not an object.
    pub fn from_json(v: &Value) -> Option<ChatOrigin> {
        let obj = v.as_object()?;
        let procs = obj
            .get("procs")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|p| {
                        let p = p.as_array()?;
                        Some(Proc {
                            pid: u32::try_from(p.first()?.as_u64()?).ok()?,
                            created: p.get(1)?.as_u64()?,
                            exe: clean_exe(p.get(2)?.as_str()?),
                        })
                    })
                    .take(MAX_PROCS)
                    .collect()
            })
            .unwrap_or_default();
        let window = obj.get("window").and_then(Value::as_array).and_then(|w| {
            Some(WindowRef {
                handle: w.first()?.as_u64().filter(|h| *h != 0)?,
                pid: u32::try_from(w.get(1)?.as_u64()?).ok()?,
                created: w.get(2)?.as_u64()?,
            })
        });
        let env = obj
            .get("env")
            .and_then(Value::as_object)
            .map(|m| {
                ENV_MARKERS
                    .iter()
                    .filter_map(|k| {
                        let v = m.get(*k)?.as_str()?;
                        Some(((*k).to_string(), cut(v, MAX_ENV_VALUE).to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(ChatOrigin { procs, window, env })
    }

    /// The value of an environment marker, when it was set.
    pub fn env(&self, key: &str) -> Option<&str> {
        self.env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// True when a parent process runs one of `names` (lowercase file names).
    pub fn has_exe(&self, names: &[&str]) -> bool {
        self.procs.iter().any(|p| names.contains(&p.exe.as_str()))
    }

    /// The origin block of a payload, when it has one.
    pub fn of_payload(payload: &Value) -> Option<ChatOrigin> {
        ChatOrigin::from_json(payload.get(ORIGIN_KEY)?)
    }
}

/// `s` cut to at most `max` bytes on a character boundary.
fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// An executable's file name: the last path component, lowercase, capped.
fn clean_exe(s: &str) -> String {
    let name = s.rsplit(['/', '\\']).next().unwrap_or(s);
    cut(name, MAX_EXE).to_ascii_lowercase()
}

/// The [`ENV_MARKERS`] `get` returns a non-empty value for (values capped).
pub fn env_markers(get: impl Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    ENV_MARKERS
        .iter()
        .filter_map(|k| {
            let v = get(k)?;
            let v = cut(v.trim(), MAX_ENV_VALUE);
            (!v.is_empty()).then(|| ((*k).to_string(), v.to_string()))
        })
        .collect()
}

/// Walks a parent chain from `start` with `parent_of` (pid → its parent, creation time and
/// executable), at most [`MAX_PROCS`] steps. Stops at a cycle, at pid 0 and 1's parent, and at a
/// "parent" started after its child (the real parent exited and its pid was reused).
pub fn walk_chain(start: u32, parent_of: impl Fn(u32) -> Option<(u32, u64, String)>) -> Vec<Proc> {
    let mut out: Vec<Proc> = Vec::new();
    let mut pid = start;
    let mut child_created: Option<u64> = None;
    while out.len() < MAX_PROCS && pid != 0 {
        if out.iter().any(|p| p.pid == pid) {
            break;
        }
        let Some((parent, created, exe)) = parent_of(pid) else {
            break;
        };
        if let Some(c) = child_created
            && created != 0
            && c != 0
            && created > c
        {
            break;
        }
        out.push(Proc {
            pid,
            created,
            exe: clean_exe(&exe),
        });
        child_created = Some(created);
        if parent == pid {
            break;
        }
        pid = parent;
    }
    out
}

/// One way of bringing a chat forward (see [`plan`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JumpStep {
    /// Open a deep link (`codex://`, `vscode://`).
    OpenUrl(String),
    /// Raise this window, once its process is checked.
    RaiseWindow(WindowRef),
    /// Raise the first top-level window of this process, once it is checked.
    RaiseProcess(Proc),
    /// Raise the window of a running app with one of these executable names.
    RaiseApp(&'static [&'static str]),
    /// Nothing to raise: highlight the chat in GlassBox.
    Flash,
}

/// What raising a window did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Raised {
    /// Nothing found (or the process changed): the next step is tried.
    No,
    /// It came forward.
    Front,
    /// Found, but the OS refused to bring it forward: its taskbar button flashes instead. The
    /// chat's window is known, so no further step is tried.
    Flashed,
}

/// What [`plan`] knows of a chat.
#[derive(Clone, Copy, Debug, Default)]
pub struct JumpChat<'a> {
    /// Its agent, when known.
    pub provider: Option<Provider>,
    /// Its session id.
    pub session: &'a str,
    /// Its working folder.
    pub cwd: Option<&'a str>,
    /// Where its hook ran.
    pub origin: Option<&'a ChatOrigin>,
    /// It runs inside Claude Desktop (an MCP client chat, or Claude Code started by the app).
    pub desktop: bool,
}

/// The steps to bring `chat` forward, best first; always ends with [`JumpStep::Flash`].
pub fn plan(chat: &JumpChat<'_>) -> Vec<JumpStep> {
    let mut steps = Vec::new();
    if chat.provider == Some(Provider::Codex) && is_uuid(chat.session) {
        steps.push(JumpStep::OpenUrl(format!(
            "codex://threads/{}",
            chat.session.to_ascii_lowercase()
        )));
    }
    let origin = chat.origin;
    if let (Some(o), Some(cwd)) = (origin, chat.cwd) {
        let fork = o.has_exe(VSCODE_FORKS);
        let insiders = o.has_exe(VSCODE_INSIDERS_EXES);
        let vscode = o.env("TERM_PROGRAM") == Some("vscode") || o.has_exe(VSCODE_EXES) || insiders;
        if vscode
            && !fork
            && let Some(url) = vscode_url(cwd, insiders)
        {
            steps.push(JumpStep::OpenUrl(url));
        }
    }
    if let Some(o) = origin {
        if let Some(w) = o.window {
            steps.push(JumpStep::RaiseWindow(w));
        }
        for p in &o.procs {
            if p.created != 0 && !NOT_A_CHAT_WINDOW.contains(&p.exe.as_str()) {
                steps.push(JumpStep::RaiseProcess(p.clone()));
            }
        }
    }
    let desktop = chat.desktop
        || origin
            .and_then(|o| o.env("CLAUDE_CODE_ENTRYPOINT"))
            .is_some_and(|e| e.contains("desktop"));
    if desktop {
        steps.push(JumpStep::RaiseApp(CLAUDE_DESKTOP_EXES));
    }
    steps.push(JumpStep::Flash);
    steps
}

/// True for a UUID in its 8-4-4-4-12 hex form.
pub fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// `vscode://file/<folder>/` (or `vscode-insiders://`) for an absolute folder, percent-encoded;
/// `None` for a relative path.
pub fn vscode_url(cwd: &str, insiders: bool) -> Option<String> {
    let path = cwd.replace('\\', "/");
    let path = path.trim_end_matches('/');
    let absolute = path.starts_with('/')
        || (path.len() >= 2
            && path.as_bytes()[1] == b':'
            && path.as_bytes()[0].is_ascii_alphabetic());
    if !absolute || path.contains("/../") || path.ends_with("/..") {
        return None;
    }
    let mut enc = String::with_capacity(path.len() + 24);
    enc.push_str(if insiders {
        "vscode-insiders://file/"
    } else {
        "vscode://file/"
    });
    for b in path.trim_start_matches('/').bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            enc.push(char::from(b));
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    enc.push('/');
    Some(enc)
}

/// What the hook records (see the module docs): bounded work, a few milliseconds.
pub fn capture() -> ChatOrigin {
    let env = env_markers(|k| std::env::var(k).ok());
    let (procs, window) = sys::capture_procs();
    ChatOrigin { procs, window, env }
}

/// When process `pid` started (the unit [`Proc::created`] uses); `None` when it is gone or
/// cannot be read.
pub fn process_created(pid: u32) -> Option<u64> {
    sys::process_created(pid).filter(|c| *c != 0)
}

/// Parses a Linux `/proc/<pid>/stat` line: (parent pid, start time in clock ticks, command).
pub fn parse_proc_stat(line: &str) -> Option<(u32, u64, String)> {
    let open = line.find('(')?;
    let close = line.rfind(')')?;
    let comm = line.get(open + 1..close)?.to_string();
    let rest: Vec<&str> = line.get(close + 1..)?.split_whitespace().collect();
    // After the command: state (field 3), ppid (4), …, starttime (22).
    let ppid = rest.get(1)?.parse().ok()?;
    let start = rest.get(19)?.parse().ok()?;
    Some((ppid, start, comm))
}

#[cfg(windows)]
pub use sys::{app_pids, raise_pid_window, raise_window};

#[cfg(windows)]
#[allow(unsafe_code)]
mod sys {
    use windows_sys::Win32::Foundation::{
        CloseHandle, FILETIME, HWND, INVALID_HANDLE_VALUE, LPARAM,
    };
    use windows_sys::Win32::System::Console::GetConsoleWindow;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FlashWindowEx, GA_ROOTOWNER,
        GW_OWNER, GetAncestor, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic,
        IsWindow, IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };

    use super::{Proc, Raised, WindowRef, walk_chain};

    /// Most processes read from one snapshot (a bound on the hook's work).
    const MAX_SNAPSHOT: usize = 4096;

    /// Every process: (pid, parent pid, executable name).
    fn snapshot() -> Vec<(u32, u32, String)> {
        let mut out = Vec::new();
        // SAFETY: plain call; the handle is checked and closed below.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return out;
        }
        // SAFETY: PROCESSENTRY32W is plain data; zeroed is a valid value before dwSize is set.
        let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        e.dwSize = u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()).unwrap_or(0);
        // SAFETY: `snap` is a live snapshot and `e` a correctly sized entry.
        let mut ok = unsafe { Process32FirstW(snap, &mut e) } != 0;
        while ok && out.len() < MAX_SNAPSHOT {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
            let name = String::from_utf16_lossy(&e.szExeFile[..len]);
            out.push((e.th32ProcessID, e.th32ParentProcessID, name));
            // SAFETY: as above.
            ok = unsafe { Process32NextW(snap, &mut e) } != 0;
        }
        // SAFETY: `snap` was opened above and is closed once.
        unsafe { CloseHandle(snap) };
        out
    }

    pub fn process_created(pid: u32) -> Option<u64> {
        if pid == 0 {
            return None;
        }
        // SAFETY: plain call; a null handle means no access (or no such process).
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return None;
        }
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut c, mut e, mut k, mut u) = (zero, zero, zero, zero);
        // SAFETY: `h` is a live process handle with query rights; the four out pointers are
        // valid FILETIMEs.
        let ok = unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) } != 0;
        // SAFETY: `h` was opened above and is closed once.
        unsafe { CloseHandle(h) };
        ok.then(|| (u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime))
    }

    pub fn capture_procs() -> (Vec<Proc>, Option<WindowRef>) {
        let all = snapshot();
        // SAFETY: no preconditions.
        let me = unsafe { GetCurrentProcessId() };
        let parent = all
            .iter()
            .find(|(pid, _, _)| *pid == me)
            .map_or(0, |(_, p, _)| *p);
        let procs = walk_chain(parent, |pid| {
            let (_, ppid, exe) = all.iter().find(|(p, _, _)| *p == pid)?;
            Some((*ppid, process_created(pid).unwrap_or(0), exe.clone()))
        });
        (procs, console_root())
    }

    /// The root owner of this process's console window (under Windows Terminal, its window).
    /// None when that is not a visible window: under other ConPTY hosts (WezTerm, Alacritty,
    /// VS Code, …) the console is a hidden pseudo window that only Windows Terminal makes its own
    /// child, and raising it would take focus to nothing; the parent processes are tried instead.
    fn console_root() -> Option<WindowRef> {
        // SAFETY: no preconditions; null without a console.
        let console = unsafe { GetConsoleWindow() };
        if console.is_null() {
            return None;
        }
        // SAFETY: `console` is a window handle from the system.
        let root = unsafe { GetAncestor(console, GA_ROOTOWNER) };
        let root = if root.is_null() { console } else { root };
        if !shown(root) {
            return None;
        }
        let pid = window_pid(root)?;
        Some(WindowRef {
            handle: root as usize as u64,
            pid,
            created: process_created(pid)?,
        })
    }

    fn window_pid(h: HWND) -> Option<u32> {
        let mut pid = 0u32;
        // SAFETY: `pid` is a valid out pointer; a stale handle yields 0.
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        (pid != 0).then_some(pid)
    }

    /// A window a user can see: visible (a minimised window still is) and with a title. Hidden
    /// pseudo-console windows are neither.
    fn shown(h: HWND) -> bool {
        // SAFETY: both accept any handle; a stale one reads as not visible, no title.
        unsafe { IsWindowVisible(h) != 0 && GetWindowTextLengthW(h) > 0 }
    }

    /// Restores and brings `h` forward; flashes its taskbar button when Windows refuses.
    fn bring_forward(h: HWND) -> Raised {
        // SAFETY: `h` was checked to be a live window just before; these calls take it by value
        // and fail harmlessly if it went away meanwhile.
        unsafe {
            if IsIconic(h) != 0 {
                ShowWindow(h, SW_RESTORE);
            }
            if SetForegroundWindow(h) != 0 {
                return Raised::Front;
            }
            let info = FLASHWINFO {
                cbSize: u32::try_from(std::mem::size_of::<FLASHWINFO>()).unwrap_or(0),
                hwnd: h,
                dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
                uCount: 3,
                dwTimeout: 0,
            };
            FlashWindowEx(&info);
        }
        Raised::Flashed
    }

    /// Raises `w` if it is still a visible window of the same process (a block recorded before
    /// [`console_root`] skipped hidden windows may name one).
    pub fn raise_window(w: &WindowRef) -> Raised {
        let Ok(raw) = usize::try_from(w.handle) else {
            return Raised::No;
        };
        let h = raw as HWND;
        // SAFETY: IsWindow accepts any value.
        if unsafe { IsWindow(h) } == 0
            || !shown(h)
            || window_pid(h) != Some(w.pid)
            || process_created(w.pid) != Some(w.created)
        {
            return Raised::No;
        }
        bring_forward(h)
    }

    /// The first visible, unowned, titled top-level window of `pids`.
    fn first_window(pids: &[u32]) -> Option<HWND> {
        struct Search<'a> {
            pids: &'a [u32],
            found: HWND,
        }
        unsafe extern "system" fn each(h: HWND, data: LPARAM) -> i32 {
            // SAFETY: `data` is the `Search` passed to EnumWindows below, alive for its call.
            let s = unsafe { &mut *(data as *mut Search<'_>) };
            // SAFETY: `h` is a window the system enumerates.
            let candidate = shown(h) && unsafe { GetWindow(h, GW_OWNER).is_null() };
            if candidate && window_pid(h).is_some_and(|p| s.pids.contains(&p)) {
                s.found = h;
                return 0;
            }
            1
        }
        let mut s = Search {
            pids,
            found: std::ptr::null_mut(),
        };
        // SAFETY: the callback only reads `s` through the pointer while EnumWindows runs.
        unsafe { EnumWindows(Some(each), &mut s as *mut Search<'_> as LPARAM) };
        (!s.found.is_null()).then_some(s.found)
    }

    /// Raises the first window of `p` once its creation time checks out.
    pub fn raise_pid_window(p: &Proc) -> Raised {
        if p.created == 0 || process_created(p.pid) != Some(p.created) {
            return Raised::No;
        }
        first_window(&[p.pid]).map_or(Raised::No, bring_forward)
    }

    /// The running processes with one of these executable names (lowercase).
    pub fn app_pids(exes: &[&str]) -> Vec<u32> {
        snapshot()
            .into_iter()
            .filter(|(_, _, e)| exes.contains(&e.to_ascii_lowercase().as_str()))
            .map(|(pid, _, _)| pid)
            .collect()
    }

    /// Raises the first window of any of `pids`.
    pub fn raise_any(pids: &[u32]) -> Raised {
        first_window(pids).map_or(Raised::No, bring_forward)
    }
}

#[cfg(windows)]
pub use sys::raise_any;

#[cfg(target_os = "linux")]
mod sys {
    use super::{Proc, WindowRef, parse_proc_stat, walk_chain};

    fn stat(pid: u32) -> Option<(u32, u64, String)> {
        let line = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        parse_proc_stat(&line)
    }

    pub fn process_created(pid: u32) -> Option<u64> {
        stat(pid).map(|(_, start, _)| start)
    }

    pub fn capture_procs() -> (Vec<Proc>, Option<WindowRef>) {
        let parent = std::os::unix::process::parent_id();
        (walk_chain(parent, stat), None)
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod sys {
    use super::{Proc, WindowRef, walk_chain};

    fn info(pid: u32) -> Option<(u32, u64, String)> {
        let pid_i = libc::c_int::try_from(pid).ok()?;
        // SAFETY: proc_bsdinfo is plain data; zeroed is valid.
        let mut bsd: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
        // SAFETY: `bsd` is a writable buffer of `size` bytes.
        let n = unsafe {
            libc::proc_pidinfo(
                pid_i,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut bsd as *mut libc::proc_bsdinfo).cast(),
                size,
            )
        };
        if n != size {
            return None;
        }
        let comm: Vec<u8> = bsd
            .pbi_comm
            .iter()
            .take_while(|c| **c != 0)
            .map(|c| *c as u8)
            .collect();
        let start = bsd
            .pbi_start_tvsec
            .saturating_mul(1_000_000)
            .saturating_add(bsd.pbi_start_tvusec);
        Some((
            bsd.pbi_ppid,
            start,
            String::from_utf8_lossy(&comm).into_owned(),
        ))
    }

    pub fn process_created(pid: u32) -> Option<u64> {
        info(pid).map(|(_, start, _)| start)
    }

    pub fn capture_procs() -> (Vec<Proc>, Option<WindowRef>) {
        let parent = std::os::unix::process::parent_id();
        (walk_chain(parent, info), None)
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod sys {
    use super::{Proc, WindowRef};

    pub fn process_created(_pid: u32) -> Option<u64> {
        None
    }

    pub fn capture_procs() -> (Vec<Proc>, Option<WindowRef>) {
        (Vec::new(), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "019a3c2e-8f41-7c11-9a2b-3d4e5f607182";

    fn origin(procs: &[(&str, u64)], env: &[(&str, &str)]) -> ChatOrigin {
        ChatOrigin {
            procs: procs
                .iter()
                .enumerate()
                .map(|(i, (exe, created))| Proc {
                    pid: 100 + u32::try_from(i).unwrap(),
                    created: *created,
                    exe: (*exe).to_string(),
                })
                .collect(),
            window: None,
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        }
    }

    #[test]
    fn the_block_round_trips_and_parses_leniently() {
        let o = ChatOrigin {
            procs: vec![Proc {
                pid: 7,
                created: 133_000_000_000,
                exe: "node.exe".into(),
            }],
            window: Some(WindowRef {
                handle: 0x1234,
                pid: 9,
                created: 5,
            }),
            env: vec![("WT_SESSION".into(), "abc".into())],
        };
        assert_eq!(ChatOrigin::from_json(&o.to_json()), Some(o.clone()));
        let payload = json!({ ORIGIN_KEY: o.to_json() });
        assert_eq!(ChatOrigin::of_payload(&payload), Some(o));

        // Junk entries are skipped, lists and strings capped, unknown variables dropped.
        let long = "x".repeat(500);
        let many: Vec<Value> = (0..40)
            .map(|i| json!([i, 1, "C:\\Bin\\Pwsh.EXE"]))
            .collect();
        let mut procs = vec![json!("junk"), json!([-1, 1, "a"]), json!([1])];
        procs.extend(many);
        let v = json!({
            "procs": procs,
            "window": [0, 1, 2],
            "env": { "TERM_PROGRAM": long, "SECRET_TOKEN": "nope", "TMUX_PANE": 3 },
        });
        let o = ChatOrigin::from_json(&v).unwrap();
        assert_eq!(o.procs.len(), MAX_PROCS);
        assert_eq!(o.procs[0].exe, "pwsh.exe");
        assert_eq!(o.window, None, "a null window handle is no window");
        assert_eq!(o.env.len(), 1);
        assert_eq!(o.env("TERM_PROGRAM").unwrap().len(), MAX_ENV_VALUE);
        assert!(o.env("SECRET_TOKEN").is_none());
        assert_eq!(ChatOrigin::from_json(&json!("x")), None);
        assert_eq!(
            ChatOrigin::from_json(&json!({})),
            Some(ChatOrigin::default())
        );
    }

    #[test]
    fn env_markers_are_the_listed_ones_trimmed_and_capped() {
        let got = env_markers(|k| match k {
            "WT_SESSION" => Some(" 1f2e ".into()),
            "TERM_PROGRAM" => Some(String::new()),
            "KITTY_WINDOW_ID" => Some("é".repeat(100)),
            "PATH" => Some("/bin".into()),
            _ => None,
        });
        assert_eq!(got[0], ("WT_SESSION".into(), "1f2e".into()));
        assert_eq!(got.len(), 2);
        assert!(got[1].1.len() <= MAX_ENV_VALUE);
    }

    #[test]
    fn the_parent_chain_is_bounded_and_stops_at_reused_pids() {
        // 10 → 9 → … → 1 → 0: capped at MAX_PROCS.
        let chain = walk_chain(10, |pid| Some((pid - 1, u64::from(pid), "p".into())));
        assert_eq!(chain.len(), MAX_PROCS);
        assert_eq!(chain[0].pid, 10);
        // A cycle ends the walk.
        let chain = walk_chain(5, |pid| Some((if pid == 5 { 6 } else { 5 }, 1, "p".into())));
        assert_eq!(chain.len(), 2);
        // A "parent" younger than its child is a reused pid: not followed.
        let chain = walk_chain(5, |pid| match pid {
            5 => Some((4, 50, "claude.exe".into())),
            4 => Some((3, 90, "reused.exe".into())),
            _ => None,
        });
        assert_eq!(chain.len(), 1);
        // A missing process ends it.
        assert!(walk_chain(3, |_| None).is_empty());
    }

    #[test]
    fn proc_stat_lines_parse() {
        let line =
            "1234 (my (odd) cmd) S 1200 1234 1234 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 98765 1 1";
        assert_eq!(
            parse_proc_stat(line),
            Some((1200, 98765, "my (odd) cmd".to_string()))
        );
        assert_eq!(parse_proc_stat("garbage"), None);
    }

    #[test]
    fn codex_chats_open_their_thread_first() {
        let steps = plan(&JumpChat {
            provider: Some(Provider::Codex),
            session: UUID,
            ..JumpChat::default()
        });
        assert_eq!(
            steps,
            vec![
                JumpStep::OpenUrl(format!("codex://threads/{UUID}")),
                JumpStep::Flash
            ]
        );
        // Not a UUID, or not Codex: no link.
        for (provider, session) in [
            (Some(Provider::Codex), "not-a-uuid"),
            (Some(Provider::ClaudeCode), UUID),
            (None, UUID),
        ] {
            let steps = plan(&JumpChat {
                provider,
                session,
                ..JumpChat::default()
            });
            assert_eq!(steps, vec![JumpStep::Flash]);
        }
    }

    #[test]
    fn vs_code_terminals_open_their_folder_then_raise_the_windows() {
        let o = origin(
            &[("claude.exe", 3), ("pwsh.exe", 2), ("code.exe", 1)],
            &[("TERM_PROGRAM", "vscode")],
        );
        let steps = plan(&JumpChat {
            provider: Some(Provider::ClaudeCode),
            session: UUID,
            cwd: Some("C:\\Users\\me\\My Project"),
            origin: Some(&o),
            desktop: false,
        });
        assert_eq!(
            steps[0],
            JumpStep::OpenUrl("vscode://file/C:/Users/me/My%20Project/".into())
        );
        assert!(matches!(&steps[1], JumpStep::RaiseProcess(p) if p.exe == "claude.exe"));
        assert_eq!(steps.len(), 5);
        assert_eq!(steps.last(), Some(&JumpStep::Flash));

        // Found by its executable alone; Insiders gets its own scheme.
        let o = origin(&[("code - insiders.exe", 1)], &[]);
        let steps = plan(&JumpChat {
            cwd: Some("/home/me/p"),
            origin: Some(&o),
            ..JumpChat::default()
        });
        assert_eq!(
            steps[0],
            JumpStep::OpenUrl("vscode-insiders://file/home/me/p/".into())
        );

        // Cursor says TERM_PROGRAM=vscode too: its window, not VS Code's link.
        let o = origin(&[("cursor.exe", 1)], &[("TERM_PROGRAM", "vscode")]);
        let steps = plan(&JumpChat {
            cwd: Some("/w"),
            origin: Some(&o),
            ..JumpChat::default()
        });
        assert!(matches!(&steps[0], JumpStep::RaiseProcess(p) if p.exe == "cursor.exe"));

        // No folder: no link.
        let o = origin(&[], &[("TERM_PROGRAM", "vscode")]);
        assert_eq!(
            plan(&JumpChat {
                origin: Some(&o),
                ..JumpChat::default()
            }),
            vec![JumpStep::Flash]
        );
    }

    #[test]
    fn terminals_raise_the_recorded_window_then_the_parents() {
        let mut o = origin(
            &[
                ("claude.exe", 5),
                ("pwsh.exe", 4),
                ("windowsterminal.exe", 3),
                ("explorer.exe", 2),
                ("unknown.exe", 0),
            ],
            &[("WT_SESSION", "x")],
        );
        let w = WindowRef {
            handle: 42,
            pid: 102,
            created: 3,
        };
        o.window = Some(w);
        let steps = plan(&JumpChat {
            provider: Some(Provider::ClaudeCode),
            session: UUID,
            cwd: Some("C:\\w"),
            origin: Some(&o),
            desktop: false,
        });
        let exes: Vec<&str> = steps
            .iter()
            .filter_map(|s| match s {
                JumpStep::RaiseProcess(p) => Some(p.exe.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(steps[0], JumpStep::RaiseWindow(w));
        // Explorer (and a process whose start time is unknown) is never "the chat's window".
        assert_eq!(exes, ["claude.exe", "pwsh.exe", "windowsterminal.exe"]);
        assert_eq!(steps.last(), Some(&JumpStep::Flash));
    }

    #[test]
    fn claude_desktop_chats_raise_its_window() {
        let steps = plan(&JumpChat {
            desktop: true,
            session: "mcp:1",
            ..JumpChat::default()
        });
        assert_eq!(
            steps,
            vec![JumpStep::RaiseApp(CLAUDE_DESKTOP_EXES), JumpStep::Flash]
        );
        let o = origin(&[], &[("CLAUDE_CODE_ENTRYPOINT", "claude-desktop")]);
        let steps = plan(&JumpChat {
            origin: Some(&o),
            session: UUID,
            ..JumpChat::default()
        });
        assert_eq!(steps[0], JumpStep::RaiseApp(CLAUDE_DESKTOP_EXES));
    }

    #[test]
    fn uuids_and_urls() {
        assert!(is_uuid(UUID));
        assert!(is_uuid(&UUID.to_uppercase()));
        assert!(!is_uuid("019a3c2e-8f41-7c11-9a2b-3d4e5f60718"));
        assert!(!is_uuid("019a3c2e_8f41-7c11-9a2b-3d4e5f607182"));
        assert!(!is_uuid("019a3c2e-8f41-7c11-9a2b-3d4e5f60718g"));
        assert_eq!(vscode_url("relative/path", false), None);
        assert_eq!(vscode_url("/a/../etc", false), None);
        assert_eq!(
            vscode_url("/a/b c#?&\"/", false).as_deref(),
            Some("vscode://file/a/b%20c%23%3F%26%22/")
        );
    }

    #[test]
    fn this_process_has_a_parent_chain() {
        // Read-only: the test runner's own parents (nothing is raised or changed).
        let o = capture();
        assert!(o.procs.len() <= MAX_PROCS);
        if cfg!(any(windows, target_os = "linux", target_os = "macos")) {
            assert!(!o.procs.is_empty());
            assert!(process_created(o.procs[0].pid).is_some());
        }
    }
}
