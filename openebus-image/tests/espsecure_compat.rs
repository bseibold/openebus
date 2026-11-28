//! Compatibility with `espsecure.py` (Secure Boot V2, RSA-3072-PSS), checked
//! against files made by esptool, without Python:
//!
//! - `synthetic.bin`: a small synthetic ESP app image with a format-1 metadata
//!   block, unsigned;
//! - `synthetic.espsecure-signed.bin`: the same, signed with `firmware/keys/test.pem`
//!   by `espsecure.py sign_data --version 2`;
//! - `test.key-id`: output of `espsecure.py digest_sbv2_public_key` for that key.
//!
//! `tools/check-espsecure-compat.sh` redoes the cross-checks with a real
//! espsecure.

use openebus_image::esp;
use openebus_image::{
    BlockStatus, Digest, Metadata, Outcome, SECTOR_SIZE, parse_sector, secure_version,
    verify_block_signature, verify_sector,
};

const UNSIGNED: &[u8] = include_bytes!("fixtures/synthetic.bin");
const SIGNED: &[u8] = include_bytes!("fixtures/synthetic.espsecure-signed.bin");
const KEY_ID_HEX: &str = include_str!("fixtures/test.key-id");

fn expected_key_id() -> [u8; 32] {
    let hex = KEY_ID_HEX.trim();
    assert_eq!(hex.len(), 64);
    core::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
}

#[test]
fn fixture_layout() {
    let info = esp::walk_slice(SIGNED).unwrap();
    assert_eq!(info.len, UNSIGNED.len());
    assert_eq!(info.sector_offset(), 4096);
    assert_eq!(SIGNED.len(), info.sector_offset() + SECTOR_SIZE);
    // signing changes nothing but the 0xFF padding and the sector
    assert_eq!(&SIGNED[..UNSIGNED.len()], UNSIGNED);
    assert!(SIGNED[UNSIGNED.len()..4096].iter().all(|&b| b == 0xff));
    let m = Metadata::parse(SIGNED).unwrap();
    assert_eq!(
        (m.board, m.version, m.channel),
        ("ebus-v5", "0.0.0-fixture", "dev")
    );
    assert_eq!(secure_version(SIGNED), Ok(2));
}

#[test]
fn espsecure_signature_verifies() {
    let (data, sector) = SIGNED.split_at(SIGNED.len() - SECTOR_SIZE);
    let sector: &[u8; SECTOR_SIZE] = sector.try_into().unwrap();
    let mut digest = Digest::new();
    digest.update(data);
    let digest = digest.finalize();
    let key_id = expected_key_id();

    let blocks = parse_sector(sector);
    let block = blocks[0].expect("block 0 present");
    assert!(blocks[1].is_none() && blocks[2].is_none());
    assert_eq!(block.key_id(), key_id);
    assert_eq!(block.exponent(), 65537);
    verify_block_signature(&block, &digest).unwrap();

    let report = verify_sector(&digest, sector, &[[0; 32], key_id]);
    assert_eq!(
        report.blocks,
        [
            BlockStatus::Valid(1),
            BlockStatus::Empty,
            BlockStatus::Empty
        ]
    );
    assert_eq!(report.outcome(), Outcome::Signed);
    assert_eq!(report.signed_by().collect::<Vec<_>>(), vec![1]);

    // another trusted key: not trusted
    let report = verify_sector(&digest, sector, &[[7; 32]]);
    assert_eq!(report.outcome(), Outcome::Untrusted);

    // modified data: bad
    let mut other = Digest::new();
    other.update(&data[1..]);
    let report = verify_sector(&other.finalize(), sector, &[key_id]);
    assert_eq!(report.blocks[0], BlockStatus::Bad(0));
    assert_eq!(report.outcome(), Outcome::Invalid);
}

#[cfg(feature = "sign")]
mod sign {
    use super::*;
    use openebus_image::keys;
    use openebus_image::sign;

    fn test_key() -> keys::RsaPrivateKey {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../firmware/keys/test.pem");
        keys::parse_private_pem(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn repository_test_key_id_is_espsecures() {
        assert_eq!(
            keys::key_id(&test_key().to_public_key()).unwrap(),
            expected_key_id()
        );
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../firmware/keys/test.pub.pem");
        let public = keys::parse_public_pem(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(keys::key_id(&public).unwrap(), expected_key_id());
    }

    #[test]
    fn we_sign_like_espsecure() {
        let (ours, signed) = sign::sign(UNSIGNED, &test_key()).unwrap();
        assert_eq!(signed.key_id, expected_key_id());
        assert_eq!(ours.len(), SIGNED.len());
        // identical but for the random PSS salt: the block layout (digest, n, e,
        // rinv, m') is byte for byte the same
        let at = SIGNED.len() - SECTOR_SIZE;
        assert_eq!(ours[..at], SIGNED[..at]);
        assert_eq!(ours[at..at + 812], SIGNED[at..at + 812]);
        assert_eq!(ours[at + 1196 + 4..], SIGNED[at + 1196 + 4..]);
    }

    #[test]
    fn we_cosign_an_espsecure_image() {
        let other = keys::parse_private_pem(include_str!("fixtures/keys/a.pem")).unwrap();
        let (both, signed) = sign::sign(SIGNED, &other).unwrap();
        assert_eq!(signed.index, 1);
        let (data, sector) = both.split_at(both.len() - SECTOR_SIZE);
        let mut digest = Digest::new();
        digest.update(data);
        let other_id = keys::key_id(&other.to_public_key()).unwrap();
        let report = verify_sector(
            &digest.finalize(),
            sector.try_into().unwrap(),
            &[expected_key_id(), other_id],
        );
        assert_eq!(
            report.blocks,
            [
                BlockStatus::Valid(0),
                BlockStatus::Valid(1),
                BlockStatus::Empty
            ]
        );
        // espsecure's block is kept byte for byte
        assert_eq!(
            both[..both.len() - SECTOR_SIZE + 1216],
            SIGNED[..SIGNED.len() - SECTOR_SIZE + 1216]
        );
    }
}
