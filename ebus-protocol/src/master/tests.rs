//! Scenario tests on a simulated bus.

extern crate std;
use std::vec;
use std::vec::Vec;

use super::*;
use crate::encode::{encode_command, encode_response};

/// One byte at 2400 Bd.
const BYTE_US: u64 = 4167;

type Outcome = Result<Option<Payload>, TxError>;

/// A simulated bus: every byte the master sends is echoed back (unless a
/// collision is injected), other participants' bytes are fed with [`Sim::bus`],
/// and an armed arbitration fires at a `SYN` only if it was armed before it.
struct Sim {
    m: Master,
    now: u64,
    armed: Option<u8>,
    /// Bytes the master sent with `Action::Send`.
    sent: Vec<u8>,
    results: Vec<Outcome>,
    /// Replaces the echo of the next sent byte (collision).
    collide_next: Option<u8>,
    /// Replaces the echo of the next arbitration address (lost arbitration).
    arbitration_echo: Option<u8>,
}

impl Sim {
    fn new(address: u8) -> Self {
        Self::with(MasterConfig {
            address,
            ..Default::default()
        })
    }

    fn with(config: MasterConfig) -> Self {
        Self {
            m: Master::new(config),
            now: 0,
            armed: None,
            sent: Vec::new(),
            results: Vec::new(),
            collide_next: None,
            arbitration_echo: None,
        }
    }

    fn drain(&mut self) {
        while let Some(action) = self.m.poll_action() {
            match action {
                Action::ArmArbitration(addr) => self.armed = Some(addr),
                Action::CancelArbitration => self.armed = None,
                Action::Send(byte) => {
                    self.sent.push(byte);
                    let echo = self.collide_next.take().unwrap_or(byte);
                    self.now += BYTE_US;
                    self.m.on_byte(echo, self.now);
                }
                Action::Done(result) => self.results.push(result),
            }
        }
    }

    fn submit(&mut self, dst: u8, pb: u8, sb: u8, data: &[u8]) {
        let request = Request::new(dst, pb, sb, data).unwrap();
        self.m.submit(request, self.now).unwrap();
        self.drain();
    }

    /// Bytes put on the bus by others (or the AUTO-SYN generator).
    fn bus(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            let fire = byte == SYN && self.armed.is_some();
            self.now += BYTE_US;
            self.m.on_byte(byte, self.now);
            self.drain();
            if fire {
                let addr = self.armed.take().unwrap();
                self.m.on_arbitration_started(self.now);
                self.drain();
                let echo = self.arbitration_echo.take().unwrap_or(addr);
                self.now += BYTE_US;
                self.m.on_byte(echo, self.now);
                self.drain();
            }
        }
    }

    fn advance(&mut self, us: u64) {
        self.now += us;
        if self.m.deadline().is_some_and(|d| self.now >= d) {
            self.m.on_timeout(self.now);
            self.drain();
        }
    }

    fn take_sent(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.sent)
    }
}

fn payload(data: &[u8]) -> Payload {
    Payload::try_from(data).unwrap()
}

fn command(src: u8, dst: u8, pb: u8, sb: u8, data: &[u8]) -> Vec<u8> {
    let request = Request::new(dst, pb, sb, data).unwrap();
    encode_command(src, &request).as_slice().to_vec()
}

fn response(data: &[u8]) -> Vec<u8> {
    encode_response(&payload(data)).as_slice().to_vec()
}

#[test]
fn master_slave() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    assert_eq!(sim.armed, Some(0x31));

    sim.bus(&[SYN]); // arbitration won, command sent
    let cmd = command(0x31, 0x08, 0x07, 0x04, &[]);
    assert_eq!(sim.take_sent(), cmd[1..]);
    assert!(sim.results.is_empty());

    sim.bus(&[ACK]);
    sim.bus(&response(&[0x01, 0x02, 0xa9]));
    assert_eq!(sim.take_sent(), [ACK, SYN]);
    assert_eq!(sim.results, [Ok(Some(payload(&[0x01, 0x02, 0xa9])))]);
    assert!(sim.m.is_idle());
}

#[test]
fn response_with_escaped_crc_and_data() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.bus(&[SYN, ACK]);
    for data in [[SYN, ESC], [ESC, ESC], [0x00, SYN]] {
        let mut s = Sim::new(0x31);
        s.submit(0x08, 0x07, 0x04, &[]);
        s.bus(&[SYN, ACK]);
        s.bus(&response(&data));
        assert_eq!(s.results, [Ok(Some(payload(&data)))], "{data:02x?}");
    }
}

#[test]
fn master_master() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x10, 0xb5, 0x10, &[0x01]);
    sim.bus(&[SYN]);
    sim.take_sent();
    sim.bus(&[ACK]);
    assert_eq!(sim.take_sent(), [SYN]);
    assert_eq!(sim.results, [Ok(None)]);
}

#[test]
fn broadcast() {
    let mut sim = Sim::new(0x31);
    sim.submit(BROADCAST, 0x07, 0x00, &[0x01, 0x02]);
    sim.bus(&[SYN]);
    let mut expected = command(0x31, BROADCAST, 0x07, 0x00, &[0x01, 0x02])[1..].to_vec();
    expected.push(SYN); // no ACK for broadcasts (§4.3)
    assert_eq!(sim.take_sent(), expected);
    assert_eq!(sim.results, [Ok(None)]);
}

#[test]
fn lockout_after_own_access() {
    let mut sim = Sim::with(MasterConfig {
        address: 0x31,
        lockout: 3,
        ..Default::default()
    });
    sim.submit(0x10, 0xb5, 0x10, &[]);
    sim.bus(&[SYN, ACK]);
    assert_eq!(sim.results.len(), 1);
    sim.take_sent();

    sim.submit(0x10, 0xb5, 0x10, &[]);
    assert_eq!(sim.armed, None);
    sim.bus(&[SYN, SYN]);
    assert_eq!(sim.armed, None);
    sim.bus(&[SYN]); // counter reaches 0 → armed for the next SYN
    assert_eq!(sim.armed, Some(0x31));
    assert!(sim.take_sent().is_empty());
    sim.bus(&[SYN]);
    assert!(!sim.take_sent().is_empty());
}

#[test]
fn arbitration_only_syn_does_not_count_down() {
    let mut sim = Sim::with(MasterConfig {
        address: 0x31,
        lockout: 3,
        ..Default::default()
    });
    sim.submit(0x10, 0xb5, 0x10, &[]);
    sim.bus(&[SYN, ACK]);
    sim.submit(0x10, 0xb5, 0x10, &[]);
    // SYN, 0x10 (arbitration without winner), SYN: the second SYN does not count (§6.4)
    sim.bus(&[SYN, 0x10, SYN, SYN]);
    assert_eq!(sim.armed, None);
    sim.bus(&[SYN]);
    assert_eq!(sim.armed, Some(0x31));
}

#[test]
fn lost_arbitration_then_retry_after_winners_telegram() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.arbitration_echo = Some(0x10); // different priority class
    sim.bus(&[SYN]);
    assert_eq!(sim.armed, None);
    assert!(sim.take_sent().is_empty());

    // the winner's telegram continues: its end is our next chance
    sim.bus(&[0xfe]);
    assert_eq!(sim.armed, Some(0x31));
    sim.bus(&[0x07, 0x00, 0x00, 0x42, SYN]);
    assert_eq!(sim.take_sent(), command(0x31, 0x08, 0x07, 0x04, &[])[1..]);
}

#[test]
fn second_round_with_same_priority_class() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    // collision with 0x11 (same class 1): the bus shows 0x11 & 0x31 = 0x11
    sim.arbitration_echo = Some(0x11);
    sim.bus(&[SYN]);
    assert_eq!(sim.armed, Some(0x31)); // retry right at the AUTO-SYN (§6.2.2.2)
    sim.bus(&[SYN]);
    assert_eq!(sim.take_sent(), command(0x31, 0x08, 0x07, 0x04, &[])[1..]);
}

#[test]
fn non_participant_skips_auto_syn_after_arbitration_only() {
    let mut sim = Sim::new(0x31);
    sim.bus(&[SYN]);
    sim.submit(0x08, 0x07, 0x04, &[]); // armed after that SYN
    assert_eq!(sim.armed, Some(0x31));
    sim.bus(&[0x10]); // someone else's address, we did not take part
    assert_eq!(sim.armed, None);
    sim.bus(&[SYN]); // AUTO-SYN after an arbitration without winner: skipped
    assert!(sim.take_sent().is_empty());
    assert_eq!(sim.armed, Some(0x31));
    sim.bus(&[SYN]);
    assert!(!sim.take_sent().is_empty());
}

#[test]
fn gives_up_after_retries() {
    let mut sim = Sim::with(MasterConfig {
        address: 0x31,
        arbitration_retries: 2,
        ..Default::default()
    });
    sim.submit(0x08, 0x07, 0x04, &[]);
    for _ in 0..3 {
        sim.arbitration_echo = Some(0x10);
        sim.bus(&[SYN, 0xfe]);
    }
    assert_eq!(sim.results, [Err(TxError::ArbitrationLost)]);
    assert_eq!(sim.armed, None);
    assert_eq!(
        sim.m.arbitration_rounds(),
        ArbitrationRounds { lost: 3, unseen: 0 }
    );
}

#[test]
fn own_address_not_seen_counts_as_unseen_round() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.m.on_arbitration_started(sim.now);
    // the next SYN comes without our address having appeared
    sim.m.on_byte(SYN, sim.now + BYTE_US);
    assert_eq!(
        sim.m.arbitration_rounds(),
        ArbitrationRounds { lost: 0, unseen: 1 }
    );
    assert!(sim.results.is_empty()); // retried
}

#[test]
fn command_repeated_after_nak() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.bus(&[SYN]);
    sim.take_sent();
    sim.bus(&[NAK]);
    // the whole command again, including QQ (§7.4)
    assert_eq!(sim.take_sent(), command(0x31, 0x08, 0x07, 0x04, &[]));
    sim.bus(&[ACK]);
    sim.bus(&response(&[0x42]));
    assert_eq!(sim.results, [Ok(Some(payload(&[0x42])))]);
}

#[test]
fn nak_twice() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.bus(&[SYN, NAK, NAK]);
    assert_eq!(sim.sent.last(), Some(&SYN));
    assert_eq!(sim.results, [Err(TxError::Nak)]);
}

#[test]
fn response_repeated_after_crc_error() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.bus(&[SYN, ACK]);
    sim.take_sent();
    sim.bus(&[0x01, 0x42, 0x00]); // wrong CRC
    assert_eq!(sim.take_sent(), [NAK]);
    sim.bus(&response(&[0x42]));
    assert_eq!(sim.take_sent(), [ACK, SYN]);
    assert_eq!(sim.results, [Ok(Some(payload(&[0x42])))]);
}

#[test]
fn response_crc_error_twice() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.bus(&[SYN, ACK]);
    sim.take_sent();
    sim.bus(&[0x01, 0x42, 0x00, 0x01, 0x42, 0x00]);
    assert_eq!(sim.take_sent(), [NAK, NAK, SYN]);
    assert_eq!(sim.results, [Err(TxError::ResponseCrc)]);
}

#[test]
fn invalid_response_length() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.bus(&[SYN, ACK]);
    sim.take_sent();
    sim.bus(&[0x11]);
    assert_eq!(sim.take_sent(), [SYN]);
    assert_eq!(sim.results, [Err(TxError::InvalidResponse)]);
}

#[test]
fn collision_while_sending() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.collide_next = Some(0x00);
    sim.bus(&[SYN]);
    assert_eq!(sim.take_sent(), [0x08]); // stops after the corrupted echo, no SYN
    assert_eq!(sim.results, [Err(TxError::Collision)]);
}

#[test]
fn no_ack() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.bus(&[SYN]);
    sim.take_sent();
    sim.advance(30_000);
    assert_eq!(sim.take_sent(), [SYN]);
    assert_eq!(sim.results, [Err(TxError::NoAck)]);
}

#[test]
fn no_response() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.bus(&[SYN, ACK, 0x02, 0x01]);
    sim.take_sent();
    sim.advance(30_000);
    assert_eq!(sim.take_sent(), [SYN]);
    assert_eq!(sim.results, [Err(TxError::NoResponse)]);
}

#[test]
fn auto_syn_while_waiting_for_ack() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.bus(&[SYN]);
    sim.take_sent();
    sim.bus(&[SYN]); // the generator released the bus: we must not send SYN
    assert!(sim.take_sent().is_empty());
    assert_eq!(sim.results, [Err(TxError::NoAck)]);
}

#[test]
fn access_timeout_without_bus_signal() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.advance(2_100_000);
    assert_eq!(sim.results, [Err(TxError::AccessTimeout)]);
    assert_eq!(sim.armed, None);
}

#[test]
fn echo_timeout_when_tx_does_not_reach_the_bus() {
    let mut sim = Sim::new(0x31);
    sim.submit(0x08, 0x07, 0x04, &[]);
    sim.m.on_arbitration_started(sim.now);
    sim.advance(20_000);
    assert_eq!(sim.results, [Err(TxError::EchoTimeout)]);
}

#[test]
fn refuses_own_address_and_concurrent_requests() {
    let mut m = Master::new(MasterConfig {
        address: 0x31,
        ..Default::default()
    });
    let to = |dst| Request::new(dst, 0x07, 0x04, &[]).unwrap();
    assert_eq!(m.submit(to(0x31), 0), Err(SubmitError::OwnAddress));
    assert_eq!(m.submit(to(0x36), 0), Err(SubmitError::OwnAddress));
    assert_eq!(m.submit(to(0x08), 0), Ok(()));
    assert_eq!(m.submit(to(0x08), 0), Err(SubmitError::Busy));
    assert_eq!(
        m.set_config(MasterConfig::default()),
        Err(SubmitError::Busy)
    );
}

#[test]
fn passive_traffic_is_ignored() {
    let mut sim = Sim::new(0x31);
    let mut traffic = vec![SYN];
    traffic.extend(command(0x10, 0x08, 0xb5, 0x09, &[0x0d]));
    traffic.push(ACK);
    traffic.extend(response(&[0x34, 0x12]));
    traffic.extend([ACK, SYN]);
    sim.bus(&traffic);
    assert!(sim.take_sent().is_empty());
    assert!(sim.results.is_empty());
    assert_eq!(sim.armed, None);
}
