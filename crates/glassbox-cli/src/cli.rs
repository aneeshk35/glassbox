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
    /// Start the GlassBox app in the background.
    Launch(LaunchArgs),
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
    /// Print the changes as a unified diff without writing anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Do not add Claude Code hooks (MCP tools only).
    #[arg(long)]
    pub no_hooks: bool,
    /// Also add the Claude Code `MessageDisplay` hook, which streams assistant text into the app
    /// as it is written. Claude Code waits for this hook on every batch of displayed lines, so it
    /// is off by default (text then appears at the end of each turn).
    #[arg(long, conflicts_with = "no_hooks")]
    pub stream_text: bool,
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
    /// Print the changes without writing anything.
    #[arg(long)]
    pub dry_run: bool,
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

/// `glassbox launch`.
#[derive(Args, Debug)]
pub struct LaunchArgs {
    /// Start in click-through HUD mode.
    #[arg(long)]
    pub hud: bool,
}

/// Runs the parsed command; returns the process exit code.
pub fn run(cli: Cli) -> Result<i32> {
    let bin_dir = cli.bin_dir;
    match cli.command {
        Command::Install(a) => {
            install::install(&InstallOptions {
                targets: Targets::from_flags(a.desktop, a.code),
                bin_dir,
                dry_run: a.dry_run,
                no_hooks: a.no_hooks,
                stream_text: a.stream_text,
            })?;
            Ok(0)
        }
        Command::Uninstall(a) => {
            install::uninstall(&UninstallOptions {
                targets: Targets::from_flags(a.desktop, a.code),
                dry_run: a.dry_run,
            })?;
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
        Command::Launch(a) => {
            run_launch(a.hud, bin_dir)?;
            Ok(0)
        }
    }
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
    if !glassbox_core::ipc::is_app_running() {
        if a.no_launch {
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
    }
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
    fn global_bin_dir() {
        let c = Cli::try_parse_from(["glassbox", "install", "--bin-dir", "x", "--code"]).unwrap();
        assert_eq!(c.bin_dir, Some(PathBuf::from("x")));
    }
}
