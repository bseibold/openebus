//! Secure Boot state of the chip, interpreted from raw eFuse values.
//!
//! The firmware only reads raw eFuse words (`firmware/src/secure_boot.rs`,
//! read-only: nothing here or there ever writes an eFuse); what they mean is
//! decided here, where it is tested on the host. See
//! `docs/firmware-signing.md`, "Secure Boot on the chip".
//!
//! ESP32-C3: three Secure Boot V2 key digests (SHA-256 of the public key
//! material, equal to our key ids). A digest lives in one of the six key
//! blocks `BLOCK_KEY0..5`; the key block's purpose (`KEY_PURPOSE_n`) says
//! which: 9, 10, 11 = `SECURE_BOOT_DIGEST0..2`. `SECURE_BOOT_KEY_REVOKE0..2`
//! revoke digest slot 0..2. The anti-rollback counter `SECURE_VERSION` is a
//! thermometer code (16 bits): the version is the number of bits set.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// `KEY_PURPOSE` value of `SECURE_BOOT_DIGEST0`; slot `n` has `9 + n`.
pub const PURPOSE_SECURE_BOOT_DIGEST0: u8 = 9;
/// Number of Secure Boot digest slots.
pub const DIGEST_SLOTS: usize = 3;
/// Number of key blocks (`BLOCK_KEY0..5`).
pub const KEY_BLOCKS: usize = 6;

/// Key id (Secure Boot digest) of the public official test key
/// (`firmware/keys/test.pub.pem`). Its private half is public: a chip with
/// Secure Boot and this digest accepts anybody's firmware.
pub const TEST_KEY_ID: [u8; 32] = [
    0x6a, 0xf1, 0xca, 0xde, 0xd6, 0x71, 0xe8, 0x04, 0xec, 0xfe, 0x3a, 0x3a, 0x07, 0x20, 0x4b, 0xfd,
    0x0d, 0x1b, 0xff, 0x0c, 0xc5, 0x9f, 0x94, 0x15, 0xbe, 0xef, 0xf4, 0x96, 0x08, 0x53, 0xc0, 0xa8,
];

/// Raw eFuse values, as read from the chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawEfuse {
    pub secure_boot_en: bool,
    pub key_revoke: [bool; DIGEST_SLOTS],
    /// `KEY_PURPOSE_0..5`.
    pub key_purpose: [u8; KEY_BLOCKS],
    /// `RD_DIS` bit n: `BLOCK_KEYn` is read-protected (reads as zeros).
    pub key_read_protected: [bool; KEY_BLOCKS],
    /// Contents of `BLOCK_KEY0..5`, bytes in memory order.
    pub key_blocks: [[u8; 32]; KEY_BLOCKS],
    /// `SECURE_VERSION`, 16 bits.
    pub secure_version_bits: u32,
    pub dis_download_mode: bool,
    pub enable_security_download: bool,
    pub dis_pad_jtag: bool,
    pub dis_usb_jtag: bool,
    /// `SOFT_DIS_JTAG`, 3 bits (an odd number of set bits disables JTAG).
    pub soft_dis_jtag: u8,
}

impl RawEfuse {
    /// A chip as it leaves the factory: nothing burned.
    pub const BLANK: RawEfuse = RawEfuse {
        secure_boot_en: false,
        key_revoke: [false; DIGEST_SLOTS],
        key_purpose: [0; KEY_BLOCKS],
        key_read_protected: [false; KEY_BLOCKS],
        key_blocks: [[0; 32]; KEY_BLOCKS],
        secure_version_bits: 0,
        dis_download_mode: false,
        enable_security_download: false,
        dis_pad_jtag: false,
        dis_usb_jtag: false,
        soft_dis_jtag: 0,
    };
}

/// One Secure Boot key digest slot that has a key burned into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChipKey {
    /// Digest slot 0..2 (`SECURE_BOOT_DIGESTn`).
    pub slot: u8,
    /// Key block 0..5 it is stored in.
    pub block: u8,
    /// Key id (SHA-256 of the public key material); all zeros if
    /// `readable` is false.
    pub digest: [u8; 32],
    pub revoked: bool,
    /// The key block is not read-protected.
    pub readable: bool,
}

impl ChipKey {
    /// A key that the bootloader would accept and whose digest is known.
    pub fn usable(&self) -> bool {
        !self.revoked && self.readable
    }

    pub fn is_test_key(&self) -> bool {
        self.readable && self.digest == TEST_KEY_ID
    }
}

/// What the eFuses say about Secure Boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecureBootState {
    /// `SECURE_BOOT_EN`: the ROM verifies the bootloader and the bootloader
    /// verifies the app.
    pub enabled: bool,
    /// Digest slots with a key, ascending by slot.
    pub keys: Vec<ChipKey>,
    /// Anti-rollback counter: number of bits set in `SECURE_VERSION`.
    pub secure_version: u32,
    pub dis_download_mode: bool,
    pub enable_security_download: bool,
    pub dis_pad_jtag: bool,
    pub dis_usb_jtag: bool,
    pub soft_dis_jtag: bool,
}

impl SecureBootState {
    /// Interprets raw eFuse values.
    pub fn from_raw(raw: &RawEfuse) -> Self {
        let mut keys = Vec::new();
        for slot in 0..DIGEST_SLOTS {
            let purpose = PURPOSE_SECURE_BOOT_DIGEST0 + slot as u8;
            // the first block with this purpose
            let Some(block) = raw.key_purpose.iter().position(|&p| p == purpose) else {
                continue;
            };
            let readable = !raw.key_read_protected[block];
            keys.push(ChipKey {
                slot: slot as u8,
                block: block as u8,
                digest: if readable {
                    raw.key_blocks[block]
                } else {
                    [0; 32]
                },
                revoked: raw.key_revoke[slot],
                readable,
            });
        }
        Self {
            enabled: raw.secure_boot_en,
            keys,
            secure_version: (raw.secure_version_bits & 0xffff).count_ones(),
            dis_download_mode: raw.dis_download_mode,
            enable_security_download: raw.enable_security_download,
            dis_pad_jtag: raw.dis_pad_jtag,
            dis_usb_jtag: raw.dis_usb_jtag,
            soft_dis_jtag: raw.soft_dis_jtag.count_ones() % 2 == 1,
        }
    }

    /// Secure Boot off, nothing burned.
    pub fn off() -> Self {
        Self::from_raw(&RawEfuse::BLANK)
    }

    /// Digests of the keys the bootloader accepts (not revoked), at most 3.
    pub fn active_digests(&self) -> Vec<[u8; 32]> {
        self.keys
            .iter()
            .filter(|k| k.usable())
            .map(|k| k.digest)
            .collect()
    }

    /// Secure Boot is on and the public test key (whose private half is
    /// public) is a usable key: anybody can sign firmware for this chip.
    pub fn test_key_active(&self) -> bool {
        self.enabled && self.keys.iter().any(|k| k.usable() && k.is_test_key())
    }

    /// Name of a key: the entry of `names` whose id in `ids` equals its digest.
    pub fn key_name<'a>(
        &self,
        key: &ChipKey,
        ids: &[[u8; 32]],
        names: &[&'a str],
    ) -> Option<&'a str> {
        if !key.readable {
            return None;
        }
        ids.iter()
            .position(|id| *id == key.digest)
            .and_then(|i| names.get(i).copied())
            .or_else(|| key.is_test_key().then_some("test"))
    }
}

impl SecureBootState {
    /// `slot 0 release`, `slot 1 6af1caded671 (revoked)`: a key for humans.
    pub fn key_label(&self, key: &ChipKey, ids: &[[u8; 32]], names: &[&str]) -> String {
        let what = if !key.readable {
            String::from("unreadable")
        } else {
            match self.key_name(key, ids, names) {
                Some(name) => String::from(name),
                None => hex(&key.digest[..6]),
            }
        };
        if key.revoked {
            format!("{what} (revoked)")
        } else {
            what
        }
    }

    /// `off`, or `on (keys: release, test (revoked))`.
    pub fn summary(&self, ids: &[[u8; 32]], names: &[&str]) -> String {
        let keys: Vec<String> = self
            .keys
            .iter()
            .map(|k| self.key_label(k, ids, names))
            .collect();
        match (self.enabled, keys.is_empty()) {
            (true, true) => String::from("on (no keys)"),
            (true, false) => format!("on (keys: {})", keys.join(", ")),
            (false, true) => String::from("off"),
            (false, false) => format!("off (keys burned: {})", keys.join(", ")),
        }
    }

    /// The warning for a chip that enforces Secure Boot with the public test
    /// key as a usable key.
    pub fn warning(&self) -> Option<&'static str> {
        self.test_key_active().then_some(TEST_KEY_WARNING)
    }
}

/// Shown wherever the status is shown.
pub const TEST_KEY_WARNING: &str = "WARNING: Secure Boot is on and the public test key is one of the chip's keys: anybody can sign firmware for this adapter";

/// Lower-case hex.
pub fn hex(bytes: &[u8]) -> alloc::string::String {
    use core::fmt::Write as _;
    let mut s = alloc::string::String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    fn digest(n: u8) -> [u8; 32] {
        [n; 32]
    }

    #[test]
    fn test_key_id_matches_the_fixture() {
        let fixture = include_str!("../../openebus-image/tests/fixtures/test.key-id");
        assert_eq!(hex(&TEST_KEY_ID), fixture.trim());
    }

    #[test]
    fn blank_chip() {
        let s = SecureBootState::off();
        assert!(!s.enabled);
        assert!(s.keys.is_empty());
        assert_eq!(s.secure_version, 0);
        assert!(s.active_digests().is_empty());
        assert!(!s.test_key_active());
    }

    #[test]
    fn purposes_map_blocks_to_slots() {
        let mut raw = RawEfuse::BLANK;
        raw.secure_boot_en = true;
        // slot 1 in block 0, slot 0 in block 4, other purposes ignored
        raw.key_purpose = [10, 4, 0, 5, 9, 0];
        raw.key_blocks[0] = digest(0xa1);
        raw.key_blocks[4] = digest(0xb0);
        raw.key_blocks[1] = digest(0xee);
        let s = SecureBootState::from_raw(&raw);
        assert!(s.enabled);
        assert_eq!(s.keys.len(), 2);
        assert_eq!(
            (s.keys[0].slot, s.keys[0].block, s.keys[0].digest),
            (0, 4, digest(0xb0))
        );
        assert_eq!(
            (s.keys[1].slot, s.keys[1].block, s.keys[1].digest),
            (1, 0, digest(0xa1))
        );
        assert_eq!(s.active_digests(), [digest(0xb0), digest(0xa1)]);
    }

    #[test]
    fn revoked_and_read_protected() {
        let mut raw = RawEfuse::BLANK;
        raw.key_purpose = [9, 10, 11, 0, 0, 0];
        raw.key_blocks[..3].copy_from_slice(&[digest(1), digest(2), digest(3)]);
        raw.key_revoke = [false, true, false];
        raw.key_read_protected[2] = true;
        let s = SecureBootState::from_raw(&raw);
        assert!(!s.keys[0].revoked && s.keys[0].usable());
        assert!(s.keys[1].revoked && !s.keys[1].usable());
        assert!(!s.keys[2].readable && s.keys[2].digest == [0; 32]);
        assert_eq!(s.active_digests(), [digest(1)]);
    }

    #[test]
    fn secure_version_is_a_thermometer_count() {
        let mut raw = RawEfuse::BLANK;
        for (bits, version) in [(0, 0), (1, 1), (0b111, 3), (0xffff, 16), (0x1_0001, 1)] {
            raw.secure_version_bits = bits;
            assert_eq!(SecureBootState::from_raw(&raw).secure_version, version);
        }
    }

    #[test]
    fn test_key_warning_needs_secure_boot_and_a_live_key() {
        let mut raw = RawEfuse::BLANK;
        raw.key_purpose[2] = 9;
        raw.key_blocks[2] = TEST_KEY_ID;
        assert!(!SecureBootState::from_raw(&raw).test_key_active());
        raw.secure_boot_en = true;
        let s = SecureBootState::from_raw(&raw);
        assert!(s.test_key_active());
        assert_eq!(s.key_name(&s.keys[0], &[], &[]), Some("test"));
        raw.key_revoke[0] = true;
        assert!(!SecureBootState::from_raw(&raw).test_key_active());
    }

    #[test]
    fn names_come_from_the_trusted_list() {
        let mut raw = RawEfuse::BLANK;
        raw.key_purpose[0] = 9;
        raw.key_purpose[1] = 10;
        raw.key_blocks[0] = digest(7);
        raw.key_blocks[1] = digest(8);
        let s = SecureBootState::from_raw(&raw);
        let ids = [digest(7)];
        assert_eq!(s.key_name(&s.keys[0], &ids, &["release"]), Some("release"));
        assert_eq!(s.key_name(&s.keys[1], &ids, &["release"]), None);
    }

    #[test]
    fn jtag_and_download_flags() {
        let mut raw = RawEfuse::BLANK;
        raw.soft_dis_jtag = 0b011;
        assert!(!SecureBootState::from_raw(&raw).soft_dis_jtag);
        raw.soft_dis_jtag = 0b001;
        assert!(SecureBootState::from_raw(&raw).soft_dis_jtag);
    }

    #[test]
    fn summaries() {
        let ids = [digest(7)];
        let mut raw = RawEfuse::BLANK;
        assert_eq!(
            SecureBootState::from_raw(&raw).summary(&ids, &["release"]),
            "off"
        );
        raw.key_purpose[0] = 9;
        raw.key_blocks[0] = digest(7);
        raw.key_purpose[1] = 10;
        raw.key_blocks[1] = digest(0x12);
        raw.key_revoke[1] = true;
        let s = SecureBootState::from_raw(&raw);
        assert_eq!(
            s.summary(&ids, &["release"]),
            "off (keys burned: release, 121212121212 (revoked))"
        );
        raw.secure_boot_en = true;
        let s = SecureBootState::from_raw(&raw);
        assert_eq!(
            s.summary(&ids, &["release"]),
            "on (keys: release, 121212121212 (revoked))"
        );
        assert_eq!(s.warning(), None);
        raw.key_blocks[0] = TEST_KEY_ID;
        assert!(SecureBootState::from_raw(&raw).warning().is_some());
    }

    #[test]
    fn hex_is_lower_case() {
        assert_eq!(hex(&[0x0a, 0xff]), "0aff");
    }
}
