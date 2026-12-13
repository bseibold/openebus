extern crate std;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use std::path::Path;

use ebus_decode::image::Image;
use ebus_decode::table::{Device, Library};
use ebus_decode::{Definitions, Frame, Value};

fn library() -> Library<'static> {
    Library::new(alloc::vec![Image::new(super::LIBRARY).unwrap()]).unwrap()
}

fn types() -> Vec<String> {
    library().types().map(|t| t.name.to_string()).collect()
}

fn loaded() -> Definitions {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("adapter.toml");
    let types = types();
    let refs: Vec<&str> = types.iter().map(String::as_str).collect();
    Definitions::load_with_types(base, &refs).unwrap()
}

/// The built image is exactly what the TOML loader gives.
#[test]
fn static_image_equals_loaded() {
    let defs = loaded();
    let image = ebus_decode::image::write(defs.model(), ebus_decode::image::Select::All).unwrap();
    assert!(image == super::LIBRARY);
    Image::new(super::LIBRARY).unwrap().check().unwrap();
    Image::new(crate::BASE).unwrap().check().unwrap();
}

#[test]
fn contents() {
    let lib = library();
    assert!(lib.types().len() >= 39, "{} types", lib.types().len());
    let cha = lib
        .device_type(lib.type_index("wolf/cha").unwrap())
        .unwrap();
    assert_eq!(cha.title, "Wolf CHA");
    // ids: dense, in order
    let ids: Vec<u16> = lib.fields().map(|f| f.id()).collect();
    assert_eq!(ids, (0..ids.len() as u16).collect::<Vec<_>>());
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
    let lib = library();
    let cha = lib.type_index("wolf/cha").unwrap();
    let devices = [Device {
        address: 0x08,
        name: "heatpump".into(),
        device_type: Some(cha),
    }];
    // 50 22, register 12 (outside_temp), value 0x0053 = 8.3 °C
    let command = [0x30, 0x08, 0x50, 0x22, 0x03, 0xcc, 0x0c, 0x00];
    let response = [0x53, 0x00];
    let d = lib
        .decode(&devices, &frame(&command, Some(&response)))
        .unwrap();
    assert_eq!(d.device.to_string(), "heatpump");
    assert_eq!(d.readings.len(), 1);
    assert_eq!(d.readings[0].name(), "outside_temp");
    assert_eq!(d.readings[0].value, Value::Number(8.3));
    // the write of the same register (50 23 <crc> <register> <value>):
    // the same field, so the same value in the store
    let write = [0x10, 0x08, 0x50, 0x23, 0x05, 0xcc, 0x0c, 0x00, 0x54, 0x00];
    let w = lib.decode(&devices, &frame(&write, None)).unwrap();
    assert_eq!(w.readings.len(), 1);
    assert_eq!(w.readings[0].field.id(), d.readings[0].field.id());
    assert_eq!(w.readings[0].value, Value::Number(8.4));
    // unbound: no entry, and no unknown pattern on the adapter
    assert!(lib.decode(&[], &frame(&command, Some(&response))).is_none());
}

/// No device type has two different values under one name: they would share
/// a topic and an id in MQTT (Home Assistant), and a row on the values page.
/// The values of a device: its own file's messages and registers, and the
/// general ones (standard eBUS); equal fields (e.g. of the read and the
/// write command of a register) count once.
#[test]
fn value_names_are_unique_per_device_type() {
    use ebus_decode::table::Scope;
    use std::collections::BTreeMap;
    let defs = loaded();
    let model = defs.model();
    let mut clashes = Vec::new();
    for (t, kind) in model.types.iter().enumerate() {
        let t = t as u16;
        // name -> (field -> where)
        let mut names: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for m in &model.messages {
            if m.device.is_some() || m.device_type.is_some_and(|d| d != t) {
                continue;
            }
            for f in &m.fields {
                names
                    .entry(f.name.clone())
                    .or_default()
                    .entry(alloc::format!("{f:?}"))
                    .or_insert_with(|| {
                        alloc::format!("message {} ({:02x} {:02x})", m.name, m.pb, m.sb)
                    });
            }
        }
        for r in &model.registers {
            for g in &r.groups {
                let ours = match g.scope {
                    Scope::Any => g.device.is_none(),
                    Scope::Type(d) => d == t,
                    Scope::Address(_) => false,
                };
                if !ours {
                    continue;
                }
                for e in &g.entries {
                    for f in &e.fields {
                        names
                            .entry(f.name.clone())
                            .or_default()
                            .entry(alloc::format!("{f:?}"))
                            .or_insert_with(|| alloc::format!("register {} key {}", r.name, e.key));
                    }
                }
            }
        }
        for (name, fields) in names {
            if fields.len() > 1 {
                let places: Vec<&String> = fields.values().collect();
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
    let base = Library::new(alloc::vec![Image::new(crate::BASE).unwrap()]).unwrap();
    let lib = library();
    assert_eq!(base.types().len(), 0);
    assert!(base.categories().eq(lib.categories()));
    assert_eq!(crate::CATALOG.len(), lib.types().len());
    let cha = crate::catalog("wolf/cha").unwrap();
    assert_eq!(cha.title, "Wolf CHA");
    assert!(crate::catalog("wolf/none").is_none());
}
