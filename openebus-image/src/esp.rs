//! ESP application image structure: header, segments, XOR checksum and the
//! appended SHA-256, as far as needed to check and fix up images.
//!
//! Layout: 24 byte header (magic 0xE9, segment count at byte 1, chip id at
//! 12..14, `hash_appended` at 23), then per segment an 8 byte header (load
//! address, length) and the data. After the last segment come zero padding
//! and the XOR checksum byte, placed so that it ends a 16-byte block; if
//! `hash_appended`, a SHA-256 of everything before it follows.

use core::fmt;
use core::ops::Range;

use sha2::{Digest as _, Sha256};

use crate::{APP_DESC_MAGIC, APP_DESC_OFFSET};

const MAGIC: u8 = 0xe9;
const HEADER: usize = 24;
const CHECKSUM_INIT: u8 = 0xef;
/// Flash offset of the application in a merged full-flash image.
pub const APP_FLASH_OFFSET: usize = 0x10000;

/// Structure problems of an ESP image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EspError {
    /// Missing 0xE9 magic or implausible header.
    Header,
    /// Segments or checksum do not fit in the buffer.
    Truncated,
    /// Bytes behind the image.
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

impl std::error::Error for EspError {}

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
    /// Walks the header and segments of `buf` (which may be longer than the
    /// image).
    pub fn parse(buf: &[u8]) -> Result<Self, EspError> {
        if buf.len() < HEADER || buf[0] != MAGIC {
            return Err(EspError::Header);
        }
        let count = buf[1] as usize;
        if count == 0 || count > 16 {
            return Err(EspError::Header);
        }
        let mut pos = HEADER;
        let mut segments = Vec::with_capacity(count);
        for _ in 0..count {
            let h = buf.get(pos..pos + 8).ok_or(EspError::Truncated)?;
            let load_addr = u32::from_le_bytes(h[..4].try_into().unwrap());
            let len = u32::from_le_bytes(h[4..].try_into().unwrap()) as usize;
            let data = pos + 8..(pos + 8).checked_add(len).ok_or(EspError::Truncated)?;
            if data.end > buf.len() {
                return Err(EspError::Truncated);
            }
            pos = data.end;
            segments.push(Segment { load_addr, data });
        }
        let checksum_pos = pos | 15;
        let hash_appended = buf[23] != 0;
        let len = checksum_pos + 1 + if hash_appended { 32 } else { 0 };
        if len > buf.len() {
            return Err(EspError::Truncated);
        }
        Ok(Self {
            chip_id: u16::from_le_bytes([buf[12], buf[13]]),
            hash_appended,
            segments,
            checksum_pos,
            len,
        })
    }

    /// XOR checksum over all segment data of `buf`.
    pub fn checksum(&self, buf: &[u8]) -> u8 {
        let xor = |acc, s: &Segment| buf[s.data.clone()].iter().fold(acc, |a, b| a ^ b);
        self.segments.iter().fold(CHECKSUM_INIT, xor)
    }

    /// Parses `buf` that must be exactly the image and checks checksum and
    /// appended hash.
    pub fn validate(buf: &[u8]) -> Result<Self, EspError> {
        let img = Self::parse(buf)?;
        if img.len != buf.len() {
            return Err(EspError::Trailing);
        }
        if buf[img.checksum_pos] != img.checksum(buf) {
            return Err(EspError::BadChecksum);
        }
        if img.hash_appended
            && buf[img.checksum_pos + 1..] != Sha256::digest(&buf[..=img.checksum_pos])[..]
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
}

/// Finds the application in a file: a plain app image (`0..len`) or the app
/// at 0x10000 of a merged full-flash image (`0x10000..0x10000+len`). The
/// application is recognized by the app descriptor magic at its offset 0x20
/// (a bootloader at 0 is not one).
pub fn find_app(buf: &[u8]) -> Option<Range<usize>> {
    [0, APP_FLASH_OFFSET].into_iter().find_map(|start| {
        let app = buf.get(start..)?;
        let img = EspImage::parse(app).ok()?;
        let magic = app.get(APP_DESC_OFFSET..APP_DESC_OFFSET + 4)?;
        (magic == APP_DESC_MAGIC.to_le_bytes()).then_some(start..start + img.len)
    })
}
