//! The GlassBox design system: colour tokens, type scale, spacing, icons, egui visuals and the
//! small painted components (cards, pills, icon buttons) every panel is built from.
//!
//! Palette: a cool near-black base with three surface elevations, hairline borders, one warm
//! accent and a distinct hue per panel so the eye can find a panel by colour alone.

use egui::{
    Color32, CornerRadius, FontId, Rect, Response, Sense, Stroke, StrokeKind, Vec2, pos2, vec2,
};
use glassbox_core::highlight::TokenKind;
use glassbox_core::layout::PanelId;

// ---------------------------------------------------------------------------------------------
// Colour tokens

/// Window background (behind the cards).
pub const BG: Color32 = Color32::from_rgb(0x0e, 0x10, 0x14);
/// Card surface.
pub const PANEL: Color32 = Color32::from_rgb(0x15, 0x18, 0x1e);
/// Raised surface (header/status bars, inputs, inactive controls).
pub const SURFACE_2: Color32 = Color32::from_rgb(0x1b, 0x1f, 0x26);
/// Hovered surface.
pub const SURFACE_3: Color32 = Color32::from_rgb(0x24, 0x29, 0x32);
/// Hairline border.
pub const BORDER: Color32 = Color32::from_rgb(0x26, 0x2c, 0x35);
/// Stronger border (focus, hover).
pub const BORDER_STRONG: Color32 = Color32::from_rgb(0x38, 0x40, 0x4c);
/// Primary text.
pub const TEXT: Color32 = Color32::from_rgb(0xe7, 0xea, 0xf0);
/// Secondary text.
pub const DIM: Color32 = Color32::from_rgb(0x98, 0xa1, 0xae);
/// Tertiary text (captions, disabled).
pub const FAINT: Color32 = Color32::from_rgb(0x67, 0x6f, 0x7c);
/// Accent (warm orange).
pub const ACCENT: Color32 = Color32::from_rgb(0xff, 0x8f, 0x40);
/// Success (green).
pub const OK: Color32 = Color32::from_rgb(0x3f, 0xcf, 0x8e);
/// Error (red).
pub const ERR: Color32 = Color32::from_rgb(0xf2, 0x5f, 0x5c);
/// Warning (amber).
pub const WARN: Color32 = Color32::from_rgb(0xf5, 0xb8, 0x3d);
/// Informational (blue).
pub const INFO: Color32 = Color32::from_rgb(0x5c, 0xaa, 0xff);
/// Subagents (violet).
pub const AGENT: Color32 = Color32::from_rgb(0xa7, 0x8b, 0xfa);
/// 3D scene (teal).
pub const SCENE: Color32 = Color32::from_rgb(0x2d, 0xd4, 0xbf);

// ---------------------------------------------------------------------------------------------
// Type scale, spacing and sizes

/// Captions, badges, meta text.
pub const FONT_CAPTION: f32 = 11.0;
/// Small UI text (secondary rows).
pub const FONT_SMALL: f32 = 12.0;
/// Body text.
pub const FONT_BODY: f32 = 13.0;
/// Panel titles and emphasised rows.
pub const FONT_TITLE: f32 = 13.5;
/// Code.
pub const FONT_MONO: f32 = 12.5;
/// Icons next to body text.
pub const FONT_ICON: f32 = 15.0;

/// Card corner radius.
pub const ROUNDING: u8 = 10;
/// Control corner radius.
pub const CONTROL_ROUNDING: u8 = 6;
/// Card title row height.
pub const TITLE_H: f32 = 32.0;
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

pub fn caption() -> FontId {
    FontId::proportional(FONT_CAPTION)
}
pub fn small() -> FontId {
    FontId::proportional(FONT_SMALL)
}
pub fn body() -> FontId {
    FontId::proportional(FONT_BODY)
}
pub fn title() -> FontId {
    FontId::proportional(FONT_TITLE)
}
pub fn mono() -> FontId {
    FontId::monospace(FONT_MONO)
}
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
            USERS_THREE, STOP, BELL, CORNERS_OUT, CORNERS_IN
        };
    }
}

pub use icons::regular as icon;

/// egui's built-in fonts plus the icon subset, with the monospace font (Hack) as a last fallback
/// for proportional text so the few geometric symbols the UI draws never show as boxes.
pub fn font_definitions() -> egui::FontDefinitions {
    let mut defs = egui::FontDefinitions::default();
    icons::regular::add_to_fonts(&mut defs);
    if defs.font_data.contains_key("Hack")
        && let Some(prop) = defs.families.get_mut(&egui::FontFamily::Proportional)
        && !prop.iter().any(|f| f == "Hack")
    {
        prop.push("Hack".to_owned());
    }
    defs
}

/// Applies the GlassBox look to the egui context (dark theme only).
pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(font_definitions());
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        use egui::{FontFamily, TextStyle};
        style.text_styles = [
            (
                TextStyle::Small,
                FontId::new(FONT_CAPTION, FontFamily::Proportional),
            ),
            (
                TextStyle::Body,
                FontId::new(FONT_BODY, FontFamily::Proportional),
            ),
            (
                TextStyle::Button,
                FontId::new(FONT_BODY, FontFamily::Proportional),
            ),
            (
                TextStyle::Heading,
                FontId::new(17.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(FONT_MONO, FontFamily::Monospace),
            ),
        ]
        .into();

        let v = &mut style.visuals;
        v.dark_mode = true;
        v.override_text_color = Some(TEXT);
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, BORDER_STRONG);
        v.window_corner_radius = CornerRadius::same(ROUNDING);
        v.window_shadow = egui::Shadow {
            offset: [0, 8],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(140),
        };
        v.popup_shadow = egui::Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(120),
        };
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

/// Multiplies a colour's alpha by `opacity` (0..=1).
pub fn with_opacity(c: Color32, opacity: f32) -> Color32 {
    c.gamma_multiply(opacity.clamp(0.0, 1.0))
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

/// Identity colour of a panel (icon, active tab underline).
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

/// Paints a card (soft shadow, surface, hairline border).
pub fn card(painter: &egui::Painter, rect: Rect, opacity: f32) {
    let radius = CornerRadius::same(ROUNDING);
    if opacity >= 0.99 {
        let shadow = egui::Shadow {
            offset: [0, 2],
            blur: 10,
            spread: 0,
            color: Color32::from_black_alpha(70),
        };
        painter.add(shadow.as_shape(rect, radius));
    }
    painter.rect_filled(rect, radius, with_opacity(PANEL, opacity));
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, with_opacity(BORDER, opacity.max(0.6))),
        StrokeKind::Inside,
    );
}

/// A hairline under `r` (inset from the card edges).
pub fn hairline_below(painter: &egui::Painter, r: Rect, opacity: f32) {
    painter.line_segment(
        [
            pos2(r.min.x + 1.0, r.max.y - 0.5),
            pos2(r.max.x - 1.0, r.max.y - 0.5),
        ],
        Stroke::new(1.0, with_opacity(BORDER, opacity.max(0.6))),
    );
}

/// Centred empty-state message: an icon above one or two lines of text, in the middle of `rect`.
pub fn empty_state(painter: &egui::Painter, rect: Rect, glyph: &str, headline: &str, hint: &str) {
    if rect.width() < 40.0 || rect.height() < 30.0 {
        return;
    }
    let clip = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let wrap = (rect.width() - 2.0 * PAD).max(40.0);
    let big = rect.height() >= 110.0;
    let head = clip.layout(headline.to_owned(), body(), DIM, wrap);
    let hint_g = (!hint.is_empty() && rect.height() >= 70.0)
        .then(|| clip.layout(hint.to_owned(), small(), FAINT, wrap));
    let icon_h = if big { 34.0 } else { 0.0 };
    let total = icon_h + head.size().y + hint_g.as_ref().map_or(0.0, |g| g.size().y + 4.0);
    let mut y = rect.center().y - total / 2.0;
    if big {
        clip.text(
            pos2(rect.center().x, y + 12.0),
            egui::Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(24.0),
            FAINT,
        );
        y += icon_h;
    }
    let hx = rect.center().x - head.size().x / 2.0;
    let hh = head.size().y;
    clip.galley(pos2(hx, y), head, DIM);
    y += hh + 4.0;
    if let Some(g) = hint_g {
        let gx = rect.center().x - g.size().x / 2.0;
        clip.galley(pos2(gx, y), g, FAINT);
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
            (Color32::TRANSPARENT, FAINT.gamma_multiply(0.7))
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
        ] {
            glyphs.push_str(g);
        }
        let missing: String = ctx.fonts_mut(|f| {
            glyphs
                .chars()
                .filter(|c| !f.has_glyph(&egui::FontId::proportional(12.0), *c))
                .collect()
        });
        assert!(missing.is_empty(), "missing glyphs: {missing:?}");
    }
}
