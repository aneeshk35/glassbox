//! Motion: duration and easing tokens, the frame-budget animation clock and Reduce Motion.
//!
//! Nothing in the UI calls `request_repaint` for an animation. Each animation states when it next
//! needs a frame with [`AnimClock::want`]; the clock keeps only the earliest deadline, rounds it
//! up to the frame cap of its [`Class`] and makes one `request_repaint_after` per frame
//! ([`AnimClock::flush`]). A model with nothing moving therefore costs no frames at all. Eased
//! toggles use [`animate_bool`] / [`animate_unit`] in place of egui's `animate_*`, which would
//! ask egui for repaints behind the clock's back.

use std::time::{Duration, Instant};

use crate::actions::UiAction;
use crate::settings::Density;

/// Hover and press feedback (also egui's own widget animation time).
pub const FAST: Duration = Duration::from_millis(120);
/// Rows, tabs and toasts arriving.
pub const BASE: Duration = Duration::from_millis(180);
/// Sheets, collapses and the HUD expanding.
#[allow(
    dead_code,
    reason = "design token for the sheets and HUD of later features"
)]
pub const SLOW: Duration = Duration::from_millis(280);
/// The wash on a freshly landed feed row.
#[allow(
    dead_code,
    reason = "design token for the feed row landing wash of a later feature"
)]
pub const AFTERGLOW: Duration = Duration::from_millis(1200);
/// The tint on lines the code panel just changed.
#[allow(
    dead_code,
    reason = "design token for the code afterglow of a later feature"
)]
pub const CODE_AFTERGLOW: Duration = Duration::from_millis(3500);
/// One attention pulse; pulses run [`PULSE_CYCLES`] times, then hold steady.
pub const PULSE_PERIOD: Duration = Duration::from_millis(600);
/// How many times an attention pulse repeats before it holds steady.
pub const PULSE_CYCLES: u32 = 3;
/// How long a notice lives (status bar text and toasts).
pub const NOTICE_TTL: Duration = Duration::from_secs(8);
/// A toast's fade-out at the end of its life.
pub const TOAST_FADE: Duration = Duration::from_millis(600);

/// Deceleration for arrivals: fast start, gentle landing. `t` is clamped to 0..=1.
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// The standard curve for state changes, (0.2, 0, 0, 1) approximated as a smoothstep. `t` is
/// clamped to 0..=1.
pub fn standard(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How long an attention pulse runs in all ([`PULSE_CYCLES`] times [`PULSE_PERIOD`]).
pub const PULSE_TOTAL: Duration = PULSE_PERIOD.saturating_mul(PULSE_CYCLES);

/// Phase (0..1) of an attention pulse `age` after it started, or `None` once its
/// [`PULSE_CYCLES`] are over and the pulse holds steady.
pub fn pulse_phase(age: Duration) -> Option<f32> {
    if age >= PULSE_TOTAL {
        return None;
    }
    let period = PULSE_PERIOD.as_millis();
    let age = age.as_millis();
    #[allow(clippy::cast_precision_loss)]
    let phase = (age % period) as f32 / period as f32;
    Some(phase)
}

/// What an animation frame is for; each class has a frame-rate cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Code typing out (16 ms).
    Typing,
    /// Something arriving or moving into place (16 ms; arrivals last at most [`BASE`]).
    Arrival,
    /// Spinners and pulses (100 ms, 10 fps).
    Indicator,
    /// Fades and washes (66 ms, 15 fps).
    Afterglow,
    /// A look's living motion while the agent works (50 ms, 20 fps).
    Flow,
    /// Ticking clocks (once a second, aligned to the wall-clock second).
    Ticker,
}

impl Class {
    /// Shortest time between two frames this class may cause.
    pub fn period(self) -> Duration {
        Duration::from_millis(match self {
            Class::Typing | Class::Arrival => 16,
            Class::Indicator => 100,
            Class::Afterglow => 66,
            Class::Flow => 50,
            Class::Ticker => 1000,
        })
    }

    /// Name for the debug overlay.
    pub fn label(self) -> &'static str {
        match self {
            Class::Typing => "typing",
            Class::Arrival => "arrival",
            Class::Indicator => "indicator",
            Class::Afterglow => "afterglow",
            Class::Flow => "flow",
            Class::Ticker => "ticker",
        }
    }
}

/// A frame woken this close to the deadline still counts as woken by it.
const WAKE_SLACK: Duration = Duration::from_millis(4);

/// The single source of animation frames: collects the earliest wanted deadline of a frame and
/// hands it to egui once.
#[derive(Debug)]
pub struct AnimClock {
    /// Earliest deadline wanted this frame (already capped) and the class that wants it.
    next: Option<(Instant, Class)>,
    /// The class whose deadline woke the current frame (`None`: input or events woke it).
    woke_by: Option<Class>,
    /// Start of the current frame.
    now: Instant,
    /// Wall clock (Unix ms) at `now`, for aligning [`Class::Ticker`].
    now_ms: u64,
    /// The deadline already handed to egui this frame.
    requested: Option<Instant>,
}

impl AnimClock {
    /// A clock whose first frame starts at `now` (`now_ms` on the wall clock).
    pub fn new(now: Instant, now_ms: u64) -> AnimClock {
        AnimClock {
            next: None,
            woke_by: None,
            now,
            now_ms,
            requested: None,
        }
    }

    /// Starts a frame: notes which deadline (if any) woke it and forgets all wants, which every
    /// animation re-states while it draws.
    pub fn begin_frame(&mut self, now: Instant, now_ms: u64) {
        self.woke_by = match self.next {
            Some((at, class)) if at <= now + WAKE_SLACK => Some(class),
            _ => None,
        };
        self.next = None;
        self.requested = None;
        self.now = now;
        self.now_ms = now_ms;
    }

    /// Start of the current frame.
    pub fn now(&self) -> Instant {
        self.now
    }

    /// Asks for a frame at `at` (rounded up to the class's frame cap).
    pub fn want(&mut self, at: Instant, class: Class) {
        let at = self.capped(at, class);
        if self.next.is_none_or(|(next, _)| at < next) {
            self.next = Some((at, class));
        }
    }

    /// Asks for a frame `d` after the start of this frame (rounded up to the class's cap).
    pub fn want_in(&mut self, d: Duration, class: Class) {
        self.want(self.now + d, class);
    }

    /// `at`, no sooner than one class period after this frame started. Ticks instead land on the
    /// first whole wall-clock second after this frame and not before `at`, so a ticking clock
    /// changes its digits exactly once per frame.
    fn capped(&self, at: Instant, class: Class) -> Instant {
        if class != Class::Ticker {
            return at.max(self.now + class.period());
        }
        let ahead = at.saturating_duration_since(self.now).as_millis();
        let at_ms = self
            .now_ms
            .saturating_add(u64::try_from(ahead).unwrap_or(u64::MAX));
        let aligned = at_ms
            .max(self.now_ms.saturating_add(1))
            .div_ceil(1000)
            .saturating_mul(1000);
        self.now + Duration::from_millis(aligned.saturating_sub(self.now_ms))
    }

    /// The deadline wanted so far this frame, and its class.
    pub fn pending(&self) -> Option<(Instant, Class)> {
        self.next
    }

    /// The class whose deadline woke this frame (`None`: input, events or egui woke it).
    pub fn woke_by(&self) -> Option<Class> {
        self.woke_by
    }

    /// Hands the earliest deadline to egui. Call at the end of the frame; calling it again only
    /// requests anything if an earlier deadline was wanted since.
    pub fn flush(&mut self, ctx: &egui::Context) {
        let Some((at, _)) = self.next else { return };
        if self.requested.is_some_and(|r| r <= at) {
            return;
        }
        ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
        self.requested = Some(at);
    }
}

/// A 0..=1 value moving to its target at a steady speed, kept in egui's memory by
/// [`animate_bool`] and [`animate_unit`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tween {
    /// The value when it last set off.
    from: f32,
    /// Where it is going.
    to: f32,
    /// When it set off (egui input time, seconds).
    start: f64,
}

impl Tween {
    /// The value at `now`, covering the whole 0..=1 range in `secs`.
    fn at(&self, now: f64, secs: f32) -> f32 {
        if secs <= 0.0 {
            return self.to;
        }
        // Display precision: f32 is plenty for a 0..=1 fraction.
        #[allow(clippy::cast_possible_truncation)]
        let moved = ((now - self.start).max(0.0) / f64::from(secs)) as f32;
        if self.to >= self.from {
            (self.from + moved).min(self.to)
        } else {
            (self.from - moved).max(self.to)
        }
    }

    /// The tween after a frame at `now` that wants `target`, and its value then. A first sight
    /// starts at the target; a new target sets off from where the value is.
    fn step(prev: Option<Tween>, target: f32, now: f64, secs: f32) -> (Tween, f32) {
        match prev {
            None => {
                let t = Tween {
                    from: target,
                    to: target,
                    start: now,
                };
                (t, target)
            }
            Some(p) if p.to == target => (p, p.at(now, secs)),
            Some(p) => {
                let t = Tween {
                    from: p.at(now, secs),
                    to: target,
                    start: now,
                };
                (t, t.at(now, secs))
            }
        }
    }
}

/// Moves the value kept under `id` towards `target` (in 0..=1), crossing the whole range in
/// `secs` (0 jumps: Reduce Motion), and returns it; the caller asks for the next frame while it
/// is not there yet (see [`animate_unit`]). The first call for an `id` returns `target`.
pub fn tween_unit(ctx: &egui::Context, id: egui::Id, target: f32, secs: f32) -> f32 {
    let now = ctx.input(|i| i.time);
    ctx.data_mut(|d| {
        let prev = d.get_temp::<Tween>(id);
        let (t, v) = Tween::step(prev, target, now, secs);
        if prev != Some(t) {
            d.insert_temp(id, t);
        }
        v
    })
}

/// [`tween_unit`], asking `clock` for the next frame ([`Class::Arrival`]) while the value moves:
/// the AnimClock's stand-in for egui's `animate_value_with_time`, which asks egui for repaints
/// itself.
pub fn animate_unit(
    ctx: &egui::Context,
    clock: &mut AnimClock,
    id: egui::Id,
    target: f32,
    secs: f32,
) -> f32 {
    let v = tween_unit(ctx, id, target, secs);
    if v != target {
        clock.want_in(Duration::ZERO, Class::Arrival);
    }
    v
}

/// [`animate_unit`] towards 1 when `on`, else 0: the AnimClock's stand-in for egui's
/// `animate_bool_with_time`.
pub fn animate_bool(
    ctx: &egui::Context,
    clock: &mut AnimClock,
    id: egui::Id,
    on: bool,
    secs: f32,
) -> f32 {
    animate_unit(ctx, clock, id, if on { 1.0 } else { 0.0 }, secs)
}

/// Per-frame context handed to every panel: time, the animation clock, motion and display
/// preferences, the selection, and the deferred action queue.
pub struct FrameCtx<'a> {
    /// Wall clock, Unix ms.
    pub now_ms: u64,
    /// egui's input time, seconds (drives spinners and typing).
    pub time_s: f64,
    /// The frame's animation clock.
    pub clock: &'a mut AnimClock,
    /// Reduce Motion is on: no slides, pulses or typing; short fades only.
    pub reduce_motion: bool,
    /// When the app last received an event (arrival time, not the producer's timestamp).
    pub last_event_at: Option<Instant>,
    /// Row density.
    #[allow(dead_code, reason = "read by the feed of a later feature")]
    pub density: Density,
    /// Panel opacity (below 1 in see-through HUD mode).
    pub opacity: f32,
    /// The selected tool call id.
    #[allow(dead_code, reason = "read by the inspector of a later feature")]
    pub selected: Option<&'a str>,
    /// Requests applied after the frame is drawn.
    pub actions: &'a mut Vec<UiAction>,
}

/// Whether Windows asks for reduced motion ("Animation effects" off), re-read at most every
/// 30 seconds.
#[derive(Debug, Default)]
pub struct OsMotionPref {
    reduced: bool,
    read_at: Option<Instant>,
}

impl OsMotionPref {
    /// How often the OS setting is re-read.
    const REFRESH: Duration = Duration::from_secs(30);

    /// The OS preference, re-reading it when the cached value is older than 30 seconds.
    pub fn reduced(&mut self, now: Instant) -> bool {
        if self
            .read_at
            .is_none_or(|t| now.saturating_duration_since(t) >= Self::REFRESH)
        {
            self.reduced = reduce_motion_os();
            self.read_at = Some(now);
        }
        self.reduced
    }
}

/// True when the OS asks apps to reduce motion. On Windows this is "Show animations in Windows"
/// (`SPI_GETCLIENTAREAANIMATION`) being off; elsewhere it is never set.
pub fn reduce_motion_os() -> bool {
    imp::reduce_motion_os()
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };

    pub fn reduce_motion_os() -> bool {
        let mut enabled: windows_sys::core::BOOL = 1;
        // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL through `pvparam`, which points at a
        // live, correctly typed local; no other memory is touched.
        let ok = unsafe {
            SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0)
        };
        ok != 0 && enabled == 0
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn reduce_motion_os() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock() -> (AnimClock, Instant) {
        let now = Instant::now();
        // 250 ms past a wall-clock second.
        (AnimClock::new(now, 1_700_000_000_250), now)
    }

    #[test]
    fn tweens_move_at_a_steady_speed_and_turn_back_from_where_they_are() {
        // First sight: at the target, nothing moves.
        let (t, v) = Tween::step(None, 1.0, 10.0, 0.2);
        assert!((v - 1.0).abs() < f32::EPSILON);
        let (t, v) = Tween::step(Some(t), 1.0, 10.5, 0.2);
        assert!((v - 1.0).abs() < f32::EPSILON);
        // Off: sets off from 1 and takes the whole 0.2 s.
        let (t, v) = Tween::step(Some(t), 0.0, 11.0, 0.2);
        assert!((v - 1.0).abs() < 1e-6);
        let (t, v) = Tween::step(Some(t), 0.0, 11.05, 0.2);
        assert!((v - 0.75).abs() < 1e-3, "{v}");
        // Back on halfway: from 0.5 up again, at the same speed (0.1 s left to go).
        let (t, v) = Tween::step(Some(t), 1.0, 11.1, 0.2);
        assert!((v - 0.5).abs() < 1e-3, "{v}");
        let (t, v) = Tween::step(Some(t), 1.0, 11.15, 0.2);
        assert!((v - 0.75).abs() < 1e-3, "{v}");
        let (_, v) = Tween::step(Some(t), 1.0, 11.2, 0.2);
        assert!((v - 1.0).abs() < f32::EPSILON);
        // No time (Reduce Motion): it jumps.
        let (t, _) = Tween::step(None, 0.0, 1.0, 0.0);
        let (_, v) = Tween::step(Some(t), 1.0, 1.0, 0.0);
        assert!((v - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn animate_bool_asks_the_clock_for_frames_only_while_it_moves() {
        let ctx = egui::Context::default();
        let (mut c, _) = clock();
        let id = egui::Id::unique("tween");
        assert!((animate_bool(&ctx, &mut c, id, false, 0.2) - 0.0).abs() < f32::EPSILON);
        assert_eq!(c.pending(), None, "at rest: no frames");
        let v = animate_bool(&ctx, &mut c, id, true, 0.2);
        assert!(v < 1.0);
        assert_eq!(c.pending().map(|(_, k)| k), Some(Class::Arrival));
        // Reduce Motion: there at once, no frame.
        let (mut c, _) = clock();
        let id = egui::Id::unique("tween_reduced");
        animate_bool(&ctx, &mut c, id, false, 0.0);
        let v = animate_bool(&ctx, &mut c, id, true, 0.0);
        assert!((v - 1.0).abs() < f32::EPSILON);
        assert_eq!(c.pending(), None);
    }

    #[test]
    fn want_keeps_the_earliest_deadline() {
        let (mut c, now) = clock();
        assert_eq!(c.pending(), None);
        c.want_in(Duration::from_secs(3), Class::Afterglow);
        c.want_in(Duration::from_millis(500), Class::Indicator);
        c.want_in(Duration::from_secs(2), Class::Typing);
        assert_eq!(
            c.pending(),
            Some((now + Duration::from_millis(500), Class::Indicator))
        );
        let ctx = egui::Context::default();
        c.flush(&ctx);
        c.flush(&ctx);
        assert!(c.requested.is_some());
        // A later want does not replace an earlier deadline.
        c.want_in(Duration::from_secs(1), Class::Typing);
        assert_eq!(c.pending().map(|(_, k)| k), Some(Class::Indicator));
    }

    #[test]
    fn classes_cap_the_frame_rate() {
        let (mut c, now) = clock();
        c.want_in(Duration::ZERO, Class::Indicator);
        let (at, _) = c.pending().expect("wanted");
        assert!(at - now >= Duration::from_millis(100));

        let (mut c, now) = clock();
        c.want_in(Duration::ZERO, Class::Typing);
        assert_eq!(
            c.pending(),
            Some((now + Duration::from_millis(16), Class::Typing))
        );

        // Ticks land on the next whole second: 250 ms into a second, the next one is 750 ms away.
        let (mut c, now) = clock();
        c.want_in(Duration::ZERO, Class::Ticker);
        assert_eq!(
            c.pending(),
            Some((now + Duration::from_millis(750), Class::Ticker))
        );
        let (mut c, now) = clock();
        c.want_in(Duration::from_millis(1800), Class::Ticker);
        assert_eq!(
            c.pending().map(|(at, _)| at - now),
            Some(Duration::from_millis(2750)),
            "never before the wanted time"
        );
        // Exactly on a boundary, the next tick is a whole second away.
        let mut c = AnimClock::new(now, 1_700_000_001_000);
        c.want_in(Duration::ZERO, Class::Ticker);
        assert_eq!(
            c.pending().map(|(at, _)| at - now),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn begin_frame_reports_what_woke_it() {
        let (mut c, now) = clock();
        c.want_in(Duration::ZERO, Class::Indicator);
        c.begin_frame(now + Duration::from_millis(100), 0);
        assert_eq!(c.woke_by(), Some(Class::Indicator));
        assert_eq!(c.pending(), None, "wants are per frame");
        c.begin_frame(now + Duration::from_millis(150), 0);
        assert_eq!(c.woke_by(), None);
    }

    #[test]
    fn easings_and_pulses() {
        assert!(ease_out_cubic(0.0).abs() < f32::EPSILON);
        assert!((ease_out_cubic(1.0) - 1.0).abs() < f32::EPSILON);
        assert!(ease_out_cubic(0.5) > 0.5, "decelerates");
        assert!((standard(0.5) - 0.5).abs() < 1e-6);
        assert!((standard(2.0) - 1.0).abs() < f32::EPSILON);
        assert_eq!(pulse_phase(Duration::ZERO), Some(0.0));
        assert_eq!(pulse_phase(Duration::from_millis(900)), Some(0.5));
        assert_eq!(
            pulse_phase(Duration::from_millis(1800)),
            None,
            "3 cycles, then steady"
        );
    }
}
