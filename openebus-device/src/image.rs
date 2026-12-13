//! Reading the partition table and the size of an app image in flash
//! (ESP-IDF formats: 32-byte partition entries, app image header with
//! segments, checksum and optional SHA-256).

use alloc::vec::Vec;

/// Offset of the partition table in flash.
pub const PARTITION_TABLE: u32 = 0x8000;
const ENTRY: usize = 32;
const MAX_ENTRIES: usize = 95;

/// An app partition: `(offset, size)`.
pub type Slot = (u32, u32);

/// The OTA app slots (`ota_0`, `ota_1`, ..) in a raw partition table, in
/// subtype order.
pub fn app_slots(table: &[u8]) -> Vec<Slot> {
    let mut slots: Vec<(u8, Slot)> = table
        .as_chunks::<ENTRY>()
        .0
        .iter()
        .take(MAX_ENTRIES)
        .take_while(|e| e[0] == 0xaa && e[1] == 0x50)
        .filter(|e| e[2] == 0x00 && (0x10..0x20).contains(&e[3]))
        .map(|e| {
            let word = |i: usize| u32::from_le_bytes([e[i], e[i + 1], e[i + 2], e[i + 3]]);
            (e[3], (word(4), word(8)))
        })
        .collect();
    ebus_decode::sort::sort_by_key(&mut slots, |(subtype, _)| *subtype);
    slots.into_iter().map(|(_, slot)| slot).collect()
}

/// Offset of the `otadata` partition (data, subtype 0) in a raw partition table.
pub fn otadata_offset(table: &[u8]) -> Option<u32> {
    table
        .as_chunks::<ENTRY>()
        .0
        .iter()
        .take(MAX_ENTRIES)
        .take_while(|e| e[0] == 0xaa && e[1] == 0x50)
        .find(|e| e[2] == 0x01 && e[3] == 0x00)
        .map(|e| u32::from_le_bytes([e[4], e[5], e[6], e[7]]))
}

/// `(offset, size)` of the partition called `name` in a raw partition table.
pub fn partition_by_name(table: &[u8], name: &str) -> Option<(u32, u32)> {
    table
        .as_chunks::<ENTRY>()
        .0
        .iter()
        .take(MAX_ENTRIES)
        .take_while(|e| e[0] == 0xaa && e[1] == 0x50)
        .find(|e| {
            let label = &e[12..28];
            let end = label.iter().position(|&b| b == 0).unwrap_or(label.len());
            &label[..end] == name.as_bytes()
        })
        .map(|e| {
            let word = |i: usize| u32::from_le_bytes([e[i], e[i + 1], e[i + 2], e[i + 3]]);
            (word(4), word(8))
        })
}

/// Size in bytes of the app image starting at `offset`, read through
/// `read(offset, buf)`; `None` if there is no valid image header.
pub fn image_size<E>(
    offset: u32,
    mut read: impl FnMut(u32, &mut [u8]) -> Result<(), E>,
) -> Option<u32> {
    // header: magic E9, segment count, ..., byte 23: hash appended
    let mut header = [0u8; 24];
    read(offset, &mut header).ok()?;
    if header[0] != 0xe9 || header[1] == 0 || header[1] > 16 {
        return None;
    }
    let mut pos = 24u32;
    for _ in 0..header[1] {
        let mut segment = [0u8; 8];
        read(offset + pos, &mut segment).ok()?;
        let len = u32::from_le_bytes([segment[4], segment[5], segment[6], segment[7]]);
        if len > 0x40_0000 {
            return None;
        }
        pos += 8 + len;
    }
    // checksum byte, padded so the image ends on a 16-byte boundary
    pos = (pos + 1).next_multiple_of(16);
    if header[23] == 1 {
        pos += 32;
    }
    Some(pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn entry(t: u8, sub: u8, offset: u32, size: u32, name: &str) -> [u8; 32] {
        let mut e = [0u8; 32];
        e[0] = 0xaa;
        e[1] = 0x50;
        e[2] = t;
        e[3] = sub;
        e[4..8].copy_from_slice(&offset.to_le_bytes());
        e[8..12].copy_from_slice(&size.to_le_bytes());
        e[12..12 + name.len()].copy_from_slice(name.as_bytes());
        e
    }

    #[test]
    fn slots_from_the_table() {
        // the firmware's partitions.csv
        let mut table = Vec::new();
        for e in [
            entry(0x01, 0x02, 0x9000, 0x6000, "nvs"),
            entry(0x00, 0x10, 0x10000, 0x1f0000, "ota_0"),
            entry(0x01, 0x00, 0x200000, 0x2000, "otadata"),
            entry(0x00, 0x11, 0x210000, 0x1f0000, "ota_1"),
        ] {
            table.extend_from_slice(&e);
        }
        table.extend_from_slice(&[0xff; 32]);
        assert_eq!(
            app_slots(&table),
            [(0x10000, 0x1f0000), (0x210000, 0x1f0000)]
        );
        assert!(app_slots(&[0xff; 64]).is_empty());
        assert_eq!(otadata_offset(&table), Some(0x200000));
        assert_eq!(otadata_offset(&[0xff; 64]), None);
        assert_eq!(partition_by_name(&table, "defs"), None);
    }

    #[test]
    fn slots_from_the_new_table() {
        // the firmware's partitions.csv: otadata behind the slots, `defs`
        let mut table = Vec::new();
        for e in [
            entry(0x01, 0x02, 0x9000, 0x6000, "nvs"),
            entry(0x00, 0x10, 0x10000, 0x1e0000, "ota_0"),
            entry(0x00, 0x11, 0x1f0000, 0x1e0000, "ota_1"),
            entry(0x01, 0x00, 0x3d0000, 0x2000, "otadata"),
            entry(0x01, 0x06, 0x3d2000, 0x2e000, "defs"),
        ] {
            table.extend_from_slice(&e);
        }
        table.extend_from_slice(&[0xff; 32]);
        assert_eq!(
            app_slots(&table),
            [(0x10000, 0x1e0000), (0x1f0000, 0x1e0000)]
        );
        assert_eq!(otadata_offset(&table), Some(0x3d0000));
        assert_eq!(partition_by_name(&table, "defs"), Some((0x3d2000, 0x2e000)));
        assert_eq!(partition_by_name(&table, "def"), None);
        assert_eq!(partition_by_name(&table, "nvs"), Some((0x9000, 0x6000)));
    }

    #[test]
    fn size_of_an_image() {
        // header with 2 segments (10 and 20 bytes) and an appended hash
        let mut image = vec![0u8; 24];
        image[0] = 0xe9;
        image[1] = 2;
        image[23] = 1;
        for len in [10u32, 20] {
            image.extend_from_slice(&0x4200_0000u32.to_le_bytes());
            image.extend_from_slice(&len.to_le_bytes());
            image.extend(core::iter::repeat_n(0x55, len as usize));
        }
        let read = |offset: u32, buf: &mut [u8]| -> Result<(), ()> {
            let start = offset as usize - 0x1000;
            let src = image.get(start..start + buf.len()).ok_or(())?;
            buf.copy_from_slice(src);
            Ok(())
        };
        // 24 + 8 + 10 + 8 + 20 = 70, + checksum = 71 -> 80, + 32 = 112
        assert_eq!(image_size(0x1000, read), Some(112));
        // no image
        let empty = |_: u32, buf: &mut [u8]| -> Result<(), ()> {
            buf.fill(0xff);
            Ok(())
        };
        assert_eq!(image_size(0, empty), None);
    }
}
