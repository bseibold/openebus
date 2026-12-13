//! Turns a portable definition (`portable`) into a [`DeviceTable`] laid out
//! for a fixed address: the bytes are written in order to a [`Sink`] (on the
//! adapter: flash, which is then mapped at that address) and are the table
//! itself, with the decoder's own types, so decoding reads it in place like a
//! compiled `static`.
//!
//! Everything is written children first (strings, then the lists each
//! struct points to, then the struct), so a pointer always goes to bytes
//! already written and the output streams through a small buffer. RAM: the
//! addresses of the strings and of the items of one list at a time.
//!
//! The bytes are only valid for the build that wrote them (struct layouts
//! are the compiler's): a store keeps [`layout_key`] with them and drops
//! tables of another key.

use alloc::vec::Vec;
use core::mem::{align_of, size_of};

use crate::portable::{self, Cursor, Error as PortableError, FieldDef, Strings};
use crate::table::{
    Category, DeviceTable, DeviceType, EntryGroup, Factor, Field, List, Message, RegisterEntry,
    RegisterSet, Scope, Str, Text,
};

/// Where the bytes go. Used as `&mut dyn Sink`, so the generator is compiled
/// once whatever it writes to.
pub trait Sink {
    /// Writes `bytes`; on failure the sink keeps its own reason.
    fn write(&mut self, bytes: &[u8]) -> Result<(), SinkError>;
}

/// A [`Sink`] could not write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SinkError;

/// Counts the bytes only (to size the output first).
#[derive(Debug, Default)]
pub struct Counter;

impl Sink for Counter {
    fn write(&mut self, _bytes: &[u8]) -> Result<(), SinkError> {
        Ok(())
    }
}

impl Sink for Vec<u8> {
    fn write(&mut self, bytes: &[u8]) -> Result<(), SinkError> {
        self.extend_from_slice(bytes);
        Ok(())
    }
}

/// The alignment the target address must have.
pub const ALIGN: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Portable(PortableError),
    /// The sink could not write (it knows why).
    Sink,
    /// More fields than ids for the table.
    TooManyFields,
    /// The target address is not aligned to [`ALIGN`].
    Misaligned,
}

impl From<PortableError> for Error {
    fn from(e: PortableError) -> Self {
        Error::Portable(e)
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Portable(e) => write!(f, "{e}"),
            Error::Sink => f.write_str("writing failed"),
            Error::TooManyFields => f.write_str("too many fields for one device type"),
            Error::Misaligned => f.write_str("target address not aligned"),
        }
    }
}

/// What the table is generated for.
pub struct Context<'c> {
    /// The categories of the library it is combined with (by name).
    pub categories: &'c [Category],
    /// The type's index in the combined library.
    pub type_index: u16,
    /// Field ids `first_id..first_id + max_ids` are the table's.
    pub first_id: u16,
    pub max_ids: u16,
}

/// The result: where the [`DeviceTable`] is, and the number of bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    pub root: usize,
    pub len: usize,
}

struct Emitter<'s> {
    sink: &'s mut dyn Sink,
    base: usize,
    pos: usize,
}

impl Emitter<'_> {
    fn addr(&self) -> usize {
        self.base + self.pos
    }

    fn bytes(&mut self, b: &[u8]) -> Result<usize, Error> {
        let at = self.addr();
        self.sink.write(b).map_err(|_| Error::Sink)?;
        self.pos += b.len();
        Ok(at)
    }

    fn pad(&mut self, align: usize) -> Result<(), Error> {
        const ZEROS: [u8; ALIGN] = [0; ALIGN];
        let n = self.addr().next_multiple_of(align) - self.addr();
        self.bytes(&ZEROS[..n]).map(|_| ())
    }

    /// Writes the items as an array; returns the list pointing to it.
    fn array<T>(&mut self, mut items: Vec<T>) -> Result<List<T>, Error> {
        debug_assert!(align_of::<T>() <= ALIGN);
        if items.is_empty() {
            // SAFETY: a dangling, aligned, non-null pointer for no items
            return Ok(unsafe { List::from_raw_parts(core::ptr::NonNull::dangling().as_ptr(), 0) });
        }
        self.pad(align_of::<T>())?;
        let at = self.addr();
        let len = items.len();
        // the values' bytes as they are in memory: `T`'s own layout
        // SAFETY: `items` is a valid, initialised slice of `len` items;
        // padding bytes inside them are copied as they are
        let raw = unsafe {
            core::slice::from_raw_parts(items.as_ptr().cast::<u8>(), len * size_of::<T>())
        };
        self.bytes(raw)?;
        // the items now live in the output: their (borrowed) lists and
        // strings must not be dropped here, only the vector's buffer is freed
        // SAFETY: no item is read or dropped afterwards
        unsafe { items.set_len(0) };
        drop(items);
        // SAFETY: the array is at `at` once the output is mapped there
        Ok(unsafe { List::from_raw_parts(at as *const T, len) })
    }

    fn one<T>(&mut self, item: T) -> Result<usize, Error> {
        let list = self.array(alloc::vec![item])?;
        Ok(list.addr())
    }
}

/// The strings of the file, written to the output.
struct Texts<'a> {
    strings: Strings<'a>,
    addr: Vec<usize>,
}

impl Texts<'_> {
    fn str(&self, i: usize) -> Str {
        let len = self.strings.get(i).map_or(0, str::len);
        // SAFETY: string `i` was written (UTF-8, checked by `Strings`) at
        // `addr[i]`
        unsafe { Str::from_raw_parts(self.addr[i] as *const u8, len) }
    }

    fn name(&self, i: usize) -> &str {
        self.strings.get(i).unwrap_or("")
    }
}

/// Generates the table of `portable` for address `base` into `sink`.
pub fn generate(
    portable: &[u8],
    ctx: &Context<'_>,
    base: usize,
    sink: &mut dyn Sink,
) -> Result<Output, Error> {
    if !base.is_multiple_of(ALIGN) || base == 0 {
        return Err(Error::Misaligned);
    }
    let header = portable::header(portable)?;
    let mut e = Emitter { sink, base, pos: 0 };
    let mut addr = Vec::with_capacity(header.strings.len());
    for s in header.strings.iter() {
        addr.push(e.bytes(s.as_bytes())?);
    }
    let texts = Texts {
        strings: header.strings,
        addr,
    };
    let mut g = Gen {
        e,
        t: &texts,
        ctx,
        data: portable,
        next_id: u32::from(ctx.first_id),
    };
    let mut c = header.body;

    // messages
    let n = c.count(portable::MAX_ITEMS)?;
    let mut messages = Vec::with_capacity(n);
    for _ in 0..n {
        let name = texts.strings.index(&mut c)?;
        let flags = c.u8()?;
        if flags & !0x0f != 0 {
            return Err(PortableError::Invalid("message flags").into());
        }
        let src = if flags & 1 != 0 { Some(c.u8()?) } else { None };
        let dst = if flags & 2 != 0 { Some(c.u8()?) } else { None };
        let pb = c.u8()?;
        let sb = c.u8()?;
        let prefix = portable::read_pattern(&mut c)?;
        let len = if flags & 4 != 0 { Some(c.u16()?) } else { None };
        let device = if flags & 8 != 0 {
            Some(texts.strings.index(&mut c)?)
        } else {
            None
        };
        let prefix = g.e.array(prefix)?;
        let fields = g.fields(&mut c)?;
        messages.push(Message {
            name: texts.str(name),
            src,
            dst,
            pb,
            sb,
            prefix,
            len,
            device: device.map(|d| texts.str(d)),
            device_type: Some(ctx.type_index),
            fields,
        });
    }
    let messages = g.e.array(messages)?;

    // register sets
    let n = c.count(portable::MAX_ITEMS)?;
    let mut sets = Vec::with_capacity(n);
    for _ in 0..n {
        let name = texts.strings.index(&mut c)?;
        let pb = c.u8()?;
        let sb = c.u8()?;
        let prefix = portable::read_pattern(&mut c)?;
        let key = portable::read_key(&mut c)?;
        let part = portable::read_part(&mut c)?;
        let flags = c.u8()?;
        if flags & !1 != 0 {
            return Err(PortableError::Invalid("register flags").into());
        }
        let unknown = if flags & 1 != 0 {
            Some(texts.strings.index(&mut c)?)
        } else {
            None
        };
        let prefix = g.e.array(prefix)?;
        let default = g.field(&mut c)?;
        let ngroups = c.count(portable::MAX_ITEMS)?;
        let mut groups = Vec::with_capacity(ngroups);
        for _ in 0..ngroups {
            let flags = c.u8()?;
            if flags & !1 != 0 {
                return Err(PortableError::Invalid("group flags").into());
            }
            let device = if flags & 1 != 0 {
                Some(texts.strings.index(&mut c)?)
            } else {
                None
            };
            let nentries = c.count(portable::MAX_ITEMS)?;
            let mut entries = Vec::with_capacity(nentries);
            let mut last: Option<u16> = None;
            for _ in 0..nentries {
                let key = c.u16()?;
                if last.is_some_and(|l| l >= key) {
                    return Err(PortableError::Invalid("register keys not sorted").into());
                }
                last = Some(key);
                let fields = g.fields(&mut c)?;
                entries.push(RegisterEntry { key, fields });
            }
            let entries = g.e.array(entries)?;
            groups.push(EntryGroup {
                scope: Scope::Type(ctx.type_index),
                device: device.map(|d| texts.str(d)),
                entries,
            });
        }
        let groups = g.e.array(groups)?;
        sets.push(RegisterSet {
            name: texts.str(name),
            pb,
            sb,
            prefix,
            key,
            part,
            unknown: unknown.map(|u| texts.str(u)),
            default,
            groups,
        });
    }
    let registers = g.e.array(sets)?;
    if !c.at_end() {
        return Err(PortableError::Trailing.into());
    }
    let [name, title, description] = header.type_strings;
    let root = g.e.one(DeviceTable {
        device_type: DeviceType {
            name: texts.str(name),
            title: texts.str(title),
            description: texts.str(description),
        },
        type_index: ctx.type_index,
        messages,
        registers,
    })?;
    Ok(Output { root, len: g.e.pos })
}

struct Gen<'g, 's> {
    e: Emitter<'s>,
    t: &'g Texts<'g>,
    ctx: &'g Context<'g>,
    data: &'g [u8],
    next_id: u32,
}

impl Gen<'_, '_> {
    /// Reads a list of fields and writes it (labels first).
    fn fields(&mut self, c: &mut Cursor<'_>) -> Result<List<Field>, Error> {
        let n = c.count(portable::MAX_ITEMS)?;
        let mut fields = Vec::with_capacity(n);
        for _ in 0..n {
            fields.push(self.field(c)?);
        }
        self.e.array(fields)
    }

    /// Reads a field and writes its labels; returns the field (not written).
    fn field(&mut self, c: &mut Cursor<'_>) -> Result<Field, Error> {
        let def: FieldDef = portable::read_field(c, &self.t.strings)?;
        let mut lc = Cursor::new(self.data);
        lc.bytes(def.labels_at)?;
        let mut labels = Vec::with_capacity(def.labels);
        for _ in 0..def.labels {
            let (value, text) = portable::read_label(&mut lc, &self.t.strings)?;
            labels.push((value, Text(self.t.str(text))));
        }
        let labels = self.e.array(labels)?;
        let id = self.next_id;
        if id >= u32::from(self.ctx.first_id) + u32::from(self.ctx.max_ids) || id > 0xffff {
            return Err(Error::TooManyFields);
        }
        self.next_id += 1;
        let category = def.category.and_then(|c| {
            let name = self.t.name(c);
            self.ctx
                .categories
                .iter()
                .position(|k| *k.name == *name)
                .map(|i| i as u16)
        });
        Ok(Field {
            id: id as u16,
            name: self.t.str(def.name),
            kind: def.kind,
            at: def.at,
            part: def.part,
            factor: Factor {
                num: def.num,
                den: def.den,
            },
            unit: def.unit.map(|u| self.t.str(u)),
            bit: def.bit,
            len: def.len,
            invalid: def.invalid,
            category,
            labels,
            text: def.text.map(|t| Text(self.t.str(t))),
        })
    }
}

/// A key for the layout of the generated tables in this build: changes when
/// any of the types written changes size or field order, or with
/// `extra` (e.g. the compiler version and the built-in categories).
pub fn layout_key(extra: &[u8]) -> u32 {
    use core::mem::offset_of;
    let numbers: [usize; 40] = [
        size_of::<Str>(),
        size_of::<List<u8>>(),
        size_of::<Text>(),
        size_of::<Field>(),
        offset_of!(Field, id),
        offset_of!(Field, name),
        offset_of!(Field, kind),
        offset_of!(Field, at),
        offset_of!(Field, part),
        offset_of!(Field, factor),
        offset_of!(Field, unit),
        offset_of!(Field, bit),
        offset_of!(Field, len),
        offset_of!(Field, invalid),
        offset_of!(Field, category),
        offset_of!(Field, labels),
        offset_of!(Field, text),
        size_of::<Message>(),
        offset_of!(Message, name),
        offset_of!(Message, prefix),
        offset_of!(Message, fields),
        offset_of!(Message, device_type),
        size_of::<RegisterSet>(),
        offset_of!(RegisterSet, prefix),
        offset_of!(RegisterSet, default),
        offset_of!(RegisterSet, groups),
        offset_of!(RegisterSet, unknown),
        size_of::<EntryGroup>(),
        offset_of!(EntryGroup, scope),
        offset_of!(EntryGroup, entries),
        size_of::<RegisterEntry>(),
        offset_of!(RegisterEntry, fields),
        size_of::<DeviceTable>(),
        offset_of!(DeviceTable, messages),
        offset_of!(DeviceTable, registers),
        size_of::<(i32, Text)>(),
        size_of::<Option<u8>>(),
        size_of::<Option<Str>>(),
        size_of::<Scope>(),
        size_of::<crate::DataType>(),
    ];
    let mut h: u32 = 0x811c_9dc5;
    let mut eat = |b: u8| {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    };
    for n in numbers {
        for b in (n as u32).to_le_bytes() {
            eat(b);
        }
    }
    for &b in extra {
        eat(b);
    }
    h
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::table::{Device, Library};
    use crate::{Definitions, Frame};
    use std::path::Path;

    fn root() -> &'static Path {
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
    }

    fn wolf_types() -> Vec<String> {
        let mut types: Vec<String> = std::fs::read_dir(root().join("definitions/wolf"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "toml"))
            .map(|p| format!("wolf/{}", p.file_stem().unwrap().to_str().unwrap()))
            .collect();
        types.sort();
        types
    }

    /// Generates `portable` for its own (leaked, aligned) buffer.
    fn generate_leaked(portable: &[u8], ctx: &Context<'_>) -> &'static DeviceTable {
        let len = generate(portable, ctx, ALIGN, &mut Counter).unwrap().len;
        let buf: &'static mut [u64] = Box::leak(vec![0u64; len.div_ceil(8)].into_boxed_slice());
        let base = buf.as_ptr() as usize;
        let mut out = Vec::new();
        let o = generate(portable, ctx, base, &mut out).unwrap();
        assert_eq!(o.len, len);
        assert_eq!(out.len(), len);
        // SAFETY: `out` was laid out for `buf`
        unsafe {
            core::ptr::copy_nonoverlapping(out.as_ptr(), buf.as_mut_ptr().cast::<u8>(), len);
            &*(o.root as *const DeviceTable)
        }
    }

    /// Readings of a frame as comparable text.
    fn readings(lib: &Library, devices: &[Device], f: &Frame<'_>) -> Option<Vec<String>> {
        let d = lib.decode(devices, f)?;
        let mut out = vec![format!("{} {}", d.message, d.device)];
        for r in &d.readings {
            let category = r
                .field
                .category
                .map(|c| lib.categories[usize::from(c)].name.to_string());
            out.push(format!(
                "{}={:?} label={:?} unit={:?} cat={category:?} text={:?}",
                r.name(),
                r.value,
                r.label.map(|l| l.0.to_string()),
                r.field.unit.as_deref(),
                r.field.text.as_ref().map(|t| t.0.to_string()),
            ));
        }
        Some(out)
    }

    #[test]
    fn generated_tables_decode_like_the_library() {
        let base_file = root().join("openebus-library/adapter.toml");
        let base = Definitions::load_with_types(&base_file, &[]).unwrap();
        let base_lib = base.library();
        let mut total = 0;
        for t in wolf_types() {
            let full = Definitions::load_with_types(&base_file, &[t.as_str()]).unwrap();
            let lib = full.library();
            let portable = crate::portable::to_portable(lib, 0);
            let ctx = Context {
                categories: &base_lib.categories,
                type_index: 0,
                first_id: 0x8000,
                max_ids: 1024,
            };
            let table = generate_leaked(&portable, &ctx);
            assert_eq!(&*table.device_type.name, t.as_str());
            let combined = Library::combine(base_lib, &[table]).unwrap();
            assert_eq!(combined.type_index(&t), Some(0));
            let devices = [Device {
                address: 0x08,
                name: "dev".into(),
                device_type: Some(0),
            }];
            let value = [0x34u8, 0x12, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0x11, 0x22];
            let mut frames = 0;
            for set in lib.registers.iter() {
                let keys: Vec<u16> = set
                    .groups
                    .iter()
                    .flat_map(|g| g.entries.iter().map(|e| e.key))
                    .chain([0xfffe])
                    .collect();
                for key in keys {
                    let mut data: Vec<u8> = set.prefix.iter().map(|p| p.unwrap_or(0x5a)).collect();
                    match set.key {
                        crate::table::KeyType::U8 => data.push(key as u8),
                        crate::table::KeyType::U16 => data.extend_from_slice(&key.to_le_bytes()),
                    }
                    let response = match set.part {
                        crate::table::Part::Response => Some(&value[..]),
                        crate::table::Part::Request => {
                            data.extend_from_slice(&value);
                            Some(&[][..])
                        }
                    };
                    let f = Frame {
                        src: 0x10,
                        dst: 0x08,
                        pb: set.pb,
                        sb: set.sb,
                        data: &data,
                        response,
                    };
                    assert_eq!(
                        readings(&combined, &devices, &f),
                        readings(lib, &devices, &f),
                        "{t}: {:02x}{:02x} key {key}",
                        set.pb,
                        set.sb
                    );
                    frames += 1;
                }
            }
            for m in lib.messages.iter().filter(|m| m.device_type == Some(0)) {
                let mut data: Vec<u8> = m.prefix.iter().map(|p| p.unwrap_or(0)).collect();
                data.resize(usize::from(m.len.unwrap_or(10)).max(data.len()), 0x42);
                let f = Frame {
                    src: m.src.unwrap_or(0x10),
                    dst: m.dst.unwrap_or(0x08),
                    pb: m.pb,
                    sb: m.sb,
                    data: &data,
                    response: Some(&value),
                };
                assert_eq!(
                    readings(&combined, &devices, &f),
                    readings(lib, &devices, &f),
                    "{t}: {}",
                    m.name
                );
                frames += 1;
            }
            // every field got an id of the table's range
            for f in combined.fields().filter(|f| f.id >= 0x8000) {
                assert!(f.id < 0x8000 + 1024);
            }
            total += frames;
            println!(
                "{t}: portable {} bytes, table {} bytes, {frames} frames",
                portable.len(),
                generate(&portable, &ctx, ALIGN, &mut Counter).unwrap().len
            );
        }
        assert!(total > 1000);
    }

    #[test]
    fn several_tables_combine() {
        let base_file = root().join("openebus-library/adapter.toml");
        let base = Definitions::load_with_types(&base_file, &[]).unwrap();
        let mut tables = Vec::new();
        for (i, t) in ["wolf/cha", "wolf/bm-2", "wolf/mm"].iter().enumerate() {
            let full = Definitions::load_with_types(&base_file, &[*t]).unwrap();
            let portable = crate::portable::to_portable(full.library(), 0);
            let ctx = Context {
                categories: &base.library().categories,
                type_index: i as u16 * 2 + 1,
                first_id: 0x8000 + 1024 * i as u16,
                max_ids: 1024,
            };
            tables.push(generate_leaked(&portable, &ctx));
        }
        let combined = Library::combine(base.library(), &tables).unwrap();
        assert_eq!(combined.type_index("wolf/cha"), Some(1));
        assert_eq!(combined.type_index("wolf/bm-2"), Some(3));
        assert_eq!(combined.type_index("wolf/mm"), Some(5));
        assert_eq!(combined.type_index(""), Some(0));
        // the register sets of the same command are one
        let sets: Vec<_> = combined
            .registers
            .iter()
            .map(|r| (r.pb, r.sb, r.part))
            .collect();
        let mut unique = sets.clone();
        unique.sort_by_key(|s| (s.0, s.1, s.2 as u8));
        unique.dedup();
        assert_eq!(sets.len(), unique.len());
        // a broken file is refused, never a panic
        let full = Definitions::load_with_types(&base_file, &["wolf/cha"]).unwrap();
        let portable = crate::portable::to_portable(full.library(), 0);
        let ctx = Context {
            categories: &base.library().categories,
            type_index: 0,
            first_id: 0x8000,
            max_ids: 1024,
        };
        for cut in [0, 3, 5, 100, portable.len() / 2, portable.len() - 1] {
            assert!(generate(&portable[..cut], &ctx, ALIGN, &mut Counter).is_err());
        }
        let mut longer = portable.clone();
        longer.push(0);
        assert!(generate(&longer, &ctx, ALIGN, &mut Counter).is_err());
        for i in (0..portable.len()).step_by(97) {
            let mut bad = portable.clone();
            bad[i] ^= 0xa5;
            let _ = generate(&bad, &ctx, ALIGN, &mut Counter);
        }
        // too few ids
        let few = Context { max_ids: 10, ..ctx };
        assert!(matches!(
            generate(&portable, &few, ALIGN, &mut Counter),
            Err(Error::TooManyFields)
        ));
    }
}
