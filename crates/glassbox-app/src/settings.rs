//! Persistent user preferences: the in-memory [`Settings`], stored in `config.toml` since 0.3
//! (see [`crate::config`]). The 0.2 `settings.json` is still read here, once, to migrate it.
//!
//! Loading never fails: a missing or corrupt file yields defaults. Saving is atomic (write a
//! temporary sibling, then rename over the target) so a crash can never leave a half-written file.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use glassbox_looks::{LookId, Opts};
use serde::{Deserialize, Serialize};

use crate::hotkeys::{Binding, HotkeyAction};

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
    /// Every tier, lowest first.
    pub const ALL: [QualitySetting; 3] = [Self::Low, Self::Medium, Self::High];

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
    /// Force OpenGL. Written `open_gl`; `gl` and `opengl` (the `--graphics` words) are read too.
    #[serde(alias = "gl", alias = "opengl")]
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

/// Light or dark, or follow the OS (`appearance.theme`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeSetting {
    /// Follow the OS's light/dark setting (the default).
    #[default]
    System,
    /// Always dark.
    Dark,
    /// Always light.
    Light,
}

impl ThemeSetting {
    /// Every option, in menu order.
    pub const ALL: [ThemeSetting; 3] = [
        ThemeSetting::System,
        ThemeSetting::Dark,
        ThemeSetting::Light,
    ];

    /// Shown in the settings window.
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "Follow the system",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    /// The palette mode it asks for.
    pub fn mode(self) -> crate::theme::Mode {
        match self {
            Self::System => crate::theme::Mode::System,
            Self::Dark => crate::theme::Mode::Dark,
            Self::Light => crate::theme::Mode::Light,
        }
    }
}

/// How chats are ordered in the chip bar and the overview (`chats.order`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChatOrder {
    /// Chats stay where they are (in the order they were turned on); drag to reorder.
    #[default]
    Manual,
    /// The most recently active chat first.
    Recent,
}

impl ChatOrder {
    /// Every option, in menu order.
    pub const ALL: [ChatOrder; 2] = [ChatOrder::Manual, ChatOrder::Recent];

    /// Shown in the settings window.
    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "As turned on (drag to reorder)",
            Self::Recent => "Most recently active first",
        }
    }
}

/// The sound alerts make (`notifications.chime`).
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChimeSetting {
    /// No sound.
    Off,
    /// GlassBox's own soft two-tone chime (the default).
    #[default]
    Subtle,
    /// The system's notification sound.
    System,
}

impl ChimeSetting {
    /// Every option, in menu order.
    pub const ALL: [ChimeSetting; 3] = [Self::Off, Self::Subtle, Self::System];

    /// Parses `off` / `subtle` / `system` (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "subtle" => Some(Self::Subtle),
            "system" => Some(Self::System),
            _ => None,
        }
    }

    /// Shown in the settings window.
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Subtle => "Subtle chime",
            Self::System => "System sound",
        }
    }
}

/// A word, or the 0.2 `alert_sound` switch: `true` was the system sound.
impl<'de> Deserialize<'de> for ChimeSetting {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<ChimeSetting, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Switch(bool),
            Word(String),
        }
        match Raw::deserialize(d)? {
            Raw::Switch(true) => Ok(Self::System),
            Raw::Switch(false) => Ok(Self::Off),
            Raw::Word(w) => ChimeSetting::parse(&w)
                .ok_or_else(|| serde::de::Error::custom(format!("not a chime: {w:?}"))),
        }
    }
}

/// An opaque colour, written `"#RRGGBB"` in the config file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HexColor(pub [u8; 3]);

impl HexColor {
    /// Parses `#RRGGBB` (the `#` is optional, hex digits in either case).
    pub fn parse(s: &str) -> Option<HexColor> {
        let hex = s.trim();
        let hex = hex.strip_prefix('#').unwrap_or(hex);
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some(HexColor([byte(0)?, byte(2)?, byte(4)?]))
    }
}

impl HexColor {
    /// As an egui colour.
    pub fn color(self) -> egui::Color32 {
        let [r, g, b] = self.0;
        egui::Color32::from_rgb(r, g, b)
    }
}

impl std::fmt::Display for HexColor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02X}{g:02X}{b:02X}")
    }
}

impl Serialize for HexColor {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for HexColor {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<HexColor, D::Error> {
        let s = String::deserialize(d)?;
        HexColor::parse(&s)
            .ok_or_else(|| serde::de::Error::custom(format!("not a #RRGGBB colour: {s:?}")))
    }
}

/// How the main window shows a chat: today's panels, or one of the looks ([`glassbox_looks`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LookSetting(pub Option<LookId>);

impl LookSetting {
    /// How the file spells the panels.
    pub const PANELS: &'static str = "panels";

    /// The word in the config file.
    pub fn id(self) -> &'static str {
        self.0.map_or(Self::PANELS, LookId::id)
    }

    /// Its name on screen.
    pub fn label(self) -> &'static str {
        self.0.map_or("Panels", LookId::label)
    }

    /// The panels, then every look.
    pub fn all() -> impl Iterator<Item = LookSetting> {
        std::iter::once(LookSetting(None)).chain(LookId::ALL.into_iter().map(|l| Self(Some(l))))
    }
}

impl Serialize for LookSetting {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.id())
    }
}

impl<'de> Deserialize<'de> for LookSetting {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<LookSetting, D::Error> {
        let s = String::deserialize(d)?;
        let s = s.trim();
        if s == Self::PANELS {
            return Ok(LookSetting(None));
        }
        LookId::parse(s)
            .map(|l| LookSetting(Some(l)))
            .ok_or_else(|| serde::de::Error::custom(format!("not a look: {s:?}")))
    }
}

/// How large the HUD is while a look is on.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LookHudSize {
    /// One line.
    Line,
    /// The size the looks are drawn for.
    #[default]
    Normal,
    /// Room for code and steps.
    Large,
}

impl LookHudSize {
    /// Every size, smallest first.
    pub const ALL: [LookHudSize; 3] = [Self::Line, Self::Normal, Self::Large];

    /// Its name on screen.
    pub fn label(self) -> &'static str {
        match self {
            Self::Line => "One line",
            Self::Normal => "Normal",
            Self::Large => "Large",
        }
    }
}

/// The looks' own options by look id ([`LookId::id`]): only what differs from the defaults.
pub type LookOptions = BTreeMap<String, Opts>;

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
    /// Alert when Claude needs permission or input (`notifications.needs_you`).
    pub alert_permission: bool,
    /// Alert when a long turn is done (`notifications.done`).
    pub alert_done: bool,
    /// Alert when a turn fails.
    pub alert_error: bool,
    /// The sound alerts make (`notifications.chime`; the 0.2 `alert_sound` switch).
    #[serde(rename = "alert_sound")]
    pub chime: ChimeSetting,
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

    // Preferences new in `config.toml` (0.3). The appearance and chat order ones apply; the
    // others are read, kept and written now, and what they do arrives with the feature that owns
    // them.
    /// Light, dark or follow the OS.
    pub theme: ThemeSetting,
    /// Accent colour.
    pub accent: HexColor,
    /// Window background tint.
    pub background_tint: HexColor,
    /// 0 is solid, 0 ..= 1. Not yet supported: kept, but the window stays solid (Mica needs the
    /// DX12 backend, and GlassBox uses OpenGL on Windows by default).
    pub translucency: f32,
    /// Zen mode: no 3D scene anywhere.
    pub zen: bool,
    /// How the main window shows a chat (`[appearance] look`).
    pub look: LookSetting,
    /// The HUD wears the look too (`[appearance] look_hud`); off, it stays the plain capsule.
    pub look_hud: bool,
    /// How large the HUD is while it wears a look.
    pub look_hud_size: LookHudSize,
    /// The looks' own options (`[looks.<look>]`).
    pub look_options: LookOptions,
    /// Counters and rates in the header and the status bar (`[appearance] extra_numbers`).
    pub extra_numbers: bool,
    /// Colour of a working chat.
    pub state_working: HexColor,
    /// Colour of a chat that needs you.
    pub state_needs_you: HexColor,
    /// Colour of a failed turn.
    pub state_failed: HexColor,
    /// Colour of a finished turn.
    pub state_done: HexColor,
    /// Turn on every new chat by itself (the tray checkbox mirrors this).
    pub auto_watch_new: bool,
    /// Order of the chips and tiles.
    pub chat_order: ChatOrder,
    /// Show Claude Code chats.
    pub provider_claude_code: bool,
    /// Show Codex chats.
    pub provider_codex: bool,
    /// Show chats of the DeepSeek harness (experimental).
    pub provider_deepseek_harness: bool,
    /// Show Codewhale chats.
    pub provider_codewhale: bool,
    /// Alerts also raise an OS notification.
    pub notify_native: bool,
    /// No alerts while the OS is in Do Not Disturb / Focus.
    pub respect_os_dnd: bool,
    /// Ask each site the agent opened (read or visited; not a search result it only listed)
    /// for its favicon (network access).
    pub research_site_icons: bool,
    /// Plain-English research errors ("Blocked", "Timed out").
    pub research_friendly_errors: bool,
    /// Restore the remembered layout (`state.json`) on start.
    pub restore_layout: bool,
    /// Mask secrets (API keys, tokens, private keys, `.env` values) in everything shown
    /// (`[privacy] redact_secrets`; see `glassbox_core::redact`).
    pub redact_secrets: bool,
    /// Register the shortcuts system-wide (`[hotkeys] enabled`); off, they work only while
    /// GlassBox has focus.
    pub hotkeys_enabled: bool,
    /// The HUD shortcut (`[hotkeys] toggle_hud`): the way out of click-through.
    pub hotkey_toggle_hud: Binding,
    /// The pin shortcut (`[hotkeys] toggle_pin`).
    pub hotkey_toggle_pin: Binding,
    /// The preview shortcut (`[hotkeys] open_preview`).
    pub hotkey_open_preview: Binding,
    /// The clear shortcut (`[hotkeys] clear_session`).
    pub hotkey_clear_session: Binding,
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
            alert_done: false,
            alert_error: false,
            chime: ChimeSetting::Subtle,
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
            theme: ThemeSetting::System,
            accent: HexColor([0xE8, 0x83, 0x3A]),
            background_tint: HexColor([0x0E, 0x11, 0x16]),
            translucency: 0.0,
            zen: false,
            look: LookSetting(None),
            look_hud: true,
            look_hud_size: LookHudSize::Normal,
            look_options: LookOptions::new(),
            extra_numbers: false,
            state_working: HexColor([0xE8, 0xA3, 0x3A]),
            state_needs_you: HexColor([0xF2, 0xC9, 0x4C]),
            state_failed: HexColor([0xEB, 0x57, 0x57]),
            state_done: HexColor([0x3D, 0xBA, 0x7A]),
            auto_watch_new: false,
            chat_order: ChatOrder::Manual,
            provider_claude_code: true,
            provider_codex: true,
            provider_deepseek_harness: false,
            provider_codewhale: false,
            notify_native: true,
            respect_os_dnd: true,
            research_site_icons: false,
            research_friendly_errors: true,
            restore_layout: true,
            redact_secrets: true,
            hotkeys_enabled: true,
            hotkey_toggle_hud: Binding::default_for(HotkeyAction::ToggleHud),
            hotkey_toggle_pin: Binding::default_for(HotkeyAction::TogglePin),
            hotkey_open_preview: Binding::default_for(HotkeyAction::OpenPreview),
            hotkey_clear_session: Binding::default_for(HotkeyAction::Reset),
        }
    }
}

impl Settings {
    /// Whether chats of `provider` are shown (`[providers]` in `config.toml`).
    pub fn provider_enabled(&self, provider: glassbox_core::provider::Provider) -> bool {
        use glassbox_core::provider::Provider;
        match provider {
            Provider::ClaudeCode => self.provider_claude_code,
            Provider::Codex => self.provider_codex,
            Provider::DeepSeekHarness => self.provider_deepseek_harness,
            Provider::Codewhale => self.provider_codewhale,
        }
    }

    /// The switch of `provider` (`[providers]` in `config.toml`), for the settings window.
    pub fn provider_enabled_mut(
        &mut self,
        provider: glassbox_core::provider::Provider,
    ) -> &mut bool {
        use glassbox_core::provider::Provider;
        match provider {
            Provider::ClaudeCode => &mut self.provider_claude_code,
            Provider::Codex => &mut self.provider_codex,
            Provider::DeepSeekHarness => &mut self.provider_deepseek_harness,
            Provider::Codewhale => &mut self.provider_codewhale,
        }
    }

    /// Tells `gate` which agents' events to take ([`Settings::provider_enabled`]).
    pub fn apply_providers(&self, gate: &crate::chats::Gate) {
        for p in glassbox_core::provider::Provider::ALL {
            gate.set_provider_enabled(p, self.provider_enabled(p));
        }
    }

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
        self.look_options = std::mem::take(&mut self.look_options)
            .into_iter()
            .filter_map(|(id, o)| Some((id.clone(), o.sanitized(LookId::parse(&id)?.options()))))
            .filter(|(_, o)| !o.0.is_empty())
            .collect();
        self.translucency = if self.translucency.is_finite() {
            self.translucency.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self
    }

    /// The theme mode and colour overrides these settings ask for. A colour left at its
    /// default is no override: the built-in palettes, tuned per theme, apply.
    pub fn appearance(&self) -> (crate::theme::Mode, crate::theme::Overrides) {
        let d = Settings::default();
        let pick = |c: HexColor, default: HexColor| (c != default).then(|| c.color());
        let overrides = crate::theme::Overrides {
            accent: pick(self.accent, d.accent),
            background_tint: pick(self.background_tint, d.background_tint),
            working: pick(self.state_working, d.state_working),
            needs_you: pick(self.state_needs_you, d.state_needs_you),
            failed: pick(self.state_failed, d.state_failed),
            done: pick(self.state_done, d.state_done),
        };
        (self.theme.mode(), overrides)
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

    /// Loads a 0.2 `settings.json` from `path`, returning defaults if the file is missing, too
    /// large or corrupt (used to migrate it into `config.toml`).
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

    /// Saves as 0.2 JSON, atomically, to `path` (tests write legacy files with it).
    #[cfg(test)]
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        atomic_write(path, &json)
    }
}

/// Writes `bytes` to a temporary sibling of `path`, syncs it and renames it over `path`. On macOS
/// and Linux the file gets mode 0600 and folders created for it 0700 (the data folder holds
/// chat titles and project paths).
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        glassbox_core::paths::create_private_dir_all(parent)?;
    }
    let tmp = temp_sibling(path);
    // A temp file left by a crash is replaced (the private create never opens an existing one).
    let _ = std::fs::remove_file(&tmp);
    let result = (|| {
        let mut f = glassbox_core::paths::create_private_file(&tmp)?;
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
    fn appearance_overrides_only_what_differs_from_the_defaults() {
        use crate::theme::{Mode, Overrides};
        let d = Settings::default();
        assert_eq!(d.appearance(), (Mode::System, Overrides::default()));
        let s = Settings {
            theme: ThemeSetting::Light,
            accent: HexColor([0x12, 0x34, 0x56]),
            state_done: HexColor([1, 2, 3]),
            ..Settings::default()
        };
        let (mode, o) = s.appearance();
        assert_eq!(mode, Mode::Light);
        assert_eq!(o.accent, Some(egui::Color32::from_rgb(0x12, 0x34, 0x56)));
        assert_eq!(o.done, Some(egui::Color32::from_rgb(1, 2, 3)));
        assert_eq!(
            (o.background_tint, o.working, o.needs_you, o.failed),
            (None, None, None, None)
        );
        // Every overridden colour reaches the palette's tokens.
        let p = crate::theme::DARK.with_overrides(&o);
        assert_ne!(p.accent, crate::theme::DARK.accent);
        assert_ne!(p.state_done, crate::theme::DARK.state_done);
        assert_eq!(
            p.state_error,
            crate::theme::DARK.state_error,
            "not overridden"
        );
    }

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
            chime: ChimeSetting::System,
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
            theme: ThemeSetting::Light,
            accent: HexColor([1, 2, 3]),
            background_tint: HexColor([4, 5, 6]),
            translucency: 0.25,
            zen: true,
            look: LookSetting(Some(LookId::Metro)),
            look_hud: false,
            look_hud_size: LookHudSize::Line,
            look_options: LookOptions::from([(
                "metro".into(),
                Opts([("text".into(), glassbox_looks::OptVal::Text("large".into()))].into()),
            )]),
            extra_numbers: true,
            state_working: HexColor([7, 8, 9]),
            state_needs_you: HexColor([10, 11, 12]),
            state_failed: HexColor([13, 14, 15]),
            state_done: HexColor([16, 17, 18]),
            auto_watch_new: true,
            chat_order: ChatOrder::Recent,
            provider_claude_code: false,
            provider_codex: false,
            provider_deepseek_harness: true,
            provider_codewhale: true,
            notify_native: false,
            respect_os_dnd: false,
            research_site_icons: true,
            research_friendly_errors: false,
            restore_layout: false,
            redact_secrets: false,
            hotkeys_enabled: false,
            hotkey_toggle_hud: Binding(crate::hotkeys::Chord::parse("Ctrl+F9").unwrap()),
            hotkey_toggle_pin: Binding(None),
            hotkey_open_preview: Binding::default_for(HotkeyAction::OpenPreview),
            hotkey_clear_session: Binding(None),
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
        assert!(s.alert_permission && !s.alert_done && !s.alert_error && !s.dnd);
        assert_eq!(s.chime, ChimeSetting::Subtle);
        assert!(s.notify_native && s.respect_os_dnd);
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
    fn hex_colors() {
        assert_eq!(
            HexColor::parse("#e8833a"),
            Some(HexColor([0xE8, 0x83, 0x3A]))
        );
        assert_eq!(
            HexColor::parse(" 0E1116 "),
            Some(HexColor([0x0E, 0x11, 0x16]))
        );
        for bad in ["", "#", "#12345", "#1234567", "#GG0000", "red", "#E8833A80"] {
            assert_eq!(HexColor::parse(bad), None, "{bad:?}");
        }
        assert_eq!(HexColor([0xE8, 0x83, 0x3A]).to_string(), "#E8833A");
        assert_eq!(
            serde_json::to_value(HexColor([0xE8, 0x83, 0x3A])).unwrap(),
            serde_json::json!("#E8833A")
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, br##"{"accent":"#zzz","zen":true,"translucency":9}"##).unwrap();
        let s = Settings::load(&path);
        assert_eq!(s.accent, Settings::default().accent, "bad colour: default");
        assert!(s.zen);
        assert!((s.translucency - 1.0).abs() < f32::EPSILON, "clamped");
    }

    #[test]
    fn quality_parse_cycle() {
        assert_eq!(QualitySetting::parse(" High "), Some(QualitySetting::High));
        assert_eq!(QualitySetting::parse("x"), None);
        assert_eq!(QualitySetting::High.next(), QualitySetting::Low);
    }
}
