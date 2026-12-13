//! The compiled form of the definitions, and decoding with it.
//!
//! Everything here works without `std`: strings and lists are [`Str`]s and
//! [`List`]s (borrowed or owned, like a `Cow`), so a [`Library`] is either
//! built at run time from TOML files (`std` feature, owned) or generated at
//! build time as a `static` (borrowed, in flash; see the `codegen`
//! feature). Decoding borrows from the library and allocates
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

pub use crate::compact::{List, Str};

/// The languages of a [`Text`], in the order of its slots.
pub const LANGUAGES: &[&str] = &["en", "de"];
/// Separates the languages of a [`Text`].
pub const TEXT_SEPARATOR: char = '\u{1e}';

/// A text in several languages in one string (compact in flash): the texts
/// in the order of [`LANGUAGES`], separated by [`TEXT_SEPARATOR`] (␞):
/// `Outside temperature␞Außentemperatur`. A missing language is an empty
/// slot; trailing empty slots may be omitted.
#[derive(Debug, Clone, PartialEq)]
pub struct Text(pub Str);

impl Text {
    /// (language, text) pairs of the languages given, English first.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        LANGUAGES
            .iter()
            .copied()
            .zip(self.0.split(TEXT_SEPARATOR))
            .filter(|(_, t)| !t.is_empty())
    }

    /// The English text (empty if none).
    pub fn en(&self) -> &str {
        self.0.split(TEXT_SEPARATOR).next().unwrap_or("")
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
    /// Offset in the data bytes of `part`; in a register set (entries and
    /// default), from where the value starts ([`RegisterSet::base`]).
    pub at: u16,
    /// Request or response; in a register set always `Response` and not
    /// used: the set's [`RegisterSet::part`] applies, so the read and the
    /// write command of a register share their fields (and field ids).
    pub part: Part,
    /// Scale of numeric values.
    pub factor: Factor,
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
    /// Reads the value of a message field from `frame`; `None` if the bytes
    /// are missing or hold a replacement value.
    pub fn read(&self, frame: &Frame<'_>) -> Option<FieldValue<'_>> {
        self.read_in(frame, self.part, 0)
    }

    /// Reads the value from `part` of `frame`, `at` counted from `base`
    /// (the fields of a register set: [`RegisterSet::part`],
    /// [`RegisterSet::base`]).
    pub fn read_in(&self, frame: &Frame<'_>, part: Part, base: usize) -> Option<FieldValue<'_>> {
        let bytes = match part {
            Part::Request => frame.data,
            Part::Response => frame.response?,
        };
        let at = base + usize::from(self.at);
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
            Value::Number(n) if self.factor != Factor::ONE => {
                Value::Number(round(self.factor.apply(n)))
            }
            value => value,
        };
        Some(FieldValue { value, label })
    }
}

/// The scale of a numeric value as an exact fraction: `0.1` is 1/10, and
/// the value is divided by 10 (no binary approximation of 0.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Factor {
    pub num: i32,
    pub den: u32,
}

impl Factor {
    pub const ONE: Factor = Factor { num: 1, den: 1 };

    /// `x` scaled.
    pub fn apply(self, x: f64) -> f64 {
        x * f64::from(self.num) / f64::from(self.den)
    }

    pub fn to_f64(self) -> f64 {
        f64::from(self.num) / f64::from(self.den)
    }

    /// The simplest fraction within 10⁻⁹ (relative) of `x`, e.g. 1/255 for
    /// 0.003921568627; `None` if there is none with a 32-bit numerator and
    /// denominator.
    pub fn from_f64(x: f64) -> Option<Factor> {
        if !x.is_finite() {
            return None;
        }
        let tolerance = x.abs() * 1e-9;
        // continued fraction convergents h/k of |x|
        let (mut h0, mut h1, mut k0, mut k1) = (0.0_f64, 1.0_f64, 1.0_f64, 0.0_f64);
        let mut rest = x.abs();
        for _ in 0..64 {
            let a = floor(rest);
            let (h, k) = (a * h1 + h0, a * k1 + k0);
            if h > f64::from(i32::MAX) || k > f64::from(u32::MAX) {
                return None;
            }
            (h0, h1, k0, k1) = (h1, h, k1, k);
            if (h / k - x.abs()).abs() <= tolerance {
                let num = h as i32;
                return Some(Factor {
                    num: if x < 0.0 { -num } else { num },
                    den: k as u32,
                });
            }
            rest = 1.0 / (rest - a);
            if !rest.is_finite() {
                return None;
            }
        }
        None
    }
}

/// `x.floor()` for x ≥ 0 (also without `std`).
fn floor(x: f64) -> f64 {
    if x >= 9.0e15 { x } else { x as u64 as f64 }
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
    pub key: u16,
    /// Several fields read e.g. single bits of the value.
    pub fields: List<Field>,
}

/// The register entries of one scope and device name.
#[derive(Debug, Clone, PartialEq)]
pub struct EntryGroup {
    pub scope: Scope,
    /// Device name the values belong to (instead of the address's).
    pub device: Option<Str>,
    /// Sorted by key.
    pub entries: List<RegisterEntry>,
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
    /// Sorted by (scope, device).
    pub groups: List<EntryGroup>,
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

    /// The entry of `key` in the groups of `scope`, with its group.
    fn entry(&self, scope: Scope, key: u16) -> Option<(&EntryGroup, &RegisterEntry)> {
        let start = self.groups.partition_point(|g| g.scope < scope);
        self.groups[start..]
            .iter()
            .take_while(|g| g.scope == scope)
            .find_map(|g| {
                g.entries
                    .binary_search_by_key(&key, |e| e.key)
                    .ok()
                    .map(|i| (g, &g.entries[i]))
            })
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

/// The tables of one device type, generated at run time into flash at the
/// place they are mapped to (`layout`): its messages and register sets
/// (only its own groups), merged into a [`Library`] by
/// [`Library::combine`].
#[derive(Debug)]
pub struct DeviceTable {
    pub device_type: DeviceType,
    /// Index of the type in the combined library (baked into
    /// [`Message::device_type`] and [`Scope::Type`] of the tables).
    pub type_index: u16,
    pub messages: List<Message>,
    pub registers: List<RegisterSet>,
}

impl Library {
    /// `base` with the device tables merged in: the types at their
    /// [`DeviceTable::type_index`] (gaps get an unnamed placeholder), their
    /// messages before those of `base` (as the loader orders device files
    /// before included files), their register groups added to the
    /// set of the same command (or a set of their own). Borrows the tables
    /// (nothing is copied but the list headers).
    ///
    /// Errors: a table whose type index is taken by `base`.
    pub fn combine(base: &Library, tables: &[&DeviceTable]) -> Result<Library, &'static str> {
        let mut types: Vec<DeviceType> = base.types.to_vec();
        // like the loader: the messages of device files before the general
        // (included) ones, so a device's own definition wins
        let mut messages: Vec<Message> = Vec::new();
        let mut registers: Vec<RegisterSet> = base.registers.to_vec();
        let mut groups: Vec<Vec<EntryGroup>> =
            base.registers.iter().map(|r| r.groups.to_vec()).collect();
        let mut sorted: Vec<&DeviceTable> = tables.to_vec();
        crate::sort::sort_by_key(&mut sorted, |t| t.type_index);
        for t in sorted {
            let i = usize::from(t.type_index);
            if i < base.types.len() {
                return Err("device table index taken by a built-in type");
            }
            while types.len() <= i {
                types.push(DeviceType {
                    name: Str::from_static(""),
                    title: Str::from_static(""),
                    description: Str::from_static(""),
                });
            }
            if !types[i].name.is_empty() {
                return Err("two device tables with the same index");
            }
            types[i] = t.device_type.clone();
            messages.extend(t.messages.iter().cloned());
            for r in t.registers.iter() {
                let same = registers.iter().position(|s| {
                    s.pb == r.pb
                        && s.sb == r.sb
                        && *s.prefix == *r.prefix
                        && s.key == r.key
                        && s.part == r.part
                });
                match same {
                    Some(k) => {
                        if registers[k].unknown.is_none() && r.unknown.is_some() {
                            registers[k].unknown = r.unknown.clone();
                            registers[k].default = r.default.clone();
                        }
                        groups[k].extend(r.groups.iter().cloned());
                    }
                    None => {
                        registers.push(r.clone());
                        groups.push(r.groups.to_vec());
                    }
                }
            }
        }
        messages.extend(base.messages.iter().cloned());
        for (set, mut g) in registers.iter_mut().zip(groups) {
            crate::sort::sort_by(&mut g, |a, b| {
                (a.scope, a.device.as_deref()) < (b.scope, b.device.as_deref())
            });
            set.groups = g.into();
        }
        Ok(Library {
            types: types.into(),
            categories: base.categories.clone(),
            messages: messages.into(),
            registers: registers.into(),
        })
    }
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
            None => Cow::Borrowed(self.field.name.as_str()),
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
        let read_in = |field: &'l Field, unknown, part, base| {
            field.read_in(frame, part, base).map(|v| ReadingRef {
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
                readings: m
                    .fields
                    .iter()
                    .filter_map(|f| read_in(f, None, f.part, 0))
                    .collect(),
            });
        }
        for set in self.registers.iter() {
            let Some(key) = set.key(frame) else {
                continue;
            };
            let (part, base) = (set.part, set.base());
            let read = |f, unknown| read_in(f, unknown, part, base);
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
                (Some((group, entry)), _) => (
                    entry.fields.iter().filter_map(|f| read(f, None)).collect(),
                    group.device.as_deref(),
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
                core::iter::once(&r.default).chain(
                    r.groups
                        .iter()
                        .flat_map(|g| g.entries.iter())
                        .flat_map(|e| e.fields.iter()),
                )
            }))
    }
}
