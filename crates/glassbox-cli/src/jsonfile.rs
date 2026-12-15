//! Safe read-modify-write of JSON config files that belong to the user.
//!
//! Every edit GlassBox makes to a Claude config goes through [`edit_json_file`], which:
//!
//! * refuses to touch a file that is not valid JSON (it never "repairs" a user's config),
//! * preserves key order (the crate enables `serde_json/preserve_order`), unknown keys, a UTF-8
//!   byte-order mark and CRLF line endings,
//! * writes with two-space indentation,
//! * is a no-op when nothing changes (idempotent: no backup, no write),
//! * in dry-run mode only returns a unified diff,
//! * otherwise copies the original to `<file>.glassbox-backup-<unix-ms>` (keeping at most
//!   [`MAX_BACKUPS`] per file) and replaces the file atomically (temp file in the same directory,
//!   then rename),
//! * follows symbolic links when writing: a `settings.json` that links into a dotfiles repository
//!   stays a link and the file it points to is updated (see [`resolve_write_target`]).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value};

/// Suffix that marks GlassBox backups: `<file>.glassbox-backup-<unix-ms>`.
pub const BACKUP_INFIX: &str = ".glassbox-backup-";

/// Backups kept per file; older ones are deleted after a successful write.
pub const MAX_BACKUPS: usize = 10;

/// Largest config file GlassBox will read (Claude configs are a few KiB; anything this large is
/// not something we should be rewriting).
pub const MAX_CONFIG_BYTES: u64 = 16 * 1024 * 1024;

/// A parsed config file plus the formatting details needed to write it back faithfully.
#[derive(Clone, Debug, PartialEq)]
pub struct JsonDoc {
    /// The parsed value (an empty object when the file does not exist or is empty).
    pub value: Value,
    /// The exact original text (empty when the file did not exist).
    pub original: String,
    /// Whether the file existed.
    pub existed: bool,
    /// The original started with a UTF-8 BOM.
    pub bom: bool,
    /// The original used `\r\n` line endings.
    pub crlf: bool,
}

/// What [`edit_json_file`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditOutcome {
    /// The edit produced identical JSON; the file was not touched.
    Unchanged,
    /// Dry run: the file would change as described by this unified diff.
    WouldChange {
        /// Unified diff of the change.
        diff: String,
    },
    /// The file was written. `backup` is the copy of the original, if there was one.
    Written {
        /// Unified diff of the change.
        diff: String,
        /// Copy of the original file, if it existed.
        backup: Option<PathBuf>,
    },
}

impl EditOutcome {
    /// True for [`EditOutcome::WouldChange`] and [`EditOutcome::Written`].
    pub fn changed(&self) -> bool {
        !matches!(self, EditOutcome::Unchanged)
    }
}

/// Parses config text. Empty or whitespace-only text is an empty object. A leading BOM is
/// accepted. The top level must be an object.
pub fn parse_doc(text: &str, existed: bool) -> Result<JsonDoc> {
    let bom = text.starts_with('\u{feff}');
    let body = text.trim_start_matches('\u{feff}');
    let crlf = body.contains("\r\n");
    let value = if body.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str::<Value>(body).context("not valid JSON")?
    };
    if !value.is_object() {
        bail!("top-level JSON value is not an object");
    }
    Ok(JsonDoc {
        value,
        original: text.to_string(),
        existed,
        bom,
        crlf,
    })
}

/// Reads and parses a config file; a missing file is an empty document.
pub fn read_doc(path: &Path) -> Result<JsonDoc> {
    match fs::metadata(path) {
        Ok(meta) => {
            if !meta.is_file() {
                bail!("{} is not a regular file", path.display());
            }
            if meta.len() > MAX_CONFIG_BYTES {
                bail!(
                    "{} is larger than {} bytes; refusing to edit it",
                    path.display(),
                    MAX_CONFIG_BYTES
                );
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return parse_doc("", false);
        }
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| anyhow::anyhow!("{} is not UTF-8 text", path.display()))?;
    parse_doc(&text, true).with_context(|| {
        format!(
            "{} could not be parsed; fix or remove it first (GlassBox never rewrites invalid JSON)",
            path.display()
        )
    })
}

/// Serialises `value` the way GlassBox writes configs: two-space indentation, trailing newline,
/// keeping the document's BOM and line-ending style.
pub fn render(value: &Value, bom: bool, crlf: bool) -> String {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string());
    text.push('\n');
    if crlf {
        text = text.replace('\n', "\r\n");
    }
    if bom {
        text.insert(0, '\u{feff}');
    }
    text
}

/// Unified diff between two texts, labelled with `path`.
pub fn unified_diff(path: &Path, old: &str, new: &str) -> String {
    let label = path.display().to_string();
    let old = old.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let new = new.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    similar::TextDiff::from_lines(&old, &new)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{label}"), &format!("b/{label}"))
        .to_string()
}

/// Reads `path`, applies `edit` to its JSON value and writes it back (see the module docs).
///
/// `edit` returns an arbitrary report value that is passed through. The file is only written
/// when the resulting JSON differs from the original JSON.
pub fn edit_json_file<R>(
    path: &Path,
    dry_run: bool,
    edit: impl FnOnce(&mut Value) -> Result<R>,
) -> Result<(EditOutcome, R)> {
    let doc = read_doc(path)?;
    let before = doc.value.clone();
    let mut value = doc.value.clone();
    let report = edit(&mut value)?;
    if value == before && doc.existed {
        return Ok((EditOutcome::Unchanged, report));
    }
    if value == before && !doc.existed && is_empty_object(&value) {
        // Nothing to write and nothing there: do not create an empty file.
        return Ok((EditOutcome::Unchanged, report));
    }
    let new_text = render(&value, doc.bom, doc.crlf);
    let diff = unified_diff(path, &doc.original, &new_text);
    if dry_run {
        return Ok((EditOutcome::WouldChange { diff }, report));
    }
    let backup = if doc.existed {
        Some(backup_file(path)?)
    } else {
        None
    };
    write_atomic(path, new_text.as_bytes())?;
    prune_backups(path, MAX_BACKUPS);
    Ok((EditOutcome::Written { diff, backup }, report))
}

fn is_empty_object(v: &Value) -> bool {
    v.as_object().is_some_and(Map::is_empty)
}

/// Copies `path` to `<path>.glassbox-backup-<unix-ms>` and returns the backup path. If that name
/// is taken (two edits in the same millisecond) a counter is appended.
pub fn backup_file(path: &Path) -> Result<PathBuf> {
    let ms = glassbox_core::now_ms();
    let base = format!("{}{BACKUP_INFIX}{ms}", path.display());
    let mut candidate = PathBuf::from(&base);
    let mut n = 1u32;
    while candidate.exists() {
        candidate = PathBuf::from(format!("{base}-{n}"));
        n += 1;
        if n > 1000 {
            bail!("cannot find a free backup name for {}", path.display());
        }
    }
    fs::copy(path, &candidate).with_context(|| {
        format!(
            "cannot back up {} to {}",
            path.display(),
            candidate.display()
        )
    })?;
    Ok(candidate)
}

/// Lists existing GlassBox backups of `path`, oldest first.
pub fn list_backups(path: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Vec::new();
    };
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let prefix = format!("{}{BACKUP_INFIX}", name.to_string_lossy());
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = rd
        .filter_map(Result::ok)
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_prefix(&prefix)
                .map(|suffix| (suffix.to_string(), e.path()))
        })
        .collect();
    // Sort by the numeric timestamp, then by the full suffix (for "-n" collision counters).
    found.sort_by(|(a, _), (b, _)| {
        let ka = backup_sort_key(a);
        let kb = backup_sort_key(b);
        ka.cmp(&kb).then_with(|| a.cmp(b))
    });
    found.into_iter().map(|(_, p)| p).collect()
}

fn backup_sort_key(suffix: &str) -> (u64, u32) {
    let mut parts = suffix.splitn(2, '-');
    let ms = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let n = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (ms, n)
}

/// Deletes all but the newest `keep` backups of `path`. Errors are ignored (best effort).
pub fn prune_backups(path: &Path, keep: usize) {
    let backups = list_backups(path);
    if backups.len() <= keep {
        return;
    }
    for old in &backups[..backups.len() - keep] {
        let _ = fs::remove_file(old);
    }
}

/// Most symbolic links followed when resolving a write target (the usual OS limit is 40).
const MAX_SYMLINK_HOPS: usize = 40;

/// The file a write to `path` must replace: `path` itself, or, if `path` is a symbolic link, the
/// file at the end of the link chain. Relative link targets are resolved against the directory of
/// the link that holds them. A dangling link resolves to the missing file it points to.
pub fn resolve_write_target(path: &Path) -> Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..MAX_SYMLINK_HOPS {
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let link = fs::read_link(&current)
                    .with_context(|| format!("cannot read the link {}", current.display()))?;
                current = if link.is_absolute() {
                    link
                } else {
                    match current.parent() {
                        Some(dir) => dir.join(link),
                        None => link,
                    }
                };
            }
            _ => return Ok(current),
        }
    }
    bail!(
        "{} is a chain of more than {MAX_SYMLINK_HOPS} symbolic links; refusing to write it",
        path.display()
    )
}

/// Writes `bytes` to `path` atomically: a temp file in the same directory is written, flushed to
/// disk and renamed over the destination. Parent directories are created as needed.
///
/// If `path` is a symbolic link, the link is kept and the file it points to is replaced instead
/// (temp file in the target's directory). When that directory cannot be written (e.g. a
/// read-only Nix store) the write fails with an error; the link is never replaced by a regular
/// file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let target = resolve_write_target(path)?;
    let via = if target == path {
        String::new()
    } else {
        format!(" (the file {} links to)", path.display())
    };
    let dir = match target.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::create_dir_all(&dir).with_context(|| format!("cannot create {}{via}", dir.display()))?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".glassbox-tmp-")
        .tempfile_in(&dir)
        .with_context(|| format!("cannot create a temp file in {}{via}", dir.display()))?;
    tmp.write_all(bytes)
        .and_then(|()| tmp.flush())
        .and_then(|()| tmp.as_file().sync_all())
        .with_context(|| format!("cannot write a temp file in {}{via}", dir.display()))?;
    // Keep the original file's permissions (e.g. 0600 on a settings file).
    if let Ok(meta) = fs::metadata(&target) {
        let _ = fs::set_permissions(tmp.path(), meta.permissions());
    }
    tmp.persist(&target)
        .map_err(|e| anyhow::anyhow!("cannot replace {}{via}: {}", target.display(), e.error))?;
    Ok(())
}

/// Returns `obj[key]` as a mutable object, inserting `{}` if absent. Fails if the key holds a
/// non-object (GlassBox never overwrites a user's value of an unexpected type).
pub fn object_entry<'a>(obj: &'a mut Value, key: &str) -> Result<&'a mut Map<String, Value>> {
    let map = obj
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("expected a JSON object"))?;
    let entry = map
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    entry
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("\"{key}\" is not a JSON object; refusing to modify it"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_handles_bom_crlf_and_empty() {
        let d = parse_doc("\u{feff}{\r\n  \"a\": 1\r\n}\r\n", true).unwrap();
        assert!(d.bom && d.crlf);
        assert_eq!(d.value, json!({"a":1}));
        let e = parse_doc("  \n", true).unwrap();
        assert_eq!(e.value, json!({}));
        assert!(parse_doc("[1]", true).is_err());
        assert!(parse_doc("{bad", true).is_err());
    }

    #[test]
    fn render_round_trips_style() {
        let v = json!({"z":1,"a":{"b":[]}});
        let s = render(&v, false, false);
        assert_eq!(s, "{\n  \"z\": 1,\n  \"a\": {\n    \"b\": []\n  }\n}\n");
        let s = render(&v, true, true);
        assert!(s.starts_with('\u{feff}'));
        assert!(s.contains("\r\n") && !s.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn edit_is_idempotent_and_backs_up() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.json");
        fs::write(&p, "{\"keep\": true}").unwrap();
        let (o, ()) = edit_json_file(&p, false, |v| {
            v["x"] = json!(1);
            Ok(())
        })
        .unwrap();
        let EditOutcome::Written { backup, .. } = o else {
            panic!("expected write")
        };
        let backup = backup.unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), "{\"keep\": true}");
        assert_eq!(
            fs::read_to_string(&p).unwrap(),
            "{\n  \"keep\": true,\n  \"x\": 1\n}\n"
        );
        let (o, ()) = edit_json_file(&p, false, |v| {
            v["x"] = json!(1);
            Ok(())
        })
        .unwrap();
        assert_eq!(o, EditOutcome::Unchanged);
        assert_eq!(list_backups(&p).len(), 1);
    }

    #[test]
    fn dry_run_does_not_write() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.json");
        fs::write(&p, "{}").unwrap();
        let (o, ()) = edit_json_file(&p, true, |v| {
            v["x"] = json!(1);
            Ok(())
        })
        .unwrap();
        let EditOutcome::WouldChange { diff } = o else {
            panic!("expected dry run")
        };
        assert!(diff.contains("+  \"x\": 1"), "{diff}");
        assert_eq!(fs::read_to_string(&p).unwrap(), "{}");
        assert!(list_backups(&p).is_empty());
    }

    #[test]
    fn invalid_json_is_never_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.json");
        fs::write(&p, "{ \"a\": 1, }").unwrap();
        let r = edit_json_file(&p, false, |v| {
            v["x"] = json!(1);
            Ok(())
        });
        assert!(r.is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "{ \"a\": 1, }");
    }

    #[test]
    fn missing_file_is_created_without_backup() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub").join("c.json");
        let (o, ()) = edit_json_file(&p, false, |v| {
            v["x"] = json!(1);
            Ok(())
        })
        .unwrap();
        assert!(matches!(o, EditOutcome::Written { backup: None, .. }));
        assert!(p.exists());
        // Removing nothing from a missing file creates nothing.
        let q = dir.path().join("none.json");
        let (o, ()) = edit_json_file(&q, false, |_| Ok(())).unwrap();
        assert_eq!(o, EditOutcome::Unchanged);
        assert!(!q.exists());
    }

    #[test]
    fn backups_are_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.json");
        fs::write(&p, "{}").unwrap();
        for i in 0..(MAX_BACKUPS + 3) {
            fs::write(
                dir.path().join(format!("c.json{BACKUP_INFIX}{}", 1000 + i)),
                "{}",
            )
            .unwrap();
        }
        prune_backups(&p, MAX_BACKUPS);
        let left = list_backups(&p);
        assert_eq!(left.len(), MAX_BACKUPS);
        assert!(left[0].to_string_lossy().ends_with("1003"));
    }

    #[test]
    fn object_entry_refuses_wrong_type() {
        let mut v = json!({"mcpServers": 3});
        assert!(object_entry(&mut v, "mcpServers").is_err());
        let mut v = json!({});
        object_entry(&mut v, "mcpServers").unwrap();
        assert_eq!(v, json!({"mcpServers":{}}));
    }

    /// Creates a file symlink; `false` if the platform does not allow it here (Windows without
    /// Developer Mode or the symlink privilege).
    fn try_symlink(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, link).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    #[test]
    fn symlinked_config_stays_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let dotfiles = dir.path().join("dotfiles");
        let live = dir.path().join("live");
        fs::create_dir_all(&dotfiles).unwrap();
        fs::create_dir_all(&live).unwrap();
        let target = dotfiles.join("settings.json");
        fs::write(&target, "{\"keep\": true}").unwrap();
        let link = live.join("settings.json");
        // A relative link, as GNU stow creates them. Built from components: Windows cannot follow
        // a symlink whose target uses `/` separators.
        let rel = Path::new("..").join("dotfiles").join("settings.json");
        if !try_symlink(&rel, &link) {
            eprintln!("skipping: cannot create symlinks on this system");
            return;
        }
        assert_eq!(resolve_write_target(&link).unwrap(), live.join(&rel));
        let (o, ()) = edit_json_file(&link, false, |v| {
            v["x"] = json!(1);
            Ok(())
        })
        .unwrap();
        let EditOutcome::Written { backup, .. } = o else {
            panic!("expected write")
        };
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let expected = "{\n  \"keep\": true,\n  \"x\": 1\n}\n";
        assert_eq!(fs::read_to_string(&target).unwrap(), expected);
        assert_eq!(fs::read_to_string(&link).unwrap(), expected);
        // The backup holds the old content and sits next to the path the user knows.
        let backup = backup.unwrap();
        assert_eq!(backup.parent().unwrap(), live);
        assert_eq!(fs::read_to_string(&backup).unwrap(), "{\"keep\": true}");
        // No temp files were left behind in either directory.
        for d in [&dotfiles, &live] {
            assert!(fs::read_dir(d).unwrap().filter_map(Result::ok).all(|e| {
                !e.file_name()
                    .to_string_lossy()
                    .starts_with(".glassbox-tmp-")
            }));
        }
    }

    #[test]
    fn chained_and_dangling_links_resolve() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.json");
        let a = dir.path().join("a.json");
        let b = dir.path().join("b.json");
        if !try_symlink(&real, &a) || !try_symlink(&a, &b) {
            eprintln!("skipping: cannot create symlinks on this system");
            return;
        }
        // `real.json` does not exist yet: the write creates it and keeps both links.
        assert_eq!(resolve_write_target(&b).unwrap(), real);
        write_atomic(&b, b"{}\n").unwrap();
        assert_eq!(fs::read_to_string(&real).unwrap(), "{}\n");
        assert!(fs::symlink_metadata(&a).unwrap().file_type().is_symlink());
        assert!(fs::symlink_metadata(&b).unwrap().file_type().is_symlink());
        // A plain path resolves to itself.
        assert_eq!(resolve_write_target(&real).unwrap(), real);
    }
}
