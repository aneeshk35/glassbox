//! Locating the GlassBox binaries.
//!
//! All five binaries are installed side by side in one directory (see
//! [`glassbox_core::paths::sibling_binary`]). The CLI resolves that directory from its own
//! location unless `--bin-dir` overrides it.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The CLI itself.
pub const CLI: &str = "glassbox";
/// The desktop app.
pub const APP: &str = "glassbox-app";
/// The MCP server.
pub const MCP: &str = "glassbox-mcp";
/// The MCP stdio proxy.
pub const PROXY: &str = "glassbox-proxy";
/// The Claude Code hook.
pub const HOOK: &str = "glassbox-hook";

/// Every GlassBox binary, in display order.
pub const ALL: [&str; 5] = [CLI, APP, MCP, PROXY, HOOK];

/// The directory that holds the GlassBox binaries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinDir(PathBuf);

impl BinDir {
    /// Uses `dir` (made absolute against the current directory, without resolving symlinks, so
    /// Windows paths never get a `\\?\` prefix).
    pub fn new(dir: &Path) -> Result<Self> {
        let abs = std::path::absolute(dir)
            .with_context(|| format!("cannot make {} absolute", dir.display()))?;
        Ok(Self(abs))
    }

    /// `--bin-dir` if given, else the directory of the running `glassbox` executable.
    pub fn resolve(explicit: Option<&Path>) -> Result<Self> {
        match explicit {
            Some(d) => Self::new(d),
            None => {
                let dir = glassbox_core::paths::exe_dir()
                    .context("cannot determine the directory of the glassbox executable")?;
                Self::new(&dir)
            }
        }
    }

    /// The directory itself.
    pub fn dir(&self) -> &Path {
        &self.0
    }

    /// Absolute path of binary `name` (with `.exe` on Windows).
    pub fn path(&self, name: &str) -> PathBuf {
        self.0
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    }

    /// Absolute path of `name`, or an error explaining how to fix a missing binary.
    pub fn require(&self, name: &str) -> Result<PathBuf> {
        let p = self.path(name);
        if p.is_file() {
            Ok(p)
        } else {
            anyhow::bail!(
                "{} not found at {}. Build all binaries (`cargo build --release`) or pass --bin-dir <dir with the GlassBox binaries>",
                name,
                p.display()
            )
        }
    }
}

/// Native string form of a path for writing into a config file.
pub fn path_string(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// True if `command` (a path or a bare name, as found in a config file) refers to the binary
/// `name`: its file stem, compared case-insensitively, equals `name`.
pub fn command_is(command: &str, name: &str) -> bool {
    let file = command.rsplit(['/', '\\']).next().unwrap_or(command);
    let stem = file
        .strip_suffix(".exe")
        .or_else(|| file.strip_suffix(".EXE"))
        .unwrap_or(file);
    stem.eq_ignore_ascii_case(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_matching() {
        assert!(command_is(
            r"C:\Users\a b\AppData\Local\Programs\GlassBox\bin\glassbox-proxy.exe",
            PROXY
        ));
        assert!(command_is("/Users/x/.local/bin/glassbox-proxy", PROXY));
        assert!(command_is("glassbox-proxy", PROXY));
        assert!(!command_is("/usr/bin/glassbox-proxy-old", PROXY));
        assert!(!command_is("npx", PROXY));
    }

    #[test]
    fn bin_dir_paths_are_absolute() {
        let d = BinDir::new(Path::new("some/rel")).unwrap();
        assert!(d.dir().is_absolute());
        let p = d.path(MCP);
        assert!(p.to_string_lossy().contains("glassbox-mcp"));
        assert!(d.require(MCP).is_err());
    }
}
