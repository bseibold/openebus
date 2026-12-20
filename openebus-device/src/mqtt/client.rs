//! The MQTT client of the standalone adapter on the HAL: publishes the
//! decoded values to a broker, in the daemon's topic layout with Home
//! Assistant discovery (`openebus_mqtt::ha`); packets:
//! `openebus_mqtt::packet`; settings and status: [`super`].
//!
//! One connection ([`Network`]), MQTT 3.1.1, publish only; with `tls` set,
//! TLS 1.3 over it, the broker checked against the CA certificate if one is
//! stored ([`Key::MqttCa`], DER; the check is the network's). Values go out
//! with QoS 0, retained: over a working TCP connection they arrive, and
//! after a reconnect everything is published again
//! ([`crate::values::Values::mark_unpublished`]), so no acknowledgements are
//! kept in RAM. The status topic is `online` after connecting and `offline`
//! as the last will. Settings: JSON in the [`Storage`] ([`Key::Mqtt`]); a
//! change reconnects. Reading and writing run concurrently on the two halves
//! of the connection ([`Duplex::split`]), so a read is never cancelled
//! halfway (a TLS record read halfway would break the session).
//!
//! The firmware keeps one [`Client`] in a `static` and runs it in its MQTT
//! task ([`Client::run`]); the simulator has one per boot.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use critical_section::Mutex;
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use log::{info, warn};
use openebus_mqtt::ha::{self, Entity, Layout};
use openebus_mqtt::keepalive::{self, KeepAlive};
use openebus_mqtt::packet::{self, Connect, ConnectReturnCode, Incoming, QoS, Will};

use super::{
    MqttSettings, MqttSettingsError, MqttSettingsUpdate, MqttState, MqttStatus, backoff_secs,
    ca_change, client_id, fingerprint,
};
use crate::defs;
use crate::hal::{Clock, Dial, Duplex, Key, NetError, Network, Storage, Tls};
use crate::updates::client::with_timeout;
use crate::values::{self, Publish};

/// Keep-alive announced to the broker; a ping goes out after half of it
/// without hearing from the broker, and a broker silent for 1.5 times it
/// counts as gone (`openebus_mqtt::keepalive`).
const KEEP_ALIVE_S: u16 = 60;
const CONNECT_TIMEOUT_MS: u64 = 10_000;
/// How often pending values are looked for.
const PUBLISH_INTERVAL_MS: u64 = 1_000;
/// Longest packet accepted from the broker (it only sends small ones).
const MAX_INCOMING: usize = 512;

/// What the build decides.
#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// Name in the origin of the discovery messages (`openebus-adapter`).
    pub origin_name: &'static str,
    /// The firmware's version, in the same place.
    pub origin_version: &'static str,
}

struct State {
    settings: MqttSettings,
    state: MqttState,
    last_error: Option<String>,
    published: u32,
    /// Uptime (milliseconds) the connection came up.
    connected_at: Option<u64>,
    /// The last session got connected (resets the backoff).
    was_connected: bool,
    /// The CA certificate (DER) the broker is checked against.
    ca: Option<Vec<u8>>,
}

/// Why new settings were not taken.
#[derive(Debug, PartialEq, Eq)]
pub enum SetError {
    Invalid(MqttSettingsError),
    Storage,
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
    Tls,
    /// The broker's certificate did not pass the check.
    Certificate,
    /// The network cannot do this (TLS without TLS support); the message
    /// says why.
    Unsupported(&'static str),
    /// The settings changed: reconnect at once.
    Changed,
}

impl From<NetError> for Failure {
    fn from(e: NetError) -> Self {
        match e {
            NetError::Unsupported(m) => Self::Unsupported(m),
            NetError::Tls => Self::Tls,
            NetError::Certificate => Self::Certificate,
            NetError::Dns => Self::Dns,
            NetError::Connect => Self::Connect,
            NetError::Timeout => Self::Timeout,
        }
    }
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
            Self::Unsupported(m) => (*m).into(),
            Self::Changed => "settings changed".into(),
        }
    }
}

/// The MQTT client. Const-constructible, to live in a `static`; the settings
/// are loaded with [`Self::load`].
pub struct Client {
    config: Config,
    /// `None` until first used.
    state: Mutex<RefCell<Option<State>>>,
    /// Signalled when the settings change (reconnect with the new ones).
    changed: Signal<CriticalSectionRawMutex, ()>,
}

impl Client {
    pub const fn new(config: Config) -> Self {
        Self {
            config,
            state: Mutex::new(RefCell::new(None)),
            changed: Signal::new(),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        critical_section::with(|cs| {
            let mut state = self.state.borrow_ref_mut(cs);
            f(state.get_or_insert_with(|| State {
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

    fn set_state(&self, hal: &impl Clock, state: MqttState, error: Option<String>) {
        self.with(|st| {
            st.state = state;
            if error.is_some() || state == MqttState::Connected {
                st.last_error = error;
            }
            st.connected_at = (state == MqttState::Connected).then(|| hal.now_ms());
            st.was_connected |= state == MqttState::Connected;
        });
    }

    /// Loads the settings; call once at boot, after the storage is ready.
    pub async fn load(&self, hal: &impl Storage) {
        let Some(json) = hal.get_str(Key::Mqtt).await else {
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
                self.with(|st| st.settings = s);
            }
            _ => warn!("MQTT: saved settings unreadable, ignored"),
        }
        if let Some(der) = hal.get_bytes(Key::MqttCa).await {
            info!("MQTT: CA certificate {}", fingerprint(&der));
            self.with(|st| st.ca = Some(der));
        }
    }

    /// The settings and state for `GET /api/mqtt` (the password is not
    /// part of it).
    pub fn status(&self, hal: &impl Clock) -> MqttStatus {
        self.with(|st| {
            MqttStatus::new(
                &st.settings,
                st.state,
                st.last_error.clone(),
                st.published,
                st.connected_at
                    .map(|t| (hal.now_ms().saturating_sub(t) / 1000) as u32),
                st.ca.as_deref().map(fingerprint),
            )
        })
    }

    /// `POST /api/mqtt`: applies, saves, and reconnects with the new
    /// settings.
    pub async fn set(
        &self,
        hal: &(impl Storage + Clock),
        update: &MqttSettingsUpdate,
    ) -> Result<MqttStatus, SetError> {
        let new = self
            .with(|st| st.settings.apply(update))
            .map_err(SetError::Invalid)?;
        let ca = ca_change(update).map_err(SetError::Invalid)?;
        let json = serde_json::to_string(&new).map_err(|_| SetError::Storage)?;
        hal.set_str(Key::Mqtt, &json)
            .await
            .map_err(|_| SetError::Storage)?;
        match &ca {
            Some(Some(der)) => hal
                .set_bytes(Key::MqttCa, der)
                .await
                .map_err(|_| SetError::Storage)?,
            // deleting a key that is not there is no error
            Some(None) => {
                let _ = hal.delete(Key::MqttCa).await;
            }
            None => {}
        }
        let changed = self.with(|st| {
            let changed = st.settings != new || ca.as_ref().is_some_and(|ca| *ca != st.ca);
            st.settings = new;
            if let Some(ca) = ca {
                st.ca = ca;
            }
            changed
        });
        // reconnect with the new settings (saving unchanged ones keeps the
        // connection)
        if changed {
            self.changed.signal(());
        }
        Ok(self.status(hal))
    }

    /// Keeps the connection to the broker while MQTT is enabled. Never
    /// returns. `new_net` makes the [`Network`] of a session (its buffers
    /// are freed between sessions); `mac` is the adapter's, for the client
    /// id.
    pub async fn run<H: Clock, N: Network>(
        &self,
        hal: &H,
        mut new_net: impl FnMut() -> N,
        defs: &defs::Store,
        values: &values::Store,
        mac: [u8; 6],
    ) -> ! {
        let mut failures = 0u32;
        loop {
            let s = self.with(|st| st.settings.clone());
            if !s.enabled {
                self.set_state(hal, MqttState::Off, None);
                self.changed.wait().await;
                continue;
            }
            self.set_state(hal, MqttState::Connecting, None);
            let failure = {
                let mut net = new_net();
                self.session(hal, &mut net, &s, defs, values, mac).await
            };
            if let Failure::Changed = failure {
                failures = 0;
                continue;
            }
            // a connection that was up starts the backoff anew
            if self.with(|st| core::mem::take(&mut st.was_connected)) {
                failures = 0;
            }
            failures += 1;
            let wait = backoff_secs(failures);
            warn!(
                "MQTT: {} ({}:{}), retrying in {wait} s",
                failure.text(),
                s.host,
                s.port
            );
            self.set_state(hal, MqttState::Error, Some(failure.text()));
            // a settings change retries at once
            let _ = select(self.changed.wait(), hal.sleep_ms(u64::from(wait) * 1000)).await;
        }
    }

    /// One connection: connect, publish until something fails.
    async fn session<H: Clock, N: Network>(
        &self,
        hal: &H,
        net: &mut N,
        s: &MqttSettings,
        defs: &defs::Store,
        values: &values::Store,
        mac: [u8; 6],
    ) -> Failure {
        let ca = self.with(|st| st.ca.clone());
        let dial = Dial {
            host: &s.host,
            port: s.port,
            tls: match (s.tls, &ca) {
                (false, _) => Tls::Off,
                (true, None) => Tls::Unverified,
                (true, Some(ca)) => Tls::Verified(ca),
            },
            connect_timeout_ms: CONNECT_TIMEOUT_MS,
            // the broker is silent for the keep-alive at most (it answers
            // pings)
            idle_timeout_ms: u64::from(KEEP_ALIVE_S) * 2 * 1000,
        };
        let mut stream = match net.connect(dial).await {
            Ok(stream) => stream,
            Err(e) => return e.into(),
        };
        let failure = {
            let (mut reader, mut writer) = stream.split();
            let failure = self
                .connected(hal, &mut reader, &mut writer, s, defs, values, mac)
                .await;
            goodbye(hal, &mut writer, s, &self.config).await;
            failure
        };
        stream.close().await;
        hal.sleep_ms(100).await;
        // dropping the stream aborts it
        failure
    }

    #[allow(clippy::too_many_arguments, reason = "one session's inputs")]
    async fn connected<H: Clock, R: embedded_io_async::Read, W: embedded_io_async::Write>(
        &self,
        hal: &H,
        reader: &mut R,
        writer: &mut W,
        s: &MqttSettings,
        defs: &defs::Store,
        values: &values::Store,
        mac: [u8; 6],
    ) -> Failure {
        let layout = layout(s, &self.config);
        let status_topic = layout.status_topic();
        let client_id = client_id(s, mac);
        let mut out = Vec::with_capacity(256);
        let connect = Connect {
            client_id: &client_id,
            keep_alive: KEEP_ALIVE_S,
            username: (!s.username.is_empty()).then_some(s.username.as_str()),
            password: (!s.username.is_empty() && !s.password.is_empty())
                .then_some(s.password.as_str()),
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
        let ack = with_timeout(hal, CONNECT_TIMEOUT_MS, async {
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
            Err(()) => return Failure::Timeout,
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
        self.set_state(hal, MqttState::Connected, None);
        values.with(defs, |v| v.mark_unpublished());

        let now_ms = || hal.now_ms();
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
                while let Some((i, item)) = values.with(defs, |v| v.take_unpublished(from)) {
                    from = i + 1;
                    out.clear();
                    let count = encode(&layout, s, &item, &mut out);
                    if !out.is_empty() {
                        if let Err(f) = send(writer, &out).await {
                            return f;
                        }
                        sent(now_ms());
                        self.with(|st| st.published = st.published.saturating_add(count));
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

                // (the change first: it wins when both are due)
                if let Either::First(()) =
                    select(self.changed.wait(), hal.sleep_ms(PUBLISH_INTERVAL_MS)).await
                {
                    return Failure::Changed;
                }
            }
        };

        match select(reading, writing).await {
            Either::First(f) | Either::Second(f) => f,
        }
    }
}

/// Tells the broker we leave, if it still listens: a clean disconnect means
/// no last will, so the offline status goes out first.
async fn goodbye<W: embedded_io_async::Write>(
    hal: &impl Clock,
    writer: &mut W,
    s: &MqttSettings,
    config: &Config,
) {
    let mut out = Vec::new();
    let layout = layout(s, config);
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
        let _ = with_timeout(hal, 1000, send(writer, &out)).await;
    }
}

fn layout<'a>(s: &'a MqttSettings, config: &'a Config) -> Layout<'a> {
    Layout {
        base_topic: &s.base_topic,
        discovery_prefix: &s.discovery_prefix,
        exclude_categories: ha::DEFAULT_EXCLUDE,
        diagnostic_categories: ha::DEFAULT_DIAGNOSTIC,
        origin_name: config.origin_name,
        origin_version: config.origin_version,
    }
}

async fn send<W: embedded_io_async::Write>(writer: &mut W, bytes: &[u8]) -> Result<(), Failure> {
    writer.write_all(bytes).await.map_err(|_| Failure::Io)?;
    writer.flush().await.map_err(|_| Failure::Io)
}

/// Encodes the packets of one pending value into `out`: its discovery
/// message, label and value, as due. Returns the number of packets.
fn encode(layout: &Layout<'_>, s: &MqttSettings, item: &Publish<'_>, out: &mut Vec<u8>) -> u32 {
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
            name: f.name(),
            unit: f.unit(),
            category: item.category,
            has_label: f.labels().len() > 0,
            numeric: f.kind().is_numeric(),
        };
        if let Some(message) = layout.discovery_message(&entity) {
            let topic = layout.discovery_topic(&item.device, f.name());
            publish(&topic, message.as_bytes(), out);
        }
    }
    if item.value_changed {
        if let Some(label) = &item.label {
            publish(
                &layout.label_topic(&item.device, f.name()),
                label.as_bytes(),
                out,
            );
        }
        let payload = match &item.value {
            ebus_decode::Value::Number(n) => ha::number_payload(*n),
            ebus_decode::Value::Text(t) => t.to_string(),
        };
        publish(
            &layout.value_topic(&item.device, f.name()),
            payload.as_bytes(),
            out,
        );
    }
    count
}

#[cfg(test)]
mod tests;
