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
//! A register set can also take its key and value from several commands,
//! e.g. reads (value in the response) and writes or broadcasts (value in the
//! request after the key):
//!
//! ```toml
//! [[registers]]
//! name = "register"
//! key = "u16"
//! commands = [
//!   { pb = 0x50, sb = 0x22, prefix = "cc" },
//!   { pb = 0x50, sb = 0x23, prefix = "xx", part = "request" },
//! ]
//! ```
//!
//! Entries match the destination address, or the sender of a broadcast.
//! Offsets (`at`) of request values count from the end of the key.
//!
//! Values can be grouped into categories for display: `[[category]]` lists
//! them in display order (`name`, `title`, `collapsed`), and `category` on a
//! field, a message (default for its fields), a register entry or a register
//! set (default for its entries; `unknown_category` for keys without entry)
//! assigns them. When categories are listed, only those may be used.
//!
//! Several register entries may share a key, e.g. to read single bits of a
//! status word: `{ key = 0x3079, name = "pump", type = "bit", bit = 0 }`
//! (bits 8..15 of a 16-bit value: `at = 1`).
//!
//! Numeric values can carry labels, e.g. `values = { 0 = "off", 1 = "on" }`;
//! the label of the raw value (before `factor`) is given with the reading.
//! `text = { en = "...", de = "..." }` describes a value in words.
//!
//! Texts shown to people (`text`, labels, category `title`) are either a
//! string (English) or a table by language, e.g.
//! `values = { 0 = { en = "off", de = "aus" } }`. English is the default:
//! `Reading::label` and `Category::title` are English, the other languages
//! come with [`Texts`].
//!
//! ## Device library
//!
//! Definitions of a device type can live in a file of their own, in a
//! library directory (one folder per manufacturer, e.g. `wolf/cha.toml`).
//! An installation file names the library and binds device types to bus
//! addresses:
//!
//! ```toml
//! library = "../definitions"      # relative to this file
//! include = ["categories", "standard/ebus"]   # library files used as they are
//!
//! [devices]
//! 08 = { name = "heatpump", type = "wolf/cha" }
//! 30 = "controller"
//! ```
//!
//! The messages and registers of a bound device file apply to telegrams to
//! that address (destination), and to broadcasts sent from it; register
//! entries in device files have no `dst`. A device file may start with
//! `[device]` (`title`, `description`). Register sets with the same command,
//! prefix and key type are merged across files. Categories are merged too:
//! included files first, then device files, then the installation file,
//! which can change the title or `collapsed` of a category or add new ones.
//! Messages are tried in this order: installation file, device files,
//! included files.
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
use std::sync::Arc;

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

/// A text in several languages, by language code (`en`, `de`, ...).
pub type Texts = BTreeMap<String, String>;

/// Language of the plain texts (`Reading::label`, `Category::title`).
pub const DEFAULT_LANGUAGE: &str = "en";

/// One decoded value.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub name: String,
    pub value: Value,
    pub unit: Option<String>,
    /// Label of the value (`values` in the definition), if any; English.
    pub label: Option<String>,
    /// The label in all languages given.
    pub label_texts: Option<Arc<Texts>>,
    /// Description of the value (`text`) in all languages given.
    pub text: Option<Arc<Texts>>,
    /// Display category (see [`Definitions::categories`]).
    pub category: Option<String>,
}

/// A display category of values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Category {
    /// Identifier used by `category = "..."`.
    pub name: String,
    /// Display title, English; default: the name.
    pub title: String,
    /// The title in all languages given.
    pub titles: Texts,
    /// Shown collapsed by default (e.g. unknown values).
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
    /// Directory of device files, relative to this file.
    library: Option<String>,
    /// Library files used without address binding.
    #[serde(default)]
    include: Vec<String>,
    /// Description of a device file (documentation only).
    #[allow(dead_code)]
    device: Option<DeviceInfo>,
    #[serde(default)]
    devices: BTreeMap<String, DeviceRef>,
    #[serde(default)]
    category: Vec<CategoryDef>,
    #[serde(default)]
    message: Vec<MessageDef>,
    #[serde(default)]
    registers: Vec<RegisterSetDef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct DeviceInfo {
    title: String,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum DeviceRef {
    Name(String),
    Typed {
        name: String,
        #[serde(rename = "type")]
        kind: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CategoryDef {
    name: String,
    title: Option<Text>,
    collapsed: Option<bool>,
}

/// A text as written in a file: English only, or by language.
#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
enum Text {
    Plain(String),
    Languages(Texts),
}

impl Text {
    fn into_texts(self) -> Result<Texts, String> {
        match self {
            Text::Plain(s) => Ok(Texts::from([(DEFAULT_LANGUAGE.to_string(), s)])),
            Text::Languages(t) if t.contains_key(DEFAULT_LANGUAGE) => Ok(t),
            Text::Languages(t) => Err(format!(
                "text {t:?} lacks the default language {DEFAULT_LANGUAGE}"
            )),
        }
    }
}

type Labels = BTreeMap<String, Text>;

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
    values: Option<Labels>,
    /// Description, by language (`en`, `de`, ...).
    text: Option<Text>,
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
    labels: Option<Labels>,
    text: Option<Text>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterSetDef {
    name: String,
    pb: Option<u8>,
    sb: Option<u8>,
    #[serde(default)]
    prefix: String,
    /// Several commands sharing the entries (instead of pb/sb/prefix).
    #[serde(default)]
    commands: Vec<CommandDef>,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandDef {
    pb: u8,
    sb: u8,
    /// Request data before the key; `xx` matches any byte.
    #[serde(default)]
    prefix: String,
    /// Where the value is: in the response (reads), or in the request
    /// after the key (writes, broadcasts).
    #[serde(default = "response_part")]
    part: Part,
}

fn response_part() -> Part {
    Part::Response
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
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
    bit: Option<u8>,
    category: Option<String>,
    values: Option<Labels>,
    /// Description, by language (`en`, `de`, ...).
    text: Option<Text>,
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
    /// Labels by raw value.
    labels: Vec<(f64, Arc<Texts>)>,
    text: Option<Arc<Texts>>,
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
        if !kind.is_numeric()
            && (opts.factor.is_some() || opts.invalid.is_some() || opts.labels.is_some())
        {
            return Err(format!("{name}: factor/invalid/values need a numeric type"));
        }
        let mut labels = Vec::new();
        for (raw, label) in opts.labels.unwrap_or_default() {
            let raw: i64 = raw
                .parse()
                .map_err(|_| format!("{name}: values: {raw:?} is not an integer"))?;
            let label = label
                .into_texts()
                .map_err(|e| format!("{name}: values: {raw}: {e}"))?;
            labels.push((raw as f64, Arc::new(label)));
        }
        let text = match opts.text {
            Some(t) => Some(Arc::new(
                t.into_texts().map_err(|e| format!("{name}: {e}"))?,
            )),
            None => None,
        };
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
            labels,
            text,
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
        let value = self.kind.decode(bytes, self.bit)?;
        let label_texts = match &value {
            Value::Number(n) => self
                .labels
                .iter()
                .find(|(raw, _)| raw == n)
                .map(|(_, l)| l.clone()),
            Value::Text(_) => None,
        };
        let value = match (value, self.factor) {
            (Value::Number(n), Some(f)) => Value::Number(round(n * f)),
            (value, _) => value,
        };
        Some(Reading {
            name: self.name.clone(),
            value,
            unit: self.unit.clone(),
            label: label_texts
                .as_ref()
                .and_then(|l| l.get(DEFAULT_LANGUAGE).cloned()),
            label_texts,
            text: self.text.clone(),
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
    /// Addresses of a bound device file; empty: any.
    bound: Vec<u8>,
    fields: Vec<Field>,
}

impl Message {
    fn matches(&self, f: &Frame<'_>) -> bool {
        self.pb == f.pb
            && self.sb == f.sb
            && self.src.is_none_or(|s| s == f.src)
            && self.dst.is_none_or(|d| d == f.dst)
            && (self.bound.is_empty()
                || self.bound.contains(&f.dst)
                || (f.dst == BROADCAST && self.bound.contains(&f.src)))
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
    prefix: Vec<Option<u8>>,
    key: KeyType,
    part: Part,
    unknown: Option<String>,
    default: Field,
    /// By (address, key): the destination, or the sender of a broadcast;
    /// address `None` matches any. Several
    /// fields per key read e.g. single bits of the value.
    entries: HashMap<(Option<u8>, u16), Entry>,
}

#[derive(Debug, Clone, Default)]
struct Entry {
    device: Option<String>,
    fields: Vec<Field>,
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
            (KeyType::U8, [k]) => Some(*k as u16),
            (KeyType::U8, [k, ..]) if !exact => Some(*k as u16),
            (KeyType::U16, [lo, hi]) => Some(u16::from_le_bytes([*lo, *hi])),
            (KeyType::U16, [lo, hi, ..]) if !exact => Some(u16::from_le_bytes([*lo, *hi])),
            _ => None,
        }
    }

    /// Where the value starts: in the response, or after the key.
    fn base(&self) -> usize {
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
}

/// Parsed message definitions.
#[derive(Debug, Clone, Default)]
pub struct Definitions {
    devices: HashMap<u8, String>,
    categories: Vec<Category>,
    messages: Vec<Message>,
    registers: Vec<RegisterSet>,
}

#[cfg(test)]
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

fn in_file(origin: &str, e: String) -> String {
    if origin.is_empty() {
        e
    } else {
        format!("{origin}: {e}")
    }
}

fn parse_file(text: &str) -> Result<FileDef, String> {
    toml::from_str(text).map_err(|e| e.to_string())
}

/// One file taking part in the definitions.
struct Source {
    file: FileDef,
    /// Library name (empty for the installation file).
    origin: String,
    /// Bound addresses of a device file; empty: unbound.
    bound: Vec<u8>,
}

impl Definitions {
    /// Reads definitions from a file, with the library files it uses.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, LoadError> {
        let path = path.as_ref();
        let err = |e: String| LoadError(format!("{}: {e}", path.display()));
        let text = std::fs::read_to_string(path).map_err(|e| err(e.to_string()))?;
        let root = parse_file(&text).map_err(err)?;
        let base = path.parent().unwrap_or(Path::new(""));
        let library = root.library.as_ref().map(|l| base.join(l));
        Self::build(root, &mut |name| {
            let Some(dir) = &library else {
                return Err(format!("{name}: no library given"));
            };
            let file = dir.join(format!("{name}.toml"));
            let text =
                std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            parse_file(&text).map_err(|e| format!("{}: {e}", file.display()))
        })
        .map_err(err)
    }

    /// Parses definitions from TOML text (without library).
    pub fn from_toml(text: &str) -> Result<Self, LoadError> {
        Self::from_toml_with_library(text, |name| Err(format!("{name}: no library given")))
    }

    /// Parses definitions from TOML text; `library` returns the text of a
    /// library file by name.
    pub fn from_toml_with_library(
        text: &str,
        mut library: impl FnMut(&str) -> Result<String, String>,
    ) -> Result<Self, LoadError> {
        let root = parse_file(text).map_err(LoadError)?;
        Self::build(root, &mut |name| {
            parse_file(&library(name)?).map_err(|e| format!("{name}: {e}"))
        })
        .map_err(LoadError)
    }

    fn build(
        mut root: FileDef,
        load: &mut dyn FnMut(&str) -> Result<FileDef, String>,
    ) -> Result<Self, String> {
        let mut devices = HashMap::new();
        let mut types: Vec<(String, Vec<u8>)> = Vec::new();
        for (addr, d) in std::mem::take(&mut root.devices) {
            let addr = parse_address(&addr)?;
            let (name, kind) = match d {
                DeviceRef::Name(name) => (name, None),
                DeviceRef::Typed { name, kind } => (name, kind),
            };
            devices.insert(addr, name);
            if let Some(kind) = kind {
                match types.iter_mut().find(|(t, _)| *t == kind) {
                    Some((_, addrs)) => addrs.push(addr),
                    None => types.push((kind, vec![addr])),
                }
            }
        }
        let library_file = |name: &str, load: &mut dyn FnMut(&str) -> Result<FileDef, String>| {
            let file = load(name)?;
            if file.library.is_some() || !file.include.is_empty() || !file.devices.is_empty() {
                return Err(format!(
                    "{name}: library files cannot have library, include or devices"
                ));
            }
            Ok(file)
        };
        let includes = std::mem::take(&mut root.include);
        let mut sources = vec![Source {
            file: root,
            origin: String::new(),
            bound: Vec::new(),
        }];
        for (kind, bound) in types {
            let file = library_file(&kind, load)?;
            sources.push(Source {
                file,
                origin: kind,
                bound,
            });
        }
        let n_bound = sources.len();
        for name in includes {
            let file = library_file(&name, load)?;
            sources.push(Source {
                file,
                origin: name,
                bound: Vec::new(),
            });
        }

        // categories: included files, device files, installation file
        let mut categories: Vec<Category> = Vec::new();
        let order = (n_bound..sources.len()).chain(1..n_bound).chain([0]);
        for i in order {
            let source = &sources[i];
            let mut here = std::collections::HashSet::new();
            for c in &source.file.category {
                if !here.insert(c.name.as_str()) {
                    return Err(in_file(
                        &source.origin,
                        format!("category {} defined twice", c.name),
                    ));
                }
                let titles = match &c.title {
                    Some(t) => Some(t.clone().into_texts().map_err(|e| {
                        in_file(&source.origin, format!("category {}: {e}", c.name))
                    })?),
                    None => None,
                };
                match categories.iter_mut().find(|x| x.name == c.name) {
                    Some(x) => {
                        if let Some(t) = titles {
                            x.title = t[DEFAULT_LANGUAGE].clone();
                            x.titles = t;
                        }
                        if let Some(b) = c.collapsed {
                            x.collapsed = b;
                        }
                    }
                    None => categories.push(Category {
                        name: c.name.clone(),
                        title: titles
                            .as_ref()
                            .map_or_else(|| c.name.clone(), |t| t[DEFAULT_LANGUAGE].clone()),
                        titles: titles.unwrap_or_else(|| {
                            Texts::from([(DEFAULT_LANGUAGE.to_string(), c.name.clone())])
                        }),
                        collapsed: c.collapsed.unwrap_or(false),
                    }),
                }
            }
        }
        let known: std::collections::HashSet<String> =
            categories.iter().map(|c| c.name.clone()).collect();
        let check = |category: &Option<String>| -> Result<Option<String>, String> {
            match category {
                Some(c) if !known.is_empty() && !known.contains(c) => {
                    Err(format!("unknown category {c}"))
                }
                other => Ok(other.clone()),
            }
        };

        let mut messages = Vec::new();
        let mut registers: Vec<RegisterSet> = Vec::new();
        for source in sources {
            let origin = source.origin;
            for m in source.file.message {
                let ctx = |e: String| in_file(&origin, format!("message {}: {e}", m.name));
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
                        labels: f.values,
                        text: f.text,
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
                    bound: source.bound.clone(),
                    fields,
                });
            }

            for r in source.file.registers {
                let ctx = |e: String| in_file(&origin, format!("registers {}: {e}", r.name));
                check(&r.category).map_err(ctx)?;
                let commands = match (r.pb, r.sb, r.commands.is_empty()) {
                    (Some(pb), Some(sb), true) => vec![CommandDef {
                        pb,
                        sb,
                        prefix: r.prefix.clone(),
                        part: Part::Response,
                    }],
                    (None, None, false) if r.prefix.is_empty() => r.commands,
                    _ => return Err(ctx("give either pb, sb (and prefix) or commands".into())),
                };
                let unknown_category = check(&r.unknown_category).map_err(ctx)?;
                let mut defs = Vec::new();
                for e in &r.entries {
                    let opts = FieldOpts {
                        factor: e.factor.or(r.value.factor),
                        unit: e.unit.clone().or_else(|| r.value.unit.clone()),
                        invalid: e.invalid.or(r.value.invalid),
                        bit: e.bit,
                        category: check(&e.category.clone().or_else(|| r.category.clone()))
                            .map_err(ctx)?,
                        labels: e.values.clone(),
                        text: e.text.clone(),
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
                    let addrs: Vec<Option<u8>> = match (e.dst, source.bound.as_slice()) {
                        (dst, []) => vec![dst],
                        (None, bound) => bound.iter().map(|a| Some(*a)).collect(),
                        (Some(_), _) => {
                            return Err(ctx(format!("{}: no dst in device files", e.name)));
                        }
                    };
                    defs.push((e, field, addrs));
                }
                for cmd in commands {
                    let prefix = parse_pattern(&cmd.prefix).map_err(ctx)?;
                    // register sets of the same command are merged
                    let i = match registers.iter().position(|s| {
                        s.pb == cmd.pb
                            && s.sb == cmd.sb
                            && s.prefix == prefix
                            && s.key == r.key
                            && s.part == cmd.part
                    }) {
                        Some(i) => i,
                        None => {
                            let set = RegisterSet {
                                name: r.name.clone(),
                                pb: cmd.pb,
                                sb: cmd.sb,
                                prefix,
                                key: r.key,
                                part: cmd.part,
                                unknown: None,
                                default: Field::new(
                                    "value".into(),
                                    r.value.kind,
                                    r.value.at,
                                    Part::Response,
                                    FieldOpts::default(),
                                )
                                .map_err(ctx)?,
                                entries: HashMap::new(),
                            };
                            registers.push(set);
                            registers.len() - 1
                        }
                    };
                    let set = &mut registers[i];
                    let base = set.base();
                    let place = |mut field: Field| {
                        field.part = cmd.part;
                        field.at += base;
                        field
                    };
                    if set.unknown.is_none() && r.unknown.is_some() {
                        set.unknown = r.unknown.clone();
                        set.default = place(
                            Field::new(
                                "value".into(),
                                r.value.kind,
                                r.value.at,
                                Part::Response,
                                FieldOpts {
                                    category: unknown_category.clone(),
                                    ..r.value.opts()
                                },
                            )
                            .map_err(ctx)?,
                        );
                    }
                    for (e, field, addrs) in &defs {
                        let field = place(field.clone());
                        for addr in addrs {
                            let entry = set.entries.entry((*addr, e.key)).or_default();
                            if entry.fields.iter().any(|f| f.name == field.name)
                                || (!entry.fields.is_empty() && entry.device != e.device)
                            {
                                return Err(ctx(format!(
                                    "duplicate key {:#06x} ({})",
                                    e.key, e.name
                                )));
                            }
                            entry.device = e.device.clone();
                            entry.fields.push(field.clone());
                        }
                    }
                }
            }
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
            let addr = if frame.dst == BROADCAST {
                frame.src
            } else {
                frame.dst
            };
            let entry = set
                .entries
                .get(&(Some(addr), key))
                .or_else(|| set.entries.get(&(None, key)));
            let (readings, device) = match (entry, &set.unknown) {
                (Some(entry), _) => (
                    entry.fields.iter().filter_map(|f| f.read(frame)).collect(),
                    entry.device.clone(),
                ),
                (None, Some(pattern)) => {
                    let mut field = set.default.clone();
                    field.name = pattern
                        .replace("{key}", &key.to_string())
                        .replace("{hex}", &format!("{key:04x}"));
                    (field.read(frame).into_iter().collect(), None)
                }
                (None, None) => return None,
            };
            return Some(Decoded {
                message: set.name.clone(),
                device: device.unwrap_or_else(|| self.default_device(frame)),
                readings,
            });
        }
        None
    }
}

#[cfg(test)]
mod tests;
