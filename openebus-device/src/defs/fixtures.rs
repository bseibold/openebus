//! Definition images and keys for the tests of the store and the values.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use ebus_decode::Definitions;
use ebus_decode::image::{self, Select};
use openebus_image::{keys, sign};

/// The general definitions of the tests: one category.
const BASE: &str = r#"
[[category]]
name = "outside"
title = { en = "Outside", de = "Außen" }
"#;

/// A device file: a heater with the register of the outside temperature.
fn heater(title: &str) -> String {
    alloc::format!(
        r#"
[device]
title = "{title}"
description = "a heater"

[[registers]]
name = "register"
pb = 0x50
sb = 0x22
prefix = "xx"
key = "u16"
value = {{ type = "i16", invalid = 0x8000 }}
entries = [
  {{ key = 12, name = "outside_temp", factor = 0.1, unit = "°C", category = "outside", text = {{ en = "Outside temperature", de = "Außentemperatur" }} }},
]
"#
    )
}

/// The image of the built-in general definitions (leaked: it is `'static`
/// on the adapter, too).
pub fn base() -> &'static [u8] {
    let defs = Definitions::from_toml_with_types(BASE, |_| Err("no files".into()), &[]).unwrap();
    Box::leak(
        image::write(defs.model(), Select::All)
            .unwrap()
            .into_boxed_slice(),
    )
}

/// The definition image of device type `name`; `title` makes versions of it.
pub fn device_image(name: &str, title: &str) -> Vec<u8> {
    let text = heater(title);
    let defs = Definitions::from_toml_with_types(
        BASE,
        |n| {
            if n == name {
                Ok(text.clone())
            } else {
                Err("not found".into())
            }
        },
        &[name],
    )
    .unwrap();
    image::write(defs.model(), Select::Type(0)).unwrap()
}

// keys a..c of the image crate's fixtures
const KEY_PEMS: [&str; 3] = [
    include_str!("../../../openebus-image/tests/fixtures/keys/a.pem"),
    include_str!("../../../openebus-image/tests/fixtures/keys/b.pem"),
    include_str!("../../../openebus-image/tests/fixtures/keys/c.pem"),
];
pub const A: usize = 0;
pub const B: usize = 1;

pub fn key_id(k: usize) -> [u8; 32] {
    keys::key_id(&keys::parse_public_pem(KEY_PEMS[k]).unwrap()).unwrap()
}

/// `data` as a definition file signed by key `k`.
pub fn signed(data: &[u8], k: usize) -> Vec<u8> {
    sign::sign_blob(data, &keys::parse_private_pem(KEY_PEMS[k]).unwrap())
        .unwrap()
        .0
}
