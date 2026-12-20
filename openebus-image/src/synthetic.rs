//! Synthetic ESP application images with an openebus metadata block, for
//! tests of the update machinery (host simulator, device crate): a valid
//! image structure (header, three segments, checksum and appended hash)
//! that carries the given metadata, but no real code. Sign it with
//! [`crate::sign::sign`].

use alloc::vec::Vec;

use crate::esp::EspImage;
use crate::{APP_DESC_MAGIC, BLOCK_OFFSET, Block, HEADER_LEN};

/// What the image says about itself.
#[derive(Debug, Clone, Copy)]
pub struct Spec<'a> {
    pub board: &'a str,
    /// ESP chip id (ESP32-C3 = 5).
    pub chip_id: u16,
    pub version: &'a str,
    pub channel: &'a str,
    pub commit: &'a str,
    pub secure_version: u32,
    /// Unix seconds.
    pub build_time: u64,
    /// Block flags (`FLAG_DIRTY`).
    pub flags: u16,
}

impl Default for Spec<'_> {
    fn default() -> Self {
        Self {
            board: "ebus-v5",
            chip_id: 5,
            version: "1.2.3",
            channel: "dev",
            commit: "5b6ef7f0",
            secure_version: 0,
            build_time: 1_700_000_000,
            flags: 0,
        }
    }
}

fn put32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// The unsigned image, as `espflash save-image` writes it (not padded to a
/// sector). The bytes after the metadata depend on `spec` only through the
/// header, so images of different builds differ.
pub fn image(spec: &Spec<'_>) -> Vec<u8> {
    let mut v = alloc::vec![0xe9, 3, 2, 0x2f];
    put32(&mut v, 0x4200_0000);
    v.extend_from_slice(&[0; 8]);
    v[12..14].copy_from_slice(&spec.chip_id.to_le_bytes());
    v.resize(24, 0);
    // the hash is appended
    v[23] = 1;
    let seg0 = HEADER_LEN - 0x20 + 6000;
    put32(&mut v, 0x3c00_0020);
    put32(&mut v, seg0 as u32);
    let mut data: Vec<u8> = (0..seg0).map(|i| (i * 7 + 3) as u8).collect();
    data[..4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
    data[4..8].copy_from_slice(&spec.secure_version.to_le_bytes());
    let block = Block::new(
        spec.board,
        spec.version,
        spec.channel,
        spec.commit,
        spec.chip_id,
        spec.flags,
        spec.build_time,
    );
    data[BLOCK_OFFSET - 0x20..HEADER_LEN - 0x20].copy_from_slice(block.as_bytes());
    v.extend_from_slice(&data);
    for (addr, len) in [(0x3fc8_0000u32, 603usize), (0x4200_0020, 1001)] {
        put32(&mut v, addr);
        put32(&mut v, len as u32);
        v.extend((0..len).map(|i| (i * 13 + len) as u8));
    }
    let pos = v.len();
    v.resize((pos | 15) + 1 + 32, 0);
    EspImage::parse(&v).expect("synthetic image").fix(&mut v);
    v
}
