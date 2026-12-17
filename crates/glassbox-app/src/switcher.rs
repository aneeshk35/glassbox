//! Switching the main view between chats: the keys, a deliberate horizontal swipe over the view,
//! and the short slide that shows which way the view went.
//!
//! The order is the chat strip's (see [`crate::strip::StripState::order`]), so the keys and the
//! swipe go to the chip beside the active one.
//!
//! * Keys (the main window only; a pop-out reads its own window's keys): Ctrl+Tab and
//!   Ctrl+Shift+Tab go to the next and previous chat, Alt+Right and Alt+Left too, and Ctrl+1 to
//!   Ctrl+9 to the first nine (Ctrl+9: the last one).
//! * A swipe: horizontal wheel deltas over the main view (a trackpad, or Shift+wheel) add up
//!   until a gesture is deliberate: more than [`SWIPE_MIN_DX`] across and more than twice as far
//!   across as down. Then it switches once; the gesture ends after [`SWIPE_GAP_S`] without
//!   deltas. Never over a panel that scrolls sideways (code and diffs).
//! * The slide: the view comes in from the side it was swiped to, over [`crate::motion::BASE`];
//!   none with Reduce Motion.

use egui::{Key, Modifiers, Vec2};
use glassbox_core::event::SessionKey;

/// Horizontal travel (points) that makes a swipe deliberate.
pub const SWIPE_MIN_DX: f32 = 120.0;
/// A gesture ends after this long (seconds) without wheel deltas.
pub const SWIPE_GAP_S: f64 = 0.25;
/// How far (points) the view slides in from.
pub const SLIDE_DX: f32 = 36.0;

/// Where to switch to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    /// Next (+1) or previous (-1) chat in the strip's order, wrapping around.
    Step(i32),
    /// The chat at this position (0-based); `usize::MAX` for the last one.
    Nth(usize),
}

/// The chat to switch to from `active` in `order` (`None`: nothing to switch to). With no active
/// chat (every chat at once), the next one is the first and the previous one the last.
pub fn target(order: &[SessionKey], active: Option<&SessionKey>, to: Switch) -> Option<SessionKey> {
    if order.is_empty() {
        return None;
    }
    let n = order.len();
    let at = active.and_then(|a| order.iter().position(|k| k == a));
    let i = match to {
        Switch::Nth(usize::MAX) => n - 1,
        Switch::Nth(i) if i < n => i,
        Switch::Nth(_) => return None,
        Switch::Step(step) => {
            let step = step.signum();
            match at {
                None if step >= 0 => 0,
                None => n - 1,
                Some(i) => {
                    // A step of ±1 around `n` chats: `n - 1` back is one forward.
                    let back = usize::from(step < 0) * (n - 1);
                    let fwd = usize::from(step > 0);
                    (i + fwd + back) % n
                }
            }
        }
    };
    let k = &order[i];
    (Some(k) != active).then(|| k.clone())
}

/// The switch keys pressed this frame in the main window, consumed. `blocked` (a dialog, a
/// popup or a text field owns the keys) takes none.
pub fn keys(ctx: &egui::Context, blocked: bool) -> Option<Switch> {
    if blocked {
        return None;
    }
    ctx.input_mut(|i| {
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        if i.consume_key(ctrl_shift, Key::Tab) {
            return Some(Switch::Step(-1));
        }
        if i.consume_key(Modifiers::CTRL, Key::Tab) {
            return Some(Switch::Step(1));
        }
        if i.consume_key(Modifiers::ALT, Key::ArrowRight) {
            return Some(Switch::Step(1));
        }
        if i.consume_key(Modifiers::ALT, Key::ArrowLeft) {
            return Some(Switch::Step(-1));
        }
        const DIGITS: [Key; 9] = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        for (n, key) in DIGITS.into_iter().enumerate() {
            if i.consume_key(Modifiers::CTRL, key) {
                return Some(Switch::Nth(if n == 8 { usize::MAX } else { n }));
            }
        }
        None
    })
}

/// A horizontal swipe in progress over the main view (see the module docs).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Swipe {
    /// Travel so far in this gesture.
    acc: Vec2,
    /// When its last delta came (egui input time, seconds).
    last_s: f64,
    /// It switched already: the rest of the gesture does nothing.
    fired: bool,
}

impl Swipe {
    /// Takes this frame's wheel travel `delta` (content movement, points: negative x is a swipe
    /// to the left) at time `t`; returns the step once per deliberate gesture: +1 (next) for a
    /// swipe to the left, -1 for one to the right.
    pub fn feed(&mut self, t: f64, delta: Vec2) -> Option<i32> {
        if delta == Vec2::ZERO {
            return None;
        }
        if t - self.last_s > SWIPE_GAP_S {
            *self = Swipe::default();
        }
        self.last_s = t;
        self.acc += delta;
        if self.fired {
            return None;
        }
        let (dx, dy) = (self.acc.x.abs(), self.acc.y.abs());
        if dx > SWIPE_MIN_DX && dx > 2.0 * dy {
            self.fired = true;
            return Some(if self.acc.x < 0.0 { 1 } else { -1 });
        }
        None
    }
}

/// This frame's wheel travel (points, content movement) from the raw wheel events, the way egui
/// reads them: Shift turns a vertical wheel sideways; Ctrl (zoom) counts for nothing. A line is
/// `line` points.
pub fn wheel_delta(i: &egui::InputState, line: f32) -> Vec2 {
    let mut sum = Vec2::ZERO;
    for e in &i.events {
        let egui::Event::MouseWheel {
            unit,
            delta,
            modifiers,
            ..
        } = e
        else {
            continue;
        };
        if modifiers.ctrl || modifiers.command {
            continue;
        }
        let mut d = match unit {
            egui::MouseWheelUnit::Point => *delta,
            egui::MouseWheelUnit::Line => *delta * line,
            egui::MouseWheelUnit::Page => *delta * i.content_rect().height(),
        };
        if modifiers.shift {
            d = egui::vec2(d.x + d.y, 0.0);
        }
        sum += d;
    }
    sum
}

/// The slide of the main view after a switch: from which side, since when.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slide {
    /// +1: the view comes in from the right (the next chat), -1 from the left.
    pub dir: f32,
    /// egui input time (seconds) it started at.
    pub start_s: f64,
}

impl Slide {
    /// The view's horizontal offset and opacity at `t` (seconds), or `None` once it landed.
    pub fn at(&self, t: f64) -> Option<(f32, f32)> {
        let dur = crate::motion::BASE.as_secs_f64();
        let elapsed = t - self.start_s;
        if elapsed >= dur - 1e-6 {
            return None;
        }
        let p = (elapsed / dur).clamp(0.0, 1.0);
        #[allow(clippy::cast_possible_truncation)]
        let e = crate::motion::ease_out_cubic(p as f32);
        Some((self.dir * SLIDE_DX * (1.0 - e), 0.4 + 0.6 * e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(n: usize) -> Vec<SessionKey> {
        (0..n).map(|i| SessionKey::new(format!("c{i}"))).collect()
    }

    #[test]
    fn steps_wrap_and_digits_pick() {
        let order = keys(3);
        let k = |i: usize| order[i].clone();
        assert_eq!(target(&order, Some(&k(0)), Switch::Step(1)), Some(k(1)));
        assert_eq!(target(&order, Some(&k(2)), Switch::Step(1)), Some(k(0)));
        assert_eq!(target(&order, Some(&k(0)), Switch::Step(-1)), Some(k(2)));
        assert_eq!(target(&order, None, Switch::Step(1)), Some(k(0)));
        assert_eq!(target(&order, None, Switch::Step(-1)), Some(k(2)));
        assert_eq!(target(&order, Some(&k(0)), Switch::Nth(1)), Some(k(1)));
        assert_eq!(
            target(&order, Some(&k(0)), Switch::Nth(usize::MAX)),
            Some(k(2))
        );
        assert_eq!(target(&order, Some(&k(0)), Switch::Nth(5)), None);
        assert_eq!(
            target(&order, Some(&k(1)), Switch::Nth(1)),
            None,
            "already there"
        );
        let one = keys(1);
        assert_eq!(target(&one, Some(&one[0]), Switch::Step(1)), None);
        assert_eq!(target(&[], None, Switch::Step(1)), None);
    }

    #[test]
    fn a_swipe_switches_once_per_gesture() {
        let mut s = Swipe::default();
        let mut t = 10.0;
        let mut fired = Vec::new();
        // 20 frames of a swipe to the left, 15 points each: one switch, to the next chat.
        for _ in 0..20 {
            t += 0.016;
            fired.extend(s.feed(t, Vec2::new(-15.0, 2.0)));
        }
        assert_eq!(fired, vec![1]);
        // A pause ends the gesture; a swipe to the right goes back.
        t += 0.4;
        for _ in 0..20 {
            t += 0.016;
            fired.extend(s.feed(t, Vec2::new(15.0, 0.0)));
        }
        assert_eq!(fired, vec![1, -1]);
    }

    #[test]
    fn scrolling_down_or_a_short_nudge_is_no_swipe() {
        let mut s = Swipe::default();
        let mut t = 0.0;
        for _ in 0..30 {
            t += 0.016;
            assert_eq!(s.feed(t, Vec2::new(-6.0, -40.0)), None, "mostly vertical");
        }
        let mut s = Swipe::default();
        for _ in 0..7 {
            t += 0.016;
            assert_eq!(s.feed(t, Vec2::new(-15.0, 0.0)), None, "105 points only");
        }
        // Slow travel with gaps never adds up.
        let mut s = Swipe::default();
        for _ in 0..10 {
            t += 0.3;
            assert_eq!(s.feed(t, Vec2::new(-60.0, 0.0)), None);
        }
    }

    #[test]
    fn the_slide_lands() {
        let s = Slide {
            dir: 1.0,
            start_s: 1.0,
        };
        let (dx, a) = s.at(1.0).expect("starts");
        assert!((dx - SLIDE_DX).abs() < 1e-3 && a < 0.5);
        let (dx, _) = s.at(1.09).expect("moving");
        assert!(dx > 0.0 && dx < SLIDE_DX);
        assert_eq!(s.at(1.0 + crate::motion::BASE.as_secs_f64()), None);
    }
}
