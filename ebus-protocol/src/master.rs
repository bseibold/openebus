//! The master side of the protocol (§6, §7) as a sans-IO state machine.
//!
//! [`Master`] contains no I/O and no clock. The driver feeds it every byte
//! received from the bus (including the echo of everything sent, as the bus is
//! a single shared line), the current time in microseconds, and timeouts; and
//! carries out the [`Action`]s it returns:
//!
//! - [`Action::ArmArbitration`]: at the *next* `SYN` on the bus, send the
//!   address timed per §6.3/§10.8 (start edge 4300 µs + tVmax after the `SYN`
//!   start edge), then call [`Master::on_arbitration_started`] *before*
//!   delivering the echo of the address. Arming is one-shot: the hardware
//!   disarms itself after sending. If the time window is missed, it stays
//!   armed for the following `SYN`.
//! - [`Action::CancelArbitration`] disarms it again.
//! - [`Action::Send`]: send one byte right away.
//! - [`Action::Done`]: the submitted request finished.
//!
//! Lockout (§6.4) is applied conservatively: arbitration is armed at the `SYN`
//! that brings the counter to 0, so access happens at the `SYN` after it.

use core::fmt;

use crate::crc;
use crate::encode::{Encoded, Request, encode_command};
use crate::symbols::{
    ACK, BROADCAST, ESC, MAX_DATA_LEN, NAK, SYN, is_master, priority_class, slave_of_master,
};
use crate::telegram::Payload;

/// Settings of the master.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MasterConfig {
    /// Own master address (`QQ`).
    pub address: u8,
    /// Lockout counter maximum, in `SYN`s after own access (§6.4.1.1.1).
    pub lockout: u8,
    /// Retries after lost arbitration before giving up.
    pub arbitration_retries: u8,
    /// Max wait for the echo of a sent byte.
    pub echo_timeout_us: u32,
    /// Max wait for an ACK or response byte from the receiver.
    pub answer_timeout_us: u32,
    /// Max time from submitting until bus access is won.
    pub access_timeout_us: u32,
}

impl Default for MasterConfig {
    fn default() -> Self {
        Self {
            // lowest priority, exempt from the lockout requirement (§6.4.1.1.1)
            address: 0xFF,
            lockout: 3,
            arbitration_retries: 3,
            // one byte takes ~4.2 ms at 2400 Bd
            echo_timeout_us: 10_000,
            // below the 30 ms an AUTO-SYN generator waits after non-SYN bytes (§9.1)
            answer_timeout_us: 25_000,
            access_timeout_us: 2_000_000,
        }
    }
}

/// What the driver has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Send this address at the next `SYN` (see module docs).
    ArmArbitration(u8),
    /// Disarm a previous [`Action::ArmArbitration`].
    CancelArbitration,
    /// Send one byte now.
    Send(u8),
    /// The request finished; `Ok(Some(data))` for a slave response,
    /// `Ok(None)` for master-master and broadcast telegrams.
    Done(Result<Option<Payload>, TxError>),
}

/// Why a request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxError {
    /// Arbitration lost more often than allowed.
    ArbitrationLost,
    /// No bus access within the access timeout (no signal or busy bus).
    AccessTimeout,
    /// A sent byte came back different: another participant was sending.
    Collision,
    /// A sent byte did not come back at all.
    EchoTimeout,
    /// The receiver did not acknowledge.
    NoAck,
    /// The receiver rejected the command twice (§7.4).
    Nak,
    /// The acknowledge byte was neither ACK nor NAK.
    InvalidAck(u8),
    /// The slave did not (completely) respond.
    NoResponse,
    /// The slave's length byte exceeds 16 (§5.8).
    InvalidResponse,
    /// The slave response had a bad CRC twice (§7.4).
    ResponseCrc,
}

impl fmt::Display for TxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ArbitrationLost => write!(f, "arbitration lost"),
            Self::AccessTimeout => write!(f, "no bus access"),
            Self::Collision => write!(f, "collision"),
            Self::EchoTimeout => write!(f, "no echo of sent byte"),
            Self::NoAck => write!(f, "no acknowledge"),
            Self::Nak => write!(f, "rejected (NAK)"),
            Self::InvalidAck(b) => write!(f, "invalid acknowledge {b:02x}"),
            Self::NoResponse => write!(f, "no response"),
            Self::InvalidResponse => write!(f, "invalid response length"),
            Self::ResponseCrc => write!(f, "response CRC error"),
        }
    }
}

impl core::error::Error for TxError {}

/// Why [`Master::submit`] refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitError {
    /// A request is already in progress.
    Busy,
    /// The destination is the master's own master or slave address.
    OwnAddress,
}

/// Receiving a slave response `NN DB.. CRC`.
#[derive(Debug, Clone, Copy)]
struct ResponseRx {
    crc: u8,
    escaped: bool,
    len: Option<u8>,
    data: Payload,
    repeated: bool,
}

impl ResponseRx {
    fn new(repeated: bool) -> Self {
        Self {
            crc: 0,
            escaped: false,
            len: None,
            data: Payload::default(),
            repeated,
        }
    }

    fn in_crc(&self) -> bool {
        self.len.is_some_and(|len| self.data.len() == len as usize)
    }
}

/// Result of feeding a byte to [`ResponseRx`].
enum RxStep {
    More,
    /// Response complete; `true` if the CRC matched.
    Complete(bool),
    Invalid,
}

impl ResponseRx {
    fn push(&mut self, raw: u8) -> RxStep {
        let in_crc = self.in_crc();
        if !in_crc {
            self.crc = crc::update(self.crc, raw);
        }
        let value = if self.escaped {
            self.escaped = false;
            match raw {
                0x00 => ESC,
                0x01 => SYN,
                // broken escape: let the CRC check fail
                _ => {
                    return if in_crc {
                        RxStep::Complete(false)
                    } else {
                        RxStep::More
                    };
                }
            }
        } else if raw == ESC {
            self.escaped = true;
            return RxStep::More;
        } else {
            raw
        };

        match self.len {
            None if value as usize > MAX_DATA_LEN => RxStep::Invalid,
            None => {
                self.len = Some(value);
                RxStep::More
            }
            Some(_) if !in_crc => {
                self.data.push(value);
                RxStep::More
            }
            Some(_) => RxStep::Complete(value == self.crc),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum State {
    /// No request.
    Idle,
    /// Request pending, arbitration not armed (lockout or skip rule).
    Waiting,
    /// Arbitration armed for the next `SYN`.
    Armed,
    /// The address was sent; waiting for its echo.
    Arbitrating,
    /// Sending the command; waiting for the echo of `command[pos]`.
    Sending { pos: usize, repeated: bool },
    /// Waiting for the receiver's ACK/NAK.
    WaitAck { repeated: bool },
    /// Receiving the slave response.
    Response(ResponseRx),
    /// Sent ACK (`ok`) or NAK for the response; waiting for its echo.
    SendingAck { ok: bool, rx: ResponseRx },
    /// Sent the final `SYN`; waiting for its echo.
    SendingSyn(Result<Option<Payload>, TxError>),
}

/// A request being processed.
#[derive(Debug, Clone, Copy)]
struct Pending {
    request: Request,
    command: Encoded,
    lost: u8,
    access_deadline: u64,
}

const ACTIONS: usize = 4;

/// Lost arbitration rounds since start, retried ones included.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ArbitrationRounds {
    /// Another master won (its address came back instead of ours).
    pub lost: u32,
    /// Our address did not appear before the next `SYN` (sent too late, or
    /// the `SYN` was missed).
    pub unseen: u32,
}

/// The master state machine; see the module docs.
pub struct Master {
    config: MasterConfig,
    state: State,
    pending: Option<Pending>,
    /// Remaining `SYN`s before bus access is allowed (§6.4).
    lockout: u8,
    /// Bytes received since the last `SYN`.
    frame_len: usize,
    deadline: Option<u64>,
    actions: [Option<Action>; ACTIONS],
    action_count: usize,
    rounds: ArbitrationRounds,
}

impl Master {
    pub fn new(config: MasterConfig) -> Self {
        Self {
            config,
            state: State::Idle,
            pending: None,
            lockout: 0,
            frame_len: 0,
            deadline: None,
            actions: [None; ACTIONS],
            action_count: 0,
            rounds: ArbitrationRounds { lost: 0, unseen: 0 },
        }
    }

    pub fn config(&self) -> &MasterConfig {
        &self.config
    }

    /// Changes the settings; only possible while no request is in progress.
    pub fn set_config(&mut self, config: MasterConfig) -> Result<(), SubmitError> {
        if self.pending.is_some() {
            return Err(SubmitError::Busy);
        }
        self.config = config;
        Ok(())
    }

    /// Lost arbitration rounds since start.
    pub fn arbitration_rounds(&self) -> ArbitrationRounds {
        self.rounds
    }

    /// Whether no request is in progress.
    pub fn is_idle(&self) -> bool {
        self.pending.is_none()
    }

    /// Starts sending `request`.
    pub fn submit(&mut self, request: Request, now: u64) -> Result<(), SubmitError> {
        if self.pending.is_some() {
            return Err(SubmitError::Busy);
        }
        let own = self.config.address;
        if request.dst == own || Some(request.dst) == slave_of_master(own) {
            return Err(SubmitError::OwnAddress);
        }
        self.pending = Some(Pending {
            request,
            command: encode_command(own, &request),
            lost: 0,
            access_deadline: now + self.config.access_timeout_us as u64,
        });
        self.state = State::Waiting;
        self.deadline = Some(now + self.config.access_timeout_us as u64);
        self.try_arm();
        Ok(())
    }

    /// When [`Master::on_timeout`] has to be called.
    pub fn deadline(&self) -> Option<u64> {
        self.deadline
    }

    /// Next action for the driver.
    pub fn poll_action(&mut self) -> Option<Action> {
        if self.action_count == 0 {
            return None;
        }
        let action = self.actions[0].take();
        self.actions.rotate_left(1);
        self.action_count -= 1;
        action
    }

    fn push(&mut self, action: Action) {
        // at most 2 actions result from one input; the driver drains them each time
        debug_assert!(self.action_count < ACTIONS);
        if self.action_count < ACTIONS {
            self.actions[self.action_count] = Some(action);
            self.action_count += 1;
        }
    }

    /// Arms the arbitration if a request waits and access is allowed.
    fn try_arm(&mut self) {
        if matches!(self.state, State::Waiting) && self.lockout == 0 {
            self.state = State::Armed;
            self.push(Action::ArmArbitration(self.config.address));
        }
    }

    fn send(&mut self, byte: u8, now: u64) {
        self.push(Action::Send(byte));
        self.deadline = Some(now + self.config.echo_timeout_us as u64);
    }

    fn wait_answer(&mut self, now: u64) {
        self.deadline = Some(now + self.config.answer_timeout_us as u64);
    }

    /// Releases the bus with `SYN` and finishes with `result` afterwards (§7.6).
    fn release(&mut self, result: Result<Option<Payload>, TxError>, now: u64) {
        self.state = State::SendingSyn(result);
        self.send(SYN, now);
    }

    /// Finishes the request.
    fn finish(&mut self, result: Result<Option<Payload>, TxError>, had_bus: bool) {
        if matches!(self.state, State::Armed) {
            self.push(Action::CancelArbitration);
        }
        if had_bus {
            self.lockout = self.config.lockout;
        }
        self.pending = None;
        self.state = State::Idle;
        self.deadline = None;
        self.push(Action::Done(result));
    }

    fn command_byte(&self, pos: usize) -> Option<u8> {
        self.pending
            .as_ref()
            .and_then(|p| p.command.as_slice().get(pos).copied())
    }

    /// The hardware has sent the arbitration address after a `SYN`.
    pub fn on_arbitration_started(&mut self, now: u64) {
        if matches!(self.state, State::Armed) {
            self.state = State::Arbitrating;
            self.deadline = Some(now + self.config.echo_timeout_us as u64);
        }
    }

    /// A timeout reported via [`Master::deadline`] expired.
    pub fn on_timeout(&mut self, now: u64) {
        if self.deadline.is_none_or(|d| now < d) {
            return;
        }
        self.deadline = None;
        match self.state {
            State::Idle => {}
            State::Waiting | State::Armed => self.finish(Err(TxError::AccessTimeout), false),
            State::Arbitrating => {
                // the address echo never arrived: the hardware could not send
                self.finish(Err(TxError::EchoTimeout), false)
            }
            State::Sending { .. } | State::SendingAck { .. } => {
                self.finish(Err(TxError::EchoTimeout), true)
            }
            State::WaitAck { .. } => self.release(Err(TxError::NoAck), now),
            State::Response(_) => self.release(Err(TxError::NoResponse), now),
            State::SendingSyn(result) => self.finish(result, true),
        }
    }

    /// A byte was received from the bus (including echoes of own bytes).
    pub fn on_byte(&mut self, byte: u8, now: u64) {
        if byte == SYN {
            self.on_syn(now);
        } else {
            self.frame_len += 1;
            self.on_data(byte, now);
        }
    }

    fn on_syn(&mut self, now: u64) {
        // §6.4: count down per SYN, except after an arbitration without winner
        let arbitration_only = self.frame_len == 1;
        self.frame_len = 0;
        if !arbitration_only && self.lockout > 0 {
            self.lockout -= 1;
        }

        match self.state {
            State::Idle | State::Waiting | State::Armed => {}
            // our address did not appear: treat as lost and retry
            State::Arbitrating => self.lost_arbitration(None),
            State::SendingSyn(result) => {
                self.finish(result, true);
                return;
            }
            // the bus was released by the AUTO-SYN generator in the middle
            State::Sending { .. } | State::SendingAck { .. } => {
                self.finish(Err(TxError::Collision), true)
            }
            State::WaitAck { .. } => self.finish(Err(TxError::NoAck), true),
            State::Response(_) => self.finish(Err(TxError::NoResponse), true),
        }
        if self.pending.is_some_and(|p| now >= p.access_deadline)
            && matches!(self.state, State::Waiting | State::Armed)
        {
            self.finish(Err(TxError::AccessTimeout), false);
        }
        self.try_arm();
    }

    fn lost_arbitration(&mut self, winner: Option<u8>) {
        let Some(pending) = self.pending.as_mut() else {
            return;
        };
        pending.lost += 1;
        match winner {
            Some(_) => self.rounds.lost = self.rounds.lost.wrapping_add(1),
            None => self.rounds.unseen = self.rounds.unseen.wrapping_add(1),
        }
        if pending.lost > self.config.arbitration_retries {
            self.state = State::Waiting;
            self.finish(Err(TxError::ArbitrationLost), false);
            return;
        }
        self.deadline = Some(pending.access_deadline);
        let own_class = priority_class(self.config.address);
        match winner {
            // §6.2.2.2: same priority class → second round at the next (AUTO-)SYN
            Some(w) if priority_class(w) == own_class => {
                self.state = State::Armed;
                self.push(Action::ArmArbitration(self.config.address));
            }
            // otherwise wait for the winner's telegram (re-armed at its 2nd byte or next SYN)
            _ => self.state = State::Waiting,
        }
    }

    fn on_data(&mut self, byte: u8, now: u64) {
        match self.state {
            State::Idle | State::SendingSyn(_) => {}
            State::Waiting => {
                // the telegram continues: its end is a valid access opportunity
                if self.frame_len >= 2 {
                    self.try_arm();
                }
            }
            State::Armed => {
                if self.frame_len == 1 {
                    // someone else accessed the bus without us: if this turns out
                    // to be an arbitration without winner, we must skip the
                    // following AUTO-SYN (§6.2.2.2)
                    self.state = State::Waiting;
                    self.push(Action::CancelArbitration);
                }
            }
            State::Arbitrating => {
                if byte == self.config.address {
                    // won: send the rest of the command (§7.1)
                    self.deadline = None;
                    self.state = State::Sending {
                        pos: 1,
                        repeated: false,
                    };
                    if let Some(b) = self.command_byte(1) {
                        self.send(b, now);
                    }
                } else {
                    self.lost_arbitration(Some(byte));
                }
            }
            State::Sending { pos, repeated } => {
                if Some(byte) != self.command_byte(pos) {
                    self.finish(Err(TxError::Collision), true);
                    return;
                }
                let next = pos + 1;
                if let Some(b) = self.command_byte(next) {
                    self.state = State::Sending {
                        pos: next,
                        repeated,
                    };
                    self.send(b, now);
                } else if self.pending.is_some_and(|p| p.request.dst == BROADCAST) {
                    // broadcasts are not acknowledged (§4.3)
                    self.release(Ok(None), now);
                } else {
                    self.state = State::WaitAck { repeated };
                    self.wait_answer(now);
                }
            }
            State::WaitAck { repeated } => match byte {
                ACK => {
                    let to_master = self.pending.is_some_and(|p| is_master(p.request.dst));
                    if to_master {
                        self.release(Ok(None), now);
                    } else {
                        self.state = State::Response(ResponseRx::new(false));
                        self.wait_answer(now);
                    }
                }
                NAK if !repeated => {
                    // repeat the whole command once (§7.4)
                    self.state = State::Sending {
                        pos: 0,
                        repeated: true,
                    };
                    if let Some(b) = self.command_byte(0) {
                        self.send(b, now);
                    }
                }
                NAK => self.release(Err(TxError::Nak), now),
                other => self.release(Err(TxError::InvalidAck(other)), now),
            },
            State::Response(mut rx) => match rx.push(byte) {
                RxStep::More => {
                    self.state = State::Response(rx);
                    self.wait_answer(now);
                }
                RxStep::Complete(ok) => {
                    self.state = State::SendingAck { ok, rx };
                    self.send(if ok { ACK } else { NAK }, now);
                }
                // not acknowledged at all (§5.8)
                RxStep::Invalid => self.release(Err(TxError::InvalidResponse), now),
            },
            State::SendingAck { ok, rx } => {
                if byte != if ok { ACK } else { NAK } {
                    self.finish(Err(TxError::Collision), true);
                } else if ok {
                    self.release(Ok(Some(rx.data)), now);
                } else if !rx.repeated {
                    // the slave repeats its response once (§7.4)
                    self.state = State::Response(ResponseRx::new(true));
                    self.wait_answer(now);
                } else {
                    self.release(Err(TxError::ResponseCrc), now);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
