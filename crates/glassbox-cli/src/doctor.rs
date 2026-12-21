//! `glassbox doctor`: checks the installation and explains how to fix what is wrong.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::bins::{self, BinDir};
use crate::claude_cli;
use crate::codex;
use crate::desktop;
use crate::hooks;
use crate::jsonfile::read_doc;
use crate::skill::{self, SkillState};

/// Severity of one check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Informational.
    Info,
    /// Fine.
    Ok,
    /// Works, but something could be better.
    Warn,
    /// Broken: `doctor` exits with 1.
    Fail,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Level::Info => "[info]",
            Level::Ok => "[ ok ]",
            Level::Warn => "[warn]",
            Level::Fail => "[FAIL]",
        }
    }
}

/// One result line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// Severity.
    pub level: Level,
    /// What was found.
    pub message: String,
}

/// Collected results plus next-step advice.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Titled groups of checks, in order.
    pub sections: Vec<(String, Vec<Check>)>,
    /// Next steps for the user, deduplicated.
    pub advice: Vec<String>,
    /// Some Claude integration (Desktop entry or extension, Code hooks, plugin or MCP) is
    /// configured.
    pub connected: bool,
}

impl Report {
    fn section(&mut self, title: &str) -> &mut Vec<Check> {
        self.sections.push((title.to_string(), Vec::new()));
        let last = self.sections.len() - 1;
        &mut self.sections[last].1
    }

    fn advise(&mut self, s: impl Into<String>) {
        let s = s.into();
        if !self.advice.contains(&s) {
            self.advice.push(s);
        }
    }

    /// True when no check failed.
    pub fn healthy(&self) -> bool {
        self.sections
            .iter()
            .flat_map(|(_, c)| c)
            .all(|c| c.level != Level::Fail)
    }

    /// Prints the report.
    pub fn print(&self) {
        for (title, checks) in &self.sections {
            println!("{title}");
            for c in checks {
                println!("  {} {}", c.level.tag(), c.message);
            }
            println!();
        }
        if self.advice.is_empty() {
            println!("Everything looks good.");
        } else {
            println!("Next steps:");
            for a in &self.advice {
                println!("  * {a}");
            }
        }
    }
}

fn check(level: Level, message: impl Into<String>) -> Check {
    Check {
        level,
        message: message.into(),
    }
}

fn path_exists(cmd: &str) -> bool {
    Path::new(cmd).is_file()
}

/// What the running app reported in [`glassbox_core::paths::app_version_file`] (`None`: no
/// file), compared with this CLI's `version`; true when it is from another release.
fn running_app_version(reported: Option<&str>, version: &str) -> (Check, bool) {
    use crate::update::parse_version;
    let reported = reported
        .and_then(|t| t.lines().next())
        .map(str::trim)
        .filter(|v| parse_version(v).is_some());
    match reported {
        Some(v) if parse_version(v) == parse_version(version) => (
            check(Level::Ok, format!("running app is version {v}")),
            false,
        ),
        Some(v) => (
            check(
                Level::Warn,
                format!(
                    "the running app is version {v}, this glassbox is {version}: it is still running from another release"
                ),
            ),
            true,
        ),
        None => (
            check(
                Level::Info,
                "the running app did not report its version (apps from GlassBox 0.3.1 and earlier do not)",
            ),
            false,
        ),
    }
}

/// Runs every check. `run_claude` controls whether `claude mcp get` is executed.
pub fn diagnose(bin_dir: &BinDir, run_claude: bool) -> Report {
    let mut r = Report::default();

    // Binaries.
    let mut missing_bins = false;
    {
        let s = r.section(&format!("Binaries ({})", bin_dir.dir().display()));
        for name in bins::ALL {
            let p = bin_dir.path(name);
            if p.is_file() {
                s.push(check(Level::Ok, name.to_string()));
            } else {
                s.push(check(
                    Level::Fail,
                    format!("{name} missing ({})", p.display()),
                ));
                missing_bins = true;
            }
        }
    }
    if missing_bins {
        r.advise(format!(
            "All five binaries must sit in one directory. {}",
            bin_dir.missing_advice()
        ));
    }
    // Versions, offline: the binaries that answer `--version` at once must match this CLI. The
    // app does too: `glassbox-app --version` prints and exits before any window or IPC code.
    {
        let mut mixed = false;
        let mut checks = Vec::new();
        for name in [bins::CLI, bins::APP, bins::HOOK, bins::PROXY] {
            let p = bin_dir.path(name);
            if !p.is_file() {
                continue;
            }
            if let Some(v) = crate::update::binary_version(&p)
                && crate::update::parse_version(&v)
                    != crate::update::parse_version(crate::update::VERSION)
            {
                mixed = true;
                checks.push(check(
                    Level::Warn,
                    format!(
                        "{name} is version {v}, this glassbox is {}: the binaries come from different releases",
                        crate::update::VERSION
                    ),
                ));
            }
        }
        checks.push(check(
            Level::Info,
            format!(
                "version {} (`glassbox update --check` asks GitHub for a newer release; GlassBox never checks by itself)",
                crate::update::VERSION
            ),
        ));
        r.sections[0].1.extend(checks);
        if mixed {
            r.advise(
                "Run the installer of one GlassBox release again so every binary (and the app) is from that release.",
            );
        }
    }

    // App.
    let running = glassbox_core::ipc::is_app_running();
    {
        let endpoint = glassbox_core::paths::ipc_endpoint().to_string();
        let s = r.section("GlassBox app");
        s.push(check(Level::Info, format!("endpoint: {endpoint}")));
        if running {
            s.push(check(Level::Ok, "app is running and accepting events"));
            let file = glassbox_core::paths::app_version_file();
            let reported = std::fs::read_to_string(file).ok();
            let (c, stale) = running_app_version(reported.as_deref(), crate::update::VERSION);
            s.push(c);
            if stale {
                r.advise(
                    "Quit the running GlassBox app and start it again (`glassbox launch`) so the app in use is the installed release.",
                );
            }
        } else {
            s.push(check(
                Level::Warn,
                "app is not running (start it with `glassbox launch`; Claude Desktop's GlassBox tools also start it on first use)",
            ));
        }
    }

    // Claude Desktop.
    let mut desktop_registered = false;
    let mut desktop_extension = false;
    let mut desktop_advice: Vec<String> = Vec::new();
    {
        let candidates = desktop::config_candidates();
        let s = r.section("Claude Desktop");
        if desktop::config_overridden() {
            s.push(check(
                Level::Info,
                format!("config overridden by {}", desktop::ENV_DESKTOP_CONFIG),
            ));
        }
        // The .mcpb extension registers the GlassBox server itself (not in mcpServers).
        let mut extensions: Vec<desktop::InstalledExtension> = Vec::new();
        for c in &candidates {
            for e in desktop::glassbox_extensions(c) {
                if !extensions.iter().any(|x| x.dir == e.dir) {
                    extensions.push(e);
                }
            }
        }
        for e in &extensions {
            if e.confirmed {
                desktop_extension = true;
                s.push(check(
                    Level::Ok,
                    format!("GlassBox extension (.mcpb) installed: {}", e.dir.display()),
                ));
            } else if e.enabled {
                // A folder Claude Desktop left behind looks the same: it may not run at all.
                s.push(check(
                    Level::Info,
                    format!(
                        "GlassBox extension (.mcpb) folder found, but Claude Desktop's settings do not confirm it is enabled and complete: {}",
                        e.dir.display()
                    ),
                ));
            } else {
                s.push(check(
                    Level::Warn,
                    format!(
                        "GlassBox extension (.mcpb) installed but disabled: {}",
                        e.dir.display()
                    ),
                ));
                desktop_advice.push(
                    "Enable the GlassBox extension in Claude Desktop (Settings -> Extensions)."
                        .into(),
                );
            }
        }
        let mut found = false;
        for c in &candidates {
            if !c.is_file() {
                let dir_note = if c.parent().is_some_and(Path::is_dir) {
                    " (directory exists, no config file yet)"
                } else {
                    ""
                };
                s.push(check(
                    Level::Info,
                    format!("{} not present{dir_note}", c.display()),
                ));
                continue;
            }
            found = true;
            match read_doc(c) {
                Err(e) => {
                    s.push(check(Level::Fail, format!("{}: {e:#}", c.display())));
                    desktop_advice.push(format!(
                        "Fix the JSON syntax of {} (Claude Desktop ignores an invalid config).",
                        c.display()
                    ));
                }
                Ok(doc) => {
                    s.push(check(Level::Info, format!("{}", c.display())));
                    // The same choice `glassbox install` makes for this config: only an
                    // extension Claude Desktop confirms it runs replaces mcpServers.glassbox.
                    let serving = desktop::serving_extension(c);
                    let confirmed_ext = serving.as_ref().is_some_and(|e| e.confirmed);
                    let unconfirmed_ext = serving.as_ref().is_some_and(|e| !e.confirmed);
                    match desktop::glassbox_command(&doc.value) {
                        None if confirmed_ext => {
                            s.push(check(
                                Level::Info,
                                "  no mcpServers.glassbox entry (the GlassBox extension provides the server)",
                            ));
                        }
                        None => {
                            s.push(check(
                                Level::Warn,
                                if unconfirmed_ext {
                                    "  GlassBox MCP server not registered (the GlassBox extension folder is not confirmed to run, so it may provide none)"
                                } else {
                                    "  GlassBox MCP server not registered"
                                },
                            ));
                            desktop_advice.push(
                                "Run `glassbox install --desktop`, then restart Claude Desktop."
                                    .into(),
                            );
                        }
                        Some(cmd) if confirmed_ext => {
                            desktop_registered |= path_exists(&cmd);
                            s.push(check(
                                Level::Warn,
                                format!(
                                    "  glassbox -> {cmd}, and the GlassBox extension is installed too: Claude Desktop lists two GlassBox servers and every tool call is shown twice"
                                ),
                            ));
                            desktop_advice.push(
                                "Keep only one GlassBox server in Claude Desktop: remove the GlassBox extension (Settings -> Extensions), or run `glassbox uninstall --desktop` to drop mcpServers.glassbox (it also unwraps wrapped servers; re-run `glassbox wrap --all` afterwards if you use them)."
                                    .into(),
                            );
                        }
                        Some(cmd) if path_exists(&cmd) => {
                            desktop_registered = true;
                            s.push(check(Level::Ok, format!("  glassbox -> {cmd}")));
                            if unconfirmed_ext {
                                s.push(check(
                                    Level::Info,
                                    "  kept as the GlassBox server: the GlassBox extension folder is not confirmed to run (if every tool call shows twice, remove the extension in Claude Desktop -> Settings -> Extensions)",
                                ));
                            }
                        }
                        Some(cmd) => {
                            s.push(check(
                                Level::Fail,
                                format!("  glassbox -> {cmd} (file does not exist)"),
                            ));
                            desktop_advice.push(
                                "Re-run `glassbox install --desktop` to point Claude Desktop at the current glassbox-mcp."
                                    .into(),
                            );
                        }
                    }
                    let wrapped: Vec<String> = desktop::list_servers(&doc.value)
                        .into_iter()
                        .filter(|sv| matches!(sv.kind, desktop::ServerKind::Wrapped { .. }))
                        .map(|sv| sv.name)
                        .collect();
                    if wrapped.is_empty() {
                        s.push(check(Level::Info, "  no wrapped servers"));
                    } else {
                        s.push(check(
                            Level::Info,
                            format!("  wrapped servers: {}", wrapped.join(", ")),
                        ));
                    }
                    for p in desktop::proxy_commands(&doc.value) {
                        if !path_exists(&p) {
                            s.push(check(
                                Level::Fail,
                                format!(
                                    "  proxy {p} does not exist: wrapped servers will fail to start"
                                ),
                            ));
                            desktop_advice.push(
                                "Run `glassbox wrap --all` (or `glassbox install --desktop`) to repoint wrapped servers at the current glassbox-proxy."
                                    .into(),
                            );
                        }
                    }
                }
            }
        }
        if !found && !desktop_extension {
            s.push(check(
                Level::Warn,
                "no Claude Desktop config found (Claude Desktop not installed, or never opened)",
            ));
        }
        if cfg!(windows) && candidates.len() > 1 {
            s.push(check(
                Level::Info,
                "Microsoft Store (MSIX) installs read the config under %LOCALAPPDATA%\\Packages\\Claude_*",
            ));
        }
    }
    for a in desktop_advice {
        r.advise(a);
    }

    // Claude Code.
    let mut hooks_ok = false;
    let mut plugins: Vec<String> = Vec::new();
    let mut code_advice: Vec<String> = Vec::new();
    {
        let s = r.section("Claude Code");
        match glassbox_core::paths::claude_code_settings_file() {
            None => s.push(check(
                Level::Warn,
                "cannot determine the Claude Code config directory",
            )),
            Some(settings) if !settings.is_file() => {
                s.push(check(
                    Level::Warn,
                    format!("{} not present: no hooks installed", settings.display()),
                ));
                code_advice
                    .push("Run `glassbox install --code` to add the Claude Code hooks.".into());
            }
            Some(settings) => match read_doc(&settings) {
                Err(e) => {
                    s.push(check(Level::Fail, format!("{}: {e:#}", settings.display())));
                    code_advice.push(format!("Fix the JSON syntax of {}.", settings.display()));
                }
                Ok(doc) => {
                    s.push(check(Level::Info, format!("{}", settings.display())));
                    plugins = hooks::enabled_glassbox_plugins(&doc.value);
                    let plugin = !plugins.is_empty();
                    if plugin {
                        s.push(check(
                            Level::Ok,
                            format!(
                                "  GlassBox plugin enabled ({}): it provides the hooks and the MCP server",
                                plugins.join(", ")
                            ),
                        ));
                        for name in [bins::HOOK, bins::MCP] {
                            if claude_cli::find_on_path(name).is_none() {
                                s.push(check(
                                    Level::Warn,
                                    format!(
                                        "  {name} is not on PATH here; the plugin runs it from PATH"
                                    ),
                                ));
                                code_advice.push(format!(
                                    "The GlassBox plugin needs the GlassBox binaries on PATH: add {} to PATH (install.ps1 -AddToPath, or install.sh), then restart Claude Code.",
                                    bin_dir.dir().display()
                                ));
                            }
                        }
                    }
                    let st = hooks::hook_status(&doc.value);
                    if st.present.is_empty() {
                        if !plugin {
                            s.push(check(Level::Warn, "  GlassBox hooks not installed"));
                            code_advice.push(
                                "Run `glassbox install --code` to add the Claude Code hooks."
                                    .into(),
                            );
                        }
                    } else if plugin {
                        s.push(check(
                            Level::Warn,
                            format!(
                                "  settings.json also has GlassBox hooks ({} events): every event is forwarded twice and appears twice in the app",
                                st.present.len()
                            ),
                        ));
                        code_advice.push(
                            "Use either the GlassBox plugin or `glassbox install --code`, not both: run `glassbox uninstall --code` to remove the settings hooks and the `claude mcp` registration (or disable the plugin)."
                                .into(),
                        );
                    } else if !st.missing.is_empty() {
                        s.push(check(
                            Level::Warn,
                            format!("  hooks missing for: {}", st.missing.join(", ")),
                        ));
                        code_advice.push(
                            "Re-run `glassbox install --code` to add the missing hooks.".into(),
                        );
                    } else {
                        s.push(check(
                            Level::Ok,
                            format!("  hooks installed for all {} events", st.present.len()),
                        ));
                    }
                    if !st.present.is_empty() {
                        s.push(check(
                            Level::Info,
                            if st.stream_text {
                                "  live assistant text: on (MessageDisplay hook)"
                            } else {
                                "  live assistant text: off (text appears at the end of each turn; `glassbox install --code --stream-text` turns it on)"
                            },
                        ));
                    }
                    let mut paths_ok = !st.commands.is_empty();
                    for c in &st.commands {
                        if path_exists(c) {
                            s.push(check(Level::Ok, format!("  hook -> {c}")));
                        } else {
                            paths_ok = false;
                            s.push(check(
                                Level::Fail,
                                format!("  hook -> {c} (file does not exist)"),
                            ));
                            code_advice.push(if plugin {
                                "Run `glassbox uninstall --code` to remove the stale settings hooks (the GlassBox plugin already provides them)."
                                    .into()
                            } else {
                                "Re-run `glassbox install --code` to repoint the hooks at the current glassbox-hook."
                                    .into()
                            });
                        }
                    }
                    if plugin {
                        s.push(check(
                            Level::Info,
                            "  /glassbox command: the GlassBox plugin provides it as /glassbox:glassbox",
                        ));
                    } else if !st.present.is_empty() {
                        check_skill(s, &mut code_advice);
                    }
                    hooks_ok = paths_ok && !st.present.is_empty();
                }
            },
        }
    }
    let plugin = !plugins.is_empty();

    // Claude Code CLI.
    let mut code_mcp = false;
    {
        let s = r.section("Claude Code CLI");
        match claude_cli::find_claude() {
            None => {
                s.push(check(Level::Info, claude_cli::CLAUDE_NOT_FOUND));
                if !plugin {
                    code_advice.push(format!(
                        "If you use Claude Code, register the GlassBox tools with: {}",
                        claude_cli::display_command(
                            "claude",
                            &claude_cli::mcp_add_args(&bins::path_string(&bin_dir.path(bins::MCP)))
                        )
                    ));
                }
            }
            Some(claude) => {
                s.push(check(Level::Ok, format!("claude: {}", claude.display())));
                if run_claude {
                    match claude_cli::run_claude(&claude, &claude_cli::mcp_get_args()) {
                        Ok(out) if out.success() => {
                            code_mcp = true;
                            let first = first_line(&out.stdout);
                            if plugin {
                                s.push(check(
                                    Level::Warn,
                                    format!(
                                        "`claude mcp get glassbox`: {first}; the GlassBox plugin adds its own server, so Claude Code has two sets of GlassBox tools"
                                    ),
                                ));
                                code_advice.push(
                                    "Use either the GlassBox plugin or `glassbox install --code`, not both: run `glassbox uninstall --code` to remove the settings hooks and the `claude mcp` registration (or disable the plugin)."
                                        .into(),
                                );
                            } else {
                                s.push(check(
                                    Level::Ok,
                                    format!("`claude mcp get glassbox`: {first}"),
                                ));
                            }
                        }
                        Ok(out) if out.timed_out => {
                            s.push(check(Level::Warn, "`claude mcp get glassbox` timed out"))
                        }
                        Ok(_) if plugin => {
                            check_plugin_mcp(&claude, s, &mut code_mcp);
                        }
                        Ok(_) => {
                            s.push(check(
                                Level::Warn,
                                "GlassBox MCP server not registered with Claude Code",
                            ));
                            code_advice.push(
                                "Run `glassbox install --code` to register the GlassBox tools with Claude Code."
                                    .into(),
                            );
                        }
                        Err(e) => s.push(check(Level::Warn, format!("cannot run claude: {e:#}"))),
                    }
                }
            }
        }
    }
    for a in code_advice {
        r.advise(a);
    }

    let codex_ok = check_codex(&mut r);

    // DeepSeek's agents.
    let dsh_ok = {
        let (checks, advice, ok) =
            crate::deepseek::dsh_checks(crate::deepseek::dsh_home().as_deref());
        r.section("DeepSeek Harness (experimental)").extend(checks);
        for a in advice {
            r.advise(a);
        }
        if let Some((checks, advice)) =
            crate::deepseek::codewhale_checks(crate::deepseek::codewhale_config().as_deref())
        {
            r.section("Codewhale").extend(checks);
            for a in advice {
                r.advise(a);
            }
        }
        ok
    };

    // Data.
    {
        let data = glassbox_core::paths::data_dir();
        let preview = glassbox_core::paths::preview_sandbox_dir();
        let s = r.section("Data");
        s.push(check(
            Level::Info,
            format!(
                "data dir: {}{}",
                data.display(),
                if data.is_dir() {
                    ""
                } else {
                    " (not created yet)"
                }
            ),
        ));
        s.push(check(
            Level::Info,
            format!("preview sandbox: {}", preview.display()),
        ));
    }

    r.connected = desktop_registered
        || desktop_extension
        || hooks_ok
        || plugin
        || code_mcp
        || codex_ok
        || dsh_ok;
    if !r.connected {
        let s = r.section("Summary");
        s.push(check(
            Level::Fail,
            "GlassBox is not connected to any Claude app",
        ));
        r.advise("Run `glassbox install` to connect Claude Desktop and Claude Code.");
    }
    if !running && r.connected {
        r.advise("Run `glassbox demo` to see the app in action.");
    }
    r
}

/// How many of GlassBox's Codex hooks are in each trust state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TrustCounts {
    trusted: usize,
    stale: usize,
    disabled: usize,
    untrusted: usize,
}

impl TrustCounts {
    fn add(&mut self, t: codex::Trust) {
        match t {
            codex::Trust::Trusted => self.trusted += 1,
            codex::Trust::Stale => self.stale += 1,
            codex::Trust::Disabled => self.disabled += 1,
            codex::Trust::Untrusted => self.untrusted += 1,
        }
    }
}

/// What doctor says of the trust of GlassBox's `present` Codex hooks: lines, each with its
/// advice. "Not trusted yet" and "trusted for an older GlassBox command line" are told apart.
fn trust_lines(c: &TrustCounts, present: usize) -> Vec<(Level, String, Option<&'static str>)> {
    let mut out = Vec::new();
    if c.disabled > 0 {
        out.push((
            Level::Warn,
            format!("  {} GlassBox hook(s) turned off in Codex", c.disabled),
            Some("Turn GlassBox's hooks back on in Codex: Settings -> Hooks (or /hooks)."),
        ));
        return out;
    }
    if c.trusted == present {
        out.push((Level::Ok, "  Codex trusts GlassBox's hooks".into(), None));
        return out;
    }
    if c.stale > 0 {
        out.push((
            Level::Warn,
            format!(
                "  Codex trusted {} GlassBox hook(s) for an older GlassBox command line: re-trust them after upgrading",
                c.stale
            ),
            Some(
                "GlassBox's hooks changed when it was upgraded or moved: open Codex -> Settings -> Hooks (or type /hooks) and trust them again.",
            ),
        ));
    }
    if c.untrusted > 0 {
        out.push((
            Level::Warn,
            format!(
                "  Codex has not trusted GlassBox's hooks yet ({}/{present} trusted)",
                c.trusted
            ),
            Some("Open Codex -> Settings -> Hooks (or type /hooks) and trust GlassBox once."),
        ));
    }
    out
}

/// The Codex section: GlassBox's hooks in `$CODEX_HOME/hooks.json`, whether Codex trusts them
/// (read only from `config.toml`; GlassBox never writes that trust), and the `$glassbox` skill.
/// Returns whether GlassBox's Codex hooks are installed.
fn check_codex(r: &mut Report) -> bool {
    let Some(home) = glassbox_core::paths::codex_home() else {
        return false;
    };
    let mut advice: Vec<String> = Vec::new();
    let s = r.section("Codex");
    if !home.is_dir() {
        s.push(check(
            Level::Info,
            format!("Codex not found ({} does not exist)", home.display()),
        ));
        return false;
    }
    let file = home.join("hooks.json");
    let doc = match read_doc(&file) {
        Ok(d) => d,
        Err(e) => {
            s.push(check(Level::Warn, format!("{}: {e:#}", file.display())));
            advice.push(
                "Fix or remove the Codex hooks file, then run `glassbox install --codex`.".into(),
            );
            for a in advice {
                r.advise(a);
            }
            return false;
        }
    };
    let (slots, commands) = codex::hook_slots(&doc.value);
    let present = slots.iter().filter(|(_, slot)| slot.is_some()).count();
    if present == 0 {
        // Codex is set up only when asked: not having it is a choice, not a problem.
        s.push(check(
            Level::Info,
            format!(
                "Codex found, GlassBox not set up for it ({}); `glassbox install --codex` shows Codex chats too",
                file.display()
            ),
        ));
    } else {
        let missing: Vec<&str> = slots
            .iter()
            .filter(|(_, slot)| slot.is_none())
            .map(|(e, _)| e.name)
            .collect();
        if missing.is_empty() {
            s.push(check(
                Level::Ok,
                format!("{present} GlassBox hooks in {}", file.display()),
            ));
        } else {
            s.push(check(
                Level::Warn,
                format!("GlassBox hooks missing for: {}", missing.join(", ")),
            ));
            advice.push("Run `glassbox install --codex` to restore the Codex hooks.".into());
        }
        for c in &commands {
            let exe = codex::command_executable(c);
            if !path_exists(exe) {
                s.push(check(Level::Fail, format!("  hook binary missing: {exe}")));
                advice.push("Run `glassbox install --codex` again to point the Codex hooks at the installed binary.".into());
            }
        }
        let config = std::fs::read_to_string(home.join("config.toml")).unwrap_or_default();
        let stale = codex::StaleTrust::load(&codex::StaleTrust::path());
        let mut counts = TrustCounts::default();
        for (event, slot) in &slots {
            let Some(slot) = slot else { continue };
            counts.add(codex::trust(&config, &file, event, *slot, &stale));
        }
        for (level, line, tip) in trust_lines(&counts, present) {
            s.push(check(level, line));
            if let Some(t) = tip {
                advice.push(t.into());
            }
        }
    }
    if let Some(path) = glassbox_core::paths::agents_skill_file() {
        match skill::skill_state_of(&path, &codex::skill_text()) {
            SkillState::Current => s.push(check(
                Level::Ok,
                format!("  $glassbox skill installed ({})", path.display()),
            )),
            SkillState::Outdated => {
                s.push(check(
                    Level::Warn,
                    "  $glassbox skill is from another GlassBox version",
                ));
                advice.push("Run `glassbox install --codex` to update the $glassbox skill.".into());
            }
            SkillState::Foreign => s.push(check(
                Level::Warn,
                format!("  {} is not GlassBox's", path.display()),
            )),
            SkillState::Missing if present > 0 => {
                s.push(check(Level::Warn, "  $glassbox skill not installed"));
                advice.push("Run `glassbox install --codex` to add the $glassbox skill.".into());
            }
            SkillState::Missing => {}
        }
    }
    for a in advice {
        r.advise(a);
    }
    present > 0
}

/// Reports the `/glassbox` skill that goes with the settings hooks.
fn check_skill(s: &mut Vec<Check>, advice: &mut Vec<String>) {
    let Some(path) = glassbox_core::paths::claude_code_skill_file() else {
        return;
    };
    match skill::skill_state(&path) {
        SkillState::Current => s.push(check(
            Level::Ok,
            format!("  /glassbox command installed ({})", path.display()),
        )),
        SkillState::Outdated => {
            s.push(check(
                Level::Warn,
                format!(
                    "  /glassbox command is from another GlassBox version ({})",
                    path.display()
                ),
            ));
            advice.push("Re-run `glassbox install --code` to update the /glassbox command.".into());
        }
        SkillState::Missing => {
            s.push(check(
                Level::Warn,
                "  /glassbox command not installed (type /glassbox on in a chat to show it in GlassBox)",
            ));
            advice.push("Run `glassbox install --code` to add the /glassbox command.".into());
        }
        SkillState::Foreign => {
            s.push(check(
                Level::Warn,
                format!(
                    "  {} is another skill named glassbox: /glassbox runs it, not GlassBox's",
                    path.display()
                ),
            ));
            advice.push(format!(
                "Rename or remove {}, then run `glassbox install --code` to add the /glassbox command.",
                path.display()
            ));
        }
    }
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("registered")
        .to_string()
}

/// Checks the GlassBox plugin's MCP server (`claude mcp get plugin:glassbox:glassbox`).
fn check_plugin_mcp(claude: &Path, s: &mut Vec<Check>, code_mcp: &mut bool) {
    let args: Vec<String> = ["mcp", "get", hooks::PLUGIN_MCP_NAME]
        .iter()
        .map(|a| a.to_string())
        .collect();
    match claude_cli::run_claude(claude, &args) {
        Ok(out) if out.success() => {
            *code_mcp = true;
            s.push(check(
                Level::Ok,
                format!(
                    "`claude mcp get {}`: {}",
                    hooks::PLUGIN_MCP_NAME,
                    first_line(&out.stdout)
                ),
            ));
        }
        Ok(out) if out.timed_out => s.push(check(
            Level::Warn,
            format!("`claude mcp get {}` timed out", hooks::PLUGIN_MCP_NAME),
        )),
        Ok(_) => s.push(check(
            Level::Warn,
            format!(
                "`claude mcp get {}` did not find the plugin's MCP server (restart Claude Code after enabling the plugin)",
                hooks::PLUGIN_MCP_NAME
            ),
        )),
        Err(e) => s.push(check(Level::Warn, format!("cannot run claude: {e:#}"))),
    }
}

/// Runs `glassbox doctor`; returns the process exit code (0 healthy, 1 otherwise).
pub fn doctor(bin_dir: Option<PathBuf>, skip_claude: bool) -> Result<i32> {
    let bin_dir = BinDir::resolve(bin_dir.as_deref())?;
    println!("GlassBox {} doctor\n", env!("CARGO_PKG_VERSION"));
    let report = diagnose(&bin_dir, !skip_claude);
    report.print();
    Ok(if report.healthy() { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(trusted: usize, stale: usize, disabled: usize, untrusted: usize) -> TrustCounts {
        TrustCounts {
            trusted,
            stale,
            disabled,
            untrusted,
        }
    }

    #[test]
    fn running_app_version_is_compared() {
        let (c, stale) = running_app_version(Some("0.3.2\n"), "0.3.2");
        assert_eq!((c.level, stale), (Level::Ok, false));
        assert!(c.message.contains("0.3.2"), "{}", c.message);

        let (c, stale) = running_app_version(Some("0.3.1\n"), "0.3.2");
        assert_eq!((c.level, stale), (Level::Warn, true));
        assert!(
            c.message.contains("0.3.1") && c.message.contains("0.3.2"),
            "{}",
            c.message
        );

        // Missing or unreadable: unknown, never a false alarm.
        for reported in [None, Some(""), Some("garbage\n")] {
            let (c, stale) = running_app_version(reported, "0.3.2");
            assert_eq!((c.level, stale), (Level::Info, false), "{reported:?}");
        }
    }

    #[test]
    fn codex_trust_tells_not_yet_from_an_older_command_line() {
        let all = trust_lines(&counts(9, 0, 0, 0), 9);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, Level::Ok);

        let not_yet = trust_lines(&counts(0, 0, 0, 9), 9);
        assert_eq!(not_yet.len(), 1);
        assert!(
            not_yet[0]
                .1
                .contains("not trusted GlassBox's hooks yet (0/9")
        );
        assert!(
            not_yet[0]
                .2
                .is_some_and(|a| a.contains("trust GlassBox once"))
        );

        let older = trust_lines(&counts(0, 9, 0, 0), 9);
        assert_eq!(older.len(), 1);
        assert_eq!(older[0].0, Level::Warn);
        assert!(older[0].1.contains("older GlassBox command line"));
        assert!(older[0].1.contains("re-trust"));
        assert!(older[0].2.is_some_and(|a| a.contains("trust them again")));

        // Some of each: both are said.
        let both = trust_lines(&counts(2, 5, 0, 2), 9);
        assert_eq!(both.len(), 2);
        assert!(both[0].1.contains("older"));
        assert!(both[1].1.contains("(2/9 trusted)"));

        // Turned off wins.
        let off = trust_lines(&counts(0, 3, 1, 5), 9);
        assert_eq!(off.len(), 1);
        assert!(off[0].1.contains("turned off"));
    }
}
