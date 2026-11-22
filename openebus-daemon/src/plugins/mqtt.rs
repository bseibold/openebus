//! The `mqtt` plugin: publishes every decoded value to an MQTT broker, with
//! Home Assistant discovery. Publish only; it subscribes to nothing.
//!
//! Topics (all retained):
//! - `<base>/<device>/<name>`: the value (number or text), when it changes
//! - `<base>/<device>/<name>/label`: its label, for values that have one
//!   (e.g. an operating mode)
//! - `<base>/status`: `online`, or `offline` (also the last will)
//! - `<discovery_prefix>/sensor/ebus_<device>/<name>/config`: Home Assistant
//!   discovery, for named values outside the excluded categories
//!
//! ```toml
//! [[plugin]]
//! name = "mqtt"
//! [plugin.config]
//! host = "localhost"
//! username = "ebus"
//! password_env = "EBUS_MQTT_PASSWORD"
//! ```

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result};
use ebus_decode::{Reading, Value};
use futures_util::future::BoxFuture;
use rumqttc::{AsyncClient, LastWill, MqttOptions, QoS};
use serde::Deserialize;
use serde_json::json;
use tokio::task::JoinHandle;

use crate::plugin::{Context, Event, Plugin};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MqttConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    /// Environment variable holding the password (instead of `password`).
    pub password_env: Option<String>,
    #[serde(default = "default_client_id")]
    pub client_id: String,
    /// Prefix of the value and status topics.
    #[serde(default = "default_base_topic")]
    pub base_topic: String,
    /// Publish Home Assistant discovery messages.
    #[serde(default = "yes")]
    pub discovery: bool,
    #[serde(default = "default_discovery_prefix")]
    pub discovery_prefix: String,
    /// Categories whose values get no Home Assistant entity (their topics
    /// are still published). Values named `reg_*` (unknown registers) never
    /// get one.
    #[serde(default = "default_exclude")]
    pub discovery_exclude_categories: Vec<String>,
    /// Categories whose entities are marked "diagnostic" in Home Assistant.
    #[serde(default = "default_diagnostic")]
    pub diagnostic_categories: Vec<String>,
    /// Messages queued while the broker is unreachable; everything is
    /// published again after reconnecting.
    #[serde(default = "default_queue")]
    pub queue: usize,
}

fn default_host() -> String {
    "localhost".into()
}
fn default_port() -> u16 {
    1883
}
fn default_client_id() -> String {
    "openebus-daemon".into()
}
fn default_base_topic() -> String {
    "ebus".into()
}
fn default_discovery_prefix() -> String {
    "homeassistant".into()
}
fn default_exclude() -> Vec<String> {
    vec!["unknown".into(), "duplicates".into()]
}
fn default_diagnostic() -> Vec<String> {
    vec!["device".into(), "settings".into(), "secondary".into()]
}
fn default_queue() -> usize {
    10_000
}
fn yes() -> bool {
    true
}

impl MqttConfig {
    fn password(&self) -> Result<Option<String>> {
        match (&self.password, &self.password_env) {
            (Some(p), _) => Ok(Some(p.clone())),
            (None, Some(var)) => std::env::var(var)
                .map(Some)
                .with_context(|| format!("environment variable {var}")),
            (None, None) => Ok(None),
        }
    }

    fn status_topic(&self) -> String {
        format!("{}/status", self.base_topic)
    }

    fn value_topic(&self, device: &str, name: &str) -> String {
        format!("{}/{device}/{name}", self.base_topic)
    }

    fn discovery_topic(&self, device: &str, name: &str) -> String {
        format!(
            "{}/sensor/ebus_{device}/{name}/config",
            self.discovery_prefix
        )
    }

    /// The Home Assistant discovery message of a value, if it gets an entity.
    fn discovery_message(&self, device: &str, r: &Reading) -> Option<serde_json::Value> {
        if r.name.starts_with("reg_")
            || r.category
                .as_ref()
                .is_some_and(|c| self.discovery_exclude_categories.contains(c))
        {
            return None;
        }
        let topic = self.value_topic(device, &r.name);
        let mut m = json!({
            "name": pretty(&r.name),
            "unique_id": format!("ebus_{device}_{}", r.name),
            "object_id": format!("ebus_{device}_{}", r.name),
            "availability_topic": self.status_topic(),
            "device": {
                "identifiers": [format!("ebus_{device}")],
                "name": format!("eBUS {}", pretty(device)),
                "model": device,
            },
            "origin": {"name": "openebus-daemon", "sw_version": env!("CARGO_PKG_VERSION")},
        });
        if r.label.is_some() {
            // the label is the state; the number is in the plain topic
            m["state_topic"] = json!(format!("{topic}/label"));
        } else {
            m["state_topic"] = json!(topic);
            if let Value::Number(_) = r.value {
                let (class, state_class) = classes(r.unit.as_deref());
                if let Some(unit) = &r.unit {
                    m["unit_of_measurement"] = json!(unit);
                }
                if let Some(class) = class {
                    m["device_class"] = json!(class);
                }
                m["state_class"] = json!(state_class);
            }
        }
        if r.category
            .as_ref()
            .is_some_and(|c| self.diagnostic_categories.contains(c))
        {
            m["entity_category"] = json!("diagnostic");
        }
        Some(m)
    }
}

/// `outside_temp` -> `Outside temp`.
fn pretty(name: &str) -> String {
    let words = name.replace('_', " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Home Assistant device class and state class for a unit.
fn classes(unit: Option<&str>) -> (Option<&'static str>, &'static str) {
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

/// A value as MQTT payload: numbers without trailing `.0`.
fn payload(value: &Value) -> String {
    match value {
        Value::Number(n) => format!("{n}"),
        Value::Text(t) => t.clone(),
    }
}

/// What has been published, to publish only changes and to repeat
/// everything after a reconnect.
#[derive(Default)]
struct Published {
    /// topic -> payload (values and labels)
    values: HashMap<String, String>,
    /// topic -> discovery message
    discovery: HashMap<String, String>,
    seen: HashSet<(String, String)>,
}

pub struct MqttPlugin {
    config: MqttConfig,
    client: Option<AsyncClient>,
    published: Arc<Mutex<Published>>,
    task: Option<JoinHandle<()>>,
}

impl MqttPlugin {
    pub fn new(config: MqttConfig) -> Self {
        Self {
            config,
            client: None,
            published: Arc::default(),
            task: None,
        }
    }

    fn publish(&self, topic: String, payload: String) {
        if let Some(client) = &self.client {
            // when the queue is full (broker down), the message is dropped;
            // it is repeated after reconnecting
            let _ = client.try_publish(topic, QoS::AtLeastOnce, true, payload);
        }
    }
}

impl Plugin for MqttPlugin {
    fn start<'a>(&'a mut self, ctx: &'a Context) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let c = &self.config;
            let mut options = MqttOptions::new(&c.client_id, &c.host, c.port);
            options.set_keep_alive(Duration::from_secs(30));
            options.set_last_will(LastWill::new(
                c.status_topic(),
                "offline",
                QoS::AtLeastOnce,
                true,
            ));
            if let Some(user) = &c.username {
                options.set_credentials(user, c.password()?.unwrap_or_default());
            }
            let (client, eventloop) = AsyncClient::new(options, c.queue.max(100));
            ctx.set_status(format!("connecting to {}:{}", c.host, c.port));
            self.task = Some(tokio::spawn(connection(
                eventloop,
                client.clone(),
                self.config.clone(),
                self.published.clone(),
                ctx.clone(),
            )));
            self.client = Some(client);
            Ok(())
        })
    }

    fn on_event<'a>(&'a mut self, event: &'a Event) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let Event::Telegram(t) = event else {
                return Ok(());
            };
            let Some(d) = &t.decoded else {
                return Ok(());
            };
            let mut out = Vec::new();
            {
                let mut p = self.published.lock().unwrap_or_else(|e| e.into_inner());
                for r in &d.readings {
                    let topic = self.config.value_topic(&d.device, &r.name);
                    let mut changed = |topic: String, payload: String| {
                        if p.values.get(&topic) != Some(&payload) {
                            p.values.insert(topic.clone(), payload.clone());
                            out.push((topic, payload));
                        }
                    };
                    if let Some(label) = &r.label {
                        changed(format!("{topic}/label"), label.clone());
                    }
                    changed(topic, payload(&r.value));
                    if self.config.discovery
                        && p.seen.insert((d.device.clone(), r.name.clone()))
                        && let Some(m) = self.config.discovery_message(&d.device, r)
                    {
                        let topic = self.config.discovery_topic(&d.device, &r.name);
                        p.discovery.insert(topic.clone(), m.to_string());
                        out.push((topic, m.to_string()));
                    }
                }
            }
            for (topic, payload) in out {
                self.publish(topic, payload);
            }
            Ok(())
        })
    }

    fn stop(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Some(client) = self.client.take() {
                let _ = client.try_publish(
                    self.config.status_topic(),
                    QoS::AtLeastOnce,
                    true,
                    "offline",
                );
                let _ = client.try_disconnect();
            }
            if let Some(task) = self.task.take() {
                // let the event loop send what is queued, then the disconnect
                let abort = task.abort_handle();
                if tokio::time::timeout(Duration::from_secs(3), task)
                    .await
                    .is_err()
                {
                    abort.abort();
                }
            }
        })
    }
}

/// Drives the connection; after every (re)connect, publishes the status,
/// the discovery messages and all values again.
async fn connection(
    mut eventloop: rumqttc::EventLoop,
    client: AsyncClient,
    config: MqttConfig,
    published: Arc<Mutex<Published>>,
    ctx: Context,
) {
    use rumqttc::{Event as MqttEvent, Outgoing, Packet};
    let mut backoff = Duration::from_secs(1);
    loop {
        match eventloop.poll().await {
            Ok(MqttEvent::Incoming(Packet::ConnAck(_))) => {
                backoff = Duration::from_secs(1);
                log::info!("MQTT: connected to {}:{}", config.host, config.port);
                ctx.set_status(format!("connected to {}:{}", config.host, config.port));
                let _ = client.try_publish(config.status_topic(), QoS::AtLeastOnce, true, "online");
                let p = published.lock().unwrap_or_else(|e| e.into_inner());
                for (topic, payload) in p.discovery.iter().chain(&p.values) {
                    let _ =
                        client.try_publish(topic.clone(), QoS::AtLeastOnce, true, payload.clone());
                }
            }
            Ok(MqttEvent::Outgoing(Outgoing::Disconnect)) => {
                // our own disconnect at shutdown: send it, then stop
                let _ = eventloop.poll().await;
                return;
            }
            Ok(_) => {}
            Err(e) => {
                log::warn!("MQTT: {e}; reconnecting in {backoff:?}");
                ctx.set_status(format!("disconnected: {e}"));
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(60));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> MqttConfig {
        toml::from_str("").unwrap()
    }

    fn reading(
        name: &str,
        value: f64,
        unit: Option<&str>,
        category: &str,
        label: Option<&str>,
    ) -> Reading {
        Reading {
            name: name.into(),
            value: Value::Number(value),
            unit: unit.map(Into::into),
            label: label.map(Into::into),
            label_texts: None,
            text: None,
            category: Some(category.into()),
        }
    }

    #[test]
    fn defaults_and_topics() {
        let c = config();
        assert_eq!(
            (c.host.as_str(), c.port, c.base_topic.as_str()),
            ("localhost", 1883, "ebus")
        );
        assert_eq!(
            c.value_topic("heatpump", "outside_temp"),
            "ebus/heatpump/outside_temp"
        );
        assert_eq!(
            c.discovery_topic("heatpump", "outside_temp"),
            "homeassistant/sensor/ebus_heatpump/outside_temp/config"
        );
        assert_eq!(payload(&Value::Number(8.0)), "8");
        assert_eq!(payload(&Value::Number(8.3)), "8.3");
        assert!(toml::from_str::<MqttConfig>("typo = 1").is_err());
    }

    #[test]
    fn discovery_messages() {
        let c = config();
        let m = c
            .discovery_message(
                "heatpump",
                &reading("outside_temp", 8.3, Some("°C"), "outside", None),
            )
            .unwrap();
        assert_eq!(m["name"], "Outside temp");
        assert_eq!(m["state_topic"], "ebus/heatpump/outside_temp");
        assert_eq!(m["device_class"], "temperature");
        assert_eq!(m["state_class"], "measurement");
        assert_eq!(m["unit_of_measurement"], "°C");
        assert_eq!(m["availability_topic"], "ebus/status");
        assert_eq!(m["device"]["identifiers"][0], "ebus_heatpump");
        assert!(m.get("entity_category").is_none());

        let m = c
            .discovery_message(
                "heatpump",
                &reading("energy_heating", 39242.0, Some("kWh"), "energy", None),
            )
            .unwrap();
        assert_eq!(m["state_class"], "total_increasing");

        let m = c
            .discovery_message(
                "heatpump",
                &reading(
                    "operating_mode",
                    10.0,
                    None,
                    "operation",
                    Some("Heating mode"),
                ),
            )
            .unwrap();
        assert_eq!(m["state_topic"], "ebus/heatpump/operating_mode/label");
        assert!(m.get("state_class").is_none());

        let m = c
            .discovery_message(
                "heatpump",
                &reading("compressor_mode", 0.0, None, "settings", None),
            )
            .unwrap();
        assert_eq!(m["entity_category"], "diagnostic");

        assert!(
            c.discovery_message("heatpump", &reading("reg_13086", 1.0, None, "energy", None))
                .is_none()
        );
        assert!(
            c.discovery_message(
                "heatpump",
                &reading("boiler_temp_0503", 1.0, None, "duplicates", None)
            )
            .is_none()
        );
    }
}
