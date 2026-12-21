//! Command-line flags (tiny manual parser; the app has only a handful of flags).

use crate::settings::{GraphicsSetting, QualitySetting};

/// Parsed command line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Args {
    /// `--hud`: start in HUD mode (the small translucent overlay).
    pub hud: bool,
    /// `--pinned`: start always-on-top.
    pub pinned: bool,
    /// `--quality low|medium|high`: overrides the saved quality for this run.
    pub quality: Option<QualitySetting>,
    /// `--graphics auto|gl|native`: overrides the saved graphics API for this run.
    pub graphics: Option<GraphicsSetting>,
    /// `--version` / `-V`.
    pub version: bool,
    /// `--help` / `-h`.
    pub help: bool,
    /// Arguments that were not understood (reported as warnings, never fatal: the app may be
    /// launched by other tools with flags from a newer version).
    pub unknown: Vec<String>,
}

/// Usage text for `--help`.
pub const USAGE: &str = "\
glassbox-app: real-time visualizer of what Claude is doing

USAGE:
    glassbox-app [--hud] [--pinned] [--quality low|medium|high] [--graphics auto|gl|native]

FLAGS:
    --hud                 start in HUD mode, a small translucent overlay (Ctrl+Alt+Shift+H toggles it)
    --pinned              keep the window above other windows
    --quality <tier>      3D viewport quality: low, medium or high
    --graphics <api>      auto (OpenGL on Windows: lowest memory), gl, or native
                          (Direct3D 12 / Metal / Vulkan; per-pixel HUD transparency)
    -V, --version         print the version and exit
    -h, --help            print this help and exit
";

impl Args {
    /// Parses arguments (without the program name).
    pub fn parse<I, S>(args: I) -> Args
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut out = Args::default();
        let mut it = args.into_iter().map(Into::into);
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--hud" => out.hud = true,
                "--pinned" => out.pinned = true,
                "--version" | "-V" => out.version = true,
                "--help" | "-h" => out.help = true,
                "--quality" => match it.next() {
                    Some(v) => match QualitySetting::parse(&v) {
                        Some(q) => out.quality = Some(q),
                        None => out.unknown.push(format!("--quality {v}")),
                    },
                    None => out.unknown.push(arg),
                },
                "--graphics" => match it.next() {
                    Some(v) => match GraphicsSetting::parse(&v) {
                        Some(g) => out.graphics = Some(g),
                        None => out.unknown.push(format!("--graphics {v}")),
                    },
                    None => out.unknown.push(arg),
                },
                other => {
                    if let Some(v) = other.strip_prefix("--graphics=") {
                        match GraphicsSetting::parse(v) {
                            Some(g) => out.graphics = Some(g),
                            None => out.unknown.push(other.to_string()),
                        }
                    } else if let Some(v) = other.strip_prefix("--quality=") {
                        match QualitySetting::parse(v) {
                            Some(q) => out.quality = Some(q),
                            None => out.unknown.push(other.to_string()),
                        }
                    } else {
                        out.unknown.push(other.to_string());
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flags() {
        let a = Args::parse(["--hud", "--pinned", "--quality", "high"]);
        assert!(a.hud && a.pinned);
        assert_eq!(a.quality, Some(QualitySetting::High));
        assert!(a.unknown.is_empty());
        let a = Args::parse(["--graphics", "gl", "--graphics=native"]);
        assert_eq!(a.graphics, Some(GraphicsSetting::Native));
        assert!(a.unknown.is_empty());
    }

    #[test]
    fn parses_equals_form_and_unknown() {
        let a = Args::parse(["--quality=LOW", "--bogus", "--quality", "ultra"]);
        assert_eq!(a.quality, Some(QualitySetting::Low));
        assert_eq!(
            a.unknown,
            vec!["--bogus".to_string(), "--quality ultra".to_string()]
        );
    }

    #[test]
    fn version_and_missing_value() {
        let a = Args::parse(["-V", "--quality"]);
        assert!(a.version);
        assert_eq!(a.quality, None);
        assert_eq!(a.unknown, vec!["--quality".to_string()]);
    }
}
