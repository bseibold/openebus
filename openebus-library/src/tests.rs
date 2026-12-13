extern crate std;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use std::path::Path;

use ebus_decode::table::Device;
use ebus_decode::{Definitions, Frame, Value};

use super::LIBRARY;

fn types() -> Vec<&'static str> {
    LIBRARY.types.iter().map(|t| &*t.name).collect()
}

fn loaded() -> Definitions {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("adapter.toml");
    Definitions::load_with_types(base, &types()).unwrap()
}

/// The generated table is exactly what the TOML loader builds.
#[test]
fn static_table_equals_loaded() {
    let defs = loaded();
    assert!(*defs.library() == LIBRARY);
}

#[test]
fn contents() {
    assert!(LIBRARY.types.len() >= 39, "{} types", LIBRARY.types.len());
    assert!(LIBRARY.type_index("wolf/cha").is_some());
    let cha = &LIBRARY.types[usize::from(LIBRARY.type_index("wolf/cha").unwrap())];
    assert_eq!(cha.title, "Wolf CHA");
    // ids: dense, equal fields (device variants) share one
    let mut ids: Vec<u16> = LIBRARY.fields().map(|f| f.id).collect();
    let all = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids, (0..ids.len() as u16).collect::<Vec<_>>());
    assert!(ids.len() < all);
    // within a device type and command, every field has its own id
    for set in LIBRARY.registers.iter() {
        for t in 0..LIBRARY.types.len() as u16 {
            let mut ids: Vec<u16> = set
                .groups
                .iter()
                .filter(|g| g.scope == ebus_decode::table::Scope::Type(t))
                .flat_map(|g| g.entries.iter())
                .flat_map(|e| e.fields.iter().map(|f| f.id))
                .collect();
            let n = ids.len();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), n, "type {}", LIBRARY.types[usize::from(t)].name);
        }
    }
}

/// The read (50 22) and the write (50 23) command of the Wolf registers
/// share one entry list in flash, so a register has one field (one id)
/// whichever command carries it.
#[test]
fn register_commands_share_entries() {
    let read = LIBRARY.registers.iter().find(|r| r.sb == 0x22).unwrap();
    let write = LIBRARY.registers.iter().find(|r| r.sb == 0x23).unwrap();
    assert_eq!(read.groups.as_ptr(), write.groups.as_ptr());
    for (r, w) in read.groups.iter().zip(write.groups.iter()) {
        assert_eq!(r.entries.as_ptr(), w.entries.as_ptr());
    }
}

fn frame<'a>(command: &'a [u8], response: Option<&'a [u8]>) -> Frame<'a> {
    Frame {
        src: command[0],
        dst: command[1],
        pb: command[2],
        sb: command[3],
        data: &command[5..],
        response,
    }
}

/// A register read of a Wolf CHA, decoded with a run-time binding.
#[test]
fn decodes_with_bound_type() {
    let cha = LIBRARY.type_index("wolf/cha").unwrap();
    let devices = [Device {
        address: 0x08,
        name: "heatpump".into(),
        device_type: Some(cha),
    }];
    // 50 22, register 12 (outside_temp), value 0x0053 = 8.3 °C
    let command = [0x30, 0x08, 0x50, 0x22, 0x03, 0xcc, 0x0c, 0x00];
    let response = [0x53, 0x00];
    let d = LIBRARY
        .decode(&devices, &frame(&command, Some(&response)))
        .unwrap();
    assert_eq!(d.device.to_string(), "heatpump");
    assert_eq!(d.readings.len(), 1);
    assert_eq!(d.readings[0].name(), "outside_temp");
    assert_eq!(d.readings[0].value, Value::Number(8.3));
    // the write of the same register (50 23 <crc> <register> <value>):
    // the same field, so the same value in the store
    let write = [0x10, 0x08, 0x50, 0x23, 0x05, 0xcc, 0x0c, 0x00, 0x54, 0x00];
    let w = LIBRARY.decode(&devices, &frame(&write, None)).unwrap();
    assert_eq!(w.readings.len(), 1);
    assert_eq!(w.readings[0].field.id, d.readings[0].field.id);
    assert_eq!(w.readings[0].value, Value::Number(8.4));
    // unbound: no entry, and no unknown pattern on the adapter
    assert!(
        LIBRARY
            .decode(&[], &frame(&command, Some(&response)))
            .is_none()
    );
}

/// No device type has two different values under one name: they would share
/// a topic and an id in MQTT (Home Assistant), and a row on the values page.
/// The values of a device: its own file's messages and registers, and the
/// general ones (standard eBUS); fields the library merged as equal share an
/// id and count once.
#[test]
fn value_names_are_unique_per_device_type() {
    use ebus_decode::table::Scope;
    use std::collections::BTreeMap;
    let mut clashes = Vec::new();
    for (t, kind) in LIBRARY.types.iter().enumerate() {
        let t = t as u16;
        // name -> (field id -> where)
        let mut names: BTreeMap<String, BTreeMap<u16, String>> = BTreeMap::new();
        for m in LIBRARY.messages.iter() {
            if m.device.is_some() || m.device_type.is_some_and(|d| d != t) {
                continue;
            }
            for f in m.fields.iter() {
                names
                    .entry(f.name.to_string())
                    .or_default()
                    .entry(f.id)
                    .or_insert_with(|| {
                        alloc::format!("message {} ({:02x} {:02x})", m.name, m.pb, m.sb)
                    });
            }
        }
        for r in LIBRARY.registers.iter() {
            for g in r.groups.iter() {
                let ours = match g.scope {
                    Scope::Any => g.device.is_none(),
                    Scope::Type(d) => d == t,
                    Scope::Address(_) => false,
                };
                if !ours {
                    continue;
                }
                for e in g.entries.iter() {
                    for f in e.fields.iter() {
                        names
                            .entry(f.name.to_string())
                            .or_default()
                            .entry(f.id)
                            .or_insert_with(|| alloc::format!("register {} key {}", r.name, e.key));
                    }
                }
            }
        }
        for (name, ids) in names {
            if ids.len() > 1 {
                let places: Vec<&String> = ids.values().collect();
                clashes.push(alloc::format!("{}: {name}: {places:?}", kind.name));
            }
        }
    }
    assert!(
        clashes.is_empty(),
        "{} clashes:\n{}",
        clashes.len(),
        clashes.join("\n")
    );
}

#[test]
fn base_and_catalog() {
    assert!(crate::BASE.types.is_empty());
    assert_eq!(crate::BASE.categories, LIBRARY.categories);
    assert_eq!(crate::CATALOG.len(), LIBRARY.types.len());
    let cha = crate::catalog("wolf/cha").unwrap();
    assert_eq!(cha.title, "Wolf CHA");
    assert!(crate::catalog("wolf/none").is_none());
}
