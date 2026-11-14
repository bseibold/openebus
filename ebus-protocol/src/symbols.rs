//! Special symbols and address helpers (§4, §5).

/// Synchronisation symbol: marks the end of a telegram / free bus (§5.1).
pub const SYN: u8 = 0xAA;
/// Escape symbol for transferring `ESC` and `SYN` inside a telegram (§5.1).
pub const ESC: u8 = 0xA9;
/// Positive acknowledge (§5.8).
pub const ACK: u8 = 0x00;
/// Negative acknowledge (§5.8).
pub const NAK: u8 = 0xFF;
/// Broadcast destination address.
pub const BROADCAST: u8 = 0xFE;
/// Maximum number of data bytes in one telegram part (§5.6).
pub const MAX_DATA_LEN: usize = 16;

/// Whether a nibble is one of the 5 valid master nibbles (§6.2.2.1).
const fn is_master_nibble(nibble: u8) -> bool {
    matches!(nibble, 0x0 | 0x1 | 0x3 | 0x7 | 0xF)
}

/// Whether `addr` is one of the 25 master addresses (§6.2.2.1).
pub const fn is_master(addr: u8) -> bool {
    is_master_nibble(addr & 0x0F) && is_master_nibble(addr >> 4)
}

/// Whether `addr` is usable as a destination address (anything but `SYN`/`ESC`).
pub const fn is_valid_address(addr: u8) -> bool {
    addr != SYN && addr != ESC
}

/// The slave address belonging to a master address (master + 5, §4.1.1).
pub const fn slave_of_master(master: u8) -> Option<u8> {
    if is_master(master) {
        Some(master.wrapping_add(5))
    } else {
        None
    }
}

/// The priority class of a master address (lower nibble, §6.2.2.1).
pub const fn priority_class(master: u8) -> u8 {
    master & 0x0F
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_25_masters() {
        let count = (0..=255u8).filter(|&a| is_master(a)).count();
        assert_eq!(count, 25);
    }

    #[test]
    fn master_examples() {
        for addr in [0x00, 0x10, 0x31, 0x03, 0x77, 0xFF, 0xF7] {
            assert!(is_master(addr), "{addr:#04x}");
        }
        for addr in [0x08, 0x15, 0x23, 0xFE, SYN, ESC] {
            assert!(!is_master(addr), "{addr:#04x}");
        }
    }

    #[test]
    fn slave_addresses() {
        assert_eq!(slave_of_master(0x01), Some(0x06));
        assert_eq!(slave_of_master(0x31), Some(0x36));
        // Special case from §4.1.1: master FF has slave address 04.
        assert_eq!(slave_of_master(0xFF), Some(0x04));
        assert_eq!(slave_of_master(0x08), None);
    }
}
