//! eBUS CRC-8 (§5.7, §7.2).
//!
//! Generator polynomial x⁸ + x⁷ + x⁴ + x³ + x + 1 (0x9B), initial value 0.
//! The CRC is calculated over the *escaped* byte sequence as sent on the bus.
//!
//! The CRC is the content of a shift register that the message bits are
//! shifted into MSB first, XORed with the polynomial whenever a 1 is shifted
//! out. Per byte this is `crc = TABLE[crc] ^ byte`, which differs from the
//! common `TABLE[crc ^ byte]` formulation.

use crate::symbols::{ESC, SYN};

const POLYNOMIAL: u8 = 0x9B;

const fn make_table() -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ POLYNOMIAL
            } else {
                crc << 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

static TABLE: [u8; 256] = make_table();

/// Feed one raw (already escaped) bus byte into the CRC.
#[inline]
pub fn update(crc: u8, raw_byte: u8) -> u8 {
    TABLE[crc as usize] ^ raw_byte
}

/// CRC over a raw (already escaped) byte sequence.
pub fn calc_raw(raw: &[u8]) -> u8 {
    raw.iter().fold(0, |crc, &b| update(crc, b))
}

/// CRC over an unescaped byte sequence, escaping on the fly as on the bus.
pub fn calc_unescaped(data: &[u8]) -> u8 {
    data.iter().fold(0, |crc, &b| match b {
        ESC => update(update(crc, ESC), 0x00),
        SYN => update(update(crc, ESC), 0x01),
        _ => update(crc, b),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bit-serial shift register, written directly from the polynomial.
    fn reference(raw: &[u8]) -> u8 {
        let mut crc = 0u8;
        for &byte in raw {
            for bit in (0..8).rev() {
                let msb = crc & 0x80 != 0;
                crc = (crc << 1) | ((byte >> bit) & 1);
                if msb {
                    crc ^= POLYNOMIAL;
                }
            }
        }
        crc
    }

    #[test]
    fn table_entries() {
        assert_eq!(TABLE[0x00], 0x00);
        assert_eq!(TABLE[0x01], POLYNOMIAL);
        assert_eq!(TABLE[0x02], (POLYNOMIAL << 1) ^ POLYNOMIAL);
    }

    #[test]
    fn matches_bit_serial_reference() {
        let samples: [&[u8]; 5] = [
            &[],
            &[0x00],
            &[0x31, 0x08, 0xb5, 0x09, 0x03, 0x0d, 0x01, 0x00],
            &[0xff; 20],
            &[0x10, 0xfe, 0x07, 0x00, 0x02, 0xa9, 0x00, 0xa9, 0x01],
        ];
        for raw in samples {
            assert_eq!(calc_raw(raw), reference(raw), "{raw:02x?}");
        }
        // every single byte after every CRC state
        for crc in 0..=255u8 {
            for byte in 0..=255u8 {
                let expected = {
                    // shift `crc` out as if it were the register content
                    let mut r = crc;
                    for bit in (0..8).rev() {
                        let msb = r & 0x80 != 0;
                        r = (r << 1) | ((byte >> bit) & 1);
                        if msb {
                            r ^= POLYNOMIAL;
                        }
                    }
                    r
                };
                assert_eq!(update(crc, byte), expected);
            }
        }
    }

    #[test]
    fn unescaped_equals_escaped() {
        let unescaped = [0x10, 0xfe, 0x07, 0x00, 0x02, 0xa9, 0xaa];
        let escaped = [0x10, 0xfe, 0x07, 0x00, 0x02, 0xa9, 0x00, 0xa9, 0x01];
        assert_eq!(calc_unescaped(&unescaped), calc_raw(&escaped));
    }
}
