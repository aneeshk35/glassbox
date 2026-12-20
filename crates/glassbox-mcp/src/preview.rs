//! Writing `preview_write` files into the GlassBox preview sandbox, safely.
//!
//! Guarantees:
//! * every path passes [`validate_preview_path`] plus extra portability checks (no Windows device
//!   names, no trailing dots), so nothing can name a location outside the project directory;
//! * no existing path component below the project root (nor the root itself) may be a symlink or
//!   junction, and the canonical parent of every file must lie inside the canonical root;
//! * each file is written to a temp file in its destination directory and renamed over the
//!   target, so the preview server never serves a half-written file.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glassbox_core::mcp_tools::{
    MAX_PREVIEW_FILE_BYTES, MAX_PREVIEW_FILES, PreviewWriteArgs, clip, validate_preview_path,
};

/// Default page opened in the browser.
pub const DEFAULT_ENTRY: &str = "index.html";

/// A validated file to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    /// Normalised `/`-separated relative path.
    pub path: String,
    /// File contents.
    pub content: String,
}

/// Validated `preview_write` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Files in call order (a repeated path keeps only its last occurrence; on Windows and
    /// macOS paths that differ only in case are the same file).
    pub files: Vec<PlannedFile>,
    /// Normalised entry page.
    pub entry: String,
}

/// Checks counts, sizes and paths. Returns a message suitable for the model on failure.
pub fn plan(args: PreviewWriteArgs) -> Result<Plan, String> {
    if args.files.len() > MAX_PREVIEW_FILES {
        return Err(format!(
            "too many files: {} (at most {MAX_PREVIEW_FILES} per call; split into several calls)",
            args.files.len()
        ));
    }
    let entry = match args.entry.as_deref() {
        Some(e) => checked_path(e).map_err(|m| format!("entry: {m}"))?,
        None => DEFAULT_ENTRY.to_string(),
    };
    let mut files: Vec<PlannedFile> = Vec::with_capacity(args.files.len());
    for (i, f) in args.files.into_iter().enumerate() {
        if f.content.len() > MAX_PREVIEW_FILE_BYTES {
            return Err(format!(
                "files[{i}] '{}' is {} bytes; the limit is {MAX_PREVIEW_FILE_BYTES} bytes per file",
                clip(&f.path),
                f.content.len()
            ));
        }
        let path = checked_path(&f.path).map_err(|m| format!("files[{i}]: {m}"))?;
        files.retain(|existing| !same_file(&existing.path, &path));
        files.push(PlannedFile {
            path,
            content: f.content,
        });
    }
    Ok(Plan { files, entry })
}

/// Whether two normalised preview paths name the same file on this platform's usual file system
/// (case-insensitive NTFS and APFS; case-sensitive elsewhere). Paths are ASCII-only.
fn same_file(a: &str, b: &str) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// [`validate_preview_path`] plus checks for names that are unsafe or ambiguous on Windows.
fn checked_path(path: &str) -> Result<String, String> {
    let normalised = validate_preview_path(path)?;
    for part in normalised.split('/') {
        if part.ends_with('.') {
            return Err(format!(
                "preview path '{}': components must not end with '.'",
                clip(path)
            ));
        }
        let stem = part.split('.').next().unwrap_or(part).to_ascii_uppercase();
        let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit());
        if reserved {
            return Err(format!(
                "preview path '{}': '{part}' is a reserved device name",
                clip(path)
            ));
        }
    }
    Ok(normalised)
}

/// Writes every planned file below `root` (created if missing). Stops at the first failure and
/// returns the paths already written together with the error.
pub fn write_all(root: &Path, files: &[PlannedFile]) -> Result<(), (Vec<String>, String)> {
    let canonical_root = prepare_root(root).map_err(|e| (Vec::new(), e))?;
    let mut written = Vec::with_capacity(files.len());
    for f in files {
        match write_one(root, &canonical_root, f) {
            Ok(()) => written.push(f.path.clone()),
            Err(e) => return Err((written, format!("{}: {e}", f.path))),
        }
    }
    Ok(())
}

fn prepare_root(root: &Path) -> Result<PathBuf, String> {
    create_private_dir_all(root)
        .map_err(|e| format!("cannot create preview directory {}: {e}", root.display()))?;
    let meta = fs::symlink_metadata(root)
        .map_err(|e| format!("cannot inspect preview directory {}: {e}", root.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!(
            "refusing to write: preview directory {} is a link or not a directory",
            root.display()
        ));
    }
    make_private(root)
        .map_err(|e| format!("cannot restrict preview directory {}: {e}", root.display()))?;
    fs::canonicalize(root)
        .map_err(|e| format!("cannot resolve preview directory {}: {e}", root.display()))
}

/// Creates `dir` and any missing parents; on Unix they are created owner-only (0700), so other
/// local users cannot list or read the pages Claude wrote.
fn create_private_dir_all(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// On Unix, sets the project folder and the sandbox above it (`<data dir>/preview`) to 0700 when
/// they are more open, e.g. created by an older version under umask 022. A sandbox owned by
/// someone else is left alone; the project folder must be ours.
#[cfg(unix)]
fn make_private(root: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let restrict = |dir: &Path| -> io::Result<()> {
        let mode = fs::metadata(dir)?.permissions().mode();
        if mode & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(mode & 0o700))?;
        }
        Ok(())
    };
    if let Some(sandbox) = root.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = restrict(sandbox);
    }
    restrict(root)
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn make_private(_root: &Path) -> io::Result<()> {
    // Windows: the data directory is under %LOCALAPPDATA%, which only the user (plus SYSTEM and
    // administrators) can read.
    Ok(())
}

fn write_one(root: &Path, canonical_root: &Path, f: &PlannedFile) -> Result<(), String> {
    let parts: Vec<&str> = f.path.split('/').collect();
    let Some((name, dirs)) = parts.split_last() else {
        return Err("empty path".into());
    };
    let mut dir = root.to_path_buf();
    for d in dirs {
        dir.push(d);
        ensure_real_dir(&dir)?;
    }
    let canonical_dir =
        fs::canonicalize(&dir).map_err(|e| format!("cannot resolve directory: {e}"))?;
    if !canonical_dir.starts_with(canonical_root) {
        return Err("refusing to write outside the preview directory".into());
    }
    let target = dir.join(name);
    match fs::symlink_metadata(&target) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err("refusing to write through a symlink".into());
        }
        Ok(m) if m.is_dir() => return Err("a directory with this name exists".into()),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot inspect: {e}")),
    }
    write_atomic(&dir, name, &target, f.content.as_bytes())
        .map_err(|e| format!("write failed: {e}"))
}

/// Makes sure `dir` exists as a real directory (not a symlink or junction), creating it if needed.
fn ensure_real_dir(dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(m) if m.file_type().is_symlink() => Err(format!(
            "refusing to write through symlinked directory '{}'",
            tail(dir)
        )),
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(format!("'{}' exists and is not a directory", tail(dir))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::create_dir(dir) {
            Ok(()) => Ok(()),
            // Created concurrently: re-check what is there now.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => match fs::symlink_metadata(dir) {
                Ok(m) if m.is_dir() && !m.file_type().is_symlink() => Ok(()),
                _ => Err(format!("'{}' is not a usable directory", tail(dir))),
            },
            Err(e) => Err(format!("cannot create directory '{}': {e}", tail(dir))),
        },
        Err(e) => Err(format!("cannot inspect '{}': {e}", tail(dir))),
    }
}

fn tail(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn write_atomic(dir: &Path, name: &str, target: &Path, bytes: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{name}.{}.{n}.gbtmp", std::process::id()));
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.flush()?;
        drop(file);
        rename_with_retry(&tmp, target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// `rename` replaces an existing target on every platform; on Windows a virus scanner or indexer
/// may hold the target briefly, so retry a few times.
fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 3 && e.kind() == io::ErrorKind::PermissionDenied => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::mcp_tools::PreviewFile;

    fn args(files: &[(&str, &str)]) -> PreviewWriteArgs {
        PreviewWriteArgs {
            files: files
                .iter()
                .map(|(p, c)| PreviewFile {
                    path: (*p).into(),
                    content: (*c).into(),
                })
                .collect(),
            project: None,
            entry: None,
            open: None,
        }
    }

    #[test]
    fn plan_validates() {
        let p = plan(args(&[
            ("index.html", "a"),
            ("css\\site.css", "b"),
            ("index.html", "c"),
        ]))
        .unwrap();
        assert_eq!(p.entry, "index.html");
        let paths: Vec<&str> = p.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["css/site.css", "index.html"]);

        for bad in [
            "../x.html",
            "/abs",
            "C:/x",
            "nul.txt",
            "a/con",
            "com1.js",
            "x.",
            "a/.../b",
        ] {
            assert!(plan(args(&[(bad, "")])).is_err(), "{bad}");
        }
        assert!(plan(args(&[("com10.js", ""), ("console.js", "")])).is_ok());

        let big = "x".repeat(MAX_PREVIEW_FILE_BYTES + 1);
        assert!(
            plan(args(&[("big.js", &big)]))
                .unwrap_err()
                .contains("limit")
        );

        let many: Vec<(String, String)> = (0..=MAX_PREVIEW_FILES)
            .map(|i| (format!("f{i}.js"), String::new()))
            .collect();
        let many: Vec<(&str, &str)> = many.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert!(plan(args(&many)).unwrap_err().contains("too many"));

        let mut a = args(&[]);
        a.entry = Some("../evil.html".into());
        assert!(plan(a).unwrap_err().starts_with("entry"));
    }

    #[test]
    fn duplicate_paths_follow_file_system_case_rules() {
        let p = plan(args(&[("Index.html", "A"), ("index.html", "B")])).unwrap();
        let got: Vec<(&str, &str)> = p
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.content.as_str()))
            .collect();
        if cfg!(any(windows, target_os = "macos")) {
            assert_eq!(got, [("index.html", "B")]);
        } else {
            assert_eq!(got, [("Index.html", "A"), ("index.html", "B")]);
        }
    }

    #[test]
    fn errors_do_not_echo_huge_input() {
        let huge_bad = format!("{}.", "a".repeat(2_000_000));
        let big_content = "x".repeat(MAX_PREVIEW_FILE_BYTES + 1);
        for a in [
            args(&[(huge_bad.as_str(), "")]),
            args(&[("ok/a./b".repeat(200_000).as_str(), "")]),
            args(&[(huge_bad.as_str(), big_content.as_str())]),
        ] {
            let err = plan(a).unwrap_err();
            assert!(err.len() < 500, "{} bytes", err.len());
        }
    }

    #[test]
    fn writes_and_replaces_atomically() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("preview").join("demo");
        let p = plan(args(&[
            ("index.html", "<h1>1</h1>"),
            ("js/deep/app.js", "let a=1;"),
        ]))
        .unwrap();
        write_all(&root, &p.files).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("index.html")).unwrap(),
            "<h1>1</h1>"
        );
        assert_eq!(
            fs::read_to_string(root.join("js/deep/app.js")).unwrap(),
            "let a=1;"
        );

        let p = plan(args(&[("index.html", "<h1>2</h1>")])).unwrap();
        write_all(&root, &p.files).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("index.html")).unwrap(),
            "<h1>2</h1>"
        );
        let leftovers = fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".gbtmp"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn reports_partial_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("p");
        fs::create_dir_all(root.join("taken")).unwrap();
        let p = plan(args(&[
            ("ok.html", "1"),
            ("taken", "2"),
            ("later.html", "3"),
        ]))
        .unwrap();
        let (written, err) = write_all(&root, &p.files).unwrap_err();
        assert_eq!(written, ["ok.html"]);
        assert!(err.starts_with("taken"), "{err}");
        assert!(!root.join("later.html").exists());
    }

    #[test]
    fn refuses_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let root = tmp.path().join("root");
        fs::create_dir_all(&root).unwrap();
        if !make_dir_link(&outside, &root.join("link")) {
            eprintln!("skipping: cannot create a directory link here");
            return;
        }
        let p = plan(args(&[("link/evil.html", "x")])).unwrap();
        let (_, err) = write_all(&root, &p.files).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert!(!outside.join("evil.html").exists());

        // A symlinked project root is refused too.
        let p = plan(args(&[("a.html", "x")])).unwrap();
        assert!(write_all(&root.join("link"), &p.files).is_err());
        assert!(!outside.join("a.html").exists());
    }

    /// The sandbox and project folders are owner-only on Unix, also when an older version left
    /// them readable.
    #[cfg(unix)]
    #[test]
    fn sandbox_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let sandbox = tmp.path().join("data").join("preview");
        let p = plan(args(&[("index.html", "x")])).unwrap();
        write_all(&sandbox.join("demo"), &p.files).unwrap();
        let mode = |d: &Path| fs::metadata(d).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&sandbox), 0o700);
        assert_eq!(mode(&sandbox.join("demo")), 0o700);

        // Left 0755 by an older version: tightened on the next write.
        fs::set_permissions(&sandbox, fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir(sandbox.join("old")).unwrap();
        fs::set_permissions(sandbox.join("old"), fs::Permissions::from_mode(0o755)).unwrap();
        write_all(&sandbox.join("old"), &p.files).unwrap();
        assert_eq!(mode(&sandbox), 0o700);
        assert_eq!(mode(&sandbox.join("old")), 0o700);
    }

    #[cfg(unix)]
    fn make_dir_link(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn make_dir_link(target: &Path, link: &Path) -> bool {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        // Symlinks need a privilege; a junction does not and must be refused just the same.
        std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    #[cfg(not(any(unix, windows)))]
    fn make_dir_link(_target: &Path, _link: &Path) -> bool {
        false
    }
}
