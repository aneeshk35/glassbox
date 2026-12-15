//! Splits a byte stream into lines for mirroring, with bounded memory.
//!
//! The pass-through never waits for a line to complete; the splitter only observes the chunks
//! after they were forwarded. Lines longer than the cap are not buffered: their length is counted
//! and a short head is kept, and they are reported as [`Piece::Oversized`].

/// Default cap on one mirrored line (8 MiB).
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// Bytes of an oversized line kept for its summary.
pub const OVERSIZED_HEAD_BYTES: usize = 1024;

/// Buffers above this capacity are released after use instead of being reused.
const KEEP_CAPACITY: usize = 256 * 1024;

/// One unit produced by the splitter.
#[derive(Debug, PartialEq, Eq)]
pub enum Piece {
    /// A complete line without its `\n` (and without a trailing `\r`).
    Line(Vec<u8>),
    /// A line longer than the cap: its full length (without the line terminator) and its first
    /// [`OVERSIZED_HEAD_BYTES`] bytes.
    Oversized {
        /// Length of the whole line in bytes.
        total: u64,
        /// The first bytes of the line.
        head: Vec<u8>,
    },
}

impl Piece {
    /// Bytes of memory this piece holds (used for the mirror's in-flight budget).
    pub fn weight(&self) -> usize {
        match self {
            Piece::Line(l) => l.len(),
            Piece::Oversized { head, .. } => head.len(),
        }
    }
}

/// Incremental line splitter for one direction of the stream.
#[derive(Debug)]
pub struct LineSplitter {
    buf: Vec<u8>,
    max: usize,
    /// Set while the current line exceeds `max`; holds the head and running length.
    oversized: Option<(Vec<u8>, u64)>,
}

impl LineSplitter {
    /// A splitter that buffers at most `max` bytes of one line.
    pub fn new(max: usize) -> Self {
        Self {
            buf: Vec::new(),
            max: max.max(1),
            oversized: None,
        }
    }

    /// Feeds a chunk, calling `out` for every line it completes. Blank lines are skipped.
    pub fn push(&mut self, mut chunk: &[u8], out: &mut impl FnMut(Piece)) {
        while !chunk.is_empty() {
            let newline = chunk.iter().position(|b| *b == b'\n');
            let segment = &chunk[..newline.unwrap_or(chunk.len())];
            self.append(segment);
            match newline {
                Some(i) => {
                    self.emit(out);
                    chunk = &chunk[i + 1..];
                }
                None => break,
            }
        }
    }

    /// Flushes a final line that had no trailing newline (call at end of stream).
    pub fn finish(&mut self, out: &mut impl FnMut(Piece)) {
        self.emit(out);
    }

    fn append(&mut self, segment: &[u8]) {
        if segment.is_empty() {
            return;
        }
        if let Some((_, total)) = self.oversized.as_mut() {
            *total = total.saturating_add(segment.len() as u64);
            return;
        }
        if self.buf.len() + segment.len() > self.max {
            let mut head = Vec::with_capacity(OVERSIZED_HEAD_BYTES);
            head.extend_from_slice(&self.buf[..self.buf.len().min(OVERSIZED_HEAD_BYTES)]);
            let room = OVERSIZED_HEAD_BYTES - head.len();
            head.extend_from_slice(&segment[..segment.len().min(room)]);
            let total = (self.buf.len() + segment.len()) as u64;
            self.oversized = Some((head, total));
            self.release_buffer();
        } else {
            self.buf.extend_from_slice(segment);
        }
    }

    fn emit(&mut self, out: &mut impl FnMut(Piece)) {
        if let Some((head, total)) = self.oversized.take() {
            out(Piece::Oversized { total, head });
            return;
        }
        if self.buf.last() == Some(&b'\r') {
            self.buf.pop();
        }
        if self.buf.iter().all(u8::is_ascii_whitespace) {
            self.buf.clear();
            return;
        }
        let line = std::mem::take(&mut self.buf);
        out(Piece::Line(line));
    }

    fn release_buffer(&mut self) {
        if self.buf.capacity() > KEEP_CAPACITY {
            self.buf = Vec::new();
        } else {
            self.buf.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(chunks: &[&[u8]], max: usize) -> Vec<Piece> {
        let mut s = LineSplitter::new(max);
        let mut got = Vec::new();
        for c in chunks {
            s.push(c, &mut |p| got.push(p));
        }
        s.finish(&mut |p| got.push(p));
        got
    }

    fn line(s: &str) -> Piece {
        Piece::Line(s.as_bytes().to_vec())
    }

    #[test]
    fn splits_across_chunks() {
        let got = split(&[b"ab", b"c\nde", b"f\n\ng", b"h"], 100);
        assert_eq!(got, vec![line("abc"), line("def"), line("gh")]);
    }

    #[test]
    fn strips_crlf_and_skips_blank() {
        let got = split(&[b"{\"a\":1}\r\n\r\n  \n{\"b\":2}\r", b"\n"], 100);
        assert_eq!(got, vec![line("{\"a\":1}"), line("{\"b\":2}")]);
    }

    #[test]
    fn oversized_lines_are_summarised() {
        let long = vec![b'x'; 5000];
        let mut chunk = long.clone();
        chunk.extend_from_slice(b"\nok\n");
        let got = split(&[&long[..10], &chunk[10..]], 100);
        assert_eq!(got.len(), 2);
        match &got[0] {
            Piece::Oversized { total, head } => {
                assert_eq!(*total, 5000);
                assert_eq!(head.len(), OVERSIZED_HEAD_BYTES);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(got[1], line("ok"));
    }

    #[test]
    fn oversized_without_newline_at_eof() {
        let got = split(&[&[b'y'; 300], &[b'y'; 300]], 256);
        assert_eq!(
            got,
            vec![Piece::Oversized {
                total: 600,
                head: vec![b'y'; 300]
            }]
        );
    }

    #[test]
    fn exactly_max_is_kept() {
        let got = split(&[&[b'z'; 64], b"\n"], 64);
        assert_eq!(got, vec![Piece::Line(vec![b'z'; 64])]);
        assert_eq!(got[0].weight(), 64);
    }
}
