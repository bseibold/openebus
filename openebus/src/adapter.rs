//! The hardware-independent interface to an eBUS adapter.
//!
//! [`Adapter`] is what applications program against: a stream of [`Event`]s
//! (telegrams seen on the bus, errors, signal changes) and, if the adapter
//! supports it, sending of requests. [`crate::Client`] implements it for
//! openebus devices; other implementations can live in other crates, e.g. for
//! adapters that deliver the raw bus bytes ([`RawDecoder`] turns those into
//! events) or for recorded traffic.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::SystemTime;

use ebus_protocol::{DecodeError, Framer, Request};

use crate::{Config, Error};

/// A boxed future, so that [`Adapter`] can be used as a trait object.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A source of bus events, possibly able to send.
pub trait Adapter: Send {
    /// Human-readable description of the adapter, for logs.
    fn describe(&self) -> String;

    /// The next event. `Err(Error::Closed)` when the adapter's connection or
    /// data ended; other errors when it failed. After an error, no further
    /// events follow; reconnecting means creating a new adapter.
    fn next_event(&mut self) -> BoxFuture<'_, Result<Event, Error>>;

    /// Sends `request` from the adapter's own address. Returns the slave
    /// response for master-slave telegrams, `None` for the others.
    ///
    /// The default implementation returns [`Error::Unsupported`].
    fn send(&mut self, request: Request) -> BoxFuture<'_, Result<Option<Vec<u8>>, Error>> {
        let _ = request;
        Box::pin(async { Err(Error::Unsupported) })
    }
}

impl<A: Adapter + ?Sized> Adapter for Box<A> {
    fn describe(&self) -> String {
        (**self).describe()
    }

    fn next_event(&mut self) -> BoxFuture<'_, Result<Event, Error>> {
        (**self).next_event()
    }

    fn send(&mut self, request: Request) -> BoxFuture<'_, Result<Option<Vec<u8>>, Error>> {
        (**self).send(request)
    }
}

/// A telegram seen on the bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Telegram {
    /// When the telegram was seen (wall clock of the host for live adapters,
    /// the recorded time for recorded traffic).
    pub time: SystemTime,
    pub src: u8,
    pub dst: u8,
    pub pb: u8,
    pub sb: u8,
    pub data: Vec<u8>,
    /// Response data (master-slave telegrams; also accepted from a master
    /// that answers like a slave).
    pub response: Option<Vec<u8>>,
    /// Nobody acknowledged the command (the destination is absent).
    pub unanswered: bool,
    /// The receiver rejected the command (NAK, not repeated).
    pub rejected: bool,
}

impl Telegram {
    /// Converts a telegram decoded by [`ebus_protocol`].
    pub fn from_decoded(telegram: &ebus_protocol::Telegram, time: SystemTime) -> Self {
        Self {
            time,
            src: telegram.src,
            dst: telegram.dst,
            pb: telegram.pb,
            sb: telegram.sb,
            data: telegram.data.as_slice().to_vec(),
            response: telegram.response.map(|r| r.as_slice().to_vec()),
            unanswered: telegram.unanswered,
            rejected: telegram.rejected,
        }
    }
}

/// Hex format `QQZZPBSBNNDD.. / NNDD..`.
impl fmt::Display for Telegram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hex = |f: &mut fmt::Formatter<'_>, bytes: &[u8]| {
            bytes.iter().try_for_each(|b| write!(f, "{b:02x}"))
        };
        hex(
            f,
            &[self.src, self.dst, self.pb, self.sb, self.data.len() as u8],
        )?;
        hex(f, &self.data)?;
        if let Some(response) = &self.response {
            write!(f, " / ")?;
            hex(f, &[response.len() as u8])?;
            hex(f, response)?;
        }
        Ok(())
    }
}

/// Everything an adapter reports besides replies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Telegram(Telegram),
    /// Bytes on the bus that did not form a valid telegram.
    BusError {
        time: SystemTime,
        error: String,
    },
    /// Bus signal present or lost.
    Signal(bool),
    /// Settings of an openebus device changed (by any client).
    Config(Config),
    /// The connection to the device ended. Only seen on
    /// [`crate::Client::events`]; [`Adapter::next_event`] returns
    /// `Err(Error::Closed)` instead.
    Disconnected,
}

/// Turns the raw byte stream of a bus into [`Event`]s, for adapters that
/// forward every received byte.
#[derive(Default)]
pub struct RawDecoder {
    framer: Framer,
}

impl RawDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one byte received at `time`. Returns an event when a `SYN`
    /// completed a telegram or an invalid frame. Single bytes between two
    /// `SYN`s (arbitration attempts without a telegram) are not reported.
    pub fn push(&mut self, byte: u8, time: SystemTime) -> Option<Event> {
        match self.framer.push(byte)? {
            Ok(telegram) => Some(Event::Telegram(Telegram::from_decoded(&telegram, time))),
            Err(DecodeError::ArbitrationOnly(_)) => None,
            Err(error) => Some(Event::BusError {
                time,
                error: error.to_string(),
            }),
        }
    }

    /// Forgets any partial frame, e.g. after a receive error of the adapter.
    pub fn reset(&mut self) {
        self.framer.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use ebus_protocol::crc::calc_unescaped;

    /// Raw bus bytes of a master-slave telegram (no bytes needing escaping).
    fn master_slave(command: &[u8], response: &[u8]) -> Vec<u8> {
        let mut raw = command.to_vec();
        raw.push(calc_unescaped(command));
        raw.push(0x00); // ACK of the slave
        raw.extend_from_slice(response);
        raw.push(calc_unescaped(response));
        raw.push(0x00); // ACK of the master
        raw.push(0xaa);
        raw
    }

    #[test]
    fn raw_decoder_reports_telegrams_and_errors() {
        let t = SystemTime::UNIX_EPOCH;
        let mut decoder = RawDecoder::new();
        let mut events = Vec::new();
        let mut feed = |decoder: &mut RawDecoder, bytes: &[u8]| {
            events.extend(bytes.iter().filter_map(|&b| decoder.push(b, t)));
        };

        feed(&mut decoder, &[0x12, 0xaa]); // tail of a missed telegram
        feed(
            &mut decoder,
            &master_slave(
                &[0x30, 0x08, 0x50, 0x22, 0x03, 0xcc, 0x0c, 0x00],
                &[0x02, 0x17, 0x00],
            ),
        );
        feed(&mut decoder, &[0x31, 0xaa]); // arbitration only: no event
        feed(&mut decoder, &[0x10, 0xfe, 0x07, 0x00, 0x00, 0x00, 0xaa]); // wrong CRC

        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(
            events[0],
            Event::Telegram(Telegram {
                time: t,
                src: 0x30,
                dst: 0x08,
                pb: 0x50,
                sb: 0x22,
                data: vec![0xcc, 0x0c, 0x00],
                response: Some(vec![0x17, 0x00]),
                unanswered: false,
                rejected: false,
            })
        );
        assert!(
            matches!(events[1], Event::BusError { .. }),
            "{:?}",
            events[1]
        );
    }
}
