//! What the API shows: latest values, recent telegrams, adapter status; and
//! the event stream for live updates.

use std::collections::{BTreeMap, VecDeque};
use std::sync::RwLock;
use std::time::SystemTime;

use ebus_decode::{Decoded, Texts, Value};
use openebus::{Event, Telegram};
use serde::Serialize;
use tokio::sync::broadcast;
use utoipa::ToSchema;

use crate::util::millis;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A decoded value: number or text.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(untagged)]
pub enum ValueOut {
    Number(f64),
    Text(String),
}

impl From<&Value> for ValueOut {
    fn from(v: &Value) -> Self {
        match v {
            Value::Number(n) => Self::Number(*n),
            Value::Text(s) => Self::Text(s.clone()),
        }
    }
}

/// One value of a telegram.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Reading {
    pub name: String,
    pub value: ValueOut,
    pub unit: Option<String>,
    /// Meaning of the value (e.g. an operating mode), if defined; English.
    pub label: Option<String>,
    /// The label by language (`en`, `de`, ...).
    pub label_texts: Option<Texts>,
    /// Description of the value by language, if defined.
    pub text: Option<Texts>,
    /// Display category (see `/categories`).
    pub category: Option<String>,
}

/// A telegram seen on the bus, with its decoding.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct TelegramInfo {
    /// Milliseconds since the epoch (UTC).
    pub time: i64,
    /// Addresses and command bytes, hex.
    pub src: String,
    pub dst: String,
    pub pb: String,
    pub sb: String,
    /// Data bytes, hex.
    pub data: String,
    /// Response data, hex (master-slave telegrams; also accepted from a
    /// master that answers like a slave).
    pub response: Option<String>,
    /// Nobody acknowledged the command (the destination is absent).
    pub unanswered: bool,
    /// The receiver rejected the command (NAK, not repeated).
    pub rejected: bool,
    /// Device the values belong to, if decoded.
    pub device: Option<String>,
    /// Matching message or register set, if decoded.
    pub message: Option<String>,
    pub readings: Vec<Reading>,
}

impl TelegramInfo {
    pub fn new(t: &Telegram, decoded: Option<&Decoded>) -> Self {
        Self {
            time: millis(t.time),
            src: format!("{:02x}", t.src),
            dst: format!("{:02x}", t.dst),
            pb: format!("{:02x}", t.pb),
            sb: format!("{:02x}", t.sb),
            data: hex(&t.data),
            response: t.response.as_deref().map(hex),
            unanswered: t.unanswered,
            rejected: t.rejected,
            device: decoded.map(|d| d.device.clone()),
            message: decoded.map(|d| d.message.clone()),
            readings: decoded
                .map(|d| {
                    d.readings
                        .iter()
                        .map(|r| Reading {
                            name: r.name.clone(),
                            value: (&r.value).into(),
                            unit: r.unit.clone(),
                            label: r.label.clone(),
                            label_texts: r.label_texts.as_deref().cloned(),
                            text: r.text.as_deref().cloned(),
                            category: r.category.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

/// The latest value of a field.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct CurrentValue {
    pub name: String,
    pub value: ValueOut,
    pub unit: Option<String>,
    /// Meaning of the value, if defined; English.
    pub label: Option<String>,
    /// The label by language (`en`, `de`, ...).
    pub label_texts: Option<Texts>,
    /// Description of the value by language, if defined.
    pub text: Option<Texts>,
    /// Display category (see `/categories`).
    pub category: Option<String>,
    /// When it was last seen (ms since the epoch).
    pub time: i64,
}

/// The latest values of a device.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct DeviceValues {
    pub device: String,
    pub values: Vec<CurrentValue>,
}

/// Adapter and bus status.
#[derive(Debug, Clone, PartialEq, Default, Serialize, ToSchema)]
pub struct Status {
    /// Connected to the adapter.
    pub connected: bool,
    /// Description of the adapter connection.
    pub adapter: Option<String>,
    /// Since when connected or disconnected (ms since the epoch).
    pub since: i64,
    /// Bus signal present.
    pub signal: bool,
    /// Daemon start (ms since the epoch).
    pub started: i64,
    /// Counters since the daemon start.
    pub telegrams: u64,
    pub decoded: u64,
    /// Telegrams nobody acknowledged (absent destination); not bus errors.
    pub unanswered: u64,
    /// Telegrams the receiver rejected (NAK); not bus errors.
    pub rejected: u64,
    pub bus_errors: u64,
    pub last_error: Option<String>,
}

/// A display category of values.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct CategoryInfo {
    pub name: String,
    /// Title, English.
    pub title: String,
    /// The title by language (`en`, `de`, ...).
    pub titles: Texts,
    /// Shown collapsed by default.
    pub collapsed: bool,
}

impl From<&ebus_decode::Category> for CategoryInfo {
    fn from(c: &ebus_decode::Category) -> Self {
        Self {
            name: c.name.clone(),
            title: c.title.clone(),
            titles: c.titles.clone(),
            collapsed: c.collapsed,
        }
    }
}

/// Live update, sent on the event stream.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApiEvent {
    Telegram(TelegramInfo),
    Status(Status),
}

#[derive(Default)]
struct Inner {
    /// device -> field -> value
    values: BTreeMap<String, BTreeMap<String, CurrentValue>>,
    telegrams: VecDeque<TelegramInfo>,
    status: Status,
}

/// Shared between the bus task and the API.
pub struct State {
    inner: RwLock<Inner>,
    events: broadcast::Sender<ApiEvent>,
    history: usize,
}

impl State {
    /// Keeps the last `history` telegrams.
    pub fn new(history: usize) -> Self {
        let now = millis(SystemTime::now());
        Self {
            inner: RwLock::new(Inner {
                status: Status {
                    started: now,
                    since: now,
                    ..Status::default()
                },
                ..Inner::default()
            }),
            events: broadcast::channel(1024).0,
            history,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ApiEvent> {
        self.events.subscribe()
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(|e| e.into_inner())
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    fn publish_status(&self, inner: &Inner) {
        let _ = self.events.send(ApiEvent::Status(inner.status.clone()));
    }

    /// The adapter connection was opened (`Some(description)`) or lost.
    pub fn set_connected(&self, adapter: Option<String>) {
        let mut inner = self.write();
        inner.status.connected = adapter.is_some();
        if adapter.is_some() {
            inner.status.adapter = adapter;
        } else {
            inner.status.signal = false;
        }
        inner.status.since = millis(SystemTime::now());
        self.publish_status(&inner);
    }

    /// An adapter event, with the decoding of a telegram.
    pub fn on_event(&self, event: &Event, decoded: Option<&Decoded>) {
        let mut inner = self.write();
        match event {
            Event::Telegram(t) => {
                let info = TelegramInfo::new(t, decoded);
                inner.status.telegrams += 1;
                if t.unanswered {
                    inner.status.unanswered += 1;
                }
                if t.rejected {
                    inner.status.rejected += 1;
                }
                if let Some(d) = decoded {
                    inner.status.decoded += 1;
                    let device = inner.values.entry(d.device.clone()).or_default();
                    for r in &info.readings {
                        device.insert(
                            r.name.clone(),
                            CurrentValue {
                                name: r.name.clone(),
                                value: r.value.clone(),
                                unit: r.unit.clone(),
                                label: r.label.clone(),
                                label_texts: r.label_texts.clone(),
                                text: r.text.clone(),
                                category: r.category.clone(),
                                time: info.time,
                            },
                        );
                    }
                }
                if self.history > 0 {
                    if inner.telegrams.len() >= self.history {
                        inner.telegrams.pop_front();
                    }
                    inner.telegrams.push_back(info.clone());
                }
                let _ = self.events.send(ApiEvent::Telegram(info));
            }
            Event::BusError { error, .. } => {
                inner.status.bus_errors += 1;
                inner.status.last_error = Some(error.clone());
                self.publish_status(&inner);
            }
            Event::Signal(signal) => {
                inner.status.signal = *signal;
                self.publish_status(&inner);
            }
            Event::Config(_) | Event::Disconnected => {}
        }
    }

    pub fn status(&self) -> Status {
        self.read().status.clone()
    }

    pub fn values(&self) -> Vec<DeviceValues> {
        self.read()
            .values
            .iter()
            .map(|(device, values)| DeviceValues {
                device: device.clone(),
                values: values.values().cloned().collect(),
            })
            .collect()
    }

    /// The last `limit` telegrams, oldest first.
    pub fn telegrams(&self, limit: usize) -> Vec<TelegramInfo> {
        let inner = self.read();
        let skip = inner.telegrams.len().saturating_sub(limit);
        inner.telegrams.iter().skip(skip).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ebus_decode::Definitions;
    use std::time::{Duration, UNIX_EPOCH};

    const DEFS: &str = r#"
[devices]
08 = "heatpump"
[[registers]]
name = "params"
pb = 0x50
sb = 0x22
prefix = "cc"
key = "u16"
value = { type = "i16", invalid = 0x8000 }
entries = [{ key = 0x000c, name = "outside_temp", factor = 0.1, unit = "°C", category = "outside" }]
"#;

    fn telegram(secs: u64, value: u8) -> Telegram {
        Telegram {
            time: UNIX_EPOCH + Duration::from_secs(secs),
            src: 0x30,
            dst: 0x08,
            pb: 0x50,
            sb: 0x22,
            data: vec![0xcc, 0x0c, 0x00],
            response: Some(vec![value, 0x00]),
            unanswered: false,
            rejected: false,
        }
    }

    #[test]
    fn keeps_values_and_history() {
        let defs = Definitions::from_toml(DEFS).unwrap();
        let state = State::new(2);
        let mut events = state.subscribe();
        for (i, v) in [83, 84, 85].into_iter().enumerate() {
            let t = telegram(i as u64, v);
            let frame = ebus_decode::Frame {
                src: t.src,
                dst: t.dst,
                pb: t.pb,
                sb: t.sb,
                data: &t.data,
                response: t.response.as_deref(),
            };
            state.on_event(&Event::Telegram(t.clone()), defs.decode(&frame).as_ref());
        }
        let values = state.values();
        assert_eq!(values[0].device, "heatpump");
        assert_eq!(values[0].values[0].value, ValueOut::Number(8.5));
        assert_eq!(values[0].values[0].time, 2000);
        assert_eq!(values[0].values[0].category.as_deref(), Some("outside"));
        let telegrams = state.telegrams(10);
        assert_eq!(telegrams.len(), 2);
        assert_eq!(telegrams[1].response.as_deref(), Some("5500"));
        assert_eq!(state.status().telegrams, 3);
        match events.try_recv().unwrap() {
            ApiEvent::Telegram(t) => assert_eq!(t.readings[0].name, "outside_temp"),
            other => panic!("{other:?}"),
        }
        let json = serde_json::to_value(state.telegrams(1)).unwrap();
        assert_eq!(json[0]["readings"][0]["value"], 8.5);
    }

    #[test]
    fn counts_unanswered_telegrams_apart_from_errors() {
        let state = State::new(10);
        let mut t = telegram(0, 83);
        t.dst = 0xff;
        t.response = None;
        t.unanswered = true;
        state.on_event(&Event::Telegram(t), None);
        let status = state.status();
        assert_eq!(
            (
                status.telegrams,
                status.decoded,
                status.unanswered,
                status.bus_errors
            ),
            (1, 0, 1, 0)
        );
        assert!(state.telegrams(1)[0].unanswered);
    }

    #[test]
    fn counts_rejected_telegrams_apart_from_errors() {
        let state = State::new(10);
        let mut t = telegram(0, 83);
        t.response = None;
        t.rejected = true;
        state.on_event(&Event::Telegram(t), None);
        let status = state.status();
        assert_eq!(
            (status.telegrams, status.rejected, status.bus_errors),
            (1, 1, 0)
        );
        assert!(state.telegrams(1)[0].rejected);
    }
}
