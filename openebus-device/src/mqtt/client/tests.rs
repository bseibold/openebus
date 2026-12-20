//! The MQTT client on the in-memory HAL: settings, what a session sends to
//! a broker ([`MemNet`] in broker mode), and why sessions end. A session on
//! the [`Mem`] clock needs no real time: its sleeps advance the fake clock,
//! so a broker that never answers its pings ends the session by the
//! keep-alive timeout after a moment.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use embassy_futures::block_on;
use openebus_api::{Byte, Hex, TelegramMsg};

use super::*;
use crate::defs::Source;
use crate::defs::fixtures::{base, device_image};
use crate::hal::mem::{Mem, MemNet};
use crate::values::DeviceSetting;

const MAC: [u8; 6] = [2, 0, 0, 0xab, 0xcd, 0xef];
/// A certificate for the checks of the stored form (only its outer shape is
/// looked at).
const CA_DER: [u8; 5] = [0x30, 0x03, 1, 2, 3];

fn ca_pem(der: &[u8]) -> String {
    alloc::format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        STANDARD.encode(der)
    )
}

fn update(json: &str) -> MqttSettingsUpdate {
    serde_json::from_str(json).unwrap()
}

fn client() -> Client {
    Client::new(Config {
        origin_name: "test",
        origin_version: "1.2.3",
    })
}

/// A packet a client sends, as far as the tests look at it.
#[derive(Debug, PartialEq)]
enum Sent {
    Connect {
        client_id: String,
        keep_alive: u16,
        username: Option<String>,
        password: Option<String>,
        will: Option<(String, String, u8, bool)>,
    },
    Publish {
        topic: String,
        payload: String,
        retain: bool,
    },
    PingReq,
    Disconnect,
}

fn string(b: &[u8], at: &mut usize) -> String {
    let len = usize::from(u16::from_be_bytes([b[*at], b[*at + 1]]));
    let s = String::from_utf8(b[*at + 2..*at + 2 + len].to_vec()).unwrap();
    *at += 2 + len;
    s
}

/// Decodes what a client wrote (a minimal decoder of the broker side).
fn decode(mut bytes: &[u8]) -> Vec<Sent> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let first = bytes[0];
        let (mut len, mut n, mut shift) = (0usize, 1, 0);
        loop {
            let b = bytes[n];
            len |= usize::from(b & 0x7f) << shift;
            n += 1;
            shift += 7;
            if b & 0x80 == 0 {
                break;
            }
        }
        let body = &bytes[n..n + len];
        bytes = &bytes[n + len..];
        out.push(match first >> 4 {
            1 => {
                let mut at = 0;
                assert_eq!(string(body, &mut at), "MQTT");
                assert_eq!(body[at], 4);
                let flags = body[at + 1];
                let keep_alive = u16::from_be_bytes([body[at + 2], body[at + 3]]);
                at += 4;
                let client_id = string(body, &mut at);
                let will = (flags & 0x04 != 0).then(|| {
                    let topic = string(body, &mut at);
                    let payload = string(body, &mut at);
                    (topic, payload, (flags >> 3) & 3, flags & 0x20 != 0)
                });
                let username = (flags & 0x80 != 0).then(|| string(body, &mut at));
                let password = (flags & 0x40 != 0).then(|| string(body, &mut at));
                Sent::Connect {
                    client_id,
                    keep_alive,
                    username,
                    password,
                    will,
                }
            }
            3 => {
                let mut at = 0;
                assert_eq!((first >> 1) & 3, 0, "values go out with QoS 0");
                let topic = string(body, &mut at);
                Sent::Publish {
                    topic,
                    payload: String::from_utf8(body[at..].to_vec()).unwrap(),
                    retain: first & 1 != 0,
                }
            }
            12 => Sent::PingReq,
            14 => Sent::Disconnect,
            t => panic!("unexpected packet type {t}"),
        });
    }
    out
}

/// The (topic, payload) of the publishes, all retained.
fn publishes(sent: &[Sent]) -> Vec<(&str, &str)> {
    sent.iter()
        .filter_map(|p| match p {
            Sent::Publish {
                topic,
                payload,
                retain,
            } => {
                assert!(retain, "{topic} is retained");
                Some((topic.as_str(), payload.as_str()))
            }
            _ => None,
        })
        .collect()
}

/// `30 08 50 22 cc 0c 00 / <tenths>`: the outside temperature.
fn outside(tenths: i16) -> TelegramMsg {
    TelegramMsg {
        ts: 0,
        src: Byte(0x30),
        dst: Byte(0x08),
        pb: Byte(0x50),
        sb: Byte(0x22),
        data: Hex(vec![0xcc, 0x0c, 0x00]),
        response: Some(Hex(tenths.to_le_bytes().to_vec())),
        unanswered: false,
        rejected: false,
    }
}

/// A device store with the definition `acme/heater` installed and a device
/// "heatpump" at address 08 whose outside temperature was seen (8.3), and a
/// network that is a broker.
struct Rig {
    mem: Mem,
    net: MemNet,
    defs: defs::Store,
    values: values::Store,
    client: Client,
}

impl Rig {
    fn new() -> Self {
        let mem = Mem::new();
        mem.reboot();
        let defs = defs::Store::new(base());
        defs.init(&mem);
        let image = device_image("acme/heater", "Acme heater");
        block_on(defs.install(&mem, &[], &image, Source::Upload, || Ok(()))).unwrap();
        let values = values::Store::new();
        let devices = vec![DeviceSetting {
            address: Byte(8),
            name: "heatpump".into(),
            device_type: Some("acme/heater".into()),
        }];
        block_on(values.set(&mem, &defs, &devices)).unwrap();
        assert!(values.on_telegram(&defs, &outside(83), 1));
        let net = MemNet::new();
        net.broker(0);
        Self {
            mem,
            net,
            defs,
            values,
            client: client(),
        }
    }

    fn settings(&self) -> MqttSettings {
        self.client.with(|st| st.settings.clone())
    }

    fn set(&self, json: &str) -> MqttStatus {
        block_on(self.client.set(&self.mem, &update(json))).unwrap()
    }

    /// Saves (the reconnect signal of it is not wanted).
    fn configure(&self, json: &str) {
        self.set(json);
        self.client.changed.reset();
    }

    /// One session with the current settings.
    fn session(&self) -> Failure {
        let s = self.settings();
        block_on(self.client.session(
            &self.mem,
            &mut self.net.clone(),
            &s,
            &self.defs,
            &self.values,
            MAC,
        ))
    }
}

#[test]
fn settings_are_saved_without_the_password_in_the_status() {
    let r = Rig::new();
    assert_eq!(r.client.status(&r.mem).state, MqttState::Off);
    let st = r.set(
        r#"{"enabled":true,"host":"broker.test","port":1884,"username":"me","password":"secret","base_topic":"home/ebus"}"#,
    );
    assert!(st.enabled && st.password_set);
    assert_eq!((st.host.as_str(), st.port), ("broker.test", 1884));
    let json = serde_json::to_string(&st).unwrap();
    assert!(!json.contains("secret"), "{json}");
    // the stored text: the JSON the firmware has always saved (with the
    // password, which is never returned)
    let saved = r.mem.text(Key::Mqtt).unwrap();
    assert!(saved.contains(r#""password":"secret""#), "{saved}");
    assert!(saved.contains(r#""base_topic":"home/ebus""#), "{saved}");
    // a restart reads it back
    let again = client();
    block_on(again.load(&r.mem));
    assert_eq!(again.with(|st| st.settings.clone()), r.settings());
    assert!(again.status(&r.mem).password_set);
}

#[test]
fn bad_settings_are_refused_and_not_saved() {
    let r = Rig::new();
    let refused = block_on(r.client.set(&r.mem, &update(r#"{"enabled":true}"#)));
    assert_eq!(
        refused.unwrap_err(),
        SetError::Invalid(MqttSettingsError::NoHost)
    );
    let refused = block_on(r.client.set(&r.mem, &update(r#"{"ca_cert":"junk"}"#)));
    assert_eq!(
        refused.unwrap_err(),
        SetError::Invalid(MqttSettingsError::CaCert)
    );
    assert!(r.mem.text(Key::Mqtt).is_none());
    assert!(r.mem.bytes(Key::MqttCa).is_none());
    r.mem.fail_writes.set(true);
    let refused = block_on(r.client.set(&r.mem, &update(r#"{"host":"b"}"#)));
    assert_eq!(refused.unwrap_err(), SetError::Storage);
    assert_eq!(r.settings(), MqttSettings::default());
}

#[test]
fn unreadable_saved_settings_are_ignored() {
    let r = Rig::new();
    r.mem.put_str(Key::Mqtt, "not json");
    block_on(r.client.load(&r.mem));
    assert_eq!(r.settings(), MqttSettings::default());
    r.mem.put_str(Key::Mqtt, r#"{"host":"no good"}"#);
    block_on(r.client.load(&r.mem));
    assert_eq!(r.settings(), MqttSettings::default());
}

#[test]
fn the_ca_certificate_is_stored_as_der_and_removed_with_an_empty_one() {
    let r = Rig::new();
    let st = r.set(&serde_json::json!({ "ca_cert": ca_pem(&CA_DER) }).to_string());
    assert_eq!(
        st.ca_fingerprint.as_deref(),
        Some(fingerprint(&CA_DER).as_str())
    );
    assert_eq!(r.mem.bytes(Key::MqttCa).as_deref(), Some(&CA_DER[..]));
    let again = client();
    block_on(again.load(&r.mem));
    assert!(again.status(&r.mem).ca_fingerprint.is_some());
    // other changes keep it
    r.set(r#"{"host":"b"}"#);
    assert!(r.client.status(&r.mem).ca_fingerprint.is_some());
    let st = r.set(r#"{"ca_cert":""}"#);
    assert_eq!(st.ca_fingerprint, None);
    assert!(r.mem.bytes(Key::MqttCa).is_none());
}

#[test]
fn a_change_signals_the_reconnect_and_saving_the_same_does_not() {
    let r = Rig::new();
    r.set(r#"{"host":"b"}"#);
    assert!(r.client.changed.signaled());
    r.client.changed.reset();
    r.set(r#"{"host":"b"}"#);
    assert!(!r.client.changed.signaled());
    let ca = serde_json::json!({ "ca_cert": ca_pem(&CA_DER) }).to_string();
    r.set(&ca);
    assert!(r.client.changed.signaled());
    r.client.changed.reset();
    r.set(&ca);
    assert!(!r.client.changed.signaled());
}

#[test]
fn a_session_connects_with_the_will_and_publishes_the_values() {
    let r = Rig::new();
    r.configure(
        r#"{"enabled":true,"host":"broker.test","port":1884,"username":"me","password":"secret"}"#,
    );
    // the broker never answers the pings: the keep-alive ends the session
    assert!(matches!(r.session(), Failure::Timeout));

    let requests = r.net.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        (
            requests[0].host.as_str(),
            requests[0].port,
            requests[0].https
        ),
        ("broker.test", 1884, false)
    );
    let sent = decode(&r.net.written(0));
    assert_eq!(
        sent[0],
        Sent::Connect {
            client_id: "openebus-abcdef".into(),
            keep_alive: 60,
            username: Some("me".into()),
            password: Some("secret".into()),
            will: Some(("ebus/status".into(), "offline".into(), 1, true)),
        }
    );
    // online first, then the discovery message and the value
    let all = publishes(&sent);
    assert_eq!(all[0], ("ebus/status", "online"));
    assert!(
        all.iter()
            .any(|(t, _)| *t == "homeassistant/sensor/ebus_heatpump/outside_temp/config"),
        "{all:?}"
    );
    assert!(
        all.contains(&("ebus/heatpump/outside_temp", "8.3")),
        "{all:?}"
    );
    let discovery = all.iter().find(|(t, _)| t.ends_with("/config")).unwrap().1;
    assert!(discovery.contains("1.2.3"), "origin version: {discovery}");
    assert!(discovery.contains("test"), "origin name: {discovery}");
    // pings while the broker is silent, and the clean goodbye: offline, then
    // DISCONNECT
    assert!(sent.contains(&Sent::PingReq));
    assert_eq!(*sent.last().unwrap(), Sent::Disconnect);
    assert_eq!(all.last().unwrap(), &("ebus/status", "offline"));
    // what the status says
    let st = r.client.status(&r.mem);
    assert_eq!(st.state, MqttState::Connected);
    assert_eq!(st.published, 2);
}

#[test]
fn discovery_can_be_switched_off_and_the_topics_follow_the_settings() {
    let r = Rig::new();
    r.configure(
        r#"{"enabled":true,"host":"b","discovery":false,"base_topic":"home/e","client_id":"mine"}"#,
    );
    let _ = r.session();
    let sent = decode(&r.net.written(0));
    assert!(
        matches!(&sent[0], Sent::Connect { client_id, username: None, password: None, .. } if client_id == "mine")
    );
    let all = publishes(&sent);
    assert!(all.contains(&("home/e/status", "online")));
    assert!(
        all.contains(&("home/e/heatpump/outside_temp", "8.3")),
        "{all:?}"
    );
    assert!(all.iter().all(|(t, _)| !t.ends_with("/config")), "{all:?}");
}

#[test]
fn a_new_session_publishes_everything_again() {
    let r = Rig::new();
    r.configure(r#"{"enabled":true,"host":"b"}"#);
    let _ = r.session();
    let _ = r.session();
    assert_eq!(r.net.connections(), 2);
    for i in 0..2 {
        let sent = decode(&r.net.written(i));
        let all = publishes(&sent);
        assert!(
            all.contains(&("ebus/heatpump/outside_temp", "8.3")),
            "{all:?}"
        );
        assert!(
            all.iter().any(|(t, _)| t.ends_with("/config")),
            "discovery again: {all:?}"
        );
    }
    // a changed value is what the next session starts with
    assert!(r.values.on_telegram(&r.defs, &outside(91), 5));
    let _ = r.session();
    let third = decode(&r.net.written(2));
    assert!(publishes(&third).contains(&("ebus/heatpump/outside_temp", "9.1")));
}

#[test]
fn a_broker_that_hangs_up_ends_the_session() {
    let r = Rig::new();
    r.configure(r#"{"enabled":true,"host":"b"}"#);
    r.net.hang_up_after_connack(true);
    let f = r.session();
    assert!(matches!(f, Failure::Io), "{}", f.text());
    assert_eq!(f.text(), "connection lost");
}

#[test]
fn a_refused_connection_says_why() {
    let r = Rig::new();
    r.configure(r#"{"enabled":true,"host":"b"}"#);
    // not authorized
    r.net.broker(5);
    let f = r.session();
    assert!(matches!(f, Failure::Refused(_)));
    assert!(f.text().starts_with("broker refused: "), "{}", f.text());
}

#[test]
fn a_settings_change_ends_the_session_to_reconnect() {
    let r = Rig::new();
    r.configure(r#"{"enabled":true,"host":"b"}"#);
    // saved while the session runs: the signal is there at its first round
    r.set(r#"{"base_topic":"other"}"#);
    let f = r.session();
    assert!(matches!(f, Failure::Changed), "{}", f.text());
    // the first round went out, with the settings the session was given
    let sent = decode(&r.net.written(0));
    assert!(publishes(&sent).contains(&("other/heatpump/outside_temp", "8.3")));
}

#[test]
fn tls_is_asked_for_with_the_ca_certificate_if_there_is_one() {
    let r = Rig::new();
    r.configure(r#"{"enabled":true,"host":"b","tls":true}"#);
    let _ = r.session();
    let asked = &r.net.requests()[0];
    assert!(asked.https);
    assert_eq!(asked.ca, None);
    r.configure(&serde_json::json!({ "ca_cert": ca_pem(&CA_DER) }).to_string());
    let _ = r.session();
    let asked = &r.net.requests()[1];
    assert!(asked.https);
    assert_eq!(asked.ca.as_deref(), Some(&CA_DER[..]));
}

#[test]
fn network_failures_have_their_texts() {
    let r = Rig::new();
    r.configure(r#"{"enabled":true,"host":"b"}"#);
    for (e, text) in [
        (NetError::Dns, "broker name not found"),
        (NetError::Connect, "broker not reachable"),
        (NetError::Timeout, "broker does not answer"),
        (
            NetError::Tls,
            "TLS handshake failed (the broker must support TLS 1.3)",
        ),
        (
            NetError::Certificate,
            "broker certificate not accepted (not issued by the CA certificate, or not for this host name)",
        ),
        (NetError::Unsupported("no TLS here"), "no TLS here"),
    ] {
        r.net.fail_connect(Some(e));
        assert_eq!(r.session().text(), text);
    }
}
