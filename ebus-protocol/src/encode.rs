//! Building telegrams for sending (§4, §5).

use core::fmt;

use crate::crc;
use crate::symbols::{ESC, MAX_DATA_LEN, SYN, is_valid_address};
use crate::telegram::Payload;

/// A request to send: destination, command and data. The source is the
/// sender's own master address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// Destination address `ZZ` (slave, master, or broadcast).
    pub dst: u8,
    /// Primary command `PB`.
    pub pb: u8,
    /// Secondary command `SB`.
    pub sb: u8,
    /// Data bytes `DB1..DBn`.
    pub data: Payload,
}

/// Why a [`Request`] cannot be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestError {
    /// The destination is `SYN` or `ESC`.
    InvalidDestination(u8),
    /// More than 16 data bytes (§5.6).
    DataTooLong(usize),
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDestination(a) => write!(f, "invalid destination address {a:02x}"),
            Self::DataTooLong(n) => write!(f, "{n} data bytes exceed 16"),
        }
    }
}

impl core::error::Error for RequestError {}

impl Request {
    /// Builds and validates a request.
    pub fn new(dst: u8, pb: u8, sb: u8, data: &[u8]) -> Result<Self, RequestError> {
        if !is_valid_address(dst) {
            return Err(RequestError::InvalidDestination(dst));
        }
        if data.len() > MAX_DATA_LEN {
            return Err(RequestError::DataTooLong(data.len()));
        }
        let mut payload = Payload::default();
        for &b in data {
            payload.push(b);
        }
        Ok(Self {
            dst,
            pb,
            sb,
            data: payload,
        })
    }
}

/// Longest escaped part: (5 header bytes + 16 data bytes + CRC) × 2.
pub const MAX_ENCODED_LEN: usize = 2 * (5 + MAX_DATA_LEN + 1);

/// An escaped byte sequence including its CRC, as sent on the bus.
#[derive(Clone, Copy)]
pub struct Encoded {
    buf: [u8; MAX_ENCODED_LEN],
    len: usize,
}

impl Encoded {
    fn new() -> Self {
        Self {
            buf: [0; MAX_ENCODED_LEN],
            len: 0,
        }
    }

    fn push_escaped(&mut self, byte: u8) {
        let escaped: &[u8] = match byte {
            ESC => &[ESC, 0x00],
            SYN => &[ESC, 0x01],
            _ => core::slice::from_ref(&byte),
        };
        for &b in escaped {
            self.buf[self.len] = b;
            self.len += 1;
        }
    }

    /// Escapes `part` and appends its CRC (§5.1, §5.7).
    fn from_part(part: impl IntoIterator<Item = u8>) -> Self {
        let mut out = Self::new();
        for b in part {
            out.push_escaped(b);
        }
        let crc = crc::calc_raw(out.as_slice());
        out.push_escaped(crc);
        out
    }

    /// The raw bytes.
    pub fn as_slice(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl fmt::Debug for Encoded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Encoded(")?;
        self.as_slice()
            .iter()
            .try_for_each(|b| write!(f, "{b:02x}"))?;
        write!(f, ")")
    }
}

/// The master part `QQ ZZ PB SB NN DB1..DBn CRC`, escaped.
pub fn encode_command(src: u8, request: &Request) -> Encoded {
    let header = [
        src,
        request.dst,
        request.pb,
        request.sb,
        request.data.len() as u8,
    ];
    Encoded::from_part(
        header
            .into_iter()
            .chain(request.data.as_slice().iter().copied()),
    )
}

/// A slave response `NN DB1..DBn CRC`, escaped.
pub fn encode_response(data: &Payload) -> Encoded {
    Encoded::from_part(core::iter::once(data.len() as u8).chain(data.as_slice().iter().copied()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::symbols::ACK;
    use crate::telegram::{TelegramKind, decode_frame};

    #[test]
    fn request_validation() {
        assert!(Request::new(0x08, 0x07, 0x04, &[]).is_ok());
        assert_eq!(
            Request::new(SYN, 0x07, 0x04, &[]),
            Err(RequestError::InvalidDestination(SYN))
        );
        assert_eq!(
            Request::new(0x08, 0x07, 0x04, &[0; 17]),
            Err(RequestError::DataTooLong(17))
        );
    }

    #[test]
    fn command_round_trip_with_escapes() {
        let request = Request::new(0xfe, 0x07, 0x00, &[0xa9, 0x15, 0xaa]).unwrap();
        let encoded = encode_command(0x10, &request);
        assert_eq!(
            &encoded.as_slice()[..10],
            &[0x10, 0xfe, 0x07, 0x00, 0x03, 0xa9, 0x00, 0x15, 0xa9, 0x01]
        );
        let telegram = decode_frame(encoded.as_slice()).unwrap();
        assert_eq!(telegram.kind(), TelegramKind::Broadcast);
        assert_eq!(telegram.data.as_slice(), &[0xa9, 0x15, 0xaa]);
    }

    #[test]
    fn master_slave_round_trip() {
        let request = Request::new(0x08, 0xb5, 0x09, &[0x0d]).unwrap();
        let response = Payload::try_from(&[0x34, 0x12][..]).unwrap();
        let mut raw = [0u8; 2 * MAX_ENCODED_LEN + 2];
        let mut len = 0;
        for part in [
            encode_command(0x31, &request).as_slice(),
            &[ACK],
            encode_response(&response).as_slice(),
            &[ACK],
        ] {
            raw[len..len + part.len()].copy_from_slice(part);
            len += part.len();
        }
        let telegram = decode_frame(&raw[..len]).unwrap();
        assert_eq!(telegram.response.unwrap().as_slice(), &[0x34, 0x12]);
    }

    #[test]
    fn longest_part_fits() {
        let request = Request::new(0xaa ^ 0x01, SYN, ESC, &[SYN; 16]).unwrap();
        let encoded = encode_command(0xff, &request);
        assert!(encoded.as_slice().len() <= MAX_ENCODED_LEN);
    }
}
