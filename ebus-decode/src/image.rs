//! Definition images: the compiled definitions as bytes, read in place by
//! the decoder ([`crate::table::Library`]).
//!
//! The format depends on nothing but this description: no compiler, no
//! address, no other image. Numbers are little-endian, nothing is aligned.
//! A reader never panics on any input: references out of range read as
//! empty records. [`Image::check`] validates all references (once, before
//! an image from outside is used).
//!
//! ```text
//! header   "OEDI", version (1), section count (13), 2 bytes 0,
//!          per section: offset u32, count u32 (from the image start)
//! sections (fixed order, records of fixed size)
//!   0 string offsets  (count + 1) × u32 into section 1; string i is
//!                     bytes[off[i]..off[i+1]], UTF-8
//!   1 string bytes    count = length
//!   2 types        6  name, title, description: str
//!   3 categories   5  name str, title str (text), collapsed u8
//!   4 factors      8  num i32, den u32 (0 is 1/1)
//!   5 invalids     4  raw u32
//!   6 patterns     2  flag u8 (0: any byte, 1: the byte), byte u8
//!   7 labels       6  raw i32, text str
//!   8 fields      16  name str, unit str, text str, labels start u16,
//!                     labels count u16, kind u8 (bits 0..4: type code,
//!                     bit 7: response), at u8, arg u8 (bit of `bit`,
//!                     length of `hex`/`ascii`), factor u8, invalid u8,
//!                     category u8 (0xff: none)
//!   9 messages    17  name str, flags u8 (1 src, 2 dst, 4 len, 8 device,
//!                     16 type), src, dst, pb, sb u8, prefix start u16,
//!                     prefix count u8, len u8, device str, type u8,
//!                     fields start u16, fields count u8
//!  10 sets        15  name str, pb, sb u8, prefix start u16, prefix
//!                     count u8, flags u8 (1 key u16, 2 response, 4
//!                     unknown), unknown str, default field u16, groups
//!                     start u16, groups count u8
//!  11 groups       9  scope u8 (0 any, 1 address, 2 type), scope value
//!                     u16, device str, entries start u16, count u16
//!  12 entries      5  key u16, fields start u16, fields count u8
//! ```
//!
//! A `str` is a u16 string index, `0xffff` for none. Types and categories
//! are the image's own: messages, groups and fields refer to them by index,
//! and a [`crate::table::Library`] maps them when it combines images. A
//! field's id is its index plus the image's first id there.

use alloc::borrow::Cow;

/// The image's magic bytes.
pub const MAGIC: &[u8; 4] = b"OEDI";
/// The format version.
pub const VERSION: u8 = 1;
/// No string.
pub const NONE: u16 = 0xffff;
/// No invalid value, no category.
pub const NONE8: u8 = 0xff;

pub(crate) const STR_OFFSETS: usize = 0;
pub(crate) const STR_BYTES: usize = 1;
pub(crate) const TYPES: usize = 2;
pub(crate) const CATEGORIES: usize = 3;
pub(crate) const FACTORS: usize = 4;
pub(crate) const INVALIDS: usize = 5;
pub(crate) const PATTERNS: usize = 6;
pub(crate) const LABELS: usize = 7;
pub(crate) const FIELDS: usize = 8;
pub(crate) const MESSAGES: usize = 9;
pub(crate) const SETS: usize = 10;
pub(crate) const GROUPS: usize = 11;
pub(crate) const ENTRIES: usize = 12;
const SECTIONS: usize = 13;
/// Record sizes by section (string offsets: one more than the count).
const SIZES: [usize; SECTIONS] = [4, 1, 6, 5, 8, 4, 2, 6, 16, 17, 15, 9, 5];
const HEADER: usize = 8 + SECTIONS * 8;

/// What is wrong with an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not an image (magic).
    Magic,
    /// Another format version.
    Version(u8),
    /// The header or a section is outside the image.
    Truncated,
    /// A reference out of range, or bad data, in this section.
    Invalid(&'static str),
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Magic => f.write_str("not a definition image"),
            Error::Version(v) => write!(f, "definition image version {v}, not {VERSION}"),
            Error::Truncated => f.write_str("definition image truncated"),
            Error::Invalid(what) => write!(f, "definition image: invalid {what}"),
        }
    }
}

/// A record: its bytes, read as little-endian numbers (0 past the end).
#[derive(Clone, Copy)]
pub(crate) struct Rec<'b>(pub(crate) &'b [u8]);

impl Rec<'_> {
    pub(crate) fn u8(self, at: usize) -> u8 {
        self.0.get(at).copied().unwrap_or(0)
    }
    pub(crate) fn u16(self, at: usize) -> u16 {
        u16::from_le_bytes([self.u8(at), self.u8(at + 1)])
    }
    pub(crate) fn u32(self, at: usize) -> u32 {
        u32::from_le_bytes([
            self.u8(at),
            self.u8(at + 1),
            self.u8(at + 2),
            self.u8(at + 3),
        ])
    }
}

/// An image, borrowed (in flash) or owned.
#[derive(Debug, Clone)]
pub struct Image<'a> {
    bytes: Cow<'a, [u8]>,
    /// (offset, count) of the sections, checked to lie in the image.
    sections: [(usize, usize); SECTIONS],
}

impl<'a> Image<'a> {
    /// Opens an image: checks the header and that every section lies in it
    /// (not the references: [`Self::check`]).
    pub fn new(bytes: impl Into<Cow<'a, [u8]>>) -> Result<Self, Error> {
        let bytes = bytes.into();
        let head = Rec(&bytes);
        if bytes.get(..4) != Some(&MAGIC[..]) {
            return Err(Error::Magic);
        }
        if head.u8(4) != VERSION {
            return Err(Error::Version(head.u8(4)));
        }
        if bytes.len() < HEADER || usize::from(head.u8(5)) != SECTIONS {
            return Err(Error::Truncated);
        }
        let mut sections = [(0, 0); SECTIONS];
        for (i, s) in sections.iter_mut().enumerate() {
            let offset = head.u32(8 + i * 8) as usize;
            let count = head.u32(12 + i * 8) as usize;
            let records = if i == STR_OFFSETS { count + 1 } else { count };
            let end = records
                .checked_mul(SIZES[i])
                .and_then(|n| n.checked_add(offset))
                .ok_or(Error::Truncated)?;
            if offset < HEADER || end > bytes.len() {
                return Err(Error::Truncated);
            }
            *s = (offset, count);
        }
        Ok(Self { bytes, sections })
    }

    /// The image's bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The number of records of section `s`.
    pub(crate) fn count(&self, s: usize) -> usize {
        self.sections[s].1
    }

    /// Record `i` of section `s` (zeros if out of range).
    pub(crate) fn rec(&self, s: usize, i: usize) -> Rec<'_> {
        let (offset, count) = self.sections[s];
        let size = SIZES[s];
        if i < count {
            Rec(&self.bytes[offset + i * size..offset + (i + 1) * size])
        } else {
            Rec(&[])
        }
    }

    /// String `i`; `None` for [`NONE`]. A bad reference or bad UTF-8 reads
    /// as empty.
    pub fn str(&self, i: u16) -> Option<&str> {
        if i == NONE {
            return None;
        }
        Some(self.str_checked(i).unwrap_or(""))
    }

    fn str_checked(&self, i: u16) -> Option<&str> {
        let i = usize::from(i);
        if i >= self.count(STR_OFFSETS) {
            return None;
        }
        let offs = self.sections[STR_OFFSETS].0;
        let at = |k: usize| Rec(&self.bytes[offs + k * 4..offs + k * 4 + 4]).u32(0) as usize;
        let (start, end) = (at(i), at(i + 1));
        let (base, len) = self.sections[STR_BYTES];
        let bytes = self
            .bytes
            .get(base + start..base + end)
            .filter(|_| end <= len)?;
        core::str::from_utf8(bytes).ok()
    }

    /// The number of strings.
    pub fn strings(&self) -> usize {
        self.count(STR_OFFSETS)
    }

    /// The number of device types.
    pub fn types(&self) -> usize {
        self.count(TYPES)
    }

    /// Name, title and description of device type `i`.
    pub fn device_type(&self, i: usize) -> (&str, &str, &str) {
        let r = self.rec(TYPES, i);
        let s = |at| self.str(r.u16(at)).unwrap_or("");
        (s(0), s(2), s(4))
    }

    /// The number of fields.
    pub fn fields(&self) -> usize {
        self.count(FIELDS)
    }

    /// Checks every reference and string: after this the decoder finds
    /// what the writer wrote.
    pub fn check(&self) -> Result<(), Error> {
        let bad = Error::Invalid;
        for i in 0..self.strings() {
            self.str_checked(i as u16).ok_or(bad("string"))?;
        }
        let strings = self.strings();
        let str_ok = |r: u16, optional: bool| {
            if r == NONE {
                optional
            } else {
                usize::from(r) < strings
            }
        };
        let range =
            |start: usize, count: usize, section: usize| start + count <= self.count(section);
        for i in 0..self.count(TYPES) {
            let r = self.rec(TYPES, i);
            if !(str_ok(r.u16(0), false) && str_ok(r.u16(2), false) && str_ok(r.u16(4), false)) {
                return Err(bad("type"));
            }
        }
        for i in 0..self.count(CATEGORIES) {
            let r = self.rec(CATEGORIES, i);
            if !(str_ok(r.u16(0), false) && str_ok(r.u16(2), false)) {
                return Err(bad("category"));
            }
        }
        for i in 0..self.count(FACTORS) {
            if self.rec(FACTORS, i).u32(4) == 0 {
                return Err(bad("factor"));
            }
        }
        for i in 0..self.count(PATTERNS) {
            if self.rec(PATTERNS, i).u8(0) > 1 {
                return Err(bad("pattern"));
            }
        }
        for i in 0..self.count(LABELS) {
            if !str_ok(self.rec(LABELS, i).u16(4), false) {
                return Err(bad("label"));
            }
        }
        for i in 0..self.count(FIELDS) {
            let r = self.rec(FIELDS, i);
            let ok = str_ok(r.u16(0), false)
                && str_ok(r.u16(2), true)
                && str_ok(r.u16(4), true)
                && range(usize::from(r.u16(6)), usize::from(r.u16(8)), LABELS)
                && crate::DataType::from_code(r.u8(10) & 0x1f).is_some()
                && r.u8(10) & 0x60 == 0
                && usize::from(r.u8(13)) < self.count(FACTORS).max(1)
                && (r.u8(14) == NONE8 || usize::from(r.u8(14)) < self.count(INVALIDS))
                && (r.u8(15) == NONE8 || usize::from(r.u8(15)) < self.count(CATEGORIES));
            if !ok {
                return Err(bad("field"));
            }
        }
        let types = self.count(TYPES);
        for i in 0..self.count(MESSAGES) {
            let r = self.rec(MESSAGES, i);
            let flags = r.u8(2);
            let ok = str_ok(r.u16(0), false)
                && flags & !0x1f == 0
                && range(usize::from(r.u16(7)), usize::from(r.u8(9)), PATTERNS)
                && str_ok(r.u16(11), flags & 8 == 0)
                && (flags & 16 == 0 || usize::from(r.u8(13)) < types)
                && range(usize::from(r.u16(14)), usize::from(r.u8(16)), FIELDS);
            if !ok {
                return Err(bad("message"));
            }
        }
        for i in 0..self.count(SETS) {
            let r = self.rec(SETS, i);
            let flags = r.u8(7);
            let ok = str_ok(r.u16(0), false)
                && flags & !7 == 0
                && range(usize::from(r.u16(4)), usize::from(r.u8(6)), PATTERNS)
                && str_ok(r.u16(8), flags & 4 == 0)
                && usize::from(r.u16(10)) < self.count(FIELDS)
                && range(usize::from(r.u16(12)), usize::from(r.u8(14)), GROUPS);
            if !ok {
                return Err(bad("register set"));
            }
        }
        for i in 0..self.count(GROUPS) {
            let r = self.rec(GROUPS, i);
            let ok = match r.u8(0) {
                0 => r.u16(1) == 0,
                1 => r.u16(1) <= 0xff,
                2 => usize::from(r.u16(1)) < types,
                _ => false,
            } && str_ok(r.u16(3), true)
                && range(usize::from(r.u16(5)), usize::from(r.u16(7)), ENTRIES);
            if !ok {
                return Err(bad("register group"));
            }
        }
        for i in 0..self.count(ENTRIES) {
            let r = self.rec(ENTRIES, i);
            if !range(usize::from(r.u16(2)), usize::from(r.u8(4)), FIELDS) {
                return Err(bad("register entry"));
            }
        }
        Ok(())
    }
}

#[cfg(feature = "std")]
pub use writer::{Select, write};

#[cfg(feature = "std")]
mod writer {
    use std::collections::HashMap;

    use super::*;
    use crate::model::{EntryGroup, Field, Library, Text};
    use crate::table::{Factor, KeyType, Part, Scope};

    /// What of a loaded library goes into an image.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Select {
        /// Everything.
        All,
        /// One device type as a downloadable definition: the type, its
        /// messages and its register groups (with the headers of their
        /// sets), nothing general.
        Type(u16),
    }

    #[derive(Default)]
    struct W {
        strings: Vec<u8>,
        offsets: Vec<u32>,
        string_ix: HashMap<String, u16>,
        types: Vec<u8>,
        categories: Vec<u8>,
        category_ix: HashMap<u16, u8>,
        factors: Vec<Factor>,
        invalids: Vec<u32>,
        patterns: Vec<u8>,
        pattern_ix: HashMap<Vec<Option<u8>>, (u16, u8)>,
        labels: Vec<u8>,
        label_ix: HashMap<Vec<(i32, Text)>, (u16, u16)>,
        fields: Vec<u8>,
        messages: Vec<u8>,
        sets: Vec<u8>,
        groups: Vec<u8>,
        group_ix: HashMap<String, (u16, u8)>,
        entries: Vec<u8>,
    }

    fn n16(n: usize, what: &str) -> Result<u16, String> {
        u16::try_from(n).map_err(|_| format!("too many {what} for one image: {n}"))
    }

    fn n8(n: usize, what: &str) -> Result<u8, String> {
        u8::try_from(n).map_err(|_| format!("too many {what}: {n}"))
    }

    impl W {
        fn str(&mut self, s: &str) -> Result<u16, String> {
            if let Some(i) = self.string_ix.get(s) {
                return Ok(*i);
            }
            let i = n16(self.offsets.len(), "strings")?;
            if i == NONE {
                return Err("too many strings for one image".into());
            }
            self.offsets.push(self.strings.len() as u32);
            self.strings.extend_from_slice(s.as_bytes());
            self.string_ix.insert(s.to_string(), i);
            Ok(i)
        }

        fn opt_str(&mut self, s: Option<&str>) -> Result<u16, String> {
            s.map_or(Ok(NONE), |s| self.str(s))
        }

        fn category(&mut self, library: &Library, c: u16) -> Result<u8, String> {
            if let Some(i) = self.category_ix.get(&c) {
                return Ok(*i);
            }
            let cat = &library.categories[usize::from(c)];
            let i = n8(self.categories.len() / 5, "categories")?;
            if i == NONE8 {
                return Err("too many categories".into());
            }
            let (name, title) = (self.str(&cat.name)?, self.str(&cat.title.0)?);
            self.categories.extend_from_slice(&name.to_le_bytes());
            self.categories.extend_from_slice(&title.to_le_bytes());
            self.categories.push(u8::from(cat.collapsed));
            self.category_ix.insert(c, i);
            Ok(i)
        }

        fn pattern(&mut self, p: &[Option<u8>]) -> Result<(u16, u8), String> {
            if let Some(r) = self.pattern_ix.get(p) {
                return Ok(*r);
            }
            let r = (
                n16(self.patterns.len() / 2, "pattern bytes")?,
                n8(p.len(), "prefix bytes")?,
            );
            for b in p {
                self.patterns.extend_from_slice(&match b {
                    Some(b) => [1, *b],
                    None => [0, 0],
                });
            }
            self.pattern_ix.insert(p.to_vec(), r);
            Ok(r)
        }

        fn field(&mut self, library: &Library, f: &Field) -> Result<u16, String> {
            let index = n16(self.fields.len() / 16, "fields")?;
            let name = self.str(&f.name)?;
            let unit = self.opt_str(f.unit.as_deref())?;
            let text = self.opt_str(f.text.as_ref().map(|t| t.0.as_str()))?;
            let (lstart, lcount) = match self.label_ix.get(&f.labels) {
                Some(r) => *r,
                None => {
                    let r = (
                        n16(self.labels.len() / 6, "labels")?,
                        n16(f.labels.len(), "labels")?,
                    );
                    for (raw, t) in &f.labels {
                        let t = self.str(&t.0)?;
                        self.labels.extend_from_slice(&raw.to_le_bytes());
                        self.labels.extend_from_slice(&t.to_le_bytes());
                    }
                    self.label_ix.insert(f.labels.clone(), r);
                    r
                }
            };
            let at = u8::try_from(f.at).map_err(|_| format!("{}: at {} > 255", f.name, f.at))?;
            let factor = match self.factors.iter().position(|x| *x == f.factor) {
                Some(i) => i,
                None => {
                    self.factors.push(f.factor);
                    self.factors.len() - 1
                }
            };
            let factor = n8(factor, "factors").and_then(|i| {
                if i == NONE8 {
                    Err("too many factors".into())
                } else {
                    Ok(i)
                }
            })?;
            let invalid = match f.invalid {
                None => NONE8,
                Some(v) => {
                    let i = match self.invalids.iter().position(|x| *x == v) {
                        Some(i) => i,
                        None => {
                            self.invalids.push(v);
                            self.invalids.len() - 1
                        }
                    };
                    let i = n8(i, "invalid values")?;
                    if i == NONE8 {
                        return Err("too many invalid values".into());
                    }
                    i
                }
            };
            let category = match f.category {
                None => NONE8,
                Some(c) => self.category(library, c)?,
            };
            let arg = match f.kind {
                crate::DataType::Bit => f.bit,
                crate::DataType::Hex | crate::DataType::Ascii => f.len,
                _ => 0,
            };
            let kind = f.kind.code() | if f.part == Part::Response { 0x80 } else { 0 };
            for v in [name, unit, text, lstart, lcount] {
                self.fields.extend_from_slice(&v.to_le_bytes());
            }
            self.fields
                .extend_from_slice(&[kind, at, arg, factor, invalid, category]);
            Ok(index)
        }

        fn fields(&mut self, library: &Library, fields: &[Field]) -> Result<(u16, u8), String> {
            let start = n16(self.fields.len() / 16, "fields")?;
            let count = n8(fields.len(), "fields of one message or entry")?;
            for f in fields {
                self.field(library, f)?;
            }
            Ok((start, count))
        }

        /// The groups of a set (shared by sets with the same groups, e.g.
        /// the read and the write command of registers: same field ids).
        fn groups(
            &mut self,
            library: &Library,
            groups: &[&EntryGroup],
            types: &dyn Fn(u16) -> u16,
        ) -> Result<(u16, u8), String> {
            let key = format!("{groups:?}");
            if let Some(r) = self.group_ix.get(&key) {
                return Ok(*r);
            }
            // the entries' fields first, then the groups contiguously
            let mut recs = Vec::new();
            for g in groups {
                let estart = n16(self.entries.len() / 5, "register entries")?;
                for e in &g.entries {
                    let (fstart, fcount) = self.fields(library, &e.fields)?;
                    self.entries.extend_from_slice(&e.key.to_le_bytes());
                    self.entries.extend_from_slice(&fstart.to_le_bytes());
                    self.entries.push(fcount);
                }
                let (kind, value) = match g.scope {
                    Scope::Any => (0u8, 0u16),
                    Scope::Address(a) => (1, u16::from(a)),
                    Scope::Type(t) => (2, types(t)),
                };
                let device = self.opt_str(g.device.as_deref())?;
                let mut r = vec![kind];
                r.extend_from_slice(&value.to_le_bytes());
                r.extend_from_slice(&device.to_le_bytes());
                r.extend_from_slice(&estart.to_le_bytes());
                r.extend_from_slice(&n16(g.entries.len(), "entries of a group")?.to_le_bytes());
                recs.push(r);
            }
            let r = (
                n16(self.groups.len() / 9, "register groups")?,
                n8(groups.len(), "groups of a set")?,
            );
            for rec in recs {
                self.groups.extend_from_slice(&rec);
            }
            self.group_ix.insert(key, r);
            Ok(r)
        }
    }

    /// Writes the image of `library` (or of one of its types).
    pub fn write(library: &Library, select: Select) -> Result<Vec<u8>, String> {
        let mut w = W::default();
        w.factors.push(Factor::ONE);
        // types: the image's own indexes
        let (types, local): (Vec<u16>, Box<dyn Fn(u16) -> u16>) = match select {
            Select::All => ((0..library.types.len() as u16).collect(), Box::new(|t| t)),
            Select::Type(t) => {
                if usize::from(t) >= library.types.len() {
                    return Err(format!("no device type {t}"));
                }
                (vec![t], Box::new(|_| 0))
            }
        };
        n8(types.len(), "device types")?;
        for &t in &types {
            let ty = &library.types[usize::from(t)];
            for s in [&ty.name, &ty.title, &ty.description] {
                let s = w.str(s)?;
                w.types.extend_from_slice(&s.to_le_bytes());
            }
        }
        // with all: every category (display order); else those used
        if select == Select::All {
            for c in 0..library.categories.len() {
                w.category(library, c as u16)?;
            }
        }
        let wanted = |t: Option<u16>| match select {
            Select::All => true,
            Select::Type(x) => t == Some(x),
        };
        for m in library.messages.iter().filter(|m| wanted(m.device_type)) {
            let name = w.str(&m.name)?;
            let (pstart, pcount) = w.pattern(&m.prefix)?;
            let len = match m.len {
                Some(l) => u8::try_from(l).map_err(|_| format!("{}: len {l} > 255", m.name))?,
                None => 0,
            };
            let device = w.opt_str(m.device.as_deref())?;
            let (fstart, fcount) = w.fields(library, &m.fields)?;
            let flags = u8::from(m.src.is_some())
                | u8::from(m.dst.is_some()) << 1
                | u8::from(m.len.is_some()) << 2
                | u8::from(m.device.is_some()) << 3
                | u8::from(m.device_type.is_some()) << 4;
            let ty = m.device_type.map_or(0, &local);
            w.messages.extend_from_slice(&name.to_le_bytes());
            w.messages.extend_from_slice(&[
                flags,
                m.src.unwrap_or(0),
                m.dst.unwrap_or(0),
                m.pb,
                m.sb,
            ]);
            w.messages.extend_from_slice(&pstart.to_le_bytes());
            w.messages.extend_from_slice(&[pcount, len]);
            w.messages.extend_from_slice(&device.to_le_bytes());
            w.messages.push(n8(usize::from(ty), "device types")?);
            w.messages.extend_from_slice(&fstart.to_le_bytes());
            w.messages.push(fcount);
        }
        for r in &library.registers {
            let groups: Vec<&EntryGroup> = r
                .groups
                .iter()
                .filter(|g| match select {
                    Select::All => true,
                    Select::Type(t) => g.scope == Scope::Type(t),
                })
                .collect();
            if groups.is_empty() && select != Select::All {
                continue;
            }
            let name = w.str(&r.name)?;
            let (pstart, pcount) = w.pattern(&r.prefix)?;
            let unknown = w.opt_str(r.unknown.as_deref())?;
            let default = w.field(library, &r.default)?;
            let (gstart, gcount) = w.groups(library, &groups, &*local)?;
            let flags = u8::from(r.key == KeyType::U16)
                | u8::from(r.part == Part::Response) << 1
                | u8::from(r.unknown.is_some()) << 2;
            w.sets.extend_from_slice(&name.to_le_bytes());
            w.sets.extend_from_slice(&[r.pb, r.sb]);
            w.sets.extend_from_slice(&pstart.to_le_bytes());
            w.sets.extend_from_slice(&[pcount, flags]);
            w.sets.extend_from_slice(&unknown.to_le_bytes());
            w.sets.extend_from_slice(&default.to_le_bytes());
            w.sets.extend_from_slice(&gstart.to_le_bytes());
            w.sets.push(gcount);
        }
        n16(w.messages.len() / 17, "messages")?;
        n16(w.sets.len() / 15, "register sets")?;
        // assemble
        let mut offsets = Vec::with_capacity(w.offsets.len() * 4 + 4);
        for o in w
            .offsets
            .iter()
            .chain(core::iter::once(&(w.strings.len() as u32)))
        {
            offsets.extend_from_slice(&o.to_le_bytes());
        }
        let mut factors = Vec::new();
        for f in &w.factors {
            factors.extend_from_slice(&f.num.to_le_bytes());
            factors.extend_from_slice(&f.den.to_le_bytes());
        }
        let mut invalids = Vec::new();
        for v in &w.invalids {
            invalids.extend_from_slice(&v.to_le_bytes());
        }
        let sections: [(&[u8], usize); SECTIONS] = [
            (&offsets, w.offsets.len()),
            (&w.strings, w.strings.len()),
            (&w.types, w.types.len() / 6),
            (&w.categories, w.categories.len() / 5),
            (&factors, w.factors.len()),
            (&invalids, w.invalids.len()),
            (&w.patterns, w.patterns.len() / 2),
            (&w.labels, w.labels.len() / 6),
            (&w.fields, w.fields.len() / 16),
            (&w.messages, w.messages.len() / 17),
            (&w.sets, w.sets.len() / 15),
            (&w.groups, w.groups.len() / 9),
            (&w.entries, w.entries.len() / 5),
        ];
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&[VERSION, SECTIONS as u8, 0, 0]);
        let mut at = HEADER;
        for (bytes, count) in &sections {
            out.extend_from_slice(&(at as u32).to_le_bytes());
            out.extend_from_slice(&(*count as u32).to_le_bytes());
            at += bytes.len();
        }
        for (bytes, _) in &sections {
            out.extend_from_slice(bytes);
        }
        Ok(out)
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::table::{Device, KeyType, Library, Part};
    use crate::{Definitions, Frame};
    use std::path::Path;

    fn root() -> &'static Path {
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
    }

    fn wolf_types() -> Vec<String> {
        let mut types: Vec<String> = std::fs::read_dir(root().join("testdata/definitions/wolf"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "toml"))
            .map(|p| format!("wolf/{}", p.file_stem().unwrap().to_str().unwrap()))
            .collect();
        types.sort();
        types
    }

    /// Readings of a frame as comparable text.
    fn readings(lib: &Library<'_>, devices: &[Device], f: &Frame<'_>) -> Option<Vec<String>> {
        let d = lib.decode(devices, f)?;
        let mut out = vec![format!("{} {}", d.message, d.device)];
        for r in &d.readings {
            let category = r
                .field
                .category()
                .and_then(|c| lib.category(c))
                .map(|c| c.name.to_string());
            out.push(format!(
                "{}={:?} label={:?} unit={:?} cat={category:?} text={:?}",
                r.name(),
                r.value,
                r.label.map(|(_, l)| l.0.to_string()),
                r.field.unit(),
                r.field.text().map(|t| t.0.to_string()),
            ));
        }
        Some(out)
    }

    /// A test frame: what it is, pb, sb, data, response.
    type TestFrame = (String, u8, u8, Vec<u8>, Vec<u8>);

    /// Frames for every register key (and one without entry) and every
    /// message of type 0 of `model`.
    fn frames(model: &crate::model::Library) -> Vec<TestFrame> {
        let value = [0x34u8, 0x12, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0x11, 0x22];
        let mut out = Vec::new();
        for set in &model.registers {
            let keys: Vec<u16> = set
                .groups
                .iter()
                .flat_map(|g| g.entries.iter().map(|e| e.key))
                .chain([0xfffe])
                .collect();
            for key in keys {
                let mut data: Vec<u8> = set.prefix.iter().map(|p| p.unwrap_or(0x5a)).collect();
                match set.key {
                    KeyType::U8 => data.push(key as u8),
                    KeyType::U16 => data.extend_from_slice(&key.to_le_bytes()),
                }
                let response = match set.part {
                    Part::Response => value.to_vec(),
                    Part::Request => {
                        data.extend_from_slice(&value);
                        Vec::new()
                    }
                };
                let what = format!("{:02x}{:02x} key {key}", set.pb, set.sb);
                out.push((what, set.pb, set.sb, data, response));
            }
        }
        for m in model.messages.iter().filter(|m| m.device_type == Some(0)) {
            let mut data: Vec<u8> = m.prefix.iter().map(|p| p.unwrap_or(0)).collect();
            data.resize(usize::from(m.len.unwrap_or(10)).max(data.len()), 0x42);
            out.push((m.name.clone(), m.pb, m.sb, data, value.to_vec()));
        }
        out
    }

    fn frame<'a>(pb: u8, sb: u8, data: &'a [u8], response: &'a [u8]) -> Frame<'a> {
        Frame {
            src: 0x10,
            dst: 0x08,
            pb,
            sb,
            data,
            response: Some(response),
        }
    }

    /// The base image combined with a type's own image decodes like the
    /// image of both loaded together, for every Wolf type of the test data.
    #[test]
    fn type_images_decode_like_the_library() {
        let base_file = root().join("testdata/definitions/all.toml");
        let general = Definitions::load_with_types(&base_file, &[]).unwrap();
        let base = write(general.model(), Select::All).unwrap();
        let mut total = 0;
        for t in wolf_types() {
            let full = Definitions::load_with_types(&base_file, &[t.as_str()]).unwrap();
            let own = write(full.model(), Select::Type(0)).unwrap();
            let image = Image::new(own.as_slice()).unwrap();
            image.check().unwrap();
            assert_eq!(image.types(), 1);
            assert_eq!(image.device_type(0).0, t);
            let combined = Library::new(vec![Image::new(base.as_slice()).unwrap(), image]).unwrap();
            assert_eq!(combined.type_index(&t), Some(0));
            let devices = [Device {
                address: 0x08,
                name: "dev".into(),
                device_type: Some(0),
            }];
            let frames = frames(full.model());
            for (what, pb, sb, data, response) in &frames {
                let f = frame(*pb, *sb, data, response);
                assert_eq!(
                    readings(&combined, &devices, &f),
                    readings(full.library(), &devices, &f),
                    "{t}: {what}"
                );
            }
            total += frames.len();
            println!("{t}: image {} bytes, {} frames", own.len(), frames.len());
        }
        println!("base: {} bytes", base.len());
        assert!(total > 300, "{total} frames");
    }

    #[test]
    fn several_images_combine() {
        let base_file = root().join("testdata/definitions/all.toml");
        let general = Definitions::load_with_types(&base_file, &[]).unwrap();
        let mut images = vec![Image::new(write(general.model(), Select::All).unwrap()).unwrap()];
        for t in ["wolf/cha", "wolf/bm-2", "wolf/sm1"] {
            let full = Definitions::load_with_types(&base_file, &[t]).unwrap();
            images.push(Image::new(write(full.model(), Select::Type(0)).unwrap()).unwrap());
        }
        let lib = Library::new(images).unwrap();
        assert_eq!(lib.type_index("wolf/cha"), Some(0));
        assert_eq!(lib.type_index("wolf/bm-2"), Some(1));
        assert_eq!(lib.type_index("wolf/sm1"), Some(2));
        // categories once each, in the order of the base
        let names: Vec<&str> = lib.categories().map(|c| c.name).collect();
        let mut unique = names.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(names.len(), unique.len());
        let general_lib = general.library();
        assert!(
            general_lib
                .categories()
                .zip(lib.categories())
                .all(|(a, b)| a == b)
        );
        // ids: dense over the images
        let ids: Vec<u16> = lib.fields().map(|f| f.id()).collect();
        assert_eq!(ids, (0..ids.len() as u16).collect::<Vec<_>>());
        assert!(lib.fields().all(|f| lib.field(f.id()) == Some(f)));
        // a CHA register next to a BM-2 binding: each type its own
        let devices = [
            Device {
                address: 0x08,
                name: "hp".into(),
                device_type: Some(0),
            },
            Device {
                address: 0x35,
                name: "bm".into(),
                device_type: Some(1),
            },
        ];
        let read = [0xcc, 0x0c, 0x00];
        let d = lib
            .decode(&devices, &frame(0x50, 0x22, &read, &[0x53, 0x00]))
            .unwrap();
        assert_eq!(d.device.to_string(), "hp");
        assert_eq!(d.readings[0].name(), "outside_temp");
    }

    /// Broken images are refused or read as garbage, never a panic.
    #[test]
    fn broken_images_never_panic() {
        let base_file = root().join("testdata/definitions/all.toml");
        let full = Definitions::load_with_types(&base_file, &["wolf/cha"]).unwrap();
        let good = write(full.model(), Select::Type(0)).unwrap();
        let frames = frames(full.model());
        let devices = [Device {
            address: 0x08,
            name: "dev".into(),
            device_type: Some(0),
        }];
        let exercise = |bytes: &[u8]| {
            let Ok(image) = Image::new(bytes) else {
                return;
            };
            let _ = image.check();
            let lib = Library::new(vec![image]).unwrap();
            let _ = lib.types().count() + lib.categories().count();
            for f in lib.fields() {
                let _ = (f.name(), f.unit(), f.text(), f.labels().count(), f.factor());
            }
            for (_, pb, sb, data, response) in frames.iter().step_by(7) {
                let _ = readings(&lib, &devices, &frame(*pb, *sb, data, response));
            }
        };
        assert_eq!(Image::new(&good[..3]).unwrap_err(), Error::Magic);
        for cut in [4, 8, 50, good.len() / 2, good.len() - 1] {
            assert!(Image::new(&good[..cut]).is_err(), "cut {cut}");
        }
        let mut other = good.clone();
        other[4] = 9;
        assert_eq!(Image::new(other.as_slice()).unwrap_err(), Error::Version(9));
        for i in (0..good.len()).step_by(13) {
            for x in [0x01, 0x80, 0xff] {
                let mut bad = good.clone();
                bad[i] ^= x;
                exercise(&bad);
            }
        }
    }
}
