//! The settings window: display and motion, HUD, graphics, usage, shortcuts, what GlassBox can
//! see, and diagnostics. It edits [`Settings`] in place and reports what the app must act on.

use std::path::Path;

use egui::{Color32, CornerRadius, Stroke};

use crate::hotkeys::{HotkeyAction, Hotkeys};
use crate::settings::{GraphicsSetting, ReduceMotionSetting, Settings};
use crate::theme;

/// A part of the settings window that can be opened directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsSection {
    /// Display, motion, HUD and graphics.
    General,
    /// Keyboard shortcuts.
    Hotkeys,
    /// Token and cost usage.
    Usage,
    /// Endpoint, adapter and file locations.
    Diagnostics,
    /// What GlassBox can and cannot see.
    About,
}

/// Whether the settings window is open, and which section to scroll to.
#[derive(Debug, Default)]
pub struct SettingsUiState {
    /// The window is open.
    pub open: bool,
    /// Section to scroll into view (cleared once it was).
    pub section: Option<SettingsSection>,
    /// Frames since the window opened (a new window's first frame only measures its content).
    frames: u32,
}

impl SettingsUiState {
    /// Opens the window scrolled to `section`.
    pub fn open_at(&mut self, section: SettingsSection) {
        if !self.open {
            self.frames = 0;
        }
        self.open = true;
        self.section = Some(section);
    }

    /// Opens or closes the window.
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.frames = 0;
    }
}

/// Read-only inputs for the settings window.
pub struct SettingsCx<'a> {
    /// The code panel follows the newest file.
    pub follow: bool,
    /// Global hotkey registrations.
    pub hotkeys: &'a Hotkeys,
    /// IPC endpoint.
    pub endpoint: &'a str,
    /// Graphics adapter name.
    pub gpu_name: &'a str,
    /// Frames drawn in the last second.
    pub fps: usize,
    /// Where settings are saved.
    pub settings_path: &'a Path,
    /// Recent notices, listed under Diagnostics.
    pub notices: &'a crate::toasts::Toasts,
}

/// What the app must do after the window changed something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsAction {
    /// Settings were edited: sanitize, apply and save them.
    Changed,
    /// The code panel's follow toggle changed.
    Follow(bool),
    /// Start or stop the usage receiver.
    UsageReceiver(bool),
}

/// Section heading; scrolls itself into view when it is the requested section.
fn heading(ui: &mut egui::Ui, glyph: &str, title: &str, scroll: bool) {
    ui.add_space(10.0);
    let r = ui.label(
        egui::RichText::new(format!("{glyph}  {title}"))
            .size(theme::FONT_TITLE)
            .color(theme::TEXT),
    );
    if scroll {
        r.scroll_to_me(Some(egui::Align::TOP));
    }
    ui.add_space(2.0);
}

/// A framed group of controls.
fn group(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(Color32::from_rgb(0x10, 0x13, 0x18))
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .size(theme::FONT_CAPTION)
            .color(theme::FAINT),
    );
}

/// Shows the settings window when `state.open`. Edits `settings` in place and returns what the
/// app must act on.
pub fn settings_window(
    ctx: &egui::Context,
    state: &mut SettingsUiState,
    settings: &mut Settings,
    cx: &SettingsCx,
) -> Vec<SettingsAction> {
    let mut out = Vec::new();
    if !state.open {
        return out;
    }
    let mut open = true;
    let mut changed = false;
    // A new window's first frame is a sizing pass; scroll on the next one.
    let target = state.section.filter(|_| state.frames > 0);
    let at = |s: SettingsSection| target == Some(s);
    let screen = ctx.content_rect();
    let width = (screen.width() - 32.0).clamp(240.0, 520.0);
    egui::Window::new(format!("{}  Settings", theme::icon::GEAR_SIX))
        .id(egui::Id::unique("glassbox_settings"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .min_width(width)
        .max_width(width)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(screen.center())
        .show(ctx, |ui| {
            // Height follows the window: the content scrolls when it does not fit.
            let body_h = (screen.height() - 110.0).max(60.0);
            egui::ScrollArea::vertical()
                .id_salt("about_scroll")
                .max_height(body_h)
                .min_scrolled_height(body_h.min(620.0))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "GlassBox {}: a live window into what Claude is doing.",
                            env!("CARGO_PKG_VERSION")
                        ))
                        .color(theme::DIM),
                    );

                    heading(ui, theme::icon::EYE, "Display", at(SettingsSection::General));
                    group(ui, |ui| {
                        let mut follow = cx.follow;
                        if ui
                            .checkbox(&mut follow, "Code panel follows the newest file")
                            .changed()
                        {
                            settings.follow_newest_file = follow;
                            out.push(SettingsAction::Follow(follow));
                            changed = true;
                        }
                        changed |= ui
                            .checkbox(
                                &mut settings.read_files_from_disk,
                                "Read edited files from disk to show them in full (up to 2 MiB)",
                            )
                            .changed();
                        egui::ComboBox::from_label("Reduce motion")
                            .selected_text(settings.reduce_motion.label())
                            .show_ui(ui, |ui| {
                                for m in ReduceMotionSetting::ALL {
                                    changed |= ui
                                        .selectable_value(&mut settings.reduce_motion, m, m.label())
                                        .changed();
                                }
                            });
                        if !cfg!(windows) {
                            hint(
                                ui,
                                "Follow system reads the animation setting on Windows only; here it keeps motion on.",
                            );
                        }
                        changed |= ui
                            .add(
                                egui::Slider::new(
                                    &mut settings.ui_scale,
                                    Settings::MIN_UI_SCALE..=Settings::MAX_UI_SCALE,
                                )
                                .step_by(0.05)
                                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                                .text("Zoom (Ctrl+= / Ctrl+- / Ctrl+0)"),
                            )
                            .changed();
                    });

                    heading(ui, theme::icon::PICTURE_IN_PICTURE, "HUD overlay", false);
                    group(ui, |ui| {
                        changed |= ui
                            .checkbox(&mut settings.start_in_hud, "Start in HUD mode")
                            .changed();
                        changed |= ui
                            .add(
                                egui::Slider::new(
                                    &mut settings.hud_opacity,
                                    Settings::MIN_HUD_OPACITY..=1.0,
                                )
                                .text("Opacity"),
                            )
                            .changed();
                    });

                    heading(ui, theme::icon::CUBE, "Graphics", false);
                    group(ui, |ui| {
                        egui::ComboBox::from_label("Graphics API (applies at next start)")
                            .selected_text(settings.graphics.label())
                            .show_ui(ui, |ui| {
                                for g in [
                                    GraphicsSetting::Auto,
                                    GraphicsSetting::OpenGl,
                                    GraphicsSetting::Native,
                                ] {
                                    changed |= ui
                                        .selectable_value(&mut settings.graphics, g, g.label())
                                        .changed();
                                }
                            });
                        hint(
                            ui,
                            "Auto uses OpenGL on Windows and Linux (lowest memory) and Metal on macOS.",
                        );
                    });

                    heading(
                        ui,
                        theme::icon::COINS,
                        "Token and cost usage",
                        at(SettingsSection::Usage),
                    );
                    group(ui, |ui| {
                        let mut usage = settings.usage_receiver_enabled;
                        if ui
                            .checkbox(
                                &mut usage,
                                "Usage receiver (OTLP/HTTP JSON on 127.0.0.1:4318)",
                            )
                            .changed()
                        {
                            out.push(SettingsAction::UsageReceiver(usage));
                        }
                        ui.label(
                            egui::RichText::new("Then start Claude Code with:")
                                .size(theme::FONT_SMALL)
                                .color(theme::DIM),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(
                                    "CLAUDE_CODE_ENABLE_TELEMETRY=1\nOTEL_LOGS_EXPORTER=otlp\nOTEL_EXPORTER_OTLP_PROTOCOL=http/json\nOTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318",
                                )
                                .monospace()
                                .size(theme::FONT_SMALL),
                            )
                            .selectable(true),
                        );
                    });

                    heading(
                        ui,
                        theme::icon::LIGHTNING,
                        "Shortcuts",
                        at(SettingsSection::Hotkeys),
                    );
                    group(ui, |ui| shortcuts(ui, cx.hotkeys));

                    heading(
                        ui,
                        theme::icon::INFO,
                        "What GlassBox can and cannot see",
                        at(SettingsSection::About),
                    );
                    group(ui, |ui| {
                        for line in [
                            "Claude Desktop chat prose is not visible; only tool calls are, and they arrive when complete.",
                            "Claude Code shows prompts, tool calls, file edits, shell output and subagents as hooks fire; hooks run asynchronously, so events can lag by a moment.",
                            "After an Edit, the full file is shown only if it is readable from disk (otherwise only the edited snippets).",
                            "The 3D view shows only what Claude sends through the GlassBox scene_apply tool.",
                            "Proxied MCP servers show their JSON-RPC traffic, not what the server does internally.",
                            "Everything stays on this machine: no network calls except the localhost preview and usage receiver.",
                        ] {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new("•").color(theme::FAINT));
                                ui.label(
                                    egui::RichText::new(line)
                                        .size(theme::FONT_SMALL)
                                        .color(theme::DIM),
                                );
                            });
                        }
                    });

                    heading(
                        ui,
                        theme::icon::GAUGE,
                        "Diagnostics",
                        at(SettingsSection::Diagnostics),
                    );
                    group(ui, |ui| {
                        let diag = format!(
                            "IPC endpoint: {}\nGraphics adapter: {}\nFrame rate: {} fps\nSettings file: {}",
                            cx.endpoint,
                            cx.gpu_name,
                            cx.fps,
                            cx.settings_path.display()
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(diag)
                                    .size(theme::FONT_SMALL)
                                    .color(theme::DIM),
                            )
                            .selectable(true),
                        );
                        ui.add_space(6.0);
                        cx.notices.diagnostics_ui(ui, std::time::Instant::now());
                    });
                    ui.add_space(6.0);
                });
        });
    state.frames = state.frames.saturating_add(1);
    if target.is_some() {
        state.section = None;
    }
    if changed {
        out.push(SettingsAction::Changed);
    }
    if !open {
        state.open = false;
    }
    out
}

/// The hotkey table.
fn shortcuts(ui: &mut egui::Ui, hotkeys: &Hotkeys) {
    let key = |ui: &mut egui::Ui, k: &str| {
        ui.label(
            egui::RichText::new(k)
                .monospace()
                .size(theme::FONT_SMALL)
                .color(theme::ACCENT),
        );
    };
    egui::Grid::new("hotkeys_grid")
        .num_columns(2)
        .spacing([16.0, 6.0])
        .show(ui, |ui| {
            for a in HotkeyAction::ALL {
                key(ui, a.binding());
                let state = if hotkeys.is_registered(a) {
                    ""
                } else {
                    "  (unavailable)"
                };
                ui.label(format!("{}{state}", a.description()));
                ui.end_row();
            }
            key(ui, "F11");
            ui.label("Fullscreen (Esc leaves it)");
            ui.end_row();
            key(ui, "Ctrl+= / Ctrl+- / Ctrl+0");
            ui.label("Zoom in, out, reset");
            ui.end_row();
        });
    hint(
        ui,
        "Ctrl+Alt shortcuts work system-wide, even when GlassBox is not focused.",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_at_scrolls_once_the_window_exists() {
        let mut s = SettingsUiState::default();
        s.open_at(SettingsSection::Hotkeys);
        assert!(s.open);
        assert_eq!(s.section, Some(SettingsSection::Hotkeys));
        assert_eq!(s.frames, 0, "a freshly opened window is measured first");
        s.toggle();
        assert!(!s.open);
    }
}
