//! Migration of an adapter from the first partition table to the current one,
//! over the air, by the firmware itself (the firmware glue is
//! `firmware/src/migrate.rs`).
//!
//! | | first table ([`OLD`]) | current table ([`NEW`]) |
//! |---|---|---|
//! | `nvs` | 0x9000, 24 KB | the same |
//! | `ota_0` | 0x10000, 1984 KB | 0x10000, 1920 KB |
//! | `otadata` | 0x200000 | 0x3D0000 |
//! | `ota_1` | 0x210000, 1984 KB | 0x1F0000, 1920 KB |
//! | `defs` | – | 0x3D2000, 184 KB |
//!
//! `ota_0` starts at the same address in both, so a firmware running from the
//! old `ota_0` keeps running from the new one:
//!
//! - **from `ota_0`** ([`Step::SwitchTable`]): erase the new `otadata` and
//!   `defs` (both inside the old `ota_1`, never the running image), write one
//!   `otadata` entry that boots `ota_0` as valid, write the new table, restart.
//! - **from `ota_1`** ([`Step::CopyToFirstSlot`]): copy the running image to
//!   `ota_0`, check the copy, make `ota_0` the boot partition, restart; the
//!   next boot runs from `ota_0` and does the step above.
//!
//! Only after the firmware is confirmed (never during the trial of an update:
//! the copy overwrites the firmware a rollback would go back to), and only if
//! the table is exactly [`OLD`]: any other table is left alone.
//!
//! A power loss before the table is rewritten is harmless (the old table and
//! the old `otadata` still boot `ota_0`; the migration runs again). Rewriting
//! the table (erase the 4 KB sector at 0x8000, write 192 bytes) is the one
//! moment of risk: power lost in those ~50 ms leaves no table, and the
//! adapter needs a USB flash.

use alloc::vec::Vec;

use md5::{Digest, Md5};

/// Offset of the partition table.
pub const TABLE: u32 = 0x8000;
/// The flash sector of the table.
pub const SECTOR: u32 = 0x1000;
const ENTRY: usize = 32;
const MAX_ENTRIES: usize = 95;

/// A partition table entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Partition {
    pub kind: u8,
    pub subtype: u8,
    pub offset: u32,
    pub size: u32,
    pub name: &'static str,
}

const fn part(kind: u8, subtype: u8, offset: u32, size: u32, name: &'static str) -> Partition {
    Partition {
        kind,
        subtype,
        offset,
        size,
        name,
    }
}

/// The first partition table (until 0.1.0-beta.2).
pub const OLD: [Partition; 4] = [
    part(0x01, 0x02, 0x9000, 0x6000, "nvs"),
    part(0x00, 0x10, 0x10000, 0x1f0000, "ota_0"),
    part(0x01, 0x00, 0x200000, 0x2000, "otadata"),
    part(0x00, 0x11, 0x210000, 0x1f0000, "ota_1"),
];

/// The current partition table (`firmware/partitions.csv`).
pub const NEW: [Partition; 5] = [
    part(0x01, 0x02, 0x9000, 0x6000, "nvs"),
    part(0x00, 0x10, 0x10000, 0x1e0000, "ota_0"),
    part(0x00, 0x11, 0x1f0000, 0x1e0000, "ota_1"),
    part(0x01, 0x00, 0x3d0000, 0x2000, "otadata"),
    part(0x01, 0x06, 0x3d2000, 0x2e000, "defs"),
];

fn find(parts: &[Partition], name: &str) -> Partition {
    *parts.iter().find(|p| p.name == name).expect("partition")
}

/// The binary table of `parts` as ESP-IDF and espflash write it: the
/// entries, then the MD5 entry (`EB EB`, 14 bytes `FF`, MD5 of the entries).
/// The rest of the sector stays erased.
pub fn table_bytes(parts: &[Partition]) -> Vec<u8> {
    let mut out = Vec::with_capacity((parts.len() + 1) * ENTRY);
    for p in parts {
        let mut e = [0u8; ENTRY];
        e[0] = 0xaa;
        e[1] = 0x50;
        e[2] = p.kind;
        e[3] = p.subtype;
        e[4..8].copy_from_slice(&p.offset.to_le_bytes());
        e[8..12].copy_from_slice(&p.size.to_le_bytes());
        e[12..12 + p.name.len()].copy_from_slice(p.name.as_bytes());
        out.extend_from_slice(&e);
    }
    let digest = Md5::digest(&out);
    let mut e = [0xffu8; ENTRY];
    e[0] = 0xeb;
    e[1] = 0xeb;
    e[16..].copy_from_slice(&digest);
    out.extend_from_slice(&e);
    out
}

/// The entries of a raw table (until the first that is not one).
fn entries(table: &[u8]) -> impl Iterator<Item = &[u8; ENTRY]> {
    table
        .as_chunks::<ENTRY>()
        .0
        .iter()
        .take(MAX_ENTRIES)
        .take_while(|e| e[0] == 0xaa && e[1] == 0x50)
}

fn same(e: &[u8; ENTRY], p: &Partition) -> bool {
    let word = |i: usize| u32::from_le_bytes([e[i], e[i + 1], e[i + 2], e[i + 3]]);
    let label = &e[12..28];
    let end = label.iter().position(|&b| b == 0).unwrap_or(label.len());
    e[2] == p.kind
        && e[3] == p.subtype
        && word(4) == p.offset
        && word(8) == p.size
        && &label[..end] == p.name.as_bytes()
        && word(28) == 0
}

/// `table` has exactly the entries of `parts`, in this order.
pub fn matches(table: &[u8], parts: &[Partition]) -> bool {
    entries(table).count() == parts.len() && entries(table).zip(parts).all(|(e, p)| same(e, p))
}

/// Which table the adapter has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Old,
    New,
    /// Neither: never touched.
    Other,
}

pub fn layout(table: &[u8]) -> Layout {
    if matches(table, &OLD) {
        Layout::Old
    } else if matches(table, &NEW) {
        Layout::New
    } else {
        Layout::Other
    }
}

/// `ota_state` values of an `otadata` entry (ESP-IDF `esp_ota_img_states_t`).
pub const STATE_VALID: u32 = 2;

/// An `otadata` entry: `seq`, 20 bytes label (erased), `state`, CRC of `seq`
/// (`esp_rom_crc32_le(UINT32_MAX, seq)`, zlib's CRC-32 continued from
/// `0xFFFFFFFF`). The bootloader boots slot `(seq - 1) % slots`.
pub fn otadata_entry(seq: u32, state: u32) -> [u8; 32] {
    let mut e = [0xffu8; 32];
    e[0..4].copy_from_slice(&seq.to_le_bytes());
    e[24..28].copy_from_slice(&state.to_le_bytes());
    e[28..32].copy_from_slice(&crc32_from(u32::MAX, &seq.to_le_bytes()).to_le_bytes());
    e
}

/// CRC-32 (zlib) of `data`, continued from `crc` (a previous result).
fn crc32_from(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    for &byte in data {
        c ^= u32::from(byte);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg());
        }
    }
    !c
}

/// What to do now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// The current table (or a foreign one): nothing.
    Nothing,
    /// Not now: wait (e.g. during the trial of an update).
    Later(&'static str),
    /// Cannot be done over the air.
    Refuse(&'static str),
    /// Copy `len` bytes of the running image from `from` to `to` (the first
    /// slot), compare, make the first slot the boot partition, restart.
    CopyToFirstSlot { from: u32, to: u32, len: u32 },
    /// Erase `erase` (new `otadata` and `defs`), write `otadata` (the entry
    /// at `otadata_at`), then the new table at [`TABLE`], restart.
    SwitchTable {
        erase: (u32, u32),
        otadata_at: u32,
        otadata: [u8; 32],
        table: Vec<u8>,
    },
}

/// The step for an adapter with `table`, running from slot `booted` (index
/// into the OTA slots) an image of `image_len` bytes (including its signature
/// sector); `confirmed`: the firmware is not on trial.
pub fn plan(table: &[u8], booted: Option<usize>, image_len: u32, confirmed: bool) -> Step {
    match layout(table) {
        Layout::New | Layout::Other => return Step::Nothing,
        Layout::Old => {}
    }
    if !confirmed {
        return Step::Later("the firmware is on trial");
    }
    let first = find(&NEW, "ota_0");
    if image_len == 0 || image_len > first.size {
        return Step::Refuse("the firmware does not fit the new app slot");
    }
    match booted {
        Some(0) => {
            let otadata = find(&NEW, "otadata");
            let defs = find(&NEW, "defs");
            Step::SwitchTable {
                erase: (otadata.offset, defs.offset + defs.size),
                otadata_at: otadata.offset,
                otadata: otadata_entry(1, STATE_VALID),
                table: table_bytes(&NEW),
            }
        }
        Some(1) => Step::CopyToFirstSlot {
            from: find(&OLD, "ota_1").offset,
            to: find(&OLD, "ota_0").offset,
            len: image_len,
        },
        _ => Step::Refuse("not running from an OTA slot"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table espflash 4.7 writes for `firmware/partitions.csv`.
    const ESPFLASH_NEW: &str = "aa50010200900000006000006e76730000000000000000000000000000000000\
        aa5000100000010000001e006f74615f30000000000000000000000000000000\
        aa50001100001f0000001e006f74615f31000000000000000000000000000000\
        aa50010000003d00002000006f74616461746100000000000000000000000000\
        aa50010600203d0000e002006465667300000000000000000000000000000000\
        ebebffffffffffffffffffffffffffffbc4a725dd9ff8074be553009a2f597a0";

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn sector(bytes: &[u8]) -> Vec<u8> {
        let mut s = bytes.to_vec();
        s.resize(SECTOR as usize, 0xff);
        s
    }

    #[test]
    fn new_table_is_what_espflash_writes() {
        assert_eq!(table_bytes(&NEW), hex(ESPFLASH_NEW));
    }

    #[test]
    fn layouts() {
        assert_eq!(layout(&sector(&table_bytes(&OLD))), Layout::Old);
        assert_eq!(layout(&sector(&table_bytes(&NEW))), Layout::New);
        // without the MD5 entry, too
        assert_eq!(layout(&sector(&table_bytes(&OLD)[..4 * 32])), Layout::Old);
        // one more partition: foreign
        let mut more = OLD.to_vec();
        more.push(part(0x01, 0x82, 0x3f0000, 0x10000, "spiffs"));
        assert_eq!(layout(&sector(&table_bytes(&more))), Layout::Other);
        // other sizes: foreign
        let mut other = OLD;
        other[1].size = 0x100000;
        assert_eq!(layout(&sector(&table_bytes(&other))), Layout::Other);
        assert_eq!(layout(&[0xff; 4096]), Layout::Other);
    }

    #[test]
    fn otadata_entry_like_esp_idf() {
        let e = otadata_entry(1, STATE_VALID);
        assert_eq!(&e[0..4], &[1, 0, 0, 0]);
        assert_eq!(&e[4..24], &[0xff; 20]);
        assert_eq!(&e[24..28], &[2, 0, 0, 0]);
        // ESP-IDF's CRC of seq 1
        assert_eq!(
            u32::from_le_bytes(e[28..32].try_into().unwrap()),
            0x4743_989a
        );
    }

    #[test]
    fn plans() {
        let old = sector(&table_bytes(&OLD));
        let new = sector(&table_bytes(&NEW));
        let len = 1_700_000;
        assert_eq!(plan(&new, Some(0), len, true), Step::Nothing);
        assert_eq!(plan(&[0xff; 4096], Some(0), len, true), Step::Nothing);
        assert!(matches!(plan(&old, Some(0), len, false), Step::Later(_)));
        assert!(matches!(
            plan(&old, Some(0), 0x1e0001, true),
            Step::Refuse(_)
        ));
        assert!(matches!(plan(&old, None, len, true), Step::Refuse(_)));
        assert_eq!(
            plan(&old, Some(1), len, true),
            Step::CopyToFirstSlot {
                from: 0x210000,
                to: 0x10000,
                len
            }
        );
        let Step::SwitchTable {
            erase,
            otadata_at,
            otadata,
            table,
        } = plan(&old, Some(0), len, true)
        else {
            panic!("switch expected");
        };
        // the erased range lies in the old ota_1, behind the running image
        assert_eq!(erase, (0x3d0000, 0x400000));
        assert!(erase.0 >= OLD[3].offset && erase.1 <= OLD[3].offset + OLD[3].size);
        assert_eq!(otadata_at, 0x3d0000);
        assert_eq!(otadata, otadata_entry(1, STATE_VALID));
        assert_eq!(table, hex(ESPFLASH_NEW));
        // fits one flash page
        assert!(table.len() <= 256);
    }
}
