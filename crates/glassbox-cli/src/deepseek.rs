//! `glassbox install --dsh` / `--codewhale` and their uninstall and doctor checks: connecting
//! DeepSeek's agents to `glassbox-hook`.
//!
//! # DeepSeek Harness (`dsh`, experimental)
//!
//! dsh runs Claude Code command hooks through its hook bridge plugin
//! (`@deepseek-ai/dsh-hooks-claude-code`), pointed at one hooks file by its `configPath`.
//! `install --dsh` writes, under `$DSH_HOME` (default `~/.dsh`), in a `glassbox` folder:
//!
//! * `hooks.json`: Claude Code-style hooks for the seven events the bridge supports, each running
//!   `glassbox-hook --client dsh` (shell form: the bridge runs only that);
//! * `glassbox.patch.yml`: a profile patch that mounts the bridge with that `configPath`.
//!
//! It then prints the two commands the user runs (GlassBox never runs dsh): add the bridge plugin
//! to a profile, and boot that profile with the patch. Uninstall removes both files (only when
//! they are GlassBox's) and prints how to remove the plugin.
//!
//! # Codewhale (stretch goal)
//!
//! Only on an explicit `install --codewhale`: `[[hooks.hooks]]` entries are appended to
//! `~/.codewhale/config.toml` (edited with `toml_edit`, so comments and everything else stay as
//! they are), one per event in [`CODEWHALE_EVENTS`], each running
//! `glassbox-hook --client codewhale --event <name>`. All but `message_submit` run in the
//! background. Uninstall removes exactly those entries.

use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use glassbox_core::deepseek::CODEWHALE_EVENTS;
use serde_json::{Value, json};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};

use crate::bins::{self, BinDir};
use crate::doctor::{Check, Level};
use crate::install::report_edit;
use crate::jsonfile::{
    EditOutcome, MAX_BACKUPS, MAX_CONFIG_BYTES, backup_file, edit_json_file, prune_backups,
    read_doc, unified_diff, write_atomic,
};

/// Environment variable naming DeepSeek Harness's home directory (default `~/.dsh`).
pub const ENV_DSH_HOME: &str = "DSH_HOME";

/// Environment variable naming Codewhale's config file instead of `~/.codewhale/config.toml`
/// (for tests: on Windows the home directory does not follow `USERPROFILE`).
pub const ENV_CODEWHALE_CONFIG: &str = "GLASSBOX_CODEWHALE_CONFIG";

/// The dsh plugin that runs Claude Code command hooks.
pub const DSH_BRIDGE: &str = "@deepseek-ai/dsh-hooks-claude-code";

/// The dsh profile the printed commands use (its browser UI, `dsh web`).
pub const DSH_PROFILE: &str = "web";

/// GlassBox's folder under `$DSH_HOME`.
const DSH_DIR: &str = "glassbox";
/// The hooks file in [`DSH_DIR`].
const DSH_HOOKS_FILE: &str = "hooks.json";
/// The profile patch in [`DSH_DIR`].
const DSH_PATCH_FILE: &str = "glassbox.patch.yml";
/// First line of the profile patch GlassBox writes (how uninstall knows it).
const DSH_PATCH_MARKER: &str = "# GlassBox: written by `glassbox install --dsh`";

/// The Claude Code hook events dsh's bridge supports, with whether GlassBox gives them a
/// matcher (tool events: every tool).
pub const DSH_EVENTS: [(&str, bool); 7] = [
    ("SessionStart", false),
    ("UserPromptSubmit", false),
    ("PreToolUse", true),
    ("PostToolUse", true),
    ("Stop", false),
    ("SubagentStart", false),
    ("SubagentStop", false),
];

/// Per-hook timeout in the dsh hooks file, in seconds. Every event but `/glassbox on` returns in
/// milliseconds; `/glassbox on` with the app closed starts it and may wait twice
/// [`glassbox_core::launch::APP_START_TIMEOUT`] (for it to listen, then for it to take the
/// event). The timeout must outlast that: a hook the bridge kills is a non-blocking failure, so
/// the prompt would go to the model instead of being dropped.
const DSH_TIMEOUT_SECS: u64 = 10;

/// Codewhale's per-hook timeout, in seconds (as [`DSH_TIMEOUT_SECS`]: a timed-out
/// `message_submit` hook lets the prompt through). A `[hooks] default_timeout_secs` the user set
/// replaces it.
const CODEWHALE_TIMEOUT_SECS: i64 = 10;

/// Prefix of the `name` of GlassBox's Codewhale hooks.
const CODEWHALE_NAME_PREFIX: &str = "glassbox:";

// -------------------------------------------------------------------------------------------------
// Paths and commands
// -------------------------------------------------------------------------------------------------

/// DeepSeek Harness's home: `$DSH_HOME`, else `~/.dsh`.
pub fn dsh_home() -> Option<PathBuf> {
    std::env::var_os(ENV_DSH_HOME)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| glassbox_core::paths::home_dir().map(|h| h.join(".dsh")))
}

/// The hooks file and the profile patch GlassBox keeps under the dsh home `home`.
pub fn dsh_files(home: &Path) -> (PathBuf, PathBuf) {
    let dir = home.join(DSH_DIR);
    (dir.join(DSH_HOOKS_FILE), dir.join(DSH_PATCH_FILE))
}

/// Codewhale's config file: `$GLASSBOX_CODEWHALE_CONFIG`, else `~/.codewhale/config.toml`.
pub fn codewhale_config() -> Option<PathBuf> {
    std::env::var_os(ENV_CODEWHALE_CONFIG)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            glassbox_core::paths::home_dir().map(|h| h.join(".codewhale").join("config.toml"))
        })
}

/// A shell command line running `program` with `args` (the agents run it with `cmd /C` on
/// Windows, `sh -c` elsewhere): the program quoted only when it has to be.
pub fn shell_command(program: &str, args: &[&str]) -> String {
    shell_command_for(program, args, cfg!(windows))
}

/// [`shell_command`] for `cmd /C` (`windows`) or `sh -c`. A bare path (letters, digits and
/// `/ : . _ - + ~`, plus `\` on Windows; not starting with `~` elsewhere) survives both
/// shells as it is. Anything else goes in double quotes, except a Unix path that double quotes
/// would not keep as it is (one with `"`, `$`, `` ` `` or `\`), which goes in single quotes, as
/// Codex's hook command does. (Windows paths cannot hold `"`.)
fn shell_command_for(program: &str, args: &[&str], windows: bool) -> String {
    let plain = !program.is_empty()
        && (windows || !program.starts_with('~'))
        && program
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/:._-+~".contains(c) || (windows && c == '\\'));
    let mut out = if plain {
        program.to_string()
    } else if windows || !program.contains(['"', '$', '`', '\\']) {
        format!("\"{program}\"")
    } else {
        format!("'{}'", program.replace('\'', "'\\''"))
    };
    for a in args {
        out.push(' ');
        out.push_str(a);
    }
    out
}

/// What makes `cmd /C`, given a line as it is, drop the quotes around its first word: any of
/// these between them (its "special characters" rule: it then strips the line's first and last
/// quote instead of keeping both).
const CMD_SPECIAL: [char; 8] = ['&', '<', '>', '(', ')', '@', '^', '|'];

/// [`shell_command`] for an agent that hands the line to `cmd /C` as it is, without quotes of its
/// own: Codewhale runs `cmd /C <line>`. (Codex runs `cmd /C "<line>"`, and Node's shell
/// `cmd /d /s /c "<line>"`: cmd strips their pair and keeps the program's quotes, so for them
/// [`shell_command`] is right as it is.) On Windows, a program whose quotes would hold a
/// character in [`CMD_SPECIAL`] (a profile folder such as `C:\Users\Sam (Work)`) gets the whole
/// line in one more pair of quotes, which cmd strips, keeping the program's own. Any other line
/// is [`shell_command`]'s, unchanged.
pub fn raw_cmd_command(program: &str, args: &[&str]) -> String {
    raw_cmd_command_for(program, args, cfg!(windows))
}

/// [`raw_cmd_command`] for Windows (`windows`) or not.
fn raw_cmd_command_for(program: &str, args: &[&str], windows: bool) -> String {
    let line = shell_command_for(program, args, windows);
    if windows && program.contains(CMD_SPECIAL) {
        format!("\"{line}\"")
    } else {
        line
    }
}

/// The program a hook command line runs (undoes [`shell_command`] and [`raw_cmd_command`]).
pub fn program_of(command: &str) -> Cow<'_, str> {
    let c = command.trim();
    let c = c
        .strip_prefix("\"\"")
        .map_or(c, |rest| &c[c.len() - rest.len() - 1..]);
    if let Some(rest) = c.strip_prefix('"') {
        return Cow::Borrowed(rest.split('"').next().unwrap_or(""));
    }
    if let Some(rest) = c.strip_prefix('\'') {
        return Cow::Owned(single_quoted(rest));
    }
    Cow::Borrowed(c.split(" --").next().unwrap_or(c).trim())
}

/// The word a single-quoted shell string starting at `rest` (just after its opening quote)
/// stands for: up to the closing quote, with each `'\''` (close, escaped quote, reopen) read as
/// one `'`.
fn single_quoted(rest: &str) -> String {
    let mut out = String::new();
    let mut rest = rest;
    while let Some(i) = rest.find('\'') {
        out.push_str(&rest[..i]);
        match rest[i + 1..].strip_prefix("\\''") {
            Some(more) => {
                out.push('\'');
                rest = more;
            }
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Whether a hook command line is GlassBox's for `client`.
fn is_glassbox_command(command: &str, client: &str) -> bool {
    bins::command_is(&program_of(command), bins::HOOK)
        && command.contains(&format!("--client {client}"))
}

// -------------------------------------------------------------------------------------------------
// DeepSeek Harness
// -------------------------------------------------------------------------------------------------

/// The dsh hooks file running `hook` (see the module docs).
pub fn dsh_hooks(hook: &str) -> Value {
    let command = shell_command(hook, &["--client", "dsh"]);
    let mut hooks = serde_json::Map::new();
    for (event, matcher) in DSH_EVENTS {
        let handler = json!({"type": "command", "command": command, "timeout": DSH_TIMEOUT_SECS});
        let group = if matcher {
            json!({"matcher": "*", "hooks": [handler]})
        } else {
            json!({"hooks": [handler]})
        };
        hooks.insert(event.into(), json!([group]));
    }
    json!({ "hooks": hooks })
}

/// The dsh profile patch mounting the hook bridge with `hooks_file` as its `configPath`.
pub fn dsh_patch(hooks_file: &Path) -> String {
    let path = hooks_file.to_string_lossy().replace('\'', "''");
    format!(
        "{DSH_PATCH_MARKER}; `glassbox uninstall --dsh` removes it.\n\
         # Mounts DeepSeek Harness's Claude Code hook bridge with GlassBox's hooks.\n\
         - insert:\n    - id: glassbox-hooks\n      name: '{DSH_BRIDGE}'\n      config:\n        \
         configPath: '{path}'\n        defaultTimeoutMs: {}\n",
        DSH_TIMEOUT_SECS * 1000
    )
}

/// The commands the user runs after `install --dsh` (GlassBox never runs dsh itself).
pub fn dsh_commands(patch: &Path) -> [String; 2] {
    [
        format!("dsh plugin --profile {DSH_PROFILE} add {DSH_BRIDGE}"),
        format!("dsh {DSH_PROFILE} --patch \"{}\"", patch.display()),
    ]
}

/// Writes the dsh hooks file and profile patch under `home` for `hook`; returns whether anything
/// changed (or would, in a dry run).
pub fn install_dsh(home: &Path, hook: &str, dry_run: bool) -> Result<bool> {
    let (hooks_file, patch_file) = dsh_files(home);
    let hooks = dsh_hooks(hook);
    let (outcome, ()) = edit_json_file(&hooks_file, dry_run, |v| {
        *v = hooks;
        Ok(())
    })?;
    let mut changed = report_edit("dsh hooks", &hooks_file, &outcome);
    let patch = dsh_patch(&hooks_file);
    let outcome = edit_text_file(&patch_file, dry_run, |_| Ok(Some(patch)))?;
    changed |= report_edit("dsh profile patch", &patch_file, &outcome);
    Ok(changed)
}

/// Removes GlassBox's dsh files under `home` (each only when it is GlassBox's), and the folder
/// when that leaves it empty. Returns how many files were (or would be) removed.
pub fn uninstall_dsh(home: &Path, dry_run: bool) -> Result<usize> {
    let (hooks_file, patch_file) = dsh_files(home);
    let mut removed = 0;
    if hooks_file.is_file() {
        if dsh_hook_commands(&hooks_file)?
            .iter()
            .all(|c| is_glassbox_command(c, "dsh"))
        {
            remove_file(&hooks_file, dry_run)?;
            removed += 1;
        } else {
            println!(
                "  = {} has hooks that are not GlassBox's; left as it is",
                hooks_file.display()
            );
        }
    }
    if patch_file.is_file() {
        let text = fs::read_to_string(&patch_file)
            .with_context(|| format!("cannot read {}", patch_file.display()))?;
        if text.starts_with(DSH_PATCH_MARKER) {
            remove_file(&patch_file, dry_run)?;
            removed += 1;
        } else {
            println!(
                "  = {} is not GlassBox's; left as it is",
                patch_file.display()
            );
        }
    }
    if !dry_run && let Some(dir) = hooks_file.parent() {
        // Only an empty folder goes (backups of edited files stay).
        let _ = fs::remove_dir(dir);
    }
    Ok(removed)
}

fn remove_file(path: &Path, dry_run: bool) -> Result<()> {
    if dry_run {
        println!("  ~ would remove {}", path.display());
        return Ok(());
    }
    fs::remove_file(path).with_context(|| format!("cannot remove {}", path.display()))?;
    println!("  + removed {}", path.display());
    Ok(())
}

/// The commands of every handler in a Claude-style hooks file.
fn dsh_hook_commands(hooks_file: &Path) -> Result<Vec<String>> {
    let doc = read_doc(hooks_file)?;
    let mut out = Vec::new();
    let events = doc
        .value
        .get("hooks")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|o| o.values());
    for groups in events.filter_map(Value::as_array) {
        for handlers in groups
            .iter()
            .filter_map(|g| g.get("hooks").and_then(Value::as_array))
        {
            out.extend(
                handlers
                    .iter()
                    .filter_map(|h| h.get("command").and_then(Value::as_str))
                    .map(str::to_string),
            );
        }
    }
    Ok(out)
}

/// The doctor's "DeepSeek Harness" checks for the dsh home `home`, with advice; the bool is true
/// when the hooks are installed and point at a `glassbox-hook` that exists.
pub fn dsh_checks(home: Option<&Path>) -> (Vec<Check>, Vec<String>, bool) {
    let mut checks = Vec::new();
    let mut advice = Vec::new();
    let check = |level, message: String| Check { level, message };
    let Some(home) = home else {
        checks.push(check(
            Level::Info,
            "cannot determine the dsh home directory".into(),
        ));
        return (checks, advice, false);
    };
    let (hooks_file, patch_file) = dsh_files(home);
    if !hooks_file.is_file() {
        checks.push(check(
            Level::Info,
            format!(
                "not connected (experimental; `glassbox install --dsh` writes {})",
                hooks_file.display()
            ),
        ));
        return (checks, advice, false);
    }
    let mut ok = false;
    match dsh_hook_commands(&hooks_file) {
        Err(e) => {
            checks.push(check(
                Level::Fail,
                format!("{}: {e:#}", hooks_file.display()),
            ));
            advice.push("Re-run `glassbox install --dsh` to rewrite the dsh hooks file.".into());
        }
        Ok(commands) => {
            let ours: Vec<&String> = commands
                .iter()
                .filter(|c| is_glassbox_command(c, "dsh"))
                .collect();
            let events = DSH_EVENTS.len();
            if ours.len() < events {
                checks.push(check(
                    Level::Warn,
                    format!("{}: {} of {events} hooks", hooks_file.display(), ours.len()),
                ));
                advice.push("Re-run `glassbox install --dsh` to add the missing dsh hooks.".into());
            } else {
                checks.push(check(
                    Level::Ok,
                    format!("hooks for all {events} events: {}", hooks_file.display()),
                ));
            }
            let program = ours.first().map(|c| program_of(c).to_string());
            match program {
                Some(p) if Path::new(&p).is_file() => {
                    ok = ours.len() == events;
                    checks.push(check(Level::Ok, format!("hook -> {p}")));
                }
                Some(p) => {
                    checks.push(check(
                        Level::Fail,
                        format!("hook -> {p} (file does not exist)"),
                    ));
                    advice.push(
                        "Re-run `glassbox install --dsh` to point dsh at the current glassbox-hook."
                            .into(),
                    );
                }
                None => {}
            }
        }
    }
    if patch_file.is_file() {
        checks.push(check(
            Level::Ok,
            format!("profile patch: {}", patch_file.display()),
        ));
        let [plugin, boot] = dsh_commands(&patch_file);
        checks.push(check(
            Level::Info,
            format!("dsh loads it only when started with: {boot} (after: {plugin})"),
        ));
    } else {
        checks.push(check(
            Level::Warn,
            format!("profile patch missing: {}", patch_file.display()),
        ));
        advice.push("Re-run `glassbox install --dsh` to write the dsh profile patch.".into());
    }
    if !provider_turned_on("deepseek_harness") {
        checks.push(check(
            Level::Warn,
            "GlassBox drops DeepSeek Harness chats: deepseek_harness is not true under [providers] in config.toml".into(),
        ));
        advice.push(format!(
            "Set deepseek_harness = true under [providers] in {} to show DeepSeek Harness chats.",
            glassbox_core::paths::app_config_file().display()
        ));
    }
    (checks, advice, ok)
}

/// Whether `[providers] <key> = true` in GlassBox's own `config.toml` (missing or unreadable:
/// false, the default of the DeepSeek agents).
fn provider_turned_on(key: &str) -> bool {
    let path = glassbox_core::paths::app_config_file();
    let Some(text) = fs::metadata(&path)
        .ok()
        .filter(|m| m.len() <= 256 * 1024)
        .and_then(|_| fs::read_to_string(&path).ok())
    else {
        return false;
    };
    text.parse::<DocumentMut>()
        .ok()
        .and_then(|d| d.get("providers")?.get(key)?.as_bool())
        .unwrap_or(false)
}

// -------------------------------------------------------------------------------------------------
// Codewhale
// -------------------------------------------------------------------------------------------------

/// Whether a `[[hooks.hooks]]` entry is GlassBox's.
fn is_glassbox_codewhale_hook(t: &Table) -> bool {
    t.get("command")
        .and_then(Item::as_str)
        .is_some_and(|c| is_glassbox_command(c, "codewhale"))
}

/// The `[hooks]` table of a Codewhale config, created (implicit: no header, nothing but the
/// entries) when absent; an error when the key holds something else (GlassBox never overwrites a
/// value of an unexpected type).
fn hooks_table(doc: &mut DocumentMut) -> Result<&mut Table> {
    if doc.get("hooks").is_none() {
        let mut t = Table::new();
        t.set_implicit(true);
        doc["hooks"] = Item::Table(t);
    }
    match doc.get_mut("hooks").and_then(Item::as_table_mut) {
        Some(t) => Ok(t),
        None => bail!("`hooks` in the Codewhale config is not a table; refusing to edit it"),
    }
}

/// Adds GlassBox's hooks running `hook` to the Codewhale config `text` (replacing GlassBox's
/// earlier ones). Returns the new text and Codewhale's global hook switch (`[hooks] enabled`)
/// as the user set it, `None` when unset: GlassBox never changes it, since it turns the user's
/// other hooks on or off too.
pub fn add_codewhale_hooks(text: &str, hook: &str) -> Result<(String, Option<bool>)> {
    let mut doc: DocumentMut = text.parse().context("not valid TOML")?;
    let table = hooks_table(&mut doc)?;
    let enabled = table.get("enabled").and_then(Item::as_bool);
    if table.get("hooks").is_none() {
        table["hooks"] = Item::ArrayOfTables(ArrayOfTables::new());
    }
    let Some(list) = table
        .get_mut("hooks")
        .and_then(Item::as_array_of_tables_mut)
    else {
        bail!("`hooks.hooks` in the Codewhale config is not a list of tables; refusing to edit it");
    };
    list.retain(|t| !is_glassbox_codewhale_hook(t));
    for (event, foreground) in CODEWHALE_EVENTS {
        let mut t = Table::new();
        t["name"] = value(format!("{CODEWHALE_NAME_PREFIX}{event}"));
        t["event"] = value(event);
        t["command"] = value(raw_cmd_command(
            hook,
            &["--client", "codewhale", "--event", event],
        ));
        t["background"] = value(!foreground);
        t["timeout_secs"] = value(CODEWHALE_TIMEOUT_SECS);
        list.push(t);
    }
    Ok((doc.to_string(), enabled))
}

/// Removes GlassBox's hooks from the Codewhale config `text` (and the list, when that empties
/// it, and the `hooks` table, when GlassBox created it and it is left empty). Returns the new
/// text and how many were removed.
pub fn remove_codewhale_hooks(text: &str) -> Result<(String, usize)> {
    let mut doc: DocumentMut = text.parse().context("not valid TOML")?;
    let Some(table) = doc.get_mut("hooks").and_then(Item::as_table_mut) else {
        return Ok((text.to_string(), 0));
    };
    let Some(list) = table
        .get_mut("hooks")
        .and_then(Item::as_array_of_tables_mut)
    else {
        return Ok((text.to_string(), 0));
    };
    let before = list.len();
    list.retain(|t| !is_glassbox_codewhale_hook(t));
    let removed = before - list.len();
    if removed == 0 {
        return Ok((text.to_string(), 0));
    }
    if list.is_empty() {
        table.remove("hooks");
        if table.is_empty() && table.is_implicit() {
            doc.remove("hooks");
        }
    }
    Ok((doc.to_string(), removed))
}

/// How many of GlassBox's hooks the Codewhale config `text` has.
pub fn codewhale_hook_count(text: &str) -> usize {
    text.parse::<DocumentMut>()
        .ok()
        .and_then(|d| {
            d.get("hooks")?
                .get("hooks")?
                .as_array_of_tables()
                .map(|l| l.iter().filter(|t| is_glassbox_codewhale_hook(t)).count())
        })
        .unwrap_or(0)
}

/// Reads a config text file for editing: missing is empty; too large or not UTF-8 is an error.
fn read_text(path: &Path) -> Result<Option<String>> {
    match fs::metadata(path) {
        Ok(meta) if !meta.is_file() => bail!("{} is not a regular file", path.display()),
        Ok(meta) if meta.len() > MAX_CONFIG_BYTES => {
            bail!("{} is too large; refusing to edit it", path.display())
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| anyhow::anyhow!("{} is not UTF-8 text", path.display()))
}

/// Edits a text file: `edit` gets its text (empty when missing) and returns the new text, or
/// `None` for no change. Written atomically with a backup of the original, as JSON configs are.
fn edit_text_file(
    path: &Path,
    dry_run: bool,
    edit: impl FnOnce(&str) -> Result<Option<String>>,
) -> Result<EditOutcome> {
    let old = read_text(path)?;
    let existed = old.is_some();
    let old = old.unwrap_or_default();
    let new = match edit(&old)? {
        Some(new) if new != old || !existed => new,
        _ => return Ok(EditOutcome::Unchanged),
    };
    let diff = unified_diff(path, &old, &new);
    if dry_run {
        return Ok(EditOutcome::WouldChange { diff });
    }
    let backup = if existed {
        Some(backup_file(path)?)
    } else {
        None
    };
    write_atomic(path, new.as_bytes())?;
    prune_backups(path, MAX_BACKUPS);
    Ok(EditOutcome::Written { diff, backup })
}

/// Adds GlassBox's hooks running `hook` to the Codewhale config at `path`.
pub fn install_codewhale(path: &Path, hook: &str, dry_run: bool) -> Result<bool> {
    let mut enabled = None;
    let outcome = edit_text_file(path, dry_run, |text| {
        let (new, on) = add_codewhale_hooks(text, hook)
            .with_context(|| format!("{} could not be edited", path.display()))?;
        enabled = on;
        Ok(Some(new))
    })?;
    let changed = report_edit("Codewhale hooks", path, &outcome);
    match enabled {
        Some(true) => {}
        Some(false) => println!(
            "  ! Codewhale's hooks are switched off ([hooks] enabled = false in {}); GlassBox's run once you turn them on",
            path.display()
        ),
        None => println!(
            "  ! Codewhale's global hook switch is not set in {}; if `/hooks` in Codewhale shows hooks off, set enabled = true under [hooks] (it turns on all your hooks)",
            path.display()
        ),
    }
    Ok(changed)
}

/// Removes GlassBox's hooks from the Codewhale config at `path`; returns how many.
pub fn uninstall_codewhale(path: &Path, dry_run: bool) -> Result<usize> {
    let mut removed = 0;
    let outcome = edit_text_file(path, dry_run, |text| {
        if text.is_empty() {
            return Ok(None);
        }
        let (new, n) = remove_codewhale_hooks(text)
            .with_context(|| format!("{} could not be edited", path.display()))?;
        removed = n;
        Ok((n > 0).then_some(new))
    })?;
    report_edit(&format!("{removed} Codewhale hook(s)"), path, &outcome);
    Ok(removed)
}

/// The doctor's "Codewhale" checks: shown only when GlassBox's hooks are in its config.
pub fn codewhale_checks(path: Option<&Path>) -> Option<(Vec<Check>, Vec<String>)> {
    let path = path?;
    let text = read_text(path).ok().flatten()?;
    let n = codewhale_hook_count(&text);
    if n == 0 {
        return None;
    }
    let mut checks = vec![Check {
        level: if n == CODEWHALE_EVENTS.len() {
            Level::Ok
        } else {
            Level::Warn
        },
        message: format!(
            "{n} of {} GlassBox hooks in {}",
            CODEWHALE_EVENTS.len(),
            path.display()
        ),
    }];
    let mut advice = Vec::new();
    if !provider_turned_on("codewhale") {
        checks.push(Check {
            level: Level::Warn,
            message: "GlassBox drops Codewhale chats: codewhale is not true under [providers] in config.toml".into(),
        });
        advice.push(format!(
            "Set codewhale = true under [providers] in {} to show Codewhale chats.",
            glassbox_core::paths::app_config_file().display()
        ));
    }
    Some((checks, advice))
}

// -------------------------------------------------------------------------------------------------
// Commands
// -------------------------------------------------------------------------------------------------

/// `glassbox install --dsh` / `--codewhale`.
pub fn install(bin_dir: Option<&Path>, dsh: bool, codewhale: bool, dry_run: bool) -> Result<()> {
    let bin_dir = BinDir::resolve(bin_dir)?;
    let hook = match bin_dir.require(bins::HOOK) {
        Ok(p) => bins::path_string(&p),
        Err(e) if dry_run => {
            println!("  ! warning: {e}");
            bins::path_string(&bin_dir.path(bins::HOOK))
        }
        Err(e) => return Err(e),
    };
    let config = glassbox_core::paths::app_config_file();
    if dsh {
        println!("DeepSeek Harness (experimental)");
        let Some(home) = dsh_home() else {
            bail!("cannot determine the dsh home directory; set {ENV_DSH_HOME}");
        };
        install_dsh(&home, &hook, dry_run)?;
        let (_, patch) = dsh_files(&home);
        let [plugin, boot] = dsh_commands(&patch);
        println!("  Then run these yourself (GlassBox does not run dsh):");
        println!("      {plugin}");
        println!("      {boot}");
        println!(
            "  Set deepseek_harness = true under [providers] in {}, then type /glassbox on in a dsh chat.",
            config.display()
        );
    }
    if codewhale {
        println!("Codewhale");
        let Some(path) = codewhale_config() else {
            bail!("cannot determine the home directory");
        };
        install_codewhale(&path, &hook, dry_run)?;
        println!(
            "  Set codewhale = true under [providers] in {}, then type /glassbox on in a Codewhale chat.",
            config.display()
        );
    }
    if dry_run {
        println!("\nDry run: nothing was changed.");
    }
    Ok(())
}

/// `glassbox uninstall --dsh` / `--codewhale`.
pub fn uninstall(dsh: bool, codewhale: bool, dry_run: bool) -> Result<()> {
    disconnect(dsh, codewhale, dry_run)?;
    if dry_run {
        println!("\nDry run: nothing was changed.");
    }
    Ok(())
}

/// Which of DeepSeek's agents GlassBox connected: dsh when GlassBox's folder under the dsh home
/// holds one of its files, Codewhale when its config has GlassBox's hook entries.
pub fn connected(dsh_home: Option<&Path>, codewhale_config: Option<&Path>) -> (bool, bool) {
    let dsh = dsh_home.is_some_and(|home| {
        let (hooks, patch) = dsh_files(home);
        hooks.is_file() || patch.is_file()
    });
    let codewhale = codewhale_config
        .and_then(|p| read_text(p).ok().flatten())
        .is_some_and(|text| codewhale_hook_count(&text) > 0);
    (dsh, codewhale)
}

/// The part of a plain `glassbox uninstall` for DeepSeek's agents: disconnects each one
/// GlassBox connected ([`connected`]; only GlassBox's own files and entries go, as with
/// `--dsh` / `--codewhale`), and prints nothing for the others.
pub fn uninstall_connected(dry_run: bool) -> Result<()> {
    let (dsh, codewhale) = connected(dsh_home().as_deref(), codewhale_config().as_deref());
    if !(dsh || codewhale) {
        return Ok(());
    }
    let done = disconnect(dsh, codewhale, dry_run);
    if let Err(e) = &done {
        println!("  x {e:#}");
    }
    println!();
    done
}

/// Removes GlassBox's dsh files and / or Codewhale hooks.
fn disconnect(dsh: bool, codewhale: bool, dry_run: bool) -> Result<()> {
    if dsh {
        println!("DeepSeek Harness");
        match dsh_home() {
            Some(home) => {
                if uninstall_dsh(&home, dry_run)? == 0 {
                    println!("  - no GlassBox files under {}", home.display());
                }
                println!(
                    "  To remove the hook bridge too, run: dsh plugin --profile {DSH_PROFILE} remove {DSH_BRIDGE}"
                );
            }
            None => println!("  - cannot determine the dsh home directory; nothing to do."),
        }
    }
    if codewhale {
        println!("Codewhale");
        match codewhale_config() {
            Some(path) if path.is_file() => {
                uninstall_codewhale(&path, dry_run)?;
            }
            _ => println!("  - no Codewhale config; no hooks to remove."),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An install path that needs no quoting on this OS (a `\\` would need it under `sh -c`).
    #[cfg(windows)]
    const HOOK: &str = r"C:\Users\x\AppData\Local\GlassBox\bin\glassbox-hook.exe";
    #[cfg(not(windows))]
    const HOOK: &str = "/home/x/.local/share/glassbox/bin/glassbox-hook";

    #[test]
    fn commands_quote_only_what_needs_it() {
        assert_eq!(
            shell_command(HOOK, &["--client", "dsh"]),
            format!("{HOOK} --client dsh")
        );
        assert_eq!(
            shell_command("/opt/glass box/glassbox-hook", &["--client", "dsh"]),
            "\"/opt/glass box/glassbox-hook\" --client dsh"
        );
        for c in [
            format!("{HOOK} --client dsh"),
            "\"/opt/glass box/glassbox-hook\" --client dsh".to_string(),
        ] {
            assert!(is_glassbox_command(&c, "dsh"), "{c}");
            assert!(!is_glassbox_command(&c, "codewhale"), "{c}");
        }
        assert_eq!(program_of(&format!("{HOOK} --client dsh")), HOOK);
        assert!(!is_glassbox_command("other-hook --client dsh", "dsh"));
    }

    /// `sh -c` must get the path back as it is: `$`, `` ` ``, `\` and `"` are not safe in double
    /// quotes or bare, so such a Unix path goes in single quotes (as Codex's hook command does).
    #[test]
    fn unix_commands_survive_the_shell() {
        let cmd = |p: &str| shell_command_for(p, &["--client", "dsh"], false);
        assert_eq!(
            cmd("/usr/local/bin/glassbox-hook"),
            "/usr/local/bin/glassbox-hook --client dsh"
        );
        assert_eq!(
            cmd("/opt/glass box/glassbox-hook"),
            "\"/opt/glass box/glassbox-hook\" --client dsh"
        );
        assert_eq!(
            cmd("/home/me/$tools/glassbox-hook"),
            "'/home/me/$tools/glassbox-hook' --client dsh"
        );
        assert_eq!(
            cmd(r"/opt/a\b/glassbox-hook"),
            r"'/opt/a\b/glassbox-hook' --client dsh"
        );
        assert_eq!(
            cmd("/opt/it's \"x\"/glassbox-hook"),
            r#"'/opt/it'\''s "x"/glassbox-hook' --client dsh"#
        );
        assert_eq!(
            cmd("~/bin/glassbox-hook"),
            "\"~/bin/glassbox-hook\" --client dsh"
        );
        for path in [
            "/usr/local/bin/glassbox-hook",
            "/opt/glass box/glassbox-hook",
            "/home/me/$tools/glassbox-hook",
            r"/opt/a\b/glassbox-hook",
            "/opt/it's \"x\"/glassbox-hook",
            "/a/`b`/glassbox-hook",
        ] {
            let c = cmd(path);
            assert_eq!(program_of(&c), path, "{c}");
            assert!(is_glassbox_command(&c, "dsh"), "{c}");
        }
        // Windows keeps backslashes bare and quotes with double quotes.
        assert_eq!(
            shell_command_for(HOOK, &["--client", "dsh"], true),
            format!("{HOOK} --client dsh")
        );
        assert_eq!(
            shell_command_for(r"C:\Program Files\GlassBox\glassbox-hook.exe", &[], true),
            r#""C:\Program Files\GlassBox\glassbox-hook.exe""#
        );
    }

    #[test]
    fn codewhale_lines_survive_cmd_specials() {
        let odd = r"C:\Users\Sam (Work) & Co\GlassBox\glassbox-hook.exe";
        let args = ["--client", "codewhale", "--event", "stop"];
        let line = raw_cmd_command_for(odd, &args, true);
        assert_eq!(
            line,
            format!("\"\"{odd}\" --client codewhale --event stop\"")
        );
        assert_eq!(program_of(&line), odd);
        assert!(is_glassbox_command(&line, "codewhale"));
        // Paths cmd keeps as they are: unchanged (configs written before stay as they were).
        let plain = r"C:\Program Files\GlassBox\glassbox-hook.exe";
        assert_eq!(
            raw_cmd_command_for(plain, &args, true),
            shell_command_for(plain, &args, true)
        );
        assert_eq!(
            raw_cmd_command_for("/opt/a (b)/glassbox-hook", &args, false),
            shell_command_for("/opt/a (b)/glassbox-hook", &args, false)
        );
    }

    /// The command lines really run through `cmd.exe` the way each agent hands them over, from a
    /// folder with every character cmd treats specially: the program found is GlassBox's (here a
    /// copy of this test binary, which then rejects the unknown `--client` option), never a
    /// command cut at the first space or `&`.
    #[cfg(windows)]
    #[test]
    fn hook_commands_run_through_cmd_from_an_odd_folder() {
        use std::os::windows::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        let odd = dir.path().join("Sam (Work) & Co ^1 @x");
        fs::create_dir_all(&odd).unwrap();
        let hook = odd.join("glassbox-hook.exe");
        fs::copy(std::env::current_exe().unwrap(), &hook).unwrap();
        let hook = hook.to_string_lossy().into_owned();
        let comspec = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
        let run = |args: &[&str], raw: String| {
            let out = std::process::Command::new(&comspec)
                .args(args)
                .raw_arg(raw)
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        };
        let ran = |out: &str| out.contains("Unrecognized option") && out.contains("client");
        // Codex: `cmd /C "<line>"`.
        let codex = crate::codex::hook_command(&hook);
        let out = run(&["/C"], format!("\"{codex}\""));
        assert!(ran(&out), "Codex: {codex}\n{out}");
        // Codewhale: `cmd /C <line>`.
        let codewhale = raw_cmd_command(&hook, &["--client", "codewhale", "--event", "stop"]);
        let out = run(&["/C"], codewhale.clone());
        assert!(ran(&out), "Codewhale: {codewhale}\n{out}");
        // (Without the extra quotes cmd cuts that line apart: what they are for.)
        let bare = shell_command(&hook, &["--client", "codewhale", "--event", "stop"]);
        assert!(!ran(&run(&["/C"], bare)));
        // Node's shell (DeepSeek Harness's bridge): `cmd /d /s /c "<line>"`.
        let dsh = shell_command(&hook, &["--client", "dsh"]);
        let out = run(&["/d", "/s", "/c"], format!("\"{dsh}\""));
        assert!(ran(&out), "dsh: {dsh}\n{out}");
    }

    #[test]
    fn hook_timeouts_outlast_starting_the_app() {
        // `/glassbox on` with the app closed: wait for it to listen, then for it to take the
        // event, plus a second for the hook process itself.
        let worst = 2 * glassbox_core::launch::APP_START_TIMEOUT.as_secs() + 1;
        assert!(DSH_TIMEOUT_SECS > worst);
        assert!(u64::try_from(CODEWHALE_TIMEOUT_SECS).unwrap() > worst);
        assert!(
            dsh_patch(Path::new("/h"))
                .contains(&format!("defaultTimeoutMs: {}", DSH_TIMEOUT_SECS * 1000))
        );
        assert_eq!(
            dsh_hooks(HOOK)["hooks"]["Stop"][0]["hooks"][0]["timeout"],
            DSH_TIMEOUT_SECS
        );
    }

    #[test]
    fn dsh_hooks_cover_the_bridges_events_in_shell_form() {
        let v = dsh_hooks(HOOK);
        let hooks = v["hooks"].as_object().expect("hooks");
        assert_eq!(hooks.len(), DSH_EVENTS.len());
        for (event, matcher) in DSH_EVENTS {
            let group = &hooks[event][0];
            assert_eq!(group.get("matcher").is_some(), matcher, "{event}");
            let h = &group["hooks"][0];
            assert_eq!(h["type"], "command");
            assert_eq!(h["command"], format!("{HOOK} --client dsh"));
            assert!(
                h.get("args").is_none(),
                "the bridge runs shell-form commands only"
            );
        }
    }

    #[test]
    fn dsh_patch_mounts_the_bridge_with_the_hooks_file() {
        let patch = dsh_patch(Path::new(r"C:\Users\o'neil\.dsh\glassbox\hooks.json"));
        assert!(patch.starts_with(DSH_PATCH_MARKER));
        assert!(patch.contains("name: '@deepseek-ai/dsh-hooks-claude-code'"));
        assert!(patch.contains(r"configPath: 'C:\Users\o''neil\.dsh\glassbox\hooks.json'"));
        let [plugin, boot] = dsh_commands(Path::new("/h/.dsh/glassbox/glassbox.patch.yml"));
        assert_eq!(
            plugin,
            "dsh plugin --profile web add @deepseek-ai/dsh-hooks-claude-code"
        );
        assert_eq!(
            boot,
            "dsh web --patch \"/h/.dsh/glassbox/glassbox.patch.yml\""
        );
    }

    #[test]
    fn dsh_install_and_uninstall_round_trip_in_a_temp_home() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join(".dsh");
        let hook = tmp.path().join("bin").join("glassbox-hook.exe");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, b"").unwrap();
        let hook = bins::path_string(&hook);
        let (hooks_file, patch_file) = dsh_files(&home);

        // A dry run writes nothing.
        assert!(install_dsh(&home, &hook, true).unwrap());
        assert!(!home.exists());

        assert!(install_dsh(&home, &hook, false).unwrap());
        assert_eq!(read_doc(&hooks_file).unwrap().value, dsh_hooks(&hook));
        assert_eq!(
            fs::read_to_string(&patch_file).unwrap(),
            dsh_patch(&hooks_file)
        );
        let (checks, _, ok) = dsh_checks(Some(&home));
        assert!(ok, "{checks:?}");
        // Again: nothing changes.
        assert!(!install_dsh(&home, &hook, false).unwrap());

        assert_eq!(uninstall_dsh(&home, true).unwrap(), 2);
        assert!(hooks_file.is_file(), "a dry run removes nothing");
        assert_eq!(uninstall_dsh(&home, false).unwrap(), 2);
        assert!(!hooks_file.exists() && !patch_file.exists());
        assert!(!home.join(DSH_DIR).exists(), "the empty folder goes too");
        assert!(home.exists(), "dsh's own home stays");
        assert!(!dsh_checks(Some(&home)).2);
    }

    #[test]
    fn dsh_uninstall_leaves_files_that_are_not_glassboxs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (hooks_file, patch_file) = dsh_files(tmp.path());
        fs::create_dir_all(hooks_file.parent().unwrap()).unwrap();
        fs::write(
            &hooks_file,
            r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "notify-send done"}]}]}}"#,
        )
        .unwrap();
        fs::write(&patch_file, "- insert: []\n").unwrap();
        assert_eq!(uninstall_dsh(tmp.path(), false).unwrap(), 0);
        assert!(hooks_file.is_file() && patch_file.is_file());
    }

    const USER_CONFIG: &str = r#"# My Codewhale settings
model = "deepseek-chat"

[hooks]
enabled = true # keep this on

# announce sessions
[[hooks.hooks]]
name = "announce"
event = "session_start"
command = "echo started"
"#;

    #[test]
    fn codewhale_hooks_round_trip_keeping_the_users_config() {
        let (added, enabled) = add_codewhale_hooks(USER_CONFIG, HOOK).unwrap();
        assert_eq!(enabled, Some(true));
        assert!(
            added.starts_with(USER_CONFIG),
            "the user's text is untouched:\n{added}"
        );
        assert_eq!(codewhale_hook_count(&added), CODEWHALE_EVENTS.len());
        let doc: DocumentMut = added.parse().unwrap();
        let list = doc["hooks"]["hooks"].as_array_of_tables().unwrap();
        assert_eq!(list.len(), CODEWHALE_EVENTS.len() + 1);
        let submit = list
            .iter()
            .find(|t| t["event"].as_str() == Some("message_submit"))
            .unwrap();
        assert_eq!(submit["background"].as_bool(), Some(false));
        assert_eq!(
            submit["command"].as_str(),
            Some(format!("{HOOK} --client codewhale --event message_submit").as_str())
        );
        let start = list
            .iter()
            .find(|t| t["name"].as_str() == Some("glassbox:session_start"))
            .unwrap();
        assert_eq!(start["background"].as_bool(), Some(true));
        // Installing again replaces GlassBox's entries, nothing else.
        let (again, _) = add_codewhale_hooks(&added, HOOK).unwrap();
        assert_eq!(again, added);
        // Uninstall removes exactly them.
        let (removed, n) = remove_codewhale_hooks(&added).unwrap();
        assert_eq!(n, CODEWHALE_EVENTS.len());
        assert_eq!(removed, USER_CONFIG);
        assert_eq!(
            remove_codewhale_hooks(USER_CONFIG).unwrap(),
            (USER_CONFIG.to_string(), 0)
        );
    }

    #[test]
    fn codewhale_hooks_in_a_new_or_switched_off_config() {
        // The global switch is never written: it turns the user's other hooks on too.
        let (fresh, enabled) = add_codewhale_hooks("", HOOK).unwrap();
        assert_eq!(enabled, None);
        let doc: DocumentMut = fresh.parse().unwrap();
        assert!(doc["hooks"].get("enabled").is_none(), "{fresh}");
        assert!(
            !fresh.contains("[hooks]\n"),
            "no header of its own:\n{fresh}"
        );
        assert_eq!(codewhale_hook_count(&fresh), CODEWHALE_EVENTS.len());
        // Everything GlassBox added goes, the table it made too.
        assert_eq!(
            remove_codewhale_hooks(&fresh).unwrap(),
            (String::new(), CODEWHALE_EVENTS.len())
        );

        // The user's hooks with the switch unset: it stays unset, before and after.
        let unset = "[[hooks.hooks]]\nevent = \"turn_end\"\ncommand = \"echo done\"\n";
        let (added, enabled) = add_codewhale_hooks(unset, HOOK).unwrap();
        assert_eq!(enabled, None);
        assert!(
            added.parse::<DocumentMut>().unwrap()["hooks"]
                .get("enabled")
                .is_none()
        );
        assert_eq!(remove_codewhale_hooks(&added).unwrap().0, unset);
        // A `[hooks]` table the user wrote stays, even when emptied.
        let header = "[hooks]\ndefault_timeout_secs = 20\n";
        let (added, _) = add_codewhale_hooks(header, HOOK).unwrap();
        assert_eq!(remove_codewhale_hooks(&added).unwrap().0, header);

        let off = "[hooks]\nenabled = false\n";
        let (added, enabled) = add_codewhale_hooks(off, HOOK).unwrap();
        assert_eq!(enabled, Some(false));
        assert!(added.starts_with(off), "the user's switch stays off");
        assert_eq!(remove_codewhale_hooks(&added).unwrap().0, off);
        // A value of an unexpected type is refused, not overwritten.
        assert!(add_codewhale_hooks("hooks = 3\n", HOOK).is_err());
        assert!(add_codewhale_hooks("[hooks]\nhooks = 1\n", HOOK).is_err());
        assert!(add_codewhale_hooks("not toml [", HOOK).is_err());
    }

    #[test]
    fn codewhale_install_and_uninstall_round_trip_in_a_temp_home() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join(".codewhale").join("config.toml");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, USER_CONFIG).unwrap();
        assert!(install_codewhale(&path, HOOK, true).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), USER_CONFIG);
        assert!(install_codewhale(&path, HOOK, false).unwrap());
        assert_eq!(
            codewhale_hook_count(&fs::read_to_string(&path).unwrap()),
            CODEWHALE_EVENTS.len()
        );
        assert!(codewhale_checks(Some(&path)).is_some());
        assert_eq!(
            uninstall_codewhale(&path, false).unwrap(),
            CODEWHALE_EVENTS.len()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), USER_CONFIG);
        assert!(codewhale_checks(Some(&path)).is_none());
        // A backup of each edit was kept.
        assert!(!crate::jsonfile::list_backups(&path).is_empty());
    }
}
