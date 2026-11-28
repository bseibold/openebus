extern crate std;

use alloc::borrow::Cow;
use alloc::string::ToString;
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
    // within a device type, every field has its own id
    for t in 0..LIBRARY.types.len() as u16 {
        let mut ids: Vec<u16> = LIBRARY
            .registers
            .iter()
            .flat_map(|r| r.entries.iter())
            .filter(|e| e.scope == ebus_decode::table::Scope::Type(t))
            .flat_map(|e| e.fields.iter().map(|f| f.id))
            .collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n, "type {}", LIBRARY.types[usize::from(t)].name);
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
        name: Cow::Borrowed("heatpump"),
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
    // unbound: no entry, and no unknown pattern on the adapter
    assert!(
        LIBRARY
            .decode(&[], &frame(&command, Some(&response)))
            .is_none()
    );
}
