//! Rust source of a compiled [`Library`], so it can be a `static` (in flash
//! on a microcontroller) instead of being loaded at run time.
//!
//! ```ignore
//! // build.rs
//! let defs = ebus_decode::Definitions::load_with_types("base.toml", &types)?;
//! std::fs::write(out, ebus_decode::codegen::module(defs.library(), "LIBRARY"))?;
//! // lib.rs: mod generated { include!(concat!(env!("OUT_DIR"), "/library.rs")); }
//! ```
//!
//! The device files of a library share many fields and label lists (device
//! variants): each distinct field list, label list and register entry list
//! (the commands of a register set) is emitted once as a
//! `static` of its own and referenced wherever it occurs (every list is a
//! `static`). Identical strings are merged by the compiler. Strings and
//! lists are borrowed ([`Str::from_static`], [`List::from_static`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;

use crate::DataType;
#[cfg(doc)]
use crate::table::List;
use crate::table::{
    Category, DeviceType, EntryGroup, Factor, Field, KeyType, Library, Message, Part,
    RegisterEntry, RegisterSet, Scope, Str, Text,
};

/// The `use` lines the generated expression needs.
pub const PRELUDE: &str = "#[allow(unused_imports)]\nuse ::ebus_decode::table::{Category, DeviceType, \
     EntryGroup, Factor, Field, KeyType, Library, List, Message, Part, RegisterEntry, RegisterSet, \
     Scope, Str, Text};\n\
     #[allow(unused_imports)]\nuse ::ebus_decode::DataType;\n\
     #[allow(non_snake_case, dead_code)]\nconst fn S(s: &'static str) -> Str { Str::from_static(s) }\n\
     #[allow(non_snake_case, dead_code)]\nconst fn L<T>(l: &'static [T]) -> List<T> { List::from_static(l) }\n";

/// Statics shared by several places: rendered content to name.
#[derive(Default)]
struct Shared {
    names: HashMap<String, String>,
    /// The static definitions, in order of first use.
    statics: String,
}

thread_local! {
    static SHARED: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

/// A reference to a static holding `items` (shared when equal).
fn shared_list(prefix: &str, element: &str, items: Vec<String>) -> String {
    if items.is_empty() {
        return "L(&[])".into();
    }
    let body = items.join(",");
    SHARED.with(|shared| {
        let mut shared = shared.borrow_mut();
        let shared = shared.get_or_insert_with(Shared::default);
        let n = shared.names.len();
        let name = shared
            .names
            .entry(body.clone())
            .or_insert_with(|| {
                let name = format!("{prefix}{n}");
                writeln!(
                    shared.statics,
                    "static {name}: [{element}; {}] = [{body}];",
                    items.len()
                )
                .unwrap();
                name
            })
            .clone();
        format!("L(&{name})")
    })
}

/// A whole module: [`PRELUDE`], the shared statics and `pub static
/// <name>: Library`.
pub fn module(library: &Library, name: &str) -> String {
    SHARED.with(|s| *s.borrow_mut() = Some(Shared::default()));
    let expression = format!(
        "Library {{ types: {}, categories: {}, messages: {}, registers: {} }}",
        list("T", "DeviceType", &library.types, device_type),
        list("C", "Category", &library.categories, category),
        list("M", "Message", &library.messages, message),
        list("R", "RegisterSet", &library.registers, register_set),
    );
    let statics = SHARED.with(|s| s.borrow_mut().take().unwrap_or_default().statics);
    format!(
        "{PRELUDE}{statics}/// The compiled definition library.\npub static {name}: Library = {expression};\n"
    )
}

fn list<X>(prefix: &str, element: &str, items: &[X], each: impl Fn(&X) -> String) -> String {
    shared_list(prefix, element, items.iter().map(each).collect())
}

fn str(s: &str) -> String {
    format!("S({s:?})")
}

fn opt<X>(o: &Option<X>, each: impl Fn(&X) -> String) -> String {
    match o {
        Some(x) => format!("Some({})", each(x)),
        None => "None".into(),
    }
}

fn opt_str(o: &Option<Str>) -> String {
    opt(o, |s| str(s))
}

fn factor(f: Factor) -> String {
    format!("Factor {{ num: {}, den: {} }}", f.num, f.den)
}

fn text(t: &Text) -> String {
    format!("Text({})", str(&t.0))
}

fn device_type(t: &DeviceType) -> String {
    format!(
        "DeviceType {{ name: {}, title: {}, description: {} }}",
        str(&t.name),
        str(&t.title),
        str(&t.description)
    )
}

fn category(c: &Category) -> String {
    format!(
        "Category {{ name: {}, title: {}, collapsed: {} }}",
        str(&c.name),
        text(&c.title),
        c.collapsed
    )
}

fn data_type(k: DataType) -> String {
    format!("DataType::{k:?}")
}

fn part(p: Part) -> String {
    format!("Part::{p:?}")
}

fn field(f: &Field) -> String {
    format!(
        "Field {{ id: {}, name: {}, kind: {}, at: {}, part: {}, factor: {}, unit: {}, \
         bit: {}, len: {}, invalid: {}, category: {}, labels: {}, text: {} }}",
        f.id,
        str(&f.name),
        data_type(f.kind),
        f.at,
        part(f.part),
        factor(f.factor),
        opt_str(&f.unit),
        f.bit,
        f.len,
        opt(&f.invalid, |x| format!("{x}")),
        opt(&f.category, |x| format!("{x}")),
        shared_list(
            "L",
            "(i32, Text)",
            f.labels
                .iter()
                .map(|(raw, t)| format!("({raw}, {})", text(t)))
                .collect(),
        ),
        opt(&f.text, text),
    )
}

fn pattern(p: &[Option<u8>]) -> String {
    list("P", "Option<u8>", p, |b| opt(b, |x| format!("{x}")))
}

fn message(m: &Message) -> String {
    format!(
        "Message {{ name: {}, src: {}, dst: {}, pb: {}, sb: {}, prefix: {}, len: {}, \
         device: {}, device_type: {}, fields: {} }}",
        str(&m.name),
        opt(&m.src, |x| format!("{x}")),
        opt(&m.dst, |x| format!("{x}")),
        m.pb,
        m.sb,
        pattern(&m.prefix),
        opt(&m.len, |x| format!("{x}")),
        opt_str(&m.device),
        opt(&m.device_type, |x| format!("{x}")),
        fields(&m.fields),
    )
}

fn fields(f: &[Field]) -> String {
    shared_list("F", "Field", f.iter().map(field).collect())
}

fn scope(s: Scope) -> String {
    match s {
        Scope::Any => "Scope::Any".into(),
        Scope::Address(a) => format!("Scope::Address({a})"),
        Scope::Type(t) => format!("Scope::Type({t})"),
    }
}

fn entry(e: &RegisterEntry) -> String {
    format!(
        "RegisterEntry {{ key: {}, fields: {} }}",
        e.key,
        fields(&e.fields),
    )
}

fn group(g: &EntryGroup) -> String {
    format!(
        "EntryGroup {{ scope: {}, device: {}, entries: {} }}",
        scope(g.scope),
        opt_str(&g.device),
        shared_list("E", "RegisterEntry", g.entries.iter().map(entry).collect()),
    )
}

fn register_set(r: &RegisterSet) -> String {
    let key = match r.key {
        KeyType::U8 => "U8",
        KeyType::U16 => "U16",
    };
    format!(
        "RegisterSet {{ name: {}, pb: {}, sb: {}, prefix: {}, key: KeyType::{key}, \
         part: {}, unknown: {}, default: {}, groups: {} }}",
        str(&r.name),
        r.pb,
        r.sb,
        pattern(&r.prefix),
        part(r.part),
        opt_str(&r.unknown),
        field(&r.default),
        // shared: the read and the write command of registers have the
        // same entries
        shared_list("G", "EntryGroup", r.groups.iter().map(group).collect()),
    )
}
