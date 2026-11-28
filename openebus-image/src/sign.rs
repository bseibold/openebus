//! Signing of firmware images (host only).

use core::fmt;
use core::ops::Range;

use ed25519_compact::{KeyPair, Seed};

use crate::esp::{self, EspError, EspImage};
use crate::{
    BLOCK_OFFSET, Digest, Error, Metadata, SLOT_COUNT, SLOT_SIZE, SLOTS_START, TRAILER_LEN, key_id,
    message, slots,
};

/// Offset of `signed_len` in the image.
const SIGNED_LEN_AT: usize = BLOCK_OFFSET + 104;

/// Why an image was not signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignError {
    Esp(EspError),
    Image(Error),
    /// The ESP image has no appended hash, so the signed length would not be
    /// image length - 33.
    NoAppendedHash,
    /// Already signed, but `signed_len` is not the image length - 33.
    SignedLenMismatch {
        have: u32,
        expected: u32,
    },
    /// This key already has a slot.
    DuplicateKey,
    /// All slots are used.
    SlotsFull,
    /// Neither a plain nor a merged application image.
    NoApp,
}

impl fmt::Display for SignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SignError::Esp(e) => e.fmt(f),
            SignError::Image(e) => e.fmt(f),
            SignError::NoAppendedHash => f.write_str("ESP image has no appended SHA-256"),
            SignError::SignedLenMismatch { have, expected } => {
                write!(f, "signed length {have} does not match image ({expected})")
            }
            SignError::DuplicateKey => f.write_str("image is already signed with this key"),
            SignError::SlotsFull => f.write_str("all signature slots are used"),
            SignError::NoApp => f.write_str("no application image found"),
        }
    }
}

impl std::error::Error for SignError {}

impl From<EspError> for SignError {
    fn from(e: EspError) -> Self {
        Self::Esp(e)
    }
}

impl From<Error> for SignError {
    fn from(e: Error) -> Self {
        Self::Image(e)
    }
}

/// Where a signature went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signed {
    pub slot: usize,
    pub key_id: [u8; 8],
}

/// Signs the application image `image` (exactly the ESP image) with the
/// secret seed: sets `signed_len` if no slot is used yet, fills the first
/// empty slot and recomputes checksum and appended hash.
pub fn sign_image(image: &mut [u8], secret: &[u8; 32]) -> Result<Signed, SignError> {
    let esp = EspImage::validate(image)?;
    if !esp.hash_appended {
        return Err(SignError::NoAppendedHash);
    }
    let signed_len = (image.len() - TRAILER_LEN) as u32;
    let meta = Metadata::parse(image)?;
    let slots = slots(image)?;
    let first_empty = slots.iter().position(|s| s.is_empty());
    let used = slots.iter().any(|s| !s.is_empty());
    if used && meta.signed_len != signed_len {
        return Err(SignError::SignedLenMismatch {
            have: meta.signed_len,
            expected: signed_len,
        });
    }
    let pair = KeyPair::from_seed(Seed::new(*secret));
    let id = key_id(&pair.pk);
    if slots.iter().any(|s| s.key_id == id) {
        return Err(SignError::DuplicateKey);
    }
    let slot = first_empty.ok_or(SignError::SlotsFull)?;
    image[SIGNED_LEN_AT..SIGNED_LEN_AT + 4].copy_from_slice(&signed_len.to_le_bytes());

    let mut digest = Digest::new(signed_len)?;
    digest.update(image);
    let signature = pair.sk.sign(message(&digest.finalize()), None);
    let at = SLOTS_START + slot * SLOT_SIZE;
    image[at..at + 8].copy_from_slice(&id);
    image[at + 8..at + SLOT_SIZE].copy_from_slice(signature.as_ref());
    esp.fix(image);
    debug_assert!(slot < SLOT_COUNT);
    Ok(Signed { slot, key_id: id })
}

/// Signs the application inside `buf`, which is a plain app image or a merged
/// full-flash image (see [`esp::find_app`]). Returns the application range.
pub fn sign_merged(buf: &mut [u8], secret: &[u8; 32]) -> Result<(Range<usize>, Signed), SignError> {
    let range = esp::find_app(buf).ok_or(SignError::NoApp)?;
    let signed = sign_image(&mut buf[range.clone()], secret)?;
    Ok((range, signed))
}
