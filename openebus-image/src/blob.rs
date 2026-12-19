//! Signed data files that are not firmware images (device definitions):
//! the data, then a signature sector in the image format (up to three
//! RSA-3072-PSS blocks, see [`crate::sector`]) over the SHA-256 of the data.

use crate::Digest;
use crate::sector::{SECTOR_SIZE, SectorReport, SigBlock, verify_sector};

/// Splits a signed file into data and signature sector: the last 4096
/// bytes, if they start with a signature block.
pub fn split(file: &[u8]) -> Option<(&[u8], &[u8; SECTOR_SIZE])> {
    if file.len() < SECTOR_SIZE {
        return None;
    }
    let (data, sector) = file.split_at(file.len() - SECTOR_SIZE);
    SigBlock::parse(sector)?;
    Some((data, sector.try_into().ok()?))
}

/// SHA-256 of the data.
pub fn digest(data: &[u8]) -> [u8; 32] {
    let mut d = Digest::new();
    d.update(data);
    d.finalize()
}

/// Checks a signed file against the trusted key ids; returns the data and
/// the report (`None`: no signature sector).
pub fn verify<'a>(file: &'a [u8], trusted: &[[u8; 32]]) -> Option<(&'a [u8], SectorReport)> {
    let (data, sector) = split(file)?;
    Some((data, verify_sector(&digest(data), sector, trusted)))
}
