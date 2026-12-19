//! Decoding with definition images ([`crate::image`]).
//!
//! A [`Library`] combines images: the general definitions (the first) and
//! device types (e.g. downloaded ones). It reads them in place and keeps
//! only small tables of its own (which image holds which type and
//! category), so the images can stay in flash. Decoding borrows from the
//! library and allocates only the list of readings and text values.
//!
//! Device files are compiled per device *type* ([`Scope::Type`], the type
//! of a message); which type is at which address is given at decode time
//! ([`Device`]), so a fixed library serves any installation.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use ebus_protocol::symbols::BROADCAST;

use crate::image::{self, Image, Rec};
use crate::{DataType, Frame, Value};

/// The languages of a [`Text`], in the order of its slots.
pub const LANGUAGES: &[&str] = &["en", "de"];
/// Separates the languages of a [`Text`].
pub const TEXT_SEPARATOR: char = '\u{1e}';

/// A text in several languages in one string: the texts in the order of
/// [`LANGUAGES`], separated by [`TEXT_SEPARATOR`] (␞):
/// `Outside temperature␞Außentemperatur`. A missing language is an empty
/// slot; trailing empty slots may be omitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Text<'a>(pub &'a str);

impl<'a> Text<'a> {
    /// (language, text) pairs of the languages given, English first.
    pub fn iter(&self) -> impl Iterator<Item = (&'a str, &'a str)> + use<'a> {
        LANGUAGES
            .iter()
            .copied()
            .zip(self.0.split(TEXT_SEPARATOR))
            .filter(|(_, t)| !t.is_empty())
    }

    /// The English text (empty if none).
    pub fn en(&self) -> &'a str {
        self.0.split(TEXT_SEPARATOR).next().unwrap_or("")
    }

    /// The text in `language`, if given.
    pub fn get(&self, language: &str) -> Option<&'a str> {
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

/// Which telegrams a register entry applies to (by the destination, or the
/// sender of a broadcast).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// Any address.
    Any,
    /// One address (`dst` in the installation file).
    Address(u8),
    /// Addresses with a device of this type (an index into the types of
    /// the image; in a [`Library`] of the library's types).
    Type(u16),
}

/// A device type of the library (a device file, e.g. `wolf/cha`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceType<'a> {
    /// Library name (file without `.toml`).
    pub name: &'a str,
    /// From `[device]` (empty if none).
    pub title: &'a str,
    pub description: &'a str,
}

/// A display category of values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Category<'a> {
    /// Identifier used by `category = "..."`.
    pub name: &'a str,
    pub title: Text<'a>,
    /// Shown collapsed by default (e.g. unknown values).
    pub collapsed: bool,
}

/// A device on the bus: its address, name and type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub address: u8,
    pub name: String,
    /// Index into the library's types ([`Library::types`]).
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

/// An image in a library, with where its types, categories and field ids
/// are in the library.
#[derive(Debug, Clone)]
struct Source<'a> {
    image: Image<'a>,
    /// Library index of the image's type 0.
    type_base: u16,
    /// Library field id of the image's field 0.
    id_base: u16,
    /// Library index of each of the image's categories.
    categories: Vec<u16>,
}

impl Source<'_> {
    fn global_type(&self, local: u16) -> u16 {
        self.type_base + local
    }

    /// The image's type index of library type `t`, if it is the image's.
    fn local_type(&self, t: u16) -> Option<u16> {
        t.checked_sub(self.type_base)
            .filter(|l| usize::from(*l) < self.image.types())
    }

    fn prefix_matches(&self, start: u16, count: u8, data: &[u8]) -> bool {
        data.len() >= usize::from(count)
            && (0..usize::from(count)).all(|i| {
                let p = self.image.rec(image::PATTERNS, usize::from(start) + i);
                p.u8(0) == 0 || p.u8(1) == data[i]
            })
    }
}

/// Combined definition images: the general definitions (the first image)
/// and device types. Messages of the later images are tried before those
/// of the first (as the loader orders device files before included ones);
/// register sets of the same command are searched together.
#[derive(Debug, Clone, Default)]
pub struct Library<'a> {
    sources: Vec<Source<'a>>,
    /// (source, image index) of each library type.
    types: Vec<(u8, u16)>,
    /// (source, image index) of each library category.
    categories: Vec<(u8, u16)>,
}

/// Why images cannot be combined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombineError {
    /// More than 65536 fields, 255 images or 65535 types together.
    TooLarge,
}

impl fmt::Display for CombineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("too many fields, types or images for one library")
    }
}

impl<'a> Library<'a> {
    /// Combines `images`: types, categories (by name: the first image with
    /// a name gives its title) and field ids are numbered in image order.
    pub fn new(images: Vec<Image<'a>>) -> Result<Self, CombineError> {
        let mut lib = Library::default();
        if images.len() > 255 {
            return Err(CombineError::TooLarge);
        }
        let mut next_id: usize = 0;
        for (si, image) in images.into_iter().enumerate() {
            let si = si as u8;
            let type_base = u16::try_from(lib.types.len()).map_err(|_| CombineError::TooLarge)?;
            for t in 0..image.types() {
                lib.types.push((si, t as u16));
            }
            let mut categories = Vec::with_capacity(image.count(image::CATEGORIES));
            for c in 0..image.count(image::CATEGORIES) {
                let name = image
                    .str(image.rec(image::CATEGORIES, c).u16(0))
                    .unwrap_or("");
                let found = lib.categories.iter().position(|&(s, l)| {
                    let src: &Image<'_> = if s == si {
                        &image
                    } else {
                        &lib.sources[usize::from(s)].image
                    };
                    src.str(src.rec(image::CATEGORIES, usize::from(l)).u16(0)) == Some(name)
                });
                let global = match found {
                    Some(g) => g,
                    None => {
                        lib.categories.push((si, c as u16));
                        lib.categories.len() - 1
                    }
                };
                categories.push(u16::try_from(global).map_err(|_| CombineError::TooLarge)?);
            }
            let id_base = u16::try_from(next_id).map_err(|_| CombineError::TooLarge)?;
            next_id += image.fields();
            if next_id > 0x10000 {
                return Err(CombineError::TooLarge);
            }
            lib.sources.push(Source {
                image,
                type_base,
                id_base,
                categories,
            });
        }
        Ok(lib)
    }

    /// The images, in library order.
    pub fn images(&self) -> impl Iterator<Item = &Image<'a>> {
        self.sources.iter().map(|s| &s.image)
    }

    /// The device types.
    pub fn types(&self) -> impl ExactSizeIterator<Item = DeviceType<'_>> {
        self.types.iter().map(|&(s, t)| {
            let (name, title, description) = self.sources[usize::from(s)]
                .image
                .device_type(usize::from(t));
            DeviceType {
                name,
                title,
                description,
            }
        })
    }

    /// Device type `i`.
    pub fn device_type(&self, i: u16) -> Option<DeviceType<'_>> {
        self.types().nth(usize::from(i))
    }

    /// Index of the device type called `name` (e.g. `wolf/cha`).
    pub fn type_index(&self, name: &str) -> Option<u16> {
        self.types().position(|t| t.name == name).map(|i| i as u16)
    }

    /// The categories, in display order.
    pub fn categories(&self) -> impl ExactSizeIterator<Item = Category<'_>> {
        self.categories.iter().map(|&(s, c)| {
            let image = &self.sources[usize::from(s)].image;
            let r = image.rec(image::CATEGORIES, usize::from(c));
            Category {
                name: image.str(r.u16(0)).unwrap_or(""),
                title: Text(image.str(r.u16(2)).unwrap_or("")),
                collapsed: r.u8(4) != 0,
            }
        })
    }

    /// Category `i`.
    pub fn category(&self, i: u16) -> Option<Category<'_>> {
        self.categories().nth(usize::from(i))
    }

    /// All fields, by id.
    pub fn fields(&self) -> impl Iterator<Item = Field<'_>> {
        self.sources.iter().flat_map(|s| {
            (0..s.image.fields()).map(move |i| Field {
                src: s,
                index: i as u16,
            })
        })
    }

    /// The field with id `id`.
    pub fn field(&self, id: u16) -> Option<Field<'_>> {
        self.sources.iter().find_map(|s| {
            let i = id.checked_sub(s.id_base)?;
            (usize::from(i) < s.image.fields()).then_some(Field { src: s, index: i })
        })
    }
}

/// One value of a telegram: a field of an image in a library.
#[derive(Clone, Copy)]
pub struct Field<'l> {
    src: &'l Source<'l>,
    index: u16,
}

impl PartialEq for Field<'_> {
    fn eq(&self, other: &Self) -> bool {
        core::ptr::eq(self.src, other.src) && self.index == other.index
    }
}

impl fmt::Debug for Field<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Field")
            .field("id", &self.id())
            .field("name", &self.name())
            .finish()
    }
}

/// A decoded value: the value and the label of its raw value (before
/// `factor`).
pub struct FieldValue<'a> {
    pub value: Value,
    /// The label and its index in [`Field::labels`].
    pub label: Option<(u16, Text<'a>)>,
}

impl<'l> Field<'l> {
    fn rec(&self) -> Rec<'l> {
        self.src.image.rec(image::FIELDS, usize::from(self.index))
    }

    fn str(&self, at: usize) -> Option<&'l str> {
        self.src.image.str(self.rec().u16(at))
    }

    /// Unique within the library (stable as long as the library's images
    /// and their order are).
    pub fn id(&self) -> u16 {
        self.src.id_base + self.index
    }

    pub fn name(&self) -> &'l str {
        self.str(0).unwrap_or("")
    }

    pub fn unit(&self) -> Option<&'l str> {
        self.str(2)
    }

    /// Description of the value.
    pub fn text(&self) -> Option<Text<'l>> {
        self.str(4).map(Text)
    }

    pub fn kind(&self) -> DataType {
        DataType::from_code(self.rec().u8(10) & 0x1f).unwrap_or(DataType::U8)
    }

    /// Request or response; in a register set not used: the set's part
    /// applies, so the read and the write command of a register share their
    /// fields (and field ids).
    pub fn part(&self) -> Part {
        if self.rec().u8(10) & 0x80 != 0 {
            Part::Response
        } else {
            Part::Request
        }
    }

    /// Offset in the data bytes of the part; in a register set counted from
    /// where its values start (the response, or after the key).
    pub fn at(&self) -> u16 {
        u16::from(self.rec().u8(11))
    }

    /// Bit of type `bit`.
    pub fn bit(&self) -> u8 {
        if self.kind() == DataType::Bit {
            self.rec().u8(12)
        } else {
            0
        }
    }

    /// Length of the variable-length types.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> u8 {
        match self.kind() {
            DataType::Hex | DataType::Ascii => self.rec().u8(12),
            _ => 0,
        }
    }

    /// Scale of numeric values.
    pub fn factor(&self) -> Factor {
        let r = self
            .src
            .image
            .rec(image::FACTORS, usize::from(self.rec().u8(13)));
        match (r.u32(0) as i32, r.u32(4)) {
            (_, 0) => Factor::ONE,
            (num, den) => Factor { num, den },
        }
    }

    /// Raw value meaning "no value".
    pub fn invalid(&self) -> Option<u32> {
        match self.rec().u8(14) {
            image::NONE8 => None,
            i => Some(self.src.image.rec(image::INVALIDS, usize::from(i)).u32(0)),
        }
    }

    /// Index into the library's categories.
    pub fn category(&self) -> Option<u16> {
        match self.rec().u8(15) {
            image::NONE8 => None,
            i => self.src.categories.get(usize::from(i)).copied(),
        }
    }

    /// Labels by raw value.
    pub fn labels(&self) -> impl ExactSizeIterator<Item = (i32, Text<'l>)> + use<'l> {
        let r = self.rec();
        let (start, count) = (usize::from(r.u16(6)), usize::from(r.u16(8)));
        let image = &self.src.image;
        (start..start + count).map(move |i| {
            let l = image.rec(image::LABELS, i);
            (l.u32(0) as i32, Text(image.str(l.u16(4)).unwrap_or("")))
        })
    }

    /// Label `i` ([`Self::labels`]).
    pub fn label(&self, i: u16) -> Option<(i32, Text<'l>)> {
        self.labels().nth(usize::from(i))
    }

    /// Reads the value of a message field from `frame`; `None` if the bytes
    /// are missing or hold a replacement value.
    pub fn read(&self, frame: &Frame<'_>) -> Option<FieldValue<'l>> {
        self.read_in(frame, self.part(), 0)
    }

    /// Reads the value from `part` of `frame`, `at` counted from `base`.
    pub fn read_in(&self, frame: &Frame<'_>, part: Part, base: usize) -> Option<FieldValue<'l>> {
        let bytes = match part {
            Part::Request => frame.data,
            Part::Response => frame.response?,
        };
        let kind = self.kind();
        let at = base + usize::from(self.at());
        let bytes = bytes.get(at..at + kind.size(usize::from(self.len())))?;
        if let (Some(invalid), Some(raw)) = (self.invalid(), kind.raw(bytes))
            && raw == invalid
        {
            return None;
        }
        let value = kind.decode(bytes, self.bit())?;
        let label = match &value {
            Value::Number(n) => self
                .labels()
                .enumerate()
                .find(|(_, (raw, _))| f64::from(*raw) == *n)
                .map(|(i, (_, t))| (i as u16, t)),
            Value::Text(_) => None,
        };
        let factor = self.factor();
        let value = match value {
            Value::Number(n) if factor != Factor::ONE => Value::Number(round(factor.apply(n))),
            value => value,
        };
        Some(FieldValue { value, label })
    }
}

/// A register set of an image in a library.
#[derive(Clone, Copy)]
struct Set<'l> {
    src: &'l Source<'l>,
    rec: Rec<'l>,
}

impl<'l> Set<'l> {
    fn name(&self) -> &'l str {
        self.src.image.str(self.rec.u16(0)).unwrap_or("")
    }
    fn key_type(&self) -> KeyType {
        if self.rec.u8(7) & 1 != 0 {
            KeyType::U16
        } else {
            KeyType::U8
        }
    }
    fn part(&self) -> Part {
        if self.rec.u8(7) & 2 != 0 {
            Part::Response
        } else {
            Part::Request
        }
    }
    fn unknown(&self) -> Option<&'l str> {
        (self.rec.u8(7) & 4 != 0)
            .then(|| self.src.image.str(self.rec.u16(8)))
            .flatten()
    }
    fn default_field(&self) -> Field<'l> {
        Field {
            src: self.src,
            index: self.rec.u16(10),
        }
    }
    fn prefix_len(&self) -> usize {
        usize::from(self.rec.u8(6))
    }

    /// The same command: pb, sb, prefix, key type and part.
    fn same_command(&self, other: &Set<'_>) -> bool {
        let pattern = |s: &Set<'_>, i: usize| {
            let p = s
                .src
                .image
                .rec(image::PATTERNS, usize::from(s.rec.u16(4)) + i);
            (p.u8(0), p.u8(1))
        };
        self.rec.u8(2) == other.rec.u8(2)
            && self.rec.u8(3) == other.rec.u8(3)
            && self.prefix_len() == other.prefix_len()
            && self.rec.u8(7) & 3 == other.rec.u8(7) & 3
            && (0..self.prefix_len()).all(|i| pattern(self, i) == pattern(other, i))
    }

    fn key(&self, f: &Frame<'_>) -> Option<u16> {
        let part = self.part();
        if f.pb != self.rec.u8(2)
            || f.sb != self.rec.u8(3)
            || (part == Part::Response && f.response.is_none())
            || !self
                .src
                .prefix_matches(self.rec.u16(4), self.rec.u8(6), f.data)
        {
            return None;
        }
        let rest = &f.data[self.prefix_len()..];
        // a read request ends with the key; a write continues with the value
        let exact = part == Part::Response;
        match (self.key_type(), rest) {
            (KeyType::U8, [k]) => Some(u16::from(*k)),
            (KeyType::U8, [k, ..]) if !exact => Some(u16::from(*k)),
            (KeyType::U16, [lo, hi]) => Some(u16::from_le_bytes([*lo, *hi])),
            (KeyType::U16, [lo, hi, ..]) if !exact => Some(u16::from_le_bytes([*lo, *hi])),
            _ => None,
        }
    }

    /// Where the value starts: in the response, or after the key.
    fn base(&self) -> usize {
        match self.part() {
            Part::Response => 0,
            Part::Request => {
                self.prefix_len()
                    + match self.key_type() {
                        KeyType::U8 => 1,
                        KeyType::U16 => 2,
                    }
            }
        }
    }

    /// The entry of `key` in the groups of `scope` (the image's scope):
    /// the group's device name and the entry's fields.
    fn entry(&self, scope: (u8, u16), key: u16) -> Option<(Option<&'l str>, u16, u8)> {
        let image = &self.src.image;
        let (gstart, gcount) = (usize::from(self.rec.u16(12)), usize::from(self.rec.u8(14)));
        (gstart..gstart + gcount).find_map(|gi| {
            let g = image.rec(image::GROUPS, gi);
            if (g.u8(0), g.u16(1)) != scope {
                return None;
            }
            let (estart, ecount) = (usize::from(g.u16(5)), usize::from(g.u16(7)));
            // binary search by key
            let (mut lo, mut hi) = (0, ecount);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let e = image.rec(image::ENTRIES, estart + mid);
                match e.u16(0).cmp(&key) {
                    core::cmp::Ordering::Less => lo = mid + 1,
                    core::cmp::Ordering::Greater => hi = mid,
                    core::cmp::Ordering::Equal => {
                        return Some((image.str(g.u16(3)), e.u16(2), e.u8(4)));
                    }
                }
            }
            None
        })
    }
}

/// A value decoded with [`Library::decode`].
pub struct ReadingRef<'a> {
    pub field: Field<'a>,
    /// For a key without entry: the name pattern and the key.
    pub unknown: Option<(&'a str, u16)>,
    pub value: Value,
    /// Label of the raw value, with its index in [`Field::labels`].
    pub label: Option<(u16, Text<'a>)>,
}

impl<'a> ReadingRef<'a> {
    /// The value's name.
    pub fn name(&self) -> Cow<'a, str> {
        match self.unknown {
            None => Cow::Borrowed(self.field.name()),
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

impl Library<'_> {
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

    fn read<'l>(
        frame: &Frame<'_>,
        field: Field<'l>,
        unknown: Option<(&'l str, u16)>,
        part: Part,
        base: usize,
    ) -> Option<ReadingRef<'l>> {
        field.read_in(frame, part, base).map(|v| ReadingRef {
            field,
            unknown,
            value: v.value,
            label: v.label,
        })
    }

    /// Decodes `frame` for the installation `devices`; `None` if no
    /// definition matches.
    pub fn decode<'l: 'd, 'd>(
        &'l self,
        devices: &'d [Device],
        frame: &Frame<'_>,
    ) -> Option<DecodedRef<'l, 'd>> {
        // messages: of the device images, then of the general one
        let n = self.sources.len();
        for s in (1..n).chain((n > 0).then_some(0)).map(|i| &self.sources[i]) {
            let image = &s.image;
            for mi in 0..image.count(image::MESSAGES) {
                let m = image.rec(image::MESSAGES, mi);
                let flags = m.u8(2);
                let ty = (flags & 16 != 0).then(|| s.global_type(u16::from(m.u8(13))));
                let matches = m.u8(5) == frame.pb
                    && m.u8(6) == frame.sb
                    && (flags & 1 == 0 || m.u8(3) == frame.src)
                    && (flags & 2 == 0 || m.u8(4) == frame.dst)
                    && ty.is_none_or(|t| {
                        type_of(devices, frame.dst) == Some(t)
                            || (frame.dst == BROADCAST && type_of(devices, frame.src) == Some(t))
                    })
                    && s.prefix_matches(m.u16(7), m.u8(9), frame.data)
                    && (flags & 4 == 0 || usize::from(m.u8(10)) == frame.data.len());
                if !matches {
                    continue;
                }
                let (fstart, fcount) = (m.u16(14), u16::from(m.u8(16)));
                return Some(DecodedRef {
                    message: image.str(m.u16(0)).unwrap_or(""),
                    device: match (flags & 8 != 0).then(|| image.str(m.u16(11))).flatten() {
                        Some(d) => DeviceName::Named(d),
                        None => Self::default_device(devices, frame),
                    },
                    readings: (fstart..fstart.saturating_add(fcount))
                        .filter_map(|index| {
                            let field = Field { src: s, index };
                            Self::read(frame, field, None, field.part(), 0)
                        })
                        .collect(),
                });
            }
        }
        // register sets: the first whose key matches, with the sets of the
        // same command in this and the later images
        let sets = self.sources.iter().flat_map(|s| {
            (0..s.image.count(image::SETS)).map(move |i| Set {
                src: s,
                rec: s.image.rec(image::SETS, i),
            })
        });
        for (pos, set) in sets.clone().enumerate() {
            let Some(key) = set.key(frame) else {
                continue;
            };
            let same: Vec<Set<'l>> = sets
                .clone()
                .skip(pos)
                .filter(|o| o.same_command(&set))
                .collect();
            let (part, base) = (set.part(), set.base());
            let address = if frame.dst == BROADCAST {
                frame.src
            } else {
                frame.dst
            };
            let device_type = type_of(devices, address);
            let find = |scope: Scope| {
                same.iter().find_map(|o| {
                    let local = match scope {
                        Scope::Any => (0, 0),
                        Scope::Address(a) => (1, u16::from(a)),
                        Scope::Type(t) => (2, o.src.local_type(t)?),
                    };
                    o.entry(local, key)
                        .map(|(device, start, count)| (o, device, start, count))
                })
            };
            let entry = find(Scope::Address(address))
                .or_else(|| device_type.and_then(|t| find(Scope::Type(t))))
                .or_else(|| find(Scope::Any));
            let (readings, device) = match entry {
                Some((o, device, start, count)) => (
                    (start..start.saturating_add(u16::from(count)))
                        .filter_map(|index| {
                            Self::read(frame, Field { src: o.src, index }, None, part, base)
                        })
                        .collect(),
                    device,
                ),
                None => match same.iter().find_map(|o| o.unknown().map(|u| (o, u))) {
                    Some((o, pattern)) => (
                        Self::read(frame, o.default_field(), Some((pattern, key)), part, base)
                            .into_iter()
                            .collect(),
                        None,
                    ),
                    None => return None,
                },
            };
            return Some(DecodedRef {
                message: set.name(),
                device: match device {
                    Some(d) => DeviceName::Named(d),
                    None => Self::default_device(devices, frame),
                },
                readings,
            });
        }
        None
    }
}
