//! Boot self-check: is the firmware image in flash signed by a trusted key?
//!
//! The compiled firmware only contains the block metadata; the signature
//! sector exists only in the flash copy of the image (the signing tool appends
//! it after the build). So the firmware reads its own image back from the app
//! partition it runs from and verifies it like an update
//! (`docs/firmware-signing.md`).
//!
//! Hardware independent: [`check_image`] takes a read callback. The firmware
//! uses the stepwise API ([`begin`], [`ImageCheck`]) to yield to other tasks
//! between chunks.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use openebus_image::{
    BLOCK_OFFSET, BLOCK_SIZE, Block, Digest, HEADER_LEN, Metadata, Outcome, SECTOR_SIZE,
    SectorReport, esp, verify_sector,
};

/// The trusted keys (indexes into the trusted key list) that signed an
/// image, at most 32.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SignedBy(u32);

impl SignedBy {
    pub fn from_indexes(indexes: &[usize]) -> Self {
        Self(
            indexes
                .iter()
                .filter(|&&i| i < 32)
                .fold(0, |acc, &i| acc | 1 << i),
        )
    }

    fn from_report(report: &SectorReport) -> Self {
        Self::from_indexes(&report.signed_by().collect::<Vec<_>>())
    }

    /// The key indexes, ascending.
    pub fn keys(&self) -> impl Iterator<Item = usize> + '_ {
        (0..32).filter(|i| self.0 >> i & 1 != 0)
    }
}

/// Result of checking the running image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureStatus {
    /// Not checked yet (the check runs shortly after boot).
    Pending,
    /// Signed by at least one trusted key (indexes into the trusted keys).
    Signed(SignedBy),
    /// No signature block, e.g. flashed with a plain `espflash flash`.
    Unsigned,
    /// Signature blocks present, but none by a trusted key.
    Untrusted,
    /// A block by a trusted key that does not verify, or a damaged layout
    /// (signature sector, padding).
    Invalid,
    /// The image in flash is not the firmware that is running (other
    /// metadata, or not an openebus image).
    Mismatch,
    /// The image could not be read.
    Error,
}

impl SignatureStatus {
    /// Short name: `pending`, `signed`, `unsigned`, `untrusted`, `invalid`,
    /// `mismatch`, `error`.
    pub fn name(&self) -> &'static str {
        match self {
            SignatureStatus::Pending => "pending",
            SignatureStatus::Signed(_) => "signed",
            SignatureStatus::Unsigned => "unsigned",
            SignatureStatus::Untrusted => "untrusted",
            SignatureStatus::Invalid => "invalid",
            SignatureStatus::Mismatch => "mismatch",
            SignatureStatus::Error => "error",
        }
    }

    /// Names (from `trusted_names`, indexed like the trusted keys) of the
    /// keys that signed; empty unless [`SignatureStatus::Signed`].
    pub fn signers<'a>(&self, trusted_names: &[&'a str]) -> Vec<&'a str> {
        match self {
            SignatureStatus::Signed(by) => by
                .keys()
                .filter_map(|i| trusted_names.get(i).copied())
                .collect(),
            _ => Vec::new(),
        }
    }

    /// One line for humans, e.g. `signed by release`, `signed by test (test
    /// key only)`, `unsigned`.
    pub fn describe(&self, trusted_names: &[&str]) -> String {
        match self {
            SignatureStatus::Signed(_) => {
                let signers = self.signers(trusted_names);
                let list = signers.join(", ");
                if signers == ["test"] {
                    format!("signed by {list} (test key only)")
                } else {
                    format!("signed by {list}")
                }
            }
            SignatureStatus::Pending => String::from("checking"),
            SignatureStatus::Unsigned => String::from("unsigned"),
            SignatureStatus::Untrusted => {
                String::from("untrusted (signed, but not by a key this firmware trusts)")
            }
            SignatureStatus::Invalid => {
                String::from("INVALID (a trusted signature does not verify, or damaged image)")
            }
            SignatureStatus::Mismatch => {
                String::from("not verified (flash image differs from the running firmware)")
            }
            SignatureStatus::Error => String::from("check failed (flash read error)"),
        }
    }
}

/// An image whose header and signature sector were read and that has to be
/// hashed: feed the bytes from [`ImageCheck::position`] to
/// [`ImageCheck::hash_len`], then call [`ImageCheck::finish`].
pub struct ImageCheck {
    digest: Digest,
    sector: Box<[u8; SECTOR_SIZE]>,
    /// End of the ESP image (checksum byte and hash).
    image_len: usize,
    /// Offset of the signature sector = number of bytes the digest covers.
    sector_at: usize,
    /// Everything between the end of the ESP image and the sector is 0xFF.
    padding_ok: bool,
}

impl ImageCheck {
    /// Image bytes already hashed.
    pub fn position(&self) -> usize {
        self.digest.position()
    }

    /// Number of image bytes to hash (the offset of the signature sector).
    pub fn hash_len(&self) -> usize {
        self.sector_at
    }

    /// Hashes the next chunk (in image order, starting at [`position`](Self::position)).
    pub fn update(&mut self, chunk: &[u8]) {
        let start = self.digest.position();
        let pad_from = self.image_len.saturating_sub(start).min(chunk.len());
        if chunk[pad_from..].iter().any(|&b| b != 0xff) {
            self.padding_ok = false;
        }
        self.digest.update(chunk);
    }

    /// The verdict, once [`hash_len`](Self::hash_len) bytes were fed.
    pub fn finish(self, trusted_keys: &[[u8; 32]]) -> SignatureStatus {
        self.finish_with_chip(trusted_keys, &[]).0
    }

    /// As [`finish`](Self::finish), and whether some valid signature is by
    /// one of `chip_keys` (the usable Secure Boot digests in the eFuses),
    /// which need not be trusted by the firmware.
    pub fn finish_with_chip(
        self,
        trusted_keys: &[[u8; 32]],
        chip_keys: &[[u8; 32]],
    ) -> (SignatureStatus, bool) {
        if !self.padding_ok {
            return (SignatureStatus::Invalid, false);
        }
        let digest = self.digest.finalize();
        let status = status_of(&verify_sector(&digest, &self.sector, trusted_keys));
        let chip = !chip_keys.is_empty()
            && verify_sector(&digest, &self.sector, chip_keys).outcome() == Outcome::Signed;
        (status, chip)
    }
}

fn status_of(report: &SectorReport) -> SignatureStatus {
    match report.outcome() {
        Outcome::Signed => SignatureStatus::Signed(SignedBy::from_report(report)),
        Outcome::Unsigned => SignatureStatus::Unsigned,
        Outcome::Untrusted => SignatureStatus::Untrusted,
        Outcome::Invalid => SignatureStatus::Invalid,
    }
}

/// Outcome of looking at the image header and the signature sector.
pub enum Begin {
    /// Decided without hashing the image.
    Done(SignatureStatus),
    /// Hash the image.
    Hash(Box<ImageCheck>),
}

/// Looks at the image behind `read(offset_in_image, buf)`: compares the
/// metadata block (all 128 bytes) with the compiled one, finds the end of
/// the ESP image and reads the signature sector behind it. `partition_size`
/// is the size of the app partition: the sector must lie inside.
///
/// `chip_keys` are the Secure Boot digests of the chip (empty without Secure
/// Boot): an image signed only by those is still hashed, so that
/// [`ImageCheck::finish_with_chip`] can tell.
pub fn begin<E>(
    compiled: &Block,
    trusted_keys: &[[u8; 32]],
    chip_keys: &[[u8; 32]],
    partition_size: usize,
    read: &mut impl FnMut(usize, &mut [u8]) -> Result<(), E>,
) -> Begin {
    let done = |s| Begin::Done(s);
    let mut header = [0u8; HEADER_LEN];
    if read(0, &mut header).is_err() {
        return done(SignatureStatus::Error);
    }
    if Metadata::parse(&header).is_err()
        || header[BLOCK_OFFSET..BLOCK_OFFSET + BLOCK_SIZE] != compiled.as_bytes()[..]
    {
        return done(SignatureStatus::Mismatch);
    }
    let info = match esp::walk(|off, buf| read(off, buf)) {
        Ok(info) => info,
        Err(esp::WalkError::Header) => return done(SignatureStatus::Invalid),
        Err(esp::WalkError::Read(_)) => return done(SignatureStatus::Error),
    };
    let sector_at = info.sector_offset();
    if info.len > partition_size {
        return done(SignatureStatus::Invalid);
    }
    if sector_at + SECTOR_SIZE > partition_size {
        // no room for a signature sector
        return done(SignatureStatus::Unsigned);
    }
    let mut sector = Box::new([0u8; SECTOR_SIZE]);
    if read(sector_at, &mut sector[..]).is_err() {
        return done(SignatureStatus::Error);
    }
    // Without a present block, or with blocks that are all by untrusted keys,
    // the digest does not matter: no need to hash the image (a block by a
    // trusted key fails fast against the dummy digest, without RSA, and
    // leads to hashing).
    let by_chip = !chip_keys.is_empty()
        && matches!(
            verify_sector(&[0; 32], &sector, chip_keys).outcome(),
            Outcome::Signed | Outcome::Invalid
        );
    match verify_sector(&[0; 32], &sector, trusted_keys).outcome() {
        Outcome::Unsigned => return done(SignatureStatus::Unsigned),
        Outcome::Untrusted if !by_chip => return done(SignatureStatus::Untrusted),
        _ => {}
    }
    Begin::Hash(Box::new(ImageCheck {
        digest: Digest::new(),
        sector,
        image_len: info.len,
        sector_at,
        padding_ok: true,
    }))
}

/// Checks the image behind `read(offset_in_image, buf)` in one go. `chunk`
/// is the read size (at least 1).
pub fn check_image<E>(
    compiled: &Block,
    trusted_keys: &[[u8; 32]],
    partition_size: usize,
    chunk: usize,
    read: impl FnMut(usize, &mut [u8]) -> Result<(), E>,
) -> SignatureStatus {
    check_image_with_chip(compiled, trusted_keys, &[], partition_size, chunk, read).0
}

/// As [`check_image`], also telling whether a valid signature is by one of
/// `chip_keys`.
pub fn check_image_with_chip<E>(
    compiled: &Block,
    trusted_keys: &[[u8; 32]],
    chip_keys: &[[u8; 32]],
    partition_size: usize,
    chunk: usize,
    mut read: impl FnMut(usize, &mut [u8]) -> Result<(), E>,
) -> (SignatureStatus, bool) {
    let mut check = match begin(compiled, trusted_keys, chip_keys, partition_size, &mut read) {
        Begin::Done(status) => return (status, false),
        Begin::Hash(check) => check,
    };
    let mut buf = alloc::vec![0u8; chunk.max(1)];
    while check.position() < check.hash_len() {
        let at = check.position();
        let n = (check.hash_len() - at).min(buf.len());
        if read(at, &mut buf[..n]).is_err() {
            return (SignatureStatus::Error, false);
        }
        check.update(&buf[..n]);
    }
    check.finish_with_chip(trusted_keys, chip_keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use openebus_image::{APP_DESC_MAGIC, keys, sign};

    const KEY_PEMS: [&str; 3] = [
        include_str!("../../openebus-image/tests/fixtures/keys/a.pem"),
        include_str!("../../openebus-image/tests/fixtures/keys/b.pem"),
        include_str!("../../openebus-image/tests/fixtures/keys/c.pem"),
    ];

    fn key_id(k: usize) -> [u8; 32] {
        keys::key_id(&keys::parse_public_pem(KEY_PEMS[k]).unwrap()).unwrap()
    }

    fn block() -> Block {
        Block::new("ebus-v5", "1.0.0", "dev", "abcd1234", 5, 0, 1_700_000_000)
    }

    fn put32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    /// Unsigned synthetic ESP image with the compiled block, as espflash
    /// writes it.
    fn image() -> Vec<u8> {
        let mut v = vec![0xe9, 3, 2, 0x2f];
        put32(&mut v, 0x4200_0000);
        v.extend_from_slice(&[0; 8]);
        v[12..14].copy_from_slice(&5u16.to_le_bytes());
        v.resize(24, 0);
        v[23] = 1;
        let seg0 = HEADER_LEN - 0x20 + 1000;
        put32(&mut v, 0x3c00_0020);
        put32(&mut v, seg0 as u32);
        let mut data: Vec<u8> = (0..seg0).map(|i| (i * 7 + 3) as u8).collect();
        data[..4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
        data[BLOCK_OFFSET - 0x20..HEADER_LEN - 0x20].copy_from_slice(block().as_bytes());
        v.extend_from_slice(&data);
        for (addr, len) in [(0x3fc8_0000u32, 603usize), (0x4200_0020, 1001)] {
            put32(&mut v, addr);
            put32(&mut v, len as u32);
            v.extend((0..len).map(|i| (i * 13 + len) as u8));
        }
        let pos = v.len();
        v.resize((pos | 15) + 1 + 32, 0);
        esp::EspImage::parse(&v).unwrap().fix(&mut v);
        v
    }

    fn signed(ks: &[usize]) -> Vec<u8> {
        let mut v = image();
        for &k in ks {
            v = sign::sign(&v, &keys::parse_private_pem(KEY_PEMS[k]).unwrap())
                .unwrap()
                .0;
        }
        v
    }

    /// As flashed into a partition: followed by 0xFF up to `partition`.
    fn in_flash(img: &[u8], partition: usize) -> Vec<u8> {
        let mut v = img.to_vec();
        v.resize(partition, 0xff);
        v
    }

    const PART: usize = 1 << 16;

    fn check_in(img: &[u8], trusted: &[usize], partition: usize) -> SignatureStatus {
        let trusted: Vec<[u8; 32]> = trusted.iter().map(|&k| key_id(k)).collect();
        let img = in_flash(img, PART.max(img.len()));
        check_image(&block(), &trusted, partition, 100, |off, buf| {
            buf.copy_from_slice(img.get(off..off + buf.len()).ok_or(())?);
            Ok::<(), ()>(())
        })
    }

    fn check(img: &[u8], trusted: &[usize]) -> SignatureStatus {
        check_in(img, trusted, PART)
    }

    fn signers(s: SignatureStatus) -> Vec<usize> {
        match s {
            SignatureStatus::Signed(by) => by.keys().collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn signed_by_all_valid_blocks() {
        let img = signed(&[0, 1, 2]); // c (2) is not trusted
        assert_eq!(signers(check(&img, &[1, 0])), [0, 1]);
        assert_eq!(signers(check(&img, &[2])), [0]);
        assert_eq!(signers(check(&signed(&[0]), &[0])), [0]);
    }

    #[test]
    fn unsigned() {
        assert_eq!(check(&image(), &[0]), SignatureStatus::Unsigned);
        // padded to the sector, but no signature
        let mut img = image();
        img.resize(img.len().next_multiple_of(4096) + 4096, 0xff);
        assert_eq!(check(&img, &[0]), SignatureStatus::Unsigned);
        // no room for a sector in the partition
        let img = signed(&[0]);
        assert_eq!(
            check_in(&img, &[0], img.len() - 4096),
            SignatureStatus::Unsigned
        );
    }

    fn check_chip(img: &[u8], trusted: &[usize], chip: &[usize]) -> (SignatureStatus, bool) {
        let ids = |ks: &[usize]| ks.iter().map(|&k| key_id(k)).collect::<Vec<_>>();
        let img = in_flash(img, PART.max(img.len()));
        check_image_with_chip(
            &block(),
            &ids(trusted),
            &ids(chip),
            PART,
            100,
            |off, buf| {
                buf.copy_from_slice(img.get(off..off + buf.len()).ok_or(())?);
                Ok::<(), ()>(())
            },
        )
    }

    #[test]
    fn chip_key_signature() {
        let img = signed(&[0, 1]);
        // signed by a chip key that the firmware trusts as well
        let (status, chip) = check_chip(&img, &[0], &[0]);
        assert_eq!(signers(status), [0]);
        assert!(chip);
        // a chip key the firmware does not trust
        let (status, chip) = check_chip(&img, &[2], &[1]);
        assert_eq!(status, SignatureStatus::Untrusted);
        assert!(chip);
        // signed by a trusted key, but not by a chip key
        let (status, chip) = check_chip(&img, &[0], &[2]);
        assert_eq!(signers(status), [0]);
        assert!(!chip);
        // no chip keys (Secure Boot off)
        assert!(!check_chip(&img, &[0], &[]).1);
        // unsigned
        assert_eq!(
            check_chip(&image(), &[0], &[1]),
            (SignatureStatus::Unsigned, false)
        );
        // damaged image: the chip key's signature does not verify
        let mut bad = img.clone();
        bad[1000] ^= 1;
        assert!(!check_chip(&bad, &[2], &[1]).1);
    }

    #[test]
    fn untrusted() {
        let img = signed(&[2]);
        assert_eq!(check(&img, &[0, 1]), SignatureStatus::Untrusted);
    }

    #[test]
    fn invalid() {
        let img = signed(&[0]);
        // modified body
        let mut bad = img.clone();
        bad[1000] ^= 1;
        assert_eq!(check(&bad, &[0]), SignatureStatus::Invalid);
        // a valid second key does not help against a bad trusted block
        let mut bad = signed(&[0, 1]);
        bad[1000] ^= 1;
        assert_eq!(check(&bad, &[0, 1]), SignatureStatus::Invalid);
        // a byte between the image and the sector that is not 0xFF
        let mut bad = img.clone();
        let end = esp::walk_slice(&img).unwrap().len;
        bad[end] = 0x11;
        assert_eq!(check(&bad, &[0]), SignatureStatus::Invalid);
        // ESP header that does not parse
        let mut bad = img.clone();
        bad[1] = 0;
        assert_eq!(check(&bad, &[0]), SignatureStatus::Invalid);
        // image end beyond the partition
        assert_eq!(check_in(&img, &[0], 3000), SignatureStatus::Invalid);
    }

    #[test]
    fn mismatch() {
        let img = signed(&[0]);
        // another build in flash (here: other commit), validly signed
        let other = Block::new("ebus-v5", "1.0.0", "dev", "ffff0000", 5, 0, 1_700_000_000);
        let mut o = img.clone();
        o[BLOCK_OFFSET..BLOCK_OFFSET + BLOCK_SIZE].copy_from_slice(other.as_bytes());
        assert_eq!(check(&o, &[0]), SignatureStatus::Mismatch);
        // a difference in the last reserved byte counts too: all 128 bytes
        let mut o = img.clone();
        o[BLOCK_OFFSET + BLOCK_SIZE - 1] = 1;
        assert_eq!(check(&o, &[0]), SignatureStatus::Mismatch);
        // not an openebus image
        assert_eq!(check(&[0xff; 2000], &[0]), SignatureStatus::Mismatch);
        assert!(matches!(check(&img, &[0]), SignatureStatus::Signed(_)));
    }

    #[test]
    fn read_errors() {
        let img = signed(&[0]);
        let trusted = [key_id(0)];
        let status = check_image(&block(), &trusted, PART, 100, |_, _| Err(()));
        assert_eq!(status, SignatureStatus::Error);
        // fails while hashing
        let status = check_image(&block(), &trusted, PART, 100, |off, buf| {
            if off == 1000 {
                return Err(());
            }
            buf.copy_from_slice(&img[off..off + buf.len()]);
            Ok(())
        });
        assert_eq!(status, SignatureStatus::Error);
    }
}
