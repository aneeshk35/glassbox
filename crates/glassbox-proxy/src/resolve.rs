//! Resolving the wrapped server's program.
//!
//! On Windows, `CreateProcess` only finds `.exe` files by itself, while MCP configs say `npx` or
//! `uvx` and mean `npx.cmd` / `uvx.exe`. [`resolve_program`] therefore searches `PATH` with every
//! `PATHEXT` extension, the way `cmd.exe` does, and hands the full path to
//! [`std::process::Command`], which (since Rust 1.77) escapes arguments for `.cmd`/`.bat` targets
//! safely and refuses arguments it cannot escape. On Unix the command is used as given and
//! `execvp` does the `PATH` search.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Extensions tried when `PATHEXT` is unset or empty.
const DEFAULT_PATHEXT: &[&str] = &[".COM", ".EXE", ".BAT", ".CMD"];

/// The program to hand to [`std::process::Command::new`] for `command`.
pub fn resolve_program(command: &OsStr) -> PathBuf {
    #[cfg(windows)]
    {
        let path = std::env::var_os("PATH");
        let pathext = std::env::var_os("PATHEXT");
        if let Some(found) =
            resolve_windows(command, path.as_deref(), pathext.as_deref(), &|p: &Path| {
                p.is_file()
            })
        {
            return found;
        }
    }
    PathBuf::from(command)
}

/// Windows-style lookup, independent of the host OS so it can be unit-tested everywhere.
///
/// * A command whose extension is listed in `PATHEXT` is looked up as is.
/// * Otherwise each `PATHEXT` extension is appended in order; a command with some other
///   extension (`server.js`) is finally tried as is.
/// * A command containing a directory part (`\`, `/` or a drive colon) is checked only at that
///   location; a bare name is searched in each `PATH` entry in order (quotes around entries are
///   removed, empty entries skipped).
///
/// Returns `None` if nothing matched, in which case the caller uses the command unchanged and
/// lets the spawn report "not found".
#[cfg_attr(not(windows), allow(dead_code))]
pub fn resolve_windows(
    command: &OsStr,
    path: Option<&OsStr>,
    pathext: Option<&OsStr>,
    is_file: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let text = command.to_string_lossy();
    if text.is_empty() {
        return None;
    }
    let exts = pathext_list(pathext);
    let ext = Path::new(command)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()));
    let executable_ext = ext
        .as_deref()
        .is_some_and(|e| exts.iter().any(|x| x.eq_ignore_ascii_case(e)));

    let try_base = |base: &Path| -> Option<PathBuf> {
        if executable_ext {
            return is_file(base).then(|| base.to_path_buf());
        }
        for x in &exts {
            let mut candidate: OsString = base.as_os_str().to_os_string();
            candidate.push(x);
            let candidate = PathBuf::from(candidate);
            if is_file(&candidate) {
                return Some(candidate);
            }
        }
        (ext.is_some() && is_file(base)).then(|| base.to_path_buf())
    };

    if text.contains(['\\', '/', ':']) {
        return try_base(Path::new(command));
    }
    let path = path?.to_string_lossy().into_owned();
    path.split(';')
        .map(|entry| entry.trim().trim_matches('"'))
        .filter(|entry| !entry.is_empty())
        .find_map(|dir| try_base(&Path::new(dir).join(command)))
}

fn pathext_list(pathext: Option<&OsStr>) -> Vec<String> {
    let list: Vec<String> = pathext
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|e| e.starts_with('.') && e.len() > 1)
        .map(str::to_string)
        .collect();
    if list.is_empty() {
        DEFAULT_PATHEXT.iter().map(|s| (*s).to_string()).collect()
    } else {
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows file systems are case-insensitive, and `PATHEXT` is usually upper case.
    fn same(a: &Path, b: &Path) -> bool {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }

    fn fs(files: &[PathBuf]) -> impl Fn(&Path) -> bool + '_ {
        move |p: &Path| files.iter().any(|f| same(f, p))
    }

    /// Lower-cases a result for comparison.
    fn low(p: Option<PathBuf>) -> Option<String> {
        p.map(|p| p.to_string_lossy().to_ascii_lowercase())
    }

    fn some(p: PathBuf) -> Option<String> {
        low(Some(p))
    }

    const PATH: &str = r#"C:\Windows\System32;"C:\Program Files\nodejs";;C:\Users\me\.local\bin"#;
    const PATHEXT: &str = ".COM;.EXE;.BAT;.CMD;.PY";

    fn resolve(cmd: &str, files: &[PathBuf]) -> Option<String> {
        low(resolve_windows(
            OsStr::new(cmd),
            Some(OsStr::new(PATH)),
            Some(OsStr::new(PATHEXT)),
            &fs(files),
        ))
    }

    #[test]
    fn npx_resolves_to_cmd_shim() {
        let node = Path::new(r"C:\Program Files\nodejs");
        let files = vec![node.join("npx"), node.join("npx.cmd")];
        assert_eq!(resolve("npx", &files), some(node.join("npx.cmd")));
    }

    #[test]
    fn pathext_order_and_path_order() {
        let a = Path::new(r"C:\Windows\System32");
        let b = Path::new(r"C:\Users\me\.local\bin");
        let files = vec![a.join("uvx.cmd"), b.join("uvx.exe"), a.join("uvx.exe")];
        assert_eq!(resolve("uvx", &files), some(a.join("uvx.exe")));
        assert_eq!(
            resolve("UVX.CMD", &[a.join("UVX.CMD")]),
            some(a.join("UVX.CMD"))
        );
    }

    #[test]
    fn explicit_executable_extension_is_exact() {
        let b = Path::new(r"C:\Users\me\.local\bin");
        let files = vec![b.join("tool.exe.cmd")];
        assert_eq!(resolve("tool.exe", &files), None);
        assert_eq!(
            resolve("tool.exe", &[b.join("tool.exe")]),
            some(b.join("tool.exe"))
        );
    }

    #[test]
    fn dotted_names_get_extensions() {
        let b = Path::new(r"C:\Users\me\.local\bin");
        assert_eq!(
            resolve("python3.12", &[b.join("python3.12.exe")]),
            some(b.join("python3.12.exe"))
        );
    }

    #[test]
    fn paths_are_not_searched() {
        let direct = PathBuf::from(r"D:\srv\server");
        let with_ext = PathBuf::from(r"D:\srv\server.bat");
        assert_eq!(
            resolve(r"D:\srv\server", std::slice::from_ref(&with_ext)),
            some(with_ext)
        );
        assert_eq!(resolve(r"D:\srv\server", &[direct]), None);
        let node = Path::new(r"C:\Program Files\nodejs");
        assert_eq!(resolve(r".\npx", &[node.join("npx.cmd")]), None);
    }

    #[test]
    fn missing_and_defaults() {
        assert_eq!(resolve("nothing", &[]), None);
        assert_eq!(resolve("", &[]), None);
        let a = Path::new(r"C:\Windows\System32");
        assert_eq!(
            low(resolve_windows(
                OsStr::new("where"),
                Some(OsStr::new(PATH)),
                None,
                &fs(&[a.join("where.exe")])
            )),
            some(a.join("where.exe"))
        );
        assert_eq!(resolve_windows(OsStr::new("x"), None, None, &fs(&[])), None);
    }
}
