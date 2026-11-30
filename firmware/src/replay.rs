//! Test hook (feature `test-replay`), never in normal builds: publishes a
//! fixed list of telegrams as if they came from the bus, one every 2 s, so
//! decoding, values and their web page can be tested on a board without
//! eBUS. The outside temperature changes with every round.

use alloc::vec::Vec;

use embassy_time::{Instant, Timer};
use log::warn;
use openebus_api::{Byte, FromDevice, Hex, TelegramMsg};

/// `src dst pb sb data [/ response]` (data without the length byte).
const TELEGRAMS: &[&str] = &[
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

fn hex(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
    digits
        .chunks(2)
        .filter_map(|p| u8::from_str_radix(core::str::from_utf8(p).ok()?, 16).ok())
        .collect()
}

fn telegram(line: &str, round: u32) -> TelegramMsg {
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
        let v = 83 + (round % 10) as i16;
        r[..2].copy_from_slice(&v.to_le_bytes());
    }
    TelegramMsg {
        ts: Instant::now().as_millis(),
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

#[embassy_executor::task]
pub async fn run() {
    warn!(
        "test hook: replaying {} telegrams every 2 s",
        TELEGRAMS.len()
    );
    let mut round = 0u32;
    loop {
        for line in TELEGRAMS {
            crate::bus::publish(None, FromDevice::Telegram(telegram(line, round)));
            Timer::after_secs(2).await;
        }
        round = round.wrapping_add(1);
    }
}
