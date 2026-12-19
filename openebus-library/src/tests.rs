extern crate std;

use alloc::string::ToString;
use alloc::vec::Vec;
use std::path::Path;

use ebus_decode::image::Image;
use ebus_decode::table::{Device, Library};
use ebus_decode::{Definitions, Frame, Value};

/// The test data (`testdata/definitions`, a frozen copy of a few device
/// files): the general files and every device file.
fn loaded() -> Definitions {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/definitions");
    Definitions::load_with_types(dir.join("all.toml"), &["wolf/bm-2", "wolf/cha", "wolf/sm1"])
        .unwrap()
}

/// The built-in base and the test data's device types, one image each, as
/// the adapter combines them.
fn library() -> Library<'static> {
    let defs = loaded();
    let mut images = alloc::vec![Image::new(crate::BASE).unwrap()];
    for t in 0..defs.model().types.len() {
        let image =
            ebus_decode::image::write(defs.model(), ebus_decode::image::Select::Type(t as u16))
                .unwrap();
        let image: &'static [u8] = alloc::boxed::Box::leak(image.into_boxed_slice());
        images.push(Image::new(image).unwrap());
    }
    Library::new(images).unwrap()
}

/// The built-in image is exactly what the TOML loader gives.
#[test]
fn base_image_equals_loaded() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("adapter.toml");
    let defs = Definitions::load_with_types(base, &[]).unwrap();
    let image = ebus_decode::image::write(defs.model(), ebus_decode::image::Select::All).unwrap();
    assert!(image == crate::BASE);
    Image::new(crate::BASE).unwrap().check().unwrap();
}

#[test]
fn contents() {
    let lib = library();
    assert_eq!(lib.types().len(), 3);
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

#[test]
fn base_has_no_types() {
    let base = Library::new(alloc::vec![Image::new(crate::BASE).unwrap()]).unwrap();
    assert_eq!(base.types().len(), 0);
    assert!(base.categories().count() > 0);
}
