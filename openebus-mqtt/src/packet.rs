//! MQTT 3.1.1 packets (see the crate docs).
//!
//! Pure encode/decode of the packets a publishing client needs: CONNECT,
//! PUBLISH (QoS 0/1), PINGREQ and DISCONNECT out; CONNACK, PUBACK and
//! PINGRESP in. No I/O: the caller owns the socket.

use alloc::vec::Vec;

/// Largest value of the remaining length field.
const MAX_REMAINING: usize = 268_435_455;

/// Options of a CONNECT packet.
pub struct Connect<'a> {
    /// Client identifier.
    pub client_id: &'a str,
    /// Seconds; 0 disables keep-alive.
    pub keep_alive: u16,
    /// User name.
    pub username: Option<&'a str>,
    /// Password (requires a user name).
    pub password: Option<&'a str>,
    /// Last will: published by the broker when the connection is lost.
    pub will: Option<Will<'a>>,
    /// Clean session flag (the adapter always uses true).
    pub clean_session: bool,
}

/// Last will message of a CONNECT packet.
pub struct Will<'a> {
    /// Topic the broker publishes the will on.
    pub topic: &'a str,
    /// Will payload.
    pub payload: &'a [u8],
    /// QoS of the will message.
    pub qos: QoS,
    /// Whether the will is retained.
    pub retain: bool,
}

/// Quality of service levels supported (no QoS 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QoS {
    /// Fire and forget.
    AtMostOnce = 0,
    /// Acknowledged with PUBACK.
    AtLeastOnce = 1,
}

/// Why a packet could not be encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeError {
    /// A string or payload exceeds the MQTT limits.
    TooLong,
    /// QoS 1 PUBLISH without a packet id.
    MissingPacketId,
    /// QoS 0 PUBLISH with a packet id.
    UnexpectedPacketId,
    /// Topic is empty or contains `+`, `#` or NUL.
    InvalidTopic,
    /// A password was given without a user name (not allowed by 3.1.1).
    PasswordWithoutUsername,
}

/// Length of the remaining-length field for `len`.
fn remaining_len_size(len: usize) -> usize {
    match len {
        0..=127 => 1,
        128..=16_383 => 2,
        16_384..=2_097_151 => 3,
        _ => 4,
    }
}

/// Appends the fixed header (first byte and remaining length).
fn put_header(first: u8, remaining: usize, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    if remaining > MAX_REMAINING {
        return Err(EncodeError::TooLong);
    }
    out.reserve(1 + remaining_len_size(remaining) + remaining);
    out.push(first);
    let mut x = remaining;
    loop {
        let mut b = (x % 128) as u8;
        x /= 128;
        if x > 0 {
            b |= 0x80;
        }
        out.push(b);
        if x == 0 {
            return Ok(());
        }
    }
}

/// Appends a u16-length-prefixed byte string (length already checked).
fn put_bytes(b: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(b.len() as u16).to_be_bytes());
    out.extend_from_slice(b);
}

/// Encoded size of a length-prefixed field, or `TooLong`.
fn field_len(b: &[u8]) -> Result<usize, EncodeError> {
    if b.len() > usize::from(u16::MAX) {
        Err(EncodeError::TooLong)
    } else {
        Ok(2 + b.len())
    }
}

fn valid_topic(t: &str) -> bool {
    !t.is_empty() && !t.bytes().any(|b| matches!(b, b'+' | b'#' | 0))
}

/// Appends an encoded CONNECT packet to `out`.
///
/// Errors if a string/payload exceeds the MQTT limits (strings > 65535
/// bytes, remaining length > 268_435_455) or a password has no user name.
pub fn connect(c: &Connect<'_>, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    if c.password.is_some() && c.username.is_none() {
        return Err(EncodeError::PasswordWithoutUsername);
    }
    // Variable header: "MQTT" (6) + level (1) + flags (1) + keep-alive (2).
    let mut remaining = 10 + field_len(c.client_id.as_bytes())?;
    if let Some(w) = &c.will {
        remaining += field_len(w.topic.as_bytes())? + field_len(w.payload)?;
    }
    if let Some(u) = c.username {
        remaining += field_len(u.as_bytes())?;
    }
    if let Some(p) = c.password {
        remaining += field_len(p.as_bytes())?;
    }

    let mut flags = 0u8;
    if c.clean_session {
        flags |= 0x02;
    }
    if let Some(w) = &c.will {
        flags |= 0x04 | ((w.qos as u8) << 3);
        if w.retain {
            flags |= 0x20;
        }
    }
    if c.password.is_some() {
        flags |= 0x40;
    }
    if c.username.is_some() {
        flags |= 0x80;
    }

    put_header(0x10, remaining, out)?;
    put_bytes(b"MQTT", out);
    out.push(4);
    out.push(flags);
    out.extend_from_slice(&c.keep_alive.to_be_bytes());
    put_bytes(c.client_id.as_bytes(), out);
    if let Some(w) = &c.will {
        put_bytes(w.topic.as_bytes(), out);
        put_bytes(w.payload, out);
    }
    if let Some(u) = c.username {
        put_bytes(u.as_bytes(), out);
    }
    if let Some(p) = c.password {
        put_bytes(p.as_bytes(), out);
    }
    Ok(())
}

/// Appends an encoded PUBLISH packet to `out`.
///
/// `packet_id` is required for QoS 1 (`Some`) and must be `None` for QoS 0.
pub fn publish(
    topic: &str,
    payload: &[u8],
    qos: QoS,
    retain: bool,
    packet_id: Option<u16>,
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    if !valid_topic(topic) {
        return Err(EncodeError::InvalidTopic);
    }
    match (qos, packet_id) {
        (QoS::AtLeastOnce, None) => return Err(EncodeError::MissingPacketId),
        (QoS::AtMostOnce, Some(_)) => return Err(EncodeError::UnexpectedPacketId),
        _ => {}
    }
    let remaining =
        field_len(topic.as_bytes())? + if packet_id.is_some() { 2 } else { 0 } + payload.len();
    put_header(0x30 | ((qos as u8) << 1) | u8::from(retain), remaining, out)?;
    put_bytes(topic.as_bytes(), out);
    if let Some(id) = packet_id {
        out.extend_from_slice(&id.to_be_bytes());
    }
    out.extend_from_slice(payload);
    Ok(())
}

/// Appends a PINGREQ packet to `out`.
pub fn pingreq(out: &mut Vec<u8>) {
    out.extend_from_slice(&[0xC0, 0x00]);
}

/// Appends a DISCONNECT packet to `out`.
pub fn disconnect(out: &mut Vec<u8>) {
    out.extend_from_slice(&[0xE0, 0x00]);
}

/// A packet received from the broker (only what a publishing client gets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    /// Answer to CONNECT.
    ConnAck {
        /// The broker holds a session from before.
        session_present: bool,
        /// Result of the connection attempt.
        code: ConnectReturnCode,
    },
    /// Acknowledges a QoS 1 PUBLISH.
    PubAck {
        /// Packet id of the acknowledged PUBLISH.
        packet_id: u16,
    },
    /// Answer to PINGREQ.
    PingResp,
    /// Any other packet type (e.g. a PUBLISH if something was subscribed):
    /// its type nibble; skipped.
    Other {
        /// Packet type (first byte >> 4).
        packet_type: u8,
    },
}

/// Return code of a CONNACK.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectReturnCode {
    /// Connection accepted.
    Accepted,
    /// Protocol level not supported.
    UnacceptableProtocol,
    /// Client identifier rejected.
    IdentifierRejected,
    /// Broker unavailable.
    ServerUnavailable,
    /// Bad user name or password.
    BadCredentials,
    /// Not authorized.
    NotAuthorized,
    /// Reserved/unknown code.
    Unknown(u8),
}

impl ConnectReturnCode {
    /// Short English description.
    pub fn message(&self) -> &'static str {
        match self {
            Self::Accepted => "connection accepted",
            Self::UnacceptableProtocol => "unacceptable protocol version",
            Self::IdentifierRejected => "client identifier rejected",
            Self::ServerUnavailable => "server unavailable",
            Self::BadCredentials => "bad user name or password",
            Self::NotAuthorized => "not authorized",
            Self::Unknown(_) => "unknown return code",
        }
    }

    fn from_byte(b: u8) -> Self {
        match b {
            0 => Self::Accepted,
            1 => Self::UnacceptableProtocol,
            2 => Self::IdentifierRejected,
            3 => Self::ServerUnavailable,
            4 => Self::BadCredentials,
            5 => Self::NotAuthorized,
            n => Self::Unknown(n),
        }
    }
}

/// Why a packet could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    /// Violates the protocol (bad remaining length, wrong size, flags).
    Malformed,
    /// Packet exceeds the caller's `max_len`.
    TooLong,
}

/// Decodes one packet from the start of `buf`.
///
/// `Ok(None)`: incomplete, read more bytes. `Ok(Some((packet, used)))`:
/// `used` bytes consumed. A packet longer than `max_len` bytes in total
/// gives `Err(TooLong)` (so the caller can drop the connection instead of
/// buffering).
pub fn decode(buf: &[u8], max_len: usize) -> Result<Option<(Incoming, usize)>, DecodeError> {
    let Some(&first) = buf.first() else {
        return Ok(None);
    };
    // Remaining length: up to 4 bytes, 7 bits each.
    let mut remaining = 0usize;
    let mut n = 0usize;
    loop {
        let Some(&b) = buf.get(1 + n) else {
            return Ok(None);
        };
        remaining |= usize::from(b & 0x7F) << (7 * n);
        n += 1;
        if b & 0x80 == 0 {
            break;
        }
        if n == 4 {
            return Err(DecodeError::Malformed);
        }
    }
    let total = 1 + n + remaining;
    if total > max_len {
        return Err(DecodeError::TooLong);
    }
    if buf.len() < total {
        return Ok(None);
    }
    let body = &buf[1 + n..total];
    let packet = match first {
        0x20 => {
            if body.len() != 2 || body[0] & 0xFE != 0 {
                return Err(DecodeError::Malformed);
            }
            Incoming::ConnAck {
                session_present: body[0] & 1 != 0,
                code: ConnectReturnCode::from_byte(body[1]),
            }
        }
        0x40 => {
            if body.len() != 2 {
                return Err(DecodeError::Malformed);
            }
            Incoming::PubAck {
                packet_id: u16::from_be_bytes([body[0], body[1]]),
            }
        }
        0xD0 => {
            if !body.is_empty() {
                return Err(DecodeError::Malformed);
            }
            Incoming::PingResp
        }
        // Fixed header flags of these types are fixed by the spec.
        0x21..=0x2F | 0x41..=0x4F | 0xD1..=0xDF => return Err(DecodeError::Malformed),
        _ => Incoming::Other {
            packet_type: first >> 4,
        },
    };
    Ok(Some((packet, total)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn pubv(topic: &str, payload: &[u8], qos: QoS, retain: bool, id: Option<u16>) -> Vec<u8> {
        let mut v = Vec::new();
        publish(topic, payload, qos, retain, id, &mut v).unwrap();
        v
    }

    fn conn(id: &str) -> Connect<'_> {
        Connect {
            client_id: id,
            keep_alive: 30,
            username: None,
            password: None,
            will: None,
            clean_session: true,
        }
    }

    #[test]
    fn connect_minimal() {
        let mut v = Vec::new();
        connect(&conn("a"), &mut v).unwrap();
        assert_eq!(
            v,
            [
                0x10, 0x0D, 0x00, 0x04, b'M', b'Q', b'T', b'T', 0x04, 0x02, 0x00, 0x1E, 0x00, 0x01,
                b'a'
            ]
        );
    }

    #[test]
    fn connect_full() {
        let c = Connect {
            client_id: "id",
            keep_alive: 60,
            username: Some("u"),
            password: Some("pw"),
            will: Some(Will {
                topic: "t/s",
                payload: b"off",
                qos: QoS::AtLeastOnce,
                retain: true,
            }),
            clean_session: true,
        };
        let mut v = Vec::new();
        connect(&c, &mut v).unwrap();
        let exp: &[u8] = &[
            0x10, 0x1F, 0x00, 0x04, b'M', b'Q', b'T', b'T', 0x04, 0xEE, 0x00, 0x3C, 0x00, 0x02,
            b'i', b'd', 0x00, 0x03, b't', b'/', b's', 0x00, 0x03, b'o', b'f', b'f', 0x00, 0x01,
            b'u', 0x00, 0x02, b'p', b'w',
        ];
        assert_eq!(v, exp);
    }

    #[test]
    fn connect_not_clean_no_keepalive_appends() {
        let mut c = conn("a");
        c.clean_session = false;
        c.keep_alive = 0;
        let mut v = vec![0xAA];
        connect(&c, &mut v).unwrap();
        assert_eq!(
            v,
            [
                0xAA, 0x10, 0x0D, 0, 4, b'M', b'Q', b'T', b'T', 4, 0x00, 0, 0, 0, 1, b'a'
            ]
        );
    }

    #[test]
    fn connect_errors() {
        let mut c = conn("a");
        c.password = Some("x");
        let mut v = Vec::new();
        assert_eq!(
            connect(&c, &mut v),
            Err(EncodeError::PasswordWithoutUsername)
        );
        let long = "x".repeat(65_536);
        let c = conn(&long);
        assert_eq!(connect(&c, &mut v), Err(EncodeError::TooLong));
        let mut c = conn("a");
        c.username = Some(&long);
        assert_eq!(connect(&c, &mut v), Err(EncodeError::TooLong));
        let mut c = conn("a");
        c.will = Some(Will {
            topic: "t",
            payload: &[0; 65_536],
            qos: QoS::AtMostOnce,
            retain: false,
        });
        assert_eq!(connect(&c, &mut v), Err(EncodeError::TooLong));
        assert!(v.is_empty());
        // Exactly 65535 is fine.
        let ok = "x".repeat(65_535);
        connect(&conn(&ok), &mut v).unwrap();
    }

    #[test]
    fn publish_qos0_retained() {
        assert_eq!(
            pubv("a/b", b"hi", QoS::AtMostOnce, true, None),
            [0x31, 0x07, 0x00, 0x03, b'a', b'/', b'b', b'h', b'i']
        );
    }

    #[test]
    fn publish_qos1_with_id() {
        assert_eq!(
            pubv("a", &[1], QoS::AtLeastOnce, false, Some(0x0102)),
            [0x32, 0x06, 0x00, 0x01, b'a', 0x01, 0x02, 0x01]
        );
        assert_eq!(
            pubv("a", &[], QoS::AtLeastOnce, true, Some(1)),
            [0x33, 0x05, 0x00, 0x01, b'a', 0x00, 0x01]
        );
    }

    #[test]
    fn publish_errors() {
        let mut v = Vec::new();
        let p = |t, q, id, v: &mut Vec<u8>| publish(t, b"x", q, false, id, v);
        assert_eq!(
            p("", QoS::AtMostOnce, None, &mut v),
            Err(EncodeError::InvalidTopic)
        );
        assert_eq!(
            p("a/+", QoS::AtMostOnce, None, &mut v),
            Err(EncodeError::InvalidTopic)
        );
        assert_eq!(
            p("a/#", QoS::AtMostOnce, None, &mut v),
            Err(EncodeError::InvalidTopic)
        );
        assert_eq!(
            p("a\0b", QoS::AtMostOnce, None, &mut v),
            Err(EncodeError::InvalidTopic)
        );
        assert_eq!(
            p("a", QoS::AtLeastOnce, None, &mut v),
            Err(EncodeError::MissingPacketId)
        );
        assert_eq!(
            p("a", QoS::AtMostOnce, Some(1), &mut v),
            Err(EncodeError::UnexpectedPacketId)
        );
        let long = "x".repeat(65_536);
        assert_eq!(
            p(&long, QoS::AtMostOnce, None, &mut v),
            Err(EncodeError::TooLong)
        );
        assert!(v.is_empty());
    }

    #[test]
    fn remaining_length_boundaries() {
        // Topic "a" takes 3 bytes, so remaining = 3 + payload.
        let cases: [(usize, &[u8]); 4] = [
            (124, &[0x7F]),
            (125, &[0x80, 0x01]),
            (16_380, &[0xFF, 0x7F]),
            (16_381, &[0x80, 0x80, 0x01]),
        ];
        for (n, rl) in cases {
            let v = pubv("a", &vec![7; n], QoS::AtMostOnce, false, None);
            assert_eq!(v[0], 0x30);
            assert_eq!(&v[1..1 + rl.len()], rl);
            assert_eq!(v.len(), 1 + rl.len() + 3 + n);
        }
    }

    #[test]
    fn ping_and_disconnect() {
        let mut v = Vec::new();
        pingreq(&mut v);
        disconnect(&mut v);
        assert_eq!(v, [0xC0, 0x00, 0xE0, 0x00]);
    }

    #[test]
    fn decode_connack() {
        assert_eq!(
            decode(&[0x20, 0x02, 0x00, 0x00], 16),
            Ok(Some((
                Incoming::ConnAck {
                    session_present: false,
                    code: ConnectReturnCode::Accepted
                },
                4
            )))
        );
        assert_eq!(
            decode(&[0x20, 0x02, 0x00, 0x04], 16),
            Ok(Some((
                Incoming::ConnAck {
                    session_present: false,
                    code: ConnectReturnCode::BadCredentials
                },
                4
            )))
        );
        assert_eq!(
            decode(&[0x20, 0x02, 0x01, 0x09], 16),
            Ok(Some((
                Incoming::ConnAck {
                    session_present: true,
                    code: ConnectReturnCode::Unknown(9)
                },
                4
            )))
        );
        assert_eq!(ConnectReturnCode::NotAuthorized.message(), "not authorized");
    }

    #[test]
    fn decode_puback_pingresp() {
        assert_eq!(
            decode(&[0x40, 0x02, 0x12, 0x34], 16),
            Ok(Some((Incoming::PubAck { packet_id: 0x1234 }, 4)))
        );
        assert_eq!(decode(&[0xD0, 0x00], 16), Ok(Some((Incoming::PingResp, 2))));
    }

    #[test]
    fn decode_wrong_lengths() {
        assert_eq!(decode(&[0x20, 0x01, 0x00], 16), Err(DecodeError::Malformed));
        assert_eq!(
            decode(&[0x20, 0x03, 0, 0, 0], 16),
            Err(DecodeError::Malformed)
        );
        assert_eq!(decode(&[0x40, 0x01, 0x00], 16), Err(DecodeError::Malformed));
        assert_eq!(decode(&[0xD0, 0x01, 0x00], 16), Err(DecodeError::Malformed));
    }

    #[test]
    fn decode_incomplete_prefixes() {
        for pkt in [
            &[0x20u8, 0x02, 0x00, 0x00][..],
            &[0x40, 0x02, 0x00, 0x01],
            &[0xD0, 0x00],
        ] {
            for n in 0..pkt.len() {
                assert_eq!(decode(&pkt[..n], 16), Ok(None), "prefix {n}");
            }
            assert!(matches!(decode(pkt, 16), Ok(Some(_))));
        }
        // Multi-byte remaining length cut inside the length field.
        assert_eq!(decode(&[0x30, 0x80], 1000), Ok(None));
    }

    #[test]
    fn decode_back_to_back() {
        let buf = [0x20, 0x02, 0x00, 0x00, 0xD0, 0x00, 0x40];
        let (p, used) = decode(&buf, 16).unwrap().unwrap();
        assert_eq!(used, 4);
        assert!(matches!(p, Incoming::ConnAck { .. }));
        let (p, used2) = decode(&buf[used..], 16).unwrap().unwrap();
        assert_eq!((p, used2), (Incoming::PingResp, 2));
        assert_eq!(decode(&buf[6..], 16), Ok(None));
    }

    #[test]
    fn decode_other_skipped() {
        // PUBLISH QoS 0 "a" payload "x": type 3.
        let buf = [0x30, 0x04, 0x00, 0x01, b'a', b'x', 0xD0, 0x00];
        assert_eq!(
            decode(&buf, 16),
            Ok(Some((Incoming::Other { packet_type: 3 }, 6)))
        );
        // SUBACK, type 9.
        assert_eq!(
            decode(&[0x90, 0x03, 0, 1, 0], 16),
            Ok(Some((Incoming::Other { packet_type: 9 }, 5)))
        );
    }

    #[test]
    fn decode_malformed_remaining_length() {
        assert_eq!(
            decode(&[0x30, 0xFF, 0xFF, 0xFF, 0xFF, 0x01], usize::MAX),
            Err(DecodeError::Malformed)
        );
        // Longest valid: 268_435_455 -> TooLong with a small max_len.
        assert_eq!(
            decode(&[0x30, 0xFF, 0xFF, 0xFF, 0x7F], 1024),
            Err(DecodeError::TooLong)
        );
    }

    #[test]
    fn decode_max_len() {
        // 2 + 3 bytes total, limit 4 -> TooLong even though incomplete.
        assert_eq!(decode(&[0x30, 0x03], 4), Err(DecodeError::TooLong));
        assert_eq!(
            decode(&[0x30, 0x03, 0, 1, b'a'], 4),
            Err(DecodeError::TooLong)
        );
        assert!(matches!(
            decode(&[0x30, 0x03, 0, 1, b'a'], 5),
            Ok(Some((_, 5)))
        ));
    }
}
