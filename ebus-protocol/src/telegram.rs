//! Decoding of complete telegrams as seen by a passive listener (§4, §5, §7).
//!
//! Every telegram on the bus is terminated by `SYN`, and `SYN` never occurs
//! inside a telegram (it is escaped, §5.1). A passive listener can therefore
//! cut the byte stream at each `SYN` (see [`crate::Framer`]) and decode the raw
//! bytes in between with [`decode_frame`].

use core::fmt;

use crate::crc;
use crate::symbols::{ACK, BROADCAST, ESC, MAX_DATA_LEN, NAK, SYN, is_master, is_valid_address};

/// Up to 16 data bytes of one telegram part (§5.6).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Payload {
    len: u8,
    buf: [u8; MAX_DATA_LEN],
}

impl Payload {
    /// The data bytes.
    pub fn as_slice(&self) -> &[u8] {
        &self.buf[..self.len as usize]
    }

    /// Number of data bytes.
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// Whether there are no data bytes.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Appends a byte; returns `false` if the payload is already full.
    pub(crate) fn push(&mut self, byte: u8) -> bool {
        if self.len() == MAX_DATA_LEN {
            return false;
        }
        self.buf[self.len()] = byte;
        self.len += 1;
        true
    }
}

impl TryFrom<&[u8]> for Payload {
    type Error = DecodeError;

    fn try_from(data: &[u8]) -> Result<Self, Self::Error> {
        if data.len() > MAX_DATA_LEN {
            return Err(DecodeError::DataTooLong(data.len() as u8));
        }
        let mut payload = Payload {
            len: data.len() as u8,
            ..Default::default()
        };
        payload.buf[..data.len()].copy_from_slice(data);
        Ok(payload)
    }
}

impl fmt::Debug for Payload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Payload(")?;
        write_hex(f, self.as_slice())?;
        write!(f, ")")
    }
}

/// The kind of telegram, derived from the destination address (§4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelegramKind {
    /// To all participants, not acknowledged (§4.3).
    Broadcast,
    /// To another master, acknowledged, no response data (§4.1).
    MasterMaster,
    /// To a slave, acknowledged, with response data (§4.2).
    MasterSlave,
}

/// A successfully decoded telegram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Telegram {
    /// Source (master) address `QQ`.
    pub src: u8,
    /// Destination address `ZZ`.
    pub dst: u8,
    /// Primary command `PB`.
    pub pb: u8,
    /// Secondary command `SB`.
    pub sb: u8,
    /// Master data bytes.
    pub data: Payload,
    /// Slave response data (only for [`TelegramKind::MasterSlave`]).
    pub response: Option<Payload>,
    /// The command was NAKed once and repeated (§7.4).
    pub command_repeated: bool,
    /// The response was NAKed once and repeated (§7.4).
    pub response_repeated: bool,
    /// The command was complete (CRC correct) but nobody acknowledged it:
    /// the frame ended where the `ACK` was due, usually because no device has
    /// the destination address. The sender typically repeats it a few times.
    pub unanswered: bool,
    /// The command was complete (CRC correct) but the receiver answered NAK
    /// and the sender did not repeat it in the same telegram (or the repeat
    /// was NAKed too): the receiver rejects it, e.g. an unsupported write.
    pub rejected: bool,
}

impl Telegram {
    /// The kind of telegram.
    pub fn kind(&self) -> TelegramKind {
        if self.dst == BROADCAST {
            TelegramKind::Broadcast
        } else if is_master(self.dst) {
            TelegramKind::MasterMaster
        } else {
            TelegramKind::MasterSlave
        }
    }
}

/// Hex format `QQZZPBSBNNDD.. / NNDD..` (unescaped, without CRC and ACK).
impl fmt::Display for Telegram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex(
            f,
            &[self.src, self.dst, self.pb, self.sb, self.data.len() as u8],
        )?;
        write_hex(f, self.data.as_slice())?;
        if let Some(response) = &self.response {
            write!(f, " / ")?;
            write_hex(f, &[response.len() as u8])?;
            write_hex(f, response.as_slice())?;
        }
        Ok(())
    }
}

fn write_hex(f: &mut fmt::Formatter<'_>, bytes: &[u8]) -> fmt::Result {
    bytes.iter().try_for_each(|b| write!(f, "{b:02x}"))
}

/// Reasons why the bytes between two `SYN`s are not a valid telegram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    /// A single byte between two `SYN`s: an arbitration attempt without a
    /// telegram, e.g. a collision resolved in a second round (§6.2.2.2).
    ArbitrationOnly(u8),
    /// The frame ended before the telegram was complete.
    Truncated,
    /// `ESC` followed by something other than `0x00`/`0x01` (§5.1).
    InvalidEscape,
    /// The source address is not a master address.
    InvalidSource(u8),
    /// The destination address is `SYN` or `ESC`.
    InvalidDestination(u8),
    /// The length byte exceeds 16 (§5.6).
    DataTooLong(u8),
    /// Acknowledge byte neither `ACK` nor `NAK`.
    InvalidAck(u8),
    /// The command CRC did not match (and the receiver did not ask for a repeat).
    CommandCrc { calculated: u8, received: u8 },
    /// The response CRC did not match (and the master did not ask for a repeat).
    ResponseCrc { calculated: u8, received: u8 },
    /// The command was NAKed twice (§7.4).
    CommandNak,
    /// The response was NAKed twice (§7.4).
    ResponseNak,
    /// Unexpected bytes after a complete telegram.
    TrailingBytes(usize),
    /// More bytes between two `SYN`s than any valid telegram can have.
    FrameTooLong,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ArbitrationOnly(addr) => write!(f, "arbitration only ({addr:02x})"),
            Self::Truncated => write!(f, "truncated telegram"),
            Self::InvalidEscape => write!(f, "invalid escape sequence"),
            Self::InvalidSource(a) => write!(f, "invalid source address {a:02x}"),
            Self::InvalidDestination(a) => write!(f, "invalid destination address {a:02x}"),
            Self::DataTooLong(n) => write!(f, "data length {n} exceeds 16"),
            Self::InvalidAck(b) => write!(f, "invalid acknowledge {b:02x}"),
            Self::CommandCrc {
                calculated,
                received,
            } => {
                write!(
                    f,
                    "command CRC mismatch (calculated {calculated:02x}, received {received:02x})"
                )
            }
            Self::ResponseCrc {
                calculated,
                received,
            } => {
                write!(
                    f,
                    "response CRC mismatch (calculated {calculated:02x}, received {received:02x})"
                )
            }
            Self::CommandNak => write!(f, "command NAKed twice"),
            Self::ResponseNak => write!(f, "response NAKed twice"),
            Self::TrailingBytes(n) => write!(f, "{n} trailing byte(s)"),
            Self::FrameTooLong => write!(f, "frame too long"),
        }
    }
}

impl core::error::Error for DecodeError {}

/// Reads logical bytes from the raw (escaped) frame while tracking the CRC.
struct Cursor<'a> {
    raw: &'a [u8],
    pos: usize,
    crc: u8,
}

impl<'a> Cursor<'a> {
    fn raw_byte(&mut self) -> Result<u8, DecodeError> {
        let byte = *self.raw.get(self.pos).ok_or(DecodeError::Truncated)?;
        self.pos += 1;
        Ok(byte)
    }

    /// Next logical byte; feeds the raw byte(s) into the CRC if `with_crc`.
    fn symbol(&mut self, with_crc: bool) -> Result<u8, DecodeError> {
        let byte = self.raw_byte()?;
        if with_crc {
            self.crc = crc::update(self.crc, byte);
        }
        if byte != ESC {
            return Ok(byte);
        }
        let code = self.raw_byte()?;
        if with_crc {
            self.crc = crc::update(self.crc, code);
        }
        match code {
            0x00 => Ok(ESC),
            0x01 => Ok(SYN),
            _ => Err(DecodeError::InvalidEscape),
        }
    }

    /// Next logical byte, included in the CRC.
    fn data(&mut self) -> Result<u8, DecodeError> {
        self.symbol(true)
    }

    fn payload(&mut self, len: u8) -> Result<Payload, DecodeError> {
        if len as usize > MAX_DATA_LEN {
            return Err(DecodeError::DataTooLong(len));
        }
        let mut payload = Payload {
            len,
            ..Default::default()
        };
        for slot in &mut payload.buf[..len as usize] {
            *slot = self.data()?;
        }
        Ok(payload)
    }

    /// Reads the CRC byte and returns `(calculated, received)`.
    fn check_crc(&mut self) -> Result<(u8, u8), DecodeError> {
        let calculated = self.crc;
        let received = self.symbol(false)?;
        Ok((calculated, received))
    }

    /// A response `NN DB1..DBn CRC ACK`, repeated once on NAK; returns the
    /// data and whether it was repeated.
    fn response(&mut self) -> Result<(Payload, bool), DecodeError> {
        let mut repeated = false;
        loop {
            self.crc = 0;
            let len = self.data()?;
            let payload = self.payload(len)?;
            let (calculated, received) = self.check_crc()?;
            if self.ack()? {
                if calculated != received {
                    return Err(DecodeError::ResponseCrc {
                        calculated,
                        received,
                    });
                }
                return Ok((payload, repeated));
            }
            if repeated {
                return Err(DecodeError::ResponseNak);
            }
            repeated = true;
        }
    }

    fn ack(&mut self) -> Result<bool, DecodeError> {
        match self.raw_byte()? {
            ACK => Ok(true),
            NAK => Ok(false),
            other => Err(DecodeError::InvalidAck(other)),
        }
    }
}

/// Decodes the raw bytes seen on the bus between two `SYN` symbols
/// (both `SYN`s excluded).
///
/// Handles escaping, CRC checking, acknowledges, and the single repeat of a
/// NAKed command or response (§7.4).
pub fn decode_frame(raw: &[u8]) -> Result<Telegram, DecodeError> {
    if let [byte] = raw {
        return Err(DecodeError::ArbitrationOnly(*byte));
    }
    let mut cur = Cursor {
        raw,
        pos: 0,
        crc: 0,
    };

    // Command part: QQ ZZ PB SB NN DB1..DBn CRC [ACK], repeated once on NAK.
    let mut command_repeated = false;
    let (src, dst, pb, sb, data) = loop {
        cur.crc = 0;
        let src = cur.data()?;
        if !is_master(src) {
            return Err(DecodeError::InvalidSource(src));
        }
        let dst = cur.data()?;
        if !is_valid_address(dst) {
            return Err(DecodeError::InvalidDestination(dst));
        }
        let pb = cur.data()?;
        let sb = cur.data()?;
        let len = cur.data()?;
        let data = cur.payload(len)?;
        let (calculated, received) = cur.check_crc()?;
        let crc_ok = calculated == received;

        if dst == BROADCAST {
            // Broadcasts are not acknowledged (§4.3).
            if !crc_ok {
                return Err(DecodeError::CommandCrc {
                    calculated,
                    received,
                });
            }
            break (src, dst, pb, sb, data);
        }
        if cur.pos == raw.len() && crc_ok {
            // nobody acknowledged the complete command
            return Ok(Telegram {
                src,
                dst,
                pb,
                sb,
                data,
                response: None,
                command_repeated,
                response_repeated: false,
                unanswered: true,
                rejected: false,
            });
        }
        if cur.ack()? {
            if !crc_ok {
                return Err(DecodeError::CommandCrc {
                    calculated,
                    received,
                });
            }
            break (src, dst, pb, sb, data);
        }
        // NAKed: the frame may end here (the sender gives up or starts a new
        // telegram), else the command is repeated once (§7.4)
        if crc_ok && cur.pos == raw.len() {
            return Ok(Telegram {
                src,
                dst,
                pb,
                sb,
                data,
                response: None,
                command_repeated,
                response_repeated: false,
                unanswered: false,
                rejected: true,
            });
        }
        if command_repeated {
            return Err(DecodeError::CommandNak);
        }
        command_repeated = true;
    };

    // Response part (master-slave only): NN DB1..DBn CRC ACK, repeated once on NAK.
    let mut response = None;
    let mut response_repeated = false;
    if dst != BROADCAST && !is_master(dst) {
        let (payload, repeated) = cur.response()?;
        response = Some(payload);
        response_repeated = repeated;
    } else if dst != BROADCAST && cur.pos < raw.len() {
        // Not in the standard, but seen on real buses (e.g. Wolf devices): a
        // master answers a telegram to its master address with a response
        // like a slave. Accept it only if it is a complete, valid response.
        let mut attempt = Cursor { ..cur };
        if let Ok((payload, repeated)) = attempt.response()
            && attempt.pos == raw.len()
        {
            cur = attempt;
            response = Some(payload);
            response_repeated = repeated;
        }
    }

    let trailing = raw.len() - cur.pos;
    if trailing > 0 {
        return Err(DecodeError::TrailingBytes(trailing));
    }
    Ok(Telegram {
        src,
        dst,
        pb,
        sb,
        data,
        response,
        command_repeated,
        response_repeated,
        unanswered: false,
        rejected: false,
    })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::format;
    use std::vec::Vec;

    use super::*;

    /// Escapes `part` as on the bus and appends it plus its CRC to `out`.
    fn push_part(out: &mut Vec<u8>, part: &[u8]) {
        for &b in part {
            match b {
                ESC => out.extend([ESC, 0x00]),
                SYN => out.extend([ESC, 0x01]),
                _ => out.push(b),
            }
        }
        match crc::calc_unescaped(part) {
            ESC => out.extend([ESC, 0x00]),
            SYN => out.extend([ESC, 0x01]),
            c => out.push(c),
        }
    }

    #[test]
    fn broadcast_with_escaped_data() {
        let mut raw = Vec::new();
        push_part(&mut raw, &[0x10, 0xfe, 0x07, 0x00, 0x03, 0xa9, 0x15, 0xaa]);
        // data bytes A9 and AA are escaped on the bus
        assert_eq!(&raw[5..10], &[0xa9, 0x00, 0x15, 0xa9, 0x01]);

        let t = decode_frame(&raw).unwrap();
        assert_eq!(t.kind(), TelegramKind::Broadcast);
        assert_eq!((t.src, t.dst, t.pb, t.sb), (0x10, 0xfe, 0x07, 0x00));
        assert_eq!(t.data.as_slice(), &[0xa9, 0x15, 0xaa]);
        assert_eq!(t.response, None);
        assert_eq!(format!("{t}"), "10fe070003a915aa");
    }

    #[test]
    fn unanswered_command() {
        // recorded: 30 polls the absent master FF, nobody acknowledges
        let raw = [0x30, 0xff, 0x50, 0x22, 0x03, 0xcc, 0xa8, 0x2a, 0x2b];
        let t = decode_frame(&raw).unwrap();
        assert!(t.unanswered);
        assert_eq!((t.src, t.dst, t.pb, t.sb), (0x30, 0xff, 0x50, 0x22));
        assert_eq!(t.data.as_slice(), &[0xcc, 0xa8, 0x2a]);
        assert_eq!(t.response, None);
        // a wrong CRC there is still a broken frame
        assert_eq!(decode_frame(&raw[..8]).unwrap_err(), DecodeError::Truncated);
        let mut bad = raw;
        bad[8] ^= 1;
        assert_eq!(decode_frame(&bad).unwrap_err(), DecodeError::Truncated);
    }

    #[test]
    fn rejected_command() {
        // recorded: 30 writes a register to 03, which rejects it with NAK;
        // 30 does not repeat it in the same telegram
        let raw = [
            0x30, 0x03, 0x50, 0x23, 0x05, 0x4f, 0xf4, 0x02, 0x00, 0x03, 0x2b, 0xff,
        ];
        let t = decode_frame(&raw).unwrap();
        assert!(t.rejected && !t.unanswered && !t.command_repeated);
        assert_eq!((t.src, t.dst, t.pb, t.sb), (0x30, 0x03, 0x50, 0x23));
        assert_eq!(t.data.as_slice(), &[0x4f, 0xf4, 0x02, 0x00, 0x03]);

        // repeated after the NAK and rejected again
        let mut twice = raw.to_vec();
        twice.extend_from_slice(&raw);
        let t = decode_frame(&twice).unwrap();
        assert!(t.rejected && t.command_repeated);

        // a NAK after a wrong CRC is a transmission error
        let mut bad = raw;
        bad[10] ^= 1;
        assert_eq!(decode_frame(&bad).unwrap_err(), DecodeError::Truncated);
    }

    #[test]
    fn master_answering_like_a_slave() {
        // recorded: 30 reads a register from master 03, which answers like a slave
        let raw = [
            0x30, 0x03, 0x50, 0x22, 0x03, 0xcc, 0x01, 0x00, 0xe0, 0x00, 0x02, 0x00, 0x00, 0x2c,
            0x00,
        ];
        let t = decode_frame(&raw).unwrap();
        assert!(!t.unanswered);
        assert_eq!(t.kind(), TelegramKind::MasterMaster);
        assert_eq!(t.response.unwrap().as_slice(), &[0x00, 0x00]);
        // anything else after the acknowledge is still an error
        let mut bad = raw;
        bad[13] ^= 1;
        assert_eq!(
            decode_frame(&bad).unwrap_err(),
            DecodeError::TrailingBytes(5)
        );
    }

    #[test]
    fn master_slave() {
        let mut raw = Vec::new();
        push_part(&mut raw, &[0x31, 0x08, 0xb5, 0x09, 0x03, 0x0d, 0x01, 0x00]);
        raw.push(ACK);
        push_part(&mut raw, &[0x02, 0x34, 0x12]);
        raw.push(ACK);

        let t = decode_frame(&raw).unwrap();
        assert_eq!(t.kind(), TelegramKind::MasterSlave);
        assert_eq!(t.response.unwrap().as_slice(), &[0x34, 0x12]);
        assert!(!t.command_repeated && !t.response_repeated);
        assert_eq!(format!("{t}"), "3108b509030d0100 / 023412");
    }

    #[test]
    fn master_master() {
        let mut raw = Vec::new();
        push_part(&mut raw, &[0x10, 0x03, 0x05, 0x07, 0x00]);
        raw.push(ACK);
        let t = decode_frame(&raw).unwrap();
        assert_eq!(t.kind(), TelegramKind::MasterMaster);
        assert_eq!(t.response, None);
    }

    #[test]
    fn command_repeated_after_nak() {
        let command = [0x31, 0x08, 0x07, 0x04, 0x00];
        let mut raw = Vec::new();
        push_part(&mut raw, &command);
        raw.push(NAK);
        push_part(&mut raw, &command);
        raw.push(ACK);
        push_part(&mut raw, &[0x01, 0x42]);
        raw.push(ACK);

        let t = decode_frame(&raw).unwrap();
        assert!(t.command_repeated);
        assert_eq!(t.response.unwrap().as_slice(), &[0x42]);
    }

    #[test]
    fn response_repeated_after_nak() {
        let mut raw = Vec::new();
        push_part(&mut raw, &[0x31, 0x08, 0x07, 0x04, 0x00]);
        raw.push(ACK);
        raw.extend([0x01, 0x42, 0x00]); // corrupted response CRC
        raw.push(NAK);
        push_part(&mut raw, &[0x01, 0x42]);
        raw.push(ACK);

        let t = decode_frame(&raw).unwrap();
        assert!(t.response_repeated);
        assert_eq!(t.response.unwrap().as_slice(), &[0x42]);
    }

    #[test]
    fn nak_twice_is_rejected() {
        let command = [0x31, 0x08, 0x07, 0x04, 0x00];
        let mut raw = Vec::new();
        for _ in 0..2 {
            push_part(&mut raw, &command);
            raw.push(NAK);
        }
        let t = decode_frame(&raw).unwrap();
        assert!(t.rejected && t.command_repeated);
        // anything after the second NAK is an error
        raw.push(0x00);
        assert_eq!(decode_frame(&raw), Err(DecodeError::CommandNak));
    }

    #[test]
    fn errors() {
        assert_eq!(
            decode_frame(&[0x31]),
            Err(DecodeError::ArbitrationOnly(0x31))
        );
        assert_eq!(
            decode_frame(&[0x31, 0x08, 0xb5]),
            Err(DecodeError::Truncated)
        );
        assert_eq!(
            decode_frame(&[0x08, 0x31]),
            Err(DecodeError::InvalidSource(0x08))
        );
        assert_eq!(
            decode_frame(&[0x31, 0xa9, 0x05]),
            Err(DecodeError::InvalidEscape)
        );
        assert_eq!(
            decode_frame(&[0x31, 0x08, 0xb5, 0x09, 0x11]),
            Err(DecodeError::DataTooLong(0x11))
        );
        assert!(matches!(
            decode_frame(&[0x10, 0xfe, 0x05, 0x07, 0x00, 0x00]),
            Err(DecodeError::CommandCrc { .. })
        ));

        let mut raw = Vec::new();
        push_part(&mut raw, &[0x10, 0xfe, 0x05, 0x07, 0x00]);
        raw.push(0x55);
        assert_eq!(decode_frame(&raw), Err(DecodeError::TrailingBytes(1)));
    }
}
