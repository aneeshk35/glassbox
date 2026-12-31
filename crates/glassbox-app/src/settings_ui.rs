//! The settings window: display and motion, HUD, graphics, usage, shortcuts, what GlassBox can
//! see, and diagnostics. It edits [`Settings`] in place and reports what the app must act on.

use std::path::Path;
use std::time::{Duration, Instant};

use egui::{CornerRadius, Sense, Stroke, vec2};
use glassbox_core::provider::Provider;

use crate::hotkeys::{Binding, HotkeyAction, Hotkeys, Status};
use crate::motion::{AnimClock, Class};
use crate::otel::DEFAULT_ADDR;
use crate::settings::{
    ChatOrder, ChatsSetting, ChimeSetting, Corner, Density, GraphicsSetting, HexColor,
    QualitySetting, ReduceMotionSetting, Settings, ThemeSetting,
};
use crate::theme;

/// A part of the settings window that can be opened directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsSection {
    /// Display, motion, HUD and graphics.
    General,
    /// Theme, colours, zen mode and zoom.
    Appearance,
    /// Which Claude Code chats are shown.
    Chats,
    /// Which agents GlassBox listens to (`[providers]`).
    Providers,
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
    /// The 3D quality tier in use.
    pub quality: QualitySetting,
    /// Global hotkey registrations.
    pub hotkeys: &'a Hotkeys,
    /// IPC endpoint.
    pub endpoint: &'a str,
    /// Graphics adapter name.
    pub gpu_name: &'a str,
    /// Frames drawn in the last second.
    pub fps: usize,
    /// Where settings are saved (`config.toml`).
    pub settings_path: &'a Path,
    /// Recent notices, listed under Diagnostics.
    pub notices: &'a crate::toasts::Toasts,
    /// The usage receiver's state.
    pub usage: UsageReceiver<'a>,
    /// The usage receiver's per-install secret, for the setup snippet (empty while closed).
    pub usage_key: &'a str,
    /// Events received in the last second.
    pub ev_per_s: usize,
    /// GlassBox's memory use, bytes.
    pub ram: Option<usize>,
}

/// The usage (OpenTelemetry) receiver's state, for the status line under its toggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageReceiver<'a> {
    /// Turned off.
    Off,
    /// Listening; `batches` log batches received so far.
    Listening {
        /// Batches received.
        batches: u64,
        /// Requests turned away for a missing or wrong key (a setup from before the key).
        keyless: u64,
    },
    /// Turned on, but the port could not be opened.
    Failed {
        /// The error opening it, when known.
        error: Option<&'a str>,
    },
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
    /// The HUD corner was picked: dock there again, even after a free drag.
    Redock,
    /// Forget the arranged layout (tiles, panels, windows) and go back to the automatic one.
    ResetLayout,
    /// Show a notification and play the chime as an alert would.
    TestNotification,
    /// Set the 3D quality tier.
    Quality(QualitySetting),
}

/// Where a fold keeps whether it is open.
fn fold_id(title: &str) -> egui::Id {
    egui::Id::unique(("settings_fold", title))
}

/// A part that starts closed: a row that opens it, with what is inside it said beside the title.
/// `open_now` opens it (a link from elsewhere leads into it).
fn fold(
    ui: &mut egui::Ui,
    title: &str,
    inside: &str,
    open_now: bool,
    add: impl FnOnce(&mut egui::Ui),
) {
    let id = fold_id(title);
    let mut open = open_now || ui.data(|d| d.get_temp(id).unwrap_or(false));
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, title));
    if resp.clicked() {
        open = !open;
    }
    ui.data_mut(|d| d.insert_temp(id, open));
    let p = ui.painter();
    if resp.hovered() || resp.has_focus() {
        p.rect_filled(r, CornerRadius::same(8), theme::SURFACE_2);
    }
    let glyph = if open {
        theme::icon::CARET_DOWN
    } else {
        theme::icon::CARET_RIGHT
    };
    let cy = r.center().y;
    let left = egui::Align2::LEFT_CENTER;
    p.text(
        egui::pos2(r.min.x + 6.0, cy),
        left,
        glyph,
        theme::icon_font(),
        *theme::DIM,
    );
    let t = p.text(
        egui::pos2(r.min.x + 26.0, cy),
        left,
        title,
        egui::FontId::proportional(theme::FONT_TITLE),
        *theme::TEXT,
    );
    let hint = p.layout_no_wrap(inside.to_owned(), theme::caption(), *theme::FAINT);
    if t.max.x + 12.0 + hint.size().x < r.max.x {
        p.galley(
            egui::pos2(t.max.x + 12.0, cy - hint.size().y / 2.0),
            hint,
            *theme::FAINT,
        );
    }
    if open {
        add(ui);
    }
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
        .fill(*theme::WELL)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

/// A menu showing `selected`, its name beside it; above it where the two do not fit side by side
/// (the name would break into single letters).
fn menu(ui: &mut egui::Ui, name: &str, selected: &str, choices: impl FnOnce(&mut egui::Ui)) {
    let text_w = |text: &str| {
        egui::WidgetText::from(text)
            .into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::TextStyle::Button,
            )
            .size()
            .x
    };
    let space = ui.spacing();
    let button =
        text_w(selected) + space.icon_width + space.icon_spacing + 2.0 * space.button_padding.x;
    let both = button.max(space.combo_width) + space.item_spacing.x + text_w(name);
    if both <= ui.available_width() {
        egui::ComboBox::from_label(name)
            .selected_text(selected)
            .show_ui(ui, choices);
    } else {
        let label = ui.label(name).id;
        egui::ComboBox::from_id_salt(name)
            .selected_text(selected)
            .show_ui(ui, choices)
            .response
            .labelled_by(label);
    }
}

/// "0 s" / "45 s" / "2 min" / "2 min 30 s", for duration sliders.
fn fmt_secs(v: f64) -> String {
    let s = v.max(0.0).round() as u64;
    match (s / 60, s % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .size(theme::FONT_CAPTION)
            .color(theme::FAINT),
    );
}

/// The OS a platform caveat is written for (a parameter, so every OS's text is tested on any).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Os {
    Windows,
    Mac,
    Linux,
    /// Anything else: no notifications, sounds or Jump (see [`crate::desktop`]).
    Other,
}

impl Os {
    /// The OS this build runs on.
    pub(crate) const CURRENT: Os = if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::Mac
    } else if cfg!(target_os = "linux") {
        Os::Linux
    } else {
        Os::Other
    };
}

/// What the Sound menu really plays on `os`, under it; `None` where it means what it says.
fn sound_hint(os: Os) -> Option<&'static str> {
    match os {
        Os::Windows => None,
        Os::Mac => {
            Some("On macOS, Subtle chime plays the system's \"Tink\" and System sound \"Glass\".")
        }
        Os::Linux => Some(
            "On Linux the sound comes with the system notification (the notification server \
             picks it): Subtle and System sound the same, and nothing plays without a \
             notification.",
        ),
        Os::Other => Some("No sounds on this system."),
    }
}

/// Why "Stay quiet while the system's Do Not Disturb is on" may not hold on `os`; `None` where
/// it does (only Windows' Do Not Disturb is read).
fn os_dnd_hint(os: Os) -> Option<&'static str> {
    match os {
        Os::Windows => None,
        Os::Linux => Some(
            "Read on Windows only for now: GlassBox does not detect the system's Do Not Disturb \
             here. Its alerts use the system notification, so the notification server decides \
             whether they show and sound.",
        ),
        Os::Mac => Some(
            "Read on Windows only for now: here the system's Do Not Disturb is not detected, so \
             alerts still sound.",
        ),
        Os::Other => Some(
            "Read on Windows only for now; GlassBox sends no notifications or sounds on this \
             system anyway.",
        ),
    }
}

/// What a chat's Jump button can do on `os`; `None` where it raises the chat's window.
fn jump_hint(os: Os) -> Option<&'static str> {
    match os {
        Os::Windows | Os::Mac => None,
        Os::Linux => Some(
            "On Linux, Jump opens Codex and VS Code chats through their links; other chats are \
             shown here in GlassBox instead of raising their window.",
        ),
        Os::Other => Some("Jump shows the chat here in GlassBox."),
    }
}

/// The Zen mode key on `os` (egui's Command modifier: Cmd on macOS, Ctrl elsewhere).
pub(crate) fn zen_key(os: Os) -> &'static str {
    match os {
        Os::Mac => "Cmd+Shift+Z",
        _ => "Ctrl+Shift+Z",
    }
}

/// The Zen mode checkbox's label on `os`, naming its key.
pub(crate) fn zen_label(os: Os) -> &'static str {
    match os {
        Os::Mac => "Zen mode: no 3D scene (Cmd+Shift+Z)",
        _ => "Zen mode: no 3D scene (Ctrl+Shift+Z)",
    }
}

/// What the `chats` setting means, under its menu.
pub fn chats_hint(c: ChatsSetting) -> &'static str {
    match c {
        ChatsSetting::TurnedOn => {
            "Type /glassbox on in a Claude Code chat to show it, /glassbox off to stop (in \
             Codex: $glassbox on, $glassbox off). Claude Desktop, wrapped MCP servers, demos \
             and replays always show."
        }
        ChatsSetting::Every => {
            "Every Claude Code chat shows as it works. /glassbox off hides a chat until it says \
             /glassbox on again."
        }
    }
}

/// The switch label of `p`, under Agents or More agents.
pub(crate) fn provider_label(p: Provider) -> &'static str {
    match p {
        Provider::ClaudeCode => "Claude Code",
        Provider::Codex => "Codex",
        Provider::DeepSeekHarness => "DeepSeek Harness (experimental)",
        Provider::Codewhale => "Codewhale (experimental)",
    }
}

/// One line about `p`, under its switch.
pub(crate) fn provider_hint(p: Provider) -> &'static str {
    match p {
        Provider::ClaudeCode => {
            "Terminal, VS Code or Claude Desktop; Anthropic's API or DeepSeek's."
        }
        Provider::Codex => "The Codex CLI and desktop app (glassbox install --codex).",
        Provider::DeepSeekHarness => {
            "Through its Claude Code hook bridge (glassbox install --dsh)."
        }
        Provider::Codewhale => "Formerly DeepSeek-TUI (glassbox install --codewhale).",
    }
}

/// A switch for each agent of `which` (`[providers]` in `config.toml`). Returns whether one
/// changed.
fn providers(ui: &mut egui::Ui, settings: &mut Settings, which: &[Provider]) -> bool {
    let mut changed = false;
    for p in which {
        changed |= ui
            .checkbox(settings.provider_enabled_mut(*p), provider_label(*p))
            .changed();
        hint(ui, provider_hint(*p));
    }
    changed
}

/// The fold with the settings few people need.
const ADVANCED: &str = "Advanced";

/// Shows the settings window when `state.open`. Edits `settings` in place and returns what the
/// app must act on.
pub fn settings_window(
    ctx: &egui::Context,
    state: &mut SettingsUiState,
    settings: &mut Settings,
    cx: &SettingsCx,
    previews: &mut crate::look_view::Previews,
    clock: &mut AnimClock,
) -> Vec<SettingsAction> {
    let mut out = Vec::new();
    if !state.open {
        previews.clear();
        return out;
    }
    let mut open = true;
    let mut changed = false;
    // A link into Advanced opens it first.
    let inside = matches!(
        state.section,
        Some(SettingsSection::Usage | SettingsSection::Hotkeys | SettingsSection::Diagnostics)
    );
    let opening = inside && !ctx.data(|d| d.get_temp(fold_id(ADVANCED)).unwrap_or(false));
    // A new window's first frame is a sizing pass, and so is the one that opens Advanced: scroll
    // on the next one.
    let target = state.section.filter(|_| state.frames > 0 && !opening);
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

                    heading(
                        ui,
                        theme::icon::SPARKLE,
                        "Look",
                        at(SettingsSection::Appearance),
                    );
                    group(ui, |ui| {
                        changed |= crate::look_view::settings_ui(ui, settings, previews);
                        ui.separator();
                        changed |= appearance(ui, settings);
                        menu(ui, "Reduce motion", settings.reduce_motion.label(), |ui| {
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
                    });

                    heading(ui, theme::icon::CHAT_TEXT, "Chats", at(SettingsSection::Chats));
                    group(ui, |ui| {
                        menu(ui, "Show", settings.chats.label(), |ui| {
                            for c in ChatsSetting::ALL {
                                changed |= ui
                                    .selectable_value(&mut settings.chats, c, c.label())
                                    .changed();
                            }
                        });
                        hint(ui, chats_hint(settings.chats));
                        changed |= ui
                            .checkbox(
                                &mut settings.auto_watch_new,
                                "Turn on new chats by themselves (auto-watch)",
                            )
                            .changed();
                        hint(
                            ui,
                            "Also in the tray menu. A chat you turn off stays off; chats of \
                             agents switched off under [providers] never turn on.",
                        );
                    });

                    heading(
                        ui,
                        theme::icon::ROBOT,
                        "Agents",
                        at(SettingsSection::Providers),
                    );
                    group(ui, |ui| {
                        changed |= providers(ui, settings, &[Provider::ClaudeCode, Provider::Codex]);
                    });

                    heading(ui, theme::icon::BELL, "Notifications", false);
                    group(ui, |ui| changed |= notifications(ui, settings, &mut out));

                    heading(ui, theme::icon::PICTURE_IN_PICTURE, "Small overlay (HUD)", false);
                    group(ui, |ui| {
                        changed |= ui
                            .checkbox(&mut settings.start_in_hud, "Start in HUD mode")
                            .changed();
                        menu(ui, "Dock corner", settings.hud_corner.label(), |ui| {
                            for c in Corner::ALL {
                                if ui
                                    .selectable_value(&mut settings.hud_corner, c, c.label())
                                    .changed()
                                {
                                    changed = true;
                                    out.push(SettingsAction::Redock);
                                }
                            }
                        });
                    });

                    heading(ui, theme::icon::EYE, "Privacy", at(SettingsSection::General));
                    group(ui, |ui| {
                        changed |= ui
                            .checkbox(
                                &mut settings.redact_secrets,
                                "Hide secrets (API keys, tokens, private keys, .env values)",
                            )
                            .on_hover_text(
                                "Masks them as they arrive, so they never show on screen. \
                                 Turning this off applies to new activity only.",
                            )
                            .changed();
                    });

                    ui.add_space(14.0);
                    fold(
                        ui,
                        ADVANCED,
                        "Panels, colours, shortcuts, usage tracking, diagnostics",
                        inside,
                        |ui| {
                            heading(ui, theme::icon::CODE, "Panels", false);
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
                            menu(ui, "Feed density", settings.density.label(), |ui| {
                                for d in Density::ALL {
                                    changed |= ui
                                        .selectable_value(&mut settings.density, d, d.label())
                                        .changed();
                                }
                            });
                                changed |= ui
                                    .checkbox(
                                        &mut settings.extra_numbers,
                                        "Extra numbers in the header and the status bar",
                                    )
                                    .on_hover_text(
                                        "In the header: running calls, tool calls, files and subagents. In the status bar: events per second",
                                    )
                                    .changed();
                            menu(ui, "Order", settings.chat_order.label(), |ui| {
                                for o in ChatOrder::ALL {
                                    changed |= ui
                                        .selectable_value(&mut settings.chat_order, o, o.label())
                                        .changed();
                                }
                            });
                            hint(
                                ui,
                                "Pinned chats come first. Right-click a chip to pin, rename or turn it off.",
                            );
                            changed |= ui
                                .checkbox(&mut settings.restore_layout, "Restore last layout")
                                .changed();
                            hint(
                                ui,
                                "On start: the windows where they were, the overview's tiles and \
                                 the panels as you arranged them.",
                            );
                            if ui
                                .button("Reset layout")
                                .on_hover_text("Tiles, panels and windows back to the automatic layout")
                                .clicked()
                            {
                                out.push(SettingsAction::ResetLayout);
                            }
                            });

                            heading(ui, theme::icon::CIRCLE, "Colours", false);
                            group(ui, |ui| changed |= state_colors(ui, settings));

                            heading(ui, theme::icon::CUBE, "3D scene and graphics", false);
                            group(ui, |ui| {
                                changed |= ui
                                    .checkbox(&mut settings.zen, zen_label(Os::CURRENT))
                                    .changed();
                                menu(ui, "3D quality", cx.quality.label(), |ui| {
                                    for q in QualitySetting::ALL {
                                        if ui
                                            .selectable_label(q == cx.quality, q.label())
                                            .clicked()
                                        {
                                            out.push(SettingsAction::Quality(q));
                                        }
                                    }
                                });
                            menu(ui, "Graphics API (next start)", settings.graphics.label(), |ui| {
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
                                "Auto uses OpenGL on Windows (lowest memory), Metal on macOS and Vulkan on Linux \
                                 (OpenGL if Vulkan is missing).",
                            );
                            });

                            heading(ui, theme::icon::PICTURE_IN_PICTURE, "Small overlay", false);
                            group(ui, |ui| {
                            changed |= ui
                                .add(
                                    egui::Slider::new(
                                        &mut settings.hud_opacity,
                                        Settings::MIN_HUD_OPACITY..=1.0,
                                    )
                                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                                    .text("Resting opacity"),
                                )
                                .changed();
                            changed |= ui
                                .checkbox(
                                    &mut settings.hud_expanded_on_hover,
                                    "Expand into a card on hover",
                                )
                                .changed();
                            changed |= ui
                                .checkbox(
                                    &mut settings.hud_click_through,
                                    "Click-through (clicks reach the windows below)",
                                )
                                .changed();
                            hint(ui, &click_through_hint(settings, cx.hotkeys));
                            if cx.hotkeys.wayland() {
                                hint(
                                    ui,
                                    "On Wayland the HUD cannot stay on top or dock in a corner: the \
                                     compositor places windows.",
                                );
                            }
                            });

                            heading(ui, theme::icon::BELL, "Notifications", false);
                            group(ui, |ui| changed |= quiet_times(ui, settings));

                            heading(ui, theme::icon::BINOCULARS, "Research", false);
                            group(ui, |ui| {
                            changed |= ui
                                .checkbox(
                                    &mut settings.research_friendly_errors,
                                    "Plain-English errors (\"Not found\", \"Blocked\")",
                                )
                                .changed();
                            hint(
                                ui,
                                "Status codes, sizes and the exact error show on hover and when you \
                                 click a card.",
                            );
                            changed |= ui
                                .checkbox(&mut settings.research_site_icons, "Show site icons")
                                .changed();
                            hint(
                                ui,
                                if cfg!(windows) {
                                    "Off by default: GlassBox then asks each site the agent opened \
                                     (not search results it only listed) for its icon \
                                     (https://<site>/favicon.ico), so those sites see a request from \
                                     this computer. Icons are kept on disk (200 at most)."
                                } else {
                                    "Windows only for now: elsewhere sites keep their letter badges."
                                },
                            );
                            });

                            heading(ui, theme::icon::ROBOT, "More agents", false);
                            group(ui, |ui| {
                                changed |= providers(
                                    ui,
                                    settings,
                                    &[Provider::DeepSeekHarness, Provider::Codewhale],
                                );
                                hint(
                                    ui,
                                    "An agent switched off: its chats leave the list and its events are dropped as they arrive. Applies at once, like [providers] in config.toml.",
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
                                    format!("Usage receiver (OTLP/HTTP JSON on {DEFAULT_ADDR})"),
                                )
                                .changed()
                            {
                                out.push(SettingsAction::UsageReceiver(usage));
                            }
                            receiver_status(ui, cx.usage);
                            ui.add_space(4.0);
                            telemetry_setup(ui, clock, cx.usage_key);
                            });

                            heading(
                                ui,
                                theme::icon::LIGHTNING,
                                "Shortcuts",
                                at(SettingsSection::Hotkeys),
                            );
                            group(ui, |ui| {
                                changed |= shortcuts(ui, settings, cx.hotkeys, cx.settings_path);
                            });

                            heading(
                                ui,
                                theme::icon::GAUGE,
                                "Diagnostics",
                                at(SettingsSection::Diagnostics),
                            );
                            group(ui, |ui| {
                            let diag = format!(
                                "IPC endpoint: {}\nGraphics adapter: {}\n{}\nSettings file (edits apply while GlassBox runs): {}",
                                cx.endpoint,
                                cx.gpu_name,
                                vitals(cx),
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
                        },
                    );
                    fold(
                        ui,
                        "What GlassBox can and cannot see",
                        "",
                        state.section == Some(SettingsSection::About),
                        |ui| {
                            group(ui, |ui| {
                            for line in [
                                "Claude Desktop chat prose is not visible; only tool calls are, and they arrive when complete.",
                                "Claude Code shows prompts, tool calls, file edits, shell output and subagents as hooks fire; hooks run asynchronously, so events can lag by a moment.",
                                "After an Edit, the full file is shown only if it is readable from disk (otherwise only the edited snippets).",
                                "The 3D view shows only what Claude sends through the GlassBox scene_apply tool.",
                                "Proxied MCP servers show their JSON-RPC traffic, not what the server does internally.",
                                "Everything stays on this machine: no network calls except the localhost preview, the usage receiver and, if you turn them on, site icons.",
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
                        },
                    );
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

/// GlassBox's own vitals for Diagnostics: memory, event rate and frame rate.
fn vitals(cx: &SettingsCx) -> String {
    let mut parts = Vec::new();
    if let Some(ram) = cx.ram {
        #[allow(clippy::cast_precision_loss)]
        let mb = ram as f64 / (1024.0 * 1024.0);
        parts.push(format!("{mb:.0} MB RAM"));
    }
    parts.push(format!("{} ev/s", cx.ev_per_s));
    parts.push(format!("{} fps", cx.fps));
    format!("GlassBox: {}", parts.join(" \u{b7} "))
}

/// What the usage receiver's status line says about requests that lacked this install's key.
fn keyless_text(keyless: u64) -> String {
    let n = if keyless == 1 {
        "1 request".to_owned()
    } else {
        format!("{keyless} requests")
    };
    format!("{n} without this install's key \u{b7} copy the new setup below")
}

/// The usage receiver's status line: its dot's colour, its text's colour and its text.
fn receiver_line(state: UsageReceiver) -> (egui::Color32, egui::Color32, String) {
    /// Characters of the bind error shown.
    const MAX_ERROR_CHARS: usize = 320;
    match state {
        UsageReceiver::Off => (
            *theme::FAINT_DECOR,
            *theme::FAINT,
            "Off: turn the receiver on to see what Claude Code spends".to_owned(),
        ),
        // Telemetry arrives but is turned away: an exporter set up before the key existed.
        UsageReceiver::Listening {
            batches: 0,
            keyless: k @ 1..,
        } => (
            *theme::WARN,
            *theme::WARN,
            format!("Listening on {DEFAULT_ADDR} \u{b7} {}", keyless_text(k)),
        ),
        UsageReceiver::Listening {
            batches: 0,
            keyless: 0,
        } => (
            *theme::INFO,
            *theme::DIM,
            format!("Listening on {DEFAULT_ADDR} \u{b7} no data yet"),
        ),
        UsageReceiver::Listening { batches, keyless } => {
            let mut text = if batches == 1 {
                "Receiving \u{b7} 1 batch".to_owned()
            } else {
                format!("Receiving \u{b7} {batches} batches")
            };
            if keyless > 0 {
                text.push_str(" \u{b7} ");
                text.push_str(&keyless_text(keyless));
            }
            (*theme::OK, *theme::TEXT, text)
        }
        UsageReceiver::Failed { error: Some(e) } => (
            *theme::ERR,
            *theme::ERR,
            format!(
                "Cannot listen on {DEFAULT_ADDR}: {}",
                glassbox_core::normalize::truncate_chars(e, MAX_ERROR_CHARS)
            ),
        ),
        UsageReceiver::Failed { error: None } => (
            *theme::ERR,
            *theme::ERR,
            format!(
                "Cannot listen on {DEFAULT_ADDR}: another program may be using the port (see \
                 Diagnostics)"
            ),
        ),
    }
}

/// The usage receiver's status line: a dot and what it is doing.
fn receiver_status(ui: &mut egui::Ui, state: UsageReceiver) {
    let (dot, color, text) = receiver_line(state);
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(10.0, 16.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 3.5, dot);
        ui.add(
            egui::Label::new(
                egui::RichText::new(text)
                    .size(theme::FONT_SMALL)
                    .color(color),
            )
            .wrap(),
        );
    });
}

/// Environment that points Claude Code's telemetry at the usage receiver (as in [`crate::otel`]),
/// including the header with this install's secret `key`.
fn telemetry_env(key: &str) -> [(&'static str, String); 5] {
    [
        ("CLAUDE_CODE_ENABLE_TELEMETRY", "1".into()),
        ("OTEL_LOGS_EXPORTER", "otlp".into()),
        ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json".into()),
        (
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "http://127.0.0.1:4318".into(),
        ),
        (
            "OTEL_EXPORTER_OTLP_HEADERS",
            format!("{}={key}", crate::otel::KEY_HEADER),
        ),
    ]
}

/// Opacity of the setup snippet's sideways scroll bar at rest.
const SNIPPET_BAR_OPACITY: f32 = 0.3;

/// How long a copy button reads "Copied".
const COPIED_FOR: Duration = Duration::from_millis(1200);

/// Where the telemetry setup goes: a shell, or Claude Code's settings file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SetupTarget {
    PowerShell,
    Cmd,
    Bash,
    SettingsJson,
}

impl SetupTarget {
    const ALL: [SetupTarget; 4] = [
        SetupTarget::PowerShell,
        SetupTarget::Cmd,
        SetupTarget::Bash,
        SetupTarget::SettingsJson,
    ];

    /// The tab shown first: this platform's shell.
    fn native() -> SetupTarget {
        if cfg!(windows) {
            SetupTarget::PowerShell
        } else {
            SetupTarget::Bash
        }
    }

    fn label(self) -> &'static str {
        match self {
            SetupTarget::PowerShell => "PowerShell",
            SetupTarget::Cmd => "cmd",
            SetupTarget::Bash => "bash",
            SetupTarget::SettingsJson => "settings.json",
        }
    }

    /// The text to copy: commands that set [`telemetry_env`] for this shell, or an `env` object
    /// for `~/.claude/settings.json`. cmd quotes each `set` so no space before `&&` ends up in a
    /// value.
    fn snippet(self, key: &str) -> String {
        let env = telemetry_env(key);
        let each = |f: fn(&str, &str) -> String| -> Vec<String> {
            env.iter().map(|(k, v)| f(k, v)).collect()
        };
        match self {
            SetupTarget::PowerShell => each(|k, v| format!("$env:{k}='{v}'")).join("; "),
            SetupTarget::Cmd => each(|k, v| format!("set \"{k}={v}\"")).join(" && "),
            SetupTarget::Bash => format!("export {}", each(|k, v| format!("{k}={v}")).join(" ")),
            SetupTarget::SettingsJson => format!(
                "{{\n  \"env\": {{\n{}\n  }}\n}}",
                each(|k, v| format!("    \"{k}\": \"{v}\"")).join(",\n")
            ),
        }
    }

    /// The snippet as shown: one statement per line, so the block never wraps inside a token.
    /// Each line works when pasted on its own, as do the lines together.
    fn display(self, key: &str) -> String {
        let env = telemetry_env(key);
        let each = |f: fn(&str, &str) -> String| -> Vec<String> {
            env.iter().map(|(k, v)| f(k, v)).collect()
        };
        match self {
            SetupTarget::PowerShell => each(|k, v| format!("$env:{k}='{v}'")).join("\n"),
            SetupTarget::Cmd => each(|k, v| format!("set \"{k}={v}\"")).join("\n"),
            SetupTarget::Bash => {
                format!("export {}", each(|k, v| format!("{k}={v}")).join(" \\\n  "))
            }
            SetupTarget::SettingsJson => self.snippet(key),
        }
    }

    /// What to do with the snippet.
    fn hint(self) -> &'static str {
        match self {
            SetupTarget::SettingsJson => {
                "Merge into ~/.claude/settings.json to track every session. Copy only: GlassBox \
                 never edits that file."
            }
            _ => "Run it, then start claude in the same window.",
        }
    }
}

/// The telemetry setup: a tab per shell (and settings.json), each with its snippet and a copy
/// button that reads "Copied" for [`COPIED_FOR`].
fn telemetry_setup(ui: &mut egui::Ui, clock: &mut AnimClock, key: &str) {
    ui.label(
        egui::RichText::new(
            "Then start Claude Code with telemetry on. The key is this install's secret: the \
             receiver refuses telemetry without it.",
        )
        .size(theme::FONT_SMALL)
        .color(theme::DIM),
    );
    let tab_id = egui::Id::unique("settings_telemetry_tab");
    let copied_id = egui::Id::unique("settings_telemetry_copied");
    let mut target = ui.data(|d| d.get_temp(tab_id).unwrap_or_else(SetupTarget::native));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(2.0, 4.0);
        for t in SetupTarget::ALL {
            if setup_tab(ui, t.label(), t == target) {
                target = t;
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(tab_id, target));
    let snippet = target.snippet(key);
    egui::Frame::new()
        .fill(*theme::BG)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(theme::CONTROL_ROUNDING))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Never wrapped: a narrow window scrolls the block sideways instead, with a thin
            // bar that stays visible so the cut-off line reads as scrollable.
            ui.spacing_mut().scroll = egui::style::ScrollStyle {
                foreground_color: true,
                dormant_handle_opacity: SNIPPET_BAR_OPACITY,
                dormant_background_opacity: 0.0,
                ..egui::style::ScrollStyle::thin()
            };
            egui::ScrollArea::horizontal()
                .id_salt("settings_telemetry_snippet")
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(target.display(key))
                                .font(theme::mono())
                                .color(theme::TEXT),
                        )
                        .extend()
                        .selectable(true),
                    );
                });
        });
    let now = clock.now();
    let copied: Option<(SetupTarget, Instant)> = ui.data(|d| d.get_temp(copied_id));
    let copied_at = copied
        .filter(|(t, at)| *t == target && now.saturating_duration_since(*at) < COPIED_FOR)
        .map(|(_, at)| at);
    ui.horizontal(|ui| {
        let copy = format!("{}  Copy", theme::icon::COPY);
        let done = format!("Copied {}", theme::icon::CHECK);
        // As wide as its wider label, so the hint beside it stays put when it flips.
        let pad = 2.0 * ui.spacing().button_padding.x;
        let min_w = [&copy, &done]
            .into_iter()
            .map(|t| {
                ui.painter()
                    .layout_no_wrap(t.clone(), theme::small(), *theme::TEXT)
                    .size()
                    .x
            })
            .fold(0.0_f32, f32::max)
            + pad;
        let text = if copied_at.is_some() { done } else { copy };
        if ui
            .add(
                egui::Button::new(egui::RichText::new(text).size(theme::FONT_SMALL))
                    .min_size(vec2(min_w, 0.0)),
            )
            .on_hover_text(format!("Copy the {} setup", target.label()))
            .clicked()
        {
            ui.ctx().copy_text(snippet.clone());
            ui.data_mut(|d| d.insert_temp(copied_id, (target, now)));
            clock.want(now + COPIED_FOR, Class::Afterglow);
        }
        ui.add(
            egui::Label::new(
                egui::RichText::new(target.hint())
                    .size(theme::FONT_CAPTION)
                    .color(theme::FAINT),
            )
            .wrap(),
        );
    });
    if let Some(at) = copied_at {
        clock.want(at + COPIED_FOR, Class::Afterglow);
    }
}

/// One tab of the telemetry setup; returns true when clicked.
fn setup_tab(ui: &mut egui::Ui, label: &str, on: bool) -> bool {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::label(), *theme::TEXT);
    let (r, resp) = ui.allocate_exact_size(
        vec2(galley.size().x + 16.0, theme::CONTROL_H - 2.0),
        Sense::click(),
    );
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, label));
    let radius = CornerRadius::same(theme::CONTROL_ROUNDING);
    let painter = ui.painter();
    if on {
        painter.rect_filled(r, radius, theme::tint(theme::ACCENT, theme::TINT_CHIP));
        painter.rect_stroke(
            r,
            radius,
            Stroke::new(1.0, theme::tint(theme::ACCENT, 0.6)),
            egui::StrokeKind::Inside,
        );
    } else if resp.hovered() {
        painter.rect_filled(r, radius, theme::SURFACE_3);
    }
    if resp.has_focus() {
        let ring = r.expand(if on { 1.0 } else { 0.0 });
        painter.rect_stroke(
            ring,
            radius,
            Stroke::new(1.0, theme::BORDER_STRONG),
            egui::StrokeKind::Inside,
        );
    }
    let color = if on { *theme::TEXT } else { *theme::DIM };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::label(), color);
    ui.painter()
        .galley(r.center() - galley.size() / 2.0, galley, color);
    resp.clicked() && !on
}

/// The theme, the accent and the zoom; true when something changed.
fn appearance(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = false;
    menu(ui, "Theme", settings.theme.label(), |ui| {
        for t in ThemeSetting::ALL {
            changed |= ui
                .selectable_value(&mut settings.theme, t, t.label())
                .changed();
        }
    });
    let d = Settings::default();
    ui.horizontal(|ui| {
        changed |= color_row(ui, "Accent", &mut settings.accent, d.accent, *theme::ACCENT);
    });
    changed |= ui
        .add(
            egui::Slider::new(
                &mut settings.ui_scale,
                Settings::MIN_UI_SCALE..=Settings::MAX_UI_SCALE,
            )
            .step_by(0.05)
            .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
            .text("Zoom"),
        )
        .on_hover_text(zoom_keys(Os::CURRENT))
        .changed();
    changed
}

/// The window's tint and the colours of the states; true when one changed.
fn state_colors(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = false;
    let d = Settings::default();
    egui::Grid::new("appearance_colors")
        .num_columns(3)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            for (label, slot, default, theme_color) in [
                (
                    "Background tint",
                    &mut settings.background_tint,
                    d.background_tint,
                    *theme::BG,
                ),
                (
                    "Working",
                    &mut settings.state_working,
                    d.state_working,
                    *theme::STATE_WORKING,
                ),
                (
                    "Needs you",
                    &mut settings.state_needs_you,
                    d.state_needs_you,
                    *theme::STATE_NEEDS,
                ),
                (
                    "Failed",
                    &mut settings.state_failed,
                    d.state_failed,
                    *theme::STATE_ERROR,
                ),
                (
                    "Done",
                    &mut settings.state_done,
                    d.state_done,
                    *theme::STATE_DONE,
                ),
            ] {
                changed |= color_row(ui, label, slot, default, theme_color);
                ui.end_row();
            }
        });
    hint(
        ui,
        "A colour left at its default follows the theme. Text stays readable on any choice.",
    );
    changed
}

/// The finer notification settings; true when one changed.
fn quiet_times(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = false;
    ui.add_enabled_ui(settings.alert_done, |ui| {
        changed |= ui
            .add(
                egui::Slider::new(&mut settings.flash_done_after_s, 0..=600)
                    .step_by(5.0)
                    .custom_formatter(|v, _| fmt_secs(v))
                    .text("Long means at least"),
            )
            .changed();
    });
    changed |= ui
        .checkbox(
            &mut settings.respect_os_dnd,
            "Stay quiet while the system's Do Not Disturb is on",
        )
        .changed();
    if let Some(h) = os_dnd_hint(Os::CURRENT) {
        hint(ui, h);
    }
    changed
}

/// The notifications section: when to alert, how (a system notification, the chime), and
/// quiet times. Returns whether a setting changed.
fn notifications(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    out: &mut Vec<SettingsAction>,
) -> bool {
    let mut changed = ui
        .checkbox(&mut settings.dnd, "Do not disturb (no alerts at all)")
        .changed();
    ui.add_enabled_ui(!settings.dnd, |ui| {
        changed |= ui
            .checkbox(
                &mut settings.alert_permission,
                "When a chat needs you (a permission or a question)",
            )
            .changed();
        changed |= ui
            .checkbox(&mut settings.alert_done, "When a long turn finishes")
            .changed();
        changed |= ui
            .checkbox(
                &mut settings.alert_error,
                "When a turn ends in an error (in GlassBox)",
            )
            .changed();
        let native_label = if cfg!(target_os = "macos") {
            "System notification (not on macOS yet)"
        } else {
            "Show a system notification"
        };
        changed |= ui
            .checkbox(&mut settings.notify_native, native_label)
            .changed();
        menu(ui, "Sound", settings.chime.label(), |ui| {
            for c in ChimeSetting::ALL {
                changed |= ui
                    .selectable_value(&mut settings.chime, c, c.label())
                    .changed();
            }
        });
        if let Some(h) = sound_hint(Os::CURRENT) {
            hint(ui, h);
        }
        if ui
            .button("Test notification")
            .on_hover_text("Shows a notification and plays the sound as an alert would")
            .clicked()
        {
            out.push(SettingsAction::TestNotification);
        }
    });
    hint(
        ui,
        "Alerts never take focus. A notification names the chat and its state, nothing more.",
    );
    if let Some(h) = jump_hint(Os::CURRENT) {
        hint(ui, h);
    }
    changed
}

/// One colour of the appearance: its name, a picker and a reset to the default. A colour at its
/// default shows the theme's own (`theme_color`), the colour actually in use.
///
/// A colour dragged in the picker is held until the pointer is released and only then set: every
/// new colour rebuilds the palettes (which live for the rest of the process), so a drag sets one,
/// not one per frame.
fn color_row(
    ui: &mut egui::Ui,
    label: &str,
    slot: &mut HexColor,
    default: HexColor,
    theme_color: egui::Color32,
) -> bool {
    ui.label(label);
    let current = if *slot == default {
        [theme_color.r(), theme_color.g(), theme_color.b()]
    } else {
        slot.0
    };
    let held_id = ui.scope_id().with(("gb_color_held", label));
    let held: Option<[u8; 3]> = ui.data(|d| d.get_temp(held_id));
    let mut rgb = held.unwrap_or(current);
    let before = rgb;
    let mut changed = false;
    let picked = ui.color_edit_button_srgb(&mut rgb);
    picked.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ColorWell, true, label));
    let held = if picked.changed() && rgb != before {
        Some(rgb)
    } else {
        held
    };
    if let Some(rgb) = held {
        if ui.input(|i| i.pointer.any_down()) {
            ui.data_mut(|d| d.insert_temp(held_id, rgb));
        } else {
            ui.data_mut(|d| d.remove_temp::<[u8; 3]>(held_id));
            if rgb != current {
                *slot = HexColor(rgb);
                changed = true;
            }
        }
    }
    let reset = ui.add_enabled(*slot != default, egui::Button::new("Default").small());
    if reset.clicked() {
        *slot = default;
        changed = true;
    }
    changed
}

/// The zoom keys on `os` (egui's Command modifier: Cmd on macOS, Ctrl elsewhere).
pub(crate) fn zoom_keys(os: Os) -> &'static str {
    match os {
        Os::Mac => "Cmd+= / Cmd+- / Cmd+0",
        _ => "Ctrl+= / Ctrl+- / Ctrl+0",
    }
}

/// What the HUD click-through checkbox needs, under it (#31: it is off by default; #39: it
/// needs the HUD shortcut to work system-wide, which Wayland does not allow).
fn click_through_hint(settings: &Settings, hotkeys: &Hotkeys) -> String {
    let leave = hotkeys.label(HotkeyAction::ToggleHud);
    match (leave, hotkeys.hud_escape_available()) {
        (Some(k), true) => {
            format!("The HUD ignores the mouse; leave it with {k}. Off by default.")
        }
        _ if !settings.hud_click_through => {
            "Off by default. It needs the HUD shortcut to work system-wide, which it does not \
             now (see Shortcuts)."
                .into()
        }
        _ => "Not active: the HUD shortcut does not work system-wide (see Shortcuts), so the \
              HUD stays clickable."
            .into(),
    }
}

/// What a shortcut's row says about it, after its description (`None`: works system-wide).
fn status_text(status: &Status) -> Option<String> {
    match status {
        Status::Global => None,
        Status::Off => Some("off".into()),
        Status::InWindow(_) => Some("in GlassBox only".into()),
        Status::SystemWideOnly(_) => Some(format!(
            "does nothing: {} works only system-wide",
            if Os::CURRENT == Os::Linux {
                "Super"
            } else {
                "Win"
            }
        )),
        Status::Taken(_) => Some("taken by another app".into()),
        Status::Duplicate(a) => Some(format!("duplicate of {}: does nothing", a.config_key())),
    }
}

/// Why a shortcut stands as it does, for the tooltip of its status (`None`: nothing to add).
fn status_why(status: &Status) -> Option<&str> {
    match status {
        Status::InWindow(why) | Status::SystemWideOnly(why) | Status::Taken(why) => Some(why),
        Status::Global | Status::Off | Status::Duplicate(_) => None,
    }
}

/// `text` with a capital first letter.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// The shortcuts: system-wide on or off, each window toggle's on or off (back on, it takes its
/// default keys), and how to pick other keys (`[hotkeys]` in `config.toml`). Returns whether the
/// settings changed.
fn shortcuts(ui: &mut egui::Ui, settings: &mut Settings, hotkeys: &Hotkeys, path: &Path) -> bool {
    let os = Os::CURRENT;
    let mut changed = false;
    let key = |ui: &mut egui::Ui, k: &str| {
        ui.label(
            egui::RichText::new(k)
                .monospace()
                .size(theme::FONT_SMALL)
                .color(theme::ACCENT),
        );
    };
    changed |= ui
        .checkbox(&mut settings.hotkeys_enabled, "System-wide shortcuts")
        .changed();
    hint(
        ui,
        "On, they work while another app has focus; off, only while GlassBox has it.",
    );
    if hotkeys.wayland() {
        hint(
            ui,
            "Wayland has no system-wide shortcuts: they work while GlassBox has focus, and HUD \
             click-through stays off.",
        );
    }
    // A narrow window has no room for three columns: the keys go under the name there.
    let narrow = ui.available_width() < 420.0;
    let mut rows = |ui: &mut egui::Ui| {
        for a in HotkeyAction::ALL {
            let binding = a.binding_mut(settings);
            let mut on = binding.0.is_some();
            if ui.checkbox(&mut on, sentence(a.description())).changed() {
                *binding = if on {
                    Binding::default_for(a)
                } else {
                    Binding(None)
                };
                changed = true;
            }
            let chord = binding.0.map(|c| c.label(os));
            let status = hotkeys.status(a);
            let rest = |ui: &mut egui::Ui| {
                key(ui, chord.as_deref().unwrap_or(""));
                // A shortcut that does nothing is a warning, not a fact.
                let color = if matches!(status, Status::Off) || status.works() {
                    theme::FAINT
                } else {
                    theme::WARN
                };
                let text = status_text(status).unwrap_or_default();
                let label = ui.label(
                    egui::RichText::new(text)
                        .size(theme::FONT_SMALL)
                        .color(color),
                );
                if let Some(why) = status_why(status) {
                    label.on_hover_text(why);
                }
            };
            if narrow {
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(24.0);
                    rest(ui);
                });
            } else {
                rest(ui);
                ui.end_row();
            }
        }
        for (what, keys) in [
            ("Fullscreen (Esc leaves it)", "F11"),
            ("Zoom in, out, reset", zoom_keys(os)),
            ("Zen mode (no 3D scene)", zen_key(os)),
        ] {
            if narrow {
                ui.horizontal_wrapped(|ui| {
                    ui.label(what);
                    key(ui, keys);
                });
            } else {
                ui.label(what);
                key(ui, keys);
                ui.end_row();
            }
        }
    };
    if narrow {
        rows(ui);
    } else {
        egui::Grid::new("hotkeys_grid")
            .num_columns(3)
            .spacing([16.0, 6.0])
            .show(ui, rows);
    }
    hint(
        ui,
        &format!(
            "Other keys: edit [hotkeys] in {} (for example toggle_hud = \"{}\", or \"off\"). \
             Edits apply while GlassBox runs.",
            path.display(),
            HotkeyAction::ToggleHud.default_chord()
        ),
    );
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zen_mode_names_the_key_of_each_os() {
        assert_eq!(zen_key(Os::Mac), "Cmd+Shift+Z");
        for os in [Os::Windows, Os::Linux, Os::Other] {
            assert_eq!(zen_key(os), "Ctrl+Shift+Z", "{os:?}");
        }
    }

    #[test]
    fn receiver_line_counts_requests_without_the_key() {
        let line =
            |batches, keyless| receiver_line(UsageReceiver::Listening { batches, keyless }).2;
        assert!(line(0, 0).ends_with("no data yet"), "{}", line(0, 0));
        // An exporter set up before the key: telemetry arrives but is turned away. Not "no data
        // yet", and the user is told what to do.
        let (dot, _, text) = receiver_line(UsageReceiver::Listening {
            batches: 0,
            keyless: 3,
        });
        assert_eq!(dot, *theme::WARN);
        assert!(!text.contains("no data yet"), "{text}");
        assert!(
            text.contains("3 requests without this install's key"),
            "{text}"
        );
        assert!(text.contains("copy the new setup"), "{text}");
        assert!(line(0, 1).contains("1 request without"), "{}", line(0, 1));
        // Data flows, but something else still sends keyless: both are said.
        assert_eq!(line(2, 0), "Receiving \u{b7} 2 batches");
        let both = line(1, 4);
        assert!(
            both.starts_with("Receiving \u{b7} 1 batch \u{b7} 4 requests"),
            "{both}"
        );
    }

    #[test]
    fn platform_caveats_name_what_each_os_lacks() {
        // Windows does what the rows say: no caveat.
        assert_eq!(sound_hint(Os::Windows), None);
        assert_eq!(os_dnd_hint(Os::Windows), None);
        assert_eq!(jump_hint(Os::Windows), None);
        // macOS plays built-in sounds and does not read Focus; Jump raises apps there.
        assert!(sound_hint(Os::Mac).is_some_and(|h| h.contains("Tink")));
        assert!(os_dnd_hint(Os::Mac).is_some_and(|h| h.contains("Windows only")));
        assert_eq!(jump_hint(Os::Mac), None);
        // Linux: the notification's sound only, no Do Not Disturb, Jump through links only.
        assert!(sound_hint(Os::Linux).is_some_and(|h| h.contains("notification")));
        assert!(os_dnd_hint(Os::Linux).is_some_and(|h| h.contains("Windows only")));
        // Linux's only sound is the notification's, which the notification server may silence.
        assert!(os_dnd_hint(Os::Linux).is_some_and(|h| !h.contains("still sound")));
        assert!(os_dnd_hint(Os::Mac).is_some_and(|h| h.contains("still sound")));
        assert!(jump_hint(Os::Linux).is_some_and(|h| h.contains("links")));
        // Elsewhere nothing reaches the OS.
        assert!(sound_hint(Os::Other).is_some());
        assert!(os_dnd_hint(Os::Other).is_some());
        assert!(jump_hint(Os::Other).is_some());
    }

    #[test]
    fn zen_key_is_command_shift_z() {
        // `app::ZEN_KEY` uses egui's Command modifier: Cmd on macOS, Ctrl elsewhere.
        assert_eq!(
            crate::app::ZEN_KEY.0,
            egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT)
        );
        assert_eq!(crate::app::ZEN_KEY.1, egui::Key::Z);
        assert_eq!(zen_key(Os::Mac), "Cmd+Shift+Z");
        for os in [Os::Windows, Os::Linux, Os::Other] {
            assert_eq!(zen_key(os), "Ctrl+Shift+Z");
        }
        for os in [Os::Windows, Os::Mac, Os::Linux, Os::Other] {
            assert!(zen_label(os).contains(zen_key(os)), "{os:?}");
        }
    }

    #[test]
    fn zoom_keys_name_cmd_on_macos() {
        // #32: egui's zoom shortcuts use the Command modifier (Cmd on macOS).
        assert_eq!(zoom_keys(Os::Mac), "Cmd+= / Cmd+- / Cmd+0");
        for os in [Os::Windows, Os::Linux, Os::Other] {
            assert_eq!(zoom_keys(os), "Ctrl+= / Ctrl+- / Ctrl+0");
        }
    }

    #[test]
    fn click_through_hint_says_when_it_cannot_work() {
        // No system-wide HUD shortcut (headless here, like Wayland): the hint says click-through
        // cannot be used, on or off.
        let hotkeys = Hotkeys::disabled();
        let mut s = Settings::default();
        assert!(click_through_hint(&s, &hotkeys).contains("Off by default"));
        s.hud_click_through = true;
        assert!(click_through_hint(&s, &hotkeys).contains("stays clickable"));
        // With it, the hint names the keys that leave the HUD.
        let mut hotkeys = Hotkeys::disabled();
        hotkeys.fake_global(HotkeyAction::ToggleHud);
        let k = HotkeyAction::ToggleHud.default_chord().label(Os::CURRENT);
        assert!(click_through_hint(&s, &hotkeys).contains(&format!("leave it with {k}")));
        assert_eq!(status_text(&Status::Global), None);
        assert_eq!(status_text(&Status::Off).as_deref(), Some("off"));
        // A shortcut that never reaches GlassBox is not called "in GlassBox only".
        assert_eq!(
            status_text(&Status::Taken("x".into())).as_deref(),
            Some("taken by another app")
        );
        assert_eq!(
            status_text(&Status::Duplicate(HotkeyAction::ToggleHud)).as_deref(),
            Some("duplicate of toggle_hud: does nothing")
        );
        let logo = status_text(&Status::SystemWideOnly("x".into())).unwrap();
        assert!(logo.contains("works only system-wide"), "{logo}");
        assert_eq!(
            status_text(&Status::InWindow("x".into())).as_deref(),
            Some("in GlassBox only")
        );
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(fmt_secs(0.0), "0 s");
        assert_eq!(fmt_secs(45.0), "45 s");
        assert_eq!(fmt_secs(60.0), "1 min");
        assert_eq!(fmt_secs(150.0), "2 min 30 s");
        assert_eq!(fmt_secs(-3.0), "0 s");
    }

    /// In a narrow window a menu's name goes above it rather than breaking into single letters.
    #[test]
    fn menu_names_do_not_break_into_letters() {
        use egui_kittest::kittest::Queryable;
        let mut settings = Settings {
            graphics: GraphicsSetting::Native,
            ..Settings::default()
        };
        let (hotkeys, notices) = (Hotkeys::disabled(), crate::toasts::Toasts::default());
        let mut previews = crate::look_view::Previews::default();
        for width in [360.0, 1000.0] {
            let mut themed = false;
            // The diagnostics are inside Advanced, so it opens.
            let mut state = SettingsUiState::default();
            state.open_at(SettingsSection::Diagnostics);
            let mut h = egui_kittest::Harness::builder()
                .with_size(vec2(width, 800.0))
                .build_ui(|ui| {
                    if !themed {
                        theme::apply(ui.ctx());
                        themed = true;
                        return;
                    }
                    let cx = SettingsCx {
                        follow: true,
                        quality: QualitySetting::Medium,
                        hotkeys: &hotkeys,
                        endpoint: "",
                        gpu_name: "",
                        fps: 0,
                        settings_path: Path::new("config.toml"),
                        notices: &notices,
                        usage: UsageReceiver::Off,
                        usage_key: "",
                        ev_per_s: 0,
                        ram: None,
                    };
                    let mut clock = AnimClock::new(Instant::now(), 0);
                    settings_window(
                        ui.ctx(),
                        &mut state,
                        &mut settings,
                        &cx,
                        &mut previews,
                        &mut clock,
                    );
                });
            h.run_steps(6);
            for name in [
                "Theme",
                "Reduce motion",
                "Show",
                "Sound",
                "Dock corner",
                "Feed density",
                "Order",
                "3D quality",
                "Graphics API (next start)",
            ] {
                // The name with its menu, or the name alone: one line high either way.
                let high = h
                    .get_by_role_and_label(egui::accesskit::Role::Label, name)
                    .rect()
                    .height();
                assert!(high < 30.0, "{name} at {width}: {high} high");
            }
        }
    }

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

    #[test]
    fn setup_snippets_match_the_receiver() {
        const K: &str = "k1";
        assert_eq!(
            SetupTarget::PowerShell.snippet(K),
            "$env:CLAUDE_CODE_ENABLE_TELEMETRY='1'; $env:OTEL_LOGS_EXPORTER='otlp'; \
             $env:OTEL_EXPORTER_OTLP_PROTOCOL='http/json'; \
             $env:OTEL_EXPORTER_OTLP_ENDPOINT='http://127.0.0.1:4318'; \
             $env:OTEL_EXPORTER_OTLP_HEADERS='x-glassbox-key=k1'"
        );
        assert_eq!(
            SetupTarget::Cmd.snippet(K),
            "set \"CLAUDE_CODE_ENABLE_TELEMETRY=1\" && set \"OTEL_LOGS_EXPORTER=otlp\" && \
             set \"OTEL_EXPORTER_OTLP_PROTOCOL=http/json\" && \
             set \"OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318\" && \
             set \"OTEL_EXPORTER_OTLP_HEADERS=x-glassbox-key=k1\""
        );
        assert_eq!(
            SetupTarget::Bash.snippet(K),
            "export CLAUDE_CODE_ENABLE_TELEMETRY=1 OTEL_LOGS_EXPORTER=otlp \
             OTEL_EXPORTER_OTLP_PROTOCOL=http/json \
             OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \
             OTEL_EXPORTER_OTLP_HEADERS=x-glassbox-key=k1"
        );
        let json: serde_json::Value =
            serde_json::from_str(&SetupTarget::SettingsJson.snippet(K)).expect("valid JSON");
        // The variables are the ones the receiver's docs name, with the same values (the key
        // stands in for `<key>` there).
        let docs = include_str!("otel.rs");
        for (k, v) in telemetry_env(K) {
            let documented = v.replace(K, "<key>");
            assert!(
                docs.contains(&format!("{k}={documented}")),
                "{k} is in otel.rs's docs"
            );
            assert_eq!(json["env"][k], v.as_str(), "settings.json sets {k}");
            for t in SetupTarget::ALL {
                assert!(t.snippet(K).contains(k), "{} sets {k}", t.label());
            }
        }
        assert_eq!(
            telemetry_env(K)[3].1,
            format!("http://{DEFAULT_ADDR}"),
            "the endpoint is the receiver's address"
        );
        assert_eq!(
            telemetry_env(K)[4].1,
            format!("{}={K}", crate::otel::KEY_HEADER),
            "the header the receiver checks"
        );
        assert_eq!(json["env"].as_object().map(serde_json::Map::len), Some(5));
    }

    #[test]
    fn setup_display_has_one_statement_per_line() {
        const K: &str = "k1";
        assert_eq!(
            SetupTarget::PowerShell.display(K),
            "$env:CLAUDE_CODE_ENABLE_TELEMETRY='1'\n$env:OTEL_LOGS_EXPORTER='otlp'\n\
             $env:OTEL_EXPORTER_OTLP_PROTOCOL='http/json'\n\
             $env:OTEL_EXPORTER_OTLP_ENDPOINT='http://127.0.0.1:4318'\n\
             $env:OTEL_EXPORTER_OTLP_HEADERS='x-glassbox-key=k1'"
        );
        assert_eq!(
            SetupTarget::Cmd.display(K),
            "set \"CLAUDE_CODE_ENABLE_TELEMETRY=1\"\nset \"OTEL_LOGS_EXPORTER=otlp\"\n\
             set \"OTEL_EXPORTER_OTLP_PROTOCOL=http/json\"\n\
             set \"OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318\"\n\
             set \"OTEL_EXPORTER_OTLP_HEADERS=x-glassbox-key=k1\""
        );
        assert_eq!(
            SetupTarget::Bash.display(K),
            "export CLAUDE_CODE_ENABLE_TELEMETRY=1 \\\n  OTEL_LOGS_EXPORTER=otlp \\\n  \
             OTEL_EXPORTER_OTLP_PROTOCOL=http/json \\\n  \
             OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \\\n  \
             OTEL_EXPORTER_OTLP_HEADERS=x-glassbox-key=k1"
        );
        assert_eq!(
            SetupTarget::SettingsJson.display(K),
            SetupTarget::SettingsJson.snippet(K)
        );
        // Each shown line sets one variable (and the copy is still one line).
        let env = telemetry_env(K);
        for t in [SetupTarget::PowerShell, SetupTarget::Cmd, SetupTarget::Bash] {
            let shown = t.display(K);
            assert_eq!(shown.lines().count(), env.len(), "{}", t.label());
            for ((k, _), line) in env.iter().zip(shown.lines()) {
                assert!(line.contains(k), "{}: {line}", t.label());
            }
            assert_eq!(t.snippet(K).lines().count(), 1);
        }
    }
}
