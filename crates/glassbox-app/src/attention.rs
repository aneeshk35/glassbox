//! Attention: how GlassBox asks for the user when Claude waits on them, and how the state shows
//! outside the window.
//!
//! The [`Ladder`] is a pure timeline over the [`Glance`]: a permission prompt (or an idle prompt
//! mid-turn) gets an amber glow around the window at once and a taskbar flash if the window is
//! not focused; after 20 seconds still unfocused, a critical flash and (only if enabled) the
//! chime ([`crate::notify::Notifier::remind`]). A long turn that finishes gets one short green glow. Do-not-disturb silences it all.
//! Nothing here ever takes focus. [`badge_icon`] renders the taskbar icon with a state dot, and
//! [`WindowIcon`] puts it on the window.

use std::cell::RefCell;
use std::sync::Arc;

use egui::{Color32, IconData, UserAttentionType, ViewportCommand};
use glassbox_core::event::{AttentionKind, SessionKey};
use glassbox_core::model::RunKind;

use crate::glance::{Glance, state_color};
use crate::settings::{ChimeSetting, Settings};
use crate::theme;

/// The escalation step: a critical flash (and the optional sound) this long into a wait.
pub const CRITICAL_AFTER_MS: u64 = 20_000;
/// One glow pulse when a wait starts; two run, then the glow holds at [`HOLD_ALPHA`].
const PULSE_MS: u64 = 450;
const PULSES: u64 = 2;
/// The glow's resting strength while Claude waits.
pub const HOLD_ALPHA: f32 = 0.6;
/// The one-off glow when a turn finishes (or fails).
const FLASH_MS: u64 = 600;
/// A finished turn older than this when first seen (a session picked later, a replay) does not
/// flash.
const FRESH_MS: u64 = 10_000;
/// Frame spacing while the glow animates (the Afterglow class cap).
const ANIM_FRAME_MS: u64 = 66;

/// What the ladder asks for this frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LadderOut {
    /// Glow around the window: colour and strength (0..=1).
    pub glow: Option<(Color32, f32)>,
    /// A taskbar flash to request now (sent once per step, never focus-stealing).
    pub attention: Option<UserAttentionType>,
    /// Play the system notification sound now.
    pub beep: bool,
    /// When (wall clock, ms) the ladder next changes; `None`: nothing pending.
    pub next_wake_ms: Option<u64>,
}

/// What an episode alerts about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Alert {
    /// Claude waits on the user: glow until acknowledged, flash, escalate.
    Needs,
    /// A long turn finished: one green glow.
    Done,
    /// A turn failed: one red glow.
    Error,
}

/// One state of one session, from when it was first seen.
#[derive(Clone, Debug)]
struct Episode {
    /// (session, start of the state, kind): a new key is a new episode.
    key: (SessionKey, u64, RunKind),
    alert: Option<Alert>,
    started_ms: u64,
    acked: bool,
    /// The window had focus during the episode: no (more) taskbar flashes.
    saw_focus: bool,
    informed: bool,
    critical: bool,
}

impl Episode {
    /// A wait that flashed the taskbar while the window was never seen: the flash still runs
    /// (it lasts until the window comes forward).
    fn still_flashing(&self) -> bool {
        self.alert == Some(Alert::Needs) && self.informed && !self.saw_focus
    }
}

/// The attention ladder (see the module docs).
#[derive(Debug, Default)]
pub struct Ladder {
    episode: Option<Episode>,
    /// Reduce Motion: the glow appears at its resting strength, without pulses.
    pub reduce_motion: bool,
}

impl Ladder {
    /// Advances the ladder to `now_ms` for the state in `g`. `focused`: the window has keyboard
    /// focus. A wait that flashed the taskbar and ends unseen (answered in the terminal, or its
    /// chat turned off) stops the flash, which otherwise lasts until the window comes forward.
    pub fn step(&mut self, g: &Glance, now_ms: u64, focused: bool, s: &Settings) -> LadderOut {
        let key = (g.view.session.clone(), g.view.since_ms, g.view.kind);
        let mut stop_flash = false;
        if self.episode.as_ref().is_none_or(|e| e.key != key) {
            stop_flash = !focused && self.episode.as_ref().is_some_and(Episode::still_flashing);
            self.episode = Some(Episode {
                alert: alert_for(g, now_ms, s),
                key,
                started_ms: now_ms,
                acked: false,
                saw_focus: false,
                informed: false,
                critical: false,
            });
        }
        let mut out = self.advance(now_ms, focused, s);
        if stop_flash && out.attention.is_none() {
            out.attention = Some(UserAttentionType::Reset);
        }
        out
    }

    /// The current episode's step at `now_ms` (see [`Ladder::step`]).
    fn advance(&mut self, now_ms: u64, focused: bool, s: &Settings) -> LadderOut {
        let reduce = self.reduce_motion;
        let Some(e) = self.episode.as_mut() else {
            return LadderOut::default();
        };
        let Some(alert) = e.alert else {
            return LadderOut::default();
        };
        // Settings changed mid-episode (do-not-disturb switched on, alerts switched off).
        let allowed = !s.dnd
            && match alert {
                Alert::Needs => s.alert_permission,
                Alert::Done => s.alert_done,
                Alert::Error => s.alert_error,
            };
        if !allowed || e.acked {
            return LadderOut::default();
        }
        let t = now_ms.saturating_sub(e.started_ms);
        let mut out = LadderOut::default();
        if focused {
            e.saw_focus = true;
        }
        let unfocused = !e.saw_focus;
        match alert {
            Alert::Needs => {
                let pulsing = !reduce && t < PULSE_MS * PULSES;
                let alpha = if pulsing {
                    #[allow(clippy::cast_precision_loss)]
                    let p = (t % PULSE_MS) as f32 / PULSE_MS as f32;
                    HOLD_ALPHA + (1.0 - HOLD_ALPHA) * (p * std::f32::consts::PI).sin()
                } else {
                    HOLD_ALPHA
                };
                out.glow = Some((state_color(RunKind::NeedsYou), alpha));
                if unfocused && t >= CRITICAL_AFTER_MS && !e.critical {
                    e.critical = true;
                    e.informed = true;
                    out.attention = Some(UserAttentionType::Critical);
                    out.beep = s.chime != ChimeSetting::Off;
                } else if unfocused && !e.informed {
                    e.informed = true;
                    out.attention = Some(UserAttentionType::Informational);
                }
                out.next_wake_ms = if pulsing {
                    Some(now_ms + ANIM_FRAME_MS)
                } else if unfocused && !e.critical {
                    Some(e.started_ms + CRITICAL_AFTER_MS)
                } else {
                    None
                };
            }
            Alert::Done | Alert::Error => {
                if t < FLASH_MS {
                    let kind = if alert == Alert::Done {
                        RunKind::Done
                    } else {
                        RunKind::Error
                    };
                    let alpha = if reduce {
                        HOLD_ALPHA
                    } else {
                        #[allow(clippy::cast_precision_loss)]
                        let p = t as f32 / FLASH_MS as f32;
                        (p * std::f32::consts::PI).sin().max(0.05)
                    };
                    out.glow = Some((state_color(kind), alpha));
                    out.next_wake_ms = Some(if reduce {
                        e.started_ms + FLASH_MS
                    } else {
                        (now_ms + ANIM_FRAME_MS).min(e.started_ms + FLASH_MS)
                    });
                }
                if unfocused && !e.informed {
                    e.informed = true;
                    out.attention = Some(UserAttentionType::Informational);
                }
            }
        }
        out
    }

    /// The user acknowledged (clicked the pill): the current episode stops.
    pub fn ack(&mut self) {
        if let Some(e) = self.episode.as_mut() {
            e.acked = true;
        }
    }
}

/// What a newly seen state alerts about, given the settings.
fn alert_for(g: &Glance, now_ms: u64, s: &Settings) -> Option<Alert> {
    if s.dnd {
        return None;
    }
    let fresh = now_ms.saturating_sub(g.view.since_ms) < FRESH_MS;
    match g.view.kind {
        RunKind::NeedsYou
            if s.alert_permission
                && matches!(
                    g.attention,
                    Some(AttentionKind::Permission | AttentionKind::Idle)
                ) =>
        {
            Some(Alert::Needs)
        }
        RunKind::Done
            if s.alert_done
                && fresh
                && g.took_ms
                    .is_some_and(|ms| ms >= u64::from(s.flash_done_after_s) * 1000) =>
        {
            Some(Alert::Done)
        }
        RunKind::Error if s.alert_error && fresh => Some(Alert::Error),
        _ => None,
    }
}

/// The window's icon (title bar and taskbar): the badge of the state shown, set only when it
/// or the palette changes.
#[derive(Debug, Default)]
pub struct WindowIcon {
    /// The state and palette of the badge on the window.
    shown: Option<(RunKind, &'static theme::Palette)>,
    native: imp::NativeIcons,
}

impl WindowIcon {
    /// Shows the badge of `kind` in the current palette unless it already shows (the first call
    /// always sets it, so the window never keeps the generic icon). On Windows the title-bar
    /// (16 px) and taskbar (32 px) icons are set on the window itself; elsewhere, or without a
    /// native window, through egui.
    pub fn update(&mut self, ctx: &egui::Context, frame: Option<&eframe::Frame>, kind: RunKind) {
        let palette = theme::palette();
        if self
            .shown
            .is_some_and(|(k, p)| k == kind && std::ptr::eq(p, palette))
        {
            return;
        }
        self.shown = Some((kind, palette));
        if frame.is_some_and(|f| self.native.set(f, kind)) {
            return;
        }
        ctx.send_viewport_cmd(ViewportCommand::Icon(Some(badge_icon(kind))));
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use egui::IconData;
    use glassbox_core::model::RunKind;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIcon, DestroyIcon, HICON, ICON_BIG, ICON_SMALL, SendMessageW, WM_SETICON,
    };

    use super::{SMALL_BADGE, badge_icon, render_badge};

    /// The icons this app made and set on its window (as `HICON` addresses), freed once
    /// replaced. winit only sets the small icon, so the taskbar's big one is set here.
    #[derive(Debug, Default)]
    pub struct NativeIcons {
        owned: Vec<usize>,
    }

    impl NativeIcons {
        /// Sets both icons of the frame's window to the badge of `kind`; false when there is no
        /// native window (headless) or Windows refused.
        pub fn set(&mut self, frame: &eframe::Frame, kind: RunKind) -> bool {
            let Ok(handle) = frame.window_handle() else {
                return false;
            };
            let RawWindowHandle::Win32(h) = handle.as_raw() else {
                return false;
            };
            let hwnd = h.hwnd.get() as HWND;
            let Some(small) = hicon(&render_badge(kind, SMALL_BADGE)) else {
                return false;
            };
            let Some(big) = hicon(&badge_icon(kind)) else {
                destroy(small);
                return false;
            };
            // SAFETY: `hwnd` is the live top-level window owned by this thread's event loop
            // (eframe hands it out for the duration of this frame); WM_SETICON takes the icon
            // handles by value, and they stay alive until a later call replaces them.
            unsafe {
                SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, small as LPARAM);
                SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, big as LPARAM);
            }
            for old in std::mem::replace(&mut self.owned, vec![small as usize, big as usize]) {
                destroy(old as HICON);
            }
            true
        }
    }

    /// An `HICON` from straight-alpha RGBA.
    fn hicon(icon: &IconData) -> Option<HICON> {
        let (w, h) = (icon.width as usize, icon.height as usize);
        if w == 0 || h == 0 || icon.rgba.len() != w * h * 4 {
            return None;
        }
        let bgra: Vec<u8> = icon
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|[r, g, b, a]| [*b, *g, *r, *a])
            .collect();
        // The 1 bpp AND mask (rows padded to 16 bits) marks the transparent pixels.
        let stride = w.div_ceil(16) * 2;
        let mut mask = vec![0u8; stride * h];
        for (i, [_, _, _, a]) in icon.rgba.as_chunks::<4>().0.iter().enumerate() {
            if *a < 128 {
                let (x, y) = (i % w, i / w);
                mask[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
        let (Ok(wi), Ok(hi)) = (i32::try_from(w), i32::try_from(h)) else {
            return None;
        };
        // SAFETY: both buffers are sized for a w×h icon (32 bpp colour; 1 bpp mask with
        // word-aligned rows) and outlive the call, which copies them.
        let handle = unsafe {
            CreateIcon(
                std::ptr::null_mut(),
                wi,
                hi,
                1,
                32,
                mask.as_ptr(),
                bgra.as_ptr(),
            )
        };
        (!handle.is_null()).then_some(handle)
    }

    fn destroy(icon: HICON) {
        // SAFETY: `icon` was made by CreateIcon above and is no longer set on the window.
        unsafe {
            DestroyIcon(icon);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use glassbox_core::model::RunKind;

    /// No native icons outside Windows: egui sets the window icon.
    #[derive(Debug, Default)]
    pub struct NativeIcons;

    impl NativeIcons {
        pub fn set(&mut self, _frame: &eframe::Frame, _kind: RunKind) -> bool {
            false
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Taskbar badge

/// Side of the badge icon (the taskbar's), pixels.
const BADGE: usize = 32;
/// Side of the title-bar badge, drawn at its own size so its lines stay crisp.
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "only Windows sets the small icon itself")
)]
const SMALL_BADGE: usize = 16;
/// The kinds a badge exists for, in cache order.
const BADGE_KINDS: [RunKind; 6] = [
    RunKind::Idle,
    RunKind::Working,
    RunKind::NeedsYou,
    RunKind::Done,
    RunKind::Error,
    RunKind::Quiet,
];

/// The six badges and the palette they were rendered in (rendered again when it changes).
type Badges = (&'static theme::Palette, [Arc<IconData>; 6]);

thread_local! {
    /// The badges of this thread's palette (the palette is per thread, see [`theme::palette`]).
    static BADGES: RefCell<Option<Badges>> = const { RefCell::new(None) };
}

/// The window icon for a state: the GlassBox cube on a panel square, with a state mark at the
/// bottom right (none when idle), in the current palette. Rendered once per kind and palette,
/// and shared.
pub fn badge_icon(kind: RunKind) -> Arc<IconData> {
    let i = BADGE_KINDS.iter().position(|k| *k == kind).unwrap_or(0);
    let palette = theme::palette();
    BADGES.with_borrow_mut(|badges| match badges {
        Some((p, icons)) if std::ptr::eq(*p, palette) => Arc::clone(&icons[i]),
        _ => {
            let icons = BADGE_KINDS.map(|k| Arc::new(render_badge(k, BADGE)));
            let icon = Arc::clone(&icons[i]);
            *badges = Some((palette, icons));
            icon
        }
    })
}

/// The state mark of a badge: its shape pairs with the colour (Quiet and NeedsYou share amber).
#[derive(Clone, Copy)]
enum Mark {
    Dot,
    Square,
    Ring,
}

/// Distance from `p` to the segment `a`-`b`.
fn seg_dist(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (qx, qy) = (a.0 + t * dx - p.0, a.1 + t * dy - p.1);
    (qx * qx + qy * qy).sqrt()
}

/// Signed distance from `p` to a rounded square centred on `c` (half side `h`, corner `r`).
fn round_rect_dist(p: (f32, f32), c: (f32, f32), h: f32, r: f32) -> f32 {
    let qx = (p.0 - c.0).abs() - (h - r);
    let qy = (p.1 - c.1).abs() - (h - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

/// Anti-aliased coverage (0..=1) of a signed distance.
fn cover(d: f32) -> f32 {
    (0.5 - d).clamp(0.0, 1.0)
}

/// `top` over `dst` at coverage `a` (straight alpha, both).
fn blend(dst: [f32; 4], top: Color32, a: f32) -> [f32; 4] {
    let a = a * f32::from(top.a()) / 255.0;
    if a <= 0.0 {
        return dst;
    }
    let out_a = a + dst[3] * (1.0 - a);
    let mix = |c: u8, d: f32| (f32::from(c) / 255.0 * a + d * dst[3] * (1.0 - a)) / out_a;
    [
        mix(top.r(), dst[0]),
        mix(top.g(), dst[1]),
        mix(top.b(), dst[2]),
        out_a,
    ]
}

/// Renders one `size`×`size` RGBA badge in software (designed at 32 px; smaller sizes keep
/// their lines at least a pixel wide).
fn render_badge(kind: RunKind, size: usize) -> IconData {
    // The cube left of centre, so the mark fits.
    draw_badge(kind, size, (14.0, 14.5))
}

/// [`render_badge`] with the cube centred on `cube` (in 32 px units).
fn draw_badge(kind: RunKind, size: usize, cube: (f32, f32)) -> IconData {
    #[allow(clippy::cast_precision_loss)]
    let px = size as f32 / BADGE as f32;
    let half = size as f32 / 2.0;
    let center = (half, half);
    // The cube: a hexagon with a "Y" from its front corner.
    let (cx, cy, s) = (cube.0 * px, cube.1 * px, 9.5 * px);
    // Half the line width: 2 px lines at 32 px, 1.2 px at 16 px.
    let line_half = (1.0 * px).max(0.6);
    let k = s * 0.866;
    let hex = [
        (cx, cy - s),
        (cx + k, cy - s / 2.0),
        (cx + k, cy + s / 2.0),
        (cx, cy + s),
        (cx - k, cy + s / 2.0),
        (cx - k, cy - s / 2.0),
    ];
    let mut edges: Vec<((f32, f32), (f32, f32))> =
        (0..6).map(|i| (hex[i], hex[(i + 1) % 6])).collect();
    edges.extend([((cx, cy), hex[1]), ((cx, cy), hex[3]), ((cx, cy), hex[5])]);
    let mark = match kind {
        RunKind::Idle => None,
        RunKind::NeedsYou => Some(Mark::Square),
        RunKind::Quiet => Some(Mark::Ring),
        RunKind::Working | RunKind::Done | RunKind::Error => Some(Mark::Dot),
    };
    let mark_c = (24.5 * px, 24.5 * px);
    let mark_r = 6.5 * px;
    let mut rgba = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            #[allow(clippy::cast_precision_loss)]
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let tile = cover(round_rect_dist(p, center, half, 7.0 * px));
            let mut c = blend([0.0; 4], *theme::PANEL, tile);
            let line = edges
                .iter()
                .map(|(a, b)| seg_dist(p, *a, *b))
                .fold(f32::MAX, f32::min);
            c = blend(c, *theme::TEXT, cover(line - line_half) * tile);
            if let Some(m) = mark {
                let color = state_color(kind);
                let d_circle = ((p.0 - mark_c.0).powi(2) + (p.1 - mark_c.1).powi(2)).sqrt();
                let shape = match m {
                    Mark::Dot | Mark::Ring => d_circle - mark_r,
                    Mark::Square => round_rect_dist(p, mark_c, mark_r - 0.5 * px, 2.5 * px),
                };
                // A panel-coloured moat keeps the mark clear of the cube's lines.
                c = blend(c, *theme::PANEL, cover(shape - 1.5 * px));
                let fill = match m {
                    Mark::Ring => cover(shape.abs() - line_half * 1.25),
                    Mark::Dot | Mark::Square => cover(shape),
                };
                c = blend(c, color, fill);
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba.extend([byte(c[0]), byte(c[1]), byte(c[2]), byte(c[3])]);
        }
    }
    #[allow(clippy::cast_possible_truncation)]
    IconData {
        rgba,
        width: size as u32,
        height: size as u32,
    }
}

#[cfg(test)]
mod app_icons;

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::model::RunStateView;

    fn glance(kind: RunKind, attention: Option<AttentionKind>, since: u64) -> Glance {
        Glance {
            view: RunStateView {
                kind,
                since_ms: since,
                text: String::new(),
                tools: 0,
                failed: 0,
                session: SessionKey::new("s"),
            },
            urgent: 0,
            attention,
            headline: String::new(),
            short: String::new(),
            detail: None,
            timer: None,
            cost: None,
            plan: None,
            running_tool: None,
            took_ms: None,
            settling: false,
            ticking: true,
            project: String::new(),
            sessions: Vec::new(),
        }
    }

    fn permission(since: u64) -> Glance {
        glance(RunKind::NeedsYou, Some(AttentionKind::Permission), since)
    }

    fn done(since: u64, took_ms: u64) -> Glance {
        Glance {
            took_ms: Some(took_ms),
            ..glance(RunKind::Done, None, since)
        }
    }

    const T0: u64 = 1_000_000;

    #[test]
    fn no_ladder_while_working() {
        let mut l = Ladder::default();
        let s = Settings::default();
        let g = glance(RunKind::Working, None, T0);
        for t in [0, 500, 20_000, 60_000] {
            assert_eq!(l.step(&g, T0 + t, false, &s), LadderOut::default());
        }
    }

    #[test]
    fn steps_at_zero_and_twenty_seconds() {
        let mut l = Ladder::default();
        let s = Settings {
            chime: ChimeSetting::Subtle,
            ..Settings::default()
        };
        let g = permission(T0);
        let first = l.step(&g, T0, false, &s);
        assert_eq!(first.attention, Some(UserAttentionType::Informational));
        assert!(!first.beep);
        let (color, alpha) = first.glow.expect("amber glow at once");
        assert_eq!(color, theme::WARN);
        assert!(alpha >= HOLD_ALPHA);
        assert_eq!(first.next_wake_ms, Some(T0 + ANIM_FRAME_MS), "pulsing");
        // The pulses end; the glow holds and the next step is the escalation.
        let held = l.step(&g, T0 + 1_000, false, &s);
        assert_eq!(held.glow, Some((*theme::WARN, HOLD_ALPHA)));
        assert_eq!(held.attention, None, "the flash is requested once");
        assert_eq!(held.next_wake_ms, Some(T0 + CRITICAL_AFTER_MS));
        let critical = l.step(&g, T0 + CRITICAL_AFTER_MS, false, &s);
        assert_eq!(critical.attention, Some(UserAttentionType::Critical));
        assert!(critical.beep, "the chime is on");
        assert_eq!(critical.next_wake_ms, None);
        let after = l.step(&g, T0 + 30_000, false, &s);
        assert_eq!(after.attention, None);
        assert!(!after.beep);
        assert!(after.glow.is_some(), "the glow holds until acknowledged");
    }

    #[test]
    fn no_sound_unless_enabled_and_no_flash_when_focused() {
        let s = Settings {
            chime: ChimeSetting::Off,
            ..Settings::default()
        };
        let mut l = Ladder::default();
        let g = permission(T0);
        let _ = l.step(&g, T0, false, &s);
        let critical = l.step(&g, T0 + CRITICAL_AFTER_MS, false, &s);
        assert_eq!(critical.attention, Some(UserAttentionType::Critical));
        assert!(!critical.beep);

        let mut l = Ladder::default();
        let focused = l.step(&g, T0, true, &s);
        assert_eq!(focused.attention, None);
        assert!(focused.glow.is_some(), "the glow still shows in the window");
        let later = l.step(&g, T0 + CRITICAL_AFTER_MS, false, &s);
        assert_eq!(later.attention, None, "seeing the window stops the flashes");
    }

    #[test]
    fn ack_stops_it_until_the_next_wait() {
        let mut l = Ladder::default();
        let s = Settings::default();
        let g = permission(T0);
        assert!(l.step(&g, T0, false, &s).glow.is_some());
        l.ack();
        assert_eq!(l.step(&g, T0 + 100, false, &s), LadderOut::default());
        assert_eq!(
            l.step(&g, T0 + CRITICAL_AFTER_MS, false, &s),
            LadderOut::default()
        );
        // Working again, then a new permission prompt: a new episode.
        let _ = l.step(
            &glance(RunKind::Working, None, T0 + 25_000),
            T0 + 25_000,
            false,
            &s,
        );
        let again = l.step(&permission(T0 + 26_000), T0 + 26_000, false, &s);
        assert_eq!(again.attention, Some(UserAttentionType::Informational));
    }

    /// A wait that flashed the taskbar and ends unseen (its chat turned off, or answered in the
    /// terminal) stops the flash, which would otherwise last until the window comes forward.
    #[test]
    fn a_wait_ended_unseen_stops_its_flash() {
        let s = Settings::default();
        let idle = |at| glance(RunKind::Idle, None, at);
        let mut l = Ladder::default();
        let _ = l.step(&permission(T0), T0, false, &s);
        let critical = l.step(&permission(T0), T0 + CRITICAL_AFTER_MS, false, &s);
        assert_eq!(critical.attention, Some(UserAttentionType::Critical));
        let gone = l.step(&idle(T0 + 25_000), T0 + 25_000, false, &s);
        assert_eq!(gone.attention, Some(UserAttentionType::Reset));
        assert_eq!(
            l.step(&idle(T0 + 25_000), T0 + 26_000, false, &s),
            LadderOut::default(),
            "stopped once"
        );

        // Ended into another wait: the new flash replaces it.
        let mut l = Ladder::default();
        let _ = l.step(&permission(T0), T0, false, &s);
        let next = l.step(&permission(T0 + 5_000), T0 + 5_000, false, &s);
        assert_eq!(next.attention, Some(UserAttentionType::Informational));

        // Seen (the window came forward, which stops the flash) or never flashed: nothing to stop.
        let mut l = Ladder::default();
        let _ = l.step(&permission(T0), T0, false, &s);
        let _ = l.step(&permission(T0), T0 + 1_000, true, &s);
        assert_eq!(
            l.step(&idle(T0 + 2_000), T0 + 2_000, false, &s).attention,
            None
        );
        let mut l = Ladder::default();
        let _ = l.step(&permission(T0), T0, false, &s);
        assert_eq!(
            l.step(&idle(T0 + 2_000), T0 + 2_000, true, &s).attention,
            None
        );
        let mut l = Ladder::default();
        let _ = l.step(&done(T0, 90_000), T0, false, &s);
        assert_eq!(
            l.step(&idle(T0 + 2_000), T0 + 2_000, false, &s).attention,
            None,
            "a finished turn's flash stays until seen"
        );
    }

    #[test]
    fn dnd_suppresses_everything() {
        let s = Settings {
            dnd: true,
            chime: ChimeSetting::System,
            alert_error: true,
            flash_done_after_s: 0,
            ..Settings::default()
        };
        let mut l = Ladder::default();
        for (g, t) in [
            (permission(T0), T0),
            (permission(T0), T0 + CRITICAL_AFTER_MS),
            (done(T0 + 30_000, 120_000), T0 + 30_000),
            (glance(RunKind::Error, None, T0 + 40_000), T0 + 40_000),
        ] {
            assert_eq!(l.step(&g, t, false, &s), LadderOut::default());
        }
        // Switched on mid-wait: silenced at once.
        let mut l = Ladder::default();
        let on = Settings::default();
        assert!(l.step(&permission(T0), T0, false, &on).glow.is_some());
        let quiet = Settings {
            dnd: true,
            ..Settings::default()
        };
        assert_eq!(
            l.step(&permission(T0), T0 + CRITICAL_AFTER_MS, false, &quiet),
            LadderOut::default()
        );
    }

    #[test]
    fn done_flashes_only_after_long_turns() {
        // `notifications.done` is off by default (0.3); turned on here.
        let s = Settings {
            alert_done: true,
            ..Settings::default()
        };
        assert_eq!(s.flash_done_after_s, 60);
        let mut l = Ladder::default();
        assert_eq!(
            l.step(&done(T0, 30_000), T0, false, &s),
            LadderOut::default(),
            "a 30 s turn finishes quietly"
        );
        let mut l = Ladder::default();
        let flash = l.step(&done(T0, 90_000), T0, false, &s);
        assert_eq!(flash.glow.map(|(c, _)| c), Some(*theme::OK));
        assert_eq!(flash.attention, Some(UserAttentionType::Informational));
        assert!(!flash.beep);
        assert!(flash.next_wake_ms.is_some());
        let over = l.step(&done(T0, 90_000), T0 + FLASH_MS, false, &s);
        assert_eq!(over, LadderOut::default(), "one 600 ms glow");
        // An old finished turn (seen later) does not flash.
        let mut l = Ladder::default();
        assert_eq!(
            l.step(&done(T0, 90_000), T0 + 60_000, false, &s),
            LadderOut::default()
        );
        // Errors only alert when asked to.
        let mut l = Ladder::default();
        let err = glance(RunKind::Error, None, T0);
        assert_eq!(l.step(&err, T0, false, &s), LadderOut::default());
        let s = Settings {
            alert_error: true,
            ..Settings::default()
        };
        let mut l = Ladder::default();
        assert_eq!(
            l.step(&err, T0, false, &s).glow.map(|(c, _)| c),
            Some(*theme::ERR)
        );
    }

    #[test]
    fn next_wake_is_none_when_idle() {
        let mut l = Ladder::default();
        let s = Settings::default();
        assert_eq!(
            l.step(&glance(RunKind::Idle, None, 0), T0, false, &s)
                .next_wake_ms,
            None
        );
        assert_eq!(
            l.step(&glance(RunKind::Idle, None, 0), T0 + 5_000, true, &s),
            LadderOut::default()
        );
    }

    #[test]
    fn reduce_motion_holds_without_pulses() {
        let mut l = Ladder {
            reduce_motion: true,
            ..Ladder::default()
        };
        let s = Settings::default();
        let out = l.step(&permission(T0), T0, true, &s);
        assert_eq!(out.glow, Some((*theme::WARN, HOLD_ALPHA)));
        assert_eq!(out.next_wake_ms, None, "focused and still: no frames");
    }

    #[test]
    fn badge_icons_are_six_distinct_buffers() {
        let icons: Vec<Arc<IconData>> = BADGE_KINDS.iter().map(|k| badge_icon(*k)).collect();
        for icon in &icons {
            assert_eq!((icon.width, icon.height), (32, 32));
            assert_eq!(icon.rgba.len(), 32 * 32 * 4);
        }
        for (i, a) in icons.iter().enumerate() {
            for b in &icons[i + 1..] {
                assert_ne!(a.rgba, b.rgba);
            }
        }
        // Cached: the same buffer every time.
        assert!(Arc::ptr_eq(
            &badge_icon(RunKind::Working),
            &badge_icon(RunKind::Working)
        ));
        // Transparent outside the rounded tile, opaque panel inside.
        let idle = badge_icon(RunKind::Idle);
        assert_eq!(idle.rgba[3], 0, "corner pixel");
        let at = |x: usize, y: usize| &idle.rgba[(y * 32 + x) * 4..(y * 32 + x) * 4 + 4];
        assert_eq!(at(28, 4)[3], 255);
        // The title-bar size is drawn on its own, with the same mark.
        let small = render_badge(RunKind::NeedsYou, SMALL_BADGE);
        assert_eq!((small.width, small.height), (16, 16));
        assert_eq!(small.rgba.len(), 16 * 16 * 4);
        assert_ne!(small.rgba, render_badge(RunKind::Idle, SMALL_BADGE).rgba);
    }

    /// A light/dark switch renders the badges again in the new palette, and the window icon
    /// is set again even though the state did not change.
    #[test]
    fn badges_follow_the_palette() {
        let tile = |icon: &IconData| icon.rgba[(4 * 32 + 28) * 4..(4 * 32 + 28) * 4 + 3].to_vec();
        theme::set_appearance(theme::Mode::Dark, &theme::Overrides::default());
        let dark = badge_icon(RunKind::Working);
        assert_eq!(tile(&dark), theme::DARK.panel.to_array()[..3]);
        let ctx = egui::Context::default();
        let mut icon = WindowIcon::default();
        icon.update(&ctx, None, RunKind::Working);
        let shown = |i: &WindowIcon| i.shown.map(|(k, p)| (k, std::ptr::from_ref(p).addr()));
        let before = shown(&icon);
        icon.update(&ctx, None, RunKind::Working);
        assert_eq!(
            shown(&icon),
            before,
            "same state and palette: nothing to do"
        );

        theme::set_appearance(theme::Mode::Light, &theme::Overrides::default());
        let light = badge_icon(RunKind::Working);
        assert_eq!(tile(&light), theme::LIGHT.panel.to_array()[..3]);
        assert!(Arc::ptr_eq(&light, &badge_icon(RunKind::Working)));
        icon.update(&ctx, None, RunKind::Working);
        assert_eq!(
            shown(&icon),
            Some((RunKind::Working, std::ptr::from_ref(&theme::LIGHT).addr()))
        );
        theme::set_appearance(theme::Mode::System, &theme::Overrides::default());
    }
}
