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

/// Reduce Motion: follow the OS, or force it on or off.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReduceMotionSetting {
    /// Follow the OS ("Show animations in Windows"; other systems never ask for it).
    #[default]
    Auto,
    /// Always reduce motion.
    On,
    /// Never reduce motion.
    Off,
}

impl ReduceMotionSetting {
    /// Every option, in menu order.
    pub const ALL: [ReduceMotionSetting; 3] = [Self::Auto, Self::On, Self::Off];

    /// UI label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Follow system",
            Self::On => "On",
            Self::Off => "Off",
        }
    }
}

/// Row density of lists and feeds.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    /// Roomy rows (the default).
    #[default]
    Comfortable,
    /// Tight rows: more on screen.
    Compact,
}

impl Density {
    /// Every density, in menu order.
    pub const ALL: [Density; 2] = [Self::Comfortable, Self::Compact];

    /// UI label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Comfortable => "Comfortable",
            Self::Compact => "Compact",
        }
    }
}

/// Which Claude Code chats GlassBox shows (the `chats` setting).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChatsSetting {
    /// Only chats turned on with `/glassbox on` (or `glassbox chat on`); the default.
    #[default]
    TurnedOn,
    /// Every Claude Code chat (the 0.1 behavior).
    Every,
}

impl ChatsSetting {
    /// Every option, in menu order.
    pub const ALL: [ChatsSetting; 2] = [Self::TurnedOn, Self::Every];

    /// UI label.
    pub fn label(self) -> &'static str {
        match self {
            Self::TurnedOn => "Only chats turned on with /glassbox on",
            Self::Every => "Every Claude Code chat",
        }
    }
}

/// A screen corner (where the HUD docks).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    /// Top left.
    TopLeft,
    /// Top right (the default).
    #[default]
    TopRight,
    /// Bottom left.
    BottomLeft,
    /// Bottom right.
    BottomRight,
}

impl Corner {
    /// Every corner, in menu order.
    pub const ALL: [Corner; 4] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    /// UI label.
    pub fn label(self) -> &'static str {
        match self {
            Self::TopLeft => "Top left",
            Self::TopRight => "Top right",
            Self::BottomLeft => "Bottom left",
            Self::BottomRight => "Bottom right",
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
    /// The HUD's resting opacity (shown as "Resting opacity"), 0.35 ..= 1.0: how see-through it
    /// is while idle. Working, finished and urgent states raise it (see `hud::hud_opacity`).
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
    /// Reduce Motion.
    pub reduce_motion: ReduceMotionSetting,
    /// Row density.
    pub density: Density,
    /// Alert when Claude needs permission.
    pub alert_permission: bool,
    /// Alert when a turn is done.
    pub alert_done: bool,
    /// Alert when a turn fails.
    pub alert_error: bool,
    /// Play a sound with alerts.
    pub alert_sound: bool,
    /// Flash the taskbar for a finished turn only if it ran at least this long (seconds).
    pub flash_done_after_s: u32,
    /// Do not disturb: no alerts.
    pub dnd: bool,
    /// UI zoom, [`Settings::MIN_UI_SCALE`] ..= [`Settings::MAX_UI_SCALE`].
    pub ui_scale: f32,
    /// A real (non-demo) event has arrived at least once: onboarding is done.
    pub seen_first_event: bool,
    /// Panels keep their place (no automatic tab switching or relayout).
    pub lock_layout: bool,
    /// The HUD passes clicks through to the windows below.
    pub hud_click_through: bool,
    /// Where the HUD docks.
    pub hud_corner: Corner,
    /// The HUD capsule expands into a card while the pointer rests on it.
    pub hud_expanded_on_hover: bool,
    /// The very-wide-screen zoom hint was offered once (it is never offered again).
    pub zoom_hint_shown: bool,
    /// Width of the inspector docked on the right, [`Settings::MIN_INSPECTOR_W`] ..=
    /// [`Settings::MAX_INSPECTOR_W`] points.
    pub inspector_w: f32,
    /// Which Claude Code chats are shown.
    pub chats: ChatsSetting,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quality: QualitySetting::Medium,
            pinned: false,
            hud_opacity: 0.55,
            start_in_hud: false,
            usage_receiver_enabled: false,
            read_files_from_disk: true,
            follow_newest_file: true,
            graphics: GraphicsSetting::Auto,
            reduce_motion: ReduceMotionSetting::Auto,
            density: Density::Comfortable,
            alert_permission: true,
            alert_done: true,
            alert_error: false,
            alert_sound: false,
            flash_done_after_s: 60,
            dnd: false,
            ui_scale: 1.0,
            seen_first_event: false,
            lock_layout: false,
            hud_click_through: false,
            hud_corner: Corner::TopRight,
            hud_expanded_on_hover: true,
            zoom_hint_shown: false,
            inspector_w: 400.0,
            chats: ChatsSetting::TurnedOn,
        }
    }
}

impl Settings {
    /// Minimum HUD resting opacity (below this text becomes unreadable): the floor the window
    /// alpha and the panels share.
    pub const MIN_HUD_OPACITY: f32 = crate::window_alpha::MIN_OPACITY;
    /// Smallest UI zoom.
    pub const MIN_UI_SCALE: f32 = 0.9;
    /// Largest UI zoom.
    pub const MAX_UI_SCALE: f32 = 1.6;
    /// Longest "flash when done after" threshold (one hour).
    pub const MAX_FLASH_DONE_AFTER_S: u32 = 3600;
    /// Narrowest docked inspector.
    pub const MIN_INSPECTOR_W: f32 = 360.0;
    /// Widest docked inspector.
    pub const MAX_INSPECTOR_W: f32 = 480.0;

    /// Clamps values loaded from disk into their valid ranges.
    pub fn sanitized(mut self) -> Self {
        self.hud_opacity = if self.hud_opacity.is_finite() {
            self.hud_opacity.clamp(Self::MIN_HUD_OPACITY, 1.0)
        } else {
            Settings::default().hud_opacity
        };
        self.ui_scale = Self::clamp_ui_scale(self.ui_scale);
        self.flash_done_after_s = self.flash_done_after_s.min(Self::MAX_FLASH_DONE_AFTER_S);
        self.inspector_w = Self::clamp_inspector_w(self.inspector_w);
        self
    }

    /// `w` clamped to the docked inspector's width range (non-finite values reset to the
    /// default).
    pub fn clamp_inspector_w(w: f32) -> f32 {
        if w.is_finite() {
            w.clamp(Self::MIN_INSPECTOR_W, Self::MAX_INSPECTOR_W)
        } else {
            Settings::default().inspector_w
        }
    }

    /// `scale` clamped to the supported zoom range (non-finite values reset to 1.0).
    pub fn clamp_ui_scale(scale: f32) -> f32 {
        if scale.is_finite() {
            scale.clamp(Self::MIN_UI_SCALE, Self::MAX_UI_SCALE)
        } else {
            1.0
        }
    }

    /// Loads settings from `path`, returning defaults if the file is missing, too large or corrupt.
    pub fn load(path: &Path) -> Settings {
        let too_big = std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_SETTINGS_BYTES);
        if too_big {
            log::warn!("ignoring oversized settings file {}", path.display());
            return Settings::default();
        }
        match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes) {
                Ok(v) => Settings::from_value_lenient(v, path).sanitized(),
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

    /// Settings from a parsed file. A field whose value does not fit (an unknown variant, a
    /// negative count, a value written by a newer build) keeps its default on its own; every
    /// other field is still read. Anything but a JSON object yields defaults.
    fn from_value_lenient(v: serde_json::Value, path: &Path) -> Settings {
        use serde_json::Value;
        let file = match v {
            Value::Object(file) => file,
            _ => {
                log::warn!("ignoring settings file {}: not an object", path.display());
                return Settings::default();
            }
        };
        if let Ok(s) = serde_json::from_value::<Settings>(Value::Object(file.clone())) {
            return s;
        }
        let Ok(Value::Object(mut merged)) = serde_json::to_value(Settings::default()) else {
            return Settings::default();
        };
        // Take the file's fields one at a time, keeping each only if the result still parses.
        for (key, value) in file {
            let Some(default) = merged.insert(key.clone(), value) else {
                // Not one of ours (a field from another build): leave it out.
                merged.remove(&key);
                continue;
            };
            if serde_json::from_value::<Settings>(Value::Object(merged.clone())).is_err() {
                log::warn!(
                    "settings file {}: ignoring invalid value for {key}",
                    path.display()
                );
                merged.insert(key, default);
            }
        }
        serde_json::from_value(Value::Object(merged)).unwrap_or_default()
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
            reduce_motion: ReduceMotionSetting::On,
            density: Density::Compact,
            alert_permission: false,
            alert_done: false,
            alert_error: true,
            alert_sound: true,
            flash_done_after_s: 15,
            dnd: true,
            ui_scale: 1.3,
            seen_first_event: true,
            lock_layout: true,
            hud_click_through: true,
            hud_corner: Corner::BottomLeft,
            hud_expanded_on_hover: false,
            zoom_hint_shown: true,
            inspector_w: 420.0,
            chats: ChatsSetting::Every,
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
        assert_eq!(s.reduce_motion, ReduceMotionSetting::Auto);
        assert_eq!(s.hud_corner, Corner::TopRight);
        assert!(s.alert_permission && s.alert_done && !s.alert_error && !s.dnd);
        assert_eq!(s.flash_done_after_s, 60);
        assert_eq!(
            s.chats,
            ChatsSetting::TurnedOn,
            "only chats turned on by default"
        );
    }

    #[test]
    fn chats_setting_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, br#"{"chats":"every"}"#).unwrap();
        assert_eq!(Settings::load(&path).chats, ChatsSetting::Every);
        std::fs::write(&path, br#"{"chats":"turned_on","pinned":true}"#).unwrap();
        assert_eq!(Settings::load(&path).chats, ChatsSetting::TurnedOn);
        // A value from another build keeps the default, and only that field.
        std::fs::write(&path, br#"{"chats":"some","pinned":true}"#).unwrap();
        let s = Settings::load(&path);
        assert_eq!((s.chats, s.pinned), (ChatsSetting::TurnedOn, true));
        assert_eq!(
            ChatsSetting::ALL.map(ChatsSetting::label),
            [
                "Only chats turned on with /glassbox on",
                "Every Claude Code chat"
            ]
        );
    }

    #[test]
    fn new_fields_are_clamped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            br#"{"ui_scale":7.5,"flash_done_after_s":999999,"density":"compact","hud_corner":"bottom_right","reduce_motion":"off"}"#,
        )
        .unwrap();
        let s = Settings::load(&path);
        assert!((s.ui_scale - Settings::MAX_UI_SCALE).abs() < f32::EPSILON);
        assert_eq!(s.flash_done_after_s, Settings::MAX_FLASH_DONE_AFTER_S);
        assert_eq!(s.density, Density::Compact);
        assert_eq!(s.hud_corner, Corner::BottomRight);
        assert_eq!(s.reduce_motion, ReduceMotionSetting::Off);
        std::fs::write(&path, br#"{"ui_scale":0.1}"#).unwrap();
        assert!((Settings::load(&path).ui_scale - Settings::MIN_UI_SCALE).abs() < f32::EPSILON);
        assert!((Settings::clamp_ui_scale(f32::NAN) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn one_bad_field_resets_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            br#"{"pinned":true,"hud_opacity":0.4,"quality":"high","hud_corner":"middle","flash_done_after_s":-3,"reduce_motion":"sometimes","density":null,"ui_scale":"big","dnd":true}"#,
        )
        .unwrap();
        let s = Settings::load(&path);
        let d = Settings::default();
        assert!(s.pinned && s.dnd, "valid fields survive");
        assert_eq!(s.quality, QualitySetting::High);
        assert!((s.hud_opacity - 0.4).abs() < f32::EPSILON);
        assert_eq!(s.hud_corner, d.hud_corner, "unknown variant: default");
        assert_eq!(
            s.flash_done_after_s, d.flash_done_after_s,
            "negative: default"
        );
        assert_eq!(s.reduce_motion, d.reduce_motion);
        assert_eq!(s.density, d.density);
        assert!((s.ui_scale - d.ui_scale).abs() < f32::EPSILON);
        std::fs::write(&path, br#"{"flash_done_after_s":1.5,"pinned":"yes"}"#).unwrap();
        assert_eq!(Settings::load(&path), d);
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
