//! Decoding of eBUS telegram data into named values.
//!
//! What the bytes of a telegram mean is described in a TOML file:
//!
//! ```toml
//! # Names of the bus participants, by address.
//! [devices]
//! 08 = "boiler"
//! 30 = "controller"
//!
//! # A message: matched by command (and optionally addresses and the first
//! # data bytes; `xx` in `data` matches any byte), with fields read from the
//! # request or response data.
//! [[message]]
//! name = "datetime"
//! pb = 0x07
//! sb = 0x00
//! fields = [
//!   { name = "outside_temp", at = 0, type = "data2b", unit = "°C" },
//!   { name = "hour", at = 4, type = "bcd" },
//! ]
//!
//! # A register set: a family of master-slave requests that differ only in a
//! # key following a fixed prefix of the request data; the response holds
//! # the value.
//! [[registers]]
//! name = "params"
//! pb = 0x50
//! sb = 0x22
//! prefix = "cc"
//! key = "u16"
//! value = { type = "i16", at = 0, invalid = 0x8000 }
//! unknown = "reg_{key}"      # store keys without entry under this name
//! entries = [
//!   { dst = 0x08, key = 0x000c, name = "outside_temp", factor = 0.1, unit = "°C" },
//! ]
//! ```
//!
//! Values can be grouped into categories for display: `[[category]]` lists
//! them in display order (`name`, `title`, `collapsed`), and `category` on a
//! field, a message (default for its fields), a register entry or a register
//! set (default for its entries; `unknown_category` for keys without entry)
//! assigns them. When categories are listed, only those may be used.
//!
//! Offsets (`at`) count data bytes, i.e. after the length byte `NN`.
//! Messages are tried in file order before register sets; the first match
//! wins. Values belong to a device: the message's `device` if given,
//! otherwise the slave for master-slave telegrams and the sender for the
//! others. Devices without a name are called `addr_<hex address>`.

mod types;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::Path;

use ebus_protocol::symbols::{BROADCAST, is_master};
use serde::Deserialize;

pub use types::{DataType, Value};

/// The parts of a telegram that decoding looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame<'a> {
    pub src: u8,
    pub dst: u8,
    pub pb: u8,
    pub sb: u8,
    pub data: &'a [u8],
    pub response: Option<&'a [u8]>,
}

impl Frame<'_> {
    fn is_master_slave(&self) -> bool {
        self.dst != BROADCAST && !is_master(self.dst)
    }
}

/// One decoded value.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub name: String,
    pub value: Value,
    pub unit: Option<String>,
    /// Display category (see [`Definitions::categories`]).
    pub category: Option<String>,
}

/// A display category of values.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Category {
    /// Identifier used by `category = "..."`.
    pub name: String,
    /// Display title; default: the name.
    #[serde(default)]
    pub title: String,
    /// Shown collapsed by default (e.g. unknown values).
    #[serde(default)]
    pub collapsed: bool,
}

/// The values of one telegram.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    /// Name of the matching message or register set.
    pub message: String,
    /// Name of the device the values belong to.
    pub device: String,
    /// The values; fields whose bytes are missing or hold a replacement
    /// value are left out.
    pub readings: Vec<Reading>,
}

/// Error in a definitions file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError(pub String);

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LoadError {}

// ---------------------------------------------------------------- file format

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileDef {
    #[serde(default)]
    devices: BTreeMap<String, String>,
    #[serde(default)]
    category: Vec<Category>,
    #[serde(default)]
    message: Vec<MessageDef>,
    #[serde(default)]
    registers: Vec<RegisterSetDef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageDef {
    name: String,
    src: Option<u8>,
    dst: Option<u8>,
    pb: u8,
    sb: u8,
    /// Hex prefix of the request data; `xx` matches any byte.
    #[serde(default)]
    data: String,
    /// Exact number of request data bytes.
    len: Option<usize>,
    device: Option<String>,
    /// Default category of the fields.
    category: Option<String>,
    #[serde(default)]
    fields: Vec<FieldDef>,
}

#[derive(Deserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
enum Part {
    #[default]
    Request,
    Response,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldDef {
    name: String,
    #[serde(rename = "type")]
    kind: DataType,
    at: usize,
    #[serde(default)]
    part: Part,
    factor: Option<f64>,
    unit: Option<String>,
    bit: Option<u8>,
    len: Option<usize>,
    /// Raw value meaning "no value".
    invalid: Option<u32>,
    category: Option<String>,
}

/// Options shared by message fields and register values.
#[derive(Default, Clone)]
struct FieldOpts {
    factor: Option<f64>,
    unit: Option<String>,
    bit: Option<u8>,
    len: Option<usize>,
    invalid: Option<u32>,
    category: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterSetDef {
    name: String,
    pb: u8,
    sb: u8,
    #[serde(default)]
    prefix: String,
    key: KeyType,
    #[serde(default)]
    value: ValueDef,
    unknown: Option<String>,
    /// Default category of the entries.
    category: Option<String>,
    /// Category of keys without entry.
    unknown_category: Option<String>,
    #[serde(default)]
    entries: Vec<RegisterDef>,
}

#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(rename_all = "lowercase")]
enum KeyType {
    U8,
    U16,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct ValueDef {
    #[serde(rename = "type", default = "default_value_type")]
    kind: DataType,
    #[serde(default)]
    at: usize,
    factor: Option<f64>,
    unit: Option<String>,
    invalid: Option<u32>,
}

impl ValueDef {
    fn opts(&self) -> FieldOpts {
        FieldOpts {
            factor: self.factor,
            unit: self.unit.clone(),
            invalid: self.invalid,
            ..FieldOpts::default()
        }
    }
}

fn default_value_type() -> DataType {
    DataType::I16
}

impl Default for ValueDef {
    fn default() -> Self {
        Self {
            kind: default_value_type(),
            at: 0,
            factor: None,
            unit: None,
            invalid: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterDef {
    dst: Option<u8>,
    key: u16,
    name: String,
    device: Option<String>,
    #[serde(rename = "type")]
    kind: Option<DataType>,
    at: Option<usize>,
    factor: Option<f64>,
    unit: Option<String>,
    invalid: Option<u32>,
    category: Option<String>,
}

// ---------------------------------------------------------------- compiled form

#[derive(Debug, Clone)]
struct Field {
    name: String,
    kind: DataType,
    at: usize,
    part: Part,
    factor: Option<f64>,
    unit: Option<String>,
    bit: u8,
    len: usize,
    invalid: Option<u32>,
    category: Option<String>,
}

impl Field {
    fn new(
        name: String,
        kind: DataType,
        at: usize,
        part: Part,
        opts: FieldOpts,
    ) -> Result<Self, String> {
        if name.is_empty() {
            return Err("empty field name".into());
        }
        let bit = match (kind, opts.bit) {
            (DataType::Bit, Some(b)) if b < 8 => b,
            (DataType::Bit, _) => return Err(format!("{name}: type bit needs bit = 0..7")),
            (_, Some(_)) => return Err(format!("{name}: bit only applies to type bit")),
            (_, None) => 0,
        };
        let len = match (kind, opts.len) {
            (DataType::Hex | DataType::Ascii, Some(l)) if l > 0 => l,
            (DataType::Hex | DataType::Ascii, _) => {
                return Err(format!("{name}: type {kind:?} needs len > 0"));
            }
            (_, Some(_)) => return Err(format!("{name}: len only applies to hex and ascii")),
            (_, None) => 0,
        };
        if !kind.is_numeric() && (opts.factor.is_some() || opts.invalid.is_some()) {
            return Err(format!("{name}: factor/invalid need a numeric type"));
        }
        Ok(Self {
            name,
            kind,
            at,
            part,
            factor: opts.factor,
            unit: opts.unit,
            bit,
            len,
            invalid: opts.invalid,
            category: opts.category,
        })
    }

    fn read(&self, frame: &Frame<'_>) -> Option<Reading> {
        let bytes = match self.part {
            Part::Request => frame.data,
            Part::Response => frame.response?,
        };
        let bytes = bytes.get(self.at..self.at + self.kind.size(self.len))?;
        if let (Some(invalid), Some(raw)) = (self.invalid, self.kind.raw(bytes))
            && raw == invalid
        {
            return None;
        }
        let value = match (self.kind.decode(bytes, self.bit)?, self.factor) {
            (Value::Number(n), Some(f)) => Value::Number(round(n * f)),
            (value, _) => value,
        };
        Some(Reading {
            name: self.name.clone(),
            value,
            unit: self.unit.clone(),
            category: self.category.clone(),
        })
    }
}

/// Removes floating point noise from scaling (e.g. 23 × 0.1).
fn round(x: f64) -> f64 {
    let r = (x * 1e9).round() / 1e9;
    if r.is_finite() { r } else { x }
}

#[derive(Debug, Clone)]
struct Message {
    name: String,
    src: Option<u8>,
    dst: Option<u8>,
    pb: u8,
    sb: u8,
    /// Expected first data bytes; `None` matches any byte.
    prefix: Vec<Option<u8>>,
    len: Option<usize>,
    device: Option<String>,
    fields: Vec<Field>,
}

impl Message {
    fn matches(&self, f: &Frame<'_>) -> bool {
        self.pb == f.pb
            && self.sb == f.sb
            && self.src.is_none_or(|s| s == f.src)
            && self.dst.is_none_or(|d| d == f.dst)
            && f.data.len() >= self.prefix.len()
            && self
                .prefix
                .iter()
                .zip(f.data)
                .all(|(p, b)| p.is_none_or(|p| p == *b))
            && self.len.is_none_or(|l| l == f.data.len())
    }
}

#[derive(Debug, Clone)]
struct RegisterSet {
    name: String,
    pb: u8,
    sb: u8,
    prefix: Vec<u8>,
    key: KeyType,
    unknown: Option<String>,
    default: Field,
    /// By (destination, key); destination `None` matches any.
    entries: HashMap<(Option<u8>, u16), (Field, Option<String>)>,
}

impl RegisterSet {
    fn key(&self, f: &Frame<'_>) -> Option<u16> {
        if f.pb != self.pb || f.sb != self.sb || f.response.is_none() {
            return None;
        }
        let rest = f.data.strip_prefix(self.prefix.as_slice())?;
        match (self.key, rest) {
            (KeyType::U8, [k]) => Some(*k as u16),
            (KeyType::U16, [lo, hi]) => Some(u16::from_le_bytes([*lo, *hi])),
            _ => None,
        }
    }
}

/// Parsed message definitions.
#[derive(Debug, Clone, Default)]
pub struct Definitions {
    devices: HashMap<u8, String>,
    categories: Vec<Category>,
    messages: Vec<Message>,
    registers: Vec<RegisterSet>,
}

fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if !s.len().is_multiple_of(2) {
        return Err(format!("odd number of hex digits: {s:?}"));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| format!("not hex: {s:?}")))
        .collect()
}

/// Hex bytes where `xx` stands for any byte.
fn parse_pattern(s: &str) -> Result<Vec<Option<u8>>, String> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return Err(format!("not a hex pattern: {s:?}"));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| match &s[i..i + 2] {
            "xx" | "XX" => Ok(None),
            byte => u8::from_str_radix(byte, 16)
                .map(Some)
                .map_err(|_| format!("not a hex pattern: {s:?}")),
        })
        .collect()
}

fn parse_address(s: &str) -> Result<u8, String> {
    let digits = s.strip_prefix("0x").unwrap_or(s);
    u8::from_str_radix(digits, 16).map_err(|_| format!("not a hex address: {s:?}"))
}

impl Definitions {
    /// Reads definitions from a file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, LoadError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .map_err(|e| LoadError(format!("{}: {e}", path.display())))?;
        Self::from_toml(&text).map_err(|e| LoadError(format!("{}: {e}", path.display())))
    }

    /// Parses definitions from TOML text.
    pub fn from_toml(text: &str) -> Result<Self, LoadError> {
        let file: FileDef = toml::from_str(text).map_err(|e| LoadError(e.to_string()))?;
        Self::compile(file).map_err(LoadError)
    }

    fn compile(file: FileDef) -> Result<Self, String> {
        let mut devices = HashMap::new();
        for (addr, name) in file.devices {
            devices.insert(parse_address(&addr)?, name);
        }

        let mut categories = file.category;
        for c in &mut categories {
            if c.title.is_empty() {
                c.title = c.name.clone();
            }
        }
        let mut seen = std::collections::HashSet::new();
        for c in &categories {
            if !seen.insert(c.name.clone()) {
                return Err(format!("category {} defined twice", c.name));
            }
        }
        let check = |category: &Option<String>| -> Result<Option<String>, String> {
            match category {
                Some(c) if !categories.is_empty() && !seen.contains(c) => {
                    Err(format!("unknown category {c}"))
                }
                other => Ok(other.clone()),
            }
        };

        let mut messages = Vec::new();
        for m in file.message {
            let ctx = |e: String| format!("message {}: {e}", m.name);
            check(&m.category).map_err(ctx)?;
            let mut fields = Vec::new();
            for f in m.fields {
                let opts = FieldOpts {
                    factor: f.factor,
                    unit: f.unit,
                    bit: f.bit,
                    len: f.len,
                    invalid: f.invalid,
                    category: check(&f.category.or_else(|| m.category.clone())).map_err(ctx)?,
                };
                fields.push(Field::new(f.name, f.kind, f.at, f.part, opts).map_err(ctx)?);
            }
            messages.push(Message {
                prefix: parse_pattern(&m.data).map_err(ctx)?,
                name: m.name,
                src: m.src,
                dst: m.dst,
                pb: m.pb,
                sb: m.sb,
                len: m.len,
                device: m.device,
                fields,
            });
        }

        let mut registers = Vec::new();
        for r in file.registers {
            let ctx = |e: String| format!("registers {}: {e}", r.name);
            check(&r.category).map_err(ctx)?;
            let default = Field::new(
                "value".into(),
                r.value.kind,
                r.value.at,
                Part::Response,
                FieldOpts {
                    category: check(&r.unknown_category).map_err(ctx)?,
                    ..r.value.opts()
                },
            )
            .map_err(ctx)?;
            let mut entries = HashMap::new();
            for e in r.entries {
                let opts = FieldOpts {
                    factor: e.factor.or(r.value.factor),
                    unit: e.unit.or_else(|| r.value.unit.clone()),
                    invalid: e.invalid.or(r.value.invalid),
                    category: check(&e.category.or_else(|| r.category.clone())).map_err(ctx)?,
                    ..FieldOpts::default()
                };
                let field = Field::new(
                    e.name.clone(),
                    e.kind.unwrap_or(r.value.kind),
                    e.at.unwrap_or(r.value.at),
                    Part::Response,
                    opts,
                )
                .map_err(ctx)?;
                if entries.insert((e.dst, e.key), (field, e.device)).is_some() {
                    return Err(ctx(format!("duplicate key {:#06x} ({})", e.key, e.name)));
                }
            }
            registers.push(RegisterSet {
                prefix: parse_hex(&r.prefix).map_err(ctx)?,
                name: r.name,
                pb: r.pb,
                sb: r.sb,
                key: r.key,
                unknown: r.unknown,
                default,
                entries,
            });
        }

        Ok(Self {
            devices,
            categories,
            messages,
            registers,
        })
    }

    /// The display categories, in display order.
    pub fn categories(&self) -> &[Category] {
        &self.categories
    }

    /// Name of the device at `address`.
    pub fn device_name(&self, address: u8) -> String {
        match self.devices.get(&address) {
            Some(name) => name.clone(),
            None => format!("addr_{address:02x}"),
        }
    }

    fn default_device(&self, frame: &Frame<'_>) -> String {
        self.device_name(if frame.is_master_slave() {
            frame.dst
        } else {
            frame.src
        })
    }

    /// Decodes `frame`; `None` if no definition matches.
    pub fn decode(&self, frame: &Frame<'_>) -> Option<Decoded> {
        if let Some(m) = self.messages.iter().find(|m| m.matches(frame)) {
            return Some(Decoded {
                message: m.name.clone(),
                device: m
                    .device
                    .clone()
                    .unwrap_or_else(|| self.default_device(frame)),
                readings: m.fields.iter().filter_map(|f| f.read(frame)).collect(),
            });
        }
        for set in &self.registers {
            let Some(key) = set.key(frame) else {
                continue;
            };
            let entry = set
                .entries
                .get(&(Some(frame.dst), key))
                .or_else(|| set.entries.get(&(None, key)));
            let (field, device) = match (entry, &set.unknown) {
                (Some((field, device)), _) => (field.clone(), device.clone()),
                (None, Some(pattern)) => {
                    let mut field = set.default.clone();
                    field.name = pattern
                        .replace("{key}", &key.to_string())
                        .replace("{hex}", &format!("{key:04x}"));
                    (field, None)
                }
                (None, None) => return None,
            };
            return Some(Decoded {
                message: set.name.clone(),
                device: device.unwrap_or_else(|| self.default_device(frame)),
                readings: field.read(frame).into_iter().collect(),
            });
        }
        None
    }
}

#[cfg(test)]
mod tests;
