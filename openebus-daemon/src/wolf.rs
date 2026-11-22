//! Wolf register access: reads `50 22 <crc> <register>` (value in the
//! response) and writes `50 23 <crc> <register> <value>` (to the master
//! address of the device), all little endian.

/// Checksum byte of Wolf register telegrams: CRC-8, polynomial 0x5c, start
/// 0, over `data`; the last byte is XORed in without the shift steps.
pub fn crc(data: &[u8]) -> u8 {
    let Some((last, rest)) = data.split_last() else {
        return 0;
    };
    let mut c = 0u8;
    for b in rest {
        c ^= b;
        for _ in 0..8 {
            c = if c & 0x80 != 0 {
                (c << 1) ^ 0x5c
            } else {
                c << 1
            };
        }
    }
    c ^ last
}

/// Data of a register read.
pub fn read_data(register: u16) -> Vec<u8> {
    let [lo, hi] = register.to_le_bytes();
    vec![crc(&[lo, hi]), lo, hi]
}

/// Data of a register write.
pub fn write_data(register: u16, value: u16) -> Vec<u8> {
    let [lo, hi] = register.to_le_bytes();
    let [vlo, vhi] = value.to_le_bytes();
    vec![crc(&[lo, hi, vlo, vhi]), lo, hi, vlo, vhi]
}

/// Master address belonging to a slave address.
pub fn master_of(slave: u8) -> u8 {
    slave.wrapping_sub(5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_seen_on_the_bus() {
        // 50 23 telegrams recorded on a Wolf bus
        for hex in [
            "28000a1400",
            "4423000000",
            "b8d2010000",
            "107e010200",
            "fc4e2a4000",
            "a44e2a4800",
            "e4d2010100",
            "c884011700",
            "4ff4020003",
            "a862000100",
        ] {
            let b: Vec<u8> = (0..5)
                .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
                .collect();
            assert_eq!(crc(&b[1..]), b[0], "{hex}");
        }
        // register reads (14: the constant the BM-2 uses)
        assert_eq!(read_data(14), [0xcc, 0x0e, 0x00]);
        assert_eq!(read_data(13), [0x28, 0x0d, 0x00]);
        assert_eq!(read_data(10010), [0x77, 0x1a, 0x27]);
        assert_eq!(write_data(10830, 72), [0xa4, 0x4e, 0x2a, 0x48, 0x00]);
        assert_eq!(master_of(0x35), 0x30);
    }
}
