//! Ring buffer of log lines in a caller-provided byte slice.
//!
//! The slice can live in memory that survives a software reset: the buffer
//! starts with a small header (magic, boot counter, indices, checksum) which
//! [`RingLog::attach`] validates, so the previous boot's lines stay readable.
//! Only whole lines are kept: when the buffer is full, the oldest lines are
//! dropped. Readers address the content by a monotonically increasing byte
//! position (see [`RingLog::read_from`]), so a reader can follow the log
//! without losing or repeating bytes (it skips what was overwritten).

const MAGIC: u32 = 0x4F4C_4F47; // "OLOG"
/// Header size in bytes: magic, boot, start, len, total, checksum (u32 each).
pub const HEADER: usize = 24;

/// Writes the whole buffered log to `out`, as `GET /api/log` returns it:
/// `begin` is the position of the oldest byte (`RingLog::begin`), `read` is
/// `RingLog::read_from` of the buffer (taken for each chunk, so the buffer
/// may be locked only briefly).
pub async fn dump<W: embedded_io_async::Write>(
    out: &mut W,
    begin: u32,
    mut read: impl FnMut(u32, &mut [u8]) -> (usize, u32),
) -> Result<(), W::Error> {
    let mut pos = begin;
    let mut chunk = [0u8; 512];
    loop {
        let (n, next) = read(pos, &mut chunk);
        if n == 0 {
            return Ok(());
        }
        out.write_all(&chunk[..n]).await?;
        pos = next;
    }
}

/// What [`RingLog::attach`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attach {
    /// The previous content was valid and is kept.
    Kept,
    /// Cleared: a reset that does not keep RAM was requested.
    Cleared,
    /// Cleared: the header was invalid (first boot, corruption).
    Invalid,
}

/// Ring buffer over a byte slice (at least [`HEADER`] + 2 bytes, at most 4 GB).
pub struct RingLog<'a> {
    buf: &'a mut [u8],
}

impl<'a> RingLog<'a> {
    /// Uses `buf` as log memory. With `keep` and a valid header the content is
    /// kept; otherwise it is cleared. Either way the boot counter is
    /// incremented (1 after clearing).
    pub fn attach(buf: &'a mut [u8], keep: bool) -> (Self, Attach) {
        assert!(buf.len() > HEADER + 1);
        let mut log = Self { buf };
        let result = if !keep {
            Attach::Cleared
        } else if log.valid() {
            Attach::Kept
        } else {
            Attach::Invalid
        };
        if result == Attach::Kept {
            let boot = log.word(1).wrapping_add(1);
            log.set_word(1, boot);
            log.seal();
        } else {
            log.clear();
        }
        (log, result)
    }

    /// Capacity for log text in bytes.
    pub fn capacity(&self) -> usize {
        self.buf.len() - HEADER
    }

    /// Boot counter (1 for the first boot after clearing).
    pub fn boot(&self) -> u32 {
        self.word(1)
    }

    /// Number of bytes currently stored.
    pub fn len(&self) -> usize {
        self.word(3) as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Position (counted in bytes since clearing, wrapping) just after the
    /// newest byte.
    pub fn end(&self) -> u32 {
        self.word(4)
    }

    /// Position of the oldest stored byte.
    pub fn begin(&self) -> u32 {
        self.end().wrapping_sub(self.word(3))
    }

    /// Appends `line` (a trailing `\n` is added if missing), dropping the oldest
    /// lines as needed. A line longer than the capacity is cut.
    pub fn push_line(&mut self, line: &[u8]) {
        let cap = self.capacity();
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = &line[..line.len().min(cap - 1)];
        let need = line.len() + 1;
        while cap - self.len() < need {
            self.drop_oldest_line();
        }
        let mut pos = (self.word(2) as usize + self.len()) % cap;
        for &b in line.iter().chain(b"\n") {
            self.buf[HEADER + pos] = b;
            pos += 1;
            if pos == cap {
                pos = 0;
            }
        }
        self.set_word(3, (self.len() + need) as u32);
        self.set_word(4, self.end().wrapping_add(need as u32));
        self.seal();
    }

    /// Copies stored bytes starting at position `from` into `out`; returns
    /// the number of bytes copied and the position after them. If `from` is
    /// older than the oldest stored byte (overwritten) the read starts at
    /// [`begin`](Self::begin); if it is not before [`end`](Self::end)
    /// nothing is copied.
    pub fn read_from(&self, from: u32, out: &mut [u8]) -> (usize, u32) {
        let (len, end) = (self.len(), self.end());
        let mut offset = len.saturating_sub(end.wrapping_sub(from) as usize);
        // `from` after `end` (huge wrapped distance): nothing to read
        if end.wrapping_sub(from) as usize > len && end.wrapping_sub(from) > u32::MAX / 2 {
            offset = len;
        }
        let n = out.len().min(len - offset);
        let cap = self.capacity();
        let start = self.word(2) as usize;
        for (i, o) in out[..n].iter_mut().enumerate() {
            *o = self.buf[HEADER + (start + offset + i) % cap];
        }
        (n, end.wrapping_sub((len - offset - n) as u32))
    }

    /// Empties the log and resets the boot counter.
    fn clear(&mut self) {
        self.buf[..HEADER].fill(0);
        self.set_word(0, MAGIC);
        self.set_word(1, 1);
        self.seal();
    }

    fn drop_oldest_line(&mut self) {
        let cap = self.capacity();
        let (start, len) = (self.word(2) as usize, self.len());
        let mut n = 0;
        while n < len {
            let b = self.buf[HEADER + (start + n) % cap];
            n += 1;
            if b == b'\n' {
                break;
            }
        }
        self.set_word(2, ((start + n) % cap) as u32);
        self.set_word(3, (len - n) as u32);
    }

    fn valid(&self) -> bool {
        let cap = self.capacity() as u32;
        self.word(0) == MAGIC
            && self.word(5) == self.checksum()
            && self.word(2) < cap
            && self.word(3) <= cap
            && self.word(1) != 0
            // the newest byte is always a line end
            && (self.word(3) == 0
                || self.buf[HEADER + (self.word(2) + self.word(3) - 1) as usize % cap as usize]
                    == b'\n')
    }

    fn checksum(&self) -> u32 {
        (0..5).fold(0x9E37_79B9, |acc: u32, i| {
            (acc.rotate_left(5) ^ self.word(i)).wrapping_mul(0x0100_0193)
        })
    }

    fn seal(&mut self) {
        let sum = self.checksum();
        self.set_word(5, sum);
    }

    fn word(&self, index: usize) -> u32 {
        let b = &self.buf[index * 4..index * 4 + 4];
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }

    fn set_word(&mut self, index: usize, value: u32) {
        self.buf[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::string::String;
    use std::vec;

    use super::*;

    fn text(log: &RingLog) -> String {
        let mut out = [0u8; 4096];
        let (n, _) = log.read_from(log.begin(), &mut out);
        String::from_utf8(out[..n].to_vec()).unwrap()
    }

    #[test]
    fn push_and_read() {
        let mut mem = vec![0xAA; HEADER + 64];
        let (mut log, result) = RingLog::attach(&mut mem, true);
        assert_eq!(result, Attach::Invalid);
        assert_eq!(log.boot(), 1);
        assert!(log.is_empty());
        log.push_line(b"one");
        log.push_line(b"two\n");
        assert_eq!(text(&log), "one\ntwo\n");
        assert_eq!(log.len(), 8);
    }

    #[test]
    fn overwrites_oldest_whole_lines() {
        let mut mem = vec![0; HEADER + 20];
        let (mut log, _) = RingLog::attach(&mut mem, false);
        for i in 0..10 {
            log.push_line(std::format!("line{i}").as_bytes()); // 6 bytes each
        }
        let t = text(&log);
        assert_eq!(t, "line7\nline8\nline9\n");
        assert!(t.starts_with("line"));
    }

    #[test]
    fn long_line_is_cut() {
        let mut mem = vec![0; HEADER + 16];
        let (mut log, _) = RingLog::attach(&mut mem, false);
        log.push_line(b"short");
        log.push_line(&[b'x'; 100]);
        assert_eq!(text(&log), std::format!("{}\n", "x".repeat(15)));
    }

    #[test]
    fn survives_reattach() {
        let mut mem = vec![0; HEADER + 40];
        {
            let (mut log, _) = RingLog::attach(&mut mem, false);
            log.push_line(b"before reset");
            assert_eq!(log.boot(), 1);
        }
        let (mut log, result) = RingLog::attach(&mut mem, true);
        assert_eq!(result, Attach::Kept);
        assert_eq!(log.boot(), 2);
        log.push_line(b"after");
        assert_eq!(text(&log), "before reset\nafter\n");
        let (log, result) = RingLog::attach(&mut mem, false);
        assert_eq!(result, Attach::Cleared);
        assert!(log.is_empty());
        assert_eq!(log.boot(), 1);
    }

    #[test]
    fn corrupt_header_is_cleared() {
        let mut mem = vec![0; HEADER + 40];
        {
            let (mut log, _) = RingLog::attach(&mut mem, false);
            log.push_line(b"data");
        }
        for byte in 0..HEADER {
            let mut copy = mem.clone();
            copy[byte] ^= 0x10;
            let (log, result) = RingLog::attach(&mut copy, true);
            assert_eq!(result, Attach::Invalid, "byte {byte}");
            assert!(log.is_empty());
        }
        // random garbage
        let mut junk: std::vec::Vec<u8> = (0..HEADER + 40).map(|i| (i * 37 + 11) as u8).collect();
        assert_eq!(RingLog::attach(&mut junk, true).1, Attach::Invalid);
    }

    #[test]
    fn follow_without_loss_or_repeat() {
        let mut mem = vec![0; HEADER + 30];
        let (mut log, _) = RingLog::attach(&mut mem, false);
        log.push_line(b"aaaa");
        let mut pos = log.begin();
        let mut out = [0u8; 8];
        let (n, next) = log.read_from(pos, &mut out);
        assert_eq!(&out[..n], b"aaaa\n");
        pos = next;
        assert_eq!(log.read_from(pos, &mut out).0, 0);
        log.push_line(b"bbbb");
        let (n, next) = log.read_from(pos, &mut out[..3]);
        assert_eq!(&out[..n], b"bbb");
        let (n, next) = log.read_from(next, &mut out);
        assert_eq!(&out[..n], b"b\n");
        pos = next;
        // reader falls behind: overwritten data is skipped
        for _ in 0..5 {
            log.push_line(b"cccccc");
        }
        let (n, _) = log.read_from(pos, &mut out);
        assert_eq!(n, 8);
        assert_eq!(&out[..n], &b"cccccc\nc"[..8]);
        // a position beyond the end reads nothing
        assert_eq!(log.read_from(log.end().wrapping_add(5), &mut out).0, 0);
    }

    #[test]
    fn position_wraps() {
        let mut mem = vec![0; HEADER + 20];
        let (mut log, _) = RingLog::attach(&mut mem, false);
        log.set_word(4, u32::MAX - 3);
        log.seal();
        log.push_line(b"abcdef");
        log.push_line(b"ghijkl");
        assert_eq!(log.end(), 10);
        assert_eq!(text(&log), "abcdef\nghijkl\n");
    }
}
