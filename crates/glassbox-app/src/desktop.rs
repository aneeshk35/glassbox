//! What GlassBox asks of the OS outside its own windows: native notifications, the chime,
//! deep links and other apps' windows ("Jump to chat").
//!
//! Everything goes through [`Desktop`]. The app uses [`system`]; headless renders and every test
//! use [`disabled`] (nothing reaches the OS: no sound, no toast, no registry, no window) or a
//! recording fake ([`fake`]).
//!
//! - **Notifications.** Windows: a WinRT toast attributed to "GlassBox". That needs an
//!   AppUserModelID registered under `HKCU\Software\Classes\AppUserModelId\<id>` (a display name
//!   and an icon); it is written the first time a toast is actually shown, and a marker file in
//!   the data folder tells `glassbox uninstall` to remove it
//!   ([`glassbox_core::paths::notifications_marker`]). Registering and showing toasts run on a
//!   thread of their own, started with the first one, never inside a frame. Linux:
//!   `org.freedesktop.Notifications` over D-Bus, best-effort. macOS: none in 0.3 (the chime and a
//!   dock bounce instead).
//! - **Chime.** "subtle" is a 150 ms two-tone sine GlassBox synthesises itself
//!   ([`chime_wav`]: no sound file, no licence question); "system" is the OS's notification
//!   sound. Windows plays it with `PlaySound` (async, on the system-sounds volume), macOS with
//!   `NSSound`. Linux has no chime of its own (the notification server's sound hint only).
//! - **Do Not Disturb.** [`Desktop::os_quiet`] reads Windows' notification state
//!   (`SHQueryUserNotificationState`: Focus / Do Not Disturb, presentations, full-screen apps).
//! - **Jump to chat.** Deep links open through `ShellExecuteW` / `open` / `xdg-open` with the URL
//!   as one argument (never through a shell); windows are raised only after their process's
//!   start time is checked again (see [`glassbox_core::jump`]).

#[cfg(any(windows, test))]
use std::sync::OnceLock;

use glassbox_core::jump::{JumpStep, Raised};

use crate::settings::ChimeSetting;

/// GlassBox's AppUserModelID (Windows notifications).
#[cfg(windows)]
const AUMID: &str = glassbox_core::paths::NOTIFICATIONS_AUMID;
/// The name notifications are shown under.
pub const APP_NAME: &str = "GlassBox";

/// A notification's text: the chat's name and a state word, nothing from the chat itself (the
/// Notification Center keeps a history).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastText {
    /// The chat's name (its nickname when it has one).
    pub title: String,
    /// The state word ("Needs you", "Done").
    pub body: String,
}

/// What a notification did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toasted {
    /// Not shown (no notifications on this OS, or the OS refused).
    No,
    /// Shown without a sound.
    #[cfg_attr(target_os = "macos", allow(dead_code))] // no notifications on macOS in 0.3
    Silent,
    /// Shown with a sound (no chime needed).
    WithSound,
}

/// What GlassBox asks of the OS (see the module docs).
pub trait Desktop {
    /// The OS asks not to be disturbed (Focus / Do Not Disturb, a presentation, a full-screen
    /// app).
    fn os_quiet(&mut self) -> bool;
    /// Shows a notification. `chime` is the sound the user picked: a backend whose
    /// notifications can carry it does so ([`Toasted::WithSound`]); otherwise the caller plays
    /// the chime itself.
    fn toast(&mut self, text: &ToastText, chime: ChimeSetting) -> Toasted;
    /// Plays the chime (`Off` plays nothing).
    fn chime(&mut self, chime: ChimeSetting);
    /// Opens a deep link with the app registered for its scheme; true when one took it.
    fn open_url(&mut self, url: &str) -> bool;
    /// Raises what a jump step names.
    fn raise(&mut self, step: &JumpStep) -> Raised;
}

/// Nothing reaches the OS (headless renders and tests).
#[derive(Debug, Default)]
struct Disabled;

impl Desktop for Disabled {
    fn os_quiet(&mut self) -> bool {
        false
    }
    fn toast(&mut self, _text: &ToastText, _chime: ChimeSetting) -> Toasted {
        Toasted::No
    }
    fn chime(&mut self, _chime: ChimeSetting) {}
    fn open_url(&mut self, _url: &str) -> bool {
        false
    }
    fn raise(&mut self, _step: &JumpStep) -> Raised {
        Raised::No
    }
}

/// A desktop that does nothing at all (headless renders, tests).
pub fn disabled() -> Box<dyn Desktop> {
    Box::new(Disabled)
}

/// The real desktop.
pub fn system() -> Box<dyn Desktop> {
    Box::<imp::System>::default()
}

/// Only deep links GlassBox makes itself are opened: `codex://` and `vscode(-insiders)://`, with
/// no control characters or spaces.
pub fn url_allowed(url: &str) -> bool {
    ["codex://", "vscode://", "vscode-insiders://"]
        .iter()
        .any(|s| url.starts_with(s))
        && url.len() <= 2048
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Tries `steps` in order until one finds the chat: the step that did and what it did
/// ([`Raised::Flashed`]: the window was found but the OS kept it back, so it flashes and no
/// other window is tried), or `None` (the last step, a flash, is GlassBox's own).
pub fn jump(desk: &mut dyn Desktop, steps: &[JumpStep]) -> Option<(JumpStep, Raised)> {
    for step in steps {
        let done = match step {
            JumpStep::OpenUrl(url) if url_allowed(url) && desk.open_url(url) => Raised::Front,
            JumpStep::OpenUrl(_) | JumpStep::Flash => Raised::No,
            other => desk.raise(other),
        };
        if done != Raised::No {
            return Some((step.clone(), done));
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// The chime
// ---------------------------------------------------------------------------------------------

/// The chime's sample rate (Hz).
#[cfg(any(windows, test))]
pub const CHIME_RATE: u32 = 22_050;
/// The chime's length (ms).
#[cfg(any(windows, test))]
pub const CHIME_MS: u32 = 150;
/// The chime's two tones (Hz): E6 then A6, a soft rising fourth.
#[cfg(any(windows, test))]
const CHIME_TONES: [f32; 2] = [1318.5, 1760.0];
/// The chime's peak level (of full scale): quiet.
#[cfg(any(windows, test))]
const CHIME_LEVEL: f32 = 0.22;

/// The subtle chime as a WAV file (PCM, mono, 16-bit, [`CHIME_RATE`]), made once on first use and
/// kept for the run (`PlaySound` reads it while it plays).
#[cfg(any(windows, test))]
pub fn chime_wav() -> &'static [u8] {
    static WAV: OnceLock<Vec<u8>> = OnceLock::new();
    WAV.get_or_init(synth_chime)
}

/// Synthesises the chime: two sine tones, the second starting halfway, each with a 4 ms fade in
/// and an exponential decay, and a short fade out at the end so it never clicks.
#[cfg(any(windows, test))]
fn synth_chime() -> Vec<u8> {
    let n = CHIME_RATE * CHIME_MS / 1000;
    let mut samples: Vec<i16> = Vec::with_capacity(n as usize);
    #[allow(clippy::cast_precision_loss)]
    let rate = CHIME_RATE as f32;
    let half = n / 2;
    for i in 0..n {
        #[allow(clippy::cast_precision_loss)]
        let t = i as f32 / rate;
        let mut v = 0.0f32;
        for (k, freq) in CHIME_TONES.iter().enumerate() {
            let start = if k == 0 { 0 } else { half };
            if i < start {
                continue;
            }
            #[allow(clippy::cast_precision_loss)]
            let local = (i - start) as f32 / rate;
            let attack = (local / 0.004).min(1.0);
            let decay = (-local * 28.0).exp();
            v += (2.0 * std::f32::consts::PI * freq * t).sin() * attack * decay;
        }
        #[allow(clippy::cast_precision_loss)]
        let tail = ((n - i) as f32 / (rate * 0.01)).min(1.0);
        #[allow(clippy::cast_possible_truncation)]
        samples.push((v * tail * CHIME_LEVEL * f32::from(i16::MAX)).round() as i16);
    }
    wav_pcm16_mono(CHIME_RATE, &samples)
}

/// A WAV file (RIFF, PCM, mono, 16-bit little-endian) of `samples`.
#[cfg(any(windows, test))]
pub fn wav_pcm16_mono(rate: u32, samples: &[i16]) -> Vec<u8> {
    let data_len = u32::try_from(samples.len() * 2).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes()); // bytes per second
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// An `.ico` file (one 32-bit BMP image) of straight-alpha RGBA: the notifications' icon.
#[cfg(any(windows, test))]
pub fn ico_bytes(icon: &egui::IconData) -> Option<Vec<u8>> {
    let (w, h) = (icon.width as usize, icon.height as usize);
    if w == 0 || h == 0 || w > 256 || h > 256 || icon.rgba.len() != w * h * 4 {
        return None;
    }
    let mask_stride = w.div_ceil(32) * 4;
    let image_len = 40 + w * h * 4 + mask_stride * h;
    let mut out = Vec::with_capacity(22 + image_len);
    // ICONDIR, then one ICONDIRENTRY (0 means 256).
    out.extend_from_slice(&[0, 0, 1, 0, 1, 0]);
    out.push(u8::try_from(w % 256).ok()?);
    out.push(u8::try_from(h % 256).ok()?);
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&u32::try_from(image_len).ok()?.to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes());
    // BITMAPINFOHEADER: the height counts the colour and mask halves.
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&i32::try_from(w).ok()?.to_le_bytes());
    out.extend_from_slice(&i32::try_from(h * 2).ok()?.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    // Bottom-up BGRA rows.
    for y in (0..h).rev() {
        for x in 0..w {
            let i = (y * w + x) * 4;
            let [r, g, b, a] = [
                icon.rgba[i],
                icon.rgba[i + 1],
                icon.rgba[i + 2],
                icon.rgba[i + 3],
            ];
            out.extend_from_slice(&[b, g, r, a]);
        }
    }
    // The AND mask: all opaque (the alpha channel decides).
    out.resize(out.len() + mask_stride * h, 0);
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// The platforms
// ---------------------------------------------------------------------------------------------

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    use glassbox_core::jump::{self, JumpStep, Raised};
    use windows_sys::Win32::Media::Audio::{
        PlaySoundW, SND_ALIAS, SND_ASYNC, SND_MEMORY, SND_NODEFAULT, SND_SYSTEM,
    };
    use windows_sys::Win32::UI::Shell::{
        ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR_EXECUTABLE, AssocQueryStringW,
        QUERY_USER_NOTIFICATION_STATE, QUNS_ACCEPTS_NOTIFICATIONS, QUNS_NOT_PRESENT,
        SHQueryUserNotificationState, ShellExecuteW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    use super::{APP_NAME, AUMID, Desktop, ToastText, Toasted};
    use crate::settings::ChimeSetting;

    /// `CREATE_NO_WINDOW`: `reg.exe` runs without a console window.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// NUL-terminated UTF-16.
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Most notifications waiting for the toast thread (more are dropped: a burst is
    /// coalesced before it gets here, so this is never reached in practice).
    const TOAST_QUEUE: usize = 4;

    /// A notification for the toast thread: its text, and whether it carries the system sound.
    type ToastJob = (ToastText, bool);

    /// The real Windows desktop.
    #[derive(Debug, Default)]
    pub struct System {
        /// The toast thread, started with the first notification shown.
        toasts: Option<std::sync::mpsc::SyncSender<ToastJob>>,
    }

    impl System {
        /// The toast thread: it registers the AppUserModelID first (`reg.exe`, twice) and then
        /// shows each notification (WinRT, which also waits a moment after each), so neither
        /// runs inside a frame. It waits on its queue (no polling) and ends with the app.
        fn toast_thread(&mut self) -> Option<&std::sync::mpsc::SyncSender<ToastJob>> {
            if self.toasts.is_none() {
                let (tx, rx) = std::sync::mpsc::sync_channel::<ToastJob>(TOAST_QUEUE);
                let started = std::thread::Builder::new()
                    .name("glassbox-toast".into())
                    .spawn(move || {
                        register();
                        for (text, sound) in rx {
                            show(&text, sound);
                        }
                    });
                match started {
                    Ok(_) => self.toasts = Some(tx),
                    Err(e) => log::warn!("notifications unavailable: {e}"),
                }
            }
            self.toasts.as_ref()
        }
    }

    /// Shows one notification (on the toast thread). When it cannot be shown, the system sound
    /// it would have carried plays alone, so the alert is still heard.
    fn show(text: &ToastText, sound: bool) {
        use tauri_winrt_notification::{Sound, Toast};
        let shown = Toast::new(AUMID)
            .title(&text.title)
            .text1(&text.body)
            .sound(sound.then_some(Sound::Default))
            .show();
        if let Err(e) = shown {
            log::warn!("notification not shown: {e}");
            if sound {
                play_alias("SystemAsterisk");
            }
        }
    }

    /// Plays a system sound by its alias, asynchronously.
    fn play_alias(name: &str) {
        let alias = wide(name);
        // SAFETY: `alias` is NUL-terminated; SND_ALIAS copies the name.
        unsafe {
            PlaySoundW(
                alias.as_ptr(),
                std::ptr::null_mut(),
                SND_ALIAS | SND_ASYNC | SND_NODEFAULT | SND_SYSTEM,
            );
        }
    }

    /// Registers GlassBox's AppUserModelID under HKCU: a display name and an icon, written by
    /// `reg.exe` (no console window), and the marker `glassbox uninstall` reads. Runs once a
    /// run, on the toast thread, before its first notification.
    fn register() {
        let dir = glassbox_core::paths::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let icon_path = dir.join("glassbox.ico");
        if let Some(ico) = super::ico_bytes(&crate::attention::badge_icon(
            glassbox_core::model::RunKind::Idle,
        )) {
            let _ = crate::settings::atomic_write(&icon_path, &ico);
        }
        let key = format!(r"HKCU\Software\Classes\AppUserModelId\{AUMID}");
        let icon = icon_path.to_string_lossy().into_owned();
        let ok = reg(&[
            "add",
            &key,
            "/v",
            "DisplayName",
            "/t",
            "REG_SZ",
            "/d",
            APP_NAME,
            "/f",
        ]) && reg(&[
            "add", &key, "/v", "IconUri", "/t", "REG_SZ", "/d", &icon, "/f",
        ]);
        if ok {
            let _ = std::fs::write(glassbox_core::paths::notifications_marker(), AUMID);
        } else {
            log::warn!("could not register GlassBox for notifications");
        }
    }

    /// `reg.exe` from the system folder (never from `PATH`), arguments passed as they are.
    fn reg(args: &[&str]) -> bool {
        let root = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        glassbox_core::launch::scrub_agent_env(&mut Command::new(
            root.join("System32").join("reg.exe"),
        ))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success())
    }

    /// An app is registered for `url`'s scheme (else Windows would offer to find one in the
    /// Store).
    fn scheme_registered(url: &str) -> bool {
        let Some((scheme, _)) = url.split_once(':') else {
            return false;
        };
        let scheme = wide(scheme);
        let verb = wide("open");
        let mut len = 0u32;
        // SAFETY: both strings are NUL-terminated and outlive the call; with a null output
        // buffer the call only reports the length through `len`.
        let hr = unsafe {
            AssocQueryStringW(
                ASSOCF_INIT_IGNOREUNKNOWN,
                ASSOCSTR_EXECUTABLE,
                scheme.as_ptr(),
                verb.as_ptr(),
                std::ptr::null_mut(),
                &mut len,
            )
        };
        // S_FALSE (1) with a length: found.
        (hr == 0 || hr == 1) && len > 1
    }

    impl Desktop for System {
        fn os_quiet(&mut self) -> bool {
            let mut state: QUERY_USER_NOTIFICATION_STATE = 0;
            // SAFETY: `state` is a valid out pointer.
            let hr = unsafe { SHQueryUserNotificationState(&mut state) };
            // Away from the computer is not "quiet": the toast waits in the Notification Center.
            hr == 0 && state != QUNS_ACCEPTS_NOTIFICATIONS && state != QUNS_NOT_PRESENT
        }

        fn toast(&mut self, text: &ToastText, chime: ChimeSetting) -> Toasted {
            // The system sound rides on the toast (or plays alone if it fails, see `show`);
            // GlassBox's own chime plays beside a silent one.
            let sound = chime == ChimeSetting::System;
            let queued = self
                .toast_thread()
                .is_some_and(|tx| tx.try_send((text.clone(), sound)).is_ok());
            match queued {
                true if sound => Toasted::WithSound,
                true => Toasted::Silent,
                false => Toasted::No,
            }
        }

        fn chime(&mut self, chime: ChimeSetting) {
            match chime {
                ChimeSetting::Off => {}
                ChimeSetting::Subtle => {
                    let wav = super::chime_wav();
                    // SAFETY: with SND_MEMORY the first argument is the WAV image; it is a
                    // 'static buffer, so it outlives the asynchronous playback.
                    unsafe {
                        PlaySoundW(
                            wav.as_ptr().cast(),
                            std::ptr::null_mut(),
                            SND_MEMORY | SND_ASYNC | SND_NODEFAULT | SND_SYSTEM,
                        );
                    }
                }
                ChimeSetting::System => play_alias("SystemAsterisk"),
            }
        }

        fn open_url(&mut self, url: &str) -> bool {
            if !scheme_registered(url) {
                return false;
            }
            let (verb, file) = (wide("open"), wide(url));
            // SAFETY: plain call; the strings are NUL-terminated and outlive it. GlassBox is the
            // foreground app (a click in it), so the handler ShellExecute starts may come
            // forward; no other process is allowed to (no `AllowSetForegroundWindow(ASFW_ANY)`).
            let r = unsafe {
                ShellExecuteW(
                    std::ptr::null_mut(),
                    verb.as_ptr(),
                    file.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    SW_SHOWNORMAL,
                )
            };
            r as usize > 32
        }

        fn raise(&mut self, step: &JumpStep) -> Raised {
            match step {
                JumpStep::RaiseWindow(w) => jump::raise_window(w),
                JumpStep::RaiseProcess(p) => jump::raise_pid_window(p),
                JumpStep::RaiseApp(exes) => jump::raise_any(&jump::app_pids(exes)),
                JumpStep::OpenUrl(_) | JumpStep::Flash => Raised::No,
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod imp {
    use glassbox_core::jump::{self, JumpStep, Raised};
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSSound};
    use objc2_foundation::NSString;

    use super::{Desktop, ToastText, Toasted};
    use crate::settings::ChimeSetting;

    /// Claude Desktop's bundle identifier.
    const CLAUDE_BUNDLE: &str = "com.anthropic.claudefordesktop";

    /// The real macOS desktop: the chime and raising apps; no notifications in 0.3 (the dock
    /// bounce comes from the attention ladder).
    #[derive(Debug, Default)]
    pub struct System;

    fn activate(app: &NSRunningApplication) -> bool {
        // SAFETY: a live NSRunningApplication; activation is cooperative (GlassBox is active
        // after the click that asked for it).
        unsafe {
            app.activateWithOptions(NSApplicationActivationOptions::NSApplicationActivateAllWindows)
        }
    }

    impl Desktop for System {
        fn os_quiet(&mut self) -> bool {
            false
        }

        fn toast(&mut self, _text: &ToastText, _chime: ChimeSetting) -> Toasted {
            Toasted::No
        }

        fn chime(&mut self, chime: ChimeSetting) {
            // Built-in sounds: "Tink" is the quiet one. A named sound is cached by AppKit, so
            // it stays alive while it plays.
            let name = match chime {
                ChimeSetting::Off => return,
                ChimeSetting::Subtle => "Tink",
                ChimeSetting::System => "Glass",
            };
            // SAFETY: AppKit calls on the main thread (the app's UI thread).
            unsafe {
                if let Some(s) = NSSound::soundNamed(&NSString::from_str(name)) {
                    s.play();
                }
            }
        }

        fn open_url(&mut self, url: &str) -> bool {
            super::spawn_opener("/usr/bin/open", url)
        }

        fn raise(&mut self, step: &JumpStep) -> Raised {
            let front = match step {
                JumpStep::RaiseProcess(p) => {
                    let Ok(pid) = i32::try_from(p.pid) else {
                        return Raised::No;
                    };
                    if jump::process_created(p.pid) != Some(p.created) {
                        return Raised::No;
                    }
                    // SAFETY: AppKit calls on the main thread.
                    unsafe { NSRunningApplication::runningApplicationWithProcessIdentifier(pid) }
                        .is_some_and(|app| activate(&app))
                }
                JumpStep::RaiseApp(_) => {
                    // SAFETY: AppKit calls on the main thread; the array holds running
                    // applications, read here and not kept.
                    let first = unsafe {
                        NSRunningApplication::runningApplicationsWithBundleIdentifier(
                            &NSString::from_str(CLAUDE_BUNDLE),
                        )
                        .firstObject()
                    };
                    first.is_some_and(|app| activate(&app))
                }
                JumpStep::RaiseWindow(_) | JumpStep::OpenUrl(_) | JumpStep::Flash => false,
            };
            if front { Raised::Front } else { Raised::No }
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::HashMap;

    use glassbox_core::jump::{JumpStep, Raised};

    use super::{APP_NAME, Desktop, ToastText, Toasted};
    use crate::settings::ChimeSetting;

    /// The real Linux desktop: D-Bus notifications (best-effort); windows are not raised (only
    /// highlighted in GlassBox).
    #[derive(Debug, Default)]
    pub struct System;

    /// Sends one notification on a short-lived thread (connecting to the session bus can take
    /// a moment; the UI never waits for it).
    fn notify(text: ToastText, sound: bool) {
        let _ = std::thread::Builder::new()
            .name("glassbox-notify".into())
            .spawn(move || {
                let run = || -> zbus::Result<()> {
                    use zbus::zvariant::Value;
                    let conn = zbus::blocking::Connection::session()?;
                    let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
                    if sound {
                        hints.insert("sound-name", Value::from("message-new-instant"));
                    } else {
                        hints.insert("suppress-sound", Value::from(true));
                    }
                    let actions: Vec<&str> = Vec::new();
                    conn.call_method(
                        Some("org.freedesktop.Notifications"),
                        "/org/freedesktop/Notifications",
                        Some("org.freedesktop.Notifications"),
                        "Notify",
                        &(
                            APP_NAME,
                            0u32,
                            "",
                            text.title.as_str(),
                            text.body.as_str(),
                            actions,
                            hints,
                            -1i32,
                        ),
                    )?;
                    Ok(())
                };
                if let Err(e) = run() {
                    log::debug!("notification not shown: {e}");
                }
            });
    }

    impl Desktop for System {
        fn os_quiet(&mut self) -> bool {
            false
        }

        fn toast(&mut self, text: &ToastText, chime: ChimeSetting) -> Toasted {
            // The chime is the server's sound hint (a themed "new message" sound).
            let sound = chime != ChimeSetting::Off;
            notify(text.clone(), sound);
            if sound {
                Toasted::WithSound
            } else {
                Toasted::Silent
            }
        }

        fn chime(&mut self, _chime: ChimeSetting) {
            // No sound API of its own: a notification's sound hint is the chime.
        }

        fn open_url(&mut self, url: &str) -> bool {
            super::spawn_opener("xdg-open", url)
        }

        fn raise(&mut self, _step: &JumpStep) -> Raised {
            Raised::No
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod imp {
    pub type System = super::Disabled;
}

/// How long a click waits for the opener to say it has no app for the link.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const OPENER_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// Runs `opener url` (no shell: the URL is one argument). A thread of its own waits for it (so
/// it never lingers as a zombie); the click waits at most [`OPENER_WAIT`] for its answer: true
/// when it succeeded or is still running then (an opener that runs the handler in the
/// foreground, as `xdg-open` may).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn spawn_opener(opener: &str, url: &str) -> bool {
    use std::process::{Command, Stdio};
    let Ok(mut child) = glassbox_core::launch::scrub_agent_env(&mut Command::new(opener))
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let reaper = std::thread::Builder::new()
        .name("glassbox-opener".into())
        .spawn(move || {
            let ok = child.wait().is_ok_and(|s| s.success());
            let _ = tx.send(ok);
        });
    if reaper.is_err() {
        // No thread: hand the link over and do not wait (the child is reaped at exit).
        return true;
    }
    match rx.recv_timeout(OPENER_WAIT) {
        Ok(ok) => ok,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => true,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => false,
    }
}

/// A recording [`Desktop`] for tests.
#[cfg(test)]
pub mod fake {
    use std::cell::RefCell;
    use std::rc::Rc;

    use glassbox_core::jump::{JumpStep, Raised};

    use super::{Desktop, ToastText, Toasted};
    use crate::settings::ChimeSetting;

    /// What the fake was asked to do.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Call {
        Toast(ToastText, ChimeSetting),
        Chime(ChimeSetting),
        OpenUrl(String),
        Raise(JumpStep),
    }

    /// Shared state: the calls so far, and how the fake answers.
    #[derive(Debug, Default)]
    pub struct Log {
        pub calls: Vec<Call>,
        /// The OS is in Do Not Disturb.
        pub quiet: bool,
        /// Toasts fail.
        pub no_toasts: bool,
        /// Toasts carry the system sound (as Windows' do).
        pub toast_sounds: bool,
        /// URLs with these prefixes open.
        pub schemes: Vec<String>,
        /// Steps that raise something.
        pub raises: Vec<JumpStep>,
        /// Steps whose window is found but kept back by the OS (it flashes).
        pub flashes: Vec<JumpStep>,
    }

    /// The fake desktop and its shared log.
    pub fn desktop() -> (Box<dyn Desktop>, Rc<RefCell<Log>>) {
        let log = Rc::new(RefCell::new(Log::default()));
        (Box::new(Fake(Rc::clone(&log))), log)
    }

    struct Fake(Rc<RefCell<Log>>);

    impl Desktop for Fake {
        fn os_quiet(&mut self) -> bool {
            self.0.borrow().quiet
        }
        fn toast(&mut self, text: &ToastText, chime: ChimeSetting) -> Toasted {
            let mut l = self.0.borrow_mut();
            l.calls.push(Call::Toast(text.clone(), chime));
            if l.no_toasts {
                Toasted::No
            } else if l.toast_sounds && chime == ChimeSetting::System {
                Toasted::WithSound
            } else {
                Toasted::Silent
            }
        }
        fn chime(&mut self, chime: ChimeSetting) {
            self.0.borrow_mut().calls.push(Call::Chime(chime));
        }
        fn open_url(&mut self, url: &str) -> bool {
            let mut l = self.0.borrow_mut();
            l.calls.push(Call::OpenUrl(url.to_string()));
            l.schemes.iter().any(|s| url.starts_with(s.as_str()))
        }
        fn raise(&mut self, step: &JumpStep) -> Raised {
            let mut l = self.0.borrow_mut();
            l.calls.push(Call::Raise(step.clone()));
            if l.raises.contains(step) {
                Raised::Front
            } else if l.flashes.contains(step) {
                Raised::Flashed
            } else {
                Raised::No
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::jump::{Proc, WindowRef};

    #[test]
    fn the_chime_is_a_short_quiet_pcm_wav() {
        let wav = chime_wav();
        let n = (CHIME_RATE * CHIME_MS / 1000) as usize;
        assert_eq!(wav.len(), 44 + n * 2);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize,
            wav.len() - 8
        );
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes([wav[20], wav[21]]), 1, "PCM");
        assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 1, "mono");
        assert_eq!(
            u32::from_le_bytes(wav[24..28].try_into().unwrap()),
            CHIME_RATE
        );
        assert_eq!(u16::from_le_bytes([wav[34], wav[35]]), 16, "16-bit");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize,
            n * 2
        );
        let samples: Vec<i16> = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes(*c))
            .collect();
        let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!(peak > 1000, "audible: {peak}");
        assert!(f32::from(peak) < f32::from(i16::MAX) * 0.5, "soft: {peak}");
        // Starts and ends at silence (no clicks).
        assert!(samples[0].unsigned_abs() < 200);
        assert!(samples[n - 1].unsigned_abs() < 200);
        // Made once.
        assert!(std::ptr::eq(chime_wav(), wav));
    }

    #[test]
    fn ico_files_have_one_32_bit_image() {
        let icon = egui::IconData {
            rgba: vec![255; 16 * 16 * 4],
            width: 16,
            height: 16,
        };
        let ico = ico_bytes(&icon).unwrap();
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(ico[6], 16);
        assert_eq!(ico.len(), 22 + 40 + 16 * 16 * 4 + 4 * 16);
        assert_eq!(u32::from_le_bytes(ico[18..22].try_into().unwrap()), 22);
        assert_eq!(
            i32::from_le_bytes(ico[30..34].try_into().unwrap()),
            32,
            "both halves"
        );
        let bad = egui::IconData {
            rgba: vec![0; 3],
            width: 16,
            height: 16,
        };
        assert!(ico_bytes(&bad).is_none());
    }

    #[test]
    fn only_glassbox_deep_links_open() {
        assert!(url_allowed(
            "codex://threads/019a3c2e-8f41-7c11-9a2b-3d4e5f607182"
        ));
        assert!(url_allowed("vscode://file/C:/w/"));
        assert!(url_allowed("vscode-insiders://file/home/me/"));
        for bad in [
            "https://example.com",
            "file:///etc/passwd",
            "vscode://file/a b/",
            "codex://x\n& calc",
            "ms-settings:",
        ] {
            assert!(!url_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn a_jump_tries_each_step_until_one_works() {
        let proc = Proc {
            pid: 5,
            created: 9,
            exe: "windowsterminal.exe".into(),
        };
        let window = WindowRef {
            handle: 7,
            pid: 5,
            created: 9,
        };
        let steps = vec![
            JumpStep::OpenUrl("codex://threads/x".into()),
            JumpStep::OpenUrl("https://not-ours".into()),
            JumpStep::RaiseWindow(window),
            JumpStep::RaiseProcess(proc.clone()),
            JumpStep::Flash,
        ];
        let (mut desk, log) = fake::desktop();
        log.borrow_mut().raises = vec![JumpStep::RaiseProcess(proc.clone())];
        assert_eq!(
            jump(desk.as_mut(), &steps),
            Some((JumpStep::RaiseProcess(proc.clone()), Raised::Front))
        );
        assert_eq!(
            log.borrow().calls,
            vec![
                fake::Call::OpenUrl("codex://threads/x".into()),
                fake::Call::Raise(JumpStep::RaiseWindow(window)),
                fake::Call::Raise(steps[3].clone()),
            ],
            "a link not ours is never opened"
        );
        // Nothing works: the flash is GlassBox's own.
        let (mut desk, log) = fake::desktop();
        assert_eq!(jump(desk.as_mut(), &[JumpStep::Flash]), None);
        assert!(log.borrow().calls.is_empty());
        // The disabled desktop does nothing at all.
        assert_eq!(jump(disabled().as_mut(), &steps), None);
        // The recorded window is found but Windows keeps it back: it flashes, and no other
        // window is raised or flashed.
        let (mut desk, log) = fake::desktop();
        log.borrow_mut().flashes = vec![JumpStep::RaiseWindow(window)];
        log.borrow_mut().raises = vec![JumpStep::RaiseProcess(proc)];
        assert_eq!(
            jump(desk.as_mut(), &steps[2..]),
            Some((JumpStep::RaiseWindow(window), Raised::Flashed))
        );
        assert_eq!(
            log.borrow().calls,
            vec![fake::Call::Raise(JumpStep::RaiseWindow(window))]
        );
    }
}
