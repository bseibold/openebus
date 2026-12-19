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
        err("[[registers]]\nname = \"r\"\npb = 1\nsb = 2\nkey = \"u8\"\nentries = [{ key = 1, name = \"a\" }, { key = 1, name = \"a\" }]")
            .contains("duplicate")
    );
}

#[test]
fn register_bits() {
    let defs = Definitions::from_toml(
        r#"
[[registers]]
name = "params"
pb = 0x50
sb = 0x22
prefix = "cc"
key = "u16"
entries = [
  { key = 12409, name = "outputs", type = "u16" },
  { key = 12409, name = "pump", type = "bit", bit = 1 },
  { key = 12409, name = "valve", type = "bit", bit = 3 },
  { key = 12409, name = "phase_1", type = "bit", at = 1, bit = 2 },
]
"#,
    )
    .unwrap();
    // 0x040a: bits 1, 3 and 10
    let d = decode(&defs, "3008502203cc7930 / 020a04").unwrap();
    assert_eq!(
        values(&d),
        [
            ("outputs", n(1034.0)),
            ("pump", n(1.0)),
            ("valve", n(1.0)),
            ("phase_1", n(1.0))
        ]
    );
    let d = decode(&defs, "3008502203cc7930 / 020000").unwrap();
    assert_eq!(values(&d)[2], ("valve", n(0.0)));

    let err = |toml: &str| Definitions::from_toml(toml).unwrap_err().0;
    assert!(
        err("[[registers]]\nname = \"r\"\npb = 1\nsb = 2\nkey = \"u8\"\nentries = [{ key = 1, name = \"a\", type = \"bit\" }]")
            .contains("bit = 0..7")
    );
}

#[test]
fn value_labels() {
    let defs = Definitions::from_toml(
        r#"
[[registers]]
name = "params"
pb = 0x50
sb = 0x22
prefix = "cc"
key = "u16"
entries = [{ key = 12391, name = "mode", values = { 10 = "heating", 15 = "standby", -1 = "none" } }]
"#,
    )
    .unwrap();
    let d = decode(&defs, "3008502203cc6730 / 020a00").unwrap();
    assert_eq!(d.readings[0].label.as_deref(), Some("heating"));
    let d = decode(&defs, "3008502203cc6730 / 02ffff").unwrap();
    assert_eq!(d.readings[0].label.as_deref(), Some("none"));
    let d = decode(&defs, "3008502203cc6730 / 020b00").unwrap();
    assert_eq!(d.readings[0].label, None);
    assert!(
        Definitions::from_toml("[[message]]\nname = \"x\"\npb = 1\nsb = 2\nfields = [{ name = \"h\", at = 0, type = \"hex\", len = 1, values = { 1 = \"a\" } }]")
            .unwrap_err()
            .0
            .contains("numeric")
    );
}

const LIB_CATEGORIES: &str = r#"
[[category]]
name = "temps"
title = "Temperatures"
[[category]]
name = "unknown"
collapsed = true
"#;

const LIB_HEATER: &str = r#"
[device]
title = "Heater"

[[message]]
name = "status"
pb = 0x50
sb = 0x23
fields = [{ name = "state", at = 0, type = "u8" }]

[[registers]]
name = "params"
pb = 0x50
sb = 0x22
prefix = "cc"
key = "u16"
category = "temps"
entries = [{ key = 12, name = "outside", factor = 0.1 }]
"#;

const LIB_MIXER: &str = r#"
[[registers]]
name = "mixer_params"
pb = 0x50
sb = 0x22
prefix = "cc"
key = "u16"
category = "temps"
entries = [{ key = 12, name = "mixer_temp", factor = 0.1 }]
"#;

fn library(name: &str) -> Result<String, String> {
    match name {
        "categories" => Ok(LIB_CATEGORIES.into()),
        "acme/heater" => Ok(LIB_HEATER.into()),
        "acme/mixer" => Ok(LIB_MIXER.into()),
        _ => Err(format!("{name}: not found")),
    }
}

#[test]
fn device_library() {
    let defs = Definitions::from_toml_with_library(
        r#"
library = "lib"
include = ["categories"]

[devices]
08 = { name = "boiler", type = "acme/heater" }
03 = { name = "boiler", type = "acme/heater" }
51 = { name = "circuit", type = "acme/mixer" }
30 = "controller"

[[category]]
name = "unknown"
title = "Not known"
[[category]]
name = "local"

[[registers]]
name = "register_5022"
pb = 0x50
sb = 0x22
prefix = "cc"
key = "u16"
unknown = "reg_{key}"
unknown_category = "unknown"
"#,
        library,
    )
    .unwrap();
    let cats: Vec<_> = defs
        .categories()
        .iter()
        .map(|c| (c.name.as_str(), c.title.as_str(), c.collapsed))
        .collect();
    assert_eq!(
        cats,
        [
            ("temps", "Temperatures", false),
            ("unknown", "Not known", true),
            ("local", "local", false)
        ]
    );

    // the same register is a different value on each device
    let d = decode(&defs, "3008502203cc0c00 / 025300").unwrap();
    assert_eq!(
        (d.message.as_str(), d.device.as_str()),
        ("register_5022", "boiler")
    );
    assert_eq!(values(&d), [("outside", n(8.3))]);
    let d = decode(&defs, "3051502203cc0c00 / 025300").unwrap();
    assert_eq!(
        (d.device.as_str(), values(&d)),
        ("circuit", vec![("mixer_temp", n(8.3))])
    );
    // unbound address: unknown pattern of the installation file
    let d = decode(&defs, "3052502203cc0c00 / 025300").unwrap();
    assert_eq!(values(&d), [("reg_12", n(83.0))]);
    assert_eq!(d.readings[0].category.as_deref(), Some("unknown"));

    // device messages: to the device, or broadcast from it
    assert!(decode(&defs, "300850230100 / 0105").is_some());
    let d = decode(&defs, "03fe50230107").unwrap();
    assert_eq!(
        (d.device.as_str(), values(&d)),
        ("boiler", vec![("state", n(7.0))])
    );
    assert_eq!(decode(&defs, "30fe50230107"), None);
    assert_eq!(decode(&defs, "305150230100 / 0105"), None);

    let err = |root: &str| {
        Definitions::from_toml_with_library(root, library)
            .unwrap_err()
            .0
    };
    assert!(err("[devices]\n08 = { name = \"a\", type = \"acme/none\" }").contains("not found"));
    assert!(err("include = [\"categories\"]\n[[message]]\nname = \"x\"\npb = 1\nsb = 2\ncategory = \"nope\"").contains("unknown category nope"));
    assert!(
        Definitions::from_toml("include = [\"categories\"]")
            .unwrap_err()
            .0
            .contains("no library")
    );
}

#[test]
fn no_dst_in_device_files() {
    let err = Definitions::from_toml_with_library(
        "[devices]\n08 = { name = \"a\", type = \"x\" }",
        |_| Ok("[[registers]]\nname = \"r\"\npb = 1\nsb = 2\nkey = \"u8\"\nentries = [{ dst = 8, key = 1, name = \"a\" }]".into()),
    )
    .unwrap_err()
    .0;
    assert!(
        err.contains("x: registers r") && err.contains("no dst"),
        "{err}"
    );
}

#[test]
fn register_writes_and_broadcasts() {
    let lib = r#"
[[registers]]
name = "register"
key = "u16"
commands = [
  { pb = 0x50, sb = 0x22, prefix = "cc" },
  { pb = 0x50, sb = 0x23, prefix = "xx", part = "request" },
]
entries = [
  { key = 10830, name = "status", type = "u16" },
  { key = 10830, name = "cooling", type = "bit", bit = 3 },
  { key = 10161, name = "minute", type = "u8" },
  { key = 10161, name = "hour", type = "u8", at = 1 },
]
"#;
    let defs = Definitions::from_toml_with_library(
        r#"
library = "lib"
[devices]
30 = { name = "controller", type = "wolf/bm-2" }
35 = { name = "controller", type = "wolf/bm-2" }

[[registers]]
name = "register"
key = "u16"
unknown = "reg_{key}"
commands = [
  { pb = 0x50, sb = 0x22, prefix = "cc" },
  { pb = 0x50, sb = 0x23, prefix = "xx", part = "request" },
]
"#,
        |_| Ok(lib.into()),
    )
    .unwrap();
    // broadcast from the controller: matched by sender, value after the key
    let d = decode(&defs, "30fe502305fc4e2a4800").unwrap();
    assert_eq!(d.device, "controller");
    assert_eq!(values(&d), [("status", n(72.0)), ("cooling", n(1.0))]);
    // read from its slave address: value in the response
    let d = decode(&defs, "3135502203ccb127 / 021f17").unwrap();
    assert_eq!(values(&d), [("minute", n(31.0)), ("hour", n(23.0))]);
    // write to its master address
    let d = decode(&defs, "313050230500b1271f17").unwrap();
    assert_eq!(values(&d), [("minute", n(31.0)), ("hour", n(23.0))]);
    // unknown register of a broadcast
    let d = decode(&defs, "f1fe502305107e010200").unwrap();
    assert_eq!(
        (d.device.as_str(), values(&d)),
        ("addr_f1", vec![("reg_382", n(2.0))])
    );
    // a read without response is not a write
    assert_eq!(decode(&defs, "3008502203cc0c00"), None);
    assert!(
        Definitions::from_toml("[[registers]]\nname = \"r\"\nkey = \"u8\"")
            .unwrap_err()
            .0
            .contains("either pb")
    );
}

#[test]
fn standard_identification() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../testdata/definitions/standard/ebus.toml"
    ))
    .unwrap();
    let defs = Definitions::from_toml(&text).unwrap();
    let response = [0x19, 0x00, 0x20, 0x00, 0x00, 0xc0, 0x02, 0x04, 0x01, 0x00];
    let d = defs
        .decode(&Frame {
            src: 0x31,
            dst: 0x35,
            pb: 0x07,
            sb: 0x04,
            data: &[],
            response: Some(&response),
        })
        .unwrap();
    let get = |n: &str| {
        d.readings
            .iter()
            .find(|r| r.name == n)
            .unwrap()
            .value
            .clone()
    };
    assert_eq!(get("manufacturer"), Value::Number(25.0));
    assert_eq!(get("sw_version"), Value::Number(2.0));
    assert_eq!(get("sw_revision"), Value::Number(4.0));
}

#[test]
fn texts_in_languages() {
    let defs = Definitions::from_toml(
        r#"
[[category]]
name = "op"
title = { en = "Operation", de = "Betrieb" }
[[category]]
name = "plain"
title = "Plain"

[[registers]]
name = "params"
pb = 0x50
sb = 0x22
prefix = "cc"
key = "u16"
category = "op"
entries = [{ key = 12391, name = "mode", text = { en = "Mode", de = "Betriebsart" }, values = { 10 = { en = "heating", de = "Heizen" }, 15 = "standby" } }]
"#,
    )
    .unwrap();
    let c = &defs.categories()[0];
    assert_eq!(
        (c.title.as_str(), c.titles["de"].as_str()),
        ("Operation", "Betrieb")
    );
    assert_eq!(defs.categories()[1].titles.get("de"), None);
    let r = &decode(&defs, "3008502203cc6730 / 020a00").unwrap().readings[0];
    assert_eq!(r.label.as_deref(), Some("heating"));
    assert_eq!(r.label_texts.as_ref().unwrap()["de"], "Heizen");
    assert_eq!(r.text.as_ref().unwrap()["de"], "Betriebsart");
    let r = &decode(&defs, "3008502203cc6730 / 020f00").unwrap().readings[0];
    assert_eq!(r.label.as_deref(), Some("standby"));
    assert_eq!(r.label_texts.as_ref().unwrap().get("de"), None);
    // English is required
    let err = Definitions::from_toml("[[category]]\nname = \"x\"\ntitle = { de = \"X\" }")
        .unwrap_err()
        .0;
    assert!(err.contains("default language"), "{err}");
}

fn table_field(name: &'static str) -> model::Field {
    model::Field {
        name: name.into(),
        kind: DataType::U8,
        at: 0,
        part: table::Part::Response,
        factor: table::Factor::ONE,
        unit: None,
        bit: 0,
        len: 0,
        invalid: None,
        category: None,
        labels: Vec::new(),
        text: None,
    }
}

fn group(
    scope: table::Scope,
    device: Option<&'static str>,
    entries: &[(u16, &'static str)],
) -> model::EntryGroup {
    model::EntryGroup {
        scope,
        device: device.map(Into::into),
        entries: entries
            .iter()
            .map(|(key, name)| model::RegisterEntry {
                key: *key,
                fields: vec![table_field(name)],
            })
            .collect::<Vec<_>>(),
    }
}

#[test]
fn groups_of_one_scope_are_all_searched() {
    use table::Scope;
    let set = model::RegisterSet {
        name: "r".into(),
        pb: 0x50,
        sb: 0x22,
        prefix: Vec::new(),
        key: table::KeyType::U8,
        part: table::Part::Response,
        unknown: None,
        default: table_field("value"),
        groups: vec![
            group(Scope::Any, None, &[(5, "any5")]),
            group(Scope::Any, Some("a"), &[(1, "a1"), (3, "a3")]),
            group(Scope::Any, Some("b"), &[(2, "b2"), (3 + 4, "b7")]),
            group(Scope::Address(8), None, &[(3, "addr3")]),
            group(Scope::Type(0), Some("t"), &[(1, "t1")]),
        ],
    };
    let model = model::Library {
        types: vec![model::DeviceType {
            name: "t".into(),
            title: String::new(),
            description: String::new(),
        }],
        registers: vec![set],
        ..model::Library::default()
    };
    let image = crate::image::write(&model, crate::image::Select::All).unwrap();
    let lib = table::Library::new(vec![crate::image::Image::new(image).unwrap()]).unwrap();
    let devices = [
        table::Device {
            address: 8,
            name: "d8".into(),
            device_type: Some(0),
        },
        table::Device {
            address: 9,
            name: "d9".into(),
            device_type: Some(0),
        },
    ];
    let decode = |dst: u8, key: u8| {
        let frame = Frame {
            src: 0x10,
            dst,
            pb: 0x50,
            sb: 0x22,
            data: &[key],
            response: Some(&[7]),
        };
        lib.decode(&devices, &frame)
            .map(|d| (d.readings[0].name().into_owned(), d.device.to_string()))
    };
    let some = |n: &str, d: &str| Some((n.to_string(), d.to_string()));
    // the device name comes from the group
    assert_eq!(decode(0x20, 5), some("any5", "addr_20"));
    assert_eq!(decode(0x20, 1), some("a1", "a"));
    assert_eq!(decode(0x20, 3), some("a3", "a"));
    assert_eq!(decode(0x20, 2), some("b2", "b"));
    assert_eq!(decode(0x20, 7), some("b7", "b"));
    assert_eq!(decode(0x20, 4), None);
    // Address > Type > Any
    assert_eq!(decode(8, 3), some("addr3", "d8"));
    assert_eq!(decode(8, 1), some("t1", "t"));
    assert_eq!(decode(9, 3), some("a3", "a"));
    assert_eq!(decode(8, 2), some("b2", "b"));
    assert_eq!(lib.fields().count(), 8);
}

#[test]
fn loaded_entries_are_grouped() {
    let defs = Definitions::from_toml(
        r#"
[[registers]]
name = "r"
pb = 1
sb = 2
key = "u8"
entries = [
  { key = 9, name = "c" },
  { dst = 8, key = 3, name = "x" },
  { key = 1, name = "a", device = "dev" },
  { key = 2, name = "b" },
  { key = 7, name = "d", device = "dev" },
]
"#,
    )
    .unwrap();
    let set = &defs.model().registers[0];
    let got: Vec<_> = set
        .groups
        .iter()
        .map(|g| {
            (
                g.scope,
                g.device.as_deref(),
                g.entries.iter().map(|e| e.key).collect::<Vec<_>>(),
            )
        })
        .collect();
    use table::Scope::*;
    assert_eq!(
        got,
        [
            (Any, None, vec![2, 9]),
            (Any, Some("dev"), vec![1, 7]),
            (Address(8), None, vec![3]),
        ]
    );
    let d = decode(&defs, "100801020107 / 0107");
    assert_eq!(d.unwrap().device, "dev");
}

#[test]
fn duplicate_keys_are_refused() {
    let err = |entries: &str| {
        Definitions::from_toml(&format!(
            "[[registers]]\nname = \"r\"\npb = 1\nsb = 2\nkey = \"u8\"\nentries = [{entries}]"
        ))
        .unwrap_err()
        .0
    };
    assert!(
        err("{ key = 1, name = \"a\" }, { key = 1, name = \"a\" }")
            .contains("duplicate key 0x0001")
    );
    // one key, two devices
    assert!(
        err("{ key = 1, name = \"a\" }, { key = 1, name = \"b\", device = \"x\" }")
            .contains("duplicate key")
    );
    // same key in another scope or with another field name: fine
    Definitions::from_toml(
        "[[registers]]\nname = \"r\"\npb = 1\nsb = 2\nkey = \"u8\"\nentries = [{ key = 1, name = \"a\" }, { key = 1, name = \"b\", type = \"u8\", at = 0 }, { dst = 8, key = 1, name = \"a\" }]",
    )
    .unwrap();
}

#[test]
fn text_languages() {
    use table::Text;
    let t = Text("Outside\u{1e}Außen");
    assert_eq!(
        t.iter().collect::<Vec<_>>(),
        [("en", "Outside"), ("de", "Außen")]
    );
    assert_eq!(
        (t.en(), t.get("de"), t.get("en"), t.get("fr")),
        ("Outside", Some("Außen"), Some("Outside"), None)
    );
    // English only (trailing slot omitted or empty)
    for s in ["Outside", "Outside\u{1e}"] {
        let t = Text(s);
        assert_eq!(t.iter().collect::<Vec<_>>(), [("en", "Outside")]);
        assert_eq!((t.en(), t.get("de")), ("Outside", None));
    }
    // German only
    let t = Text("\u{1e}Außen");
    assert_eq!(t.iter().collect::<Vec<_>>(), [("de", "Außen")]);
    assert_eq!(
        (t.en(), t.get("en"), t.get("de")),
        ("", None, Some("Außen"))
    );
    let t = Text("");
    assert_eq!((t.iter().count(), t.en(), t.get("de")), (0, "", None));
}

#[test]
fn unknown_language_is_refused() {
    let err = |toml: &str| Definitions::from_toml(toml).unwrap_err().0;
    let e = err("[[category]]\nname = \"x\"\ntitle = { en = \"X\", fr = \"Y\" }");
    assert!(
        e.contains("category x") && e.contains("\"fr\"") && e.contains("en, de"),
        "{e}"
    );
    let e = err(
        "[[message]]\nname = \"m\"\npb = 1\nsb = 2\nfields = [{ name = \"f\", type = \"u8\", at = 0, text = { en = \"F\", it = \"G\" } }]",
    );
    assert!(
        e.contains("\"it\"") && e.contains("supported: en, de"),
        "{e}"
    );
    let e = err(
        "[[message]]\nname = \"m\"\npb = 1\nsb = 2\nfields = [{ name = \"f\", type = \"u8\", at = 0, values = { 1 = { en = \"a\", es = \"b\" } } }]",
    );
    assert!(e.contains("f: values: 1") && e.contains("\"es\""), "{e}");
}

#[test]
fn loaded_texts_keep_languages() {
    let defs = Definitions::from_toml(
        "[[category]]\nname = \"x\"\ntitle = { en = \"X\", de = \"Ix\" }\n[[category]]\nname = \"y\"\ntitle = \"Y\"",
    )
    .unwrap();
    let cats = &defs.model().categories;
    assert_eq!(cats[0].title.0, "X\u{1e}Ix");
    assert_eq!(cats[1].title.0, "Y");
}

#[test]
fn factors_are_exact_fractions() {
    use table::Factor;
    let f = |x| Factor::from_f64(x).map(|f| (f.num, f.den));
    assert_eq!(f(1.0), Some((1, 1)));
    assert_eq!(f(0.1), Some((1, 10)));
    assert_eq!(f(0.25), Some((1, 4)));
    assert_eq!(f(100.0), Some((100, 1)));
    assert_eq!(f(-0.5), Some((-1, 2)));
    assert_eq!(f(0.0), Some((0, 1)));
    assert_eq!(f(0.016666666667), Some((1, 60)));
    assert_eq!(f(0.003921568627), Some((1, 255)));
    assert_eq!(f(1e12), None);
    assert_eq!(f(f64::NAN), None);
    // 23.5, not 23.500000000000004 as 235 × 0.1 would be before rounding
    assert_eq!(Factor { num: 1, den: 10 }.apply(235.0), 23.5);

    let err = Definitions::from_toml(
        "[[message]]\nname = \"m\"\npb = 1\nsb = 2\nfields = [{ name = \"x\", at = 0, type = \"u8\", factor = 1e12 }]",
    )
    .unwrap_err()
    .0;
    assert!(err.contains("factor"), "{err}");
}
