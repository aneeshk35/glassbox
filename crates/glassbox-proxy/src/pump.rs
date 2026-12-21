//! Byte-exact forwarding between two streams.

use std::io::{ErrorKind, Read, Write};

use glassbox_core::protocol::Direction;

use crate::mirror::Mirror;
use crate::splitter::{LineSplitter, MAX_LINE_BYTES};

/// Read size of one pump iteration.
pub const CHUNK_BYTES: usize = 64 * 1024;

/// How a pump ended.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PumpReport {
    /// Bytes read from the source.
    pub read: u64,
    /// Bytes written to the destination before it failed (if it did).
    pub written: u64,
    /// True if writing to the destination failed; later bytes were drained and discarded.
    pub write_failed: bool,
}

/// Copies `reader` to `writer` until EOF (or a read error), flushing after every chunk so nothing
/// waits for a newline or a full buffer. Bytes are forwarded exactly as read.
///
/// If `mirror` is given, the stream is also split into lines and the lines a chunk completes are
/// offered to the mirror just before the chunk is forwarded. Offering never blocks (splitting a
/// chunk takes microseconds), and it means a request is always queued for mirroring before the
/// peer can see it, so its response can never be mirrored ahead of it.
///
/// If the destination fails, the source is still drained to EOF (so the peer never blocks on a
/// full pipe) and the bytes are discarded. `writer` is dropped when the pump returns, which closes
/// it (that is how the child sees stdin EOF).
pub fn pump<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    mirror: Option<(&Mirror, Direction)>,
) -> PumpReport {
    let mut report = PumpReport::default();
    let mut buf = vec![0u8; CHUNK_BYTES];
    let mut splitter = mirror.map(|_| LineSplitter::new(MAX_LINE_BYTES));
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let chunk = &buf[..n];
        report.read += n as u64;
        if let (Some(splitter), Some((m, dir))) = (splitter.as_mut(), mirror) {
            splitter.push(chunk, &mut |piece| {
                m.offer(dir, piece);
            });
        }
        if !report.write_failed {
            if writer
                .write_all(chunk)
                .and_then(|()| writer.flush())
                .is_ok()
            {
                report.written += n as u64;
            } else {
                report.write_failed = true;
            }
        }
    }
    if let (Some(splitter), Some((m, dir))) = (splitter.as_mut(), mirror) {
        splitter.finish(&mut |piece| {
            m.offer(dir, piece);
        });
    }
    let _ = writer.flush();
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Cursor};

    /// Reader that returns its data in fixed small slices, like a pipe.
    struct Slow {
        data: Vec<u8>,
        pos: usize,
        step: usize,
    }

    impl Read for Slow {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let n = self.step.min(out.len()).min(self.data.len() - self.pos);
            out[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    struct Failing;

    impl Write for Failing {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(ErrorKind::BrokenPipe, "closed"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn copies_exactly() {
        let mut data: Vec<u8> = (0..=255u8).cycle().take(300_000).collect();
        data.extend_from_slice(b"\r\nno newline at end");
        let mut out = Vec::new();
        let r = pump(
            Slow {
                data: data.clone(),
                pos: 0,
                step: 777,
            },
            &mut out,
            None,
        );
        assert_eq!(out, data);
        assert_eq!(r.read, data.len() as u64);
        assert_eq!(r.written, data.len() as u64);
        assert!(!r.write_failed);
    }

    #[test]
    fn drains_after_write_failure() {
        let mut src = Cursor::new(vec![b'a'; 200_000]);
        let r = pump(&mut src, Failing, None);
        assert!(r.write_failed);
        assert_eq!(r.written, 0);
        assert_eq!(r.read, 200_000);
        assert_eq!(src.position(), 200_000);
    }
}
