//! The light palette, as the OS's light mode brings it (theme mode System, the default): the main
//! view, the settings, the Research panel and the overview render in light colours (PNGs for
//! review when `GLASSBOX_UI_SNAPSHOT_DIR` is set).

use super::*;
use crate::theme;

/// The OS reports `os`; one frame later the app paints with its palette.
fn os_theme(h: &mut Harness<'static, GlassBoxApp>, os: egui::Theme) {
    h.input_mut().system_theme = Some(os);
    h.step();
    assert_eq!(h.ctx.theme(), os);
    assert_eq!(theme::palette().dark, os == egui::Theme::Dark);
    let v = h.ctx.global_style().visuals.clone();
    assert_eq!(v.panel_fill, theme::palette().bg);
}

#[test]
fn light_main_view_and_settings() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = make_harness(1440.0, 900.0, 1.0, data.path());
    h.step();
    // No OS answer (as in every other test): dark.
    assert!(theme::palette().dark);
    os_theme(&mut h, egui::Theme::Light);
    save(&mut h, "light_empty_desktop_1440x900");
    play_demo(&mut h, Scenario::All, 3);
    save(&mut h, "light_main_desktop_1440x900");
    resize(&mut h, shape("small_800x500"));
    save(&mut h, "light_main_small_800x500");
    resize(&mut h, shape("desktop_1440x900"));
    h.state_mut().test_open_settings();
    for _ in 0..6 {
        h.step();
    }
    save(&mut h, "light_settings_desktop");
    // The OS turning dark again switches back in the next frame.
    os_theme(&mut h, egui::Theme::Dark);
    save(&mut h, "light_back_to_dark_settings_desktop");
}

#[test]
fn light_research_panel() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let settings = Settings {
        chats: crate::settings::ChatsSetting::Every,
        ..Settings::default()
    };
    let mut h = make_harness_with(1440.0, 900.0, 1.0, data.path(), settings);
    os_theme(&mut h, egui::Theme::Light);
    let (head, rest) = research_split("WebSearch", 1);
    play_steps(&mut h, head, 2);
    // Past the tab's dwell: the Research tab follows the newer research on its own.
    h.state_mut()
        .test_skip_time(Duration::from_millis(crate::chrome::MIN_DWELL_MS + 100));
    for _ in 0..3 {
        h.step();
    }
    save(&mut h, "light_research_running_1440x900");
    play_steps(&mut h, rest, 2);
    save(&mut h, "light_research_desktop_1440x900");
    resize(&mut h, shape("side_strip_360x900"));
    save(&mut h, "light_research_side_strip_360x900");
}

#[test]
fn light_overview() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let mut h = chats_harness(data.path());
    os_theme(&mut h, egui::Theme::Light);
    play_steps(&mut h, demo_steps(Scenario::Chats), 2);
    turn_on_chats(&mut h, 0..2, &[1], &[0]);
    save(&mut h, "light_chats_desktop_1440x900");
    h.get_by_label(crate::strip::OVERVIEW).click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().test_overview());
    save(&mut h, "light_overview_desktop_1440x900");
}
