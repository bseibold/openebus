//! Tests on synthetic ESP images.

use super::*;

const SEED_A: [u8; 32] = [1; 32];
const SEED_B: [u8; 32] = [2; 32];

fn pubkey(seed: &[u8; 32]) -> [u8; 32] {
    *ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new(*seed)).pk
}

fn put32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// Unsigned image: header, 3 segments (segment 0 holds app desc and block),
/// padding, checksum, hash.
fn image() -> Vec<u8> {
    let mut v = vec![0xe9, 3, 2, 0x2f];
    put32(&mut v, 0x4200_0000);
    v.extend_from_slice(&[0; 4]);
    v.extend_from_slice(&[0; 4]);
    v[12..14].copy_from_slice(&5u16.to_le_bytes());
    v.resize(24, 0);
    v[23] = 1;
    // segment 0: 0x20.. to 0x2c0 + 1000
    let seg0 = 0x2c0 - 0x20 + 1000;
    put32(&mut v, 0x3c00_0020);
    put32(&mut v, seg0 as u32);
    let mut data: Vec<u8> = (0..seg0).map(|i| (i * 7 + 3) as u8).collect();
    data[..4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
    let block = Block::new("ebus-v5", "1.2.3", "dev", "5b6ef7f0", 5, 0, 1_700_000_000);
    data[BLOCK_OFFSET - 0x20..SLOTS_END - 0x20].copy_from_slice(block.as_bytes());
    v.extend_from_slice(&data);
    for (addr, len) in [(0x3fc8_0000u32, 603usize), (0x4200_0020, 1001)] {
        put32(&mut v, addr);
        put32(&mut v, len as u32);
        v.extend((0..len).map(|i| (i * 13 + len) as u8));
    }
    let pos = v.len();
    v.resize((pos | 15) + 1 + 32, 0);
    #[cfg(feature = "sign")]
    esp::EspImage::parse(&v).unwrap().fix(&mut v);
    v
}

#[test]
fn block_layout() {
    let b = Block::new("ebus-v5", "1.2.3", "dev", "abc-dirty", 5, FLAG_DIRTY, 42);
    let mut img = vec![0; HEADER_LEN];
    img[APP_DESC_OFFSET..APP_DESC_OFFSET + 4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
    img[BLOCK_OFFSET..SLOTS_END].copy_from_slice(b.as_bytes());
    let m = Metadata::parse(&img).unwrap();
    assert_eq!(
        (
            m.board,
            m.version,
            m.channel,
            m.commit,
            m.chip_id,
            m.build_time,
            m.signed_len
        ),
        ("ebus-v5", "1.2.3", "dev", "abc-dirty", 5, 42, 0)
    );
    assert!(m.dirty());
    assert!(slots(&img).unwrap().iter().all(Slot::is_empty));
}

#[test]
fn parse_rejects() {
    let img = image();
    assert!(Metadata::parse(&img).is_ok());
    assert_eq!(Metadata::parse(&img[..100]), Err(Error::TooShort));
    let mut b = img.clone();
    b[0x20] ^= 1;
    assert_eq!(Metadata::parse(&b), Err(Error::AppDescMagic));
    let mut b = img.clone();
    b[BLOCK_OFFSET] = b'X';
    assert_eq!(Metadata::parse(&b), Err(Error::BlockMagic));
    let mut b = img.clone();
    b[BLOCK_OFFSET + 4] = 2;
    assert_eq!(Metadata::parse(&b), Err(Error::Format(2)));
    let mut b = img.clone();
    b[BLOCK_OFFSET + 8] = 0;
    assert_eq!(Metadata::parse(&b), Err(Error::BlockSize(0x100)));
    let mut b = img.clone();
    b[BLOCK_OFFSET + 16 + 15] = b'x'; // board not NUL-terminated
    assert_eq!(Metadata::parse(&b), Err(Error::Text("board")));
    let mut b = img.clone();
    b[BLOCK_OFFSET + 64 + 8] = b'x'; // junk after the NUL
    assert_eq!(Metadata::parse(&b), Err(Error::Text("channel")));
    let mut b = img;
    b[BLOCK_OFFSET + 32] = 0xff; // not UTF-8
    assert_eq!(Metadata::parse(&b), Err(Error::Text("version")));
}

#[test]
fn text_too_long_is_const_error() {
    let r = std::panic::catch_unwind(|| Block::new("0123456789abcdef", "", "", "", 5, 0, 0));
    assert!(r.is_err());
}

/// Signs without the `sign` feature: digest by hand.
fn sign_raw(img: &mut [u8], seed: &[u8; 32], slot: usize) {
    let signed_len = (img.len() - TRAILER_LEN) as u32;
    img[BLOCK_OFFSET + 104..BLOCK_OFFSET + 108].copy_from_slice(&signed_len.to_le_bytes());
    let pair = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new(*seed));
    let mut d = Digest::new(signed_len).unwrap();
    d.update(img);
    let sig = pair.sk.sign(message(&d.finalize()), None);
    let at = SLOTS_START + slot * SLOT_SIZE;
    img[at..at + 8].copy_from_slice(&key_id(&pair.pk));
    img[at + 8..at + SLOT_SIZE].copy_from_slice(sig.as_ref());
}

#[test]
fn verify_raw() {
    let (a, b) = (pubkey(&SEED_A), pubkey(&SEED_B));
    let mut img = image();
    assert_eq!(verify_image(&img, &[a]), Err(Error::SignedLen));
    sign_raw(&mut img, &SEED_A, 0);
    let by = verify_image(&img, &[b, a]).unwrap();
    assert_eq!(by.keys().collect::<Vec<_>>(), [1]);
    assert_eq!(verify_image(&img, &[b]), Err(Error::NoValidSignature));
    assert_eq!(verify_image(&img, &[]), Err(Error::NoValidSignature));
    sign_raw(&mut img, &SEED_B, 1);
    assert_eq!(
        verify_image(&img, &[a, b])
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        [0, 1]
    );
    assert_eq!(
        verify_image(&img, &[b]).unwrap().keys().collect::<Vec<_>>(),
        [0]
    );
    // A corrupt slot of A does not hurt B.
    img[SLOTS_START + 20] ^= 1;
    assert_eq!(verify_image(&img, &[a]), Err(Error::NoValidSignature));
    assert_eq!(
        verify_image(&img, &[a, b])
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        [1]
    );
    // Wrong length.
    assert_eq!(
        verify_image(&img[..img.len() - 1], &[b]),
        Err(Error::SignedLen)
    );
}

#[test]
fn duplicate_slot_counts_once() {
    let a = pubkey(&SEED_A);
    let mut img = image();
    sign_raw(&mut img, &SEED_A, 0);
    let (first, rest) = img[SLOTS_START..].split_at_mut(SLOT_SIZE);
    rest[..SLOT_SIZE].copy_from_slice(first);
    assert_eq!(verify_image(&img, &[a]).unwrap().keys().count(), 1);
}

#[test]
fn tampering_fails() {
    let a = pubkey(&SEED_A);
    let mut img = image();
    sign_raw(&mut img, &SEED_A, 0);
    for at in [
        BLOCK_OFFSET + 20,
        0x30,
        0x1a0 - 1,
        0x2c0,
        1500,
        img.len() - 34,
    ] {
        let mut b = img.clone();
        b[at] ^= 1;
        assert_eq!(
            verify_image(&b, &[a]),
            Err(Error::NoValidSignature),
            "offset {at:#x}"
        );
    }
    // Checksum and appended hash are not signed.
    let mut b = img.clone();
    let n = b.len();
    b[n - 1] ^= 1;
    b[n - 33] ^= 1;
    assert!(verify_image(&b, &[a]).is_ok());
}

#[test]
fn streaming_digest_matches() {
    let mut img = image();
    sign_raw(&mut img, &SEED_A, 0);
    let signed_len = (img.len() - TRAILER_LEN) as u32;
    let mut whole = Digest::new(signed_len).unwrap();
    whole.update(&img);
    let whole = whole.finalize();
    let mut reference = Sha256::new();
    reference.update(&img[..SLOTS_START]);
    reference.update(&img[SLOTS_END..signed_len as usize]);
    assert_eq!(whole, <[u8; 32]>::from(reference.finalize()));

    let mut sizes = vec![1, 7, 64, 100, 4096, 1 << 20];
    sizes.extend([
        SLOTS_START - 1,
        SLOTS_START,
        SLOTS_END - 1,
        SLOTS_END,
        SLOTS_END + 1,
    ]);
    sizes.extend([
        signed_len as usize - 1,
        signed_len as usize,
        signed_len as usize + 1,
    ]);
    for n in sizes {
        let mut d = Digest::new(signed_len).unwrap();
        img.chunks(n).for_each(|c| d.update(c));
        assert_eq!(d.position(), img.len());
        assert_eq!(d.finalize(), whole, "chunk size {n}");
    }
    // Uneven chunks that straddle the boundaries.
    let mut d = Digest::new(signed_len).unwrap();
    let cuts = [
        0,
        5,
        SLOTS_START - 3,
        SLOTS_START + 40,
        SLOTS_END + 2,
        signed_len as usize - 2,
        img.len(),
    ];
    cuts.windows(2).for_each(|w| d.update(&img[w[0]..w[1]]));
    assert_eq!(d.finalize(), whole);
    assert_eq!(
        Digest::new(SLOTS_END as u32 - 1).err(),
        Some(Error::SignedLen)
    );
}

#[cfg(feature = "sign")]
mod signing {
    use super::*;
    use crate::esp::{EspError, EspImage, find_app};
    use crate::sign::{SignError, sign_image, sign_merged};

    #[test]
    fn synthetic_image_is_valid() {
        let img = image();
        let e = EspImage::validate(&img).unwrap();
        assert_eq!((e.segments.len(), e.chip_id, e.hash_appended), (3, 5, true));
        assert_eq!(e.checksum_pos, img.len() - 33);
        assert_eq!((e.checksum_pos + 1) % 16, 0);
        let mut b = img.clone();
        b[0x400] ^= 1;
        assert_eq!(EspImage::validate(&b), Err(EspError::BadChecksum));
        let mut b = img.clone();
        b[0x30] ^= 1;
        b[e.checksum_pos] ^= 1;
        b[0x30] ^= 1;
        assert_eq!(EspImage::validate(&b), Err(EspError::BadChecksum));
        let mut b = img.clone();
        b[0x3f] ^= 0x11;
        b[0x40] ^= 0x11; // checksum unchanged, hash not
        assert_eq!(EspImage::validate(&b), Err(EspError::BadHash));
        let mut b = img;
        b.push(0);
        assert_eq!(EspImage::validate(&b), Err(EspError::Trailing));
    }

    #[test]
    fn sign_and_cosign() {
        let (a, b) = (pubkey(&SEED_A), pubkey(&SEED_B));
        let mut img = image();
        let s = sign_image(&mut img, &SEED_A).unwrap();
        assert_eq!((s.slot, s.key_id), (0, key_id(&a)));
        EspImage::validate(&img).unwrap();
        assert_eq!(
            verify_image(&img, &[a]).unwrap().keys().collect::<Vec<_>>(),
            [0]
        );
        assert_eq!(
            Metadata::parse(&img).unwrap().signed_len as usize,
            img.len() - 33
        );
        assert_eq!(verify_image(&img, &[b]), Err(Error::NoValidSignature));

        assert_eq!(sign_image(&mut img, &SEED_A), Err(SignError::DuplicateKey));
        assert_eq!(sign_image(&mut img, &SEED_B).unwrap().slot, 1);
        EspImage::validate(&img).unwrap();
        assert_eq!(verify_image(&img, &[a, b]).unwrap().keys().count(), 2);
        // Replacing B's slot content leaves A valid.
        let mut x = img.clone();
        x[SLOTS_START + SLOT_SIZE + 30] ^= 1;
        assert_eq!(
            verify_image(&x, &[a, b])
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            [0]
        );

        for seed in [[3; 32], [4; 32]] {
            sign_image(&mut img, &seed).unwrap();
        }
        EspImage::validate(&img).unwrap();
        assert_eq!(sign_image(&mut img, &[5; 32]), Err(SignError::SlotsFull));
        assert_eq!(
            verify_image(&img, &[a, b, pubkey(&[4; 32])])
                .unwrap()
                .keys()
                .count(),
            3
        );
    }

    #[test]
    fn rejects_bad_input() {
        let mut img = image();
        let mut b = img.clone();
        b[0x300] ^= 1;
        assert_eq!(
            sign_image(&mut b, &SEED_A),
            Err(SignError::Esp(EspError::BadChecksum))
        );
        // Wrong signed_len in an already signed image.
        sign_image(&mut img, &SEED_A).unwrap();
        img[BLOCK_OFFSET + 104] ^= 1;
        EspImage::parse(&img).unwrap().fix(&mut img);
        assert!(matches!(
            sign_image(&mut img, &SEED_B),
            Err(SignError::SignedLenMismatch { .. })
        ));
        // No block.
        let mut b = image();
        b[BLOCK_OFFSET] = 0;
        EspImage::parse(&b).unwrap().fix(&mut b);
        assert_eq!(
            sign_image(&mut b, &SEED_A),
            Err(SignError::Image(Error::BlockMagic))
        );
    }

    #[test]
    fn merged_image() {
        let a = pubkey(&SEED_A);
        let app = image();
        let mut boot = vec![0xe9, 1, 2, 0x2f];
        boot.resize(24, 0);
        boot.extend_from_slice(&[0, 0, 0, 0x40, 16, 0, 0, 0]);
        boot.extend_from_slice(&[0x55; 16]);
        let mut merged = boot.clone();
        merged.resize(0x10000, 0xff);
        merged.extend_from_slice(&app);
        merged.resize(0x10000 + app.len() + 5000, 0xff);
        assert_eq!(find_app(&merged), Some(0x10000..0x10000 + app.len()));
        assert_eq!(find_app(&app), Some(0..app.len()));
        assert_eq!(find_app(&boot), None);
        let before = merged.clone();
        let (range, _) = sign_merged(&mut merged, &SEED_A).unwrap();
        assert_eq!(
            verify_image(&merged[range.clone()], &[a])
                .unwrap()
                .keys()
                .count(),
            1
        );
        assert_eq!(merged[..0x10000], before[..0x10000]);
        assert_eq!(merged[range.end..], before[range.end..]);
        assert_eq!(
            sign_merged(&mut boot, &SEED_A).err(),
            Some(SignError::NoApp)
        );
    }

    #[test]
    fn key_files() {
        let (seed, public) = keys::generate();
        assert_eq!(keys::public_key(&seed), public);
        let text = keys::format(&seed);
        assert_eq!(text.len(), 65);
        assert_eq!(keys::parse(&text), Ok(seed));
        assert_eq!(keys::parse(&format!("  {}\r\n\n", text.trim())), Ok(seed));
        assert!(keys::parse("abcd").is_err());
        assert!(keys::parse(&"g".repeat(64)).is_err());
    }
}
