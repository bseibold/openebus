//! The store of downloaded device definitions in the `defs` partition:
//! the decisions here (records, boot, placement), the state and the
//! operations in [`Store`] (on the [`crate::hal::DefsFlash`] of the device;
//! the firmware's glue is `firmware/src/defs.rs`).
//!
//! The partition holds records, each starting on a 4 KB sector: a 128-byte
//! [`Header`] and behind it the definition image of one device type
//! (`ebus_decode::image`), read in place where the partition is mapped.
//! Records never move; a new version of a type is written elsewhere, then
//! the old one is marked obsolete and erased later.
//!
//! The two state words of a header are written once each, from `FFFFFFFF`
//! to `0` (no erase needed, safe against power loss):
//!
//! - `complete`: the image is fully written. An incomplete record is
//!   garbage (power lost while writing) and is erased.
//! - `obsolete`: replaced or removed. Erased at the next boot (the running
//!   firmware may still hold references into it until the library is
//!   rebuilt).
//!
//! A record only counts if its [`Header::format`] is the one this firmware
//! reads ([`FORMAT`]; records of other formats are erased). Of two complete
//! records of one type (power lost between writing the new one and marking
//! the old one), the one with the higher `seq` wins.
//!
//! Each record has a slot (0..[`MAX_SLOTS`]), the order of the types in the
//! combined library. A new version of a type keeps the slot.

use alloc::string::String;
use alloc::vec::Vec;
use ebus_decode::sort;

#[cfg(test)]
pub(crate) mod fixtures;
mod store;

pub use store::{CATALOG_MAX_AGE_SECS, Installed, Source, Store};

pub const SECTOR: u32 = 4096;
pub const HEADER_LEN: u32 = 128;
pub const MAGIC: [u8; 4] = *b"OEDT";
pub const VERSION: u8 = 1;
pub const MAX_SLOTS: u8 = 32;
pub const MAX_NAME: usize = 32;
/// [`Header::format`] of records this firmware reads: definition images of
/// `ebus_decode::image::VERSION` ("OEDI" and the version).
pub const FORMAT: u32 = u32::from_le_bytes([b'O', b'E', b'I', ebus_decode::image::VERSION]);

const O_SLOT: usize = 5;
const O_SECTORS: usize = 6;
/// Offset of the `complete` word.
pub const O_COMPLETE: u32 = 8;
/// Offset of the `obsolete` word.
pub const O_OBSOLETE: u32 = 12;
const O_FORMAT: usize = 16;
const O_LEN: usize = 20;
const O_SEQ: usize = 28;
const O_DIGEST: usize = 32;
const O_NAME: usize = 64;
const O_CRC: usize = 124;

/// A record header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub slot: u8,
    /// Sectors of the record (header and image).
    pub sectors: u16,
    /// The image format ([`FORMAT`]).
    pub format: u32,
    /// Bytes of the image (behind the header).
    pub len: u32,
    pub seq: u32,
    /// SHA-256 of the image (its version).
    pub digest: [u8; 32],
    /// The type (`wolf/cha`).
    pub name: String,
}

impl Header {
    /// The header bytes with both state words erased (`FFFFFFFF`).
    pub fn encode(&self) -> [u8; HEADER_LEN as usize] {
        let mut b = [0xffu8; HEADER_LEN as usize];
        b[0..4].copy_from_slice(&MAGIC);
        b[4] = VERSION;
        b[O_SLOT] = self.slot;
        b[O_SECTORS..O_SECTORS + 2].copy_from_slice(&self.sectors.to_le_bytes());
        b[O_FORMAT..O_FORMAT + 4].copy_from_slice(&self.format.to_le_bytes());
        b[O_LEN..O_LEN + 4].copy_from_slice(&self.len.to_le_bytes());
        b[O_SEQ..O_SEQ + 4].copy_from_slice(&self.seq.to_le_bytes());
        b[O_DIGEST..O_DIGEST + 32].copy_from_slice(&self.digest);
        let name = &mut b[O_NAME..O_NAME + MAX_NAME];
        name.fill(0);
        name[..self.name.len().min(MAX_NAME)]
            .copy_from_slice(&self.name.as_bytes()[..self.name.len().min(MAX_NAME)]);
        let crc = crc(&b);
        b[O_CRC..O_CRC + 4].copy_from_slice(&crc.to_le_bytes());
        b
    }

    /// The header of `b`, if magic, version and CRC fit; with the states.
    pub fn decode(b: &[u8]) -> Option<(Self, State)> {
        let b: &[u8; HEADER_LEN as usize] = b.get(..HEADER_LEN as usize)?.try_into().ok()?;
        if b[0..4] != MAGIC || b[4] != VERSION {
            return None;
        }
        let word = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        if word(O_CRC) != crc(b) {
            return None;
        }
        let name = &b[O_NAME..O_NAME + MAX_NAME];
        let end = name.iter().position(|&c| c == 0).unwrap_or(MAX_NAME);
        let name = core::str::from_utf8(&name[..end]).ok()?.into();
        let header = Self {
            slot: b[O_SLOT],
            sectors: u16::from_le_bytes([b[O_SECTORS], b[O_SECTORS + 1]]),
            format: word(O_FORMAT),
            len: word(O_LEN),
            seq: word(O_SEQ),
            digest: b[O_DIGEST..O_DIGEST + 32].try_into().unwrap(),
            name,
        };
        let state = match (word(O_COMPLETE as usize), word(O_OBSOLETE as usize)) {
            (0xffff_ffff, _) => State::Incomplete,
            (_, 0xffff_ffff) => State::Complete,
            _ => State::Obsolete,
        };
        Some((header, state))
    }
}

/// CRC over the header without the state words and the CRC itself.
fn crc(b: &[u8; HEADER_LEN as usize]) -> u32 {
    let mut c = !0u32;
    for (i, &byte) in b[..O_CRC].iter().enumerate() {
        if (O_COMPLETE as usize..O_OBSOLETE as usize + 4).contains(&i) {
            continue;
        }
        c ^= u32::from(byte);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg());
        }
    }
    !c
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Incomplete,
    Complete,
    Obsolete,
}

/// A record found in the partition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Offset in the partition (sector aligned).
    pub offset: u32,
    pub header: Header,
    pub state: State,
}

impl Record {
    pub fn end(&self) -> u32 {
        self.offset + u32::from(self.header.sectors) * SECTOR
    }
}

/// Reads the records of a partition of `size` bytes; `header_at(offset)`
/// gives (a copy of) the first [`HEADER_LEN`] bytes of a sector. A sector
/// that is not a header (or the start of an implausible one) is skipped.
pub fn scan(
    size: u32,
    mut header_at: impl FnMut(u32) -> Option<[u8; HEADER_LEN as usize]>,
) -> Vec<Record> {
    let mut out = Vec::new();
    let mut offset = 0;
    while offset < size {
        let found = header_at(offset)
            .and_then(|b| Header::decode(&b))
            .filter(|(h, _)| {
                h.sectors > 0
                    && offset + u32::from(h.sectors) * SECTOR <= size
                    && HEADER_LEN + h.len <= u32::from(h.sectors) * SECTOR
            });
        match found {
            Some((header, state)) => {
                let next = offset + u32::from(header.sectors) * SECTOR;
                out.push(Record {
                    offset,
                    header,
                    state,
                });
                offset = next;
            }
            None => offset += SECTOR,
        }
    }
    out
}

/// What a boot does with the records.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Boot {
    /// The records to use, by slot.
    pub used: Vec<Record>,
    /// Ranges (offset, end) to erase: incomplete, obsolete, of another
    /// format, superseded or conflicting records.
    pub erase: Vec<(u32, u32)>,
}

/// Picks the records to use for image format `key` ([`FORMAT`]).
pub fn boot(records: &[Record], key: u32) -> Boot {
    let mut out = Boot::default();
    let mut candidates: Vec<&Record> = Vec::new();
    for r in records {
        let ok = r.state == State::Complete
            && r.header.format == key
            && r.header.slot < MAX_SLOTS
            && !r.header.name.is_empty();
        if ok {
            candidates.push(r);
        } else {
            out.erase.push((r.offset, r.end()));
        }
    }
    // newest first: of one type or one slot, the newest wins
    sort::sort_by_key(&mut candidates, |r| core::cmp::Reverse(r.header.seq));
    for r in candidates {
        let taken = out
            .used
            .iter()
            .any(|u| u.header.name == r.header.name || u.header.slot == r.header.slot);
        if taken {
            out.erase.push((r.offset, r.end()));
        } else {
            out.used.push(r.clone());
        }
    }
    sort::sort_by_key(&mut out.used, |r| r.header.slot);
    sort::sort(&mut out.erase);
    out
}

/// Where a new record of `sectors` sectors fits: the lowest free run in a
/// partition of `size` bytes, around the records still on flash (used or
/// waiting to be erased).
pub fn place(records: &[Record], size: u32, sectors: u16) -> Option<u32> {
    let need = u32::from(sectors) * SECTOR;
    let mut taken: Vec<(u32, u32)> = records.iter().map(|r| (r.offset, r.end())).collect();
    sort::sort(&mut taken);
    let mut at = 0;
    for (start, end) in taken {
        if start >= at + need {
            break;
        }
        at = at.max(end);
    }
    (at + need <= size).then_some(at)
}

/// The slot for a new record of type `name`: the slot of its present
/// record, else the lowest free one.
pub fn slot_for(used: &[Record], name: &str) -> Option<u8> {
    if let Some(r) = used.iter().find(|r| r.header.name == name) {
        return Some(r.header.slot);
    }
    (0..MAX_SLOTS).find(|s| used.iter().all(|r| r.header.slot != *s))
}

/// The next sequence number.
pub fn next_seq(records: &[Record]) -> u32 {
    records
        .iter()
        .map(|r| r.header.seq)
        .max()
        .map_or(1, |s| s.wrapping_add(1).max(1))
}

/// What installing a definition file did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed {
        name: String,
        bytes: u32,
    },
    /// This version is installed already.
    Unchanged {
        name: String,
    },
}

/// Whether `name` is a plausible type name (`maker/type`: a-z, 0-9, `-`,
/// `_`, one `/`): safe in a server path.
pub fn valid_type_name(name: &str) -> bool {
    let Some((maker, kind)) = name.split_once('/') else {
        return false;
    };
    let part = |p: &str| {
        !p.is_empty()
            && p.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    };
    name.len() <= MAX_NAME && part(maker) && part(kind)
}

/// Path of a definition file on the update server below its base path.
pub fn server_path(base: &str, name: &str) -> String {
    alloc::format!("{base}/definitions/v1/{name}.oedf")
}

/// Path of the index of the definitions on the update server.
pub fn index_path(base: &str) -> String {
    alloc::format!("{base}/definitions/v1/index.json")
}

/// The longest index accepted from the server.
pub const MAX_INDEX_LEN: usize = 32 * 1024;
/// Most types taken from an index.
pub const MAX_CATALOG: usize = 256;
/// Longest title or description kept (longer ones are cut).
const MAX_TEXT: usize = 200;

/// A device type the update server offers (from its `index.json`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct CatalogEntry {
    pub name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
}

#[derive(serde::Deserialize)]
struct Index {
    version: u32,
    types: Vec<CatalogEntry>,
}

/// The types of an `index.json` (format 1), sorted by name: entries with an
/// invalid name are left out, texts are cut to a bounded length. The index
/// is not signed: it only lists what can be downloaded, each file is checked
/// when it is installed.
pub fn parse_index(json: &[u8]) -> Result<Vec<CatalogEntry>, String> {
    if json.len() > MAX_INDEX_LEN {
        return Err("index too large".into());
    }
    let index: Index = serde_json::from_slice(json).map_err(|e| alloc::format!("{e}"))?;
    if index.version != 1 {
        return Err(alloc::format!(
            "index version {} not supported",
            index.version
        ));
    }
    let cut = |s: &mut String| {
        if s.len() > MAX_TEXT {
            let mut end = MAX_TEXT;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            s.truncate(end);
        }
    };
    let mut types: Vec<CatalogEntry> = index
        .types
        .into_iter()
        .filter(|t| valid_type_name(&t.name))
        .take(MAX_CATALOG)
        .map(|mut t| {
            cut(&mut t.title);
            cut(&mut t.description);
            t
        })
        .collect();
    sort::sort_by_key(&mut types, |t| t.name.clone());
    types.dedup_by(|a, b| a.name == b.name);
    Ok(types)
}

/// Sectors for an image of `len` bytes.
pub fn sectors_for(len: u32) -> u16 {
    (HEADER_LEN + len).div_ceil(SECTOR) as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn header(slot: u8, sectors: u16, seq: u32, name: &str) -> Header {
        Header {
            slot,
            sectors,
            format: 7,
            len: u32::from(sectors) * SECTOR - HEADER_LEN,
            seq,
            digest: [seq as u8; 32],
            name: name.into(),
        }
    }

    /// A partition image with records written as the firmware does.
    fn image(size: u32, records: &[(u32, Header, State)]) -> Vec<u8> {
        let mut img = vec![0xffu8; size as usize];
        for (offset, h, state) in records {
            let at = *offset as usize;
            img[at..at + HEADER_LEN as usize].copy_from_slice(&h.encode());
            if *state != State::Incomplete {
                img[at + 8..at + 12].fill(0);
            }
            if *state == State::Obsolete {
                img[at + 12..at + 16].fill(0);
            }
        }
        img
    }

    fn scan_image(img: &[u8]) -> Vec<Record> {
        scan(img.len() as u32, |o| {
            img.get(o as usize..o as usize + HEADER_LEN as usize)
                .map(|b| b.try_into().unwrap())
        })
    }

    #[test]
    fn header_round_trip() {
        let h = header(3, 2, 9, "wolf/cha");
        let b = h.encode();
        assert_eq!(Header::decode(&b), Some((h.clone(), State::Incomplete)));
        let mut bad = b;
        bad[70] ^= 1;
        assert_eq!(Header::decode(&bad), None);
        // the state words are outside the CRC
        let mut done = b;
        done[8..12].fill(0);
        assert_eq!(Header::decode(&done), Some((h.clone(), State::Complete)));
        done[12..16].fill(0);
        assert_eq!(Header::decode(&done), Some((h, State::Obsolete)));
        assert_eq!(Header::decode(&[0xff; 128]), None);
    }

    #[test]
    fn boot_picks_and_erases() {
        let size = 46 * SECTOR;
        let img = image(
            size,
            &[
                (0, header(0, 3, 1, "wolf/cha"), State::Obsolete),
                (3 * SECTOR, header(1, 1, 2, "wolf/mm"), State::Complete),
                (4 * SECTOR, header(0, 3, 3, "wolf/cha"), State::Complete),
                (7 * SECTOR, header(2, 2, 4, "wolf/bm-2"), State::Incomplete),
                // power lost before the old one was marked: two complete
                (9 * SECTOR, header(1, 1, 5, "wolf/mm"), State::Complete),
                (
                    10 * SECTOR,
                    Header {
                        format: 8,
                        ..header(3, 1, 6, "wolf/sm1")
                    },
                    State::Complete,
                ),
            ],
        );
        let records = scan_image(&img);
        assert_eq!(records.len(), 6);
        let b = boot(&records, 7);
        let used: Vec<_> = b
            .used
            .iter()
            .map(|r| (r.header.name.as_str(), r.offset))
            .collect();
        assert_eq!(used, [("wolf/cha", 4 * SECTOR), ("wolf/mm", 9 * SECTOR)]);
        assert_eq!(
            b.erase,
            [
                (0, 3 * SECTOR),
                (3 * SECTOR, 4 * SECTOR),
                (7 * SECTOR, 9 * SECTOR),
                (10 * SECTOR, 11 * SECTOR)
            ]
        );
    }

    #[test]
    fn placing() {
        let size = 10 * SECTOR;
        let r = |offset: u32, sectors: u16| Record {
            offset: offset * SECTOR,
            header: header(0, sectors, 1, "x"),
            state: State::Complete,
        };
        assert_eq!(place(&[], size, 3), Some(0));
        assert_eq!(place(&[r(0, 2), r(5, 1)], size, 3), Some(2 * SECTOR));
        assert_eq!(place(&[r(0, 2), r(4, 1)], size, 3), Some(5 * SECTOR));
        assert_eq!(place(&[r(0, 2), r(4, 1)], size, 6), None);
        assert_eq!(place(&[r(3, 7)], size, 3), Some(0));
        assert_eq!(place(&[r(3, 7)], size, 4), None);
    }

    #[test]
    fn slots_and_ids() {
        let r = |slot: u8, name: &str| Record {
            offset: 0,
            header: header(slot, 1, 1, name),
            state: State::Complete,
        };
        let used = [r(0, "a"), r(2, "b")];
        assert_eq!(slot_for(&used, "b"), Some(2));
        assert_eq!(slot_for(&used, "c"), Some(1));
        assert_eq!(next_seq(&used), 2);
        assert_eq!(next_seq(&[]), 1);
        assert_eq!(sectors_for(4096 - 128), 1);
        assert_eq!(sectors_for(4096 - 127), 2);
        assert!(valid_type_name("wolf/bm-2"));
        assert!(valid_type_name("vaillant/vr_92"));
        for bad in [
            "wolf",
            "wolf/",
            "/cha",
            "wolf/cha/x",
            "Wolf/cha",
            "wolf/../x",
            "wolf/c ha",
        ] {
            assert!(!valid_type_name(bad), "{bad}");
        }
        assert_eq!(
            server_path("/oe", "wolf/cha"),
            "/oe/definitions/v1/wolf/cha.oedf"
        );
        let full: Vec<_> = (0..MAX_SLOTS).map(|s| r(s, "n")).collect();
        assert_eq!(slot_for(&full, "new"), None);
    }

    #[test]
    fn index() {
        let json = br#"{"version": 1, "types": [
            {"name": "wolf/sm1", "title": "Wolf SM1", "description": "Solar module", "file": "wolf/sm1.oedf", "size": 1},
            {"name": "../evil", "title": "x"},
            {"name": "wolf/cha", "title": "Wolf CHA"},
            {"name": "wolf/cha", "title": "again"}
        ]}"#;
        let types = parse_index(json).unwrap();
        assert_eq!(
            types.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["wolf/cha", "wolf/sm1"]
        );
        assert_eq!(types[0].title, "Wolf CHA");
        assert_eq!(types[0].description, "");
        assert_eq!(types[1].description, "Solar module");
        assert!(parse_index(br#"{"version": 2, "types": []}"#).is_err());
        assert!(parse_index(b"not json").is_err());
        let long = alloc::format!(
            r#"{{"version": 1, "types": [{{"name": "a/b", "title": "{}"}}]}}"#,
            "ä".repeat(150)
        );
        let types = parse_index(long.as_bytes()).unwrap();
        assert_eq!(types[0].title.len(), 200);
        assert_eq!(index_path("/oe"), "/oe/definitions/v1/index.json");
    }
}
