//! The openebus WebSocket protocol, version [`PROTOCOL_VERSION`].
//!
//! Every WebSocket text frame carries one JSON object with a `"type"` field.
//! Bus bytes are lowercase hex strings: single bytes as two digits (`"08"`),
//! byte sequences as consecutive pairs (`"0d0100"`, empty: `""`).
//!
//! Device → client: [`FromDevice`]; client → device: [`ToDevice`].
//!
//! ```text
//! → {"type":"send","id":7,"dst":"08","pb":"07","sb":"04","data":""}
//! ← {"type":"result","id":7,"ok":true,"response":"0a…"}
//! ← {"type":"telegram","ts":81234,"src":"ff","dst":"08","pb":"07","sb":"04","data":"","response":"0a…"}
//! ```

#![no_std]

extern crate alloc;

pub mod auth;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use ebus_protocol::{Payload, Request, RequestError, Telegram, TxError};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Version of this protocol, sent in [`FromDevice::Hello`].
pub const PROTOCOL_VERSION: u32 = 1;

/// One bus byte, serialized as two hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Byte(pub u8);

impl Serialize for Byte {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut buf = [0u8; 2];
        s.serialize_str(hex_byte(self.0, &mut buf))
    }
}

impl<'de> Deserialize<'de> for Byte {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        match parse_hex(&s).as_deref() {
            Some([b]) => Ok(Byte(*b)),
            _ => Err(serde::de::Error::custom(
                "expected one byte as two hex digits",
            )),
        }
    }
}

/// A byte sequence, serialized as consecutive hex pairs.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Hex(pub Vec<u8>);

/// Lowercase hex, as in the JSON messages.
impl fmt::Display for Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl Serialize for Hex {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut out = String::with_capacity(self.0.len() * 2);
        let mut buf = [0u8; 2];
        for &b in &self.0 {
            out.push_str(hex_byte(b, &mut buf));
        }
        s.serialize_str(&out)
    }
}

impl<'de> Deserialize<'de> for Hex {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        parse_hex(&s)
            .map(Hex)
            .ok_or_else(|| serde::de::Error::custom("expected hex digit pairs"))
    }
}

impl From<&[u8]> for Hex {
    fn from(bytes: &[u8]) -> Self {
        Hex(bytes.to_vec())
    }
}

impl From<&Payload> for Hex {
    fn from(payload: &Payload) -> Self {
        Hex(payload.as_slice().to_vec())
    }
}

fn hex_byte(b: u8, buf: &mut [u8; 2]) -> &str {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    buf[0] = DIGITS[(b >> 4) as usize];
    buf[1] = DIGITS[(b & 0xf) as usize];
    // ASCII digits are valid UTF-8
    core::str::from_utf8(buf).unwrap_or("??")
}

/// Parses consecutive hex digit pairs (either case).
pub fn parse_hex(s: &str) -> Option<Vec<u8>> {
    let digits = s.as_bytes();
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    let value = |d: u8| (d as char).to_digit(16).map(|v| v as u8);
    digits
        .chunks(2)
        .map(|pair| Some(value(pair[0])? << 4 | value(pair[1])?))
        .collect()
}

/// Messages from the client to the device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToDevice {
    /// Send a telegram from the device's own address; answered by a
    /// [`FromDevice::Result`] with the same `id`.
    Send {
        id: u32,
        dst: Byte,
        pb: Byte,
        sb: Byte,
        #[serde(default)]
        data: Hex,
    },
    /// Request a [`FromDevice::Config`].
    GetConfig,
    /// Change settings (omitted fields stay unchanged); answered by a
    /// [`FromDevice::Config`] with the new settings.
    SetConfig(ConfigUpdate),
    /// Log in with the device password in plain text (see
    /// [`FromDevice::Hello`]'s `login_required`); answered by a
    /// [`FromDevice::Config`] on success or a [`FromDevice::Error`] with
    /// [`ErrorCode::Unauthorized`]. Refused if the adapter does not allow
    /// plain passwords; prefer [`ToDevice::LoginChallenge`].
    Login { password: String },
    /// Ask for a [`FromDevice::Challenge`], to log in without sending the
    /// password ([`auth`]).
    LoginChallenge,
    /// Log in with `proof` = [`auth::login_proof`]
    /// for the challenge's `nonce` (both hex); answered like
    /// [`ToDevice::Login`].
    LoginProof { nonce: String, proof: String },
}

impl ToDevice {
    /// The [`Request`] of a [`ToDevice::Send`].
    pub fn request(dst: Byte, pb: Byte, sb: Byte, data: &Hex) -> Result<Request, RequestError> {
        Request::new(dst.0, pb.0, sb.0, &data.0)
    }
}

/// Device settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Own master address.
    pub address: Byte,
    /// Whether sending is allowed; off after first installation.
    pub tx_enabled: bool,
    /// Lockout counter maximum (§6.4).
    pub lockout: u8,
    /// Retries after lost arbitration.
    pub retries: u8,
}

/// Changes to [`Config`]; `None` fields stay unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConfigUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Byte>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lockout: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retries: Option<u8>,
}

impl Config {
    /// Applies `update`, validating the values.
    pub fn apply(&self, update: &ConfigUpdate) -> Result<Config, ErrorCode> {
        let mut new = *self;
        if let Some(address) = update.address {
            if !ebus_protocol::symbols::is_master(address.0) {
                return Err(ErrorCode::Invalid);
            }
            new.address = address;
        }
        if let Some(tx) = update.tx_enabled {
            new.tx_enabled = tx;
        }
        if let Some(lockout) = update.lockout {
            // §6.4.1.1.1: 3..=25 (0..=25 for diagnostics)
            if lockout > 25 {
                return Err(ErrorCode::Invalid);
            }
            new.lockout = lockout;
        }
        if let Some(retries) = update.retries {
            new.retries = retries;
        }
        Ok(new)
    }
}

/// Messages from the device to the client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromDevice {
    /// First message after connecting.
    Hello {
        protocol: u32,
        firmware: String,
        board: String,
        config: Config,
        /// A password is set: sending and changing settings need a
        /// [`ToDevice::Login`] first (or HTTP Basic authentication on the
        /// WebSocket upgrade request).
        #[serde(default)]
        login_required: bool,
    },
    /// Answer to [`ToDevice::LoginChallenge`]; the nonce is valid once,
    /// for a minute.
    Challenge(auth::Challenge),
    /// A telegram seen on the bus (own ones included).
    Telegram(TelegramMsg),
    /// Bytes on the bus that did not form a valid telegram.
    BusError {
        /// Milliseconds since device start.
        ts: u64,
        error: String,
        /// The raw bytes between the two `SYN`s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw: Option<Hex>,
    },
    /// Outcome of a [`ToDevice::Send`].
    Result(ResultMsg),
    /// Current settings.
    Config(Config),
    /// Bus signal (SYN symbols) present or lost.
    Status { signal: bool },
    /// This connection fell behind and missed `events` broadcast messages
    /// (telegrams, bus errors, status, settings). Results are never missed:
    /// each accepted [`ToDevice::Send`] gets exactly one [`FromDevice::Result`].
    Missed { events: u32 },
    /// A client message could not be processed.
    Error { error: ErrorCode, message: String },
}

/// A decoded telegram.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramMsg {
    /// Milliseconds since device start.
    pub ts: u64,
    pub src: Byte,
    pub dst: Byte,
    pub pb: Byte,
    pub sb: Byte,
    pub data: Hex,
    /// Response data (master-slave telegrams; also accepted from a master
    /// that answers like a slave).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<Hex>,
    /// Nobody acknowledged the command (the destination is absent).
    #[serde(default, skip_serializing_if = "is_false")]
    pub unanswered: bool,
    /// The receiver rejected the command (NAK, not repeated).
    #[serde(default, skip_serializing_if = "is_false")]
    pub rejected: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl TelegramMsg {
    pub fn new(telegram: &Telegram, ts: u64) -> Self {
        Self {
            ts,
            src: Byte(telegram.src),
            dst: Byte(telegram.dst),
            pb: Byte(telegram.pb),
            sb: Byte(telegram.sb),
            data: Hex::from(&telegram.data),
            response: telegram.response.as_ref().map(Hex::from),
            unanswered: telegram.unanswered,
            rejected: telegram.rejected,
        }
    }
}

/// Outcome of a [`ToDevice::Send`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultMsg {
    pub id: u32,
    pub ok: bool,
    /// Slave response data, for successful master-slave telegrams.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<Hex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorCode>,
}

impl ResultMsg {
    pub fn ok(id: u32, response: Option<&Payload>) -> Self {
        Self {
            id,
            ok: true,
            response: response.map(Hex::from),
            error: None,
        }
    }

    pub fn err(id: u32, error: ErrorCode) -> Self {
        Self {
            id,
            ok: false,
            response: None,
            error: Some(error),
        }
    }
}

/// Error codes in [`ResultMsg`] and [`FromDevice::Error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    ArbitrationLost,
    AccessTimeout,
    Collision,
    EchoTimeout,
    NoAck,
    Nak,
    InvalidAck,
    NoResponse,
    InvalidResponse,
    ResponseCrc,
    /// Sending is disabled in the settings.
    TxDisabled,
    /// Too many requests waiting.
    QueueFull,
    /// The destination is the device's own address.
    OwnAddress,
    /// Malformed message or invalid value.
    Invalid,
    /// Needs a login (wrong or missing password).
    Unauthorized,
}

impl From<TxError> for ErrorCode {
    fn from(e: TxError) -> Self {
        match e {
            TxError::ArbitrationLost => Self::ArbitrationLost,
            TxError::AccessTimeout => Self::AccessTimeout,
            TxError::Collision => Self::Collision,
            TxError::EchoTimeout => Self::EchoTimeout,
            TxError::NoAck => Self::NoAck,
            TxError::Nak => Self::Nak,
            TxError::InvalidAck(_) => Self::InvalidAck,
            TxError::NoResponse => Self::NoResponse,
            TxError::InvalidResponse => Self::InvalidResponse,
            TxError::ResponseCrc => Self::ResponseCrc,
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::ArbitrationLost => "arbitration lost",
            Self::AccessTimeout => "no bus access",
            Self::Collision => "collision",
            Self::EchoTimeout => "no echo of sent byte",
            Self::NoAck => "no acknowledge",
            Self::Nak => "rejected (NAK)",
            Self::InvalidAck => "invalid acknowledge",
            Self::NoResponse => "no response",
            Self::InvalidResponse => "invalid response",
            Self::ResponseCrc => "response CRC error",
            Self::TxDisabled => "sending is disabled",
            Self::QueueFull => "too many requests",
            Self::OwnAddress => "destination is own address",
            Self::Invalid => "invalid message",
            Self::Unauthorized => "login required",
        };
        f.write_str(s)
    }
}

impl core::error::Error for ErrorCode {}

#[cfg(test)]
mod tests;
