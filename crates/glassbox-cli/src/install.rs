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

/// Which integrations a command applies to. No flag means Claude Desktop and Claude Code, and,
/// for install, Codex only when GlassBox's Codex hooks are already there (see
/// [`codex_configured`]).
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
    /// when `codex_default`.
    pub fn from_flags(desktop: bool, code: bool, codex: bool, codex_default: bool) -> Self {
        if !desktop && !code && !codex {
            Self {
                desktop: true,
                code: true,
                codex: codex_default,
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

/// Whether GlassBox's hooks are already in Codex's `hooks.json` (an earlier `install --codex`):
/// a plain install then keeps them up to date. Codex being installed is not enough: GlassBox
/// sets it up only when asked.
pub fn codex_configured() -> bool {
    glassbox_core::paths::codex_hooks_file()
        .filter(|f| f.is_file())
        .and_then(|f| crate::jsonfile::read_doc(&f).ok())
        .is_some_and(|d| {
            codex::hook_slots(&d.value)
                .0
                .iter()
                .any(|(_, slot)| slot.is_some())
        })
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
    /// Skip the Claude Code hooks: `Some` from `--no-hooks` / `--hooks`, `None` to keep what
    /// an earlier install chose.
    pub no_hooks: Option<bool>,
    /// Also register the opt-in `MessageDisplay` hook (live assistant text): `Some` from
    /// `--stream-text` / `--no-stream-text`, `None` to keep what the settings have.
    pub stream_text: Option<bool>,
    /// Codex is installed but not a target: say how to add it.
    pub codex_hint: bool,
    /// The installer replaced the binaries of an earlier install: a running Claude Desktop
    /// still runs the old ones, so the restart step is listed even when its config is unchanged.
    pub binaries_replaced: bool,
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
    // A Claude Desktop config runs this install's binaries (its GlassBox server or a wrapped one).
    let mut desktop_runs_ours = false;
    // Claude Code: the hooks (and so `/glassbox on`) were set up; skipped for the plugin.
    let mut code_hooks = false;
    let mut code_plugin = false;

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
                    // A GlassBox `.mcpb` extension Claude Desktop confirms it runs gives Claude
                    // Desktop the server: a second one would show every tool call twice. One it
                    // does not confirm (perhaps a folder left behind) may not run at all, so
                    // `mcpServers.glassbox` stays the server.
                    let extension = desktop::serving_extension(t);
                    let confirmed = extension.as_ref().is_some_and(|e| e.confirmed);
                    if let Some(e) = extension.as_ref().filter(|e| e.confirmed) {
                        println!(
                            "  - MCP server \"glassbox\": skipped, the GlassBox extension (.mcpb) is installed and provides it ({})",
                            e.dir.display()
                        );
                        println!(
                            "    (a second GlassBox server would show every tool call twice; remove the extension in Claude Desktop -> Settings -> Extensions to use this one instead)"
                        );
                    }
                    let edit = |v: &mut serde_json::Value| {
                        // With a confirmed extension, an `mcpServers.glassbox` left from before
                        // it (or added by hand) is a second server, perhaps running a binary that
                        // is gone: it is removed (the edit keeps a backup of the file). Otherwise
                        // the entry is added, or repointed at this install's glassbox-mcp.
                        let had_entry = desktop::glassbox_command(v).is_some();
                        let removed = if confirmed {
                            desktop::remove_glassbox_server(v)
                        } else {
                            desktop::set_glassbox_server(v, &mcp)?;
                            false
                        };
                        let repointed = proxy
                            .as_deref()
                            .map(|p| desktop::repoint_wrapped(v, p))
                            .unwrap_or_default();
                        // Claude Desktop runs GlassBox binaries from this config.
                        let runs_ours = desktop::glassbox_command(v).is_some()
                            || !desktop::proxy_commands(v).is_empty();
                        Ok((removed, had_entry, repointed, runs_ours))
                    };
                    match edit_json_file(t, opts.dry_run, edit) {
                        Ok((outcome, (removed, had_entry, repointed, runs_ours))) => {
                            desktop_runs_ours |= runs_ours;
                            let what = if removed {
                                "second MCP server \"glassbox\""
                            } else if confirmed {
                                "wrapped servers"
                            } else {
                                "MCP server \"glassbox\""
                            };
                            desktop_changed |= report_edit(what, t, &outcome);
                            if removed {
                                println!(
                                    "    {} mcpServers.glassbox: the extension provides the GlassBox server, and two would show every tool call twice",
                                    if opts.dry_run {
                                        "would remove"
                                    } else {
                                        "removed"
                                    }
                                );
                            }
                            if let Some(e) = extension.as_ref().filter(|e| !e.confirmed) {
                                println!(
                                    "  ! {} mcpServers.glassbox (this install's glassbox-mcp): a GlassBox extension folder is there ({}), but Claude Desktop's settings do not confirm the extension is enabled and complete, so this entry may be the only GlassBox server",
                                    match (had_entry, opts.dry_run) {
                                        (true, _) => "kept",
                                        (false, false) => "added",
                                        (false, true) => "would add",
                                    },
                                    e.dir.display()
                                );
                                println!(
                                    "    If Claude Desktop shows every GlassBox tool call twice, remove the GlassBox extension in Claude Desktop -> Settings -> Extensions."
                                );
                            }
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
        let settings = glassbox_core::paths::claude_code_settings_file();
        let current = settings
            .as_deref()
            .and_then(|p| crate::jsonfile::read_doc(p).ok())
            .map(|d| d.value);
        let plugins = current
            .as_ref()
            .map(hooks::enabled_glassbox_plugins)
            .unwrap_or_default();
        if plugins.is_empty() {
            code_hooks = install_claude_code(&bin_dir, opts, current.as_ref(), &mut failures);
        } else {
            code_plugin = true;
            println!(
                "  - skipped: the GlassBox Claude Code plugin ({}) is enabled and already provides the hooks, the MCP server and /glassbox.",
                plugins.join(", ")
            );
            println!(
                "    Adding them here too would show every event twice. To let `glassbox install --code` manage them instead,"
            );
            println!(
                "    disable the plugin in Claude Code (/plugin), then run `glassbox install --code`."
            );
            if current
                .as_ref()
                .is_some_and(|v| !hooks::hook_status(v).present.is_empty())
            {
                println!(
                    "  ! settings.json still has GlassBox hooks from an earlier install, so events show twice: `glassbox uninstall --code` removes them (the plugin stays)."
                );
            }
        }
    }

    if opts.targets.codex {
        install_codex(&bin_dir, opts, &mut failures);
    } else if opts.codex_hint {
        println!("\nCodex");
        println!(
            "  - Codex is installed but was left alone. To show Codex chats in GlassBox too, run `glassbox install --codex`"
        );
        println!("    (Codex then asks you once to trust GlassBox's hooks).");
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
            } else if opts.binaries_replaced && desktop_runs_ours {
                println!(
                    "  * Fully quit and restart Claude Desktop (tray / menu bar -> Quit) so it runs the new GlassBox version (until then it keeps the one it started)."
                );
            }
            println!("  * Optional: `glassbox wrap --all` to watch your other MCP servers too.");
        }
        if opts.targets.code && !code_plugin {
            println!(
                "  * Start a new Claude Code session; hooks apply to sessions started from now on."
            );
            if code_hooks {
                println!(
                    "  * In a Claude Code chat, type /glassbox on to show that chat in GlassBox (/glassbox off stops)."
                );
            }
        }
        if opts.targets.codex && opts.no_hooks != Some(true) {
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

/// Claude Code's part of `glassbox install`: the MCP registration, the hooks and the `/glassbox`
/// command. `current` is the settings document as it is now (to keep the choices of an earlier
/// install). Returns whether the hooks are (or, in a dry run, would be) in place.
fn install_claude_code(
    bin_dir: &BinDir,
    opts: &InstallOptions,
    current: Option<&serde_json::Value>,
    failures: &mut Vec<String>,
) -> bool {
    match binary(bin_dir, bins::MCP, opts.dry_run) {
        Err(e) => failures.push(format!("Claude Code MCP: {e}")),
        Ok(mcp) => register_claude_code_mcp(&mcp, opts.dry_run),
    }
    // Choices of an earlier install are kept unless this run's flags say otherwise: an upgrade
    // that re-runs the installer without them must not undo them.
    let status = current.map(hooks::hook_status).unwrap_or_default();
    let no_hooks = opts
        .no_hooks
        .unwrap_or_else(|| earlier_no_hooks() && status.present.is_empty());
    if !opts.dry_run
        && let Err(e) = save_no_hooks(no_hooks)
    {
        println!("  - could not note the --no-hooks choice: {e:#}");
    }
    if no_hooks {
        if opts.no_hooks.is_some() {
            println!("  - hooks: skipped (--no-hooks)");
        } else {
            println!(
                "  - hooks: skipped, as an earlier `--no-hooks` install chose (`--hooks` adds them)"
            );
        }
        println!("  - /glassbox command: skipped (no hooks; it needs them)");
        return false;
    }
    let stream_text = opts.stream_text.unwrap_or(status.stream_text);
    // The /glassbox command only works through the hooks, so it is written only once they are
    // (or, in a dry run, would be).
    let mut hooks_ok = false;
    match binary(bin_dir, bins::HOOK, opts.dry_run) {
        Err(e) => failures.push(format!("Claude Code hooks: {e}")),
        Ok(hook) => match glassbox_core::paths::claude_code_settings_file() {
            None => failures.push(
                "Claude Code hooks: cannot determine the Claude Code config directory (set CLAUDE_CONFIG_DIR)".into(),
            ),
            Some(settings) => {
                match edit_json_file(&settings, opts.dry_run, |v| {
                    hooks::install_hooks(v, &hook, stream_text)
                }) {
                    Ok((outcome, _)) => {
                        hooks_ok = true;
                        report_edit(
                            &format!("{} hooks", hooks::wanted_count(stream_text)),
                            &settings,
                            &outcome,
                        );
                        match (stream_text, opts.stream_text) {
                            (true, None) => println!(
                                "    (live assistant text stays on, as an earlier `--stream-text` install chose; `--no-stream-text` turns it off)"
                            ),
                            (true, Some(_)) => {}
                            (false, _) => println!(
                                "    (assistant text shows at the end of each turn; `--stream-text` streams it live)"
                            ),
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
    hooks_ok
}

/// Where the choices of an earlier `glassbox install` that the Claude configs cannot show are
/// kept: `install-choices.json` in GlassBox's data folder. Today only `--no-hooks`.
fn choices_path() -> PathBuf {
    glassbox_core::paths::data_dir().join("install-choices.json")
}

/// Whether an earlier install was run with `--no-hooks`.
fn earlier_no_hooks() -> bool {
    std::fs::read_to_string(choices_path())
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("no_hooks").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

/// Notes whether this install left the hooks out (the file exists only while it did).
fn save_no_hooks(no_hooks: bool) -> Result<()> {
    let path = choices_path();
    if no_hooks {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, "{\n  \"no_hooks\": true\n}\n")?;
    } else {
        forget_choices();
    }
    Ok(())
}

/// Forgets the choices of earlier installs (uninstall).
fn forget_choices() {
    let _ = std::fs::remove_file(choices_path());
}

/// Adds GlassBox's hooks to Codex's `hooks.json` and its `$glassbox` skill, printing what
/// happened (see [`crate::codex`]).
fn install_codex(bin_dir: &BinDir, opts: &InstallOptions, failures: &mut Vec<String>) {
    println!("\nCodex");
    if opts.no_hooks == Some(true) {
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
        let had_hooks = codex::hook_slots(v).0.iter().any(|(_, s)| s.is_some());
        codex::install_hooks(v, &hook).map(|changed| (notes, had_hooks && changed > 0))
    };
    match edit_json_file(&file, opts.dry_run, edit) {
        Ok((outcome, (notes, replaced))) => {
            report_edit(&format!("{} hooks", codex::EVENTS.len()), &file, &outcome);
            // Codex trusts a hook by its exact command: one that changed (GlassBox moved, or its
            // hooks changed) does not run until it is trusted again. GlassBox never writes that
            // trust, so it says so.
            let untrusted = notes.iter().filter(|n| n.needs_trust()).count();
            if untrusted > 0 {
                println!(
                    "  ! Codex trusted {untrusted} of GlassBox's hooks as they were. They changed, so Codex will not run them until you trust them again in Codex (Settings -> Hooks, or /hooks).",
                );
            } else if replaced && notes.is_empty() {
                // (No trust was recorded for them: none is lost, but Codex asks again.)
                println!(
                    "  ! GlassBox's Codex hooks changed: Codex runs them only once you trust them again (Settings -> Hooks, or /hooks).",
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

/// What `claude mcp get glassbox` says of the GlassBox server in Claude Code.
#[derive(Clone, Debug, PartialEq, Eq)]
enum McpRegistration {
    /// Not registered (`claude mcp get` failed).
    Missing,
    /// Registered at user scope, running exactly the wanted `glassbox-mcp`.
    Current,
    /// Registered differently: another path, or another scope.
    Other {
        /// At user scope (or no scope shown), where `glassbox install` registers it.
        user_scope: bool,
        /// Its command and arguments, when shown.
        command: Option<(String, Vec<String>)>,
    },
    /// `claude` could not tell (it timed out or did not run).
    Unknown(String),
}

/// Reads the output of a successful `claude mcp get glassbox` (`Scope: User config ...`,
/// `Command: <path>`, `Args: ...` lines) against the wanted `mcp` path.
fn parse_mcp_get(stdout: &str, mcp: &str) -> McpRegistration {
    let field = |name: &str| {
        stdout.lines().find_map(|l| {
            l.trim()
                .strip_prefix(name)
                .and_then(|r| r.strip_prefix(':'))
                .map(|v| v.trim().to_string())
        })
    };
    let user_scope = field("Scope").is_none_or(|s| s.to_ascii_lowercase().starts_with("user"));
    let args: Vec<String> = field("Args")
        .map(|a| a.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default();
    let command = field("Command").filter(|c| !c.is_empty());
    if user_scope && args.is_empty() && command.as_deref() == Some(mcp) {
        return McpRegistration::Current;
    }
    McpRegistration::Other {
        user_scope,
        command: command.map(|c| (c, args)),
    }
}

/// Registers the GlassBox MCP server with Claude Code via the `claude` CLI, or prints the
/// command. A registration that already runs `mcp` is left alone; one that differs is replaced,
/// and put back if the new one cannot be added. A failure is a warning: the rest of the install
/// stands, and the command to run by hand is printed.
/// An empty folder of GlassBox's own (in its data directory) that `claude mcp get` runs in, so it
/// shows the user-scope entry. The same folder every time: a fresh temp folder was left behind
/// whenever a process `claude` started outlived it (on Windows a process's working folder cannot
/// be deleted), and Claude Code remembers each folder it ran in. `None` if it cannot be made.
fn neutral_claude_dir() -> Option<PathBuf> {
    let dir = glassbox_core::paths::data_dir().join("claude-cwd");
    glassbox_core::paths::create_private_dir_all(&dir).ok()?;
    Some(dir)
}

fn register_claude_code_mcp(mcp: &str, dry_run: bool) {
    let add = claude_cli::mcp_add_args(mcp);
    let remove = claude_cli::mcp_remove_args();
    let Some(claude) = claude_cli::find_claude() else {
        println!(
            "  - {}, so the GlassBox MCP server was not registered with Claude Code.",
            claude_cli::CLAUDE_NOT_FOUND
        );
        println!("    To give Claude Code the GlassBox tools, run:");
        println!("      {}", claude_cli::display_command("claude", &add));
        return;
    };
    let shown = path_string(&claude);
    if dry_run {
        println!(
            "  ~ would run: {}",
            claude_cli::display_command(&shown, &claude_cli::mcp_get_args())
        );
        println!(
            "    and, unless it already runs {mcp}: {} then {}",
            claude_cli::display_command(&shown, &remove),
            claude_cli::display_command(&shown, &add)
        );
        return;
    }
    // `claude mcp get` shows the entry Claude Code would use in the folder it runs in: a local-
    // or project-scope `glassbox` there hides the user-scope one, which this install manages (and
    // which an older install may have left pointing at a binary that is gone). Asked from an empty
    // folder, it shows the user-scope entry.
    let neutral = neutral_claude_dir();
    let state =
        match claude_cli::run_claude_in(&claude, &claude_cli::mcp_get_args(), neutral.as_deref()) {
            Ok(out) if out.timed_out => {
                McpRegistration::Unknown("`claude mcp get` timed out".into())
            }
            Ok(out) if !out.success() => McpRegistration::Missing,
            Ok(out) => parse_mcp_get(&out.stdout, mcp),
            Err(e) => McpRegistration::Unknown(format!("{e:#}")),
        };
    let mut old = None;
    match &state {
        McpRegistration::Current => {
            println!(
                "  = MCP server \"glassbox\": already registered with Claude Code (user scope)"
            );
            return;
        }
        McpRegistration::Other {
            user_scope: true,
            command,
        } => {
            // `claude mcp add` refuses a name that is taken: the old registration goes first,
            // and comes back if the new one cannot be added.
            let _ = claude_cli::run_claude(&claude, &remove);
            old = command.clone();
        }
        McpRegistration::Other { .. } | McpRegistration::Missing => {}
        McpRegistration::Unknown(why) => {
            println!("  ! could not check the Claude Code registration ({why}); adding it");
        }
    }
    let failure = match claude_cli::run_claude(&claude, &add) {
        Ok(out) if out.success() => {
            println!("  + MCP server \"glassbox\" registered (user scope) via `claude mcp add`");
            return;
        }
        Ok(out) if out.timed_out => "timed out".to_string(),
        Ok(out) => format!("{}{}", out.stdout.trim(), out.stderr.trim()),
        Err(e) => format!("{e:#}"),
    };
    println!("  ! warning: `claude mcp add` failed: {failure}");
    if let Some((command, args)) = old {
        let mut restore = vec![
            "mcp".to_string(),
            "add".into(),
            "--scope".into(),
            "user".into(),
            claude_cli::MCP_NAME.into(),
            "--".into(),
            command.clone(),
        ];
        restore.extend(args);
        match claude_cli::run_claude(&claude, &restore) {
            Ok(out) if out.success() => {
                println!("    the earlier registration ({command}) was put back");
            }
            _ => println!("    the earlier registration ({command}) could not be put back"),
        }
    }
    if matches!(state, McpRegistration::Unknown(_)) {
        println!(
            "    If GlassBox was registered before, run: {}",
            claude_cli::display_command("claude", &remove)
        );
    }
    println!(
        "    Then, to give Claude Code the GlassBox tools, run: {}",
        claude_cli::display_command("claude", &add)
    );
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
        if !opts.dry_run {
            forget_choices();
        }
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
            "Codex is kept up to date once GlassBox's hooks are there"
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

    #[test]
    fn claude_mcp_get_is_read() {
        let mcp = r"C:\Program Files\GlassBox\glassbox-mcp.exe";
        let shown = |scope: &str, command: &str, args: &str| {
            format!(
                "glassbox:\n  Scope: {scope}\n  Status: Connected\n  Type: stdio\n  Command: {command}\n  Args: {args}\n  Environment:\n\nTo remove this server, run: claude mcp remove \"glassbox\" -s user\n"
            )
        };
        let user = "User config (available in all your projects)";
        assert_eq!(
            parse_mcp_get(&shown(user, mcp, ""), mcp),
            McpRegistration::Current
        );
        assert_eq!(
            parse_mcp_get(&shown(user, "/old/glassbox-mcp", ""), mcp),
            McpRegistration::Other {
                user_scope: true,
                command: Some(("/old/glassbox-mcp".into(), Vec::new()))
            }
        );
        assert_eq!(
            parse_mcp_get(
                &shown("Local config (private to you in this project)", mcp, ""),
                mcp
            ),
            McpRegistration::Other {
                user_scope: false,
                command: Some((mcp.into(), Vec::new()))
            }
        );
        assert_eq!(
            parse_mcp_get(&shown(user, mcp, "--x y"), mcp),
            McpRegistration::Other {
                user_scope: true,
                command: Some((mcp.into(), vec!["--x".into(), "y".into()]))
            }
        );
        assert_eq!(
            parse_mcp_get("", mcp),
            McpRegistration::Other {
                user_scope: true,
                command: None
            }
        );
    }
}
