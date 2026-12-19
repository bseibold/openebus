//! The bus driver logic as a sans-IO state machine: decoding, the master,
//! API requests, settings and signal detection.
//!
//! The firmware feeds [`Input`]s (received bytes with timestamps, requests,
//! timer ticks, settings changes) and carries out the [`Output`]s.

use alloc::collections::VecDeque;
use alloc::string::ToString;

use ebus_protocol::symbols::SYN;
use ebus_protocol::{
    Action, ArbitrationRounds, DecodeError, Framer, Master, MasterConfig, SubmitError, TxError,
};
use openebus_api::{Config, ErrorCode, FromDevice, Hex, ResultMsg, TelegramMsg};

use crate::api::SendRequest;

/// Without `SYN` for this long, the bus has no signal.
pub const SIGNAL_TIMEOUT_US: u64 = 1_000_000;

/// After connecting the TX pin, a `SYN` must arrive within this time (longer
/// than the longest telegram), else the pin holds the bus down (wrong
/// polarity, faulty transmitter) and sending is switched off again.
pub const TX_CHECK_US: u64 = 500_000;
/// A `SYN` counts for the check only this long after connecting the pin (one
/// already on its way does not prove anything).
const TX_CHECK_MIN_US: u64 = 10_000;
/// The bus signal counts as present (and the TX pin is connected) only when
/// stable: this many `SYN`s within [`STABLE_WINDOW_US`] (not a bouncing
/// contact or noise). Some SYN generators send a `SYN` only every ~90 ms
/// (9..13 per second seen), so this stays well below that.
pub const STABLE_SYNS: usize = 5;
pub const STABLE_WINDOW_US: u64 = 1_000_000;

/// Counters for the status page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DriverStats {
    pub bytes: u32,
    pub decoded: u32,
    /// Complete telegrams nobody acknowledged (absent destination).
    pub unanswered: u32,
    /// Complete telegrams the receiver rejected (NAK, not repeated).
    pub rejected: u32,
    pub failed: u32,
    pub rx_errors: u32,
    pub sent_ok: u32,
    pub sent_failed: u32,
    /// Why the failed sends failed.
    pub send_failures: SendFailures,
    /// Lost arbitration rounds, retried ones included.
    pub arbitration_rounds: ArbitrationRounds,
    /// Bus signal present (stable `SYN`s, see [`STABLE_SYNS`]).
    pub signal: bool,
}

impl DriverStats {
    /// All counters 0 (for statics).
    pub const ZERO: Self = Self {
        bytes: 0,
        decoded: 0,
        unanswered: 0,
        rejected: 0,
        failed: 0,
        rx_errors: 0,
        sent_ok: 0,
        sent_failed: 0,
        send_failures: SendFailures::ZERO,
        arbitration_rounds: ArbitrationRounds { lost: 0, unseen: 0 },
        signal: false,
    };
}

/// Failed sends by reason (the final error of each request, after retries).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct SendFailures {
    pub arbitration_lost: u32,
    pub access_timeout: u32,
    pub collision: u32,
    pub echo_timeout: u32,
    pub no_ack: u32,
    pub nak: u32,
    pub invalid_ack: u32,
    pub no_response: u32,
    pub invalid_response: u32,
    pub response_crc: u32,
}

impl SendFailures {
    pub const ZERO: Self = Self {
        arbitration_lost: 0,
        access_timeout: 0,
        collision: 0,
        echo_timeout: 0,
        no_ack: 0,
        nak: 0,
        invalid_ack: 0,
        no_response: 0,
        invalid_response: 0,
        response_crc: 0,
    };

    pub fn count(&mut self, error: TxError) {
        let n = match error {
            TxError::ArbitrationLost => &mut self.arbitration_lost,
            TxError::AccessTimeout => &mut self.access_timeout,
            TxError::Collision => &mut self.collision,
            TxError::EchoTimeout => &mut self.echo_timeout,
            TxError::NoAck => &mut self.no_ack,
            TxError::Nak => &mut self.nak,
            TxError::InvalidAck(_) => &mut self.invalid_ack,
            TxError::NoResponse => &mut self.no_response,
            TxError::InvalidResponse => &mut self.invalid_response,
            TxError::ResponseCrc => &mut self.response_crc,
        };
        *n = n.wrapping_add(1);
    }

    /// The non-zero counts as `name count` pairs, e.g. `no response 3`.
    pub fn summary(&self) -> alloc::string::String {
        let mut s = alloc::string::String::new();
        for (name, n) in [
            ("arbitration lost", self.arbitration_lost),
            ("no bus access", self.access_timeout),
            ("collision", self.collision),
            ("no echo", self.echo_timeout),
            ("no acknowledge", self.no_ack),
            ("NAK", self.nak),
            ("invalid acknowledge", self.invalid_ack),
            ("no response", self.no_response),
            ("invalid response", self.invalid_response),
            ("response CRC", self.response_crc),
        ] {
            if n > 0 {
                if !s.is_empty() {
                    s.push_str(", ");
                }
                let _ = core::fmt::Write::write_fmt(&mut s, format_args!("{name} {n}"));
            }
        }
        s
    }
}

/// Events for the driver. Times are microseconds of one monotonic clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// A byte was received at `at`.
    Byte { byte: u8, at: u64 },
    /// The interrupt sent the armed arbitration address.
    ArbitrationSent { at: u64 },
    /// A UART receive error.
    RxError,
    /// A request from an API connection (only while [`Driver::accepts_requests`]).
    Request(SendRequest),
    /// Periodic wakeup (at the latest after [`Driver::wait_us`]).
    Tick,
    /// The settings changed.
    ConfigChanged(Config),
}

/// What the firmware has to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// Send this address at the next `SYN` (see `ebus_protocol::master`).
    Arm(u8),
    /// Disarm.
    Cancel,
    /// Send a byte now.
    Send(u8),
    /// Connect the TX pin (sending enabled, bus signal present).
    AttachTx,
    /// The bus still works with the TX pin connected: sending may be saved
    /// as enabled.
    TxConfirmed,
    /// No `SYN` since the TX pin was connected: sending is switched off
    /// (`config().tx_enabled` is false); the pin must be released (restart).
    TxFailed,
    /// Receive LED on/off.
    LedRx(bool),
    /// Transmit LED on/off (a request is in progress).
    LedTx(bool),
    /// A message for one API connection (`to`) or all.
    Publish { to: Option<u32>, msg: FromDevice },
}

pub struct Driver {
    master: Master,
    framer: Framer,
    config: Config,
    pending_config: Option<Config>,
    /// `(conn, id)` of the request in progress.
    current: Option<(u32, u32)>,
    last_syn: Option<u64>,
    signal: bool,
    tx_attached: bool,
    /// Since when the TX pin is connected and not yet confirmed.
    tx_check: Option<u64>,
    /// The check failed: sending stays off until the restart.
    tx_failed: bool,
    /// The board says the TX pin must not be used (see [`Driver::without_tx`]).
    tx_unavailable: bool,
    /// Times of the last [`STABLE_SYNS`] `SYN`s (ring).
    recent_syns: [u64; STABLE_SYNS],
    syn_count: usize,
    stats: DriverStats,
    out: VecDeque<Output>,
}

fn master_config(config: &Config) -> MasterConfig {
    MasterConfig {
        address: config.address.0,
        lockout: config.lockout,
        arbitration_retries: config.retries,
        ..Default::default()
    }
}

impl Driver {
    pub fn new(config: Config) -> Self {
        Self {
            master: Master::new(master_config(&config)),
            framer: Framer::new(),
            config,
            pending_config: None,
            current: None,
            last_syn: None,
            signal: false,
            tx_attached: false,
            tx_check: None,
            tx_failed: false,
            tx_unavailable: false,
            recent_syns: [0; STABLE_SYNS],
            syn_count: 0,
            stats: DriverStats::default(),
            out: VecDeque::new(),
        }
    }

    /// A driver that never connects the TX pin (the board's TX line does not
    /// rest at the level the board file expects).
    pub fn without_tx(config: Config) -> Self {
        let mut driver = Self::new(config);
        driver.tx_unavailable = true;
        driver
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn stats(&self) -> DriverStats {
        DriverStats {
            signal: self.signal,
            arbitration_rounds: self.master.arbitration_rounds(),
            ..self.stats
        }
    }

    /// Whether sending works now: enabled, TX pin connected and confirmed.
    pub fn can_send(&self) -> bool {
        self.config.tx_enabled && self.tx_attached && self.tx_check.is_none()
    }

    /// Whether an [`Input::Request`] can be processed now (one at a time).
    pub fn accepts_requests(&self) -> bool {
        self.master.is_idle()
    }

    /// Max time until the next [`Input::Tick`].
    pub fn wait_us(&self, now: u64) -> u64 {
        let check = self.tx_check.map_or(SIGNAL_TIMEOUT_US, |since| {
            (since + TX_CHECK_US).saturating_sub(now)
        });
        self.master
            .deadline()
            .map_or(SIGNAL_TIMEOUT_US, |d| d.saturating_sub(now))
            .min(SIGNAL_TIMEOUT_US)
            .min(check)
    }

    /// Next output to carry out.
    pub fn poll(&mut self) -> Option<Output> {
        self.out.pop_front()
    }

    fn publish(&mut self, to: Option<u32>, msg: FromDevice) {
        self.out.push_back(Output::Publish { to, msg });
    }

    /// Connects the TX pin once sending is enabled and the bus has a signal
    /// (without one, the check below could not tell anything), and checks
    /// that the bus keeps working.
    fn update_tx(&mut self, now: u64) {
        if self.config.tx_enabled && !self.tx_attached && self.stable_signal(now) {
            if self.tx_unavailable {
                if !self.tx_failed {
                    self.tx_failed = true;
                    log::error!("eBUS TX unavailable on this board: sending stays off");
                }
                return;
            }
            self.tx_attached = true;
            self.tx_check = Some(now);
            log::info!("eBUS TX pin connected, checking the bus");
            self.out.push_back(Output::AttachTx);
        }
        if let Some(since) = self.tx_check
            && now.saturating_sub(since) >= TX_CHECK_US
        {
            self.tx_check = None;
            self.tx_failed = true;
            self.config.tx_enabled = false;
            log::error!(
                "eBUS: no SYN since the TX pin was connected (bus held down? wrong TX polarity?): sending switched off"
            );
            self.out.push_back(Output::TxFailed);
        }
    }

    /// Signal present once SYNs are stable (not noise or a bouncing plug),
    /// lost after [`SIGNAL_TIMEOUT_US`] without any. Checked after every input
    /// (ticks only come when nothing else happens).
    fn update_signal(&mut self, now: u64) {
        let signal = if self.signal {
            self.last_syn
                .is_some_and(|t| now.saturating_sub(t) < SIGNAL_TIMEOUT_US)
        } else {
            self.stable_signal(now)
        };
        if signal != self.signal {
            self.signal = signal;
            log::info!("eBUS signal {}", if signal { "present" } else { "lost" });
            self.publish(None, FromDevice::Status { signal });
        }
    }

    /// At least [`STABLE_SYNS`] `SYN`s within [`STABLE_WINDOW_US`] up to now.
    fn stable_signal(&self, now: u64) -> bool {
        if self.syn_count < STABLE_SYNS {
            return false;
        }
        // the oldest of the last STABLE_SYNS
        let oldest = self.recent_syns[self.syn_count % STABLE_SYNS];
        now.saturating_sub(oldest) <= STABLE_WINDOW_US
    }

    pub fn handle(&mut self, input: Input, now: u64) {
        match input {
            Input::Byte { byte, at } => {
                if byte == SYN {
                    self.last_syn = Some(at);
                    self.recent_syns[self.syn_count % STABLE_SYNS] = at;
                    self.syn_count += 1;
                    if let Some(since) = self.tx_check
                        && at >= since + TX_CHECK_MIN_US
                    {
                        self.tx_check = None;
                        log::info!("eBUS works with the TX pin connected");
                        self.out.push_back(Output::TxConfirmed);
                    }
                }
                self.out.push_back(Output::LedRx(byte != SYN));
                self.decode(byte, at);
                self.master.on_byte(byte, at);
            }
            Input::ArbitrationSent { at } => self.master.on_arbitration_started(at),
            Input::RxError => {
                self.stats.rx_errors += 1;
                self.framer.reset();
            }
            Input::Request(SendRequest { conn, id, request }) => {
                let error = if !self.can_send() {
                    Some(ErrorCode::TxDisabled)
                } else {
                    match self.master.submit(request, now) {
                        Ok(()) => {
                            self.current = Some((conn, id));
                            self.out.push_back(Output::LedTx(true));
                            None
                        }
                        Err(SubmitError::OwnAddress) => Some(ErrorCode::OwnAddress),
                        Err(SubmitError::Busy) => Some(ErrorCode::QueueFull),
                    }
                };
                if let Some(error) = error {
                    self.publish(Some(conn), FromDevice::Result(ResultMsg::err(id, error)));
                }
            }
            Input::Tick => self.master.on_timeout(now),
            Input::ConfigChanged(config) => self.pending_config = Some(config),
        }

        // settings change only between requests
        if self.master.is_idle()
            && let Some(config) = self.pending_config.take()
        {
            self.config = config;
            // a failed TX check stays failed until the restart
            if self.tx_failed {
                self.config.tx_enabled = false;
            }
            let _ = self.master.set_config(master_config(&config));
        }
        self.update_signal(now);
        self.update_tx(now);

        while let Some(action) = self.master.poll_action() {
            match action {
                Action::ArmArbitration(address) => self.out.push_back(Output::Arm(address)),
                Action::CancelArbitration => self.out.push_back(Output::Cancel),
                Action::Send(byte) => self.out.push_back(Output::Send(byte)),
                Action::Done(result) => {
                    self.out.push_back(Output::LedTx(false));
                    match result {
                        Ok(_) => self.stats.sent_ok += 1,
                        Err(e) => {
                            self.stats.sent_failed += 1;
                            self.stats.send_failures.count(e);
                        }
                    }
                    let Some((conn, id)) = self.current.take() else {
                        continue;
                    };
                    let msg = match result {
                        Ok(response) => ResultMsg::ok(id, response.as_ref()),
                        Err(e) => {
                            log::info!("send failed: {e}");
                            ResultMsg::err(id, e.into())
                        }
                    };
                    self.publish(Some(conn), FromDevice::Result(msg));
                }
            }
        }
    }

    /// Passive decoding of all bus traffic (own telegrams included).
    fn decode(&mut self, byte: u8, at: u64) {
        self.stats.bytes = self.stats.bytes.wrapping_add(1);
        let ts = at / 1000;
        match self.framer.push(byte) {
            None => {}
            Some(Ok(telegram)) => {
                if telegram.unanswered {
                    self.stats.unanswered += 1;
                    log::info!("{:?} {telegram} (unanswered)", telegram.kind());
                } else if telegram.rejected {
                    self.stats.rejected += 1;
                    log::info!("{:?} {telegram} (rejected)", telegram.kind());
                } else {
                    self.stats.decoded += 1;
                    log::info!("{:?} {telegram}", telegram.kind());
                }
                self.publish(None, FromDevice::Telegram(TelegramMsg::new(&telegram, ts)));
            }
            Some(Err(DecodeError::ArbitrationOnly(addr))) => {
                log::debug!("arbitration only: {addr:02x}")
            }
            Some(Err(err)) => {
                self.stats.failed += 1;
                let raw = self.framer.last_frame().to_vec();
                log::warn!("{err}: {}", Hex(raw.clone()));
                self.publish(
                    None,
                    FromDevice::BusError {
                        ts,
                        error: err.to_string(),
                        raw: Some(Hex(raw)),
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests;

/// Limits a repeated warning to one log line per `interval_us`, counting the
/// occurrences in between.
#[derive(Debug, Default)]
pub struct WarnLimiter {
    last_us: Option<u64>,
    suppressed: u32,
}

impl WarnLimiter {
    /// Records one occurrence at `now_us`; returns `Some(n)` when it should
    /// be logged now, `n` being the occurrences since the last log line
    /// (this one included).
    pub fn hit(&mut self, now_us: u64, interval_us: u64) -> Option<u32> {
        self.suppressed += 1;
        match self.last_us {
            Some(last) if now_us.saturating_sub(last) < interval_us => None,
            _ => {
                self.last_us = Some(now_us);
                Some(core::mem::take(&mut self.suppressed))
            }
        }
    }
}

#[cfg(test)]
mod limiter_tests {
    use super::WarnLimiter;

    #[test]
    fn one_line_per_interval() {
        let mut l = WarnLimiter::default();
        assert_eq!(l.hit(0, 10), Some(1));
        assert_eq!(l.hit(3, 10), None);
        assert_eq!(l.hit(9, 10), None);
        // the next line reports the two suppressed ones and this one
        assert_eq!(l.hit(10, 10), Some(3));
        assert_eq!(l.hit(25, 10), Some(1));
    }
}
