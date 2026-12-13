//! Decoded values on the adapter: which device type is at which address
//! (a setting), the latest value of every field seen, and their JSON for
//! `GET /api/values`.
//!
//! The definitions are a fixed [`Library`] (compiled in, see the
//! `openebus-library` crate). A stored value is small: device index, a
//! reference to its field in the library, label index, time and the value
//! (text values own a string), kept in a `Vec` sorted by (device, field
//! id). Names, units, labels and texts stay in the library (in flash).

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use ebus_decode::table::{DecodedRef, Device, Field, Library};
use ebus_decode::{Frame, Value};
use openebus_api::Byte;
use serde::{Deserialize, Serialize};

/// Values stored at most; further new values are dropped (counted).
pub const MAX_VALUES: usize = 600;
/// Bound devices at most.
pub const MAX_DEVICES: usize = 16;
/// Distinct device names values can belong to (bound names and names given
/// by messages).
const MAX_NAMES: usize = 32;
/// Longest device name.
pub const MAX_NAME: usize = 32;

/// One bound device as set by the user: `{"address": "08", "name":
/// "heatpump", "type": "wolf/cha"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceSetting {
    pub address: Byte,
    pub name: String,
    /// Device type of the library (`wolf/cha`); absent: only a name.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
}

/// Why device settings were refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevicesError {
    TooMany,
    Name(String),
    Duplicate(u8),
    UnknownType(String),
}

impl core::fmt::Display for DevicesError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TooMany => write!(f, "at most {MAX_DEVICES} devices"),
            Self::Name(n) => write!(
                f,
                "invalid device name {n:?}: 1..{MAX_NAME} characters a-z, A-Z, 0-9, _ or -"
            ),
            Self::Duplicate(a) => write!(f, "address {a:02x} given twice"),
            Self::UnknownType(t) => write!(f, "unknown device type {t:?}"),
        }
    }
}

/// Whether `name` is a valid device name (also safe in MQTT topics).
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Checks device settings and binds them to the library's types.
pub fn bind(library: &Library, settings: &[DeviceSetting]) -> Result<Vec<Device>, DevicesError> {
    bind_known(library, settings, |_| false)
}

/// [`bind`], where a type that is not in the library but `known` (e.g. a
/// downloadable definition not installed yet) is accepted: the device is
/// bound without a type until the definition is there.
pub fn bind_known(
    library: &Library,
    settings: &[DeviceSetting],
    known: impl Fn(&str) -> bool,
) -> Result<Vec<Device>, DevicesError> {
    if settings.len() > MAX_DEVICES {
        return Err(DevicesError::TooMany);
    }
    let mut devices = Vec::with_capacity(settings.len());
    for (i, s) in settings.iter().enumerate() {
        if !valid_name(&s.name) {
            return Err(DevicesError::Name(s.name.clone()));
        }
        if settings[..i].iter().any(|o| o.address == s.address) {
            return Err(DevicesError::Duplicate(s.address.0));
        }
        let device_type = match &s.device_type {
            Some(t) => match library.type_index(t) {
                Some(i) => Some(i),
                None if known(t) => None,
                None => return Err(DevicesError::UnknownType(t.clone())),
            },
            None => None,
        };
        devices.push(Device {
            address: s.address.0,
            name: s.name.clone().into(),
            device_type,
        });
    }
    Ok(devices)
}

/// A stored value.
#[derive(Debug, Clone, PartialEq)]
struct Slot<'a> {
    /// Index into `Values::names`.
    device: u8,
    field: &'a Field,
    /// Index into the field's labels.
    label: Option<u16>,
    /// Seconds since start when it was last seen.
    time_s: u32,
    value: Value,
    /// Value or label changed since it was last taken for publishing.
    changed: bool,
    /// Its Home Assistant discovery message was taken for publishing.
    discovered: bool,
}

/// The latest values.
#[derive(Debug)]
pub struct Values<'a> {
    library: &'a Library,
    devices: Vec<Device>,
    names: Vec<String>,
    /// Sorted by (device, field id).
    slots: Vec<Slot<'a>>,
    /// New values dropped because the store was full.
    dropped: u32,
}

impl<'a> Values<'a> {
    /// An empty store for the installation `devices`.
    pub fn new(library: &'a Library, devices: Vec<Device>) -> Self {
        Self {
            library,
            devices,
            names: Vec::new(),
            slots: Vec::new(),
            dropped: 0,
        }
    }

    pub fn library(&self) -> &'a Library {
        self.library
    }

    /// The installation.
    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    /// Replaces the installation; the stored values go.
    pub fn set_devices(&mut self, devices: Vec<Device>) {
        *self = Self::new(self.library, devices);
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// New values dropped because the store was full.
    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    /// Decodes `frame` and stores its values; returns the decoded telegram
    /// (e.g. for MQTT), `None` if no definition matched.
    pub fn on_frame(&mut self, frame: &Frame<'_>, now_s: u32) -> Option<DecodedRef<'a, '_>> {
        let library: &'a Library = self.library;
        let decoded = library.decode(&self.devices, frame)?;
        let device = {
            let name = decoded.device.to_string();
            match self.names.iter().position(|n| *n == name) {
                Some(i) => i,
                None if self.names.len() < MAX_NAMES => {
                    self.names.push(name);
                    self.names.len() - 1
                }
                None => {
                    self.dropped = self.dropped.saturating_add(decoded.readings.len() as u32);
                    return Some(decoded);
                }
            }
        } as u8;
        for r in &decoded.readings {
            // keys without entry have no name of their own here
            if r.unknown.is_some() {
                continue;
            }
            let label = r.label.and_then(|l| {
                r.field
                    .labels
                    .iter()
                    .position(|(_, t)| core::ptr::eq(t, l))
                    .map(|i| i as u16)
            });
            let key = (device, r.field.id);
            match self
                .slots
                .binary_search_by_key(&key, |s| (s.device, s.field.id))
            {
                Ok(i) => {
                    let slot = &mut self.slots[i];
                    if slot.value != r.value || slot.label != label {
                        slot.value = r.value.clone();
                        slot.label = label;
                        slot.changed = true;
                    }
                    slot.time_s = now_s;
                }
                Err(_) if self.slots.len() >= MAX_VALUES => {
                    self.dropped = self.dropped.saturating_add(1);
                }
                Err(i) => self.slots.insert(
                    i,
                    Slot {
                        device,
                        field: r.field,
                        label,
                        time_s: now_s,
                        value: r.value.clone(),
                        changed: true,
                        discovered: false,
                    },
                ),
            }
        }
        Some(decoded)
    }

    /// Marks every value as unpublished, e.g. after (re)connecting to the
    /// broker: values and discovery messages are all sent again.
    pub fn mark_unpublished(&mut self) {
        for slot in &mut self.slots {
            slot.changed = true;
            slot.discovered = false;
        }
    }

    /// The next value from `from` on that changed (or whose discovery is
    /// due), with its index; its flags are cleared, so the caller publishes
    /// it now (a failed publish is repaired by [`Self::mark_unpublished`]
    /// at the reconnect). `None`: nothing (more) to publish.
    pub fn take_unpublished(&mut self, from: usize) -> Option<(usize, Publish<'a>)> {
        let library = self.library;
        let (i, slot) = self
            .slots
            .iter_mut()
            .enumerate()
            .skip(from)
            .find(|(_, s)| s.changed || !s.discovered)?;
        let item = Publish {
            device: self.names[usize::from(slot.device)].clone(),
            field: slot.field,
            value: slot.value.clone(),
            label: slot
                .label
                .and_then(|l| slot.field.labels.get(usize::from(l)))
                .map(|(_, t)| t.en()),
            category: slot
                .field
                .category
                .and_then(|c| library.categories.get(usize::from(c)))
                .map(|c| &*c.name),
            value_changed: slot.changed,
            discovery: !slot.discovered,
        };
        slot.changed = false;
        slot.discovered = true;
        Some((i, item))
    }

    /// JSON of value `index` (0..[`Self::len`]) for `GET /api/values`, texts
    /// in `language` (English if not given); `None` past the end.
    pub fn value_json(&self, index: usize, language: &str, now_s: u32) -> Option<String> {
        let library = self.library;
        let slot = self.slots.get(index)?;
        let field = slot.field;
        let text_in = |t: &ebus_decode::table::Text| -> String {
            t.get(language).unwrap_or_else(|| t.en()).to_string()
        };
        let item = ValueJson {
            device: &self.names[usize::from(slot.device)],
            name: &field.name,
            value: match &slot.value {
                Value::Number(n) => JsonValue::Number(*n),
                Value::Text(t) => JsonValue::Text(t),
            },
            unit: field.unit.as_deref(),
            label: slot
                .label
                .and_then(|i| field.labels.get(usize::from(i)))
                .map(|(_, t)| text_in(t)),
            text: field.text.as_ref().map(text_in),
            category: field
                .category
                .and_then(|c| library.categories.get(usize::from(c)))
                .map(|c| &*c.name),
            age_s: now_s.saturating_sub(slot.time_s),
        };
        serde_json::to_string(&item).ok()
    }
}

/// A value to publish (see [`Values::take_unpublished`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Publish<'a> {
    pub device: String,
    pub field: &'a Field,
    pub value: Value,
    /// The label in English (MQTT payloads are not translated).
    pub label: Option<&'a str>,
    /// Category name.
    pub category: Option<&'a str>,
    /// Value (and label) are due.
    pub value_changed: bool,
    /// The discovery message is due.
    pub discovery: bool,
}

#[derive(Serialize)]
#[serde(untagged)]
enum JsonValue<'a> {
    Number(f64),
    Text(&'a str),
}

#[derive(Serialize)]
struct ValueJson<'a> {
    device: &'a str,
    name: &'a str,
    value: JsonValue<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<&'a str>,
    /// Seconds since the value was last seen.
    age_s: u32,
}

/// JSON before the values of `GET /api/values`: the device types of the
/// library, the categories (titles in `language`) and the installation; the
/// values follow as the array `values`, then `}`.
pub fn values_head_json(values: &Values<'_>, language: &str) -> String {
    let library = values.library();
    #[derive(Serialize)]
    struct Category<'a> {
        name: &'a str,
        title: &'a str,
        collapsed: bool,
    }
    #[derive(Serialize)]
    struct Head<'a> {
        categories: Vec<Category<'a>>,
        devices: Vec<DeviceSetting>,
        count: usize,
        dropped: u32,
    }
    let head = Head {
        categories: library
            .categories
            .iter()
            .map(|c| Category {
                name: &c.name,
                title: c.title.get(language).unwrap_or_else(|| c.title.en()),
                collapsed: c.collapsed,
            })
            .collect(),
        devices: settings_of(library, values.devices()),
        count: values.len(),
        dropped: values.dropped(),
    };
    let mut json = serde_json::to_string(&head).unwrap_or_else(|_| "{}".into());
    json.pop(); // the closing brace: the values follow
    json.push_str(",\"values\":[");
    json
}

/// The settings that give `devices`.
pub fn settings_of(library: &Library, devices: &[Device]) -> Vec<DeviceSetting> {
    devices
        .iter()
        .map(|d| DeviceSetting {
            address: Byte(d.address),
            name: d.name.to_string(),
            device_type: d
                .device_type
                .and_then(|t| library.types.get(usize::from(t)))
                .map(|t| t.name.to_string()),
        })
        .collect()
}

/// JSON of the library's device types for `GET /api/library`.
pub fn types_json(library: &Library) -> String {
    #[derive(Serialize)]
    struct Type<'a> {
        name: &'a str,
        title: &'a str,
        description: &'a str,
    }
    let types: Vec<Type<'_>> = library
        .types
        .iter()
        .map(|t| Type {
            name: &t.name,
            title: &t.title,
            description: &t.description,
        })
        .collect();
    #[derive(Serialize)]
    struct Types<'a> {
        types: Vec<Type<'a>>,
    }
    serde_json::to_string(&Types { types }).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use ebus_decode::Definitions;

    const LIB_HEATER: &str = r#"
[device]
title = "Acme heater"
description = "a heater"

[[registers]]
name = "register"
pb = 0x50
sb = 0x22
prefix = "xx"
key = "u16"
value = { type = "i16", invalid = 0x8000 }
entries = [
  { key = 12, name = "outside_temp", factor = 0.1, unit = "°C", category = "outside", text = { en = "Outside temperature", de = "Außentemperatur" } },
  { key = 13, name = "mode", type = "u8", values = { 0 = { en = "off", de = "aus" }, 1 = { en = "on", de = "an" } } },
]
"#;

    const BASE: &str = r#"
[[category]]
name = "outside"
title = { en = "Outside", de = "Außen" }
"#;

    fn library() -> Library {
        Definitions::from_toml_with_types(
            BASE,
            |name| match name {
                "acme/heater" => Ok(LIB_HEATER.into()),
                _ => Err("not found".into()),
            },
            &["acme/heater"],
        )
        .unwrap()
        .library()
        .clone()
    }

    fn setting(address: u8, name: &str, t: Option<&str>) -> DeviceSetting {
        DeviceSetting {
            address: Byte(address),
            name: name.into(),
            device_type: t.map(Into::into),
        }
    }

    fn read(key: u8, response: &[u8]) -> (Vec<u8>, &[u8]) {
        (vec![0xcc, key, 0x00], response)
    }

    fn frame<'a>(dst: u8, data: &'a [u8], response: &'a [u8]) -> Frame<'a> {
        Frame {
            src: 0x30,
            dst,
            pb: 0x50,
            sb: 0x22,
            data,
            response: Some(response),
        }
    }

    #[test]
    fn bind_checks_settings() {
        let lib = library();
        let ok = bind(&lib, &[setting(0x08, "heater", Some("acme/heater"))]).unwrap();
        assert_eq!(ok[0].device_type, Some(0));
        assert_eq!(
            bind(&lib, &[setting(0x08, "a b", None)]),
            Err(DevicesError::Name("a b".into()))
        );
        assert_eq!(
            bind(&lib, &[setting(0x08, "a", None), setting(0x08, "b", None)]),
            Err(DevicesError::Duplicate(0x08))
        );
        assert_eq!(
            bind(&lib, &[setting(0x08, "a", Some("acme/none"))]),
            Err(DevicesError::UnknownType("acme/none".into()))
        );
        let many: Vec<_> = (0..=MAX_DEVICES as u8)
            .map(|i| setting(i, "x", None))
            .collect();
        assert_eq!(bind(&lib, &many), Err(DevicesError::TooMany));
        assert_eq!(
            settings_of(&lib, &ok),
            [setting(0x08, "heater", Some("acme/heater"))]
        );
    }

    #[test]
    fn stores_latest_values() {
        let lib = library();
        let devices = bind(&lib, &[setting(0x08, "heater", Some("acme/heater"))]).unwrap();
        let mut values = Values::new(&lib, devices);

        let (data, resp) = read(12, &[0x53, 0x00]);
        assert!(values.on_frame(&frame(0x08, &data, resp), 10).is_some());
        let (data, resp) = read(13, &[0x01, 0x00]);
        values.on_frame(&frame(0x08, &data, resp), 11);
        assert_eq!(values.len(), 2);
        // a newer value replaces the older one
        let (data, resp) = read(12, &[0x54, 0x00]);
        values.on_frame(&frame(0x08, &data, resp), 20);
        assert_eq!(values.len(), 2);

        let json: Vec<String> = (0..values.len())
            .map(|i| values.value_json(i, "de", 25).unwrap())
            .collect();
        assert_eq!(
            json[0],
            r#"{"device":"heater","name":"outside_temp","value":8.4,"unit":"°C","text":"Außentemperatur","category":"outside","age_s":5}"#
        );
        assert_eq!(
            json[1],
            r#"{"device":"heater","name":"mode","value":1.0,"label":"an","age_s":14}"#
        );
        assert!(values.value_json(2, "de", 25).is_none());

        // unbound address: not decoded
        let (data, resp) = read(12, &[0x53, 0x00]);
        assert!(values.on_frame(&frame(0x15, &data, resp), 30).is_none());

        let head = values_head_json(&values, "en");
        assert_eq!(
            alloc::format!("{head}]}}"),
            r#"{"categories":[{"name":"outside","title":"Outside","collapsed":false}],"devices":[{"address":"08","name":"heater","type":"acme/heater"}],"count":2,"dropped":0,"values":[]}"#
        );
        values.set_devices(Vec::new());
        assert!(values.is_empty());
    }

    #[test]
    fn publishing_takes_changes_once() {
        let lib = library();
        let devices = bind(&lib, &[setting(0x08, "heater", Some("acme/heater"))]).unwrap();
        let mut values = Values::new(&lib, devices);
        let (data, resp) = read(12, &[0x53, 0x00]);
        values.on_frame(&frame(0x08, &data, resp), 1);
        let (data, resp) = read(13, &[0x01, 0x00]);
        values.on_frame(&frame(0x08, &data, resp), 1);

        let (i, p) = values.take_unpublished(0).unwrap();
        assert_eq!(
            (i, p.device.as_str(), &*p.field.name),
            (0, "heater", "outside_temp")
        );
        assert!(p.value_changed && p.discovery);
        assert_eq!(p.category, Some("outside"));
        let (i, p) = values.take_unpublished(i + 1).unwrap();
        assert_eq!((i, &*p.field.name, p.label), (1, "mode", Some("on")));
        assert!(values.take_unpublished(0).is_none());

        // the same value again: nothing new; a new value: only the value
        let (data, resp) = read(12, &[0x53, 0x00]);
        values.on_frame(&frame(0x08, &data, resp), 2);
        assert!(values.take_unpublished(0).is_none());
        let (data, resp) = read(12, &[0x54, 0x00]);
        values.on_frame(&frame(0x08, &data, resp), 3);
        let (_, p) = values.take_unpublished(0).unwrap();
        assert_eq!(p.value, Value::Number(8.4));
        assert!(p.value_changed && !p.discovery);
        assert!(values.take_unpublished(0).is_none());

        // reconnect: everything again
        values.mark_unpublished();
        assert!(values.take_unpublished(0).unwrap().1.discovery);
        assert!(values.take_unpublished(1).is_some());
        assert!(values.take_unpublished(0).is_none());
    }

    #[test]
    fn full_store_drops_new_values() {
        let lib = library();
        let mut values = Values::new(&lib, Vec::new());
        let field = lib.fields().next().unwrap();
        values.slots = (0..MAX_VALUES)
            .map(|_| Slot {
                device: 1,
                field,
                label: None,
                time_s: 0,
                value: Value::Number(0.0),
                changed: false,
                discovered: false,
            })
            .collect();
        values.names = vec!["a".into(), "b".into()];
        let devices = bind(&lib, &[setting(0x08, "heater", Some("acme/heater"))]).unwrap();
        values.devices = devices;
        let (data, resp) = read(12, &[0x53, 0x00]);
        values.on_frame(&frame(0x08, &data, resp), 1);
        assert_eq!(values.len(), MAX_VALUES);
        assert_eq!(values.dropped(), 1);
    }

    #[test]
    fn types() {
        assert_eq!(
            types_json(&library()),
            r#"{"types":[{"name":"acme/heater","title":"Acme heater","description":"a heater"}]}"#
        );
    }
}
