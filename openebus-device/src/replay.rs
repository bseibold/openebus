//! Test hook, never in normal builds of the firmware (feature
//! `test-replay`): a fixed list of telegrams to publish as if they came from
//! the bus, one every [`INTERVAL_MS`], so decoding, values and their web page
//! can be tested on a board without eBUS, and on the host simulator. The
//! outside temperature changes with every round.

use alloc::vec::Vec;

use openebus_api::{Byte, Hex, TelegramMsg};

/// Time between two telegrams.
pub const INTERVAL_MS: u64 = 2000;

/// `src dst pb sb data [/ response]` (data without the length byte).
pub const TELEGRAMS: &[&str] = &[
    // Wolf CHA (08): 50 22 register reads, value in the response
    "30 08 50 22 cc0c00 / 5300", // outside_temp 8.3 °C
    "30 08 50 22 cc0d00 / 2c01", // flow_temp 30.0 °C
    "30 08 50 22 cc0e00 / f401", // water_temp 50.0 °C
    "30 08 50 22 cc1600 / 0e01", // return_temp 27.0 °C
    "30 08 50 22 cc6f01 / 3200", // power_percent 50 %
    "30 08 50 22 cc1a27 / 9600", // water_pressure 1.5 bar
    "30 08 50 22 cc6730 / 0000", // operating_mode 0 (label)
    "30 08 50 22 cc9a01 / a000", // sw_version 1.60 (register 410, HCM-4 firmware)
    // standard: identification of the CHA; also a sw_version, so the device
    // has two values of that name (the values page must show both)
    "30 08 07 04 / 19012900400401600000",
    // standard: date/time broadcast of the controller
    "10 fe 07 00 0008301512281106 26",
];

/// The outside temperature (tenths of a degree) in round `round`.
pub fn outside_temp_tenths(round: u32) -> i16 {
    83 + (round % 10) as i16
}

fn hex(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
    digits
        .chunks(2)
        .filter_map(|p| u8::from_str_radix(core::str::from_utf8(p).ok()?, 16).ok())
        .collect()
}

/// The telegram of `line` in round `round`, stamped `ts` (milliseconds).
pub fn telegram(line: &str, round: u32, ts: u64) -> TelegramMsg {
    let (command, response) = match line.split_once('/') {
        Some((c, r)) => (c, Some(r)),
        None => (line, None),
    };
    let mut fields = command.split_whitespace();
    let mut byte = || {
        hex(fields.next().unwrap_or("00"))
            .first()
            .copied()
            .unwrap_or(0)
    };
    let (src, dst, pb, sb) = (byte(), byte(), byte(), byte());
    let data = hex(&command
        .split_whitespace()
        .skip(4)
        .collect::<Vec<_>>()
        .concat());
    let mut response = response.map(hex);
    // the outside temperature moves, so updates show
    if data == [0xcc, 0x0c, 0x00]
        && let Some(r) = response.as_mut()
    {
        r[..2].copy_from_slice(&outside_temp_tenths(round).to_le_bytes());
    }
    TelegramMsg {
        ts,
        src: Byte(src),
        dst: Byte(dst),
        pb: Byte(pb),
        sb: Byte(sb),
        data: Hex(data),
        response: response.map(Hex),
        unanswered: false,
        rejected: false,
    }
}

/// The telegrams in order, round after round, for ever.
#[derive(Debug, Clone, Default)]
pub struct Replay {
    round: u32,
    index: usize,
}

impl Replay {
    pub const fn new() -> Self {
        Self { round: 0, index: 0 }
    }

    /// The round of the next telegram.
    pub const fn round(&self) -> u32 {
        self.round
    }

    /// The next telegram, stamped `ts` (milliseconds); call every
    /// [`INTERVAL_MS`].
    pub fn next_telegram(&mut self, ts: u64) -> TelegramMsg {
        let t = telegram(TELEGRAMS[self.index], self.round, ts);
        self.index += 1;
        if self.index == TELEGRAMS.len() {
            self.index = 0;
            self.round = self.round.wrapping_add(1);
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    #[test]
    fn rounds_cycle_and_the_outside_temperature_moves() {
        let mut r = Replay::new();
        let mut outside = Vec::new();
        for i in 0..2 * TELEGRAMS.len() {
            let t = r.next_telegram(i as u64);
            assert_eq!(t.ts, i as u64);
            if t.data.0 == [0xcc, 0x0c, 0x00] {
                outside.push(i16::from_le_bytes(
                    t.response.unwrap().0[..2].try_into().unwrap(),
                ));
            }
        }
        assert_eq!(outside, [83, 84]);
    }

    #[test]
    fn the_lines_parse() {
        let t = telegram("30 08 50 22 cc0d00 / 2c01", 0, 7);
        assert_eq!(
            (
                t.src.0,
                t.dst.0,
                t.pb.0,
                t.sb.0,
                t.data.0,
                t.response.unwrap().0
            ),
            (
                0x30,
                0x08,
                0x50,
                0x22,
                vec![0xcc, 0x0d, 0x00],
                vec![0x2c, 0x01]
            )
        );
        let t = telegram("10 fe 07 00 0008301512281106 26", 0, 0);
        assert_eq!(t.data.0.len(), 9);
        assert!(t.response.is_none());
    }
}
