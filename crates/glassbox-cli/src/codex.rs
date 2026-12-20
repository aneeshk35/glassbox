//! Codex: its `hooks.json` registration, its `glassbox` skill, and what doctor reads of its trust
//! state.
//!
//! GlassBox adds one matcher group per event to `$CODEX_HOME/hooks.json` (`~/.codex` by
//! default), running `glassbox-hook --client codex`:
//!
//! ```json
//! {"hooks": {"PreToolUse": [{"hooks": [{"type": "command",
//!     "command": "\"<abs path>/glassbox-hook\" --client codex", "timeout": 5, "async": true}]}]}}
//! ```
//!
//! * **command.** Codex runs a hook command through the shell (`cmd /C "<command>"` on Windows,
//!   the whole line in quotes, which cmd strips; `sh -c` elsewhere); the quoted absolute path
//!   works in both, even from a folder whose name holds `( ) & ^ @` (a test runs it so). The string is the same on every
//!   install, so Codex's trust (keyed by file, event, group and handler index, and the handler's
//!   hash) holds across re-installs.
//! * **async.** Observational events run in the background. `UserPromptSubmit` is synchronous
//!   (its output blocks a `$glassbox on|off` prompt), and `SessionEnd`, which Codex always runs
//!   synchronously, gets a one-second timeout.
//! * **matcher.** None: every tool.
//!
//! Install leaves every other hook alone and keeps GlassBox's handler where it was (so its trust
//! key stays); uninstall removes exactly GlassBox's handlers. Codex asks the user to trust new or
//! changed hooks once (Settings → Hooks, or `/hooks`). GlassBox never writes that trust: doctor
//! only reads whether it was given, from `[hooks.state]` in `$CODEX_HOME/config.toml`.
//!
//! Codex keeps a hook's trust as a hash of the hook, and a hook that changed (a GlassBox
//! installed elsewhere, or one whose hooks differ) is not trusted until the user trusts it again,
//! though its old hash stays recorded. So when install changes a GlassBox hook in place, the hash
//! Codex had recorded for it is kept in [`StaleTrust`] (`codex-trust.json` in GlassBox's data
//! folder, at most [`MAX_STALE`]), with the hook it was recorded for: doctor then tells "trusted
//! for an older GlassBox command line" ([`Trust::Stale`]) from "not trusted yet". A hash the user
//! records anew is trusted again, and so is the kept one when an install puts back the hook it
//! was recorded for (Codex runs that hook again).
//!
//! The skill ([`SKILL_MD`], written to `~/.agents/skills/glassbox/SKILL.md`) makes `$glassbox`
//! show in Codex's skill list; the hook answers the command itself.

use std::path::Path;

use anyhow::{Result, bail};
use serde_json::{Map, Value, json};

use crate::jsonfile::object_entry;

/// The skill file GlassBox installs for Codex, with `\n` line endings.
pub const SKILL_MD: &str = include_str!("../../../packaging/codex/skills/glassbox/SKILL.md");

/// The Codex skill text to write, with `\n` line endings whatever the checkout used.
pub fn skill_text() -> String {
    SKILL_MD.replace("\r\n", "\n")
}

/// The argument that tells `glassbox-hook` its payloads come from Codex.
pub const CLIENT_ARGS: &str = "--client codex";

/// One Codex hook event GlassBox registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodexEvent {
    /// The event name in `hooks.json`.
    pub name: &'static str,
    /// The label Codex keys its trust state with.
    pub label: &'static str,
    /// Run in the background.
    pub r#async: bool,
    /// Timeout in seconds.
    pub timeout: u64,
}

const fn ev(name: &'static str, label: &'static str, r#async: bool, timeout: u64) -> CodexEvent {
    CodexEvent {
        name,
        label,
        r#async,
        timeout,
    }
}

/// The `UserPromptSubmit` timeout in seconds. `glassbox-hook` answers `$glassbox on` only after
/// starting a missing app, waiting up to [`glassbox_core::launch::APP_START_TIMEOUT`] for it to
/// listen and as long again for it to take the command: Codex must not give up before then, or
/// the prompt reaches the model.
pub const PROMPT_TIMEOUT_SECS: u64 = 10;

/// The events GlassBox registers, in order.
pub const EVENTS: [CodexEvent; 9] = [
    ev("SessionStart", "session_start", true, 5),
    // Synchronous: its reply blocks `$glassbox on|off`. Long enough for the hook to start the
    // app, wait for it and hand it the command (see `PROMPT_TIMEOUT_SECS`).
    ev(
        "UserPromptSubmit",
        "user_prompt_submit",
        false,
        PROMPT_TIMEOUT_SECS,
    ),
    ev("PreToolUse", "pre_tool_use", true, 5),
    ev("PostToolUse", "post_tool_use", true, 5),
    ev("Stop", "stop", true, 5),
    ev("SubagentStart", "subagent_start", true, 5),
    ev("SubagentStop", "subagent_stop", true, 5),
    ev("PreCompact", "pre_compact", true, 5),
    // Codex runs it synchronously whatever it says.
    ev("SessionEnd", "session_end", false, 1),
];

/// The hook command for the `glassbox-hook` at `hook_path`.
pub fn hook_command(hook_path: &str) -> String {
    format!("{} {CLIENT_ARGS}", shell_quoted(hook_path, cfg!(windows)))
}

/// `path` as one word of a shell command line (`cmd /C` when `windows`, else `sh -c`): in double
/// quotes, the same on every install. A Unix path that double quotes would not keep as it is
/// (one with `"`, `$`, `` ` `` or `\`) goes in single quotes instead. (Windows paths cannot
/// hold `"`.)
fn shell_quoted(path: &str, windows: bool) -> String {
    if windows || !path.contains(['"', '$', '`', '\\']) {
        format!("\"{path}\"")
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

/// GlassBox's handler for `event`.
pub fn handler(event: &CodexEvent, hook_path: &str) -> Value {
    let mut h = Map::new();
    h.insert("type".into(), json!("command"));
    h.insert("command".into(), json!(hook_command(hook_path)));
    h.insert("timeout".into(), json!(event.timeout));
    if event.r#async {
        h.insert("async".into(), json!(true));
    }
    Value::Object(h)
}

/// True if a handler belongs to GlassBox: its command is exactly GlassBox's (the hook's path,
/// quoted, then `--client codex`; see [`crate::hooks::is_hook_command`]).
pub fn is_glassbox_handler(handler: &Value) -> bool {
    handler
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| crate::hooks::is_hook_command(c, CLIENT_ARGS))
}

/// Installs GlassBox's hooks into a Codex `hooks.json` document. An event whose GlassBox handler
/// is already as wanted is left alone; one that differs is replaced in place (keeping its
/// position, and so its trust key); a missing one is appended in a group of its own. Extra
/// GlassBox handlers are removed. Returns the number of events that changed.
pub fn install_hooks(doc: &mut Value, hook_path: &str) -> Result<usize> {
    let hooks = object_entry(doc, "hooks")?;
    let mut changed = 0;
    for event in &EVENTS {
        let wanted = handler(event, hook_path);
        let entry = hooks
            .entry(event.name.to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        let Some(groups) = entry.as_array_mut() else {
            bail!(
                "hooks.{} in the Codex hooks file is not an array; refusing to modify it",
                event.name
            );
        };
        let mut found = false;
        let mut event_changed = false;
        for group in groups.iter_mut() {
            let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                continue;
            };
            let mut i = 0;
            while i < handlers.len() {
                if !is_glassbox_handler(&handlers[i]) {
                    i += 1;
                    continue;
                }
                if found {
                    handlers.remove(i);
                    event_changed = true;
                    continue;
                }
                found = true;
                if handlers[i] != wanted {
                    handlers[i] = wanted.clone();
                    event_changed = true;
                }
                i += 1;
            }
        }
        // Groups emptied by removing extra handlers go too.
        let before = groups.len();
        groups.retain(|g| {
            g.get("hooks")
                .and_then(Value::as_array)
                .is_none_or(|h| !h.is_empty())
        });
        event_changed |= groups.len() != before;
        if !found {
            groups.push(json!({ "hooks": [wanted] }));
            event_changed = true;
        }
        if event_changed {
            changed += 1;
        }
    }
    Ok(changed)
}

/// Removes every GlassBox handler from a Codex `hooks.json` document (see
/// [`crate::hooks::remove_hooks`], whose rules it shares). Returns the number removed.
pub fn remove_hooks(doc: &mut Value) -> usize {
    crate::hooks::remove_hooks_with(doc, is_glassbox_handler)
}

/// Where GlassBox's handler of an event is in `hooks.json`: its group and handler index.
pub type HookSlot = (usize, usize);

/// GlassBox's handler of each of [`EVENTS`] in a `hooks.json` document, if present, and the
/// distinct commands found.
pub fn hook_slots(doc: &Value) -> (Vec<(CodexEvent, Option<HookSlot>)>, Vec<String>) {
    let hooks = doc.get("hooks").and_then(Value::as_object);
    let mut commands: Vec<String> = Vec::new();
    let slots = EVENTS
        .iter()
        .map(|event| {
            let mut slot = None;
            let groups = hooks
                .and_then(|h| h.get(event.name))
                .and_then(Value::as_array);
            for (gi, group) in groups.into_iter().flatten().enumerate() {
                let handlers = group.get("hooks").and_then(Value::as_array);
                for (hi, h) in handlers.into_iter().flatten().enumerate() {
                    if !is_glassbox_handler(h) {
                        continue;
                    }
                    slot.get_or_insert((gi, hi));
                    if let Some(c) = h.get("command").and_then(Value::as_str)
                        && !commands.iter().any(|x| x == c)
                    {
                        commands.push(c.to_string());
                    }
                }
            }
            (*event, slot)
        })
        .collect();
    (slots, commands)
}

/// The executable a GlassBox hook command runs (the quoted path before ` --client codex`).
pub fn command_executable(command: &str) -> &str {
    let c = command.trim();
    if let Some(rest) = c.strip_prefix('"')
        && let Some(end) = rest.find('"')
    {
        return &rest[..end];
    }
    c.split_whitespace().next().unwrap_or("")
}

/// What Codex's config says of one GlassBox hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    /// Trusted (a `trusted_hash` is recorded for it).
    Trusted,
    /// Trusted for the hook GlassBox had there before an install changed it: Codex no longer runs
    /// it until it is trusted again.
    Stale,
    /// Turned off in Codex (`enabled = false`).
    Disabled,
    /// Not trusted yet.
    Untrusted,
}

/// The trust state of the hook at `slot` of `event` in `hooks_file`, as `config_toml` (the text
/// of `$CODEX_HOME/config.toml`) records it under `[hooks.state."<file>:<event>:<group>:<handler>"]`.
/// Read only and leniently: whether a `trusted_hash` was recorded, and whether it is one an
/// install of GlassBox made `stale` (see the module docs).
pub fn trust(
    config_toml: &str,
    hooks_file: &Path,
    event: &CodexEvent,
    slot: HookSlot,
    stale: &StaleTrust,
) -> Trust {
    let mut state = Trust::Untrusted;
    for (field, value) in slot_state(config_toml, hooks_file, event, slot) {
        match field.as_str() {
            "enabled" if value == "false" => return Trust::Disabled,
            "trusted_hash" if !value.is_empty() => {
                state = if stale.contains(&slot_key(hooks_file, event, slot), &value) {
                    Trust::Stale
                } else {
                    Trust::Trusted
                };
            }
            _ => {}
        }
    }
    state
}

/// The `(field, value)` entries `config_toml` records for the hook at `slot` of `event` in
/// `hooks_file`.
fn slot_state(
    config_toml: &str,
    hooks_file: &Path,
    event: &CodexEvent,
    slot: HookSlot,
) -> Vec<(String, String)> {
    let suffix = format!(":{}:{}:{}", event.label, slot.0, slot.1);
    let file = normalize_path(&hooks_file.display().to_string());
    state_entries(config_toml)
        .into_iter()
        .filter(|(key, _, _)| {
            key.strip_suffix(&suffix)
                .is_some_and(|p| normalize_path(p) == file)
        })
        .map(|(_, field, value)| (field, value))
        .collect()
}

/// The key a GlassBox hook's stale trust is kept under: Codex's own key, its path compared
/// leniently.
fn slot_key(hooks_file: &Path, event: &CodexEvent, slot: HookSlot) -> String {
    format!(
        "{}:{}:{}:{}",
        normalize_path(&hooks_file.display().to_string()),
        event.label,
        slot.0,
        slot.1
    )
}

/// Most stale trust hashes kept.
pub const MAX_STALE: usize = 64;

/// A trust hash Codex recorded for a GlassBox hook that an install changed since.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaleHash {
    /// The hook's slot ([`slot_key`]).
    key: String,
    /// The hash.
    hash: String,
    /// The hook (its handler, as JSON) the hash was recorded for, when known.
    trusted_for: Option<String>,
}

/// The trust hashes Codex recorded for GlassBox hooks that an install changed since (see the
/// module docs): `{"stale": [{"key", "hash", "for"}]}`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StaleTrust {
    entries: Vec<StaleHash>,
}

/// What an install does to the stale trust of one GlassBox hook ([`stale_hashes`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaleNote {
    /// The hook's slot ([`slot_key`]).
    key: String,
    /// Its trust that Codex no longer honours after the install; `None`: none (what is kept for
    /// it goes).
    stale: Option<StaleHash>,
}

impl StaleNote {
    /// The hook is to be trusted again in Codex.
    pub fn needs_trust(&self) -> bool {
        self.stale.is_some()
    }
}

impl StaleTrust {
    /// Where it is kept: `codex-trust.json` in GlassBox's data folder.
    pub fn path() -> std::path::PathBuf {
        glassbox_core::paths::data_dir().join("codex-trust.json")
    }

    /// Reads the file at `path` leniently: nothing when it is missing or not as written.
    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            return Self::default();
        };
        let entries = v
            .get("stale")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let text = |k: &str| e.get(k).and_then(Value::as_str).map(str::to_string);
                Some(StaleHash {
                    key: text("key")?,
                    hash: text("hash")?,
                    trusted_for: text("for"),
                })
            })
            .take(MAX_STALE)
            .collect();
        Self { entries }
    }

    /// Writes it to `path` (its folder made if needed).
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            glassbox_core::paths::create_private_dir_all(dir)?;
        }
        let stale: Vec<Value> = self
            .entries
            .iter()
            .map(|e| {
                let mut v = json!({ "key": e.key, "hash": e.hash });
                if let Some(f) = &e.trusted_for {
                    v["for"] = json!(f);
                }
                v
            })
            .collect();
        let text = serde_json::to_string_pretty(&json!({ "stale": stale }))?;
        std::fs::write(path, text + "\n")?;
        Ok(())
    }

    /// What is kept of `hash` for the hook `key`.
    fn get(&self, key: &str, hash: &str) -> Option<&StaleHash> {
        self.entries.iter().find(|e| e.key == key && e.hash == hash)
    }

    /// Whether `hash` is stale for the hook `key`.
    fn contains(&self, key: &str, hash: &str) -> bool {
        self.get(key, hash).is_some()
    }

    /// Takes `found` (from [`stale_hashes`]): each replaces what was kept for its hook. Returns
    /// whether anything changed.
    pub fn absorb(&mut self, found: Vec<StaleNote>) -> bool {
        let before = self.entries.clone();
        for note in found {
            self.entries.retain(|e| e.key != note.key);
            self.entries.extend(note.stale);
        }
        let excess = self.entries.len().saturating_sub(MAX_STALE);
        self.entries.drain(..excess);
        self.entries != before
    }

    /// No hash is kept.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// What installing the hook at `hook_path` does to the trust `config_toml` records for the
/// GlassBox hooks of `doc` (a `hooks.json` before the install), `kept` being the stale trust kept
/// so far: for [`StaleTrust::absorb`]. A hash goes stale when the install changes the hook in
/// place; a kept one is trusted again when the install puts back the hook it was recorded for.
pub fn stale_hashes(
    doc: &Value,
    hook_path: &str,
    config_toml: &str,
    hooks_file: &Path,
    kept: &StaleTrust,
) -> Vec<StaleNote> {
    let (slots, _) = hook_slots(doc);
    let mut out = Vec::new();
    for (event, slot) in slots {
        let Some(slot) = slot else { continue };
        let current = doc
            .get("hooks")
            .and_then(|h| h.get(event.name))
            .and_then(|g| g.get(slot.0))
            .and_then(|g| g.get("hooks"))
            .and_then(|h| h.get(slot.1));
        let installed = handler(&event, hook_path).to_string();
        let current = current.map(Value::to_string);
        let key = slot_key(hooks_file, &event, slot);
        for (field, hash) in slot_state(config_toml, hooks_file, &event, slot) {
            if field != "trusted_hash" || hash.is_empty() {
                continue;
            }
            // The hook the hash was recorded for: as kept, else the one there now.
            let trusted_for = match kept.get(&key, &hash) {
                Some(k) => k.trusted_for.clone(),
                None if current.as_ref() == Some(&installed) => continue,
                None => current.clone(),
            };
            let stale = (trusted_for.as_ref() != Some(&installed)).then(|| StaleHash {
                key: key.clone(),
                hash,
                trusted_for,
            });
            out.push(StaleNote {
                key: key.clone(),
                stale,
            });
        }
    }
    out
}

/// A path compared leniently: one separator, no case on Windows.
fn normalize_path(p: &str) -> String {
    let p = p.trim().replace('\\', "/");
    if cfg!(windows) { p.to_lowercase() } else { p }
}

/// The `(key, field, value)` entries under `[hooks.state]` of a TOML text, in the forms Codex
/// writes: `[hooks.state."<key>"]` tables, and `"<key>" = { … }` inline tables (also as dotted
/// keys under `[hooks]`). Values are unquoted; anything else is skipped.
fn state_entries(text: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    // The current table: `Some(key)` inside `[hooks.state."key"]`; `state` inside
    // `[hooks.state]`; `hooks` inside `[hooks]`.
    let mut table_key: Option<String> = None;
    let mut in_state = false;
    let mut in_hooks = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            let header = line.trim_start_matches('[');
            let header = header.trim_start();
            table_key = None;
            in_state = false;
            in_hooks = false;
            if let Some(rest) = header.strip_prefix("hooks.state") {
                let rest = rest.trim_start();
                if let Some(rest) = rest.strip_prefix('.') {
                    table_key = first_key(rest.trim_start()).map(|(k, _)| k);
                } else {
                    in_state = true;
                }
            } else if header.trim_end_matches(']').trim() == "hooks" {
                in_hooks = true;
            }
            continue;
        }
        if let Some(key) = &table_key {
            if let Some((field, value)) = assignment(line) {
                out.push((key.clone(), field, value));
            }
            continue;
        }
        let rest = if in_state {
            Some(line)
        } else if in_hooks {
            line.strip_prefix("state")
                .map(str::trim_start)
                .and_then(|r| r.strip_prefix('.'))
                .map(str::trim_start)
        } else {
            None
        };
        let Some(rest) = rest else { continue };
        let Some((key, after)) = first_key(rest) else {
            continue;
        };
        let after = after.trim_start();
        if let Some(field_part) = after.strip_prefix('.') {
            // `"key".trusted_hash = "…"`
            if let Some((field, value)) = assignment(field_part.trim_start()) {
                out.push((key, field, value));
            }
        } else if let Some(inline) = after.strip_prefix('=') {
            let inline = inline.trim().trim_start_matches('{').trim_end_matches('}');
            for part in inline.split(',') {
                if let Some((field, value)) = assignment(part.trim()) {
                    out.push((key.clone(), field, value));
                }
            }
        }
    }
    out
}

/// A quoted (or bare) key at the start of `s`, and what follows it.
fn first_key(s: &str) -> Option<(String, &str)> {
    if let Some(rest) = s.strip_prefix('"') {
        let mut key = String::new();
        let mut chars = rest.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return Some((key, &rest[i + 1..])),
                '\\' => match chars.next() {
                    Some((_, 'n')) => key.push('\n'),
                    Some((_, 't')) => key.push('\t'),
                    Some((_, e)) => key.push(e),
                    None => return None,
                },
                c => key.push(c),
            }
        }
        return None;
    }
    if let Some(rest) = s.strip_prefix('\'') {
        let end = rest.find('\'')?;
        return Some((rest[..end].to_string(), &rest[end + 1..]));
    }
    let end = s
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or(s.len());
    (end > 0).then(|| (s[..end].to_string(), &s[end..]))
}

/// `field = value` with the value unquoted.
fn assignment(s: &str) -> Option<(String, String)> {
    let (field, value) = s.split_once('=')?;
    let field = field.trim();
    let value = value.split(" #").next().unwrap_or("").trim();
    let value = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
        .unwrap_or(value);
    Some((field.to_string(), value.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const HOOK: &str = "C:\\Program Files\\GlassBox\\glassbox-hook.exe";

    #[test]
    fn hook_paths_are_quoted_for_the_shell() {
        assert_eq!(
            shell_quoted("C:\\Program Files\\gb\\glassbox-hook.exe", true),
            "\"C:\\Program Files\\gb\\glassbox-hook.exe\""
        );
        assert_eq!(
            shell_quoted("/opt/my gb/glassbox-hook", false),
            "\"/opt/my gb/glassbox-hook\""
        );
        assert_eq!(
            shell_quoted("/home/a$b/it's/glassbox-hook", false),
            "'/home/a$b/it'\\''s/glassbox-hook'"
        );
        assert_eq!(shell_quoted("/x/\"q\"/h", false), "'/x/\"q\"/h'");
    }

    #[test]
    fn the_command_prompt_outlasts_the_hooks_longest_wait() {
        // Starting the app, waiting for it, then handing it the command, plus the hook's own
        // start-up.
        let longest =
            glassbox_core::launch::APP_START_TIMEOUT * 2 + std::time::Duration::from_secs(2);
        assert!(std::time::Duration::from_secs(PROMPT_TIMEOUT_SECS) >= longest);
    }

    #[test]
    fn install_adds_one_group_per_event_and_keeps_others() {
        let mut doc = json!({
            "description": "mine",
            "hooks": {
                "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "my-linter"}]}],
                "Notification": [{"hooks": [{"type": "command", "command": "notify"}]}]
            }
        });
        let original = doc.clone();
        assert_eq!(install_hooks(&mut doc, HOOK).unwrap(), EVENTS.len());
        let pre = doc["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 2);
        assert_eq!(
            pre[0], original["hooks"]["PreToolUse"][0],
            "the user's hook stays first"
        );
        assert_eq!(
            pre[1],
            // The quoting differs by OS (`shell_quoted` has its own test).
            json!({"hooks": [{"type": "command",
                "command": hook_command(HOOK),
                "timeout": 5, "async": true}]})
        );
        assert_eq!(
            doc["hooks"]["UserPromptSubmit"][0]["hooks"][0].get("async"),
            None,
            "the command prompt is answered synchronously"
        );
        assert_eq!(doc["hooks"]["SessionEnd"][0]["hooks"][0]["timeout"], 1);
        assert_eq!(
            doc["hooks"]["UserPromptSubmit"][0]["hooks"][0]["timeout"],
            PROMPT_TIMEOUT_SECS
        );
        assert_eq!(
            doc["hooks"]["Notification"],
            original["hooks"]["Notification"]
        );
        assert_eq!(doc["description"], "mine");

        // Again: nothing changes (the command string is stable).
        let once = doc.clone();
        assert_eq!(install_hooks(&mut doc, HOOK).unwrap(), 0);
        assert_eq!(doc, once);

        // A moved binary: replaced in place, so its slot (and trust key) stays.
        assert_eq!(
            install_hooks(&mut doc, "/opt/gb/glassbox-hook").unwrap(),
            EVENTS.len()
        );
        assert_eq!(
            doc["hooks"]["PreToolUse"][1]["hooks"][0]["command"],
            "\"/opt/gb/glassbox-hook\" --client codex"
        );
        let (slots, commands) = hook_slots(&doc);
        assert!(slots.iter().all(|(_, s)| s.is_some()));
        assert_eq!(slots[2].1, Some((1, 0)));
        assert_eq!(commands, ["\"/opt/gb/glassbox-hook\" --client codex"]);
        assert_eq!(command_executable(&commands[0]), "/opt/gb/glassbox-hook");

        // Uninstall: exactly GlassBox's handlers go; the user's stay.
        assert_eq!(remove_hooks(&mut doc), EVENTS.len());
        assert_eq!(doc, original);
    }

    #[test]
    fn duplicate_handlers_are_merged_and_bad_shapes_refused() {
        let mut doc = json!({"hooks": {"Stop": [
            {"hooks": [{"type": "command", "command": "\"x/glassbox-hook\" --client codex"}]},
            {"hooks": [{"type": "command", "command": "\"y/glassbox-hook\" --client codex"}]}
        ]}});
        install_hooks(&mut doc, "z/glassbox-hook").unwrap();
        let stop = doc["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 1);
        assert_eq!(
            stop[0]["hooks"][0]["command"],
            "\"z/glassbox-hook\" --client codex"
        );
        let mut bad = json!({"hooks": {"Stop": {"not": "an array"}}});
        assert!(install_hooks(&mut bad, HOOK).is_err());
        let mut bad = json!({"hooks": []});
        assert!(install_hooks(&mut bad, HOOK).is_err());
        let mut empty = json!({});
        assert_eq!(remove_hooks(&mut empty), 0);
    }

    #[test]
    fn trust_is_read_from_config_toml() {
        let file = if cfg!(windows) {
            PathBuf::from("C:\\Users\\u\\.codex\\hooks.json")
        } else {
            PathBuf::from("/home/u/.codex/hooks.json")
        };
        let shown = file.display().to_string();
        let escaped = shown.replace('\\', "\\\\");
        let pre = EVENTS[2];
        let stop = EVENTS[4];
        let none = StaleTrust::default();
        let toml = format!(
            "model = \"gpt-5.5\"\n\
             [hooks.state.\"{escaped}:pre_tool_use:1:0\"]\n\
             trusted_hash = \"sha256:abc\"\n\
             \n\
             [hooks.state.'{shown}:stop:0:0']\n\
             enabled = false\n\
             trusted_hash = \"sha256:def\"\n\
             [hooks.state]\n\
             \"{escaped}:session_start:0:0\" = {{ trusted_hash = \"sha256:x\" }}\n\
             [hooks]\n\
             state.\"{escaped}:subagent_stop:0:0\".trusted_hash = \"sha256:y\"\n\
             [other]\n\
             trusted_hash = \"nope\"\n"
        );
        assert_eq!(trust(&toml, &file, &pre, (1, 0), &none), Trust::Trusted);
        assert_eq!(
            trust(&toml, &file, &pre, (0, 0), &none),
            Trust::Untrusted,
            "another slot"
        );
        assert_eq!(trust(&toml, &file, &stop, (0, 0), &none), Trust::Disabled);
        assert_eq!(
            trust(&toml, &file, &EVENTS[0], (0, 0), &none),
            Trust::Trusted
        );
        assert_eq!(
            trust(&toml, &file, &EVENTS[6], (0, 0), &none),
            Trust::Trusted
        );
        assert_eq!(
            trust(&toml, &file, &EVENTS[1], (0, 0), &none),
            Trust::Untrusted
        );
        let elsewhere = file.with_file_name("other.json");
        assert_eq!(
            trust(&toml, &elsewhere, &pre, (1, 0), &none),
            Trust::Untrusted
        );
        assert_eq!(trust("", &file, &pre, (1, 0), &none), Trust::Untrusted);
        assert_eq!(
            trust("[[[ broken", &file, &pre, (1, 0), &none),
            Trust::Untrusted
        );
    }

    /// A hooks file and a `config.toml` that trusts every GlassBox hook in it.
    fn trusted_setup(hook: &str) -> (PathBuf, Value, String) {
        let file = std::env::temp_dir()
            .join("gb-codex-test")
            .join("hooks.json");
        let mut doc = json!({});
        install_hooks(&mut doc, hook).unwrap();
        let (slots, _) = hook_slots(&doc);
        let mut toml = String::new();
        for (i, (event, slot)) in slots.iter().enumerate() {
            let (g, h) = slot.unwrap();
            let key = format!("{}:{}:{g}:{h}", file.display(), event.label);
            toml.push_str(&format!(
                "[hooks.state.'{key}']\ntrusted_hash = \"sha256:old{i}\"\n"
            ));
        }
        (file, doc, toml)
    }

    #[test]
    fn trust_for_an_older_command_line_is_told_apart() {
        let (file, doc, toml) = trusted_setup("/old/glassbox-hook");
        let none = StaleTrust::default();
        let pre = EVENTS[2];
        let slot = hook_slots(&doc).0[2].1.unwrap();
        assert_eq!(trust(&toml, &file, &pre, slot, &none), Trust::Trusted);

        // The same hooks again: nothing goes stale.
        assert!(stale_hashes(&doc, "/old/glassbox-hook", &toml, &file, &none).is_empty());
        // Installed elsewhere: every trusted hash is now an older command line's.
        let found = stale_hashes(&doc, "/new/glassbox-hook", &toml, &file, &none);
        assert_eq!(found.len(), EVENTS.len());
        assert!(found.iter().all(StaleNote::needs_trust));
        let mut stale = StaleTrust::default();
        assert!(stale.absorb(found.clone()));
        assert!(!stale.absorb(found), "the same again changes nothing");
        assert_eq!(trust(&toml, &file, &pre, slot, &stale), Trust::Stale);
        // Trusted again in Codex: a new hash.
        let again = toml.replace("sha256:old2", "sha256:new2");
        assert_eq!(trust(&again, &file, &pre, slot, &stale), Trust::Trusted);
        // Not trusted at all is still "not yet".
        assert_eq!(trust("", &file, &pre, slot, &stale), Trust::Untrusted);

        // Not trusted again, installed once more where it was: Codex runs those hooks again.
        let mut moved = doc.clone();
        install_hooks(&mut moved, "/new/glassbox-hook").unwrap();
        let elsewhere = stale_hashes(&moved, "/new/glassbox-hook", &toml, &file, &stale);
        assert_eq!(elsewhere.len(), EVENTS.len(), "still to be trusted again");
        assert!(elsewhere.iter().all(StaleNote::needs_trust));
        let mut reverted = stale.clone();
        assert!(!reverted.absorb(elsewhere));
        let back = stale_hashes(&moved, "/old/glassbox-hook", &toml, &file, &stale);
        assert_eq!(back.len(), EVENTS.len());
        assert!(!back.iter().any(StaleNote::needs_trust));
        assert!(reverted.absorb(back));
        assert!(reverted.is_empty());
        assert_eq!(trust(&toml, &file, &pre, slot, &reverted), Trust::Trusted);
        // A third place: the old hash stays stale, for the hook it was recorded for.
        let third = stale_hashes(&moved, "/third/glassbox-hook", &toml, &file, &stale);
        assert!(third.iter().all(StaleNote::needs_trust));
        let mut later = stale.clone();
        assert!(
            !later.absorb(third),
            "the same hashes, for the same old hooks"
        );

        // Kept in a file, read back leniently, bounded.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("codex-trust.json");
        stale.save(&path).unwrap();
        assert_eq!(StaleTrust::load(&path), stale);
        assert!(StaleTrust::load(&dir.path().join("missing.json")).is_empty());
        std::fs::write(&path, "not json").unwrap();
        assert!(StaleTrust::load(&path).is_empty());
        let mut many = StaleTrust::default();
        many.absorb(
            (0..MAX_STALE + 5)
                .map(|i| StaleNote {
                    key: format!("k{i}"),
                    stale: Some(StaleHash {
                        key: format!("k{i}"),
                        hash: format!("h{i}"),
                        trusted_for: None,
                    }),
                })
                .collect(),
        );
        assert_eq!(many.entries.len(), MAX_STALE);
        assert!(many.contains("k68", "h68") && !many.contains("k0", "h0"));
    }

    #[test]
    fn the_codex_skill_is_recognisable() {
        let text = skill_text();
        assert!(text.starts_with("---\nname: glassbox\ndescription: "));
        assert!(crate::skill::is_ours(&text));
        assert!(text.contains("$glassbox on") && text.contains("$glassbox off"));
        assert!(text.contains("/hooks"));
    }
}
