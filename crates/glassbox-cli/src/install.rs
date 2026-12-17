//! `glassbox install` and `glassbox uninstall`.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::bins::{self, BinDir, path_string};
use crate::claude_cli;
use crate::desktop;
use crate::hooks;
use crate::jsonfile::{EditOutcome, edit_json_file};
use crate::skill::{self, SkillInstall, SkillUninstall};

/// Which integrations a command applies to. Neither flag means both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Targets {
    /// Claude Desktop.
    pub desktop: bool,
    /// Claude Code.
    pub code: bool,
}

impl Targets {
    /// Resolves the `--desktop` / `--code` flags (none = both).
    pub fn from_flags(desktop: bool, code: bool) -> Self {
        if !desktop && !code {
            Self {
                desktop: true,
                code: true,
            }
        } else {
            Self { desktop, code }
        }
    }
}

/// Options of `glassbox install`.
#[derive(Clone, Debug)]
pub struct InstallOptions {
    /// Which Claude apps to connect.
    pub targets: Targets,
    /// `--bin-dir`.
    pub bin_dir: Option<PathBuf>,
    /// Print diffs only.
    pub dry_run: bool,
    /// Skip the Claude Code hooks.
    pub no_hooks: bool,
    /// Also register the opt-in `MessageDisplay` hook (live assistant text).
    pub stream_text: bool,
}

/// Options of `glassbox uninstall`.
#[derive(Clone, Debug)]
pub struct UninstallOptions {
    /// Which Claude apps to disconnect.
    pub targets: Targets,
    /// Print diffs only.
    pub dry_run: bool,
}

/// Prints what an edit did and returns whether it changed anything.
pub fn report_edit(what: &str, path: &Path, outcome: &EditOutcome) -> bool {
    match outcome {
        EditOutcome::Unchanged => {
            println!("  = {what}: already up to date ({})", path.display());
            false
        }
        EditOutcome::WouldChange { diff } => {
            println!("  ~ {what}: would change {}", path.display());
            for line in diff.lines() {
                println!("    {line}");
            }
            true
        }
        EditOutcome::Written { backup, .. } => {
            match backup {
                Some(b) => println!(
                    "  + {what}: updated {} (backup: {})",
                    path.display(),
                    b.display()
                ),
                None => println!("  + {what}: created {}", path.display()),
            }
            true
        }
    }
}

/// Resolves a binary path; in dry-run mode a missing binary is only a warning.
fn binary(bin_dir: &BinDir, name: &str, dry_run: bool) -> Result<String> {
    match bin_dir.require(name) {
        Ok(p) => Ok(path_string(&p)),
        Err(e) if dry_run => {
            println!("  ! warning: {e}");
            Ok(path_string(&bin_dir.path(name)))
        }
        Err(e) => Err(e),
    }
}

/// Runs `glassbox install`.
pub fn install(opts: &InstallOptions) -> Result<()> {
    let bin_dir = BinDir::resolve(opts.bin_dir.as_deref())?;
    println!("GlassBox binaries: {}", bin_dir.dir().display());
    let mut failures: Vec<String> = Vec::new();
    let mut desktop_changed = false;

    if opts.targets.desktop {
        println!("\nClaude Desktop");
        match binary(&bin_dir, bins::MCP, opts.dry_run) {
            Err(e) => failures.push(format!("Claude Desktop: {e}")),
            Ok(mcp) => {
                let targets = desktop::select_targets(
                    &desktop::config_candidates(),
                    true,
                    desktop::config_overridden(),
                );
                if targets.is_empty() {
                    println!(
                        "  - Claude Desktop does not seem to be installed (no config directory found); skipped."
                    );
                    println!(
                        "    Install Claude Desktop, open it once, then run `glassbox install --desktop`."
                    );
                }
                for t in &targets {
                    match edit_json_file(t, opts.dry_run, |v| desktop::set_glassbox_server(v, &mcp))
                    {
                        Ok((outcome, _)) => {
                            desktop_changed |= report_edit("MCP server \"glassbox\"", t, &outcome);
                        }
                        Err(e) => {
                            println!("  x {}: {e:#}", t.display());
                            failures.push(format!("{}: {e:#}", t.display()));
                        }
                    }
                }
            }
        }
    }

    if opts.targets.code {
        println!("\nClaude Code");
        match binary(&bin_dir, bins::MCP, opts.dry_run) {
            Err(e) => failures.push(format!("Claude Code MCP: {e}")),
            Ok(mcp) => {
                if let Err(e) = register_claude_code_mcp(&mcp, opts.dry_run) {
                    failures.push(format!("Claude Code MCP: {e:#}"));
                }
            }
        }
        if opts.no_hooks {
            println!("  - hooks: skipped (--no-hooks)");
            println!("  - /glassbox command: skipped (--no-hooks; it needs the hooks)");
        } else {
            // The /glassbox command only works through the hooks, so it is written only once
            // they are (or, in a dry run, would be).
            let mut hooks_ok = false;
            match binary(&bin_dir, bins::HOOK, opts.dry_run) {
                Err(e) => failures.push(format!("Claude Code hooks: {e}")),
                Ok(hook) => match glassbox_core::paths::claude_code_settings_file() {
                    None => failures.push(
                        "Claude Code hooks: cannot determine the Claude Code config directory (set CLAUDE_CONFIG_DIR)".into(),
                    ),
                    Some(settings) => {
                        warn_if_plugin_enabled(&settings);
                        match edit_json_file(&settings, opts.dry_run, |v| {
                            hooks::install_hooks(v, &hook, opts.stream_text)
                        }) {
                            Ok((outcome, _)) => {
                                hooks_ok = true;
                                report_edit(
                                    &format!("{} hooks", hooks::wanted_count(opts.stream_text)),
                                    &settings,
                                    &outcome,
                                );
                                if !opts.stream_text {
                                    println!(
                                        "    (assistant text shows at the end of each turn; `--stream-text` streams it live)"
                                    );
                                }
                            }
                            Err(e) => {
                                println!("  x {}: {e:#}", settings.display());
                                failures.push(format!("{}: {e:#}", settings.display()));
                            }
                        }
                    }
                },
            }
            if !hooks_ok {
                println!("  - /glassbox command: skipped (it needs the hooks)");
            } else if let Err(e) = install_skill_report(opts.dry_run) {
                failures.push(format!("Claude Code /glassbox command: {e:#}"));
            }
        }
    }

    println!();
    if opts.dry_run {
        println!("Dry run: nothing was changed.");
    }
    if !failures.is_empty() {
        bail!(
            "install finished with {} problem(s):\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        );
    }
    if !opts.dry_run {
        println!("Next steps:");
        if opts.targets.desktop {
            if desktop_changed {
                println!(
                    "  * Fully quit and restart Claude Desktop (tray / menu bar -> Quit) so it loads the GlassBox tools."
                );
            }
            println!("  * Optional: `glassbox wrap --all` to watch your other MCP servers too.");
        }
        if opts.targets.code {
            println!(
                "  * Start a new Claude Code session; hooks apply to sessions started from now on."
            );
            if !opts.no_hooks {
                println!(
                    "  * In a Claude Code chat, type /glassbox on to show that chat in GlassBox (/glassbox off stops)."
                );
            }
        }
        println!(
            "  * `glassbox demo` shows what GlassBox looks like; `glassbox doctor` checks the setup."
        );
    }
    Ok(())
}

/// Installs the `/glassbox` skill and prints what happened.
fn install_skill_report(dry_run: bool) -> Result<()> {
    let Some(path) = glassbox_core::paths::claude_code_skill_file() else {
        bail!("cannot determine the Claude Code config directory (set CLAUDE_CONFIG_DIR)");
    };
    match skill::install_skill(&path, dry_run)? {
        SkillInstall::Unchanged => {
            println!(
                "  = /glassbox command: already up to date ({})",
                path.display()
            );
        }
        SkillInstall::WouldWrite { diff } => {
            println!("  ~ /glassbox command: would write {}", path.display());
            for line in diff.lines() {
                println!("    {line}");
            }
        }
        SkillInstall::Written { backup: Some(b) } => println!(
            "  + /glassbox command: updated {} (backup: {})",
            path.display(),
            b.display()
        ),
        SkillInstall::Written { backup: None } => {
            println!("  + /glassbox command: created {}", path.display());
        }
        SkillInstall::Foreign => {
            println!(
                "  ! /glassbox command: {} is not GlassBox's; left as it is.",
                path.display()
            );
            println!(
                "    /glassbox runs that skill instead. Rename or remove it, then re-run `glassbox install --code`."
            );
        }
    }
    Ok(())
}

/// Warns when the GlassBox Claude Code plugin is enabled: it already provides the hooks and the
/// MCP server, so the settings hooks added here would forward every event a second time.
fn warn_if_plugin_enabled(settings: &Path) {
    let Ok(doc) = crate::jsonfile::read_doc(settings) else {
        return;
    };
    let plugins = hooks::enabled_glassbox_plugins(&doc.value);
    if plugins.is_empty() {
        return;
    }
    println!(
        "  ! warning: the GlassBox Claude Code plugin ({}) is enabled and already forwards events;",
        plugins.join(", ")
    );
    println!(
        "    hooks added here duplicate every event. Use either the plugin or `glassbox install --code`"
    );
    println!("    (`glassbox uninstall --code` removes what this command adds).");
}

/// Registers the GlassBox MCP server with Claude Code via the `claude` CLI, or prints the command.
fn register_claude_code_mcp(mcp: &str, dry_run: bool) -> Result<()> {
    let add = claude_cli::mcp_add_args(mcp);
    let remove = claude_cli::mcp_remove_args();
    let Some(claude) = claude_cli::find_on_path("claude") else {
        println!(
            "  - `claude` is not on PATH, so the GlassBox MCP server was not registered with Claude Code."
        );
        println!("    To give Claude Code the GlassBox tools, run:");
        println!("      {}", claude_cli::display_command("claude", &add));
        return Ok(());
    };
    if dry_run {
        println!(
            "  ~ would run: {}",
            claude_cli::display_command(&path_string(&claude), &remove)
        );
        println!(
            "  ~ would run: {}",
            claude_cli::display_command(&path_string(&claude), &add)
        );
        return Ok(());
    }
    // Remove first so a stale path is replaced; failure just means it was not registered.
    let _ = claude_cli::run_claude(&claude, &remove);
    let out = claude_cli::run_claude(&claude, &add)?;
    if out.success() {
        println!("  + MCP server \"glassbox\" registered (user scope) via `claude mcp add`");
        Ok(())
    } else {
        let detail = if out.timed_out {
            "timed out".to_string()
        } else {
            format!("{}{}", out.stdout.trim(), out.stderr.trim())
        };
        println!("  x `claude mcp add` failed: {detail}");
        println!(
            "    Run it yourself: {}",
            claude_cli::display_command("claude", &add)
        );
        bail!("`claude mcp add` failed")
    }
}

/// Runs `glassbox uninstall`.
pub fn uninstall(opts: &UninstallOptions) -> Result<()> {
    let mut failures: Vec<String> = Vec::new();
    if opts.targets.desktop {
        println!("Claude Desktop");
        let targets = desktop::select_targets(&desktop::config_candidates(), false, false);
        if targets.is_empty() {
            println!("  - no Claude Desktop config found; nothing to do.");
        }
        for t in &targets {
            let r = edit_json_file(t, opts.dry_run, |v| {
                let mut unwrapped = Vec::new();
                for name in desktop::server_names(v) {
                    if desktop::unwrap_server(v, &name) == desktop::UnwrapStatus::Unwrapped {
                        unwrapped.push(name);
                    }
                }
                let removed = desktop::remove_glassbox_server(v);
                Ok((removed, unwrapped))
            });
            match r {
                Ok((outcome, (removed, unwrapped))) => {
                    report_edit("GlassBox entries", t, &outcome);
                    if removed {
                        println!("    removed mcpServers.glassbox");
                    }
                    for n in &unwrapped {
                        println!("    unwrapped \"{n}\"");
                    }
                }
                Err(e) => {
                    println!("  x {}: {e:#}", t.display());
                    failures.push(format!("{}: {e:#}", t.display()));
                }
            }
        }
    }
    if opts.targets.code {
        println!("\nClaude Code");
        match glassbox_core::paths::claude_code_settings_file() {
            Some(settings) if settings.is_file() => {
                match edit_json_file(&settings, opts.dry_run, |v| Ok(hooks::remove_hooks(v))) {
                    Ok((outcome, n)) => {
                        report_edit(&format!("{n} GlassBox hook(s)"), &settings, &outcome);
                    }
                    Err(e) => {
                        println!("  x {}: {e:#}", settings.display());
                        failures.push(format!("{}: {e:#}", settings.display()));
                    }
                }
            }
            _ => println!("  - no Claude Code settings file; no hooks to remove."),
        }
        match glassbox_core::paths::claude_code_skill_file() {
            None => {}
            Some(path) => match skill::uninstall_skill(&path, opts.dry_run) {
                Ok(SkillUninstall::Missing) => {}
                Ok(SkillUninstall::Removed) if opts.dry_run => {
                    println!("  ~ /glassbox command: would remove {}", path.display());
                }
                Ok(SkillUninstall::Removed) => {
                    println!("  + /glassbox command: removed {}", path.display());
                }
                Ok(SkillUninstall::Foreign) => println!(
                    "  = /glassbox command: {} is not GlassBox's; left as it is",
                    path.display()
                ),
                Err(e) => {
                    println!("  x {}: {e:#}", path.display());
                    failures.push(format!("{}: {e:#}", path.display()));
                }
            },
        }
        let remove = claude_cli::mcp_remove_args();
        match claude_cli::find_on_path("claude") {
            None => {
                println!("  - `claude` is not on PATH. If you registered the MCP server, run:");
                println!("      {}", claude_cli::display_command("claude", &remove));
            }
            Some(claude) if opts.dry_run => println!(
                "  ~ would run: {}",
                claude_cli::display_command(&path_string(&claude), &remove)
            ),
            Some(claude) => match claude_cli::run_claude(&claude, &remove) {
                Ok(out) if out.success() => {
                    println!("  + MCP server \"glassbox\" removed via `claude mcp remove`");
                }
                Ok(_) => {
                    println!("  = MCP server \"glassbox\" was not registered with Claude Code")
                }
                Err(e) => failures.push(format!("claude mcp remove: {e:#}")),
            },
        }
    }
    println!();
    if opts.dry_run {
        println!("Dry run: nothing was changed.");
    }
    if failures.is_empty() {
        if !opts.dry_run && opts.targets.desktop {
            println!(
                "Restart Claude Desktop to apply. Backups of every edited file were kept next to it."
            );
        }
        Ok(())
    } else {
        bail!(
            "uninstall finished with {} problem(s):\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_flags() {
        assert_eq!(
            Targets::from_flags(false, false),
            Targets {
                desktop: true,
                code: true
            }
        );
        assert_eq!(
            Targets::from_flags(true, false),
            Targets {
                desktop: true,
                code: false
            }
        );
    }
}
