//! Per-file line index + highlighter state cache for the code panel.
//!
//! The code panel renders only the visible rows ([`egui::ScrollArea::show_rows`]), so spans are
//! computed lazily per visible line. What must be known for *every* line is where it starts (for
//! random access) and the [`LineState`] at its start (block comments and multi-line strings carry
//! across lines). Both are cached per file revision and updated incrementally: unchanged leading
//! lines keep their states, and re-highlighting stops as soon as the state converges with the old
//! state in the unchanged tail.
//!
//! A line is highlighted once per frame; [`clip_spans`] cuts its spans to a byte range, so the
//! code panel can colour a typing tail character by character without highlighting it again.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use glassbox_core::highlight::{LineState, Span, TokenKind, highlight_line};

/// Lines longer than this (in bytes) are not highlighted (minified files); they render plain.
pub const MAX_HIGHLIGHT_LINE_BYTES: usize = 4096;

/// Cached line index for one file revision.
#[derive(Clone, Debug, Default)]
pub struct LineIndex {
    /// Revision this index was built for.
    pub revision: u64,
    /// Language used for highlighting.
    pub language: String,
    /// Byte offset of each line start (always at least one entry).
    starts: Vec<usize>,
    /// Hash of each line's text, for incremental updates.
    hashes: Vec<u64>,
    /// Highlighter state at the start of each line, plus one entry for the end of the file.
    states: Vec<LineState>,
    /// Total content length the index was built for.
    len: usize,
}

fn hash_line(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn line_starts(content: &str) -> Vec<usize> {
    let mut v = Vec::with_capacity(content.len() / 32 + 1);
    v.push(0);
    v.extend(
        content
            .bytes()
            .enumerate()
            .filter(|(_, b)| *b == b'\n')
            .map(|(i, _)| i + 1),
    );
    // A trailing newline does not start a visible extra line.
    if v.len() > 1 && v.last() == Some(&content.len()) {
        v.pop();
    }
    v
}

/// Number of lines [`LineIndex::build`] finds in `content` (a trailing newline does not start a
/// line of its own), without building an index.
pub fn count_lines(content: &str) -> usize {
    let newlines = content.bytes().filter(|b| *b == b'\n').count();
    if newlines > 0 && content.ends_with('\n') {
        newlines
    } else {
        newlines + 1
    }
}

/// The parts of `spans` that overlap the byte range `range`, cut to it. Spans are those of one
/// line ([`LineIndex::spans`]: ordered, on char boundaries); `range` ends must be char
/// boundaries of the same line.
pub fn clip_spans(spans: &[Span], range: Range<usize>) -> impl Iterator<Item = Span> + '_ {
    spans
        .iter()
        .filter(move |s| s.start < range.end && s.end > range.start)
        .map(move |s| Span {
            start: s.start.max(range.start),
            end: s.end.min(range.end),
            kind: s.kind,
        })
}

/// Byte range of line `i` (per `starts`) without its newline and one trailing `\r`.
fn line_range_in(content: &str, starts: &[usize], i: usize) -> (usize, usize) {
    let Some(&s) = starts.get(i) else {
        return (content.len(), content.len());
    };
    let s = s.min(content.len());
    let mut e = starts
        .get(i + 1)
        .map_or(content.len(), |n| n.saturating_sub(1))
        .clamp(s, content.len());
    // The last line of a file ending in a newline keeps that newline in `content.len()`.
    if e > s && content.as_bytes().get(e - 1) == Some(&b'\n') {
        e -= 1;
    }
    if e > s && content.as_bytes().get(e - 1) == Some(&b'\r') {
        e -= 1;
    }
    (s, e)
}

fn line_in<'a>(content: &'a str, starts: &[usize], i: usize) -> &'a str {
    let (s, e) = line_range_in(content, starts, i);
    content.get(s..e).unwrap_or("")
}

/// Advances the highlighter state across one line (spans are discarded).
fn advance(language: &str, line: &str, state: LineState) -> LineState {
    let mut st = state;
    if line.len() <= MAX_HIGHLIGHT_LINE_BYTES {
        let _ = highlight_line(language, line, &mut st);
    }
    st
}

impl LineIndex {
    /// Builds an index from scratch.
    pub fn build(content: &str, language: &str, revision: u64) -> LineIndex {
        let mut idx = LineIndex {
            revision,
            language: language.to_string(),
            starts: line_starts(content),
            hashes: Vec::new(),
            states: Vec::new(),
            len: content.len(),
        };
        idx.hashes = (0..idx.line_count())
            .map(|i| hash_line(idx.line(content, i)))
            .collect();
        idx.states.reserve(idx.line_count() + 1);
        idx.states.push(LineState::default());
        for i in 0..idx.line_count() {
            let next = advance(language, idx.line(content, i), idx.states[i]);
            idx.states.push(next);
        }
        idx
    }

    /// Updates the index for a new revision of the same file, reusing unchanged work. Returns the
    /// number of lines that had to be re-highlighted (for tests and diagnostics).
    pub fn update(&mut self, content: &str, language: &str, revision: u64) -> usize {
        if language != self.language || self.states.len() != self.hashes.len() + 1 {
            *self = LineIndex::build(content, language, revision);
            return self.line_count();
        }
        let starts = line_starts(content);
        let n_new = starts.len();
        let n_old = self.hashes.len();
        let line_at = |i: usize| -> &str { line_in(content, &starts, i) };
        let hashes: Vec<u64> = (0..n_new).map(|i| hash_line(line_at(i))).collect();

        let prefix = hashes
            .iter()
            .zip(self.hashes.iter())
            .take_while(|(a, b)| a == b)
            .count();
        let max_suffix = n_new.min(n_old) - prefix;
        let suffix = hashes
            .iter()
            .rev()
            .zip(self.hashes.iter().rev())
            .take(max_suffix)
            .take_while(|(a, b)| a == b)
            .count();

        let mut states = Vec::with_capacity(n_new + 1);
        states.extend_from_slice(&self.states[..=prefix]);
        let mut recomputed = 0usize;
        let tail_start_new = n_new - suffix;
        let mut i = prefix;
        while i < n_new {
            let next = advance(language, line_at(i), states[i]);
            recomputed += 1;
            states.push(next);
            if i >= tail_start_new {
                // Line i is in the unchanged tail; old index j corresponds to it.
                let j = i + n_old - n_new;
                if self.states.get(j + 1) == Some(&next) {
                    states.extend_from_slice(&self.states[j + 2..]);
                    break;
                }
            }
            i += 1;
        }
        debug_assert_eq!(states.len(), n_new + 1);
        if states.len() != n_new + 1 {
            *self = LineIndex::build(content, language, revision);
            return self.line_count();
        }
        self.starts = starts;
        self.hashes = hashes;
        self.states = states;
        self.revision = revision;
        self.len = content.len();
        recomputed
    }

    /// Number of lines.
    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// Byte range of line `i` without its newline (and without a trailing `\r`).
    pub fn line_range(&self, content: &str, i: usize) -> (usize, usize) {
        line_range_in(content, &self.starts, i)
    }

    /// Text of line `i` (empty if out of range or the content changed underneath).
    pub fn line<'a>(&self, content: &'a str, i: usize) -> &'a str {
        let (s, e) = self.line_range(content, i);
        content.get(s..e).unwrap_or("")
    }

    /// True if this index matches `content` (same length; the revision check is the caller's).
    pub fn matches_len(&self, content: &str) -> bool {
        self.len == content.len()
    }

    /// Highlighted spans for line `i`, validated: spans are clamped to the line, sorted, on char
    /// boundaries and gap-free; anything inconsistent falls back to one plain span.
    pub fn spans(&self, content: &str, i: usize) -> Vec<Span> {
        let line = self.line(content, i);
        if line.is_empty() {
            return Vec::new();
        }
        let plain = || {
            vec![Span {
                start: 0,
                end: line.len(),
                kind: TokenKind::Plain,
            }]
        };
        if line.len() > MAX_HIGHLIGHT_LINE_BYTES {
            return plain();
        }
        let mut st = self.states.get(i).copied().unwrap_or_default();
        let spans = highlight_line(&self.language, line, &mut st);
        if valid_spans(line, &spans) {
            spans
        } else {
            plain()
        }
    }
}

/// Checks the contract of `highlight_line`: in order, contiguous, covering the line, on char
/// boundaries.
pub fn valid_spans(line: &str, spans: &[Span]) -> bool {
    let mut pos = 0usize;
    for s in spans {
        if s.start != pos || s.end < s.start || s.end > line.len() {
            return false;
        }
        if !line.is_char_boundary(s.start) || !line.is_char_boundary(s.end) {
            return false;
        }
        pos = s.end;
    }
    pos == line.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_index_basics() {
        let c = "a\r\nbb\n\nccc";
        let idx = LineIndex::build(c, "rust", 1);
        assert_eq!(idx.line_count(), 4);
        assert_eq!(idx.line(c, 0), "a");
        assert_eq!(idx.line(c, 1), "bb");
        assert_eq!(idx.line(c, 2), "");
        assert_eq!(idx.line(c, 3), "ccc");
        assert_eq!(idx.line(c, 99), "");
        let t = "x\n";
        assert_eq!(LineIndex::build(t, "text", 1).line_count(), 1);
        assert_eq!(LineIndex::build("", "text", 1).line_count(), 1);
    }

    #[test]
    fn incremental_update_matches_full_build() {
        let old: String = (0..500)
            .map(|i| format!("let x{i} = {i}; // c\n"))
            .collect();
        let mut idx = LineIndex::build(&old, "rust", 1);
        let mut new = old.clone();
        new.insert_str(old.find("let x250").unwrap(), "/* inserted */\nfn f() {}\n");
        let recomputed = idx.update(&new, "rust", 2);
        let full = LineIndex::build(&new, "rust", 2);
        assert_eq!(idx.starts, full.starts);
        assert_eq!(idx.states, full.states);
        assert_eq!(idx.hashes, full.hashes);
        assert!(recomputed < 20, "recomputed {recomputed} lines");
    }

    #[test]
    fn update_handles_deletion_and_shrink() {
        let old = "a\nb\nc\nd\n";
        let mut idx = LineIndex::build(old, "text", 1);
        idx.update("a\nd\n", "text", 2);
        assert_eq!(idx.line_count(), 2);
        assert_eq!(idx.line("a\nd\n", 1), "d");
        idx.update("", "text", 3);
        assert_eq!(idx.line_count(), 1);
        idx.update("z\n", "python", 4);
        assert_eq!(idx.language, "python");
    }

    #[test]
    fn line_counts_match_the_index() {
        for c in ["", "\n", "a", "a\n", "a\nb", "a\nb\n", "\n\n", "a\r\n\r\nb"] {
            assert_eq!(
                count_lines(c),
                LineIndex::build(c, "text", 1).line_count(),
                "{c:?}"
            );
        }
    }

    #[test]
    fn spans_clip_to_a_range() {
        let line = "let héllo = 1;";
        let idx = LineIndex::build(line, "rust", 1);
        let spans = idx.spans(line, 0);
        // Cutting at any char boundary and gluing the halves back gives the line.
        for (cut, _) in line.char_indices() {
            let mut glued = String::new();
            let mut kinds = Vec::new();
            for s in clip_spans(&spans, 0..cut).chain(clip_spans(&spans, cut..line.len())) {
                glued.push_str(&line[s.start..s.end]);
                kinds.push(s.kind);
            }
            assert_eq!(glued, line);
            assert!(kinds.len() <= spans.len() + 1);
        }
        let tail: Vec<Span> = clip_spans(&spans, 4..10).collect();
        assert_eq!(tail.first().map(|s| s.start), Some(4));
        assert_eq!(tail.last().map(|s| s.end), Some(10));
        assert_eq!(clip_spans(&spans, 3..3).count(), 0);
    }

    #[test]
    fn span_validation() {
        let line = "héllo";
        assert!(valid_spans(
            line,
            &[Span {
                start: 0,
                end: 6,
                kind: TokenKind::Plain
            }]
        ));
        assert!(!valid_spans(
            line,
            &[Span {
                start: 0,
                end: 2,
                kind: TokenKind::Plain
            }]
        ));
        assert!(!valid_spans(
            line,
            &[Span {
                start: 0,
                end: 3,
                kind: TokenKind::Plain
            }]
        ));
        assert!(!valid_spans(
            line,
            &[Span {
                start: 1,
                end: 6,
                kind: TokenKind::Plain
            }]
        ));
        assert!(!valid_spans(
            line,
            &[Span {
                start: 0,
                end: 9,
                kind: TokenKind::Plain
            }]
        ));
        let idx = LineIndex::build(line, "text", 1);
        let spans = idx.spans(line, 0);
        assert!(valid_spans(line, &spans));
    }
}
