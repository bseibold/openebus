//! MQTT client (standalone adapter): publishes the decoded values to a
//! broker, in the daemon's topic layout with Home Assistant discovery
//! (`openebus_mqtt::ha`); packets: `openebus_mqtt::packet`; settings:
//! `openebus_device::mqtt`.
//!
//! One TCP connection, plain MQTT 3.1.1, publish only. Values go out with
//! QoS 0, retained: over a working TCP connection they arrive, and after a
//! reconnect everything is published again (`Values::mark_unpublished`),
//! so no acknowledgements are kept in RAM. The status topic is `online`
//! after connecting and `offline` as the last will. Settings: JSON in NVS
//! (`oe_mqtt`); a change reconnects.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use critical_section::Mutex;
use embassy_futures::select::{Either3, select3};
use embassy_net::tcp::TcpSocket;
use embassy_net::{IpAddress, Stack};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use embedded_io_async::Write as _;
use esp_hal_wifimanager::Key;
use log::{info, warn};
use openebus_device::mqtt::{
    self as settings, MqttSettings, MqttSettingsError, MqttSettingsUpdate, MqttState, MqttStatus,
};
use openebus_mqtt::ha::{self, Entity, Layout};
use openebus_mqtt::packet::{self, Connect, ConnectReturnCode, Incoming, QoS, Will};

const KEY: Key = Key::from_str("oe_mqtt");

/// Keep-alive announced to the broker; a ping goes out after half of it
/// without sending, and a broker silent for 1.5 times it counts as gone.
const KEEP_ALIVE_S: u16 = 60;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How often pending values are looked for.
const PUBLISH_INTERVAL: Duration = Duration::from_secs(1);
/// Longest packet accepted from the broker (it only sends small ones).
const MAX_INCOMING: usize = 512;
const RX_BUF: usize = 512;
const TX_BUF: usize = 2048;

struct Runtime {
    settings: MqttSettings,
    state: MqttState,
    last_error: Option<String>,
    published: u32,
    connected_at: Option<Instant>,
    /// The last session got connected (resets the backoff).
    was_connected: bool,
}

static RUNTIME: Mutex<RefCell<Option<Runtime>>> = Mutex::new(RefCell::new(None));
/// Signalled when the settings change (reconnect with the new ones).
static CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

fn with<R>(f: impl FnOnce(&mut Runtime) -> R) -> R {
    critical_section::with(|cs| {
        let mut rt = RUNTIME.borrow_ref_mut(cs);
        f(rt.get_or_insert_with(|| Runtime {
            settings: MqttSettings::default(),
            state: MqttState::Off,
            last_error: None,
            published: 0,
            connected_at: None,
            was_connected: false,
        }))
    })
}

fn set_state(state: MqttState, error: Option<String>) {
    with(|rt| {
        rt.state = state;
        if error.is_some() || state == MqttState::Connected {
            rt.last_error = error;
        }
        rt.connected_at = (state == MqttState::Connected).then(Instant::now);
        rt.was_connected |= state == MqttState::Connected;
    });
}

/// Loads the settings from NVS.
pub async fn load() {
    let Some(nvs) = crate::config::nvs() else {
        return;
    };
    let Ok(json) = nvs.get::<String>(&KEY).await else {
        return;
    };
    match serde_json::from_str::<MqttSettings>(&json) {
        Ok(s) if s.validate().is_ok() => {
            info!(
                "MQTT: {} broker {}:{}",
                if s.enabled { "on," } else { "off," },
                s.host,
                s.port
            );
            with(|rt| rt.settings = s);
        }
        _ => warn!("MQTT: saved settings unreadable, ignored"),
    }
}

/// `GET /api/mqtt`.
pub fn status() -> MqttStatus {
    with(|rt| {
        MqttStatus::new(
            &rt.settings,
            rt.state,
            rt.last_error.clone(),
            rt.published,
            rt.connected_at.map(|t| t.elapsed().as_secs() as u32),
        )
    })
}

/// Why new settings were not taken.
pub enum SetError {
    Invalid(MqttSettingsError),
    Storage,
}

/// `POST /api/mqtt`: applies, saves, and reconnects with the new settings.
pub async fn set(update: &MqttSettingsUpdate) -> Result<MqttStatus, SetError> {
    let new = with(|rt| rt.settings.apply(update)).map_err(SetError::Invalid)?;
    let json = serde_json::to_string(&new).map_err(|_| SetError::Storage)?;
    if let Some(nvs) = crate::config::nvs() {
        nvs.set(&KEY, json.as_str())
            .await
            .map_err(|_| SetError::Storage)?;
    }
    with(|rt| rt.settings = new);
    CHANGED.signal(());
    Ok(status())
}

/// Why a connection ended.
enum Failure {
    Dns,
    Connect,
    Refused(ConnectReturnCode),
    Timeout,
    Io,
    Protocol,
    /// The settings changed: reconnect at once.
    Changed,
}

impl Failure {
    fn text(&self) -> String {
        match self {
            Self::Dns => "broker name not found".into(),
            Self::Connect => "broker not reachable".into(),
            Self::Refused(code) => alloc::format!("broker refused: {}", code.message()),
            Self::Timeout => "broker does not answer".into(),
            Self::Io => "connection lost".into(),
            Self::Protocol => "unexpected answer from the broker".into(),
            Self::Changed => "settings changed".into(),
        }
    }
}

/// Keeps the connection to the broker while MQTT is enabled.
#[embassy_executor::task]
pub async fn run(stack: Stack<'static>, mac: [u8; 6]) {
    let mut rx = vec![0u8; RX_BUF];
    let mut tx = vec![0u8; TX_BUF];
    let mut failures = 0u32;
    loop {
        let s = with(|rt| rt.settings.clone());
        if !s.enabled {
            set_state(MqttState::Off, None);
            CHANGED.wait().await;
            continue;
        }
        set_state(MqttState::Connecting, None);
        let failure = session(stack, &s, &mut rx, &mut tx, mac).await;
        if let Failure::Changed = failure {
            failures = 0;
            continue;
        }
        // a connection that was up starts the backoff anew
        if with(|rt| core::mem::take(&mut rt.was_connected)) {
            failures = 0;
        }
        failures += 1;
        let wait = settings::backoff_secs(failures);
        warn!(
            "MQTT: {} ({}:{}), retrying in {wait} s",
            failure.text(),
            s.host,
            s.port
        );
        set_state(MqttState::Error, Some(failure.text()));
        // a settings change retries at once
        let _ = with_timeout(Duration::from_secs(u64::from(wait)), CHANGED.wait()).await;
    }
}

async fn resolve(stack: Stack<'static>, host: &str) -> Result<IpAddress, Failure> {
    if let Ok(ip) = host.parse::<core::net::Ipv4Addr>() {
        return Ok(IpAddress::Ipv4(ip));
    }
    let found = with_timeout(
        CONNECT_TIMEOUT,
        stack.dns_query(host, embassy_net::dns::DnsQueryType::A),
    )
    .await
    .map_err(|_| Failure::Timeout)?
    .map_err(|_| Failure::Dns)?;
    found.first().copied().ok_or(Failure::Dns)
}

/// One connection: connect, publish until something fails.
async fn session(
    stack: Stack<'static>,
    s: &MqttSettings,
    rx: &mut [u8],
    tx: &mut [u8],
    mac: [u8; 6],
) -> Failure {
    let addr = match resolve(stack, &s.host).await {
        Ok(a) => a,
        Err(f) => return f,
    };
    let mut socket = TcpSocket::new(stack, rx, tx);
    socket.set_timeout(Some(Duration::from_secs(u64::from(KEEP_ALIVE_S) * 2)));
    match with_timeout(CONNECT_TIMEOUT, socket.connect((addr, s.port))).await {
        Err(_) => return Failure::Timeout,
        Ok(Err(_)) => return Failure::Connect,
        Ok(Ok(())) => {}
    }
    let failure = connected(&mut socket, s, mac).await;
    // tell the broker if we can (a clean disconnect means no last will:
    // send the offline status first)
    let mut out = Vec::new();
    let layout = layout(s);
    if packet::publish(
        &layout.status_topic(),
        ha::OFFLINE.as_bytes(),
        QoS::AtMostOnce,
        true,
        None,
        &mut out,
    )
    .is_ok()
    {
        packet::disconnect(&mut out);
        let _ = with_timeout(Duration::from_secs(1), socket.write_all(&out)).await;
        let _ = with_timeout(Duration::from_secs(1), socket.flush()).await;
    }
    socket.close();
    Timer::after_millis(100).await;
    socket.abort();
    failure
}

fn layout(s: &MqttSettings) -> Layout<'_> {
    Layout {
        base_topic: &s.base_topic,
        discovery_prefix: &s.discovery_prefix,
        exclude_categories: ha::DEFAULT_EXCLUDE,
        diagnostic_categories: ha::DEFAULT_DIAGNOSTIC,
        origin_name: "openebus-adapter",
        origin_version: crate::FULL_VERSION,
    }
}

async fn send(socket: &mut TcpSocket<'_>, bytes: &[u8]) -> Result<(), Failure> {
    socket.write_all(bytes).await.map_err(|_| Failure::Io)?;
    Ok(())
}

async fn connected(socket: &mut TcpSocket<'_>, s: &MqttSettings, mac: [u8; 6]) -> Failure {
    let layout = layout(s);
    let status_topic = layout.status_topic();
    let client_id = settings::client_id(s, mac);
    let mut out = Vec::with_capacity(256);
    let connect = Connect {
        client_id: &client_id,
        keep_alive: KEEP_ALIVE_S,
        username: (!s.username.is_empty()).then_some(s.username.as_str()),
        password: (!s.username.is_empty() && !s.password.is_empty()).then_some(s.password.as_str()),
        will: Some(Will {
            topic: &status_topic,
            payload: ha::OFFLINE.as_bytes(),
            qos: QoS::AtLeastOnce,
            retain: true,
        }),
        clean_session: true,
    };
    if packet::connect(&connect, &mut out).is_err() {
        return Failure::Protocol;
    }
    if let Err(f) = send(socket, &out).await {
        return f;
    }

    // CONNACK
    let mut inbuf = [0u8; MAX_INCOMING];
    let mut have = 0;
    let ack = with_timeout(CONNECT_TIMEOUT, async {
        loop {
            match packet::decode(&inbuf[..have], MAX_INCOMING) {
                Ok(Some((Incoming::ConnAck { code, .. }, _))) => return Ok(code),
                Ok(Some(_)) | Err(_) => return Err(Failure::Protocol),
                Ok(None) => {}
            }
            match socket.read(&mut inbuf[have..]).await {
                Ok(0) | Err(_) => return Err(Failure::Io),
                Ok(n) => have += n,
            }
        }
    })
    .await;
    match ack {
        Err(_) => return Failure::Timeout,
        Ok(Err(f)) => return f,
        Ok(Ok(ConnectReturnCode::Accepted)) => {}
        Ok(Ok(code)) => return Failure::Refused(code),
    }
    info!("MQTT: connected to {}:{} as {client_id}", s.host, s.port);
    set_state(MqttState::Connected, None);
    crate::values::with(|v| v.mark_unpublished());
    have = 0;

    out.clear();
    let _ = packet::publish(
        &status_topic,
        ha::ONLINE.as_bytes(),
        QoS::AtMostOnce,
        true,
        None,
        &mut out,
    );
    if let Err(f) = send(socket, &out).await {
        return f;
    }
    let mut last_sent = Instant::now();
    let mut last_heard = Instant::now();
    let keep_alive = Duration::from_secs(u64::from(KEEP_ALIVE_S));

    loop {
        // everything pending, one value at a time
        let mut from = 0;
        while let Some((i, item)) = crate::values::with(|v| v.take_unpublished(from)) {
            from = i + 1;
            out.clear();
            let mut count = 0;
            let f = item.field;
            if item.discovery && s.discovery {
                let entity = Entity {
                    device: &item.device,
                    name: &f.name,
                    unit: f.unit.as_deref(),
                    category: item.category,
                    has_label: !f.labels.is_empty(),
                    numeric: f.kind.is_numeric(),
                };
                if let Some(message) = layout.discovery_message(&entity) {
                    let topic = layout.discovery_topic(&item.device, &f.name);
                    if packet::publish(
                        &topic,
                        message.as_bytes(),
                        QoS::AtMostOnce,
                        true,
                        None,
                        &mut out,
                    )
                    .is_ok()
                    {
                        count += 1;
                    }
                }
            }
            if item.value_changed {
                if let Some(label) = item.label {
                    let topic = layout.label_topic(&item.device, &f.name);
                    if packet::publish(
                        &topic,
                        label.as_bytes(),
                        QoS::AtMostOnce,
                        true,
                        None,
                        &mut out,
                    )
                    .is_ok()
                    {
                        count += 1;
                    }
                }
                let payload = match &item.value {
                    ebus_decode::Value::Number(n) => ha::number_payload(*n),
                    ebus_decode::Value::Text(t) => t.to_string(),
                };
                let topic = layout.value_topic(&item.device, &f.name);
                if packet::publish(
                    &topic,
                    payload.as_bytes(),
                    QoS::AtMostOnce,
                    true,
                    None,
                    &mut out,
                )
                .is_ok()
                {
                    count += 1;
                }
            }
            if !out.is_empty() {
                if let Err(f) = send(socket, &out).await {
                    return f;
                }
                last_sent = Instant::now();
                with(|rt| rt.published = rt.published.saturating_add(count));
            }
        }

        if last_sent.elapsed() >= keep_alive / 2 {
            out.clear();
            packet::pingreq(&mut out);
            if let Err(f) = send(socket, &out).await {
                return f;
            }
            last_sent = Instant::now();
        }
        if last_heard.elapsed() >= keep_alive + keep_alive / 2 {
            return Failure::Timeout;
        }

        match select3(
            socket.read(&mut inbuf[have..]),
            Timer::after(PUBLISH_INTERVAL),
            CHANGED.wait(),
        )
        .await
        {
            Either3::First(Ok(0) | Err(_)) => return Failure::Io,
            Either3::First(Ok(n)) => {
                have += n;
                last_heard = Instant::now();
                loop {
                    match packet::decode(&inbuf[..have], MAX_INCOMING) {
                        Ok(Some((_, used))) => {
                            // PINGRESP, PUBACK of the will, ...: nothing to do
                            inbuf.copy_within(used..have, 0);
                            have -= used;
                        }
                        Ok(None) => break,
                        Err(_) => return Failure::Protocol,
                    }
                }
            }
            Either3::Second(()) => {}
            Either3::Third(()) => return Failure::Changed,
        }
    }
}
