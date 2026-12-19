use super::*;
use crate::esp::{self, EspError, WalkError};
use crate::sector::{O_CRC, crc32};

fn put32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// Synthetic ESP image with app descriptor and metadata block: two segments,
/// checksum and (zeroed, or computed with `sign`) appended hash.
pub(crate) fn synthetic_image(secure_version: u32) -> Vec<u8> {
    let mut v = vec![0xe9, 2, 2, 0x2f];
    put32(&mut v, 0x4200_0000);
    v.extend_from_slice(&[0; 8]);
    v[12..14].copy_from_slice(&5u16.to_le_bytes());
    v.resize(24, 0);
    v[23] = 1;
    let seg0 = 0x1a0 - 0x20 + 500;
    put32(&mut v, 0x3c00_0020);
    put32(&mut v, seg0 as u32);
    let mut data: Vec<u8> = (0..seg0).map(|i| (i * 7 + 3) as u8).collect();
    data[..4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
    data[4..8].copy_from_slice(&secure_version.to_le_bytes());
    let b = Block::new("ebus-v5", "1.2.3", "dev", "5b6ef7f0", 5, 0, 1_700_000_000);
    data[BLOCK_OFFSET - 0x20..HEADER_LEN - 0x20].copy_from_slice(b.as_bytes());
    v.extend_from_slice(&data);
    put32(&mut v, 0x4038_0000);
    put32(&mut v, 100);
    v.extend((0..100).map(|i| (i * 3) as u8));
    let pos = v.len();
    v.resize((pos | 15) + 1 + 32, 0);
    #[cfg(feature = "sign")]
    esp::EspImage::parse(&v).unwrap().fix(&mut v);
    v
}

fn padded(mut v: Vec<u8>) -> Vec<u8> {
    v.resize(v.len().next_multiple_of(SECTOR_SIZE), 0xff);
    v
}

// ---------------------------------------------------------------------------
// Metadata

#[test]
fn block_roundtrip() {
    let b = Block::new(
        "ebus-v5",
        "1.2.3",
        "dev",
        "5b6ef7f0-dirty",
        5,
        FLAG_DIRTY,
        1_700_000_000,
    );
    assert_eq!(b.as_bytes().len(), 128);
    assert_eq!(&b.as_bytes()[..4], b"OEFW");
    assert_eq!(b.as_bytes()[4..6], 1u16.to_le_bytes());
    assert_eq!(b.as_bytes()[8..10], 128u16.to_le_bytes());
    let m = b.metadata().unwrap();
    assert_eq!(m.format, 1);
    assert_eq!(m.board, "ebus-v5");
    assert_eq!(m.version, "1.2.3");
    assert_eq!(m.channel, "dev");
    assert_eq!(m.commit, "5b6ef7f0-dirty");
    assert_eq!(m.chip_id, 5);
    assert!(m.dirty());
    assert_eq!(m.build_time, 1_700_000_000);
    // reserved bytes stay zero
    assert!(b.as_bytes()[12..16].iter().all(|&x| x == 0));
    assert!(b.as_bytes()[104..].iter().all(|&x| x == 0));
}

#[test]
fn metadata_parse_from_image_prefix() {
    let img = synthetic_image(7);
    let m = Metadata::parse(&img).unwrap();
    assert_eq!((m.board, m.version, m.channel), ("ebus-v5", "1.2.3", "dev"));
    assert!(!m.dirty());
    assert_eq!(secure_version(&img), Ok(7));
    assert_eq!(
        Metadata::parse(&img[..HEADER_LEN - 1]),
        Err(Error::TooShort)
    );
    assert_eq!(secure_version(&img[..0x27]), Err(Error::TooShort));
}

#[test]
fn metadata_rejections() {
    let img = synthetic_image(0);
    let mut bad = img.clone();
    bad[0x20] ^= 1;
    assert_eq!(Metadata::parse(&bad), Err(Error::AppDescMagic));
    assert_eq!(secure_version(&bad), Err(Error::AppDescMagic));
    let mut bad = img.clone();
    bad[BLOCK_OFFSET] = b'X';
    assert_eq!(Metadata::parse(&bad), Err(Error::BlockMagic));
    let mut bad = img.clone();
    bad[BLOCK_OFFSET + 4] = 2; // an unknown format
    assert_eq!(Metadata::parse(&bad), Err(Error::Format(2)));
    let mut bad = img.clone();
    bad[BLOCK_OFFSET + 8] = 127;
    assert_eq!(Metadata::parse(&bad), Err(Error::BlockSize(127)));
    let mut bad = img.clone();
    bad[BLOCK_OFFSET + 16 + 15] = b'x'; // board not NUL-terminated
    assert_eq!(Metadata::parse(&bad), Err(Error::Text("board")));
    let mut bad = img;
    bad[BLOCK_OFFSET + 32 + 7] = b'x'; // text after a NUL
    assert_eq!(Metadata::parse(&bad), Err(Error::Text("version")));
}

// ---------------------------------------------------------------------------
// ESP image walk

#[test]
fn walk_finds_end_of_image() {
    let img = synthetic_image(0);
    let info = esp::walk_slice(&img).unwrap();
    assert_eq!(info.chip_id, 5);
    assert_eq!(info.segment_count, 2);
    assert!(info.hash_appended);
    assert_eq!(info.len, img.len());
    assert_eq!(info.checksum_pos, img.len() - 33);
    assert_eq!(info.checksum_pos % 16, 15);
    assert_eq!(info.sector_offset(), img.len().next_multiple_of(4096));
    // behind the image there may be anything
    let mut longer = padded(img.clone());
    longer.extend_from_slice(&[0xab; 5000]);
    assert_eq!(esp::walk_slice(&longer).unwrap(), info);
}

#[test]
fn walk_with_read_callback_reads_headers_only() {
    let img = synthetic_image(0);
    let mut reads = Vec::new();
    let info = esp::walk(|off, buf| {
        reads.push((off, buf.len()));
        buf.copy_from_slice(&img[off..off + buf.len()]);
        Ok::<(), ()>(())
    })
    .unwrap();
    assert_eq!(info.len, img.len());
    // header, then one header per segment
    assert_eq!(
        reads,
        vec![(0, 24), (24, 8), (24 + 8 + 0x1a0 - 0x20 + 500, 8)]
    );
    // errors of the callback pass through
    let r = esp::walk(|_, _| Err::<(), _>("flash"));
    assert_eq!(r, Err(WalkError::Read("flash")));
}

#[test]
fn walk_rejects_bad_headers() {
    let img = synthetic_image(0);
    let mut bad = img.clone();
    bad[0] = 0;
    assert_eq!(esp::walk_slice(&bad), Err(EspError::Header));
    let mut bad = img.clone();
    bad[1] = 0;
    assert_eq!(esp::walk_slice(&bad), Err(EspError::Header));
    bad[1] = 17;
    assert_eq!(esp::walk_slice(&bad), Err(EspError::Header));
    assert_eq!(esp::walk_slice(&img[..100]), Err(EspError::Truncated));
    assert_eq!(
        esp::walk_slice(&img[..img.len() - 1]),
        Err(EspError::Truncated)
    );
    // without appended hash the image is 32 bytes shorter
    let mut nohash = img.clone();
    nohash[23] = 0;
    assert_eq!(esp::walk_slice(&nohash).unwrap().len, img.len() - 32);
}

// ---------------------------------------------------------------------------
// Signature sector

#[test]
fn crc32_check_value() {
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    assert_eq!(crc32(b""), 0);
}

/// A block that is present by magic, version and CRC, with arbitrary content.
fn fake_block(fill: u8) -> [u8; SIG_BLOCK_SIZE] {
    let mut b = [fill; SIG_BLOCK_SIZE];
    b[0] = 0xe7;
    b[1] = 2;
    b[O_CRC..].fill(0);
    let crc = crc32(&b[..O_CRC]);
    b[O_CRC..O_CRC + 4].copy_from_slice(&crc.to_le_bytes());
    b
}

#[test]
fn block_presence() {
    let mut sector = [0xffu8; SECTOR_SIZE];
    assert!(parse_sector(&sector).iter().all(Option::is_none));
    sector[SIG_BLOCK_SIZE..2 * SIG_BLOCK_SIZE].copy_from_slice(&fake_block(0x11));
    let blocks = parse_sector(&sector);
    assert!(blocks[0].is_none() && blocks[2].is_none());
    let b = blocks[1].unwrap();
    assert_eq!(b.digest(), &[0x11; 32]);
    assert_eq!(b.exponent(), 0x1111_1111);
    assert_eq!(b.key_material().len(), 776);
    assert_eq!(b.key_id(), key_id_of(b.key_material()));
    // broken CRC, wrong magic, wrong version: empty
    for (at, xor) in [(20, 1u8), (0, 1), (1, 1), (O_CRC, 1)] {
        let mut s = sector;
        s[SIG_BLOCK_SIZE + at] ^= xor;
        assert!(parse_sector(&s)[1].is_none(), "byte {at}");
    }
    // padding after the CRC is not covered
    let mut s = sector;
    s[SIG_BLOCK_SIZE + 1200] = 0;
    assert!(parse_sector(&s)[1].is_some());
}

#[test]
fn unsigned_sector_and_untrusted_fake_block() {
    let digest = [9; 32];
    let sector = [0xffu8; SECTOR_SIZE];
    let r = verify_sector(&digest, &sector, &[[1; 32]]);
    assert_eq!(r.blocks, [BlockStatus::Empty; 3]);
    assert_eq!(r.outcome(), Outcome::Unsigned);
    let mut sector = sector;
    sector[..SIG_BLOCK_SIZE].copy_from_slice(&fake_block(3));
    let r = verify_sector(&digest, &sector, &[[1; 32]]);
    assert_eq!(r.blocks[0], BlockStatus::Untrusted);
    assert_eq!(r.outcome(), Outcome::Untrusted);
    // a trusted key with a block that does not verify
    let id = SigBlock::parse(&sector).unwrap().key_id();
    let r = verify_sector(&digest, &sector, &[[1; 32], id]);
    assert_eq!(r.blocks[0], BlockStatus::Bad(1));
    assert_eq!(r.outcome(), Outcome::Invalid);
    assert_eq!(r.signed_by().count(), 0);
}

#[test]
fn digest_streams_in_any_chunks() {
    let data: Vec<u8> = (0..10_000).map(|i| (i * 31) as u8).collect();
    let mut whole = Digest::new();
    whole.update(&data);
    let mut parts = Digest::new();
    for c in data.chunks(777) {
        parts.update(c);
    }
    assert_eq!(parts.position(), data.len());
    assert_eq!(whole.finalize(), parts.finalize());
}

// ---------------------------------------------------------------------------
// Signing (feature `sign`)

#[cfg(feature = "sign")]
mod signing {
    use std::sync::OnceLock;

    use rsa::RsaPrivateKey;
    use rsa::pkcs8::EncodePrivateKey;

    use super::*;
    use crate::keys;
    use crate::sign::{self, SignError};

    const PEMS: [&str; 4] = [
        include_str!("../tests/fixtures/keys/a.pem"),
        include_str!("../tests/fixtures/keys/b.pem"),
        include_str!("../tests/fixtures/keys/c.pem"),
        include_str!("../tests/fixtures/keys/d.pem"),
    ];

    fn key(i: usize) -> &'static RsaPrivateKey {
        static KEYS: OnceLock<Vec<RsaPrivateKey>> = OnceLock::new();
        &KEYS.get_or_init(|| {
            PEMS.iter()
                .map(|p| keys::parse_private_pem(p).unwrap())
                .collect()
        })[i]
    }

    fn id(i: usize) -> [u8; 32] {
        keys::key_id(&key(i).to_public_key()).unwrap()
    }

    #[test]
    fn signed_blobs() {
        let data = b"OEDF\x01 some definition".to_vec();
        let (one, s0) = sign::sign_blob(&data, key(0)).unwrap();
        assert_eq!(one.len(), data.len() + SECTOR_SIZE);
        assert_eq!(s0.index, 0);
        let (two, s1) = sign::sign_blob(&one, key(1)).unwrap();
        assert_eq!(s1.index, 1);
        assert!(matches!(
            sign::sign_blob(&two, key(1)),
            Err(SignError::DuplicateKey)
        ));
        let (got, report) = crate::blob::verify(&two, &[id(1)]).unwrap();
        assert_eq!(got, &data[..]);
        assert_eq!(report.outcome(), Outcome::Signed);
        assert!(report.is_signed_by(0));
        let (_, report) = crate::blob::verify(&two, &[id(2)]).unwrap();
        assert_eq!(report.outcome(), Outcome::Untrusted);
        let mut bad = two.clone();
        bad[3] ^= 1;
        let (_, report) = crate::blob::verify(&bad, &[id(0)]).unwrap();
        assert_eq!(report.outcome(), Outcome::Invalid);
        assert!(crate::blob::verify(&data, &[id(0)]).is_none());
    }

    fn verify(file: &[u8], trusted: &[[u8; 32]]) -> SectorReport {
        let (data, sector) = file.split_at(file.len() - SECTOR_SIZE);
        let sector: &[u8; SECTOR_SIZE] = sector.try_into().unwrap();
        let mut d = Digest::new();
        d.update(data);
        verify_sector(&d.finalize(), sector, trusted)
    }

    /// Signed with the given keys in order.
    fn signed_with(keys: &[usize]) -> Vec<u8> {
        let mut file = synthetic_image(3);
        for &k in keys {
            file = sign::sign(&file, key(k)).unwrap().0;
        }
        file
    }

    #[test]
    fn synthetic_image_is_valid() {
        esp::EspImage::validate(&synthetic_image(0)).unwrap();
    }

    #[test]
    fn sign_and_verify() {
        let raw = synthetic_image(3);
        let (file, signed) = sign::sign(&raw, key(0)).unwrap();
        assert_eq!(signed.index, 0);
        assert_eq!(signed.key_id, id(0));
        assert_eq!(file.len() % SECTOR_SIZE, 0);
        // the ESP image itself is untouched, padded with 0xFF, sector last
        assert_eq!(&file[..raw.len()], &raw[..]);
        let data_len = file.len() - SECTOR_SIZE;
        assert_eq!(data_len, raw.len().next_multiple_of(SECTOR_SIZE));
        assert!(file[raw.len()..data_len].iter().all(|&b| b == 0xff));
        let sector: &[u8; SECTOR_SIZE] = file[data_len..].try_into().unwrap();
        // blocks 1 and 2 and the tail are 0xFF
        assert!(sector[SIG_BLOCK_SIZE..].iter().all(|&b| b == 0xff));
        // the block's layout
        let b = SigBlock::parse(sector).unwrap();
        assert_eq!(&sector[..2], &[0xe7, 2]);
        assert_eq!(b.digest(), &signed.digest);
        assert_eq!(b.exponent(), 65537);
        assert_eq!(b.key_id(), id(0));
        assert!(sector[1200..SIG_BLOCK_SIZE].iter().all(|&x| x == 0));
        // verification
        let r = verify(&file, &[id(1), id(0)]);
        assert_eq!(
            r.blocks,
            [
                BlockStatus::Valid(1),
                BlockStatus::Empty,
                BlockStatus::Empty
            ]
        );
        assert_eq!(r.outcome(), Outcome::Signed);
        assert_eq!(r.signed_by().collect::<Vec<_>>(), vec![1]);
        assert!(r.is_signed_by(1) && !r.is_signed_by(0));
        verify_block_signature(&b, &signed.digest).unwrap();
        // the digest is SHA-256 over everything before the sector
        let mut d = Digest::new();
        d.update(&file[..data_len]);
        assert_eq!(d.finalize(), signed.digest);
    }

    #[test]
    fn rinv_and_m_prime_match_the_definition() {
        let public = key(0).to_public_key();
        let m = keys::key_material(&public).unwrap();
        let n = rsa::BigUint::from_bytes_le(&m[..384]);
        let rinv = rsa::BigUint::from_bytes_le(&m[388..772]);
        let one = rsa::BigUint::from(1u8);
        assert_eq!(rinv, (&one << 6144) % &n);
        let mp = u64::from(u32::from_le_bytes(m[772..776].try_into().unwrap()));
        // m' * n = -1 mod 2^32
        let n0 = u64::from(u32::from_le_bytes(m[..4].try_into().unwrap()));
        assert_eq!((mp * n0 + 1) % (1 << 32), 0);
    }

    #[test]
    fn signatures_differ_but_both_verify() {
        let raw = synthetic_image(0);
        let (a, _) = sign::sign(&raw, key(0)).unwrap();
        let (b, _) = sign::sign(&raw, key(0)).unwrap();
        assert_ne!(a, b, "PSS is randomised");
        assert_eq!(verify(&a, &[id(0)]).outcome(), Outcome::Signed);
        assert_eq!(verify(&b, &[id(0)]).outcome(), Outcome::Signed);
    }

    #[test]
    fn cosign() {
        let first = signed_with(&[0]);
        let file = sign::sign(&first, key(1)).unwrap().0;
        // the first block is kept byte for byte
        let at = file.len() - SECTOR_SIZE;
        assert_eq!(file[..at], first[..at]);
        assert_eq!(
            file[at..at + SIG_BLOCK_SIZE],
            first[at..at + SIG_BLOCK_SIZE]
        );
        let r = verify(&file, &[id(1), id(2), id(0)]);
        assert_eq!(
            r.blocks[..2],
            [BlockStatus::Valid(2), BlockStatus::Valid(0)]
        );
        assert_eq!(r.signed_by().collect::<Vec<_>>(), vec![2, 0]);
        // only one of the keys trusted
        let r = verify(&file, &[id(1)]);
        assert_eq!(
            r.blocks[..2],
            [BlockStatus::Untrusted, BlockStatus::Valid(0)]
        );
        assert_eq!(r.outcome(), Outcome::Signed);
        let r = verify(&file, &[id(2)]);
        assert_eq!(r.blocks[..2], [BlockStatus::Untrusted; 2]);
        assert_eq!(r.outcome(), Outcome::Untrusted);
    }

    #[test]
    fn tampered_data_is_bad() {
        let mut file = signed_with(&[0, 1]);
        // a padding byte: the ESP image stays valid, the digest changes
        let at = synthetic_image(3).len() + 10;
        file[at] = 0;
        let r = verify(&file, &[id(0), id(1)]);
        assert_eq!(r.blocks[..2], [BlockStatus::Bad(0), BlockStatus::Bad(1)]);
        assert_eq!(r.outcome(), Outcome::Invalid);
        // untrusted keys do not matter then
        assert_eq!(verify(&file, &[id(2)]).outcome(), Outcome::Untrusted);
    }

    #[test]
    fn tampered_signature_or_digest_is_bad() {
        let file = signed_with(&[0]);
        let sector_at = file.len() - SECTOR_SIZE;
        for at in [4, 812, 812 + 383] {
            let mut f = file.clone();
            f[sector_at + at] ^= 0x01;
            let crc = crc32(&f[sector_at..sector_at + O_CRC]);
            f[sector_at + O_CRC..sector_at + O_CRC + 4].copy_from_slice(&crc.to_le_bytes());
            let r = verify(&f, &[id(0)]);
            assert_eq!(r.blocks[0], BlockStatus::Bad(0), "byte {at}");
        }
        // without fixing the CRC the block is simply not present
        let mut f = file.clone();
        f[sector_at + 812] ^= 1;
        let r = verify(&f, &[id(0)]);
        assert_eq!(r.outcome(), Outcome::Unsigned);
        // swapping in another key's n, with its rinv and m', changes the key id
        let other = signed_with(&[1]);
        let mut f = file.clone();
        let o = other.len() - SECTOR_SIZE;
        f[sector_at + 36..sector_at + 812].copy_from_slice(&other[o + 36..o + 812]);
        let crc = crc32(&f[sector_at..sector_at + O_CRC]);
        f[sector_at + O_CRC..sector_at + O_CRC + 4].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(verify(&f, &[id(0)]).outcome(), Outcome::Untrusted);
        assert_eq!(verify(&f, &[id(1)]).blocks[0], BlockStatus::Bad(0));
    }

    #[test]
    fn untrusted_and_unsigned() {
        let file = signed_with(&[0]);
        let r = verify(&file, &[id(1)]);
        assert_eq!(r.outcome(), Outcome::Untrusted);
        assert_eq!(r.blocks[0], BlockStatus::Untrusted);
        assert_eq!(verify(&file, &[]).outcome(), Outcome::Untrusted);
        // an image that is not signed at all has no sector
        assert!(sign::split_signed(&padded(synthetic_image(0))).is_none());
        assert!(sign::split_signed(&synthetic_image(0)).is_none());
    }

    #[test]
    fn broken_crc_block_counts_as_empty() {
        let mut file = signed_with(&[0, 1]);
        let at = file.len() - SECTOR_SIZE;
        file[at + 100] ^= 1; // block 0: CRC wrong
        let r = verify(&file[..], &[id(0), id(1)]);
        // espsecure stops at the first empty block; we report per block
        assert_eq!(r.blocks[0], BlockStatus::Empty);
        assert_eq!(r.blocks[1], BlockStatus::Valid(1));
        // with block 0 gone the file no longer counts as signed (it must start with a block)
        assert!(sign::split_signed(&file).is_none());
    }

    #[test]
    fn duplicate_key_is_refused() {
        let file = signed_with(&[0]);
        assert_eq!(
            sign::sign(&file, key(0)).unwrap_err(),
            SignError::DuplicateKey
        );
        let file = signed_with(&[0, 1]);
        assert_eq!(
            sign::sign(&file, key(1)).unwrap_err(),
            SignError::DuplicateKey
        );
    }

    #[test]
    fn at_most_three_blocks() {
        let file = signed_with(&[0, 1, 2]);
        assert_eq!(
            verify(&file, &[id(0), id(1), id(2)]).blocks,
            [
                BlockStatus::Valid(0),
                BlockStatus::Valid(1),
                BlockStatus::Valid(2)
            ]
        );
        assert_eq!(sign::sign(&file, key(3)).unwrap_err(), SignError::Full);
    }

    #[test]
    fn existing_digest_mismatch_is_refused() {
        let mut file = signed_with(&[0]);
        // image modified after signing (and its checksum and hash fixed)
        file[0x100] ^= 0xff;
        let len = synthetic_image(3).len();
        esp::EspImage::parse(&file).unwrap().fix(&mut file[..len]);
        assert_eq!(
            sign::sign(&file, key(1)).unwrap_err(),
            SignError::DigestMismatch
        );
    }

    #[test]
    fn bad_images_are_refused() {
        let raw = synthetic_image(0);
        // checksum
        let mut bad = raw.clone();
        bad[0x40] ^= 1;
        assert_eq!(
            sign::sign(&bad, key(0)).unwrap_err(),
            SignError::Esp(EspError::BadChecksum)
        );
        // junk behind the image
        let mut bad = padded(raw.clone());
        bad[raw.len() + 5] = 0;
        assert_eq!(
            sign::sign(&bad, key(0)).unwrap_err(),
            SignError::Esp(EspError::Trailing)
        );
        // no metadata block
        let mut bad = raw.clone();
        bad[BLOCK_OFFSET] = 0;
        esp::EspImage::parse(&bad).unwrap().fix(&mut bad);
        assert_eq!(
            sign::sign(&bad, key(0)).unwrap_err(),
            SignError::Image(Error::BlockMagic)
        );
    }

    #[test]
    fn already_padded_input_is_signed_like_unpadded() {
        let raw = synthetic_image(0);
        let (a, _) = sign::sign(&padded(raw.clone()), key(0)).unwrap();
        let (b, _) = sign::sign(&raw, key(0)).unwrap();
        assert_eq!(a.len(), b.len());
        assert_eq!(a[..a.len() - SECTOR_SIZE], b[..b.len() - SECTOR_SIZE]);
    }

    #[test]
    fn key_ids_are_stable_and_independent_of_the_file_form() {
        let public_pem = keys::public_pem(&key(0).to_public_key());
        assert!(public_pem.starts_with("-----BEGIN PUBLIC KEY-----\n"));
        let from_public = keys::parse_public_pem(&public_pem).unwrap();
        let from_private = keys::parse_public_pem(PEMS[0]).unwrap();
        assert_eq!(from_public, from_private);
        assert_eq!(keys::key_id(&from_public).unwrap(), id(0));
        // PKCS#8 private key
        let pkcs8 = key(0).to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        assert!(pkcs8.starts_with("-----BEGIN PRIVATE KEY-----"));
        let again = keys::parse_private_pem(&pkcs8).unwrap();
        assert_eq!(keys::key_id(&again.to_public_key()).unwrap(), id(0));
        // our PEM writer writes what espsecure writes (PKCS#1)
        let written = keys::private_pem(key(0));
        assert!(written.starts_with("-----BEGIN RSA PRIVATE KEY-----\n"));
        assert_eq!(written, PEMS[0]);
        // distinct keys, distinct ids
        assert_ne!(id(0), id(1));
        // the id of a signed block equals the id of the key
        let file = signed_with(&[2]);
        let sector: &[u8; SECTOR_SIZE] = file[file.len() - SECTOR_SIZE..].try_into().unwrap();
        assert_eq!(parse_sector(sector)[0].unwrap().key_id(), id(2));
    }

    #[test]
    fn keys_survive_mangled_whitespace() {
        let pem = PEMS[0];
        let want = id(0);
        let public = keys::public_pem(&key(0).to_public_key());
        let variants = [
            pem.replace('\n', "\r\n"),
            alloc::format!("\n\n  {pem}\n\n"),
            pem.lines()
                .map(|l| alloc::format!("  {l}  "))
                .collect::<Vec<_>>()
                .join("\n"),
            pem.replace('\n', " "),
            pem.replace('\n', ""),
            alloc::format!("pasted:\n{pem}trailing text"),
        ];
        for v in &variants {
            let k = keys::parse_private_pem(v).unwrap_or_else(|e| panic!("{e}: {v:?}"));
            assert_eq!(keys::key_id(&k.to_public_key()).unwrap(), want);
            assert_eq!(
                keys::key_id(&keys::parse_public_pem(v).unwrap()).unwrap(),
                want
            );
        }
        let k = keys::parse_public_pem(&public.replace('\n', " ")).unwrap();
        assert_eq!(keys::key_id(&k).unwrap(), want);
        // the public key where the private one is needed: said so
        assert_eq!(
            keys::parse_private_pem(&public).unwrap_err(),
            keys::KeyError::NotPrivate
        );
        // still refused: no markers, mismatched markers, broken base64
        for bad in [
            pem.lines()
                .filter(|l| !l.starts_with("-----"))
                .collect::<String>(),
            pem.replace("-----END RSA PRIVATE KEY-----", "-----END PUBLIC KEY-----"),
            pem.replacen('M', "!", 1),
        ] {
            assert_eq!(
                keys::parse_private_pem(&bad).unwrap_err(),
                keys::KeyError::Parse
            );
        }
    }

    #[test]
    fn key_checks() {
        assert!(keys::parse_private_pem("nonsense").is_err());
        let small = RsaPrivateKey::new(&mut rand_core::OsRng, 2048).unwrap();
        let pem = keys::private_pem(&small);
        assert_eq!(
            keys::parse_private_pem(&pem).unwrap_err(),
            keys::KeyError::Size(2048)
        );
        assert_eq!(
            keys::parse_public_pem(&pem).unwrap_err(),
            keys::KeyError::Size(2048)
        );
    }

    #[test]
    fn generated_key_works() {
        let k = keys::generate().unwrap();
        keys::check(&k.to_public_key()).unwrap();
        let pem = keys::private_pem(&k);
        assert_eq!(keys::parse_private_pem(&pem).unwrap(), k);
        let kid = keys::key_id(&k.to_public_key()).unwrap();
        let (file, signed) = sign::sign(&synthetic_image(0), &k).unwrap();
        assert_eq!(signed.key_id, kid);
        assert_eq!(verify(&file, &[kid]).outcome(), Outcome::Signed);
    }
}
