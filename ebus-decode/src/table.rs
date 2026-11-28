//! The compiled form of the definitions, and decoding with it.
//!
//! Everything here works without `std`: strings and lists are [`Cow`]s, so a
//! [`Library`] is either built at run time from TOML files (`std` feature,
//! owned) or generated at build time as a `static` (borrowed, in flash; see
//! the `codegen` feature). Decoding borrows from the library and allocates
//! only the list of readings and text values.
//!
//! Device files are compiled per device *type* ([`Scope::Type`],
//! [`Message::device_type`]); which type is at which address is given at
//! decode time ([`Device`]), so a fixed library serves any installation.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use ebus_protocol::symbols::BROADCAST;

use crate::{DataType, Frame, Value};

/// A string of the library.
pub type Str = Cow<'static, str>;
/// A list of the library.
pub type List<T> = Cow<'static, [T]>;

/// Separates a language code from its text in a [`Text`].
pub const LANGUAGE_SEPARATOR: char = '\u{1f}';
/// Separates the languages of a [`Text`].
pub const TEXT_SEPARATOR: char = '\u{1e}';

/// A text in several languages, English first, in one string (compact in
/// flash): `en␟Outside temperature␞de␟Außentemperatur` (␟ =
/// [`LANGUAGE_SEPARATOR`], ␞ = [`TEXT_SEPARATOR`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Text(pub Str);

impl Text {
    /// (language, text) pairs, English first.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .split(TEXT_SEPARATOR)
            .filter_map(|part| part.split_once(LANGUAGE_SEPARATOR))
    }

    /// The English text.
    pub fn en(&self) -> &str {
        self.iter().next().map_or("", |(_, t)| t)
    }

    /// The text in `language`, if given.
    pub fn get(&self, language: &str) -> Option<&str> {
        self.iter().find(|(l, _)| *l == language).map(|(_, t)| t)
    }
}

/// Where a value is: in the request data or in the response.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "std", derive(serde::Deserialize))]
#[cfg_attr(feature = "std", serde(rename_all = "lowercase"))]
pub enum Part {
    #[default]
    Request,
    Response,
}

/// Type of a register key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "std", derive(serde::Deserialize))]
#[cfg_attr(feature = "std", serde(rename_all = "lowercase"))]
pub enum KeyType {
    U8,
    U16,
}

/// A display category of values.
#[derive(Debug, Clone, PartialEq)]
pub struct Category {
    /// Identifier used by `category = "..."`.
    pub name: Str,
    pub title: Text,
    /// Shown collapsed by default (e.g. unknown values).
    pub collapsed: bool,
}

/// A device type of the library (a device file, e.g. `wolf/cha`).
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceType {
    /// Library name (file without `.toml`).
    pub name: Str,
    /// From `[device]` (empty if none).
    pub title: Str,
    pub description: Str,
}

/// One value of a telegram.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    /// Unique within the library (stable for one build of it).
    pub id: u16,
    pub name: Str,
    pub kind: DataType,
    /// Offset in the data bytes of `part`.
    pub at: u16,
    pub part: Part,
    /// Scale of numeric values; 1.0: none.
    pub factor: f64,
    pub unit: Option<Str>,
    /// Bit of type `bit`.
    pub bit: u8,
    /// Length of the variable-length types.
    pub len: u8,
    /// Raw value meaning "no value".
    pub invalid: Option<u32>,
    /// Index into [`Library::categories`].
    pub category: Option<u16>,
    /// Labels by raw value.
    pub labels: List<(i32, Text)>,
    pub text: Option<Text>,
}

/// A decoded value: the raw value's label (before `factor`) and the value.
pub struct FieldValue<'a> {
    pub value: Value,
    pub label: Option<&'a Text>,
}

impl Field {
    /// Reads the value from `frame`; `None` if the bytes are missing or
    /// hold a replacement value.
    pub fn read(&self, frame: &Frame<'_>) -> Option<FieldValue<'_>> {
        let bytes = match self.part {
            Part::Request => frame.data,
            Part::Response => frame.response?,
        };
        let at = usize::from(self.at);
        let bytes = bytes.get(at..at + self.kind.size(usize::from(self.len)))?;
        if let (Some(invalid), Some(raw)) = (self.invalid, self.kind.raw(bytes))
            && raw == invalid
        {
            return None;
        }
        let value = self.kind.decode(bytes, self.bit)?;
        let label = match &value {
            Value::Number(n) => self
                .labels
                .iter()
                .find(|(raw, _)| *raw as f64 == *n)
                .map(|(_, l)| l),
            Value::Text(_) => None,
        };
        let value = match value {
            Value::Number(n) if self.factor != 1.0 => Value::Number(round(n * self.factor)),
            value => value,
        };
        Some(FieldValue { value, label })
    }
}

/// Removes floating point noise from scaling (e.g. 23 × 0.1).
fn round(x: f64) -> f64 {
    let scaled = x * 1e9;
    #[cfg(feature = "std")]
    let r = scaled.round() / 1e9;
    #[cfg(not(feature = "std"))]
    let r = {
        if !scaled.is_finite() || scaled >= 9.0e18 || scaled <= -9.0e18 {
            return x;
        }
        // half away from zero, as f64::round
        let t = scaled as i64 as f64;
        let frac = scaled - t;
        let rounded = if frac >= 0.5 {
            t + 1.0
        } else if frac <= -0.5 {
            t - 1.0
        } else {
            t
        };
        rounded / 1e9
    };
    if r.is_finite() { r } else { x }
}

/// A message: a command (and optionally addresses and data prefix) with
/// fields.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub name: Str,
    pub src: Option<u8>,
    pub dst: Option<u8>,
    pub pb: u8,
    pub sb: u8,
    /// Expected first data bytes; `None` matches any byte.
    pub prefix: List<Option<u8>>,
    /// Exact number of request data bytes.
    pub len: Option<u16>,
    /// Device name the values belong to (instead of the address's).
    pub device: Option<Str>,
    /// Index into [`Library::types`] for messages of a device file: they
    /// match only telegrams to a device of that type or broadcasts from it.
    pub device_type: Option<u16>,
    pub fields: List<Field>,
}

impl Message {
    fn matches(&self, f: &Frame<'_>, devices: &[Device]) -> bool {
        self.pb == f.pb
            && self.sb == f.sb
            && self.src.is_none_or(|s| s == f.src)
            && self.dst.is_none_or(|d| d == f.dst)
            && self.device_type.is_none_or(|t| {
                type_of(devices, f.dst) == Some(t)
                    || (f.dst == BROADCAST && type_of(devices, f.src) == Some(t))
            })
            && f.data.len() >= self.prefix.len()
            && self
                .prefix
                .iter()
                .zip(f.data)
                .all(|(p, b)| p.is_none_or(|p| p == *b))
            && self.len.is_none_or(|l| usize::from(l) == f.data.len())
    }
}

/// Which telegrams a register entry applies to (by the destination, or the
/// sender of a broadcast).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// Any address.
    Any,
    /// One address (`dst` in the installation file).
    Address(u8),
    /// Addresses with a device of this type (index into
    /// [`Library::types`]).
    Type(u16),
}

/// The fields of one register key.
#[derive(Debug, Clone, PartialEq)]
pub struct RegisterEntry {
    pub scope: Scope,
    pub key: u16,
    pub device: Option<Str>,
    /// Several fields read e.g. single bits of the value.
    pub fields: List<Field>,
}

/// A family of telegrams that differ only in a key after a fixed prefix.
#[derive(Debug, Clone, PartialEq)]
pub struct RegisterSet {
    pub name: Str,
    pub pb: u8,
    pub sb: u8,
    pub prefix: List<Option<u8>>,
    pub key: KeyType,
    pub part: Part,
    /// Name pattern of keys without entry (`{key}`, `{hex}`); `None`:
    /// those are ignored.
    pub unknown: Option<Str>,
    /// The field of keys without entry.
    pub default: Field,
    /// Sorted by (scope, key).
    pub entries: List<RegisterEntry>,
}

impl RegisterSet {
    fn key(&self, f: &Frame<'_>) -> Option<u16> {
        if f.pb != self.pb
            || f.sb != self.sb
            || (self.part == Part::Response && f.response.is_none())
            || f.data.len() < self.prefix.len()
            || !self
                .prefix
                .iter()
                .zip(f.data)
                .all(|(p, b)| p.is_none_or(|p| p == *b))
        {
            return None;
        }
        let rest = &f.data[self.prefix.len()..];
        // a read request ends with the key; a write continues with the value
        let exact = self.part == Part::Response;
        match (self.key, rest) {
            (KeyType::U8, [k]) => Some(u16::from(*k)),
            (KeyType::U8, [k, ..]) if !exact => Some(u16::from(*k)),
            (KeyType::U16, [lo, hi]) => Some(u16::from_le_bytes([*lo, *hi])),
            (KeyType::U16, [lo, hi, ..]) if !exact => Some(u16::from_le_bytes([*lo, *hi])),
            _ => None,
        }
    }

    /// Where the value starts: in the response, or after the key.
    pub fn base(&self) -> usize {
        match self.part {
            Part::Response => 0,
            Part::Request => {
                self.prefix.len()
                    + match self.key {
                        KeyType::U8 => 1,
                        KeyType::U16 => 2,
                    }
            }
        }
    }

    fn entry(&self, scope: Scope, key: u16) -> Option<&RegisterEntry> {
        self.entries
            .binary_search_by(|e| (e.scope, e.key).cmp(&(scope, key)))
            .ok()
            .map(|i| &self.entries[i])
    }
}

/// The compiled definitions.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Library {
    pub types: List<DeviceType>,
    /// In display order.
    pub categories: List<Category>,
    /// Tried in order, before the register sets; the first match wins.
    pub messages: List<Message>,
    pub registers: List<RegisterSet>,
}

/// A device on the bus: its address, name and type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub address: u8,
    pub name: Str,
    /// Index into [`Library::types`].
    pub device_type: Option<u16>,
}

fn type_of(devices: &[Device], address: u8) -> Option<u16> {
    devices
        .iter()
        .find(|d| d.address == address)
        .and_then(|d| d.device_type)
}

/// The device a value belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceName<'a> {
    /// Named by the definitions.
    Named(&'a str),
    /// Not named: shown as `addr_<hex>`.
    Address(u8),
}

impl fmt::Display for DeviceName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeviceName::Named(name) => f.write_str(name),
            DeviceName::Address(a) => write!(f, "addr_{a:02x}"),
        }
    }
}

/// A value decoded with [`Library::decode`].
pub struct ReadingRef<'a> {
    pub field: &'a Field,
    /// For a key without entry: the name pattern and the key.
    pub unknown: Option<(&'a str, u16)>,
    pub value: Value,
    /// Label of the raw value.
    pub label: Option<&'a Text>,
}

impl<'a> ReadingRef<'a> {
    /// The value's name.
    pub fn name(&self) -> Cow<'a, str> {
        match self.unknown {
            None => Cow::Borrowed(match &self.field.name {
                Cow::Borrowed(s) => s,
                Cow::Owned(s) => s.as_str(),
            }),
            Some((pattern, key)) => Cow::Owned(unknown_name(pattern, key)),
        }
    }
}

/// The name of a register key without entry.
pub fn unknown_name(pattern: &str, key: u16) -> String {
    pattern
        .replace("{key}", &alloc::format!("{key}"))
        .replace("{hex}", &alloc::format!("{key:04x}"))
}

/// The values of one telegram, borrowing from the library (`'l`) and the
/// devices (`'d`).
pub struct DecodedRef<'l, 'd> {
    /// Name of the matching message or register set.
    pub message: &'l str,
    pub device: DeviceName<'d>,
    /// The values; fields whose bytes are missing or hold a replacement
    /// value are left out.
    pub readings: Vec<ReadingRef<'l>>,
}

impl Library {
    /// Index of the device type called `name` (e.g. `wolf/cha`).
    pub fn type_index(&self, name: &str) -> Option<u16> {
        self.types
            .iter()
            .position(|t| t.name == name)
            .map(|i| i as u16)
    }

    fn default_device<'d>(devices: &'d [Device], frame: &Frame<'_>) -> DeviceName<'d> {
        let address = if frame.is_master_slave() {
            frame.dst
        } else {
            frame.src
        };
        match devices.iter().find(|d| d.address == address) {
            Some(d) => DeviceName::Named(&d.name),
            None => DeviceName::Address(address),
        }
    }

    /// Decodes `frame` for the installation `devices`; `None` if no
    /// definition matches.
    pub fn decode<'l: 'd, 'd>(
        &'l self,
        devices: &'d [Device],
        frame: &Frame<'_>,
    ) -> Option<DecodedRef<'l, 'd>> {
        let read = |field: &'l Field, unknown| {
            field.read(frame).map(|v| ReadingRef {
                field,
                unknown,
                value: v.value,
                label: v.label,
            })
        };
        if let Some(m) = self.messages.iter().find(|m| m.matches(frame, devices)) {
            return Some(DecodedRef {
                message: &m.name,
                device: match &m.device {
                    Some(d) => DeviceName::Named(d),
                    None => Self::default_device(devices, frame),
                },
                readings: m.fields.iter().filter_map(|f| read(f, None)).collect(),
            });
        }
        for set in self.registers.iter() {
            let Some(key) = set.key(frame) else {
                continue;
            };
            let address = if frame.dst == BROADCAST {
                frame.src
            } else {
                frame.dst
            };
            let entry = set
                .entry(Scope::Address(address), key)
                .or_else(|| type_of(devices, address).and_then(|t| set.entry(Scope::Type(t), key)))
                .or_else(|| set.entry(Scope::Any, key));
            let (readings, device) = match (entry, &set.unknown) {
                (Some(entry), _) => (
                    entry.fields.iter().filter_map(|f| read(f, None)).collect(),
                    entry.device.as_deref(),
                ),
                (None, Some(pattern)) => (
                    read(&set.default, Some((&**pattern, key)))
                        .into_iter()
                        .collect(),
                    None,
                ),
                (None, None) => return None,
            };
            return Some(DecodedRef {
                message: &set.name,
                device: match device {
                    Some(d) => DeviceName::Named(d),
                    None => Self::default_device(devices, frame),
                },
                readings,
            });
        }
        None
    }

    /// All fields, e.g. to size a table of values by [`Field::id`].
    pub fn fields(&self) -> impl Iterator<Item = &Field> {
        self.messages
            .iter()
            .flat_map(|m| m.fields.iter())
            .chain(self.registers.iter().flat_map(|r| {
                core::iter::once(&r.default).chain(r.entries.iter().flat_map(|e| e.fields.iter()))
            }))
    }
}
