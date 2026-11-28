//! Topic layout, payloads and Home Assistant discovery (see the crate docs).

use alloc::format;
use alloc::string::{String, ToString};

use serde_json::json;

/// Categories without Home Assistant entity, by default.
pub const DEFAULT_EXCLUDE: &[&str] = &["unknown", "duplicates"];
/// Categories whose entities are "diagnostic", by default.
pub const DEFAULT_DIAGNOSTIC: &[&str] = &["device", "settings", "secondary"];

/// Status payload: the publisher is connected.
pub const ONLINE: &str = "online";
/// Status payload: the publisher is gone (also the last will).
pub const OFFLINE: &str = "offline";

/// Topic layout and discovery settings.
pub struct Layout<'a> {
    /// Prefix of value and status topics (daemon default "ebus").
    pub base_topic: &'a str,
    /// Prefix of the discovery topics ("homeassistant").
    pub discovery_prefix: &'a str,
    /// Categories without Home Assistant entity.
    pub exclude_categories: &'a [&'a str],
    /// Categories whose entities are "diagnostic".
    pub diagnostic_categories: &'a [&'a str],
    /// `origin` of the discovery messages: name of the publisher.
    pub origin_name: &'a str,
    /// `origin` of the discovery messages: version of the publisher.
    pub origin_version: &'a str,
}

/// What discovery needs to know about a value.
pub struct Entity<'a> {
    pub device: &'a str,
    pub name: &'a str,
    pub unit: Option<&'a str>,
    pub category: Option<&'a str>,
    /// The value has a label (then the label topic is the state).
    pub has_label: bool,
    /// The value is a number (text values get no unit/classes).
    pub numeric: bool,
}

impl Layout<'_> {
    /// `<base>/status`
    pub fn status_topic(&self) -> String {
        format!("{}/status", self.base_topic)
    }

    /// `<base>/<device>/<name>`
    pub fn value_topic(&self, device: &str, name: &str) -> String {
        format!("{}/{device}/{name}", self.base_topic)
    }

    /// `<base>/<device>/<name>/label`
    pub fn label_topic(&self, device: &str, name: &str) -> String {
        format!("{}/{device}/{name}/label", self.base_topic)
    }

    /// `<prefix>/sensor/ebus_<device>/<name>/config`
    pub fn discovery_topic(&self, device: &str, name: &str) -> String {
        format!(
            "{}/sensor/ebus_{device}/{name}/config",
            self.discovery_prefix
        )
    }

    /// The discovery message as JSON text; `None` for names starting with
    /// `reg_` (unknown registers) and for excluded categories.
    pub fn discovery_message(&self, e: &Entity<'_>) -> Option<String> {
        let (device, name) = (e.device, e.name);
        if name.starts_with("reg_")
            || e.category
                .is_some_and(|c| self.exclude_categories.contains(&c))
        {
            return None;
        }
        let mut m = json!({
            "name": pretty(name),
            "unique_id": format!("ebus_{device}_{name}"),
            "object_id": format!("ebus_{device}_{name}"),
            "availability_topic": self.status_topic(),
            "device": {
                "identifiers": [format!("ebus_{device}")],
                "name": format!("eBUS {}", pretty(device)),
                "model": device,
            },
            "origin": {"name": self.origin_name, "sw_version": self.origin_version},
        });
        if e.has_label {
            // the label is the state; the number is in the plain topic
            m["state_topic"] = json!(self.label_topic(device, name));
        } else {
            m["state_topic"] = json!(self.value_topic(device, name));
            if e.numeric {
                let (class, state_class) = classes(e.unit);
                if let Some(unit) = e.unit {
                    m["unit_of_measurement"] = json!(unit);
                }
                if let Some(class) = class {
                    m["device_class"] = json!(class);
                }
                m["state_class"] = json!(state_class);
            }
        }
        if e.category
            .is_some_and(|c| self.diagnostic_categories.contains(&c))
        {
            m["entity_category"] = json!("diagnostic");
        }
        Some(m.to_string())
    }
}

/// A number as payload: no trailing `.0` ("8" for 8.0, "8.3").
pub fn number_payload(n: f64) -> String {
    format!("{n}")
}

/// `outside_temp` -> `Outside temp`.
pub fn pretty(name: &str) -> String {
    let words = name.replace('_', " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Home Assistant device class and state class for a unit.
pub fn classes(unit: Option<&str>) -> (Option<&'static str>, &'static str) {
    match unit {
        Some("°C") => (Some("temperature"), "measurement"),
        Some("kWh" | "Wh" | "MWh") => (Some("energy"), "total_increasing"),
        Some("W" | "kW") => (Some("power"), "measurement"),
        Some("bar") => (Some("pressure"), "measurement"),
        Some("h" | "min" | "s") => (Some("duration"), "measurement"),
        Some("Hz") => (Some("frequency"), "measurement"),
        Some("V") => (Some("voltage"), "measurement"),
        _ => (None, "measurement"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT: Layout<'static> = Layout {
        base_topic: "ebus",
        discovery_prefix: "homeassistant",
        exclude_categories: DEFAULT_EXCLUDE,
        diagnostic_categories: DEFAULT_DIAGNOSTIC,
        origin_name: "test",
        origin_version: "1.0",
    };

    fn entity<'a>(
        name: &'a str,
        unit: Option<&'a str>,
        category: &'a str,
        has_label: bool,
    ) -> Entity<'a> {
        Entity {
            device: "heatpump",
            name,
            unit,
            category: Some(category),
            has_label,
            numeric: true,
        }
    }

    fn msg(e: &Entity<'_>) -> Option<serde_json::Value> {
        LAYOUT
            .discovery_message(e)
            .map(|s| serde_json::from_str(&s).unwrap())
    }

    #[test]
    fn topics_and_payloads() {
        assert_eq!(LAYOUT.status_topic(), "ebus/status");
        assert_eq!(
            LAYOUT.value_topic("heatpump", "outside_temp"),
            "ebus/heatpump/outside_temp"
        );
        assert_eq!(
            LAYOUT.label_topic("heatpump", "outside_temp"),
            "ebus/heatpump/outside_temp/label"
        );
        assert_eq!(
            LAYOUT.discovery_topic("heatpump", "outside_temp"),
            "homeassistant/sensor/ebus_heatpump/outside_temp/config"
        );
        assert_eq!(number_payload(8.0), "8");
        assert_eq!(number_payload(8.3), "8.3");
        assert_eq!(pretty("outside_temp"), "Outside temp");
        assert_eq!(pretty(""), "");
    }

    #[test]
    fn discovery_messages() {
        let m = msg(&entity("outside_temp", Some("°C"), "outside", false)).unwrap();
        assert_eq!(m["name"], "Outside temp");
        assert_eq!(m["state_topic"], "ebus/heatpump/outside_temp");
        assert_eq!(m["device_class"], "temperature");
        assert_eq!(m["state_class"], "measurement");
        assert_eq!(m["unit_of_measurement"], "°C");
        assert_eq!(m["availability_topic"], "ebus/status");
        assert_eq!(m["device"]["identifiers"][0], "ebus_heatpump");
        assert_eq!(m["origin"]["name"], "test");
        assert_eq!(m["origin"]["sw_version"], "1.0");
        assert!(m.get("entity_category").is_none());

        let m = msg(&entity("energy_heating", Some("kWh"), "energy", false)).unwrap();
        assert_eq!(m["state_class"], "total_increasing");

        let m = msg(&entity("operating_mode", None, "operation", true)).unwrap();
        assert_eq!(m["state_topic"], "ebus/heatpump/operating_mode/label");
        assert!(m.get("state_class").is_none());

        let m = msg(&entity("compressor_mode", None, "settings", false)).unwrap();
        assert_eq!(m["entity_category"], "diagnostic");

        let mut e = entity("some_text", Some("°C"), "outside", false);
        e.numeric = false;
        let m = msg(&e).unwrap();
        assert!(m.get("unit_of_measurement").is_none());
        assert!(m.get("state_class").is_none());

        assert!(msg(&entity("reg_13086", None, "energy", false)).is_none());
        assert!(msg(&entity("boiler_temp_0503", None, "duplicates", false)).is_none());
    }
}
