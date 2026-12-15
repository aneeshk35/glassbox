//! Typing animation maths for the code panel.
//!
//! When the focused file gets a new revision, the changed region (from the start of the first
//! changed line to the end of the last) is revealed character by character with a block cursor at
//! the reveal head. The rate is chosen so the whole region finishes within [`MAX_DURATION_S`], but
//! never slower than [`MIN_CHARS_PER_FRAME`] characters per 60 Hz frame. Files larger than
//! [`INSTANT_BYTES`] are shown instantly.

/// Longest an animation may run, in seconds.
pub const MAX_DURATION_S: f64 = 1.2;
/// Minimum reveal speed, in characters per frame at 60 fps.
pub const MIN_CHARS_PER_FRAME: f64 = 30.0;
/// Reference frame rate for [`MIN_CHARS_PER_FRAME`].
pub const REFERENCE_FPS: f64 = 60.0;
/// Files larger than this are never animated.
pub const INSTANT_BYTES: usize = 200 * 1024;

/// Reveal rate in characters per second for a region of `total_chars` characters.
pub fn chars_per_second(total_chars: usize) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let total = total_chars as f64;
    (MIN_CHARS_PER_FRAME * REFERENCE_FPS).max(total / MAX_DURATION_S)
}

/// Characters revealed after `elapsed_s` seconds (clamped to `0..=total_chars`).
pub fn revealed_chars(total_chars: usize, elapsed_s: f64) -> usize {
    if !elapsed_s.is_finite() || elapsed_s <= 0.0 {
        return 0;
    }
    let n = (elapsed_s * chars_per_second(total_chars)).floor();
    #[allow(clippy::cast_precision_loss)]
    if n >= total_chars as f64 {
        total_chars
    } else {
        // 0 <= n < total_chars, so the cast is exact.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let r = n as usize;
        r
    }
}

/// Byte range `[start, end)` covering 1-based inclusive lines `first..=last` of `content`,
/// including the trailing newline of `last` when present. Out-of-range lines are clamped; returns
/// `None` when `first` is beyond the end of the content.
pub fn line_byte_range(content: &str, first: usize, last: usize) -> Option<(usize, usize)> {
    let first = first.max(1);
    let last = last.max(first);
    let mut line = 1usize;
    let mut start = if first == 1 { Some(0) } else { None };
    for (i, b) in content.bytes().enumerate() {
        if b == b'\n' {
            if line == last {
                return start.map(|s| (s, i + 1));
            }
            line += 1;
            if line == first {
                start = Some(i + 1);
            }
        }
    }
    let s = start?;
    (s <= content.len()).then_some((s, content.len()))
}

/// A running typing animation for one file revision.
#[derive(Clone, Debug, PartialEq)]
pub struct TypingAnim {
    /// File being animated.
    pub path: String,
    /// Revision being animated.
    pub revision: u64,
    /// Start of the revealed region (byte offset).
    pub start_byte: usize,
    /// End of the revealed region (byte offset, exclusive).
    pub end_byte: usize,
    /// Characters in the region.
    pub total_chars: usize,
    /// Animation start time, seconds (egui input time).
    pub started_s: f64,
}

impl TypingAnim {
    /// Starts an animation for `content` (the new revision) or returns `None` when it should be
    /// shown instantly (too large, empty region).
    pub fn start(
        path: &str,
        revision: u64,
        content: &str,
        changed_lines: Option<(usize, usize)>,
        now_s: f64,
    ) -> Option<TypingAnim> {
        if content.len() > INSTANT_BYTES || content.is_empty() {
            return None;
        }
        let (start_byte, end_byte) = match changed_lines {
            Some((a, b)) => line_byte_range(content, a, b)?,
            None => (0, content.len()),
        };
        let region = content.get(start_byte..end_byte)?;
        let total_chars = region.chars().count();
        if total_chars == 0 {
            return None;
        }
        Some(TypingAnim {
            path: path.to_string(),
            revision,
            start_byte,
            end_byte,
            total_chars,
            started_s: now_s,
        })
    }

    /// Characters revealed at `now_s`.
    pub fn revealed(&self, now_s: f64) -> usize {
        revealed_chars(self.total_chars, now_s - self.started_s)
    }

    /// True once everything is revealed.
    pub fn finished(&self, now_s: f64) -> bool {
        self.revealed(now_s) >= self.total_chars
    }

    /// Byte offset of the reveal head in `content`, or `None` when finished (or when `content` no
    /// longer matches the animated region).
    pub fn head_byte(&self, content: &str, now_s: f64) -> Option<usize> {
        let n = self.revealed(now_s);
        if n >= self.total_chars {
            return None;
        }
        let region = content.get(self.start_byte..self.end_byte)?;
        let offset = region
            .char_indices()
            .nth(n)
            .map_or(region.len(), |(i, _)| i);
        Some(self.start_byte + offset)
    }

    /// How much of the line spanning bytes `[line_start, line_end)` is visible when the head is at
    /// `head`: `None` = all of it, `Some(k)` = only the first `k` bytes (0 = hidden).
    pub fn visible_prefix(&self, head: usize, line_start: usize, line_end: usize) -> Option<usize> {
        if line_end <= head || line_start >= self.end_byte {
            None
        } else if line_start >= head {
            Some(0)
        } else {
            Some(head - line_start)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_respects_minimum_and_duration() {
        // Small region: the minimum rate (30 chars/frame at 60 fps) dominates.
        assert!((chars_per_second(100) - 1800.0).abs() < 1e-9);
        // Large region: finishes in exactly MAX_DURATION_S.
        let total: usize = 100_000;
        let rate = chars_per_second(total);
        assert!((100_000.0 / rate - MAX_DURATION_S).abs() < 1e-9);
        assert_eq!(revealed_chars(total, MAX_DURATION_S), total);
        assert!(revealed_chars(total, MAX_DURATION_S / 2.0) < total);
    }

    #[test]
    fn revealed_is_clamped() {
        assert_eq!(revealed_chars(10, -1.0), 0);
        assert_eq!(revealed_chars(10, f64::NAN), 0);
        assert_eq!(revealed_chars(10, 100.0), 10);
        // One 60 Hz frame reveals at least 30 characters.
        assert!(revealed_chars(1000, 1.0 / 60.0) >= 29);
    }

    #[test]
    fn line_ranges() {
        let s = "ab\ncd\nef";
        assert_eq!(line_byte_range(s, 1, 1), Some((0, 3)));
        assert_eq!(line_byte_range(s, 2, 2), Some((3, 6)));
        assert_eq!(line_byte_range(s, 3, 3), Some((6, 8)));
        assert_eq!(line_byte_range(s, 2, 9), Some((3, 8)));
        assert_eq!(line_byte_range(s, 9, 9), None);
        assert_eq!(line_byte_range("", 1, 1), Some((0, 0)));
    }

    #[test]
    fn animation_progression() {
        let content = "line one\nline two\nline three\n";
        let anim = TypingAnim::start("f", 2, content, Some((2, 2)), 10.0).unwrap();
        assert_eq!((anim.start_byte, anim.end_byte), (9, 18));
        assert_eq!(anim.total_chars, 9);
        assert_eq!(anim.head_byte(content, 10.0), Some(9));
        assert!(anim.finished(11.0));
        assert_eq!(anim.head_byte(content, 11.0), None);
        // Head inside line 2 at byte 12: line 1 fully visible, line 2 partially, line 3 visible.
        assert_eq!(anim.visible_prefix(12, 0, 8), None);
        assert_eq!(anim.visible_prefix(12, 9, 17), Some(3));
        assert_eq!(anim.visible_prefix(12, 18, 28), None);
        // Head at the start of the region hides the whole line.
        assert_eq!(anim.visible_prefix(9, 9, 17), Some(0));
    }

    #[test]
    fn multibyte_heads_are_char_boundaries() {
        let content = "héllo wörld ✓✓✓\n";
        let anim = TypingAnim::start("f", 1, content, None, 0.0).unwrap();
        for i in 0..200 {
            let t = f64::from(i) / 20_000.0;
            if let Some(h) = anim.head_byte(content, t) {
                assert!(content.is_char_boundary(h));
            }
        }
    }

    #[test]
    fn instant_cases() {
        assert!(TypingAnim::start("f", 1, "", None, 0.0).is_none());
        let big = "x".repeat(INSTANT_BYTES + 1);
        assert!(TypingAnim::start("f", 1, &big, None, 0.0).is_none());
        assert!(TypingAnim::start("f", 1, "abc", Some((5, 6)), 0.0).is_none());
    }
}
