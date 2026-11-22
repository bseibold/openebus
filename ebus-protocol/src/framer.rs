//! Splits the received byte stream into frames at each `SYN` (§5.1, §7.6).

use crate::symbols::SYN;
use crate::telegram::{DecodeError, Telegram, decode_frame};

/// Longest valid raw frame: command and response, each fully escaped,
/// each repeated once after a NAK (2 × (2×22 + 1) + 2 × (2×18 + 1) = 164).
pub const MAX_FRAME_LEN: usize = 192;

/// Collects received bytes and decodes a telegram whenever a `SYN` ends a frame.
///
/// Bytes received before the first `SYN` are discarded, since the start of
/// that telegram was missed.
pub struct Framer {
    buf: [u8; MAX_FRAME_LEN],
    len: usize,
    /// Length of the last completed frame (still in `buf` until the next byte).
    last_len: usize,
    synced: bool,
    overflow: bool,
}

impl Default for Framer {
    fn default() -> Self {
        Self::new()
    }
}

impl Framer {
    pub const fn new() -> Self {
        Self {
            buf: [0; MAX_FRAME_LEN],
            len: 0,
            last_len: 0,
            synced: false,
            overflow: false,
        }
    }

    /// Feeds one received byte.
    ///
    /// Returns `Some` when a `SYN` completed a non-empty frame. Consecutive
    /// `SYN`s (idle bus / AUTO-SYN) yield `None`.
    pub fn push(&mut self, byte: u8) -> Option<Result<Telegram, DecodeError>> {
        if byte != SYN {
            if self.synced {
                if self.len < MAX_FRAME_LEN {
                    self.buf[self.len] = byte;
                    self.len += 1;
                } else {
                    self.overflow = true;
                }
            }
            return None;
        }

        let was_synced = core::mem::replace(&mut self.synced, true);
        let (len, overflow) = (self.len, self.overflow);
        self.last_len = len;
        self.len = 0;
        self.overflow = false;
        if !was_synced || len == 0 {
            return None;
        }
        if overflow {
            return Some(Err(DecodeError::FrameTooLong));
        }
        Some(decode_frame(&self.buf[..len]))
    }

    /// The raw bytes of the frame [`Framer::push`] just completed (valid until
    /// the next byte is pushed), e.g. to show what an invalid frame was.
    pub fn last_frame(&self) -> &[u8] {
        &self.buf[..self.last_len.min(MAX_FRAME_LEN)]
    }

    /// Forgets any partial frame, e.g. after a receive error.
    pub fn reset(&mut self) {
        self.len = 0;
        self.overflow = false;
        self.synced = false;
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec;

    use super::*;

    fn feed(framer: &mut Framer, bytes: &[u8]) -> Vec<Result<Telegram, DecodeError>> {
        bytes.iter().filter_map(|&b| framer.push(b)).collect()
    }

    #[test]
    fn splits_at_syn_and_skips_partial_start() {
        let mut framer = Framer::new();
        let mut broadcast = Vec::from([0x10, 0xfe, 0x07, 0x00, 0x02, 0xa9, 0x00, 0xa9, 0x01]);
        let crc = crate::crc::calc_raw(&broadcast);
        assert!(crc != SYN && crc != crate::symbols::ESC);
        broadcast.push(crc);

        let mut stream = Vec::from([0x12, 0x34]); // tail of a missed telegram
        stream.extend([SYN, SYN, SYN]); // idle bus
        stream.extend(broadcast);
        stream.push(SYN);
        stream.extend([0x31, SYN]); // arbitration only

        let results = feed(&mut framer, &stream);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].as_ref().unwrap().pb, 0x07);
        assert_eq!(results[1], Err(DecodeError::ArbitrationOnly(0x31)));
    }

    #[test]
    fn overflow() {
        let mut framer = Framer::new();
        framer.push(SYN);
        for _ in 0..MAX_FRAME_LEN + 1 {
            assert!(framer.push(0x31).is_none());
        }
        assert_eq!(framer.push(SYN), Some(Err(DecodeError::FrameTooLong)));
        assert!(framer.push(SYN).is_none());
    }
}
