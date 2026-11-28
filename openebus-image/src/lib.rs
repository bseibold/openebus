//! Signed openebus firmware images.
//!
//! Every firmware image carries a [`Block`] with build metadata and up to four
//! Ed25519 signatures. This crate defines the layout, parses it, computes the
//! image digest while the image streams past ([`Digest`]) and verifies the
//! signatures against trusted public keys ([`verify`]). The format is
//! specified in `docs/firmware-signing.md`.
//!
//! The default build is `no_std` without `alloc` (firmware and
//! `openebus-device`). Feature `sign` adds what the host tools need: signing
//! ([`sign::sign_image`]), ESP image checksum/hash handling ([`esp`]) and key
//! files ([`keys`]).

#![cfg_attr(not(any(feature = "sign", test)), no_std)]

use core::fmt;
use core::ops::Range;

use sha2::{Digest as _, Sha256};

#[cfg(feature = "sign")]
pub mod esp;
#[cfg(feature = "sign")]
pub mod keys;
#[cfg(feature = "sign")]
pub mod sign;
#[cfg(test)]
mod tests;

/// Image offset of the ESP app descriptor (start of segment 0 data).
pub const APP_DESC_OFFSET: usize = 0x20;
/// Magic word of the ESP app descriptor (little-endian `u32` at 0x20).
pub const APP_DESC_MAGIC: u32 = 0xabcd_5432;
/// Image offset of the firmware block.
pub const BLOCK_OFFSET: usize = 0x120;
/// Size of the firmware block.
pub const BLOCK_SIZE: usize = 416;
/// Size of the metadata part of the block.
pub const METADATA_SIZE: usize = 128;
/// Number of signature slots.
pub const SLOT_COUNT: usize = 4;
/// Size of a signature slot (8 byte key id, 64 byte signature).
pub const SLOT_SIZE: usize = 72;
/// Image offset of the first signature slot.
pub const SLOTS_START: usize = BLOCK_OFFSET + METADATA_SIZE;
/// Image offset behind the last signature slot.
pub const SLOTS_END: usize = SLOTS_START + SLOT_COUNT * SLOT_SIZE;
/// Number of image bytes needed to parse the metadata and the slots.
pub const HEADER_LEN: usize = SLOTS_END;
/// Block magic.
pub const MAGIC: [u8; 4] = *b"OEFW";
/// Block format version.
pub const FORMAT: u16 = 1;
/// Prefix of the signed message.
pub const SIGNING_CONTEXT: &[u8; 15] = b"openebus-fw-v1\0";
/// Bytes at the end of an image that are not signed (XOR checksum byte and
/// appended SHA-256).
pub const TRAILER_LEN: usize = 33;
/// Block flag: built from a dirty work tree.
pub const FLAG_DIRTY: u16 = 1;

/// Image offsets of the signature slots.
const SLOTS: Range<usize> = SLOTS_START..SLOTS_END;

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
const O_SIGNED_LEN: usize = 104;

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
    /// `signed_len` is unset, too small, or does not match the image size.
    SignedLen,
    /// No slot holds a valid signature by a trusted key.
    NoValidSignature,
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
            Error::SignedLen => f.write_str("signed length missing or not the image size"),
            Error::NoValidSignature => f.write_str("no valid signature by a trusted key"),
        }
    }
}

#[cfg(any(feature = "sign", test))]
impl std::error::Error for Error {}

// ---------------------------------------------------------------------------
// Block (compile-time construction)

/// The firmware block as stored in the image: 416 plain bytes, little-endian
/// layout independent of the host. Put it in a `static` with
/// `#[used] #[unsafe(link_section = ".flash.appdesc.oefw")]`.
///
/// All fields except `signed_len` and the slots are set by [`Block::new`];
/// the signing tool fills in the rest.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Block([u8; BLOCK_SIZE]);

const _: () = assert!(core::mem::size_of::<Block>() == BLOCK_SIZE);
const _: () = assert!(SLOTS_END - BLOCK_OFFSET == BLOCK_SIZE);

impl Block {
    /// Builds an unsigned block at compile time.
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

    /// The metadata of this block (as compiled: unsigned, `signed_len` 0).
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

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn le32(b: &[u8], at: usize) -> u32 {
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

/// The metadata of a firmware block (bytes 0..128), checked.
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
    /// Image bytes covered by the signatures; 0 while unsigned.
    pub signed_len: u32,
}

impl<'a> Metadata<'a> {
    /// Parses the metadata from the start of an image (at least
    /// [`HEADER_LEN`] bytes). Checks the app descriptor magic, the block
    /// magic, format, block size and text fields.
    pub fn parse(image: &'a [u8]) -> Result<Self, Error> {
        if image.len() < HEADER_LEN {
            return Err(Error::TooShort);
        }
        if le32(image, APP_DESC_OFFSET) != APP_DESC_MAGIC {
            return Err(Error::AppDescMagic);
        }
        Self::from_block_bytes(&image[BLOCK_OFFSET..HEADER_LEN])
    }

    /// Parses the metadata from the 416 block bytes (as in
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
            signed_len: le32(block, O_SIGNED_LEN),
        })
    }

    /// Whether the build was from a dirty work tree.
    pub fn dirty(&self) -> bool {
        self.flags & FLAG_DIRTY != 0
    }
}

/// One signature slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    /// First 8 bytes of SHA-256 of the public key; all zero = empty.
    pub key_id: [u8; 8],
    pub signature: [u8; 64],
}

impl Slot {
    pub fn is_empty(&self) -> bool {
        self.key_id == [0; 8]
    }
}

/// Reads the four slots from the start of an image (at least [`HEADER_LEN`]
/// bytes).
pub fn slots(image: &[u8]) -> Result<[Slot; SLOT_COUNT], Error> {
    let raw = image.get(SLOTS).ok_or(Error::TooShort)?;
    Ok(core::array::from_fn(|i| {
        let s = &raw[i * SLOT_SIZE..(i + 1) * SLOT_SIZE];
        Slot {
            key_id: s[..8].try_into().unwrap(),
            signature: s[8..].try_into().unwrap(),
        }
    }))
}

/// Key id: the first 8 bytes of SHA-256 of the public key.
pub fn key_id(public_key: &[u8; 32]) -> [u8; 8] {
    Sha256::digest(public_key)[..8].try_into().unwrap()
}

// ---------------------------------------------------------------------------
// Digest and verification

/// Streaming image digest: SHA-256 over `image[0..0x1a0] || image[0x2c0..signed_len]`.
///
/// Feed the image in order in chunks of any size; bytes in the slot range and
/// at or beyond `signed_len` are skipped.
#[derive(Clone)]
pub struct Digest {
    hasher: Sha256,
    pos: usize,
    signed_len: usize,
}

impl Digest {
    /// `signed_len` must lie behind the slots ([`Error::SignedLen`] otherwise).
    pub fn new(signed_len: u32) -> Result<Self, Error> {
        let signed_len = signed_len as usize;
        if signed_len < SLOTS_END {
            return Err(Error::SignedLen);
        }
        Ok(Self {
            hasher: Sha256::new(),
            pos: 0,
            signed_len,
        })
    }

    /// Image bytes seen so far.
    pub fn position(&self) -> usize {
        self.pos
    }

    /// Hashes the next chunk of the image.
    pub fn update(&mut self, chunk: &[u8]) {
        let start = self.pos;
        let end = start.saturating_add(chunk.len());
        self.pos = end;
        for (from, to) in [(0, SLOTS_START), (SLOTS_END, self.signed_len)] {
            let (lo, hi) = (from.max(start), to.min(end));
            if lo < hi {
                self.hasher.update(&chunk[lo - start..hi - start]);
            }
        }
    }

    pub fn finalize(self) -> [u8; 32] {
        self.hasher.finalize().into()
    }
}

/// The message each slot signs: [`SIGNING_CONTEXT`] followed by the digest.
pub fn message(digest: &[u8; 32]) -> [u8; 47] {
    let mut m = [0; 47];
    m[..15].copy_from_slice(SIGNING_CONTEXT);
    m[15..].copy_from_slice(digest);
    m
}

/// Which trusted keys signed an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedBy([Option<usize>; SLOT_COUNT]);

impl SignedBy {
    /// A result with the given trusted key indexes (at most [`SLOT_COUNT`],
    /// duplicates ignored); mainly for tests and status reporting.
    pub fn from_indexes(indexes: &[usize]) -> Self {
        let mut by = SignedBy([None; SLOT_COUNT]);
        let mut n = 0;
        for &i in indexes {
            if n < SLOT_COUNT && !by.contains(i) {
                by.0[n] = Some(i);
                n += 1;
            }
        }
        by
    }

    /// Indexes into the trusted key list, each at most once, in slot order.
    pub fn keys(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().copied().flatten()
    }

    /// Whether the trusted key with this index signed.
    pub fn contains(&self, index: usize) -> bool {
        self.0.contains(&Some(index))
    }
}

/// Checks the slots against the trusted keys. Succeeds if at least one slot
/// holds a valid signature of `digest` by a trusted key.
pub fn verify(
    digest: &[u8; 32],
    slots: &[Slot; SLOT_COUNT],
    trusted_keys: &[[u8; 32]],
) -> Result<SignedBy, Error> {
    let msg = message(digest);
    let mut by = SignedBy([None; SLOT_COUNT]);
    let mut n = 0;
    for slot in slots.iter().filter(|s| !s.is_empty()) {
        let sig = ed25519_compact::Signature::new(slot.signature);
        for (i, key) in trusted_keys.iter().enumerate() {
            if key_id(key) != slot.key_id || by.contains(i) {
                continue;
            }
            if ed25519_compact::PublicKey::new(*key)
                .verify(msg, &sig)
                .is_ok()
            {
                by.0[n] = Some(i);
                n += 1;
            }
        }
    }
    if n == 0 {
        Err(Error::NoValidSignature)
    } else {
        Ok(by)
    }
}

/// Verifies a whole in-memory image (exactly the ESP image, see
/// [`sign::sign_merged`] for merged images).
pub fn verify_image(image: &[u8], trusted_keys: &[[u8; 32]]) -> Result<SignedBy, Error> {
    let meta = Metadata::parse(image)?;
    if meta.signed_len as usize + TRAILER_LEN != image.len() {
        return Err(Error::SignedLen);
    }
    let mut digest = Digest::new(meta.signed_len)?;
    digest.update(image);
    verify(&digest.finalize(), &slots(image)?, trusted_keys)
}
