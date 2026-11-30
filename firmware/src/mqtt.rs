//! MQTT client (standalone adapter): publishes the decoded values to a
//! broker, in the daemon's topic layout with Home Assistant discovery
//! (`openebus_mqtt::ha`); packets: `openebus_mqtt::packet`; settings:
//! `openebus_device::mqtt`.
//!
//! One TCP connection, MQTT 3.1.1, publish only; with `tls` set, TLS 1.3
//! over it (`crate::tls`), the broker checked against the CA certificate if
//! one is stored (`oe_mqtt_ca`, DER). Values go out with
//! QoS 0, retained: over a working TCP connection they arrive, and after a
//! reconnect everything is published again (`Values::mark_unpublished`),
//! so no acknowledgements are kept in RAM. The status topic is `online`
//! after connecting and `offline` as the last will. Settings: JSON in NVS
//! (`oe_mqtt`); a change reconnects. Reading and writing run concurrently
//! on the split connection, so a read is never cancelled halfway (a TLS
//! record read halfway would break the session).

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use critical_section::Mutex;
use embassy_futures::select::{Either, select};
use embassy_net::tcp::TcpSocket;
use embassy_net::{IpAddress, Stack};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use embedded_io_async::{Read, Write};
use esp_hal_wifimanager::Key;
use log::{info, warn};
use openebus_device::mqtt::{
    self as settings, MqttSettings, MqttSettingsError, MqttSettingsUpdate, MqttState, MqttStatus,
};
use openebus_mqtt::ha::{self, Entity, Layout};
use openebus_mqtt::keepalive::{self, KeepAlive};
use openebus_mqtt::packet::{self, Connect, ConnectReturnCode, Incoming, QoS, Will};

const KEY: Key = Key::from_str("oe_mqtt");
/// The CA certificate (DER), if one is set.
const KEY_CA: Key = Key::from_str("oe_mqtt_ca");

/// Keep-alive announced to the broker; a ping goes out after half of it
/// without hearing from the broker, and a broker silent for 1.5 times it
/// counts as gone (`openebus_mqtt::keepalive`).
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
    /// The CA certificate (DER) the broker is checked against.
    ca: Option<Vec<u8>>,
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
            ca: None,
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
    if let Ok(der) = nvs.get::<Vec<u8>>(&KEY_CA).await {
        info!("MQTT: CA certificate {}", settings::fingerprint(&der));
        with(|rt| rt.ca = Some(der));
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
            rt.ca.as_deref().map(settings::fingerprint),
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
    let ca = settings::ca_change(update).map_err(SetError::Invalid)?;
    let json = serde_json::to_string(&new).map_err(|_| SetError::Storage)?;
    if let Some(nvs) = crate::config::nvs() {
        nvs.set(&KEY, json.as_str())
            .await
            .map_err(|_| SetError::Storage)?;
        match &ca {
            Some(Some(der)) => nvs
                .set(&KEY_CA, der.as_slice())
                .await
                .map_err(|_| SetError::Storage)?,
            // deleting a key that is not there is no error
            Some(None) => {
                let _ = nvs.delete(&KEY_CA).await;
            }
            None => {}
        }
    }
    let changed = with(|rt| {
        let changed = rt.settings != new || ca.as_ref().is_some_and(|ca| *ca != rt.ca);
        rt.settings = new;
        if let Some(ca) = ca {
            rt.ca = ca;
        }
        changed
    });
    // reconnect with the new settings (saving unchanged ones keeps the
    // connection)
    if changed {
        CHANGED.signal(());
    }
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
    /// The TLS handshake failed.
    #[cfg_attr(not(feature = "tls"), allow(dead_code))]
    Tls,
    /// The broker's certificate did not pass the check.
    #[cfg_attr(not(feature = "tls"), allow(dead_code))]
    Certificate,
    /// TLS is set but this build has none.
    #[cfg_attr(feature = "tls", allow(dead_code))]
    NoTls,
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
            Self::Tls => "TLS handshake failed (the broker must support TLS 1.3)".into(),
            Self::Certificate => {
                "broker certificate not accepted (not issued by the CA certificate, or not for this host name)"
                    .into()
            }
            Self::NoTls => "this firmware build has no TLS".into(),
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
    #[cfg(not(feature = "tls"))]
    if s.tls {
        return Failure::NoTls;
    }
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
    let failure = {
        let (mut reader, mut writer) = socket.split();
        #[cfg(feature = "tls")]
        if s.tls {
            over_tls(reader, writer, s, mac).await
        } else {
            plain(&mut reader, &mut writer, s, mac).await
        }
        #[cfg(not(feature = "tls"))]
        plain(&mut reader, &mut writer, s, mac).await
    };
    socket.close();
    Timer::after_millis(100).await;
    socket.abort();
    failure
}

async fn plain<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    s: &MqttSettings,
    mac: [u8; 6],
) -> Failure {
    let failure = connected(reader, writer, s, mac).await;
    goodbye(writer, s).await;
    failure
}

#[cfg(feature = "tls")]
async fn over_tls<R: Read, W: Write>(
    reader: R,
    writer: W,
    s: &MqttSettings,
    mac: [u8; 6],
) -> Failure {
    use embedded_tls::{FlushPolicy, TlsConfig, TlsConnection, TlsContext};

    let (reader, writer) = (RefCell::new(reader), RefCell::new(writer));
    let mut read_buf = vec![0u8; crate::tls::READ_BUF];
    let mut write_buf = vec![0u8; crate::tls::WRITE_BUF];
    let mut tls = TlsConnection::<_, crate::tls::Suite>::new(
        crate::tls::Shared::new(&reader, &writer),
        &mut read_buf,
        &mut write_buf,
    );
    // `send` flushes each batch; no need to wait for the TCP ACK as well
    tls.set_flush_policy(FlushPolicy::Relaxed);
    let mut config = TlsConfig::new();
    // SNI (and the certificate's name check) only for a name
    if s.host.parse::<core::net::Ipv4Addr>().is_err() {
        config = config.with_server_name(&s.host);
    }
    let ca = with(|rt| rt.ca.clone());
    let started = Instant::now();
    let mut provider = crate::tls::Provider::new(ca.as_deref());
    match with_timeout(
        CONNECT_TIMEOUT,
        tls.open(TlsContext::new(&config, &mut provider)),
    )
    .await
    {
        Err(_) => return Failure::Timeout,
        Ok(Err(e)) => {
            warn!("MQTT: TLS handshake failed: {e:?}");
            return if provider.refused() {
                Failure::Certificate
            } else {
                Failure::Tls
            };
        }
        Ok(Ok(())) => {}
    }
    info!(
        "MQTT: TLS handshake took {} ms, broker {}",
        started.elapsed().as_millis(),
        if ca.is_some() {
            "verified"
        } else {
            "not verified (no CA certificate)"
        }
    );
    let (mut tls_reader, mut tls_writer) = tls.split();
    let failure = connected(&mut tls_reader, &mut tls_writer, s, mac).await;
    goodbye(&mut tls_writer, s).await;
    failure
}

/// Tells the broker we leave, if it still listens: a clean disconnect means
/// no last will, so the offline status goes out first.
async fn goodbye<W: Write>(writer: &mut W, s: &MqttSettings) {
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
        let _ = with_timeout(Duration::from_secs(1), send(writer, &out)).await;
    }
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

async fn send<W: Write>(writer: &mut W, bytes: &[u8]) -> Result<(), Failure> {
    writer.write_all(bytes).await.map_err(|_| Failure::Io)?;
    writer.flush().await.map_err(|_| Failure::Io)
}

async fn connected<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    s: &MqttSettings,
    mac: [u8; 6],
) -> Failure {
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
    if let Err(f) = send(writer, &out).await {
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
            match reader.read(&mut inbuf[have..]).await {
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
    info!(
        "MQTT: connected to {}:{}{} as {client_id}",
        s.host,
        s.port,
        if s.tls { " (TLS)" } else { "" }
    );
    set_state(MqttState::Connected, None);
    crate::values::with(|v| v.mark_unpublished());

    let now_ms = || Instant::now().as_millis();
    let keep_alive = Cell::new(KeepAlive::new(KEEP_ALIVE_S, now_ms()));

    // the broker's packets (PINGRESP, PUBACK of the will, ...): nothing to
    // do but notice it is alive
    let reading = async {
        let mut have = 0;
        loop {
            match reader.read(&mut inbuf[have..]).await {
                Ok(0) | Err(_) => return Failure::Io,
                Ok(n) => {
                    have += n;
                    let mut k = keep_alive.get();
                    k.heard(now_ms());
                    keep_alive.set(k);
                }
            }
            loop {
                match packet::decode(&inbuf[..have], MAX_INCOMING) {
                    Ok(Some((_, used))) => {
                        inbuf.copy_within(used..have, 0);
                        have -= used;
                    }
                    Ok(None) => break,
                    Err(_) => return Failure::Protocol,
                }
            }
        }
    };

    let writing = async {
        out.clear();
        let _ = packet::publish(
            &status_topic,
            ha::ONLINE.as_bytes(),
            QoS::AtMostOnce,
            true,
            None,
            &mut out,
        );
        if let Err(f) = send(writer, &out).await {
            return f;
        }
        let sent = |at| {
            let mut k = keep_alive.get();
            k.sent(at);
            keep_alive.set(k);
        };
        sent(now_ms());
        loop {
            // everything pending, one value at a time
            let mut from = 0;
            while let Some((i, item)) = crate::values::with(|v| v.take_unpublished(from)) {
                from = i + 1;
                out.clear();
                let count = encode(&layout, s, &item, &mut out);
                if !out.is_empty() {
                    if let Err(f) = send(writer, &out).await {
                        return f;
                    }
                    sent(now_ms());
                    with(|rt| rt.published = rt.published.saturating_add(count));
                }
            }

            // ping by what was heard, not sent: a busy QoS 0 publisher
            // hears nothing but PINGRESP (openebus_mqtt::keepalive)
            match keep_alive.get().poll(now_ms()) {
                keepalive::Action::Nothing => {}
                keepalive::Action::Ping => {
                    out.clear();
                    packet::pingreq(&mut out);
                    if let Err(f) = send(writer, &out).await {
                        return f;
                    }
                    let mut k = keep_alive.get();
                    k.pinged(now_ms());
                    keep_alive.set(k);
                }
                keepalive::Action::Timeout => return Failure::Timeout,
            }

            if let Either::Second(()) = select(Timer::after(PUBLISH_INTERVAL), CHANGED.wait()).await
            {
                return Failure::Changed;
            }
        }
    };

    match select(reading, writing).await {
        Either::First(f) | Either::Second(f) => f,
    }
}

/// Encodes the packets of one pending value into `out`: its discovery
/// message, label and value, as due. Returns the number of packets.
fn encode(
    layout: &Layout<'_>,
    s: &MqttSettings,
    item: &openebus_device::values::Publish<'_>,
    out: &mut Vec<u8>,
) -> u32 {
    let mut count = 0;
    let f = item.field;
    let mut publish = |topic: &str, payload: &[u8], out: &mut Vec<u8>| {
        if packet::publish(topic, payload, QoS::AtMostOnce, true, None, out).is_ok() {
            count += 1;
        }
    };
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
            publish(&topic, message.as_bytes(), out);
        }
    }
    if item.value_changed {
        if let Some(label) = &item.label {
            publish(
                &layout.label_topic(&item.device, &f.name),
                label.as_bytes(),
                out,
            );
        }
        let payload = match &item.value {
            ebus_decode::Value::Number(n) => ha::number_payload(*n),
            ebus_decode::Value::Text(t) => t.to_string(),
        };
        publish(
            &layout.value_topic(&item.device, &f.name),
            payload.as_bytes(),
            out,
        );
    }
    count
}
