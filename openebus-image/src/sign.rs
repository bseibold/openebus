//! Signing of firmware images (host only).

use core::fmt;

use rsa::{Pss, RsaPrivateKey};
use sha2::Sha256;

use crate::esp::{EspError, EspImage};
use crate::keys::{self, KeyError};
use crate::sector::{
    BLOCK_COUNT, N_LEN, O_CRC, O_DIGEST, O_N, O_SIG, SECTOR_SIZE, SIG_BLOCK_SIZE, SigBlock, crc32,
};
use crate::{Digest, Error, Metadata};

/// Why an image was not signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignError {
    Esp(EspError),
    Image(Error),
    Key(KeyError),
    /// This key already has a block.
    DuplicateKey,
    /// All three blocks are used.
    Full,
    /// An existing block signs another digest: the image was modified after
    /// signing.
    DigestMismatch,
    /// A present block follows an empty one.
    SectorGap,
    /// The RSA signature could not be made.
    Sign(String),
}

impl fmt::Display for SignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SignError::Esp(e) => e.fmt(f),
            SignError::Image(e) => e.fmt(f),
            SignError::Key(e) => e.fmt(f),
            SignError::DuplicateKey => f.write_str("image is already signed with this key"),
            SignError::Full => f.write_str("all three signature blocks are used"),
            SignError::DigestMismatch => f.write_str(
                "an existing signature does not match the image (modified after signing?)",
            ),
            SignError::SectorGap => f.write_str("signature sector has a gap between blocks"),
            SignError::Sign(e) => write!(f, "signing failed: {e}"),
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

impl From<KeyError> for SignError {
    fn from(e: KeyError) -> Self {
        Self::Key(e)
    }
}

/// Where a signature went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signed {
    /// Index of the new block (0..3).
    pub index: usize,
    pub key_id: [u8; 32],
    /// The image digest that was signed.
    pub digest: [u8; 32],
}

/// Splits a file into the signed data and its signature sector, if the file
/// is already signed: its length is a multiple of 4096 and the last 4096
/// bytes start with a present block.
pub fn split_signed(file: &[u8]) -> Option<(&[u8], &[u8; SECTOR_SIZE])> {
    if file.len() < 2 * SECTOR_SIZE || !file.len().is_multiple_of(SECTOR_SIZE) {
        return None;
    }
    let (data, sector) = file.split_at(file.len() - SECTOR_SIZE);
    SigBlock::parse(sector)?;
    Some((data, sector.try_into().unwrap()))
}

/// Builds the signature block of `key` for `digest`.
fn make_block(key: &RsaPrivateKey, digest: &[u8; 32]) -> Result<[u8; SIG_BLOCK_SIZE], SignError> {
    let public = key.to_public_key();
    let material = keys::key_material(&public)?;
    let mut sig = key
        .sign_with_rng(
            &mut rand_core::OsRng,
            Pss::new_with_salt::<Sha256>(32),
            digest,
        )
        .map_err(|e| SignError::Sign(e.to_string()))?;
    if sig.len() > N_LEN {
        return Err(SignError::Sign("signature too long".into()));
    }
    // big-endian, left-padded to 384 bytes, then reversed
    let mut sig_be = vec![0u8; N_LEN - sig.len()];
    sig_be.append(&mut sig);
    sig_be.reverse();

    let mut b = [0u8; SIG_BLOCK_SIZE];
    b[0] = 0xe7;
    b[1] = 2;
    b[O_DIGEST..O_DIGEST + 32].copy_from_slice(digest);
    // n, e, rinv, m' are laid out as in the key material
    debug_assert_eq!(O_N + material.len(), O_SIG);
    b[O_N..O_SIG].copy_from_slice(&material);
    b[O_SIG..O_SIG + N_LEN].copy_from_slice(&sig_be);
    let crc = crc32(&b[..O_CRC]);
    b[O_CRC..O_CRC + 4].copy_from_slice(&crc.to_le_bytes());
    Ok(b)
}

/// Signs `file` with `key`: a plain ESP application image (padded with 0xFF
/// to a 4096 boundary, signature sector appended) or an image that already
/// has a signature sector (the new block is added after the present ones).
/// Returns the new file; see "Signing" in `docs/firmware-signing.md`.
pub fn sign(file: &[u8], key: &RsaPrivateKey) -> Result<(Vec<u8>, Signed), SignError> {
    let (data, mut sector) = match split_signed(file) {
        Some((data, sector)) => (data.to_vec(), sector.to_vec()),
        None => (file.to_vec(), vec![0xff; SECTOR_SIZE]),
    };
    let mut data = data;
    EspImage::validate(&data)?;
    Metadata::parse(&data)?;
    data.resize(data.len().next_multiple_of(SECTOR_SIZE), 0xff);
    let mut digest = Digest::new();
    digest.update(&data);
    let digest = digest.finalize();

    let present: Vec<SigBlock<'_>> = (0..BLOCK_COUNT)
        .map_while(|i| SigBlock::parse(&sector[i * SIG_BLOCK_SIZE..]))
        .collect();
    if (present.len()..BLOCK_COUNT)
        .any(|i| SigBlock::parse(&sector[i * SIG_BLOCK_SIZE..]).is_some())
    {
        return Err(SignError::SectorGap);
    }
    let id = keys::key_id(&key.to_public_key())?;
    if present.iter().any(|b| b.key_id() == id) {
        return Err(SignError::DuplicateKey);
    }
    if present.iter().any(|b| b.digest() != &digest) {
        return Err(SignError::DigestMismatch);
    }
    let index = present.len();
    if index == BLOCK_COUNT {
        return Err(SignError::Full);
    }
    let block = make_block(key, &digest)?;
    sector[index * SIG_BLOCK_SIZE..(index + 1) * SIG_BLOCK_SIZE].copy_from_slice(&block);
    let mut out = data;
    out.extend_from_slice(&sector);
    Ok((
        out,
        Signed {
            index,
            key_id: id,
            digest,
        },
    ))
}

/// Signs a data file that is not a firmware image (a device definition):
/// the file is the data followed by a signature sector over its SHA-256
/// (no padding). A file that already ends in a signature sector over the
/// same data gets the new block after the present ones. See
/// [`crate::blob::split`].
pub fn sign_blob(file: &[u8], key: &RsaPrivateKey) -> Result<(Vec<u8>, Signed), SignError> {
    let (data, mut sector) = match crate::blob::split(file) {
        Some((data, sector)) => (data, sector.to_vec()),
        None => (file, vec![0xff; SECTOR_SIZE]),
    };
    let digest = crate::blob::digest(data);
    let present: Vec<SigBlock<'_>> = (0..BLOCK_COUNT)
        .map_while(|i| SigBlock::parse(&sector[i * SIG_BLOCK_SIZE..]))
        .collect();
    let id = keys::key_id(&key.to_public_key())?;
    if present.iter().any(|b| b.key_id() == id) {
        return Err(SignError::DuplicateKey);
    }
    if present.iter().any(|b| b.digest() != &digest) {
        return Err(SignError::DigestMismatch);
    }
    let index = present.len();
    if index == BLOCK_COUNT {
        return Err(SignError::Full);
    }
    let block = make_block(key, &digest)?;
    sector[index * SIG_BLOCK_SIZE..(index + 1) * SIG_BLOCK_SIZE].copy_from_slice(&block);
    let mut out = data.to_vec();
    out.extend_from_slice(&sector);
    Ok((
        out,
        Signed {
            index,
            key_id: id,
            digest,
        },
    ))
}
