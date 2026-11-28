//! Layout of the memory that survives resets (RTC fast RAM): a header and
//! tagged entries (tag, length, value).
//!
//! Each user (the log ring buffer, the rollback record) owns one entry and
//! finds it by its tag, never by a fixed offset. A new firmware may add,
//! drop, grow or shrink entries: [`arrange`] lays out the entries this build
//! wants and moves over the content of every entry the previous firmware had
//! with the same tag and the same length. Everything else starts zeroed;
//! each entry still validates its own content (magic, checksum), because a
//! reset can hit in the middle of a write.
//!
//! ```text
//! offset 0   magic "OERT" (u32 LE)
//!        4   number of entries (u16 LE), 0 (u16)
//!        8   CRC-32 of bytes 0..8 and of all entry headers
//!       12   entry: tag (u16 LE), length n (u16 LE), n bytes, zero padding
//!            to a multiple of 4; the next entry follows
//! ```
//!
//! The entries are packed in the order the firmware lists them, so a build
//! always uses the same offsets ([`offset`]), and they are 4-byte aligned.

use alloc::vec;
use core::ops::Range;

use crate::rollback::crc32;

const MAGIC: u32 = 0x5452_454F; // "OERT"
/// Size of the header in bytes.
pub const HEADER: usize = 12;
/// Size of an entry header in bytes.
pub const ENTRY_HEADER: usize = 4;

/// An entry a firmware wants: its tag and the length of its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// Identifies the user; never reuse a tag for different content.
    pub tag: u16,
    /// Length of the content in bytes.
    pub len: u16,
}

/// Tag of the log ring buffer.
pub const TAG_LOG: u16 = 1;
/// Tag of the rollback record.
pub const TAG_ROLLBACK: u16 = 2;

const fn padded(len: u16) -> usize {
    (len as usize).next_multiple_of(4)
}

/// Where the content of entry `index` of `entries` lies.
pub const fn offset(entries: &[Entry], index: usize) -> Range<usize> {
    let mut at = HEADER;
    let mut i = 0;
    while i < index {
        at += ENTRY_HEADER + padded(entries[i].len);
        i += 1;
    }
    let start = at + ENTRY_HEADER;
    start..start + entries[index].len as usize
}

/// Bytes the layout of `entries` takes.
pub const fn size(entries: &[Entry]) -> usize {
    match entries.len() {
        0 => HEADER,
        n => offset(entries, n - 1).start + padded(entries[n - 1].len),
    }
}

/// What [`arrange`] did with an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// The previous firmware had it (same tag and length): content kept.
    Kept,
    /// It is new (or its length changed): zeroed.
    New,
}

/// The entries in `memory` if the header is valid: (tag, content range).
fn parse(memory: &[u8]) -> Option<vec::Vec<(u16, Range<usize>)>> {
    let word = |at: usize| u16::from_le_bytes([memory[at], memory[at + 1]]);
    if memory.len() < HEADER
        || u32::from_le_bytes(memory[0..4].try_into().ok()?) != MAGIC
        || word(6) != 0
    {
        return None;
    }
    let count = word(4) as usize;
    let mut checked = vec::Vec::with_capacity(8 + count * ENTRY_HEADER);
    checked.extend_from_slice(&memory[0..8]);
    let mut entries = vec::Vec::with_capacity(count);
    let mut at = HEADER;
    for _ in 0..count {
        let head = memory.get(at..at + ENTRY_HEADER)?;
        let (tag, len) = (word(at), word(at + 2));
        let content = at + ENTRY_HEADER..at + ENTRY_HEADER + len as usize;
        if content.end > memory.len() {
            return None;
        }
        checked.extend_from_slice(head);
        entries.push((tag, content));
        at += ENTRY_HEADER + padded(len);
    }
    let crc = u32::from_le_bytes(memory[8..12].try_into().ok()?);
    (crc == crc32(&checked)).then_some(entries)
}

/// Lays out `entries` in `memory`, keeping the content of the entries the
/// previous layout had with the same tag and length (moved if needed).
/// Returns per entry whether its content was kept. Call once at boot,
/// before any user touches its entry.
///
/// # Panics
///
/// If the entries do not fit or a tag appears twice (a firmware bug).
pub fn arrange(memory: &mut [u8], entries: &[Entry]) -> vec::Vec<Found> {
    assert!(size(entries) <= memory.len(), "rtcmem: entries do not fit");
    for (i, e) in entries.iter().enumerate() {
        assert!(
            entries[..i].iter().all(|o| o.tag != e.tag),
            "rtcmem: tag {} twice",
            e.tag
        );
    }
    let old = parse(memory).unwrap_or_default();
    let mut new = vec![0u8; size(entries)];
    let mut found = vec::Vec::with_capacity(entries.len());
    let mut checked = vec::Vec::with_capacity(8 + entries.len() * ENTRY_HEADER);
    new[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    new[4..6].copy_from_slice(&(entries.len() as u16).to_le_bytes());
    checked.extend_from_slice(&new[0..8]);
    for (i, e) in entries.iter().enumerate() {
        let content = offset(entries, i);
        let head = content.start - ENTRY_HEADER;
        new[head..head + 2].copy_from_slice(&e.tag.to_le_bytes());
        new[head + 2..head + 4].copy_from_slice(&e.len.to_le_bytes());
        checked.extend_from_slice(&new[head..head + 4]);
        let previous = old
            .iter()
            .find(|(tag, range)| *tag == e.tag && range.len() == e.len as usize);
        found.push(match previous {
            Some((_, range)) => {
                new[content].copy_from_slice(&memory[range.clone()]);
                Found::Kept
            }
            None => Found::New,
        });
    }
    let crc = crc32(&checked);
    new[8..12].copy_from_slice(&crc.to_le_bytes());
    memory[..new.len()].copy_from_slice(&new);
    memory[new.len()..].fill(0);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Entry = Entry { tag: 1, len: 10 };
    const B: Entry = Entry { tag: 2, len: 20 };
    const C: Entry = Entry { tag: 3, len: 3 };

    fn fill(memory: &mut [u8], range: Range<usize>, byte: u8) {
        memory[range].fill(byte);
    }

    #[test]
    fn offsets_are_aligned_and_packed() {
        let entries = [A, B, C];
        assert_eq!(offset(&entries, 0), 16..26);
        assert_eq!(offset(&entries, 1), 32..52);
        assert_eq!(offset(&entries, 2), 56..59);
        assert_eq!(size(&entries), 60);
        assert_eq!(size(&[]), HEADER);
    }

    #[test]
    fn garbage_gives_new_entries() {
        let mut memory = [0xA5u8; 128];
        assert_eq!(arrange(&mut memory, &[A, B]), [Found::New, Found::New]);
        assert!(memory[offset(&[A, B], 0)].iter().all(|&b| b == 0));
        assert!(memory[size(&[A, B])..].iter().all(|&b| b == 0));
    }

    #[test]
    fn same_layout_keeps_everything() {
        let mut memory = [0u8; 128];
        arrange(&mut memory, &[A, B]);
        fill(&mut memory, offset(&[A, B], 0), 0x11);
        fill(&mut memory, offset(&[A, B], 1), 0x22);
        let before = memory;
        assert_eq!(arrange(&mut memory, &[A, B]), [Found::Kept, Found::Kept]);
        assert_eq!(memory, before);
    }

    #[test]
    fn entries_move_with_a_new_layout() {
        let mut memory = [0u8; 128];
        arrange(&mut memory, &[A, B]);
        fill(&mut memory, offset(&[A, B], 0), 0x11);
        fill(&mut memory, offset(&[A, B], 1), 0x22);
        // a new firmware: C first, B grows, A stays the same
        let b2 = Entry { tag: 2, len: 24 };
        let entries = [C, A, b2];
        assert_eq!(
            arrange(&mut memory, &entries),
            [Found::New, Found::Kept, Found::New]
        );
        assert!(memory[offset(&entries, 0)].iter().all(|&b| b == 0));
        assert!(memory[offset(&entries, 1)].iter().all(|&b| b == 0x11));
        assert!(memory[offset(&entries, 2)].iter().all(|&b| b == 0));
        // and back: A is kept again, B (other length) is not
        assert_eq!(arrange(&mut memory, &[A, B]), [Found::Kept, Found::New]);
        assert!(memory[offset(&[A, B], 0)].iter().all(|&b| b == 0x11));
    }

    #[test]
    fn dropped_entries_are_forgotten() {
        let mut memory = [0u8; 128];
        arrange(&mut memory, &[A, B]);
        fill(&mut memory, offset(&[A, B], 1), 0x22);
        arrange(&mut memory, &[A]);
        assert_eq!(arrange(&mut memory, &[A, B]), [Found::Kept, Found::New]);
    }

    #[test]
    fn a_damaged_header_discards_the_layout() {
        let mut memory = [0u8; 128];
        arrange(&mut memory, &[A, B]);
        fill(&mut memory, offset(&[A, B], 0), 0x11);
        memory[HEADER] ^= 1; // tag of A
        assert_eq!(arrange(&mut memory, &[A, B]), [Found::New, Found::New]);
    }

    #[test]
    fn lengths_beyond_the_memory_are_rejected() {
        let mut memory = [0u8; 64];
        arrange(&mut memory, &[A]);
        memory[HEADER + 2..HEADER + 4].copy_from_slice(&500u16.to_le_bytes());
        assert!(parse(&memory).is_none());
    }

    #[test]
    #[should_panic(expected = "do not fit")]
    fn too_big_panics() {
        let mut memory = [0u8; 32];
        arrange(&mut memory, &[A, B]);
    }

    #[test]
    #[should_panic(expected = "twice")]
    fn duplicate_tags_panic() {
        let mut memory = [0u8; 128];
        arrange(&mut memory, &[A, A]);
    }
}
