//! The signature sector of ESP32 Secure Boot V2 (RSA-3072-PSS): block layout,
//! key ids, the streaming image digest and verification.
//!
//! The sector is 4096 bytes behind the 4096-aligned ESP image: three blocks of
//! 1216 bytes, the rest 0xFF. See `docs/firmware-signing.md`.

use core::fmt;

use rsa::{BigUint, Pss, RsaPublicKey};
use sha2::{Digest as _, Sha256};

use crate::le32;

/// Size of the signature sector, and the alignment of its offset.
pub const SECTOR_SIZE: usize = 4096;
/// Size of one signature block.
pub const SIG_BLOCK_SIZE: usize = 1216;
/// Signature blocks per sector.
pub const BLOCK_COUNT: usize = 3;
/// Size of the key material that the key id covers (n, e, rinv, m').
pub const KEY_MATERIAL_LEN: usize = 776;

/// Block magic.
const BLOCK_MAGIC: u8 = 0xe7;
/// Block version: RSA-3072-PSS.
const BLOCK_VERSION: u8 = 2;

pub(crate) const O_DIGEST: usize = 4;
pub(crate) const O_N: usize = 36;
const O_E: usize = 420;
pub(crate) const O_SIG: usize = 812;
pub(crate) const O_CRC: usize = 1196;
/// Length of the modulus, rinv and signature (3072 bits).
pub(crate) const N_LEN: usize = 384;
const SALT_LEN: usize = 32;

/// CRC-32 (zlib/IEEE) of `data`.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

/// Key id: SHA-256 of the key material (n, e, rinv, m' as in a signature
/// block, bytes 36..812); equal to the Secure Boot public key digest.
pub fn key_id_of(material: &[u8; KEY_MATERIAL_LEN]) -> [u8; 32] {
    Sha256::digest(material).into()
}

/// A present signature block: magic, version and CRC are right.
#[derive(Clone, Copy)]
pub struct SigBlock<'a>(&'a [u8; SIG_BLOCK_SIZE]);

impl fmt::Debug for SigBlock<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigBlock").finish_non_exhaustive()
    }
}

impl<'a> SigBlock<'a> {
    /// The block if `raw` (at least 1216 bytes) is present, else `None`
    /// (an 0xFF block, a block with a broken CRC or another version).
    pub fn parse(raw: &'a [u8]) -> Option<Self> {
        let raw: &[u8; SIG_BLOCK_SIZE] = raw.get(..SIG_BLOCK_SIZE)?.try_into().ok()?;
        (raw[0] == BLOCK_MAGIC
            && raw[1] == BLOCK_VERSION
            && le32(raw, O_CRC) == crc32(&raw[..O_CRC]))
        .then_some(Self(raw))
    }

    pub fn as_bytes(&self) -> &'a [u8; SIG_BLOCK_SIZE] {
        self.0
    }

    /// The image digest the block claims to sign.
    pub fn digest(&self) -> &'a [u8; 32] {
        self.0[O_DIGEST..O_DIGEST + 32].try_into().unwrap()
    }

    /// RSA modulus, little-endian.
    pub fn modulus(&self) -> &'a [u8; N_LEN] {
        self.0[O_N..O_N + N_LEN].try_into().unwrap()
    }

    pub fn exponent(&self) -> u32 {
        le32(self.0, O_E)
    }

    /// n, e, rinv, m' (bytes 36..812), the input of the key id.
    pub fn key_material(&self) -> &'a [u8; KEY_MATERIAL_LEN] {
        self.0[O_N..O_SIG].try_into().unwrap()
    }

    pub fn key_id(&self) -> [u8; 32] {
        key_id_of(self.key_material())
    }

    /// RSA-PSS signature, little-endian (byte-reversed).
    pub fn signature(&self) -> &'a [u8; N_LEN] {
        self.0[O_SIG..O_SIG + N_LEN].try_into().unwrap()
    }
}

/// The three blocks of a sector; `None` = not present (empty).
pub fn parse_sector(sector: &[u8; SECTOR_SIZE]) -> [Option<SigBlock<'_>>; BLOCK_COUNT] {
    core::array::from_fn(|i| SigBlock::parse(&sector[i * SIG_BLOCK_SIZE..]))
}

// ---------------------------------------------------------------------------
// Digest

/// Streaming image digest: SHA-256 over everything before the signature
/// sector (the ESP image and its 0xFF padding to the 4096 boundary).
#[derive(Clone)]
pub struct Digest {
    hasher: Sha256,
    pos: usize,
}

impl Default for Digest {
    fn default() -> Self {
        Self::new()
    }
}

impl Digest {
    pub fn new() -> Self {
        Self {
            hasher: Sha256::new(),
            pos: 0,
        }
    }

    /// Bytes seen so far.
    pub fn position(&self) -> usize {
        self.pos
    }

    /// Hashes the next chunk, in order, of any size.
    pub fn update(&mut self, chunk: &[u8]) {
        self.pos += chunk.len();
        self.hasher.update(chunk);
    }

    pub fn finalize(self) -> [u8; 32] {
        self.hasher.finalize().into()
    }
}

// ---------------------------------------------------------------------------
// Verification

/// Why a block's signature is not valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    /// The block signs another digest than the image's.
    DigestMismatch,
    /// n or e is not an acceptable RSA public key.
    BadKey,
    BadSignature,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            VerifyError::DigestMismatch => "block signs another image digest",
            VerifyError::BadKey => "invalid RSA public key in block",
            VerifyError::BadSignature => "RSA-PSS signature does not verify",
        })
    }
}

impl core::error::Error for VerifyError {}

/// The RSA public key of a block (n little-endian, e).
pub(crate) fn public_key(n_le: &[u8; N_LEN], e: u32) -> Option<RsaPublicKey> {
    RsaPublicKey::new(BigUint::from_bytes_le(n_le), BigUint::from(e)).ok()
}

/// Checks the block's own RSA-PSS signature (SHA-256, MGF1-SHA-256, salt 32)
/// over `digest` with the key in the block, and that the block signs
/// `digest`. Does not ask whether the key is trusted.
pub fn verify_block_signature(block: &SigBlock<'_>, digest: &[u8; 32]) -> Result<(), VerifyError> {
    if block.digest() != digest {
        return Err(VerifyError::DigestMismatch);
    }
    let key = public_key(block.modulus(), block.exponent()).ok_or(VerifyError::BadKey)?;
    let mut sig = *block.signature();
    sig.reverse();
    key.verify(Pss::new_with_salt::<Sha256>(SALT_LEN), digest, &sig)
        .map_err(|_| VerifyError::BadSignature)
}

/// State of one block of a verified sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockStatus {
    /// Not present.
    Empty,
    /// Present, but its key id is not in the trusted list (not verified).
    Untrusted,
    /// Valid signature by the trusted key with this index.
    Valid(usize),
    /// Block by the trusted key with this index, but the digest differs from
    /// the image's or the signature does not verify.
    Bad(usize),
}

/// Overall result of a sector check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// At least one valid signature by a trusted key.
    Signed,
    /// No present block.
    Unsigned,
    /// Blocks present, none by a trusted key.
    Untrusted,
    /// No valid signature, and at least one block by a trusted key is bad.
    Invalid,
}

/// Result of [`verify_sector`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectorReport {
    pub blocks: [BlockStatus; BLOCK_COUNT],
}

impl SectorReport {
    /// Indexes into the trusted key list with a valid signature, each once,
    /// in block order.
    pub fn signed_by(&self) -> impl Iterator<Item = usize> + '_ {
        self.blocks.iter().enumerate().filter_map(|(i, b)| match b {
            BlockStatus::Valid(k) if !self.blocks[..i].contains(&BlockStatus::Valid(*k)) => {
                Some(*k)
            }
            _ => None,
        })
    }

    /// Whether the trusted key with this index signed validly.
    pub fn is_signed_by(&self, index: usize) -> bool {
        self.blocks.contains(&BlockStatus::Valid(index))
    }

    pub fn outcome(&self) -> Outcome {
        let any = |f: fn(&BlockStatus) -> bool| self.blocks.iter().any(f);
        if any(|b| matches!(b, BlockStatus::Valid(_))) {
            Outcome::Signed
        } else if any(|b| matches!(b, BlockStatus::Bad(_))) {
            Outcome::Invalid
        } else if any(|b| matches!(b, BlockStatus::Untrusted)) {
            Outcome::Untrusted
        } else {
            Outcome::Unsigned
        }
    }
}

/// Checks the three blocks of `sector` against the image `digest` (SHA-256 of
/// everything before the sector, see [`Digest`]) and the trusted key ids.
/// Only blocks by trusted keys are verified (an RSA verification takes
/// a while on the ESP32).
pub fn verify_sector(
    digest: &[u8; 32],
    sector: &[u8; SECTOR_SIZE],
    trusted: &[[u8; 32]],
) -> SectorReport {
    let blocks = parse_sector(sector).map(|b| {
        let Some(block) = b else {
            return BlockStatus::Empty;
        };
        let id = block.key_id();
        match trusted.iter().position(|t| *t == id) {
            None => BlockStatus::Untrusted,
            Some(k) => match verify_block_signature(&block, digest) {
                Ok(()) => BlockStatus::Valid(k),
                Err(_) => BlockStatus::Bad(k),
            },
        }
    });
    SectorReport { blocks }
}
