//! The GlassBox design system: colour tokens, type scale, spacing, icons, egui visuals and the
//! small painted components (cards, pills, chips, glyphs, icon buttons) every panel is built from.
//!
//! Palette: a cool near-black base with three surface elevations, one warm accent that means
//! "live/now", a distinct hue per panel and state colours that are always paired with a shape.
//! Every text token reaches WCAG AA (4.5:1) on every surface (see the tests).
//!
//! Type: the system UI font (Segoe UI Variable, SF, Inter/Cantarell/Noto) in three weights and
//! the system monospace font, read once at startup; egui's bundled fonts are the fallback.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, OnceLock};

use egui::epaint::text::VariationCoords;
use egui::text::{LayoutJob, TextFormat};
use egui::{
    Color32, CornerRadius, FontData, FontFamily, FontId, Mesh, Pos2, Rect, Response, Sense, Shadow,
    Shape, Stroke, StrokeKind, Vec2, pos2, vec2,
};
use glassbox_core::highlight::TokenKind;
use glassbox_core::layout::PanelId;

/// Marks design-system API that the redesign's panels adopt in later batches.
macro_rules! design_api {
    ($($item:item)*) => {
        $(
            #[allow(dead_code, reason = "design-system API adopted by the redesigned panels")]
            $item
        )*
    };
}

// ---------------------------------------------------------------------------------------------
// Colour tokens

/// Window background (behind the cards).
pub const BG: Color32 = Color32::from_rgb(0x0e, 0x10, 0x14);
/// Card surface.
pub const PANEL: Color32 = Color32::from_rgb(0x18, 0x1b, 0x22);
/// Raised surface (header/status bars, inputs, inactive controls).
pub const SURFACE_2: Color32 = Color32::from_rgb(0x1e, 0x22, 0x2a);
/// Hovered surface, chips and keycaps.
pub const SURFACE_3: Color32 = Color32::from_rgb(0x27, 0x2c, 0x36);
/// Hairline border, for dividers and focus only (cards have no outline).
pub const BORDER: Color32 = Color32::from_rgb(0x26, 0x2c, 0x35);
/// Focus/hover ring.
pub const BORDER_STRONG: Color32 = Color32::from_rgb(0x38, 0x40, 0x4c);
/// 1px inner top edge of a card (about 4% white, premultiplied).
pub const HIGHLIGHT_TOP: Color32 = Color32::from_rgba_premultiplied(10, 10, 10, 10);
/// Primary text.
pub const TEXT: Color32 = Color32::from_rgb(0xe7, 0xea, 0xf0);
/// Secondary text.
pub const DIM: Color32 = Color32::from_rgb(0x98, 0xa1, 0xae);
/// Tertiary text (captions, meta, inactive tabs). Still AA on every surface.
pub const FAINT: Color32 = Color32::from_rgb(0x86, 0x8e, 0x9b);
/// Decoration only (strokes, grids, idle dots, inactive glyphs). Never use it for text.
pub const FAINT_DECOR: Color32 = Color32::from_rgb(0x67, 0x6f, 0x7c);
/// Accent (warm orange), reserved for live/now/primary.
pub const ACCENT: Color32 = Color32::from_rgb(0xff, 0x8f, 0x40);
/// Success (green).
pub const OK: Color32 = Color32::from_rgb(0x3f, 0xcf, 0x8e);
/// Error (pink-red, distinct from amber under deuteranopia).
pub const ERR: Color32 = Color32::from_rgb(0xff, 0x6b, 0x8b);
/// Warning (yellow-amber).
pub const WARN: Color32 = Color32::from_rgb(0xe8, 0xc5, 0x47);
/// Informational (blue).
pub const INFO: Color32 = Color32::from_rgb(0x5c, 0xaa, 0xff);
/// Subagents (violet).
pub const AGENT: Color32 = Color32::from_rgb(0xa7, 0x8b, 0xfa);
/// 3D scene (teal).
pub const SCENE: Color32 = Color32::from_rgb(0x2d, 0xd4, 0xbf);

design_api! {
    /// File edits (Edit/Write/MultiEdit tool looks, file dots): a muted sand.
    pub const FILE: Color32 = Color32::from_rgb(0xd4, 0xa3, 0x73);

    /// Run state: Claude is working.
    pub const STATE_WORKING: Color32 = ACCENT;
    /// Run state: Claude needs the user.
    pub const STATE_NEEDS: Color32 = WARN;
    /// Run state: the turn finished.
    pub const STATE_DONE: Color32 = OK;
    /// Run state: the turn failed.
    pub const STATE_ERROR: Color32 = ERR;
    /// Run state: working but quiet for a suspiciously long time.
    pub const STATE_QUIET: Color32 = WARN;
    /// Run state: nothing is happening.
    pub const STATE_IDLE: Color32 = FAINT_DECOR;

    /// Tint alpha for a failed row's background.
    pub const TINT_ROW_ERR: f32 = 0.06;
    /// Tint alpha for a chip's background.
    pub const TINT_CHIP: f32 = 0.12;
    /// Tint alpha for a landing wash.
    pub const TINT_WASH: f32 = 0.10;

    /// `c` at alpha `a` (0..=1), for washes and chip backgrounds (see the `TINT_*` alphas).
    pub fn tint(c: Color32, a: f32) -> Color32 {
        with_opacity(c, a)
    }
}

// ---------------------------------------------------------------------------------------------
// Elevation

design_api! {
    /// Sticky headers and the state pill on hover.
    pub const ELEV_RAISED: Shadow = Shadow {
        offset: [0, 2],
        blur: 8,
        spread: 0,
        color: Color32::from_black_alpha(90),
    };
}
/// Menus and popovers (wired to `visuals.popup_shadow`).
pub const ELEV_POPOVER: Shadow = Shadow {
    offset: [0, 6],
    blur: 18,
    spread: 0,
    color: Color32::from_black_alpha(115),
};
/// Toasts, modals and the expanded HUD card (wired to `visuals.window_shadow`).
pub const ELEV_OVERLAY: Shadow = Shadow {
    offset: [0, 8],
    blur: 28,
    spread: 0,
    color: Color32::from_black_alpha(140),
};

// ---------------------------------------------------------------------------------------------
// Type scale, spacing and sizes

/// Captions, badges, meta text.
pub const FONT_CAPTION: f32 = 11.0;
/// Small UI text (secondary rows).
pub const FONT_SMALL: f32 = 12.0;
/// Body text.
pub const FONT_BODY: f32 = 13.0;
/// Panel titles (Medium weight, see [`title`]).
pub const FONT_TITLE: f32 = 13.0;
/// Tool names, tab labels and panel titles (Medium weight, see [`label`]).
pub const FONT_LABEL: f32 = 13.0;
/// Inspector, sheet and palette heads (SemiBold, see [`heading`]).
pub const FONT_HEADING: f32 = 15.0;
/// Code.
pub const FONT_MONO: f32 = 12.0;
/// Icons next to body text.
pub const FONT_ICON: f32 = 15.0;

design_api! {
    /// The onboarding headline (SemiBold, see [`display`]).
    pub const FONT_DISPLAY: f32 = 20.0;
    /// Every changing number: timers, durations, counts and cost (monospace, see [`num`]).
    pub const FONT_NUM: f32 = 12.0;
    /// Height of a code row: 1.5× the mono size.
    pub const CODE_ROW_H: f32 = FONT_MONO * 1.5;
}

/// Card corner radius.
pub const ROUNDING: u8 = 10;
/// Control corner radius.
pub const CONTROL_ROUNDING: u8 = 6;
/// Chip and keycap corner radius.
pub const CHIP_ROUNDING: u8 = 4;
/// Card title row height.
pub const TITLE_H: f32 = 30.0;
/// Header bar height.
pub const HEADER_H: f32 = 44.0;
/// Status bar height.
pub const STATUS_H: f32 = 24.0;
/// Gap between cards and around the edges.
pub const GAP: f32 = 8.0;
/// Inner padding of cards.
pub const PAD: f32 = 10.0;
/// Height of compact controls (icon buttons, pills).
pub const CONTROL_H: f32 = 26.0;
/// Height of a chip or keycap.
pub const CHIP_H: f32 = 18.0;

design_api! {
    /// Row height in comfortable density.
    pub const ROW_COMFORT: f32 = 25.0;
    /// Row height in compact density.
    pub const ROW_COMPACT: f32 = 18.0;
    /// Height of the state pill.
    pub const PILL_H: f32 = 26.0;
    /// Corner radius of the state pill (fully round).
    pub const PILL_ROUNDING: u8 = 13;
}

/// Name of the Medium text family registered by [`font_definitions`].
const MEDIUM: &str = "medium";
/// Name of the SemiBold text family registered by [`font_definitions`].
const SEMIBOLD: &str = "semibold";

static MEDIUM_FAMILY: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name(MEDIUM.into()));
static SEMIBOLD_FAMILY: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name(SEMIBOLD.into()));

/// Caption text (11, Regular).
pub fn caption() -> FontId {
    FontId::proportional(FONT_CAPTION)
}
design_api! {
    /// An uppercase caption (11, Regular) with +0.3px letter spacing, as a layout job.
    pub fn caption_upper(text: &str, color: Color32) -> LayoutJob {
        LayoutJob::single_section(
            text.to_uppercase(),
            TextFormat {
                font_id: caption(),
                color,
                extra_letter_spacing: 0.3,
                ..TextFormat::default()
            },
        )
    }
}
/// Small text (12, Regular).
pub fn small() -> FontId {
    FontId::proportional(FONT_SMALL)
}
/// Body text (13, Regular).
pub fn body() -> FontId {
    FontId::proportional(FONT_BODY)
}
design_api! {
    /// Panel titles (13, Medium).
    pub fn title() -> FontId {
        FontId::new(FONT_TITLE, MEDIUM_FAMILY.clone())
    }
}
/// Tool names, tab labels and panel titles (13, Medium).
pub fn label() -> FontId {
    FontId::new(FONT_LABEL, MEDIUM_FAMILY.clone())
}
/// Inspector, sheet and palette heads (15, SemiBold).
pub fn heading() -> FontId {
    FontId::new(FONT_HEADING, SEMIBOLD_FAMILY.clone())
}
design_api! {
    /// The onboarding headline (20, SemiBold).
    pub fn display() -> FontId {
        FontId::new(FONT_DISPLAY, SEMIBOLD_FAMILY.clone())
    }
}
/// Medium weight at any size (keycaps, chips).
fn medium(size: f32) -> FontId {
    FontId::new(size, MEDIUM_FAMILY.clone())
}
/// Code (12, monospace).
pub fn mono() -> FontId {
    FontId::monospace(FONT_MONO)
}
/// A changing number (timer, duration, count, cost) at `size`, monospace so digits never jitter.
pub fn num(size: f32) -> FontId {
    FontId::monospace(size)
}
/// Icons next to body text.
pub fn icon_font() -> FontId {
    FontId::proportional(FONT_ICON)
}

// ---------------------------------------------------------------------------------------------
// Icons (only the glyphs below are embedded)

egui_phosphor::subset! {
    /// Phosphor icons used by the UI (MIT licensed, regular weight).
    pub mod icons {
        use regular::{
            PULSE, CODE, CUBE, TERMINAL_WINDOW, FILES, FILE_CODE, PUSH_PIN, PICTURE_IN_PICTURE,
            SPARKLE, BROWSER, ARROW_COUNTER_CLOCKWISE, GEAR_SIX, DOTS_THREE, CARET_DOWN,
            CUBE_TRANSPARENT, BROADCAST, COINS, FILE_TEXT, PENCIL_SIMPLE, FILE_PLUS, TERMINAL,
            MAGNIFYING_GLASS, GLOBE, ROBOT, LIST_BULLETS, PLUG, CHAT_TEXT, USER, CHECK, X,
            WRENCH, ARROW_RIGHT, ARROW_LEFT, WARNING, INFO, CHECK_CIRCLE, PLAY, PAUSE,
            FAST_FORWARD, RECORD, CLOCK, PLUGS_CONNECTED, PLUGS, MEMORY, GAUGE, LIGHTNING, EYE,
            GIT_DIFF, FOLDER_OPEN, HOURGLASS, X_CIRCLE, ARROW_SQUARE_OUT, CARET_RIGHT,
            USERS_THREE, STOP, BELL, CORNERS_OUT, CORNERS_IN, MOON, COPY, TRASH, CIRCLE,
            CIRCLE_DASHED, CHECK_SQUARE, LIST_CHECKS, TIMER, ARROW_UP, ARROW_DOWN, FLAG, RECEIPT,
            CLIPBOARD_TEXT, STACK, KEYBOARD, DOTS_SIX_VERTICAL, CARET_LEFT, SIDEBAR_SIMPLE, ROWS
        };
    }
}

pub use icons::regular as icon;

// ---------------------------------------------------------------------------------------------
// Fonts

/// A font file read once and shared by every face cut from it.
struct FontFile {
    path: PathBuf,
    blob: egui::epaint::text::Blob,
    /// Range of the `wght` axis, if the font is variable in weight.
    wght: Option<(f32, f32)>,
}

impl FontFile {
    /// Reads and validates a font file. `None` if it is missing or not a usable text font (egui
    /// would panic on a font it cannot parse, so nothing unchecked reaches it).
    fn read(path: &Path) -> Option<FontFile> {
        use skrifa::MetadataProvider as _;
        let bytes = std::fs::read(path).ok()?;
        let font = match skrifa::FontRef::from_index(&bytes, 0) {
            Ok(font) => font,
            Err(e) => {
                log::warn!("ignoring unreadable font {}: {e}", path.display());
                return None;
            }
        };
        // A text font maps basic Latin; anything else is not a UI font.
        let charmap = font.charmap();
        charmap.map('a')?;
        // System fonts sit ahead of the icon font in every chain, so one that maps an icon's
        // code point would replace that icon with its own glyph.
        if let Some(cp) = icon_codepoints()
            .iter()
            .find(|cp| charmap.map(**cp).is_some())
        {
            log::warn!(
                "ignoring font {}: it maps U+{cp:04X}, which the UI uses for an icon",
                path.display()
            );
            return None;
        }
        log::debug!("read font {} ({} KB)", path.display(), bytes.len() / 1024);
        let wght = font
            .axes()
            .get_by_tag(skrifa::Tag::new(b"wght"))
            .map(|a| (a.min_value(), a.max_value()));
        Some(FontFile {
            path: path.to_owned(),
            blob: Arc::new(bytes),
            wght,
        })
    }

    /// A face of this file at `weight` (ignored by static fonts). Shares the bytes.
    fn face(&self, weight: f32) -> FontData {
        let mut data = FontData::from_blob(Arc::clone(&self.blob), 0);
        if let Some((lo, hi)) = self.wght {
            data.tweak.coords = VariationCoords::new([(b"wght", weight.clamp(lo, hi))]);
        }
        data
    }
}

/// Code points of the embedded icons (Phosphor uses the Private Use Area; its blank ASCII
/// ligature glyphs are left out).
fn icon_codepoints() -> &'static [u32] {
    static CODEPOINTS: LazyLock<Vec<u32>> = LazyLock::new(|| {
        use skrifa::MetadataProvider as _;
        skrifa::FontRef::new(&icons::regular::FONT).map_or_else(
            |_| Vec::new(),
            |f| {
                f.charmap()
                    .mappings()
                    .map(|(cp, _)| cp)
                    .filter(|cp| *cp > 0x7f)
                    .collect()
            },
        )
    });
    &CODEPOINTS
}

/// Where to look for the system UI font: one variable file, or a regular and a bold file.
enum UiCandidate {
    Variable(PathBuf),
    Static { regular: PathBuf, bold: PathBuf },
}

/// The system fonts GlassBox uses, read once per process.
struct SystemFonts {
    /// Regular (400), Medium (500) and SemiBold (600) faces of the UI font.
    ui: Option<[FontData; 3]>,
    /// The monospace face (400).
    mono: Option<FontData>,
}

impl SystemFonts {
    fn get() -> &'static SystemFonts {
        static FONTS: OnceLock<SystemFonts> = OnceLock::new();
        FONTS.get_or_init(SystemFonts::load)
    }

    fn load() -> SystemFonts {
        let (ui_paths, mono_paths) = font_candidates();
        let ui = ui_paths.iter().find_map(|c| match c {
            UiCandidate::Variable(path) => {
                let f = FontFile::read(path)?;
                log::info!(
                    "UI font: {} ({})",
                    f.path.display(),
                    if f.wght.is_some() {
                        "variable, wght 400/500/600"
                    } else {
                        "single weight"
                    }
                );
                Some([f.face(400.0), f.face(500.0), f.face(600.0)])
            }
            UiCandidate::Static { regular, bold } => {
                let r = FontFile::read(regular)?;
                let b = FontFile::read(bold);
                let b = b.as_ref().unwrap_or(&r);
                log::info!(
                    "UI font: {} (400) + {} (500/600)",
                    r.path.display(),
                    b.path.display()
                );
                Some([r.face(400.0), b.face(600.0), b.face(600.0)])
            }
        });
        let mono = mono_paths.iter().find_map(|p| {
            let f = FontFile::read(p)?;
            log::info!("mono font: {}", f.path.display());
            Some(f.face(400.0))
        });
        if ui.is_none() {
            log::info!("no system UI font found: using egui's bundled fonts");
        }
        if mono.is_none() {
            log::info!("no system monospace font found: using Hack");
        }
        SystemFonts { ui, mono }
    }
}

/// System font files to try, best first: (UI fonts, monospace fonts).
fn font_candidates() -> (Vec<UiCandidate>, Vec<PathBuf>) {
    if cfg!(windows) {
        let Some(dir) = std::env::var_os("WINDIR")
            .or_else(|| std::env::var_os("SystemRoot"))
            .map(|w| PathBuf::from(w).join("Fonts"))
        else {
            return (Vec::new(), Vec::new());
        };
        (
            vec![
                UiCandidate::Variable(dir.join("SegUIVar.ttf")),
                UiCandidate::Static {
                    regular: dir.join("segoeui.ttf"),
                    bold: dir.join("seguisb.ttf"),
                },
            ],
            vec![dir.join("CascadiaMono.ttf"), dir.join("consola.ttf")],
        )
    } else if cfg!(target_os = "macos") {
        (
            vec![UiCandidate::Variable(
                "/System/Library/Fonts/SFNS.ttf".into(),
            )],
            vec![
                "/System/Library/Fonts/SFNSMono.ttf".into(),
                "/System/Library/Fonts/Menlo.ttc".into(),
            ],
        )
    } else {
        let variable = [
            "/usr/share/fonts/truetype/inter/InterVariable.ttf",
            "/usr/share/fonts/inter/InterVariable.ttf",
            "/usr/share/fonts/opentype/inter/InterVariable.ttf",
            "/usr/share/fonts/google-inter-fonts/InterVariable.ttf",
            "/usr/share/fonts/cantarell/Cantarell-VF.otf",
            "/usr/share/fonts/opentype/cantarell/Cantarell-VF.otf",
            "/usr/share/fonts/abattis-cantarell-vf-fonts/Cantarell-VF.otf",
            "/usr/share/fonts/truetype/noto/NotoSans[wdth,wght].ttf",
            "/usr/share/fonts/noto/NotoSans[wdth,wght].ttf",
        ];
        let statics = [
            ("/usr/share/fonts/truetype/noto", "NotoSans"),
            ("/usr/share/fonts/noto", "NotoSans"),
            ("/usr/share/fonts/google-noto", "NotoSans"),
        ];
        let ui = variable
            .iter()
            .map(|p| UiCandidate::Variable(p.into()))
            .chain(statics.iter().map(|(dir, name)| UiCandidate::Static {
                regular: Path::new(dir).join(format!("{name}-Regular.ttf")),
                bold: Path::new(dir).join(format!("{name}-SemiBold.ttf")),
            }))
            .collect();
        let mono = [
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
            "/usr/share/fonts/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        (ui, mono)
    }
}

/// The font set: the system UI font in three weights (Proportional, `medium`, `semibold`) and
/// the system monospace font, each followed by the phosphor icons, egui's bundled fonts and Hack
/// so icons, emoji and symbols still render (other scripts come from the system font provider).
/// A system font that maps any icon code point is skipped, so icons never change shape.
/// Without system fonts every family uses egui's fonts at the same sizes.
pub fn font_definitions() -> egui::FontDefinitions {
    let mut defs = egui::FontDefinitions::default();
    icons::regular::add_to_fonts(&mut defs);
    let mut prop = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    if defs.font_data.contains_key("Hack") && !prop.iter().any(|f| f == "Hack") {
        prop.push("Hack".to_owned());
    }
    let mut mono = defs
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let sys = SystemFonts::get();
    let mut weights = [prop.clone(), prop.clone(), prop];
    if let Some(faces) = &sys.ui {
        for ((chain, face), name) in
            weights
                .iter_mut()
                .zip(faces)
                .zip(["ui-regular", "ui-medium", "ui-semibold"])
        {
            defs.font_data
                .insert(name.to_owned(), Arc::new(face.clone()));
            chain.insert(0, name.to_owned());
        }
    }
    if let Some(face) = &sys.mono {
        defs.font_data
            .insert("ui-mono".to_owned(), Arc::new(face.clone()));
        mono.insert(0, "ui-mono".to_owned());
    }
    // The icons go right behind each family's text font: ahead of egui's emoji and symbol
    // fonts and Hack (some map Private Use code points too), but never first, because the icon
    // subset maps a-z to blank ligature glyphs.
    for chain in weights.iter_mut().chain([&mut mono]) {
        chain.retain(|f| f != icons::regular::FONT_NAME);
        chain.insert(chain.len().min(1), icons::regular::FONT_NAME.to_owned());
    }
    let [regular, medium, semibold] = weights;
    defs.families.insert(FontFamily::Proportional, regular);
    defs.families.insert(MEDIUM_FAMILY.clone(), medium);
    defs.families.insert(SEMIBOLD_FAMILY.clone(), semibold);
    defs.families.insert(FontFamily::Monospace, mono);
    defs
}

/// Applies the GlassBox look to the egui context (dark theme only).
pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(font_definitions());
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        use egui::TextStyle;
        style.text_styles = [
            (TextStyle::Small, caption()),
            (TextStyle::Body, body()),
            (TextStyle::Button, body()),
            (TextStyle::Heading, heading()),
            (TextStyle::Monospace, mono()),
        ]
        .into();

        let v = &mut style.visuals;
        v.dark_mode = true;
        v.override_text_color = Some(TEXT);
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, BORDER_STRONG);
        v.window_corner_radius = CornerRadius::same(ROUNDING);
        v.window_shadow = ELEV_OVERLAY;
        v.popup_shadow = ELEV_POPOVER;
        v.menu_corner_radius = CornerRadius::same(8);
        v.extreme_bg_color = Color32::from_rgb(0x0b, 0x0d, 0x11);
        v.faint_bg_color = SURFACE_2;
        v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.hyperlink_color = ACCENT;
        v.warn_fg_color = WARN;
        v.error_fg_color = ERR;
        v.slider_trailing_fill = true;
        v.handle_shape = egui::style::HandleShape::Circle;

        let w = &mut v.widgets;
        w.noninteractive.bg_fill = PANEL;
        w.noninteractive.weak_bg_fill = PANEL;
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.inactive.bg_fill = SURFACE_2;
        w.inactive.weak_bg_fill = SURFACE_2;
        w.inactive.bg_stroke = Stroke::new(1.0, BORDER);
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        w.hovered.bg_fill = SURFACE_3;
        w.hovered.weak_bg_fill = SURFACE_3;
        w.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
        w.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        w.active.bg_fill = ACCENT.gamma_multiply(0.55);
        w.active.weak_bg_fill = ACCENT.gamma_multiply(0.55);
        w.active.bg_stroke = Stroke::new(1.0, ACCENT);
        w.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        w.open = w.hovered;
        for wv in [
            &mut w.noninteractive,
            &mut w.inactive,
            &mut w.hovered,
            &mut w.active,
            &mut w.open,
        ] {
            wv.corner_radius = CornerRadius::same(CONTROL_ROUNDING);
            wv.expansion = 0.0;
        }

        style.spacing.item_spacing = Vec2::new(8.0, 4.0);
        style.spacing.button_padding = Vec2::new(8.0, 3.0);
        style.spacing.interact_size.y = 22.0;
        style.spacing.menu_margin = egui::Margin::same(6);
        style.spacing.window_margin = egui::Margin::same(14);
        style.spacing.scroll = egui::style::ScrollStyle {
            bar_width: 6.0,
            floating: true,
            floating_allocated_width: 0.0,
            ..egui::style::ScrollStyle::thin()
        };
        style.interaction.tooltip_delay = 0.35;
    });
}

/// Multiplies a colour's alpha by `opacity` (0..=1; out of range is clamped, NaN is 0).
pub fn with_opacity(c: Color32, opacity: f32) -> Color32 {
    let opacity = if opacity.is_finite() {
        opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    c.gamma_multiply(opacity)
}

design_api! {
    /// WCAG contrast ratio between two colours (alpha ignored), from 1.0 to 21.0.
    pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
        let (la, lb) = (relative_luminance(a), relative_luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }
}

/// WCAG relative luminance of an sRGB colour.
fn relative_luminance(c: Color32) -> f32 {
    let lin = |v: u8| {
        let s = f32::from(v) / 255.0;
        if s <= 0.040_45 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

// ---------------------------------------------------------------------------------------------
// Panel identity

/// Icon of a panel.
pub fn panel_icon(id: PanelId) -> &'static str {
    match id {
        PanelId::Activity => icon::PULSE,
        PanelId::Code => icon::CODE,
        PanelId::Viewport => icon::CUBE,
        PanelId::Terminal => icon::TERMINAL_WINDOW,
        PanelId::Files => icon::FILES,
        PanelId::Timeline => icon::CLOCK,
    }
}

/// Identity colour of a panel (icon, unseen-changes dot).
pub fn panel_color(id: PanelId) -> Color32 {
    match id {
        PanelId::Activity => INFO,
        PanelId::Code => ACCENT,
        PanelId::Viewport => SCENE,
        PanelId::Terminal => OK,
        PanelId::Files => AGENT,
        PanelId::Timeline => DIM,
    }
}

// ---------------------------------------------------------------------------------------------
// Painted components

/// Paints a card: the surface plus a faint 1px highlight along its top edge. No outline.
pub fn card(painter: &egui::Painter, rect: Rect, opacity: f32) {
    // The highlight stops a corner radius short of each side, clear of the rounded corners.
    let inset = f32::from(ROUNDING);
    painter.rect_filled(
        rect,
        CornerRadius::same(ROUNDING),
        with_opacity(PANEL, opacity),
    );
    if rect.width() > 2.0 * inset && rect.height() > 2.0 {
        let y = rect.min.y + 0.5;
        painter.line_segment(
            [pos2(rect.min.x + inset, y), pos2(rect.max.x - inset, y)],
            Stroke::new(1.0, with_opacity(HIGHLIGHT_TOP, opacity)),
        );
    }
}

/// A [`card`] that is hovered or keyboard-focused: adds a 1px [`BORDER_STRONG`] ring.
pub fn card_focused(painter: &egui::Painter, rect: Rect, opacity: f32) {
    card(painter, rect, opacity);
    painter.rect_stroke(
        rect,
        CornerRadius::same(ROUNDING),
        Stroke::new(1.0, with_opacity(BORDER_STRONG, opacity.max(0.6))),
        StrokeKind::Inside,
    );
}

/// A hairline under `r` (inset from the card edges), at half the border's strength.
pub fn hairline_below(painter: &egui::Painter, r: Rect, opacity: f32) {
    painter.line_segment(
        [
            pos2(r.min.x + 1.0, r.max.y - 0.5),
            pos2(r.max.x - 1.0, r.max.y - 0.5),
        ],
        Stroke::new(1.0, with_opacity(BORDER, 0.5 * opacity.max(0.6))),
    );
}

/// Splits an empty-state hint into plain and `code` spans (the backticks are dropped). An
/// unmatched backtick stays literal, in plain text.
fn hint_spans(hint: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let mut rest = hint;
    while let Some(open) = rest.find('`') {
        let after = &rest[open + 1..];
        let Some(len) = after.find('`') else {
            break;
        };
        if open > 0 {
            out.push((&rest[..open], false));
        }
        if len > 0 {
            out.push((&after[..len], true));
        }
        rest = &after[len + 1..];
    }
    if !rest.is_empty() {
        out.push((rest, false));
    }
    out
}

/// The laid-out parts of an [`empty_state`], sized to fit its rect.
struct EmptyLayout {
    /// The headline (omitted when the rect is short or too small for it and the hint).
    head: Option<Arc<egui::Galley>>,
    /// The hint, with `code` spans as chips; its rows are capped to fit.
    hint: Option<Arc<egui::Galley>>,
    /// Whether the icon fits above them.
    icon: bool,
}

impl EmptyLayout {
    /// Height of the icon above the text.
    const ICON_H: f32 = 34.0;
    /// Gap between the headline and the hint.
    const HEAD_GAP: f32 = 4.0;

    /// Total height of the stacked parts.
    fn height(&self) -> f32 {
        (if self.icon { Self::ICON_H } else { 0.0 })
            + self
                .head
                .as_ref()
                .map_or(0.0, |g| g.size().y + Self::HEAD_GAP)
            + self.hint.as_ref().map_or(0.0, |g| g.size().y)
    }
}

/// Lays out an empty-state message for `rect`: everything that shows fits inside it. `None` if
/// the rect is too small for any text.
fn empty_state_layout(
    painter: &egui::Painter,
    rect: Rect,
    headline: &str,
    hint: &str,
) -> Option<EmptyLayout> {
    if rect.width() < 40.0 || rect.height() < 30.0 {
        return None;
    }
    let avail = rect.height() - 4.0;
    let wrap = (rect.width() - 2.0 * PAD).max(40.0);
    let short = rect.height() < 60.0;
    let layout_hint = |max_rows: usize| {
        let mut job = LayoutJob::default();
        for (text, code) in hint_spans(hint) {
            let format = if code {
                TextFormat {
                    font_id: FontId::monospace(FONT_SMALL - 1.0),
                    color: DIM,
                    background: SURFACE_3,
                    background_corner_radius: CornerRadius::same(CHIP_ROUNDING),
                    background_margin: egui::Margin::symmetric(4, 1),
                    valign: egui::Align::Center,
                    ..TextFormat::default()
                }
            } else {
                TextFormat {
                    font_id: small(),
                    color: FAINT,
                    valign: egui::Align::Center,
                    ..TextFormat::default()
                }
            };
            job.append(text, 0.0, format);
        }
        job.wrap.max_width = wrap;
        job.wrap.max_rows = max_rows;
        job.wrap.overflow_character = Some('\u{2026}');
        job.halign = egui::Align::Center;
        painter.layout_job(job)
    };
    let mut head = (!short || hint.is_empty()).then(|| {
        let mut job = LayoutJob::simple(headline.to_owned(), label(), DIM, wrap);
        job.wrap.max_rows = if short { 1 } else { 2 };
        job.wrap.overflow_character = Some('\u{2026}');
        painter.layout_job(job)
    });
    let mut hint_g = (!hint.is_empty()).then(|| layout_hint(usize::MAX));
    if let Some(g) = &hint_g {
        #[allow(clippy::cast_precision_loss)]
        let row_h = g.size().y / g.rows.len().max(1) as f32;
        let head_h = |h: &Option<Arc<egui::Galley>>| {
            h.as_ref()
                .map_or(0.0, |g| g.size().y + EmptyLayout::HEAD_GAP)
        };
        // The hint is the useful part: drop the headline if a hint row would not fit beside it.
        if avail - head_h(&head) < row_h {
            head = None;
        }
        let room = avail - head_h(&head);
        if g.size().y > room {
            // Whole rows that fit (at least one); the rest is cut with an ellipsis.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let rows = (room / row_h).floor().max(1.0) as usize;
            hint_g = Some(layout_hint(rows));
        }
    }
    let mut out = EmptyLayout {
        head,
        hint: hint_g,
        icon: rect.height() >= 110.0,
    };
    if out.icon && out.height() > avail {
        out.icon = false;
    }
    Some(out)
}

/// Centred empty-state message: an icon above a headline and a hint, in the middle of `rect`.
/// `code` spans in the hint render as mono chips. Below 60pt of height only the hint shows; the
/// icon, the headline and hint rows that do not fit are dropped.
pub fn empty_state(painter: &egui::Painter, rect: Rect, glyph: &str, headline: &str, hint: &str) {
    let clip = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let Some(lay) = empty_state_layout(&clip, rect, headline, hint) else {
        return;
    };
    let mut y = rect.center().y - lay.height() / 2.0;
    if lay.icon {
        clip.text(
            pos2(rect.center().x, y + 12.0),
            egui::Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(24.0),
            FAINT_DECOR,
        );
        y += EmptyLayout::ICON_H;
    }
    if let Some(head) = lay.head {
        let hx = rect.center().x - head.size().x / 2.0;
        let hh = head.size().y;
        clip.galley(pos2(hx, y), head, DIM);
        y += hh + EmptyLayout::HEAD_GAP;
    }
    if let Some(g) = lay.hint {
        // Centre-aligned jobs are laid out around x = 0.
        clip.galley(pos2(rect.center().x, y), g, FAINT);
    }
}

/// Paints a rounded pill with optional leading dot; returns its rect. `pos` is the left-centre.
pub fn pill(
    painter: &egui::Painter,
    pos: egui::Pos2,
    text: &str,
    fg: Color32,
    bg: Color32,
    dot: Option<Color32>,
) -> Rect {
    let galley = painter.layout_no_wrap(text.to_owned(), small(), fg);
    let dot_w = if dot.is_some() { 12.0 } else { 0.0 };
    let size = vec2(galley.size().x + 16.0 + dot_w, 20.0);
    let r = Rect::from_min_size(pos2(pos.x, pos.y - size.y / 2.0), size);
    painter.rect_filled(r, CornerRadius::same(10), bg);
    if let Some(c) = dot {
        painter.circle_filled(pos2(r.min.x + 11.0, r.center().y), 3.5, c);
    }
    painter.galley(
        pos2(r.min.x + 8.0 + dot_w, r.center().y - galley.size().y / 2.0),
        galley,
        fg,
    );
    r
}

/// Width a [`pill`] would take.
pub fn pill_width(painter: &egui::Painter, text: &str, dot: bool) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), small(), TEXT)
        .size()
        .x
        + 16.0
        + if dot { 12.0 } else { 0.0 }
}

design_api! {
    /// The shape paired with a state colour, so a state never depends on colour alone.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum StateGlyph {
        /// Idle: a filled dot.
        Dot,
        /// Working: a three-quarter ring turning once per unit of `t`.
        Spinner {
            /// Rotation phase in turns; only the fractional part matters, so callers may pass
            /// seconds of uptime (pass the fractional part to keep full f32 precision).
            t: f32,
        },
        /// Needs you: a filled rounded square.
        RoundSquare,
        /// Done: a check mark.
        Check,
        /// Error: a filled triangle.
        Triangle,
        /// Quiet or waiting: a clock face.
        Clock,
    }

    /// Paints a state glyph of radius `r` centred on `center`.
    pub fn state_glyph(
        painter: &egui::Painter,
        center: Pos2,
        r: f32,
        glyph: StateGlyph,
        color: Color32,
    ) {
        let w = (r * 0.3).max(1.25);
        match glyph {
            StateGlyph::Dot => {
                painter.circle_filled(center, r * 0.6, color);
            }
            StateGlyph::Spinner { t } => {
                const SEGMENTS: usize = 18;
                let phase = if t.is_finite() { t.rem_euclid(1.0) } else { 0.0 };
                let start = phase * std::f32::consts::TAU;
                let ring = r - w / 2.0;
                let points = (0..=SEGMENTS)
                    .map(|i| {
                        #[allow(clippy::cast_precision_loss)]
                        let f = i as f32 / SEGMENTS as f32;
                        let a = start + f * 1.5 * std::f32::consts::PI;
                        center + ring * Vec2::angled(a)
                    })
                    .collect();
                painter.add(Shape::line(points, Stroke::new(w, color)));
            }
            StateGlyph::RoundSquare => {
                let side = r * 1.5;
                painter.rect_filled(
                    Rect::from_center_size(center, Vec2::splat(side)),
                    CornerRadius::from(side * 0.25),
                    color,
                );
            }
            StateGlyph::Check => {
                painter.add(Shape::line(
                    vec![
                        center + vec2(-0.65, 0.0) * r,
                        center + vec2(-0.2, 0.45) * r,
                        center + vec2(0.7, -0.5) * r,
                    ],
                    Stroke::new(w, color),
                ));
            }
            StateGlyph::Triangle => {
                painter.add(Shape::convex_polygon(
                    vec![
                        center + vec2(0.0, -0.95) * r,
                        center + vec2(0.95, 0.75) * r,
                        center + vec2(-0.95, 0.75) * r,
                    ],
                    color,
                    Stroke::NONE,
                ));
            }
            StateGlyph::Clock => {
                let stroke = Stroke::new(w * 0.8, color);
                painter.circle_stroke(center, r - w * 0.4, stroke);
                painter.line_segment([center, center + vec2(0.0, -0.5) * r], stroke);
                painter.line_segment([center, center + vec2(0.35, 0.0) * r], stroke);
            }
        }
    }

    /// Paints a keyboard key cap labelled `text`; returns its rect. `pos` is the left-centre.
    pub fn keycap(painter: &egui::Painter, pos: Pos2, text: &str) -> Rect {
        let galley = painter.layout_no_wrap(text.to_owned(), medium(FONT_CAPTION), DIM);
        let size = vec2((galley.size().x + 10.0).max(CHIP_H), CHIP_H);
        let r = Rect::from_min_size(pos2(pos.x, pos.y - size.y / 2.0), size);
        let radius = CornerRadius::same(CHIP_ROUNDING);
        painter.rect_filled(r, radius, SURFACE_3);
        let inset = f32::from(CHIP_ROUNDING);
        painter.line_segment(
            [
                pos2(r.min.x + inset, r.max.y - 0.5),
                pos2(r.max.x - inset, r.max.y - 0.5),
            ],
            Stroke::new(1.0, BORDER_STRONG),
        );
        painter.galley(r.center() - galley.size() / 2.0, galley, DIM);
        r
    }

    /// Paints a small tag (`text` in `fg` on `bg`); returns its rect. `pos` is the left-centre.
    pub fn chip(painter: &egui::Painter, pos: Pos2, text: &str, fg: Color32, bg: Color32) -> Rect {
        let galley = painter.layout_no_wrap(text.to_owned(), medium(FONT_CAPTION), fg);
        let size = vec2(galley.size().x + 12.0, CHIP_H);
        let r = Rect::from_min_size(pos2(pos.x, pos.y - size.y / 2.0), size);
        painter.rect_filled(r, CornerRadius::same(CHIP_ROUNDING), bg);
        painter.galley(r.center() - galley.size() / 2.0, galley, fg);
        r
    }

    /// Paints a sparkline of `values` (oldest first) filling `rect`: a 1px line over an area
    /// filled at `fill_alpha`, and optionally a dot on the latest value. Draws nothing when
    /// there are fewer than two values or all are zero.
    pub fn sparkline(
        painter: &egui::Painter,
        rect: Rect,
        values: &[f32],
        line: Color32,
        fill_alpha: f32,
        last_dot: Option<Color32>,
    ) {
        let clean = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
        let max = values.iter().copied().map(clean).fold(0.0_f32, f32::max);
        if values.len() < 2 || max <= 0.0 || rect.width() < 2.0 || rect.height() < 2.0 {
            return;
        }
        #[allow(clippy::cast_precision_loss)]
        let step = rect.width() / (values.len() - 1) as f32;
        let points: Vec<Pos2> = values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                #[allow(clippy::cast_precision_loss)]
                let x = rect.min.x + i as f32 * step;
                pos2(x, rect.max.y - clean(*v) / max * rect.height())
            })
            .collect();
        let fill = tint(line, fill_alpha);
        if fill.a() > 0 {
            let mut mesh = Mesh::default();
            for p in &points {
                mesh.colored_vertex(*p, fill);
                mesh.colored_vertex(pos2(p.x, rect.max.y), fill);
            }
            for i in 0..points.len() - 1 {
                // Vertex indices fit in u32: a sparkline has at most a few hundred values.
                #[allow(clippy::cast_possible_truncation)]
                let k = (2 * i) as u32;
                mesh.add_triangle(k, k + 1, k + 2);
                mesh.add_triangle(k + 1, k + 3, k + 2);
            }
            painter.add(mesh);
        }
        let last = points[points.len() - 1];
        painter.add(Shape::line(points, Stroke::new(1.0, line)));
        if let Some(c) = last_dot {
            painter.circle_filled(last, 2.0, c);
        }
    }

    /// Paints a diff summary: `+N` in [`OK`] and `−M` in [`ERR`], then (with `squares`) five
    /// 7px squares split in proportion: filled green for added, hollow red for removed (so the
    /// split does not rely on colour), grey for the remainder of a small diff.
    /// Returns its rect. `pos` is the left-centre.
    pub fn diffstat(
        painter: &egui::Painter,
        pos: Pos2,
        added: u32,
        removed: u32,
        squares: bool,
    ) -> Rect {
        const SQUARES: u32 = 5;
        const SQUARE: f32 = 7.0;
        let plus = painter.layout_no_wrap(format!("+{added}"), num(11.0), OK);
        let minus = painter.layout_no_wrap(format!("\u{2212}{removed}"), num(11.0), ERR);
        let h = plus.size().y.max(minus.size().y);
        let mut x = pos.x;
        let plus_w = plus.size().x;
        painter.galley(pos2(x, pos.y - plus.size().y / 2.0), plus, OK);
        x += plus_w + 4.0;
        let minus_w = minus.size().x;
        painter.galley(pos2(x, pos.y - minus.size().y / 2.0), minus, ERR);
        x += minus_w;
        if squares {
            let total = u64::from(added) + u64::from(removed);
            let coloured = total.min(u64::from(SQUARES));
            // Proportional split of the coloured squares; a non-zero side keeps at least one.
            let mut green = (u64::from(added) * coloured + total / 2)
                .checked_div(total)
                .unwrap_or(0);
            if added > 0 && green == 0 {
                green = 1;
            }
            if removed > 0 && green == coloured && coloured > 0 {
                green = coloured - 1;
            }
            x += 6.0;
            for i in 0..u64::from(SQUARES) {
                let r = Rect::from_min_size(pos2(x, pos.y - SQUARE / 2.0), Vec2::splat(SQUARE));
                if i < green {
                    painter.rect_filled(r, CornerRadius::same(1), OK);
                } else if i < coloured {
                    painter.rect_stroke(
                        r,
                        CornerRadius::same(1),
                        Stroke::new(1.0, ERR),
                        StrokeKind::Inside,
                    );
                } else {
                    painter.rect_filled(r, CornerRadius::same(1), SURFACE_3);
                }
                x += SQUARE + 1.0;
            }
            x -= 1.0;
        }
        Rect::from_min_max(pos2(pos.x, pos.y - h / 2.0), pos2(x, pos.y + h / 2.0))
    }
}

/// A square icon button. `on` shows it toggled (accent tint). Always has a tooltip, which is
/// also its accessible name.
pub fn icon_button(
    ui: &mut egui::Ui,
    glyph: &str,
    on: bool,
    enabled: bool,
    tooltip: &str,
) -> Response {
    let size = vec2(CONTROL_H + 2.0, CONTROL_H);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let resp = resp.on_hover_text(tooltip);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tooltip));
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let radius = CornerRadius::same(CONTROL_ROUNDING);
        let (bg, fg) = if !enabled {
            (Color32::TRANSPARENT, FAINT_DECOR)
        } else if on {
            (ACCENT.gamma_multiply(0.22), ACCENT)
        } else if resp.hovered() {
            (SURFACE_3, TEXT)
        } else {
            (Color32::TRANSPARENT, DIM)
        };
        p.rect_filled(rect, radius, bg);
        if on {
            p.rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, ACCENT.gamma_multiply(0.5)),
                StrokeKind::Inside,
            );
        }
        p.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(16.0),
            fg,
        );
    }
    resp
}

/// Colour for a syntax token.
pub fn token_color(kind: TokenKind) -> Color32 {
    match kind {
        TokenKind::Plain => Color32::from_rgb(0xd5, 0xda, 0xe3),
        TokenKind::Keyword => Color32::from_rgb(0xff, 0x9e, 0x64),
        TokenKind::Type => Color32::from_rgb(0x7d, 0xcf, 0xff),
        TokenKind::String => Color32::from_rgb(0x9e, 0xce, 0x6a),
        TokenKind::Number => Color32::from_rgb(0xe0, 0xaf, 0x68),
        TokenKind::Comment => Color32::from_rgb(0x5f, 0x68, 0x78),
        TokenKind::Punct => Color32::from_rgb(0x9a, 0xa5, 0xb4),
        TokenKind::Function => Color32::from_rgb(0x7a, 0xa2, 0xf7),
        TokenKind::Tag => Color32::from_rgb(0xf7, 0x76, 0x8e),
        TokenKind::Attribute => Color32::from_rgb(0xe5, 0xc0, 0x7b),
        TokenKind::Macro => Color32::from_rgb(0xbb, 0x9a, 0xf7),
    }
}

/// Heat colour for something last changed `age_ms` ago: accent when fresh, fading to dim over
/// five minutes.
pub fn heat_color(age_ms: u64) -> Color32 {
    const FADE_MS: f32 = 300_000.0;
    #[allow(clippy::cast_precision_loss)]
    let t = (age_ms as f32 / FADE_MS).clamp(0.0, 1.0);
    lerp_color(ACCENT, DIM, t)
}

/// Linear interpolation between two opaque colours.
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        let v = f32::from(x) + (f32::from(y) - f32::from(x)) * t;
        // In range by construction (convex combination of two u8 values).
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let out = v.round().clamp(0.0, 255.0) as u8;
        out
    };
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heat_endpoints() {
        assert_eq!(heat_color(0), ACCENT);
        assert_eq!(heat_color(10 * 60_000), DIM);
    }

    /// `fg` drawn at `alpha` over `bg` (8-bit straight-alpha blend, as the compositor does).
    fn over(fg: Color32, alpha: f32, bg: Color32) -> Color32 {
        let mix = |f: u8, b: u8| {
            let v = f32::from(f) * alpha + f32::from(b) * (1.0 - alpha);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let out = v.round().clamp(0.0, 255.0) as u8;
            out
        };
        Color32::from_rgb(
            mix(fg.r(), bg.r()),
            mix(fg.g(), bg.g()),
            mix(fg.b(), bg.b()),
        )
    }

    #[test]
    fn contrast_text_tokens() {
        assert!((contrast_ratio(Color32::WHITE, Color32::BLACK) - 21.0).abs() < 0.01);
        let text = [
            ("TEXT", TEXT),
            ("DIM", DIM),
            ("FAINT", FAINT),
            ("OK", OK),
            ("ERR", ERR),
            ("WARN", WARN),
            ("INFO", INFO),
            ("AGENT", AGENT),
            ("SCENE", SCENE),
            ("FILE", FILE),
            ("ACCENT", ACCENT),
        ];
        for (name, fg) in text {
            for (surface, bg) in [("BG", BG), ("PANEL", PANEL), ("SURFACE_2", SURFACE_2)] {
                let r = contrast_ratio(fg, bg);
                assert!(r >= 4.5, "{name} on {surface}: {r:.2}:1");
            }
        }
        // FAINT_DECOR is decoration only: it must stay below text contrast so nobody mistakes
        // it for a text colour.
        assert!(contrast_ratio(FAINT_DECOR, PANEL) < 4.5);
        // HUD at its opacity floor over a dark desktop: the card still lifts off the backdrop
        // (more than with the previous #15181e card) and text on it stays AA.
        let hud = over(PANEL, 0.35, Color32::BLACK);
        let old_hud = over(Color32::from_rgb(0x15, 0x18, 0x1e), 0.35, Color32::BLACK);
        assert!(relative_luminance(hud) > relative_luminance(old_hud));
        let lift = contrast_ratio(hud, Color32::BLACK);
        assert!(lift >= 1.05, "HUD card over black: {lift:.3}:1");
        for (name, fg) in [("TEXT", TEXT), ("DIM", DIM)] {
            let r = contrast_ratio(fg, hud);
            assert!(r >= 4.5, "{name} on HUD over black: {r:.2}:1");
        }
        // Over a white desktop a 35% dark card cannot carry light text: TEXT needs ~70% card
        // alpha and DIM ~90%. Pin those so a palette change that makes it worse is noticed.
        for (name, fg, alpha) in [("TEXT", TEXT, 0.7), ("DIM", DIM, 0.9)] {
            let r = contrast_ratio(fg, over(PANEL, alpha, Color32::WHITE));
            assert!(r >= 4.5, "{name} on HUD at {alpha} over white: {r:.2}:1");
        }
    }

    /// CIE L*a*b* (D65) of an sRGB colour seen with deuteranopia (Machado et al. 2009,
    /// severity 1.0, applied in linear RGB).
    fn deuteranopia_lab(c: Color32) -> [f32; 3] {
        const M: [[f32; 3]; 3] = [
            [0.367_322, 0.860_646, -0.227_968],
            [0.280_085, 0.672_501, 0.047_413],
            [-0.011_820, 0.042_940, 0.968_881],
        ];
        let lin = |v: u8| {
            let s = f32::from(v) / 255.0;
            if s <= 0.040_45 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        let rgb = [lin(c.r()), lin(c.g()), lin(c.b())];
        let [r, g, b] =
            M.map(|row| (row[0] * rgb[0] + row[1] * rgb[1] + row[2] * rgb[2]).clamp(0.0, 1.0));
        let x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.950_47;
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.088_83;
        let f = |t: f32| {
            if t > 0.008_856 {
                t.cbrt()
            } else {
                7.787 * t + 16.0 / 116.0
            }
        };
        [
            116.0 * f(y) - 16.0,
            500.0 * (f(x) - f(y)),
            200.0 * (f(y) - f(z)),
        ]
    }

    fn delta_e(a: Color32, b: Color32) -> f32 {
        let (a, b) = (deuteranopia_lab(a), deuteranopia_lab(b));
        a.iter()
            .zip(b)
            .map(|(x, y)| (x - y) * (x - y))
            .sum::<f32>()
            .sqrt()
    }

    #[test]
    fn state_colors_distinct_under_deuteranopia() {
        let d = delta_e(ERR, WARN);
        assert!(d >= 20.0, "ERR vs WARN under deuteranopia: ΔE {d:.1}");
        // The live accent stays apart from both outcome colours.
        for (name, c) in [("ERR", ERR), ("OK", OK)] {
            let d = delta_e(ACCENT, c);
            assert!(d >= 20.0, "ACCENT vs {name} under deuteranopia: ΔE {d:.1}");
        }
        // ERR and OK are close for deuteranopes (ΔE about 4), which is why every state colour
        // is paired with a StateGlyph shape and diffstat draws removed squares hollow.
    }

    #[test]
    fn hint_spans_parse_backticks() {
        assert_eq!(
            hint_spans("run `glassbox demo` to try it"),
            vec![
                ("run ", false),
                ("glassbox demo", true),
                (" to try it", false)
            ]
        );
        assert_eq!(hint_spans("`glassbox demo`"), vec![("glassbox demo", true)]);
        // Unbalanced: the stray backtick is shown as typed.
        assert_eq!(
            hint_spans("a `b` c `d"),
            vec![("a ", false), ("b", true), (" c `d", false)]
        );
        assert_eq!(hint_spans("`"), vec![("`", false)]);
        assert_eq!(hint_spans("``"), Vec::<(&str, bool)>::new());
        assert_eq!(hint_spans(""), Vec::<(&str, bool)>::new());
    }

    /// The painted hint has no literal backticks, and whatever shows fits its rect, even a long
    /// hint in a short, narrow slot.
    #[test]
    fn empty_state_fits_and_hides_backticks() {
        let long = "Run `glassbox demo`, or start working in Claude Code or Claude Desktop.";
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let p = ui.painter();
            for (w, h) in [
                (120.0, 30.0),
                (120.0, 45.0),
                (120.0, 59.0),
                (120.0, 80.0),
                (160.0, 110.0),
                (300.0, 45.0),
                (300.0, 200.0),
                (1000.0, 600.0),
            ] {
                let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h));
                let lay = empty_state_layout(p, r, "Waiting for activity", long)
                    .expect("big enough for text");
                assert!(lay.height() <= h, "{w}x{h}: {} tall", lay.height());
                let hint = lay.hint.expect("the hint always shows");
                assert!(!hint.text().contains('`'), "{w}x{h}: {:?}", hint.text());
                assert!(hint.text().contains("glassbox demo"));
                assert_eq!(lay.head.is_some(), h >= 60.0, "{w}x{h}");
                empty_state(p, r, icon::PULSE, "Waiting for activity", long);
            }
            assert!(
                empty_state_layout(
                    p,
                    Rect::from_min_size(Pos2::ZERO, vec2(39.0, 80.0)),
                    "a",
                    "b"
                )
                .is_none()
            );
        });
        out.textures_delta.clear();
    }

    /// No font ahead of the icon font in any family maps an icon's code point, so every icon
    /// renders from Phosphor and never as another font's glyph.
    #[test]
    fn icons_are_never_shadowed() {
        use skrifa::MetadataProvider as _;
        let defs = font_definitions();
        let cps = icon_codepoints();
        assert!(cps.len() > 50, "icon code points: {}", cps.len());
        for (family, chain) in &defs.families {
            let Some(at) = chain.iter().position(|f| f == icons::regular::FONT_NAME) else {
                continue;
            };
            assert!(
                at <= 1,
                "{family:?}: icons right behind the text font, at {at}"
            );
            for name in &chain[..at] {
                let data = &defs.font_data[name];
                let font = skrifa::FontRef::from_index(data.font.as_ref().as_ref(), data.index)
                    .expect("registered fonts parse");
                let shadowed: Vec<_> = cps
                    .iter()
                    .filter(|cp| font.charmap().map(**cp).is_some())
                    .collect();
                assert!(shadowed.is_empty(), "{name} shadows icons {shadowed:x?}");
            }
        }
    }

    /// The system UI font, when present, is registered once and shared by all three weights.
    #[test]
    fn weights_share_one_font_file() {
        let defs = font_definitions();
        for family in [
            FontFamily::Proportional,
            MEDIUM_FAMILY.clone(),
            SEMIBOLD_FAMILY.clone(),
            FontFamily::Monospace,
        ] {
            let chain = &defs.families[&family];
            assert!(chain.iter().any(|f| f == "Hack"), "{family:?} keeps Hack");
            assert!(
                chain.iter().any(|f| f == icons::regular::FONT_NAME),
                "{family:?} keeps the icons"
            );
        }
        if let (Some(r), Some(s)) = (
            defs.font_data.get("ui-regular"),
            defs.font_data.get("ui-semibold"),
        ) {
            assert!(
                Arc::ptr_eq(&r.font, &s.font) || r.tweak.coords.as_ref().is_empty(),
                "a variable UI font is read once"
            );
        }
    }

    /// Paints every component at awkward sizes: nothing may panic.
    #[test]
    fn components_paint_at_any_size() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let p = ui.painter();
            for r in [
                Rect::from_min_size(pos2(0.0, 0.0), vec2(0.0, 0.0)),
                Rect::from_min_size(pos2(5.0, 5.0), vec2(1.0, 300.0)),
                Rect::from_min_size(pos2(5.0, 5.0), vec2(300.0, 45.0)),
                Rect::from_min_size(pos2(5.0, 5.0), vec2(300.0, 200.0)),
            ] {
                card(p, r, 0.35);
                card_focused(p, r, 1.0);
                empty_state(
                    p,
                    r,
                    icon::PULSE,
                    "Nothing yet",
                    "Run `glassbox demo` or `x",
                );
                sparkline(p, r, &[0.0, 3.0, f32::NAN, -1.0, 2.0], OK, 0.2, Some(OK));
                sparkline(p, r, &[0.0, 0.0], OK, 0.2, None);
                sparkline(p, r, &[], OK, 0.2, None);
                sparkline(p, r, &[1.0, 2.0], OK, f32::NAN, None);
                sparkline(p, r, &[1.0, 2.0], OK, -1.0, None);
                sparkline(p, r, &[1.0, 2.0], OK, f32::INFINITY, None);
            }
            assert_eq!(tint(OK, f32::NAN), Color32::TRANSPARENT);
            assert_eq!(with_opacity(OK, 2.0), OK);
            let job = caption_upper("files", FAINT);
            assert_eq!(job.text, "FILES");
            assert!((job.sections[0].format.extra_letter_spacing - 0.3).abs() < f32::EPSILON);
            for g in [
                StateGlyph::Dot,
                StateGlyph::Spinner { t: 1.3 },
                StateGlyph::RoundSquare,
                StateGlyph::Check,
                StateGlyph::Triangle,
                StateGlyph::Clock,
            ] {
                state_glyph(p, pos2(10.0, 10.0), 0.0, g, STATE_WORKING);
                state_glyph(p, pos2(10.0, 10.0), 6.0, g, STATE_WORKING);
            }
            for t in [86_400.0 * 30.0, -3.25, f32::NAN, f32::INFINITY] {
                state_glyph(p, pos2(10.0, 10.0), 6.0, StateGlyph::Spinner { t }, OK);
            }
            let k = keycap(p, pos2(0.0, 9.0), "Ctrl");
            assert!((k.height() - CHIP_H).abs() < 0.01);
            let c = chip(p, pos2(0.0, 9.0), "Edit", FILE, tint(FILE, TINT_CHIP));
            assert!((c.height() - CHIP_H).abs() < 0.01);
            for (a, r) in [
                (0, 0),
                (214, 38),
                (0, 9),
                (3, 0),
                (1, 1),
                (u32::MAX, u32::MAX),
            ] {
                let d = diffstat(p, pos2(0.0, 9.0), a, r, true);
                assert!(d.width() > 35.0);
            }
            let _ = (display(), num(FONT_NUM), ELEV_RAISED);
        });
        out.textures_delta.clear();
    }

    /// Measures the RAM the system fonts cost (run with `--ignored --nocapture`).
    #[test]
    #[ignore = "measurement, not a check"]
    fn measure_system_font_ram() {
        #[allow(clippy::cast_precision_loss)]
        let mb = || memory_stats::memory_stats().map_or(0.0, |m| m.physical_mem as f64 / 1048576.0);
        let sample = "The quick brown fox jumps over the lazy dog 0123456789 +214 −38 · ~$0.31 …";
        let render = |defs: egui::FontDefinitions| {
            let ctx = egui::Context::default();
            ctx.set_fonts(defs);
            for ppp in [1.0, 1.25, 2.0] {
                let mut input = egui::RawInput::default();
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(ppp);
                let mut out = ctx.run_ui(input, |ui| {
                    for font in [
                        caption(),
                        small(),
                        body(),
                        label(),
                        heading(),
                        display(),
                        mono(),
                    ] {
                        ui.painter().text(
                            pos2(0.0, 0.0),
                            egui::Align2::LEFT_TOP,
                            sample,
                            font,
                            TEXT,
                        );
                    }
                });
                out.textures_delta.clear();
            }
            ctx
        };
        let before = mb();
        let _default = render({
            let mut d = egui::FontDefinitions::default();
            for f in [MEDIUM_FAMILY.clone(), SEMIBOLD_FAMILY.clone()] {
                let chain = d.families[&FontFamily::Proportional].clone();
                d.families.insert(f, chain);
            }
            d
        });
        let with_default = mb();
        let _ = SystemFonts::get();
        let read = mb();
        // Font files are read onto the heap, so their size is the cost of reading them. Only
        // measured on Windows (Segoe UI Variable 1.8 MB + Cascadia Mono 0.4 MB); macOS's SFNS.ttf
        // is larger, so re-run this there before relying on the budget.
        let (ui, mono) = font_candidates();
        let sizes: Vec<String> = ui
            .iter()
            .flat_map(|c| match c {
                UiCandidate::Variable(p) => vec![p.clone()],
                UiCandidate::Static { regular, bold } => vec![regular.clone(), bold.clone()],
            })
            .chain(mono)
            .filter_map(|p| {
                let len = std::fs::metadata(&p).ok()?.len();
                Some(format!("{} {} KB", p.display(), len / 1024))
            })
            .collect();
        println!("font files present: {}", sizes.join(", "));
        let _system = render(font_definitions());
        let with_system = mb();
        println!(
            "egui default fonts: +{:.1} MB; system font files read: +{:.1} MB; \
             system fonts rendered: +{:.1} MB (total {:.1} -> {:.1} MB)",
            with_default - before,
            read - with_default,
            with_system - read,
            before,
            with_system
        );
    }
}

#[cfg(test)]
mod glyph_tests {
    /// Every glyph the UI draws must exist in the loaded fonts (no tofu boxes).
    #[test]
    fn ui_glyphs_exist_in_fonts() {
        use super::icon;
        let ctx = egui::Context::default();
        ctx.set_fonts(super::font_definitions());
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
        let mut glyphs: String = "●○…→←•−·×".into();
        for g in [
            icon::PULSE,
            icon::CODE,
            icon::CUBE,
            icon::TERMINAL_WINDOW,
            icon::FILES,
            icon::PUSH_PIN,
            icon::GEAR_SIX,
            icon::ROBOT,
            icon::PLAY,
            icon::PLUGS_CONNECTED,
            icon::CHECK,
            icon::CORNERS_OUT,
            icon::MOON,
            icon::COPY,
            icon::TRASH,
            icon::CIRCLE,
            icon::CIRCLE_DASHED,
            icon::CHECK_SQUARE,
            icon::LIST_CHECKS,
            icon::TIMER,
            icon::ARROW_UP,
            icon::ARROW_DOWN,
            icon::FLAG,
            icon::RECEIPT,
            icon::CLIPBOARD_TEXT,
            icon::STACK,
            icon::KEYBOARD,
            icon::DOTS_SIX_VERTICAL,
            icon::CARET_LEFT,
            icon::SIDEBAR_SIMPLE,
            icon::ROWS,
        ] {
            glyphs.push_str(g);
        }
        let fonts = [
            egui::FontId::proportional(12.0),
            super::label(),
            super::heading(),
            super::mono(),
        ];
        let missing: String = ctx.fonts_mut(|f| {
            let mut missing = String::new();
            for font in &fonts {
                missing.extend(glyphs.chars().filter(|c| !f.has_glyph(font, *c)));
            }
            missing
        });
        assert!(missing.is_empty(), "missing glyphs: {missing:?}");
    }
}
