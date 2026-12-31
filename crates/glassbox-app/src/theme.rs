//! The GlassBox design system: colour tokens, type scale, spacing, icons, egui visuals and the
//! small painted components (cards, pills, chips, glyphs, icon buttons) every panel is built from.
//!
//! Palette: a cool near-black base with three surface elevations, one warm accent that means
//! "live/now", a distinct hue per panel and state colours that are always paired with a shape;
//! and a light twin with the same hues. The colour tokens read the current palette at runtime:
//! it follows the OS light/dark setting (or a fixed [`Mode`]) and the user's [`Overrides`].
//! Every text token reaches WCAG AA (4.5:1) on every surface, and on its own chip tint over every
//! surface, in every palette (see the tests).
//!
//! Type: the system UI font (Segoe UI Variable, SF, Inter/Cantarell/Noto) in three weights and
//! the system monospace font, read once at startup; egui's bundled fonts are the fallback.

use std::cell::{Cell, RefCell};
use std::sync::{Arc, LazyLock};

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

/// Every colour (and elevation shadow) the UI paints with, for one theme.
///
/// [`DARK`] and [`LIGHT`] are the built-in palettes; [`set_appearance`] builds variants of them
/// with the user's accent, background tint and state colours. The UI reads the current one
/// through the tokens below ([`TEXT`], [`ACCENT`], ...).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Light text on dark surfaces (egui's `dark_mode`).
    pub dark: bool,
    /// Window background (behind the cards).
    pub bg: Color32,
    /// Card surface.
    pub panel: Color32,
    /// Raised surface (header/status bars, inputs, inactive controls).
    pub surface_2: Color32,
    /// Hovered surface, chips and keycaps.
    pub surface_3: Color32,
    /// Sunken surface: terminal and console wells, settings groups.
    pub well: Color32,
    /// egui's `extreme_bg_color` (text edits, scroll tracks).
    pub extreme_bg: Color32,
    /// Hairline border, for dividers and focus only (cards have no outline).
    pub border: Color32,
    /// Focus/hover ring.
    pub border_strong: Color32,
    /// 1px inner top edge of a card (premultiplied).
    pub highlight_top: Color32,
    /// Primary text.
    pub text: Color32,
    /// Text on a hovered or pressed control (the strongest text colour).
    pub text_strong: Color32,
    /// Secondary text.
    pub dim: Color32,
    /// Tertiary text (captions, meta, inactive tabs). Still AA on every surface, but not on a
    /// chip fill (chips use DIM or a hue).
    pub faint: Color32,
    /// Decoration only (strokes, grids, idle dots, inactive glyphs). Never text.
    pub faint_decor: Color32,
    /// Accent (warm orange), reserved for live/now/primary.
    pub accent: Color32,
    /// Success (green).
    pub ok: Color32,
    /// Error (pink-red, distinct from amber under deuteranopia).
    pub err: Color32,
    /// Warning (yellow-amber).
    pub warn: Color32,
    /// Informational (blue).
    pub info: Color32,
    /// Subagents (violet).
    pub agent: Color32,
    /// 3D scene (teal).
    pub scene: Color32,
    /// File edits (a muted sand).
    pub file: Color32,
    /// Run state: working.
    pub state_working: Color32,
    /// Run state: needs the user.
    pub state_needs: Color32,
    /// Run state: the turn finished.
    pub state_done: Color32,
    /// Run state: the turn failed.
    pub state_error: Color32,
    /// Run state: working but quiet for a suspiciously long time.
    pub state_quiet: Color32,
    /// Run state: nothing is happening.
    pub state_idle: Color32,
    /// Clear colour of the 3D viewport.
    pub scene_bg: Color32,
    /// Syntax colours, one per [`TokenKind`].
    pub syntax: Syntax,
    /// Sticky headers and the state pill on hover.
    pub elev_raised: Shadow,
    /// Menus and popovers.
    pub elev_popover: Shadow,
    /// Toasts, modals and the expanded HUD card.
    pub elev_overlay: Shadow,
}

/// Syntax-highlighting colours, one per [`TokenKind`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Syntax {
    /// Plain code.
    pub plain: Color32,
    /// Keywords.
    pub keyword: Color32,
    /// Type names.
    pub ty: Color32,
    /// String literals.
    pub string: Color32,
    /// Number literals.
    pub number: Color32,
    /// Comments.
    pub comment: Color32,
    /// Punctuation.
    pub punct: Color32,
    /// Function names.
    pub function: Color32,
    /// Markup tags.
    pub tag: Color32,
    /// Markup attributes.
    pub attribute: Color32,
    /// Macros.
    pub macro_: Color32,
}

impl Palette {
    /// Sets the run-state colours from the base colours they mean.
    const fn with_states(mut self) -> Palette {
        self.state_working = self.accent;
        self.state_needs = self.warn;
        self.state_done = self.ok;
        self.state_error = self.err;
        self.state_quiet = self.warn;
        self.state_idle = self.faint_decor;
        self
    }

    /// Colour of a syntax token.
    pub fn token(&self, kind: TokenKind) -> Color32 {
        let s = &self.syntax;
        match kind {
            TokenKind::Plain => s.plain,
            TokenKind::Keyword => s.keyword,
            TokenKind::Type => s.ty,
            TokenKind::String => s.string,
            TokenKind::Number => s.number,
            TokenKind::Comment => s.comment,
            TokenKind::Punct => s.punct,
            TokenKind::Function => s.function,
            TokenKind::Tag => s.tag,
            TokenKind::Attribute => s.attribute,
            TokenKind::Macro => s.macro_,
        }
    }
}

/// Shorthand for the palettes below.
const fn rgb(hex: u32) -> Color32 {
    let [_, r, g, b] = hex.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

/// A drop shadow of `alpha` black.
const fn shadow(offset: i8, blur: u8, alpha: u8) -> Shadow {
    Shadow {
        offset: [0, offset],
        blur,
        spread: 0,
        color: Color32::from_black_alpha(alpha),
    }
}

/// The dark palette: a cool near-black base with three surface elevations, one warm accent that
/// means "live/now", a distinct hue per panel and state colours paired with a shape.
pub static DARK: Palette = Palette {
    dark: true,
    bg: rgb(0x0e1014),
    panel: rgb(0x181b22),
    surface_2: rgb(0x1e222a),
    surface_3: rgb(0x272c36),
    well: rgb(0x0f1216),
    extreme_bg: rgb(0x0b0d11),
    border: rgb(0x262c35),
    border_strong: rgb(0x38404c),
    // About 4% white.
    highlight_top: Color32::from_rgba_premultiplied(10, 10, 10, 10),
    text: rgb(0xe7eaf0),
    text_strong: Color32::WHITE,
    dim: rgb(0x9ea7b3),
    faint: rgb(0x8d95a1),
    faint_decor: rgb(0x676f7c),
    accent: rgb(0xff8f40),
    ok: rgb(0x3fcf8e),
    err: rgb(0xff7895),
    warn: rgb(0xe8c547),
    info: rgb(0x5caaff),
    agent: rgb(0xb097fa),
    scene: rgb(0x2dd4bf),
    file: rgb(0xd4a373),
    state_working: Color32::PLACEHOLDER,
    state_needs: Color32::PLACEHOLDER,
    state_done: Color32::PLACEHOLDER,
    state_error: Color32::PLACEHOLDER,
    state_quiet: Color32::PLACEHOLDER,
    state_idle: Color32::PLACEHOLDER,
    scene_bg: rgb(0x1d1f23),
    syntax: Syntax {
        plain: rgb(0xd5dae3),
        keyword: rgb(0xff9e64),
        ty: rgb(0x7dcfff),
        string: rgb(0x9ece6a),
        number: rgb(0xe0af68),
        comment: rgb(0x5f6878),
        punct: rgb(0x9aa5b4),
        function: rgb(0x7aa2f7),
        tag: rgb(0xf7768e),
        attribute: rgb(0xe5c07b),
        macro_: rgb(0xbb9af7),
    },
    elev_raised: shadow(2, 8, 90),
    elev_popover: shadow(6, 18, 115),
    elev_overlay: shadow(8, 28, 140),
}
.with_states();

/// The light palette: cool light greys with white cards, the same hues as [`DARK`] deepened
/// until every text colour reaches AA on every surface, and softer shadows.
pub static LIGHT: Palette = Palette {
    dark: false,
    bg: rgb(0xeceff3),
    panel: rgb(0xffffff),
    surface_2: rgb(0xf4f6f9),
    surface_3: rgb(0xe5e9ef),
    well: rgb(0xf3f5f8),
    extreme_bg: rgb(0xfafbfc),
    border: rgb(0xdce0e7),
    border_strong: rgb(0xc2c8d2),
    // About 60% white: a faint sheen on tinted cards, invisible on white ones.
    highlight_top: Color32::from_rgba_premultiplied(153, 153, 153, 153),
    text: rgb(0x1a1e26),
    text_strong: rgb(0x0b0d11),
    dim: rgb(0x4a525f),
    faint: rgb(0x5c6471),
    faint_decor: rgb(0xa2a9b4),
    accent: rgb(0x9c3f00),
    ok: rgb(0x116a41),
    err: rgb(0xae1f46),
    warn: rgb(0x765800),
    info: rgb(0x1c5bad),
    agent: rgb(0x6542c6),
    scene: rgb(0x0a685e),
    file: rgb(0x7f5323),
    state_working: Color32::PLACEHOLDER,
    state_needs: Color32::PLACEHOLDER,
    state_done: Color32::PLACEHOLDER,
    state_error: Color32::PLACEHOLDER,
    state_quiet: Color32::PLACEHOLDER,
    state_idle: Color32::PLACEHOLDER,
    scene_bg: rgb(0xe8ebf0),
    syntax: Syntax {
        plain: rgb(0x2a303a),
        keyword: rgb(0xb3401a),
        ty: rgb(0x0a6a8f),
        string: rgb(0x3a7417),
        number: rgb(0x8f5c00),
        comment: rgb(0x68707d),
        punct: rgb(0x525a67),
        function: rgb(0x2c5cc0),
        tag: rgb(0xbb2450),
        attribute: rgb(0x7f5a00),
        macro_: rgb(0x7440c2),
    },
    elev_raised: shadow(2, 8, 30),
    elev_popover: shadow(6, 18, 45),
    elev_overlay: shadow(8, 28, 60),
}
.with_states();

/// A name for one value of the current [`Palette`]: a colour, or (for the `ELEV_*` tokens) a
/// shadow.
///
/// A token reads the palette each time it is used, so the theme changes at runtime while call
/// sites keep their names. It derefs to its value: `Color32` methods work on it directly
/// (`theme::ACCENT.gamma_multiply(0.5)`), APIs that take `impl Into<Color32>` accept it as is,
/// and `*theme::TEXT` is the `Color32` where one is needed by value. A token kept in a struct
/// (rather than the colour it reads) follows later theme changes.
pub struct Token<T: 'static = Color32>(fn(&Palette) -> &T);

impl<T> Clone for Token<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Token<T> {}

impl<T> std::ops::Deref for Token<T> {
    type Target = T;

    fn deref(&self) -> &T {
        (self.0)(palette())
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for Token<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Token({:?})", **self)
    }
}

impl<T: PartialEq> PartialEq for Token<T> {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl PartialEq<Color32> for Token {
    fn eq(&self, other: &Color32) -> bool {
        **self == *other
    }
}

impl PartialEq<Token> for Color32 {
    fn eq(&self, other: &Token) -> bool {
        *self == **other
    }
}

impl From<Token> for Color32 {
    fn from(t: Token) -> Color32 {
        *t
    }
}

impl From<Token<Shadow>> for Shadow {
    fn from(t: Token<Shadow>) -> Shadow {
        *t
    }
}

/// Window background (behind the cards).
pub const BG: Token = Token(|p| &p.bg);
/// Card surface.
pub const PANEL: Token = Token(|p| &p.panel);
/// Raised surface (header/status bars, inputs, inactive controls).
pub const SURFACE_2: Token = Token(|p| &p.surface_2);
/// Hovered surface, chips and keycaps.
pub const SURFACE_3: Token = Token(|p| &p.surface_3);
/// Sunken surface: terminal and console wells, settings groups.
pub const WELL: Token = Token(|p| &p.well);
/// Hairline border, for dividers and focus only (cards have no outline).
pub const BORDER: Token = Token(|p| &p.border);
/// Focus/hover ring.
pub const BORDER_STRONG: Token = Token(|p| &p.border_strong);
/// 1px inner top edge of a card (premultiplied).
pub const HIGHLIGHT_TOP: Token = Token(|p| &p.highlight_top);
/// Primary text.
pub const TEXT: Token = Token(|p| &p.text);
/// Secondary text.
pub const DIM: Token = Token(|p| &p.dim);
/// Tertiary text (captions, meta, inactive tabs). Still AA on every surface, but not on a chip
/// fill (chips use [`DIM`] or a hue).
pub const FAINT: Token = Token(|p| &p.faint);
/// Decoration only (strokes, grids, idle dots, inactive glyphs). Never use it for text.
pub const FAINT_DECOR: Token = Token(|p| &p.faint_decor);
/// Accent (warm orange), reserved for live/now/primary.
pub const ACCENT: Token = Token(|p| &p.accent);
/// Success (green).
pub const OK: Token = Token(|p| &p.ok);
/// Error (pink-red, distinct from amber under deuteranopia).
pub const ERR: Token = Token(|p| &p.err);
/// Warning (yellow-amber).
pub const WARN: Token = Token(|p| &p.warn);
/// Informational (blue).
pub const INFO: Token = Token(|p| &p.info);
/// Subagents (violet).
pub const AGENT: Token = Token(|p| &p.agent);
/// 3D scene (teal).
pub const SCENE: Token = Token(|p| &p.scene);
/// Clear colour of the 3D viewport.
pub const SCENE_BG: Token = Token(|p| &p.scene_bg);

design_api! {
    /// File edits (Edit/Write/MultiEdit tool looks, file dots): a muted sand.
    pub const FILE: Token = Token(|p| &p.file);

    /// Run state: Claude is working.
    pub const STATE_WORKING: Token = Token(|p| &p.state_working);
    /// Run state: Claude needs the user.
    pub const STATE_NEEDS: Token = Token(|p| &p.state_needs);
    /// Run state: the turn finished.
    pub const STATE_DONE: Token = Token(|p| &p.state_done);
    /// Run state: the turn failed.
    pub const STATE_ERROR: Token = Token(|p| &p.state_error);
    /// Run state: working but quiet for a suspiciously long time.
    pub const STATE_QUIET: Token = Token(|p| &p.state_quiet);
    /// Run state: nothing is happening.
    pub const STATE_IDLE: Token = Token(|p| &p.state_idle);

    /// Tint alpha for a failed row's background.
    pub const TINT_ROW_ERR: f32 = 0.06;
    /// Tint alpha for a chip's background.
    pub const TINT_CHIP: f32 = 0.12;
    /// Tint alpha for a landing wash.
    pub const TINT_WASH: f32 = 0.10;

    /// `c` at alpha `a` (0..=1), for washes and chip backgrounds (see the `TINT_*` alphas).
    pub fn tint(c: impl Into<Color32>, a: f32) -> Color32 {
        with_opacity(c, a)
    }
}

// ---------------------------------------------------------------------------------------------
// Elevation

design_api! {
    /// Sticky headers and the state pill on hover.
    pub const ELEV_RAISED: Token<Shadow> = Token(|p| &p.elev_raised);
}
/// Menus and popovers (wired to `visuals.popup_shadow`).
#[allow(
    dead_code,
    reason = "design-system API; the style reads the palette's own field"
)]
pub const ELEV_POPOVER: Token<Shadow> = Token(|p| &p.elev_popover);
/// Toasts, modals and the expanded HUD card (wired to `visuals.window_shadow`).
pub const ELEV_OVERLAY: Token<Shadow> = Token(|p| &p.elev_overlay);

// ---------------------------------------------------------------------------------------------
// Runtime theme: mode, overrides and the current palette

/// Which palette the app uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Follow the OS light/dark setting (dark when the OS does not say).
    #[default]
    System,
    /// Always dark.
    Dark,
    /// Always light.
    Light,
}

impl Mode {
    /// egui's preference for this mode.
    fn preference(self) -> egui::ThemePreference {
        match self {
            Mode::System => egui::ThemePreference::System,
            Mode::Dark => egui::ThemePreference::Dark,
            Mode::Light => egui::ThemePreference::Light,
        }
    }
}

/// The user's colour choices, applied on top of both built-in palettes. Each is optional; text
/// colours derived from them are adjusted until they reach AA on every surface.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Overrides {
    /// Accent (live/now/primary, and the working state unless that is set too).
    pub accent: Option<Color32>,
    /// Background tint. A dark tint becomes the dark palette's background (the other surfaces
    /// keep their steps from it), a light tint the light palette's; in the other palette, and
    /// for a mid-tone tint, only its hue tints the surfaces.
    pub background_tint: Option<Color32>,
    /// Run state: working.
    pub working: Option<Color32>,
    /// Run state: needs the user.
    pub needs_you: Option<Color32>,
    /// Run state: failed.
    pub failed: Option<Color32>,
    /// Run state: done.
    pub done: Option<Color32>,
}

impl Overrides {
    /// Whether nothing is overridden.
    fn is_empty(&self) -> bool {
        *self == Overrides::default()
    }
}

/// The appearance this thread paints with, and the palettes built from it.
struct Appearance {
    mode: Mode,
    overrides: Overrides,
    /// [`DARK`] and [`LIGHT`] with the overrides applied (the statics when there are none).
    dark: &'static Palette,
    light: &'static Palette,
    /// The theme last resolved from egui (for [`Mode::System`]).
    theme: egui::Theme,
    /// Bumped whenever the palettes change, so each context restyles once.
    generation: u64,
}

thread_local! {
    /// The palette the tokens read. Thread-local so it is lock-free and each test thread can pin
    /// its own; the UI is painted on one thread (eframe's), which [`sync`] keeps current.
    static CURRENT: Cell<&'static Palette> = const { Cell::new(&DARK) };
    /// See [`epoch`].
    static EPOCH: Cell<u64> = const { Cell::new(0) };
    /// The appearance [`set_appearance`] chose for this thread.
    static APPEARANCE: RefCell<Appearance> = const {
        RefCell::new(Appearance {
            mode: Mode::System,
            overrides: Overrides {
                accent: None,
                background_tint: None,
                working: None,
                needs_you: None,
                failed: None,
                done: None,
            },
            dark: &DARK,
            light: &LIGHT,
            theme: egui::Theme::Dark,
            generation: 0,
        })
    };
}

/// The palette the UI is painted with right now.
pub fn palette() -> &'static Palette {
    CURRENT.with(Cell::get)
}

/// Changes whenever laid-out text goes stale: the palette changed (its colours are baked into
/// galleys), or egui switched between its dark and light styles (which rebuilds the font atlas
/// galleys point into). Caches of laid-out text keep it in their keys.
pub fn epoch() -> u64 {
    EPOCH.with(Cell::get)
}

/// Marks every cached text layout stale (see [`epoch`]).
fn bump_epoch() {
    EPOCH.with(|e| e.set(e.get().wrapping_add(1)));
}

/// Paints this thread with `p` until the next [`sync`] or [`set_appearance`] (tests pin a
/// palette with it).
pub fn set_palette(p: &'static Palette) {
    if !std::ptr::eq(palette(), p) {
        CURRENT.with(|c| c.set(p));
        bump_epoch();
    }
}

/// Sets the theme mode and the user's colour overrides (from config). The current palette
/// switches at once; egui's visuals follow at the next [`sync`], so the caller asks for a frame.
/// Call it on the UI thread. Palettes are rebuilt (and leaked, a few hundred bytes) only when
/// the overrides change.
pub fn set_appearance(mode: Mode, overrides: &Overrides) {
    let current = APPEARANCE.with_borrow_mut(|a| {
        if a.mode == mode && a.overrides == *overrides {
            return None;
        }
        if a.overrides != *overrides {
            (a.dark, a.light) = if overrides.is_empty() {
                (&DARK, &LIGHT)
            } else {
                (
                    leak(DARK.with_overrides(overrides)),
                    leak(LIGHT.with_overrides(overrides)),
                )
            };
            a.overrides = *overrides;
        }
        a.mode = mode;
        a.generation += 1;
        Some(a.palette_for(match mode {
            Mode::System => a.theme,
            Mode::Dark => egui::Theme::Dark,
            Mode::Light => egui::Theme::Light,
        }))
    });
    if let Some(p) = current {
        set_palette(p);
    }
}

/// A palette that lives for the rest of the process (built from overrides, which change rarely).
fn leak(p: Palette) -> &'static Palette {
    Box::leak(Box::new(p))
}

impl Appearance {
    /// The palette for `theme`.
    fn palette_for(&self, theme: egui::Theme) -> &'static Palette {
        match theme {
            egui::Theme::Dark => self.dark,
            egui::Theme::Light => self.light,
        }
    }
}

/// Where a context keeps the appearance generation its styles were built for.
const STYLED_ID: &str = "glassbox-theme-generation";
/// Where a context keeps the theme its last pass began with.
const FONTS_THEME_ID: &str = "glassbox-theme-fonts";

/// Keeps `ctx` and the palette in step with the appearance and the OS theme. Call it once at
/// the start of every frame: it only compares unless something changed (egui reports an OS
/// light/dark change with a repaint, so this needs no polling).
pub fn sync(ctx: &egui::Context) {
    // The theme this pass began with: egui rebuilt its font atlas if it changed.
    let begun = ctx.theme();
    let fonts = egui::Id::unique(FONTS_THEME_ID);
    if ctx.data_mut(|d| d.get_temp::<egui::Theme>(fonts)) != Some(begun) {
        ctx.data_mut(|d| d.insert_temp(fonts, begun));
        bump_epoch();
    }
    let (pref, generation) = APPEARANCE.with_borrow(|a| (a.mode.preference(), a.generation));
    if ctx.options(|o| o.theme_preference) != pref {
        ctx.set_theme(pref);
    }
    let styled = egui::Id::unique(STYLED_ID);
    if ctx.data_mut(|d| d.get_temp::<u64>(styled)) != Some(generation) {
        let (dark, light) = APPEARANCE.with_borrow(|a| (a.dark, a.light));
        ctx.style_mut_of(egui::Theme::Dark, |s| style(s, dark));
        ctx.style_mut_of(egui::Theme::Light, |s| style(s, light));
        ctx.data_mut(|d| d.insert_temp(styled, generation));
    }
    let theme = ctx.theme();
    let p = APPEARANCE.with_borrow_mut(|a| {
        a.theme = theme;
        a.palette_for(theme)
    });
    set_palette(p);
}

/// The relative luminance at or below which a tint counts as dark, and at or above which it
/// counts as light (between them only its hue is used).
const TINT_DARK_MAX: f32 = 0.03;
const TINT_LIGHT_MIN: f32 = 0.6;
/// Text needs this much contrast on every surface (WCAG AA, with room for 8-bit rounding).
const AA: f32 = 4.6;
/// Code comments are muted on purpose, but keep this much contrast on the code surfaces.
const COMMENT_MIN: f32 = 2.8;

impl Palette {
    /// The surfaces text is drawn on.
    fn text_surfaces(&self) -> [Color32; 5] {
        [
            self.bg,
            self.panel,
            self.surface_2,
            self.surface_3,
            self.well,
        ]
    }

    /// This palette with `o` applied. Every text colour (including the overrides) still reaches
    /// AA on every surface, and on its own chip fill over every surface (FAINT never sits on a
    /// chip): one that would not is moved toward the text colour until it does.
    pub fn with_overrides(&self, o: &Overrides) -> Palette {
        let mut p = *self;
        if let Some(tint) = o.background_tint {
            p.tint_surfaces(tint);
        }
        if let Some(accent) = o.accent {
            p.accent = accent.to_opaque();
        }
        p = p.with_states();
        for (slot, c) in [
            (&mut p.state_working, o.working),
            (&mut p.state_needs, o.needs_you),
            (&mut p.state_error, o.failed),
            (&mut p.state_done, o.done),
        ] {
            if let Some(c) = c {
                *slot = c.to_opaque();
            }
        }
        let surfaces = p.text_surfaces();
        let toward = p.text;
        p.faint = readable(p.faint, toward, &surfaces, false, AA);
        for c in [
            &mut p.dim,
            &mut p.accent,
            &mut p.ok,
            &mut p.err,
            &mut p.warn,
            &mut p.info,
            &mut p.agent,
            &mut p.scene,
            &mut p.file,
            &mut p.state_working,
            &mut p.state_needs,
            &mut p.state_done,
            &mut p.state_error,
            &mut p.state_quiet,
        ] {
            *c = readable(*c, toward, &surfaces, true, AA);
        }
        p.state_quiet = p.state_needs;
        let code = [p.panel, p.surface_2];
        let s = &mut p.syntax;
        for c in [
            &mut s.plain,
            &mut s.keyword,
            &mut s.ty,
            &mut s.string,
            &mut s.number,
            &mut s.punct,
            &mut s.function,
            &mut s.tag,
            &mut s.attribute,
            &mut s.macro_,
        ] {
            *c = readable(*c, toward, &code, false, AA);
        }
        s.comment = readable(s.comment, toward, &code, false, COMMENT_MIN);
        p
    }

    /// Moves the neutral surfaces to `tint` (see [`Overrides::background_tint`]).
    fn tint_surfaces(&mut self, tint: Color32) {
        let tint = tint.to_opaque();
        let lum = relative_luminance(tint);
        let as_bg = if self.dark {
            lum <= TINT_DARK_MAX
        } else {
            lum >= TINT_LIGHT_MIN
        };
        let hue = |c: Color32| {
            let mean = (i16::from(c.r()) + i16::from(c.g()) + i16::from(c.b())) / 3;
            [c.r(), c.g(), c.b()].map(|v| i16::from(v) - mean)
        };
        let shift: [i16; 3] = if as_bg {
            [
                i16::from(tint.r()) - i16::from(self.bg.r()),
                i16::from(tint.g()) - i16::from(self.bg.g()),
                i16::from(tint.b()) - i16::from(self.bg.b()),
            ]
        } else {
            // Only the hue: the tint's offset from grey replaces the palette's own, gently.
            let (t, b) = (hue(tint), hue(self.bg));
            [0, 1, 2].map(|i| ((t[i] - b[i]) / 2).clamp(-12, 12))
        };
        let apply = |c: Color32| {
            let ch = |v: u8, d: i16| {
                // In range by the clamp.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let out = (i16::from(v) + d).clamp(0, 255) as u8;
                out
            };
            Color32::from_rgb(
                ch(c.r(), shift[0]),
                ch(c.g(), shift[1]),
                ch(c.b(), shift[2]),
            )
        };
        for c in [
            &mut self.bg,
            &mut self.panel,
            &mut self.surface_2,
            &mut self.surface_3,
            &mut self.well,
            &mut self.extreme_bg,
            &mut self.border,
            &mut self.border_strong,
            &mut self.scene_bg,
        ] {
            *c = apply(*c);
        }
    }
}

/// `c`, moved toward `toward` (the palette's text colour) just far enough to reach `min`
/// contrast on every surface in `surfaces` and, with `chips`, on its own chip fill over each.
fn readable(c: Color32, toward: Color32, surfaces: &[Color32], chips: bool, min: f32) -> Color32 {
    let ok = |c: Color32| {
        surfaces.iter().all(|s| {
            contrast_ratio(c, *s) >= min && (!chips || contrast_ratio(c, chip_fill(c, *s)) >= min)
        })
    };
    if ok(c) {
        return c;
    }
    (1..=20)
        .map(|i: u8| lerp_color(c, toward, 0.05 * f32::from(i)))
        .find(|c| ok(*c))
        .unwrap_or(toward)
}

/// What a chip of text colour `c` looks like over `surface`: its [`TINT_CHIP`] tint blended
/// onto the surface (the chip's text is drawn on this).
fn chip_fill(c: Color32, surface: Color32) -> Color32 {
    lerp_color(surface, c, TINT_CHIP)
}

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
            CLIPBOARD_TEXT, STACK, PALETTE, KEYBOARD, DOTS_SIX_VERTICAL, CARET_LEFT, SIDEBAR_SIMPLE, ROWS,
            SQUARES_FOUR, PLUS, ARROW_SQUARE_IN, BINOCULARS, BOOK_OPEN, IMAGE
        };
    }
}

pub use icons::regular as icon;

// ---------------------------------------------------------------------------------------------
// Fonts

/// Inter 4.1 (variable, `wght` 100-900), SIL Open Font License 1.1: `assets/fonts/Inter-OFL.txt`.
static INTER: &[u8] = include_bytes!("../assets/fonts/InterVariable.ttf");
/// JetBrains Mono 2.304 (variable, `wght` 100-800), SIL Open Font License 1.1:
/// `assets/fonts/JetBrainsMono-OFL.txt`.
static JETBRAINS_MONO: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Variable.ttf");

/// The bundled fonts with their Private Use Area mappings removed (see [`strip_private_use`]),
/// made once per process and shared by every face.
static INTER_BLOB: LazyLock<egui::epaint::text::Blob> =
    LazyLock::new(|| Arc::new(strip_private_use(INTER)));
static JETBRAINS_MONO_BLOB: LazyLock<egui::epaint::text::Blob> =
    LazyLock::new(|| Arc::new(strip_private_use(JETBRAINS_MONO)));

/// A face of a bundled variable font at `weight`. Every face shares the same bytes.
fn bundled_face(blob: &egui::epaint::text::Blob, weight: f32) -> FontData {
    let mut data = FontData::from_blob(Arc::clone(blob), 0);
    data.tweak.coords = VariationCoords::new([(b"wght", weight)]);
    data
}

/// Private Use Area ranges: the BMP area and supplementary planes 15-16.
const PRIVATE_USE: [(u32, u32); 2] = [(0xE000, 0xF8FF), (0xF_0000, 0x10_FFFF)];

/// A copy of `font` whose format-12 character maps no longer map Private Use Area code points.
///
/// The Phosphor icons live in the Private Use Area, and the text fonts sit ahead of them in every
/// family (they cannot go behind: the icon subset maps a-z to blank glyphs). Inter has glyphs of
/// its own at some of the icons' code points, which would otherwise replace those icons. Text
/// never uses these code points. Format 12 is the subtable font readers prefer when present; the
/// bundled fonts have one (checked by a test). Anything unexpected leaves the font unchanged.
fn strip_private_use(font: &[u8]) -> Vec<u8> {
    let mut out = font.to_vec();
    if strip_private_use_in_place(&mut out).is_none() {
        log::warn!("could not read a bundled font's character map; leaving it unchanged");
        return font.to_vec();
    }
    out
}

fn strip_private_use_in_place(font: &mut [u8]) -> Option<()> {
    fn u16_at(b: &[u8], at: usize) -> Option<u16> {
        Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
    }
    fn u32_at(b: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
    }
    let tables = usize::from(u16_at(font, 4)?);
    let cmap = (0..tables)
        .map(|i| 12 + 16 * i)
        .find(|rec| font.get(*rec..rec + 4) == Some(b"cmap".as_slice()))
        .and_then(|rec| u32_at(font, rec + 8))? as usize;
    let records = usize::from(u16_at(font, cmap + 2)?);
    for r in 0..records {
        let sub = cmap + u32_at(font, cmap + 4 + 8 * r + 4)? as usize;
        if u16_at(font, sub)? != 12 {
            continue;
        }
        let count = u32_at(font, sub + 12)? as usize;
        let mut groups = Vec::with_capacity(count);
        for g in 0..count {
            let at = sub + 16 + 12 * g;
            let (start, end, glyph) = (
                u32_at(font, at)?,
                u32_at(font, at + 4)?,
                u32_at(font, at + 8)?,
            );
            // Keep the parts of each group outside the Private Use ranges.
            let mut pieces = vec![(start, end, glyph)];
            for (lo, hi) in PRIVATE_USE {
                pieces = pieces
                    .into_iter()
                    .flat_map(|(s, e, g)| {
                        let mut kept = Vec::new();
                        if e < lo || s > hi {
                            kept.push((s, e, g));
                        } else {
                            if s < lo {
                                kept.push((s, lo - 1, g));
                            }
                            if e > hi {
                                kept.push((hi + 1, e, g + (hi + 1 - s)));
                            }
                        }
                        kept
                    })
                    .collect();
            }
            groups.extend(pieces);
        }
        // Rewritten in place, so it must not grow (a group split around a range would).
        if groups.len() > count {
            return None;
        }
        for (i, (start, end, glyph)) in groups.iter().enumerate() {
            let at = sub + 16 + 12 * i;
            font.get_mut(at..at + 12)?.copy_from_slice(
                &[start.to_be_bytes(), end.to_be_bytes(), glyph.to_be_bytes()].concat(),
            );
        }
        let n = u32::try_from(groups.len()).ok()?;
        font.get_mut(sub + 12..sub + 16)?
            .copy_from_slice(&n.to_be_bytes());
        font.get_mut(sub + 4..sub + 8)?
            .copy_from_slice(&(16 + 12 * n).to_be_bytes());
    }
    Some(())
}

/// Code points of the embedded icons (Phosphor uses the Private Use Area; its blank ASCII
/// ligature glyphs are left out).
#[cfg(test)]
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

/// The font set: bundled Inter in three weights (Proportional 400, `medium` 500, `semibold` 600)
/// and JetBrains Mono (400), each followed by the Phosphor icons, egui's bundled fonts and Hack
/// so icons, emoji and symbols still render. Other scripts (CJK, Arabic, ...) come from the system
/// font provider. Bundled rather than system fonts, so text looks the same on every machine.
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

    let mut weights = [prop.clone(), prop.clone(), prop];
    for ((chain, weight), name) in weights.iter_mut().zip([400.0, 500.0, 600.0]).zip([
        "ui-regular",
        "ui-medium",
        "ui-semibold",
    ]) {
        defs.font_data
            .insert(name.to_owned(), Arc::new(bundled_face(&INTER_BLOB, weight)));
        chain.insert(0, name.to_owned());
    }
    defs.font_data.insert(
        "ui-mono".to_owned(),
        Arc::new(bundled_face(&JETBRAINS_MONO_BLOB, 400.0)),
    );
    mono.insert(0, "ui-mono".to_owned());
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

/// Applies the GlassBox look to the egui context: the fonts, both themes' styles, the theme
/// preference of this thread's [`Mode`] and the matching palette (see [`sync`]).
pub fn apply(ctx: &egui::Context) {
    apply_fonts(ctx, &[]);
    ctx.data_mut(|d| d.remove_temp::<u64>(egui::Id::unique(STYLED_ID)));
    sync(ctx);
}

/// Sets the app's fonts and, for a look, `faces` (each a font family of its own). egui takes them
/// up at the start of its next pass.
pub fn apply_fonts(ctx: &egui::Context, faces: &[glassbox_looks::kit::Face]) {
    let mut defs = font_definitions();
    glassbox_looks::kit::text::add_fonts(&mut defs, faces);
    ctx.set_fonts(defs);
    // New fonts: text laid out before is stale.
    bump_epoch();
}

/// Styles `style` (one of egui's two themes) with palette `p`.
fn style(style: &mut egui::Style, p: &Palette) {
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
    v.dark_mode = p.dark;
    v.override_text_color = Some(p.text);
    v.panel_fill = p.bg;
    v.window_fill = p.panel;
    v.window_stroke = Stroke::new(1.0, p.border_strong);
    v.window_corner_radius = CornerRadius::same(ROUNDING);
    v.window_shadow = p.elev_overlay;
    v.popup_shadow = p.elev_popover;
    v.menu_corner_radius = CornerRadius::same(8);
    v.extreme_bg_color = p.extreme_bg;
    v.faint_bg_color = p.surface_2;
    v.selection.bg_fill = p.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.hyperlink_color = p.accent;
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.err;
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.panel;
    w.noninteractive.weak_bg_fill = p.panel;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.inactive.bg_fill = p.surface_2;
    w.inactive.weak_bg_fill = p.surface_2;
    // Light controls sit on near-white surfaces: they need their outline to show.
    let control_edge = if p.dark { p.border } else { p.border_strong };
    w.inactive.bg_stroke = Stroke::new(1.0, control_edge);
    w.inactive.fg_stroke = Stroke::new(1.0, p.text);
    w.hovered.bg_fill = p.surface_3;
    w.hovered.weak_bg_fill = p.surface_3;
    w.hovered.bg_stroke = Stroke::new(1.0, p.border_strong);
    w.hovered.fg_stroke = Stroke::new(1.0, p.text_strong);
    // A pressed control: the accent over the surface, strong enough to carry the text colour.
    let pressed = p.accent.gamma_multiply(if p.dark { 0.55 } else { 0.25 });
    w.active.bg_fill = pressed;
    w.active.weak_bg_fill = pressed;
    w.active.bg_stroke = Stroke::new(1.0, p.accent);
    w.active.fg_stroke = Stroke::new(1.0, p.text_strong);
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
}

/// Multiplies a colour's alpha by `opacity` (0..=1; out of range is clamped, NaN is 0).
pub fn with_opacity(c: impl Into<Color32>, opacity: f32) -> Color32 {
    let opacity = if opacity.is_finite() {
        opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    c.into().gamma_multiply(opacity)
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
        PanelId::Research => icon::BINOCULARS,
    }
}

/// Identity colour of a panel (icon, unseen-changes dot).
pub fn panel_color(id: PanelId) -> Color32 {
    match id {
        PanelId::Activity => *INFO,
        PanelId::Code => *ACCENT,
        PanelId::Viewport => *SCENE,
        PanelId::Terminal => *OK,
        PanelId::Files => *AGENT,
        PanelId::Timeline => *DIM,
        PanelId::Research => *INFO,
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
                    color: *DIM,
                    background: *SURFACE_3,
                    background_corner_radius: CornerRadius::same(CHIP_ROUNDING),
                    background_margin: egui::Margin::symmetric(4, 1),
                    valign: egui::Align::Center,
                    ..TextFormat::default()
                }
            } else {
                TextFormat {
                    font_id: small(),
                    color: *FAINT,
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
        let mut job = LayoutJob::simple(headline.to_owned(), label(), *DIM, wrap);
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
            *FAINT_DECOR,
        );
        y += EmptyLayout::ICON_H;
    }
    if let Some(head) = lay.head {
        let hx = rect.center().x - head.size().x / 2.0;
        let hh = head.size().y;
        clip.galley(pos2(hx, y), head, *DIM);
        y += hh + EmptyLayout::HEAD_GAP;
    }
    if let Some(g) = lay.hint {
        // Centre-aligned jobs are laid out around x = 0.
        clip.galley(pos2(rect.center().x, y), g, *FAINT);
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
        .layout_no_wrap(text.to_owned(), small(), *TEXT)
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
        let galley = painter.layout_no_wrap(text.to_owned(), medium(FONT_CAPTION), *DIM);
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
        painter.galley(r.center() - galley.size() / 2.0, galley, *DIM);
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
        let plus = painter.layout_no_wrap(format!("+{added}"), num(11.0), *OK);
        let minus = painter.layout_no_wrap(format!("\u{2212}{removed}"), num(11.0), *ERR);
        let h = plus.size().y.max(minus.size().y);
        let mut x = pos.x;
        let plus_w = plus.size().x;
        painter.galley(pos2(x, pos.y - plus.size().y / 2.0), plus, *OK);
        x += plus_w + 4.0;
        let minus_w = minus.size().x;
        painter.galley(pos2(x, pos.y - minus.size().y / 2.0), minus, *ERR);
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
            (Color32::TRANSPARENT, *FAINT_DECOR)
        } else if on {
            (ACCENT.gamma_multiply(0.22), *ACCENT)
        } else if resp.hovered() {
            (*SURFACE_3, *TEXT)
        } else {
            (Color32::TRANSPARENT, *DIM)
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
    palette().token(kind)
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
pub fn lerp_color(a: impl Into<Color32>, b: impl Into<Color32>, t: f32) -> Color32 {
    let (a, b) = (a.into(), b.into());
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

    /// Overrides that stress the AA guarantee: colours too dark for dark mode and too light for
    /// light mode, and tints at both ends and in the middle.
    fn awkward_overrides() -> Vec<Overrides> {
        let dark_ink = Some(Color32::from_rgb(0x40, 0x20, 0x10));
        let pale = Some(Color32::from_rgb(0xff, 0xf0, 0xd0));
        vec![
            Overrides {
                accent: dark_ink,
                working: pale,
                needs_you: Some(Color32::from_rgb(0x80, 0x80, 0x00)),
                failed: Some(Color32::from_rgb(0xff, 0x00, 0x00)),
                done: Some(Color32::from_rgb(0x00, 0xff, 0x00)),
                ..Overrides::default()
            },
            Overrides {
                accent: pale,
                background_tint: Some(Color32::from_rgb(0x0e, 0x11, 0x16)),
                ..Overrides::default()
            },
            Overrides {
                accent: Some(Color32::from_rgb(0xe8, 0x83, 0x3a)),
                background_tint: Some(Color32::from_rgb(0xf6, 0xf0, 0xe6)),
                ..Overrides::default()
            },
            Overrides {
                background_tint: Some(Color32::from_rgb(0x30, 0x60, 0x90)),
                failed: dark_ink,
                ..Overrides::default()
            },
            Overrides {
                background_tint: Some(Color32::from_rgba_unmultiplied(0x20, 0x00, 0x40, 10)),
                ..Overrides::default()
            },
        ]
    }

    /// The built-in palettes and variants of them built from [`awkward_overrides`].
    fn every_palette() -> Vec<(String, Palette)> {
        let mut out = vec![("DARK".to_owned(), DARK), ("LIGHT".to_owned(), LIGHT)];
        for (i, o) in awkward_overrides().iter().enumerate() {
            out.push((format!("DARK+overrides {i}"), DARK.with_overrides(o)));
            out.push((format!("LIGHT+overrides {i}"), LIGHT.with_overrides(o)));
        }
        out
    }

    /// The text colours of a palette, by token name.
    fn text_colors(p: &Palette) -> [(&'static str, Color32); 15] {
        [
            ("TEXT", p.text),
            ("DIM", p.dim),
            ("FAINT", p.faint),
            ("OK", p.ok),
            ("ERR", p.err),
            ("WARN", p.warn),
            ("INFO", p.info),
            ("AGENT", p.agent),
            ("SCENE", p.scene),
            ("FILE", p.file),
            ("ACCENT", p.accent),
            ("STATE_WORKING", p.state_working),
            ("STATE_NEEDS", p.state_needs),
            ("STATE_DONE", p.state_done),
            ("STATE_ERROR", p.state_error),
        ]
    }

    #[test]
    fn contrast_text_tokens() {
        assert!((contrast_ratio(Color32::WHITE, Color32::BLACK) - 21.0).abs() < 0.01);
        for (pal, p) in every_palette() {
            let surfaces = [
                ("BG", p.bg),
                ("PANEL", p.panel),
                ("SURFACE_2", p.surface_2),
                ("SURFACE_3", p.surface_3),
                ("WELL", p.well),
            ];
            for (name, fg) in text_colors(&p) {
                for (surface, bg) in surfaces {
                    let r = contrast_ratio(fg, bg);
                    assert!(r >= 4.5, "{pal}: {name} on {surface}: {r:.2}:1");
                    // Chips: the text colour on its own tint over the surface (FAINT is never
                    // a chip's text).
                    if name != "FAINT" {
                        let r = contrast_ratio(fg, over(fg, TINT_CHIP, bg));
                        assert!(r >= 4.5, "{pal}: {name} chip on {surface}: {r:.2}:1");
                    }
                }
            }
            // Text on the accent and error fills (buttons) uses the background colour.
            for (name, fill) in [("ACCENT", p.accent), ("ERR", p.err)] {
                let r = contrast_ratio(p.bg, fill);
                assert!(r >= 4.5, "{pal}: BG on {name}: {r:.2}:1");
            }
            // FAINT_DECOR is decoration only: it must stay below text contrast so nobody
            // mistakes it for a text colour.
            assert!(contrast_ratio(p.faint_decor, p.panel) < 4.5, "{pal}");
            // Code: every token but comments is AA on the code surfaces; comments are muted on
            // purpose but stay legible.
            for kind in [
                TokenKind::Plain,
                TokenKind::Keyword,
                TokenKind::Type,
                TokenKind::String,
                TokenKind::Number,
                TokenKind::Comment,
                TokenKind::Punct,
                TokenKind::Function,
                TokenKind::Tag,
                TokenKind::Attribute,
                TokenKind::Macro,
            ] {
                let min = if kind == TokenKind::Comment {
                    COMMENT_MIN
                } else {
                    4.5
                };
                for (surface, bg) in [("PANEL", p.panel), ("SURFACE_2", p.surface_2)] {
                    let r = contrast_ratio(p.token(kind), bg);
                    assert!(r >= min, "{pal}: {kind:?} on {surface}: {r:.2}:1");
                }
            }
        }
    }

    /// The HUD card fades to 35% over whatever is behind the window.
    #[test]
    fn hud_contrast_over_the_desktop() {
        // Dark, over a dark desktop: the card still lifts off the backdrop (more than with the
        // previous #15181e card) and text on it stays AA.
        let hud = over(DARK.panel, 0.35, Color32::BLACK);
        let old_hud = over(Color32::from_rgb(0x15, 0x18, 0x1e), 0.35, Color32::BLACK);
        assert!(relative_luminance(hud) > relative_luminance(old_hud));
        let lift = contrast_ratio(hud, Color32::BLACK);
        assert!(lift >= 1.05, "HUD card over black: {lift:.3}:1");
        for (name, fg) in [("TEXT", DARK.text), ("DIM", DARK.dim)] {
            let r = contrast_ratio(fg, hud);
            assert!(r >= 4.5, "{name} on HUD over black: {r:.2}:1");
        }
        // Light, over a light desktop: likewise.
        for (name, fg) in [("TEXT", LIGHT.text), ("DIM", LIGHT.dim)] {
            let r = contrast_ratio(fg, over(LIGHT.panel, 0.35, Color32::WHITE));
            assert!(r >= 4.5, "{name} on light HUD over white: {r:.2}:1");
        }
        // Over the opposite desktop a 35% card cannot carry its text: TEXT needs ~70% card alpha
        // and DIM ~90%, in both palettes. Pin those so a palette change that makes it worse is
        // noticed.
        for (p, desk) in [(&DARK, Color32::WHITE), (&LIGHT, Color32::BLACK)] {
            for (name, fg, alpha) in [("TEXT", p.text, 0.7), ("DIM", p.dim, 0.9)] {
                let r = contrast_ratio(fg, over(p.panel, alpha, desk));
                assert!(r >= 4.5, "{name} on HUD at {alpha} over {desk:?}: {r:.2}:1");
            }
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
        for (name, p) in [("DARK", &DARK), ("LIGHT", &LIGHT)] {
            let d = delta_e(p.err, p.warn);
            assert!(
                d >= 20.0,
                "{name}: ERR vs WARN under deuteranopia: ΔE {d:.1}"
            );
            // The live accent stays apart from both outcome colours.
            for (other, c) in [("ERR", p.err), ("OK", p.ok)] {
                let d = delta_e(p.accent, c);
                assert!(
                    d >= 20.0,
                    "{name}: ACCENT vs {other} under deuteranopia: ΔE {d:.1}"
                );
            }
        }
        // ERR and OK are close for deuteranopes (ΔE about 4 dark, 9 light), which is why every
        // state colour is paired with a StateGlyph shape and diffstat draws removed squares
        // hollow.
    }

    /// The dark palette is the look GlassBox always had.
    #[test]
    fn dark_palette_keeps_the_original_colours() {
        assert_eq!(DARK.bg, Color32::from_rgb(0x0e, 0x10, 0x14));
        assert_eq!(DARK.panel, Color32::from_rgb(0x18, 0x1b, 0x22));
        assert_eq!(DARK.text, Color32::from_rgb(0xe7, 0xea, 0xf0));
        assert_eq!(DARK.accent, Color32::from_rgb(0xff, 0x8f, 0x40));
        assert_eq!(DARK.scene_bg, Color32::from_rgb(0x1d, 0x1f, 0x23));
        for p in [&DARK, &LIGHT] {
            assert_eq!(p.state_working, p.accent);
            assert_eq!(p.state_needs, p.warn);
            assert_eq!(p.state_done, p.ok);
            assert_eq!(p.state_error, p.err);
            assert_eq!(p.state_quiet, p.warn);
            assert_eq!(p.state_idle, p.faint_decor);
        }
        assert!(DARK.dark && !LIGHT.dark);
    }

    /// Tokens read whatever palette is current, and the palette id tells caches it changed.
    #[test]
    fn tokens_follow_the_current_palette() {
        set_palette(&DARK);
        let before = epoch();
        assert_eq!(*TEXT, DARK.text);
        assert_eq!(STATE_WORKING, DARK.accent);
        assert_eq!(ELEV_OVERLAY.color, DARK.elev_overlay.color);
        assert_eq!(token_color(TokenKind::Keyword), DARK.syntax.keyword);
        set_palette(&LIGHT);
        assert_ne!(epoch(), before, "cached text is stale");
        assert_eq!(*TEXT, LIGHT.text);
        assert_eq!(Color32::from(BG), LIGHT.bg);
        assert_eq!(*ELEV_RAISED, LIGHT.elev_raised);
        assert_eq!(token_color(TokenKind::Keyword), LIGHT.syntax.keyword);
        assert_eq!(heat_color(0), ACCENT);
        assert_eq!(tint(OK, 1.0), LIGHT.ok);
        set_palette(&DARK);
    }

    /// One frame of `ctx` with the OS in `os` mode, syncing the theme first as the app does.
    fn frame(ctx: &egui::Context, os: Option<egui::Theme>) {
        let input = egui::RawInput {
            system_theme: os,
            ..egui::RawInput::default()
        };
        let mut out = ctx.run_ui(input, |ui| sync(ui.ctx()));
        out.textures_delta.clear();
    }

    /// Mode System follows the OS each frame (no polling: the theme egui reports); a fixed mode
    /// ignores it. egui's own visuals switch with the palette.
    #[test]
    fn sync_follows_the_mode_and_the_os() {
        let ctx = egui::Context::default();
        apply(&ctx);
        assert_eq!(
            ctx.options(|o| o.theme_preference),
            egui::ThemePreference::System
        );
        // No OS answer: dark, as before.
        frame(&ctx, None);
        assert!(std::ptr::eq(palette(), &DARK));
        frame(&ctx, Some(egui::Theme::Light));
        assert!(std::ptr::eq(palette(), &LIGHT));
        assert_eq!(ctx.theme(), egui::Theme::Light);
        let v = ctx.global_style().visuals.clone();
        assert!(!v.dark_mode);
        assert_eq!(v.panel_fill, LIGHT.bg);
        assert_eq!(v.override_text_color, Some(LIGHT.text));
        frame(&ctx, Some(egui::Theme::Dark));
        assert!(std::ptr::eq(palette(), &DARK));
        assert_eq!(ctx.global_style().visuals.panel_fill, DARK.bg);
        // Nothing changed: the styles are not rebuilt.
        let before = ctx.global_style();
        frame(&ctx, Some(egui::Theme::Dark));
        assert!(Arc::ptr_eq(&before, &ctx.global_style()));

        // A fixed mode switches the palette at once and wins over the OS from the next frame.
        set_appearance(Mode::Light, &Overrides::default());
        assert!(std::ptr::eq(palette(), &LIGHT));
        frame(&ctx, Some(egui::Theme::Dark));
        assert!(std::ptr::eq(palette(), &LIGHT));
        assert_eq!(ctx.theme(), egui::Theme::Light);
        set_appearance(Mode::Dark, &Overrides::default());
        frame(&ctx, Some(egui::Theme::Light));
        assert!(std::ptr::eq(palette(), &DARK));
        set_appearance(Mode::System, &Overrides::default());
        frame(&ctx, Some(egui::Theme::Light));
        assert!(std::ptr::eq(palette(), &LIGHT));
        set_appearance(Mode::System, &Overrides::default());
        set_palette(&DARK);
    }

    /// The user's accent, tint and state colours reach both palettes (and egui's visuals);
    /// colours that would be unreadable are adjusted; setting the same again builds nothing.
    #[test]
    fn overrides_reach_both_palettes() {
        let accent = Color32::from_rgb(0xf0, 0x94, 0x45);
        let tint = Color32::from_rgb(0x0e, 0x11, 0x16);
        let done = Color32::from_rgb(0x45, 0xc7, 0x85);
        let o = Overrides {
            accent: Some(accent),
            background_tint: Some(tint),
            done: Some(done),
            ..Overrides::default()
        };
        let dark = DARK.with_overrides(&o);
        // Readable as given on dark: kept exactly; the tint is the dark background, and the
        // other surfaces keep their steps from it.
        assert_eq!(dark.accent, accent);
        assert_eq!(dark.state_working, accent);
        assert_eq!(dark.state_done, done);
        assert_eq!(dark.bg, tint);
        let step = |p: &Palette| i16::from(p.panel.b()) - i16::from(p.bg.b());
        assert_eq!(step(&dark), step(&DARK));
        // On light the accent is deepened until it reads, the light background stays light
        // and only takes the tint's hue.
        let light = LIGHT.with_overrides(&o);
        assert_ne!(light.accent, accent);
        assert!(contrast_ratio(light.accent, light.bg) >= 4.5);
        assert!(relative_luminance(light.bg) > 0.6);
        assert!(light.bg.b() >= light.bg.r(), "a cool tint stays cool");
        // A state colour of its own wins over the accent.
        let working = Color32::from_rgb(0x6a, 0xb4, 0xff);
        let p = DARK.with_overrides(&Overrides {
            accent: Some(accent),
            working: Some(working),
            ..Overrides::default()
        });
        assert_eq!((p.accent, p.state_working), (accent, working));
        // A light tint is the light palette's background.
        let paper = Color32::from_rgb(0xf6, 0xf0, 0xe6);
        let p = LIGHT.with_overrides(&Overrides {
            background_tint: Some(paper),
            ..Overrides::default()
        });
        assert_eq!(p.bg, paper);

        // Through the API: egui's visuals use them too, and the same overrides build nothing.
        let ctx = egui::Context::default();
        apply(&ctx);
        set_appearance(Mode::Dark, &o);
        let (id, at) = (std::ptr::from_ref(palette()).addr(), epoch());
        assert_eq!(*ACCENT, accent);
        frame(&ctx, None);
        assert_eq!(ctx.global_style().visuals.hyperlink_color, accent);
        set_appearance(Mode::Dark, &o);
        assert_eq!(std::ptr::from_ref(palette()).addr(), id);
        assert_eq!(epoch(), at);
        // Back to the defaults: the built-in palettes again.
        set_appearance(Mode::System, &Overrides::default());
        frame(&ctx, None);
        assert!(std::ptr::eq(palette(), &DARK));
        assert_eq!(ctx.global_style().visuals.hyperlink_color, DARK.accent);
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

    /// Every family keeps the icons and Hack as fallbacks, and the three Inter weights are faces of
    /// one embedded file at different `wght` coordinates.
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
        let faces = ["ui-regular", "ui-medium", "ui-semibold"].map(|n| &defs.font_data[n]);
        assert!(Arc::ptr_eq(&faces[0].font, &faces[1].font));
        assert!(Arc::ptr_eq(&faces[0].font, &faces[2].font));
        let weight = |n: &str| format!("{:?}", defs.font_data[n].tweak.coords);
        assert_ne!(weight("ui-regular"), weight("ui-semibold"));
    }

    /// The bundled fonts parse and are variable in weight over the range the UI uses.
    #[test]
    fn bundled_fonts_are_variable() {
        use skrifa::MetadataProvider as _;
        use skrifa::raw::TableProvider as _;
        for (bytes, max) in [(INTER, 600.0), (JETBRAINS_MONO, 400.0)] {
            let font = skrifa::FontRef::new(bytes).expect("bundled font parses");
            let axis = font
                .axes()
                .get_by_tag(skrifa::Tag::new(b"wght"))
                .expect("wght axis");
            assert!(axis.min_value() <= 400.0 && axis.max_value() >= max);
            assert!(font.charmap().map('a').is_some());
            // The Private Use stripping works on the format-12 map, so it must be the one in use.
            assert!(
                font.cmap()
                    .is_ok_and(|c| c.encoding_records().iter().any(|r| r
                        .subtable(c.offset_data())
                        .is_ok_and(|t| matches!(
                            t,
                            skrifa::raw::tables::cmap::CmapSubtable::Format12(_)
                        ))))
            );
            let stripped = strip_private_use(bytes);
            let font = skrifa::FontRef::new(&stripped).expect("stripped font parses");
            let map = font.charmap();
            assert!(map.map('a').is_some() && map.map('€').is_some() && map.map('…').is_some());
            assert!((0xE000_u32..=0xF8FF).all(|cp| map.map(cp).is_none()));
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
                sparkline(p, r, &[0.0, 3.0, f32::NAN, -1.0, 2.0], *OK, 0.2, Some(*OK));
                sparkline(p, r, &[0.0, 0.0], *OK, 0.2, None);
                sparkline(p, r, &[], *OK, 0.2, None);
                sparkline(p, r, &[1.0, 2.0], *OK, f32::NAN, None);
                sparkline(p, r, &[1.0, 2.0], *OK, -1.0, None);
                sparkline(p, r, &[1.0, 2.0], *OK, f32::INFINITY, None);
            }
            assert_eq!(tint(OK, f32::NAN), Color32::TRANSPARENT);
            assert_eq!(with_opacity(OK, 2.0), OK);
            let job = caption_upper("files", *FAINT);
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
                state_glyph(p, pos2(10.0, 10.0), 0.0, g, *STATE_WORKING);
                state_glyph(p, pos2(10.0, 10.0), 6.0, g, *STATE_WORKING);
            }
            for t in [86_400.0 * 30.0, -3.25, f32::NAN, f32::INFINITY] {
                state_glyph(p, pos2(10.0, 10.0), 6.0, StateGlyph::Spinner { t }, *OK);
            }
            let k = keycap(p, pos2(0.0, 9.0), "Ctrl");
            assert!((k.height() - CHIP_H).abs() < 0.01);
            let c = chip(p, pos2(0.0, 9.0), "Edit", *FILE, tint(FILE, TINT_CHIP));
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

    /// Measures the RAM the bundled fonts cost when rendered (run with `--ignored --nocapture`).
    #[test]
    #[ignore = "measurement, not a check"]
    fn measure_font_ram() {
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
                            *TEXT,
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
        let _bundled = render(font_definitions());
        let with_bundled = mb();
        println!(
            "egui default fonts: +{:.1} MB; bundled Inter + JetBrains Mono: +{:.1} MB \
             (total {:.1} -> {:.1} MB)",
            with_default - before,
            with_bundled - with_default,
            before,
            with_bundled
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
