//! Persistent user preferences (`settings.json` in the GlassBox data directory).
//!
//! Loading never fails: a missing or corrupt file yields defaults. Saving is atomic (write a
//! temporary sibling, then rename over the target) so a crash can never leave a half-written file.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Largest settings file we are willing to parse (anything bigger is certainly not ours).
const MAX_SETTINGS_BYTES: u64 = 256 * 1024;

/// Viewport quality tier as stored in settings and accepted on the command line.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum QualitySetting {
    /// Flat shading; prefers the integrated GPU.
    Low,
    /// Default tier.
    #[default]
    Medium,
    /// All effects; prefers the discrete GPU (takes effect at the next start).
    High,
}

impl QualitySetting {
    /// Parses `low` / `medium` / `med` / `high` (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" | "med" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    /// Short UI label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Med",
            Self::High => "High",
        }
    }

    /// The viewport crate's equivalent.
    pub fn to_viewport(self) -> glassbox_viewport::Quality {
        match self {
            Self::Low => glassbox_viewport::Quality::Low,
            Self::Medium => glassbox_viewport::Quality::Medium,
            Self::High => glassbox_viewport::Quality::High,
        }
    }

    /// Next tier in the Low → Med → High → Low cycle.
    pub fn next(self) -> Self {
        match self {
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High => Self::Low,
        }
    }
}

/// Which graphics API the window renders with (takes effect at the next start).
///
/// On Windows, Direct3D 12 adapter enumeration loads the user-mode driver of *every* GPU in the
/// machine (on a hybrid laptop/desktop that is both the Intel and the NVIDIA stack), which costs
/// 250+ MB of private memory before GlassBox draws anything. OpenGL only loads the driver of the
/// GPU driving the window, so it is the low-memory default there. Its one drawback is that the
/// swapchain cannot be per-pixel transparent, so HUD mode uses whole-window opacity instead.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsSetting {
    /// OpenGL on Windows (low memory), the platform default elsewhere (Metal on macOS).
    #[default]
    Auto,
    /// Force OpenGL.
    OpenGl,
    /// Force the platform's native API (Direct3D 12 on Windows, Metal on macOS, Vulkan on Linux).
    Native,
}

impl GraphicsSetting {
    /// Parses `auto` / `gl` / `opengl` / `native` (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "gl" | "opengl" => Some(Self::OpenGl),
            "native" | "dx12" | "metal" | "vulkan" => Some(Self::Native),
            _ => None,
        }
    }

    /// UI label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (low memory)",
            Self::OpenGl => "OpenGL",
            Self::Native => "Native (D3D12 / Metal / Vulkan)",
        }
    }

    /// True when this setting resolves to OpenGL on the current platform.
    pub fn uses_gl(self) -> bool {
        match self {
            Self::Auto => cfg!(windows),
            // wgpu has no OpenGL backend on macOS; Metal is the only option there.
            Self::OpenGl => !cfg!(target_os = "macos"),
            Self::Native => false,
        }
    }
}

/// Everything the app persists.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// 3D viewport quality.
    pub quality: QualitySetting,
    /// Keep the window above others.
    pub pinned: bool,
    /// Panel opacity in HUD mode, 0.15 ..= 1.0.
    pub hud_opacity: f32,
    /// Start in HUD mode.
    pub start_in_hud: bool,
    /// Run the optional OTLP/HTTP JSON usage receiver on 127.0.0.1:4318.
    pub usage_receiver_enabled: bool,
    /// After an `Edit`, read the whole file from disk (≤ 2 MiB, UTF-8) so the code panel can show
    /// it in full.
    pub read_files_from_disk: bool,
    /// The code panel follows the most recently changed file.
    pub follow_newest_file: bool,
    /// Graphics API (next start).
    pub graphics: GraphicsSetting,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quality: QualitySetting::Medium,
            pinned: false,
            hud_opacity: 0.72,
            start_in_hud: false,
            usage_receiver_enabled: false,
            read_files_from_disk: true,
            follow_newest_file: true,
            graphics: GraphicsSetting::Auto,
        }
    }
}

impl Settings {
    /// Minimum HUD panel opacity (below this panels become unreadable).
    pub const MIN_HUD_OPACITY: f32 = 0.15;

    /// Clamps values loaded from disk into their valid ranges.
    pub fn sanitized(mut self) -> Self {
        self.hud_opacity = if self.hud_opacity.is_finite() {
            self.hud_opacity.clamp(Self::MIN_HUD_OPACITY, 1.0)
        } else {
            Settings::default().hud_opacity
        };
        self
    }

    /// Loads settings from `path`, returning defaults if the file is missing, too large or corrupt.
    pub fn load(path: &Path) -> Settings {
        let too_big = std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_SETTINGS_BYTES);
        if too_big {
            log::warn!("ignoring oversized settings file {}", path.display());
            return Settings::default();
        }
        match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
                Ok(s) => s.sanitized(),
                Err(e) => {
                    log::warn!("ignoring corrupt settings file {}: {e}", path.display());
                    Settings::default()
                }
            },
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    log::warn!("cannot read settings {}: {e}", path.display());
                }
                Settings::default()
            }
        }
    }

    /// Saves atomically to `path`, creating the parent directory if needed.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        atomic_write(path, &json)
    }
}

/// Writes `bytes` to a temporary sibling of `path`, syncs it and renames it over `path`.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = temp_sibling(path);
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn temp_sibling(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "settings.json".into());
    path.with_file_name(format!(".{name}.{}.tmp", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("settings.json");
        let s = Settings {
            quality: QualitySetting::High,
            pinned: true,
            hud_opacity: 0.5,
            start_in_hud: true,
            usage_receiver_enabled: true,
            read_files_from_disk: false,
            follow_newest_file: false,
            graphics: GraphicsSetting::Native,
        };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        // No temp file left behind.
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn corrupt_and_missing_yield_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(Settings::load(&path), Settings::default());
        std::fs::write(&path, b"{ not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        std::fs::write(&path, b"[1,2,3]").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
    }

    #[test]
    fn partial_file_and_clamping() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            br#"{"pinned":true,"hud_opacity":9.0,"quality":"low","extra":1}"#,
        )
        .unwrap();
        let s = Settings::load(&path);
        assert!(s.pinned);
        assert_eq!(s.quality, QualitySetting::Low);
        assert!((s.hud_opacity - 1.0).abs() < f32::EPSILON);
        assert!(s.read_files_from_disk, "missing fields take defaults");
    }

    #[test]
    fn overwrite_existing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        Settings::default().save(&path).unwrap();
        let s = Settings {
            pinned: true,
            ..Settings::default()
        };
        s.save(&path).unwrap();
        assert!(Settings::load(&path).pinned);
    }

    #[test]
    fn quality_parse_cycle() {
        assert_eq!(QualitySetting::parse(" High "), Some(QualitySetting::High));
        assert_eq!(QualitySetting::parse("x"), None);
        assert_eq!(QualitySetting::High.next(), QualitySetting::Low);
    }
}
