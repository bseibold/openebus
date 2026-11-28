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
//! variants): each distinct field list and label list is emitted once as a
//! `static` of its own and referenced wherever it occurs. Identical strings
//! are merged by the compiler. Only borrowed [`Cow`]s are used.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;

use crate::DataType;
use crate::table::{
    Category, DeviceType, Field, KeyType, Library, Message, Part, RegisterEntry, RegisterSet,
    Scope, Text,
};

/// The `use` lines the generated expression needs.
pub const PRELUDE: &str = "#[allow(unused_imports)]\nuse ::alloc::borrow::Cow::Borrowed as B;\n\
     #[allow(unused_imports)]\nuse ::ebus_decode::table::{Category, DeviceType, Field, KeyType, Library, \
     Message, Part, RegisterEntry, RegisterSet, Scope, Text};\n\
     #[allow(unused_imports)]\nuse ::ebus_decode::DataType;\n";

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
        return "B(&[])".into();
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
        format!("B(&{name})")
    })
}

/// A whole module: [`PRELUDE`], the shared statics and `pub static
/// <name>: Library`.
pub fn module(library: &Library, name: &str) -> String {
    SHARED.with(|s| *s.borrow_mut() = Some(Shared::default()));
    let expression = format!(
        "Library {{ types: {}, categories: {}, messages: {}, registers: {} }}",
        list(&library.types, device_type),
        list(&library.categories, category),
        list(&library.messages, message),
        list(&library.registers, register_set),
    );
    let statics = SHARED.with(|s| s.borrow_mut().take().unwrap_or_default().statics);
    format!(
        "{PRELUDE}{statics}/// The compiled definition library.\npub static {name}: Library = {expression};\n"
    )
}

fn list<X>(items: &[X], each: impl Fn(&X) -> String) -> String {
    let mut out = String::from("B(&[");
    for item in items {
        out.push_str(&each(item));
        out.push(',');
    }
    out.push_str("])");
    out
}

fn str(s: &str) -> String {
    format!("B({s:?})")
}

fn opt<X>(o: &Option<X>, each: impl Fn(&X) -> String) -> String {
    match o {
        Some(x) => format!("Some({})", each(x)),
        None => "None".into(),
    }
}

fn opt_str(o: &Option<Cow<'static, str>>) -> String {
    opt(o, |s| str(s))
}

fn f64_lit(x: f64) -> String {
    let s = format!("{x:?}");
    if s.contains(['.', 'e', 'E']) || s.contains("inf") || s.contains("NaN") {
        format!("{s}_f64")
    } else {
        format!("{s}.0_f64")
    }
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
        f64_lit(f.factor),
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
    list(p, |b| opt(b, |x| format!("{x}")))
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
        "RegisterEntry {{ scope: {}, key: {}, device: {}, fields: {} }}",
        scope(e.scope),
        e.key,
        opt_str(&e.device),
        fields(&e.fields),
    )
}

fn register_set(r: &RegisterSet) -> String {
    let key = match r.key {
        KeyType::U8 => "U8",
        KeyType::U16 => "U16",
    };
    format!(
        "RegisterSet {{ name: {}, pb: {}, sb: {}, prefix: {}, key: KeyType::{key}, \
         part: {}, unknown: {}, default: {}, entries: {} }}",
        str(&r.name),
        r.pb,
        r.sb,
        pattern(&r.prefix),
        part(r.part),
        opt_str(&r.unknown),
        field(&r.default),
        list(&r.entries, entry),
    )
}
