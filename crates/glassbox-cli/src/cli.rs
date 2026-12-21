//! Command-line definitions (clap) and dispatch.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};

use crate::bins::BinDir;
use crate::demo::{self, DemoOptions, Scenario};
use crate::doctor;
use crate::install::{self, InstallOptions, Targets, UninstallOptions};
use crate::launch;
use crate::servers::{self, Selection};
use crate::transcript::{self, ReplayOptions};

/// GlassBox: watch Claude work, live.
#[derive(Parser, Debug)]
#[command(name = "glassbox", version, about, long_about = None)]
pub struct Cli {
    /// Directory holding the GlassBox binaries (default: the directory of this executable).
    #[arg(long, global = true, value_name = "DIR")]
    pub bin_dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

/// Subcommands.
#[derive(Subcommand, Debug)]
pub enum Command {
    /// Connect GlassBox to Claude Desktop and/or Claude Code (default: both).
    Install(InstallArgs),
    /// Remove everything `install` and `wrap` added.
    Uninstall(UninstallArgs),
    /// Route Claude Desktop MCP servers through glassbox-proxy so their traffic is visible.
    Wrap(WrapArgs),
    /// Undo `wrap`.
    Unwrap(WrapArgs),
    /// Show Claude Desktop MCP servers and whether they are wrapped.
    List(ListArgs),
    /// Check the installation and explain how to fix problems.
    Doctor(DoctorArgs),
    /// Play a scripted session in the app (Claude Code + 3D city).
    Demo(DemoArgs),
    /// Play a recorded Claude Code session transcript in the app, as the hooks would have sent it.
    Replay(ReplayArgs),
    /// Start the GlassBox app in the background.
    Launch(LaunchArgs),
    /// Show a Claude Code chat in GlassBox, or stop showing it (like typing /glassbox on|off in
    /// the chat).
    Chat(ChatArgs),
    /// Say how updating works; with --check, ask GitHub for the latest release (GlassBox never
    /// checks by itself).
    Update(UpdateArgs),
}

/// `glassbox update`.
#[derive(Args, Debug)]
pub struct UpdateArgs {
    /// Ask GitHub's releases API whether a newer release exists (a network request, made only
    /// now). Nothing is downloaded or installed.
    #[arg(long)]
    pub check: bool,
}

/// `glassbox install`.
#[derive(Args, Debug)]
pub struct InstallArgs {
    /// Claude Desktop only.
    #[arg(long)]
    pub desktop: bool,
    /// Claude Code only.
    #[arg(long)]
    pub code: bool,
    /// Codex (CLI and app): its hooks and the `$glassbox` skill. Without any of these flags
    /// Codex is updated only when GlassBox's Codex hooks are already there (an upgrade); when
    /// Codex is found without them, install says how to add them.
    #[arg(long)]
    pub codex: bool,
    /// Print the changes as a unified diff without writing anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Do not add Claude Code hooks (MCP tools only). Remembered: a later install without
    /// `--hooks` keeps them off.
    #[arg(long)]
    pub no_hooks: bool,
    /// Add the Claude Code hooks even though an earlier install was run with `--no-hooks`.
    #[arg(long, conflicts_with = "no_hooks")]
    pub hooks: bool,
    /// Also add the Claude Code `MessageDisplay` hook, which streams assistant text into the app
    /// as it is written. Claude Code waits for this hook on every batch of displayed lines, so it
    /// is off by default (text then appears at the end of each turn). Kept on by later installs
    /// until `--no-stream-text`.
    #[arg(long, conflicts_with = "no_hooks")]
    pub stream_text: bool,
    /// Remove the `MessageDisplay` hook an earlier `--stream-text` added.
    #[arg(long, conflicts_with = "stream_text")]
    pub no_stream_text: bool,
    /// Connect DeepSeek Harness (dsh, experimental) through its Claude Code hook bridge: writes
    /// a hooks file and profile patch under $DSH_HOME and prints the dsh commands to run.
    #[arg(long)]
    pub dsh: bool,
    /// Connect Codewhale (formerly DeepSeek-TUI): adds hooks to ~/.codewhale/config.toml.
    #[arg(long)]
    pub codewhale: bool,
    /// Set by the installers when they replaced the binaries of an earlier install. Claude
    /// Desktop keeps running the glassbox-mcp it started until it restarts, so install then says
    /// to restart it even when its config is unchanged.
    #[arg(long, hide = true)]
    pub binaries_replaced: bool,
}

/// `glassbox uninstall`.
#[derive(Args, Debug)]
pub struct UninstallArgs {
    /// Claude Desktop only.
    #[arg(long)]
    pub desktop: bool,
    /// Claude Code only.
    #[arg(long)]
    pub code: bool,
    /// Codex only.
    #[arg(long)]
    pub codex: bool,
    /// Print the changes without writing anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Disconnect DeepSeek Harness (the files `install --dsh` wrote).
    #[arg(long)]
    pub dsh: bool,
    /// Disconnect Codewhale (GlassBox's hooks in ~/.codewhale/config.toml).
    #[arg(long)]
    pub codewhale: bool,
}

/// `glassbox wrap` / `glassbox unwrap`.
#[derive(Args, Debug)]
pub struct WrapArgs {
    /// Server names as they appear under `mcpServers`.
    #[arg(required_unless_present = "all", conflicts_with = "all")]
    pub names: Vec<String>,
    /// Every server.
    #[arg(long)]
    pub all: bool,
    /// A specific claude_desktop_config.json (default: every Claude Desktop config found).
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Print the changes without writing anything.
    #[arg(long)]
    pub dry_run: bool,
}

/// `glassbox list`.
#[derive(Args, Debug)]
pub struct ListArgs {
    /// A specific claude_desktop_config.json.
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
}

/// `glassbox doctor`.
#[derive(Args, Debug)]
pub struct DoctorArgs {
    /// Do not run `claude mcp get glassbox` (it starts the MCP server to check it).
    #[arg(long)]
    pub skip_claude: bool,
}

/// `glassbox demo`.
#[derive(Args, Debug)]
pub struct DemoArgs {
    /// Which part to play.
    #[arg(long, value_enum, default_value_t = Scenario::All)]
    pub scenario: Scenario,
    /// Playback speed multiplier (2 = twice as fast).
    #[arg(long, default_value_t = 1.0)]
    pub speed: f64,
    /// Do not start the app if it is not running (fail instead).
    #[arg(long)]
    pub no_launch: bool,
    /// Also write the landing page to the preview sandbox and open the live preview.
    #[arg(long)]
    pub preview: bool,
    /// Print the envelopes as NDJSON to stdout instead of sending them (no delays, no app).
    #[arg(long)]
    pub print: bool,
}

/// `glassbox replay`.
#[derive(Args, Debug)]
pub struct ReplayArgs {
    /// The transcript: `~/.claude/projects/<project>/<session>.jsonl`.
    #[arg(value_name = "PATH")]
    pub path: PathBuf,
    /// Playback speed multiplier (2 = twice as fast), from 0.1 to 50; values outside are clamped.
    #[arg(long, default_value_t = 1.0)]
    pub speed: f64,
    /// Longest pause between two events, in seconds, before --speed (0 = no pauses).
    #[arg(long, default_value_t = 2.0, value_name = "SECS")]
    pub max_gap: f64,
    /// Print how many events the transcript makes, by kind, instead of sending them.
    #[arg(long)]
    pub dry_run: bool,
    /// Do not start the app if it is not running (fail instead).
    #[arg(long)]
    pub no_launch: bool,
}

/// `glassbox launch`.
#[derive(Args, Debug)]
pub struct LaunchArgs {
    /// Start in HUD mode (a small translucent overlay).
    #[arg(long)]
    pub hud: bool,
}

/// `on` / `off`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum OnOff {
    /// Show the chat.
    On,
    /// Stop showing the chat.
    Off,
}

/// `glassbox chat`.
#[derive(Args, Debug)]
pub struct ChatArgs {
    /// `on` shows the chat, `off` stops showing it.
    #[arg(value_enum)]
    pub state: OnOff,
    /// The chat's Claude Code session id (default: for `on`, the most recently active Claude Code
    /// chat; for `off`, the most recently active chat GlassBox shows).
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
    /// Do not start the app if it is not running (fail instead).
    #[arg(long)]
    pub no_launch: bool,
}

/// Runs the parsed command; returns the process exit code.
pub fn run(cli: Cli) -> Result<i32> {
    let bin_dir = cli.bin_dir;
    match cli.command {
        Command::Install(a) if a.dsh || a.codewhale => {
            // DeepSeek's agents are their own targets: Claude's and Codex's only when named too.
            crate::deepseek::install(bin_dir.as_deref(), a.dsh, a.codewhale, a.dry_run)?;
            if a.desktop || a.code || a.codex {
                println!();
                install::install(&InstallOptions {
                    targets: Targets::from_flags(a.desktop, a.code, a.codex, false),
                    bin_dir,
                    dry_run: a.dry_run,
                    no_hooks: flag(a.no_hooks, a.hooks),
                    stream_text: flag(a.stream_text, a.no_stream_text),
                    codex_hint: false,
                    binaries_replaced: a.binaries_replaced,
                })?;
            }
            Ok(0)
        }
        Command::Uninstall(a) if a.dsh || a.codewhale => {
            crate::deepseek::uninstall(a.dsh, a.codewhale, a.dry_run)?;
            if a.desktop || a.code || a.codex {
                println!();
                install::uninstall(&UninstallOptions {
                    targets: Targets::from_flags(a.desktop, a.code, a.codex, false),
                    dry_run: a.dry_run,
                })?;
            }
            Ok(0)
        }
        Command::Install(a) => {
            // Codex only when asked, or when GlassBox's Codex hooks are already there (an
            // upgrade): never just because Codex is installed.
            let configured = install::codex_configured();
            let targets = Targets::from_flags(a.desktop, a.code, a.codex, configured);
            install::install(&InstallOptions {
                targets,
                bin_dir,
                dry_run: a.dry_run,
                no_hooks: flag(a.no_hooks, a.hooks),
                stream_text: flag(a.stream_text, a.no_stream_text),
                codex_hint: !targets.codex && !(a.desktop || a.code) && install::codex_found(),
                binaries_replaced: a.binaries_replaced,
            })?;
            Ok(0)
        }
        Command::Uninstall(a) => {
            let full = !(a.desktop || a.code || a.codex);
            // A full uninstall also disconnects DeepSeek Harness and Codewhale when GlassBox
            // connected them (only GlassBox's own files and entries), so nothing is left calling
            // a `glassbox-hook` the uninstall scripts then delete.
            let agents = if full {
                crate::deepseek::uninstall_connected(a.dry_run)
            } else {
                Ok(())
            };
            install::uninstall(&UninstallOptions {
                targets: Targets::from_flags(a.desktop, a.code, a.codex, true),
                dry_run: a.dry_run,
            })?;
            // A full uninstall also takes back what the app registered for its notifications.
            if full {
                install::remove_notifications(a.dry_run);
            }
            agents?;
            Ok(0)
        }
        Command::Wrap(a) => {
            servers::wrap(&selection(&a), a.config, bin_dir, a.dry_run)?;
            Ok(0)
        }
        Command::Unwrap(a) => {
            servers::unwrap(&selection(&a), a.config, a.dry_run)?;
            Ok(0)
        }
        Command::List(a) => {
            servers::list(a.config)?;
            Ok(0)
        }
        Command::Doctor(a) => doctor::doctor(bin_dir, a.skip_claude),
        Command::Demo(a) => {
            run_demo(&a, bin_dir)?;
            Ok(0)
        }
        Command::Replay(a) => {
            run_replay(&a, bin_dir)?;
            Ok(0)
        }
        Command::Launch(a) => {
            run_launch(a.hud, bin_dir)?;
            Ok(0)
        }
        Command::Chat(a) => {
            run_chat(&a, bin_dir)?;
            Ok(0)
        }
        Command::Update(a) => crate::update::update(a.check),
    }
}

/// A `--x` / `--no-x` pair: `Some(true)` for `--x`, `Some(false)` for `--no-x`, `None` (keep the
/// earlier choice) for neither.
fn flag(on: bool, off: bool) -> Option<bool> {
    match (on, off) {
        (true, _) => Some(true),
        (_, true) => Some(false),
        _ => None,
    }
}

/// Longest accepted `--session`, in bytes.
const MAX_SESSION_ARG_BYTES: usize = 256;

/// The control message `glassbox chat` sends.
fn chat_control(a: &ChatArgs) -> Result<glassbox_core::protocol::ControlPayload> {
    let session = match a.session.as_deref().map(str::trim) {
        None => None,
        Some(s)
            if s.is_empty()
                || s.len() > MAX_SESSION_ARG_BYTES
                || s.contains(char::is_whitespace) =>
        {
            bail!(
                "--session must be a Claude Code session id (no spaces, at most {MAX_SESSION_ARG_BYTES} characters)"
            )
        }
        Some(s) => Some(s.to_string()),
    };
    Ok(glassbox_core::protocol::ControlPayload::Watch {
        session,
        on: a.state == OnOff::On,
    })
}

/// What `glassbox chat` does, given whether the app runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChatPlan {
    /// `off` without `--session` with the app closed: nothing is shown, and no chat to name.
    NothingToStop,
    /// `off --session <id>` with the app closed: take the chat off the watch list the app
    /// saved, so it does not come back when the app next starts (as `/glassbox off` does).
    ForgetSaved,
    /// `on` without `--session` with the app closed: start it, but send nothing. A freshly
    /// started app has seen no chat yet, so it could only guess (an older chat from its saved
    /// list, or none).
    StartOnly,
    /// Make sure the app runs and send the request.
    Send,
}

fn chat_plan(a: &ChatArgs, running: bool) -> ChatPlan {
    match (a.state, a.session.is_some(), running) {
        (_, _, true) => ChatPlan::Send,
        (OnOff::Off, true, false) => ChatPlan::ForgetSaved,
        (OnOff::Off, false, false) => ChatPlan::NothingToStop,
        (OnOff::On, false, false) => ChatPlan::StartOnly,
        (OnOff::On, true, false) => ChatPlan::Send,
    }
}

/// What `glassbox chat on` without `--session` says when it had to start the app.
const CHAT_TARGET_UNKNOWN: &str = "GlassBox was not running, so it has not seen any Claude Code \
     chat yet and cannot tell which one you mean. Type /glassbox on in the chat, or run \
     glassbox chat on --session <id>.";

fn run_chat(a: &ChatArgs, bin_dir: Option<PathBuf>) -> Result<()> {
    let cmd = chat_control(a)?;
    let which = match (&a.session, a.state) {
        (Some(s), _) => format!("chat {}", s.trim()),
        (None, OnOff::On) => "the most recently active Claude Code chat".to_string(),
        (None, OnOff::Off) => "the most recently active chat it was showing".to_string(),
    };
    match chat_plan(a, glassbox_core::ipc::is_app_running()) {
        ChatPlan::NothingToStop => {
            println!("GlassBox is not running; nothing to stop showing.");
            return Ok(());
        }
        ChatPlan::ForgetSaved => {
            let session = a.session.as_deref().map(str::trim).unwrap_or_default();
            let file = glassbox_core::paths::watch_list_file();
            glassbox_core::watch::WatchList::unwatch_in_file(
                &file,
                session,
                glassbox_core::now_ms(),
            )
            .with_context(|| format!("could not update {}", file.display()))?;
            println!("GlassBox is not running; {which} stays off when it next starts.");
            return Ok(());
        }
        ChatPlan::StartOnly => {
            ensure_app(a.no_launch, bin_dir)?;
            println!("{CHAT_TARGET_UNKNOWN}");
            return Ok(());
        }
        ChatPlan::Send => ensure_app(a.no_launch, bin_dir)?,
    }
    let env = glassbox_core::protocol::Envelope::control(&cmd);
    glassbox_core::ipc::send_blocking(&[env], Duration::from_secs(2))
        .context("the app is running but did not accept the request")?;
    match a.state {
        OnOff::On => println!("GlassBox is now showing {which}."),
        OnOff::Off => println!("GlassBox stopped showing {which}."),
    }
    // An app older than this CLI ignores the request without a word (see ControlPayload).
    println!("If nothing changes, update the GlassBox app.");
    Ok(())
}

fn selection(a: &WrapArgs) -> Selection {
    if a.all {
        Selection::All
    } else {
        Selection::Names(a.names.clone())
    }
}

fn run_demo(a: &DemoArgs, bin_dir: Option<PathBuf>) -> Result<()> {
    if !a.speed.is_finite() || a.speed <= 0.0 {
        bail!("--speed must be a positive number");
    }
    let mut opts = DemoOptions::new(a.scenario);
    if a.preview {
        opts.preview_root = Some(glassbox_core::paths::preview_sandbox_for(
            demo::DEMO_PREVIEW_PROJECT,
        ));
    }
    let steps = demo::build_timeline(&opts);
    if a.print {
        let stdout = std::io::stdout();
        let mut lock = stdout.lock();
        demo::play_to(&mut lock, &steps, a.speed, false)?;
        return Ok(());
    }
    ensure_app(a.no_launch, bin_dir)?;
    let speed = a.speed.clamp(demo::SPEED_RANGE.0, demo::SPEED_RANGE.1);
    let total: Duration = steps
        .iter()
        .map(|s| demo::scaled_delay(s.delay_ms, speed))
        .sum();
    println!(
        "Playing the {:?} demo ({} events, about {} s)...",
        a.scenario,
        steps.len(),
        total.as_secs().max(1)
    );
    let sent = demo::play(&steps, speed)?;
    println!("Done: sent {sent} events.");
    if let Some(root) = &opts.preview_root {
        println!("Preview files written to {}", root.display());
    }
    Ok(())
}

/// Starts the app unless it is running (or fails when `no_launch` is set).
fn ensure_app(no_launch: bool, bin_dir: Option<PathBuf>) -> Result<()> {
    if glassbox_core::ipc::is_app_running() {
        return Ok(());
    }
    if no_launch {
        bail!(
            "the GlassBox app is not running (endpoint {}). Start it with `glassbox launch` or drop --no-launch.",
            glassbox_core::paths::ipc_endpoint()
        );
    }
    let bins = BinDir::resolve(bin_dir.as_deref())?;
    println!("Starting the GlassBox app...");
    launch::launch_app(&bins, false)?;
    if !launch::wait_for_app(launch::APP_START_TIMEOUT) {
        bail!(
            "the GlassBox app did not start within {} s; run `glassbox doctor`",
            launch::APP_START_TIMEOUT.as_secs()
        );
    }
    Ok(())
}

/// Longest accepted `--max-gap`, in seconds.
const MAX_GAP_LIMIT_SECS: f64 = 3600.0;

fn run_replay(a: &ReplayArgs, bin_dir: Option<PathBuf>) -> Result<()> {
    if !a.speed.is_finite() || a.speed <= 0.0 {
        bail!("--speed must be a positive number");
    }
    if !a.max_gap.is_finite() || !(0.0..=MAX_GAP_LIMIT_SECS).contains(&a.max_gap) {
        bail!("--max-gap must be between 0 and {MAX_GAP_LIMIT_SECS} seconds");
    }
    let speed = a.speed.clamp(demo::SPEED_RANGE.0, demo::SPEED_RANGE.1);
    #[allow(clippy::float_cmp)]
    if speed != a.speed {
        println!(
            "note: --speed {} is outside {}..={}; using {speed}.",
            a.speed,
            demo::SPEED_RANGE.0,
            demo::SPEED_RANGE.1
        );
    }
    let mut opts = ReplayOptions::new(a.path.to_string_lossy());
    opts.max_gap = Duration::from_secs_f64(a.max_gap);
    // The transcript is converted while it is read (and, below, while it is sent): memory does
    // not grow with its length.
    let mut replay = transcript::open_file(&a.path, &opts)
        .with_context(|| format!("cannot read {}", a.path.display()))?;
    if a.dry_run {
        let mut counts = transcript::StepCounts::default();
        for step in replay.by_ref() {
            counts.add(&step);
        }
        print!("{}", replay_summary(&a.path, counts.steps, replay.stats()));
        if let Some(e) = &replay.stats().read_error {
            println!("warning: reading stopped early: {e}");
        }
        for (kind, n) in counts.kinds() {
            println!("  {kind:<20} {n:>7}");
        }
        println!(
            "Playing it would take about {} s at --speed {speed} (pauses capped at {} s).",
            demo::scaled_delay(counts.delay_ms, speed).as_secs(),
            a.max_gap
        );
        return Ok(());
    }
    let mut steps = replay.by_ref().map(demo::Step::from).peekable();
    if steps.peek().is_none() {
        drop(steps);
        print!("{}", replay_summary(&a.path, 0, replay.stats()));
        bail!("{} holds no Claude Code events to replay", a.path.display());
    }
    ensure_app(a.no_launch, bin_dir)?;
    println!(
        "Replaying {} (pauses capped at {} s, --speed {speed})...",
        a.path.display(),
        a.max_gap
    );
    let report = demo::play_stream(&mut steps, speed)?;
    drop(steps);
    print!("{}", replay_summary(&a.path, report.sent, replay.stats()));
    if let Some(e) = &replay.stats().read_error {
        println!("warning: reading stopped early: {e}");
    }
    println!("Done: sent {} events.", report.sent);
    if report.paced || report.burst {
        println!(
            "note: events were sent faster than the app may take them (back to back, about {} \
             a second at most, or more than {} within {} s). If the GlassBox window was hidden \
             or busy, the app may have dropped some once its queue filled; a larger --max-gap \
             or a lower --speed sends them slower.",
            demo::MAX_EVENTS_PER_SEC,
            demo::APP_QUEUE_ENVELOPES,
            demo::BURST_WINDOW_MS / 1000
        );
    }
    Ok(())
}

/// One line saying what the conversion of `path` read and skipped and how many `steps` it made.
fn replay_summary(path: &std::path::Path, steps: usize, s: &transcript::ReplayStats) -> String {
    let mut skipped = Vec::new();
    for (n, what) in [
        (s.malformed, "malformed"),
        (s.oversized, "oversized (salvaged)"),
        (s.sidechain_skipped, "unattributed sidechain"),
        (s.unmatched_results, "results without their call"),
        (s.salvage_skipped, "salvaged calls not opened"),
    ] {
        if n > 0 {
            skipped.push(format!("{n} {what}"));
        }
    }
    let skipped = if skipped.is_empty() {
        String::new()
    } else {
        format!("; {}", skipped.join(", "))
    };
    let main = s.pending_at_end.saturating_sub(s.pending_in_subagents);
    let mut pending = match main {
        0 => String::new(),
        1 => "; 1 call without a result (the transcript ends mid-call: its turn stays open)"
            .to_string(),
        n => format!(
            "; {n} calls without a result (the transcript ends mid-call: their turn stays open)"
        ),
    };
    match s.pending_in_subagents {
        0 => {}
        1 => pending.push_str("; 1 subagent call without a result (its subagent stays open)"),
        n => pending.push_str(&format!(
            "; {n} subagent calls without a result (their subagents stay open)"
        )),
    }
    format!(
        "{}: {} events from {} lines ({} lines without events{skipped}){}{pending}\n",
        path.display(),
        steps,
        s.lines,
        s.ignored,
        if s.truncated_payloads > 0 {
            format!(", {} payloads summarised for size", s.truncated_payloads)
        } else {
            String::new()
        }
    )
}

fn run_launch(hud: bool, bin_dir: Option<PathBuf>) -> Result<()> {
    if glassbox_core::ipc::is_app_running() {
        let focus = glassbox_core::protocol::Envelope::control(
            &glassbox_core::protocol::ControlPayload::Focus,
        );
        glassbox_core::ipc::send_blocking(&[focus], Duration::from_millis(500))
            .context("the app is running but did not accept a focus request")?;
        println!("GlassBox is already running; brought it to the front.");
        return Ok(());
    }
    let bins = BinDir::resolve(bin_dir.as_deref())?;
    launch::launch_app(&bins, hud)?;
    if launch::wait_for_app(launch::APP_START_TIMEOUT) {
        println!("GlassBox started{}.", if hud { " in HUD mode" } else { "" });
    } else {
        println!(
            "GlassBox was started but is not accepting connections yet; check with `glassbox doctor`."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn wrap_requires_names_or_all() {
        assert!(Cli::try_parse_from(["glassbox", "wrap"]).is_err());
        assert!(Cli::try_parse_from(["glassbox", "wrap", "a", "--all"]).is_err());
        let c = Cli::try_parse_from(["glassbox", "wrap", "a", "b", "--dry-run"]).unwrap();
        let Command::Wrap(w) = c.command else {
            panic!("wrong command")
        };
        assert_eq!(w.names, ["a", "b"]);
        assert!(w.dry_run);
        assert!(Cli::try_parse_from(["glassbox", "unwrap", "--all"]).is_ok());
    }

    #[test]
    fn demo_defaults() {
        let c = Cli::try_parse_from(["glassbox", "demo"]).unwrap();
        let Command::Demo(d) = c.command else {
            panic!("wrong command")
        };
        assert_eq!(d.scenario, Scenario::All);
        assert!((d.speed - 1.0).abs() < f64::EPSILON);
        let c = Cli::try_parse_from(["glassbox", "demo", "--scenario", "city", "--speed", "2"])
            .unwrap();
        let Command::Demo(d) = c.command else {
            panic!("wrong command")
        };
        assert_eq!(d.scenario, Scenario::City);
    }

    #[test]
    fn replay_args() {
        let c = Cli::try_parse_from(["glassbox", "replay", "s.jsonl"]).unwrap();
        let Command::Replay(r) = c.command else {
            panic!("wrong command")
        };
        assert_eq!(r.path, PathBuf::from("s.jsonl"));
        assert!((r.speed - 1.0).abs() < f64::EPSILON);
        assert!((r.max_gap - 2.0).abs() < f64::EPSILON);
        assert!(!r.dry_run);
        let c = Cli::try_parse_from([
            "glassbox",
            "replay",
            "s.jsonl",
            "--speed",
            "4",
            "--max-gap",
            "0.5",
            "--dry-run",
        ])
        .unwrap();
        let Command::Replay(r) = c.command else {
            panic!("wrong command")
        };
        assert!((r.max_gap - 0.5).abs() < f64::EPSILON);
        assert!(r.dry_run);
        assert!(Cli::try_parse_from(["glassbox", "replay"]).is_err());
    }

    #[test]
    fn replay_dry_run_reads_without_an_app() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"user\",\"sessionId\":\"s\",\"message\":{\"content\":\"hi\"}}\nnot json\n",
        )
        .unwrap();
        let args = ReplayArgs {
            path: path.clone(),
            speed: 1.0,
            max_gap: 2.0,
            dry_run: true,
            no_launch: true,
        };
        run_replay(&args, None).unwrap();
        let conv = transcript::convert_file(&path, &ReplayOptions::new("x")).unwrap();
        let line = replay_summary(&path, conv.steps.len(), &conv.stats);
        assert!(line.contains("3 events from 2 lines"), "{line}");
        assert!(line.contains("1 malformed"), "{line}");
        assert!(!line.contains("without a result"), "{line}");
        // A transcript that ends mid-call says so.
        std::fs::write(
            &path,
            "{\"type\":\"user\",\"sessionId\":\"s\",\"message\":{\"content\":\"hi\"}}\n\
             {\"type\":\"assistant\",\"sessionId\":\"s\",\"message\":{\"id\":\"m\",\"content\":\
             [{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"Bash\",\"input\":{}}]}}\n",
        )
        .unwrap();
        let conv = transcript::convert_file(&path, &ReplayOptions::new("x")).unwrap();
        let line = replay_summary(&path, conv.steps.len(), &conv.stats);
        assert!(line.contains("1 call without a result"), "{line}");
        // A subagent's open call keeps its subagent open, not the main turn.
        std::fs::write(
            &path,
            "{\"type\":\"user\",\"sessionId\":\"s\",\"message\":{\"content\":\"hi\"}}\n\
             {\"type\":\"assistant\",\"sessionId\":\"s\",\"isSidechain\":true,\"agentId\":\"a\",\
             \"message\":{\"id\":\"m\",\"content\":\
             [{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"Bash\",\"input\":{}}]}}\n",
        )
        .unwrap();
        let conv = transcript::convert_file(&path, &ReplayOptions::new("x")).unwrap();
        let line = replay_summary(&path, conv.steps.len(), &conv.stats);
        assert!(line.contains("1 subagent call without a result"), "{line}");
        assert!(!line.contains("turn stays open"), "{line}");
        // A speed outside the range is clamped, not refused.
        let fast = ReplayArgs {
            speed: 500.0,
            ..ReplayArgs {
                path: path.clone(),
                speed: 1.0,
                max_gap: 2.0,
                dry_run: true,
                no_launch: true,
            }
        };
        run_replay(&fast, None).unwrap();
        let bad = ReplayArgs {
            max_gap: -1.0,
            ..args
        };
        assert!(run_replay(&bad, None).is_err());
        let missing = ReplayArgs {
            path: dir.path().join("missing.jsonl"),
            speed: 1.0,
            max_gap: 2.0,
            dry_run: true,
            no_launch: true,
        };
        assert!(run_replay(&missing, None).is_err());
    }

    #[test]
    fn stream_text_flag() {
        let c = Cli::try_parse_from(["glassbox", "install", "--stream-text"]).unwrap();
        let Command::Install(i) = c.command else {
            panic!("wrong command")
        };
        assert!(i.stream_text);
        assert!(
            Cli::try_parse_from(["glassbox", "install", "--stream-text", "--no-hooks"]).is_err()
        );
    }

    #[test]
    fn deepseek_flags() {
        let c = Cli::try_parse_from(["glassbox", "install", "--dsh", "--codewhale"]).unwrap();
        let Command::Install(i) = c.command else {
            panic!("wrong command")
        };
        assert!(i.dsh && i.codewhale && !i.desktop && !i.code);
        let c = Cli::try_parse_from(["glassbox", "uninstall", "--dsh", "--dry-run"]).unwrap();
        let Command::Uninstall(u) = c.command else {
            panic!("wrong command")
        };
        assert!(u.dsh && !u.codewhale && u.dry_run);
        let c = Cli::try_parse_from(["glassbox", "install"]).unwrap();
        let Command::Install(i) = c.command else {
            panic!("wrong command")
        };
        assert!(!i.dsh && !i.codewhale, "DeepSeek's agents only when asked");
    }

    #[test]
    fn chat_args() {
        let c = Cli::try_parse_from(["glassbox", "chat", "on"]).unwrap();
        let Command::Chat(a) = c.command else {
            panic!("wrong command")
        };
        assert_eq!(a.state, OnOff::On);
        assert_eq!(a.session, None);
        assert_eq!(
            chat_control(&a).unwrap(),
            glassbox_core::protocol::ControlPayload::Watch {
                session: None,
                on: true
            }
        );
        let c = Cli::try_parse_from(["glassbox", "chat", "off", "--session", " abc-1 "]).unwrap();
        let Command::Chat(a) = c.command else {
            panic!("wrong command")
        };
        assert_eq!(
            chat_control(&a).unwrap(),
            glassbox_core::protocol::ControlPayload::Watch {
                session: Some("abc-1".into()),
                on: false
            }
        );
        for bad in ["", "a b", &"x".repeat(MAX_SESSION_ARG_BYTES + 1)] {
            let a = ChatArgs {
                state: OnOff::On,
                session: Some(bad.to_string()),
                no_launch: true,
            };
            assert!(chat_control(&a).is_err(), "{bad:?}");
        }
        assert!(Cli::try_parse_from(["glassbox", "chat"]).is_err());
        assert!(Cli::try_parse_from(["glassbox", "chat", "maybe"]).is_err());
    }

    #[test]
    fn chat_on_without_a_session_does_not_guess_in_a_new_app() {
        let args = |state, session: Option<&str>| ChatArgs {
            state,
            session: session.map(str::to_string),
            no_launch: true,
        };
        // A running app knows the chats it has seen.
        assert_eq!(chat_plan(&args(OnOff::On, None), true), ChatPlan::Send);
        assert_eq!(chat_plan(&args(OnOff::Off, None), true), ChatPlan::Send);
        // A new one has seen none: it starts, but is not asked to pick one.
        assert_eq!(
            chat_plan(&args(OnOff::On, None), false),
            ChatPlan::StartOnly
        );
        assert_eq!(
            chat_plan(&args(OnOff::On, Some("abc")), false),
            ChatPlan::Send
        );
        // `off` for a named chat edits the list the app saved; without a name there is none.
        assert_eq!(
            chat_plan(&args(OnOff::Off, Some("abc")), false),
            ChatPlan::ForgetSaved
        );
        assert_eq!(
            chat_plan(&args(OnOff::Off, None), false),
            ChatPlan::NothingToStop
        );
        assert!(CHAT_TARGET_UNKNOWN.contains("--session"));
    }

    #[test]
    fn global_bin_dir() {
        let c = Cli::try_parse_from(["glassbox", "install", "--bin-dir", "x", "--code"]).unwrap();
        assert_eq!(c.bin_dir, Some(PathBuf::from("x")));
    }
}
