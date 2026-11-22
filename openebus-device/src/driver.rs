//! The bus driver logic as a sans-IO state machine: decoding, the master,
//! API requests, settings and signal detection.
//!
//! The firmware feeds [`Input`]s (received bytes with timestamps, requests,
//! timer ticks, settings changes) and carries out the [`Output`]s.

use alloc::collections::VecDeque;
use alloc::string::ToString;

use ebus_protocol::symbols::SYN;
use ebus_protocol::{Action, DecodeError, Framer, Master, MasterConfig, SubmitError};
use openebus_api::{Config, ErrorCode, FromDevice, ResultMsg, TelegramMsg};

use crate::api::SendRequest;

/// Without `SYN` for this long, the bus has no signal.
pub const SIGNAL_TIMEOUT_US: u64 = 1_000_000;

/// Counters for the status page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DriverStats {
    pub bytes: u32,
    pub decoded: u32,
    /// Complete telegrams nobody acknowledged (absent destination).
    pub unanswered: u32,
    pub failed: u32,
    pub rx_errors: u32,
    pub sent_ok: u32,
    pub sent_failed: u32,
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
    /// Connect the TX pin (sending enabled).
    AttachTx,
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
        let mut driver = Self {
            master: Master::new(master_config(&config)),
            framer: Framer::new(),
            config,
            pending_config: None,
            current: None,
            last_syn: None,
            signal: false,
            tx_attached: false,
            stats: DriverStats::default(),
            out: VecDeque::new(),
        };
        driver.attach_tx_if_enabled();
        driver
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn stats(&self) -> DriverStats {
        self.stats
    }

    /// Whether an [`Input::Request`] can be processed now (one at a time).
    pub fn accepts_requests(&self) -> bool {
        self.master.is_idle()
    }

    /// Max time until the next [`Input::Tick`].
    pub fn wait_us(&self, now: u64) -> u64 {
        self.master
            .deadline()
            .map_or(SIGNAL_TIMEOUT_US, |d| d.saturating_sub(now))
            .min(SIGNAL_TIMEOUT_US)
    }

    /// Next output to carry out.
    pub fn poll(&mut self) -> Option<Output> {
        self.out.pop_front()
    }

    fn publish(&mut self, to: Option<u32>, msg: FromDevice) {
        self.out.push_back(Output::Publish { to, msg });
    }

    fn attach_tx_if_enabled(&mut self) {
        if self.config.tx_enabled && !self.tx_attached {
            self.tx_attached = true;
            self.out.push_back(Output::AttachTx);
        }
    }

    pub fn handle(&mut self, input: Input, now: u64) {
        match input {
            Input::Byte { byte, at } => {
                if byte == SYN {
                    self.last_syn = Some(at);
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
                let error = if !self.config.tx_enabled {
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
            Input::Tick => {
                self.master.on_timeout(now);
                let signal = self
                    .last_syn
                    .is_some_and(|t| now.saturating_sub(t) < SIGNAL_TIMEOUT_US);
                if signal != self.signal {
                    self.signal = signal;
                    log::info!("eBUS signal {}", if signal { "present" } else { "lost" });
                    self.publish(None, FromDevice::Status { signal });
                }
            }
            Input::ConfigChanged(config) => self.pending_config = Some(config),
        }

        // settings change only between requests
        if self.master.is_idle()
            && let Some(config) = self.pending_config.take()
        {
            self.config = config;
            let _ = self.master.set_config(master_config(&config));
            self.attach_tx_if_enabled();
        }

        while let Some(action) = self.master.poll_action() {
            match action {
                Action::ArmArbitration(address) => self.out.push_back(Output::Arm(address)),
                Action::CancelArbitration => self.out.push_back(Output::Cancel),
                Action::Send(byte) => self.out.push_back(Output::Send(byte)),
                Action::Done(result) => {
                    self.out.push_back(Output::LedTx(false));
                    match result {
                        Ok(_) => self.stats.sent_ok += 1,
                        Err(_) => self.stats.sent_failed += 1,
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
                log::warn!("{err}");
                self.publish(
                    None,
                    FromDevice::BusError {
                        ts,
                        error: err.to_string(),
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
