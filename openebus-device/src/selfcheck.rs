//! Boot self-check: is the firmware image in flash signed by a trusted key?
//!
//! The compiled firmware only contains the block metadata; `signed_len` and
//! the signature slots exist only in the flash copy of the image (the signing
//! tool writes them after the build). So the firmware reads its own image back
//! from the app partition it runs from and verifies it like an update
//! (`docs/firmware-signing.md`).
//!
//! Hardware independent: [`check_image`] takes a read callback. The firmware
//! uses the stepwise API ([`begin`], [`ImageCheck`]) to yield to other tasks
//! between chunks.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use openebus_image::{
    BLOCK_OFFSET, Block, Digest, Error, HEADER_LEN, Metadata, SLOT_COUNT, SignedBy, Slot, slots,
    verify,
};

/// Bytes of the block that must equal the compiled block: the metadata up to
/// (not including) `signed_len`.
const COMPARED: usize = 104;

/// Result of checking the running image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureStatus {
    /// Not checked yet (the check runs shortly after boot).
    Pending,
    /// Signed by at least one trusted key (indexes into the trusted keys).
    Signed(SignedBy),
    /// No signature (`signed_len` 0 or all slots empty), e.g. flashed with a
    /// plain `espflash flash`.
    Unsigned,
    /// Signatures present, but none is a valid one by a trusted key.
    Invalid,
    /// The image in flash is not the firmware that is running (other
    /// metadata, or not an openebus image).
    Mismatch,
    /// The image could not be read.
    Error,
}

impl SignatureStatus {
    /// Short name: `pending`, `signed`, `unsigned`, `invalid`, `mismatch`, `error`.
    pub fn name(&self) -> &'static str {
        match self {
            SignatureStatus::Pending => "pending",
            SignatureStatus::Signed(_) => "signed",
            SignatureStatus::Unsigned => "unsigned",
            SignatureStatus::Invalid => "invalid",
            SignatureStatus::Mismatch => "mismatch",
            SignatureStatus::Error => "error",
        }
    }
}

impl SignatureStatus {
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
            SignatureStatus::Invalid => {
                String::from("INVALID (no valid signature by a trusted key)")
            }
            SignatureStatus::Mismatch => {
                String::from("not verified (flash image differs from the running firmware)")
            }
            SignatureStatus::Error => String::from("check failed (flash read error)"),
        }
    }
}

/// An image whose header passed and that has to be hashed: feed the bytes
/// from [`ImageCheck::position`] to [`ImageCheck::signed_len`], then call
/// [`ImageCheck::finish`].
pub struct ImageCheck {
    digest: Digest,
    slots: [Slot; SLOT_COUNT],
    signed_len: usize,
}

impl ImageCheck {
    /// Image bytes already hashed (the header).
    pub fn position(&self) -> usize {
        self.digest.position()
    }

    /// Total number of image bytes to hash.
    pub fn signed_len(&self) -> usize {
        self.signed_len
    }

    /// Hashes the next chunk (in image order, starting at [`position`](Self::position)).
    pub fn update(&mut self, chunk: &[u8]) {
        self.digest.update(chunk);
    }

    /// The verdict, once [`signed_len`](Self::signed_len) bytes were fed.
    pub fn finish(self, trusted_keys: &[[u8; 32]]) -> SignatureStatus {
        match verify(&self.digest.finalize(), &self.slots, trusted_keys) {
            Ok(by) => SignatureStatus::Signed(by),
            Err(_) => SignatureStatus::Invalid,
        }
    }
}

/// Outcome of looking at the image header.
pub enum Begin {
    /// Decided by the header alone.
    Done(SignatureStatus),
    /// Hash the rest of the image.
    Hash(alloc::boxed::Box<ImageCheck>),
}

/// Checks the first [`HEADER_LEN`] bytes of the flash image against the
/// compiled block. `max_len` is the size of the app partition: a `signed_len`
/// beyond it is invalid.
pub fn begin(compiled: &Block, header: &[u8], max_len: usize) -> Begin {
    let done = Begin::Done;
    if header.len() < HEADER_LEN {
        return done(SignatureStatus::Error);
    }
    let Ok(meta) = Metadata::parse(header) else {
        return done(SignatureStatus::Mismatch);
    };
    if header[BLOCK_OFFSET..BLOCK_OFFSET + COMPARED] != compiled.as_bytes()[..COMPARED] {
        return done(SignatureStatus::Mismatch);
    }
    let Ok(slots) = slots(header) else {
        return done(SignatureStatus::Error);
    };
    if meta.signed_len == 0 || slots.iter().all(Slot::is_empty) {
        return done(SignatureStatus::Unsigned);
    }
    let signed_len = meta.signed_len as usize;
    if signed_len > max_len {
        return done(SignatureStatus::Invalid);
    }
    let mut digest = match Digest::new(meta.signed_len) {
        Ok(d) => d,
        Err(Error::SignedLen) => return done(SignatureStatus::Invalid),
        Err(_) => return done(SignatureStatus::Error),
    };
    digest.update(&header[..HEADER_LEN]);
    Begin::Hash(alloc::boxed::Box::new(ImageCheck {
        digest,
        slots,
        signed_len,
    }))
}

/// Checks the image behind `read(offset_in_image, buf)` in one go. `chunk`
/// is the read size (at least 1).
pub fn check_image<E>(
    compiled: &Block,
    trusted_keys: &[[u8; 32]],
    max_len: usize,
    chunk: usize,
    mut read: impl FnMut(usize, &mut [u8]) -> Result<(), E>,
) -> SignatureStatus {
    let mut header = [0u8; HEADER_LEN];
    if read(0, &mut header).is_err() {
        return SignatureStatus::Error;
    }
    let mut check = match begin(compiled, &header, max_len) {
        Begin::Done(status) => return status,
        Begin::Hash(check) => check,
    };
    let mut buf = alloc::vec![0u8; chunk.max(1)];
    while check.position() < check.signed_len() {
        let at = check.position();
        let n = (check.signed_len() - at).min(buf.len());
        if read(at, &mut buf[..n]).is_err() {
            return SignatureStatus::Error;
        }
        check.update(&buf[..n]);
    }
    check.finish(trusted_keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use openebus_image::{APP_DESC_MAGIC, SLOTS_END, esp, keys, sign};

    fn block() -> Block {
        Block::new("ebus-v5", "1.0.0", "dev", "abcd1234", 5, 0, 1_700_000_000)
    }

    fn put32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    /// Unsigned synthetic ESP image with the compiled block, a few KB long.
    fn image() -> Vec<u8> {
        let mut v = vec![0xe9, 3, 2, 0x2f];
        put32(&mut v, 0x4200_0000);
        v.extend_from_slice(&[0; 8]);
        v[12..14].copy_from_slice(&5u16.to_le_bytes());
        v.resize(24, 0);
        v[23] = 1;
        let seg0 = 0x2c0 - 0x20 + 1000;
        put32(&mut v, 0x3c00_0020);
        put32(&mut v, seg0 as u32);
        let mut data: Vec<u8> = (0..seg0).map(|i| (i * 7 + 3) as u8).collect();
        data[..4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
        data[BLOCK_OFFSET - 0x20..SLOTS_END - 0x20].copy_from_slice(block().as_bytes());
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

    fn signed(seeds: &[u8]) -> Vec<u8> {
        let mut v = image();
        for n in seeds {
            sign::sign_image(&mut v, &[*n; 32]).unwrap();
        }
        v
    }

    fn pk(n: u8) -> [u8; 32] {
        keys::public_key(&[n; 32])
    }

    fn check_max(img: &[u8], trusted: &[[u8; 32]], max_len: usize) -> SignatureStatus {
        check_image(&block(), trusted, max_len, 100, |off, buf| {
            buf.copy_from_slice(img.get(off..off + buf.len()).ok_or(())?);
            Ok::<(), ()>(())
        })
    }

    fn check(img: &[u8], trusted: &[[u8; 32]]) -> SignatureStatus {
        check_max(img, trusted, 1 << 20)
    }

    fn signers(s: SignatureStatus) -> Vec<usize> {
        match s {
            SignatureStatus::Signed(by) => by.keys().collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn signed_by_all_valid_slots() {
        let img = signed(&[1, 2, 9]); // 9 is not trusted
        assert_eq!(signers(check(&img, &[pk(2), pk(5), pk(1)])), [2, 0]);
        assert_eq!(signers(check(&img, &[pk(1)])), [0]);
    }

    #[test]
    fn unsigned() {
        assert_eq!(check(&image(), &[pk(1)]), SignatureStatus::Unsigned);
        // signed_len set but no slots
        let mut img = image();
        img[BLOCK_OFFSET + 104] = 1;
        assert_eq!(check(&img, &[pk(1)]), SignatureStatus::Unsigned);
    }

    #[test]
    fn invalid() {
        let img = signed(&[1]);
        // untrusted key
        assert_eq!(check(&img, &[pk(2)]), SignatureStatus::Invalid);
        // modified body
        let mut bad = img.clone();
        bad[1000] ^= 1;
        assert_eq!(check(&bad, &[pk(1)]), SignatureStatus::Invalid);
        // the trailer is not covered
        let mut ok = img.clone();
        let last = ok.len() - 1;
        ok[last] ^= 1;
        assert!(matches!(check(&ok, &[pk(1)]), SignatureStatus::Signed(_)));
        // signed_len beyond the partition
        assert_eq!(check_max(&img, &[pk(1)], 1000), SignatureStatus::Invalid);
        // signed_len inside the header
        let mut bad = img.clone();
        bad[BLOCK_OFFSET + 104..BLOCK_OFFSET + 108].copy_from_slice(&100u32.to_le_bytes());
        assert_eq!(check(&bad, &[pk(1)]), SignatureStatus::Invalid);
    }

    #[test]
    fn mismatch() {
        let img = signed(&[1]);
        // another build in flash (here: other commit), validly signed
        let other = Block::new("ebus-v5", "1.0.0", "dev", "ffff0000", 5, 0, 1_700_000_000);
        let mut o = img.clone();
        o[BLOCK_OFFSET..BLOCK_OFFSET + 104].copy_from_slice(&other.as_bytes()[..104]);
        assert_eq!(check(&o, &[pk(1)]), SignatureStatus::Mismatch);
        // not an openebus image
        assert_eq!(check(&[0xff; 2000], &[pk(1)]), SignatureStatus::Mismatch);
        assert!(matches!(check(&img, &[pk(1)]), SignatureStatus::Signed(_)));
    }

    #[test]
    fn read_errors() {
        let img = signed(&[1]);
        let status = check_image(&block(), &[pk(1)], 1 << 20, 100, |_, _| Err(()));
        assert_eq!(status, SignatureStatus::Error);
        // fails after the header
        let status = check_image(&block(), &[pk(1)], 1 << 20, 100, |off, buf| {
            if off > 0 {
                return Err(());
            }
            buf.copy_from_slice(&img[..buf.len()]);
            Ok(())
        });
        assert_eq!(status, SignatureStatus::Error);
    }
}
