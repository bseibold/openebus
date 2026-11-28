//! Loading definitions from TOML files, and the owned decoding API
//! (feature `std`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;

use crate::table::{self, Device, KeyType, Library, Part, Scope, Text as TableText};
use crate::{DataType, Frame, Value};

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
    /// Description of a device file.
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
            Text::Languages(t) if t.contains_key(DEFAULT_LANGUAGE) => {
                check_languages(&t)?;
                Ok(t)
            }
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

// ---------------------------------------------------------------- compiling

/// The table form of `t`; refuses unknown languages and the separator
/// character.
fn texts_to_table(t: &Texts) -> Result<TableText, String> {
    check_languages(t)?;
    let mut slots: Vec<&str> = table::LANGUAGES
        .iter()
        .map(|l| t.get(*l).map_or("", String::as_str))
        .collect();
    while slots.last() == Some(&"") {
        slots.pop();
    }
    if let Some(text) = slots.iter().find(|s| s.contains(table::TEXT_SEPARATOR)) {
        return Err(format!(
            "text {text:?}: control character 1e is not allowed"
        ));
    }
    Ok(TableText(Into::into(
        slots.join(&table::TEXT_SEPARATOR.to_string()),
    )))
}

/// Refuses languages the table cannot hold.
fn check_languages(t: &Texts) -> Result<(), String> {
    match t.keys().find(|l| !table::LANGUAGES.contains(&l.as_str())) {
        Some(l) => Err(format!(
            "unknown language {l:?} (supported: {})",
            table::LANGUAGES.join(", ")
        )),
        None => Ok(()),
    }
}

fn table_to_texts(t: &TableText) -> Texts {
    t.iter()
        .map(|(l, s)| (l.to_string(), s.to_string()))
        .collect()
}

/// Builds a table field (id assigned later).
fn new_field(
    name: String,
    kind: DataType,
    at: usize,
    part: Part,
    opts: FieldOpts,
    categories: &HashMap<String, u16>,
) -> Result<table::Field, String> {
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
        (DataType::Hex | DataType::Ascii, Some(l)) if l > 0 && l <= 255 => l as u8,
        (DataType::Hex | DataType::Ascii, _) => {
            return Err(format!("{name}: type {kind:?} needs len 1..255"));
        }
        (_, Some(_)) => return Err(format!("{name}: len only applies to hex and ascii")),
        (_, None) => 0,
    };
    if !kind.is_numeric()
        && (opts.factor.is_some() || opts.invalid.is_some() || opts.labels.is_some())
    {
        return Err(format!("{name}: factor/invalid/values need a numeric type"));
    }
    let at = u16::try_from(at).map_err(|_| format!("{name}: at too large"))?;
    let mut labels = Vec::new();
    for (raw, label) in opts.labels.unwrap_or_default() {
        let raw: i32 = raw
            .parse()
            .map_err(|_| format!("{name}: values: {raw:?} is not a 32-bit integer"))?;
        let label = label
            .into_texts()
            .map_err(|e| format!("{name}: values: {raw}: {e}"))?;
        labels.push((
            raw,
            texts_to_table(&label).map_err(|e| format!("{name}: {e}"))?,
        ));
    }
    // the file order of labels was by string key; keep numeric order
    labels.sort_by_key(|(raw, _)| *raw);
    let text = match opts.text {
        Some(t) => Some(
            texts_to_table(&t.into_texts().map_err(|e| format!("{name}: {e}"))?)
                .map_err(|e| format!("{name}: {e}"))?,
        ),
        None => None,
    };
    let category = opts.category.map(|c| categories[&c]);
    let factor = match opts.factor {
        None => table::Factor::ONE,
        Some(x) => table::Factor::from_f64(x)
            .ok_or_else(|| format!("{name}: factor {x} is not a fraction of 32-bit integers"))?,
    };
    Ok(table::Field {
        id: 0,
        name: Into::into(name),
        kind,
        at,
        part,
        factor,
        unit: opts.unit.map(Into::into),
        bit,
        len,
        invalid: opts.invalid,
        category,
        labels: Into::into(labels),
        text,
    })
}

#[cfg(test)]
pub(crate) fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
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
    /// Index of the device type of a device file.
    device_type: Option<u16>,
}

/// A register set while it is built.
struct SetBuilder {
    set: table::RegisterSet,
    entries: BTreeMap<(Scope, u16), (Option<String>, Vec<table::Field>)>,
}

/// Parsed message definitions, with the devices of the installation.
#[derive(Debug, Clone, Default)]
pub struct Definitions {
    library: Library,
    devices: Vec<Device>,
    categories: Vec<Category>,
}

impl Definitions {
    /// Reads definitions from a file, with the library files it uses.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, LoadError> {
        Self::load_with_types(path, &[])
    }

    /// Like [`Self::load`], and compiles the device files `types` too,
    /// bound or not (e.g. for a library to bind at run time; see the
    /// `codegen` feature).
    pub fn load_with_types(path: impl AsRef<Path>, types: &[&str]) -> Result<Self, LoadError> {
        let path = path.as_ref();
        let err = |e: String| LoadError(format!("{}: {e}", path.display()));
        let text = std::fs::read_to_string(path).map_err(|e| err(e.to_string()))?;
        let root = parse_file(&text).map_err(err)?;
        let base = path.parent().unwrap_or(Path::new(""));
        let library = root.library.as_ref().map(|l| base.join(l));
        Self::build(
            root,
            &mut |name| {
                let Some(dir) = &library else {
                    return Err(format!("{name}: no library given"));
                };
                let file = dir.join(format!("{name}.toml"));
                let text = std::fs::read_to_string(&file)
                    .map_err(|e| format!("{}: {e}", file.display()))?;
                parse_file(&text).map_err(|e| format!("{}: {e}", file.display()))
            },
            types,
        )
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
        library: impl FnMut(&str) -> Result<String, String>,
    ) -> Result<Self, LoadError> {
        Self::from_toml_with_types(text, library, &[])
    }

    /// Like [`Self::from_toml_with_library`], and compiles the device files
    /// `types` too, bound or not.
    pub fn from_toml_with_types(
        text: &str,
        mut library: impl FnMut(&str) -> Result<String, String>,
        types: &[&str],
    ) -> Result<Self, LoadError> {
        let root = parse_file(text).map_err(LoadError)?;
        Self::build(
            root,
            &mut |name| parse_file(&library(name)?).map_err(|e| format!("{name}: {e}")),
            types,
        )
        .map_err(LoadError)
    }

    fn build(
        mut root: FileDef,
        load: &mut dyn FnMut(&str) -> Result<FileDef, String>,
        extra_types: &[&str],
    ) -> Result<Self, String> {
        let mut bindings: Vec<(u8, String, Option<String>)> = Vec::new();
        let mut type_names: Vec<String> = Vec::new();
        for (addr, d) in std::mem::take(&mut root.devices) {
            let addr = parse_address(&addr)?;
            let (name, kind) = match d {
                DeviceRef::Name(name) => (name, None),
                DeviceRef::Typed { name, kind } => (name, kind),
            };
            if let Some(kind) = &kind
                && !type_names.contains(kind)
            {
                type_names.push(kind.clone());
            }
            bindings.push((addr, name, kind));
        }
        for t in extra_types {
            if !type_names.iter().any(|n| n == t) {
                type_names.push(t.to_string());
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
            device_type: None,
        }];
        let mut types = Vec::new();
        for (i, kind) in type_names.iter().enumerate() {
            let file = library_file(kind, load)?;
            let (title, description) = file
                .device
                .as_ref()
                .map(|d| (d.title.clone(), d.description.clone()))
                .unwrap_or_default();
            types.push(table::DeviceType {
                name: Into::into(kind.clone()),
                title: Into::into(title),
                description: Into::into(description),
            });
            sources.push(Source {
                file,
                origin: kind.clone(),
                device_type: Some(i as u16),
            });
        }
        let n_bound = sources.len();
        for name in includes {
            let file = library_file(&name, load)?;
            sources.push(Source {
                file,
                origin: name,
                device_type: None,
            });
        }
        let devices = bindings
            .into_iter()
            .map(|(address, name, kind)| Device {
                address,
                name: Into::into(name),
                device_type: kind
                    .and_then(|k| type_names.iter().position(|n| *n == k))
                    .map(|i| i as u16),
            })
            .collect();

        // categories: included files, device files, installation file
        let mut categories: Vec<Category> = Vec::new();
        let order = (n_bound..sources.len()).chain(1..n_bound).chain([0]);
        for i in order {
            let source = &sources[i];
            let mut here = HashSet::new();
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
        let listed = !categories.is_empty();
        let check = |category: &Option<String>| -> Result<Option<String>, String> {
            match category {
                Some(c) if listed && !categories.iter().any(|x| x.name == *c) => {
                    Err(format!("unknown category {c}"))
                }
                other => Ok(other.clone()),
            }
        };
        // without a category list any name is fine: those become categories
        // of the table only (not listed by `categories()`)
        let mut table_categories: Vec<table::Category> = categories
            .iter()
            .map(|c| {
                Ok(table::Category {
                    name: Into::into(c.name.clone()),
                    title: texts_to_table(&c.titles)
                        .map_err(|e| format!("category {}: {e}", c.name))?,
                    collapsed: c.collapsed,
                })
            })
            .collect::<Result<_, String>>()?;
        if !listed {
            for name in used_categories(&sources) {
                if !table_categories.iter().any(|c| c.name == name) {
                    table_categories.push(table::Category {
                        title: texts_to_table(&Texts::from([(
                            DEFAULT_LANGUAGE.to_string(),
                            name.clone(),
                        )]))?,
                        name: Into::into(name),
                        collapsed: false,
                    });
                }
            }
        }
        let index: HashMap<String, u16> = table_categories
            .iter()
            .enumerate()
            .map(|(i, c)| (c.name.to_string(), i as u16))
            .collect();

        let mut messages = Vec::new();
        let mut registers: Vec<SetBuilder> = Vec::new();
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
                    fields
                        .push(new_field(f.name, f.kind, f.at, f.part, opts, &index).map_err(ctx)?);
                }
                let len = match m.len {
                    Some(l) => Some(u16::try_from(l).map_err(|_| ctx("len too large".into()))?),
                    None => None,
                };
                messages.push(table::Message {
                    prefix: Into::into(parse_pattern(&m.data).map_err(ctx)?),
                    name: Into::into(m.name),
                    src: m.src,
                    dst: m.dst,
                    pb: m.pb,
                    sb: m.sb,
                    len,
                    device: m.device.map(Into::into),
                    device_type: source.device_type,
                    fields: Into::into(fields),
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
                    let field = new_field(
                        e.name.clone(),
                        e.kind.unwrap_or(r.value.kind),
                        e.at.unwrap_or(r.value.at),
                        Part::Response,
                        opts,
                        &index,
                    )
                    .map_err(ctx)?;
                    let scope = match (e.dst, source.device_type) {
                        (Some(_), Some(_)) => {
                            return Err(ctx(format!("{}: no dst in device files", e.name)));
                        }
                        (Some(dst), None) => Scope::Address(dst),
                        (None, Some(t)) => Scope::Type(t),
                        (None, None) => Scope::Any,
                    };
                    defs.push((e, field, scope));
                }
                for cmd in commands {
                    let prefix = parse_pattern(&cmd.prefix).map_err(ctx)?;
                    // register sets of the same command are merged
                    let i = match registers.iter().position(|s| {
                        s.set.pb == cmd.pb
                            && s.set.sb == cmd.sb
                            && *s.set.prefix == *prefix
                            && s.set.key == r.key
                            && s.set.part == cmd.part
                    }) {
                        Some(i) => i,
                        None => {
                            let set = table::RegisterSet {
                                name: Into::into(r.name.clone()),
                                pb: cmd.pb,
                                sb: cmd.sb,
                                prefix: Into::into(prefix),
                                key: r.key,
                                part: cmd.part,
                                unknown: None,
                                default: new_field(
                                    "value".into(),
                                    r.value.kind,
                                    r.value.at,
                                    Part::Response,
                                    FieldOpts::default(),
                                    &index,
                                )
                                .map_err(ctx)?,
                                groups: Into::into(Vec::new()),
                            };
                            registers.push(SetBuilder {
                                set,
                                entries: BTreeMap::new(),
                            });
                            registers.len() - 1
                        }
                    };
                    // the fields are relative to the set's part and base
                    // (`Field::read_in`), so all commands of the
                    // register share them
                    let builder = &mut registers[i];
                    if builder.set.unknown.is_none() && r.unknown.is_some() {
                        builder.set.unknown = r.unknown.clone().map(Into::into);
                        builder.set.default = new_field(
                            "value".into(),
                            r.value.kind,
                            r.value.at,
                            Part::Response,
                            FieldOpts {
                                category: unknown_category.clone(),
                                ..r.value.opts()
                            },
                            &index,
                        )
                        .map_err(ctx)?;
                    }
                    for (e, field, scope) in &defs {
                        let field = field.clone();
                        let entry = builder.entries.entry((*scope, e.key)).or_default();
                        if entry.1.iter().any(|f| f.name == field.name)
                            || (!entry.1.is_empty() && entry.0 != e.device)
                        {
                            return Err(ctx(format!("duplicate key {:#06x} ({})", e.key, e.name)));
                        }
                        entry.0 = e.device.clone();
                        entry.1.push(field);
                    }
                }
            }
        }

        let registers = registers
            .into_iter()
            .map(|b| {
                let mut groups: BTreeMap<(Scope, Option<String>), Vec<table::RegisterEntry>> =
                    BTreeMap::new();
                // sorted by (scope, key): the entries of a group by key
                for ((scope, key), (device, fields)) in b.entries {
                    groups
                        .entry((scope, device))
                        .or_default()
                        .push(table::RegisterEntry {
                            key,
                            fields: Into::into(fields),
                        });
                }
                table::RegisterSet {
                    groups: Into::into(
                        groups
                            .into_iter()
                            .map(|((scope, device), entries)| table::EntryGroup {
                                scope,
                                device: device.map(Into::into),
                                entries: Into::into(entries),
                            })
                            .collect::<Vec<_>>(),
                    ),
                    ..b.set
                }
            })
            .collect::<Vec<_>>();
        let mut library = Library {
            types: Into::into(types),
            categories: Into::into(table_categories),
            messages: Into::into(messages),
            registers: Into::into(registers),
        };
        number_fields(&mut library)?;
        Ok(Self {
            library,
            devices,
            categories,
        })
    }

    /// The compiled definitions.
    pub fn library(&self) -> &Library {
        &self.library
    }

    /// The devices of the installation (`[devices]`).
    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    /// The display categories, in display order.
    pub fn categories(&self) -> &[Category] {
        &self.categories
    }

    /// Name of the device at `address`.
    pub fn device_name(&self, address: u8) -> String {
        match self.devices.iter().find(|d| d.address == address) {
            Some(d) => d.name.to_string(),
            None => format!("addr_{address:02x}"),
        }
    }

    /// Decodes `frame`; `None` if no definition matches.
    pub fn decode(&self, frame: &Frame<'_>) -> Option<Decoded> {
        let d = self.library.decode(&self.devices, frame)?;
        Some(Decoded {
            message: d.message.to_string(),
            device: d.device.to_string(),
            readings: d
                .readings
                .into_iter()
                .map(|r| {
                    let f = r.field;
                    Reading {
                        name: r.name().into_owned(),
                        value: r.value,
                        unit: f.unit.as_ref().map(|u| u.to_string()),
                        label: r.label.map(|l| l.en().to_string()),
                        label_texts: r.label.map(|l| Arc::new(table_to_texts(l))),
                        text: f.text.as_ref().map(|t| Arc::new(table_to_texts(t))),
                        category: f
                            .category
                            .map(|c| self.library.categories[usize::from(c)].name.to_string()),
                    }
                })
                .collect(),
        })
    }
}

/// Category names used anywhere, in file order.
fn used_categories(sources: &[Source]) -> Vec<String> {
    let mut names = Vec::new();
    let mut add = |c: &Option<String>| {
        if let Some(c) = c
            && !names.contains(c)
        {
            names.push(c.clone());
        }
    };
    for source in sources {
        for m in &source.file.message {
            add(&m.category);
            for f in &m.fields {
                add(&f.category);
            }
        }
        for r in &source.file.registers {
            add(&r.category);
            add(&r.unknown_category);
            for e in &r.entries {
                add(&e.category);
            }
        }
    }
    names
}

/// Gives every field its id (in the order of [`Library::fields`]); equal
/// fields (of device variants) share one, so a generated table can share
/// them too. The fields of one device still differ: their names do.
fn number_fields(library: &mut Library) -> Result<(), String> {
    let mut ids: HashMap<String, u16> = HashMap::new();
    let mut next: u32 = 0;
    let mut number = |f: &mut table::Field| {
        f.id = 0;
        let key = format!("{f:?}");
        f.id = *ids.entry(key).or_insert_with(|| {
            next += 1;
            (next - 1) as u16
        });
    };
    for m in library.messages.to_mut() {
        for f in m.fields.to_mut() {
            number(f);
        }
    }
    for r in library.registers.to_mut() {
        number(&mut r.default);
        for g in r.groups.to_mut() {
            for e in g.entries.to_mut() {
                for f in e.fields.to_mut() {
                    number(f);
                }
            }
        }
    }
    if next > u32::from(u16::MAX) + 1 {
        return Err(format!("{next} fields: at most 65536"));
    }
    Ok(())
}
