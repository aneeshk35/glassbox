//! The `glassbox` Claude Code skill: the `/glassbox on|off` command.
//!
//! `glassbox install` (Claude Code target) writes [`SKILL_MD`] to
//! `<Claude Code dir>/skills/glassbox/SKILL.md` (`$CLAUDE_CONFIG_DIR` or `~/.claude`, like the
//! hooks). The skill only makes Claude answer with one line; the work happens outside the
//! conversation, where `glassbox-hook` sees the `UserPromptSubmit` (see
//! [`glassbox_core::chat_cmd`]) and adds what happened to the prompt as a `GlassBox: ...` note,
//! which the skill has Claude relay (see [`crate::hooks::PROMPT_EVENT`]). The GlassBox Claude Code plugin ships the same file
//! (`packaging/claude-code-plugin/skills/glassbox/SKILL.md`), where Claude Code names the command
//! `/glassbox:glassbox`.
//!
//! The file carries [`SKILL_MARKER`]. GlassBox only ever overwrites or removes a file that has
//! it: a `glassbox` skill of the user's own is left alone (install says so, doctor warns). When
//! install replaces an older GlassBox version, the old file is backed up next to it like every
//! other config file GlassBox edits.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::jsonfile::{backup_file, list_backups, prune_backups, unified_diff, write_atomic};

/// The skill file GlassBox installs (and the plugin ships), with `\n` line endings.
pub const SKILL_MD: &str =
    include_str!("../../../packaging/claude-code-plugin/skills/glassbox/SKILL.md");

/// Text that marks a `SKILL.md` as GlassBox's own.
pub const SKILL_MARKER: &str = "Managed by GlassBox";

/// Backups kept of the skill file.
const MAX_SKILL_BACKUPS: usize = 3;

/// The skill text to write, with `\n` line endings whatever the checkout used.
pub fn skill_text() -> String {
    SKILL_MD.replace("\r\n", "\n")
}

/// What is at the skill path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillState {
    /// No file.
    Missing,
    /// GlassBox's skill, as this version writes it.
    Current,
    /// GlassBox's skill from another version.
    Outdated,
    /// A `SKILL.md` that is not GlassBox's (no marker), or that cannot be read.
    Foreign,
}

/// The state of the skill file at `path`.
pub fn skill_state(path: &Path) -> SkillState {
    skill_state_of(path, &skill_text())
}

/// The state of the skill file at `path`, `wanted` being the text this version writes there
/// (the Claude Code skill, or Codex's, see [`crate::codex::SKILL_MD`]).
pub fn skill_state_of(path: &Path, wanted: &str) -> SkillState {
    if !path.exists() {
        return SkillState::Missing;
    }
    match fs::read_to_string(path) {
        Ok(text) if !is_ours(&text) => SkillState::Foreign,
        Ok(text) if text.replace("\r\n", "\n") == wanted => SkillState::Current,
        Ok(_) => SkillState::Outdated,
        Err(_) => SkillState::Foreign,
    }
}

/// True if `text` is a skill file GlassBox wrote.
pub fn is_ours(text: &str) -> bool {
    text.contains(SKILL_MARKER)
}

/// What [`install_skill`] did (or, in a dry run, would do).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillInstall {
    /// Already up to date.
    Unchanged,
    /// Written (created, or an older GlassBox version replaced; `backup` holds the old one).
    Written { backup: Option<PathBuf> },
    /// Dry run: would create or update the file; `diff` shows how.
    WouldWrite { diff: String },
    /// Left alone: the file there is not GlassBox's.
    Foreign,
}

/// Writes the skill to `path` unless a foreign file is there.
pub fn install_skill(path: &Path, dry_run: bool) -> Result<SkillInstall> {
    install_skill_text(path, &skill_text(), dry_run)
}

/// Writes the skill text `new` (with GlassBox's marker) to `path` unless a foreign file is there.
pub fn install_skill_text(path: &Path, new: &str, dry_run: bool) -> Result<SkillInstall> {
    let new = new.to_string();
    let state = skill_state_of(path, &new);
    match state {
        SkillState::Current => return Ok(SkillInstall::Unchanged),
        SkillState::Foreign => return Ok(SkillInstall::Foreign),
        SkillState::Missing | SkillState::Outdated => {}
    }
    if dry_run {
        let old = fs::read_to_string(path).unwrap_or_default();
        return Ok(SkillInstall::WouldWrite {
            diff: unified_diff(path, &old, &new),
        });
    }
    let backup = if state == SkillState::Outdated {
        Some(backup_file(path)?)
    } else {
        None
    };
    write_atomic(path, new.as_bytes())?;
    prune_backups(path, MAX_SKILL_BACKUPS);
    Ok(SkillInstall::Written { backup })
}

/// What [`uninstall_skill`] did (or would do).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillUninstall {
    /// No skill file there.
    Missing,
    /// Removed (dry run: would remove) GlassBox's skill.
    Removed,
    /// Left alone: the file there is not GlassBox's.
    Foreign,
}

/// Removes GlassBox's skill at `path` (and its backups, and the `glassbox` folder when that
/// leaves it empty). A foreign file is never touched.
pub fn uninstall_skill(path: &Path, dry_run: bool) -> Result<SkillUninstall> {
    match skill_state(path) {
        SkillState::Missing => return Ok(SkillUninstall::Missing),
        SkillState::Foreign => return Ok(SkillUninstall::Foreign),
        SkillState::Current | SkillState::Outdated => {}
    }
    if dry_run {
        return Ok(SkillUninstall::Removed);
    }
    fs::remove_file(path).with_context(|| format!("cannot remove {}", path.display()))?;
    // Backups of our own file are ours too.
    for b in list_backups(path) {
        if fs::read_to_string(&b).is_ok_and(|t| is_ours(&t)) {
            let _ = fs::remove_file(&b);
        }
    }
    if let Some(dir) = path.parent()
        && fs::read_dir(dir).is_ok_and(|mut rd| rd.next().is_none())
    {
        let _ = fs::remove_dir(dir);
    }
    Ok(SkillUninstall::Removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frontmatter(text: &str) -> Vec<(&str, &str)> {
        let body = text.strip_prefix("---\n").expect("starts with ---");
        let end = body.find("\n---\n").expect("closing ---");
        body[..end]
            .lines()
            .map(|l| l.split_once(": ").expect("key: value"))
            .collect()
    }

    #[test]
    fn skill_text_is_valid_and_recognisable() {
        let text = skill_text();
        let fm = frontmatter(&text);
        let get = |k: &str| fm.iter().find(|(key, _)| *key == k).map(|(_, v)| *v);
        assert_eq!(get("name"), Some("glassbox"));
        assert_eq!(get("argument-hint"), Some("\"on | off\""));
        assert_eq!(get("disable-model-invocation"), Some("true"));
        let description = get("description").expect("description");
        // A plain YAML scalar: no quote at the start, no `: ` or ` #` inside.
        assert!(!description.starts_with(['"', '\'', '[', '{', '>', '|', '*', '&', '!', '%', '@']));
        assert!(!description.contains(": ") && !description.contains(" #"));
        assert!(is_ours(&text));
        // The marker line the hook recognises once Claude Code fills in the arguments.
        assert!(text.contains("\nglassbox-chat: $ARGUMENTS session=${CLAUDE_SESSION_ID}\n"));
        let expanded = text
            .replace("$ARGUMENTS", "off")
            .replace("${CLAUDE_SESSION_ID}", "abc");
        assert_eq!(
            glassbox_core::chat_cmd::parse(&expanded),
            Some(glassbox_core::chat_cmd::ChatCmd::Off)
        );
        assert_eq!(
            glassbox_core::chat_cmd::marker_session(&expanded),
            Some("abc")
        );
        // No `!` pre-execution: it aborts the skill when permissions do not allow it.
        assert!(!text.contains("!`"));
        // Claude relays what the hook reported; it never claims success on its own.
        assert!(!text.contains("GlassBox is now showing this chat."));
        assert!(text.contains("a line that starts with `GlassBox:`"));
        assert!(text.contains("GlassBox did not report back."));
        assert!(text.contains("Use /glassbox on or /glassbox off."));
    }

    #[test]
    fn install_update_and_uninstall() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("skills").join("glassbox").join("SKILL.md");
        assert_eq!(skill_state(&path), SkillState::Missing);
        // Dry run: nothing written.
        let r = install_skill(&path, true).unwrap();
        assert!(
            matches!(r, SkillInstall::WouldWrite { ref diff } if diff.contains("+name: glassbox"))
        );
        assert!(!path.exists());
        assert_eq!(
            install_skill(&path, false).unwrap(),
            SkillInstall::Written { backup: None }
        );
        assert_eq!(skill_state(&path), SkillState::Current);
        assert_eq!(
            install_skill(&path, false).unwrap(),
            SkillInstall::Unchanged
        );
        // An older GlassBox version (CRLF endings do not count as a change) is replaced and
        // backed up.
        fs::write(&path, skill_text().replace('\n', "\r\n")).unwrap();
        assert_eq!(skill_state(&path), SkillState::Current);
        fs::write(&path, format!("old version\n{SKILL_MARKER}\n")).unwrap();
        assert_eq!(skill_state(&path), SkillState::Outdated);
        let SkillInstall::Written { backup: Some(b) } = install_skill(&path, false).unwrap() else {
            panic!("expected a backup")
        };
        assert!(fs::read_to_string(&b).unwrap().starts_with("old version"));
        assert_eq!(fs::read_to_string(&path).unwrap(), skill_text());
        // Uninstall: dry run keeps it; then it, its backups and the empty folder go.
        assert_eq!(
            uninstall_skill(&path, true).unwrap(),
            SkillUninstall::Removed
        );
        assert!(path.exists());
        assert_eq!(
            uninstall_skill(&path, false).unwrap(),
            SkillUninstall::Removed
        );
        assert!(!path.exists());
        assert!(!path.parent().unwrap().exists());
        assert!(
            path.parent().unwrap().parent().unwrap().exists(),
            "skills/ stays"
        );
        assert_eq!(
            uninstall_skill(&path, false).unwrap(),
            SkillUninstall::Missing
        );
    }

    #[test]
    fn a_foreign_skill_is_never_touched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("glassbox").join("SKILL.md");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mine = "---\nname: glassbox\ndescription: my own\n---\nHello\n";
        fs::write(&path, mine).unwrap();
        assert_eq!(skill_state(&path), SkillState::Foreign);
        assert_eq!(install_skill(&path, false).unwrap(), SkillInstall::Foreign);
        assert_eq!(
            uninstall_skill(&path, false).unwrap(),
            SkillUninstall::Foreign
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), mine);
        assert!(list_backups(&path).is_empty());
    }
}
