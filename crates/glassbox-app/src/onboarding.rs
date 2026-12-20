//! First-run onboarding: a welcome card with a setup checklist that ticks itself, shown instead
//! of the panel layout until the first real event arrives.
//!
//! The checklist is derived each frame from [`OnboardingInputs`] plus a read-only look at
//! Claude Code's `settings.json`, taken on a background thread: once at start, again when the
//! window regains focus and shortly after the install command is copied. The thread wakes the UI
//! once when it has an answer. Nothing else moves unless a row just ticked or the card is fading
//! out, so a static card costs no frames.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Galley, Painter, Pos2, Rect, Sense, Shape,
    Stroke, Vec2, pos2, vec2,
};
use glassbox_core::layout::{self, LayoutInput};
use serde_json::Value;

use crate::actions::UiAction;
use crate::motion::{self, Class, FrameCtx};
use crate::settings_ui::SettingsSection;
use crate::theme::{self, icon};

/// What onboarding knows about the setup so far.
#[derive(Clone, Debug, Default)]
pub struct OnboardingInputs {
    /// The IPC endpoint is listening.
    pub ipc_ok: bool,
    /// Why the IPC endpoint is not listening (shown on the failed row; `None`: no detail).
    pub ipc_error: Option<String>,
    /// Any event (demo included) has arrived this run.
    pub events_seen: bool,
    /// Placeholder the app still passes; the hooks are detected here (see [`hooks_in_settings`]).
    #[allow(
        dead_code,
        reason = "superseded by onboarding's own settings.json check; app.rs still passes it"
    )]
    pub hooks_hint: (),
    /// An MCP client (Claude Desktop) has connected.
    pub mcp_seen: bool,
    /// Usage (token and cost) records have arrived.
    pub usage_seen: bool,
    /// The usage receiver is running.
    pub otel_enabled: bool,
}

/// What onboarding did this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OnboardingOut {
    /// It took the space (the app then skips the panel layout).
    pub shown: bool,
    /// The user chose "I'll do it later": the app persists it as `seen_first_event`.
    pub dismissed: bool,
}

/// Whether Claude Code's user settings register the GlassBox hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookCheck {
    /// A hook command mentions `glassbox-hook`.
    Installed,
    /// The settings parse but no hook command mentions `glassbox-hook`.
    NotFound,
    /// The settings file is missing, unreadable or not JSON.
    Unknown,
}

/// Whether the `glassbox` skill (the `/glassbox` command) is installed for Claude Code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillCheck {
    /// GlassBox's skill file is there.
    Installed,
    /// No skill file of its own, but the GlassBox plugin is on: it brings the command as
    /// `/glassbox:glassbox` (and the hooks).
    Plugin,
    /// A `glassbox` skill that is not GlassBox's is in the way.
    Foreign,
    /// No skill file.
    Missing,
    /// Claude Code's folder is unknown, or the file cannot be read.
    Unknown,
}

/// The text that marks a skill file as GlassBox's (`glassbox_cli::skill::SKILL_MARKER`).
pub const SKILL_MARKER: &str = "Managed by GlassBox";
/// Largest skill file read.
const MAX_SKILL_BYTES: u64 = 64 * 1024;

/// What GlassBox's hook commands contain (`glassbox install` points them at `glassbox-hook`).
const HOOK_MARKER: &str = "glassbox-hook";
/// Largest Claude Code settings file the hooks check reads (it rereads on every focus).
const MAX_CLAUDE_SETTINGS_BYTES: u64 = 1024 * 1024;
/// The command that installs the hooks (and the MCP server).
const INSTALL_CMD: &str = "glassbox install";
/// The command that plays the scripted demo.
const DEMO_CMD: &str = "glassbox demo";
/// How long after the install command is copied the settings are read again.
const RECHECK_AFTER_COPY: Duration = Duration::from_secs(2);

/// Width of the welcome card; narrower windows get their full width minus [`SIDE_MARGIN`].
const CARD_W: f32 = 520.0;
/// Width of the two-column card on wide, short windows.
const WIDE_CARD_W: f32 = 880.0;
/// Narrowest window that may get the two-column card.
const WIDE_MIN_W: f32 = 760.0;
/// Space between the two columns of the wide card.
const WIDE_GUTTER: f32 = 28.0;
/// Space left beside the card on narrow windows (both sides together).
const SIDE_MARGIN: f32 = 24.0;
/// Inside padding of the card.
const CARD_PAD: f32 = 24.0;
/// Inside padding of the card when space is short.
const CARD_PAD_TIGHT: f32 = 16.0;
/// Side of the GlassBox mark's tile.
const MARK: f32 = 40.0;
/// Below this size only the checklist text is shown.
const MIN_CARD: Vec2 = vec2(320.0, 240.0);
/// Horizontal padding inside a checklist row.
const ROW_PAD_X: f32 = 12.0;
/// Vertical padding inside a checklist row.
const ROW_PAD_Y: f32 = 9.0;
/// Vertical padding inside a checklist row of the wide card.
const ROW_PAD_Y_TIGHT: f32 = 6.0;
/// Width of the glyph column of a checklist row.
const GLYPH_COL: f32 = 26.0;
/// Space between a row's text and a fix beside it.
const FIX_GAP: f32 = 12.0;
/// Height of a row in the text-only fallback.
const TEXT_ROW_H: f32 = 18.0;
/// Height of the primary button.
const BUTTON_H: f32 = 30.0;
/// Side of the copy button beside the install command.
const COPY_SIDE: f32 = 22.0;
/// How long a row's check takes to stroke in.
const TICK: Duration = Duration::from_millis(220);

/// Rows of the checklist.
const ROWS: usize = 5;

/// The checklist, in order.
const LISTENING: &str = "GlassBox is listening";
const HOOKS: &str = "Claude Code hooks installed";
const SKILL: &str = "/glassbox command installed";
const MCP: &str = "GlassBox MCP server (optional, for 3D scenes)";
const USAGE: &str = "Token and cost tracking (optional)";

const TITLE: &str = "Watch Claude work";
const SUBTITLE: &str = "Every tool call, edit and command Claude runs, live as it happens.";
const PLAY: &str = "Play the demo";
const PLAY_COPIED: &str = "Copied \u{b7} run it in a terminal";
const PLAY_TIP: &str = "Copies the demo command (`glassbox demo`, with its full path when it is \
                        not on PATH). Paste it into a terminal to stream a scripted session into \
                        GlassBox.";
const LATER: &str = "I'll do it later";
const LATER_TIP: &str = "Hide this. GlassBox opens straight to the panels from now on.";
const TIP: &str = "Tip: hover any icon to see its shortcut";

// ---------------------------------------------------------------------------------------------
// Copied commands

/// `cmd` (a `glassbox ...` command line) as the user can paste it into a terminal (looked up on
/// click, never per frame): see [`cli_command_for`].
fn cli_command(cmd: &str) -> String {
    let path = std::env::var_os("PATH");
    cli_command_for(
        cmd,
        glassbox_core::paths::exe_dir().as_deref(),
        path.as_deref(),
    )
}

/// `cmd` as is when a `glassbox` executable is on `path_var` (or none sits next to the app, as
/// in a development run); otherwise with the full path of the `glassbox` next to the app in
/// `exe_dir`, since the installers do not always put it on `PATH`. A path with spaces is quoted
/// for PowerShell on Windows and for a POSIX shell elsewhere.
fn cli_command_for(
    cmd: &str,
    exe_dir: Option<&Path>,
    path_var: Option<&std::ffi::OsStr>,
) -> String {
    let exe = format!("glassbox{}", std::env::consts::EXE_SUFFIX);
    let Some(args) = cmd.strip_prefix("glassbox ") else {
        return cmd.to_owned();
    };
    let on_path =
        path_var.is_some_and(|p| std::env::split_paths(p).any(|d| d.join(&exe).is_file()));
    let Some(cli) = exe_dir
        .map(|d| d.join(&exe))
        .filter(|c| !on_path && c.is_file())
    else {
        return cmd.to_owned();
    };
    let shown = cli.display().to_string();
    if !shown.contains(' ') {
        format!("{shown} {args}")
    } else if cfg!(windows) {
        format!("& \"{shown}\" {args}")
    } else {
        format!("'{}' {args}", shown.replace('\'', "'\\''"))
    }
}

// ---------------------------------------------------------------------------------------------
// Hook detection

/// Looks for the GlassBox hook in the text of a Claude Code `settings.json`. Bad JSON is
/// [`HookCheck::Unknown`]; JSON without a hook command mentioning `glassbox-hook` is
/// [`HookCheck::NotFound`].
pub fn hooks_in_settings(text: &str) -> HookCheck {
    let Ok(settings) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        return HookCheck::Unknown;
    };
    match settings.get("hooks") {
        Some(hooks) if mentions_hook(hooks) => HookCheck::Installed,
        _ => HookCheck::NotFound,
    }
}

/// True when any `command` string under `v` mentions the GlassBox hook.
fn mentions_hook(v: &Value) -> bool {
    match v {
        Value::Object(map) => map.iter().any(|(k, v)| match v {
            Value::String(s) => k == "command" && s.contains(HOOK_MARKER),
            _ => mentions_hook(v),
        }),
        Value::Array(items) => items.iter().any(mentions_hook),
        _ => false,
    }
}

/// The plugin GlassBox ships (`glassbox_cli::hooks::PLUGIN_NAME`).
const PLUGIN_NAME: &str = "glassbox";

/// Whether the text of a Claude Code `settings.json` turns the GlassBox plugin on
/// (`enabledPlugins: {"glassbox@<marketplace>": true}`, like
/// `glassbox_cli::hooks::enabled_glassbox_plugins`).
pub fn plugin_in_settings(text: &str) -> bool {
    serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
        .ok()
        .and_then(|v| v.get("enabledPlugins").and_then(Value::as_object).cloned())
        .is_some_and(|plugins| {
            plugins.iter().any(|(k, v)| {
                v.as_bool() == Some(true)
                    && k.split_once('@')
                        .is_some_and(|(name, market)| name == PLUGIN_NAME && !market.is_empty())
            })
        })
}

/// The setup a settings file and a skill file show: the GlassBox plugin brings its own hooks
/// and command, so with it on and no skill file of GlassBox's, nothing is missing.
fn setup_of(settings: Option<&str>, skill: SkillCheck) -> (HookCheck, SkillCheck) {
    let hooks = settings.map_or(HookCheck::Unknown, hooks_in_settings);
    if !settings.is_some_and(plugin_in_settings) {
        return (hooks, skill);
    }
    let skill = match skill {
        SkillCheck::Missing | SkillCheck::Unknown => SkillCheck::Plugin,
        s => s,
    };
    (HookCheck::Installed, skill)
}

/// Reads a settings file (read-only); a missing or unreadable file, one that is not a regular
/// file (a FIFO would block the read) or one over [`MAX_CLAUDE_SETTINGS_BYTES`] is `None`.
fn settings_text(path: Option<&Path>) -> Option<String> {
    path.and_then(|p| crate::ingest::read_text_file_limited(p, MAX_CLAUDE_SETTINGS_BYTES))
}

/// The hooks check of a settings file alone.
#[cfg(test)]
fn hooks_in_file(path: Option<&Path>) -> HookCheck {
    settings_text(path).map_or(HookCheck::Unknown, |text| hooks_in_settings(&text))
}

/// Looks at the skill file at `path` (read-only), the way `glassbox doctor` does.
fn skill_in_file(path: Option<&Path>) -> SkillCheck {
    let Some(path) = path else {
        return SkillCheck::Unknown;
    };
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => SkillCheck::Missing,
        Err(_) => SkillCheck::Unknown,
        Ok(_) => match crate::ingest::read_text_file_limited(path, MAX_SKILL_BYTES) {
            Some(text) if text.contains(SKILL_MARKER) => SkillCheck::Installed,
            Some(_) => SkillCheck::Foreign,
            None => SkillCheck::Unknown,
        },
    }
}

/// The skill file the check reads (the path `glassbox install` writes). Tests never read the
/// user's real configuration.
fn skill_file() -> Option<std::path::PathBuf> {
    if cfg!(test) {
        None
    } else {
        glassbox_core::paths::claude_code_skill_file()
    }
}

/// The settings file the hooks check reads. Tests never read the user's real configuration.
fn claude_settings_file() -> Option<std::path::PathBuf> {
    if cfg!(test) {
        None
    } else {
        glassbox_core::paths::claude_code_settings_file()
    }
}

/// The hooks check between reads.
struct HookProbe {
    /// The latest answer (`None` until the first read finishes).
    result: Option<HookCheck>,
    /// The skill's, read along with it.
    skill: Option<SkillCheck>,
    /// A read is under way (at most one at a time).
    running: bool,
}

/// The hooks check, shared by every frame (and every window) of the process.
static HOOK_PROBE: Mutex<HookProbe> = Mutex::new(HookProbe {
    result: None,
    skill: None,
    running: false,
});

/// Locks [`HOOK_PROBE`] (a panicked reader leaves usable data behind).
fn probe() -> MutexGuard<'static, HookProbe> {
    HOOK_PROBE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stores a read's answer and lets the next read start.
fn finish_check((found, skill): (HookCheck, SkillCheck)) {
    let mut p = probe();
    p.result = Some(found);
    p.skill = Some(skill);
    p.running = false;
}

/// Reads the hooks and skill checks (from the files, the settings once; read-only).
fn read_setup() -> (HookCheck, SkillCheck) {
    let settings = settings_text(claude_settings_file().as_deref());
    setup_of(settings.as_deref(), skill_in_file(skill_file().as_deref()))
}

/// The skill check's latest answer (`None` until the first read finishes).
fn skill_check() -> Option<SkillCheck> {
    probe().skill
}

/// The skill check's latest answer, for small hints: reads nothing, starts no read.
pub fn cached_skill() -> Option<SkillCheck> {
    skill_check()
}

/// Whether the `/glassbox` command is installed, for views other than the checklist (the empty
/// state of the chats): starts the first read when there is none yet, and reads again when the
/// window comes back into focus (say from the terminal that ran `glassbox install`). `None`
/// until an answer arrives (it wakes the UI by itself).
pub fn skill_status(ctx: &egui::Context) -> Option<SkillCheck> {
    let id = egui::Id::unique("glassbox_skill_status_focus");
    let focused = ctx.input(|i| i.focused);
    let was = ctx.data_mut(|d| {
        let was = d.get_temp::<bool>(id);
        d.insert_temp(id, focused);
        was
    });
    if was == Some(false) && focused {
        recheck_hooks(ctx, Duration::ZERO);
    }
    hook_check(ctx);
    skill_check()
}

/// Reads the settings again on a background thread after `delay`, then wakes the UI once.
/// Does nothing while a read is under way. Tests answer at once, without a thread or a delay,
/// so their frames never wait on one.
fn recheck_hooks(ctx: &egui::Context, delay: Duration) {
    if cfg!(test) {
        // Never marked running, so parallel tests never see a read under way.
        finish_check(read_setup());
        return;
    }
    {
        let mut p = probe();
        if p.running {
            return;
        }
        p.running = true;
    }
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("glassbox-hooks-check".into())
        .spawn(move || {
            std::thread::sleep(delay);
            finish_check(read_setup());
            // One frame to show the answer (not an animation).
            ctx.request_repaint();
        });
    if let Err(e) = spawned {
        log::warn!("could not start the hooks check: {e}");
        finish_check((HookCheck::Unknown, SkillCheck::Unknown));
    }
}

/// The hooks check, starting the first read when there is no answer yet. `None` while the
/// first read runs; later reads keep showing the previous answer until theirs arrives.
fn hook_check(ctx: &egui::Context) -> Option<HookCheck> {
    let (result, running) = {
        let p = probe();
        (p.result, p.running)
    };
    if result.is_none() && !running {
        recheck_hooks(ctx, Duration::ZERO);
        return probe().result;
    }
    result
}

// ---------------------------------------------------------------------------------------------
// The checklist

/// Where a checklist row stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    /// Not done yet.
    Pending,
    /// Done (an OK check).
    Done,
    /// Broken (an ERR triangle).
    Failed,
}

/// What a row offers to do about itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fix {
    /// Nothing.
    None,
    /// A link to the Diagnostics settings.
    OpenDiagnostics,
    /// The install command as a mono chip, with a copy button.
    CopyInstall,
    /// A link to the usage settings.
    SetUpUsage,
}

/// One checklist row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    label: &'static str,
    /// The label in a word or two (the text-only fallback).
    short: &'static str,
    status: Status,
    /// What the status means, in a few words.
    caption: String,
    /// The caption in a word or two (the text-only fallback).
    brief: &'static str,
    fix: Fix,
}

/// "2s ago", "3m ago" ("just now" under a second).
fn ago(d: Duration) -> String {
    match d.as_secs() {
        0 => "just now".to_owned(),
        s @ 1..60 => format!("{s}s ago"),
        s => format!("{}m ago", s / 60),
    }
}

/// The checklist for `inputs`, the hooks check (`None`: still reading) and how long ago the
/// first event arrived.
fn checklist(
    inputs: &OnboardingInputs,
    (hooks, skill): (Option<HookCheck>, Option<SkillCheck>),
    first_event_ago: Option<Duration>,
) -> [Item; ROWS] {
    let listening = if inputs.ipc_ok {
        Item {
            label: LISTENING,
            short: "Listening",
            status: Status::Done,
            caption: "Ready for events".to_owned(),
            brief: "ready",
            fix: Fix::None,
        }
    } else {
        // The bind error on one line (the row wraps it to two and cuts the rest).
        let error = inputs
            .ipc_error
            .as_deref()
            .map(|e| e.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|e| !e.is_empty());
        Item {
            label: LISTENING,
            short: "Listening",
            status: Status::Failed,
            caption: error.unwrap_or_else(|| "Could not open the event pipe".to_owned()),
            brief: "failed",
            fix: Fix::OpenDiagnostics,
        }
    };
    let (status, caption, brief, fix) = if inputs.events_seen {
        let when = first_event_ago.map_or_else(|| "just now".to_owned(), ago);
        (
            Status::Done,
            format!("Connected \u{b7} first event {when}"),
            "connected",
            Fix::None,
        )
    } else {
        match hooks {
            Some(HookCheck::Installed) => (
                Status::Done,
                "Installed \u{b7} waiting for the first event".to_owned(),
                "installed",
                Fix::None,
            ),
            Some(HookCheck::NotFound) => (
                Status::Pending,
                "Not set up yet \u{b7} run this in a terminal".to_owned(),
                "not set up",
                Fix::CopyInstall,
            ),
            Some(HookCheck::Unknown) => (
                Status::Pending,
                "Not detected \u{b7} run this in a terminal".to_owned(),
                "not detected",
                Fix::CopyInstall,
            ),
            None => (
                Status::Pending,
                "Checking Claude Code settings\u{2026}".to_owned(),
                "checking\u{2026}",
                Fix::None,
            ),
        }
    };
    let hooks = Item {
        label: HOOKS,
        short: "Hooks",
        status,
        caption,
        brief,
        fix,
    };
    let (status, caption, brief, fix) = match skill {
        Some(SkillCheck::Installed) => (
            Status::Done,
            "Type /glassbox on in a chat to watch it".to_owned(),
            "installed",
            Fix::None,
        ),
        Some(SkillCheck::Plugin) => (
            Status::Done,
            "From the GlassBox plugin \u{b7} type /glassbox:glassbox on".to_owned(),
            "plugin",
            Fix::None,
        ),
        Some(SkillCheck::Foreign) => (
            Status::Pending,
            "Another skill named glassbox is in the way".to_owned(),
            "in the way",
            Fix::None,
        ),
        Some(SkillCheck::Missing | SkillCheck::Unknown) => (
            Status::Pending,
            "Not found \u{b7} glassbox\u{a0}install adds it".to_owned(),
            "not found",
            // One copy button for the command: the hooks row's, when it has one.
            if hooks.fix == Fix::CopyInstall {
                Fix::None
            } else {
                Fix::CopyInstall
            },
        ),
        None => (
            Status::Pending,
            "Checking\u{2026}".to_owned(),
            "checking\u{2026}",
            Fix::None,
        ),
    };
    let command = Item {
        label: SKILL,
        short: "/glassbox",
        status,
        caption,
        brief,
        fix,
    };
    let mcp = Item {
        label: MCP,
        short: "MCP (optional)",
        status: if inputs.mcp_seen {
            Status::Done
        } else {
            Status::Pending
        },
        caption: if inputs.mcp_seen {
            "Claude Desktop connected".to_owned()
        } else {
            // No break inside the command.
            "Waiting for Claude Desktop \u{b7} glassbox\u{a0}install adds it".to_owned()
        },
        brief: if inputs.mcp_seen {
            "connected"
        } else {
            "waiting"
        },
        fix: Fix::None,
    };
    let usage = if inputs.usage_seen {
        Item {
            label: USAGE,
            short: "Usage (optional)",
            status: Status::Done,
            caption: "Receiving usage".to_owned(),
            brief: "receiving",
            fix: Fix::None,
        }
    } else {
        Item {
            label: USAGE,
            short: "Usage (optional)",
            status: Status::Pending,
            caption: if inputs.otel_enabled {
                "Receiver on \u{b7} waiting for Claude Code telemetry".to_owned()
            } else {
                "Off \u{b7} shows tokens and cost per turn".to_owned()
            },
            brief: if inputs.otel_enabled {
                "receiver on"
            } else {
                "off"
            },
            fix: Fix::SetUpUsage,
        }
    };
    [listening, hooks, command, mcp, usage]
}

// ---------------------------------------------------------------------------------------------
// State between frames

/// Onboarding's state between frames (egui temp memory).
#[derive(Clone, Debug, Default)]
struct Memory {
    /// Row statuses as last drawn (`None` before the first frame).
    last: Option<[Status; ROWS]>,
    /// When each row's check started stroking in (`None`: not stroking).
    ticked_at: [Option<Instant>; ROWS],
    /// When the card started fading out.
    fade_at: Option<Instant>,
    /// The pass the card was last drawn in.
    drawn_pass: Option<u64>,
    /// When the first event arrived (while the card was up).
    first_event_at: Option<Instant>,
    /// Whether the window had focus last frame (`None` before the first frame).
    focused: Option<bool>,
    /// "Play the demo" copied its command.
    demo_copied: bool,
    /// The install command was copied.
    install_copied: bool,
    /// "I'll do it later" was clicked.
    dismissed: bool,
}

impl Memory {
    /// Notes this frame's row statuses: a row that turned [`Status::Done`] since the last frame
    /// strokes its check in over [`TICK`] (instantly with Reduce Motion). Returns each row's
    /// check progress (0..=1) and whether a stroke is still running (wants frames).
    fn tick(
        &mut self,
        statuses: [Status; ROWS],
        now: Instant,
        reduce: bool,
    ) -> ([f32; ROWS], bool) {
        let prev = self.last.replace(statuses);
        let mut progress = [0.0; ROWS];
        let mut moving = false;
        for (i, status) in statuses.iter().enumerate() {
            if *status != Status::Done {
                self.ticked_at[i] = None;
                continue;
            }
            if !reduce && prev.is_some_and(|p| p[i] != Status::Done) {
                self.ticked_at[i] = Some(now);
            }
            progress[i] = match self.ticked_at[i] {
                Some(at) => {
                    let t = now.saturating_duration_since(at).as_secs_f32() / TICK.as_secs_f32();
                    if t >= 1.0 {
                        self.ticked_at[i] = None;
                        1.0
                    } else {
                        moving = true;
                        motion::ease_out_cubic(t)
                    }
                }
                None => 1.0,
            };
        }
        (progress, moving)
    }

    /// The card's opacity this frame, or `None` when it is gone. Once an event arrives, a card
    /// that was on screen last pass fades out over `fade` (`fade_at` is set from that pass on);
    /// one that was not stays away.
    fn visibility(
        &mut self,
        events_seen: bool,
        pass: u64,
        now: Instant,
        fade: Duration,
    ) -> Option<f32> {
        if self.dismissed {
            return None;
        }
        let drawn_last = self.drawn_pass.is_some_and(|p| p + 1 >= pass);
        if !events_seen {
            self.fade_at = None;
            self.drawn_pass = Some(pass);
            return Some(1.0);
        }
        let at = match self.fade_at {
            Some(at) => at,
            None if drawn_last => *self.fade_at.insert(now),
            None => return None,
        };
        let t = now.saturating_duration_since(at).as_secs_f32() / fade.as_secs_f32().max(1e-3);
        if t >= 1.0 {
            self.drawn_pass = None;
            return None;
        }
        self.drawn_pass = Some(pass);
        Some(1.0 - motion::standard(t))
    }
}

// ---------------------------------------------------------------------------------------------
// Drawing

/// Draws onboarding into `rect`: the welcome card centred over skeleton panels, or only the
/// checklist text when `rect` is under 320×240 or the card does not fit.
pub fn run(
    ui: &mut egui::Ui,
    rect: Rect,
    inputs: &OnboardingInputs,
    fx: &mut FrameCtx,
) -> OnboardingOut {
    if !rect.is_finite() || rect.width() < 40.0 || rect.height() < TEXT_ROW_H {
        return OnboardingOut::default();
    }
    let id = ui.scope_id().with("onboarding");
    let now = fx.clock.now();
    let pass = ui.ctx().cumulative_pass_nr();
    let mut mem: Memory = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let fade = if fx.reduce_motion {
        motion::FAST
    } else {
        motion::SLOW
    };
    let Some(alpha) = mem.visibility(inputs.events_seen, pass, now, fade) else {
        let dismissed = mem.dismissed;
        ui.data_mut(|d| d.insert_temp(id, mem));
        return OnboardingOut {
            shown: false,
            dismissed,
        };
    };
    // Fading out (from the pass the first event arrived on, when alpha is still 1).
    let fading = mem.fade_at.is_some();
    if fading {
        fx.clock.want_in(Duration::ZERO, Class::Arrival);
    }

    // Coming back to the window (say from the terminal that ran `glassbox install`) reads the
    // settings again; the answer wakes the UI by itself, so waiting costs no frames.
    let ctx = ui.ctx().clone();
    let focused = ctx.input(|i| i.focused);
    if mem.focused == Some(false) && focused {
        recheck_hooks(&ctx, Duration::ZERO);
    }
    mem.focused = Some(focused);
    let hooks = hook_check(&ctx);

    if inputs.events_seen {
        mem.first_event_at
            .get_or_insert(fx.last_event_at.unwrap_or(now));
    } else {
        mem.first_event_at = None;
    }
    let first_event_ago = mem.first_event_at.map(|t| now.saturating_duration_since(t));
    let items = checklist(inputs, (hooks, skill_check()), first_event_ago);
    let (progress, moving) = mem.tick(items.clone().map(|i| i.status), now, fx.reduce_motion);
    if moving {
        fx.clock.want_in(Duration::ZERO, Class::Arrival);
    }

    let mut painter = ui.painter_at(rect);
    painter.multiply_opacity(alpha);
    let mut cx = Cx {
        ui,
        painter,
        id,
        interactive: !fading,
        opacity: fx.opacity,
        mem: &mut mem,
        actions: fx.actions,
    };
    let fits = rect.width() >= MIN_CARD.x
        && rect.height() >= MIN_CARD.y
        && card(&mut cx, rect, &items, &progress);
    if !fits {
        text_only(&mut cx, rect, &items, &progress);
    }
    let dismissed = mem.dismissed;
    ui.data_mut(|d| d.insert_temp(id, mem));
    OnboardingOut {
        shown: true,
        dismissed,
    }
}

/// What the drawing functions share.
struct Cx<'a, 'u> {
    ui: &'u mut egui::Ui,
    /// Clipped to onboarding's rect, at the fade's opacity.
    painter: Painter,
    id: egui::Id,
    /// Clicks count (not while fading out).
    interactive: bool,
    /// Surface opacity (below 1 in see-through HUD mode).
    opacity: f32,
    mem: &'a mut Memory,
    actions: &'a mut Vec<UiAction>,
}

impl Cx<'_, '_> {
    /// A clickable (or, while fading, hover-only) area with an accessible name.
    fn button(&mut self, rect: Rect, key: &str, role: egui::Role, label: &str) -> egui::Response {
        let sense = if self.interactive {
            Sense::click()
        } else {
            Sense::hover()
        };
        let resp = self.ui.interact(rect, self.id.with(key), sense);
        resp.widget_info(|| egui::WidgetInfo::labeled(role, self.interactive, label));
        if self.interactive && resp.hovered() {
            self.ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        resp
    }

    /// Names a painted area for assistive tech (and tests).
    fn label(&mut self, rect: Rect, key: &str, label: &str) {
        let resp = self.ui.interact(rect, self.id.with(key), Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
    }
}

/// A galley of `text` wrapped at `width` into at most `rows` rows, cut with an ellipsis.
fn wrapped(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
    rows: usize,
) -> Arc<Galley> {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, width.max(1.0));
    job.wrap.max_rows = rows;
    job.wrap.overflow_character = Some('\u{2026}');
    painter.layout_job(job)
}

/// A single line of `text`, cut with an ellipsis at `width`.
fn line(painter: &Painter, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(width.max(1.0));
    painter.layout_job(job)
}

/// Width of `text` on one line.
fn one_line_w(painter: &Painter, text: &str, font: FontId) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), font, *theme::TEXT)
        .size()
        .x
}

/// The accessible name of a row: its label and where it stands.
fn row_name(item: &Item) -> String {
    let state = match item.status {
        Status::Pending => "to do",
        Status::Done => "done",
        Status::Failed => "failed",
    };
    format!("{}: {state} \u{b7} {}", item.label, item.caption)
}

/// Paints a row's glyph centred on `c` at radius `r`: an open circle while pending, an OK check
/// stroked in by `progress` when done, an ERR triangle when failed.
fn row_glyph(painter: &Painter, c: Pos2, r: f32, status: Status, progress: f32) {
    match status {
        Status::Pending => {
            painter.circle_stroke(c, r - 1.0, Stroke::new(1.25, theme::FAINT_DECOR));
        }
        Status::Failed => {
            theme::state_glyph(
                painter,
                c,
                r * 0.8,
                theme::StateGlyph::Triangle,
                *theme::ERR,
            );
        }
        Status::Done => {
            let p = progress.clamp(0.0, 1.0);
            if p < 1.0 {
                painter.circle_stroke(
                    c,
                    r - 1.0,
                    Stroke::new(1.25, theme::FAINT_DECOR.gamma_multiply(1.0 - p)),
                );
            }
            painter.circle_filled(c, r, theme::tint(theme::OK, theme::TINT_CHIP * 1.5 * p));
            // The check, drawn along its length up to `p`.
            let pts = [
                c + vec2(-0.5, 0.02) * r,
                c + vec2(-0.14, 0.4) * r,
                c + vec2(0.55, -0.4) * r,
            ];
            let first = pts[0].distance(pts[1]);
            let total = first + pts[1].distance(pts[2]);
            let along = total * p;
            let mut path = vec![pts[0]];
            if along <= first {
                path.push(pts[0].lerp(pts[1], along / first));
            } else {
                path.push(pts[1]);
                path.push(pts[1].lerp(pts[2], (along - first) / (total - first)));
            }
            painter.add(Shape::line(path, Stroke::new(1.75, theme::OK)));
        }
    }
}

/// A row's text colours: label, then caption.
fn row_colors(status: Status) -> (Color32, Color32) {
    match status {
        Status::Pending => (*theme::TEXT, *theme::DIM),
        Status::Done => (*theme::DIM, *theme::FAINT),
        Status::Failed => (*theme::TEXT, *theme::ERR),
    }
}

/// The only-text fallback: one short line per row ("glyph Hooks · status") that fits, as a
/// block centred in `rect`. A row whose fix is the install command names it instead.
fn text_only(cx: &mut Cx, rect: Rect, items: &[Item; ROWS], progress: &[f32; ROWS]) {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fit = ((rect.height() / TEXT_ROW_H).floor() as usize).min(items.len());
    let text_w = (rect.width() - 16.0 - 16.0).max(1.0);
    let lines: Vec<Arc<Galley>> = items
        .iter()
        .take(fit)
        .map(|item| {
            let (ink, sub) = row_colors(item.status);
            let mut job = LayoutJob::default();
            job.append(
                item.short,
                0.0,
                egui::TextFormat::simple(theme::small(), ink),
            );
            if item.fix == Fix::CopyInstall {
                job.append(
                    " \u{b7} run ",
                    0.0,
                    egui::TextFormat::simple(theme::small(), sub),
                );
                // Spaces inside the highlight pad it on both sides.
                job.append(
                    &format!(" {INSTALL_CMD} "),
                    0.0,
                    egui::TextFormat {
                        font_id: FontId::monospace(theme::FONT_SMALL - 1.0),
                        color: *theme::TEXT,
                        background: *theme::SURFACE_3,
                        valign: egui::Align::Center,
                        ..egui::TextFormat::default()
                    },
                );
            } else {
                job.append(
                    &format!(" \u{b7} {}", item.brief),
                    0.0,
                    egui::TextFormat::simple(theme::small(), sub),
                );
            }
            job.wrap = TextWrapping::truncate_at_width(text_w);
            cx.painter.layout_job(job)
        })
        .collect();
    let block_w = lines.iter().map(|g| g.size().x).fold(0.0, f32::max) + 16.0;
    let x = (rect.center().x - block_w / 2.0).max(rect.min.x + 8.0);
    #[allow(clippy::cast_precision_loss)]
    let mut y = rect.center().y - fit as f32 * TEXT_ROW_H / 2.0;
    for ((item, p), g) in items.iter().zip(progress).zip(lines) {
        let row = Rect::from_min_size(pos2(x, y), vec2(block_w, TEXT_ROW_H));
        row_glyph(
            &cx.painter,
            pos2(x + 5.0, row.center().y),
            5.0,
            item.status,
            *p,
        );
        let ink = row_colors(item.status).0;
        cx.painter
            .galley(pos2(x + 16.0, row.center().y - g.size().y / 2.0), g, ink);
        cx.label(row, item.label, &row_name(item));
        y += TEXT_ROW_H;
    }
}

/// How much of the card is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    /// Mark, headline, subtitle, checklist, buttons and tip.
    Full,
    /// Headline, subtitle, checklist and buttons.
    NoMark,
    /// Two columns for wide, short windows: headline, subtitle, buttons and tip on the left,
    /// the checklist on the right.
    Wide,
    /// Headline, checklist and buttons, tighter.
    Bare,
}

/// One row, laid out.
struct RowLayout {
    label: Arc<Galley>,
    caption: Arc<Galley>,
    /// Width of the row's fix (0: none).
    fix_w: f32,
    /// The fix sits right of the text (else on a line below it).
    fix_inline: bool,
    /// Vertical padding.
    pad_y: f32,
    h: f32,
}

/// Width of a row's fix.
fn fix_width(painter: &Painter, fix: Fix) -> f32 {
    match fix {
        Fix::None => 0.0,
        Fix::OpenDiagnostics => one_line_w(painter, "Open Diagnostics", theme::small()),
        Fix::SetUpUsage => one_line_w(painter, "Set up", theme::small()),
        Fix::CopyInstall => command_chip_width(painter) + 4.0 + COPY_SIDE,
    }
}

/// Width of the mono chip showing the install command.
fn command_chip_width(painter: &Painter) -> f32 {
    one_line_w(painter, INSTALL_CMD, theme::mono()) + 12.0
}

/// Lays out a row for a checklist `width` wide. A fix sits beside the text only when the label
/// and the caption each still fit on one line; otherwise it goes below them.
fn layout_row(painter: &Painter, item: &Item, width: f32, pad_y: f32) -> RowLayout {
    let full_w = width - 2.0 * ROW_PAD_X - GLYPH_COL;
    let fix_w = fix_width(painter, item.fix);
    let beside = full_w - fix_w - FIX_GAP;
    let fix_inline = fix_w > 0.0
        && one_line_w(painter, item.label, theme::label()) <= beside
        && one_line_w(painter, &item.caption, theme::small()) <= beside;
    let text_w = if fix_inline { beside } else { full_w };
    let (ink, sub) = row_colors(item.status);
    let label = wrapped(painter, item.label, theme::label(), ink, text_w, 2);
    let caption = wrapped(painter, &item.caption, theme::small(), sub, text_w, 2);
    let mut h = 2.0 * pad_y + label.size().y + 2.0 + caption.size().y;
    if fix_w > 0.0 && !fix_inline {
        h += 6.0 + theme::CHIP_H.max(COPY_SIDE);
    }
    RowLayout {
        label,
        caption,
        fix_w,
        fix_inline,
        pad_y,
        h,
    }
}

/// The primary button and the "later" link, measured.
struct Buttons {
    /// The primary button's label as it reads now.
    play: Arc<Galley>,
    /// The primary button's width: room for either of its labels, so a click moves nothing.
    play_w: f32,
    later: Arc<Galley>,
}

impl Buttons {
    fn new(painter: &Painter, demo_copied: bool) -> Buttons {
        let measure = |glyph: &str, text: &str| {
            painter.layout_no_wrap(format!("{glyph}  {text}"), theme::label(), *theme::BG)
        };
        let before = measure(icon::PLAY, PLAY);
        let after = measure(icon::CHECK, PLAY_COPIED);
        let play_w = before.size().x.max(after.size().x) + 28.0;
        Buttons {
            play: if demo_copied { after } else { before },
            play_w,
            later: painter.layout_no_wrap(LATER.to_owned(), theme::body(), *theme::DIM),
        }
    }

    /// "I'll do it later" goes below the primary button in a column `width` wide.
    fn stacked(&self, width: f32) -> bool {
        self.play_w + 16.0 + self.later.size().x > width
    }

    /// Height of the buttons in a column `width` wide.
    fn height(&self, width: f32) -> f32 {
        if self.stacked(width) {
            BUTTON_H + 8.0 + self.later.size().y
        } else {
            BUTTON_H
        }
    }
}

/// The card laid out at one [`Level`].
struct Plan {
    level: Level,
    size: Vec2,
    pad: f32,
    /// Space between the headline, the checklist and the buttons.
    gap: f32,
    /// Width of the headline column: the inner width, or the left column of [`Level::Wide`].
    text_w: f32,
    /// Width of the checklist.
    list_w: f32,
    title: Arc<Galley>,
    subtitle: Option<Arc<Galley>>,
    tip: Option<Arc<Galley>>,
    rows: Vec<RowLayout>,
    /// Height of the mark, headline and subtitle.
    head_h: f32,
    /// Height of the buttons and tip.
    foot_h: f32,
}

impl Plan {
    /// Lays the card out at `level` for `rect`.
    fn new(
        painter: &Painter,
        level: Level,
        rect: Rect,
        items: &[Item; ROWS],
        buttons: &Buttons,
    ) -> Plan {
        let wide = level == Level::Wide;
        let card_w = if wide { WIDE_CARD_W } else { CARD_W }.min(rect.width() - SIDE_MARGIN);
        let pad = match level {
            Level::Full | Level::NoMark => CARD_PAD,
            Level::Wide | Level::Bare => CARD_PAD_TIGHT,
        };
        let inner = card_w - 2.0 * pad;
        let (text_w, list_w) = if wide {
            let left = (inner * 0.38).floor().clamp(220.0, 320.0);
            (left, inner - left - WIDE_GUTTER)
        } else {
            (inner, inner)
        };
        let title = line(painter, TITLE, theme::display(), *theme::TEXT, text_w);
        let subtitle = (level != Level::Bare).then(|| {
            let rows = if wide { 3 } else { 2 };
            wrapped(painter, SUBTITLE, theme::body(), *theme::DIM, text_w, rows)
        });
        let tip = matches!(level, Level::Full | Level::Wide)
            .then(|| line(painter, TIP, theme::caption(), *theme::FAINT, text_w));
        let pad_y = if wide { ROW_PAD_Y_TIGHT } else { ROW_PAD_Y };
        let rows: Vec<RowLayout> = items
            .iter()
            .map(|it| layout_row(painter, it, list_w, pad_y))
            .collect();
        let gap = if level == Level::Bare { 12.0 } else { 18.0 };
        let head_h = if level == Level::Full {
            MARK + 14.0
        } else {
            0.0
        } + title.size().y
            + subtitle.as_ref().map_or(0.0, |g| 4.0 + g.size().y);
        let foot_h = buttons.height(text_w) + tip.as_ref().map_or(0.0, |g| 12.0 + g.size().y);
        let list_h = rows.iter().map(|r| r.h).sum::<f32>();
        let body_h = if wide {
            (head_h + gap + foot_h).max(list_h)
        } else {
            head_h + gap + list_h + gap + foot_h
        };
        Plan {
            level,
            size: vec2(card_w, body_h + 2.0 * pad),
            pad,
            gap,
            text_w,
            list_w,
            title,
            subtitle,
            tip,
            rows,
            head_h,
            foot_h,
        }
    }
}

/// Paints the card centred in `rect` over skeleton panels; false (painting nothing) when even
/// its barest form does not fit.
fn card(cx: &mut Cx, rect: Rect, items: &[Item; ROWS], progress: &[f32; ROWS]) -> bool {
    let painter = cx.painter.clone();
    let buttons = Buttons::new(&painter, cx.mem.demo_copied);
    let levels: &[Level] = if rect.width() >= WIDE_MIN_W {
        &[Level::Full, Level::NoMark, Level::Wide, Level::Bare]
    } else {
        &[Level::Full, Level::NoMark, Level::Bare]
    };
    let Some(plan) = levels
        .iter()
        .map(|&level| Plan::new(&painter, level, rect, items, &buttons))
        .find(|p| p.size.y <= rect.height() - 16.0)
    else {
        return false;
    };

    let card = Rect::from_center_size(rect.center(), plan.size);
    // While fading out the real panels are already laid out underneath: no placeholder panels.
    if cx.interactive {
        skeleton(&painter, rect, card, cx.opacity);
    }
    painter.add(theme::ELEV_OVERLAY.as_shape(card, CornerRadius::same(theme::ROUNDING)));
    theme::card(&painter, card, cx.opacity.max(0.9));

    let Plan {
        level,
        size,
        pad,
        gap,
        text_w,
        list_w,
        title,
        subtitle,
        tip,
        rows,
        head_h,
        foot_h,
    } = plan;
    let x = card.min.x + pad;
    let top = card.min.y + pad;
    let body_h = size.y - 2.0 * pad;
    let list_h = rows.iter().map(|r| r.h).sum::<f32>();
    let (mut y, list_at) = if level == Level::Wide {
        // Both columns centred vertically in the card.
        (
            top + (body_h - (head_h + gap + foot_h)) / 2.0,
            pos2(x + text_w + WIDE_GUTTER, top + (body_h - list_h) / 2.0),
        )
    } else {
        (top, pos2(x, top + head_h + gap))
    };

    if level == Level::Full {
        let tile = Rect::from_min_size(pos2(x, y), Vec2::splat(MARK));
        painter.rect_filled(tile, CornerRadius::same(theme::ROUNDING), theme::SURFACE_3);
        painter.text(
            tile.center(),
            Align2::CENTER_CENTER,
            icon::CUBE_TRANSPARENT,
            FontId::proportional(22.0),
            *theme::ACCENT,
        );
        y += MARK + 14.0;
    }
    let title_h = title.size().y;
    let title_rect = Rect::from_min_size(pos2(x, y), title.size());
    painter.galley(title_rect.min, title, *theme::TEXT);
    cx.label(title_rect, "title", TITLE);
    y += title_h;
    if let Some(g) = subtitle {
        y += 4.0;
        let gh = g.size().y;
        painter.galley(pos2(x, y), g, *theme::DIM);
        y += gh;
    }
    y += gap;

    checklist_block(cx, list_at, list_w, items, rows, progress);
    if level != Level::Wide {
        y = list_at.y + list_h + gap;
    }

    y = draw_buttons(cx, pos2(x, y), text_w, &buttons);
    if let Some(g) = tip {
        painter.galley(pos2(x, y + 12.0), g, *theme::FAINT);
    }
    true
}

/// The checklist at `at`, `width` wide: one SURFACE_2 block, hairlines between rows.
fn checklist_block(
    cx: &mut Cx,
    at: Pos2,
    width: f32,
    items: &[Item; ROWS],
    rows: Vec<RowLayout>,
    progress: &[f32; ROWS],
) {
    let painter = cx.painter.clone();
    let list_h = rows.iter().map(|r| r.h).sum::<f32>();
    painter.rect_filled(
        Rect::from_min_size(at, vec2(width, list_h)),
        CornerRadius::same(theme::CONTROL_ROUNDING + 2),
        theme::with_opacity(theme::SURFACE_2, cx.opacity.max(0.9)),
    );
    let mut y = at.y;
    for (i, ((item, row), p)) in items.iter().zip(rows).zip(progress).enumerate() {
        let r = Rect::from_min_size(pos2(at.x, y), vec2(width, row.h));
        if i > 0 {
            painter.line_segment(
                [
                    pos2(r.min.x + ROW_PAD_X, r.min.y),
                    pos2(r.max.x - ROW_PAD_X, r.min.y),
                ],
                Stroke::new(1.0, theme::BORDER),
            );
        }
        draw_row(cx, r, item, row, *p);
        y += r.height();
    }
}

/// The primary button and the "later" link at `at` in a column `width` wide. Returns their
/// bottom edge.
fn draw_buttons(cx: &mut Cx, at: Pos2, width: f32, buttons: &Buttons) -> f32 {
    let painter = cx.painter.clone();
    let play_text = if cx.mem.demo_copied {
        PLAY_COPIED
    } else {
        PLAY
    };
    let play = Rect::from_min_size(at, vec2(buttons.play_w, BUTTON_H));
    let resp = cx.button(play, "play", egui::Role::Button, play_text);
    let fill = if resp.hovered() && cx.interactive {
        theme::lerp_color(theme::ACCENT, theme::TEXT, 0.15)
    } else {
        *theme::ACCENT
    };
    painter.rect_filled(play, CornerRadius::same(theme::CONTROL_ROUNDING), fill);
    painter.galley(
        play.center() - buttons.play.size() / 2.0,
        buttons.play.clone(),
        *theme::BG,
    );
    if resp.on_hover_text(PLAY_TIP).clicked() {
        cx.actions.push(UiAction::CopyText(cli_command(DEMO_CMD)));
        cx.mem.demo_copied = true;
    }

    let stacked = buttons.stacked(width);
    let later_size = buttons.later.size();
    let later_pos = if stacked {
        pos2(at.x, play.max.y + 8.0)
    } else {
        pos2(play.max.x + 16.0, play.center().y - later_size.y / 2.0)
    };
    let later = Rect::from_min_size(later_pos, later_size);
    let resp = cx.button(later.expand(2.0), "later", egui::Role::Link, LATER);
    let hovered = resp.hovered() && cx.interactive;
    let ink = if hovered { *theme::TEXT } else { *theme::DIM };
    painter.galley(later.min, buttons.later.clone(), ink);
    if hovered {
        painter.line_segment(
            [pos2(later.min.x, later.max.y), later.max],
            Stroke::new(1.0, ink),
        );
    }
    if resp.on_hover_text(LATER_TIP).clicked() {
        cx.mem.dismissed = true;
    }
    if stacked { later.max.y } else { play.max.y }
}

/// One checklist row in `r`: glyph, label, caption and its fix.
fn draw_row(cx: &mut Cx, r: Rect, item: &Item, row: RowLayout, progress: f32) {
    let painter = cx.painter.clone();
    cx.label(r, item.label, &row_name(item));
    let text_x = r.min.x + ROW_PAD_X + GLYPH_COL;
    let top = r.min.y + row.pad_y;
    let label_h = row.label.size().y;
    let first_h = row
        .label
        .rows
        .first()
        .map_or(label_h, |r| r.rect().height());
    row_glyph(
        &painter,
        pos2(r.min.x + ROW_PAD_X + 8.0, top + first_h / 2.0),
        7.0,
        item.status,
        progress,
    );
    let (ink, sub) = row_colors(item.status);
    painter.galley(pos2(text_x, top), row.label, ink);
    let cap_y = top + label_h + 2.0;
    let cap_h = row.caption.size().y;
    painter.galley(pos2(text_x, cap_y), row.caption, sub);
    if row.fix_w <= 0.0 {
        return;
    }
    let fix_h = theme::CHIP_H.max(COPY_SIDE);
    let origin = if row.fix_inline {
        pos2(r.max.x - ROW_PAD_X - row.fix_w, r.center().y - fix_h / 2.0)
    } else {
        pos2(text_x, cap_y + cap_h + 6.0)
    };
    let fix = Rect::from_min_size(origin, vec2(row.fix_w, fix_h));
    draw_fix(cx, fix, item.fix);
}

/// A row's fix in `rect` (a link, or the install command with its copy button).
fn draw_fix(cx: &mut Cx, rect: Rect, fix: Fix) {
    let painter = cx.painter.clone();
    match fix {
        Fix::None => {}
        Fix::OpenDiagnostics | Fix::SetUpUsage => {
            let (text, section) = if fix == Fix::OpenDiagnostics {
                ("Open Diagnostics", SettingsSection::Diagnostics)
            } else {
                ("Set up", SettingsSection::Usage)
            };
            let g = painter.layout_no_wrap(text.to_owned(), theme::small(), *theme::INFO);
            let at = pos2(rect.min.x, rect.center().y - g.size().y / 2.0);
            let hit = Rect::from_min_size(at, g.size()).expand(3.0);
            let resp = cx.button(hit, text, egui::Role::Link, text);
            let hovered = resp.hovered() && cx.interactive;
            let gs = g.size();
            painter.galley(at, g, *theme::INFO);
            if hovered {
                let y = at.y + gs.y;
                painter.line_segment(
                    [pos2(at.x, y), pos2(at.x + gs.x, y)],
                    Stroke::new(1.0, theme::INFO),
                );
            }
            if resp.clicked() {
                cx.actions.push(UiAction::OpenSettingsAt(section));
            }
        }
        Fix::CopyInstall => {
            let chip_w = command_chip_width(&painter);
            let chip = Rect::from_min_size(
                pos2(rect.min.x, rect.center().y - theme::CHIP_H / 2.0),
                vec2(chip_w, theme::CHIP_H),
            );
            painter.rect_filled(
                chip,
                CornerRadius::same(theme::CHIP_ROUNDING),
                theme::SURFACE_3,
            );
            painter.text(
                chip.center(),
                Align2::CENTER_CENTER,
                INSTALL_CMD,
                theme::mono(),
                *theme::TEXT,
            );
            let copy = Rect::from_min_size(
                pos2(chip.max.x + 4.0, rect.center().y - COPY_SIDE / 2.0),
                Vec2::splat(COPY_SIDE),
            );
            let name = format!("Copy {INSTALL_CMD}");
            let resp = cx.button(copy, "copy_install", egui::Role::Button, &name);
            let hovered = resp.hovered() && cx.interactive;
            // A filled button, so it reads as one next to the chip.
            painter.rect_filled(
                copy,
                CornerRadius::same(theme::CHIP_ROUNDING),
                if hovered {
                    theme::BORDER_STRONG
                } else {
                    theme::SURFACE_3
                },
            );
            let (glyph, ink, tip) = if cx.mem.install_copied {
                (icon::CHECK, *theme::OK, "Copied")
            } else {
                (icon::COPY, *theme::TEXT, "Copy to the clipboard")
            };
            painter.text(
                copy.center(),
                Align2::CENTER_CENTER,
                glyph,
                FontId::proportional(15.0),
                ink,
            );
            if resp.on_hover_text(tip).clicked() {
                cx.actions
                    .push(UiAction::CopyText(cli_command(INSTALL_CMD)));
                cx.mem.install_copied = true;
                // The user is about to run it: look again shortly (focus coming back to the
                // window looks again too).
                recheck_hooks(cx.ui.ctx(), RECHECK_AFTER_COPY);
            }
        }
    }
}

/// Static outlines of the panels the empty layout shows in `rect` (no shimmer), so nothing
/// jumps when the card leaves. Their content lines stay clear of `card`.
fn skeleton(painter: &Painter, rect: Rect, card: Rect, opacity: f32) {
    let fill = theme::with_opacity(theme::SURFACE_2, 0.45 * opacity.max(0.6));
    let bar = theme::with_opacity(theme::SURFACE_3, 0.45 * opacity.max(0.6));
    let line_ink = theme::with_opacity(theme::BORDER, opacity.max(0.6));
    // As the app lays out an empty model.
    let lay = layout::compute(
        &LayoutInput {
            width: rect.width(),
            height: rect.height(),
            scene_active: false,
            scene_available: true,
            code_active: false,
            terminal_active: false,
            research_active: false,
            hud_mode: false,
        },
        None,
    );
    let to_rect = |r: layout::Rect| {
        Rect::from_min_size(rect.min + vec2(r.x, r.y), vec2(r.w, r.h)).intersect(rect)
    };
    let clear = card.expand(theme::GAP * 2.0);
    let stub = |r: Rect| {
        if !r.intersects(clear) {
            painter.rect_filled(r, CornerRadius::same(3), bar);
        }
    };
    for p in lay.slots.iter().map(|s| to_rect(s.rect)) {
        if p.width() < 24.0 || p.height() < 24.0 {
            continue;
        }
        painter.rect_filled(p, CornerRadius::same(theme::ROUNDING), fill);
        // A title bar, then a few content lines.
        let title_h = theme::TITLE_H.min(p.height());
        stub(Rect::from_min_size(
            pos2(p.min.x + 14.0, p.min.y + title_h / 2.0 - 4.0),
            vec2(((p.width() - 28.0) * 0.28).clamp(0.0, 90.0), 8.0),
        ));
        if p.height() > title_h + 1.0 {
            painter.hline(
                p.x_range().shrink(1.0),
                p.min.y + title_h,
                Stroke::new(1.0, line_ink),
            );
        }
        let mut y = p.min.y + title_h + 14.0;
        for frac in [0.7, 0.55, 0.62] {
            if y + 6.0 > p.max.y - 10.0 {
                break;
            }
            let w = ((p.width() - 28.0) * frac).max(0.0);
            stub(Rect::from_min_size(pos2(p.min.x + 14.0, y), vec2(w, 6.0)));
            y += 16.0;
        }
    }
    if let Some(t) = lay.timeline.map(to_rect)
        && t.height() >= 8.0
    {
        painter.rect_filled(t, CornerRadius::same(theme::ROUNDING), fill);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The copied commands work when the installer left `glassbox` off `PATH`.
    #[test]
    fn copied_commands_use_the_full_path_off_path() {
        let exe = format!("glassbox{}", std::env::consts::EXE_SUFFIX);
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("my bin");
        let elsewhere = root.path().join("elsewhere");
        let on = root.path().join("on-path");
        for d in [&bin, &elsewhere, &on] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(bin.join(&exe), b"").unwrap();
        std::fs::write(on.join(&exe), b"").unwrap();
        let cli = bin.join(&exe).display().to_string();
        let off = std::env::join_paths([&elsewhere]).unwrap();
        let quoted = if cfg!(windows) {
            format!("& \"{cli}\" demo")
        } else {
            format!("'{cli}' demo")
        };
        assert_eq!(cli_command_for(DEMO_CMD, Some(&bin), Some(&off)), quoted);
        assert_eq!(cli_command_for(DEMO_CMD, Some(&bin), None), quoted);
        // Without spaces the path needs no quotes in any shell.
        let plain = root.path().join("bin");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join(&exe), b"").unwrap();
        assert_eq!(
            cli_command_for(INSTALL_CMD, Some(&plain), Some(&off)),
            format!("{} install", plain.join(&exe).display())
        );
        // On PATH, or no CLI next to the app (a development run): the bare command.
        let with = std::env::join_paths([&elsewhere, &on]).unwrap();
        assert_eq!(cli_command_for(DEMO_CMD, Some(&bin), Some(&with)), DEMO_CMD);
        assert_eq!(
            cli_command_for(DEMO_CMD, Some(&elsewhere), Some(&off)),
            DEMO_CMD
        );
        assert_eq!(cli_command_for(DEMO_CMD, None, Some(&off)), DEMO_CMD);
    }

    fn inputs() -> OnboardingInputs {
        OnboardingInputs {
            ipc_ok: true,
            ..OnboardingInputs::default()
        }
    }

    #[test]
    fn hooks_file_read_is_bounded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings = r#"{"hooks": {"Stop": [{"hooks": [{"command": "glassbox-hook"}]}]}}"#;
        let small = dir.path().join("settings.json");
        std::fs::write(&small, settings).expect("write");
        assert_eq!(hooks_in_file(Some(&small)), HookCheck::Installed);
        // Padded past the cap: not read at all.
        let big = dir.path().join("big.json");
        let padding = " ".repeat(usize::try_from(MAX_CLAUDE_SETTINGS_BYTES).unwrap_or(0));
        std::fs::write(&big, format!("{settings}{padding}")).expect("write");
        assert_eq!(hooks_in_file(Some(&big)), HookCheck::Unknown);
        // Not a regular file.
        assert_eq!(hooks_in_file(Some(dir.path())), HookCheck::Unknown);
        assert_eq!(hooks_in_file(None), HookCheck::Unknown);
    }

    #[test]
    fn detects_the_hook_in_settings() {
        let present = r#"{"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [
            {"type": "command", "command": "C:\\Users\\a b\\bin\\glassbox-hook.exe", "args": []}
        ]}]}}"#;
        assert_eq!(hooks_in_settings(present), HookCheck::Installed);
        let bom = format!("\u{feff}{present}");
        assert_eq!(hooks_in_settings(&bom), HookCheck::Installed);

        let absent = r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "notify"}]}]},
                         "env": {"command": "glassbox-hook"}}"#;
        assert_eq!(
            hooks_in_settings(absent),
            HookCheck::NotFound,
            "only hook commands count"
        );
        assert_eq!(hooks_in_settings("{}"), HookCheck::NotFound);
        assert_eq!(
            hooks_in_settings(r#"{"hooks": {"x": [{"note": "glassbox-hook"}]}}"#),
            HookCheck::NotFound,
            "a non-command mention"
        );

        assert_eq!(hooks_in_settings("{\"hooks\": "), HookCheck::Unknown);
        assert_eq!(hooks_in_settings("not json"), HookCheck::Unknown);
        assert_eq!(hooks_in_settings(""), HookCheck::Unknown);
    }

    #[test]
    fn the_plugin_brings_the_hooks_and_the_command() {
        let plugin = r#"{"enabledPlugins": {"glassbox@glassbox-market": true, "other@m": true}}"#;
        assert!(plugin_in_settings(plugin));
        assert!(!plugin_in_settings(
            r#"{"enabledPlugins": {"glassbox@glassbox-market": false}}"#
        ));
        assert!(!plugin_in_settings(
            r#"{"enabledPlugins": {"glassbox": true}}"#
        ));
        assert!(!plugin_in_settings(
            r#"{"enabledPlugins": {"glassboxer@m": true}}"#
        ));
        assert!(!plugin_in_settings("not json"));
        // With the plugin on, nothing tells the user to run glassbox install.
        assert_eq!(
            setup_of(Some(plugin), SkillCheck::Missing),
            (HookCheck::Installed, SkillCheck::Plugin)
        );
        assert_eq!(
            setup_of(Some(plugin), SkillCheck::Installed),
            (HookCheck::Installed, SkillCheck::Installed)
        );
        assert_eq!(
            setup_of(Some("{}"), SkillCheck::Missing),
            (HookCheck::NotFound, SkillCheck::Missing)
        );
        assert_eq!(
            setup_of(None, SkillCheck::Unknown),
            (HookCheck::Unknown, SkillCheck::Unknown)
        );
        let items = checklist(
            &inputs(),
            (Some(HookCheck::Installed), Some(SkillCheck::Plugin)),
            None,
        );
        assert!(
            items[1..=2]
                .iter()
                .all(|i| i.fix == Fix::None && i.status == Status::Done)
        );
        assert_eq!(items[2].status, Status::Done);
        assert!(items[2].caption.contains("/glassbox:glassbox on"));
        assert_eq!(crate::chats_ui::skill_line(Some(SkillCheck::Plugin)), None);
        assert_eq!(
            crate::chats_ui::command_for(Some(SkillCheck::Plugin)),
            "/glassbox:glassbox on"
        );
        assert_eq!(
            crate::chats_ui::command_for(Some(SkillCheck::Installed)),
            "/glassbox on"
        );
    }

    #[test]
    fn missing_settings_file_is_unknown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        assert_eq!(hooks_in_file(Some(&path)), HookCheck::Unknown);
        assert_eq!(hooks_in_file(None), HookCheck::Unknown);
        let text = r#"{"hooks": {"Stop": [{"hooks": [{"command": "/x/glassbox-hook"}]}]}}"#;
        std::fs::write(&path, text).expect("write");
        assert_eq!(hooks_in_file(Some(&path)), HookCheck::Installed);
        // Reading never writes.
        assert_eq!(std::fs::read_to_string(&path).expect("read"), text);
    }

    #[test]
    fn hooks_check_answers_at_once_in_tests() {
        // No thread to wait for (and so no frames to poll with); tests never read the real file.
        let ctx = egui::Context::default();
        assert_eq!(hook_check(&ctx), Some(HookCheck::Unknown));
        recheck_hooks(&ctx, RECHECK_AFTER_COPY);
        assert_eq!(hook_check(&ctx), Some(HookCheck::Unknown));
        assert!(
            !probe().running,
            "one read at a time, and none left running"
        );
    }

    #[test]
    fn skill_check_reads_the_file_like_doctor() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("skills").join("glassbox").join("SKILL.md");
        assert_eq!(skill_in_file(None), SkillCheck::Unknown);
        assert_eq!(skill_in_file(Some(&path)), SkillCheck::Missing);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, glassbox_cli::skill::skill_text()).expect("write");
        assert_eq!(skill_in_file(Some(&path)), SkillCheck::Installed);
        std::fs::write(&path, "---\nname: glassbox\n---\nmine\n").expect("write");
        assert_eq!(skill_in_file(Some(&path)), SkillCheck::Foreign);
        // The marker is the CLI's.
        assert_eq!(SKILL_MARKER, glassbox_cli::skill::SKILL_MARKER);
        // A folder where the file should be is not a skill.
        std::fs::remove_file(&path).expect("rm");
        std::fs::create_dir(&path).expect("mkdir");
        assert_eq!(skill_in_file(Some(&path)), SkillCheck::Unknown);
    }

    #[test]
    fn checklist_follows_the_inputs() {
        let statuses = |items: &[Item; ROWS]| items.clone().map(|i| i.status);
        let fixes = |items: &[Item; ROWS]| items.clone().map(|i| i.fix);

        let first_run = checklist(
            &inputs(),
            (Some(HookCheck::NotFound), Some(SkillCheck::Missing)),
            None,
        );
        assert_eq!(
            statuses(&first_run),
            [
                Status::Done,
                Status::Pending,
                Status::Pending,
                Status::Pending,
                Status::Pending
            ]
        );
        assert_eq!(
            fixes(&first_run),
            [
                Fix::None,
                Fix::CopyInstall,
                Fix::None,
                Fix::None,
                Fix::SetUpUsage
            ]
        );
        assert_eq!(first_run[0].label, LISTENING);
        assert_eq!(first_run[2].label, SKILL);
        assert_eq!(
            first_run.clone().map(|i| i.short),
            [
                "Listening",
                "Hooks",
                "/glassbox",
                "MCP (optional)",
                "Usage (optional)"
            ]
        );
        assert!(first_run[2].caption.contains("glassbox\u{a0}install"));

        let broken = OnboardingInputs {
            ipc_ok: false,
            ..inputs()
        };
        let items = checklist(&broken, (None, None), None);
        assert_eq!(items[0].status, Status::Failed);
        assert_eq!(items[0].fix, Fix::OpenDiagnostics);
        assert_eq!(items[0].caption, "Could not open the event pipe");
        assert_eq!(items[1].fix, Fix::None, "no install hint while checking");
        assert!(items[1].caption.starts_with("Checking"));
        let bind_error = OnboardingInputs {
            ipc_error: Some("pipe \\\\.\\pipe\\glassbox\n  is in use".to_owned()),
            ..broken
        };
        let items = checklist(&bind_error, (None, None), None);
        assert_eq!(
            items[0].caption, "pipe \\\\.\\pipe\\glassbox is in use",
            "the bind error, on one line"
        );

        let installed = checklist(
            &inputs(),
            (Some(HookCheck::Installed), Some(SkillCheck::Installed)),
            None,
        );
        assert_eq!(installed[1].status, Status::Done);
        assert_eq!(installed[2].status, Status::Done);
        let foreign = checklist(&inputs(), (None, Some(SkillCheck::Foreign)), None);
        assert_eq!(foreign[2].status, Status::Pending);
        assert_eq!(foreign[2].brief, "in the way");
        let unknown = checklist(&inputs(), (Some(HookCheck::Unknown), None), None);
        assert_eq!(unknown[1].fix, Fix::CopyInstall);

        let connected = OnboardingInputs {
            events_seen: true,
            mcp_seen: true,
            usage_seen: true,
            ..inputs()
        };
        let items = checklist(
            &connected,
            (Some(HookCheck::NotFound), Some(SkillCheck::Installed)),
            Some(Duration::from_millis(2400)),
        );
        assert_eq!(statuses(&items), [Status::Done; ROWS]);
        assert_eq!(items[1].caption, "Connected \u{b7} first event 2s ago");
        assert_eq!(fixes(&items), [Fix::None; ROWS]);

        let receiver = OnboardingInputs {
            otel_enabled: true,
            ..inputs()
        };
        let items = checklist(&receiver, (None, None), None);
        assert!(items[4].caption.starts_with("Receiver on"));
        assert_eq!(items[4].brief, "receiver on");
        assert_eq!(items[4].fix, Fix::SetUpUsage);

        assert_eq!(ago(Duration::from_millis(300)), "just now");
        assert_eq!(ago(Duration::from_secs(150)), "2m ago");
    }

    #[test]
    fn nothing_moves_when_nothing_changes() {
        let now = Instant::now();
        let mut mem = Memory::default();
        let s = [
            Status::Done,
            Status::Pending,
            Status::Pending,
            Status::Pending,
            Status::Pending,
        ];
        // Rows already done on the first frame are drawn settled.
        let (p, moving) = mem.tick(s, now, false);
        assert!(!moving);
        assert!((p[0] - 1.0).abs() < f32::EPSILON && p[1] == 0.0);
        let (_, moving) = mem.tick(s, now + Duration::from_secs(5), false);
        assert!(!moving, "no clock wants when nothing changes");
        assert_eq!(mem.visibility(false, 1, now, motion::SLOW), Some(1.0));
        assert_eq!(mem.visibility(false, 2, now, motion::SLOW), Some(1.0));
        assert!(mem.fade_at.is_none(), "not fading");

        // A row that ticks strokes its check in, then settles.
        let t0 = now + Duration::from_secs(6);
        let ticked = [
            Status::Done,
            Status::Done,
            Status::Pending,
            Status::Pending,
            Status::Pending,
        ];
        let (p, moving) = mem.tick(ticked, t0, false);
        assert!(moving && p[1] < 0.01);
        let (p, moving) = mem.tick(ticked, t0 + TICK / 2, false);
        assert!(moving && p[1] > 0.5 && p[1] < 1.0);
        let (p, moving) = mem.tick(ticked, t0 + TICK, false);
        assert!(!moving && (p[1] - 1.0).abs() < f32::EPSILON);
        let (_, moving) = mem.tick(ticked, t0 + TICK * 3, false);
        assert!(!moving);

        // With Reduce Motion the check appears at once.
        let mut mem = Memory::default();
        mem.tick(s, now, true);
        let (p, moving) = mem.tick(ticked, now, true);
        assert!(!moving && (p[1] - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn card_fades_out_once_an_event_arrives() {
        let now = Instant::now();
        let fade = motion::SLOW;
        let mut mem = Memory::default();
        assert_eq!(mem.visibility(false, 10, now, fade), Some(1.0));
        // Drawn last pass: fades out over SLOW, then stays gone. The fade starts (and so asks
        // for frames) on the very pass the event arrives, while the card is still opaque.
        assert_eq!(mem.visibility(true, 11, now, fade), Some(1.0));
        assert_eq!(mem.fade_at, Some(now));
        let mid = mem
            .visibility(true, 12, now + fade / 2, fade)
            .expect("fading");
        assert!(mid > 0.0 && mid < 1.0);
        assert_eq!(mem.visibility(true, 13, now + fade, fade), None);
        assert_eq!(mem.visibility(true, 14, now + fade * 4, fade), None);

        // Not on screen when the event arrived (e.g. after a clear): no fade at all.
        let mut mem = Memory::default();
        assert_eq!(mem.visibility(true, 3, now, fade), None);

        // Dismissed: gone for the rest of the run.
        let mut mem = Memory {
            dismissed: true,
            ..Memory::default()
        };
        assert_eq!(mem.visibility(false, 1, now, fade), None);
    }
}
