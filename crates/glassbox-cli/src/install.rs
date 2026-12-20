//! `glassbox install` and `glassbox uninstall`.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::bins::{self, BinDir, path_string};
use crate::claude_cli;
use crate::codex;
use crate::desktop;
use crate::hooks;
use crate::jsonfile::{EditOutcome, edit_json_file};
use crate::skill::{self, SkillInstall, SkillUninstall};

/// Which integrations a command applies to. No flag means Claude Desktop, Claude Code, and
/// Codex when it is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Targets {
    /// Claude Desktop.
    pub desktop: bool,
    /// Claude Code.
    pub code: bool,
    /// Codex.
    pub codex: bool,
}

impl Targets {
    /// Resolves the `--desktop` / `--code` / `--codex` flags. None: both Claude apps, and Codex
    /// when `codex_found` (its home directory exists).
    pub fn from_flags(desktop: bool, code: bool, codex: bool, codex_found: bool) -> Self {
        if !desktop && !code && !codex {
            Self {
                desktop: true,
                code: true,
                codex: codex_found,
            }
        } else {
            Self {
                desktop,
                code,
                codex,
            }
        }
    }
}

/// Whether Codex is there: its home directory (`$CODEX_HOME` or `~/.codex`) exists.
pub fn codex_found() -> bool {
    glassbox_core::paths::codex_home().is_some_and(|d| d.is_dir())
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
                // Servers wrapped by an older or moved install follow this one's proxy, so they
                // keep working once the old folder is gone.
                let proxy = bin_dir
                    .require(bins::PROXY)
                    .ok()
                    .or_else(|| opts.dry_run.then(|| bin_dir.path(bins::PROXY)))
                    .map(|p| path_string(&p));
                for t in &targets {
                    let edit = |v: &mut serde_json::Value| {
                        desktop::set_glassbox_server(v, &mcp)?;
                        Ok(proxy
                            .as_deref()
                            .map(|p| desktop::repoint_wrapped(v, p))
                            .unwrap_or_default())
                    };
                    match edit_json_file(t, opts.dry_run, edit) {
                        Ok((outcome, repointed)) => {
                            desktop_changed |= report_edit("MCP server \"glassbox\"", t, &outcome);
                            for name in &repointed {
                                println!(
                                    "    wrapped server \"{name}\" now runs through {}",
                                    proxy.as_deref().unwrap_or_default()
                                );
                            }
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

    if opts.targets.codex {
        install_codex(&bin_dir, opts, &mut failures);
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
        if opts.targets.codex && !opts.no_hooks {
            println!(
                "  * In Codex, trust GlassBox's hooks once: Settings -> Hooks (or type /hooks). Then type $glassbox on in a chat ($glassbox off stops)."
            );
        }
        println!(
            "  * `glassbox demo` shows what GlassBox looks like; `glassbox doctor` checks the setup."
        );
    }
    Ok(())
}

/// Adds GlassBox's hooks to Codex's `hooks.json` and its `$glassbox` skill, printing what
/// happened (see [`crate::codex`]).
fn install_codex(bin_dir: &BinDir, opts: &InstallOptions, failures: &mut Vec<String>) {
    println!("\nCodex");
    if opts.no_hooks {
        println!("  - hooks: skipped (--no-hooks)");
        return;
    }
    let hook = match binary(bin_dir, bins::HOOK, opts.dry_run) {
        Ok(h) => h,
        Err(e) => {
            failures.push(format!("Codex hooks: {e}"));
            return;
        }
    };
    let Some(file) = glassbox_core::paths::codex_hooks_file() else {
        failures
            .push("Codex hooks: cannot determine the Codex home directory (set CODEX_HOME)".into());
        return;
    };
    // Trust Codex recorded for the hooks this changes: kept, so doctor can tell the user to
    // trust them again rather than "not yet" (GlassBox never writes Codex's trust itself).
    let config = file
        .parent()
        .map(|home| std::fs::read_to_string(home.join("config.toml")).unwrap_or_default())
        .unwrap_or_default();
    let stale_path = codex::StaleTrust::path();
    let mut kept = codex::StaleTrust::load(&stale_path);
    let edit = |v: &mut serde_json::Value| {
        let notes = codex::stale_hashes(v, &hook, &config, &file, &kept);
        codex::install_hooks(v, &hook).map(|_| notes)
    };
    match edit_json_file(&file, opts.dry_run, edit) {
        Ok((outcome, notes)) => {
            report_edit(&format!("{} hooks", codex::EVENTS.len()), &file, &outcome);
            let untrusted = notes.iter().filter(|n| n.needs_trust()).count();
            if untrusted > 0 {
                println!(
                    "  ! Codex trusted {untrusted} of GlassBox's hooks as they were: trust them again in Codex (Settings -> Hooks, or /hooks).",
                );
            }
            if !opts.dry_run
                && kept.absorb(notes)
                && let Err(e) = kept.save(&stale_path)
            {
                println!(
                    "  - could not note Codex's trust for doctor ({}): {e:#}",
                    stale_path.display()
                );
            }
        }
        Err(e) => {
            println!("  x {}: {e:#}", file.display());
            failures.push(format!("{}: {e:#}", file.display()));
            println!("  - $glassbox skill: skipped (it needs the hooks)");
            return;
        }
    }
    let Some(path) = glassbox_core::paths::agents_skill_file() else {
        failures.push("Codex $glassbox skill: cannot determine the home directory".into());
        return;
    };
    match skill::install_skill_text(&path, &codex::skill_text(), opts.dry_run) {
        Ok(r) => report_skill("$glassbox skill", &path, &r, "glassbox install --codex"),
        Err(e) => failures.push(format!("Codex $glassbox skill: {e:#}")),
    }
}

/// Prints what installing a skill did.
fn report_skill(what: &str, path: &Path, result: &SkillInstall, rerun: &str) {
    match result {
        SkillInstall::Unchanged => {
            println!("  = {what}: already up to date ({})", path.display());
        }
        SkillInstall::WouldWrite { diff } => {
            println!("  ~ {what}: would write {}", path.display());
            for line in diff.lines() {
                println!("    {line}");
            }
        }
        SkillInstall::Written { backup: Some(b) } => println!(
            "  + {what}: updated {} (backup: {})",
            path.display(),
            b.display()
        ),
        SkillInstall::Written { backup: None } => {
            println!("  + {what}: created {}", path.display());
        }
        SkillInstall::Foreign => {
            println!(
                "  ! {what}: {} is not GlassBox's; left as it is.",
                path.display()
            );
            println!("    Rename or remove it, then re-run `{rerun}`.");
        }
    }
}

/// Removes GlassBox's hooks from Codex's `hooks.json` and its `$glassbox` skill.
fn uninstall_codex(dry_run: bool, failures: &mut Vec<String>) {
    println!("\nCodex");
    match glassbox_core::paths::codex_hooks_file() {
        Some(file) if file.is_file() => {
            match edit_json_file(&file, dry_run, |v| Ok(codex::remove_hooks(v))) {
                Ok((outcome, n)) => {
                    report_edit(&format!("{n} GlassBox hook(s)"), &file, &outcome);
                }
                Err(e) => {
                    println!("  x {}: {e:#}", file.display());
                    failures.push(format!("{}: {e:#}", file.display()));
                }
            }
        }
        _ => println!("  - no Codex hooks file; no hooks to remove."),
    }
    if let Some(path) = glassbox_core::paths::agents_skill_file() {
        match skill::uninstall_skill(&path, dry_run) {
            Ok(SkillUninstall::Missing) => {}
            Ok(SkillUninstall::Removed) if dry_run => {
                println!("  ~ $glassbox skill: would remove {}", path.display());
            }
            Ok(SkillUninstall::Removed) => {
                println!("  + $glassbox skill: removed {}", path.display());
            }
            Ok(SkillUninstall::Foreign) => println!(
                "  = $glassbox skill: {} is not GlassBox's; left as it is",
                path.display()
            ),
            Err(e) => {
                println!("  x {}: {e:#}", path.display());
                failures.push(format!("{}: {e:#}", path.display()));
            }
        }
    }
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
    let Some(claude) = claude_cli::find_claude() else {
        println!(
            "  - {}, so the GlassBox MCP server was not registered with Claude Code.",
            claude_cli::CLAUDE_NOT_FOUND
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
        match claude_cli::find_claude() {
            None => {
                println!(
                    "  - {}. If you registered the MCP server, run:",
                    claude_cli::CLAUDE_NOT_FOUND
                );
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
    if opts.targets.codex {
        uninstall_codex(opts.dry_run, &mut failures);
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

/// Removes the app's Windows notification registration (the AppUserModelID under HKCU and its
/// marker), only when the app's marker says it registered one: nothing is touched otherwise.
pub fn remove_notifications(dry_run: bool) {
    let marker = glassbox_core::paths::notifications_marker();
    if !marker.is_file() {
        return;
    }
    let key = format!(
        r"HKCU\Software\Classes\AppUserModelId\{}",
        glassbox_core::paths::NOTIFICATIONS_AUMID
    );
    println!("\nNotifications");
    if dry_run {
        println!("  ~ would remove {key}");
        return;
    }
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let removed = std::process::Command::new(root.join("System32").join("reg.exe"))
            .args(["delete", &key, "/f"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if removed {
            println!("  + removed {key}");
        } else {
            println!("  = {key} was not there");
        }
    }
    let _ = std::fs::remove_file(&marker);
    let _ = std::fs::remove_file(glassbox_core::paths::data_dir().join("glassbox.ico"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_flags() {
        let t = |desktop, code, codex| Targets {
            desktop,
            code,
            codex,
        };
        assert_eq!(
            Targets::from_flags(false, false, false, false),
            t(true, true, false)
        );
        assert_eq!(
            Targets::from_flags(false, false, false, true),
            t(true, true, true),
            "Codex is set up when it is there"
        );
        assert_eq!(
            Targets::from_flags(true, false, false, true),
            t(true, false, false)
        );
        assert_eq!(
            Targets::from_flags(false, false, true, false),
            t(false, false, true),
            "--codex alone, even before Codex made its folder"
        );
    }
}
