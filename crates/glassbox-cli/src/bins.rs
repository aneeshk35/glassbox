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
                "{} not found at {}. {}",
                name,
                p.display(),
                self.missing_advice()
            )
        }
    }

    /// Whether this is a Cargo build directory (`target/debug`, `target/release`, or the same
    /// under a target triple or `CARGO_TARGET_DIR`): Cargo marks its target directory with a
    /// `CACHEDIR.TAG` file.
    pub fn is_cargo_build(&self) -> bool {
        self.0
            .ancestors()
            .skip(1)
            .take(2)
            .any(|d| d.join("CACHEDIR.TAG").is_file())
    }

    /// How to get missing binaries back: build them in a source checkout, otherwise run the
    /// installer from the release download again (the release has no `scripts/` folder and no
    /// Rust toolchain is assumed).
    pub fn missing_advice(&self) -> &'static str {
        if self.is_cargo_build() {
            "Build all binaries (`cargo build --release`) or pass --bin-dir <dir with the GlassBox binaries>."
        } else if cfg!(windows) {
            "Reinstall GlassBox: run install.ps1 from the release zip again (security software may \
             have quarantined the file), or pass --bin-dir <dir with the GlassBox binaries>."
        } else {
            "Reinstall GlassBox: run install.sh from the release download again (security software \
             may have quarantined the file), or pass --bin-dir <dir with the GlassBox binaries>."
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

    #[test]
    fn missing_binary_advice_fits_the_install() {
        let root = tempfile::tempdir().unwrap();
        // A release install: no Cargo around, so no cargo advice.
        let installed = BinDir::new(&root.path().join("GlassBox").join("bin")).unwrap();
        assert!(!installed.is_cargo_build());
        let err = format!("{:#}", installed.require(APP).unwrap_err());
        assert!(err.contains("Reinstall GlassBox"), "{err}");
        assert!(!err.contains("cargo") && !err.contains("scripts/"), "{err}");
        // A source build: Cargo tags its target directory.
        let target = root.path().join("target");
        for dir in [
            target.join("release"),
            target.join("x86_64-unknown-linux-gnu").join("debug"),
        ] {
            std::fs::create_dir_all(&dir).unwrap();
        }
        std::fs::write(
            target.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55",
        )
        .unwrap();
        for dir in [
            target.join("release"),
            target.join("x86_64-unknown-linux-gnu").join("debug"),
        ] {
            let built = BinDir::new(&dir).unwrap();
            assert!(built.is_cargo_build(), "{}", dir.display());
            let err = format!("{:#}", built.require(APP).unwrap_err());
            assert!(err.contains("cargo build --release"), "{err}");
        }
    }
}
