//! Tests with telegrams recorded on a real bus.

use super::*;

fn hex(s: &str) -> Vec<u8> {
    parse_hex(s).unwrap()
}

/// Decodes a telegram written as `QQZZPBSBNNDD.. [/ NNDD..]`.
fn decode(defs: &Definitions, telegram: &str) -> Option<Decoded> {
    let (command, response) = match telegram.split_once(" / ") {
        Some((c, r)) => (hex(c), Some(hex(r))),
        None => (hex(telegram), None),
    };
    assert_eq!(command[4] as usize, command.len() - 5, "NN of {telegram}");
    let frame = Frame {
        src: command[0],
        dst: command[1],
        pb: command[2],
        sb: command[3],
        data: &command[5..],
        response: response.as_deref().map(|r| &r[1..]),
    };
    defs.decode(&frame)
}

fn values(decoded: &Decoded) -> Vec<(&str, Value)> {
    decoded
        .readings
        .iter()
        .map(|r| (r.name.as_str(), r.value.clone()))
        .collect()
}

fn n(x: f64) -> Value {
    Value::Number(x)
}

const DEFS: &str = r#"
[devices]
03 = "heater"
0x08 = "heater"
30 = "controller"

[[message]]
name = "datetime"
pb = 0x07
sb = 0x00
fields = [
  { name = "outside_temp", at = 0, type = "data2b", unit = "°C" },
  { name = "minute", at = 3, type = "bcd" },
  { name = "hour", at = 4, type = "bcd" },
  { name = "year", at = 8, type = "bcd" },
]

[[message]]
name = "burner_data_1"
pb = 0x05
sb = 0x03
data = "01"
fields = [
  { name = "flame", at = 2, type = "bit", bit = 3 },
  { name = "setting", at = 3, type = "u8", invalid = 0xff },
  { name = "boiler_temp", at = 4, type = "data1c", unit = "°C" },
  { name = "outside_temp", at = 7, type = "i8", unit = "°C" },
]

[[message]]
name = "identification"
pb = 0x07
sb = 0x04
fields = [
  { name = "manufacturer", at = 0, type = "u8" },
  { name = "id", at = 1, type = "hex", len = 5 },
  { name = "sw", at = 6, type = "bcd" },
  { name = "hw", at = 8, type = "bcd" },
]

[[message]]
name = "status"
src = 0x70
dst = 0x51
pb = 0x50
sb = 0x14
device = "circuit"
fields = [
  { name = "target", part = "response", at = 2, type = "data2b", unit = "°C" },
  { name = "beyond_end", part = "response", at = 20, type = "u8" },
]

[[registers]]
name = "params"
pb = 0x50
sb = 0x22
prefix = "cc"
key = "u16"
value = { type = "i16", invalid = 0x8000 }
unknown = "reg_{key}"
entries = [
  { dst = 0x08, key = 0x000c, name = "outside_temp", factor = 0.1, unit = "°C" },
  { key = 0x000e, name = "water_temp", factor = 0.1 },
]
"#;

#[test]
fn broadcast_datetime() {
    let defs = Definitions::from_toml(DEFS).unwrap();
    let d = decode(&defs, "30fe070009008010120611110326").unwrap();
    assert_eq!(d.message, "datetime");
    assert_eq!(d.device, "controller"); // sender of a broadcast
    // outside temperature is the replacement value 8000h: left out
    assert_eq!(
        values(&d),
        [("minute", n(12.0)), ("hour", n(6.0)), ("year", n(26.0))]
    );
    assert_eq!(d.readings[0].unit, None);
}

#[test]
fn broadcast_with_prefix_and_bits() {
    let defs = Definitions::from_toml(DEFS).unwrap();
    let d = decode(&defs, "03fe050308018148ff461e2b08").unwrap();
    assert_eq!(d.device, "heater");
    assert_eq!(
        values(&d),
        [
            ("flame", n(1.0)),
            ("boiler_temp", n(35.0)),
            ("outside_temp", n(8.0))
        ]
    );
    assert_eq!(d.readings[1].unit.as_deref(), Some("°C"));
    // other block number: no match
    assert_eq!(decode(&defs, "03fe050308028148ff461e2b08"), None);
}

#[test]
fn text_types() {
    let defs = Definitions::from_toml(DEFS).unwrap();
    let d = decode(&defs, "70fe07040a50011800008002048080").unwrap();
    assert_eq!(d.device, "addr_70");
    assert_eq!(
        values(&d),
        [
            ("manufacturer", n(80.0)),
            ("id", Value::Text("0118000080".into())),
            ("sw", n(2.0)),
            ("hw", n(80.0)),
        ]
    );
}

#[test]
fn response_fields_and_device_override() {
    let defs = Definitions::from_toml(DEFS).unwrap();
    let d = decode(&defs, "705150140702991d00194014 / 090001001e0610005e00").unwrap();
    assert_eq!(d.device, "circuit");
    assert_eq!(values(&d), [("target", n(30.0))]);
    // other source: no match
    assert_eq!(
        decode(&defs, "305150140702991d00194014 / 090001001e0610005e00"),
        None
    );
}

#[test]
fn registers() {
    let defs = Definitions::from_toml(DEFS).unwrap();
    let d = decode(&defs, "3008502203cc0c00 / 025300").unwrap();
    assert_eq!(
        (d.message.as_str(), d.device.as_str()),
        ("params", "heater")
    );
    assert_eq!(values(&d), [("outside_temp", n(8.3))]);

    // entry without dst matches any slave
    let d = decode(&defs, "3051502203cc0e00 / 02b701").unwrap();
    assert_eq!(d.device, "addr_51");
    assert_eq!(values(&d), [("water_temp", n(43.9))]);

    // unknown key: default value type and name pattern
    let d = decode(&defs, "3008502203cc1a27 / 028d00").unwrap();
    assert_eq!(values(&d), [("reg_10010", n(141.0))]);

    // replacement value
    let d = decode(&defs, "3008502203cc2127 / 020080").unwrap();
    assert_eq!(d.readings, []);

    // master-master telegram with the same command has no response
    assert_eq!(decode(&defs, "3003502203cc0100"), None);
}

#[test]
fn unknown_keys_can_be_ignored() {
    let defs = Definitions::from_toml(
        r#"
[[registers]]
name = "params"
pb = 0x50
sb = 0x22
prefix = "cc"
key = "u16"
entries = [{ key = 0x000c, name = "t" }]
"#,
    )
    .unwrap();
    assert_eq!(decode(&defs, "3008502203cc1a27 / 028d00"), None);
    let d = decode(&defs, "3008502203cc0c00 / 025300").unwrap();
    assert_eq!(values(&d), [("t", n(83.0))]);
}

#[test]
fn no_match() {
    let defs = Definitions::from_toml(DEFS).unwrap();
    assert_eq!(decode(&defs, "f1fe08000800054c080000002f"), None);
}

#[test]
fn wildcard_data_pattern() {
    // status item 4e of a 50 23 broadcast; the first byte varies
    let defs = Definitions::from_toml(
        r#"
[[message]]
name = "status"
pb = 0x50
sb = 0x23
data = "xx4e"
fields = [
  { name = "water", at = 3, type = "bit", bit = 0 },
  { name = "cooling", at = 3, type = "bit", bit = 3 },
]
"#,
    )
    .unwrap();
    let d = decode(&defs, "30fe502305a44e2a4800").unwrap();
    assert_eq!(values(&d), [("water", n(0.0)), ("cooling", n(1.0))]);
    let d = decode(&defs, "30fe502305a04e2a4100").unwrap();
    assert_eq!(values(&d), [("water", n(1.0)), ("cooling", n(0.0))]);
    assert_eq!(decode(&defs, "30fe50230528000a1400"), None);
    assert_eq!(decode(&defs, "30fe502301a4"), None);
}

#[test]
fn categories() {
    let defs = Definitions::from_toml(
        r#"
[[category]]
name = "temps"
title = "Temperatures"
[[category]]
name = "unknown"
collapsed = true

[[message]]
name = "status"
pb = 0x05
sb = 0x03
data = "01"
category = "temps"
fields = [
  { name = "boiler", at = 4, type = "data1c" },
  { name = "flags", at = 2, type = "u8", category = "unknown" },
]

[[registers]]
name = "params"
pb = 0x50
sb = 0x22
prefix = "cc"
key = "u16"
category = "temps"
unknown = "reg_{key}"
unknown_category = "unknown"
entries = [
  { key = 0x000c, name = "outside", factor = 0.1 },
  { key = 0x000d, name = "other" , category = "unknown" },
]
"#,
    )
    .unwrap();
    let names: Vec<_> = defs
        .categories()
        .iter()
        .map(|c| (c.name.as_str(), c.title.as_str(), c.collapsed))
        .collect();
    assert_eq!(
        names,
        [
            ("temps", "Temperatures", false),
            ("unknown", "unknown", true)
        ]
    );
    let cats = |d: Decoded| -> Vec<(String, Option<String>)> {
        d.readings
            .into_iter()
            .map(|r| (r.name, r.category))
            .collect()
    };
    let d = decode(&defs, "03fe050308018148ff461e2b08").unwrap();
    assert_eq!(
        cats(d),
        [
            ("boiler".into(), Some("temps".into())),
            ("flags".into(), Some("unknown".into()))
        ]
    );
    let d = decode(&defs, "3008502203cc0c00 / 025300").unwrap();
    assert_eq!(cats(d), [("outside".into(), Some("temps".into()))]);
    let d = decode(&defs, "3008502203cc0d00 / 025300").unwrap();
    assert_eq!(cats(d), [("other".into(), Some("unknown".into()))]);
    let d = decode(&defs, "3008502203cc0e00 / 025300").unwrap();
    assert_eq!(cats(d), [("reg_14".into(), Some("unknown".into()))]);

    let err = |toml: &str| Definitions::from_toml(toml).unwrap_err().0;
    assert!(err("[[category]]\nname = \"a\"\n[[message]]\nname = \"x\"\npb = 1\nsb = 2\ncategory = \"b\"").contains("unknown category b"));
    assert!(err("[[category]]\nname = \"a\"\n[[category]]\nname = \"a\"").contains("twice"));
    // without a category list, any name is fine
    assert!(
        Definitions::from_toml("[[message]]\nname = \"x\"\npb = 1\nsb = 2\ncategory = \"b\"")
            .is_ok()
    );
}

#[test]
fn load_errors() {
    let err = |toml: &str| Definitions::from_toml(toml).unwrap_err().0;
    assert!(err("[[message]]\nname = \"x\"\npb = 1\nsb = 2\ntypo = 3").contains("typo"));
    assert!(
        err("[[message]]\nname = \"x\"\npb = 1\nsb = 2\nfields = [{ name = \"b\", at = 0, type = \"bit\" }]")
            .contains("bit = 0..7")
    );
    assert!(
        err("[[message]]\nname = \"x\"\npb = 1\nsb = 2\nfields = [{ name = \"h\", at = 0, type = \"hex\" }]")
            .contains("len")
    );
    assert!(
        err("[[message]]\nname = \"x\"\npb = 1\nsb = 2\ndata = \"zz\"")
            .contains("not a hex pattern")
    );
    assert!(
        err("[[message]]\nname = \"x\"\npb = 1\nsb = 2\ndata = \"x4e\"")
            .contains("not a hex pattern")
    );
    assert!(err("[devices]\nxy = \"a\"").contains("not a hex address"));
    assert!(err("[[message]]\nname = \"x\"\npb = 256\nsb = 2").contains("256"));
    assert!(
        err("[[registers]]\nname = \"r\"\npb = 1\nsb = 2\nkey = \"u8\"\nentries = [{ key = 1, name = \"a\" }, { key = 1, name = \"b\" }]")
            .contains("duplicate")
    );
}
