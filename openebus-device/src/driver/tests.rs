//! Driver scenarios on a simulated bus: sent bytes are echoed (once the TX pin
//! is attached), and an armed arbitration fires at the next `SYN`.

extern crate std;
use std::vec;
use std::vec::Vec;

use ebus_protocol::encode::{encode_command, encode_response};
use ebus_protocol::symbols::ACK;
use ebus_protocol::{Payload, Request};
use openebus_api::{Byte, Hex};

use super::*;
use crate::config::DEFAULT;

const BYTE_US: u64 = 4167;

struct Bus {
    d: Driver,
    now: u64,
    armed: Option<u8>,
    tx_attached: bool,
    attach_count: usize,
    tx_confirmed: bool,
    tx_failed: bool,
    led_tx: Vec<bool>,
    sent: Vec<u8>,
    published: Vec<(Option<u32>, FromDevice)>,
}

impl Bus {
    fn new(config: Config) -> Self {
        let mut bus = Self {
            d: Driver::new(config),
            now: 0,
            armed: None,
            tx_attached: false,
            attach_count: 0,
            tx_confirmed: false,
            tx_failed: false,
            led_tx: Vec::new(),
            sent: Vec::new(),
            published: Vec::new(),
        };
        bus.pump();
        bus
    }

    fn input(&mut self, input: Input) {
        self.d.handle(input, self.now);
        self.pump();
    }

    fn pump(&mut self) {
        while let Some(output) = self.d.poll() {
            match output {
                Output::Arm(address) => self.armed = Some(address),
                Output::Cancel => self.armed = None,
                Output::Send(byte) => {
                    self.sent.push(byte);
                    if self.tx_attached {
                        self.now += BYTE_US;
                        self.d.handle(Input::Byte { byte, at: self.now }, self.now);
                    }
                }
                Output::AttachTx => {
                    self.tx_attached = true;
                    self.attach_count += 1;
                }
                Output::TxConfirmed => self.tx_confirmed = true,
                Output::TxFailed => self.tx_failed = true,
                Output::LedRx(_) => {}
                Output::LedTx(on) => self.led_tx.push(on),
                Output::Publish { to, msg } => self.published.push((to, msg)),
            }
        }
    }

    /// Bytes from other participants.
    fn bus(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            let fire = byte == SYN && self.armed.is_some();
            self.now += BYTE_US;
            self.input(Input::Byte { byte, at: self.now });
            if fire {
                let address = self.armed.take().unwrap();
                self.input(Input::ArbitrationSent { at: self.now });
                self.now += BYTE_US;
                self.input(Input::Byte {
                    byte: address,
                    at: self.now,
                });
            }
        }
    }

    /// A bus with signal and sending enabled, the TX pin connected and confirmed.
    fn sending() -> Self {
        let mut bus = Self::new(tx_enabled());
        bus.bus(&[SYN; STABLE_SYNS + 4]);
        assert!(bus.tx_confirmed && bus.d.can_send());
        bus.take_published();
        bus
    }

    fn request(&mut self, conn: u32, id: u32, dst: u8, pb: u8, sb: u8, data: &[u8]) {
        assert!(self.d.accepts_requests());
        let request = Request::new(dst, pb, sb, data).unwrap();
        self.input(Input::Request(SendRequest { conn, id, request }));
    }

    fn tick_after(&mut self, us: u64) {
        self.now += us;
        self.input(Input::Tick);
    }

    fn take_published(&mut self) -> Vec<(Option<u32>, FromDevice)> {
        core::mem::take(&mut self.published)
    }
}

fn tx_enabled() -> Config {
    Config {
        tx_enabled: true,
        ..DEFAULT
    }
}

fn telegram_bytes(src: u8, dst: u8, pb: u8, sb: u8, data: &[u8], response: &[u8]) -> Vec<u8> {
    let request = Request::new(dst, pb, sb, data).unwrap();
    let mut raw = encode_command(src, &request).as_slice().to_vec();
    raw.push(ACK);
    raw.extend(encode_response(&Payload::try_from(response).unwrap()).as_slice());
    raw.push(ACK);
    raw
}

#[test]
fn passive_telegram_is_published() {
    let mut bus = Bus::new(DEFAULT);
    let mut traffic = vec![SYN];
    traffic.extend(telegram_bytes(
        0x10,
        0x08,
        0xb5,
        0x09,
        &[0x0d],
        &[0x34, 0x12],
    ));
    traffic.push(SYN);
    bus.bus(&traffic);

    let published = bus.take_published();
    assert_eq!(published.len(), 1);
    let (to, FromDevice::Telegram(t)) = &published[0] else {
        panic!("{published:?}")
    };
    assert_eq!(*to, None);
    assert_eq!(
        (t.src, t.dst, t.pb, t.sb),
        (Byte(0x10), Byte(0x08), Byte(0xb5), Byte(0x09))
    );
    assert_eq!(t.response, Some(Hex(vec![0x34, 0x12])));
    assert_eq!(t.ts, bus.now / 1000);
    assert_eq!(bus.d.stats().decoded, 1);
    assert_eq!(bus.d.stats().bytes as usize, traffic.len());
}

#[test]
fn bus_errors_are_published_but_not_arbitration_only() {
    let mut bus = Bus::new(DEFAULT);
    bus.bus(&[SYN, 0x31, SYN, 0x31, 0x08, 0xb5, SYN]);
    let published = bus.take_published();
    assert_eq!(published.len(), 1);
    assert!(matches!(
        &published[0],
        (None, FromDevice::BusError { raw: Some(raw), .. }) if raw.0 == [0x31, 0x08, 0xb5]
    ));
    assert_eq!(bus.d.stats().failed, 1);
}

#[test]
fn sending_disabled() {
    let mut bus = Bus::new(DEFAULT);
    assert_eq!(bus.attach_count, 0);
    bus.request(4, 9, 0x08, 0x07, 0x04, &[]);
    assert_eq!(bus.armed, None);
    assert_eq!(
        bus.take_published(),
        [(
            Some(4),
            FromDevice::Result(ResultMsg::err(9, ErrorCode::TxDisabled))
        )]
    );
}

#[test]
fn tx_pin_attached_once_when_enabled() {
    let mut bus = Bus::new(DEFAULT);
    bus.bus(&[SYN; STABLE_SYNS]);
    bus.input(Input::ConfigChanged(tx_enabled()));
    assert_eq!(bus.attach_count, 1);
    bus.input(Input::ConfigChanged(Config {
        lockout: 5,
        ..tx_enabled()
    }));
    bus.input(Input::ConfigChanged(DEFAULT));
    bus.input(Input::ConfigChanged(tx_enabled()));
    assert_eq!(bus.attach_count, 1);

    // enabled from the start: connected once the bus signal is stable
    let mut bus = Bus::new(tx_enabled());
    assert_eq!(bus.attach_count, 0);
    bus.bus(&[SYN; STABLE_SYNS - 1]);
    assert_eq!(bus.attach_count, 0);
    bus.bus(&[SYN]);
    assert_eq!(bus.attach_count, 1);
}

#[test]
fn tx_waits_for_a_stable_signal() {
    let mut bus = Bus::new(tx_enabled());
    // a bouncing contact: a few SYNs, then nothing
    bus.bus(&[SYN, SYN, SYN]);
    bus.tick_after(2 * SIGNAL_TIMEOUT_US);
    assert_eq!(bus.attach_count, 0);
    // SYNs too far apart (noise) do not count as stable either
    for _ in 0..STABLE_SYNS {
        bus.bus(&[SYN]);
        bus.tick_after(STABLE_WINDOW_US / 4);
    }
    assert_eq!(bus.attach_count, 0);
    assert!(!bus.tx_failed);
    // the bus plugged in for good
    bus.bus(&[SYN; STABLE_SYNS]);
    assert_eq!(bus.attach_count, 1);
}

#[test]
fn board_without_usable_tx() {
    let mut bus = Bus {
        d: Driver::without_tx(tx_enabled()),
        ..Bus::new(DEFAULT)
    };
    bus.bus(&[SYN; 3 * STABLE_SYNS]);
    assert_eq!(bus.attach_count, 0);
    assert!(!bus.d.can_send());
    bus.request(1, 2, 0x08, 0x07, 0x04, &[]);
    assert!(bus.take_published().contains(&(
        Some(1),
        FromDevice::Result(ResultMsg::err(2, ErrorCode::TxDisabled))
    )));
}

#[test]
fn tx_check_confirms_with_syn() {
    let mut bus = Bus::new(tx_enabled());
    bus.bus(&[SYN; STABLE_SYNS]); // connects the pin
    assert!(bus.tx_attached && !bus.d.can_send());
    // a request during the check is refused
    bus.request(1, 2, 0x08, 0x07, 0x04, &[]);
    assert!(bus.take_published().contains(&(
        Some(1),
        FromDevice::Result(ResultMsg::err(2, ErrorCode::TxDisabled))
    )));
    // the next SYN right away does not count, later ones do
    bus.bus(&[SYN]);
    assert!(!bus.tx_confirmed);
    bus.bus(&[SYN, SYN]);
    assert!(bus.tx_confirmed && bus.d.can_send() && !bus.tx_failed);
}

#[test]
fn tx_check_fails_without_syn() {
    let mut bus = Bus::new(tx_enabled());
    bus.bus(&[SYN; STABLE_SYNS]);
    // the pin holds the bus LOW: only zero bytes and receive errors
    for _ in 0..20 {
        bus.input(Input::RxError);
        bus.bus(&[0x00]);
    }
    assert!(!bus.tx_failed);
    let wait = bus.d.wait_us(bus.now);
    assert!(wait <= TX_CHECK_US, "{wait}");
    bus.tick_after(TX_CHECK_US);
    assert!(bus.tx_failed && !bus.tx_confirmed);
    assert!(!bus.d.config().tx_enabled && !bus.d.can_send());
    // stays off until the restart, also when enabled again
    bus.input(Input::ConfigChanged(tx_enabled()));
    bus.bus(&[SYN, SYN, SYN]);
    assert!(!bus.d.config().tx_enabled && !bus.tx_confirmed);
    assert_eq!(bus.attach_count, 1);
}

#[test]
fn send_master_slave() {
    let mut bus = Bus::sending();
    bus.request(1, 7, 0x08, 0x07, 0x04, &[]);
    assert_eq!(bus.armed, Some(0xff));
    assert!(!bus.d.accepts_requests());

    bus.bus(&[SYN]); // arbitration won, command sent
    bus.bus(&[ACK]);
    bus.bus(encode_response(&Payload::try_from(&[0x0a, 0x0b][..]).unwrap()).as_slice());

    let published = bus.take_published();
    // own telegram (decoded from the echo) and the result
    assert!(published.iter().any(|(to, msg)| to.is_none()
        && matches!(msg, FromDevice::Telegram(t) if t.src == Byte(0xff) && t.dst == Byte(0x08))));
    assert!(published.contains(&(
        Some(1),
        FromDevice::Result(ResultMsg::ok(
            7,
            Some(&Payload::try_from(&[0x0a, 0x0b][..]).unwrap())
        ))
    )));
    assert_eq!(bus.led_tx, [true, false]);
    assert_eq!(bus.d.stats().sent_ok, 1);
    assert!(bus.d.accepts_requests());
}

#[test]
fn own_address_rejected() {
    let mut bus = Bus::sending();
    bus.request(2, 3, 0x04, 0x07, 0x04, &[]); // slave address of master ff
    assert_eq!(
        bus.take_published(),
        [(
            Some(2),
            FromDevice::Result(ResultMsg::err(3, ErrorCode::OwnAddress))
        )]
    );
    assert!(bus.d.accepts_requests());
}

#[test]
fn access_timeout_reported() {
    let mut bus = Bus::sending();
    bus.request(1, 5, 0x08, 0x07, 0x04, &[]);
    bus.tick_after(2_100_000);
    assert!(bus.take_published().contains(&(
        Some(1),
        FromDevice::Result(ResultMsg::err(5, ErrorCode::AccessTimeout))
    )));
    assert_eq!(bus.d.stats().sent_failed, 1);
    assert_eq!(bus.d.stats().send_failures.access_timeout, 1);
    assert_eq!(bus.d.stats().send_failures.summary(), "no bus access 1");
    assert_eq!(bus.armed, None);
}

#[test]
fn settings_change_waits_for_running_request() {
    let mut bus = Bus::sending();
    bus.request(1, 7, 0x10, 0x07, 0x04, &[]);
    bus.input(Input::ConfigChanged(Config {
        address: Byte(0x31),
        ..tx_enabled()
    }));
    assert_eq!(bus.d.config().address, Byte(0xff));

    bus.bus(&[SYN, ACK]); // master-master: done after ACK
    assert_eq!(bus.d.config().address, Byte(0x31));
}

#[test]
fn signal_detection() {
    let mut bus = Bus::new(DEFAULT);
    bus.tick_after(10);
    assert!(bus.take_published().is_empty()); // no signal from the start: no change

    // a single SYN (noise) is not a signal yet
    bus.bus(&[SYN]);
    bus.tick_after(10);
    assert!(bus.take_published().is_empty());
    bus.bus(&[SYN; STABLE_SYNS]);
    bus.tick_after(10);
    assert_eq!(
        bus.take_published(),
        [(None, FromDevice::Status { signal: true })]
    );
    assert!(bus.d.stats().signal);

    bus.tick_after(SIGNAL_TIMEOUT_US);
    assert_eq!(
        bus.take_published(),
        [(None, FromDevice::Status { signal: false })]
    );
}

#[test]
fn receive_error_discards_partial_frame() {
    let mut bus = Bus::new(DEFAULT);
    bus.bus(&[SYN, 0x10, 0xfe]);
    bus.input(Input::RxError);
    bus.bus(&[0x07, SYN]); // rest of the broken frame: dropped silently
    let mut traffic = telegram_bytes(0x10, 0x08, 0xb5, 0x09, &[], &[0x01]);
    traffic.push(SYN);
    bus.bus(&traffic);

    let published = bus.take_published();
    assert_eq!(published.len(), 1);
    assert!(matches!(&published[0], (None, FromDevice::Telegram(_))));
    assert_eq!(bus.d.stats().rx_errors, 1);
    assert_eq!(bus.d.stats().failed, 0);
}

#[test]
fn wait_time() {
    let mut bus = Bus::sending();
    assert_eq!(bus.d.wait_us(bus.now), SIGNAL_TIMEOUT_US);
    bus.request(1, 1, 0x08, 0x07, 0x04, &[]);
    bus.bus(&[SYN]); // now waiting for the ACK (25 ms)
    let wait = bus.d.wait_us(bus.now);
    assert!(wait > 0 && wait <= 25_000, "{wait}");
}

#[test]
fn signal_without_ticks() {
    // a busy bus: bytes arrive all the time, so no tick ever fires
    let mut bus = Bus::new(DEFAULT);
    for _ in 0..STABLE_SYNS {
        bus.bus(&[SYN, 0x10, 0x08, 0xb5]);
    }
    assert!(bus.d.stats().signal);
    assert!(
        bus.take_published()
            .contains(&(None, FromDevice::Status { signal: true }))
    );
}
