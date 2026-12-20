//! Signed openebus firmware images.
//!
//! A firmware image is an ESP application image with a 128-byte metadata
//! [`Block`] at offset 0x120 and, behind it, a 4096-byte *signature sector* in
//! the format of ESP32 Secure Boot V2 with up to three RSA-3072-PSS
//! signatures. This crate parses the metadata ([`Metadata`]), walks the ESP
//! image to find the signature sector ([`esp::walk`]), computes the image
//! digest while the image streams past ([`Digest`]) and verifies the signature
//! blocks against trusted key ids ([`verify_sector`]). The format is specified
//! in `docs/firmware-signing.md`.
//!
//! The default build is `no_std` + `alloc` (firmware and `openebus-device`).
//! Feature `sign` adds what the host tools need: key generation and PEM key
//! files ([`keys`]), signing ([`sign`]) and full ESP image validation
//! ([`esp::EspImage`]).

#![cfg_attr(not(any(feature = "std", test)), no_std)]

extern crate alloc;

use core::fmt;

pub mod blob;
pub mod esp;
#[cfg(feature = "sign")]
pub mod keys;
pub mod sector;
#[cfg(feature = "sign")]
pub mod sign;
#[cfg(feature = "sign")]
pub mod synthetic;
#[cfg(test)]
mod tests;

pub use sector::{
    BLOCK_COUNT, BlockStatus, Digest, KEY_MATERIAL_LEN, Outcome, SECTOR_SIZE, SIG_BLOCK_SIZE,
    SectorReport, SigBlock, key_id_of, parse_sector, verify_block_signature, verify_sector,
};

/// Image offset of the ESP app descriptor (start of segment 0 data).
pub const APP_DESC_OFFSET: usize = 0x20;
/// Magic word of the ESP app descriptor (little-endian `u32` at 0x20).
pub const APP_DESC_MAGIC: u32 = 0xabcd_5432;
/// Image offset of the `secure_version` field (`u32`) of the app descriptor.
pub const SECURE_VERSION_OFFSET: usize = 0x24;
/// Image offset of the metadata block.
pub const BLOCK_OFFSET: usize = 0x120;
/// Size of the metadata block.
pub const BLOCK_SIZE: usize = 128;
/// Number of image bytes needed to parse the metadata ([`Metadata::parse`]).
pub const HEADER_LEN: usize = BLOCK_OFFSET + BLOCK_SIZE;
/// Block magic.
pub const MAGIC: [u8; 4] = *b"OEFW";
/// Block format version.
pub const FORMAT: u16 = 1;
/// Block flag: built from a dirty work tree.
pub const FLAG_DIRTY: u16 = 1;

// Offsets inside the block.
const O_FORMAT: usize = 4;
const O_FLAGS: usize = 6;
const O_SIZE: usize = 8;
const O_CHIP: usize = 10;
const O_BOARD: usize = 16;
const O_VERSION: usize = 32;
const O_CHANNEL: usize = 64;
const O_COMMIT: usize = 80;
const O_BUILD_TIME: usize = 96;

/// Why an image or block is rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Fewer than [`HEADER_LEN`] bytes.
    TooShort,
    /// No app descriptor magic at 0x20.
    AppDescMagic,
    /// No `OEFW` magic at 0x120.
    BlockMagic,
    /// Unknown format version.
    Format(u16),
    /// Block size field is not [`BLOCK_SIZE`].
    BlockSize(u16),
    /// A text field is not NUL-terminated, not NUL-padded or not UTF-8.
    Text(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::TooShort => f.write_str("image too short"),
            Error::AppDescMagic => f.write_str("no app descriptor magic at 0x20"),
            Error::BlockMagic => f.write_str("no openebus firmware block at 0x120"),
            Error::Format(v) => write!(f, "unsupported block format {v}"),
            Error::BlockSize(v) => write!(f, "unexpected block size {v}"),
            Error::Text(name) => write!(f, "invalid text field {name}"),
        }
    }
}

impl core::error::Error for Error {}

// ---------------------------------------------------------------------------
// Block (compile-time construction)

/// The metadata block as stored in the image: 128 plain bytes, little-endian
/// layout independent of the host. Put it in a `static` with
/// `#[used] #[unsafe(link_section = ".flash.appdesc.oefw")]`.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Block([u8; BLOCK_SIZE]);

const _: () = assert!(core::mem::size_of::<Block>() == BLOCK_SIZE);

impl Block {
    /// Builds the block at compile time.
    ///
    /// The text arguments are NUL-padded to their field widths (16, 32, 16,
    /// 16 bytes); a text that does not leave the last byte NUL, or that
    /// contains a NUL, fails compilation when evaluated in a const context.
    pub const fn new(
        board: &str,
        version: &str,
        channel: &str,
        commit: &str,
        chip_id: u16,
        flags: u16,
        build_time: u64,
    ) -> Self {
        let mut b = [0u8; BLOCK_SIZE];
        put(&mut b, 0, &MAGIC);
        put(&mut b, O_FORMAT, &FORMAT.to_le_bytes());
        put(&mut b, O_FLAGS, &flags.to_le_bytes());
        put(&mut b, O_SIZE, &(BLOCK_SIZE as u16).to_le_bytes());
        put(&mut b, O_CHIP, &chip_id.to_le_bytes());
        put_text(&mut b, O_BOARD, 16, board);
        put_text(&mut b, O_VERSION, 32, version);
        put_text(&mut b, O_CHANNEL, 16, channel);
        put_text(&mut b, O_COMMIT, 16, commit);
        put(&mut b, O_BUILD_TIME, &build_time.to_le_bytes());
        Block(b)
    }

    /// The metadata of this block.
    pub fn metadata(&self) -> Result<Metadata<'_>, Error> {
        Metadata::from_block_bytes(&self.0)
    }

    /// The block bytes as they appear in the image.
    pub const fn as_bytes(&self) -> &[u8; BLOCK_SIZE] {
        &self.0
    }
}

const fn put(buf: &mut [u8; BLOCK_SIZE], at: usize, src: &[u8]) {
    let mut i = 0;
    while i < src.len() {
        buf[at + i] = src[i];
        i += 1;
    }
}

const fn put_text(buf: &mut [u8; BLOCK_SIZE], at: usize, width: usize, s: &str) {
    let s = s.as_bytes();
    assert!(s.len() < width, "text does not fit its block field");
    let mut i = 0;
    while i < s.len() {
        assert!(s[i] != 0, "text contains NUL");
        i += 1;
    }
    put(buf, at, s);
}

// ---------------------------------------------------------------------------
// Parsing

pub(crate) fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

pub(crate) fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Text field: UTF-8 up to the first NUL, NUL-padded to `width`, last byte NUL.
fn text<'a>(b: &'a [u8], at: usize, width: usize, name: &'static str) -> Result<&'a str, Error> {
    let field = &b[at..at + width];
    let len = field
        .iter()
        .position(|&c| c == 0)
        .ok_or(Error::Text(name))?;
    if field[len..].iter().any(|&c| c != 0) {
        return Err(Error::Text(name));
    }
    core::str::from_utf8(&field[..len]).map_err(|_| Error::Text(name))
}

/// The metadata of a firmware block, checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata<'a> {
    pub format: u16,
    pub flags: u16,
    /// ESP chip id as in the image header (ESP32-C3 = 5).
    pub chip_id: u16,
    pub board: &'a str,
    pub version: &'a str,
    pub channel: &'a str,
    pub commit: &'a str,
    /// Unix seconds.
    pub build_time: u64,
}

impl<'a> Metadata<'a> {
    /// Parses the metadata from the start of an image (at least
    /// [`HEADER_LEN`] bytes). Checks the app descriptor magic, the block
    /// magic, format, block size and text fields.
    pub fn parse(image_prefix: &'a [u8]) -> Result<Self, Error> {
        if image_prefix.len() < HEADER_LEN {
            return Err(Error::TooShort);
        }
        if le32(image_prefix, APP_DESC_OFFSET) != APP_DESC_MAGIC {
            return Err(Error::AppDescMagic);
        }
        Self::from_block_bytes(&image_prefix[BLOCK_OFFSET..HEADER_LEN])
    }

    /// Parses the metadata from the 128 block bytes (as in
    /// [`Block::as_bytes`]).
    pub fn from_block_bytes(block: &'a [u8]) -> Result<Self, Error> {
        if block.len() < BLOCK_SIZE {
            return Err(Error::TooShort);
        }
        if block[..4] != MAGIC {
            return Err(Error::BlockMagic);
        }
        let format = le16(block, O_FORMAT);
        if format != FORMAT {
            return Err(Error::Format(format));
        }
        let size = le16(block, O_SIZE);
        if size as usize != BLOCK_SIZE {
            return Err(Error::BlockSize(size));
        }
        let t = u64::from_le_bytes(block[O_BUILD_TIME..O_BUILD_TIME + 8].try_into().unwrap());
        Ok(Self {
            format,
            flags: le16(block, O_FLAGS),
            chip_id: le16(block, O_CHIP),
            board: text(block, O_BOARD, 16, "board")?,
            version: text(block, O_VERSION, 32, "version")?,
            channel: text(block, O_CHANNEL, 16, "channel")?,
            commit: text(block, O_COMMIT, 16, "commit")?,
            build_time: t,
        })
    }

    /// Whether the build was from a dirty work tree.
    pub fn dirty(&self) -> bool {
        self.flags & FLAG_DIRTY != 0
    }
}

/// The `secure_version` of the ESP app descriptor (`u32` at image offset
/// 0x24). `image_prefix` needs at least 0x28 bytes; the app descriptor magic
/// at 0x20 is checked.
pub fn secure_version(image_prefix: &[u8]) -> Result<u32, Error> {
    if image_prefix.len() < SECURE_VERSION_OFFSET + 4 {
        return Err(Error::TooShort);
    }
    if le32(image_prefix, APP_DESC_OFFSET) != APP_DESC_MAGIC {
        return Err(Error::AppDescMagic);
    }
    Ok(le32(image_prefix, SECURE_VERSION_OFFSET))
}
