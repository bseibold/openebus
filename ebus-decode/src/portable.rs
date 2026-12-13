//! The portable form of one device type of the library: what an adapter
//! downloads and turns into a table in its flash (`layout`).
//!
//! Independent of any memory layout: integers are LEB128 varints (signed
//! ones zigzag), every string is an index into one table of unique strings
//! at the start, categories are named (the adapter maps them to its own).
//!
//! ```text
//! file      = "OEDF" format:u8(=1) strings type messages registers
//! strings   = n { len bytes }                      UTF-8
//! type      = name:s title:s description:s
//! messages  = n { name:s flags:u8 [src:u8] [dst:u8] pb:u8 sb:u8 pattern
//!                 [len] [device:s] fields }        flags: 1 src, 2 dst, 4 len, 8 device
//! registers = n { name:s pb:u8 sb:u8 pattern key:u8 part:u8 flags:u8
//!                 [unknown:s] default:field groups }  key: 0 u8, 1 u16; flags: 1 unknown
//! groups    = n { flags:u8 [device:s] entries }    flags: 1 device (scope: this type)
//! entries   = n { key fields }                     sorted by key
//! fields    = n { field }
//! field     = name:s kind:u8 at part:u8 num:z den flags:u8 bit:u8 len:u8
//!             [unit:s] [invalid] [category:s] labels [text:s]
//!                                                  flags: 1 unit, 2 invalid, 4 category, 8 text
//! labels    = n { value:z text:s }
//! pattern   = n { byte+1, 0 for any }
//! ```
//!
//! `s` is a string index, `z` a zigzag varint; everything else unsigned
//! varints. Messages and register groups of the file belong to its type
//! (`Message::device_type`, `Scope::Type`); register sets are merged with the
//! adapter's other sets of the same command.

use alloc::string::String;
use alloc::vec::Vec;

use crate::DataType;
use crate::table::{KeyType, Part};

pub const MAGIC: &[u8; 4] = b"OEDF";
pub const FORMAT: u8 = 1;

/// Limits that keep a malformed file from asking for absurd amounts.
pub const MAX_STRINGS: usize = 16384;
pub const MAX_ITEMS: usize = 16384;

pub(crate) const DATA_TYPES: [DataType; 17] = [
    DataType::U8,
    DataType::I8,
    DataType::U16,
    DataType::I16,
    DataType::U16be,
    DataType::I16be,
    DataType::U24,
    DataType::U32,
    DataType::I32,
    DataType::Bcd,
    DataType::Data1b,
    DataType::Data1c,
    DataType::Data2b,
    DataType::Data2c,
    DataType::Bit,
    DataType::Hex,
    DataType::Ascii,
];

#[cfg(feature = "std")]
pub(crate) fn kind_code(kind: DataType) -> u8 {
    DATA_TYPES.iter().position(|k| *k == kind).unwrap() as u8
}

/// What is wrong with a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not a portable definition, or another format version.
    Magic,
    /// Ends too early.
    Truncated,
    /// A value out of range (index, enum, length).
    Invalid(&'static str),
    /// Bytes after the end.
    Trailing,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Magic => f.write_str("not a definition file of format 1"),
            Error::Truncated => f.write_str("definition file truncated"),
            Error::Invalid(what) => write!(f, "definition file invalid: {what}"),
            Error::Trailing => f.write_str("definition file has trailing bytes"),
        }
    }
}

// ---------------------------------------------------------------------------
// Reading

/// A position in a file.
#[derive(Debug, Clone)]
pub struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn at_end(&self) -> bool {
        self.pos == self.data.len()
    }

    pub fn u8(&mut self) -> Result<u8, Error> {
        let b = *self.data.get(self.pos).ok_or(Error::Truncated)?;
        self.pos += 1;
        Ok(b)
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(n).ok_or(Error::Truncated)?;
        let b = self.data.get(self.pos..end).ok_or(Error::Truncated)?;
        self.pos = end;
        Ok(b)
    }

    pub fn var(&mut self) -> Result<u32, Error> {
        let mut v: u32 = 0;
        for shift in (0..35).step_by(7) {
            let b = self.u8()?;
            let part = u32::from(b & 0x7f);
            if shift == 28 && part > 0x0f {
                return Err(Error::Invalid("varint too large"));
            }
            v |= part << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(Error::Invalid("varint too long"))
    }

    pub fn zig(&mut self) -> Result<i32, Error> {
        let v = self.var()?;
        Ok(((v >> 1) as i32) ^ -((v & 1) as i32))
    }

    /// A count, at most `max`.
    pub fn count(&mut self, max: usize) -> Result<usize, Error> {
        let n = self.var()? as usize;
        if n > max {
            return Err(Error::Invalid("count too large"));
        }
        Ok(n)
    }

    pub fn u16(&mut self) -> Result<u16, Error> {
        u16::try_from(self.var()?).map_err(|_| Error::Invalid("value above 65535"))
    }
}

/// The string table of a file: the strings, checked for UTF-8.
#[derive(Debug)]
pub struct Strings<'a> {
    items: Vec<&'a str>,
}

impl<'a> Strings<'a> {
    pub fn read(c: &mut Cursor<'a>) -> Result<Self, Error> {
        let n = c.count(MAX_STRINGS)?;
        let mut items = Vec::with_capacity(n);
        for _ in 0..n {
            let len = c.count(u16::MAX as usize)?;
            let bytes = c.bytes(len)?;
            items
                .push(core::str::from_utf8(bytes).map_err(|_| Error::Invalid("string not UTF-8"))?);
        }
        Ok(Self { items })
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, i: usize) -> Option<&'a str> {
        self.items.get(i).copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.items.iter().copied()
    }

    /// Reads a string index.
    pub fn index(&self, c: &mut Cursor<'_>) -> Result<usize, Error> {
        let i = c.var()? as usize;
        if i >= self.items.len() {
            return Err(Error::Invalid("string index"));
        }
        Ok(i)
    }
}

/// Start of a file: magic and format; returns the cursor behind them.
pub fn open(data: &[u8]) -> Result<Cursor<'_>, Error> {
    let mut c = Cursor::new(data);
    if c.bytes(4).map_err(|_| Error::Magic)? != MAGIC || c.u8().map_err(|_| Error::Magic)? != FORMAT
    {
        return Err(Error::Magic);
    }
    Ok(c)
}

/// The header of a file (strings, type), and the cursor at the messages.
pub struct Header<'a> {
    pub strings: Strings<'a>,
    /// String indexes of name, title and description.
    pub type_strings: [usize; 3],
    pub name: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub body: Cursor<'a>,
}

pub fn header(data: &[u8]) -> Result<Header<'_>, Error> {
    let mut c = open(data)?;
    let strings = Strings::read(&mut c)?;
    let mut idx = || strings.index(&mut c);
    let type_strings = [idx()?, idx()?, idx()?];
    let [name, title, description] = type_strings.map(|i| strings.get(i).unwrap());
    Ok(Header {
        type_strings,
        name,
        title,
        description,
        body: c,
        strings,
    })
}

/// A field as read (strings as indexes).
#[derive(Debug, Clone, PartialEq)]
pub struct FieldDef {
    pub name: usize,
    pub kind: DataType,
    pub at: u16,
    pub part: Part,
    pub num: i32,
    pub den: u32,
    pub bit: u8,
    pub len: u8,
    pub unit: Option<usize>,
    pub invalid: Option<u32>,
    pub category: Option<usize>,
    /// Number of labels; they follow (read them with [`read_label`]).
    pub labels: usize,
    /// Position of the labels in the file.
    pub labels_at: usize,
    pub text: Option<usize>,
}

pub fn read_part(c: &mut Cursor<'_>) -> Result<Part, Error> {
    match c.u8()? {
        0 => Ok(Part::Request),
        1 => Ok(Part::Response),
        _ => Err(Error::Invalid("part")),
    }
}

/// Reads a field, skipping over its labels (their position is kept).
pub fn read_field(c: &mut Cursor<'_>, s: &Strings<'_>) -> Result<FieldDef, Error> {
    let name = s.index(c)?;
    let kind = *DATA_TYPES
        .get(usize::from(c.u8()?))
        .ok_or(Error::Invalid("data type"))?;
    let at = c.u16()?;
    let part = read_part(c)?;
    let num = c.zig()?;
    let den = c.var()?;
    if den == 0 {
        return Err(Error::Invalid("factor denominator 0"));
    }
    let flags = c.u8()?;
    if flags & !0x0f != 0 {
        return Err(Error::Invalid("field flags"));
    }
    let bit = c.u8()?;
    let len = c.u8()?;
    if bit > 7 {
        return Err(Error::Invalid("bit above 7"));
    }
    let unit = if flags & 1 != 0 {
        Some(s.index(c)?)
    } else {
        None
    };
    let invalid = if flags & 2 != 0 { Some(c.var()?) } else { None };
    let category = if flags & 4 != 0 {
        Some(s.index(c)?)
    } else {
        None
    };
    let labels = c.count(MAX_ITEMS)?;
    let labels_at = c.pos();
    for _ in 0..labels {
        read_label(c, s)?;
    }
    let text = if flags & 8 != 0 {
        Some(s.index(c)?)
    } else {
        None
    };
    Ok(FieldDef {
        name,
        kind,
        at,
        part,
        num,
        den,
        bit,
        len,
        unit,
        invalid,
        category,
        labels,
        labels_at,
        text,
    })
}

/// A label: raw value and text index.
pub fn read_label(c: &mut Cursor<'_>, s: &Strings<'_>) -> Result<(i32, usize), Error> {
    Ok((c.zig()?, s.index(c)?))
}

/// A data pattern (`None`: any byte).
pub fn read_pattern(c: &mut Cursor<'_>) -> Result<Vec<Option<u8>>, Error> {
    let n = c.count(255)?;
    (0..n)
        .map(|_| match c.var()? {
            0 => Ok(None),
            v @ 1..=256 => Ok(Some((v - 1) as u8)),
            _ => Err(Error::Invalid("pattern byte")),
        })
        .collect()
}

pub fn read_key(c: &mut Cursor<'_>) -> Result<KeyType, Error> {
    match c.u8()? {
        0 => Ok(KeyType::U8),
        1 => Ok(KeyType::U16),
        _ => Err(Error::Invalid("key type")),
    }
}

// ---------------------------------------------------------------------------
// Writing (on the host)

#[cfg(feature = "std")]
pub use write::to_portable;

#[cfg(feature = "std")]
mod write {
    use super::*;
    use crate::table::{Field, Library, Scope};
    use std::collections::HashMap;

    #[derive(Default)]
    struct Out {
        bytes: Vec<u8>,
        strings: Vec<String>,
        index: HashMap<String, u32>,
    }

    impl Out {
        fn u8(&mut self, b: u8) {
            self.bytes.push(b);
        }
        fn var(&mut self, mut v: u32) {
            loop {
                let b = (v & 0x7f) as u8;
                v >>= 7;
                if v == 0 {
                    self.bytes.push(b);
                    return;
                }
                self.bytes.push(b | 0x80);
            }
        }
        fn zig(&mut self, v: i32) {
            self.var(((v << 1) ^ (v >> 31)) as u32);
        }
        fn s(&mut self, text: &str) {
            let i = match self.index.get(text) {
                Some(&i) => i,
                None => {
                    let i = self.strings.len() as u32;
                    self.strings.push(text.to_string());
                    self.index.insert(text.to_string(), i);
                    i
                }
            };
            self.var(i);
        }
        fn pattern(&mut self, p: &[Option<u8>]) {
            self.var(p.len() as u32);
            for b in p {
                self.var(b.map_or(0, |b| u32::from(b) + 1));
            }
        }
        fn part(&mut self, p: Part) {
            self.u8(match p {
                Part::Request => 0,
                Part::Response => 1,
            });
        }
        fn field(&mut self, f: &Field, library: &Library) {
            self.s(&f.name);
            self.u8(kind_code(f.kind));
            self.var(u32::from(f.at));
            self.part(f.part);
            self.zig(f.factor.num);
            self.var(f.factor.den);
            let category = f
                .category
                .and_then(|c| library.categories.get(usize::from(c)))
                .map(|c| &*c.name);
            let flags = u8::from(f.unit.is_some())
                | u8::from(f.invalid.is_some()) << 1
                | u8::from(category.is_some()) << 2
                | u8::from(f.text.is_some()) << 3;
            self.u8(flags);
            self.u8(f.bit);
            self.u8(f.len);
            if let Some(u) = &f.unit {
                self.s(u);
            }
            if let Some(i) = f.invalid {
                self.var(i);
            }
            if let Some(c) = category {
                self.s(c);
            }
            self.var(f.labels.len() as u32);
            for (value, text) in f.labels.iter() {
                self.zig(*value);
                self.s(&text.0);
            }
            if let Some(t) = &f.text {
                self.s(&t.0);
            }
        }
        fn fields(&mut self, fields: &[Field], library: &Library) {
            self.var(fields.len() as u32);
            for f in fields {
                self.field(f, library);
            }
        }
    }

    /// The portable form of device type `t` of `library` (loaded with that
    /// type, e.g. `Definitions::load_with_types`): its messages and the
    /// register groups of its scope, with the headers of their sets.
    pub fn to_portable(library: &Library, t: u16) -> Vec<u8> {
        let ty = &library.types[usize::from(t)];
        let mut out = Out::default();
        out.s(&ty.name);
        out.s(&ty.title);
        out.s(&ty.description);
        let messages: Vec<_> = library
            .messages
            .iter()
            .filter(|m| m.device_type == Some(t))
            .collect();
        out.var(messages.len() as u32);
        for m in messages {
            out.s(&m.name);
            let flags = u8::from(m.src.is_some())
                | u8::from(m.dst.is_some()) << 1
                | u8::from(m.len.is_some()) << 2
                | u8::from(m.device.is_some()) << 3;
            out.u8(flags);
            if let Some(src) = m.src {
                out.u8(src);
            }
            if let Some(dst) = m.dst {
                out.u8(dst);
            }
            out.u8(m.pb);
            out.u8(m.sb);
            out.pattern(&m.prefix);
            if let Some(len) = m.len {
                out.var(u32::from(len));
            }
            if let Some(d) = &m.device {
                out.s(d);
            }
            out.fields(&m.fields, library);
        }
        let sets: Vec<_> = library
            .registers
            .iter()
            .filter(|r| r.groups.iter().any(|g| g.scope == Scope::Type(t)))
            .collect();
        out.var(sets.len() as u32);
        for r in sets {
            out.s(&r.name);
            out.u8(r.pb);
            out.u8(r.sb);
            out.pattern(&r.prefix);
            out.u8(match r.key {
                KeyType::U8 => 0,
                KeyType::U16 => 1,
            });
            out.part(r.part);
            out.u8(u8::from(r.unknown.is_some()));
            if let Some(u) = &r.unknown {
                out.s(u);
            }
            out.field(&r.default, library);
            let groups: Vec<_> = r
                .groups
                .iter()
                .filter(|g| g.scope == Scope::Type(t))
                .collect();
            out.var(groups.len() as u32);
            for g in groups {
                out.u8(u8::from(g.device.is_some()));
                if let Some(d) = &g.device {
                    out.s(d);
                }
                out.var(g.entries.len() as u32);
                for e in g.entries.iter() {
                    out.var(u32::from(e.key));
                    out.fields(&e.fields, library);
                }
            }
        }
        let mut file = Vec::with_capacity(out.bytes.len() + 4096);
        file.extend_from_slice(MAGIC);
        file.push(FORMAT);
        let mut head = Out::default();
        head.var(out.strings.len() as u32);
        for s in &out.strings {
            head.var(s.len() as u32);
            head.bytes.extend_from_slice(s.as_bytes());
        }
        file.extend_from_slice(&head.bytes);
        file.extend_from_slice(&out.bytes);
        file
    }
}

/// Reads a string from the table by index (for messages: `String`).
pub fn string(s: &Strings<'_>, i: usize) -> String {
    String::from(s.get(i).unwrap_or(""))
}
