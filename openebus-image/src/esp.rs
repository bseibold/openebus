//! ESP application image structure: header, segments, XOR checksum and the
//! appended SHA-256.
//!
//! Layout: 24 byte header (magic 0xE9, segment count at byte 1, chip id at
//! 12..14, `hash_appended` at 23), then per segment an 8 byte header (load
//! address, length) and the data. After the last segment come zero padding
//! and the XOR checksum byte, placed so that it ends a 16-byte block; if
//! `hash_appended`, a SHA-256 of everything before it follows.
//!
//! [`walk`] finds the end of the image from segment headers alone (no `sign`
//! feature needed); full validation ([`EspImage`]) is behind feature `sign`.

use core::fmt;

use crate::SECTOR_SIZE;

const MAGIC: u8 = 0xe9;
const HEADER: usize = 24;
const MAX_SEGMENTS: usize = 16;
#[cfg(feature = "sign")]
const CHECKSUM_INIT: u8 = 0xef;

/// Structure problems of an ESP image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EspError {
    /// Missing 0xE9 magic or implausible header.
    Header,
    /// Segments or checksum do not fit in the buffer.
    Truncated,
    /// Bytes behind the image that are not 0xFF padding.
    Trailing,
    BadChecksum,
    BadHash,
}

impl fmt::Display for EspError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            EspError::Header => "not an ESP image",
            EspError::Truncated => "ESP image truncated",
            EspError::Trailing => "unexpected data behind the ESP image",
            EspError::BadChecksum => "ESP image checksum is wrong",
            EspError::BadHash => "ESP image SHA-256 is wrong",
        })
    }
}

impl core::error::Error for EspError {}

/// Why [`walk`] failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkError<E> {
    /// Not an ESP image (magic, segment count, or lengths that overflow).
    Header,
    /// The read callback failed.
    Read(E),
}

/// What the header and segment headers say about an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EspInfo {
    pub chip_id: u16,
    pub hash_appended: bool,
    pub segment_count: usize,
    /// Position of the XOR checksum byte.
    pub checksum_pos: usize,
    /// Total image length: checksum byte (with its zero padding) and, if
    /// `hash_appended`, the 32-byte SHA-256.
    pub len: usize,
}

impl EspInfo {
    /// Offset of the signature sector: [`EspInfo::len`] rounded up to 4096.
    pub fn sector_offset(&self) -> usize {
        self.len.next_multiple_of(SECTOR_SIZE)
    }
}

/// Finds the end of the ESP image by reading the header and the segment
/// headers with random access. `read(offset, buf)` must fill `buf` with the
/// image bytes at `offset` (or fail). Reads 24 bytes and then 8 bytes per
/// segment; segment data is skipped. The result is not checked against any
/// size: the caller compares [`EspInfo::len`] with its partition.
pub fn walk<E>(
    mut read: impl FnMut(usize, &mut [u8]) -> Result<(), E>,
) -> Result<EspInfo, WalkError<E>> {
    let mut h = [0u8; HEADER];
    read(0, &mut h).map_err(WalkError::Read)?;
    let count = h[1] as usize;
    if h[0] != MAGIC || count == 0 || count > MAX_SEGMENTS {
        return Err(WalkError::Header);
    }
    let mut pos = HEADER;
    for _ in 0..count {
        let mut s = [0u8; 8];
        read(pos, &mut s).map_err(WalkError::Read)?;
        let len = u32::from_le_bytes([s[4], s[5], s[6], s[7]]) as usize;
        pos = (pos + 8).checked_add(len).ok_or(WalkError::Header)?;
    }
    let checksum_pos = pos | 15;
    let hash_appended = h[23] != 0;
    Ok(EspInfo {
        chip_id: u16::from_le_bytes([h[12], h[13]]),
        hash_appended,
        segment_count: count,
        checksum_pos,
        len: checksum_pos + 1 + if hash_appended { 32 } else { 0 },
    })
}

/// [`walk`] over an in-memory image (which may be longer than the image);
/// [`EspError::Truncated`] if the headers do not fit.
pub fn walk_slice(buf: &[u8]) -> Result<EspInfo, EspError> {
    let info = walk(|off, out| {
        let src = off
            .checked_add(out.len())
            .and_then(|end| buf.get(off..end))
            .ok_or(())?;
        out.copy_from_slice(src);
        Ok(())
    })
    .map_err(|e| match e {
        WalkError::Header => EspError::Header,
        WalkError::Read(()) => EspError::Truncated,
    })?;
    if info.len > buf.len() {
        return Err(EspError::Truncated);
    }
    Ok(info)
}

#[cfg(feature = "sign")]
pub use full::*;

#[cfg(feature = "sign")]
mod full {
    use core::ops::Range;

    use sha2::{Digest as _, Sha256};

    use super::*;
    use crate::{APP_DESC_MAGIC, APP_DESC_OFFSET};

    /// One segment.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Segment {
        pub load_addr: u32,
        /// Range of the segment data in the image.
        pub data: Range<usize>,
    }

    /// Parsed structure of an ESP image (no checksum or hash checked yet).
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct EspImage {
        pub chip_id: u16,
        pub hash_appended: bool,
        pub segments: Vec<Segment>,
        /// Position of the XOR checksum byte.
        pub checksum_pos: usize,
        /// Total image length including the appended hash.
        pub len: usize,
    }

    impl EspImage {
        /// Walks the header and segments of `buf` (which may be longer than
        /// the image).
        pub fn parse(buf: &[u8]) -> Result<Self, EspError> {
            let info = walk_slice(buf)?;
            let mut pos = HEADER;
            let mut segments = Vec::with_capacity(info.segment_count);
            for _ in 0..info.segment_count {
                let h = &buf[pos..pos + 8];
                let load_addr = u32::from_le_bytes(h[..4].try_into().unwrap());
                let len = u32::from_le_bytes(h[4..].try_into().unwrap()) as usize;
                let data = pos + 8..pos + 8 + len;
                pos = data.end;
                segments.push(Segment { load_addr, data });
            }
            Ok(Self {
                chip_id: info.chip_id,
                hash_appended: info.hash_appended,
                segments,
                checksum_pos: info.checksum_pos,
                len: info.len,
            })
        }

        /// XOR checksum over all segment data of `buf`.
        pub fn checksum(&self, buf: &[u8]) -> u8 {
            let xor = |acc, s: &Segment| buf[s.data.clone()].iter().fold(acc, |a, b| a ^ b);
            self.segments.iter().fold(CHECKSUM_INIT, xor)
        }

        /// Parses `buf`, checks checksum and appended hash, and requires that
        /// nothing but 0xFF follows the image.
        pub fn validate(buf: &[u8]) -> Result<Self, EspError> {
            let img = Self::parse(buf)?;
            if buf[img.len..].iter().any(|&b| b != 0xff) {
                return Err(EspError::Trailing);
            }
            if buf[img.checksum_pos] != img.checksum(buf) {
                return Err(EspError::BadChecksum);
            }
            if img.hash_appended
                && buf[img.checksum_pos + 1..img.len]
                    != Sha256::digest(&buf[..=img.checksum_pos])[..]
            {
                return Err(EspError::BadHash);
            }
            Ok(img)
        }

        /// Recomputes the checksum byte and the appended hash in place.
        pub fn fix(&self, buf: &mut [u8]) {
            buf[self.checksum_pos] = self.checksum(buf);
            if self.hash_appended {
                let hash = Sha256::digest(&buf[..=self.checksum_pos]);
                buf[self.checksum_pos + 1..self.len].copy_from_slice(&hash);
            }
        }

        /// Whether the app descriptor magic is at offset 0x20 of `buf`.
        pub fn has_app_descriptor(buf: &[u8]) -> bool {
            buf.get(APP_DESC_OFFSET..APP_DESC_OFFSET + 4) == Some(&APP_DESC_MAGIC.to_le_bytes())
        }
    }
}
